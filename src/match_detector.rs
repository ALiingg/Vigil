use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::UI::WindowsAndMessaging::{
    CURSOR_SHOWING, CURSORINFO, GetClipCursor, GetCursorInfo, GetForegroundWindow,
    GetWindowThreadProcessId,
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DetectorKind {
    TarkovLog,
    R6Dissect,
    Cs2Gsi,
    ValorantLog,
    LolLiveApi,
    CursorLock,
}

impl DetectorKind {
    pub fn badge(&self) -> &'static str {
        match self {
            Self::TarkovLog => "塔科夫日志精准识别",
            Self::R6Dissect => "彩六回放目录精准识别",
            Self::Cs2Gsi => "CS2 官方 GSI + 击杀高光",
            Self::ValorantLog => "VALORANT 官方日志识别",
            Self::LolLiveApi => "LoL 对局进程精准识别",
            Self::CursorLock => "通用光标锁定识别",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SupportedGameInfo {
    pub id: String,
    pub display_name: String,
    pub exe_name: String,
    pub detector: DetectorKind,
    pub installed: bool,
    pub matched_path: String,
    pub log_path: String,
}

struct GamePreset {
    id: &'static str,
    display_name: &'static str,
    exe_name: &'static str,
    detector: DetectorKind,
    steam_folder: Option<&'static str>,
    extra_paths: &'static [&'static str],
}

const PRESETS: &[GamePreset] = &[
    GamePreset {
        id: "tarkov",
        display_name: "逃离塔科夫 (EFT)",
        exe_name: "EscapeFromTarkov.exe",
        detector: DetectorKind::TarkovLog,
        steam_folder: Some("Escape from Tarkov"),
        extra_paths: &[
            "Battlestate Games\\EFT",
            "Battlestate Games\\EFT (live)",
            "Battlestate Games\\Escape from Tarkov",
            "BsgLauncher\\EFT",
            "EFT",
            "Escape from Tarkov",
        ],
    },
    GamePreset {
        id: "r6siege",
        display_name: "彩虹六号：围攻 (R6 Siege)",
        exe_name: "RainbowSix.exe",
        detector: DetectorKind::R6Dissect,
        steam_folder: Some("Tom Clancy's Rainbow Six Siege"),
        extra_paths: &[
            "Ubisoft\\Ubisoft Game Launcher\\games\\Tom Clancy's Rainbow Six Siege",
            "Ubisoft Game Launcher\\games\\Tom Clancy's Rainbow Six Siege",
            "Tom Clancy's Rainbow Six Siege",
        ],
    },
    GamePreset {
        id: "deltaforce",
        display_name: "三角洲行动 (Delta Force)",
        exe_name: "DeltaForceClient-Win64-Shipping.exe",
        detector: DetectorKind::CursorLock,
        steam_folder: Some("Delta Force"),
        extra_paths: &["WeGameApps\\rail_apps\\三角洲行动", "Delta Force"],
    },
    GamePreset {
        id: "arenabreakout",
        display_name: "暗区突围：无限",
        exe_name: "UAGame.exe",
        detector: DetectorKind::CursorLock,
        steam_folder: Some("Arena Breakout Infinite"),
        extra_paths: &["Arena Breakout Infinite", "WeGameApps\\rail_apps\\暗区突围"],
    },
    GamePreset {
        id: "cs2",
        display_name: "Counter-Strike 2",
        exe_name: "cs2.exe",
        detector: DetectorKind::Cs2Gsi,
        steam_folder: Some("Counter-Strike Global Offensive"),
        extra_paths: &[],
    },
    GamePreset {
        id: "valorant",
        display_name: "无畏契约 (VALORANT)",
        exe_name: "VALORANT-Win64-Shipping.exe",
        detector: DetectorKind::ValorantLog,
        steam_folder: None,
        extra_paths: &["Riot Games\\VALORANT\\live", "WeGameApps\\rail_apps\\无畏契约"],
    },
    GamePreset {
        id: "lol",
        display_name: "英雄联盟 (LoL)",
        exe_name: "League of Legends.exe",
        detector: DetectorKind::LolLiveApi,
        steam_folder: None,
        extra_paths: &["Riot Games\\League of Legends", "WeGameApps\\英雄联盟"],
    },
    GamePreset {
        id: "pubg",
        display_name: "PUBG: BATTLEGROUNDS",
        exe_name: "TslGame.exe",
        detector: DetectorKind::CursorLock,
        steam_folder: Some("PUBG"),
        extra_paths: &[],
    },
    GamePreset {
        id: "apex",
        display_name: "Apex Legends",
        exe_name: "r5apex.exe",
        detector: DetectorKind::CursorLock,
        steam_folder: Some("Apex Legends"),
        extra_paths: &[],
    },
    GamePreset {
        id: "rust",
        display_name: "Rust",
        exe_name: "RustClient.exe",
        detector: DetectorKind::CursorLock,
        steam_folder: Some("Rust"),
        extra_paths: &[],
    },
    GamePreset {
        id: "cities2",
        display_name: "都市：天际线 2",
        exe_name: "Cities2.exe",
        detector: DetectorKind::CursorLock,
        steam_folder: Some("Cities Skylines II"),
        extra_paths: &[],
    },
    GamePreset {
        id: "cyberpunk",
        display_name: "赛博朋克 2077",
        exe_name: "Cyberpunk2077.exe",
        detector: DetectorKind::CursorLock,
        steam_folder: Some("Cyberpunk 2077"),
        extra_paths: &[],
    },
    GamePreset {
        id: "wukong",
        display_name: "黑神话：悟空",
        exe_name: "b1-Win64-Shipping.exe",
        detector: DetectorKind::CursorLock,
        steam_folder: Some("BlackMythWukong"),
        extra_paths: &[],
    },
];

/// Discover Escape from Tarkov's `Logs` directory across Steam and standalone BSG installs.
pub fn default_tarkov_log_dir() -> String {
    // 1. Check Steam libraries (`Escape from Tarkov\build\Logs` or `Logs`)
    for common in discover_steam_common_dirs() {
        for sub in ["Escape from Tarkov\\build\\Logs", "Escape from Tarkov\\Logs"] {
            let cand = common.join(sub);
            if cand.exists() {
                return cand.to_string_lossy().to_string();
            }
        }
    }
    // 2. Check common drive roots for standalone BSG install
    for drv in ["C:\\", "D:\\", "E:\\", "F:\\"] {
        for rel in [
            "Battlestate Games\\EFT\\Logs",
            "Battlestate Games\\Escape from Tarkov\\Logs",
            "Battlestate Games\\Escape from Tarkov\\build\\Logs",
        ] {
            let cand = PathBuf::from(format!("{drv}{rel}"));
            if cand.exists() {
                return cand.to_string_lossy().to_string();
            }
        }
    }
    // 3. Fallback to %LOCALAPPDATA%
    std::env::var("LOCALAPPDATA")
        .map(|base| {
            PathBuf::from(base)
                .join("Battlestate Games")
                .join("Escape from Tarkov")
                .join("Logs")
                .to_string_lossy()
                .to_string()
        })
        .unwrap_or_default()
}

/// Resolve Rainbow Six Siege installation root from user config (accepting either the game root
/// or its `MatchReplay` / `DissectTmp` subfolder), falling back to automatic Steam/Ubisoft discovery.
pub fn resolve_r6_dir(configured: &str) -> Option<PathBuf> {
    let trimmed = configured.trim();
    if !trimmed.is_empty() {
        let p = PathBuf::from(trimmed);
        if p.exists() {
            if let Some(name) = p.file_name().and_then(|s| s.to_str()) {
                if name.eq_ignore_ascii_case("MatchReplay")
                    || name.eq_ignore_ascii_case("DissectTmp")
                {
                    if let Some(parent) = p.parent() {
                        return Some(parent.to_path_buf());
                    }
                }
            }
            return Some(p);
        }
    }
    default_r6_dir()
}

/// Discover Rainbow Six Siege installation directory across Steam libraries and Ubisoft Connect.
pub fn default_r6_dir() -> Option<PathBuf> {
    for common in discover_steam_common_dirs() {
        for folder in [
            "Tom Clancy's Rainbow Six Siege",
            "Tom Clancy's Rainbow Six Siege X",
        ] {
            let cand = common.join(folder);
            if cand.exists() {
                return Some(cand);
            }
        }
    }
    for drv in ["C:\\", "D:\\", "E:\\", "F:\\", "G:\\"] {
        for prefix in ["", "Games\\", "Program Files\\", "Program Files (x86)\\"] {
            for rel in [
                "Ubisoft\\Ubisoft Game Launcher\\games\\Tom Clancy's Rainbow Six Siege",
                "Tom Clancy's Rainbow Six Siege",
            ] {
                let cand = PathBuf::from(format!("{drv}{prefix}{rel}"));
                if cand.exists() {
                    return Some(cand);
                }
            }
        }
    }
    None
}

/// Discover Steam library roots across all drives by parsing `libraryfolders.vdf`.
fn discover_steam_common_dirs() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    let candidates = [
        "C:\\Program Files (x86)\\Steam",
        "C:\\Program Files\\Steam",
        "C:\\Steam",
        "D:\\Steam",
        "D:\\SteamLibrary",
        "E:\\Steam",
        "E:\\SteamLibrary",
        "F:\\Steam",
        "F:\\SteamLibrary",
    ];

    let mut steam_bases: Vec<PathBuf> = candidates
        .iter()
        .map(PathBuf::from)
        .filter(|p| p.exists())
        .collect();

    // Parse libraryfolders.vdf from any discovered Steam root to find custom drive libraries.
    let existing = steam_bases.clone();
    for base in existing {
        let vdf = base.join("steamapps").join("libraryfolders.vdf");
        if let Ok(content) = fs::read_to_string(&vdf) {
            for line in content.lines() {
                let trimmed = line.trim();
                if trimmed.starts_with("\"path\"") {
                    let parts: Vec<&str> = trimmed.split('"').collect();
                    if parts.len() >= 4 {
                        let raw = parts[3].replace("\\\\", "\\");
                        let p = PathBuf::from(raw);
                        if p.exists() && !steam_bases.contains(&p) {
                            steam_bases.push(p);
                        }
                    }
                }
            }
        }
    }

    for base in steam_bases {
        let common = base.join("steamapps").join("common");
        if common.exists() && !roots.contains(&common) {
            roots.push(common);
        }
    }
    roots
}

/// Auto-scan local drives and Steam libraries for all supported games, honoring manual overrides first.
pub fn scan_supported_games(
    custom_tarkov_log: &str,
    custom_r6_dir: &str,
    custom_game_paths: &HashMap<String, String>,
) -> Vec<SupportedGameInfo> {
    let steam_commons = discover_steam_common_dirs();
    let drives: Vec<String> = (b'C'..=b'Z')
        .map(|ch| format!("{}:\\", ch as char))
        .filter(|d| Path::new(d).exists())
        .collect();
    let tarkov_logs = if !custom_tarkov_log.trim().is_empty() {
        custom_tarkov_log.trim().to_string()
    } else {
        default_tarkov_log_dir()
    };

    let mut results = Vec::with_capacity(PRESETS.len());

    for preset in PRESETS {
        let mut matched_path = String::new();

        // 0. Honor explicit user-configured directory for this game first
        if let Some(manual) = custom_game_paths.get(preset.id) {
            let trimmed = manual.trim();
            if !trimmed.is_empty() && Path::new(trimmed).exists() {
                matched_path = trimmed.to_string();
            }
        }
        if matched_path.is_empty() && preset.id == "r6siege" {
            let trimmed = custom_r6_dir.trim();
            if !trimmed.is_empty() && Path::new(trimmed).exists() {
                matched_path = trimmed.to_string();
            }
        }

        // 1. Check Steam libraries
        if matched_path.is_empty() {
            if let Some(folder) = preset.steam_folder {
                for common in &steam_commons {
                    let cand = common.join(folder);
                    if cand.exists() {
                        matched_path = cand.to_string_lossy().to_string();
                        break;
                    }
                }
            }
        }

        // 2. Check common drive roots & Program Files across all existing drives
        if matched_path.is_empty() {
            'outer: for rel in preset.extra_paths {
                for drv in &drives {
                    for prefix in ["", "Games\\", "Program Files\\", "Program Files (x86)\\"] {
                        let cand = PathBuf::from(format!("{drv}{prefix}{rel}"));
                        if cand.exists() {
                            matched_path = cand.to_string_lossy().to_string();
                            break 'outer;
                        }
                    }
                }
            }
        }

        // 3. For Tarkov, locate actual Logs directory inside matched install folder or fallback
        let log_path = if preset.detector == DetectorKind::TarkovLog {
            let build_logs = if !matched_path.is_empty() {
                let p1 = PathBuf::from(&matched_path).join("build").join("Logs");
                let p2 = PathBuf::from(&matched_path).join("Logs");
                if p1.exists() {
                    p1.to_string_lossy().to_string()
                } else if p2.exists() {
                    p2.to_string_lossy().to_string()
                } else {
                    tarkov_logs.clone()
                }
            } else {
                tarkov_logs.clone()
            };
            if Path::new(&build_logs).exists() {
                if matched_path.is_empty() {
                    matched_path = build_logs.clone();
                }
                build_logs
            } else {
                String::new()
            }
        } else if preset.detector == DetectorKind::R6Dissect && !matched_path.is_empty() {
            let tmp = PathBuf::from(&matched_path).join("DissectTmp");
            let mr = PathBuf::from(&matched_path).join("MatchReplay");
            if tmp.exists() {
                tmp.to_string_lossy().to_string()
            } else if mr.exists() {
                mr.to_string_lossy().to_string()
            } else {
                String::new()
            }
        } else {
            String::new()
        };

        let installed = !matched_path.is_empty();
        results.push(SupportedGameInfo {
            id: preset.id.to_string(),
            display_name: preset.display_name.to_string(),
            exe_name: preset.exe_name.to_string(),
            detector: preset.detector.clone(),
            installed,
            matched_path,
            log_path,
        });
    }

    // Sort installed games first
    results.sort_by(|a, b| b.installed.cmp(&a.installed));
    results
}

