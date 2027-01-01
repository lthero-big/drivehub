//! In-process 1080×1920 @ 30fps frame compositor matching `ref/render3.py` visual fidelity:
//! - Layouts: `single`, `stack3`, `frame`, `duo`
//! - Transitions: `punch`, `whipL`, `whipR`, `whipU`, `zoom`, `flash`, `fade`, `glitch`, `spin`
//! - Motions: `push`, `pull`, `up`, `down`, `pan`, `still` (+ climax beat pulse)
//! - Grading LUTs, vignette, light leak, 4-frame film grain, retro date stamp, letterbox,
//!   transition motion blur, and fancy text/decoration compositing
//! - Low-priority dedicated `rayon` pool capped to `render_threads` streaming raw RGB24 frames
//!   directly into `ffmpeg` stdin.
use crate::film::audio::{
    is_disk_full_stderr, is_disk_nearly_full, kill_child_group, measure_mp4_loudness,
    prepare_normalized_audio, spawn_video_mux_encoder_with_comment, AudioLoudnessStats,
};
use crate::film::fancy::{
    global_fonts, prepare_captions_rich, render_prepared_caption, FontBank, PreparedCaption,
    WindowBoxes,
};
use crate::film::layout::{
    contain_fit_in_cell, crop_subject_box, map_box_in_contain_cell, protected_fits_cover,
    solve_cover_crop, PixelRect,
};
use crate::film::schema::{
    FilmPlan, GradeKind, LayoutKind, MotionKind, OverlayKind, PlanShot, SectionKind, SubjectKind,
    TextColor, TextStyle, TransitionKind, FILM_FPS, FILM_HEIGHT, FILM_WIDTH,
};
use image::{imageops::FilterType, RgbImage};
use rand::{rngs::StdRng, Rng, SeedableRng};
use rayon::prelude::*;
use std::path::{Path, PathBuf};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use tokio::io::AsyncWriteExt;

const W: usize = FILM_WIDTH as usize;
const H: usize = FILM_HEIGHT as usize;
const FRAME_BYTES: usize = W * H * 3;

#[derive(Debug, Clone)]
pub struct RenderOutput {
    pub duration_secs: f64,
    pub total_frames: u32,
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub loudness: AudioLoudnessStats,
}

/// Prepared per-photo asset: landscape photos keep up to 2560px long edge (so 4:3 fills
/// 1080×1920 at native 1:1 height without upscaling blur), while portrait photos cap at 1920px
/// long edge (already >= 1080×1920). When constructed via `from_work_path` / `from_work_webp`,
/// full-res pixels are NOT held eagerly for all 20 photos — `RenderContext` decodes them on
/// demand with per-photo single-flight locking into a bounded 5-slot LRU cache (~73 MB max).
#[derive(Clone)]
pub struct LoadedPhoto {
    pub rgb: Option<Arc<RgbImage>>,
    pub work_path: Option<PathBuf>,
    pub work_webp: Option<Arc<Vec<u8>>>,
    pub work_w: u32,
    pub work_h: u32,
    pub preview_rgb: Option<Arc<RgbImage>>,
    pub orig_w: u32,
    pub orig_h: u32,
    pub boxes: crate::film::schema::PhotoBoxes,
    /// Compact blurred backdrop at `W/8 × H/8` (~97 KB vs 6.2 MB full-res).
    pub frame_bg_small: Option<RgbImage>,
}

impl LoadedPhoto {
    /// Target long-edge cap for in-RAM rendering (`2560` for landscape, `1920` for portrait).
    pub fn max_working_edge(w: u32, h: u32) -> u32 {
        if w > h {
            2560
        } else {
            1920
        }
    }

    pub fn from_rgb(
        rgb: RgbImage,
        boxes: crate::film::schema::PhotoBoxes,
        need_frame_bg: bool,
    ) -> Self {
        let (orig_w, orig_h) = rgb.dimensions();
        let max_edge = Self::max_working_edge(orig_w, orig_h);
        let working = if orig_w.max(orig_h) > max_edge {
            let scale = max_edge as f32 / orig_w.max(orig_h) as f32;
            let nw = ((orig_w as f32 * scale).round() as u32).max(16);
            let nh = ((orig_h as f32 * scale).round() as u32).max(16);
            image::imageops::resize(&rgb, nw, nh, FilterType::Triangle)
        } else {
            rgb
        };
        let (work_w, work_h) = working.dimensions();
        let frame_bg_small = if need_frame_bg {
            Some(build_blurred_backdrop_small(&working))
        } else {
            None
        };
        Self {
            rgb: Some(Arc::new(working)),
            work_path: None,
            work_webp: None,
            work_w,
            work_h,
            preview_rgb: None,
            orig_w,
            orig_h,
            boxes,
            frame_bg_small,
        }
    }

    /// Creates a memory-efficient lazy-decoded `LoadedPhoto` backed by a pinned on-disk
    /// EXIF-oriented WebP working image plus a tiny `<= 480px` preview for setup analysis.
    #[allow(clippy::too_many_arguments)]
    pub fn from_work_path(
        work_path: PathBuf,
        raw_work_w: u32,
        raw_work_h: u32,
        orig_w: u32,
        orig_h: u32,
        preview_rgb: Arc<RgbImage>,
        boxes: crate::film::schema::PhotoBoxes,
        need_frame_bg: bool,
    ) -> Self {
        let max_edge = Self::max_working_edge(raw_work_w, raw_work_h);
        let (work_w, work_h) = if raw_work_w.max(raw_work_h) > max_edge {
            let scale = max_edge as f32 / raw_work_w.max(raw_work_h) as f32;
            (
                ((raw_work_w as f32 * scale).round() as u32).max(16),
                ((raw_work_h as f32 * scale).round() as u32).max(16),
            )
        } else {
            (raw_work_w.max(16), raw_work_h.max(16))
        };
        let frame_bg_small = if need_frame_bg {
            Some(build_blurred_backdrop_small(&preview_rgb))
        } else {
            None
        };
        Self {
            rgb: None,
            work_path: Some(work_path),
            work_webp: None,
            work_w,
            work_h,
            preview_rgb: Some(preview_rgb),
            orig_w,
            orig_h,
            boxes,
            frame_bg_small,
        }
    }

    /// Creates a memory-efficient lazy-decoded `LoadedPhoto` backed by an in-memory EXIF-oriented
    /// WebP working image plus a tiny `<= 480px` preview for caption/clutter/backdrop analysis.
    #[allow(clippy::too_many_arguments)]
    pub fn from_work_webp(
        work_webp: Arc<Vec<u8>>,
        raw_work_w: u32,
        raw_work_h: u32,
        orig_w: u32,
        orig_h: u32,
        preview_rgb: Arc<RgbImage>,
        boxes: crate::film::schema::PhotoBoxes,
        need_frame_bg: bool,
    ) -> Self {
        let max_edge = Self::max_working_edge(raw_work_w, raw_work_h);
        let (work_w, work_h) = if raw_work_w.max(raw_work_h) > max_edge {
            let scale = max_edge as f32 / raw_work_w.max(raw_work_h) as f32;
            (
                ((raw_work_w as f32 * scale).round() as u32).max(16),
                ((raw_work_h as f32 * scale).round() as u32).max(16),
            )
        } else {
            (raw_work_w.max(16), raw_work_h.max(16))
        };
        let frame_bg_small = if need_frame_bg {
            Some(build_blurred_backdrop_small(&preview_rgb))
        } else {
            None
        };
        Self {
            rgb: None,
            work_path: None,
            work_webp: Some(work_webp),
            work_w,
            work_h,
            preview_rgb: Some(preview_rgb),
            orig_w,
            orig_h,
            boxes,
            frame_bg_small,
        }
    }

    pub fn work_dims(&self) -> (u32, u32) {
        (self.work_w, self.work_h)
    }

    pub fn preview_or_rgb(&self) -> &RgbImage {
        self.preview_rgb
            .as_deref()
            .or(self.rgb.as_deref())
            .expect("LoadedPhoto has neither preview_rgb nor rgb")
    }

    pub fn ensure_frame_bg(&mut self) {
        if self.frame_bg_small.is_none() {
            self.frame_bg_small = Some(build_blurred_backdrop_small(self.preview_or_rgb()));
        }
    }

    fn decode_full_rgb(&self) -> Arc<RgbImage> {
        if let Some(ref r) = self.rgb {
            return Arc::clone(r);
        }
        let disk_bytes = self.work_path.as_ref().and_then(|p| std::fs::read(p).ok());
        let bytes_opt = disk_bytes
            .as_deref()
            .or_else(|| self.work_webp.as_deref().map(Vec::as_slice));
        if let Some(bytes) = bytes_opt {
            if let Ok(dyn_img) = image::load_from_memory(bytes) {
                let rgb = dyn_img.into_rgb8();
                let (dw, dh) = rgb.dimensions();
                if dw != self.work_w || dh != self.work_h {
                    let resized = image::imageops::resize(
                        &rgb,
                        self.work_w,
                        self.work_h,
                        FilterType::Triangle,
                    );
                    return Arc::new(resized);
                }
                return Arc::new(rgb);
            }
        }
        if let Some(ref preview) = self.preview_rgb {
            return Arc::clone(preview);
        }
        tracing::warn!(
            work_path = ?self.work_path,
            "working image unavailable during render decode; falling back to backdrop/blank frame"
        );
        if let Some(ref bg) = self.frame_bg_small {
            return Arc::new(image::imageops::resize(
                bg,
                self.work_w.max(16),
                self.work_h.max(16),
                FilterType::Triangle,
            ));
        }
        Arc::new(RgbImage::from_pixel(
            self.work_w.max(16),
            self.work_h.max(16),
            image::Rgb([16, 16, 18]),
        ))
    }
}

#[inline]
fn trim_render_heaps() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    unsafe {
        extern "C" {
            fn malloc_trim(pad: usize) -> std::os::raw::c_int;
        }
        let _ = malloc_trim(0);
    }
}

/// 5-slot LRU covers Stack3 (3 photos) + cross-shot whip transition (up to 2 adjacent photos)
/// without evicting active photos mid-transition.
const DECODED_LRU_CAPACITY: usize = 5;

/// Precomputed static lookup tables & overlay masks for a render session.
pub struct RenderContext {
    pub plan: FilmPlan,
    pub photos: Vec<LoadedPhoto>,
    decoded_cache: std::sync::Mutex<Vec<(usize, Arc<RgbImage>)>>,
    /// Serializes on-demand 2560px working-image decodes across Rayon workers:
    /// guarantees single-flight deduplication for the same photo AND prevents Stack3/transition
    /// frames from spiking peak RSS by decoding 3-4 different 2560px WebPs simultaneously.
    decode_lock: std::sync::Mutex<()>,
    pub captions: Vec<PreparedCaption>,
    pub fonts: Arc<FontBank>,
    pub lut: [[f32; 3]; 256],
    pub vignette: Vec<f32>,
    pub light_leak_mask: Vec<f32>,
    pub grain_tiles: [Vec<i8>; 4],
    pub has_vignette: bool,
    pub has_grain: bool,
    pub has_light_leak: bool,
    pub has_date_stamp: bool,
    pub has_letterbox: bool,
    pub date_stamp_pixmap: Option<tiny_skia::Pixmap>,
    pub beat_dur: f64,
}

