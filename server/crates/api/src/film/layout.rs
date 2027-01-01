//! Smart subject+text-preserving cropping, automatic frame/contain fallback when protected
//! regions cannot fit under cover crop, saliency heuristic box estimation, and multi-shot
//! geometric text/decoration avoidance across all 4 layouts (`single`, `frame`, `duo`, `stack3`).
use crate::film::schema::{
    MotionKind, NormBox, PhotoBoxes, SubjectKind, TransitionKind, FILM_HEIGHT, FILM_WIDTH,
};
use image::{imageops::FilterType, RgbImage};

/// Axis-aligned rectangle in output canvas pixels (`1080×1920`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PixelRect {
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
}

impl PixelRect {
    pub fn new(x0: f32, y0: f32, x1: f32, y1: f32) -> Self {
        Self { x0, y0, x1, y1 }
    }

    pub fn from_center(cx: f32, cy: f32, w: f32, h: f32) -> Self {
        Self {
            x0: cx - w * 0.5,
            y0: cy - h * 0.5,
            x1: cx + w * 0.5,
            y1: cy + h * 0.5,
        }
    }

    pub fn offset(self, dx: f32, dy: f32) -> Self {
        Self {
            x0: self.x0 + dx,
            y0: self.y0 + dy,
            x1: self.x1 + dx,
            y1: self.y1 + dy,
        }
    }

    pub fn width(self) -> f32 {
        (self.x1 - self.x0).max(0.0)
    }

    pub fn height(self) -> f32 {
        (self.y1 - self.y0).max(0.0)
    }

    pub fn area(self) -> f32 {
        self.width() * self.height()
    }

    pub fn intersection_area(self, other: Self) -> f32 {
        let ix = (self.x1.min(other.x1) - self.x0.max(other.x0)).max(0.0);
        let iy = (self.y1.min(other.y1) - self.y0.max(other.y0)).max(0.0);
        ix * iy
    }

    pub fn overlaps(self, other: Self) -> bool {
        self.intersection_area(other) > 0.5
    }

    pub fn expanded(self, pad: f32) -> Self {
        Self {
            x0: self.x0 - pad,
            y0: self.y0 - pad,
            x1: self.x1 + pad,
            y1: self.y1 + pad,
        }
    }

    pub fn union(self, other: Self) -> Self {
        Self {
            x0: self.x0.min(other.x0),
            y0: self.y0.min(other.y0),
            x1: self.x1.max(other.x1),
            y1: self.y1.max(other.y1),
        }
    }

    pub fn is_within_bounds(self, min_x: f32, min_y: f32, max_x: f32, max_y: f32) -> bool {
        self.x0 >= min_x && self.y0 >= min_y && self.x1 <= max_x && self.y1 <= max_y
    }
}

/// Computes the union of optional `subject` and `text` boxes so cropping protects BOTH.
pub fn union_protected_box(subject: Option<NormBox>, text: Option<NormBox>) -> Option<NormBox> {
    match (
        subject.and_then(NormBox::sanitized),
        text.and_then(NormBox::sanitized),
    ) {
        (Some(s), Some(t)) => Some(NormBox::new(
            s.ymin().min(t.ymin()),
            s.xmin().min(t.xmin()),
            s.ymax().max(t.ymax()),
            s.xmax().max(t.xmax()),
        )),
        (Some(s), None) => Some(s),
        (None, Some(t)) => Some(t),
        (None, None) => None,
    }
}

/// Maximum zoom reached during a shot's motion & entrance transition.
pub fn max_shot_zoom(motion: MotionKind, transition: TransitionKind) -> f32 {
    let base = match motion {
        MotionKind::Push => 1.13,
        MotionKind::Pull => 1.15,
        MotionKind::Up | MotionKind::Down => 1.11,
        MotionKind::Pan => 1.08,
        MotionKind::Still => 1.02,
    };
    let tr_mult = match transition {
        TransitionKind::Punch | TransitionKind::Flash => 1.13,
        TransitionKind::Zoom => 1.55,
        TransitionKind::Spin => 1.50,
        _ => 1.0,
    };
    base * tr_mult
}