#[derive(Clone, Debug)]
pub struct MatchEval {
    pub in_match: bool,
    pub status_label: String,
}

/// Stateful per-session match detector combining:
/// 1. Tarkov log tailing (exact raid enter/exit)
/// 2. LoL official Live Client Data port check
/// 3. Universal Cursor-Lock hysteresis state machine (works for any FPS/TPS/extraction shooter)
pub struct SmartMatchDetector {
    tarkov_log_file: Option<PathBuf>,
    tarkov_offset: u64,
    tarkov_in_raid: bool,

    r6_dir: Option<PathBuf>,
    r6_dir_checked: bool,
    r6_in_match: bool,
    r6_idle_since: Option<Instant>,
    r6_last_flush_mtime: Option<SystemTime>,

    cursor_in_match: bool,
    cursor_hidden_since: Option<Instant>,
    cursor_visible_since: Option<Instant>,
}

impl SmartMatchDetector {
    pub fn new() -> Self {
        Self {
            tarkov_log_file: None,
            tarkov_offset: 0,
            tarkov_in_raid: false,
            r6_dir: None,
            r6_dir_checked: false,
            r6_in_match: false,
            r6_idle_since: None,
            r6_last_flush_mtime: None,
            cursor_in_match: false,
            cursor_hidden_since: None,
            cursor_visible_since: None,
        }
    }

