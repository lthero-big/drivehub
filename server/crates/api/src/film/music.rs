//! Music catalog (audio file + beat table + section timeline), `manifest.json` loader with
//! automatic cached beat/section detection (RHEA-987), per-user AI-composed track storage,
//! and procedural test-audio synthesizer for fallback when the official library is empty.
//!
//! Official tracks can be dropped into `<data_dir>/films/music/` (or legacy alias
//! `<data_dir>/film/music/`) either as:
//! - `manifest.json` (array of track descriptors referencing local audio files, e.g. from `film-music.zip`), OR
//! - `<id>.json` sidecars referencing a local audio file (`mp3`/`wav`/`m4a`/`flac`/`ogg`).
//!
//! Tracks that lack an explicit `beats` array automatically run beat & section detection via
//! `film::beat` and cache the computed beat table under `<cache_dir>/beats_cache/`.
use crate::film::beat::{analyze_audio_file, detect_audio_c2pa, BeatAnalysis};
use crate::film::schema::{validate_template, FilmTemplate, MusicSection, MusicTrack};
use serde::{Deserialize, Serialize};
use std::f64::consts::PI;
use std::path::{Path, PathBuf};

pub const TEST_TRACK_FAST_120: &str = "test_upbeat_120";
pub const TEST_TRACK_FILM_75: &str = "test_lofi_75";
pub const TEST_TRACK_TRAVEL_96: &str = "test_cinematic_96";

