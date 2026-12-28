use anyhow::{bail, ensure, Context, Result};
use serde_json::Value;
use std::{
    io::{BufRead, BufReader, Read, Seek},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Tuning {
    pub encoder: String,
    pub preset: Option<String>,
    pub tune: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Options {
    pub format: Option<String>,
    pub encoder: Option<String>,
    pub height: Option<u32>,
    pub fps: Option<String>,
    pub quality: Option<f32>,
    pub tuning: Tuning,
}

impl Options {
    pub fn overlay(&self, individual: &Self) -> Self {
        let mut tuning = individual.tuning.clone();
        if tuning.encoder.is_empty() {
            tuning = self.tuning.clone();
        } else if tuning.encoder == self.tuning.encoder {
            tuning.preset = tuning.preset.or_else(|| self.tuning.preset.clone());
            tuning.tune = tuning.tune.or_else(|| self.tuning.tune.clone());
        }
        Self {
            tuning,
            format: individual.format.clone().or_else(|| self.format.clone()),
            encoder: individual.encoder.clone().or_else(|| self.encoder.clone()),
            height: individual.height.or(self.height),
            fps: individual.fps.clone().or_else(|| self.fps.clone()),
            quality: if individual.encoder.is_some() && individual.encoder != self.encoder {
                individual.quality
            } else {
                individual.quality.or(self.quality)
            },
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum QualityPriority {
    SmallestSize,
    SmallerSize,
    Size,
    #[default]
    Balanced,
    Quality,
    HigherQuality,
    HighestQuality,
}

#[derive(Clone, Debug)]
pub struct Preset {
    pub priority: QualityPriority,
    pub automatic: bool,
    // Short side after applying the resolution limit. Zero means unknown.
    pub automatic_resolution: Option<u32>,
    pub name: String,
    pub format: String,
    pub encoder: String,
    pub height: u32,
    pub fps: String,
    pub quality: f32,
    pub encoder_preset: Option<String>,
    pub encoder_tune: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Job {
    pub cli: PathBuf,
    pub preset: Preset,
    pub options: Options,
}

#[derive(Clone, Copy, Debug)]
pub enum Progress {
    PauseUnavailable,
    Encoding(f64),
    Metadata,
    Verifying,
}

const CLI_NAME: &str = "HandBrakeCLI.exe";

#[cfg(windows)]
fn registry_paths() -> Vec<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::System::Registry::{
        RegGetValueW, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ,
    };

    // Read the current values even if the process inherited PATH before installation.
    let mut paths = Vec::new();
    let mut buffer = vec![0u16; 32768];
    let value: Vec<u16> = "Path\0".encode_utf16().collect();
    for (root, key) in [
        (HKEY_LOCAL_MACHINE, r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment"),
        (HKEY_CURRENT_USER, "Environment"),
    ] {
        let key: Vec<u16> = key.encode_utf16().chain(std::iter::once(0)).collect();
        let mut bytes = (buffer.len() * size_of::<u16>()) as u32;
        let status = unsafe {
            RegGetValueW(
                root, key.as_ptr(), value.as_ptr(), RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ,
                std::ptr::null_mut(), buffer.as_mut_ptr().cast(), &mut bytes,
            )
        };
        if status == 0 {
            let length = (bytes as usize / size_of::<u16>()).saturating_sub(1);
            let path = std::ffi::OsString::from_wide(&buffer[..length]);
            paths.extend(std::env::split_paths(&path));
        }
    }
    paths
}

#[cfg(windows)]
fn installation_paths() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    let roots: Vec<_> = ["LOCALAPPDATA", "ProgramW6432", "ProgramFiles", "ProgramFiles(x86)"]
        .into_iter()
        .filter_map(std::env::var_os)
        .map(PathBuf::from)
        .collect();
    for root in &roots {
        paths.push(root.join(r"Microsoft\WinGet\Links"));
        paths.push(root.join("HandBrake"));
    }
    for root in roots {
        let packages = root.join(r"Microsoft\WinGet\Packages");
        if let Ok(entries) = std::fs::read_dir(packages) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
                if name.starts_with("handbrake.handbrake.cli_") {
                    paths.push(entry.path());
                }
            }
        }
    }
    paths
}

pub fn discover(saved: Option<&Path>) -> Result<Option<PathBuf>> {
    let mut candidates = Vec::new();
    candidates.extend(saved.map(Path::to_owned));
    if let Ok(exe) = std::env::current_exe() {
        candidates.push(exe.with_file_name(CLI_NAME));
    }
    let paths = std::env::var_os("PATH").unwrap_or_default();
    let dirs = std::env::split_paths(&paths);
    #[cfg(windows)]
    let dirs = dirs
        .chain(registry_paths())
        .chain(std::iter::once_with(installation_paths).flatten());
    let from_dirs = dirs.filter(|dir| dir.is_absolute()).map(|dir| dir.join(CLI_NAME));

    let mut access_error = None;
    for path in candidates.into_iter().chain(from_dirs) {
        match path.metadata() {
            Ok(info) if info.is_file() => return Ok(Some(path)),
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                access_error.get_or_insert_with(|| {
                    anyhow::anyhow!("無法存取 {}：{}", path.display(), error)
                });
            }
        }
    }
    match access_error {
        Some(error) => Err(error),
        None => Ok(None),
    }
}

fn command(cli: &Path) -> Command {
    let mut cmd = Command::new(cli);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    cmd.stdin(Stdio::null()).arg("--no-stdin");
    cmd
}

fn query(cli: &Path, args: &[&str]) -> Result<String> {
    let output = command(cli)
        .args(args)
        .output()
        .map_err(|error| anyhow::anyhow!("無法執行 {}：{}", cli.display(), error))?;
    let text = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    ensure!(
        output.status.success() || args == ["--preset-list"]
            || matches!(args.first().copied(), Some("--encoder-preset-list" | "--encoder-tune-list")),
        "{text}"
    );
    Ok(text)
}

#[cfg(windows)]
fn graphics_devices() -> (bool, bool) {
    let mut intel_discrete = false;
    let mut amd_integrated = false;
    let mut amd_discrete = false;
    use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ};
    let value: Vec<u16> = "DriverDesc\0".encode_utf16().collect();
    for index in 0..32 {
        let key = format!("SYSTEM\\CurrentControlSet\\Control\\Class\\{{4d36e968-e325-11ce-bfc1-08002be10318}}\\{index:04}\0");
        let key: Vec<u16> = key.encode_utf16().collect();
        let mut name = [0u16; 256];
        let mut bytes = size_of_val(&name) as u32;
        let result = unsafe {
            RegGetValueW(HKEY_LOCAL_MACHINE, key.as_ptr(), value.as_ptr(), RRF_RT_REG_SZ,
                std::ptr::null_mut(), name.as_mut_ptr().cast(), &mut bytes)
        };
        if result != 0 {
            continue;
        }
        let name = String::from_utf16_lossy(&name).to_ascii_lowercase();
        if name.contains("radeon") {
            if name.contains("radeon(tm) graphics") || name.contains("radeon graphics")
                || name.contains("radeon(tm) 780m") || name.contains("radeon(tm) 680m")
                || name.contains("radeon(tm) 760m") {
                amd_integrated = true;
            } else {
                amd_discrete = true;
            }
        }
        if name.contains("intel") && (name.contains("arc(tm) a") || name.contains("arc(tm) b")
            || name.contains("arc pro") || name.contains("iris xe max")) {
            intel_discrete = true;
        }
    }
    (intel_discrete, amd_integrated && !amd_discrete)
}

#[derive(Clone, Default)]
pub struct EncoderChoices {
    pub presets: Vec<String>,
    pub tunes: Vec<String>,
}

impl EncoderChoices {
    fn parse(text: &str, name: &str) -> Result<Vec<String>> {
        let heading = format!("Available --encoder-{name} values for ");
        let mut lines = text.lines();
        ensure!(lines.any(|line| line.starts_with(&heading)), "無法讀取編碼選項");
        Ok(lines
            .map_while(|line| line.strip_prefix("    "))
            .map(str::trim)
            .filter(|value| !value.is_empty() && *value != "Option not supported by encoder")
            .map(str::to_owned)
            .collect())
    }

    pub fn load(cli: &Path, encoder: &str) -> Result<Self> {
        let presets = query(cli, &["--encoder-preset-list", encoder])?;
        let tunes = query(cli, &["--encoder-tune-list", encoder])?;
        Ok(Self {
            presets: Self::parse(&presets, "preset")?,
            tunes: Self::parse(&tunes, "tune")?,
        })
    }
}

#[cfg(test)]
mod tuning_tests {
    use super::*;

    #[test]
    fn encoder_lists_ignore_diagnostics_and_unsupported_options() {
        let text = "diagnostic\nAvailable --encoder-preset values for 'qsv_h265' encoder:\n    speed\n    balanced\n    quality\nHandBrake has exited.\n";
        assert_eq!(EncoderChoices::parse(text, "preset").unwrap(), ["speed", "balanced", "quality"]);
        let unsupported = "Available --encoder-tune values for 'qsv_h265' encoder:\n    Option not supported by encoder\n";
        assert!(EncoderChoices::parse(unsupported, "tune").unwrap().is_empty());
        assert!(EncoderChoices::parse("unknown option", "tune").is_err());
    }

    #[test]
    fn automatic_presets_match_encoder_and_allow_explicit_selection() {
        let mut job = Job {
            cli: PathBuf::new(),
            preset: Preset::automatic(),
            options: Options::default(),
        };
        let preset_arg = |job: &Job| {
            let command = job.command(Path::new("in.mp4"), Path::new("out.mp4"));
            let mut args = command.get_args();
            args.find(|arg| *arg == "--encoder-preset")?;
            args.next().map(|arg| arg.to_string_lossy().into_owned())
        };
        for (encoder, expected) in [
            ("qsv_h265_10bit", "quality"), ("qsv_av1", "quality"),
            ("vce_h264", "quality"), ("nvenc_h265", "slow"),
            ("x264", "slow"), ("x265_10bit", "slow"),
            ("VP9_10bit", "slow"), ("VP8", "slow"), ("svt_av1_10bit", "4"),
        ] {
            job.preset.encoder = encoder.into();
            assert_eq!(job.default_encoder_preset(), Some(expected));
            assert_eq!(preset_arg(&job).as_deref(), Some(expected));
        }
        job.options.encoder = Some("qsv_h265".into());
        assert_eq!(preset_arg(&job).as_deref(), Some("quality"));
        job.options.tuning = Tuning {
            encoder: "qsv_h265".into(),
            preset: Some("balanced".into()),
            tune: None,
        };
        assert_eq!(preset_arg(&job).as_deref(), Some("balanced"));
        job.options.encoder = Some("mf_h265".into());
        assert_eq!(preset_arg(&job), None);
        job = Job { preset: Preset::original(), options: Options::default(), ..job };
        assert_eq!(preset_arg(&job), None);
    }

    #[test]
    fn cli_applies_only_matching_overrides_and_preserves_named_defaults() {
        let mut job = Job {
            cli: PathBuf::from("HandBrakeCLI.exe"),
            preset: Preset::automatic(),
            options: Options::default(),
        };
        job.preset.encoder = "qsv_h265_10bit".into();
        job.options.tuning = Tuning {
            encoder: job.preset.encoder.clone(),
            preset: Some("quality".into()),
            tune: None,
        };
        let args = |job: &Job| {
            job.command(Path::new("in.mp4"), Path::new("out.mp4"))
                .get_args()
                .map(|arg| arg.to_string_lossy().into_owned())
                .collect::<Vec<_>>()
        };
        assert!(args(&job).windows(2).any(|pair| pair == ["--encoder-preset", "quality"]));
        let single = Options {
            encoder: Some("x265_10bit".into()),
            ..Default::default()
        };
        job.options = job.options.overlay(&single);
        assert!(args(&job).windows(2).any(|pair| pair == ["--encoder-preset", "slow"]));
        assert!(!args(&job).iter().any(|arg| arg == "quality"));
        job.preset.automatic = false;
        job.preset.name = "Test preset".into();
        job.preset.encoder = "x265_10bit".into();
        job.options = Options::default();
        assert!(!args(&job).iter().any(|arg| arg.starts_with("--encoder-preset") || arg.starts_with("--encoder-tune")));
        job.options.tuning = Tuning {
            encoder: job.preset.encoder.clone(),
            preset: Some("slow".into()),
            tune: Some("grain".into()),
        };
        let mut single = Options::default();
        single.tuning.encoder = job.preset.encoder.clone();
        single.tuning.tune = Some("none".into());
        job.options = job.options.overlay(&single);
        let command = args(&job);
        assert!(command.windows(2).any(|pair| pair == ["--encoder-preset", "slow"]));
        assert!(command.windows(2).any(|pair| pair == ["--encoder-tune", "none"]));
    }
}

pub struct Catalog {
    pub discrete_intel: bool,
    pub integrated_amd: bool,
    pub version: String,
    pub names: Vec<String>,
    pub encoders: Vec<String>,
    pub formats: Vec<String>,
}

impl Catalog {
    pub fn load(cli: &Path) -> Result<Self> {
        let help = query(cli, &["--help"])?;
        let version = help
            .lines()
            .filter_map(|line| line.strip_prefix("HandBrake "))
            .filter_map(|line| line.split_whitespace().next())
            .find(|value| {
                value.contains('.') && value.split('.').all(|part| part.parse::<u32>().is_ok())
            })
            .map(|value| format!("HandBrake {value}"))
            .unwrap_or_else(|| "HandBrakeCLI".into());
        let choices = |key: &str| -> Vec<String> {
            help.lines()
                .skip_while(|line| !line.contains(key))
                .skip(1)
                .map(str::trim)
                .take_while(|line| !line.is_empty() && !line.contains(char::is_whitespace))
                .map(str::to_owned)
                .collect()
        };
        let formats = choices("--format <string>");
        let encoders = choices("--encoder <string>");
        let names = query(cli, &["--preset-list"])?
            .lines()
            .filter_map(|line| line.strip_prefix("    "))
            .filter(|name| !name.starts_with(' ') && !name.is_empty())
            .map(str::to_owned)
            .collect::<Vec<_>>();
        ensure!(
            !names.is_empty() && !formats.is_empty() && !encoders.is_empty(),
            "無法讀取 HandBrakeCLI 預設或編碼器"
        );
        #[cfg(windows)]
        let (discrete_intel, integrated_amd) = graphics_devices();
        #[cfg(not(windows))]
        let (discrete_intel, integrated_amd) = (false, false);
        Ok(Self {
            version,
            names,
            discrete_intel,
            integrated_amd,
            encoders,
            formats,
        })
    }
}

impl Preset {
    fn system_detected(&self) -> bool {
        // The individual editor uses numeric quality for an already detected video.
        self.automatic || self.automatic_resolution.is_some()
    }

    pub fn automatic() -> Self {
        Self { automatic: true, quality: 18., ..Self::original() }
    }

    pub fn original() -> Self {
        Self {
            priority: QualityPriority::Balanced,
            automatic: false,
            automatic_resolution: None,
            name: String::new(),
            format: "av_mp4".into(),
            encoder: "x264".into(),
            height: 0,
            fps: "auto".into(),
            quality: 0.,
            encoder_preset: None,
            encoder_tune: None,
        }
    }

    pub fn load(cli: &Path, name: &str) -> Result<Self> {
        let output = query(cli, &["-Z", name, "--preset-export", "SamsungVideo"])?;
        let json = output.split_once('{').context("無法讀取預設設定")?.1;
        let json = format!("{{{json}");
        let value: Value = serde_json::Deserializer::from_str(&json)
            .into_iter()
            .next()
            .context("無法讀取預設設定")??;
        let p = &value["PresetList"][0];
        let field = |key: &str| {
            p[key]
                .as_str()
                .map(str::to_owned)
                .with_context(|| key.to_string())
        };
        Ok(Self {
            priority: QualityPriority::Balanced,
            automatic: false,
            automatic_resolution: None,
            name: name.into(),
            format: field("FileFormat")?,
            encoder: field("VideoEncoder")?,
            height: p["PictureHeight"].as_u64().unwrap_or(0) as u32,
            fps: field("VideoFramerate")?,
            quality: p["VideoQualitySlider"].as_f64().unwrap_or(0.) as f32,
            encoder_preset: p["VideoPreset"].as_str().filter(|v| !v.is_empty()).map(str::to_owned),
            encoder_tune: p["VideoTune"].as_str().filter(|v| !v.is_empty()).map(str::to_owned),
        })
    }
}

// HandBrake 1.12.0: libhb/common.c and libhb/qsv_common.c.
// The QSV ICQ lower bound is 1. Use that bound on all QSV devices except VP9.
pub struct Quality {
    pub range: std::ops::RangeInclusive<f32>,
    pub step: f32,
    pub default: f32,
    pub higher_is_better: bool,
    pub label: &'static str,
}

pub fn supports_format(encoder: &str, format: &str) -> bool {
    let name = encoder.to_ascii_lowercase();
    match format {
        "av_webm" => ["vp8", "vp9", "av1"].iter().any(|codec| name.contains(codec)),
        "av_mp4" => !["vp8", "theora", "dnxhr", "prores"].iter().any(|codec| name.contains(codec)),
        "av_mov" => !["vp8", "vp9", "av1", "theora", "ffv1"].iter().any(|codec| name.contains(codec)),
        _ => true,
    }
}

pub fn quality_scale(encoder: &str) -> Option<Quality> {
    let encoder = encoder.to_ascii_lowercase();
    let (low, high, step, default, label) = match encoder.as_str() {
        "x264" | "x265" => (0., 51., 0.1, 18., "RF"),
        "x264_10bit" | "x265_10bit" => (-12., 51., 0.1, 18., "RF"),
        "x265_12bit" => (-24., 51., 0.1, 18., "RF"),
        "x265_16bit" => (-48., 51., 0.1, 18., "RF"),
        "svt_av1" | "svt_av1_10bit" => (0., 70., 0.25, 30., "RF"),
        "vp8" => (0., 63., 1., 14., "CQ"),
        "vp9" | "vp9_10bit" => (0., 63., 1., 26., "CQ"),
        "qsv_vp9" | "qsv_vp9_10bit" => (0., 255., 1., 124., "QP"),
        "mpeg2" | "mpeg4" => (1., 31., 1., 3., "QP"),
        "theora" => (0., 63., 1., 50., "Quality"),
        "ffv1" | "dnxhr" | "dnxhr_10bit" | "ff_prores" | "vt_prores" => return None,
        name if name.starts_with("qsv_") => (1., 51., 1., 25., "ICQ/QP"),
        name if name.starts_with("nvenc_") => (
            1.,
            if name.contains("av1") { 63. } else { 51. },
            0.1,
            27.,
            "CQ",
        ),
        name if name.starts_with("vce_av1") => (0., 255., 1., 25., "CQ"),
        name if name.starts_with("vce_") => (0., 51., 0.1, 25., "CQ"),
        name if name.starts_with("vaapi_vp") => (0., 63., 1., 25., "QP"),
        name if name.starts_with("vaapi_") => (
            1.,
            if name.contains("av1") { 63. } else { 51. },
            0.1,
            25.,
            "QP",
        ),
        name if name.starts_with("vt_") => (0., 100., 1., 60., "CQ"),
        name if name.starts_with("mf_") => (0., 100., 1., 22., "Quality"),
        _ => return None,
    };
    Some(Quality {
        range: low..=high,
        step,
        default,
        higher_is_better: encoder == "theora"
            || encoder.starts_with("vt_")
            || encoder.starts_with("mf_"),
        label,
    })
}

#[cfg(windows)]
struct SuspendedThreads(Vec<std::os::windows::io::OwnedHandle>);

#[cfg(windows)]
impl SuspendedThreads {
    fn pause(pid: u32) -> Result<Self> {
        use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
        use windows_sys::Win32::{
            Foundation::{GetLastError, ERROR_NO_MORE_FILES, INVALID_HANDLE_VALUE},
            System::{
                Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, Thread32First, Thread32Next, THREADENTRY32, TH32CS_SNAPTHREAD},
                Threading::{GetProcessIdOfThread, OpenThread, SuspendThread, THREAD_QUERY_LIMITED_INFORMATION, THREAD_SUSPEND_RESUME},
            },
        };
        let mut suspended = Self(Vec::new());
        // Hold the original handles through resume, even if a thread ID gets reused.
        unsafe {
            let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
            ensure!(snapshot != INVALID_HANDLE_VALUE, "無法讀取執行緒");
            let snapshot = OwnedHandle::from_raw_handle(snapshot);
            let mut entry = THREADENTRY32::default();
            entry.dwSize = size_of::<THREADENTRY32>() as u32;
            let mut found = Thread32First(snapshot.as_raw_handle(), &mut entry);
            while found != 0 {
                if entry.th32OwnerProcessID == pid {
                    let thread = OpenThread(THREAD_SUSPEND_RESUME | THREAD_QUERY_LIMITED_INFORMATION, 0, entry.th32ThreadID);
                    ensure!(!thread.is_null(), "無法開啟執行緒");
                    let handle = OwnedHandle::from_raw_handle(thread);
                    ensure!(GetProcessIdOfThread(thread) == pid, "執行緒已變更");
                    ensure!(SuspendThread(thread) != u32::MAX, "無法暫停執行緒");
                    suspended.0.push(handle);
                }
                entry.dwSize = size_of::<THREADENTRY32>() as u32;
                found = Thread32Next(snapshot.as_raw_handle(), &mut entry);
            }
            ensure!(GetLastError() == ERROR_NO_MORE_FILES && !suspended.0.is_empty(), "無法暫停轉檔");
        }
        Ok(suspended)
    }
}

