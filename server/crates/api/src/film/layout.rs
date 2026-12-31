//! Smart subject-preserving cropping, intact-text automatic frame fallback,
//! saliency heuristic box estimation, and geometric text/decoration avoidance.
use crate::film::schema::{NormBox, PhotoBoxes, FILM_HEIGHT, FILM_WIDTH};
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

    pub fn is_within_bounds(self, min_x: f32, min_y: f32, max_x: f32, max_y: f32) -> bool {
        self.x0 >= min_x && self.y0 >= min_y && self.x1 <= max_x && self.y1 <= max_y
    }
}

/// Heuristic estimation of `subject` and `empty` boxes when AI vision boxes are absent.
/// Uses downsampled color-contrast + edge-gradient saliency (same principle as `ref/render3.py`).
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

    // Estimate spread around centroid for subject bounding box.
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
    let rx = (vx_acc / total_w.max(1e-4)).sqrt().clamp(0.14, 0.30);
    let ry = (vy_acc / total_w.max(1e-4)).sqrt().clamp(0.14, 0.30);
    let subject = NormBox::new(
        ((fcy - ry) * 1000.0).clamp(0.0, 950.0),
        ((fcx - rx) * 1000.0).clamp(0.0, 950.0),
        ((fcy + ry) * 1000.0).clamp(50.0, 1000.0),
        ((fcx + rx) * 1000.0).clamp(50.0, 1000.0),
    );

    // Search low-saliency rectangular windows for the cleanest `empty` region.
    let candidates = [
        [60.0f32, 100.0, 260.0, 900.0], // top band
        [740.0, 100.0, 940.0, 900.0],   // bottom band
        [100.0, 60.0, 320.0, 520.0],    // top-left
        [100.0, 480.0, 320.0, 940.0],   // top-right
        [680.0, 60.0, 900.0, 520.0],    // bottom-left
        [680.0, 480.0, 900.0, 940.0],   // bottom-right
        [400.0, 120.0, 600.0, 880.0],   // mid band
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
        // Penalize overlap with subject box.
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
        text: None,
        empty: Some(best_empty),
    }
}

