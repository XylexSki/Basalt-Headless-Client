//! The Bots page: launching bots and controlling each one.

use std::{collections::HashSet, sync::Arc};

use azalea::WalkDirection;
use eframe::egui::{
    self, Align, Color32, Key, Layout, Modifiers, RichText, ScrollArea, Sense, Stroke, TextEdit,
    Ui, Vec2,
    text::{CCursor, CCursorRange, LayoutJob, TextWrapping},
};
use uuid::Uuid;

use super::{AppCtx, Nav, Page, icons, theme, viewer::Viewer, widgets};
use crate::{
    bot::{
        Bot, BotId, BotStatus, ContainerView, ItemView, WorldView,
        actions::{self, AuraTargets, ClickMode},
        commands::COMMANDS,
    },
    config::{
        AccountEntry, AccountKind, ConfigStore, LaunchOptions, ProxyEntry, ProxyMode, ServerEntry,
    },
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    View,
    Console,
    Inventory,
    World,
    Actions,
    Automation,
}

impl Tab {
    const ALL: [Tab; 6] = [
        Tab::View,
        Tab::Console,
        Tab::Inventory,
        Tab::World,
        Tab::Actions,
        Tab::Automation,
    ];

    fn icon(self) -> &'static str {
        match self {
            Tab::View => icons::CUBE_FOCUS,
            Tab::Console => icons::TERMINAL_WINDOW,
            Tab::Inventory => icons::BACKPACK,
            Tab::World => icons::COMPASS,
            Tab::Actions => icons::GAME_CONTROLLER,
            Tab::Automation => icons::LIGHTNING,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Tab::View => "View",
            Tab::Console => "Console",
            Tab::Inventory => "Inventory",
            Tab::World => "World",
            Tab::Actions => "Actions",
            Tab::Automation => "Automation",
        }
    }
}

/// What a plain left click on a slot does.
#[derive(Clone, Copy, PartialEq, Eq)]
enum LeftClick {
    Pickup,
    Shift,
    DropOne,
    DropStack,
}

impl LeftClick {
    fn mode(self) -> ClickMode {
        match self {
            LeftClick::Pickup => ClickMode::Left,
            LeftClick::Shift => ClickMode::Shift,
            LeftClick::DropOne => ClickMode::Drop,
            LeftClick::DropStack => ClickMode::DropAll,
        }
    }
}

pub struct BotsPage {
    selected: Option<BotId>,
    show_launch: bool,
    tab: Tab,
    launch_accounts: HashSet<Uuid>,
    account_filter: String,
    bot_filter: String,
    new_server_name: String,
    input: String,
    history: Vec<String>,
    history_pos: Option<usize>,
    broadcast: bool,
    goto: [String; 3],
    follow_target: String,
    follow_distance: f32,
    aura_range: f32,
    aura_targets: AuraTargets,
    script_choice: String,
    held_dir: Option<WalkDirection>,
    keyboard_control: bool,
    look: [f32; 2],
    left_click: LeftClick,
    show_timestamps_override: Option<bool>,
    console_search: String,
    /// Result of the last "Check server" (ok, text).
    ping_result: Arc<parking_lot::Mutex<Option<(bool, String)>>>,
    /// The 3D point-of-view.
    pub viewer: Viewer,
}

impl BotsPage {
    pub fn new(store: &ConfigStore) -> Self {
        let _ = store;
        Self {
            selected: None,
            show_launch: false,
            tab: Tab::View,
            launch_accounts: HashSet::new(),
            account_filter: String::new(),
            bot_filter: String::new(),
            new_server_name: String::new(),
            input: String::new(),
            history: Vec::new(),
            history_pos: None,
            broadcast: false,
            goto: Default::default(),
            follow_target: String::new(),
            follow_distance: 2.5,
            aura_range: 3.0,
            aura_targets: AuraTargets::Hostile,
            script_choice: String::new(),
            held_dir: None,
            keyboard_control: false,
            look: [0.0, 0.0],
            left_click: LeftClick::Pickup,
            show_timestamps_override: None,
            console_search: String::new(),
            ping_result: Arc::default(),
            viewer: Viewer::default(),
        }
    }

    pub fn preselect(&mut self, accounts: Vec<Uuid>) {
        self.launch_accounts = accounts.into_iter().collect();
        self.show_launch = true;
        self.selected = None;
    }

    /// Called while the page is hidden: let go of the bot's controls.
    pub fn on_hidden(&mut self, ctx: &egui::Context, app: &AppCtx) {
        let bot = self.selected.and_then(|id| app.bots.get(id));
        self.viewer.release(ctx, bot.as_ref());
        if let Some(bot) = &bot {
            // Free the 3D-view lighting cache once the view is closed, unless
            // the user chose to keep it. Bots that are never viewed never
            // build it in the first place.
            if !app.store.read().settings.viewer.keep_light_cache {
                let mut vd = bot.view_data.lock();
                vd.light_radius = 0;
                vd.clear_light();
            }
            if self.held_dir.take().is_some() {
                let _ = actions::walk(bot, WalkDirection::None, None);
            }
        }
    }

    pub fn ui(&mut self, ui: &mut Ui, app: &AppCtx, nav: &mut Nav) {
        let bots = app.bots.bots();
        if let Some(id) = self.selected
            && !bots.iter().any(|b| b.id == id)
        {
            self.selected = None;
        }
        if self.selected.is_none() && !self.show_launch {
            self.selected = bots.first().map(|b| b.id);
        }
        let selected = self
            .selected
            .and_then(|id| app.bots.get(id))
            .filter(|_| !self.show_launch);

        // the enlarged 3D view takes the whole window
        if let Some(bot) = &selected
            && self.tab == Tab::View
            && self.viewer.is_fullscreen()
        {
            nav.focus = true;
            self.viewer.ui(ui, app, bot);
            return;
        }

        let wide = ui.available_width() >= 900.0;
        if wide {
            egui::SidePanel::left("bot_list")
                .resizable(true)
                .default_width(236.0)
                .width_range(200.0..=340.0)
                .frame(egui::Frame::new().inner_margin(egui::Margin {
                    left: 0,
                    right: 12,
                    top: 0,
                    bottom: 0,
                }))
                .show_inside(ui, |ui| self.bot_list(ui, app, &bots));
        } else {
            self.bot_picker(ui, app, &bots);
            ui.add_space(8.0);
        }

        let gap = if wide { widgets::PANEL_GAP } else { 0.0 };
        widgets::beside_panels(ui, gap, 0.0, |ui| match selected {
            Some(bot) => self.bot_view(ui, app, &bot),
            None => {
                self.on_hidden(ui.ctx(), app);
                self.launch_form(ui, app, nav)
            }
        });
    }

    // -----------------------------------------------------------------------
    // Bot list
    // -----------------------------------------------------------------------

