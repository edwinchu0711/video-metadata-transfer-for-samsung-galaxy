use crate::{
    handbrake::{self, quality_scale, Catalog, Job, Options, Preset, Quality},
    preferences::Language,
};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::mpsc,
};

pub const HEIGHTS: [u32; 8] = [0, 480, 576, 720, 1080, 1440, 2160, 4320];
pub const FPS_RATES: [&str; 11] = [
    "23.976", "24", "25", "29.97", "30", "48", "50", "59.94", "60", "90", "120",
];

#[derive(Default)]
pub struct Conversion {
    pub cli: Option<PathBuf>,
    pub catalog: Option<Catalog>,
    pub job: Option<Job>,
    pub editing: Option<usize>,
    pub error: String,
    pub pending_preset: Option<String>,
    pending: Option<mpsc::Receiver<anyhow::Result<(Option<Catalog>, Job)>>>,
    encoder_choices: HashMap<String, Option<handbrake::EncoderChoices>>,
    pending_choices: Option<mpsc::Receiver<(String, Option<handbrake::EncoderChoices>)>>,
}

impl Conversion {
    pub fn discover(&mut self, saved: Option<&Path>, notify: impl Fn() + Send + 'static) {
        self.error = match handbrake::discover(saved) {
            Ok(Some(cli)) => {
                self.load(cli, None, notify);
                return;
            }
            Ok(None) => "找不到 HandBrakeCLI.exe，請指定位置。".into(),
            Err(error) => error.to_string(),
        };
        self.cli = None;
        self.job = None;
        self.catalog = None;
    }

    pub fn load(&mut self, cli: PathBuf, name: Option<String>, notify: impl Fn() + Send + 'static) {
        self.pending_preset = name.clone();
        let refresh = name.is_none();
        let previous = self.job.take().filter(|_| refresh);
        if refresh {
            self.catalog = None;
            self.encoder_choices.clear();
            self.pending_choices = None;
        }
        self.cli = Some(cli.clone());
        self.error.clear();
        let (tx, rx) = mpsc::channel();
        self.pending = Some(rx);
        std::thread::spawn(move || {
            let result = (|| {
                let catalog = if name.is_none() {
                    Some(Catalog::load(&cli)?)
                } else {
                    None
                };
                let preset = match name.as_deref() {
                    Some(name) if !name.is_empty() => Preset::load(&cli, name)?,
                    _ => Preset::automatic(),
                };
                let mut job = Job {
                    cli,
                    preset,
                    options: Options::default(),
                };
                if let (Some(old), Some(catalog)) = (previous, &catalog) {
                    if old.preset.name.is_empty() || catalog.names.contains(&old.preset.name) {
                        job.preset = old.preset;
                        job.options = old.options;
                    }
                }
                Ok((catalog, job))
            })();
            let _ = tx.send(result);
            notify();
        });
    }

    pub fn loading(&self) -> bool {
        self.pending.is_some()
    }

    pub fn encoder_choices(
        &mut self,
        encoder: &str,
        notify: impl Fn() + Send + 'static,
    ) -> Option<&Option<handbrake::EncoderChoices>> {
        if !self.encoder_choices.contains_key(encoder) && self.pending_choices.is_none() {
            let cli = self.cli.clone()?;
            let encoder = encoder.to_owned();
            let (tx, rx) = mpsc::channel();
            self.pending_choices = Some(rx);
            std::thread::spawn(move || {
                let choices = handbrake::EncoderChoices::load(&cli, &encoder).ok();
                if tx.send((encoder, choices)).is_ok() {
                    notify();
                }
            });
        }
        self.encoder_choices.get(encoder)
    }

    pub fn poll_choices(&mut self) -> bool {
        let Some(rx) = &self.pending_choices else { return false };
        match rx.try_recv() {
            Ok((encoder, choices)) => {
                self.encoder_choices.insert(encoder, choices);
            }
            Err(mpsc::TryRecvError::Empty) => return false,
            Err(mpsc::TryRecvError::Disconnected) => {}
        }
        self.pending_choices = None;
        true
    }

