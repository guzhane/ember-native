//! Desktop backend: a winit window with a GLES2 context (glutin) driving the shared
//! renderer and the shell.
//!
//! The loop is strictly event-driven: it sleeps in `ControlFlow::Wait*` and draws a frame
//! only for input, a running tween, a finished image decode, a sync change, a video frame,
//! the spotlight timer or the clock minute. Idle Home renders zero frames, and so does
//! everything while the display is in standby (`Shell::asleep`).

use std::num::NonZeroU32;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc::Receiver;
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
use ember_render::{glow, Renderer};

use crate::gl::{Glue, ProcFn};
use crate::shell::{Exit, Inbox, Msg, Shell};
use crate::Args;

/// Sent by other threads (image decodes, sync, mpv, stdin) to wake the loop.
#[derive(Debug)]
struct Wake;

struct Gfx {
    // Drop order: GL objects (renderer, glue) before the context and surface.
    renderer: Renderer,
    glue: Glue,
    window: Window,
    surface: Surface<WindowSurface>,
    context: PossiblyCurrentContext,
    proc: ProcFn,
}

struct Harness {
    args: Args,
    waker: ember_render::Waker,
    shell: Shell,
    inbox: Option<(Inbox, Receiver<Msg>)>,
    gfx: Option<Gfx>,
    dirty: bool,
    shot_path: Option<PathBuf>,
    next_stats: Instant,
    exit: Exit,
    error: Option<String>,
}

impl Harness {
    fn init_gfx(&mut self, event_loop: &ActiveEventLoop) -> Result<Gfx, String> {
        let attrs = Window::default_attributes()
            .with_title("ember-native")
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
        let d = display.clone();
        let proc: ProcFn = Rc::new(move |s| d.get_proc_address(s));
        Ok(Gfx {
            glue: Glue::new(&proc),
            window,
            surface,
            context,
            renderer,
            proc,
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
            self.shell.draw(&mut gfx.renderer, settled);
            let pixels = gfx.renderer.capture(sw, sh);
            if gfx.renderer.images_pending() > 0 || self.shell.busy() {
                return; // a Wake brings us back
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
        if self.shell.asleep() {
            return; // display standby: nothing is drawn (`dirty` stays set for the wake)
        }
        let Some(gfx) = self.gfx.as_mut() else { return };
        let now = Instant::now();
        let size = gfx.window.inner_size();
        if size.width == 0 || size.height == 0 {
            return;
        }
        let marks = self.shell.take_latency();
        gfx.renderer.poll();
        let video = self.shell.session();
        let mut lat_video = None;
        if let Some(v) = video {
            // Video first, the UI over it in the same frame.
            let t = Instant::now();
            gfx.glue.reset_for_video();
            v.render(size.width, size.height);
            lat_video = Some(t.elapsed());
        }
        gfx.renderer
            .begin(ember_render::scale_for(size.width, size.height));
        self.shell.draw(&mut gfx.renderer, now);
        let drawn = Instant::now();
        let again = if video.is_some() {
            // Keeps the video frame and draws the UI over it.
            gfx.renderer.present_over(size.width, size.height)
        } else {
            gfx.renderer.present(size.width, size.height)
        };
        let presented = Instant::now();
        if let Some(path) = self.shot_path.take() {
            let px = gfx.glue.read_back(size.width, size.height);
            match ember_render::save_png(&path, size.width, size.height, &px) {
                Ok(()) => eprintln!("ember: wrote {}", path.display()),
                Err(e) => eprintln!("ember: shot {}: {e}", path.display()),
            }
        }
        // Asks the compositor for a frame callback, which is what makes winit pace the
        // next RedrawRequested to the display instead of spinning. Not while video plays:
        // mpv paces those frames itself (render blocks until each frame is due), and a hidden
        // window gets no callbacks, which would stall playback.
        if self.shell.session().is_none() {
            gfx.window.pre_present_notify();
        }
        if let Err(e) = gfx.surface.swap_buffers(&gfx.context) {
            eprintln!("ember: swap buffers: {e}");
        }
        if !marks.is_empty() {
            // EMBER_LATENCY: the compositor gives no scanout time here; `flip` is 0 and
            // `total` ends at the swap.
            let swapped = Instant::now();
            crate::latency::Frame {
                marks,
                start: now,
                video: lat_video,
                drawn,
                presented,
                committed: swapped,
                gpu: None,
                render: gfx.renderer.frame_summary(),
            }
            .report(swapped, swapped);
        }
        if let Some(v) = self.shell.session() {
            v.report_swap();
        }
        self.dirty = again || self.shell.animating(now);
        if !self.dirty && self.shell.session().is_none() {
            // Going idle: pre-build the renderer's cached layers (see ember-render PERF.md).
            gfx.renderer.warm();
            self.shell.idle();
        }
    }

    fn pump(&mut self, event_loop: &ActiveEventLoop) {
        let p = self.shell.pump(Instant::now());
        if p.dirty {
            self.dirty = true;
        }
        if let Some(path) = p.shot {
            self.shot_path = Some(path);
            self.dirty = true;
        }
        if let Some(e) = p.exit {
            self.exit = e;
            event_loop.exit();
        }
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
        if let Some(s) = self.shell.stats() {
            eprintln!("stats: {s}");
        }
    }
}

impl ApplicationHandler<Wake> for Harness {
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
        if let Some((inbox, rx)) = self.inbox.take() {
            if self.args.shot.is_none() {
                crate::cmd::spawn_stdin(inbox.clone());
            }
            let proc = self.gfx.as_ref().map(|g| g.proc.clone());
            self.shell.start(inbox, rx, proc);
        }
        self.dirty = true;
        self.try_shot(event_loop);
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, _event: Wake) {
        self.pump(event_loop);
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
                    WKey::Character("s" | "S") => Key::Stop,
                    WKey::Character("h" | "H") => Key::Home,
                    WKey::Character("+" | "=") => Key::VolumeUp,
                    WKey::Character("-") => Key::VolumeDown,
                    WKey::Character("q" | "Q") => return event_loop.exit(),
                    _ => return,
                };
                if self.shell.key(key, Instant::now()) {
                    self.dirty = true;
                }
                // Keys can stop playback or start a sync: pick that up now.
                self.pump(event_loop);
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
        if self.shell.tick(now) {
            self.dirty = true;
        }
        self.stats(now);
        if self.dirty && !self.shell.asleep() {
            if let Some(gfx) = &self.gfx {
                gfx.window.request_redraw();
            }
        }
        let mut wake = self.shell.next_deadline(now);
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

/// Run the desktop window until it is closed (or `--shot` has been written).
pub fn run(args: Args) -> Result<Exit, String> {
    let event_loop = EventLoop::<Wake>::with_user_event()
        .build()
        .map_err(|e| format!("event loop: {e}"))?;
    let proxy = event_loop.create_proxy();
    let waker: ember_render::Waker = Arc::new(move || {
        let _ = proxy.send_event(Wake);
    });
    let now = Instant::now();
    let shell = Shell::new(args.shell_options(false), now);
    let inbox = Inbox::new(waker.clone());
    let mut harness = Harness {
        args,
        waker,
        shell,
        inbox: Some(inbox),
        gfx: None,
        dirty: true,
        shot_path: None,
        next_stats: now,
        exit: Exit::Quit,
        error: None,
    };
    let r = event_loop.run_app(&mut harness);
    harness.shell.shutdown();
    // GL objects go while the context is still current.
    harness.gfx = None;
    r.map_err(|e| format!("event loop: {e}"))?;
    harness.error.map_or(Ok(harness.exit), Err)
}
