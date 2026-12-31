use crate::{
    clipper,
    config::AppConfig,
    r6_rec::{self, HighlightMark},
};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::Mutex,
};

pub const MODES: [&str; 4] = ["关闭", "仅击杀", "击杀 + 阵亡", "击杀 + 击倒 + 阵亡"];
pub const SCENES: [&str; 4] = ["纯色", "彩六 · 雪夜木屋", "塔科夫 · 工业区", "自定义"];
#[derive(Clone, Copy, Serialize, Deserialize)]
pub struct Options {
    pub mode: usize,
    pub scene: usize,
}
impl Options {
    fn file() -> PathBuf {
        AppConfig::config_path().with_file_name("studio.json")
    }
    pub fn read() -> Self {
        let mut x: Self = fs::read(Self::file())
            .ok()
            .and_then(|v| serde_json::from_slice(&v).ok())
            .unwrap_or(Self { mode: 0, scene: 1 });
        x.mode = x.mode.min(3);
        if x.scene >= SCENES.len() { x.scene = 0; }
        x
    }
    pub fn save(&self) -> std::io::Result<()> {
        let file = Self::file();
        fs::create_dir_all(file.parent().unwrap())?;
        let temp = file.with_extension("tmp");
        fs::write(&temp, serde_json::to_vec(self)?)?;
        fs::rename(temp, file)
    }
}