    fn bot_list(&mut self, ui: &mut Ui, app: &AppCtx, bots: &[Arc<Bot>]) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("Bots").size(17.0).strong());
            if !bots.is_empty() {
                ui.label(
                    RichText::new(format!(
                        "{} online",
                        bots.iter().filter(|b| b.is_online()).count()
                    ))
                    .size(12.0)
                    .color(theme::text_faint()),
                );
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if !bots.is_empty()
                    && widgets::tool_button(ui, icons::STOP, "Stop and remove all bots").clicked()
                {
                    crate::script::stop_all();
                    app.bots.remove_all();
                    app.tasks.ok("All bots stopped");
                }
            });
        });
        ui.add_space(6.0);
        let launch_selected = self.show_launch || self.selected.is_none();
        if launch_button(
            ui,
            "Launch bots",
            launch_selected,
            Some(ui.available_width()),
        )
        .clicked()
        {
            self.show_launch = true;
        }
        ui.add_space(8.0);

        if bots.is_empty() {
            widgets::hint(
                ui,
                "No bots running. Pick accounts and a server, then press Launch.",
            );
            return;
        }
        if bots.len() > 6 {
            ui.add(
                TextEdit::singleline(&mut self.bot_filter)
                    .hint_text(format!("{}  Filter bots", icons::MAGNIFYING_GLASS))
                    .desired_width(f32::INFINITY),
            );
            ui.add_space(4.0);
        }
        let filter = self.bot_filter.to_lowercase();
        ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let data_dir = app.store.paths.data_dir.clone();
                for bot in bots {
                    if !filter.is_empty() && !bot.username().to_lowercase().contains(&filter) {
                        continue;
                    }
                    let selected = !self.show_launch && self.selected == Some(bot.id);
                    let resp = bot_card(ui, bot, selected, &data_dir);
                    if resp.clicked() {
                        self.selected = Some(bot.id);
                        self.show_launch = false;
                    }
                    bot_context_menu(&resp, app, bot);
                    ui.add_space(4.0);
                }
            });
    }

    /// The bot list as a drop-down, for narrow windows.
    fn bot_picker(&mut self, ui: &mut Ui, app: &AppCtx, bots: &[Arc<Bot>]) {
        ui.horizontal(|ui| {
            let current = self
                .selected
                .and_then(|id| bots.iter().find(|b| b.id == id))
                .filter(|_| !self.show_launch);
            let text = match current {
                Some(b) => RichText::new(format!("●  {}", b.username()))
                    .color(widgets::status_color(&b.status())),
                None if bots.is_empty() => RichText::new("No bots running"),
                None => RichText::new("Choose a bot"),
            };
            let width = (ui.available_width() - 150.0).clamp(120.0, 360.0);
            egui::ComboBox::from_id_salt("bot_picker")
                .selected_text(text)
                .width(width)
                .show_ui(ui, |ui| {
                    for b in bots {
                        let status = b.status();
                        let label =
                            RichText::new(format!("●  {}  ·  {}", b.username(), status.label()))
                                .color(widgets::status_color(&status));
                        if ui
                            .selectable_label(
                                !self.show_launch && self.selected == Some(b.id),
                                label,
                            )
                            .clicked()
                        {
                            self.selected = Some(b.id);
                            self.show_launch = false;
                        }
                    }
                });
            let launch_selected = self.show_launch || self.selected.is_none();
            if launch_button(ui, "Launch", launch_selected, None).clicked() {
                self.show_launch = true;
            }
            if !bots.is_empty()
                && widgets::tool_button(ui, icons::STOP, "Stop and remove all bots").clicked()
            {
                crate::script::stop_all();
                app.bots.remove_all();
                app.tasks.ok("All bots stopped");
            }
        });
    }

    // -----------------------------------------------------------------------
    // Launch form
    // -----------------------------------------------------------------------

    fn launch_form(&mut self, ui: &mut Ui, app: &AppCtx, nav: &mut Nav) {
        widgets::page_header(
            ui,
            icons::ROBOT,
            "Launch bots",
            "Choose accounts, a server and options. Each account becomes one bot.",
        );
        let accounts = app.store.read().accounts.clone();
        if accounts.is_empty() {
            widgets::card(ui, |ui| {
                widgets::empty_state(
                    ui,
                    icons::USERS,
                    "No accounts yet",
                    "Add a Microsoft account, refresh token, session ID or offline name first.",
                );
                ui.vertical_centered(|ui| {
                    if widgets::primary_button(ui, &format!("{}  Add an account", icons::PLUS))
                        .clicked()
                    {
                        nav.goto = Some(Page::Accounts);
                    }
                });
            });
            return;
        }

        let mut opts = app.store.read().launch.clone();
        let original = opts.clone();
        let servers = app.store.read().servers.clone();
        let proxies = app.store.read().proxies.clone();
        let macros = app.store.read().macros.clone();
        let scripts = crate::script::list_scripts(&app.store.paths.scripts_dir);

        ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                widgets::two_panes_indexed(ui, 320.0, |ui, pane| {
                    if pane == 0 {
                        self.accounts_card(ui, app, &accounts);
                    } else {
                        self.server_card(ui, app, &mut opts, &servers, &proxies);
                        ui.add_space(10.0);
                        proxy_card(ui, &mut opts, &proxies);
                        ui.add_space(10.0);
                        options_card(ui, &mut opts, &macros, &scripts);
                    }
                });

                ui.add_space(14.0);
                let count = self.launch_accounts.len();
                let can_launch = count > 0 && !opts.server.trim().is_empty();
                ui.horizontal_wrapped(|ui| {
                    let label = format!(
                        "{}  Launch {} bot{}",
                        icons::PLAY,
                        count,
                        if count == 1 { "" } else { "s" }
                    );
                    let resp = ui.add_enabled(
                        can_launch,
                        egui::Button::new(
                            RichText::new(label)
                                .size(15.0)
                                .strong()
                                .color(theme::on_accent()),
                        )
                        .fill(theme::accent())
                        .min_size(Vec2::new(190.0, 38.0)),
                    );
                    if resp.clicked() {
                        self.launch(app, &accounts, &opts);
                    }
                    if !can_launch {
                        widgets::hint(
                            ui,
                            if count == 0 {
                                "Select at least one account."
                            } else {
                                "Enter a server address."
                            },
                        );
                    }
                });
                ui.add_space(8.0);
            });

        if opts != original {
            app.store.update(|c| c.launch = opts);
        }
    }

    fn accounts_card(&mut self, ui: &mut Ui, app: &AppCtx, accounts: &[AccountEntry]) {
        let mut select_all = false;
        let mut select_none = false;
        widgets::titled_card(
            ui,
            "Accounts",
            |ui| {
                select_none = ui.small_button("None").clicked();
                select_all = ui.small_button("All").clicked();
            },
            |ui| {
                ui.add(
                    TextEdit::singleline(&mut self.account_filter)
                        .hint_text(format!("{}  Filter accounts", icons::MAGNIFYING_GLASS))
                        .desired_width(f32::INFINITY),
                );
                ui.add_space(4.0);
                let filter = self.account_filter.to_lowercase();
                ScrollArea::vertical()
                    .max_height(340.0)
                    .id_salt("launch_accounts")
                    .show(ui, |ui| {
                        for a in accounts {
                            if !filter.is_empty() && !a.username.to_lowercase().contains(&filter) {
                                continue;
                            }
                            let mut checked = self.launch_accounts.contains(&a.id);
                            let running = app.bots.has_active_bot_for(a.id);
                            ui.horizontal(|ui| {
                                if ui.checkbox(&mut checked, "").changed() {
                                    if checked {
                                        self.launch_accounts.insert(a.id);
                                    } else {
                                        self.launch_accounts.remove(&a.id);
                                    }
                                }
                                let (icon, color) = widgets::ok_err_icon(a.last_ok);
                                ui.label(RichText::new(icon).color(color));
                                ui.add(
                                    egui::Label::new(RichText::new(&a.username).strong())
                                        .truncate(),
                                );
                                widgets::pill(ui, a.kind.label(), kind_color(&a.kind));
                                if running {
                                    widgets::pill(ui, "running", theme::success());
                                }
                            });
                        }
                    });
                ui.add_space(4.0);
                widgets::hint(ui, &format!("{} selected", self.launch_accounts.len()));
            },
        );
        if select_none {
            self.launch_accounts.clear();
        }
        if select_all {
            self.launch_accounts = accounts.iter().map(|a| a.id).collect();
        }
    }

    fn server_card(
        &mut self,
        ui: &mut Ui,
        app: &AppCtx,
        opts: &mut LaunchOptions,
        servers: &[ServerEntry],
        proxies: &[ProxyEntry],
    ) {
        widgets::card(ui, |ui| {
            widgets::section_title(ui, "Server");
            ui.horizontal(|ui| {
                let w = (ui.available_width() - 180.0).max(110.0);
                ui.add(
                    TextEdit::singleline(&mut opts.server)
                        .hint_text("play.example.net or host:port")
                        .desired_width(w),
                );
                let pinging = app.tasks.is_busy("ping");
                if ui
                    .add_enabled(
                        !pinging && !opts.server.trim().is_empty(),
                        egui::Button::new(format!("{}  Check", icons::PULSE)),
                    )
                    .on_hover_text("Ping the server (through the fixed proxy, if one is chosen)")
                    .clicked()
                {
                    let server = opts.server.trim().to_owned();
                    let proxy = match opts.proxy_mode {
                        ProxyMode::Fixed => opts
                            .fixed_proxy
                            .and_then(|id| proxies.iter().find(|p| p.id == id).cloned()),
                        _ => None,
                    };
                    let slot = self.ping_result.clone();
                    *slot.lock() = None;
                    app.tasks.spawn("ping", async move {
                        let r = crate::ping::ping(&server, proxy.as_ref()).await;
                        *slot.lock() = Some(match &r {
                            Ok(info) => (info.compatible(), info.summary()),
                            Err(e) => (false, format!("{e:#}")),
                        });
                        r.map(|_| String::new())
                    });
                }
                egui::ComboBox::from_id_salt("saved_servers")
                    .selected_text("Saved")
                    .width(72.0)
                    .show_ui(ui, |ui| {
                        if servers.is_empty() {
                            ui.label(RichText::new("No saved servers").color(theme::text_faint()));
                        }
                        for s in servers {
                            if ui
                                .selectable_label(false, format!("{}  ({})", s.name, s.address))
                                .clicked()
                            {
                                opts.server = s.address.clone();
                            }
                        }
                    });
            });
            ui.horizontal(|ui| {
                let w = (ui.available_width() - 90.0).max(110.0);
                ui.add(
                    TextEdit::singleline(&mut self.new_server_name)
                        .hint_text("Name to save this server as")
                        .desired_width(w),
                );
                let can_save = !opts.server.trim().is_empty();
                if ui
                    .add_enabled(
                        can_save,
                        egui::Button::new(format!("{}  Save", icons::FLOPPY_DISK)),
                    )
                    .clicked()
                {
                    let name = if self.new_server_name.trim().is_empty() {
                        opts.server.trim().to_owned()
                    } else {
                        self.new_server_name.trim().to_owned()
                    };
                    let address = opts.server.trim().to_owned();
                    app.store.update(|c| {
                        c.servers.retain(|s| s.address != address);
                        c.servers.push(ServerEntry {
                            id: Uuid::new_v4(),
                            name,
                            address,
                        });
                    });
                    self.new_server_name.clear();
                    app.tasks.ok("Server saved");
                }
            });
            if app.tasks.is_busy("ping") {
                widgets::spinner_label(ui, "Pinging…");
            } else if let Some((ok, text)) = self.ping_result.lock().clone() {
                ui.add(
                    egui::Label::new(
                        RichText::new(format!(
                            "{}  {text}",
                            if ok {
                                icons::CHECK_CIRCLE
                            } else {
                                icons::WARNING_CIRCLE
                            }
                        ))
                        .size(12.0)
                        .color(if ok {
                            theme::success()
                        } else {
                            theme::warning()
                        }),
                    )
                    .wrap(),
                );
            }
            if !servers.is_empty() {
                ui.horizontal_wrapped(|ui| {
                    for s in servers {
                        let r = ui
                            .add(egui::Button::new(RichText::new(&s.name).size(12.0)).small())
                            .on_hover_text(&s.address);
                        if r.clicked() {
                            opts.server = s.address.clone();
                        }
                        r.context_menu(|ui| {
                            if ui
                                .button(format!("{}  Forget this server", icons::TRASH))
                                .clicked()
                            {
                                let id = s.id;
                                app.store.update(|c| c.servers.retain(|x| x.id != id));
                                ui.close();
                            }
                        });
                    }
                });
            }
        });
    }

    fn launch(&mut self, app: &AppCtx, accounts: &[AccountEntry], opts: &LaunchOptions) {
        let mut chosen = Vec::new();
        let mut skipped = Vec::new();
        for a in accounts {
            if !self.launch_accounts.contains(&a.id) {
                continue;
            }
            if app.bots.has_active_bot_for(a.id) {
                skipped.push(a.username.clone());
            } else {
                chosen.push(a.id);
            }
        }
        if !skipped.is_empty() {
            app.tasks.toast(
                super::ToastKind::Warning,
                format!("Already running, skipped: {}", skipped.join(", ")),
            );
        }
        if chosen.is_empty() {
            return;
        }
        let n = chosen.len();
        app.bots.launch_many(chosen, opts.clone());
        app.tasks.toast(
            super::ToastKind::Info,
            format!(
                "Launching {n} bot{} on {}",
                if n == 1 { "" } else { "s" },
                opts.server.trim()
            ),
        );
        self.show_launch = false;
        self.selected = None; // the first new bot gets selected when it appears
    }

    // -----------------------------------------------------------------------
    // Bot view
    // -----------------------------------------------------------------------

    fn bot_header(&mut self, ui: &mut Ui, app: &AppCtx, bot: &Arc<Bot>) {
        let status = bot.status();
        let narrow = widgets::is_narrow(ui);
        ui.horizontal(|ui| {
            super::heads::avatar(ui, &app.store.paths.data_dir, &bot.username(), 28.0);
            widgets::dot(ui, widgets::status_color(&status), 5.0);
            ui.add(egui::Label::new(RichText::new(bot.username()).size(19.0).strong()).truncate());
            widgets::pill(ui, &status.label(), widgets::status_color(&status));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let button = |ui: &mut Ui, icon: &str, label: &str| {
                    if narrow {
                        widgets::tool_button(ui, icon, label)
                    } else {
                        widgets::icon_button(ui, icon, label)
                    }
                };
                let remove = if narrow {
                    widgets::tool_button(ui, icons::TRASH, "Remove")
                } else {
                    widgets::danger_button(ui, &format!("{}  Remove", icons::TRASH))
                };
                if remove.clicked() {
                    self.viewer.release(ui.ctx(), Some(bot));
                    app.bots.remove(bot.id);
                }
                if status.is_active() || matches!(status, BotStatus::Reconnecting { .. }) {
                    if button(ui, icons::SIGN_OUT, "Disconnect").clicked() {
                        bot.disconnect();
                    }
                } else if button(ui, icons::SIGN_IN, "Connect").clicked() {
                    bot.connect();
                }
                if status.is_active() && button(ui, icons::ARROWS_CLOCKWISE, "Reconnect").clicked()
                {
                    bot.connect();
                }
            });
        });
        let settings = bot.settings.read().clone();
        let proxy = settings
            .proxy
            .and_then(|id| app.store.read().proxy(id).map(|p| p.display_name()))
            .unwrap_or_else(|| "no proxy".into());
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 14.0;
            let meta = |ui: &mut Ui, icon: &str, text: String| {
                ui.label(
                    RichText::new(format!("{icon} {text}"))
                        .size(12.0)
                        .color(theme::text_dim()),
                );
            };
            meta(ui, icons::GLOBE_SIMPLE, settings.server.clone());
            meta(ui, icons::SHIELD, proxy);
            if let Some(started) = bot.session_started() {
                let secs = started.elapsed().as_secs();
                meta(
                    ui,
                    icons::CLOCK,
                    format!("{}:{:02}:{:02}", secs / 3600, (secs / 60) % 60, secs % 60),
                );
            }
            let reconnects = bot.reconnects.load(std::sync::atomic::Ordering::Relaxed);
            if reconnects > 0 {
                meta(
                    ui,
                    icons::ARROWS_CLOCKWISE,
                    format!("{reconnects} reconnects"),
                );
            }
        });
        if let Some(detail) = status.detail() {
            ui.add(
                egui::Label::new(
                    RichText::new(detail)
                        .size(12.5)
                        .color(widgets::status_color(&status)),
                )
                .wrap(),
            );
        }
    }

    fn bot_view(&mut self, ui: &mut Ui, app: &AppCtx, bot: &Arc<Bot>) {
        self.bot_header(ui, app, bot);
        ui.add_space(6.0);

        // tabs (icons only when space is tight)
        let has_gui = bot.with_view(|v| v.container.is_some());
        let compact_tabs = ui.available_width() < 620.0;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            for tab in Tab::ALL {
                let mut text = if compact_tabs {
                    tab.icon().to_owned()
                } else {
                    format!("{}  {}", tab.icon(), tab.label())
                };
                if tab == Tab::Inventory && has_gui {
                    text.push_str(" ●");
                }
                let r = tab_button(ui, &text, self.tab == tab);
                let r = if compact_tabs {
                    r.on_hover_text(tab.label())
                } else {
                    r
                };
                if r.clicked() {
                    self.tab = tab;
                }
            }
        });
        ui.add_space(8.0);

        if self.tab != Tab::Actions && self.held_dir.is_some() {
            self.held_dir = None;
            let _ = actions::walk(bot, WalkDirection::None, None);
        }
        if self.tab != Tab::View {
            self.viewer.release(ui.ctx(), Some(bot));
        }

        let scrolled =
            |ui: &mut Ui, page: &mut Self, f: fn(&mut Self, &mut Ui, &AppCtx, &Arc<Bot>)| {
                ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| f(page, ui, app, bot));
            };
        match self.tab {
            Tab::View => self.viewer.ui(ui, app, bot),
            Tab::Console => self.console_tab(ui, app, bot),
            Tab::Inventory => scrolled(ui, self, Self::inventory_tab),
            Tab::World => scrolled(ui, self, Self::world_tab),
            Tab::Actions => scrolled(ui, self, Self::actions_tab),
            Tab::Automation => scrolled(ui, self, Self::automation_tab),
        }
    }

    // ----- console ---------------------------------------------------------

    fn console_tab(&mut self, ui: &mut Ui, app: &AppCtx, bot: &Arc<Bot>) {
        let (show_ts, prefix) = {
            let s = &app.store.read().settings;
            (
                self.show_timestamps_override.unwrap_or(s.show_timestamps),
                s.command_prefix.clone(),
            )
        };
        let narrow = widgets::is_narrow(ui);
        // suggestions row + input row + filter row
        let below = 104.0;
        let log_height = (ui.available_height() - below).max(120.0);

        if let Some(bar) = bot.action_bar() {
            ui.label(
                RichText::new(format!("{}  {bar}", icons::INFO))
                    .size(12.0)
                    .color(theme::warning()),
            );
        }

        widgets::inset(ui, |ui| {
            let h = log_height - 18.0;
            ui.set_min_height(h);
            let search = self.console_search.to_lowercase();
            ScrollArea::vertical()
                .auto_shrink([false, false])
                .stick_to_bottom(true)
                .max_height(h)
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 1.0;
                    let width = ui.available_width();
                    bot.with_console(|lines| {
                        for line in lines.iter() {
                            if !search.is_empty()
                                && !line.text.to_plain().to_lowercase().contains(&search)
                            {
                                continue;
                            }
                            let mut job = LayoutJob::default();
                            if show_ts {
                                job.append(
                                    &format!("{} ", line.time),
                                    0.0,
                                    egui::TextFormat {
                                        font_id: theme::mono(11.5),
                                        color: theme::text_faint(),
                                        ..Default::default()
                                    },
                                );
                            }
                            let default = widgets::line_color(line.kind);
                            if line.kind == crate::bot::LineKind::Input {
                                job.append(
                                    "› ",
                                    0.0,
                                    egui::TextFormat {
                                        font_id: theme::mono(13.0),
                                        color: theme::accent(),
                                        ..Default::default()
                                    },
                                );
                            }
                            widgets::append_styled(
                                &mut job,
                                &line.text,
                                default,
                                theme::mono(13.0),
                            );
                            job.wrap.max_width = width;
                            ui.add(egui::Label::new(job).selectable(true));
                        }
                    });
                });
        });

        // suggestions for client commands
        let typed = self.input.trim_start();
        let (rect, _) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), 18.0), Sense::hover());
        if let Some(rest) = typed.strip_prefix(&prefix)
            && !rest.contains(' ')
            && !rest.starts_with(&prefix)
        {
            let matches: Vec<_> = COMMANDS
                .iter()
                .filter(|c| c.name.starts_with(&rest.to_ascii_lowercase()))
                .take(4)
                .collect();
            ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
                ui.horizontal(|ui| {
                    for c in &matches {
                        ui.label(
                            RichText::new(format!("{prefix}{}", c.usage))
                                .monospace()
                                .size(11.5)
                                .color(theme::text_dim()),
                        )
                        .on_hover_text(c.help);
                    }
                    if !matches.is_empty() {
                        ui.label(
                            RichText::new("Tab to complete")
                                .size(11.0)
                                .color(theme::text_faint()),
                        );
                    }
                });
            });
        }

        ui.horizontal(|ui| {
            let id = ui.make_persistent_id(("console_input", bot.id));
            let focused = ui.memory(|m| m.has_focus(id));
            if focused && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Tab)) {
                self.complete_command(&prefix);
                move_cursor_to_end(ui, id, &self.input);
            }
            if focused
                && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowUp))
                && !self.history.is_empty()
            {
                let pos = match self.history_pos {
                    None => self.history.len() - 1,
                    Some(p) => p.saturating_sub(1),
                };
                self.history_pos = Some(pos);
                self.input = self.history[pos].clone();
                move_cursor_to_end(ui, id, &self.input);
            }
            if focused && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowDown)) {
                match self.history_pos {
                    Some(p) if p + 1 < self.history.len() => {
                        self.history_pos = Some(p + 1);
                        self.input = self.history[p + 1].clone();
                    }
                    _ => {
                        self.history_pos = None;
                        self.input.clear();
                    }
                }
                move_cursor_to_end(ui, id, &self.input);
            }

            let hint = if self.broadcast {
                format!("Send to ALL bots: chat, /command or {prefix}command")
            } else if narrow {
                format!("Chat, /command or {prefix}command")
            } else {
                format!("Chat, /command or {prefix}command  ({prefix}help for the list)")
            };
            // buttons from the right, then the input takes the rest
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if !narrow {
                    self.console_toggles(ui, bot, show_ts);
                }
                let send = if narrow {
                    widgets::tool_button(ui, icons::PAPER_PLANE_RIGHT, "Send").clicked()
                } else {
                    widgets::primary_button(ui, &format!("{}  Send", icons::PAPER_PLANE_RIGHT))
                        .clicked()
                };
                let resp = ui.add(
                    TextEdit::singleline(&mut self.input)
                        .id(id)
                        .hint_text(hint)
                        .font(theme::mono(13.5))
                        // keep the focus on Tab so it can complete commands
                        .lock_focus(true)
                        .desired_width(ui.available_width())
                        .margin(egui::Margin::symmetric(8, 6)),
                );
                let enter = resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                if (enter || send) && !self.input.trim().is_empty() {
                    let line = std::mem::take(&mut self.input);
                    if self.history.last() != Some(&line) {
                        self.history.push(line.clone());
                        if self.history.len() > 200 {
                            self.history.remove(0);
                        }
                    }
                    self.history_pos = None;
                    if self.broadcast {
                        for b in app.bots.bots() {
                            b.submit_line(&line);
                        }
                    } else {
                        bot.submit_line(&line);
                    }
                    resp.request_focus();
                } else if enter {
                    resp.request_focus();
                }
            });
        });
        ui.horizontal(|ui| {
            ui.label(RichText::new(icons::MAGNIFYING_GLASS).color(theme::text_faint()));
            ui.add(
                TextEdit::singleline(&mut self.console_search)
                    .hint_text("Filter console")
                    .desired_width(180.0_f32.min((ui.available_width() - 150.0).max(80.0))),
            );
            if narrow {
                self.console_toggles(ui, bot, show_ts);
            }
            if bot.status().is_online() {
                let n = crate::script::running_for(bot.id).len()
                    + crate::macros::running_on(bot.id).len();
                if n > 0 {
                    ui.label(
                        RichText::new(format!("{} {n} running", icons::LIGHTNING))
                            .size(12.0)
                            .color(theme::purple()),
                    );
                }
            }
        });
    }

    /// Broadcast, timestamps and clear (in reverse order inside
    /// right-to-left layouts, so they always read the same way).
    fn console_toggles(&mut self, ui: &mut Ui, bot: &Arc<Bot>, show_ts: bool) {
        let rtl = ui.layout().prefer_right_to_left();
        let mut items: [u8; 3] = [0, 1, 2];
        if rtl {
            items.reverse();
        }
        for item in items {
            match item {
                0 => {
                    ui.toggle_value(&mut self.broadcast, format!("{} All", icons::BROADCAST))
                        .on_hover_text("Send what you type to every bot");
                }
                1 => {
                    let mut ts = show_ts;
                    if ui
                        .toggle_value(&mut ts, icons::CLOCK)
                        .on_hover_text("Show timestamps")
                        .changed()
                    {
                        self.show_timestamps_override = Some(ts);
                    }
                }
                _ => {
                    if widgets::tool_button(ui, icons::BROOM, "Clear console").clicked() {
                        bot.clear_console();
                    }
                }
            }
        }
    }

    fn complete_command(&mut self, prefix: &str) {
        let typed = self.input.trim_start().to_owned();
        let Some(rest) = typed.strip_prefix(prefix) else {
            return;
        };
        if rest.contains(' ') {
            return;
        }
        let lower = rest.to_ascii_lowercase();
        let matches: Vec<&str> = COMMANDS
            .iter()
            .map(|c| c.name)
            .filter(|n| n.starts_with(&lower))
            .collect();
        if matches.len() == 1 {
            self.input = format!("{prefix}{} ", matches[0]);
        } else if matches.len() > 1 {
            // complete the common prefix
            let first = matches[0];
            let mut common = first.len();
            for m in &matches[1..] {
                common = common.min(
                    first
                        .chars()
                        .zip(m.chars())
                        .take_while(|(a, b)| a == b)
                        .count(),
                );
            }
            if common > lower.len() {
                self.input = format!("{prefix}{}", &first[..common]);
            }
        }
    }

    // ----- inventory -------------------------------------------------------

    fn click_selector(&mut self, ui: &mut Ui) {
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new("Left click")
                    .color(theme::text_dim())
                    .size(12.5),
            );
            widgets::segmented(
                ui,
                &mut self.left_click,
                &[
                    (LeftClick::Pickup, "Pick up"),
                    (LeftClick::Shift, "Move"),
                    (LeftClick::DropOne, "Drop one"),
                    (LeftClick::DropStack, "Drop stack"),
                ],
            );
        });
        widgets::hint(
            ui,
            "Right click = right click · Shift+click = move · Middle = clone · hover + 1-9 = swap with hotbar · hover + Q = drop (Ctrl+Q stack)",
        );
    }

    /// Handle mouse/keyboard input on a slot. `slot` is the index in the
    /// currently open menu.
    fn slot_input(
        &self,
        ui: &Ui,
        resp: &egui::Response,
        bot: &Arc<Bot>,
        slot: usize,
        app: &AppCtx,
    ) {
        let mut mode = None;
        let mods = ui.input(|i| i.modifiers);
        if resp.clicked() {
            mode = Some(if mods.shift {
                ClickMode::Shift
            } else if mods.ctrl {
                ClickMode::DropAll
            } else {
                self.left_click.mode()
            });
        } else if resp.secondary_clicked() {
            mode = Some(ClickMode::Right);
        } else if resp.middle_clicked() {
            mode = Some(ClickMode::Middle);
        } else if resp.hovered() {
            ui.input(|i| {
                const NUMS: [Key; 9] = [
                    Key::Num1,
                    Key::Num2,
                    Key::Num3,
                    Key::Num4,
                    Key::Num5,
                    Key::Num6,
                    Key::Num7,
                    Key::Num8,
                    Key::Num9,
                ];
                for (n, k) in NUMS.iter().enumerate() {
                    if i.key_pressed(*k) {
                        mode = Some(ClickMode::Swap(n as u8));
                    }
                }
                if i.key_pressed(Key::F) {
                    mode = Some(ClickMode::Swap(40));
                }
                if i.key_pressed(Key::Q) {
                    mode = Some(if i.modifiers.ctrl {
                        ClickMode::DropAll
                    } else {
                        ClickMode::Drop
                    });
                }
            });
        }
        if let Some(mode) = mode {
            match bot.client() {
                Some(client) => {
                    if let Err(e) = actions::click(&client, slot, mode) {
                        app.tasks.err(format!("{e:#}"));
                    }
                }
                None => app.tasks.err("The bot isn't connected"),
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn slot(
        &self,
        ui: &mut Ui,
        app: &AppCtx,
        bot: &Arc<Bot>,
        item: Option<&ItemView>,
        menu_slot: Option<usize>,
        label: &str,
        highlight: Option<Color32>,
        size: f32,
    ) {
        let resp = widgets::item_slot(ui, item, size, highlight);
        let resp = match item {
            Some(it) => resp.on_hover_ui(|ui| widgets::item_tooltip(ui, it, label)),
            None => resp.on_hover_text(RichText::new(label).size(11.5).color(theme::text_faint())),
        };
        if let Some(s) = menu_slot {
            self.slot_input(ui, &resp, bot, s, app);
        }
    }

    fn inventory_tab(&mut self, ui: &mut Ui, app: &AppCtx, bot: &Arc<Bot>) {
        let view = bot.view();
        if !view.in_world {
            widgets::empty_state(
                ui,
                icons::BACKPACK,
                "Not in a world",
                "The inventory appears once the bot has spawned.",
            );
            return;
        }
        self.click_selector(ui);
        ui.add_space(8.0);
        let gap = 4.0;
        // slots shrink on narrow windows so a row of 9 always fits
        let size =
            ((ui.available_width() - 34.0 - 8.0 * gap) / 9.0).clamp(26.0, widgets::SLOT_SIZE);

        if let Some(gui) = &view.container {
            self.container_card(ui, app, bot, gui, &view, size, gap);
            ui.add_space(10.0);
        }

        // While a GUI is open the player's inventory has different slot
        // numbers (it comes after the container's slots).
        let container_slots = view.container.as_ref().map(|c| c.container_slots);
        let map = |player_slot: usize| -> Option<usize> {
            match container_slots {
                None => Some(player_slot),
                Some(n) => match player_slot {
                    9..=35 => Some(n + player_slot - 9),
                    36..=44 => Some(n + 27 + player_slot - 36),
                    _ => None, // armor/crafting/offhand aren't part of other menus
                },
            }
        };
        let inv = &view.inventory;
        let get = |i: usize| inv.get(i).and_then(|s| s.as_ref());

        widgets::card(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = gap;
                    widgets::section_title(ui, "Armor");
                    for (i, name) in [
                        (5, "Helmet"),
                        (6, "Chestplate"),
                        (7, "Leggings"),
                        (8, "Boots"),
                    ] {
                        self.slot(
                            ui,
                            app,
                            bot,
                            get(i),
                            map(i),
                            &format!("{name} (slot {i})"),
                            None,
                            size,
                        );
                    }
                });
                ui.add_space(12.0);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = gap;
                    widgets::section_title(ui, "Offhand");
                    self.slot(
                        ui,
                        app,
                        bot,
                        get(45),
                        map(45),
                        "Offhand (slot 45)",
                        None,
                        size,
                    );
                    ui.add_space(8.0);
                    widgets::section_title(ui, "Crafting");
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = gap;
                        self.slot(ui, app, bot, get(1), map(1), "Craft (slot 1)", None, size);
                        self.slot(ui, app, bot, get(2), map(2), "Craft (slot 2)", None, size);
                    });
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = gap;
                        self.slot(ui, app, bot, get(3), map(3), "Craft (slot 3)", None, size);
                        self.slot(ui, app, bot, get(4), map(4), "Craft (slot 4)", None, size);
                        ui.label(RichText::new(icons::ARROW_RIGHT).color(theme::text_faint()));
                        self.slot(
                            ui,
                            app,
                            bot,
                            get(0),
                            map(0),
                            "Craft result (slot 0)",
                            None,
                            size,
                        );
                    });
                });
                ui.add_space(12.0);
                ui.vertical(|ui| {
                    ui.set_max_width(230.0);
                    ui.spacing_mut().item_spacing.y = gap;
                    widgets::section_title(ui, "Status");
                    widgets::stat_bar(
                        ui,
                        icons::HEART,
                        "Health",
                        view.health,
                        20.0,
                        theme::error(),
                        &format!("{:.1}", view.health),
                    );
                    widgets::stat_bar(
                        ui,
                        icons::FORK_KNIFE,
                        "Food",
                        view.food as f32,
                        20.0,
                        theme::warning(),
                        &view.food.to_string(),
                    );
                    if container_slots.is_none()
                        && let Some(carried) = &view.carried
                    {
                        ui.add_space(6.0);
                        carried_row(ui, app, bot, carried);
                    }
                });
            });
            if container_slots.is_some() {
                ui.add_space(4.0);
                widgets::hint(
                    ui,
                    "A GUI is open: armor, crafting and offhand slots can't be clicked until it's closed.",
                );
            }
            ui.add_space(10.0);
            widgets::section_title(ui, "Inventory");
            for row in 0..3 {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = gap;
                    for col in 0..9 {
                        let i = 9 + row * 9 + col;
                        self.slot(
                            ui,
                            app,
                            bot,
                            get(i),
                            map(i),
                            &format!("Inventory (slot {i})"),
                            None,
                            size,
                        );
                    }
                });
                ui.add_space(gap - ui.spacing().item_spacing.y);
            }
            ui.add_space(8.0);
            widgets::section_title(ui, "Hotbar");
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                for col in 0..9 {
                    let i = 36 + col;
                    let hl = (view.selected_slot as usize == col).then_some(theme::accent());
                    self.slot(
                        ui,
                        app,
                        bot,
                        get(i),
                        map(i),
                        &format!("Hotbar {} (slot {i})", col + 1),
                        hl,
                        size,
                    );
                }
            });
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                for col in 0..9u8 {
                    let selected = view.selected_slot == col;
                    let r = ui
                        .add_sized(
                            [size, 20.0],
                            egui::Button::new(RichText::new((col + 1).to_string()).size(11.0))
                                .fill(if selected {
                                    theme::accent_dim()
                                } else {
                                    theme::bg3()
                                }),
                        )
                        .on_hover_text("Select this hotbar slot");
                    if r.clicked()
                        && let Some(c) = bot.client()
                        && let Err(e) = actions::select_hotbar(&c, col)
                    {
                        app.tasks.err(format!("{e:#}"));
                    }
                }
            });
        });
        ui.add_space(8.0);
        ui.horizontal_wrapped(|ui| {
            if widgets::icon_button(ui, icons::HAND_POINTING, "Use held item").clicked()
                && let Some(c) = bot.client()
                && let Err(e) = actions::use_item(&c)
            {
                app.tasks.err(format!("{e:#}"));
            }
            if widgets::icon_button(ui, icons::ARROW_FAT_DOWN, "Drop held stack").clicked() {
                bot.submit_line(&format!(
                    "{}drop held",
                    app.store.read().settings.command_prefix
                ));
            }
            if widgets::icon_button(ui, icons::BACKPACK, "List in console").clicked() {
                bot.submit_line(&format!("{}inv", app.store.read().settings.command_prefix));
                self.tab = Tab::Console;
            }
        });
        ui.add_space(4.0);
        widgets::hint(
            ui,
            "Scripts can do this too: click(slot, \"shift\"), click_item(\"Diamond\"), gui_items(), gui_title(). See the Scripts page.",
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn container_card(
        &mut self,
        ui: &mut Ui,
        app: &AppCtx,
        bot: &Arc<Bot>,
        gui: &ContainerView,
        view: &WorldView,
        size: f32,
        gap: f32,
    ) {
        widgets::card(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                widgets::styled_label(ui, &gui.title, theme::text(), 16.0);
                widgets::pill(
                    ui,
                    gui.kind.strip_prefix("minecraft:").unwrap_or(&gui.kind),
                    theme::info(),
                );
                ui.label(
                    RichText::new(format!(
                        "window {} · {} slots",
                        gui.window_id, gui.container_slots
                    ))
                    .size(12.0)
                    .color(theme::text_faint()),
                );
            });
            ui.horizontal_wrapped(|ui| {
                let busy = app.tasks.is_busy(&format!("takeall:{}", bot.id));
                if ui
                    .add_enabled(
                        !busy,
                        egui::Button::new(format!("{}  Take all", icons::ARROW_FAT_DOWN)),
                    )
                    .on_hover_text(
                        "Shift-click every filled slot of the container into your inventory",
                    )
                    .clicked()
                {
                    let bot = bot.clone();
                    let filled: Vec<usize> = gui
                        .slots
                        .iter()
                        .take(gui.container_slots)
                        .flatten()
                        .map(|i| i.slot)
                        .collect();
                    app.tasks.spawn(format!("takeall:{}", bot.id), async move {
                        let client = bot.require_client()?;
                        let cancel = crate::cancel::Cancel::new();
                        for s in &filled {
                            actions::click_paced(&bot, &client, *s, ClickMode::Shift, &cancel)
                                .await?;
                        }
                        Ok(format!("Moved {} stacks", filled.len()))
                    });
                }
                if ui.button(format!("{}  Close", icons::X)).clicked()
                    && let Some(c) = bot.client()
                    && let Err(e) = actions::close_container(&c)
                {
                    app.tasks.err(format!("{e:#}"));
                }
            });
            ui.add_space(6.0);
            let columns = gui.columns.max(1);
            let rows = gui.container_slots.div_ceil(columns);
            let size = if columns > 9 {
                // wider than the inventory: shrink to fit
                ((ui.available_width() - (columns as f32 - 1.0) * gap) / columns as f32)
                    .clamp(18.0, size)
            } else {
                size
            };
            for row in 0..rows {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = gap;
                    for col in 0..columns {
                        let i = row * columns + col;
                        if i >= gui.container_slots {
                            break;
                        }
                        let item = gui.slots.get(i).and_then(|s| s.as_ref());
                        self.slot(
                            ui,
                            app,
                            bot,
                            item,
                            Some(i),
                            &format!("Slot {i}"),
                            None,
                            size,
                        );
                    }
                });
                ui.add_space(gap - ui.spacing().item_spacing.y);
            }
            if let Some(carried) = &view.carried {
                ui.add_space(6.0);
                carried_row(ui, app, bot, carried);
            }
        });
    }

    // ----- world -----------------------------------------------------------

    fn world_tab(&mut self, ui: &mut Ui, app: &AppCtx, bot: &Arc<Bot>) {
        let view = bot.view();
        if !view.in_world {
            widgets::empty_state(
                ui,
                icons::COMPASS,
                "Not in a world",
                "World information appears once the bot has spawned.",
            );
            return;
        }
        widgets::two_panes(
            ui,
            300.0,
            |ui| {
                widgets::card(ui, |ui| {
                    widgets::section_title(ui, "Player");
                    widgets::stat_bar(
                        ui,
                        icons::HEART,
                        "Health",
                        view.health,
                        20.0,
                        theme::error(),
                        &format!("{:.1} / 20", view.health),
                    );
                    widgets::stat_bar(
                        ui,
                        icons::FORK_KNIFE,
                        "Food",
                        view.food as f32,
                        20.0,
                        theme::warning(),
                        &format!("{} / 20 (sat {:.1})", view.food, view.saturation),
                    );
                    widgets::stat_bar(
                        ui,
                        icons::STAR,
                        "Experience",
                        view.xp_progress,
                        1.0,
                        theme::success(),
                        &format!("level {}", view.xp_level),
                    );
                    ui.add_space(4.0);
                    widgets::key_value(
                        ui,
                        "Position",
                        format!(
                            "{:.2}  {:.2}  {:.2}",
                            view.position[0], view.position[1], view.position[2]
                        ),
                    );
                    widgets::key_value(
                        ui,
                        "Facing",
                        format!("{} ({:.0}°, {:.0}°)", view.facing(), view.yaw, view.pitch),
                    );
                    widgets::key_value(ui, "Dimension", view.dimension.clone());
                    widgets::key_value(ui, "Game mode", view.gamemode.clone());
                    widgets::key_value(ui, "On ground", if view.on_ground { "yes" } else { "no" });
                    widgets::key_value(
                        ui,
                        "Ping",
                        view.ping.map(|p| format!("{p} ms")).unwrap_or("?".into()),
                    );
                    if view.pathfinding {
                        widgets::key_value(ui, "Pathfinder", "moving…");
                    }
                    if view.dead {
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(format!("{} Dead", icons::SKULL))
                                    .color(theme::error()),
                            );
                            if ui.button("Respawn").clicked()
                                && let Some(c) = bot.client()
                            {
                                let _ = actions::respawn(&c);
                            }
                        });
                    }
                    ui.add_space(4.0);
                    if ui
                        .button(format!("{}  Copy position", icons::COPY))
                        .clicked()
                    {
                        let [x, y, z] = view.block_pos();
                        ui.ctx().copy_text(format!("{x} {y} {z}"));
                        app.tasks.ok("Copied");
                    }
                });
                ui.add_space(10.0);
                widgets::card(ui, |ui| {
                    widgets::section_title(ui, &format!("Players online ({})", view.players.len()));
                    ScrollArea::vertical()
                        .id_salt("players")
                        .max_height(260.0)
                        .show(ui, |ui| {
                            for p in &view.players {
                                ui.horizontal(|ui| {
                                    match &p.display {
                                        Some(d) => {
                                            widgets::styled_label(ui, d, theme::text(), 13.5);
                                        }
                                        None => {
                                            ui.label(&p.name);
                                        }
                                    }
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        ui.label(
                                            RichText::new(format!("{} ms", p.latency))
                                                .size(11.5)
                                                .color(theme::text_faint()),
                                        );
                                    });
                                });
                            }
                        });
                });
            },
            |ui| {
                widgets::card(ui, |ui| {
                    widgets::section_title(
                        ui,
                        &format!("Nearby entities ({})", view.entities.len()),
                    );
                    let prefix = app.store.read().settings.command_prefix.clone();
                    ScrollArea::vertical()
                        .id_salt("entities")
                        .max_height(560.0)
                        .show(ui, |ui| {
                            for e in &view.entities {
                                ui.horizontal(|ui| {
                                    let (icon, color) = if e.is_player {
                                        (icons::USER, theme::info())
                                    } else if actions::is_hostile(&e.kind) {
                                        (icons::SKULL, theme::error())
                                    } else {
                                        (icons::CUBE, theme::text_dim())
                                    };
                                    ui.label(RichText::new(icon).color(color));
                                    // buttons first (right to left) so long names truncate
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        if widgets::tool_button(ui, icons::MAP_PIN, "Walk there")
                                            .clicked()
                                        {
                                            bot.submit_line(&format!(
                                                "{prefix}near {:.0} {:.0} {:.0} 2",
                                                e.pos[0], e.pos[1], e.pos[2]
                                            ));
                                        }
                                        if widgets::tool_button(ui, icons::EYE, "Look at").clicked()
                                            && let Some(c) = bot.client()
                                            && let Some(ent) = actions::ecs_entity(&c, e.id)
                                        {
                                            let _ = actions::look_at_entity(&c, ent);
                                        }
                                        if widgets::tool_button(
                                            ui,
                                            icons::HAND_POINTING,
                                            "Interact (right click)",
                                        )
                                        .clicked()
                                        {
                                            bot.submit_line(&format!(
                                                "{prefix}rightclick {}",
                                                e.id
                                            ));
                                        }
                                        if widgets::tool_button(ui, icons::SWORD, "Attack")
                                            .clicked()
                                        {
                                            bot.submit_line(&format!("{prefix}attack {}", e.id));
                                        }
                                        ui.label(
                                            RichText::new(format!("{:.1}m", e.distance))
                                                .size(11.5)
                                                .color(theme::text_faint()),
                                        );
                                        ui.with_layout(
                                            Layout::left_to_right(Align::Center),
                                            |ui| {
                                                ui.add(
                                                    egui::Label::new(
                                                        RichText::new(&e.name).color(theme::text()),
                                                    )
                                                    .truncate(),
                                                )
                                                .on_hover_text(format!(
                                                    "{} · id {} · {:.1} {:.1} {:.1}",
                                                    e.kind, e.id, e.pos[0], e.pos[1], e.pos[2]
                                                ));
                                            },
                                        );
                                    });
                                });
                            }
                            if view.entities.is_empty() {
                                widgets::hint(ui, "Nothing nearby.");
                            }
                        });
                });
            },
        );
    }

    // ----- actions ---------------------------------------------------------

    fn actions_tab(&mut self, ui: &mut Ui, app: &AppCtx, bot: &Arc<Bot>) {
        let view = bot.view();
        if !view.in_world {
            widgets::empty_state(
                ui,
                icons::GAME_CONTROLLER,
                "Not in a world",
                "Controls work once the bot has spawned.",
            );
            return;
        }
        let prefix = app.store.read().settings.command_prefix.clone();
        let Some(client) = bot.client() else { return };

        widgets::two_panes(
            ui,
            320.0,
            |ui| {
                widgets::card(ui, |ui| {
                    widgets::section_title(ui, "Movement");
                    widgets::hint(
                        ui,
                        "Hold a button to walk. For full control (mouse look, mining, building) open the View tab and click into it.",
                    );
                    ui.add_space(4.0);
                    let mut held: Option<WalkDirection> = None;
                    let size = Vec2::new(46.0, 36.0);
                    let grid = [
                        [
                            (
                                icons::ARROW_UP_LEFT,
                                WalkDirection::ForwardLeft,
                                "Forward-left",
                            ),
                            (icons::ARROW_UP, WalkDirection::Forward, "Forward (W)"),
                            (
                                icons::ARROW_UP_RIGHT,
                                WalkDirection::ForwardRight,
                                "Forward-right",
                            ),
                        ],
                        [
                            (icons::ARROW_LEFT, WalkDirection::Left, "Left (A)"),
                            (icons::CIRCLE, WalkDirection::None, "Stop"),
                            (icons::ARROW_RIGHT, WalkDirection::Right, "Right (D)"),
                        ],
                        [
                            (
                                icons::ARROW_DOWN_LEFT,
                                WalkDirection::BackwardLeft,
                                "Back-left",
                            ),
                            (icons::ARROW_DOWN, WalkDirection::Backward, "Back (S)"),
                            (
                                icons::ARROW_DOWN_RIGHT,
                                WalkDirection::BackwardRight,
                                "Back-right",
                            ),
                        ],
                    ];
                    ui.horizontal_wrapped(|ui| {
                        ui.vertical(|ui| {
                            for row in grid {
                                ui.horizontal(|ui| {
                                    for (icon, dir, tip) in row {
                                        let r = ui
                                            .add(
                                                egui::Button::new(RichText::new(icon).size(18.0))
                                                    .min_size(size),
                                            )
                                            .on_hover_text(tip);
                                        if r.is_pointer_button_down_on()
                                            && dir != WalkDirection::None
                                        {
                                            held = Some(dir);
                                        }
                                        if r.clicked() && dir == WalkDirection::None {
                                            actions::stop_movement(bot);
                                        }
                                    }
                                });
                            }
                        });
                        ui.add_space(8.0);
                        ui.vertical(|ui| {
                            let bsize = Vec2::new(108.0, 28.0);
                            if ui
                                .add(
                                    egui::Button::new(format!("{}  Jump", icons::ARROW_FAT_UP))
                                        .min_size(bsize),
                                )
                                .clicked()
                            {
                                let _ = actions::guard(|| client.jump());
                            }
                            let mut sneak = view.crouching;
                            if ui
                                .add(
                                    egui::Button::new(format!("{}  Sneak", icons::ARROW_FAT_DOWN))
                                        .selected(sneak)
                                        .min_size(bsize),
                                )
                                .clicked()
                            {
                                sneak = !sneak;
                                let _ = actions::guard(|| client.set_crouching(sneak));
                            }
                            let sprint = ui
                                .add(
                                    egui::Button::new(format!(
                                        "{}  Sprint",
                                        icons::PERSON_SIMPLE_RUN
                                    ))
                                    .min_size(bsize),
                                )
                                .on_hover_text("Hold to sprint forward");
                            if sprint.is_pointer_button_down_on() {
                                held = Some(WalkDirection::Forward);
                                if self.held_dir.is_none() {
                                    let _ = actions::sprint(bot, None);
                                }
                            }
                            if ui
                                .add(
                                    egui::Button::new(format!("{}  Stop all", icons::STOP))
                                        .min_size(bsize),
                                )
                                .clicked()
                            {
                                actions::stop_movement(bot);
                            }
                        });
                    });
                    ui.add_space(6.0);
                    widgets::toggle(
                        ui,
                        &mut self.keyboard_control,
                        "Keyboard control here (W A S D, Space, Shift)",
                    );
                    if self.keyboard_control && !ui.ctx().wants_keyboard_input() {
                        ui.input(|i| {
                            let w = i.key_down(Key::W);
                            let s = i.key_down(Key::S);
                            let a = i.key_down(Key::A);
                            let d = i.key_down(Key::D);
                            let dir = match (w, s, a, d) {
                                (true, false, true, false) => Some(WalkDirection::ForwardLeft),
                                (true, false, false, true) => Some(WalkDirection::ForwardRight),
                                (false, true, true, false) => Some(WalkDirection::BackwardLeft),
                                (false, true, false, true) => Some(WalkDirection::BackwardRight),
                                (true, false, _, _) => Some(WalkDirection::Forward),
                                (false, true, _, _) => Some(WalkDirection::Backward),
                                (_, _, true, false) => Some(WalkDirection::Left),
                                (_, _, false, true) => Some(WalkDirection::Right),
                                _ => None,
                            };
                            if dir.is_some() {
                                held = dir;
                            }
                            if i.key_pressed(Key::Space) {
                                let _ = actions::guard(|| client.jump());
                            }
                            if i.modifiers.shift != view.crouching {
                                let on = i.modifiers.shift;
                                let _ = actions::guard(|| client.set_crouching(on));
                            }
                        });
                        ui.ctx().request_repaint();
                    }
                    if held != self.held_dir {
                        let _ = actions::walk(bot, held.unwrap_or(WalkDirection::None), None);
                        self.held_dir = held;
                    }
                });
                ui.add_space(10.0);
                widgets::card(ui, |ui| {
                    widgets::section_title(ui, "Look");
                    if self.look == [0.0, 0.0] {
                        self.look = [view.yaw, view.pitch];
                    }
                    ui.horizontal_wrapped(|ui| {
                        ui.label("Yaw");
                        ui.add(
                            egui::DragValue::new(&mut self.look[0])
                                .range(-180.0..=180.0)
                                .speed(1.0)
                                .suffix("°"),
                        );
                        ui.label("Pitch");
                        ui.add(
                            egui::DragValue::new(&mut self.look[1])
                                .range(-90.0..=90.0)
                                .speed(1.0)
                                .suffix("°"),
                        );
                        if ui.button("Set").clicked() {
                            let _ = actions::look(&client, self.look[0], self.look[1]);
                        }
                        if ui.button("Current").clicked() {
                            self.look = [view.yaw, view.pitch];
                        }
                    });
                    ui.horizontal_wrapped(|ui| {
                        for (label, yaw) in [
                            ("South", 0.0),
                            ("West", 90.0),
                            ("North", 180.0),
                            ("East", -90.0),
                        ] {
                            if ui.small_button(label).clicked() {
                                self.look = [yaw, 0.0];
                                let _ = actions::look(&client, yaw, 0.0);
                            }
                        }
                    });
                });
            },
            |ui| {
                widgets::card(ui, |ui| {
                    widgets::section_title(ui, "Go to");
                    ui.horizontal_wrapped(|ui| {
                        for (i, axis) in ["X", "Y", "Z"].iter().enumerate() {
                            ui.add(
                                TextEdit::singleline(&mut self.goto[i])
                                    .hint_text(*axis)
                                    .desired_width(60.0),
                            );
                        }
                        if ui
                            .small_button("Here")
                            .on_hover_text("Fill in the current position")
                            .clicked()
                        {
                            let [x, y, z] = view.block_pos();
                            self.goto = [x.to_string(), y.to_string(), z.to_string()];
                        }
                    });
                    ui.horizontal_wrapped(|ui| {
                        let filled: Vec<&str> = self
                            .goto
                            .iter()
                            .map(|s| s.trim())
                            .filter(|s| !s.is_empty())
                            .collect();
                        if widgets::primary_button(ui, &format!("{}  Go", icons::MAP_PIN)).clicked()
                        {
                            let line = match (
                                self.goto[0].trim(),
                                self.goto[1].trim(),
                                self.goto[2].trim(),
                            ) {
                                (x, "", z) if !x.is_empty() && !z.is_empty() => {
                                    format!("{prefix}goto {x} {z}")
                                }
                                ("", y, "") if !y.is_empty() => format!("{prefix}goto y {y}"),
                                _ => format!("{prefix}goto {}", filled.join(" ")),
                            };
                            bot.submit_line(&line);
                        }
                        if ui.button(format!("{}  Stop", icons::STOP)).clicked() {
                            actions::stop_movement(bot);
                        }
                        if view.pathfinding {
                            widgets::spinner_label(ui, "moving");
                        }
                    });
                    widgets::hint(
                        ui,
                        "Leave Y empty to go to an X/Z column; use ~ for relative coordinates.",
                    );
                });
                ui.add_space(10.0);
                widgets::card(ui, |ui| {
                    widgets::section_title(ui, "Follow");
                    ui.horizontal_wrapped(|ui| {
                        egui::ComboBox::from_id_salt("follow_player")
                            .selected_text(if self.follow_target.is_empty() {
                                "Choose a player"
                            } else {
                                &self.follow_target
                            })
                            .width(150.0)
                            .show_ui(ui, |ui| {
                                let me = bot.username();
                                for e in
                                    view.entities.iter().filter(|e| e.is_player && e.name != me)
                                {
                                    ui.selectable_value(
                                        &mut self.follow_target,
                                        e.name.clone(),
                                        format!("{} ({:.0}m)", e.name, e.distance),
                                    );
                                }
                            });
                        ui.add(
                            egui::DragValue::new(&mut self.follow_distance)
                                .range(1.0..=16.0)
                                .speed(0.1)
                                .suffix(" m"),
                        );
                        if ui
                            .add_enabled(
                                !self.follow_target.is_empty(),
                                egui::Button::new("Follow"),
                            )
                            .clicked()
                        {
                            match actions::follow(
                                bot,
                                self.follow_target.clone(),
                                self.follow_distance,
                            ) {
                                Ok(()) => app.tasks.ok(format!("Following {}", self.follow_target)),
                                Err(e) => app.tasks.err(format!("{e:#}")),
                            }
                        }
                        if ui.button("Stop").clicked() {
                            actions::stop_movement(bot);
                        }
                    });
                });
                ui.add_space(10.0);
                widgets::card(ui, |ui| {
                    widgets::section_title(ui, "Combat");
                    let on = bot.tasks.lock().killaura.is_some();
                    let reach = app.store.read().settings.stealth.attack_reach;
                    ui.horizontal_wrapped(|ui| {
                        ui.label("Range");
                        ui.add(
                            egui::Slider::new(&mut self.aura_range, 1.0..=6.0)
                                .step_by(0.25)
                                .suffix(" m"),
                        );
                        egui::ComboBox::from_id_salt("aura_targets")
                            .selected_text(format!("{:?}", self.aura_targets))
                            .width(90.0)
                            .show_ui(ui, |ui| {
                                ui.selectable_value(
                                    &mut self.aura_targets,
                                    AuraTargets::Hostile,
                                    "Hostile",
                                );
                                ui.selectable_value(
                                    &mut self.aura_targets,
                                    AuraTargets::Players,
                                    "Players",
                                );
                                ui.selectable_value(
                                    &mut self.aura_targets,
                                    AuraTargets::All,
                                    "All",
                                );
                            });
                    });
                    if self.aura_range as f64 > reach + 1e-6 {
                        widgets::hint(
                            ui,
                            &format!(
                                "Hits are limited to {reach:.1} blocks (Settings → Behavior → Attack reach); farther targets are approached first."
                            ),
                        );
                    }
                    ui.horizontal_wrapped(|ui| {
                        if on {
                            if widgets::danger_button(ui, "Killaura: ON — stop").clicked()
                                && let Some(h) = bot.tasks.lock().killaura.take()
                            {
                                h.abort();
                            }
                        } else if ui
                            .button(format!("{}  Start killaura", icons::SWORD))
                            .clicked()
                            && let Err(e) =
                                actions::killaura(bot, self.aura_range as f64, self.aura_targets)
                        {
                            app.tasks.err(format!("{e:#}"));
                        }
                        if ui.button("Attack nearest hostile").clicked() {
                            bot.submit_line(&format!("{prefix}attack hostile"));
                        }
                    });
                });
                ui.add_space(10.0);
                widgets::card(ui, |ui| {
                    widgets::section_title(ui, "Actions");
                    ui.horizontal_wrapped(|ui| {
                        if ui
                            .button(format!("{}  Use item", icons::HAND_POINTING))
                            .clicked()
                        {
                            let _ = actions::use_item(&client);
                        }
                        if ui.button(format!("{}  Respawn", icons::HEART)).clicked() {
                            let _ = actions::respawn(&client);
                        }
                        if ui.button(format!("{}  Close GUI", icons::X)).clicked() {
                            let _ = actions::close_container(&client);
                        }
                        if ui.button(format!("{}  Status", icons::INFO)).clicked() {
                            bot.submit_line(&format!("{prefix}status"));
                            self.tab = Tab::Console;
                        }
                    });
                });
            },
        );
    }

    // ----- automation ------------------------------------------------------

    fn automation_tab(&mut self, ui: &mut Ui, app: &AppCtx, bot: &Arc<Bot>) {
        let macros = app.store.read().macros.clone();
        let scripts = crate::script::list_scripts(&app.store.paths.scripts_dir);
        widgets::two_panes(
            ui,
            300.0,
            |ui| {
                widgets::card(ui, |ui| {
                    widgets::section_title(ui, "Macros");
                    if macros.is_empty() {
                        widgets::hint(ui, "No macros yet. Create them on the Macros page.");
                    }
                    for m in &macros {
                        ui.horizontal(|ui| {
                            let running = crate::macros::is_running(bot.id, m.id);
                            ui.label(RichText::new(icons::LIGHTNING).color(if running {
                                theme::purple()
                            } else {
                                theme::text_faint()
                            }));
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if running {
                                    if ui.button(format!("{}  Stop", icons::STOP)).clicked() {
                                        crate::macros::stop_macros(bot.id, Some(&m.name));
                                    }
                                } else if ui.button(format!("{}  Run", icons::PLAY)).clicked()
                                    && !crate::macros::run_macro_id(bot, m.id, Vec::new())
                                {
                                    app.tasks.err("That macro is already running on this bot");
                                }
                                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                    ui.add(
                                        egui::Label::new(RichText::new(&m.name).strong())
                                            .truncate(),
                                    );
                                    if !m.triggers.is_empty() {
                                        let t: Vec<String> =
                                            m.triggers.iter().map(|t| t.label()).collect();
                                        let text = if m.enabled {
                                            t.join(", ")
                                        } else {
                                            format!("{} (triggers off)", t.join(", "))
                                        };
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(text)
                                                    .size(11.5)
                                                    .color(theme::text_faint()),
                                            )
                                            .truncate(),
                                        );
                                    }
                                });
                            });
                        });
                    }
                });
            },
            |ui| {
                widgets::card(ui, |ui| {
                    widgets::section_title(ui, "Scripts");
                    ui.horizontal_wrapped(|ui| {
                        egui::ComboBox::from_id_salt("bot_script")
                            .selected_text(if self.script_choice.is_empty() {
                                "Choose a script"
                            } else {
                                &self.script_choice
                            })
                            .width(180.0)
                            .show_ui(ui, |ui| {
                                for s in &scripts {
                                    ui.selectable_value(&mut self.script_choice, s.clone(), s);
                                }
                            });
                        if ui
                            .add_enabled(
                                !self.script_choice.is_empty(),
                                egui::Button::new(format!("{}  Run", icons::PLAY)),
                            )
                            .clicked()
                        {
                            match crate::script::start_named(bot, &self.script_choice) {
                                Ok(_) => app.tasks.ok(format!("Started {}", self.script_choice)),
                                Err(e) => app.tasks.err(format!("{e:#}")),
                            }
                        }
                    });
                    ui.add_space(6.0);
                    let running: Vec<_> = crate::script::all_running()
                        .into_iter()
                        .filter(|r| r.1 == bot.id)
                        .collect();
                    if running.is_empty() {
                        widgets::hint(ui, "No scripts running on this bot.");
                    }
                    for (id, _, name, elapsed) in running {
                        ui.horizontal(|ui| {
                            ui.add(egui::Spinner::new().size(12.0));
                            ui.label(RichText::new(&name).strong());
                            ui.label(
                                RichText::new(format!("{}s", elapsed.as_secs()))
                                    .size(11.5)
                                    .color(theme::text_faint()),
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui.button(format!("{}  Stop", icons::STOP)).clicked() {
                                    crate::script::stop_id(id);
                                }
                            });
                        });
                    }
                });
                ui.add_space(10.0);
                widgets::card(ui, |ui| {
                    widgets::section_title(ui, "Stop everything");
                    if widgets::danger_button(
                        ui,
                        &format!("{}  Stop scripts, macros and movement", icons::STOP),
                    )
                    .clicked()
                    {
                        let s = crate::script::stop_scripts(bot.id, None);
                        let m = crate::macros::stop_macros(bot.id, None);
                        actions::stop_movement(bot);
                        bot.cancel_console_commands();
                        if let Some(h) = bot.tasks.lock().killaura.take() {
                            h.abort();
                        }
                        app.tasks.ok(format!("Stopped {s} scripts and {m} macros"));
                    }
                });
            },
        );
    }
}

