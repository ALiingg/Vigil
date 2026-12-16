use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MontageSegment {
    /// Optional per-segment source video path; defaults to `MontagePlan.input_path`.
    #[serde(default)]
    pub source: Option<String>,
    pub start_sec: f64,
    pub end_sec: f64,
    /// Playback speed multiplier: 0.25..=4.0 (e.g. 0.45 for slow-mo clutch, 1.0 normal).
    #[serde(default = "default_speed")]
    pub speed: f64,
    /// Visual FX presets to layer on this segment:
    /// "zoom_punch", "shake", "flash", "chromatic", "vignette", "cinema_grade"
    #[serde(default)]
    pub effects: Vec<String>,
    /// Optional bottom-center title overlay text (e.g. "R7 · 1v2 CLUTCH").
    #[serde(default)]
    pub title: Option<String>,
    /// Optional top-right corner kill badge (e.g. "DOUBLE KILL", "3K").
    #[serde(default)]
    pub badge: Option<String>,
    /// Transition into the NEXT segment:
    /// "fade", "fadewhite", "wipeleft", "wiperight", "slideleft", "smoothleft",
    /// "zoomin", "circleopen", "radial", "pixelize", "none"
    #[serde(default)]
    pub transition_out: Option<String>,
    /// Transition duration in seconds (default 0.35s).
    #[serde(default)]
    pub transition_sec: Option<f64>,
    /// Per-segment game audio volume multiplier (default 1.0).
    #[serde(default = "default_one")]
    pub volume: f64,
}

fn default_speed() -> f64 {
    1.0
}

fn default_one() -> f64 {
    1.0
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MontagePlan {
    /// Primary source video path (used when a segment omits `source`).
    pub input_path: String,
    /// Optional output filename (without directory; saved into Vigil's output_dir).
    #[serde(default)]
    pub output_name: Option<String>,
    /// Optional output width/height (default: 1920x1080 for crisp fast FX rendering; 0 = keep 1920x1080).
    #[serde(default)]
    pub width: Option<u32>,
    #[serde(default)]
    pub height: Option<u32>,
    /// Target FPS (default 60).
    #[serde(default)]
    pub fps: Option<u32>,
    /// Target bitrate in kbps (default 16000; overridden if `target_max_mb` is set).
    #[serde(default)]
    pub bitrate_kbps: Option<u32>,
    /// Optional size cap in MB (e.g. 25 for Discord/QQ sharing).
    #[serde(default)]
    pub target_max_mb: Option<f64>,
    /// Optional background music audio file path.
    #[serde(default)]
    pub bgm_path: Option<String>,
    /// BGM volume multiplier (default 0.32).
    #[serde(default)]
    pub bgm_volume: Option<f64>,
    /// Ordered list of clips to assemble with effects & transitions.
    pub segments: Vec<MontageSegment>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MontageResult {
    pub output_path: String,
    pub duration_sec: f64,
    pub size_bytes: u64,
    pub encoder: String,
    pub render_ms: u64,
}

pub fn find_ffmpeg() -> Option<String> {
    if let Ok(out) = Command::new("ffmpeg").arg("-version").output() {
        if out.status.success() {
            return Some("ffmpeg".to_string());
        }
    }
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        let bundled = PathBuf::from(local)
            .join("Vigil")
            .join("bin")
            .join("ffmpeg.exe");
        if bundled.is_file() {
            return Some(bundled.to_string_lossy().to_string());
        }
    }
    None
}

fn pick_gpu_encoder(ffmpeg: &str) -> (&'static str, Vec<&'static str>) {
    let encoders_out = Command::new(ffmpeg)
        .args(["-hide_banner", "-encoders"])
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
        .unwrap_or_default();

    // Probe actual hardware availability with a tiny 1-frame null encode so we never fail on missing driver
    let candidates: [(&str, Vec<&str>); 3] = [
        ("h264_nvenc", vec!["-preset", "p5", "-rc", "vbr", "-cq", "20"]),
        ("h264_amf", vec!["-quality", "balanced"]),
        ("h264_qsv", vec!["-preset", "medium"]),
    ];
    for (enc, extra) in candidates {
        if !encoders_out.contains(enc) {
            continue;
        }
        let ok = Command::new(ffmpeg)
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=c=black:s=256x256:r=30:d=0.1",
                "-frames:v",
                "1",
                "-c:v",
                enc,
                "-f",
                "null",
                "-",
            ])
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if ok {
            return (enc, extra);
        }
    }
    ("libx264", vec!["-preset", "veryfast", "-crf", "20"])
}

