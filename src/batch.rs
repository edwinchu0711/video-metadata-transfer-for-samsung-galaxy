use crate::mp4;
use anyhow::{ensure, Context, Result};
use std::{fs, path::PathBuf, sync::mpsc, thread};

#[derive(Clone, Copy, PartialEq)]
pub enum Status {
    Ready,
    Missing,
    Existing,
    Working,
    Done,
    Failed,
}

#[derive(Clone)]
pub struct Video {
    pub original: PathBuf,
    pub compressed: PathBuf,
    pub destination: PathBuf,
    pub source_size: Option<u64>,
    pub size: u64,
    pub status: Status,
    pub selected: bool,
    pub error: String,
}

pub const DEFAULT_SUFFIX: &str = "_compressed";

pub fn valid_suffix(value: &str) -> bool {
    !value.trim().is_empty()
        && value.encode_utf16().count() <= 64
        && !value
            .chars()
            .any(|c| c.is_control() || "<>:\"/\\|?*".contains(c))
}

pub fn scan(folders: &[PathBuf; 3], suffix: &str) -> Result<Vec<Video>> {
    ensure!(suffix.is_empty() || valid_suffix(suffix), "檔名後綴無效");
    for path in folders {
        ensure!(path.is_dir(), "請選擇有效的資料夾：{}", path.display());
    }
    let paths = folders
        .iter()
        .map(fs::canonicalize)
        .collect::<std::io::Result<Vec<_>>>()?;
    ensure!(
        paths[0] != paths[1] && paths[0] != paths[2] && paths[1] != paths[2],
        "原片、壓縮片和成品請使用三個不同的資料夾。"
    );
    let mut videos = Vec::new();
    for file in fs::read_dir(&folders[1]).context("無法讀取壓縮片資料夾")? {
        let file = file?;
        let compressed = file.path();
        if !file.file_type()?.is_file()
            || !compressed
                .extension()
                .is_some_and(|s| s.eq_ignore_ascii_case("mp4"))
        {
            continue;
        }
        let stem = compressed.file_stem().unwrap_or_default().to_string_lossy();
        let stem = stem.strip_suffix(DEFAULT_SUFFIX).unwrap_or(&stem);
        let original = folders[0].join(format!("{stem}.mp4"));
        let destination = folders[2].join(format!("{stem}{suffix}.mp4"));
        let source_size = original
            .metadata()
            .ok()
            .filter(|m| m.is_file())
            .map(|m| m.len());
        let status = if destination.exists() {
            Status::Existing
        } else if source_size.is_none() {
            Status::Missing
        } else {
            Status::Ready
        };
        videos.push(Video {
            original,
            compressed,
            destination,
            source_size,
            size: file.metadata()?.len(),
            status,
            selected: status == Status::Ready,
            error: String::new(),
        });
    }
    videos.sort_by(|a, b| a.compressed.cmp(&b.compressed));
    let mut names = std::collections::HashSet::new();
    for video in &mut videos {
        if video.status == Status::Ready && !names.insert(video.destination.clone()) {
            video.selected = false;
            video.status = Status::Failed;
            video.error = "另一支影片使用相同的成品檔名".into();
        }
    }
    Ok(videos)
}

pub enum Event {
    Started(usize),
    Finished(usize, Result<()>),
    Complete,
}

pub fn start(videos: &[Video], ctx: eframe::egui::Context) -> mpsc::Receiver<Event> {
    let jobs: Vec<_> = videos
        .iter()
        .enumerate()
        .filter(|(_, v)| v.selected && v.status == Status::Ready)
        .map(|(i, v)| (i, v.clone()))
        .collect();
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        for (index, video) in jobs {
            if sender.send(Event::Started(index)).is_err() {
                return;
            }
            ctx.request_repaint();
            let result = mp4::process(&video.original, &video.compressed, &video.destination);
            if sender.send(Event::Finished(index, result)).is_err() {
                return;
            }
            ctx.request_repaint();
        }
        let _ = sender.send(Event::Complete);
        ctx.request_repaint();
    });
    receiver
}
