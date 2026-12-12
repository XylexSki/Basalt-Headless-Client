//! Plain data snapshots of a bot's state, used by the UI, scripts and the
//! CLI without touching Azalea's ECS directly.

use std::time::Instant;

use uuid::Uuid;

use crate::chat::StyledText;

pub type BotId = u64;

#[derive(Clone, Debug, PartialEq)]
pub enum BotStatus {
    Starting,
    Authenticating,
    Connecting,
    /// Logged in, waiting for the world to load.
    Joining,
    Online,
    Reconnecting {
        at: Instant,
        reason: String,
    },
    Disconnected {
        reason: String,
    },
    Failed {
        error: String,
    },
    Stopped,
}

impl BotStatus {
    pub fn label(&self) -> String {
        match self {
            BotStatus::Starting => "Starting".into(),
            BotStatus::Authenticating => "Logging in".into(),
            BotStatus::Connecting => "Connecting".into(),
            BotStatus::Joining => "Joining".into(),
            BotStatus::Online => "Online".into(),
            BotStatus::Reconnecting { at, .. } => {
                let secs = at.saturating_duration_since(Instant::now()).as_secs();
                format!("Reconnecting in {secs}s")
            }
            BotStatus::Disconnected { .. } => "Disconnected".into(),
            BotStatus::Failed { .. } => "Failed".into(),
            BotStatus::Stopped => "Stopped".into(),
        }
    }

    pub fn detail(&self) -> Option<&str> {
        match self {
            BotStatus::Reconnecting { reason, .. } => Some(reason),
            BotStatus::Disconnected { reason } => Some(reason),
            BotStatus::Failed { error } => Some(error),
            _ => None,
        }
    }

    pub fn is_online(&self) -> bool {
        matches!(self, BotStatus::Online)
    }

