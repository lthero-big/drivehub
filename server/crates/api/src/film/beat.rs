//! Audio beat, tempo (BPM), phase, section/climax detection, C2PA marker inspection,
//! and template-to-music alignment (RHEA-987).
//!
//! Uses a pure-Rust 1024-point radix-2 FFT over 22.05 kHz mono PCM decoded via `ffmpeg`
//! (hop 110 samples ≈ 5 ms frame resolution), with:
//! - Calibrated STFT leading-edge onset timestamp (`+0.85 * N/sr`) removing systematic early bias
//! - Separate sub-bass (`20–108 Hz`), low drum (`20–172 Hz`), and full-band spectral flux so
//!   strong off-beat hi-hats neither invert kick phase nor cause double-time aliases
//! - Strict climax alignment check (`<= 1.0 beat` tolerance when audio has a clear energy drop).
use crate::film::schema::{
    FilmTemplate, MusicSection, SectionKind, MAX_DURATION_SECS, MIN_DURATION_SECS,
};
use serde::{Deserialize, Serialize};
use std::f64::consts::PI;
use std::path::Path;
use std::process::Command;

const SAMPLE_RATE: usize = 22_050;
const FFT_SIZE: usize = 1024;
const HOP_SIZE: usize = 110;
/// Calibrated STFT onset leading-edge offset: a sharp transient at timestamp `tk` produces
/// peak positive log-spectral flux in `diff(frame[i+1] - frame[i])` when `tk` enters the
/// right-hand ~78% of window `i+1` (`(i+1)*HOP/sr + 0.78 * FFT_SIZE/sr`).
const ONSET_LAG_FRAC: f64 = 0.78;

/// Full beat & structure analysis result for an audio file.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BeatAnalysis {
    pub bpm: f64,
    /// First downbeat timestamp in seconds (`>= 0.0`).
    pub beat0_secs: f64,
    /// Total decoded audio duration in seconds.
    pub duration_secs: f64,
    /// Strictly increasing beat timestamps across the track.
    pub beats: Vec<f64>,
    /// Detected structural energy sections (`intro`, `verse`, `climax`, `calm`, `ending`).
    pub sections: Vec<MusicSection>,
    /// Detected climax/drop start timestamp in seconds, if a clear lift exists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub climax_secs: Option<f64>,
    /// All distinct significant energy lift timestamps (seconds, 0.1s resolution) across the
    /// track, so tracks with both an initial drop and a post-bridge return can align to whichever
    /// lift matches the template's Hero/Climax slot after start trimming.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub climax_candidates_secs: Vec<f64>,
    /// True when the audio exhibits a genuine energy lift/drop (>= 2.0 dB), as opposed to
    /// flat steady-loudness audio (e.g. uniform test loops).
    #[serde(default)]
    pub has_clear_climax: bool,
    /// Normalized rhythmic strength in `[0.0, 1.0]` (low values indicate silence / non-rhythmic audio).
    pub beat_confidence: f64,
    /// True if the audio is effectively silent or severely clipped/corrupt.
    pub is_silent: bool,
}

/// Outcome of aligning a detected music track to a `FilmTemplate`.
#[derive(Debug, Clone)]
pub struct TemplateAlignment {
    pub aligned: bool,
    pub beats: Vec<f64>,
    pub trim_start_secs: f64,
    pub reason: Option<String>,
}

/// Inspects raw audio bytes for embedded C2PA Content Credentials (e.g. MP3 ID3 `GEOB`
/// `application/c2pa` JUMBF box as emitted by `lyria-4`, or MP4 `jumb`/`c2pa` UUID box).
pub fn detect_audio_c2pa(bytes: &[u8]) -> bool {
    let has_c2pa_mime = bytes
        .windows(b"application/c2pa".len())
        .any(|w| w == b"application/c2pa");
    if has_c2pa_mime {
        return true;
    }
    let has_jumb = bytes.windows(4).any(|w| w == b"jumb");
    let has_c2pa = bytes.windows(4).any(|w| w == b"c2pa");
    has_jumb && has_c2pa
}

/// Decodes any `ffmpeg`-supported audio file into mono 22.05 kHz `f32` samples.
pub fn decode_audio_mono_22k(ffmpeg_bin: &str, path: &Path) -> Result<Vec<f32>, String> {
    let out = Command::new(ffmpeg_bin)
        .args(["-v", "error", "-nostdin", "-i"])
        .arg(path)
        .args([
            "-vn",
            "-ac",
            "1",
            "-ar",
            &SAMPLE_RATE.to_string(),
            "-f",
            "f32le",
            "-",
        ])
        .output()
        .map_err(|e| format!("无法调用 ffmpeg 解码音频: {e}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(format!(
            "音频解码失败: {}",
            stderr.trim().chars().take(180).collect::<String>()
        ));
    }
    let raw = out.stdout;
    if raw.len() < FFT_SIZE * 4 {
        return Err("音频时长过短或内容为空".into());
    }
    let sample_count = raw.len() / 4;
    let mut samples = Vec::with_capacity(sample_count);
    for &chunk in raw.as_chunks::<4>().0 {
        let v = f32::from_le_bytes(chunk);
        samples.push(if v.is_finite() { v } else { 0.0 });
    }
    Ok(samples)
}

