# Audio passthrough on the Orange Pi 3 LTS (H6): TrueHD, Atmos, DTS, multichannel

Investigated 2026-11-29 on `ember-dev` (Armbian kernel `6.18.65-current-sunxi64`, mpv 0.40.0, ffmpeg 7.1.5,
alsa-lib 1.2.14) into the Grundig DSB 5000. Everything here was done without listening. The register dumps
and ALSA state are measured. Anything about what the soundbar does with the signal is marked as inference.

## Verdict

| Stream | Status on this kernel | Evidence |
|---|---|---|
| AC-3 passthrough | Works | phase0 listening test ("Dolby Audio") |
| E-AC-3 passthrough (incl. JOC / Atmos) | Works; the bitstream is carried unchanged | phase0 test + spdif round trip below. The Atmos indicator itself is untested (no JOC sample) |
| **TrueHD / Atmos (MAT) passthrough** | **Not possible** | No HBR mode in dw-hdmi I2S; only one of four I2S data lines enabled |
| **Multichannel LPCM (3–8 ch)** | **Broken** (at most 2 of the channels survive) | Same single-data-line problem, register dump below |
| DTS | No passthrough (soundbar EDID has no DTS); decoding to 5.1 PCM hits the multichannel bug | — |

**ember-player setting until the kernel is patched:**

```
--audio-spdif=ac3,eac3 --af=lavcac3enc
```

(leave `--audio-channels` at its default). TrueHD, DTS, and multichannel AAC/FLAC/PCM are decoded and
re-encoded live to AC-3 5.1 at 640 kbps, which keeps the surround channels. Stereo sources go out as plain PCM:
`lavcac3enc` only encodes input with 3 or more channels. E-AC-3 (Atmos JOC from Jellyfin and streaming
services) and AC-3 still pass through untouched. Verified on the Pi with exactly these flags (hw_params and
mpv `[af]` chain while playing):

| Input | Decoder | ALSA open | Result |
|---|---|---|---|
| E-AC-3 5.1 | `spdif_eac3` | S16, 2 ch, 192 kHz | `spdif-eac3` passthrough. Correction 2026-11-30: the filter did *not* let it through. It failed ("unsupported conversion: spdif-eac3 -> floatp") and mpv disabled it; ember-player now leaves `af` empty for passthrough codecs (docs/reports/audio-volume.md) |
| TrueHD 2.0 | `truehd` | S32, 2 ch, 48 kHz | plain stereo PCM (not encoded) |
| TrueHD 5.1 | `truehd` | S16, 2 ch, 48 kHz | `spdif-ac3` (re-encoded) |
| FLAC 7.1 | `flac` | S16, 2 ch, 48 kHz | `spdif-ac3` (7.1 → 5.1 AC-3) |
| DTS 5.1 | `dca` | S16, 2 ch, 48 kHz | `spdif-ac3` | TrueHD Atmos is lost (lossy 5.1 instead). That is the best this hardware can
do until HBR lands.

`docs/phase0-pi.md` should change accordingly. Its "Use `--audio-spdif=ac3,eac3,truehd`" and "DTS: decode
to multichannel PCM" are both wrong on this kernel (proposal at the end; I have not edited that file).

## 1. Kernel source: what exists and what's missing

The sources were read at `v6.18` mainline plus Armbian's `patch/kernel/archive/sunxi-6.18`. None of the
Armbian patches touch `dw-hdmi-i2s-audio.c`, `sun4i-i2s.c` or `hdmi-codec.c`. (The only dw-hdmi patches,
megous `anx-6.18/0004,0005`, are about hotplug.) The stable delta 6.18 → 6.18.65 was not diffed. The live
register dumps below confirm the behaviour on the running kernel anyway.

The audio path is `sun9i-hdmi` card (megous patch `hdmi-audio-6.18/0001`, Jernej Skrabec) → CPU DAI
`i2s1` (`sun4i-i2s.c`, H6 variant) → codec `hdmi-codec` → `dw-hdmi-i2s-audio.c` → dw-hdmi (design ID
`0x21`, i.e. 2.10a).

