//! The scoreboard and player list the server sends each bot: the sidebar
//! (objectives, scores, teams) and the tab list (players, header and
//! footer), kept per account so the 3D view can draw them like the game and
//! the DonutSMP tab can read them.

use std::{collections::HashMap, sync::LazyLock};

use azalea::{
    FormattedText,
    protocol::packets::game::{
        ClientboundGamePacket, c_set_display_objective::DisplaySlot, c_set_objective,
        c_set_player_team,
    },
};
use azalea_chat::{numbers::NumberFormat, style::TextColor};
use base64::Engine as _;
use parking_lot::Mutex;
use uuid::Uuid;

use crate::chat::{self, StyledText};

/// The game's default colors: red sidebar numbers.
const SIDEBAR_NUMBER: u32 = 0xFF5555;

struct Objective {
    title: StyledText,
    format: Option<NumberFormat>,
}

struct Score {
    value: i32,
    display: Option<StyledText>,
    format: Option<NumberFormat>,
}

#[derive(Clone, Default)]
struct Team {
    prefix: StyledText,
    suffix: StyledText,
    color: Option<u32>,
}

#[derive(Clone)]
struct TabEntry {
    name: String,
    display: Option<StyledText>,
    latency: i32,
    spectator: bool,
    listed: bool,
    order: i32,
    hat: bool,
    skin: Option<String>,
}

#[derive(Default)]
struct Hud {
    objectives: HashMap<String, Objective>,
    sidebar: Option<String>,
    scores: HashMap<String, HashMap<String, Score>>,
    teams: HashMap<String, Team>,
    member_team: HashMap<String, String>,
    tab: HashMap<Uuid, TabEntry>,
    header: StyledText,
    footer: StyledText,
}

static HUDS: LazyLock<Mutex<HashMap<Uuid, Hud>>> = LazyLock::new(Default::default);

pub struct SidebarLine {
    pub name: StyledText,
    /// The number on the right (empty when the server hides numbers).
    pub score: StyledText,
}

pub struct Sidebar {
    pub title: StyledText,
    pub lines: Vec<SidebarLine>,
}

impl Sidebar {
    /// Each line as plain text ("name score").
    pub fn plain_lines(&self) -> Vec<String> {
        self.lines
            .iter()
            .map(|l| {
                let score = l.score.to_plain();
                if score.is_empty() {
                    l.name.to_plain()
                } else {
                    format!("{} {score}", l.name.to_plain())
                }
            })
            .collect()
    }
}

pub struct TabRow {
    pub uuid: Uuid,
    pub name: StyledText,
    pub latency: i32,
    pub spectator: bool,
    pub hat: bool,
    /// The skin texture's URL, if the server sent one.
    pub skin: Option<String>,
}

pub struct TabList {
    pub header: StyledText,
    pub footer: StyledText,
    pub rows: Vec<TabRow>,
}

/// What a packet changed.
#[derive(Clone, Copy, Debug, Default)]
pub struct Changed {
    pub sidebar: bool,
    pub footer: bool,
}

fn styled(text: &FormattedText) -> StyledText {
    chat::from_formatted(text)
}

fn is_empty(text: &StyledText) -> bool {
    text.spans.iter().all(|s| s.text.is_empty())
}

/// The game sends an objective's number format as an optional value, but
/// Azalea reads it as a plain one: "no format" comes out as `Blank`, and a
/// real `Blank` as `Styled` with empty NBT. Undo that.
fn objective_format(read: &NumberFormat) -> Option<NumberFormat> {
    match read {
        NumberFormat::Blank => None,
        NumberFormat::Styled { style } if *style == simdnbt::owned::Nbt::None => {
            Some(NumberFormat::Blank)
        }
        _ => None,
    }
}

/// The color in a styled number format's style, if it has one.
fn style_color(style: &simdnbt::owned::Nbt) -> Option<u32> {
    let simdnbt::owned::Nbt::Some(base) = style else {
        return None;
    };
    let color = base.string("color")?.to_string();
    TextColor::parse(&color).map(|c| c.value)
}

fn format_score(value: i32, format: Option<&NumberFormat>) -> StyledText {
    match format {
        Some(NumberFormat::Blank) => StyledText::default(),
        Some(NumberFormat::Fixed { value }) => styled(value),
        Some(NumberFormat::Styled { style }) => StyledText::plain(
            value.to_string(),
            style_color(style).unwrap_or(SIDEBAR_NUMBER),
        ),
        None => StyledText::plain(value.to_string(), SIDEBAR_NUMBER),
    }
}