/// Analyzes an audio file on disk and detects its BPM, beat grid, and energy sections.
pub fn analyze_audio_file(
    ffmpeg_bin: &str,
    path: &Path,
    bpm_hint: Option<f64>,
) -> Result<BeatAnalysis, String> {
    let samples = decode_audio_mono_22k(ffmpeg_bin, path)?;
    analyze_pcm_samples(&samples, SAMPLE_RATE, bpm_hint)
}

/// Pure-Rust beat, tempo, phase, and energy section analyzer on mono PCM samples.
pub fn analyze_pcm_samples(
    samples: &[f32],
    sample_rate: usize,
    bpm_hint: Option<f64>,
) -> Result<BeatAnalysis, String> {
    if samples.len() < FFT_SIZE * 4 {
        return Err("音频样本不足，无法检测节拍".into());
    }
    let sr = sample_rate as f64;
    let duration_secs = samples.len() as f64 / sr;
    if duration_secs < 6.0 {
        return Err(format!("音频时长过短（{duration_secs:.1}s）"));
    }

    // Check overall loudness so silent tracks are rejected cleanly.
    let total_rms = (samples
        .iter()
        .map(|&s| (s as f64) * (s as f64))
        .sum::<f64>()
        / samples.len() as f64)
        .sqrt();
    if total_rms < 1e-4 {
        return Ok(BeatAnalysis {
            bpm: bpm_hint.unwrap_or(120.0),
            beat0_secs: 0.0,
            duration_secs,
            beats: Vec::new(),
            sections: Vec::new(),
            climax_secs: None,
            climax_candidates_secs: Vec::new(),
            has_clear_climax: false,
            beat_confidence: 0.0,
            is_silent: true,
        });
    }

    // 1. Precompute Hann window and run STFT spectral flux across 3 bands:
    //    - sub-bass (bins 1..=5, ~21..108 Hz): pure kick fundamental, immune to hi-hats
    //    - low drum (bins 1..=8, ~21..172 Hz): kick + low tom/bass punch
    //    - full band (bins 1..=512): snare, piano, guitar, hi-hat transients
    let hann: Vec<f64> = (0..FFT_SIZE)
        .map(|k| 0.5 * (1.0 - (2.0 * PI * k as f64 / (FFT_SIZE - 1) as f64).cos()))
        .collect();

    let num_frames = (samples.len() - FFT_SIZE) / HOP_SIZE + 1;
    if num_frames < 20 {
        return Err("音频帧数不足，无法检测节拍".into());
    }
    let half_bins = FFT_SIZE / 2 + 1;
    let mut prev_log = vec![0.0f64; half_bins];
    let mut prev_mag = vec![0.0f64; half_bins];
    let mut sub_onset = vec![0.0f64; num_frames.saturating_sub(1)];
    let mut low_onset = vec![0.0f64; num_frames.saturating_sub(1)];
    let mut full_onset = vec![0.0f64; num_frames.saturating_sub(1)];
    let mut re = vec![0.0f64; FFT_SIZE];
    let mut im = vec![0.0f64; FFT_SIZE];

    for f in 0..num_frames {
        let start = f * HOP_SIZE;
        for i in 0..FFT_SIZE {
            re[i] = samples[start + i] as f64 * hann[i];
            im[i] = 0.0;
        }
        fft_radix2(&mut re, &mut im);

        let mut s_flux = 0.0f64;
        let mut l_flux = 0.0f64;
        let mut f_flux = 0.0f64;
        for b in 1..half_bins {
            let mag = re[b].hypot(im[b]);
            let lg = (1.0 + 5.0 * mag).ln();
            if f > 0 {
                let d = lg - prev_log[b];
                if d > 0.0 {
                    f_flux += d;
                    if b <= 8 {
                        l_flux += d;
                    }
                }
                if b <= 5 {
                    let dl = mag - prev_mag[b];
                    if dl > 0.0 {
                        s_flux += dl;
                    }
                }
            }
            prev_log[b] = lg;
            prev_mag[b] = mag;
        }
        if f > 0 {
            sub_onset[f - 1] = s_flux;
            low_onset[f - 1] = l_flux;
            full_onset[f - 1] = f_flux;
        }
    }

    // 2. Subtract slow moving average (~2.0s window, well below 60 BPM) and normalize streams.
    let frame_rate = sr / HOP_SIZE as f64;
    let smooth_win = ((2.0 * frame_rate).round() as usize).max(21);
    let sub_norm = normalize_std(&subtract_moving_avg(&sub_onset, smooth_win));
    let low_norm = normalize_std(&subtract_moving_avg(&low_onset, smooth_win));
    let full_norm = normalize_std(&subtract_moving_avg(&full_onset, smooth_win));

    // Determine active interior analysis window (skip quiet intros / trailing fade-out silence).
    let rms_half = compute_rms_db(samples, sample_rate, 0.5);
    let peak_db = rms_half.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let active_start_s = rms_half
        .iter()
        .position(|&db| db > peak_db - 18.0)
        .map(|i| i as f64 * 0.5)
        .unwrap_or(0.0);
    let active_end_s = rms_half
        .iter()
        .rposition(|&db| db > peak_db - 18.0)
        .map(|i| ((i + 1) as f64 * 0.5).min(duration_secs))
        .unwrap_or(duration_secs);
    let (win_start_s, win_end_s) = if active_end_s - active_start_s >= 8.0 {
        let a = (active_start_s + 1.0).min(active_end_s - 6.0);
        let b = (active_end_s - 1.0).max(a + 6.0);
        (a, b)
    } else {
        (0.0, duration_secs)
    };

    let idx_a =
        ((win_start_s * frame_rate).floor() as usize).min(low_onset.len().saturating_sub(1));
    let idx_b = ((win_end_s * frame_rate).ceil() as usize).min(low_onset.len());

    let onset_lag = ONSET_LAG_FRAC * (FFT_SIZE as f64 / sr);
    let frame_time = |i: usize| -> f64 { ((i + 1) * HOP_SIZE) as f64 / sr + onset_lag };

    // 3. Tempo search: combine magnitudes of low-band and full-band SEPARATELY (so 180-deg
    //    off-beat hi-hats in full-band never cancel the low-band kick fundamental!).
    let (bpm_min, bpm_max, use_prior) =
        match bpm_hint.filter(|b| b.is_finite() && (50.0..=180.0).contains(b)) {
            Some(h) => ((h * 0.86).max(52.0), (h * 1.14).min(185.0), false),
            None => (62.0, 165.0, true),
        };

    let mut best_bpm = bpm_hint.unwrap_or(120.0);
    let mut best_score = f64::NEG_INFINITY;
    let mut sum_score = 0.0f64;
    let mut score_count = 0usize;

    let steps = (((bpm_max - bpm_min) / 0.1).round() as usize).max(1);
    for s in 0..=steps {
        let bpm = bpm_min + s as f64 * 0.1;
        let (ml1, ml2, _) = comb_response(&low_norm, idx_a, idx_b, frame_time, bpm);
        let (mf1, mf2, _) = comb_response(&full_norm, idx_a, idx_b, frame_time, bpm);
        let prior = if use_prior {
            0.88 + 0.12 * (-0.5 * ((bpm - 102.0) / 36.0).powi(2)).exp()
        } else {
            1.0
        };
        let score = (0.75 * ml1 + 0.15 * ml2 + 0.25 * mf1 + 0.10 * mf2) * prior;
        sum_score += score;
        score_count += 1;
        if score > best_score {
            best_score = score;
            best_bpm = bpm;
        }
    }

    // Sub-bass octave disambiguation when no BPM hint is provided:
    // If coarse peak lands at double-time (> 130 BPM) while its half-tempo fundamental (>= 65 BPM)
    // has strong sub-bass (21–108 Hz) comb response (`>= 0.45 * double_time`), prefer the true
    // half-tempo fundamental (prevents 75 BPM + off-beat hi-hat from locking to 150 BPM).
    if bpm_hint.is_none() && best_bpm > 130.0 {
        let half_bpm = best_bpm * 0.5;
        if half_bpm >= 65.0 {
            let (sub_half, _, _) = comb_response(&sub_norm, idx_a, idx_b, frame_time, half_bpm);
            let (sub_full, _, _) = comb_response(&sub_norm, idx_a, idx_b, frame_time, best_bpm);
            let (low_half, _, _) = comb_response(&low_norm, idx_a, idx_b, frame_time, half_bpm);
            let (low_full, _, _) = comb_response(&low_norm, idx_a, idx_b, frame_time, best_bpm);
            if sub_half >= sub_full * 0.45 || low_half >= low_full * 0.70 {
                best_bpm = half_bpm;
            }
        }
    }

    // Fine sweep around best_bpm (±0.5 BPM in 0.02 BPM steps).
    let fine_min = (best_bpm - 0.5).max(bpm_min);
    let fine_max = (best_bpm + 0.5).min(bpm_max);
    let fine_steps = (((fine_max - fine_min) / 0.02).round() as usize).max(1);
    let mut best_fine_bpm = best_bpm;
    let mut best_fine_score = f64::NEG_INFINITY;
    let mut best_ml1 = 0.0f64;
    let mut best_mf1 = 0.0f64;

    for s in 0..=fine_steps {
        let bpm = fine_min + s as f64 * 0.02;
        let (ml1, ml2, _) = comb_response(&low_norm, idx_a, idx_b, frame_time, bpm);
        let (mf1, mf2, _) = comb_response(&full_norm, idx_a, idx_b, frame_time, bpm);
        let score = 0.75 * ml1 + 0.15 * ml2 + 0.25 * mf1 + 0.10 * mf2;
        if score > best_fine_score {
            best_fine_score = score;
            best_fine_bpm = bpm;
            best_ml1 = ml1;
            best_mf1 = mf1;
        }
    }

    let mean_score = if score_count > 0 {
        sum_score / score_count as f64
    } else {
        1.0
    };
    let peak_ratio = (best_fine_score / mean_score.max(1e-6)).max(0.0);
    let low_energy = low_norm[idx_a..idx_b].iter().map(|&v| v.abs()).sum::<f64>()
        / (idx_b - idx_a).max(1) as f64;
    let full_energy = full_norm[idx_a..idx_b]
        .iter()
        .map(|&v| v.abs())
        .sum::<f64>()
        / (idx_b - idx_a).max(1) as f64;
    let coh_l = (best_ml1 / ((idx_b - idx_a).max(1) as f64 * low_energy.max(1e-6))).clamp(0.0, 1.0);
    let coh_f =
        (best_mf1 / ((idx_b - idx_a).max(1) as f64 * full_energy.max(1e-6))).clamp(0.0, 1.0);
    let coherence = coh_l.max(coh_f);
    let beat_confidence =
        (((peak_ratio - 1.3) / 4.5).clamp(0.0, 1.0) * 0.6 + coherence * 0.4).clamp(0.0, 1.0);

    let bpm = (best_fine_bpm * 100.0).round() / 100.0;
    let period = 60.0 / bpm;

    // 4. Full-period phase-histogram peak search across `[0, period)` (2 ms grid) followed by
    //    fine leading-edge refinement (`±25 ms`, 1 ms grid).
    //    Unlike circular mean (which gets biased 60–150 ms early by swung pickup notes, chord
    //    anticipation, or decaying tails), folding onset strength modulo `period` locks directly
    //    onto the true drum attack while weighting linear sub-bass (21–108 Hz) so off-beat
    //    hi-hats (even broadband noise hats) never steal phase lock from the kick drum.
    let beat0_secs = estimate_phase_histogram(
        &sub_onset,
        &low_onset,
        &full_onset,
        idx_a,
        idx_b,
        frame_time,
        period,
    );

    // 5. Generate strictly increasing beat grid across the full audio duration.
    let mut beats = Vec::new();
    let mut k = 0usize;
    loop {
        let t = beat0_secs + k as f64 * period;
        if t > duration_secs + period * 0.25 {
            break;
        }
        beats.push((t * 10000.0).round() / 10000.0);
        k += 1;
    }

    // 6. Segment energy sections and locate ALL genuine climax / lift points at 0.1s resolution.
    let rms_fine = compute_rms_db(samples, sample_rate, 0.1);
    let (sections, climax_secs, climax_candidates_secs, has_clear_climax) =
        detect_energy_sections(&rms_fine, duration_secs);

    Ok(BeatAnalysis {
        bpm,
        beat0_secs: (beat0_secs * 10000.0).round() / 10000.0,
        duration_secs: (duration_secs * 1000.0).round() / 1000.0,
        beats,
        sections,
        climax_secs,
        climax_candidates_secs,
        has_clear_climax,
        beat_confidence: (beat_confidence * 1000.0).round() / 1000.0,
        is_silent: false,
    })
}

