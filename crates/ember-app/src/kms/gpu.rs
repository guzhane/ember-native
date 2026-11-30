//! GBM + EGL: a GLES2 context rendering into scanout-capable GBM buffers on the display
//! card. Mesa's kmsro driver hands the rendering to Panfrost and allocates the buffers on
//! sun4i-drm, so the same `gbm_bo`s go straight onto a KMS plane. EGL is loaded at run
//! time through glutin (no link-time libEGL), the same as the desktop backend.

use std::ffi::c_void;
use std::num::NonZeroU32;
use std::ptr::NonNull;

use drm::control::{framebuffer, Device as _};
use gbm::{AsRaw, BufferObject, BufferObjectFlags, Format};
use glutin::api::egl::config::Config;
use glutin::api::egl::context::PossiblyCurrentContext;
use glutin::api::egl::display::Display;
use glutin::api::egl::surface::Surface;
use glutin::config::{Api, ConfigSurfaceTypes, ConfigTemplateBuilder};
use glutin::context::{ContextApi, ContextAttributesBuilder, Version};
use glutin::prelude::*;
use glutin::surface::{SurfaceAttributesBuilder, WindowSurface};
use raw_window_handle::{GbmDisplayHandle, GbmWindowHandle, RawDisplayHandle, RawWindowHandle};

use super::output::Card;
use ember_render::glow;

/// A locked GBM buffer, carrying its KMS framebuffer id as user data so each buffer of the
/// surface's small rotation gets `AddFB2`'d only once.
pub type Bo = BufferObject<framebuffer::Handle>;

/// The GBM surface + EGL window surface for one output size.
struct Scanout {
    // Field order is drop order: the EGL surface must go before the GBM surface under it.
    egl: Surface<WindowSurface>,
    gbm: gbm::Surface<framebuffer::Handle>,
    size: (u32, u32),
    /// Every framebuffer created for this surface's buffers, removed on teardown.
    fbs: Vec<framebuffer::Handle>,
}

pub struct Gpu {
    // Drop order: surface and context before the EGL display, all before the GBM device.
    scanout: Option<Scanout>,
    context: Option<PossiblyCurrentContext>,
    config: Config,
    display: Display,
    format: Format,
    pub gbm: gbm::Device<Card>,
}

impl Gpu {
    /// EGL on `card` with a current GLES2 context and a `w` x `h` surface.
    pub fn new(card: Card, w: u32, h: u32) -> Result<Gpu, String> {
        let gbm = gbm::Device::new(card).map_err(|e| format!("gbm device: {e}"))?;
        let ptr = NonNull::new(gbm.as_raw() as *mut c_void).ok_or("gbm device is null")?;
        let display = unsafe { Display::new(RawDisplayHandle::Gbm(GbmDisplayHandle::new(ptr))) }
            .map_err(|e| format!("EGL display: {e}"))?;

        // ARGB so the UI can later be composited over video on the plane below; XRGB only
        // if the driver offers no alpha config. The config's native visual must equal the
        // GBM format, or eglCreateWindowSurface fails with EGL_BAD_MATCH.
        let template = ConfigTemplateBuilder::new()
            .with_api(Api::GLES2)
            .with_alpha_size(8)
            .with_surface_type(ConfigSurfaceTypes::WINDOW)
            .build();
        let configs: Vec<Config> = unsafe { display.find_configs(template) }
            .map_err(|e| format!("EGL configs: {e}"))?
            .collect();
        // Among those, no multisampling and no depth/stencil buffer: the UI uses neither,
        // and on a tiler they cost tile memory and possibly a load/store per frame.
        let (config, format) = [Format::Argb8888, Format::Xrgb8888]
            .into_iter()
            .find_map(|f| {
                configs
                    .iter()
                    .filter(|c| c.native_visual() == f as u32)
                    .min_by_key(|c| (c.num_samples(), c.depth_size(), c.stencil_size()))
                    .map(|c| (c.clone(), f))
            })
            .ok_or("no EGL config matching ARGB8888/XRGB8888")?;
        eprintln!(
            "ember: EGL config samples={} depth={} stencil={}",
            config.num_samples(),
            config.depth_size(),
            config.stencil_size()
        );

        let attrs = ContextAttributesBuilder::new()
            .with_context_api(ContextApi::Gles(Some(Version::new(2, 0))))
            .build(None);
        let context = unsafe { display.create_context(&config, &attrs) }
            .map_err(|e| format!("GL context: {e}"))?;

        let mut gpu = Gpu {
            scanout: None,
            context: None,
            config,
            display,
            format,
            gbm,
        };
        let scanout = gpu.create_scanout(w, h)?;
        let context = context
            .make_current(&scanout.egl)
            .map_err(|e| format!("make current: {e}"))?;
        gpu.scanout = Some(scanout);
        gpu.context = Some(context);
        Ok(gpu)
    }