#[cfg(windows)]
impl Drop for SuspendedThreads {
    fn drop(&mut self) {
        use std::os::windows::io::AsRawHandle;
        for thread in self.0.iter().rev() {
            // Balance each successful suspend, including partial failures.
            unsafe { windows_sys::Win32::System::Threading::ResumeThread(thread.as_raw_handle()); }
        }
    }
}

fn automatic_quality(encoder: &str, short_side: u32, priority: QualityPriority) -> f32 {
    let Some(scale) = quality_scale(encoder) else { return 0. };
    let tier = match short_side {
        1..=576 => 0,
        577..=720 => 1,
        0 | 721..=1080 => 2,
        1081..=1440 => 3,
        _ => 4,
    };
    let value = if encoder.starts_with('x') {
        [20., 21., 22., 23., 25.][tier]
    } else if encoder.starts_with("svt_") {
        [27., 30., 30., 31., 32.][tier]
    } else if encoder.starts_with("qsv_h265") {
        [23., 24., 25., 26., 28.][tier]
    } else if encoder.starts_with("qsv_av1") {
        [23., 24., 25., 25., 24.][tier]
    } else if encoder.starts_with("qsv_vp9") {
        [116., 120., 124., 128., 132.][tier]
    } else {
        let adjustment = [-2., -1., 0., 1., 2.][tier];
        scale.default + if scale.higher_is_better { -adjustment } else { adjustment }
    };
    let offset = priority as i32 - QualityPriority::Balanced as i32;
    let distance = if encoder.starts_with("qsv_vp9") { 4. } else { 2. };
    let direction = if scale.higher_is_better { 1. } else { -1. };
    let improvement = 4. + offset as f32 * distance;
    (value + improvement * direction).clamp(*scale.range.start(), *scale.range.end())
}