    pub fn reset(&mut self) {
        self.cursor_in_match = false;
        self.cursor_hidden_since = None;
        self.cursor_visible_since = None;
        self.tarkov_in_raid = false;
        self.r6_in_match = false;
        self.r6_idle_since = None;
        self.r6_last_flush_mtime = None;
    }

    pub fn evaluate(
        &mut self,
        exe_name: &str,
        game_pid: u32,
        game_hwnd: isize,
        tarkov_log_dir: &str,
        r6_dir: &str,
        start_delay_sec: u32,
        lobby_grace_sec: u32,
    ) -> MatchEval {
        let lower = exe_name.to_ascii_lowercase();

        // 1. Escape from Tarkov precision log adapter
        if lower == "escapefromtarkov.exe" {
            let log_root = if !tarkov_log_dir.trim().is_empty()
                && Path::new(tarkov_log_dir.trim()).exists()
            {
                tarkov_log_dir.trim().to_string()
            } else {
                default_tarkov_log_dir()
            };
            if Path::new(&log_root).exists() {
                if let Some(in_raid) = self.poll_tarkov_log(&log_root) {
                    return MatchEval {
                        in_match: in_raid,
                        status_label: if in_raid {
                            "战局中 (塔科夫日志精准识别)".to_string()
                        } else {
                            "仓库 / 主菜单待机 (塔科夫日志)".to_string()
                        },
                    };
                }
            }
        }

        // 2. Rainbow Six Siege precision DissectTmp / MatchReplay directory detector
        //    Immune to Alt-Tab / switching screens; zero process contact (pure fs::read_dir).
        if matches!(
            lower.as_str(),
            "rainbowsix.exe" | "rainbowsix_dx11.exe" | "rainbowsix_vulkan.exe"
        ) {
            if let Some(ev) = self.eval_r6_dissect(game_pid, r6_dir, lobby_grace_sec) {
                return ev;
            }
        }

        // 3. League of Legends: `League of Legends.exe` ONLY runs during an actual match/loading
        // (lobby runs in `LeagueClientUx.exe`). Relying strictly on HTTPS port 2999 breaks whenever
        // another local app occupies 2999 (e.g. dev web GUIs) or Riot updates TLS ciphers.
        if lower == "league of legends.exe" {
            let api_ok = check_lol_live_port();
            return MatchEval {
                in_match: true,
                status_label: if api_ok {
                    "对局中 (LoL 官方接口)".to_string()
                } else {
                    "对局中 (LoL 对局进程)".to_string()
                },
            };
        }

        // 4. Counter-Strike 2 official Game State Integration (GSI)
        if lower == "cs2.exe" {
            let snap = crate::cs2_gsi::current_snapshot();
            if snap.active {
                let status_label = if snap.in_match {
                    if !snap.map_name.is_empty() && snap.round > 0 {
                        format!("对局中 (CS2 GSI · {} R{})", snap.map_name, snap.round)
                    } else if !snap.map_name.is_empty() {
                        format!("对局中 (CS2 GSI · {})", snap.map_name)
                    } else {
                        "对局中 (CS2 GSI)".to_string()
                    }
                } else {
                    "大厅待机 (CS2 GSI)".to_string()
                };
                return MatchEval {
                    in_match: snap.in_match,
                    status_label,
                };
            }
        }

        // 5. VALORANT read-only official ShooterGame.log map transition tracker
        // (Zero memory access / zero Vanguard risk; falls back cleanly to Cursor-Lock if absent)
        if lower == "valorant-win64-shipping.exe" {
            if let Some(eval) = eval_valorant_log() {
                return eval;
            }
        }

        // 6. Universal Cursor-Lock hysteresis state machine (works for Tarkov fallback, Delta Force,
        //    Arena Breakout, CS2/VALORANT fallback, PUBG, Apex, Rust, etc.)
        self.eval_cursor_lock(
            game_pid,
            game_hwnd,
            start_delay_sec.max(1),
            lobby_grace_sec.max(5),
        )
    }

