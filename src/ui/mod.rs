//! The desktop UI (egui / eframe).

mod accounts;
mod bots;
mod donut_page;
mod editor;
pub mod heads;
pub mod icons;
pub mod item_icons;
mod logs;
mod macros_page;
mod mc_text;
mod proxies;
mod scripts_page;
mod settings;
mod skins;
pub mod theme;
pub mod viewer;
pub mod widgets;

use std::{
    collections::HashSet,
    sync::Arc,
    time::{Duration, Instant},
};

use eframe::egui::{self, Align2, Color32, CornerRadius, Margin, RichText, Stroke, Vec2};
use parking_lot::Mutex;

use crate::{bot::BotManager, config::ConfigStore};

// ---------------------------------------------------------------------------
// Background tasks and notifications
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToastKind {
    Info,
    Success,
    Warning,
    Error,
}

struct Toast {
    kind: ToastKind,
    text: String,
    created: Instant,
}

#[derive(Default)]
struct TasksInner {
    busy: Mutex<HashSet<String>>,
    toasts: Mutex<Vec<Toast>>,
}

/// Runs async work for the UI and reports results as toasts.
#[derive(Clone)]
pub struct Tasks {
    inner: Arc<TasksInner>,
    ctx: egui::Context,
}

impl Tasks {
    fn new(ctx: egui::Context) -> Self {
        Self {
            inner: Arc::default(),
            ctx,
        }
    }

    pub fn is_busy(&self, key: &str) -> bool {
        self.inner.busy.lock().contains(key)
    }

    pub fn any_busy_with_prefix(&self, prefix: &str) -> bool {
        self.inner.busy.lock().iter().any(|k| k.starts_with(prefix))
    }

    pub fn toast(&self, kind: ToastKind, text: impl Into<String>) {
        let mut toasts = self.inner.toasts.lock();
        toasts.push(Toast {
            kind,
            text: text.into(),
            created: Instant::now(),
        });
        // keep the stack short
        let len = toasts.len();
        if len > 6 {
            toasts.drain(0..len - 6);
        }
        drop(toasts);
        self.ctx.request_repaint();
    }

    pub fn ok(&self, text: impl Into<String>) {
        self.toast(ToastKind::Success, text);
    }

    pub fn err(&self, text: impl Into<String>) {
        self.toast(ToastKind::Error, text);
    }

    /// Run a future on the shared runtime. While it runs, `is_busy(key)` is
    /// true. A non-empty `Ok` message is shown as a success toast and errors
    /// as error toasts.
    pub fn spawn<F>(&self, key: impl Into<String>, fut: F)
    where
        F: Future<Output = anyhow::Result<String>> + Send + 'static,
    {
        let key = key.into();
        if !key.is_empty() && !self.inner.busy.lock().insert(key.clone()) {
            return; // already running
        }
        let this = self.clone();
        crate::runtime::spawn(async move {
            let result = fut.await;
            if !key.is_empty() {
                this.inner.busy.lock().remove(&key);
            }
            match result {
                Ok(msg) if !msg.is_empty() => this.ok(msg),
                Ok(_) => this.ctx.request_repaint(),
                Err(e) => this.err(format!("{e:#}")),
            }
        });
    }

    pub fn repaint(&self) {
        self.ctx.request_repaint();
    }
}

/// Everything a page needs to do its work.
pub struct AppCtx<'a> {
    pub store: &'a ConfigStore,
    pub bots: &'a Arc<BotManager>,
    pub tasks: &'a Tasks,
}

// ---------------------------------------------------------------------------
// App
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    Bots,
    Accounts,
    Donut,
    Proxies,
    Macros,
    Scripts,
    Logs,
    Settings,
}

impl Page {
    const ALL: [Page; 8] = [
        Page::Bots,
        Page::Accounts,
        Page::Donut,
        Page::Proxies,
        Page::Macros,
        Page::Scripts,
        Page::Logs,
        Page::Settings,
    ];