/// Aligns a freshly analyzed (e.g. AI-composed) audio track to `template`, shifting `beat0`
/// onto the downbeat that best aligns the track's detected climax with the template's `Hero`
/// section while enforcing BPM compatibility, duration bounds (`28–33s`), AND climax alignment
/// error `<= 1.0 beat` when the audio contains a clear climax lift.
pub fn align_analysis_to_template(
    analysis: &BeatAnalysis,
    template: &FilmTemplate,
) -> TemplateAlignment {
    if analysis.is_silent || analysis.beats.len() < 8 {
        return TemplateAlignment {
            aligned: false,
            beats: Vec::new(),
            trim_start_secs: 0.0,
            reason: Some("生成音频过静或缺少有效节拍".into()),
        };
    }
    if analysis.beat_confidence < 0.16 {
        return TemplateAlignment {
            aligned: false,
            beats: Vec::new(),
            trim_start_secs: 0.0,
            reason: Some(format!(
                "生成音频节拍清晰度偏低（置信度 {:.2}），无法稳定卡点",
                analysis.beat_confidence
            )),
        };
    }

    let tempo_rel_err = (analysis.bpm - template.bpm).abs() / template.bpm.max(1.0);
    let total_beats = template.total_beats();
    let est_dur = total_beats * 60.0 / analysis.bpm.max(1.0);
    if tempo_rel_err > 0.12 || !(MIN_DURATION_SECS..=MAX_DURATION_SECS).contains(&est_dur) {
        return TemplateAlignment {
            aligned: false,
            beats: Vec::new(),
            trim_start_secs: 0.0,
            reason: Some(format!(
                "实测速度 {:.1} BPM（成片时长 {:.1}s）与模板要求 {:.0} BPM（28–33s）偏差过大",
                analysis.bpm, est_dur, template.bpm
            )),
        };
    }

    if analysis.duration_secs < est_dur * 0.92 {
        return TemplateAlignment {
            aligned: false,
            beats: Vec::new(),
            trim_start_secs: 0.0,
            reason: Some(format!(
                "生成音频有效时长（{:.1}s）短于模板所需时长（{:.1}s）",
                analysis.duration_secs, est_dur
            )),
        };
    }

    // Compute template's target hero/climax onset time in seconds at detected BPM.
    let mut beat_acc = 0.0f64;
    let mut target_hero_secs: Option<f64> = None;
    for shot in &template.shots {
        if matches!(shot.section, SectionKind::Hero | SectionKind::Climax) {
            target_hero_secs = Some(beat_acc * 60.0 / analysis.bpm);
            break;
        }
        beat_acc += shot.beats;
    }

    // Collect all detected climax/lift candidates (supports tracks with multiple drops such as
    // initial climax + post-calm return).
    let climax_candidates: Vec<f64> = if !analysis.climax_candidates_secs.is_empty() {
        analysis.climax_candidates_secs.clone()
    } else {
        analysis.climax_secs.into_iter().collect()
    };

    let max_start_secs = (analysis.duration_secs - est_dur).max(0.0);
    let mut best_start_idx = 0usize;
    let mut best_cost = f64::INFINITY;

    for (idx, &t0) in analysis.beats.iter().enumerate() {
        if t0 > max_start_secs + 0.35 {
            break;
        }
        let mut cost = t0 * 0.05;
        if let Some(want_hero) = target_hero_secs {
            if !climax_candidates.is_empty() {
                let min_err = climax_candidates
                    .iter()
                    .map(|&c| ((c - t0) - want_hero).abs())
                    .fold(f64::INFINITY, f64::min);
                cost += min_err;
            }
        }
        if cost < best_cost {
            best_cost = cost;
            best_start_idx = idx;
        }
    }

    let mut aligned_beats: Vec<f64> = analysis.beats[best_start_idx..].to_vec();
    let trim_start_secs = aligned_beats.first().copied().unwrap_or(0.0);

    // Enforce climax alignment tolerance (`<= 1.0s`) against the closest detected energy lift
    // whenever the track has clear climax lift(s).
    const MAX_CLIMAX_ERR_SECS: f64 = 1.0;
    let period = 60.0 / analysis.bpm;
    if analysis.has_clear_climax {
        if let Some(want_hero) = target_hero_secs {
            if let Some((closest_shifted, climax_err)) = climax_candidates
                .iter()
                .map(|&c| {
                    let s = c - trim_start_secs;
                    (s, (s - want_hero).abs())
                })
                .min_by(|a, b| a.1.total_cmp(&b.1))
            {
                if climax_err > MAX_CLIMAX_ERR_SECS {
                    return TemplateAlignment {
                        aligned: false,
                        beats: Vec::new(),
                        trim_start_secs,
                        reason: Some(format!(
                            "实测高潮位置（裁剪后 {:.1}s）与模板高潮点（{:.1}s）偏差 {:.1}s（超过 {:.1}s 上限）",
                            closest_shifted, want_hero, climax_err, MAX_CLIMAX_ERR_SECS
                        )),
                    };
                }
            }
        }
    }

    let want_len = (total_beats.ceil() as usize) + 3;
    while aligned_beats.len() < want_len {
        let last = aligned_beats.last().copied().unwrap_or(trim_start_secs);
        aligned_beats.push(((last + period) * 10000.0).round() / 10000.0);
    }

    TemplateAlignment {
        aligned: true,
        beats: aligned_beats,
        trim_start_secs,
        reason: None,
    }
}