fn find_windows_font_escaped() -> Option<String> {
    let candidates = [
        r"C:\Windows\Fonts\msyhbd.ttc",
        r"C:\Windows\Fonts\msyh.ttc",
        r"C:\Windows\Fonts\segoeuib.ttf",
        r"C:\Windows\Fonts\arialbd.ttf",
    ];
    for c in candidates {
        if Path::new(c).exists() {
            // Escape drive colon and backslashes for FFmpeg drawtext filter
            let esc = c.replace('\\', "/").replace(':', "\\:");
            return Some(esc);
        }
    }
    None
}

fn escape_drawtext(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace(':', "\\:")
        .replace('\'', "\\'")
        .replace('%', "\\%")
        .replace(',', "\\,")
        .replace('[', "\\[")
        .replace(']', "\\]")
}

fn build_atempo_chain(speed: f64) -> String {
    let mut rem = speed.clamp(0.25, 4.0);
    let mut parts = Vec::new();
    while rem < 0.5 {
        parts.push("atempo=0.5".to_string());
        rem /= 0.5;
    }
    while rem > 2.0 {
        parts.push("atempo=2.0".to_string());
        rem /= 2.0;
    }
    parts.push(format!("atempo={rem:.4}"));
    parts.join(",")
}

fn normalize_xfade_name(name: &str) -> Option<&'static str> {
    match name.trim().to_ascii_lowercase().as_str() {
        "" | "none" | "cut" => None,
        "fade" | "crossfade" | "dissolve" => Some("fade"),
        "fadewhite" | "flash" | "white" => Some("fadewhite"),
        "fadeblack" | "black" => Some("fadeblack"),
        "wipeleft" => Some("wipeleft"),
        "wiperight" => Some("wiperight"),
        "slideleft" => Some("slideleft"),
        "slideright" => Some("slideright"),
        "smoothleft" => Some("smoothleft"),
        "smoothright" => Some("smoothright"),
        "zoomin" | "zoom" => Some("zoomin"),
        "circleopen" => Some("circleopen"),
        "radial" => Some("radial"),
        "pixelize" | "glitch" => Some("pixelize"),
        "diagtl" => Some("diagtl"),
        _ => Some("fade"),
    }
}