/// The skin URL in a profile's `textures` property.
fn skin_url(properties: &azalea::auth::game_profile::GameProfileProperties) -> Option<String> {
    let value = &properties.map.get("textures")?.value;
    let json = base64::engine::general_purpose::STANDARD
        .decode(value.trim())
        .ok()?;
    let v: serde_json::Value = serde_json::from_slice(&json).ok()?;
    let url = v["textures"]["SKIN"]["url"].as_str()?;
    // the texture server also answers on https
    Some(url.replacen("http://", "https://", 1))
}

impl Hud {
    fn team_of(&self, member: &str) -> Option<&Team> {
        self.member_team.get(member).and_then(|t| self.teams.get(t))
    }

    /// `PlayerTeam.formatNameForTeam`: prefix + name + suffix, in the team's
    /// color where nothing else is set.
    fn format_for_team(&self, member: &str, name: StyledText) -> StyledText {
        let Some(team) = self.team_of(member) else {
            return name;
        };
        let mut out = StyledText::default();
        for part in [&team.prefix, &name, &team.suffix] {
            for span in &part.spans {
                let mut span = span.clone();
                if let Some(c) = team.color
                    && span.color == chat::WHITE
                {
                    span.color = c;
                }
                out.push(span);
            }
        }
        out
    }

    fn sidebar(&self) -> Option<Sidebar> {
        let name = self.sidebar.as_ref()?;
        let objective = self.objectives.get(name);
        let title = objective.map(|o| o.title.clone()).unwrap_or_default();
        let mut scores: Vec<(&String, &Score)> = self
            .scores
            .get(name)
            .map(|s| {
                s.iter()
                    .filter(|(owner, _)| !owner.starts_with('#'))
                    .collect()
            })
            .unwrap_or_default();
        scores.sort_by(|a, b| {
            b.1.value
                .cmp(&a.1.value)
                .then_with(|| a.0.to_lowercase().cmp(&b.0.to_lowercase()))
        });
        let lines = scores
            .into_iter()
            .take(15)
            .map(|(owner, score)| {
                let shown = score
                    .display
                    .clone()
                    .unwrap_or_else(|| chat::from_legacy(owner));
                let format = score
                    .format
                    .as_ref()
                    .or(objective.and_then(|o| o.format.as_ref()));
                SidebarLine {
                    name: self.format_for_team(owner, shown),
                    score: format_score(score.value, format),
                }
            })
            .collect();
        Some(Sidebar { title, lines })
    }