impl RenderContext {
    pub fn new(plan: FilmPlan, photos: Vec<LoadedPhoto>) -> Self {
        Self::new_cancellable(plan, photos, None).expect("uncancellable RenderContext::new")
    }

    pub fn new_cancellable(
        plan: FilmPlan,
        mut photos: Vec<LoadedPhoto>,
        cancel_flag: Option<&AtomicBool>,
    ) -> Option<Self> {
        let fonts = global_fonts();
        let beat_dur = 60.0 / plan.music_bpm.max(40.0);

        // Collect motion-swept rich boxes across EVERY shot overlapping each caption window
        // (separating strict faces/text from coverable landscape/architecture and Stack3 signage!).
        let mut captions = {
            let plan_ref = &plan;
            let photos_ref = &photos;
            prepare_captions_rich(&fonts, &plan.captions, cancel_flag, &|a, b| {
                shots_window_boxes_in_window(plan_ref, photos_ref, beat_dur, a, b)
            })?
        };
        if cancel_flag.is_some_and(|f| f.load(Ordering::Relaxed)) {
            return None;
        }

        // Evaluate underlying background luminance behind each caption to strengthen strokes/shadows
        // on bright scenes (beach, sky, snow, white margins).
        for cap in &mut captions {
            if matches!(
                cap.style,
                TextStyle::Serif | TextStyle::Hand | TextStyle::Brush
            ) {
                let avg_luma = estimate_caption_bg_luma(
                    &plan,
                    &photos,
                    cap.start_secs,
                    cap.end_secs,
                    cap.placement.text_rect,
                );
                if avg_luma > 0.56 {
                    cap.high_contrast = true;
                }
            }
        }

        let lut = build_grade_lut(plan.template.grade);
        let has_vignette = plan.template.overlay.contains(&OverlayKind::Vignette);
        let has_grain = plan.template.overlay.contains(&OverlayKind::Grain);
        let has_light_leak = plan.template.overlay.contains(&OverlayKind::LightLeak);
        let has_date_stamp = plan.template.overlay.contains(&OverlayKind::DateStamp);
        let has_letterbox = plan.template.overlay.contains(&OverlayKind::Letterbox);

        let vignette = if has_vignette {
            build_vignette_map()
        } else {
            Vec::new()
        };
        let light_leak_mask = if has_light_leak {
            build_light_leak_map()
        } else {
            Vec::new()
        };
        let grain_tiles = if has_grain {
            build_grain_tiles()
        } else {
            [Vec::new(), Vec::new(), Vec::new(), Vec::new()]
        };
        let date_stamp_pixmap = if has_date_stamp {
            Some(build_date_stamp_pixmap(&fonts, &plan.date_label))
        } else {
            None
        };

        // Pre-populate compact 97 KB blurred backdrops for any shot that can render a backdrop,
        // then drop `preview_rgb` (~0.5 MB each) on lazy-backed photos since caption setup is done.
        for s in &plan.shots {
            if s.framed
                || matches!(
                    s.layout,
                    LayoutKind::Frame | LayoutKind::Stack3 | LayoutKind::Duo
                )
            {
                for &pi in &s.photo_indices {
                    if let Some(lp) = photos.get_mut(pi) {
                        lp.ensure_frame_bg();
                    }
                }
            }
        }
        for lp in &mut photos {
            if lp.work_path.is_some() || lp.work_webp.is_some() {
                lp.preview_rgb = None;
            }
        }
        Some(Self {
            plan,
            photos,
            decoded_cache: std::sync::Mutex::new(Vec::with_capacity(DECODED_LRU_CAPACITY)),
            decode_lock: std::sync::Mutex::new(()),
            captions,
            fonts,
            lut,
            vignette,
            light_leak_mask,
            grain_tiles,
            has_vignette,
            has_grain,
            has_light_leak,
            has_date_stamp,
            has_letterbox,
            date_stamp_pixmap,
            beat_dur,
        })
    }

    /// Synthesizes a single `1080×1920` RGB24 frame for 0-based frame index `frame_idx`.
    pub fn render_frame(&self, frame_idx: u32) -> Vec<u8> {
        let t = frame_idx as f64 / FILM_FPS as f64;
        let samples = self.motion_blur_samples(t);

        let mut frame = if samples <= 1 {
            self.compose_layer(t)
        } else {
            let mut acc = vec![0u16; FRAME_BYTES];
            for j in 0..samples {
                let offset = ((j as f64 / samples as f64) - 0.5) / FILM_FPS as f64 * 0.9;
                let ts = (t + offset).max(0.0);
                let sub = self.compose_layer(ts);
                for (a, &b) in acc.iter_mut().zip(sub.iter()) {
                    *a += b as u16;
                }
            }
            let denom = samples as u16;
            acc.into_iter()
                .map(|v| (v / denom).min(255) as u8)
                .collect()
        };

        // Post-processing: LUT, vignette, glitch/flash/rewind fx, light leak, ending darken, grain, fades.
        self.apply_post_fx(&mut frame, frame_idx, t);

        // Date stamp overlay (for retro film templates).
        if let Some(ref stamp) = self.date_stamp_pixmap {
            crate::film::fancy::stamp_pixmap_on_rgb(
                &mut frame,
                FILM_WIDTH,
                FILM_HEIGHT,
                stamp,
                FILM_WIDTH as f32 - 170.0,
                FILM_HEIGHT as f32 - 96.0,
                1.0,
                0.0,
                0.86,
            );
        }

        // Fancy captions & decorations.
        for cap in &self.captions {
            if t >= cap.start_secs && t < cap.end_secs {
                render_prepared_caption(&self.fonts, &mut frame, cap, t);
            }
        }

        frame
    }

    fn shot_index_at(&self, t: f64) -> usize {
        let shots = &self.plan.shots;
        let mut idx = 0usize;
        for (i, s) in shots.iter().enumerate() {
            if s.start_secs <= t + 1e-6 {
                idx = i;
            } else {
                break;
            }
        }
        idx
    }

    fn motion_blur_samples(&self, t: f64) -> usize {
        for s in &self.plan.shots {
            let dt = t - s.start_secs;
            if s.transition.is_whip() && dt.abs() < 0.13 {
                return 3;
            }
            if matches!(s.transition, TransitionKind::Zoom | TransitionKind::Spin)
                && dt > -0.17
                && dt < 0.16
            {
                return 3;
            }
        }
        1
    }

    fn compose_layer(&self, t: f64) -> Vec<u8> {
        let k = self.shot_index_at(t);
        let cur = &self.plan.shots[k];
        let whip_w = 0.12f64;

        // Check if inside a whip transition window spanning `±whip_w` around shot boundary `c`.
        let whip_j = if k + 1 < self.plan.shots.len()
            && self.plan.shots[k + 1].transition.is_whip()
            && self.plan.shots[k + 1].start_secs - t < whip_w
        {
            Some(k + 1)
        } else if cur.transition.is_whip() && k > 0 && t - cur.start_secs < whip_w {
            Some(k)
        } else {
            None
        };

        if let Some(j) = whip_j {
            let c = self.plan.shots[j].start_secs;
            let q = ease_in_out_cubic(((t - c + whip_w) / (2.0 * whip_w)) as f32);
            let (vx, vy): (f32, f32) = match self.plan.shots[j].transition {
                TransitionKind::WhipL => (-1.0, 0.0),
                TransitionKind::WhipR => (1.0, 0.0),
                TransitionKind::WhipU => (0.0, -1.0),
                _ => (-1.0, 0.0),
            };
            let a_buf = self.render_shot(j - 1, t.min(c - 1e-3));
            let b_buf = self.render_shot(j, t.max(c));
            let mut out = vec![0u8; FRAME_BYTES];
            blit_offset(
                &mut out,
                &a_buf,
                (vx * W as f32 * q).round() as i32,
                (vy * H as f32 * q).round() as i32,
            );
            blit_offset(
                &mut out,
                &b_buf,
                (-vx * W as f32 * (1.0 - q)).round() as i32,
                (-vy * H as f32 * (1.0 - q)).round() as i32,
            );
            return out;
        }

        let mut f = self.render_shot(k, t);

        // Smooth cross-fade transition (`0.40s`).
        if cur.transition == TransitionKind::Fade && k > 0 {
            let dt = t - cur.start_secs;
            if (0.0..0.40).contains(&dt) {
                let prev = self.render_shot(k - 1, (cur.start_secs - 1e-3).max(0.0));
                let alpha = ease_in_out_cubic((dt / 0.40) as f32);
                let inv = 1.0 - alpha;
                for (dst, &src) in f.iter_mut().zip(prev.iter()) {
                    *dst = (src as f32 * inv + *dst as f32 * alpha) as u8;
                }
            }
        }
        f
    }

    fn render_shot(&self, k: usize, t: f64) -> Vec<u8> {
        let s = &self.plan.shots[k];
        let dur = (s.end_secs - s.start_secs).max(1e-3);
        let u = ((t - s.start_secs) / dur).clamp(0.0, 1.0) as f32;

        match s.layout {
            LayoutKind::Stack3 => self.render_stack3(s, (t - s.start_secs).max(0.0)),
            LayoutKind::Duo => self.render_duo(s, u),
            LayoutKind::Frame => {
                let pi = s.photo_indices.first().copied().unwrap_or(0);
                let z = self.compute_zoom_rot(k, s, t, u).0;
                self.render_framed_photo(pi, u, z)
            }
            LayoutKind::Single => {
                let pi = s.photo_indices.first().copied().unwrap_or(0);
                let (z, px, py, rot) = self.compute_motion_transform(k, s, t, u);
                if s.framed {
                    self.render_framed_photo(pi, u, z)
                } else {
                    let mut buf = vec![0u8; FRAME_BYTES];
                    let im = self.resolve_photo_rgb(pi);
                    draw_cover_affine(&mut buf, W, H, &im, &self.photos[pi].boxes, z, px, py, rot);
                    buf
                }
            }
        }
    }

    /// Returns the exact mapped `(subject_rects, text_rects, empty_rects)` for the active shot
    /// at timestamp `t` seconds, using the same motion/layout transforms as `render_shot`.
    pub fn shot_mapped_boxes_at_time(
        &self,
        t: f64,
    ) -> (Vec<PixelRect>, Vec<PixelRect>, Vec<PixelRect>) {
        let k = self.shot_index_at(t);
        mapped_boxes_for_shot_at(&self.plan, &self.photos, self.beat_dur, k, t)
    }

    fn compute_zoom_rot(&self, k: usize, s: &PlanShot, t: f64, u: f32) -> (f32, f32) {
        shot_zoom_rot(&self.plan, self.beat_dur, k, s, t, u)
    }

    fn compute_motion_transform(
        &self,
        k: usize,
        s: &PlanShot,
        t: f64,
        u: f32,
    ) -> (f32, f32, f32, f32) {
        shot_motion_transform(&self.plan, self.beat_dur, k, s, t, u)
    }

