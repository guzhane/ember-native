//! Plays a file in a winit window through `mpv_render_context` (desktop render API path).
//!
//!   cargo run -p ember-player --example ember-play -- FILE [--start SECS] [--live] [--exit-on-eof] [--check] [--no-audio]
//!
//! Keys: Space pause, Left/Right ±10 s, Up/Down ±30 s, PgUp/PgDn chapter, A next audio track,
//! S next subtitle (then off), Q/Esc quit.
//!
//! `--check` renders until a few video frames have been drawn, reads back the centre pixel and
//! exits non-zero if it is black: a headless-friendly check that the render path shows video.
//!
//! The loop is event-driven like ember-app: mpv's wakeup and render-update callbacks post winit
//! user events; nothing polls.

use std::num::NonZeroU32;
use std::time::Instant;

use ember_player::{
    Config, Event, LoadRequest, Player, Profile, RenderContext, TrackKind, VideoOutput,
};
use glow::HasContext;
use glutin::config::ConfigTemplateBuilder;
use glutin::context::{ContextAttributesBuilder, PossiblyCurrentContext};
use glutin::display::GetGlDisplay;
use glutin::prelude::*;
use glutin::surface::{Surface, SwapInterval, WindowSurface};
use glutin_winit::{DisplayBuilder, GlWindow};
use raw_window_handle::HasWindowHandle;
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{ElementState, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::keyboard::{Key, NamedKey};
use winit::window::{Window, WindowId};

#[derive(Debug, Clone, Copy)]
enum Wake {
    /// mpv queued events.
    Mpv,
    /// The render context has a new frame or wants a redraw.
    Frame,
}

struct Gfx {
    // Dropped first: the render context must go while its GL context still exists.
    render: RenderContext,
    gl: glow::Context,
    surface: Surface<WindowSurface>,
    context: PossiblyCurrentContext,
    window: Window,
}

struct Args {
    file: String,
    start: Option<f64>,
    live: bool,
    exit_on_eof: bool,
    check: bool,
    no_audio: bool,
}

struct Play {
    args: Args,
    player: Player,
    proxy: EventLoopProxy<Wake>,
    gfx: Option<Gfx>,
    frames: u32,
    error: Option<String>,
}

impl Play {
    fn init(&mut self, event_loop: &ActiveEventLoop) -> Result<Gfx, String> {
        let attrs = Window::default_attributes()
            .with_title("ember-play")
            .with_inner_size(LogicalSize::new(960.0, 540.0));
        let (window, config) = DisplayBuilder::new()
            .with_window_attributes(Some(attrs))
            .build(event_loop, ConfigTemplateBuilder::new(), |mut c| {
                c.next().expect("no GL config")
            })
            .map_err(|e| format!("GL display: {e}"))?;
        let window = window.ok_or("no window")?;
        let handle = window.window_handle().map_err(|e| e.to_string())?.as_raw();
        let display = config.display();
        let ctx = unsafe {
            display.create_context(
                &config,
                &ContextAttributesBuilder::new().build(Some(handle)),
            )
        }
        .map_err(|e| format!("GL context: {e}"))?;
        let surf_attrs = window
            .build_surface_attributes(Default::default())
            .map_err(|e| e.to_string())?;
        let surface = unsafe { display.create_window_surface(&config, &surf_attrs) }
            .map_err(|e| e.to_string())?;
        let context = ctx.make_current(&surface).map_err(|e| e.to_string())?;
        // mpv paces frames itself (render blocks until each frame's display time).
        let _ =
            surface.set_swap_interval(&context, SwapInterval::Wait(NonZeroU32::new(1).unwrap()));
        let gl =
            unsafe { glow::Context::from_loader_function_cstr(|s| display.get_proc_address(s)) };
        let proxy = self.proxy.clone();
        let d = display.clone();
        let render = RenderContext::new_gl(
            &self.player,
            move |name| d.get_proc_address(name),
            Some(Box::new(move || {
                let _ = proxy.send_event(Wake::Frame);
            })),
        )
        .map_err(|e| e.to_string())?;
        Ok(Gfx {
            render,
            gl,
            surface,
            context,
            window,
        })
    }

    fn mpv_events(&mut self, event_loop: &ActiveEventLoop) {
        for e in self.player.drain_events() {
            match e {
                Event::FileLoaded => {
                    let s = self.player.snapshot();
                    println!("loaded: {}", ember_player::mask_secrets(&self.args.file));
                    for t in s.tracks.iter().filter(|t| t.kind != TrackKind::Video) {
                        println!(
                            "  {:?} {} {}{}",
                            t.kind,
                            t.id,
                            t.label(),
                            if t.selected { " *" } else { "" }
                        );
                    }
                }
                Event::PlaybackRestart => {
                    let s = self.player.snapshot();
                    println!(
                        "playing: {} hwdec={}",
                        s.fileinfo().unwrap_or_default(),
                        s.hwdec.as_deref().unwrap_or("no")
                    );
                }
                Event::EndFile { reason, error } => {
                    println!("end: {reason:?} {}", error.unwrap_or_default());
                    if self.args.exit_on_eof
                        && self.player.restart_deadline().is_none()
                        && !self.args.live
                    {
                        event_loop.exit();
                    }
                }
                Event::LiveRestart { attempt, delay } => {
                    println!("live restart #{attempt} in {delay:?}")
                }
                Event::LiveGaveUp => {
                    println!("live stream gave up");
                    if self.args.exit_on_eof {
                        event_loop.exit();
                    }
                }
                Event::CommandFailed { what, error } => eprintln!("mpv {what}: {error}"),
                Event::Log {
                    level,
                    prefix,
                    text,
                } => eprintln!("[{prefix}] {level}: {text}"),
                _ => {}
            }
        }
        // A pending live restart needs a timer wake-up, not a busy loop.
        event_loop.set_control_flow(match self.player.restart_deadline() {
            Some(t) => ControlFlow::WaitUntil(t),
            None => ControlFlow::Wait,
        });
    }

    fn redraw(&mut self, event_loop: &ActiveEventLoop) {
        let Some(g) = self.gfx.as_mut() else { return };
        let size = g.window.inner_size();
        if size.width == 0 || size.height == 0 {
            return;
        }
        if let Err(e) = g
            .render
            .render(0, size.width as i32, size.height as i32, true)
        {
            eprintln!("{e}");
        }
        if self.args.check && self.player.snapshot().time_pos.is_some_and(|t| t >= 1.0) {
            self.frames += 1;
            if self.frames >= 3 {
                let mut px = [0u8; 4];
                unsafe {
                    g.gl.read_pixels(
                        size.width as i32 / 2,
                        size.height as i32 / 2,
                        1,
                        1,
                        glow::RGBA,
                        glow::UNSIGNED_BYTE,
                        glow::PixelPackData::Slice(Some(&mut px)),
                    )
                };
                println!("check: centre pixel rgba{px:?}");
                if px[..3] == [0, 0, 0] {
                    self.error = Some("check failed: centre pixel is black".into());
                }
                event_loop.exit();
            }
        }
        g.window.pre_present_notify();
        if let Err(e) = g.surface.swap_buffers(&g.context) {
            eprintln!("swap: {e}");
        }
        g.render.report_swap();
    }

    fn key(&mut self, key: Key, event_loop: &ActiveEventLoop) {
        let p = &mut self.player;
        let r = match key.as_ref() {
            Key::Named(NamedKey::Space) => p.toggle_pause(),
            Key::Named(NamedKey::ArrowLeft) => p.seek_relative(-10.0),
            Key::Named(NamedKey::ArrowRight) => p.seek_relative(10.0),
            Key::Named(NamedKey::ArrowDown) => p.seek_relative(-30.0),
            Key::Named(NamedKey::ArrowUp) => p.seek_relative(30.0),
            Key::Named(NamedKey::PageUp) => p.seek_chapter(1),
            Key::Named(NamedKey::PageDown) => p.seek_chapter(-1),
            Key::Character("a") => {
                let ids: Vec<i64> = p.snapshot().audio_tracks().map(|t| t.id).collect();
                let next = next_id(&ids, p.snapshot().aid, false);
                p.set_aid(next)
            }
            Key::Character("s") => {
                let ids: Vec<i64> = p.snapshot().sub_tracks().map(|t| t.id).collect();
                let next = next_id(&ids, p.snapshot().sid, true);
                p.set_sid(next)
            }
            Key::Named(NamedKey::Escape) | Key::Character("q") => {
                event_loop.exit();
                Ok(())
            }
            _ => Ok(()),
        };
        if let Err(e) = r {
            eprintln!("{e}");
        }
    }
}

/// Next id after `cur`; wraps to the first (or to "off" when `allow_off`).
fn next_id(ids: &[i64], cur: Option<i64>, allow_off: bool) -> Option<i64> {
    match cur.and_then(|c| ids.iter().position(|i| *i == c)) {
        Some(i) if i + 1 < ids.len() => Some(ids[i + 1]),
        Some(_) if allow_off => None,
        _ => ids.first().copied(),
    }
}

impl ApplicationHandler<Wake> for Play {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.gfx.is_some() {
            return;
        }
        match self.init(event_loop) {
            Ok(g) => self.gfx = Some(g),
            Err(e) => {
                self.error = Some(e);
                event_loop.exit();
                return;
            }
        }
        let mut req = LoadRequest::new(self.args.file.clone());
        req.start = self.args.start;
        req.live = self.args.live;
        if let Err(e) = self.player.load(req) {
            self.error = Some(e.to_string());
            event_loop.exit();
        }
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, wake: Wake) {
        match wake {
            Wake::Mpv => self.mpv_events(event_loop),
            Wake::Frame => {
                if let Some(g) = &self.gfx {
                    if g.render.update() {
                        g.window.request_redraw();
                    }
                }
            }
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::RedrawRequested => self.redraw(event_loop),
            WindowEvent::Resized(_) => {
                if let Some(g) = &self.gfx {
                    g.window.request_redraw();
                }
            }
            WindowEvent::KeyboardInput { event, .. } if event.state == ElementState::Pressed => {
                self.key(event.logical_key, event_loop)
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        // A live restart deadline passed without an mpv wake-up.
        if self
            .player
            .restart_deadline()
            .is_some_and(|t| t <= Instant::now())
        {
            self.mpv_events(event_loop);
        }
    }
}

fn parse_args() -> Result<Args, String> {
    let mut a = Args {
        file: String::new(),
        start: None,
        live: false,
        exit_on_eof: false,
        check: false,
        no_audio: false,
    };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--start" => {
                a.start = Some(
                    it.next()
                        .and_then(|v| v.parse().ok())
                        .ok_or("--start needs seconds")?,
                )
            }
            "--live" => a.live = true,
            "--no-audio" => a.no_audio = true,
            "--exit-on-eof" => a.exit_on_eof = true,
            "--check" => {
                a.check = true;
                a.exit_on_eof = true;
            }
            f if !f.starts_with("--") && a.file.is_empty() => a.file = f.to_string(),
            other => return Err(format!("unknown argument {other}")),
        }
    }
    if a.file.is_empty() {
        return Err(
            "usage: ember-play FILE [--start SECS] [--live] [--exit-on-eof] [--check] [--no-audio]"
                .into(),
        );
    }
    Ok(a)
}

fn main() {
    let args = parse_args().unwrap_or_else(|e| {
        eprintln!("{e}");
        std::process::exit(2)
    });
    let event_loop = EventLoop::<Wake>::with_user_event()
        .build()
        .expect("event loop");
    let mut config = Config::new(Profile::Desktop, VideoOutput::RenderApi);
    config.null_audio = args.no_audio;
    let player = Player::new(config).expect("mpv");
    let proxy = event_loop.create_proxy();
    let wake = proxy.clone();
    player.set_wakeup_callback(move || {
        let _ = wake.send_event(Wake::Mpv);
    });
    let mut play = Play {
        args,
        player,
        proxy,
        gfx: None,
        frames: 0,
        error: None,
    };
    if let Err(e) = event_loop.run_app(&mut play) {
        eprintln!("event loop: {e}");
    }
    // Render context before the player's core (also enforced by the shared Arc).
    play.gfx = None;
    if let Some(e) = play.error {
        eprintln!("{e}");
        std::process::exit(1);
    }
}
