#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod batch;
mod mp4;
mod preferences;
use egui::{Theme, ThemePreference};
use preferences::{Language, Naming, Preferences};

use batch::{Event, Status, Video};
use eframe::egui::{self, Color32, RichText};
use std::{path::PathBuf, sync::mpsc};

const APP_NAME: &str = "Samsung Video Metadata Transfer";
const TEAL: Color32 = Color32::from_rgb(0, 110, 104);

const MUTED: Color32 = Color32::from_rgb(80, 98, 112);
const RED: Color32 = Color32::from_rgb(172, 49, 42);

struct App {
    folders: [PathBuf; 3],
    preferences: Preferences,
    filter: usize,
    help: bool,
    icon: egui::TextureHandle,
    caption_theme: Option<Theme>,
    active: Option<usize>,
    videos: Vec<Video>,
    receiver: Option<mpsc::Receiver<Event>>,
    total: usize,
    finished: usize,

    error: String,
}

fn settings_path() -> Option<PathBuf> {
    Some(
        PathBuf::from(std::env::var_os("LOCALAPPDATA")?)
            .join("SamsungVideo")
            .join("folders.txt"),
    )
}

fn load_folders() -> [PathBuf; 3] {
    if let Some(path) = settings_path() {
        if let Ok(data) = std::fs::read_to_string(path) {
            if let Ok(folders) = data
                .lines()
                .map(PathBuf::from)
                .collect::<Vec<_>>()
                .try_into()
            {
                return folders;
            }
        }
    }
    let root = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent()?.parent().map(PathBuf::from));
    ["input", "out", "output"].map(|name| {
        root.as_ref()
            .map(|r| r.join(name))
            .filter(|path| path.is_dir())
            .unwrap_or_default()
    })
}

fn save_folders(folders: &[PathBuf; 3]) -> std::io::Result<()> {
    if let Some(path) = settings_path() {
        std::fs::create_dir_all(path.parent().unwrap())?;
        let text = folders
            .iter()
            .map(|p| p.to_string_lossy())
            .collect::<Vec<_>>()
            .join("\n");
        std::fs::write(path, text)?;
    }
    Ok(())
}

const ICON: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/icon.rgba"));

fn load_icon(ctx: &egui::Context) -> egui::TextureHandle {
    ctx.load_texture(
        "app-icon",
        egui::ColorImage::from_rgba_unmultiplied([128, 128], ICON),
        egui::TextureOptions::LINEAR,
    )
}

fn setup(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    let root = PathBuf::from(std::env::var_os("WINDIR").unwrap_or_else(|| r"C:\Windows".into()));
    for name in ["msjh.ttc", "mingliu.ttc", "msyh.ttc"] {
        if let Ok(data) = std::fs::read(root.join("Fonts").join(name)) {
            fonts
                .font_data
                .insert("cjk".into(), egui::FontData::from_owned(data).into());
            fonts
                .families
                .entry(egui::FontFamily::Proportional)
                .or_default()
                .push("cjk".into());
            break;
        }
    }
    ctx.set_fonts(fonts);
    for theme in [Theme::Light, Theme::Dark] {
        let mut style = (*ctx.style_of(theme)).clone();
        style.interaction.selectable_labels = false;
        style.spacing.interact_size = egui::vec2(40., 32.);
        style.spacing.icon_width = 16.;
        style.visuals.widgets.noninteractive.fg_stroke.color = if theme == Theme::Light {
            Color32::from_gray(45)
        } else {
            Color32::from_gray(222)
        };
        style.visuals.selection.stroke.color = Color32::WHITE;

        style.visuals.selection.bg_fill = TEAL;
        style.spacing.item_spacing = egui::vec2(10., 8.);
        style.spacing.button_padding = egui::vec2(12., 7.);
        style
            .text_styles
            .insert(egui::TextStyle::Body, egui::FontId::proportional(15.));
        style
            .text_styles
            .insert(egui::TextStyle::Button, egui::FontId::proportional(15.));
        ctx.set_style_of(theme, style);
    }
}

fn size(value: Option<u64>) -> String {
    value
        .map(|v| format!("{:.2} MB", v as f64 / 1_000_000.))
        .unwrap_or_else(|| "—".into())
}

