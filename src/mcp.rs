use std::io::{self, BufRead, Write};
use std::path::Path;

use serde_json::{Value, json};

use crate::clipper;
use crate::config::{AppConfig, ShareProvider};
use crate::gdrive;
use crate::montage::{self, MontagePlan};
use crate::r6_rec;
use crate::storage;
use crate::uploader;

const PROTOCOL_VERSION: &str = "2024-11-05";

/// Run Vigil's native Model Context Protocol (MCP) server over stdio (`Vigil.exe --mcp`).
/// Works out of the box with DeepSeek Harness, Claude Code, Codex, Cursor, etc.
pub fn run_stdio_server() {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut out = io::BufWriter::new(stdout.lock());

    for line_res in stdin.lock().lines() {
        let Ok(line) = line_res else {
            break;
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(req) = serde_json::from_str::<Value>(trimmed) else {
            let err_resp = json!({
                "jsonrpc": "2.0",
                "id": Value::Null,
                "error": { "code": -32700, "message": "Parse error" }
            });
            let _ = write_json_line(&mut out, &err_resp);
            continue;
        };

        let id = req.get("id").cloned();
        let method = req
            .get("method")
            .and_then(|m| m.as_str())
            .unwrap_or_default();
        let params = req.get("params").cloned().unwrap_or(Value::Null);

        // Notifications have no `id` and expect no response
        if id.is_none() || method.starts_with("notifications/") {
            continue;
        }
        let req_id = id.unwrap_or(Value::Null);

        let resp = match method {
            "initialize" => json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": {
                    "protocolVersion": PROTOCOL_VERSION,
                    "capabilities": {
                        "tools": { "listChanged": false }
                    },
                    "serverInfo": {
                        "name": "vigil-mcp",
                        "version": env!("CARGO_PKG_VERSION")
                    }
                }
            }),
            "ping" => json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": {}
            }),
            "tools/list" => json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": { "tools": tool_definitions() }
            }),
            "tools/call" => {
                let name = params
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default();
                let args = params
                    .get("arguments")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                match dispatch_tool(name, &args) {
                    Ok(content_blocks) => json!({
                        "jsonrpc": "2.0",
                        "id": req_id,
                        "result": {
                            "content": content_blocks,
                            "isError": false
                        }
                    }),
                    Err(err_msg) => json!({
                        "jsonrpc": "2.0",
                        "id": req_id,
                        "result": {
                            "content": [{ "type": "text", "text": err_msg }],
                            "isError": true
                        }
                    }),
                }
            }
            _ => json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "error": { "code": -32601, "message": format!("Method not found: {method}") }
            }),
        };

        if write_json_line(&mut out, &resp).is_err() {
            break;
        }
    }
}

fn write_json_line<W: Write>(w: &mut W, val: &Value) -> io::Result<()> {
    let s = serde_json::to_string(val).unwrap_or_else(|_| "{}".into());
    w.write_all(s.as_bytes())?;
    w.write_all(b"\n")?;
    w.flush()
}