/// Heuristic estimation of `subject` and `empty` boxes when AI vision boxes are absent.
pub fn estimate_boxes(img: &RgbImage) -> PhotoBoxes {
    let (w, h) = img.dimensions();
    if w == 0 || h == 0 {
        return PhotoBoxes::default();
    }
    let sw = 96u32.min(w).max(16);
    let sh = ((sw as f32 * h as f32 / w as f32).round() as u32).clamp(16, 192);
    let small = image::imageops::resize(img, sw, sh, FilterType::Triangle);

    let n = (sw * sh) as usize;
    let mut mr = 0.0f32;
    let mut mg = 0.0f32;
    let mut mb = 0.0f32;
    let mut gray = vec![0.0f32; n];
    for (i, p) in small.pixels().enumerate() {
        let r = p[0] as f32;
        let g = p[1] as f32;
        let b = p[2] as f32;
        mr += r;
        mg += g;
        mb += b;
        gray[i] = (r + g + b) / 3.0;
    }
    mr /= n as f32;
    mg /= n as f32;
    mb /= n as f32;

    let mut color_dev = vec![0.0f32; n];
    let mut grad = vec![0.0f32; n];
    let mut mean_c = 0.0f32;
    let mut mean_e = 0.0f32;

    for y in 0..sh {
        for x in 0..sw {
            let idx = (y * sw + x) as usize;
            let p = small.get_pixel(x, y);
            let cd = (p[0] as f32 - mr).abs() + (p[1] as f32 - mg).abs() + (p[2] as f32 - mb).abs();
            color_dev[idx] = cd;
            mean_c += cd;

            let xl = x.saturating_sub(1);
            let xr = (x + 1).min(sw - 1);
            let yu = y.saturating_sub(1);
            let yd = (y + 1).min(sh - 1);
            let gx = gray[(y * sw + xr) as usize] - gray[(y * sw + xl) as usize];
            let gy = gray[(yd * sw + x) as usize] - gray[(yu * sw + x) as usize];
            let g = gx.hypot(gy);
            grad[idx] = g;
            mean_e += g;
        }
    }
    mean_c = (mean_c / n as f32).max(1e-3);
    mean_e = (mean_e / n as f32).max(1e-3);

    let mut sal = vec![0.0f32; n];
    let mut total_w = 0.0f32;
    let mut cx_acc = 0.0f32;
    let mut cy_acc = 0.0f32;
    for y in 0..sh {
        for x in 0..sw {
            let idx = (y * sw + x) as usize;
            let s = (color_dev[idx] / mean_c + grad[idx] / mean_e).powi(2);
            sal[idx] = s;
            total_w += s;
            cx_acc += s * (x as f32 + 0.5) / sw as f32;
            cy_acc += s * (y as f32 + 0.5) / sh as f32;
        }
    }

    let (fcx, fcy) = if total_w > 1e-4 {
        (cx_acc / total_w, cy_acc / total_w)
    } else {
        (0.5, 0.5)
    };

    let mut vx_acc = 0.0f32;
    let mut vy_acc = 0.0f32;
    if total_w > 1e-4 {
        for y in 0..sh {
            for x in 0..sw {
                let idx = (y * sw + x) as usize;
                let nx = (x as f32 + 0.5) / sw as f32;
                let ny = (y as f32 + 0.5) / sh as f32;
                vx_acc += sal[idx] * (nx - fcx).powi(2);
                vy_acc += sal[idx] * (ny - fcy).powi(2);
            }
        }
    }
    let rx = (vx_acc / total_w.max(1e-4)).sqrt().clamp(0.14, 0.28);
    let ry = (vy_acc / total_w.max(1e-4)).sqrt().clamp(0.14, 0.28);
    let subject = NormBox::new(
        ((fcy - ry) * 1000.0).clamp(0.0, 950.0),
        ((fcx - rx) * 1000.0).clamp(0.0, 950.0),
        ((fcy + ry) * 1000.0).clamp(50.0, 1000.0),
        ((fcx + rx) * 1000.0).clamp(50.0, 1000.0),
    );

    let candidates = [
        [60.0f32, 100.0, 260.0, 900.0],
        [740.0, 100.0, 940.0, 900.0],
        [100.0, 60.0, 320.0, 520.0],
        [100.0, 480.0, 320.0, 940.0],
        [680.0, 60.0, 900.0, 520.0],
        [680.0, 480.0, 900.0, 940.0],
        [400.0, 120.0, 600.0, 880.0],
    ];
    let mut best_empty = NormBox::new(740.0, 100.0, 940.0, 900.0);
    let mut best_sal = f32::INFINITY;
    for b in candidates {
        let x0 = ((b[1] / 1000.0) * sw as f32) as u32;
        let x1 = (((b[3] / 1000.0) * sw as f32) as u32).min(sw).max(x0 + 1);
        let y0 = ((b[0] / 1000.0) * sh as f32) as u32;
        let y1 = (((b[2] / 1000.0) * sh as f32) as u32).min(sh).max(y0 + 1);
        let mut acc = 0.0f32;
        let mut cnt = 0usize;
        for y in y0..y1 {
            for x in x0..x1 {
                acc += sal[(y * sw + x) as usize];
                cnt += 1;
            }
        }
        let mean_s = acc / cnt.max(1) as f32;
        let ov_x = (b[3].min(subject.xmax()) - b[1].max(subject.xmin())).max(0.0);
        let ov_y = (b[2].min(subject.ymax()) - b[0].max(subject.ymin())).max(0.0);
        let ov_frac = (ov_x * ov_y) / ((b[3] - b[1]) * (b[2] - b[0])).max(1.0);
        let cost = mean_s + ov_frac * 50.0;
        if cost < best_sal {
            best_sal = cost;
            best_empty = NormBox::new(b[0], b[1], b[2], b[3]);
        }
    }

    PhotoBoxes {
        subject: Some(subject),
        subject_type: None,
        what: None,
        text: None,
        empty: Some(best_empty),
    }
}

