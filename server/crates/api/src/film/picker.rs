//! Rule-based (AI-free) photo scoring, deduplication (embeddings or dHash+color histogram),
//! chronological stratification, adjacent-similarity avoidance, and reproducible seed selection.
use crate::film::schema::{
    FilmTemplate, MusicTrack, PhotoBoxes, PlanCaption, PlanPhoto, PlanShot, ReusedPhotoNote,
    FILM_FPS, MIN_PHOTOS_REQUIRED,
};
use image::{imageops::FilterType, RgbImage};
use rand::{rngs::StdRng, Rng, SeedableRng};

/// Returns the configured local wall-clock timezone offset in seconds (default UTC+8 = +28800s,
/// overridable via `DRIVEHUB_FILM_TZ_OFFSET_MINS`) for converting UTC timestamps such as
/// filesystem `modified_unix` into shooting-location wall-clock seconds.
pub fn local_tz_offset_secs() -> i64 {
    std::env::var("DRIVEHUB_FILM_TZ_OFFSET_MINS")
        .ok()
        .and_then(|v| v.trim().parse::<i64>().ok())
        .map(|mins| mins.clamp(-12 * 60, 14 * 60) * 60)
        .unwrap_or(8 * 3600)
}

/// Converts a UTC Unix timestamp (e.g. file mtime) into local wall-clock seconds.
pub fn utc_to_local_wall_clock(utc_ts: i64) -> i64 {
    utc_ts.saturating_add(local_tz_offset_secs())
}

/// Converts civil date `(year, month 1..=12, day 1..=31)` to Unix midnight seconds.
pub fn ymd_to_unix(y: i32, m: u32, d: u32) -> i64 {
    let y = y as i64 - i64::from(m <= 2);
    let era = y.div_euclid(400);
    let yoe = (y - era * 400) as u64;
    let m = m as u64;
    let d = d as u64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    (era * 146_097 + doe as i64 - 719_468) * 86_400
}

/// Daylight/dusk/nighttime bucket derived from shooting-location wall-clock time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DayNightPhase {
    Day,
    Dusk,
    Night,
    Unknown,
}

/// Bright / dark luminance thresholds for refining dusk (17:00–19:30) photos:
/// - Summer 18:xx photos that are still bright daylight (`luma >= 0.44`) are classified as `Day`
///   so they never land after night scenes or mix into night collages.
/// - Winter 17:xx photos that are already dark (`luma <= 0.24`) are classified as `Night`.
pub const DUSK_BRIGHT_DAY_LUMA: f32 = 0.44;
pub const DUSK_DARK_NIGHT_LUMA: f32 = 0.24;

/// Estimates mean perceived luminance in `[0.0, 1.0]` from an `AnalyzedPhoto`'s 24-bin RGB
/// histogram (`[R0..R7, G0..G7, B0..B7]`). Returns `None` for zeroed/uninitialized histograms.
pub fn estimate_luma_from_hist(hist: &[f32; 24]) -> Option<f32> {
    let channel_mean = |slice: &[f32]| -> Option<f32> {
        let mut sum_w = 0.0f32;
        let mut sum_v = 0.0f32;
        for (bin, &w) in slice.iter().enumerate() {
            if w > 0.0 && w.is_finite() {
                let center = (bin as f32 + 0.5) / 8.0;
                sum_w += w;
                sum_v += w * center;
            }
        }
        if sum_w > 1e-6 {
            Some(sum_v / sum_w)
        } else {
            None
        }
    };
    let r = channel_mean(&hist[0..8])?;
    let g = channel_mean(&hist[8..16])?;
    let b = channel_mean(&hist[16..24])?;
    Some((0.299 * r + 0.587 * g + 0.114 * b).clamp(0.0, 1.0))
}

/// Classifies a wall-clock timestamp into `Day` (05:00–17:00), `Dusk` (17:00–19:30),
/// `Night` (19:30–05:00), or `Unknown` (missing/invalid timestamp).
pub fn classify_day_night(wall_clock_ts: Option<i64>) -> DayNightPhase {
    classify_day_night_with_luma(wall_clock_ts, None)
}

/// Brightness-aware day/dusk/night classification: in the 17:00–19:30 transition window,
/// combines photo luminance with shooting time so bright summer 18:xx photos stay `Day`
/// and dark winter 17:xx photos become `Night`.
pub fn classify_day_night_with_luma(
    wall_clock_ts: Option<i64>,
    avg_luma: Option<f32>,
) -> DayNightPhase {
    let Some(t) = wall_clock_ts.filter(|&x| x > 946_684_800) else {
        return DayNightPhase::Unknown;
    };
    let sec = t.rem_euclid(86_400);
    if (5 * 3600..17 * 3600).contains(&sec) {
        DayNightPhase::Day
    } else if (17 * 3600..(19 * 3600 + 1800)).contains(&sec) {
        if let Some(luma) = avg_luma.filter(|v| v.is_finite()) {
            if luma >= DUSK_BRIGHT_DAY_LUMA {
                return DayNightPhase::Day;
            }
            if luma <= DUSK_DARK_NIGHT_LUMA {
                return DayNightPhase::Night;
            }
        }
        DayNightPhase::Dusk
    } else {
        DayNightPhase::Night
    }
}

/// Classifies an `AnalyzedPhoto` using both its wall-clock timestamp and histogram luminance.
pub fn classify_candidate_day_night(c: &AnalyzedPhoto) -> DayNightPhase {
    classify_day_night_with_luma(
        c.taken_at.or(c.modified_unix),
        estimate_luma_from_hist(&c.color_hist),
    )
}

/// Analyzed candidate photo ready for rule-based selection.
/// Both `taken_at` and `modified_unix` are stored in shooting-location wall-clock seconds.
#[derive(Debug, Clone)]
pub struct AnalyzedPhoto {
    pub path: String,
    pub taken_at: Option<i64>,
    pub modified_unix: Option<i64>,
    pub width: u32,
    pub height: u32,
    pub quality_score: f32,
    pub dhash: u64,
    pub color_hist: [f32; 24],
    pub embedding: Option<Vec<f32>>,
    pub boxes: PhotoBoxes,
    pub force_frame: bool,
    pub featured: bool,
    pub text_hint: String,
}

impl AnalyzedPhoto {
    pub fn sort_time(&self) -> i64 {
        self.taken_at.or(self.modified_unix).unwrap_or(0)
    }

    pub fn is_landscape(&self) -> bool {
        self.width > self.height
    }
}

