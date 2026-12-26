//! Интерфейс RAM Pilot: тёмный минималистичный экран с разбивкой памяти,
//! кнопкой очистки и топом процессов.

use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use eframe::egui::{self, Align, Color32, CornerRadius, Layout, RichText, Stroke};

use crate::cleaner::{self, CleanReport};
use crate::memory::{self, MemoryStats};
use crate::processes::{self, ProcessInfo};
use crate::tray::{Tray, TrayAction};

// ── Палитра: чёрный / белый / серый, без визуального шума ──────────────
const BG: Color32 = Color32::from_rgb(8, 9, 11);
const CARD: Color32 = Color32::from_rgb(17, 19, 23);
const CARD_BORDER: Color32 = Color32::from_rgb(33, 37, 44);
const TRACK: Color32 = Color32::from_rgb(29, 32, 38);
const TEXT: Color32 = Color32::from_rgb(236, 239, 243);
const MUTED: Color32 = Color32::from_rgb(142, 150, 161);
const DIM: Color32 = Color32::from_rgb(90, 97, 108);
const ACTIVE: Color32 = Color32::from_rgb(228, 233, 240);
const STANDBY: Color32 = Color32::from_rgb(118, 128, 142);
const MODIFIED: Color32 = Color32::from_rgb(196, 172, 132);
const FREE_DOT: Color32 = Color32::from_rgb(84, 91, 102);
const OK: Color32 = Color32::from_rgb(150, 210, 165);
const WARN: Color32 = Color32::from_rgb(214, 178, 120);
const BTN_TEXT: Color32 = Color32::from_rgb(10, 11, 13);

const TOP_PROCESSES: usize = 12;
const REFRESH_STATS: Duration = Duration::from_millis(900);
const REFRESH_PROCESSES: Duration = Duration::from_secs(2);

pub struct RamPilotApp {
    stats: MemoryStats,
    last_stats_at: Instant,
    processes: Vec<ProcessInfo>,
    last_processes_at: Option<Instant>,
    cleaning: bool,
    last_clean: Option<CleanReport>,
    clean_rx: Option<Receiver<CleanReport>>,
    is_admin: bool,
    icon: Option<egui::TextureHandle>,
    tray: Option<Tray>,
    exit_requested: bool,
    tray_percent: Option<u32>,
}

