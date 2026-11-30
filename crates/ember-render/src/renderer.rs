use ember_core::{Color, Rect};
use glow::HasContext;

use crate::images::{Images, ImageReq};

#[path = "layer.rs"]
mod layer;
use crate::text::{Align, Fonts, TextStyle, ATLAS_SIZE};
use crate::Waker;

pub const CANVAS_W: f32 = 1920.0;
pub const CANVAS_H: f32 = 1080.0;

/// GPU texture budget for decoded art (SPEC §3: bounded LRU, e.g. 64 MB).
const TEXTURE_CAP: usize = 64 * 1024 * 1024;
const DECODE_THREADS: usize = 2;

const MODE_SOLID: f32 = 0.0;
const MODE_IMAGE: f32 = 1.0;
const MODE_GLYPH: f32 = 2.0;

/// GLSL ES 1.00 so the same shaders run on Mali-T720 (GLES2) and on desktop Mesa.
/// One vertex layout and vertex shader for every program; each fragment program reads
/// only the varyings it needs.
const VERT: &str = r#"
attribute vec2 a_pos;
attribute vec2 a_uv;
attribute vec2 a_local;
attribute vec2 a_half;
attribute vec4 a_shape;
attribute vec4 a_color;
uniform vec4 u_view;
varying vec2 v_uv;
varying vec2 v_local;
varying vec2 v_half;
varying vec4 v_shape;
varying vec4 v_color;
void main() {
    v_uv = a_uv;
    v_local = a_local;
    v_half = a_half;
    v_shape = a_shape;
    v_color = a_color;
    gl_Position = vec4(a_pos * u_view.xy + u_view.zw, 0.0, 1.0);
}
"#;

/// Colour maths in mediump (fp16 on Midgard, plenty for 8-bit output); coordinates,
/// texture coordinates and the signed distance stay highp where the GPU has it, since
/// fp16 can't address a 1500-texel-wide texture or a 1920-pixel canvas exactly.
const FRAG_HEAD: &str = "
#ifdef GL_FRAGMENT_PRECISION_HIGH
#define HP highp
#else
#define HP mediump
#endif
precision mediump float;
";

/// Solid colour or gradient: no coverage maths at all.
const FRAG_FLAT: &str = "
varying vec4 v_color;
void main() { gl_FragColor = v_color; }
";

/// RGBA texture (premultiplied) times the tint.
const FRAG_TEX: &str = "
uniform sampler2D u_tex;
varying HP vec2 v_uv;
varying vec4 v_color;
void main() { gl_FragColor = v_color * texture2D(u_tex, v_uv); }
";

/// Glyph coverage from the alpha atlas.
const FRAG_GLYPH: &str = "
uniform sampler2D u_tex;
varying HP vec2 v_uv;
varying vec4 v_color;
void main() { gl_FragColor = v_color * texture2D(u_tex, v_uv).a; }
";

/// Rounded-rect coverage: a signed distance gives the fill, or a ring when
/// `v_shape.y` (stroke) > 0. Edge anti-aliasing uses the canvas-to-device scale instead of
/// derivatives, which GLES2 only has as an extension. Only the border strips of a shape
/// run this; interiors go through the flat/texture programs.
const SDF_COVERAGE: &str = "
uniform HP float u_scale;
varying HP vec2 v_local;
varying HP vec2 v_half;
varying HP vec4 v_shape;
varying vec4 v_color;
float coverage() {
    HP float r = v_shape.x;
    HP vec2 q = abs(v_local) - v_half + r;
    HP float d = length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - r;
    float a = clamp(0.5 - d * u_scale, 0.0, 1.0);
    if (v_shape.y > 0.0) {
        a *= clamp(0.5 + (d + v_shape.y) * u_scale, 0.0, 1.0);
    }
    return a;
}
";
const FRAG_SDF: &str = "
void main() { gl_FragColor = v_color * coverage(); }
";
const FRAG_TEX_SDF: &str = "
uniform sampler2D u_tex;
varying HP vec2 v_uv;
void main() { gl_FragColor = v_color * texture2D(u_tex, v_uv) * coverage(); }
";

/// Fragment program per primitive kind.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Prog {
    Flat = 0,
    Tex = 1,
    Glyph = 2,
    Sdf = 3,
    TexSdf = 4,
}
const PROG_NAMES: [&str; 5] = ["flat", "tex", "glyph", "sdf", "tex-sdf"];

impl Prog {
    fn textured(self) -> bool {
        matches!(self, Prog::Tex | Prog::Glyph | Prog::TexSdf)
    }
}