impl Job {
    pub fn quality(&self) -> Option<f32> {
        let scale = quality_scale(self.encoder())?;
        Some(self.options.quality.unwrap_or_else(|| {
            if self.preset.system_detected() {
                let resolution = self.preset.automatic_resolution.unwrap_or(0);
                automatic_quality(self.encoder(), resolution, self.preset.priority)
            } else if self.encoder() == self.preset.encoder {
                self.preset.quality
            } else {
                scale.default
            }
        }))
    }

    pub fn format(&self) -> &str {
        self.options
            .format
            .as_deref()
            .unwrap_or(&self.preset.format)
    }

    pub fn extension(&self) -> &str {
        self.format().trim_start_matches("av_")
    }

    pub fn encoder(&self) -> &str {
        self.options
            .encoder
            .as_deref()
            .unwrap_or(&self.preset.encoder)
    }

    pub fn tuning(&self) -> Option<&Tuning> {
        (self.options.tuning.encoder == self.encoder()).then_some(&self.options.tuning)
    }

    pub fn default_encoder_preset(&self) -> Option<&str> {
        let encoder = self.encoder();
        if self.preset.system_detected() {
            return match encoder.split('_').next()? {
                "qsv" | "vce" => Some("quality"),
                "x264" | "x265" | "nvenc" | "VP8" | "VP9" => Some("slow"),
                "svt" => Some("4"),
                _ => None,
            };
        }
        if !self.preset.name.is_empty() && encoder == self.preset.encoder {
            return self.preset.encoder_preset.as_deref();
        }
        if encoder.starts_with("qsv_") {
            Some("balanced")
        } else if encoder.starts_with('x') || encoder.starts_with("VP") {
            Some("medium")
        } else if encoder.starts_with("svt_") {
            Some("6")
        } else {
            None
        }
    }