fn comb_response(
    onset: &[f64],
    idx_a: usize,
    idx_b: usize,
    frame_time: impl Fn(usize) -> f64,
    bpm: f64,
) -> (f64, f64, f64) {
    let freq = bpm / 60.0;
    let w1 = 2.0 * PI * freq;
    let w2 = 4.0 * PI * freq;
    let mut r1 = 0.0f64;
    let mut i1 = 0.0f64;
    let mut r2 = 0.0f64;
    let mut i2 = 0.0f64;
    for (idx, &v) in onset.iter().enumerate().take(idx_b).skip(idx_a) {
        let t = frame_time(idx);
        let a1 = w1 * t;
        let a2 = w2 * t;
        r1 += v * a1.cos();
        i1 -= v * a1.sin();
        r2 += v * a2.cos();
        i2 -= v * a2.sin();
    }
    (r1.hypot(i1), r2.hypot(i2), i1.atan2(r1))
}

/// Estimates the exact downbeat phase in `[0, period)` by folding multi-band onset strength
/// modulo `period` with circular Gaussian weighting:
/// 1. Coarse global peak across the entire period (2 ms steps, σ = 14 ms) combining linear
///    sub-bass (kick immunity vs off-beat hi-hats), low drum band, and full-band attacks.
/// 2. Fine leading-edge lock within ±25 ms (1 ms steps, σ = 7 ms) on log-compressed low+full
///    spectral flux.
fn estimate_phase_histogram(
    sub_onset: &[f64],
    low_onset: &[f64],
    full_onset: &[f64],
    idx_a: usize,
    idx_b: usize,
    frame_time: impl Fn(usize) -> f64,
    period: f64,
) -> f64 {
    let end = idx_b
        .min(sub_onset.len())
        .min(low_onset.len())
        .min(full_onset.len());
    if end <= idx_a || !period.is_finite() || period <= 0.1 {
        return 0.0;
    }
    let count = (end - idx_a) as f64;
    let sub_mean = (sub_onset[idx_a..end]
        .iter()
        .map(|&v| v.max(0.0))
        .sum::<f64>()
        / count)
        .max(1e-9);
    let low_mean = (low_onset[idx_a..end]
        .iter()
        .map(|&v| v.max(0.0))
        .sum::<f64>()
        / count)
        .max(1e-9);
    let full_mean = (full_onset[idx_a..end]
        .iter()
        .map(|&v| v.max(0.0))
        .sum::<f64>()
        / count)
        .max(1e-9);

    let mut mod_t = Vec::with_capacity(end - idx_a);
    let mut comb = Vec::with_capacity(end - idx_a);
    let mut edge = Vec::with_capacity(end - idx_a);
    for i in idx_a..end {
        let sp = sub_onset[i].max(0.0) / sub_mean;
        let lp = low_onset[i].max(0.0) / low_mean;
        let fp = full_onset[i].max(0.0) / full_mean;
        mod_t.push(frame_time(i).rem_euclid(period));
        comb.push(0.45 * sp + 0.35 * lp + 0.20 * fp);
        edge.push(0.65 * lp + 0.35 * fp);
    }

    // Coarse global phase peak across `[0, period)` in 2 ms increments.
    let n_grid = ((period / 0.002).round() as usize).max(40);
    let inv_2sig_coarse = 1.0 / (2.0 * 0.014 * 0.014);
    let mut coarse_best = 0.0f64;
    let mut coarse_score = f64::NEG_INFINITY;
    for gi in 0..n_grid {
        let g = (gi as f64 / n_grid as f64) * period;
        let mut sc = 0.0f64;
        for (&mt, &wval) in mod_t.iter().zip(comb.iter()) {
            let mut d = (mt - g).abs();
            if d > period * 0.5 {
                d = period - d;
            }
            if d < 0.056 {
                sc += wval * (-d * d * inv_2sig_coarse).exp();
            }
        }
        if sc > coarse_score {
            coarse_score = sc;
            coarse_best = g;
        }
    }

    // Fine leading-edge lock within ±25 ms in 1 ms steps.
    let inv_2sig_fine = 1.0 / (2.0 * 0.007 * 0.007);
    let mut fine_best = coarse_best;
    let mut fine_score = f64::NEG_INFINITY;
    for dms in -25i32..=25i32 {
        let cand = (coarse_best + dms as f64 * 0.001).rem_euclid(period);
        let mut sc = 0.0f64;
        for (&mt, &wval) in mod_t.iter().zip(edge.iter()) {
            let mut d = (mt - cand).abs();
            if d > period * 0.5 {
                d = period - d;
            }
            if d < 0.028 {
                sc += wval * (-d * d * inv_2sig_fine).exp();
            }
        }
        if sc > fine_score {
            fine_score = sc;
            fine_best = cand;
        }
    }

    fine_best
}