/// Computes visual quality score (0..~1.2), 64-bit dHash, and 24-bin L2-normalized RGB histogram
/// on a downsampled thumbnail so scoring stays fast and low-memory.
pub fn analyze_image_features(
    img: &RgbImage,
    featured: bool,
    text_hint: &str,
) -> (f32, u64, [f32; 24]) {
    // Downsample to max 256px on long edge for deterministic, fast scoring.
    let (w, h) = img.dimensions();
    let max_e = w.max(h).max(1);
    let small = if max_e > 256 {
        let scale = 256.0 / max_e as f32;
        let nw = ((w as f32 * scale).round() as u32).max(16);
        let nh = ((h as f32 * scale).round() as u32).max(16);
        image::imageops::resize(img, nw, nh, FilterType::Triangle)
    } else {
        img.clone()
    };

    let (sw, sh) = small.dimensions();
    let n = (sw * sh).max(1) as f32;
    let mut gray = vec![0.0f32; (sw * sh) as usize];
    let mut hist = [0.0f32; 24];

    let mut sum_g = 0.0f64;
    let mut sum_g2 = 0.0f64;
    let mut sum_rg = 0.0f64;
    let mut sum_rg2 = 0.0f64;
    let mut sum_yb = 0.0f64;
    let mut sum_yb2 = 0.0f64;
    let mut dark_px = 0usize;
    let mut bright_px = 0usize;

    for (idx, p) in small.pixels().enumerate() {
        let r = p[0] as f32 / 255.0;
        let g = p[1] as f32 / 255.0;
        let b = p[2] as f32 / 255.0;
        let luma = (r + g + b) / 3.0;
        gray[idx] = luma;

        let lg = luma as f64;
        sum_g += lg;
        sum_g2 += lg * lg;
        if luma < 0.04 {
            dark_px += 1;
        } else if luma > 0.96 {
            bright_px += 1;
        }

        let rg = (r - g) as f64;
        let yb = (0.5 * (r + g) - b) as f64;
        sum_rg += rg;
        sum_rg2 += rg * rg;
        sum_yb += yb;
        sum_yb2 += yb * yb;

        hist[((p[0] as usize) >> 5).min(7)] += 1.0;
        hist[8 + ((p[1] as usize) >> 5).min(7)] += 1.0;
        hist[16 + ((p[2] as usize) >> 5).min(7)] += 1.0;
    }

    // L2 normalize histogram.
    let hnorm: f32 = hist.iter().map(|v| v * v).sum::<f32>().sqrt();
    if hnorm > 1e-6 {
        for v in &mut hist {
            *v /= hnorm;
        }
    }

    // Laplacian sharpness (97th percentile) + detail fraction, matching `ref/pick.py`.
    let mut laps = Vec::with_capacity((sw.saturating_sub(2) * sh.saturating_sub(2)) as usize);
    let mut detail_cnt = 0usize;
    if sw >= 3 && sh >= 3 {
        for y in 1..(sh - 1) {
            let row = (y * sw) as usize;
            let up = ((y - 1) * sw) as usize;
            let dn = ((y + 1) * sw) as usize;
            for x in 1..(sw - 1) {
                let xi = x as usize;
                let v = (4.0 * gray[row + xi]
                    - gray[up + xi]
                    - gray[dn + xi]
                    - gray[row + xi - 1]
                    - gray[row + xi + 1])
                    .abs();
                if v > 0.03 {
                    detail_cnt += 1;
                }
                laps.push(v);
            }
        }
    }
    let sharp = if laps.is_empty() {
        0.0f32
    } else {
        laps.sort_unstable_by(|a, b| a.total_cmp(b));
        let p97 = ((laps.len() as f32 * 0.97) as usize).min(laps.len() - 1);
        laps[p97]
    };
    let detail = if laps.is_empty() {
        0.0f32
    } else {
        detail_cnt as f32 / laps.len() as f32
    };

    let mean_g = sum_g / n as f64;
    let con = (sum_g2 / n as f64 - mean_g * mean_g).max(0.0).sqrt() as f32;
    let mean_rg = sum_rg / n as f64;
    let mean_yb = sum_yb / n as f64;
    let std_rg = (sum_rg2 / n as f64 - mean_rg * mean_rg).max(0.0).sqrt();
    let std_yb = (sum_yb2 / n as f64 - mean_yb * mean_yb).max(0.0).sqrt();
    let col = (std_rg.hypot(std_yb) + 0.3 * mean_rg.hypot(mean_yb)) as f32;

    let mut score = 0.22 * (sharp / 0.35).min(1.0)
        + 0.30 * (col / 0.25).min(1.0)
        + 0.22 * (con / 0.25).min(1.0)
        + 0.20 * (detail / 0.06).min(1.0);

    // Penalize severely under- or over-exposed images.
    let extreme = (dark_px + bright_px) as f32 / n;
    if extreme > 0.70 {
        score *= (1.0 - (extreme - 0.70)).max(0.35);
    }

    // Optional lightweight bonus from existing metadata (works fine when empty).
    if featured {
        score += 0.12;
    }
    if !text_hint.is_empty() {
        const PEOPLE: &[&str] = &["人像", "人物", "背影", "独行", "身影", "合照", "微笑"];
        const LIGHT: &[&str] = &["夕阳", "余晖", "逆光", "黄昏", "霓虹", "日落", "金色"];
        if PEOPLE.iter().any(|k| text_hint.contains(k)) {
            score += 0.12;
        }
        if LIGHT.iter().any(|k| text_hint.contains(k)) {
            score += 0.05;
        }
    }

    // 64-bit difference hash (9x8 grayscale).
    let tiny = image::imageops::resize(&small, 9, 8, FilterType::Triangle);
    let mut dhash = 0u64;
    let mut bit = 0u32;
    for y in 0..8 {
        for x in 0..8 {
            let p0 = tiny.get_pixel(x, y);
            let p1 = tiny.get_pixel(x + 1, y);
            let g0 = p0[0] as u32 * 299 + p0[1] as u32 * 587 + p0[2] as u32 * 114;
            let g1 = p1[0] as u32 * 299 + p1[1] as u32 * 587 + p1[2] as u32 * 114;
            if g0 > g1 {
                dhash |= 1u64 << bit;
            }
            bit += 1;
        }
    }

    (score, dhash, hist)
}

/// Decodes a little-endian f32 embedding blob (from `photo_embeddings.vector`) and L2-normalizes it.
pub fn decode_embedding_blob(raw: &[u8]) -> Option<Vec<f32>> {
    if raw.len() < 16 || !raw.len().is_multiple_of(4) {
        return None;
    }
    let mut v: Vec<f32> = raw
        .as_chunks::<4>()
        .0
        .iter()
        .map(|c| f32::from_le_bytes(*c))
        .collect();
    let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if !norm.is_finite() || norm <= 1e-6 {
        return None;
    }
    for x in &mut v {
        *x /= norm;
    }
    Some(v)
}

