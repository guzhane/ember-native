//! Cached background layers.
//!
//! A frame usually starts with a run of large quads that do not change from one frame to
//! the next: backdrop, scrims, dimming. When the leading run is worth more than a
//! full-canvas copy, it is drawn once into a texture (the plain layer) and each frame
//! copies that in with one opaque quad, then draws the rest.
//!
//! Crossfades: when the frame is the plain layer's quads plus one inserted quad whose
//! tint is a uniform `[a, a, a, a]` (an image fading in), blending is linear in `a` and
//! every later quad of the prefix is fixed, so the prefix equals
//! `mix(F0, F1, a / 255)` with F0 = the plain layer and F1 = the same quads with the
//! fading one at full alpha. F1 is drawn once into the second texture and each frame of
//! the fade is a single two-texture pass. When the fade ends with an opaque image that
//! hides the one it replaced, F1 becomes the plain layer.
//!
//! A uniform full-canvas solid right after the prefix (the browse dimming, which animates
//! on its own) folds into the copy: `layer * (1 - a) + colour`.
//!
//! Signatures cover everything that decides a quad's pixels; the cache also keys on the
//! target size, the scale and a texture generation bumped whenever a GL texture name may
//! be reused. `present_over` never uses layers.

use super::*;

/// Quads covering at least this much of the canvas (after culling) can end a prefix.
const MIN_QUAD: f32 = 0.1 * CANVAS_W * CANVAS_H;
/// Only cache a prefix that draws more than the copy replacing it.
const MIN_PREFIX: f32 = 1.3 * CANVAS_W * CANVAS_H;
/// Re-cache a longer prefix only when it adds this much.
const MIN_GROWTH: f32 = 0.5 * CANVAS_W * CANVAS_H;

/// Copy of a layer, with an optional premultiplied colour folded over it.
pub(super) const FRAG_COPY: &str = "
uniform sampler2D u_tex;
varying HP vec2 v_uv;
varying vec4 v_color;
void main() { gl_FragColor = texture2D(u_tex, v_uv) * (1.0 - v_color.a) + v_color; }
";

/// Crossfade of two layers (`u_t` = weight of the second), colour folded over.
pub(super) const FRAG_MIX: &str = "
uniform sampler2D u_tex;
uniform sampler2D u_tex2;
uniform float u_t;
varying HP vec2 v_uv;
varying vec4 v_color;
void main() {
    vec4 c = mix(texture2D(u_tex, v_uv), texture2D(u_tex2, v_uv), u_t);
    gl_FragColor = c * (1.0 - v_color.a) + v_color;
}
";

#[derive(Clone, Copy)]
pub(super) struct QuadInfo {
    pub sig: u64,
    pub tex: Option<glow::Texture>,
    /// `sig` with a fading tint replaced by full white: the same for every frame of a fade
    /// and equal to the quad's `sig` once the fade is done.
    pub fsig: u64,
    /// Tint alpha, when every corner colour is `[a, a, a, a]` with `a < 255`.
    pub fade: Option<u8>,
    /// Area left after occlusion culling, canvas pixels (set by `cull`).
    pub vis: f32,
    /// Unpadded rect with the offset applied: x0, y0, x1, y1.
    pub rect: [f32; 4],
    /// Draws nothing outside `rect` (no shape, or a square one), and `rect` sits on device
    /// pixel edges.
    pub hard: bool,
    /// At full alpha, covers `rect` with opaque pixels.
    pub opaque_full: bool,
    /// A uniform solid covering the whole canvas, unclipped: its colour.
    pub overlay: Option<[u8; 4]>,
}

