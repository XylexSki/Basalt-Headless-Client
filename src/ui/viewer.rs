//! The bot's point of view: a 3D view with Minecraft-style controls, HUD,
//! chat and inventory screens.

use std::{
    collections::{HashMap, VecDeque},
    sync::Arc,
    time::{Duration, Instant},
};

use azalea::{
    core::hit_result::HitResult,
    entity::{Crouching, LookDirection, Position, dimensions::EntityDimensions},
    interact::pick::HitResultComponent,
    local_player::WorldHolder,
    protocol::packets::game::s_player_action::Action,
    world::WorldName,
};
use eframe::egui::{
    self, Align2, Color32, CornerRadius, Event, Key, Pos2, Rect, RichText, Sense, Stroke, Ui, Vec2,
    pos2, vec2,
};
use glam::{DVec3, Mat4, Vec3};
use parking_lot::{Mutex, RwLock};

use super::{AppCtx, icons, item_icons, mc_text, theme, widgets};
use crate::{
    bot::{
        Bot, BotId, LineKind, WorldView,
        actions::{self, ClickMode},
    },
    chat::StyledText,
    config::{TextureSource, ViewerSettings},
    view::{
        self, AssetState,
        blocks::BlockTable,
        environment::{self, Environment, ViewInfo},
        gl::{FrameParams, Renderer, egui_glow_version},
        scene::{EntitySmoothing, Frustum, Mesher, NameTag, Scene, entity_geometry},
        sky::CameraFluid,
    },
};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CameraMode {
    FirstPerson,
    Behind,
    Front,
}

