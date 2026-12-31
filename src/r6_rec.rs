use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use chrono::{Local, NaiveDateTime, TimeZone};
use ruzstd::StreamingDecoder;
use serde::{Deserialize, Serialize};

use crate::match_detector::resolve_r6_dir;

const ZSTD_MAGIC: &[u8] = &[0x28, 0xB5, 0x2F, 0xFD];
const KILL_MAGIC: &[u8] = &[
    0xE3, 0x09, 0x00, 0x79, 0x01, 0x00, 0x00, 0x00, 0x01, 0x00, 0x22, 0xD9, 0x13, 0x3C, 0xBA,
];
const VICTIM_MAGIC: &[u8] = &[0x22, 0xAC, 0x19, 0x0F, 0x70];
const TIME_MAGIC: &[u8] = &[0x1F, 0x07, 0xEF, 0xC9, 0x04];

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HighlightMark {
    /// Timestamp in seconds relative to the start of the MP4 file.
    pub video_sec: f64,
    #[serde(default,skip_serializing_if="String::is_empty")]
    pub game_id:String,
    /// `"kill"`, `"death"`, or `"manual"`.
    pub kind: String,
    /// 1-based round number if parsed from R6 `.rec`.
    pub round: u32,
    /// In-game round countdown string (e.g. `"1:56"`).
    pub clock_str: String,
    /// Short chip label (e.g. `"R3 1:56 击杀 lol12345321"`).
    pub label: String,
}

#[derive(Clone, Debug)]
struct RecEvent {
    wall_sec: f64,
    kind: &'static str,
    round: u32,
    clock_str: String,
    opponent: String,
}

pub fn marks_sidecar_path(mp4_path: &str) -> PathBuf {
    PathBuf::from(format!("{mp4_path}.marks.json"))
}

pub fn delete_marks_sidecar(mp4_path: &str) {
    let _=fs::remove_file(format!("{mp4_path}.marks.edited"));
    let p = marks_sidecar_path(mp4_path);
    if p.exists() {
        let _ = fs::remove_file(p);
    }
}

