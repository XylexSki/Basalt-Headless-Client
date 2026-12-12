//! The Settings page.

use eframe::egui::{self, Align, Color32, Layout, RichText, ScrollArea, Sense, Stroke, Ui, Vec2};

use super::{AppCtx, icons, theme, widgets};
use crate::{
    config::{
        MS_CLIENT_PRESETS, MsClient, MsFlavor, ResourcePackPolicy, StealthSettings, TextureSource,
    },
    view::{self, AssetState},
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    General,
    Appearance,
    View,
    Behavior,
    Detection,
    Donut,
    Alerts,
    Maintenance,
}

impl Section {
    const ALL: [Section; 8] = [
        Section::General,
        Section::Appearance,
        Section::View,
        Section::Behavior,
        Section::Detection,
        Section::Donut,
        Section::Alerts,
        Section::Maintenance,
    ];

    fn icon(self) -> &'static str {
        match self {
            Section::General => icons::GEAR_SIX,
            Section::Appearance => icons::PALETTE,
            Section::View => icons::CUBE_FOCUS,
            Section::Behavior => icons::FINGERPRINT,
            Section::Detection => icons::DETECTIVE,
            Section::Donut => icons::CHART_DONUT,
            Section::Alerts => icons::PAPER_PLANE_RIGHT,
            Section::Maintenance => icons::WRENCH,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Section::General => "General",
            Section::Appearance => "Appearance",
            Section::View => "3D view",
            Section::Behavior => "Behavior",
            Section::Detection => "What servers see",
            Section::Donut => "DonutSMP",
            Section::Alerts => "Alerts",
            Section::Maintenance => "Maintenance",
        }
    }
}

pub struct SettingsPage {
    section: Section,
    custom_client: Option<(String, bool)>,
    scale_edit: Option<f32>,
    jar_edit: Option<String>,
    donut_made_edit: Option<String>,
    donut_spent_edit: Option<String>,
    show_webhook: bool,
}

impl Default for SettingsPage {
    fn default() -> Self {
        Self {
            section: Section::General,
            custom_client: None,
            scale_edit: None,
            jar_edit: None,
            donut_made_edit: None,
            donut_spent_edit: None,
            show_webhook: false,
        }
    }
}