/// Render a declarative `MontagePlan` into a high-FPS MP4 with gaming VFX, transitions,
/// speed ramps, text overlays, and optional BGM mixing via GPU-accelerated FFmpeg.
pub fn render_montage(plan: &MontagePlan, output_dir: &str) -> Result<MontageResult, String> {
    if plan.segments.is_empty() {
        return Err("segments 不能为空".into());
    }
    let ffmpeg = find_ffmpeg().ok_or_else(|| {
        "未找到 ffmpeg（请确保已安装 ffmpeg 并在 PATH 中，或放到 %LOCALAPPDATA%\\Vigil\\bin\\ffmpeg.exe）"
            .to_string()
    })?;

    let t0 = Instant::now();
    let out_w = plan.width.unwrap_or(1920).clamp(640, 3840);
    let out_h = plan.height.unwrap_or(1080).clamp(360, 2160);
    let out_fps = plan.fps.unwrap_or(60).clamp(24, 120);

    // Build output path inside Vigil's output directory
    let out_filename = if let Some(ref custom) = plan.output_name {
        let trimmed = custom.trim();
        if trimmed.is_empty() {
            default_montage_filename(&plan.input_path, plan.segments.len())
        } else if trimmed.to_ascii_lowercase().ends_with(".mp4") {
            trimmed.to_string()
        } else {
            format!("{trimmed}.mp4")
        }
    } else {
        default_montage_filename(&plan.input_path, plan.segments.len())
    };
    let output_path = PathBuf::from(output_dir).join(&out_filename);
    let output_str = output_path.to_string_lossy().to_string();

    // Validate segment sources and compute per-segment output durations
    let mut cmd = Command::new(&ffmpeg);
    cmd.args(["-y", "-hide_banner", "-loglevel", "error"]);

    let mut seg_out_durs: Vec<f64> = Vec::with_capacity(plan.segments.len());
    for (idx, seg) in plan.segments.iter().enumerate() {
        let src = seg.source.as_deref().unwrap_or(&plan.input_path);
        if !Path::new(src).exists() {
            return Err(format!("第 {} 段源视频不存在: {src}", idx + 1));
        }
        let raw_dur = (seg.end_sec - seg.start_sec).max(0.2);
        let speed = seg.speed.clamp(0.25, 4.0);
        // Fast seek right to segment window
        cmd.args([
            "-ss",
            &format!("{:.3}", seg.start_sec.max(0.0)),
            "-t",
            &format!("{:.3}", raw_dur),
            "-i",
            src,
        ]);
        seg_out_durs.push(raw_dur / speed);
    }

    let bgm_input_idx = if let Some(ref bgm) = plan.bgm_path {
        if !bgm.trim().is_empty() && Path::new(bgm).exists() {
            cmd.args(["-stream_loop", "-1", "-i", bgm]);
            Some(plan.segments.len())
        } else {
            None
        }
    } else {
        None
    };

    let font_esc = find_windows_font_escaped();
    let mut fc_parts: Vec<String> = Vec::new();

    for (i, seg) in plan.segments.iter().enumerate() {
        let speed = seg.speed.clamp(0.25, 4.0);
        let seg_dur = seg_out_durs[i];
        let mut v_filters: Vec<String> = vec![
            format!("setpts=(PTS-STARTPTS)/{speed:.4}"),
            format!("fps={out_fps}"),
            format!(
                "scale={out_w}:{out_h}:force_original_aspect_ratio=decrease,pad={out_w}:{out_h}:(ow-iw)/2:(oh-ih)/2:color=black"
            ),
            "setsar=1".to_string(),
            "format=yuv420p".to_string(),
        ];

        for fx in &seg.effects {
            match fx.trim().to_ascii_lowercase().as_str() {
                "zoom_punch" | "zoom" => {
                    // Punchy 1.12x elastic zoom burst on segment entry (first 0.45s)
                    let punch_w = ((out_w as f64) * 1.12).round() as u32;
                    let punch_h = ((out_h as f64) * 1.12).round() as u32;
                    v_filters.push(format!(
                        "scale=w='if(lt(t,0.45),{out_w}+({punch_w}-{out_w})*sin(t/0.45*PI),{out_w})':h='if(lt(t,0.45),{out_h}+({punch_h}-{out_h})*sin(t/0.45*PI),{out_h})':eval=frame"
                    ));
                    v_filters.push(format!("crop={out_w}:{out_h}:(iw-{out_w})/2:(ih-{out_h})/2"));
                }
                "shake" | "impact" => {
                    // Subtle camera impact shake during the first 0.55s (or climax)
                    let pad_w = out_w + 28;
                    let pad_h = out_h + 28;
                    v_filters.push(format!("scale={pad_w}:{pad_h}"));
                    v_filters.push(format!(
                        "crop={out_w}:{out_h}:x='14+if(lt(t,0.6),12*exp(-4*t)*sin(55*t),0)':y='14+if(lt(t,0.6),10*exp(-4*t)*cos(48*t),0)'"
                    ));
                }
                "flash" | "white_flash" => {
                    // Brief white impact flash in the first 0.22s
                    v_filters.push(
                        "eq=brightness='if(lt(t,0.22),0.55*(1-t/0.22),0)':eval=frame".to_string(),
                    );
                }
                "chromatic" | "rgb_split" | "glitch" => {
                    // Subtle esports chromatic aberration
                    v_filters.push("rgbashift=rh=-5:bh=5:rv=1:bv=-1".to_string());
                }
                "vignette" => {
                    v_filters.push("vignette=PI/4.5".to_string());
                }
                "cinema_grade" | "grade" | "cinematic" => {
                    v_filters.push("eq=contrast=1.08:saturation=1.16:brightness=-0.01".to_string());
                }
                _ => {}
            }
        }

        // Optional title overlay (bottom-center crisp esports typography)
        if let Some(ref title) = seg.title {
            let t = title.trim();
            if !t.is_empty() {
                let font_opt = font_esc
                    .as_ref()
                    .map(|f| format!("fontfile='{f}':"))
                    .unwrap_or_default();
                let esc = escape_drawtext(t);
                let show_end = (seg_dur - 0.15).max(0.4).min(3.5);
                v_filters.push(format!(
                    "drawtext={font_opt}text='{esc}':fontsize={}:fontcolor=white:borderw=3:bordercolor=black@0.85:box=1:boxcolor=black@0.48:boxborderw=14:x=(w-text_w)/2:y=h-text_h-64:enable='between(t,0.1,{show_end:.2})'",
                    (out_h / 24).clamp(24, 56)
                ));
            }
        }

        // Optional top-right kill badge (e.g. "3K", "R7 · CLUTCH")
        if let Some(ref badge) = seg.badge {
            let b = badge.trim();
            if !b.is_empty() {
                let font_opt = font_esc
                    .as_ref()
                    .map(|f| format!("fontfile='{f}':"))
                    .unwrap_or_default();
                let esc = escape_drawtext(b);
                v_filters.push(format!(
                    "drawtext={font_opt}text='{esc}':fontsize={}:fontcolor=white:borderw=2:bordercolor=black@0.9:box=1:boxcolor=0xDC2626@0.82:boxborderw=10:x=w-text_w-42:y=36",
                    (out_h / 32).clamp(20, 40)
                ));
            }
        }

        fc_parts.push(format!("[{i}:v]{}[v{i}]", v_filters.join(",")));

        // Audio processing per segment (speed-synced + volume + 48kHz stereo)
        let vol = seg.volume.clamp(0.0, 3.0);
        let atempo = build_atempo_chain(speed);
        fc_parts.push(format!(
            "[{i}:a]asetpts=PTS-STARTPTS,{atempo},volume={vol:.3},aresample=48000,aformat=sample_fmts=fltp:channel_layouts=stereo[a{i}]"
        ));
    }

    // Chain segments with xfade (video) and acrossfade (audio)
    let mut cur_v = "[v0]".to_string();
    let mut cur_a = "[a0]".to_string();
    let mut total_dur = seg_out_durs[0];

    for i in 1..plan.segments.len() {
        let prev_seg = &plan.segments[i - 1];
        let tr_name = prev_seg
            .transition_out
            .as_deref()
            .and_then(normalize_xfade_name);
        let req_tr_dur = prev_seg.transition_sec.unwrap_or(0.35).clamp(0.1, 1.5);
        let max_safe_tr = (total_dur.min(seg_out_durs[i]) * 0.45).max(0.0);

        if let Some(tr) = tr_name.filter(|_| max_safe_tr >= 0.1) {
            let tr_dur = req_tr_dur.min(max_safe_tr);
            let offset = (total_dur - tr_dur).max(0.0);
            let next_v = format!("[vx{i}]");
            let next_a = format!("[ax{i}]");
            fc_parts.push(format!(
                "{cur_v}[v{i}]xfade=transition={tr}:duration={tr_dur:.3}:offset={offset:.3}{next_v}"
            ));
            fc_parts.push(format!(
                "{cur_a}[a{i}]acrossfade=d={tr_dur:.3}:c1=tri:c2=tri{next_a}"
            ));
            cur_v = next_v;
            cur_a = next_a;
            total_dur = total_dur + seg_out_durs[i] - tr_dur;
        } else {
            let next_v = format!("[vc{i}]");
            let next_a = format!("[ac{i}]");
            fc_parts.push(format!("{cur_v}[v{i}]concat=n=2:v=1:a=0{next_v}"));
            fc_parts.push(format!("{cur_a}[a{i}]concat=n=2:v=0:a=1{next_a}"));
            cur_v = next_v;
            cur_a = next_a;
            total_dur += seg_out_durs[i];
        }
    }

    // Optional BGM mixing with smooth fade-out at the end
    let final_a = if let Some(bgm_idx) = bgm_input_idx {
        let bgm_vol = plan.bgm_volume.unwrap_or(0.32).clamp(0.0, 2.0);
        let fade_start = (total_dur - 1.2).max(0.0);
        fc_parts.push(format!(
            "[{bgm_idx}:a]atrim=0:{total_dur:.3},asetpts=PTS-STARTPTS,volume={bgm_vol:.3},afade=t=in:st=0:d=0.4,afade=t=out:st={fade_start:.3}:d=1.2[bgm]"
        ));
        fc_parts.push(format!(
            "{cur_a}[bgm]amix=inputs=2:duration=first:dropout_transition=2:normalize=0[aout]"
        ));
        "[aout]".to_string()
    } else {
        cur_a
    };

    // Final video bitrate calculation
    let target_kbps = if let Some(max_mb) = plan.target_max_mb {
        let total_bits = max_mb.max(2.0) * 0.90 * 8.0 * 1024.0 * 1024.0;
        let audio_bps = 192_000.0;
        let vid_kbps = ((total_bits / total_dur.max(1.0) - audio_bps) / 1000.0).clamp(800.0, 40_000.0);
        vid_kbps as u32
    } else {
        plan.bitrate_kbps.unwrap_or(16_000).clamp(1500, 60_000)
    };

    let (enc, enc_extra) = pick_gpu_encoder(&ffmpeg);
    let filter_complex = fc_parts.join(";");

    cmd.args(["-filter_complex", &filter_complex]);
    cmd.args(["-map", &cur_v, "-map", &final_a]);
    cmd.args(["-c:v", enc]);
    cmd.args(&enc_extra);
    cmd.args([
        "-b:v",
        &format!("{target_kbps}k"),
        "-maxrate",
        &format!("{}k", (target_kbps as f64 * 1.35) as u32),
        "-bufsize",
        &format!("{}k", target_kbps * 2),
        "-pix_fmt",
        "yuv420p",
        "-c:a",
        "aac",
        "-b:a",
        "192k",
        "-movflags",
        "+faststart",
        &output_str,
    ]);

    let out = cmd
        .output()
        .map_err(|e| format!("启动 ffmpeg 渲染失败: {e}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(format!(
            "ffmpeg 渲染失败 (exit={:?}): {}",
            out.status.code(),
            stderr.chars().take(600).collect::<String>()
        ));
    }

    let size_bytes = std::fs::metadata(&output_path)
        .map(|m| m.len())
        .unwrap_or(0);
    Ok(MontageResult {
        output_path: output_str,
        duration_sec: (total_dur * 100.0).round() / 100.0,
        size_bytes,
        encoder: enc.to_string(),
        render_ms: t0.elapsed().as_millis() as u64,
    })
}

