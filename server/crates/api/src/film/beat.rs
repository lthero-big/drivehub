//! Audio beat, tempo (BPM), phase, section/climax detection, C2PA marker inspection,
//! and template-to-music alignment (RHEA-987).
//!
//! Uses a pure-Rust 1024-point radix-2 FFT over 22.05 kHz mono PCM decoded via `ffmpeg`
//! (hop 110 samples ≈ 5 ms frame resolution), matching the algorithm in `ref/beat.py`
//! with harmonic-comb tempo disambiguation and RMS energy section segmentation.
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
    for chunk in raw.chunks_exact(4) {
        let v = f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        samples.push(if v.is_finite() { v } else { 0.0 });
    }
    Ok(samples)
}

/// Analyzes an audio file on disk and detects its BPM, beat grid, and energy sections.
/// If `bpm_hint` is provided (e.g. from `manifest.json` or template target), searches a
/// focused window around `bpm_hint` first (handling ±10% real-world tempo drift such as
/// `film-2` 80.9 BPM / `film-3` 70.93 BPM) while still reporting the actual measured tempo.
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
            beat_confidence: 0.0,
            is_silent: true,
        });
    }

    // 1. Precompute Hann window.
    let hann: Vec<f64> = (0..FFT_SIZE)
        .map(|k| 0.5 * (1.0 - (2.0 * PI * k as f64 / (FFT_SIZE - 1) as f64).cos()))
        .collect();

    let num_frames = (samples.len() - FFT_SIZE) / HOP_SIZE + 1;
    if num_frames < 20 {
        return Err("音频帧数不足，无法检测节拍".into());
    }
    let half_bins = FFT_SIZE / 2 + 1;
    let mut prev_log = vec![0.0f64; half_bins];
    let mut full_onset = vec![0.0f64; num_frames.saturating_sub(1)];
    let mut low_onset = vec![0.0f64; num_frames.saturating_sub(1)];
    let mut re = vec![0.0f64; FFT_SIZE];
    let mut im = vec![0.0f64; FFT_SIZE];

    for f in 0..num_frames {
        let start = f * HOP_SIZE;
        for i in 0..FFT_SIZE {
            re[i] = samples[start + i] as f64 * hann[i];
            im[i] = 0.0;
        }
        fft_radix2(&mut re, &mut im);

        let mut f_flux = 0.0f64;
        let mut l_flux = 0.0f64;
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
            }
            prev_log[b] = lg;
        }
        if f > 0 {
            full_onset[f - 1] = f_flux;
            low_onset[f - 1] = l_flux;
        }
    }

    // 2. Subtract slow moving average (~2.0s window, well below 60 BPM so slow 70-85 BPM tempos
    // are never attenuated relative to their 2x harmonic) and normalize full + low onset streams.
    let frame_rate = sr / HOP_SIZE as f64;
    let smooth_win = ((2.0 * frame_rate).round() as usize).max(21);
    let full_hp = subtract_moving_avg(&full_onset, smooth_win);
    let low_hp = subtract_moving_avg(&low_onset, smooth_win);

    let full_norm = normalize_std(&full_hp);
    let low_norm = normalize_std(&low_hp);
    let onset: Vec<f64> = full_norm
        .iter()
        .zip(low_norm.iter())
        .map(|(&f, &l)| 0.55 * l + 0.45 * f)
        .collect();

    // Determine active interior analysis window (skip trailing fade-out silence).
    let rms_half = compute_rms_db(samples, sample_rate, 0.5);
    let peak_db = rms_half.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let active_start_s = rms_half
        .iter()
        .position(|&db| db > peak_db - 22.0)
        .map(|i| i as f64 * 0.5)
        .unwrap_or(0.0);
    let active_end_s = rms_half
        .iter()
        .rposition(|&db| db > peak_db - 20.0)
        .map(|i| ((i + 1) as f64 * 0.5).min(duration_secs))
        .unwrap_or(duration_secs);
    let (win_start_s, win_end_s) = if active_end_s - active_start_s >= 8.0 {
        // Trim 1s at each edge when track is long enough to avoid soft intros/outros.
        let a = (active_start_s + 1.0).min(active_end_s - 6.0);
        let b = (active_end_s - 1.0).max(a + 6.0);
        (a, b)
    } else {
        (0.0, duration_secs)
    };

    let idx_a = ((win_start_s * frame_rate).floor() as usize).min(onset.len().saturating_sub(1));
    let idx_b = ((win_end_s * frame_rate).ceil() as usize).min(onset.len());

    // Frame `i` in `onset` is the positive spectral flux from STFT frame `i` -> `i+1`.
    // A sharp transient at timestamp `t0` produces peak spectral flux when the rising slope of
    // the Hann window of frame `i+1` reaches `t0`, which occurs ~0.30 * FFT_SIZE/sr after frame
    // `i+1` start (calibrated against impulse/kick ground truth to <5 ms error).
    let frame_time =
        |i: usize| -> f64 { ((i + 1) * HOP_SIZE) as f64 / sr + 0.30 * (FFT_SIZE as f64 / sr) };

    // 3. Tempo search: coarse 0.1 BPM sweep -> fine 0.02 BPM refinement.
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
        let (mag1, mag2, _) = comb_response(&onset, idx_a, idx_b, frame_time, bpm);
        let prior = if use_prior {
            0.85 + 0.15 * (-0.5 * ((bpm - 104.0) / 36.0).powi(2)).exp()
        } else {
            1.0
        };
        let score = (mag1 + 0.25 * mag2) * prior;
        sum_score += score;
        score_count += 1;
        if score > best_score {
            best_score = score;
            best_bpm = bpm;
        }
    }

    // Octave disambiguation when no BPM hint is given: if the raw peak lands at double-time
    // (> 134 BPM) while its half-tempo fundamental (>= 65 BPM) carries strong energy in the
    // onset / low-frequency drum envelope, prefer the musical fundamental tempo.
    if bpm_hint.is_none() && best_bpm > 134.0 {
        let half_bpm = best_bpm * 0.5;
        if half_bpm >= 65.0 {
            let (half_m1, half_m2, _) = comb_response(&onset, idx_a, idx_b, frame_time, half_bpm);
            let (full_m1, _, _) = comb_response(&onset, idx_a, idx_b, frame_time, best_bpm);
            let (half_low, _, _) = comb_response(&low_norm, idx_a, idx_b, frame_time, half_bpm);
            let (full_low, _, _) = comb_response(&low_norm, idx_a, idx_b, frame_time, best_bpm);
            if half_m1 >= full_m1 * 0.72
                || half_low >= full_low * 0.78
                || (half_m1 + 0.25 * half_m2) >= full_m1 * 0.90
            {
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
    let mut best_phase_rad = 0.0f64;
    let mut best_mag1 = 0.0f64;
    for s in 0..=fine_steps {
        let bpm = fine_min + s as f64 * 0.02;
        let (mag1, mag2, phase_rad) = comb_response(&onset, idx_a, idx_b, frame_time, bpm);
        let score = mag1 + 0.25 * mag2;
        if score > best_fine_score {
            best_fine_score = score;
            best_fine_bpm = bpm;
            best_phase_rad = phase_rad;
            best_mag1 = mag1;
        }
    }

    let mean_score = if score_count > 0 {
        sum_score / score_count as f64
    } else {
        1.0
    };
    // Ratio of peak comb magnitude to average background comb magnitude -> confidence in [0, 1].
    let peak_ratio = (best_fine_score / mean_score.max(1e-6)).max(0.0);
    let onset_energy =
        onset[idx_a..idx_b].iter().map(|&v| v.abs()).sum::<f64>() / (idx_b - idx_a).max(1) as f64;
    let coherence =
        (best_mag1 / ((idx_b - idx_a).max(1) as f64 * onset_energy.max(1e-6))).clamp(0.0, 1.0);
    let beat_confidence =
        (((peak_ratio - 1.3) / 4.5).clamp(0.0, 1.0) * 0.6 + coherence * 0.4).clamp(0.0, 1.0);

    let bpm = (best_fine_bpm * 100.0).round() / 100.0;
    let period = 60.0 / bpm;

    // 4. Phase estimate from Fourier angle + fine ±25ms onset-peak lock for sub-10ms accuracy.
    let raw_phase = (-best_phase_rad / (2.0 * PI)).rem_euclid(1.0) * period;
    let beat0_secs = refine_phase_on_onsets(
        &low_onset,
        &full_onset,
        idx_a,
        idx_b,
        frame_rate,
        period,
        raw_phase,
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

    // 6. Segment energy sections and locate climax / quiet bridge.
    let (sections, climax_secs) = detect_energy_sections(&rms_half, duration_secs);

    Ok(BeatAnalysis {
        bpm,
        beat0_secs: (beat0_secs * 10000.0).round() / 10000.0,
        duration_secs: (duration_secs * 1000.0).round() / 1000.0,
        beats,
        sections,
        climax_secs,
        beat_confidence: (beat_confidence * 1000.0).round() / 1000.0,
        is_silent: false,
    })
}

/// Aligns a freshly analyzed (e.g. AI-composed) audio track to `template`, shifting `beat0`
/// onto the downbeat that best aligns the track's detected climax with the template's `Hero`
/// section while verifying BPM compatibility and duration bounds (`28–33s`).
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

    // Need enough audio to cover at least 94% of template duration (small tail can fade cleanly).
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

    // Choose the starting beat index in `analysis.beats` that leaves enough remaining audio
    // AND aligns detected climax as closely as possible to `target_hero_secs`.
    let max_start_secs = (analysis.duration_secs - est_dur).max(0.0);
    let mut best_start_idx = 0usize;
    let mut best_cost = f64::INFINITY;

    for (idx, &t0) in analysis.beats.iter().enumerate() {
        if t0 > max_start_secs + 0.35 {
            break;
        }
        let mut cost = t0 * 0.15; // slight preference for minimal trimming when equally aligned
        if let (Some(climax), Some(want_hero)) = (analysis.climax_secs, target_hero_secs) {
            let shifted_climax = climax - t0;
            cost += (shifted_climax - want_hero).abs();
        }
        if cost < best_cost {
            best_cost = cost;
            best_start_idx = idx;
        }
    }

    let mut aligned_beats: Vec<f64> = analysis.beats[best_start_idx..].to_vec();
    let trim_start_secs = aligned_beats.first().copied().unwrap_or(0.0);

    // Ensure beat list covers `total_beats + 2` (extrapolate at measured period if audio ends slightly early).
    let period = 60.0 / analysis.bpm;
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

fn refine_phase_on_onsets(
    low_onset: &[f64],
    full_onset: &[f64],
    idx_a: usize,
    idx_b: usize,
    frame_rate: f64,
    period: f64,
    init_phase: f64,
) -> f64 {
    let n = low_onset.len().min(full_onset.len());
    if n == 0 || idx_b <= idx_a {
        return init_phase.rem_euclid(period);
    }
    let start_t = idx_a as f64 / frame_rate;
    let end_t = idx_b as f64 / frame_rate;
    let max_l = low_onset[idx_a..idx_b]
        .iter()
        .copied()
        .fold(1e-6f64, f64::max);
    let max_f = full_onset[idx_a..idx_b]
        .iter()
        .copied()
        .fold(1e-6f64, f64::max);
    let onset_lag = 0.30 * (FFT_SIZE as f64 / SAMPLE_RATE as f64);

    let mut best_phase = init_phase.rem_euclid(period);
    let mut best_val = f64::NEG_INFINITY;

    // Fine ±35 ms sweep in 1 ms increments.
    for delta_ms in -35..=35 {
        let ph = (init_phase + delta_ms as f64 * 0.001).rem_euclid(period);
        let first_k = ((start_t - ph) / period).ceil().max(0.0) as usize;
        let mut acc = 0.0f64;
        let mut cnt = 0usize;
        let mut k = first_k;
        loop {
            let t = ph + k as f64 * period;
            if t >= end_t {
                break;
            }
            // Account for STFT onset rise offset when mapping beat timestamp to onset index.
            let raw_idx = ((t - onset_lag) * frame_rate).round() as isize;
            if raw_idx >= 0 && (raw_idx as usize) < n {
                let ii = raw_idx as usize;
                // Small 3-frame triangular kernel (~15ms) for smooth peak locking.
                let mut local = 0.0f64;
                for off in -1isize..=1 {
                    let j = (ii as isize + off).clamp(0, n as isize - 1) as usize;
                    let w = if off == 0 { 1.0 } else { 0.5 };
                    local += w * (0.65 * low_onset[j] / max_l + 0.35 * full_onset[j] / max_f);
                }
                acc += local;
                cnt += 1;
            }
            k += 1;
        }
        if cnt > 0 && acc > best_val {
            best_val = acc;
            best_phase = ph;
        }
    }
    best_phase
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

fn detect_energy_sections(
    rms_half: &[f64],
    duration_secs: f64,
) -> (Vec<MusicSection>, Option<f64>) {
    if rms_half.len() < 16 {
        return (
            vec![MusicSection {
                name: "main".into(),
                start_secs: 0.0,
                end_secs: duration_secs,
            }],
            None,
        );
    }

    let n = rms_half.len();
    let win = 6usize; // 3.0s window
    let avg_window = |start: usize, len: usize| -> f64 {
        let hi = (start + len).min(n);
        if hi <= start {
            return -60.0;
        }
        rms_half[start..hi].iter().sum::<f64>() / (hi - start) as f64
    };

    // Locate strongest energy lift (drop/climax) between 20% and 75% of track duration.
    let lo = (n as f64 * 0.20) as usize;
    let hi = ((n as f64 * 0.75) as usize).min(n.saturating_sub(win));
    let mut best_climax_idx = None;
    let mut best_lift = 1.5f64; // at least +1.5 dB energy lift to count as a drop
    for i in lo.max(win)..hi {
        let before = avg_window(i - win, win);
        let after = avg_window(i, win);
        let lift = after - before;
        if lift > best_lift {
            best_lift = lift;
            best_climax_idx = Some(i);
        }
    }

    // Fallback: loudest 4s window in the middle of the track if overall energy is steady.
    let climax_idx = best_climax_idx.unwrap_or_else(|| {
        let mut best_i = (n as f64 * 0.40) as usize;
        let mut best_db = f64::NEG_INFINITY;
        for i in lo..hi.max(lo + 1) {
            let db = avg_window(i, 8);
            if db > best_db {
                best_db = db;
                best_i = i;
            }
        }
        best_i
    });
    let climax_secs = climax_idx as f64 * 0.5;

    // Look for a quiet calm/bridge section after climax + 4s.
    let calm_lo = (climax_idx + 8).min(n.saturating_sub(6));
    let calm_hi = ((n as f64 * 0.85) as usize).min(n.saturating_sub(4));
    let mut calm_secs = None;
    if calm_lo < calm_hi {
        let climax_db = avg_window(climax_idx, 6);
        let mut min_db = climax_db - 2.5;
        for i in calm_lo..calm_hi {
            let db = avg_window(i, 6);
            if db < min_db {
                min_db = db;
                calm_secs = Some(i as f64 * 0.5);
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

    (sections, Some(climax_secs))
}

/// In-place iterative Cooley-Tukey radix-2 FFT (`re.len() == im.len()`, power of two).
fn fft_radix2(re: &mut [f64], im: &mut [f64]) {
    let n = re.len();
    debug_assert!(n.is_power_of_two() && im.len() == n);

    // Bit-reversal permutation.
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