fn tool_definitions() -> Value {
    json!([
        {
            "name": "vigil_list_clips",
            "description": "List game recordings in Vigil's local library with metadata (path, game, size, modified time, highlight count, uploaded status). Filter by game, scope, keyword, or highlights-only.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "game": { "type": "string", "description": "Optional substring filter on game name (e.g. 'RainbowSix', 'cs2', 'VALORANT')." },
                    "scope": { "type": "string", "enum": ["all", "originals", "subclips", "favorites"], "description": "Filter clip scope (default: all)." },
                    "query": { "type": "string", "description": "Optional keyword search against filename or game name." },
                    "only_highlights": { "type": "boolean", "description": "If true, return only recordings that have detected kill/F8 highlight marks." },
                    "limit": { "type": "integer", "description": "Max items to return (default 20, max 100)." }
                }
            }
        },
        {
            "name": "vigil_get_clip_intel",
            "description": "Inspect a recording in depth: returns exact duration, all detected kill/death/F8 highlight marks (.marks.json), and top audio loudness peaks from the 100ms waveform (.wave3.bin) so you can locate intense gunfights and voice reactions immediately.",
            "inputSchema": {
                "type": "object",
                "required": ["path"],
                "properties": {
                    "path": { "type": "string", "description": "Absolute path to the MP4 recording." },
                    "top_audio_peaks": { "type": "integer", "description": "Number of loudest audio peak timestamps to return (default 10)." }
                }
            }
        },
        {
            "name": "vigil_extract_frames",
            "description": "Extract timestamped JPEG frames from a recording at specific timestamps (or evenly spaced across a range) and return them directly as images so a multimodal AI can visually verify gameplay before cutting.",
            "inputSchema": {
                "type": "object",
                "required": ["path"],
                "properties": {
                    "path": { "type": "string", "description": "Absolute path to the MP4 recording." },
                    "timestamps_sec": {
                        "type": "array",
                        "items": { "type": "number" },
                        "description": "Exact timestamps in seconds to capture (up to 12 frames)."
                    },
                    "start_sec": { "type": "number", "description": "If timestamps_sec is omitted, start of range in seconds." },
                    "end_sec": { "type": "number", "description": "If timestamps_sec is omitted, end of range in seconds." },
                    "count": { "type": "integer", "description": "Number of evenly spaced frames when using start_sec/end_sec (default 6, max 12)." },
                    "width": { "type": "integer", "description": "Output frame width in px (default 768)." }
                }
            }
        },
        {
            "name": "vigil_list_effects",
            "description": "List all supported gaming montage VFX effects, transitions, and an example MontagePlan JSON schema for vigil_render_montage.",
            "inputSchema": {
                "type": "object",
                "properties": {}
            }
        },
        {
            "name": "vigil_render_montage",
            "description": "Render an AI-directed gaming highlight montage with GPU-accelerated FFmpeg: multi-segment cuts, slow-motion speed ramps, impact effects (zoom_punch, shake, flash, chromatic, vignette, cinema_grade), smooth xfade transitions, title/kill badges, and optional BGM mixing. Saves directly into Vigil's Clips library.",
            "inputSchema": {
                "type": "object",
                "required": ["input_path", "segments"],
                "properties": {
                    "input_path": { "type": "string", "description": "Primary source MP4 path." },
                    "output_name": { "type": "string", "description": "Optional output filename (e.g. 'clip_ai_r6_clutch.mp4')." },
                    "width": { "type": "integer", "description": "Output width (default 1920)." },
                    "height": { "type": "integer", "description": "Output height (default 1080)." },
                    "fps": { "type": "integer", "description": "Target FPS (default 60)." },
                    "bitrate_kbps": { "type": "integer", "description": "Video bitrate in kbps (default 16000)." },
                    "target_max_mb": { "type": "number", "description": "Optional file size target in MB (e.g. 25 for Discord/QQ)." },
                    "bgm_path": { "type": "string", "description": "Optional local audio file path for background music." },
                    "bgm_volume": { "type": "number", "description": "BGM volume multiplier (default 0.32)." },
                    "segments": {
                        "type": "array",
                        "description": "Ordered segments to assemble.",
                        "items": {
                            "type": "object",
                            "required": ["start_sec", "end_sec"],
                            "properties": {
                                "source": { "type": "string", "description": "Optional override MP4 path for cross-clip montages." },
                                "start_sec": { "type": "number" },
                                "end_sec": { "type": "number" },
                                "speed": { "type": "number", "description": "Playback speed 0.25..4.0 (e.g. 0.45 for slow-mo clutch)." },
                                "effects": {
                                    "type": "array",
                                    "items": { "type": "string" },
                                    "description": "Any combination of: zoom_punch, shake, flash, chromatic, vignette, cinema_grade."
                                },
                                "title": { "type": "string", "description": "Optional bottom-center caption/title text." },
                                "badge": { "type": "string", "description": "Optional top-right red kill badge (e.g. 'DOUBLE KILL', 'R7 CLUTCH')." },
                                "transition_out": { "type": "string", "description": "Transition to next segment: fade, fadewhite, fadeblack, wipeleft, wiperight, slideleft, smoothleft, zoomin, circleopen, radial, pixelize, none." },
                                "transition_sec": { "type": "number", "description": "Transition duration in seconds (default 0.35)." },
                                "volume": { "type": "number", "description": "Game audio volume multiplier (default 1.0)." }
                            }
                        }
                    }
                }
            }
        },
        {
            "name": "vigil_trim_lossless",
            "description": "Fast zero-reencode lossless trim or multi-segment stitch using Vigil's native Media Foundation engine (preserves original 2K/4K 60fps stream with zero quality loss).",
            "inputSchema": {
                "type": "object",
                "required": ["input_path", "segments"],
                "properties": {
                    "input_path": { "type": "string", "description": "Source MP4 path." },
                    "segments": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "required": ["start_sec", "end_sec"],
                            "properties": {
                                "start_sec": { "type": "number" },
                                "end_sec": { "type": "number" }
                            }
                        }
                    }
                }
            }
        },
        {
            "name": "vigil_upload_clip",
            "description": "Upload a rendered clip to Vigil's configured cloud provider (Google Drive or Vigil Share) and return the shareable link.",
            "inputSchema": {
                "type": "object",
                "required": ["path"],
                "properties": {
                    "path": { "type": "string", "description": "Absolute path to the MP4 file to upload." }
                }
            }
        }
    ])
}