impl CameraMode {
    /// The game's F5 order: first person, behind, in front.
    fn next(self) -> Self {
        match self {
            CameraMode::FirstPerson => CameraMode::Behind,
            CameraMode::Behind => CameraMode::Front,
            CameraMode::Front => CameraMode::FirstPerson,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Screen {
    None,
    Chat,
    Inventory,
    Container,
    /// The server opened a sign for editing.
    Sign,
}

/// What the bot's camera sees this frame.
struct Pov {
    feet: [f64; 3],
    eye_height: f32,
    yaw: f32,
    pitch: f32,
    world: Arc<RwLock<azalea::world::World>>,
    dimension: String,
    hit: Option<HitResult>,
    mining: Option<(azalea::BlockPos, f32)>,
}

/// Held keys sent to the bot last time, to only send changes.
#[derive(Default, PartialEq, Clone, Copy)]
struct Controls {
    forward: i32,
    left: i32,
    sprint: bool,
    jump: bool,
    sneak: bool,
}

pub struct Viewer {
    renderer: Arc<Mutex<Renderer>>,
    mesher: Option<Mesher>,
    scene: Scene,
    smoothing: EntitySmoothing,
    bot: Option<BotId>,
    captured: bool,
    /// The user's look direction while controlling.
    yaw: f32,
    pitch: f32,
    camera: CameraMode,
    free_cam: Option<(DVec3, f32, f32)>,
    screen: Screen,
    chat_input: String,
    chat_history: Vec<String>,
    chat_history_pos: Option<usize>,
    show_debug: bool,
    controls: Controls,
    mining_held: bool,
    use_held_since: Option<Instant>,
    last_use: Instant,
    scroll: f32,
    /// Smoothed camera position: (from, to, since).
    cam_smooth: Option<(DVec3, DVec3, Instant)>,
    view: WorldView,
    view_at: Option<Instant>,
    chat_lines: VecDeque<(StyledText, Instant)>,
    console_rev: u64,
    title: Option<(String, String, Instant)>,
    events: Option<tokio::sync::broadcast::Receiver<crate::bot::BotEvent>>,
    frame_times: VecDeque<Instant>,
    fullscreen: bool,
    hover_slot: Option<usize>,
    last_click: Option<(usize, Instant)>,
    /// The frame a screen was opened by a key, so that key press isn't also
    /// handled by the screen.
    screen_opened: u64,
    /// The sign being edited: its position and lines.
    sign: Option<(azalea::BlockPos, [String; 4], bool)>,
    /// The anvil's name box: (the item name it was filled from, the text).
    anvil: Option<(String, String)>,
    /// The bot was told the view's inventory screen is open.
    inventory_flag: bool,
    /// Sky state that carries over between frames.
    env: Environment,
    /// Light at the bot's feet (sky << 4 | block), for the debug screen.
    light_here: Option<u8>,
    /// Time and weather as the view sees them, for the debug screen.
    sky_info: Option<ViewInfo>,
}

impl Default for Viewer {
    fn default() -> Self {
        Self {
            renderer: Arc::new(Mutex::new(Renderer::default())),
            mesher: None,
            scene: Scene::default(),
            smoothing: EntitySmoothing::default(),
            bot: None,
            captured: false,
            yaw: 0.0,
            pitch: 0.0,
            camera: CameraMode::FirstPerson,
            free_cam: None,
            screen: Screen::None,
            chat_input: String::new(),
            chat_history: Vec::new(),
            chat_history_pos: None,
            show_debug: false,
            controls: Controls::default(),
            mining_held: false,
            use_held_since: None,
            last_use: Instant::now(),
            scroll: 0.0,
            cam_smooth: None,
            view: WorldView::default(),
            view_at: None,
            chat_lines: VecDeque::new(),
            console_rev: 0,
            title: None,
            events: None,
            frame_times: VecDeque::new(),
            fullscreen: false,
            hover_slot: None,
            last_click: None,
            screen_opened: 0,
            sign: None,
            anvil: None,
            inventory_flag: false,
            env: Environment::default(),
            light_here: None,
            sky_info: None,
        }
    }
}

/// Vanilla's GUI scale for a viewport: the largest whole number that fits
/// 320×240 GUI pixels.
fn auto_gui_scale(size: Vec2) -> f32 {
    ((size.x / 320.0).min(size.y / 240.0))
        .floor()
        .clamp(1.0, 4.0)
}

fn mc_text_color(c: u32) -> Color32 {
    theme::rgb(c)
}

fn look_vector(yaw: f32, pitch: f32) -> Vec3 {
    let (y, p) = (yaw.to_radians(), pitch.to_radians());
    Vec3::new(-y.sin() * p.cos(), -p.sin(), y.cos() * p.cos())
}

impl Viewer {
    pub fn is_fullscreen(&self) -> bool {
        self.fullscreen
    }

    pub fn renderer(&self) -> Arc<Mutex<Renderer>> {
        self.renderer.clone()
    }

    /// Stop controlling the bot (tab switched away, bot removed...).
    pub fn release(&mut self, ctx: &egui::Context, bot: Option<&Arc<Bot>>) {
        if self.captured {
            ctx.send_viewport_cmd(egui::ViewportCommand::CursorGrab(egui::CursorGrab::None));
            ctx.send_viewport_cmd(egui::ViewportCommand::CursorVisible(true));
            self.captured = false;
        }
        if let Some(bot) = bot
            && let Some(client) = bot.client()
        {
            if self.controls != Controls::default() {
                let _ = actions::guard(|| {
                    client.walk(azalea::WalkDirection::None);
                    client.set_jumping(false);
                    client.set_crouching(false);
                });
            }
            if self.mining_held {
                let _ = actions::guard(|| crate::bot::vanilla::set_attack_held(&client, false));
            }
        }
        self.controls = Controls::default();
        self.mining_held = false;
        self.use_held_since = None;
    }

    fn switch_bot(&mut self, bot: &Arc<Bot>) {
        if self.bot != Some(bot.id) {
            self.bot = Some(bot.id);
            self.chat_lines.clear();
            self.console_rev = 0;
            self.title = None;
            self.events = Some(bot.subscribe());
            self.cam_smooth = None;
            self.view_at = None;
            self.screen = Screen::None;
            self.free_cam = None;
            self.env.reset();
        }
    }

    pub fn ui(&mut self, ui: &mut Ui, app: &AppCtx, bot: &Arc<Bot>) {
        self.switch_bot(bot);
        let screen_before = self.screen;
        let settings = app.store.read().settings.viewer.clone();
        let sensitivity_step =
            crate::bot::stealth::ROTATION_STEP * settings.mouse_speed.clamp(1, 4) as f32;
        let want_textures = settings.textures == TextureSource::Minecraft;
        if want_textures {
            view::assets().start(&settings.jar_path, &app.store.paths.data_dir);
        }

        self.toolbar(ui, app, &settings);

        let rect = ui.available_rect_before_wrap();
        let resp = ui.allocate_rect(rect, Sense::click_and_drag());
        let ctx = ui.ctx().clone();

        let Some(pov) = read_pov(bot) else {
            self.release(&ctx, Some(bot));
            ui.painter()
                .rect_filled(rect, CornerRadius::ZERO, theme::bg0());
            let status = bot.status();
            let text = match status {
                crate::bot::BotStatus::Online => "Waiting for the world…".to_owned(),
                other => format!("{} isn't in a world ({})", bot.username(), other.label()),
            };
            ui.painter().text(
                rect.center(),
                Align2::CENTER_CENTER,
                text,
                theme::prop(15.0),
                theme::text_dim(),
            );
            return;
        };

        // refresh the inventory/health snapshot a few times a second
        if self
            .view_at
            .is_none_or(|t| t.elapsed() > Duration::from_millis(120))
        {
            self.view = bot.live_view();
            self.view_at = Some(Instant::now());
        }
        self.pull_chat(bot);

        // a Basalt screen (stats, a confirmation...) is modal: it takes the
        // mouse cursor and the keyboard while it's open
        let custom_open = !bot.screens.lock().is_empty();

        // ---- input ----
        if resp.clicked() && !self.captured && self.screen == Screen::None && !custom_open {
            self.capture(&ctx, &pov);
        }
        // keep keyboard focus on the view while playing (but leave it to the
        // chat box while chatting)
        let typing = matches!(self.screen, Screen::Chat | Screen::Sign)
            || (self.screen == Screen::Container && self.anvil_editable());
        if (self.captured || self.screen != Screen::None || custom_open) && !typing {
            ui.memory_mut(|m| {
                m.request_focus(resp.id);
                m.set_focus_lock_filter(
                    resp.id,
                    egui::EventFilter {
                        tab: true,
                        horizontal_arrows: true,
                        vertical_arrows: true,
                        escape: true,
                    },
                );
            });
        }
        // the server opened a sign editor (or it closed)
        if let Some(client) = bot.client() {
            let editor = actions::guard(|| crate::bot::vanilla::sign_editor(&client))
                .ok()
                .flatten();
            match editor {
                Some(e) => {
                    let same = self.sign.as_ref().is_some_and(|(p, ..)| *p == e.pos);
                    if !same || self.screen != Screen::Sign {
                        self.sign = Some((e.pos, e.lines.clone(), e.hanging));
                        self.screen = Screen::Sign;
                        self.screen_opened = ctx.cumulative_pass_nr();
                    }
                }
                None if self.screen == Screen::Sign => {
                    self.screen = Screen::None;
                    self.sign = None;
                }
                None => self.sign = None,
            }
        }
        // start from where the head really is (scripts, killaura or the
        // server may have turned it), then add this frame's mouse movement
        self.yaw = pov.yaw;
        self.pitch = pov.pitch;
        if custom_open {
            // modal screen: no game input, and let go of the mouse so its
            // buttons can be clicked
            if self.captured {
                self.release(&ctx, Some(bot));
            }
            if self.controls != Controls::default()
                && let Some(client) = bot.client()
            {
                self.apply_controls(&client, Controls::default());
            }
            crate::screens::refresh(bot);
        } else {
            self.handle_input(ui, bot, &pov, rect, sensitivity_step, &settings);
        }

        // ---- camera ----
        let eye = self.smoothed_eye(&pov);
        let (cam_pos, cam_yaw, cam_pitch) = self.camera_transform(eye, &pov);
        let aspect = (rect.width() / rect.height().max(1.0)).max(0.1);
        let radius = settings.render_distance.clamp(2, 16) as i32;
        // like the game (four times the render distance), and past the clouds
        let far = (radius as f32 * 16.0 * 4.0).max(environment::cloud_range(radius) + 64.0);
        let fov = settings.fov.clamp(30.0, 110.0).to_radians();
        let proj = Mat4::perspective_rh_gl(fov, aspect, 0.05, far);
        let dir = look_vector(cam_yaw, cam_pitch);
        let view_m = Mat4::look_to_rh(Vec3::ZERO, dir, Vec3::Y);
        let view_proj = proj * view_m;
        let sky_view_proj = Mat4::perspective_rh_gl(fov, aspect, 0.05, 1024.0) * view_m;
        let camera = [cam_pos.x, cam_pos.y, cam_pos.z];

        // ---- world ----
        let table = view::assets().table(want_textures);
        let mesher = self.mesher.get_or_insert_with(Mesher::new);
        let lit = settings.lighting;
        {
            bot.view_data.lock().light_radius = if lit { radius + 1 } else { 0 };
        }
        {
            let mut renderer = self.renderer.lock();
            self.scene.update(
                bot,
                &pov.world,
                pov.feet,
                radius,
                &table,
                settings.smooth_lighting,
                lit,
                &mut renderer,
                mesher,
            );
        }
        let frustum = Frustum::from_matrix(view_proj);
        let sections = self.scene.visible(camera, &frustum, radius);

        // ---- entities ----
        let mut dynamic = Vec::new();
        let mut dynamic_indices = Vec::new();
        let mut tags = Vec::new();
        if settings.show_entities
            && let Some(client) = bot.client()
        {
            let names: HashMap<uuid::Uuid, String> = self
                .view
                .players
                .iter()
                .map(|p| (p.uuid, p.name.clone()))
                .collect();
            let include_self = self.camera != CameraMode::FirstPerson || self.free_cam.is_some();
            let view_data = bot.view_data.clone();
            let mut light = |p: [i32; 3]| {
                if lit {
                    view_data.lock().light_at(p[0], p[1], p[2])
                } else {
                    0xF0
                }
            };
            tags = actions::guard(|| {
                entity_geometry(
                    &client,
                    &table,
                    camera,
                    (radius * 16) as f64,
                    include_self,
                    &mut self.smoothing,
                    &names,
                    &mut light,
                    &mut dynamic,
                    &mut dynamic_indices,
                )
            })
            .unwrap_or_default();
        }

        // ---- sky ----
        let fluid = eye_block_fluid(&pov.world, camera).map(|lava| {
            if lava {
                CameraFluid::Lava
            } else {
                CameraFluid::Water
            }
        });
        let (info, sky_light) = {
            let vd = bot.view_data.lock();
            let p = [
                camera[0].floor() as i32,
                camera[1].floor() as i32,
                camera[2].floor() as i32,
            ];
            let f = pov.feet.map(|c| c.floor() as i32);
            self.light_here = (lit && vd.has_light()).then(|| vd.light_at(f[0], f[1], f[2]));
            (ViewInfo::of(&vd), vd.light_at(p[0], p[1], p[2]) >> 4)
        };
        self.sky_info = Some(info);
        let env = self.env.frame(&environment::Frame {
            world: &pov.world,
            info,
            dimension: &pov.dimension,
            camera,
            look: dir,
            fluid,
            sky_light: if lit { sky_light } else { 15 },
            render_distance: radius,
            clouds: settings.clouds,
            table: &table,
        });
        if let Some(mesh) = env.cloud_mesh {
            self.renderer.lock().queue_clouds(mesh);
        }
        let frame = FrameParams {
            view_proj,
            sky_view_proj,
            camera,
            sections,
            sky: env.sky,
            lit: lit && !settings.fullbright,
            dynamic,
            dynamic_indices,
            clouds: env.clouds,
        };
        let renderer = self.renderer.clone();
        let frame = Arc::new(Mutex::new(Some(frame)));
        let callback = egui::PaintCallback {
            rect,
            callback: Arc::new(eframe::egui_glow::CallbackFn::new(move |_info, painter| {
                let gl = painter.gl();
                let version = egui_glow_version::detect(gl);
                if let Some(frame) = frame.lock().take() {
                    renderer.lock().paint(gl, version, &frame);
                }
            })),
        };
        // clip to the view so clearing the sky only touches the view
        ui.painter().with_clip_rect(rect).add(callback);

        // ---- overlays ----
        let painter = ui.painter_at(rect);
        let scale = if settings.gui_scale > 0.0 {
            settings.gui_scale
        } else {
            auto_gui_scale(rect.size())
        };
        if settings.show_name_tags {
            draw_name_tags(&painter, &tags, view_proj, rect);
        }
        if self.free_cam.is_none() {
            draw_block_outline(&painter, &pov, camera, view_proj, rect, &table);
        }
        if let Some(err) = self.renderer.lock().error.clone() {
            widgets_overlay_message(&painter, rect, &err);
        }
        self.hud(ui, &painter, rect, scale, bot, &pov, &settings);
        self.asset_banner(ui, rect, app, &settings);
        if custom_open {
            self.custom_screen(ui, rect, scale, bot);
        } else {
            match self.screen {
                Screen::Inventory | Screen::Container => self.inventory_screen(ui, rect, scale, bot),
                Screen::Chat => self.chat_screen(ui, rect, scale, bot),
                Screen::Sign => self.sign_screen(ui, rect, scale, bot),
                Screen::None => {}
            }
        }
        // tell the bot when the inventory screen is open here, so scripted
        // clicks don't close it under the user
        let inventory_open = self.screen == Screen::Inventory;
        if inventory_open != self.inventory_flag
            && let Some(client) = bot.client()
        {
            self.inventory_flag = inventory_open;
            let _ =
                actions::guard(|| crate::bot::vanilla::set_view_inventory(&client, inventory_open));
        }
        // a screen opened, closed or changed: what was on the cursor in the
        // old one isn't drawn in the next, and the snapshot is read again
        if self.screen != screen_before {
            self.view.carried = None;
            self.view_at = None;
            self.hover_slot = None;
            self.last_click = None;
        }
        // closing a screen goes back to playing, like the game
        if screen_before != Screen::None
            && self.screen == Screen::None
            && !self.captured
            && ctx.input(|i| i.focused)
        {
            self.capture(&ctx, &pov);
        }
        if !self.captured && self.screen == Screen::None && !self.show_debug {
            let hint = "Click to control · Esc to release";
            let galley = painter.layout_no_wrap(hint.into(), theme::prop(12.5), Color32::WHITE);
            let r = Rect::from_center_size(
                pos2(rect.center().x, rect.top() + 22.0),
                galley.size() + vec2(18.0, 8.0),
            );
            painter.rect_filled(r, CornerRadius::same(6), Color32::from_black_alpha(150));
            painter.galley(r.min + vec2(9.0, 4.0), galley, Color32::WHITE);
        }

        // keep drawing
        self.frame_times.push_back(Instant::now());
        while self.frame_times.len() > 120 {
            self.frame_times.pop_front();
        }
        let fps = settings.fps_limit.clamp(10, 240) as f32;
        ui.ctx()
            .request_repaint_after(Duration::from_secs_f32(1.0 / fps));
    }

    fn fps(&self) -> f32 {
        if self.frame_times.len() < 2 {
            return 0.0;
        }
        let span = self
            .frame_times
            .back()
            .unwrap()
            .duration_since(*self.frame_times.front().unwrap())
            .as_secs_f32();
        (self.frame_times.len() - 1) as f32 / span.max(1e-3)
    }

    fn toolbar(&mut self, ui: &mut Ui, app: &AppCtx, settings: &ViewerSettings) {
        let compact = ui.available_width() < 620.0;
        ui.horizontal(|ui| {
            // one button for the game's three views (F5), like the game
            let free = self.free_cam.is_some();
            let label = match self.camera {
                CameraMode::FirstPerson => "First person",
                CameraMode::Behind => "Third person (back)",
                CameraMode::Front => "Third person (front)",
            };
            let text = if compact {
                RichText::new(icons::CAMERA).size(15.0)
            } else {
                RichText::new(format!("{}  {label}", icons::CAMERA))
            };
            let text = if free {
                text.color(theme::text_dim())
            } else {
                text
            };
            let tip = if free {
                format!("Back to {label} (leaves the free camera)")
            } else {
                format!("{label} · click or press F5 for the next view")
            };
            if ui
                .add(egui::Button::new(text).selected(!free))
                .on_hover_text(tip)
                .clicked()
            {
                if free {
                    self.free_cam = None;
                } else {
                    self.camera = self.camera.next();
                }
            }
            let tip = if free {
                "Free camera is on: fly around with WASD, Space and Shift (click to turn it off)"
            } else {
                "Free camera: fly the view around without moving the bot"
            };
            if widgets::tool_toggle(ui, free, icons::VIDEO_CAMERA, tip).clicked() {
                self.free_cam = if free {
                    None
                } else {
                    Some((DVec3::NAN, self.yaw, self.pitch))
                };
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let icon = if self.fullscreen {
                    icons::CORNERS_IN
                } else {
                    icons::CORNERS_OUT
                };
                let tip = if self.fullscreen {
                    "Normal view (F11)"
                } else {
                    "Bigger view (F11)"
                };
                if widgets::tool_button(ui, icon, tip).clicked() {
                    self.fullscreen = !self.fullscreen;
                }
                let tip = if settings.fullbright {
                    "Fullbright is on: everything is fully lit (only in this view)"
                } else {
                    "Fullbright: see in caves and at night (only in this view)"
                };
                if widgets::tool_toggle(ui, settings.fullbright, icons::SUN, tip).clicked() {
                    app.store
                        .update(|c| c.settings.viewer.fullbright = !c.settings.viewer.fullbright);
                }
                ui.add_space(6.0);
                let mut rd = settings.render_distance;
                let r = if compact {
                    ui.add(egui::DragValue::new(&mut rd).range(2..=16).suffix(" ch"))
                        .on_hover_text("Render distance (chunks)")
                } else {
                    ui.add(egui::Slider::new(&mut rd, 2..=16).suffix(" chunks"))
                };
                if r.changed() {
                    app.store.update(|c| c.settings.viewer.render_distance = rd);
                }
                if !compact {
                    ui.label(RichText::new("Render").color(theme::text_dim()).size(12.5));
                }
            });
        });
        ui.add_space(4.0);
    }

    fn capture(&mut self, ctx: &egui::Context, pov: &Pov) {
        self.captured = true;
        self.yaw = pov.yaw;
        self.pitch = pov.pitch;
        ctx.send_viewport_cmd(egui::ViewportCommand::CursorGrab(
            egui::CursorGrab::Confined,
        ));
        ctx.send_viewport_cmd(egui::ViewportCommand::CursorVisible(false));
    }

    fn smoothed_eye(&mut self, pov: &Pov) -> DVec3 {
        let target = DVec3::new(
            pov.feet[0],
            pov.feet[1] + pov.eye_height as f64,
            pov.feet[2],
        );
        let now = Instant::now();
        let (from, to, since) = self.cam_smooth.get_or_insert((target, target, now));
        let t = (since.elapsed().as_secs_f64() / 0.05).min(1.0);
        let shown = *from + (*to - *from) * t;
        if (*to - target).length_squared() > 1e-10 {
            // teleports aren't smoothed
            if (target - shown).length() > 8.0 {
                *from = target;
            } else {
                *from = shown;
            }
            *to = target;
            *since = now;
        }
        let t = (since.elapsed().as_secs_f64() / 0.05).min(1.0);
        *from + (*to - *from) * t
    }

    fn camera_transform(&mut self, eye: DVec3, pov: &Pov) -> (DVec3, f32, f32) {
        let (yaw, pitch) = if self.captured {
            (self.yaw, self.pitch)
        } else {
            (pov.yaw, pov.pitch)
        };
        if let Some((pos, fyaw, fpitch)) = &mut self.free_cam {
            if pos.is_nan() {
                *pos = eye;
            }
            return (*pos, *fyaw, *fpitch);
        }
        let dir = look_vector(yaw, pitch);
        let d = DVec3::new(dir.x as f64, dir.y as f64, dir.z as f64);
        match self.camera {
            CameraMode::FirstPerson => (eye, yaw, pitch),
            CameraMode::Behind => (eye - d * 4.0, yaw, pitch),
            CameraMode::Front => (eye + d * 4.0, yaw + 180.0, -pitch),
        }
    }

    fn pull_chat(&mut self, bot: &Arc<Bot>) {
        let rev = bot.console_rev();
        if rev != self.console_rev {
            let new = rev.saturating_sub(self.console_rev).min(50) as usize;
            let first = self.console_rev == 0;
            self.console_rev = rev;
            let lines = bot.console_tail(if first { 30 } else { new });
            let when = if first {
                Instant::now() - Duration::from_secs(30)
            } else {
                Instant::now()
            };
            for l in lines {
                if l.kind == LineKind::Input {
                    continue;
                }
                let text = if l.kind == LineKind::Chat {
                    l.text
                } else {
                    // our own messages, tinted like the console does
                    let color = match l.kind {
                        LineKind::Error => 0xFF5555,
                        LineKind::Warning => 0xFFAA00,
                        LineKind::Success => 0x55FF55,
                        LineKind::Script => 0xC792EA,
                        _ => 0xAAAAAA,
                    };
                    let mut t = l.text;
                    for s in &mut t.spans {
                        if s.color == crate::chat::KIND_COLOR {
                            s.color = color;
                        }
                    }
                    t
                };
                self.chat_lines.push_back((text, when));
            }
            while self.chat_lines.len() > 100 {
                self.chat_lines.pop_front();
            }
        }
        if let Some(rx) = &mut self.events {
            while let Ok(ev) = rx.try_recv() {
                match ev {
                    crate::bot::BotEvent::Title(t) => {
                        self.title = Some((t, String::new(), Instant::now()));
                    }
                    crate::bot::BotEvent::Subtitle(s) => {
                        let title = self.title.take().map(|t| t.0).unwrap_or_default();
                        self.title = Some((title, s, Instant::now()));
                    }
                    crate::bot::BotEvent::GuiOpen { .. } if self.screen != Screen::Chat => {
                        self.screen = Screen::Container;
                        // the snapshot may be from before it opened: without
                        // a fresh one the screen would close again at once
                        self.view = bot.live_view();
                        self.view_at = Some(Instant::now());
                    }
                    crate::bot::BotEvent::GuiClose if self.screen == Screen::Container => {
                        self.screen = Screen::None;
                    }
                    _ => {}
                }
            }
        }
    }

    // -----------------------------------------------------------------------
    // Input
    // -----------------------------------------------------------------------

    #[allow(clippy::too_many_arguments)]
    fn handle_input(
        &mut self,
        ui: &mut Ui,
        bot: &Arc<Bot>,
        pov: &Pov,
        rect: Rect,
        step: f32,
        settings: &ViewerSettings,
    ) {
        let ctx = ui.ctx().clone();
        let Some(client) = bot.client() else {
            return;
        };
        let (escape, events, keys_down, modifiers, scroll) = ui.input(|i| {
            (
                i.key_pressed(Key::Escape),
                i.events.clone(),
                [
                    i.key_down(Key::W),
                    i.key_down(Key::S),
                    i.key_down(Key::A),
                    i.key_down(Key::D),
                    i.key_down(Key::Space),
                ],
                i.modifiers,
                i.raw_scroll_delta.y,
            )
        });

        if escape {
            match self.screen {
                Screen::Chat => self.screen = Screen::None,
                Screen::Inventory => {
                    self.screen = Screen::None;
                    let _ = actions::close_screen(&client, 0);
                }
                Screen::Container => {
                    self.screen = Screen::None;
                    let _ = actions::close_container(&client);
                }
                // Esc on the sign screen is "Done"
                Screen::Sign => self.finish_sign(&client),
                Screen::None => self.release(&ctx, Some(bot)),
            }
        }
        if self.screen == Screen::Container && self.view.container.is_none() {
            // the server closed it
            self.screen = Screen::None;
        }
        if self.screen != Screen::None {
            // no movement while a screen is open, like the game
            self.apply_controls(&client, Controls::default());
            if self.mining_held {
                self.mining_held = false;
                let _ = actions::guard(|| crate::bot::vanilla::set_attack_held(&client, false));
            }
            self.use_held_since = None;
            if self.captured {
                ctx.send_viewport_cmd(egui::ViewportCommand::CursorGrab(egui::CursorGrab::None));
                ctx.send_viewport_cmd(egui::ViewportCommand::CursorVisible(true));
                self.captured = false;
            }
            return;
        }

        // free camera keys move the camera, not the bot
        if let Some((pos, yaw, pitch)) = &mut self.free_cam {
            if !self.captured {
                return;
            }
            let mut dx = 0.0;
            let mut dy = 0.0;
            for e in &events {
                if let Event::MouseMoved(d) = e {
                    dx += d.x;
                    dy += d.y;
                }
            }
            let inv = if settings.invert_mouse { -1.0 } else { 1.0 };
            *yaw += dx.round() * step;
            *pitch = (*pitch + dy.round() * step * inv).clamp(-90.0, 90.0);
            let speed = if modifiers.ctrl { 1.2 } else { 0.4 };
            let f = look_vector(*yaw, 0.0);
            let fwd = DVec3::new(f.x as f64, 0.0, f.z as f64);
            let left = DVec3::new(fwd.z, 0.0, -fwd.x);
            let [w, s, a, d, space] = keys_down;
            let mut mv = DVec3::ZERO;
            if w {
                mv += fwd;
            }
            if s {
                mv -= fwd;
            }
            if a {
                mv += left;
            }
            if d {
                mv -= left;
            }
            if space {
                mv.y += 1.0;
            }
            if modifiers.shift {
                mv.y -= 1.0;
            }
            *pos += mv * speed;
            ctx.request_repaint();
            self.recenter(&ctx, rect);
            return;
        }

        if !self.captured {
            return;
        }

        // mouse look, exactly like vanilla: whole mouse counts × step
        let mut dx = 0.0;
        let mut dy = 0.0;
        let mut pressed_keys = Vec::new();
        // a quick click can press and release within one frame
        let (mut primary_down, mut primary_up) = (false, false);
        let (mut secondary_down, mut secondary_up) = (false, false);
        for e in &events {
            match e {
                Event::MouseMoved(d) => {
                    dx += d.x;
                    dy += d.y;
                }
                Event::Key {
                    key,
                    pressed: true,
                    repeat: false,
                    modifiers,
                    ..
                } => pressed_keys.push((*key, *modifiers)),
                Event::PointerButton {
                    button, pressed, ..
                } => match (button, pressed) {
                    (egui::PointerButton::Primary, true) => primary_down = true,
                    (egui::PointerButton::Primary, false) => primary_up = true,
                    (egui::PointerButton::Secondary, true) => secondary_down = true,
                    (egui::PointerButton::Secondary, false) => secondary_up = true,
                    _ => {}
                },
                _ => {}
            }
        }
        if dx.round() != 0.0 || dy.round() != 0.0 {
            let inv = if settings.invert_mouse { -1.0 } else { 1.0 };
            self.yaw += dx.round() * step;
            self.pitch = (self.pitch + dy.round() * step * inv).clamp(-90.0, 90.0);
            // the user's hand beats any automatic aiming
            crate::bot::stealth::stop_aim(&client);
            let _ = actions::guard(|| client.set_direction(self.yaw, self.pitch));
        }
        self.recenter(&ctx, rect);

        // movement
        let [w, s, a, d, space] = keys_down;
        let controls = Controls {
            forward: w as i32 - s as i32,
            left: a as i32 - d as i32,
            sprint: modifiers.ctrl,
            jump: space,
            sneak: modifiers.shift,
        };
        if (controls.forward != 0 || controls.left != 0 || controls.jump)
            && self.controls == Controls::default()
        {
            // taking over from the pathfinder, like grabbing the keyboard
            actions::stop_movement(bot);
        }
        self.apply_controls(&client, controls);

        // keys
        let screen_before = self.screen;
        for (key, mods) in pressed_keys {
            match key {
                Key::E => {
                    self.screen = Screen::Inventory;
                }
                Key::T | Key::Enter => {
                    self.chat_input.clear();
                    self.screen = Screen::Chat;
                }
                Key::Slash => {
                    self.chat_input = "/".into();
                    self.screen = Screen::Chat;
                }
                Key::Period => {
                    let prefix = bot.store.read().settings.command_prefix.clone();
                    self.chat_input = prefix;
                    self.screen = Screen::Chat;
                }
                Key::Q => {
                    let action = if mods.ctrl {
                        Action::DropAllItems
                    } else {
                        Action::DropItem
                    };
                    // LocalPlayer.drop: the arm only swings if something dropped
                    let had_item = actions::guard(|| {
                        let ecs = client.ecs.read();
                        ecs.get::<azalea::entity::inventory::Inventory>(client.entity)
                            .is_some_and(|i| !i.held_item().is_empty())
                    })
                    .unwrap_or(false);
                    let _ = actions::player_action(&client, action);
                    if had_item {
                        let _ = actions::guard(|| {
                            client.ecs.write().trigger(azalea::interact::SwingArmEvent {
                                entity: client.entity,
                            })
                        });
                    }
                }
                Key::F => {
                    let _ = actions::player_action(&client, Action::SwapItemWithOffhand);
                }
                Key::F3 => self.show_debug = !self.show_debug,
                Key::F5 => self.camera = self.camera.next(),
                Key::F11 => self.fullscreen = !self.fullscreen,
                k => {
                    if let Some(n) = hotbar_key(k) {
                        let _ = actions::select_hotbar(&client, n);
                    }
                }
            }
        }

        if screen_before == Screen::None && self.screen != Screen::None {
            self.screen_opened = ctx.cumulative_pass_nr();
        }

        // hotbar scrolling
        self.scroll += scroll;
        if self.scroll.abs() >= 30.0 {
            let steps = (self.scroll / 30.0).trunc() as i32;
            self.scroll -= steps as f32 * 30.0;
            let cur = self.view.selected_slot as i32;
            let next = (cur - steps).rem_euclid(9) as u8;
            let _ = actions::select_hotbar(&client, next);
            self.view.selected_slot = next;
        }

        // attack / mine: the vanilla attack key, handled each tick
        // (startAttack on a press, continueAttack while held)
        if primary_down {
            self.mining_held = true;
            let _ = actions::guard(|| crate::bot::vanilla::press_attack(&client));
            // the user's hand beats any automatic aiming
            crate::bot::stealth::stop_aim(&client);
        }
        if primary_up && self.mining_held {
            self.mining_held = false;
            let _ = actions::guard(|| crate::bot::vanilla::set_attack_held(&client, false));
        }
        if self.mining_held
            && let Some(HitResult::Block(b)) = &pov.hit
            && !b.miss
        {
            self.scene
                .touch_block([b.block_pos.x, b.block_pos.y, b.block_pos.z]);
        }

        // use / place (repeats every 4 ticks while held, like vanilla)
        if secondary_down {
            self.use_held_since = Some(Instant::now());
            self.use_once(&client, pov);
        }
        if secondary_up {
            if let Some(since) = self.use_held_since.take()
                && since.elapsed() > Duration::from_millis(100)
            {
                // releasing a bow, shield or food
                let _ = actions::player_action(&client, Action::ReleaseUseItem);
            }
        } else if let Some(since) = self.use_held_since
            && since.elapsed() > Duration::from_millis(200)
            && self.last_use.elapsed() >= Duration::from_millis(200)
        {
            self.use_once(&client, pov);
        }
    }

    fn use_once(&mut self, client: &azalea::Client, pov: &Pov) {
        self.last_use = Instant::now();
        // Minecraft.startUseItem does nothing while a block is being broken
        if crate::bot::vanilla::breaking(client).is_some() {
            return;
        }
        let _ = actions::use_item(client);
        if let Some(HitResult::Block(b)) = &pov.hit
            && !b.miss
        {
            let n = b.direction.normal();
            let p = b.block_pos;
            self.scene.touch_block([p.x, p.y, p.z]);
            self.scene.touch_block([p.x + n.x, p.y + n.y, p.z + n.z]);
        }
    }

    fn apply_controls(&mut self, client: &azalea::Client, c: Controls) {
        if c == self.controls {
            return;
        }
        let prev = self.controls;
        self.controls = c;
        if (c.forward, c.left, c.sprint) != (prev.forward, prev.left, prev.sprint) {
            let _ = actions::drive(client, c.forward, c.left, c.sprint);
        }
        if c.jump != prev.jump {
            let _ = actions::guard(|| client.set_jumping(c.jump));
        }
        if c.sneak != prev.sneak {
            let _ = actions::guard(|| client.set_crouching(c.sneak));
        }
    }

    fn recenter(&self, ctx: &egui::Context, rect: Rect) {
        ctx.send_viewport_cmd(egui::ViewportCommand::CursorPosition(rect.center()));
    }

    // -----------------------------------------------------------------------
    // HUD
    // -----------------------------------------------------------------------

    #[allow(clippy::too_many_arguments)]
    fn hud(
        &mut self,
        ui: &Ui,
        painter: &egui::Painter,
        rect: Rect,
        s: f32,
        bot: &Arc<Bot>,
        pov: &Pov,
        settings: &ViewerSettings,
    ) {
        let ctx = ui.ctx();
        let view = &self.view;
        let center = rect.center();
        // crosshair
        if self.camera == CameraMode::FirstPerson && self.free_cam.is_none() {
            let len = 5.0 * s;
            for (a, b) in [
                (center - vec2(len, 0.0), center + vec2(len, 0.0)),
                (center - vec2(0.0, len), center + vec2(0.0, len)),
            ] {
                painter.line_segment(
                    [a, b],
                    Stroke::new(s.max(1.0) + 2.0, Color32::from_black_alpha(140)),
                );
                painter.line_segment(
                    [a, b],
                    Stroke::new(s.max(1.0), Color32::from_white_alpha(230)),
                );
            }
        }

        // hotbar
        let bar_w = 182.0 * s;
        let bar = Rect::from_min_size(
            pos2(center.x - bar_w / 2.0, rect.bottom() - 22.0 * s - 1.0),
            vec2(bar_w, 22.0 * s),
        );
        let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
        if let Some((tex, _)) = item_icons::sprite(ctx, "gui/sprites/hud/hotbar") {
            painter.image(tex, bar, uv, Color32::WHITE);
        } else {
            painter.rect_filled(bar, CornerRadius::same(2), Color32::from_black_alpha(140));
            for i in 0..9 {
                let r = Rect::from_min_size(
                    bar.min + vec2((1.0 + i as f32 * 20.0) * s, 1.0 * s),
                    vec2(20.0 * s, 20.0 * s),
                );
                painter.rect_stroke(
                    r,
                    CornerRadius::ZERO,
                    Stroke::new(1.0, Color32::from_gray(90)),
                    egui::StrokeKind::Inside,
                );
            }
        }
        let sel = view.selected_slot.min(8) as f32;
        let sel_rect = Rect::from_min_size(
            bar.min + vec2((-1.0 + sel * 20.0) * s, -s),
            vec2(24.0 * s, 23.0 * s),
        );
        if let Some((tex, _)) = item_icons::sprite(ctx, "gui/sprites/hud/hotbar_selection") {
            painter.image(tex, sel_rect, uv, Color32::WHITE);
        } else {
            painter.rect_stroke(
                sel_rect,
                CornerRadius::ZERO,
                Stroke::new(2.0 * s.min(2.0), Color32::WHITE),
                egui::StrokeKind::Inside,
            );
        }
        // with a container open its menu has the up-to-date inventory (the
        // player's rows come last: 27 main slots, then the hotbar)
        let open_hotbar = view
            .container
            .as_ref()
            .filter(|c| c.slots.len() >= c.container_slots + 36)
            .map(|c| &c.slots[c.container_slots + 27..c.container_slots + 36]);
        for i in 0..9 {
            let slot = match open_hotbar {
                Some(bar) => bar.get(i),
                None => view.inventory.get(36 + i),
            };
            if let Some(Some(item)) = slot {
                let r = Rect::from_min_size(
                    bar.min + vec2((3.0 + i as f32 * 20.0) * s, 3.0 * s),
                    vec2(16.0 * s, 16.0 * s),
                );
                widgets::draw_item(ctx, painter, r.expand(2.0 * s), item, 20.0 * s);
            }
        }
        // offhand
        if let Some(Some(item)) = view.inventory.get(45) {
            let r = Rect::from_min_size(
                pos2(bar.left() - 26.0 * s, bar.top() + 3.0 * s),
                vec2(16.0 * s, 16.0 * s),
            );
            painter.rect_filled(
                r.expand(3.0 * s),
                CornerRadius::same(2),
                Color32::from_black_alpha(120),
            );
            widgets::draw_item(ctx, painter, r.expand(2.0 * s), item, 20.0 * s);
        }

        let creative = view.gamemode.contains("Creative") || view.gamemode.contains("Spectator");
        if !creative {
            // experience bar
            let xp =
                Rect::from_min_size(pos2(bar.left(), bar.top() - 7.0 * s), vec2(bar_w, 5.0 * s));
            if let Some((tex, _)) =
                item_icons::sprite(ctx, "gui/sprites/hud/experience_bar_background")
            {
                painter.image(tex, xp, uv, Color32::WHITE);
                if let Some((p, _)) =
                    item_icons::sprite(ctx, "gui/sprites/hud/experience_bar_progress")
                {
                    let f = view.xp_progress.clamp(0.0, 1.0);
                    let mut r = xp;
                    r.set_width(xp.width() * f);
                    painter.image(
                        p,
                        r,
                        Rect::from_min_max(pos2(0.0, 0.0), pos2(f, 1.0)),
                        Color32::WHITE,
                    );
                }
            } else {
                painter.rect_filled(xp, CornerRadius::ZERO, Color32::from_black_alpha(160));
                let mut r = xp;
                r.set_width(xp.width() * view.xp_progress.clamp(0.0, 1.0));
                painter.rect_filled(r, CornerRadius::ZERO, theme::rgb(0x80FF20));
            }
            if view.xp_level > 0 {
                outlined_text(
                    painter,
                    pos2(center.x, xp.top() - 1.0 * s),
                    Align2::CENTER_BOTTOM,
                    &view.xp_level.to_string(),
                    9.0 * s,
                    theme::rgb(0x80FF20),
                );
            }
            // hearts and food
            let row_y = bar.top() - 17.0 * s;
            let hp = view.health.max(0.0).ceil() as i32;
            for i in 0..10 {
                let r = Rect::from_min_size(
                    pos2(bar.left() + i as f32 * 8.0 * s, row_y),
                    vec2(9.0 * s, 9.0 * s),
                );
                let full = hp >= (i + 1) * 2;
                let half = !full && hp == i * 2 + 1;
                draw_icon(
                    ctx,
                    painter,
                    r,
                    "gui/sprites/hud/heart/container",
                    None,
                    theme::rgb(0x330000),
                );
                if full {
                    draw_icon(
                        ctx,
                        painter,
                        r.shrink(0.0),
                        "gui/sprites/hud/heart/full",
                        None,
                        theme::rgb(0xFF1313),
                    );
                } else if half {
                    draw_icon(
                        ctx,
                        painter,
                        r,
                        "gui/sprites/hud/heart/half",
                        Some(0.5),
                        theme::rgb(0xFF1313),
                    );
                }
            }
            let food = view.food as i32;
            for i in 0..10 {
                let r = Rect::from_min_size(
                    pos2(bar.right() - (i as f32 + 1.0) * 8.0 * s - 1.0 * s, row_y),
                    vec2(9.0 * s, 9.0 * s),
                );
                let full = food >= (i + 1) * 2;
                let half = !full && food == i * 2 + 1;
                draw_icon(
                    ctx,
                    painter,
                    r,
                    "gui/sprites/hud/food_empty",
                    None,
                    theme::rgb(0x3A2410),
                );
                if full {
                    draw_icon(
                        ctx,
                        painter,
                        r,
                        "gui/sprites/hud/food_full",
                        None,
                        theme::rgb(0xC98A3C),
                    );
                } else if half {
                    draw_icon(
                        ctx,
                        painter,
                        r,
                        "gui/sprites/hud/food_half",
                        Some(0.5),
                        theme::rgb(0xC98A3C),
                    );
                }
            }
        }

        // action bar
        if let Some(text) = bot.action_bar() {
            outlined_text(
                painter,
                pos2(center.x, bar.top() - 34.0 * s),
                Align2::CENTER_BOTTOM,
                &text,
                9.0 * s,
                Color32::WHITE,
            );
        }
        // title / subtitle
        if let Some((title, subtitle, at)) = &self.title {
            let age = at.elapsed().as_secs_f32();
            if age < 4.5 {
                let alpha = if age > 3.5 {
                    (4.5 - age).clamp(0.0, 1.0)
                } else {
                    1.0
                };
                let c = Color32::from_white_alpha((alpha * 255.0) as u8);
                if !title.is_empty() {
                    outlined_text(
                        painter,
                        center - vec2(0.0, 30.0 * s),
                        Align2::CENTER_BOTTOM,
                        title,
                        22.0 * s,
                        c,
                    );
                }
                if !subtitle.is_empty() {
                    outlined_text(
                        painter,
                        center - vec2(0.0, 12.0 * s),
                        Align2::CENTER_BOTTOM,
                        subtitle,
                        10.0 * s,
                        c,
                    );
                }
            }
        }

        // chat (fades after 10 seconds unless the chat is open)
        if self.screen != Screen::Chat {
            let font = theme::prop((8.5 * s).max(11.0));
            let mut y = bar.top() - 44.0 * s;
            let width = (320.0 * s).min(rect.width() - 20.0);
            for (line, at) in self.chat_lines.iter().rev().take(10) {
                let age = at.elapsed().as_secs_f32();
                if age > 10.0 {
                    break;
                }
                let alpha = ((10.0 - age) / 1.0).clamp(0.0, 1.0);
                let mut job = egui::text::LayoutJob::default();
                widgets::append_styled_with(
                    &mut job,
                    line,
                    Color32::WHITE,
                    font.clone(),
                    mc_text_color,
                );
                job.wrap.max_width = width - 8.0;
                let galley = painter.layout_job(job);
                y -= galley.size().y + 2.0;
                let r = Rect::from_min_size(
                    pos2(rect.left() + 4.0, y - 1.0),
                    vec2(width, galley.size().y + 2.0),
                );
                painter.rect_filled(
                    r,
                    CornerRadius::ZERO,
                    Color32::from_black_alpha((alpha * 110.0) as u8),
                );
                painter.galley(
                    pos2(r.left() + 4.0, y),
                    galley,
                    Color32::WHITE.gamma_multiply(alpha),
                );
            }
        }

        // the sidebar scoreboard, then the player list (Tab) over it
        draw_sidebar(painter, rect, s, bot.account_id);
        if ui.input(|i| i.key_down(Key::Tab)) && self.captured {
            draw_tab_list(painter, rect, s, bot);
        }

        if self.show_debug {
            let lines = self.debug_lines(pov, settings);
            let font = theme::mono((7.5 * s).max(11.0));
            let mut y = rect.top() + 4.0;
            for l in lines {
                let galley = painter.layout_no_wrap(l, font.clone(), Color32::from_gray(224));
                let r =
                    Rect::from_min_size(pos2(rect.left() + 2.0, y), galley.size() + vec2(4.0, 1.0));
                painter.rect_filled(r, CornerRadius::ZERO, Color32::from_black_alpha(120));
                painter.galley(pos2(r.left() + 2.0, y), galley, Color32::WHITE);
                y += r.height() + 1.0;
            }
        }
    }

    fn debug_lines(&self, pov: &Pov, settings: &ViewerSettings) -> Vec<String> {
        let [x, y, z] = pov.feet;
        let bx = x.floor() as i32;
        let by = y.floor() as i32;
        let bz = z.floor() as i32;
        let yaw = pov.yaw.rem_euclid(360.0);
        let facing = match ((yaw + 45.0) / 90.0) as i32 % 4 {
            0 => "south (Towards positive Z)",
            1 => "west (Towards negative X)",
            2 => "north (Towards negative Z)",
            _ => "east (Towards positive X)",
        };
        let stats = self.scene.stats;
        let mut v = vec![
            format!(
                "Basalt {} ({}) {:.0} fps",
                crate::APP_VERSION,
                crate::MC_VERSION,
                self.fps()
            ),
            format!(
                "C: {}/{} meshed, {} drawn, {} pending",
                stats.meshed,
                stats.meshed,
                stats.drawn,
                stats.queued + stats.in_flight
            ),
            format!(
                "Render distance {} · {}",
                settings.render_distance,
                view::assets().with_state(|s| match s {
                    AssetState::Ready(a) => format!("textures: {}", a.source),
                    _ => "plain colors".into(),
                })
            ),
            String::new(),
            format!("XYZ: {x:.3} / {y:.5} / {z:.3}"),
            format!(
                "Block: {bx} {by} {bz}  [{} {} {}]",
                bx & 15,
                by & 15,
                bz & 15
            ),
            format!("Chunk: {} {} {}", bx >> 4, by >> 4, bz >> 4),
            format!("Facing: {facing} ({:.1} / {:.1})", pov.yaw, pov.pitch),
            format!("Dimension: {}", pov.dimension),
        ];
        if let Some(i) = self.sky_info {
            v.push(format!(
                "Time: {} (day {}) · rain {:.2} · thunder {:.2}",
                (i.day_time as i64).rem_euclid(24000),
                (i.day_time / 24000.0).floor() as i64,
                i.rain,
                i.thunder
            ));
        }
        if let Some(l) = self.light_here {
            let (sky, block) = (l >> 4, l & 15);
            v.push(format!(
                "Client Light: {} ({sky} sky, {block} block)",
                sky.max(block)
            ));
        }
        if let Some(HitResult::Block(b)) = &pov.hit
            && !b.miss
        {
            let name = pov
                .world
                .read()
                .get_block_state(b.block_pos)
                .map(|s| {
                    azalea::registry::builtin::BlockKind::from(s)
                        .to_str()
                        .to_owned()
                })
                .unwrap_or_default();
            v.push(String::new());
            v.push(format!(
                "Targeted block: {} {} {}",
                b.block_pos.x, b.block_pos.y, b.block_pos.z
            ));
            v.push(if name.contains(':') {
                name
            } else {
                format!("minecraft:{name}")
            });
        }
        v
    }

    // -----------------------------------------------------------------------
    // Screens
    // -----------------------------------------------------------------------

    /// The anvil's name box has an item to name (and takes the keys).
    fn anvil_editable(&self) -> bool {
        self.anvil
            .as_ref()
            .is_some_and(|(from, _)| !from.is_empty())
    }

    /// The anvil's name box: filled with the item's name when an item goes
    /// in, and every change is sent like vanilla's `onNameChanged`.
    fn anvil_box(&mut self, ui: &mut Ui, origin: Pos2, s: f32, bot: &Arc<Bot>) {
        let Some(client) = bot.client() else { return };
        let item = actions::guard(|| crate::bot::vanilla::anvil_item_name(&client))
            .ok()
            .flatten();
        let ctx = ui.ctx().clone();
        let field = Rect::from_min_size(origin + vec2(59.0, 20.0) * s, vec2(110.0, 16.0) * s);
        let sprite = if item.is_some() {
            "gui/sprites/container/anvil/text_field"
        } else {
            "gui/sprites/container/anvil/text_field_disabled"
        };
        if let Some((tex, _)) = item_icons::sprite(&ctx, sprite) {
            ui.painter().image(
                tex,
                field,
                Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                Color32::WHITE,
            );
        } else {
            ui.painter()
                .rect_filled(field, CornerRadius::ZERO, Color32::from_gray(20));
        }
        let Some(item) = item else {
            self.anvil = Some((String::new(), String::new()));
            return;
        };
        // a new item: the box shows its name (AnvilScreen.slotChanged)
        if self.anvil.as_ref().is_none_or(|(from, _)| *from != item) {
            self.anvil = Some((item.clone(), item.clone()));
        }
        let Some((_, text)) = &mut self.anvil else {
            return;
        };
        let before = text.clone();
        let r = Rect::from_min_size(origin + vec2(62.0, 24.0) * s, vec2(103.0, 12.0) * s);
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(r));
        let resp = child.add(
            egui::TextEdit::singleline(text)
                .id(egui::Id::new("pov_anvil_name"))
                .frame(false)
                .text_color(Color32::WHITE)
                .font(theme::prop(8.5 * s))
                .desired_width(r.width())
                .char_limit(50)
                .margin(egui::Margin::ZERO),
        );
        if !resp.has_focus() {
            resp.request_focus();
        }
        if *text != before {
            let t = text.clone();
            let _ = actions::guard(|| crate::bot::vanilla::anvil_set_text(&client, &t));
        }
    }

    /// "Done" on the sign screen: send the lines, back to playing.
    fn finish_sign(&mut self, client: &azalea::Client) {
        let lines = self.sign.take().map(|(_, l, _)| l);
        let _ = actions::guard(|| crate::bot::vanilla::finish_sign(client, lines));
        self.screen = Screen::None;
    }

    /// Vanilla's sign edit screen: the title, the sign with its 4 lines and
    /// a Done button. Lines are limited to the sign's width like in game.
    fn sign_screen(&mut self, ui: &mut Ui, rect: Rect, s: f32, bot: &Arc<Bot>) {
        let Some(client) = bot.client() else { return };
        let Some((_, mut lines, hanging)) = self.sign.clone() else {
            return;
        };
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, CornerRadius::ZERO, Color32::from_black_alpha(120));
        let top = rect.top() + (rect.height() / s / 4.0 - 40.0).max(8.0) * s;
        outlined_text(
            &painter,
            pos2(rect.center().x, top),
            Align2::CENTER_TOP,
            "Edit Sign Message",
            9.0 * s,
            Color32::WHITE,
        );
        // the sign board (wood) and, for standing signs, its post
        let board = Rect::from_center_size(
            pos2(rect.center().x, top + 70.0 * s),
            if hanging {
                vec2(72.0, 48.0)
            } else {
                vec2(104.0, 52.0)
            } * s,
        );
        let wood = Color32::from_rgb(0xB8, 0x94, 0x5F);
        let edge = Color32::from_rgb(0x6B, 0x51, 0x2E);
        if hanging {
            for x in [board.left() + 10.0 * s, board.right() - 10.0 * s] {
                painter.line_segment(
                    [pos2(x, board.top() - 14.0 * s), pos2(x, board.top())],
                    egui::Stroke::new(1.5 * s, Color32::from_gray(150)),
                );
            }
        } else {
            let post = Rect::from_min_size(
                pos2(board.center().x - 3.0 * s, board.bottom()),
                vec2(6.0, 24.0) * s,
            );
            painter.rect_filled(post, CornerRadius::ZERO, edge);
        }
        painter.rect_filled(board, CornerRadius::ZERO, wood);
        painter.rect_stroke(
            board,
            CornerRadius::ZERO,
            egui::Stroke::new(2.0 * s, edge),
            egui::StrokeKind::Inside,
        );
        let max_width = if hanging { 60.0 } else { 90.0 };
        let line_h = 10.0 * s;
        let first_y = board.center().y - line_h * 2.0;
        let mut changed = false;
        let mut done = false;
        let (enter_or_down, up) = ui.input(|i| {
            (
                i.key_pressed(Key::Enter) || i.key_pressed(Key::ArrowDown),
                i.key_pressed(Key::ArrowUp),
            )
        });
        let focus_id = |n: usize| egui::Id::new(("pov_sign_line", n));
        let focused = (0..4).find(|&n| ui.memory(|m| m.has_focus(focus_id(n))));
        for (n, line) in lines.iter_mut().enumerate() {
            let r = Rect::from_min_size(
                pos2(board.left() + 4.0 * s, first_y + n as f32 * line_h),
                vec2(board.width() - 8.0 * s, line_h),
            );
            let mut child = ui.new_child(egui::UiBuilder::new().max_rect(r));
            let before = line.clone();
            let resp = child.add(
                egui::TextEdit::singleline(line)
                    .id(focus_id(n))
                    .frame(false)
                    .horizontal_align(egui::Align::Center)
                    .text_color(Color32::BLACK)
                    .font(theme::prop(8.5 * s))
                    .desired_width(r.width())
                    .margin(egui::Margin::ZERO),
            );
            // like TextFieldHelper: refuse what doesn't fit on the sign
            if crate::bot::vanilla::mc_text_width(line) > max_width {
                *line = before.clone();
            }
            if *line != before {
                changed = true;
            }
            if resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Escape)) {
                done = true;
            }
        }
        // the first line has the cursor when the screen opens
        if focused.is_none() {
            ui.memory_mut(|m| m.request_focus(focus_id(0)));
        } else if let Some(n) = focused {
            let next = if enter_or_down {
                Some((n + 1) % 4)
            } else if up {
                Some((n + 3) % 4)
            } else {
                None
            };
            if let Some(next) = next {
                ui.memory_mut(|m| m.request_focus(focus_id(next)));
            }
        }
        if changed {
            let _ = actions::guard(|| crate::bot::vanilla::set_sign_lines(&client, lines.clone()));
            if let Some((_, l, _)) = &mut self.sign {
                *l = lines.clone();
            }
        }
        let button = Rect::from_center_size(
            pos2(rect.center().x, board.bottom() + 52.0 * s),
            vec2(200.0, 20.0) * s,
        );
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(button));
        if child
            .add_sized(
                button.size(),
                egui::Button::new(RichText::new("Done").size(9.0 * s)),
            )
            .clicked()
        {
            done = true;
        }
        if done {
            self.finish_sign(&client);
        }
    }

    fn chat_screen(&mut self, ui: &mut Ui, rect: Rect, s: f32, bot: &Arc<Bot>) {
        let painter = ui.painter_at(rect);
        // history where the chat normally is (above the hotbar), input at
        // the bottom, like vanilla
        let font = theme::prop((8.5 * s).max(11.0));
        let width = (320.0 * s).min(rect.width() - 20.0);
        let mut y = (rect.bottom() - 22.0 * s - 1.0 - 44.0 * s).min(rect.bottom() - 34.0);
        for (line, _) in self.chat_lines.iter().rev().take(20) {
            let mut job = egui::text::LayoutJob::default();
            widgets::append_styled_with(
                &mut job,
                line,
                Color32::WHITE,
                font.clone(),
                mc_text_color,
            );
            job.wrap.max_width = width - 8.0;
            let galley = painter.layout_job(job);
            y -= galley.size().y + 2.0;
            if y < rect.top() {
                break;
            }
            let r = Rect::from_min_size(
                pos2(rect.left() + 4.0, y - 1.0),
                vec2(width, galley.size().y + 2.0),
            );
            painter.rect_filled(r, CornerRadius::ZERO, Color32::from_black_alpha(110));
            painter.galley(pos2(r.left() + 4.0, y), galley, Color32::WHITE);
        }
        let input_rect = Rect::from_min_max(
            pos2(rect.left() + 4.0, rect.bottom() - 28.0),
            pos2(rect.right() - 4.0, rect.bottom() - 4.0),
        );
        painter.rect_filled(
            input_rect,
            CornerRadius::ZERO,
            Color32::from_black_alpha(160),
        );
        let id = egui::Id::new("pov_chat_input");
        let mut child =
            ui.new_child(egui::UiBuilder::new().max_rect(input_rect.shrink2(vec2(4.0, 3.0))));
        let edit = egui::TextEdit::singleline(&mut self.chat_input)
            .id(id)
            .frame(false)
            .text_color(Color32::WHITE)
            .font(theme::prop(14.0))
            .desired_width(input_rect.width() - 8.0)
            .char_limit(256)
            .hint_text("Chat, /command or .command");
        let resp = child.add(edit);
        resp.request_focus();
        let (enter, up, down) = child.input(|i| {
            (
                i.key_pressed(Key::Enter),
                i.key_pressed(Key::ArrowUp),
                i.key_pressed(Key::ArrowDown),
            )
        });
        if up && !self.chat_history.is_empty() {
            let pos = self
                .chat_history_pos
                .map(|p| p.saturating_sub(1))
                .unwrap_or(self.chat_history.len() - 1);
            self.chat_history_pos = Some(pos);
            self.chat_input = self.chat_history[pos].clone();
        }
        if down && let Some(p) = self.chat_history_pos {
            if p + 1 < self.chat_history.len() {
                self.chat_history_pos = Some(p + 1);
                self.chat_input = self.chat_history[p + 1].clone();
            } else {
                self.chat_history_pos = None;
                self.chat_input.clear();
            }
        }
        if enter {
            let line = self.chat_input.trim().to_owned();
            if !line.is_empty() {
                bot.submit_line(&line);
                if self.chat_history.last() != Some(&line) {
                    self.chat_history.push(line);
                }
            }
            self.chat_input.clear();
            self.chat_history_pos = None;
            self.screen = Screen::None;
        }
    }

    /// Draw and drive a Basalt screen (stats, a confirmation...) over the
    /// view. Keyboard and clicks both go through [`crate::screens`], so the
    /// behaviour is the same here as in the console.
    fn custom_screen(&mut self, ui: &mut Ui, rect: Rect, s: f32, bot: &Arc<Bot>) {
        use crate::screens::{self, Input, Line, Tone};

        ui.painter_at(rect)
            .rect_filled(rect, CornerRadius::ZERO, Color32::from_black_alpha(160));

        // keyboard → screen inputs
        let keys: Vec<Input> = ui.input(|i| {
            i.events
                .iter()
                .filter_map(|e| match e {
                    Event::Key {
                        key,
                        pressed: true,
                        modifiers,
                        ..
                    } => match key {
                        Key::Escape => Some(Input::Escape),
                        Key::Enter | Key::Space => Some(Input::Activate),
                        Key::Tab if modifiers.shift => Some(Input::Prev),
                        Key::Tab | Key::ArrowDown | Key::ArrowRight => Some(Input::Next),
                        Key::ArrowUp | Key::ArrowLeft => Some(Input::Prev),
                        k => key_letter(*k).map(Input::Key),
                    },
                    _ => None,
                })
                .collect()
        });
        for input in keys {
            screens::handle(bot, input);
            if bot.screens.lock().is_empty() {
                return;
            }
        }

        let Some(top) = bot.screens.lock().top().cloned() else {
            return;
        };
        let spec = &top.spec;

        let width = (rect.width() * 0.62).clamp(260.0, 440.0);
        let height = (rect.height() * 0.86).min(560.0);
        let panel = Rect::from_center_size(rect.center(), vec2(width, height));
        let painter = ui.painter_at(panel.expand(2.0));
        painter.rect_filled(panel, theme::r_card(), theme::bg1());
        painter.rect_stroke(
            panel,
            theme::r_card(),
            Stroke::new(1.0, theme::border()),
            egui::StrokeKind::Inside,
        );
        // a colored strip at the top
        painter.rect_filled(
            Rect::from_min_size(panel.min, vec2(panel.width(), 3.0)),
            CornerRadius::ZERO,
            theme::accent(),
        );

        let pad = 16.0;
        let mut child = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(panel.shrink(pad))
                .layout(egui::Layout::top_down(egui::Align::Min)),
        );
        child.spacing_mut().item_spacing.y = 5.0;
        child.add(egui::Label::new(RichText::new(&spec.title).size(17.0 * (s / 2.0).clamp(0.9, 1.4)).strong().color(theme::text())).wrap());
        child.add_space(2.0);

        let buttons_h = if spec.buttons.is_empty() { 0.0 } else { 40.0 };
        let body_h = (panel.height() - pad * 2.0 - 26.0 - buttons_h).max(40.0);
        egui::ScrollArea::vertical()
            .max_height(body_h)
            .auto_shrink([false, false])
            .show(&mut child, |ui| {
                ui.set_width(ui.available_width());
                for line in &spec.lines {
                    match line {
                        Line::Heading(h) => {
                            ui.add_space(4.0);
                            ui.label(
                                RichText::new(h.to_uppercase())
                                    .size(11.0)
                                    .strong()
                                    .color(theme::text_faint()),
                            );
                        }
                        Line::Stat { label, value } => {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(label).color(theme::text_dim()));
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(value).color(theme::text()).strong(),
                                            )
                                            .wrap(),
                                        );
                                    },
                                );
                            });
                        }
                        Line::Text(t) => {
                            ui.add(egui::Label::new(RichText::new(t).color(theme::text())).wrap());
                        }
                        Line::Gap => {
                            ui.add_space(6.0);
                        }
                    }
                }
            });

        // buttons, pinned at the bottom
        if !spec.buttons.is_empty() {
            let row = Rect::from_min_max(
                pos2(panel.left() + pad, panel.bottom() - pad - 30.0),
                pos2(panel.right() - pad, panel.bottom() - pad),
            );
            let mut brow = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(row)
                    .layout(egui::Layout::right_to_left(egui::Align::Center)),
            );
            // draw right-to-left so the first (primary/close) button is rightmost
            let mut clicked = None;
            for (i, button) in spec.buttons.iter().enumerate().rev() {
                let selected = i == top.selected;
                let (fill, stroke, text_color) = match button.tone {
                    Tone::Danger => (
                        theme::tint(theme::error(), if selected { 60 } else { 32 }),
                        theme::error(),
                        theme::error(),
                    ),
                    Tone::Primary => (theme::accent(), theme::accent(), Color32::WHITE),
                    Tone::Normal => (
                        if selected { theme::bg3() } else { theme::bg2() },
                        theme::border(),
                        theme::text(),
                    ),
                };
                let widget = egui::Button::new(RichText::new(&button.label).color(text_color))
                    .fill(fill)
                    .stroke(Stroke::new(if selected { 2.0 } else { 1.0 }, stroke))
                    .min_size(vec2(72.0, 28.0));
                let resp = brow.add(widget);
                if resp.clicked() {
                    clicked = Some(i);
                }
                brow.add_space(6.0);
            }
            if let Some(i) = clicked {
                screens::handle(bot, Input::Click(i));
            }
        }
    }

    fn inventory_screen(&mut self, ui: &mut Ui, rect: Rect, s: f32, bot: &Arc<Bot>) {
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, CornerRadius::ZERO, Color32::from_black_alpha(110));
        let view = self.view.clone();
        let (layout, slots, title) = match (&self.screen, &view.container) {
            (Screen::Container, Some(c)) => (
                layout_for(&c.kind, c.container_slots),
                c.slots.clone(),
                c.title.to_plain(),
            ),
            _ => (inventory_layout(), view.inventory.clone(), String::new()),
        };
        let size = vec2(layout.width, layout.height) * s;
        let origin = (rect.center() - size / 2.0).round();
        let gui = Rect::from_min_size(origin, size);
        let ctx = ui.ctx().clone();
        // background
        let mut drew_texture = false;
        for part in &layout.parts {
            if let Some((tex, px)) = item_icons::sprite(&ctx, part.texture) {
                let (tw, th) = (px[0] as f32, px[1] as f32);
                let uv = Rect::from_min_size(
                    pos2(part.src.0 / tw, part.src.1 / th),
                    vec2(part.src.2 / tw, part.src.3 / th),
                );
                let dst = Rect::from_min_size(
                    origin + vec2(part.dst.0, part.dst.1) * s,
                    vec2(part.src.2, part.src.3) * s,
                );
                painter.image(tex, dst, uv, Color32::WHITE);
                drew_texture = true;
            }
        }
        if !drew_texture {
            mc_panel(&painter, gui, s);
        }
        if self.screen == Screen::Inventory {
            // the player, where vanilla renders the player model
            let me = bot.username();
            let uuid = view.players.iter().find(|p| p.name == me).map(|p| p.uuid);
            let (skin, slim) = default_skin(uuid.unwrap_or_default());
            let figure = Rect::from_min_size(origin + vec2(34.5, 11.0) * s, vec2(32.0, 64.0) * s);
            draw_player_figure(&ctx, &painter, figure, &skin, slim);
        }
        let is_anvil = self.screen == Screen::Container
            && view
                .container
                .as_ref()
                .is_some_and(|c| c.kind.trim_start_matches("minecraft:") == "anvil");
        if is_anvil {
            self.anvil_box(ui, origin, s, bot);
        } else {
            self.anvil = None;
        }
        // labels
        let label_color = theme::rgb(0x404040);
        if !title.is_empty() {
            let title_x = if is_anvil { 60.0 } else { 8.0 };
            painter.text(
                origin + vec2(title_x, 6.0) * s,
                Align2::LEFT_TOP,
                &title,
                theme::prop(8.0 * s),
                label_color,
            );
        }
        if let Some(y) = layout.inventory_label {
            painter.text(
                origin + vec2(8.0, y) * s,
                Align2::LEFT_TOP,
                "Inventory",
                theme::prop(8.0 * s),
                label_color,
            );
        }
        // slots
        let pointer = ui.input(|i| i.pointer.hover_pos());
        let mut hovered = None;
        for sp in &layout.slots {
            let r = Rect::from_min_size(origin + vec2(sp.x, sp.y) * s, vec2(16.0, 16.0) * s);
            if !drew_texture {
                mc_slot(&painter, r.expand(s), s);
            }
            if let Some(Some(item)) = slots.get(sp.slot) {
                widgets::draw_item(&ctx, &painter, r.expand(2.0 * s), item, 20.0 * s);
            }
            if pointer.is_some_and(|p| r.expand(s).contains(p)) {
                hovered = Some(sp.slot);
                painter.rect_filled(r, CornerRadius::ZERO, Color32::from_white_alpha(70));
            }
        }
        self.hover_slot = hovered;
        // carried item follows the mouse
        if let (Some(item), Some(p)) = (&view.carried, pointer) {
            let r = Rect::from_center_size(p, vec2(16.0, 16.0) * s);
            widgets::draw_item(&ctx, &painter, r.expand(2.0 * s), item, 20.0 * s);
        } else if let (Some(slot), Some(p)) = (hovered, pointer)
            && let Some(Some(item)) = slots.get(slot)
        {
            egui::Tooltip::always_open(
                ui.ctx().clone(),
                ui.layer_id(),
                egui::Id::new("pov_tooltip"),
                egui::PopupAnchor::Position(p + vec2(12.0, -8.0)),
            )
            .show(|ui| widgets::item_tooltip(ui, item, ""));
        }

        // clicks (not in the frame the screen opened: that key press was E)
        if ui.ctx().cumulative_pass_nr() == self.screen_opened {
            return;
        }
        let Some(client) = bot.client() else { return };
        let (primary, secondary, middle, shift, keys) = ui.input(|i| {
            (
                i.pointer.button_pressed(egui::PointerButton::Primary),
                i.pointer.button_pressed(egui::PointerButton::Secondary),
                i.pointer.button_pressed(egui::PointerButton::Middle),
                i.modifiers.shift,
                i.events
                    .iter()
                    .filter_map(|e| match e {
                        Event::Key {
                            key,
                            pressed: true,
                            modifiers,
                            ..
                        } => Some((*key, *modifiers)),
                        _ => None,
                    })
                    .collect::<Vec<_>>(),
            )
        });
        let inside = pointer.is_some_and(|p| gui.contains(p));
        let typing_name = self.anvil_editable();
        let mut click = |mode: ClickMode, slot: usize| {
            if let Err(e) = actions::click(&client, slot, mode) {
                tracing::debug!("click failed: {e:#}");
            }
            self.view_at = None;
        };
        if let Some(slot) = hovered {
            if primary {
                let double = self
                    .last_click
                    .is_some_and(|(s2, t)| s2 == slot && t.elapsed() < Duration::from_millis(250));
                if double && view.carried.is_some() {
                    click(ClickMode::Double, slot);
                } else if shift {
                    click(ClickMode::Shift, slot);
                } else {
                    click(ClickMode::Left, slot);
                }
                self.last_click = Some((slot, Instant::now()));
            } else if secondary {
                click(ClickMode::Right, slot);
            } else if middle {
                click(ClickMode::Middle, slot);
            }
            // (keys type into the anvil's name box instead)
            let keys = if typing_name {
                Vec::new()
            } else {
                keys.clone()
            };
            for (key, mods) in &keys {
                if let Some(n) = hotbar_key(*key) {
                    click(ClickMode::Swap(n), slot);
                } else if *key == Key::F {
                    click(ClickMode::Swap(40), slot);
                } else if *key == Key::Q {
                    click(
                        if mods.ctrl {
                            ClickMode::DropAll
                        } else {
                            ClickMode::Drop
                        },
                        slot,
                    );
                }
            }
        } else if (primary || secondary) && !inside && view.carried.is_some() {
            let _ = actions::drop_cursor(&client);
            self.view_at = None;
        }
        // in an anvil the keys type into the name box (Esc still closes)
        if keys.iter().any(|(k, _)| *k == Key::E) && !self.anvil_editable() {
            if self.screen == Screen::Container {
                let _ = actions::close_container(&client);
            } else {
                let _ = actions::close_screen(&client, 0);
            }
            self.screen = Screen::None;
        }
    }

    fn asset_banner(&mut self, ui: &mut Ui, rect: Rect, app: &AppCtx, settings: &ViewerSettings) {
        if settings.textures != TextureSource::Minecraft {
            return;
        }
        enum Show {
            Nothing,
            Busy(String, Option<f32>),
            NotFound,
            Failed(String),
        }
        let show = view::assets().with_state(|s| match s {
            AssetState::Ready(_) | AssetState::Idle => Show::Nothing,
            AssetState::Loading(msg) => Show::Busy(msg.clone(), None),
            AssetState::Downloading(p) => {
                Show::Busy("Downloading Minecraft from Mojang".into(), p.fraction())
            }
            AssetState::NotFound => Show::NotFound,
            AssetState::Failed(e) => Show::Failed(e.clone()),
        });
        let (text, buttons) = match show {
            Show::Nothing => return,
            Show::Busy(msg, frac) => {
                let pct = frac
                    .map(|f| format!(" · {:.0}%", f * 100.0))
                    .unwrap_or_default();
                (format!("{msg}{pct}…"), false)
            }
            Show::NotFound => (
                "No Minecraft 1.21 install found for textures. Showing plain colors.".to_owned(),
                true,
            ),
            Show::Failed(e) => (format!("Couldn't load textures: {e}"), true),
        };
        let area = Rect::from_min_size(
            rect.left_top() + vec2(10.0, 44.0),
            vec2((rect.width() - 20.0).min(460.0), 0.0),
        );
        let mut child = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(Rect::from_min_size(area.min, vec2(area.width(), 200.0))),
        );
        egui::Frame::new()
            .fill(theme::bg2().gamma_multiply(0.96))
            .stroke(Stroke::new(1.0, theme::border()))
            .corner_radius(theme::r_card())
            .inner_margin(egui::Margin::same(10))
            .show(&mut child, |ui| {
                ui.horizontal_wrapped(|ui| {
                    if !buttons {
                        ui.add(egui::Spinner::new().size(14.0));
                    }
                    ui.label(RichText::new(text).color(theme::text()).size(12.5));
                });
                if buttons {
                    ui.horizontal_wrapped(|ui| {
                        if widgets::primary_button(ui, &format!("{}  Download from Mojang (31 MB)", icons::DOWNLOAD_SIMPLE)).clicked() {
                            view::assets().download(app.store.paths.data_dir.clone());
                        }
                        if ui.button("Use plain colors").clicked() {
                            app.store.update(|c| c.settings.viewer.textures = TextureSource::Colors);
                        }
                    });
                    widgets::hint(ui, "The official client jar is downloaded from Mojang's servers into the data folder. You can also pick a client .jar in Settings → 3D view.");
                }
            });
    }
}