    /// Rainbow Six Siege precision match detector using `DissectTmp\P{pid}_*.tmprec`
    /// and `MatchReplay\Match-...-{pid}` directory metadata (never opens game process or files).
    ///
    /// Uses a single unified grace clock (never stacking a 45s flush hold on top of `lobby_grace_sec`)
    /// and tracks `r6_last_flush_mtime` so a stale end-of-match flush cannot endlessly reset the timer.
    fn eval_r6_dissect(
        &mut self,
        game_pid: u32,
        configured_r6_dir: &str,
        lobby_grace_sec: u32,
    ) -> Option<MatchEval> {
        let dir_owned = if !configured_r6_dir.trim().is_empty() {
            resolve_r6_dir(configured_r6_dir)
        } else {
            if !self.r6_dir_checked {
                self.r6_dir = default_r6_dir();
                self.r6_dir_checked = true;
            }
            self.r6_dir.clone()
        };
        let dir = dir_owned.as_ref()?;
        let dissect_tmp = dir.join("DissectTmp");
        let match_replay = dir.join("MatchReplay");
        if !dissect_tmp.exists() && !match_replay.exists() {
            return None;
        }

        let pid_prefix = format!("p{game_pid}_");
        let mut active_tmprec = false;
        if let Ok(entries) = fs::read_dir(&dissect_tmp) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
                if name.starts_with(&pid_prefix) && name.ends_with(".tmprec") {
                    active_tmprec = true;
                    break;
                }
            }
        }

        let pid_suffix = format!("-{game_pid}");
        let mut latest_flush_mtime: Option<SystemTime> = None;
        if let Ok(entries) = fs::read_dir(&match_replay) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().to_string();
                if name.ends_with(&pid_suffix) {
                    if let Ok(meta) = entry.metadata() {
                        if let Ok(modified) = meta.modified() {
                            if latest_flush_mtime.map_or(true, |prev| modified > prev) {
                                latest_flush_mtime = Some(modified);
                            }
                        }
                    }
                }
            }
        }

        Some(self.eval_r6_state(active_tmprec, latest_flush_mtime, lobby_grace_sec))
    }

    fn eval_r6_state(
        &mut self,
        active_tmprec: bool,
        latest_flush_mtime: Option<SystemTime>,
        lobby_grace_sec: u32,
    ) -> MatchEval {
        if active_tmprec {
            self.r6_in_match = true;
            self.r6_idle_since = None;
            if let Some(m) = latest_flush_mtime {
                if self.r6_last_flush_mtime.map_or(true, |prev| m > prev) {
                    self.r6_last_flush_mtime = Some(m);
                }
            }
            return MatchEval {
                in_match: true,
                status_label: "对局中 (彩六回放精准识别 · 切屏不断录)".to_string(),
            };
        }

        // Unified grace period: floor at 35s to cover Ranked operator pick / side-swap cleanly,
        // while honoring the user's configured lobby_grace_sec without stacking +45s on top.
        let grace = lobby_grace_sec.max(35) as u64;
        let now = Instant::now();

        let flush_info = latest_flush_mtime.and_then(|m| {
            let age = m.elapsed().unwrap_or(Duration::from_secs(999));
            Some((m, age))
        });

        if !self.r6_in_match {
            // If Vigil started mid-match right during operator pick after a round flush, join the match
            // anchored at the actual flush time so total grace still equals `grace`.
            if let Some((m, age)) = flush_info {
                let is_unseen = self.r6_last_flush_mtime.map_or(true, |prev| m > prev);
                if is_unseen && age < Duration::from_secs(grace) {
                    self.r6_in_match = true;
                    self.r6_last_flush_mtime = Some(m);
                    self.r6_idle_since = Some(now.checked_sub(age).unwrap_or(now));
                }
            }
        } else if let Some((m, age)) = flush_info {
            // Only refresh the idle clock when a genuinely NEW round flushed to MatchReplay.
            let is_newer_round = self.r6_last_flush_mtime.map_or(true, |prev| m > prev);
            if is_newer_round && age < Duration::from_secs(grace) {
                self.r6_last_flush_mtime = Some(m);
                self.r6_idle_since = Some(now.checked_sub(age).unwrap_or(now));
            }
        }

        if self.r6_in_match {
            let since = *self.r6_idle_since.get_or_insert(now);
            let elapsed = since.elapsed().as_secs();
            if elapsed < grace {
                let remain = grace - elapsed;
                let status_label = if elapsed < 25 {
                    format!("回合切换 / 选干员中 ({remain}s/{grace}s · 切屏不断录)")
                } else {
                    format!("对局结算宽限 ({remain}s/{grace}s · 切屏不断录)")
                };
                return MatchEval {
                    in_match: true,
                    status_label,
                };
            }
            self.r6_in_match = false;
            self.r6_idle_since = None;
            // Intentionally retain r6_last_flush_mtime so the same expired flush cannot re-enter in_match.
        }

        MatchEval {
            in_match: false,
            status_label: "大厅 / 匹配待机 (彩六回放精准识别)".to_string(),
        }
    }

    fn eval_cursor_lock(
        &mut self,
        game_pid: u32,
        game_hwnd: isize,
        start_delay_sec: u32,
        lobby_grace_sec: u32,
    ) -> MatchEval {
        let fg_hwnd = unsafe { GetForegroundWindow() };
        let is_fg = if game_hwnd != 0 && fg_hwnd == HWND(game_hwnd as *mut core::ffi::c_void) {
            true
        } else if game_pid != 0 && !fg_hwnd.0.is_null() {
            let mut fg_pid = 0u32;
            unsafe { GetWindowThreadProcessId(fg_hwnd, Some(&mut fg_pid)) };
            fg_pid == game_pid
        } else {
            false
        };
        let cursor_hidden = is_cursor_hidden();
        let active_gameplay = is_fg && cursor_hidden;

        let now = Instant::now();

        if active_gameplay {
            self.cursor_visible_since = None;
            let since = *self.cursor_hidden_since.get_or_insert(now);
            let held = since.elapsed().as_secs();
            if !self.cursor_in_match && held >= start_delay_sec as u64 {
                self.cursor_in_match = true;
            }
            if self.cursor_in_match {
                MatchEval {
                    in_match: true,
                    status_label: "对局中 (光标锁定识别)".to_string(),
                }
            } else {
                MatchEval {
                    in_match: false,
                    status_label: format!("确认进图中 ({held}s / {start_delay_sec}s)"),
                }
            }
        } else {
            self.cursor_hidden_since = None;
            if self.cursor_in_match {
                let since = *self.cursor_visible_since.get_or_insert(now);
                let vis_sec = since.elapsed().as_secs();
                if vis_sec >= lobby_grace_sec as u64 {
                    self.cursor_in_match = false;
                    self.cursor_visible_since = None;
                    MatchEval {
                        in_match: false,
                        status_label: "仓库 / 大厅待机 (已自动停录)".to_string(),
                    }
                } else {
                    MatchEval {
                        in_match: true,
                        status_label: format!(
                            "舔包 / 切屏宽限中 ({}s 后停录)",
                            (lobby_grace_sec as u64).saturating_sub(vis_sec)
                        ),
                    }
                }
            } else {
                MatchEval {
                    in_match: false,
                    status_label: "仓库 / 大厅待机 (光标可见)".to_string(),
                }
            }
        }
    }

    fn poll_tarkov_log(&mut self, log_root: &str) -> Option<bool> {
        let latest = find_latest_tarkov_app_log(Path::new(log_root))?;

        // If a newer log file appeared, jump to its tail (or scan last 64KB to catch active raid state)
        if self.tarkov_log_file.as_ref() != Some(&latest) {
            let len = fs::metadata(&latest).ok()?.len();
            self.tarkov_log_file = Some(latest.clone());
            // Scan up to last 512 KB on first attach so configuring path mid-raid still detects GameStarted!
            self.tarkov_offset = len.saturating_sub(512 * 1024);
        }

        let mut file = File::open(&latest).ok()?;
        let len = file.metadata().ok()?.len();
        if len < self.tarkov_offset {
            self.tarkov_offset = 0;
        }
        if len > self.tarkov_offset {
            let _ = file.seek(SeekFrom::Start(self.tarkov_offset));
            let mut buf = Vec::new();
            let _ = file.read_to_end(&mut buf);
            self.tarkov_offset = len;

            let text = String::from_utf8_lossy(&buf);
            for line in text.lines() {
                if line.contains("GameStarted:")
                    || line.contains("GameSpawned:")
                    || line.contains("LocalGameStarting")
                {
                    self.tarkov_in_raid = true;
                } else if line.contains("GC mode switched to Enabled")
                    || line.contains("PrepareSelectedProfileLocally")
                    || line.contains("CompleteSelectedProfile")
                    || line.contains("GameEnded")
                    || line.contains("SessionEnded")
                    || line.contains("DisconnectByClient")
                {
                    self.tarkov_in_raid = false;
                }
            }
        }

        Some(self.tarkov_in_raid)
    }
}