#[derive(Debug, Clone)]
pub struct ResolvedTrack {
    pub meta: MusicTrack,
    pub audio_path: PathBuf,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct ExternalTrackSidecar {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub suggested_template: Option<String>,
    #[serde(default)]
    pub bpm: Option<f64>,
    #[serde(default)]
    pub bpm_measured: Option<f64>,
    #[serde(default)]
    pub bpm_requested: Option<f64>,
    #[serde(default)]
    pub duration_secs: Option<f64>,
    #[serde(default)]
    pub is_test: bool,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub is_ai_generated: Option<bool>,
    #[serde(default)]
    pub has_c2pa: Option<bool>,
    #[serde(default)]
    pub synthid_watermarked: Option<bool>,
    #[serde(default)]
    pub sha256: Option<String>,
    #[serde(default)]
    pub beats: Vec<f64>,
    #[serde(default)]
    pub sections: Vec<MusicSection>,
    pub audio_file: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CachedBeatEntry {
    file_sig: String,
    has_c2pa: bool,
    analysis: BeatAnalysis,
}

fn uniform_beats(bpm: f64, count: usize, offset: f64) -> Vec<f64> {
    let step = 60.0 / bpm;
    (0..=count).map(|i| offset + i as f64 * step).collect()
}

pub fn builtin_test_tracks() -> Vec<MusicTrack> {
    vec![
        MusicTrack {
            id: TEST_TRACK_FAST_120.into(),
            title: "节奏脉冲 120 BPM（测试用途）".into(),
            description: "程序合成测试配乐，120 BPM 强节拍鼓点，用于曲库为空时的回退与卡点验证。"
                .into(),
            bpm: 120.0,
            duration_secs: 33.0,
            is_test: true,
            suggested_template: Some("fast_beat".into()),
            source: Some("内置测试音".into()),
            is_ai_generated: false,
            has_c2pa: false,
            synthid_watermarked: false,
            beats: uniform_beats(120.0, 66, 0.0),
            sections: vec![
                MusicSection {
                    name: "intro".into(),
                    start_secs: 0.0,
                    end_secs: 2.0,
                },
                MusicSection {
                    name: "day".into(),
                    start_secs: 2.0,
                    end_secs: 10.0,
                },
                MusicSection {
                    name: "quick".into(),
                    start_secs: 10.0,
                    end_secs: 12.0,
                },
                MusicSection {
                    name: "hero".into(),
                    start_secs: 12.0,
                    end_secs: 16.0,
                },
                MusicSection {
                    name: "city".into(),
                    start_secs: 16.0,
                    end_secs: 20.0,
                },
                MusicSection {
                    name: "calm".into(),
                    start_secs: 20.0,
                    end_secs: 24.0,
                },
                MusicSection {
                    name: "again".into(),
                    start_secs: 24.0,
                    end_secs: 28.0,
                },
                MusicSection {
                    name: "ending".into(),
                    start_secs: 28.0,
                    end_secs: 31.0,
                },
            ],
        },
        MusicTrack {
            id: TEST_TRACK_FILM_75.into(),
            title: "温暖胶片 75 BPM（测试用途）".into(),
            description: "程序合成测试配乐，75 BPM 舒缓电钢和弦，用于曲库为空时的回退与验证。"
                .into(),
            bpm: 75.0,
            duration_secs: 33.6,
            is_test: true,
            suggested_template: Some("daily_film".into()),
            source: Some("内置测试音".into()),
            is_ai_generated: false,
            has_c2pa: false,
            synthid_watermarked: false,
            beats: uniform_beats(75.0, 42, 0.0),
            sections: vec![
                MusicSection {
                    name: "intro".into(),
                    start_secs: 0.0,
                    end_secs: 6.0,
                },
                MusicSection {
                    name: "verse".into(),
                    start_secs: 6.0,
                    end_secs: 16.0,
                },
                MusicSection {
                    name: "hero".into(),
                    start_secs: 16.0,
                    end_secs: 22.4,
                },
                MusicSection {
                    name: "calm".into(),
                    start_secs: 22.4,
                    end_secs: 28.4,
                },
                MusicSection {
                    name: "ending".into(),
                    start_secs: 28.4,
                    end_secs: 31.2,
                },
            ],
        },
        MusicTrack {
            id: TEST_TRACK_TRAVEL_96.into(),
            title: "远行旋律 96 BPM（测试用途）".into(),
            description:
                "程序合成测试配乐，96 BPM 渐进脉冲与宽阔和声，用于曲库为空时的回退与验证。".into(),
            bpm: 96.0,
            duration_secs: 32.5,
            is_test: true,
            suggested_template: Some("travel_epic".into()),
            source: Some("内置测试音".into()),
            is_ai_generated: false,
            has_c2pa: false,
            synthid_watermarked: false,
            beats: uniform_beats(96.0, 52, 0.0),
            sections: vec![
                MusicSection {
                    name: "intro".into(),
                    start_secs: 0.0,
                    end_secs: 3.75,
                },
                MusicSection {
                    name: "verse".into(),
                    start_secs: 3.75,
                    end_secs: 12.5,
                },
                MusicSection {
                    name: "hero".into(),
                    start_secs: 12.5,
                    end_secs: 17.5,
                },
                MusicSection {
                    name: "climax".into(),
                    start_secs: 17.5,
                    end_secs: 23.75,
                },
                MusicSection {
                    name: "calm".into(),
                    start_secs: 23.75,
                    end_secs: 26.25,
                },
                MusicSection {
                    name: "ending".into(),
                    start_secs: 26.25,
                    end_secs: 30.0,
                },
            ],
        },
    ]
}

pub fn default_music_for_template(template_id: &str) -> &'static str {
    match template_id {
        "daily_film" => TEST_TRACK_FILM_75,
        "travel_epic" => TEST_TRACK_TRAVEL_96,
        _ => TEST_TRACK_FAST_120,
    }
}

/// Returns the deterministic ID for a tempo-matched procedural test track when no library or
/// fixed built-in track passes `validate_template` (e.g. 62 / 100 / 140 BPM custom templates).
pub fn dynamic_test_track_id(bpm: f64) -> String {
    let clamped = bpm.clamp(50.0, 180.0);
    let x10 = (clamped * 10.0).round() as u32;
    format!("test_synth_{x10}")
}

fn build_dynamic_test_track(id: &str) -> Option<MusicTrack> {
    let suffix = id.strip_prefix("test_synth_")?;
    let x10: u32 = suffix.parse().ok()?;
    let bpm = x10 as f64 / 10.0;
    if !(50.0..=180.0).contains(&bpm) {
        return None;
    }
    let duration_secs = 36.0;
    let beat_count = ((duration_secs * bpm / 60.0).ceil() as usize).max(16);
    Some(MusicTrack {
        id: id.to_string(),
        title: format!("节拍测试音 {:.1} BPM（测试用途）", bpm),
        description: format!(
            "按模板速度（{:.1} BPM）动态合成的兜底测试配乐，用于曲库无兼容时长曲目时确保成片正常生成。",
            bpm
        ),
        bpm,
        duration_secs,
        is_test: true,
        suggested_template: None,
        source: Some("内置测试音".into()),
        is_ai_generated: false,
        has_c2pa: false,
        synthid_watermarked: false,
        beats: uniform_beats(bpm, beat_count, 0.0),
        sections: vec![
            MusicSection {
                name: "intro".into(),
                start_secs: 0.0,
                end_secs: 4.0,
            },
            MusicSection {
                name: "verse".into(),
                start_secs: 4.0,
                end_secs: 12.0,
            },
            MusicSection {
                name: "hero".into(),
                start_secs: 12.0,
                end_secs: 20.0,
            },
            MusicSection {
                name: "calm".into(),
                start_secs: 20.0,
                end_secs: 26.0,
            },
            MusicSection {
                name: "ending".into(),
                start_secs: 26.0,
                end_secs: 33.0,
            },
        ],
    })
}

/// Selects the best default track ID for `template`, strictly filtering to tracks that pass
/// `validate_template(template, Some(track)).valid`:
/// 1. Official (non-test) tracks that pass `validate_template` — preferring `suggested_template`,
///    then within ±15% BPM, then closest BPM.
/// 2. If no official track fits the template's duration/tempo constraints, built-in test tracks
///    that pass `validate_template`.
/// 3. If still none fits (e.g. custom 62 / 100 / 140 BPM templates), returns a tempo-matched
///    dynamic test track ID (`test_synth_<bpm_x10>`) synthesized on demand.
pub fn select_default_music(
    music_dir: &Path,
    cache_dir: &Path,
    ffmpeg_bin: &str,
    template: &FilmTemplate,
    seed: u64,
    exclude_id: Option<&str>,
) -> String {
    let tracks = list_tracks_with_cache(music_dir, cache_dir, ffmpeg_bin, None);
    let official_valid: Vec<&MusicTrack> = tracks
        .iter()
        .filter(|t| !t.is_test && validate_template(template, Some(t)).valid)
        .collect();

    if !official_valid.is_empty() {
        // 1. Prefer compatible official tracks tagged for this template.
        let mut matching: Vec<&MusicTrack> = official_valid
            .iter()
            .copied()
            .filter(|t| t.suggested_template.as_deref() == Some(template.id.as_str()))
            .collect();

        // 2. Otherwise prefer compatible official tracks within ±15% BPM.
        if matching.is_empty() {
            matching = official_valid
                .iter()
                .copied()
                .filter(|t| (t.bpm - template.bpm).abs() / template.bpm.max(1.0) <= 0.15)
                .collect();
        }

        // 3. Otherwise take compatible official tracks closest in BPM.
        if matching.is_empty() {
            let mut by_bpm = official_valid;
            by_bpm.sort_by(|a, b| {
                (a.bpm - template.bpm)
                    .abs()
                    .total_cmp(&(b.bpm - template.bpm).abs())
            });
            let best_diff = (by_bpm[0].bpm - template.bpm).abs();
            matching = by_bpm
                .into_iter()
                .filter(|t| (t.bpm - template.bpm).abs() <= best_diff + 5.0)
                .collect();
        }

        // 4. When rotating ("换一版"), exclude previous track if another compatible track exists.
        if let Some(ex) = exclude_id {
            let filtered: Vec<&MusicTrack> =
                matching.iter().copied().filter(|t| t.id != ex).collect();
            if !filtered.is_empty() {
                matching = filtered;
            }
        }

        let idx = (seed as usize) % matching.len();
        return matching[idx].id.clone();
    }

    // Fallback: compatible built-in test tracks (preferring exact template tag, then closest BPM).
    let builtins = builtin_test_tracks();
    let valid_builtins: Vec<&MusicTrack> = builtins
        .iter()
        .filter(|t| validate_template(template, Some(t)).valid)
        .collect();
    if !valid_builtins.is_empty() {
        let mut matching: Vec<&MusicTrack> = valid_builtins
            .iter()
            .copied()
            .filter(|t| t.suggested_template.as_deref() == Some(template.id.as_str()))
            .collect();
        if matching.is_empty() {
            let mut by_bpm = valid_builtins;
            by_bpm.sort_by(|a, b| {
                (a.bpm - template.bpm)
                    .abs()
                    .total_cmp(&(b.bpm - template.bpm).abs())
            });
            matching.push(by_bpm[0]);
        }
        if let Some(ex) = exclude_id {
            let filtered: Vec<&MusicTrack> =
                matching.iter().copied().filter(|t| t.id != ex).collect();
            if !filtered.is_empty() {
                matching = filtered;
            }
        }
        let idx = (seed as usize) % matching.len();
        return matching[idx].id.clone();
    }

    // Final guaranteed-valid fallback: tempo-matched synthesized test track.
    dynamic_test_track_id(template.bpm)
}

pub fn composed_dir_for_user(music_dir: &Path, owner_id: i64) -> PathBuf {
    music_dir.join("composed").join(owner_id.to_string())
}

fn candidate_music_dirs(music_dir: &Path) -> Vec<PathBuf> {
    let mut dirs = vec![music_dir.to_path_buf()];
    // Also support legacy `<data_dir>/film/music` alias alongside canonical `<data_dir>/films/music`.
    if music_dir.file_name().and_then(|s| s.to_str()) == Some("music") {
        if let Some(parent) = music_dir.parent() {
            if parent.file_name().and_then(|s| s.to_str()) == Some("films") {
                if let Some(data_dir) = parent.parent() {
                    dirs.push(data_dir.join("film").join("music"));
                }
            }
        }
    }
    dirs
}

fn is_safe_filename(name: &str) -> bool {
    !name.is_empty()
        && !name.contains("..")
        && !name.contains('/')
        && !name.contains('\\')
        && !name.chars().any(|c| c.is_control())
}

fn file_signature(path: &Path, explicit_sha: Option<&str>) -> String {
    if let Some(sha) = explicit_sha.filter(|s| !s.trim().is_empty()) {
        return format!("sha:{}", sha.trim());
    }
    match std::fs::metadata(path) {
        Ok(m) => {
            let mtime = m
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs())
                .unwrap_or(0);
            format!("sz:{}:mt:{}", m.len(), mtime)
        }
        Err(_) => "unknown".into(),
    }
}