/// Computes visual similarity in `[0.0, 1.0]` between two photos using embeddings when both
/// have matching vectors, falling back to perceptual dHash + RGB color histogram otherwise.
pub fn photo_similarity(a: &AnalyzedPhoto, b: &AnalyzedPhoto) -> f32 {
    if let (Some(va), Some(vb)) = (&a.embedding, &b.embedding) {
        if va.len() == vb.len() && !va.is_empty() {
            let dot: f32 = va.iter().zip(vb.iter()).map(|(x, y)| x * y).sum();
            return dot.clamp(0.0, 1.0);
        }
    }
    let hamming = (a.dhash ^ b.dhash).count_ones() as f32;
    let hash_sim = (1.0 - hamming / 64.0).clamp(0.0, 1.0);
    let hist_sim: f32 = a
        .color_hist
        .iter()
        .zip(b.color_hist.iter())
        .map(|(x, y)| x * y)
        .sum::<f32>()
        .clamp(0.0, 1.0);
    (0.55 * hash_sim + 0.45 * hist_sim).clamp(0.0, 1.0)
}

pub struct PickerOutput {
    pub plan: crate::film::schema::FilmPlan,
}

/// Selects and orders photos for `template` and `music`, respecting:
/// - minimum 20 valid photos gate
/// - quality score + chronological stratification + embedding/dHash deduplication
/// - template-driven reuse rule (zero reuse when `valid >= unique_slots`; non-adjacent high-score
///   reuse recorded in `reused_photos` only when `20 <= valid < unique_slots`)
/// - intentional `rewind` shots never counted in `reused_photos`
/// - reproducible variation via `seed`
pub fn build_rule_plan(
    candidates: &[AnalyzedPhoto],
    template: &FilmTemplate,
    music: &MusicTrack,
    seed: u64,
    skipped_corrupt: Vec<String>,
    explicit_order: bool,
) -> Result<PickerOutput, String> {
    if candidates.len() < MIN_PHOTOS_REQUIRED {
        let missing = MIN_PHOTOS_REQUIRED - candidates.len();
        return Err(format!(
            "照片数量不足：当前仅找到 {} 张有效照片，一键成片至少需要 {} 张（还差 {} 张）",
            candidates.len(),
            MIN_PHOTOS_REQUIRED,
            missing
        ));
    }

    let unique_slots = template.unique_photo_slots();
    let mut rng = StdRng::seed_from_u64(seed);

    // 1. Choose base distinct photos (up to `unique_slots`).
    let selected_indices: Vec<usize> = if explicit_order {
        let take = unique_slots.min(candidates.len());
        (0..take).collect()
    } else {
        select_diverse_stratified(candidates, unique_slots, &mut rng)
    };

    // 2. Order selected photos chronologically while breaking adjacent near-duplicates.
    let mut ordered_indices = if explicit_order {
        selected_indices
    } else {
        order_with_adjacent_diversity(candidates, selected_indices, &mut rng)
    };

    // 3. Build compact `plan.photos` table (distinct photos used).
    let mut plan_photos: Vec<PlanPhoto> = Vec::with_capacity(ordered_indices.len());
    let mut cand_to_plan: std::collections::HashMap<usize, usize> =
        std::collections::HashMap::new();
    for &ci in &ordered_indices {
        if let std::collections::hash_map::Entry::Vacant(e) = cand_to_plan.entry(ci) {
            let p = &candidates[ci];
            let pidx = plan_photos.len();
            plan_photos.push(PlanPhoto {
                path: p.path.clone(),
                taken_at: p.taken_at.or(p.modified_unix),
                width: p.width,
                height: p.height,
                quality_score: p.quality_score,
                boxes: p.boxes.clone(),
                force_frame: p.force_frame,
            });
            e.insert(pidx);
        }
    }

    // Map ordered candidate indices -> plan photo indices.
    let mut base_sequence: Vec<usize> = ordered_indices
        .drain(..)
        .map(|ci| cand_to_plan[&ci])
        .collect();

    // 4. Template-driven non-adjacent reuse ONLY when `20 <= distinct < unique_slots`.
    let mut reused_photos: Vec<ReusedPhotoNote> = Vec::new();
    let distinct_count = base_sequence.len();
    if distinct_count < unique_slots {
        // Rank distinct photos by quality score (+ slight seed jitter) for high-score reuse.
        let mut ranked: Vec<(usize, f32)> = (0..plan_photos.len())
            .map(|idx| {
                (
                    idx,
                    plan_photos[idx].quality_score + rng.gen_range(-0.04..0.04),
                )
            })
            .collect();
        ranked.sort_by(|a, b| b.1.total_cmp(&a.1));

        let extra_needed = unique_slots - distinct_count;
        let mut rank_cursor = 0usize;
        for _ in 0..extra_needed {
            let last_idx = base_sequence.last().copied();
            let second_last = if base_sequence.len() >= 2 {
                Some(base_sequence[base_sequence.len() - 2])
            } else {
                None
            };
            // Pick highest-scoring photo not equal to previous 2 slots.
            let mut chosen = ranked[rank_cursor % ranked.len()].0;
            for step in 0..ranked.len() {
                let cand = ranked[(rank_cursor + step) % ranked.len()].0;
                if Some(cand) != last_idx && Some(cand) != second_last {
                    chosen = cand;
                    rank_cursor = (rank_cursor + step + 1) % ranked.len();
                    break;
                }
            }
            base_sequence.push(chosen);
        }
        // Spread reused items away from their original positions so they are never adjacent.
        ensure_non_adjacent_sequence(&mut base_sequence);
    }

    // 4b. Prefer placing photos whose protected subject/text cannot fit in Duo/Stack3 cells
    // into nearby same-phase Single/Frame slots (or spare fitting candidates) without breaking
    // Day -> Night chronological progression, then enforce strict Day -> Night and collage-purity
    // invariants (matching `check_director_day_night_order`).
    if !explicit_order {
        swap_unfit_multi_cell_photos(template, candidates, &mut plan_photos, &mut base_sequence);
        enforce_rule_day_night_order(template, candidates, &mut plan_photos, &mut base_sequence);
        // Compact `plan_photos` so any photo substituted out during multi-cell/day-night repair
        // is not left orphaned in `plan.photos`.
        let mut remap: std::collections::HashMap<usize, usize> = std::collections::HashMap::new();
        let mut compact_photos: Vec<PlanPhoto> = Vec::with_capacity(plan_photos.len());
        for pidx in &mut base_sequence {
            let new_idx = *remap.entry(*pidx).or_insert_with(|| {
                let id = compact_photos.len();
                compact_photos.push(plan_photos[*pidx].clone());
                id
            });
            *pidx = new_idx;
        }
        plan_photos = compact_photos;
    }

    // Track which photo index has already been assigned to a non-rewind shot so we accurately
    // log every non-rewind reuse in `reused_photos` (and zero entries when distinct >= unique_slots).
    let mut seen_in_non_rewind: std::collections::HashSet<usize> = std::collections::HashSet::new();

    // 5. Assign photos to template shots and map beat timings onto `music.beats`.
    let mut cursor = 0usize;
    let mut beat_pos = 0.0f64;
    let mut shots: Vec<PlanShot> = Vec::with_capacity(template.shots.len());
    let mut rewind_pool: Vec<usize> = Vec::new();
    let mut rewind_cursor = 0usize;

    let beat0_time = music.time_at_beat(0.0).max(0.0);

    for (shot_idx, tshot) in template.shots.iter().enumerate() {
        let start_beat = beat_pos;
        let end_beat = beat_pos + tshot.beats;
        beat_pos = end_beat;

        let start_secs = (music.time_at_beat(start_beat) - beat0_time).max(0.0);
        let end_secs =
            (music.time_at_beat(end_beat) - beat0_time).max(start_secs + 1.0 / FILM_FPS as f64);
        let start_frame = (start_secs * FILM_FPS as f64).round() as u32;
        let end_frame = ((end_secs * FILM_FPS as f64).round() as u32).max(start_frame + 1);

        let photo_indices: Vec<usize> = if tshot.rewind {
            if rewind_pool.is_empty() {
                // Mirror prototype `render3.py`: earlier non-rewind highlights in reverse,
                // ensuring the first rewind shot is NOT the same photo as the shot right before it.
                let prev_photo = shots.last().and_then(|s| s.photo_indices.last().copied());
                let mut pool: Vec<usize> = shots
                    .iter()
                    .filter(|s| !s.rewind)
                    .flat_map(|s| s.photo_indices.iter().copied())
                    .collect();
                pool.reverse();
                if pool.is_empty() {
                    pool.push(0);
                } else if let Some(prev) = prev_photo {
                    if pool[0] == prev {
                        if let Some(pos) = pool.iter().position(|&x| x != prev) {
                            pool.swap(0, pos);
                        }
                    }
                }
                rewind_pool = pool;
            }
            let mut out = Vec::with_capacity(tshot.photos);
            for _ in 0..tshot.photos {
                let p = rewind_pool[rewind_cursor % rewind_pool.len()];
                rewind_cursor += 1;
                out.push(p);
            }
            out
        } else {
            let mut out = Vec::with_capacity(tshot.photos);
            for _ in 0..tshot.photos {
                let pidx = base_sequence[cursor.min(base_sequence.len() - 1)];
                cursor += 1;
                if !seen_in_non_rewind.insert(pidx) {
                    reused_photos.push(ReusedPhotoNote {
                        photo_path: plan_photos[pidx].path.clone(),
                        shot_index: shot_idx,
                        reason: format!(
                            "有效照片数（{}）少于模板不重复槽位数（{}），按高画质分非相邻复用",
                            distinct_count, unique_slots
                        ),
                    });
                }
                out.push(pidx);
            }
            out
        };

        // Effective frame mode: explicit Frame layout, OR auto-switch ANY single shot (including
        // rewind shots, matching `render3.py`) when strictly-protected subject (`Person`/`Text`/unspecified)
        // or intact `text` box cannot fit cover crop. Large `Architecture`/`Landscape`/`Object` boxes
        // are allowed to cover-crop around their center.
        let framed = tshot.layout == crate::film::schema::LayoutKind::Frame
            || (tshot.layout == crate::film::schema::LayoutKind::Single
                && photo_indices.first().is_some_and(|&pi| {
                    let p = &plan_photos[pi];
                    p.force_frame
                        || crate::film::layout::needs_frame_for_photo_boxes(
                            p.width,
                            p.height,
                            tshot.motion,
                            tshot.transition,
                            &p.boxes,
                        )
                }));

        shots.push(PlanShot {
            index: shot_idx,
            section: tshot.section,
            layout: tshot.layout,
            photo_indices,
            start_beat,
            end_beat,
            start_secs,
            end_secs,
            start_frame,
            end_frame,
            transition: tshot.transition,
            motion: tshot.motion,
            beat_pulse: tshot.beat_pulse,
            rewind: tshot.rewind,
            framed,
        });
    }

    // Cap auto-framed single shots on fast-beat templates (BPM >= 110) to <= 1/4 of non-rewind
    // shots unless photos genuinely carry explicit intact `text` boxes or strict `Person` boxes
    // (group photos / storefront signs) that physically cannot fit cover crop.
    cap_fast_template_frames(template, &plan_photos, &mut shots);

    // Ensure contiguous frame boundaries (`shots[k].end_frame == shots[k+1].start_frame`).
    for k in 0..shots.len().saturating_sub(1) {
        let next_start = shots[k + 1].start_frame;
        shots[k].end_frame = next_start.max(shots[k].start_frame + 1);
    }

    let total_frames = shots.last().map(|s| s.end_frame).unwrap_or(FILM_FPS * 30);
    let duration_secs = total_frames as f64 / FILM_FPS as f64;

    // Derive date label from earliest selected photo's timestamp.
    let date_label = format_date_label(&plan_photos);

    // 6. Map caption slots onto the music beat timeline.
    let captions: Vec<PlanCaption> = template
        .caption_slots
        .iter()
        .map(|slot| {
            let start_secs = (music.time_at_beat(slot.start_beat) - beat0_time).max(0.0);
            let end_secs = (music.time_at_beat(slot.end_beat) - beat0_time)
                .min(duration_secs)
                .max(start_secs + 0.25);
            let text = if slot.default_text == "{DATE}" {
                date_label.clone()
            } else {
                slot.default_text.clone()
            };
            PlanCaption {
                id: slot.id.clone(),
                text,
                style: slot.style,
                color: slot.color,
                deco: slot.deco,
                start_beat: slot.start_beat,
                end_beat: slot.end_beat,
                start_secs,
                end_secs,
                anchor_x: slot.anchor_x,
                anchor_y: slot.anchor_y,
                font_size: slot.font_size,
                tilt_deg: slot.tilt_deg,
                max_width: slot.max_width,
                stagger_speed: slot.stagger_speed,
                is_side_note: slot.is_side_note,
            }
        })
        .collect();

    let candidate_boxes: std::collections::HashMap<String, PhotoBoxes> = candidates
        .iter()
        .filter(|c| c.boxes.subject.is_some() || c.boxes.text.is_some() || c.boxes.empty.is_some())
        .map(|c| (c.path.clone(), c.boxes.clone()))
        .collect();

    Ok(PickerOutput {
        plan: crate::film::schema::FilmPlan {
            schema_version: crate::film::schema::FILM_SCHEMA_VERSION,
            seed,
            template_id: template.id.clone(),
            template: template.clone(),
            music_id: music.id.clone(),
            music_bpm: music.bpm,
            music_is_test: music.is_test,
            music_beat0_secs: beat0_time,
            total_frames,
            duration_secs,
            date_label,
            photos: plan_photos,
            candidate_paths: candidates.iter().map(|c| c.path.clone()).collect(),
            candidate_boxes,
            explicit_order,
            shots,
            captions,
            reused_photos,
            skipped_corrupt_photos: skipped_corrupt,
            ai_meta: None,
        },
    })
}