    fn resolve_photo_rgb(&self, photo_idx: usize) -> Arc<RgbImage> {
        let photo = &self.photos[photo_idx];
        if let Some(ref r) = photo.rgb {
            return Arc::clone(r);
        }
        {
            let mut cache = self.decoded_cache.lock().unwrap();
            if let Some(pos) = cache.iter().position(|(idx, _)| *idx == photo_idx) {
                let entry = cache.remove(pos);
                let res = Arc::clone(&entry.1);
                cache.push(entry);
                return res;
            }
        }
        // Single-flight + serialized WebP decode: avoids duplicate decodes of the same photo AND
        // prevents Stack3 shots from decoding 3-4 different 2560px WebPs concurrently (+150 MB spike).
        let _decode_guard = self.decode_lock.lock().unwrap();
        {
            let mut cache = self.decoded_cache.lock().unwrap();
            if let Some(pos) = cache.iter().position(|(idx, _)| *idx == photo_idx) {
                let entry = cache.remove(pos);
                let res = Arc::clone(&entry.1);
                cache.push(entry);
                return res;
            }
        }
        let decoded = photo.decode_full_rgb();
        let mut cache = self.decoded_cache.lock().unwrap();
        if let Some(pos) = cache.iter().position(|(idx, _)| *idx == photo_idx) {
            let entry = cache.remove(pos);
            let res = Arc::clone(&entry.1);
            cache.push(entry);
            return res;
        }
        if cache.len() >= DECODED_LRU_CAPACITY {
            cache.remove(0);
        }
        cache.push((photo_idx, Arc::clone(&decoded)));
        drop(cache);
        trim_render_heaps();
        decoded
    }

    pub fn clear_decoded_cache(&self) {
        self.decoded_cache.lock().unwrap().clear();
    }

    fn render_framed_photo(&self, photo_idx: usize, u: f32, _z: f32) -> Vec<u8> {
        let photo = &self.photos[photo_idx];
        let im = self.resolve_photo_rgb(photo_idx);
        let bg_small = photo
            .frame_bg_small
            .as_ref()
            .cloned()
            .unwrap_or_else(|| build_blurred_backdrop_small(&im));
        let mut out =
            image::imageops::resize(&bg_small, W as u32, H as u32, FilterType::Triangle).into_raw();

        let (iw, ih) = im.dimensions();
        let w_ratio = if ih > iw { 0.80 } else { 0.94 };
        let card_iw = (W as f32 * w_ratio).round() as usize;
        let card_ih =
            ((card_iw as f32 * ih as f32 / iw.max(1) as f32).round() as usize).min(H - 180);
        let border = 26usize;
        let card_w = card_iw + 2 * border;
        let card_h = card_ih + 2 * border;

        let e = ease_out_4(u / 0.50);
        let rot_deg = -7.0 + 4.5 * e + 1.2 * u;
        let scale = 0.90 + 0.05 * u + 0.10 * (1.0 - e);

        // Draw rotated cream-bordered card directly into `out` via inverse affine sampling.
        let cx = W as f32 * 0.5;
        let cy = H as f32 * 0.5;
        let rad = rot_deg.to_radians();
        let cos = rad.cos();
        let sin = rad.sin();
        let inv_s = 1.0 / scale;

        let hw = card_w as f32 * 0.5 * scale;
        let hh = card_h as f32 * 0.5 * scale;
        let ext_x = (hw * cos.abs() + hh * sin.abs()).ceil() as i32 + 2;
        let ext_y = (hw * sin.abs() + hh * cos.abs()).ceil() as i32 + 2;

        let x0 = (cx as i32 - ext_x).max(0) as usize;
        let x1 = (cx as i32 + ext_x).min(W as i32 - 1) as usize;
        let y0 = (cy as i32 - ext_y).max(0) as usize;
        let y1 = (cy as i32 + ext_y).min(H as i32 - 1) as usize;

        let raw = im.as_raw();
        let sw = iw as usize;
        let sh = ih as usize;
        let sx_scale = iw as f32 / card_iw.max(1) as f32;
        let sy_scale = ih as f32 / card_ih.max(1) as f32;

        for y in y0..=y1 {
            let dy = y as f32 + 0.5 - cy;
            let row = y * W * 3;
            for x in x0..=x1 {
                let dx = x as f32 + 0.5 - cx;
                let lx = (dx * cos + dy * sin) * inv_s + card_w as f32 * 0.5;
                let ly = (-dx * sin + dy * cos) * inv_s + card_h as f32 * 0.5;
                if lx < 0.0 || ly < 0.0 || lx >= card_w as f32 || ly >= card_h as f32 {
                    // Soft shadow just outside bottom-right of card.
                    let shx = lx - 10.0;
                    let shy = ly - 14.0;
                    if shx >= 0.0 && shy >= 0.0 && shx < card_w as f32 && shy < card_h as f32 {
                        let dst = row + x * 3;
                        out[dst] = (out[dst] as f32 * 0.68) as u8;
                        out[dst + 1] = (out[dst + 1] as f32 * 0.68) as u8;
                        out[dst + 2] = (out[dst + 2] as f32 * 0.68) as u8;
                    }
                    continue;
                }
                let dst = row + x * 3;
                let ix = lx - border as f32;
                let iy = ly - border as f32;
                if ix < 0.0 || iy < 0.0 || ix >= card_iw as f32 || iy >= card_ih as f32 {
                    // Warm cream paper border (#FAF7F0).
                    out[dst] = 250;
                    out[dst + 1] = 247;
                    out[dst + 2] = 240;
                } else {
                    let (r, g, b) = sample_rgb_bilinear(raw, sw, sh, ix * sx_scale, iy * sy_scale);
                    out[dst] = r;
                    out[dst + 1] = g;
                    out[dst + 2] = b;
                }
            }
        }
        out
    }

    fn render_stack3(&self, s: &PlanShot, elapsed: f64) -> Vec<u8> {
        let mut out = vec![0u8; FRAME_BYTES];
        // Deep charcoal fallback background (8, 9, 14).
        for px in out.as_chunks_mut::<3>().0 {
            px[0] = 8;
            px[1] = 9;
            px[2] = 14;
        }
        let gap = 8usize;
        let ph = (H - 2 * gap) / 3;
        let dur = (s.end_secs - s.start_secs).max(0.5);
        // Slow templates (e.g. daily_film @75BPM) use a crisp 0.28s stagger instead of waiting
        // >1.6s with 2/3 black screen, and unrevealed slots are softly padded with blurred photo
        // backdrops before sliding into place.
        let stagger = if self.plan.music_bpm < 95.0 {
            0.28
        } else {
            self.beat_dur.min(0.45)
        };

        // Pre-fill each slot with a darkened blurred backdrop so slots are never stark black voids.
        for (n, &pi) in s.photo_indices.iter().take(3).enumerate() {
            let photo = &self.photos[pi];
            let bg_small = photo.frame_bg_small.as_ref().cloned().unwrap_or_else(|| {
                let im = self.resolve_photo_rgb(pi);
                build_blurred_backdrop_small(&im)
            });
            let bg =
                image::imageops::resize(&bg_small, W as u32, (ph + 2) as u32, FilterType::Triangle);
            let oy = (n * (ph + gap)) as i32;
            blit_rect(&mut out, W, H, bg.as_raw(), W, ph + 2, 0, oy);
        }

        for (n, &pi) in s.photo_indices.iter().take(3).enumerate() {
            let s0 = n as f64 * stagger;
            if elapsed < s0 {
                continue;
            }
            let e = ease_out_4(((elapsed - s0) / 0.28) as f32);
            let z = 1.03 + 0.05 * (elapsed / dur) as f32;
            let photo = &self.photos[pi];
            let (sw, sh) = photo.work_dims();
            let im = self.resolve_photo_rgb(pi);
            let mut strip = vec![0u8; W * (ph + 2) * 3];
            let strict_subj = crop_subject_box(&photo.boxes);
            if protected_fits_cover(
                sw,
                sh,
                W as u32,
                (ph + 2) as u32,
                1.0,
                strict_subj,
                photo.boxes.text,
            ) {
                draw_cover_affine(&mut strip, W, ph + 2, &im, &photo.boxes, z, 0.0, 0.0, 0.0);
            } else {
                draw_contain_in_cell(&mut strip, W, ph + 2, &im, photo, 10);
            }
            let ox = ((1.0 - e) * if n % 2 == 1 { W as f32 } else { -(W as f32) }).round() as i32;
            let oy = (n * (ph + gap)) as i32;
            blit_rect(&mut out, W, H, &strip, W, ph + 2, ox, oy);
        }
        out
    }

    fn render_duo(&self, s: &PlanShot, u: f32) -> Vec<u8> {
        let mut out = vec![0u8; FRAME_BYTES];
        for px in out.as_chunks_mut::<3>().0 {
            px[0] = 12;
            px[1] = 12;
            px[2] = 15;
        }
        let gap = 10usize;
        let ph = (H - gap) / 2;
        for (n, &pi) in s.photo_indices.iter().take(2).enumerate() {
            let (z, px, py) = duo_cell_transform(s.motion, n, u);
            let photo = &self.photos[pi];
            let (sw, sh) = photo.work_dims();
            let im = self.resolve_photo_rgb(pi);
            let mut half = vec![0u8; W * ph * 3];
            let strict_subj = crop_subject_box(&photo.boxes);
            if protected_fits_cover(
                sw,
                sh,
                W as u32,
                ph as u32,
                1.0,
                strict_subj,
                photo.boxes.text,
            ) {
                draw_cover_affine(&mut half, W, ph, &im, &photo.boxes, z, px, py, 0.0);
            } else {
                draw_contain_in_cell(&mut half, W, ph, &im, photo, 12);
            }
            let oy = (n * (ph + gap)) as i32;
            blit_rect(&mut out, W, H, &half, W, ph, 0, oy);
        }
        out
    }