impl App {
    fn new(ctx: &egui::Context) -> Self {
        setup(ctx);
        let mut app = Self {
            folders: load_folders(),
            preferences: settings_path()
                .map(|path| Preferences::load(&path.with_file_name("preferences.txt")))
                .unwrap_or_default(),
            filter: 0,
            help: false,
            icon: load_icon(&ctx),
            caption_theme: None,
            active: None,
            videos: Vec::new(),
            receiver: None,
            total: 0,
            finished: 0,

            error: String::new(),
        };
        ctx.set_theme(app.preferences.theme);
        app.scan();
        app
    }

    fn scan(&mut self) {
        self.videos.clear();
        self.filter = 0;
        self.active = None;
        self.error.clear();

        self.total = 0;
        self.finished = 0;
        if !self.preferences.valid() || self.folders.iter().any(|p| p.as_os_str().is_empty()) {
            return;
        }
        match batch::scan(&self.folders, self.preferences.suffix()) {
            Ok(videos) => {
                self.videos = videos;

                if let Err(error) = save_folders(&self.folders) {
                    self.error = format!("無法記住資料夾：{error}");
                }
            }
            Err(error) => self.error = format!("{error:#}"),
        }
    }

    fn poll(&mut self) {
        while let Some(rx) = &self.receiver {
            match rx.try_recv() {
                Ok(Event::Started(i)) => {
                    self.active = Some(i);
                    self.videos[i].status = Status::Working;
                }
                Ok(Event::Finished(i, result)) => {
                    let video = &mut self.videos[i];
                    video.selected = false;
                    self.finished += 1;
                    self.active = None;
                    match result {
                        Ok(()) => video.status = Status::Done,
                        Err(error) => {
                            video.status = Status::Failed;
                            video.error = format!("{error:#}");
                        }
                    }
                }
                Ok(Event::Complete) => {
                    self.receiver = None;
                }
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.receiver = None;
                    self.error = "處理中斷，請重新掃描。".into();
                }
            }
        }
    }

    fn controls(&mut self, ui: &mut egui::Ui) {
        let before = self.preferences.clone();
        let l = before.language;
        let t = |zh, en| l.text(zh, en);
        ui.horizontal(|ui| {
            ui.image((self.icon.id(), egui::vec2(32., 32.)));
            ui.label(RichText::new(APP_NAME).size(20.).strong().color(accent(ui)));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .add_sized([84., 34.], egui::Button::new(t("說明", "Help")))
                    .clicked()
                {
                    self.help = true;
                }
                egui::ComboBox::from_id_salt("language")
                    .width(105.)
                    .selected_text(t("繁體中文", "English"))
                    .show_ui(ui, |ui| {
                        ui.selectable_value(
                            &mut self.preferences.language,
                            Language::Chinese,
                            "繁體中文",
                        );
                        ui.selectable_value(
                            &mut self.preferences.language,
                            Language::English,
                            "English",
                        );
                    });
                let themes = [
                    (ThemePreference::System, t("跟隨系統", "System")),
                    (ThemePreference::Light, t("淺色", "Light")),
                    (ThemePreference::Dark, t("深色", "Dark")),
                ];
                let current = themes.iter().find(|x| x.0 == before.theme).unwrap().1;
                egui::ComboBox::from_id_salt("theme")
                    .width(105.)
                    .selected_text(current)
                    .show_ui(ui, |ui| {
                        for (value, title) in themes {
                            ui.selectable_value(&mut self.preferences.theme, value, title);
                        }
                    });
            });
        });
        ui.add_space(8.);
        ui.add_enabled_ui(self.receiver.is_none(), |ui| {
            let names = [
                t("原片", "Originals"),
                t("壓縮片", "Compressed"),
                t("成品", "Output"),
            ];
            let mut changed = false;
            for (i, title) in names.into_iter().enumerate() {
                ui.horizontal(|ui| {
                    ui.add_sized([100., 30.], egui::Label::new(RichText::new(title).strong()));
                    let path = self.folders[i].clone();
                    let label = if path.as_os_str().is_empty() {
                        t("選擇資料夾", "Choose folder").into()
                    } else {
                        path.file_name()
                            .unwrap_or(path.as_os_str())
                            .to_string_lossy()
                            .to_string()
                    };
                    let button = egui::Button::new(label)
                        .stroke(egui::Stroke::new(
                            1_f32,
                            if ui.visuals().dark_mode {
                                Color32::from_gray(85)
                            } else {
                                Color32::from_gray(190)
                            },
                        ))
                        .truncate()
                        .fill(ui.visuals().extreme_bg_color);
                    let clicked = ui
                        .add_sized([ui.available_width() - 194., 31.], button)
                        .on_hover_text(path.display().to_string())
                        .clicked();
                    if ui
                        .add_sized([86., 31.], egui::Button::new(t("瀏覽…", "Browse…")))
                        .clicked()
                        || clicked
                    {
                        let mut dialog = rfd::FileDialog::new().set_title(title);
                        if path.is_dir() {
                            dialog = dialog.set_directory(&path);
                        }
                        if let Some(folder) = dialog.pick_folder() {
                            self.folders[i] = folder;
                            changed = true;
                        }
                    }
                    if ui
                        .add_enabled(
                            path.is_dir(),
                            egui::Button::new(t("開啟", "Open")).min_size(egui::vec2(88., 31.)),
                        )
                        .clicked()
                    {
                        if let Err(err) =
                            std::process::Command::new("explorer.exe").arg(path).spawn()
                        {
                            self.error = err.to_string();
                        }
                    }
                });
            }
            ui.horizontal(|ui| {
                ui.add_sized(
                    [100., 30.],
                    egui::Label::new(RichText::new(t("檔名後綴", "Suffix")).strong()),
                );
                ui.selectable_value(
                    &mut self.preferences.naming,
                    Naming::Default,
                    t("預設", "Default"),
                );
                ui.selectable_value(
                    &mut self.preferences.naming,
                    Naming::Custom,
                    t("自訂", "Custom"),
                );
                ui.selectable_value(
                    &mut self.preferences.naming,
                    Naming::None,
                    t("不加後綴", "None"),
                );
                if self.preferences.naming == Naming::Custom {
                    let id = egui::Id::new("custom_suffix");
                    let focused = ui.memory(|m| m.has_focus(id));
                    let color = if !self.preferences.valid() {
                        error_color(ui)
                    } else if focused {
                        accent(ui)
                    } else {
                        muted(ui)
                    };
                    let fill = if ui.visuals().dark_mode {
                        Color32::from_rgb(20, 29, 34)
                    } else {
                        Color32::WHITE
                    };
                    let field = egui::TextEdit::singleline(&mut self.preferences.custom)
                        .id(id)
                        .frame(false)
                        .margin(egui::Margin::ZERO)
                        .desired_width(200.)
                        .char_limit(64)
                        .hint_text(t("例如 _壓縮版", "e.g. _converted"));
                    let response = egui::Frame::new()
                        .fill(fill)
                        .stroke(egui::Stroke::new(
                            if focused { 2_f32 } else { 1_f32 },
                            color,
                        ))
                        .corner_radius(5)
                        .inner_margin(egui::Margin::symmetric(10, 7))
                        .show(ui, |ui| ui.add(field))
                        .inner;
                    if before.naming != Naming::Custom {
                        response.request_focus();
                    }
                }
            });
            if changed
                || self.preferences.suffix() != before.suffix()
                || self.preferences.valid() != before.valid()
            {
                let old: std::collections::HashMap<_, _> = self
                    .videos
                    .iter()
                    .filter(|v| v.status == Status::Ready)
                    .map(|v| (v.compressed.clone(), v.selected))
                    .collect();
                self.scan();
                if !changed {
                    for v in &mut self.videos {
                        if v.status == Status::Ready && old.get(&v.compressed) == Some(&false) {
                            v.selected = false;
                        }
                    }
                }
            }
            if self.preferences.valid() {
                let sample = self
                    .videos
                    .iter()
                    .find(|v| v.selected)
                    .or_else(|| self.videos.first())
                    .map(|v| {
                        v.destination
                            .file_name()
                            .unwrap_or_default()
                            .to_string_lossy()
                            .to_string()
                    })
                    .unwrap_or_else(|| format!("20261202_215804{}.mp4", self.preferences.suffix()));
                ui.horizontal(|ui| {
                    ui.add_sized([100., 21.], egui::Label::new(t("成品預覽", "Preview")));
                    ui.add(
                        egui::Label::new(RichText::new(&sample).color(accent(ui)))
                            .selectable(true)
                            .truncate(),
                    )
                    .on_hover_text(sample);
                });
            } else {
                ui.colored_label(
                    error_color(ui),
                    t(
                        "請輸入有效的後綴，最多 64 個字元，不能含有 < > : \" / \\ | ? *",
                        "Enter a suffix of up to 64 characters. Avoid < > : \" / \\ | ? *",
                    ),
                );
            }
        });
        if before != self.preferences {
            ui.ctx().set_theme(self.preferences.theme);
            if self.preferences.valid() {
                if let Some(path) = settings_path() {
                    if let Err(e) = self
                        .preferences
                        .save(&path.with_file_name("preferences.txt"))
                    {
                        self.error = e.to_string();
                    }
                }
            }
            ui.ctx().request_repaint();
        }
    }

    fn list(&mut self, ui: &mut egui::Ui) {
        let l = self.preferences.language;
        let t = |zh, en| l.text(zh, en);
        let matches = |v: &Video, f| match f {
            1 => matches!(v.status, Status::Ready | Status::Working),
            2 => matches!(v.status, Status::Done | Status::Existing),
            3 => matches!(v.status, Status::Missing | Status::Failed),
            _ => true,
        };
        ui.horizontal(|ui| {
            for (i, name) in [
                t("全部", "All"),
                t("待處理", "Pending"),
                t("已完成", "Completed"),
                t("需注意", "Needs attention"),
            ]
            .into_iter()
            .enumerate()
            {
                let count = self.videos.iter().filter(|v| matches(v, i)).count();
                ui.selectable_value(&mut self.filter, i, format!("{name}  {count}"));
            }
        });
        ui.add_space(5.);
        let visible = |v: &Video| matches(v, self.filter) && v.status == Status::Ready;
        let selectable = self.videos.iter().any(visible);
        let mut all = selectable
            && self
                .videos
                .iter()
                .filter(|v| visible(v))
                .all(|v| v.selected);
        let name_width = ui.available_width() - 435.;
        let enabled = self.receiver.is_none();
        ui.horizontal(|ui| {
            if ui
                .add_enabled(
                    enabled && selectable,
                    egui::Checkbox::without_text(&mut all),
                )
                .changed()
            {
                for v in &mut self.videos {
                    if visible(v) {
                        v.selected = all;
                    }
                }
            }
            for (w, title) in [
                (name_width, t("影片檔名", "Video filename")),
                (104., t("原片大小", "Original")),
                (104., t("轉換後大小", "Converted")),
                (145., t("狀態", "Status")),
            ] {
                ui.add_sized(
                    [w, 26.],
                    egui::Label::new(RichText::new(title).strong().color(muted(ui))).halign(
                        if w == name_width {
                            egui::Align::LEFT
                        } else {
                            egui::Align::Center
                        },
                    ),
                );
            }
        });
        ui.separator();
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let mut count = 0;
                for v in &mut self.videos {
                    if !matches(v, self.filter) {
                        continue;
                    }
                    count += 1;
                    ui.horizontal(|ui| {
                        ui.add_enabled(
                            enabled && v.status == Status::Ready,
                            egui::Checkbox::without_text(&mut v.selected),
                        );
                        let name = v
                            .compressed
                            .file_name()
                            .unwrap_or_default()
                            .to_string_lossy();
                        ui.add_sized(
                            [name_width, 30.],
                            egui::Label::new(name.as_ref())
                                .halign(egui::Align::LEFT)
                                .selectable(true)
                                .truncate(),
                        )
                        .on_hover_text(v.destination.display().to_string());
                        for value in [v.source_size, Some(v.size)] {
                            ui.add_sized([104., 30.], egui::Label::new(size(value)));
                        }
                        let (label, color) = match v.status {
                            Status::Ready => (t("○ 待處理", "○ Ready"), muted(ui)),
                            Status::Existing => (t("✓ 已有成品", "✓ Exists"), accent(ui)),
                            Status::Done => (t("✓ 已完成", "✓ Completed"), accent(ui)),
                            Status::Working => (t("● 處理中", "● Processing"), accent(ui)),
                            Status::Missing => {
                                (t("! 缺原片", "! Missing original"), error_color(ui))
                            }
                            Status::Failed => (t("! 失敗", "! Failed"), error_color(ui)),
                        };
                        ui.add_sized(
                            [145., 30.],
                            egui::Label::new(RichText::new(label).strong().color(color)),
                        );
                    });
                    if v.status == Status::Missing {
                        ui.colored_label(
                            muted(ui),
                            format!(
                                "  {}  {}",
                                t("需要原片", "Expected original"),
                                v.original.display()
                            ),
                        );
                    }
                    if v.status == Status::Failed {
                        ui.colored_label(error_color(ui), l.error(&v.error));
                    }
                    ui.separator();
                }
                if count == 0 && self.error.is_empty() && self.preferences.valid() {
                    let hint = if self.folders.iter().any(|p| p.as_os_str().is_empty()) {
                        t(
                            "請先選擇三個資料夾。",
                            "Choose all three folders to get started.",
                        )
                    } else if self.videos.is_empty() {
                        t(
                            "壓縮片資料夾沒有 MP4。加入影片後請重新掃描。",
                            "No MP4 files found. Add compressed videos and rescan.",
                        )
                    } else {
                        t("這個分類沒有影片。", "No videos in this category.")
                    };
                    ui.label(RichText::new(hint).color(muted(ui)));
                }
            });
    }
}
fn muted(ui: &egui::Ui) -> Color32 {
    if ui.visuals().dark_mode {
        Color32::from_gray(188)
    } else {
        MUTED
    }
}
fn accent(ui: &egui::Ui) -> Color32 {
    if ui.visuals().dark_mode {
        Color32::from_rgb(85, 223, 200)
    } else {
        TEAL
    }
}
fn error_color(ui: &egui::Ui) -> Color32 {
    if ui.visuals().dark_mode {
        Color32::from_rgb(255, 166, 146)
    } else {
        RED
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        #[cfg(windows)]
        if self.caption_theme != Some(ctx.theme()) {
            if update_caption(frame, ctx.theme()) {
                self.caption_theme = Some(ctx.theme());
            }
        }
        self.render(ctx);
    }
}

