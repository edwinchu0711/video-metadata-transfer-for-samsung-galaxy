use crate::batch::{valid_suffix, DEFAULT_SUFFIX};
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThemePreference {
    System,
    Light,
    Dark,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Language {
    Chinese,
    English,
}

impl Language {
    pub fn system() -> Self {
        #[cfg(windows)]
        {
            use windows_sys::Win32::Globalization::GetUserDefaultUILanguage;
            // The low ten bits identify the primary language, independent of region.
            let primary = unsafe { GetUserDefaultUILanguage() } & 0x03ff;
            if primary == 0x04 {
                return Self::Chinese;
            }
            return Self::English;
        }
        #[cfg(not(windows))]
        Self::Chinese
    }

    pub fn from_index(index: i32) -> Self {
        if index == 0 { Self::Chinese } else { Self::English }
    }

    pub fn index(self) -> i32 {
        if self == Self::Chinese { 0 } else { 1 }
    }

    pub fn text<'a>(self, zh: &'a str, en: &'a str) -> &'a str {
        if self == Self::Chinese {
            zh
        } else {
            en
        }
    }

    pub fn error(self, message: &str) -> String {
        if self == Self::Chinese {
            return message.to_owned();
        }
        let mut result = message.to_owned();
        for (zh, en) in [
            ("無法記住資料夾：", "Cannot save folder preferences: "),
            ("資料夾掃描中斷", "Folder scan interrupted"),
            (
                "處理中斷，請重新掃描。",
                "Processing interrupted. Rescan the folders.",
            ),
            ("請選擇有效的資料夾：", "Choose a valid folder: "),
            (
                "原片、壓縮片和成品請使用三個不同的資料夾。",
                "Choose three different folders.",
            ),
            (
                "原片與壓縮片請使用不同資料夾。",
                "Choose separate folders for original and compressed files.",
            ),
            (
                "原片與壓縮片必須是不同檔案",
                "Original and compressed files must be different",
            ),
            (
                "無法覆蓋壓縮片，請確認檔案未被其他程式使用",
                "Cannot replace compressed file. Close other apps using it.",
            ),
            ("無法讀取壓縮片資料夾", "Cannot read the compressed folder"),
            (
                "另一支影片使用相同的成品檔名",
                "Two videos would use the same output name",
            ),
            ("已取消", "Cancelled"),
            ("已寫入 ", "Written: "),
            ("原片缺少 ", "Missing in source: "),
            ("未寫入拍攝資訊", "Capture metadata was not written"),
            ("已保留壓縮片", "Encoded video retained"),
            ("畫質超出編碼器範圍", "Quality outside encoder range"),
            (
                "原片與成品請使用不同資料夾。",
                "Choose separate input and output folders.",
            ),
            (
                "原片沒有可用的拍攝資訊",
                "No capture metadata in the original",
            ),
            ("無法辨識 HandBrakeCLI 版本", "Unknown HandBrakeCLI version"),
            (
                "找不到 HandBrakeCLI.exe，請指定位置。",
                "HandBrakeCLI.exe was not found. Select its location.",
            ),
            ("無法存取 ", "Cannot access "),
            ("無法執行 ", "Cannot run "),
            ("無法讀取編碼選項", "Cannot read encoder options"),
            (
                "無法讀取 HandBrakeCLI 預設或編碼器",
                "Cannot read HandBrakeCLI presets or encoders",
            ),
            ("無法讀取預設設定", "Cannot load preset settings"),
            ("無法驗證壓縮片", "Cannot verify the encoded video"),
            ("已有同名成品", "Output file already exists"),
            (
                "輸出格式與影片編碼器不相容",
                "Incompatible container and encoder",
            ),
            ("此電腦無法使用編碼器", "Unavailable encoder"),
            ("不支援的輸出格式", "Unsupported output format"),
            ("檔名後綴無效", "Invalid filename suffix"),
            ("MP4 區塊長度錯誤", "Invalid MP4 box length"),
            ("不支援分段 MP4", "Fragmented MP4 is unsupported"),
            ("影片索引異常", "Invalid movie index"),
            ("找不到影片資料", "Missing media data"),
            ("找不到 MP4 影片索引", "Missing MP4 movie index"),
            ("不支援的拍攝時間格式", "Unsupported timestamp format"),
            ("時間欄位不完整", "Incomplete timestamp"),
            ("拍攝時間超出影片格式範圍", "Timestamp out of range"),
            ("中繼資料不完整", "Incomplete metadata"),
            ("不支援的中繼資料格式", "Unsupported metadata format"),
            ("找不到中繼資料索引", "Missing metadata index"),
            ("索引不完整", "Incomplete index"),
            ("索引數量錯誤", "Incorrect index count"),
            ("找不到中繼資料內容", "Missing metadata values"),
            ("中繼資料索引錯誤", "Invalid metadata index"),
            ("找不到原片時間", "Missing original timestamp"),
            ("原片缺少拍攝時間", "Original has no capture time"),
            (
                "原片缺少 Samsung 拍攝資料",
                "Original has no Samsung capture metadata",
            ),
            (
                "讀取中斷，請確認壓縮片是否仍在寫入",
                "Read interrupted. Check if compression is still running",
            ),
            ("讀取原片失敗", "Cannot read original"),
            ("讀取壓縮片失敗", "Cannot read compressed video"),
            (
                "影片尾端區塊沒有固定長度，無法安全寫入",
                "Cannot safely write an open-ended final box",
            ),
            ("找不到成品資料夾", "Missing output folder"),
            ("寫入後驗證失敗", "Output verification failed"),
            (
                "無法儲存成品，請確認檔案是否已存在",
                "Cannot save output. Check if the file already exists",
            ),
        ] {
            if result.contains(zh) {
                result = result.replace(zh, en);
            }
        }
        if message.starts_with("已寫入 ") {
            for (zh, en) in [
                ("拍攝時間", "capture time"),
                ("時區", "time zone"),
                ("機型", "model"),
                ("鏡頭資訊", "lens"),
                ("縮圖", "thumbnail"),
                ("位置", "location"),
                ("、", ", "),
                ("　", " · "),
            ] {
                result = result.replace(zh, en);
            }
        }
        result
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Naming {
    Default,
    Custom,
    None,
}

#[derive(Clone, PartialEq)]
pub struct Preferences {
    pub language: Language,
    pub theme: ThemePreference,
    pub accent: i32,
    pub naming: Naming,
    pub custom: String,
    pub cli: Option<std::path::PathBuf>,
}
impl Default for Preferences {
    fn default() -> Self {
        Self {
            language: Language::Chinese,
            theme: ThemePreference::System,
            accent: 0,
            naming: Naming::Default,
            custom: "_壓縮版".into(),
            cli: None,
        }
    }
}
impl Preferences {
    pub fn suffix(&self) -> &str {
        match self.naming {
            Naming::Default => DEFAULT_SUFFIX,
            Naming::Custom => &self.custom,
            Naming::None => "",
        }
    }
    pub fn valid(&self) -> bool {
        self.naming != Naming::Custom || valid_suffix(&self.custom)
    }
    pub fn load(path: &Path) -> Self {
        let mut p = Self::default();
        if let Ok(data) = std::fs::read_to_string(path) {
            for line in data.lines() {
                match line.split_once('=') {
                    Some(("language", "en")) => p.language = Language::English,
                    Some(("accent", value)) => p.accent = value.parse().unwrap_or(0).clamp(0, 9),
                    Some(("theme", "dark")) => p.theme = ThemePreference::Dark,
                    Some(("theme", "light")) => p.theme = ThemePreference::Light,
                    Some(("naming", "none")) => p.naming = Naming::None,
                    Some(("naming", "custom")) => p.naming = Naming::Custom,
                    Some(("cli", s)) if !s.is_empty() => p.cli = Some(s.into()),
                    Some(("custom", s)) if valid_suffix(s) => p.custom = s.into(),
                    _ => {}
                }
            }
        }
        p
    }
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        std::fs::create_dir_all(path.parent().unwrap())?;
        let theme = match self.theme {
            ThemePreference::Light => "light",
            ThemePreference::Dark => "dark",
            ThemePreference::System => "system",
        };
        let naming = match self.naming {
            Naming::Default => "default",
            Naming::Custom => "custom",
            Naming::None => "none",
        };
        let language = self.language.text("zh", "en");
        std::fs::write(
            path,
            format!(
                "language={language}\ntheme={theme}\naccent={}\nnaming={naming}\ncustom={}\ncli={}",
                self.accent,
                self.custom,
                self.cli.as_deref().unwrap_or(Path::new("")).display()
            ),
        )
    }
}