    fn apply_post_fx(&self, frame: &mut [u8], frame_idx: u32, t: f64) {
        let dur = self.plan.duration_secs;
        let grain_tile = if self.has_grain {
            Some(&self.grain_tiles[(frame_idx as usize) % 4])
        } else {
            None
        };

        // Determine transient transition effects active at `t`.
        let mut flash_strength = 0.0f32;
        let mut glitch_shift: i32 = 0;
        let mut rewind_strength = 0.0f32;
        for s in &self.plan.shots {
            let v = t - s.start_secs;
            if v >= 0.0 {
                if s.transition == TransitionKind::Flash && v < 0.35 {
                    let f = 0.85 * (1.0 - (v / 0.35) as f32).powf(2.2);
                    flash_strength = flash_strength.max(f);
                }
                if s.transition == TransitionKind::Glitch && v < 0.20 {
                    glitch_shift = (26.0 * (1.0 - (v / 0.20) as f32)) as i32;
                }
                if s.rewind && v < 0.25 {
                    rewind_strength = rewind_strength.max((1.0 - (v / 0.25) as f32).powi(2));
                }
            }
        }

        // Light leak pulses around intro, hero/climax, and ending (matching `ref/render3.py`).
        let lk = if self.has_light_leak {
            let hero_t = self
                .plan
                .shots
                .iter()
                .find(|s| s.section == SectionKind::Hero)
                .map(|s| s.start_secs + 0.5)
                .unwrap_or(dur * 0.42);
            let end_t = self
                .plan
                .shots
                .last()
                .map(|s| s.start_secs + 0.4)
                .unwrap_or(dur - 2.6);
            0.42 * (1.0 - ((t - 1.2).abs() / 1.2) as f32).max(0.0)
                + 0.30 * (1.0 - ((t - hero_t).abs() / 0.9) as f32).max(0.0)
                + 0.22 * (1.0 - ((t - end_t).abs() / 0.8) as f32).max(0.0)
        } else {
            0.0
        };

        // Ending darken for readable finale typography.
        let end_start = self
            .plan
            .shots
            .last()
            .map(|s| s.start_secs)
            .unwrap_or(dur - 3.0);
        let end_dim = if t >= end_start {
            1.0 - 0.36 * (((t - end_start) / 0.70) as f32).min(1.0)
        } else {
            1.0
        };

        // Global intro fade-in (0.45s) and outro fade-out (0.65s).
        let mut master_fade = 1.0f32;
        if t < 0.45 {
            master_fade *= ease_in_out_cubic((t / 0.45) as f32);
        }
        if t > dur - 0.70 {
            master_fade *= 1.0 - ease_in_out_cubic(((t - (dur - 0.70)) / 0.65) as f32);
        }

        // Apply Glitch RGB channel shift + horizontal slice offsets before pixel pass.
        if glitch_shift > 0 {
            apply_glitch(frame, frame_idx, glitch_shift);
        }

        let letterbox_h = if self.has_letterbox { 56usize } else { 0usize };

        // Single cache-friendly linear pixel pass for LUT + vignette + rewind + flash + light leak + grain + fade.
        let vig = &self.vignette;
        let lk_mask = &self.light_leak_mask;
        let lut = &self.lut;

        for y in 0..H {
            let in_bar = letterbox_h > 0 && (y < letterbox_h || y >= H - letterbox_h);
            let row_px = y * W;
            let row_off = row_px * 3;
            if in_bar {
                for b in &mut frame[row_off..row_off + W * 3] {
                    *b = (*b as f32 * 0.25) as u8;
                }
                continue;
            }
            for x in 0..W {
                let pi = row_px + x;
                let off = pi * 3;
                let mut r = lut[frame[off] as usize][0];
                let mut g = lut[frame[off + 1] as usize][1];
                let mut b = lut[frame[off + 2] as usize][2];

                if !vig.is_empty() {
                    let v = vig[pi];
                    r *= v;
                    g *= v;
                    b *= v;
                }

                if rewind_strength > 0.0 {
                    let mean = (r + g + b) / 3.0;
                    r = r * 0.55 + mean * 1.05 * 0.45 + 255.0 * 0.18 * rewind_strength;
                    g = g * 0.55 + mean * 0.98 * 0.45 + 255.0 * 0.18 * rewind_strength;
                    b = b * 0.55 + mean * 0.84 * 0.45 + 255.0 * 0.18 * rewind_strength;
                }

                if flash_strength > 0.0 {
                    r += (255.0 - r) * flash_strength;
                    g += (255.0 - g) * flash_strength;
                    b += (255.0 - b) * flash_strength;
                }

                if lk > 0.001 && !lk_mask.is_empty() {
                    let m = lk_mask[pi] * lk;
                    r = 255.0 - (255.0 - r) * (1.0 - m);
                    g = 255.0 - (255.0 - g) * (1.0 - m * 0.50);
                    b = 255.0 - (255.0 - b) * (1.0 - m * 0.19);
                }

                r *= end_dim;
                g *= end_dim;
                b *= end_dim;

                if let Some(gt) = grain_tile {
                    let gn = gt[pi] as f32 * 0.30;
                    r += gn;
                    g += gn;
                    b += gn;
                }

                r *= master_fade;
                g *= master_fade;
                b *= master_fade;

                frame[off] = r.clamp(0.0, 255.0) as u8;
                frame[off + 1] = g.clamp(0.0, 255.0) as u8;
                frame[off + 2] = b.clamp(0.0, 255.0) as u8;
            }
        }
    }
}

/// Renders the entire `FilmPlan` using a dedicated low-priority `rayon` thread pool capped to
/// `render_threads` and pipes raw frames into `ffmpeg` to produce the final H.264 + AAC + faststart MP4.
#[allow(clippy::too_many_arguments)]
pub async fn render_plan_to_mp4(
    ctx: Arc<RenderContext>,
    ffmpeg_bin: &str,
    music_audio_path: &Path,
    temp_dir: &Path,
    output_mp4: &Path,
    render_threads: usize,
    cancel_flag: Arc<AtomicBool>,
    on_progress: impl Fn(f32) + Send + Sync + 'static,
) -> Result<RenderOutput, String> {
    if cancel_flag.load(Ordering::Relaxed) {
        return Err("任务已取消".into());
    }

    let threads = render_threads.clamp(1, 8);
    let total_frames = ctx.plan.total_frames;
    let duration_secs = ctx.plan.duration_secs;

    // 1. Prepare loudness-normalized AAC track starting at `music_beat0_secs` (two-pass EBU R128).
    let norm_m4a = temp_dir.join("audio_norm.m4a");
    let pre_loudness = prepare_normalized_audio(
        ffmpeg_bin,
        music_audio_path,
        &norm_m4a,
        ctx.plan.music_beat0_secs,
        duration_secs,
        threads,
    )
    .await?;

    if cancel_flag.load(Ordering::Relaxed) {
        return Err("任务已取消".into());
    }
    on_progress(0.08);

    // 2. Spawn ffmpeg video encoder receiving RGB24 frames via stdin (explicit duration, no `-shortest`).
    // Embed a pure-ASCII provenance comment whenever AI content was used.
    let provenance_comment = ctx.plan.ai_meta.as_ref().and_then(|v| {
        let mut comps: Vec<&'static str> = Vec::new();
        if v.get("director").and_then(|x| x.as_str()) == Some("ai") {
            comps.push("director");
        }
        if v.get("vision").and_then(|x| x.as_str()) == Some("ai") {
            comps.push("vision");
        }
        if matches!(
            v.get("copy").and_then(|x| x.as_str()),
            Some("ai" | "partial_fallback")
        ) {
            comps.push("copy");
        }
        if v.get("template").and_then(|x| x.as_str()) == Some("ai") {
            comps.push("template");
        }
        let music_ai = v
            .get("music")
            .and_then(|m| m.get("is_ai_generated"))
            .and_then(|x| x.as_bool())
            .unwrap_or(false);
        if music_ai {
            comps.push("music");
        }
        let used = v.get("used_ai").and_then(|x| x.as_bool()).unwrap_or(false);
        if used || !comps.is_empty() {
            Some(format!(
                "AI-assisted film (DriveHub); components={}",
                if comps.is_empty() {
                    "ai".to_string()
                } else {
                    comps.join(",")
                }
            ))
        } else {
            None
        }
    });
    let tmp_mp4 = temp_dir.join("output_tmp.mp4");
    let mut child = spawn_video_mux_encoder_with_comment(
        ffmpeg_bin,
        FILM_WIDTH,
        FILM_HEIGHT,
        FILM_FPS,
        duration_secs,
        &norm_m4a,
        &tmp_mp4,
        threads,
        provenance_comment.as_deref(),
    )?;
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| "无法打开 ffmpeg 输入管道".to_string())?;

    // 3. Dedicated low-priority rayon pool (bounded batch size keeps RAM strictly bounded).
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(threads)
        .thread_name(|i| format!("film-render-{i}"))
        .start_handler(|_| {
            #[cfg(unix)]
            unsafe {
                libc::setpriority(libc::PRIO_PROCESS, 0, 10);
            }
        })
        .build()
        .map_err(|e| {
            tracing::warn!(error = %e, "rayon pool build failed");
            "渲染线程池初始化失败".to_string()
        })?;
    let pool = Arc::new(pool);

    let batch_size: u32 = (threads as u32).clamp(2, 4);
    let mut frame_idx = 0u32;

    while frame_idx < total_frames {
        if cancel_flag.load(Ordering::Relaxed) {
            drop(stdin);
            kill_child_group(&mut child).await;
            return Err("任务已取消".into());
        }

        let end_idx = (frame_idx + batch_size).min(total_frames);
        let ctx_clone = Arc::clone(&ctx);
        let pool_clone = Arc::clone(&pool);
        let frames: Vec<Vec<u8>> = tokio::task::spawn_blocking(move || {
            pool_clone.install(|| {
                (frame_idx..end_idx)
                    .into_par_iter()
                    .map(|n| ctx_clone.render_frame(n))
                    .collect()
            })
        })
        .await
        .map_err(|e| {
            tracing::warn!(error = %e, "frame synthesis worker panicked");
            "视频帧合成过程发生内部异常，请重试".to_string()
        })?;

        for f in frames {
            if cancel_flag.load(Ordering::Relaxed) {
                drop(stdin);
                kill_child_group(&mut child).await;
                return Err("任务已取消".into());
            }
            if let Err(e) = stdin.write_all(&f).await {
                tracing::warn!(error = %e, "ffmpeg stdin write failed");
                drop(stdin);
                let stderr_pipe = child.stderr.take();
                if tokio::time::timeout(std::time::Duration::from_secs(3), child.wait())
                    .await
                    .is_err()
                {
                    kill_child_group(&mut child).await;
                }
                let mut stderr_bytes = Vec::new();
                if let Some(mut se) = stderr_pipe {
                    let _ = tokio::time::timeout(
                        std::time::Duration::from_secs(1),
                        tokio::io::AsyncReadExt::read_to_end(&mut se, &mut stderr_bytes),
                    )
                    .await;
                }
                let stderr_msg = String::from_utf8_lossy(&stderr_bytes);
                if e.raw_os_error() == Some(libc::ENOSPC)
                    || is_disk_full_stderr(&stderr_msg)
                    || is_disk_nearly_full(temp_dir, 32 * 1024 * 1024)
                    || output_mp4
                        .parent()
                        .is_some_and(|p| is_disk_nearly_full(p, 32 * 1024 * 1024))
                {
                    return Err("DISK_FULL".into());
                }
                return Err("视频编码意外中断，请稍后重试".into());
            }
        }

        frame_idx = end_idx;
        let pct = 0.08 + 0.85 * (frame_idx as f32 / total_frames.max(1) as f32);
        on_progress(pct.min(0.93));
    }

    let _ = stdin.flush().await;
    drop(stdin);

    let out = child.wait_with_output().await.map_err(|e| {
        tracing::warn!(error = %e, "wait_with_output ffmpeg failed");
        "视频编码过程异常中断，请稍后重试".to_string()
    })?;
    if !out.status.success() {
        let err_tail = String::from_utf8_lossy(&out.stderr);
        tracing::warn!(stderr = %err_tail.chars().take(400).collect::<String>(), "ffmpeg video mux failed");
        if is_disk_full_stderr(&err_tail)
            || is_disk_nearly_full(temp_dir, 32 * 1024 * 1024)
            || output_mp4
                .parent()
                .is_some_and(|p| is_disk_nearly_full(p, 32 * 1024 * 1024))
        {
            return Err("DISK_FULL".into());
        }
        return Err("视频编码失败，请检查服务端 ffmpeg 环境".into());
    }

    if let Some(parent) = output_mp4.parent() {
        tokio::fs::create_dir_all(parent).await.map_err(|e| {
            tracing::warn!(error = %e, "create output dir failed");
            if e.raw_os_error() == Some(libc::ENOSPC) {
                "DISK_FULL".to_string()
            } else {
                "创建成片输出目录失败".to_string()
            }
        })?;
    }
    // Atomic move (fallback to copy+remove if across filesystems).
    if let Err(rename_err) = tokio::fs::rename(&tmp_mp4, output_mp4).await {
        if let Err(copy_err) = tokio::fs::copy(&tmp_mp4, output_mp4).await {
            tracing::warn!(rename_err = %rename_err, copy_err = %copy_err, "save final mp4 failed");
            let _ = tokio::fs::remove_file(output_mp4).await;
            if copy_err.raw_os_error() == Some(libc::ENOSPC)
                || output_mp4
                    .parent()
                    .is_some_and(|p| is_disk_nearly_full(p, 32 * 1024 * 1024))
            {
                return Err("DISK_FULL".into());
            }
            return Err("保存成片文件失败，请检查存储空间与目录权限".into());
        }
        let _ = tokio::fs::remove_file(&tmp_mp4).await;
    }

    // Measure actual post-mux MP4 loudness & true peak so API reports real final values.
    let final_loudness = measure_mp4_loudness(ffmpeg_bin, output_mp4)
        .await
        .unwrap_or(pre_loudness);

    on_progress(1.0);
    Ok(RenderOutput {
        duration_secs,
        total_frames,
        width: FILM_WIDTH,
        height: FILM_HEIGHT,
        fps: FILM_FPS as f64,
        loudness: final_loudness,
    })
}