/// Append an in-game manual highlight bookmark (`kind = "manual"`) into `<mp4>.marks.json`.
/// Safe to call repeatedly during active recording; returns the total number of manual bookmarks.
pub fn append_manual_mark(mp4_path: &str, video_sec: f64) -> Result<usize, String> {
    let sidecar = marks_sidecar_path(mp4_path);
    let mut marks: Vec<HighlightMark> = fs::read_to_string(&sidecar)
        .ok()
        .and_then(|t| serde_json::from_str::<Vec<HighlightMark>>(&t).ok())
        .unwrap_or_default();

    let manual_idx = marks.iter().filter(|m| m.kind == "manual").count() + 1;
    marks.push(HighlightMark {
        game_id:String::new(),
        video_sec: video_sec.max(0.0),
        kind: "manual".to_string(),
        round: 0,
        clock_str: String::new(),
        label: format!("★ 高光 #{manual_idx}"),
    });
    marks.sort_by(|a, b| {
        a.video_sec
            .partial_cmp(&b.video_sec)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let json = serde_json::to_string_pretty(&marks)
        .map_err(|e| format!("序列化高光书签失败: {e}"))?;
    fs::write(&sidecar, json).map_err(|e| format!("写入高光书签失败: {e}"))?;
    Ok(manual_idx)
}

/// Append a real-time game event highlight mark (e.g. CS2 GSI kill/death) into `<mp4>.marks.json`.
pub fn append_game_mark(
    mp4_path: &str,
    video_sec: f64,
    kind: &str,
    round: u32,
    label: String,
) -> Result<(), String> {
    let sidecar = marks_sidecar_path(mp4_path);
    let mut marks: Vec<HighlightMark> = fs::read_to_string(&sidecar)
        .ok()
        .and_then(|t| serde_json::from_str::<Vec<HighlightMark>>(&t).ok())
        .unwrap_or_default();

    marks.push(HighlightMark {
        game_id:String::new(),
        video_sec: video_sec.max(0.0),
        kind: kind.to_string(),
        round,
        clock_str: String::new(),
        label,
    });
    marks.sort_by(|a, b| {
        a.video_sec
            .partial_cmp(&b.video_sec)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let json = serde_json::to_string_pretty(&marks)
        .map_err(|e| format!("序列化高光事件失败: {e}"))?;
    fs::write(&sidecar, json).map_err(|e| format!("写入高光事件失败: {e}"))?;
    Ok(())
}

/// Load cached highlight marks from `<mp4>.marks.json`, or scan matching Rainbow Six Siege
/// `MatchReplay\*.rec` files whose round timestamps overlap `[mp4_start, mp4_end]`.
/// Preserves any existing `"manual"` bookmarks when merging newly extracted R6 kill/death marks.
pub fn load_or_extract_marks(
    mp4_path: &str,
    mp4_duration_sec: f64,
    configured_r6_dir: &str,
) -> Vec<HighlightMark> {
    let sidecar = marks_sidecar_path(mp4_path);
    let existing: Vec<HighlightMark> = fs::read_to_string(&sidecar)
        .ok()
        .and_then(|text| serde_json::from_str::<Vec<HighlightMark>>(&text).ok())
        .unwrap_or_default();

    if PathBuf::from(mp4_path).file_name().and_then(|n|n.to_str()).is_some_and(crate::studio::tagged){return existing;}
    if sidecar.exists() && PathBuf::from(format!("{mp4_path}.marks.edited")).is_file(){return existing;}
    let has_auto = existing.iter().any(|m| m.kind == "kill" || m.kind=="death");
    if !existing.is_empty() && (has_auto || !mp4_path.to_ascii_lowercase().contains("rainbowsix")) {
        return existing;
    }

    let extracted = extract_r6_marks_for_mp4(mp4_path, mp4_duration_sec, configured_r6_dir);
    if extracted.is_empty() {
        return existing;
    }

    let mut merged = existing;
    merged.extend(extracted);
    merged.sort_by(|a, b| {
        a.video_sec
            .partial_cmp(&b.video_sec)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    if let Ok(json) = serde_json::to_string_pretty(&merged) {
        let _ = fs::write(&sidecar, json);
    }
    merged
}

/// Extract highlight marks for a given MP4 by matching local R6 `MatchReplay` rounds.
pub fn extract_r6_marks_for_mp4(
    mp4_path: &str,
    mp4_duration_sec: f64,
    configured_r6_dir: &str,
) -> Vec<HighlightMark> {
    if mp4_duration_sec <= 1.0 {
        return Vec::new();
    }
    let Some(r6_dir) = resolve_r6_dir(configured_r6_dir) else {
        return Vec::new();
    };
    let match_replay = r6_dir.join("MatchReplay");
    if !match_replay.exists() {
        return Vec::new();
    }

    let Some(mp4_start_sec) = infer_mp4_start_epoch_sec(mp4_path, mp4_duration_sec) else {
        return Vec::new();
    };
    let mp4_end_sec = mp4_start_sec + mp4_duration_sec;

    // Collect candidate `.rec` files whose mtime overlaps `[mp4_start - 30s, mp4_end + 420s]`
    // (a round starting during the MP4 may flush up to ~5 minutes later).
    let mut candidate_recs: Vec<(u32, PathBuf)> = Vec::new();
    if let Ok(match_dirs) = fs::read_dir(&match_replay) {
        for dir_entry in match_dirs.flatten() {
            let dir_path = dir_entry.path();
            if !dir_path.is_dir() {
                continue;
            }
            if let Ok(files) = fs::read_dir(&dir_path) {
                for f in files.flatten() {
                    let path = f.path();
                    if path.extension().and_then(|e| e.to_str()) != Some("rec") {
                        continue;
                    }
                    let mtime_sec = f
                        .metadata()
                        .ok()
                        .and_then(|m| m.modified().ok())
                        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                        .map(|d| d.as_secs_f64())
                        .unwrap_or(0.0);
                    if mtime_sec >= mp4_start_sec - 30.0 && mtime_sec <= mp4_end_sec + 420.0 {
                        let round = parse_round_number(&path);
                        candidate_recs.push((round, path));
                    }
                }
            }
        }
    }

    if candidate_recs.is_empty() {
        return Vec::new();
    }
    candidate_recs.sort_by(|a, b| a.1.cmp(&b.1));

    let mut marks = Vec::new();
    for (round_num, rec_path) in candidate_recs {
        let events = parse_single_rec(&rec_path, round_num);
        // Count how many kills the local player got in this round for 2K/3K/4K/ACE tags
        let total_kills = events.iter().filter(|e| e.kind == "kill").count();
        let mut kill_idx = 0usize;

        for ev in events {
            let video_sec = ev.wall_sec - mp4_start_sec;
            if video_sec < -2.0 || video_sec > mp4_duration_sec + 2.0 {
                continue;
            }
            let clamped_sec = video_sec.clamp(0.0, mp4_duration_sec);
            let label = if ev.kind == "kill" {
                kill_idx += 1;
                let multi = if total_kills >= 5 {
                    " [ACE]"
                } else if total_kills >= 2 && kill_idx == total_kills {
                    match total_kills {
                        2 => " [2K]",
                        3 => " [3K]",
                        4 => " [4K]",
                        _ => "",
                    }
                } else {
                    ""
                };
                format!("R{} {} 击杀 {}{}", ev.round, ev.clock_str, ev.opponent, multi)
            } else {
                format!("R{} {} 阵亡 ({})", ev.round, ev.clock_str, ev.opponent)
            };

            marks.push(HighlightMark {
                game_id:rec_path.parent().and_then(|p|p.file_name()).unwrap_or_default().to_string_lossy().into_owned(),
                video_sec: (clamped_sec * 10.0).round() / 10.0,
                kind: ev.kind.to_string(),
                round: ev.round,
                clock_str: ev.clock_str,
                label,
            });
        }
    }

    marks.sort_by(|a, b| {
        a.video_sec
            .partial_cmp(&b.video_sec)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    marks
}

/// Infer the recording start wall-clock UNIX timestamp (seconds) from file creation time
/// (preferred, sub-second accurate on NTFS) or filename `YYYYMMDD_HHMMSS_*`.
fn infer_mp4_start_epoch_sec(mp4_path: &str, duration_sec: f64) -> Option<f64> {
    let fname = Path::new(mp4_path)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("");
    // Skip already-trimmed `clip_...` files (their filename start time belongs to the source MP4)
    if fname.starts_with("clip_") {
        return None;
    }

    // 1. Parse `YYYYMMDD_HHMMSS` prefix in local timezone (matches Vigil naming convention)
    let from_name = if fname.len() >= 15 {
        NaiveDateTime::parse_from_str(&fname[..15], "%Y%m%d_%H%M%S")
            .ok()
            .and_then(|ndt| Local.from_local_datetime(&ndt).single())
            .map(|dt| dt.timestamp() as f64)
    } else {
        None
    };

    // 2. Check NTFS creation time (sub-second accurate if file was not copied)
    let from_ctime = fs::metadata(mp4_path)
        .ok()
        .and_then(|m| m.created().ok())
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs_f64());

    match (from_name, from_ctime) {
        (Some(n), Some(c)) if (n - c).abs() < 5.0 => Some(c),
        (Some(n), _) => Some(n),
        (None, Some(c)) => Some(c),
        (None, None) => fs::metadata(mp4_path)
            .ok()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| (d.as_secs_f64() - duration_sec).max(0.0)),
    }
}

fn parse_round_number(rec_path: &Path) -> u32 {
    let stem = rec_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("");
    if let Some(pos) = stem.rfind("-R") {
        if let Ok(n) = stem[pos + 2..].parse::<u32>() {
            return n;
        }
    }
    1
}

/// Parse one R6 `.rec` file (plaintext `dissect` header + segmented Zstd event stream).
fn parse_single_rec(path: &Path, round_num: u32) -> Vec<RecEvent> {
    let Ok(data) = fs::read(path) else {
        return Vec::new();
    };
    let zstd_offsets = find_all_occurrences(&data, ZSTD_MAGIC);
    if zstd_offsets.is_empty() {
        return Vec::new();
    }
    let header = &data[..zstd_offsets[0]];

    let Some(start_ms) = extract_u64_field(header, b"starttime") else {
        return Vec::new();
    };
    let round_start_sec = start_ms as f64 / 1000.0;

    let Some(self_name) = extract_recording_player_name(header) else {
        return Vec::new();
    };

    // Track round phase & elapsed seconds from `starttime`:
    // Prep phase counts down from 45s; Action phase counts down from ~180s (or 150s);
    // Defuser plant resets countdown to ~45s after action phase has begun.
    let mut prep_total: Option<u32> = None;
    let mut action_total: Option<u32> = None;
    let mut plant_anchor_elapsed: Option<f64> = None;
    let mut plant_total: Option<u32> = None;
    let mut last_clock: Option<u32> = None;
    let mut cur_elapsed: f64 = 0.0;

    let mut seen_pairs: HashSet<(String, String)> = HashSet::new();
    let mut results = Vec::new();
    let mut frame_buf = Vec::with_capacity(512 * 1024);

    for (idx, &start) in zstd_offsets.iter().enumerate() {
        let end = zstd_offsets
            .get(idx + 1)
            .copied()
            .unwrap_or(data.len());
        let slice = &data[start..end];

        frame_buf.clear();
        let Ok(mut decoder) = StreamingDecoder::new(slice) else {
            continue;
        };
        // Ignore trailing garbage after a valid frame; read whatever decoded cleanly.
        let _ = decoder.read_to_end(&mut frame_buf);
        if frame_buf.is_empty() {
            continue;
        }

        // Collect all time markers and kill markers in this frame sorted by byte offset
        enum Ev {
            Clock(u32),
            Kill(String, String),
        }
        let mut frame_events: Vec<(usize, Ev)> = Vec::new();

        for pos in find_all_occurrences(&frame_buf, TIME_MAGIC) {
            if pos + 9 <= frame_buf.len() {
                let sec = u32::from_le_bytes([
                    frame_buf[pos + 5],
                    frame_buf[pos + 6],
                    frame_buf[pos + 7],
                    frame_buf[pos + 8],
                ]);
                if sec <= 300 {
                    frame_events.push((pos, Ev::Clock(sec)));
                }
            }
        }

        for pos in find_all_occurrences(&frame_buf, KILL_MAGIC) {
            let q = pos + KILL_MAGIC.len();
            if q >= frame_buf.len() {
                continue;
            }
            let klen = frame_buf[q] as usize;
            if klen == 0 || klen > 36 || q + 1 + klen >= frame_buf.len() {
                continue;
            }
            let killer = String::from_utf8_lossy(&frame_buf[q + 1..q + 1 + klen]).to_string();
            let search_start = q + 1 + klen;
            let search_end = (search_start + 32).min(frame_buf.len());
            if let Some(rel_vi) = find_first(&frame_buf[search_start..search_end], VICTIM_MAGIC) {
                let vp = search_start + rel_vi + VICTIM_MAGIC.len();
                if vp < frame_buf.len() {
                    let vlen = frame_buf[vp] as usize;
                    if vlen >= 1 && vlen <= 36 && vp + 1 + vlen <= frame_buf.len() {
                        let victim =
                            String::from_utf8_lossy(&frame_buf[vp + 1..vp + 1 + vlen]).to_string();
                        frame_events.push((pos, Ev::Kill(killer, victim)));
                    }
                }
            }
        }

        if frame_events.is_empty() {
            continue;
        }
        frame_events.sort_by_key(|(off, _)| *off);

        for (_, ev) in frame_events {
            match ev {
                Ev::Clock(sec) => {
                    if last_clock == Some(sec) {
                        continue;
                    }
                    if action_total.is_none() {
                        if sec > 60 {
                            // Entered action phase!
                            let pt = prep_total.unwrap_or(45);
                            action_total = Some(sec + 1);
                            cur_elapsed = pt as f64 + 1.0;
                        } else {
                            // Prep phase (typically 45s -> 0s)
                            let pt = *prep_total.get_or_insert_with(|| sec.max(44) + 1);
                            if sec <= pt {
                                cur_elapsed = (pt - sec) as f64;
                            }
                        }
                    } else if plant_anchor_elapsed.is_none() {
                        // Action phase; detect sudden jump (defuser planted -> 45s timer)
                        if let Some(prev) = last_clock {
                            if sec > prev + 3 && sec <= 50 {
                                plant_anchor_elapsed = Some(cur_elapsed);
                                plant_total = Some(sec + 1);
                            }
                        }
                        if plant_anchor_elapsed.is_none() {
                            let pt = prep_total.unwrap_or(45) as f64;
                            let at = action_total.unwrap_or(180);
                            if sec > 0 && sec <= at {
                                cur_elapsed = pt + (at - sec) as f64;
                            }
                        }
                    } else if let (Some(anchor), Some(pl_tot)) = (plant_anchor_elapsed, plant_total)
                    {
                        if sec <= pl_tot {
                            cur_elapsed = anchor + (pl_tot - sec) as f64;
                        }
                    }
                    last_clock = Some(sec);
                }
                Ev::Kill(killer, victim) => {
                    let pair = (killer.clone(), victim.clone());
                    if !seen_pairs.insert(pair) {
                        continue;
                    }
                    let clk = last_clock.unwrap_or(0);
                    let clock_str = format!("{}:{:02}", clk / 60, clk % 60);
                    let wall_sec = round_start_sec + cur_elapsed;

                    if killer == self_name && victim != self_name {
                        results.push(RecEvent {
                            wall_sec,
                            kind: "kill",
                            round: round_num,
                            clock_str,
                            opponent: victim,
                        });
                    } else if victim == self_name && killer != self_name {
                        results.push(RecEvent {
                            wall_sec,
                            kind: "death",
                            round: round_num,
                            clock_str,
                            opponent: killer,
                        });
                    }
                }
            }
        }
    }

    results
}

fn find_first(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn find_all_occurrences(haystack: &[u8], needle: &[u8]) -> Vec<usize> {
    let mut out = Vec::new();
    if needle.is_empty() || haystack.len() < needle.len() {
        return out;
    }
    let mut pos = 0;
    while pos + needle.len() <= haystack.len() {
        if let Some(rel) = find_first(&haystack[pos..], needle) {
            let abs = pos + rel;
            out.push(abs);
            pos = abs + needle.len();
        } else {
            break;
        }
    }
    out
}

/// Extract ASCII value string immediately following a dissect header key (`key` + small TLV gap).
fn extract_ascii_after(buf: &[u8], key: &[u8], start_pos: usize) -> Option<(usize, String)> {
    let rel = find_first(&buf[start_pos..], key)?;
    let after = start_pos + rel + key.len();
    let end = (after + 64).min(buf.len());
    let window = &buf[after..end];
    // Skip non-printable TLV length/type separator bytes, then read contiguous printable ASCII
    let s_off = window.iter().position(|&b| (0x20..=0x7E).contains(&b))?;
    let mut e_off = s_off;
    while e_off < window.len() && (0x20..=0x7E).contains(&window[e_off]) {
        e_off += 1;
    }
    if e_off <= s_off {
        return None;
    }
    let val = String::from_utf8_lossy(&window[s_off..e_off]).to_string();
    Some((after + e_off, val))
}

fn extract_u64_field(header: &[u8], key: &[u8]) -> Option<u64> {
    let (_, val) = extract_ascii_after(header, key, 0)?;
    val.parse::<u64>().ok()
}

/// Resolve the local player's username automatically using `recordingplayerid` -> `playerid` -> `playername`.
fn extract_recording_player_name(header: &[u8]) -> Option<String> {
    let (_, rec_pid) = extract_ascii_after(header, b"recordingplayerid", 0)?;
    let mut pid_to_name: HashMap<String, String> = HashMap::new();
    let mut pos = 0;
    while let Some((next_pos, pid)) = extract_ascii_after(header, b"playerid", pos) {
        // Ensure we didn't match `recordingplayerid`
        let key_start = next_pos.saturating_sub(pid.len() + 24);
        let pre_window = &header[key_start..next_pos];
        let is_rec = find_first(pre_window, b"recordingplayerid").is_some();
        if !is_rec {
            let search_lim = (next_pos + 220).min(header.len());
            if let Some((_, name)) = extract_ascii_after(&header[..search_lim], b"playername", next_pos)
            {
                pid_to_name.insert(pid, name);
            }
        }
        pos = next_pos;
    }
    pid_to_name.get(&rec_pid).cloned()
}