impl SettingsPage {
    pub fn ui(&mut self, ui: &mut Ui, app: &AppCtx) {
        widgets::page_header(ui, icons::GEAR_SIX, "Settings", "Saved automatically.");
        let original = app.store.read().settings.clone();
        let mut s = original.clone();

        let wide = ui.available_width() >= 820.0;
        if wide {
            egui::SidePanel::left("settings_nav")
                .resizable(false)
                .exact_width(190.0)
                .frame(egui::Frame::new().inner_margin(egui::Margin {
                    left: 0,
                    right: 14,
                    top: 0,
                    bottom: 0,
                }))
                .show_inside(ui, |ui| {
                    for section in Section::ALL {
                        if section_item(ui, section, self.section == section).clicked() {
                            self.section = section;
                        }
                    }
                });
        } else {
            ui.horizontal_wrapped(|ui| {
                for section in Section::ALL {
                    let selected = self.section == section;
                    let text = RichText::new(format!("{}  {}", section.icon(), section.label()))
                        .color(if selected {
                            theme::text()
                        } else {
                            theme::text_dim()
                        });
                    if ui.selectable_label(selected, text).clicked() {
                        self.section = section;
                    }
                }
            });
            ui.add_space(8.0);
        }

        let gap = if wide { widgets::PANEL_GAP } else { 0.0 };
        widgets::beside_panels(ui, gap, 0.0, |ui| {
            ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    // never wider than the window (set_max_width can only grow)
                    ui.set_max_width(ui.available_width().min(900.0));
                    match self.section {
                        Section::General => self.general(ui, app, &mut s),
                        Section::Appearance => self.appearance(ui, &mut s),
                        Section::View => self.view_settings(ui, app, &mut s),
                        Section::Behavior => behavior(ui, &mut s.stealth, &mut s.view_distance),
                        Section::Detection => detection(ui, &s.stealth),
                        Section::Donut => self.donut_settings(ui, &mut s),
                        Section::Alerts => self.alert_settings(ui, app, &mut s),
                        Section::Maintenance => maintenance_settings(ui, &mut s.maintenance),
                    }
                    ui.add_space(12.0);
                });
        });

        if s != original {
            app.store.update(|c| c.settings = s);
        }
    }

    // -----------------------------------------------------------------------

    fn general(&mut self, ui: &mut Ui, app: &AppCtx, s: &mut crate::config::Settings) {
        widgets::two_panes_indexed(ui, 340.0, |ui, pane| {
            if pane == 0 {
                widgets::card(ui, |ui| {
                    widgets::section_title(ui, "Console");
                    widgets::form_row(ui, "Command prefix", |ui| {
                        let r = ui.add(
                            egui::TextEdit::singleline(&mut s.command_prefix)
                                .desired_width(50.0)
                                .char_limit(3),
                        );
                        if r.lost_focus() && s.command_prefix.trim().is_empty() {
                            s.command_prefix = ".".into();
                        }
                        ui.label(
                            RichText::new("as in .goto")
                                .size(12.0)
                                .color(theme::text_dim()),
                        );
                    });
                    widgets::form_row(ui, "Lines kept per bot", |ui| {
                        ui.add(
                            egui::DragValue::new(&mut s.console_limit)
                                .range(100..=20_000)
                                .speed(10),
                        );
                    });
                    widgets::form_row(ui, "Timestamps", |ui| {
                        widgets::toggle(ui, &mut s.show_timestamps, "");
                    });
                });
                ui.add_space(10.0);
                widgets::card(ui, |ui| {
                    widgets::section_title(ui, "Proxies");
                    widgets::setting_toggle(
                        ui,
                        &mut s.session_through_proxy,
                        "Mojang's join check through the bot's proxy",
                        "Needed for servers with prevent-proxy-connections, which compare the IP that joined with Mojang to the IP that connected.",
                    );
                    widgets::setting_toggle(
                        ui,
                        &mut s.auth_through_proxy,
                        "Microsoft / Xbox logins through the bot's proxy",
                        "Off by default: logging in from many different IPs can trigger Microsoft security checks.",
                    );
                });
            } else {
                widgets::card(ui, |ui| {
                    widgets::section_title(ui, "Microsoft login");
                    widgets::hint(
                        ui,
                        "The app registration used by \"Sign in with Microsoft\". The default works for all accounts, including under-18 accounts.",
                    );
                    let current = s.device_code_client.clone();
                    egui::ComboBox::from_id_salt("device_client")
                        .selected_text(current.label())
                        .width(ui.available_width().min(300.0))
                        .show_ui(ui, |ui| {
                            for (name, id) in MS_CLIENT_PRESETS {
                                if ui
                                    .selectable_label(
                                        current.client_id.eq_ignore_ascii_case(id),
                                        *name,
                                    )
                                    .clicked()
                                {
                                    s.device_code_client = MsClient::live(id);
                                    self.custom_client = None;
                                }
                            }
                            if ui
                                .selectable_label(
                                    self.custom_client.is_some(),
                                    "Custom (Azure app or other)…",
                                )
                                .clicked()
                            {
                                self.custom_client = Some((String::new(), true));
                            }
                        });
                    if let Some((id, azure)) = &mut self.custom_client {
                        ui.horizontal_wrapped(|ui| {
                            widgets::text_field(ui, id, "client ID", 240.0);
                            ui.checkbox(azure, "Azure");
                            if ui.button("Use").clicked() && !id.trim().is_empty() {
                                s.device_code_client = if *azure {
                                    MsClient::azure(id.trim())
                                } else {
                                    MsClient::live(id.trim())
                                };
                            }
                        });
                    }
                    if s.device_code_client.flavor == MsFlavor::Azure {
                        widgets::hint(
                            ui,
                            "Azure apps must be allowed to use Minecraft services by Mojang, or logins fail at the last step.",
                        );
                    }
                });
                ui.add_space(10.0);
                widgets::card(ui, |ui| {
                    widgets::section_title(ui, "Data");
                    ui.add(
                        egui::Label::new(
                            RichText::new(app.store.paths.data_dir.display().to_string())
                                .font(theme::mono(12.0))
                                .color(theme::text_dim()),
                        )
                        .wrap(),
                    );
                    ui.horizontal_wrapped(|ui| {
                        if ui
                            .button(format!("{}  Open data folder", icons::FOLDER_OPEN))
                            .clicked()
                        {
                            let _ = open::that(&app.store.paths.data_dir);
                        }
                        if ui
                            .button(format!("{}  Open scripts folder", icons::FILE_CODE))
                            .clicked()
                        {
                            let _ = open::that(&app.store.paths.scripts_dir);
                        }
                    });
                    widgets::hint(
                        ui,
                        "Portable mode: create a folder named basalt-data next to Basalt.exe and everything is stored there instead.",
                    );
                });
                ui.add_space(10.0);
                widgets::card(ui, |ui| {
                    widgets::section_title(ui, "About");
                    ui.label(RichText::new(format!("Basalt {}", crate::APP_VERSION)).strong());
                    ui.label(
                        RichText::new(format!(
                            "Minecraft Java Edition {} (protocol {})",
                            crate::MC_VERSION,
                            crate::PROTOCOL_VERSION
                        ))
                        .color(theme::text_dim()),
                    );
                    widgets::hint(
                        ui,
                        "Protocol, physics and pathfinding by the Azalea project (MIT). Icons: Phosphor (MIT). Textures in the 3D view come from your own Minecraft installation or Mojang's official download.",
                    );
                    widgets::hint(
                        ui,
                        "Not affiliated with Mojang or Microsoft. Follow each server's rules about bots.",
                    );
                });
            }
        });
    }

    // -----------------------------------------------------------------------

    fn appearance(&mut self, ui: &mut Ui, s: &mut crate::config::Settings) {
        widgets::card(ui, |ui| {
            widgets::section_title(ui, "Theme");
            let columns = widgets::fit_columns(ui, 150.0, 5);
            let gap = ui.spacing().item_spacing.x;
            let width = (ui.available_width() - gap * (columns as f32 - 1.0)) / columns as f32;
            for row in theme::PRESETS.chunks(columns) {
                ui.horizontal(|ui| {
                    for (id, name, palette) in row {
                        let selected = s.theme.preset == *id;
                        if preset_card(ui, name, palette, selected, s.theme.custom.is_some(), width)
                            .clicked()
                        {
                            s.theme.preset = (*id).to_owned();
                            s.theme.custom = None;
                        }
                    }
                });
                ui.add_space(gap);
            }
        });
        ui.add_space(10.0);
        widgets::two_panes_indexed(ui, 330.0, |ui, pane| {
            if pane == 0 {
                widgets::card(ui, |ui| {
                    widgets::section_title(ui, "Layout");
                    widgets::form_row(ui, "UI scale", |ui| {
                        // apply when the slider is released, so the layout
                        // doesn't jump around under the mouse while dragging
                        let mut scale = self.scale_edit.unwrap_or(s.ui_scale);
                        let r = ui.add(
                            egui::Slider::new(&mut scale, 0.7..=2.0)
                                .step_by(0.05)
                                .suffix("×"),
                        );
                        if r.dragged() {
                            self.scale_edit = Some(scale);
                        } else {
                            if r.changed() || r.drag_stopped() {
                                s.ui_scale = scale;
                            }
                            self.scale_edit = None;
                        }
                    });
                    widgets::form_row(ui, "Density", |ui| {
                        widgets::segmented(
                            ui,
                            &mut s.theme.density,
                            &[
                                (theme::Density::Comfortable, "Comfortable"),
                                (theme::Density::Compact, "Compact"),
                            ],
                        );
                    });
                    widgets::form_row(ui, "Corner radius", |ui| {
                        ui.add(egui::Slider::new(&mut s.theme.corner_radius, 0..=14).suffix(" px"));
                    });
                    widgets::form_row(ui, "Side bar", |ui| {
                        let mut mode = match s.sidebar_collapsed {
                            None => 0,
                            Some(false) => 1,
                            Some(true) => 2,
                        };
                        if widgets::segmented(
                            ui,
                            &mut mode,
                            &[(0, "Auto"), (1, "Labels"), (2, "Icons")],
                        ) {
                            s.sidebar_collapsed = match mode {
                                0 => None,
                                1 => Some(false),
                                _ => Some(true),
                            };
                        }
                    });
                    widgets::hint(
                        ui,
                        "Auto shows icons only when the window is narrower than 1000 points.",
                    );
                    ui.add_space(4.0);
                    if ui
                        .button(format!(
                            "{}  Reset appearance",
                            icons::ARROW_COUNTER_CLOCKWISE
                        ))
                        .clicked()
                    {
                        s.theme = Default::default();
                        s.ui_scale = 1.0;
                        s.sidebar_collapsed = None;
                        self.scale_edit = None;
                    }
                });
            } else {
                widgets::card(ui, |ui| {
                    ui.horizontal(|ui| {
                        widgets::section_title(ui, "Colors");
                        if s.theme.custom.is_some() {
                            widgets::pill(ui, "customized", theme::accent());
                        }
                    });
                    widgets::hint(
                        ui,
                        "Start from a theme above, then change any color. Click a swatch to pick.",
                    );
                    ui.add_space(4.0);
                    let mut palette = s.theme.palette();
                    let before = palette;
                    let columns = widgets::fit_columns(ui, 150.0, 2);
                    egui::Grid::new("palette_grid")
                        .num_columns(columns * 2)
                        .spacing([10.0, 6.0])
                        .show(ui, |ui| {
                            for (i, (label, rgb)) in palette.fields_mut().into_iter().enumerate() {
                                widgets::color_edit(ui, rgb);
                                ui.label(RichText::new(label).size(12.5).color(theme::text_dim()));
                                if (i + 1) % columns == 0 {
                                    ui.end_row();
                                }
                            }
                        });
                    ui.add_space(4.0);
                    ui.horizontal_wrapped(|ui| {
                        let mut dark = palette.dark;
                        if widgets::toggle(ui, &mut dark, "Dark theme").changed() {
                            palette.dark = dark;
                        }
                        if s.theme.custom.is_some()
                            && ui
                                .button(format!("{}  Reset colors", icons::ARROW_COUNTER_CLOCKWISE))
                                .clicked()
                        {
                            s.theme.custom = None;
                            palette = s.theme.palette();
                        }
                    });
                    if palette != before {
                        s.theme.custom = Some(palette);
                    }
                    let contrast = contrast_ratio(palette.text, palette.bg2);
                    if contrast < 4.5 {
                        ui.add_space(4.0);
                        widgets::notice(
                            ui,
                            theme::warning(),
                            icons::WARNING,
                            &format!(
                                "Text on cards is hard to read (contrast {contrast:.1}:1, aim for 4.5:1 or more)."
                            ),
                        );
                    }
                });
            }
        });
    }

    // -----------------------------------------------------------------------

    fn view_settings(&mut self, ui: &mut Ui, app: &AppCtx, s: &mut crate::config::Settings) {
        let v = &mut s.viewer;
        widgets::two_panes_indexed(ui, 340.0, |ui, pane| {
            if pane == 0 {
                widgets::card(ui, |ui| {
                    widgets::section_title(ui, "Textures");
                    let before = (v.textures, v.jar_path.clone());
                    widgets::segmented(
                        ui,
                        &mut v.textures,
                        &[
                            (TextureSource::Minecraft, "Minecraft textures"),
                            (TextureSource::Colors, "Plain colors"),
                        ],
                    );
                    ui.add_space(4.0);
                    if v.textures == TextureSource::Minecraft {
                        widgets::hint(
                            ui,
                            "Read from the Minecraft client on this computer (launcher, Prism, MultiMC, Modrinth or CurseForge), or downloaded once from Mojang. Basalt doesn't ship Mojang's files.",
                        );
                        ui.add_space(4.0);
                        asset_status(ui);
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new("Client .jar (optional)")
                                .size(12.5)
                                .color(theme::text_dim()),
                        );
                        let edit = self.jar_edit.get_or_insert_with(|| v.jar_path.clone());
                        ui.horizontal(|ui| {
                            let r = ui.add(
                                egui::TextEdit::singleline(edit)
                                    .hint_text("found automatically")
                                    .desired_width((ui.available_width() - 70.0).max(120.0)),
                            );
                            if (r.lost_focus() || ui.button("Use").clicked()) && *edit != v.jar_path
                            {
                                v.jar_path = edit.trim().to_owned();
                            }
                        });
                        ui.horizontal_wrapped(|ui| {
                            let busy = view::assets().is_busy();
                            if ui
                                .add_enabled(!busy, egui::Button::new(format!("{}  Download from Mojang", icons::DOWNLOAD_SIMPLE)))
                                .on_hover_text("The official 1.21.11 client jar (about 31 MB) from Mojang's servers, saved in the data folder")
                                .clicked()
                            {
                                view::assets().download(app.store.paths.data_dir.clone());
                            }
                            if ui
                                .add_enabled(!busy, egui::Button::new(format!("{}  Reload", icons::ARROWS_CLOCKWISE)))
                                .clicked()
                            {
                                view::assets().reset();
                                view::assets().start(&v.jar_path, &app.store.paths.data_dir);
                            }
                        });
                    }
                    if (v.textures, v.jar_path.clone()) != before {
                        self.jar_edit = None;
                        if v.textures == TextureSource::Minecraft {
                            view::assets().reset();
                        }
                    }
                });
                ui.add_space(10.0);
                widgets::card(ui, |ui| {
                    widgets::section_title(ui, "Picture");
                    widgets::form_row(ui, "Render distance", |ui| {
                        ui.add(egui::Slider::new(&mut v.render_distance, 2..=16).suffix(" chunks"));
                    });
                    widgets::form_row(ui, "Field of view", |ui| {
                        ui.add(
                            egui::Slider::new(&mut v.fov, 30.0..=110.0)
                                .step_by(1.0)
                                .suffix("°"),
                        );
                    });
                    widgets::form_row(ui, "FPS limit", |ui| {
                        ui.add(egui::Slider::new(&mut v.fps_limit, 10..=240));
                    });
                    widgets::setting_toggle(
                        ui,
                        &mut v.lighting,
                        "Lighting",
                        "Darker caves and nights, from the server's light data.",
                    );
                    widgets::setting_toggle(
                        ui,
                        &mut v.fullbright,
                        "Fullbright",
                        "See everything fully lit, even in caves and at night. Only this view changes; servers can't tell.",
                    );
                    widgets::setting_toggle(
                        ui,
                        &mut v.smooth_lighting,
                        "Smooth lighting",
                        "Soft shadows in corners (ambient occlusion).",
                    );
                    widgets::setting_toggle(
                        ui,
                        &mut v.clouds,
                        "Clouds",
                        "Drifting clouds, as in the game.",
                    );
                    widgets::setting_toggle(
                        ui,
                        &mut v.show_entities,
                        "Show entities",
                        "Players, mobs and items.",
                    );
                    widgets::setting_toggle(ui, &mut v.show_name_tags, "Name tags", "");
                    widgets::setting_toggle(
                        ui,
                        &mut v.keep_light_cache,
                        "Keep lighting cache for all bots",
                        "Uses more memory, but a bot's 3D view lights up instantly the first time you open it. Off saves memory with many bots: the cache is built only while a view is open.",
                    );
                });
            } else {
                widgets::card(ui, |ui| {
                    widgets::section_title(ui, "Controls");
                    widgets::form_row(ui, "GUI scale", |ui| {
                        let mut auto = v.gui_scale <= 0.0;
                        let mut scale = if auto { 2.0 } else { v.gui_scale };
                        if ui.checkbox(&mut auto, "Auto").changed() {
                            v.gui_scale = if auto { 0.0 } else { scale };
                        }
                        if !auto
                            && ui
                                .add(egui::Slider::new(&mut scale, 1.0..=4.0).step_by(1.0))
                                .changed()
                        {
                            v.gui_scale = scale;
                        }
                    });
                    widgets::form_row(ui, "Mouse speed", |ui| {
                        ui.add(egui::Slider::new(&mut v.mouse_speed, 1..=4).suffix("×"));
                    });
                    widgets::hint(
                        ui,
                        "Whole steps only: every turn stays a multiple of a real mouse's smallest movement.",
                    );
                    widgets::setting_toggle(ui, &mut v.invert_mouse, "Invert mouse", "");
                });
                ui.add_space(10.0);
                widgets::card(ui, |ui| {
                    widgets::section_title(ui, "Keys in the 3D view");
                    let keys = [
                        ("Click", "take control (Esc gives it back)"),
                        ("W A S D", "walk · Space jump · Shift sneak · Ctrl sprint"),
                        (
                            "Mouse",
                            "look · left click attack/mine · right click use/place",
                        ),
                        ("1-9 · wheel", "hotbar"),
                        ("E", "inventory · T or Enter chat · / command"),
                        ("Q", "drop (Ctrl+Q stack) · F swap hands"),
                        (
                            "Tab",
                            "player list · F3 debug · F5 camera · F11 bigger view",
                        ),
                    ];
                    egui::Grid::new("keys")
                        .num_columns(2)
                        .spacing([12.0, 4.0])
                        .show(ui, |ui| {
                            for (k, what) in keys {
                                ui.label(
                                    RichText::new(k)
                                        .font(theme::mono(12.5))
                                        .color(theme::accent()),
                                );
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(what).size(12.5).color(theme::text_dim()),
                                    )
                                    .wrap(),
                                );
                                ui.end_row();
                            }
                        });
                });
            }
        });
    }

    fn donut_settings(&mut self, ui: &mut Ui, s: &mut crate::config::Settings) {
        let d = &mut s.donut;
        widgets::card(ui, |ui| {
            widgets::section_title(ui, "Tracking");
            widgets::setting_toggle(
                ui,
                &mut d.only_matching_server,
                "Only track DonutSMP",
                "Count the sidebar only for bots whose server address matches below. Off counts \
                 every server's sidebar into the totals.",
            );
            widgets::form_row(ui, "Server contains", |ui| {
                ui.add_enabled(
                    d.only_matching_server,
                    egui::TextEdit::singleline(&mut d.server_match)
                        .hint_text("donutsmp")
                        .desired_width(200.0),
                );
            });
        });

        widgets::card(ui, |ui| {
            widgets::section_title(ui, "History");
            widgets::form_row(ui, "Sample every", |ui| {
                ui.add(egui::DragValue::new(&mut d.history_sample_secs).range(0..=3600).suffix(" s"));
                ui.label(RichText::new("(0 = off)").color(theme::text_faint()));
            });
            widgets::form_row(ui, "Keep history for", |ui| {
                ui.add(egui::DragValue::new(&mut d.history_hours).range(1..=720).suffix(" h"));
            });
        });

        widgets::card(ui, |ui| {
            widgets::section_title(ui, "Extra trade phrases");
            widgets::hint(
                ui,
                "If the server rewords its sale/purchase messages, add the phrases here (one per \
                 line, case-insensitive) so trades keep being counted. The DonutSMP page shows an \
                 \"Unexplained Δ\" count when balance changes aren't matched by any phrase.",
            );
            ui.add_space(4.0);
            ui.label(RichText::new("Money in").size(12.0).color(theme::text_dim()));
            let made = self
                .donut_made_edit
                .get_or_insert_with(|| d.extra_made_phrases.join("\n"));
            if ui
                .add(
                    egui::TextEdit::multiline(made)
                        .desired_rows(2)
                        .desired_width(f32::INFINITY)
                        .hint_text("deposited into your account"),
                )
                .changed()
            {
                d.extra_made_phrases = made
                    .lines()
                    .map(|l| l.trim().to_owned())
                    .filter(|l| !l.is_empty())
                    .collect();
            }
            ui.add_space(4.0);
            ui.label(RichText::new("Money out").size(12.0).color(theme::text_dim()));
            let spent = self
                .donut_spent_edit
                .get_or_insert_with(|| d.extra_spent_phrases.join("\n"));
            if ui
                .add(
                    egui::TextEdit::multiline(spent)
                        .desired_rows(2)
                        .desired_width(f32::INFINITY)
                        .hint_text("withdrawn from your account"),
                )
                .changed()
            {
                d.extra_spent_phrases = spent
                    .lines()
                    .map(|l| l.trim().to_owned())
                    .filter(|l| !l.is_empty())
                    .collect();
            }
        });

        widgets::card(ui, |ui| {
            widgets::section_title(ui, "Idle alert");
            widgets::form_row(ui, "Warn after", |ui| {
                ui.add(
                    egui::DragValue::new(&mut d.idle_alert_minutes)
                        .range(0..=1440)
                        .suffix(" min"),
                );
                ui.label(RichText::new("(0 = off)").color(theme::text_faint()));
            });
            widgets::hint(
                ui,
                "Alert when a tracked bot earns nothing for this long. Sent through the \
                 Alerts settings (toasts and the Discord webhook).",
            );
        });
    }

    fn alert_settings(&mut self, ui: &mut Ui, app: &AppCtx, s: &mut crate::config::Settings) {
        let a = &mut s.alerts;
        widgets::card(ui, |ui| {
            widgets::section_title(ui, "Discord webhook");
            widgets::hint(
                ui,
                "Alerts are posted to a Discord channel through a webhook. In Discord: Server \
                 Settings → Integrations → Webhooks → New Webhook → Copy Webhook URL. The URL is \
                 a secret (anyone with it can post to the channel) and is stored encrypted, like \
                 account tokens.",
            );
            ui.add_space(4.0);
            widgets::form_row(ui, "Webhook URL", |ui| {
                ui.checkbox(&mut self.show_webhook, "Show");
                ui.add(
                    egui::TextEdit::singleline(&mut a.webhook_url)
                        .hint_text("https://discord.com/api/webhooks/…")
                        .password(!self.show_webhook)
                        .desired_width(f32::INFINITY),
                );
            });
            match crate::alerts::webhook_endpoint(&a.webhook_url) {
                Ok(_) => {}
                Err(crate::alerts::SendError::NotConfigured) => {
                    widgets::hint(ui, "No webhook set: alerts only show as toasts in the app.");
                }
                Err(e) => {
                    ui.colored_label(theme::error(), format!("⚠ {e}"));
                }
            }
            widgets::setting_toggle(
                ui,
                &mut a.toasts,
                "Also show in the app",
                "Pop up a toast in Basalt for each alert, as well as sending it.",
            );
            let busy = app.tasks.is_busy("alert_test");
            ui.horizontal(|ui| {
                let can = crate::alerts::webhook_endpoint(&a.webhook_url).is_ok();
                if widgets::primary_button_enabled(ui, can && !busy, "Send a test alert").clicked() {
                    // persist first, so the test uses what's on screen
                    app.store.update(|c| c.settings.alerts = a.clone());
                    let store = app.store.clone();
                    app.tasks.spawn("alert_test", async move {
                        crate::alerts::send_test(&store).await?;
                        Ok("Test alert sent to Discord".to_owned())
                    });
                }
                if busy {
                    widgets::spinner_label(ui, "Sending…");
                }
            });
            let status = crate::alerts::status();
            if let Some(err) = &status.last_error {
                ui.colored_label(theme::error(), format!("Last send failed: {err}"));
            } else if let Some(ok) = &status.last_ok {
                ui.label(RichText::new(format!("Last sent {ok}")).color(theme::text_faint()));
            }
        });

        widgets::card(ui, |ui| {
            widgets::section_title(ui, "Ping a Discord user");
            widgets::form_row(ui, "User ID", |ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut a.mention_user_id)
                        .hint_text("e.g. 80351110224678912")
                        .desired_width(220.0),
                );
            });
            match crate::alerts::mention_id(&a.mention_user_id) {
                _ if a.mention_user_id.trim().is_empty() => {
                    widgets::hint(ui, "Leave empty for no ping. Only this user is ever pinged.");
                }
                Some(_) => {
                    widgets::hint(
                        ui,
                        "Only this user is ever pinged — a kick reason or death message can't \
                         ping anyone else. In Discord: User Settings → Advanced → Developer Mode, \
                         then right-click the user → Copy User ID.",
                    );
                }
                None => {
                    ui.colored_label(theme::error(), "⚠ That isn't a Discord user ID (17–19 digits).");
                }
            }
        });

        widgets::card(ui, |ui| {
            widgets::section_title(ui, "When to alert");
            let row = |ui: &mut Ui, on: &mut bool, ping: &mut bool, label: &str, desc: &str| {
                widgets::setting_toggle(ui, on, label, desc);
                ui.add_enabled_ui(*on, |ui| {
                    ui.horizontal(|ui| {
                        ui.add_space(12.0);
                        ui.checkbox(ping, "ping");
                    });
                });
            };
            row(ui, &mut a.on_disconnect, &mut a.ping_on_disconnect, "Disconnected", "The connection was lost or couldn't be made.");
            row(ui, &mut a.on_kick, &mut a.ping_on_kick, "Kicked", "The server closed the connection with a reason.");
            row(ui, &mut a.on_death, &mut a.ping_on_death, "Died", "The bot died in game.");
            row(ui, &mut a.on_maintenance, &mut a.ping_on_maintenance, "Server maintenance", "The server went into (or out of) maintenance.");
            ui.add_space(6.0);
            widgets::form_row(ui, "Don't repeat within", |ui| {
                let mut mins = a.repeat_after_secs / 60;
                if ui
                    .add(egui::DragValue::new(&mut mins).range(0..=1440).suffix(" min"))
                    .changed()
                {
                    a.repeat_after_secs = mins * 60;
                }
            });
            widgets::hint(
                ui,
                "The same alert for the same account isn't repeated within this time. One lost \
                 connection is one alert however many times it retries.",
            );
        });

        self.alert_style(ui, &mut a.style);
    }

    fn alert_style(&mut self, ui: &mut Ui, style: &mut crate::config::AlertStyle) {
        widgets::card(ui, |ui| {
            widgets::section_title(ui, "Message style");
            widgets::hint(
                ui,
                "Customise how the Discord message looks. Text fields are templates: {event}, \
                 {account}, {server}, {detail}, {count} and {time} are filled in. Empty fields \
                 are left out.",
            );
            ui.add_space(4.0);
            widgets::setting_toggle(
                ui,
                &mut style.embed,
                "Rich embed",
                "Send a coloured embed (off: a plain text message).",
            );
            let text = |ui: &mut Ui, label: &str, value: &mut String, hint: &str| {
                widgets::form_row(ui, label, |ui| {
                    ui.add(
                        egui::TextEdit::singleline(value)
                            .hint_text(hint)
                            .desired_width(f32::INFINITY),
                    );
                });
            };
            text(ui, "Webhook name", &mut style.username, "Basalt (blank: as set in Discord)");
            text(ui, "Avatar URL", &mut style.avatar_url, "https://… image");
            text(ui, "Message", &mut style.message, "text above the embed, after the ping");
            ui.add_enabled_ui(style.embed, |ui| {
                text(ui, "Header", &mut style.header, "{event}");
                text(ui, "Header icon", &mut style.header_icon_url, "https://… image");
                text(ui, "Title", &mut style.title, "{event}");
                text(ui, "Description", &mut style.description, "{account}\\n{detail}");
                text(ui, "Footer", &mut style.footer, "{server}");
                text(ui, "Footer icon", &mut style.footer_icon_url, "https://… image");
                text(ui, "Image", &mut style.image_url, "https://… large image");
                text(ui, "Thumbnail", &mut style.thumbnail_url, "https://… ({uuid} = player)");
                widgets::form_row(ui, "Color", |ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut style.color)
                            .hint_text("#RRGGBB (blank: by alert type)")
                            .desired_width(140.0),
                    );
                    if let Some(c) = crate::alerts::parse_color(&style.color) {
                        let (rect, _) = ui.allocate_exact_size(egui::vec2(18.0, 18.0), egui::Sense::hover());
                        ui.painter().rect_filled(
                            rect,
                            3.0,
                            Color32::from_rgb((c >> 16) as u8, (c >> 8) as u8, c as u8),
                        );
                    }
                });
                widgets::setting_toggle(ui, &mut style.timestamp, "Timestamp", "Show the time in the embed footer.");
            });
        });
    }
}

