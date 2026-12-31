//! Music catalog (audio file + beat table + section timeline) and procedural test-audio
//! synthesizer for Stage 1 (explicitly marked `is_test: true`).
//!
//! Official tracks can be dropped into `<data_dir>/films/music/` (or legacy alias
//! `<data_dir>/film/music/`) as `<id>.json` sidecars referencing a local audio file
//! (`mp3`/`wav`/`m4a`/`flac`/`ogg`) with `beats` and `sections`, without any code changes.
use crate::film::schema::{MusicSection, MusicTrack};
use serde::Deserialize;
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

#[derive(Debug, Deserialize)]
struct ExternalTrackSidecar {
    id: String,
    title: String,
    #[serde(default)]
    description: String,
    bpm: f64,
    duration_secs: f64,
    #[serde(default)]
    is_test: bool,
    beats: Vec<f64>,
    #[serde(default)]
    sections: Vec<MusicSection>,
    audio_file: String,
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
            description: "Stage 1 程序合成测试配乐，120 BPM 强节拍鼓点，用于验证「快节奏卡点」模板与卡点精度。".into(),
            bpm: 120.0,
            duration_secs: 33.0,
            is_test: true,
            beats: uniform_beats(120.0, 66, 0.0),
            sections: vec![
                MusicSection { name: "intro".into(), start_secs: 0.0, end_secs: 2.0 },
                MusicSection { name: "day".into(), start_secs: 2.0, end_secs: 10.0 },
                MusicSection { name: "quick".into(), start_secs: 10.0, end_secs: 12.0 },
                MusicSection { name: "hero".into(), start_secs: 12.0, end_secs: 16.0 },
                MusicSection { name: "city".into(), start_secs: 16.0, end_secs: 20.0 },
                MusicSection { name: "calm".into(), start_secs: 20.0, end_secs: 24.0 },
                MusicSection { name: "again".into(), start_secs: 24.0, end_secs: 28.0 },
                MusicSection { name: "ending".into(), start_secs: 28.0, end_secs: 31.0 },
            ],
        },
        MusicTrack {
            id: TEST_TRACK_FILM_75.into(),
            title: "温暖胶片 75 BPM（测试用途）".into(),
            description: "Stage 1 程序合成测试配乐，75 BPM 舒缓电钢和弦，用于验证「日常胶片」模板。".into(),
            bpm: 75.0,
            duration_secs: 33.6,
            is_test: true,
            beats: uniform_beats(75.0, 42, 0.0),
            sections: vec![
                MusicSection { name: "intro".into(), start_secs: 0.0, end_secs: 6.0 },
                MusicSection { name: "verse".into(), start_secs: 6.0, end_secs: 16.0 },
                MusicSection { name: "hero".into(), start_secs: 16.0, end_secs: 22.4 },
                MusicSection { name: "calm".into(), start_secs: 22.4, end_secs: 28.4 },
                MusicSection { name: "ending".into(), start_secs: 28.4, end_secs: 31.2 },
            ],
        },
        MusicTrack {
            id: TEST_TRACK_TRAVEL_96.into(),
            title: "远行旋律 96 BPM（测试用途）".into(),
            description: "Stage 1 程序合成测试配乐，96 BPM 渐进脉冲与宽阔和声，用于验证「旅行大片」模板。".into(),
            bpm: 96.0,
            duration_secs: 32.5,
            is_test: true,
            beats: uniform_beats(96.0, 52, 0.0),
            sections: vec![
                MusicSection { name: "intro".into(), start_secs: 0.0, end_secs: 3.75 },
                MusicSection { name: "verse".into(), start_secs: 3.75, end_secs: 12.5 },
                MusicSection { name: "hero".into(), start_secs: 12.5, end_secs: 17.5 },
                MusicSection { name: "climax".into(), start_secs: 17.5, end_secs: 23.75 },
                MusicSection { name: "calm".into(), start_secs: 23.75, end_secs: 26.25 },
                MusicSection { name: "ending".into(), start_secs: 26.25, end_secs: 30.0 },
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

/// Lists all available music tracks: external tracks under `music_dir` plus built-in test tracks.
pub fn list_tracks(music_dir: &Path) -> Vec<MusicTrack> {
    let mut tracks = Vec::new();
    for dir in candidate_music_dirs(music_dir) {
        if let Ok(rd) = std::fs::read_dir(&dir) {
            for ent in rd.flatten() {
                let path = ent.path();
                if path.extension().and_then(|s| s.to_str()) != Some("json") {
                    continue;
                }
                if let Ok(raw) = std::fs::read_to_string(&path) {
                    if let Ok(sc) = serde_json::from_str::<ExternalTrackSidecar>(&raw) {
                        let audio_path = dir.join(&sc.audio_file);
                        // Prevent path traversal outside music_dir.
                        if sc.audio_file.contains("..")
                            || sc.audio_file.contains('/')
                            || sc.audio_file.contains('\\')
                            || !audio_path.is_file()
                        {
                            continue;
                        }
                        let meta = MusicTrack {
                            id: sc.id,
                            title: sc.title,
                            description: sc.description,
                            bpm: sc.bpm,
                            duration_secs: sc.duration_secs,
                            is_test: sc.is_test,
                            beats: sc.beats,
                            sections: sc.sections,
                        };
                        if meta.validate().is_ok()
                            && !tracks.iter().any(|x: &MusicTrack| x.id == meta.id)
                        {
                            tracks.push(meta);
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

/// Resolves a track by ID, materializing the procedural test WAV under `cache_dir` if needed.
pub fn resolve_track(
    music_dir: &Path,
    cache_dir: &Path,
    id: &str,
) -> Result<ResolvedTrack, String> {
    if !id
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        || id.is_empty()
    {
        return Err(format!("非法的音乐 ID: {id}"));
    }

    // 1. Check external track sidecar `<music_dir>/<id>.json` (and legacy `<data_dir>/film/music`).
    for dir in candidate_music_dirs(music_dir) {
        let sidecar_path = dir.join(format!("{id}.json"));
        if sidecar_path.is_file() {
            let raw = std::fs::read_to_string(&sidecar_path)
                .map_err(|_| "读取音乐元数据失败".to_string())?;
            let sc: ExternalTrackSidecar =
                serde_json::from_str(&raw).map_err(|_| "音乐元数据格式错误".to_string())?;
            if sc.audio_file.contains("..")
                || sc.audio_file.contains('/')
                || sc.audio_file.contains('\\')
            {
                return Err("音乐文件路径不合法".into());
            }
            let audio_path = dir.join(&sc.audio_file);
            if !audio_path.is_file() {
                return Err(format!("音乐文件不存在: {}", sc.audio_file));
            }
            let meta = MusicTrack {
                id: sc.id,
                title: sc.title,
                description: sc.description,
                bpm: sc.bpm,
                duration_secs: sc.duration_secs,
                is_test: sc.is_test,
                beats: sc.beats,
                sections: sc.sections,
            };
            meta.validate()?;
            return Ok(ResolvedTrack { meta, audio_path });
        }
    }

    // 2. Check built-in test tracks (synthesized deterministically as 48kHz stereo WAV).
    if let Some(meta) = builtin_test_tracks().into_iter().find(|t| t.id == id) {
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
/// Different tempos get distinct musical voicings (kick/snare/chord progression) so loudness
/// normalization and beat alignment tests operate on realistic broadband audio.
pub fn synthesize_test_wav(track: &MusicTrack, dst: &Path) -> std::io::Result<()> {
    let sample_rate: u32 = 48_000;
    let total_samples = (track.duration_secs * sample_rate as f64).ceil() as usize;
    let beat_dur = 60.0 / track.bpm;

    // Chord roots (Hz) per 4-beat bar.
    let chords: &[[f64; 3]] = match track.id.as_str() {
        TEST_TRACK_FILM_75 => &[
            [261.63, 329.63, 392.00], // Cmaj
            [220.00, 261.63, 329.63], // Amin
            [174.61, 220.00, 261.63], // Fmaj
            [196.00, 246.94, 293.66], // Gmaj
        ],
        TEST_TRACK_TRAVEL_96 => &[
            [293.66, 369.99, 440.00], // Dmaj
            [246.94, 293.66, 369.99], // Bmin
            [196.00, 246.94, 293.66], // Gmaj
            [220.00, 277.18, 329.63], // Amaj
        ],
        _ => &[
            [261.63, 329.63, 392.00], // C
            [196.00, 246.94, 293.66], // G
            [220.00, 261.63, 329.63], // Am
            [174.61, 220.00, 261.63], // F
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

        // Warm chord pad + gentle electric piano pluck on each bar.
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

        // Bass root note.
        let bass_freq = chord[0] * 0.5;
        let bass_env = (-beat_t * 3.5).exp();
        let bass = (2.0 * PI * bass_freq * t).sin() * 0.22 * bass_env;
        l += bass;
        r += bass;

        // Kick drum on every beat (stronger for fast_beat & travel_epic).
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

        // Crisp snare/hi-hat transient on off-beats or beat 2 & 4.
        let n = next_noise();
        if beat_idx % 2 == 1 && beat_t < 0.09 {
            let sn = n * (-beat_t * 36.0).exp() * 0.16;
            l += sn * 0.9;
            r += sn * 1.1;
        }
        // Subtle 8th-note hi-hat for upbeat track.
        if track.id == TEST_TRACK_FAST_120 {
            let half_t = (beat_phase * 2.0).fract() * (beat_dur * 0.5);
            if half_t < 0.03 {
                let hh = n * (-half_t * 90.0).exp() * 0.05;
                l += hh * 1.1;
                r += hh * 0.9;
            }
        }

        // Gentle fade in (0.15s) and fade out (0.8s).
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

    // Write standard RIFF WAVE header.
    let data_len = pcm.len() as u32;
    let riff_len = 36 + data_len;
    let mut out = Vec::with_capacity(44 + pcm.len());
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_len.to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&2u16.to_le_bytes()); // stereo
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&(sample_rate * 4).to_le_bytes());
    out.extend_from_slice(&4u16.to_le_bytes()); // block align
    out.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    out.extend_from_slice(&pcm);
    std::fs::write(dst, out)
}