fn dispatch_tool(name: &str, args: &Value) -> Result<Vec<Value>, String> {
    match name {
        "vigil_list_clips" => handle_list_clips(args),
        "vigil_get_clip_intel" => handle_get_clip_intel(args),
        "vigil_extract_frames" => handle_extract_frames(args),
        "vigil_list_effects" => handle_list_effects(),
        "vigil_render_montage" => handle_render_montage(args),
        "vigil_trim_lossless" => handle_trim_lossless(args),
        "vigil_upload_clip" => handle_upload_clip(args),
        _ => Err(format!("Unknown tool: {name}")),
    }
}

fn handle_list_clips(args: &Value) -> Result<Vec<Value>, String> {
    let cfg = AppConfig::load();
    let (recs, info) = storage::scan_recordings(&cfg.output_dir, cfg.max_storage_gb);
    let favs = storage::load_favorites();
    let uploaded = storage::load_uploaded_set();

    let game_f = args.get("game").and_then(|v| v.as_str()).unwrap_or("").to_ascii_lowercase();
    let scope = args.get("scope").and_then(|v| v.as_str()).unwrap_or("all");
    let query = args.get("query").and_then(|v| v.as_str()).unwrap_or("").to_ascii_lowercase();
    let only_hl = args.get("only_highlights").and_then(|v| v.as_bool()).unwrap_or(false);
    let limit = args.get("limit").and_then(|v| v.as_u64()).unwrap_or(20).clamp(1, 100) as usize;

    let mut items = Vec::new();
    for r in recs {
        let is_sub = r.filename.starts_with("clip_");
        let is_fav = favs.contains(&r.filename);
        let match_scope = match scope {
            "originals" => !is_sub,
            "subclips" => is_sub,
            "favorites" => is_fav,
            _ => true,
        };
        if !match_scope {
            continue;
        }
        if !game_f.is_empty() && !r.game_name.to_ascii_lowercase().contains(&game_f) {
            continue;
        }
        if !query.is_empty()
            && !r.filename.to_ascii_lowercase().contains(&query)
            && !r.game_name.to_ascii_lowercase().contains(&query)
        {
            continue;
        }
        let marks_path = r6_rec::marks_sidecar_path(&r.path);
        let mark_count = std::fs::read_to_string(&marks_path)
            .ok()
            .and_then(|s| serde_json::from_str::<Vec<r6_rec::HighlightMark>>(&s).ok())
            .map(|v| v.len())
            .unwrap_or(0);
        if only_hl && mark_count == 0 {
            continue;
        }
        let is_uploaded = uploaded.contains(&r.filename.to_ascii_lowercase());
        items.push(json!({
            "filename": r.filename,
            "path": r.path,
            "game": r.game_name,
            "codec": r.codec,
            "size_mb": (r.size_bytes as f64 / (1024.0 * 1024.0) * 100.0).round() / 100.0,
            "modified_unix": r.modified_unix,
            "is_subclip": is_sub,
            "is_favorite": is_fav,
            "is_uploaded": is_uploaded,
            "highlight_count": mark_count
        }));
        if items.len() >= limit {
            break;
        }
    }

    let payload = json!({
        "output_dir": cfg.output_dir,
        "total_clips": info.file_count,
        "used_gb": (info.total_bytes as f64 / (1024.0 * 1024.0 * 1024.0) * 100.0).round() / 100.0,
        "returned": items.len(),
        "clips": items
    });
    Ok(vec![json!({
        "type": "text",
        "text": serde_json::to_string_pretty(&payload).unwrap_or_default()
    })])
}

fn handle_get_clip_intel(args: &Value) -> Result<Vec<Value>, String> {
    let path = args
        .get("path")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "缺少 path 参数".to_string())?;
    if !Path::new(path).exists() {
        return Err(format!("文件不存在: {path}"));
    }
    let cfg = AppConfig::load();
    let dur = clipper::get_mp4_duration_sec(path).unwrap_or(0.0);
    let marks = r6_rec::load_or_extract_marks(path, dur, &cfg.r6_dir);
    let top_n = args
        .get("top_audio_peaks")
        .and_then(|v| v.as_u64())
        .unwrap_or(10)
        .clamp(1, 30) as usize;

    // Extract loudness peaks from 100ms waveform (or compute it on demand)
    let wave = clipper::extract_audio_waveform(path, 0);
    let peaks = find_audio_peaks(&wave, dur, top_n);
    let size_bytes = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);

    let payload = json!({
        "path": path,
        "duration_sec": (dur * 100.0).round() / 100.0,
        "size_mb": (size_bytes as f64 / (1024.0 * 1024.0) * 100.0).round() / 100.0,
        "highlight_marks": marks,
        "audio_peaks": peaks
    });
    Ok(vec![json!({
        "type": "text",
        "text": serde_json::to_string_pretty(&payload).unwrap_or_default()
    })])
}