fn load_or_detect_beats(
    cache_dir: &Path,
    ffmpeg_bin: &str,
    track_id: &str,
    audio_path: &Path,
    bpm_hint: Option<f64>,
    explicit_sha: Option<&str>,
) -> Result<(BeatAnalysis, bool), String> {
    let sig = file_signature(audio_path, explicit_sha);
    let beats_cache_dir = cache_dir.join("beats_cache");
    let cache_path = beats_cache_dir.join(format!("{track_id}.beats.json"));

    if let Ok(raw) = std::fs::read_to_string(&cache_path) {
        if let Ok(cached) = serde_json::from_str::<CachedBeatEntry>(&raw) {
            if cached.file_sig == sig && cached.analysis.beats.len() >= 4 {
                return Ok((cached.analysis, cached.has_c2pa));
            }
        }
    }

    let analysis = analyze_audio_file(ffmpeg_bin, audio_path, bpm_hint)?;
    if analysis.is_silent || analysis.beats.len() < 4 {
        return Err(format!("曲目 {track_id} 未检测到有效节拍"));
    }

    // Inspect first 64 KiB for C2PA marker (ID3 GEOB header lives at start of MP3).
    let has_c2pa = std::fs::File::open(audio_path)
        .and_then(|mut f| {
            use std::io::Read;
            let mut buf = vec![0u8; 65_536];
            let n = f.read(&mut buf)?;
            buf.truncate(n);
            Ok(detect_audio_c2pa(&buf))
        })
        .unwrap_or(false);

    let _ = std::fs::create_dir_all(&beats_cache_dir);
    let entry = CachedBeatEntry {
        file_sig: sig,
        has_c2pa,
        analysis: analysis.clone(),
    };
    if let Ok(encoded) = serde_json::to_string(&entry) {
        let tmp = beats_cache_dir.join(format!("{track_id}.beats.tmp.{}", rand::random::<u32>()));
        if std::fs::write(&tmp, encoded).is_ok() {
            let _ = std::fs::rename(&tmp, &cache_path);
            let _ = std::fs::remove_file(&tmp);
        }
    }

    Ok((analysis, has_c2pa))
}