fn maintenance_settings(ui: &mut Ui, m: &mut crate::config::MaintenanceSettings) {
    widgets::card(ui, |ui| {
        widgets::section_title(ui, "Maintenance detection");
        widgets::hint(
            ui,
            "Basalt watches server messages, titles and kick reasons for words that mean the \
             account is being held out of the game (maintenance, limbo, sent to a lobby). A \
             'queue' word on the action bar means it's waiting to get in, not in maintenance. \
             The state is checked every 10 seconds and an alert is sent when it changes.",
        );
        widgets::setting_toggle(ui, &mut m.enabled, "Detect maintenance", "");
    });
    ui.add_enabled_ui(m.enabled, |ui| {
        widgets::card(ui, |ui| {
            widgets::section_title(ui, "Keywords");
            let edit_list = |ui: &mut Ui, label: &str, hint: &str, list: &mut Vec<String>| {
                ui.label(RichText::new(label).size(12.0).color(theme::text_dim()));
                let mut text = list.join("\n");
                if ui
                    .add(
                        egui::TextEdit::multiline(&mut text)
                            .desired_rows(2)
                            .desired_width(f32::INFINITY)
                            .hint_text(hint),
                    )
                    .changed()
                {
                    *list = text
                        .lines()
                        .map(|l| l.trim().to_owned())
                        .filter(|l| !l.is_empty())
                        .collect();
                }
            };
            edit_list(ui, "In maintenance (one per line)", "maintenance\nlimbo\nleave", &mut m.keywords);
            ui.add_space(6.0);
            edit_list(ui, "Not in maintenance (action bar)", "queue", &mut m.clear_keywords);
            ui.add_space(6.0);
            widgets::form_row(ui, "Forget after", |ui| {
                ui.add(egui::DragValue::new(&mut m.forget_after_minutes).range(0..=1440).suffix(" min"));
                ui.label(RichText::new("(0 = never)").color(theme::text_faint()));
            });
            widgets::hint(
                ui,
                "Matching is by whole words, case-insensitive, after stripping colour codes and \
                 decoration. A sighting that isn't seen again is forgotten after this long, so a \
                 later maintenance is reported again.",
            );
        });
    });
}