/// Checks that non-rewind rule-picked shots obey the exact same Day -> Night and collage-purity
/// rules as `check_director_day_night_order`:
/// 1. Once a `Night` photo appears, no subsequent non-rewind shot may contain a `Day` photo.
/// 2. No non-rewind collage (`Duo` / `Stack3`, `photos >= 2`) may mix `Day` and `Night` photos.
///
/// Intentional `rewind` shots are exempt.
pub fn check_rule_day_night_order(
    template: &FilmTemplate,
    plan_photos: &[PlanPhoto],
    seq: &[usize],
) -> Vec<String> {
    let empty_luma = std::collections::HashMap::new();
    check_rule_day_night_order_with_luma(template, plan_photos, seq, &empty_luma)
}

fn check_rule_day_night_order_with_luma(
    template: &FilmTemplate,
    plan_photos: &[PlanPhoto],
    seq: &[usize],
    luma_by_path: &std::collections::HashMap<&str, f32>,
) -> Vec<String> {
    let mut errs = Vec::new();
    let mut cursor = 0usize;
    let mut entered_night = false;

    for (shot_idx, shot) in template.shots.iter().enumerate() {
        if shot.rewind {
            continue;
        }
        let end = (cursor + shot.photos).min(seq.len());
        let slice = &seq[cursor..end];
        cursor = end;
        if slice.is_empty() {
            continue;
        }
        let mut has_day = false;
        let mut has_night = false;
        for &pidx in slice {
            if let Some(p) = plan_photos.get(pidx) {
                match classify_day_night_with_luma(
                    p.taken_at,
                    luma_by_path.get(p.path.as_str()).copied(),
                ) {
                    DayNightPhase::Day => has_day = true,
                    DayNightPhase::Night => has_night = true,
                    DayNightPhase::Dusk | DayNightPhase::Unknown => {}
                }
            }
        }
        if shot.photos >= 2 && has_day && has_night {
            errs.push(format!(
                "第 {} 镜（拼图）混放了白天与夜景照片",
                shot_idx + 1
            ));
        }
        if entered_night && has_day {
            errs.push(format!(
                "第 {} 镜在进入夜景后又出现了白天照片",
                shot_idx + 1
            ));
        }
        if has_night {
            entered_night = true;
        }
    }
    errs
}