impl QuadInfo {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        r: &Renderer,
        tex: Option<glow::Texture>,
        mode: f32,
        rect: Rect,
        uv: [f32; 4],
        colors: [[u8; 4]; 4],
        shape: Option<Shape>,
        grow: bool,
        tex_opaque: bool,
    ) -> QuadInfo {
        use std::hash::{Hash, Hasher};
        let f = |v: f32| v.to_bits();
        let hash = |colors: [[u8; 4]; 4]| {
            let mut h = std::collections::hash_map::DefaultHasher::new();
            (tex, f(mode), [f(rect.x), f(rect.y), f(rect.w), f(rect.h)], uv.map(f), colors).hash(&mut h);
            shape
                .map(|s| [f(s.rect.x), f(s.rect.y), f(s.rect.w), f(s.rect.h), f(s.radius), f(s.stroke)])
                .hash(&mut h);
            (grow, tex_opaque, f(r.off.0), f(r.off.1), r.clip.map(|c| [f(c.x), f(c.y), f(c.w), f(c.h)])).hash(&mut h);
            h.finish()
        };
        let sig = hash(colors);
        let c0 = colors[0];
        let fade = (colors.iter().all(|c| *c == c0) && c0.iter().all(|&v| v == c0[3]) && c0[3] < 255).then_some(c0[3]);
        let fsig = if fade.is_some() { hash([[255; 4]; 4]) } else { sig };
        let (ox, oy) = r.off;
        let q = [rect.x + ox, rect.y + oy, rect.right() + ox, rect.bottom() + oy];
        let s = r.scale;
        let on_grid = |v: f32| ((v * s) - (v * s).round()).abs() < 1e-3;
        let square = match shape {
            None => true,
            Some(sh) => sh.radius <= 0.0 && sh.stroke <= 0.0 && sh.rect == rect,
        };
        let hard = square && r.clip.is_none() && q.iter().all(|&v| on_grid(v));
        let solid = mode == MODE_SOLID;
        let opaque_full = hard
            && ((mode == MODE_IMAGE && tex_opaque) || (solid && colors.iter().all(|c| c[3] == 255)))
            && (fade.is_some() || colors.iter().all(|c| c[3] == 255));
        let covers = q[0] <= 0.0 && q[1] <= 0.0 && q[2] >= CANVAS_W && q[3] >= CANVAS_H;
        let overlay = (solid && covers && r.clip.is_none() && colors.iter().all(|c| *c == c0) && {
            match shape {
                None => true,
                Some(sh) => sh.radius <= 0.0 && sh.stroke <= 0.0 && sh.rect.x + ox <= 0.0 && sh.rect.y + oy <= 0.0
                    && sh.rect.right() + ox >= CANVAS_W && sh.rect.bottom() + oy >= CANVAS_H,
            }
        })
        .then_some(c0);
        QuadInfo { sig, tex, fsig, fade, vis: 0.0, rect: q, hard, opaque_full, overlay }
    }
}

struct Slot {
    fbo: glow::Framebuffer,
    tex: glow::Texture,
}

/// The second layer of a crossfade.
struct Fade {
    slot: usize,
    /// The plain layer's signatures with the fading quad's `fsig` inserted at `k`.
    sigs: Vec<u64>,
    /// The same image once the fade is over: `sigs` without the quads the faded-in one
    /// hides completely (None if it hides nothing for sure).
    after: Option<Vec<u64>>,
}

pub(super) struct Layers {
    slots: [Slot; 2],
    size: (i32, i32),
    scale: f32,
    tex_gen: u64,
    /// Slot and signatures of the plain layer (and a second key it also matches).
    plain: Option<(usize, Vec<u64>, Option<Vec<u64>>)>,
    fade: Option<Fade>,
    /// Textures sampled by the plain and the fade layer.
    plain_tex: Vec<glow::Texture>,
    fade_tex: Vec<glow::Texture>,
}

#[derive(Default)]
pub(super) struct FrameStats {
    /// "-", "hit", "build", "mix", "mix-build".
    pub mode: &'static str,
    pub prefix: usize,
    /// CPU ms: planning, culling, vertex build + upload, GL draw calls.
    pub cpu: [f32; 4],
}

#[derive(Clone, Copy, Debug)]
enum Plan {
    Direct,
    /// Copy the plain layer for quads `..q`, building it first if asked.
    Plain { q: usize, build: bool },
    /// Mix the plain layer and the fade layer for quads `..q`; `k` is the fading quad.
    Mix { q: usize, k: usize, build: bool },
}

