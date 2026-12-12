//! The Accounts page: Microsoft sign-in, refresh tokens, session IDs and
//! offline accounts.

use std::{
    collections::HashSet,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use eframe::egui::{self, Align, Layout, RichText, ScrollArea, TextEdit, Ui};
use parking_lot::Mutex;
use uuid::Uuid;

use super::{AppCtx, Nav, Page, ToastKind, bots::kind_color, icons, theme, widgets};
use crate::{
    auth::{self, microsoft::DeviceCode},
    config::{AccountKind, MS_CLIENT_PRESETS, MsClient, MsFlavor},
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum AddTab {
    Microsoft,
    Credentials,
    RefreshToken,
    Cookies,
    Session,
    Offline,
}

#[derive(Clone, PartialEq, Eq)]
enum ClientChoice {
    Auto,
    Preset(usize),
    Custom,
}

#[derive(Clone, Default)]
enum DeviceState {
    #[default]
    Idle,
    Starting,
    Waiting(DeviceCode),
    Finishing,
}

pub struct AccountsPage {
    tab: AddTab,
    refresh_input: String,
    client_choice: ClientChoice,
    custom_client_id: String,
    custom_azure: bool,
    credentials_email: String,
    credentials_password: String,
    cookies_input: String,
    cookie_file: String,
    session_input: String,
    session_skip_check: bool,
    offline_input: String,
    filter: String,
    selected: HashSet<Uuid>,
    confirm_delete: Option<Vec<Uuid>>,
    device: Arc<Mutex<DeviceState>>,
    device_cancel: Arc<AtomicBool>,
    auto_open_browser: bool,
    show_tokens: bool,
}

impl Default for AccountsPage {
    fn default() -> Self {
        Self {
            tab: AddTab::Microsoft,
            refresh_input: String::new(),
            client_choice: ClientChoice::Auto,
            custom_client_id: String::new(),
            custom_azure: false,
            credentials_email: String::new(),
            credentials_password: String::new(),
            cookies_input: String::new(),
            cookie_file: String::new(),
            session_input: String::new(),
            session_skip_check: false,
            offline_input: String::new(),
            filter: String::new(),
            selected: HashSet::new(),
            confirm_delete: None,
            device: Arc::default(),
            device_cancel: Arc::new(AtomicBool::new(false)),
            auto_open_browser: true,
            show_tokens: false,
        }
    }
}

impl AccountsPage {
    pub fn device_login_active(&self) -> bool {
        !matches!(*self.device.lock(), DeviceState::Idle)
    }

    pub fn ui(&mut self, ui: &mut Ui, app: &AppCtx, nav: &mut Nav) {
        let count = app.store.read().accounts.len();
        widgets::page_header(
            ui,
            icons::USERS,
            "Accounts",
            &format!("{count} saved. Tokens are stored encrypted for your Windows user."),
        );
        ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                self.add_card(ui, app);
                ui.add_space(14.0);
                self.list(ui, app, nav);
            });
        self.delete_dialog(ui, app);
    }

    // -----------------------------------------------------------------------
    // Adding accounts
    // -----------------------------------------------------------------------

    fn add_card(&mut self, ui: &mut Ui, app: &AppCtx) {
        widgets::card(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                for (tab, icon, label) in [
                    (AddTab::Microsoft, icons::WINDOWS_LOGO, "Microsoft login"),
                    (AddTab::Credentials, icons::LOCK_KEY, "Email & password"),
                    (AddTab::RefreshToken, icons::KEY, "Refresh token"),
                    (AddTab::Cookies, icons::FINGERPRINT, "Cookies"),
                    (AddTab::Session, icons::IDENTIFICATION_CARD, "Session ID"),
                    (AddTab::Offline, icons::USER, "Offline"),
                ] {
                    ui.selectable_value(&mut self.tab, tab, format!("{icon}  {label}"));
                }
            });
            ui.separator();
            ui.add_space(4.0);
            match self.tab {
                AddTab::Microsoft => self.microsoft_tab(ui, app),
                AddTab::Credentials => self.credentials_tab(ui, app),
                AddTab::RefreshToken => self.refresh_tab(ui, app),
                AddTab::Cookies => self.cookies_tab(ui, app),
                AddTab::Session => self.session_tab(ui, app),
                AddTab::Offline => self.offline_tab(ui, app),
            }
        });
    }

    fn microsoft_tab(&mut self, ui: &mut Ui, app: &AppCtx) {
        let state = self.device.lock().clone();
        match &state {
            DeviceState::Idle => {
                widgets::hint(
                    ui,
                    "Sign in with your Microsoft account in the browser. Basalt never sees your password; it receives a refresh token that keeps the account logged in.",
                );
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    if widgets::primary_button(
                        ui,
                        &format!("{}  Sign in with Microsoft", icons::WINDOWS_LOGO),
                    )
                    .clicked()
                    {
                        *self.device.lock() = DeviceState::Starting;
                        self.start_device_login(app);
                    }
                    ui.checkbox(
                        &mut self.auto_open_browser,
                        "Open the browser automatically",
                    );
                });
                let client = app.store.read().settings.device_code_client.clone();
                ui.label(
                    RichText::new(format!("Client: {} (change in Settings)", client.label()))
                        .size(11.5)
                        .color(theme::text_faint()),
                );
            }
            DeviceState::Starting => widgets::spinner_label(ui, "Contacting Microsoft…"),
            DeviceState::Waiting(code) => {
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(
                            RichText::new("1. Open the Microsoft login page")
                                .color(theme::text_dim()),
                        );
                        ui.horizontal_wrapped(|ui| {
                            if widgets::primary_button(
                                ui,
                                &format!(
                                    "{}  Open {}",
                                    icons::ARROW_SQUARE_OUT,
                                    code.verification_uri
                                ),
                            )
                            .clicked()
                            {
                                let _ = open::that(code.link_with_code());
                            }
                            if ui.button(format!("{}  Copy link", icons::LINK)).clicked() {
                                ui.ctx().copy_text(code.link_with_code());
                            }
                        });
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new(
                                "2. Enter this code (it's pre-filled if you use the button)",
                            )
                            .color(theme::text_dim()),
                        );
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(&code.user_code)
                                    .font(theme::mono(30.0))
                                    .color(theme::accent())
                                    .strong(),
                            );
                            if ui.button(format!("{}  Copy code", icons::COPY)).clicked() {
                                ui.ctx().copy_text(code.user_code.clone());
                                app.tasks.ok("Code copied");
                            }
                        });
                        ui.add_space(6.0);
                        widgets::spinner_label(ui, "3. Waiting for you to finish signing in…");
                        if ui.button(format!("{}  Cancel", icons::X)).clicked() {
                            self.device_cancel.store(true, Ordering::Relaxed);
                        }
                    });
                });
            }
            DeviceState::Finishing => {
                widgets::spinner_label(ui, "Signed in. Getting the Minecraft profile…")
            }
        }
    }

    fn start_device_login(&mut self, app: &AppCtx) {
        self.device_cancel.store(false, Ordering::Relaxed);
        let client = app.store.read().settings.device_code_client.clone();
        let store = app.store.clone();
        let device = self.device.clone();
        let cancel = self.device_cancel.clone();
        let auto_open = self.auto_open_browser;
        let tasks = app.tasks.clone();
        app.tasks.spawn("device_login", async move {
            let result: anyhow::Result<String> = async {
                let http = auth::microsoft::http_client(None)?;
                let code = auth::microsoft::start_device_code(&http, &client).await?;
                if auto_open {
                    let _ = open::that(code.link_with_code());
                }
                *device.lock() = DeviceState::Waiting(code.clone());
                tasks.repaint();
                let tokens =
                    auth::microsoft::poll_device_code(&http, &client, &code, cancel).await?;
                *device.lock() = DeviceState::Finishing;
                tasks.repaint();
                let name = auth::add_from_device_login(&store, &client, tokens, None).await?;
                Ok(format!("Added {name}"))
            }
            .await;
            *device.lock() = DeviceState::Idle;
            result
        });
    }

    fn client_selector(&mut self, ui: &mut Ui) {
        let label = match &self.client_choice {
            ClientChoice::Auto => "Auto-detect".to_owned(),
            ClientChoice::Preset(i) => {
                format!("{} ({})", MS_CLIENT_PRESETS[*i].0, MS_CLIENT_PRESETS[*i].1)
            }
            ClientChoice::Custom => "Custom client ID".to_owned(),
        };
        widgets::form_row(ui, "Client", |ui| {
            egui::ComboBox::from_id_salt("rt_client")
                .selected_text(label)
                .width(330.0)
                .show_ui(ui, |ui| {
                    ui.selectable_value(
                        &mut self.client_choice,
                        ClientChoice::Auto,
                        "Auto-detect (tries the common launchers)",
                    );
                    for (i, (name, id)) in MS_CLIENT_PRESETS.iter().enumerate() {
                        ui.selectable_value(
                            &mut self.client_choice,
                            ClientChoice::Preset(i),
                            format!("{name} ({id})"),
                        );
                    }
                    ui.selectable_value(
                        &mut self.client_choice,
                        ClientChoice::Custom,
                        "Custom client ID…",
                    );
                });
        });
        if self.client_choice == ClientChoice::Custom {
            widgets::form_row(ui, "Client ID", |ui| {
                widgets::text_field(
                    ui,
                    &mut self.custom_client_id,
                    "00000000-0000-0000-0000-000000000000",
                    300.0,
                );
            });
            widgets::form_row(ui, "Token type", |ui| {
                ui.radio_value(&mut self.custom_azure, false, "login.live.com");
                ui.radio_value(
                    &mut self.custom_azure,
                    true,
                    "Azure app (login.microsoftonline.com)",
                );
            });
        }
    }

    fn chosen_client(&self) -> Result<Option<MsClient>, String> {
        Ok(match &self.client_choice {
            ClientChoice::Auto => None,
            ClientChoice::Preset(i) => Some(MsClient::live(MS_CLIENT_PRESETS[*i].1)),
            ClientChoice::Custom => {
                let id = self.custom_client_id.trim();
                if id.is_empty() {
                    return Err("Enter the client ID the refresh token was issued for.".into());
                }
                Some(if self.custom_azure {
                    MsClient::azure(id)
                } else {
                    MsClient::live(id)
                })
            }
        })
    }

    fn refresh_tab(&mut self, ui: &mut Ui, app: &AppCtx) {
        widgets::hint(
            ui,
            "Paste one or more Microsoft refresh tokens (one per line). They usually start with \"M.C\" or \"M.R3\". Basalt redeems them for a Minecraft login and keeps them updated.",
        );
        ui.add_space(4.0);
        let mask = !self.show_tokens && !self.refresh_input.contains('\n');
        ui.add(
            TextEdit::multiline(&mut self.refresh_input)
                .hint_text("M.C5xx_BAY.0.U.-…")
                .desired_rows(3)
                .desired_width(f32::INFINITY)
                .password(mask)
                .font(theme::mono(12.5)),
        );
        ui.checkbox(&mut self.show_tokens, "Show token");
        self.client_selector(ui);
        ui.add_space(4.0);
        let busy = app.tasks.is_busy("add_refresh");
        ui.horizontal(|ui| {
            let tokens: Vec<String> = self
                .refresh_input
                .lines()
                .map(|l| l.trim().trim_matches('"').to_owned())
                .filter(|l| !l.is_empty())
                .collect();
            let label = if tokens.len() > 1 {
                format!("{}  Add {} accounts", icons::PLUS, tokens.len())
            } else {
                format!("{}  Add account", icons::PLUS)
            };
            if widgets::primary_button_enabled(ui, !busy && !tokens.is_empty(), &label).clicked() {
                match self.chosen_client() {
                    Err(e) => app.tasks.err(e),
                    Ok(client) => {
                        let store = app.store.clone();
                        let tasks = app.tasks.clone();
                        self.refresh_input.clear();
                        app.tasks.spawn("add_refresh", async move {
                            let mut added = Vec::new();
                            let total = tokens.len();
                            for (i, t) in tokens.iter().enumerate() {
                                match auth::add_from_refresh_token(&store, t, client.clone(), None)
                                    .await
                                {
                                    Ok(name) => added.push(name),
                                    Err(e) => {
                                        tasks.err(format!("Token {} of {total}: {e:#}", i + 1))
                                    }
                                }
                            }
                            if added.is_empty() {
                                anyhow::bail!("No accounts were added");
                            }
                            Ok(format!("Added {}", added.join(", ")))
                        });
                    }
                }
            }
            if busy {
                widgets::spinner_label(ui, "Logging in…");
            }
        });
    }

    fn credentials_tab(&mut self, ui: &mut Ui, app: &AppCtx) {
        widgets::hint(
            ui,
            "Sign in with your own Microsoft account's email and password. Basalt sends them only \
             to Microsoft's sign-in and never stores them; it keeps the resulting refresh token. \
             Accounts with two-step verification need the browser sign-in instead.",
        );
        ui.add_space(4.0);
        let busy = app.tasks.is_busy("add_credentials");
        ui.add(
            TextEdit::singleline(&mut self.credentials_email)
                .hint_text("email@example.com")
                .desired_width(f32::INFINITY),
        );
        ui.add_space(4.0);
        ui.add(
            TextEdit::singleline(&mut self.credentials_password)
                .hint_text("Password")
                .password(!self.show_tokens)
                .desired_width(f32::INFINITY),
        );
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.checkbox(&mut self.show_tokens, "Show password");
            let ready = !self.credentials_email.trim().is_empty()
                && !self.credentials_password.is_empty();
            if widgets::primary_button_enabled(ui, !busy && ready, &format!("{}  Sign in", icons::SIGN_IN))
                .clicked()
            {
                let store = app.store.clone();
                let email = self.credentials_email.trim().to_owned();
                let password = std::mem::take(&mut self.credentials_password);
                app.tasks.spawn("add_credentials", async move {
                    let name = auth::add_from_credentials(&store, &email, &password, None, None).await?;
                    Ok(format!("Signed in as {name}"))
                });
            }
            if busy {
                widgets::spinner_label(ui, "Signing in…");
            }
        });
    }

    fn cookies_tab(&mut self, ui: &mut Ui, app: &AppCtx) {
        widgets::hint(
            ui,
            "Paste your own login.live.com cookies to sign in without a password. Accepts a raw \
             Cookie header, a Netscape cookie jar, or a Cookie-Editor JSON export. Only the \
             login.live.com cookies are used, and only the resulting refresh token is kept.\n\n\
             Bulk import: paste several accounts at once — one raw header per line, several \
             Cookie-Editor JSON arrays together, or any mix separated by a line of --- or ===. \
             You can also load, or drag in, a .txt/.json file of cookies.",
        );
        ui.add_space(4.0);
        // a file dropped anywhere on the window loads into the box
        if let Some(text) = dropped_cookie_file(ui.ctx()) {
            if self.cookies_input.trim().is_empty() {
                self.cookies_input = text;
            } else {
                self.cookies_input.push_str("\n---\n");
                self.cookies_input.push_str(&text);
            }
        }
        let mask = !self.show_tokens && !self.cookies_input.contains('\n');
        ui.add(
            TextEdit::multiline(&mut self.cookies_input)
                .hint_text("__Host-MSAAUTHP=…; MSPAuth=…; MSPProf=…\n---\n__Host-MSAAUTHP=…; MSPAuth=…")
                .desired_rows(4)
                .desired_width(f32::INFINITY)
                .password(mask)
                .font(theme::mono(12.5)),
        );
        ui.horizontal(|ui| {
            ui.add(
                TextEdit::singleline(&mut self.cookie_file)
                    .hint_text("path to a .txt / .json cookie file")
                    .desired_width((ui.available_width() - 90.0).clamp(140.0, 420.0)),
            );
            let path = self.cookie_file.trim().trim_matches('"').to_owned();
            if widgets::primary_button_enabled(ui, !path.is_empty(), "Load file").clicked() {
                match std::fs::read_to_string(&path) {
                    Ok(text) => {
                        if self.cookies_input.trim().is_empty() {
                            self.cookies_input = text;
                        } else {
                            self.cookies_input.push_str("\n---\n");
                            self.cookies_input.push_str(&text);
                        }
                        self.cookie_file.clear();
                    }
                    Err(e) => app.tasks.err(format!("Couldn't read {path}: {e}")),
                }
            }
        });
        ui.add_space(4.0);
        let blocks = crate::auth::microsoft::split_cookie_blocks(&self.cookies_input);
        ui.horizontal_wrapped(|ui| {
            ui.checkbox(&mut self.show_tokens, "Show cookies");
            if blocks.len() > 1 {
                ui.label(
                    RichText::new(format!("{} accounts detected", blocks.len()))
                        .color(theme::text_faint()),
                );
            }
        });
        let busy = app.tasks.is_busy("add_cookies");
        ui.horizontal(|ui| {
            let ready = !blocks.is_empty();
            let label = if blocks.len() > 1 {
                format!("{}  Sign in {} accounts", icons::SIGN_IN, blocks.len())
            } else {
                format!("{}  Sign in", icons::SIGN_IN)
            };
            if widgets::primary_button_enabled(ui, !busy && ready, &label).clicked() {
                let store = app.store.clone();
                let tasks = app.tasks.clone();
                let blocks = blocks.clone();
                self.cookies_input.clear();
                app.tasks.spawn("add_cookies", async move {
                    let mut added = Vec::new();
                    let total = blocks.len();
                    for (i, block) in blocks.iter().enumerate() {
                        match auth::add_from_cookies(&store, block, None, None).await {
                            Ok(name) => added.push(name),
                            Err(e) => tasks.err(format!("Cookies {} of {total}: {e:#}", i + 1)),
                        }
                    }
                    if added.is_empty() {
                        anyhow::bail!("No accounts were added");
                    }
                    Ok(format!("Signed in as {}", added.join(", ")))
                });
            }
            if busy {
                widgets::spinner_label(ui, "Signing in…");
            }
        });
    }

    fn session_tab(&mut self, ui: &mut Ui, app: &AppCtx) {
        widgets::hint(
            ui,
            "Paste a session ID (a Minecraft access token, starts with \"eyJ\"), one per line. You can also use name:uuid:token. Session tokens can't be renewed and usually expire after 24 hours.",
        );
        ui.add_space(4.0);
        let mask = !self.show_tokens && !self.session_input.contains('\n');
        ui.add(
            TextEdit::multiline(&mut self.session_input)
                .hint_text("eyJraWQiOiJhYzg0YSIsImFsZyI6IkhTMjU2In0.…")
                .desired_rows(3)
                .desired_width(f32::INFINITY)
                .password(mask)
                .font(theme::mono(12.5)),
        );
        ui.horizontal_wrapped(|ui| {
            ui.checkbox(&mut self.show_tokens, "Show token");
            ui.checkbox(
                &mut self.session_skip_check,
                "Don't check with Mojang (needs name:uuid:token or a token with a profile)",
            );
        });
        let busy = app.tasks.is_busy("add_session");
        ui.horizontal(|ui| {
            let inputs: Vec<String> = self
                .session_input
                .lines()
                .map(|l| l.trim().to_owned())
                .filter(|l| !l.is_empty())
                .collect();
            let label = if inputs.len() > 1 {
                format!("{}  Add {} accounts", icons::PLUS, inputs.len())
            } else {
                format!("{}  Add account", icons::PLUS)
            };
            if widgets::primary_button_enabled(ui, !busy && !inputs.is_empty(), &label).clicked() {
                let store = app.store.clone();
                let tasks = app.tasks.clone();
                let skip = self.session_skip_check;
                self.session_input.clear();
                app.tasks.spawn("add_session", async move {
                    let mut added = Vec::new();
                    let total = inputs.len();
                    for (i, input) in inputs.iter().enumerate() {
                        match auth::add_session(&store, input, skip, None).await {
                            Ok(name) => added.push(name),
                            Err(e) => tasks.err(format!("Session {} of {total}: {e:#}", i + 1)),
                        }
                    }
                    if added.is_empty() {
                        anyhow::bail!("No accounts were added");
                    }
                    Ok(format!("Added {}", added.join(", ")))
                });
            }
            if busy {
                widgets::spinner_label(ui, "Checking…");
            }
        });
    }

    fn offline_tab(&mut self, ui: &mut Ui, app: &AppCtx) {
        widgets::hint(
            ui,
            "Offline accounts only work on servers with online-mode=false (cracked servers, or servers behind a proxy that handles logins). Enter one or more names separated by commas or new lines.",
        );
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            let resp = ui.add(
                TextEdit::singleline(&mut self.offline_input)
                    .hint_text("Steve, Alex, Bot_01")
                    .desired_width((ui.available_width() - 90.0).clamp(140.0, 360.0)),
            );
            let enter = resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if (widgets::primary_button(ui, &format!("{}  Add", icons::PLUS)).clicked() || enter)
                && !self.offline_input.trim().is_empty()
            {
                let mut added = Vec::new();
                for name in self
                    .offline_input
                    .split([',', '\n', ';'])
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    match auth::add_offline(app.store, name) {
                        Ok(n) => added.push(n),
                        Err(e) => app.tasks.err(format!("{name}: {e:#}")),
                    }
                }
                if !added.is_empty() {
                    app.tasks.ok(format!("Added {}", added.join(", ")));
                    self.offline_input.clear();
                }
            }
        });
    }

    // -----------------------------------------------------------------------
    // Account list
    // -----------------------------------------------------------------------

    fn list(&mut self, ui: &mut Ui, app: &AppCtx, nav: &mut Nav) {
        let accounts = app.store.read().accounts.clone();
        let proxies = app.store.read().proxies.clone();
        let data_dir = app.store.paths.data_dir.clone();
        let toolbar = |this: &mut Self, ui: &mut Ui, nav: &mut Nav| {
            let sel: Vec<Uuid> = accounts
                .iter()
                .filter(|a| this.selected.contains(&a.id))
                .map(|a| a.id)
                .collect();
            if ui
                .add_enabled(
                    !sel.is_empty(),
                    egui::Button::new(format!("{}  Delete", icons::TRASH)),
                )
                .clicked()
            {
                this.confirm_delete = Some(sel.clone());
            }
            if ui
                .add_enabled(
                    !sel.is_empty(),
                    egui::Button::new(format!("{}  Launch selected", icons::PLAY)),
                )
                .clicked()
            {
                nav.launch_accounts = Some(sel.clone());
                nav.goto = Some(Page::Bots);
            }
            let busy = app.tasks.any_busy_with_prefix("validate:");
            if ui
                .add_enabled(
                    !busy && !accounts.is_empty(),
                    egui::Button::new(format!("{}  Check all", icons::ARROWS_CLOCKWISE)),
                )
                .on_hover_text("Log in / validate every account")
                .clicked()
            {
                for a in &accounts {
                    this.validate(app, a.id);
                }
            }
        };
        if widgets::is_narrow(ui) {
            ui.horizontal(|ui| {
                ui.label(RichText::new("Saved accounts").size(16.0).strong());
                ui.add(
                    TextEdit::singleline(&mut self.filter)
                        .hint_text(format!("{}  Filter", icons::MAGNIFYING_GLASS))
                        .desired_width(ui.available_width().min(180.0)),
                );
            });
            ui.with_layout(
                Layout::right_to_left(Align::Min).with_main_wrap(true),
                |ui| toolbar(self, ui, nav),
            );
        } else {
            ui.horizontal(|ui| {
                ui.label(RichText::new("Saved accounts").size(16.0).strong());
                ui.add(
                    TextEdit::singleline(&mut self.filter)
                        .hint_text(format!("{}  Filter", icons::MAGNIFYING_GLASS))
                        .desired_width(180.0),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    toolbar(self, ui, nav)
                });
            });
        }
        ui.add_space(6.0);
        if accounts.is_empty() {
            widgets::card(ui, |ui| {
                widgets::empty_state(
                    ui,
                    icons::USERS,
                    "No accounts yet",
                    "Use one of the options above to add your first account.",
                );
            });
            return;
        }
        let filter = self.filter.to_lowercase();
        widgets::card(ui, |ui| {
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
            // a table: scrolls sideways when the window is too narrow
            ScrollArea::horizontal().id_salt("accounts_table").show(ui, |ui| {
            egui::Grid::new("accounts_grid")
                .num_columns(8)
                .spacing([14.0, 8.0])
                .striped(true)
                .show(ui, |ui| {
                    let mut all = !accounts.is_empty() && accounts.iter().all(|a| self.selected.contains(&a.id));
                    if ui.checkbox(&mut all, "").changed() {
                        if all {
                            self.selected = accounts.iter().map(|a| a.id).collect();
                        } else {
                            self.selected.clear();
                        }
                    }
                    for h in ["", "Account", "Type", "Status", "Token", "Proxy", ""] {
                        ui.label(RichText::new(h).size(11.5).strong().color(theme::text_faint()));
                    }
                    ui.end_row();

                    for a in &accounts {
                        if !filter.is_empty() && !a.username.to_lowercase().contains(&filter) {
                            continue;
                        }
                        let mut checked = self.selected.contains(&a.id);
                        if ui.checkbox(&mut checked, "").changed() {
                            if checked {
                                self.selected.insert(a.id);
                            } else {
                                self.selected.remove(&a.id);
                            }
                        }
                        let (icon, color) = widgets::ok_err_icon(a.last_ok);
                        ui.horizontal(|ui| {
                            super::heads::avatar(ui, &data_dir, &a.username, 24.0);
                            ui.label(RichText::new(icon).color(color).size(16.0));
                        });
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            ui.label(RichText::new(&a.username).strong());
                            if let Some(u) = a.uuid {
                                let r = ui.add(
                                    egui::Label::new(RichText::new(u.to_string()).size(10.5).color(theme::text_faint()))
                                        .sense(egui::Sense::click()),
                                );
                                if r.on_hover_text("Click to copy the UUID").clicked() {
                                    ui.ctx().copy_text(u.to_string());
                                }
                            }
                        });
                        widgets::pill(ui, a.kind.label(), kind_color(&a.kind));
                        let status = a.last_status.clone().unwrap_or_else(|| "Not checked yet".into());
                        let short: String = status.chars().take(46).collect();
                        let short = if status.chars().count() > 46 { format!("{short}…") } else { short };
                        let status_color = match a.last_ok {
                            Some(false) => theme::error(),
                            _ => theme::text_dim(),
                        };
                        ui.label(RichText::new(short).size(12.0).color(status_color)).on_hover_text(status);
                        // token expiry
                        let token_text = match (&a.kind, a.token_expires) {
                            (AccountKind::Offline, _) => "—".to_owned(),
                            (AccountKind::Microsoft { .. }, _) => "auto-renews".to_owned(),
                            (AccountKind::Session { .. }, Some(exp)) => {
                                if exp <= crate::util::unix_now() {
                                    "expired".into()
                                } else {
                                    format!("expires {}", crate::util::relative_time(exp))
                                }
                            }
                            (AccountKind::Session { .. }, None) => "unknown expiry".into(),
                        };
                        let expired = matches!(a.kind, AccountKind::Session { .. })
                            && a.token_expires.is_some_and(|e| e <= crate::util::unix_now());
                        ui.label(
                            RichText::new(token_text)
                                .size(12.0)
                                .color(if expired { theme::error() } else { theme::text_dim() }),
                        );
                        // proxy
                        let proxy_label = a
                            .proxy
                            .and_then(|id| proxies.iter().find(|p| p.id == id))
                            .map(|p| p.display_name())
                            .unwrap_or_else(|| "None".into());
                        let mut proxy = a.proxy;
                        egui::ComboBox::from_id_salt(("acc_proxy", a.id))
                            .selected_text(proxy_label)
                            .width(150.0)
                            .show_ui(ui, |ui| {
                                ui.selectable_value(&mut proxy, None, "None");
                                for p in &proxies {
                                    ui.selectable_value(&mut proxy, Some(p.id), p.display_name());
                                }
                            });
                        if proxy != a.proxy {
                            let id = a.id;
                            app.store.update(|c| {
                                if let Some(acc) = c.account_mut(id) {
                                    acc.proxy = proxy;
                                }
                            });
                        }
                        ui.horizontal(|ui| {
                            let busy = app.tasks.is_busy(&format!("validate:{}", a.id));
                            if busy {
                                ui.add(egui::Spinner::new().size(16.0));
                            } else if widgets::tool_button(ui, icons::ARROWS_CLOCKWISE, "Log in / check this account").clicked() {
                                self.validate(app, a.id);
                            }
                            if widgets::tool_button(ui, icons::PLAY, "Launch this account").clicked() {
                                nav.launch_accounts = Some(vec![a.id]);
                                nav.goto = Some(Page::Bots);
                            }
                            let menu = widgets::tool_button(ui, icons::DOTS_THREE, "More");
                            egui::Popup::menu(&menu).show(|ui| {
                                if let Some(tok) = a.mc_token.clone().or_else(|| match &a.kind {
                                    AccountKind::Session { access_token } => Some(access_token.clone()),
                                    _ => None,
                                }) && ui.button(format!("{}  Copy session ID (access token)", icons::COPY)).clicked()
                                {
                                    ui.ctx().copy_text(tok);
                                    app.tasks.toast(ToastKind::Warning, "Copied. Anyone with this token can join servers as you for ~24h.");
                                    ui.close();
                                }
                                if let AccountKind::Microsoft { refresh_token, .. } = &a.kind
                                    && ui.button(format!("{}  Copy refresh token", icons::KEY)).clicked()
                                {
                                    ui.ctx().copy_text(refresh_token.clone());
                                    app.tasks.toast(ToastKind::Warning, "Copied. Keep refresh tokens secret: they give full access to the account.");
                                    ui.close();
                                }
                                if let AccountKind::Microsoft { client, .. } = &a.kind {
                                    ui.label(RichText::new(format!("Client: {}", client.label())).size(11.5).color(theme::text_faint()));
                                    if client.flavor == MsFlavor::Azure {
                                        ui.label(RichText::new("Azure token").size(11.5).color(theme::text_faint()));
                                    }
                                }
                                if ui.button(format!("{}  Delete", icons::TRASH)).clicked() {
                                    self.confirm_delete = Some(vec![a.id]);
                                    ui.close();
                                }
                            });
                        });
                        ui.end_row();
                    }
                });
            });
        });
    }

    fn validate(&self, app: &AppCtx, id: Uuid) {
        let store = app.store.clone();
        app.tasks.spawn(format!("validate:{id}"), async move {
            auth::validate(&store, id, None).await
        });
    }

    fn delete_dialog(&mut self, ui: &mut Ui, app: &AppCtx) {
        let Some(ids) = self.confirm_delete.clone() else {
            return;
        };
        let names: Vec<String> = app
            .store
            .read()
            .accounts
            .iter()
            .filter(|a| ids.contains(&a.id))
            .map(|a| a.username.clone())
            .collect();
        let modal =
            egui::Modal::new(egui::Id::new("confirm_delete_accounts")).show(ui.ctx(), |ui| {
                ui.set_width(380.0);
                ui.label(RichText::new("Delete accounts?").size(17.0).strong());
                ui.add_space(6.0);
                ui.label(format!(
                    "This removes {} from Basalt, including saved tokens:",
                    names.len()
                ));
                ui.label(RichText::new(names.join(", ")).color(theme::text_dim()));
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    if widgets::danger_button(ui, &format!("{}  Delete", icons::TRASH)).clicked() {
                        app.store
                            .update(|c| c.accounts.retain(|a| !ids.contains(&a.id)));
                        if let Err(e) = app.store.save_now() {
                            app.tasks.err(format!("Saving failed: {e:#}"));
                        }
                        for id in &ids {
                            self.selected.remove(id);
                        }
                        app.tasks.ok(format!("Deleted {}", names.join(", ")));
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

/// A `.txt`/`.json` cookie file dropped onto the window this frame, read to
/// text (desktop gives a path; the web build gives the bytes).
fn dropped_cookie_file(ctx: &egui::Context) -> Option<String> {
    let files = ctx.input(|i| i.raw.dropped_files.clone());
    for f in files {
        let ok_ext = |ext: &str| matches!(ext, "txt" | "json" | "cookies" | "");
        if let Some(path) = &f.path {
            let ext = path
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            if ok_ext(&ext)
                && let Ok(text) = std::fs::read_to_string(path)
            {
                return Some(text);
            }
        } else if let Some(bytes) = &f.bytes
            && let Ok(text) = std::str::from_utf8(bytes)
        {
            return Some(text.to_owned());
        }
    }
    None
}