struct Program {
    id: glow::Program,
    u_view: Option<glow::UniformLocation>,
    u_scale: Option<glow::UniformLocation>,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Vertex {
    pos: [f32; 2],
    uv: [f32; 2],
    local: [f32; 2],
    half: [f32; 2],
    shape: [f32; 4],
    color: [u8; 4],
}

/// One drawn quad (or a piece of one: a rounded rect splits into a cheap interior and
/// anti-aliased border strips).
#[derive(Clone, Copy)]
struct Piece {
    /// Top-left, top-right, bottom-right, bottom-left.
    v: [Vertex; 4],
    prog: Prog,
    tex: Option<glow::Texture>,
    /// Scissor rectangle in canvas pixels.
    clip: Option<Rect>,
    /// Bounds in canvas pixels (offset applied): x0, y0, x1, y1.
    b: [f32; 4],
    /// Every pixel it covers ends up fully opaque.
    opaque: bool,
    /// Flat with one colour: can be cut around an occluder.
    uniform: bool,
    alive: bool,
    /// Index of the quad it came from.
    quad: u32,
}

#[derive(Clone, Copy)]
struct Batch {
    prog: Prog,
    tex: Option<glow::Texture>,
    clip: Option<Rect>,
    start: i32,
    count: i32,
}

/// Rounded-rect coverage for a quad: the shape rect, corner radius and ring width (0 = fill).
#[derive(Clone, Copy)]
struct Shape {
    rect: Rect,
    radius: f32,
    stroke: f32,
}

/// `EMBER_RENDER_PROF=N`: before each real frame, draw variants of it with glFinish
/// timing, and log the averages every N frames (diagnostics only).
struct Prof {
    sums: Vec<(String, f64)>,
    n: u32,
    period: u32,
}

/// Debug switches read once from `EMBER_RENDER` (comma-separated): `nosplit` (no
/// interior/border split), `nocull` (no occlusion culling).
#[derive(Clone, Copy, Default)]
struct Knobs {
    nosplit: bool,
    nocull: bool,
    /// No cached background layer.
    nocache: bool,
    /// `capture()` builds and uses the cached layer for its single frame (fidelity checks).
    forcecache: bool,
    /// Every frame drawn from a cached layer is also drawn directly offscreen and the two
    /// compared; the PSNR is logged (diagnostics, slow).
    check: bool,
    /// `check`, but only on crossfade (mixed) frames.
    checkmix: bool,
    /// `check` on crossfade frames past ~40 % of the fade.
    checkmid: bool,
    /// `check` on frames that fold a full-canvas fill into the layer copy.
    checkfold: bool,
    /// `warm()` does nothing.
    nowarm: bool,
    /// `filter=N`: bit mask of `Prog`s drawn over video (diagnostics; default all).
    filter: u8,
}

pub struct Renderer {
    gl: glow::Context,
    programs: Vec<Program>,
    /// Layer copy and layer crossfade.
    layer_progs: Vec<Program>,
    vbo: glow::Buffer,
    /// Pieces as pushed this frame.
    pieces: Vec<Piece>,
    /// What survives occlusion culling, in draw order (built per target).
    drawn: Vec<Piece>,
    verts: Vec<Vertex>,
    batches: Vec<Batch>,
    /// Per quad pushed this frame (layer cache bookkeeping).
    quads: Vec<layer::QuadInfo>,
    /// Last rendered frame's quad signatures.
    prev_sigs: Vec<u64>,
    layers: Option<layer::Layers>,
    /// Size of the last `present` target (for `warm`).
    last_size: (i32, i32),
    /// Frame number `warm` last ran for.
    warmed: u64,
    /// Crossfade frames: the canvas rect where the two layers differ.
    mix_rect: Option<[f32; 4]>,
    /// First vertex of the layer quads.
    layer_start: i32,
    /// Bumped whenever a GL texture name may have been reused or a texture's texels
    /// changed under an existing name (cache invalidation).
    tex_gen: u64,
    stats: layer::FrameStats,
    fonts: Fonts,
    images: Images,
    scale: f32,
    opacity: f32,
    off: (f32, f32),
    clip: Option<Rect>,
    frame: u64,
    frames_rendered: u64,
    capture: Option<(glow::Framebuffer, glow::Texture)>,
    knobs: Knobs,
    prof: Option<Prof>,
}

impl Renderer {
    /// `gl` must be a current GLES2-or-better context. `waker` is called from decode threads.
    pub fn new(gl: glow::Context, waker: Waker) -> Result<Self, String> {
        unsafe {
            let mut programs = Vec::new();
            for frag in [
                FRAG_FLAT.to_string(),
                FRAG_TEX.to_string(),
                FRAG_GLYPH.to_string(),
                format!("{SDF_COVERAGE}{FRAG_SDF}"),
                format!("{SDF_COVERAGE}{FRAG_TEX_SDF}"),
            ] {
                let id = link(&gl, VERT, &format!("{FRAG_HEAD}{frag}"))?;
                gl.use_program(Some(id));
                gl.uniform_1_i32(gl.get_uniform_location(id, "u_tex").as_ref(), 0);
                programs.push(Program {
                    id,
                    u_view: gl.get_uniform_location(id, "u_view"),
                    u_scale: gl.get_uniform_location(id, "u_scale"),
                });
            }
            let mut layer_progs = Vec::new();
            for frag in [layer::FRAG_COPY, layer::FRAG_MIX] {
                let id = link(&gl, VERT, &format!("{FRAG_HEAD}{frag}"))?;
                gl.use_program(Some(id));
                gl.uniform_1_i32(gl.get_uniform_location(id, "u_tex").as_ref(), 0);
                gl.uniform_1_i32(gl.get_uniform_location(id, "u_tex2").as_ref(), 1);
                layer_progs.push(Program {
                    id,
                    u_view: gl.get_uniform_location(id, "u_view"),
                    u_scale: None,
                });
            }
            let vbo = gl.create_buffer()?;
            let fonts = Fonts::new(&gl);
            let prof = std::env::var("EMBER_RENDER_PROF").ok().map(|v| Prof {
                sums: Vec::new(),
                n: 0,
                period: v.parse().unwrap_or(10u32).max(1),
            });
            let knobs = std::env::var("EMBER_RENDER").unwrap_or_default();
            let knobs = Knobs {
                nosplit: knobs.split(',').any(|k| k == "nosplit"),
                nocull: knobs.split(',').any(|k| k == "nocull"),
                nocache: knobs.split(',').any(|k| k == "nocache"),
                forcecache: knobs.split(',').any(|k| k == "forcecache"),
                check: knobs.split(',').any(|k| k == "check"),
                checkmix: knobs.split(',').any(|k| k == "checkmix"),
                checkmid: knobs.split(',').any(|k| k == "checkmid"),
                checkfold: knobs.split(',').any(|k| k == "checkfold"),
                nowarm: knobs.split(',').any(|k| k == "nowarm"),
                filter: knobs
                    .split(',')
                    .find_map(|k| k.strip_prefix("filter=")?.parse().ok())
                    .unwrap_or(0xff),
            };
            Ok(Renderer {
                programs,
                layer_progs,
                vbo,
                pieces: Vec::with_capacity(1024),
                drawn: Vec::with_capacity(1024),
                quads: Vec::new(),
                prev_sigs: Vec::new(),
                layers: None,
                last_size: (0, 0),
                warmed: 0,
                mix_rect: None,
                layer_start: 0,
                tex_gen: 0,
                stats: layer::FrameStats::default(),
                verts: Vec::with_capacity(4096),
                batches: Vec::new(),
                fonts,
                images: Images::new(waker, DECODE_THREADS, TEXTURE_CAP),
                scale: 0.0,
                opacity: 1.0,
                off: (0.0, 0.0),
                clip: None,
                frame: 0,
                frames_rendered: 0,
                capture: None,
                knobs,
                prof,
                gl,
            })
        }
    }

    // ---- frame lifecycle -------------------------------------------------------------

    /// Upload any images that finished decoding. True means a redraw would show something new.
    pub fn poll(&mut self) -> bool {
        self.images.poll(&self.gl, self.frame)
    }

    /// Start a frame. `scale` is device pixels per canvas pixel (1.0 at 1080p).
    pub fn begin(&mut self, scale: f32) {
        self.frame += 1;
        if (scale - self.scale).abs() > 1e-4 || self.fonts.overflowed {
            unsafe { self.fonts.reset(&self.gl) };
            self.tex_gen += 1;
        }
        self.scale = scale;
        self.pieces.clear();
        self.quads.clear();
        self.opacity = 1.0;
        self.off = (0.0, 0.0);
        self.clip = None;
    }

