//! Async image decode + bounded LRU GPU texture cache.
//!
//! Images are decoded and resized to their exact display size on worker threads, so the
//! GPU only ever holds display-size textures and the UI thread never decodes.

use glow::HasContext;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::Waker;

/// A failed decode is tried again on a request after this long (the file may have been
/// re-downloaded after a prune).
const RETRY_FAILED: Duration = Duration::from_secs(60);
/// `EMBER_IMG_TIMING=1`: log every decode's time and queue wait.
fn timing() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("EMBER_IMG_TIMING").is_some())
}

/// Decode limits: a hostile or broken provider image must not take the 2 GB Pi down.
const MAX_DIM: u32 = 8192;
const MAX_ALLOC: u64 = 128 << 20;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Fit {
    /// Fill the box, cropping the overflow. `fx`/`fy` are the focal point in percent
    /// (50,50 = centred), like CSS `background-position`.
    Cover { fx: u8, fy: u8 },
    /// Fit inside the box keeping aspect ratio; the texture may be smaller than the box.
    Contain,
}

/// One image at one display size.
#[derive(Clone, Debug)]
pub struct ImageReq {
    /// File path, or a unique name when `data` is set.
    pub key: Arc<str>,
    /// Embedded bytes (icons); `None` reads `key` from disk.
    pub data: Option<&'static [u8]>,
    pub w: u32,
    pub h: u32,
    pub fit: Fit,
}

impl ImageReq {
    pub fn file(path: &str, w: u32, h: u32, fit: Fit) -> Self {
        ImageReq { key: path.into(), data: None, w, h, fit }
    }
    pub fn embedded(name: &'static str, data: &'static [u8], w: u32, h: u32) -> Self {
        ImageReq { key: name.into(), data: Some(data), w, h, fit: Fit::Contain }
    }
}