fn fits_multi_cell_layout(p: &PlanPhoto, layout: crate::film::schema::LayoutKind) -> bool {
    use crate::film::layout::protected_fits_cover;
    use crate::film::schema::{LayoutKind, FILM_HEIGHT, FILM_WIDTH};
    match layout {
        LayoutKind::Duo => protected_fits_cover(
            p.width,
            p.height,
            FILM_WIDTH,
            (FILM_HEIGHT - 10) / 2,
            1.04,
            p.boxes.subject,
            p.boxes.text,
        ),
        LayoutKind::Stack3 => protected_fits_cover(
            p.width,
            p.height,
            FILM_WIDTH,
            (FILM_HEIGHT - 16) / 3,
            1.04,
            p.boxes.subject,
            p.boxes.text,
        ),
        _ => true,
    }
}

fn candidate_to_plan_photo(c: &AnalyzedPhoto) -> PlanPhoto {
    PlanPhoto {
        path: c.path.clone(),
        taken_at: c.taken_at.or(c.modified_unix),
        width: c.width,
        height: c.height,
        quality_score: c.quality_score,
        boxes: c.boxes.clone(),
        force_frame: c.force_frame,
    }
}

/// Swaps photos that would be clipped in `Duo`/`Stack3` cells with nearby same-phase (or
/// chronology-preserving) `Single`/`Frame` photos, or substitutes a fitting unused spare candidate
/// from the same time period, without ever violating Day -> Night order or collage purity.
fn swap_unfit_multi_cell_photos(
    template: &FilmTemplate,
    candidates: &[AnalyzedPhoto],
    plan_photos: &mut Vec<PlanPhoto>,
    seq: &mut [usize],
) {
    use crate::film::schema::LayoutKind;

    let mut slot_layouts: Vec<LayoutKind> = Vec::with_capacity(seq.len());
    for s in &template.shots {
        if !s.rewind {
            for _ in 0..s.photos {
                slot_layouts.push(s.layout);
            }
        }
    }
    let n = seq.len().min(slot_layouts.len());

    let mut used_paths: std::collections::HashSet<String> = seq
        .iter()
        .filter_map(|&pidx| plan_photos.get(pidx).map(|p| p.path.clone()))
        .collect();

    let luma_by_path: std::collections::HashMap<&str, f32> = candidates
        .iter()
        .filter_map(|c| estimate_luma_from_hist(&c.color_hist).map(|l| (c.path.as_str(), l)))
        .collect();
    let photo_phase = |p: &PlanPhoto| {
        classify_day_night_with_luma(p.taken_at, luma_by_path.get(p.path.as_str()).copied())
    };

    for i in 0..n {
        let lay = slot_layouts[i];
        if !matches!(lay, LayoutKind::Duo | LayoutKind::Stack3) {
            continue;
        }
        if fits_multi_cell_layout(&plan_photos[seq[i]], lay) {
            continue;
        }

        let phase_i = photo_phase(&plan_photos[seq[i]]);
        let base_errs =
            check_rule_day_night_order_with_luma(template, plan_photos, seq, &luma_by_path).len();

        // Priority 1: closest Single/Frame slot with the SAME DayNightPhase that fits `lay`
        // and does not introduce any Day -> Night or collage-mixing violation.
        let mut best_same_phase: Option<(usize, usize)> = None; // (dist, j)
                                                                // Priority 2: closest compatible Single/Frame slot (still zero new violations).
        let mut best_compat: Option<(usize, usize)> = None;

        for j in 0..n {
            if !matches!(slot_layouts[j], LayoutKind::Single | LayoutKind::Frame) {
                continue;
            }
            if seq[j] == seq[i] || !fits_multi_cell_layout(&plan_photos[seq[j]], lay) {
                continue;
            }
            let phase_j = photo_phase(&plan_photos[seq[j]]);
            seq.swap(i, j);
            let new_errs =
                check_rule_day_night_order_with_luma(template, plan_photos, seq, &luma_by_path)
                    .len();
            seq.swap(i, j);
            if new_errs > base_errs {
                continue;
            }
            let dist = i.abs_diff(j);
            if phase_j == phase_i {
                if best_same_phase.is_none_or(|(d, _)| dist < d) {
                    best_same_phase = Some((dist, j));
                }
            } else if best_compat.is_none_or(|(d, _)| dist < d) {
                best_compat = Some((dist, j));
            }
        }

        if let Some((_, j)) = best_same_phase.or(best_compat) {
            seq.swap(i, j);
            continue;
        }

        // Priority 3: substitute an unused spare candidate from the same (or non-conflicting)
        // time period that fits `lay` cleanly without violating Day -> Night ordering.
        let mut best_spare: Option<(u8, f32, usize)> = None; // (tier: 0 same phase else 1, quality, cand_idx)
        for (ci, c) in candidates.iter().enumerate() {
            if used_paths.contains(&c.path) {
                continue;
            }
            let pp = candidate_to_plan_photo(c);
            if !fits_multi_cell_layout(&pp, lay) {
                continue;
            }
            let c_phase = classify_candidate_day_night(c);
            let tier = if c_phase == phase_i {
                0u8
            } else if matches!(c_phase, DayNightPhase::Dusk | DayNightPhase::Unknown) {
                1u8
            } else {
                continue;
            };
            let cand_pidx = plan_photos.len();
            plan_photos.push(pp);
            let old_pidx = seq[i];
            seq[i] = cand_pidx;
            let new_errs =
                check_rule_day_night_order_with_luma(template, plan_photos, seq, &luma_by_path)
                    .len();
            seq[i] = old_pidx;
            plan_photos.pop();
            if new_errs > base_errs {
                continue;
            }
            let better = match best_spare {
                None => true,
                Some((bt, bq, _)) => tier < bt || (tier == bt && c.quality_score > bq),
            };
            if better {
                best_spare = Some((tier, c.quality_score, ci));
            }
        }

        if let Some((_, _, ci)) = best_spare {
            let old_path = plan_photos[seq[i]].path.clone();
            let pp = candidate_to_plan_photo(&candidates[ci]);
            used_paths.insert(pp.path.clone());
            let new_pidx = plan_photos.len();
            plan_photos.push(pp);
            seq[i] = new_pidx;
            if !seq.iter().any(|&idx| plan_photos[idx].path == old_path) {
                used_paths.remove(&old_path);
            }
        }
        // Priority 4: leave in place; renderer contain-fits unfit Duo/Stack3 cells with a blurred
        // background frame so protected subjects/text are never cropped and chronology stays intact.
    }
}

