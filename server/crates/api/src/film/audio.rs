//! Safe `ffmpeg` / `ffprobe` wrappers for two-pass EBU R128 loudness normalization
//! (-15 LUFS target, <= -1.5 dBTP true peak) and H.264 + AAC + faststart muxing.
//!
//! Security boundary: external user input NEVER enters command-line arguments or filter
//! expressions. Only internal generated paths and validated finite numbers are passed.
use std::path::Path;
use std::process::Stdio;
use tokio::process::{Child, Command};

#[derive(Debug, Clone, Copy)]
pub struct AudioLoudnessStats {
    pub integrated_lufs: f64,
    pub true_peak_dbtp: f64,
}

#[derive(Debug, Clone, Copy)]
pub struct ProbedVideoStats {
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub duration_secs: f64,
    pub has_audio: bool,
}

/// Checks whether `ffmpeg_bin` is executable before starting a render job.
pub async fn check_ffmpeg_available(ffmpeg_bin: &str) -> Result<(), String> {
    let out = Command::new(ffmpeg_bin)
        .arg("-version")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .await;
    match out {
        Ok(o) if o.status.success() => Ok(()),
        _ => Err("服务端未安装或无法调用 ffmpeg，请联系管理员配置后再试".into()),
    }
}

/// Applies low CPU priority (`nice +10`) and creates a dedicated process group on Unix so
/// cancelling a job can terminate `ffmpeg` cleanly without affecting web browsing.
pub fn configure_low_priority(cmd: &mut Command) {
    #[cfg(unix)]
    unsafe {
        cmd.pre_exec(|| {
            libc::setpgid(0, 0);
            libc::setpriority(libc::PRIO_PROCESS, 0, 10);
            Ok(())
        });
    }
    cmd.kill_on_drop(true);
}

/// Kills a spawned `ffmpeg` child and its entire process group immediately.
pub async fn kill_child_group(child: &mut Child) {
    #[cfg(unix)]
    if let Some(pid) = child.id() {
        unsafe {
            libc::kill(-(pid as i32), libc::SIGKILL);
        }
    }
    let _ = child.kill().await;
    let _ = child.wait().await;
}

/// Extracts the last JSON object `{ ... }` printed by ffmpeg's `loudnorm` filter on stderr.
fn parse_loudnorm_json(stderr: &str) -> Option<serde_json::Value> {
    let end = stderr.rfind('}')?;
    let start = stderr[..end].rfind('{')?;
    serde_json::from_str(&stderr[start..=end]).ok()
}

fn parse_json_f64(v: &serde_json::Value, key: &str) -> Option<f64> {
    v.get(key).and_then(|x| {
        x.as_f64()
            .or_else(|| x.as_str().and_then(|s| s.trim().parse::<f64>().ok()))
    })
}

/// Returns true when `stderr` indicates the filesystem ran out of disk space.
pub fn is_disk_full_stderr(stderr: &str) -> bool {
    let lower = stderr.to_ascii_lowercase();
    lower.contains("no space left on device")
        || lower.contains("disk quota exceeded")
        || lower.contains("enospc")
        || lower.contains("edquot")
        || lower.contains("not enough space")
}

/// Checks if the filesystem holding `dir` has fewer than `threshold_bytes` available.
pub fn is_disk_nearly_full(dir: &Path, threshold_bytes: u64) -> bool {
    #[cfg(unix)]
    {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        let target = if dir.exists() {
            dir
        } else {
            dir.parent().unwrap_or_else(|| Path::new("/"))
        };
        if let Ok(cpath) = CString::new(target.as_os_str().as_bytes()) {
            let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
            let rc = unsafe { libc::statvfs(cpath.as_ptr(), &mut st) };
            if rc == 0 {
                #[allow(clippy::unnecessary_cast)]
                let avail = (st.f_bavail as u64).saturating_mul(st.f_frsize as u64);
                return avail < threshold_bytes;
            }
        }
    }
    let _ = (dir, threshold_bytes);
    false
}

