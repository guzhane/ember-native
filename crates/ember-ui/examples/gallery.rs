//! Gallery: shows one ember-ui screen alone with its sample data, in a window or as a
//! `--shot` PNG. Adapted from ember-app's desktop backend (same GLES2 setup, same
//! event-driven loop). Every non-trivial `Outcome` is printed to stdout.
//!
//!   cargo run -p ember-ui --example gallery -- --screen info-movie
//!   cargo run -p ember-ui --example gallery -- --screen trex --keys down,right --shot /tmp/t.png
//!
//! Screens: see `ember_ui::gallery::SCREENS`. Art: `--art DIR` (default ../kodi-skin/design/img).

use std::num::NonZeroU32;
use std::sync::Arc;
use std::time::{Duration, Instant};

use glutin::config::{Api, ConfigTemplateBuilder};
use glutin::context::{ContextApi, ContextAttributesBuilder, PossiblyCurrentContext, Version};
use glutin::display::GetGlDisplay;
use glutin::prelude::*;
use glutin::surface::{Surface, SwapInterval, WindowSurface};
use glutin_winit::{DisplayBuilder, GlWindow};
use raw_window_handle::HasWindowHandle;
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{ElementState, StartCause, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{Key as WKey, NamedKey};
use winit::window::{Window, WindowId};

use ember_core::Key;
use ember_core::Color;
use ember_render::{glow, Renderer};

use ember_core::color::tokens as c;
use ember_core::Rect;
use ember_render::{Fit, ImageReq, CANVAS_H, CANVAS_W};
use ember_ui::{widgets, Outcome, Screen};

struct Args {
    screen: String,
    art: String,
    shot: Option<std::path::PathBuf>,
    keys: Vec<Key>,
    shot_size: (u32, u32),
    stats: bool,
}

fn parse_args() -> Result<Args, String> {
    let mut args = Args {
        screen: String::new(),
        art: concat!(env!("CARGO_MANIFEST_DIR"), "/../../../kodi-skin/design/img").to_string(),
        shot: None,
        keys: Vec::new(),
        shot_size: (1920, 1080),
        stats: false,
    };
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        let mut value = |name: &str| it.next().ok_or(format!("{name} needs a value"));
        match a.as_str() {
            "--screen" => args.screen = value("--screen")?,
            "--art" => args.art = value("--art")?,
            "--shot" => args.shot = Some(value("--shot")?.into()),
            "--keys" => {
                for k in value("--keys")?.split(',').filter(|k| !k.trim().is_empty()) {
                    args.keys.push(Key::parse(k).ok_or(format!("unknown key '{k}'"))?);
                }
            }
            "--shot-size" => {
                let v = value("--shot-size")?;
                let (w, h) = v.split_once('x').ok_or(format!("bad --shot-size '{v}'"))?;
                let p = |n: &str| n.parse::<u32>().ok().filter(|n| *n > 0);
                args.shot_size = p(w).zip(p(h)).ok_or(format!("bad --shot-size '{v}'"))?;
            }
            "--stats" => args.stats = true,
            other => return Err(format!("unknown argument '{other}'")),
        }
    }
    if args.screen.is_empty() {
        return Err(format!("--screen NAME is required; one of: {}", ember_ui::gallery::SCREENS.join(", ")));
    }
    Ok(args)
}

/// The gallery's stand-in for the app shell: backdrop for transparent screens, the screen,
/// and the top menu for page screens.
fn draw_all(screen: &dyn Screen, art: &str, r: &mut Renderer, now: Instant) {
    let full = Rect::new(0.0, 0.0, CANVAS_W, CANVAS_H);
    r.fill(full, 0.0, c::BASE);
    if screen.transparent() {
        // Stands in for the video frame or the screen below a modal.
        let req = ImageReq::file(&format!("{art}/show_bg.jpg"), 1920, 1080, Fit::Cover { fx: 50, fy: 50 });
        r.image(&req, full, 0.0, Color::WHITE);
    }
    screen.draw(r, now);
    if let Some(page) = screen.page() {
        widgets::top_menu(r, page, None, "20:30");
    }
}

fn report(o: Outcome) -> bool {
    match o {
        Outcome::Ignored | Outcome::Consumed => false,
        Outcome::Changed => true,
        other => {
            println!("outcome: {other:?}");
            true
        }
    }
}

/// Sent by image decode threads to wake the loop.
#[derive(Debug)]
struct ImageReady;

struct Gfx {
    window: Window,
    surface: Surface<WindowSurface>,
    context: PossiblyCurrentContext,
    renderer: Renderer,
}

struct Harness {
    args: Args,
    waker: ember_render::Waker,
    app: Box<dyn Screen>,
    gfx: Option<Gfx>,
    dirty: bool,
    next_stats: Instant,
    error: Option<String>,
}