/// Final Day -> Night & collage-purity enforcement for rule-picked plans, matching
/// `check_director_day_night_order`. Guarantees:
/// - No `Day` photo appears in any non-rewind shot after entering `Night`;
/// - No non-rewind collage (`Duo` / `Stack3`) mixes `Day` and `Night` photos.
fn enforce_rule_day_night_order(
    template: &FilmTemplate,
    candidates: &[AnalyzedPhoto],
    plan_photos: &mut Vec<PlanPhoto>,
    seq: &mut [usize],
) {
    let luma_by_path: std::collections::HashMap<&str, f32> = candidates
        .iter()
        .filter_map(|c| estimate_luma_from_hist(&c.color_hist).map(|l| (c.path.as_str(), l)))
        .collect();
    let photo_phase = |p: &PlanPhoto| {
        classify_day_night_with_luma(p.taken_at, luma_by_path.get(p.path.as_str()).copied())
    };

    if check_rule_day_night_order_with_luma(template, plan_photos, seq, &luma_by_path).is_empty() {
        return;
    }

    // 1. Stable-partition known-phase slots into Day -> Dusk -> Night while keeping `Unknown` in place.
    let mut known_positions = Vec::new();
    let mut day_vals = Vec::new();
    let mut dusk_vals = Vec::new();
    let mut night_vals = Vec::new();
    for (pos, &pidx) in seq.iter().enumerate() {
        match photo_phase(&plan_photos[pidx]) {
            DayNightPhase::Day => {
                known_positions.push(pos);
                day_vals.push(pidx);
            }
            DayNightPhase::Dusk => {
                known_positions.push(pos);
                dusk_vals.push(pidx);
            }
            DayNightPhase::Night => {
                known_positions.push(pos);
                night_vals.push(pidx);
            }
            DayNightPhase::Unknown => {}
        }
    }
    let ordered_known: Vec<usize> = day_vals
        .into_iter()
        .chain(dusk_vals)
        .chain(night_vals)
        .collect();
    for (pos, pidx) in known_positions.into_iter().zip(ordered_known) {
        seq[pos] = pidx;
    }

    if check_rule_day_night_order_with_luma(template, plan_photos, seq, &luma_by_path).is_empty() {
        return;
    }

    // 2. Resolve any boundary collage (`Duo` / `Stack3`) that still straddles Day and Night.
    let mut cursor = 0usize;
    let mut shot_ranges: Vec<(usize, usize, crate::film::schema::LayoutKind)> = Vec::new();
    for s in &template.shots {
        if s.rewind {
            continue;
        }
        let start = cursor;
        let end = (cursor + s.photos).min(seq.len());
        shot_ranges.push((start, end, s.layout));
        cursor = end;
    }

    let mut used_paths: std::collections::HashSet<String> = seq
        .iter()
        .filter_map(|&pidx| plan_photos.get(pidx).map(|p| p.path.clone()))
        .collect();

    for &(start, end, lay) in &shot_ranges {
        if end.saturating_sub(start) < 2 {
            continue;
        }
        let phases: Vec<DayNightPhase> = (start..end)
            .map(|k| photo_phase(&plan_photos[seq[k]]))
            .collect();
        let day_cnt = phases.iter().filter(|&&p| p == DayNightPhase::Day).count();
        let night_cnt = phases
            .iter()
            .filter(|&&p| p == DayNightPhase::Night)
            .count();
        if day_cnt == 0 || night_cnt == 0 {
            continue;
        }
        let (target_phase, remove_phase) = if day_cnt >= night_cnt {
            (DayNightPhase::Day, DayNightPhase::Night)
        } else {
            (DayNightPhase::Night, DayNightPhase::Day)
        };

        for k in start..end {
            if photo_phase(&plan_photos[seq[k]]) != remove_phase {
                continue;
            }
            // (a) Try an unused spare candidate matching `target_phase` (preferring one that fits `lay`),
            //     falling back to unused `Dusk`/`Unknown` spares.
            let spare_ci = candidates
                .iter()
                .enumerate()
                .filter(|(_, c)| !used_paths.contains(&c.path))
                .filter(|(_, c)| {
                    let ph = classify_candidate_day_night(c);
                    ph == target_phase || matches!(ph, DayNightPhase::Dusk | DayNightPhase::Unknown)
                })
                .max_by(|(_, a), (_, b)| {
                    let pa = candidate_to_plan_photo(a);
                    let pb = candidate_to_plan_photo(b);
                    let ka = (
                        u8::from(classify_candidate_day_night(a) == target_phase),
                        u8::from(fits_multi_cell_layout(&pa, lay)),
                    );
                    let kb = (
                        u8::from(classify_candidate_day_night(b) == target_phase),
                        u8::from(fits_multi_cell_layout(&pb, lay)),
                    );
                    ka.cmp(&kb)
                        .then_with(|| a.quality_score.total_cmp(&b.quality_score))
                })
                .map(|(ci, _)| ci);

            if let Some(ci) = spare_ci {
                let pp = candidate_to_plan_photo(&candidates[ci]);
                used_paths.insert(pp.path.clone());
                let new_pidx = plan_photos.len();
                plan_photos.push(pp);
                seq[k] = new_pidx;
                continue;
            }

            // (b) Try swapping with a Dusk/Unknown slot on the matching side of the partition
            //     (after `end` if removing Night; before `start` if removing Day) so no Day ever
            //     moves past Night.
            let swap_candidate = if remove_phase == DayNightPhase::Night {
                (end..seq.len()).find(|&j| {
                    matches!(
                        photo_phase(&plan_photos[seq[j]]),
                        DayNightPhase::Dusk | DayNightPhase::Unknown
                    )
                })
            } else {
                (0..start).rev().find(|&j| {
                    matches!(
                        photo_phase(&plan_photos[seq[j]]),
                        DayNightPhase::Dusk | DayNightPhase::Unknown
                    )
                })
            };
            if let Some(j) = swap_candidate {
                seq.swap(k, j);
                continue;
            }

            // (c) Fallback when no spares or Dusk/Unknown slots exist: reuse the best non-adjacent
            //     photo already in `plan_photos` matching `target_phase`.
            let collage_set: std::collections::HashSet<usize> =
                seq[start..end].iter().copied().collect();
            if let Some(rep_pidx) = (0..plan_photos.len())
                .filter(|&pidx| photo_phase(&plan_photos[pidx]) == target_phase)
                .max_by(|&a, &b| {
                    let not_in_a = u8::from(!collage_set.contains(&a));
                    let not_in_b = u8::from(!collage_set.contains(&b));
                    not_in_a.cmp(&not_in_b).then_with(|| {
                        plan_photos[a]
                            .quality_score
                            .total_cmp(&plan_photos[b].quality_score)
                    })
                })
            {
                seq[k] = rep_pidx;
            }
        }
    }
}