    fn icon(self) -> &'static str {
        match self {
            Page::Bots => icons::ROBOT,
            Page::Accounts => icons::USERS,
            Page::Donut => icons::CHART_DONUT,
            Page::Proxies => icons::GLOBE,
            Page::Macros => icons::LIGHTNING,
            Page::Scripts => icons::CODE,
            Page::Logs => icons::LIST_BULLETS,
            Page::Settings => icons::GEAR_SIX,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Page::Bots => "Bots",
            Page::Accounts => "Accounts",
            Page::Donut => "DonutSMP",
            Page::Proxies => "Proxies",
            Page::Macros => "Macros",
            Page::Scripts => "Scripts",
            Page::Logs => "Logs",
            Page::Settings => "Settings",
        }
    }
}

/// Requests a page can make of the app shell.
#[derive(Default)]
pub struct Nav {
    pub goto: Option<Page>,
    /// Pre-select these accounts in the launch form.
    pub launch_accounts: Option<Vec<uuid::Uuid>>,
    /// The page wants the whole window (the enlarged 3D view).
    pub focus: bool,
}

/// Window width below which the side bar shows icons only.
const SIDEBAR_COLLAPSE_WIDTH: f32 = 1000.0;

pub struct BasaltApp {
    store: ConfigStore,
    bots: Arc<BotManager>,
    tasks: Tasks,
    page: Page,
    bots_page: bots::BotsPage,
    accounts_page: accounts::AccountsPage,
    proxies_page: proxies::ProxiesPage,
    macros_page: macros_page::MacrosPage,
    scripts_page: scripts_page::ScriptsPage,
    logs_page: logs::LogsPage,
    donut_page: donut_page::DonutPage,
    settings_page: settings::SettingsPage,
    last_save: Instant,
    applied_scale: f32,
    applied_theme: theme::ThemeSettings,
    /// Last frame a page asked for the whole window.
    focus: bool,
    /// Frames left to try fitting the window to the monitor.
    fit_frames: u32,
}

impl BasaltApp {
    fn new(cc: &eframe::CreationContext<'_>, store: ConfigStore, bots: Arc<BotManager>) -> Self {
        theme::install_fonts(&cc.egui_ctx);
        let (scale, theme_settings) = {
            let s = &store.read().settings;
            (s.ui_scale, s.theme.clone())
        };
        theme::apply(&cc.egui_ctx, &theme_settings, scale);
        let tasks = Tasks::new(cc.egui_ctx.clone());
        let start_page = if store.read().accounts.is_empty() {
            Page::Accounts
        } else {
            Page::Bots
        };
        Self {
            bots_page: bots::BotsPage::new(&store),
            accounts_page: accounts::AccountsPage::default(),
            proxies_page: proxies::ProxiesPage::default(),
            macros_page: macros_page::MacrosPage::default(),
            scripts_page: scripts_page::ScriptsPage::new(&store),
            logs_page: logs::LogsPage::default(),
            donut_page: donut_page::DonutPage::default(),
            settings_page: settings::SettingsPage::default(),
            store,
            bots,
            tasks,
            page: start_page,
            last_save: Instant::now(),
            applied_scale: scale,
            applied_theme: theme_settings,
            focus: false,
            fit_frames: 30,
        }
    }

