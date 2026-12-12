//! The Scripts page: a Rhai script editor with an API reference.

use std::time::{Duration, Instant};

use eframe::egui::{self, Align, Key, Layout, Modifiers, RichText, ScrollArea, TextEdit, Ui};

use super::{
    AppCtx, ToastKind,
    editor::{self, Lang},
    icons, theme, widgets,
};
use crate::config::ConfigStore;

#[derive(Clone, Copy, PartialEq, Eq)]
enum RunTarget {
    AllOnline,
    Bot(u64),
}

pub struct ScriptsPage {
    files: Vec<String>,
    last_scan: Instant,
    open: Option<String>,
    text: String,
    saved_text: String,
    new_name: String,
    target: RunTarget,
    syntax: Option<Result<(), String>>,
    confirm_delete: Option<String>,
    rename_to: Option<String>,
    show_reference: bool,
    /// The reference as a window, on windows too narrow for the side panel.
    reference_window: bool,
    reference_filter: String,
}

impl ScriptsPage {
    pub fn new(store: &ConfigStore) -> Self {
        let files = crate::script::list_scripts(&store.paths.scripts_dir);
        Self {
            files,
            last_scan: Instant::now(),
            open: None,
            text: String::new(),
            saved_text: String::new(),
            new_name: String::new(),
            target: RunTarget::AllOnline,
            syntax: None,
            confirm_delete: None,
            rename_to: None,
            show_reference: true,
            reference_window: false,
            reference_filter: String::new(),
        }
    }

    /// Save unsaved edits (called when the app closes).
    pub fn flush(&mut self, store: &ConfigStore) {
        if let (true, Some(name)) = (self.dirty(), self.open.clone()) {
            let path = store.paths.scripts_dir.join(&name);
            if let Err(e) = crate::config::write_atomic(&path, self.text.as_bytes()) {
                tracing::error!("saving {name} on exit failed: {e:#}");
            }
        }
    }

    fn dirty(&self) -> bool {
        self.open.is_some() && self.text != self.saved_text
    }

    fn rescan(&mut self, app: &AppCtx) {
        self.files = crate::script::list_scripts(&app.store.paths.scripts_dir);
        self.last_scan = Instant::now();
    }

    fn open_file(&mut self, app: &AppCtx, name: &str) {
        let path = app.store.paths.scripts_dir.join(name);
        match std::fs::read_to_string(&path) {
            Ok(text) => {
                self.open = Some(name.to_owned());
                self.saved_text = text.clone();
                self.text = text;
                self.syntax = None;
                self.rename_to = None;
            }
            Err(e) => app.tasks.err(format!("Couldn't open {name}: {e}")),
        }
    }

    fn save(&mut self, app: &AppCtx) -> bool {
        let Some(name) = self.open.clone() else {
            return false;
        };
        let path = app.store.paths.scripts_dir.join(&name);
        match crate::config::write_atomic(&path, self.text.as_bytes()) {
            Ok(()) => {
                self.saved_text = self.text.clone();
                self.syntax = Some(crate::script::check_syntax(&self.text));
                true
            }
            Err(e) => {
                app.tasks.err(format!("Saving {name} failed: {e:#}"));
                false
            }
        }
    }