/// Selects up to `target` distinct photos using time-bucket stratification + MMR deduplication
/// with seeded variation so different seeds yield genuinely different versions.
fn select_diverse_stratified(
    candidates: &[AnalyzedPhoto],
    target: usize,
    rng: &mut StdRng,
) -> Vec<usize> {
    let n = candidates.len();
    let want = target.min(n);

    // Sort candidate indices chronologically to build balanced time strata.
    let mut by_time: Vec<usize> = (0..n).collect();
    by_time.sort_by_key(|&i| (candidates[i].sort_time(), i));

    let num_buckets = 4.min(want).max(1);
    let mut buckets: Vec<Vec<usize>> = vec![Vec::new(); num_buckets];
    for (pos, &ci) in by_time.iter().enumerate() {
        let b = (pos * num_buckets / n).min(num_buckets - 1);
        buckets[b].push(ci);
    }

    // Seeded jitter per candidate so changing `seed` meaningfully changes selections.
    let jitter: Vec<f32> = (0..n).map(|_| rng.gen_range(-0.12..0.12)).collect();

    let mut chosen: Vec<usize> = Vec::with_capacity(want);
    let mut used = vec![false; n];
    let dup_threshold = 0.93f32;
    let lam = 0.62f32;

    // Pass 1: stratified round-robin MMR across time buckets (strict dedup).
    let mut b_idx = 0usize;
    let mut stale_rounds = 0usize;
    while chosen.len() < want && stale_rounds < num_buckets {
        let pool = &buckets[b_idx];
        let mut best: Option<(f32, usize)> = None;
        for &ci in pool {
            if used[ci] {
                continue;
            }
            let max_sim = chosen
                .iter()
                .map(|&j| photo_similarity(&candidates[ci], &candidates[j]))
                .fold(0.0f32, f32::max);
            if max_sim > dup_threshold {
                continue;
            }
            let val =
                lam * (candidates[ci].quality_score + jitter[ci]) - (1.0 - lam) * max_sim * 1.5;
            if best.is_none_or(|(bv, _)| val > bv) {
                best = Some((val, ci));
            }
        }
        if let Some((_, pick)) = best {
            used[pick] = true;
            chosen.push(pick);
            stale_rounds = 0;
        } else {
            stale_rounds += 1;
        }
        b_idx = (b_idx + 1) % num_buckets;
    }

    // Pass 2: if strict dedup threshold exhausted pool before reaching `want`, relax gracefully
    // while still preferring least-similar, highest-quality remaining candidates.
    while chosen.len() < want {
        let mut best: Option<(f32, usize)> = None;
        for ci in 0..n {
            if used[ci] {
                continue;
            }
            let max_sim = chosen
                .iter()
                .map(|&j| photo_similarity(&candidates[ci], &candidates[j]))
                .fold(0.0f32, f32::max);
            let val = 0.55 * (candidates[ci].quality_score + jitter[ci]) - 0.85 * max_sim;
            if best.is_none_or(|(bv, _)| val > bv) {
                best = Some((val, ci));
            }
        }
        match best {
            Some((_, pick)) => {
                used[pick] = true;
                chosen.push(pick);
            }
            None => break,
        }
    }

    chosen
}