    /// Nothing has been drawn since `begin`.
    pub fn is_empty(&self) -> bool {
        self.pieces.is_empty()
    }

    /// Draw the frame letterboxed into a `win_w` x `win_h` default framebuffer.
    /// The caller swaps buffers. Returns true if the frame must be redrawn (glyph atlas
    /// overflowed and was reset).
    pub fn present(&mut self, win_w: u32, win_h: u32) -> bool {
        let t0 = std::time::Instant::now();
        unsafe {
            let cache = !self.knobs.nocache;
            self.last_size = (win_w as i32, win_h as i32);
            self.render(None, win_w as i32, win_h as i32, true, cache, false);
            self.frame_log(t0);
        }
        self.finish_frame()
    }

    /// Like `present`, but draws over whatever is already in the default framebuffer
    /// (a video frame another GL client, e.g. mpv's render API, put there) instead of
    /// clearing it first. Every frame is drawn whole; no cached or damage-limited path
    /// applies. GL state that client may have changed is reset before drawing.
    pub fn present_over(&mut self, win_w: u32, win_h: u32) -> bool {
        unsafe {
            self.gl.bind_framebuffer(glow::FRAMEBUFFER, None);
            self.reset_foreign_state();
            self.render(None, win_w as i32, win_h as i32, false, false, false);
        }
        self.finish_frame()
    }

    /// State another GL client sharing the context may leave behind and `draw` doesn't
    /// set itself.
    unsafe fn reset_foreign_state(&self) {
        let gl = &self.gl;
        gl.disable(glow::STENCIL_TEST);
        gl.disable(glow::DITHER);
        gl.disable(glow::POLYGON_OFFSET_FILL);
        gl.disable(glow::SAMPLE_ALPHA_TO_COVERAGE);
        gl.disable(glow::SAMPLE_COVERAGE);
        gl.color_mask(true, true, true, true);
        gl.blend_equation(glow::FUNC_ADD);
        gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, None);
        let n = gl.get_parameter_i32(glow::MAX_VERTEX_ATTRIBS).max(6) as u32;
        for i in 6..n {
            gl.disable_vertex_attrib_array(i);
        }
    }