fn materialize_sidecar(
    dir: &Path,
    cache_dir: &Path,
    ffmpeg_bin: &str,
    sc: ExternalTrackSidecar,
) -> Result<ResolvedTrack, String> {
    if !is_safe_filename(&sc.audio_file) {
        return Err("音乐文件路径不合法".into());
    }
    let audio_path = dir.join(&sc.audio_file);
    if !audio_path.is_file() {
        return Err(format!("音乐文件不存在: {}", sc.audio_file));
    }

    let bpm_hint = sc.bpm.or(sc.bpm_measured).or(sc.bpm_requested);
    let source_ai_hint = sc.source.as_deref().is_some_and(|s| {
        let l = s.to_ascii_lowercase();
        l.contains("ai") || l.contains("lyria") || s.contains("AI 生成")
    });

    let (bpm, duration_secs, beats, sections, detected_c2pa) = if sc.beats.len() >= 4 {
        let b = bpm_hint.unwrap_or_else(|| {
            if sc.beats.len() >= 2 {
                let avg =
                    (sc.beats[sc.beats.len() - 1] - sc.beats[0]) / (sc.beats.len() - 1) as f64;
                if avg > 0.1 {
                    (60.0 / avg * 100.0).round() / 100.0
                } else {
                    120.0
                }
            } else {
                120.0
            }
        });
        let dur = sc
            .duration_secs
            .filter(|d| d.is_finite() && *d >= 10.0)
            .unwrap_or_else(|| sc.beats.last().copied().unwrap_or(31.0) + 60.0 / b.max(40.0));
        (b, dur, sc.beats, sc.sections, false)
    } else {
        let (analysis, c2pa) = load_or_detect_beats(
            cache_dir,
            ffmpeg_bin,
            &sc.id,
            &audio_path,
            bpm_hint,
            sc.sha256.as_deref(),
        )?;
        let secs = if sc.sections.is_empty() {
            analysis.sections
        } else {
            sc.sections
        };
        (
            analysis.bpm,
            sc.duration_secs.unwrap_or(analysis.duration_secs),
            analysis.beats,
            secs,
            c2pa,
        )
    };

    let is_ai_generated = sc.is_ai_generated.unwrap_or(source_ai_hint);
    let has_c2pa = sc.has_c2pa.unwrap_or(detected_c2pa);
    let synthid_watermarked = sc.synthid_watermarked.unwrap_or(is_ai_generated);

    let description = if !sc.description.trim().is_empty() {
        sc.description
    } else if let Some(ref src) = sc.source {
        format!("{src} · {:.1} BPM", bpm)
    } else {
        format!("曲库配乐 · {:.1} BPM", bpm)
    };

    let meta = MusicTrack {
        id: sc.id,
        title: sc.title,
        description,
        bpm,
        duration_secs,
        is_test: sc.is_test,
        suggested_template: sc.suggested_template,
        source: sc.source,
        is_ai_generated,
        has_c2pa,
        synthid_watermarked,
        beats,
        sections,
    };
    meta.validate()?;
    Ok(ResolvedTrack { meta, audio_path })
}