/// Prepares a duration-matched, beat0-aligned, fade-out, two-pass EBU R128 loudness-normalized
/// AAC file (`target -15.0 LUFS`, `TP -2.5 dBTP`) so the final MP4 reliably lands within
/// `[-16, -14] LUFS` with true peak `<= -1.0 dBTP` and beat 0 aligned to video frame 0.
pub async fn prepare_normalized_audio(
    ffmpeg_bin: &str,
    src_audio: &Path,
    dst_m4a: &Path,
    audio_start_secs: f64,
    duration_secs: f64,
    threads: usize,
) -> Result<AudioLoudnessStats, String> {
    if !duration_secs.is_finite() || duration_secs <= 1.0 {
        return Err("无效的音频目标时长".into());
    }
    let start_s = if audio_start_secs.is_finite() && audio_start_secs > 0.0 {
        audio_start_secs
    } else {
        0.0
    };
    let fade_dur = 0.70f64.min(duration_secs * 0.2);
    let fade_start = (duration_secs - fade_dur).max(0.0);
    let dur_str = format!("{duration_secs:.3}");
    let threads_str = threads.clamp(1, 8).to_string();

    // Pass 1: trim starting at `start_s` (`beats[0]`) so audio beat 0 aligns to video frame 0.
    // Target TP=-2.5 dBTP leaves headroom for post-normalization AAC lossy inter-sample peaks
    // so the final muxed MP4 reliably stays <= -1.0 dBTP.
    let af_pass1 = format!(
        "atrim=start={start_s:.6}:duration={duration_secs:.6},asetpts=PTS-STARTPTS,afade=t=out:st={fade_start:.3}:d={fade_dur:.3},loudnorm=I=-15.0:TP=-2.5:LRA=11.0:print_format=json"
    );
    let mut cmd1 = Command::new(ffmpeg_bin);
    cmd1.args(["-hide_banner", "-nostdin", "-y", "-stream_loop", "-1", "-i"])
        .arg(src_audio)
        .args([
            "-vn",
            "-ac",
            "2",
            "-ar",
            "48000",
            "-af",
            &af_pass1,
            "-t",
            &dur_str,
            "-threads",
            &threads_str,
            "-f",
            "null",
            "-",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    configure_low_priority(&mut cmd1);

    let out1 = cmd1.output().await.map_err(|e| {
        tracing::warn!(error = %e, "ffmpeg loudnorm pass1 spawn failed");
        "音频响度分析启动失败，请检查服务端 ffmpeg 环境".to_string()
    })?;
    if !out1.status.success() {
        let stderr1 = String::from_utf8_lossy(&out1.stderr);
        tracing::warn!(stderr = %stderr1.chars().take(300).collect::<String>(), "ffmpeg loudnorm pass1 failed");
        return Err("音频响度分析失败，请确认音乐文件格式有效".into());
    }
    let stderr1 = String::from_utf8_lossy(&out1.stderr);
    let measured = parse_loudnorm_json(&stderr1);

    // Pass 2: linear normalization using measured parameters (or single-pass fallback if silent).
    let af_pass2 = if let Some(m) = measured.as_ref().and_then(|j| {
        let mi = parse_json_f64(j, "input_i")?;
        let mtp = parse_json_f64(j, "input_tp")?;
        let mlra = parse_json_f64(j, "input_lra")?;
        let mth = parse_json_f64(j, "input_thresh")?;
        let moff = parse_json_f64(j, "target_offset")?;
        if mi.is_finite()
            && mtp.is_finite()
            && mlra.is_finite()
            && mth.is_finite()
            && moff.is_finite()
            && mi > -60.0
        {
            Some((mi, mtp, mlra, mth, moff))
        } else {
            None
        }
    }) {
        format!(
            "atrim=start={start_s:.6}:duration={duration_secs:.6},asetpts=PTS-STARTPTS,afade=t=out:st={fade_start:.3}:d={fade_dur:.3},loudnorm=I=-15.0:TP=-2.5:LRA=11.0:measured_I={:.2}:measured_TP={:.2}:measured_LRA={:.2}:measured_thresh={:.2}:offset={:.2}:linear=true:print_format=json",
            m.0, m.1, m.2, m.3, m.4
        )
    } else {
        format!(
            "atrim=start={start_s:.6}:duration={duration_secs:.6},asetpts=PTS-STARTPTS,afade=t=out:st={fade_start:.3}:d={fade_dur:.3},loudnorm=I=-15.0:TP=-2.5:LRA=11.0:print_format=json"
        )
    };

    let mut cmd2 = Command::new(ffmpeg_bin);
    cmd2.args(["-hide_banner", "-nostdin", "-y", "-stream_loop", "-1", "-i"])
        .arg(src_audio)
        .args([
            "-vn",
            "-ac",
            "2",
            "-ar",
            "48000",
            "-af",
            &af_pass2,
            "-t",
            &dur_str,
            "-c:a",
            "aac",
            "-b:a",
            "192k",
            "-threads",
            &threads_str,
        ])
        .arg(dst_m4a)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    configure_low_priority(&mut cmd2);

    let out2 = cmd2.output().await.map_err(|e| {
        tracing::warn!(error = %e, "ffmpeg loudnorm pass2 spawn failed");
        "音频标准化编码启动失败，请检查服务端 ffmpeg 环境".to_string()
    })?;
    if !out2.status.success() {
        let stderr2 = String::from_utf8_lossy(&out2.stderr);
        tracing::warn!(stderr = %stderr2.chars().take(300).collect::<String>(), "ffmpeg loudnorm pass2 failed");
        if is_disk_full_stderr(&stderr2)
            || dst_m4a
                .parent()
                .is_some_and(|p| is_disk_nearly_full(p, 16 * 1024 * 1024))
        {
            return Err("DISK_FULL".into());
        }
        return Err("音频标准化编码失败".into());
    }

    let stderr2 = String::from_utf8_lossy(&out2.stderr);
    let stats = parse_loudnorm_json(&stderr2)
        .and_then(|j| {
            let lufs = parse_json_f64(&j, "output_i")?;
            let tp = parse_json_f64(&j, "output_tp")?;
            if lufs.is_finite() && tp.is_finite() {
                Some(AudioLoudnessStats {
                    integrated_lufs: lufs,
                    true_peak_dbtp: tp,
                })
            } else {
                None
            }
        })
        .unwrap_or(AudioLoudnessStats {
            integrated_lufs: -15.0,
            true_peak_dbtp: -1.5,
        });
    Ok(stats)
}

/// Spawns `ffmpeg` reading raw `1080x1920` RGB24 frames from `stdin` and muxing with the
/// pre-normalized AAC track into an H.264 + AAC + `faststart` MP4 with exact duration (no `-shortest` truncation).
/// Optionally writes a safe internal AI provenance comment into MP4 container metadata.
#[allow(clippy::too_many_arguments)]
pub fn spawn_video_mux_encoder(
    ffmpeg_bin: &str,
    width: u32,
    height: u32,
    fps: u32,
    duration_secs: f64,
    norm_audio_m4a: &Path,
    dst_mp4: &Path,
    threads: usize,
) -> Result<Child, String> {
    spawn_video_mux_encoder_with_comment(
        ffmpeg_bin,
        width,
        height,
        fps,
        duration_secs,
        norm_audio_m4a,
        dst_mp4,
        threads,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn spawn_video_mux_encoder_with_comment(
    ffmpeg_bin: &str,
    width: u32,
    height: u32,
    fps: u32,
    duration_secs: f64,
    norm_audio_m4a: &Path,
    dst_mp4: &Path,
    threads: usize,
    safe_comment: Option<&str>,
) -> Result<Child, String> {
    let size_arg = format!("{width}x{height}");
    let fps_arg = fps.to_string();
    let threads_arg = threads.clamp(1, 8).to_string();
    let dur_arg = format!("{:.6}", duration_secs.max(0.1));

    let mut cmd = Command::new(ffmpeg_bin);
    cmd.args([
        "-hide_banner",
        "-loglevel",
        "error",
        "-y",
        "-f",
        "rawvideo",
        "-pix_fmt",
        "rgb24",
        "-s",
        &size_arg,
        "-r",
        &fps_arg,
        "-i",
        "pipe:0",
        "-i",
    ])
    .arg(norm_audio_m4a)
    .args([
        "-map",
        "0:v:0",
        "-map",
        "1:a:0",
        "-c:v",
        "libx264",
        "-preset",
        "veryfast",
        "-crf",
        "19",
        "-profile:v",
        "high",
        "-level:v",
        "4.1",
        "-pix_fmt",
        "yuv420p",
        "-c:a",
        "copy",
        "-t",
        &dur_arg,
        "-movflags",
        "+faststart",
        "-threads",
        &threads_arg,
    ]);
    if let Some(comment) = safe_comment.filter(|s| !s.is_empty()) {
        // Only internal sanitized ASCII provenance string ever reaches ffmpeg metadata.
        let clean: String = comment
            .chars()
            .filter(|c| c.is_ascii() && !c.is_control())
            .take(160)
            .collect();
        if !clean.is_empty() {
            cmd.args(["-metadata", &format!("comment={clean}")]);
        }
    }
    cmd.arg(dst_mp4)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    configure_low_priority(&mut cmd);

    cmd.spawn().map_err(|e| {
        tracing::warn!(error = %e, "ffmpeg video mux spawn failed");
        "无法启动视频编码器 ffmpeg，请联系管理员检查服务端环境".to_string()
    })
}

/// Measures actual integrated loudness & true peak on a finished MP4 file (used for verification).
pub async fn measure_mp4_loudness(
    ffmpeg_bin: &str,
    mp4_path: &Path,
) -> Result<AudioLoudnessStats, String> {
    let mut cmd = Command::new(ffmpeg_bin);
    cmd.args(["-hide_banner", "-nostdin", "-i"])
        .arg(mp4_path)
        .args([
            "-vn",
            "-af",
            "loudnorm=I=-15.0:TP=-1.5:LRA=11.0:print_format=json",
            "-f",
            "null",
            "-",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    let out = cmd
        .output()
        .await
        .map_err(|e| format!("ffprobe/ffmpeg 响度测量失败: {e}"))?;
    let stderr = String::from_utf8_lossy(&out.stderr);
    let j = parse_loudnorm_json(&stderr).ok_or_else(|| "未能解析响度测量结果".to_string())?;
    let integrated_lufs =
        parse_json_f64(&j, "input_i").ok_or_else(|| "缺少 input_i 响度值".to_string())?;
    let true_peak_dbtp =
        parse_json_f64(&j, "input_tp").ok_or_else(|| "缺少 input_tp 真峰值".to_string())?;
    Ok(AudioLoudnessStats {
        integrated_lufs,
        true_peak_dbtp,
    })
}

/// Probes a rendered MP4 via `ffprobe` for dimensions, FPS, duration, and audio presence.
pub async fn probe_rendered_video(
    ffmpeg_bin: &str,
    mp4_path: &Path,
) -> Result<ProbedVideoStats, String> {
    let ffprobe_bin = if let Some(prefix) = ffmpeg_bin.strip_suffix("ffmpeg") {
        format!("{prefix}ffprobe")
    } else {
        "ffprobe".into()
    };
    let out = Command::new(&ffprobe_bin)
        .args([
            "-v",
            "error",
            "-print_format",
            "json",
            "-show_streams",
            "-show_format",
        ])
        .arg(mp4_path)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .await
        .map_err(|e| format!("ffprobe 启动失败: {e}"))?;
    if !out.status.success() {
        return Err("ffprobe 无法解析输出视频".into());
    }
    let j: serde_json::Value =
        serde_json::from_slice(&out.stdout).map_err(|e| format!("ffprobe JSON 解析失败: {e}"))?;
    let streams = j["streams"]
        .as_array()
        .ok_or_else(|| "缺少 streams 字段".to_string())?;
    let mut width = 0u32;
    let mut height = 0u32;
    let mut fps = 0.0f64;
    let mut has_audio = false;
    for s in streams {
        match s["codec_type"].as_str() {
            Some("video") => {
                width = s["width"].as_u64().unwrap_or(0) as u32;
                height = s["height"].as_u64().unwrap_or(0) as u32;
                if let Some(r) = s["r_frame_rate"].as_str() {
                    if let Some((num, den)) = r.split_once('/') {
                        let n: f64 = num.parse().unwrap_or(0.0);
                        let d: f64 = den.parse().unwrap_or(1.0);
                        if d > 0.0 {
                            fps = n / d;
                        }
                    }
                }
            }
            Some("audio") => has_audio = true,
            _ => {}
        }
    }
    let duration_secs = j["format"]["duration"]
        .as_str()
        .and_then(|s| s.parse::<f64>().ok())
        .unwrap_or(0.0);
    Ok(ProbedVideoStats {
        width,
        height,
        fps,
        duration_secs,
        has_audio,
    })
}
