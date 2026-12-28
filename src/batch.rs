use crate::{
    handbrake::{Job, Options, Progress},
    mp4, pipeline,
};
use anyhow::{ensure, Context, Result};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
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
    pub duration: Option<f64>,
    pub info: Option<mp4::VideoInfo>,
    pub detected: Option<crate::handbrake::Preset>,
    pub status: Status,
    pub selected: bool,
    pub error: String,
    pub options: Options,
    pub report: String,
}

impl Video {
    pub fn base_job(&self, job: &Job) -> Job {
        let mut base = job.clone();
        if let Some(preset) = &self.detected {
            base.preset = preset.clone();
        }
        base
    }

    pub fn settings(&self, job: &Job) -> Job {
        let mut settings = self.base_job(job);
        settings.options = job.options.overlay(&self.options);
        settings
    }
}

pub const DEFAULT_SUFFIX: &str = "_compressed";

pub fn valid_suffix(value: &str) -> bool {
    !value.trim().is_empty()
        && value.encode_utf16().count() <= 64
        && !value
            .chars()
            .any(|c| c.is_control() || "<>:\"/\\|?*".contains(c))
}

pub fn scan(folders: &[PathBuf; 3], suffix: &str, overwrite: bool) -> Result<Vec<Video>> {
    ensure!(suffix.is_empty() || valid_suffix(suffix), "檔名後綴無效");
    let folders_to_check = if overwrite {
        &folders[..2]
    } else {
        &folders[..]
    };
    for path in folders_to_check {
        ensure!(path.is_dir(), "請選擇有效的資料夾：{}", path.display());
    }
    let paths = folders_to_check
        .iter()
        .map(fs::canonicalize)
        .collect::<std::io::Result<Vec<_>>>()?;
    ensure!(paths[0] != paths[1], "原片與壓縮片請使用不同資料夾。");
    ensure!(
        overwrite || (paths[0] != paths[2] && paths[1] != paths[2]),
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
        let destination = if overwrite {
            compressed.clone()
        } else {
            folders[2].join(format!("{stem}{suffix}.mp4"))
        };
        let source_size = original
            .metadata()
            .ok()
            .filter(|m| m.is_file())
            .map(|m| m.len());
        let status = if !overwrite && destination.exists() {
            Status::Existing
        } else if source_size.is_none() {
            Status::Missing
        } else {
            Status::Ready
        };
        let (duration, info) = mp4::inspect(&original);
        let duration = duration.or_else(|| mp4::duration_seconds(&compressed));
        videos.push(Video {
            original,
            compressed,
            destination,
            source_size,
            size: file.metadata()?.len(),
            duration,
            info,
            detected: None,
            status,
            selected: status == Status::Ready && !overwrite,
            error: String::new(),
            options: Options::default(),
            report: String::new(),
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

pub fn originals(folders: &[PathBuf; 3], suffix: &str) -> Result<Vec<Video>> {
    ensure!(suffix.is_empty() || valid_suffix(suffix), "檔名後綴無效");
    let [input, _, output] = folders;
    ensure!(input.is_dir(), "請選擇有效的資料夾：{}", input.display());
    if !output.as_os_str().is_empty() {
        ensure!(output.is_dir(), "請選擇有效的資料夾：{}", output.display());
        ensure!(
            input.canonicalize()? != output.canonicalize()?,
            "原片與成品請使用不同資料夾。"
        );
    }
    let mut videos = Vec::new();
    for file in fs::read_dir(input)? {
        let file = file?;
        let original = file.path();
        if !file.file_type()?.is_file()
            || !original
                .extension()
                .is_some_and(|s| s.eq_ignore_ascii_case("mp4") || s.eq_ignore_ascii_case("mov"))
        {
            continue;
        }
        let mut name = original.file_stem().unwrap_or_default().to_os_string();
        name.push(suffix);
        name.push(".mp4");
        let (duration, info) = mp4::inspect(&original);
        videos.push(Video {
            source_size: Some(file.metadata()?.len()),
            original: original.clone(),
            compressed: original,
            destination: output.join(name),
            size: 0,
            duration,
            info,
            detected: None,
            status: Status::Ready,
            selected: true,
            error: String::new(),
            options: Options::default(),
            report: String::new(),
        });
    }
    videos.sort_by(|a, b| a.original.cmp(&b.original));
    Ok(videos)
}

pub fn plan(videos: &mut [Video], job: &Job, catalog: &crate::handbrake::Catalog) {
    let mut names = std::collections::HashSet::new();
    for video in videos {
        let settings = video.settings(job);
        let new_path = video.destination.with_extension(settings.extension());
        if new_path == video.destination
            && video.status == Status::Done
            && video.destination.exists()
        {
            continue;
        }
        video.destination = new_path;
        let previous = video.status;
        video.error.clear();
        video.report.clear();
        video.size = 0;
        video.status = if video.destination.parent().is_some_and(|path| !path.as_os_str().is_empty()) && video.destination.exists() {
            video.size = video.destination.metadata().map_or(0, |data| data.len());
            Status::Existing
        } else if let Err(error) = settings.validate(catalog) {
            video.error = error.to_string();
            Status::Failed
        } else if !names.insert(video.destination.to_string_lossy().to_lowercase()) {
            video.error = "另一支影片使用相同的成品檔名".into();
            Status::Failed
        } else {
            Status::Ready
        };
        if video.status != Status::Ready {
            video.selected = false;
        } else if previous != Status::Ready {
            video.selected = true;
        }
    }
}

pub enum Event {
    Prepared { total: f64, estimated: bool },
    Started(usize, f64),
    Progress(Progress),
    Finished(usize, Result<String>),
    Complete,
}

pub fn start(
    videos: &[Video],
    order: &[usize],
    notify: impl Fn() + Send + Sync + Clone + 'static,
    job: Option<Job>,
    overwrite: bool,
    cancel: Arc<AtomicBool>,
    pause: Arc<AtomicBool>,
) -> mpsc::Receiver<Event> {
    let jobs: Vec<_> = order.iter().copied()
        .filter(|&index| videos[index].selected && videos[index].status == Status::Ready)
        .map(|index| (index, videos[index].clone()))
        .collect();
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        let mut durations = Vec::with_capacity(jobs.len());
        for (_, video) in &jobs {
            if cancel.load(Ordering::Relaxed) {
                let _ = sender.send(Event::Complete);
                notify();
                return;
            }
            durations.push(video.duration.or_else(|| {
                mp4::duration_seconds(&video.original).or_else(|| {
                    (video.compressed != video.original)
                        .then(|| mp4::duration_seconds(&video.compressed))
                        .flatten()
                })
            }));
        }
        let known = durations.iter().flatten().count();
        let average = if known == 0 {
            1.
        } else {
            durations.iter().flatten().sum::<f64>() / known as f64
        };
        let weights: Vec<_> = durations
            .into_iter()
            .map(|v| v.unwrap_or(average))
            .collect();
        if sender
            .send(Event::Prepared {
                total: weights.iter().sum(),
                estimated: known < weights.len(),
            })
            .is_err()
        {
            return;
        }
        notify();
        for ((index, video), weight) in jobs.into_iter().zip(weights) {
            if pipeline::wait_until_running(&cancel, &pause).is_err() {
                break;
            }
            if sender.send(Event::Started(index, weight)).is_err() {
                return;
            }
            notify();
            let result = if let Some(base) = &job {
                let settings = video.settings(base);
                let progress_sender = sender.clone();
                let progress_notify = notify.clone();
                pipeline::convert_controlled(
                    &settings,
                    &video.original,
                    &video.destination,
                    &cancel,
                    &pause,
                    move |p| {
                        let _ = progress_sender.send(Event::Progress(p));
                        // The UI samples encoding progress once per second.
                        if !matches!(p, Progress::Encoding(_)) {
                            progress_notify();
                        }
                    },
                )
            } else if overwrite {
                mp4::overwrite_compressed(&video.original, &video.compressed, &cancel)
                    .map(|_| String::new())
            } else {
                mp4::process(&video.original, &video.compressed, &video.destination)
                    .map(|_| String::new())
            };
            if sender.send(Event::Finished(index, result)).is_err() {
                return;
            }
            notify();
        }
        let _ = sender.send(Event::Complete);
        notify();
    });
    receiver
}