impl Harness {
    fn init_gfx(&mut self, event_loop: &ActiveEventLoop) -> Result<Gfx, String> {
        let attrs = Window::default_attributes()
            .with_title("ember-ui gallery")
            .with_inner_size(LogicalSize::new(1280.0, 720.0));
        let template = ConfigTemplateBuilder::new().with_api(Api::GLES2);
        let (window, config) = DisplayBuilder::new()
            .with_window_attributes(Some(attrs))
            .build(event_loop, template, |mut configs| {
                configs.next().expect("no GL config")
            })
            .map_err(|e| format!("GL display: {e}"))?;
        let window = window.ok_or("window was not created")?;
        let handle = window.window_handle().map_err(|e| e.to_string())?.as_raw();
        let display = config.display();

        // GLES2 on the desktop too, so the dev build runs the same shaders as Mali-T720.
        let ctx_attrs = ContextAttributesBuilder::new()
            .with_context_api(ContextApi::Gles(Some(Version::new(2, 0))))
            .build(Some(handle));
        let context = unsafe { display.create_context(&config, &ctx_attrs) }
            .map_err(|e| format!("GL context: {e}"))?;
        let surf_attrs = window
            .build_surface_attributes(Default::default())
            .map_err(|e| e.to_string())?;
        let surface = unsafe { display.create_window_surface(&config, &surf_attrs) }
            .map_err(|e| format!("GL surface: {e}"))?;
        let context = context
            .make_current(&surface)
            .map_err(|e| format!("make current: {e}"))?;

        // On Wayland, redraws are paced by frame callbacks (see `pre_present_notify` in
        // `redraw`); a blocking swap there would stall the loop whenever the window is hidden.
        let interval = if is_wayland(event_loop) {
            SwapInterval::DontWait
        } else {
            SwapInterval::Wait(NonZeroU32::new(1).unwrap())
        };
        if let Err(e) = surface.set_swap_interval(&context, interval) {
            eprintln!("ember: swap interval: {e}");
        }

        let gl =
            unsafe { glow::Context::from_loader_function_cstr(|s| display.get_proc_address(s)) };
        let renderer = Renderer::new(gl, self.waker.clone())?;
        Ok(Gfx {
            window,
            surface,
            context,
            renderer,
        })
    }

    /// `--shot`: draw offscreen until every image has decoded, then save and quit.
    fn try_shot(&mut self, event_loop: &ActiveEventLoop) {
        let (Some(gfx), Some(path)) = (self.gfx.as_mut(), self.args.shot.as_ref()) else {
            return;
        };
        // Far enough ahead that every tween has settled.
        let settled = Instant::now() + Duration::from_secs(5);
        loop {
            gfx.renderer.poll();
            let (sw, sh) = self.args.shot_size;
            gfx.renderer.begin(ember_render::scale_for(sw, sh));
            draw_all(&*self.app, &self.args.art, &mut gfx.renderer, settled);
            let pixels = gfx.renderer.capture(sw, sh);
            if gfx.renderer.images_pending() > 0 {
                return; // an ImageReady wake-up brings us back
            }
            // One more pass picks up images that landed during this one.
            if gfx.renderer.poll() {
                continue;
            }
            match ember_render::save_png(path, sw, sh, &pixels) {
                Ok(()) => println!("wrote {}", path.display()),
                Err(e) => self.error = Some(format!("{}: {e}", path.display())),
            }
            event_loop.exit();
            return;
        }
    }

    fn redraw(&mut self) {
        let Some(gfx) = self.gfx.as_mut() else { return };
        let now = Instant::now();
        let size = gfx.window.inner_size();
        if size.width == 0 || size.height == 0 {
            return;
        }
        gfx.renderer.poll();
        gfx.renderer
            .begin(ember_render::scale_for(size.width, size.height));
        draw_all(&*self.app, &self.args.art, &mut gfx.renderer, now);
        let again = gfx.renderer.present(size.width, size.height);
        // Asks the compositor for a frame callback, which is what makes winit pace the
        // next RedrawRequested to the display instead of spinning.
        gfx.window.pre_present_notify();
        if let Err(e) = gfx.surface.swap_buffers(&gfx.context) {
            eprintln!("ember: swap buffers: {e}");
        }
        self.dirty = again || self.app.animating(now);
    }

    fn stats(&mut self, now: Instant) {
        if !self.args.stats || now < self.next_stats {
            return;
        }
        self.next_stats = now + Duration::from_secs(5);
        if let Some(gfx) = &self.gfx {
            eprintln!(
                "stats: frames={} textures={:.1}MB pending={}",
                gfx.renderer.frames_rendered(),
                gfx.renderer.texture_bytes() as f64 / 1048576.0,
                gfx.renderer.images_pending()
            );
        }
    }
}