fn proxy_card(ui: &mut Ui, opts: &mut LaunchOptions, proxies: &[ProxyEntry]) {
    widgets::card(ui, |ui| {
        widgets::section_title(ui, "Proxy");
        let w = ui.available_width().min(280.0);
        egui::ComboBox::from_id_salt("proxy_mode")
            .selected_text(opts.proxy_mode.label())
            .width(w)
            .show_ui(ui, |ui| {
                for m in ProxyMode::ALL {
                    ui.selectable_value(&mut opts.proxy_mode, m, m.label());
                }
            });
        if opts.proxy_mode == ProxyMode::Fixed {
            let label = opts
                .fixed_proxy
                .and_then(|id| proxies.iter().find(|p| p.id == id))
                .map(|p| p.display_name())
                .unwrap_or_else(|| "Choose a proxy".into());
            egui::ComboBox::from_id_salt("fixed_proxy")
                .selected_text(label)
                .width(w)
                .show_ui(ui, |ui| {
                    for p in proxies {
                        ui.selectable_value(&mut opts.fixed_proxy, Some(p.id), p.display_name());
                    }
                });
        }
        if matches!(opts.proxy_mode, ProxyMode::Fixed | ProxyMode::RoundRobin) && proxies.is_empty()
        {
            ui.label(
                RichText::new("No proxies saved yet (see the Proxies page).")
                    .color(theme::warning()),
            );
        }
    });
}