    /// Draw the frame into an offscreen `win_w` x `win_h` target, letterboxed exactly as
    /// `present` would, and return top-down RGBA pixels. Call `begin` with
    /// `scale_for(win_w, win_h)` first.
    pub fn capture(&mut self, win_w: u32, win_h: u32) -> Vec<u8> {
        if let Some((fbo, tex)) = self.capture.take() {
            unsafe {
                self.gl.delete_framebuffer(fbo);
                self.gl.delete_texture(tex);
            }
        }
        let (w, h) = (win_w as i32, win_h as i32);
        let mut px = vec![0u8; (w * h * 4) as usize];
        unsafe {
            let gl = &self.gl;
            let (fbo, _) = *self.capture.get_or_insert_with(|| {
                let tex = gl.create_texture().expect("capture texture");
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
                gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MIN_FILTER, glow::NEAREST as i32);
                gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAG_FILTER, glow::NEAREST as i32);
                let fbo = gl.create_framebuffer().expect("capture framebuffer");
                gl.bind_framebuffer(glow::FRAMEBUFFER, Some(fbo));
                gl.framebuffer_texture_2d(
                    glow::FRAMEBUFFER,
                    glow::COLOR_ATTACHMENT0,
                    glow::TEXTURE_2D,
                    Some(tex),
                    0,
                );
                (fbo, tex)
            });
            let force = self.knobs.forcecache;
            let t0 = std::time::Instant::now();
            self.render(Some(fbo), w, h, true, force, force);
            self.frame_log(t0);
            self.gl.bind_framebuffer(glow::FRAMEBUFFER, Some(fbo));
            self.gl.pixel_store_i32(glow::PACK_ALIGNMENT, 1);
            self.gl.read_pixels(
                0,
                0,
                w,
                h,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelPackData::Slice(Some(&mut px)),
            );
            self.gl.bind_framebuffer(glow::FRAMEBUFFER, None);
        }
        self.finish_frame();
        // GL rows run bottom-up.
        let row = (w * 4) as usize;
        let mut out = vec![0u8; px.len()];
        for y in 0..h as usize {
            let src = (h as usize - 1 - y) * row;
            out[y * row..(y + 1) * row].copy_from_slice(&px[src..src + row]);
        }
        out
    }

    /// `EMBER_RENDER_LOG=1` (diagnostics): after submitting the frame, wait for the GPU
    /// and log submit and GPU-drain times for this frame.
    unsafe fn frame_log(&self, t0: std::time::Instant) {
        static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        if !*ON.get_or_init(|| std::env::var_os("EMBER_RENDER_LOG").is_some()) {
            return;
        }
        let t1 = std::time::Instant::now();
        self.gl.finish();
        let t2 = std::time::Instant::now();
        eprintln!(
            "rframe t={:.3} submit={:.2} gpu={:.2}{}",
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64()),
            (t1 - t0).as_secs_f64() * 1e3,
            (t2 - t1).as_secs_f64() * 1e3,
            self.log_extra()
        );
    }

    /// The last frame's draw statistics (pieces, batches, layer use, CPU split of the
    /// submit), for diagnostics such as the key-latency log.
    pub fn frame_summary(&self) -> String {
        self.log_extra()
    }

    fn log_extra(&self) -> String {
        format!(
            " pieces={} batches={} layer={} prefix={} cpu(plan,cull,build,draw)={:.1},{:.1},{:.1},{:.1}",
            self.drawn.iter().filter(|p| p.alive).count(),
            self.batches.len(),
            self.stats.mode,
            self.stats.prefix,
            self.stats.cpu[0],
            self.stats.cpu[1],
            self.stats.cpu[2],
            self.stats.cpu[3]
        )
    }

    fn finish_frame(&mut self) -> bool {
        self.frames_rendered += 1;
        // GL may hand a deleted texture's name to the next upload: drop any layer that
        // used one.
        let gone = self.images.evict(&self.gl, self.frame);
        if !gone.is_empty() {
            self.forget_textures(&gone);
        }
        self.fonts.overflowed
    }

    /// Turn the drawn pieces into one vertex stream and a batch list, and upload it.
    /// Batches never straddle quad `split`; returns the number of batches before it. With
    /// `layer`, the six vertices of a full-canvas layer quad for a `w` x `h` target
    /// (carrying `overlay` as its colour) are appended last.
    unsafe fn build(&mut self, split: usize, layer: bool, w: i32, h: i32, overlay: [u8; 4]) -> usize {
        self.verts.clear();
        self.batches.clear();
        let mut n_before = 0;
        for p in self.drawn.iter().filter(|p| p.alive) {
            let start = self.verts.len() as i32;
            let tex = if p.prog.textured() { p.tex } else { None };
            let before = (p.quad as usize) < split;
            // A batch may only grow on its own side of the split.
            let joinable = before || self.batches.len() > n_before;
            match self.batches.last_mut() {
                Some(b) if joinable && b.prog == p.prog && b.clip == p.clip && b.tex == tex => b.count += 6,
                _ => self.batches.push(Batch { prog: p.prog, tex, clip: p.clip, start, count: 6 }),
            }
            if before {
                n_before = self.batches.len();
            }
            let [tl, tr, br, bl] = p.v;
            self.verts.extend_from_slice(&[tl, tr, br, tl, br, bl]);
        }
        if layer {
            self.push_layer_quad(w, h, overlay);
        }
        let gl = &self.gl;
        gl.bind_buffer(glow::ARRAY_BUFFER, Some(self.vbo));
        let bytes = std::slice::from_raw_parts(
            self.verts.as_ptr() as *const u8,
            self.verts.len() * std::mem::size_of::<Vertex>(),
        );
        gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, bytes, glow::STREAM_DRAW);
        n_before
    }

    /// Issue the built batches. `filter` is a bit mask of `Prog`s to draw (profiling).
    unsafe fn draw(&self, batches: &[Batch], filter: u8, viewport: (i32, i32, i32, i32)) {
        let gl = &self.gl;
        gl.disable(glow::DEPTH_TEST);
        gl.disable(glow::CULL_FACE);
        gl.disable(glow::SCISSOR_TEST);
        gl.enable(glow::BLEND);
        gl.blend_func(glow::ONE, glow::ONE_MINUS_SRC_ALPHA);
        for p in &self.programs {
            gl.use_program(Some(p.id));
            gl.uniform_4_f32(p.u_view.as_ref(), 2.0 / CANVAS_W, -2.0 / CANVAS_H, -1.0, 1.0);
            gl.uniform_1_f32(p.u_scale.as_ref(), self.scale);
        }
        gl.active_texture(glow::TEXTURE0);
        gl.bind_buffer(glow::ARRAY_BUFFER, Some(self.vbo));
        let stride = std::mem::size_of::<Vertex>() as i32;
        let floats = [(0u32, 2, 0), (1, 2, 8), (2, 2, 16), (3, 2, 24), (4, 4, 32)];
        for (i, size, offset) in floats {
            gl.enable_vertex_attrib_array(i);
            gl.vertex_attrib_pointer_f32(i, size, glow::FLOAT, false, stride, offset);
        }
        gl.enable_vertex_attrib_array(5);
        gl.vertex_attrib_pointer_f32(5, 4, glow::UNSIGNED_BYTE, true, stride, 48);

        let (vx, vy, vw, vh) = viewport;
        let s = vw as f32 / CANVAS_W;
        let mut cur_prog = None;
        let mut cur_clip = None;
        let mut cur_tex = None;
        let mut first = true;
        for b in batches {
            if filter & (1 << b.prog as u8) == 0 {
                continue;
            }
            if first || b.clip != cur_clip {
                match b.clip {
                    Some(c) => {
                        // GL scissor boxes are bottom-up and relative to the framebuffer.
                        let x0 = (c.x * s).round() as i32;
                        let x1 = (c.right() * s).round() as i32;
                        let y0 = vh - (c.bottom() * s).round() as i32;
                        let y1 = vh - (c.y * s).round() as i32;
                        gl.enable(glow::SCISSOR_TEST);
                        gl.scissor(vx + x0, vy + y0, (x1 - x0).max(0), (y1 - y0).max(0));
                    }
                    None => gl.disable(glow::SCISSOR_TEST),
                }
                cur_clip = b.clip;
            }
            if cur_prog != Some(b.prog) {
                gl.use_program(Some(self.programs[b.prog as usize].id));
                cur_prog = Some(b.prog);
            }
            if b.prog.textured() && (first || b.tex != cur_tex) {
                gl.bind_texture(glow::TEXTURE_2D, b.tex);
                cur_tex = b.tex;
            }
            first = false;
            gl.draw_arrays(glow::TRIANGLES, b.start, b.count);
        }
        gl.disable(glow::SCISSOR_TEST);
    }

    // ---- draw state ------------------------------------------------------------------

    /// Opacity multiplied into everything drawn until changed (group fades).
    pub fn set_opacity(&mut self, a: f32) {
        self.opacity = a.clamp(0.0, 1.0);
    }

    /// Translation added to everything drawn until changed (group slides).
    /// Restrict drawing to `r` (canvas pixels) until cleared with `None`. Not affected by
    /// `set_offset`.
    pub fn set_clip(&mut self, r: Option<Rect>) {
        self.clip = r;
    }

    pub fn set_offset(&mut self, dx: f32, dy: f32) {
        self.off = (dx, dy);
    }

    // ---- shapes ----------------------------------------------------------------------

    pub fn fill(&mut self, r: Rect, radius: f32, color: Color) {
        let c = color.premul(self.opacity);
        let shape = Shape { rect: r, radius, stroke: 0.0 };
        self.quad(None, MODE_SOLID, r, [0.0; 4], [c; 4], Some(shape), true, false);
    }

    /// A ring `width` thick hugging the inside edge of `r`.
    pub fn ring(&mut self, r: Rect, radius: f32, width: f32, color: Color) {
        let c = color.premul(self.opacity);
        let shape = Shape { rect: r, radius, stroke: width };
        self.quad(None, MODE_SOLID, r, [0.0; 4], [c; 4], Some(shape), true, false);
    }

    /// Fill `part`, clipped to the rounded rect `shape` (progress bars flush with a card's
    /// rounded bottom edge).
    pub fn fill_clipped(&mut self, part: Rect, shape: Rect, radius: f32, color: Color) {
        let c = color.premul(self.opacity);
        let shape = Shape { rect: shape, radius, stroke: 0.0 };
        self.quad(None, MODE_SOLID, part, [0.0; 4], [c; 4], Some(shape), false, false);
    }

    /// Horizontal multi-stop gradient. Stops are `(position 0..=1, colour)`, ascending.
    pub fn gradient_h(&mut self, r: Rect, stops: &[(f32, Color)]) {
        for pair in stops.windows(2) {
            let (p0, c0) = pair[0];
            let (p1, c1) = pair[1];
            let (a, b) = (c0.premul(self.opacity), c1.premul(self.opacity));
            let seg = Rect::new(r.x + r.w * p0, r.y, r.w * (p1 - p0), r.h);
            self.quad(None, MODE_SOLID, seg, [0.0; 4], [a, b, b, a], None, false, false);
        }
    }

    /// Vertical multi-stop gradient, top to bottom.
    pub fn gradient_v(&mut self, r: Rect, stops: &[(f32, Color)]) {
        for pair in stops.windows(2) {
            let (p0, c0) = pair[0];
            let (p1, c1) = pair[1];
            let (a, b) = (c0.premul(self.opacity), c1.premul(self.opacity));
            let seg = Rect::new(r.x, r.y + r.h * p0, r.w, r.h * (p1 - p0));
            self.quad(None, MODE_SOLID, seg, [0.0; 4], [a, a, b, b], None, false, false);
        }
    }

    // ---- images ----------------------------------------------------------------------

    /// Draw `req` stretched over `r` with rounded corners. Returns false (drawing nothing)
    /// while the image is still decoding; the waker fires when it lands.
    pub fn image(&mut self, req: &ImageReq, r: Rect, radius: f32, tint: Color) -> bool {
        let Some(img) = self.images.get(req, self.frame, true) else { return false };
        let c = tint.premul(self.opacity);
        let shape = Shape { rect: r, radius, stroke: 0.0 };
        self.quad(Some(img.tex), MODE_IMAGE, r, [0.0, 0.0, 1.0, 1.0], [c; 4], Some(shape), true, img.opaque);
        true
    }

    /// Draw a `Fit::Contain` image at its decoded size, aligned inside `bx`
    /// (`ax`/`ay`: 0 = left/top, 0.5 = centre, 1 = right/bottom). Returns where it landed.
    pub fn image_in(&mut self, req: &ImageReq, bx: Rect, ax: f32, ay: f32, tint: Color) -> Option<Rect> {
        let img = self.images.get(req, self.frame, true)?;
        let (w, h) = (img.w as f32, img.h as f32);
        let r = Rect::new(bx.x + (bx.w - w) * ax, bx.y + (bx.h - h) * ay, w, h);
        let c = tint.premul(self.opacity);
        self.quad(Some(img.tex), MODE_IMAGE, r, [0.0, 0.0, 1.0, 1.0], [c; 4], None, false, img.opaque);
        Some(r)
    }

    /// Start decoding `req` now so it is ready before it is first drawn (the next
    /// spotlight backdrop, say). Also keeps it fresh in the LRU.
    pub fn prefetch(&mut self, req: &ImageReq) {
        self.images.get(req, self.frame, false);
    }

    /// True once `req` is decoded and uploaded (drawing it would show it). Queues the decode
    /// like a prefetch when it is not.
    pub fn image_ready(&mut self, req: &ImageReq) -> bool {
        self.images.get(req, self.frame, false).is_some()
    }

    /// True if `req` could not be decoded, so callers can draw a fallback. False while it
    /// is still loading.
    pub fn image_failed(&self, req: &ImageReq) -> bool {
        self.images.failed(req)
    }

    // ---- text ------------------------------------------------------------------------

    pub fn measure(&self, text: &str, st: &TextStyle) -> f32 {
        text.chars().map(|c| self.fonts.step(st.weight, c, st.size, st.tracking)).sum()
    }

    /// Draw one run starting at `x` on `baseline`. Returns the advance.
    pub fn text_at(&mut self, x: f32, baseline: f32, text: &str, st: &TextStyle) -> f32 {
        let s = self.scale;
        let color = st.color.premul(self.opacity);
        let base_dev = (baseline * s).round();
        let atlas = ATLAS_SIZE as f32;
        let mut pen = x;
        for ch in text.chars() {
            let glyph = unsafe { self.fonts.glyph(&self.gl, st.weight, ch, st.size * s) };
            if let Some(g) = glyph.filter(|g| g.w > 0 && g.h > 0) {
                // Snap to the device grid so glyph texels map 1:1.
                let gx = (pen * s).round() + g.xmin as f32;
                let gy = base_dev - g.ymin as f32 - g.h as f32;
                let r = Rect::new(gx / s, gy / s, g.w as f32 / s, g.h as f32 / s);
                let uv = [
                    g.x as f32 / atlas,
                    g.y as f32 / atlas,
                    (g.x + g.w) as f32 / atlas,
                    (g.y + g.h) as f32 / atlas,
                ];
                self.quad(Some(self.fonts.tex), MODE_GLYPH, r, uv, [color; 4], None, false, false);
            }
            pen += self.fonts.step(st.weight, ch, st.size, st.tracking);
        }
        pen - x
    }

    /// One line, vertically centred in `r`, truncated with an ellipsis if it doesn't fit.
    /// Returns the drawn width.
    pub fn label(&mut self, r: Rect, text: &str, st: &TextStyle, align: Align) -> f32 {
        let fitted = self.ellipsize(text, st, r.w);
        let w = self.measure(&fitted, st);
        let x = match align {
            Align::Left => r.x,
            Align::Center => r.x + (r.w - w) * 0.5,
            Align::Right => r.x + r.w - w,
        };
        let baseline = self.baseline_in(r.y, r.h, st);
        self.text_at(x, baseline, &fitted, st);
        w
    }

    /// Word-wrapped text clamped to `max_lines`, the last line ellipsised.
    pub fn paragraph(&mut self, r: Rect, text: &str, st: &TextStyle, line_h: f32, max_lines: usize) {
        let space = self.measure(" ", st);
        let mut lines: Vec<String> = Vec::new();
        let mut cur = String::new();
        let mut cur_w = 0.0;
        let mut words = text.split_whitespace().peekable();
        while let Some(word) = words.next() {
            let ww = self.measure(word, st);
            if !cur.is_empty() && cur_w + space + ww > r.w {
                if lines.len() + 1 == max_lines {
                    // Out of lines: push the rest onto this one and let it truncate.
                    cur.push(' ');
                    cur.push_str(word);
                    for rest in words.by_ref() {
                        cur.push(' ');
                        cur.push_str(rest);
                    }
                    break;
                }
                lines.push(std::mem::take(&mut cur));
                cur_w = 0.0;
            }
            if !cur.is_empty() {
                cur.push(' ');
                cur_w += space;
            }
            cur.push_str(word);
            cur_w += ww;
        }
        if !cur.is_empty() {
            lines.push(cur);
        }
        for (i, line) in lines.iter().enumerate() {
            let fitted = self.ellipsize(line, st, r.w);
            let baseline = self.baseline_in(r.y + i as f32 * line_h, line_h, st);
            self.text_at(r.x, baseline, &fitted, st);
        }
    }

    fn baseline_in(&self, y: f32, h: f32, st: &TextStyle) -> f32 {
        let (asc, desc) = self.fonts.vmetrics(st.weight, st.size);
        y + h * 0.5 + (asc + desc) * 0.5
    }

    fn ellipsize(&self, text: &str, st: &TextStyle, max_w: f32) -> String {
        if self.measure(text, st) <= max_w {
            return text.to_string();
        }
        let ell = self.measure("…", st);
        let mut w = 0.0;
        let mut out = String::new();
        for ch in text.chars() {
            let adv = self.fonts.step(st.weight, ch, st.size, st.tracking);
            if w + adv + ell > max_w {
                break;
            }
            w += adv;
            out.push(ch);
        }
        let mut out = out.trim_end().to_string();
        out.push('…');
        out
    }

    // ---- stats -----------------------------------------------------------------------

    pub fn frames_rendered(&self) -> u64 {
        self.frames_rendered
    }
    pub fn images_pending(&self) -> usize {
        self.images.pending()
    }
    pub fn texture_bytes(&self) -> usize {
        self.images.bytes()
    }

    // ---- internals -------------------------------------------------------------------

    /// Push one quad. `uv` is `[u0, v0, u1, v1]`; `colors` are premultiplied, in
    /// top-left, top-right, bottom-right, bottom-left order. `grow` pads the geometry by a
    /// device pixel so the shape's anti-aliased edge isn't cut off. `tex_opaque`: every
    /// texel of `tex` has alpha 255.
    ///
    /// A shaped quad is split into its interior, where coverage is exactly 1 (drawn with
    /// the plain flat/texture program, or skipped for a ring), and border strips that run
    /// the signed-distance program. The output is the same as running the SDF everywhere.
    #[allow(clippy::too_many_arguments)]
    fn quad(
        &mut self,
        tex: Option<glow::Texture>,
        mode: f32,
        r: Rect,
        uv: [f32; 4],
        colors: [[u8; 4]; 4],
        shape: Option<Shape>,
        grow: bool,
        tex_opaque: bool,
    ) {
        if r.w <= 0.0 || r.h <= 0.0 || colors.iter().all(|c| c[3] == 0) {
            return;
        }
        let pad = if grow { 1.0 / self.scale.max(1e-3) } else { 0.0 };
        let (x0, y0, x1, y1) = (r.x - pad, r.y - pad, r.right() + pad, r.bottom() + pad);
        let du = (uv[2] - uv[0]) * pad / r.w;
        let dv = (uv[3] - uv[1]) * pad / r.h;
        let (u0, v0, u1, v1) = (uv[0] - du, uv[1] - dv, uv[2] + du, uv[3] + dv);

        let quad_idx = self.quads.len() as u32;
        let info = layer::QuadInfo::new(self, tex, mode, r, uv, colors, shape, grow, tex_opaque);
        self.quads.push(info);
        let uniform = colors.iter().all(|c| *c == colors[0]);
        let color_opaque = colors.iter().all(|c| c[3] == 255);
        let (plain, sdf, opaque) = if mode == MODE_GLYPH {
            (Prog::Glyph, Prog::Glyph, false)
        } else if mode == MODE_IMAGE {
            (Prog::Tex, Prog::TexSdf, color_opaque && tex_opaque)
        } else {
            (Prog::Flat, Prog::Sdf, color_opaque)
        };

        let (center, half, shp) = match shape {
            Some(s) => {
                let half = [s.rect.w * 0.5, s.rect.h * 0.5];
                let radius = s.radius.min(half[0]).min(half[1]).max(0.0);
                (s.rect.center(), half, [radius, s.stroke, mode, 0.0])
            }
            None => ((0.0, 0.0), [1.0e5, 1.0e5], [0.0, 0.0, mode, 0.0]),
        };
        let ctx = PieceCtx {
            quad: [x0, y0, x1, y1],
            uv: [u0, v0, u1, v1],
            colors,
            center,
            half,
            shape: shp,
            off: self.off,
            tex,
            clip: self.clip,
            quad_idx,
        };

        let Some(s) = shape else {
            self.push(ctx.piece([x0, y0, x1, y1], plain, opaque, uniform));
            return;
        };
        // Interior: every pixel centre at least `m` inside each edge of the shape rect has
        // signed distance <= -m, so full coverage once m >= 0.5 device px (fill), or zero
        // coverage once m >= stroke + 0.5 device px (ring).
        let radius = shp[0];
        let aa = 0.5 / self.scale.max(1e-3);
        let m = if s.stroke > 0.0 { radius.max(s.stroke + aa) } else { radius.max(aa) } + 1e-3;
        let inner = [
            (s.rect.x + m).max(x0),
            (s.rect.y + m).max(y0),
            (s.rect.right() - m).min(x1),
            (s.rect.bottom() - m).min(y1),
        ];
        if self.knobs.nosplit || !uniform || inner[0] >= inner[2] || inner[1] >= inner[3] {
            self.push(ctx.piece([x0, y0, x1, y1], sdf, false, false));
            return;
        }
        let ma = aa + 1e-3;
        if s.stroke <= 0.0 && radius > ma {
            // Rounded fill: away from the corners, coverage is partial only within half a
            // device pixel of an edge. SDF on the four thin edge bands and the four corner
            // squares; the cross in between is fully covered.
            let (sx0, sy0, sx1, sy1) = (s.rect.x, s.rect.y, s.rect.right(), s.rect.bottom());
            let e = [(sx0 + ma).max(x0), (sy0 + ma).max(y0), (sx1 - ma).min(x1), (sy1 - ma).min(y1)];
            let c = [sx0 + radius, sy0 + radius, sx1 - radius, sy1 - radius];
            let mut sdf_parts = vec![
                [x0, y0, x1, e[1]],
                [x0, e[3], x1, y1],
                [x0, e[1], e[0], e[3]],
                [e[2], e[1], x1, e[3]],
                [e[0], e[1], c[0], c[1]],
                [c[2], e[1], e[2], c[1]],
                [e[0], c[3], c[0], e[3]],
                [c[2], c[3], e[2], e[3]],
            ];
            // `quad` may be a part of the shape (`fill_clipped`): keep what's inside it.
            for b in sdf_parts.iter_mut() {
                *b = isect(*b, [x0, y0, x1, y1]);
            }
            for b in sdf_parts {
                if b[0] < b[2] && b[1] < b[3] {
                    self.push(ctx.piece(b, sdf, false, false));
                }
            }
            // Plain parts last, so an opaque one can cull what lies under it.
            for b in [[c[0], e[1], c[2], c[1]], [c[0], c[3], c[2], e[3]], [e[0], c[1], e[2], c[3]]] {
                let b = isect(b, [x0, y0, x1, y1]);
                if b[0] < b[2] && b[1] < b[3] {
                    self.push(ctx.piece(b, plain, opaque, uniform));
                }
            }
            return;
        }
        for b in [
            [x0, y0, x1, inner[1]],
            [x0, inner[1], inner[0], inner[3]],
            [inner[2], inner[1], x1, inner[3]],
            [x0, inner[3], x1, y1],
        ] {
            if b[0] < b[2] && b[1] < b[3] {
                self.push(ctx.piece(b, sdf, false, false));
            }
        }
        if s.stroke <= 0.0 {
            // Pushed last so that, if opaque, it can cull what lies under it.
            self.push(ctx.piece(inner, plain, opaque, uniform));
        }
    }

    fn push(&mut self, p: Piece) {
        self.pieces.push(p);
    }

    /// Occlusion culling: copy the pushed pieces to `drawn`, letting each opaque piece
    /// drop (or cut down) the earlier pieces it hides. Pieces of quads from `split` on
    /// never touch those before it, so the prefix renders the same with or without the
    /// rest (the layer cache relies on that).
    fn cull(&mut self, split: usize) {
        self.drawn.clear();
        let mut floor = 0;
        let mut floor_set = split == 0;
        for i in 0..self.pieces.len() {
            let p = self.pieces[i];
            if !floor_set && p.quad as usize >= split {
                floor = self.drawn.len();
                floor_set = true;
            }
            self.drawn.push(p);
            if p.opaque && !self.knobs.nocull {
                self.occlude(self.drawn.len() - 1, floor);
            }
        }
        for q in self.quads.iter_mut() {
            q.vis = 0.0;
        }
        for p in self.drawn.iter().filter(|p| p.alive) {
            if let Some(q) = self.quads.get_mut(p.quad as usize) {
                q.vis += (p.b[2] - p.b[0]) * (p.b[3] - p.b[1]);
            }
        }
    }

    /// Opaque piece `drawn[n]` was just added: drop earlier pieces (down to `floor`) it
    /// hides completely, and cut large flat ones (a full-screen background fill) down to
    /// what stays visible.
    fn occlude(&mut self, n: usize, floor: usize) {
        let o = self.drawn[n];
        // Scissor boxes round to device pixels: trust a clip one canvas pixel in.
        let r = match o.clip {
            Some(c) => isect(o.b, [c.x + 1.0, c.y + 1.0, c.right() - 1.0, c.bottom() - 1.0]),
            None => o.b,
        };
        let area = |b: [f32; 4]| (b[2] - b[0]).max(0.0) * (b[3] - b[1]).max(0.0);
        if area(r) < 64.0 * 64.0 {
            return;
        }
        let mut j = n;
        while j > floor {
            j -= 1;
            let e = self.drawn[j];
            if !e.alive {
                continue;
            }
            let eb = match e.clip {
                Some(c) => isect(e.b, [c.x - 1.0, c.y - 1.0, c.right() + 1.0, c.bottom() + 1.0]),
                None => e.b,
            };
            if eb[0] >= eb[2] || eb[1] >= eb[3] || contains(r, eb) {
                self.drawn[j].alive = false;
                continue;
            }
            let hit = isect(eb, r);
            if e.uniform && e.prog == Prog::Flat && area(hit) > 64.0 * 64.0 {
                // Keep the up-to-four strips of `e` outside `r`.
                let b = e.b;
                let mut rest = Vec::with_capacity(4);
                for s in [
                    [b[0], b[1], b[2], r[1]],
                    [b[0], r[3], b[2], b[3]],
                    [b[0], r[1].max(b[1]), r[0], r[3].min(b[3])],
                    [r[2], r[1].max(b[1]), b[2], r[3].min(b[3])],
                ] {
                    let s = isect(s, b);
                    if s[0] < s[2] && s[1] < s[3] {
                        rest.push(e.resized(s));
                    }
                }
                self.drawn.splice(j..=j, rest);
            }
        }
    }

    /// Profiling: one timed run of `f` into `fb` after a full clear.
    unsafe fn timed(
        &mut self,
        label: &str,
        fb: Option<glow::Framebuffer>,
        w: i32,
        h: i32,
        vp: (i32, i32, i32, i32),
        f: &dyn Fn(&Self),
    ) {
        let gl = &self.gl;
        gl.finish();
        let t = std::time::Instant::now();
        gl.bind_framebuffer(glow::FRAMEBUFFER, fb);
        gl.viewport(0, 0, w, h);
        gl.disable(glow::SCISSOR_TEST);
        gl.clear_color(0.0, 0.0, 0.0, 1.0);
        gl.clear(glow::COLOR_BUFFER_BIT);
        gl.viewport(vp.0, vp.1, vp.2, vp.3);
        f(self);
        gl.finish();
        let ms = t.elapsed().as_secs_f64() * 1e3;
        let prof = self.prof.as_mut().unwrap();
        match prof.sums.iter_mut().find(|(l, _)| l == label) {
            Some(e) => e.1 += ms,
            None => prof.sums.push((label.to_string(), ms)),
        }
    }

    /// `EMBER_RENDER_PROF`: time the clear alone, one full-screen flat layer, the whole
    /// frame, and the frame restricted to each program. Expects `build` to have run;
    /// leaves the frame's vertex buffer bound and uploaded.
    unsafe fn profile(&mut self, fb: Option<glow::Framebuffer>, w: i32, h: i32, vp: (i32, i32, i32, i32)) {
        self.timed("clear", fb, w, h, vp, &|_| {});
        let saved = std::mem::take(&mut self.pieces);
        let saved_quads = std::mem::take(&mut self.quads);
        let full = Rect::new(0.0, 0.0, CANVAS_W, CANVAS_H);
        self.quad(None, MODE_SOLID, full, [0.0; 4], [[40, 40, 40, 255]; 4], None, false, false);
        self.cull(0);
        self.build(0, false, w, h, [0; 4]);
        self.timed("layer-flat", fb, w, h, vp, &|r| r.draw(&r.batches, 0xff, vp));
        self.pieces = saved;
        self.quads = saved_quads;
        self.cull(0);
        self.build(0, false, w, h, [0; 4]);
        self.timed("frame", fb, w, h, vp, &|r| r.draw(&r.batches, 0xff, vp));
        for (i, name) in PROG_NAMES.iter().enumerate() {
            self.timed(name, fb, w, h, vp, &|r| r.draw(&r.batches, 1 << i, vp));
        }
        // Per-draw overhead: every piece with the flat program, once batch by batch and
        // once as a single draw call.
        let flat_batches: Vec<Batch> = self
            .batches
            .iter()
            .map(|b| Batch { prog: Prog::Flat, tex: None, clip: None, ..*b })
            .collect();
        let n = self.verts.len() as i32;
        self.timed("all-flat-batched", fb, w, h, vp, &|r| r.draw(&flat_batches, 0xff, vp));
        let one = [Batch { prog: Prog::Flat, tex: None, clip: None, start: 0, count: n }];
        self.timed("all-flat-1draw", fb, w, h, vp, &|r| r.draw(&one, 0xff, vp));
        // Fragment area per program, in screens (canvas pixels).
        let mut area = [0f64; 5];
        for p in self.drawn.iter().filter(|p| p.alive) {
            let a = ((p.b[2] - p.b[0]) * (p.b[3] - p.b[1])) as f64;
            area[p.prog as usize] += a / (CANVAS_W * CANVAS_H) as f64;
        }
        let prof = self.prof.as_mut().unwrap();
        prof.n += 1;
        if prof.n.is_multiple_of(prof.period) {
            let mut line = format!("prof({} frames, ms):", prof.n);
            for (l, s) in prof.sums.iter_mut() {
                line += &format!(" {l}={:.1}", *s / prof.period as f64);
                *s = 0.0;
            }
            line += " | screens:";
            for (i, name) in PROG_NAMES.iter().enumerate() {
                line += &format!(" {name}={:.2}", area[i]);
            }
            line += &format!(" pieces={} batches={}", self.drawn.iter().filter(|p| p.alive).count(), self.batches.len());
            eprintln!("{line}");
        }
    }
}

