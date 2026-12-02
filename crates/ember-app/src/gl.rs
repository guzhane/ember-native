//! The bits of raw GL the shell needs around the shared renderer while video plays: put GL
//! back to the defaults mpv's renderer assumes, and read back the default framebuffer for
//! live screenshots. (The UI goes over the video with `Renderer::present_over`.)

use std::ffi::{c_void, CStr};
use std::rc::Rc;

use ember_render::glow::{self, HasContext};

/// `get_proc_address` of the current EGL/GLX context.
pub type ProcFn = Rc<dyn Fn(&CStr) -> *const c_void>;

pub struct Glue {
    gl: glow::Context,
    max_attribs: u32,
}

impl Glue {
    pub fn new(proc: &ProcFn) -> Glue {
        let gl = unsafe { glow::Context::from_loader_function_cstr(|s| proc(s)) };
        let max_attribs =
            unsafe { gl.get_parameter_i32(glow::MAX_VERTEX_ATTRIBS) }.clamp(8, 32) as u32;
        Glue { gl, max_attribs }
    }

    /// Before `mpv_render_context_render`: mpv expects GL's default state, and the UI
    /// renderer leaves blending, its program, its buffer and enabled attribute arrays behind.
    pub fn reset_for_video(&self) {
        let gl = &self.gl;
        unsafe {
            gl.bind_framebuffer(glow::FRAMEBUFFER, None);
            gl.disable(glow::BLEND);
            gl.disable(glow::SCISSOR_TEST);
            gl.disable(glow::DEPTH_TEST);
            gl.disable(glow::STENCIL_TEST);
            gl.disable(glow::CULL_FACE);
            gl.color_mask(true, true, true, true);
            for i in 0..self.max_attribs {
                gl.disable_vertex_attrib_array(i);
            }
            gl.bind_buffer(glow::ARRAY_BUFFER, None);
            gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, None);
            gl.use_program(None);
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, None);
            gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 4);
            gl.pixel_store_i32(glow::PACK_ALIGNMENT, 4);
        }
    }

    /// Clear the default framebuffer to transparent so a hardware video plane underneath
    /// (DRM plane 33, z0) shows through where neither subtitles nor the OSD draw.
    #[allow(dead_code)]
    pub fn clear_transparent(&self) {
        let gl = &self.gl;
        unsafe {
            gl.clear_color(0.0, 0.0, 0.0, 0.0);
            gl.clear(glow::COLOR_BUFFER_BIT);
        }
    }

    /// Top-down RGBA of the default framebuffer (`w` x `h`), i.e. what the next swap shows.
    pub fn read_back(&self, w: u32, h: u32) -> Vec<u8> {
        let stride = w as usize * 4;
        let mut px = vec![0u8; stride * h as usize];
        unsafe {
            self.gl.bind_framebuffer(glow::FRAMEBUFFER, None);
            self.gl.pixel_store_i32(glow::PACK_ALIGNMENT, 1);
            self.gl.read_pixels(
                0,
                0,
                w as i32,
                h as i32,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelPackData::Slice(Some(&mut px)),
            );
        }
        let mut out = Vec::with_capacity(px.len());
        for row in px.chunks_exact(stride).rev() {
            out.extend_from_slice(row);
        }
        out
    }
}