fn section_item(ui: &mut Ui, section: Section, selected: bool) -> egui::Response {
    let (rect, resp) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), 34.0), Sense::click());
    let painter = ui.painter();
    if selected {
        painter.rect_filled(rect, theme::r_small(), theme::bg3());
    } else if resp.hovered() {
        painter.rect_filled(rect, theme::r_small(), theme::bg2());
    }
    painter.text(
        rect.left_center() + Vec2::new(12.0, 0.0),
        egui::Align2::LEFT_CENTER,
        section.icon(),
        theme::prop(16.0),
        if selected {
            theme::accent()
        } else {
            theme::text_dim()
        },
    );
    painter.text(
        rect.left_center() + Vec2::new(38.0, 0.0),
        egui::Align2::LEFT_CENTER,
        section.label(),
        theme::prop(13.5),
        if selected {
            theme::text()
        } else {
            theme::text_dim()
        },
    );
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    ui.add_space(2.0);
    resp
}

fn rgb(c: theme::Rgb) -> Color32 {
    Color32::from_rgb(c[0], c[1], c[2])
}

/// A small picture of a theme: side bar, a card, text lines and the accent.
fn preset_card(
    ui: &mut Ui,
    name: &str,
    p: &theme::Palette,
    selected: bool,
    customized: bool,
    width: f32,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, 92.0), Sense::click());
    let painter = ui.painter_at(rect.expand(2.0));
    let preview = egui::Rect::from_min_size(rect.min, Vec2::new(rect.width(), 64.0));
    let r = theme::r_small();
    painter.rect_filled(preview, r, rgb(p.bg0));
    let side = egui::Rect::from_min_size(
        preview.min,
        Vec2::new(preview.width() * 0.24, preview.height()),
    );
    painter.rect_filled(
        side,
        egui::CornerRadius {
            nw: r.nw,
            sw: r.sw,
            ne: 0,
            se: 0,
        },
        rgb(p.bg1),
    );
    for i in 0..3 {
        let y = side.top() + 12.0 + i as f32 * 12.0;
        let c = if i == 0 {
            rgb(p.accent)
        } else {
            rgb(p.text_faint)
        };
        painter.rect_filled(
            egui::Rect::from_min_size(
                egui::pos2(side.left() + 6.0, y),
                Vec2::new(side.width() - 12.0, 4.0),
            ),
            2.0,
            c,
        );
    }
    let card = egui::Rect::from_min_max(
        egui::pos2(side.right() + 8.0, preview.top() + 9.0),
        egui::pos2(preview.right() - 8.0, preview.bottom() - 9.0),
    );
    painter.rect(
        card,
        r,
        rgb(p.bg2),
        Stroke::new(1.0, rgb(p.border)),
        egui::StrokeKind::Inside,
    );
    painter.rect_filled(
        egui::Rect::from_min_size(
            card.min + Vec2::new(8.0, 8.0),
            Vec2::new(card.width() * 0.55, 5.0),
        ),
        2.0,
        rgb(p.text),
    );
    painter.rect_filled(
        egui::Rect::from_min_size(
            card.min + Vec2::new(8.0, 18.0),
            Vec2::new(card.width() * 0.4, 4.0),
        ),
        2.0,
        rgb(p.text_dim),
    );
    painter.rect_filled(
        egui::Rect::from_min_size(
            egui::pos2(card.right() - 34.0, card.bottom() - 15.0),
            Vec2::new(26.0, 9.0),
        ),
        3.0,
        rgb(p.accent),
    );
    let border = if selected {
        theme::accent()
    } else if resp.hovered() {
        theme::text_faint()
    } else {
        theme::border()
    };
    painter.rect_stroke(
        preview,
        r,
        Stroke::new(if selected { 2.0 } else { 1.0 }, border),
        egui::StrokeKind::Outside,
    );
    let label = if selected && customized {
        format!("{name} (edited)")
    } else {
        name.to_owned()
    };
    painter.text(
        egui::pos2(rect.left() + 2.0, preview.bottom() + 8.0),
        egui::Align2::LEFT_TOP,
        label,
        theme::prop(13.0),
        if selected {
            theme::text()
        } else {
            theme::text_dim()
        },
    );
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp
}