/// Fills missing or invalid fields in `boxes` using heuristic estimation while keeping valid
/// user/AI-provided boxes intact.
pub fn fill_missing_boxes(img: &RgbImage, boxes: &PhotoBoxes) -> PhotoBoxes {
    let valid_subject = boxes.subject.and_then(NormBox::sanitized);
    let valid_text = boxes.text.and_then(NormBox::sanitized);
    let valid_empty = boxes.empty.and_then(NormBox::sanitized);

    if valid_subject.is_some() && valid_empty.is_some() {
        return PhotoBoxes {
            subject: valid_subject,
            text: valid_text,
            empty: valid_empty,
        };
    }
    let est = estimate_boxes(img);
    PhotoBoxes {
        subject: valid_subject.or(est.subject),
        text: valid_text,
        empty: valid_empty.or(est.empty),
    }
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
/// while guaranteeing that `subject` is NOT cropped off whenever it can fit inside the viewport.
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
) -> CoverViewport {
    let sw = src_w.max(1) as f32;
    let sh = src_h.max(1) as f32;
    let dw = dst_w.max(1) as f32;
    let dh = dst_h.max(1) as f32;

    let base = (dw / sw).max(dh / sh);
    let mut z = requested_z.max(1.0);

    // If a subject box exists and requested zoom would clip it, relax zoom down toward 1.0
    // so the subject fits inside the viewport.
    if let Some(sb) = subject.and_then(NormBox::sanitized) {
        let sub_w = (sb.xmax() - sb.xmin()) / 1000.0 * sw;
        let sub_h = (sb.ymax() - sb.ymin()) / 1000.0 * sh;
        let max_vw = dw / base;
        let max_vh = dh / base;
        let need_w = sub_w * 1.04;
        let need_h = sub_h * 1.04;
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

    let (fx, fy) = subject
        .and_then(NormBox::sanitized)
        .map(NormBox::center_norm)
        .unwrap_or((0.5, 0.5));

    let base_cx = (fx * sw).clamp(vw * 0.5, sw - vw * 0.5);
    let base_cy = (fy * sh).clamp(vh * 0.5, sh - vh * 0.5);
    let mut cx = (base_cx + px * mx * 0.5).clamp(vw * 0.5, sw - vw * 0.5);
    let mut cy = (base_cy + py * my * 0.5).clamp(vh * 0.5, sh - vh * 0.5);

    // Strictly clamp (cx, cy) so `subject` stays inside `[cx - vw/2, cx + vw/2] × [cy - vh/2, cy + vh/2]`.
    if let Some(sb) = subject.and_then(NormBox::sanitized) {
        let sx0 = sb.xmin() / 1000.0 * sw;
        let sx1 = sb.xmax() / 1000.0 * sw;
        let sy0 = sb.ymin() / 1000.0 * sh;
        let sy1 = sb.ymax() / 1000.0 * sh;

        let min_cx = (sx1 - vw * 0.5).max(vw * 0.5);
        let max_cx = (sx0 + vw * 0.5).min(sw - vw * 0.5);
        if min_cx <= max_cx {
            cx = cx.clamp(min_cx, max_cx);
        } else {
            // Subject wider than viewport even at z=1.0: center on subject.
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

/// Checks whether a photo containing an intact `text_box` (sign/poster) cannot fit cleanly inside
/// a vertical 9:16 `cover` crop (alongside `subject_box` if present) and therefore must switch to
/// Polaroid `frame` layout so the entire text remains readable and unclipped.
pub fn needs_frame_for_text(
    src_w: u32,
    src_h: u32,
    subject: Option<NormBox>,
    text_box: Option<NormBox>,
) -> bool {
    let Some(tb) = text_box.and_then(NormBox::sanitized) else {
        return false;
    };
    let sw = src_w.max(1) as f32;
    let sh = src_h.max(1) as f32;
    let dw = FILM_WIDTH as f32;
    let dh = FILM_HEIGHT as f32;

    let base = (dw / sw).max(dh / sh);
    // Evaluate at slight motion zoom (1.06) to guarantee text never clips during subtle motion.
    let vw = (dw / (base * 1.06)).min(sw);
    let vh = (dh / (base * 1.06)).min(sh);

    let tx0 = tb.xmin() / 1000.0 * sw;
    let tx1 = tb.xmax() / 1000.0 * sw;
    let ty0 = tb.ymin() / 1000.0 * sh;
    let ty1 = tb.ymax() / 1000.0 * sh;

    // Union of text_box and subject_box (if any) must fit inside (vw, vh) with 2% safety margin.
    let (ux0, ux1, uy0, uy1) = if let Some(sb) = subject.and_then(NormBox::sanitized) {
        let sx0 = sb.xmin() / 1000.0 * sw;
        let sx1 = sb.xmax() / 1000.0 * sw;
        let sy0 = sb.ymin() / 1000.0 * sh;
        let sy1 = sb.ymax() / 1000.0 * sh;
        (tx0.min(sx0), tx1.max(sx1), ty0.min(sy0), ty1.max(sy1))
    } else {
        (tx0, tx1, ty0, ty1)
    };

    (ux1 - ux0) > vw * 0.96 || (uy1 - uy0) > vh * 0.96
}

/// Maps a normalized box on a photo rendered in Polaroid `frame` mode onto canvas pixels.
pub fn map_box_in_frame(b: NormBox, src_w: u32, src_h: u32) -> PixelRect {
    let w_ratio = if src_h > src_w { 0.80 } else { 0.92 };
    let card_w = FILM_WIDTH as f32 * w_ratio * 0.94;
    let card_h = card_w * (src_h.max(1) as f32 / src_w.max(1) as f32);
    let ox = (FILM_WIDTH as f32 - card_w) * 0.5;
    let oy = (FILM_HEIGHT as f32 - card_h) * 0.5;
    PixelRect::new(
        ox + b.xmin() / 1000.0 * card_w,
        oy + b.ymin() / 1000.0 * card_h,
        ox + b.xmax() / 1000.0 * card_w,
        oy + b.ymax() / 1000.0 * card_h,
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
/// `1080×1920` canvas so that:
/// 1. Neither text nor decoration ever leaves safe canvas margins `[44..1036, 96..1824]`.
/// 2. Neither overlaps any already-placed concurrent caption or decoration.
/// 3. Both avoid covering `subject_rect` (especially the upper face/head half) and `text_rect`.
/// 4. Prefers `empty_rect` and stays close to the slot's default `(pref_cx, pref_cy)`.
#[allow(clippy::too_many_arguments)]
pub fn place_caption_and_deco(
    pref_cx: f32,
    pref_cy: f32,
    text_w: f32,
    text_h: f32,
    deco_size: Option<f32>,
    subject_rect: Option<PixelRect>,
    text_rect: Option<PixelRect>,
    empty_rect: Option<PixelRect>,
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

    let mut candidates: Vec<(f32, f32)> = vec![
        (clamp_cx(pref_cx), clamp_cy(pref_cy)),
        (clamp_cx(pref_cx), clamp_cy(1560.0)),
        (clamp_cx(pref_cx), clamp_cy(1660.0)),
        (clamp_cx(pref_cx), clamp_cy(280.0)),
        (clamp_cx(pref_cx), clamp_cy(400.0)),
        (clamp_cx(pref_cx), clamp_cy(1400.0)),
        (clamp_cx(pref_cx), clamp_cy(560.0)),
        (clamp_cx(pref_cx), clamp_cy(1240.0)),
        (clamp_cx(pref_cx), clamp_cy(960.0)),
        (clamp_cx(320.0), clamp_cy(360.0)),
        (clamp_cx(760.0), clamp_cy(360.0)),
        (clamp_cx(320.0), clamp_cy(1580.0)),
        (clamp_cx(760.0), clamp_cy(1580.0)),
    ];

    if let Some(er) = empty_rect {
        let ecx = clamp_cx((er.x0 + er.x1) * 0.5);
        let ecy = clamp_cy((er.y0 + er.y1) * 0.5);
        candidates.insert(1, (ecx, ecy));
        candidates.push((ecx, clamp_cy(er.y0 + half_h + 12.0)));
        candidates.push((ecx, clamp_cy(er.y1 - half_h - 12.0)));
    }

    // Also add vertical offsets directly above/below subject and occupied rects for clean escape.
    if let Some(sr) = subject_rect {
        candidates.push((clamp_cx(pref_cx), clamp_cy(sr.y1 + half_h + 32.0)));
        candidates.push((clamp_cx(pref_cx), clamp_cy(sr.y0 - half_h - 32.0)));
    }
    for occ in occupied {
        candidates.push((clamp_cx(pref_cx), clamp_cy(occ.y1 + half_h + 24.0)));
        candidates.push((clamp_cx(pref_cx), clamp_cy(occ.y0 - half_h - 24.0)));
    }

    // Upper 45% of subject box is treated as high-priority face/head zone.
    let face_rect =
        subject_rect.map(|sr| PixelRect::new(sr.x0, sr.y0, sr.x1, sr.y0 + sr.height() * 0.45));

    let mut best_pos = candidates[0];
    let mut best_score = f32::INFINITY;

    for &(cx, cy) in &candidates {
        let rect = PixelRect::from_center(cx, cy, text_w, text_h);
        let area = rect.area().max(1.0);
        let mut cost = 0.0f32;

        // Hard penalty: overlapping any already-placed caption or decoration.
        for occ in occupied {
            let ov = rect.expanded(8.0).intersection_area(*occ);
            if ov > 0.0 {
                cost += 1000.0 + (ov / area) * 2000.0;
            }
        }

        // High penalty: overlapping subject (especially upper face zone).
        if let Some(fr) = face_rect {
            let ov = rect.intersection_area(fr);
            if ov > 0.0 {
                cost += 350.0 + (ov / area) * 600.0;
            }
        }
        if let Some(sr) = subject_rect {
            let ov = rect.intersection_area(sr);
            if ov > 0.0 {
                cost += 120.0 + (ov / area) * 260.0;
            }
        }

        // High penalty: overlapping photo's intact text box.
        if let Some(tr) = text_rect {
            let ov = rect.intersection_area(tr);
            if ov > 0.0 {
                cost += 220.0 + (ov / area) * 400.0;
            }
        }

        // Bonus for landing inside empty_rect.
        if let Some(er) = empty_rect {
            let ov = rect.intersection_area(er) / area;
            cost -= ov * 24.0;
        }

        // Small distance tie-breaker keeping captions close to template anchor when clear.
        let dist = ((cx - pref_cx).hypot(cy - pref_cy)) / 1000.0;
        cost += dist * 18.0;

        if cost < best_score {
            best_score = cost;
            best_pos = (cx, cy);
        }
    }

    let text_rect_final = PixelRect::from_center(best_pos.0, best_pos.1, text_w, text_h);

    // Place optional decoration on the cleanest corner around `text_rect_final`.
    let (deco_center, deco_rect) = if let Some(ds) = deco_size {
        let half_d = ds * 0.5;
        let d_candidates = [
            (
                text_rect_final.x1 + half_d * 0.45,
                text_rect_final.y0 - half_d * 0.35,
            ), // top-right
            (
                text_rect_final.x0 - half_d * 0.45,
                text_rect_final.y0 - half_d * 0.35,
            ), // top-left
            (
                text_rect_final.x1 + half_d * 0.45,
                text_rect_final.y1 + half_d * 0.25,
            ), // bottom-right
            (
                text_rect_final.x0 - half_d * 0.45,
                text_rect_final.y1 + half_d * 0.25,
            ), // bottom-left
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
            let mut cost = 0.0f32;
            // Avoid overlapping own text body too heavily.
            cost += (dr.intersection_area(text_rect_final) / darea) * 80.0;
            for occ in occupied {
                let ov = dr.expanded(4.0).intersection_area(*occ);
                if ov > 0.0 {
                    cost += 1000.0 + (ov / darea) * 1500.0;
                }
            }
            if let Some(sr) = subject_rect {
                let ov = dr.intersection_area(sr);
                if ov > 0.0 {
                    cost += 150.0 + (ov / darea) * 300.0;
                }
            }
            if let Some(tr) = text_rect {
                let ov = dr.intersection_area(tr);
                if ov > 0.0 {
                    cost += 200.0 + (ov / darea) * 300.0;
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