    pub fn poll(&mut self) -> bool {
        let Some(rx) = &self.pending else {
            return false;
        };
        let result = match rx.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return false,
            Err(mpsc::TryRecvError::Disconnected) => Err(anyhow::anyhow!("HandBrakeCLI")),
        };
        self.pending = None;
        self.pending_preset = None;
        match result {
            Ok((catalog, job)) => {
                if let Some(catalog) = catalog {
                    self.catalog = Some(catalog);
                }
                self.job = Some(job);
            }
            Err(error) => self.error = error.to_string(),
        }
        true
    }
}

pub fn format_label(f: &str) -> String {
    f.trim_start_matches("av_").to_uppercase()
}

pub fn resolution(lang: Language, height: u32) -> String {
    if height == 0 {
        lang.text("原始", "Source").into()
    } else {
        format!("{height}p")
    }
}

pub fn rate<'a>(lang: Language, fps: &'a str) -> &'a str {
    if fps == "auto" {
        lang.text("原始", "Source")
    } else {
        fps
    }
}

pub fn quality_text(lang: Language, encoder: &str, quality: f32) -> String {
    if encoder == "x264" && quality == 0. {
        lang.text("無損", "Lossless").into()
    } else {
        format!("{quality}")
    }
}

pub fn quality_precision(scale: &Quality) -> usize {
    if scale.step == 1. {
        0
    } else if scale.step == 0.1 {
        1
    } else {
        2
    }
}

pub fn format_quality_value(lang: Language, encoder: &str, scale: &Quality, value: f32) -> String {
    if encoder == "x264" && value == 0. {
        lang.text("無損", "Lossless").to_owned()
    } else {
        let precision = quality_precision(scale);
        format!("{value:.precision$}")
    }
}

pub fn parse_quality_value(
    lang: Language,
    encoder: &str,
    scale: &Quality,
    text: &str,
) -> Option<f32> {
    let trimmed = text.trim();
    let raw = if encoder == "x264" && (trimmed == "無損" || trimmed.eq_ignore_ascii_case("lossless"))
    {
        0.0
    } else {
        trimmed.parse::<f32>().ok()?
    };
    if !raw.is_finite() {
        return None;
    }
    let clamped = raw.clamp(*scale.range.start(), *scale.range.end());
    let stepped = (clamped / scale.step).round() * scale.step;
    let _ = lang;
    Some(stepped.clamp(*scale.range.start(), *scale.range.end()))
}

pub fn fixed_quality(lang: Language, encoder: &str) -> &'static str {
    match encoder {
        "ffv1" => lang.text("無損", "Lossless"),
        "ff_prores" | "vt_prores" | "dnxhr" | "dnxhr_10bit" => {
            lang.text("依編碼預設", "Encoder preset")
        }
        _ => lang.text("自動", "Auto"),
    }
}

pub fn job_quality(job: &Job, lang: Language) -> String {
    match (quality_scale(job.encoder()), job.quality()) {
        (Some(scale), Some(value)) => format!(
            "{} {}",
            scale.label,
            quality_text(lang, job.encoder(), value)
        ),
        _ => fixed_quality(lang, job.encoder()).into(),
    }
}

pub fn summary(job: &Job, lang: Language) -> String {
    let preset = if job.preset.automatic {
        lang.text("系統偵測", "System detection")
    } else if job.preset.name.is_empty() {
        lang.text("原始設定", "Original settings")
    } else {
        &job.preset.name
    };
    let height = resolution(lang, job.options.height.unwrap_or(job.preset.height));
    let fps = rate(lang, job.options.fps.as_deref().unwrap_or(&job.preset.fps));
    let quality = job_quality(job, lang);
    format!(
        "{preset}  ·  {}  ·  {}  ·  {} {height}  ·  {} {fps}  ·  {quality}",
        job.extension().to_uppercase(),
        encoder_summary(job),
        lang.text("解析度", "Size"),
        lang.text("幀率", "FPS")
    )
}