fn default_montage_filename(input_path: &str, seg_count: usize) -> String {
    let stem = Path::new(input_path)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("montage");
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() % 100_000)
        .unwrap_or(0);
    format!("clip_ai-{seg_count}segs_{ts}_{stem}.mp4")
}

/// Extract timestamped JPEG keyframes for an AI agent to visually inspect specific moments.
pub fn extract_frames_at_timestamps(
    input_path: &str,
    timestamps_sec: &[f64],
    width: u32,
) -> Result<Vec<(f64, PathBuf)>, String> {
    if !Path::new(input_path).exists() {
        return Err(format!("视频文件不存在: {input_path}"));
    }
    let ffmpeg = find_ffmpeg().ok_or_else(|| "未找到 ffmpeg".to_string())?;
    let tmp_dir = std::env::temp_dir().join("vigil_mcp_frames");
    let _ = std::fs::create_dir_all(&tmp_dir);

    let font_esc = find_windows_font_escaped();
    let w = width.clamp(320, 1280);
    let mut results = Vec::new();
    let run_id = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() % 1_000_000)
        .unwrap_or(0);

    for (idx, &sec) in timestamps_sec.iter().take(12).enumerate() {
        let clamped = sec.max(0.0);
        let out_jpg = tmp_dir.join(format!("frame_{run_id}_{idx}_{:.1}s.jpg", clamped));
        let label = format!("{:02}:{:05.2}", (clamped as u64) / 60, clamped % 60.0);
        let vf = if let Some(ref f) = font_esc {
            format!(
                "scale={w}:-2,drawtext=fontfile='{f}':text='{}':fontsize=24:fontcolor=white:box=1:boxcolor=black@0.7:boxborderw=6:x=12:y=12",
                escape_drawtext(&label)
            )
        } else {
            format!("scale={w}:-2")
        };

        let status = Command::new(&ffmpeg)
            .args([
                "-y",
                "-hide_banner",
                "-loglevel",
                "error",
                "-ss",
                &format!("{clamped:.3}"),
                "-i",
                input_path,
                "-frames:v",
                "1",
                "-vf",
                &vf,
                "-q:v",
                "4",
                &out_jpg.to_string_lossy(),
            ])
            .status()
            .map_err(|e| format!("抽帧失败: {e}"))?;

        if status.success() && out_jpg.exists() {
            results.push((clamped, out_jpg));
        }
    }
    Ok(results)
}
