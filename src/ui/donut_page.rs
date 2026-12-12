//! The DonutSMP page: the sidebar scoreboard added up over every account,
//! and money made and spent (counted until an account's stats
//! are reset).

use std::{collections::HashSet, time::Duration};

use eframe::egui::{self, Color32, RichText, ScrollArea, Stroke, Ui, Vec2};
use uuid::Uuid;

use super::{AppCtx, icons, theme, widgets};
use crate::donut::{self, AccountStats, Kind};

#[derive(Default)]
pub struct DonutPage {
    /// An account whose Reset button was clicked once (click again to
    /// confirm); `Uuid::nil()` for Reset all.
    confirm: Option<Uuid>,
}

/// A table button: smaller than the page's buttons, but with room around
/// the text.
fn row_button(ui: &mut Ui, label: &str, danger: bool) -> egui::Response {
    ui.scope(|ui| {
        ui.spacing_mut().button_padding = Vec2::new(9.0, 3.0);
        let text = RichText::new(label).size(12.5);
        let button = if danger {
            let e = theme::error();
            egui::Button::new(text.color(e))
                .fill(theme::tint(e, 22))
                .stroke(Stroke::new(1.0, theme::tint(e, 90)))
        } else {
            egui::Button::new(text)
        };
        ui.add(button)
    })
    .inner
}

fn stat_card(ui: &mut Ui, label: &str, value: &str, color: Color32, tip: &str) {
    egui::Frame::new()
        .fill(theme::bg2())
        .stroke(Stroke::new(1.0, theme::border()))
        .corner_radius(theme::r_card())
        .inner_margin(egui::Margin::symmetric(14, 12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 6.0;
            ui.label(
                RichText::new(label.to_uppercase())
                    .size(10.5)
                    .color(theme::text_faint()),
            );
            ui.label(RichText::new(value).size(20.0).strong().color(color));
        })
        .response
        .on_hover_text(tip);
}

/// Cards in rows that fit the width.
fn card_rows(ui: &mut Ui, cards: &[(String, String, Color32, String)], min_width: f32) {
    let cols = widgets::fit_columns(ui, min_width, cards.len().max(1));
    for row in cards.chunks(cols) {
        ui.columns(cols, |columns| {
            for (col, (label, value, color, tip)) in columns.iter_mut().zip(row) {
                stat_card(col, label, value, *color, tip);
            }
        });
        ui.add_space(4.0);
    }
}

/// A small profit-over-time sparkline from an account's history samples.
fn sparkline(ui: &mut Ui, a: &AccountStats) {
    let (w, h) = (72.0, 18.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, h), egui::Sense::hover());
    let pts: Vec<f64> = a.history.iter().map(|s| s.profit).collect();
    if pts.len() < 2 {
        ui.painter().text(
            rect.left_center(),
            egui::Align2::LEFT_CENTER,
            "—",
            egui::FontId::proportional(11.0),
            theme::text_faint(),
        );
        return;
    }
    let min = pts.iter().cloned().fold(f64::INFINITY, f64::min);
    let max = pts.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
    let span = (max - min).max(1.0);
    let n = pts.len();
    let points: Vec<egui::Pos2> = pts
        .iter()
        .enumerate()
        .map(|(i, v)| {
            let x = rect.left() + rect.width() * (i as f32 / (n - 1) as f32);
            let y = rect.bottom() - rect.height() * ((v - min) / span) as f32;
            egui::pos2(x, y.clamp(rect.top(), rect.bottom()))
        })
        .collect();
    let trend = pts[n - 1] - pts[0];
    let color = if trend < 0.0 {
        theme::error()
    } else {
        theme::success()
    };
    ui.painter()
        .add(egui::Shape::line(points, Stroke::new(1.5, color)));
}

fn money_color(v: f64) -> Color32 {
    if v < 0.0 {
        theme::error()
    } else if v > 0.0 {
        theme::success()
    } else {
        theme::text()
    }
}

/// A scoreboard line added up over the accounts that have it.
struct Total {
    label: String,
    kind: Kind,
    value: f64,
    accounts: usize,
}

fn totals(stats: &[(Uuid, AccountStats)]) -> Vec<Total> {
    let mut out: Vec<Total> = Vec::new();
    for (_, a) in stats {
        // countdowns and ping don't add up
        for v in a.values.iter().filter(|v| {
            let l = v.label.to_lowercase();
            !l.contains("keyall") && !l.contains("ping")
        }) {
            match out
                .iter_mut()
                .find(|t| t.label.eq_ignore_ascii_case(&v.label))
            {
                Some(t) => {
                    t.value += v.value;
                    t.accounts += 1;
                }
                None => out.push(Total {
                    label: v.label.clone(),
                    kind: v.kind,
                    value: v.value,
                    accounts: 1,
                }),
            }
        }
    }
    out
}