fn load_manifest_entries(dir: &Path) -> Vec<ExternalTrackSidecar> {
    let manifest_path = dir.join("manifest.json");
    if !manifest_path.is_file() {
        return Vec::new();
    }
    let Ok(raw) = std::fs::read_to_string(&manifest_path) else {
        return Vec::new();
    };
    serde_json::from_str::<Vec<ExternalTrackSidecar>>(&raw).unwrap_or_default()
}

/// Lists all available music tracks (backward-compatible helper using default cache dir & `ffmpeg`).
pub fn list_tracks(music_dir: &Path) -> Vec<MusicTrack> {
    let cache_dir = music_dir
        .parent()
        .map(|p| p.join("music_cache"))
        .unwrap_or_else(|| music_dir.to_path_buf());
    list_tracks_with_cache(music_dir, &cache_dir, "ffmpeg", None)
}

/// Lists all available music tracks:
/// 1. Official tracks from `<music_dir>/manifest.json` and `<music_dir>/<id>.json` (with auto-detected & cached beats)
/// 2. Optionally the requesting user's AI-composed tracks under `<music_dir>/composed/<owner_id>/`
/// 3. Built-in synthesized test tracks (marked `is_test: true`).
pub fn list_tracks_with_cache(
    music_dir: &Path,
    cache_dir: &Path,
    ffmpeg_bin: &str,
    owner_id: Option<i64>,
) -> Vec<MusicTrack> {
    let mut tracks = Vec::new();
    let mut dirs = candidate_music_dirs(music_dir);
    if let Some(uid) = owner_id {
        dirs.push(composed_dir_for_user(music_dir, uid));
    }

    for dir in dirs {
        if !dir.is_dir() {
            continue;
        }
        // 1. Load `manifest.json` if present (official 10-track library format).
        for sc in load_manifest_entries(&dir) {
            if tracks.iter().any(|x: &MusicTrack| x.id == sc.id) {
                continue;
            }
            if let Ok(resolved) = materialize_sidecar(&dir, cache_dir, ffmpeg_bin, sc) {
                tracks.push(resolved.meta);
            }
        }
        // 2. Load individual `<id>.json` sidecars (skipping `manifest.json`).
        if let Ok(rd) = std::fs::read_dir(&dir) {
            let mut paths: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
            paths.sort();
            for path in paths {
                if path.extension().and_then(|s| s.to_str()) != Some("json") {
                    continue;
                }
                if path.file_name().and_then(|s| s.to_str()) == Some("manifest.json") {
                    continue;
                }
                if let Ok(raw) = std::fs::read_to_string(&path) {
                    if let Ok(sc) = serde_json::from_str::<ExternalTrackSidecar>(&raw) {
                        if tracks.iter().any(|x: &MusicTrack| x.id == sc.id) {
                            continue;
                        }
                        if let Ok(resolved) = materialize_sidecar(&dir, cache_dir, ffmpeg_bin, sc) {
                            tracks.push(resolved.meta);
                        }
                    }
                }
            }
        }
    }

    for t in builtin_test_tracks() {
        if !tracks.iter().any(|x| x.id == t.id) {
            tracks.push(t);
        }
    }
    tracks
}

