use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{Local, NaiveDateTime, TimeZone, Utc};
use gpui_kit::base::animation::{EffectTransition, ease_out_cubic};
use gpui_kit::base::{StyledExt, spring};
use gpui_kit::component::{
    ActiveTheme, Icon, IconName, Sizable, TitleBar,
    button::{Button, ButtonVariants},
    chart::AreaChart,
    input::{Input, InputState},
    progress::Progress,
    slider::{Slider, SliderEvent, SliderState, SliderValue},
    spinner::Spinner,
    switch::Switch,
    theme::{Theme, ThemeMode},
};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

use crate::autostart;
use crate::capture::audio::{self, AudioDeviceInfo};
use crate::clipper;
use crate::config::{
    AppConfig, AudioCaptureMode, AutoCloudUploadMode, CaptureMode, ShareProvider, VideoCodec,
};
use crate::engine::EngineSnapshot;
use crate::gdrive::{self, CloudVideoItem};
use crate::ipc::RemoteEngine;
use crate::match_detector::SupportedGameInfo;
use crate::picker;
use crate::r6_rec::{self, HighlightMark};
use crate::storage::{self, RecordingItem};
use crate::updater;
use crate::uploader;
use crate::watcher::WindowProcess;

#[derive(Clone, Copy, PartialEq, Eq)]
enum NavTab {
    Overview,
    Clips,
    Games,
    Settings,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RecTransition {
    Starting,
    Stopping,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SettingsSection {
    Appearance,
    Video,
    Audio,
    Automation,
    Storage,
    Share,
    About,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ClipsScope {
    Originals,
    SubClips,
    Favorites,
    Cloud,
}

enum LibraryEntry<'a> {
    Local {
        rec: &'a RecordingItem,
        in_cloud: bool,
    },
    CloudOnly {
        cv: &'a CloudVideoItem,
        game_name: String,
        codec: String,
        clip_range_label: Option<String>,
        sort_unix: i64,
    },
}

impl<'a> LibraryEntry<'a> {
    fn size_bytes(&self) -> u64 {
        match self {
            Self::Local { rec, .. } => rec.size_bytes,
            Self::CloudOnly { cv, .. } => cv.size_bytes,
        }
    }

    fn sort_unix(&self) -> i64 {
        match self {
            Self::Local { rec, .. } => rec.modified_unix,
            Self::CloudOnly { sort_unix, .. } => *sort_unix,
        }
    }
}

enum InspectedItem<'a> {
    Local(&'a RecordingItem),
    Cloud(&'a CloudVideoItem),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DateFilter {
    All,
    Today,
    Last7Days,
    Last30Days,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ClipSort {
    Newest,
    Oldest,
    Largest,
    MostKills,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TrimExportMode {
    Lossless,
    Max10MB,
    Max25MB,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TheaterRightTab {
    Playlist,
    Highlights,
}

#[derive(Clone)]
struct FpsPoint {
    label: SharedString,
    fps: f64,
}

/// Argus × Arke Windows 11 Fluent color palette (exact tokens from Argus theme.json + Arke theme.rs)
struct Palette {
    app_bg: Rgba,
    chrome_bg: Rgba,
    card_bg: Rgba,
    surface_subtle: Rgba,
    seg_track: Rgba,
    row_hover: Rgba,
    border: Rgba,
    border_subtle: Rgba,
    text_primary: Rgba,
    text_secondary: Rgba,
    text_muted: Rgba,
    accent: Rgba,
    accent_soft: Hsla,
    success: Rgba,
    danger: Rgba,
    purple: Rgba,
    amber: Rgba,
    rose: Rgba,
    pill_bg: Rgba,
    is_dark: bool,
}

fn parse_hex_rgb(hex: &str) -> Option<u32> {
    let clean = hex.trim().trim_start_matches('#');
    if clean.len() != 6 {
        return None;
    }
    u32::from_str_radix(clean, 16).ok()
}

struct ThemePresetDef {
    id: &'static str,
    name: &'static str,
    desc: &'static str,
    app_bg: u32,
    chrome_bg: u32,
    card_bg: u32,
    surface_subtle: u32,
    seg_track: u32,
    row_hover: u32,
    border: u32,
    border_subtle: u32,
    pill_bg: u32,
    accent: u32,
    accent_bright: u32,
}

const THEME_PRESETS: &[ThemePresetDef] = &[
    ThemePresetDef {
        id: "insights",
        name: "Insights 幻影紫",
        desc: "深蓝黑影院底 + 电光紫",
        app_bg: 0x0b0d14,
        chrome_bg: 0x0f121e,
        card_bg: 0x141826,
        surface_subtle: 0x191f31,
        seg_track: 0x101420,
        row_hover: 0x1e253b,
        border: 0x242a40,
        border_subtle: 0x1b2033,
        pill_bg: 0x1b2135,
        accent: 0x7c5cff,
        accent_bright: 0x9b82ff,
    },
    ThemePresetDef {
        id: "cyber",
        name: "Cyber 霓虹青",
        desc: "冷调碳黑 + 赛博青蓝",
        app_bg: 0x080d14,
        chrome_bg: 0x0c131d,
        card_bg: 0x111a26,
        surface_subtle: 0x162232,
        seg_track: 0x0d1520,
        row_hover: 0x1b2a3d,
        border: 0x22344a,
        border_subtle: 0x182536,
        pill_bg: 0x162435,
        accent: 0x06b6d4,
        accent_bright: 0x38bdf8,
    },
    ThemePresetDef {
        id: "tarkov",
        name: "Tarkov 战术金",
        desc: "哑光军工黑 + 战术琥珀",
        app_bg: 0x0f0e0b,
        chrome_bg: 0x15130f,
        card_bg: 0x1b1914,
        surface_subtle: 0x23201a,
        seg_track: 0x171510,
        row_hover: 0x2a261f,
        border: 0x363127,
        border_subtle: 0x27231c,
        pill_bg: 0x24211b,
        accent: 0xf59e0b,
        accent_bright: 0xfbbf24,
    },
    ThemePresetDef {
        id: "crimson",
        name: "Crimson 绯红电竞",
        desc: "暗曜石黑 + 绯红霓虹",
        app_bg: 0x100a0d,
        chrome_bg: 0x160e12,
        card_bg: 0x1d1318,
        surface_subtle: 0x261920,
        seg_track: 0x181014,
        row_hover: 0x2f1f28,
        border: 0x3d2833,
        border_subtle: 0x2b1c24,
        pill_bg: 0x281a21,
        accent: 0xf43f5e,
        accent_bright: 0xfb7185,
    },
    ThemePresetDef {
        id: "emerald",
        name: "Emerald 极光翠",
        desc: "幽暗墨绿 + 翡翠青绿",
        app_bg: 0x09100d,
        chrome_bg: 0x0e1713,
        card_bg: 0x131f1a,
        surface_subtle: 0x192822,
        seg_track: 0x0f1a15,
        row_hover: 0x20332b,
        border: 0x284036,
        border_subtle: 0x1c2e26,
        pill_bg: 0x192a23,
        accent: 0x10b981,
        accent_bright: 0x34d399,
    },
    ThemePresetDef {
        id: "oled",
        name: "Pure OLED 纯黑",
        desc: "零背光真黑 + 极地冰蓝",
        app_bg: 0x000000,
        chrome_bg: 0x08090c,
        card_bg: 0x101218,
        surface_subtle: 0x171a22,
        seg_track: 0x0b0d12,
        row_hover: 0x1d212b,
        border: 0x262b38,
        border_subtle: 0x191d26,
        pill_bg: 0x161922,
        accent: 0x38bdf8,
        accent_bright: 0x7dd3fc,
    },
];

impl Palette {
    fn of(is_dark: bool, preset_id: &str, custom_accent_hex: &str) -> Self {
        let custom_accent = parse_hex_rgb(custom_accent_hex);
        if is_dark {
            let preset = THEME_PRESETS
                .iter()
                .find(|t| t.id.eq_ignore_ascii_case(preset_id))
                .unwrap_or(&THEME_PRESETS[0]);
            let accent_rgb = custom_accent.unwrap_or(preset.accent);
            let accent = rgb(accent_rgb);
            let accent_h = Hsla::from(accent);
            let accent_soft = Hsla { a: 0.16, ..accent_h };
            let bright_rgb = if custom_accent.is_some() {
                let h = Hsla {
                    l: (accent_h.l + 0.10).min(0.84),
                    ..accent_h
                };
                Rgba::from(h)
            } else {
                rgb(preset.accent_bright)
            };
            Self {
                app_bg: rgb(preset.app_bg),
                chrome_bg: rgb(preset.chrome_bg),
                card_bg: rgb(preset.card_bg),
                surface_subtle: rgb(preset.surface_subtle),
                seg_track: rgb(preset.seg_track),
                row_hover: rgb(preset.row_hover),
                border: rgb(preset.border),
                border_subtle: rgb(preset.border_subtle),
                text_primary: rgb(0xedf0f7),
                text_secondary: rgb(0x9ca4ba),
                text_muted: rgb(0x69728a),
                accent,
                accent_soft,
                success: rgb(0x34d399),
                danger: rgb(0xef4444),
                purple: bright_rgb,
                amber: rgb(0xf59e0b),
                rose: rgb(0xf43f5e),
                pill_bg: rgb(preset.pill_bg),
                is_dark: true,
            }
        } else {
            let preset = THEME_PRESETS
                .iter()
                .find(|t| t.id.eq_ignore_ascii_case(preset_id))
                .unwrap_or(&THEME_PRESETS[0]);
            let accent_rgb = custom_accent.unwrap_or(if preset_id == "insights" {
                0x6d4aff
            } else {
                preset.accent
            });
            let accent = rgb(accent_rgb);
            let accent_h = Hsla::from(accent);
            Self {
                app_bg: rgb(0xf3f4f8),
                chrome_bg: rgb(0xf3f4f8),
                card_bg: rgb(0xffffff),
                surface_subtle: rgb(0xf8f9fc),
                seg_track: rgb(0xe9ebf2),
                row_hover: rgb(0xeef0f6),
                border: rgb(0xdfe2ec),
                border_subtle: rgb(0xebedf5),
                text_primary: rgb(0x181a24),
                text_secondary: rgb(0x555a6e),
                text_muted: rgb(0x888ea3),
                accent,
                accent_soft: Hsla { a: 0.12, ..accent_h },
                success: rgb(0x16a34a),
                danger: rgb(0xdc2626),
                purple: accent,
                amber: rgb(0xd97706),
                rose: rgb(0xe11d48),
                pill_bg: rgb(0xecedf4),
                is_dark: false,
            }
        }
    }
}

pub struct ClipLiteApp {
    engine: RemoteEngine,
    tab: NavTab,
    settings_section: SettingsSection,
    show_inspector: bool,
    clips_view_grid: bool,
    clips_scope: ClipsScope,
    clips_game_filter: Option<String>,
    clips_date_filter: DateFilter,
    clips_only_highlights: bool,
    clips_only_uploaded: bool,
    clips_sort: ClipSort,
    input_clips_search: Entity<InputState>,
    inspected_clip_path: Option<String>,
    gdrive_connected: bool,
    gdrive_authing: bool,
    show_gdrive_advanced: bool,
    autostart_enabled: bool,
    cloud_videos: Vec<CloudVideoItem>,
    cloud_loading: bool,
    cloud_downloading_id: Option<String>,
    inspected_cloud_id: Option<String>,
    pending_cloud_delete_id: Option<String>,
    share_quota_bytes: Option<u64>,
    share_testing: bool,
    thumb_cache: HashMap<String, Option<Arc<RenderImage>>>,
    /// Records `(size_bytes, modified_unix)` when a thumbnail decode was last attempted so
    /// files that finish finalizing shortly after recording stops automatically retry.
    thumb_attempted_meta: HashMap<String, (u64, i64)>,
    thumb_in_flight: std::collections::HashSet<String>,
    marks_badge_cache: HashMap<String, usize>,
    tab_anim_gen: u64,
    settings_anim_gen: u64,
    inspector_anim_gen: u64,
    snap: EngineSnapshot,
    rec_transition: Option<RecTransition>,
    rec_transition_hwnd: Option<isize>,
    draft: AppConfig,
    recordings: Vec<RecordingItem>,
    processes: Vec<WindowProcess>,
    supported_games: Vec<SupportedGameInfo>,
    fps_history: VecDeque<FpsPoint>,
    fps_chart_window: usize,
    fps_chart_pan_back: usize,
    last_frames: u64,
    last_poll_at: Instant,
    live_fps: f64,
    sample_tick: u32,
    notice: SharedString,
    toast_msg: Option<(SharedString, bool, u64)>,
    toast_gen: u64,
    settings_save_badge: Option<(SharedString, bool, u64)>,
    settings_save_gen: u64,
    studio:crate::studio::Options,
    custom_wallpaper: Option<Arc<RenderImage>>,
    wallpaper_busy: bool,
    studio_busy:bool,
    mark_selected:Option<usize>,mark_hovered:Option<usize>,mark_confirm:Option<usize>,hover_serial:u64,
    hover_on_popup: bool,
    bulk_mode: bool,
    bulk_confirm: Vec<String>,
    bulk_selected: std::collections::HashSet<String>,
    pending_delete_path: Option<String>,

    input_search: Entity<InputState>,
    input_new_game: Entity<InputState>,
    input_output_dir: Entity<InputState>,
    input_max_gb: Entity<InputState>,
    input_bitrate: Entity<InputState>,
    input_grace_sec: Entity<InputState>,

    // Clip trim & share state
    app_focus: FocusHandle,
    selected_clip: Option<RecordingItem>,
    selected_duration: f64,
    playhead_sec: f64,
    preview_playing: bool,
    preview_fullscreen: bool,
    preview_dragging: bool,
    theater_trim_open: bool,
    theater_audio_open: bool,
    theater_right_tab: TheaterRightTab,
    theater_confirm_delete: bool,
    preview_volume: f32,
    preview_muted: bool,
    slider_preview_vol: Entity<SliderState>,
    _preview_vol_sub: Subscription,
    trim_export_mode: TrimExportMode,
    timeline_view_start: f64,
    timeline_view_end: f64,
    stitch_segments: Vec<(f64, f64, String)>,
    play_until_sec: Option<f64>,
    preview_gen: u64,
    preview_player: Option<clipper::PreviewPlayer>,
    preview_image: Option<Arc<RenderImage>>,
    clip_marks: Vec<HighlightMark>,
    marks_loading: bool,
    clip_waveform: Arc<Vec<f32>>,
    waveform_loading: bool,
    waveform_cancel: Arc<std::sync::atomic::AtomicBool>,
    slider_timeline: Entity<SliderState>,
    _slider_sub: Subscription,
    slider_trim_range: Entity<SliderState>,
    _trim_slider_sub: Subscription,
    trim_last_range: (f64, f64),
    trim_drag_is_start: bool,
    last_trimmed_path: Option<String>,
    last_share_url: Option<String>,
    trimming: bool,
    uploading: bool,
    uploading_path: Option<String>,
    upload_sent_bytes: Arc<std::sync::atomic::AtomicU64>,
    upload_total_bytes: u64,
    upload_started_at: Option<Instant>,
    pending_batch_offload: bool,
    batch_offloading: bool,
    batch_offload_cancel: Arc<std::sync::atomic::AtomicBool>,
    batch_offload_done: usize,
    batch_offload_total: usize,
    batch_offload_freed_bytes: u64,
    batch_offload_current_name: String,
    update_checking: bool,
    update_available: Option<updater::ReleaseInfo>,
    update_banner_dismissed: bool,
    border_banner_dismissed: bool,
    update_show_notes: bool,
    update_status_text: String,
    update_last_checked_at: i64,
    update_error: Option<String>,
    update_downloading: bool,
    update_dl_bytes: Arc<std::sync::atomic::AtomicU64>,
    update_dl_total: Arc<std::sync::atomic::AtomicU64>,
    update_dl_cancel: Arc<std::sync::atomic::AtomicBool>,
    update_dl_started_at: Option<Instant>,
    input_trim_start: Entity<InputState>,
    input_trim_end: Entity<InputState>,
    input_share_url: Entity<InputState>,
    input_share_token: Entity<InputState>,
    input_update_repo: Entity<InputState>,
    input_update_token: Entity<InputState>,
    input_accent_hex: Entity<InputState>,
    input_gdrive_client_id: Entity<InputState>,
    input_gdrive_client_secret: Entity<InputState>,
    input_gdrive_folder: Entity<InputState>,
    input_gdrive_max_gb: Entity<InputState>,
    input_gdrive_dl_limit: Entity<InputState>,
    input_auto_cloud_gb: Entity<InputState>,
    input_match_delay: Entity<InputState>,
    input_lobby_grace: Entity<InputState>,
    input_tarkov_log: Entity<InputState>,
    input_r6_dir: Entity<InputState>,
    input_audio_app: Entity<InputState>,
    mic_devices: Vec<AudioDeviceInfo>,
    slider_sys_vol: Entity<SliderState>,
    _sys_vol_sub: Subscription,
    slider_mic_vol: Entity<SliderState>,
    _mic_vol_sub: Subscription,
}

fn preview_ready(first:bool, elapsed_ms:u128, waveform:bool)->bool {
    first || elapsed_ms >= if waveform { 20000 } else { 8000 }
}

fn bulk_move(root:&std::path::Path, trash:&std::path::Path, path:&std::path::Path, size:u64)->std::io::Result<()> {
 use std::{fs,io,os::windows::fs::MetadataExt};
 let invalid=||io::Error::other("unsafe or changed recording");
 let root=root.canonicalize()?;
 if path.parent().ok_or_else(invalid)?.canonicalize()?!=root ||
 trash.canonicalize()?.parent()!=Some(root.as_path()) ||
 trash.symlink_metadata()?.file_attributes() & 0x400 !=0 ||
 !matches!(path.extension().and_then(|x|x.to_str()).unwrap_or("").to_ascii_lowercase().as_str(),"mp4"|"mkv") ||
 path.symlink_metadata()?.len()!=size {return Err(invalid())}
 let mut pairs=Vec::new();
 for suffix in ["",".marks.edited",".marks.json",".wave.json",".wave2.json",".wave3.bin"] {
  let mut name=path.file_name().ok_or_else(invalid)?.to_owned(); name.push(suffix);
  let from=path.with_file_name(&name);let to=trash.join(name);
  if suffix!="" && !from.try_exists()? {continue}
  let m=from.symlink_metadata()?;
  if !m.is_file() || m.file_attributes() & 0x400 !=0 || to.try_exists()? {return Err(invalid())}
  pairs.push((from,to));
 }
 for (i,(a,b)) in pairs.iter().enumerate(){
  if let Err(e)=fs::rename(a,b){
   for (src,dst) in pairs[..i].iter().rev(){if !src.try_exists().unwrap_or(true){fs::rename(dst,src)?;}}
   return Err(e)
  }
 }
 Ok(())
}
// end bulk_move

impl ClipLiteApp {
 fn toggle_bulk(&mut self,path:&str,cx:&mut Context<Self>){
  self.bulk_confirm.clear();
  if !self.bulk_selected.remove(path){self.bulk_selected.insert(path.to_owned());}
  cx.notify();
 }
 fn bulk_pick(&self,item:&RecordingItem,idx:usize,cx:&mut Context<Self>)->AnyElement{
  let path=item.path.clone();
  let busy=self.snap.recording && self.snap.active_file.eq_ignore_ascii_case(&path);
  Button::new(("bulk-pick",idx)).small().label(if busy{"录制中"}else if self.bulk_selected.contains(&path){"✓ 已选"}else{"选择"})
   .on_click(cx.listener(move|this,_,_,cx|{cx.stop_propagation();if !busy{this.toggle_bulk(&path,cx);}})).into_any_element()
 }
 fn bulk_bar(&self,entries:&[LibraryEntry<'_>],cx:&mut Context<Self>)->AnyElement{
  let mut bar=div().flex().items_center().gap_2().text_xs().child(Button::new("multi").small().label(if self.bulk_mode{"退出多选"}else{"多选"}).on_click(cx.listener(|this,_,_,cx|{
    this.bulk_mode=!this.bulk_mode;this.bulk_selected.clear();this.bulk_confirm.clear();this.pending_delete_path=None;cx.notify();
  })));
  if self.bulk_mode{
   let all:Vec<_>=entries.iter().filter_map(|e|match e{
    LibraryEntry::Local{rec,..} if !(self.snap.recording && self.snap.active_file.eq_ignore_ascii_case(&rec.path))=>Some(rec.path.clone()),_=>None
   }).collect();
   let selected:Vec<_>=all.iter().filter(|x|self.bulk_selected.contains(*x)).cloned().collect();
   let n=selected.len();
   bar=bar.child(Button::new("bulk-all").small().label("全选当前页").on_click(cx.listener(move|this,_,_,cx|{
    this.bulk_selected=all.iter().cloned().collect();this.bulk_confirm.clear();cx.notify();
   }))).child(Button::new("bulk-clear").small().label("清空选择").on_click(cx.listener(|this,_,_,cx|{
    this.bulk_selected.clear();this.bulk_confirm.clear();cx.notify();
   })));
   if n>0{
    let confirmed=self.bulk_confirm==selected;
    bar=bar.child(Button::new("bulk-remove").small().danger().label(if confirmed{format!("确认移走 {n} 项")}else{format!("批量删除 ({n})")}).on_click(cx.listener(move|this,_,_,cx|{
     if confirmed && this.bulk_confirm==selected {this.bulk_apply(&selected);}else{this.bulk_confirm=selected.clone();}
     cx.notify();
    })));
   }
   bar=bar.child("仅当前筛选的本地录像 · 移入 Vigil_Trash 暂存目录");
  }
  if !self.bulk_mode{
   if self.studio.mode>0{
    bar=bar.child("对局结束自动剪辑   /   前 8 秒 · 后 4 秒   /   相邻镜头合并");
    if self.studio.mode==3{bar=bar.child("录制中 Alt+F8 补记击倒");}
   }
  }
  bar.into_any_element()
 }
 fn bulk_apply(&mut self,selected:&[String]){
  self.bulk_confirm.clear();
  let snap=self.engine.snapshot();
  let root=std::path::PathBuf::from(&snap.config.output_dir);
  let trash=root.join(format!("Vigil_Trash_{}",chrono::Utc::now().timestamp_millis()));
  if std::fs::create_dir(&trash).is_err(){self.notice="无法创建暂存目录".to_string().into();return;}
  if self.inspected_clip_path.as_ref().is_some_and(|s|selected.contains(s)){self.inspected_clip_path=None;}
  self.preview_gen=self.preview_gen.wrapping_add(1);self.preview_playing=false;self.preview_player=None;
  self.selected_clip=None;self.waveform_cancel.store(true,std::sync::atomic::Ordering::Release);
  self.preview_image=None;self.clip_marks.clear();self.clip_waveform=Arc::new(Vec::new());
  self.waveform_loading=false;self.stitch_segments.clear();self.last_share_url=None;
  let mut moved=0;
  for path in selected{
   if snap.recording && snap.active_file.eq_ignore_ascii_case(path){continue}
   if let Some(rec)=self.recordings.iter().find(|r|r.path==*path){
    if bulk_move(&root,&trash,std::path::Path::new(path),rec.size_bytes).is_ok(){moved+=1;}
   }
  }
  self.bulk_selected.clear();self.bulk_mode=false;
  self.engine.refresh_recordings();self.recordings=self.engine.recordings();self.snap=self.engine.snapshot();
  self.notice=format!("已移走 {moved} 项，跳过 {} 项 · {}",selected.len()-moved,trash.display()).into();
 }
}


impl ClipLiteApp {
    pub fn new(engine: RemoteEngine, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let snap = engine.snapshot();
        let draft = snap.config.clone();
        let recordings = engine.recordings();
        let processes = engine.processes();
        let supported_games = engine.supported_games();

        let mut history = VecDeque::with_capacity(32);
        for i in 0..24 {
            history.push_back(FpsPoint {
                label: format!("{}s", i).into(),
                fps: 0.0,
            });
        }

        let input_search =
            cx.new(|cx| InputState::new(window, cx).placeholder("搜索录像、游戏或进程..."));
        let input_clips_search = cx.new(|cx| {
            InputState::new(window, cx).placeholder("按游戏、日期 (如 12-13)、文件名、HEVC 搜索...")
        });
        let input_new_game = cx.new(|cx| InputState::new(window, cx).placeholder("例如 cs2.exe"));
        let input_output_dir = cx.new(|cx| {
            let mut s = InputState::new(window, cx).placeholder("录像保存路径");
            s.set_value(draft.output_dir.clone(), window, cx);
            s
        });
        let input_max_gb = cx.new(|cx| {
            let mut s = InputState::new(window, cx).placeholder("80");
            s.set_value(format!("{:.0}", draft.max_storage_gb), window, cx);
            s
        });
        let input_bitrate = cx.new(|cx| {
            let mut s = InputState::new(window, cx).placeholder("20000");
            s.set_value(draft.bitrate_kbps.to_string(), window, cx);
            s
        });
        let input_grace_sec = cx.new(|cx| {
            let mut s = InputState::new(window, cx).placeholder("15");
            s.set_value(draft.stop_grace_sec.to_string(), window, cx);
            s
        });
        let input_trim_start = cx.new(|cx| {
            let mut s = InputState::new(window, cx).placeholder("0");
            s.set_value("0", window, cx);
            s
        });
        let input_trim_end = cx.new(|cx| {
            let mut s = InputState::new(window, cx).placeholder("15");
            s.set_value("15", window, cx);
            s
        });
        let input_share_url = cx.new(|cx| {
            let mut s = InputState::new(window, cx).placeholder("https://clip.example.com 或 http://127.0.0.1:8787");
            s.set_value(draft.share_server_url.clone(), window, cx);
            s
        });
        let input_share_token = cx.new(|cx| {
            let mut s = InputState::new(window, cx).placeholder("上传鉴权 Token（可选）");
            s.set_value(draft.share_server_token.clone(), window, cx);
            s
        });
        let input_update_repo = cx.new(|cx| {
            let mut s = InputState::new(window, cx).placeholder("ALiingg/Vigil");
            s.set_value(draft.update_repo.clone(), window, cx);
            s
        });
        let input_update_token = cx.new(|cx| {
            let mut s = InputState::new(window, cx).placeholder("公开仓库留空；私有仓库填只读 GitHub PAT");
            s.set_value(draft.update_github_token.clone(), window, cx);
            s
        });
        let input_accent_hex = cx.new(|cx| {
            let mut s = InputState::new(window, cx).placeholder("#7C5CFF（留空跟随主题）");
            s.set_value(draft.accent_hex.clone(), window, cx);
            s
        });
        let input_gdrive_client_id = cx.new(|cx| {
            let mut s = InputState::new(window, cx)
                .placeholder("xxx.apps.googleusercontent.com");
            s.set_value(draft.gdrive_client_id.clone(), window, cx);
            s
        });
        let input_gdrive_client_secret = cx.new(|cx| {
            let mut s = InputState::new(window, cx).placeholder("GOCSPX-...");
            s.set_value(draft.gdrive_client_secret.clone(), window, cx);
            s
        });
        let input_gdrive_folder = cx.new(|cx| {
            let mut s = InputState::new(window, cx).placeholder("Vigil Clips");
            s.set_value(draft.gdrive_folder_name.clone(), window, cx);
            s
        });
        let input_gdrive_max_gb = cx.new(|cx| {
            let mut s = InputState::new(window, cx).placeholder("0 (不限)");
            s.set_value(format!("{:.0}", draft.gdrive_max_storage_gb), window, cx);
            s
        });
        let input_gdrive_dl_limit = cx.new(|cx| {
            let mut s = InputState::new(window, cx).placeholder("0 (不限速)");
            s.set_value(
                if draft.gdrive_download_limit_mbps > 0.0 {
                    format!("{:.1}", draft.gdrive_download_limit_mbps)
                } else {
                    "0".to_string()
                },
                window,
                cx,
            );
            s
        });
        let input_auto_cloud_gb = cx.new(|cx| {
            let mut s = InputState::new(window, cx).placeholder("10");
            s.set_value(format!("{:.0}", draft.auto_cloud_threshold_gb), window, cx);
            s
        });
        let gdrive_connected = gdrive::is_connected();
        let autostart_enabled = autostart::is_enabled();

        let slider_preview_vol = cx.new(|_| {
            SliderState::new()
                .min(0.0)
                .max(150.0)
                .step(5.0)
                .default_value(100.0)
        });
        let _preview_vol_sub =
            cx.subscribe(&slider_preview_vol, |this, _, event: &SliderEvent, cx| {
                let v = match event {
                    SliderEvent::Change(val) | SliderEvent::Release(val) => val.end(),
                };
                this.preview_volume = (v / 100.0).clamp(0.0, 1.5);
                if this.preview_volume > 0.01 {
                    this.preview_muted = false;
                }
                let eff = if this.preview_muted {
                    0.0
                } else {
                    this.preview_volume
                };
                if let Some(ref player) = this.preview_player {
                    player.set_volume(eff);
                }
                cx.notify();
            });
        let input_match_delay = cx.new(|cx| {
            let mut s = InputState::new(window, cx).placeholder("3");
            s.set_value(draft.match_start_delay_sec.to_string(), window, cx);
            s
        });
        let input_lobby_grace = cx.new(|cx| {
            let mut s = InputState::new(window, cx).placeholder("60");
            s.set_value(draft.lobby_grace_sec.to_string(), window, cx);
            s
        });
        let input_tarkov_log = cx.new(|cx| {
            let mut s = InputState::new(window, cx).placeholder("自动匹配塔科夫 Logs 目录");
            s.set_value(draft.tarkov_log_dir.clone(), window, cx);
            s
        });
        let input_r6_dir = cx.new(|cx| {
            let mut s = InputState::new(window, cx)
                .placeholder("留空自动探测（可填彩六游戏根目录或 MatchReplay 目录）");
            s.set_value(draft.r6_dir.clone(), window, cx);
            s
        });
        let input_audio_app =
            cx.new(|cx| InputState::new(window, cx).placeholder("例如 Discord.exe 或 KOOK.exe"));
        let mic_devices = audio::list_mic_devices();

        let slider_sys_vol = cx.new(|_| {
            SliderState::new()
                .min(0.0)
                .max(200.0)
                .step(5.0)
                .default_value((draft.sys_audio_volume * 100.0).clamp(0.0, 200.0))
        });
        let _sys_vol_sub = cx.subscribe(&slider_sys_vol, |this, _, event: &SliderEvent, cx| {
            let v = match event {
                SliderEvent::Change(val) | SliderEvent::Release(val) => val.end(),
            };
            this.draft.sys_audio_volume = (v / 100.0).clamp(0.0, 2.0);
            cx.notify();
        });

        let slider_mic_vol = cx.new(|_| {
            SliderState::new()
                .min(0.0)
                .max(200.0)
                .step(5.0)
                .default_value((draft.mic_audio_volume * 100.0).clamp(0.0, 200.0))
        });
        let _mic_vol_sub = cx.subscribe(&slider_mic_vol, |this, _, event: &SliderEvent, cx| {
            let v = match event {
                SliderEvent::Change(val) | SliderEvent::Release(val) => val.end(),
            };
            this.draft.mic_audio_volume = (v / 100.0).clamp(0.0, 2.0);
            cx.notify();
        });
        let app_focus = cx.focus_handle();
        let slider_timeline = cx.new(|_| {
            SliderState::new()
                .min(0.0)
                .max(15.0)
                .step(0.1)
                .default_value(0.0)
        });
        let _slider_sub = cx.subscribe(&slider_timeline, |this, _slider, event: &SliderEvent, cx| {
            let dur = this.selected_duration.max(0.1);
            match event {
                SliderEvent::Change(val) => {
                    let target = (val.end() as f64).clamp(0.0, (dur - 0.05).max(0.0));
                    let was_dragging = this.preview_dragging;
                    this.preview_dragging = true;
                    this.play_until_sec = None;
                    if this.preview_playing {
                        this.preview_playing = false;
                        if let Some(ref player) = this.preview_player {
                            player.set_playing(false);
                        }
                    }
                    // Coalesce sub-80ms mouse drag jitter so high-polling mice don't flood seeks/repaints
                    if was_dragging && (target - this.playhead_sec).abs() < 0.08 {
                        return;
                    }
                    this.playhead_sec = target;
                    if let Some(ref player) = this.preview_player {
                        player.seek(target, true);
                    }
                    cx.notify();
                }
                SliderEvent::Release(val) => {
                    let target = (val.end() as f64).clamp(0.0, (dur - 0.05).max(0.0));
                    this.preview_dragging = false;
                    this.playhead_sec = target;
                    if let Some(ref player) = this.preview_player {
                        player.seek(target, false);
                    }
                    cx.notify();
                }
            }
        });

        let slider_trim_range = cx.new(|_| {
            SliderState::new()
                .min(0.0)
                .max(15.0)
                .step(0.1)
                .default_value(SliderValue::Range(0.0, 15.0))
        });
        let _trim_slider_sub = cx.subscribe_in(
            &slider_trim_range,
            window,
            |this, _slider, event: &SliderEvent, window, cx| {
                let dur = this.selected_duration.max(0.5);
                let (val, is_release) = match event {
                    SliderEvent::Change(v) => (*v, false),
                    SliderEvent::Release(v) => (*v, true),
                };
                let s_val = (val.start() as f64).clamp(0.0, (dur - 0.5).max(0.0));
                let e_val = (val.end() as f64).clamp((s_val + 0.5).min(dur), dur);
                let (prev_s, prev_e) = this.trim_last_range;
                let ds = (s_val - prev_s).abs();
                let de = (e_val - prev_e).abs();
                if ds > 1e-4 && ds > de {
                    this.trim_drag_is_start = true;
                } else if de > 1e-4 && de >= ds {
                    this.trim_drag_is_start = false;
                }
                this.trim_last_range = (s_val, e_val);

                this.input_trim_start.update(cx, |s, cx| {
                    s.set_value(format!("{:.1}", s_val), window, cx);
                });
                this.input_trim_end.update(cx, |s, cx| {
                    s.set_value(format!("{:.1}", e_val), window, cx);
                });

                // Live-scrub both the top timeline bar and video preview to the active handle
                let focus_sec = if this.trim_drag_is_start { s_val } else { e_val };
                this.preview_dragging = !is_release;
                this.play_until_sec = None;
                if this.preview_playing {
                    this.preview_playing = false;
                    if let Some(ref player) = this.preview_player {
                        player.set_playing(false);
                    }
                }
                this.playhead_sec = focus_sec;
                this.slider_timeline.update(cx, |s, cx| {
                    s.set_value(SliderValue::Single(focus_sec as f32), window, cx);
                });
                if let Some(ref player) = this.preview_player {
                    player.seek(focus_sec, !is_release);
                }
                cx.notify();
            },
        );

        let mut app = Self {
            engine,
            tab: NavTab::Clips,
            settings_section: SettingsSection::Video,
            show_inspector: true,
            clips_view_grid: true,
            clips_scope: ClipsScope::Originals,
            clips_game_filter: None,
            clips_date_filter: DateFilter::All,
            clips_only_highlights: false,
            clips_only_uploaded: false,
            clips_sort: ClipSort::Newest,
            input_clips_search,
            inspected_clip_path: None,
            gdrive_connected,
            gdrive_authing: false,
            show_gdrive_advanced: !gdrive::has_builtin_credentials(),
            autostart_enabled,
            cloud_videos: Vec::new(),
            cloud_loading: false,
            cloud_downloading_id: None,
            inspected_cloud_id: None,
            pending_cloud_delete_id: None,
            share_quota_bytes: None,
            share_testing: false,
            thumb_cache: HashMap::new(),
            thumb_attempted_meta: HashMap::new(),
            thumb_in_flight: std::collections::HashSet::new(),
            marks_badge_cache: HashMap::new(),
            tab_anim_gen: 0,
            settings_anim_gen: 0,
            inspector_anim_gen: 0,
            snap,
            rec_transition: None,
            rec_transition_hwnd: None,
            draft,
            recordings,
            processes,
            supported_games,
            fps_history: history,
            fps_chart_window: 24,
            fps_chart_pan_back: 0,
            last_frames: 0,
            last_poll_at: Instant::now(),
            live_fps: 0.0,
            sample_tick: 0,
            notice: "就绪".into(),
            toast_msg: None,
            toast_gen: 0,
            settings_save_badge: None,
            settings_save_gen: 0,
            studio:crate::studio::Options::read(),studio_busy:false,
            custom_wallpaper: None,
            wallpaper_busy: false,
            mark_selected:None,mark_hovered:None,mark_confirm:None,hover_serial:0,
            hover_on_popup: false,
            bulk_mode:false, bulk_confirm:Vec::new(), bulk_selected:Default::default(),
            pending_delete_path: None,
            input_search,
            input_new_game,
            input_output_dir,
            input_max_gb,
            input_bitrate,
            input_grace_sec,
            app_focus,
            selected_clip: None,
            selected_duration: 0.0,
            playhead_sec: 0.0,
            preview_playing: false,
            preview_fullscreen: false,
            preview_dragging: false,
            theater_trim_open: false,
            theater_audio_open: false,
            theater_right_tab: TheaterRightTab::Playlist,
            theater_confirm_delete: false,
            preview_volume: 1.0,
            preview_muted: false,
            slider_preview_vol,
            _preview_vol_sub,
            trim_export_mode: TrimExportMode::Lossless,
            timeline_view_start: 0.0,
            timeline_view_end: 15.0,
            stitch_segments: Vec::new(),
            play_until_sec: None,
            preview_gen: 0,
            preview_player: None,
            preview_image: None,
            clip_marks: Vec::new(),
            marks_loading: false,
            clip_waveform: Arc::new(Vec::new()),
            waveform_loading: false,
            waveform_cancel: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            slider_timeline,
            _slider_sub,
            slider_trim_range,
            _trim_slider_sub,
            trim_last_range: (0.0, 15.0),
            trim_drag_is_start: false,
            last_trimmed_path: None,
            last_share_url: None,
            trimming: false,
            uploading: false,
            uploading_path: None,
            upload_sent_bytes: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            upload_total_bytes: 0,
            upload_started_at: None,
            pending_batch_offload: false,
            batch_offloading: false,
            batch_offload_cancel: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            batch_offload_done: 0,
            batch_offload_total: 0,
            batch_offload_freed_bytes: 0,
            batch_offload_current_name: String::new(),
            update_checking: false,
            update_available: None,
            update_banner_dismissed: false,
            border_banner_dismissed: false,
            update_show_notes: false,
            update_status_text: format!("当前版本 v{}", updater::CURRENT_VERSION),
            update_last_checked_at: 0,
            update_error: None,
            update_downloading: false,
            update_dl_bytes: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            update_dl_total: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            update_dl_cancel: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            update_dl_started_at: None,
            input_trim_start,
            input_trim_end,
            input_share_url,
            input_share_token,
            input_update_repo,
            input_update_token,
            input_accent_hex,
            input_gdrive_client_id,
            input_gdrive_client_secret,
            input_gdrive_folder,
            input_gdrive_max_gb,
            input_gdrive_dl_limit,
            input_auto_cloud_gb,
            input_match_delay,
            input_lobby_grace,
            input_tarkov_log,
            input_r6_dir,
            input_audio_app,
            mic_devices,
            slider_sys_vol,
            _sys_vol_sub,
            slider_mic_vol,
            _mic_vol_sub,
        };

        let (cached_ts, cached_rel) = updater::load_cached_state(&app.draft.update_repo);
        app.update_last_checked_at = cached_ts;
        if let Some(rel) = cached_rel {
            let ignored = rel.version == app.draft.ignored_update_version;
            app.update_status_text = format!("发现新版本 v{}", rel.version);
            app.update_banner_dismissed = ignored;
            app.update_available = Some(rel);
        }

        let open_update_from_tray =
            std::env::var("VIGIL_CHECK_UPDATE").ok().as_deref() == Some("1");
        if open_update_from_tray {
            app.tab = NavTab::Settings;
            app.settings_section = SettingsSection::About;
            app.update_banner_dismissed = false;
            app.check_for_updates(true, window, cx);
        } else {
            // Always run a fresh silent ETag update check on every app launch.
            app.check_for_updates(false, window, cx);
        }

        if app.studio.scene == crate::wallpaper::CUSTOM {
            app.load_wallpaper(false, window, cx);
        }
        app.start_poller(window, cx);
        app.ensure_thumbnails_loaded(window, cx);
        if app.cloud_backend_ready() {
            app.refresh_cloud_videos(window, cx);
        }
        app
    }

    fn check_for_updates(&mut self, manual: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.update_checking {
            return;
        }
        self.update_checking = true;
        self.update_error = None;
        if manual {
            self.update_status_text = "正在检查 GitHub 最新版本...".to_string();
            self.notice = "正在检查更新...".into();
        }
        cx.notify();

        let repo = self.input_update_repo.read(cx).value().trim().to_string();
        let repo = if repo.is_empty() {
            self.draft.update_repo.clone()
        } else {
            repo
        };
        let token = self.input_update_token.read(cx).value().trim().to_string();

        cx.spawn_in(window, async move |this, cx| {
            // Bypass the 30-min local cooldown on launch & manual checks; ETag 304 uses 0 GitHub quota.
            let res = cx
                .background_executor()
                .spawn(async move { updater::check_for_updates(true, &repo, &token) })
                .await;
            let _ = this.update_in(cx, |this, _win, cx| {
                this.update_checking = false;
                match res {
                    Ok(updater::UpdateCheckResult::Available {
                        checked_at,
                        release,
                    }) => {
                        let ver = release.version.clone();
                        let ignored = !manual && ver == this.draft.ignored_update_version;
                        this.update_last_checked_at = checked_at;
                        this.update_available = Some(release);
                        this.update_banner_dismissed = ignored;
                        this.update_error = None;
                        this.update_status_text = format!("发现新版本 v{ver}");
                        if manual {
                            this.notice = format!("发现新版本 v{ver}").into();
                        }
                    }
                    Ok(updater::UpdateCheckResult::UpToDate { checked_at, .. }) => {
                        this.update_last_checked_at = checked_at;
                        this.update_available = None;
                        this.update_banner_dismissed = false;
                        this.update_error = None;
                        this.update_status_text =
                            format!("已是最新版本 v{}", updater::CURRENT_VERSION);
                        if manual {
                            this.notice =
                                format!("当前已是最新版本 v{}", updater::CURRENT_VERSION).into();
                        }
                    }
                    Err(e) => {
                        this.update_error = Some(e.clone());
                        this.update_status_text = "检查失败".to_string();
                        if manual {
                            this.notice = format!("检查更新失败：{e}").into();
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn start_update_download(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.update_downloading {
            return;
        }
        let Some(release) = self.update_available.clone() else {
            return;
        };
        if self.snap.recording {
            self.notice = "正在录制中，请先停止录制后再执行更新".into();
            cx.notify();
            return;
        }
        if release.download_url.is_none() {
            if let Err(e) = updater::open_url_in_browser(&release.html_url) {
                self.notice = e.into();
            } else {
                self.notice = "已在浏览器打开 Release 发布页".into();
            }
            cx.notify();
            return;
        }

        self.update_downloading = true;
        self.update_error = None;
        self.update_dl_bytes
            .store(0, std::sync::atomic::Ordering::Relaxed);
        self.update_dl_total
            .store(release.asset_size, std::sync::atomic::Ordering::Relaxed);
        self.update_dl_cancel
            .store(false, std::sync::atomic::Ordering::Release);
        self.update_dl_started_at = Some(Instant::now());
        self.notice = format!("正在下载 v{} 安装包...", release.version).into();
        cx.notify();

        let dl_bytes = self.update_dl_bytes.clone();
        let dl_total = self.update_dl_total.clone();
        let dl_cancel = self.update_dl_cancel.clone();

        cx.spawn_in(window, async move |this, cx| loop {
            cx.background_executor()
                .timer(Duration::from_millis(150))
                .await;
            let keep_going = this
                .update_in(cx, |this, _win, cx| {
                    if !this.update_downloading {
                        return false;
                    }
                    cx.notify();
                    true
                })
                .unwrap_or(false);
            if !keep_going {
                break;
            }
        })
        .detach();

        let token = self.input_update_token.read(cx).value().trim().to_string();
        cx.spawn_in(window, async move |this, cx| {
            let ver = release.version.clone();
            let res = cx
                .background_executor()
                .spawn(async move {
                    updater::download_installer(&release, &token, &dl_bytes, &dl_total, &dl_cancel)
                })
                .await;
            let _ = this.update_in(cx, |this, _win, cx| {
                this.update_downloading = false;
                this.update_dl_started_at = None;
                match res {
                    Ok(path) => {
                        if this.snap.recording {
                            this.notice =
                                "安装包已下载完成，当前正在录制，停止录制后再点击「立即更新」即可安装"
                                    .into();
                        } else {
                            match updater::launch_installer(&path) {
                                Ok(()) => {
                                    this.update_error = None;
                                    this.notice = format!(
                                        "正在启动 v{ver} 更新程序，Vigil 将自动重启完成升级..."
                                    )
                                    .into();
                                }
                                Err(e) => {
                                    this.update_error = Some(e.clone());
                                    this.notice = e.into();
                                }
                            }
                        }
                    }
                    Err(e) => {
                        if e == "已取消下载" {
                            this.notice = "已取消更新下载".into();
                        } else {
                            this.update_error = Some(e.clone());
                            this.notice = format!("更新下载失败：{e}").into();
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn ignore_available_update(&mut self, cx: &mut Context<Self>) {
        let Some(rel) = self.update_available.clone() else {
            return;
        };
        let ver = rel.version;
        self.draft.ignored_update_version = ver.clone();
        self.update_banner_dismissed = true;
        let mut persisted = self.snap.config.clone();
        persisted.ignored_update_version = ver.clone();
        if self.engine.update_config(persisted).is_ok() {
            self.snap.config.ignored_update_version = ver.clone();
        }
        self.notice = format!("已忽略 v{ver} 的更新提示").into();
        cx.notify();
    }

    fn clear_ignored_update(&mut self, cx: &mut Context<Self>) {
        self.draft.ignored_update_version.clear();
        let mut persisted = self.snap.config.clone();
        persisted.ignored_update_version.clear();
        if self.engine.update_config(persisted).is_ok() {
            self.snap.config.ignored_update_version.clear();
        }
        if self.update_available.is_some() {
            self.update_banner_dismissed = false;
        }
        self.notice = "已恢复版本更新提示".into();
        cx.notify();
    }

    fn render_update_banner(&self, p: &Palette, cx: &mut Context<Self>) -> Option<Div> {
        let rel = self.update_available.as_ref()?;
        if self.update_banner_dismissed {
            return None;
        }
        let ver = rel.version.clone();
        let html_url = rel.html_url.clone();
        let notes = updater::summarize_release_notes(&rel.body, 5);
        let first_note = notes.first().cloned().unwrap_or_else(|| {
            if !rel.name.trim().is_empty() {
                rel.name.clone()
            } else {
                "包含最新功能优化与问题修复".to_string()
            }
        });

        let dl_done = self
            .update_dl_bytes
            .load(std::sync::atomic::Ordering::Relaxed);
        let dl_total = self
            .update_dl_total
            .load(std::sync::atomic::Ordering::Relaxed)
            .max(rel.asset_size);
        let dl_pct: f32 = if dl_total > 0 {
            ((dl_done as f64 / dl_total as f64) * 100.0).clamp(0.0, 100.0) as f32
        } else {
            0.0
        };
        let speed_str = self
            .update_dl_started_at
            .map(|t| {
                let secs = t.elapsed().as_secs_f64().max(0.2);
                format!("{}/s", storage::format_bytes((dl_done as f64 / secs) as u64))
            })
            .unwrap_or_default();

        let banner = div()
            .w_full()
            .px_4()
            .py_2()
            .bg(p.accent_soft)
            .border_b_1()
            .border_color(p.accent)
            .flex()
            .flex_col()
            .gap_1p5()
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .min_w_0()
                            .child(
                                div()
                                    .px_2()
                                    .py(px(2.))
                                    .rounded_full()
                                    .bg(p.accent)
                                    .text_size(px(10.))
                                    .font_semibold()
                                    .text_color(rgb(0xffffff))
                                    .child(format!("NEW v{ver}")),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .font_semibold()
                                    .text_color(p.text_primary)
                                    .child(format!(
                                        "发现新版本 v{ver}（当前 v{}）",
                                        updater::CURRENT_VERSION
                                    )),
                            )
                            .when(!self.update_downloading, |el| {
                                el.child(
                                    div()
                                        .text_xs()
                                        .text_color(p.text_secondary)
                                        .truncate()
                                        .child(format!("· {first_note}")),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .flex_shrink_0()
                            .when(!self.update_downloading, |el| {
                                el.when(!notes.is_empty(), |el| {
                                    el.child(
                                        Button::new("upd-banner-notes")
                                            .ghost()
                                            .xsmall()
                                            .label(if self.update_show_notes {
                                                "收起日志"
                                            } else {
                                                "更新日志"
                                            })
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.update_show_notes = !this.update_show_notes;
                                                cx.notify();
                                            })),
                                    )
                                })
                                .child(
                                    Button::new("upd-banner-web")
                                        .ghost()
                                        .xsmall()
                                        .icon(IconName::ExternalLink)
                                        .label("发布页")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if let Err(e) = updater::open_url_in_browser(&html_url)
                                            {
                                                this.notice = e.into();
                                                cx.notify();
                                            }
                                        })),
                                )
                                .child(
                                    Button::new("upd-banner-install")
                                        .primary()
                                        .xsmall()
                                        .label("立即更新")
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.start_update_download(window, cx);
                                        })),
                                )
                                .child(
                                    Button::new("upd-banner-ignore")
                                        .ghost()
                                        .xsmall()
                                        .label("忽略此版本")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.ignore_available_update(cx);
                                        })),
                                )
                                .child(
                                    Button::new("upd-banner-later")
                                        .ghost()
                                        .xsmall()
                                        .label("稍后")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.update_banner_dismissed = true;
                                            cx.notify();
                                        })),
                                )
                            })
                            .when(self.update_downloading, |el| {
                                el.child(
                                    div()
                                        .text_xs()
                                        .text_color(p.text_secondary)
                                        .child(format!(
                                            "{} / {} ({:.0}%) · {}",
                                            storage::format_bytes(dl_done),
                                            storage::format_bytes(dl_total),
                                            dl_pct,
                                            speed_str
                                        )),
                                )
                                .child(
                                    Button::new("upd-banner-cancel")
                                        .ghost()
                                        .xsmall()
                                        .label("取消")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.update_dl_cancel.store(
                                                true,
                                                std::sync::atomic::Ordering::Release,
                                            );
                                            this.notice = "正在取消下载...".into();
                                            cx.notify();
                                        })),
                                )
                            }),
                    ),
            )
            .when(self.update_downloading, |el| {
                el.child(Progress::new("upd-banner-progress").value(dl_pct))
            })
            .when_some(self.update_error.clone(), |el, err| {
                el.child(
                    div()
                        .text_xs()
                        .text_color(p.danger)
                        .child(format!("更新提示：{err}")),
                )
            })
            .when(self.update_show_notes && !notes.is_empty(), |el| {
                el.child(
                    div()
                        .mt_1()
                        .p_2p5()
                        .rounded(px(6.))
                        .bg(p.card_bg)
                        .border_1()
                        .border_color(p.border_subtle)
                        .flex()
                        .flex_col()
                        .gap_1()
                        .children(notes.into_iter().map(|line| {
                            div()
                                .text_xs()
                                .text_color(p.text_secondary)
                                .child(line)
                        })),
                )
            });

        Some(banner)
    }

    /// Lazily decode 16:9 cover thumbnails (and read cached kill badge counts) in background
    /// so the Clips gallery opens immediately with progressive animated reveals.
    fn ensure_thumbnails_loaded(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let active_path = if self.snap.recording {
            self.snap.active_file.clone()
        } else {
            String::new()
        };

        // Evict deleted recordings, not older entries still present in the gallery.
        let keep: std::collections::HashSet<_> = self.recordings.iter()
            .map(|item| item.path.as_str()).collect();
        self.marks_badge_cache.retain(|path, _| keep.contains(path.as_str()));
        self.thumb_cache.retain(|path, _| keep.contains(path.as_str()));
        self.thumb_attempted_meta.retain(|path, _| keep.contains(path.as_str()));
        let mut todo = Vec::new();
        for item in self.recordings.iter() {
            if !active_path.is_empty() && item.path.eq_ignore_ascii_case(&active_path) {
                continue;
            }
            if !self.marks_badge_cache.contains_key(&item.path) {
                let sidecar = r6_rec::marks_sidecar_path(&item.path);
                if let Ok(text) = std::fs::read_to_string(&sidecar) {
                    if let Ok(marks) = serde_json::from_str::<Vec<HighlightMark>>(&text) {
                        let kills = marks
                            .iter()
                            .filter(|m| m.kind == "kill" || m.kind == "manual" || crate::studio::is_down(&m.kind))
                            .count();
                        self.marks_badge_cache.insert(item.path.clone(), kills);
                    }
                }
            }
            let cur_meta = (item.size_bytes, item.modified_unix);
            let needs_decode = !self.thumb_in_flight.contains(&item.path)
                && (!self.thumb_cache.contains_key(&item.path)
                    || self.thumb_attempted_meta.get(&item.path).copied() != Some(cur_meta));
            if needs_decode {
                self.thumb_cache.insert(item.path.clone(), None);
                self.thumb_attempted_meta.insert(item.path.clone(), cur_meta);
                self.thumb_in_flight.insert(item.path.clone());
                todo.push((item.path.clone(), cur_meta));
            }
        }

        if todo.is_empty() {
            return;
        }

        cx.spawn_in(window, async move |this, cx| {
            let count = todo.len();
            for (i, (path, meta)) in todo.into_iter().enumerate() {
                let p_bg = path.clone();
                let decoded = cx
                    .background_executor()
                    .spawn(async move {
                        clipper::decode_preview_frame(&p_bg, 2.0, 288)
                            .or_else(|_| clipper::decode_preview_frame(&p_bg, 0.0, 288))
                            .ok()
                    })
                    .await;
                let res = this.update_in(cx, |this, _win, cx| {
                    this.thumb_in_flight.remove(&path);
                    if this.thumb_attempted_meta.get(&path) == Some(&meta) {
                        this.thumb_cache.insert(path, decoded.and_then(|frame| frame.into_render_image()));
                    }
                    if i == 0 || i + 1 == count || i % 4 == 3 { cx.notify(); }
                });
                if res.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    fn start_poller(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let eng = self.engine.clone();
        cx.spawn_in(window, async move |this, cx| loop {
            cx.background_executor()
                .timer(Duration::from_millis(1000))
                .await;

            // Perform ALL blocking TCP IPC on background_executor so a busy tray daemon can
            // never freeze the GPUI main window ("Not Responding").
            let poll_meta = this
                .update_in(cx, |this, _win, _cx| {
                    let next_tick = this.sample_tick.wrapping_add(1);
                    (
                        this.snap.recording,
                        this.snap.storage.file_count,
                        this.snap.storage.total_bytes,
                        this.snap.match_state.clone(),
                        this.snap.active_capture_mode.clone(),
                        this.snap.capture_warning.clone(),
                        this.snap.border_warning.clone(),
                        this.snap.last_error.clone(),
                        this.tab == NavTab::Games && next_tick % 3 == 0,
                    )
                })
                .ok();
            let Some((
                prev_rec,
                prev_files,
                prev_bytes,
                prev_match,
                prev_cap_mode,
                prev_cap_warn,
                prev_border_warn,
                prev_err,
                want_procs,
            )) = poll_meta
            else {
                break;
            };

            let eng_bg = eng.clone();
            let fetched = cx
                .background_executor()
                .spawn(async move {
                    let snap = eng_bg.try_snapshot()?;
                    let state_changed = snap.recording != prev_rec
                        || snap.storage.file_count != prev_files
                        || snap.storage.total_bytes != prev_bytes
                        || snap.match_state != prev_match
                        || snap.active_capture_mode != prev_cap_mode
                        || snap.capture_warning != prev_cap_warn
                        || snap.border_warning != prev_border_warn
                        || snap.last_error != prev_err;
                    let recs = if state_changed {
                        Some(eng_bg.recordings())
                    } else {
                        None
                    };
                    let procs = if want_procs {
                        Some(eng_bg.processes())
                    } else {
                        None
                    };
                    Some((snap, state_changed, recs, procs))
                })
                .await;

            let Some((snap, state_changed, recs, procs)) = fetched else {
                continue;
            };

            let res = this.update_in(cx, |this, window, cx| {
                let refresh_covers = recs.is_some();
                if this.apply_polled_snapshot(snap, state_changed, recs, procs) {
                    if refresh_covers && !this.snap.recording {
                        this.ensure_thumbnails_loaded(window, cx);
                    }
                    cx.notify();
                }
            });
            if res.is_err() {
                break;
            }
        })
        .detach();
    }

    /// Apply a background-fetched snapshot on the UI thread (zero blocking I/O).
    /// Returns `true` only when UI state actually changed (avoids pointless idle repaints).
    fn apply_polled_snapshot(
        &mut self,
        snap: EngineSnapshot,
        state_changed: bool,
        recs: Option<Vec<RecordingItem>>,
        procs: Option<Vec<WindowProcess>>,
    ) -> bool {
        let now = Instant::now();
        let dt_sec = now.duration_since(self.last_poll_at).as_secs_f64().max(0.1);
        self.last_poll_at = now;
        self.sample_tick = self.sample_tick.wrapping_add(1);

        let was_recording = self.snap.recording;
        if snap.recording {
            if !was_recording {
                self.border_banner_dismissed = false;
            }
            let delta = snap.total_frames.saturating_sub(self.last_frames);
            self.last_frames = snap.total_frames;
            // On the very first tick of a new recording, use elapsed_sec if smaller than dt_sec.
            let denom = if !was_recording && snap.elapsed_sec > 0.1 {
                snap.elapsed_sec.min(dt_sec)
            } else {
                dt_sec
            };
            self.live_fps = (delta as f64 / denom).min(snap.fps as f64 * 1.25);
            if self.fps_history.len() >= 600 {
                self.fps_history.pop_front();
            }
            self.fps_history.push_back(FpsPoint {
                label: format!("{}s", self.sample_tick).into(),
                fps: self.live_fps,
            });
            if self.fps_chart_pan_back > 0 {
                let max_pan = self.fps_history.len().saturating_sub(self.fps_chart_window);
                self.fps_chart_pan_back = (self.fps_chart_pan_back + 1).min(max_pan);
            }
        } else if was_recording {
            self.last_frames = 0;
            self.live_fps = 0.0;
            self.fps_history.push_back(FpsPoint {
                label: format!("{}s", self.sample_tick).into(),
                fps: 0.0,
            });
            if self.fps_history.len() > 600 {
                self.fps_history.pop_front();
            }
        }

        if !snap.last_error.is_empty() && snap.last_error != self.snap.last_error {
            self.notice = format!("错误：{}", snap.last_error).into();
        } else if !snap.capture_warning.is_empty() && snap.capture_warning != self.snap.capture_warning {
            self.notice = format!("捕获降级提示：{}", snap.capture_warning).into();
        }

        self.snap = snap;

        let mut list_updated = false;
        if let Some(r) = recs {
            self.recordings = r;
            list_updated = true;
        }
        if let Some(p) = procs {
            self.processes = p;
            list_updated = true;
        }

        self.snap.recording || state_changed || list_updated
    }

    fn search_query(&self, cx: &Context<Self>) -> String {
        self.input_search
            .read(cx)
            .value()
            .trim()
            .to_ascii_lowercase()
    }

    fn toggle_recording(&mut self, cx: &mut Context<Self>) {
        if self.rec_transition.is_some() {
            return;
        }
        let eng = self.engine.clone();
        let started_at = Instant::now();
        let min_vis = Duration::from_millis(450);

        if self.snap.recording {
            self.rec_transition = Some(RecTransition::Stopping);
            self.rec_transition_hwnd = None;
            self.notice = "正在停止并封口 MP4...".into();
            cx.notify();

            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .spawn({
                        let eng = eng.clone();
                        async move {
                            eng.stop_recording();
                        }
                    })
                    .await;
                if let Some(rem) = min_vis.checked_sub(started_at.elapsed()) {
                    cx.background_executor().timer(rem).await;
                }
                let (snap, recs) = cx
                    .background_executor()
                    .spawn(async move {
                        let snap = eng.try_snapshot();
                        let recs = eng.recordings();
                        (snap, recs)
                    })
                    .await;
                let _ = this.update(cx, |this, cx| {
                    this.rec_transition = None;
                    this.rec_transition_hwnd = None;
                    if let Some(snap) = snap {
                        this.snap = snap;
                    }
                    this.recordings = recs;
                    if this.snap.recording {
                        this.show_toast("停止录制超时或仍在封口，请稍候刷新", true, cx);
                    } else {
                        this.last_frames = 0;
                        this.live_fps = 0.0;
                        this.show_toast("录制已停止并完成封口", false, cx);
                    }
                });
            })
            .detach();
        } else {
            self.rec_transition = Some(RecTransition::Starting);
            self.rec_transition_hwnd = None;
            self.notice = "正在初始化录制...".into();
            cx.notify();

            cx.spawn(async move |this, cx| {
                let (res, snap) = cx
                    .background_executor()
                    .spawn(async move {
                        let res = eng.start_manual(Some("Manual".into()), None);
                        let snap = eng.try_snapshot();
                        (res, snap)
                    })
                    .await;
                if res.is_ok() {
                    if let Some(rem) = min_vis.checked_sub(started_at.elapsed()) {
                        cx.background_executor().timer(rem).await;
                    }
                }
                let _ = this.update(cx, |this, cx| {
                    this.rec_transition = None;
                    this.rec_transition_hwnd = None;
                    if let Some(snap) = snap {
                        this.snap = snap;
                    }
                    match res {
                        Ok(()) => {
                            this.show_toast("正在录制主显示器", false, cx);
                        }
                        Err(e) => {
                            this.show_toast(format!("启动失败：{e}"), true, cx);
                        }
                    }
                });
            })
            .detach();
        }
    }

    fn record_window(&mut self, proc: &WindowProcess, cx: &mut Context<Self>) {
        if self.rec_transition.is_some() {
            return;
        }
        if self.snap.recording {
            self.show_toast("请先停止当前录制", true, cx);
            return;
        }
        let eng = self.engine.clone();
        let exe_name = proc.exe_name.clone();
        let hwnd = proc.hwnd;
        let started_at = Instant::now();
        let min_vis = Duration::from_millis(450);

        self.rec_transition = Some(RecTransition::Starting);
        self.rec_transition_hwnd = Some(hwnd);
        self.notice = format!("正在启动录制：{exe_name}...").into();
        cx.notify();

        cx.spawn(async move |this, cx| {
            let (res, snap) = cx
                .background_executor()
                .spawn({
                    let exe_name = exe_name.clone();
                    async move {
                        let res = eng.start_manual(Some(exe_name), Some(hwnd));
                        let snap = eng.try_snapshot();
                        (res, snap)
                    }
                })
                .await;
            if res.is_ok() {
                if let Some(rem) = min_vis.checked_sub(started_at.elapsed()) {
                    cx.background_executor().timer(rem).await;
                }
            }
            let _ = this.update(cx, |this, cx| {
                this.rec_transition = None;
                this.rec_transition_hwnd = None;
                if let Some(snap) = snap {
                    this.snap = snap;
                }
                match res {
                    Ok(()) => {
                        this.tab = NavTab::Overview;
                        this.show_toast(format!("正在录制：{exe_name}"), false, cx);
                    }
                    Err(e) => {
                        this.show_toast(format!("启动失败：{e}"), true, cx);
                    }
                }
            });
        })
        .detach();
    }

    fn show_toast(
        &mut self,
        msg: impl Into<SharedString>,
        is_error: bool,
        cx: &mut Context<Self>,
    ) {
        let msg: SharedString = msg.into();
        self.notice = msg.clone();
        self.toast_gen = self.toast_gen.wrapping_add(1);
        let gen_id = self.toast_gen;
        self.toast_msg = Some((msg, is_error, gen_id));
        cx.notify();

        let hold_ms = if is_error { 5500 } else { 3000 };
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(hold_ms))
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.toast_gen == gen_id {
                    this.toast_msg = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn show_settings_save_badge(
        &mut self,
        msg: impl Into<SharedString>,
        is_error: bool,
        cx: &mut Context<Self>,
    ) {
        let msg: SharedString = msg.into();
        self.settings_save_gen = self.settings_save_gen.wrapping_add(1);
        let gen_id = self.settings_save_gen;
        self.settings_save_badge = Some((msg, is_error, gen_id));
        cx.notify();

        let hold_ms = if is_error { 5500 } else { 3200 };
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(hold_ms))
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.settings_save_gen == gen_id {
                    this.settings_save_badge = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn save_settings(&mut self, cx: &mut Context<Self>) {
        self.save_settings_inner(true, cx);
    }

    fn save_settings_inner(&mut self, show_feedback: bool, cx: &mut Context<Self>) {
        let mut cfg = self.draft.clone();
        let out_dir = self.input_output_dir.read(cx).value().to_string();
        if !out_dir.trim().is_empty() {
            cfg.output_dir = out_dir.trim().to_string();
        }
        if let Ok(gb) = self.input_max_gb.read(cx).value().trim().parse::<f64>() {
            cfg.max_storage_gb = gb;
        }
        if let Ok(kbps) = self.input_bitrate.read(cx).value().trim().parse::<u32>() {
            cfg.bitrate_kbps = kbps;
        }
        if let Ok(grace) = self.input_grace_sec.read(cx).value().trim().parse::<u32>() {
            cfg.stop_grace_sec = grace;
        }
        cfg.share_server_url = self.input_share_url.read(cx).value().trim().to_string();
        cfg.share_server_token = self.input_share_token.read(cx).value().trim().to_string();
        let upd_repo = self.input_update_repo.read(cx).value().trim().to_string();
        cfg.update_repo = if upd_repo.is_empty() {
            updater::DEFAULT_GITHUB_REPO.to_string()
        } else {
            upd_repo
        };
        cfg.update_github_token = self.input_update_token.read(cx).value().trim().to_string();
        let raw_hex = self.input_accent_hex.read(cx).value().trim().to_string();
        if raw_hex.is_empty() || parse_hex_rgb(&raw_hex).is_some() {
            cfg.accent_hex = if raw_hex.is_empty() {
                String::new()
            } else if raw_hex.starts_with('#') {
                raw_hex.to_uppercase()
            } else {
                format!("#{}", raw_hex.to_uppercase())
            };
        }
        cfg.gdrive_client_id = self
            .input_gdrive_client_id
            .read(cx)
            .value()
            .trim()
            .to_string();
        cfg.gdrive_client_secret = self
            .input_gdrive_client_secret
            .read(cx)
            .value()
            .trim()
            .to_string();
        let gfolder = self.input_gdrive_folder.read(cx).value().trim().to_string();
        cfg.gdrive_folder_name = if gfolder.is_empty() {
            "Vigil Clips".to_string()
        } else {
            gfolder
        };
        let ggb_raw = self.input_gdrive_max_gb.read(cx).value().trim().to_string();
        if ggb_raw.is_empty() {
            cfg.gdrive_max_storage_gb = 0.0;
        } else if let Ok(ggb) = ggb_raw.parse::<f64>() {
            cfg.gdrive_max_storage_gb = ggb.max(0.0);
        }
        if let Ok(dl) = self
            .input_gdrive_dl_limit
            .read(cx)
            .value()
            .trim()
            .parse::<f64>()
        {
            cfg.gdrive_download_limit_mbps = dl.max(0.0);
        }
        if let Ok(th) = self
            .input_auto_cloud_gb
            .read(cx)
            .value()
            .trim()
            .parse::<f64>()
        {
            cfg.auto_cloud_threshold_gb = th.max(1.0);
        }
        if let Ok(d) = self.input_match_delay.read(cx).value().trim().parse::<u32>() {
            cfg.match_start_delay_sec = d;
        }
        if let Ok(g) = self.input_lobby_grace.read(cx).value().trim().parse::<u32>() {
            cfg.lobby_grace_sec = g;
        }
        cfg.tarkov_log_dir = self.input_tarkov_log.read(cx).value().trim().to_string();
        cfg.r6_dir = self.input_r6_dir.read(cx).value().trim().to_string();

        match self.engine.update_config(cfg) {
            Ok(()) => {
                self.supported_games = self.engine.rescan_supported_games();
                let detect_msg = self.engine.detect_and_start_if_in_game();
                self.snap = self.engine.snapshot();
                self.draft = self.snap.config.clone();
                self.recordings = self.engine.recordings();
                let msg: SharedString = if let Some(msg) = detect_msg {
                    format!("设置已保存 · {msg}").into()
                } else {
                    "设置已保存".into()
                };
                if show_feedback {
                    self.show_settings_save_badge("已保存", false, cx);
                    self.show_toast(msg, false, cx);
                } else {
                    self.notice = msg;
                    cx.notify();
                }
            }
            Err(e) => {
                let err_msg: SharedString = format!("保存失败：{e}").into();
                self.show_settings_save_badge("保存失败", true, cx);
                self.show_toast(err_msg, true, cx);
            }
        }
    }

    fn select_clip_for_trim(&mut self, item: RecordingItem, window: &mut Window, cx: &mut Context<Self>) {
        self.mark_selected=None;self.mark_hovered=None;self.mark_confirm=None;
        let clip_path = item.path.clone();
        self.preview_gen = self.preview_gen.wrapping_add(1);
        let gen_id = self.preview_gen;

        self.waveform_cancel
            .store(true, std::sync::atomic::Ordering::Release);
        let wf_cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
        self.waveform_cancel = wf_cancel.clone();

        self.preview_player = None;
        self.selected_clip = Some(item);
        self.selected_duration = 0.0;
        self.playhead_sec = 0.0;
        self.preview_playing = false;
        self.preview_dragging = false;
        self.theater_trim_open = false;
        self.theater_audio_open = false;
        self.theater_confirm_delete = false;
        self.play_until_sec = None;
        if let Some(old) = self.preview_image.take() {
            let _ = window.drop_image(old);
        }
        self.clip_marks.clear();
        self.stitch_segments.clear();
        self.timeline_view_start = 0.0;
        self.timeline_view_end = 15.0;
        self.marks_loading = true;
        self.last_trimmed_path = None;
        self.last_share_url = None;
        self.tab = NavTab::Clips;
        self.trim_last_range = (0.0, 15.0);
        self.input_trim_start.update(cx, |s, cx| {
            s.set_value("0.0", window, cx);
        });
        self.input_trim_end.update(cx, |s, cx| {
            s.set_value("15.0", window, cx);
        });
        self.slider_timeline.update(cx, |s, cx| {
            s.set_max(15.0, window, cx);
            s.set_min(0.0, window, cx);
            s.set_value(SliderValue::Single(0.0), window, cx);
        });
        self.slider_trim_range.update(cx, |s, cx| {
            s.set_max(15.0, window, cx);
            s.set_min(0.0, window, cx);
            s.set_value(SliderValue::Range(0.0, 15.0), window, cx);
        });
        window.focus(&self.app_focus, cx);

        let start = std::time::Instant::now();
        let ready = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let ready_frame=ready.clone();
        let ready_wave=ready.clone();
        // Start persistent hardware-accelerated A/V preview decoder (720p HD + synchronized WASAPI audio)
        let eff_vol = if self.preview_muted {
            0.0
        } else {
            self.preview_volume
        };
        self.preview_player = Some(clipper::PreviewPlayer::open(
            clip_path.clone(),
            1280,
            eff_vol,
        ));
        cx.notify();

        // Smooth 60fps UI frame pump with explicit GPU texture eviction & idle backoff
        cx.spawn_in(window, async move |this, cx| {
            let mut last_slider_sec = -1.0f64;
            let mut active = true;
            loop {
                let tick_ms = if active { 16 } else { 33 };
                cx.background_executor()
                    .timer(Duration::from_millis(tick_ms))
                    .await;

                let step = this
                    .update_in(cx, |this, win, cx| {
                        if this.preview_gen != gen_id || this.preview_player.is_none() {
                            return None;
                        }
                        let mut dirty = false;
                        if let Some(ref player) = this.preview_player {
                            if let Some((sec, frame)) = player.take_latest_frame() {
                                if let Some(new_img) = frame.into_render_image() {
                                    ready_frame.store(true,std::sync::atomic::Ordering::Release);
                                    if let Some(old_img) = this.preview_image.replace(new_img) {
                                        let _ = win.drop_image(old_img);
                                    }
                                }
                                if !this.preview_dragging {
                                    this.playhead_sec = sec;
                                    if (sec - last_slider_sec).abs() >= 0.05 {
                                        last_slider_sec = sec;
                                        this.slider_timeline.update(cx, |s, cx| {
                                            s.set_value(SliderValue::Single(sec as f32), win, cx);
                                        });
                                    }
                                }
                                if let Some(limit) = this.play_until_sec {
                                    if this.preview_playing && sec >= limit - 0.04 {
                                        this.preview_playing = false;
                                        this.play_until_sec = None;
                                        player.set_playing(false);
                                    }
                                }
                                dirty = true;
                            }
                            if this.preview_playing && player.is_eof() {
                                this.preview_playing = false;
                                this.play_until_sec = None;
                                dirty = true;
                            }
                        }
                        if dirty {
                            cx.notify();
                        }
                        Some(this.preview_playing || this.preview_dragging || dirty)
                    })
                    .ok()
                    .flatten();

                match step {
                    Some(is_active) => active = is_active,
                    None => break,
                }
            }
        })
        .detach();

        // Stage 1: Probe duration immediately & update sliders; Stage 2: Extract R6 `.rec` kill highlights
        self.clip_waveform = Arc::new(Vec::new());
        self.waveform_loading = true;
        let path_wave = clip_path.clone();
        let (tx_wf, rx_wf) = std::sync::mpsc::channel::<Vec<f32>>();
        let cancel_bg = wf_cancel.clone();
        let _ = std::thread::Builder::new()
            .name("vigil-waveform".into())
            .spawn(move || {
                while !preview_ready(ready_wave.load(std::sync::atomic::Ordering::Acquire),start.elapsed().as_millis(),true) {
                    if cancel_bg.load(std::sync::atomic::Ordering::Relaxed){return;}
                    std::thread::sleep(Duration::from_millis(50));
                }
                if cancel_bg.load(std::sync::atomic::Ordering::Relaxed){return;}
                let wave = clipper::extract_audio_waveform_cancellable(&path_wave, &cancel_bg);
                let _ = tx_wf.send(wave);
            });
        cx.spawn_in(window, async move |this, cx| loop {
            if wf_cancel.load(std::sync::atomic::Ordering::Relaxed) {
                break;
            }
            match rx_wf.try_recv() {
                Ok(wave) => {
                    let _ = this.update_in(cx, |this, _win, cx| {
                        if this.preview_gen == gen_id {
                            this.clip_waveform = Arc::new(wave);
                            this.waveform_loading = false;
                            cx.notify();
                        }
                    });
                    break;
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => break,
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    cx.background_executor()
                        .timer(Duration::from_millis(80))
                        .await;
                }
            }
        })
        .detach();

        let path_bg = clip_path.clone();
        let cancel_probe=self.waveform_cancel.clone();
        let path_marks = clip_path.clone();
        let r6_dir_cfg = self.snap.config.r6_dir.clone();
        cx.spawn_in(window, async move |this, cx| {
            while !preview_ready(ready.load(std::sync::atomic::Ordering::Acquire),start.elapsed().as_millis(),false) {
                if cancel_probe.load(std::sync::atomic::Ordering::Relaxed){return;}
                cx.background_executor().timer(Duration::from_millis(40)).await;
            }
            if cancel_probe.load(std::sync::atomic::Ordering::Relaxed){return;}
            let dur = cx
                .background_executor()
                .spawn(async move { clipper::get_mp4_duration_sec(&path_bg).unwrap_or(15.0) })
                .await;

            let still_open = this
                .update_in(cx, |this, win, cx| {
                    if this.preview_gen == gen_id {
                        let default_end = dur.min(15.0).max(1.0);
                        this.selected_duration = dur;
                        this.timeline_view_start = 0.0;
                        this.timeline_view_end = dur.max(0.5);
                        this.trim_last_range = (0.0, default_end);
                        this.input_trim_end.update(cx, |s, cx| {
                            s.set_value(format!("{:.1}", default_end), win, cx);
                        });
                        this.slider_timeline.update(cx, |s, cx| {
                            s.set_max(dur.max(0.5) as f32, win, cx);
                            s.set_min(0.0, win, cx);
                            s.set_value(
                                SliderValue::Single(this.playhead_sec.min(dur) as f32),
                                win,
                                cx,
                            );
                        });
                        this.slider_trim_range.update(cx, |s, cx| {
                            s.set_max(dur.max(0.5) as f32, win, cx);
                            s.set_min(0.0, win, cx);
                            s.set_value(SliderValue::Range(0.0, default_end as f32), win, cx);
                        });
                        cx.notify();
                        true
                    } else {
                        false
                    }
                })
                .unwrap_or(false);

            if !still_open {
                return;
            }

            let marks = cx
                .background_executor()
                .spawn(async move { r6_rec::load_or_extract_marks(&path_marks, dur, &r6_dir_cfg) })
                .await;
            let _ = this.update_in(cx, |this, _win, cx| {
                if this.preview_gen == gen_id {
                    let kills = marks
                        .iter()
                        .filter(|m| m.kind == "kill" || m.kind == "manual" || crate::studio::is_down(&m.kind))
                        .count();
                    if let Some(ref clip) = this.selected_clip {
                        this.marks_badge_cache.insert(clip.path.clone(), kills);
                    }
                    this.clip_marks = marks;
                    this.marks_loading = false;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn seek_preview(&mut self, target_sec: f64, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_clip.is_none() {
            return;
        }
        let clamped = target_sec.clamp(0.0, (self.selected_duration - 0.05).max(0.0));
        self.playhead_sec = clamped;
        self.slider_timeline.update(cx, |s, cx| {
            s.set_value(SliderValue::Single(clamped as f32), window, cx);
        });
        if let Some(ref player) = self.preview_player {
            player.seek(clamped, false);
        }
        cx.notify();
    }

    fn pause_preview(&mut self) {
        self.preview_playing = false;
        self.play_until_sec = None;
        if let Some(ref player) = self.preview_player {
            player.set_playing(false);
        }
    }

    fn toggle_preview_fullscreen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_clip.is_none() {
            return;
        }
        self.preview_fullscreen = !self.preview_fullscreen;
        if self.preview_fullscreen {
            if !window.is_fullscreen() {
                window.toggle_fullscreen();
            }
        } else if window.is_fullscreen() {
            window.toggle_fullscreen();
        }
        window.focus(&self.app_focus, cx);
        cx.notify();
    }

    fn exit_preview_fullscreen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.preview_fullscreen {
            self.preview_fullscreen = false;
            if window.is_fullscreen() {
                window.toggle_fullscreen();
            }
            cx.notify();
        }
    }

    fn toggle_preview_play(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.preview_playing {
            self.pause_preview();
            cx.notify();
            return;
        }
        if self.selected_clip.is_none() {
            return;
        }
        let dur = self.selected_duration.max(0.5);
        self.play_until_sec = None;
        if self.playhead_sec >= dur - 0.3 {
            self.playhead_sec = 0.0;
            self.slider_timeline.update(cx, |s, cx| {
                s.set_value(SliderValue::Single(0.0), window, cx);
            });
            if let Some(ref player) = self.preview_player {
                player.seek(0.0, true);
            }
        }
        self.preview_playing = true;
        if let Some(ref player) = self.preview_player {
            player.set_playing(true);
        }
        cx.notify();
    }

    fn play_selected_range(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_clip.is_none() {
            return;
        }
        let dur = self.selected_duration.max(0.5);
        let s_val = self
            .input_trim_start
            .read(cx)
            .value()
            .trim()
            .parse::<f64>()
            .unwrap_or(0.0)
            .clamp(0.0, dur);
        let e_val = self
            .input_trim_end
            .read(cx)
            .value()
            .trim()
            .parse::<f64>()
            .unwrap_or(dur)
            .clamp((s_val + 0.5).min(dur), dur);

        self.playhead_sec = s_val;
        self.play_until_sec = Some(e_val);
        self.slider_timeline.update(cx, |s, cx| {
            s.set_value(SliderValue::Single(s_val as f32), window, cx);
        });
        self.preview_playing = true;
        if let Some(ref player) = self.preview_player {
            player.seek(s_val, false);
            player.set_playing(true);
        }
        cx.notify();
    }

    fn is_any_input_focused(&self, window: &Window, cx: &App) -> bool {
        [
            &self.input_search,
            &self.input_new_game,
            &self.input_output_dir,
            &self.input_max_gb,
            &self.input_bitrate,
            &self.input_grace_sec,
            &self.input_trim_start,
            &self.input_trim_end,
            &self.input_share_url,
            &self.input_share_token,
            &self.input_update_repo,
            &self.input_update_token,
            &self.input_accent_hex,
            &self.input_gdrive_client_id,
            &self.input_gdrive_client_secret,
            &self.input_gdrive_folder,
            &self.input_gdrive_max_gb,
            &self.input_gdrive_dl_limit,
            &self.input_auto_cloud_gb,
            &self.input_match_delay,
            &self.input_lobby_grace,
            &self.input_tarkov_log,
            &self.input_r6_dir,
            &self.input_audio_app,
        ]
        .iter()
        .any(|inp| inp.read(cx).focus_handle(cx).is_focused(window))
    }

    fn set_trim_range(&mut self, start: f64, end: f64, window: &mut Window, cx: &mut Context<Self>) {
        let dur = self.selected_duration.max(0.5);
        let s_val = start.clamp(0.0, (dur - 0.5).max(0.0));
        let e_val = end.clamp((s_val + 0.5).min(dur), dur);
        self.trim_last_range = (s_val, e_val);
        self.input_trim_start.update(cx, |s, cx| {
            s.set_value(format!("{:.1}", s_val), window, cx);
        });
        self.input_trim_end.update(cx, |s, cx| {
            s.set_value(format!("{:.1}", e_val), window, cx);
        });
        self.slider_trim_range.update(cx, |s, cx| {
            s.set_value(SliderValue::Range(s_val as f32, e_val as f32), window, cx);
        });
        cx.notify();
    }

    fn apply_timeline_zoom(
        &mut self,
        req_start: f64,
        req_end: f64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let dur = self.selected_duration.max(0.5);
        let min_span = dur.min(8.0).max(1.0);
        let span = (req_end - req_start).clamp(min_span, dur);
        let mut s = req_start.clamp(0.0, (dur - span).max(0.0));
        let mut e = (s + span).min(dur);
        if (e - s) >= dur - 0.2 {
            s = 0.0;
            e = dur;
        }
        self.timeline_view_start = s;
        self.timeline_view_end = e;

        // Safe min/max update order so min never exceeds max during transition
        let (ts, te) = self.trim_last_range;
        let ph = self.playhead_sec;
        self.slider_timeline.update(cx, |sl, cx| {
            if e as f32 > sl.max_value() {
                sl.set_max(e as f32, window, cx);
                sl.set_min(s as f32, window, cx);
            } else {
                sl.set_min(s as f32, window, cx);
                sl.set_max(e as f32, window, cx);
            }
            sl.set_value(SliderValue::Single(ph.clamp(s, e) as f32), window, cx);
        });
        self.slider_trim_range.update(cx, |sl, cx| {
            if e as f32 > sl.max_value() {
                sl.set_max(e as f32, window, cx);
                sl.set_min(s as f32, window, cx);
            } else {
                sl.set_min(s as f32, window, cx);
                sl.set_max(e as f32, window, cx);
            }
            sl.set_value(SliderValue::Range(ts as f32, te as f32), window, cx);
        });
        cx.notify();
    }

    fn zoom_timeline_by(
        &mut self,
        factor: f64,
        anchor_sec: f64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let dur = self.selected_duration.max(0.5);
        let cur_s = self.timeline_view_start.clamp(0.0, dur);
        let cur_e = self.timeline_view_end.clamp((cur_s + 0.5).min(dur), dur);
        let cur_span = (cur_e - cur_s).max(0.5);
        let anchor = anchor_sec.clamp(cur_s, cur_e);
        let ratio = ((anchor - cur_s) / cur_span).clamp(0.0, 1.0);
        let new_span = (cur_span * factor).clamp(dur.min(8.0).max(1.0), dur);
        let new_s = anchor - ratio * new_span;
        self.apply_timeline_zoom(new_s, new_s + new_span, window, cx);
    }

    fn load_all_kills_to_stitch(&mut self, cx: &mut Context<Self>) {
        let dur = self.selected_duration.max(0.5);
        let mut raw: Vec<(f64, f64, String)> = self
            .clip_marks
            .iter()
            .filter(|m| m.kind == "kill" || m.kind == "manual" || crate::studio::is_down(&m.kind))
            .map(|m| {
                (
                    (m.video_sec - 10.0).max(0.0),
                    (m.video_sec + 4.0).min(dur),
                    m.label.clone(),
                )
            })
            .collect();
        if raw.is_empty() {
            self.notice = "当前录像没有检测到击杀或手动高光标记".into();
            cx.notify();
            return;
        }
        raw.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
        // Merge overlapping / closely spaced kills (e.g. a 3K becomes one continuous highlight!)
        let mut merged: Vec<(f64, f64, String)> = Vec::new();
        for (s, e, lbl) in raw {
            if let Some(last) = merged.last_mut() {
                if s <= last.1 + 2.0 {
                    last.1 = last.1.max(e);
                    if !last.2.contains("连杀") {
                        last.2 = format!("{} + 连杀", last.2);
                    }
                    continue;
                }
            }
            merged.push((s, e, lbl));
        }
        let cnt = merged.len();
        self.stitch_segments = merged;
        self.notice = format!("已自动合并载入 {cnt} 段击杀高光到拼接队列，点击「拼接导出」即可合成集锦")
            .into();
        cx.notify();
    }

    fn run_stitch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.trimming || self.stitch_segments.is_empty() {
            return;
        }
        let Some(clip) = self.selected_clip.clone() else {
            return;
        };
        let segs: Vec<(f64, f64)> = self.stitch_segments.iter().map(|(s, e, _)| (*s, *e)).collect();
        let mode = self.trim_export_mode;
        let target_mb = match mode {
            TrimExportMode::Lossless => None,
            TrimExportMode::Max10MB => Some(10.0),
            TrimExportMode::Max25MB => Some(25.0),
        };
        let out_dir = self.snap.config.output_dir.clone();
        // Preview volume only controls local monitoring; exported clip keeps full original
        // audio (1.0) unless explicitly muted.
        let audio_gain = if self.preview_muted { 0.0 } else { 1.0 };

        self.trimming = true;
        self.notice = match target_mb {
            None => format!("正在无损拼接 {} 段高光集锦...", segs.len()).into(),
            Some(mb) => format!("正在 GPU 硬件压缩拼接 {} 段至 <{:.0} MB...", segs.len(), mb).into(),
        };
        cx.notify();

        let path = clip.path.clone();
        let eng = self.engine.clone();
        cx.spawn_in(window, async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let out = clipper::stitch_mp4_segments(
                        &path,
                        Some(&out_dir),
                        &segs,
                        target_mb,
                        audio_gain,
                    )?;
                    eng.refresh_recordings();
                    Ok::<String, String>(out)
                })
                .await;

            let _ = this.update_in(cx, |this, win, cx| {
                this.trimming = false;
                match res {
                    Ok(out_path) => {
                        let _ = clipper::copy_file_to_clipboard(&out_path);
                        let sz = std::fs::metadata(&out_path)
                            .map(|m| storage::format_bytes(m.len()))
                            .unwrap_or_default();
                        this.last_trimmed_path = Some(out_path.clone());
                        this.recordings = this.engine.recordings();
                        this.snap = this.engine.snapshot();
                        this.ensure_thumbnails_loaded(win, cx);
                        this.notice = format!(
                            "多段拼接完成（{sz}）并已复制到剪贴板，可直接 Ctrl+V 发群或上传云盘"
                        )
                        .into();
                    }
                    Err(e) => {
                        this.notice = format!("拼接失败：{e}").into();
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn run_trim(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.trimming {
            return;
        }
        let Some(clip) = self.selected_clip.clone() else {
            return;
        };
        let start = self
            .input_trim_start
            .read(cx)
            .value()
            .trim()
            .parse::<f64>()
            .unwrap_or(0.0);
        let end = self
            .input_trim_end
            .read(cx)
            .value()
            .trim()
            .parse::<f64>()
            .unwrap_or(self.selected_duration.max(1.0));

        let mode = self.trim_export_mode;
        let out_dir = self.snap.config.output_dir.clone();
        // Preview volume only controls local monitoring; exported clip keeps full original
        // audio (1.0) unless explicitly muted.
        let audio_gain = if self.preview_muted { 0.0 } else { 1.0 };

        self.trimming = true;
        self.notice = match mode {
            TrimExportMode::Lossless => "正在无损流复制导出...".into(),
            TrimExportMode::Max10MB => "正在 GPU 硬件压缩至 <10 MB（适合 Discord 直发）...".into(),
            TrimExportMode::Max25MB => "正在 GPU 硬件压缩至 <25 MB（适合微信 / QQ）...".into(),
        };
        cx.notify();

        let path = clip.path.clone();
        let eng = self.engine.clone();
        cx.spawn_in(window, async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let out = match mode {
                        TrimExportMode::Lossless => {
                            clipper::trim_mp4_lossless(&path, start, end)?
                                .to_string_lossy()
                                .to_string()
                        }
                        TrimExportMode::Max10MB => clipper::trim_mp4_compressed(
                            &path,
                            Some(&out_dir),
                            start,
                            end,
                            10.0,
                            audio_gain,
                        )?,
                        TrimExportMode::Max25MB => clipper::trim_mp4_compressed(
                            &path,
                            Some(&out_dir),
                            start,
                            end,
                            25.0,
                            audio_gain,
                        )?,
                    };
                    eng.refresh_recordings();
                    Ok::<String, String>(out)
                })
                .await;

            let _ = this.update_in(cx, |this, win, cx| {
                this.trimming = false;
                match res {
                    Ok(out_path) => {
                        let _ = clipper::copy_file_to_clipboard(&out_path);
                        let sz = std::fs::metadata(&out_path)
                            .map(|m| storage::format_bytes(m.len()))
                            .unwrap_or_default();
                        this.last_trimmed_path = Some(out_path.clone());
                        this.recordings = this.engine.recordings();
                        this.snap = this.engine.snapshot();
                        this.ensure_thumbnails_loaded(win, cx);
                        this.notice = format!(
                            "导出完成（{sz}）并已复制到剪贴板，可直接 Ctrl+V 发群或点右侧上传云盘"
                        )
                        .into();
                    }
                    Err(e) => {
                        this.notice = format!("导出失败：{e}").into();
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn share_file(&mut self, path: &str, cx: &mut Context<Self>) {
        match clipper::copy_file_to_clipboard(path) {
            Ok(()) => {
                self.notice =
                    "已复制视频文件到剪贴板，可直接 Ctrl+V 粘贴到微信 / QQ / Discord".into();
            }
            Err(e) => {
                self.notice = e.into();
            }
        }
        cx.notify();
    }

    fn add_theater_bookmark(&mut self, cx: &mut Context<Self>) {
        let Some(ref clip) = self.selected_clip else {
            return;
        };
        let ts = self.playhead_sec.max(0.0);
        let path = clip.path.clone();
        match r6_rec::append_manual_mark(&path, ts) {
            Ok(idx) => {
                let mark = HighlightMark {
                    game_id:String::new(),
                    video_sec: ts,
                    kind: "manual".to_string(),
                    round: 0,
                    clock_str: format_timecode(ts),
                    label: format!("高光标记 #{idx}"),
                };
                self.mark_selected=None;self.mark_confirm=None;self.mark_hovered=None;
                self.clip_marks.push(mark);
                self.clip_marks.sort_by(|a, b| {
                    a.video_sec
                        .partial_cmp(&b.video_sec)
                        .unwrap_or(std::cmp::Ordering::Equal)
                });
                let hl_cnt = self
                    .clip_marks
                    .iter()
                    .filter(|m| m.kind == "kill" || m.kind == "manual" || crate::studio::is_down(&m.kind))
                    .count();
                self.marks_badge_cache.insert(path, hl_cnt);
                self.show_toast(
                    format!("★ 已在 {} 添加高光标记 #{idx}", format_timecode(ts)),
                    false,
                    cx,
                );
            }
            Err(e) => {
                self.show_toast(format!("添加高光标记失败：{e}"), true, cx);
            }
        }
    }

    fn toggle_clip_favorite(&mut self, filename: &str, cx: &mut Context<Self>) {
        let now_fav = storage::toggle_favorite(filename);
        self.engine.refresh_recordings();
        self.recordings = self.engine.recordings();
        if let Some(ref mut sel) = self.selected_clip {
            if sel.filename.eq_ignore_ascii_case(filename) {
                sel.is_favorite = now_fav;
            }
        }
        for cv in &mut self.cloud_videos {
            if cv.name.eq_ignore_ascii_case(filename) {
                cv.is_favorite = now_fav;
            }
        }
        self.notice = if now_fav {
            format!("★ 已收藏「{filename}」，将永久保留（本地与云端配额均跳过）").into()
        } else {
            format!("已取消收藏「{filename}」").into()
        };
        cx.notify();
    }

    fn cloud_backend_ready(&self) -> bool {
        match self.snap.config.share_provider {
            ShareProvider::GoogleDrive => self.gdrive_connected,
            ShareProvider::CustomServer => {
                !self.snap.config.share_server_url.trim().is_empty()
                    && !self.snap.config.share_server_token.trim().is_empty()
            }
        }
    }

    fn refresh_cloud_videos(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.cloud_loading || !self.cloud_backend_ready() {
            return;
        }
        let provider = self.snap.config.share_provider.clone();
        self.cloud_loading = true;
        cx.notify();

        match provider {
            ShareProvider::GoogleDrive => {
                let cid = self.snap.config.gdrive_client_id.clone();
                let csec = self.snap.config.gdrive_client_secret.clone();
                let folder = self.snap.config.gdrive_folder_name.clone();
                let favs = storage::load_favorites();

                cx.spawn_in(window, async move |this, cx| {
                    let res = cx
                        .background_executor()
                        .spawn(async move { gdrive::list_cloud_videos(&cid, &csec, &folder, &favs) })
                        .await;
                    let _ = this.update_in(cx, |this, _win, cx| {
                        this.cloud_loading = false;
                        match res {
                            Ok(list) => {
                                this.cloud_videos = list;
                                this.gdrive_connected = true;
                            }
                            Err(e) => {
                                this.notice = format!("刷新云盘失败：{e}").into();
                            }
                        }
                        cx.notify();
                    });
                })
                .detach();
            }
            ShareProvider::CustomServer => {
                let url = self.snap.config.share_server_url.clone();
                let tok = self.snap.config.share_server_token.clone();

                cx.spawn_in(window, async move |this, cx| {
                    let res = cx
                        .background_executor()
                        .spawn(async move { uploader::list_share_videos(&url, &tok) })
                        .await;
                    let _ = this.update_in(cx, |this, _win, cx| {
                        this.cloud_loading = false;
                        match res {
                            Ok((list, quota)) => {
                                this.cloud_videos = list;
                                this.share_quota_bytes = quota;
                            }
                            Err(e) => {
                                this.notice = format!("刷新 Vigil Share 失败：{e}").into();
                            }
                        }
                        cx.notify();
                    });
                })
                .detach();
            }
        }
    }

    fn toggle_cloud_favorite(
        &mut self,
        cv_id: String,
        cv_name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.snap.config.share_provider == ShareProvider::GoogleDrive {
            self.toggle_clip_favorite(&cv_name, cx);
            return;
        }
        let url = self.snap.config.share_server_url.clone();
        let tok = self.snap.config.share_server_token.clone();
        let id_bg = cv_id.clone();

        cx.spawn_in(window, async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { uploader::toggle_share_favorite(&url, &tok, &id_bg) })
                .await;
            let _ = this.update_in(cx, |this, _win, cx| {
                match res {
                    Ok(now_fav) => {
                        for item in &mut this.cloud_videos {
                            if item.id == cv_id {
                                item.is_favorite = now_fav;
                            }
                        }
                        this.notice = if now_fav {
                            format!("★ 已在 Vigil Share 永久收藏「{cv_name}」（防过期与清理）").into()
                        } else {
                            format!("已取消 Vigil Share 收藏「{cv_name}」").into()
                        };
                    }
                    Err(e) => {
                        this.notice = format!("切换云端收藏失败：{e}").into();
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn test_vigil_share_connection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.share_testing {
            return;
        }
        self.save_settings_inner(false, cx);
        let url = self.snap.config.share_server_url.clone();
        let tok = self.snap.config.share_server_token.clone();
        self.share_testing = true;
        self.notice = "正在测试连接 Vigil Share 服务器...".into();
        cx.notify();

        cx.spawn_in(window, async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { uploader::test_share_connection(&url, &tok) })
                .await;
            let _ = this.update_in(cx, |this, _win, cx| {
                this.share_testing = false;
                match res {
                    Ok(info) => {
                        this.share_quota_bytes = Some(info.quota_bytes);
                        this.notice = format!(
                            "已连接 Vigil Share：{}（{}），已用 {} / {}",
                            info.username,
                            info.role,
                            storage::format_bytes(info.used_bytes),
                            storage::format_bytes(info.quota_bytes)
                        )
                        .into();
                    }
                    Err(e) => {
                        this.notice = format!("连接 Vigil Share 失败：{e}").into();
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn download_and_trim_cloud_video(
        &mut self,
        cv: CloudVideoItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Fast path: if an identical file already exists locally, open it immediately with 0 download!
        if let Some(local) = self
            .recordings
            .iter()
            .find(|r| r.filename.eq_ignore_ascii_case(&cv.name))
            .cloned()
        {
            self.notice = format!("已命中本地原文件，直接打开剪辑：{}", local.filename).into();
            self.select_clip_for_trim(local, window, cx);
            return;
        }

        if self.cloud_downloading_id.is_some() {
            return;
        }
        let provider = self.snap.config.share_provider.clone();
        let cid = self.snap.config.gdrive_client_id.clone();
        let csec = self.snap.config.gdrive_client_secret.clone();
        let share_tok = self.snap.config.share_server_token.clone();
        let limit_mbps = self.snap.config.gdrive_download_limit_mbps;
        let fid = cv.id.clone();
        let fname = cv.name.clone();
        let raw_url = cv.raw_url.clone();
        let expected_size = cv.size_bytes;

        self.cloud_downloading_id = Some(fid.clone());
        let rate_hint = if limit_mbps > 0.05 {
            format!("（限速 {:.1} MB/s）", limit_mbps)
        } else {
            "（不限速）".to_string()
        };
        let backend_label = if provider == ShareProvider::GoogleDrive {
            "Google Drive"
        } else {
            "Vigil Share"
        };
        self.notice =
            format!("正在从 {backend_label} 下载「{fname}」到临时缓存{rate_hint}...").into();
        cx.notify();

        cx.spawn_in(window, async move |this, cx| {
            let fid_bg = fid.clone();
            let fname_bg = fname.clone();
            let res = cx
                .background_executor()
                .spawn(async move {
                    match provider {
                        ShareProvider::GoogleDrive => gdrive::download_cloud_video(
                            &cid,
                            &csec,
                            &fid_bg,
                            &fname_bg,
                            expected_size,
                            limit_mbps,
                        ),
                        ShareProvider::CustomServer => uploader::download_share_video(
                            &raw_url,
                            &share_tok,
                            &fid_bg,
                            &fname_bg,
                            expected_size,
                            limit_mbps,
                        ),
                    }
                })
                .await;

            let _ = this.update_in(cx, |this, win, cx| {
                this.cloud_downloading_id = None;
                match res {
                    Ok(local_cache_path) => {
                        let temp_item = RecordingItem {
                            filename: fname.clone(),
                            path: local_cache_path,
                            size_bytes: expected_size,
                            modified_unix: 0,
                            game_name: backend_label.to_string(),
                            codec: "MP4".to_string(),
                            is_clip: fname.starts_with("clip_"),
                            parent_filename: None,
                            clip_range_label: None,
                            is_favorite: cv.is_favorite,
                        };
                        this.notice = format!("云盘视频已缓存就绪，正在打开剪辑：{fname}").into();
                        this.select_clip_for_trim(temp_item, win, cx);
                    }
                    Err(e) => {
                        this.notice = format!("下载云盘视频失败：{e}").into();
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    fn delete_cloud_video_item(
        &mut self,
        file_id: String,
        filename: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let provider = self.snap.config.share_provider.clone();
        let cid = self.snap.config.gdrive_client_id.clone();
        let csec = self.snap.config.gdrive_client_secret.clone();
        let share_url = self.snap.config.share_server_url.clone();
        let share_tok = self.snap.config.share_server_token.clone();
        let backend_label = if provider == ShareProvider::GoogleDrive {
            "Google Drive"
        } else {
            "Vigil Share"
        };
        self.notice = format!("正在从 {backend_label} 删除「{filename}」...").into();
        cx.notify();

        cx.spawn_in(window, async move |this, cx| {
            let fid_bg = file_id.clone();
            let res = cx
                .background_executor()
                .spawn(async move {
                    match provider {
                        ShareProvider::GoogleDrive => gdrive::delete_cloud_video(&cid, &csec, &fid_bg),
                        ShareProvider::CustomServer => {
                            uploader::delete_share_item(&share_url, &share_tok, &fid_bg)
                        }
                    }
                })
                .await;
            let _ = this.update_in(cx, |this, _win, cx| {
                match res {
                    Ok(()) => {
                        this.cloud_videos.retain(|v| v.id != file_id);
                        if this.inspected_cloud_id.as_deref() == Some(file_id.as_str()) {
                            this.inspected_cloud_id = None;
                        }
                        this.notice = format!("已从 {backend_label} 删除「{filename}」").into();
                    }
                    Err(e) => {
                        this.notice = format!("删除云盘文件失败：{e}").into();
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn connect_google_drive(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.gdrive_authing {
            return;
        }
        // Persist latest Client ID / Secret / Folder before launching browser OAuth
        self.save_settings_inner(false, cx);
        let cid = self.snap.config.gdrive_client_id.clone();
        let csec = self.snap.config.gdrive_client_secret.clone();
        let folder = self.snap.config.gdrive_folder_name.clone();
        if cid.trim().is_empty() || csec.trim().is_empty() {
            self.notice = "请先填写 Google OAuth Client ID 和 Client Secret".into();
            cx.notify();
            return;
        }

        self.gdrive_authing = true;
        self.notice = "已打开浏览器，请在 Google 页面完成授权...".into();
        cx.notify();

        cx.spawn_in(window, async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { gdrive::start_oauth_login(&cid, &csec, &folder) })
                .await;
            let _ = this.update_in(cx, |this, _win, cx| {
                this.gdrive_authing = false;
                match res {
                    Ok(_) => {
                        this.gdrive_connected = true;
                        this.notice = "Google Drive 授权成功！现在可以直接点击视频上传分享链接".into();
                    }
                    Err(e) => {
                        this.gdrive_connected = gdrive::is_connected();
                        this.notice = format!("Google Drive 授权失败：{e}").into();
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn start_upload_progress_ticker(&self, window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(350))
                    .await;
                let keep = this
                    .update(cx, |this, cx| {
                        if this.uploading || this.batch_offloading {
                            cx.notify();
                            true
                        } else {
                            false
                        }
                    })
                    .unwrap_or(false);
                if !keep {
                    break;
                }
            }
        })
        .detach();
    }

    fn render_upload_overlay(&self, p: &Palette) -> Div {
        let sent = self
            .upload_sent_bytes
            .load(std::sync::atomic::Ordering::Relaxed);
        let total = self.upload_total_bytes.max(1);
        let frac = ((sent as f64) / (total as f64)).clamp(0.0, 1.0) as f32;
        let pct = (frac * 100.0).round() as u32;
        let elapsed = self
            .upload_started_at
            .map(|t| t.elapsed().as_secs_f64().max(0.2))
            .unwrap_or(1.0);
        let speed_mbps = (sent as f64) / (1024.0 * 1024.0) / elapsed;
        let detail = if sent == 0 {
            "正在初始化上传会话...".to_string()
        } else {
            format!(
                "{} / {} · {:.1} MB/s",
                storage::format_bytes(sent),
                storage::format_bytes(total),
                speed_mbps
            )
        };
        let target_lbl = if self.snap.config.share_provider == ShareProvider::GoogleDrive {
            "上传至 Google Drive"
        } else {
            "上传至 Vigil Share"
        };

        div()
            .absolute()
            .inset_0()
            .bg(rgba(0x0b0d12d6))
            .px_4()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_baseline()
                    .gap_2()
                    .child(
                        div()
                            .text_lg()
                            .font_bold()
                            .text_color(rgb(0xffffff))
                            .child(format!("{pct}%")),
                    )
                    .child(
                        div()
                            .text_xs()
                            .font_medium()
                            .text_color(rgba(0xffffffcc))
                            .child(target_lbl),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .h(px(7.))
                    .rounded_full()
                    .bg(rgba(0xffffff29))
                    .overflow_hidden()
                    .child(
                        div()
                            .h_full()
                            .w(relative(frac.max(0.02)))
                            .rounded_full()
                            .bg(p.accent),
                    ),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(rgba(0xffffffb8))
                    .child(detail),
            )
    }

    fn upload_clip_link(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.uploading {
            return;
        }
        let total_bytes = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);

        if self.snap.config.share_provider == ShareProvider::GoogleDrive {
            if !gdrive::is_connected() {
                self.notice = "请先在「设置 → 在线分享」中连接你的 Google 账号".into();
                self.tab = NavTab::Settings;
                self.settings_section = SettingsSection::Share;
                cx.notify();
                return;
            }
            let cid = self.snap.config.gdrive_client_id.clone();
            let csec = self.snap.config.gdrive_client_secret.clone();
            let folder = self.snap.config.gdrive_folder_name.clone();
            let max_gb = self.snap.config.gdrive_max_storage_gb;
            let favorites = storage::load_favorites();

            self.uploading = true;
            self.uploading_path = Some(path.clone());
            self.upload_sent_bytes
                .store(0, std::sync::atomic::Ordering::Relaxed);
            self.upload_total_bytes = total_bytes;
            self.upload_started_at = Some(Instant::now());
            self.notice = "正在分片上传到 Google Drive（大文件自动按 4MB 续传）...".into();
            self.start_upload_progress_ticker(window, cx);
            cx.notify();

            let sent_counter = self.upload_sent_bytes.clone();
            cx.spawn_in(window, async move |this, cx| {
                let path_mark = path.clone();
                let res = cx
                    .background_executor()
                    .spawn(async move {
                        gdrive::upload_video_and_share_with_progress(
                            &cid,
                            &csec,
                            &folder,
                            max_gb,
                            &path,
                            &favorites,
                            Some(sent_counter),
                        )
                    })
                    .await;
                let _ = this.update_in(cx, |this, win, cx| {
                    this.uploading = false;
                    this.uploading_path = None;
                    this.upload_started_at = None;
                    match res {
                        Ok(info) => {
                            if let Some(fname) =
                                std::path::Path::new(&path_mark).file_name().and_then(|s| s.to_str())
                            {
                                storage::mark_uploaded(fname);
                            }
                            let _ = uploader::copy_text_to_clipboard(&info.share_url);
                            this.last_share_url = Some(info.share_url.clone());
                            let extra = if info.pruned_count > 0 {
                                format!("（另有 {} 个超配额云端旧文件已移入回收站）", info.pruned_count)
                            } else {
                                String::new()
                            };
                            this.show_toast(
                                format!(
                                    "已上传至 Google Drive！公开播放链接已复制{extra}：{}",
                                    info.share_url
                                ),
                                false,
                                cx,
                            );
                            this.refresh_cloud_videos(win, cx);
                        }
                        Err(e) => {
                            this.show_toast(format!("Google Drive 上传失败：{e}"), true, cx);
                        }
                    }
                });
            })
            .detach();
            return;
        }

        let server_url = self.snap.config.share_server_url.clone();
        let token = self.snap.config.share_server_token.clone();
        if server_url.trim().is_empty() {
            self.notice = "请先到「设置 → 在线分享」配置 Google Drive 或自建服务器".into();
            self.tab = NavTab::Settings;
            self.settings_section = SettingsSection::Share;
            cx.notify();
            return;
        }

        self.uploading = true;
        self.uploading_path = Some(path.clone());
        self.upload_sent_bytes
            .store(0, std::sync::atomic::Ordering::Relaxed);
        self.upload_total_bytes = total_bytes;
        self.upload_started_at = Some(Instant::now());
        self.notice = "正在上传视频到 Vigil Share 服务器...".into();
        self.start_upload_progress_ticker(window, cx);
        cx.notify();

        let sent_counter = self.upload_sent_bytes.clone();
        cx.spawn_in(window, async move |this, cx| {
            let path_mark = path.clone();
            let res = cx
                .background_executor()
                .spawn(async move {
                    uploader::upload_clip_to_server_with_progress(
                        &server_url,
                        &token,
                        &path,
                        Some(sent_counter),
                    )
                })
                .await;

            let _ = this.update_in(cx, |this, win, cx| {
                this.uploading = false;
                this.uploading_path = None;
                this.upload_started_at = None;
                match res {
                    Ok(info) => {
                        if let Some(fname) =
                            std::path::Path::new(&path_mark).file_name().and_then(|s| s.to_str())
                        {
                            storage::mark_uploaded(fname);
                        }
                        let _ = uploader::copy_text_to_clipboard(&info.url);
                        this.last_share_url = Some(info.url.clone());
                        this.show_toast(format!("上传成功！分享链接已复制：{}", info.url), false, cx);
                        this.refresh_cloud_videos(win, cx);
                    }
                    Err(e) => {
                        this.show_toast(format!("上传失败：{e}"), true, cx);
                    }
                }
            });
        })
        .detach();
    }

    fn eligible_batch_offload_stats(&self) -> (usize, u64) {
        self.recordings
            .iter()
            .filter(|rec| {
                !rec.is_favorite
                    && rec.size_bytes >= 1_048_576
                    && !(self.snap.recording
                        && self.snap.active_file.eq_ignore_ascii_case(&rec.path))
            })
            .fold((0usize, 0u64), |(cnt, bytes), r| {
                (cnt + 1, bytes.saturating_add(r.size_bytes))
            })
    }

    fn eligible_batch_offload_items(&self) -> Vec<RecordingItem> {
        let mut items: Vec<RecordingItem> = self
            .recordings
            .iter()
            .filter(|rec| {
                !rec.is_favorite
                    && rec.size_bytes >= 1_048_576
                    && !(self.snap.recording
                        && self.snap.active_file.eq_ignore_ascii_case(&rec.path))
            })
            .cloned()
            .collect();
        // Oldest -> newest so oldest recordings offload and free space first
        items.sort_by_key(|r| r.modified_unix);
        items
    }

    fn start_batch_upload_and_delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.uploading || self.batch_offloading {
            self.show_toast("当前有上传任务正在进行，请稍候", true, cx);
            return;
        }
        self.pending_batch_offload = false;
        self.save_settings_inner(false, cx);

        let cfg = self.snap.config.clone();
        match cfg.share_provider {
            ShareProvider::GoogleDrive => {
                if !gdrive::is_connected() {
                    self.show_toast("请先在「设置 → 在线分享」连接你的 Google 账号", true, cx);
                    return;
                }
            }
            ShareProvider::CustomServer => {
                if cfg.share_server_url.trim().is_empty()
                    || cfg.share_server_token.trim().is_empty()
                {
                    self.show_toast(
                        "请先填写自建 Vigil Share 服务器地址与个人 API Token",
                        true,
                        cx,
                    );
                    return;
                }
            }
        }

        let _ = self.engine.refresh_recordings();
        self.recordings = self.engine.recordings();
        self.snap = self.engine.snapshot();

        let items = self.eligible_batch_offload_items();
        if items.is_empty() {
            self.show_toast("本地没有可上传并删除的未收藏视频", true, cx);
            return;
        }

        let total_count = items.len();
        let total_bytes_all: u64 = items.iter().map(|r| r.size_bytes).sum();

        // Safety guard: block batch offload if total upload exceeds Google Drive cloud quota,
        // otherwise per-file quota pruning would trash newly uploaded videos while deleting local copies.
        if cfg.share_provider == ShareProvider::GoogleDrive && cfg.gdrive_max_storage_gb > 0.0 {
            let max_bytes = (cfg.gdrive_max_storage_gb * 1024.0 * 1024.0 * 1024.0) as u64;
            if total_bytes_all > max_bytes {
                self.show_toast(
                    format!(
                        "已拦截：待上传共 {}，超过 Google Drive 云端上限 {:.0} GB！继续会把刚上传的视频触发配额清理并删除本地文件，请先将上限改为 0（不限制）或调大后再试",
                        storage::format_bytes(total_bytes_all),
                        cfg.gdrive_max_storage_gb
                    ),
                    true,
                    cx,
                );
                return;
            }
        }
        self.uploading = true;
        self.batch_offloading = true;
        self.batch_offload_cancel
            .store(false, std::sync::atomic::Ordering::Release);
        self.batch_offload_done = 0;
        self.batch_offload_total = total_count;
        self.batch_offload_freed_bytes = 0;
        self.batch_offload_current_name = items[0].filename.clone();
        self.upload_sent_bytes
            .store(0, std::sync::atomic::Ordering::Relaxed);
        self.upload_total_bytes = items[0].size_bytes;
        self.upload_started_at = Some(Instant::now());
        self.notice = format!(
            "开始一键上传并清理：共 {total_count} 个未收藏视频（{}）...",
            storage::format_bytes(total_bytes_all)
        )
        .into();
        self.start_upload_progress_ticker(window, cx);
        cx.notify();

        let sent_counter = self.upload_sent_bytes.clone();
        let cancel_flag = self.batch_offload_cancel.clone();
        let engine = self.engine.clone();

        cx.spawn_in(window, async move |this, cx| {
            let mut deleted_count: usize = 0;
            let mut uploaded_only_count: usize = 0;
            let mut pruned_cloud_count: usize = 0;
            let mut freed_bytes: u64 = 0;
            let mut stopped_by_user = false;
            let mut failed_info: Option<(String, String)> = None;

            for (idx, item) in items.into_iter().enumerate() {
                if cancel_flag.load(std::sync::atomic::Ordering::Acquire) {
                    stopped_by_user = true;
                    break;
                }

                // Re-check live recording state before touching each file
                let live_snap = engine.snapshot();
                if live_snap.recording && live_snap.active_file.eq_ignore_ascii_case(&item.path) {
                    continue;
                }
                if !std::path::Path::new(&item.path).is_file() {
                    continue;
                }

                let file_size = std::fs::metadata(&item.path)
                    .map(|m| m.len())
                    .unwrap_or(item.size_bytes);
                let cur_name = item.filename.clone();
                let cur_path = item.path.clone();
                sent_counter.store(0, std::sync::atomic::Ordering::Relaxed);

                let _ = this.update_in(cx, |this, _win, cx| {
                    this.uploading_path = Some(cur_path.clone());
                    this.upload_total_bytes = file_size;
                    this.upload_started_at = Some(Instant::now());
                    this.batch_offload_current_name = cur_name.clone();
                    this.notice = format!(
                        "正在一键上传 ({}/{})：{}...",
                        idx + 1,
                        total_count,
                        cur_name
                    )
                    .into();
                    cx.notify();
                });

                let cfg_bg = cfg.clone();
                let path_bg = item.path.clone();
                let counter_bg = sent_counter.clone();
                let upload_res = cx
                    .background_executor()
                    .spawn(async move {
                        match cfg_bg.share_provider {
                            ShareProvider::GoogleDrive => {
                                let favorites = storage::load_favorites();
                                gdrive::upload_video_and_share_with_progress(
                                    &cfg_bg.gdrive_client_id,
                                    &cfg_bg.gdrive_client_secret,
                                    &cfg_bg.gdrive_folder_name,
                                    cfg_bg.gdrive_max_storage_gb,
                                    &path_bg,
                                    &favorites,
                                    Some(counter_bg),
                                )
                                .map(|info| info.pruned_count)
                            }
                            ShareProvider::CustomServer => {
                                uploader::upload_clip_to_server_with_progress(
                                    &cfg_bg.share_server_url,
                                    &cfg_bg.share_server_token,
                                    &path_bg,
                                    Some(counter_bg),
                                )
                                .map(|_| 0usize)
                            }
                        }
                    })
                    .await;

                match upload_res {
                    Ok(pruned) => {
                        pruned_cloud_count = pruned_cloud_count.saturating_add(pruned);
                        storage::mark_uploaded(&item.filename);

                        // Close preview player handle if this exact file is currently open
                        let del_path = item.path.clone();
                        let _ = this.update_in(cx, |this, _win, _cx| {
                            let is_selected = this
                                .selected_clip
                                .as_ref()
                                .is_some_and(|s| s.path.eq_ignore_ascii_case(&del_path));
                            if is_selected {
                                this.preview_gen = this.preview_gen.wrapping_add(1);
                                this.preview_playing = false;
                                this.preview_player = None;
                                this.preview_image = None;
                                this.selected_clip = None;
                            }
                        });

                        let del_p_bg = item.path.clone();
                        let eng_bg = engine.clone();
                        let (del_ok, fresh_recs, fresh_snap) = cx
                            .background_executor()
                            .spawn(async move {
                                let ok = storage::delete_recording(&del_p_bg).is_ok();
                                eng_bg.refresh_recordings();
                                let recs = eng_bg.recordings();
                                let snap = eng_bg.snapshot();
                                (ok, recs, snap)
                            })
                            .await;
                        if del_ok {
                            deleted_count += 1;
                            freed_bytes = freed_bytes.saturating_add(file_size);
                        } else {
                            uploaded_only_count += 1;
                        }
                        let done_now = deleted_count + uploaded_only_count;
                        let freed_now = freed_bytes;
                        let _ = this.update_in(cx, |this, _win, cx| {
                            this.recordings = fresh_recs;
                            this.snap = fresh_snap;
                            this.batch_offload_done = done_now;
                            this.batch_offload_freed_bytes = freed_now;
                            cx.notify();
                        });
                    }
                    Err(e) => {
                        failed_info = Some((item.filename, e));
                        break;
                    }
                }
            }

            let eng_end = engine.clone();
            let (final_recs, final_snap) = cx
                .background_executor()
                .spawn(async move {
                    eng_end.refresh_recordings();
                    (eng_end.recordings(), eng_end.snapshot())
                })
                .await;
            let _ = this.update_in(cx, |this, win, cx| {
                this.uploading = false;
                this.batch_offloading = false;
                this.uploading_path = None;
                this.upload_started_at = None;
                this.batch_offload_current_name.clear();
                this.recordings = final_recs;
                this.snap = final_snap;
                if this.cloud_backend_ready() {
                    this.refresh_cloud_videos(win, cx);
                }

                let freed_str = storage::format_bytes(freed_bytes);
                let lock_note = if uploaded_only_count > 0 {
                    format!("，另有 {uploaded_only_count} 个已上传但本地文件被占用未删")
                } else {
                    String::new()
                };
                let prune_note = if pruned_cloud_count > 0 {
                    format!("，另有 {pruned_cloud_count} 个超配额云端旧文件已移入回收站")
                } else {
                    String::new()
                };

                if let Some((fname, err)) = failed_info {
                    this.show_toast(
                        format!(
                            "在「{fname}」上传失败：{err}（已上传并删除 {deleted_count}/{total_count} 个，释放 {freed_str}{lock_note}{prune_note}，失败与剩余文件已安全保留）"
                        ),
                        true,
                        cx,
                    );
                } else if stopped_by_user {
                    this.show_toast(
                        format!(
                            "已停止一键上传：已完成 {deleted_count}/{total_count} 个（释放 {freed_str}{lock_note}{prune_note}），其余本地文件保持不变"
                        ),
                        false,
                        cx,
                    );
                } else {
                    this.show_toast(
                        format!(
                            "一键上传并清理完成：共上传并删除 {deleted_count} 个本地视频，释放 {freed_str}{lock_note}{prune_note}"
                        ),
                        false,
                        cx,
                    );
                }
            });
        })
        .detach();
    }

    fn browse_folder_for(
        &mut self,
        target: u8,
        title: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let initial = match target {
            0 => self.input_output_dir.read(cx).value().trim().to_string(),
            1 => self.input_tarkov_log.read(cx).value().trim().to_string(),
            _ => self.input_r6_dir.read(cx).value().trim().to_string(),
        };
        let title_owned = title.to_string();
        cx.spawn_in(window, async move |this, cx| {
            let picked = cx
                .background_executor()
                .spawn(async move { picker::pick_folder_blocking(&title_owned, &initial) })
                .await;
            if let Some(folder) = picked {
                let _ = this.update_in(cx, |this, win, cx| {
                    match target {
                        0 => {
                            this.draft.output_dir = folder.clone();
                            this.input_output_dir.update(cx, |s, cx| {
                                s.set_value(folder.clone(), win, cx);
                            });
                        }
                        1 => {
                            this.draft.tarkov_log_dir = folder.clone();
                            this.input_tarkov_log.update(cx, |s, cx| {
                                s.set_value(folder.clone(), win, cx);
                            });
                        }
                        _ => {
                            this.draft.r6_dir = folder.clone();
                            this.input_r6_dir.update(cx, |s, cx| {
                                s.set_value(folder.clone(), win, cx);
                            });
                        }
                    }
                    this.notice = format!("已选择目录：{folder}（点击「保存设置」生效）").into();
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// Pick & immediately save a manual directory for any supported game, sync game-specific
    /// detectors (Tarkov Logs / R6 MatchReplay / CS2 GSI), add its exe to watchlist, and run an
    /// immediate in-game detection so recording starts right away if the user is already in-match.
    fn browse_game_path(
        &mut self,
        game_id: String,
        display_name: String,
        exe_name: String,
        current_path: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let title = format!("选择 {display_name} 游戏目录");
        cx.spawn_in(window, async move |this, cx| {
            let picked = cx
                .background_executor()
                .spawn(async move { picker::pick_folder_blocking(&title, &current_path) })
                .await;
            if let Some(folder) = picked {
                let _ = this.update_in(cx, |this, win, cx| {
                    let mut cfg = this.engine.snapshot().config;
                    cfg.custom_game_paths
                        .insert(game_id.clone(), folder.clone());

                    let mut extra_hint = String::new();
                    if game_id == "tarkov" {
                        let base = std::path::PathBuf::from(&folder);
                        let resolved_logs = if base.join("build").join("Logs").exists() {
                            base.join("build").join("Logs").to_string_lossy().to_string()
                        } else if base.join("Logs").exists() {
                            base.join("Logs").to_string_lossy().to_string()
                        } else {
                            folder.clone()
                        };
                        cfg.tarkov_log_dir = resolved_logs.clone();
                        this.input_tarkov_log.update(cx, |s, cx| {
                            s.set_value(resolved_logs, win, cx);
                        });
                    } else if game_id == "r6siege" {
                        cfg.r6_dir = folder.clone();
                        this.input_r6_dir.update(cx, |s, cx| {
                            s.set_value(folder.clone(), win, cx);
                        });
                    } else if game_id == "cs2" {
                        if let Some(cfg_file) = crate::cs2_gsi::ensure_gsi_config_in_dir(
                            std::path::Path::new(&folder),
                        ) {
                            extra_hint = format!(
                                "，已写入 CS2 GSI 配置（{}）",
                                cfg_file.file_name().and_then(|n| n.to_str()).unwrap_or("cfg")
                            );
                        }
                    }

                    if !cfg
                        .game_watchlist
                        .iter()
                        .any(|w| w.eq_ignore_ascii_case(&exe_name))
                    {
                        cfg.game_watchlist.push(exe_name.clone());
                    }

                    match this.engine.update_config(cfg) {
                        Ok(()) => {
                            this.supported_games = this.engine.rescan_supported_games();
                            let detect_msg = this.engine.detect_and_start_if_in_game();
                            this.snap = this.engine.snapshot();
                            this.draft = this.snap.config.clone();
                            this.notice = if let Some(msg) = detect_msg {
                                format!("已设置 {display_name} 路径{extra_hint} · {msg}").into()
                            } else {
                                format!("已设置 {display_name} 路径：{folder}{extra_hint}（已加入自动监控）").into()
                            };
                        }
                        Err(e) => {
                            this.notice = format!("保存游戏目录失败：{e}").into();
                        }
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn card(&self, p: &Palette) -> Div {
        div()
            .rounded(px(8.))
            .border_1()
            .border_color(p.border)
            .bg(p.card_bg)
    }

    /// Argus-style Fluent single-row settings card (left icon + title + muted subtitle, right control)
    fn setting_row(
        &self,
        icon: IconName,
        title: &'static str,
        subtitle: &'static str,
        control: impl IntoElement,
        p: &Palette,
    ) -> Div {
        self.card(p)
            .px_4()
            .py_3()
            .flex()
            .items_center()
            .justify_between()
            .gap_4()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap_3p5()
                    .child(
                        div()
                            .size(px(30.))
                            .rounded(px(7.))
                            .bg(p.surface_subtle)
                            .border_1()
                            .border_color(p.border_subtle)
                            .flex()
                            .items_center()
                            .justify_center()
                            .flex_shrink_0()
                            .text_color(p.text_secondary)
                            .child(Icon::new(icon).size(px(16.))),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .child(
                                div()
                                    .text_sm()
                                    .font_medium()
                                    .text_color(p.text_primary)
                                    .child(title),
                            )
                            .when(!subtitle.is_empty(), |el| {
                                el.child(
                                    div()
                                        .text_xs()
                                        .text_color(p.text_muted)
                                        .child(subtitle),
                                )
                            }),
                    ),
            )
            .child(div().flex_shrink_0().child(control))
    }

    /// Argus-style Fluent segmented control pill track
    fn segmented_track(&self, p: &Palette) -> Div {
        div()
            .p(px(2.))
            .rounded(px(7.))
            .bg(p.seg_track)
            .border_1()
            .border_color(p.border_subtle)
            .flex()
            .items_center()
            .gap(px(2.))
    }

    /// One option button inside an Argus Fluent segmented control
    fn seg_opt(
        &self,
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        selected: bool,
        p: &Palette,
    ) -> Stateful<Div> {
        let hover_bg = p.row_hover;
        div()
            .id(id)
            .cursor_pointer()
            .px_2p5()
            .py_1()
            .rounded(px(5.))
            .text_xs()
            .map(|d| {
                if selected {
                    d.bg(p.card_bg)
                        .border_1()
                        .border_color(p.border)
                        .font_semibold()
                        .text_color(p.text_primary)
                } else {
                    d.border_1()
                        .border_color(rgb(0x000000).opacity(0.0))
                        .text_color(p.text_secondary)
                        .hover(move |s| s.bg(hover_bg))
                }
            })
            .child(label.into())
    }

    /// Argus-style horizontal top navigation tab with spring-animated 20x3 rounded accent pill
    /// Insights Capture style vertical left icon rail item with glowing violet indicator
    fn render_rail_item(
        &self,
        id: &'static str,
        tab: NavTab,
        icon: IconName,
        label: &'static str,
        badge: Option<usize>,
        show_live_dot: bool,
        p: &Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let active = self.tab == tab;
        let hover_bg = p.row_hover;
        let ind_h = spring(
            ("rail-tab-ind", id),
            if active { 24.0f32 } else { 0.0f32 },
            cx.theme().motion_tokens().spring_control,
            window,
            cx,
        );
        div()
            .id(id)
            .relative()
            .w(px(62.))
            .py_2()
            .rounded(px(11.))
            .cursor_pointer()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_1()
            .when(active, |d| {
                d.bg(p.accent_soft).border_1().border_color(p.accent)
            })
            .when(!active, |d| d.hover(move |s| s.bg(hover_bg)))
            .on_click(cx.listener(move |this, _, window, cx| {
                if this.tab != tab {
                    if this.tab == NavTab::Clips && this.preview_playing {
                        this.preview_playing = false;
                        this.play_until_sec = None;
                        if let Some(ref player) = this.preview_player {
                            player.set_playing(false);
                        }
                    }
                    this.tab = tab;
                    this.tab_anim_gen = this.tab_anim_gen.wrapping_add(1);
                }
                this.pending_delete_path = None;
                if tab == NavTab::Clips {
                    let eng = this.engine.clone();
                    cx.spawn_in(window, async move |this, cx| {
                        let recs = cx
                            .background_executor()
                            .spawn(async move {
                                eng.refresh_recordings();
                                eng.recordings()
                            })
                            .await;
                        let _ = this.update_in(cx, |this, win, cx| {
                            this.recordings = recs;
                            this.ensure_thumbnails_loaded(win, cx);
                            cx.notify();
                        });
                    })
                    .detach();
                } else if tab == NavTab::Games {
                    let eng = this.engine.clone();
                    cx.spawn_in(window, async move |this, cx| {
                        let procs = cx
                            .background_executor()
                            .spawn(async move {
                                eng.refresh_processes();
                                eng.processes()
                            })
                            .await;
                        let _ = this.update_in(cx, |this, _win, cx| {
                            this.processes = procs;
                            cx.notify();
                        });
                    })
                    .detach();
                }
                cx.notify();
            }))
            .when(ind_h > 0.5, |d| {
                d.child(
                    div()
                        .absolute()
                        .left(px(-8.))
                        .w(px(3.5))
                        .h(px(ind_h.max(0.0)))
                        .rounded_r_full()
                        .bg(p.accent),
                )
            })
            .child(
                div()
                    .relative()
                    .child(
                        Icon::new(icon)
                            .size(px(18.))
                            .text_color(if active { p.purple } else { p.text_secondary }),
                    )
                    .when(show_live_dot, |d| {
                        d.child(
                            div()
                                .absolute()
                                .top(px(-2.))
                                .right(px(-4.))
                                .size(px(7.))
                                .rounded_full()
                                .bg(p.danger),
                        )
                    }),
            )
            .child(
                div()
                    .text_size(px(10.5))
                    .map(|d| if active { d.font_semibold() } else { d.font_medium() })
                    .text_color(if active { p.text_primary } else { p.text_secondary })
                    .child(label),
            )
            .when_some(badge.filter(|b| *b > 0), |d, count| {
                d.child(
                    div()
                        .absolute()
                        .top(px(3.))
                        .right(px(4.))
                        .px_1()
                        .rounded_full()
                        .bg(p.pill_bg)
                        .text_size(px(9.5))
                        .font_semibold()
                        .text_color(p.text_secondary)
                        .child(count.to_string()),
                )
            })
    }

    #[allow(dead_code)]
    fn render_top_tab(
        &self,
        id: &'static str,
        tab: NavTab,
        label: &'static str,
        p: &Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let active = self.tab == tab;
        let hover_bg = p.row_hover;
        let ind_w = spring(
            ("top-tab-ind", id),
            if active { 20.0f32 } else { 0.0f32 },
            cx.theme().motion_tokens().spring_control,
            window,
            cx,
        );
        div()
            .id(id)
            .h(px(34.))
            .px_2p5()
            .rounded(px(6.))
            .cursor_pointer()
            .flex()
            .flex_col()
            .justify_between()
            .items_center()
            .hover(move |s| s.bg(hover_bg))
            .on_click(cx.listener(move |this, _, window, cx| {
                if this.tab != tab {
                    if this.tab == NavTab::Clips && this.preview_playing {
                        this.preview_playing = false;
                        this.play_until_sec = None;
                        if let Some(ref player) = this.preview_player {
                            player.set_playing(false);
                        }
                    }
                    this.tab = tab;
                    this.tab_anim_gen = this.tab_anim_gen.wrapping_add(1);
                }
                this.pending_delete_path = None;
                if tab == NavTab::Clips {
                    let eng = this.engine.clone();
                    cx.spawn_in(window, async move |this, cx| {
                        let recs = cx
                            .background_executor()
                            .spawn(async move {
                                eng.refresh_recordings();
                                eng.recordings()
                            })
                            .await;
                        let _ = this.update_in(cx, |this, win, cx| {
                            this.recordings = recs;
                            this.ensure_thumbnails_loaded(win, cx);
                            cx.notify();
                        });
                    })
                    .detach();
                } else if tab == NavTab::Games {
                    let eng = this.engine.clone();
                    cx.spawn_in(window, async move |this, cx| {
                        let procs = cx
                            .background_executor()
                            .spawn(async move {
                                eng.refresh_processes();
                                eng.processes()
                            })
                            .await;
                        let _ = this.update_in(cx, |this, _win, cx| {
                            this.processes = procs;
                            cx.notify();
                        });
                    })
                    .detach();
                }
                cx.notify();
            }))
            .child(div().h(px(3.)))
            .child(
                div()
                    .text_sm()
                    .map(|d| if active { d.font_semibold() } else { d.font_normal() })
                    .text_color(if active { p.text_primary } else { p.text_secondary })
                    .child(label),
            )
            .child(
                div()
                    .w(px(ind_w.max(0.0)))
                    .h(px(3.))
                    .rounded_full()
                    .bg(p.accent),
            )
    }

    /// Argus-style seamless vitals strip cell (separated by 1px subtle vertical dividers)
    fn render_metric_card(
        &self,
        dot_color: Rgba,
        label: &'static str,
        right_hint: String,
        big_value: String,
        unit: &'static str,
        detail: String,
        p: &Palette,
    ) -> Div {
        div()
            .flex_1()
            .min_w_0()
            .px_4()
            .py_3()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .child(div().size(px(6.)).rounded_full().bg(dot_color))
                            .child(
                                div()
                                    .text_xs()
                                    .font_medium()
                                    .text_color(p.text_secondary)
                                    .child(label),
                            ),
                    )
                    .child(div().text_xs().text_color(p.text_muted).child(right_hint)),
            )
            .child(
                div()
                    .flex()
                    .items_baseline()
                    .gap_1()
                    .pt_0p5()
                    .child(
                        div()
                            .text_size(px(26.))
                            .font_normal()
                            .text_color(p.text_primary)
                            .child(big_value),
                    )
                    .when(!unit.is_empty(), |el| {
                        el.child(div().text_xs().text_color(p.text_muted).child(unit))
                    }),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(p.text_muted)
                    .truncate()
                    .child(detail),
            )
    }

    /// Argus-style right-side inspector info item (colored icon tile + title + value + subtext)
    fn render_inspector_item(
        &self,
        icon: IconName,
        tint: Rgba,
        label: &'static str,
        value: String,
        sub: String,
        p: &Palette,
    ) -> Div {
        div()
            .flex()
            .items_start()
            .gap_3()
            .child(
                div()
                    .size(px(30.))
                    .rounded(px(7.))
                    .bg(Hsla::from(tint).opacity(if p.is_dark { 0.16 } else { 0.12 }))
                    .flex()
                    .items_center()
                    .justify_center()
                    .flex_shrink_0()
                    .text_color(tint)
                    .child(Icon::new(icon).size(px(15.))),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(div().text_xs().text_color(p.text_muted).child(label))
                    .child(
                        div()
                            .text_xs()
                            .font_semibold()
                            .text_color(p.text_primary)
                            .truncate()
                            .child(value),
                    )
                    .when(!sub.is_empty(), |el| {
                        el.child(
                            div()
                                .text_xs()
                                .text_color(p.text_muted)
                                .truncate()
                                .child(sub),
                        )
                    }),
            )
    }

    fn render_overview(&self, p: &Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let rec = self.snap.recording;
        let query = self.search_query(cx);
        let used_pct = if self.snap.storage.max_bytes > 0 {
            ((self.snap.storage.total_bytes as f32 / self.snap.storage.max_bytes as f32) * 100.0)
                .clamp(0.0, 100.0)
        } else {
            0.0
        };

        let total_pts = self.fps_history.len();
        let vis_win = self.fps_chart_window.clamp(6, total_pts.max(6));
        let max_pan = total_pts.saturating_sub(vis_win);
        let pan_back = self.fps_chart_pan_back.min(max_pan);
        let end_idx = total_pts.saturating_sub(pan_back);
        let start_idx = end_idx.saturating_sub(vis_win);
        let raw_slice: Vec<FpsPoint> = self
            .fps_history
            .iter()
            .skip(start_idx)
            .take(end_idx.saturating_sub(start_idx))
            .cloned()
            .collect();
        let slice_len = raw_slice.len();
        let label_step = (slice_len / 7).max(1);
        let chart_data: Vec<FpsPoint> = raw_slice
            .into_iter()
            .enumerate()
            .map(|(i, mut pt)| {
                let show = i == 0
                    || i + 1 == slice_len
                    || (i % label_step == 0 && slice_len.saturating_sub(1 + i) >= (label_step / 2).max(1));
                if !show {
                    pt.label = "".into();
                }
                pt
            })
            .collect();
        let chart_zoomed_or_panned = self.fps_chart_window != 24 || pan_back > 0;
        let fps_num = if rec {
            format!("{:.0}", self.live_fps)
        } else {
            format!("{}", self.snap.config.fps)
        };
        let res_detail = if rec {
            format!(
                "{}×{}  ·  已写 {} 帧  ·  丢帧 {}",
                self.snap.width, self.snap.height, self.snap.total_frames, self.snap.dropped_frames
            )
        } else {
            format!(
                "{}  ·  {} Mbps  ·  {}",
                self.snap.config.codec.short_name(),
                self.snap.config.bitrate_kbps / 1000,
                if self.snap.config.capture_system_audio {
                    "WASAPI 音频开"
                } else {
                    "静音"
                }
            )
        };

        let status_big = if rec {
            format_duration(self.snap.elapsed_sec)
        } else if self.snap.config.auto_record {
            "待命".to_string()
        } else {
            "手动".to_string()
        };
        let status_detail = if rec {
            if self.snap.active_game.is_empty() {
                "正在捕获主显示器".to_string()
            } else if !self.snap.match_state.is_empty() {
                format!("{} · {}", self.snap.active_game, self.snap.match_state)
            } else {
                format!("捕获目标：{}", self.snap.active_game)
            }
        } else if !self.snap.match_state.is_empty() && self.snap.match_state != "等待游戏启动" {
            self.snap.match_state.clone()
        } else {
            format!(
                "{} · 监控 {} 个游戏",
                if self.snap.config.smart_match_only {
                    "仅对局录制"
                } else {
                    "全程录制"
                },
                self.snap.config.game_watchlist.len()
            )
        };

        let filtered_clips: Vec<&RecordingItem> = self
            .recordings
            .iter()
            .filter(|r| {
                query.is_empty()
                    || r.filename.to_ascii_lowercase().contains(&query)
                    || r.game_name.to_ascii_lowercase().contains(&query)
            })
            .take(12)
            .collect();

        div()
            .flex()
            .flex_col()
            .gap_3()
            // Top Argus-style seamless 4-pane vitals strip (one unified card with 1px vertical hairlines)
            .child(
                self.card(p)
                    .overflow_hidden()
                    .flex()
                    .items_stretch()
                    .child(self.render_metric_card(
                        if rec { p.danger } else { p.success },
                        "录制状态",
                        if rec { "REC".into() } else { "IDLE".into() },
                        status_big,
                        if rec { "LIVE" } else { "" },
                        status_detail,
                        p,
                    ))
                    .child(div().w(px(1.)).bg(p.border_subtle))
                    .child(self.render_metric_card(
                        p.accent,
                        "采集帧率",
                        format!("目标 {} FPS", self.snap.config.fps),
                        fps_num,
                        "FPS",
                        res_detail,
                        p,
                    ))
                    .child(div().w(px(1.)).bg(p.border_subtle))
                    .child(self.render_metric_card(
                        p.purple,
                        "硬件编码",
                        self.snap.config.codec.short_name().into(),
                        format!("{}", self.snap.config.bitrate_kbps / 1000),
                        "Mbps",
                        "Media Foundation GPU 零拷贝".into(),
                        p,
                    ))
                    .child(div().w(px(1.)).bg(p.border_subtle))
                    .child(
                        self.render_metric_card(
                            p.amber,
                            "磁盘配额",
                            format!("{:.0}%", used_pct),
                            storage::format_bytes(self.snap.storage.total_bytes),
                            "",
                            format!(
                                "{} 个录像 · 上限 {:.0} GB",
                                self.snap.storage.file_count, self.snap.config.max_storage_gb
                            ),
                            p,
                        )
                        .child(
                            div()
                                .pt_1()
                                .child(Progress::new("ov-storage-bar").value(used_pct)),
                        ),
                    ),
            )
            // Argus-style 2-column main area: left live chart + recent recordings, right collapsible engine inspector
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap_3()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap_3()
                            // Compact Argus-style live sparkline panel
                            .child(
                                self.card(p)
                                    .px_4()
                                    .py_3()
                                    .flex()
                                    .flex_col()
                                    .gap_2()
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .gap_2()
                                                    .child(
                                                        div()
                                                            .size(px(6.))
                                                            .rounded_full()
                                                            .bg(p.accent),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_xs()
                                                            .font_semibold()
                                                            .text_color(p.text_primary)
                                                            .child("实时采集吞吐 (FPS)"),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_xs()
                                                            .text_color(p.text_muted)
                                                            .child(if pan_back > 0 {
                                                                format!("窗口 {}s · 回看 -{}s（滚轮缩放 / Shift+滚轮平移）", vis_win, pan_back)
                                                            } else {
                                                                format!("近 {}s（滚轮缩放）", vis_win)
                                                            }),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .gap_1p5()
                                                    .child(
                                                        div()
                                                            .text_xs()
                                                            .text_color(p.text_muted)
                                                            .truncate()
                                                            .child(if rec {
                                                                format!("写入：{}", self.snap.active_file)
                                                            } else {
                                                                "点击右上角「开始录制」或启动监控游戏后显示实时波形"
                                                                    .into()
                                                            }),
                                                    )
                                                    .child(
                                                        div()
                                                            .id("fps-zoom-out")
                                                            .px_1p5()
                                                            .py(px(1.))
                                                            .rounded(px(4.))
                                                            .border_1()
                                                            .border_color(p.border)
                                                            .text_xs()
                                                            .text_color(p.text_secondary)
                                                            .cursor_pointer()
                                                            .on_click(cx.listener(|this, _, _, cx| {
                                                                let max_w = this.fps_history.len().max(24).min(600);
                                                                let next = ((this.fps_chart_window as f64) * 1.35).ceil() as usize;
                                                                this.fps_chart_window = next.clamp(6, max_w);
                                                                cx.notify();
                                                            }))
                                                            .child("−"),
                                                    )
                                                    .child(
                                                        div()
                                                            .id("fps-zoom-in")
                                                            .px_1p5()
                                                            .py(px(1.))
                                                            .rounded(px(4.))
                                                            .border_1()
                                                            .border_color(p.border)
                                                            .text_xs()
                                                            .text_color(p.text_secondary)
                                                            .cursor_pointer()
                                                            .on_click(cx.listener(|this, _, _, cx| {
                                                                let next = ((this.fps_chart_window as f64) * 0.72).floor() as usize;
                                                                this.fps_chart_window = next.max(6);
                                                                cx.notify();
                                                            }))
                                                            .child("+"),
                                                    )
                                                    .when(chart_zoomed_or_panned, |row| {
                                                        row.child(
                                                            div()
                                                                .id("fps-zoom-reset")
                                                                .px_1p5()
                                                                .py(px(1.))
                                                                .rounded(px(4.))
                                                                .border_1()
                                                                .border_color(p.border)
                                                                .text_xs()
                                                                .text_color(p.accent)
                                                                .cursor_pointer()
                                                                .on_click(cx.listener(|this, _, _, cx| {
                                                                    this.fps_chart_window = 24;
                                                                    this.fps_chart_pan_back = 0;
                                                                    cx.notify();
                                                                }))
                                                                .child("重置"),
                                                        )
                                                    }),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .id("fps-telemetry-chart")
                                            .h(px(110.))
                                            .w_full()
                                            .on_scroll_wheel(cx.listener(|this, ev: &ScrollWheelEvent, _, cx| {
                                                let delta = ev.delta.pixel_delta(px(20.));
                                                let dy = f32::from(delta.y);
                                                let dx = f32::from(delta.x);
                                                let total = this.fps_history.len();
                                                if ev.modifiers.shift || (dx.abs() > dy.abs() && dx.abs() > 0.1) {
                                                    let dir = if dx.abs() > dy.abs() { dx } else { dy };
                                                    let step = (this.fps_chart_window / 5).max(1);
                                                    let max_pan = total.saturating_sub(this.fps_chart_window.min(total));
                                                    if dir > 0.0 {
                                                        this.fps_chart_pan_back = (this.fps_chart_pan_back + step).min(max_pan);
                                                    } else {
                                                        this.fps_chart_pan_back = this.fps_chart_pan_back.saturating_sub(step);
                                                    }
                                                } else if dy.abs() >= 0.1 {
                                                    let max_w = total.max(24).min(600);
                                                    let cur = this.fps_chart_window.max(6) as f64;
                                                    let next = if dy > 0.0 {
                                                        // Scroll up -> Zoom in (fewer points, finer detail)
                                                        (cur * 0.78).floor() as usize
                                                    } else {
                                                        // Scroll down -> Zoom out (more points, wider history)
                                                        (cur * 1.28).ceil() as usize
                                                    };
                                                    this.fps_chart_window = next.clamp(6, max_w);
                                                    let max_pan = total.saturating_sub(this.fps_chart_window.min(total));
                                                    this.fps_chart_pan_back = this.fps_chart_pan_back.min(max_pan);
                                                }
                                                cx.stop_propagation();
                                                cx.notify();
                                            }))
                                            .child(
                                                AreaChart::new(chart_data)
                                                    .x(|d| d.label.clone())
                                                    .y(|d| d.fps),
                                            ),
                                    ),
                            )
                            // Argus-style dense recent recordings table directly below telemetry
                            .child(
                                self.card(p)
                                    .flex()
                                    .flex_col()
                                    .child(
                                        div()
                                            .px_4()
                                            .py_2p5()
                                            .border_b_1()
                                            .border_color(p.border_subtle)
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .gap_2()
                                                    .text_color(p.text_primary)
                                                    .child(
                                                        Icon::new(IconName::GalleryVerticalEnd)
                                                            .size(px(14.)),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_sm()
                                                            .font_semibold()
                                                            .child(format!(
                                                                "{} 个录像",
                                                                self.recordings.len()
                                                            )),
                                                    ),
                                            )
                                            .child(
                                                Button::new("ov-see-all")
                                                    .ghost()
                                                    .xsmall()
                                                    .label("查看全部录像 →")
                                                    .on_click(cx.listener(|this, _, _, cx| {
                                                        this.tab = NavTab::Clips;
                                                        this.engine.refresh_recordings();
                                                        this.recordings = this.engine.recordings();
                                                        cx.notify();
                                                    })),
                                            ),
                                    )
                                    .child(self.render_clips_table_header(p))
                                    .children(self.render_clips_rows(&filtered_clips, p, cx)),
                            ),
                    )
                    // Argus-style right-side Engine Inspector Pane (toggleable via top-right PanelRight button)
                    .when(self.show_inspector, |el| {
                        let out_dir_insp = self.snap.config.output_dir.clone();
                        el.child(
                            self.card(p)
                                .w(px(286.))
                                .flex_shrink_0()
                                .p_4()
                                .flex()
                                .flex_col()
                                .gap_3p5()
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap_2()
                                                .text_color(p.text_primary)
                                                .child(
                                                    Icon::new(IconName::Inspector).size(px(16.)),
                                                )
                                                .child(
                                                    div()
                                                        .text_sm()
                                                        .font_semibold()
                                                        .child("录制引擎配置"),
                                                ),
                                        )
                                        .child(
                                            Button::new("insp-goto-settings")
                                                .ghost()
                                                .xsmall()
                                                .label("调整")
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.tab = NavTab::Settings;
                                                    cx.notify();
                                                })),
                                        ),
                                )
                                // Subtle Argus tip box
                                .child(self.render_inspector_item(
                                    IconName::Cpu,
                                    p.accent,
                                    "硬件视频编码",
                                    format!(
                                        "{} · {} Mbps · {} FPS",
                                        self.snap.config.codec.short_name(),
                                        self.snap.config.bitrate_kbps / 1000,
                                        self.snap.config.fps
                                    ),
                                    "BT.709 · 2s 关键帧 · Peak VBR".into(),
                                    p,
                                ))
                                .child(self.render_inspector_item(
                                    IconName::Mic,
                                    p.purple,
                                    "音频采集",
                                    if !self.snap.config.capture_system_audio {
                                        format!(
                                            "仅麦克风{}",
                                            if self.snap.config.capture_mic_audio {
                                                "开"
                                            } else {
                                                "关 (静音)"
                                            }
                                        )
                                    } else if self.snap.config.audio_mode == AudioCaptureMode::PerApp
                                    {
                                        format!(
                                            "指定软件声道 · 麦{}",
                                            if self.snap.config.capture_mic_audio {
                                                "开"
                                            } else {
                                                "关"
                                            }
                                        )
                                    } else {
                                        format!(
                                            "全部系统声 · 麦{}",
                                            if self.snap.config.capture_mic_audio {
                                                "开"
                                            } else {
                                                "关"
                                            }
                                        )
                                    },
                                    if self.snap.config.audio_mode == AudioCaptureMode::PerApp {
                                        let mut parts: Vec<String> = Vec::new();
                                        if self.snap.config.audio_include_active_game {
                                            parts.push("当前游戏".into());
                                        }
                                        parts.extend(
                                            self.snap.config.audio_app_whitelist.iter().cloned(),
                                        );
                                        if parts.is_empty() {
                                            "未指定软件".into()
                                        } else {
                                            parts.join(" + ")
                                        }
                                    } else {
                                        "WASAPI 48 kHz 立体声 · AAC 192 kbps".into()
                                    },
                                    p,
                                ))
                                .child(self.render_inspector_item(
                                    IconName::Bot,
                                    p.success,
                                    "自动对局检测",
                                    if !self.snap.config.auto_record {
                                        "已关闭（仅手动录制）".into()
                                    } else if self.snap.config.smart_match_only {
                                        format!(
                                            "仅对局录制 · 监控 {} 个游戏",
                                            self.snap.config.game_watchlist.len()
                                        )
                                    } else {
                                        format!(
                                            "全程录制 · 监控 {} 个游戏",
                                            self.snap.config.game_watchlist.len()
                                        )
                                    },
                                    "支持 CS2 官方 GSI / VALORANT 日志 / 彩六 / 塔科夫 / LoL".into(),
                                    p,
                                ))
                                .child(self.render_inspector_item(
                                    IconName::HardDrive,
                                    p.amber,
                                    "存储目录",
                                    out_dir_insp,
                                    format!(
                                        "已用 {} / {:.0} GB",
                                        storage::format_bytes(self.snap.storage.total_bytes),
                                        self.snap.config.max_storage_gb
                                    ),
                                    p,
                                )),
                        )
                    }),
            )
    }

    fn render_clips_table_header(&self, p: &Palette) -> impl IntoElement {
        div()
            .px_3p5()
            .py_1p5()
            .border_b_1()
            .border_color(p.border)
            .bg(p.chrome_bg)
            .flex()
            .items_center()
            .text_xs()
            .text_color(p.text_muted)
            .child(div().flex_1().child("名称"))
            .child(div().w(px(130.)).child("来源 / 游戏"))
            .child(div().w(px(72.)).child("编码"))
            .child(div().w(px(80.)).child("大小"))
            .child(div().w(px(286.)).text_right().child("操作"))
    }

    fn render_clips_rows(
        &self,
        items: &[&RecordingItem],
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        if items.is_empty() {
            return vec![
                div()
                    .py_8()
                    .text_center()
                    .text_xs()
                    .text_color(p.text_muted)
                    .child("暂无匹配的录像文件")
                    .into_any_element(),
            ];
        }

        items
            .iter()
            .enumerate()
            .map(|(idx, item)| {
                let p_play = item.path.clone();
                let p_share = item.path.clone();
                let p_upload = item.path.clone();
                let p_reveal = item.path.clone();
                let p_del = item.path.clone();
                let item_trim = (*item).clone();
                let fname = item.filename.clone();
                let row_hover = p.row_hover;
                let is_active_rec = self.snap.recording
                    && self.snap.active_file.eq_ignore_ascii_case(&item.path);

                div()
                    .id(("clip-row", idx))
                    .px_3p5()
                    .py_1p5()
                    .border_b_1()
                    .border_color(p.border_subtle)
                    .hover(move |s| s.bg(row_hover))
                    .flex()
                    .items_center()
                    .text_xs()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .truncate()
                                    .font_medium()
                                    .text_color(p.text_primary)
                                    .child(item.filename.clone()),
                            )
                            .when(is_active_rec, |el| {
                                el.child(
                                    div()
                                        .flex_shrink_0()
                                        .px_1p5()
                                        .py_0p5()
                                        .rounded(px(4.))
                                        .bg(p.danger)
                                        .text_color(rgb(0xffffff))
                                        .text_xs()
                                        .font_semibold()
                                        .child("录制中"),
                                )
                            }),
                    )
                    .child(
                        div()
                            .w(px(130.))
                            .truncate()
                            .text_color(p.text_secondary)
                            .child(item.game_name.clone()),
                    )
                    .child(
                        div()
                            .w(px(72.))
                            .flex()
                            .child(
                                div()
                                    .px_1p5()
                                    .py_0p5()
                                    .rounded(px(4.))
                                    .bg(p.pill_bg)
                                    .text_color(p.text_secondary)
                                    .child(item.codec.clone()),
                            ),
                    )
                    .child(
                        div()
                            .w(px(80.))
                            .text_color(p.text_secondary)
                            .child(storage::format_bytes(item.size_bytes)),
                    )
                    .child(if is_active_rec {
                        div()
                            .w(px(286.))
                            .flex()
                            .items_center()
                            .justify_end()
                            .gap_2()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(p.text_muted)
                                    .child("停录封装后可播放 / 剪辑"),
                            )
                            .child(
                                Button::new(("reveal-clip", idx))
                                    .ghost()
                                    .xsmall()
                                    .label("定位")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let Err(e) = storage::reveal_in_explorer(&p_reveal) {
                                            this.notice = e.into();
                                            cx.notify();
                                        }
                                    })),
                            )
                            .into_any_element()
                    } else {
                        div()
                            .w(px(286.))
                            .flex()
                            .justify_end()
                            .gap_1()
                            .child(
                                Button::new(("play-clip", idx))
                                    .ghost()
                                    .xsmall()
                                    .label("播放")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let Err(e) = storage::open_with_default_player(&p_play) {
                                            this.notice = e.into();
                                            cx.notify();
                                        }
                                    })),
                            )
                            .child(
                                Button::new(("trim-clip", idx))
                                    .ghost()
                                    .xsmall()
                                    .label("剪辑")
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.select_clip_for_trim(item_trim.clone(), window, cx);
                                    })),
                            )
                            .child(
                                Button::new(("upload-clip", idx))
                                    .ghost()
                                    .xsmall()
                                    .label("上传链接")
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.upload_clip_link(p_upload.clone(), window, cx);
                                    })),
                            )
                            .child(
                                Button::new(("share-clip", idx))
                                    .ghost()
                                    .xsmall()
                                    .label("复制文件")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.share_file(&p_share, cx);
                                    })),
                            )
                            .child(
                                Button::new(("reveal-clip", idx))
                                    .ghost()
                                    .xsmall()
                                    .label("定位")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let Err(e) = storage::reveal_in_explorer(&p_reveal) {
                                            this.notice = e.into();
                                            cx.notify();
                                        }
                                    })),
                            )
                            .child({
                                let is_confirming = self
                                    .pending_delete_path
                                    .as_deref()
                                    .map(|p| p.eq_ignore_ascii_case(&p_del))
                                    .unwrap_or(false);
                                Button::new(("del-clip", idx))
                                    .map(|b| if is_confirming { b.danger() } else { b.ghost() })
                                    .xsmall()
                                    .label(if is_confirming { "确认删除?" } else { "删除" })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if this.snap.recording
                                            && this
                                                .snap
                                                .active_file
                                                .eq_ignore_ascii_case(&p_del)
                                        {
                                            this.pending_delete_path = None;
                                            this.notice = "无法删除正在录制中的文件".into();
                                            cx.notify();
                                            return;
                                        }
                                        let confirmed = this
                                            .pending_delete_path
                                            .as_deref()
                                            .map(|p| p.eq_ignore_ascii_case(&p_del))
                                            .unwrap_or(false);
                                        if !confirmed {
                                            this.pending_delete_path = Some(p_del.clone());
                                            this.notice = format!("再次点击「确认删除?」以删除 {fname}").into();
                                            cx.notify();
                                            return;
                                        }
                                        this.pending_delete_path = None;
                                        let deleting_selected = this
                                            .selected_clip
                                            .as_ref()
                                            .map(|s| s.path == p_del)
                                            .unwrap_or(false);
                                        if deleting_selected {
                                            this.preview_gen = this.preview_gen.wrapping_add(1);
                                            this.preview_playing = false;
                                            this.preview_player = None;
                                        }
                                        match storage::delete_recording(&p_del) {
                                            Ok(()) => {
                                                if deleting_selected {
                                                    this.selected_clip = None;
                                                    this.waveform_cancel.store(true, std::sync::atomic::Ordering::Release);
                                                    this.preview_image = None;
                                                    this.clip_marks.clear();
                                                    this.clip_waveform = Arc::new(Vec::new());
                                                    this.waveform_loading = false;
                                                    this.stitch_segments.clear();
                                                    this.last_share_url = None;
                                                }
                                                this.engine.refresh_recordings();
                                                this.recordings = this.engine.recordings();
                                                this.snap = this.engine.snapshot();
                                                this.notice = format!("已删除 {fname}").into();
                                            }
                                            Err(e) => {
                                                this.notice = e.into();
                                            }
                                        }
                                        cx.notify();
                                    }))
                            })
                            .into_any_element()
                    })
                    .into_any_element()
            })
            .collect()
    }

    fn library_clip_click(
        &mut self,
        path: &str,
        click_count: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let recording = self.snap.recording && self.snap.active_file.eq_ignore_ascii_case(path);
        if self.bulk_mode {
            if !recording {
                self.toggle_bulk(path, cx);
            }
            return;
        }

        // The second click must still target the same file, even after a library refresh.
        if self.inspected_clip_path.as_deref() != Some(path) || self.inspected_cloud_id.is_some() {
            self.inspected_clip_path = Some(path.to_owned());
            self.inspected_cloud_id = None;
            self.inspector_anim_gen = self.inspector_anim_gen.wrapping_add(1);
            cx.notify();
        } else if click_count == 2 && !recording {
            if let Some(item) = self.recordings.iter().find(|r| r.path == path).cloned() {
                self.select_clip_for_trim(item, window, cx);
            }
        }
    }

    fn render_unified_clips_rows(
        &self,
        entries: &[LibraryEntry<'_>],
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        if entries.is_empty() {
            return vec![
                div()
                    .py_8()
                    .text_center()
                    .text_xs()
                    .text_color(p.text_muted)
                    .child("暂无匹配的录像文件")
                    .into_any_element(),
            ];
        }

        entries
            .iter()
            .enumerate()
            .map(|(idx, entry)| match entry {
                LibraryEntry::Local { rec, in_cloud } => {
                    let p_play = rec.path.clone();
                    let p_share = rec.path.clone();
                    let p_upload = rec.path.clone();
                    let p_reveal = rec.path.clone();
                    let p_del = rec.path.clone();
                    let path_sel = rec.path.clone();
                    let item_trim = (*rec).clone();
                    let fname = rec.filename.clone();
                    let row_hover = p.row_hover;
                    let is_active_rec = self.snap.recording
                        && self.snap.active_file.eq_ignore_ascii_case(&rec.path);
                    let in_cloud = *in_cloud;

                    div()
                        .id(("uclip-row", idx))
                        .px_3p5()
                        .py_1p5()
                        .border_b_1()
                        .border_color(p.border_subtle)
                        .cursor_pointer()
                        .hover(move |s| s.bg(row_hover))
                        .flex()
                        .items_center()
                        .text_xs()
                        .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                            this.library_clip_click(&path_sel, event.click_count(), window, cx);
                        }))
                        .when(self.bulk_mode, |d| d.child(self.bulk_pick(rec, idx, cx)))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(
                                    div()
                                        .truncate()
                                        .font_medium()
                                        .text_color(p.text_primary)
                                        .child(rec.filename.clone()),
                                )
                                .when(in_cloud, |el| {
                                    el.child(
                                        div()
                                            .flex_shrink_0()
                                            .px_1p5()
                                            .py_0p5()
                                            .rounded(px(4.))
                                            .bg(rgb(0x0284c7))
                                            .flex()
                                            .items_center()
                                            .gap_1()
                                            .text_color(rgb(0xffffff))
                                            .text_size(px(10.))
                                            .font_semibold()
                                            .child(Icon::new(IconName::Globe).size(px(10.)))
                                            .child("云盘"),
                                    )
                                })
                                .when(is_active_rec, |el| {
                                    el.child(
                                        div()
                                            .flex_shrink_0()
                                            .px_1p5()
                                            .py_0p5()
                                            .rounded(px(4.))
                                            .bg(p.danger)
                                            .text_color(rgb(0xffffff))
                                            .text_xs()
                                            .font_semibold()
                                            .child("录制中"),
                                    )
                                }),
                        )
                        .child(
                            div()
                                .w(px(130.))
                                .truncate()
                                .text_color(p.text_secondary)
                                .child(rec.game_name.clone()),
                        )
                        .child(
                            div()
                                .w(px(72.))
                                .flex()
                                .child(
                                    div()
                                        .px_1p5()
                                        .py_0p5()
                                        .rounded(px(4.))
                                        .bg(p.pill_bg)
                                        .text_color(p.text_secondary)
                                        .child(rec.codec.clone()),
                                ),
                        )
                        .child(
                            div()
                                .w(px(80.))
                                .text_color(p.text_secondary)
                                .child(storage::format_bytes(rec.size_bytes)),
                        )
                        .child(if is_active_rec {
                            div()
                                .w(px(286.))
                                .flex()
                                .items_center()
                                .justify_end()
                                .gap_2()
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(p.text_muted)
                                        .child("停录封装后可播放 / 剪辑"),
                                )
                                .child(
                                    Button::new(("ureveal-clip", idx))
                                        .ghost()
                                        .xsmall()
                                        .label("定位")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            if let Err(e) = storage::reveal_in_explorer(&p_reveal) {
                                                this.notice = e.into();
                                                cx.notify();
                                            }
                                        })),
                                )
                                .into_any_element()
                        } else {
                            div()
                                .w(px(286.))
                                .flex()
                                .justify_end()
                                .gap_1()
                                .child(
                                    Button::new(("uplay-clip", idx))
                                        .ghost()
                                        .xsmall()
                                        .label("播放")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            if let Err(e) =
                                                storage::open_with_default_player(&p_play)
                                            {
                                                this.notice = e.into();
                                                cx.notify();
                                            }
                                        })),
                                )
                                .child(
                                    Button::new(("utrim-clip", idx))
                                        .ghost()
                                        .xsmall()
                                        .label("剪辑")
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            cx.stop_propagation();
                                            this.select_clip_for_trim(
                                                item_trim.clone(),
                                                window,
                                                cx,
                                            );
                                        })),
                                )
                                .child(
                                    Button::new(("uupload-clip", idx))
                                        .ghost()
                                        .xsmall()
                                        .label("上传链接")
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            cx.stop_propagation();
                                            this.upload_clip_link(p_upload.clone(), window, cx);
                                        })),
                                )
                                .child(
                                    Button::new(("ushare-clip", idx))
                                        .ghost()
                                        .xsmall()
                                        .label("复制文件")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            this.share_file(&p_share, cx);
                                        })),
                                )
                                .child(
                                    Button::new(("ureveal-clip", idx))
                                        .ghost()
                                        .xsmall()
                                        .label("定位")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            if let Err(e) = storage::reveal_in_explorer(&p_reveal) {
                                                this.notice = e.into();
                                                cx.notify();
                                            }
                                        })),
                                )
                                .child({
                                    let is_confirming = self
                                        .pending_delete_path
                                        .as_deref()
                                        .map(|p| p.eq_ignore_ascii_case(&p_del))
                                        .unwrap_or(false);
                                    Button::new(("udel-clip", idx))
                                        .map(|b| if is_confirming { b.danger() } else { b.ghost() })
                                        .xsmall()
                                        .label(if is_confirming { "确认删除?" } else { "删除" })
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            if this.snap.recording
                                                && this
                                                    .snap
                                                    .active_file
                                                    .eq_ignore_ascii_case(&p_del)
                                            {
                                                this.pending_delete_path = None;
                                                this.notice = "无法删除正在录制中的文件".into();
                                                cx.notify();
                                                return;
                                            }
                                            let confirmed = this
                                                .pending_delete_path
                                                .as_deref()
                                                .map(|p| p.eq_ignore_ascii_case(&p_del))
                                                .unwrap_or(false);
                                            if !confirmed {
                                                this.pending_delete_path = Some(p_del.clone());
                                                this.notice = format!(
                                                    "再次点击「确认删除?」以删除 {fname}"
                                                )
                                                .into();
                                                cx.notify();
                                                return;
                                            }
                                            this.pending_delete_path = None;
                                            let deleting_selected = this
                                                .selected_clip
                                                .as_ref()
                                                .map(|s| s.path == p_del)
                                                .unwrap_or(false);
                                            if deleting_selected {
                                                this.preview_gen =
                                                    this.preview_gen.wrapping_add(1);
                                                this.preview_playing = false;
                                                this.preview_player = None;
                                            }
                                            match storage::delete_recording(&p_del) {
                                                Ok(()) => {
                                                    if deleting_selected {
                                                        this.selected_clip = None;
                                                        this.waveform_cancel.store(true, std::sync::atomic::Ordering::Release);
                                                        this.preview_image = None;
                                                        this.clip_marks.clear();
                                                        this.clip_waveform = Arc::new(Vec::new());
                                                        this.waveform_loading = false;
                                                        this.stitch_segments.clear();
                                                        this.last_share_url = None;
                                                    }
                                                    this.engine.refresh_recordings();
                                                    this.recordings = this.engine.recordings();
                                                    this.snap = this.engine.snapshot();
                                                    this.notice = format!("已删除 {fname}").into();
                                                }
                                                Err(e) => {
                                                    this.notice = e.into();
                                                }
                                            }
                                            cx.notify();
                                        }))
                                })
                                .into_any_element()
                        })
                        .into_any_element()
                }
                LibraryEntry::CloudOnly {
                    cv,
                    game_name,
                    codec,
                    ..
                } => {
                    let row_hover = p.row_hover;
                    let id_sel = cv.id.clone();
                    let cv_trim = (*cv).clone();
                    let url_open = cv.share_url.clone();
                    let url_copy = cv.share_url.clone();
                    let is_dl = self.cloud_downloading_id.as_deref() == Some(cv.id.as_str());

                    div()
                        .id(("uclip-cloud-row", idx))
                        .px_3p5()
                        .py_1p5()
                        .border_b_1()
                        .border_color(p.border_subtle)
                        .cursor_pointer()
                        .hover(move |s| s.bg(row_hover))
                        .flex()
                        .items_center()
                        .text_xs()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if this.inspected_cloud_id.as_deref() != Some(id_sel.as_str())
                                || this.inspected_clip_path.is_some()
                            {
                                this.inspected_cloud_id = Some(id_sel.clone());
                                this.inspected_clip_path = None;
                                this.inspector_anim_gen =
                                    this.inspector_anim_gen.wrapping_add(1);
                                cx.notify();
                            }
                        }))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(
                                    div()
                                        .truncate()
                                        .font_medium()
                                        .text_color(p.text_primary)
                                        .child(cv.name.clone()),
                                )
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .px_1p5()
                                        .py_0p5()
                                        .rounded(px(4.))
                                        .bg(rgb(0x0284c7))
                                        .flex()
                                        .items_center()
                                        .gap_1()
                                        .text_color(rgb(0xffffff))
                                        .text_size(px(10.))
                                        .font_semibold()
                                        .child(Icon::new(IconName::Globe).size(px(10.)))
                                        .child("云盘"),
                                ),
                        )
                        .child(
                            div()
                                .w(px(130.))
                                .truncate()
                                .text_color(p.text_secondary)
                                .child(game_name.clone()),
                        )
                        .child(
                            div()
                                .w(px(72.))
                                .flex()
                                .child(
                                    div()
                                        .px_1p5()
                                        .py_0p5()
                                        .rounded(px(4.))
                                        .bg(p.pill_bg)
                                        .text_color(p.text_secondary)
                                        .child(codec.clone()),
                                ),
                        )
                        .child(
                            div()
                                .w(px(80.))
                                .text_color(p.text_secondary)
                                .child(storage::format_bytes(cv.size_bytes)),
                        )
                        .child(
                            div()
                                .w(px(286.))
                                .flex()
                                .justify_end()
                                .gap_1()
                                .child(
                                    Button::new(("uc-trim", idx))
                                        .primary()
                                        .xsmall()
                                        .label(if is_dl { "下载中..." } else { "下载剪辑" })
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            cx.stop_propagation();
                                            this.download_and_trim_cloud_video(
                                                cv_trim.clone(),
                                                window,
                                                cx,
                                            );
                                        })),
                                )
                                .child(
                                    Button::new(("uc-open", idx))
                                        .ghost()
                                        .xsmall()
                                        .label("在线观看")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            if let Err(e) =
                                                storage::open_with_default_player(&url_open)
                                            {
                                                this.notice = e.into();
                                                cx.notify();
                                            }
                                        })),
                                )
                                .child(
                                    Button::new(("uc-copy", idx))
                                        .ghost()
                                        .xsmall()
                                        .label("复制链接")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            let _ = uploader::copy_text_to_clipboard(&url_copy);
                                            this.show_toast(
                                                format!("已复制云盘分享链接：{url_copy}"),
                                                false,
                                                cx,
                                            );
                                        })),
                                ),
                        )
                        .into_any_element()
                }
            })
            .collect()
    }

    fn render_clips(
        &self,
        viewport: Size<Pixels>,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let query = self.search_query(cx);
        let out_dir = self.snap.config.output_dir.clone();

        // Map parent original filename (lowercase) -> child trimmed clips
        let mut children_by_parent: HashMap<String, Vec<&RecordingItem>> = HashMap::new();
        let mut local_names: HashSet<String> = HashSet::with_capacity(self.recordings.len());
        let mut originals_count = 0usize;
        let mut subclips_count = 0usize;
        let mut favorites_count = 0usize;
        for r in &self.recordings {
            local_names.insert(r.filename.to_ascii_lowercase());
            if r.is_favorite {
                favorites_count += 1;
            }
            if r.is_clip {
                subclips_count += 1;
                if let Some(ref pf) = r.parent_filename {
                    children_by_parent
                        .entry(pf.to_ascii_lowercase())
                        .or_default()
                        .push(r);
                }
            } else {
                originals_count += 1;
            }
        }

        let cloud_names: HashSet<String> = self
            .cloud_videos
            .iter()
            .map(|cv| cv.name.to_ascii_lowercase())
            .collect();
        let uploaded_set = storage::load_uploaded_set();

        // Parse cloud-only videos (those no longer on local disk) so they seamlessly appear
        // alongside local originals/sub-clips/favorites with a clear "云盘" badge.
        let mut cloud_only_parsed: Vec<(&CloudVideoItem, String, String, bool, Option<String>, i64)> =
            Vec::new();
        for cv in &self.cloud_videos {
            if local_names.contains(&cv.name.to_ascii_lowercase()) {
                continue;
            }
            let (game_name, codec, is_clip, _, clip_range_label) =
                storage::parse_filename_meta(&cv.name);
            let sort_unix = parse_cloud_timestamp_unix(&cv.name, &cv.created_time);
            if cv.is_favorite {
                favorites_count += 1;
            }
            if is_clip {
                subclips_count += 1;
            } else {
                originals_count += 1;
            }
            cloud_only_parsed.push((cv, game_name, codec, is_clip, clip_range_label, sort_unix));
        }

        // Collect unique game categories within current scope (local + cloud-only)
        let mut game_counts: Vec<(String, usize)> = Vec::new();
        for r in &self.recordings {
            let in_scope = match self.clips_scope {
                ClipsScope::Originals => !r.is_clip,
                ClipsScope::SubClips => r.is_clip,
                ClipsScope::Favorites => r.is_favorite,
                ClipsScope::Cloud => false,
            };
            if !in_scope {
                continue;
            }
            if let Some(entry) = game_counts.iter_mut().find(|(g, _)| g == &r.game_name) {
                entry.1 += 1;
            } else {
                game_counts.push((r.game_name.clone(), 1));
            }
        }
        for (cv, game_name, _, is_clip, _, _) in &cloud_only_parsed {
            let in_scope = match self.clips_scope {
                ClipsScope::Originals => !*is_clip,
                ClipsScope::SubClips => *is_clip,
                ClipsScope::Favorites => cv.is_favorite,
                ClipsScope::Cloud => false,
            };
            if !in_scope {
                continue;
            }
            if let Some(entry) = game_counts.iter_mut().find(|(g, _)| g == game_name) {
                entry.1 += 1;
            } else {
                game_counts.push((game_name.clone(), 1));
            }
        }

        let local_query = self.input_clips_search.read(cx).value().trim().to_ascii_lowercase();
        let active_query = if !local_query.is_empty() {
            local_query.as_str()
        } else {
            query.as_str()
        };
        let now_unix = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);

        let mut scope_total: usize = 0;
        let mut filtered: Vec<LibraryEntry<'_>> = Vec::new();

        for r in &self.recordings {
            let match_scope = match self.clips_scope {
                ClipsScope::Originals => !r.is_clip,
                ClipsScope::SubClips => r.is_clip,
                ClipsScope::Favorites => r.is_favorite,
                ClipsScope::Cloud => false,
            };
            if !match_scope {
                continue;
            }
            scope_total += 1;
            let fname_lc = r.filename.to_ascii_lowercase();
            let in_cloud = cloud_names.contains(&fname_lc) || uploaded_set.contains(&fname_lc);
            let match_game = self
                .clips_game_filter
                .as_deref()
                .map(|g| r.game_name == g)
                .unwrap_or(true);
            let age_secs = now_unix.saturating_sub(r.modified_unix.max(0) as u64);
            let match_date = match self.clips_date_filter {
                DateFilter::All => true,
                DateFilter::Today => age_secs <= 24 * 3600,
                DateFilter::Last7Days => age_secs <= 7 * 24 * 3600,
                DateFilter::Last30Days => age_secs <= 30 * 24 * 3600,
            };
            let match_hl = !self.clips_only_highlights
                || self.marks_badge_cache.get(&r.path).copied().unwrap_or(0) > 0;
            let match_up = !self.clips_only_uploaded || in_cloud;
            let match_q = if active_query.is_empty() {
                true
            } else {
                let date_short = format_unix_short(r.modified_unix).to_ascii_lowercase();
                fname_lc.contains(active_query)
                    || r.game_name.to_ascii_lowercase().contains(active_query)
                    || r.codec.to_ascii_lowercase().contains(active_query)
                    || date_short.contains(active_query)
                    || (in_cloud && ("云盘".contains(active_query) || "cloud".contains(active_query)))
            };
            if match_game && match_date && match_hl && match_up && match_q {
                filtered.push(LibraryEntry::Local { rec: r, in_cloud });
            }
        }

        for (cv, game_name, codec, is_clip, clip_range_label, sort_unix) in cloud_only_parsed {
            let match_scope = match self.clips_scope {
                ClipsScope::Originals => !is_clip,
                ClipsScope::SubClips => is_clip,
                ClipsScope::Favorites => cv.is_favorite,
                ClipsScope::Cloud => false,
            };
            if !match_scope {
                continue;
            }
            scope_total += 1;
            let match_game = self
                .clips_game_filter
                .as_deref()
                .map(|g| game_name == g)
                .unwrap_or(true);
            let age_secs = now_unix.saturating_sub(sort_unix.max(0) as u64);
            let match_date = match self.clips_date_filter {
                DateFilter::All => true,
                DateFilter::Today => sort_unix > 0 && age_secs <= 24 * 3600,
                DateFilter::Last7Days => sort_unix > 0 && age_secs <= 7 * 24 * 3600,
                DateFilter::Last30Days => sort_unix > 0 && age_secs <= 30 * 24 * 3600,
            };
            let match_hl = !self.clips_only_highlights;
            let match_up = true; // Cloud-only items are always in cloud
            let match_q = if active_query.is_empty() {
                true
            } else {
                let date_short = if sort_unix > 0 {
                    format_unix_short(sort_unix).to_ascii_lowercase()
                } else {
                    cv.created_time.to_ascii_lowercase()
                };
                cv.name.to_ascii_lowercase().contains(active_query)
                    || game_name.to_ascii_lowercase().contains(active_query)
                    || codec.to_ascii_lowercase().contains(active_query)
                    || date_short.contains(active_query)
                    || "云盘".contains(active_query)
                    || "cloud".contains(active_query)
            };
            if match_game && match_date && match_hl && match_up && match_q {
                filtered.push(LibraryEntry::CloudOnly {
                    cv,
                    game_name,
                    codec,
                    clip_range_label,
                    sort_unix,
                });
            }
        }

        match self.clips_sort {
            ClipSort::Newest => filtered.sort_by(|a, b| b.sort_unix().cmp(&a.sort_unix())),
            ClipSort::Oldest => filtered.sort_by(|a, b| a.sort_unix().cmp(&b.sort_unix())),
            ClipSort::Largest => filtered.sort_by(|a, b| b.size_bytes().cmp(&a.size_bytes())),
            ClipSort::MostKills => filtered.sort_by(|a, b| {
                let ka = match a {
                    LibraryEntry::Local { rec, .. } => {
                        self.marks_badge_cache.get(&rec.path).copied().unwrap_or(0)
                    }
                    LibraryEntry::CloudOnly { .. } => 0,
                };
                let kb = match b {
                    LibraryEntry::Local { rec, .. } => {
                        self.marks_badge_cache.get(&rec.path).copied().unwrap_or(0)
                    }
                    LibraryEntry::CloudOnly { .. } => 0,
                };
                kb.cmp(&ka).then_with(|| b.sort_unix().cmp(&a.sort_unix()))
            }),
        }

        // Pair saved R6 highlights with their original after sorting/filtering.
        let paired=self.clips_scope==ClipsScope::Originals && self.studio.mode>0;
        if paired {
            let mut pairs=Vec::with_capacity(filtered.len());
            for e in filtered.drain(..){
                let children=match &e{
                    LibraryEntry::Local{rec,..}=>children_by_parent.get(&rec.filename.to_ascii_lowercase()),
                    _=>None
                };
                pairs.push(e);
                if let Some(items)=children{
                    for &rec in items.iter().filter(|x|crate::studio::tagged(&x.filename)){
                        let name=rec.filename.to_ascii_lowercase();
                        pairs.push(LibraryEntry::Local{rec,in_cloud:cloud_names.contains(&name)||uploaded_set.contains(&name)});
                    }
                }
            }
            filtered=pairs;
        }
        let has_active_filter = self.clips_game_filter.is_some()
            || self.clips_date_filter != DateFilter::All
            || self.clips_only_highlights
            || self.clips_only_uploaded
            || self.clips_sort != ClipSort::Newest
            || !local_query.is_empty();

        // Pick inspected item for right-side Arke preview inspector (local clip, child clip, or cloud-only video)
        let inspected: Option<InspectedItem<'_>> = if let Some(cid) =
            self.inspected_cloud_id.as_deref()
        {
            filtered
                .iter()
                .find_map(|e| match e {
                    LibraryEntry::CloudOnly { cv, .. } if cv.id == cid => {
                        Some(InspectedItem::Cloud(*cv))
                    }
                    _ => None,
                })
                .or_else(|| {
                    filtered.first().map(|e| match e {
                        LibraryEntry::Local { rec, .. } => InspectedItem::Local(*rec),
                        LibraryEntry::CloudOnly { cv, .. } => InspectedItem::Cloud(*cv),
                    })
                })
        } else {
            self.inspected_clip_path
                .as_deref()
                .and_then(|path| self.recordings.iter().find(|r| r.path == path))
                .filter(|r| {
                    filtered.iter().any(|e| match e {
                        LibraryEntry::Local { rec, .. } => rec.path == r.path,
                        LibraryEntry::CloudOnly { .. } => false,
                    }) || (r.is_clip && self.clips_scope == ClipsScope::Originals)
                })
                .map(InspectedItem::Local)
                .or_else(|| {
                    filtered.first().map(|e| match e {
                        LibraryEntry::Local { rec, .. } => InspectedItem::Local(*rec),
                        LibraryEntry::CloudOnly { cv, .. } => InspectedItem::Cloud(*cv),
                    })
                })
        };

        let show_side_inspector = self.selected_clip.is_none() && inspected.is_some();
        let win_w = f32::from(viewport.width).max(900.0);
        // Subtract 76px left icon rail + 40px horizontal padding + (320px inspector + 16px gap when open)
        let grid_area_w = if show_side_inspector {
            (win_w - 452.0).max(460.0)
        } else {
            (win_w - 116.0).max(520.0)
        };
        let cols = ((grid_area_w + 12.0) / 292.0).floor().clamp(2.0, 6.0) as usize;
        let mut slots=Vec::new();
        for (i,entry) in filtered.iter().enumerate(){
            if paired && slots.len()%cols==cols-1 && matches!(entry,LibraryEntry::Local{rec,..} if !rec.is_clip)
               && matches!(filtered.get(i+1),Some(LibraryEntry::Local{rec,..}) if crate::studio::tagged(&rec.filename)){slots.push(None);}
            slots.push(Some((i,entry)));
        }
        let card_w = ((grid_area_w - ((cols as f32 - 1.0) * 12.0)) / cols as f32)
            .floor()
            .max(200.0);
        let thumb_h = (card_w * 9.0 / 16.0).floor().clamp(118.0, 240.0);

        let used_pct = if self.snap.storage.max_bytes > 0 {
            ((self.snap.storage.total_bytes as f32 / self.snap.storage.max_bytes as f32) * 100.0)
                .clamp(0.0, 100.0)
        } else {
            0.0
        };

        // Insights Capture style full-bleed edge-to-edge Cinema Theater when a clip is open
        if let Some(ref clip) = self.selected_clip {
            return EffectTransition::new(Duration::from_millis(160))
                .ease(ease_out_cubic)
                .fade(0.0, 1.0)
                .apply(
                    div()
                        .relative()
                        .flex_1()
                        .min_h_0()
                        .h_full()
                        .w_full()
                        .flex()
                        .flex_col()
                        .child(self.render_trim_share_panel(clip, viewport, p, cx)),
                    ("trim-panel-anim", self.preview_gen),
                )
                .into_any_element();
        }

        div()
            .flex_1()
            .min_h_0()
            .w_full()
            .flex()
            .flex_col()
            .gap_3()
            .when(self.clips_scope!=ClipsScope::Cloud, |d|d.child(self.studio_bar(p,cx)))
            // Arke-style Library Filter & View Toolbar (pinned above scroll area)
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    // Left: Scope switcher (Originals | Sub-Clips | Favorites) + Game filter pills
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .child(
                                self.segmented_track(p)
                                    .child(
                                        self.seg_opt(
                                            "scope-orig",
                                            format!("原片 ({originals_count})"),
                                            self.clips_scope == ClipsScope::Originals,
                                            p,
                                        )
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.clips_scope = ClipsScope::Originals;
                                            this.clips_game_filter = None;
                                            cx.notify();
                                        })),
                                    )
                                    .child(
                                        self.seg_opt(
                                            "scope-clips",
                                            format!("子剪辑 ({subclips_count})"),
                                            self.clips_scope == ClipsScope::SubClips,
                                            p,
                                        )
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.clips_scope = ClipsScope::SubClips;
                                            this.clips_game_filter = None;
                                            cx.notify();
                                        })),
                                    )
                                    .child(
                                        self.seg_opt(
                                            "scope-favs",
                                            format!("★ 已收藏 ({favorites_count})"),
                                            self.clips_scope == ClipsScope::Favorites,
                                            p,
                                        )
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.clips_scope = ClipsScope::Favorites;
                                            this.clips_game_filter = None;
                                            cx.notify();
                                        })),
                                    )
                                    .child(
                                        self.seg_opt(
                                            "scope-cloud",
                                            if self.cloud_videos.is_empty() {
                                                "云盘".to_string()
                                            } else {
                                                format!("云盘 ({})", self.cloud_videos.len())
                                            },
                                            self.clips_scope == ClipsScope::Cloud,
                                            p,
                                        )
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.clips_scope = ClipsScope::Cloud;
                                            this.clips_game_filter = None;
                                            if this.cloud_backend_ready() {
                                                this.refresh_cloud_videos(window, cx);
                                            }
                                            cx.notify();
                                        })),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap_1p5()
                                    .child({
                                        let active = self.clips_game_filter.is_none();
                                        self.filter_pill("filter-all", "全部游戏", active, p)
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.clips_game_filter = None;
                                                cx.notify();
                                            }))
                                    })
                                    .children(game_counts.into_iter().enumerate().map(
                                        |(gi, (gname, cnt))| {
                                            let active = self.clips_game_filter.as_deref()
                                                == Some(gname.as_str());
                                            let g_click = gname.clone();
                                            self.filter_pill(
                                                ("filter-game", gi),
                                                format!("{gname} ({cnt})"),
                                                active,
                                                p,
                                            )
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.clips_game_filter = Some(g_click.clone());
                                                cx.notify();
                                            }))
                                        },
                                    )),
                            ),
                    )
                    // Right: Storage pill + View switcher (Gallery | List) + Refresh / Folder
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .px_2p5()
                                    .py_1()
                                    .rounded(px(6.))
                                    .bg(p.card_bg)
                                    .border_1()
                                    .border_color(p.border_subtle)
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        Icon::new(IconName::HardDrive)
                                            .size(px(12.))
                                            .text_color(p.amber),
                                    )
                                    .child(div().text_xs().text_color(p.text_secondary).child(
                                        format!(
                                            "{} / {:.0} GB ({:.0}%)",
                                            storage::format_bytes(self.snap.storage.total_bytes),
                                            self.snap.config.max_storage_gb,
                                            used_pct
                                        ),
                                    )),
                            )
                            .child(
                                self.segmented_track(p)
                                    .child(
                                        self.seg_opt("view-grid", "画廊", self.clips_view_grid, p)
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.clips_view_grid = true;
                                                this.ensure_thumbnails_loaded(window, cx);
                                                cx.notify();
                                            })),
                                    )
                                    .child(
                                        self.seg_opt("view-list", "列表", !self.clips_view_grid, p)
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.clips_view_grid = false;
                                                cx.notify();
                                            })),
                                    ),
                            )
                            .child(
                                Button::new("clips-refresh")
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::RefreshCw)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.engine.refresh_recordings();
                                        this.recordings = this.engine.recordings();
                                        this.snap = this.engine.snapshot();
                                        this.ensure_thumbnails_loaded(window, cx);
                                        if this.cloud_backend_ready() {
                                            this.refresh_cloud_videos(window, cx);
                                        }
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("clips-folder")
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::FolderOpen)
                                    .label("目录")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let Err(e) = storage::reveal_in_explorer(&out_dir) {
                                            this.notice = e.into();
                                            cx.notify();
                                        }
                                    })),
                            ),
                    ),
            )
            // Secondary Filter & Search Toolbar (pinned above scroll area)
            .child(
                div()
                    .flex_shrink_0()
                    .w_full()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    // Left: Inline Search + Date Range + Quick Tag Filters
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .w(px(235.))
                                    .child(Input::new(&self.input_clips_search).small()),
                            )
                            .when(self.clips_scope != ClipsScope::Cloud, |d| {
                                d.child(
                                    self.segmented_track(p)
                                        .child(
                                            self.seg_opt(
                                                "df-all",
                                                "全部日期",
                                                self.clips_date_filter == DateFilter::All,
                                                p,
                                            )
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.clips_date_filter = DateFilter::All;
                                                cx.notify();
                                            })),
                                        )
                                        .child(
                                            self.seg_opt(
                                                "df-today",
                                                "今天",
                                                self.clips_date_filter == DateFilter::Today,
                                                p,
                                            )
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.clips_date_filter = DateFilter::Today;
                                                cx.notify();
                                            })),
                                        )
                                        .child(
                                            self.seg_opt(
                                                "df-7d",
                                                "近7天",
                                                self.clips_date_filter == DateFilter::Last7Days,
                                                p,
                                            )
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.clips_date_filter = DateFilter::Last7Days;
                                                cx.notify();
                                            })),
                                        )
                                        .child(
                                            self.seg_opt(
                                                "df-30d",
                                                "近30天",
                                                self.clips_date_filter == DateFilter::Last30Days,
                                                p,
                                            )
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.clips_date_filter = DateFilter::Last30Days;
                                                cx.notify();
                                            })),
                                        ),
                                )
                                .child(
                                    self.filter_pill(
                                        "flt-highlights",
                                        "仅有高光",
                                        self.clips_only_highlights,
                                        p,
                                    )
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.clips_only_highlights = !this.clips_only_highlights;
                                        cx.notify();
                                    })),
                                )
                                .child(
                                    self.filter_pill(
                                        "flt-uploaded",
                                        "已传云盘",
                                        self.clips_only_uploaded,
                                        p,
                                    )
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.clips_only_uploaded = !this.clips_only_uploaded;
                                        cx.notify();
                                    })),
                                )
                            }),
                    )
                    // Right: Sort Segmented Bar + Match Count + Reset
                    .when(self.clips_scope != ClipsScope::Cloud, |d| {
                        d.child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(
                                    self.segmented_track(p)
                                        .child(
                                            self.seg_opt(
                                                "sort-new",
                                                "最新",
                                                self.clips_sort == ClipSort::Newest,
                                                p,
                                            )
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.clips_sort = ClipSort::Newest;
                                                cx.notify();
                                            })),
                                        )
                                        .child(
                                            self.seg_opt(
                                                "sort-old",
                                                "最旧",
                                                self.clips_sort == ClipSort::Oldest,
                                                p,
                                            )
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.clips_sort = ClipSort::Oldest;
                                                cx.notify();
                                            })),
                                        )
                                        .child(
                                            self.seg_opt(
                                                "sort-size",
                                                "体积",
                                                self.clips_sort == ClipSort::Largest,
                                                p,
                                            )
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.clips_sort = ClipSort::Largest;
                                                cx.notify();
                                            })),
                                        )
                                        .child(
                                            self.seg_opt(
                                                "sort-kills",
                                                "击杀",
                                                self.clips_sort == ClipSort::MostKills,
                                                p,
                                            )
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.clips_sort = ClipSort::MostKills;
                                                cx.notify();
                                            })),
                                        ),
                                )
                                .when(has_active_filter, |d| {
                                    d.child(
                                        div()
                                            .text_xs()
                                            .text_color(p.text_muted)
                                            .child(format!(
                                                "命中 {} / {}",
                                                filtered.len(),
                                                scope_total
                                            )),
                                    )
                                    .child(
                                        Button::new("btn-reset-clip-filters")
                                            .ghost()
                                            .xsmall()
                                            .label("重置")
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.clips_game_filter = None;
                                                this.clips_date_filter = DateFilter::All;
                                                this.clips_only_highlights = false;
                                                this.clips_only_uploaded = false;
                                                this.clips_sort = ClipSort::Newest;
                                                this.input_clips_search.update(cx, |s, cx| {
                                                    s.set_value("", window, cx);
                                                });
                                                cx.notify();
                                            })),
                                    )
                                }),
                        )
                    }),
            )
            .when(self.clips_scope != ClipsScope::Cloud, |d| d.child(self.bulk_bar(&filtered,cx)))
            // Main 2-column Arke Explorer layout: independent scroll for left gallery/list and pinned right inspector
            .child(if self.clips_scope == ClipsScope::Cloud {
                self.render_cloud_library_body(active_query, p, cx)
                    .into_any_element()
            } else {
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .flex()
                    .items_stretch()
                    .gap_3()
                    .child(
                        div()
                            .id(("clips-list-scroll", self.clips_scope as usize))
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .h_full()
                            .overflow_y_scroll()
                            .pr_1()
                            .child(if filtered.is_empty() {
                                self.card(p)
                                    .p_8()
                                    .flex()
                                    .flex_col()
                                    .items_center()
                                    .justify_center()
                                    .gap_2()
                                    .child(
                                        Icon::new(IconName::GalleryVerticalEnd)
                                            .size(px(28.))
                                            .text_color(p.text_muted),
                                    )
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_medium()
                                            .text_color(p.text_secondary)
                                            .child("暂无匹配的录像文件"),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(p.text_muted)
                                            .child("启动监控中的游戏进入对局，或点右上角「开始录制」即可自动生成"),
                                    )
                                    .into_any_element()
                            } else if self.clips_view_grid {
                                // Responsive Cinema Thumbnail Gallery Grid (true equal-width CSS Grid, zero trailing gap)
                                div()
                                    .w_full()
                                    .grid()
                                    .grid_cols(cols as u16)
                                    .gap_3()
                                    .children(slots.into_iter().map(|slot| {
                                       let Some((idx,entry))=slot else{return div().into_any_element()};
                                       match entry {
                                        LibraryEntry::Local { rec: item, in_cloud } => {
                                        let in_cloud = *in_cloud;
                                        let is_selected = matches!(
                                            inspected,
                                            Some(InspectedItem::Local(ins)) if ins.path == item.path
                                        );
                                        let is_active_rec = self.snap.recording
                                            && self
                                                .snap
                                                .active_file
                                                .eq_ignore_ascii_case(&item.path);
                                        let thumb = self
                                            .thumb_cache
                                            .get(&item.path)
                                            .and_then(|v| v.clone());
                                        let kills = self
                                            .marks_badge_cache
                                            .get(&item.path)
                                            .copied()
                                            .unwrap_or(0);
                                        let is_reel=crate::studio::tagged(&item.filename);
                                        let badge_color = if is_reel{rgb(0x02cc9a)}else{game_accent_color(&item.game_name, p)};
                                        let friendly_time = format_unix_short(item.modified_unix);
                                        let path_sel = item.path.clone();
                                        let item_trim = (*item).clone();
                                        let path_play = item.path.clone();
                                        let path_share = item.path.clone();
                                        let hover_border = p.accent;

                                        div()
                                            .id(("gallery-card", idx))
                                            .w_full()
                                            .min_w_0()
                                            .rounded(px(10.))
                                            .bg(p.card_bg)
                                            .border_1()
                                            .border_color(if is_selected {
                                                p.accent
                                            } else {
                                                p.border
                                            })
                                            .overflow_hidden()
                                            .cursor_pointer()
                                            .hover(move |s| s.border_color(hover_border))
                                            .flex()
                                            .flex_col()
                                            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                                                this.library_clip_click(&path_sel, event.click_count(), window, cx);
                                            }))
                        .when(self.bulk_mode, |d| d.child(self.bulk_pick(item, idx, cx)))
                                            // 16:9 Cover Image + Overlay Badges
                                            .child(
                                                div()
                                                    .relative()
                                                    .w_full()
                                                    .h(px(thumb_h))
                                                    .bg(rgb(0x111318))
                                                    .overflow_hidden()
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .child(if let Some(img_ref) = thumb {
                                                        img(img_ref)
                                                            .w_full()
                                                            .h_full()
                                                            .object_fit(ObjectFit::Cover)
                                                            .into_any_element()
                                                    } else {
                                                        let thumb_loading =
                                                            self.thumb_in_flight.contains(&item.path);
                                                        let thumb_failed = !thumb_loading
                                                            && matches!(
                                                                self.thumb_cache.get(&item.path),
                                                                Some(None)
                                                            );
                                                        div()
                                                            .flex()
                                                            .flex_col()
                                                            .items_center()
                                                            .gap_1()
                                                            .text_color(if !is_active_rec && thumb_failed {
                                                                p.danger
                                                            } else {
                                                                rgb(0x6b7280)
                                                            })
                                                            .child(
                                                                Icon::new(IconName::Play)
                                                                    .size(px(22.)),
                                                            )
                                                            .child(
                                                                div().text_xs().child(
                                                                    if is_active_rec {
                                                                        "正在录制..."
                                                                    } else if thumb_failed {
                                                                        "文件未封口（已损坏）"
                                                                    } else {
                                                                        "加载封面..."
                                                                    },
                                                                ),
                                                            )
                                                            .into_any_element()
                                                    })
                                                    // Top-left Game Badge (+ optional Cloud badge if already uploaded)
                                                    .child(
                                                        div()
                                                            .absolute()
                                                            .top_2()
                                                            .left_2()
                                                            .flex()
                                                            .items_center()
                                                            .gap_1()
                                                            .child(
                                                                div()
                                                                    .px_2()
                                                                    .py(px(2.))
                                                                    .rounded(px(5.))
                                                                    .bg(rgba(0x0b0d12cc))
                                                                    .flex()
                                                                    .items_center()
                                                                    .gap_1()
                                                                    .child(
                                                                        div()
                                                                            .size(px(6.))
                                                                            .rounded_full()
                                                                            .bg(badge_color),
                                                                    )
                                                                    .child(
                                                                        div()
                                                                            .text_xs()
                                                                            .font_medium()
                                                                            .text_color(rgb(0xffffff))
                                                                            .child(if is_reel{"自动集锦".to_owned()}else{item.game_name.clone()}),
                                                                    ),
                                                            )
                                                            .when(in_cloud, |el| {
                                                                el.child(
                                                                    div()
                                                                        .px_1p5()
                                                                        .py(px(2.))
                                                                        .rounded(px(5.))
                                                                        .bg(rgba(0x0284c7e6))
                                                                        .flex()
                                                                        .items_center()
                                                                        .gap_1()
                                                                        .text_size(px(11.))
                                                                        .font_semibold()
                                                                        .text_color(rgb(0xffffff))
                                                                        .child(
                                                                            Icon::new(IconName::Globe)
                                                                                .size(px(10.)),
                                                                        )
                                                                        .child("云盘"),
                                                                )
                                                            }),
                                                    )
                                                    // Top-right Recording or Kill Highlight Badge
                                                    .when(is_active_rec, |el| {
                                                        el.child(
                                                            div()
                                                                .absolute()
                                                                .top_2()
                                                                .right_2()
                                                                .px_2()
                                                                .py(px(2.))
                                                                .rounded(px(5.))
                                                                .bg(p.danger)
                                                                .text_xs()
                                                                .font_semibold()
                                                                .text_color(rgb(0xffffff))
                                                                .child("录制中"),
                                                        )
                                                    })
                                                    .when(!is_active_rec && kills > 0, |el| {
                                                        el.child(
                                                            div()
                                                                .absolute()
                                                                .top_2()
                                                                .right(px(34.))
                                                                .px_2()
                                                                .py(px(2.))
                                                                .rounded(px(5.))
                                                                .bg(p.danger)
                                                                .text_xs()
                                                                .font_semibold()
                                                                .text_color(rgb(0xffffff))
                                                                .child(format!("{kills} 杀")),
                                                        )
                                                    })
                                                    // Top-right Favorite Star Toggle (permanent retention)
                                                    .when(!is_active_rec, |el| {
                                                        let fav_fname = item.filename.clone();
                                                        let is_fav = item.is_favorite;
                                                        el.child(
                                                            div()
                                                                .id(("card-fav", idx))
                                                                .absolute()
                                                                .top_2()
                                                                .right_2()
                                                                .size(px(22.))
                                                                .rounded(px(5.))
                                                                .bg(if is_fav {
                                                                    rgb(0xf59e0b)
                                                                } else {
                                                                    rgba(0x0b0d12bb)
                                                                })
                                                                .cursor_pointer()
                                                                .flex()
                                                                .items_center()
                                                                .justify_center()
                                                                .text_color(rgb(0xffffff))
                                                                .child(
                                                                    Icon::new(if is_fav {
                                                                        IconName::StarFill
                                                                    } else {
                                                                        IconName::Star
                                                                    })
                                                                    .size(px(12.)),
                                                                )
                                                                .on_click(cx.listener(
                                                                    move |this, _, _, cx| {
                                                                        cx.stop_propagation();
                                                                        this.toggle_clip_favorite(
                                                                            &fav_fname, cx,
                                                                        );
                                                                    },
                                                                )),
                                                        )
                                                    })
                                                    // Bottom-left Codec + Sub-clips Count / Clip Range Pills
                                                    .child({
                                                        let sub_cnt = children_by_parent
                                                            .get(&item.filename.to_ascii_lowercase())
                                                            .map(|v| v.len())
                                                            .unwrap_or(0);
                                                        div()
                                                            .absolute()
                                                            .bottom_2()
                                                            .left_2()
                                                            .flex()
                                                            .items_center()
                                                            .gap_1()
                                                            .child(
                                                                div()
                                                                    .px_1p5()
                                                                    .py(px(1.))
                                                                    .rounded(px(4.))
                                                                    .bg(rgba(0x0b0d12bb))
                                                                    .text_xs()
                                                                    .text_color(rgb(0xe5e7eb))
                                                                    .child(item.codec.clone()),
                                                            )
                                                            .when(sub_cnt > 0, |el| {
                                                                el.child(
                                                                    div()
                                                                        .px_1p5()
                                                                        .py(px(1.))
                                                                        .rounded(px(4.))
                                                                        .bg(p.accent)
                                                                        .text_xs()
                                                                        .font_semibold()
                                                                        .text_color(rgb(0xffffff))
                                                                        .child(format!(
                                                                            "{sub_cnt} 个剪辑"
                                                                        )),
                                                                )
                                                            })
                                                            .when_some(
                                                                item.clip_range_label.clone(),
                                                                |el, range| {
                                                                    el.child(
                                                                        div()
                                                                            .px_1p5()
                                                                            .py(px(1.))
                                                                            .rounded(px(4.))
                                                                            .bg(p.purple)
                                                                            .text_xs()
                                                                            .font_medium()
                                                                            .text_color(rgb(
                                                                                0xffffff,
                                                                            ))
                                                                            .child(range),
                                                                    )
                                                                },
                                                            )
                                                    })
                                                    // Bottom-right File Size Pill
                                                    .child(
                                                        div()
                                                            .absolute()
                                                            .bottom_2()
                                                            .right_2()
                                                            .px_1p5()
                                                            .py(px(1.))
                                                            .rounded(px(4.))
                                                            .bg(rgba(0x0b0d12cc))
                                                            .text_xs()
                                                            .font_medium()
                                                            .text_color(rgb(0xffffff))
                                                            .child(storage::format_bytes(
                                                                item.size_bytes,
                                                            )),
                                                    )
                                                    // Live Upload Progress Overlay Mask
                                                    .when(
                                                        self.uploading
                                                            && self
                                                                .uploading_path
                                                                .as_deref()
                                                                .map(|u| {
                                                                    u.eq_ignore_ascii_case(
                                                                        &item.path,
                                                                    )
                                                                })
                                                                .unwrap_or(false),
                                                        |el| el.child(self.render_upload_overlay(p)),
                                                    ),
                                            )
                                            // Card Footer Metadata + Quick Actions
                                            .child(
                                                div()
                                                    .p_2p5()
                                                    .flex()
                                                    .flex_col()
                                                    .gap_2()
                                                    .child(
                                                        div()
                                                            .flex()
                                                            .flex_col()
                                                            .gap(px(2.))
                                                            .child(
                                                                div()
                                                                    .flex()
                                                                    .items_center()
                                                                    .justify_between()
                                                                    .gap_2()
                                                                    .child(
                                                                        div()
                                                                            .text_xs()
                                                                            .font_semibold()
                                                                            .text_color(
                                                                                p.text_primary,
                                                                            )
                                                                            .truncate()
                                                                            .child(format!(
                                                                                "{} · {}",
                                                                                if is_reel{"彩六高光"}else{item.game_name.as_str()},
                                                                                friendly_time
                                                                            )),
                                                                    ),
                                                            )
                                                            .child(
                                                                div()
                                                                    .text_xs()
                                                                    .text_color(p.text_muted)
                                                                    .truncate()
                                                                    .child(item.filename.clone()),
                                                            ),
                                                    )
                                                    .child(if is_active_rec {
                                                        div()
                                                            .text_xs()
                                                            .text_color(p.text_muted)
                                                            .child("正在录制中，停录后可剪辑")
                                                            .into_any_element()
                                                    } else {
                                                        div()
                                                            .flex()
                                                            .items_center()
                                                            .justify_between()
                                                            .child(
                                                                div()
                                                                    .id(("card-trim", idx))
                                                                    .cursor_pointer()
                                                                    .px_2p5()
                                                                    .py_1()
                                                                    .rounded(px(5.))
                                                                    .bg(p.accent)
                                                                    .text_xs()
                                                                    .font_medium()
                                                                    .text_color(rgb(0xffffff))
                                                                    .child("剪辑高光")
                                                                    .on_click(cx.listener(
                                                                        move |this, _, window, cx| {
                                                                            cx.stop_propagation();
                                                                            this.select_clip_for_trim(
                                                                                item_trim.clone(),
                                                                                window,
                                                                                cx,
                                                                            );
                                                                        },
                                                                    )),
                                                            )
                                                            .child(
                                                                div()
                                                                    .flex()
                                                                    .items_center()
                                                                    .gap_1()
                                                                    .child(
                                                                        Button::new((
                                                                            "card-play",
                                                                            idx,
                                                                        ))
                                                                        .ghost()
                                                                        .xsmall()
                                                                        .icon(IconName::Play)
                                                                        .on_click(cx.listener(
                                                                            move |this, _, _, cx| {
                                                                                cx.stop_propagation(
                                                                                );
                                                                                if let Err(e) =
                                                                                    storage::open_with_default_player(
                                                                                        &path_play,
                                                                                    )
                                                                                {
                                                                                    this.notice =
                                                                                        e.into();
                                                                                    cx.notify();
                                                                                }
                                                                            },
                                                                        )),
                                                                    )
                                                                    .child(
                                                                        Button::new((
                                                                            "card-copy",
                                                                            idx,
                                                                        ))
                                                                        .ghost()
                                                                        .xsmall()
                                                                        .icon(IconName::Copy)
                                                                        .on_click(cx.listener(
                                                                            move |this, _, _, cx| {
                                                                                cx.stop_propagation(
                                                                                );
                                                                                this.share_file(
                                                                                    &path_share,
                                                                                    cx,
                                                                                );
                                                                            },
                                                                        )),
                                                                    ),
                                                            )
                                                            .into_any_element()
                                                    }),
                                            )
                                            .into_any_element()
                                        }
                                        LibraryEntry::CloudOnly {
                                            cv,
                                            game_name,
                                            codec,
                                            clip_range_label,
                                            sort_unix,
                                            ..
                                        } => {
                                            let is_selected = matches!(
                                                inspected,
                                                Some(InspectedItem::Cloud(ins)) if ins.id == cv.id
                                            );
                                            let is_dl = self.cloud_downloading_id.as_deref()
                                                == Some(cv.id.as_str());
                                            let badge_color = game_accent_color(game_name, p);
                                            let friendly_time = if *sort_unix > 0 {
                                                format_unix_short(*sort_unix)
                                            } else {
                                                cv.created_time.clone()
                                            };
                                            let id_sel = cv.id.clone();
                                            let cv_trim = (*cv).clone();
                                            let url_open = cv.share_url.clone();
                                            let url_copy = cv.share_url.clone();
                                            let fav_id = cv.id.clone();
                                            let fav_name = cv.name.clone();
                                            let is_fav = cv.is_favorite;
                                            let hover_border = rgb(0x0ea5e9);

                                            div()
                                                .id(("gallery-cloud-card", idx))
                                                .w_full()
                                                .min_w_0()
                                                .rounded(px(10.))
                                                .bg(p.card_bg)
                                                .border_1()
                                                .border_color(if is_selected {
                                                    rgb(0x0ea5e9)
                                                } else {
                                                    p.border
                                                })
                                                .overflow_hidden()
                                                .cursor_pointer()
                                                .hover(move |s| s.border_color(hover_border))
                                                .flex()
                                                .flex_col()
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    if this.inspected_cloud_id.as_deref()
                                                        != Some(id_sel.as_str())
                                                        || this.inspected_clip_path.is_some()
                                                    {
                                                        this.inspected_cloud_id =
                                                            Some(id_sel.clone());
                                                        this.inspected_clip_path = None;
                                                        this.inspector_anim_gen =
                                                            this.inspector_anim_gen.wrapping_add(1);
                                                        cx.notify();
                                                    }
                                                }))
                                                // 16:9 Cloud Cover + Prominent Cloud Badge
                                                .child(
                                                    div()
                                                        .relative()
                                                        .w_full()
                                                        .h(px(thumb_h))
                                                        .bg(rgb(0x0f172a))
                                                        .overflow_hidden()
                                                        .flex()
                                                        .items_center()
                                                        .justify_center()
                                                        .child(
                                                            div()
                                                                .flex()
                                                                .flex_col()
                                                                .items_center()
                                                                .gap_1p5()
                                                                .text_color(rgb(0x38bdf8))
                                                                .child(
                                                                    Icon::new(IconName::Globe)
                                                                        .size(px(24.)),
                                                                )
                                                                .child(
                                                                    div()
                                                                        .text_xs()
                                                                        .text_color(rgb(0x94a3b8))
                                                                        .child(if is_dl {
                                                                            "正在下载到缓存..."
                                                                        } else {
                                                                            "云盘存储 · 点下方下载剪辑"
                                                                        }),
                                                                ),
                                                        )
                                                        // Top-left Game Badge + Cloud Pill
                                                        .child(
                                                            div()
                                                                .absolute()
                                                                .top_2()
                                                                .left_2()
                                                                .flex()
                                                                .items_center()
                                                                .gap_1()
                                                                .child(
                                                                    div()
                                                                        .px_2()
                                                                        .py(px(2.))
                                                                        .rounded(px(5.))
                                                                        .bg(rgba(0x0b0d12cc))
                                                                        .flex()
                                                                        .items_center()
                                                                        .gap_1()
                                                                        .child(
                                                                            div()
                                                                                .size(px(6.))
                                                                                .rounded_full()
                                                                                .bg(badge_color),
                                                                        )
                                                                        .child(
                                                                            div()
                                                                                .text_xs()
                                                                                .font_medium()
                                                                                .text_color(rgb(
                                                                                    0xffffff,
                                                                                ))
                                                                                .child(
                                                                                    game_name
                                                                                        .clone(),
                                                                                ),
                                                                        ),
                                                                )
                                                                .child(
                                                                    div()
                                                                        .px_1p5()
                                                                        .py(px(2.))
                                                                        .rounded(px(5.))
                                                                        .bg(rgb(0x0284c7))
                                                                        .flex()
                                                                        .items_center()
                                                                        .gap_1()
                                                                        .text_size(px(11.))
                                                                        .font_semibold()
                                                                        .text_color(rgb(0xffffff))
                                                                        .child(
                                                                            Icon::new(
                                                                                IconName::Globe,
                                                                            )
                                                                            .size(px(10.)),
                                                                        )
                                                                        .child("云盘"),
                                                                ),
                                                        )
                                                        // Top-right Favorite Star Toggle
                                                        .child(
                                                            div()
                                                                .id(("cloud-card-fav", idx))
                                                                .absolute()
                                                                .top_2()
                                                                .right_2()
                                                                .size(px(22.))
                                                                .rounded(px(5.))
                                                                .bg(if is_fav {
                                                                    rgb(0xf59e0b)
                                                                } else {
                                                                    rgba(0x0b0d12bb)
                                                                })
                                                                .cursor_pointer()
                                                                .flex()
                                                                .items_center()
                                                                .justify_center()
                                                                .text_color(rgb(0xffffff))
                                                                .child(
                                                                    Icon::new(if is_fav {
                                                                        IconName::StarFill
                                                                    } else {
                                                                        IconName::Star
                                                                    })
                                                                    .size(px(12.)),
                                                                )
                                                                .on_click(cx.listener(
                                                                    move |this, _, window, cx| {
                                                                        cx.stop_propagation();
                                                                        this.toggle_cloud_favorite(
                                                                            fav_id.clone(),
                                                                            fav_name.clone(),
                                                                            window,
                                                                            cx,
                                                                        );
                                                                    },
                                                                )),
                                                        )
                                                        // Bottom-left Codec + Range Pill
                                                        .child(
                                                            div()
                                                                .absolute()
                                                                .bottom_2()
                                                                .left_2()
                                                                .flex()
                                                                .items_center()
                                                                .gap_1()
                                                                .child(
                                                                    div()
                                                                        .px_1p5()
                                                                        .py(px(1.))
                                                                        .rounded(px(4.))
                                                                        .bg(rgba(0x0b0d12bb))
                                                                        .text_xs()
                                                                        .text_color(rgb(0xe5e7eb))
                                                                        .child(codec.clone()),
                                                                )
                                                                .when_some(
                                                                    clip_range_label.clone(),
                                                                    |el, range| {
                                                                        el.child(
                                                                            div()
                                                                                .px_1p5()
                                                                                .py(px(1.))
                                                                                .rounded(px(4.))
                                                                                .bg(p.purple)
                                                                                .text_xs()
                                                                                .font_medium()
                                                                                .text_color(rgb(
                                                                                    0xffffff,
                                                                                ))
                                                                                .child(range),
                                                                        )
                                                                    },
                                                                ),
                                                        )
                                                        // Bottom-right File Size Pill
                                                        .child(
                                                            div()
                                                                .absolute()
                                                                .bottom_2()
                                                                .right_2()
                                                                .px_1p5()
                                                                .py(px(1.))
                                                                .rounded(px(4.))
                                                                .bg(rgba(0x0b0d12cc))
                                                                .text_xs()
                                                                .font_medium()
                                                                .text_color(rgb(0xffffff))
                                                                .child(storage::format_bytes(
                                                                    cv.size_bytes,
                                                                )),
                                                        ),
                                                )
                                                // Footer Metadata + Quick Cloud Actions
                                                .child(
                                                    div()
                                                        .p_2p5()
                                                        .flex()
                                                        .flex_col()
                                                        .gap_2()
                                                        .child(
                                                            div()
                                                                .flex()
                                                                .flex_col()
                                                                .gap(px(2.))
                                                                .child(
                                                                    div()
                                                                        .flex()
                                                                        .items_center()
                                                                        .justify_between()
                                                                        .gap_2()
                                                                        .child(
                                                                            div()
                                                                                .text_xs()
                                                                                .font_semibold()
                                                                                .text_color(
                                                                                    p.text_primary,
                                                                                )
                                                                                .truncate()
                                                                                .child(format!(
                                                                                    "{game_name} · {friendly_time}"
                                                                                )),
                                                                        ),
                                                                )
                                                                .child(
                                                                    div()
                                                                        .text_xs()
                                                                        .text_color(p.text_muted)
                                                                        .truncate()
                                                                        .child(cv.name.clone()),
                                                                ),
                                                        )
                                                        .child(
                                                            div()
                                                                .flex()
                                                                .items_center()
                                                                .justify_between()
                                                                .child(
                                                                    div()
                                                                        .id(("cloud-card-trim", idx))
                                                                        .cursor_pointer()
                                                                        .px_2p5()
                                                                        .py_1()
                                                                        .rounded(px(5.))
                                                                        .bg(rgb(0x0284c7))
                                                                        .text_xs()
                                                                        .font_medium()
                                                                        .text_color(rgb(0xffffff))
                                                                        .child(if is_dl {
                                                                            "下载中..."
                                                                        } else {
                                                                            "下载剪辑"
                                                                        })
                                                                        .on_click(cx.listener(
                                                                            move |this, _, window, cx| {
                                                                                cx.stop_propagation();
                                                                                this.download_and_trim_cloud_video(
                                                                                    cv_trim.clone(),
                                                                                    window,
                                                                                    cx,
                                                                                );
                                                                            },
                                                                        )),
                                                                )
                                                                .child(
                                                                    div()
                                                                        .flex()
                                                                        .items_center()
                                                                        .gap_1()
                                                                        .child(
                                                                            Button::new((
                                                                                "cloud-card-open",
                                                                                idx,
                                                                            ))
                                                                            .ghost()
                                                                            .xsmall()
                                                                            .icon(
                                                                                IconName::ExternalLink,
                                                                            )
                                                                            .on_click(cx.listener(
                                                                                move |this, _, _, cx| {
                                                                                    cx.stop_propagation();
                                                                                    if let Err(e) =
                                                                                        storage::open_with_default_player(
                                                                                            &url_open,
                                                                                        )
                                                                                    {
                                                                                        this.notice =
                                                                                            e.into();
                                                                                        cx.notify();
                                                                                    }
                                                                                },
                                                                            )),
                                                                        )
                                                                        .child(
                                                                            Button::new((
                                                                                "cloud-card-copy",
                                                                                idx,
                                                                            ))
                                                                            .ghost()
                                                                            .xsmall()
                                                                            .icon(IconName::Copy)
                                                                            .on_click(cx.listener(
                                                                                move |this, _, _, cx| {
                                                                                    cx.stop_propagation();
                                                                                    let _ = uploader::copy_text_to_clipboard(&url_copy);
                                                                                    this.show_toast(
                                                                                        format!("已复制云盘分享链接：{url_copy}"),
                                                                                        false,
                                                                                        cx,
                                                                                    );
                                                                                },
                                                                            )),
                                                                        ),
                                                                ),
                                                        ),
                                                )
                                                .into_any_element()
                                        }
                                    }}))
                                    .into_any_element()
                            } else {
                                // Compact List View
                                self.card(p)
                                    .flex()
                                    .flex_col()
                                    .child(self.render_clips_table_header(p))
                                    .children(self.render_unified_clips_rows(&filtered, p, cx))
                                    .into_any_element()
                            }),
                    )
                    // Right-side Arke-style Live Clip Details Inspector (Local clip OR Cloud video!)
                    .when(show_side_inspector, |el| {
                        let insp_body = match inspected.unwrap() {
                            InspectedItem::Local(clip) => {
                                let child_clips: Vec<RecordingItem> = children_by_parent
                                    .get(&clip.filename.to_ascii_lowercase())
                                    .map(|v| v.iter().map(|c| (*c).clone()).collect())
                                    .unwrap_or_default();
                                self.render_clip_inspector(clip, &child_clips, p, cx)
                                    .into_any_element()
                            }
                            InspectedItem::Cloud(cv) => {
                                self.render_cloud_inspector(cv, p, cx).into_any_element()
                            }
                        };
                        el.child(
                            div()
                                .id("clips-inspector-scroll")
                                .w(px(312.))
                                .flex_shrink_0()
                                .h_full()
                                .min_h_0()
                                .overflow_y_scroll()
                                .child(
                                    EffectTransition::new(Duration::from_millis(150))
                                        .ease(ease_out_cubic)
                                        .slide_x(px(8.), px(0.))
                                        .fade(0.0, 1.0)
                                        .apply(
                                            div()
                                                .relative()
                                                .w_full()
                                                .child(insp_body),
                                            ("clip-insp-anim", self.inspector_anim_gen),
                                        ),
                                ),
                        )
                    })
                    .into_any_element()
            })
            .into_any_element()
    }

    /// Cloud Drive Library View (Google Drive / Vigil Share browser + download-to-trim + link sharing)
    fn render_cloud_library_body(
        &self,
        query: &str,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        let is_gdrive = self.snap.config.share_provider == ShareProvider::GoogleDrive;
        if !self.cloud_backend_ready() {
            let title = if is_gdrive {
                "尚未连接 Google Drive 云盘"
            } else {
                "尚未配置自建 Vigil Share 服务器"
            };
            let btn_label = if is_gdrive {
                "前往设置连接 Google 账号"
            } else {
                "前往设置填写服务器与个人 API Token"
            };
            return self
                .card(p)
                .p_8()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_3()
                .child(Icon::new(IconName::Globe).size(px(30.)).text_color(p.accent))
                .child(
                    div()
                        .text_sm()
                        .font_semibold()
                        .text_color(p.text_primary)
                        .child(title),
                )
                .child(
                    Button::new("cloud-goto-settings")
                        .primary()
                        .small()
                        .label(btn_label)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.tab = NavTab::Settings;
                            this.settings_section = SettingsSection::Share;
                            cx.notify();
                        })),
                );
        }

        let filtered_cloud: Vec<&CloudVideoItem> = self
            .cloud_videos
            .iter()
            .filter(|v| query.is_empty() || v.name.to_ascii_lowercase().contains(query))
            .collect();
        let total_cloud_bytes: u64 = self.cloud_videos.iter().map(|v| v.size_bytes).sum();
        let inspected_cloud: Option<&CloudVideoItem> = self
            .inspected_cloud_id
            .as_deref()
            .and_then(|id| filtered_cloud.iter().copied().find(|v| v.id == id))
            .or_else(|| filtered_cloud.first().copied());
        let header_title = if is_gdrive {
            format!(
                "Google Drive · {} ({} 个)",
                self.snap.config.gdrive_folder_name,
                filtered_cloud.len()
            )
        } else {
            format!("Vigil Share 云盘 ({} 个视频)", filtered_cloud.len())
        };
        let quota_label = if is_gdrive {
            if self.snap.config.gdrive_max_storage_gb > 0.0 {
                format!(
                    "{} / {:.0} GB",
                    storage::format_bytes(total_cloud_bytes),
                    self.snap.config.gdrive_max_storage_gb
                )
            } else {
                format!("{} · 不限配额", storage::format_bytes(total_cloud_bytes))
            }
        } else if let Some(q) = self.share_quota_bytes {
            if q > 0 {
                format!(
                    "{} / {}",
                    storage::format_bytes(total_cloud_bytes),
                    storage::format_bytes(q)
                )
            } else {
                storage::format_bytes(total_cloud_bytes)
            }
        } else {
            storage::format_bytes(total_cloud_bytes)
        };
        let loading_hint = if is_gdrive {
            "正在拉取 Google Drive 视频列表..."
        } else {
            "正在拉取 Vigil Share 云端视频列表..."
        };

        let row_hover = p.row_hover;
        div()
            .flex_1()
            .min_h_0()
            .w_full()
            .flex()
            .items_stretch()
            .gap_3()
            .child(
                self.card(p)
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .h_full()
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .flex_shrink_0()
                            .px_4()
                            .py_2p5()
                            .border_b_1()
                            .border_color(p.border_subtle)
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        Icon::new(IconName::Globe)
                                            .size(px(14.))
                                            .text_color(p.accent),
                                    )
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_semibold()
                                            .text_color(p.text_primary)
                                            .child(header_title),
                                    )
                                    .child(div().text_xs().text_color(p.text_muted).child(quota_label)),
                            )
                            .child(
                                Button::new("cloud-list-refresh")
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::RefreshCw)
                                    .label(if self.cloud_loading {
                                        "刷新中..."
                                    } else {
                                        "刷新云盘"
                                    })
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.refresh_cloud_videos(window, cx);
                                    })),
                            ),
                    )
                    .child(if self.cloud_loading && filtered_cloud.is_empty() {
                        div()
                            .p_8()
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_xs()
                            .text_color(p.text_muted)
                            .child(loading_hint)
                            .into_any_element()
                    } else if filtered_cloud.is_empty() {
                        div()
                            .p_8()
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_xs()
                            .text_color(p.text_muted)
                            .child("云盘专属文件夹里还没有视频，去「原片 / 子剪辑」点「上传云盘」即可同步上来")
                            .into_any_element()
                    } else {
                        div()
                            .id("cloud-list-scroll")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .children(filtered_cloud.iter().enumerate().map(|(ci, cv)| {
                                let is_sel = inspected_cloud
                                    .map(|ic| ic.id == cv.id)
                                    .unwrap_or(false);
                                let is_dl = self.cloud_downloading_id.as_deref()
                                    == Some(cv.id.as_str());
                                let id_sel = cv.id.clone();
                                let cv_trim = (*cv).clone();
                                let url_copy = cv.share_url.clone();
                                let fname_fav = cv.name.clone();
                                let is_fav = cv.is_favorite;

                                div()
                                    .id(("cloud-row", ci))
                                    .px_4()
                                    .py_2()
                                    .border_b_1()
                                    .border_color(p.border_subtle)
                                    .bg(if is_sel {
                                        p.surface_subtle
                                    } else {
                                        p.card_bg
                                    })
                                    .hover(move |s| s.bg(row_hover))
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap_3()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.inspected_cloud_id = Some(id_sel.clone());
                                        this.pending_cloud_delete_id = None;
                                        cx.notify();
                                    }))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .flex()
                                            .items_center()
                                            .gap_2p5()
                                            .child(
                                                div()
                                                    .id(("cloud-fav", ci))
                                                    .cursor_pointer()
                                                    .text_color(if is_fav {
                                                        rgb(0xf59e0b)
                                                    } else {
                                                        p.text_muted
                                                    })
                                                    .child(
                                                        Icon::new(if is_fav {
                                                            IconName::StarFill
                                                        } else {
                                                            IconName::Star
                                                        })
                                                        .size(px(14.)),
                                                    )
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        cx.stop_propagation();
                                                        this.toggle_clip_favorite(&fname_fav, cx);
                                                    })),
                                            )
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .flex()
                                                    .flex_col()
                                                    .gap(px(1.))
                                                    .child(
                                                        div()
                                                            .text_xs()
                                                            .font_semibold()
                                                            .text_color(p.text_primary)
                                                            .truncate()
                                                            .child(cv.name.clone()),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_xs()
                                                            .text_color(p.text_muted)
                                                            .child(format!(
                                                                "{} · {}",
                                                                cv.created_time,
                                                                storage::format_bytes(
                                                                    cv.size_bytes
                                                                )
                                                            )),
                                                    ),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_1p5()
                                            .child(
                                                Button::new(("cloud-trim-btn", ci))
                                                    .xsmall()
                                                    .label(if is_dl {
                                                        "下载中..."
                                                    } else {
                                                        "下载剪辑"
                                                    })
                                                    .on_click(cx.listener(
                                                        move |this, _, window, cx| {
                                                            cx.stop_propagation();
                                                            this.download_and_trim_cloud_video(
                                                                cv_trim.clone(),
                                                                window,
                                                                cx,
                                                            );
                                                        },
                                                    )),
                                            )
                                            .child(
                                                Button::new(("cloud-copy-link", ci))
                                                    .ghost()
                                                    .xsmall()
                                                    .icon(IconName::Copy)
                                                    .label("复制链接")
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        cx.stop_propagation();
                                                        let _ = uploader::copy_text_to_clipboard(
                                                            &url_copy,
                                                        );
                                                        this.notice = format!(
                                                            "已复制云盘分享链接：{url_copy}"
                                                        )
                                                        .into();
                                                        cx.notify();
                                                    })),
                                            ),
                                    )
                            })),
                            )
                            .into_any_element()
                    }),
            )
            // Right Cloud Inspector (pinned independently from list scroll)
            .when_some(inspected_cloud, |el, cv| {
                el.child(
                    div()
                        .id("cloud-inspector-scroll")
                        .w(px(312.))
                        .flex_shrink_0()
                        .h_full()
                        .min_h_0()
                        .overflow_y_scroll()
                        .child(self.render_cloud_inspector(cv, p, cx)),
                )
            })
    }

    fn render_cloud_inspector(
        &self,
        cv: &CloudVideoItem,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        let is_gdrive = self.snap.config.share_provider == ShareProvider::GoogleDrive;
        let cv_dl = cv.clone();
        let is_dl = self.cloud_downloading_id.as_deref() == Some(cv.id.as_str());
        let url_copy = cv.share_url.clone();
        let url_open = cv.share_url.clone();
        let fav_id = cv.id.clone();
        let fname_fav = cv.name.clone();
        let is_fav = cv.is_favorite;
        let del_id = cv.id.clone();
        let del_name = cv.name.clone();
        let is_confirm = self.pending_cloud_delete_id.as_deref() == Some(cv.id.as_str());
        let del_label = if is_gdrive {
            "移入 Google Drive 回收站"
        } else {
            "从 Vigil Share 删除"
        };
        let (game_name, codec, _, _, _) = storage::parse_filename_meta(&cv.name);

        self.card(p)
            .w_full()
            .p_3p5()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .px_1p5()
                                    .py(px(1.))
                                    .rounded(px(4.))
                                    .bg(rgb(0x0284c7))
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .text_size(px(10.))
                                    .font_semibold()
                                    .text_color(rgb(0xffffff))
                                    .child(Icon::new(IconName::Globe).size(px(10.)))
                                    .child("云盘"),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_sm()
                                    .font_semibold()
                                    .text_color(p.text_primary)
                                    .truncate()
                                    .child(cv.name.clone()),
                            ),
                    )
                    .child(
                        div()
                            .id("cloud-insp-fav")
                            .cursor_pointer()
                            .px_2()
                            .py_0p5()
                            .rounded(px(5.))
                            .bg(if is_fav {
                                rgb(0xf59e0b)
                            } else {
                                p.surface_subtle
                            })
                            .border_1()
                            .border_color(if is_fav {
                                rgb(0xf59e0b)
                            } else {
                                p.border
                            })
                            .text_xs()
                            .text_color(if is_fav {
                                rgb(0xffffff)
                            } else {
                                p.text_secondary
                            })
                            .child(if is_fav { "★ 已收藏" } else { "☆ 收藏" })
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.toggle_cloud_favorite(
                                    fav_id.clone(),
                                    fname_fav.clone(),
                                    window,
                                    cx,
                                );
                            })),
                    ),
            )
            .child(
                div()
                    .id("cloud-insp-trim")
                    .cursor_pointer()
                    .w_full()
                    .h(px(34.))
                    .rounded(px(7.))
                    .bg(rgb(0x0284c7))
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .text_xs()
                    .font_semibold()
                    .text_color(rgb(0xffffff))
                    .child(Icon::new(IconName::Play).size(px(14.)))
                    .child(if is_dl {
                        "正在下载到缓存..."
                    } else {
                        "下载并进入剪辑"
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.download_and_trim_cloud_video(cv_dl.clone(), window, cx);
                    })),
            )
            .child(
                div()
                    .flex()
                    .gap_1p5()
                    .child(
                        Button::new("cloud-insp-copy")
                            .flex_1()
                            .small()
                            .icon(IconName::Copy)
                            .label("复制链接")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let _ = uploader::copy_text_to_clipboard(&url_copy);
                                this.show_toast(
                                    format!("已复制云盘分享链接：{url_copy}"),
                                    false,
                                    cx,
                                );
                            })),
                    )
                    .child(
                        Button::new("cloud-insp-open")
                            .flex_1()
                            .small()
                            .icon(IconName::ExternalLink)
                            .label("在线观看")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Err(e) = storage::open_with_default_player(&url_open) {
                                    this.notice = e.into();
                                    cx.notify();
                                }
                            })),
                    ),
            )
            .child(div().h(px(1.)).bg(p.border_subtle))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(self.prop_row("存储位置", if is_gdrive { "Google Drive 云盘".into() } else { "Vigil Share 云盘".into() }, p))
                    .child(self.prop_row("游戏来源", game_name, p))
                    .child(self.prop_row("编码格式", codec, p))
                    .child(self.prop_row("上传时间", cv.created_time.clone(), p))
                    .child(self.prop_row(
                        "云端大小",
                        storage::format_bytes(cv.size_bytes),
                        p,
                    ))
                    .child(self.prop_row(
                        "下载限速",
                        if self.snap.config.gdrive_download_limit_mbps > 0.05 {
                            format!(
                                "{:.1} MB/s",
                                self.snap.config.gdrive_download_limit_mbps
                            )
                        } else {
                            "不限速".into()
                        },
                        p,
                    ))
                    .child(self.prop_row(
                        "保留状态",
                        if is_fav {
                            "★ 永久保留（云端免清理）".into()
                        } else if self.snap.config.gdrive_max_storage_gb <= 0.0 && is_gdrive {
                            "云端不限配额永久保留".into()
                        } else {
                            "按云端上限自动移入回收站".into()
                        },
                        p,
                    )),
            )
            .child(div().h(px(1.)).bg(p.border_subtle))
            .child(if is_fav {
                div()
                    .w_full()
                    .py_1p5()
                    .rounded(px(6.))
                    .bg(p.surface_subtle)
                    .border_1()
                    .border_color(p.border_subtle)
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_xs()
                    .text_color(p.text_muted)
                    .child("★ 已收藏受永久保护（取消收藏后可删）")
                    .into_any_element()
            } else {
                Button::new("cloud-insp-del")
                    .w_full()
                    .small()
                    .map(|b| if is_confirm { b.danger() } else { b.ghost() })
                    .label(if is_confirm {
                        if is_gdrive {
                            "再次点击确认移入回收站"
                        } else {
                            "再次点击确认从云盘删除"
                        }
                    } else {
                        del_label
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if this.pending_cloud_delete_id.as_deref() != Some(del_id.as_str()) {
                            this.pending_cloud_delete_id = Some(del_id.clone());
                            this.notice = format!("再次点击确认移除云盘文件 {del_name}").into();
                            cx.notify();
                            return;
                        }
                        this.pending_cloud_delete_id = None;
                        this.delete_cloud_video_item(del_id.clone(), del_name.clone(), window, cx);
                    }))
                    .into_any_element()
            })
    }

    fn filter_pill(
        &self,
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        active: bool,
        p: &Palette,
    ) -> Stateful<Div> {
        let hover_bg = p.row_hover;
        div()
            .id(id)
            .cursor_pointer()
            .px_2p5()
            .py_1()
            .rounded(px(6.))
            .text_xs()
            .map(|d| {
                if active {
                    d.bg(p.accent)
                        .font_semibold()
                        .text_color(rgb(0xffffff))
                } else {
                    d.bg(p.card_bg)
                        .border_1()
                        .border_color(p.border)
                        .text_color(p.text_secondary)
                        .hover(move |s| s.bg(hover_bg))
                }
            })
            .child(label.into())
    }

    /// Arke-style right-side Clip Details Inspector panel (cover preview + favorites + child clips + metadata)
    fn render_clip_inspector(
        &self,
        clip: &RecordingItem,
        child_clips: &[RecordingItem],
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        let is_active_rec =
            self.snap.recording && self.snap.active_file.eq_ignore_ascii_case(&clip.path);
        let is_fav = clip.is_favorite;
        let thumb = self.thumb_cache.get(&clip.path).and_then(|v| v.clone());
        let kills = self.marks_badge_cache.get(&clip.path).copied().unwrap_or(0);
        let item_trim = clip.clone();
        let p_play = clip.path.clone();
        let p_share = clip.path.clone();
        let p_upload = clip.path.clone();
        let p_reveal = clip.path.clone();
        let p_del = clip.path.clone();
        let fname = clip.filename.clone();
        let fname_fav = clip.filename.clone();
        let parent_for_jump = clip.parent_filename.clone().and_then(|pf| {
            self.recordings
                .iter()
                .find(|r| r.filename.eq_ignore_ascii_case(&pf))
                .map(|r| (r.filename.clone(), r.path.clone()))
        });
        let upload_label = if self.snap.config.share_provider == ShareProvider::GoogleDrive {
            "上传云盘"
        } else {
            "上传短链"
        };
        let is_confirming = self
            .pending_delete_path
            .as_deref()
            .map(|s| s.eq_ignore_ascii_case(&p_del))
            .unwrap_or(false);

        self.card(p)
            .p_3p5()
            .flex()
            .flex_col()
            .gap_3()
            // 16:9 Preview Cover (click to enter theater trimmer)
            .child(
                div()
                    .id("insp-cover")
                    .relative()
                    .w_full()
                    .h(px(154.))
                    .rounded(px(8.))
                    .overflow_hidden()
                    .bg(rgb(0x111318))
                    .border_1()
                    .border_color(p.border_subtle)
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(!is_active_rec, |el| {
                        let it = item_trim.clone();
                        el.on_click(cx.listener(move |this, _, window, cx| {
                            this.select_clip_for_trim(it.clone(), window, cx);
                        }))
                    })
                    .child(if let Some(img_ref) = thumb {
                        img(img_ref)
                            .w_full()
                            .h_full()
                            .object_fit(ObjectFit::Cover)
                            .into_any_element()
                    } else {
                        Icon::new(IconName::Play)
                            .size(px(28.))
                            .text_color(rgb(0x6b7280))
                            .into_any_element()
                    })
                    .when(!is_active_rec && kills > 0, |el| {
                        el.child(
                            div()
                                .absolute()
                                .top_2()
                                .right_2()
                                .px_2()
                                .py(px(2.))
                                .rounded(px(5.))
                                .bg(p.danger)
                                .text_xs()
                                .font_semibold()
                                .text_color(rgb(0xffffff))
                                .child(format!("已识别 {kills} 次击杀")),
                        )
                    })
                    .when(
                        self.uploading
                            && self
                                .uploading_path
                                .as_deref()
                                .map(|u| u.eq_ignore_ascii_case(&clip.path))
                                .unwrap_or(false),
                        |el| el.child(self.render_upload_overlay(p)),
                    ),
            )
            // Title + Permanent Favorite Toggle + Optional Parent Link
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_sm()
                                    .font_semibold()
                                    .text_color(p.text_primary)
                                    .truncate()
                                    .child(format!(
                                        "{} · {}",
                                        clip.game_name,
                                        format_unix_short(clip.modified_unix)
                                    )),
                            )
                            .when(!is_active_rec, |el| {
                                el.child(
                                    div()
                                        .id("insp-fav-toggle")
                                        .cursor_pointer()
                                        .flex_shrink_0()
                                        .px_2()
                                        .py_0p5()
                                        .rounded(px(5.))
                                        .border_1()
                                        .border_color(if is_fav {
                                            rgb(0xf59e0b)
                                        } else {
                                            p.border
                                        })
                                        .bg(if is_fav {
                                            rgb(0xf59e0b)
                                        } else {
                                            p.surface_subtle
                                        })
                                        .flex()
                                        .items_center()
                                        .gap_1()
                                        .text_xs()
                                        .font_medium()
                                        .text_color(if is_fav {
                                            rgb(0xffffff)
                                        } else {
                                            p.text_secondary
                                        })
                                        .child(
                                            Icon::new(if is_fav {
                                                IconName::StarFill
                                            } else {
                                                IconName::Star
                                            })
                                            .size(px(11.)),
                                        )
                                        .child(if is_fav { "已收藏" } else { "收藏" })
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.toggle_clip_favorite(&fname_fav, cx);
                                        })),
                                )
                            }),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(p.text_muted)
                            .truncate()
                            .child(clip.filename.clone()),
                    )
                    .when_some(parent_for_jump, |el, (p_name, p_path)| {
                        el.child(
                            div()
                                .id("insp-jump-parent")
                                .cursor_pointer()
                                .px_2()
                                .py_1()
                                .rounded(px(5.))
                                .bg(p.surface_subtle)
                                .border_1()
                                .border_color(p.border_subtle)
                                .text_xs()
                                .text_color(p.accent)
                                .truncate()
                                .child(format!("← 返回所属原片：{p_name}"))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.inspected_clip_path = Some(p_path.clone());
                                    this.inspector_anim_gen =
                                        this.inspector_anim_gen.wrapping_add(1);
                                    cx.notify();
                                })),
                        )
                    }),
            )
            // Primary Actions
            .child(if is_active_rec {
                div()
                    .p_2p5()
                    .rounded(px(6.))
                    .bg(p.surface_subtle)
                    .border_1()
                    .border_color(p.border_subtle)
                    .text_xs()
                    .text_color(p.text_muted)
                    .child("此录像正在写入中，停录封装后即可进入剪辑与分享。")
                    .into_any_element()
            } else {
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .id("insp-enter-trim")
                            .cursor_pointer()
                            .w_full()
                            .h(px(34.))
                            .rounded(px(7.))
                            .bg(p.accent)
                            .flex()
                            .items_center()
                            .justify_center()
                            .gap_2()
                            .text_xs()
                            .font_semibold()
                            .text_color(rgb(0xffffff))
                            .child(Icon::new(IconName::Play).size(px(14.)))
                            .child("进入剪辑与高光预览")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.select_clip_for_trim(item_trim.clone(), window, cx);
                            })),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_1p5()
                            .child(
                                Button::new("insp-play-ext")
                                    .flex_1()
                                    .small()
                                    .icon(IconName::ExternalLink)
                                    .label("播放")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let Err(e) = storage::open_with_default_player(&p_play) {
                                            this.notice = e.into();
                                            cx.notify();
                                        }
                                    })),
                            )
                            .child(
                                Button::new("insp-copy-file")
                                    .flex_1()
                                    .small()
                                    .icon(IconName::Copy)
                                    .label("复制文件")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.share_file(&p_share, cx);
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_1p5()
                            .child(
                                Button::new("insp-upload")
                                    .flex_1()
                                    .small()
                                    .icon(IconName::Globe)
                                    .label(upload_label)
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.upload_clip_link(p_upload.clone(), window, cx);
                                    })),
                            )
                            .child(
                                Button::new("insp-reveal")
                                    .flex_1()
                                    .small()
                                    .icon(IconName::FolderOpen)
                                    .label("定位")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let Err(e) = storage::reveal_in_explorer(&p_reveal) {
                                            this.notice = e.into();
                                            cx.notify();
                                        }
                                    })),
                            ),
                    )
                    .into_any_element()
            })
            // Child Trimmed Clips Section (when viewing an original recording that has sub-clips!)
            .when(!child_clips.is_empty(), |el| {
                let row_hover = p.row_hover;
                el.child(div().h(px(1.)).bg(p.border_subtle)).child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1p5()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .text_xs()
                                        .font_semibold()
                                        .text_color(p.accent)
                                        .child(format!("子剪辑 ({})", child_clips.len())),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(p.text_muted)
                                        .child("点击可切换查看"),
                                ),
                        )
                        .children(child_clips.iter().enumerate().map(|(ci, sub)| {
                            let sub_path = sub.path.clone();
                            let sub_play = sub.path.clone();
                            let sub_up = sub.path.clone();
                            let sub_fname = sub.filename.clone();
                            let sub_fav = sub.is_favorite;
                            let range_txt = sub
                                .clip_range_label
                                .clone()
                                .unwrap_or_else(|| "剪辑".into());
                            div()
                                .id(("sub-clip-row", ci))
                                .cursor_pointer()
                                .px_2()
                                .py_1p5()
                                .rounded(px(6.))
                                .bg(p.surface_subtle)
                                .border_1()
                                .border_color(p.border_subtle)
                                .hover(move |s| s.bg(row_hover))
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap_1p5()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.inspected_clip_path = Some(sub_path.clone());
                                    this.inspector_anim_gen =
                                        this.inspector_anim_gen.wrapping_add(1);
                                    cx.notify();
                                }))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .flex()
                                        .flex_col()
                                        .gap(px(1.))
                                        .child(
                                            div()
                                                .text_xs()
                                                .font_semibold()
                                                .text_color(p.text_primary)
                                                .truncate()
                                                .child(range_txt),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(p.text_muted)
                                                .child(storage::format_bytes(sub.size_bytes)),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_1()
                                        .child(
                                            div()
                                                .id(("sub-fav", ci))
                                                .cursor_pointer()
                                                .p_1()
                                                .rounded(px(4.))
                                                .text_color(if sub_fav {
                                                    rgb(0xf59e0b)
                                                } else {
                                                    p.text_muted
                                                })
                                                .child(
                                                    Icon::new(if sub_fav {
                                                        IconName::StarFill
                                                    } else {
                                                        IconName::Star
                                                    })
                                                    .size(px(12.)),
                                                )
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    cx.stop_propagation();
                                                    this.toggle_clip_favorite(&sub_fname, cx);
                                                })),
                                        )
                                        .child(
                                            Button::new(("sub-play", ci))
                                                .ghost()
                                                .xsmall()
                                                .icon(IconName::Play)
                                                .on_click(cx.listener(move |_this, _, _, cx| {
                                                    cx.stop_propagation();
                                                    let _ =
                                                        storage::open_with_default_player(&sub_play);
                                                })),
                                        )
                                        .child(
                                            Button::new(("sub-up", ci))
                                                .ghost()
                                                .xsmall()
                                                .icon(IconName::Globe)
                                                .on_click(cx.listener(
                                                    move |this, _, window, cx| {
                                                        cx.stop_propagation();
                                                        this.upload_clip_link(
                                                            sub_up.clone(),
                                                            window,
                                                            cx,
                                                        );
                                                    },
                                                )),
                                        ),
                                )
                        })),
                )
            })
            // Arke-style File Properties Section
            .child(div().h(px(1.)).bg(p.border_subtle))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .text_xs()
                            .font_semibold()
                            .text_color(p.text_secondary)
                            .child("录像信息"),
                    )
                    .child(self.prop_row("游戏来源", clip.game_name.clone(), p))
                    .child(self.prop_row(
                        "保留状态",
                        if is_fav {
                            "★ 永久保留（不受配额清理）".into()
                        } else {
                            "按磁盘配额自动滚动".into()
                        },
                        p,
                    ))
                    .child(self.prop_row(
                        "录制时间",
                        format_unix_full(clip.modified_unix),
                        p,
                    ))
                    .child(self.prop_row("编码格式", clip.codec.clone(), p))
                    .child(self.prop_row(
                        "文件大小",
                        storage::format_bytes(clip.size_bytes),
                        p,
                    )),
            )
            // Bottom Delete Action with Favorite Protection + 2-click safety confirmation
            .when(!is_active_rec, |el| {
                el.child(div().h(px(1.)).bg(p.border_subtle)).child(if is_fav {
                    div()
                        .w_full()
                        .py_1p5()
                        .rounded(px(6.))
                        .bg(p.surface_subtle)
                        .border_1()
                        .border_color(p.border_subtle)
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_xs()
                        .text_color(p.text_muted)
                        .child("★ 已收藏受永久保护（取消收藏后可删）")
                        .into_any_element()
                } else {
                    Button::new("insp-delete")
                        .w_full()
                        .small()
                        .map(|b| if is_confirming { b.danger() } else { b.ghost() })
                        .label(if is_confirming {
                            "再次点击确认永久删除"
                        } else {
                            "删除此录像"
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let confirmed = this
                                .pending_delete_path
                                .as_deref()
                                .map(|s| s.eq_ignore_ascii_case(&p_del))
                                .unwrap_or(false);
                            if !confirmed {
                                this.pending_delete_path = Some(p_del.clone());
                                this.notice =
                                    format!("再次点击确认删除 {fname}").into();
                                cx.notify();
                                return;
                            }
                            this.pending_delete_path = None;
                            if this
                                .selected_clip
                                .as_ref()
                                .map(|s| s.path == p_del)
                                .unwrap_or(false)
                            {
                                this.preview_gen = this.preview_gen.wrapping_add(1);
                                this.preview_playing = false;
                                this.preview_player = None;
                                this.selected_clip = None;
                                this.preview_image = None;
                                this.clip_marks.clear();
                            }
                            match storage::delete_recording(&p_del) {
                                Ok(()) => {
                                    this.thumb_cache.remove(&p_del);
                                    this.thumb_attempted_meta.remove(&p_del);
                                    this.thumb_in_flight.remove(&p_del);
                                    this.marks_badge_cache.remove(&p_del);
                                    if this.inspected_clip_path.as_deref()
                                        == Some(p_del.as_str())
                                    {
                                        this.inspected_clip_path = None;
                                    }
                                    this.engine.refresh_recordings();
                                    this.recordings = this.engine.recordings();
                                    this.snap = this.engine.snapshot();
                                    this.notice = format!("已删除 {fname}").into();
                                }
                                Err(e) => {
                                    this.notice = e.into();
                                }
                            }
                            cx.notify();
                        }))
                        .into_any_element()
                })
            })
    }

    fn prop_row(&self, label: &'static str, value: String, p: &Palette) -> Div {
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .text_xs()
            .child(div().text_color(p.text_muted).child(label))
            .child(
                div()
                    .text_color(p.text_primary)
                    .font_medium()
                    .truncate()
                    .child(value),
            )
    }

    fn render_games(&self, p: &Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let query = self.search_query(cx);
        let watchlist = self.snap.config.game_watchlist.clone();
        let filtered_procs: Vec<&WindowProcess> = self
            .processes
            .iter()
            .filter(|pr| {
                query.is_empty()
                    || pr.exe_name.to_ascii_lowercase().contains(&query)
                    || pr.window_title.to_ascii_lowercase().contains(&query)
            })
            .collect();

        let installed_count = self.supported_games.iter().filter(|g| g.installed).count();
        let filtered_supported: Vec<&SupportedGameInfo> = self
            .supported_games
            .iter()
            .filter(|g| {
                query.is_empty()
                    || g.display_name.to_ascii_lowercase().contains(&query)
                    || g.exe_name.to_ascii_lowercase().contains(&query)
                    || g.matched_path.to_ascii_lowercase().contains(&query)
            })
            .collect();

        div()
            .flex()
            .flex_col()
            .gap_3()
            // 1. Supported Games & Auto-Matched Paths Card
            .child(
                self.card(p)
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .px_3p5()
                            .py_2p5()
                            .border_b_1()
                            .border_color(p.border_subtle)
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .flex()
                                    .items_baseline()
                                    .gap_2()
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_semibold()
                                            .text_color(p.text_primary)
                                            .child(format!(
                                                "支持的游戏与自动匹配路径（本机已检测到 {installed_count} / {} 款）",
                                                self.supported_games.len()
                                            )),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(p.text_muted)
                                            .child(""),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .gap_1p5()
                                    .child(
                                        Button::new("btn-add-all-installed")
                                            .primary()
                                            .xsmall()
                                            .label("一键监控已安装游戏")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                let mut added = 0usize;
                                                for g in &this.supported_games {
                                                    if g.installed {
                                                        let _ = this
                                                            .engine
                                                            .add_watchlist_game(g.exe_name.clone());
                                                        added += 1;
                                                    }
                                                }
                                                let detect_msg =
                                                    this.engine.detect_and_start_if_in_game();
                                                this.snap = this.engine.snapshot();
                                                this.draft = this.snap.config.clone();
                                                this.notice = if let Some(msg) = detect_msg {
                                                    format!("已监控 {added} 款游戏 · {msg}").into()
                                                } else {
                                                    format!(
                                                        "已将本机检测到的 {added} 款游戏加入自动监控名单"
                                                    )
                                                    .into()
                                                };
                                                cx.notify();
                                            })),
                                    )
                                    .child(
                                        Button::new("btn-rescan-games")
                                            .ghost()
                                            .xsmall()
                                            .label("重新扫描路径")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.supported_games =
                                                    this.engine.rescan_supported_games();
                                                let cnt = this
                                                    .supported_games
                                                    .iter()
                                                    .filter(|g| g.installed)
                                                    .count();
                                                this.notice = format!(
                                                    "路径扫描完成，共匹配到 {cnt} 款已安装游戏"
                                                )
                                                .into();
                                                cx.notify();
                                            })),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .px_3p5()
                            .py_1p5()
                            .border_b_1()
                            .border_color(p.border)
                            .bg(p.chrome_bg)
                            .flex()
                            .items_center()
                            .text_xs()
                            .text_color(p.text_muted)
                            .gap_3()
                            .child(div().w(px(188.)).flex_shrink_0().child("游戏"))
                            .child(div().w(px(168.)).flex_shrink_0().child("对局识别方式"))
                            .child(div().flex_1().min_w_0().child("游戏目录（支持手动设置）"))
                            .child(div().w(px(154.)).flex_shrink_0().text_right().child("操作")),
                    )
                    .children(filtered_supported.into_iter().enumerate().map(|(idx, g)| {
                        let game_id = g.id.clone();
                        let game_name = g.display_name.clone();
                        let exe_for_path = g.exe_name.clone();
                        let cur_path = g.matched_path.clone();
                        let exe_add = g.exe_name.clone();
                        let row_hover = p.row_hover;
                        let in_watch = self
                            .snap
                            .config
                            .game_watchlist
                            .iter()
                            .any(|w| w.eq_ignore_ascii_case(&g.exe_name));

                        div()
                            .id(("sup-game", idx))
                            .px_3p5()
                            .py_1p5()
                            .border_b_1()
                            .border_color(p.border_subtle)
                            .hover(move |s| s.bg(row_hover))
                            .flex()
                            .items_center()
                            .gap_3()
                            .text_xs()
                            .child(
                                div()
                                    .w(px(188.))
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .gap_1p5()
                                    .truncate()
                                    .child(div().size(px(6.)).flex_shrink_0().rounded_full().bg(if g.installed {
                                        p.success
                                    } else {
                                        p.border
                                    }))
                                    .child(
                                        div()
                                            .truncate()
                                            .font_medium()
                                            .text_color(if g.installed {
                                                p.text_primary
                                            } else {
                                                p.text_muted
                                            })
                                            .child(g.display_name.clone()),
                                    ),
                            )
                            .child(
                                div().w(px(168.)).flex_shrink_0().flex().child(
                                    div()
                                        .px_1p5()
                                        .py_0p5()
                                        .rounded(px(4.))
                                        .bg(p.pill_bg)
                                        .text_color(p.text_secondary)
                                        .truncate()
                                        .child(g.detector.badge()),
                                ),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(if g.installed {
                                        p.text_secondary
                                    } else {
                                        p.text_muted
                                    })
                                    .child(if g.installed {
                                        g.matched_path.clone()
                                    } else {
                                        format!("未检测到本机路径 ({})", g.exe_name)
                                    }),
                            )
                            .child(
                                div()
                                    .w(px(154.))
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .justify_end()
                                    .gap_1()
                                    .child(
                                        Button::new(("set-path-sup", idx))
                                            .ghost()
                                            .xsmall()
                                            .label(if g.installed { "改路径" } else { "设置路径" })
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.browse_game_path(
                                                    game_id.clone(),
                                                    game_name.clone(),
                                                    exe_for_path.clone(),
                                                    cur_path.clone(),
                                                    window,
                                                    cx,
                                                );
                                            })),
                                    )
                                    .child(
                                        Button::new(("add-sup", idx))
                                            .ghost()
                                            .xsmall()
                                            .label(if in_watch { "已监控" } else { "加入监控" })
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                let _ =
                                                    this.engine.add_watchlist_game(exe_add.clone());
                                                let detect_msg =
                                                    this.engine.detect_and_start_if_in_game();
                                                this.snap = this.engine.snapshot();
                                                this.draft = this.snap.config.clone();
                                                this.notice = if let Some(msg) = detect_msg {
                                                    format!("已加入监控：{exe_add} · {msg}").into()
                                                } else {
                                                    format!("已加入监控：{exe_add}").into()
                                                };
                                                cx.notify();
                                            })),
                                    ),
                            )
                    })),
            )
            // Compact Watchlist Strip
            .child(
                self.card(p)
                    .p_3()
                    .flex()
                    .flex_col()
                    .gap_2p5()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .flex()
                                    .items_baseline()
                                    .gap_2()
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_semibold()
                                            .text_color(p.text_primary)
                                            .child("自动开录监控名单"),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(p.text_muted)
                                            .child(""),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1p5()
                                    .child(div().w(px(210.)).child(Input::new(&self.input_new_game)))
                                    .child(
                                        Button::new("btn-add-watch")
                                            .primary()
                                            .small()
                                            .label("添加")
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                let val = this
                                                    .input_new_game
                                                    .read(cx)
                                                    .value()
                                                    .trim()
                                                    .to_string();
                                                if !val.is_empty() {
                                                    let _ =
                                                        this.engine.add_watchlist_game(val.clone());
                                                    this.snap = this.engine.snapshot();
                                                    this.draft = this.snap.config.clone();
                                                    this.input_new_game.update(cx, |s, cx| {
                                                        s.set_value("", window, cx);
                                                    });
                                                    this.notice =
                                                        format!("已加入监控：{val}").into();
                                                    cx.notify();
                                                }
                                            })),
                                    ),
                            ),
                    )
                    .child(div().flex().flex_wrap().gap_1p5().children(
                        watchlist.into_iter().enumerate().map(|(i, exe)| {
                            let exe_rm = exe.clone();
                            div()
                                .px_2()
                                .py_0p5()
                                .rounded(px(5.))
                                .border_1()
                                .border_color(p.border)
                                .bg(p.pill_bg)
                                .flex()
                                .items_center()
                                .gap_1p5()
                                .text_xs()
                                .text_color(p.text_secondary)
                                .child(exe)
                                .child(
                                    div()
                                        .id(("rm-w", i))
                                        .cursor_pointer()
                                        .text_color(p.text_muted)
                                        .child("×")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            let _ = this.engine.remove_watchlist_game(&exe_rm);
                                            this.snap = this.engine.snapshot();
                                            this.draft = this.snap.config.clone();
                                            cx.notify();
                                        })),
                                )
                        }),
                    )),
            )
            // Argus-style Running Processes Table
            .child(
                self.card(p)
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .px_3p5()
                            .py_2p5()
                            .border_b_1()
                            .border_color(p.border_subtle)
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_sm()
                                    .font_semibold()
                                    .text_color(p.text_primary)
                                    .child(format!("{} 个活动窗口进程", filtered_procs.len())),
                            )
                            .child(
                                Button::new("btn-proc-refresh")
                                    .ghost()
                                    .xsmall()
                                    .label("刷新")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.engine.refresh_processes();
                                        this.processes = this.engine.processes();
                                        cx.notify();
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .px_3p5()
                            .py_1p5()
                            .border_b_1()
                            .border_color(p.border)
                            .bg(p.chrome_bg)
                            .flex()
                            .items_center()
                            .text_xs()
                            .text_color(p.text_muted)
                            .child(div().w(px(210.)).child("名称"))
                            .child(div().w(px(64.)).child("PID"))
                            .child(div().flex_1().child("窗口标题"))
                            .child(div().w(px(64.)).child("状态"))
                            .child(div().w(px(155.)).text_right().child("操作")),
                    )
                    .children(filtered_procs.into_iter().enumerate().map(|(idx, proc)| {
                        let exe_add = proc.exe_name.clone();
                        let proc_rec = proc.clone();
                        let row_hover = p.row_hover;
                        let in_watch = self
                            .snap
                            .config
                            .game_watchlist
                            .iter()
                            .any(|w| w.eq_ignore_ascii_case(&proc.exe_name));

                        div()
                            .id(("proc-row", idx))
                            .px_3p5()
                            .py_1p5()
                            .border_b_1()
                            .border_color(p.border_subtle)
                            .hover(move |s| s.bg(row_hover))
                            .flex()
                            .items_center()
                            .text_xs()
                            .child(
                                div()
                                    .w(px(210.))
                                    .truncate()
                                    .font_medium()
                                    .text_color(p.text_primary)
                                    .child(proc.exe_name.clone()),
                            )
                            .child(
                                div()
                                    .w(px(64.))
                                    .text_color(p.text_muted)
                                    .child(proc.pid.to_string()),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .truncate()
                                    .text_color(p.text_secondary)
                                    .child(proc.window_title.clone()),
                            )
                            .child(
                                div()
                                    .w(px(64.))
                                    .text_color(if proc.is_fullscreen {
                                        p.accent
                                    } else {
                                        p.text_muted
                                    })
                                    .child(if proc.is_fullscreen {
                                        "全屏"
                                    } else if proc.is_foreground {
                                        "前台"
                                    } else {
                                        "运行中"
                                    }),
                            )
                            .child(
                                div()
                                    .w(px(155.))
                                    .flex()
                                    .justify_end()
                                    .gap_1()
                                    .child(
                                        Button::new(("watch-p", idx))
                                            .ghost()
                                            .xsmall()
                                            .label(if in_watch { "已监控" } else { "加入监控" })
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                let _ = this
                                                    .engine
                                                    .add_watchlist_game(exe_add.clone());
                                                this.snap = this.engine.snapshot();
                                                this.draft = this.snap.config.clone();
                                                this.notice =
                                                    format!("已加入监控：{exe_add}").into();
                                                cx.notify();
                                            })),
                                    )
                                    .child({
                                        let is_starting_this = self.rec_transition
                                            == Some(RecTransition::Starting)
                                            && self.rec_transition_hwnd == Some(proc.hwnd);
                                        let any_rec_busy = self.rec_transition.is_some();
                                        div()
                                            .relative()
                                            .rounded(px(6.))
                                            .overflow_hidden()
                                            .child(
                                                div()
                                                    .when(is_starting_this, |el| el.opacity(0.28))
                                                    .when(any_rec_busy && !is_starting_this, |el| {
                                                        el.opacity(0.62)
                                                    })
                                                    .child(
                                                        Button::new(("rec-p", idx))
                                                            .xsmall()
                                                            .label("录此窗口")
                                                            .on_click(cx.listener(
                                                                move |this, _, _, cx| {
                                                                    this.record_window(
                                                                        &proc_rec, cx,
                                                                    );
                                                                },
                                                            )),
                                                    ),
                                            )
                                            .when(is_starting_this, |el| {
                                                el.child(
                                                    div()
                                                        .id(("rec-p-mask", idx))
                                                        .occlude()
                                                        .absolute()
                                                        .inset_0()
                                                        .rounded(px(6.))
                                                        .bg(rgba(0x090b12c8))
                                                        .border_1()
                                                        .border_color(rgba(0xffffff38))
                                                        .cursor_default()
                                                        .flex()
                                                        .items_center()
                                                        .justify_center()
                                                        .gap_1()
                                                        .text_xs()
                                                        .font_semibold()
                                                        .text_color(rgb(0xffffff))
                                                        .child(
                                                            Spinner::new()
                                                                .icon(IconName::LoaderCircle)
                                                                .with_size(px(11.))
                                                                .color(Hsla::from(rgb(0xffffff))),
                                                        )
                                                        .child("启动中"),
                                                )
                                            })
                                    }),
                            )
                    })),
            )
    }

    // App chrome only: never draw these links over a recording or exported video.
    fn developer_credits(&self, p: &Palette, about: bool, cx: &mut Context<Self>) -> Div {
        let mut credits = div()
            .flex()
            .items_center()
            .gap_2()
            .text_size(px(if about { 12. } else { 11. }))
            .text_color(p.text_muted)
            .when(about, |d| d.flex_wrap())
            .child(
                div()
                    .rounded(px(4.))
                    .px_1p5()
                    .py(px(1.))
                    .bg(p.accent_soft)
                    .text_color(p.accent)
                    .font_semibold()
                    .child("B站"),
            );
        let accent = p.accent;
        for (index, (role, name, url)) in picker::CREDITS.into_iter().enumerate() {
            let id = if about { "about-credit" } else { "footer-credit" };
            credits = credits.child(
                div()
                    .id((id, index))
                    .occlude()
                    .flex()
                    .items_center()
                    .gap_1()
                    .py_1()
                    .cursor_pointer()
                    .text_color(p.text_secondary)
                    .hover(move |d| d.text_color(accent))
                    .child(role)
                    .child(div().font_medium().child(name))
                    .child(Icon::new(IconName::ExternalLink).size(px(11.)))
                    .on_click(cx.listener(move |_, _, _, cx| {
                        cx.stop_propagation();
                        cx.spawn(async move |this, cx| {
                            let result = cx
                                .background_executor()
                                .spawn(async move { picker::open_credit_blocking(index) })
                                .await;
                            let _ = this.update(cx, |this, cx| {
                                if matches!(result, Ok(true)) {
                                    this.show_toast(format!("已请求浏览器打开 {name} 的 B站主页"), false, cx);
                                } else {
                                    this.show_toast(format!("浏览器打开失败，请访问 {url}"), true, cx);
                                }
                            });
                        }).detach();
                    })),
            );
        }
        credits
    }

    fn render_settings(
        &self,
        p: &Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let is_h264 = self.draft.codec == VideoCodec::H264;
        let is_mon = self.draft.capture_mode == CaptureMode::Monitor;
        let sec = self.settings_section;

        let nav_items: &[(SettingsSection, IconName, &'static str)] = &[
            (SettingsSection::Appearance, IconName::Sun, "外观与主题"),
            (SettingsSection::Video, IconName::Play, "视频与编码"),
            (SettingsSection::Audio, IconName::Mic, "音频与声道"),
            (SettingsSection::Automation, IconName::Bot, "自动录制与对局"),
            (SettingsSection::Storage, IconName::HardDrive, "存储与路径"),
            (SettingsSection::Share, IconName::Globe, "在线分享"),
            (SettingsSection::About, IconName::RefreshCw, "关于与更新"),
        ];

        let section_title = match sec {
            SettingsSection::Appearance => "外观与主题",
            SettingsSection::Video => "视频与编码",
            SettingsSection::Audio => "音频与声道",
            SettingsSection::Automation => "自动录制与对局",
            SettingsSection::Storage => "存储与路径",
            SettingsSection::Share => "在线分享",
            SettingsSection::About => "关于与更新",
        };

        let ind_heights: Vec<f32> = nav_items
            .iter()
            .map(|&(target, _, label)| {
                spring(
                    ("set-nav-ind", label),
                    if sec == target { 16.0f32 } else { 0.0f32 },
                    cx.theme().motion_tokens().spring_control,
                    window,
                    cx,
                )
            })
            .collect();

        div()
            .flex_1()
            .min_h_0()
            .w_full()
            .flex()
            .items_stretch()
            .gap_5()
            // Left Argus-style settings category rail (pinned independently from right scroll)
            .child(
                div()
                    .id("settings-nav-scroll")
                    .w(px(196.))
                    .flex_shrink_0()
                    .h_full()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .children(
                        nav_items
                            .iter()
                            .enumerate()
                            .map(|(ni, &(target, ref icon, label))| {
                                let active = sec == target;
                                let hover_bg = p.row_hover;
                                let icon = icon.clone();
                                let ind_h = ind_heights[ni].max(0.0);
                                div()
                                    .id(("set-nav", target as usize))
                                    .cursor_pointer()
                                    .h(px(36.))
                                    .px_2p5()
                                    .rounded(px(6.))
                                    .flex()
                                    .items_center()
                                    .gap_2p5()
                                    .map(|d| {
                                        if active {
                                            d.bg(p.card_bg)
                                                .border_1()
                                                .border_color(p.border_subtle)
                                                .font_semibold()
                                                .text_color(p.text_primary)
                                        } else {
                                            d.border_1()
                                                .border_color(rgb(0x000000).opacity(0.0))
                                                .text_color(p.text_secondary)
                                                .hover(move |s| s.bg(hover_bg))
                                        }
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if this.settings_section != target {
                                            this.settings_section = target;
                                            this.settings_anim_gen =
                                                this.settings_anim_gen.wrapping_add(1);
                                            cx.notify();
                                        }
                                    }))
                                    .child(
                                        div()
                                            .w(px(3.))
                                            .h(px(ind_h))
                                            .rounded_full()
                                            .bg(p.accent),
                                    )
                                    .child(Icon::new(icon).size(px(15.)))
                                    .child(div().text_sm().child(label))
                            }),
                        ),
                    ),
            )
            // Right Fluent single-row settings stack with independent scroll & smooth section transition
            .child(
                div()
                    .id(("settings-content-scroll", sec as usize))
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .h_full()
                    .overflow_y_scroll()
                    .pr_1()
                    .child(
                        EffectTransition::new(Duration::from_millis(160))
                            .ease(ease_out_cubic)
                            .slide_y(px(6.), px(0.))
                            .fade(0.0, 1.0)
                            .apply(
                                div()
                                    .relative()
                                    .w_full()
                                    .max_w(px(860.))
                                    .flex()
                                    .flex_col()
                                    .gap_2()
                    // Section Header + Persistent Save Button
                    .child(
                        div()
                            .pb_2()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap_0p5()
                                    .child(
                                        div()
                                            .text_base()
                                            .font_semibold()
                                            .text_color(p.text_primary)
                                            .child(section_title),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(p.text_muted)
                                            .child(""),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .when_some(
                                        self.settings_save_badge.clone(),
                                        |el, (msg, is_err, _)| {
                                            let badge_color =
                                                if is_err { p.danger } else { p.success };
                                            el.child(
                                                div()
                                                    .px_2p5()
                                                    .py_1()
                                                    .rounded_full()
                                                    .bg(p.card_bg)
                                                    .border_1()
                                                    .border_color(badge_color)
                                                    .flex()
                                                    .items_center()
                                                    .gap_1()
                                                    .text_xs()
                                                    .font_semibold()
                                                    .text_color(badge_color)
                                                    .when(!is_err, |el| {
                                                        el.child(
                                                            Icon::new(IconName::CircleCheck)
                                                                .size(px(12.)),
                                                        )
                                                    })
                                                    .child(msg),
                                            )
                                        },
                                    )
                                    .child(
                                        Button::new("btn-save-cfg")
                                            .primary()
                                            .small()
                                            .label("保存设置")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.save_settings(cx);
                                            })),
                                    ),
                            ),
                    )
                    .when(sec == SettingsSection::Appearance, |el| {
                        let is_dark = self.draft.dark_mode;
                        let cur_preset = self.draft.theme_preset.clone();
                        let cur_hex = self.draft.accent_hex.clone();
                        let swatches: &[(&'static str, &'static str, u32)] = &[
                            ("幻影紫", "#7C5CFF", 0x7c5cff),
                            ("赛博青", "#06B6D4", 0x06b6d4),
                            ("战术金", "#F59E0B", 0xf59e0b),
                            ("绯红", "#F43F5E", 0xf43f5e),
                            ("翡翠绿", "#10B981", 0x10b981),
                            ("极地蓝", "#38BDF8", 0x38bdf8),
                            ("霓虹粉", "#EC4899", 0xec4899),
                            ("烈焰橙", "#F97316", 0xf97316),
                        ];
                        el.child(
                            self.card(p)
                                .p_4()
                                .flex()
                                .flex_col()
                                .gap_3()
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .child(
                                            div()
                                                .flex()
                                                .flex_col()
                                                .gap_0p5()
                                                .child(
                                                    div()
                                                        .text_sm()
                                                        .font_semibold()
                                                        .text_color(p.text_primary)
                                                        .child("明暗模式"),
                                                )
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(p.text_muted)
                                                        .child("深色影院模式专为暗光游戏场景优化，点击立即切换并保存"),
                                                ),
                                        )
                                        .child(
                                            self.segmented_track(p)
                                                .child(
                                                    self.seg_opt("theme-mode-dark", "深色影院", is_dark, p)
                                                        .on_click(cx.listener(|this, _, window, cx| {
                                                            this.draft.dark_mode = true;
                                                            Theme::change(ThemeMode::Dark, Some(window), cx);
                                                            this.engine.update_config(this.draft.clone());
                                                            cx.notify();
                                                        })),
                                                )
                                                .child(
                                                    self.seg_opt("theme-mode-light", "浅色极简", !is_dark, p)
                                                        .on_click(cx.listener(|this, _, window, cx| {
                                                            this.draft.dark_mode = false;
                                                            Theme::change(ThemeMode::Light, Some(window), cx);
                                                            this.engine.update_config(this.draft.clone());
                                                            cx.notify();
                                                        })),
                                                ),
                                        ),
                                ),
                        )
                        .child(
                            self.card(p)
                                .p_4()
                                .flex()
                                .flex_col()
                                .gap_3()
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap_0p5()
                                        .child(
                                            div()
                                                .text_sm()
                                                .font_semibold()
                                                .text_color(p.text_primary)
                                                .child("预设主题色板"),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(p.text_muted)
                                                .child("切换整套背景层级、导航条、剪辑音频波形与高亮配色（点击即时生效）"),
                                        ),
                                )
                                .child(
                                    div()
                                        .grid()
                                        .grid_cols(3)
                                        .gap_2p5()
                                        .children(THEME_PRESETS.iter().enumerate().map(|(pi, preset)| {
                                            let active = cur_preset.eq_ignore_ascii_case(preset.id);
                                            let pid = preset.id;
                                            let pname = preset.name;
                                            let pdesc = preset.desc;
                                            div()
                                                .id(("theme-preset-card", pi))
                                                .cursor_pointer()
                                                .p_3()
                                                .rounded(px(10.))
                                                .bg(rgb(preset.card_bg))
                                                .border_2()
                                                .border_color(if active {
                                                    rgb(preset.accent)
                                                } else {
                                                    rgb(preset.border)
                                                })
                                                .flex()
                                                .flex_col()
                                                .gap_2()
                                                .on_click(cx.listener(move |this, _, window, cx| {
                                                    this.draft.theme_preset = pid.to_string();
                                                    this.draft.dark_mode = true;
                                                    Theme::change(ThemeMode::Dark, Some(window), cx);
                                                    this.engine.update_config(this.draft.clone());
                                                    this.notice = format!("已切换主题：{pname}").into();
                                                    cx.notify();
                                                }))
                                                // Visual color swatch preview strip
                                                .child(
                                                    div()
                                                        .w_full()
                                                        .h(px(28.))
                                                        .rounded(px(6.))
                                                        .overflow_hidden()
                                                        .border_1()
                                                        .border_color(rgb(preset.border))
                                                        .flex()
                                                        .child(div().flex_1().h_full().bg(rgb(preset.app_bg)))
                                                        .child(div().flex_1().h_full().bg(rgb(preset.chrome_bg)))
                                                        .child(div().flex_1().h_full().bg(rgb(preset.surface_subtle)))
                                                        .child(div().w(px(26.)).h_full().bg(rgb(preset.accent))),
                                                )
                                                .child(
                                                    div()
                                                        .flex()
                                                        .items_center()
                                                        .justify_between()
                                                        .child(
                                                            div()
                                                                .text_xs()
                                                                .font_bold()
                                                                .text_color(rgb(0xedf0f7))
                                                                .child(pname),
                                                        )
                                                        .when(active, |d| {
                                                            d.child(
                                                                div()
                                                                    .px_1p5()
                                                                    .py(px(1.))
                                                                    .rounded(px(4.))
                                                                    .bg(rgb(preset.accent))
                                                                    .text_size(px(10.))
                                                                    .font_bold()
                                                                    .text_color(rgb(0xffffff))
                                                                    .child("使用中"),
                                                            )
                                                        }),
                                                )
                                                .child(
                                                    div()
                                                        .text_size(px(11.))
                                                        .text_color(rgb(0x9ca4ba))
                                                        .child(pdesc),
                                                )
                                        })),
                                ),
                        )
                        .child(
                            self.card(p)
                                .p_4()
                                .flex()
                                .flex_col()
                                .gap_3()
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap_0p5()
                                        .child(
                                            div()
                                                .text_sm()
                                                .font_semibold()
                                                .text_color(p.text_primary)
                                                .child("自定义主强调色 (Accent Color)"),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(p.text_muted)
                                                .child("可独立覆盖任意主题的按钮、选中态、波形和裁剪选区颜色；支持输入任意 #RRGGBB"),
                                        ),
                                )
                                // Quick Accent Swatches
                                .child(
                                    div()
                                        .flex()
                                        .flex_wrap()
                                        .items_center()
                                        .gap_2()
                                        .children(swatches.iter().enumerate().map(|(si, &(sname, shex, srgb))| {
                                            let selected = cur_hex.eq_ignore_ascii_case(shex);
                                            div()
                                                .id(("accent-swatch", si))
                                                .cursor_pointer()
                                                .px_2p5()
                                                .py_1p5()
                                                .rounded(px(8.))
                                                .bg(if selected { p.accent_soft } else { Hsla::from(p.surface_subtle) })
                                                .border_1()
                                                .border_color(if selected { p.accent } else { p.border_subtle })
                                                .flex()
                                                .items_center()
                                                .gap_1p5()
                                                .on_click(cx.listener(move |this, _, window, cx| {
                                                    this.draft.accent_hex = shex.to_string();
                                                    this.input_accent_hex.update(cx, |s, cx| {
                                                        s.set_value(shex.to_string(), window, cx);
                                                    });
                                                    this.engine.update_config(this.draft.clone());
                                                    this.notice = format!("已应用自定义强调色：{sname} ({shex})").into();
                                                    cx.notify();
                                                }))
                                                .child(div().size(px(12.)).rounded_full().bg(rgb(srgb)))
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .font_medium()
                                                        .text_color(p.text_primary)
                                                        .child(sname),
                                                )
                                        })),
                                )
                                // Custom HEX input row
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_2()
                                        .child(
                                            div()
                                                .size(px(28.))
                                                .rounded(px(7.))
                                                .bg(p.accent)
                                                .border_1()
                                                .border_color(p.border),
                                        )
                                        .child(div().w(px(200.)).child(Input::new(&self.input_accent_hex).small()))
                                        .child(
                                            Button::new("btn-apply-hex")
                                                .primary()
                                                .small()
                                                .label("应用 HEX")
                                                .on_click(cx.listener(|this, _, window, cx| {
                                                    let raw = this.input_accent_hex.read(cx).value().trim().to_string();
                                                    if raw.is_empty() {
                                                        this.draft.accent_hex.clear();
                                                        this.engine.update_config(this.draft.clone());
                                                        this.notice = "已恢复主题默认强调色".into();
                                                    } else if parse_hex_rgb(&raw).is_some() {
                                                        let norm = if raw.starts_with('#') {
                                                            raw.to_uppercase()
                                                        } else {
                                                            format!("#{}", raw.to_uppercase())
                                                        };
                                                        this.draft.accent_hex = norm.clone();
                                                        this.input_accent_hex.update(cx, |s, cx| {
                                                            s.set_value(norm.clone(), window, cx);
                                                        });
                                                        this.engine.update_config(this.draft.clone());
                                                        this.notice = format!("已应用强调色 {norm}").into();
                                                    } else {
                                                        this.notice = "HEX 格式无效，请输入如 #7C5CFF 或 #00E5FF".into();
                                                    }
                                                    cx.notify();
                                                })),
                                        )
                                        .child(
                                            Button::new("btn-reset-hex")
                                                .ghost()
                                                .small()
                                                .label("恢复主题默认色")
                                                .on_click(cx.listener(|this, _, window, cx| {
                                                    this.draft.accent_hex.clear();
                                                    this.input_accent_hex.update(cx, |s, cx| {
                                                        s.set_value(String::new(), window, cx);
                                                    });
                                                    this.engine.update_config(this.draft.clone());
                                                    this.notice = "已恢复当前主题预设的默认强调色".into();
                                                    cx.notify();
                                                })),
                                        ),
                                ),
                        )
                    })
                    .when(sec == SettingsSection::Video, |el| {
                        el.child(self.setting_row(
                            IconName::Cpu,
                            "硬件编码格式",
                            "",
                            self.segmented_track(p)
                                .child(
                                    self.seg_opt("codec-h264", "H.264 (AVC)", is_h264, p).on_click(
                                        cx.listener(|this, _, _, cx| {
                                            this.draft.codec = VideoCodec::H264;
                                            cx.notify();
                                        }),
                                    ),
                                )
                                .child(
                                    self.seg_opt("codec-hevc", "HEVC (H.265)", !is_h264, p)
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.draft.codec = VideoCodec::Hevc;
                                            cx.notify();
                                        })),
                                ),
                            p,
                        ))
                        .child(self.setting_row(
                            IconName::RefreshCw,
                            "目标帧率",
                            "",
                            self.segmented_track(p).children([30u32, 60, 120].into_iter().map(
                                |fps| {
                                    let sel = self.draft.fps == fps;
                                    self.seg_opt(
                                        ("fps-btn", fps as usize),
                                        format!("{fps} FPS"),
                                        sel,
                                        p,
                                    )
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.draft.fps = fps;
                                        cx.notify();
                                    }))
                                },
                            )),
                            p,
                        ))
                        .child(self.setting_row(
                            IconName::Settings2,
                            "目标码率",
                            "",
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(div().w(px(120.)).child(Input::new(&self.input_bitrate)))
                                .child(div().text_xs().text_color(p.text_muted).child("kbps")),
                            p,
                        ))
                        .child(self.setting_row(
                            IconName::Frame,
                            "画面捕获模式",
                            "「仅游戏窗口」不录桌宠/置顶浮窗；若游戏以管理员运行，请同样以管理员启动 Vigil",
                            self.segmented_track(p)
                                .child(
                                    self.seg_opt("cap-mon", "主显示器", is_mon, p).on_click(
                                        cx.listener(|this, _, _, cx| {
                                            this.draft.capture_mode = CaptureMode::Monitor;
                                            let mut persisted = this.snap.config.clone();
                                            persisted.capture_mode = CaptureMode::Monitor;
                                            match this.engine.update_config(persisted) {
                                                Ok(()) => {
                                                    this.snap.config.capture_mode = CaptureMode::Monitor;
                                                    this.show_toast("已切换并保存：主显示器捕获", false, cx);
                                                }
                                                Err(e) => {
                                                    this.show_toast(format!("保存失败：{e}"), true, cx);
                                                }
                                            }
                                        }),
                                    ),
                                )
                                .child(
                                    self.seg_opt("cap-win", "仅游戏窗口", !is_mon, p).on_click(
                                        cx.listener(|this, _, _, cx| {
                                            this.draft.capture_mode = CaptureMode::GameWindow;
                                            let mut persisted = this.snap.config.clone();
                                            persisted.capture_mode = CaptureMode::GameWindow;
                                            match this.engine.update_config(persisted) {
                                                Ok(()) => {
                                                    this.snap.config.capture_mode = CaptureMode::GameWindow;
                                                    this.show_toast("已切换并保存：仅游戏窗口捕获（下次录制生效）", false, cx);
                                                }
                                                Err(e) => {
                                                    this.show_toast(format!("保存失败：{e}"), true, cx);
                                                }
                                            }
                                        }),
                                    ),
                                ),
                            p,
                        ))
                    })
                    .when(sec == SettingsSection::Audio, |el| {
                        let is_all_sys = self.draft.audio_mode == AudioCaptureMode::AllSystem;
                        let sys_pct = (self.draft.sys_audio_volume * 100.0).round() as u32;
                        let mic_pct = (self.draft.mic_audio_volume * 100.0).round() as u32;
                        let presets = ["Discord.exe", "KOOK.exe", "QQ.exe", "ts3client_win64.exe"];

                        el.child(self.setting_row(
                            IconName::Bell,
                            "录制游戏 / 软件声音",
                            "",
                            Switch::new("sw-sys-audio")
                                .checked(self.draft.capture_system_audio)
                                .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                    this.draft.capture_system_audio = *checked;
                                    cx.notify();
                                })),
                            p,
                        ))
                        .when(self.draft.capture_system_audio, |el| {
                            el.child(self.setting_row(
                                IconName::Settings2,
                                "音频捕获声道模式",
                                "",
                                self.segmented_track(p)
                                    .child(
                                        self.seg_opt(
                                            "audio-all-sys",
                                            "全部系统声音",
                                            is_all_sys,
                                            p,
                                        )
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.draft.audio_mode = AudioCaptureMode::AllSystem;
                                            cx.notify();
                                        })),
                                    )
                                    .child(
                                        self.seg_opt(
                                            "audio-per-app",
                                            "仅指定软件",
                                            !is_all_sys,
                                            p,
                                        )
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.draft.audio_mode = AudioCaptureMode::PerApp;
                                            cx.notify();
                                        })),
                                    ),
                                p,
                            ))
                            .when(!is_all_sys, |el| {
                                el.child(self.setting_row(
                                    IconName::Bot,
                                    "自动捕获当前录制的游戏声音",
                                    "",
                                    Switch::new("sw-audio-active-game")
                                        .checked(self.draft.audio_include_active_game)
                                        .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                            this.draft.audio_include_active_game = *checked;
                                            cx.notify();
                                        })),
                                    p,
                                ))
                                .child(
                                    self.card(p)
                                        .px_4()
                                        .py_3()
                                        .flex()
                                        .flex_col()
                                        .gap_2p5()
                                        .child(
                                            div()
                                                .flex()
                                                .flex_col()
                                                .gap_0p5()
                                                .child(
                                                    div()
                                                        .text_sm()
                                                        .font_medium()
                                                        .text_color(p.text_primary)
                                                        .child("附加软件声道白名单（如 Discord / 语音软件）"),
                                                )
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(p.text_muted)
                                                        .child(""),
                                                ),
                                        )
                                        // Current whitelist chips (click x to remove)
                                        .child(
                                            div()
                                                .flex()
                                                .flex_wrap()
                                                .gap_1p5()
                                                .children(
                                                    self.draft
                                                        .audio_app_whitelist
                                                        .iter()
                                                        .enumerate()
                                                        .map(|(ai, exe)| {
                                                            let exe_rm = exe.clone();
                                                            div()
                                                                .id(("rm-audio-app", ai))
                                                                .cursor_pointer()
                                                                .px_2p5()
                                                                .py_1()
                                                                .rounded(px(6.))
                                                                .bg(p.accent)
                                                                .text_xs()
                                                                .font_medium()
                                                                .text_color(rgb(0xffffff))
                                                                .flex()
                                                                .items_center()
                                                                .gap_1p5()
                                                                .child(exe.clone())
                                                                .child("×")
                                                                .on_click(cx.listener(
                                                                    move |this, _, _, cx| {
                                                                        this.draft
                                                                            .audio_app_whitelist
                                                                            .retain(|x| {
                                                                                !x.eq_ignore_ascii_case(
                                                                                    &exe_rm,
                                                                                )
                                                                            });
                                                                        cx.notify();
                                                                    },
                                                                ))
                                                        }),
                                                ),
                                        )
                                        // Add custom exe input + quick preset pills
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap_2()
                                                .child(
                                                    div()
                                                        .flex_1()
                                                        .child(Input::new(&self.input_audio_app).small()),
                                                )
                                                .child(
                                                    Button::new("btn-add-audio-app")
                                                        .small()
                                                        .label("添加软件")
                                                        .on_click(cx.listener(
                                                            |this, _, window, cx| {
                                                                let raw = this
                                                                    .input_audio_app
                                                                    .read(cx)
                                                                    .value()
                                                                    .trim()
                                                                    .to_string();
                                                                if !raw.is_empty() {
                                                                    let exe = if raw
                                                                        .to_ascii_lowercase()
                                                                        .ends_with(".exe")
                                                                    {
                                                                        raw
                                                                    } else {
                                                                        format!("{raw}.exe")
                                                                    };
                                                                    if !this
                                                                        .draft
                                                                        .audio_app_whitelist
                                                                        .iter()
                                                                        .any(|x| {
                                                                            x.eq_ignore_ascii_case(
                                                                                &exe,
                                                                            )
                                                                        })
                                                                    {
                                                                        this.draft
                                                                            .audio_app_whitelist
                                                                            .push(exe);
                                                                    }
                                                                    this.input_audio_app.update(
                                                                        cx,
                                                                        |s, cx| {
                                                                            s.set_value(
                                                                                "", window, cx,
                                                                            );
                                                                        },
                                                                    );
                                                                    cx.notify();
                                                                }
                                                            },
                                                        )),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .flex()
                                                .flex_wrap()
                                                .items_center()
                                                .gap_1p5()
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(p.text_muted)
                                                        .child("常用语音快捷添加："),
                                                )
                                                .children(presets.into_iter().enumerate().map(
                                                    |(pi, preset)| {
                                                        let exists = self
                                                            .draft
                                                            .audio_app_whitelist
                                                            .iter()
                                                            .any(|x| {
                                                                x.eq_ignore_ascii_case(preset)
                                                            });
                                                        div()
                                                            .id(("preset-audio", pi))
                                                            .cursor_pointer()
                                                            .px_2()
                                                            .py_0p5()
                                                            .rounded(px(5.))
                                                            .bg(p.surface_subtle)
                                                            .border_1()
                                                            .border_color(p.border)
                                                            .text_xs()
                                                            .text_color(if exists {
                                                                p.text_muted
                                                            } else {
                                                                p.text_secondary
                                                            })
                                                            .child(if exists {
                                                                format!("✓ {preset}")
                                                            } else {
                                                                format!("+ {preset}")
                                                            })
                                                            .on_click(cx.listener(
                                                                move |this, _, _, cx| {
                                                                    if !this
                                                                        .draft
                                                                        .audio_app_whitelist
                                                                        .iter()
                                                                        .any(|x| {
                                                                            x.eq_ignore_ascii_case(
                                                                                preset,
                                                                            )
                                                                        })
                                                                    {
                                                                        this.draft
                                                                            .audio_app_whitelist
                                                                            .push(
                                                                                preset.to_string(),
                                                                            );
                                                                        cx.notify();
                                                                    }
                                                                },
                                                            ))
                                                    },
                                                )),
                                        ),
                                )
                            })
                            .child(self.setting_row(
                                IconName::Bell,
                                "游戏 / 软件音量增益",
                                "",
                                div()
                                    .w(px(230.))
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div().flex_1().child(
                                            Slider::new(&self.slider_sys_vol)
                                                .horizontal()
                                                .w_full()
                                                .bg(p.accent),
                                        ),
                                    )
                                    .child(
                                        div()
                                            .w(px(42.))
                                            .text_xs()
                                            .text_right()
                                            .font_semibold()
                                            .text_color(p.text_primary)
                                            .child(format!("{sys_pct}%")),
                                    ),
                                p,
                            ))
                        })
                        .child(self.setting_row(
                            IconName::Mic,
                            "混入麦克风",
                            "",
                            Switch::new("sw-mic-audio")
                                .checked(self.draft.capture_mic_audio)
                                .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                    this.draft.capture_mic_audio = *checked;
                                    cx.notify();
                                })),
                            p,
                        ))
                        .when(self.draft.capture_mic_audio, |el| {
                            el.child(
                                self.card(p)
                                    .px_4()
                                    .py_3()
                                    .flex()
                                    .flex_col()
                                    .gap_2p5()
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .gap_3()
                                                    .child(
                                                        div()
                                                            .size(px(30.))
                                                            .rounded(px(7.))
                                                            .bg(p.surface_subtle)
                                                            .border_1()
                                                            .border_color(p.border_subtle)
                                                            .flex()
                                                            .items_center()
                                                            .justify_center()
                                                            .text_color(p.text_secondary)
                                                            .child(
                                                                Icon::new(IconName::Mic)
                                                                    .size(px(16.)),
                                                            ),
                                                    )
                                                    .child(
                                                        div()
                                                            .flex()
                                                            .flex_col()
                                                            .gap_0p5()
                                                            .child(
                                                                div()
                                                                    .text_sm()
                                                                    .font_medium()
                                                                    .text_color(p.text_primary)
                                                                    .child("麦克风输入设备"),
                                                            )
                                                            .child(
                                                                div()
                                                                    .text_xs()
                                                                    .text_color(p.text_muted)
                                                                    .child(""),
                                                            ),
                                                    ),
                                            )
                                            .child(
                                                Button::new("btn-refresh-mics")
                                                    .ghost()
                                                    .xsmall()
                                                    .icon(IconName::RefreshCw)
                                                    .label("刷新设备")
                                                    .on_click(cx.listener(|this, _, _, cx| {
                                                        this.mic_devices = audio::list_mic_devices();
                                                        this.notice = format!(
                                                            "已刷新，检测到 {} 个可用麦克风",
                                                            this.mic_devices.len()
                                                        )
                                                        .into();
                                                        cx.notify();
                                                    })),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .flex_wrap()
                                            .gap_1p5()
                                            .child({
                                                let sel = self.draft.mic_device_id.is_empty();
                                                self.filter_pill(
                                                    "mic-dev-default",
                                                    "跟随 Windows 默认麦克风",
                                                    sel,
                                                    p,
                                                )
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.draft.mic_device_id.clear();
                                                    cx.notify();
                                                }))
                                            })
                                            .children(self.mic_devices.iter().enumerate().map(
                                                |(mi, dev)| {
                                                    let sel = self.draft.mic_device_id == dev.id;
                                                    let dev_id = dev.id.clone();
                                                    let label = if dev.is_default {
                                                        format!("{} (默认)", dev.name)
                                                    } else {
                                                        dev.name.clone()
                                                    };
                                                    self.filter_pill(
                                                        ("mic-dev", mi),
                                                        label,
                                                        sel,
                                                        p,
                                                    )
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        this.draft.mic_device_id = dev_id.clone();
                                                        cx.notify();
                                                    }))
                                                },
                                            )),
                                    ),
                            )
                            .child(self.setting_row(
                                IconName::Mic,
                                "麦克风音量增益",
                                "",
                                div()
                                    .w(px(230.))
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div().flex_1().child(
                                            Slider::new(&self.slider_mic_vol)
                                                .horizontal()
                                                .w_full()
                                                .bg(p.purple),
                                        ),
                                    )
                                    .child(
                                        div()
                                            .w(px(42.))
                                            .text_xs()
                                            .text_right()
                                            .font_semibold()
                                            .text_color(p.text_primary)
                                            .child(format!("{mic_pct}%")),
                                    ),
                                p,
                            ))
                        })
                    })
                    .when(sec == SettingsSection::Automation, |el| {
                        el.child(self.setting_row(
                            IconName::Play,
                            "开机自启动（静默进托盘）",
                            "",
                            Switch::new("sw-autostart")
                                .checked(self.autostart_enabled)
                                .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                    match autostart::set_enabled(*checked) {
                                        Ok(()) => {
                                            this.autostart_enabled = *checked;
                                            this.notice = if *checked {
                                                "已开启开机静默自启（Vigil --tray）".into()
                                            } else {
                                                "已关闭开机自启动".into()
                                            };
                                        }
                                        Err(e) => {
                                            this.notice = e.into();
                                        }
                                    }
                                    cx.notify();
                                })),
                            p,
                        ))
                        .child(self.setting_row(
                            IconName::Star,
                            "局内高光打点热键",
                            "录制任意游戏时按下立即在当前秒打金色高光书签（原生 RegisterHotKey，零反作弊风险）",
                            self.segmented_track(p)
                                .children(
                                    ["F8", "F9", "F10", "Ctrl+F8", "Alt+M", "Off"]
                                        .into_iter()
                                        .enumerate()
                                        .map(|(hi, key_opt)| {
                                            let active = self
                                                .draft
                                                .bookmark_hotkey
                                                .eq_ignore_ascii_case(key_opt);
                                            let label = if key_opt == "Off" { "关闭" } else { key_opt };
                                            let key_owned = key_opt.to_string();
                                            self.seg_opt(("bk-hk", hi), label, active, p)
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.draft.bookmark_hotkey = key_owned.clone();
                                                    cx.notify();
                                                }))
                                        }),
                                ),
                            p,
                        ))
                        .child(self.setting_row(
                            IconName::Bell,
                            "高光打点轻提示音",
                            "按下热键成功打点后播放极轻双音滴声，不切屏不打扰游戏",
                            Switch::new("sw-bk-sound")
                                .checked(self.draft.bookmark_sound)
                                .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                    this.draft.bookmark_sound = *checked;
                                    cx.notify();
                                })),
                            p,
                        ))
                        .child(self.setting_row(
                            IconName::Star,
                            "游戏启动时自动录制",
                            "",
                            Switch::new("sw-auto-rec")
                                .checked(self.draft.auto_record)
                                .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                    this.draft.auto_record = *checked;
                                    cx.notify();
                                })),
                            p,
                        ))
                        .child(self.setting_row(
                            IconName::CircleCheck,
                            "仅对局时录制",
                            "",
                            Switch::new("sw-smart-match")
                                .checked(self.draft.smart_match_only)
                                .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                    this.draft.smart_match_only = *checked;
                                    cx.notify();
                                })),
                            p,
                        ))
                        .child(self.setting_row(
                            IconName::LoaderCircle,
                            "进图确认延迟 / 回合停录宽限",
                            "",
                            div()
                                .flex()
                                .items_center()
                                .gap_1p5()
                                .child(
                                    div()
                                        .w(px(64.))
                                        .child(Input::new(&self.input_match_delay).small()),
                                )
                                .child(div().text_xs().text_color(p.text_muted).child("/"))
                                .child(
                                    div()
                                        .w(px(64.))
                                        .child(Input::new(&self.input_lobby_grace).small()),
                                )
                                .child(div().text_xs().text_color(p.text_muted).child("秒")),
                            p,
                        ))
                        .child(self.setting_row(
                            IconName::Frame,
                            "自动识别全屏应用",
                            "",
                            Switch::new("sw-auto-fs")
                                .checked(self.draft.auto_detect_fullscreen)
                                .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                    this.draft.auto_detect_fullscreen = *checked;
                                    cx.notify();
                                })),
                            p,
                        ))
                        .child(self.setting_row(
                            IconName::LoaderCircle,
                            "游戏退出宽限停录",
                            "",
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(div().w(px(90.)).child(Input::new(&self.input_grace_sec)))
                                .child(div().text_xs().text_color(p.text_muted).child("秒")),
                            p,
                        ))
                    })
                    .when(sec == SettingsSection::Storage, |el| {
                        el.child(
                            self.card(p)
                                .px_4()
                                .py_3()
                                .flex()
                                .flex_col()
                                .gap_2()
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_3()
                                        .child(
                                            div()
                                                .size(px(30.))
                                                .rounded(px(7.))
                                                .bg(p.surface_subtle)
                                                .border_1()
                                                .border_color(p.border_subtle)
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .text_color(p.text_secondary)
                                                .child(Icon::new(IconName::FolderOpen).size(px(16.))),
                                        )
                                        .child(
                                            div()
                                                .flex()
                                                .flex_col()
                                                .gap_0p5()
                                                .child(
                                                    div()
                                                        .text_sm()
                                                        .font_medium()
                                                        .text_color(p.text_primary)
                                                        .child("录像保存目录"),
                                                )
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(p.text_muted)
                                                        .child(""),
                                                ),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_2()
                                        .child(
                                            div()
                                                .flex_1()
                                                .child(Input::new(&self.input_output_dir)),
                                        )
                                        .child(
                                            Button::new("btn-browse-output")
                                                .small()
                                                .icon(IconName::FolderOpen)
                                                .label("浏览...")
                                                .on_click(cx.listener(|this, _, window, cx| {
                                                    this.browse_folder_for(
                                                        0,
                                                        "选择录像保存目录",
                                                        window,
                                                        cx,
                                                    );
                                                })),
                                        ),
                                ),
                        )
                        .child(self.setting_row(
                            IconName::HardDrive,
                            "最大磁盘配额",
                            "",
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(div().w(px(100.)).child(Input::new(&self.input_max_gb)))
                                .child(div().text_xs().text_color(p.text_muted).child("GB")),
                            p,
                        ))
                        .child(
                            self.card(p)
                                .px_4()
                                .py_3()
                                .flex()
                                .flex_col()
                                .gap_2()
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_3()
                                        .child(
                                            div()
                                                .size(px(30.))
                                                .rounded(px(7.))
                                                .bg(p.surface_subtle)
                                                .border_1()
                                                .border_color(p.border_subtle)
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .text_color(p.text_secondary)
                                                .child(Icon::new(IconName::Folder).size(px(16.))),
                                        )
                                        .child(
                                            div()
                                                .flex()
                                                .flex_col()
                                                .gap_0p5()
                                                .child(
                                                    div()
                                                        .text_sm()
                                                        .font_medium()
                                                        .text_color(p.text_primary)
                                                        .child("塔科夫日志目录 (自动匹配)"),
                                                )
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(p.text_muted)
                                                        .child(""),
                                                ),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_2()
                                        .child(
                                            div()
                                                .flex_1()
                                                .child(Input::new(&self.input_tarkov_log)),
                                        )
                                        .child(
                                            Button::new("btn-browse-tarkov")
                                                .small()
                                                .icon(IconName::FolderOpen)
                                                .label("浏览...")
                                                .on_click(cx.listener(|this, _, window, cx| {
                                                    this.browse_folder_for(
                                                        1,
                                                        "选择塔科夫 Logs 目录",
                                                        window,
                                                        cx,
                                                    );
                                                })),
                                        ),
                                ),
                        )
                        .child(
                            self.card(p)
                                .px_4()
                                .py_3()
                                .flex()
                                .flex_col()
                                .gap_2()
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_2p5()
                                        .child(
                                            div()
                                                .size(px(30.))
                                                .rounded(px(7.))
                                                .bg(p.surface_subtle)
                                                .border_1()
                                                .border_color(p.border_subtle)
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .text_color(p.text_secondary)
                                                .child(Icon::new(IconName::Folder).size(px(15.))),
                                        )
                                        .child(
                                            div()
                                                .flex()
                                                .flex_col()
                                                .gap_0p5()
                                                .child(
                                                    div()
                                                        .text_sm()
                                                        .font_medium()
                                                        .text_color(p.text_primary)
                                                        .child("彩虹六号游戏目录 / MatchReplay 路径"),
                                                )
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(p.text_muted)
                                                        .child("用于精准对局识别与 .rec 击杀高光解析；留空自动探测 Steam / Ubisoft 目录，也可直接选游戏根目录或 MatchReplay 文件夹"),
                                                ),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_2()
                                        .child(
                                            div()
                                                .flex_1()
                                                .child(Input::new(&self.input_r6_dir)),
                                        )
                                        .child(
                                            Button::new("btn-browse-r6")
                                                .small()
                                                .icon(IconName::FolderOpen)
                                                .label("浏览...")
                                                .on_click(cx.listener(|this, _, window, cx| {
                                                    this.browse_folder_for(
                                                        2,
                                                        "选择彩虹六号游戏目录或 MatchReplay 文件夹",
                                                        window,
                                                        cx,
                                                    );
                                                })),
                                        ),
                                ),
                        )
                    })
                    .when(sec == SettingsSection::Share, |el| {
                        let is_gdrive = self.draft.share_provider == ShareProvider::GoogleDrive;
                        el.child(self.setting_row(
                            IconName::Globe,
                            "在线分享通道",
                            "",
                            self.segmented_track(p)
                                .child(
                                    self.seg_opt("share-gdrive", "Google Drive 云盘", is_gdrive, p)
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.draft.share_provider = ShareProvider::GoogleDrive;
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    self.seg_opt("share-custom", "自建 Vigil Share", !is_gdrive, p)
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.draft.share_provider = ShareProvider::CustomServer;
                                            cx.notify();
                                        })),
                                ),
                            p,
                        ))
                        .child(self.setting_row(
                            IconName::RefreshCw,
                            "云盘下载限速",
                            "适用于 Google Drive 与自建 Vigil Share，0 为不限速",
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(
                                    div()
                                        .w(px(100.))
                                        .child(Input::new(&self.input_gdrive_dl_limit)),
                                )
                                .child(div().text_xs().text_color(p.text_muted).child("MB/s")),
                            p,
                        ))
                        .child(self.setting_row(
                            IconName::HardDrive,
                            "自动上传云盘模式",
                            "支持手动上传、录完即刻自动上传，或本地超出阈值时自动归档最旧视频上云",
                            self.segmented_track(p)
                                .child(
                                    self.seg_opt(
                                        "auto-cloud-manual",
                                        "手动上传",
                                        self.draft.auto_cloud_upload == AutoCloudUploadMode::Manual,
                                        p,
                                    )
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.draft.auto_cloud_upload = AutoCloudUploadMode::Manual;
                                        cx.notify();
                                    })),
                                )
                                .child(
                                    self.seg_opt(
                                        "auto-cloud-immediate",
                                        "录完即刻上传",
                                        self.draft.auto_cloud_upload
                                            == AutoCloudUploadMode::Immediate,
                                        p,
                                    )
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.draft.auto_cloud_upload =
                                            AutoCloudUploadMode::Immediate;
                                        cx.notify();
                                    })),
                                )
                                .child(
                                    self.seg_opt(
                                        "auto-cloud-threshold",
                                        "超阈值归档旧视频",
                                        self.draft.auto_cloud_upload
                                            == AutoCloudUploadMode::WhenOverThreshold,
                                        p,
                                    )
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.draft.auto_cloud_upload =
                                            AutoCloudUploadMode::WhenOverThreshold;
                                        cx.notify();
                                    })),
                                ),
                            p,
                        ))
                        .when(
                            self.draft.auto_cloud_upload
                                == AutoCloudUploadMode::WhenOverThreshold,
                            |el| {
                                el.child(self.setting_row(
                                    IconName::Folder,
                                    "触发归档本地阈值",
                                    "当本地录像总大小超过该数值时，自动从最旧视频开始上传到云盘",
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_2()
                                        .child(
                                            div()
                                                .w(px(100.))
                                                .child(Input::new(&self.input_auto_cloud_gb)),
                                        )
                                        .child(div().text_xs().text_color(p.text_muted).child("GB")),
                                    p,
                                ))
                            },
                        )
                        .when(
                            self.draft.auto_cloud_upload != AutoCloudUploadMode::Manual,
                            |el| {
                                el.child(self.setting_row(
                                    IconName::Check,
                                    "上传成功后删除本地文件",
                                    "确认完整上传云盘后自动清理本地旧文件以释放硬盘（★ 已收藏视频永不删本地）",
                                    Switch::new("sw-auto-cloud-del")
                                        .checked(self.draft.auto_cloud_delete_local)
                                        .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                            this.draft.auto_cloud_delete_local = *checked;
                                            cx.notify();
                                        })),
                                    p,
                                ))
                            },
                        )
                        .child({
                            let (elig_count, elig_bytes) = self.eligible_batch_offload_stats();
                            let is_running = self.batch_offloading;
                            let is_confirming = self.pending_batch_offload && !is_running;
                            let stopping = self
                                .batch_offload_cancel
                                .load(std::sync::atomic::Ordering::Relaxed);

                            let right_ctrl = if is_running {
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        Button::new("btn-batch-offload-stop")
                                            .danger()
                                            .small()
                                            .icon(IconName::Square)
                                            .label(if stopping {
                                                "正在停止..."
                                            } else {
                                                "停止"
                                            })
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.batch_offload_cancel.store(
                                                    true,
                                                    std::sync::atomic::Ordering::Release,
                                                );
                                                this.notice =
                                                    "将在当前文件上传完成后停止批量上传..."
                                                        .into();
                                                cx.notify();
                                            })),
                                    )
                                    .into_any_element()
                            } else if is_confirming {
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1p5()
                                    .child(
                                        Button::new("btn-batch-offload-cancel")
                                            .ghost()
                                            .small()
                                            .label("取消")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.pending_batch_offload = false;
                                                cx.notify();
                                            })),
                                    )
                                    .child(
                                        Button::new("btn-batch-offload-confirm")
                                            .danger()
                                            .small()
                                            .label(format!(
                                                "确认上传并删除 ({elig_count} 个 · {})",
                                                storage::format_bytes(elig_bytes)
                                            ))
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.start_batch_upload_and_delete(window, cx);
                                            })),
                                    )
                                    .into_any_element()
                            } else {
                                Button::new("btn-batch-offload")
                                    .primary()
                                    .small()
                                    .icon(IconName::HardDrive)
                                    .label(if elig_count > 0 {
                                        format!(
                                            "一键上传并删本地 ({elig_count})"
                                        )
                                    } else {
                                        "一键上传并删本地".to_string()
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if this.uploading || this.batch_offloading {
                                            this.notice =
                                                "当前有上传任务正在进行，请稍候".into();
                                            cx.notify();
                                            return;
                                        }
                                        let (cnt, bytes) = this.eligible_batch_offload_stats();
                                        if cnt == 0 {
                                            this.notice =
                                                "本地没有可上传并删除的未收藏视频".into();
                                            cx.notify();
                                            return;
                                        }
                                        this.pending_batch_offload = true;
                                        this.notice = format!(
                                            "将上传 {cnt} 个未收藏本地视频（{}），确认上传成功后逐个删除本地文件；再次点击「确认上传并删除」开始",
                                            storage::format_bytes(bytes)
                                        )
                                        .into();
                                        cx.notify();
                                    }))
                                    .into_any_element()
                            };

                            let row = self.setting_row(
                                IconName::HardDrive,
                                "一键上传并删除本地文件",
                                "立即将本地所有未收藏录像上传到当前云盘，每上传确认成功一个即删除本地文件释放空间（正在录制与 ★ 已收藏视频自动跳过）",
                                right_ctrl,
                                p,
                            );

                            if is_running {
                                let sent = self
                                    .upload_sent_bytes
                                    .load(std::sync::atomic::Ordering::Relaxed);
                                let total = self.upload_total_bytes.max(1);
                                let frac =
                                    ((sent as f64) / (total as f64)).clamp(0.0, 1.0) as f32;
                                let pct = (frac * 100.0).round() as u32;
                                let elapsed = self
                                    .upload_started_at
                                    .map(|t| t.elapsed().as_secs_f64().max(0.2))
                                    .unwrap_or(1.0);
                                let speed_mbps = (sent as f64) / (1024.0 * 1024.0) / elapsed;
                                let cur_idx = (self.batch_offload_done + 1)
                                    .min(self.batch_offload_total.max(1));

                                div()
                                    .flex()
                                    .flex_col()
                                    .gap_2()
                                    .child(row)
                                    .child(
                                        self.card(p)
                                            .px_4()
                                            .py_3()
                                            .flex()
                                            .flex_col()
                                            .gap_2()
                                            .child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .justify_between()
                                                    .gap_2()
                                                    .child(
                                                        div()
                                                            .text_xs()
                                                            .font_medium()
                                                            .text_color(p.text_primary)
                                                            .child(format!(
                                                                "正在上传 ({}/{})：{}",
                                                                cur_idx,
                                                                self.batch_offload_total,
                                                                self.batch_offload_current_name
                                                            )),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_xs()
                                                            .text_color(p.text_muted)
                                                            .child(format!(
                                                                "{pct}% · {} / {} · {:.1} MB/s · 已释放 {}",
                                                                storage::format_bytes(sent),
                                                                storage::format_bytes(total),
                                                                speed_mbps,
                                                                storage::format_bytes(
                                                                    self.batch_offload_freed_bytes
                                                                )
                                                            )),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .w_full()
                                                    .h(px(6.))
                                                    .rounded_full()
                                                    .bg(p.surface_subtle)
                                                    .overflow_hidden()
                                                    .child(
                                                        div()
                                                            .h_full()
                                                            .w(relative(frac.max(0.02)))
                                                            .rounded_full()
                                                            .bg(p.accent),
                                                    ),
                                            ),
                                    )
                                    .into_any_element()
                            } else if is_confirming {
                                let ggb_input = self
                                    .input_gdrive_max_gb
                                    .read(cx)
                                    .value()
                                    .trim()
                                    .to_string();
                                let eff_max_gb = if ggb_input.is_empty() {
                                    0.0
                                } else {
                                    ggb_input
                                        .parse::<f64>()
                                        .map(|v| v.max(0.0))
                                        .unwrap_or(self.draft.gdrive_max_storage_gb)
                                };
                                let (warn_text, border_col, text_col) = if is_gdrive {
                                    if eff_max_gb <= 0.0 {
                                        (
                                            format!(
                                                "当前 Google Drive 云端配额：不限制（待上传 {elig_count} 个共 {}，不会触发自动清理）",
                                                storage::format_bytes(elig_bytes)
                                            ),
                                            p.border,
                                            p.text_secondary,
                                        )
                                    } else {
                                        let max_bytes =
                                            (eff_max_gb * 1024.0 * 1024.0 * 1024.0) as u64;
                                        if elig_bytes > max_bytes {
                                            (
                                                format!(
                                                    "警告：待上传总计 {} 超过 Google Drive 云端上限 {:.0} GB！启动将被自动拦截，请先将下方上限改为 0（不限制）或调大后再确认",
                                                    storage::format_bytes(elig_bytes),
                                                    eff_max_gb
                                                ),
                                                p.danger,
                                                p.danger,
                                            )
                                        } else {
                                            (
                                                format!(
                                                    "当前 Google Drive 云端配额上限：{:.0} GB（若云端原有文件 + 本次 {} 超出上限，最旧未收藏云端文件将移入回收站保留 30 天）",
                                                    eff_max_gb,
                                                    storage::format_bytes(elig_bytes)
                                                ),
                                                p.amber,
                                                p.amber,
                                            )
                                        }
                                    }
                                } else {
                                    (
                                        format!(
                                            "将上传 {elig_count} 个未收藏本地视频（{}）到 Vigil Share 自建服务器，确认成功后逐个删除本地文件",
                                            storage::format_bytes(elig_bytes)
                                        ),
                                        p.border,
                                        p.text_secondary,
                                    )
                                };

                                div()
                                    .flex()
                                    .flex_col()
                                    .gap_2()
                                    .child(row)
                                    .child(
                                        div()
                                            .px_3p5()
                                            .py_2()
                                            .rounded(px(8.))
                                            .bg(p.surface_subtle)
                                            .border_1()
                                            .border_color(border_col)
                                            .text_xs()
                                            .text_color(text_col)
                                            .child(warn_text),
                                    )
                                    .into_any_element()
                            } else {
                                row.into_any_element()
                            }
                        })
                        .when(is_gdrive, |el| {
                            el.child(self.setting_row(
                                IconName::CircleCheck,
                                "Google 账号授权状态",
                                "",
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .px_2()
                                            .py_1()
                                            .rounded(px(5.))
                                            .bg(p.surface_subtle)
                                            .border_1()
                                            .border_color(p.border_subtle)
                                            .flex()
                                            .items_center()
                                            .gap_1p5()
                                            .text_xs()
                                            .text_color(if self.gdrive_connected {
                                                p.success
                                            } else {
                                                p.text_muted
                                            })
                                            .child(div().size(px(6.)).rounded_full().bg(
                                                if self.gdrive_connected {
                                                    p.success
                                                } else {
                                                    p.text_muted
                                                },
                                            ))
                                            .child(if self.gdrive_authing {
                                                "等待浏览器授权..."
                                            } else if self.gdrive_connected {
                                                "已连接"
                                            } else {
                                                "未连接"
                                            }),
                                    )
                                    .child(if self.gdrive_connected {
                                        Button::new("btn-gdrive-disconnect")
                                            .ghost()
                                            .small()
                                            .label("断开连接")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                gdrive::disconnect();
                                                this.gdrive_connected = false;
                                                this.notice = "已断开 Google Drive 授权".into();
                                                cx.notify();
                                            }))
                                            .into_any_element()
                                    } else {
                                        Button::new("btn-gdrive-connect")
                                            .primary()
                                            .small()
                                            .label(if self.gdrive_authing {
                                                "授权中..."
                                            } else {
                                                "连接 Google 账号"
                                            })
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.connect_google_drive(window, cx);
                                            }))
                                            .into_any_element()
                                    }),
                                p,
                            ))
                            .child(self.setting_row(
                                IconName::HardDrive,
                                "Google Drive 云端存储上限",
                                "填 0 表示不限制（推荐）；设为正数时，超出配额会把云端最旧未收藏视频移入回收站",
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .w(px(100.))
                                            .child(Input::new(&self.input_gdrive_max_gb)),
                                    )
                                    .child(div().text_xs().text_color(p.text_muted).child("GB")),
                                p,
                            ))
                            .child(self.setting_row(
                                IconName::Folder,
                                "Google Drive 专属文件夹名称",
                                "",
                                div()
                                    .w(px(220.))
                                    .child(Input::new(&self.input_gdrive_folder)),
                                p,
                            ))
                            .child({
                                let has_builtin = gdrive::has_builtin_credentials();
                                let expanded = self.show_gdrive_advanced;
                                self.card(p)
                                    .px_4()
                                    .py_3()
                                    .flex()
                                    .flex_col()
                                    .gap_2p5()
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .gap_2()
                                            .child(
                                                div()
                                                    .flex()
                                                    .flex_col()
                                                    .gap_0p5()
                                                    .child(
                                                        div()
                                                            .text_sm()
                                                            .font_medium()
                                                            .text_color(p.text_primary)
                                                            .child(if has_builtin {
                                                                "Google OAuth 客户端凭据（已内置默认，可直接一键授权）"
                                                            } else {
                                                                "Google OAuth 桌面客户端凭据"
                                                            }),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_xs()
                                                            .text_color(p.text_muted)
                                                            .child(if has_builtin {
                                                                "已内置桌面 OAuth 凭据，点击上方「连接 Google 账号」即可直接跳转浏览器登录；如需覆盖为自己的凭据可展开下方"
                                                            } else {
                                                                "在 Google Cloud Console 开启 Google Drive API → 创建「桌面应用」OAuth 客户端 ID，填入下方后即可一键授权"
                                                            }),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .gap_1p5()
                                                    .child(
                                                        Button::new("btn-open-gcp-console")
                                                            .ghost()
                                                            .xsmall()
                                                            .icon(IconName::ExternalLink)
                                                            .label("打开 Google 控制台")
                                                            .on_click(cx.listener(|this, _, _, cx| {
                                                                let _ = storage::open_with_default_player(
                                                                    "https://console.cloud.google.com/apis/credentials",
                                                                );
                                                                this.notice = "已在浏览器打开 Google Cloud Console 凭据页".into();
                                                                cx.notify();
                                                            })),
                                                    )
                                                    .child(
                                                        Button::new("btn-toggle-gdrive-adv")
                                                            .ghost()
                                                            .xsmall()
                                                            .label(if expanded { "收起" } else { "自定义凭据" })
                                                            .on_click(cx.listener(|this, _, _, cx| {
                                                                this.show_gdrive_advanced = !this.show_gdrive_advanced;
                                                                cx.notify();
                                                            })),
                                                    ),
                                            ),
                                    )
                                    .when(expanded, |card| {
                                        card.child(
                                            div()
                                                .flex()
                                                .flex_col()
                                                .gap_1()
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(p.text_secondary)
                                                        .child("Client ID"),
                                                )
                                                .child(Input::new(&self.input_gdrive_client_id)),
                                        )
                                        .child(
                                            div()
                                                .flex()
                                                .flex_col()
                                                .gap_1()
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(p.text_secondary)
                                                        .child("Client Secret"),
                                                )
                                                .child(Input::new(&self.input_gdrive_client_secret)),
                                        )
                                    })
                            })
                        })
                        .when(!is_gdrive, |el| {
                            el.child(
                                self.card(p)
                                    .px_4()
                                    .py_3()
                                    .flex()
                                    .flex_col()
                                    .gap_3()
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_3()
                                            .child(
                                                div()
                                                    .size(px(30.))
                                                    .rounded(px(7.))
                                                    .bg(p.surface_subtle)
                                                    .border_1()
                                                    .border_color(p.border_subtle)
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .text_color(p.text_secondary)
                                                    .child(
                                                        Icon::new(IconName::ExternalLink)
                                                            .size(px(16.)),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .flex()
                                                    .flex_col()
                                                    .gap_0p5()
                                                    .child(
                                                        div()
                                                            .text_sm()
                                                            .font_medium()
                                                            .text_color(p.text_primary)
                                                            .child("自建在线分享服务器 (Vigil Share)"),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_xs()
                                                            .text_color(p.text_muted)
                                                            .child("支持多用户共享云盘：在网页端「个人设置」生成个人 API Token 填入下方，即可一键上传、浏览云盘与限速下载剪辑"),
                                                    ),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .flex_col()
                                            .gap_1()
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(p.text_secondary)
                                                    .child("服务器地址 (URL)"),
                                            )
                                            .child(Input::new(&self.input_share_url)),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .flex_col()
                                            .gap_1()
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(p.text_secondary)
                                                    .child("个人 API Token"),
                                            )
                                            .child(Input::new(&self.input_share_token)),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .gap_2()
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(p.text_muted)
                                                    .child("切换通道后请点右上角「保存设置」，再进入「录像库 → 云盘」查看"),
                                            )
                                            .child(
                                                Button::new("btn-share-test")
                                                    .primary()
                                                    .small()
                                                    .label(if self.share_testing {
                                                        "测试中..."
                                                    } else {
                                                        "保存并测试连接"
                                                    })
                                                    .on_click(cx.listener(|this, _, window, cx| {
                                                        this.test_vigil_share_connection(window, cx);
                                                    })),
                                            ),
                                    ),
                            )
                        })
                    })
                    .when(sec == SettingsSection::About, |el| {
                        let checked_str = if self.update_last_checked_at > 0 {
                            format_unix_full(self.update_last_checked_at)
                        } else {
                            "尚未检查".to_string()
                        };
                        let dl_done = self
                            .update_dl_bytes
                            .load(std::sync::atomic::Ordering::Relaxed);
                        let dl_total = self
                            .update_dl_total
                            .load(std::sync::atomic::Ordering::Relaxed);
                        let dl_pct: f32 = if dl_total > 0 {
                            ((dl_done as f64 / dl_total as f64) * 100.0).clamp(0.0, 100.0) as f32
                        } else {
                            0.0
                        };

                        el.child(
                            self.card(p)
                                .w_full()
                                .overflow_hidden()
                                .px_4()
                                .py_3p5()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap_3()
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .flex()
                                        .flex_col()
                                        .gap_1()
                                        .child(
                                            div()
                                                .flex()
                                                .flex_wrap()
                                                .items_center()
                                                .gap_2()
                                                .min_w_0()
                                                .child(
                                                    div()
                                                        .flex_shrink_0()
                                                        .text_base()
                                                        .font_semibold()
                                                        .text_color(p.text_primary)
                                                        .child(format!(
                                                            "Vigil v{}",
                                                            updater::CURRENT_VERSION
                                                        )),
                                                )
                                                .child(
                                                    div()
                                                        .min_w_0()
                                                        .max_w_full()
                                                        .truncate()
                                                        .px_2()
                                                        .py(px(1.))
                                                        .rounded_full()
                                                        .bg(if self.update_available.is_some() {
                                                            p.accent_soft
                                                        } else if self.update_error.is_some() {
                                                            hsla(0.0, 0.85, 0.55, 0.12)
                                                        } else {
                                                            Hsla::from(p.pill_bg)
                                                        })
                                                        .text_size(px(11.))
                                                        .font_semibold()
                                                        .text_color(
                                                            if self.update_available.is_some() {
                                                                p.accent
                                                            } else if self.update_error.is_some() {
                                                                p.danger
                                                            } else {
                                                                p.text_secondary
                                                            },
                                                        )
                                                        .child(self.update_status_text.clone()),
                                                ),
                                        )
                                        .child(self.developer_credits(p, true, cx))
                                        .child(
                                            div()
                                                .min_w_0()
                                                .truncate()
                                                .text_xs()
                                                .text_color(p.text_muted)
                                                .child(format!(
                                                    "GitHub 仓库：{} · 上次检查：{}",
                                                    self.draft.update_repo.as_str(),
                                                    checked_str
                                                )),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .flex()
                                        .items_center()
                                        .gap_2()
                                        .child(
                                            Button::new("btn-about-releases")
                                                .ghost()
                                                .small()
                                                .icon(IconName::ExternalLink)
                                                .label("GitHub Releases")
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    let url = updater::releases_page_url(
                                                        &this.draft.update_repo,
                                                    );
                                                    if let Err(e) = updater::open_url_in_browser(&url)
                                                    {
                                                        this.notice = e.into();
                                                        cx.notify();
                                                    }
                                                })),
                                        )
                                        .child(
                                            Button::new("btn-about-check-now")
                                                .primary()
                                                .small()
                                                .icon(IconName::RefreshCw)
                                                .label(if self.update_checking {
                                                    "检查中..."
                                                } else {
                                                    "立即检查更新"
                                                })
                                                .on_click(cx.listener(|this, _, window, cx| {
                                                    this.check_for_updates(true, window, cx);
                                                })),
                                        ),
                                ),
                        )
                        .child(self.setting_row(
                            IconName::Bell,
                            "自动检查新版本",
                            "启动 Vigil 及托盘常驻时自动检测 GitHub 最新 Release，并在有新版本时提醒",
                            Switch::new("sw-auto-check-updates")
                                .checked(self.draft.auto_check_updates)
                                .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                    this.draft.auto_check_updates = *checked;
                                    let mut persisted = this.snap.config.clone();
                                    persisted.auto_check_updates = *checked;
                                    match this.engine.update_config(persisted) {
                                        Ok(()) => {
                                            this.snap.config.auto_check_updates = *checked;
                                            let msg = if *checked {
                                                "已开启并保存：自动检查更新"
                                            } else {
                                                "已关闭并保存：自动检查更新"
                                            };
                                            this.show_toast(msg, false, cx);
                                        }
                                        Err(e) => {
                                            this.show_toast(format!("保存失败：{e}"), true, cx);
                                        }
                                    }
                                })),
                            p,
                        ))
                        .when(!self.draft.ignored_update_version.is_empty(), |el| {
                            let ign = self.draft.ignored_update_version.clone();
                            el.child(self.setting_row(
                                IconName::Settings2,
                                "已忽略的版本提醒",
                                "点击右侧可恢复之前静音的新版本更新横幅",
                                Button::new("btn-about-unignore")
                                    .ghost()
                                    .small()
                                    .label(format!("恢复 v{ign} 提醒"))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.clear_ignored_update(cx);
                                    })),
                                p,
                            ))
                        })
                        .when_some(self.update_available.clone(), |el, rel| {
                            let rel_url = rel.html_url.clone();
                            let notes = updater::summarize_release_notes(&rel.body, 12);
                            let pkg_hint = match (&rel.asset_name, rel.asset_size) {
                                (Some(name), sz) if sz > 0 => {
                                    format!(
                                        "安装包：{}（{} · 下载后将自动校验 SHA-256 并原地升级）",
                                        name,
                                        storage::format_bytes(sz)
                                    )
                                }
                                (Some(name), _) => format!("安装包：{name}"),
                                _ => "未检测到内置安装包，点击按钮将打开网页下载".to_string(),
                            };
                            el.child(
                                self.card(p)
                                    .px_4()
                                    .py_3p5()
                                    .border_color(p.accent)
                                    .flex()
                                    .flex_col()
                                    .gap_2p5()
                                    .child(
                                        div()
                                            .w_full()
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .gap_3()
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .flex()
                                                    .flex_col()
                                                    .gap_0p5()
                                                    .child(
                                                        div()
                                                            .text_sm()
                                                            .font_semibold()
                                                            .text_color(p.text_primary)
                                                            .child(format!(
                                                                "可用更新：v{} → v{}",
                                                                updater::CURRENT_VERSION,
                                                                rel.version
                                                            )),
                                                    )
                                                    .child(
                                                        div()
                                                            .min_w_0()
                                                            .text_xs()
                                                            .text_color(p.text_muted)
                                                            .child(pkg_hint),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .flex_shrink_0()
                                                    .flex()
                                                    .items_center()
                                                    .gap_2()
                                                    .child(
                                                        Button::new("btn-about-open-rel")
                                                            .ghost()
                                                            .small()
                                                            .icon(IconName::ExternalLink)
                                                            .label("发布页")
                                                            .on_click(cx.listener(
                                                                move |this, _, _, cx| {
                                                                    if let Err(e) =
                                                                        updater::open_url_in_browser(
                                                                            &rel_url,
                                                                        )
                                                                    {
                                                                        this.notice = e.into();
                                                                        cx.notify();
                                                                    }
                                                                },
                                                            )),
                                                    )
                                                    .when(!self.update_downloading, |el| {
                                                        el.child(
                                                            Button::new("btn-about-download-install")
                                                                .primary()
                                                                .small()
                                                                .label(format!(
                                                                    "下载并安装 v{}",
                                                                    rel.version
                                                                ))
                                                                .on_click(cx.listener(
                                                                    |this, _, window, cx| {
                                                                        this.start_update_download(
                                                                            window, cx,
                                                                        );
                                                                    },
                                                                )),
                                                        )
                                                    })
                                                    .when(self.update_downloading, |el| {
                                                        el.child(
                                                            Button::new("btn-about-cancel-dl")
                                                                .ghost()
                                                                .small()
                                                                .label("取消下载")
                                                                .on_click(cx.listener(
                                                                    |this, _, _, cx| {
                                                                        this.update_dl_cancel.store(
                                                                            true,
                                                                            std::sync::atomic::Ordering::Release,
                                                                        );
                                                                        cx.notify();
                                                                    },
                                                                )),
                                                        )
                                                    }),
                                            ),
                                    )
                                    .when(self.update_downloading, |el| {
                                        el.child(
                                            div()
                                                .flex()
                                                .flex_col()
                                                .gap_1()
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(p.text_secondary)
                                                        .child(format!(
                                                            "正在下载：{} / {} ({:.0}%)",
                                                            storage::format_bytes(dl_done),
                                                            storage::format_bytes(
                                                                dl_total.max(rel.asset_size)
                                                            ),
                                                            dl_pct
                                                        )),
                                                )
                                                .child(
                                                    Progress::new("about-dl-progress")
                                                        .value(dl_pct),
                                                ),
                                        )
                                    })
                                    .when(!notes.is_empty(), |el| {
                                        el.child(
                                            div()
                                                .p_3()
                                                .rounded(px(6.))
                                                .bg(p.surface_subtle)
                                                .border_1()
                                                .border_color(p.border_subtle)
                                                .flex()
                                                .flex_col()
                                                .gap_1()
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .font_semibold()
                                                        .text_color(p.text_primary)
                                                        .child("更新内容"),
                                                )
                                                .children(notes.into_iter().map(|line| {
                                                    div()
                                                        .text_xs()
                                                        .text_color(p.text_secondary)
                                                        .child(line)
                                                })),
                                        )
                                    }),
                            )
                        })
                        .when_some(self.update_error.clone(), |el, err| {
                            el.child(
                                div()
                                    .px_3()
                                    .py_2()
                                    .rounded(px(6.))
                                    .bg(hsla(0.0, 0.85, 0.55, 0.10))
                                    .border_1()
                                    .border_color(p.danger)
                                    .text_xs()
                                    .text_color(p.danger)
                                    .child(err),
                            )
                        })
                        .child(
                            self.card(p)
                                .px_4()
                                .py_3()
                                .flex()
                                .flex_col()
                                .gap_2p5()
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap_0p5()
                                        .child(
                                            div()
                                                .text_sm()
                                                .font_medium()
                                                .text_color(p.text_primary)
                                                .child("更新源设置（GitHub Releases）"),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(p.text_muted)
                                                .child("公开仓库无需填写 Token；若仓库为私有，可改为公开 Release 仓库或填写只读 GitHub Token"),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap_1()
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(p.text_secondary)
                                                .child("GitHub 仓库 (owner/repo)"),
                                        )
                                        .child(Input::new(&self.input_update_repo)),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap_1()
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(p.text_secondary)
                                                .child("私有仓库只读 Token（可选）"),
                                        )
                                        .child(Input::new(&self.input_update_token)),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .justify_end()
                                        .child(
                                            Button::new("btn-about-save-check")
                                                .ghost()
                                                .small()
                                                .icon(IconName::RefreshCw)
                                                .label("保存更新源并检查")
                                                .on_click(cx.listener(|this, _, window, cx| {
                                                    this.save_settings(cx);
                                                    this.check_for_updates(true, window, cx);
                                                })),
                                        ),
                                ),
                        )
                    }),
                        ("settings-sec-anim", self.settings_anim_gen),
                    ),
                    ),
            )
    }
}

impl Render for ClipLiteApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let viewport = window.viewport_size();
        let is_dark = cx.theme().mode.is_dark();
        let p = Palette::of(is_dark, &self.draft.theme_preset, &self.draft.accent_hex);
        let rec = self.snap.recording;
        let rec_tx = self.rec_transition;
        let out_dir = self.snap.config.output_dir.clone();
        let fs_clip = if self.preview_fullscreen {
            self.selected_clip.clone()
        } else {
            None
        };
        let is_fs = fs_clip.is_some();

        div()
            .id("app-root")
            .track_focus(&self.app_focus)
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                if this.tab != NavTab::Clips
                    || this.selected_clip.is_none()
                    || this.is_any_input_focused(window, cx)
                {
                    return;
                }
                let key = ev.keystroke.key.as_str();
                let step = if ev.keystroke.modifiers.shift { 5.0 } else { 1.0 };
                match key {
                    "space" => {
                        this.toggle_preview_play(window, cx);
                        cx.stop_propagation();
                    }
                    "left" => {
                        this.pause_preview();
                        this.seek_preview(this.playhead_sec - step, window, cx);
                        cx.stop_propagation();
                    }
                    "right" => {
                        this.pause_preview();
                        this.seek_preview(this.playhead_sec + step, window, cx);
                        cx.stop_propagation();
                    }
                    "i" | "[" => {
                        let dur = this.selected_duration.max(0.5);
                        let end_v = this
                            .input_trim_end
                            .read(cx)
                            .value()
                            .trim()
                            .parse::<f64>()
                            .unwrap_or(dur);
                        let new_s = this.playhead_sec;
                        let new_e = if end_v <= new_s + 0.5 {
                            (new_s + 15.0).min(dur)
                        } else {
                            end_v
                        };
                        this.theater_trim_open = true;
                        this.set_trim_range(new_s, new_e, window, cx);
                        cx.stop_propagation();
                    }
                    "o" | "]" => {
                        let start_v = this
                            .input_trim_start
                            .read(cx)
                            .value()
                            .trim()
                            .parse::<f64>()
                            .unwrap_or(0.0);
                        let new_e = this.playhead_sec.max(0.5);
                        let new_s = if start_v >= new_e - 0.5 {
                            (new_e - 15.0).max(0.0)
                        } else {
                            start_v
                        };
                        this.theater_trim_open = true;
                        this.set_trim_range(new_s, new_e, window, cx);
                        cx.stop_propagation();
                    }
                    "f" => {
                        this.toggle_preview_fullscreen(window, cx);
                        cx.stop_propagation();
                    }
                    "escape" => {
                        if this.preview_fullscreen {
                            this.exit_preview_fullscreen(window, cx);
                            cx.stop_propagation();
                            return;
                        }
                        this.preview_gen = this.preview_gen.wrapping_add(1);
                        this.preview_playing = false;
                        this.preview_fullscreen = false;
                        this.preview_dragging = false;
                        this.theater_trim_open = false;
                        this.theater_audio_open = false;
                        this.theater_confirm_delete = false;
                        this.waveform_cancel
                            .store(true, std::sync::atomic::Ordering::Release);
                        this.preview_player = None;
                        this.selected_clip = None;
                        if let Some(old) = this.preview_image.take() {
                            let _ = window.drop_image(old);
                        }
                        this.clip_marks.clear();
                        this.marks_loading = false;
                        this.clip_waveform = Arc::new(Vec::new());
                        this.waveform_loading = false;
                        this.stitch_segments.clear();
                        this.last_trimmed_path = None;
                        this.last_share_url = None;
                        cx.notify();
                        cx.stop_propagation();
                    }
                    _ => {}
                }
            }))
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(if is_fs { rgb(0x000000) } else { p.app_bg })
            .text_color(p.text_primary)
            .when(!is_fs && self.studio.scene>0,|d|d.when_some(self.studio_background(),|d,bg|d
                .child(img(bg).absolute().inset_0().size_full().object_fit(ObjectFit::Cover))
                .child(div().absolute().inset_0().bg(if is_dark{rgba(0x030c10aa)}else{rgba(0xffffffad)}))))
            .when_some(fs_clip, |el, clip| {
                el.child(self.render_fullscreen_player(&clip, &p, cx))
            })
            .when(!is_fs, |el| {
            // 1. Insights Capture style TitleBar: brand left, live status + search center, quick rec controls right
            el.child(
                TitleBar::new()
                    .bg(p.chrome_bg)
                    .border_b_1()
                    .border_color(p.border_subtle)
                    .child(
                        div()
                            .w_full()
                            .pr_2()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_3()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .size(px(22.))
                                            .rounded(px(6.))
                                            .bg(p.accent)
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .child(div().size(px(7.)).rounded_full().bg(if rec {
                                                p.danger
                                            } else {
                                                rgb(0xffffff)
                                            })),
                                    )
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_bold()
                                            .text_color(p.text_primary)
                                            .child("Vigil"),
                                    )
                                    .child(
                                        div()
                                            .px_1p5()
                                            .py(px(1.))
                                            .rounded(px(4.))
                                            .bg(p.accent_soft)
                                            .text_size(px(10.))
                                            .font_semibold()
                                            .text_color(p.purple)
                                            .child("STUDIO"),
                                    ),
                            )
                            // Center search + live status pill
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .w(px(260.))
                                            .occlude()
                                            .child(Input::new(&self.input_search).small()),
                                    )
                                    .child(
                                        div()
                                            .id("bar-rec-status-pill")
                                            .h(px(26.))
                                            .px_2p5()
                                            .rounded_full()
                                            .bg(if rec_tx.is_some() {
                                                hsla(38.0 / 360.0, 0.92, 0.50, 0.14)
                                            } else if rec {
                                                hsla(0.0, 0.85, 0.55, 0.16)
                                            } else {
                                                Hsla::from(p.pill_bg)
                                            })
                                            .border_1()
                                            .border_color(if rec_tx.is_some() {
                                                p.amber
                                            } else if rec {
                                                p.danger
                                            } else {
                                                p.border
                                            })
                                            .flex()
                                            .items_center()
                                            .gap_1p5()
                                            .text_xs()
                                            .child(if rec_tx.is_some() {
                                                Spinner::new()
                                                    .icon(IconName::LoaderCircle)
                                                    .with_size(px(11.))
                                                    .color(Hsla::from(p.amber))
                                                    .into_any_element()
                                            } else {
                                                div()
                                                    .size(px(6.5))
                                                    .rounded_full()
                                                    .bg(if rec { p.danger } else { p.success })
                                                    .into_any_element()
                                            })
                                            .child(
                                                div()
                                                    .font_semibold()
                                                    .text_color(if rec_tx.is_some() {
                                                        p.amber
                                                    } else if rec {
                                                        p.danger
                                                    } else {
                                                        p.text_secondary
                                                    })
                                                    .child(match rec_tx {
                                                        Some(RecTransition::Starting) => {
                                                            "正在初始化录制...".to_string()
                                                        }
                                                        Some(RecTransition::Stopping) => {
                                                            "正在封口 MP4...".to_string()
                                                        }
                                                        None if rec => format!(
                                                            "REC {} · {} · {} FPS",
                                                            format_duration(self.snap.elapsed_sec),
                                                            if self.snap.active_game.is_empty() {
                                                                "录制中"
                                                            } else {
                                                                self.snap.active_game.as_str()
                                                            },
                                                            self.snap.fps
                                                        ),
                                                        None if self.snap.config.auto_record => {
                                                            "智能对局监测待命".to_string()
                                                        }
                                                        None => "手动录制模式".to_string(),
                                                    }),
                                            ),
                                    ),
                            )
                            // Right quick actions (occlude prevents TitleBar WindowControlArea::Drag from swallowing clicks on Windows)
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1p5()
                                    .occlude()
                                    .when(self.tab == NavTab::Overview, |el| {
                                        el.child(
                                            Button::new("bar-toggle-inspector")
                                                .ghost()
                                                .xsmall()
                                                .icon(IconName::PanelRight)
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.show_inspector = !this.show_inspector;
                                                    cx.notify();
                                                })),
                                        )
                                    })
                                    .child(
                                        Button::new("bar-open-dir")
                                            .ghost()
                                            .xsmall()
                                            .icon(IconName::FolderOpen)
                                            .label("目录")
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                if let Err(e) =
                                                    storage::reveal_in_explorer(&out_dir)
                                                {
                                                    this.notice = e.into();
                                                    cx.notify();
                                                }
                                            })),
                                    )
                                    .child({
                                        let busy = rec_tx.is_some();
                                        let btn_bg = if rec { p.danger } else { p.accent };
                                        let base_label = if rec { "停止录制" } else { "开始录制" };
                                        div()
                                            .id("bar-toggle-rec")
                                            .occlude()
                                            .relative()
                                            .overflow_hidden()
                                            .h(px(26.))
                                            .min_w(px(94.))
                                            .px_3()
                                            .rounded_full()
                                            .bg(btn_bg)
                                            .when(busy, |el| el.cursor_default())
                                            .when(!busy, |el| {
                                                el.cursor_pointer()
                                                    .hover(|s| s.opacity(0.88))
                                                    .on_click(cx.listener(|this, _, _, cx| {
                                                        this.toggle_recording(cx);
                                                    }))
                                            })
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .text_xs()
                                            .font_semibold()
                                            .text_color(rgb(0xffffff))
                                            .child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .gap_1p5()
                                                    .when(busy, |el| el.opacity(0.26))
                                                    .child(
                                                        Icon::new(if rec {
                                                            IconName::Square
                                                        } else {
                                                            IconName::Play
                                                        })
                                                        .size(px(11.)),
                                                    )
                                                    .child(base_label),
                                            )
                                            .when_some(rec_tx, |el, tx_kind| {
                                                let mask_label = match tx_kind {
                                                    RecTransition::Starting => "启动中",
                                                    RecTransition::Stopping => "封口中",
                                                };
                                                el.child(
                                                    div()
                                                        .id("bar-toggle-rec-mask")
                                                        .occlude()
                                                        .absolute()
                                                        .inset_0()
                                                        .rounded_full()
                                                        .bg(rgba(0x090b12c4))
                                                        .border_1()
                                                        .border_color(rgba(0xffffff3d))
                                                        .cursor_default()
                                                        .flex()
                                                        .items_center()
                                                        .justify_center()
                                                        .gap_1p5()
                                                        .text_xs()
                                                        .font_semibold()
                                                        .text_color(rgb(0xffffff))
                                                        .child(
                                                            Spinner::new()
                                                                .icon(IconName::LoaderCircle)
                                                                .with_size(px(12.5))
                                                                .color(Hsla::from(rgb(0xffffff))),
                                                        )
                                                        .child(mask_label),
                                                )
                                            })
                                    }),
                            ),
                    ),
            )
            // 1.5. Auto-update banner when a newer GitHub release is available
            .when_some(self.render_update_banner(&p, cx), |el, banner| el.child(banner))
            .when(rec && !self.snap.capture_warning.is_empty(), |el| {
                el.child(
                    div()
                        .w_full()
                        .px_4()
                        .py_1p5()
                        .bg(hsla(38.0 / 360.0, 0.92, 0.50, 0.14))
                        .border_b_1()
                        .border_color(p.amber)
                        .flex()
                        .items_center()
                        .gap_2()
                        .text_xs()
                        .text_color(p.amber)
                        .child(
                            div()
                                .font_semibold()
                                .child("捕获回退提示："),
                        )
                        .child(
                            div()
                                .text_color(p.text_primary)
                                .child(self.snap.capture_warning.clone()),
                        ),
                )
            })
            .when(
                rec && !self.snap.border_warning.is_empty() && !self.border_banner_dismissed,
                |el| {
                    let show_settings_btn = self.snap.border_warning.contains("系统设置");
                    el.child(
                        div()
                            .w_full()
                            .px_4()
                            .py_1p5()
                            .bg(hsla(38.0 / 360.0, 0.92, 0.50, 0.14))
                            .border_b_1()
                            .border_color(p.amber)
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_3()
                            .text_xs()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .font_semibold()
                                            .text_color(p.amber)
                                            .child("录屏黄框提示："),
                                    )
                                    .child(
                                        div()
                                            .min_w_0()
                                            .text_color(p.text_primary)
                                            .child(self.snap.border_warning.clone()),
                                    ),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .gap_1p5()
                                    .when(show_settings_btn, |d| {
                                        d.child(
                                            Button::new("btn-open-border-privacy")
                                                .ghost()
                                                .xsmall()
                                                .icon(IconName::ExternalLink)
                                                .label("打开系统边框设置")
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    if let Err(e) =
                                                        crate::capture::wgc::open_border_privacy_settings()
                                                    {
                                                        this.show_toast(e, true, cx);
                                                    }
                                                })),
                                        )
                                    })
                                    .child(
                                        Button::new("btn-dismiss-border-banner")
                                            .ghost()
                                            .xsmall()
                                            .label("知道了")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.border_banner_dismissed = true;
                                                cx.notify();
                                            })),
                                    ),
                            ),
                    )
                },
            )
            // 2. Insights Capture Body: Left 76px Icon Rail + Right Full-Width Content
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_row()
                    .overflow_hidden()
                    .child(
                        div()
                            .w(px(76.))
                            .h_full()
                            .flex_shrink_0()
                            .bg(p.chrome_bg)
                            .border_r_1()
                            .border_color(p.border_subtle)
                            .py_3()
                            .flex()
                            .flex_col()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .items_center()
                                    .gap_1p5()
                                    .child({
                                        let local_set: HashSet<String> = self
                                            .recordings
                                            .iter()
                                            .map(|r| r.filename.to_ascii_lowercase())
                                            .collect();
                                        let cloud_only_cnt = self
                                            .cloud_videos
                                            .iter()
                                            .filter(|cv| !local_set.contains(&cv.name.to_ascii_lowercase()))
                                            .count();
                                        self.render_rail_item(
                                            "rail-clips",
                                            NavTab::Clips,
                                            IconName::GalleryVerticalEnd,
                                            "录像库",
                                            Some(self.recordings.len() + cloud_only_cnt),
                                            false,
                                            &p,
                                            window,
                                            cx,
                                        )
                                    })
                                    .child(self.render_rail_item(
                                        "rail-overview",
                                        NavTab::Overview,
                                        IconName::Cpu,
                                        "实时监控",
                                        None,
                                        rec,
                                        &p,
                                        window,
                                        cx,
                                    ))
                                    .child(self.render_rail_item(
                                        "rail-games",
                                        NavTab::Games,
                                        IconName::Bot,
                                        "游戏监测",
                                        None,
                                        false,
                                        &p,
                                        window,
                                        cx,
                                    ))
                                    .child(self.render_rail_item(
                                        "rail-settings",
                                        NavTab::Settings,
                                        IconName::Settings2,
                                        "设置",
                                        None,
                                        false,
                                        &p,
                                        window,
                                        cx,
                                    )),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .items_center()
                                    .gap_1()
                                    .child(
                                        div()
                                            .text_size(px(10.))
                                            .text_color(p.text_muted)
                                            .child(storage::format_bytes(
                                                self.snap.storage.total_bytes,
                                            )),
                                    ),
                            ),
                    )
                    .child({
                        let is_theater =
                            self.tab == NavTab::Clips && self.selected_clip.is_some();
                        let split_scroll = matches!(self.tab, NavTab::Settings)
                            || self.tab == NavTab::Clips;
                        let tab_body = match self.tab {
                            NavTab::Overview => self.render_overview(&p, cx).into_any_element(),
                            NavTab::Clips => {
                                self.render_clips(viewport, &p, cx).into_any_element()
                            }
                            NavTab::Games => self.render_games(&p, cx).into_any_element(),
                            NavTab::Settings => {
                                self.render_settings(&p, window, cx).into_any_element()
                            }
                        };
                        if split_scroll {
                            div()
                                .id("main-viewport")
                                .flex_1()
                                .min_w_0()
                                .min_h_0()
                                .h_full()
                                .overflow_hidden()
                                .when(!is_theater, |el| el.p_4())
                                .flex()
                                .flex_col()
                                .child(
                                    EffectTransition::new(Duration::from_millis(180))
                                        .ease(ease_out_cubic)
                                        .slide_y(px(8.), px(0.))
                                        .fade(0.0, 1.0)
                                        .apply(
                                            div()
                                                .relative()
                                                .flex_1()
                                                .min_h_0()
                                                .w_full()
                                                .flex()
                                                .flex_col()
                                                .child(tab_body),
                                            ("page-transition", self.tab_anim_gen),
                                        ),
                                )
                                .into_any_element()
                        } else {
                            div()
                                .id("main-scroll")
                                .flex_1()
                                .min_w_0()
                                .min_h_0()
                                .overflow_y_scroll()
                                .p_4()
                                .child(
                                    EffectTransition::new(Duration::from_millis(180))
                                        .ease(ease_out_cubic)
                                        .slide_y(px(8.), px(0.))
                                        .fade(0.0, 1.0)
                                        .apply(
                                            div().relative().child(tab_body),
                                            ("page-transition", self.tab_anim_gen),
                                        ),
                                )
                                .into_any_element()
                        }
                    }),
            )
            // 4. Argus-style Bottom Telemetry Status Bar (hidden inside full-bleed Preview Theater)
            .when(!(self.tab == NavTab::Clips && self.selected_clip.is_some()), |el| {
                el.child(
                div()
                    .h(px(28.))
                    .px_3p5()
                    .bg(p.chrome_bg)
                    .border_t_1()
                    .border_color(p.border)
                    .flex()
                    .items_center()
                    .justify_between()
                    .text_xs()
                    .text_color(p.text_muted)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .min_w_0()
                            .overflow_hidden()
                            .child(concat!("v", env!("CARGO_PKG_VERSION")))
                            .when_some(self.update_available.clone(), |el, rel| {
                                el.child(
                                    div()
                                        .id("status-update-pill")
                                        .cursor_pointer()
                                        .px_1p5()
                                        .py(px(1.))
                                        .rounded_full()
                                        .bg(p.accent_soft)
                                        .border_1()
                                        .border_color(p.accent)
                                        .text_size(px(10.))
                                        .font_semibold()
                                        .text_color(p.accent)
                                        .child(format!("↑ v{} 可更新", rel.version))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.update_banner_dismissed = false;
                                            this.tab = NavTab::Settings;
                                            this.settings_section = SettingsSection::About;
                                            this.tab_anim_gen = this.tab_anim_gen.wrapping_add(1);
                                            this.settings_anim_gen =
                                                this.settings_anim_gen.wrapping_add(1);
                                            cx.notify();
                                        })),
                                )
                            })
                            .child(format!("引擎 {}", self.snap.active_encoder))
                            .when(!self.snap.active_capture_mode.is_empty(), |el| {
                                let is_fb = !self.snap.capture_warning.is_empty();
                                el.child(
                                    div()
                                        .text_color(if is_fb { p.amber } else { p.text_muted })
                                        .child(format!("捕获 {}", self.snap.active_capture_mode)),
                                )
                            })
                            .child(format!(
                                "录像 {} 个 · {}",
                                self.snap.storage.file_count,
                                storage::format_bytes(self.snap.storage.total_bytes)
                            ))
                            .child(div().min_w_0().truncate().child(self.notice.clone())),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_shrink_0()
                            .items_center()
                            .gap_3()
                            .when(
                                !(self.tab == NavTab::Settings && self.settings_section == SettingsSection::About),
                                |d| d.child(self.developer_credits(&p, false, cx).pr_3().border_r_1().border_color(p.border)),
                            )
                            .child(
                                div()
                                    .id("footer-rec-status")
                                    .flex()
                                    .items_center()
                                    .gap_1p5()
                                    .child(if rec_tx.is_some() {
                                        Spinner::new()
                                            .icon(IconName::LoaderCircle)
                                            .with_size(px(10.))
                                            .color(Hsla::from(p.amber))
                                            .into_any_element()
                                    } else {
                                        div()
                                            .size(px(6.))
                                            .rounded_full()
                                            .bg(if rec { p.danger } else { p.accent })
                                            .into_any_element()
                                    })
                                    .child(match rec_tx {
                                        Some(RecTransition::Starting) => "正在启动录制...".into(),
                                        Some(RecTransition::Stopping) => "正在封口 MP4...".into(),
                                        None if rec => {
                                            format!("录制中 {}", format_duration(self.snap.elapsed_sec))
                                        }
                                        None => "每 1 秒刷新".into(),
                                    }),
                            )
                            .child(
                                div()
                                    .id("status-theme-toggle")
                                    .cursor_pointer()
                                    .px_2()
                                    .py_0p5()
                                    .rounded(px(5.))
                                    .bg(p.card_bg)
                                    .border_1()
                                    .border_color(p.border)
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .text_color(p.text_secondary)
                                    .child(
                                        Icon::new(if is_dark {
                                            IconName::Sun
                                        } else {
                                            IconName::Moon
                                        })
                                        .size(px(12.)),
                                    )
                                    .child(if is_dark { "浅色" } else { "深色" })
                                    .on_click(cx.listener(|this, _, win, cx| {
                                        let next = if cx.theme().mode.is_dark() {
                                            ThemeMode::Light
                                        } else {
                                            ThemeMode::Dark
                                        };
                                        Theme::change(next, Some(win), cx);
                                        let dark = next.is_dark();
                                        this.draft.dark_mode = dark;
                                        let mut persisted = this.snap.config.clone();
                                        persisted.dark_mode = dark;
                                        if this.engine.update_config(persisted).is_ok() {
                                            this.snap.config.dark_mode = dark;
                                        }
                                        cx.notify();
                                    })),
                            ),
                    ),
            )
            })
            })
            .when_some(self.toast_msg.clone(), |el, (msg, is_err, _)| {
                let tone = if is_err { p.danger } else { p.success };
                el.child(
                    div()
                        .id("floating-toast")
                        .absolute()
                        .bottom(px(40.))
                        .right(px(16.))
                        .max_w(px(440.))
                        .px_3p5()
                        .py_2p5()
                        .rounded(px(10.))
                        .bg(p.card_bg)
                        .border_1()
                        .border_color(tone)
                        .shadow_lg()
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .gap_2()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.toast_msg = None;
                            cx.notify();
                        }))
                        .child(if is_err {
                            div()
                                .size(px(16.))
                                .rounded_full()
                                .bg(p.danger)
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(11.))
                                .font_bold()
                                .text_color(rgb(0xffffff))
                                .child("!")
                                .into_any_element()
                        } else {
                            Icon::new(IconName::CircleCheck)
                                .size(px(16.))
                                .text_color(p.success)
                                .into_any_element()
                        })
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_xs()
                                .font_medium()
                                .text_color(p.text_primary)
                                .child(msg),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(p.text_muted)
                                .child("×"),
                        ),
                )
            })
    }
}

fn format_duration(sec: f64) -> String {
    let total = sec.max(0.0) as u64;
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    if h > 0 {
        format!("{h:02}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}

fn format_timecode(sec: f64) -> String {
    let clamped = sec.max(0.0);
    let mins = (clamped / 60.0).floor() as u64;
    let rem = clamped - (mins as f64 * 60.0);
    format!("{mins:02}:{rem:04.1}")
}

fn game_accent_color(game: &str, p: &Palette) -> Rgba {
    let lower = game.to_ascii_lowercase();
    if lower.contains("rainbow") {
        p.accent
    } else if lower.contains("tarkov") {
        p.amber
    } else if lower.contains("valorant") || lower.contains("apex") {
        p.rose
    } else if lower.contains("cs2") || lower.contains("league") {
        p.purple
    } else {
        p.success
    }
}

fn parse_cloud_timestamp_unix(filename: &str, created_time: &str) -> i64 {
    let mut stem = filename
        .strip_suffix(".mp4")
        .or_else(|| filename.strip_suffix(".mkv"))
        .unwrap_or(filename);
    if let Some(rest) = stem.strip_prefix("clip_") {
        if let Some((_, after_range)) = rest.split_once('_') {
            stem = after_range;
        }
    }
    let parts: Vec<&str> = stem.split('_').collect();
    if parts.len() >= 2 && parts[0].len() == 8 && parts[1].len() == 6 {
        let candidate = format!("{}_{}", parts[0], parts[1]);
        if let Ok(ndt) = NaiveDateTime::parse_from_str(&candidate, "%Y%m%d_%H%M%S") {
            if let Some(dt) = Local.from_local_datetime(&ndt).earliest() {
                return dt.timestamp();
            }
        }
    }
    let ct = created_time.trim();
    if let Ok(ndt) = NaiveDateTime::parse_from_str(ct, "%Y-%m-%d %H:%M")
        .or_else(|_| NaiveDateTime::parse_from_str(ct, "%Y-%m-%d %H:%M:%S"))
    {
        return Utc.from_utc_datetime(&ndt).timestamp();
    }
    0
}

fn format_unix_short(ts: i64) -> String {
    Local
        .timestamp_opt(ts, 0)
        .single()
        .map(|dt| dt.format("%m-%d %H:%M").to_string())
        .unwrap_or_else(|| "未知时间".into())
}

fn format_unix_full(ts: i64) -> String {
    Local
        .timestamp_opt(ts, 0)
        .single()
        .map(|dt| dt.format("%Y-%m-%d %H:%M:%S").to_string())
        .unwrap_or_else(|| "未知时间".into())
}

include!("trim_theater.rs");
include!("studio_ui.rs");

#[cfg(test)]
mod cover_tests {
    use crate::clipper;
    #[test]
    #[ignore = "requires local recording fixtures"]
    fn verify_gallery_covers() {
        let paths = std::env::var("VIGIL_COVER_PATHS").unwrap();
        for path in paths.split(';') {
            let frame = clipper::decode_preview_frame(path, 2.0, 288)
                .or_else(|_| clipper::decode_preview_frame(path, 0.0, 288)).unwrap();
            println!("{} {}x{}", path, frame.width, frame.height);
            assert!(frame.into_render_image().is_some());
        }
    }
}