impl ApplicationHandler<ImageReady> for Harness {
    fn new_events(&mut self, _event_loop: &ActiveEventLoop, _cause: StartCause) {}

    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.gfx.is_some() {
            return;
        }
        match self.init_gfx(event_loop) {
            Ok(gfx) => self.gfx = Some(gfx),
            Err(e) => {
                self.error = Some(e);
                event_loop.exit();
                return;
            }
        }
        self.dirty = true;
        self.try_shot(event_loop);
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, _event: ImageReady) {
        if self.args.shot.is_some() {
            self.try_shot(event_loop);
        } else {
            self.dirty = true;
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::Resized(size) => {
                if let (Some(gfx), Some(w), Some(h)) = (
                    self.gfx.as_ref(),
                    NonZeroU32::new(size.width),
                    NonZeroU32::new(size.height),
                ) {
                    gfx.surface.resize(&gfx.context, w, h);
                }
                self.dirty = true;
            }
            WindowEvent::RedrawRequested => {
                if self.args.shot.is_none() {
                    self.redraw();
                }
            }
            WindowEvent::KeyboardInput { event, .. } if event.state == ElementState::Pressed => {
                let key = match event.logical_key.as_ref() {
                    WKey::Named(NamedKey::ArrowUp) => Key::Up,
                    WKey::Named(NamedKey::ArrowDown) => Key::Down,
                    WKey::Named(NamedKey::ArrowLeft) => Key::Left,
                    WKey::Named(NamedKey::ArrowRight) => Key::Right,
                    WKey::Named(NamedKey::Enter) => Key::Ok,
                    WKey::Named(NamedKey::Escape | NamedKey::Backspace | NamedKey::BrowserBack) => {
                        Key::Back
                    }
                    WKey::Named(NamedKey::Space | NamedKey::MediaPlayPause) => Key::PlayPause,
                    WKey::Named(NamedKey::Home | NamedKey::BrowserHome) => Key::Home,
                    WKey::Named(NamedKey::ContextMenu) => Key::Menu,
                    WKey::Character("i" | "I") => Key::Info,
                    WKey::Character("m" | "M") => Key::Menu,
                    WKey::Character("q" | "Q") => return event_loop.exit(),
                    _ => return,
                };
                if report(self.app.key(key, Instant::now())) {
                    self.dirty = true;
                }
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if self.args.shot.is_some() {
            event_loop.set_control_flow(ControlFlow::Wait);
            return;
        }
        let now = Instant::now();
        if self.app.tick(now) {
            self.dirty = true;
        }
        self.stats(now);
        if self.dirty {
            if let Some(gfx) = &self.gfx {
                gfx.window.request_redraw();
            }
        }
        let mut wake = self.app.next_deadline(now).unwrap_or(now + Duration::from_secs(3600));
        if self.args.stats {
            wake = wake.min(self.next_stats);
        }
        event_loop.set_control_flow(ControlFlow::WaitUntil(wake));
    }
}

#[cfg(target_os = "linux")]
fn is_wayland(event_loop: &ActiveEventLoop) -> bool {
    use winit::platform::wayland::ActiveEventLoopExtWayland;
    event_loop.is_wayland()
}

#[cfg(not(target_os = "linux"))]
fn is_wayland(_event_loop: &ActiveEventLoop) -> bool {
    false
}

fn main() {
    let args = match parse_args() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("gallery: {e}");
            std::process::exit(2);
        }
    };
    let Some(mut screen) = ember_ui::gallery::sample(&args.screen, &args.art) else {
        eprintln!("gallery: unknown screen '{}'; one of: {}", args.screen, ember_ui::gallery::SCREENS.join(", "));
        std::process::exit(2);
    };
    let now = Instant::now();
    for key in &args.keys {
        report(screen.key(*key, now));
    }
    if let Err(e) = run(args, screen) {
        eprintln!("gallery: {e}");
        std::process::exit(1);
    }
}

fn run(args: Args, app: Box<dyn Screen>) -> Result<(), String> {
    let event_loop = EventLoop::<ImageReady>::with_user_event()
        .build()
        .map_err(|e| format!("event loop: {e}"))?;
    let proxy = event_loop.create_proxy();
    let waker: ember_render::Waker = Arc::new(move || {
        let _ = proxy.send_event(ImageReady);
    });
    let now = Instant::now();
    let mut harness = Harness {
        args,
        waker,
        app,
        gfx: None,
        dirty: true,
        next_stats: now,
        error: None,
    };
    event_loop
        .run_app(&mut harness)
        .map_err(|e| format!("event loop: {e}"))?;
    harness.error.map_or(Ok(()), Err)
}