    /// Make the window fit the monitor it opened on (the default size is
    /// too big for small laptop screens and small on big ones).
    fn fit_window(&mut self, ctx: &egui::Context) {
        if self.fit_frames == 0 {
            return;
        }
        self.fit_frames -= 1;
        let (monitor, inner) = ctx.input(|i| {
            let v = i.viewport();
            (v.monitor_size, v.inner_rect.map(|r| r.size()))
        });
        let (Some(monitor), Some(inner)) = (monitor, inner) else {
            return;
        };
        if monitor.x < 100.0 || monitor.y < 100.0 {
            return;
        }
        self.fit_frames = 0;
        if monitor.x <= 1440.0 || monitor.y <= 860.0 {
            // small screens: use all of it
            ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(true));
            return;
        }
        let want = Vec2::new(
            (monitor.x * 0.8).clamp(1100.0, 1680.0),
            (monitor.y * 0.82).clamp(700.0, 1050.0),
        );
        if (want - inner).length() > 4.0 {
            ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(want));
            // center for the size we're about to have
            let pos = ((monitor - want) / 2.0).max(Vec2::ZERO);
            ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(egui::pos2(
                pos.x, pos.y,
            )));
        }
    }

    fn sidebar(&mut self, ui: &mut egui::Ui, collapsed: bool) {
        ui.add_space(14.0);
        if collapsed {
            ui.vertical_centered(|ui| {
                let (rect, _) = ui.allocate_exact_size(Vec2::splat(28.0), egui::Sense::hover());
                draw_logo(ui.painter(), rect);
            });
        } else {
            ui.horizontal(|ui| {
                ui.add_space(6.0);
                let (rect, _) = ui.allocate_exact_size(Vec2::splat(30.0), egui::Sense::hover());
                draw_logo(ui.painter(), rect);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    ui.label(
                        RichText::new("Basalt")
                            .size(18.0)
                            .strong()
                            .color(theme::text()),
                    );
                    ui.label(
                        RichText::new(format!("Java {}", crate::MC_VERSION))
                            .size(11.0)
                            .color(theme::text_faint()),
                    );
                });
            });
        }
        ui.add_space(18.0);

        let bots = self.bots.bots();
        let online = bots.iter().filter(|b| b.is_online()).count();
        let accounts = self.store.read().accounts.len();
        let proxies = self.store.read().proxies.len();
        let scripts = crate::script::all_running().len();

        for page in Page::ALL {
            let badge = match page {
                Page::Bots if !bots.is_empty() => Some(format!("{online}/{}", bots.len())),
                Page::Accounts if accounts > 0 => Some(accounts.to_string()),
                Page::Proxies if proxies > 0 => Some(proxies.to_string()),
                Page::Scripts if scripts > 0 => Some(format!("{scripts} running")),
                _ => None,
            };
            let resp = nav_item(
                ui,
                page.icon(),
                page.label(),
                badge.as_deref(),
                self.page == page,
                collapsed,
            );
            if resp.clicked() {
                self.page = page;
            }
        }

        ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
            ui.add_space(8.0);
            let (icon, tip) = if collapsed {
                (icons::CARET_DOUBLE_RIGHT, "Show labels")
            } else {
                (icons::CARET_DOUBLE_LEFT, "Icons only")
            };
            let toggle = ui.horizontal(|ui| {
                if !collapsed {
                    ui.add_space(8.0);
                }
                let r = if collapsed {
                    ui.add_sized(
                        [ui.available_width(), 28.0],
                        egui::Button::new(RichText::new(icon).color(theme::text_dim()))
                            .frame(false),
                    )
                } else {
                    ui.add(
                        egui::Button::new(RichText::new(icon).color(theme::text_dim()))
                            .frame(false),
                    )
                };
                if !collapsed {
                    ui.label(
                        RichText::new(format!("v{}", crate::APP_VERSION))
                            .size(11.0)
                            .color(theme::text_faint()),
                    );
                }
                r.on_hover_text(tip)
            });
            if toggle.inner.clicked() {
                self.store
                    .update(|c| c.settings.sidebar_collapsed = Some(!collapsed));
            }
        });
    }

    fn status_bar(&self, ui: &mut egui::Ui) {
        let narrow = ui.available_width() < 720.0;
        ui.horizontal(|ui| {
            let bots = self.bots.bots();
            let online = bots.iter().filter(|b| b.is_online()).count();
            let color = if online > 0 {
                theme::success()
            } else {
                theme::text_faint()
            };
            widgets::dot(ui, color, 4.0);
            ui.label(
                RichText::new(format!("{online} online · {} bots", bots.len()))
                    .size(12.0)
                    .color(theme::text_dim()),
            );
            ui.separator();
            let running_scripts = crate::script::all_running().len();
            ui.label(
                RichText::new(format!("{} {running_scripts} scripts running", icons::CODE))
                    .size(12.0)
                    .color(theme::text_dim()),
            );
            if !narrow {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        RichText::new(format!(
                            "Minecraft Java {} · protocol {}",
                            crate::MC_VERSION,
                            crate::PROTOCOL_VERSION
                        ))
                        .size(12.0)
                        .color(theme::text_faint()),
                    );
                });
            }
        });
    }

    fn toasts(&self, ctx: &egui::Context) {
        let mut toasts = self.tasks.inner.toasts.lock();
        toasts.retain(|t| {
            let life = match t.kind {
                ToastKind::Error => 10.0,
                ToastKind::Warning => 7.0,
                _ => 4.5,
            };
            t.created.elapsed().as_secs_f32() < life
        });
        if toasts.is_empty() {
            return;
        }
        let max_width = (ctx.content_rect().width() - 32.0).clamp(200.0, 420.0);
        let mut dismiss = None;
        egui::Area::new(egui::Id::new("toasts"))
            .anchor(Align2::RIGHT_BOTTOM, Vec2::new(-16.0, -40.0))
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                ui.set_max_width(max_width);
                for (i, t) in toasts.iter().enumerate() {
                    let (icon, color) = match t.kind {
                        ToastKind::Info => (icons::INFO, theme::info()),
                        ToastKind::Success => (icons::CHECK_CIRCLE, theme::success()),
                        ToastKind::Warning => (icons::WARNING, theme::warning()),
                        ToastKind::Error => (icons::WARNING_CIRCLE, theme::error()),
                    };
                    let resp = egui::Frame::new()
                        .fill(theme::bg3())
                        .stroke(Stroke::new(1.0, color.gamma_multiply(0.6)))
                        .corner_radius(theme::r_card())
                        .inner_margin(Margin::symmetric(12, 9))
                        .shadow(egui::epaint::Shadow {
                            offset: [0, 4],
                            blur: 16,
                            spread: 0,
                            color: Color32::from_black_alpha(if theme::is_dark() {
                                120
                            } else {
                                40
                            }),
                        })
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(icon).color(color).size(16.0));
                                ui.add(
                                    egui::Label::new(RichText::new(&t.text).color(theme::text()))
                                        .wrap(),
                                );
                            });
                        })
                        .response
                        .interact(egui::Sense::click());
                    if resp.clicked() {
                        dismiss = Some(i);
                    }
                    ui.add_space(6.0);
                }
            });
        if let Some(i) = dismiss {
            toasts.remove(i);
        }
        ctx.request_repaint_after(Duration::from_millis(250));
    }
}