    pub fn default_encoder_tune(&self) -> Option<&str> {
        if self.encoder() == self.preset.encoder {
            self.preset.encoder_tune.as_deref()
        } else {
            None
        }
    }

    pub fn validate(&self, catalog: &Catalog) -> Result<()> {
        ensure!(
            catalog.formats.iter().any(|f| f == self.format()),
            "不支援的輸出格式"
        );
        ensure!(
            catalog.encoders.iter().any(|e| e == self.encoder()),
            "此電腦無法使用編碼器 {}",
            self.encoder()
        );
        let encoder = self.encoder().to_ascii_lowercase();
        ensure!(supports_format(&encoder, self.format()), "輸出格式與影片編碼器不相容");
        if let (Some(q), Some(scale)) = (self.quality(), quality_scale(&encoder)) {
            ensure!(
                scale.range.contains(&q),
                "畫質超出編碼器範圍 {}",
                self.encoder()
            );
        }
        Ok(())
    }

    fn command(&self, input: &Path, output: &Path) -> Command {
        let mut cmd = command(&self.cli);
        cmd.arg("-i")
            .arg(input)
            .arg("-o")
            .arg(output)
            .args(["-f", self.format(), "--json"]);
        if self.preset.name.is_empty() {
            // Use source timing and dimensions without an implicit 1080p/30 fps cap.
            cmd.args([
                "--crop-mode",
                "none",
                "--auto-anamorphic",
                "--no-comb-detect",
                "--no-decomb",
                "--no-deinterlace",
                "--vfr",
                "--encoder-profile",
                "auto",
                "--encoder-level",
                "auto",
            ]);
        } else {
            cmd.args(["-Z", &self.preset.name]);
        }
        if self.preset.name.is_empty() || self.options.encoder.is_some() {
            let encoder = self.encoder();
            cmd.args(["-e", encoder]);
            if encoder != &self.preset.encoder {
                cmd.args(["--encoder-profile", "auto", "--encoder-level", "auto"]);
            }
        }
        let tuning = self.tuning();
        let preset = tuning.and_then(|t| t.preset.as_deref()).or_else(|| {
            if self.preset.system_detected() || self.encoder() != self.preset.encoder {
                self.default_encoder_preset()
            } else {
                None
            }
        });
        if let Some(preset) = preset {
            cmd.args(["--encoder-preset", preset]);
        }
        if let Some(tune) = tuning.and_then(|t| t.tune.as_deref()) {
            cmd.args(["--encoder-tune", tune]);
        }
        if let Some(height) = self
            .options
            .height
            .or_else(|| self.preset.name.is_empty().then_some(0))
        {
            let width = (height * 16 / 9) & !1;
            cmd.args(["-X", &width.to_string(), "-Y", &height.to_string()]);
        }
        if let Some(fps) = &self.options.fps {
            cmd.args(["-r", fps, "--pfr"]);
        }
        if self.preset.name.is_empty()
            || self.encoder() != self.preset.encoder
            || self.options.quality.is_some()
        {
            if let Some(quality) = self.quality() {
                cmd.args(["-q", &quality.to_string()]);
            }
        }
        if self.format() == "av_webm" && self.preset.format != "av_webm" {
            cmd.args(["-E", "opus", "--audio-fallback", "opus"]);
        }
        cmd
    }

