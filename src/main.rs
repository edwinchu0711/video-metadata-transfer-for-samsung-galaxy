#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod batch;
mod controls;
mod handbrake;
mod matroska;
mod mp4;
mod pipeline;
mod preferences;

use batch::{Event, Status, Video};
use controls::Conversion;
use handbrake::{quality_scale, Job, Options, Preset, QualityPriority};
use preferences::{Language, Naming, Preferences, ThemePreference};
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};
use std::{
    cell::RefCell,
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    time::{Duration, Instant},
};

slint::include_modules!();

#[derive(Default)]
struct Timeline {
    total: f64,
    processed: f64,
    active: f64,
    estimated: bool,
    elapsed: Duration,
    started: Option<Instant>,
}

#[derive(Default)]
struct CompressionStats {
    count: usize,
    original_bytes: u64,
    output_bytes: u64,
    reduction_sum: f64,
}

impl CompressionStats {
    fn record(&mut self, original: Option<u64>, output: u64) {
        let Some(original) = original.filter(|&bytes| bytes > 0) else { return };
        if output == 0 {
            return;
        }
        self.count += 1;
        self.original_bytes += original;
        self.output_bytes += output;
        self.reduction_sum += 100. * (1. - output as f64 / original as f64);
    }

    fn average(&self, lang: Language) -> String {
        if self.count == 0 {
            return lang.text("平均壓縮量 —", "Avg. reduction —").into();
        }
        let percent = self.reduction_sum / self.count as f64;
        let label = if percent < 0. {
            lang.text("平均增加", "Avg. increase")
        } else {
            lang.text("平均壓縮量", "Avg. reduction")
        };
        format!("{label} {:.1}%", percent.abs())
    }

    fn summary(&self, lang: Language, completed: usize) -> String {
        if self.count == 0 {
            return lang.text("無法取得檔案大小", "File sizes unavailable").into();
        }
        let original = format_size(Some(self.original_bytes));
        let output = format_size(Some(self.output_bytes));
        let difference = self.original_bytes.abs_diff(self.output_bytes);
        let change = if difference == 0 {
            lang.text("總大小相同", "No size change").to_owned()
        } else {
            let label = if self.original_bytes > self.output_bytes {
                lang.text("共節省", "Saved")
            } else {
                lang.text("共增加", "Added")
            };
            let percent = 100. * difference as f64 / self.original_bytes as f64;
            format!("{label} {} ({percent:.1}%)", format_size(Some(difference)))
        };
        let mut summary = format!(
            "{} {original}  ·  {} {output}  ·  {change}",
            lang.text("原片總計", "Originals"),
            lang.text("成品總計", "Outputs"),
        );
        if self.count < completed {
            summary.push_str(&format!(
                "  ·  {} {}/{completed}",
                lang.text("可統計影片", "Files with sizes"),
                self.count,
            ));
        }
        summary
    }
}

#[derive(Default)]
struct Folders {
    copy: [PathBuf; 3],
    compress: [PathBuf; 3],
}

impl Folders {
    fn load(path: &Path) -> Self {
        let Ok(contents) = std::fs::read_to_string(path) else { return Self::default() };
        let mut lines = contents.split('\n').map(|line| PathBuf::from(line.trim_end_matches('\r')));
        let copy = std::array::from_fn(|_| lines.next().unwrap_or_default());
        let compress = [lines.next().unwrap_or_default(), PathBuf::new(), lines.next().unwrap_or_default()];
        Self { copy, compress }
    }

    fn save(&self, path: &Path) -> std::io::Result<()> {
        std::fs::create_dir_all(path.parent().unwrap())?;
        let data = self.copy.iter().chain([&self.compress[0], &self.compress[2]])
            .map(|p| p.to_string_lossy()).collect::<Vec<_>>().join("\n");
        std::fs::write(path, data)
    }
}

fn settings_path() -> Option<PathBuf> {
    Some(
        PathBuf::from(std::env::var_os("LOCALAPPDATA")?)
            .join("SamsungVideo")
            .join("folders.txt"),
    )
}

fn remove_if_present(path: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

fn format_size(value: Option<u64>) -> String {
    value
        .map(|v| {
            let mb = v as f64 / 1_000_000.;
            if mb > 1024. {
                format!("{:.2} GB", mb / 1024.)
            } else if mb < 1. {
                format!("{:.2} KB", mb * 1000.)
            } else {
                format!("{mb:.2} MB")
            }
        })
        .unwrap_or_else(|| "—".into())
}

fn video_details(video: &Video, lang: Language) -> String {
    let mut lines = Vec::new();
    if let Some(info) = &video.info {
        let depth = info.depth.map(|bits| format!(" · {bits}-bit")).unwrap_or_default();
        lines.push(format!("{}  {}{depth}", lang.text("編碼", "Codec"), info.codec));
        lines.push(format!("{}  {} × {} px", lang.text("解析度", "Resolution"), info.width, info.height));
        if let Some(fps) = info.fps {
            lines.push(format!("{}  {fps:.2} FPS", lang.text("平均幀率", "Average frame rate")));
        }
    } else {
        lines.push(lang.text("無法讀取影片編碼資訊", "Video details unavailable").into());
    }
    if let Some(info) = &video.info {
        let data = &info.capture;
        for (label, value) in [
            (lang.text("機型", "Model"), &data.model),
            ("Android", &data.android),
            (lang.text("建立時間", "Created"), &data.recorded),
            (lang.text("時區", "Time zone"), &data.timezone),
            (lang.text("鏡頭資料", "Lens data"), &data.cami),
        ] {
            if let Some(value) = value {
                lines.push(format!("{label}  {value}"));
            }
        }
        if let Some(fps) = data.capture_fps {
            lines.push(format!("{}  {fps} FPS", lang.text("拍攝幀率", "Capture rate")));
        }
    }
    lines.join("\n")
}

fn format_duration(seconds: Option<f64>) -> String {
    let Some(secs) = seconds.filter(|s| s.is_finite() && *s >= 0.0) else {
        return "—".into();
    };
    let total = secs.round() as u64;
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}

fn ui_strings(lang: Language, overwriting: bool) -> UiStrings {
    let t = |zh: &str, en: &str| SharedString::from(lang.text(zh, en));
    UiStrings {
        settings_btn: t("設定", "Settings"),
        help_btn: t("說明與關於", "Help & About"),
        mode_compress: t("壓縮並複製資訊", "Compress and copy"),
        mode_copy: t("複製資訊", "Copy metadata"),
        folder_original: t("原片", "Originals"),
        folder_compressed: t("壓縮片", "Compressed"),
        folder_output: t("成品", "Output"),
        folder_placeholder: t("選擇資料夾", "Choose folder"),
        browse_btn: t("瀏覽…", "Browse…"),
        open_btn: t("開啟", "Open"),
        video_settings_btn: t("影片設定", "Video settings"),
        filter_all: t("全部", "All"),
        filter_pending: t("待處理", "Pending"),
        filter_completed: t("已完成", "Completed"),
        filter_attention: t("需注意", "Needs attention"),
        col_original_name: t("原片檔名", "Original"),
        col_output_name: if overwriting {
            t("覆蓋目標", "Overwrite target")
        } else {
            t("成品檔名", "Output")
        },
        col_duration: t("時長", "Duration"),
        col_original_size: t("原片大小", "Original"),
        col_converted_size: t("轉換後大小", "Converted"),
        col_single_settings: t("單支設定", "Settings"),
        col_status: t("狀態", "Status"),
        rescan_btn: t("重新掃描", "Rescan"),
        open_output_btn: if overwriting {
            t("開啟壓縮片資料夾", "Open compressed folder")
        } else {
            t("開啟成品資料夾", "Open output")
        },
        start_btn: t("開始處理", "Start processing"),
        cancel_btn: t("取消", "Cancel"),

        settings_title: t("設定", "Settings"),
        label_language: t("語言", "Language"),
        label_appearance: t("外觀", "Appearance"),
        label_transcoder: t("轉檔工具", "Transcoder"),
        reload_btn: t("重新載入", "Reload"),
        save_settings_chk: t("儲存設定", "Save settings"),
        save_settings_desc: t(
            "停用後，程式只在本次使用期間保留設定。下次啟動會使用原廠設定，並維持停用。",
            "When disabled, changes last for this session. The next launch uses factory defaults and keeps saving disabled.",
        ),
        remove_settings_btn: t("移除設定檔案", "Remove settings files"),
        remove_settings_hint: t(
            "移除後，下次啟動會恢復原廠設定。",
            "Removing settings restores factory defaults on the next launch.",
        ),
        remove_confirm_msg: t(
            "確定移除已儲存的語言、外觀、檔名後綴和 HandBrakeCLI 路徑？下次啟動會恢復原廠設定。",
            "Remove saved language, appearance, suffix and HandBrakeCLI path? Factory defaults will be restored on the next launch.",
        ),
        confirm_remove_btn: t("確認移除", "Remove"),
        removed_notice: t(
            "已移除設定檔。這次使用期間暫停儲存，下次啟動會恢復原廠設定。",
            "Settings removed. Saving is paused for this session. Factory defaults will be restored on the next launch.",
        ),
        done_btn: t("完成", "Done"),
        close_btn: t("關閉", "Close"),

        video_settings_title: t("影片設定", "Video settings"),
        label_preset: t("轉檔預設", "Preset"),
        loading_presets: t("正在讀取預設…", "Loading presets…"),
        select_cli_hint: t(
            "請到右上角「設定」指定 HandBrakeCLI.exe。",
            "Select HandBrakeCLI.exe in Settings.",
        ),
        label_format: t("格式", "Format"),
        label_encoder: t("編碼器", "Encoder"),
        label_height: t("解析度上限", "Max size"),
        label_fps: t("幀率上限", "Max FPS"),
        label_quality: t("畫質", "Quality"),
        reset_btn: t("還原", "Reset"),
        label_save_mode: t("儲存方式", "Save as"),
        save_new_file: t("另存成品", "Save a new file"),
        overwrite_compressed: t("直接覆蓋壓縮片", "Overwrite compressed files"),
        overwrite_mode_warning: t(
            "將拍攝資訊寫回壓縮片，保留原檔名。驗證成功後才會替換檔案，無法復原。",
            "Capture metadata replaces the compressed file after verification. The name is kept. This cannot be undone.",
        ),
        label_suffix: t("檔名後綴", "Suffix"),
        suffix_none: t("不加後綴", "None"),
        suffix_custom: t("自訂", "Custom"),
        suffix_placeholder: t("例如 _壓縮版", "e.g. _converted"),
        suffix_invalid_msg: t(
            "請輸入有效的後綴，最多 64 個字元，不能含有 < > : \" / \\ | ? *",
            "Enter a suffix of up to 64 characters. Avoid < > : \" / \\ | ? *",
        ),

        individual_title: t("單支設定", "Individual video"),
        individual_hint: t(
            "未調整的欄位會沿用整批設定。",
            "Unchanged fields follow the batch settings.",
        ),
        reset_all_btn: t("全部沿用整批設定", "Reset all"),

        overwrite_dialog_title: t("覆蓋壓縮片", "Overwrite compressed files"),
        overwrite_dialog_subtitle: t("請確認是否要直接取代原始壓縮檔案", "Confirm direct file replacement"),
        overwrite_dialog_folder_label: t("目標壓縮片資料夾", "Target compressed folder"),
        overwrite_dialog_warning: t(
            "程式會先驗證寫入結果，再替換原有壓縮片。此操作無法復原，不會另外保留成品或備份。",
            "Each file is verified before replacement. This cannot be undone. No separate output or backup will be kept.",
        ),
        overwrite_dialog_confirm: t("確認覆蓋", "Overwrite"),

        help_title: t("使用說明與關於", "Help & About"),
        help_intro: t(
            "Samsung Galaxy 影片轉檔後，拍攝日期、手機型號和鏡頭資訊可能遺失。這個工具會從原片讀取可用的拍攝資訊，寫入成品，讓你在相簿中更容易辨識影片。",
            "Converting Samsung Galaxy videos can remove the recording date, phone model and lens information. This tool copies available capture details from the original so you can identify videos in your gallery.",
        ),
        help_sec1_title: t("壓縮並複製資訊", "Compress and copy"),
        help_sec1_body: t(
            "選擇原片和成品資料夾，在「影片設定」選擇預設、格式和畫質。HandBrakeCLI 會逐支轉檔，程式再自動補回資訊並驗證成品。若找不到工具，請在右上角「設定」指定 HandBrakeCLI.exe 或按「重新載入」。",
            "Choose the input and output folders, then set the preset, format and quality in Video settings. HandBrakeCLI encodes each video before the app copies metadata and verifies the result. Use Settings to locate or reload HandBrakeCLI.exe.",
        ),
        help_sec2_title: t("複製資訊", "Copy metadata"),
        help_sec2_body: t(
            "選擇原片和壓縮片資料夾。程式依檔名配對，例如 clip.mp4 可對應 clip.mp4 或 clip_compressed.mp4。預設另存成品，也可在「影片設定」選擇直接覆蓋壓縮片。覆蓋後無法復原，兩種方式都保留影音內容，無須重新編碼。",
            "Select the original and compressed folders. The app pairs clip.mp4 with clip.mp4 or clip_compressed.mp4. Save a new output or choose Overwrite compressed files in Video settings. Replacement cannot be undone. Both options preserve the audio and video without re-encoding.",
        ),
        help_sec3_title: t("批次處理與畫質", "Batch processing and quality"),
        help_sec3_body: t(
            "啟用儲存設定時會記住資料夾。系統偵測依每支影片的編碼和位元深度選擇編碼器，優先使用獨顯，其次為內顯和 CPU。勾選影片後按「開始處理」，另存時會跳過同名成品。總進度依影片時長計算。壓縮時可按單支影片旁的「設定」調整該支影片。轉換後大小旁的百分比表示成品占原片的比例。\n「原始設定」使用 x264 無損編碼，檔案可能變大。想節省空間可選擇內建預設，並查看畫質旁的「？」。",
            "Saved settings remember your folders. System detection selects an encoder for each video, preferring discrete graphics, integrated graphics, then CPU. Select videos and click Start processing. Saving a new file skips existing outputs. Total progress is weighted by duration. Use Edit to adjust a single video. The percentage next to the converted size is its share of the original size.\nOriginal settings use lossless x264 and may increase file size. To save space, choose a preset and use the quality help button.",
        ),
        help_sec4_title: t("成品中的資訊", "Metadata in the output"),
        help_sec4_body: t(
            "成品可能包含原片的時區、GPS 位置和縮圖。相簿能顯示的欄位依格式和裝置而異。分享前請確認位置資訊和縮圖。",
            "Outputs may contain the original time zone, GPS location and thumbnail. Gallery support depends on the device and format. Check location and thumbnail information before sharing.",
        ),
        about_ui_title: t("介面框架授權資訊", "UI Framework Attribution"),
    }
}

fn vec_model(items: Vec<String>) -> ModelRc<SharedString> {
    let shared: Vec<SharedString> = items.into_iter().map(SharedString::from).collect();
    ModelRc::new(VecModel::from(shared))
}

struct EditorChoices {
    tuning_encoder: String,
    tuning: handbrake::EncoderChoices,
    format_values: Vec<String>,
    format_encoders: Vec<Option<String>>,
    encoder_values: Vec<String>,
    device_defaults: Vec<String>,
    height_values: Vec<u32>,
    fps_values: Vec<String>,
}

fn automatic_encoder<'a>(catalog: &'a handbrake::Catalog, source: Option<&mp4::VideoInfo>, format: &str) -> Option<&'a str> {
    let codec = source.map(|info| info.codec.as_str()).unwrap_or("H.264");
    let high_depth = source.and_then(|info| info.depth).is_some_and(|depth| depth > 8);
    catalog.encoders.iter().map(String::as_str)
        .filter(|name| handbrake::supports_format(name, format))
        .filter(|name| matches!(controls::codec(name), "H.264" | "H.265" | "AV1" | "VP9" | "VP8"))
        .min_by_key(|name| {
            let high = name.ends_with("_10bit") || name.ends_with("_12bit") || name.ends_with("_16bit");
            let device = match encoder_device(name, catalog) {
                2 => 0, 1 => 1, 3 => 2, _ => 3,
            };
            let family = controls::codec(name);
            let preference = if family == codec { 0 }
                else if family == "H.265" { 1 }
                else if family == "H.264" { 2 }
                else { 3 };
            (high_depth && !high, device, preference, high != high_depth, !name.ends_with("_10bit"))
        })
}