impl eframe::App for BasaltApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // appearance changes from the settings page
        {
            let settings = &self.store.read().settings;
            if (settings.ui_scale - self.applied_scale).abs() > f32::EPSILON
                || settings.theme != self.applied_theme
            {
                theme::apply(ctx, &settings.theme, settings.ui_scale);
                self.applied_scale = settings.ui_scale;
                self.applied_theme = settings.theme.clone();
            }
        }
        self.fit_window(ctx);

        if self.last_save.elapsed() > Duration::from_secs(1) {
            self.store.save_if_dirty();
            self.last_save = Instant::now();
        }

        let width = ctx.content_rect().width();
        let focus = self.focus && self.page == Page::Bots;
        if !focus {
            let collapsed = self
                .store
                .read()
                .settings
                .sidebar_collapsed
                .unwrap_or(width < SIDEBAR_COLLAPSE_WIDTH);
            egui::SidePanel::left("nav")
                .exact_width(if collapsed { 58.0 } else { 196.0 })
                .resizable(false)
                .frame(
                    egui::Frame::new()
                        .fill(theme::bg1())
                        .stroke(Stroke::new(1.0, theme::border()))
                        .inner_margin(Margin::symmetric(8, 0)),
                )
                .show(ctx, |ui| self.sidebar(ui, collapsed));

            egui::TopBottomPanel::bottom("status")
                .exact_height(28.0)
                .frame(
                    egui::Frame::new()
                        .fill(theme::bg1())
                        .stroke(Stroke::new(1.0, theme::border()))
                        .inner_margin(Margin::symmetric(12, 4)),
                )
                .show(ctx, |ui| self.status_bar(ui));
        }

        let mut nav = Nav::default();
        let margin = if focus {
            Margin::same(6)
        } else if width < 760.0 {
            Margin::same(10)
        } else {
            Margin::same(18)
        };
        let previous_page = self.page;
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(theme::bg0()).inner_margin(margin))
            .show(ctx, |ui| {
                let app = AppCtx {
                    store: &self.store,
                    bots: &self.bots,
                    tasks: &self.tasks,
                };
                match self.page {
                    Page::Bots => self.bots_page.ui(ui, &app, &mut nav),
                    Page::Accounts => self.accounts_page.ui(ui, &app, &mut nav),
                    Page::Donut => self.donut_page.ui(ui, &app),
                    Page::Proxies => self.proxies_page.ui(ui, &app),
                    Page::Macros => self.macros_page.ui(ui, &app),
                    Page::Scripts => self.scripts_page.ui(ui, &app),
                    Page::Logs => self.logs_page.ui(ui, &app),
                    Page::Settings => self.settings_page.ui(ui, &app),
                }
            });
        if nav.focus != self.focus {
            self.focus = nav.focus;
            ctx.request_repaint();
        }
        if let Some(accounts) = nav.launch_accounts.take() {
            self.bots_page.preselect(accounts);
        }
        if let Some(page) = nav.goto {
            self.page = page;
        }
        if previous_page == Page::Bots && self.page != Page::Bots {
            let app = AppCtx {
                store: &self.store,
                bots: &self.bots,
                tasks: &self.tasks,
            };
            self.bots_page.on_hidden(ctx, &app);
        }

        for toast in crate::alerts::drain_toasts() {
            let kind = if toast.bad {
                ToastKind::Warning
            } else {
                ToastKind::Info
            };
            self.tasks.toast(kind, toast.text);
        }

        self.toasts(ctx);

        // keep live data flowing
        let active = self.bots.bots().iter().any(|b| b.status().is_active())
            || self.tasks.any_busy_with_prefix("")
            || self.accounts_page.device_login_active()
            || crate::view::assets().is_busy();
        ctx.request_repaint_after(Duration::from_millis(if active { 120 } else { 600 }));
    }

    fn on_exit(&mut self, gl: Option<&eframe::glow::Context>) {
        if let Some(gl) = gl {
            self.bots_page.viewer.renderer().lock().destroy(gl);
        }
        self.scripts_page.flush(&self.store);
        crate::donut::flush();
        crate::script::stop_all();
        self.bots.remove_all();
        self.store.save_if_dirty();
    }
}