// =========================================================================
// Low-level image compositing helpers
// =========================================================================

fn ease_out_4(u: f32) -> f32 {
    1.0 - (1.0 - u.clamp(0.0, 1.0)).powi(4)
}

fn ease_in_out_cubic(u: f32) -> f32 {
    let u = u.clamp(0.0, 1.0);
    if u < 0.5 {
        4.0 * u * u * u
    } else {
        1.0 - (-2.0 * u + 2.0).powi(3) * 0.5
    }
}

#[inline(always)]
fn sample_rgb_bilinear(raw: &[u8], w: usize, h: usize, sx: f32, sy: f32) -> (u8, u8, u8) {
    let x = sx.clamp(0.0, (w - 1) as f32);
    let y = sy.clamp(0.0, (h - 1) as f32);
    let x0 = x as usize;
    let y0 = y as usize;
    let x1 = (x0 + 1).min(w - 1);
    let y1 = (y0 + 1).min(h - 1);
    let fx = x - x0 as f32;
    let fy = y - y0 as f32;
    let ifx = 1.0 - fx;
    let ify = 1.0 - fy;

    let w00 = ifx * ify;
    let w10 = fx * ify;
    let w01 = ifx * fy;
    let w11 = fx * fy;

    let p00 = (y0 * w + x0) * 3;
    let p10 = (y0 * w + x1) * 3;
    let p01 = (y1 * w + x0) * 3;
    let p11 = (y1 * w + x1) * 3;

    let r = raw[p00] as f32 * w00
        + raw[p10] as f32 * w10
        + raw[p01] as f32 * w01
        + raw[p11] as f32 * w11;
    let g = raw[p00 + 1] as f32 * w00
        + raw[p10 + 1] as f32 * w10
        + raw[p01 + 1] as f32 * w01
        + raw[p11 + 1] as f32 * w11;
    let b = raw[p00 + 2] as f32 * w00
        + raw[p10 + 2] as f32 * w10
        + raw[p01 + 2] as f32 * w01
        + raw[p11 + 2] as f32 * w11;
    (r as u8, g as u8, b as u8)
}

#[allow(clippy::too_many_arguments)]
fn draw_cover_affine(
    dst: &mut [u8],
    dst_w: usize,
    dst_h: usize,
    src: &RgbImage,
    boxes: &crate::film::schema::PhotoBoxes,
    z: f32,
    px: f32,
    py: f32,
    rot_rad: f32,
) {
    let (sw, sh) = src.dimensions();
    let vp = solve_cover_crop(
        sw,
        sh,
        dst_w as u32,
        dst_h as u32,
        z,
        px,
        py,
        crop_subject_box(boxes),
        boxes.text,
    );
    let raw = src.as_raw();
    let sw_u = sw as usize;
    let sh_u = sh as usize;
    let cos = rot_rad.cos() / vp.scale;
    let sin = rot_rad.sin() / vp.scale;
    let ox = dst_w as f32 * 0.5;
    let oy = dst_h as f32 * 0.5;

    if rot_rad.abs() < 1e-4 {
        // Fast separable axis-aligned bilinear resampling with precomputed integer X weights.
        let inv_sc = 1.0 / vp.scale;
        let x_start = vp.cx - ox * inv_sc;
        let y_start = vp.cy - oy * inv_sc;
        let max_sx = (sw_u - 1) as f32;
        let max_sy = (sh_u - 1) as f32;

        let mut x_lut: Vec<(usize, usize, u32, u32)> = Vec::with_capacity(dst_w);
        for x in 0..dst_w {
            let sx = (x_start + (x as f32 + 0.5) * inv_sc).clamp(0.0, max_sx);
            let x0 = sx as usize;
            let x1 = (x0 + 1).min(sw_u - 1);
            let fx = ((sx - x0 as f32) * 256.0) as u32;
            x_lut.push((x0 * 3, x1 * 3, 256 - fx, fx));
        }

        for y in 0..dst_h {
            let sy = (y_start + (y as f32 + 0.5) * inv_sc).clamp(0.0, max_sy);
            let y0 = sy as usize;
            let y1 = (y0 + 1).min(sh_u - 1);
            let fy = ((sy - y0 as f32) * 256.0) as u32;
            let ify = 256 - fy;
            let row0 = y0 * sw_u * 3;
            let row1 = y1 * sw_u * 3;
            let dst_row = y * dst_w * 3;

            for (x, &(x0o, x1o, ifx, fx)) in x_lut.iter().enumerate() {
                let p00 = row0 + x0o;
                let p10 = row0 + x1o;
                let p01 = row1 + x0o;
                let p11 = row1 + x1o;
                let off = dst_row + x * 3;

                let r0 = raw[p00] as u32 * ifx + raw[p10] as u32 * fx;
                let r1 = raw[p01] as u32 * ifx + raw[p11] as u32 * fx;
                let g0 = raw[p00 + 1] as u32 * ifx + raw[p10 + 1] as u32 * fx;
                let g1 = raw[p01 + 1] as u32 * ifx + raw[p11 + 1] as u32 * fx;
                let b0 = raw[p00 + 2] as u32 * ifx + raw[p10 + 2] as u32 * fx;
                let b1 = raw[p01 + 2] as u32 * ifx + raw[p11 + 2] as u32 * fx;

                dst[off] = ((r0 * ify + r1 * fy) >> 16) as u8;
                dst[off + 1] = ((g0 * ify + g1 * fy) >> 16) as u8;
                dst[off + 2] = ((b0 * ify + b1 * fy) >> 16) as u8;
            }
        }
    } else {
        for y in 0..dst_h {
            let dy = y as f32 + 0.5 - oy;
            let row = y * dst_w * 3;
            for x in 0..dst_w {
                let dx = x as f32 + 0.5 - ox;
                let sx = vp.cx + dx * cos + dy * sin;
                let sy = vp.cy - dx * sin + dy * cos;
                let (r, g, b) = sample_rgb_bilinear(raw, sw_u, sh_u, sx, sy);
                let off = row + x * 3;
                dst[off] = r;
                dst[off + 1] = g;
                dst[off + 2] = b;
            }
        }
    }
}

fn blit_offset(dst: &mut [u8], src: &[u8], ox: i32, oy: i32) {
    blit_rect(dst, W, H, src, W, H, ox, oy);
}

#[allow(clippy::too_many_arguments)]
fn blit_rect(
    dst: &mut [u8],
    dw: usize,
    dh: usize,
    src: &[u8],
    sw: usize,
    sh: usize,
    ox: i32,
    oy: i32,
) {
    let x_start = ox.max(0) as usize;
    let y_start = oy.max(0) as usize;
    let x_end = (ox + sw as i32).min(dw as i32).max(0) as usize;
    let y_end = (oy + sh as i32).min(dh as i32).max(0) as usize;
    if x_start >= x_end || y_start >= y_end {
        return;
    }
    let copy_w = (x_end - x_start) * 3;
    let sx0 = (x_start as i32 - ox) as usize;
    for y in y_start..y_end {
        let sy = (y as i32 - oy) as usize;
        let dst_off = (y * dw + x_start) * 3;
        let src_off = (sy * sw + sx0) * 3;
        dst[dst_off..dst_off + copy_w].copy_from_slice(&src[src_off..src_off + copy_w]);
    }
}

fn draw_contain_in_cell(
    dst: &mut [u8],
    cell_w: usize,
    cell_h: usize,
    src: &RgbImage,
    photo: &LoadedPhoto,
    pad: usize,
) {
    // Soft darkened blurred cover backdrop fills any letterbox/pillarbox margins.
    let bg_small = photo
        .frame_bg_small
        .as_ref()
        .cloned()
        .unwrap_or_else(|| build_blurred_backdrop_small(src));
    let bg = image::imageops::resize(
        &bg_small,
        cell_w as u32,
        cell_h as u32,
        FilterType::Triangle,
    );
    dst.copy_from_slice(bg.as_raw());

    let (sw, sh) = src.dimensions();
    let (ox, oy, rw, rh) = contain_fit_in_cell(sw, sh, cell_w, cell_h, pad);
    let border = 6usize;

    // Cream frame border around the contain-fitted photo.
    let bx0 = ox.saturating_sub(border);
    let by0 = oy.saturating_sub(border);
    let bx1 = (ox + rw + border).min(cell_w);
    let by1 = (oy + rh + border).min(cell_h);
    for y in by0..by1 {
        let row = y * cell_w * 3;
        for x in bx0..bx1 {
            let off = row + x * 3;
            dst[off] = 248;
            dst[off + 1] = 245;
            dst[off + 2] = 238;
        }
    }

    let resized = image::imageops::resize(src, rw as u32, rh as u32, FilterType::Triangle);
    blit_rect(
        dst,
        cell_w,
        cell_h,
        resized.as_raw(),
        rw,
        rh,
        ox as i32,
        oy as i32,
    );
}

fn build_blurred_backdrop_small(img: &RgbImage) -> RgbImage {
    let bw = W / 8;
    let bh = H / 8;
    let mut small = vec![0u8; bw * bh * 3];
    draw_cover_affine(
        &mut small,
        bw,
        bh,
        img,
        &Default::default(),
        1.25,
        0.0,
        0.0,
        0.0,
    );
    let sm_img = RgbImage::from_raw(bw as u32, bh as u32, small).unwrap();
    let mut blurred = image::imageops::blur(&sm_img, 7.5);
    for b in blurred.as_mut().iter_mut() {
        *b = (*b as f32 * 0.55) as u8;
    }
    blurred
}

fn apply_glitch(frame: &mut [u8], frame_idx: u32, shift: i32) {
    let orig = frame.to_vec();
    let s = shift as usize;
    // RGB chromatic channel split.
    for y in 0..H {
        let row = y * W * 3;
        for x in 0..W {
            let rx = (x + W - (s % W)) % W;
            let bx = (x + s) % W;
            frame[row + x * 3] = orig[row + rx * 3];
            frame[row + x * 3 + 2] = orig[row + bx * 3 + 2];
        }
    }
    // 5 deterministic horizontal tear strips.
    for q in 0..5i32 {
        let mut rng = StdRng::seed_from_u64((frame_idx as u64) * 9 + q as u64 + 17);
        let y0 = rng.gen_range(0..(H - 160));
        let strip_shift = (q - 2) * 22;
        for y in y0..(y0 + 90).min(H) {
            let row = y * W * 3;
            let copy = frame[row..row + W * 3].to_vec();
            for x in 0..W {
                let sx = (x as i32 - strip_shift).rem_euclid(W as i32) as usize;
                frame[row + x * 3] = copy[sx * 3];
                frame[row + x * 3 + 1] = copy[sx * 3 + 1];
                frame[row + x * 3 + 2] = copy[sx * 3 + 2];
            }
        }
    }
}