impl RamPilotApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let ctx = &cc.egui_ctx;
        setup_style(ctx);

        let icon = image::load_from_memory(include_bytes!("../assets/icon.png"))
            .ok()
            .map(|img| {
                let rgba = img.to_rgba8();
                let size = [rgba.width() as usize, rgba.height() as usize];
                let color = egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw());
                ctx.load_texture("ram-pilot-icon", color, egui::TextureOptions::LINEAR)
            });

        Self {
            stats: memory::collect(),
            last_stats_at: Instant::now(),
            processes: Vec::new(),
            last_processes_at: None,
            cleaning: false,
            last_clean: None,
            clean_rx: None,
            is_admin: cleaner::is_admin(),
            icon,
            tray: Tray::new(ctx.clone()),
            exit_requested: false,
            tray_percent: None,
        }
    }

    /// Показать окно (из трея или после сворачивания).
    fn show_window(&self, ctx: &egui::Context) {
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
    }

    /// Обработать команды из трея и закрытие окна.
    fn handle_tray(&mut self, ctx: &egui::Context) {
        let actions = self.tray.as_ref().map(Tray::poll).unwrap_or_default();
        for action in actions {
            match action {
                TrayAction::Open => self.show_window(ctx),
                TrayAction::Clean => self.start_clean(ctx),
                TrayAction::Quit => {
                    self.exit_requested = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
        }

        // Крестик в окне не выходит из программы, а прячет её в трей.
        if ctx.input(|i| i.viewport().close_requested())
            && self.tray.is_some()
            && !self.exit_requested
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
        }
    }

    /// Обновить подсказку трея, только если процент изменился.
    fn sync_tray_tooltip(&mut self) {
        let Some(tray) = &self.tray else {
            return;
        };
        let percent = self.stats.used_percent().round() as u32;
        if self.tray_percent != Some(percent) {
            self.tray_percent = Some(percent);
            tray.set_tooltip(&format!("RAM Pilot — занято {percent}% ОЗУ"));
        }
    }

    fn start_clean(&mut self, ctx: &egui::Context) {
        if self.cleaning {
            return;
        }
        self.cleaning = true;
        self.last_clean = None;

        let (tx, rx) = mpsc::channel();
        self.clean_rx = Some(rx);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let report = cleaner::clean();
            let _ = tx.send(report);
            ctx.request_repaint();
        });
    }

    fn poll_cleaner(&mut self, ctx: &egui::Context) {
        let Some(rx) = &self.clean_rx else {
            return;
        };
        match rx.try_recv() {
            Ok(report) => {
                if let Some(after) = report.after {
                    self.stats = after;
                    self.last_stats_at = Instant::now();
                }
                self.last_clean = Some(report);
                self.cleaning = false;
                self.clean_rx = None;
                self.last_processes_at = None;
                ctx.request_repaint();
            }
            Err(mpsc::TryRecvError::Empty) => {}
            Err(mpsc::TryRecvError::Disconnected) => {
                self.cleaning = false;
                self.clean_rx = None;
            }
        }
    }

    fn ui_header(&self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            if let Some(tex) = &self.icon {
                ui.add(egui::Image::new(egui::load::SizedTexture::new(
                    tex.id(),
                    egui::vec2(36.0, 36.0),
                )));
            }
            ui.add_space(2.0);
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 1.0;
                ui.label(bold("RAM PILOT", 19.0, TEXT));
                ui.label(text("память под контролем", 12.0, DIM));
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let (dot, label) = if self.is_admin {
                    (OK, "права администратора")
                } else {
                    (WARN, "без прав администратора")
                };
                egui::Frame::new()
                    .fill(CARD)
                    .stroke(Stroke::new(1.0, CARD_BORDER))
                    .corner_radius(20)
                    .inner_margin(egui::Margin::symmetric(12, 6))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            let (rect, _) = ui.allocate_exact_size(
                                egui::vec2(8.0, 8.0),
                                egui::Sense::hover(),
                            );
                            ui.painter().circle_filled(rect.center(), 3.5, dot);
                            ui.label(text(label, 12.0, MUTED));
                        });
                    });
            });
        });
    }

    fn ui_memory_card(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let stats = self.stats;
        card(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(semi("ОПЕРАТИВНАЯ ПАМЯТЬ", 11.0, DIM));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(semi(format!("{:.0}%", stats.used_percent()), 13.0, TEXT));
                    ui.label(text("занято", 12.0, MUTED));
                });
            });

            ui.add_space(2.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                ui.label(bold(fmt_bytes(stats.used), 38.0, TEXT));
                ui.label(text(format!("из {}", fmt_bytes(stats.total)), 15.5, MUTED));
            });

            ui.add_space(6.0);
            usage_bar(ui, &stats, 22.0);

            ui.add_space(10.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                legend(ui, ACTIVE, "Активная", stats.active);
                legend(ui, STANDBY, "Standby-кэш", stats.standby);
                legend(ui, MODIFIED, "Изменённые", stats.modified);
                legend(ui, FREE_DOT, "Свободно", stats.free);
            });

            ui.add_space(12.0);
            ui.separator();
            ui.add_space(8.0);

            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    ui.label(text("Можно освободить", 12.0, MUTED))
                        .on_hover_text(
                            "Standby-кэш и изменённые страницы: их можно вытеснить \
                             или сбросить в файл подкачки без потери данных.",
                        );
                    ui.label(bold(format!("≈ {}", fmt_bytes(stats.reclaimable())), 21.0, TEXT));
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let label = if self.cleaning {
                        "Чищу…"
                    } else {
                        "Очистить память"
                    };
                    let button = egui::Button::new(semi(label, 15.0, BTN_TEXT))
                        .fill(if self.cleaning { STANDBY } else { ACTIVE })
                        .stroke(Stroke::NONE)
                        .corner_radius(10)
                        .min_size(egui::vec2(196.0, 42.0));
                    if ui.add_enabled(!self.cleaning, button).clicked() {
                        self.start_clean(ctx);
                    }
                });
            });

            if self.cleaning {
                ui.add_space(6.0);
                ui.label(text("Чищу рабочие наборы и standby-кэш…", 12.5, MUTED));
            } else if let Some(report) = &self.last_clean {
                ui.add_space(6.0);
                let (message, color) = clean_message(report);
                ui.label(text(message, 12.5, color));
            }
        });
    }

    fn ui_processes_card(&mut self, ui: &mut egui::Ui) {
        let card_height = ui.available_height().max(200.0);
        egui::Frame::new()
            .fill(CARD)
            .stroke(Stroke::new(1.0, CARD_BORDER))
            .corner_radius(16)
            .inner_margin(18)
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.set_min_height((card_height - 36.0).max(120.0));

                ui.horizontal(|ui| {
                    ui.label(semi("ТОП ПРОЦЕССОВ ПО ПАМЯТИ", 11.0, DIM));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(text(format!("показано {}", self.processes.len()), 11.5, DIM));
                    });
                });
                ui.add_space(8.0);

                let name_w = (ui.available_width() - 196.0).max(160.0);
                egui::Grid::new("processes_header")
                    .num_columns(3)
                    .spacing([16.0, 0.0])
                    .show(ui, |ui| {
                        ui.add_sized(
                            [name_w, 18.0],
                            egui::Label::new(semi("ПРОЦЕСС", 10.5, DIM)),
                        );
                        ui.add_sized(
                            [52.0, 18.0],
                            egui::Label::new(semi("PID", 10.5, DIM)).halign(Align::RIGHT),
                        );
                        ui.add_sized(
                            [96.0, 18.0],
                            egui::Label::new(semi("ПАМЯТЬ", 10.5, DIM)).halign(Align::RIGHT),
                        );
                        ui.end_row();
                    });
                ui.add_space(4.0);

                let list_height = ui.available_height();
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .max_height(list_height)
                    .show(ui, |ui| {
                        egui::Grid::new("processes_rows")
                            .num_columns(3)
                            .spacing([16.0, 0.0])
                            .show(ui, |ui| {
                                for process in &self.processes {
                                    ui.add_sized(
                                        [name_w, 27.0],
                                        egui::Label::new(text(&process.name, 13.5, TEXT))
                                            .truncate(),
                                    );
                                    ui.add_sized(
                                        [52.0, 27.0],
                                        egui::Label::new(text(
                                            process.pid.to_string(),
                                            12.5,
                                            MUTED,
                                        ))
                                        .halign(Align::RIGHT),
                                    );
                                    ui.add_sized(
                                        [96.0, 27.0],
                                        egui::Label::new(semi(
                                            fmt_bytes(process.working_set),
                                            13.5,
                                            TEXT,
                                        ))
                                        .halign(Align::RIGHT),
                                    );
                                    ui.end_row();
                                }
                            });
                    });
            });
    }
}