/// Fills missing or invalid fields in `boxes` using heuristic estimation while keeping valid
/// user/AI-provided boxes (including `subject_type` and `what`) intact.
pub fn fill_missing_boxes(img: &RgbImage, boxes: &PhotoBoxes) -> PhotoBoxes {
    let valid_subject = boxes.subject.and_then(NormBox::sanitized);
    let valid_text = boxes.text.and_then(NormBox::sanitized);
    let valid_empty = boxes.empty.and_then(NormBox::sanitized);

    if valid_subject.is_some() && valid_empty.is_some() {
        return PhotoBoxes {
            subject: valid_subject,
            subject_type: boxes.subject_type,
            what: boxes.what.clone(),
            text: valid_text,
            empty: valid_empty,
        };
    }
    let est = estimate_boxes(img);
    PhotoBoxes {
        subject: valid_subject.or(est.subject),
        subject_type: boxes.subject_type,
        what: boxes.what.clone(),
        text: valid_text,
        empty: valid_empty.or(est.empty),
    }
}

/// Returns the strictly-protected box for frame fallback decisions:
/// - `Person`, `Text`, or unspecified (`None`, backward-compatible with Stage 1): protect full `union(subject, text)`.
/// - `Architecture`, `Landscape`, `Object`: allow normal cropping of large scenic/building boxes;
///   only explicit `text` boxes remain strictly protected against cropping.
pub fn strict_protected_box(boxes: &PhotoBoxes) -> Option<NormBox> {
    let strict_subject = match boxes.subject_type {
        Some(st) if !st.is_strict() => None,
        _ => boxes.subject,
    };
    union_protected_box(strict_subject, boxes.text)
}

/// Returns the effective crop-guidance box for `solve_cover_crop`:
/// - For strict subjects (`Person`/`Text`/`None`), returns the full `subject` box.
/// - For non-strict large subjects (`Architecture`/`Landscape`/`Object`), shrinks the guidance
///   box to the central 55% core around its center so normal cover cropping keeps the center
///   and primary portion in frame without unnecessary zoom relaxation or Polaroid framing.
pub fn crop_subject_box(boxes: &PhotoBoxes) -> Option<NormBox> {
    let sb = boxes.subject.and_then(NormBox::sanitized)?;
    if boxes.subject_type.is_some_and(|st| !st.is_strict()) {
        let cy = (sb.ymin() + sb.ymax()) * 0.5;
        let cx = (sb.xmin() + sb.xmax()) * 0.5;
        let hh = ((sb.ymax() - sb.ymin()) * 0.275).min(240.0);
        let hw = ((sb.xmax() - sb.xmin()) * 0.275).min(240.0);
        NormBox::new(cy - hh, cx - hw, cy + hh, cx + hw).sanitized()
    } else {
        Some(sb)
    }
}

/// Subject-type-aware frame check: only forces Polaroid frame when a strictly protected
/// region (`Person` / `Text` / unspecified subject, or explicit `text` box) cannot fit cover crop.
pub fn needs_frame_for_photo_boxes(
    src_w: u32,
    src_h: u32,
    motion: MotionKind,
    transition: TransitionKind,
    boxes: &PhotoBoxes,
) -> bool {
    let strict_subj = match boxes.subject_type {
        Some(SubjectKind::Architecture | SubjectKind::Landscape | SubjectKind::Object) => None,
        _ => boxes.subject,
    };
    needs_frame_for_boxes(src_w, src_h, motion, transition, strict_subj, boxes.text)
}

/// Parameters describing a resolved `cover` crop viewport in source image coordinates.
#[derive(Debug, Clone, Copy)]
pub struct CoverViewport {
    pub scale: f32,
    pub cx: f32,
    pub cy: f32,
    pub vw: f32,
    pub vh: f32,
}

