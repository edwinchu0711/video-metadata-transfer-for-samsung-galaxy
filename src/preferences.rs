use crate::batch::{valid_suffix, DEFAULT_SUFFIX};
use eframe::egui::ThemePreference;
use std::path::Path;

#[derive(Clone, Copy, PartialEq)]
pub enum Language {
    Chinese,
    English,
}

impl Language {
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
            (
                "處理中斷，請重新掃描。",
                "Processing interrupted. Rescan the folders.",
            ),
            ("請選擇有效的資料夾：", "Choose a valid folder: "),
            (
                "原片、壓縮片和成品請使用三個不同的資料夾。",
                "Choose three different folders.",
            ),
            ("無法讀取壓縮片資料夾", "Cannot read the compressed folder"),
            (
                "另一支影片使用相同的成品檔名",
                "Two videos would use the same output name",
            ),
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
    pub naming: Naming,
    pub custom: String,
}
impl Default for Preferences {
    fn default() -> Self {
        Self {
            language: Language::Chinese,
            theme: ThemePreference::System,
            naming: Naming::Default,
            custom: "_壓縮版".into(),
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
                    Some(("theme", "dark")) => p.theme = ThemePreference::Dark,
                    Some(("theme", "light")) => p.theme = ThemePreference::Light,
                    Some(("naming", "none")) => p.naming = Naming::None,
                    Some(("naming", "custom")) => p.naming = Naming::Custom,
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
                "language={language}\ntheme={theme}\nnaming={naming}\ncustom={}",
                self.custom
            ),
        )
    }
}