impl Renderer {
    /// Draw this frame's quads into `fb` (`w` x `h`, letterboxed), clearing it first if
    /// `clear`. `cache` allows the layer paths; `force` (fidelity checks) caches the
    /// whole leading run of large quads even on a first frame.
    pub(super) unsafe fn render(&mut self, fb: Option<glow::Framebuffer>, w: i32, h: i32, clear: bool, cache: bool, force: bool) {
        let vp = fit_viewport(w as u32, h as u32);
        if self.prof.is_some() {
            self.cull(0);
            self.profile_layers(fb, w, h, vp);
            self.build(0, false, w, h, [0; 4]);
            self.profile(fb, w, h, vp);
        }
        let t0 = std::time::Instant::now();
        let plan = if cache { self.plan(w, h, force, false) } else { Plan::Direct };
        let t1 = std::time::Instant::now();
        let q = match plan {
            Plan::Direct => 0,
            Plan::Plain { q, .. } | Plan::Mix { q, .. } => q,
        };
        let overlay = if q > 0 { self.quads.get(q).and_then(|i| i.overlay) } else { None };
        // Quads drawn after the layer copy.
        let rest = q + overlay.is_some() as usize;
        self.stats = FrameStats {
            mode: match plan {
                Plan::Direct => "-",
                Plan::Plain { build: false, .. } => "hit",
                Plan::Plain { build: true, .. } => "build",
                Plan::Mix { build: false, .. } => "mix",
                Plan::Mix { build: true, .. } => "mix-build",
            },
            prefix: q,
            cpu: [0.0; 4],
        };
        // `rest`, not `q`: a folded fill is never drawn, so nothing should cut it up.
        self.cull(rest);
        let t2 = std::time::Instant::now();
        match plan {
            Plan::Plain { q, build: true } => self.build_plain(q, vp),
            Plan::Mix { q, k, build: true } => self.build_fade(q, k, vp),
            _ => {}
        }
        self.mix_rect = match plan {
            Plan::Mix { k, .. } => {
                let r = self.quads[k].rect;
                Some([r[0] - 2.0, r[1] - 2.0, r[2] + 2.0, r[3] + 2.0])
            }
            _ => None,
        };
        let nb = self.build(rest, q > 0, w, h, overlay.unwrap_or([0; 4]));
        let t3 = std::time::Instant::now();
        let gl = &self.gl;
        gl.bind_framebuffer(glow::FRAMEBUFFER, fb);
        if clear {
            gl.viewport(0, 0, w, h);
            gl.disable(glow::SCISSOR_TEST);
            gl.clear_color(0.0, 0.0, 0.0, 1.0);
            gl.clear(glow::COLOR_BUFFER_BIT);
        }
        gl.viewport(vp.0, vp.1, vp.2, vp.3);
        match plan {
            Plan::Direct => self.draw(&self.batches, self.knobs.filter, vp),
            Plan::Plain { .. } => {
                self.draw_layer(None, vp);
                self.draw(&self.batches[nb..], 0xff, vp);
            }
            Plan::Mix { k, .. } => {
                let t = self.quads[k].fade.unwrap_or(255) as f32 / 255.0;
                self.draw_layer(Some(t), vp);
                self.draw(&self.batches[nb..], 0xff, vp);
            }
        }
        let ms = |a: std::time::Instant, b: std::time::Instant| (b - a).as_secs_f32() * 1e3;
        self.stats.cpu = [ms(t0, t1), ms(t1, t2), ms(t2, t3), ms(t3, std::time::Instant::now())];
        let mid = matches!(plan, Plan::Mix { k, .. } if self.quads[k].fade.unwrap_or(0) >= 100);
        if (self.knobs.check && q > 0)
            || (self.knobs.checkmix && matches!(plan, Plan::Mix { .. }))
            || (self.knobs.checkmid && mid)
            || (self.knobs.checkfold && overlay.is_some())
        {
            self.check(fb, w, h, vp);
        }
        self.prev_sigs.clear();
        self.prev_sigs.extend(self.quads.iter().map(|i| i.sig));
    }