/// WCAG contrast ratio between two colors.
fn contrast_ratio(a: theme::Rgb, b: theme::Rgb) -> f32 {
    fn lum(c: theme::Rgb) -> f32 {
        let f = |v: u8| {
            let v = v as f32 / 255.0;
            if v <= 0.03928 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * f(c[0]) + 0.7152 * f(c[1]) + 0.0722 * f(c[2])
    }
    let (la, lb) = (lum(a), lum(b));
    let (hi, lo) = if la > lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

fn asset_status(ui: &mut Ui) {
    view::assets().with_state(|state| match state {
        AssetState::Idle => widgets::hint(ui, "Textures load when the 3D view opens."),
        AssetState::NotFound => widgets::notice(
            ui,
            theme::warning(),
            icons::WARNING,
            "No Minecraft 1.21 client found on this computer. Download it from Mojang below, or enter the path of a client .jar.",
        ),
        AssetState::Loading(msg) => widgets::spinner_label(ui, msg),
        AssetState::Downloading(p) => {
            let text = match p.fraction() {
                Some(f) => format!("Downloading from Mojang… {:.0}%", f * 100.0),
                None => "Downloading from Mojang…".to_owned(),
            };
            widgets::spinner_label(ui, &text);
        }
        AssetState::Ready(a) => {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(icons::CHECK_CIRCLE).color(theme::success()));
                ui.add(
                    egui::Label::new(
                        RichText::new(format!("Loaded from {}", a.source))
                            .size(12.0)
                            .color(theme::text_dim()),
                    )
                    .wrap(),
                );
            });
        }
        AssetState::Failed(e) => widgets::notice(ui, theme::error(), icons::WARNING_CIRCLE, e),
    });
}