/// Backward-compatible track resolver (default `ffmpeg`, shared library + built-in test tracks).
pub fn resolve_track(
    music_dir: &Path,
    cache_dir: &Path,
    id: &str,
) -> Result<ResolvedTrack, String> {
    resolve_track_for_user(music_dir, cache_dir, "ffmpeg", id, None, false)
}

/// Resolves a track by ID across official library (`<id>.json` & `manifest.json`),
/// user-owned AI-composed tracks, and built-in test tracks.
pub fn resolve_track_for_user(
    music_dir: &Path,
    cache_dir: &Path,
    ffmpeg_bin: &str,
    id: &str,
    owner_id: Option<i64>,
    is_admin: bool,
) -> Result<ResolvedTrack, String> {
    if !id
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        || id.is_empty()
    {
        return Err(format!("非法的音乐 ID: {id}"));
    }

    let mut search_dirs = candidate_music_dirs(music_dir);
    if let Some(uid) = owner_id {
        search_dirs.push(composed_dir_for_user(music_dir, uid));
    }
    if is_admin {
        let composed_root = music_dir.join("composed");
        if let Ok(rd) = std::fs::read_dir(&composed_root) {
            for ent in rd.flatten() {
                if ent.path().is_dir() && !search_dirs.contains(&ent.path()) {
                    search_dirs.push(ent.path());
                }
            }
        }
    }

    // 1. Check `<dir>/<id>.json` sidecar or `manifest.json` entry.
    for dir in &search_dirs {
        let sidecar_path = dir.join(format!("{id}.json"));
        if sidecar_path.is_file() {
            let raw = std::fs::read_to_string(&sidecar_path)
                .map_err(|_| "读取音乐元数据失败".to_string())?;
            let sc: ExternalTrackSidecar =
                serde_json::from_str(&raw).map_err(|_| "音乐元数据格式错误".to_string())?;
            return materialize_sidecar(dir, cache_dir, ffmpeg_bin, sc);
        }
        for sc in load_manifest_entries(dir) {
            if sc.id == id {
                return materialize_sidecar(dir, cache_dir, ffmpeg_bin, sc);
            }
        }
    }

    // 2. Check built-in test tracks and dynamic tempo-matched synth tracks (`test_synth_<bpm_x10>`).
    if let Some(meta) = builtin_test_tracks()
        .into_iter()
        .find(|t| t.id == id)
        .or_else(|| build_dynamic_test_track(id))
    {
        let wav_path = cache_dir.join(format!("{}.wav", meta.id));
        if !wav_path.is_file() {
            std::fs::create_dir_all(cache_dir).map_err(|e| format!("创建测试音频目录失败: {e}"))?;
            let tmp = cache_dir.join(format!("{}.wav.tmp.{}", meta.id, rand::random::<u32>()));
            synthesize_test_wav(&meta, &tmp).map_err(|e| format!("合成测试音频失败: {e}"))?;
            let _ = std::fs::rename(&tmp, &wav_path);
            let _ = std::fs::remove_file(&tmp);
        }
        return Ok(ResolvedTrack {
            meta,
            audio_path: wav_path,
        });
    }

    Err(format!("未找到指定音乐: {id}"))
}

