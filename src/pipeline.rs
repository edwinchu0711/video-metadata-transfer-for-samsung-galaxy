use crate::{
    handbrake::{Job, Progress},
    matroska, mp4,
};
use anyhow::{ensure, Context, Result};
use std::{
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};

fn report(capture: &mp4::Capture) -> String {
    let mut written = Vec::new();
    let mut missing = Vec::new();
    let field = |part: &str| capture.fields.iter().any(|(key, _)| key.ends_with(part));
    let tag = |key: &[u8; 4]| capture.boxes.iter().any(|(name, _)| name == key);
    for (present, name) in [
        (
            capture.time > 0 || field("creationdate") || tag(b"\xa9day"),
            "拍攝時間",
        ),
        (field("utc_offset") || field("creationdate"), "時區"),
        (field("model") || tag(b"auth"), "機型"),
        (tag(b"cami"), "鏡頭資訊"),
        (tag(b"smta"), "縮圖"),
        (field("ISO6709") || tag(b".xyz") || tag(b"\xa9xyz"), "位置"),
    ] {
        if present {
            written.push(name);
        } else {
            missing.push(name);
        }
    }
    let mut text = format!("已寫入 {}", written.join("、"));
    if !missing.is_empty() {
        text.push_str(&format!("　原片缺少 {}", missing.join("、")));
    }
    text
}

fn transfer(
    job: &Job,
    input: &Path,
    compressed: &Path,
    finished: &Path,
    capture: &mp4::Capture,
    progress: &impl Fn(Progress),
) -> Result<String> {
    ensure!(
        capture.time != 0 || !capture.fields.is_empty() || !capture.boxes.is_empty(),
        "原片沒有可用的拍攝資訊"
    );
    match job.format() {
        "av_mp4" | "av_mov" => {
            mp4::write_capture(input, compressed, finished, false)?;
            progress(Progress::Verifying);
            let saved = mp4::capture(finished)?;
            ensure!(
                (capture.time == 0 || saved.time == capture.time)
                    && capture.boxes.iter().all(|item| saved.boxes.contains(item))
                    && capture
                        .fields
                        .iter()
                        .all(|item| saved.fields.contains(item)),
                "寫入後驗證失敗"
            );
        }
        "av_mkv" | "av_webm" => {
            matroska::write(compressed, finished, capture)?;
            progress(Progress::Verifying);
        }
        _ => anyhow::bail!("此格式尚無可用的拍攝資訊欄位"),
    }
    Ok(report(capture))
}

pub fn wait_until_running(cancel: &AtomicBool, pause: &AtomicBool) -> Result<()> {
    while pause.load(Ordering::Relaxed) && !cancel.load(Ordering::Relaxed) {
        std::thread::sleep(std::time::Duration::from_millis(80));
    }
    ensure!(!cancel.load(Ordering::Relaxed), "已取消");
    Ok(())
}

#[cfg(test)]
#[allow(dead_code)]
pub fn convert(
    job: &Job,
    input: &Path,
    destination: &Path,
    cancel: &AtomicBool,
    progress: impl Fn(Progress) + Send + Clone + 'static,
) -> Result<String> {
    convert_controlled(job, input, destination, cancel, &AtomicBool::default(), progress)
}

pub fn convert_controlled(
    job: &Job,
    input: &Path,
    destination: &Path,
    cancel: &AtomicBool,
    pause: &AtomicBool,
    progress: impl Fn(Progress) + Send + Clone + 'static,
) -> Result<String> {
    ensure!(!destination.exists(), "已有同名成品");
    let folder = destination.parent().context("找不到成品資料夾")?;
    let temp = tempfile::tempdir_in(folder)?;
    let compressed = temp.path().join(format!("video.{}", job.extension()));
    let original = mp4::capture(input);
    wait_until_running(cancel, pause)?;
    job.encode(input, &compressed, cancel, pause, progress.clone())?;
    wait_until_running(cancel, pause)?;
    progress(Progress::Metadata);
    let finished = temp.path().join(format!("finished.{}", job.extension()));
    let result = original
        .and_then(|capture| transfer(job, input, &compressed, &finished, &capture, &progress));
    wait_until_running(cancel, pause)?;
    let (source, report) = match result {
        Ok(report) => {
            job.verify(&finished, cancel)?;
            (finished, report)
        }
        Err(error) => {
            progress(Progress::Verifying);
            job.verify(&compressed, cancel)?;
            (
                compressed,
                format!("已保留壓縮片，未寫入拍攝資訊。{error:#}"),
            )
        }
    };
    wait_until_running(cancel, pause)?;
    #[cfg(windows)]
    std::fs::rename(&source, destination)?;
    #[cfg(not(windows))]
    std::fs::hard_link(&source, destination)?;
    Ok(report)
}
