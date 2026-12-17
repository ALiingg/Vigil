use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

pub const CS2_GSI_PORT: u16 = 47921;

#[derive(Debug, Clone)]
pub struct Cs2HighlightEvent {
    pub is_kill: bool,
    pub round: u32,
    pub headshot: bool,
    pub multi_kill: u32,
    pub map_name: String,
}

#[derive(Debug, Clone)]
pub struct Cs2GsiSnapshot {
    pub active: bool,
    pub in_match: bool,
    pub map_name: String,
    pub round: u32,
    pub phase: String,
}

struct Cs2GsiState {
    last_seen: Option<Instant>,
    in_match: bool,
    map_name: String,
    round: u32,
    phase: String,
    // Track local player's stats to detect exact kill/death increments
    last_steamid: String,
    last_kills: Option<u32>,
    last_deaths: Option<u32>,
    last_round_kills: u32,
    last_round_killhs: u32,
    pending_events: Vec<Cs2HighlightEvent>,
}

impl Default for Cs2GsiState {
    fn default() -> Self {
        Self {
            last_seen: None,
            in_match: false,
            map_name: String::new(),
            round: 0,
            phase: String::new(),
            last_steamid: String::new(),
            last_kills: None,
            last_deaths: None,
            last_round_kills: 0,
            last_round_killhs: 0,
            pending_events: Vec::new(),
        }
    }
}

static GSI_STATE: OnceLock<Mutex<Cs2GsiState>> = OnceLock::new();
static SERVER_STARTED: OnceLock<()> = OnceLock::new();

fn state_lock() -> &'static Mutex<Cs2GsiState> {
    GSI_STATE.get_or_init(|| Mutex::new(Cs2GsiState::default()))
}

/// Start the lightweight local HTTP receiver for Valve's official CS2 Game State Integration.
/// Safe to call multiple times; starts only once.
pub fn start_gsi_listener() {
    SERVER_STARTED.get_or_init(|| {
        let _ = ensure_gsi_config_installed();
        std::thread::Builder::new()
            .name("vigil-cs2-gsi".into())
            .spawn(move || {
                let Ok(listener) = TcpListener::bind(("127.0.0.1", CS2_GSI_PORT)) else {
                    return;
                };
                for stream in listener.incoming().flatten() {
                    handle_gsi_connection(stream);
                }
            });
    });
}

/// Query the latest CS2 GSI match state. Returns `active = false` if no GSI packet arrived in 12s.
pub fn current_snapshot() -> Cs2GsiSnapshot {
    let Ok(st) = state_lock().lock() else {
        return Cs2GsiSnapshot {
            active: false,
            in_match: false,
            map_name: String::new(),
            round: 0,
            phase: String::new(),
        };
    };
    let fresh = st
        .last_seen
        .map(|t| t.elapsed() <= Duration::from_secs(12))
        .unwrap_or(false);
    Cs2GsiSnapshot {
        active: fresh,
        in_match: fresh && st.in_match,
        map_name: st.map_name.clone(),
        round: st.round,
        phase: st.phase.clone(),
    }
}

/// Drain any newly detected CS2 local-player kill/death highlight events since the last call.
pub fn take_pending_events() -> Vec<Cs2HighlightEvent> {
    let Ok(mut st) = state_lock().lock() else {
        return Vec::new();
    };
    std::mem::take(&mut st.pending_events)
}

fn handle_gsi_connection(mut stream: TcpStream) {
    let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(500)));

    let mut buf = Vec::with_capacity(8192);
    let mut chunk = [0u8; 4096];
    let mut header_end: Option<usize> = None;
    let mut content_len: usize = 0;

    for _ in 0..16 {
        let Ok(n) = stream.read(&mut chunk) else {
            break;
        };
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
        if header_end.is_none() {
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                header_end = Some(pos + 4);
                let hdr = String::from_utf8_lossy(&buf[..pos]);
                for line in hdr.lines() {
                    if let Some((k, v)) = line.split_once(':') {
                        if k.trim().eq_ignore_ascii_case("content-length") {
                            content_len = v.trim().parse::<usize>().unwrap_or(0);
                        }
                    }
                }
            }
        }
        if let Some(hend) = header_end {
            if buf.len() >= hend + content_len {
                break;
            }
        }
        if buf.len() > 256 * 1024 {
            break;
        }
    }

    let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok");

    if let Some(hend) = header_end {
        let body_end = (hend + content_len).min(buf.len());
        let body = &buf[hend..body_end];
        if let Ok(val) = serde_json::from_slice::<serde_json::Value>(body) {
            process_gsi_payload(&val);
        }
    }
}

