//! 桌面歌词数据层：复用 SmtcReader.exe 的文件协议。
//!
//! SMTC（系统媒体传输控制）是 Windows 10/11 的跨播放器媒体总线，但 WinRT
//! 读取需要额外线程/COM 依赖。宿主机器上已经有 SmtcReader.exe 守护进程
//!（Rainmeter MusicLyrics 同款），它每 200ms 写：
//!   `state.txt`   key=value
//!   `lyrics.tsv`  时间(秒)\t歌词
//! 本模块只读这两个文件——不新增进程、不加载字体、不占额外大内存。
//!
//! 数据目录发现顺序：`GLASSDECK_SMTC_DIR` → `<data_dir>/smtc_state` →
//! `%USERPROFILE%\WorkBuddy\*\smtc_state` 里最新的 state.txt。

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// 一帧歌词卡需要的全部数据（小字符串，clone 成本可忽略）。
#[derive(Clone, Debug)]
pub struct LyricsView {
    pub title: String,
    pub artist: String,
    pub line1: String,
    pub line2: String,
    pub line3: String,
    pub position_ms: u64,
    pub duration_ms: u64,
    /// 0..1，直接可乘进度条宽度。
    pub progress: f32,
    pub playing: bool,
    pub has_media: bool,
    /// 本次状态采样时间，用于两帧之间外推进度。
    pub sampled_at: Option<Instant>,
}

impl Default for LyricsView {
    fn default() -> Self {
        LyricsView {
            title: "未检测到播放".into(),
            artist: String::new(),
            line1: "启动 SmtcReader 后显示歌词".into(),
            line2: String::new(),
            line3: String::new(),
            position_ms: 0,
            duration_ms: 0,
            progress: 0.0,
            playing: false,
            has_media: false,
            sampled_at: None,
        }
    }
}

impl LyricsView {
    /// 播放中按采样时间外推，进度条不会每 400ms 跳一下。
    pub fn position_now(&self) -> u64 {
        if !self.playing {
            return self.position_ms;
        }
        let extra = self
            .sampled_at
            .map(|t| t.elapsed().as_millis() as u64)
            .unwrap_or(0);
        let pos = self.position_ms.saturating_add(extra);
        if self.duration_ms > 0 {
            pos.min(self.duration_ms)
        } else {
            pos
        }
    }

    /// `1:23 / 4:20`；无时长时 `1:23 / --:--`。
    pub fn time_label(&self) -> String {
        let pos = format_mmss(self.position_now());
        if self.duration_ms == 0 {
            format!("{pos} / --:--")
        } else {
            format!("{pos} / {}", format_mmss(self.duration_ms))
        }
    }
}

static VIEW: OnceLock<Mutex<LyricsView>> = OnceLock::new();
static DIRTY: AtomicBool = AtomicBool::new(false);
static STARTED: AtomicBool = AtomicBool::new(false);

fn view() -> &'static Mutex<LyricsView> {
    VIEW.get_or_init(|| Mutex::new(LyricsView::default()))
}

/// 当前歌词快照（绘制线程每帧取一次）。
pub fn snapshot() -> LyricsView {
    view().lock().map(|v| v.clone()).unwrap_or_default()
}

/// 数据有变化（app 循环据此重绘）。
pub fn take_dirty() -> bool {
    DIRTY.swap(false, Ordering::Relaxed)
}

/// 启动后台读取线程（进程内只启动一次）。
pub fn start(data_dir: PathBuf) {
    if STARTED.swap(true, Ordering::Relaxed) {
        return;
    }
    let dir = discover_state_dir(&data_dir);
    eprintln!("lyrics: state dir = {}", dir.display());
    let _ = std::thread::Builder::new()
        .name("glassdeck-lyrics".into())
        .spawn(move || refresh_loop(dir));
}

fn refresh_loop(dir: PathBuf) {
    let mut lines: Vec<(f32, String)> = Vec::new();
    let mut lyric_stamp: Option<(u64, Option<std::time::SystemTime>)> = None;
    loop {
        let next = read_once(&dir, &mut lines, &mut lyric_stamp);
        {
            let mut cur = match view().lock() {
                Ok(v) => v,
                Err(_) => return,
            };
            if changed(&cur, &next) {
                DIRTY.store(true, Ordering::Relaxed);
            }
            *cur = next;
        }
        std::thread::sleep(Duration::from_millis(400));
    }
}