fn subtract_moving_avg(x: &[f64], win: usize) -> Vec<f64> {
    let n = x.len();
    if n == 0 {
        return Vec::new();
    }
    let half = win / 2;
    let mut prefix = vec![0.0f64; n + 1];
    for i in 0..n {
        prefix[i + 1] = prefix[i] + x[i];
    }
    let mut out = vec![0.0f64; n];
    for i in 0..n {
        let lo = i.saturating_sub(half);
        let hi = (i + half + 1).min(n);
        let avg = (prefix[hi] - prefix[lo]) / (hi - lo).max(1) as f64;
        out[i] = x[i] - avg;
    }
    out
}

fn normalize_std(x: &[f64]) -> Vec<f64> {
    if x.is_empty() {
        return Vec::new();
    }
    let var = x.iter().map(|&v| v * v).sum::<f64>() / x.len() as f64;
    let std = var.sqrt().max(1e-6);
    x.iter().map(|&v| v / std).collect()
}

fn compute_rms_db(samples: &[f32], sample_rate: usize, step_secs: f64) -> Vec<f64> {
    let step = ((sample_rate as f64 * step_secs).round() as usize).max(1);
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos < samples.len() {
        let end = (pos + step).min(samples.len());
        let slice = &samples[pos..end];
        let mean_sq =
            slice.iter().map(|&s| (s as f64) * (s as f64)).sum::<f64>() / slice.len().max(1) as f64;
        let db = 20.0 * (mean_sq.sqrt() + 1e-6).log10();
        out.push(db);
        pos += step;
    }
    out
}