// ---------------------------------------------------------------------------
// Behavior (stealth)
// ---------------------------------------------------------------------------

fn behavior(ui: &mut Ui, st: &mut StealthSettings, view_distance: &mut u8) {
    widgets::notice(
        ui,
        theme::info(),
        icons::INFO,
        "These make bots act like the normal Minecraft client in a person's hands. The defaults are the safe choice; turning things off makes bots faster but easier to spot. See \"What servers see\" for details.",
    );
    ui.add_space(10.0);
    widgets::two_panes_indexed(ui, 340.0, |ui, pane| {
        if pane == 0 {
            widgets::card(ui, |ui| {
                widgets::section_title(ui, "Client settings sent to the server");
                widgets::form_row(ui, "Language", |ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut st.locale)
                            .desired_width(70.0)
                            .char_limit(8),
                    );
                    ui.label(
                        RichText::new("e.g. en_us, de_de")
                            .size(12.0)
                            .color(theme::text_dim()),
                    );
                });
                widgets::form_row(ui, "Render distance", |ui| {
                    ui.add(egui::Slider::new(view_distance, 2..=32).suffix(" chunks"));
                });
                widgets::hint(
                    ui,
                    "Vanilla's default is 12. Lower values use less memory and bandwidth per bot.",
                );
                widgets::form_row(ui, "Main hand", |ui| {
                    widgets::segmented(
                        ui,
                        &mut st.left_handed,
                        &[(false, "Right"), (true, "Left")],
                    );
                });
                widgets::setting_toggle(
                    ui,
                    &mut st.allow_server_listing,
                    "Allow server listings",
                    "Show up in the server list's player sample, like vanilla's default.",
                );
            });
            ui.add_space(10.0);
            widgets::card(ui, |ui| {
                widgets::section_title(ui, "Aiming and combat");
                widgets::setting_toggle(
                    ui,
                    &mut st.human_aim,
                    "Human-like aiming",
                    "Turn the head over a few ticks in whole mouse steps, aim at a spot on the target, and only hit or click what the crosshair is on.",
                );
                widgets::form_row(ui, "Reach", |ui| {
                    ui.add(
                        egui::Slider::new(&mut st.attack_reach, 2.0..=6.0)
                            .step_by(0.1)
                            .suffix(" blocks"),
                    );
                });
                widgets::hint(
                    ui,
                    "From the eyes to the target's hitbox. Vanilla survival: 3.0.",
                );
                widgets::setting_toggle(
                    ui,
                    &mut st.respect_attack_cooldown,
                    "Wait for the attack cooldown",
                    "Killaura hits when the weapon is charged instead of spam-clicking.",
                );
            });
            ui.add_space(10.0);
            widgets::card(ui, |ui| {
                widgets::section_title(ui, "Interaction");
                widgets::setting_toggle(
                    ui,
                    &mut st.swing_on_use,
                    "Swing the arm when using items on blocks",
                    "Vanilla swings when opening chests, placing blocks or using tools on blocks.",
                );
                widgets::setting_toggle(
                    ui,
                    &mut st.close_gui_before_moving,
                    "Close screens before walking",
                    "Players can't walk while a chest or other screen is open.",
                );
            });
        } else {
            widgets::card(ui, |ui| {
                widgets::section_title(ui, "Pacing");
                widgets::form_row(ui, "Inventory clicks", |ui| {
                    ui.add(
                        egui::DragValue::new(&mut st.click_delay_min_ms)
                            .range(0..=2000)
                            .speed(5)
                            .suffix(" ms"),
                    );
                    ui.label("to");
                    ui.add(
                        egui::DragValue::new(&mut st.click_delay_max_ms)
                            .range(0..=3000)
                            .speed(5)
                            .suffix(" ms"),
                    );
                });
                if st.click_delay_max_ms < st.click_delay_min_ms {
                    st.click_delay_max_ms = st.click_delay_min_ms;
                }
                widgets::hint(
                    ui,
                    "Pause between clicks made by scripts, macros and commands (yours in the GUI aren't delayed). 0 = as fast as possible.",
                );
                widgets::form_row(ui, "Chat messages", |ui| {
                    ui.add(
                        egui::DragValue::new(&mut st.chat_interval_ms)
                            .range(0..=10_000)
                            .speed(10)
                            .suffix(" ms"),
                    );
                    ui.label(RichText::new("apart").size(12.0).color(theme::text_dim()));
                });
                widgets::hint(
                    ui,
                    "Vanilla servers kick for spam above about one message a second. Messages queue up in order.",
                );
                widgets::setting_toggle(
                    ui,
                    &mut st.timing_jitter,
                    "Vary timings",
                    "Small random differences in join, reconnect and reaction delays, so bots don't act in lockstep.",
                );
            });
            ui.add_space(10.0);
            widgets::card(ui, |ui| {
                widgets::section_title(ui, "Joining");
                widgets::setting_toggle(
                    ui,
                    &mut st.ping_before_join,
                    "Ping the server before joining",
                    "Like opening the server list first. Some anti-bot plugins only let in clients that pinged.",
                );
                widgets::form_row(ui, "Resource packs", |ui| {
                    egui::ComboBox::from_id_salt("pack_policy")
                        .selected_text(st.resource_packs.label())
                        .width(ui.available_width().min(260.0))
                        .show_ui(ui, |ui| {
                            for p in ResourcePackPolicy::ALL {
                                ui.selectable_value(&mut st.resource_packs, p, p.label());
                            }
                        });
                });
                widgets::hint(
                    ui,
                    match st.resource_packs {
                        ResourcePackPolicy::Download => {
                            "Downloaded through the bot's proxy with the vanilla client's headers, checked and cached, then reported as loaded."
                        }
                        ResourcePackPolicy::AcceptWithoutDownload => {
                            "Faster, but the server can see the pack was never downloaded."
                        }
                        ResourcePackPolicy::Decline => {
                            "Servers that require their pack will kick the bot."
                        }
                    },
                );
            });
            ui.add_space(10.0);
            if ui
                .button(format!(
                    "{}  Reset to the safe defaults",
                    icons::ARROW_COUNTER_CLOCKWISE
                ))
                .clicked()
            {
                *st = StealthSettings::default();
                *view_distance = 12;
            }
        }
    });
}

