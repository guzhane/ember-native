//! mpv option sets: per-platform profile, video output mode, audio output mode (SPEC §5.7) and
//! the per-file options for Live TV. Kept as plain `(name, value)` lists so they are testable
//! and printable without a running mpv.

/// Platform option set.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Profile {
    /// Desktop dev build: auto-safe hardware decode (VAAPI/NVDEC when available), default audio.
    Desktop,
    /// Orange Pi 3 LTS: V4L2-request (Cedrus) decode, Panfrost-safe GL settings, HDMI ALSA
    /// device with passthrough (docs/phase0-pi.md). The 6.18 HDMI audio path carries only 2-channel
    /// I2S (no HBR, one data line), so multichannel audio goes out as AC-3, never as 3–8 ch LPCM
    /// (docs/audio-passthrough.md).
    Pi,
}

/// Where decoded video goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VideoOutput {
    /// `vo=libmpv`: the app draws video through [`crate::RenderContext`] (desktop FBO, or the Pi
    /// DRM render API with decoded frames on the primary plane).
    RenderApi,
    /// mpv owns the output: `vo=gpu` (with `gpu-context=drm` and the plane split on the Pi).
    /// For standalone tools and probes; the app uses `RenderApi`.
    Native,
    /// `vo=null`: decode without display (tests, probes).
    Null,
}

/// Audio output mode, the Settings menu choice (SPEC §5.7).
///
/// | Mode | Desktop | Pi (6.18 kernel, Grundig DSB 5000) |
/// |---|---|---|
/// | `Passthrough` | bitstream AC-3/E-AC-3, PCM for the rest | bitstream AC-3/E-AC-3 (incl. Atmos JOC); TrueHD, DTS, multichannel FLAC/AAC/LPCM decoded and re-encoded to AC-3 5.1 640k; stereo stays PCM |
/// | `HdmiAuto` | decode, as many PCM channels as the sink takes | decode everything; multichannel re-encoded to AC-3 5.1 (E-AC-3 Atmos is lost), stereo stays PCM |
/// | `StereoPcm` | downmix to 2-ch PCM | downmix to 2-ch PCM, nothing encoded |
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AudioOutput {
    /// Decode everything. Desktop: as many PCM channels as the sink accepts. Pi: multichannel
    /// is re-encoded to AC-3 5.1, because 3–8 ch LPCM is broken on the 6.18 HDMI path.
    HdmiAuto,
    /// Bitstream the codecs the sink decodes (Pi: AC-3, E-AC-3; no TrueHD without HBR, and the
    /// soundbar has no DTS). The rest is decoded; on the Pi multichannel becomes AC-3 5.1.
    Passthrough,
    /// Downmix to 2-channel PCM.
    StereoPcm,
}

/// mpv audio filter re-encoding decoded multichannel audio to an AC-3 IEC 61937 stream. `minch=3`
/// (also mpv's default, spelled out because it is the contract): mono/stereo stays PCM.
pub const AC3_REENCODE_FILTER: &str = "lavcac3enc=tospdif=yes:bitrate=640:minch=3";

/// Options for mpv's built-in scripts. Best-effort: a libmpv built without Lua may lack some, so
/// [`crate::Player::new`] ignores "option not found" for these (and only these).
pub(crate) const BUILTIN_SCRIPTS: [&str; 11] = [
    "osc",
    "load-scripts",
    "ytdl",
    "load-auto-profiles",
    "load-stats-overlay",
    "load-console",
    "load-select",
    "load-commands",
    "load-positioning",
    "load-context-menu",
    "input-builtin-bindings",
];

/// Player construction options. `Debug` hides `secrets` and the values of `extra` (which may hold
/// headers or credentials).
#[derive(Clone)]
pub struct Config {
    pub profile: Profile,
    pub video: VideoOutput,
    pub audio: AudioOutput,
    /// `ao=null`: no audio device (tests, probes on a machine whose sound card is busy).
    pub null_audio: bool,
    /// Codecs bitstreamed in [`AudioOutput::Passthrough`]; `None` = the profile default.
    pub passthrough_codecs: Option<String>,
    /// ALSA/Pulse device override; `None` = the profile default.
    pub audio_device: Option<String>,
    /// Minimum mpv log level forwarded as [`crate::Event::Log`] ("no", "error", "warn", "info", ...).
    pub log_level: &'static str,
    /// Extra options applied last (override anything above).
    pub extra: Vec<(String, String)>,
    /// Exact values replaced by `***` in every [`crate::Event::Log`], `CommandFailed` and
    /// `EndFile` error text, raw and percent-encoded (provider host, account name and password,
    /// API tokens). The pattern rules of [`crate::mask_secrets`] apply on top. Values shorter
    /// than [`crate::MIN_SECRET_LEN`] are ignored.
    pub secrets: Vec<String>,
}