fn options_card(
    ui: &mut Ui,
    opts: &mut LaunchOptions,
    macros: &[crate::config::MacroDef],
    scripts: &[String],
) {
    widgets::card(ui, |ui| {
        widgets::section_title(ui, "Options");
        widgets::form_row(ui, "Join delay", |ui| {
            ui.add(
                egui::DragValue::new(&mut opts.join_delay_ms)
                    .range(0..=60_000)
                    .speed(50)
                    .suffix(" ms"),
            );
            ui.label(
                RichText::new("between bots")
                    .size(12.0)
                    .color(theme::text_dim()),
            );
        });
        if opts.join_delay_ms < 4000 {
            widgets::hint(
                ui,
                "Most servers refuse joins from one IP closer together than 4 seconds.",
            );
        }
        widgets::form_row(ui, "Auto reconnect", |ui| {
            ui.checkbox(&mut opts.auto_reconnect, "");
            ui.add_enabled(
                opts.auto_reconnect,
                egui::DragValue::new(&mut opts.reconnect_delay_secs)
                    .range(1..=3600)
                    .suffix(" s"),
            );
        });
        widgets::form_row(ui, "Auto respawn", |ui| {
            ui.checkbox(&mut opts.auto_respawn, "");
        });
        widgets::form_row(ui, "On spawn, run macro", |ui| {
            let label = opts
                .spawn_macro
                .and_then(|id| macros.iter().find(|m| m.id == id))
                .map(|m| m.name.clone())
                .unwrap_or_else(|| "None".into());
            egui::ComboBox::from_id_salt("spawn_macro")
                .selected_text(label)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut opts.spawn_macro, None, "None");
                    for m in macros {
                        ui.selectable_value(&mut opts.spawn_macro, Some(m.id), &m.name);
                    }
                });
        });
        widgets::form_row(ui, "On spawn, run script", |ui| {
            let label = opts.spawn_script.clone().unwrap_or_else(|| "None".into());
            egui::ComboBox::from_id_salt("spawn_script")
                .selected_text(label)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut opts.spawn_script, None, "None");
                    for s in scripts {
                        ui.selectable_value(&mut opts.spawn_script, Some(s.clone()), s);
                    }
                });
        });
    });
}