/// The letter a key types, for a screen's keyboard shortcuts (a single
/// letter like `A`; not `F1`, `Enter`, ...).
fn key_letter(k: Key) -> Option<char> {
    let name = k.name();
    let mut chars = name.chars();
    match (chars.next(), chars.next()) {
        (Some(c), None) if c.is_ascii_alphabetic() => Some(c.to_ascii_lowercase()),
        _ => None,
    }
}

fn hotbar_key(k: Key) -> Option<u8> {
    Some(match k {
        Key::Num1 => 0,
        Key::Num2 => 1,
        Key::Num3 => 2,
        Key::Num4 => 3,
        Key::Num5 => 4,
        Key::Num6 => 5,
        Key::Num7 => 6,
        Key::Num8 => 7,
        Key::Num9 => 8,
        _ => return None,
    })
}

fn read_pov(bot: &Arc<Bot>) -> Option<Pov> {
    let client = bot.client()?;
    actions::guard(|| {
        let ecs = client.ecs.read();
        let e = client.entity;
        let pos = ecs.get::<Position>(e)?;
        let look = ecs.get::<LookDirection>(e)?;
        let world = ecs.get::<WorldHolder>(e)?.shared.clone();
        let dimension = ecs.get::<WorldName>(e)?.0.to_string();
        let dims = ecs.get::<EntityDimensions>(e);
        let crouching = ecs.get::<Crouching>(e).is_some_and(|c| **c);
        let eye = dims.map(|d| d.eye_height).unwrap_or(1.62);
        let eye = if crouching { eye.min(1.27) } else { eye };
        let hit = ecs.get::<HitResultComponent>(e).map(|h| (**h).clone());
        // breaking with the attack key, or a script's mining
        let mining = ecs
            .get::<crate::bot::vanilla::AttackKey>(e)
            .and_then(|k| k.breaking())
            .or_else(|| {
                ecs.get::<azalea::mining::Mining>(e)
                    .map(|m| m.pos)
                    .zip(ecs.get::<azalea::mining::MineProgress>(e).map(|p| p.0))
            });
        Some(Pov {
            feet: [pos.x, pos.y, pos.z],
            eye_height: eye,
            yaw: look.y_rot(),
            pitch: look.x_rot(),
            world,
            dimension,
            hit,
            mining,
        })
    })
    .ok()
    .flatten()
}