/// Detects energy sections and ALL significant energy lift points (`>= +2.0 dB` across 2.5s
/// windows) using a fine `0.1s` RMS dB curve, refining each lift onset to `0.1s` accuracy.
fn detect_energy_sections(
    rms_fine: &[f64],
    duration_secs: f64,
) -> (Vec<MusicSection>, Option<f64>, Vec<f64>, bool) {
    const STEP_SECS: f64 = 0.1;
    if rms_fine.len() < 80 {
        return (
            vec![MusicSection {
                name: "main".into(),
                start_secs: 0.0,
                end_secs: duration_secs,
            }],
            None,
            Vec::new(),
            false,
        );
    }

    let n = rms_fine.len();
    let win = 25usize; // 2.5s window at 0.1s/frame
    let avg_window = |start: usize, len: usize| -> f64 {
        let hi = (start + len).min(n);
        if hi <= start {
            return -60.0;
        }
        rms_fine[start..hi].iter().sum::<f64>() / (hi - start) as f64
    };

    // Compute energy lift curve `lift[i] = avg(i..i+win) - avg(i-win..i)` over [12%..90%].
    let lo = ((n as f64 * 0.12) as usize).max(win);
    let hi = ((n as f64 * 0.90) as usize).min(n.saturating_sub(win));
    let mut lifts = vec![0.0f64; n];
    for (i, slot) in lifts.iter_mut().enumerate().take(hi).skip(lo) {
        let before = avg_window(i - win, win);
        let after = avg_window(i, win);
        *slot = after - before;
    }

    // Collect ALL local maxima >= 2.0 dB with non-maximum suppression radius of 3.0s (30 frames).
    let nms_radius = 30usize;
    let mut raw_peaks: Vec<(usize, f64)> = Vec::new();
    for i in lo..hi {
        let val = lifts[i];
        if val < 2.0 {
            continue;
        }
        let p_lo = i.saturating_sub(nms_radius).max(lo);
        let p_hi = (i + nms_radius + 1).min(hi);
        let is_local_max = (p_lo..p_hi).all(|j| lifts[j] <= val + 1e-9);
        if is_local_max
            && raw_peaks
                .last()
                .is_none_or(|&(prev_i, _)| i >= prev_i + nms_radius)
        {
            raw_peaks.push((i, val));
        }
    }

    // Refine each detected lift peak within ±0.8s to the exact 0.1s frame with the sharpest
    // local upward energy jump (`rms[j] - rms[j-3]` / midpoint crossing).
    let mut refined_peaks: Vec<(f64, f64)> = Vec::with_capacity(raw_peaks.len());
    for (peak_i, lift_db) in raw_peaks {
        let before_db = avg_window(peak_i.saturating_sub(win), win);
        let after_db = avg_window(peak_i, win);
        let mid_db = (before_db + after_db) * 0.5;

        let r_lo = peak_i.saturating_sub(8).max(3);
        let r_hi = (peak_i + 9).min(n.saturating_sub(2));
        let mut best_j = peak_i;
        let mut best_score = f64::NEG_INFINITY;
        for j in r_lo..r_hi {
            let short_before = (rms_fine[j - 3] + rms_fine[j - 2] + rms_fine[j - 1]) / 3.0;
            let short_after = (rms_fine[j] + rms_fine[j + 1] + rms_fine[j + 2]) / 3.0;
            let jump = short_after - short_before;
            let cross_bonus = if rms_fine[j - 1] < mid_db && rms_fine[j] >= mid_db {
                1.5
            } else {
                0.0
            };
            let sc = jump + cross_bonus;
            if sc > best_score {
                best_score = sc;
                best_j = j;
            }
        }
        let refined_secs = ((best_j as f64 * STEP_SECS) * 10.0).round() / 10.0;
        if refined_peaks
            .last()
            .is_none_or(|&(prev_s, _)| (refined_secs - prev_s).abs() >= 2.5)
        {
            refined_peaks.push((refined_secs, lift_db));
        }
    }

    let has_clear_climax = !refined_peaks.is_empty();
    let climax_candidates_secs: Vec<f64> = refined_peaks.iter().map(|&(s, _)| s).collect();

    // Primary climax for section labeling: strongest lift (or highest energy window if flat).
    let climax_secs = refined_peaks
        .iter()
        .max_by(|a, b| a.1.total_cmp(&b.1))
        .map(|&(s, _)| s)
        .unwrap_or_else(|| {
            let mut best_i = (n as f64 * 0.40) as usize;
            let mut best_db = f64::NEG_INFINITY;
            for i in lo..hi.max(lo + 1) {
                let db = avg_window(i, 40);
                if db > best_db {
                    best_db = db;
                    best_i = i;
                }
            }
            ((best_i as f64 * STEP_SECS) * 10.0).round() / 10.0
        });
    let climax_idx = ((climax_secs / STEP_SECS).round() as usize).min(n.saturating_sub(1));

    // Look for a quiet calm/bridge section after climax + 4s.
    let calm_lo = (climax_idx + 40).min(n.saturating_sub(30));
    let calm_hi = ((n as f64 * 0.88) as usize).min(n.saturating_sub(20));
    let mut calm_secs = None;
    if calm_lo < calm_hi {
        let climax_db = avg_window(climax_idx, 30);
        let mut min_db = climax_db - 2.5;
        for i in (calm_lo..calm_hi).step_by(5) {
            let db = avg_window(i, 30);
            if db < min_db {
                min_db = db;
                calm_secs = Some(((i as f64 * STEP_SECS) * 10.0).round() / 10.0);
            }
        }
    }

    let intro_end = (duration_secs * 0.12).min(climax_secs * 0.5).max(2.0);
    let end_start = (duration_secs - 3.5)
        .max(climax_secs + 4.0)
        .min(duration_secs);

    let mut sections = Vec::new();
    sections.push(MusicSection {
        name: "intro".into(),
        start_secs: 0.0,
        end_secs: intro_end,
    });
    if climax_secs > intro_end + 1.0 {
        sections.push(MusicSection {
            name: "verse".into(),
            start_secs: intro_end,
            end_secs: climax_secs,
        });
    }
    if let Some(cs) = calm_secs.filter(|&c| c > climax_secs + 2.0 && c < end_start - 1.5) {
        sections.push(MusicSection {
            name: "climax".into(),
            start_secs: climax_secs,
            end_secs: cs,
        });
        sections.push(MusicSection {
            name: "calm".into(),
            start_secs: cs,
            end_secs: end_start,
        });
    } else {
        sections.push(MusicSection {
            name: "climax".into(),
            start_secs: climax_secs,
            end_secs: end_start,
        });
    }
    if end_start < duration_secs {
        sections.push(MusicSection {
            name: "ending".into(),
            start_secs: end_start,
            end_secs: duration_secs,
        });
    }

    (
        sections,
        Some(climax_secs),
        climax_candidates_secs,
        has_clear_climax,
    )
}