pub fn encoder_summary(job: &Job) -> String {
    let mut summary = job.encoder().to_owned();
    if let Some(tuning) = job.tuning() {
        if let Some(preset) = &tuning.preset {
            summary.push_str(&format!("  ·  Preset {preset}"));
        }
        if let Some(tune) = &tuning.tune {
            summary.push_str(&format!("  ·  Tune {tune}"));
        }
    }
    summary
}

pub fn preset_help(lang: Language, encoder: &str) -> String {
    let intro = lang.text(
        "Encoder Preset 決定編碼器花多少時間分析畫面，會影響速度、細節和檔案大小。先固定畫質數值，再用同一段影片比較不同預設。",
        "Encoder Preset controls how much time the encoder spends analyzing frames. It affects speed, detail and size. Keep the quality value fixed and compare the same clip.",
    );
    let advice = match backend(encoder) {
        "Intel QSV" => lang.text(
            "Speed 適合快速預覽。Balanced 適合日常批次轉檔。想保留食物紋理、毛髮或細小文字，先試 Quality，並比較轉檔時間和成品大小。",
            "Use Speed for previews and Balanced for everyday batches. Try Quality for food textures, hair or fine text. Compare the encoding time and output size.",
        ),
        "x264" | "x265" => lang.text(
            "Medium 適合作為起點。Fast 或 Faster 可以縮短等待時間。Slow 會花更多時間分析畫面，通常能改善壓縮效率。4K 影片建議先試轉一小段。",
            "Start with Medium. Fast or Faster saves time. Slow spends more time analyzing frames and usually improves compression efficiency. Test a short clip first for 4K.",
        ),
        "SVT" => lang.text(
            "數字越小，編碼通常越慢，壓縮效率越高。系統偵測使用 4，趕時間時可改為 6 或更大的數字。",
            "Lower numbers usually take longer and improve compression efficiency. System detection uses 4. Try 6 or higher for faster encoding.",
        ),
        _ => lang.text(
            "先使用預設值。若有 Speed、Fast 或 Performance，適合快速轉檔。若有 Quality 或 Slow，可用來比較細節與檔案大小。剪輯格式請依剪輯軟體支援的等級選擇。",
            "Start with the default. Speed, Fast or Performance favors throughput. Try Quality or Slow to compare detail and size. For editing codecs, choose a profile supported by your editor.",
        ),
    };
    format!("{intro}\n\n{advice}")
}

pub fn tune_help(lang: Language, encoder: &str) -> String {
    let intro = lang.text(
        "Encoder Tune 會依素材特性改變編碼策略。一般手機影片、食物和人物先選 None，或沿用預設。只有編碼器支援的選項才會出現在清單中。",
        "Encoder Tune adapts encoding to the footage. Start with None or the default for phone videos, food and portraits. Only supported options appear in the list.",
    );
    let advice = match backend(encoder) {
        "x264" | "x265" => lang.text(
            "Grain 適合保留原片中可見的顆粒，可能增加檔案大小。Animation 適合線條清楚、色塊平整的動畫。Film 適合實拍電影。Stillimage 適合靜態圖像。\n\nPSNR 和 SSIM 用於指標測試。Zerolatency 適合低延遲串流。Fastdecode 可降低播放時的解碼負擔。這些選項依編碼器而異。",
            "Grain preserves visible grain and may increase size. Animation suits flat colors and line art. Film suits live action. Stillimage is for still images.\n\nPSNR and SSIM are for benchmarks. Zerolatency suits live streaming. Fastdecode reduces playback decoding work. Availability varies by encoder.",
        ),
        "SVT" => lang.text(
            "日常觀賞可選 VQ。PSNR 和 SSIM 適合以量測指標比較編碼效果。若不確定，保留預設值。",
            "Use VQ for everyday viewing. PSNR and SSIM target measurable metrics. Keep the default if unsure.",
        ),
        _ => lang.text(
            "如果清單只有 None，這個編碼器沒有其他微調模式。想比較食物或細小紋理的保留程度，可先調整編碼預設，再比較同一畫面的細節。",
            "If only None is available, this encoder offers no additional tuning modes. For food or fine textures, try changing Encoder Preset and compare the same frame.",
        ),
    };
    format!("{intro}\n\n{advice}")
}