fn find_audio_peaks(wave: &[f32], dur_sec: f64, top_n: usize) -> Vec<Value> {
    if wave.is_empty() || dur_sec <= 0.1 {
        return Vec::new();
    }
    let bin_sec = dur_sec / wave.len() as f64;
    let min_gap_bins = ((4.0 / bin_sec).round() as usize).max(1);
    let mut indexed: Vec<(usize, f32)> = wave.iter().copied().enumerate().collect();
    indexed.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));

    let mut picked: Vec<(usize, f32)> = Vec::new();
    for (idx, val) in indexed {
        if val < 0.25 {
            break;
        }
        if picked.iter().all(|(p, _)| p.abs_diff(idx) >= min_gap_bins) {
            picked.push((idx, val));
            if picked.len() >= top_n {
                break;
            }
        }
    }
    picked.sort_by_key(|(idx, _)| *idx);
    picked
        .into_iter()
        .map(|(idx, val)| {
            let sec = (idx as f64 + 0.5) * bin_sec;
            json!({
                "sec": (sec * 10.0).round() / 10.0,
                "intensity": (val * 100.0).round() / 100.0
            })
        })
        .collect()
}

fn handle_extract_frames(args: &Value) -> Result<Vec<Value>, String> {
    let path = args
        .get("path")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "缺少 path 参数".to_string())?;
    let width = args.get("width").and_then(|v| v.as_u64()).unwrap_or(768) as u32;

    let timestamps: Vec<f64> = if let Some(arr) = args.get("timestamps_sec").and_then(|v| v.as_array()) {
        arr.iter().filter_map(|v| v.as_f64()).collect()
    } else {
        let dur = clipper::get_mp4_duration_sec(path).unwrap_or(60.0);
        let start = args.get("start_sec").and_then(|v| v.as_f64()).unwrap_or(0.0).max(0.0);
        let end = args
            .get("end_sec")
            .and_then(|v| v.as_f64())
            .unwrap_or(dur)
            .min(dur)
            .max(start + 0.5);
        let count = args.get("count").and_then(|v| v.as_u64()).unwrap_or(6).clamp(1, 12) as usize;
        if count == 1 {
            vec![(start + end) * 0.5]
        } else {
            (0..count)
                .map(|i| start + (end - start) * (i as f64) / ((count - 1) as f64))
                .collect()
        }
    };

    let frames = montage::extract_frames_at_timestamps(path, &timestamps, width)?;
    let mut blocks = Vec::new();
    let summary: Vec<Value> = frames
        .iter()
        .map(|(sec, p)| json!({ "sec": sec, "file": p.to_string_lossy() }))
        .collect();
    blocks.push(json!({
        "type": "text",
        "text": serde_json::to_string_pretty(&json!({ "extracted": summary })).unwrap_or_default()
    }));
    for (_, jpg_path) in frames {
        if let Ok(bytes) = std::fs::read(&jpg_path) {
            blocks.push(json!({
                "type": "image",
                "data": base64_encode(&bytes),
                "mimeType": "image/jpeg"
            }));
        }
    }
    Ok(blocks)
}