fn process_gsi_payload(val: &serde_json::Value) {
    let provider_id = val
        .pointer("/provider/steamid")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let player_id = val
        .pointer("/player/steamid")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let activity = val
        .pointer("/player/activity")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let map_name = val
        .pointer("/map/name")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let map_phase = val
        .pointer("/map/phase")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let round_num = val
        .pointer("/map/round")
        .and_then(|v| v.as_u64())
        .unwrap_or(0) as u32
        + 1;

    let in_match = !map_name.is_empty()
        && matches!(map_phase, "live" | "warmup" | "intermission")
        && activity != "menu";

    let Ok(mut st) = state_lock().lock() else {
        return;
    };
    st.last_seen = Some(Instant::now());
    st.in_match = in_match;
    st.map_name = map_name.to_string();
    st.round = if in_match { round_num } else { 0 };
    st.phase = map_phase.to_string();

    if !in_match {
        st.last_kills = None;
        st.last_deaths = None;
        st.last_round_kills = 0;
        st.last_round_killhs = 0;
        return;
    }

    // Only track kills/deaths when `player` is the local user (not spectating a teammate)
    if provider_id.is_empty() || provider_id != player_id {
        return;
    }

    let kills = val
        .pointer("/player/match_stats/kills")
        .and_then(|v| v.as_u64())
        .map(|v| v as u32);
    let deaths = val
        .pointer("/player/match_stats/deaths")
        .and_then(|v| v.as_u64())
        .map(|v| v as u32);
    let round_kills = val
        .pointer("/player/state/round_kills")
        .and_then(|v| v.as_u64())
        .unwrap_or(0) as u32;
    let round_killhs = val
        .pointer("/player/state/round_killhs")
        .and_then(|v| v.as_u64())
        .unwrap_or(0) as u32;

    if st.last_steamid != provider_id {
        st.last_steamid = provider_id.to_string();
        st.last_kills = kills;
        st.last_deaths = deaths;
        st.last_round_kills = round_kills;
        st.last_round_killhs = round_killhs;
        return;
    }

    if let (Some(prev_k), Some(cur_k)) = (st.last_kills, kills) {
        if cur_k > prev_k && cur_k - prev_k <= 5 {
            let hs = round_killhs > st.last_round_killhs;
            let mk = round_kills.max(1);
            st.pending_events.push(Cs2HighlightEvent {
                is_kill: true,
                round: round_num,
                headshot: hs,
                multi_kill: mk,
                map_name: map_name.to_string(),
            });
        }
    }
    if let (Some(prev_d), Some(cur_d)) = (st.last_deaths, deaths) {
        if cur_d > prev_d && cur_d - prev_d <= 2 {
            st.pending_events.push(Cs2HighlightEvent {
                is_kill: false,
                round: round_num,
                headshot: false,
                multi_kill: 0,
                map_name: map_name.to_string(),
            });
        }
    }

    st.last_kills = kills;
    st.last_deaths = deaths;
    st.last_round_kills = round_kills;
    st.last_round_killhs = round_killhs;
}

/// Automatically install Valve's official `gamestate_integration_vigil.cfg` into every discovered
/// CS2 `game\csgo\cfg` directory so users get zero-config precision CS2 match & kill detection.
pub fn ensure_gsi_config_installed() -> Vec<PathBuf> {
    let mut installed = Vec::new();
    let cfg_content = format!(
        r#""Vigil CS2 Game State Integration"
{{
    "uri" "http://127.0.0.1:{CS2_GSI_PORT}/cs2-gsi"
    "timeout" "5.0"
    "buffer" "0.1"
    "throttle" "0.2"
    "heartbeat" "5.0"
    "data"
    {{
        "provider"            "1"
        "map"                 "1"
        "round"               "1"
        "player_id"           "1"
        "player_state"        "1"
        "player_match_stats"  "1"
    }}
}}
"#
    );

    for cfg_dir in discover_cs2_cfg_dirs() {
        if let Some(p) = write_gsi_cfg(&cfg_dir, &cfg_content) {
            installed.push(p);
        }
    }
    installed
}