impl std::fmt::Debug for Config {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.debug_struct("Config")
            .field("profile", &self.profile)
            .field("video", &self.video)
            .field("audio", &self.audio)
            .field("null_audio", &self.null_audio)
            .field("passthrough_codecs", &self.passthrough_codecs)
            .field("audio_device", &self.audio_device)
            .field("log_level", &self.log_level)
            .field(
                "extra",
                &self
                    .extra
                    .iter()
                    .map(|(k, _)| format!("{k}=***"))
                    .collect::<Vec<_>>(),
            )
            .field("secrets", &format_args!("<{} values>", self.secrets.len()))
            .finish()
    }
}

impl Config {
    pub fn new(profile: Profile, video: VideoOutput) -> Config {
        Config {
            profile,
            video,
            // Pi: HDMI to the soundbar, bitstream what it decodes. Desktop: speakers/headphones
            // through a sound server, where an AC-3 bitstream has no sink and stalls playback.
            audio: match profile {
                Profile::Pi => AudioOutput::Passthrough,
                Profile::Desktop => AudioOutput::HdmiAuto,
            },
            null_audio: false,
            passthrough_codecs: None,
            audio_device: None,
            log_level: "warn",
            extra: Vec::new(),
            secrets: Vec::new(),
        }
    }

    /// `vo=null`, `ao=null`: fully headless (tests).
    pub fn headless(profile: Profile) -> Config {
        Config {
            null_audio: true,
            ..Config::new(profile, VideoOutput::Null)
        }
    }

    /// Every option to set before `mpv_initialize`, in order.
    pub fn options(&self) -> Vec<(String, String)> {
        let mut o: Vec<(String, String)> = Vec::new();
        let mut set = |k: &str, v: &str| o.push((k.to_string(), v.to_string()));

        // Embedded player: no config files, terminal, key bindings, OSC or idle exit.
        set("config", "no");
        set("terminal", "no");
        set("input-default-bindings", "no");
        set("input-vo-keyboard", "no");
        // Built-in Lua scripts (ytdl hook, auto-profiles, console, stats...) add hooks to every
        // load and threads we don't use; the clipboard backend would talk to Wayland.
        for script in BUILTIN_SCRIPTS {
            set(script, "no");
        }
        set("clipboard-backends", "");
        set("idle", "yes");
        set("keep-open", "no");
        // The app draws its own OSD; mpv's would duplicate it.
        set("osd-level", "0");
        // Pick tracks by the user's language and keep subs off unless forced or chosen.
        set("alang", "en,eng");
        set("slang", "en,eng");
        set("subs-with-matching-audio", "no");
        // Moderate cache: Pi has 2 GB RAM shared with the GPU and the UI's texture cache.
        set("cache", "yes");
        set("demuxer-max-bytes", "48MiB");
        set("demuxer-max-back-bytes", "8MiB");
        set("network-timeout", "15");

        match self.video {
            VideoOutput::RenderApi => set("vo", "libmpv"),
            VideoOutput::Null => set("vo", "null"),
            VideoOutput::Native => {
                set("vo", "gpu");
                if self.profile == Profile::Pi {
                    set("gpu-context", "drm");
                }
            }
        }

        match self.profile {
            Profile::Desktop => {
                set("hwdec", "auto-safe");
            }
            Profile::Pi => {
                set("hwdec", "v4l2request");
                // Panfrost (Mali-T720, GLES2) faults on mpv's rgba16f FBO and advanced scalers.
                set("gpu-dumb-mode", "yes");
                // Dithering adds ~7 ms of GPU to mpv's ~15 ms 1080p pass on the Mali-T720: with
                // it, 24p video plus the OSD missed the vblank and dropped ~4 frames/s. The
                // output is 8 bit and so is the decoded NV12.
                set("dither-depth", "no");
                // HDR10/PQ tone-mapping: mpv's default `auto` (spline/bt.2390 + perceptual gamut
                // mapping + peak computation) pushes Mali-T720 past the 41.7 ms 24p budget and
                // stutters on HDR titles. Cheap algebraic tone-mapping keeps HDR->SDR smooth.
                set("hdr-compute-peak", "no");
                set("tone-mapping", "reinhard");
                set("gamut-mapping-mode", "clip");
                if self.video == VideoOutput::Native {
                    // Only for mpv's own vo=gpu (phase 0). Through the render API on ES 2.0 mpv
                    // has no "rgba8" format and only warns ("FBO format 'rgba8' not found").
                    set("fbo-format", "rgba8");
                }
                // Allwinner H6 DE3: plane 0 (ID 33) is the YUV VI layer (z0); plane 2 (ID 43) is
                // the ARGB UI/OSD overlay (z2). v4l2request-overlay puts decoded frames directly
                // on plane 33 (zero GPU shader work, fixing 50/60 fps and HDR10 frame drops).
                set("gpu-hwdec-interop", "v4l2request-overlay");
                set("drm-drmprime-video-plane", "0");
                set("drm-draw-plane", "2");
                set("audio-device", "alsa/ember_hdmi");
            }
        }
        if let Some(dev) = &self.audio_device {
            set("audio-device", dev);
        }
        if self.null_audio {
            set("ao", "null");
        }
        for (k, v) in self.audio_options(self.audio) {
            set(k, &v);
        }
        drop(set);
        o.extend(self.extra.iter().cloned());
        o
    }