fn carried_row(ui: &mut Ui, app: &AppCtx, bot: &Arc<Bot>, carried: &ItemView) {
    ui.horizontal(|ui| {
        ui.label(RichText::new("On cursor:").color(theme::text_dim()));
        let r = widgets::item_slot(ui, Some(carried), 34.0, Some(theme::accent()));
        r.on_hover_ui(|ui| widgets::item_tooltip(ui, carried, "Held on the cursor"));
        if ui
            .button(format!("{}  Drop", icons::ARROW_FAT_DOWN))
            .clicked()
            && let Some(c) = bot.client()
            && let Err(e) = actions::drop_cursor(&c)
        {
            app.tasks.err(format!("{e:#}"));
        }
    });
}

fn bot_context_menu(resp: &egui::Response, app: &AppCtx, bot: &Arc<Bot>) {
    resp.context_menu(|ui| {
        if ui
            .button(format!("{}  Reconnect", icons::ARROWS_CLOCKWISE))
            .clicked()
        {
            bot.connect();
            ui.close();
        }
        if ui
            .button(format!("{}  Disconnect", icons::SIGN_OUT))
            .clicked()
        {
            bot.disconnect();
            ui.close();
        }
        if ui.button(format!("{}  Remove", icons::TRASH)).clicked() {
            app.bots.remove(bot.id);
            ui.close();
        }
    });
}

