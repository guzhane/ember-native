# ember-render on Mali-T720 (Panfrost, GLES 2.0): performance notes

Measured 2026-11-29 on the dev Pi (Orange Pi 3 LTS, Mesa 25.0.7, 1920x1080@60, DRM backend).

## Hook needed in `crates/ember-app/src/kms/mod.rs` (not applied in the live tree)

One line in `Loop::run`, right after the `frame()` call:

```rust
if !self.dirty && self.pending.is_none() {
    // Idle: let the renderer prepare its cached layers for the next animation.
    self.renderer.warm();
}
```

`Renderer::warm()` is cheap when there is nothing to do (it runs once per drawn frame).
Without the hook everything still works. The only difference is that the first frame of
some animations rebuilds the background layer (one frame of ~21–30 ms), and a layer only
grows (for example to take in the dim fill once it settles) when `warm` runs. The numbers
below with "warm" were measured on a frozen snapshot of the app with this line added.

## How it was measured

- **Harness.** The app was frozen as a snapshot of the tree (integrate's app as of ~17:45)
  and built twice: with the original renderer ("base") and with the new one. The base
  renderer only gained the `present_over` shim and the per-frame log.
- **Per-frame log.** `EMBER_RENDER_LOG=1` makes `present` log, for every frame, the CPU
  submit time and the `glFinish` time after submit ("GPU").
- **Scenario.** A scripted Home session through the FIFO: 6 spotlight steps (crossfades),
  the first `down` (browse transition), 12 row focus moves, 6 rows down (vertical scroll,
  plus the tail of the dim fade), 7 ups.
- **Earlier baseline.** The original ~100 ms figure in docs/pi-app.md was measured on the
  older pre-integrate app. It matches the base column here.

### GPU ms per frame, avg / p95 / max (number of frames over 16 ms)

Each column adds one change, toggled with runtime knobs in the same binary:

| Phase | base | + per-kind programs | + SDF only on edges | + occlusion culling | + cached layers (no warm) | + warm hook |
|---|---|---|---|---|---|---|
| Spotlight crossfades | 97.9 / 104.8 / 105.5 (36/36) | 55.2 / 58.8 / 63.9 (53/53) | 26.5 / 28.2 / 31.4 (91/91) | 20.0 / 22.4 / 24.7 (89/99) | 13.3 / 17.9 / 32.9 (10/142) | **13.4 / 16.1 / 30.6 (7/134)** |
| First down (browse) | 85.7 / 88.8 / 88.8 (4/4) | 46.0 / 49.4 (5/5) | 22.6 / 26.3 (8/8) | 20.0 / 30.2 (6/6) | 10.2 / 13.7 / 13.7 (0/12) | **11.4 / 23.9 (1/9)** |
| Row focus moves | 84.3 / 84.8 / 84.9 (21/21) | 45.0 / 45.5 (28/28) | 21.8 / 22.3 (39/39) | 16.2 / 17.9 / 20.6 (24/39) | 9.8 / 10.3 / 10.9 (0/66) | **9.8 / 10.4 / 10.8 (0/67)** |
| Rows scroll down | 116.9 / 124.1 (8/8) | 68.8 / 73.8 (11/11) | 33.1 / 36.5 (16/16) | 23.0 / 23.3 / 29.7 (21/21) | 15.0 / 22.6 / 22.8 (3/23) | **13.8 / 15.5 / 22.2 (1/24)** |
| Back up | 98.9 / 126.4 (14/14) | 55.5 / 74.9 (21/21) | 26.4 / 35.0 (32/32) | 19.2 / 23.6 / 37.1 (24/34) | 11.9 / 14.4 / 28.6 (1/48) | **12.0 / 13.8 / 26.4 (2/45)** |

Knobs per column: `EMBER_RENDER=nosplit,nocull,nocache`, then `nocull,nocache`, then `nocache`, then `nowarm`, then none.

**Floors** (from the `EMBER_RENDER_PROF` profiler):
- Clear plus write-out of an empty 1080p frame: 3.3 ms.
- One opaque full-screen layer, flat shader: about 2.5 ms.
- A full-canvas copy of a cached layer: about 4.2 ms.
- A two-texture mix: about 8 ms (bandwidth-bound).
- With the old uber-shader, one full-screen layer took about 19 ms.

**Frames still over 16 ms (with warm):**
- One frame per crossfade: the build of the second layer (F1), about 30 ms.
- Layer rebuilds when an animation starts from a background that was not cached
  (the first `down`, or `back up` into the spotlight): 21–26 ms.

**Frame cadence:**
- Row focus moves, crossfades and the browse transition run at 60 fps (median frame
  interval 17 ms).
- Vertical row scroll ran at 30 fps (33 ms): CPU submit (~6 ms) plus GPU (~14 ms) is more
  than one vblank while the DRM loop drew only after each flip. Since the polish worker's
  pipelined loop it runs at 60 fps (docs/reports/polish.md).

**Idle:** 0 frames between events, measured over 60 s on Home and 30 s in the rows, with and
without warm. Frames came only from the 10 s spotlight auto-cycle bursts and the clock minute.

## What changed

1. **Per-kind programs.** Five small fragment programs replace the uber-shader: flat
   (solid and gradients), texture, glyph, rounded-rect SDF, and textured SDF. Colour maths
   is mediump. Coordinates, UVs and the distance are highp.
2. **SDF only where needed.** A rounded rect is split into a plain cross, where coverage is
   exactly 1, and the SDF runs only on 1.5 px edge bands and the corner squares. A ring
   skips its empty interior.
3. **Occlusion culling.** A piece fully hidden under a later opaque piece is dropped:
   opaque images (alpha checked at decode) and solids at alpha 255. Big flat uniform fills
   are cut around occluders. For example, the full-screen BASE fill shrinks to the strip
   left of the backdrop.
4. **Cached layers** (`src/layer.rs`).
   - The leading run of large quads that is unchanged since the last frame (backdrop, edge
     cover, scrims, dimming, top gradient) is drawn once into an RGBA texture, then copied
     in with one quad. Quads are keyed by signatures; the cache also keys on target size
     and scale, and is invalidated if a texture it sampled is deleted.
   - A uniform full-canvas solid right after the cached run (the browse dim) folds into
     the copy as `layer*(1-a)+c`.
   - Crossfades use F0 (the plain layer) and F1 (the same quads with the fading image at
     full alpha) and draw `mix(F0, F1, a)` over the fading image's rect only. When the fade
     ends, F1 becomes the plain layer.
5. **`warm()`.** Builds or grows the layer while idle (needs the hook above). The layer
   FBOs are created and every program is drawn once on first use, so Mesa compiles its
   variants then and not in the middle of an animation.
6. **`present_over()`.** Draws over the existing framebuffer for video, without clearing.
   It resets the GL state that mpv may leave behind, and never uses layers.
7. **`gpu.rs`.** Picks the EGL config with the fewest samples, then the least depth and
   stencil, and logs it. On the Pi every ARGB config has depth 24 and stencil 8; depth is
   never enabled, so it costs nothing.

## Fidelity

Desktop `--shot` PSNR, new renderer vs base on the same frozen app:
- Home at 7 key states: 83.6–94.9 dB.
- Home at 1366x768, 2560x1440 and 1000x700 (non-integer scales): 75.2 / 85.4 / 75.7 dB.
- Gallery screens: info-show 94.7, jellyfin 85.0, osd 120, keyboard 102.8, trex 87.4,
  settings 96.6, live 88.9 dB.
- Identical with `EMBER_RENDER=forcecache`, which builds and uses the layer cache in
  `capture`.

Pi `--drm --shot`, new vs base, with the clock masked: Home at 6 key states, 70.7–72.5 dB.
Identical with `forcecache`.

Pi live self-check (`EMBER_RENDER=check*`): the layer path's output is read back and
compared with a direct render of the same frame.
- All cached frames, hit and build: 27 frames, ≥ 73.6 dB, max diff 1/255.
- Crossfade frames: first mix frames ≥ 56.5 dB, mid-fade (weight ≥ 0.4) 57.0 dB, max
  diff 2/255.
- Frames with the dim folded into the copy: ≥ 68.8 dB.

## Remaining bottlenecks

- ~~**CPU/GPU serialisation in the DRM loop.**~~ Fixed by the polish worker
  (docs/reports/polish.md): the DRM loop draws frame N+1 while flip N is pending, so the
  period is max(CPU, GPU). Row scroll measured 49.7 % → 96 % single-vblank intervals.
- **Renderer CPU in big frames:** culling ~2 ms (O(n²) over ~1000 pieces), vertex build
  ~1.5 ms, GL calls ~2.4 ms for ~130 draws. Each card image is its own texture and draw;
  a texture atlas for posters would cut draws.
- **One ~30 ms frame per crossfade** (the F1 build). It could be built ahead while idle if
  the renderer knew the next backdrop, for example via a `prefetch_layer` hint.
- **Video under the UI** (`present_over`) always draws in full, with no layers. It costs
  about 3–5 ms of UI on top of mpv's work for an OSD-sized UI. A Home-sized UI over video
  would be about 15–20 ms.
- **Memory.** The two 1080p layer textures (16.6 MB of GPU buffers) are not counted in
  `texture_bytes()`. RSS with the new renderer was 93 MB in the idle run; the base
  renderer's RSS was not measured on the same app.

## Diagnostics

| Variable | What it does |
|---|---|
| `EMBER_RENDER_PROF=N` | Per-program GPU breakdown and layer copy/mix timings, logged every N frames |
| `EMBER_RENDER_LOG=1` | Per frame: submit, GPU, mode, prefix length, and CPU split (plan / cull / build / draw) |
| `EMBER_RENDER=` | Comma-separated knobs: `nosplit`, `nocull`, `nocache`, `nowarm`, `forcecache`, `check`, `checkmix`, `checkmid`, `checkfold` |