/// The fluid the camera is inside (for underwater fog).
fn eye_block_fluid(world: &Arc<RwLock<azalea::world::World>>, cam: [f64; 3]) -> Option<bool> {
    let pos = azalea::BlockPos::new(
        cam[0].floor() as i32,
        cam[1].floor() as i32,
        cam[2].floor() as i32,
    );
    let state = world.read().get_block_state(pos)?;
    let f = azalea::block::fluid_state::FluidState::from(state);
    match f.kind {
        azalea::block::fluid_state::FluidKind::Water => Some(false),
        azalea::block::fluid_state::FluidKind::Lava => Some(true),
        azalea::block::fluid_state::FluidKind::Empty => None,
    }
}

fn project(view_proj: Mat4, rel: [f32; 3], rect: Rect) -> Option<Pos2> {
    let p = view_proj * glam::Vec4::new(rel[0], rel[1], rel[2], 1.0);
    if p.w <= 0.01 {
        return None;
    }
    let ndc = p.truncate() / p.w;
    if ndc.z > 1.0 {
        return None;
    }
    Some(pos2(
        rect.left() + (ndc.x * 0.5 + 0.5) * rect.width(),
        rect.top() + (1.0 - (ndc.y * 0.5 + 0.5)) * rect.height(),
    ))
}