fn nav_item(
    ui: &mut egui::Ui,
    icon: &str,
    label: &str,
    badge: Option<&str>,
    selected: bool,
    collapsed: bool,
) -> egui::Response {
    let desired = Vec2::new(ui.available_width(), if collapsed { 40.0 } else { 36.0 });
    let (rect, resp) = ui.allocate_exact_size(desired, egui::Sense::click());
    let painter = ui.painter();
    if selected {
        painter.rect_filled(rect, theme::r_small(), theme::bg3());
        let bar = egui::Rect::from_min_size(
            rect.left_top() + Vec2::new(0.0, 8.0),
            Vec2::new(3.0, rect.height() - 16.0),
        );
        painter.rect_filled(bar, CornerRadius::same(2), theme::accent());
    } else if resp.hovered() {
        painter.rect_filled(rect, theme::r_small(), theme::bg2());
    }
    let icon_color = if selected {
        theme::accent()
    } else {
        theme::text_dim()
    };
    if collapsed {
        painter.text(
            rect.center(),
            Align2::CENTER_CENTER,
            icon,
            theme::prop(19.0),
            icon_color,
        );
        if badge.is_some() {
            painter.circle_filled(
                rect.right_top() + Vec2::new(-9.0, 9.0),
                3.0,
                theme::accent(),
            );
        }
    } else {
        let fg = if selected {
            theme::text()
        } else {
            theme::text_dim()
        };
        painter.text(
            rect.left_center() + Vec2::new(16.0, 0.0),
            Align2::LEFT_CENTER,
            icon,
            theme::prop(17.0),
            icon_color,
        );
        painter.text(
            rect.left_center() + Vec2::new(44.0, 0.0),
            Align2::LEFT_CENTER,
            label,
            theme::prop(14.0),
            fg,
        );
        if let Some(badge) = badge {
            painter.text(
                rect.right_center() - Vec2::new(10.0, 0.0),
                Align2::RIGHT_CENTER,
                badge,
                theme::prop(11.0),
                theme::text_faint(),
            );
        }
    }
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    ui.add_space(2.0);
    if collapsed {
        let tip = match badge {
            Some(b) => format!("{label} ({b})"),
            None => label.to_owned(),
        };
        resp.on_hover_text(tip)
    } else {
        resp
    }
}