fn device_labels(lang: Language) -> [&'static str; 4] {
    ["CPU", lang.text("內顯", "Integrated GPU"), lang.text("獨顯", "Discrete GPU"), lang.text("系統 GPU", "System GPU")]
}

fn priorities(lang: Language) -> [(QualityPriority, &'static str); 7] {
    [
        (QualityPriority::SmallestSize, lang.text("最小檔案", "Smallest file")),
        (QualityPriority::SmallerSize, lang.text("更小檔案", "Much smaller")),
        (QualityPriority::Size, lang.text("偏重檔案大小", "Smaller file")),
        (QualityPriority::Balanced, lang.text("平衡", "Balanced")),
        (QualityPriority::Quality, lang.text("偏重畫質", "Higher quality")),
        (QualityPriority::HigherQuality, lang.text("更高畫質", "Very high quality")),
        (QualityPriority::HighestQuality, lang.text("最高畫質", "Best quality")),
    ]
}

fn encoder_device(name: &str, catalog: &handbrake::Catalog) -> usize {
    if name.starts_with("qsv_") {
        return if catalog.discrete_intel { 2 } else { 1 };
    }
    if name.starts_with("vce_") {
        return if catalog.integrated_amd { 1 } else { 2 };
    }
    if name.starts_with("nvenc_") {
        return 2;
    }
    if name.starts_with("mf_") || name.starts_with("vaapi_") || name.starts_with("vt_") {
        return 3;
    }
    0
}

impl EditorChoices {
    fn select_tuning(&self, options: &mut Options, tune: bool, index: i32) {
        let values = if tune { &self.tuning.tunes } else { &self.tuning.presets };
        if self.tuning_encoder.is_empty() || index < 0 || index as usize > values.len() {
            return;
        }
        let value = if index == 0 { None } else { Some(values[index as usize - 1].clone()) };
        if options.tuning.encoder != self.tuning_encoder {
            options.tuning = handbrake::Tuning::default();
        }
        if tune {
            options.tuning.tune = value;
        } else {
            options.tuning.preset = value;
        }
        if options.tuning.preset.is_none() && options.tuning.tune.is_none() {
            options.tuning.encoder.clear();
        } else {
            options.tuning.encoder.clone_from(&self.tuning_encoder);
        }
    }

    fn select_format(&self, index: usize, base_format: &str, base_encoder: &str, options: &mut Options) {
        let Some(format) = self.format_values.get(index) else { return };
        options.format = (format != base_format).then(|| format.clone());
        if let Some(encoder) = &self.format_encoders[index] {
            if options.encoder.as_deref().unwrap_or(base_encoder) != encoder {
                options.encoder = (encoder != base_encoder).then(|| encoder.clone());
                options.quality = None;
                options.tuning = Default::default();
            }
        }
    }

    fn encoder(&self, index: i32, device: bool) -> Option<String> {
        if device {
            self.device_defaults.get(index as usize)
        } else {
            self.encoder_values.get(index as usize)
        }.cloned()
    }
}

fn build_editor(
    lang: Language,
    catalog: &handbrake::Catalog,
    base: &Job,
    options: &Options,
    keep_quality_text: Option<&str>,
) -> (EncodingEditorData, EditorChoices) {
    // Format
    let base_fmt = base.format().to_owned();
    let mut format_values = Vec::new();
    let mut format_labels = Vec::new();
    if !catalog.formats.iter().any(|f| f == &base_fmt) {
        format_values.push(base_fmt.clone());
        format_labels.push(controls::format_label(&base_fmt));
    }
    for f in &catalog.formats {
        if !catalog.encoders.iter().any(|name| handbrake::supports_format(name, f)) {
            continue;
        }
        format_values.push(f.clone());
        format_labels.push(controls::format_label(f));
    }
    let current_fmt = options.format.as_deref().unwrap_or(&base_fmt);
    let format_index = format_values
        .iter()
        .position(|v| v == current_fmt)
        .unwrap_or(0) as i32;

    // Encoder
    let base_enc = base.encoder().to_owned();
    let current_enc = options.encoder.as_deref().unwrap_or(&base_enc);
    let device = encoder_device(current_enc, catalog);
    let format_encoders = format_values.iter().map(|format| {
        catalog.encoders.iter()
            .filter(|name| handbrake::supports_format(name, format))
            .min_by_key(|name| (
                name.as_str() != current_enc,
                encoder_device(name, catalog) != device,
                name.as_str() != base_enc,
                !matches!(name.as_str(), "x264" | "VP9" | "qsv_vp9") && !name.ends_with("h264"),
            ))
            .cloned()
    }).collect();
    let mut device_names = Vec::new();
    let mut device_defaults = Vec::new();
    let automatic = base.preset.automatic && options.encoder.is_none();
    let detected = automatic_encoder(catalog, None, current_fmt);
    let auto_device = detected.map(|name| device_labels(lang)[encoder_device(name, catalog)])
        .unwrap_or_else(|| lang.text("自動", "Auto"));
    let mut device_index = -1;
    let mut encoder_values = Vec::new();
    for (group, label) in device_labels(lang).iter().enumerate() {
        let available: Vec<_> = catalog.encoders.iter()
            .filter(|name| handbrake::supports_format(name, current_fmt))
            .filter(|name| encoder_device(name, catalog) == group)
            .cloned().collect();
        if available.is_empty() {
            continue;
        }
        if group == device && available.iter().any(|name| name == current_enc) {
            device_index = device_names.len() as i32;
            encoder_values = available.clone();
        }
        let default = available.iter().find(|name| name.as_str() == base_enc)
            .or_else(|| available.iter().find(|name| matches!(name.as_str(), "x264" | "VP9" | "qsv_vp9") || name.ends_with("h264")))
            .unwrap_or(&available[0]);
        device_defaults.push(default.clone());
        device_names.push((*label).to_owned());
    }
    if base.preset.automatic {
        device_names.insert(0, format!("{} · {auto_device}", lang.text("自動", "Auto")));
        device_defaults.insert(0, String::new());
        if automatic {
            device_index = 0;
            encoder_values.clear();
        } else if device_index >= 0 {
            device_index += 1;
        }
    }
    let encoder_index = encoder_values
        .iter()
        .position(|v| v == current_enc)
        .map_or(-1, |index| index as i32);

    // Height
    let default_height = base.options.height.unwrap_or(base.preset.height);
    let mut height_values = Vec::new();
    let mut height_labels = Vec::new();
    if !controls::HEIGHTS.contains(&default_height) {
        height_values.push(default_height);
        height_labels.push(controls::resolution(lang, default_height));
    }
    for h in controls::HEIGHTS {
        height_values.push(h);
        height_labels.push(controls::resolution(lang, h));
    }
    let current_height = options.height.unwrap_or(default_height);
    let height_index = height_values
        .iter()
        .position(|v| *v == current_height)
        .unwrap_or(0) as i32;

    // FPS
    let default_fps = base
        .options
        .fps
        .as_deref()
        .unwrap_or(&base.preset.fps)
        .to_owned();
    let mut fps_values = Vec::new();
    let mut fps_labels = Vec::new();
    if !controls::FPS_RATES.iter().any(|r| *r == default_fps) {
        fps_values.push(default_fps.clone());
        fps_labels.push(controls::rate(lang, &default_fps).to_owned());
    }
    for r in controls::FPS_RATES {
        fps_values.push(r.to_owned());
        fps_labels.push(r.to_owned());
    }
    let current_fps = options.fps.as_deref().unwrap_or(&default_fps);
    let fps_index = fps_values
        .iter()
        .position(|v| v == current_fps)
        .unwrap_or(0) as i32;

    // Effective quality
    let mut effective = base.clone();
    effective.options = base.options.overlay(options);
    let encoder = effective.encoder();
    let scale = quality_scale(encoder);
    let (has_numeric_quality, quality_text, quality_scale_label, quality_fixed_text) =
        match (&scale, effective.quality()) {
            (Some(s), Some(val)) => (
                true,
                keep_quality_text
                    .map(ToOwned::to_owned)
                    .unwrap_or_else(|| controls::format_quality_value(lang, encoder, s, val)),
                s.label.to_owned(),
                String::new(),
            ),
            _ => (
                false,
                String::new(),
                String::new(),
                controls::fixed_quality(lang, encoder).to_owned(),
            ),
        };
    let help = controls::quality_help(lang, encoder, scale.as_ref());

    let (guide_titles, guide_details, guide_index) = controls::encoder_guide(lang, catalog, encoder, current_fmt);
    let data = EncodingEditorData {
        tuning: Default::default(),
        guide_intro: lang.text(
            "CPU　用處理器編碼，通常較慢，適合重視畫質與檔案大小的長片。\n內顯　用處理器內建的影音引擎，適合日常快速轉檔，與系統共用記憶體。\n獨顯　用獨立顯卡的影音引擎，適合大量轉檔。速度與畫質取決於顯卡世代和設定。",
            "CPU   Software encoding is often slower and suits long videos where quality and size matter.\nIntegrated GPU   The processor’s video engine shares system memory and speeds up everyday conversions.\nDiscrete GPU   A separate graphics card handles video encoding. Speed and quality depend on the GPU and settings.",
        ).into(),
        guide_titles: vec_model(guide_titles),
        guide_details: vec_model(guide_details),
        guide_index,
        guide_label: lang.text("說明", "Guide").into(),
        format_options: vec_model(format_labels),
        format_index,
        device_options: vec_model(device_names),
        device_index,
        encoder_options: if automatic {
            vec_model(vec![detected.map(controls::encoder_title).unwrap_or_default()])
        } else {
            vec_model(encoder_values.iter().map(|name| controls::encoder_title(name)).collect())
        },
        encoder_index: if automatic { 0 } else { encoder_index },
        height_options: vec_model(height_labels),
        height_index,
        fps_options: vec_model(fps_labels),
        fps_index,
        priority_options: if base.preset.automatic {
            vec_model(priorities(lang).iter().map(|(_, label)| (*label).to_owned()).collect())
        } else {
            vec_model(vec![])
        },
        priority_index: base.preset.priority as i32,
        has_numeric_quality: has_numeric_quality && !base.preset.automatic,
        quality_text: quality_text.into(),
        quality_scale_label: quality_scale_label.into(),
        quality_fixed_text: quality_fixed_text.into(),
        quality_can_reset: options.quality.is_some(),
        quality_help: if automatic { "".into() } else { help.into() },
    };
    let choices = EditorChoices {
        tuning_encoder: String::new(),
        tuning: Default::default(),
        format_values,
        format_encoders,
        device_defaults,
        encoder_values,
        height_values,
        fps_values,
    };
    (data, choices)
}

fn configure_tuning(
    ui: &AppWindow,
    lang: Language,
    conversion: &mut Conversion,
    data: &mut EncodingEditorData,
    choices: &mut EditorChoices,
    base: Option<&Job>,
    options: &Options,
    individual: bool,
) {
    let t = |zh, en| lang.text(zh, en);
    let encoder = base.map_or("", Job::encoder);
    let settings = &mut data.tuning;
    settings.preset_label = t("編碼預設", "Encoder Preset").into();
    settings.tune_label = t("編碼微調", "Encoder Tune").into();
    settings.preset_help = controls::preset_help(lang, encoder).into();
    settings.tune_help = controls::tune_help(lang, encoder).into();
    let status = if let Some(base) = base {
        match conversion.encoder_choices(encoder, make_notifier(ui.as_weak())) {
            Some(Some(available)) => {
                choices.tuning_encoder = encoder.to_owned();
                choices.tuning = available.clone();
                let inherited = base.tuning();
                let selected = (options.tuning.encoder == encoder).then_some(&options.tuning);
                let default = if individual { t("沿用整批", "Inherit") } else { t("預設", "Default") };
                let menu = |values: &[String], fallback: Option<&str>, current: Option<&str>| {
                    if values.is_empty() {
                        return (vec_model(vec![t("不支援", "Unsupported").into()]), 0);
                    }
                    let first = match fallback {
                        Some(value) => format!("{default} · {value}"),
                        None => default.to_owned(),
                    };
                    let labels = std::iter::once(first).chain(values.iter().cloned()).collect();
                    let index = values.iter().position(|v| Some(v.as_str()) == current);
                    (vec_model(labels), index.map_or(0, |i| i as i32 + 1))
                };
                (settings.presets, settings.preset_index) = menu(
                    &available.presets,
                    inherited.and_then(|v| v.preset.as_deref()).or_else(|| base.default_encoder_preset()),
                    selected.and_then(|v| v.preset.as_deref()),
                );
                if available.tunes.len() == 1 && available.tunes[0] == "none" {
                    settings.tunes = vec_model(vec![t("無微調（None）", "None").into()]);
                } else {
                    (settings.tunes, settings.tune_index) = menu(
                        &available.tunes,
                        inherited.and_then(|v| v.tune.as_deref()).or_else(|| base.default_encoder_tune()),
                        selected.and_then(|v| v.tune.as_deref()),
                    );
                }
                return;
            }
            Some(None) => t("無法讀取選項", "Unavailable"),
            None => t("正在讀取…", "Loading…"),
        }
    } else {
        t("請先選擇編碼器", "Choose encoder")
    };
    settings.presets = vec_model(vec![status.into()]);
    settings.tunes = vec_model(vec![status.into()]);
}

fn empty_editor() -> EncodingEditorData {
    EncodingEditorData {
        tuning: Default::default(),
        format_options: vec_model(vec![]),
        format_index: 0,
        device_options: vec_model(vec![]),
        device_index: 0,
        guide_intro: "".into(),
        guide_titles: vec_model(vec![]),
        guide_details: vec_model(vec![]),
        guide_index: 0,
        guide_label: "".into(),
        encoder_options: vec_model(vec![]),
        encoder_index: 0,
        height_options: vec_model(vec![]),
        height_index: 0,
        fps_options: vec_model(vec![]),
        fps_index: 0,
        priority_options: vec_model(vec![]),
        priority_index: QualityPriority::Balanced as i32,
        has_numeric_quality: false,
        quality_text: "".into(),
        quality_scale_label: "".into(),
        quality_fixed_text: "".into(),
        quality_can_reset: false,
        quality_help: "".into(),
    }
}

struct PendingScan {
    receiver: mpsc::Receiver<anyhow::Result<Vec<Video>>>,
    previous: Vec<Video>,
}

struct AppState {
    pending_scan: Option<PendingScan>,
    conversion: Conversion,
    compress: bool,
    overwrite: bool,
    timeline: Timeline,
    compression_stats: CompressionStats,
    progress: Option<handbrake::Progress>,
    pending_encoding: Option<f64>,
    cancel: Arc<AtomicBool>,
    pause: Arc<AtomicBool>,
    folders: Folders,
    preferences: Preferences,
    filter: usize,
    save_enabled: bool,
    removed_settings: bool,
    confirm_removal: bool,
    settings_error: String,
    active: Option<usize>,
    videos: Vec<Video>,
    order: Vec<usize>,
    sort_column: i32,
    descending: bool,
    receiver: Option<mpsc::Receiver<Event>>,
    total: usize,
    finished: usize,
    failed: usize,
    last_completed: Option<usize>,
    error: String,
    batch_choices: Option<EditorChoices>,
    individual_choices: Option<EditorChoices>,
    batch_quality_draft: Option<String>,
    individual_quality_draft: Option<String>,
}

impl AppState {
    fn new() -> Self {
        let path = settings_path();
        let save_enabled = !path
            .as_ref()
            .is_some_and(|path| path.with_file_name("settings.disabled").exists());
        let saved = path.as_deref().filter(|_| save_enabled);
        Self {
            pending_scan: None,
            conversion: Conversion::default(),
            compress: false,
            overwrite: false,
            timeline: Timeline::default(),
            compression_stats: CompressionStats::default(),
            progress: None,
            pending_encoding: None,
            cancel: Arc::default(),
            pause: Arc::default(),
            folders: saved.map(Folders::load).unwrap_or_default(),
            preferences: saved
                .map(|path| Preferences::load(&path.with_file_name("preferences.txt")))
                .unwrap_or_default(),
            filter: 0,
            save_enabled,
            removed_settings: false,
            confirm_removal: false,
            settings_error: String::new(),
            active: None,
            videos: Vec::new(),
            order: Vec::new(),
            sort_column: -1,
            descending: false,
            receiver: None,
            total: 0,
            finished: 0,
            failed: 0,
            last_completed: None,
            error: String::new(),
            batch_choices: None,
            individual_choices: None,
            batch_quality_draft: None,
            individual_quality_draft: None,
        }
    }

    fn overwriting(&self) -> bool {
        !self.compress && self.overwrite
    }

    fn active_folders(&self) -> &[PathBuf; 3] {
        if self.compress {
            &self.folders.compress
        } else {
            &self.folders.copy
        }
    }

    fn output_folder(&self) -> &Path {
        &self.active_folders()[if self.overwriting() { 1 } else { 2 }]
    }

    fn missing_folder(&self) -> bool {
        self.active_folders().iter().enumerate().any(|(i, p)| {
            !(i == 1 && self.compress || i == 2 && self.overwriting()) && !p.is_dir()
        })
    }

    fn save_preferences(&mut self) {
        if self.save_enabled && !self.removed_settings && self.preferences.valid() {
            if let Some(path) = settings_path() {
                if let Err(error) = self
                    .preferences
                    .save(&path.with_file_name("preferences.txt"))
                {
                    self.settings_error = error.to_string();
                }
            }
        }
    }

    fn change_storage(&mut self, enable: bool) -> std::io::Result<()> {
        let path = settings_path().ok_or_else(|| std::io::Error::other("LOCALAPPDATA"))?;
        let marker = path.with_file_name("settings.disabled");
        if enable {
            self.folders.save(&path)?;
            self.preferences
                .save(&path.with_file_name("preferences.txt"))?;
            remove_if_present(&marker)?;
        } else {
            std::fs::create_dir_all(path.parent().unwrap())?;
            std::fs::File::create(marker)?;
        }
        self.save_enabled = enable;
        self.removed_settings = false;
        Ok(())
    }

    fn clear_saved_settings(&mut self) -> std::io::Result<()> {
        let path = settings_path().ok_or_else(|| std::io::Error::other("LOCALAPPDATA"))?;
        remove_if_present(&path)?;
        remove_if_present(&path.with_file_name("preferences.txt"))?;
        self.removed_settings = true;
        Ok(())
    }

    fn sort_videos(&mut self) {
        self.order = (0..self.videos.len()).collect();
        let videos = &self.videos;
        let column = self.sort_column;
        let descending = self.descending;
        self.order.sort_by(|&left, &right| {
            let a = &videos[left];
            let b = &videos[right];
            let comparison = match column {
                1 => a.source_size.cmp(&b.source_size),
                2 => a.duration.partial_cmp(&b.duration).unwrap_or(std::cmp::Ordering::Equal),
                _ => a.original.file_name().cmp(&b.original.file_name()),
            };
            if descending { comparison.reverse() } else { comparison }
        });
    }

    fn update_plan(&mut self) {
        if self.compress {
            if let (Some(job), Some(catalog)) = (&mut self.conversion.job, &self.conversion.catalog) {
                for video in &mut self.videos {
                    video.detected = None;
                    if !job.preset.automatic {
                        continue;
                    }
                    let format = video.options.format.as_deref().unwrap_or(job.format());
                    let encoder = job.options.encoder.as_deref()
                        .or_else(|| automatic_encoder(catalog, video.info.as_ref(), format))
                        .unwrap_or(&job.preset.encoder);
                    let mut preset = job.preset.clone();
                    preset.encoder = encoder.to_owned();
                    let short_side = video.info.as_ref()
                        .map_or(0, |info| u32::from(info.width.min(info.height)));
                    let limit = video.options.height.or(job.options.height).unwrap_or(0);
                    let resolution = match (short_side, limit) {
                        (0, height) | (height, 0) => height,
                        (source, height) => source.min(height),
                    };
                    preset.automatic_resolution = Some(resolution);
                    video.detected = Some(preset);
                }
                batch::plan(&mut self.videos, job, catalog);
            }
        }
    }

    fn scan(&mut self, ui: &AppWindow, preserve: bool) {
        let previous = if preserve {
            self.pending_scan.take().map(|scan| scan.previous)
                .unwrap_or_else(|| std::mem::take(&mut self.videos))
        } else {
            self.pending_scan = None;
            Vec::new()
        };
        self.conversion.editing = None;
        self.videos.clear();
        self.order.clear();
        self.filter = 0;
        self.active = None;
        self.error.clear();
        self.total = 0;
        self.timeline = Timeline::default();
        self.compression_stats = CompressionStats::default();
        self.finished = 0;
        self.last_completed = None;
        self.failed = 0;
        if !self.preferences.valid() || self.active_folders()[0].as_os_str().is_empty() {
            return;
        }

        let folders = self.active_folders().clone();
        let suffix = self.preferences.suffix().to_owned();
        let compress = self.compress;
        let overwrite = self.overwriting();
        let notify = make_notifier(ui.as_weak());
        let (sender, receiver) = mpsc::channel();
        self.pending_scan = Some(PendingScan { receiver, previous });
        std::thread::spawn(move || {
            let result = if !folders[0].is_dir() {
                Ok(Vec::new())
            } else if (!overwrite && !folders[2].is_dir()) || (!compress && !folders[1].is_dir()) {
                let preview = [folders[0].clone(), PathBuf::new(), PathBuf::new()];
                batch::originals(&preview, &suffix)
            } else if compress {
                batch::originals(&folders, &suffix)
            } else {
                batch::scan(&folders, &suffix, overwrite)
            };
            if sender.send(result).is_ok() {
                notify();
            }
        });
    }

    fn poll_scan(&mut self) -> bool {
        let Some(scan) = &self.pending_scan else { return false };
        let result = match scan.receiver.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return false,
            Err(mpsc::TryRecvError::Disconnected) => Err(anyhow::anyhow!("資料夾掃描中斷")),
        };
        let scan = self.pending_scan.take().unwrap();
        match result {
            Ok(videos) => self.videos = videos,
            Err(error) => self.error = format!("{error:#}"),
        }
        if !scan.previous.is_empty() {
            let saved: std::collections::HashMap<_, _> = scan.previous.iter()
                .map(|v| ((&v.original, &v.compressed), v)).collect();
            for video in &mut self.videos {
                if let Some(old) = saved.get(&(&video.original, &video.compressed)) {
                    video.options = old.options.clone();
                    if old.status == Status::Ready && video.status == Status::Ready {
                        video.selected = old.selected;
                    }
                }
            }
        }
        self.sort_videos();
        self.update_plan();
        true
    }

    fn poll(&mut self, ui: &AppWindow, clock_tick: bool) {
        let was_busy = self.receiver.is_some();
        let mut changed = self.conversion.poll();
        if self.poll_scan() {
            changed = true;
        } else if changed && self.compress {
            self.update_plan();
        }
        changed |= self.conversion.poll_choices();
        let mut progress_changed = false;
        while let Some(rx) = &self.receiver {
            match rx.try_recv() {
                Ok(Event::Progress(handbrake::Progress::PauseUnavailable)) => {
                    changed = true;
                    self.timeline.started = Some(Instant::now());
                    self.error = self.preferences.language.text("無法暫停，轉檔繼續進行", "Could not pause. Encoding continues.").into();
                }
                Ok(Event::Progress(handbrake::Progress::Encoding(fraction))) => {
                    self.pending_encoding = Some(fraction);
                }
                Ok(Event::Progress(p)) => {
                    self.pending_encoding = None;
                    self.progress = Some(p);
                    progress_changed = true;
                }
                Ok(Event::Prepared { total, estimated }) => {
                    changed = true;
                    self.timeline.total = total;
                    self.timeline.estimated = estimated;
                }
                Ok(Event::Started(i, weight)) => {
                    changed = true;
                    self.timeline.active = weight;
                    self.progress = None;
                    self.pending_encoding = None;
                    self.active = Some(i);
                    self.videos[i].status = Status::Working;
                }
                Ok(Event::Finished(i, result)) => {
                    changed = true;
                    let video = &mut self.videos[i];
                    video.selected = false;
                    self.finished += 1;
                    self.timeline.processed += self.timeline.active;
                    self.timeline.active = 0.;
                    self.progress = None;
                    self.pending_encoding = None;
                    self.active = None;
                    match result {
                        Ok(report) => {
                            self.last_completed = Some(i);
                            video.status = Status::Done;
                            video.report = report;
                            video.size = video.destination.metadata().map(|m| m.len()).unwrap_or(0);
                            if self.compress {
                                self.compression_stats.record(video.source_size, video.size);
                            }
                        }
                        Err(error) => {
                            self.failed += 1;
                            video.status = Status::Failed;
                            video.error = format!("{error:#}");
                        }
                    }
                }
                Ok(Event::Complete) => {
                    changed = true;
                    if self.cancel.load(Ordering::Relaxed) {
                        self.error = "已取消".into();
                    }
                    if let Some(started) = self.timeline.started.take() {
                        self.timeline.elapsed += started.elapsed();
                    }
                    self.receiver = None;
                    self.progress = None;
                }
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    changed = true;
                    if let Some(started) = self.timeline.started.take() {
                        self.timeline.elapsed += started.elapsed();
                    }
                    self.receiver = None;
                    self.error = "處理中斷，請重新掃描。".into();
                }
            }
        }
        if clock_tick && self.receiver.is_some() {
            if let Some(fraction) = self.pending_encoding.take() {
                self.progress = Some(handbrake::Progress::Encoding(fraction));
                progress_changed = true;
            }
        }
        if changed {
            self.sync_ui(ui);
        } else if progress_changed {
            self.sync_progress(ui);
        }
        if was_busy && (clock_tick || self.receiver.is_none()) {
            self.update_clock(ui);
        }
    }

    fn active_fraction(&self) -> f32 {
        match self.progress {
            Some(handbrake::Progress::Encoding(p)) => p.clamp(0., 1.) as f32,
            Some(handbrake::Progress::Metadata | handbrake::Progress::Verifying) => 1.,
            Some(handbrake::Progress::PauseUnavailable) | None => 0.,
        }
    }

    fn sync_progress(&self, ui: &AppWindow) {
        let lang = self.preferences.language;
        let t = |zh, en| lang.text(zh, en);
        let busy = self.receiver.is_some();
        let paused = busy && self.pause.load(Ordering::Relaxed);
        let fraction = self.active_fraction();
        ui.set_file_progress(fraction);
        let show_progress = busy || (self.finished > 0 && self.error.is_empty());
        ui.set_show_progress(show_progress);
        if show_progress {
            let completed = self.finished.saturating_sub(self.failed);
            ui.set_average_compression(if self.compress {
                self.compression_stats.average(lang).into()
            } else {
                "".into()
            });
            ui.set_compression_summary(if self.compress && !busy && completed > 0 {
                self.compression_stats.summary(lang, completed).into()
            } else {
                "".into()
            });
            let mut status = format!("{} {completed} / {}", t("已完成", "Completed"), self.total);
            if self.failed > 0 {
                status.push_str(&format!("  ·  {} {}", t("失敗", "Failed"), self.failed));
            }
            if self.timeline.total == 0. {
                status.push_str(t("  ·  正在讀取影片時長…", "  ·  Reading durations…"));
            } else if self.timeline.estimated {
                status.push_str(t(
                    "  ·  部分時長為估算",
                    "  ·  Some durations are estimated",
                ));
            }
            if let Some(i) = self.last_completed {
                if let Some(v) = self.videos.get(i) {
                    let name = v
                        .destination
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy();
                    status.push_str(&format!("  ·  {name}"));
                }
            }
            if busy && !self.error.is_empty() {
                status.push_str("  ·  ");
                status.push_str(&self.error);
            }
            ui.set_progress_summary(status.into());

            let active_text = if let Some(i) = self.active {
                let name = self.videos[i]
                    .original
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy();
                let phase = match self.progress {
                    _ if paused => format!("{} {:.1}%", t("已暫停", "Paused"), fraction * 100.),
                    Some(handbrake::Progress::Encoding(_)) => {
                        format!("{} {:.1}%", t("壓縮中", "Encoding"), fraction * 100.)
                    }
                    Some(handbrake::Progress::Metadata) => {
                        t("寫入拍攝資訊", "Writing metadata").into()
                    }
                    Some(handbrake::Progress::Verifying) => t("驗證成品", "Verifying output").into(),
                    Some(handbrake::Progress::PauseUnavailable) | None => t("處理中", "Processing").into(),
                };
                format!("{phase}  ·  {name}")
            } else {
                String::new()
            };
            ui.set_progress_active(active_text.into());

            let total_ratio = if self.timeline.total > 0. {
                ((self.timeline.processed + self.timeline.active * f64::from(fraction))
                    / self.timeline.total)
                    .clamp(0., 1.) as f32
            } else {
                0.
            };
            let percent = if self.finished < self.total {
                (total_ratio * 100.).min(99.9)
            } else {
                100.
            };
            ui.set_progress_ratio(total_ratio);
            ui.set_progress_percent(format!("{percent:.1}%").into());
        }
    }

    fn update_clock(&self, ui: &AppWindow) {
        let elapsed = self.timeline.elapsed + self.timeline.started.map_or(Duration::ZERO, |start| start.elapsed());
        let seconds = elapsed.as_secs_f64();
        let ratio = f64::from(ui.get_progress_ratio());
        let remaining = if self.receiver.is_none() {
            Some(0.)
        } else if ratio > 0. && ratio < 1. {
            Some(seconds * (1. - ratio) / ratio)
        } else {
            None
        };
        let lang = self.preferences.language;
        let estimate = remaining.map(|time| format_duration(Some(time)))
            .unwrap_or_else(|| lang.text("估算中", "Estimating").to_owned());
        ui.set_time_summary(format!("{} {}    ·    {} {}",
            lang.text("已轉檔", "Elapsed"), format_duration(Some(seconds)),
            lang.text("預計剩餘", "Remaining"), estimate).into());
    }

    fn start_batch(&mut self, ui: &AppWindow, notify: impl Fn() + Send + Sync + Clone + 'static) {
        if self.pending_scan.is_some() || self.missing_folder() || (self.compress && self.conversion.job.is_none()) {
            return;
        }
        self.total = self
            .videos
            .iter()
            .filter(|v| v.selected && v.status == Status::Ready)
            .count();
        if self.total == 0 {
            return;
        }
        self.cancel = Arc::default();
        self.pause = Arc::default();
        self.timeline = Timeline::default();
        self.timeline.started = Some(Instant::now());
        self.compression_stats = CompressionStats::default();
        self.progress = None;
        self.pending_encoding = None;
        self.finished = 0;
        self.last_completed = None;
        self.failed = 0;
        self.error.clear();
        self.filter = 0;
        self.receiver = Some(batch::start(
            &self.videos,
            &self.order,
            notify,
            if self.compress {
                self.conversion.job.clone()
            } else {
                None
            },
            self.overwriting(),
            self.cancel.clone(),
            self.pause.clone(),
        ));
        self.sync_ui(ui);
        self.update_clock(ui);
    }

    fn matches_filter(v: &Video, filter: usize) -> bool {
        match filter {
            1 => matches!(v.status, Status::Ready | Status::Working),
            2 => matches!(v.status, Status::Done | Status::Existing),
            3 => matches!(v.status, Status::Missing | Status::Failed),
            _ => true,
        }
    }

    fn selection_summary_text(&self) -> String {
        let lang = self.preferences.language;
        let selected: Vec<&Video> = self
            .videos
            .iter()
            .filter(|v| v.status == Status::Ready && v.selected)
            .collect();
        let count = selected.len();
        if count == 0 {
            return if lang == Language::Chinese {
                "已選 0 支".into()
            } else {
                "Selected 0".into()
            };
        }
        let known: Vec<f64> = selected.iter().filter_map(|v| v.duration).collect();
        if known.is_empty() {
            return if lang == Language::Chinese {
                format!("已選 {count} 支")
            } else {
                format!("Selected {count}")
            };
        }
        let total_secs: f64 = known.iter().sum();
        let dur = format_duration(Some(total_secs));
        let approx = known.len() < count;
        if lang == Language::Chinese {
            if approx {
                format!("已選 {count} 支  ·  總時長 約 {dur}")
            } else {
                format!("已選 {count} 支  ·  總時長 {dur}")
            }
        } else if approx {
            format!("Selected {count}  ·  ~{dur}")
        } else {
            format!("Selected {count}  ·  Total {dur}")
        }
    }

    fn sync_ui(&mut self, ui: &AppWindow) {
        let lang = self.preferences.language;
        let t = |zh, en| lang.text(zh, en);
        let busy = self.receiver.is_some();
        let overwriting = self.overwriting();

        // Palette / Theme
        let mode = match self.preferences.theme {
            ThemePreference::System => 0,
            ThemePreference::Light => 1,
            ThemePreference::Dark => 2,
        };
        ui.invoke_set_theme_mode(mode);
        let is_dark = ui.global::<Palette>().get_background().color().red() < 128;
        ui.global::<Theme>().set_dark(is_dark);
        #[cfg(windows)]
        update_caption(ui, is_dark);

        ui.set_s(ui_strings(lang, overwriting));
        let paused = busy && self.pause.load(Ordering::Relaxed);
        ui.set_paused(paused);
        ui.set_pause_label(if paused { t("繼續", "Resume") } else { t("暫停", "Pause") }.into());
        ui.set_busy(busy);
        ui.set_compress(self.compress);
        ui.set_overwriting(overwriting);

        // Folders
        let active = self.active_folders();
        ui.set_folder_original_path(active[0].display().to_string().into());
        ui.set_folder_original_openable(active[0].is_dir());
        ui.set_folder_compressed_path(active[1].display().to_string().into());
        ui.set_folder_compressed_openable(active[1].is_dir());
        ui.set_folder_output_path(active[2].display().to_string().into());
        ui.set_folder_output_openable(active[2].is_dir());
        ui.set_active_output_openable(self.output_folder().is_dir());

        // Summary chips
        let mut chips: Vec<SummaryChip> = Vec::new();
        let mut summary_warning = overwriting;
        if self.compress {
            if let Some(job) = &self.conversion.job {
                let preset = if job.preset.automatic {
                    t("系統偵測", "System detection").to_owned()
                } else if job.preset.name.is_empty() {
                    t("原始設定", "Original settings").to_owned()
                } else {
                    job.preset.name.clone()
                };
                let height =
                    controls::resolution(lang, job.options.height.unwrap_or(job.preset.height));
                let fps =
                    controls::rate(lang, job.options.fps.as_deref().unwrap_or(&job.preset.fps));
                let quality = if job.preset.automatic {
                    priorities(lang)[job.preset.priority as usize].1.to_owned()
                } else {
                    controls::job_quality(job, lang)
                };
                chips.push(SummaryChip {
                    label: "".into(),
                    value: preset.into(),
                    tone: 1,
                });
                chips.push(SummaryChip {
                    label: "".into(),
                    value: format!("{} · {}", job.extension().to_uppercase(),
                        if job.preset.automatic && job.options.encoder.is_none() { t("逐支偵測", "Per video") } else { job.encoder() }).into(),
                    tone: 0,
                });
                chips.push(SummaryChip {
                    label: t("解析度", "Size").into(),
                    value: height.into(),
                    tone: 0,
                });
                chips.push(SummaryChip {
                    label: t("幀率", "FPS").into(),
                    value: fps.into(),
                    tone: 0,
                });
                chips.push(SummaryChip {
                    label: t("畫質", "Quality").into(),
                    value: quality.into(),
                    tone: 1,
                });
            } else if !self.conversion.error.is_empty() {
                summary_warning = true;
                chips.push(SummaryChip {
                    label: "".into(),
                    value: lang.error(&self.conversion.error).into(),
                    tone: 2,
                });
            } else {
                let msg = if self.conversion.loading() {
                    t("正在讀取設定…", "Loading settings…")
                } else {
                    t(
                        "請到「設定」指定 HandBrakeCLI.exe",
                        "Select HandBrakeCLI.exe in Settings",
                    )
                };
                chips.push(SummaryChip {
                    label: "".into(),
                    value: msg.into(),
                    tone: 0,
                });
            }
        } else if overwriting {
            chips.push(SummaryChip {
                label: "".into(),
                value: t("直接覆蓋壓縮片", "Overwrite compressed files").into(),
                tone: 2,
            });
        } else {
            chips.push(SummaryChip {
                label: "".into(),
                value: t("另存成品", "Save a new file").into(),
                tone: 1,
            });
        }
        if !overwriting {
            if self.preferences.suffix().is_empty() {
                chips.push(SummaryChip {
                    label: "".into(),
                    value: t("不加後綴", "No suffix").into(),
                    tone: 0,
                });
            } else {
                chips.push(SummaryChip {
                    label: t("後綴", "Suffix").into(),
                    value: self.preferences.suffix().into(),
                    tone: 0,
                });
            }
        }
        ui.set_summary_chips(ModelRc::new(VecModel::from(chips)));
        ui.set_summary_warning(summary_warning);

        // Filter counts
        ui.set_filter(self.filter as i32);
        ui.set_count_all(self.videos.len() as i32);
        ui.set_count_pending(
            self.videos
                .iter()
                .filter(|v| Self::matches_filter(v, 1))
                .count() as i32,
        );
        ui.set_count_completed(
            self.videos
                .iter()
                .filter(|v| Self::matches_filter(v, 2))
                .count() as i32,
        );
        ui.set_count_attention(
            self.videos
                .iter()
                .filter(|v| Self::matches_filter(v, 3))
                .count() as i32,
        );

        // Video list
        let visible_ready = |v: &Video| Self::matches_filter(v, self.filter) && v.status == Status::Ready;
        let any_selectable = self.videos.iter().any(visible_ready);
        let all_selected = any_selectable
            && self
                .videos
                .iter()
                .filter(|v| visible_ready(v))
                .all(|v| v.selected);
        ui.set_any_selectable(any_selectable);
        ui.set_all_selected(all_selected);

        let can_edit_single = self.conversion.job.is_some();
        let mut rows = Vec::new();
        let preview_only = self.missing_folder();
        ui.set_sort_column(self.sort_column);
        ui.set_descending(self.descending);
        for &index in &self.order {
            let v = &self.videos[index];
            if !Self::matches_filter(v, self.filter) {
                continue;
            }
            let name = v
                .original
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            let output_name = v
                .destination
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            let converted = match (v.size, v.source_size) {
                (0, _) => format_size(None),
                (bytes, Some(original)) if original > 0 => {
                    let ratio = 100. * bytes as f64 / original as f64;
                    format!("{} ({ratio:.1}%)", format_size(Some(bytes)))
                }
                (bytes, _) => format_size(Some(bytes)),
            };
            let custom_settings = v.options != Options::default();
            let single_label = if custom_settings {
                t("已調整", "Custom")
            } else {
                t("設定", "Edit")
            };
            let (status_label, status_tone) = match v.status {
                Status::Ready => (t("待處理", "Ready"), 0),
                Status::Existing => (t("已有成品", "Exists"), 1),
                Status::Done => (t("已完成", "Completed"), 1),
                Status::Working if paused => (t("已暫停", "Paused"), 1),
                Status::Working => (t("處理中", "Processing"), 1),
                Status::Missing => (t("! 缺原片", "! Missing original"), 2),
                Status::Failed => (t("! 失敗", "! Failed"), 2),
            };
            let report_text = if v.report.is_empty() {
                String::new()
            } else {
                lang.error(&v.report)
            };
            let missing_text = if v.status == Status::Missing {
                format!(
                    "{}：{}",
                    t("需要原片", "Expected original"),
                    v.original.display()
                )
            } else {
                String::new()
            };
            let error_text = if v.status == Status::Failed {
                lang.error(&v.error)
            } else {
                String::new()
            };
            rows.push(VideoRow {
                working: v.status == Status::Working,
                index: index as i32,
                selected: v.selected,
                selectable: v.status == Status::Ready,
                completed: v.status == Status::Done,
                existing: v.status == Status::Existing,
                encoder: self.conversion.job.as_ref()
                    .filter(|job| job.preset.automatic && !matches!(v.status, Status::Done | Status::Existing))
                    .map(|job| {
                        let settings = v.settings(job);
                        format!("{}  ·  {} {}", controls::encoder_summary(&settings), t("畫質", "Quality"),
                            controls::job_quality(&settings, lang))
                    })
                    .unwrap_or_default().into(),
                source_info: video_details(v, lang).into(),
                name: name.into(),
                output_name: if preview_only { "—".into() } else { output_name.into() },
                duration: format_duration(v.duration).into(),
                original_size: format_size(v.source_size).into(),
                larger: v.source_size.is_some_and(|original| v.size > original),
                converted_size: converted.into(),
                custom_settings,
                single_settings_label: single_label.into(),
                can_edit_single,
                status_label: status_label.into(),
                status_tone,
                report_text: report_text.into(),
                missing_text: missing_text.into(),
                error_text: error_text.into(),
            });
        }
        let empty_hint = if self.pending_scan.is_some() {
            t("正在掃描影片…", "Scanning videos…")
        } else if rows.is_empty() && self.error.is_empty() && self.preferences.valid() {
            if overwriting && self.missing_folder() {
                t(
                    "請選擇原片和壓縮片資料夾。",
                    "Select the original and compressed folders.",
                )
            } else if self.compress && self.missing_folder() {
                t(
                    "請選擇原片和成品資料夾。",
                    "Select the input and output folders.",
                )
            } else if self.missing_folder() {
                t(
                    "請先選擇三個資料夾。",
                    "Choose all three folders to get started.",
                )
            } else if self.compress && self.videos.is_empty() {
                t(
                    "原片資料夾沒有 MP4 或 MOV。",
                    "No MP4 or MOV originals found.",
                )
            } else if self.videos.is_empty() {
                t(
                    "壓縮片資料夾沒有 MP4。加入影片後請重新掃描。",
                    "No MP4 files found. Add compressed videos and rescan.",
                )
            } else {
                t("這個分類沒有影片。", "No videos in this category.")
            }
        } else {
            ""
        };
        ui.set_videos(ModelRc::new(VecModel::from(rows)));
        ui.set_empty_hint(empty_hint.into());

        // Progress & bottom bar
        let selected_count = self
            .videos
            .iter()
            .filter(|v| v.status == Status::Ready && v.selected)
            .count();
        self.sync_progress(ui);
        ui.set_error_text(if self.error.is_empty() {
            "".into()
        } else {
            lang.error(&self.error).into()
        });
        ui.set_selection_summary(if preview_only && !self.videos.is_empty() {
            t("請補齊資料夾後開始處理", "Choose the remaining folders to start").into()
        } else {
            self.selection_summary_text().into()
        });
        let ready = !self.compress || self.conversion.job.is_some();
        ui.set_can_start(ready && self.pending_scan.is_none() && !preview_only && selected_count > 0);

        // Settings dialog props
        ui.set_language_options(vec_model(vec!["繁體中文".into(), "English".into()]));
        ui.set_language_index(lang.index());
        ui.set_accent_label(t("主題顏色", "Theme color").into());
        ui.set_accent_options(vec_model(vec![
            t("青綠", "Teal").into(),
            t("藍色", "Blue").into(),
            t("紫色", "Purple").into(),
            t("橘色", "Orange").into(),
            t("玫瑰粉", "Rose").into(),
            t("森林綠", "Forest").into(),
            t("靛藍", "Indigo").into(),
            t("金黃", "Gold").into(),
            t("湖水藍", "Cyan").into(),
            t("石板灰", "Slate").into(),
        ]));
        ui.global::<Theme>().set_accent_index(self.preferences.accent);
        ui.set_accent_index(self.preferences.accent);
        ui.set_theme_options(vec_model(vec![
            t("跟隨系統", "System").into(),
            t("淺色", "Light").into(),
            t("深色", "Dark").into(),
        ]));
        ui.set_theme_index(match self.preferences.theme {
            ThemePreference::System => 0,
            ThemePreference::Light => 1,
            ThemePreference::Dark => 2,
        });
        let cli_status = if self.conversion.loading() {
            t("正在載入…", "Loading…")
        } else if let Some(catalog) = &self.conversion.catalog {
            &catalog.version
        } else {
            t("尚未載入", "Not loaded")
        };
        ui.set_cli_status(cli_status.into());
        ui.set_cli_path(
            self.conversion
                .cli
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_default()
                .into(),
        );
        ui.set_cli_error(if self.conversion.error.is_empty() {
            "".into()
        } else {
            lang.error(&self.conversion.error).into()
        });
        ui.set_cli_loading(self.conversion.loading());
        ui.set_save_enabled(self.save_enabled);
        ui.set_confirm_removal(self.confirm_removal);
        ui.set_removed_settings(self.removed_settings);
        ui.set_settings_error(self.settings_error.clone().into());

        // Video settings dialog props
        if ui.get_video_settings_open() {
            ui.set_has_catalog(self.conversion.catalog.is_some());
            ui.set_has_job(self.conversion.job.is_some());
            if let Some(catalog) = &self.conversion.catalog {
                let mut presets = vec![
                    t("系統偵測", "System detection").to_owned(),
                    t("原始設定", "Original settings").to_owned(),
                ];
                presets.extend(catalog.names.iter().cloned());
                let current_preset = self
                    .conversion
                    .pending_preset
                    .as_deref()
                    .or_else(|| self.conversion.job.as_ref().map(|j| j.preset.name.as_str()))
                    .unwrap_or("");
                let preset_index = if current_preset.is_empty() {
                    usize::from(self.conversion.job.as_ref().is_some_and(|job| !job.preset.automatic))
                } else {
                    catalog
                        .names
                        .iter()
                        .position(|n| n == current_preset)
                        .map(|i| i + 2)
                        .unwrap_or(0)
                };
                ui.set_preset_options(vec_model(presets));
                ui.set_preset_index(preset_index as i32);
            } else {
                ui.set_preset_options(vec_model(vec![]));
                ui.set_preset_index(0);
            }

            if let (Some(job), Some(catalog)) = (&self.conversion.job, &self.conversion.catalog) {
                let base = Job {
                    options: Options::default(),
                    ..job.clone()
                };
                let (mut data, mut choices) = build_editor(
                    lang,
                    catalog,
                    &base,
                    &job.options,
                    self.batch_quality_draft.as_deref(),
                );
                let mut tuning_base = Some(base);
                let options = job.options.clone();
                if job.preset.automatic && job.options.encoder.is_none() {
                    tuning_base = None;
                    let mut devices = [false; 4];
                    let mut encoders = std::collections::BTreeSet::new();
                    for video in self.videos.iter().filter(|v| v.status == Status::Ready) {
                        let encoder = video.detected.as_ref().map_or(job.encoder(), |p| &p.encoder);
                        devices[encoder_device(encoder, catalog)] = true;
                        encoders.insert(encoder);
                    }
                    if !encoders.is_empty() {
                        let names = device_labels(lang).into_iter().zip(devices)
                            .filter_map(|(name, used)| used.then_some(name)).collect::<Vec<_>>();
                        let mut labels = data.device_options.iter().map(|label| label.to_string()).collect::<Vec<_>>();
                        labels[0] = format!("{} · {}", t("自動", "Auto"), names.join(" / "));
                        data.device_options = vec_model(labels);
                        let label = if encoders.len() == 1 {
                            let encoder = *encoders.first().unwrap();
                            let mut base = job.clone();
                            base.options = Options { encoder: Some(encoder.to_owned()), ..Default::default() };
                            tuning_base = Some(base);
                            controls::encoder_title(encoder)
                        } else {
                            t("多種編碼器", "Multiple encoders").to_owned()
                        };
                        data.encoder_options = vec_model(vec![label]);
                    }
                } else if let Some(base) = &mut tuning_base {
                    base.options.encoder = options.encoder.clone();
                }
                configure_tuning(
                    ui, lang, &mut self.conversion, &mut data, &mut choices,
                    tuning_base.as_ref(), &options, false,
                );
                ui.set_batch_editor(data);
                self.batch_choices = Some(choices);
            } else {
                let mut empty = empty_editor();
                empty.guide_label = t("說明", "Guide").into();
                ui.set_batch_editor(empty);
                self.batch_choices = None;
            }

            ui.set_naming_mode(match self.preferences.naming {
                Naming::Default => 0,
                Naming::None => 1,
                Naming::Custom => 2,
            });
            if ui.get_custom_suffix().as_str() != self.preferences.custom {
                ui.set_custom_suffix(self.preferences.custom.clone().into());
            }
            ui.set_suffix_valid(self.preferences.valid());
        }

        // Individual video dialog props
        if self.compress {
            if let (Some(idx), Some(job), Some(catalog)) = (
                self.conversion.editing,
                &self.conversion.job,
                &self.conversion.catalog,
            ) {
                if let Some(video) = self.videos.get(idx) {
                    let name = video
                        .original
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned();
                    let mut base = video.base_job(job);
                    base.preset.automatic = false;
                    let (mut data, mut choices) = build_editor(
                        lang,
                        catalog,
                        &base,
                        &video.options,
                        self.individual_quality_draft.as_deref(),
                    );
                    let effective = video.settings(job);
                    if effective.encoder() != base.encoder() {
                        base.options = Options { encoder: Some(effective.encoder().to_owned()), ..Default::default() };
                    }
                    configure_tuning(
                        ui, lang, &mut self.conversion, &mut data, &mut choices,
                        Some(&base), &video.options, true,
                    );
                    let preview = format!(
                        "{}  ·  {}",
                        controls::summary(&effective, lang),
                        video
                            .destination
                            .with_extension(effective.extension())
                            .file_name()
                            .unwrap_or_default()
                            .to_string_lossy()
                    );
                    ui.set_individual_open(true);
                    ui.set_individual_name(name.into());
                    ui.set_individual_editor(data);
                    ui.set_individual_preview(preview.into());
                    ui.set_individual_has_overrides(video.options != Options::default());
                    self.individual_choices = Some(choices);
                } else {
                    self.conversion.editing = None;
                    ui.set_individual_open(false);
                }
            } else {
                ui.set_individual_open(false);
            }
        } else {
            self.conversion.editing = None;
            ui.set_individual_open(false);
        }

        // Overwrite confirm dialog props
        let overwrite_count_text = if lang == Language::Chinese {
            format!("將直接覆蓋 {selected_count} 支壓縮片。")
        } else {
            format!("Replace {selected_count} compressed files.")
        };
        ui.set_overwrite_count_text(overwrite_count_text.into());
        ui.set_overwrite_folder_path(self.folders.copy[1].display().to_string().into());
    }
}