    pub fn verify(&self, path: &Path, cancel: &AtomicBool) -> Result<()> {
        let mut scan = tempfile::tempfile_in(path.parent().context("找不到成品資料夾")?)?;
        let mut cmd = command(&self.cli);
        let mut child = cmd
            .arg("-i")
            .arg(path)
            .args(["--scan", "--json", "--previews", "1"])
            .stdout(scan.try_clone()?)
            .stderr(Stdio::null())
            .spawn()?;
        while child.try_wait()?.is_none() {
            if cancel.load(Ordering::Relaxed) {
                let _ = child.kill();
                child.wait()?;
                bail!("已取消");
            }
            std::thread::sleep(Duration::from_millis(80));
        }
        let result = child.wait()?;
        scan.rewind()?;
        let mut data = String::new();
        scan.read_to_string(&mut data)?;
        let title = data
            .split_once("JSON Title Set:")
            .context("無法驗證壓縮片")?
            .1;
        let scan: Value = serde_json::Deserializer::from_str(title)
            .into_iter()
            .next()
            .context("無法驗證壓縮片")??;
        let video = &scan["TitleList"][0];
        ensure!(
            result.success()
                && video["VideoCodec"].is_string()
                && video["Duration"]["Ticks"].as_u64().is_some_and(|n| n > 0),
            "無法驗證壓縮片"
        );
        Ok(())
    }