    /// Choose how to draw this frame. Runs the culling pass for visible areas only when
    /// a build is being considered (not on the common cache hit).
    fn plan(&mut self, w: i32, h: i32, force: bool, idle: bool) -> Plan {
        unsafe { self.ensure_layers(w, h) };
        let l = self.layers.as_mut().unwrap();
        if l.size != (w, h) || l.scale != self.scale || l.tex_gen != self.tex_gen {
            l.size = (w, h);
            l.scale = self.scale;
            l.tex_gen = self.tex_gen;
            l.plain = None;
            l.fade = None;
        }
        let sigs: Vec<u64> = self.quads.iter().map(|i| i.sig).collect();
        // The leading run unchanged since the last frame, cut after its last large quad.
        // Boundary by drawn size before culling, so a scrim cut up by the cards over it
        // still counts; worth (below) by what is left after culling.
        let common = if force { sigs.len() } else { sigs.iter().zip(&self.prev_sigs).take_while(|(a, b)| a == b).count() };
        let area = |i: &QuadInfo| (i.rect[2] - i.rect[0]) * (i.rect[3] - i.rect[1]);
        let want = self.quads[..common].iter().rposition(|i| area(i) >= MIN_QUAD).map_or(0, |i| i + 1);

        // A finished fade: its second layer is now the plain one, under both keys (the
        // last fade frame, and the frames after with the hidden image gone).
        if let Some(f) = &l.fade {
            if [Some(&f.sigs), f.after.as_ref()].into_iter().flatten().any(|s| sigs.starts_with(s)) {
                let f = l.fade.take().unwrap();
                l.plain = Some((f.slot, f.sigs, f.after));
                l.plain_tex = std::mem::take(&mut l.fade_tex);
            }
        }
        let mut hit = None;
        let mut mix = None;
        if let Some((_, key, alt)) = &l.plain {
            for ps in [Some(key), alt.as_ref()].into_iter().flatten() {
                if sigs.starts_with(ps) {
                    hit = Some(ps.len());
                    break;
                }
                // The plain layer's quads plus one fading quad inserted at k.
                let n0 = ps.len();
                let k = sigs.iter().zip(ps).take_while(|(a, b)| a == b).count();
                if mix.is_none() && sigs.len() > n0 && self.quads[k].fade.is_some() && sigs[k + 1..=n0] == ps[k..] {
                    let mut fkey = ps.clone();
                    fkey.insert(k, self.quads[k].fsig);
                    let build = l.fade.as_ref().is_none_or(|f| f.sigs != fkey);
                    mix = Some(Plan::Mix { q: n0 + 1, k, build });
                }
            }
        }
        if let Some(have) = hit {
            // Growing a valid layer waits for `warm` (idle), not an animated frame.
            if idle && want > have {
                self.cull(0);
                if self.quads[have..want].iter().map(|i| i.vis).sum::<f32>() >= MIN_GROWTH {
                    return Plan::Plain { q: want, build: true };
                }
            }
            return Plan::Plain { q: have, build: false };
        }
        if let Some(m) = mix {
            return m;
        }
        if want > 0 {
            self.cull(0);
            if force || self.quads[..want].iter().map(|i| i.vis).sum::<f32>() >= MIN_PREFIX {
                return Plan::Plain { q: want, build: true };
            }
        }
        Plan::Direct
    }