    pub fn ui(&mut self, ui: &mut Ui, app: &AppCtx) {
        if self.last_scan.elapsed() > Duration::from_secs(2) {
            self.rescan(app);
        }
        if self.open.is_none()
            && let Some(first) = self.files.first().cloned()
        {
            self.open_file(app, &first);
        }

        widgets::page_header(
            ui,
            icons::CODE,
            "Scripts",
            "Automate bots with Rhai, a small JavaScript-like language. Files live in the scripts folder.",
        );

        let width = ui.available_width();
        let narrow = width < 760.0;
        // the reference only fits beside the editor on wide windows
        let reference_beside = width >= 1150.0;

        // ---------------- file list ----------------
        if narrow {
            self.file_picker(ui, app);
            ui.add_space(6.0);
        } else {
            egui::SidePanel::left("script_files")
                .resizable(true)
                .default_width(210.0)
                .width_range(180.0..=320.0)
                .frame(egui::Frame::new().inner_margin(egui::Margin {
                    left: 0,
                    right: 12,
                    top: 0,
                    bottom: 0,
                }))
                .show_inside(ui, |ui| self.file_list(ui, app));
        }

        // ---------------- API reference ----------------
        if self.reference_window && !reference_beside {
            // no room beside the editor: a window over it
            let mut open = true;
            let screen = ui.ctx().content_rect();
            egui::Window::new(format!("{}  API reference", icons::BOOK_OPEN))
                .id(egui::Id::new("script_reference_window"))
                .open(&mut open)
                .default_size([(screen.width() - 40.0).min(380.0), screen.height() * 0.7])
                .constrain(true)
                .collapsible(false)
                .show(ui.ctx(), |ui| self.reference(ui));
            if !open {
                self.reference_window = false;
            }
        } else if self.show_reference && reference_beside {
            egui::SidePanel::right("script_reference")
                .resizable(true)
                .default_width(320.0)
                .width_range(240.0..=520.0)
                .frame(egui::Frame::new().inner_margin(egui::Margin {
                    left: 12,
                    right: 0,
                    top: 0,
                    bottom: 0,
                }))
                .show_inside(ui, |ui| self.reference(ui));
        }

        let left = if narrow { 0.0 } else { widgets::PANEL_GAP };
        let right = if self.show_reference && reference_beside {
            widgets::PANEL_GAP
        } else {
            0.0
        };
        widgets::beside_panels(ui, left, right, |ui| self.editor(ui, app, reference_beside));
    }