    /// Properties implementing an [`AudioOutput`] mode; also set at runtime when it changes.
    pub fn audio_options(&self, mode: AudioOutput) -> Vec<(&'static str, String)> {
        let spdif = match mode {
            AudioOutput::Passthrough => self
                .passthrough_codecs
                .clone()
                .unwrap_or_else(|| self.default_passthrough().into()),
            AudioOutput::HdmiAuto | AudioOutput::StereoPcm => String::new(),
        };
        // Codec not known yet: the re-encode stays in, and `Player` narrows it per audio track
        // (`audio_filter`) before the decoder starts.
        let af = self.audio_filter(mode, None);
        let channels = match mode {
            AudioOutput::StereoPcm => "stereo",
            AudioOutput::HdmiAuto | AudioOutput::Passthrough => match self.profile {
                // ALSA hw device: whatever layout the HDMI sink's EDID allows.
                Profile::Pi => "auto",
                // Desktop sound servers: let them downmix as configured.
                Profile::Desktop => "auto-safe",
            },
        };
        vec![
            ("audio-spdif", spdif),
            ("audio-channels", channels.to_string()),
            ("af", af.to_string()),
        ]
    }

    /// The sink path can't carry multichannel LPCM, so decoded multichannel audio is sent as AC-3.
    /// Pi: dw-hdmi I2S on 6.18 has one data line and no HBR (docs/audio-passthrough.md).
    pub(crate) fn reencode_multichannel(&self) -> bool {
        self.profile == Profile::Pi
    }

    /// `af` for an audio track of `codec` (`None`: not known yet). The AC-3 re-encode applies
    /// only to audio that mpv decodes to PCM: a codec in `audio-spdif` reaches the filter chain
    /// as an IEC 61937 bitstream already, and `lavcac3enc` in front of it fails ("unsupported
    /// conversion: spdif-eac3 -> floatp") and is disabled for the rest of that audio chain.
    pub fn audio_filter(&self, mode: AudioOutput, codec: Option<&str>) -> &'static str {
        let reencode = matches!(mode, AudioOutput::HdmiAuto | AudioOutput::Passthrough)
            && self.reencode_multichannel();
        if !reencode {
            return "";
        }
        if mode == AudioOutput::Passthrough && codec.is_some_and(|c| self.passes_through(c)) {
            return "";
        }
        AC3_REENCODE_FILTER
    }

    /// Whether `codec` (an FFmpeg codec name from `track-list`) is bitstreamed in
    /// [`AudioOutput::Passthrough`].
    fn passes_through(&self, codec: &str) -> bool {
        let list = self
            .passthrough_codecs
            .as_deref()
            .unwrap_or(self.default_passthrough());
        // mpv's spdif name for DTS covers DTS-HD too; FFmpeg calls both "dts".
        list.split(',').map(str::trim).any(|c| c == codec)
    }

    fn default_passthrough(&self) -> &'static str {
        match self.profile {
            // Grundig DSB 5000 EDID: AC-3, E-AC-3 (Atmos JOC), MAT/TrueHD; no DTS. TrueHD needs
            // HDMI HBR, which the 6.18 dw-hdmi I2S path lacks: it is decoded and re-encoded to
            // AC-3 instead (add it back on a kernel with LibreELEC's HBR/multi-lane patches).
            Profile::Pi => "ac3,eac3",
            Profile::Desktop => "ac3,eac3",
        }
    }
}