fn read_once(
    dir: &Path,
    lines: &mut Vec<(f32, String)>,
    lyric_stamp: &mut Option<(u64, Option<std::time::SystemTime>)>,
) -> LyricsView {
    let mut out = LyricsView::default();
    let Ok(text) = fs::read_to_string(dir.join("state.txt")) else {
        return out;
    };
    let kv = parse_kv(&text);
    let has_media = kv.get("hasmedia").is_some_and(|v| v == "1");
    if !has_media {
        // state.txt 超过 10 秒没更新 = 守护进程没在跑（它每 200ms 写一次）。
        let stale = fs::metadata(dir.join("state.txt"))
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|d| d.as_secs() > 10);
        if stale {
            out.title = "未检测到播放".into();
            out.line1 = "启动 SmtcReader 后显示歌词".into();
        } else {
            out.title = "暂无播放".into();
            out.line1 = "正在播放时自动显示歌词".into();
        }
        out.sampled_at = Some(Instant::now());
        return out;
    }

    out.has_media = true;
    out.title = kv.get("title").cloned().unwrap_or_default();
    if out.title.is_empty() {
        out.title = "未知曲目".into();
    }
    out.artist = kv.get("artist").cloned().unwrap_or_default();
    out.position_ms = kv.get("position").and_then(|v| v.parse().ok()).unwrap_or(0);
    out.duration_ms = kv.get("duration").and_then(|v| v.parse().ok()).unwrap_or(0);
    out.playing = kv.get("playing").is_some_and(|v| v == "1");
    out.progress = kv
        .get("progress")
        .and_then(|v| v.parse::<f32>().ok())
        .unwrap_or(0.0)
        .clamp(0.0, 100.0)
        / 100.0;

    // 歌词文件只在变化时重读/重解析。
    let path = dir.join("lyrics.tsv");
    let meta = fs::metadata(&path).ok();
    let stamp = meta
        .as_ref()
        .map(|m| (m.len(), m.modified().ok()))
        .unwrap_or((0, None));
    let need_reload = lyric_stamp.as_ref() != Some(&stamp) || lines.is_empty();
    if need_reload {
        *lyric_stamp = Some(stamp);
        *lines = fs::read_to_string(&path)
            .map(|raw| parse_tsv(&raw))
            .unwrap_or_default();
    }

    if lines.is_empty() {
        out.line1 = "暂无歌词".into();
    } else if let Some(i) = find_line(lines, out.position_ms as f32 / 1000.0) {
        out.line1 = lines[i].1.clone();
        if let Some(next) = lines.get(i + 1) {
            out.line2 = next.1.clone();
        }
        if let Some(next) = lines.get(i + 2) {
            out.line3 = next.1.clone();
        }
    }
    out.sampled_at = Some(Instant::now());
    out
}

/// 只比较会影响画面的字段；位置按 250ms 粒度节流重绘。
fn changed(a: &LyricsView, b: &LyricsView) -> bool {
    a.title != b.title
        || a.artist != b.artist
        || a.line1 != b.line1
        || a.line2 != b.line2
        || a.line3 != b.line3
        || a.playing != b.playing
        || a.has_media != b.has_media
        || (a.position_ms / 250) != (b.position_ms / 250)
        || (a.progress - b.progress).abs() > 0.005
}

/// 解析 `key=value` 文本（容忍 CRLF）。
pub fn parse_kv(text: &str) -> std::collections::HashMap<String, String> {
    let mut out = std::collections::HashMap::new();
    for line in text.lines() {
        if let Some((k, v)) = line.trim_end_matches('\r').split_once('=') {
            out.insert(k.to_string(), v.to_string());
        }
    }
    out
}

/// 解析 `时间(秒)\t歌词`，过滤空行并按时间排序。
pub fn parse_tsv(raw: &str) -> Vec<(f32, String)> {
    let mut out: Vec<(f32, String)> = raw
        .lines()
        .filter_map(|line| {
            let (t, text) = line.trim_end_matches('\r').split_once('\t')?;
            let sec: f32 = t.trim().parse().ok()?;
            let text = text.trim();
            if text.is_empty() {
                None
            } else {
                Some((sec, text.to_string()))
            }
        })
        .collect();
    out.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    out
}

/// 当前歌词行：最后一个 `t <= pos` 的下标。
pub fn find_line(lines: &[(f32, String)], pos: f32) -> Option<usize> {
    lines.iter().rposition(|(t, _)| *t <= pos)
}

/// 毫秒 → `m:ss`。
pub fn format_mmss(ms: u64) -> String {
    let total = ms / 1000;
    format!("{}:{:02}", total / 60, total % 60)
}

fn discover_state_dir(data_dir: &Path) -> PathBuf {
    if let Ok(p) = std::env::var("GLASSDECK_SMTC_DIR") {
        let p = PathBuf::from(p);
        if p.join("state.txt").exists() {
            return p;
        }
    }
    let own = data_dir.join("smtc_state");
    if own.join("state.txt").exists() {
        return own;
    }
    if let Some(home) = std::env::var_os("USERPROFILE") {
        let root = PathBuf::from(home).join("WorkBuddy");
        let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
        if let Ok(rd) = fs::read_dir(root) {
            for e in rd.flatten() {
                let p = e.path().join("smtc_state");
                let Ok(m) = fs::metadata(p.join("state.txt")) else {
                    continue;
                };
                let Ok(t) = m.modified() else { continue };
                if best.as_ref().is_none_or(|(bt, _)| t > *bt) {
                    best = Some((t, p));
                }
            }
        }
        if let Some((_, p)) = best {
            return p;
        }
    }
    own
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kv_parses_crlf() {
        let kv = parse_kv("hasmedia=1\r\ntitle=晴天\r\nartist=周杰伦\r\n");
        assert_eq!(kv["hasmedia"], "1");
        assert_eq!(kv["title"], "晴天");
        assert_eq!(kv["artist"], "周杰伦");
    }

    #[test]
    fn tsv_filters_blank_and_sorts() {
        let raw = "10.5\t第二行\r\n5.0\t第一行\n20\t   \n";
        let lines = parse_tsv(raw);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].1, "第一行");
        assert_eq!(lines[1].1, "第二行");
    }

    #[test]
    fn lyric_index_is_last_line_before_position() {
        let lines = vec![
            (0.0, "a".to_string()),
            (5.0, "b".to_string()),
            (9.5, "c".to_string()),
        ];
        assert_eq!(find_line(&lines, 0.0), Some(0));
        assert_eq!(find_line(&lines, 5.0), Some(1));
        assert_eq!(find_line(&lines, 7.2), Some(1));
        assert_eq!(find_line(&lines, 99.0), Some(2));
        assert_eq!(find_line(&[], 1.0), None);
    }

    #[test]
    fn time_labels() {
        assert_eq!(format_mmss(0), "0:00");
        assert_eq!(format_mmss(65_000), "1:05");
        let mut v = LyricsView::default();
        v.duration_ms = 260_000;
        v.position_ms = 83_000;
        assert_eq!(v.time_label(), "1:23 / 4:20");
    }
}