    fn editor(&mut self, ui: &mut Ui, app: &AppCtx, reference_beside: bool) {
        // ---------------- editor ----------------
        let Some(name) = self.open.clone() else {
            widgets::empty_state(
                ui,
                icons::FILE_CODE,
                "No script open",
                "Create a new script on the left.",
            );
            return;
        };

        let save_shortcut = ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::S));
        if save_shortcut && self.save(app) {
            app.tasks.ok(format!("Saved {name}"));
        }

        let tight = ui.available_width() < 560.0;
        let title_row = |this: &mut Self, ui: &mut Ui| {
            ui.label(
                RichText::new(icons::FILE_CODE)
                    .color(theme::accent())
                    .size(18.0),
            );
            match &mut this.rename_to {
                Some(new) => {
                    ui.add(TextEdit::singleline(new).desired_width(180.0));
                    if ui.button("Rename").clicked() {
                        let new = new.trim().to_owned();
                        let new = if new.to_lowercase().ends_with(".rhai") {
                            new
                        } else {
                            format!("{new}.rhai")
                        };
                        if new.contains(['/', '\\']) || new.contains("..") || new.len() <= 5 {
                            app.tasks.err("Invalid file name");
                        } else {
                            let dir = &app.store.paths.scripts_dir;
                            if dir.join(&new).exists() {
                                app.tasks.err(format!("{new} already exists"));
                            } else if let Err(e) = std::fs::rename(dir.join(&name), dir.join(&new))
                            {
                                app.tasks.err(format!("Rename failed: {e}"));
                            } else {
                                this.open = Some(new);
                                this.rescan(app);
                            }
                        }
                        this.rename_to = None;
                    }
                    if ui.button("Cancel").clicked() {
                        this.rename_to = None;
                    }
                }
                None => {
                    ui.label(RichText::new(&name).size(16.0).strong());
                    if this.dirty() {
                        ui.label(
                            RichText::new("● unsaved")
                                .size(12.0)
                                .color(theme::warning()),
                        );
                    }
                    if widgets::tool_button(ui, icons::PENCIL_SIMPLE, "Rename").clicked() {
                        this.rename_to = Some(name.trim_end_matches(".rhai").to_owned());
                    }
                }
            }
        };
        let file_buttons = |this: &mut Self, ui: &mut Ui| {
            let api = format!("{}  API", icons::BOOK_OPEN);
            if reference_beside {
                ui.toggle_value(&mut this.show_reference, api);
            } else {
                ui.toggle_value(&mut this.reference_window, api);
            }
            if widgets::tool_button(ui, icons::TRASH, "Delete script").clicked() {
                this.confirm_delete = Some(name.clone());
            }
            if ui
                .add_enabled(
                    this.dirty(),
                    egui::Button::new(format!("{}  Revert", icons::ARROW_BEND_UP_LEFT)),
                )
                .clicked()
            {
                this.text = this.saved_text.clone();
            }
            if ui
                .add_enabled(
                    this.dirty(),
                    egui::Button::new(format!("{}  Save", icons::FLOPPY_DISK)),
                )
                .on_hover_text("Ctrl+S")
                .clicked()
                && this.save(app)
            {
                app.tasks.ok(format!("Saved {name}"));
            }
            if ui.button(format!("{}  Check", icons::CHECK)).clicked() {
                this.syntax = Some(crate::script::check_syntax(&this.text));
            }
        };
        if tight {
            ui.horizontal(|ui| title_row(self, ui));
            ui.horizontal_wrapped(|ui| file_buttons(self, ui));
        } else {
            ui.horizontal(|ui| {
                title_row(self, ui);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    file_buttons(self, ui)
                });
            });
        }

        // run bar
        ui.horizontal_wrapped(|ui| {
            let bots = app.bots.bots();
            if let RunTarget::Bot(bid) = self.target
                && !bots.iter().any(|b| b.id == bid)
            {
                self.target = RunTarget::AllOnline;
            }
            if widgets::primary_button(ui, &format!("{}  Run on", icons::PLAY)).clicked() {
                if self.dirty() {
                    self.save(app);
                }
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
                let mut ok = 0;
                for b in &targets {
                    match crate::script::start(b, &name, self.text.clone()) {
                        Ok(_) => ok += 1,
                        Err(e) => {
                            app.tasks.err(format!("{e:#}"));
                            break;
                        }
                    }
                }
                if ok > 0 {
                    app.tasks.ok(format!("Started {name} on {ok} bot(s)"));
                }
            }
            let label = match self.target {
                RunTarget::AllOnline => "All online bots".to_owned(),
                RunTarget::Bot(bid) => bots
                    .iter()
                    .find(|b| b.id == bid)
                    .map(|b| b.username())
                    .unwrap_or_default(),
            };
            egui::ComboBox::from_id_salt("script_target")
                .selected_text(label)
                .width(170.0)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.target, RunTarget::AllOnline, "All online bots");
                    for b in &bots {
                        ui.selectable_value(&mut self.target, RunTarget::Bot(b.id), b.username());
                    }
                });
            let running: Vec<_> = crate::script::all_running()
                .into_iter()
                .filter(|r| r.2 == name)
                .collect();
            if ui
                .add_enabled(
                    !running.is_empty(),
                    egui::Button::new(format!("{}  Stop ({})", icons::STOP, running.len())),
                )
                .clicked()
            {
                for r in running {
                    crate::script::stop_id(r.0);
                }
            }
            match &self.syntax {
                Some(Ok(())) => {
                    ui.label(
                        RichText::new(format!("{} No syntax errors", icons::CHECK_CIRCLE))
                            .color(theme::success())
                            .size(12.5),
                    );
                }
                Some(Err(e)) => {
                    ui.label(
                        RichText::new(format!("{} {e}", icons::WARNING_CIRCLE))
                            .color(theme::error())
                            .size(12.5),
                    );
                }
                None => {}
            }
        });
        ui.add_space(4.0);

        let changed = ScrollArea::vertical()
            .auto_shrink([false, false])
            .min_scrolled_width(0.0)
            .id_salt(("script_scroll", &name))
            .show(ui, |ui| {
                let rows = ((ui.available_height() / 18.0) as usize).max(12);
                editor::code_editor(
                    ui,
                    egui::Id::new(("script_editor", &name)),
                    &mut self.text,
                    Lang::Rhai,
                    "",
                    rows,
                )
                .changed()
            })
            .inner;
        if changed {
            self.syntax = None;
        }

        self.delete_dialog(ui, app);
    }

    /// The file list as a drop-down, for narrow windows.
    fn file_picker(&mut self, ui: &mut Ui, app: &AppCtx) {
        ui.horizontal_wrapped(|ui| {
            let current = self
                .open
                .clone()
                .unwrap_or_else(|| "Choose a script".into());
            let files = self.files.clone();
            let mut pick = None;
            egui::ComboBox::from_id_salt("script_picker")
                .selected_text(format!("{}  {current}", icons::FILE_CODE))
                .width((ui.available_width() - 200.0).clamp(140.0, 320.0))
                .show_ui(ui, |ui| {
                    for f in &files {
                        if ui
                            .selectable_label(self.open.as_deref() == Some(f.as_str()), f)
                            .clicked()
                        {
                            pick = Some(f.clone());
                        }
                    }
                });
            if let Some(f) = pick
                && self.open.as_deref() != Some(f.as_str())
            {
                if self.dirty() {
                    self.save(app);
                    app.tasks.toast(ToastKind::Info, "Saved your changes");
                }
                self.open_file(app, &f);
            }
            ui.menu_button(format!("{}  New", icons::FILE_PLUS), |ui| {
                ui.set_min_width(220.0);
                self.new_file_row(ui, app);
            });
            if widgets::tool_button(ui, icons::FOLDER_OPEN, "Open the scripts folder").clicked() {
                let _ = open::that(&app.store.paths.scripts_dir);
            }
            let running = crate::script::all_running().len();
            if running > 0 {
                ui.label(
                    RichText::new(format!("{} {running} running", icons::LIGHTNING))
                        .size(12.0)
                        .color(theme::purple()),
                );
            }
        });
    }

    fn new_file_row(&mut self, ui: &mut Ui, app: &AppCtx) {
        ui.horizontal(|ui| {
            let resp = ui.add(TextEdit::singleline(&mut self.new_name).hint_text("new_script").desired_width(110.0));
            let enter = resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            if (ui.button(format!("{} New", icons::FILE_PLUS)).clicked() || enter) && !self.new_name.trim().is_empty() {
                let base = self.new_name.trim().trim_end_matches(".rhai").to_owned();
                if base.contains(['/', '\\']) || base.contains("..") {
                    app.tasks.err("Invalid file name");
                } else {
                    let name = format!("{base}.rhai");
                    let path = app.store.paths.scripts_dir.join(&name);
                    if path.exists() {
                        app.tasks.err(format!("{name} already exists"));
                    } else {
                        let template = "// New script\nlog(`Hello from ${username()}!`);\n\nloop {\n    // your code here\n    sleep(1000);\n}\n";
                        match std::fs::write(&path, template) {
                            Ok(()) => {
                                if self.dirty() {
                                    self.save(app);
                                }
                                self.new_name.clear();
                                self.rescan(app);
                                self.open_file(app, &name);
                            }
                            Err(e) => app.tasks.err(format!("Couldn't create {name}: {e}")),
                        }
                    }
                }
            }
        });
    }

    fn file_list(&mut self, ui: &mut Ui, app: &AppCtx) {
        self.new_file_row(ui, app);
        ui.horizontal(|ui| {
            if ui
                .small_button(format!("{} Open folder", icons::FOLDER_OPEN))
                .clicked()
            {
                let _ = open::that(&app.store.paths.scripts_dir);
            }
            if ui
                .small_button(format!("{} Refresh", icons::ARROWS_CLOCKWISE))
                .clicked()
            {
                self.rescan(app);
            }
        });
        ui.add_space(6.0);
        let files = self.files.clone();
        ScrollArea::vertical()
            .max_height(ui.available_height() * 0.6)
            .id_salt("script_file_list")
            .show(ui, |ui| {
                for f in &files {
                    let selected = self.open.as_deref() == Some(f.as_str());
                    let running = crate::script::all_running()
                        .iter()
                        .filter(|r| &r.2 == f)
                        .count();
                    let text = if running > 0 {
                        format!("{}  {f}  ({running})", icons::FILE_CODE)
                    } else {
                        format!("{}  {f}", icons::FILE_CODE)
                    };
                    let clicked = ui
                        .with_layout(Layout::top_down_justified(Align::LEFT), |ui| {
                            ui.selectable_label(selected, text)
                        })
                        .inner
                        .clicked();
                    if clicked && !selected {
                        if self.dirty() {
                            self.save(app);
                            app.tasks.toast(ToastKind::Info, "Saved your changes");
                        }
                        self.open_file(app, f);
                    }
                }
                if files.is_empty() {
                    widgets::hint(ui, "No scripts yet.");
                }
            });
        ui.add_space(10.0);
        widgets::section_title(ui, "Running");
        let running = crate::script::all_running();
        if running.is_empty() {
            widgets::hint(ui, "Nothing running.");
        }
        ScrollArea::vertical()
            .id_salt("running_scripts")
            .show(ui, |ui| {
                for (id, bot_id, name, elapsed) in running {
                    let bot_name = app
                        .bots
                        .get(bot_id)
                        .map(|b| b.username())
                        .unwrap_or_else(|| "?".into());
                    ui.horizontal(|ui| {
                        ui.add(egui::Spinner::new().size(11.0));
                        ui.label(RichText::new(format!("{name} · {bot_name}")).size(12.0));
                        ui.label(
                            RichText::new(format!("{}s", elapsed.as_secs()))
                                .size(11.0)
                                .color(theme::text_faint()),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if widgets::tool_button(ui, icons::STOP, "Stop").clicked() {
                                crate::script::stop_id(id);
                            }
                        });
                    });
                }
            });
    }

    fn reference(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.label(RichText::new(format!("{}  API reference", icons::BOOK_OPEN)).strong());
        });
        ui.add(
            TextEdit::singleline(&mut self.reference_filter)
                .hint_text(format!("{}  Search functions", icons::MAGNIFYING_GLASS))
                .desired_width(f32::INFINITY),
        );
        ui.add_space(4.0);
        let filter = self.reference_filter.to_lowercase();
        ScrollArea::vertical().auto_shrink([false, false]).id_salt("api_ref").show(ui, |ui| {
            for (section, entries) in crate::script::API_REFERENCE {
                let matching: Vec<_> = entries
                    .iter()
                    .filter(|(sig, desc)| {
                        filter.is_empty() || sig.to_lowercase().contains(&filter) || desc.to_lowercase().contains(&filter)
                    })
                    .collect();
                if matching.is_empty() {
                    continue;
                }
                egui::CollapsingHeader::new(RichText::new(*section).strong())
                    .default_open(true)
                    .show(ui, |ui| {
                        for (sig, desc) in matching {
                            ui.label(RichText::new(*sig).monospace().size(12.0).color(theme::info()));
                            ui.label(RichText::new(*desc).size(12.0).color(theme::text_dim()));
                            ui.add_space(3.0);
                        }
                    });
            }
            ui.add_space(8.0);
            egui::CollapsingHeader::new(RichText::new("Language basics").strong())
                .default_open(filter.is_empty())
                .show(ui, |ui| {
                    ui.label(
                        RichText::new(
                            "let x = 5;\nif x > 3 { log(\"big\"); } else { log(\"small\"); }\nfor i in 0..10 { print(i); }\nwhile health() > 5 { sleep(100); }\nloop { if gui_open() { break; } sleep(50); }\nlet items = inventory();\nfor it in items { print(`${it.name} x${it.count}`); }\nfn greet(name) { chat(`Hi ${name}!`); }",
                        )
                        .monospace()
                        .size(12.0),
                    );
                    ui.add_space(4.0);
                    widgets::hint(
                        ui,
                        "Strings in backticks support ${...}. Maps use #{ key: value }. A script ends when it reaches the end or when you press Stop.",
                    );
                });
        });
    }

    fn delete_dialog(&mut self, ui: &mut Ui, app: &AppCtx) {
        let Some(name) = self.confirm_delete.clone() else {
            return;
        };
        let modal = egui::Modal::new(egui::Id::new("confirm_delete_script")).show(ui.ctx(), |ui| {
            ui.set_width(340.0);
            ui.label(RichText::new(format!("Delete {name}?")).size(17.0).strong());
            ui.label("The file is removed from the scripts folder.");
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                if widgets::danger_button(ui, &format!("{}  Delete", icons::TRASH)).clicked() {
                    for r in crate::script::all_running()
                        .into_iter()
                        .filter(|r| r.2 == name)
                    {
                        crate::script::stop_id(r.0);
                    }
                    match std::fs::remove_file(app.store.paths.scripts_dir.join(&name)) {
                        Ok(()) => {
                            if self.open.as_deref() == Some(name.as_str()) {
                                self.open = None;
                                self.text.clear();
                                self.saved_text.clear();
                            }
                            self.rescan(app);
                        }
                        Err(e) => app.tasks.err(format!("Couldn't delete {name}: {e}")),
                    }
                    self.confirm_delete = None;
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