impl App {
    fn render(&mut self, ctx: &egui::Context) -> egui::Rect {
        self.poll();
        let busy = self.receiver.is_some();
        let l = self.preferences.language;
        let t = |zh, en| l.text(zh, en);
        let dark = ctx.theme() == Theme::Dark;
        let surface = if dark {
            Color32::from_rgb(34, 39, 45)
        } else {
            Color32::WHITE
        };
        let background = if dark {
            Color32::from_rgb(23, 27, 32)
        } else {
            Color32::from_rgb(246, 249, 250)
        };
        if busy && ctx.input(|i| i.viewport().close_requested()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        }
        egui::TopBottomPanel::top("folders")
            .frame(
                egui::Frame::new()
                    .fill(surface)
                    .inner_margin(egui::Margin::symmetric(24, 14)),
            )
            .show(ctx, |ui| self.controls(ui));
        egui::TopBottomPanel::bottom("actions")
            .frame(
                egui::Frame::new()
                    .fill(surface)
                    .inner_margin(egui::Margin::symmetric(24, 14)),
            )
            .show(ctx, |ui| {
                let selected = self.videos.iter().filter(|v| v.selected).count();
                if busy {
                    if let Some(i) = self.active {
                        ui.add(
                            egui::Label::new(
                                self.videos[i]
                                    .compressed
                                    .file_name()
                                    .unwrap_or_default()
                                    .to_string_lossy(),
                            )
                            .truncate(),
                        );
                    }
                    ui.add(
                        egui::ProgressBar::new(self.finished as f32 / self.total as f32)
                            .fill(TEAL)
                            .text(format!("{} / {}", self.finished, self.total)),
                    );
                } else if !self.error.is_empty() {
                    ui.colored_label(error_color(ui), l.error(&self.error));
                } else if self.finished > 0 {
                    let failed = self
                        .videos
                        .iter()
                        .filter(|v| v.status == Status::Failed)
                        .count();
                    ui.label(format!(
                        "{} {}    {} {}",
                        t("成功", "Completed"),
                        self.finished - failed,
                        t("失敗", "Failed"),
                        failed
                    ));
                }
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(!busy, egui::Button::new(t("重新掃描", "Rescan")))
                        .clicked()
                    {
                        self.scan();
                    }
                    if ui
                        .add_enabled(
                            self.folders[2].is_dir(),
                            egui::Button::new(t("開啟成品資料夾", "Open output")),
                        )
                        .clicked()
                    {
                        if let Err(e) = std::process::Command::new("explorer.exe")
                            .arg(&self.folders[2])
                            .spawn()
                        {
                            self.error = e.to_string();
                        }
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let label = if busy {
                            t("處理中…", "Processing…")
                        } else {
                            t("開始處理", "Start processing")
                        };
                        let button =
                            egui::Button::new(RichText::new(label).strong().color(Color32::WHITE))
                                .fill(TEAL);
                        if ui.add_enabled(!busy && selected > 0, button).clicked() {
                            self.total = selected;
                            self.finished = 0;
                            self.error.clear();
                            self.filter = 0;
                            self.receiver = Some(batch::start(&self.videos, ctx.clone()));
                        }
                        if !busy {
                            ui.label(format!("{} {selected}", t("已選", "Selected")));
                        }
                    });
                });
            });
        let list = egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(background)
                    .inner_margin(egui::Margin::symmetric(24, 14)),
            )
            .show(ctx, |ui| self.list(ui))
            .response
            .rect;
        if self.help {
            self.show_help(ctx);
        }
        list
    }
}
#[cfg(windows)]
fn update_caption(frame: &eframe::Frame, theme: Theme) -> bool {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows_sys::Win32::Graphics::Dwm::{
        DwmSetWindowAttribute, DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE,
    };
    let Ok(handle) = frame.window_handle() else {
        return false;
    };
    let RawWindowHandle::Win32(win) = handle.as_raw() else {
        return false;
    };
    let dark = theme == Theme::Dark;
    let attributes = [
        (DWMWA_USE_IMMERSIVE_DARK_MODE, u32::from(dark)),
        (
            DWMWA_CAPTION_COLOR,
            if dark { 0x002d2722 } else { 0x00ffffff },
        ),
        (DWMWA_TEXT_COLOR, if dark { 0x00f2f2f2 } else { 0x00222222 }),
    ];
    for (attribute, value) in attributes {
        // The borrowed HWND is valid for this call and all three values are 32-bit.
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

impl App {
    fn show_help(&mut self, ctx: &egui::Context) {
        let l = self.preferences.language;
        let t = |zh, en| l.text(zh, en);
        let frame = egui::Frame::popup(&ctx.style())
            .corner_radius(12)
            .inner_margin(egui::Margin::same(22));
        let modal = egui::Modal::new(egui::Id::new("help")).frame(frame).show(ctx, |ui| {
            ui.set_width(510.);
            ui.horizontal(|ui| {
                ui.image((self.icon.id(), egui::vec2(42., 42.)));
                ui.vertical(|ui| {
                    ui.label(RichText::new(t("使用說明", "How to use this app")).size(21.).strong());
                    ui.label(RichText::new(APP_NAME).color(muted(ui)).size(13.));
                });
            });
            ui.add_space(3.);
            ui.label(t(
                "將 Samsung 原片的拍攝日期、手機型號和鏡頭資訊補回轉換後的 MP4。程式會另存成品，保留轉換後的畫面和聲音，無須重新編碼。",
                "Restore the capture date, phone model and lens details from a Samsung original. The app saves a new MP4 with the converted video and audio intact, without re-encoding.",
            ));
            ui.separator();
            let steps = [
                (t("選擇資料夾", "Choose three folders"),
                 t("分別選擇原片、轉換後的影片和成品資料夾。程式只掃描每個資料夾的第一層。","Choose separate folders for originals, converted videos and output. Subfolders are skipped.")),
                (t("確認檔名配對", "Check the file names"),
                 t("原片與轉換後的影片使用相同檔名。轉換後的檔名也可以加上 _compressed。","Use the same name for both files. The converted file can also have the suffix _compressed.")),
                (t("設定後綴並開始處理", "Choose a suffix and start"),
                 t("確認成品預覽，勾選影片，再按「開始處理」。已有同名成品會跳過。","Check the output name, select your videos and click Start processing. Existing files are skipped.")),
            ];
            for (i,(heading,detail)) in steps.into_iter().enumerate() {
                ui.horizontal_top(|ui|{
                    ui.add_sized([23.,22.],egui::Label::new(RichText::new(format!("{:02}",i+1)).strong().color(accent(ui))));
                    ui.vertical(|ui|{
                        ui.label(RichText::new(heading).strong());
                        ui.label(RichText::new(detail).color(muted(ui)));
                        if i==1 {
                            ui.label(RichText::new("clip.mp4   →   clip_compressed.mp4").monospace().color(accent(ui)));
                        }
                    });
                });
            }
            ui.separator();
            ui.label(RichText::new(t(
                "若原片含有時區、位置或縮圖，程式也會一併複製。剪輯後的畫面可能與原片縮圖不同。",
                "The app also copies the time zone, location and thumbnail when available. The original thumbnail may differ from the edited video.",
            )).size(14.).color(muted(ui)));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_sized([100.,34.],egui::Button::new(RichText::new(t("關閉","Close")).color(Color32::WHITE)).fill(TEAL)).clicked()
            }).inner
        });
        if modal.inner || modal.should_close() {
            self.help = false;
        }
    }
}

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_icon(egui::IconData {
                rgba: ICON.to_vec(),
                width: 128,
                height: 128,
            })
            .with_inner_size([940., 710.])
            .with_min_inner_size([760., 590.]),
        ..Default::default()
    };
    eframe::run_native(
        APP_NAME,
        options,
        Box::new(|cc| Ok(Box::new(App::new(&cc.egui_ctx)))),
    )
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
        assert!(batch::scan(&paths, prefs.suffix())?[0].status == Status::Existing);
        prefs.naming = Naming::Custom;
        prefs.custom = "_壓縮版".into();
        prefs.language = Language::English;
        prefs.theme = ThemePreference::Dark;
        let file = root.path().join("preferences.txt");
        prefs.save(&file)?;
        assert!(Preferences::load(&file) == prefs);
        let v = &batch::scan(&paths, prefs.suffix())?[0];
        assert!(v.selected && v.destination.ends_with("clip_壓縮版.mp4"));
        prefs.naming = Naming::None;
        assert!(batch::scan(&paths, prefs.suffix())?[0]
            .destination
            .ends_with("clip.mp4"));
        assert!(batch::scan(&paths, "/wrong").is_err());
        Ok(())
    }

    #[test]
    fn both_languages_and_themes_render() {
        let ctx = egui::Context::default();
        setup(&ctx);
        let mut app = App {
            folders: Default::default(),
            preferences: Preferences::default(),
            filter: 0,
            help: false,
            icon: load_icon(&ctx),
            caption_theme: None,
            active: None,
            videos: vec![],
            receiver: None,
            total: 0,
            finished: 0,
            error: String::new(),
        };
        app.preferences.naming = Naming::Custom;
        for language in [Language::English, Language::Chinese] {
            app.preferences.language = language;
            let mut previous = None;
            for theme in [ThemePreference::Dark, ThemePreference::Light] {
                app.preferences.theme = theme;
                ctx.set_theme(theme);
                let input = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(760., 590.),
                    )),
                    ..Default::default()
                };
                let mut list = egui::Rect::NOTHING;
                let output = ctx.run(input, |ctx| list = app.render(ctx));
                assert_eq!(ctx.theme() == Theme::Dark, theme == ThemePreference::Dark);
                assert!(!output.shapes.is_empty());
                assert!(!ctx.style().interaction.selectable_labels);
                assert_eq!(
                    ctx.style_of(Theme::Light).spacing.button_padding,
                    ctx.style_of(Theme::Dark).spacing.button_padding
                );
                assert_eq!(
                    ctx.style_of(Theme::Light).text_styles,
                    ctx.style_of(Theme::Dark).text_styles
                );
                assert!(list.height() > 120., "{list:?}");
                if let Some(rect) = previous {
                    assert_eq!(list, rect);
                }
                previous = Some(list);
                app.help = true;
                let modal = ctx.run(egui::RawInput::default(), |ctx| {
                    app.render(ctx);
                });
                assert!(app.help && modal.shapes.len() > output.shapes.len());
                app.help = false;
            }
        }
    }

    #[test]
    fn chinese_labels_are_supported() {
        let context = egui::Context::default();
        setup(&context);
        let _ = context.run(egui::RawInput::default(), |ctx| {
            ctx.fonts(|fonts| {
                let font = egui::FontId::proportional(15.0);
                assert!(fonts.has_glyphs(&font, "原片壓縮成品選擇資料夾開始處理"));
            });
        });
    }
}