impl eframe::App for RamPilotApp {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.handle_tray(ctx);
        self.poll_cleaner(ctx);

        let now = Instant::now();
        if now.duration_since(self.last_stats_at) >= REFRESH_STATS {
            self.stats = memory::collect();
            self.last_stats_at = now;
        }
        self.sync_tray_tooltip();
        if self
            .last_processes_at
            .is_none_or(|t| now.duration_since(t) >= REFRESH_PROCESSES)
        {
            self.processes = processes::top_by_memory(TOP_PROCESSES);
            self.last_processes_at = Some(now);
        }

        // Плавное обновление цифр, даже если мышь не двигается.
        ctx.request_repaint_after(Duration::from_millis(200));
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(BG).inner_margin(22))
            .show(ui, |ui| {
                self.ui_header(ui);
                ui.add_space(14.0);
                self.ui_memory_card(ui, &ctx);
                ui.add_space(14.0);
                self.ui_processes_card(ui);
            });
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        BG.to_normalized_gamma_f32()
    }
}

// ── Оформление ──────────────────────────────────────────────────────────

fn setup_style(ctx: &egui::Context) {
    ctx.set_theme(egui::ThemePreference::Dark);

    // Inter с кириллицей: вариативный шрифт, жирность задаём через variation("wght", ..).
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert(
        "Inter".to_owned(),
        std::sync::Arc::new(egui::FontData::from_static(include_bytes!(
            "../assets/fonts/Inter.ttf"
        ))),
    );
    if let Some(family) = fonts.families.get_mut(&egui::FontFamily::Proportional) {
        family.insert(0, "Inter".to_owned());
    }
    ctx.set_fonts(fonts);

    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = BG;
    visuals.window_fill = BG;
    visuals.extreme_bg_color = CARD;
    visuals.faint_bg_color = Color32::from_rgb(21, 23, 28);
    visuals.override_text_color = Some(TEXT);
    visuals.selection.bg_fill = Color32::from_rgb(58, 64, 74);
    visuals.selection.stroke = Stroke::new(1.0, TEXT);
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, CARD_BORDER);
    visuals.widgets.inactive.bg_fill = Color32::from_rgb(28, 31, 37);
    visuals.widgets.hovered.bg_fill = Color32::from_rgb(42, 46, 54);
    visuals.widgets.active.bg_fill = Color32::from_rgb(56, 61, 71);
    ctx.set_visuals(visuals);

    ctx.all_styles_mut(|style| {
        style.spacing.item_spacing = egui::vec2(8.0, 6.0);
        style.spacing.button_padding = egui::vec2(12.0, 7.0);
    });
}