/// Synthesizes a musical, beat-accurate 48 kHz 16-bit stereo PCM WAV for Stage 1 test tracks.
pub fn synthesize_test_wav(track: &MusicTrack, dst: &Path) -> std::io::Result<()> {
    let sample_rate: u32 = 48_000;
    let total_samples = (track.duration_secs * sample_rate as f64).ceil() as usize;
    let beat_dur = 60.0 / track.bpm;

    let chords: &[[f64; 3]] = match track.id.as_str() {
        TEST_TRACK_FILM_75 => &[
            [261.63, 329.63, 392.00],
            [220.00, 261.63, 329.63],
            [174.61, 220.00, 261.63],
            [196.00, 246.94, 293.66],
        ],
        TEST_TRACK_TRAVEL_96 => &[
            [293.66, 369.99, 440.00],
            [246.94, 293.66, 369.99],
            [196.00, 246.94, 293.66],
            [220.00, 277.18, 329.63],
        ],
        _ => &[
            [261.63, 329.63, 392.00],
            [196.00, 246.94, 293.66],
            [220.00, 261.63, 329.63],
            [174.61, 220.00, 261.63],
        ],
    };

    let mut pcm = Vec::with_capacity(total_samples * 4);
    let mut noise_state: u64 = 0x5EED_CAFE_BABE_1234;
    let mut next_noise = || -> f64 {
        noise_state = noise_state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let bits = (noise_state >> 33) as i32;
        (bits as f64) / (i32::MAX as f64)
    };

    for i in 0..total_samples {
        let t = i as f64 / sample_rate as f64;
        let beat_f = t / beat_dur;
        let beat_idx = beat_f.floor() as usize;
        let beat_phase = beat_f - beat_f.floor();
        let beat_t = beat_phase * beat_dur;
        let bar_idx = (beat_idx / 4) % chords.len();
        let chord = chords[bar_idx];

        let bar_t = ((beat_idx % 4) as f64 + beat_phase) * beat_dur;
        let env = (1.0 - (-bar_t * 18.0).exp()) * (-bar_t * 0.45).exp().max(0.25);
        let mut l = 0.0f64;
        let mut r = 0.0f64;
        for (k, &freq) in chord.iter().enumerate() {
            let detune = 1.0 + (k as f64 - 1.0) * 0.0018;
            let wave =
                (2.0 * PI * freq * t).sin() * 0.65 + (2.0 * PI * freq * 2.0 * t).sin() * 0.18;
            let wave_r = (2.0 * PI * freq * detune * t).sin() * 0.65
                + (2.0 * PI * freq * 2.0 * detune * t).sin() * 0.18;
            l += wave * 0.14 * env;
            r += wave_r * 0.14 * env;
        }

        let bass_freq = chord[0] * 0.5;
        let bass_env = (-beat_t * 3.5).exp();
        let bass = (2.0 * PI * bass_freq * t).sin() * 0.22 * bass_env;
        l += bass;
        r += bass;

        let kick_amp = match track.id.as_str() {
            TEST_TRACK_FILM_75 => {
                if beat_idx.is_multiple_of(2) {
                    0.26
                } else {
                    0.08
                }
            }
            TEST_TRACK_TRAVEL_96 => 0.34,
            _ => 0.42,
        };
        if beat_t < 0.16 {
            let pitch = 135.0 * (-beat_t * 28.0).exp() + 48.0;
            let kick = (2.0 * PI * pitch * beat_t).sin() * (-beat_t * 19.0).exp() * kick_amp;
            l += kick;
            r += kick;
        }

        let n = next_noise();
        if beat_idx % 2 == 1 && beat_t < 0.09 {
            let sn = n * (-beat_t * 36.0).exp() * 0.16;
            l += sn * 0.9;
            r += sn * 1.1;
        }
        if track.id == TEST_TRACK_FAST_120 {
            let half_t = (beat_phase * 2.0).fract() * (beat_dur * 0.5);
            if half_t < 0.03 {
                let hh = n * (-half_t * 90.0).exp() * 0.05;
                l += hh * 1.1;
                r += hh * 0.9;
            }
        }

        let mut master = 1.0f64;
        if t < 0.15 {
            master *= t / 0.15;
        }
        if t > track.duration_secs - 0.8 {
            master *= ((track.duration_secs - t) / 0.8).clamp(0.0, 1.0);
        }

        let sl = (l * master * 0.72).clamp(-0.98, 0.98);
        let sr = (r * master * 0.72).clamp(-0.98, 0.98);
        let il = (sl * 32767.0).round() as i16;
        let ir = (sr * 32767.0).round() as i16;
        pcm.extend_from_slice(&il.to_le_bytes());
        pcm.extend_from_slice(&ir.to_le_bytes());
    }

    let data_len = pcm.len() as u32;
    let riff_len = 36 + data_len;
    let mut out = Vec::with_capacity(44 + pcm.len());
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_len.to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&(sample_rate * 4).to_le_bytes());
    out.extend_from_slice(&4u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    out.extend_from_slice(&pcm);
    std::fs::write(dst, out)
}