    fn tab_list(&self) -> TabList {
        let mut entries: Vec<(&Uuid, &TabEntry)> =
            self.tab.iter().filter(|(_, e)| e.listed).collect();
        let team_name = |e: &TabEntry| self.member_team.get(&e.name).cloned().unwrap_or_default();
        // PlayerTabOverlay.PLAYER_COMPARATOR
        entries.sort_by(|(_, a), (_, b)| {
            b.order
                .cmp(&a.order)
                .then_with(|| a.spectator.cmp(&b.spectator))
                .then_with(|| team_name(a).cmp(&team_name(b)))
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
        let rows = entries
            .into_iter()
            .take(80)
            .map(|(uuid, e)| {
                let mut name = match &e.display {
                    Some(d) => d.clone(),
                    None => self.format_for_team(&e.name, StyledText::plain(&e.name, chat::WHITE)),
                };
                if e.spectator {
                    for s in &mut name.spans {
                        s.italic = true;
                    }
                }
                TabRow {
                    uuid: *uuid,
                    name,
                    latency: e.latency,
                    spectator: e.spectator,
                    hat: e.hat,
                    skin: e.skin.clone(),
                }
            })
            .collect();
        TabList {
            header: self.header.clone(),
            footer: self.footer.clone(),
            rows,
        }
    }

    fn apply(&mut self, packet: &ClientboundGamePacket) -> Changed {
        let mut changed = Changed::default();
        match packet {
            ClientboundGamePacket::SetObjective(p) => {
                match &p.method {
                    c_set_objective::Method::Add {
                        display_name,
                        number_format,
                        ..
                    }
                    | c_set_objective::Method::Change {
                        display_name,
                        number_format,
                        ..
                    } => {
                        self.objectives.insert(
                            p.objective_name.clone(),
                            Objective {
                                title: styled(display_name),
                                format: objective_format(number_format),
                            },
                        );
                    }
                    c_set_objective::Method::Remove => {
                        self.objectives.remove(&p.objective_name);
                        self.scores.remove(&p.objective_name);
                        if self.sidebar.as_ref() == Some(&p.objective_name) {
                            self.sidebar = None;
                        }
                    }
                }
                changed.sidebar = true;
            }
            ClientboundGamePacket::SetDisplayObjective(p) if p.slot == DisplaySlot::Sidebar => {
                self.sidebar = (!p.objective_name.is_empty()).then(|| p.objective_name.clone());
                changed.sidebar = true;
            }
            ClientboundGamePacket::SetScore(p) => {
                self.scores
                    .entry(p.objective_name.clone())
                    .or_default()
                    .insert(
                        p.owner.clone(),
                        Score {
                            // a VarInt the game reads as signed
                            value: p.score as i32,
                            display: p.display.as_ref().map(styled),
                            format: p.number_format.clone(),
                        },
                    );
                changed.sidebar = self.sidebar.as_ref() == Some(&p.objective_name);
            }
            ClientboundGamePacket::ResetScore(p) => {
                match &p.objective_name {
                    Some(o) => {
                        if let Some(s) = self.scores.get_mut(o) {
                            s.remove(&p.owner);
                        }
                    }
                    None => {
                        for s in self.scores.values_mut() {
                            s.remove(&p.owner);
                        }
                    }
                }
                changed.sidebar = true;
            }
            ClientboundGamePacket::SetPlayerTeam(p) => {
                use c_set_player_team::Method;
                let params = |params: &c_set_player_team::Parameters| Team {
                    prefix: styled(&params.player_prefix),
                    suffix: styled(&params.player_suffix),
                    color: params.color.color(),
                };
                match &p.method {
                    Method::Add((ps, players)) => {
                        self.teams.insert(p.name.clone(), params(ps));
                        for m in players {
                            self.member_team.insert(m.clone(), p.name.clone());
                        }
                    }
                    Method::Change(ps) => {
                        self.teams.insert(p.name.clone(), params(ps));
                    }
                    Method::Remove => {
                        self.teams.remove(&p.name);
                        self.member_team.retain(|_, t| *t != p.name);
                    }
                    Method::Join(players) => {
                        for m in players {
                            self.member_team.insert(m.clone(), p.name.clone());
                        }
                    }
                    Method::Leave(players) => {
                        for m in players {
                            self.member_team.remove(m);
                        }
                    }
                }
                changed.sidebar = true;
            }
            ClientboundGamePacket::PlayerInfoUpdate(p) => {
                let a = &p.actions;
                for e in &p.entries {
                    let uuid = e.profile.uuid;
                    if a.add_player {
                        self.tab.insert(
                            uuid,
                            TabEntry {
                                name: e.profile.name.clone(),
                                display: None,
                                latency: 0,
                                spectator: false,
                                listed: false,
                                order: 0,
                                hat: true,
                                skin: skin_url(&e.profile.properties),
                            },
                        );
                    }
                    let Some(t) = self.tab.get_mut(&uuid) else {
                        continue;
                    };
                    if a.update_game_mode {
                        t.spectator = e.game_mode == azalea::core::game_type::GameMode::Spectator;
                    }
                    if a.update_listed {
                        t.listed = e.listed;
                    }
                    if a.update_latency {
                        t.latency = e.latency;
                    }
                    if a.update_display_name {
                        t.display = e.display_name.as_deref().map(styled);
                    }
                    if a.update_list_order {
                        t.order = e.list_order;
                    }
                    if a.update_hat {
                        t.hat = e.update_hat;
                    }
                }
            }
            ClientboundGamePacket::PlayerInfoRemove(p) => {
                for id in &p.profile_ids {
                    self.tab.remove(id);
                }
            }
            ClientboundGamePacket::TabList(p) => {
                let header = styled(&p.header);
                let footer = styled(&p.footer);
                self.header = if is_empty(&header) {
                    StyledText::default()
                } else {
                    header
                };
                self.footer = if is_empty(&footer) {
                    StyledText::default()
                } else {
                    footer
                };
                changed.footer = true;
            }
            _ => {}
        }
        changed
    }
}

fn relevant(packet: &ClientboundGamePacket) -> bool {
    matches!(
        packet,
        ClientboundGamePacket::Login(_)
            | ClientboundGamePacket::SetObjective(_)
            | ClientboundGamePacket::SetDisplayObjective(_)
            | ClientboundGamePacket::SetScore(_)
            | ClientboundGamePacket::ResetScore(_)
            | ClientboundGamePacket::SetPlayerTeam(_)
            | ClientboundGamePacket::PlayerInfoUpdate(_)
            | ClientboundGamePacket::PlayerInfoRemove(_)
            | ClientboundGamePacket::TabList(_)
    )
}

/// Keep track of a packet for an account's bot.
pub fn on_packet(account: Uuid, packet: &ClientboundGamePacket) -> Changed {
    if !relevant(packet) {
        return Changed::default();
    }
    let mut huds = HUDS.lock();
    if matches!(packet, ClientboundGamePacket::Login(_)) {
        // a new connection: nothing carries over
        huds.insert(account, Hud::default());
        return Changed {
            sidebar: true,
            footer: true,
        };
    }
    huds.entry(account).or_default().apply(packet)
}

/// Forget an account's scoreboard (it disconnected).
pub fn clear(account: Uuid) {
    HUDS.lock().remove(&account);
}

/// The sidebar the account's bot sees, if any.
pub fn sidebar(account: Uuid) -> Option<Sidebar> {
    HUDS.lock().get(&account)?.sidebar()
}

/// The account's tab list (only listed players, sorted like the game).
pub fn tab_list(account: Uuid) -> Option<TabList> {
    Some(HUDS.lock().get(&account)?.tab_list())
}

/// The tab list footer as plain text.
pub fn footer(account: Uuid) -> String {
    HUDS.lock()
        .get(&account)
        .map(|h| h.footer.to_plain())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sidebar_order_and_teams() {
        let mut hud = Hud {
            sidebar: Some("s".into()),
            ..Default::default()
        };
        hud.objectives.insert(
            "s".into(),
            Objective {
                title: StyledText::plain("byyiky", chat::WHITE),
                format: Some(NumberFormat::Blank),
            },
        );
        let scores = hud.scores.entry("s".into()).or_default();
        for (owner, value) in [("b", 3), ("A", 3), ("c", 5), ("#hidden", 9)] {
            scores.insert(
                owner.into(),
                Score {
                    value,
                    display: None,
                    format: None,
                },
            );
        }
        hud.teams.insert(
            "t".into(),
            Team {
                prefix: StyledText::plain("$ ", 0x55FF55),
                suffix: StyledText::plain(" 8K", chat::WHITE),
                color: None,
            },
        );
        hud.member_team.insert("c".into(), "t".into());
        let sidebar = hud.sidebar().unwrap();
        let lines = sidebar.plain_lines();
        assert_eq!(lines, vec!["$ c 8K", "A", "b"]);
        assert!(sidebar.lines[0].score.spans.is_empty());
    }

    #[test]
    fn skin_from_profile() {
        use azalea::auth::game_profile::{GameProfileProperties, ProfilePropertyValue};
        let json = r#"{"timestamp":1,"profileName":"Steve","textures":{"SKIN":{"url":"http://textures.minecraft.net/texture/abc123"}}}"#;
        let mut props = GameProfileProperties::default();
        props.map.insert(
            "textures".into(),
            ProfilePropertyValue {
                value: base64::engine::general_purpose::STANDARD.encode(json),
                signature: None,
            },
        );
        assert_eq!(
            skin_url(&props).as_deref(),
            Some("https://textures.minecraft.net/texture/abc123")
        );
        assert_eq!(skin_url(&GameProfileProperties::default()), None);
    }

    #[test]
    fn tab_list_header_and_order() {
        let mut hud = Hud::default();
        for (name, order, listed) in [
            ("bob", 0, true),
            ("Alice", 0, true),
            ("zed", 5, true),
            ("ghost", 9, false),
        ] {
            hud.tab.insert(
                Uuid::new_v4(),
                TabEntry {
                    name: name.into(),
                    display: None,
                    latency: 20,
                    spectator: false,
                    listed,
                    order,
                    hat: true,
                    skin: None,
                },
            );
        }
        hud.header = StyledText::plain("Donut SMP\n0 Players", 0x55FFFF);
        let list = hud.tab_list();
        let names: Vec<String> = list.rows.iter().map(|r| r.name.to_plain()).collect();
        assert_eq!(names, vec!["zed", "Alice", "bob"]);
        assert_eq!(list.header.to_plain(), "Donut SMP\n0 Players");
    }

    #[test]
    fn objective_format_workaround() {
        assert_eq!(objective_format(&NumberFormat::Blank), None);
        assert_eq!(
            objective_format(&NumberFormat::Styled {
                style: simdnbt::owned::Nbt::None
            }),
            Some(NumberFormat::Blank)
        );
    }
}
