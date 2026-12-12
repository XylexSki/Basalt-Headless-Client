//! Custom screens: Basalt's own information and confirmation screens, shown
//! over the 3D view (or as a small window on the other tabs) and printable in
//! the console.
//!
//! A screen is plain data ([`ScreenSpec`]): a title, some lines and a row of
//! buttons. Each bot has a stack of open screens ([`ScreenStack`]): a button
//! can open another screen on top (the stats screen's "Reset stats" opens a
//! confirmation) and closing one goes back to the one below. Everything a
//! screen does goes through [`ScreenStack::input`], which the view feeds with
//! keys and clicks, so the behaviour is the same wherever it's drawn.
//!
//! # Adding a screen
//!
//! 1. Write a function that builds it from the bot's state:
//!
//!    ```ignore
//!    fn my_screen(bot: &Bot) -> ScreenSpec {
//!        ScreenSpec::info("my-screen", "My screen")
//!            .heading("Numbers")
//!            .stat("Health", format!("{:.0}", bot.with_view(|v| v.health)))
//!            .button(Button::new("Close", Action::Back))
//!    }
//!    ```
//!
//! 2. Add a row for it to [`SCREENS`].
//!
//! It can then be opened with `.screen my-screen`, from a script with
//! `show_screen("my-screen")`, or from another screen's button with
//! [`Action::Open`]. Screens marked [`ScreenSpec::live`] are rebuilt every
//! second while open.
//!
//! Scripts and macros can also show screens without any Rust: `show_info`
//! and `confirm` in scripts, `.confirm <question>` in macros.

use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};

use crate::{bot::Bot, cancel::Cancel};

// ---------------------------------------------------------------------------
// What a screen is
// ---------------------------------------------------------------------------