fn draw_name_tags(painter: &egui::Painter, tags: &[NameTag], view_proj: Mat4, rect: Rect) {
    for t in tags {
        let dist = (t.pos[0] * t.pos[0] + t.pos[1] * t.pos[1] + t.pos[2] * t.pos[2]).sqrt();
        if dist > 64.0 {
            continue;
        }
        let Some(p) = project(view_proj, t.pos, rect) else {
            continue;
        };
        let size = (18.0 / (dist / 6.0).max(1.0)).clamp(10.0, 16.0);
        let galley = painter.layout_no_wrap(t.text.clone(), theme::prop(size), Color32::WHITE);
        let r = Rect::from_center_size(p, galley.size() + vec2(8.0, 2.0));
        painter.rect_filled(r, CornerRadius::ZERO, Color32::from_black_alpha(90));
        painter.galley(r.min + vec2(4.0, 1.0), galley, Color32::WHITE);
    }
}

fn draw_block_outline(
    painter: &egui::Painter,
    pov: &Pov,
    camera: [f64; 3],
    view_proj: Mat4,
    rect: Rect,
    table: &BlockTable,
) {
    let Some(HitResult::Block(b)) = &pov.hit else {
        return;
    };
    if b.miss {
        return;
    }
    let p = b.block_pos;
    let world = pov.world.read();
    let Some(state) = world.get_block_state(p) else {
        return;
    };
    let shape = {
        use azalea::physics::collision::BlockWithShape;
        state.outline_shape().to_aabbs()
    };
    // a face hidden behind a solid neighbor isn't outlined (vanilla draws
    // the outline with depth testing, which hides those edges)
    let neighbor_hides = |axis: usize, positive: bool| {
        let mut o = [0i32; 3];
        o[axis] = if positive { 1 } else { -1 };
        world
            .get_block_state(azalea::BlockPos::new(p.x + o[0], p.y + o[1], p.z + o[2]))
            .is_some_and(|s| table.get_id(s.id()).occludes)
    };
    let progress = pov.mining.filter(|(mp, _)| *mp == p).map(|(_, f)| f);
    let color = match progress {
        Some(f) => Color32::from_rgba_unmultiplied(255, (255.0 * (1.0 - f)) as u8, 60, 230),
        None => Color32::from_black_alpha(170),
    };
    const GROW: f64 = 0.002;
    for aabb in shape {
        let lo = [aabb.min.x, aabb.min.y, aabb.min.z];
        let hi = [aabb.max.x, aabb.max.y, aabb.max.z];
        let base = [p.x as f64, p.y as f64, p.z as f64];
        let min = [0, 1, 2].map(|i| base[i] + lo[i] - GROW);
        let max = [0, 1, 2].map(|i| base[i] + hi[i] + GROW);
        // visible[axis * 2 + positive]
        let mut visible = [false; 6];
        for axis in 0..3 {
            for positive in [false, true] {
                let facing = if positive {
                    camera[axis] > max[axis]
                } else {
                    camera[axis] < min[axis]
                };
                let on_boundary = if positive {
                    hi[axis] >= 1.0 - 1e-6
                } else {
                    lo[axis] <= 1e-6
                };
                visible[axis * 2 + positive as usize] =
                    facing && !(on_boundary && neighbor_hides(axis, positive));
            }
        }
        let corner = |i: usize| {
            [0, 1, 2].map(|axis| {
                let v = if i & (1 << axis) == 0 {
                    min[axis]
                } else {
                    max[axis]
                };
                (v - camera[axis]) as f32
            })
        };
        for a in 0..8usize {
            for axis in 0..3 {
                if a & (1 << axis) != 0 {
                    continue;
                }
                let b = a | (1 << axis);
                // the two faces that share this edge
                let shown = (0..3)
                    .filter(|&j| j != axis)
                    .any(|j| visible[j * 2 + ((a >> j) & 1)]);
                if !shown {
                    continue;
                }
                if let (Some(pa), Some(pb)) = (
                    project(view_proj, corner(a), rect),
                    project(view_proj, corner(b), rect),
                ) {
                    painter.line_segment([pa, pb], Stroke::new(2.0, color));
                }
            }
        }
    }
}