// HandBrake libhb/common.c: current video encoders, excluding legacy aliases.
const VIDEO_ENCODERS: &[&str] = &[
    "svt_av1", "svt_av1_10bit", "qsv_av1", "qsv_av1_10bit",
    "nvenc_av1", "nvenc_av1_10bit", "vce_av1", "vce_av1_10bit",
    "mf_av1", "vaapi_av1", "ffv1", "x264",
    "x264_10bit", "qsv_h264", "vce_h264", "nvenc_h264",
    "vaapi_h264", "nvenc_h264_10bit", "mf_h264", "vt_h264",
    "x265", "x265_10bit", "x265_12bit", "x265_16bit",
    "qsv_h265", "qsv_h265_10bit", "vce_h265", "vce_h265_10bit",
    "nvenc_h265", "vaapi_hevc", "nvenc_h265_10bit", "mf_h265",
    "vt_h265", "vt_h265_10bit", "mpeg4", "mpeg2",
    "VP8", "vaapi_VP8", "VP9", "vaapi_VP9",
    "VP9_10bit", "qsv_vp9", "qsv_vp9_10bit", "dnxhr",
    "dnxhr_10bit", "ff_prores", "vt_prores", "theora",
];

pub fn codec(name: &str) -> &'static str {
    let name = name.to_ascii_lowercase();
    if name.contains("av1") { "AV1" }
    else if name.contains("h264") || name.starts_with("x264") { "H.264" }
    else if name.contains("h265") || name.contains("hevc") || name.starts_with("x265") { "H.265" }
    else if name.contains("vp9") { "VP9" }
    else if name.contains("vp8") { "VP8" }
    else if name.starts_with("dnxhr") { "DNxHR" }
    else if name.contains("prores") { "ProRes" }
    else if name == "mpeg4" { "MPEG-4" }
    else if name == "mpeg2" { "MPEG-2" }
    else if name == "ffv1" { "FFV1" }
    else if name == "theora" { "Theora" }
    else { "" }
}

fn backend(name: &str) -> &'static str {
    match name.split('_').next().unwrap_or_default() {
        "x264" => "x264",
        "x265" => "x265",
        "svt" => "SVT",
        "qsv" => "Intel QSV",
        "nvenc" => "NVIDIA NVENC",
        "vce" => "AMD VCE",
        "mf" => "Media Foundation",
        "vt" => "VideoToolbox",
        "vaapi" => "VA-API",
        _ => "FFmpeg",
    }
}

pub fn encoder_title(name: &str) -> String {
    let codec = codec(name);
    if codec.is_empty() {
        return name.to_owned();
    }
    let depth = if name.ends_with("_10bit") { " 10-bit" }
        else if name.ends_with("_12bit") { " 12-bit" }
        else if name.ends_with("_16bit") { " 16-bit" }
        else { "" };
    format!("{codec}{depth} · {}", backend(name))
}