**HBR is never selected.** `dw_hdmi_i2s_hw_params()` writes `AUD_CONF0` (lane enables), `AUD_CONF1` (width
and mode) and `AUD_INPUTCLKFS`. It never writes `AUD_CONF2` (0x3103), whose bit 0 is HBR and bit 1 is NLPCM.
dw-hdmi already does HBR, but only in the *General Purpose* audio path (`dw_hdmi_gp_audio_enable()`, used on
i.MX8MP), which sets `GP_CONF2` bit 0 for 8 ch / 192 kHz / non-PCM. The I2S path has no equivalent, and
`HDMI_AUD_CONF0_HBR`/`HBR_*` (0x3400–0x3404) are only masked at init. Also, `dw_hdmi_set_channel_status()`
writes only channel-status bytes 3 and 4 (fs and word length). The non-audio bit and a 768 kHz fs code are
never transmitted.

**Only one of four I2S data lines is used.** dw-hdmi's I2S input expects 8 channels as 4 data lines × 2 slots,
and the driver enables `I2S_EN0..3` for 7–8 ch. On the SoC side, `sun4i-i2s.c` never enables more than
`SDO0` (`CTRL.SDO_EN` = bit 8 only, set in `runtime_resume`). `sun50i_h6_i2s_set_chan_cfg()` puts all
channels on pin 0 (`TX_CHAN_SEL_REG(0)`, `SLOT_NUM = channels`). The card fixes TDM to 2 slots × 32 bit
(`set_tdm_slot(.., 2, 32)`, MCLK 128 fs), so an I2S frame has room for only 2 slots on that one line. Data
lines 1–3 into dw-hdmi carry nothing, so 8-ch PCM, and the 8-ch HBR transport TrueHD needs, cannot work.

**No IEC958 subframe format.** hdmi-codec offers `IEC958_SUBFRAME_LE`, but sun4i-i2s masks the DAI to
S16/S20/S24/S32. ALSA shows `FORMAT: S16_LE S24_LE S32_LE`, so bitstreams go out as raw 16-bit "PCM"
samples, and dw-hdmi inserts the channel status itself (`AUD_CONF2.INSERT_PCUV`, reset value `0x04`), marked
as linear PCM.

### The `ember_hdmi` hook never reaches the kernel (new finding)

`tools/pi/asound.conf` writes mpv's AES0–3 to `IEC958 Playback Default` through a `ctl_elems` hook. In
alsa-lib (`pcm_hooks.c`, `snd_pcm_hooks_hw_params`) the slave's hw_params runs **first** and the
`HW_PARAMS` hooks run **after** it. `hdmi-codec` reads `iec_status` only in `hw_params` (and
dw-hdmi-i2s has no `.prepare`). With `preserve true` the old value comes back on close, so the kernel always
sees the default `AES0=0x04` (PCM).

Measured: in the TrueHD run the audio infoframe CA (`0x1027`) was `0x13`, an ELD speaker allocation that
hdmi-codec computes only for PCM. With the non-audio bit set **before** opening (`iecset -c 2 audio off`, then
an 8-ch open, then restored), CA became `0x00`, the non-PCM branch. Even when it does arrive,
`dw_hdmi_set_channel_status()` would not put the bit on the wire.

**Inference:** AC-3/E-AC-3 work only because the DSB 5000 spots the IEC 61937 Pa/Pb sync words in a stream
flagged as LPCM. The hook does no harm, but its comment overstates what it does. This also matters for the fix:
patch 0500 below, as fetched, changes only `dw_hdmi_i2s_hw_params()` and picks NLPCM/HBR from
`iec.status[0]` there. With today's hook ordering it would never see the non-audio bit. (Dropping `preserve`
does not fix this: the kernel would then see the *previous* stream's bits, so the first TrueHD open after PCM
still misses HBR.) Two ways out:

- **Kernel (clean):** alsa-lib's `snd_pcm_hw_params()` calls `snd_pcm_prepare()` *after* the hooks have run.
  `hdmi_codec_prepare()` already re-reads `iec_status` and calls `ops->prepare`, which dw-hdmi-i2s doesn't
  implement. Adding a `.prepare` op to `dw_hdmi_i2s_ops` that redoes the `hw_params` register setup (as
  `dw-hdmi-gp-audio` does) makes the hook's AES bits count. About 10 lines on top of 0500.