    pub fn is_active(&self) -> bool {
        matches!(
            self,
            BotStatus::Starting
                | BotStatus::Authenticating
                | BotStatus::Connecting
                | BotStatus::Joining
                | BotStatus::Online
        )
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ItemView {
    pub slot: usize,
    /// Registry id, e.g. `minecraft:diamond_sword`.
    pub id: String,
    pub name: StyledText,
    pub count: i32,
    pub lore: Vec<StyledText>,
    pub custom_name: bool,
    pub damage: Option<(i32, i32)>,
    pub enchanted: bool,
}

impl ItemView {
    pub fn plain_name(&self) -> String {
        self.name.to_plain()
    }

    /// Case-insensitive match against the display name, the id and the lore.
    pub fn matches(&self, needle: &str) -> bool {
        let needle = needle.to_lowercase();
        if needle.is_empty() {
            return false;
        }
        let id_short = self.id.strip_prefix("minecraft:").unwrap_or(&self.id);
        self.plain_name().to_lowercase().contains(&needle)
            || id_short.to_lowercase() == needle
            || self.id.to_lowercase() == needle
            || id_short.replace('_', " ").to_lowercase().contains(&needle)
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ContainerView {
    pub window_id: i32,
    /// Menu type id, e.g. `minecraft:generic_9x3`.
    pub kind: String,
    pub title: StyledText,
    /// Every slot in the menu, including the player's inventory at the end.
    pub slots: Vec<Option<ItemView>>,
    /// Number of slots that belong to the container itself (not the player).
    pub container_slots: usize,
    /// Columns to use when drawing the container part.
    pub columns: usize,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PlayerView {
    pub uuid: Uuid,
    pub name: String,
    pub display: Option<StyledText>,
    pub latency: i32,
    pub gamemode: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct EntityView {
    /// The id the server uses for this entity.
    pub id: i32,
    pub kind: String,
    pub name: String,
    pub pos: [f64; 3],
    pub distance: f64,
    pub is_player: bool,
}

#[derive(Clone, Debug, Default)]
pub struct WorldView {
    pub in_world: bool,
    pub position: [f64; 3],
    pub yaw: f32,
    pub pitch: f32,
    pub on_ground: bool,
    pub health: f32,
    pub food: u32,
    pub saturation: f32,
    pub xp_level: u32,
    pub xp_progress: f32,
    pub dimension: String,
    pub gamemode: String,
    pub selected_slot: u8,
    /// The 46 slots of the player inventory menu.
    pub inventory: Vec<Option<ItemView>>,
    /// The item held on the cursor.
    pub carried: Option<ItemView>,
    pub container: Option<ContainerView>,
    pub players: Vec<PlayerView>,
    pub entities: Vec<EntityView>,
    pub pathfinding: bool,
    pub dead: bool,
    pub ping: Option<i32>,
    pub crouching: bool,
}

impl WorldView {
    pub fn block_pos(&self) -> [i32; 3] {
        [
            self.position[0].floor() as i32,
            self.position[1].floor() as i32,
            self.position[2].floor() as i32,
        ]
    }

    pub fn held_item(&self) -> Option<&ItemView> {
        self.inventory
            .get(36 + self.selected_slot as usize)
            .and_then(|s| s.as_ref())
    }

    /// The slots that are currently clickable: the open container, or the
    /// player inventory if nothing is open.
    pub fn active_slots(&self) -> &[Option<ItemView>] {
        match &self.container {
            Some(c) => &c.slots,
            None => &self.inventory,
        }
    }

    /// Cardinal direction from the yaw.
    pub fn facing(&self) -> &'static str {
        let yaw = self.yaw.rem_euclid(360.0);
        match yaw {
            y if !(45.0..315.0).contains(&y) => "South (+Z)",
            y if y < 135.0 => "West (-X)",
            y if y < 225.0 => "North (-Z)",
            _ => "East (+X)",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineKind {
    /// Chat from the server.
    Chat,
    /// Something the user typed (echoed).
    Input,
    /// Informational message from Basalt.
    Info,
    Success,
    Warning,
    Error,
    /// Output from a script or macro.
    Script,
}

#[derive(Clone, Debug)]
pub struct ConsoleLine {
    pub time: String,
    pub kind: LineKind,
    pub text: StyledText,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChatKind {
    System,
    Player,
    Whisper,
}

/// Things that happen to a bot, broadcast to macros and scripts.
#[derive(Clone, Debug)]
pub enum BotEvent {
    /// Logged into the server.
    Connected,
    /// Spawned in a world (after joining, respawning or changing worlds).
    Spawn,
    Chat {
        /// The full message as shown in chat.
        text: String,
        sender: Option<String>,
        /// The message without the sender part.
        content: String,
        kind: ChatKind,
    },
    ActionBar(String),
    Title(String),
    Subtitle(String),
    Death,
    GuiOpen {
        id: i32,
        kind: String,
        title: String,
    },
    GuiClose,
    PlayerJoin(String),
    PlayerLeave(String),
    Disconnected(String),
    /// The DonutSMP money balance changed (tracked accounts only).
    MoneyChanged {
        /// The new balance.
        balance: f64,
        /// How much it changed by (positive = gained).
        delta: f64,
    },
}

impl BotEvent {
    /// For a chat event: the regex captures (`$0` = whole match) if the
    /// pattern matches either the full line (`<Steve> hi`) or just the
    /// message part (`hi`).
    pub fn chat_captures(&self, re: &regex::Regex) -> Option<Vec<String>> {
        let BotEvent::Chat {
            text,
            sender,
            content,
            ..
        } = self
        else {
            return None;
        };
        let caps = re.captures(text).or_else(|| {
            (sender.is_some() && content != text)
                .then(|| re.captures(content))
                .flatten()
        })?;
        Some(
            caps.iter()
                .map(|m| m.map(|m| m.as_str().to_owned()).unwrap_or_default())
                .collect(),
        )
    }

    pub fn name(&self) -> &'static str {
        match self {
            BotEvent::Connected => "connected",
            BotEvent::Spawn => "spawn",
            BotEvent::Chat { .. } => "chat",
            BotEvent::ActionBar(_) => "actionbar",
            BotEvent::Title(_) => "title",
            BotEvent::Subtitle(_) => "subtitle",
            BotEvent::Death => "death",
            BotEvent::GuiOpen { .. } => "gui_open",
            BotEvent::GuiClose => "gui_close",
            BotEvent::PlayerJoin(_) => "player_join",
            BotEvent::PlayerLeave(_) => "player_leave",
            BotEvent::Disconnected(_) => "disconnected",
            BotEvent::MoneyChanged { .. } => "money_changed",
        }
    }
}
