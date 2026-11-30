//! `mpv_render_context` over OpenGL: the app hands mpv a GL context (via `get_proc_address`) and
//! asks it to draw into a framebuffer when mpv signals a new frame.
//!
//! - Desktop: render into any FBO (0 = the window) at the window size.
//! - Pi: the same OpenGL API plus `MPV_RENDER_PARAM_DRM_DISPLAY_V2`. With the Pi profile's
//!   `drm-drmprime-video-plane=primary`, mpv's drmprime-overlay interop puts decoded V4L2 frames
//!   straight on the DRM primary plane (zero copy) by adding plane properties to the app's atomic
//!   request; the GL pass only draws subtitles into the app's framebuffer on the overlay plane.
//!   Caveat (2026-11-29, `ember-probe --native` with `vo=gpu`): mpv 0.41 + V4L2-request loads
//!   the overlay interop but displays through the EGL dma-buf one: DRM debugfs shows only the
//!   1080p ARGB draw plane with a framebuffer while the primary plane stays empty, still with
//!   0 dropped frames at 19–33% of one core. If the render API behaves the same, a plain
//!   [`RenderContext::new_gl`] into the app's FBO is enough on the Pi too.
//!
//! Requires a player created with [`crate::VideoOutput::RenderApi`]. A `RenderContext` must be
//! used on the thread that owns the GL context; it keeps the mpv core alive (shared `Arc`) so it
//! is always freed first, as libmpv requires.

use std::cell::Cell;
use std::ffi::CStr;
use std::os::raw::{c_char, c_int, c_void};
use std::ptr;
use std::sync::Arc;

use crate::ffi;
use crate::player::{Core, Error, Player, Result};

type ProcFn = Box<dyn FnMut(&CStr) -> *const c_void>;
type UpdateFn = Box<dyn Fn() + Send + Sync>;

unsafe extern "C" fn get_proc_trampoline(ctx: *mut c_void, name: *const c_char) -> *mut c_void {
    // SAFETY: ctx is the boxed ProcFn owned by the RenderContext under construction/alive.
    let f = &mut *(ctx as *mut ProcFn);
    f(CStr::from_ptr(name)) as *mut c_void
}

unsafe extern "C" fn update_trampoline(ctx: *mut c_void) {
    // SAFETY: ctx is the boxed UpdateFn, freed only after mpv_render_context_free.
    let f = &*(ctx as *const UpdateFn);
    f();
}

/// DRM display handed to mpv on the Pi. Field meanings follow `mpv_opengl_drm_params_v2`.
#[derive(Clone, Copy, Debug)]
pub struct DrmDisplay {
    /// DRM master fd (the card the app modesets).
    pub fd: i32,
    pub crtc_id: i32,
    pub connector_id: i32,
    /// Render node fd, or -1.
    pub render_fd: i32,
    /// Size of the app's draw (overlay) surface.
    pub draw_width: i32,
    pub draw_height: i32,
}

/// Heap state mpv keeps pointers into for the context's lifetime.
struct DrmState {
    params: ffi::mpv_opengl_drm_params_v2,
    /// `drmModeAtomicReq *` cell that `params.atomic_request_ptr` points at.
    request: Cell<*mut c_void>,
}

pub struct RenderContext {
    ctx: *mut ffi::mpv_render_context,
    // Field order matters only for documentation: Drop frees ctx explicitly before these.
    _proc: Box<ProcFn>,
    _update: Option<Box<UpdateFn>>,
    drm: Option<Box<DrmState>>,
    _core: Arc<Core>,
}

impl RenderContext {
    /// Desktop: OpenGL render context. `get_proc_address` resolves GL symbols for the context
    /// current on this thread; `on_update` runs on an mpv thread when a new frame or redraw is
    /// wanted and must only signal the app's loop (then call [`RenderContext::update`]).
    pub fn new_gl(
        player: &Player,
        get_proc_address: impl FnMut(&CStr) -> *const c_void + 'static,
        on_update: Option<Box<dyn Fn() + Send + Sync>>,
    ) -> Result<RenderContext> {
        Self::create(player, Box::new(get_proc_address), on_update, None)
    }

    /// Pi: OpenGL render context with the DRM display, so decoded frames go on the primary plane.
    ///
    /// # Safety
    /// `drm.fd`/`render_fd` must stay open for the context's lifetime, and before every
    /// [`RenderContext::render`] the app must store a valid `drmModeAtomicReq *` via
    /// [`RenderContext::set_atomic_request`] and commit that request after rendering.
    pub unsafe fn new_drm(
        player: &Player,
        get_proc_address: impl FnMut(&CStr) -> *const c_void + 'static,
        on_update: Option<Box<dyn Fn() + Send + Sync>>,
        drm: DrmDisplay,
    ) -> Result<RenderContext> {
        Self::create(player, Box::new(get_proc_address), on_update, Some(drm))
    }