fn handle_list_effects() -> Result<Vec<Value>, String> {
    let info = json!({
        "effects": {
            "zoom_punch": "Elastic 1.12x zoom burst on entry (great for kill moments & drop beats)",
            "shake": "Damped camera impact shake (0.6s punchy recoil/explosion feel)",
            "flash": "Crisp 0.22s white impact flash on cut entry",
            "chromatic": "Subtle RGB split / chromatic aberration esports style",
            "vignette": "Cinematic edge darkening for focus",
            "cinema_grade": "Punchy high-contrast, +16% saturation esports color grade"
        },
        "transitions": [
            "fade", "fadewhite", "fadeblack", "wipeleft", "wiperight",
            "slideleft", "slideright", "smoothleft", "smoothright",
            "zoomin", "circleopen", "radial", "pixelize", "none"
        ],
        "example_plan": {
            "input_path": "C:\\Users\\...\\20261213_012830_RainbowSix_h264.mp4",
            "output_name": "clip_ai_r6_highlights.mp4",
            "width": 1920,
            "height": 1080,
            "fps": 60,
            "segments": [
                {
                    "start_sec": 120.0,
                    "end_sec": 128.0,
                    "speed": 1.0,
                    "effects": ["cinema_grade", "vignette"],
                    "badge": "R3 · KILL",
                    "transition_out": "fadewhite",
                    "transition_sec": 0.3
                },
                {
                    "start_sec": 980.5,
                    "end_sec": 986.0,
                    "speed": 0.55,
                    "effects": ["zoom_punch", "shake", "flash", "cinema_grade"],
                    "title": "R7 · 1v2 CLUTCH DOUBLE KILL",
                    "badge": "2K CLUTCH",
                    "transition_out": "none"
                }
            ]
        }
    });
    Ok(vec![json!({
        "type": "text",
        "text": serde_json::to_string_pretty(&info).unwrap_or_default()
    })])
}

fn handle_render_montage(args: &Value) -> Result<Vec<Value>, String> {
    let plan: MontagePlan =
        serde_json::from_value(args.clone()).map_err(|e| format!("MontagePlan 参数错误: {e}"))?;
    let cfg = AppConfig::load();
    let res = montage::render_montage(&plan, &cfg.output_dir)?;
    Ok(vec![json!({
        "type": "text",
        "text": serde_json::to_string_pretty(&res).unwrap_or_default()
    })])
}

fn handle_trim_lossless(args: &Value) -> Result<Vec<Value>, String> {
    let input_path = args
        .get("input_path")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "缺少 input_path".to_string())?;
    let segs_val = args
        .get("segments")
        .and_then(|v| v.as_array())
        .ok_or_else(|| "缺少 segments".to_string())?;
    let mut segs = Vec::new();
    for item in segs_val {
        let s = item
            .get("start_sec")
            .and_then(|v| v.as_f64())
            .ok_or_else(|| "segment 缺少 start_sec".to_string())?;
        let e = item
            .get("end_sec")
            .and_then(|v| v.as_f64())
            .ok_or_else(|| "segment 缺少 end_sec".to_string())?;
        segs.push((s, e));
    }
    let out_path = if segs.len() == 1 {
        clipper::trim_mp4_lossless(input_path, segs[0].0, segs[0].1)?
            .to_string_lossy()
            .to_string()
    } else {
        clipper::stitch_mp4_segments(input_path, None, &segs, None, 1.0)?
    };
    let size_bytes = std::fs::metadata(&out_path).map(|m| m.len()).unwrap_or(0);
    Ok(vec![json!({
        "type": "text",
        "text": serde_json::to_string_pretty(&json!({
            "output_path": out_path,
            "size_mb": (size_bytes as f64 / (1024.0 * 1024.0) * 100.0).round() / 100.0
        })).unwrap_or_default()
    })])
}

fn handle_upload_clip(args: &Value) -> Result<Vec<Value>, String> {
    let path = args
        .get("path")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "缺少 path 参数".to_string())?;
    if !Path::new(path).exists() {
        return Err(format!("文件不存在: {path}"));
    }
    let cfg = AppConfig::load();
    let favs = storage::load_favorites();
    let res = match cfg.share_provider {
        ShareProvider::GoogleDrive => {
            let link = gdrive::upload_video_and_share(
                &cfg.gdrive_client_id,
                &cfg.gdrive_client_secret,
                &cfg.gdrive_folder_name,
                cfg.gdrive_max_storage_gb,
                path,
                &favs,
            )?;
            if let Some(fname) = Path::new(path).file_name().and_then(|s| s.to_str()) {
                storage::mark_uploaded(fname);
            }
            json!({
                "provider": "GoogleDrive",
                "url": link.share_url,
                "pruned_count": link.pruned_count
            })
        }
        ShareProvider::CustomServer => {
            let up = uploader::upload_clip_to_server(
                &cfg.share_server_url,
                &cfg.share_server_token,
                path,
            )?;
            if let Some(fname) = Path::new(path).file_name().and_then(|s| s.to_str()) {
                storage::mark_uploaded(fname);
            }
            json!({
                "provider": "VigilShare",
                "url": up.url
            })
        }
    };
    Ok(vec![json!({
        "type": "text",
        "text": serde_json::to_string_pretty(&res).unwrap_or_default()
    })])
}

fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity((input.len() + 2) / 3 * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((n >> 6) & 63) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(n & 63) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}