fn build_grade_lut(grade: GradeKind) -> [[f32; 3]; 256] {
    let mut lut = [[0.0f32; 3]; 256];
    for (i, slot) in lut.iter_mut().enumerate() {
        let x = i as f32 / 255.0;
        let (r, g, b) = match grade {
            GradeKind::Neutral => (x, x, x),
            GradeKind::VividPop => {
                // Exact S-curve + subtle warm highlight / cool shadow lift from `ref/render3.py`.
                let sc = x + 0.05 * (2.0 * std::f32::consts::PI * (x - 0.5)).sin();
                (
                    (sc * 1.015 + 0.004).clamp(0.0, 1.0),
                    sc.clamp(0.0, 1.0),
                    (sc * 0.985 + 0.012 * (1.0 - x)).clamp(0.0, 1.0),
                )
            }
            GradeKind::WarmFilm => {
                // Lifted vintage blacks, warm amber midtones, gentle highlight rolloff.
                let sc = 0.03 + 0.94 * (x + 0.035 * (2.0 * std::f32::consts::PI * (x - 0.5)).sin());
                (
                    (sc * 1.055 + 0.012).clamp(0.0, 1.0),
                    (sc * 1.015 + 0.005).clamp(0.0, 1.0),
                    (sc * 0.915 + 0.018 * (1.0 - x)).clamp(0.0, 1.0),
                )
            }
            GradeKind::CinematicTealOrange => {
                // Crisp contrast, cool teal shadows, warm golden highlights.
                let sc = x + 0.07 * (2.0 * std::f32::consts::PI * (x - 0.5)).sin();
                let hi = (x - 0.45).max(0.0) * 0.09;
                let sh = (0.45 - x).max(0.0) * 0.09;
                (
                    (sc + hi - sh * 0.4).clamp(0.0, 1.0),
                    (sc + hi * 0.25 + sh * 0.15).clamp(0.0, 1.0),
                    (sc - hi * 0.55 + sh * 0.75).clamp(0.0, 1.0),
                )
            }
            GradeKind::CleanDaylight => {
                let sc = (x * 1.03 + 0.01).clamp(0.0, 1.0);
                (
                    sc,
                    (sc * 1.005).clamp(0.0, 1.0),
                    (sc * 1.01).clamp(0.0, 1.0),
                )
            }
        };
        *slot = [r * 255.0, g * 255.0, b * 255.0];
    }
    lut
}

fn build_vignette_map() -> Vec<f32> {
    let mut out = vec![1.0f32; W * H];
    let hw = W as f32 * 0.5;
    let hh = H as f32 * 0.5;
    for y in 0..H {
        let ny = (y as f32 - hh) / hh;
        let row = y * W;
        for x in 0..W {
            let nx = (x as f32 - hw) / hw;
            let rr = nx.hypot(ny);
            let v = (1.03 - 0.20 * (rr - 0.45).max(0.0).powf(1.6)).clamp(0.0, 1.03);
            out[row + x] = v;
        }
    }
    out
}

fn build_light_leak_map() -> Vec<f32> {
    let mut out = vec![0.0f32; W * H];
    for y in 0..H {
        let dy = (y as f32 - H as f32 * 0.22) / 760.0;
        let row = y * W;
        for x in 0..W {
            let dx = (x as f32 - W as f32) / 520.0;
            out[row + x] = (-(dx * dx + dy * dy)).exp();
        }
    }
    out
}

fn build_grain_tiles() -> [Vec<i8>; 4] {
    let mut rng = StdRng::seed_from_u64(1);
    std::array::from_fn(|_| {
        let mut tile = vec![0i8; W * H];
        for y2 in 0..(H / 2) {
            for x2 in 0..(W / 2) {
                // Lightweight approx-Gaussian sample scaled by 10 (multiplied by 0.30 at apply time => sigma ~3).
                let u: f32 =
                    rng.gen_range(-1.0..1.0) + rng.gen_range(-1.0..1.0) + rng.gen_range(-1.0..1.0);
                let g = (u * 6.0).clamp(-40.0, 40.0) as i8;
                let y = y2 * 2;
                let x = x2 * 2;
                tile[y * W + x] = g;
                tile[y * W + x + 1] = g;
                tile[(y + 1) * W + x] = g;
                tile[(y + 1) * W + x + 1] = g;
            }
        }
        tile
    })
}

fn build_date_stamp_pixmap(fonts: &FontBank, date_label: &str) -> tiny_skia::Pixmap {
    let text = format!("'{}", date_label.replace('.', " "));
    let sz = 40.0f32;
    let w = (fonts.measure_line_width(TextStyle::Hand, sz, &text).ceil() as u32 + 40).max(160);
    let h = 72u32;
    let mut pm = tiny_skia::Pixmap::new(w, h).unwrap();
    let mut x = 20.0f32;
    for ch in text.chars() {
        let g = fonts.render_glyph(ch, TextStyle::Hand, TextColor::Coral, sz);
        let gx = (x - g.pad).round() as i32;
        let gy = ((h as f32 - g.pixmap.height() as f32) * 0.5).round() as i32;
        pm.draw_pixmap(
            gx,
            gy,
            g.pixmap.as_ref(),
            &tiny_skia::PixmapPaint::default(),
            tiny_skia::Transform::identity(),
            None,
        );
        x += g.advance + sz * 0.04;
    }
    pm
}

fn shot_zoom_rot(
    plan: &FilmPlan,
    beat_dur: f64,
    k: usize,
    s: &PlanShot,
    t: f64,
    u: f32,
) -> (f32, f32) {
    let mut z = match s.motion {
        MotionKind::Push => 1.04 + 0.09 * u,
        MotionKind::Pull => 1.15 - 0.09 * u,
        MotionKind::Up | MotionKind::Down => 1.11,
        MotionKind::Pan => 1.05 + 0.03 * u,
        MotionKind::Still => 1.02,
    };
    let mut rot = 0.0f32;

    if t >= s.start_secs {
        let v = (t - s.start_secs) as f32;
        match s.transition {
            TransitionKind::Punch | TransitionKind::Flash => {
                z *= 1.0 + 0.13 * (1.0 - ease_out_4(v / 0.32));
            }
            TransitionKind::Zoom => {
                z *= 1.0 + 0.55 * (1.0 - ease_out_4(v / 0.34));
            }
            TransitionKind::Spin => {
                let e = ease_out_4(v / 0.40);
                z *= 1.0 + 0.50 * (1.0 - e);
                rot = 0.35 * (1.0 - e);
            }
            _ => {}
        }
        if s.beat_pulse && v > 0.40 {
            let q = (v as f64 % beat_dur) as f32;
            z *= 1.0 + 0.022 * (-q * 11.0).exp();
        }
    }

    // Anticipation ramp into next shot's zoom/spin transition (`0.17s`).
    if k + 1 < plan.shots.len() {
        let next_tr = plan.shots[k + 1].transition;
        let rem = s.end_secs - t;
        if (0.0..0.17).contains(&rem) {
            let r = (1.0 - rem / 0.17) as f32;
            let r3 = r * r * r;
            if matches!(next_tr, TransitionKind::Zoom | TransitionKind::Spin) {
                z *= 1.0 + 0.70 * r3;
            }
            if next_tr == TransitionKind::Spin {
                rot -= 0.30 * r3;
            }
        }
    }

    (z.max(1.0), rot)
}

fn shot_motion_transform(
    plan: &FilmPlan,
    beat_dur: f64,
    k: usize,
    s: &PlanShot,
    t: f64,
    u: f32,
) -> (f32, f32, f32, f32) {
    let (z, rot) = shot_zoom_rot(plan, beat_dur, k, s, t, u);
    let dur = (s.end_secs - s.start_secs).max(0.2) as f32;
    let (px, py) = match s.motion {
        MotionKind::Pan => {
            let dir = if k % 2 == 1 { 1.0 } else { -1.0 };
            (dir * 0.45 * (u - 0.5) * (dur / 1.2).min(1.0), 0.0)
        }
        MotionKind::Up => (0.0, -0.75 + 1.5 * u),
        MotionKind::Down => (0.0, 0.75 - 1.5 * u),
        MotionKind::Push | MotionKind::Pull | MotionKind::Still => (0.0, 0.0),
    };
    (z, px, py, rot)
}

fn duo_cell_transform(motion: MotionKind, cell_idx: usize, u: f32) -> (f32, f32, f32) {
    match motion {
        MotionKind::Up => (1.08, 0.0, -0.4 + 0.8 * u),
        MotionKind::Down => (1.08, 0.0, 0.4 - 0.8 * u),
        MotionKind::Pan => (
            1.06,
            if cell_idx == 0 {
                -0.35 + 0.7 * u
            } else {
                0.35 - 0.7 * u
            },
            0.0,
        ),
        MotionKind::Pull => (1.12 - 0.07 * u, 0.0, 0.0),
        _ => (1.04 + 0.07 * u, 0.0, 0.0),
    }
}

fn rotate_rect_around(
    rect: PixelRect,
    cx: f32,
    cy: f32,
    rot_rad: f32,
    max_w: f32,
    max_h: f32,
) -> Option<PixelRect> {
    if rot_rad.abs() < 1e-4 {
        return Some(rect);
    }
    let cos = rot_rad.cos();
    let sin = rot_rad.sin();
    let corners = [
        (rect.x0, rect.y0),
        (rect.x1, rect.y0),
        (rect.x0, rect.y1),
        (rect.x1, rect.y1),
    ];
    let mut x0 = f32::INFINITY;
    let mut y0 = f32::INFINITY;
    let mut x1 = f32::NEG_INFINITY;
    let mut y1 = f32::NEG_INFINITY;
    for (x, y) in corners {
        let vx = x - cx;
        let vy = y - cy;
        let rx = cx + vx * cos - vy * sin;
        let ry = cy + vx * sin + vy * cos;
        x0 = x0.min(rx);
        y0 = y0.min(ry);
        x1 = x1.max(rx);
        y1 = y1.max(ry);
    }
    let x0 = x0.clamp(0.0, max_w);
    let x1 = x1.clamp(0.0, max_w);
    let y0 = y0.clamp(0.0, max_h);
    let y1 = y1.clamp(0.0, max_h);
    (x1 > x0 + 2.0 && y1 > y0 + 2.0).then_some(PixelRect::new(x0, y0, x1, y1))
}