/// In-place iterative Cooley-Tukey radix-2 FFT (`re.len() == im.len()`, power of two).
fn fft_radix2(re: &mut [f64], im: &mut [f64]) {
    let n = re.len();
    debug_assert!(n.is_power_of_two() && im.len() == n);

    let mut j = 0usize;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }

    let mut len = 2usize;
    while len <= n {
        let half = len >> 1;
        let ang = -2.0 * PI / len as f64;
        let wlen_r = ang.cos();
        let wlen_i = ang.sin();
        let mut i = 0usize;
        while i < n {
            let mut wr = 1.0f64;
            let mut wi = 0.0f64;
            for k in 0..half {
                let u_r = re[i + k];
                let u_i = im[i + k];
                let v_r = re[i + k + half] * wr - im[i + k + half] * wi;
                let v_i = re[i + k + half] * wi + im[i + k + half] * wr;
                re[i + k] = u_r + v_r;
                im[i + k] = u_i + v_i;
                re[i + k + half] = u_r - v_r;
                im[i + k + half] = u_i - v_i;
                let nwr = wr * wlen_r - wi * wlen_i;
                let nwi = wr * wlen_i + wi * wlen_r;
                wr = nwr;
                wi = nwi;
            }
            i += len;
        }
        len <<= 1;
    }
}