/// Detect whether the foreground game currently has the mouse captured for 3D gameplay.
/// Covers ShowCursor(FALSE), SetCursor(NULL) (Unity/Unreal), and center-pixel ClipCursor lock.
fn is_cursor_hidden() -> bool {
    let mut ci = CURSORINFO {
        cbSize: std::mem::size_of::<CURSORINFO>() as u32,
        ..Default::default()
    };
    if unsafe { GetCursorInfo(&mut ci) }.is_ok() {
        if (ci.flags.0 & CURSOR_SHOWING.0) == 0 || ci.hCursor.0.is_null() {
            return true;
        }
    }
    let mut clip = RECT::default();
    if unsafe { GetClipCursor(&mut clip) }.is_ok() {
        let cw = clip.right - clip.left;
        let ch = clip.bottom - clip.top;
        if cw > 0 && cw <= 16 && ch > 0 && ch <= 16 {
            return true;
        }
    }
    false
}

/// Probe LoL Live Client Data API (HTTPS on 127.0.0.1:2999).
/// Sends a minimal TLS 1.2 ClientHello and verifies a TLS record header (`0x16` Handshake or
/// `0x15` Alert) so plain-HTTP services sharing port 2999 (e.g. local dev GUIs) never false-positive.
fn check_lol_live_port() -> bool {
    let addr: SocketAddr = "127.0.0.1:2999".parse().unwrap();
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_millis(120)) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_millis(150)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(150)));
    // Minimal TLS 1.2 ClientHello record (46 bytes)
    const TLS_CLIENT_HELLO: &[u8] = &[
        0x16, 0x03, 0x01, 0x00, 0x29, // TLS record: Handshake, TLS 1.0, len=41
        0x01, 0x00, 0x00, 0x25,       // Handshake: ClientHello, len=37
        0x03, 0x03,                   // Client version: TLS 1.2
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, // 32-byte random
        0x00,                         // Session ID len = 0
        0x00, 0x02, 0x00, 0x2f,       // Cipher suites: TLS_RSA_WITH_AES_128_CBC_SHA
        0x01, 0x00,                   // Compression methods: null
    ];
    if stream.write_all(TLS_CLIENT_HELLO).is_err() {
        return false;
    }
    let mut head = [0u8; 3];
    match stream.read(&mut head) {
        Ok(n) if n >= 2 => (head[0] == 0x16 || head[0] == 0x15) && head[1] == 0x03,
        _ => false,
    }
}