/// What a quad's pieces share: the full quad and its attribute mapping.
struct PieceCtx {
    quad: [f32; 4],
    uv: [f32; 4],
    colors: [[u8; 4]; 4],
    center: (f32, f32),
    half: [f32; 2],
    shape: [f32; 4],
    off: (f32, f32),
    tex: Option<glow::Texture>,
    clip: Option<Rect>,
    quad_idx: u32,
}

impl PieceCtx {
    /// The sub-rectangle `b` (canvas, before offset) of the quad, with UVs and colours
    /// interpolated as the full quad would have them.
    fn piece(&self, b: [f32; 4], prog: Prog, opaque: bool, uniform: bool) -> Piece {
        let [x0, y0, x1, y1] = self.quad;
        let [u0, v0, u1, v1] = self.uv;
        let (ox, oy) = self.off;
        let lerp = |a: f32, b: f32, t: f32| a + (b - a) * t;
        let vert = |x: f32, y: f32| {
            let tx = if x1 > x0 { (x - x0) / (x1 - x0) } else { 0.0 };
            let ty = if y1 > y0 { (y - y0) / (y1 - y0) } else { 0.0 };
            let color = if x == x0 && y == y0 {
                self.colors[0]
            } else if x == x1 && y == y0 {
                self.colors[1]
            } else if x == x1 && y == y1 {
                self.colors[2]
            } else if x == x0 && y == y1 {
                self.colors[3]
            } else {
                // Only uniform-colour quads are ever split.
                self.colors[0]
            };
            Vertex {
                pos: [x + ox, y + oy],
                uv: [lerp(u0, u1, tx), lerp(v0, v1, ty)],
                local: [x - self.center.0, y - self.center.1],
                half: self.half,
                shape: self.shape,
                color,
            }
        };
        Piece {
            v: [vert(b[0], b[1]), vert(b[2], b[1]), vert(b[2], b[3]), vert(b[0], b[3])],
            prog,
            tex: self.tex,
            clip: self.clip,
            b: [b[0] + ox, b[1] + oy, b[2] + ox, b[3] + oy],
            opaque,
            uniform,
            alive: true,
            quad: self.quad_idx,
        }
    }
}