impl CoverViewport {
    /// Maps a source normalized box `[ymin, xmin, ymax, xmax]` (0..1000) into destination
    /// rectangle pixels (clamped to `[0..dst_w, 0..dst_h]`).
    pub fn map_norm_box(
        &self,
        b: NormBox,
        src_w: u32,
        src_h: u32,
        dst_w: u32,
        dst_h: u32,
    ) -> Option<PixelRect> {
        let sx0 = b.xmin() / 1000.0 * src_w as f32;
        let sx1 = b.xmax() / 1000.0 * src_w as f32;
        let sy0 = b.ymin() / 1000.0 * src_h as f32;
        let sy1 = b.ymax() / 1000.0 * src_h as f32;

        let dx0 = (sx0 - self.cx) * self.scale + dst_w as f32 * 0.5;
        let dx1 = (sx1 - self.cx) * self.scale + dst_w as f32 * 0.5;
        let dy0 = (sy0 - self.cy) * self.scale + dst_h as f32 * 0.5;
        let dy1 = (sy1 - self.cy) * self.scale + dst_h as f32 * 0.5;

        let x0 = dx0.clamp(0.0, dst_w as f32);
        let x1 = dx1.clamp(0.0, dst_w as f32);
        let y0 = dy0.clamp(0.0, dst_h as f32);
        let y1 = dy1.clamp(0.0, dst_h as f32);
        if x1 > x0 + 2.0 && y1 > y0 + 2.0 {
            Some(PixelRect::new(x0, y0, x1, y1))
        } else {
            None
        }
    }
}

/// Solves a `cover` crop viewport that honors requested zoom `z` and normalized pan `px/py`
/// while strictly protecting the union of `subject` AND `text` boxes whenever it can fit.
#[allow(clippy::too_many_arguments)]
pub fn solve_cover_crop(
    src_w: u32,
    src_h: u32,
    dst_w: u32,
    dst_h: u32,
    requested_z: f32,
    px: f32,
    py: f32,
    subject: Option<NormBox>,
    text: Option<NormBox>,
) -> CoverViewport {
    let sw = src_w.max(1) as f32;
    let sh = src_h.max(1) as f32;
    let dw = dst_w.max(1) as f32;
    let dh = dst_h.max(1) as f32;

    let base = (dw / sw).max(dh / sh);
    let mut z = requested_z.max(1.0);
    let protected = union_protected_box(subject, text);

    // Relax zoom down toward 1.0 if requested zoom would clip the protected union (`subject` + `text`).
    if let Some(pb) = protected {
        let prot_w = (pb.xmax() - pb.xmin()) / 1000.0 * sw;
        let prot_h = (pb.ymax() - pb.ymin()) / 1000.0 * sh;
        let max_vw = dw / base;
        let max_vh = dh / base;
        let need_w = prot_w * 1.04;
        let need_h = prot_h * 1.04;
        if need_w > 1.0 && dw / (base * z) < need_w {
            let max_z_w = (max_vw / need_w).max(1.0);
            z = z.min(max_z_w);
        }
        if need_h > 1.0 && dh / (base * z) < need_h {
            let max_z_h = (max_vh / need_h).max(1.0);
            z = z.min(max_z_h);
        }
    }

    let sc = base * z;
    let vw = (dw / sc).min(sw);
    let vh = (dh / sc).min(sh);
    let mx = (sw - vw).max(0.0);
    let my = (sh - vh).max(0.0);

    let (fx, fy) = protected.map(NormBox::center_norm).unwrap_or((0.5, 0.5));
    let base_cx = (fx * sw).clamp(vw * 0.5, sw - vw * 0.5);
    let base_cy = (fy * sh).clamp(vh * 0.5, sh - vh * 0.5);
    let mut cx = (base_cx + px * mx * 0.5).clamp(vw * 0.5, sw - vw * 0.5);
    let mut cy = (base_cy + py * my * 0.5).clamp(vh * 0.5, sh - vh * 0.5);

    // Strictly clamp (cx, cy) so BOTH `subject` and `text` stay completely inside `[cx-vw/2, cx+vw/2] × [cy-vh/2, cy+vh/2]`.
    if let Some(pb) = protected {
        let sx0 = pb.xmin() / 1000.0 * sw;
        let sx1 = pb.xmax() / 1000.0 * sw;
        let sy0 = pb.ymin() / 1000.0 * sh;
        let sy1 = pb.ymax() / 1000.0 * sh;

        let min_cx = (sx1 - vw * 0.5).max(vw * 0.5);
        let max_cx = (sx0 + vw * 0.5).min(sw - vw * 0.5);
        if min_cx <= max_cx {
            cx = cx.clamp(min_cx, max_cx);
        } else {
            cx = ((sx0 + sx1) * 0.5).clamp(vw * 0.5, sw - vw * 0.5);
        }

        let min_cy = (sy1 - vh * 0.5).max(vh * 0.5);
        let max_cy = (sy0 + vh * 0.5).min(sh - vh * 0.5);
        if min_cy <= max_cy {
            cy = cy.clamp(min_cy, max_cy);
        } else {
            cy = ((sy0 + sy1) * 0.5).clamp(vh * 0.5, sh - vh * 0.5);
        }
    }

    CoverViewport {
        scale: sc,
        cx,
        cy,
        vw,
        vh,
    }
}