fn encoder_description(lang: Language, name: &str) -> String {
    let t = |zh, en| lang.text(zh, en);
    let purpose = match codec(name) {
        "H.264" => t("適合分享、手機播放和較舊的電視。一般 8 位元版本相容性最廣。若想在相近畫質下節省空間，可比較 H.265。", "Good for sharing, phones and older TVs. Standard 8-bit H.264 has wide playback support. Compare H.265 for smaller files at similar quality."),
        "H.265" => t("也稱 HEVC。適合 4K 與長片，通常比 H.264 更省空間。播放裝置需要 HEVC 解碼能力，舊播放器可能無法開啟。", "Also called HEVC. Useful for 4K and long videos, often smaller than H.264. Older players may lack HEVC decoding."),
        "AV1" => t("適合網路串流和高解析度影片，壓縮效率高。舊手機與電視可能無法流暢播放。使用 CPU 編碼時通常需要較長時間。", "Efficient for streaming and high-resolution video. Older phones and TVs may struggle with playback. CPU encoding can take longer."),
        "VP9" => t("適合 WebM 網頁影片與高解析度串流。比 VP8 更省空間，但部分剪輯軟體和舊裝置支援有限。", "Good for WebM and high-resolution streaming. More efficient than VP8, with limited support in some editors and older devices."),
        "VP8" => t("適合需要舊版 WebM 相容性的網頁影片。通常比 VP9 或 AV1 佔用更多空間。", "For legacy WebM playback. Usually needs more space than VP9 or AV1."),
        "MPEG-4" => t("MPEG-4 Part 2 適合舊型播放器。相同畫質通常比 H.264 大。請先確認裝置是否需要此格式。", "MPEG-4 Part 2 is for legacy players. Usually larger than H.264 at similar quality. Check the device requirements first."),
        "MPEG-2" => t("適合舊式電視和 DVD 製作流程。壓縮效率低，檔案通常較大。製作 DVD 還需要符合光碟規格的解析度、幀率與封裝。", "Useful for legacy TV and DVD workflows. Files tend to be large. DVD authoring also requires compliant resolution, frame rate and packaging."),
        "Theora" => t("適合需要 Theora 的舊式開源播放環境。現代裝置支援較少，通常需要比 VP9 更高的位元率。", "For legacy open-source playback systems. Modern device support is limited and bitrate needs are usually higher than VP9."),
        "FFV1" => t("適合無損典藏與保存解碼後的影格。檔案很大，建議使用 MKV。若套用縮放、濾鏡或色彩轉換，輸出畫面仍可能改變。", "Lossless storage of decoded frames for archiving. Files are large and MKV is preferred. Scaling, filters or color conversion can still change the image."),
        "DNxHR" => t("適合剪輯和交換素材。每個影格獨立編碼，便於時間軸拖曳，檔案通常很大。請依剪輯軟體選擇 LB、SQ、HQ 或 HQX 等級。", "For editing and exchanging footage. Independent frames make scrubbing easier at the cost of large files. Match LB, SQ, HQ or HQX to your editor."),
        "ProRes" => t("適合剪輯、調色與交付母片。逐格編碼有利於剪輯，檔案通常很大。依工作流程選擇 Proxy、LT、422 或 HQ 等級。", "For editing, grading and masters. Intra-frame encoding helps editing but produces large files. Choose Proxy, LT, 422 or HQ for your workflow."),
        _ => t("此版本的 HandBrake 提供了額外編碼器，請查閱該版本的使用說明。", "See the installed HandBrake version's documentation for this encoder."),
    };
    let hardware = match backend(name) {
        "x264" => t("x264 使用 CPU，適合需要廣泛相容性的日常轉檔。較慢的速度預設通常能改善壓縮效率。", "x264 uses the CPU. Slower presets usually improve compression efficiency."),
        "x265" => t("x265 使用 CPU，適合重視壓縮效率的長片。比 x264 更耗時，較慢的速度預設會延長等待時間。", "x265 uses the CPU for efficient compression. It tends to take longer than x264, especially with slower presets."),
        "SVT" => t("SVT-AV1 使用多核心 CPU。適合離線壓縮，較快的速度預設可縮短等待時間，通常會犧牲部分壓縮效率。", "SVT-AV1 uses multiple CPU cores. Faster presets reduce waiting time at some cost to compression efficiency."),
        "Intel QSV" => t("使用 Intel Quick Sync 硬體編碼，適合快速批次處理。內顯和 Arc 獨顯都可能支援，實際裝置由驅動程式和 HandBrake 決定。", "Intel Quick Sync accelerates batch encoding. Integrated graphics and discrete Arc GPUs can both support it. The driver and HandBrake select the device."),
        "NVIDIA NVENC" => t("使用 NVIDIA 顯卡的專用編碼器，適合快速轉檔。可用格式與位元深度取決於顯卡世代及驅動程式。", "Uses dedicated NVIDIA video hardware for speed. Codec and bit-depth support depend on GPU generation and driver."),
        "AMD VCE" => t("使用 AMD 的 VCE 或 VCN 影音硬體。適合快速處理，支援項目取決於 Radeon 型號和驅動程式。", "Uses AMD VCE or VCN hardware for fast encoding. Support depends on the Radeon model and driver."),
        "Media Foundation" => t("透過 Windows Media Foundation 使用系統提供的編碼器。實際硬體與可用設定由 Windows 和驅動程式決定。", "Uses a Windows Media Foundation encoder. Windows and the driver determine hardware and available controls."),
        "VideoToolbox" => t("透過 macOS 的 VideoToolbox 編碼。支援能力取決於 Mac 型號與系統版本。", "Uses macOS VideoToolbox. Capabilities depend on the Mac model and operating system."),
        "VA-API" => t("透過 Linux VA-API 使用顯卡影音引擎。可用功能取決於顯卡、驅動程式和裝置權限。", "Uses Linux VA-API video acceleration. Features depend on GPU, driver and device permissions."),
        _ => t("使用 CPU 軟體編碼。編碼速度受處理器、解析度和預設速度影響。", "CPU software encoding. Speed depends on the processor, resolution and speed preset."),
    };
    let depth = if name.ends_with("_10bit") {
        t("10 位元可減少漸層色帶，適合高色深來源。請確認播放器支援。高色深本身不會把 SDR 變成 HDR。", "10-bit can reduce banding for high-depth sources. Check playback support. Higher depth alone does not turn SDR into HDR.")
    } else if name.ends_with("_12bit") || name.ends_with("_16bit") {
        t("高色深版本適合專業處理。一般手機和電視的支援有限，請先確認接收端能解碼。", "High bit depth is for specialist workflows. Check decoding support on the target device.")
    } else { "" };
    let formats = ["av_mp4", "av_mkv", "av_mov", "av_webm"].into_iter()
        .filter(|format| crate::handbrake::supports_format(name, format))
        .map(format_label).collect::<Vec<_>>().join(" / ");
    let quality = quality_scale(name);
    let help = quality_help(lang, name, quality.as_ref());
    format!("{}  ·  {} {}\n\n{purpose}\n\n{hardware}\n{depth}\n\n{help}", name, t("支援格式", "Containers"), formats)
}