impl Piece {
    /// A flat uniform piece cut down to `b` (canvas, offset applied).
    fn resized(&self, b: [f32; 4]) -> Piece {
        let mut p = *self;
        let v = self.v[0];
        let at = |x: f32, y: f32| Vertex { pos: [x, y], ..v };
        p.v = [at(b[0], b[1]), at(b[2], b[1]), at(b[2], b[3]), at(b[0], b[3])];
        p.b = b;
        p
    }
}

fn isect(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    [a[0].max(b[0]), a[1].max(b[1]), a[2].min(b[2]), a[3].min(b[3])]
}

fn contains(outer: [f32; 4], inner: [f32; 4]) -> bool {
    inner[0] >= outer[0] && inner[1] >= outer[1] && inner[2] <= outer[2] && inner[3] <= outer[3]
}

/// Largest 16:9 viewport centred in the window: `(x, y, w, h)` in GL pixels.
fn fit_viewport(win_w: u32, win_h: u32) -> (i32, i32, i32, i32) {
    let (ww, wh) = (win_w.max(1) as f32, win_h.max(1) as f32);
    let s = (ww / CANVAS_W).min(wh / CANVAS_H);
    let (vw, vh) = ((CANVAS_W * s).round(), (CANVAS_H * s).round());
    (((ww - vw) * 0.5).round() as i32, ((wh - vh) * 0.5).round() as i32, vw as i32, vh as i32)
}