// ---------------------------------------------------------------------------
// Detection info
// ---------------------------------------------------------------------------

fn detection(ui: &mut Ui, st: &StealthSettings) {
    widgets::hint(
        ui,
        "Servers and anti-cheat plugins can only judge a client by what it sends. This is what Basalt does about each thing they look at, and what no client can hide.",
    );
    ui.add_space(8.0);
    let handled: [(&str, &str, Option<bool>); 19] = [
        (
            "Client brand",
            "Says \"vanilla\", sent at the same moment of login as the real client.",
            None,
        ),
        (
            "Client settings",
            "Language, render distance, skin layers, main hand and \"allow server listings\" are sent like the vanilla client's defaults.",
            None,
        ),
        (
            "Resource packs",
            "Downloaded through the bot's proxy with vanilla's HTTP headers, hash-checked and answered in vanilla's order (accepted → downloaded → loaded) with realistic delays.",
            Some(st.resource_packs == ResourcePackPolicy::Download),
        ),
        (
            "Server list ping",
            "The server is pinged before joining, like a player opening the server list.",
            Some(st.ping_before_join),
        ),
        (
            "Head movement",
            "Turns take a few ticks and every change is a whole number of mouse steps (the \"GCD\" anti-cheats check). Bots aim at a spot on the target, not its exact center.",
            Some(st.human_aim),
        ),
        (
            "Hits and clicks",
            "Only what the crosshair is on can be hit or clicked: nothing through walls, blocks clicked on a visible face, entities within reach.",
            Some(st.human_aim),
        ),
        (
            "Reach",
            "Hits stay within the reach setting (vanilla survival: 3 blocks).",
            Some(st.attack_reach <= 3.05),
        ),
        (
            "Attack timing",
            "Killaura waits for the weapon to charge and varies its click timing.",
            Some(st.respect_attack_cooldown && st.human_aim),
        ),
        (
            "Arm swings",
            "The arm swings after using items on blocks, opening chests and placing blocks, like vanilla.",
            Some(st.swing_on_use),
        ),
        (
            "Inventory clicks",
            "Scripts and macros click at a person's pace, and screens are closed before walking.",
            Some(st.click_delay_min_ms >= 60 && st.close_gui_before_moving),
        ),
        (
            "Click checks",
            "Inventory clicks only happen with the inventory open, the first one a moment after it opens (a person's reaction time), and walking, looking around or attacking closes it first, as the game does.",
            Some(st.click_delay_min_ms >= 60 && st.close_gui_before_moving),
        ),
        (
            "Sign and translation checks",
            "Signs a server opens for editing are read and answered like the game: translated text comes out in English (or the language of the server's resource pack), keybinds as the default keys, and keys the game doesn't know stay as they are, like an unmodded client. Anvil names start from the item's name and are sent as you type.",
            None,
        ),
        (
            "Movement keys",
            "The input packet says which keys are held, matching the way the bot really moves (left is left), and using an item or sneaking slows the bot like the game.",
            None,
        ),
        (
            "Breaking blocks",
            "Holding attack mines like the game: start, progress, finish and the pause before the next block, arm swings each tick, and letting go stops breaking.",
            None,
        ),
        (
            "Chat acknowledgements",
            "Signed chat messages are acknowledged the way the game does, so a server never sees an unusual backlog.",
            None,
        ),
        (
            "Resource pack fingerprinting",
            "Each account keeps its own pack cache (a shared cache would tie bots together), and pack links to the local network are refused, like the game, unless the server itself is local.",
            Some(st.resource_packs == ResourcePackPolicy::Download),
        ),
        (
            "Chat rate",
            "Messages are spaced out to stay under the spam limit.",
            Some(st.chat_interval_ms >= 800),
        ),
        (
            "Join and reconnect timing",
            "Bots join one at a time with varied delays, back off when connections keep failing and wait longer when the server says \"throttled\".",
            Some(st.timing_jitter),
        ),
        (
            "Protocol details",
            "Handled like vanilla by Azalea: tick-end packets, \"player loaded\", chunk batch acknowledgements, keep-alives, teleport confirmations and signed chat for Microsoft accounts.",
            None,
        ),
    ];
    widgets::card(ui, |ui| {
        widgets::section_title(ui, "Made to look like the vanilla client");
        for (title, text, on) in handled {
            ui.horizontal_top(|ui| {
                let (icon, color, tip) = match on {
                    None => (icons::CHECK_CIRCLE, theme::success(), "Always"),
                    Some(true) => (
                        icons::CHECK_CIRCLE,
                        theme::success(),
                        "On (Settings → Behavior)",
                    ),
                    Some(false) => (
                        icons::WARNING_CIRCLE,
                        theme::warning(),
                        "Turned off or relaxed in Settings → Behavior",
                    ),
                };
                ui.label(RichText::new(icon).size(16.0).color(color))
                    .on_hover_text(tip);
                ui.vertical(|ui| {
                    ui.label(RichText::new(title).strong().color(theme::text()));
                    ui.add(
                        egui::Label::new(RichText::new(text).size(12.5).color(theme::text_dim()))
                            .wrap(),
                    );
                });
            });
            ui.add_space(6.0);
        }
    });
    ui.add_space(10.0);
    let cannot: [(&str, &str); 7] = [
        (
            "IP address and proxy reputation",
            "Datacenter IPs and public proxies are on blocklists, and many accounts from one IP or subnet are easy to group. Use good (residential) proxies and few accounts per IP where it matters.",
        ),
        (
            "Account history",
            "New accounts, names that follow a pattern (Bot_1, Bot_2…), never-changed skins, or offline-mode names on online-mode servers.",
        ),
        (
            "Behavior patterns",
            "Perfectly efficient paths, instant turns while pathfinding, identical routes and timings, playing 24/7, many accounts doing the same thing at once, never answering chat.",
        ),
        (
            "Movement physics",
            "Azalea simulates vanilla physics closely, but unusual blocks, fluids, knockback or lag can differ slightly, and strict prediction anti-cheats (Grim, Polar, Vulcan…) may notice.",
        ),
        (
            "Registry data request",
            "Vanilla tells the server it already has the vanilla data pack; Basalt asks for the full data instead. Rarely checked.",
        ),
        (
            "Captchas and verification",
            "Map captchas, \"click the right item\" menus or Discord verification need a person (or a script written for that server).",
        ),
        (
            "Everything server-side",
            "Servers see every action and its timing. A client can make actions look human, but not decide what a server's staff or logs consider suspicious.",
        ),
    ];
    widgets::card(ui, |ui| {
        widgets::section_title(ui, "What no client can hide");
        for (title, text) in cannot {
            ui.horizontal_top(|ui| {
                ui.label(
                    RichText::new(icons::EYE)
                        .size(16.0)
                        .color(theme::text_faint()),
                );
                ui.vertical(|ui| {
                    ui.label(RichText::new(title).strong().color(theme::text()));
                    ui.add(
                        egui::Label::new(RichText::new(text).size(12.5).color(theme::text_dim()))
                            .wrap(),
                    );
                });
            });
            ui.add_space(6.0);
        }
    });
    ui.add_space(10.0);
    widgets::card(ui, |ui| {
        widgets::section_title(ui, "Tips");
        for tip in [
            "Join slowly: 4.5 seconds or more between bots, more for large numbers.",
            "Keep the Behavior defaults unless a server doesn't care about bots.",
            "Playing by hand in the 3D view is real human input: mouse movement there is sent as-is.",
            "Use bots only where the server allows them.",
        ] {
            ui.horizontal_top(|ui| {
                ui.label(RichText::new("•").color(theme::accent()));
                ui.add(
                    egui::Label::new(RichText::new(tip).size(12.5).color(theme::text_dim())).wrap(),
                );
            });
        }
    });
    let _ = Layout::left_to_right(Align::Center);
}
