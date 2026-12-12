//! The Macros page: console-line macros with triggers.

use eframe::egui::{self, Align, Layout, RichText, ScrollArea, TextEdit, Ui};
use uuid::Uuid;

use super::{
    AppCtx,
    editor::{self, Lang},
    icons, theme, widgets,
};
use crate::{
    bot::commands::COMMANDS,
    config::{MacroDef, Repeat, Trigger},
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum RunTarget {
    AllOnline,
    Bot(u64),
}

pub struct MacrosPage {
    selected: Option<Uuid>,
    target: RunTarget,
    confirm_delete: Option<Uuid>,
    filter: String,
}

impl Default for MacrosPage {
    fn default() -> Self {
        Self {
            selected: None,
            target: RunTarget::AllOnline,
            confirm_delete: None,
            filter: String::new(),
        }
    }
}

fn trigger_kind_label(t: &Trigger) -> &'static str {
    match t {
        Trigger::Spawn => "On spawn",
        Trigger::Chat { .. } => "On chat message",
        Trigger::Interval { .. } => "Every N seconds",
        Trigger::Death => "On death",
        Trigger::GuiOpen { .. } => "On GUI open",
    }
}

impl MacrosPage {
    fn new_macro(&mut self, app: &AppCtx, count: usize) {
        let def = MacroDef {
            id: Uuid::new_v4(),
            name: format!("Macro {}", count + 1),
            enabled: true,
            body: "# One line per action. Examples:\n# hello everyone\n# /spawn\n# .wait 1000\n# .goto 100 64 -20\n".into(),
            triggers: Vec::new(),
            repeat: Repeat::Once,
            bot_filter: String::new(),
        };
        self.selected = Some(def.id);
        app.store.update(|c| c.macros.push(def));
    }

