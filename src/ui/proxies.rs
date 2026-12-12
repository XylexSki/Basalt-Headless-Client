//! The Proxies page.

use eframe::egui::{self, Align, Layout, RichText, ScrollArea, TextEdit, Ui};
use uuid::Uuid;

use super::{AppCtx, ToastKind, icons, theme, widgets};
use crate::config::{ProxyEntry, ProxyKind};

pub struct ProxiesPage {
    kind: ProxyKind,
    name: String,
    host: String,
    port: String,
    username: String,
    password: String,
    editing: Option<Uuid>,
    bulk: String,
    bulk_kind: ProxyKind,
    test_target: String,
    confirm_delete: Option<Vec<Uuid>>,
}

impl Default for ProxiesPage {
    fn default() -> Self {
        Self {
            kind: ProxyKind::Socks5,
            name: String::new(),
            host: String::new(),
            port: String::new(),
            username: String::new(),
            password: String::new(),
            editing: None,
            bulk: String::new(),
            bulk_kind: ProxyKind::Socks5,
            test_target: String::new(),
            confirm_delete: None,
        }
    }
}

impl ProxiesPage {
    pub fn ui(&mut self, ui: &mut Ui, app: &AppCtx) {
        let count = app.store.read().proxies.len();
        widgets::page_header(
            ui,
            icons::GLOBE,
            "Proxies",
            &format!(
                "{count} saved. SOCKS5, SOCKS4 and HTTP (CONNECT) proxies work for server connections and logins."
            ),
        );
        if self.test_target.is_empty() {
            let server = app.store.read().launch.server.trim().to_owned();
            self.test_target = if server.is_empty() || server == "localhost" {
                "example.com:80".into()
            } else if server.contains(':') {
                server
            } else {
                format!("{server}:25565")
            };
        }
        ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                widgets::two_panes_indexed(ui, 330.0, |ui, pane| {
                    if pane == 0 {
                        self.single_form(ui, app);
                    } else {
                        self.bulk_form(ui, app);
                    }
                });
                ui.add_space(14.0);
                self.list(ui, app);
            });
        self.delete_dialog(ui, app);
    }

    fn single_form(&mut self, ui: &mut Ui, app: &AppCtx) {
        widgets::card(ui, |ui| {
            widgets::section_title(
                ui,
                if self.editing.is_some() {
                    "Edit proxy"
                } else {
                    "Add a proxy"
                },
            );
            widgets::form_row(ui, "Type", |ui| {
                let options: Vec<(ProxyKind, &str)> =
                    ProxyKind::ALL.iter().map(|k| (*k, k.label())).collect();
                widgets::segmented(ui, &mut self.kind, &options);
            });
            widgets::form_row(ui, "Host", |ui| {
                let w = (ui.available_width() - 76.0).clamp(110.0, 220.0);
                let r = widgets::text_field(ui, &mut self.host, "1.2.3.4 or proxy.example.com", w);
                // pasting a whole proxy line into the host field fills everything
                let pasted =
                    ui.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Paste(_))));
                if r.changed()
                    && pasted
                    && self.host.contains(':')
                    && let Ok(p) = crate::proxy::parse_proxy_line(&self.host, self.kind)
                {
                    self.kind = p.kind;
                    self.host = p.host;
                    self.port = p.port.to_string();
                    if !p.username.is_empty() {
                        self.username = p.username;
                        self.password = p.password;
                    }
                }
                widgets::text_field(ui, &mut self.port, "port", 60.0);
            });
            widgets::form_row(ui, "Username", |ui| {
                let w = ui.available_width().clamp(110.0, 220.0);
                widgets::text_field(ui, &mut self.username, "optional", w);
            });
            widgets::form_row(ui, "Password", |ui| {
                let w = ui.available_width().clamp(110.0, 220.0);
                widgets::password_field(ui, &mut self.password, "optional", w);
            });
            widgets::form_row(ui, "Name", |ui| {
                let w = ui.available_width().clamp(110.0, 220.0);
                widgets::text_field(ui, &mut self.name, "optional label", w);
            });
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                let label = if self.editing.is_some() {
                    format!("{}  Save changes", icons::FLOPPY_DISK)
                } else {
                    format!("{}  Add proxy", icons::PLUS)
                };
                if widgets::primary_button(ui, &label).clicked() {
                    match self.build_entry() {
                        Ok(mut entry) => {
                            if let Some(id) = self.editing {
                                entry.id = id;
                                app.store.update(|c| {
                                    if let Some(p) = c.proxies.iter_mut().find(|p| p.id == id) {
                                        *p = entry;
                                    }
                                });
                                app.tasks.ok("Proxy updated");
                            } else {
                                let label = entry.display_name();
                                app.store.update(|c| c.proxies.push(entry));
                                app.tasks.ok(format!("Added {label}"));
                            }
                            self.clear_form();
                        }
                        Err(e) => app.tasks.err(e),
                    }
                }
                if self.editing.is_some() && ui.button("Cancel").clicked() {
                    self.clear_form();
                }
            });
        });
    }

    fn build_entry(&self) -> Result<ProxyEntry, String> {
        let host = self.host.trim();
        if host.is_empty() {
            return Err("Enter the proxy host".into());
        }
        let port: u16 = self
            .port
            .trim()
            .parse()
            .ok()
            .filter(|p| *p > 0)
            .ok_or_else(|| "Enter a valid port (1-65535)".to_owned())?;
        Ok(ProxyEntry {
            id: Uuid::new_v4(),
            name: self.name.trim().to_owned(),
            kind: self.kind,
            host: host.trim_matches(['[', ']']).to_owned(),
            port,
            username: self.username.trim().to_owned(),
            password: self.password.clone(),
            last_test: None,
            last_ok: None,
        })
    }

    fn clear_form(&mut self) {
        self.editing = None;
        self.name.clear();
        self.host.clear();
        self.port.clear();
        self.username.clear();
        self.password.clear();
    }

    fn bulk_form(&mut self, ui: &mut Ui, app: &AppCtx) {
        widgets::card(ui, |ui| {
            widgets::section_title(ui, "Import a list");
            widgets::hint(
                ui,
                "One per line: host:port, host:port:user:pass, user:pass@host:port or socks5://user:pass@host:port",
            );
            ui.add(
                TextEdit::multiline(&mut self.bulk)
                    .hint_text("socks5://user:pass@1.2.3.4:1080\n5.6.7.8:3128:user:pass")
                    .desired_rows(6)
                    .desired_width(f32::INFINITY)
                    .font(theme::mono(12.5)),
            );
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Lines without a scheme are").color(theme::text_dim()));
                egui::ComboBox::from_id_salt("bulk_kind")
                    .selected_text(self.bulk_kind.label())
                    .width(90.0)
                    .show_ui(ui, |ui| {
                        for k in ProxyKind::ALL {
                            ui.selectable_value(&mut self.bulk_kind, k, k.label());
                        }
                    });
                if widgets::primary_button_enabled(
                    ui,
                    !self.bulk.trim().is_empty(),
                    &format!("{}  Import", icons::DOWNLOAD_SIMPLE),
                )
                .clicked()
                {
                    let mut added = Vec::new();
                    let mut errors = Vec::new();
                    for (i, line) in self.bulk.lines().enumerate() {
                        let line = line.trim();
                        if line.is_empty() || line.starts_with('#') {
                            continue;
                        }
                        match crate::proxy::parse_proxy_line(line, self.bulk_kind) {
                            Ok(p) => added.push(p),
                            Err(e) => errors.push(format!("line {}: {e}", i + 1)),
                        }
                    }
                    let n = added.len();
                    if n > 0 {
                        app.store.update(|c| {
                            for p in added {
                                let dup = c.proxies.iter().any(|x| {
                                    x.host == p.host
                                        && x.port == p.port
                                        && x.username == p.username
                                        && x.kind == p.kind
                                });
                                if !dup {
                                    c.proxies.push(p);
                                }
                            }
                        });
                        app.tasks.ok(format!("Imported {n} proxies"));
                        self.bulk.clear();
                    }
                    if !errors.is_empty() {
                        app.tasks.toast(
                            ToastKind::Warning,
                            format!(
                                "{} lines skipped: {}",
                                errors.len(),
                                errors.into_iter().take(3).collect::<Vec<_>>().join("; ")
                            ),
                        );
                    }
                }
            });
        });
    }

    fn list(&mut self, ui: &mut Ui, app: &AppCtx) {
        let proxies = app.store.read().proxies.clone();
        let accounts = app.store.read().accounts.clone();
        let narrow = widgets::is_narrow(ui);
        let toolbar = |this: &mut Self, ui: &mut Ui| {
            let failed: Vec<Uuid> = proxies
                .iter()
                .filter(|p| p.last_ok == Some(false))
                .map(|p| p.id)
                .collect();
            if ui
                .add_enabled(
                    !failed.is_empty(),
                    egui::Button::new(format!("{}  Remove failed", icons::BROOM)),
                )
                .clicked()
            {
                this.confirm_delete = Some(failed);
            }
            if ui
                .add_enabled(
                    !proxies.is_empty() && !accounts.is_empty(),
                    egui::Button::new(format!("{}  Spread over accounts", icons::SHUFFLE)),
                )
                .on_hover_text(
                    "Give each account a proxy, rotating through the list (working proxies first)",
                )
                .clicked()
            {
                let mut usable: Vec<Uuid> = proxies
                    .iter()
                    .filter(|p| p.last_ok != Some(false))
                    .map(|p| p.id)
                    .collect();
                if usable.is_empty() {
                    usable = proxies.iter().map(|p| p.id).collect();
                }
                app.store.update(|c| {
                    for (i, a) in c.accounts.iter_mut().enumerate() {
                        a.proxy = Some(usable[i % usable.len()]);
                    }
                });
                app.tasks.ok(format!(
                    "Assigned {} proxies to {} accounts",
                    usable.len(),
                    accounts.len()
                ));
            }
            let busy = app.tasks.any_busy_with_prefix("proxytest:");
            if ui
                .add_enabled(
                    !busy && !proxies.is_empty(),
                    egui::Button::new(format!("{}  Test all", icons::PULSE)),
                )
                .clicked()
            {
                for p in &proxies {
                    this.test(app, p.id);
                }
            }
            ui.add(TextEdit::singleline(&mut this.test_target).desired_width(170.0))
                    .on_hover_text("Where tests connect to (host:port). Use your Minecraft server to check it's reachable.");
            ui.label(RichText::new("Test target").color(theme::text_dim()));
        };
        if narrow {
            ui.label(RichText::new("Saved proxies").size(16.0).strong());
            ui.with_layout(
                Layout::right_to_left(Align::Min).with_main_wrap(true),
                |ui| toolbar(self, ui),
            );
        } else {
            ui.horizontal(|ui| {
                ui.label(RichText::new("Saved proxies").size(16.0).strong());
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| toolbar(self, ui));
            });
        }
        ui.add_space(6.0);
        if proxies.is_empty() {
            widgets::card(ui, |ui| {
                widgets::empty_state(
                    ui,
                    icons::GLOBE,
                    "No proxies",
                    "Add proxies to connect bots through different IPs.",
                );
            });
            return;
        }
        widgets::card(ui, |ui| {
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
            // a table: scrolls sideways when the window is too narrow
            ScrollArea::horizontal()
                .id_salt("proxy_table")
                .show(ui, |ui| {
                    egui::Grid::new("proxy_grid")
                        .num_columns(7)
                        .spacing([14.0, 8.0])
                        .striped(true)
                        .show(ui, |ui| {
                            for h in ["", "Proxy", "Type", "Auth", "Last test", "Accounts", ""] {
                                ui.label(
                                    RichText::new(h)
                                        .size(11.5)
                                        .strong()
                                        .color(theme::text_faint()),
                                );
                            }
                            ui.end_row();
                            for p in &proxies {
                                let (icon, color) = widgets::ok_err_icon(p.last_ok);
                                ui.label(RichText::new(icon).color(color).size(16.0));
                                ui.vertical(|ui| {
                                    ui.spacing_mut().item_spacing.y = 0.0;
                                    ui.label(RichText::new(p.display_name()).strong());
                                    if !p.name.is_empty() {
                                        ui.label(
                                            RichText::new(format!("{}:{}", p.host, p.port))
                                                .size(11.0)
                                                .color(theme::text_faint()),
                                        );
                                    }
                                });
                                widgets::pill(ui, p.kind.label(), theme::info());
                                ui.label(if p.username.is_empty() {
                                    "—".to_owned()
                                } else {
                                    p.username.clone()
                                });
                                let test =
                                    p.last_test.clone().unwrap_or_else(|| "not tested".into());
                                let short: String = test.chars().take(40).collect();
                                ui.label(RichText::new(short).size(12.0).color(
                                    if p.last_ok == Some(false) {
                                        theme::error()
                                    } else {
                                        theme::text_dim()
                                    },
                                ))
                                .on_hover_text(test);
                                let used =
                                    accounts.iter().filter(|a| a.proxy == Some(p.id)).count();
                                ui.label(used.to_string());
                                ui.horizontal(|ui| {
                                    if app.tasks.is_busy(&format!("proxytest:{}", p.id)) {
                                        ui.add(egui::Spinner::new().size(16.0));
                                    } else if widgets::tool_button(ui, icons::PULSE, "Test")
                                        .clicked()
                                    {
                                        self.test(app, p.id);
                                    }
                                    if widgets::tool_button(ui, icons::PENCIL_SIMPLE, "Edit")
                                        .clicked()
                                    {
                                        self.editing = Some(p.id);
                                        self.kind = p.kind;
                                        self.name = p.name.clone();
                                        self.host = p.host.clone();
                                        self.port = p.port.to_string();
                                        self.username = p.username.clone();
                                        self.password = p.password.clone();
                                    }
                                    if widgets::tool_button(ui, icons::TRASH, "Delete").clicked() {
                                        self.confirm_delete = Some(vec![p.id]);
                                    }
                                });
                                ui.end_row();
                            }
                        });
                });
        });
    }

    fn test(&self, app: &AppCtx, id: Uuid) {
        let Some(entry) = app.store.read().proxy(id).cloned() else {
            return;
        };
        let target = self.test_target.trim().to_owned();
        let store = app.store.clone();
        let tasks = app.tasks.clone();
        app.tasks.spawn(format!("proxytest:{id}"), async move {
            let result = crate::proxy::test_proxy(&entry, &target).await;
            let (ok, text) = match &result {
                Ok(d) => (true, format!("{} ms to {target}", d.as_millis())),
                Err(e) => (false, format!("{e:#}")),
            };
            store.update(|c| {
                if let Some(p) = c.proxies.iter_mut().find(|p| p.id == id) {
                    p.last_ok = Some(ok);
                    p.last_test = Some(text.clone());
                }
            });
            tasks.repaint();
            match result {
                Ok(_) => Ok(String::new()),
                Err(e) => Err(anyhow::anyhow!("{}: {e:#}", entry.display_name())),
            }
        });
    }

    fn delete_dialog(&mut self, ui: &mut Ui, app: &AppCtx) {
        let Some(ids) = self.confirm_delete.clone() else {
            return;
        };
        let modal =
            egui::Modal::new(egui::Id::new("confirm_delete_proxies")).show(ui.ctx(), |ui| {
                ui.set_width(360.0);
                ui.label(
                    RichText::new(format!("Delete {} proxies?", ids.len()))
                        .size(17.0)
                        .strong(),
                );
                ui.add_space(6.0);
                ui.label("Accounts that use them will connect without a proxy.");
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    if widgets::danger_button(ui, &format!("{}  Delete", icons::TRASH)).clicked() {
                        app.store.update(|c| {
                            c.proxies.retain(|p| !ids.contains(&p.id));
                            for a in &mut c.accounts {
                                if a.proxy.is_some_and(|p| ids.contains(&p)) {
                                    a.proxy = None;
                                }
                            }
                            if c.launch.fixed_proxy.is_some_and(|p| ids.contains(&p)) {
                                c.launch.fixed_proxy = None;
                            }
                        });
                        app.tasks.ok("Deleted");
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