/// The default skin the vanilla client gives a player without a custom
/// one (picked by the UUID's Java hash code).
fn default_skin(uuid: uuid::Uuid) -> (String, bool) {
    use crate::view::entity_models::{SKINS, default_skin_index};
    let i = default_skin_index(uuid);
    let slim = i < 9;
    let dir = if slim { "slim" } else { "wide" };
    (format!("entity/player/{dir}/{}", SKINS[i % 9]), slim)
}

/// A flat front view of a player skin (16×32 skin pixels scaled into `r`).
fn draw_player_figure(
    ctx: &egui::Context,
    painter: &egui::Painter,
    r: Rect,
    skin: &str,
    slim: bool,
) {
    let Some((tex, size)) = item_icons::sprite(ctx, skin)
        .or_else(|| item_icons::sprite(ctx, "entity/player/wide/steve"))
    else {
        return;
    };
    let (tw, th) = (size[0] as f32, size[1] as f32);
    let px = r.width() / 16.0;
    let arm = if slim { 3.0 } else { 4.0 };
    // (skin x, y, w, h) → (figure x, y)
    let mut parts: Vec<([f32; 4], [f32; 2])> = vec![
        ([8.0, 8.0, 8.0, 8.0], [4.0, 0.0]),          // head
        ([20.0, 20.0, 8.0, 12.0], [4.0, 8.0]),       // body
        ([44.0, 20.0, arm, 12.0], [4.0 - arm, 8.0]), // right arm
        ([4.0, 20.0, 4.0, 12.0], [4.0, 20.0]),       // right leg
    ];
    let modern = th >= 64.0;
    if modern {
        parts.push(([36.0, 52.0, arm, 12.0], [12.0, 8.0])); // left arm
        parts.push(([20.0, 52.0, 4.0, 12.0], [8.0, 20.0])); // left leg
        // second layer
        parts.push(([40.0, 8.0, 8.0, 8.0], [4.0, 0.0]));
        parts.push(([20.0, 36.0, 8.0, 12.0], [4.0, 8.0]));
        parts.push(([44.0, 36.0, arm, 12.0], [4.0 - arm, 8.0]));
        parts.push(([52.0, 52.0, arm, 12.0], [12.0, 8.0]));
        parts.push(([4.0, 36.0, 4.0, 12.0], [4.0, 20.0]));
        parts.push(([4.0, 52.0, 4.0, 12.0], [8.0, 20.0]));
    } else {
        // old 64×32 skins mirror the right limbs
        parts.push(([44.0 + arm, 20.0, -arm, 12.0], [12.0, 8.0]));
        parts.push(([8.0, 20.0, -4.0, 12.0], [8.0, 20.0]));
        parts.push(([40.0, 8.0, 8.0, 8.0], [4.0, 0.0]));
    }
    for ([sx, sy, sw, sh], [fx, fy]) in parts {
        let uv = Rect::from_min_max(pos2(sx / tw, sy / th), pos2((sx + sw) / tw, (sy + sh) / th));
        let dst = Rect::from_min_size(r.min + vec2(fx, fy) * px, vec2(sw.abs(), sh) * px);
        painter.image(tex, dst, uv, Color32::WHITE);
    }
}