/// Install `gamestate_integration_vigil.cfg` inside a user-selected CS2 root or `cfg` directory.
pub fn ensure_gsi_config_in_dir(selected_dir: &std::path::Path) -> Option<PathBuf> {
    let cfg_content = format!(
        r#""Vigil CS2 Game State Integration"
{{
    "uri" "http://127.0.0.1:{CS2_GSI_PORT}/cs2-gsi"
    "timeout" "5.0"
    "buffer" "0.1"
    "throttle" "0.2"
    "heartbeat" "5.0"
    "data"
    {{
        "provider"            "1"
        "map"                 "1"
        "round"               "1"
        "player_id"           "1"
        "player_state"        "1"
        "player_match_stats"  "1"
    }}
}}
"#
    );
    let candidates = [
        selected_dir.join("game").join("csgo").join("cfg"),
        selected_dir.join("csgo").join("cfg"),
        selected_dir.to_path_buf(),
    ];
    for cand in candidates {
        if cand.is_dir() {
            if let Some(p) = write_gsi_cfg(&cand, &cfg_content) {
                return Some(p);
            }
        }
    }
    None
}

fn write_gsi_cfg(cfg_dir: &std::path::Path, cfg_content: &str) -> Option<PathBuf> {
    let target = cfg_dir.join("gamestate_integration_vigil.cfg");
    let needs_write = fs::read_to_string(&target)
        .map(|s| s != cfg_content)
        .unwrap_or(true);
    if needs_write {
        fs::write(&target, cfg_content).ok()?;
    }
    Some(target)
}

fn discover_cs2_cfg_dirs() -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = vec![
        PathBuf::from(r"C:\Program Files (x86)\Steam"),
        PathBuf::from(r"C:\Program Files\Steam"),
    ];
    for drive in ['C', 'D', 'E', 'F', 'G', 'H'] {
        roots.push(PathBuf::from(format!(r"{drive}:\SteamLibrary")));
        roots.push(PathBuf::from(format!(r"{drive}:\Steam")));
        roots.push(PathBuf::from(format!(r"{drive}:\Games\Steam")));
    }

    // Parse Steam's official libraryfolders.vdf to catch custom drives/folders
    let vdf_candidates = [
        PathBuf::from(r"C:\Program Files (x86)\Steam\steamapps\libraryfolders.vdf"),
        PathBuf::from(r"C:\Program Files\Steam\steamapps\libraryfolders.vdf"),
    ];
    for vdf in &vdf_candidates {
        if let Ok(text) = fs::read_to_string(vdf) {
            for line in text.lines() {
                let trimmed = line.trim();
                if let Some(rest) = trimmed.strip_prefix("\"path\"") {
                    if let Some(q1) = rest.find('"') {
                        let tail = &rest[q1 + 1..];
                        if let Some(q2) = tail.find('"') {
                            let raw_path = tail[..q2].replace("\\\\", "\\");
                            roots.push(PathBuf::from(raw_path));
                        }
                    }
                }
            }
        }
    }

    let mut out = Vec::new();
    for root in roots {
        let cfg_dir = root
            .join("steamapps")
            .join("common")
            .join("Counter-Strike Global Offensive")
            .join("game")
            .join("csgo")
            .join("cfg");
        if cfg_dir.is_dir() && !out.iter().any(|p: &PathBuf| p.eq_ignore_ascii_case(&cfg_dir)) {
            out.push(cfg_dir);
        }
    }
    out
}

trait PathEqIgnoreCase {
    fn eq_ignore_ascii_case(&self, other: &Path) -> bool;
}

impl PathEqIgnoreCase for PathBuf {
    fn eq_ignore_ascii_case(&self, other: &Path) -> bool {
        self.to_string_lossy()
            .eq_ignore_ascii_case(&other.to_string_lossy())
    }
}