/// Caps discretionary auto-framed single shots on fast templates (BPM >= 110, e.g. `fast_beat`)
/// to at most `non_rewind_shots / 4`, while always preserving explicit `Frame` layouts,
/// explicit `force_frame`, photos with intact `text` boxes (signs/posters), and wide `Person`
/// group photos that physically cannot fit cover crop.
pub fn cap_fast_template_frames(
    template: &FilmTemplate,
    plan_photos: &[PlanPhoto],
    shots: &mut [PlanShot],
) {
    use crate::film::schema::{LayoutKind, SubjectKind};
    if template.bpm < 110.0 {
        return;
    }
    let non_rewind_total = shots.iter().filter(|s| !s.rewind).count();
    let max_frames = (non_rewind_total / 4).max(1);

    let mut essential_frames = 0usize;
    let mut discretionary_indices: Vec<usize> = Vec::new();
    for (idx, s) in shots.iter().enumerate() {
        if s.rewind || !s.framed {
            continue;
        }
        if s.layout == LayoutKind::Frame {
            essential_frames += 1;
            continue;
        }
        let is_essential = s.photo_indices.first().is_some_and(|&pi| {
            let p = &plan_photos[pi];
            p.force_frame
                || p.boxes.text.is_some()
                || matches!(
                    p.boxes.subject_type,
                    Some(SubjectKind::Person | SubjectKind::Text)
                )
        });
        if is_essential {
            essential_frames += 1;
        } else {
            discretionary_indices.push(idx);
        }
    }

    let allowed_discretionary = max_frames.saturating_sub(essential_frames);
    if discretionary_indices.len() > allowed_discretionary {
        for &idx in &discretionary_indices[allowed_discretionary..] {
            shots[idx].framed = false;
        }
    }
}

/// Computes shooting-location wall-clock time-of-day ordering key in seconds so multi-day
/// shoots progress naturally from morning/daytime (05:00–16:30) -> sunset (16:30–19:30) ->
/// night (19:30–05:00) instead of bouncing daytime -> night -> daytime across calendar days.
pub fn time_of_day_phase_secs(wall_clock_ts: i64) -> i64 {
    let sec = wall_clock_ts.rem_euclid(86_400);
    // Treat 00:00..05:00 as late night after 24:00 so night scenes stay grouped at the end.
    if sec < 5 * 3600 {
        sec + 86_400
    } else {
        sec
    }
}

/// Orders selected photos along a natural visual progression (daytime -> sunset -> night,
/// mapping 00:00–05:00 as late night after 24:00 so late-night photos never precede daytime)
/// while greedily avoiding placing visually similar photos next to each other.
fn order_with_adjacent_diversity(
    candidates: &[AnalyzedPhoto],
    mut selected: Vec<usize>,
    rng: &mut StdRng,
) -> Vec<usize> {
    if selected.len() <= 2 {
        return selected;
    }

    let cand_phase = |ci: usize| classify_candidate_day_night(&candidates[ci]);

    selected.sort_by_key(|&i| {
        let t = candidates[i].sort_time();
        let phase_rank = match cand_phase(i) {
            DayNightPhase::Day => 0u8,
            DayNightPhase::Unknown => 1u8,
            DayNightPhase::Dusk => 2u8,
            DayNightPhase::Night => 3u8,
        };
        let tod = if t > 946_684_800 {
            time_of_day_phase_secs(t)
        } else {
            12 * 3600 // undated photos default to mid-day slot
        };
        (phase_rank, tod, t, i)
    });

    // Local sliding-window greedy ordering: keeps global Day -> Dusk -> Night arc while breaking
    // adjacent visual similarity, and never lets a Night photo jump ahead of remaining Day photos.
    let mut remaining = selected;
    let mut out = Vec::with_capacity(remaining.len());

    // Pick opening photo from the first 4 candidates with highest quality (+ slight seed jitter),
    // skipping Night photos whenever Day photos remain.
    let open_window = 4.min(remaining.len());
    let any_day_open = remaining
        .iter()
        .any(|&ci| cand_phase(ci) == DayNightPhase::Day);
    let mut best_open = 0usize;
    let mut best_score = f32::NEG_INFINITY;
    for (pos, &ci) in remaining.iter().take(open_window).enumerate() {
        if any_day_open && cand_phase(ci) == DayNightPhase::Night {
            continue;
        }
        let s = candidates[ci].quality_score + rng.gen_range(-0.08..0.08);
        if s > best_score {
            best_score = s;
            best_open = pos;
        }
    }
    out.push(remaining.remove(best_open));

    while !remaining.is_empty() {
        let prev = *out.last().unwrap();
        let window = 5.min(remaining.len());
        let any_day_left = remaining
            .iter()
            .any(|&ci| cand_phase(ci) == DayNightPhase::Day);
        let mut best_pos = 0usize;
        let mut best_cost = f32::INFINITY;
        for (pos, &ci) in remaining.iter().take(window).enumerate() {
            if any_day_left && cand_phase(ci) == DayNightPhase::Night {
                continue;
            }
            let sim = photo_similarity(&candidates[prev], &candidates[ci]);
            let same_orient_pen =
                if candidates[prev].is_landscape() == candidates[ci].is_landscape() {
                    0.06
                } else {
                    0.0
                };
            let time_drift = pos as f32 * 0.08;
            let cost = sim * 1.4 + same_orient_pen + time_drift + rng.gen_range(0.0..0.04);
            if cost < best_cost {
                best_cost = cost;
                best_pos = pos;
            }
        }
        out.push(remaining.remove(best_pos));
    }
    out
}

/// Ensures no two identical photo indices appear adjacent in `seq`.
fn ensure_non_adjacent_sequence(seq: &mut [usize]) {
    let n = seq.len();
    for i in 1..n {
        if seq[i] == seq[i - 1] {
            for j in (i + 1)..n {
                if seq[j] != seq[i - 1] && (j + 1 >= n || seq[j + 1] != seq[i]) {
                    seq.swap(i, j);
                    break;
                }
            }
        }
    }
}

fn format_date_label(photos: &[PlanPhoto]) -> String {
    let ts = photos
        .iter()
        .filter_map(|p| p.taken_at)
        .filter(|&t| t > 946_684_800) // > 2000-01-01
        .min();
    let Some(wall_ts) = ts else {
        return "2026.01.01".into();
    };
    let (y, m, d) = unix_to_ymd(wall_ts);
    format!("{y:04}.{m:02}.{d:02}")
}

/// Civil date conversion from Unix seconds (Howard Hinnant algorithm, no extra crate needed).
pub fn unix_to_ymd(secs: i64) -> (i32, u32, u32) {
    let z = secs.div_euclid(86_400) + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = (y + if m <= 2 { 1 } else { 0 }) as i32;
    (year, m, d)
}