/// The accent "Launch" button; filled when the launch form is showing.
fn launch_button(ui: &mut Ui, label: &str, active: bool, width: Option<f32>) -> egui::Response {
    let button = egui::Button::new(
        RichText::new(format!("{}  {label}", icons::PLUS))
            .strong()
            .color(if active {
                theme::on_accent()
            } else {
                theme::text()
            }),
    )
    .fill(if active {
        theme::accent()
    } else {
        theme::bg3()
    });
    match width {
        Some(w) => ui.add_sized([w, 32.0], button),
        None => ui.add(button.min_size(Vec2::new(0.0, 26.0))),
    }
}

pub fn kind_color(kind: &AccountKind) -> Color32 {
    match kind {
        AccountKind::Microsoft { .. } => theme::info(),
        AccountKind::Session { .. } => theme::purple(),
        AccountKind::Offline => theme::text_dim(),
    }
}

fn tab_button(ui: &mut Ui, text: &str, selected: bool) -> egui::Response {
    let resp = ui.add(
        egui::Button::new(RichText::new(text).color(if selected {
            theme::text()
        } else {
            theme::text_dim()
        }))
        .fill(if selected {
            theme::bg3()
        } else {
            Color32::TRANSPARENT
        })
        .stroke(if selected {
            Stroke::new(1.0, theme::border())
        } else {
            Stroke::NONE
        }),
    );
    if selected {
        let r = resp.rect;
        ui.painter().line_segment(
            [
                r.left_bottom() + Vec2::new(8.0, 1.0),
                r.right_bottom() + Vec2::new(-8.0, 1.0),
            ],
            Stroke::new(2.0, theme::accent()),
        );
    }
    resp
}