impl PartialEq for ImageReq {
    fn eq(&self, o: &Self) -> bool {
        self.key == o.key && self.w == o.w && self.h == o.h && self.fit == o.fit
    }
}
impl Eq for ImageReq {}
impl Hash for ImageReq {
    fn hash<H: Hasher>(&self, s: &mut H) {
        self.key.hash(s);
        self.w.hash(s);
        self.h.hash(s);
        self.fit.hash(s);
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Loaded {
    pub tex: glow::Texture,
    pub w: u32,
    pub h: u32,
    /// Every texel has alpha 255, so a quad of it (with an opaque tint) hides what's under.
    pub opaque: bool,
}

enum Entry {
    /// Decoding; `wanted` once something tried to draw it (not just prefetch it).
    Loading { wanted: bool },
    /// The decode failed at this time; retried on a request after `RETRY_FAILED`.
    Failed { at: Instant },
    Ready { img: Loaded, last_used: u64 },
}

struct Decoded {
    w: u32,
    h: u32,
    rgba: Vec<u8>,
    opaque: bool,
}

pub(crate) struct Images {
    cache: HashMap<ImageReq, Entry>,
    jobs: Sender<(ImageReq, Instant)>,
    done: Receiver<(ImageReq, Result<Decoded, String>)>,
    pending: usize,
    bytes: usize,
    cap: usize,
    /// Files whose decode failure was logged (retries don't log again).
    logged: std::collections::HashSet<Arc<str>>,
}

impl Images {
    pub fn new(waker: Waker, threads: usize, cap_bytes: usize) -> Self {
        let (jobs, job_rx) = channel::<(ImageReq, Instant)>();
        let (done_tx, done) = channel();
        let job_rx = Arc::new(Mutex::new(job_rx));
        for i in 0..threads.max(1) {
            let job_rx = job_rx.clone();
            let done_tx = done_tx.clone();
            let waker = waker.clone();
            std::thread::Builder::new()
                .name(format!("ember-img-{i}"))
                .spawn(move || loop {
                    // The lock is held only while waiting for a job, not while decoding.
                    let (job, queued) = match job_rx.lock().unwrap().recv() {
                        Ok(j) => j,
                        Err(_) => return,
                    };
                    let t = Instant::now();
                    let res = decode(&job);
                    if timing() {
                        let name = std::path::Path::new(&*job.key).file_name().map(|n| n.to_string_lossy().into_owned());
                        eprintln!(
                            "ember: img {} {}x{} decoded in {} ms on {i} (job {} ms after queue)",
                            name.as_deref().unwrap_or("?"), job.w, job.h, t.elapsed().as_millis(),
                            t.saturating_duration_since(queued).as_millis()
                        );
                    }
                    if done_tx.send((job, res)).is_err() {
                        return;
                    }
                    waker();
                })
                .expect("spawn image worker");
        }
        Images { cache: HashMap::new(), jobs, done, pending: 0, bytes: 0, cap: cap_bytes, logged: Default::default() }
    }

    pub fn pending(&self) -> usize {
        self.pending
    }
    pub fn bytes(&self) -> usize {
        self.bytes
    }

    /// Upload finished decodes. Returns true if a redraw would show something new: an
    /// image a frame tried to draw arrived (or failed, so its fallback can show). Images
    /// that were only prefetched don't count, so they never cause a frame on their own.
    pub fn poll(&mut self, gl: &glow::Context, frame: u64) -> bool {
        let mut any = false;
        while let Ok((req, res)) = self.done.try_recv() {
            self.pending = self.pending.saturating_sub(1);
            let wanted = matches!(self.cache.get(&req), Some(Entry::Loading { wanted: true }));
            match res {
                Ok(d) => {
                    let t = Instant::now();
                    let tex = unsafe { upload(gl, &d) };
                    if timing() && t.elapsed() > Duration::from_millis(5) {
                        eprintln!("ember: img {}x{} uploaded in {} ms", d.w, d.h, t.elapsed().as_millis());
                    }
                    self.bytes += (d.w * d.h * 4) as usize;
                    let img = Loaded { tex, w: d.w, h: d.h, opaque: d.opaque };
                    self.cache.insert(req, Entry::Ready { img, last_used: frame });
                }
                // A retry that fails again: logged once already.
                Err(_) if !self.logged.insert(req.key.clone()) => {
                    self.cache.insert(req, Entry::Failed { at: Instant::now() });
                }
                Err(e) => {
                    // File name only: a path or URL could name the provider (review F2).
                    let name = std::path::Path::new(&*req.key).file_name().map(|n| n.to_string_lossy());
                    eprintln!("ember: image {} failed: {e}", name.as_deref().unwrap_or("?"));
                    self.cache.insert(req, Entry::Failed { at: Instant::now() });
                }
            }
            any |= wanted;
        }
        any
    }

    /// Texture for `req` if it is ready; otherwise queue the decode and return `None`.
    /// `want`: the caller draws it now (a prefetch passes false).
    pub fn get(&mut self, req: &ImageReq, frame: u64, want: bool) -> Option<Loaded> {
        match self.cache.get_mut(req) {
            Some(Entry::Ready { img, last_used }) => {
                *last_used = frame;
                Some(*img)
            }
            Some(Entry::Loading { wanted }) => {
                *wanted |= want;
                None
            }
            // A file that failed may have been (re)written since, e.g. a download
            // finished: try again now and then.
            Some(Entry::Failed { at }) if at.elapsed() >= RETRY_FAILED => {
                self.queue(req, want);
                None
            }
            Some(Entry::Failed { .. }) => None,
            None => {
                self.queue(req, want);
                None
            }
        }
    }

    fn queue(&mut self, req: &ImageReq, wanted: bool) {
        self.cache.insert(req.clone(), Entry::Loading { wanted });
        self.pending += 1;
        let _ = self.jobs.send((req.clone(), Instant::now()));
    }

    /// True once a decode of `req` has failed (as opposed to still being in flight).
    pub fn failed(&self, req: &ImageReq) -> bool {
        matches!(self.cache.get(req), Some(Entry::Failed { .. }))
    }

    /// Drop least-recently-used textures until under the cap. Anything drawn in the
    /// current frame is never evicted. Returns the deleted textures.
    pub fn evict(&mut self, gl: &glow::Context, frame: u64) -> Vec<glow::Texture> {
        let mut gone = Vec::new();
        if self.bytes <= self.cap {
            return gone;
        }
        let mut old: Vec<(u64, ImageReq)> = self
            .cache
            .iter()
            .filter_map(|(k, e)| match e {
                Entry::Ready { last_used, .. } if *last_used < frame => Some((*last_used, k.clone())),
                _ => None,
            })
            .collect();
        old.sort_by_key(|(used, _)| *used);
        for (_, key) in old {
            if self.bytes <= self.cap {
                break;
            }
            if let Some(Entry::Ready { img, .. }) = self.cache.remove(&key) {
                unsafe { gl.delete_texture(img.tex) };
                self.bytes -= (img.w * img.h * 4) as usize;
                gone.push(img.tex);
            }
        }
        gone
    }
}

unsafe fn upload(gl: &glow::Context, d: &Decoded) -> glow::Texture {
    let tex = gl.create_texture().expect("create texture");
    gl.bind_texture(glow::TEXTURE_2D, Some(tex));
    gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
    gl.tex_image_2d(
        glow::TEXTURE_2D,
        0,
        glow::RGBA as i32,
        d.w as i32,
        d.h as i32,
        0,
        glow::RGBA,
        glow::UNSIGNED_BYTE,
        glow::PixelUnpackData::Slice(Some(&d.rgba)),
    );
    // NPOT textures in GLES2: no mipmaps, clamp only.
    gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MIN_FILTER, glow::LINEAR as i32);
    gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAG_FILTER, glow::LINEAR as i32);
    gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE as i32);
    gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE as i32);
    tex
}