/// Returns `true` iff the photo's protected region (`union(subject, text)`) fits completely inside
/// a `cover` crop of `(dst_w × dst_h)` without slicing off any part of the subject or intact text.
///
/// Checks against the unzoomed base cover crop (`z=1.0`, since `solve_cover_crop` relaxes zoom
/// down to 1.0 when needed) with a 4% safety margin, AND checks whether `motion` + `transition`
/// max zoom would still fit when strict zoom headroom is desired. If the protected box exceeds
/// what `cover` can show even at `z = 1.0` (e.g. a 60%-wide group photo in a 9:16 frame, or a
/// wide storefront sign / edge-to-edge text + subject), returns `false` so the caller switches
/// to `frame` (for `single`) or contain-fit-in-cell (for `duo` / `stack3`)!
#[allow(clippy::too_many_arguments)]
pub fn protected_fits_cover(
    src_w: u32,
    src_h: u32,
    dst_w: u32,
    dst_h: u32,
    eval_zoom: f32,
    subject: Option<NormBox>,
    text: Option<NormBox>,
) -> bool {
    let Some(pb) = union_protected_box(subject, text) else {
        return true;
    };
    let sw = src_w.max(1) as f32;
    let sh = src_h.max(1) as f32;
    let dw = dst_w.max(1) as f32;
    let dh = dst_h.max(1) as f32;

    let base = (dw / sw).max(dh / sh);
    let sc = base * eval_zoom.max(1.0);
    let vw = (dw / sc).min(sw);
    let vh = (dh / sc).min(sh);

    let prot_w = (pb.xmax() - pb.xmin()) / 1000.0 * sw;
    let prot_h = (pb.ymax() - pb.ymin()) / 1000.0 * sh;

    prot_w <= vw * 0.96 && prot_h <= vh * 0.96
}

/// Returns `true` when a photo MUST switch from `single` `cover` crop to Polaroid `frame` mode
/// so neither `subject` nor `text` is ever cut off during the shot's motion/transition zoom.
pub fn needs_frame_for_boxes(
    src_w: u32,
    src_h: u32,
    motion: MotionKind,
    transition: TransitionKind,
    subject: Option<NormBox>,
    text: Option<NormBox>,
) -> bool {
    if union_protected_box(subject, text).is_none() {
        return false;
    }
    // Check against base cover crop (z=1.0) first: if protected region cannot even fit at z=1.0,
    // cover crop will ALWAYS cut it off -> MUST use frame!
    if !protected_fits_cover(src_w, src_h, FILM_WIDTH, FILM_HEIGHT, 1.0, subject, text) {
        return true;
    }
    // For photos carrying explicit intact `text_box`, also require headroom for the shot's
    // max motion+transition zoom; if zoom would squeeze or clip it, prefer crisp `frame` display.
    if text.and_then(NormBox::sanitized).is_some() {
        let z_max = max_shot_zoom(motion, transition);
        if !protected_fits_cover(src_w, src_h, FILM_WIDTH, FILM_HEIGHT, z_max, subject, text) {
            return true;
        }
    }
    false
}

/// Backwards-compatible wrapper checking whether a photo needs `frame` mode on a 9:16 single shot.
pub fn needs_frame_for_text(
    src_w: u32,
    src_h: u32,
    subject: Option<NormBox>,
    text_box: Option<NormBox>,
) -> bool {
    needs_frame_for_boxes(
        src_w,
        src_h,
        MotionKind::Push,
        TransitionKind::Punch,
        subject,
        text_box,
    )
}

/// Maps a normalized box on a photo rendered in Polaroid `frame` mode onto canvas pixels.
pub fn map_box_in_frame(b: NormBox, src_w: u32, src_h: u32) -> PixelRect {
    let w_ratio = if src_h > src_w { 0.80 } else { 0.94 };
    let card_iw = (FILM_WIDTH as f32 * w_ratio).round();
    let card_ih = (card_iw * (src_h.max(1) as f32 / src_w.max(1) as f32))
        .round()
        .min((FILM_HEIGHT - 180) as f32);
    let scale = 0.95f32;
    let dw = card_iw * scale;
    let dh = card_ih * scale;
    let ox = (FILM_WIDTH as f32 - dw) * 0.5;
    let oy = (FILM_HEIGHT as f32 - dh) * 0.5;
    PixelRect::new(
        ox + b.xmin() / 1000.0 * dw,
        oy + b.ymin() / 1000.0 * dh,
        ox + b.xmax() / 1000.0 * dw,
        oy + b.ymax() / 1000.0 * dh,
    )
}