#[cfg(windows)]
fn update_caption(ui: &AppWindow, dark: bool) -> bool {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows_sys::Win32::Graphics::Dwm::{
        DwmSetWindowAttribute, DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE,
    };
    let window_handle = ui.window().window_handle();
    let Ok(handle) = window_handle.window_handle() else {
        return false;
    };
    let RawWindowHandle::Win32(win) = handle.as_raw() else {
        return false;
    };
    let attributes = [
        (DWMWA_USE_IMMERSIVE_DARK_MODE, u32::from(dark)),
        (
            DWMWA_CAPTION_COLOR,
            if dark { 0x002c2520 } else { 0x00ffffff },
        ),
        (DWMWA_TEXT_COLOR, if dark { 0x00f2f2f2 } else { 0x00222222 }),
    ];
    for (attribute, value) in attributes {
        unsafe {
            DwmSetWindowAttribute(
                win.hwnd.get() as _,
                attribute as u32,
                (&value as *const u32).cast(),
                4,
            );
        }
    }
    true
}

fn make_notifier(weak: slint::Weak<AppWindow>) -> impl Fn() + Send + Sync + Clone + 'static {
    move || {
        let weak = weak.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = weak.upgrade() {
                ui.invoke_poll_events();
            }
        });
    }
}

fn step_quality(base: &Job, options: &mut Options, delta: i32) {
    let mut effective = base.clone();
    effective.options = base.options.overlay(options);
    let encoder = effective.encoder();
    if let (Some(scale), Some(current)) = (quality_scale(encoder), effective.quality()) {
        let next = (current + delta as f32 * scale.step)
            .clamp(*scale.range.start(), *scale.range.end());
        let snapped = (next / scale.step).round() * scale.step;
        options.quality = Some(snapped.clamp(*scale.range.start(), *scale.range.end()));
    }
}