/// Single-line text that ends in "…" when it doesn't fit.
fn elided(
    painter: &egui::Painter,
    text: String,
    font: egui::FontId,
    color: Color32,
    width: f32,
) -> Arc<egui::Galley> {
    let mut job = LayoutJob::simple_singleline(text, font, color);
    job.wrap = TextWrapping {
        max_width: width.max(10.0),
        max_rows: 1,
        break_anywhere: true,
        overflow_character: Some('…'),
    };
    painter.layout_job(job)
}

fn bot_card(
    ui: &mut Ui,
    bot: &Arc<Bot>,
    selected: bool,
    data_dir: &std::path::Path,
) -> egui::Response {
    let status = bot.status();
    let color = widgets::status_color(&status);
    let width = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, 52.0), Sense::click());
    let ctx = ui.ctx().clone();
    let painter = ui.painter_at(rect);
    let bg = if selected {
        theme::bg3()
    } else if resp.hovered() {
        theme::bg2()
    } else {
        theme::bg1()
    };
    painter.rect(
        rect,
        theme::r_small(),
        bg,
        Stroke::new(
            1.0,
            if selected {
                theme::accent().gamma_multiply(0.7)
            } else {
                theme::border()
            },
        ),
        egui::StrokeKind::Inside,
    );
    // Player-head avatar on the left, with a small status dot in its corner.
    let avatar = egui::Rect::from_min_size(rect.left_top() + Vec2::new(9.0, 8.0), Vec2::splat(36.0));
    super::heads::paint(&ctx, &painter, data_dir, &bot.username(), avatar);
    let dot = avatar.right_bottom() + Vec2::new(-3.0, -3.0);
    painter.circle_filled(dot, 6.0, theme::bg1());
    painter.circle_filled(dot, 4.5, color);

    let vitals = bot
        .with_view(|v| v.in_world.then_some((v.health, v.food)))
        .filter(|_| status.is_online());
    let mut right_width = 0.0;
    if let Some((health, food)) = vitals {
        let g = painter.layout_no_wrap(
            format!(
                "{} {:.0}  {} {}",
                icons::HEART,
                health,
                icons::FORK_KNIFE,
                food
            ),
            theme::prop(11.0),
            theme::text_dim(),
        );
        right_width = g.size().x + 8.0;
        painter.galley(
            egui::pos2(rect.right() - 10.0 - g.size().x, rect.top() + 10.0),
            g,
            theme::text_dim(),
        );
    }
    let name = elided(
        &painter,
        bot.username(),
        theme::prop(14.0),
        theme::text(),
        rect.width() - 64.0 - right_width,
    );
    painter.galley(rect.left_top() + Vec2::new(54.0, 8.0), name, theme::text());
    let server = bot.settings.read().server.clone();
    let sub = elided(
        &painter,
        format!("{} · {}", status.label(), server),
        theme::prop(11.5),
        theme::text_dim(),
        rect.width() - 64.0,
    );
    painter.galley(
        rect.left_top() + Vec2::new(54.0, 29.0),
        sub,
        theme::text_dim(),
    );
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp
}

fn move_cursor_to_end(ui: &Ui, id: egui::Id, text: &str) {
    if let Some(mut state) = TextEdit::load_state(ui.ctx(), id) {
        let end = CCursor::new(text.chars().count());
        state.cursor.set_char_range(Some(CCursorRange::one(end)));
        state.store(ui.ctx(), id);
    }
}