/// Find the most recently modified `application*.log` across all subdirectories of `log_root`.
fn find_latest_tarkov_app_log(log_root: &Path) -> Option<PathBuf> {
    let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
    for entry in fs::read_dir(log_root).ok()?.flatten() {
        let p = entry.path();
        if p.is_dir() {
            let Ok(files) = fs::read_dir(&p) else {
                continue;
            };
            for f in files.flatten() {
                let fp = f.path();
                if !fp.is_file() {
                    continue;
                }
                let name = f.file_name().to_string_lossy().to_ascii_lowercase();
                if name.contains("application") && name.ends_with(".log") {
                    if let Ok(mtime) = f.metadata().and_then(|m| m.modified()) {
                        if best.as_ref().map(|(t, _)| mtime > *t).unwrap_or(true) {
                            best = Some((mtime, fp));
                        }
                    }
                }
            }
        } else if p.is_file() {
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            if name.contains("application") && name.ends_with(".log") {
                if let Ok(mtime) = entry.metadata().and_then(|m| m.modified()) {
                    if best.as_ref().map(|(t, _)| mtime > *t).unwrap_or(true) {
                        best = Some((mtime, p));
                    }
                }
            }
        }
    }
    best.map(|(_, p)| p)
}

/// Read-only VALORANT official `ShooterGame.log` map transition tracker.
/// Checks `%LOCALAPPDATA%\VALORANT\Saved\Logs\ShooterGame.log` (last 256 KB) for the latest
/// `/Game/Maps/<MapName>` load transition:
/// - Menu / Lobby / Init / Transition maps -> Lobby
/// - Any real playable arena map (Ascent, Bind, Haven, Split, Lotus, Sunset, Abyss, etc.) -> InMatch
/// Returns `None` if the log does not exist or hasn't been modified recently (caller falls back to Cursor-Lock).
fn eval_valorant_log() -> Option<MatchEval> {
    let local_app = std::env::var("LOCALAPPDATA").ok()?;
    let log_path = PathBuf::from(local_app)
        .join("VALORANT")
        .join("Saved")
        .join("Logs")
        .join("ShooterGame.log");

    let meta = fs::metadata(&log_path).ok()?;
    let modified = meta.modified().ok()?;
    let age = std::time::SystemTime::now()
        .duration_since(modified)
        .unwrap_or(Duration::from_secs(0));
    if age > Duration::from_secs(2 * 3600) {
        return None;
    }

    let mut f = fs::File::open(&log_path).ok()?;
    let len = meta.len();
    let tail_size: u64 = 256 * 1024;
    if len > tail_size {
        use std::io::Seek;
        let _ = f.seek(std::io::SeekFrom::End(-(tail_size as i64)));
    }
    let mut raw = Vec::new();
    let _ = f.read_to_end(&mut raw);
    let text = String::from_utf8_lossy(&raw);

    let mut last_map: Option<String> = None;
    for line in text.lines() {
        // VALORANT logs map loads like:
        // "LogWorld: Bringing World /Game/Maps/Ascent/Ascent.Ascent up for play"
        // "LogWorld: Bringing World /Game/Maps/Menu/MainMenuV2.MainMenuV2 up for play"
        // "LogShooter: ... Map=/Game/Maps/..."
        if let Some(pos) = line.find("/Game/Maps/") {
            let rest = &line[pos + "/Game/Maps/".len()..];
            let seg = rest
                .split(['/', '.', ' ', '?', '"', '\'', ')', ',', '\r', '\n'])
                .next()
                .unwrap_or("")
                .trim();
            if !seg.is_empty() {
                last_map = Some(seg.to_string());
            }
        }
    }

    let map_token = last_map?;
    let lower = map_token.to_ascii_lowercase();
    let is_menu = lower.contains("menu")
        || lower.contains("lobby")
        || lower.contains("init")
        || lower.contains("transition")
        || lower.contains("characterselect")
        || lower.contains("pregame");

    if is_menu {
        Some(MatchEval {
            in_match: false,
            status_label: "大厅待机 (VALORANT 日志)".to_string(),
        })
    } else {
        Some(MatchEval {
            in_match: true,
            status_label: format!("对局中 (VALORANT · {map_token})"),
        })
    }
}