fn widgets_overlay_message(painter: &egui::Painter, rect: Rect, msg: &str) {
    painter.rect_filled(rect, CornerRadius::ZERO, Color32::from_black_alpha(200));
    painter.text(
        rect.center(),
        Align2::CENTER_CENTER,
        msg,
        theme::prop(14.0),
        Color32::WHITE,
    );
}

fn outlined_text(
    painter: &egui::Painter,
    pos: Pos2,
    align: Align2,
    text: &str,
    size: f32,
    color: Color32,
) {
    let font = theme::prop(size.max(10.0));
    for d in [
        vec2(1.0, 0.0),
        vec2(-1.0, 0.0),
        vec2(0.0, 1.0),
        vec2(0.0, -1.0),
    ] {
        painter.text(
            pos + d,
            align,
            text,
            font.clone(),
            Color32::from_black_alpha((color.a() as f32 * 0.9) as u8),
        );
    }
    painter.text(pos, align, text, font, color);
}

/// Draw a HUD sprite, or a simple colored stand-in without textures.
fn draw_icon(
    ctx: &egui::Context,
    painter: &egui::Painter,
    r: Rect,
    sprite: &str,
    half: Option<f32>,
    fallback: Color32,
) {
    if let Some((tex, _)) = item_icons::sprite(ctx, sprite) {
        painter.image(
            tex,
            r,
            Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
            Color32::WHITE,
        );
    } else {
        let mut rr = r.shrink(1.0);
        if let Some(f) = half {
            rr.set_width(rr.width() * f);
        }
        painter.rect_filled(rr, CornerRadius::same(2), fallback);
    }
}

/// A rectangle in GUI pixels (like the game's `fill`).
#[allow(clippy::too_many_arguments)]
fn gui_fill(
    painter: &egui::Painter,
    rect: Rect,
    s: f32,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    color: Color32,
) {
    let r = Rect::from_min_max(
        rect.min + vec2(x0 * s, y0 * s),
        rect.min + vec2(x1 * s, y1 * s),
    );
    painter.rect_filled(r, CornerRadius::ZERO, color);
}

/// DonutSMP's sidebar icons come from its resource pack (private-use
/// characters Basalt can't draw); put the same symbols in their place.
fn sidebar_icon(label: &str) -> Option<(&'static str, u32)> {
    Some(match label {
        "Money" => ("$", 0x55FF55),
        "Shards" => ("★", 0xA503FC),
        "Kills" => ("🗡", 0xFF2A2A),
        "Deaths" => ("☠", 0xFC7703),
        "Playtime" => ("⌚", 0xFFE600),
        "Keyall" => ("⌛", 0x00A6FF),
        _ => return None,
    })
}

fn with_icon(name: &StyledText, label: Option<&str>) -> StyledText {
    let starts_with_icon = name
        .to_plain()
        .trim_start()
        .chars()
        .next()
        .is_some_and(mc_text::is_private_use);
    let Some((icon, color)) = label.and_then(sidebar_icon).filter(|_| starts_with_icon) else {
        return name.clone();
    };
    let mut out = StyledText::default();
    let mut replaced = false;
    for span in &name.spans {
        if replaced {
            out.push(span.clone());
            continue;
        }
        let mut rest = String::new();
        for c in span.text.chars() {
            if !replaced && mc_text::is_private_use(c) {
                out.push(crate::chat::Span::plain(icon, color));
                replaced = true;
            } else {
                rest.push(c);
            }
        }
        let mut s = span.clone();
        s.text = rest;
        out.push(s);
    }
    out
}

/// `Gui.displayScoreboardSidebar`: the sidebar on the right, half way down.
fn draw_sidebar(painter: &egui::Painter, rect: Rect, s: f32, account: uuid::Uuid) {
    let Some(sidebar) = crate::scoreboard::sidebar(account) else {
        return;
    };
    let ctx = painter.ctx().clone();
    let labels = crate::donut::sidebar_labels(&sidebar.plain_lines());
    let entries: Vec<(StyledText, StyledText, f32)> = sidebar
        .lines
        .iter()
        .zip(labels)
        .map(|(l, label)| {
            let name = with_icon(&l.name, label.as_deref());
            let w = mc_text::width(&ctx, &l.score);
            (name, l.score.clone(), w)
        })
        .collect();
    let title_w = mc_text::width(&ctx, &sidebar.title);
    let colon = mc_text::width(&ctx, &StyledText::plain(": ", crate::chat::WHITE));
    let mut max_w = title_w;
    for (name, _, score_w) in &entries {
        let extra = if *score_w > 0.0 { colon + score_w } else { 0.0 };
        max_w = max_w.max(mc_text::width(&ctx, name) + extra);
    }
    let (gw, gh) = ((rect.width() / s).floor(), (rect.height() / s).floor());
    let n = entries.len() as f32;
    let height = n * 9.0;
    let bottom = (gh / 2.0).floor() + (height / 3.0).floor();
    let left = gw - max_w - 3.0;
    let right = gw - 3.0 + 2.0;
    let top = bottom - n * 9.0;
    // getBackgroundColor(0.4) for the title row, 0.3 for the lines
    gui_fill(
        painter,
        rect,
        s,
        left - 2.0,
        top - 10.0,
        right,
        top - 1.0,
        Color32::from_black_alpha(102),
    );
    gui_fill(
        painter,
        rect,
        s,
        left - 2.0,
        top - 1.0,
        right,
        bottom,
        Color32::from_black_alpha(76),
    );
    let at = |x: f32, y: f32| rect.min + vec2(x * s, y * s);
    let title_x = left + (max_w / 2.0).floor() - (title_w / 2.0).floor();
    mc_text::draw(
        painter,
        at(title_x, top - 9.0),
        s,
        &sidebar.title,
        false,
        Color32::WHITE,
    );
    for (i, (name, score, score_w)) in entries.iter().enumerate() {
        let y = bottom - (n - i as f32) * 9.0;
        mc_text::draw(painter, at(left, y), s, name, false, Color32::WHITE);
        mc_text::draw(
            painter,
            at(right - score_w, y),
            s,
            score,
            false,
            Color32::WHITE,
        );
    }
}

/// A player's face (and hat layer) from their skin, 8 GUI pixels wide.
fn draw_face(
    painter: &egui::Painter,
    r: Rect,
    row: &crate::scoreboard::TabRow,
    data_dir: &std::path::Path,
) {
    let ctx = painter.ctx().clone();
    let skin = row
        .skin
        .as_deref()
        .and_then(|url| super::skins::skin(&ctx, data_dir, url))
        .or_else(|| item_icons::sprite(&ctx, &default_skin(row.uuid).0));
    let Some((tex, [w, h])) = skin else {
        painter.rect_filled(r, CornerRadius::ZERO, Color32::from_gray(90));
        return;
    };
    let (w, h) = (w as f32, h as f32);
    let uv = |x: f32, y: f32| Rect::from_min_size(pos2(x / w, y / h), vec2(8.0 / w, 8.0 / h));
    painter.image(tex, r, uv(8.0, 8.0), Color32::WHITE);
    if row.hat {
        painter.image(tex, r, uv(40.0, 8.0), Color32::WHITE);
    }
}

/// The connection-strength bars (the game's ping sprites).
fn draw_ping(painter: &egui::Painter, r: Rect, latency: i32) {
    let name = match latency {
        l if l < 0 => "unknown",
        l if l < 150 => "5",
        l if l < 300 => "4",
        l if l < 600 => "3",
        l if l < 1000 => "2",
        _ => "1",
    };
    let ctx = painter.ctx().clone();
    if let Some((tex, _)) = item_icons::sprite(&ctx, &format!("gui/sprites/icon/ping_{name}")) {
        painter.image(
            tex,
            r,
            Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
            Color32::WHITE,
        );
        return;
    }
    // no textures: draw the bars
    let bars = name.parse::<usize>().unwrap_or(0);
    let px = r.width() / 10.0;
    for b in 0..5 {
        let bh = (b as f32 + 1.0) * 1.0 + 2.0;
        let x = r.left() + b as f32 * 2.0 * px;
        let bar = Rect::from_min_max(pos2(x, r.bottom() - bh * px), pos2(x + px, r.bottom()));
        let color = if b < bars {
            theme::rgb(0x55FF55)
        } else {
            Color32::from_gray(60)
        };
        painter.rect_filled(bar, CornerRadius::ZERO, color);
    }
}