impl DonutPage {
    pub fn ui(&mut self, ui: &mut Ui, app: &AppCtx) {
        ui.ctx().request_repaint_after(Duration::from_secs(1));
        let data_dir = app.store.paths.data_dir.clone();
        let online: HashSet<Uuid> = app
            .bots
            .bots()
            .iter()
            .filter(|b| b.is_online())
            .map(|b| b.account_id)
            .collect();
        let names: Vec<(Uuid, String)> = app
            .store
            .read()
            .accounts
            .iter()
            .map(|a| (a.id, a.username.clone()))
            .collect();
        let stats: Vec<(Uuid, AccountStats)> = donut::snapshot(&data_dir).into_iter().collect();

        // ---- title ----
        widgets::page_header_with(
            ui,
            icons::CHART_DONUT,
            "DonutSMP",
            "Money statistics added up for all accounts on DonutSMP.",
            |ui| {
                if !stats.is_empty()
                    && widgets::icon_button(ui, icons::EXPORT, "Export CSV").clicked()
                {
                    let path = data_dir.join("donutsmp.csv");
                    match std::fs::write(&path, donut::to_csv(&data_dir)) {
                        Ok(_) => app.tasks.ok(format!("Saved {}", path.display())),
                        Err(e) => app.tasks.err(format!("Couldn't save CSV: {e}")),
                    }
                }
                if !stats.is_empty() {
                    let all = Uuid::nil();
                    let label = if self.confirm == Some(all) {
                        "Click again to reset all"
                    } else {
                        "Reset all stats"
                    };
                    if widgets::danger_button(ui, label).clicked() {
                        if self.confirm == Some(all) {
                            donut::reset_all(&data_dir);
                            self.confirm = None;
                            app.tasks.ok("Reset every account's stats");
                        } else {
                            self.confirm = Some(all);
                        }
                    }
                }
            },
        );

        // ---- totals ----
        let made: f64 = stats.iter().map(|(_, a)| a.made).sum();
        let spent: f64 = stats.iter().map(|(_, a)| a.spent).sum();
        let profit = made - spent;
        let profit_hour: f64 = stats.iter().map(|(_, a)| a.per_hour(a.profit())).sum();
        let last_hour: f64 = stats.iter().filter_map(|(_, a)| a.profit_in_last(3600)).sum();
        let last_day: f64 = stats.iter().filter_map(|(_, a)| a.profit_in_last(86400)).sum();
        let unexplained: u64 = stats.iter().map(|(_, a)| a.unexplained_count).sum();
        let text = theme::text();
        let mut cards = vec![
            (
                "Accounts online".to_owned(),
                online.len().to_string(),
                text,
                "Bots connected right now".to_owned(),
            ),
            (
                "Total profit".to_owned(),
                donut::money(profit),
                money_color(profit),
                "Made minus spent".to_owned(),
            ),
            (
                "Spent".to_owned(),
                donut::money(spent),
                text,
                "Purchases from chat messages, plus drops in the money line".to_owned(),
            ),
            (
                "Made".to_owned(),
                donut::money(made),
                text,
                "Sales and payments from chat messages, plus rises in the money line".to_owned(),
            ),
            (
                "Profit / hour".to_owned(),
                donut::money(profit_hour),
                money_color(profit_hour),
                "Each account's profit per hour online, added up".to_owned(),
            ),
            (
                "Profit (1h)".to_owned(),
                donut::money(last_hour),
                money_color(last_hour),
                "Profit in the last hour, from the recorded history".to_owned(),
            ),
            (
                "Profit (24h)".to_owned(),
                donut::money(last_day),
                money_color(last_day),
                "Profit in the last 24 hours, from the recorded history".to_owned(),
            ),
        ];
        if unexplained > 0 {
            cards.push((
                "Unexplained Δ".to_owned(),
                donut::thousands(unexplained),
                theme::text(),
                "Balance changes no chat message explained. If this keeps rising, the trade \
                 phrases may need updating in Settings → DonutSMP."
                    .to_owned(),
            ));
        }
        card_rows(ui, &cards, 128.0);

        if stats.is_empty() {
            widgets::card(ui, |ui| {
                widgets::empty_state(
                    ui,
                    icons::LIST_BULLETS,
                    "No scoreboard yet",
                    "Join DonutSMP with a bot: its sidebar (money, shards, kills...) is added up \
                     here and keeps counting until you reset that account.",
                );
            });
            return;
        }

        ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let sums = totals(&stats);
                if !sums.is_empty() {
                    ui.add_space(8.0);
                    widgets::section_title(ui, "Scoreboard totals");
                    ui.add_space(4.0);
                    let cards: Vec<_> = sums
                        .iter()
                        .map(|t| {
                            let color = match t.kind {
                                Kind::Money => theme::success(),
                                _ => theme::text(),
                            };
                            (
                                t.label.clone(),
                                donut::show(t.kind, t.value),
                                color,
                                format!(
                                    "Added up over {} account{}",
                                    t.accounts,
                                    if t.accounts == 1 { "" } else { "s" }
                                ),
                            )
                        })
                        .collect();
                    card_rows(ui, &cards, 128.0);
                }

                ui.add_space(8.0);
                widgets::section_title(ui, "Accounts");
                ui.add_space(4.0);
                widgets::card(ui, |ui| {
                    self.accounts_table(ui, app, &stats, &sums, &online, &names);
                });
                ui.add_space(6.0);
                widgets::hint(
                    ui,
                    "Values stay counted while an account is offline (its last scoreboard). \
                     Reset an account to clear its cache and count up from zero again.",
                );
            });
    }

    fn accounts_table(
        &mut self,
        ui: &mut Ui,
        app: &AppCtx,
        stats: &[(Uuid, AccountStats)],
        sums: &[Total],
        online: &HashSet<Uuid>,
        names: &[(Uuid, String)],
    ) {
        let data_dir = app.store.paths.data_dir.clone();
        let labels: Vec<&Total> = sums.iter().take(6).collect();
        let head = |ui: &mut Ui, t: &str| {
            ui.label(
                RichText::new(t)
                    .size(11.0)
                    .strong()
                    .color(theme::text_faint()),
            );
        };
        ScrollArea::horizontal().show(ui, |ui| {
            egui::Grid::new("donut_accounts")
                .striped(true)
                .spacing([18.0, 8.0])
                .show(ui, |ui| {
                    head(ui, "ACCOUNT");
                    for t in &labels {
                        head(ui, &t.label.to_uppercase());
                    }
                    for h in ["MADE", "SPENT", "PROFIT", "ONLINE", "TREND", ""] {
                        head(ui, h);
                    }
                    ui.end_row();

                    for (id, a) in stats {
                        let name = if a.username.is_empty() {
                            names
                                .iter()
                                .find(|(n, _)| n == id)
                                .map(|(_, n)| n.clone())
                                .unwrap_or_else(|| "?".to_owned())
                        } else {
                            a.username.clone()
                        };
                        let is_online = online.contains(id);
                        let resp = ui
                            .horizontal(|ui| {
                                let color = if is_online {
                                    theme::success()
                                } else {
                                    theme::text_faint()
                                };
                                widgets::dot(ui, color, 4.0);
                                ui.label(RichText::new(&name).color(theme::text()));
                            })
                            .response;
                        if let Some((title, lines)) = donut::sidebar(*id) {
                            resp.on_hover_ui(|ui| {
                                ui.label(RichText::new(title).strong());
                                for l in lines {
                                    ui.label(RichText::new(l).monospace().size(11.5));
                                }
                            });
                        }
                        for t in &labels {
                            let v = a
                                .values
                                .iter()
                                .find(|v| v.label.eq_ignore_ascii_case(&t.label));
                            ui.label(match v {
                                Some(v) => donut::show(v.kind, v.value),
                                None => "-".to_owned(),
                            });
                        }
                        ui.label(donut::money(a.made));
                        ui.label(donut::money(a.spent));
                        ui.label(
                            RichText::new(donut::money(a.profit())).color(money_color(a.profit())),
                        );
                        ui.label(donut::duration(a.online_secs));
                        sparkline(ui, a);
                        ui.horizontal(|ui| {
                            let label = if self.confirm == Some(*id) {
                                "Confirm"
                            } else {
                                "Reset"
                            };
                            if row_button(ui, label, true)
                                .on_hover_text("Clear this account's cache and count from zero")
                                .clicked()
                            {
                                if self.confirm == Some(*id) {
                                    donut::reset(&data_dir, *id);
                                    self.confirm = None;
                                    app.tasks.ok(format!("Reset {name}"));
                                } else {
                                    self.confirm = Some(*id);
                                }
                            }
                            if !is_online
                                && row_button(ui, "Remove", false)
                                    .on_hover_text("Take this account off the page")
                                    .clicked()
                            {
                                donut::forget(&data_dir, *id);
                            }
                        });
                        ui.end_row();
                    }
                });
        });
    }
}