    fn macro_list(&mut self, ui: &mut Ui, app: &AppCtx, macros: &[MacroDef]) {
        if widgets::primary_button(ui, &format!("{}  New macro", icons::PLUS)).clicked() {
            self.new_macro(app, macros.len());
        }
        ui.add_space(6.0);
        ui.add(
            TextEdit::singleline(&mut self.filter)
                .hint_text(format!("{}  Filter", icons::MAGNIFYING_GLASS))
                .desired_width(f32::INFINITY),
        );
        ui.add_space(6.0);
        let filter = self.filter.to_lowercase();
        ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for m in macros {
                    if !filter.is_empty() && !m.name.to_lowercase().contains(&filter) {
                        continue;
                    }
                    let selected = self.selected == Some(m.id);
                    let running = crate::macros::running_count(m.id);
                    let resp = egui::Frame::new()
                        .fill(if selected { theme::bg3() } else { theme::bg1() })
                        .stroke(egui::Stroke::new(
                            1.0,
                            if selected {
                                theme::accent().gamma_multiply(0.6)
                            } else {
                                theme::border()
                            },
                        ))
                        .corner_radius(egui::CornerRadius::same(8))
                        .inner_margin(egui::Margin::symmetric(10, 7))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(icons::LIGHTNING).color(if m.enabled {
                                    theme::accent()
                                } else {
                                    theme::text_faint()
                                }));
                                ui.label(RichText::new(&m.name).strong());
                                if running > 0 {
                                    widgets::pill(
                                        ui,
                                        &format!("{running} running"),
                                        theme::purple(),
                                    );
                                }
                            });
                            let summary = if m.triggers.is_empty() {
                                "Manual".to_owned()
                            } else {
                                m.triggers
                                    .iter()
                                    .map(|t| t.label())
                                    .collect::<Vec<_>>()
                                    .join(", ")
                            };
                            let summary = if m.enabled {
                                summary
                            } else {
                                format!("{summary} (disabled)")
                            };
                            ui.label(RichText::new(summary).size(11.5).color(theme::text_faint()));
                        })
                        .response
                        .interact(egui::Sense::click());
                    if resp.clicked() {
                        self.selected = Some(m.id);
                    }
                    ui.add_space(4.0);
                }
            });
    }

    pub fn ui(&mut self, ui: &mut Ui, app: &AppCtx) {
        widgets::page_header(
            ui,
            icons::LIGHTNING,
            "Macros",
            "Lists of console lines (chat, /commands, .commands) that run on demand or automatically.",
        );
        let macros = app.store.read().macros.clone();
        if let Some(id) = self.selected
            && !macros.iter().any(|m| m.id == id)
        {
            self.selected = None;
        }
        if self.selected.is_none() {
            self.selected = macros.first().map(|m| m.id);
        }

        let wide = ui.available_width() >= 820.0;
        if wide {
            egui::SidePanel::left("macro_list")
                .resizable(true)
                .default_width(240.0)
                .width_range(200.0..=360.0)
                .frame(egui::Frame::new().inner_margin(egui::Margin {
                    left: 0,
                    right: 12,
                    top: 0,
                    bottom: 0,
                }))
                .show_inside(ui, |ui| self.macro_list(ui, app, &macros));
        } else {
            // narrow window: a drop-down instead of the list
            ui.horizontal(|ui| {
                let current = self
                    .selected
                    .and_then(|id| macros.iter().find(|m| m.id == id))
                    .map(|m| m.name.clone())
                    .unwrap_or_else(|| "Choose a macro".into());
                egui::ComboBox::from_id_salt("macro_picker")
                    .selected_text(format!("{}  {current}", icons::LIGHTNING))
                    .width((ui.available_width() - 130.0).clamp(120.0, 360.0))
                    .show_ui(ui, |ui| {
                        for m in &macros {
                            ui.selectable_value(&mut self.selected, Some(m.id), &m.name);
                        }
                    });
                if widgets::primary_button(ui, &format!("{}  New", icons::PLUS)).clicked() {
                    self.new_macro(app, macros.len());
                }
            });
            ui.add_space(8.0);
        }

        let gap = if wide { widgets::PANEL_GAP } else { 0.0 };
        widgets::beside_panels(ui, gap, 0.0, |ui| self.editor(ui, app, &macros));
    }

    fn editor(&mut self, ui: &mut Ui, app: &AppCtx, macros: &[MacroDef]) {
        let Some(id) = self.selected else {
            widgets::empty_state(
                ui,
                icons::LIGHTNING,
                "No macros",
                "Create one with \"New macro\".",
            );
            return;
        };
        let Some(original) = macros.iter().find(|m| m.id == id).cloned() else {
            return;
        };
        let mut def = original.clone();
        let prefix = app.store.read().settings.command_prefix.clone();

        ScrollArea::vertical().auto_shrink([false, false]).id_salt("macro_editor").show(ui, |ui| {
            widgets::card(ui, |ui| {
                let wide_header = ui.available_width() >= 620.0;
                let (mut duplicate, mut delete) = (false, false);
                let name_and_toggle = |ui: &mut Ui, def: &mut MacroDef| {
                    ui.add(
                        TextEdit::singleline(&mut def.name)
                            .font(theme::prop(17.0))
                            .desired_width((ui.available_width() - 330.0).clamp(140.0, 280.0)),
                    );
                    widgets::toggle(ui, &mut def.enabled, "Triggers enabled");
                };
                if wide_header {
                    ui.horizontal(|ui| {
                        name_and_toggle(ui, &mut def);
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            delete = widgets::danger_button(ui, &format!("{}  Delete", icons::TRASH)).clicked();
                            duplicate = ui.button(format!("{}  Duplicate", icons::COPY)).clicked();
                        });
                    });
                } else {
                    ui.horizontal_wrapped(|ui| name_and_toggle(ui, &mut def));
                    ui.horizontal_wrapped(|ui| {
                        duplicate = ui.button(format!("{}  Duplicate", icons::COPY)).clicked();
                        delete = widgets::danger_button(ui, &format!("{}  Delete", icons::TRASH)).clicked();
                    });
                }
                if delete {
                    self.confirm_delete = Some(id);
                }
                if duplicate {
                    let mut copy = def.clone();
                    copy.id = Uuid::new_v4();
                    copy.name = format!("{} (copy)", def.name);
                    self.selected = Some(copy.id);
                    app.store.update(|c| c.macros.push(copy));
                }
                ui.add_space(8.0);

                // run controls
                ui.horizontal_wrapped(|ui| {
                    let bots = app.bots.bots();
                    let target_label = match self.target {
                        RunTarget::AllOnline => "All online bots".to_owned(),
                        RunTarget::Bot(bid) => bots
                            .iter()
                            .find(|b| b.id == bid)
                            .map(|b| b.username())
                            .unwrap_or_else(|| "All online bots".into()),
                    };
                    if let RunTarget::Bot(bid) = self.target
                        && !bots.iter().any(|b| b.id == bid)
                    {
                        self.target = RunTarget::AllOnline;
                    }
                    if widgets::primary_button(ui, &format!("{}  Run on", icons::PLAY)).clicked() {
                        let targets: Vec<_> = bots
                            .iter()
                            .filter(|b| match self.target {
                                RunTarget::AllOnline => b.is_online(),
                                RunTarget::Bot(bid) => b.id == bid,
                            })
                            .cloned()
                            .collect();
                        if targets.is_empty() {
                            app.tasks.err("No bots to run it on (are any online?)");
                        }
                        let mut started = 0;
                        for b in &targets {
                            if crate::macros::run_macro(b, def.clone(), Vec::new()) {
                                started += 1;
                            }
                        }
                        if started > 0 {
                            app.tasks.ok(format!("Started \"{}\" on {started} bot(s)", def.name));
                        }
                    }
                    egui::ComboBox::from_id_salt("macro_target")
                        .selected_text(target_label)
                        .width(170.0)
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut self.target, RunTarget::AllOnline, "All online bots");
                            for b in &bots {
                                ui.selectable_value(&mut self.target, RunTarget::Bot(b.id), b.username());
                            }
                        });
                    let running = crate::macros::running_count(id);
                    if ui
                        .add_enabled(running > 0, egui::Button::new(format!("{}  Stop ({running})", icons::STOP)))
                        .clicked()
                    {
                        crate::macros::stop_macro_everywhere(id);
                    }
                });
            });
            ui.add_space(10.0);

            widgets::two_panes_indexed(ui, 330.0, |ui, pane| {
                if pane == 0 {
                widgets::card(ui, |ui| {
                    widgets::section_title(ui, "Triggers");
                    widgets::hint(ui, "Run automatically when something happens. With no triggers the macro only runs when you start it.");
                    ui.add_space(4.0);
                    let mut remove = None;
                    for (i, t) in def.triggers.iter_mut().enumerate() {
                        ui.horizontal_wrapped(|ui| {
                            let mut kind = trigger_kind_label(t);
                            egui::ComboBox::from_id_salt(("trigger_kind", i))
                                .selected_text(kind)
                                .width(140.0)
                                .show_ui(ui, |ui| {
                                    for k in ["On spawn", "On chat message", "Every N seconds", "On death", "On GUI open"] {
                                        ui.selectable_value(&mut kind, k, k);
                                    }
                                });
                            if kind != trigger_kind_label(t) {
                                *t = match kind {
                                    "On spawn" => Trigger::Spawn,
                                    "On chat message" => Trigger::Chat { pattern: String::new() },
                                    "Every N seconds" => Trigger::Interval { seconds: 60.0 },
                                    "On death" => Trigger::Death,
                                    _ => Trigger::GuiOpen { pattern: String::new() },
                                };
                            }
                            match t {
                                Trigger::Chat { pattern } => {
                                    let valid = regex::Regex::new(pattern).is_ok();
                                    ui.add(
                                        TextEdit::singleline(pattern)
                                            .hint_text("regex, e.g. ^(\\w+) joined")
                                            .desired_width(ui.available_width().clamp(120.0, 220.0))
                                            .text_color(if valid { theme::text() } else { theme::error() }),
                                    );
                                }
                                Trigger::GuiOpen { pattern } => {
                                    ui.add(TextEdit::singleline(pattern).hint_text("title regex (empty = any)").desired_width(200.0));
                                }
                                Trigger::Interval { seconds } => {
                                    ui.add(egui::DragValue::new(seconds).range(0.5..=86_400.0).speed(1.0).suffix(" s"));
                                }
                                Trigger::Spawn | Trigger::Death => {}
                            }
                            if widgets::tool_button(ui, icons::X, "Remove trigger").clicked() {
                                remove = Some(i);
                            }
                        });
                    }
                    if let Some(i) = remove {
                        def.triggers.remove(i);
                    }
                    if ui.button(format!("{}  Add trigger", icons::PLUS)).clicked() {
                        def.triggers.push(Trigger::Spawn);
                    }
                    ui.add_space(8.0);
                    widgets::section_title(ui, "Repeat");
                    ui.horizontal_wrapped(|ui| {
                        let mut mode = match def.repeat {
                            Repeat::Once => 0,
                            Repeat::Times { .. } => 1,
                            Repeat::Forever => 2,
                        };
                        ui.radio_value(&mut mode, 0, "Once");
                        ui.radio_value(&mut mode, 1, "Times");
                        ui.radio_value(&mut mode, 2, "Until stopped");
                        def.repeat = match (mode, def.repeat) {
                            (0, _) => Repeat::Once,
                            (1, Repeat::Times { count }) => {
                                let mut c = count;
                                ui.add(egui::DragValue::new(&mut c).range(1..=1_000_000));
                                Repeat::Times { count: c }
                            }
                            (1, _) => Repeat::Times { count: 5 },
                            _ => Repeat::Forever,
                        };
                    });
                    ui.add_space(8.0);
                    widgets::section_title(ui, "Only on these bots");
                    ui.add(
                        TextEdit::singleline(&mut def.bot_filter)
                            .hint_text("usernames, comma separated (empty = every bot)")
                            .desired_width(f32::INFINITY),
                    );
                });

                } else {
                widgets::card(ui, |ui| {
                    widgets::section_title(ui, "Placeholders");
                    for (ph, desc) in [
                        ("$0, $1, $2 …", "chat/GUI trigger regex captures"),
                        ("{name}", "the bot's username"),
                        ("{x} {y} {z}", "the bot's block position"),
                        ("{health} {food}", "current health and food"),
                        ("{server}", "the server address"),
                    ] {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(ph).monospace().color(theme::warning()));
                            ui.label(RichText::new(desc).size(12.0).color(theme::text_dim()));
                        });
                    }
                    ui.add_space(6.0);
                    widgets::hint(ui, "Lines starting with # are comments. A failing line stops the macro.");
                });
                }
            });
            ui.add_space(10.0);

            widgets::card(ui, |ui| {
                ui.horizontal(|ui| {
                    widgets::section_title(ui, "Lines");
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.menu_button(format!("{}  Insert command", icons::PLUS), |ui| {
                            ScrollArea::vertical().max_height(360.0).show(ui, |ui| {
                                let mut cat = "";
                                for c in COMMANDS {
                                    if c.category != cat {
                                        cat = c.category;
                                        ui.label(RichText::new(cat).size(11.0).strong().color(theme::text_faint()));
                                    }
                                    if ui
                                        .button(RichText::new(format!("{prefix}{}", c.usage)).monospace().size(12.0))
                                        .on_hover_text(c.help)
                                        .clicked()
                                    {
                                        if !def.body.is_empty() && !def.body.ends_with('\n') {
                                            def.body.push('\n');
                                        }
                                        def.body.push_str(&format!("{prefix}{}\n", c.name));
                                        ui.close();
                                    }
                                }
                            });
                        });
                    });
                });
                editor::code_editor(ui, egui::Id::new(("macro_body", id)), &mut def.body, Lang::Macro, &prefix, 14);
            });
        });

        if def.name != original.name
            || def.enabled != original.enabled
            || def.body != original.body
            || def.triggers != original.triggers
            || def.repeat != original.repeat
            || def.bot_filter != original.bot_filter
        {
            app.store.update(|c| {
                if let Some(m) = c.macros.iter_mut().find(|m| m.id == id) {
                    *m = def;
                }
            });
        }

        if let Some(del) = self.confirm_delete {
            let name = macros
                .iter()
                .find(|m| m.id == del)
                .map(|m| m.name.clone())
                .unwrap_or_default();
            let modal =
                egui::Modal::new(egui::Id::new("confirm_delete_macro")).show(ui.ctx(), |ui| {
                    ui.set_width(340.0);
                    ui.label(
                        RichText::new(format!("Delete \"{name}\"?"))
                            .size(17.0)
                            .strong(),
                    );
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if widgets::danger_button(ui, &format!("{}  Delete", icons::TRASH))
                            .clicked()
                        {
                            crate::macros::stop_macro_everywhere(del);
                            app.store.update(|c| {
                                c.macros.retain(|m| m.id != del);
                                if c.launch.spawn_macro == Some(del) {
                                    c.launch.spawn_macro = None;
                                }
                            });
                            self.confirm_delete = None;
                            self.selected = None;
                        }
                        if ui.button("Cancel").clicked() {
                            self.confirm_delete = None;
                        }
                    });
                });
            if modal.should_close() {
                self.confirm_delete = None;
            }
        }
    }
}
