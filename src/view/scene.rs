//! Keeping the GPU's copy of the world in sync with a bot: which sections
//! to (re)mesh, background mesh workers, entity geometry and culling.

use std::{
    collections::{HashMap, HashSet},
    sync::{
        Arc,
        mpsc::{Receiver, Sender, channel},
    },
    time::{Duration, Instant},
};

use azalea::{
    core::position::ChunkPos,
    entity::{EntityKindComponent, LookDirection, Position, dimensions::EntityDimensions},
    world::WorldName,
};
use glam::{Mat4, Vec4};
use parking_lot::{Mutex, RwLock};

use super::{
    blocks::BlockTable,
    colors,
    gl::Renderer,
    mesh::{SectionMesh, Vertex, mesh_section},
    world::{ViewData, extract_section},
};
use crate::bot::{Bot, BotId};

struct Job {
    world: Arc<RwLock<azalea::world::World>>,
    view: Arc<Mutex<ViewData>>,
    section: [i32; 3],
    table: Arc<BlockTable>,
    smooth: bool,
    lit: bool,
    token: u64,
}

struct Done {
    section: [i32; 3],
    token: u64,
    /// `None`: the chunk isn't loaded.
    mesh: Option<SectionMesh>,
}

/// Background threads that turn sections into meshes.
pub struct Mesher {
    jobs: Sender<Job>,
    done: Receiver<Done>,
    pub threads: usize,
}

impl Default for Mesher {
    fn default() -> Self {
        Self::new()
    }
}

impl Mesher {
    pub fn new() -> Mesher {
        let cores = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(2);
        let threads = (cores.saturating_sub(1)).clamp(1, 3);
        let (jobs, job_rx) = channel::<Job>();
        let job_rx = Arc::new(std::sync::Mutex::new(job_rx));
        let (done_tx, done) = channel::<Done>();
        for i in 0..threads {
            let rx = job_rx.clone();
            let tx = done_tx.clone();
            let _ = std::thread::Builder::new()
                .name(format!("viewer-mesh-{i}"))
                .spawn(move || {
                    loop {
                        let job = {
                            let Ok(rx) = rx.lock() else { return };
                            match rx.recv() {
                                Ok(j) => j,
                                Err(_) => return,
                            }
                        };
                        let mesh = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            let input = {
                                let world = job.world.read();
                                extract_section(&world, job.section)
                            };
                            input.map(|mut input| {
                                if job.lit {
                                    job.view.lock().fill_light(&mut input);
                                }
                                mesh_section(&input, &job.table, job.smooth)
                            })
                        }))
                        .unwrap_or(None);
                        if tx
                            .send(Done {
                                section: job.section,
                                token: job.token,
                                mesh,
                            })
                            .is_err()
                        {
                            return;
                        }
                    }
                });
        }
        Mesher {
            jobs,
            done,
            threads,
        }
    }
}

/// Planes of the view frustum, for culling sections.
pub struct Frustum([Vec4; 6]);

impl Frustum {
    pub fn from_matrix(m: Mat4) -> Frustum {
        let r = |i: usize| m.row(i);
        let planes = [
            r(3) + r(0),
            r(3) - r(0),
            r(3) + r(1),
            r(3) - r(1),
            r(3) + r(2),
            r(3) - r(2),
        ];
        Frustum(planes.map(|p| p / p.truncate().length().max(1e-6)))
    }

    /// Whether an axis-aligned box (camera-relative) may be visible.
    pub fn intersects(&self, min: [f32; 3], max: [f32; 3]) -> bool {
        self.0.iter().all(|p| {
            let x = if p.x >= 0.0 { max[0] } else { min[0] };
            let y = if p.y >= 0.0 { max[1] } else { min[1] };
            let z = if p.z >= 0.0 { max[2] } else { min[2] };
            p.x * x + p.y * y + p.z * z + p.w >= 0.0
        })
    }
}

#[derive(Default, Clone, Copy)]
pub struct SceneStats {
    pub meshed: usize,
    pub drawn: usize,
    pub in_flight: usize,
    pub queued: usize,
}