fn main() -> Result<(), slint::PlatformError> {
    let ui = AppWindow::new()?;
    let state = Rc::new(RefCell::new(AppState::new()));
    let notify = make_notifier(ui.as_weak());

    let initialize = {
        let state = state.clone();
        let notify = notify.clone();
        move |ui: &AppWindow| {
            let mut s = state.borrow_mut();
            let saved = s.preferences.cli.clone();
            s.conversion.discover(saved.as_deref(), notify.clone());
            s.compress = s.conversion.loading();
            s.scan(ui, false);
            s.sync_ui(ui);
        }
    };
    let first_launch = state.borrow().save_enabled
        && !settings_path().is_some_and(|path| path.with_file_name("preferences.txt").is_file());
    if first_launch {
        let mut s = state.borrow_mut();
        s.preferences.language = Language::system();
        ui.set_initial_language(s.preferences.language.index());
        ui.set_language_dialog_open(true);
        s.sync_ui(&ui);
    } else {
        initialize(&ui);
    }

    ui.on_confirm_language({
        let state = state.clone();
        let weak = ui.as_weak();
        move |index| {
            let Some(ui) = weak.upgrade() else { return };
            if !ui.get_language_dialog_open() {
                return;
            }
            {
                let mut s = state.borrow_mut();
                s.preferences.language = Language::from_index(index);
                s.save_preferences();
            }
            ui.set_language_dialog_open(false);
            initialize(&ui);
        }
    });

    // Prevent closing while batch job is active
    ui.window().on_close_requested({
        let state = state.clone();
        move || {
            if state.borrow().receiver.is_some() {
                slint::CloseRequestResponse::KeepWindowShown
            } else {
                slint::CloseRequestResponse::HideWindow
            }
        }
    });

    // Background worker event wakeup
    ui.on_poll_events({
        let state = state.clone();
        let weak = ui.as_weak();
        move || {
            if let Some(ui) = weak.upgrade() {
                let mut s = state.borrow_mut();
                s.poll(&ui, false);
            }
        }
    });

    ui.on_sort_videos({
        let state = state.clone();
        let weak = ui.as_weak();
        move |column| {
            if let Some(ui) = weak.upgrade() {
                let mut s = state.borrow_mut();
                s.descending = s.sort_column == column && !s.descending;
                s.sort_column = column;
                s.sort_videos();
                s.sync_ui(&ui);
            }
        }
    });

    // Mode switch
    ui.on_set_mode({
        let state = state.clone();
        let weak = ui.as_weak();
        move |compress| {
            if let Some(ui) = weak.upgrade() {
                let mut s = state.borrow_mut();
                if s.receiver.is_none() && s.compress != compress {
                    s.compress = compress;
                    s.scan(&ui, false);
                    s.sync_ui(&ui);
                }
            }
        }
    });

    // Browse folder
    ui.on_browse_folder({
        let state = state.clone();
        let weak = ui.as_weak();
        move |idx| {
            let Some(ui) = weak.upgrade() else { return };
            let i = idx as usize;
            if i >= 3 {
                return;
            }
            let (title, current, compress) = {
                let s = state.borrow();
                if s.receiver.is_some() {
                    return;
                }
                let lang = s.preferences.language;
                let title = match i {
                    0 => lang.text("原片", "Originals"),
                    1 => lang.text("壓縮片", "Compressed"),
                    _ => lang.text("成品", "Output"),
                };
                (title, s.active_folders()[i].clone(), s.compress)
            };
            let mut dialog = rfd::FileDialog::new().set_title(title);
            if current.is_dir() {
                dialog = dialog.set_directory(&current);
            }
            if let Some(folder) = dialog.pick_folder() {
                let mut s = state.borrow_mut();
                let folders = if compress {
                    &mut s.folders.compress
                } else {
                    &mut s.folders.copy
                };
                if folders[i] != folder {
                    folders[i] = folder;
                    s.scan(&ui, true);
                    if s.save_enabled && !s.removed_settings {
                        if let Some(path) = settings_path() {
                            if let Err(error) = s.folders.save(&path) {
                                s.error = format!("無法記住資料夾：{error}");
                            }
                        }
                    }
                    s.sync_ui(&ui);
                }
            }
        }
    });

    // Open folder
    ui.on_open_folder({
        let state = state.clone();
        let weak = ui.as_weak();
        move |idx| {
            if let Some(ui) = weak.upgrade() {
                let mut s = state.borrow_mut();
                let i = idx as usize;
                if i < 3 {
                    let path = s.active_folders()[i].clone();
                    if path.is_dir() {
                        if let Err(err) = std::process::Command::new("explorer.exe").arg(path).spawn()
                        {
                            s.error = err.to_string();
                            s.sync_ui(&ui);
                        }
                    }
                }
            }
        }
    });

    // Open settings / video settings / help
    ui.on_open_settings({
        let state = state.clone();
        let weak = ui.as_weak();
        move || {
            if let Some(ui) = weak.upgrade() {
                let mut s = state.borrow_mut();
                s.confirm_removal = false;
                s.settings_error.clear();
                s.sync_ui(&ui);
                ui.set_settings_open(true);
            }
        }
    });

    ui.on_close_settings({
        let weak = ui.as_weak();
        move || {
            if let Some(ui) = weak.upgrade() {
                ui.set_settings_open(false);
            }
        }
    });

    ui.on_open_video_settings({
        let state = state.clone();
        let weak = ui.as_weak();
        move || {
            if let Some(ui) = weak.upgrade() {
                let mut s = state.borrow_mut();
                if s.receiver.is_none() {
                    s.settings_error.clear();
                    s.batch_quality_draft = None;
                    ui.set_video_settings_open(true);
                    s.sync_ui(&ui);
                }
            }
        }
    });

    ui.on_close_video_settings({
        let state = state.clone();
        let weak = ui.as_weak();
        move || {
            if let Some(ui) = weak.upgrade() {
                let mut s = state.borrow_mut();
                if s.preferences.valid() {
                    s.batch_quality_draft = None;
                    ui.set_video_settings_open(false);
                    s.sync_ui(&ui);
                }
            }
        }
    });

    ui.on_open_help({
        let weak = ui.as_weak();
        move || {
            if let Some(ui) = weak.upgrade() {
                ui.set_help_open(true);
            }
        }
    });

    // Filter
    ui.on_set_filter({
        let state = state.clone();
        let weak = ui.as_weak();
        move |f| {
            if let Some(ui) = weak.upgrade() {
                let mut s = state.borrow_mut();
                s.filter = f.clamp(0, 3) as usize;
                s.sync_ui(&ui);
            }
        }
    });

    // Toggle select all visible Ready videos
    ui.on_toggle_select_all({
        let state = state.clone();
        let weak = ui.as_weak();
        move |checked| {
            if let Some(ui) = weak.upgrade() {
                let mut s = state.borrow_mut();
                if s.receiver.is_none() {
                    let filter = s.filter;
                    for v in &mut s.videos {
                        if AppState::matches_filter(v, filter) && v.status == Status::Ready {
                            v.selected = checked;
                        }
                    }
                    s.sync_ui(&ui);
                }
            }
        }
    });

    // Toggle single video
    ui.on_toggle_video({
        let state = state.clone();
        let weak = ui.as_weak();
        move |idx, checked| {
            if let Some(ui) = weak.upgrade() {
                let mut s = state.borrow_mut();
                if s.receiver.is_none() {
                    if let Some(v) = s.videos.get_mut(idx as usize) {
                        if v.status == Status::Ready {
                            v.selected = checked;
                        }
                    }
                    s.sync_ui(&ui);
                }
            }
        }
    });

    // Edit single video
    ui.on_edit_video({
        let state = state.clone();
        let weak = ui.as_weak();
        move |idx| {
            if let Some(ui) = weak.upgrade() {
                let mut s = state.borrow_mut();
                if s.receiver.is_none() && s.compress && s.conversion.job.is_some() {
                    s.conversion.editing = Some(idx as usize);
                    s.individual_quality_draft = None;
                    s.sync_ui(&ui);
                }
            }
        }
    });

    // Rescan
    ui.on_rescan({
        let state = state.clone();
        let weak = ui.as_weak();
        move || {
            if let Some(ui) = weak.upgrade() {
                let mut s = state.borrow_mut();
                if s.receiver.is_none() {
                    s.scan(&ui, false);
                    s.sync_ui(&ui);
                }
            }
        }
    });

    // Open active output folder
    ui.on_open_active_output({
        let state = state.clone();
        let weak = ui.as_weak();
        move || {
            if let Some(ui) = weak.upgrade() {
                let mut s = state.borrow_mut();
                let folder = s.output_folder().to_path_buf();
                if folder.is_dir() {
                    if let Err(err) = std::process::Command::new("explorer.exe")
                        .arg(folder)
                        .spawn()
                    {
                        s.error = err.to_string();
                        s.sync_ui(&ui);
                    }
                }
            }
        }
    });

    ui.on_toggle_pause({
        let state = state.clone();
        let weak = ui.as_weak();
        move || {
            if let Some(ui) = weak.upgrade() {
                let mut s = state.borrow_mut();
                if s.receiver.is_some() && s.compress && !s.cancel.load(Ordering::Relaxed) {
                    s.error.clear();
                    if s.pause.fetch_xor(true, Ordering::Relaxed) {
                        s.timeline.started = Some(Instant::now());
                    } else if let Some(started) = s.timeline.started.take() {
                        s.timeline.elapsed += started.elapsed();
                    }
                    s.sync_ui(&ui);
                }
            }
        }
    });

    // Start or cancel batch
    ui.on_start_or_cancel({
        let state = state.clone();
        let weak = ui.as_weak();
        let notify = notify.clone();
        move || {
            if let Some(ui) = weak.upgrade() {
                let mut s = state.borrow_mut();
                if s.receiver.is_some() {
                    s.cancel.store(true, Ordering::Relaxed);
                    return;
                }
                if s.pending_scan.is_some() || s.missing_folder() {
                    return;
                }
                if s.overwriting() {
                    s.sync_ui(&ui);
                    ui.set_overwrite_confirm_open(true);
                } else {
                    s.start_batch(&ui, notify.clone());
                }
            }
        }
    });

    // Overwrite confirm / cancel
    ui.on_confirm_overwrite({
        let state = state.clone();
        let weak = ui.as_weak();
        let notify = notify.clone();
        move || {
            if let Some(ui) = weak.upgrade() {
                ui.set_overwrite_confirm_open(false);
                let mut s = state.borrow_mut();
                if s.overwriting() {
                    s.start_batch(&ui, notify.clone());
                }
            }
        }
    });

    ui.on_cancel_overwrite({
        let weak = ui.as_weak();
        move || {
            if let Some(ui) = weak.upgrade() {
                ui.set_overwrite_confirm_open(false);
            }
        }
    });

    // Settings dialog callbacks
    ui.on_language_selected({
        let state = state.clone();
        let weak = ui.as_weak();
        move |idx| {
            if let Some(ui) = weak.upgrade() {
                let mut s = state.borrow_mut();
                let next = Language::from_index(idx);
                if s.preferences.language != next {
                    s.preferences.language = next;
                    s.save_preferences();
                    s.sync_ui(&ui);
                    if ui.get_show_progress() {
                        s.update_clock(&ui);
                    }
                }
            }
        }
    });

    ui.on_accent_selected({
        let state = state.clone();
        let weak = ui.as_weak();
        move |idx| {
            if let Some(ui) = weak.upgrade() {
                let mut s = state.borrow_mut();
                s.preferences.accent = idx;
                s.save_preferences();
                s.sync_ui(&ui);
            }
        }
    });

    ui.on_theme_selected({
        let state = state.clone();
        let weak = ui.as_weak();
        move |idx| {
            if let Some(ui) = weak.upgrade() {
                let mut s = state.borrow_mut();
                let next = match idx {
                    1 => ThemePreference::Light,
                    2 => ThemePreference::Dark,
                    _ => ThemePreference::System,
                };
                if s.preferences.theme != next {
                    s.preferences.theme = next;
                    s.save_preferences();
                    s.sync_ui(&ui);
                }
            }
        }
    });

    ui.on_browse_cli({
        let state = state.clone();
        let weak = ui.as_weak();
        let notify = notify.clone();
        move || {
            let Some(ui) = weak.upgrade() else { return };
            let busy = {
                let s = state.borrow();
                s.receiver.is_some() || s.conversion.loading()
            };
            if busy {
                return;
            }
            if let Some(cli) = rfd::FileDialog::new()
                .add_filter("HandBrakeCLI", &["exe"])
                .pick_file()
            {
                let mut s = state.borrow_mut();
                s.preferences.cli = Some(cli.clone());
                s.conversion.load(cli, None, notify.clone());
                s.save_preferences();
                s.sync_ui(&ui);
            }
        }
    });

    ui.on_reload_cli({
        let state = state.clone();
        let weak = ui.as_weak();
        let notify = notify.clone();
        move || {
            if let Some(ui) = weak.upgrade() {
                let mut s = state.borrow_mut();
                if s.receiver.is_some() || s.conversion.loading() {
                    return;
                }
                let saved = s.preferences.cli.clone();
                s.conversion.discover(saved.as_deref(), notify.clone());
                s.sync_ui(&ui);
            }
        }
    });

    ui.on_toggle_save({
        let state = state.clone();
        let weak = ui.as_weak();
        move |enabled| {
            if let Some(ui) = weak.upgrade() {
                let mut s = state.borrow_mut();
                s.settings_error.clear();
                if let Err(error) = s.change_storage(enabled) {
                    s.settings_error = error.to_string();
                }
                s.sync_ui(&ui);
            }
        }
    });

    ui.on_request_remove_settings({
        let state = state.clone();
        let weak = ui.as_weak();
        move || {
            if let Some(ui) = weak.upgrade() {
                let mut s = state.borrow_mut();
                s.confirm_removal = true;
                s.settings_error.clear();
                s.sync_ui(&ui);
            }
        }
    });

    ui.on_confirm_remove_settings({
        let state = state.clone();
        let weak = ui.as_weak();
        move || {
            if let Some(ui) = weak.upgrade() {
                let mut s = state.borrow_mut();
                s.settings_error.clear();
                match s.clear_saved_settings() {
                    Ok(()) => s.confirm_removal = false,
                    Err(error) => s.settings_error = error.to_string(),
                }
                s.sync_ui(&ui);
            }
        }
    });

    ui.on_cancel_remove_settings({
        let state = state.clone();
        let weak = ui.as_weak();
        move || {
            if let Some(ui) = weak.upgrade() {
                let mut s = state.borrow_mut();
                s.confirm_removal = false;
                s.sync_ui(&ui);
            }
        }
    });

    // Video settings dialog callbacks
    ui.on_preset_selected({
        let state = state.clone();
        let weak = ui.as_weak();
        let notify = notify.clone();
        move |idx| {
            if let Some(ui) = weak.upgrade() {
                let mut s = state.borrow_mut();
                let Some(cli) = s.conversion.cli.clone() else {
                    return;
                };
                s.batch_quality_draft = None;
                if idx <= 1 {
                    s.conversion.job = Some(Job {
                        cli,
                        preset: if idx == 0 { Preset::automatic() } else { Preset::original() },
                        options: Options::default(),
                    });
                    s.conversion.error.clear();
                    s.update_plan();
                } else if let Some(name) = s
                    .conversion
                    .catalog
                    .as_ref()
                    .and_then(|c| c.names.get((idx - 2) as usize))
                    .cloned()
                {
                    let current = s
                        .conversion
                        .job
                        .as_ref()
                        .map(|j| j.preset.name.as_str())
                        .unwrap_or("");
                    if current != name {
                        s.conversion.load(cli, Some(name), notify.clone());
                    }
                }
                s.sync_ui(&ui);
            }
        }
    });

    ui.on_batch_format_selected({
        let state = state.clone();
        let weak = ui.as_weak();
        move |idx| {
            if let Some(ui) = weak.upgrade() {
                let mut s = state.borrow_mut();
                let AppState { batch_choices, conversion, .. } = &mut *s;
                if let (Some(choices), Some(job)) = (batch_choices, &mut conversion.job) {
                    if job.preset.automatic && job.options.encoder.is_none() {
                        job.options.format = choices.format_values.get(idx as usize)
                            .filter(|format| *format != &job.preset.format).cloned();
                    } else {
                        choices.select_format(idx as usize, &job.preset.format, &job.preset.encoder, &mut job.options);
                    }
                    s.batch_quality_draft = None;
                    s.update_plan();
                    s.sync_ui(&ui);
                }
            }
        }
    });

    ui.on_batch_encoder_selected({
        let state = state.clone();
        let weak = ui.as_weak();
        move |idx, device| {
            if let Some(ui) = weak.upgrade() {
                let mut s = state.borrow_mut();
                let chosen = s
                    .batch_choices
                    .as_ref()
                    .and_then(|c| c.encoder(idx, device));
                if let (Some(chosen), Some(job)) = (chosen, &mut s.conversion.job) {
                    let default = job.preset.encoder.clone();
                    let next = (!chosen.is_empty() && (job.preset.automatic || chosen != default)).then_some(chosen);
                    if job.options.encoder != next {
                        job.options.encoder = next;
                        job.options.quality = None;
                        job.options.tuning = Default::default();
                        s.batch_quality_draft = None;
                    }
                    s.update_plan();
                    s.sync_ui(&ui);
                }
            }
        }
    });

    ui.on_batch_tuning_selected({
        let state = state.clone();
        let weak = ui.as_weak();
        move |tune, index| {
            let Some(ui) = weak.upgrade() else { return };
            let mut s = state.borrow_mut();
            let AppState { batch_choices, conversion, .. } = &mut *s;
            if let (Some(choices), Some(job)) = (batch_choices, &mut conversion.job) {
                choices.select_tuning(&mut job.options, tune, index);
                s.sync_ui(&ui);
            }
        }
    });

    ui.on_batch_height_selected({
        let state = state.clone();
        let weak = ui.as_weak();
        move |idx| {
            if let Some(ui) = weak.upgrade() {
                let mut s = state.borrow_mut();
                let chosen = s
                    .batch_choices
                    .as_ref()
                    .and_then(|c| c.height_values.get(idx as usize))
                    .copied();
                if let (Some(chosen), Some(job)) = (chosen, &mut s.conversion.job) {
                    let default = job.preset.height;
                    job.options.height = (chosen != default).then_some(chosen);
                    s.update_plan();
                    s.sync_ui(&ui);
                }
            }
        }
    });

    ui.on_batch_fps_selected({
        let state = state.clone();
        let weak = ui.as_weak();
        move |idx| {
            if let Some(ui) = weak.upgrade() {
                let mut s = state.borrow_mut();
                let chosen = s
                    .batch_choices
                    .as_ref()
                    .and_then(|c| c.fps_values.get(idx as usize))
                    .cloned();
                if let (Some(chosen), Some(job)) = (chosen, &mut s.conversion.job) {
                    let default = job.preset.fps.clone();
                    job.options.fps = (chosen != default).then_some(chosen);
                    s.update_plan();
                    s.sync_ui(&ui);
                }
            }
        }
    });

    ui.on_quality_priority_selected({
        let state = state.clone();
        let weak = ui.as_weak();
        move |idx| {
            if let Some(ui) = weak.upgrade() {
                let mut s = state.borrow_mut();
                let Some(&(priority, _)) = priorities(s.preferences.language).get(idx as usize) else { return };
                if let Some(job) = &mut s.conversion.job {
                    if job.preset.automatic && job.preset.priority != priority {
                        job.preset.priority = priority;
                        job.options.quality = None;
                        for video in &mut s.videos {
                            if let Some(preset) = &mut video.detected {
                                preset.priority = priority;
                            }
                        }
                        s.sync_ui(&ui);
                    }
                }
            }
        }
    });

    ui.on_batch_quality_step({
        let state = state.clone();
        let weak = ui.as_weak();
        move |delta| {
            if let Some(ui) = weak.upgrade() {
                let mut s = state.borrow_mut();
                if let Some(job) = &mut s.conversion.job {
                    let base = Job {
                        options: Options::default(),
                        ..job.clone()
                    };
                    step_quality(&base, &mut job.options, delta);
                    s.batch_quality_draft = None;
                    s.update_plan();
                    s.sync_ui(&ui);
                }
            }
        }
    });

    ui.on_batch_quality_edited({
        let state = state.clone();
        let weak = ui.as_weak();
        move |text| {
            if let Some(ui) = weak.upgrade() {
                let mut s = state.borrow_mut();
                let text = text.to_string();
                let lang = s.preferences.language;
                s.batch_quality_draft = Some(text.clone());
                if let Some(job) = &mut s.conversion.job {
                    let encoder = job.encoder().to_owned();
                    if let Some(scale) = quality_scale(&encoder) {
                        if let Some(val) =
                            controls::parse_quality_value(lang, &encoder, &scale, &text)
                        {
                            job.options.quality = Some(val);
                            s.update_plan();
                            s.sync_ui(&ui);
                        }
                    }
                }
            }
        }
    });

    ui.on_batch_quality_reset({
        let state = state.clone();
        let weak = ui.as_weak();
        move || {
            if let Some(ui) = weak.upgrade() {
                let mut s = state.borrow_mut();
                if let Some(job) = &mut s.conversion.job {
                    job.options.quality = None;
                    s.batch_quality_draft = None;
                    s.update_plan();
                    s.sync_ui(&ui);
                }
            }
        }
    });

    ui.on_set_overwrite({
        let state = state.clone();
        let weak = ui.as_weak();
        move |overwrite| {
            if let Some(ui) = weak.upgrade() {
                let mut s = state.borrow_mut();
                if s.overwrite != overwrite {
                    s.overwrite = overwrite;
                    s.scan(&ui, false);
                    s.sync_ui(&ui);
                }
            }
        }
    });

    ui.on_set_naming({
        let state = state.clone();
        let weak = ui.as_weak();
        move |mode| {
            if let Some(ui) = weak.upgrade() {
                let mut s = state.borrow_mut();
                let before_valid = s.preferences.valid();
                let before_suffix = s.preferences.suffix().to_owned();
                let next = match mode {
                    1 => Naming::None,
                    2 => Naming::Custom,
                    _ => Naming::Default,
                };
                if s.preferences.naming != next {
                    s.preferences.naming = next;
                    if s.preferences.valid()
                        && (before_suffix != s.preferences.suffix() || !before_valid)
                    {
                        s.scan(&ui, true);
                    }
                    s.save_preferences();
                    s.sync_ui(&ui);
                }
            }
        }
    });

    ui.on_custom_suffix_edited({
        let state = state.clone();
        let weak = ui.as_weak();
        move |text| {
            if let Some(ui) = weak.upgrade() {
                let mut s = state.borrow_mut();
                let before_valid = s.preferences.valid();
                let before_suffix = s.preferences.suffix().to_owned();
                let text = text.to_string();
                if s.preferences.custom != text {
                    s.preferences.custom = text;
                    if s.preferences.valid()
                        && (before_suffix != s.preferences.suffix() || !before_valid)
                    {
                        s.scan(&ui, true);
                    }
                    s.save_preferences();
                    s.sync_ui(&ui);
                }
            }
        }
    });

    // Individual video dialog callbacks
    ui.on_individual_format_selected({
        let state = state.clone();
        let weak = ui.as_weak();
        move |idx| {
            if let Some(ui) = weak.upgrade() {
                let mut s = state.borrow_mut();
                let AppState { individual_choices, conversion, videos, .. } = &mut *s;
                if let (Some(choices), Some(job), Some(v_idx)) =
                    (individual_choices, &conversion.job, conversion.editing)
                {
                    if let Some(video) = videos.get_mut(v_idx) {
                        let base = video.base_job(job);
                        if job.preset.automatic && job.options.encoder.is_none() && video.options.encoder.is_none() {
                            video.options.format = choices.format_values.get(idx as usize)
                                .filter(|format| format.as_str() != base.format()).cloned();
                        } else {
                            choices.select_format(idx as usize, base.format(), base.encoder(), &mut video.options);
                        }
                        s.individual_quality_draft = None;
                        s.update_plan();
                        s.sync_ui(&ui);
                    }
                }
            }
        }
    });

    ui.on_individual_encoder_selected({
        let state = state.clone();
        let weak = ui.as_weak();
        move |idx, device| {
            if let Some(ui) = weak.upgrade() {
                let mut s = state.borrow_mut();
                let chosen = s
                    .individual_choices
                    .as_ref()
                    .and_then(|c| c.encoder(idx, device));
                let base_enc = s.conversion.job.as_ref().map(|j| j.encoder().to_owned());
                if let (Some(chosen), Some(base_enc), Some(v_idx)) =
                    (chosen, base_enc, s.conversion.editing)
                {
                    if let Some(video) = s.videos.get_mut(v_idx) {
                        let base_enc = video.detected.as_ref().map(|p| p.encoder.as_str()).unwrap_or(&base_enc);
                        let next = (chosen != base_enc).then_some(chosen);
                        if video.options.encoder != next {
                            video.options.encoder = next;
                            video.options.quality = None;
                            video.options.tuning = Default::default();
                            s.individual_quality_draft = None;
                        }
                        s.update_plan();
                        s.sync_ui(&ui);
                    }
                }
            }
        }
    });

    ui.on_individual_tuning_selected({
        let state = state.clone();
        let weak = ui.as_weak();
        move |tune, index| {
            let Some(ui) = weak.upgrade() else { return };
            let mut s = state.borrow_mut();
            let AppState { individual_choices, conversion, videos, .. } = &mut *s;
            if let (Some(choices), Some(video)) = (
                individual_choices, conversion.editing.and_then(|i| videos.get_mut(i)),
            ) {
                choices.select_tuning(&mut video.options, tune, index);
                s.sync_ui(&ui);
            }
        }
    });

    ui.on_individual_height_selected({
        let state = state.clone();
        let weak = ui.as_weak();
        move |idx| {
            if let Some(ui) = weak.upgrade() {
                let mut s = state.borrow_mut();
                let chosen = s
                    .individual_choices
                    .as_ref()
                    .and_then(|c| c.height_values.get(idx as usize))
                    .copied();
                let base_h = s
                    .conversion
                    .job
                    .as_ref()
                    .map(|j| j.options.height.unwrap_or(j.preset.height));
                if let (Some(chosen), Some(base_h), Some(v_idx)) =
                    (chosen, base_h, s.conversion.editing)
                {
                    if let Some(video) = s.videos.get_mut(v_idx) {
                        video.options.height = (chosen != base_h).then_some(chosen);
                        s.update_plan();
                        s.sync_ui(&ui);
                    }
                }
            }
        }
    });

    ui.on_individual_fps_selected({
        let state = state.clone();
        let weak = ui.as_weak();
        move |idx| {
            if let Some(ui) = weak.upgrade() {
                let mut s = state.borrow_mut();
                let chosen = s
                    .individual_choices
                    .as_ref()
                    .and_then(|c| c.fps_values.get(idx as usize))
                    .cloned();
                let base_fps = s.conversion.job.as_ref().map(|j| {
                    j.options
                        .fps
                        .as_deref()
                        .unwrap_or(&j.preset.fps)
                        .to_owned()
                });
                if let (Some(chosen), Some(base_fps), Some(v_idx)) =
                    (chosen, base_fps, s.conversion.editing)
                {
                    if let Some(video) = s.videos.get_mut(v_idx) {
                        video.options.fps = (chosen != base_fps).then_some(chosen);
                        s.update_plan();
                        s.sync_ui(&ui);
                    }
                }
            }
        }
    });

    ui.on_individual_quality_step({
        let state = state.clone();
        let weak = ui.as_weak();
        move |delta| {
            if let Some(ui) = weak.upgrade() {
                let mut s = state.borrow_mut();
                let base = s.conversion.job.clone();
                if let (Some(base), Some(v_idx)) = (base, s.conversion.editing) {
                    if let Some(video) = s.videos.get_mut(v_idx) {
                        step_quality(&video.base_job(&base), &mut video.options, delta);
                        s.individual_quality_draft = None;
                        s.update_plan();
                        s.sync_ui(&ui);
                    }
                }
            }
        }
    });

    ui.on_individual_quality_edited({
        let state = state.clone();
        let weak = ui.as_weak();
        move |text| {
            if let Some(ui) = weak.upgrade() {
                let mut s = state.borrow_mut();
                let text = text.to_string();
                let lang = s.preferences.language;
                let base = s.conversion.job.clone();
                s.individual_quality_draft = Some(text.clone());
                if let (Some(base), Some(v_idx)) = (base, s.conversion.editing) {
                    if let Some(video) = s.videos.get_mut(v_idx) {
                        let effective = video.settings(&base);
                        let encoder = effective.encoder().to_owned();
                        if let Some(scale) = quality_scale(&encoder) {
                            if let Some(val) =
                                controls::parse_quality_value(lang, &encoder, &scale, &text)
                            {
                                video.options.quality = Some(val);
                                s.update_plan();
                                s.sync_ui(&ui);
                            }
                        }
                    }
                }
            }
        }
    });

    ui.on_individual_quality_reset({
        let state = state.clone();
        let weak = ui.as_weak();
        move || {
            if let Some(ui) = weak.upgrade() {
                let mut s = state.borrow_mut();
                if let Some(v_idx) = s.conversion.editing {
                    if let Some(video) = s.videos.get_mut(v_idx) {
                        video.options.quality = None;
                        s.individual_quality_draft = None;
                        s.update_plan();
                        s.sync_ui(&ui);
                    }
                }
            }
        }
    });

    ui.on_individual_reset_all({
        let state = state.clone();
        let weak = ui.as_weak();
        move || {
            if let Some(ui) = weak.upgrade() {
                let mut s = state.borrow_mut();
                if let Some(v_idx) = s.conversion.editing {
                    if let Some(video) = s.videos.get_mut(v_idx) {
                        video.options = Options::default();
                        s.individual_quality_draft = None;
                        s.update_plan();
                        s.sync_ui(&ui);
                    }
                }
            }
        }
    });

    ui.on_close_individual({
        let state = state.clone();
        let weak = ui.as_weak();
        move || {
            if let Some(ui) = weak.upgrade() {
                let mut s = state.borrow_mut();
                s.conversion.editing = None;
                s.individual_quality_draft = None;
                s.update_plan();
                s.sync_ui(&ui);
            }
        }
    });

    // Apply Windows title bar theme once the native HWND is created
    #[cfg(windows)]
    {
        let weak = ui.as_weak();
        slint::Timer::single_shot(Duration::from_millis(40), move || {
            if let Some(ui) = weak.upgrade() {
                let dark = ui.global::<Palette>().get_background().color().red() < 128;
                ui.global::<Theme>().set_dark(dark);
                update_caption(&ui, dark);
            }
        });
    }

    let clock = slint::Timer::default();
    let weak = ui.as_weak();
    clock.start(slint::TimerMode::Repeated, Duration::from_secs(1), move || {
        if let Some(ui) = weak.upgrade() {
            let mut state = state.borrow_mut();
            if state.timeline.started.is_some() {
                state.poll(&ui, true);
            }
        }
    });
    ui.run()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn naming_and_language_preferences() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let paths = ["a", "b", "c"].map(|name| root.path().join(name));
        for path in &paths {
            std::fs::create_dir(path)?;
        }
        for path in &paths[..2] {
            std::fs::write(path.join("clip.mp4"), b"")?;
        }
        std::fs::write(paths[2].join("clip_compressed.mp4"), b"")?;
        let mut prefs = Preferences::default();
        assert!(batch::scan(&paths, prefs.suffix(), false)?[0].status == Status::Existing);
        prefs.naming = Naming::Custom;
        prefs.custom = "_壓縮版".into();
        prefs.language = Language::English;
        prefs.theme = ThemePreference::Dark;
        prefs.accent = 2;
        let file = root.path().join("preferences.txt");
        prefs.save(&file)?;
        assert!(Preferences::load(&file) == prefs);
        let v = &batch::scan(&paths, prefs.suffix(), false)?[0];
        assert!(v.selected && v.destination.ends_with("clip_壓縮版.mp4"));
        prefs.naming = Naming::None;
        assert!(batch::scan(&paths, prefs.suffix(), false)?[0]
            .destination
            .ends_with("clip.mp4"));
        assert!(batch::scan(&paths, "/wrong", false).is_err());
        Ok(())
    }

    #[test]
    fn automatic_quality_respects_resolution_scale_and_manual_override() {
        let mut job = Job {
            cli: PathBuf::new(),
            preset: Preset::automatic(),
            options: Options::default(),
        };
        assert_eq!(job.quality(), Some(18.));
        job.preset.automatic_resolution = Some(2160);
        job.preset.encoder = "qsv_h265_10bit".into();
        assert_eq!(job.quality(), Some(24.));
        for (index, (priority, _)) in priorities(Language::Chinese).into_iter().enumerate() {
            assert_eq!(priority as usize, index);
            job.preset.priority = priority;
            assert_eq!(job.quality(), Some(30. - 2. * index as f32));
        }
        job.preset.priority = QualityPriority::Size;
        job.preset.automatic_resolution = Some(1080);
        assert_eq!(job.quality(), Some(23.));
        job.options.encoder = Some("mf_h265".into());
        assert_eq!(job.quality(), Some(24.));
        job.preset.priority = QualityPriority::Quality;
        assert_eq!(job.quality(), Some(28.));
        job.options.encoder = Some("qsv_vp9".into());
        assert_eq!(job.quality(), Some(116.));
        job.options.encoder = Some("mpeg4".into());
        assert_eq!(job.quality(), Some(1.));
        job.options.quality = Some(18.);
        assert_eq!(job.quality(), Some(18.));
    }

    #[test]
    fn automatic_encoder_preserves_depth_and_prefers_hardware() {
        let mut catalog = handbrake::Catalog {
            version: String::new(),
            names: vec![],
            discrete_intel: false,
            integrated_amd: false,
            formats: vec!["av_mp4".into()],
            encoders: ["x265_10bit", "qsv_h265_10bit", "nvenc_h265"].map(String::from).to_vec(),
        };
        let source = mp4::VideoInfo {
            codec: "H.265".into(), depth: Some(10), width: 3840, height: 2160, fps: Some(60.),
            capture: Default::default(),
        };
        assert_eq!(automatic_encoder(&catalog, Some(&source), "av_mp4"), Some("qsv_h265_10bit"));
        catalog.encoders.push("nvenc_h265_10bit".into());
        assert_eq!(automatic_encoder(&catalog, Some(&source), "av_mp4"), Some("nvenc_h265_10bit"));
        catalog.encoders.truncate(1);
        assert_eq!(automatic_encoder(&catalog, Some(&source), "av_mp4"), Some("x265_10bit"));
    }

    #[test]
    fn size_unit_boundaries() {
        assert_eq!(format_size(Some(999_000)), "999.00 KB");
        assert_eq!(format_size(Some(1_000_000)), "1.00 MB");
        assert_eq!(format_size(Some(1_024_000_000)), "1024.00 MB");
        assert_eq!(format_size(Some(1_024_000_001)), "1.00 GB");
    }

    #[test]
    fn duration_and_selection_summary_formatting() {
        assert_eq!(format_duration(None), "—");
        assert_eq!(format_duration(Some(65.2)), "01:05");
        assert_eq!(format_duration(Some(3661.0)), "1:01:01");

        let mut state = AppState::new();
        state.preferences.language = Language::Chinese;
        state.videos = vec![
            Video {
                original: PathBuf::from("a.mp4"),
                compressed: PathBuf::from("a.mp4"),
                destination: PathBuf::from("a_out.mp4"),
                source_size: Some(1_000_000),
                size: 0,
                detected: None,
                info: None,
                duration: Some(90.0),
                status: Status::Ready,
                selected: true,
                error: String::new(),
                options: Options::default(),
                report: String::new(),
            },
            Video {
                original: PathBuf::from("b.mp4"),
                compressed: PathBuf::from("b.mp4"),
                destination: PathBuf::from("b_out.mp4"),
                source_size: Some(2_000_000),
                size: 0,
                detected: None,
                info: None,
                duration: Some(150.0),
                status: Status::Ready,
                selected: true,
                error: String::new(),
                options: Options::default(),
                report: String::new(),
            },
        ];
        assert_eq!(state.selection_summary_text(), "已選 2 支  ·  總時長 04:00");
        state.preferences.language = Language::English;
        assert_eq!(state.selection_summary_text(), "Selected 2  ·  Total 04:00");
    }

    #[test]
    fn batch_overrides_follow_only_unchanged_fields() -> anyhow::Result<()> {
        let folder = tempfile::tempdir()?;
        let paths = [
            folder.path().join("in"),
            PathBuf::new(),
            folder.path().join("out"),
        ];
        std::fs::create_dir(&paths[0])?;
        std::fs::create_dir(&paths[2])?;
        for name in ["A.mp4", "B.mp4"] {
            std::fs::write(paths[0].join(name), b"")?;
        }
        let mut videos = batch::originals(&paths, "_compressed")?;
        let catalog = handbrake::Catalog {
            version: "test".into(),
            names: vec![],
            discrete_intel: false,
            integrated_amd: false,
            encoders: vec!["x264".into()],
            formats: vec!["av_mp4".into(), "av_mkv".into()],
        };
        let mut job = handbrake::Job {
            cli: PathBuf::new(),
            preset: handbrake::Preset {
                priority: QualityPriority::Balanced,
                automatic: false,
                automatic_resolution: None,
                name: "Fast 1080p30".into(),
                encoder: "x264".into(),
                format: "av_mp4".into(),
                height: 1080,
                fps: "30".into(),
                quality: 22.,
                encoder_preset: None,
                encoder_tune: None,
            },
            options: Default::default(),
        };
        let mut devices = catalog;
        devices.encoders.extend(["qsv_h264".into(), "nvenc_h265".into()]);
        let (_, choices) = build_editor(Language::Chinese, &devices, &job, &job.options, None);
        assert_eq!(choices.encoder_values, ["x264"]);
        assert_eq!(choices.device_defaults, ["x264", "qsv_h264", "nvenc_h265"]);
        job.options.encoder = choices.encoder(1, true);
        let (_, choices) = build_editor(Language::Chinese, &devices, &job, &job.options, None);
        assert_eq!(choices.encoder_values, ["qsv_h264"]);
        job.options.encoder = Some("vce_h264".into());
        let (data, choices) = build_editor(Language::Chinese, &devices, &job, &job.options, None);
        assert_eq!(data.device_index, -1);
        assert!(choices.encoder_values.is_empty());
        job.options.encoder = None;
        let catalog = devices;
        videos[0].options.height = Some(2160);
        videos[1].options.format = Some("av_mkv".into());
        job.options.fps = Some("60".into());
        batch::plan(&mut videos, &job, &catalog);
        assert!(videos[0].destination.ends_with("A_compressed.mp4"));
        assert!(videos[1].destination.ends_with("B_compressed.mkv"));
        let effective = job.options.overlay(&videos[0].options);
        assert_eq!(effective.height, Some(2160));
        assert_eq!(effective.fps.as_deref(), Some("60"));
        assert!(videos.iter().all(|v| v.selected));
        std::fs::write(&videos[1].destination, b"existing")?;
        batch::plan(&mut videos, &job, &catalog);
        assert!(videos[1].status == Status::Existing && !videos[1].selected);
        Ok(())
    }
}