#[cfg(test)]
mod r6_detector_tests {
    use super::*;

    #[test]
    fn r6_does_not_stack_flush_hold_with_lobby_grace() {
        let mut det = SmartMatchDetector::new();
        let flush_time = SystemTime::now() - Duration::from_secs(50);

        // Active round ends and final round flushed 50s ago with lobby_grace_sec = 45
        let ev1 = det.eval_r6_state(true, None, 45);
        assert!(ev1.in_match);

        // Next tick: tmprec gone, only a 50s-old flush exists (> 45s grace) -> starts single 45s timer
        // from when tmprec disappeared, NOT 45s + 45s.
        let ev2 = det.eval_r6_state(false, Some(flush_time), 45);
        assert!(ev2.in_match);
        // Simulate 46s having elapsed since idle started
        det.r6_idle_since = Some(Instant::now() - Duration::from_secs(46));
        let ev3 = det.eval_r6_state(false, Some(flush_time), 45);
        assert!(!ev3.in_match, "should stop once single grace window elapses");
    }

    #[test]
    fn r6_expired_flush_does_not_retrigger_match() {
        let mut det = SmartMatchDetector::new();
        let flush_time = SystemTime::now() - Duration::from_secs(10);

        // Start in lobby, see a fresh 10s-old flush -> enters match anchored 10s ago
        let ev1 = det.eval_r6_state(false, Some(flush_time), 40);
        assert!(ev1.in_match);

        // Fast-forward past 40s grace while the same flush is still <40s old in wall clock
        det.r6_idle_since = Some(Instant::now() - Duration::from_secs(41));
        let ev2 = det.eval_r6_state(false, Some(flush_time), 40);
        assert!(!ev2.in_match);

        // Subsequent poll with the exact same flush timestamp must stay in lobby
        let ev3 = det.eval_r6_state(false, Some(flush_time), 40);
        assert!(!ev3.in_match);
    }

    #[test]
    fn r6_newer_round_flush_refreshes_timer() {
        let mut det = SmartMatchDetector::new();
        let r1 = SystemTime::now() - Duration::from_secs(20);
        let r2 = SystemTime::now() - Duration::from_secs(2);

        assert!(det.eval_r6_state(false, Some(r1), 40).in_match);
        det.r6_idle_since = Some(Instant::now() - Duration::from_secs(35));

        // A genuinely newer round flush arrives -> refreshes timer instead of stopping
        let ev = det.eval_r6_state(false, Some(r2), 40);
        assert!(ev.in_match);
        assert!(det.r6_idle_since.unwrap().elapsed().as_secs() < 10);
    }
}