fn card(ui: &mut egui::Ui, add_contents: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::new()
        .fill(CARD)
        .stroke(Stroke::new(1.0, CARD_BORDER))
        .corner_radius(16)
        .inner_margin(18)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add_contents(ui);
        });
}

fn usage_bar(ui: &mut egui::Ui, stats: &MemoryStats, height: f32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), height), egui::Sense::hover());
    let painter = ui.painter();
    let radius = CornerRadius::same(8);
    painter.rect_filled(rect, radius, TRACK);

    let total = stats.total.max(1) as f64;
    let mut x = rect.left();
    for (bytes, color) in [
        (stats.active, ACTIVE),
        (stats.standby, STANDBY),
        (stats.modified, MODIFIED),
    ] {
        if bytes == 0 {
            continue;
        }
        let remaining = (rect.right() - x).max(0.0);
        let mut width = (bytes as f64 / total) as f32 * rect.width();
        if width > 0.0 {
            width = width.clamp(2.0_f32.min(remaining), remaining);
        }
        if width <= 0.0 {
            continue;
        }
        let seg = egui::Rect::from_min_size(egui::pos2(x, rect.top()), egui::vec2(width, height));
        let touches_left = (x - rect.left()).abs() < 0.5;
        let touches_right = (x + width - rect.right()).abs() < 1.0;
        let r = 8u8;
        let rounding = CornerRadius {
            nw: if touches_left { r } else { 0 },
            sw: if touches_left { r } else { 0 },
            ne: if touches_right { r } else { 0 },
            se: if touches_right { r } else { 0 },
        };
        painter.rect_filled(seg, rounding, color);
        x += width;
    }
}

fn legend(ui: &mut egui::Ui, color: Color32, label: &str, value: u64) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(9.0, 9.0), egui::Sense::hover());
    ui.painter().circle_filled(rect.center(), 3.5, color);
    ui.label(text(label, 12.5, MUTED));
    ui.label(semi(fmt_bytes(value), 12.5, TEXT));
    ui.add_space(12.0);
}

fn clean_message(report: &CleanReport) -> (String, Color32) {
    let secs = report.duration_ms as f64 / 1000.0;
    if report.freed > 0 {
        (
            format!(
                "Освобождено {} за {:.2} с · подчищено процессов: {}",
                fmt_bytes(report.freed),
                secs,
                report.trimmed
            ),
            TEXT,
        )
    } else if !report.admin {
        (
            "Ничего не освободилось: запусти программу от имени администратора.".to_owned(),
            WARN,
        )
    } else if !report.purge_ok {
        (
            "Не удалось очистить standby-кэш: системе не хватило прав.".to_owned(),
            WARN,
        )
    } else {
        (
            "Освободилось 0 МБ — память и так почти не забита.".to_owned(),
            MUTED,
        )
    }
}

fn text(value: impl Into<String>, size: f32, color: Color32) -> RichText {
    RichText::new(value.into()).size(size).color(color)
}

fn semi(value: impl Into<String>, size: f32, color: Color32) -> RichText {
    text(value, size, color).variation("wght", 600.0)
}

fn bold(value: impl Into<String>, size: f32, color: Color32) -> RichText {
    text(value, size, color).variation("wght", 720.0)
}

/// Байты → «8,2 ГБ» / «512 МБ» (с неразрывным пробелом).
pub fn fmt_bytes(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    let b = bytes as f64;
    if b >= KIB * KIB * KIB {
        format!("{:.1}\u{00A0}ГБ", b / (KIB * KIB * KIB)).replace('.', ",")
    } else if b >= KIB * KIB {
        format!("{:.0}\u{00A0}МБ", b / (KIB * KIB))
    } else if b >= KIB {
        format!("{:.0}\u{00A0}КБ", b / KIB)
    } else {
        format!("{:.0}\u{00A0}Б", b)
    }
}