    fn create_scanout(&self, w: u32, h: u32) -> Result<Scanout, String> {
        let gbm: gbm::Surface<framebuffer::Handle> = self
            .gbm
            .create_surface(
                w,
                h,
                self.format,
                BufferObjectFlags::SCANOUT | BufferObjectFlags::RENDERING,
            )
            .map_err(|e| format!("gbm surface {w}x{h}: {e}"))?;
        let ptr = NonNull::new(gbm.as_raw() as *mut c_void).ok_or("gbm surface is null")?;
        let (nw, nh) = (
            NonZeroU32::new(w).ok_or("zero width")?,
            NonZeroU32::new(h).ok_or("zero height")?,
        );
        let attrs = SurfaceAttributesBuilder::<WindowSurface>::new().build(
            RawWindowHandle::Gbm(GbmWindowHandle::new(ptr)),
            nw,
            nh,
        );
        let egl = unsafe { self.display.create_window_surface(&self.config, &attrs) }
            .map_err(|e| format!("EGL surface: {e}"))?;
        Ok(Scanout {
            egl,
            gbm,
            size: (w, h),
            fbs: Vec::new(),
        })
    }

    /// Replace the surface after a mode change. Every locked buffer must have been dropped.
    pub fn resize(&mut self, w: u32, h: u32) -> Result<(), String> {
        if self.size() == (w, h) {
            return Ok(());
        }
        let scanout = self.create_scanout(w, h)?;
        let ctx = self.context.as_ref().ok_or("no context")?;
        ctx.make_current(&scanout.egl)
            .map_err(|e| format!("make current: {e}"))?;
        if let Some(old) = self.scanout.replace(scanout) {
            for fb in old.fbs {
                let _ = self.gbm.destroy_framebuffer(fb);
            }
        }
        Ok(())
    }

    pub fn size(&self) -> (u32, u32) {
        self.scanout.as_ref().map_or((0, 0), |s| s.size)
    }

    pub fn format(&self) -> Format {
        self.format
    }

    /// A glow context over this EGL context, for the renderer.
    pub fn glow(&self) -> glow::Context {
        unsafe { glow::Context::from_loader_function_cstr(|s| self.display.get_proc_address(s)) }
    }

    /// `glFinish`: wait for the GPU to drain (diagnostics only).
    pub fn finish(&self) {
        let f = self.display.get_proc_address(c"glFinish");
        if !f.is_null() {
            let finish: unsafe extern "C" fn() = unsafe { std::mem::transmute(f) };
            unsafe { finish() };
        }
    }

    /// Finish the frame: swap, lock the buffer just rendered and return it with its KMS
    /// framebuffer. Dropping the returned `Bo` gives the buffer back to the surface.
    pub fn swap(&mut self) -> Result<(Bo, framebuffer::Handle), String> {
        let (Some(scanout), Some(ctx)) = (self.scanout.as_mut(), self.context.as_ref()) else {
            return Err("no surface".into());
        };
        scanout
            .egl
            .swap_buffers(ctx)
            .map_err(|e| format!("swap: {e}"))?;
        // Safety: called exactly once after eglSwapBuffers.
        let mut bo = unsafe { scanout.gbm.lock_front_buffer() }
            .map_err(|e| format!("lock front buffer: {e}"))?;
        if let Some(&fb) = bo.userdata() {
            return Ok((bo, fb));
        }
        // Legacy AddFB (implicit, i.e. linear, layout): AddFB2 through the drm crate insists
        // on a modifier flag that GBM's `DRM_FORMAT_MOD_INVALID` cannot carry, and these
        // planes only take linear buffers anyway.
        let depth = if self.format == Format::Argb8888 {
            32
        } else {
            24
        };
        let fb = self
            .gbm
            .add_framebuffer(&bo, depth, 32)
            .map_err(|e| format!("add framebuffer: {e}"))?;
        bo.set_userdata(fb);
        scanout.fbs.push(fb);
        Ok((bo, fb))
    }
}