pub fn is_down(k: &str) -> bool {
    matches!(
        k,
        "down" | "knock" | "dbno" | "injure" | "knockdown" | "downed"
    )
}
fn accept(k: &str, m: usize) -> bool {
    (m > 0 && k == "kill") || (m >= 2 && k == "death") || (m == 3 && is_down(k))
}
pub fn tagged(s: &str) -> bool {
    s.starts_with("clip_R6-")
}
fn plan(marks: &[HighlightMark], dur: f64, mode: usize) -> Vec<Vec<(f64, f64)>> {
    let mut sorted = marks.to_vec();
    sorted.sort_by(|a, b| a.video_sec.total_cmp(&b.video_sec));
    let mut games: Vec<Vec<(f64, f64)>> = vec![vec![]];
    let mut last = 0u32;
    let mut key = String::new();
    for mark in sorted {
        let t = mark.video_sec;
        if !t.is_finite() || t < 0.0 || t > dur {
            continue;
        }
        if mark.round > 0 {
            if (!mark.game_id.is_empty() && !key.is_empty() && mark.game_id != key)
                || ((mark.game_id.is_empty() || key.is_empty()) && mark.round < last)
            {
                games.push(vec![]);
            }
            key = mark.game_id;
            last = mark.round;
        }
        if !accept(&mark.kind, mode) {
            continue;
        }
        let start = (t - 8.).max(0.);
        let end = (t + 4.).min(dur);
        let segs = games.last_mut().unwrap();
        if let Some(prev) = segs.last_mut() {
            if start <= prev.1 + 0.6 {
                prev.1 = end.max(prev.1);
                continue;
            }
        }
        if end > start + 0.2 {
            segs.push((start, end));
        }
    }
    games.into_iter().filter(|x| !x.is_empty()).collect()
}
static EXPORT: Mutex<()> = Mutex::new(());
pub fn export(
    path: &str,
    dur: f64,
    mode: usize,
    marks: &[HighlightMark],
) -> Result<Vec<String>, String> {
    let _guard = EXPORT.lock().map_err(|_| "自动剪辑器异常")?;
    let src = Path::new(path);
    let root = src.parent().ok_or("找不到录像目录")?;
    let name = src
        .file_name()
        .and_then(|x| x.to_str())
        .ok_or("文件名无效")?;
    if !name.to_lowercase().contains("rainbowsix")
        || name.starts_with("clip_")
        || !name.to_lowercase().ends_with(".mp4")
    {
        return Err("请选择彩六 MP4 原片".into());
    }
    let games = plan(marks, dur, mode);
    if games.is_empty() {
        return Err("没有符合当前模式的事件".into());
    }
    let temp = root.join(format!(
        ".vigil-cut-{}-{}",
        std::process::id(),
        chrono::Utc::now().timestamp_micros()
    ));
    fs::create_dir(&temp).map_err(|e| e.to_string())?;
    let mut files = vec![];
    let result = (|| {
        for (i, segs) in games.iter().enumerate() {
            let mut offsets = Vec::new();
            let output =
                clipper::stitch_with_offsets(path, temp.to_str(), segs, None, 1., &mut offsets)?;
            if offsets.len() != segs.len() {
                return Err("集锦缺失片段，无法生成正确的书签".into());
            }
            let mut mapped = Vec::new();
            for (&(start, end), &(base, offset, length)) in segs.iter().zip(&offsets) {
                for mark in marks
                    .iter()
                    .filter(|m| accept(&m.kind, mode) && m.video_sec >= start && m.video_sec <= end)
                {
                    let source = (mark.video_sec * 10_000_000.).round() as i64;
                    let mut entry = mark.clone();
                    entry.video_sec =
                        (offset + (source - base).clamp(0, length - 1)) as f64 / 10_000_000.;
                    mapped.push(entry);
                }
            }
            mapped.sort_by(|a, b| a.video_sec.total_cmp(&b.video_sec));
            if mapped.is_empty() {
                return Err("未能映射任何事件".into());
            }
            let staged = r6_rec::marks_sidecar_path(&output);
            fs::write(
                &staged,
                serde_json::to_vec_pretty(&mapped).map_err(|e| e.to_string())?,
            )
            .map_err(|e| e.to_string())?;
            let mut v = 1;
            let dest = loop {
                let candidate = root.join(format!(
                    "clip_R6-{}-{:02}-v{}_{name}",
                    ["", "K", "KD", "KND"][mode],
                    i + 1,
                    v
                ));
                if !candidate.try_exists().map_err(|e| e.to_string())?
                    && !r6_rec::marks_sidecar_path(&candidate.to_string_lossy())
                        .try_exists()
                        .map_err(|e| e.to_string())?
                {
                    break candidate;
                }
                v += 1;
            };
            let sidecar = r6_rec::marks_sidecar_path(&dest.to_string_lossy());
            fs::rename(&staged, &sidecar).map_err(|e| e.to_string())?;
            if let Err(e) = fs::rename(&output, &dest) {
                let _ = fs::rename(&sidecar, &staged);
                return Err(format!("保存失败：{e}，临时文件 {output}"));
            }
            files.push(dest.to_string_lossy().into_owned());
        }
        Ok(files)
    })();
    let _ = fs::remove_dir(temp);
    result
}
pub fn remove_mark(
    path: &str,
    index: usize,
    expected: &[HighlightMark],
) -> Result<Vec<HighlightMark>, String> {
    let file = r6_rec::marks_sidecar_path(path);
    let bytes = fs::read(&file).map_err(|e| e.to_string())?;
    let mut current: Vec<HighlightMark> =
        serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
    if current.len() != expected.len()
        || index >= current.len()
        || current.iter().zip(expected).any(|(a, b)| {
            a.kind != b.kind || (a.video_sec - b.video_sec).abs() > 0.001 || a.round != b.round
        })
    {
        return Err("书签有变化，请重新打开录像".into());
    }
    current.remove(index);
    let tmp = file.with_extension(format!("{}.tmp", std::process::id()));
    fs::write(&tmp, serde_json::to_vec_pretty(&current).unwrap()).map_err(|e| e.to_string())?;
    if fs::read(&file).ok().as_ref() != Some(&bytes) {
        return Err("书签已更新，请重试".into());
    }
    fs::write(format!("{path}.marks.edited"), b"1").map_err(|e| e.to_string())?;
    fs::rename(tmp, file).map_err(|e| e.to_string())?;
    Ok(current)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn studio_modes() {
        let mark = |t, k: &str, r| HighlightMark {
            video_sec: t,
            kind: k.into(),
            round: r,
            clock_str: String::new(),
            label: k.into(),
            game_id: String::new(),
        };
        let m = [
            mark(3., "kill", 1),
            mark(9., "kill", 1),
            mark(40., "down", 2),
            mark(70., "death", 2),
            mark(100., "manual", 2),
            mark(122., "kill", 1),
        ];
        for mode in 0..4 {
            let g = plan(&m, 124., mode);
            println!("mode={mode} {g:?}");
            assert_eq!(g.iter().map(Vec::len).sum::<usize>(), [0, 2, 3, 4][mode]);
        }
        assert_eq!(plan(&m, 124., 1), vec![vec![(0., 13.)], vec![(114., 124.)]]);
    }
    #[test]
    fn studio_bookmark() {
        let path = std::env::temp_dir()
            .join(format!(
                "RainbowSix-{}-{}.mp4",
                std::process::id(),
                chrono::Utc::now().timestamp_micros()
            ))
            .to_string_lossy()
            .to_string();
        r6_rec::append_game_mark(&path, 2.0, "kill", 1, "a".into()).unwrap();
        let m = r6_rec::load_or_extract_marks(&path, 4., "");
        assert!(remove_mark(&path, 0, &m).unwrap().is_empty());
        assert!(r6_rec::load_or_extract_marks(&path, 4., "").is_empty());
        assert!(remove_mark(&path, 0, &m).is_err());
        r6_rec::delete_marks_sidecar(&path);
    }
    #[test]
    fn studio_export() {
        let Ok(sample) = std::env::var("VIGIL_STUDIO_TEST_MP4") else {
            return;
        };
        let path = sample.as_str();
        let dur = clipper::get_mp4_duration_sec(path).unwrap();
        let marks = r6_rec::load_or_extract_marks(path, dur, "");
        let out = export(path, dur, 1, &marks).unwrap();
        println!("duration={dur} marks={} out={out:?}", marks.len());
        assert!(!out.is_empty());
        for file in &out {
            let saved: Vec<HighlightMark> =
                serde_json::from_slice(&fs::read(r6_rec::marks_sidecar_path(file)).unwrap())
                    .unwrap();
            assert!(!saved.is_empty());
            assert!(saved.iter().all(|m| m.kind == "kill"));
        }
        assert!(clipper::get_mp4_duration_sec(&out[0]).unwrap() > 12.);
    }
}