/// `PlayerTabOverlay.render`: header, up to 80 players in columns of 20,
/// footer.
fn draw_tab_list(painter: &egui::Painter, rect: Rect, s: f32, bot: &Arc<Bot>) {
    let Some(list) = crate::scoreboard::tab_list(bot.account_id) else {
        return;
    };
    let ctx = painter.ctx().clone();
    let data_dir = bot.store.paths.data_dir.clone();
    let gw = (rect.width() / s).floor();
    let at = |x: f32, y: f32| rect.min + vec2(x * s, y * s);
    let names: Vec<f32> = list
        .rows
        .iter()
        .map(|r| mc_text::width(&ctx, &r.name))
        .collect();
    let max_name = names.iter().copied().fold(0.0, f32::max);
    let count = list.rows.len();
    let mut rows = count;
    let mut cols = 1usize;
    while rows > 20 {
        cols += 1;
        rows = count.div_ceil(cols);
    }
    // faces only show on online-mode servers (where players have skins)
    let heads = list.rows.iter().any(|r| r.skin.is_some());
    let head_w = if heads { 9.0 } else { 0.0 };
    let col_w = ((cols as f32 * (head_w + max_name + 13.0)).min(gw - 50.0) / cols as f32).floor();
    let left =
        (gw / 2.0).floor() - ((col_w * cols as f32 + (cols as f32 - 1.0) * 5.0) / 2.0).floor();
    let mut top = 10.0;
    let mut line_w = col_w * cols as f32 + (cols as f32 - 1.0) * 5.0;
    let header = mc_text::lines(&list.header);
    let footer = mc_text::lines(&list.footer);
    for l in header.iter().chain(&footer) {
        line_w = line_w.max(mc_text::width(&ctx, l));
    }
    let half = (line_w / 2.0).floor();
    let mid = (gw / 2.0).floor();
    let black = Color32::from_rgba_unmultiplied(0, 0, 0, 128);
    if !header.is_empty() {
        gui_fill(
            painter,
            rect,
            s,
            mid - half - 1.0,
            top - 1.0,
            mid + half + 1.0,
            top + header.len() as f32 * 9.0,
            black,
        );
        for l in &header {
            let w = mc_text::width(&ctx, l);
            mc_text::draw(
                painter,
                at(mid - (w / 2.0).floor(), top),
                s,
                l,
                true,
                Color32::WHITE,
            );
            top += 9.0;
        }
        top += 1.0;
    }
    gui_fill(
        painter,
        rect,
        s,
        mid - half - 1.0,
        top - 1.0,
        mid + half + 1.0,
        top + rows as f32 * 9.0,
        black,
    );
    let cell = Color32::from_rgba_unmultiplied(255, 255, 255, 0x20);
    for (i, row) in list.rows.iter().enumerate() {
        let col = (i / rows.max(1)) as f32;
        let r = (i % rows.max(1)) as f32;
        let mut x = left + col * col_w + col * 5.0;
        let y = top + r * 9.0;
        gui_fill(painter, rect, s, x, y, x + col_w, y + 8.0, cell);
        if heads {
            draw_face(
                painter,
                Rect::from_min_size(at(x, y), vec2(8.0 * s, 8.0 * s)),
                row,
                &data_dir,
            );
            x += 9.0;
        }
        let tint = if row.spectator {
            Color32::from_rgba_unmultiplied(255, 255, 255, 0x90)
        } else {
            Color32::WHITE
        };
        mc_text::draw(painter, at(x, y), s, &row.name, true, tint);
        let ping_x = x - head_w + col_w - 11.0;
        draw_ping(
            painter,
            Rect::from_min_size(at(ping_x, y), vec2(10.0 * s, 8.0 * s)),
            row.latency,
        );
    }
    if !footer.is_empty() {
        top += rows as f32 * 9.0 + 1.0;
        gui_fill(
            painter,
            rect,
            s,
            mid - half - 1.0,
            top - 1.0,
            mid + half + 1.0,
            top + footer.len() as f32 * 9.0,
            black,
        );
        for l in &footer {
            let w = mc_text::width(&ctx, l);
            mc_text::draw(
                painter,
                at(mid - (w / 2.0).floor(), top),
                s,
                l,
                true,
                Color32::WHITE,
            );
            top += 9.0;
        }
    }
}

/// Vanilla's GUI background: light gray with beveled edges.
fn mc_panel(painter: &egui::Painter, r: Rect, s: f32) {
    painter.rect_filled(r, CornerRadius::same((3.0 * s) as u8), theme::rgb(0xC6C6C6));
    painter.rect_stroke(
        r,
        CornerRadius::same((3.0 * s) as u8),
        Stroke::new(s, Color32::BLACK),
        egui::StrokeKind::Outside,
    );
}

fn mc_slot(painter: &egui::Painter, r: Rect, s: f32) {
    painter.rect_filled(r, CornerRadius::ZERO, theme::rgb(0x8B8B8B));
    let w = s.max(1.0);
    painter.line_segment(
        [r.left_top(), r.right_top()],
        Stroke::new(w, theme::rgb(0x373737)),
    );
    painter.line_segment(
        [r.left_top(), r.left_bottom()],
        Stroke::new(w, theme::rgb(0x373737)),
    );
    painter.line_segment(
        [r.left_bottom(), r.right_bottom()],
        Stroke::new(w, Color32::WHITE),
    );
    painter.line_segment(
        [r.right_top(), r.right_bottom()],
        Stroke::new(w, Color32::WHITE),
    );
}

struct SlotPos {
    slot: usize,
    x: f32,
    y: f32,
}

/// Part of a container texture copied to the screen: (x, y, w, h) → (x, y).
struct Part {
    texture: &'static str,
    src: (f32, f32, f32, f32),
    dst: (f32, f32),
}

struct GuiLayout {
    width: f32,
    height: f32,
    parts: Vec<Part>,
    slots: Vec<SlotPos>,
    inventory_label: Option<f32>,
}

/// The player's 36 inventory slots starting at menu slot `base`, with the
/// main grid's top-left at `y`.
fn player_slots(base: usize, y: f32) -> Vec<SlotPos> {
    let mut v = Vec::with_capacity(36);
    for i in 0..27 {
        v.push(SlotPos {
            slot: base + i,
            x: 8.0 + (i % 9) as f32 * 18.0,
            y: y + (i / 9) as f32 * 18.0,
        });
    }
    for i in 0..9 {
        v.push(SlotPos {
            slot: base + 27 + i,
            x: 8.0 + i as f32 * 18.0,
            y: y + 58.0,
        });
    }
    v
}

fn inventory_layout() -> GuiLayout {
    let mut slots = vec![SlotPos {
        slot: 0,
        x: 154.0,
        y: 28.0,
    }];
    for i in 0..4 {
        slots.push(SlotPos {
            slot: 1 + i,
            x: 98.0 + (i % 2) as f32 * 18.0,
            y: 18.0 + (i / 2) as f32 * 18.0,
        });
    }
    for i in 0..4 {
        slots.push(SlotPos {
            slot: 5 + i,
            x: 8.0,
            y: 8.0 + i as f32 * 18.0,
        });
    }
    slots.extend(player_slots(9, 84.0));
    slots.push(SlotPos {
        slot: 45,
        x: 77.0,
        y: 62.0,
    });
    GuiLayout {
        width: 176.0,
        height: 166.0,
        parts: vec![Part {
            texture: "gui/container/inventory",
            src: (0.0, 0.0, 176.0, 166.0),
            dst: (0.0, 0.0),
        }],
        slots,
        inventory_label: None,
    }
}

/// Screen layouts for containers, following vanilla's menus.
fn layout_for(kind: &str, container_slots: usize) -> GuiLayout {
    let k = kind.strip_prefix("minecraft:").unwrap_or(kind);
    let simple = |texture: &'static str, own: Vec<SlotPos>, height: f32, inv_y: f32| {
        let mut slots = own;
        slots.extend(player_slots(container_slots, inv_y));
        GuiLayout {
            width: 176.0,
            height,
            parts: vec![Part {
                texture,
                src: (0.0, 0.0, 176.0, height),
                dst: (0.0, 0.0),
            }],
            slots,
            inventory_label: Some(inv_y - 11.0),
        }
    };
    let grid = |x: f32, y: f32, cols: usize, n: usize| -> Vec<SlotPos> {
        (0..n)
            .map(|i| SlotPos {
                slot: i,
                x: x + (i % cols) as f32 * 18.0,
                y: y + (i / cols) as f32 * 18.0,
            })
            .collect()
    };
    if let Some(rows) = k
        .strip_prefix("generic_9x")
        .and_then(|r| r.parse::<usize>().ok())
    {
        let rows = rows.clamp(1, 6) as f32;
        let top = 17.0 + rows * 18.0;
        let mut slots = grid(8.0, 18.0, 9, container_slots.min(54));
        slots.extend(player_slots(container_slots, 31.0 + rows * 18.0));
        return GuiLayout {
            width: 176.0,
            height: top + 96.0,
            parts: vec![
                Part {
                    texture: "gui/container/generic_54",
                    src: (0.0, 0.0, 176.0, top),
                    dst: (0.0, 0.0),
                },
                Part {
                    texture: "gui/container/generic_54",
                    src: (0.0, 126.0, 176.0, 96.0),
                    dst: (0.0, top),
                },
            ],
            slots,
            inventory_label: Some(top + 3.0),
        };
    }
    match k {
        "furnace" | "blast_furnace" | "smoker" => {
            let tex = match k {
                "blast_furnace" => "gui/container/blast_furnace",
                "smoker" => "gui/container/smoker",
                _ => "gui/container/furnace",
            };
            simple(
                tex,
                vec![
                    SlotPos {
                        slot: 0,
                        x: 56.0,
                        y: 17.0,
                    },
                    SlotPos {
                        slot: 1,
                        x: 56.0,
                        y: 53.0,
                    },
                    SlotPos {
                        slot: 2,
                        x: 116.0,
                        y: 35.0,
                    },
                ],
                166.0,
                84.0,
            )
        }
        "crafting" => {
            let mut own = vec![SlotPos {
                slot: 0,
                x: 124.0,
                y: 35.0,
            }];
            own.extend(grid(30.0, 17.0, 3, 9).into_iter().map(|s| SlotPos {
                slot: s.slot + 1,
                ..s
            }));
            simple("gui/container/crafting_table", own, 166.0, 84.0)
        }
        "generic_3x3" => simple(
            "gui/container/dispenser",
            grid(62.0, 17.0, 3, 9),
            166.0,
            84.0,
        ),
        "hopper" => simple("gui/container/hopper", grid(44.0, 20.0, 5, 5), 133.0, 51.0),
        "anvil" => simple(
            "gui/container/anvil",
            vec![
                SlotPos {
                    slot: 0,
                    x: 27.0,
                    y: 47.0,
                },
                SlotPos {
                    slot: 1,
                    x: 76.0,
                    y: 47.0,
                },
                SlotPos {
                    slot: 2,
                    x: 134.0,
                    y: 47.0,
                },
            ],
            166.0,
            84.0,
        ),
        "shulker_box" => simple(
            "gui/container/shulker_box",
            grid(8.0, 18.0, 9, 27),
            166.0,
            84.0,
        ),
        _ => {
            // anything else: the container's slots in a grid, drawn by hand
            let cols = if container_slots <= 9 {
                container_slots.max(1)
            } else {
                9
            };
            let rows = container_slots.div_ceil(cols) as f32;
            let x0 = 8.0 + (9 - cols) as f32 * 9.0;
            let own = grid(x0, 18.0, cols, container_slots);
            let inv_y = 31.0 + rows * 18.0;
            let mut slots = own;
            slots.extend(player_slots(container_slots, inv_y));
            GuiLayout {
                width: 176.0,
                height: inv_y + 82.0,
                parts: Vec::new(),
                slots,
                inventory_label: Some(inv_y - 11.0),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn looked_at_point_projects_to_the_center() {
        let rect = Rect::from_min_size(pos2(0.0, 0.0), vec2(930.0, 686.0));
        for (yaw, pitch) in [
            (210.0f32, 36.0f32),
            (0.0, 0.0),
            (90.0, -30.0),
            (-45.0, 80.0),
        ] {
            let proj = Mat4::perspective_rh_gl(
                70f32.to_radians(),
                rect.width() / rect.height(),
                0.05,
                200.0,
            );
            let dir = look_vector(yaw, pitch);
            let view_proj = proj * Mat4::look_to_rh(Vec3::ZERO, dir, Vec3::Y);
            let p = project(view_proj, (dir * 3.0).to_array(), rect).unwrap();
            assert!((p - rect.center()).length() < 0.5, "{yaw} {pitch}: {p:?}");
            // a point below the view direction is drawn below the center
            let below = project(view_proj, (dir * 3.0 - Vec3::Y * 0.5).to_array(), rect).unwrap();
            assert!(below.y > rect.center().y, "{yaw} {pitch}: {below:?}");
        }
    }

    #[test]
    fn container_layouts_cover_every_slot() {
        for (kind, n) in [
            ("minecraft:generic_9x3", 27),
            ("minecraft:generic_9x6", 54),
            ("minecraft:generic_9x1", 9),
            ("minecraft:furnace", 3),
            ("minecraft:crafting", 10),
            ("minecraft:hopper", 5),
            ("minecraft:generic_3x3", 9),
            ("minecraft:shulker_box", 27),
            ("minecraft:anvil", 3),
            ("minecraft:merchant", 3),
        ] {
            let l = layout_for(kind, n);
            let mut slots: Vec<usize> = l.slots.iter().map(|s| s.slot).collect();
            slots.sort();
            slots.dedup();
            assert_eq!(slots.len(), n + 36, "{kind}");
            assert_eq!(*slots.last().unwrap(), n + 35, "{kind}");
            for s in &l.slots {
                assert!(
                    s.x + 16.0 <= l.width && s.y + 16.0 <= l.height,
                    "{kind} slot {} outside",
                    s.slot
                );
            }
        }
        let inv = inventory_layout();
        assert_eq!(inv.slots.len(), 46);
    }

    #[test]
    fn gui_scale_matches_vanilla() {
        assert_eq!(auto_gui_scale(vec2(854.0, 480.0)), 2.0);
        assert_eq!(auto_gui_scale(vec2(1920.0, 1080.0)), 4.0);
        assert_eq!(auto_gui_scale(vec2(400.0, 300.0)), 1.0);
    }
}
