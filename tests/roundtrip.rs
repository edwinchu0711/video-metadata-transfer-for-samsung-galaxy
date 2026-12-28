#[path = "../src/mp4.rs"]
mod mp4;

#[allow(dead_code)]
#[path = "../src/handbrake.rs"]
mod handbrake;
#[path = "../src/matroska.rs"]
mod matroska;
#[path = "../src/pipeline.rs"]
mod pipeline;
use anyhow::Context;
use std::{fs, path::Path, sync::atomic::AtomicBool};

#[test]
#[ignore = "Requires HandBrakeCLI and the local S25 sample"]
fn compress_and_transfer() -> anyhow::Result<()> {
    let root = std::env::var("SAMSUNG_TEST_FILES")?;
    let input = Path::new(&root).join("input/20261202_215804.mp4");
    let cli = handbrake::discover(Some(&std::env::current_dir()?.join("HandBrakeCLI.exe")))?
        .context("HandBrakeCLI.exe")?;
    let catalog = handbrake::Catalog::load(&cli)?;
    let name = "Fast 1080p30";
    assert!(catalog.names.iter().any(|s| s == name));
    let preset = handbrake::Preset::load(&cli, name)?;
    let job = handbrake::Job {
        cli,
        preset,
        options: Default::default(),
    };
    job.validate(&catalog)?;
    let folder = tempfile::tempdir_in(".")?;
    let output = std::env::var_os("SAMSUNG_TEST_OUTPUT")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| folder.path().join("測試成品 1.mp4"));
    let cancel = AtomicBool::new(true);
    assert!(pipeline::convert(&job, &input, &output, &cancel, |_| {}).is_err());
    assert!(!output.exists());
    cancel.store(false, std::sync::atomic::Ordering::Relaxed);
    let report = pipeline::convert(&job, &input, &output, &cancel, |progress| {
        if !matches!(progress, handbrake::Progress::Encoding(_)) {
            println!("{progress:?}")
        }
    })?;
    println!("{} bytes: {report}", output.metadata()?.len());
    assert_eq!(mp4::capture(&input)?, mp4::capture(&output)?);
    assert!(pipeline::convert(&job, &input, &output, &cancel, |_| {}).is_err());
    Ok(())
}

#[test]
#[ignore = "Requires HandBrakeCLI and the local S25 sample"]
fn other_containers() -> anyhow::Result<()> {
    let root = std::env::var("SAMSUNG_TEST_FILES")?;
    let input = Path::new(&root).join("input/20261202_215804.mp4");
    let cli = handbrake::discover(Some(&std::env::current_dir()?.join("HandBrakeCLI.exe")))?
        .context("HandBrakeCLI.exe")?;
    let catalog = handbrake::Catalog::load(&cli)?;
    let preset = handbrake::Preset::load(&cli, "Fast 1080p30")?;
    let folder = tempfile::tempdir_in(".")?;
    let cancel = AtomicBool::new(false);
    for format in ["av_mkv", "av_mov", "av_webm"] {
        let job = handbrake::Job {
            cli: cli.clone(),
            preset: preset.clone(),
            options: handbrake::Options {
                format: Some(format.into()),
                height: Some(480),
                fps: Some("24".into()),
                encoder: (format == "av_webm").then(|| "VP9".into()),
                ..Default::default()
            },
        };
        job.validate(&catalog)?;
        let output = folder.path().join(format!("測試成品.{}", job.extension()));
        let report = pipeline::convert(&job, &input, &output, &cancel, |_| {})?;
        println!("{format} {} bytes: {report}", output.metadata()?.len());
        assert!(report.starts_with("已寫入"));
        if format == "av_mov" {
            assert_eq!(mp4::capture(&input)?, mp4::capture(&output)?);
        } else {
            let file = fs::read(&output)?;
            assert!(file.windows(13).any(|w| w == b"DATE_RECORDED"));
            assert!(file.windows(12).any(|w| w == b"SAMSUNG_SMTA"));
        }
    }
    Ok(())
}

#[test]
#[ignore = "Requires the local S25 sample and a Python reference file"]
fn matches_reference_and_preserves_existing_output() -> anyhow::Result<()> {
    let root = std::env::var("SAMSUNG_TEST_FILES")?;
    let root = Path::new(&root);
    let input = root.join("input/20261202_215804.mp4");
    let compressed = root.join("out/20261202_215804.mp4");
    let reference = std::env::var("SAMSUNG_TEST_REFERENCE")?;
    let temp = tempfile::tempdir_in(".")?;
    let output = temp.path().join("測試成品.mp4");
    mp4::process(&input, &compressed, &output)?;
    let expected = fs::read(reference)?;
    assert!(
        fs::read(&output)? == expected,
        "Output differs from the Python reference"
    );
    assert!(mp4::process(&input, &compressed, &output).is_err());
    assert!(fs::read(&output)? == expected);
    Ok(())
}