    pub fn encode(
        &self,
        input: &Path,
        output: &Path,
        cancel: &AtomicBool,
        pause: &AtomicBool,
        progress: impl Fn(Progress) + Send + Clone + 'static,
    ) -> Result<()> {
        ensure!(!cancel.load(Ordering::Relaxed), "已取消");
        let mut log = tempfile::tempfile_in(output.parent().context("找不到成品資料夾")?)?;
        let mut child = self
            .command(input, output)
            .stdout(Stdio::piped())
            .stderr(log.try_clone()?)
            .spawn()
            .context("HandBrakeCLI")?;
        let stdout = child.stdout.take().unwrap();
        let report = progress.clone();
        let reader = std::thread::spawn(move || {
            let mut message = String::new();
            let mut completed = false;
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if let Some(start) = line.strip_prefix("Progress: ") {
                    message = start.to_owned();
                } else if !message.is_empty() {
                    message.push_str(&line);
                }
                if line == "}" && !message.is_empty() {
                    if let Ok(value) = serde_json::from_str::<Value>(&message) {
                        if value["State"] == "WORKDONE" {
                            completed = value["WorkDone"]["Error"] == 0;
                        }
                        if let Some(fraction) = value["Working"]["Progress"].as_f64() {
                            progress(Progress::Encoding(fraction));
                        }
                    }
                    message.clear();
                }
            }
            completed
        });
        #[cfg(windows)]
        let mut suspended = None;
        let status = loop {
            if cancel.load(Ordering::Relaxed) {
                let _ = child.kill();
                child.wait()?;
                bail!("已取消");
            }
            if let Some(status) = child.try_wait()? {
                break status;
            }
            #[cfg(windows)]
            if pause.load(Ordering::Relaxed) {
                if suspended.is_none() {
                    match SuspendedThreads::pause(child.id()) {
                        Ok(threads) => suspended = Some(threads),
                        Err(_) => {
                            pause.store(false, Ordering::Relaxed);
                            report(Progress::PauseUnavailable);
                        }
                    }
                }
            } else {
                suspended = None;
            }
            std::thread::sleep(Duration::from_millis(80));
        };
        let completed = reader.join().unwrap_or(false);
        if !completed || !status.success() || !output.is_file() || output.metadata()?.len() == 0 {
            log.rewind()?;
            let mut raw = Vec::new();
            log.read_to_end(&mut raw)?;
            let details = String::from_utf8_lossy(&raw);
            let tail = details.lines().rev().take(8).collect::<Vec<_>>();
            bail!(
                "HandBrakeCLI: {}",
                tail.into_iter().rev().collect::<Vec<_>>().join("\n")
            );
        }
        Ok(())
    }
}