- **Userspace:** write the control before opening the PCM (`iecset -c sun9ihdmi audio off rate 192000`, or the
  equivalent `amixer cset`, in ember-player's audio setup).

On any patched kernel, the first check is: during a TrueHD open, is `0x3103` bit 0 actually set?

## 2. On the Pi: what happens when TrueHD is pushed

The test file was generated on the laptop: `ffmpeg -f lavfi sine … -c:a truehd -strict -2` (5.1 and 2.0, 20 s,
plus an E-AC-3 5.1 640 k file), stored in `~/atmos/`. The device was free (`hw_params: closed`) for every run.

`aplay --dump-hw-params` on `hw:sun9ihdmi,0`: `FORMAT S16_LE S24_LE S32_LE`, `CHANNELS [2 8]`,
`RATE [32000 192000]`. So ALSA does **not** refuse the HBR configuration: the failure is silent.

`mpv --audio-spdif=truehd --ao=alsa --audio-device=alsa/ember_hdmi` (log in `~/atmos/mpv_thd51.log`):

```
[ad] Selected decoder: spdif_truehd - libavformat/spdifenc audio pass-through decoder
[ao/alsa] requested format: 192000 Hz, 7.1 channels, spdif-truehd
[ao/alsa] opening device 'ember_hdmi' => 'ember_hdmi:AES0=6,AES1=130,AES2=0,AES3=14'
/proc/asound/card2/pcm0p/sub0/hw_params: format S16_LE, channels 8, rate 192000, period 4800, buffer 19200
status: RUNNING   measured DMA drain 191 832 frames/s (E-AC-3: 192 003 frames/s at 2 ch)
dmesg: nothing from audio
```

AES3=14 (`0x0e`) is the 192 kHz fs code. For HBR, the channel status normally declares 768 kHz (LE uses
ALSA's `iec958` plugin with `hdmi_mode` for this, and the Amlogic patch below does the same in the kernel).
It doesn't matter here, because these bits never reach the wire anyway.

Registers while playing (debugfs regmap, read-only):

| Register | TrueHD 8 ch/192k | E-AC-3 2 ch/192k | 6 ch PCM/48k | Meaning |
|---|---|---|---|---|
| i2s1 `0x00` CTRL | `00060115` | `00060115` | `00060115` | SDO_EN = line 0 only |
| i2s1 `0x04` FMT0 | `00081f37` | — | `00081f37` | LRCK period 32 → 2 slots per frame |
| i2s1 `0x34` TX_CHAN_SEL(0) | `001700ff` | `00110003` | `0015003f` | 8 / 2 / 6 channels all on line 0 |
| i2s1 `0x38/0x3c/0x40` | `0` | `0` | `0` | lines 1–3 not configured |
| hdmi `0x3100` AUD_CONF0 | `2f` | `21` | `27` | dw-hdmi expects data on 4 / 1 / 3 lines |
| hdmi `0x3101` AUD_CONF1 | `10` | `10` | `10` | 16-bit I2S |
| hdmi `0x3103` AUD_CONF2 | `04` | `04` | `04` | **HBR=0, NLPCM=0**, INSERT_PCUV=1 |
| hdmi `0x1063` FC_AUDSCONF | `01` | `00` | `01` | layout 1 (multichannel sample packets, not HBR packets) |
| hdmi `0x1027` CA | `13` | `00` | `0b` | PCM speaker allocation (non-audio flag not seen) |

So the soundbar receives ordinary 8-ch layout-1 audio sample packets flagged as LPCM. At most the
line-0 slots carry data and lines 1–3 are empty. The MAT/TrueHD burst is split across all 8 subframes, so
it arrives decimated. **Inference:** the soundbar will show no Dolby TrueHD/Atmos lock, and you hear silence or
noise. A listening check is on the checklist below. For 6-ch PCM: at most the two slots that land on line 0
can be audible. Which two isn't determined from the registers (probably FL/FR, possibly a mix), so a
listening test is needed. In any case most channels are lost.

## 3. E-AC-3 JOC (Atmos in DD+)

JOC is carried inside the E-AC-3 frames (EMDF in the independent substream), so passthrough keeps it as
long as the frames are not touched. mpv's path is `ad_spdif` → libavformat `spdifenc`.
`spdif_header_eac3()` `memcpy`s whole frames into the burst buffer until 6 audio blocks are gathered, then
emits one IEC 61937 burst at 4 × 48 kHz = 192 kHz, 2 ch. That matches the `2 ch / 192000` measured above and
fits in the plain 2-ch I2S path, so it needs neither HBR nor the extra lines.

Empirical check: `ffmpeg -c copy -f spdif`, then `ffmpeg -f spdif -i … -c copy -f eac3`, compared against the
`-c copy` elementary stream with `cmp`: **byte-identical**. Limitation: none of `~/testmedia` or my
generated files is JOC (ffmpeg can't encode JOC), so the soundbar's Atmos indicator for DD+ has not been seen.
That is checklist item 1.

## 4. What fixing it takes

LibreELEC already carries the fix, written by Jernej Skrabec (the sunxi audio author), added to LibreELEC.tv
master 2026-09-10 in commit `d103487dc281` ("Allwinner: linux: add HDMI audio card with IEC958/HBR
passthrough"), in `projects/Allwinner/patches/linux/`:

| Patch | What it does | Needed for ember? |
|---|---|---|
| `0500-drm-bridge-dw-hdmi-add-IEC958-and-HBR-I2S-support` (+66/−19) | For `IEC958_SUBFRAME_LE`: width 21 (BPCUV), `AUD_CONF2` = HBR for non-audio 8 ch/192 kHz, else NLPCM for non-audio; HBR enables all 4 lanes | yes |
| `0501-ASoC-hdmi-codec-name-the-component-driver` (+1) | gives hdmi-codec a component name, so 0502 can find it | yes (0502 depends on it) |
| `0502-ASoC-sun4i-i2s-add-HDMI-IEC958-transport` (+216/−15) | exposes `IEC958_SUBFRAME_LE` on HDMI links only, converts ALSA subframes in place to the Synopsys BPCUV layout (`.ack` + `SYNC_APPLPTR`, so the mmap path works too), spreads channels over up to 4 data lines (`set_hdmi_tx`, H3 and H6 variants) | yes. This also fixes multichannel LPCM |
| `0503`/`0505` sunxi-hdmi machine driver + DT `0507`/`0618` | replaces the HACK card | **no**: megous's `sun9i-hdmi-audio` uses the same link (I2S, NB_IF, CBC_CFC, 2 slots × 32 bit, MCLK 128 fs), so it can stay |
| `0514` drop oversample check | AC200 low rates | optional, unrelated |

**Dry run: 0500, 0501, 0502 and 0514 apply cleanly, in sequence, to the v6.18 files** (`patch -p1`, no
fuzz reported). No Armbian sunxi-6.18 patch touches `synopsys/dw-hdmi.h` or `hdmi-codec.c` either.
Estimated work: add these three patches, plus the ~10-line `.prepare` op from section 1 (or the
userspace control-before-open workaround), to an Armbian userpatches build
(`userpatches/kernel/archive/sunxi-6.18/`), then rebuild the `current` kernel. Userspace also changes. 0502 converts only `IEC958_SUBFRAME_LE`, while mpv opens `ember_hdmi` as S16
today. LE's `/usr/share/alsa/cards/sunxi-hdmi.conf` sends AES0 values 2 and 6 (non-audio) through ALSA's
`iec958` plugin (`slave.format IEC958_SUBFRAME_LE`, `hdmi_mode true`) on top of the same hooks PCM, and plain
PCM straight to the hooks PCM. `ember_hdmi` would become that same pair, plus the "control before
hw_params" fix from section 1. Risk: it is new code (Sep 2026), and the subframe conversion runs in the
kernel on every period.

Related work and upstream status:

- **Amlogic (LibreELEC):** `projects/Amlogic/patches/linux/amlogic-0206-drm-bridge-dw-hdmi-support-HBR-on-the-SPDIF-audio-in.patch`
  (Christian Hewitt, Gus Bourg, 2026-09-14). HBR for dw-hdmi's **SPDIF** input: sets SETNLPCM+HBR in
  `AUD_SPDIF1`, scales the input clock, uses the 8-ch allocation, declares 768 kHz. It's a different input
  block, but useful as a reference for the channel-status/CA side that 0500 doesn't touch.
- **Rockchip:** LibreELEC master has no dw-hdmi HBR/IEC958 patch in `projects/Rockchip` (tree searched for
  `hbr|nlpcm|iec958|i2s|audio`). RK3328/RK3399 use the same `dw-hdmi-i2s-audio.c` and share the limitation.
  RK3588 uses `dw-hdmi-qp`, which already handles HBR (the Amlogic patch cites it).
- **Upstream:** not verified. A lore.kernel.org query from here returned nothing (likely bot protection, not
  proof of absence). To check by hand, search `dri-devel` / `linux-sound` / `linux-sunxi` for
  `"IEC958 and HBR I2S support"`, `"sun4i-i2s: add HDMI IEC958 transport"`, `"support HBR on the SPDIF audio
  input"`, or author Jernej Skrabec.

## Applied changes (2026-11-29)

- **ember-player** (`crates/ember-player/src/options.rs`): on the Pi profile, `Passthrough` (the default)
  sets `audio-spdif=ac3,eac3` and `af=lavcac3enc=tospdif=yes:bitrate=640:minch=3` (`AC3_REENCODE_FILTER`).
  `HdmiAuto` sets the same filter without bitstreaming, and `StereoPcm` sets `audio-channels=stereo` with no
  filter. The mode table is in the `AudioOutput` docs and in docs/phase0-pi.md. Desktop is unchanged (no
  filter). Re-verified on the Pi with
  `ember-probe --audio passthrough|hdmi-auto|stereo` (the real `Config`, on `alsa/ember_hdmi`) over E-AC-3 5.1,
  TrueHD 2.0/7.1, FLAC 7.1 and DTS 5.1: every run opened ALSA with 2 channels. E-AC-3 opened as
  `spdif-eac3` 192 kHz (Passthrough), multichannel sources as `spdif-ac3` 48 kHz, stereo as PCM. Once a kernel
  with HBR is in, add `truehd` back to the Pi's `default_passthrough()` and test `reencode_multichannel()`
  (it then becomes false). `dts` stays out (no DTS in the EDID).
- **docs/phase0-pi.md:** audio rows, mpv invocation and a per-mode table updated.
- **tools/pi/asound.conf:** comment corrected (the hook acts too late on 6.18; keep `preserve`). The device
  definition is unchanged. It is installed on the Pi; the previous copy is at `~/atmos/asound.conf.bak-20261129`.
  Real fix: when moving to the patched kernel, adopt LE's `sunxi-hdmi.conf` layout.

## Notes / side effects

- My first test script ran `sudo dmesg -c`, which **cleared the Pi's kernel ring buffer** (around 20 700 s
  uptime). Later runs did not.
- Sound reached the soundbar during testing: 3 TrueHD runs (decimated bitstream flagged as 8-ch LPCM, ≤ 6 s
  each), 2 E-AC-3 runs, 1 stereo PCM run, 1 `lavcac3enc` run (440 Hz tone), 2 silent `aplay` runs, and 5 silent (`anullsrc`) runs to check the recommended flags. The IEC958 control was restored to its prior `AES0=0x04 … AES3=0x01`.
- Unrelated: dmesg shows `usb 5-1: reset full-speed USB device` every ~1.5 s (the XING WEI 2.4G remote
  dongle on `usb-5101400.usb-1`). Worth a look by whoever owns input.
- Test files and scripts: `~/atmos/` on the Pi (`truehd51.mka`, `truehd20.mka`, `eac351.mka`,
  `hbrtest.sh`, `ratetest.sh`, `regtest.sh`, mpv logs).

## Hands-on listening checklist (owner, at the soundbar)

Start at **low volume**: items 2 and 3 deliberately send signals that may come out as noise.

1. **E-AC-3 Atmos (the important one):** play a real DD+ Atmos title from Jellyfin or another service with
   `--audio-spdif=ac3,eac3`. Does the DSB 5000 show "Dolby Atmos" (or "Dolby Audio" only)? Either way, sound
   should be clean.
2. **TrueHD passthrough (expected to fail):** `mpv --no-video --ao=alsa --audio-device=alsa/ember_hdmi
   --audio-spdif=truehd ~/atmos/truehd51.mka`. Expect silence or noise and no TrueHD indicator. Report what
   you hear and see.
3. **Multichannel PCM (expected broken):** `speaker-test -D hw:sun9ihdmi,0 -c 6 -r 48000 -t wav -l 1`.
   Which voices ("Front Left", "Center", "Rear Left"…) can you hear? Expected: front L/R only, or garbled.
4. **Fallback (should work):** `mpv --no-video --ao=alsa --audio-device=alsa/ember_hdmi --audio-spdif=ac3,eac3
   --af=lavcac3enc ~/atmos/truehd51.mka`. Expect "Dolby Audio" and a 440 Hz tone from all speakers. Repeat
   with a real TrueHD and a DTS film to check lip sync and that the CPU keeps up.
5. Stop anything else using `ember_hdmi` first. The device is exclusive.