fn map_box_in_frame_at(
    b: crate::film::schema::NormBox,
    src_w: u32,
    src_h: u32,
    u: f32,
) -> PixelRect {
    let w_ratio = if src_h > src_w { 0.80 } else { 0.94 };
    let card_iw = (W as f32 * w_ratio).round();
    let card_ih = (card_iw * src_h.max(1) as f32 / src_w.max(1) as f32)
        .round()
        .min((H - 180) as f32);
    let e = ease_out_4(u / 0.50);
    let rot_deg = -7.0 + 4.5 * e + 1.2 * u;
    let scale = 0.90 + 0.05 * u + 0.10 * (1.0 - e);
    let rad = rot_deg.to_radians();
    let cos = rad.cos();
    let sin = rad.sin();
    let cx = W as f32 * 0.5;
    let cy = H as f32 * 0.5;

    let lx0 = (b.xmin() / 1000.0 - 0.5) * card_iw;
    let lx1 = (b.xmax() / 1000.0 - 0.5) * card_iw;
    let ly0 = (b.ymin() / 1000.0 - 0.5) * card_ih;
    let ly1 = (b.ymax() / 1000.0 - 0.5) * card_ih;

    let mut x0 = f32::INFINITY;
    let mut y0 = f32::INFINITY;
    let mut x1 = f32::NEG_INFINITY;
    let mut y1 = f32::NEG_INFINITY;
    for (vx, vy) in [(lx0, ly0), (lx1, ly0), (lx0, ly1), (lx1, ly1)] {
        let rx = cx + (vx * cos - vy * sin) * scale;
        let ry = cy + (vx * sin + vy * cos) * scale;
        x0 = x0.min(rx);
        y0 = y0.min(ry);
        x1 = x1.max(rx);
        y1 = y1.max(ry);
    }
    PixelRect::new(
        x0.clamp(0.0, W as f32),
        y0.clamp(0.0, H as f32),
        x1.clamp(0.0, W as f32),
        y1.clamp(0.0, H as f32),
    )
}

/// Lightweight signage/text clutter estimator on an RGB image (measures high-contrast stroke
/// edges characteristic of shop signs and posters) so Stack3 captions prefer the cleanest cell.
fn estimate_text_clutter_score(img: &RgbImage) -> f32 {
    let (w, h) = img.dimensions();
    if w < 8 || h < 8 {
        return 0.0;
    }
    let sw = 64u32.min(w);
    let sh = 48u32.min(h);
    let small = image::imageops::resize(img, sw, sh, FilterType::Triangle);
    let mut strong_edges = 0usize;
    let mut total = 0usize;
    for y in 1..(sh - 1) {
        for x in 1..(sw - 1) {
            let luma = |px: u32, py: u32| -> i32 {
                let p = small.get_pixel(px, py);
                (p[0] as i32 * 299 + p[1] as i32 * 587 + p[2] as i32 * 114) / 1000
            };
            let gx = (luma(x + 1, y) - luma(x - 1, y)).abs();
            let gy = (luma(x, y + 1) - luma(x, y - 1)).abs();
            // Crisp text strokes produce sharp high-contrast transitions in both directions.
            if gx > 48 || gy > 48 {
                strong_edges += 1;
            }
            total += 1;
        }
    }
    strong_edges as f32 / total.max(1) as f32
}

fn is_soft_coverable_subject(subject_type: Option<SubjectKind>) -> bool {
    matches!(
        subject_type,
        Some(SubjectKind::Landscape | SubjectKind::Architecture)
    )
}

/// Computes exact rich mapped `WindowBoxes` for shot `k` at exact timestamp `t`, matching
/// `render_shot` pixel-for-pixel across all 6 motions & 4 layouts.
/// For `Stack3`, maps ALL 3 cells unconditionally (regardless of slide-in stagger) and adds
/// preferred clean pockets inside the cell with the least text / signage so subtitles never
/// cover storefront signs when all 3 cells are filled.
fn mapped_window_boxes_for_shot_at(
    plan: &FilmPlan,
    photos: &[LoadedPhoto],
    beat_dur: f64,
    k: usize,
    t: f64,
) -> WindowBoxes {
    let mut wb = WindowBoxes::default();
    let Some(s) = plan.shots.get(k) else {
        return wb;
    };
    let dur = (s.end_secs - s.start_secs).max(1e-3);
    let u = ((t - s.start_secs) / dur).clamp(0.0, 1.0) as f32;

    let push_subject = |wb: &mut WindowBoxes, photo: &LoadedPhoto, r: PixelRect| {
        if is_soft_coverable_subject(photo.boxes.subject_type) {
            wb.soft_subjects.push(r);
        } else {
            wb.strict_subjects.push(r);
        }
    };

    match s.layout {
        LayoutKind::Single | LayoutKind::Frame => {
            let Some(&pi) = s.photo_indices.first() else {
                return wb;
            };
            let Some(photo) = photos.get(pi) else {
                return wb;
            };
            let (sw, sh) = photo.work_dims();
            if s.framed || s.layout == LayoutKind::Frame {
                let (border_avoid, outer_empties) = frame_border_zones_at(sw, sh, u);
                wb.structural_avoid.extend(border_avoid);
                wb.empty_rects.extend(outer_empties);
                if let Some(b) = photo.boxes.subject {
                    push_subject(&mut wb, photo, map_box_in_frame_at(b, sw, sh, u));
                }
                if let Some(b) = photo.boxes.text {
                    wb.photo_texts.push(map_box_in_frame_at(b, sw, sh, u));
                }
                if let Some(b) = photo.boxes.empty {
                    wb.empty_rects.push(map_box_in_frame_at(b, sw, sh, u));
                }
            } else {
                let (z, px, py, rot) = shot_motion_transform(plan, beat_dur, k, s, t, u);
                let vp = solve_cover_crop(
                    sw,
                    sh,
                    FILM_WIDTH,
                    FILM_HEIGHT,
                    z,
                    px,
                    py,
                    crop_subject_box(&photo.boxes),
                    photo.boxes.text,
                );
                let map_b = |b| {
                    vp.map_norm_box(b, sw, sh, FILM_WIDTH, FILM_HEIGHT)
                        .and_then(|r| {
                            rotate_rect_around(
                                r,
                                W as f32 * 0.5,
                                H as f32 * 0.5,
                                rot,
                                W as f32,
                                H as f32,
                            )
                        })
                };
                if let Some(r) = photo.boxes.subject.and_then(map_b) {
                    push_subject(&mut wb, photo, r);
                }
                if let Some(r) = photo.boxes.text.and_then(map_b) {
                    wb.photo_texts.push(r);
                }
                if let Some(r) = photo.boxes.empty.and_then(map_b) {
                    wb.empty_rects.push(r);
                }
            }
        }
        LayoutKind::Duo => {
            wb.structural_avoid.extend(duo_divider_zones());
            let gap = 10usize;
            let ph = (H - gap) / 2;
            for (n, &pi) in s.photo_indices.iter().take(2).enumerate() {
                let Some(photo) = photos.get(pi) else {
                    continue;
                };
                let (sw, sh) = photo.work_dims();
                let oy = n * (ph + gap);
                let (z, px, py) = duo_cell_transform(s.motion, n, u);
                if protected_fits_cover(
                    sw,
                    sh,
                    W as u32,
                    ph as u32,
                    1.0,
                    crop_subject_box(&photo.boxes),
                    photo.boxes.text,
                ) {
                    let vp = solve_cover_crop(
                        sw,
                        sh,
                        W as u32,
                        ph as u32,
                        z,
                        px,
                        py,
                        crop_subject_box(&photo.boxes),
                        photo.boxes.text,
                    );
                    if let Some(r) = photo
                        .boxes
                        .subject
                        .and_then(|b| vp.map_norm_box(b, sw, sh, W as u32, ph as u32))
                    {
                        push_subject(&mut wb, photo, r.offset(0.0, oy as f32));
                    }
                    if let Some(r) = photo
                        .boxes
                        .text
                        .and_then(|b| vp.map_norm_box(b, sw, sh, W as u32, ph as u32))
                    {
                        wb.photo_texts.push(r.offset(0.0, oy as f32));
                    }
                    if let Some(r) = photo
                        .boxes
                        .empty
                        .and_then(|b| vp.map_norm_box(b, sw, sh, W as u32, ph as u32))
                    {
                        wb.empty_rects.push(r.offset(0.0, oy as f32));
                    }
                } else {
                    if let Some(b) = photo.boxes.subject {
                        push_subject(
                            &mut wb,
                            photo,
                            map_box_in_contain_cell(b, sw, sh, W, ph, 12, oy),
                        );
                    }
                    if let Some(b) = photo.boxes.text {
                        wb.photo_texts
                            .push(map_box_in_contain_cell(b, sw, sh, W, ph, 12, oy));
                    }
                    if let Some(b) = photo.boxes.empty {
                        wb.empty_rects
                            .push(map_box_in_contain_cell(b, sw, sh, W, ph, 12, oy));
                    }
                }
            }
        }
        LayoutKind::Stack3 => {
            wb.structural_avoid.extend(stack3_divider_zones());
            let gap = 8usize;
            let ph = (H - 2 * gap) / 3;
            let elapsed = (t - s.start_secs).max(0.0);
            let s_dur = (s.end_secs - s.start_secs).max(0.5);
            let z = 1.03 + 0.05 * (elapsed / s_dur) as f32;
            let cell_area = (W * ph).max(1) as f32;

            // Track per-cell text coverage & visual signage clutter across ALL 3 cells
            // (never skip staggered cells so captions won't land on a cell 2/3 storefront sign).
            struct CellInfo {
                oy: usize,
                explicit_text_ratio: f32,
                clutter_score: f32,
                empty_rect: Option<PixelRect>,
            }
            let mut cells: Vec<CellInfo> = Vec::with_capacity(3);

            for (n, &pi) in s.photo_indices.iter().take(3).enumerate() {
                let Some(photo) = photos.get(pi) else {
                    continue;
                };
                let (sw, sh) = photo.work_dims();
                let oy = n * (ph + gap);
                let mut text_area = 0.0f32;
                let mut cell_empty: Option<PixelRect> = None;

                if protected_fits_cover(
                    sw,
                    sh,
                    W as u32,
                    (ph + 2) as u32,
                    1.0,
                    crop_subject_box(&photo.boxes),
                    photo.boxes.text,
                ) {
                    let vp = solve_cover_crop(
                        sw,
                        sh,
                        W as u32,
                        (ph + 2) as u32,
                        z,
                        0.0,
                        0.0,
                        crop_subject_box(&photo.boxes),
                        photo.boxes.text,
                    );
                    if let Some(r) = photo
                        .boxes
                        .subject
                        .and_then(|b| vp.map_norm_box(b, sw, sh, W as u32, (ph + 2) as u32))
                    {
                        let mr = r.offset(0.0, oy as f32);
                        if photo.boxes.subject_type == Some(SubjectKind::Text) {
                            text_area += mr.area();
                            wb.photo_texts.push(mr);
                        } else {
                            push_subject(&mut wb, photo, mr);
                        }
                    }
                    if let Some(r) = photo
                        .boxes
                        .text
                        .and_then(|b| vp.map_norm_box(b, sw, sh, W as u32, (ph + 2) as u32))
                    {
                        let mr = r.offset(0.0, oy as f32);
                        text_area += mr.area();
                        wb.photo_texts.push(mr);
                    }
                    if let Some(r) = photo
                        .boxes
                        .empty
                        .and_then(|b| vp.map_norm_box(b, sw, sh, W as u32, (ph + 2) as u32))
                    {
                        cell_empty = Some(r.offset(0.0, oy as f32));
                    }
                } else {
                    if let Some(b) = photo.boxes.subject {
                        let mr = map_box_in_contain_cell(b, sw, sh, W, ph + 2, 10, oy);
                        if photo.boxes.subject_type == Some(SubjectKind::Text) {
                            text_area += mr.area();
                            wb.photo_texts.push(mr);
                        } else {
                            push_subject(&mut wb, photo, mr);
                        }
                    }
                    if let Some(b) = photo.boxes.text {
                        let mr = map_box_in_contain_cell(b, sw, sh, W, ph + 2, 10, oy);
                        text_area += mr.area();
                        wb.photo_texts.push(mr);
                    }
                    if let Some(b) = photo.boxes.empty {
                        cell_empty = Some(map_box_in_contain_cell(b, sw, sh, W, ph + 2, 10, oy));
                    }
                }

                cells.push(CellInfo {
                    oy,
                    explicit_text_ratio: text_area / cell_area,
                    clutter_score: estimate_text_clutter_score(photo.preview_or_rgb()),
                    empty_rect: cell_empty,
                });
            }

            // Prefer the cell with the LEAST text / signage: only emit preferred empty bands
            // inside the cleanest cell(s) so subtitles gravitate away from shop signs!
            if !cells.is_empty() {
                cells.sort_by(|a, b| {
                    let ha = a.explicit_text_ratio > 0.005;
                    let hb = b.explicit_text_ratio > 0.005;
                    ha.cmp(&hb)
                        .then_with(|| a.explicit_text_ratio.total_cmp(&b.explicit_text_ratio))
                        .then_with(|| a.clutter_score.total_cmp(&b.clutter_score))
                });
                let cleanest = &cells[0];
                let y_top = (cleanest.oy as f32 + 34.0).max(104.0);
                let y_bot = ((cleanest.oy + ph) as f32 - 34.0).min(H as f32 - 104.0);
                if y_bot > y_top + 60.0 {
                    wb.empty_rects
                        .push(PixelRect::new(64.0, y_top, W as f32 - 64.0, y_bot));
                }
                if let Some(er) = cleanest.empty_rect {
                    wb.empty_rects.push(er);
                }
            }
        }
    }

    wb
}