/// Computes destination rect for contain-fit inside a cell `(cell_w × cell_h)` with `pad` margin,
/// used when a `duo` or `stack3` cell photo cannot fit its protected box under `cover` crop.
pub fn contain_fit_in_cell(
    src_w: u32,
    src_h: u32,
    cell_w: usize,
    cell_h: usize,
    pad: usize,
) -> (usize, usize, usize, usize) {
    let avail_w = cell_w.saturating_sub(2 * pad).max(16) as f32;
    let avail_h = cell_h.saturating_sub(2 * pad).max(16) as f32;
    let sc = (avail_w / src_w.max(1) as f32).min(avail_h / src_h.max(1) as f32);
    let rw = ((src_w as f32 * sc).round() as usize).clamp(16, cell_w);
    let rh = ((src_h as f32 * sc).round() as usize).clamp(16, cell_h);
    let ox = (cell_w.saturating_sub(rw)) / 2;
    let oy = (cell_h.saturating_sub(rh)) / 2;
    (ox, oy, rw, rh)
}

/// Maps a normalized box on a contain-fit cell photo onto full canvas coordinates.
#[allow(clippy::too_many_arguments)]
pub fn map_box_in_contain_cell(
    b: NormBox,
    src_w: u32,
    src_h: u32,
    cell_w: usize,
    cell_h: usize,
    pad: usize,
    cell_oy: usize,
) -> PixelRect {
    let (ox, oy, rw, rh) = contain_fit_in_cell(src_w, src_h, cell_w, cell_h, pad);
    PixelRect::new(
        ox as f32 + b.xmin() / 1000.0 * rw as f32,
        (cell_oy + oy) as f32 + b.ymin() / 1000.0 * rh as f32,
        ox as f32 + b.xmax() / 1000.0 * rw as f32,
        (cell_oy + oy) as f32 + b.ymax() / 1000.0 * rh as f32,
    )
}

#[derive(Debug, Clone, Copy)]
pub struct ResolvedPlacement {
    pub cx: f32,
    pub cy: f32,
    pub text_rect: PixelRect,
    pub deco_center: Option<(f32, f32)>,
    pub deco_rect: Option<PixelRect>,
}

/// Solves safe, non-overlapping placement for a caption and its optional decoration on the
/// `1080×1920` canvas across ALL shots visible during the caption's lifetime so that:
/// 1. Neither text nor decoration ever leaves safe canvas margins `[44..1036, 96..1824]`.
/// 2. Neither overlaps any already-placed concurrent caption or decoration.
/// 3. Both avoid covering EVERY `subject_rect` (especially upper face/head zone) and `text_rect`
///    across all shots shown while this caption is visible (including `duo` & `stack3` cells!).
/// 4. Prefers `empty_rects` and stays close to the slot's default `(pref_cx, pref_cy)`.
#[allow(clippy::too_many_arguments)]
pub fn place_caption_and_deco(
    pref_cx: f32,
    pref_cy: f32,
    text_w: f32,
    text_h: f32,
    deco_size: Option<f32>,
    subject_rects: &[PixelRect],
    text_rects: &[PixelRect],
    empty_rects: &[PixelRect],
    occupied: &[PixelRect],
) -> ResolvedPlacement {
    place_caption_and_deco_ex(
        pref_cx,
        pref_cy,
        text_w,
        text_h,
        deco_size,
        subject_rects,
        &[],
        text_rects,
        &[],
        empty_rects,
        occupied,
    )
}