/// Audio languages in preference order; the same list as the `alang` option set in
/// [`Config::options`].
pub(crate) const AUDIO_LANGS: [&str; 2] = ["en", "eng"];

/// The audio track mpv will select for a file without an explicit `aid`, predicted from the
/// track list before selection (mpv's `on_preloaded` hook runs before it): the first track
/// in an [`AUDIO_LANGS`] language, else the default-flagged one, else the first. A wrong guess
/// only costs one audio reinit once the real selection is known (`Player` corrects it).
pub(crate) fn predict_audio_track(tracks: &[crate::Track]) -> Option<&crate::Track> {
    let audio = || tracks.iter().filter(|t| t.kind == crate::TrackKind::Audio);
    AUDIO_LANGS
        .iter()
        .find_map(|l| audio().find(|t| t.lang.as_deref() == Some(*l)))
        .or_else(|| audio().find(|t| t.default))
        .or_else(|| audio().next())
}

/// Per-file options for Live TV (HLS / MPEG-TS over HTTP): reconnect inside FFmpeg on drops
/// before mpv ever sees an EOF, small cache so zapping is fast, no pause-for-cache on start.
pub fn live_options() -> Vec<(&'static str, &'static str)> {
    vec![
        // FFmpeg's http protocol: reconnect transient drops (also used by HLS segment fetches).
        (
            "stream-lavf-o",
            "reconnect=1,reconnect_streamed=1,reconnect_on_network_error=1,reconnect_on_http_error=5xx,reconnect_delay_max=4",
        ),
        ("hls-bitrate", "max"),
        ("cache-secs", "8"),
        ("demuxer-readahead-secs", "8"),
        ("cache-pause-initial", "no"),
        ("force-seekable", "no"),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn get<'a>(o: &'a [(String, String)], k: &str) -> Option<&'a str> {
        o.iter()
            .rev()
            .find(|(n, _)| n == k)
            .map(|(_, v)| v.as_str())
    }

    #[test]
    fn pi_profile_matches_phase0() {
        let o = Config::new(Profile::Pi, VideoOutput::RenderApi).options();
        assert_eq!(get(&o, "vo"), Some("libmpv"));
        assert_eq!(get(&o, "hwdec"), Some("v4l2request"));
        assert_eq!(get(&o, "gpu-dumb-mode"), Some("yes"));
        assert_eq!(get(&o, "fbo-format"), None);
        assert_eq!(get(&o, "dither-depth"), Some("no"));
        assert_eq!(get(&o, "audio-device"), Some("alsa/ember_hdmi"));
        assert_eq!(get(&o, "audio-spdif"), Some("ac3,eac3"));
        assert_eq!(get(&o, "af"), Some(AC3_REENCODE_FILTER));
        assert_eq!(get(&o, "gpu-hwdec-interop"), Some("v4l2request-overlay"));
        assert_eq!(get(&o, "drm-drmprime-video-plane"), Some("0"));
        assert_eq!(get(&o, "drm-draw-plane"), Some("2"));
        let native = Config::new(Profile::Pi, VideoOutput::Native).options();
        assert_eq!(get(&native, "gpu-context"), Some("drm"));
        assert_eq!(get(&native, "fbo-format"), Some("rgba8"));
    }

    #[test]
    fn reencode_only_for_decoded_audio() {
        let pi = Config::new(Profile::Pi, VideoOutput::Null);
        let p = AudioOutput::Passthrough;
        assert_eq!(
            pi.audio_filter(p, Some("eac3")),
            "",
            "spdif-eac3 is a bitstream"
        );
        assert_eq!(pi.audio_filter(p, Some("ac3")), "");
        assert_eq!(pi.audio_filter(p, Some("truehd")), AC3_REENCODE_FILTER);
        assert_eq!(pi.audio_filter(p, Some("dts")), AC3_REENCODE_FILTER);
        assert_eq!(
            pi.audio_filter(p, Some("aac")),
            AC3_REENCODE_FILTER,
            "minch keeps stereo PCM"
        );
        assert_eq!(pi.audio_filter(p, None), AC3_REENCODE_FILTER);
        // HdmiAuto decodes everything, E-AC-3 included.
        assert_eq!(
            pi.audio_filter(AudioOutput::HdmiAuto, Some("eac3")),
            AC3_REENCODE_FILTER
        );
        assert_eq!(pi.audio_filter(AudioOutput::StereoPcm, Some("truehd")), "");
        let desk = Config::new(Profile::Desktop, VideoOutput::Null);
        assert_eq!(desk.audio_filter(p, Some("truehd")), "");
        // The alang option and the prediction use the same list.
        let o = pi.options();
        assert_eq!(get(&o, "alang"), Some(AUDIO_LANGS.join(",").as_str()));
    }

    #[test]
    fn predicts_mpv_audio_selection() {
        use crate::{Track, TrackKind};
        let t = |id, lang: Option<&str>, default, codec: &str| Track {
            id,
            kind: TrackKind::Audio,
            lang: lang.map(str::to_string),
            title: None,
            codec: Some(codec.into()),
            codec_profile: None,
            channels: None,
            width: None,
            height: None,
            default,
            forced: false,
            selected: false,
            external: false,
            hearing_impaired: false,
            external_filename: None,
        };
        let ts = vec![
            t(1, Some("ger"), true, "ac3"),
            t(2, Some("eng"), false, "truehd"),
        ];
        assert_eq!(predict_audio_track(&ts).map(|t| t.id), Some(2));
        let ts = vec![t(1, Some("ger"), false, "ac3"), t(2, None, true, "eac3")];
        assert_eq!(predict_audio_track(&ts).map(|t| t.id), Some(2));
        let ts = vec![t(1, None, false, "dts"), t(2, None, false, "eac3")];
        assert_eq!(predict_audio_track(&ts).map(|t| t.id), Some(1));
        assert!(predict_audio_track(&[]).is_none());
    }

    #[test]
    fn audio_modes() {
        let c = Config::new(Profile::Pi, VideoOutput::Null);
        let stereo = c.audio_options(AudioOutput::StereoPcm);
        assert_eq!(
            stereo,
            vec![
                ("audio-spdif", String::new()),
                ("audio-channels", "stereo".into()),
                ("af", String::new()),
            ]
        );
        let auto = c.audio_options(AudioOutput::HdmiAuto);
        assert_eq!(auto[0].1, "");
        assert_eq!(auto[1].1, "auto");
        assert_eq!(auto[2], ("af", AC3_REENCODE_FILTER.to_string()));
    }

    #[test]
    fn pi_audio_never_sends_multichannel_lpcm() {
        let c = Config::new(Profile::Pi, VideoOutput::Null);
        for mode in [
            AudioOutput::Passthrough,
            AudioOutput::HdmiAuto,
            AudioOutput::StereoPcm,
        ] {
            let o = c.audio_options(mode);
            let v = |k: &str| o.iter().find(|(n, _)| *n == k).map(|(_, v)| v.as_str());
            // No HBR on the 6.18 HDMI path: TrueHD must never be bitstreamed, DTS has no sink.
            assert!(!v("audio-spdif").unwrap().contains("truehd"), "{mode:?}");
            assert!(!v("audio-spdif").unwrap().contains("dts"), "{mode:?}");
            // Either downmixed to stereo, or multichannel goes through the AC-3 encoder.
            assert!(
                v("audio-channels") == Some("stereo") || v("af") == Some(AC3_REENCODE_FILTER),
                "{mode:?}"
            );
        }
        assert!(
            AC3_REENCODE_FILTER.contains("minch=3"),
            "stereo must stay PCM"
        );
        let stereo = c.audio_options(AudioOutput::StereoPcm);
        assert_eq!(stereo[2], ("af", String::new()));
    }

    #[test]
    fn desktop_audio_has_no_encoder() {
        let c = Config::new(Profile::Desktop, VideoOutput::Null);
        for mode in [
            AudioOutput::Passthrough,
            AudioOutput::HdmiAuto,
            AudioOutput::StereoPcm,
        ] {
            assert_eq!(c.audio_options(mode)[2], ("af", String::new()), "{mode:?}");
        }
    }

    #[test]
    fn extra_and_headless_override() {
        let mut c = Config::headless(Profile::Pi);
        c.extra.push(("hwdec".into(), "no".into()));
        c.secrets.push("provider.example".into());
        let dbg = format!("{c:?}");
        assert!(
            dbg.contains("hwdec=***") && !dbg.contains("provider.example"),
            "{dbg}"
        );
        let o = c.options();
        assert_eq!(get(&o, "vo"), Some("null"));
        assert_eq!(get(&o, "ao"), Some("null"));
        assert_eq!(get(&o, "hwdec"), Some("no"));
    }
}