pub fn encoder_guide(lang: Language, catalog: &Catalog, current: &str, format: &str) -> (Vec<String>, Vec<String>, i32) {
    let mut names = VIDEO_ENCODERS.to_vec();
    for name in &catalog.encoders {
        if !names.contains(&name.as_str()) {
            names.push(name);
        }
    }
    names.sort_by_key(|name| {
        if !catalog.encoders.iter().any(|entry| entry == name) {
            2
        } else if !crate::handbrake::supports_format(name, format) {
            1
        } else {
            0
        }
    });
    let mut titles = Vec::new();
    let mut details = Vec::new();
    let mut selected = 0;
    for (index, name) in names.iter().enumerate() {
        if *name == current {
            selected = index as i32;
        }
        let available = catalog.encoders.iter().any(|entry| entry == name);
        let status = if !available {
            lang.text("未提供", "Unavailable")
        } else if !crate::handbrake::supports_format(name, format) {
            lang.text("需切換格式", "Change format")
        } else {
            lang.text("可用", "Available")
        };
        titles.push(format!("{}  ·  {status}", encoder_title(name)));
        details.push(encoder_description(lang, name));
    }
    (titles, details, selected)
}

pub fn quality_help(lang: Language, encoder: &str, scale: Option<&Quality>) -> String {
    let t = |zh, en| lang.text(zh, en);
    let Some(scale) = scale else {
        return match encoder {
            "ffv1" => t("FFV1 使用無損編碼，沒有數字畫質設定。", "FFV1 is lossless and has no numeric quality control."),
            "ff_prores" | "vt_prores" | "dnxhr" | "dnxhr_10bit" => t("畫質由編碼等級決定。請選擇對應的 Production 預設，例如 ProRes 422 HQ 或 DNxHR HQX。", "Quality depends on the encoder profile. Choose a matching Production preset such as ProRes 422 HQ or DNxHR HQX."),
            _ => t("此編碼器使用 HandBrake 的預設畫質。", "This encoder uses HandBrake's default quality."),
        }.into();
    };
    let direction = if scale.higher_is_better {
        t(
            "數字越大，畫質越高，檔案通常也越大。",
            "Higher values improve quality and usually increase file size.",
        )
    } else {
        t(
            "數字越小，畫質越高，檔案通常也越大。",
            "Lower values improve quality and usually increase file size.",
        )
    };
    let advice = if encoder.starts_with('x') {
        t(
            "480p／576p 建議 18～22，720p 建議 19～23。\n1080p 建議 20～24，4K 建議 22～28。",
            "Try 18–22 for 480p/576p, 19–23 for 720p,\n20–24 for 1080p or 22–28 for 4K.",
        )
    } else if encoder.starts_with("svt_") {
        t(
            "480p／576p 建議 22～32，720p／1080p 建議 25～35，4K 建議 25～40。",
            "Try 22–32 for 480p/576p, 25–35 for 720p/1080p or 25–40 for 4K.",
        )
    } else if encoder.starts_with("qsv_vp9") {
        t(
            "VP9 QSV 1080p 內建預設使用 124。\n想保留更多細節可試 120，想縮小檔案可試 128。",
            "The VP9 QSV 1080p preset uses 124.\nTry 120 for more detail or 128 for a smaller file.",
        )
    } else if encoder.starts_with("qsv_h265") {
        t(
            "H.265 QSV 內建預設使用 1080p 25、4K 28。\n1080p 想保留更多細節可試 23～24，想縮小檔案可試 26～27。\n4K 可在 28 上下調整 1～2。",
            "The H.265 QSV presets use 25 for 1080p and 28 for 4K.\nFor 1080p, try 23–24 for more detail or 26–27 for smaller files.\nFor 4K, adjust 28 by 1–2.",
        )
    } else if encoder.starts_with("qsv_av1") {
        t(
            "AV1 QSV 可從 25 開始。4K 內建預設使用 24。\n想保留更多細節可試 22～23，想縮小檔案可試 26～27。",
            "Start at 25 for AV1 QSV. The 4K preset uses 24.\nTry 22–23 for more detail or 26–27 for a smaller file.",
        )
    } else if encoder.starts_with("qsv_h264") {
        t(
            "H.264 QSV 建議從 25 開始。\n想保留更多細節可試 23～24，想縮小檔案可試 26～27。",
            "Start at 25 for H.264 QSV.\nTry 23–24 for more detail or 26–27 for a smaller file.",
        )
    } else if encoder.starts_with("mpeg") {
        t("可從 3 開始，每次調整 1。", "Start at 3 and adjust by 1.")
    } else {
        t(
            "先使用編碼器預設值，每次調整 1～2，再比較畫質和大小。",
            "Start with the encoder default. Adjust by 1 or 2 and compare quality and size.",
        )
    };
    let mut text = format!(
        "{}  ·  {} {}～{}  ·  {} {}\n{}\n{}\n{}",
        encoder,
        scale.label,
        scale.range.start(),
        scale.range.end(),
        t("建議起點", "Starting point"),
        scale.default,
        t(
            "使用加減按鈕調整，或點擊輸入數值。不同編碼器的數值不能直接比較。",
            "Use the step buttons or type a value. Values are not comparable across encoders."
        ),
        direction,
        advice
    );
    if encoder == "x264" {
        text.push_str(t(
            "\n原始設定使用 0（無損），檔案可能比原片大。",
            "\nOriginal settings use 0 (lossless), which can produce a larger file.",
        ));
    }
    text
}