/// The view's knowledge of one bot's world.
pub struct Scene {
    bot: Option<BotId>,
    epoch: u64,
    table: usize,
    settings: (bool, bool),
    token: u64,
    columns: HashMap<(i32, i32), usize>,
    /// Sections with a mesh on the GPU (true) or known to be empty (false).
    meshed: HashMap<[i32; 3], bool>,
    want: HashSet<[i32; 3]>,
    in_flight: HashSet<[i32; 3]>,
    /// Changes reported by packets wait a moment so Azalea has applied them.
    settling: HashMap<[i32; 3], Instant>,
    last_scan: Option<Instant>,
    pub stats: SceneStats,
    world_range: (i32, i32),
}

impl Default for Scene {
    fn default() -> Self {
        Self {
            bot: None,
            epoch: 0,
            table: 0,
            settings: (true, true),
            token: 0,
            columns: HashMap::new(),
            meshed: HashMap::new(),
            want: HashSet::new(),
            in_flight: HashSet::new(),
            settling: HashMap::new(),
            last_scan: None,
            stats: SceneStats::default(),
            world_range: (-4, 20),
        }
    }
}

impl Scene {
    fn reset(&mut self, renderer: &mut Renderer) {
        renderer.queue_clear();
        self.token += 1;
        self.columns.clear();
        self.meshed.clear();
        self.want.clear();
        self.in_flight.clear();
        self.settling.clear();
        self.last_scan = None;
    }