/// What pressing a button (or Esc) does.
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    /// Close this screen and go back to the one below it.
    Back,
    /// Close every open screen.
    CloseAll,
    /// Open another screen (a name from [`SCREENS`]) on top of this one.
    Open(String),
    /// Answer the question this screen asks, and close it.
    Answer(bool),
    /// Run a client command (without the prefix, e.g. `disconnect`), then
    /// go back.
    Command(String),
    /// Send a chat message or `/command`, then go back.
    Chat(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Normal,
    /// The suggested choice.
    Primary,
    /// Something that can't be undone.
    Danger,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Button {
    pub label: String,
    pub action: Action,
    pub tone: Tone,
    /// A key that presses this button (e.g. `y`).
    pub key: Option<char>,
}

impl Button {
    pub fn new(label: impl Into<String>, action: Action) -> Self {
        Self {
            label: label.into(),
            action,
            tone: Tone::Normal,
            key: None,
        }
    }

    pub fn tone(mut self, tone: Tone) -> Self {
        self.tone = tone;
        self
    }

    pub fn key(mut self, key: char) -> Self {
        self.key = Some(key.to_ascii_lowercase());
        self
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Line {
    Heading(String),
    /// A name on the left and its value on the right.
    Stat { label: String, value: String },
    Text(String),
    Gap,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ScreenSpec {
    /// The name it's opened by (and rebuilt by, when `live`).
    pub name: String,
    pub title: String,
    pub lines: Vec<Line>,
    pub buttons: Vec<Button>,
    /// The button that's selected when the screen opens.
    pub default_button: usize,
    /// What Esc does.
    pub escape: Action,
    /// Rebuild the screen from the bot's state while it's open.
    pub live: bool,
}

impl ScreenSpec {
    /// A screen that shows information. Add lines and buttons to it.
    pub fn info(name: impl Into<String>, title: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            title: title.into(),
            lines: Vec::new(),
            buttons: Vec::new(),
            default_button: 0,
            escape: Action::Back,
            live: false,
        }
    }

    /// A screen that asks a yes/no question. `on_yes` is what the Yes button
    /// does; "No" (the default, like Esc) goes back.
    pub fn confirm(
        name: impl Into<String>,
        title: impl Into<String>,
        message: impl Into<String>,
        yes: Button,
    ) -> Self {
        let mut spec = Self::info(name, title).text(message);
        spec.buttons = vec![
            yes.key('y'),
            Button::new("No", Action::Back).key('n'),
        ];
        spec.default_button = 1;
        spec
    }

    /// A question whose answer someone is waiting for (see [`ask`]).
    pub fn question(title: impl Into<String>, message: impl Into<String>) -> Self {
        let mut spec = Self::info("question", title).text(message);
        spec.buttons = vec![
            Button::new("Yes", Action::Answer(true))
                .tone(Tone::Primary)
                .key('y'),
            Button::new("No", Action::Answer(false)).key('n'),
        ];
        spec.default_button = 1;
        spec.escape = Action::Answer(false);
        spec
    }

    pub fn heading(mut self, text: impl Into<String>) -> Self {
        if !self.lines.is_empty() {
            self.lines.push(Line::Gap);
        }
        self.lines.push(Line::Heading(text.into()));
        self
    }

    pub fn stat(mut self, label: impl Into<String>, value: impl Into<String>) -> Self {
        self.lines.push(Line::Stat {
            label: label.into(),
            value: value.into(),
        });
        self
    }

    pub fn text(mut self, text: impl Into<String>) -> Self {
        let text = text.into();
        for line in text.lines() {
            self.lines.push(Line::Text(line.to_owned()));
        }
        self
    }

    pub fn button(mut self, button: Button) -> Self {
        self.buttons.push(button);
        self
    }

    pub fn live(mut self) -> Self {
        self.live = true;
        self
    }

    /// The screen as lines of text, for the console.
    pub fn to_text(&self) -> Vec<String> {
        let mut out = vec![format!("— {} —", self.title)];
        for line in &self.lines {
            match line {
                Line::Heading(h) => out.push(format!("[{h}]")),
                Line::Stat { label, value } => out.push(format!("  {label}: {value}")),
                Line::Text(t) => out.push(t.clone()),
                Line::Gap => {}
            }
        }
        out
    }
}

// ---------------------------------------------------------------------------
// The open screens of one bot
// ---------------------------------------------------------------------------

/// Something a person did on a screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Input {
    /// Select the next / previous button (Tab, arrows).
    Next,
    Prev,
    /// Press the selected button (Enter, Space).
    Activate,
    Escape,
    /// A letter key: presses the button with that shortcut.
    Key(char),
    /// A click on a button.
    Click(usize),
}

/// What the caller has to do after an input (it has the bot; the stack is
/// only data).
#[derive(Clone, Debug, PartialEq)]
pub enum Effect {
    None,
    Open(String),
    Command(String),
    Chat(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct OpenScreen {
    pub spec: ScreenSpec,
    /// The selected button.
    pub selected: usize,
    /// The question this screen answers, if someone waits for it.
    question: Option<u64>,
}

#[derive(Debug, Default)]
pub struct ScreenStack {
    stack: Vec<OpenScreen>,
    next_question: u64,
    answers: HashMap<u64, bool>,
    /// Bumped on every change, so views know to redraw.
    revision: u64,
}

impl ScreenStack {
    pub fn top(&self) -> Option<&OpenScreen> {
        self.stack.last()
    }

    pub fn len(&self) -> usize {
        self.stack.len()
    }

    pub fn is_empty(&self) -> bool {
        self.stack.is_empty()
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    fn push(&mut self, spec: ScreenSpec, question: Option<u64>) {
        let selected = spec.default_button.min(spec.buttons.len().saturating_sub(1));
        self.stack.push(OpenScreen {
            spec,
            selected,
            question,
        });
        self.revision += 1;
    }

    /// Open a screen on top of the others. A screen that's already on top
    /// (same name) is replaced instead of stacked twice.
    pub fn open(&mut self, spec: ScreenSpec) {
        if let Some(top) = self.stack.last()
            && top.question.is_none()
            && top.spec.name == spec.name
        {
            self.stack.pop();
        }
        self.push(spec, None);
    }

    /// Open a question and return the ticket its answer is collected with.
    pub fn ask(&mut self, spec: ScreenSpec) -> u64 {
        self.next_question += 1;
        let id = self.next_question;
        self.push(spec, Some(id));
        id
    }

    /// The answer to a question, once it's given (taking it).
    pub fn take_answer(&mut self, question: u64) -> Option<bool> {
        self.answers.remove(&question)
    }

    /// Give up on a question (it timed out or was cancelled): its screen
    /// closes and no answer is kept.
    pub fn withdraw(&mut self, question: u64) {
        let before = self.stack.len();
        self.stack.retain(|s| s.question != Some(question));
        self.answers.remove(&question);
        if self.stack.len() != before {
            self.revision += 1;
        }
    }

    fn pop(&mut self, answer: Option<bool>) {
        if let Some(closed) = self.stack.pop() {
            // closing a question without answering it is a "no"
            if let Some(q) = closed.question {
                self.answers.insert(q, answer.unwrap_or(false));
            }
            self.revision += 1;
        }
    }

    /// Close everything; open questions are answered "no".
    pub fn close_all(&mut self) {
        while !self.stack.is_empty() {
            self.pop(None);
        }
    }

    /// Answer the question on top (from the console). Returns whether there
    /// was one.
    pub fn answer_top(&mut self, yes: bool) -> bool {
        if self.top().is_some_and(|s| s.question.is_some()) {
            self.pop(Some(yes));
            true
        } else {
            false
        }
    }

    /// Replace the top screen's contents (a live screen being rebuilt),
    /// keeping the selected button.
    pub fn refresh_top(&mut self, spec: ScreenSpec) {
        if let Some(top) = self.stack.last_mut()
            && top.spec.name == spec.name
            && top.spec != spec
        {
            top.selected = top.selected.min(spec.buttons.len().saturating_sub(1));
            top.spec = spec;
            self.revision += 1;
        }
    }

    fn perform(&mut self, action: Action) -> Effect {
        match action {
            Action::Back => {
                self.pop(None);
                Effect::None
            }
            Action::CloseAll => {
                self.close_all();
                Effect::None
            }
            Action::Open(name) => Effect::Open(name),
            Action::Answer(yes) => {
                self.pop(Some(yes));
                Effect::None
            }
            Action::Command(line) => {
                self.pop(None);
                Effect::Command(line)
            }
            Action::Chat(line) => {
                self.pop(None);
                Effect::Chat(line)
            }
        }
    }

    /// Apply an input to the top screen.
    pub fn input(&mut self, input: Input) -> Effect {
        let Some(top) = self.stack.last_mut() else {
            return Effect::None;
        };
        let count = top.spec.buttons.len();
        let action = match input {
            Input::Next | Input::Prev if count == 0 => return Effect::None,
            Input::Next => {
                top.selected = (top.selected + 1) % count;
                self.revision += 1;
                return Effect::None;
            }
            Input::Prev => {
                top.selected = (top.selected + count - 1) % count;
                self.revision += 1;
                return Effect::None;
            }
            Input::Escape => top.spec.escape.clone(),
            Input::Activate => match top.spec.buttons.get(top.selected) {
                Some(b) => b.action.clone(),
                // a screen without buttons closes on Enter
                None => top.spec.escape.clone(),
            },
            Input::Click(i) => match top.spec.buttons.get(i) {
                Some(b) => {
                    top.selected = i;
                    b.action.clone()
                }
                None => return Effect::None,
            },
            Input::Key(c) => {
                let c = c.to_ascii_lowercase();
                match top.spec.buttons.iter().position(|b| b.key == Some(c)) {
                    Some(i) => {
                        top.selected = i;
                        top.spec.buttons[i].action.clone()
                    }
                    None => return Effect::None,
                }
            }
        };
        self.perform(action)
    }
}

// ---------------------------------------------------------------------------
// The built-in screens
// ---------------------------------------------------------------------------

pub struct ScreenDef {
    pub name: &'static str,
    pub about: &'static str,
    pub build: fn(&Bot) -> ScreenSpec,
}

/// Every screen that can be opened by name. Add yours here.
pub const SCREENS: &[ScreenDef] = &[
    ScreenDef {
        name: "stats",
        about: "The bot's health, session and money statistics",
        build: stats_screen,
    },
    ScreenDef {
        name: "confirm-reset-stats",
        about: "Asks before resetting the account's money statistics",
        build: confirm_reset_stats,
    },
    ScreenDef {
        name: "confirm-disconnect",
        about: "Asks before disconnecting the bot",
        build: confirm_disconnect,
    },
];

/// Build a screen by name.
pub fn build(name: &str, bot: &Bot) -> Option<ScreenSpec> {
    let name = name.trim();
    SCREENS
        .iter()
        .find(|d| d.name.eq_ignore_ascii_case(name))
        .map(|d| (d.build)(bot))
}

fn stats_screen(bot: &Bot) -> ScreenSpec {
    let name = bot.username();
    let view = bot.view();
    let mut spec = ScreenSpec::info("stats", format!("Stats · {name}")).live();

    spec = spec.heading("Player");
    if view.in_world {
        let [x, y, z] = view.block_pos();
        spec = spec
            .stat("Health", format!("{:.0} / 20", view.health))
            .stat("Food", format!("{} / 20", view.food))
            .stat("Level", view.xp_level.to_string())
            .stat("Position", format!("{x}, {y}, {z}"))
            .stat("World", crate::util::pretty_id(&view.dimension));
        if let Some(ping) = view.ping {
            spec = spec.stat("Ping", format!("{ping} ms"));
        }
    } else {
        spec = spec.stat("Status", bot.status().label());
    }

    spec = spec
        .heading("Session")
        .stat("Server", bot.settings.read().server.clone());
    if let Some(started) = bot.session_started() {
        spec = spec.stat(
            "Online for",
            crate::donut::duration(started.elapsed().as_secs_f64()),
        );
    }
    let reconnects = bot.reconnects.load(std::sync::atomic::Ordering::Relaxed);
    if reconnects > 0 {
        spec = spec.stat("Reconnects", reconnects.to_string());
    }
    match crate::maintenance::state_of(bot.account_id) {
        crate::maintenance::State::Unknown => {}
        state => spec = spec.stat("Maintenance", state.label()),
    }

    let stats = crate::donut::stats_for(&bot.store.paths.data_dir, bot.account_id);
    if let Some(stats) = &stats {
        spec = spec.heading("Money");
        if let Some(money) = stats.money {
            spec = spec.stat("Balance", crate::donut::money(money));
        }
        spec = spec
            .stat("Made", crate::donut::money(stats.made))
            .stat("Spent", crate::donut::money(stats.spent))
            .stat("Profit", crate::donut::money(stats.profit()))
            .stat(
                "Profit / hour",
                crate::donut::money(stats.per_hour(stats.profit())),
            );
        let extra: Vec<_> = stats
            .values
            .iter()
            .filter(|v| v.kind != crate::donut::Kind::Money)
            .take(6)
            .collect();
        if !extra.is_empty() {
            spec = spec.heading("Scoreboard");
            for v in extra {
                spec = spec.stat(v.label.clone(), crate::donut::show(v.kind, v.value));
            }
        }
    }

    if stats.is_some() {
        spec = spec.button(
            Button::new("Reset stats", Action::Open("confirm-reset-stats".into())).key('r'),
        );
    }
    spec = spec
        .button(Button::new("Disconnect", Action::Open("confirm-disconnect".into())).key('d'))
        .button(Button::new("Close", Action::Back).tone(Tone::Primary));
    spec.default_button = spec.buttons.len() - 1;
    spec
}

fn confirm_reset_stats(bot: &Bot) -> ScreenSpec {
    ScreenSpec::confirm(
        "confirm-reset-stats",
        "Reset stats?",
        format!(
            "{}'s money statistics start again from zero.\nThis can't be undone.",
            bot.username()
        ),
        Button::new("Reset", Action::Command("resetstats".into())).tone(Tone::Danger),
    )
}

fn confirm_disconnect(bot: &Bot) -> ScreenSpec {
    ScreenSpec::confirm(
        "confirm-disconnect",
        "Disconnect?",
        format!(
            "{} leaves {} and stays disconnected.",
            bot.username(),
            bot.settings.read().server
        ),
        Button::new("Disconnect", Action::Command("disconnect".into())).tone(Tone::Danger),
    )
}

// ---------------------------------------------------------------------------
// Using screens on a bot
// ---------------------------------------------------------------------------

/// Open a screen on a bot.
pub fn open(bot: &Bot, spec: ScreenSpec) {
    bot.screens.lock().open(spec);
}

/// Open one of the screens in [`SCREENS`].
pub fn open_named(bot: &Bot, name: &str) -> anyhow::Result<()> {
    let spec = build(name, bot).ok_or_else(|| {
        anyhow::anyhow!(
            "no screen `{}` (there are: {})",
            name.trim(),
            SCREENS.iter().map(|d| d.name).collect::<Vec<_>>().join(", ")
        )
    })?;
    open(bot, spec);
    Ok(())
}

/// Close every screen of a bot (it disconnected or was removed). Questions
/// that are still open are answered "no".
pub fn close_all(bot: &Bot) {
    bot.screens.lock().close_all();
}

/// Rebuild the top screen if it's a live one, so its numbers stay current.
pub fn refresh(bot: &Bot) {
    let name = match bot.screens.lock().top() {
        Some(top) if top.spec.live => top.spec.name.clone(),
        _ => return,
    };
    // built without holding the lock: building reads the bot's state
    if let Some(spec) = build(&name, bot) {
        bot.screens.lock().refresh_top(spec);
    }
}

/// Feed an input to a bot's top screen and do what it asks for.
pub fn handle(bot: &Arc<Bot>, input: Input) {
    let effect = bot.screens.lock().input(input);
    match effect {
        Effect::None => {}
        Effect::Open(name) => {
            if let Err(e) = open_named(bot, &name) {
                bot.error(format!("{e:#}"));
            }
        }
        Effect::Command(line) => {
            let prefix = bot.store.read().settings.command_prefix.clone();
            let prefix = if prefix.is_empty() { ".".into() } else { prefix };
            bot.submit_line(&format!("{prefix}{line}"));
        }
        Effect::Chat(line) => bot.submit_line(&line),
    }
}

/// Ask a yes/no question on a bot's screen and wait for the answer. Gives
/// "no" when the time runs out, and an error if `cancel` fires first; either
/// way the question's screen is closed again.
pub async fn ask(
    bot: &Bot,
    title: &str,
    message: &str,
    timeout: Duration,
    cancel: &Cancel,
) -> anyhow::Result<bool> {
    let question = bot.screens.lock().ask(ScreenSpec::question(title, message));
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(answer) = bot.screens.lock().take_answer(question) {
            return Ok(answer);
        }
        if Instant::now() >= deadline || bot.is_removed() {
            bot.screens.lock().withdraw(question);
            return Ok(false);
        }
        if !cancel.sleep(Duration::from_millis(50)).await {
            bot.screens.lock().withdraw(question);
            anyhow::bail!("cancelled");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> ScreenSpec {
        ScreenSpec::info("sample", "Sample")
            .heading("Numbers")
            .stat("Health", "20")
            .text("two\nlines")
            .button(Button::new("One", Action::Open("other".into())).key('o'))
            .button(Button::new("Two", Action::Command("jump".into())))
            .button(Button::new("Close", Action::Back))
    }

    #[test]
    fn builders_make_the_expected_screens() {
        let s = sample();
        assert_eq!(s.lines.len(), 4);
        assert_eq!(
            s.to_text(),
            ["— Sample —", "[Numbers]", "  Health: 20", "two", "lines"]
        );
        // a confirmation: "No" is selected, Esc goes back, Y/N are shortcuts
        let c = ScreenSpec::confirm(
            "c",
            "Sure?",
            "Really?",
            Button::new("Do it", Action::Command("x".into())).tone(Tone::Danger),
        );
        assert_eq!(c.buttons.len(), 2);
        assert_eq!(c.default_button, 1);
        assert_eq!(c.buttons[1].action, Action::Back);
        assert_eq!((c.buttons[0].key, c.buttons[1].key), (Some('y'), Some('n')));
        assert_eq!(c.escape, Action::Back);
        let q = ScreenSpec::question("Sell?", "Sell everything?");
        assert_eq!(q.escape, Action::Answer(false));
    }

    #[test]
    fn navigation_wraps_and_buttons_act() {
        let mut stack = ScreenStack::default();
        assert_eq!(stack.input(Input::Activate), Effect::None, "nothing is open");
        stack.open(sample());
        assert_eq!(stack.top().unwrap().selected, 0);
        stack.input(Input::Prev);
        assert_eq!(stack.top().unwrap().selected, 2, "wraps backwards");
        stack.input(Input::Next);
        stack.input(Input::Next);
        assert_eq!(stack.top().unwrap().selected, 1);

        // a command button: the effect is handed back and the screen closes
        assert_eq!(stack.input(Input::Activate), Effect::Command("jump".into()));
        assert!(stack.is_empty());

        // a shortcut key and a click
        stack.open(sample());
        assert_eq!(stack.input(Input::Key('O')), Effect::Open("other".into()));
        assert_eq!(stack.len(), 1, "opening is left to the caller");
        assert_eq!(stack.input(Input::Key('z')), Effect::None);
        assert_eq!(stack.input(Input::Click(9)), Effect::None);
        assert_eq!(stack.input(Input::Click(2)), Effect::None);
        assert!(stack.is_empty(), "Close was clicked");
    }

    #[test]
    fn screens_stack_and_go_back() {
        let mut stack = ScreenStack::default();
        stack.open(sample());
        let confirm = ScreenSpec::confirm(
            "confirm",
            "Sure?",
            "Really?",
            Button::new("Yes", Action::Command("resetstats".into())),
        );
        stack.open(confirm.clone());
        assert_eq!(stack.len(), 2);
        assert_eq!(stack.top().unwrap().spec.title, "Sure?");
        assert_eq!(stack.top().unwrap().selected, 1, "No is the default");
        // Esc goes back to the screen below
        assert_eq!(stack.input(Input::Escape), Effect::None);
        assert_eq!(stack.top().unwrap().spec.name, "sample");
        // confirming runs the command and goes back too
        stack.open(confirm.clone());
        assert_eq!(stack.input(Input::Key('y')), Effect::Command("resetstats".into()));
        assert_eq!(stack.top().unwrap().spec.name, "sample");
        // opening the screen that's on top replaces it
        stack.open(sample());
        assert_eq!(stack.len(), 1);
        // close everything
        stack.open(confirm);
        stack.close_all();
        assert!(stack.is_empty());
    }

    #[test]
    fn questions_are_answered_once() {
        let mut stack = ScreenStack::default();
        let q = stack.ask(ScreenSpec::question("Sell?", "Sell everything?"));
        assert_eq!(stack.take_answer(q), None, "not answered yet");
        assert_eq!(stack.input(Input::Key('y')), Effect::None);
        assert!(stack.is_empty());
        assert_eq!(stack.take_answer(q), Some(true));
        assert_eq!(stack.take_answer(q), None, "taken");

        // Esc, Enter on the default button and closing everything all mean no
        let q = stack.ask(ScreenSpec::question("a", "b"));
        stack.input(Input::Escape);
        assert_eq!(stack.take_answer(q), Some(false));
        let q = stack.ask(ScreenSpec::question("a", "b"));
        stack.input(Input::Activate);
        assert_eq!(stack.take_answer(q), Some(false));
        let q1 = stack.ask(ScreenSpec::question("a", "b"));
        let q2 = stack.ask(ScreenSpec::question("c", "d"));
        stack.close_all();
        assert_eq!((stack.take_answer(q1), stack.take_answer(q2)), (Some(false), Some(false)));

        // answered from the console
        let q = stack.ask(ScreenSpec::question("a", "b"));
        assert!(stack.answer_top(true));
        assert_eq!(stack.take_answer(q), Some(true));
        stack.open(sample());
        assert!(!stack.answer_top(true), "the top screen isn't a question");

        // a withdrawn question (timed out) leaves nothing behind
        let q = stack.ask(ScreenSpec::question("a", "b"));
        assert_eq!(stack.len(), 2);
        stack.withdraw(q);
        assert_eq!(stack.len(), 1);
        assert_eq!(stack.take_answer(q), None);
    }

    #[test]
    fn live_screens_keep_their_selection_when_rebuilt() {
        let mut stack = ScreenStack::default();
        stack.open(sample());
        stack.input(Input::Next);
        let before = stack.revision();
        // unchanged contents: nothing to redraw
        stack.refresh_top(sample());
        assert_eq!(stack.revision(), before);
        let mut changed = sample().stat("Food", "18");
        stack.refresh_top(changed.clone());
        assert!(stack.revision() > before);
        assert_eq!(stack.top().unwrap().selected, 1);
        assert_eq!(stack.top().unwrap().spec.lines.len(), 5);
        // fewer buttons: the selection stays in range
        stack.input(Input::Next);
        changed.buttons.truncate(1);
        stack.refresh_top(changed);
        assert_eq!(stack.top().unwrap().selected, 0);
        // another screen's contents are never swapped in
        let other = ScreenSpec::info("other", "Other");
        stack.refresh_top(other);
        assert_eq!(stack.top().unwrap().spec.name, "sample");
    }

    #[test]
    fn asking_waits_for_the_answer_and_cleans_up() {
        let (store, bot) = crate::bot::test_bot("screens");
        let _ = store;
        // answered while waiting
        let waiter = {
            let bot = bot.clone();
            std::thread::spawn(move || {
                crate::runtime::block_on(ask(
                    &bot,
                    "Sell?",
                    "Sell everything?",
                    Duration::from_secs(10),
                    &Cancel::new(),
                ))
            })
        };
        let opened = Instant::now();
        while bot.screens.lock().is_empty() {
            assert!(opened.elapsed() < Duration::from_secs(5), "the question opens");
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(bot.screens.lock().top().unwrap().spec.title, "Sell?");
        handle(&bot, Input::Key('y'));
        assert!(waiter.join().unwrap().unwrap());
        assert!(bot.screens.lock().is_empty());

        // nobody answers: "no" after the timeout, and the screen is gone
        let answer = crate::runtime::block_on(ask(
            &bot,
            "Sell?",
            "Sell everything?",
            Duration::from_millis(150),
            &Cancel::new(),
        ));
        assert!(!answer.unwrap());
        assert!(bot.screens.lock().is_empty());

        // cancelled (the macro was stopped): an error, and the screen is gone
        let cancel = Cancel::new();
        cancel.cancel();
        let result = crate::runtime::block_on(ask(&bot, "a", "b", Duration::from_secs(10), &cancel));
        assert!(result.is_err());
        assert!(bot.screens.lock().is_empty());
    }

    #[test]
    fn built_in_screens_build_for_a_bot() {
        let (_store, bot) = crate::bot::test_bot("screens-builtin");
        for def in SCREENS {
            let spec = (def.build)(&bot);
            assert_eq!(spec.name, def.name, "a screen is opened by its own name");
            assert!(!spec.title.is_empty() && !spec.buttons.is_empty(), "{}", def.name);
            assert!(spec.default_button < spec.buttons.len());
            // every screen a button opens exists
            for b in &spec.buttons {
                if let Action::Open(target) = &b.action {
                    assert!(build(target, &bot).is_some(), "{} opens {target}", def.name);
                }
            }
        }
        assert!(build("STATS", &bot).is_some());
        assert!(build("nope", &bot).is_none());
        assert!(open_named(&bot, "nope").is_err());

        // stats → reset confirmation → back, through the same path the view uses
        open_named(&bot, "stats").unwrap();
        handle(&bot, Input::Key('d'));
        assert_eq!(bot.screens.lock().top().unwrap().spec.name, "confirm-disconnect");
        handle(&bot, Input::Escape);
        assert_eq!(bot.screens.lock().top().unwrap().spec.name, "stats");
        refresh(&bot);
        assert_eq!(bot.screens.lock().len(), 1);
        close_all(&bot);
        assert!(bot.screens.lock().is_empty());
    }
}