/// Basalt's logo: a hexagonal basalt column with a lava crack.
fn draw_logo(painter: &egui::Painter, rect: egui::Rect) {
    let c = rect.center();
    let r = rect.width() * 0.48;
    let pts: Vec<egui::Pos2> = (0..6)
        .map(|i| {
            let a = std::f32::consts::FRAC_PI_3 * i as f32 - std::f32::consts::FRAC_PI_2;
            c + Vec2::new(a.cos(), a.sin()) * r
        })
        .collect();
    painter.add(egui::Shape::convex_polygon(
        pts.clone(),
        Color32::from_rgb(0x2A, 0x2E, 0x36),
        Stroke::new(1.5, Color32::from_rgb(0x4A, 0x50, 0x5C)),
    ));
    let crack = vec![
        c + Vec2::new(-r * 0.15, -r * 0.75),
        c + Vec2::new(r * 0.12, -r * 0.2),
        c + Vec2::new(-r * 0.1, r * 0.1),
        c + Vec2::new(r * 0.18, r * 0.75),
    ];
    painter.add(egui::Shape::line(crack, Stroke::new(2.4, theme::accent())));
}

fn load_icon() -> Option<egui::IconData> {
    let bytes = include_bytes!("../../assets/basalt.png");
    let img = image::load_from_memory(bytes).ok()?.into_rgba8();
    let (width, height) = img.dimensions();
    Some(egui::IconData {
        rgba: img.into_raw(),
        width,
        height,
    })
}

/// Open the main window. Blocks until it's closed.
pub fn run(store: ConfigStore, bots: Arc<BotManager>) -> Result<(), String> {
    let mut viewport = egui::ViewportBuilder::default()
        .with_title(format!("Basalt — Minecraft {}", crate::MC_VERSION))
        .with_inner_size([1280.0, 760.0])
        .with_min_inner_size([560.0, 400.0]);
    if let Some(icon) = load_icon() {
        viewport = viewport.with_icon(Arc::new(icon));
    }
    let options = eframe::NativeOptions {
        viewport,
        renderer: eframe::Renderer::Glow,
        // the 3D view needs a depth buffer
        depth_buffer: 24,
        persist_window: false,
        ..Default::default()
    };
    eframe::run_native(
        "Basalt",
        options,
        Box::new(move |cc| Ok(Box::new(BasaltApp::new(cc, store, bots)))),
    )
    .map_err(|e| e.to_string())
}

/// Show an error when the app can't start at all.
pub fn fatal_error(msg: &str) {
    tracing::error!("{msg}");
    eprintln!("{msg}");
    #[cfg(windows)]
    {
        use std::{ffi::OsStr, os::windows::ffi::OsStrExt};
        use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};
        let wide = |s: &str| {
            OsStr::new(s)
                .encode_wide()
                .chain(std::iter::once(0))
                .collect::<Vec<u16>>()
        };
        let text = wide(msg);
        let title = wide("Basalt");
        unsafe {
            MessageBoxW(
                std::ptr::null_mut(),
                text.as_ptr(),
                title.as_ptr(),
                MB_OK | MB_ICONERROR,
            );
        }
    }
}