    /// Bring meshes up to date around `center`. Call every frame while the
    /// view is visible.
    #[allow(clippy::too_many_arguments)]
    pub fn update(
        &mut self,
        bot: &Arc<Bot>,
        world: &Arc<RwLock<azalea::world::World>>,
        center: [f64; 3],
        radius: i32,
        table: &Arc<BlockTable>,
        smooth: bool,
        lit: bool,
        renderer: &mut Renderer,
        mesher: &Mesher,
    ) {
        let table_key = Arc::as_ptr(table) as usize;
        let epoch = bot.view_data.lock().epoch;
        if self.bot != Some(bot.id)
            || self.epoch != epoch
            || self.table != table_key
            || self.settings != (smooth, lit)
        {
            self.reset(renderer);
            self.bot = Some(bot.id);
            self.epoch = epoch;
            self.table = table_key;
            self.settings = (smooth, lit);
            renderer.set_table(table.clone());
        }

        // results from the workers
        while let Ok(done) = mesher.done.try_recv() {
            if done.token != self.token {
                continue;
            }
            self.in_flight.remove(&done.section);
            match done.mesh {
                Some(mesh) => {
                    let has = !mesh.is_empty();
                    if has || self.meshed.get(&done.section) == Some(&true) {
                        renderer.queue_upload(mesh);
                    }
                    self.meshed.insert(done.section, has);
                }
                None => {
                    if self.meshed.remove(&done.section) == Some(true) {
                        renderer.queue_remove(done.section);
                    }
                }
            }
        }

        let ccx = (center[0].floor() as i32) >> 4;
        let ccz = (center[2].floor() as i32) >> 4;
        let in_range = |x: i32, z: i32| (x - ccx).abs() <= radius && (z - ccz).abs() <= radius;

        // changes reported by packets
        {
            let mut view = bot.view_data.lock();
            let now = Instant::now();
            for s in view.dirty.drain() {
                if in_range(s[0], s[2]) {
                    self.settling.insert(s, now);
                }
            }
        }
        let settle = Duration::from_millis(60);
        let ready: Vec<[i32; 3]> = self
            .settling
            .iter()
            .filter(|(_, t)| t.elapsed() >= settle)
            .map(|(s, _)| *s)
            .collect();
        for s in ready {
            self.settling.remove(&s);
            if self.meshed.contains_key(&s) || self.in_flight.contains(&s) {
                self.want.insert(s);
            }
        }

        // loaded / unloaded / replaced chunks (a few times a second)
        let scan_due = self
            .last_scan
            .is_none_or(|t| t.elapsed() > Duration::from_millis(250));
        if scan_due {
            self.last_scan = Some(Instant::now());
            let (min_section, sections) = {
                let w = world.read();
                let min_y = w.chunks.min_y();
                let height = w.chunks.height() as i32;
                let range = (min_y >> 4, height >> 4);
                let mut seen = HashSet::new();
                for dz in -radius..=radius {
                    for dx in -radius..=radius {
                        let (x, z) = (ccx + dx, ccz + dz);
                        let ptr = w
                            .chunks
                            .get(&ChunkPos::new(x, z))
                            .map(|c| Arc::as_ptr(&c) as usize);
                        if let Some(p) = ptr {
                            seen.insert((x, z));
                            if self.columns.get(&(x, z)) != Some(&p) {
                                self.columns.insert((x, z), p);
                                for sy in range.0..range.0 + range.1 {
                                    self.want.insert([x, sy, z]);
                                    // neighbors' edge faces
                                    for (nx, nz) in [(x + 1, z), (x - 1, z), (x, z + 1), (x, z - 1)]
                                    {
                                        if self.columns.contains_key(&(nx, nz)) {
                                            self.want.insert([nx, sy, nz]);
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                // forget columns that unloaded or went out of range
                let gone: Vec<(i32, i32)> = self
                    .columns
                    .keys()
                    .filter(|k| !seen.contains(k))
                    .copied()
                    .collect();
                for (x, z) in gone {
                    self.columns.remove(&(x, z));
                    for sy in range.0..range.0 + range.1 {
                        let s = [x, sy, z];
                        self.want.remove(&s);
                        if self.meshed.remove(&s) == Some(true) {
                            renderer.queue_remove(s);
                        }
                    }
                }
                range
            };
            self.world_range = (min_section, sections);
            bot.view_data
                .lock()
                .set_world_height(min_section * 16, (sections * 16) as u32);
        }
        // sections whose column isn't loaded can't be meshed yet
        self.want
            .retain(|s| in_range(s[0], s[2]) && self.columns.contains_key(&(s[0], s[2])));

        // hand out work, nearest first
        let budget = mesher.threads * 3;
        if self.in_flight.len() < budget && !self.want.is_empty() {
            let cy = (center[1].floor() as i32) >> 4;
            let mut list: Vec<[i32; 3]> = self
                .want
                .iter()
                .filter(|s| !self.in_flight.contains(*s))
                .copied()
                .collect();
            list.sort_by_key(|s| {
                let (dx, dy, dz) = (s[0] - ccx, s[1] - cy, s[2] - ccz);
                dx * dx + dy * dy * 2 + dz * dz
            });
            for s in list.into_iter().take(budget - self.in_flight.len()) {
                self.want.remove(&s);
                self.in_flight.insert(s);
                let _ = mesher.jobs.send(Job {
                    world: world.clone(),
                    view: bot.view_data.clone(),
                    section: s,
                    table: table.clone(),
                    smooth,
                    lit,
                    token: self.token,
                });
            }
        }
        self.stats.meshed = self.meshed.values().filter(|v| **v).count();
        self.stats.in_flight = self.in_flight.len();
        self.stats.queued = self.want.len() + self.settling.len();
    }

    /// Mark the sections around a block for a rebuild (after the user
    /// changed it).
    pub fn touch_block(&mut self, pos: [i32; 3]) {
        for d in [
            [0, 0, 0],
            [1, 0, 0],
            [-1, 0, 0],
            [0, 1, 0],
            [0, -1, 0],
            [0, 0, 1],
            [0, 0, -1],
        ] {
            let s = [
                (pos[0] + d[0]) >> 4,
                (pos[1] + d[1]) >> 4,
                (pos[2] + d[2]) >> 4,
            ];
            self.settling.insert(s, Instant::now());
        }
    }

    /// Meshed sections in view, nearest first.
    pub fn visible(&mut self, camera: [f64; 3], frustum: &Frustum, radius: i32) -> Vec<[i32; 3]> {
        let ccx = (camera[0].floor() as i32) >> 4;
        let ccz = (camera[2].floor() as i32) >> 4;
        let mut out: Vec<([i32; 3], f64)> = self
            .meshed
            .iter()
            .filter(|(_, has)| **has)
            .map(|(s, _)| *s)
            .filter(|s| (s[0] - ccx).abs() <= radius && (s[2] - ccz).abs() <= radius)
            .filter_map(|s| {
                let min = [
                    (s[0] as f64 * 16.0 - camera[0]) as f32,
                    (s[1] as f64 * 16.0 - camera[1]) as f32,
                    (s[2] as f64 * 16.0 - camera[2]) as f32,
                ];
                let max = [min[0] + 16.0, min[1] + 16.0, min[2] + 16.0];
                if !frustum.intersects(min, max) {
                    return None;
                }
                let c = [min[0] + 8.0, min[1] + 8.0, min[2] + 8.0];
                Some((s, (c[0] * c[0] + c[1] * c[1] + c[2] * c[2]) as f64))
            })
            .collect();
        out.sort_by(|a, b| a.1.total_cmp(&b.1));
        self.stats.drawn = out.len();
        out.into_iter().map(|(s, _)| s).collect()
    }
}

/// A label to draw above an entity, in camera-relative coordinates.
pub struct NameTag {
    pub pos: [f32; 3],
    pub text: String,
    pub is_player: bool,
}

/// Smooths entity movement between the 20 updates per second, and keeps
/// each entity's walk animation going.
#[derive(Default)]
pub struct EntitySmoothing {
    last: HashMap<u64, ([f64; 3], [f64; 3], Instant)>,
    walk: HashMap<u64, Walk>,
}

struct Walk {
    last: [f64; 3],
    time: Instant,
    swing: f32,
    amount: f32,
}

impl EntitySmoothing {
    fn smooth(&mut self, key: u64, target: [f64; 3]) -> [f64; 3] {
        let now = Instant::now();
        let e = self.last.entry(key).or_insert((target, target, now));
        if e.1 != target {
            // start from where we are drawing it now
            let shown = lerp3(e.0, e.1, (e.2.elapsed().as_secs_f64() / 0.05).min(1.0));
            *e = (shown, target, now);
        }
        lerp3(e.0, e.1, (e.2.elapsed().as_secs_f64() / 0.05).min(1.0))
    }

    /// Vanilla's WalkAnimationState, run on real time: the swing speed
    /// follows 4× the distance moved per tick (at most 1), easing 40% of
    /// the way there each tick. Returns (swing position, swing amount).
    fn walk(&mut self, key: u64, pos: [f64; 3]) -> (f32, f32) {
        let now = Instant::now();
        let w = self.walk.entry(key).or_insert(Walk {
            last: pos,
            time: now,
            swing: 0.0,
            amount: 0.0,
        });
        let dt = now.duration_since(w.time).as_secs_f32().min(0.25);
        if dt > 0.0 {
            let moved = ((pos[0] - w.last[0]).powi(2) + (pos[2] - w.last[2]).powi(2)).sqrt() as f32;
            let ticks = dt * 20.0;
            let target = (moved / ticks * 4.0).min(1.0);
            w.amount += (target - w.amount) * (1.0 - 0.6f32.powf(ticks));
            w.swing += w.amount * ticks;
            w.last = pos;
            w.time = now;
        }
        (w.swing, w.amount)
    }

    fn retain(&mut self, keys: &HashSet<u64>) {
        self.last.retain(|k, _| keys.contains(k));
        self.walk.retain(|k, _| keys.contains(k));
    }
}

fn lerp3(a: [f64; 3], b: [f64; 3], t: f64) -> [f64; 3] {
    [
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
    ]
}

/// What's drawn for one entity, read from the ECS.
struct Seen {
    key: u64,
    is_me: bool,
    pos: [f64; 3],
    kind: String,
    size: (f32, f32),
    yaw: f32,
    pitch: f32,
    uuid: Option<uuid::Uuid>,
    custom_name: Option<String>,
    is_player: bool,
    item: Option<String>,
}

/// Add models for nearby entities to `vertices`. Returns their name tags.
/// `light` gives packed light (sky << 4 | block) at a block position; it
/// is called after the client's ECS lock is released.
#[allow(clippy::too_many_arguments)]
pub fn entity_geometry(
    client: &azalea::Client,
    table: &BlockTable,
    camera: [f64; 3],
    radius: f64,
    include_self: bool,
    smoothing: &mut EntitySmoothing,
    tab_names: &HashMap<uuid::Uuid, String>,
    light: &mut dyn FnMut([i32; 3]) -> u8,
    vertices: &mut Vec<Vertex>,
    indices: &mut Vec<u32>,
) -> Vec<NameTag> {
    let seen = nearby_entities(client, camera, radius, include_self);
    let mut tags = Vec::new();
    let mut keys = HashSet::new();
    for e in seen {
        keys.insert(e.key);
        let p = if e.is_me {
            e.pos
        } else {
            smoothing.smooth(e.key, e.pos)
        };
        let rel = [
            (p[0] - camera[0]) as f32,
            (p[1] - camera[1]) as f32,
            (p[2] - camera[2]) as f32,
        ];
        let (w, h) = e.size;
        let packed = light([
            p[0].floor() as i32,
            (p[1] + (h as f64 * 0.85).min(1.0)).floor() as i32,
            p[2].floor() as i32,
        ]);
        let lit = [(packed >> 4) * 17, (packed & 15) * 17, 255, 0];
        let model = if e.is_player {
            e.uuid.and_then(|u| table.entities.player(u))
        } else if e.item.is_none() {
            table.entities.mob(&e.kind)
        } else {
            None
        };
        if let Some(model) = model {
            let (limb_swing, limb_amount) = smoothing.walk(e.key, p);
            let pose = super::entity_models::Pose {
                yaw: e.yaw,
                head_pitch: e.pitch,
                limb_swing,
                limb_amount,
            };
            model.emit(rel, &pose, lit, vertices, indices);
        }
        if e.is_player {
            let name = e
                .uuid
                .and_then(|u| tab_names.get(&u))
                .cloned()
                .unwrap_or_else(|| "Player".into());
            if model.is_none() {
                humanoid(rel, e.yaw, &name, vertices, indices);
            }
            if !e.is_me {
                tags.push(NameTag {
                    pos: [rel[0], rel[1] + h + 0.45, rel[2]],
                    text: name,
                    is_player: true,
                });
            }
            continue;
        }
        let (bw, bh) = if e.item.is_some() {
            (0.3, 0.3)
        } else {
            (w.max(0.1), h.max(0.1))
        };
        if model.is_none() {
            let color = match &e.item {
                Some(item) => colors::name_color(item),
                None => colors::entity_color(&e.kind),
            };
            oriented_box(
                rel,
                e.yaw,
                [-bw / 2.0, 0.0, -bw / 2.0],
                [bw / 2.0, bh, bw / 2.0],
                color,
                vertices,
                indices,
            );
        }
        if let Some(name) = e.custom_name {
            tags.push(NameTag {
                pos: [rel[0], rel[1] + bh + 0.45, rel[2]],
                text: name,
                is_player: false,
            });
        }
    }
    smoothing.retain(&keys);
    tags
}

fn nearby_entities(
    client: &azalea::Client,
    camera: [f64; 3],
    radius: f64,
    include_self: bool,
) -> Vec<Seen> {
    use azalea::ecs::entity::Entity;
    let me = client.entity;
    let mut ecs = client.ecs.write();
    let my_world = ecs.get::<WorldName>(me).cloned();
    let mut query = ecs.query::<(
        Entity,
        &Position,
        &EntityKindComponent,
        Option<&EntityDimensions>,
        Option<&LookDirection>,
        &WorldName,
        Option<&azalea::entity::EntityUuid>,
        Option<&azalea::entity::metadata::CustomName>,
        Option<&azalea::entity::metadata::Player>,
        Option<&azalea::entity::metadata::ItemItem>,
        Option<&azalea::entity::Dead>,
    )>();
    let mut out = Vec::new();
    for (entity, pos, kind, dims, look, world, uuid, custom, player, item, dead) in query.iter(&ecs)
    {
        if Some(world) != my_world.as_ref() || dead.is_some() {
            continue;
        }
        if entity == me && !include_self {
            continue;
        }
        let p = [pos.x, pos.y, pos.z];
        let d = ((p[0] - camera[0]).powi(2) + (p[2] - camera[2]).powi(2)).sqrt();
        if d > radius {
            continue;
        }
        out.push(Seen {
            key: entity.to_bits(),
            is_me: entity == me,
            pos: p,
            kind: kind.0.to_str().to_owned(),
            size: dims.map(|d| (d.width, d.height)).unwrap_or((0.6, 1.8)),
            yaw: look.map(|l| l.y_rot()).unwrap_or(0.0),
            pitch: look.map(|l| l.x_rot()).unwrap_or(0.0),
            uuid: uuid.map(|u| **u),
            custom_name: custom
                .and_then(|c| c.0.as_ref())
                .map(|n| crate::chat::plain(n)),
            is_player: player.is_some(),
            item: item
                .and_then(|i| i.0.as_present())
                .map(|stack| stack.kind.to_str().to_owned()),
        });
    }
    out
}

fn name_hash(name: &str) -> u32 {
    name.bytes()
        .fold(2166136261u32, |h, b| (h ^ b as u32).wrapping_mul(16777619))
}

/// A blocky person: legs, body, arms and head.
fn humanoid(at: [f32; 3], yaw: f32, name: &str, v: &mut Vec<Vertex>, i: &mut Vec<u32>) {
    let h = name_hash(name);
    let shirt = 0x404040 | (h & 0x7F7F7F);
    let pants = 0x2B3A8C;
    let skin = 0xC6956C;
    let hair = 0x3B2A1E;
    let px = 1.0 / 16.0;
    let parts: [([f32; 3], [f32; 3], u32); 6] = [
        (
            [-4.0 * px, 0.0, -2.0 * px],
            [0.0, 12.0 * px, 2.0 * px],
            pants,
        ),
        (
            [0.0, 0.0, -2.0 * px],
            [4.0 * px, 12.0 * px, 2.0 * px],
            pants,
        ),
        (
            [-4.0 * px, 12.0 * px, -2.0 * px],
            [4.0 * px, 24.0 * px, 2.0 * px],
            shirt,
        ),
        (
            [-8.0 * px, 12.0 * px, -2.0 * px],
            [-4.0 * px, 24.0 * px, 2.0 * px],
            skin,
        ),
        (
            [4.0 * px, 12.0 * px, -2.0 * px],
            [8.0 * px, 24.0 * px, 2.0 * px],
            skin,
        ),
        (
            [-4.0 * px, 24.0 * px, -4.0 * px],
            [4.0 * px, 32.0 * px, 4.0 * px],
            skin,
        ),
    ];
    for (min, max, color) in parts {
        oriented_box(at, yaw, min, max, color, v, i);
    }
    // hair on top of the head
    oriented_box(
        at,
        yaw,
        [-4.2 * px, 31.0 * px, -4.2 * px],
        [4.2 * px, 32.6 * px, 4.2 * px],
        hair,
        v,
        i,
    );
}

/// A box rotated around its feet by `yaw` (degrees, Minecraft convention).
fn oriented_box(
    at: [f32; 3],
    yaw: f32,
    min: [f32; 3],
    max: [f32; 3],
    color: u32,
    v: &mut Vec<Vertex>,
    i: &mut Vec<u32>,
) {
    let (s, c) = (-yaw.to_radians()).sin_cos();
    let rot = |p: [f32; 3]| {
        [
            at[0] + p[0] * c + p[2] * s,
            at[1] + p[1],
            at[2] - p[0] * s + p[2] * c,
        ]
    };
    for q in super::blocks::box_quads(min, max, 0, color, color, false) {
        let shade = q.face.shade();
        let col = [
            (((color >> 16) & 255) as f32 * shade) as u8,
            (((color >> 8) & 255) as f32 * shade) as u8,
            ((color & 255) as f32 * shade) as u8,
            255,
        ];
        let start = v.len() as u32;
        for p in q.pos {
            v.push(Vertex {
                pos: rot(p),
                uv: [0.5, 0.5],
                tex: 0.0,
                color: col,
                light: [255, 0, 255, 0],
            });
        }
        i.extend_from_slice(&[start, start + 1, start + 2, start, start + 2, start + 3]);
    }
}