/// Downscale: an area average (`thumbnail`, integer maths) is a good minification filter
/// and several times faster than a CatmullRom `resize` of the same size on the Pi.
fn shrink(src: &image::RgbaImage, w: u32, h: u32) -> image::RgbaImage {
    if (w, h) == src.dimensions() {
        return src.clone();
    }
    image::imageops::thumbnail(src, w, h)
}

fn decode(req: &ImageReq) -> Result<Decoded, String> {
    use image::imageops::{self, FilterType};

    fn limited<R: std::io::BufRead + std::io::Seek>(r: R) -> image::ImageResult<image::DynamicImage> {
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(MAX_DIM);
        limits.max_image_height = Some(MAX_DIM);
        limits.max_alloc = Some(MAX_ALLOC);
        // Sniff the format: cached art may carry a stale or no extension.
        let mut r = image::ImageReader::new(r).with_guessed_format().map_err(image::ImageError::IoError)?;
        r.limits(limits);
        r.decode()
    }
    let img = match req.data {
        Some(bytes) => limited(std::io::Cursor::new(bytes)),
        None => std::fs::File::open(&*req.key)
            .map_err(image::ImageError::IoError)
            .and_then(|f| limited(std::io::BufReader::new(f))),
    }
    .map_err(|e| e.to_string())?;
    // `into_rgba8` copies: count that against the same budget.
    if img.width() as u64 * img.height() as u64 * 4 > MAX_ALLOC {
        return Err(format!("{}x{} is too large", img.width(), img.height()));
    }
    let src = img.into_rgba8();
    let (iw, ih) = (src.width().max(1), src.height().max(1));
    let (bw, bh) = (req.w.max(1), req.h.max(1));

    let mut out = match req.fit {
        Fit::Cover { fx, fy } => {
            let s = (bw as f32 / iw as f32).max(bh as f32 / ih as f32);
            if s >= 1.0 {
                // Upscaling (a 1280x720 backdrop for a 1500x1080 box): crop the covered part
                // at the source's resolution and let the GPU stretch it when drawing (the quad
                // maps the whole texture onto the box). A CPU CatmullRom upscale to 1920x1080
                // took ~2 s on the Pi at boot (1.4 s warm) and adds no detail.
                let cw = ((bw as f32 / s).round() as u32).clamp(1, iw);
                let ch = ((bh as f32 / s).round() as u32).clamp(1, ih);
                let ox = ((iw - cw) as f32 * fx as f32 / 100.0).round() as u32;
                let oy = ((ih - ch) as f32 * fy as f32 / 100.0).round() as u32;
                if (cw, ch) == (iw, ih) {
                    src
                } else {
                    imageops::crop_imm(&src, ox, oy, cw, ch).to_image()
                }
            } else {
                let rw = ((iw as f32 * s).ceil() as u32).max(bw);
                let rh = ((ih as f32 * s).ceil() as u32).max(bh);
                let scaled = shrink(&src, rw, rh);
                let ox = ((rw - bw) as f32 * fx as f32 / 100.0).round() as u32;
                let oy = ((rh - bh) as f32 * fy as f32 / 100.0).round() as u32;
                imageops::crop_imm(&scaled, ox, oy, bw, bh).to_image()
            }
        }
        Fit::Contain => {
            let s = (bw as f32 / iw as f32).min(bh as f32 / ih as f32);
            let rw = ((iw as f32 * s).round() as u32).clamp(1, bw);
            let rh = ((ih as f32 * s).round() as u32).clamp(1, bh);
            if (rw, rh) == (iw, ih) {
                src
            } else if s < 1.0 {
                shrink(&src, rw, rh)
            } else {
                imageops::resize(&src, rw, rh, FilterType::CatmullRom)
            }
        }
    };

    // The renderer blends premultiplied alpha.
    let mut opaque = true;
    for p in out.pixels_mut() {
        let a = p.0[3] as u32;
        if a != 255 {
            opaque = false;
            for c in &mut p.0[..3] {
                *c = ((*c as u32 * a + 127) / 255) as u8;
            }
        }
    }
    Ok(Decoded { w: out.width(), h: out.height(), rgba: out.into_raw(), opaque })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str, bytes: &[u8]) -> String {
        let dir = std::env::temp_dir().join(format!("ember-render-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join(name);
        std::fs::write(&p, bytes).unwrap();
        p.to_string_lossy().into_owned()
    }

    fn encode(img: &image::RgbaImage, fmt: image::ImageFormat) -> Vec<u8> {
        let mut out = std::io::Cursor::new(Vec::new());
        img.write_to(&mut out, fmt).unwrap();
        out.into_inner()
    }

    #[test]
    fn decodes_webp_whatever_the_extension() {
        let img = image::RgbaImage::from_fn(8, 4, |x, _| image::Rgba([x as u8 * 30, 0, 0, 255]));
        let webp = encode(&img, image::ImageFormat::WebP);
        for name in ["a.webp", "b.jpg", "c"] {
            let req = ImageReq::file(&temp(name, &webp), 8, 4, Fit::Contain);
            let d = decode(&req).unwrap_or_else(|e| panic!("{name}: {e}"));
            assert_eq!((d.w, d.h), (8, 4));
            assert!(d.opaque);
            assert_eq!(&d.rgba[4 * 7..4 * 8], &[210, 0, 0, 255]);
        }
    }

    #[test]
    fn cover_upscale_crops_at_source_resolution() {
        // 1280x720 into a 1500x1080 box: scale 1.5, covered part 1000x720 from the centre.
        let img = image::RgbaImage::from_fn(1280, 720, |x, _| image::Rgba([(x / 6) as u8, 0, 0, 255]));
        let jpg = encode(&img, image::ImageFormat::Png);
        let req = ImageReq::file(&temp("up.png", &jpg), 1500, 1080, Fit::Cover { fx: 50, fy: 30 });
        let d = decode(&req).unwrap();
        assert_eq!((d.w, d.h), (1000, 720));
        assert_eq!(d.rgba[0], (140 / 6) as u8, "starts at x = (1280-1000)/2");
    }

    #[test]
    fn cover_downscale_fills_the_box() {
        let img = image::RgbaImage::from_pixel(3840, 2160, image::Rgba([10, 20, 30, 255]));
        let png = encode(&img, image::ImageFormat::Png);
        let req = ImageReq::file(&temp("down.png", &png), 1500, 1080, Fit::Cover { fx: 50, fy: 30 });
        let d = decode(&req).unwrap();
        assert_eq!((d.w, d.h), (1500, 1080));
        assert_eq!(&d.rgba[..4], &[10, 20, 30, 255]);
    }

    #[test]
    fn rejects_huge_images() {
        let img = image::RgbaImage::new(MAX_DIM + 1, 1);
        let png = encode(&img, image::ImageFormat::Png);
        let req = ImageReq::file(&temp("huge.png", &png), 100, 100, Fit::Contain);
        assert!(decode(&req).is_err());
    }
}

#[cfg(test)]
mod real_files {
    /// `EMBER_WEBP_DIR=~/.cache/ember/ui-art cargo test -p ember-render -- --ignored`: every
    /// `.webp` there decodes (provider art is lossy WebP).
    #[test]
    #[ignore]
    fn real_webp_files_decode() {
        let dir = std::env::var("EMBER_WEBP_DIR").expect("EMBER_WEBP_DIR");
        let mut n = 0;
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            let p = e.path();
            if p.extension().is_some_and(|x| x == "webp") {
                let req = super::ImageReq::file(&p.to_string_lossy(), 300, 200, super::Fit::Contain);
                let d = super::decode(&req).unwrap_or_else(|e| panic!("{}: {e}", p.display()));
                assert!(d.w > 0 && d.h > 0);
                n += 1;
            }
        }
        eprintln!("decoded {n} webp files");
        assert!(n > 0);
    }
}