    fn create(
        player: &Player,
        proc_fn: ProcFn,
        on_update: Option<Box<dyn Fn() + Send + Sync>>,
        drm: Option<DrmDisplay>,
    ) -> Result<RenderContext> {
        let mut proc_box: Box<ProcFn> = Box::new(proc_fn);
        let mut init = ffi::mpv_opengl_init_params {
            get_proc_address: Some(get_proc_trampoline),
            get_proc_address_ctx: &mut *proc_box as *mut ProcFn as *mut c_void,
        };
        let api = c"opengl";
        let mut params = vec![
            ffi::mpv_render_param {
                type_: ffi::MPV_RENDER_PARAM_API_TYPE,
                data: api.as_ptr() as *mut c_void,
            },
            ffi::mpv_render_param {
                type_: ffi::MPV_RENDER_PARAM_OPENGL_INIT_PARAMS,
                data: &mut init as *mut _ as *mut c_void,
            },
        ];

        let mut drm_state = drm.map(|d| {
            Box::new(DrmState {
                params: ffi::mpv_opengl_drm_params_v2 {
                    fd: d.fd,
                    crtc_id: d.crtc_id,
                    connector_id: d.connector_id,
                    atomic_request_ptr: ptr::null_mut(),
                    render_fd: d.render_fd,
                },
                request: Cell::new(ptr::null_mut()),
            })
        });
        let mut surface = drm.map(|d| ffi::mpv_opengl_drm_draw_surface_size {
            width: d.draw_width,
            height: d.draw_height,
        });
        if let (Some(state), Some(surface)) = (drm_state.as_mut(), surface.as_mut()) {
            // Cell<*mut T> is repr(transparent) over *mut T: a valid `drmModeAtomicReq **`.
            state.params.atomic_request_ptr = state.request.as_ptr();
            params.push(ffi::mpv_render_param {
                type_: ffi::MPV_RENDER_PARAM_DRM_DISPLAY_V2,
                data: &mut state.params as *mut _ as *mut c_void,
            });
            params.push(ffi::mpv_render_param {
                type_: ffi::MPV_RENDER_PARAM_DRM_DRAW_SURFACE_SIZE,
                data: surface as *mut _ as *mut c_void,
            });
        }
        params.push(ffi::mpv_render_param {
            type_: ffi::MPV_RENDER_PARAM_INVALID,
            data: ptr::null_mut(),
        });

        let mut ctx = ptr::null_mut();
        // SAFETY: params is a terminated array of correctly typed pointers, all alive for the
        // call; the proc box and DRM state live as long as the returned context.
        let r = unsafe {
            ffi::mpv_render_context_create(&mut ctx, player.core.handle, params.as_mut_ptr())
        };
        if r < 0 {
            return Err(Error {
                what: "render context".into(),
                code: r,
                message: ffi::error_string(r),
            });
        }

        let update = on_update.map(Box::new);
        if let Some(u) = &update {
            let p = &**u as *const UpdateFn as *mut c_void;
            // SAFETY: valid context; the boxed closure outlives it (freed after the context).
            unsafe { ffi::mpv_render_context_set_update_callback(ctx, Some(update_trampoline), p) };
        }
        Ok(RenderContext {
            ctx,
            _proc: proc_box,
            _update: update,
            drm: drm_state,
            _core: player.core.clone(),
        })
    }

    /// Call after each update callback: returns true when a new video frame should be rendered.
    pub fn update(&self) -> bool {
        // SAFETY: valid context.
        unsafe { ffi::mpv_render_context_update(self.ctx) & ffi::MPV_RENDER_UPDATE_FRAME != 0 }
    }

    /// Renders the current frame into `fbo` (0 = default framebuffer) of size `w`×`h`.
    /// `flip_y` is true for the default framebuffer (GL's bottom-up origin).
    /// Blocks until the frame's display time, which keeps video timing smooth.
    pub fn render(&self, fbo: i32, w: i32, h: i32, flip_y: bool) -> Result<()> {
        let mut target = ffi::mpv_opengl_fbo {
            fbo,
            w,
            h,
            internal_format: 0,
        };
        let mut flip: c_int = flip_y as c_int;
        let mut params = [
            ffi::mpv_render_param {
                type_: ffi::MPV_RENDER_PARAM_OPENGL_FBO,
                data: &mut target as *mut _ as *mut c_void,
            },
            ffi::mpv_render_param {
                type_: ffi::MPV_RENDER_PARAM_FLIP_Y,
                data: &mut flip as *mut _ as *mut c_void,
            },
            ffi::mpv_render_param {
                type_: ffi::MPV_RENDER_PARAM_INVALID,
                data: ptr::null_mut(),
            },
        ];
        // SAFETY: valid context, GL context current (caller's contract), params alive.
        let r = unsafe { ffi::mpv_render_context_render(self.ctx, params.as_mut_ptr()) };
        if r < 0 {
            return Err(Error {
                what: "render".into(),
                code: r,
                message: ffi::error_string(r),
            });
        }
        Ok(())
    }

    /// Tells mpv the frame was presented (after swap/page flip) for its frame timing.
    pub fn report_swap(&self) {
        // SAFETY: valid context.
        unsafe { ffi::mpv_render_context_report_swap(self.ctx) }
    }

    /// Pi: the atomic request mpv adds its video-plane properties to during the next
    /// [`RenderContext::render`]. No-op for a desktop context.
    ///
    /// # Safety
    /// `req` must be a live `drmModeAtomicReq *` until that render returns.
    pub unsafe fn set_atomic_request(&self, req: *mut c_void) {
        if let Some(d) = &self.drm {
            d.request.set(req);
        }
    }
}

impl Drop for RenderContext {
    fn drop(&mut self) {
        // SAFETY: frees the context (stopping update callbacks) before the boxes it points into
        // and before the core Arc is released.
        unsafe { ffi::mpv_render_context_free(self.ctx) }
    }
}