/// Device pixels per canvas pixel for a window of this size.
pub fn scale_for(win_w: u32, win_h: u32) -> f32 {
    let (_, _, vw, _) = fit_viewport(win_w, win_h);
    vw as f32 / CANVAS_W
}

unsafe fn link(gl: &glow::Context, vert: &str, frag: &str) -> Result<glow::Program, String> {
    let program = gl.create_program()?;
    let mut shaders = Vec::new();
    for (kind, src) in [(glow::VERTEX_SHADER, vert), (glow::FRAGMENT_SHADER, frag)] {
        let sh = gl.create_shader(kind)?;
        gl.shader_source(sh, src);
        gl.compile_shader(sh);
        if !gl.get_shader_compile_status(sh) {
            return Err(format!("shader compile failed: {}", gl.get_shader_info_log(sh)));
        }
        gl.attach_shader(program, sh);
        shaders.push(sh);
    }
    for (i, name) in ["a_pos", "a_uv", "a_local", "a_half", "a_shape", "a_color"].iter().enumerate() {
        gl.bind_attrib_location(program, i as u32, name);
    }
    gl.link_program(program);
    if !gl.get_program_link_status(program) {
        return Err(format!("shader link failed: {}", gl.get_program_info_log(program)));
    }
    for sh in shaders {
        gl.detach_shader(program, sh);
        gl.delete_shader(sh);
    }
    Ok(program)
}