/// Backward-compatible tuple projection of `mapped_window_boxes_for_shot_at` for tests.
fn mapped_boxes_for_shot_at(
    plan: &FilmPlan,
    photos: &[LoadedPhoto],
    beat_dur: f64,
    k: usize,
    t: f64,
) -> (Vec<PixelRect>, Vec<PixelRect>, Vec<PixelRect>) {
    let wb = mapped_window_boxes_for_shot_at(plan, photos, beat_dur, k, t);
    let mut subjects = wb.strict_subjects;
    subjects.extend(wb.soft_subjects);
    let mut texts = wb.photo_texts;
    texts.extend(wb.structural_avoid);
    (subjects, texts, wb.empty_rects)
}

/// Collects motion-swept rich `WindowBoxes` across EVERY shot overlapping `[win_start, win_end)`.
fn shots_window_boxes_in_window(
    plan: &FilmPlan,
    photos: &[LoadedPhoto],
    beat_dur: f64,
    win_start: f64,
    win_end: f64,
) -> WindowBoxes {
    const SAMPLES: usize = 7;
    let mut out = WindowBoxes::default();

    let merge_vec = |acc: &mut Vec<Option<PixelRect>>, items: Vec<PixelRect>| {
        if acc.len() < items.len() {
            acc.resize(items.len(), None);
        }
        for (idx, r) in items.into_iter().enumerate() {
            acc[idx] = Some(match acc[idx] {
                Some(prev) => prev.union(r),
                None => r,
            });
        }
    };

    for (k, s) in plan.shots.iter().enumerate() {
        if s.end_secs <= win_start + 1e-4 || s.start_secs >= win_end - 1e-4 {
            continue;
        }
        let ov0 = s.start_secs.max(win_start);
        let ov1 = s.end_secs.min(win_end).max(ov0);

        let mut cell_strict: Vec<Option<PixelRect>> = Vec::new();
        let mut cell_soft: Vec<Option<PixelRect>> = Vec::new();
        let mut cell_text: Vec<Option<PixelRect>> = Vec::new();
        let mut cell_struct: Vec<Option<PixelRect>> = Vec::new();

        for i in 0..SAMPLES {
            let frac = if SAMPLES <= 1 {
                0.5
            } else {
                i as f64 / (SAMPLES - 1) as f64
            };
            let t = ov0 + (ov1 - ov0) * frac;
            let wb = mapped_window_boxes_for_shot_at(plan, photos, beat_dur, k, t);
            merge_vec(&mut cell_strict, wb.strict_subjects);
            merge_vec(&mut cell_soft, wb.soft_subjects);
            merge_vec(&mut cell_text, wb.photo_texts);
            merge_vec(&mut cell_struct, wb.structural_avoid);
            if i == SAMPLES / 2 {
                out.empty_rects.extend(wb.empty_rects);
            }
        }

        out.strict_subjects
            .extend(cell_strict.into_iter().flatten());
        out.soft_subjects.extend(cell_soft.into_iter().flatten());
        out.photo_texts.extend(cell_text.into_iter().flatten());
        out.structural_avoid
            .extend(cell_struct.into_iter().flatten());
    }

    out
}

/// Returns the horizontal cell-divider avoidance strip for `LayoutKind::Duo`.
pub fn duo_divider_zones() -> Vec<PixelRect> {
    let gap = 10usize;
    let ph = (H - gap) / 2;
    vec![PixelRect::new(
        0.0,
        (ph as f32 - 14.0).max(0.0),
        W as f32,
        ((ph + gap) as f32 + 14.0).min(H as f32),
    )]
}

/// Returns both horizontal cell-divider avoidance strips for `LayoutKind::Stack3`.
pub fn stack3_divider_zones() -> Vec<PixelRect> {
    let gap = 8usize;
    let ph = (H - 2 * gap) / 3;
    let d1_y0 = ph as f32;
    let d2_y0 = (2 * ph + gap) as f32;
    vec![
        PixelRect::new(
            0.0,
            (d1_y0 - 14.0).max(0.0),
            W as f32,
            d1_y0 + gap as f32 + 14.0,
        ),
        PixelRect::new(
            0.0,
            (d2_y0 - 14.0).max(0.0),
            W as f32,
            d2_y0 + gap as f32 + 14.0,
        ),
    ]
}

/// Computes the 4 Polaroid cream frame-border avoidance strips (`border_avoid`) and
/// safe exterior margin `empty` bands (`outer_empties`) at normalized shot progress `u`.
/// Treating the frame edges as avoidance zones guarantees captions sit completely outside
/// the card or cleanly inside the photo rather than straddling the white border.
pub fn frame_border_zones_at(src_w: u32, src_h: u32, u: f32) -> (Vec<PixelRect>, Vec<PixelRect>) {
    let w_ratio = if src_h > src_w { 0.80 } else { 0.94 };
    let card_iw = (W as f32 * w_ratio).round();
    let card_ih = (card_iw * src_h.max(1) as f32 / src_w.max(1) as f32)
        .round()
        .min((H - 180) as f32);
    let border = 26.0f32;
    let card_w = card_iw + 2.0 * border;
    let card_h = card_ih + 2.0 * border;

    let e = ease_out_4(u / 0.50);
    let rot_deg = -7.0 + 4.5 * e + 1.2 * u;
    let scale = 0.90 + 0.05 * u + 0.10 * (1.0 - e);
    let rad = rot_deg.to_radians();
    let cos = rad.cos().abs();
    let sin = rad.sin().abs();

    let cx = W as f32 * 0.5;
    let cy = H as f32 * 0.5;
    let outer_hw = (card_w * 0.5 * cos + card_h * 0.5 * sin) * scale;
    let outer_hh = (card_w * 0.5 * sin + card_h * 0.5 * cos) * scale;
    let ox0 = (cx - outer_hw).clamp(0.0, W as f32);
    let ox1 = (cx + outer_hw).clamp(0.0, W as f32);
    let oy0 = (cy - outer_hh).clamp(0.0, H as f32);
    let oy1 = (cy + outer_hh).clamp(0.0, H as f32);

    // Band width covers cream border + rotation tilt edge + safety padding.
    let band_y = (border * scale + card_w * 0.5 * sin * scale + 18.0).clamp(36.0, 120.0);
    let band_x = (border * scale + card_h * 0.5 * sin * scale + 16.0).clamp(32.0, 110.0);

    let border_avoid = vec![
        // Top border band
        PixelRect::new(
            ox0,
            (oy0 - 10.0).max(0.0),
            ox1,
            (oy0 + band_y).min(H as f32),
        ),
        // Bottom border band
        PixelRect::new(
            ox0,
            (oy1 - band_y).max(0.0),
            ox1,
            (oy1 + 10.0).min(H as f32),
        ),
        // Left border band
        PixelRect::new(
            (ox0 - 10.0).max(0.0),
            oy0,
            (ox0 + band_x).min(W as f32),
            oy1,
        ),
        // Right border band
        PixelRect::new(
            (ox1 - band_x).max(0.0),
            oy0,
            (ox1 + 10.0).min(W as f32),
            oy1,
        ),
    ];

    let mut outer_empties = Vec::new();
    if oy0 - 110.0 >= 140.0 {
        outer_empties.push(PixelRect::new(64.0, 108.0, W as f32 - 64.0, oy0 - 18.0));
    }
    if (H as f32 - 110.0) - oy1 >= 140.0 {
        outer_empties.push(PixelRect::new(
            64.0,
            oy1 + 18.0,
            W as f32 - 64.0,
            H as f32 - 108.0,
        ));
    }

    (border_avoid, outer_empties)
}

/// Estimates average normalized pixel luminance (`0.0..=1.0`) behind `rect` across the shots
/// active during `[start_secs, end_secs)` so bright backgrounds (sky/beach/snow) get stronger
/// dark outlines and shadows.
fn estimate_caption_bg_luma(
    plan: &FilmPlan,
    photos: &[LoadedPhoto],
    start_secs: f64,
    end_secs: f64,
    rect: PixelRect,
) -> f32 {
    let mut sum = 0.0f64;
    let mut cnt = 0usize;

    let nx0 = (rect.x0 / W as f32).clamp(0.0, 0.99);
    let nx1 = (rect.x1 / W as f32).clamp(nx0 + 0.01, 1.0);
    let ny0 = (rect.y0 / H as f32).clamp(0.0, 0.99);
    let ny1 = (rect.y1 / H as f32).clamp(ny0 + 0.01, 1.0);

    for s in &plan.shots {
        if s.end_secs <= start_secs + 1e-4 || s.start_secs >= end_secs - 1e-4 {
            continue;
        }
        for &pi in &s.photo_indices {
            let Some(photo) = photos.get(pi) else {
                continue;
            };
            let img = photo.preview_or_rgb();
            let (pw, ph) = img.dimensions();
            if pw < 4 || ph < 4 {
                continue;
            }
            let x0 = (nx0 * pw as f32) as u32;
            let x1 = ((nx1 * pw as f32) as u32).clamp(x0 + 1, pw);
            let y0 = (ny0 * ph as f32) as u32;
            let y1 = ((ny1 * ph as f32) as u32).clamp(y0 + 1, ph);
            let sx = ((x1 - x0) / 10).max(1);
            let sy = ((y1 - y0) / 8).max(1);
            let mut y = y0;
            while y < y1 {
                let mut x = x0;
                while x < x1 {
                    let p = img.get_pixel(x, y);
                    let luma =
                        (0.299 * p[0] as f64 + 0.587 * p[1] as f64 + 0.114 * p[2] as f64) / 255.0;
                    sum += luma;
                    cnt += 1;
                    x += sx;
                }
                y += sy;
            }
        }
    }

    if cnt == 0 {
        0.0
    } else {
        (sum / cnt as f64) as f32
    }
}
