//! The Logs page: everything Basalt logged (connections, auth, errors).

use eframe::egui::{self, Align, Layout, RichText, ScrollArea, TextEdit, Ui, text::LayoutJob};
use tracing::Level;

use super::{AppCtx, icons, theme, widgets};
use crate::logging::LOGS;

pub struct LogsPage {
    min_level: Level,
    filter: String,
}

impl Default for LogsPage {
    fn default() -> Self {
        Self {
            min_level: Level::INFO,
            filter: String::new(),
        }
    }
}

fn level_rank(l: &Level) -> u8 {
    match *l {
        Level::ERROR => 4,
        Level::WARN => 3,
        Level::INFO => 2,
        Level::DEBUG => 1,
        Level::TRACE => 0,
    }
}

impl LogsPage {
    pub fn ui(&mut self, ui: &mut Ui, app: &AppCtx) {
        widgets::page_header(
            ui,
            icons::LIST_BULLETS,
            "Logs",
            "Diagnostics from Basalt itself. Each bot's chat is on its Console tab.",
        );
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Show").color(theme::text_dim()));
            for (lvl, label) in [
                (Level::ERROR, "Errors"),
                (Level::WARN, "Warnings"),
                (Level::INFO, "Info"),
                (Level::DEBUG, "Debug"),
            ] {
                ui.selectable_value(&mut self.min_level, lvl, label);
            }
            ui.add(
                TextEdit::singleline(&mut self.filter)
                    .hint_text(format!("{}  Filter", icons::MAGNIFYING_GLASS))
                    .desired_width(ui.available_width().clamp(120.0, 220.0)),
            );
            ui.with_layout(
                Layout::right_to_left(Align::Min).with_main_wrap(true),
                |ui| {
                    if ui.button(format!("{}  Clear", icons::BROOM)).clicked() {
                        LOGS.clear();
                    }
                    if ui.button(format!("{}  Copy all", icons::COPY)).clicked() {
                        let text = LOGS.with_lines(|lines| {
                            lines
                                .iter()
                                .map(|l| {
                                    format!("{} {:>5} {}: {}", l.time, l.level, l.target, l.message)
                                })
                                .collect::<Vec<_>>()
                                .join("\n")
                        });
                        ui.ctx().copy_text(text);
                        app.tasks.ok("Copied the log");
                    }
                    if ui
                        .button(format!("{}  Data folder", icons::FOLDER_OPEN))
                        .clicked()
                    {
                        let _ = open::that(&app.store.paths.data_dir);
                    }
                },
            );
        });
        ui.add_space(6.0);
        let min = level_rank(&self.min_level);
        let filter = self.filter.to_lowercase();
        widgets::inset(ui, |ui| {
            ScrollArea::vertical()
                .auto_shrink([false, false])
                .stick_to_bottom(true)
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 1.0;
                    let width = ui.available_width();
                    LOGS.with_lines(|lines| {
                        for l in lines.iter() {
                            if level_rank(&l.level) < min {
                                continue;
                            }
                            if !filter.is_empty()
                                && !l.message.to_lowercase().contains(&filter)
                                && !l.target.to_lowercase().contains(&filter)
                            {
                                continue;
                            }
                            let color = match l.level {
                                Level::ERROR => theme::error(),
                                Level::WARN => theme::warning(),
                                Level::INFO => theme::text(),
                                _ => theme::text_dim(),
                            };
                            let mut job = LayoutJob::default();
                            let f = |c| egui::TextFormat {
                                font_id: theme::mono(12.5),
                                color: c,
                                ..Default::default()
                            };
                            job.append(&format!("{} ", l.time), 0.0, f(theme::text_faint()));
                            job.append(&format!("{:<5} ", l.level), 0.0, f(color));
                            job.append(
                                &format!("{} ", short_target(&l.target)),
                                0.0,
                                f(theme::text_faint()),
                            );
                            job.append(&l.message, 0.0, f(color));
                            job.wrap.max_width = width;
                            ui.add(egui::Label::new(job).selectable(true));
                        }
                    });
                });
        });
    }
}

fn short_target(t: &str) -> &str {
    t.rsplit("::").next().unwrap_or(t)
}