/// Extended placement solver separating:
/// - `strict_subject_rects`: faces/people/text subjects (strictly avoided)
/// - `soft_subject_rects`: landscape/architecture subjects (lightly discouraged as tie-breaker when
///   allowed to overlap, e.g. big burst words when no clean sky pocket exists)
/// - `photo_text_rects`: actual text/signage detected inside photos (highest avoidance priority —
///   e.g. storefront signs in Stack3 collages)
/// - `structural_avoid_rects`: Polaroid white borders and Duo/Stack3 cell divider strips
#[allow(clippy::too_many_arguments)]
pub fn place_caption_and_deco_ex(
    pref_cx: f32,
    pref_cy: f32,
    text_w: f32,
    text_h: f32,
    deco_size: Option<f32>,
    strict_subject_rects: &[PixelRect],
    soft_subject_rects: &[PixelRect],
    photo_text_rects: &[PixelRect],
    structural_avoid_rects: &[PixelRect],
    empty_rects: &[PixelRect],
    occupied: &[PixelRect],
) -> ResolvedPlacement {
    const SAFE_X0: f32 = 44.0;
    const SAFE_X1: f32 = FILM_WIDTH as f32 - 44.0;
    const SAFE_Y0: f32 = 96.0;
    const SAFE_Y1: f32 = FILM_HEIGHT as f32 - 96.0;

    let half_w = (text_w * 0.5).min((SAFE_X1 - SAFE_X0) * 0.5);
    let half_h = (text_h * 0.5).min((SAFE_Y1 - SAFE_Y0) * 0.5);
    let clamp_cx = |x: f32| x.clamp(SAFE_X0 + half_w, SAFE_X1 - half_w);
    let clamp_cy = |y: f32| y.clamp(SAFE_Y0 + half_h, SAFE_Y1 - half_h);

    let mut candidates: Vec<(f32, f32)> = Vec::with_capacity(112);
    candidates.push((clamp_cx(pref_cx), clamp_cy(pref_cy)));

    for er in empty_rects {
        let ecx = clamp_cx((er.x0 + er.x1) * 0.5);
        let ecy = clamp_cy((er.y0 + er.y1) * 0.5);
        candidates.push((ecx, ecy));
        candidates.push((ecx, clamp_cy(er.y0 + half_h + 12.0)));
        candidates.push((ecx, clamp_cy(er.y1 - half_h - 12.0)));
    }

    // Dense vertical + horizontal scan across safe area so single, multi-cell (`duo`/`stack3`),
    // and multi-shot captions/bubbles always find any clean gap (including left/right side pockets
    // beside a centered subject!) without overlapping obstacles.
    let xs = [
        clamp_cx(pref_cx),
        clamp_cx(540.0),
        clamp_cx(SAFE_X0 + half_w),
        clamp_cx(200.0),
        clamp_cx(320.0),
        clamp_cx(760.0),
        clamp_cx(880.0),
        clamp_cx(SAFE_X1 - half_w),
    ];
    let mut y = SAFE_Y0 + half_h;
    while y <= SAFE_Y1 - half_h + 1.0 {
        let cy = clamp_cy(y);
        for &cx in &xs {
            candidates.push((cx, cy));
        }
        y += 44.0;
    }

    // Explicit escape edges just above, below, left, and right of every obstacle & occupied rect.
    for sr in strict_subject_rects.iter().chain(soft_subject_rects.iter()) {
        let scy = clamp_cy((sr.y0 + sr.y1) * 0.5);
        candidates.push((clamp_cx(pref_cx), clamp_cy(sr.y0 - half_h - 18.0)));
        candidates.push((clamp_cx(pref_cx), clamp_cy(sr.y1 + half_h + 18.0)));
        candidates.push((clamp_cx(540.0), clamp_cy(sr.y0 - half_h - 18.0)));
        candidates.push((clamp_cx(540.0), clamp_cy(sr.y1 + half_h + 18.0)));
        candidates.push((clamp_cx(sr.x0 - half_w - 18.0), scy));
        candidates.push((clamp_cx(sr.x1 + half_w + 18.0), scy));
    }
    for tr in photo_text_rects.iter().chain(structural_avoid_rects.iter()) {
        let tcy = clamp_cy((tr.y0 + tr.y1) * 0.5);
        candidates.push((clamp_cx(pref_cx), clamp_cy(tr.y0 - half_h - 18.0)));
        candidates.push((clamp_cx(pref_cx), clamp_cy(tr.y1 + half_h + 18.0)));
        candidates.push((clamp_cx(540.0), clamp_cy(tr.y0 - half_h - 18.0)));
        candidates.push((clamp_cx(540.0), clamp_cy(tr.y1 + half_h + 18.0)));
        candidates.push((clamp_cx(tr.x0 - half_w - 18.0), tcy));
        candidates.push((clamp_cx(tr.x1 + half_w + 18.0), tcy));
    }
    for occ in occupied {
        let ocy = clamp_cy((occ.y0 + occ.y1) * 0.5);
        candidates.push((clamp_cx(pref_cx), clamp_cy(occ.y0 - half_h - 18.0)));
        candidates.push((clamp_cx(pref_cx), clamp_cy(occ.y1 + half_h + 18.0)));
        candidates.push((clamp_cx(occ.x0 - half_w - 18.0), ocy));
        candidates.push((clamp_cx(occ.x1 + half_w + 18.0), ocy));
    }

    let mut best_pos = candidates[0];
    let mut best_score = f32::INFINITY;

    for &(cx, cy) in &candidates {
        let rect = PixelRect::from_center(cx, cy, text_w, text_h);
        let area = rect.area().max(1.0);
        let mut cost = 0.0f32;

        // Hard penalty: overlapping any already-placed concurrent caption or decoration.
        for occ in occupied {
            let ov = rect.expanded(8.0).intersection_area(*occ);
            if ov > 0.0 {
                cost += 2000.0 + (ov / area) * 4000.0;
            }
        }

        // Strict high penalty: overlapping ANY intact photo text/signage box (highest visual priority!).
        for tr in photo_text_rects {
            let ov = rect.expanded(8.0).intersection_area(*tr);
            if ov > 0.0 {
                cost += 1800.0 + (ov / area) * 3600.0;
            }
        }

        // Structural avoidance: Polaroid white borders & Duo/Stack3 cell divider strips.
        for av in structural_avoid_rects {
            let ov = rect.expanded(6.0).intersection_area(*av);
            if ov > 0.0 {
                cost += 1200.0 + (ov / area) * 2400.0;
            }
        }

        // Very high penalty: overlapping strict subjects (especially upper face/head zone).
        for sr in strict_subject_rects {
            let face_rect = PixelRect::new(sr.x0, sr.y0, sr.x1, sr.y0 + sr.height() * 0.55);
            let ov_face = rect.expanded(6.0).intersection_area(face_rect);
            if ov_face > 0.0 {
                cost += 750.0 + (ov_face / area) * 1500.0;
            }
            let ov_sub = rect.expanded(4.0).intersection_area(*sr);
            if ov_sub > 0.0 {
                cost += 380.0 + (ov_sub / area) * 760.0;
            }
        }

        // Gentle preference against covering soft subjects (landscape/architecture) when clean space exists.
        for sr in soft_subject_rects {
            let ov = rect.intersection_area(*sr);
            if ov > 0.0 {
                cost += 18.0 + (ov / area) * 45.0;
            }
        }

        // Bonus for landing inside clean empty regions (including least-text Stack3 cells).
        let mut empty_bonus = 0.0f32;
        for er in empty_rects {
            empty_bonus = empty_bonus.max(rect.intersection_area(*er) / area);
        }
        cost -= empty_bonus * 48.0;

        // Gentle distance tie-breaker keeping captions close to template anchor when clear.
        let dist = (cx - pref_cx).hypot(cy - pref_cy) / 1000.0;
        cost += dist * 16.0;

        if cost < best_score {
            best_score = cost;
            best_pos = (cx, cy);
        }
    }

    let text_rect_final = PixelRect::from_center(best_pos.0, best_pos.1, text_w, text_h);

    let (deco_center, deco_rect) = if let Some(ds) = deco_size {
        let half_d = ds * 0.5;
        let d_candidates = [
            (
                text_rect_final.x1 + half_d * 0.45,
                text_rect_final.y0 - half_d * 0.35,
            ),
            (
                text_rect_final.x0 - half_d * 0.45,
                text_rect_final.y0 - half_d * 0.35,
            ),
            (
                text_rect_final.x1 + half_d * 0.45,
                text_rect_final.y1 + half_d * 0.25,
            ),
            (
                text_rect_final.x0 - half_d * 0.45,
                text_rect_final.y1 + half_d * 0.25,
            ),
        ];
        let mut best_dc = (
            d_candidates[0].0.clamp(SAFE_X0 + half_d, SAFE_X1 - half_d),
            d_candidates[0].1.clamp(SAFE_Y0 + half_d, SAFE_Y1 - half_d),
        );
        let mut best_dc_cost = f32::INFINITY;
        for (raw_dx, raw_dy) in d_candidates {
            let dx = raw_dx.clamp(SAFE_X0 + half_d, SAFE_X1 - half_d);
            let dy = raw_dy.clamp(SAFE_Y0 + half_d, SAFE_Y1 - half_d);
            let dr = PixelRect::from_center(dx, dy, ds, ds);
            let darea = dr.area().max(1.0);
            let mut cost = (dr.intersection_area(text_rect_final) / darea) * 80.0;
            for occ in occupied {
                let ov = dr.expanded(4.0).intersection_area(*occ);
                if ov > 0.0 {
                    cost += 1200.0 + (ov / darea) * 1800.0;
                }
            }
            for sr in strict_subject_rects {
                let ov = dr.intersection_area(*sr);
                if ov > 0.0 {
                    cost += 350.0 + (ov / darea) * 700.0;
                }
            }
            for tr in photo_text_rects {
                let ov = dr.intersection_area(*tr);
                if ov > 0.0 {
                    cost += 550.0 + (ov / darea) * 1100.0;
                }
            }
            for av in structural_avoid_rects {
                let ov = dr.intersection_area(*av);
                if ov > 0.0 {
                    cost += 400.0 + (ov / darea) * 800.0;
                }
            }
            if cost < best_dc_cost {
                best_dc_cost = cost;
                best_dc = (dx, dy);
            }
        }
        (
            Some(best_dc),
            Some(PixelRect::from_center(best_dc.0, best_dc.1, ds, ds)),
        )
    } else {
        (None, None)
    };

    ResolvedPlacement {
        cx: best_pos.0,
        cy: best_pos.1,
        text_rect: text_rect_final,
        deco_center,
        deco_rect,
    }
}