    /// The two layer textures, sized for the target (created on first use).
    unsafe fn ensure_layers(&mut self, w: i32, h: i32) {
        if self.layers.as_ref().is_some_and(|l| l.size == (w, h)) {
            return;
        }
        let gl = &self.gl;
        if let Some(l) = self.layers.take() {
            for s in l.slots {
                gl.delete_framebuffer(s.fbo);
                gl.delete_texture(s.tex);
            }
        }
        let slot = || {
            let tex = gl.create_texture().expect("layer texture");
            gl.bind_texture(glow::TEXTURE_2D, Some(tex));
            gl.tex_image_2d(
                glow::TEXTURE_2D,
                0,
                glow::RGBA as i32,
                w,
                h,
                0,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelUnpackData::Slice(None),
            );
            for (k, v) in [
                (glow::TEXTURE_MIN_FILTER, glow::NEAREST),
                (glow::TEXTURE_MAG_FILTER, glow::NEAREST),
                (glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE),
                (glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE),
            ] {
                gl.tex_parameter_i32(glow::TEXTURE_2D, k, v as i32);
            }
            let fbo = gl.create_framebuffer().expect("layer framebuffer");
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(fbo));
            gl.framebuffer_texture_2d(glow::FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, Some(tex), 0);
            Slot { fbo, tex }
        };
        let slots = [slot(), slot()];
        // Mesa compiles a program's variant for a framebuffer format on its first draw
        // there: do that now with an invisible quad per program, not in the middle of the
        // first animated frame that builds a layer.
        let v = Vertex { pos: [0.0, 0.0], uv: [0.0; 2], local: [0.0; 2], half: [1.0e5; 2], shape: [0.0; 4], color: [0; 4] };
        let p1 = Vertex { pos: [1.0, 0.0], ..v };
        let p2 = Vertex { pos: [1.0, 1.0], ..v };
        self.verts.clear();
        self.verts.extend_from_slice(&[v, p1, p2]);
        let bytes = std::slice::from_raw_parts(self.verts.as_ptr() as *const u8, 3 * std::mem::size_of::<Vertex>());
        gl.bind_buffer(glow::ARRAY_BUFFER, Some(self.vbo));
        gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, bytes, glow::STREAM_DRAW);
        let vp = fit_viewport(w as u32, h as u32);
        for s in &slots {
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(s.fbo));
            gl.viewport(vp.0, vp.1, vp.2, vp.3);
            self.draw(&[], 0xff, vp);
            gl.active_texture(glow::TEXTURE1);
            gl.bind_texture(glow::TEXTURE_2D, Some(self.fonts.tex));
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, Some(self.fonts.tex));
            for p in self.programs.iter().chain(&self.layer_progs) {
                gl.use_program(Some(p.id));
                gl.draw_arrays(glow::TRIANGLES, 0, 3);
            }
        }
        self.layers = Some(Layers { slots, size: (w, h), scale: self.scale, tex_gen: self.tex_gen, plain: None, fade: None, plain_tex: Vec::new(), fade_tex: Vec::new() });
    }

    /// The slot not holding the plain layer (it is never the one being read this frame).
    fn free_slot(&self) -> usize {
        match self.layers.as_ref().and_then(|l| l.plain.as_ref()) {
            Some((s, _, _)) => 1 - s,
            None => 0,
        }
    }

    /// Draw quads `..q` into the free slot and make it the plain layer.
    unsafe fn build_plain(&mut self, q: usize, vp: (i32, i32, i32, i32)) {
        let slot = self.free_slot();
        self.draw_prefix(slot, q, None, vp);
        let sigs = self.quads[..q].iter().map(|i| i.sig).collect();
        let texs = self.quads[..q].iter().filter_map(|i| i.tex).collect();
        let l = self.layers.as_mut().unwrap();
        l.fade = None;
        l.plain = Some((slot, sigs, None));
        l.plain_tex = texs;
    }

    /// Draw quads `..q` with quad `k` at full alpha into the free slot: the fade layer.
    unsafe fn build_fade(&mut self, q: usize, k: usize, vp: (i32, i32, i32, i32)) {
        let slot = self.free_slot();
        self.draw_prefix(slot, q, Some(k), vp);
        let key: Vec<u64> = (0..q).map(|i| if i == k { self.quads[i].fsig } else { self.quads[i].sig }).collect();
        // Once the fade is over the faded-in quad is drawn alone; if it is opaque with
        // hard edges, the quads it covers no longer change the picture.
        let kq = self.quads[k];
        let after = kq.opaque_full.then(|| {
            (0..q)
                .filter(|&i| {
                    let qi = &self.quads[i];
                    !(i < k && qi.hard && contains(kq.rect, qi.rect))
                })
                .map(|i| if i == k { kq.fsig } else { self.quads[i].sig })
                .collect::<Vec<_>>()
        });
        let after = after.filter(|a| a.len() < key.len());
        let texs = self.quads[..q].iter().filter_map(|i| i.tex).collect();
        let l = self.layers.as_mut().unwrap();
        l.fade = Some(Fade { slot, sigs: key, after });
        l.fade_tex = texs;
    }

    /// Render the pieces of quads `..q` (with quad `full` at full alpha) into a slot.
    unsafe fn draw_prefix(&mut self, slot: usize, q: usize, full: Option<usize>, vp: (i32, i32, i32, i32)) {
        let (w, h) = self.layers.as_ref().unwrap().size;
        // Temporarily swap in the prefix pieces as the drawn list.
        let mut prefix: Vec<Piece> = self.drawn.iter().filter(|p| p.alive && (p.quad as usize) < q).copied().collect();
        if let Some(k) = full {
            for p in prefix.iter_mut().filter(|p| p.quad as usize == k) {
                for v in p.v.iter_mut() {
                    v.color = [255; 4];
                }
            }
        }
        let saved = std::mem::replace(&mut self.drawn, prefix);
        self.build(usize::MAX, false, w, h, [0; 4]);
        self.drawn = saved;
        let gl = &self.gl;
        let fbo = self.layers.as_ref().unwrap().slots[slot].fbo;
        gl.bind_framebuffer(glow::FRAMEBUFFER, Some(fbo));
        gl.viewport(0, 0, w, h);
        gl.disable(glow::SCISSOR_TEST);
        gl.clear_color(0.0, 0.0, 0.0, 1.0);
        gl.clear(glow::COLOR_BUFFER_BIT);
        gl.viewport(vp.0, vp.1, vp.2, vp.3);
        self.draw(&self.batches, 0xff, vp);
    }

    /// Append the full-canvas layer quads: UVs sample the layer 1:1 where the viewport
    /// sits in it (GL textures run bottom-up); `overlay` rides in the colour. With
    /// `mix_rect` set, the first quad covers just that rect (where the two layers of a
    /// crossfade differ) and up to four more cover the rest of the canvas.
    pub(super) fn push_layer_quad(&mut self, w: i32, h: i32, overlay: [u8; 4]) {
        let (vx, vy, vw, vh) = fit_viewport(w as u32, h as u32);
        let (u0, u1) = (vx as f32 / w as f32, (vx + vw) as f32 / w as f32);
        let (v0, v1) = ((vy + vh) as f32 / h as f32, vy as f32 / h as f32);
        let v = |x: f32, y: f32| Vertex {
            pos: [x, y],
            uv: [u0 + (u1 - u0) * x / CANVAS_W, v0 + (v1 - v0) * y / CANVAS_H],
            local: [0.0; 2],
            half: [1.0e5; 2],
            shape: [0.0; 4],
            color: overlay,
        };
        let canvas = [0.0, 0.0, CANVAS_W, CANVAS_H];
        let rects: Vec<[f32; 4]> = match self.mix_rect {
            None => vec![canvas],
            Some(m) => {
                let m = isect(m, canvas);
                vec![
                    m,
                    [0.0, 0.0, CANVAS_W, m[1]],
                    [0.0, m[3], CANVAS_W, CANVAS_H],
                    [0.0, m[1], m[0], m[3]],
                    [m[2], m[1], CANVAS_W, m[3]],
                ]
            }
        };
        self.layer_start = self.verts.len() as i32;
        for r in rects.into_iter().filter(|r| r[0] < r[2] && r[1] < r[3]) {
            let (tl, tr, br, bl) = (v(r[0], r[1]), v(r[2], r[1]), v(r[2], r[3]), v(r[0], r[3]));
            self.verts.extend_from_slice(&[tl, tr, br, tl, br, bl]);
        }
    }

    /// Draw the layer quads: a copy of the plain layer, or with `mix`, the crossfade
    /// towards the fade layer inside `mix_rect` and the copy around it.
    unsafe fn draw_layer(&self, mix: Option<f32>, vp: (i32, i32, i32, i32)) {
        let l = self.layers.as_ref().unwrap();
        let plain = l.slots[l.plain.as_ref().unwrap().0].tex;
        let (start, end) = (self.layer_start, self.verts.len() as i32);
        let gl = &self.gl;
        self.draw(&[], 0xff, vp); // common state
        gl.active_texture(glow::TEXTURE0);
        gl.bind_texture(glow::TEXTURE_2D, Some(plain));
        let mut copy_from = start;
        if let (Some(t), Some(f)) = (mix, l.fade.as_ref()) {
            let prog = &self.layer_progs[1];
            gl.use_program(Some(prog.id));
            gl.uniform_4_f32(prog.u_view.as_ref(), 2.0 / CANVAS_W, -2.0 / CANVAS_H, -1.0, 1.0);
            gl.uniform_1_f32(gl.get_uniform_location(prog.id, "u_t").as_ref(), t);
            gl.active_texture(glow::TEXTURE1);
            gl.bind_texture(glow::TEXTURE_2D, Some(l.slots[f.slot].tex));
            gl.active_texture(glow::TEXTURE0);
            gl.draw_arrays(glow::TRIANGLES, start, 6);
            copy_from = start + 6;
        }
        if end > copy_from {
            let prog = &self.layer_progs[0];
            gl.use_program(Some(prog.id));
            gl.uniform_4_f32(prog.u_view.as_ref(), 2.0 / CANVAS_W, -2.0 / CANVAS_H, -1.0, 1.0);
            gl.draw_arrays(glow::TRIANGLES, copy_from, end - copy_from);
        }
    }

    /// These textures were deleted: their names may come back for other images, so a
    /// layer that sampled one can no longer be matched by signature.
    pub(super) fn forget_textures(&mut self, gone: &[glow::Texture]) {
        let Some(l) = self.layers.as_mut() else { return };
        if l.plain_tex.iter().any(|t| gone.contains(t)) {
            l.plain = None;
            l.fade = None;
        }
        if l.fade_tex.iter().any(|t| gone.contains(t)) {
            l.fade = None;
        }
    }

    /// Build the plain layer for the last presented frame if it would be built on the
    /// next animated frame anyway. Call when going idle (after the last frame's swap):
    /// the GPU does the work while nothing is on screen to wait for it, and the next
    /// animation starts without a slow first frame. Returns true if it drew anything.
    pub fn warm(&mut self) -> bool {
        let (w, h) = self.last_size;
        if w <= 0 || h <= 0 || self.knobs.nocache || self.knobs.nowarm || self.quads.is_empty() || self.warmed == self.frame {
            return false;
        }
        self.warmed = self.frame;
        unsafe {
            // As if the frame were drawn again unchanged.
            self.prev_sigs = self.quads.iter().map(|i| i.sig).collect();
            let built = match self.plan(w, h, false, true) {
                Plan::Plain { q, build: true } => {
                    self.cull(q);
                    let vp = fit_viewport(w as u32, h as u32);
                    self.build_plain(q, vp);
                    self.gl.flush();
                    true
                }
                _ => false,
            };
            // Leave the default framebuffer bound for whoever draws next.
            self.gl.bind_framebuffer(glow::FRAMEBUFFER, None);
            built
        }
    }

    /// `EMBER_RENDER=check`: draw this frame directly into a scratch target and compare
    /// with what the layer path left in `fb`; log the PSNR.
    unsafe fn check(&mut self, fb: Option<glow::Framebuffer>, w: i32, h: i32, vp: (i32, i32, i32, i32)) {
        let gl = &self.gl;
        let read = |gl: &glow::Context| {
            let mut px = vec![0u8; (w * h * 4) as usize];
            gl.pixel_store_i32(glow::PACK_ALIGNMENT, 1);
            gl.read_pixels(0, 0, w, h, glow::RGBA, glow::UNSIGNED_BYTE, glow::PixelPackData::Slice(Some(&mut px)));
            px
        };
        gl.bind_framebuffer(glow::FRAMEBUFFER, fb);
        let got = read(gl);
        let tex = gl.create_texture().unwrap();
        gl.bind_texture(glow::TEXTURE_2D, Some(tex));
        gl.tex_image_2d(glow::TEXTURE_2D, 0, glow::RGBA as i32, w, h, 0, glow::RGBA, glow::UNSIGNED_BYTE, glow::PixelUnpackData::Slice(None));
        let fbo = gl.create_framebuffer().unwrap();
        gl.bind_framebuffer(glow::FRAMEBUFFER, Some(fbo));
        gl.framebuffer_texture_2d(glow::FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, Some(tex), 0);
        self.cull(0);
        self.build(0, false, w, h, [0; 4]);
        let gl = &self.gl;
        gl.viewport(0, 0, w, h);
        gl.disable(glow::SCISSOR_TEST);
        gl.clear_color(0.0, 0.0, 0.0, 1.0);
        gl.clear(glow::COLOR_BUFFER_BIT);
        gl.viewport(vp.0, vp.1, vp.2, vp.3);
        self.draw(&self.batches, 0xff, vp);
        let want = read(gl);
        gl.bind_framebuffer(glow::FRAMEBUFFER, fb);
        gl.delete_framebuffer(fbo);
        gl.delete_texture(tex);
        // RGB only: the scanout buffer's alpha may be BGRA-swizzled but is 1 everywhere.
        let (mut se, mut n, mut worst) = (0f64, 0f64, 0u8);
        for (a, b) in got.as_chunks::<4>().0.iter().zip(want.as_chunks::<4>().0) {
            for c in 0..3 {
                let d = a[c].abs_diff(b[c]);
                worst = worst.max(d);
                se += (d as f64) * (d as f64);
                n += 1.0;
            }
        }
        let mse = se / n.max(1.0);
        let psnr = if mse == 0.0 { f64::INFINITY } else { 10.0 * (255.0f64 * 255.0 / mse).log10() };
        eprintln!("ember-render check: {} prefix={} psnr={:.1} dB max-diff={}", self.stats.mode, self.stats.prefix, psnr, worst);
    }

    /// Profiling: the layer copy and the layer mix alone (full canvas), if layers exist.
    pub(super) unsafe fn profile_layers(&mut self, fb: Option<glow::Framebuffer>, w: i32, h: i32, vp: (i32, i32, i32, i32)) {
        let Some(l) = self.layers.as_ref() else { return };
        if l.size != (w, h) {
            return;
        }
        let (t0, t1) = (l.slots[0].tex, l.slots[1].tex);
        self.verts.clear();
        self.mix_rect = None;
        self.push_layer_quad(w, h, [0; 4]);
        let gl = &self.gl;
        gl.bind_buffer(glow::ARRAY_BUFFER, Some(self.vbo));
        let bytes = std::slice::from_raw_parts(self.verts.as_ptr() as *const u8, 6 * std::mem::size_of::<Vertex>());
        gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, bytes, glow::STREAM_DRAW);
        let run = |r: &Self, prog: usize, two: bool, blend: bool| {
            let gl = &r.gl;
            r.draw(&[], 0xff, vp);
            if !blend {
                gl.disable(glow::BLEND);
            }
            let p = &r.layer_progs[prog];
            gl.use_program(Some(p.id));
            gl.uniform_4_f32(p.u_view.as_ref(), 2.0 / CANVAS_W, -2.0 / CANVAS_H, -1.0, 1.0);
            gl.uniform_1_f32(gl.get_uniform_location(p.id, "u_t").as_ref(), 0.5);
            gl.disable_vertex_attrib_array(4);
            gl.vertex_attrib_4_f32(4, 0.5, 0.0, 0.0, 0.0);
            gl.active_texture(glow::TEXTURE1);
            gl.bind_texture(glow::TEXTURE_2D, Some(if two { t1 } else { t0 }));
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, Some(t0));
            gl.draw_arrays(glow::TRIANGLES, 0, 6);
            gl.enable_vertex_attrib_array(4);
        };
        self.timed("L-copy", fb, w, h, vp, &|r| run(r, 0, false, true));
        self.timed("L-mix", fb, w, h, vp, &|r| run(r, 1, true, true));
        self.timed("L-mix-same", fb, w, h, vp, &|r| run(r, 1, false, true));
        self.timed("L-copy-noblend", fb, w, h, vp, &|r| run(r, 0, false, false));
        self.timed("L-2pass", fb, w, h, vp, &|r| {
            run(r, 0, false, false);
            r.gl.enable(glow::BLEND);
            r.gl.blend_color(0.0, 0.0, 0.0, 0.5);
            r.gl.blend_func(glow::CONSTANT_ALPHA, glow::ONE_MINUS_CONSTANT_ALPHA);
            r.gl.bind_texture(glow::TEXTURE_2D, Some(t1));
            r.gl.draw_arrays(glow::TRIANGLES, 0, 6);
            r.gl.blend_func(glow::ONE, glow::ONE_MINUS_SRC_ALPHA);
        });
        self.timed("L-mix-noblend", fb, w, h, vp, &|r| run(r, 1, true, false));
        self.gl.enable(glow::BLEND);
    }
}
