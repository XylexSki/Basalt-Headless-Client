//! Reusable widgets, drawing helpers and responsive layout helpers.

use eframe::egui::{
    self, Align, Color32, CornerRadius, FontId, Layout, Response, RichText, Sense, Stroke,
    StrokeKind, TextFormat, Ui, Vec2, text::LayoutJob,
};

use super::{icons, theme};
use crate::{
    bot::{BotStatus, ItemView, LineKind},
    chat::{KIND_COLOR, StyledText},
};

// ---------------------------------------------------------------------------
// Responsive layout
// ---------------------------------------------------------------------------

/// Width below which pages switch to their single-column layout.
pub const NARROW: f32 = 760.0;

pub fn is_narrow(ui: &Ui) -> bool {
    ui.available_width() < NARROW
}

/// How many columns of at least `min_width` fit (1..=max).
pub fn fit_columns(ui: &Ui, min_width: f32, max: usize) -> usize {
    let spacing = ui.spacing().item_spacing.x;
    let n = ((ui.available_width() + spacing) / (min_width + spacing)).floor() as usize;
    n.clamp(1, max.max(1))
}

/// Two panes side by side when there's room, otherwise stacked.
pub fn two_panes(
    ui: &mut Ui,
    min_each: f32,
    left: impl FnOnce(&mut Ui),
    right: impl FnOnce(&mut Ui),
) {
    if fit_columns(ui, min_each, 2) >= 2 {
        ui.columns(2, |cols| {
            // columns are justified, which would also justify wrapped text
            cols[0].with_layout(Layout::top_down(Align::Min), left);
            cols[1].with_layout(Layout::top_down(Align::Min), right);
        });
    } else {
        left(ui);
        ui.add_space(10.0);
        right(ui);
    }
}

/// Like [`two_panes`], with one closure that gets the pane index (0 or 1),
/// for when both panes need the same mutable state.
pub fn two_panes_indexed(ui: &mut Ui, min_each: f32, mut pane: impl FnMut(&mut Ui, usize)) {
    if fit_columns(ui, min_each, 2) >= 2 {
        ui.columns(2, |cols| {
            cols[0].with_layout(Layout::top_down(Align::Min), |ui| pane(ui, 0));
            cols[1].with_layout(Layout::top_down(Align::Min), |ui| pane(ui, 1));
        });
    } else {
        pane(ui, 0);
        ui.add_space(10.0);
        pane(ui, 1);
    }
}

// ---------------------------------------------------------------------------
// Containers
// ---------------------------------------------------------------------------

/// A rounded card.
/// Space between a side panel's separator line and the content next to it.
pub const PANEL_GAP: f32 = 14.0;

/// Lay out `add` in what's left of `ui` after side panels, keeping `left`
/// and `right` points clear of their separator lines.
pub fn beside_panels<R>(ui: &mut Ui, left: f32, right: f32, add: impl FnOnce(&mut Ui) -> R) -> R {
    let mut rect = ui.available_rect_before_wrap();
    rect.min.x = (rect.min.x + left).min(rect.max.x);
    rect.max.x = (rect.max.x - right).max(rect.min.x);
    let layout = *ui.layout();
    ui.scope_builder(egui::UiBuilder::new().max_rect(rect).layout(layout), add)
        .inner
}

pub fn card<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    egui::Frame::new()
        .fill(theme::bg2())
        .stroke(Stroke::new(1.0, theme::border()))
        .corner_radius(theme::r_card())
        .inner_margin(theme::card_margin())
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        })
        .inner
}

/// A card with a title row (title on the left, optional actions on the
/// right).
pub fn titled_card<R>(
    ui: &mut Ui,
    title: &str,
    actions: impl FnOnce(&mut Ui),
    add: impl FnOnce(&mut Ui) -> R,
) -> R {
    card(ui, |ui| {
        ui.horizontal(|ui| {
            section_title(ui, title);
            ui.with_layout(Layout::right_to_left(Align::Center), actions);
        });
        ui.add_space(2.0);
        add(ui)
    })
}

/// A flat inset area (for consoles, editors and lists).
pub fn inset<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    egui::Frame::new()
        .fill(theme::bg0())
        .stroke(Stroke::new(1.0, theme::border()))
        .corner_radius(theme::r_small())
        .inner_margin(egui::Margin::same(8))
        .show(ui, add)
        .inner
}

pub fn page_header(ui: &mut Ui, icon: &str, title: &str, subtitle: &str) {
    page_header_with(ui, icon, title, subtitle, |_| {});
}

/// Page title with actions on the right (they move below the title on
/// narrow windows).
pub fn page_header_with(
    ui: &mut Ui,
    icon: &str,
    title: &str,
    subtitle: &str,
    actions: impl FnOnce(&mut Ui),
) {
    let narrow = is_narrow(ui);
    let title_block = |ui: &mut Ui| {
        ui.horizontal(|ui| {
            ui.label(RichText::new(icon).size(22.0).color(theme::accent()));
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                ui.label(
                    RichText::new(title)
                        .size(19.0)
                        .strong()
                        .color(theme::text()),
                );
                if !subtitle.is_empty() && !narrow {
                    ui.label(RichText::new(subtitle).size(12.5).color(theme::text_dim()));
                }
            });
        });
    };
    if narrow {
        title_block(ui);
        ui.horizontal_wrapped(actions);
    } else {
        ui.horizontal(|ui| {
            title_block(ui);
            ui.with_layout(Layout::right_to_left(Align::Center), actions);
        });
    }
    ui.add_space(10.0);
}

pub fn section_title(ui: &mut Ui, text: &str) {
    ui.label(
        RichText::new(text.to_uppercase())
            .size(11.0)
            .strong()
            .color(theme::text_faint()),
    );
}

pub fn hint(ui: &mut Ui, text: &str) {
    ui.add(egui::Label::new(RichText::new(text).size(12.0).color(theme::text_dim())).wrap());
}

/// A notice box (info / warning / error) with an icon.
pub fn notice(ui: &mut Ui, color: Color32, icon: &str, text: &str) {
    egui::Frame::new()
        .fill(theme::tint(color, 26))
        .stroke(Stroke::new(1.0, theme::tint(color, 90)))
        .corner_radius(theme::r_small())
        .inner_margin(egui::Margin::symmetric(10, 7))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(RichText::new(icon).color(color).size(15.0));
                ui.add(
                    egui::Label::new(RichText::new(text).color(theme::text()).size(12.5)).wrap(),
                );
            });
        });
}

// ---------------------------------------------------------------------------
// Buttons and small controls
// ---------------------------------------------------------------------------

/// Button with an icon in front of the label.
pub fn icon_button(ui: &mut Ui, icon: &str, label: &str) -> Response {
    ui.add(egui::Button::new(format!("{icon}  {label}")))
}

/// Small square icon-only button with a tooltip.
pub fn tool_button(ui: &mut Ui, icon: &str, tooltip: &str) -> Response {
    let h = ui.spacing().interact_size.y;
    ui.add(egui::Button::new(RichText::new(icon).size(15.0)).min_size(Vec2::new(h + 2.0, h)))
        .on_hover_text(tooltip)
}

/// An icon button that stays highlighted while what it toggles is on.
pub fn tool_toggle(ui: &mut Ui, on: bool, icon: &str, tooltip: &str) -> Response {
    let h = ui.spacing().interact_size.y;
    let color = if on { theme::accent() } else { theme::text() };
    ui.add(
        egui::Button::new(RichText::new(icon).size(15.0).color(color))
            .selected(on)
            .min_size(Vec2::new(h + 2.0, h)),
    )
    .on_hover_text(tooltip)
}

pub fn primary_button(ui: &mut Ui, label: &str) -> Response {
    primary_button_enabled(ui, true, label)
}

pub fn primary_button_enabled(ui: &mut Ui, enabled: bool, label: &str) -> Response {
    ui.add_enabled(
        enabled,
        egui::Button::new(RichText::new(label).color(theme::on_accent()).strong())
            .fill(theme::accent())
            .stroke(Stroke::new(1.0, theme::accent_hover())),
    )
}

pub fn danger_button(ui: &mut Ui, label: &str) -> Response {
    let e = theme::error();
    ui.add(
        egui::Button::new(RichText::new(label).color(e))
            .fill(theme::tint(e, 22))
            .stroke(Stroke::new(1.0, theme::tint(e, 90))),
    )
}

/// An on/off switch with a label.
pub fn toggle(ui: &mut Ui, on: &mut bool, label: &str) -> Response {
    let h = 18.0;
    let w = 32.0;
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), theme::prop(14.0), theme::text());
    let total = Vec2::new(
        w + 8.0 + galley.size().x,
        ui.spacing().interact_size.y.max(h),
    );
    let (rect, mut resp) = ui.allocate_exact_size(total, Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    let t = ui.ctx().animate_bool_responsive(resp.id, *on);
    let track = egui::Rect::from_min_size(
        egui::pos2(rect.left(), rect.center().y - h / 2.0),
        Vec2::new(w, h),
    );
    let painter = ui.painter();
    painter.rect_filled(
        track,
        CornerRadius::same(9),
        theme::mix(theme::bg4(), theme::accent(), t),
    );
    let knob_x = egui::lerp(track.left() + h / 2.0..=track.right() - h / 2.0, t);
    painter.circle_filled(
        egui::pos2(knob_x, track.center().y),
        h / 2.0 - 3.0,
        if *on {
            theme::on_accent()
        } else {
            theme::text_dim()
        },
    );
    let text_color = if ui.is_enabled() {
        theme::text()
    } else {
        theme::text_faint()
    };
    painter.galley(
        egui::pos2(track.right() + 8.0, rect.center().y - galley.size().y / 2.0),
        galley,
        text_color,
    );
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp
}

/// A row of mutually exclusive choices. Returns true when changed.
pub fn segmented<T: PartialEq + Copy>(ui: &mut Ui, value: &mut T, options: &[(T, &str)]) -> bool {
    let mut changed = false;
    egui::Frame::new()
        .fill(theme::bg3())
        .corner_radius(theme::r_small())
        .inner_margin(egui::Margin::same(2))
        .show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                for (opt, label) in options {
                    let selected = *value == *opt;
                    let text = RichText::new(*label).size(13.0).color(if selected {
                        theme::text()
                    } else {
                        theme::text_dim()
                    });
                    let button = egui::Button::new(text)
                        .fill(if selected {
                            theme::bg2()
                        } else {
                            Color32::TRANSPARENT
                        })
                        .stroke(if selected {
                            Stroke::new(1.0, theme::border())
                        } else {
                            Stroke::NONE
                        });
                    if ui.add(button).clicked() && !selected {
                        *value = *opt;
                        changed = true;
                    }
                }
            });
        });
    changed
}

/// A small colored label with a background.
pub fn pill(ui: &mut Ui, text: &str, color: Color32) -> Response {
    egui::Frame::new()
        .fill(theme::tint(color, 34))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(egui::Margin::symmetric(7, 1))
        .show(ui, |ui| {
            ui.label(RichText::new(text).size(11.5).color(color).strong());
        })
        .response
}

/// A colored dot.
pub fn dot(ui: &mut Ui, color: Color32, radius: f32) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(radius * 2.0 + 4.0), Sense::hover());
    ui.painter().circle_filled(rect.center(), radius, color);
    resp
}

pub fn status_color(status: &BotStatus) -> Color32 {
    match status {
        BotStatus::Online => theme::success(),
        BotStatus::Starting
        | BotStatus::Authenticating
        | BotStatus::Connecting
        | BotStatus::Joining => theme::info(),
        BotStatus::Reconnecting { .. } => theme::warning(),
        BotStatus::Disconnected { .. } => theme::text_faint(),
        BotStatus::Failed { .. } => theme::error(),
        BotStatus::Stopped => theme::text_faint(),
    }
}

pub fn line_color(kind: LineKind) -> Color32 {
    match kind {
        LineKind::Chat => theme::text(),
        LineKind::Input => theme::accent(),
        LineKind::Info => theme::text_dim(),
        LineKind::Success => theme::success(),
        LineKind::Warning => theme::warning(),
        LineKind::Error => theme::error(),
        LineKind::Script => theme::purple(),
    }
}

// ---------------------------------------------------------------------------
// Minecraft text
// ---------------------------------------------------------------------------

/// Lay out styled Minecraft text.
pub fn styled_job(text: &StyledText, default: Color32, font: FontId, wrap: f32) -> LayoutJob {
    let mut job = LayoutJob::default();
    append_styled(&mut job, text, default, font);
    job.wrap.max_width = wrap;
    job
}

pub fn append_styled(job: &mut LayoutJob, text: &StyledText, default: Color32, font: FontId) {
    append_styled_with(job, text, default, font, theme::mc_color);
}

/// Like [`append_styled`] with a custom color mapping (the 3D view uses the
/// exact Minecraft colors on its dark overlay).
pub fn append_styled_with(
    job: &mut LayoutJob,
    text: &StyledText,
    default: Color32,
    font: FontId,
    map: fn(u32) -> Color32,
) {
    for span in &text.spans {
        let color = if span.color == KIND_COLOR {
            default
        } else {
            map(span.color)
        };
        let mut fmt = TextFormat {
            font_id: font.clone(),
            color,
            italics: span.italic,
            ..Default::default()
        };
        if span.underlined {
            fmt.underline = Stroke::new(1.0, color);
        }
        if span.strikethrough {
            fmt.strikethrough = Stroke::new(1.0, color);
        }
        let text = if span.obfuscated {
            // show obfuscated text as blocks instead of random characters
            span.text
                .chars()
                .map(|c| if c.is_whitespace() { c } else { '▒' })
                .collect()
        } else {
            span.text.clone()
        };
        if span.bold {
            // egui has no bold for the default font; brighten it instead
            fmt.color = brighten(color);
        }
        job.append(&text, 0.0, fmt);
    }
}

fn brighten(c: Color32) -> Color32 {
    if theme::is_dark() {
        let f = |v: u8| v.saturating_add(((255 - v as u16) / 4) as u8);
        Color32::from_rgb(f(c.r()), f(c.g()), f(c.b()))
    } else {
        theme::mix(c, Color32::BLACK, 0.2)
    }
}

pub fn styled_label(ui: &mut Ui, text: &StyledText, default: Color32, size: f32) -> Response {
    let job = styled_job(text, default, theme::prop(size), ui.available_width());
    ui.label(job)
}

// ---------------------------------------------------------------------------
// Misc
// ---------------------------------------------------------------------------

/// Empty-state placeholder.
pub fn empty_state(ui: &mut Ui, icon: &str, title: &str, text: &str) {
    ui.add_space(24.0);
    ui.vertical_centered(|ui| {
        ui.label(RichText::new(icon).size(36.0).color(theme::text_faint()));
        ui.add_space(6.0);
        ui.label(
            RichText::new(title)
                .size(16.0)
                .strong()
                .color(theme::text_dim()),
        );
        ui.add_space(2.0);
        ui.add(egui::Label::new(RichText::new(text).size(12.5).color(theme::text_faint())).wrap());
    });
    ui.add_space(24.0);
}

/// A horizontal value bar (health, food, xp).
pub fn stat_bar(
    ui: &mut Ui,
    icon: &str,
    label: &str,
    value: f32,
    max: f32,
    color: Color32,
    text: &str,
) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(icon).color(color).size(15.0));
        ui.label(RichText::new(label).color(theme::text_dim()));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.label(RichText::new(text).color(theme::text()).monospace());
        });
    });
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 6.0), Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(3), theme::bg4());
    let frac = if max > 0.0 {
        (value / max).clamp(0.0, 1.0)
    } else {
        0.0
    };
    if frac > 0.0 {
        let mut fill = rect;
        fill.set_width(rect.width() * frac);
        painter.rect_filled(fill, CornerRadius::same(3), color);
    }
    ui.add_space(4.0);
}

pub fn key_value(ui: &mut Ui, key: &str, value: impl Into<String>) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(key).color(theme::text_dim()));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.add(
                egui::Label::new(RichText::new(value.into()).color(theme::text()).monospace())
                    .truncate(),
            );
        });
    });
}

// ---------------------------------------------------------------------------
// Items
// ---------------------------------------------------------------------------

/// A color that hints at what an item is made of.
pub fn item_color(id: &str) -> Color32 {
    theme::rgb(crate::view::colors::name_color(id))
}

/// Up to three letters that identify an item: "Diamond Sword" → "DSw".
pub fn item_abbrev(name: &str) -> String {
    let words: Vec<&str> = name
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    match words.len() {
        0 => "?".into(),
        1 => words[0].chars().take(3).collect(),
        _ => {
            let mut s: String = words[0].chars().take(1).collect();
            let last = words[words.len() - 1];
            s.extend(last.chars().take(2));
            s
        }
    }
}

pub const SLOT_SIZE: f32 = 42.0;

/// Draw an inventory slot. Returns the response (clickable).
pub fn item_slot(
    ui: &mut Ui,
    item: Option<&ItemView>,
    size: f32,
    highlight: Option<Color32>,
) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
    let painter = ui.painter_at(rect.expand(2.0));
    let hovered = resp.hovered();
    let bg = if hovered { theme::bg4() } else { theme::bg3() };
    painter.rect_filled(rect, theme::r_small(), bg);
    let border = highlight.unwrap_or(if hovered {
        theme::text_faint()
    } else {
        theme::border()
    });
    painter.rect_stroke(
        rect,
        theme::r_small(),
        Stroke::new(if highlight.is_some() { 2.0 } else { 1.0 }, border),
        StrokeKind::Inside,
    );
    if let Some(item) = item {
        draw_item(ui.ctx(), &painter, rect, item, size);
    }
    resp
}

/// Draw an item (icon or abbreviation, count, durability) inside `rect`.
pub fn draw_item(
    ctx: &egui::Context,
    painter: &egui::Painter,
    rect: egui::Rect,
    item: &ItemView,
    size: f32,
) {
    let inner = rect.shrink(size * 0.12);
    if let Some(tex) = super::item_icons::icon(ctx, &item.id) {
        painter.image(
            tex,
            inner,
            egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
            Color32::WHITE,
        );
        if item.enchanted {
            painter.rect_filled(
                inner,
                CornerRadius::same(3),
                theme::tint(theme::rgb(0xB06CFF), 40),
            );
        }
    } else {
        let color = item_color(&item.id);
        painter.rect_filled(inner, CornerRadius::same(4), theme::tint(color, 50));
        if item.enchanted {
            painter.rect_stroke(
                inner,
                CornerRadius::same(4),
                Stroke::new(1.5, theme::rgb(0xB06CFF)),
                StrokeKind::Inside,
            );
        }
        let name = item.plain_name();
        let label_color = item
            .name
            .spans
            .first()
            .filter(|s| item.custom_name && s.color != KIND_COLOR && s.color != 0xFFFFFF)
            .map(|s| theme::mc_color(s.color))
            .unwrap_or(if theme::is_dark() {
                color
            } else {
                theme::mix(color, Color32::BLACK, 0.45)
            });
        painter.text(
            rect.center() - Vec2::new(0.0, size * 0.06),
            egui::Align2::CENTER_CENTER,
            item_abbrev(&name),
            theme::prop(size * 0.30),
            label_color,
        );
    }
    if item.count > 1 {
        let pos = rect.right_bottom() - Vec2::new(size * 0.08, size * 0.04);
        let text = item.count.to_string();
        let font = theme::prop(size * 0.30);
        painter.text(
            pos + Vec2::splat(1.0),
            egui::Align2::RIGHT_BOTTOM,
            &text,
            font.clone(),
            Color32::from_black_alpha(200),
        );
        painter.text(pos, egui::Align2::RIGHT_BOTTOM, text, font, Color32::WHITE);
    }
    if let Some((damage, max)) = item.damage
        && damage > 0
        && max > 0
    {
        let frac = (1.0 - damage as f32 / max as f32).clamp(0.0, 1.0);
        let full = egui::Rect::from_min_size(
            rect.left_bottom() + Vec2::new(size * 0.12, -size * 0.16),
            Vec2::new(rect.width() - size * 0.24, size * 0.06),
        );
        painter.rect_filled(full, CornerRadius::ZERO, Color32::BLACK);
        let mut bar = full;
        bar.set_width(full.width() * frac);
        // vanilla's green → red durability hue
        let col: Color32 = egui::ecolor::Hsva::new(frac / 3.0, 1.0, 1.0, 1.0).into();
        painter.rect_filled(bar, CornerRadius::ZERO, col);
    }
}

/// Tooltip contents for an item.
pub fn item_tooltip(ui: &mut Ui, item: &ItemView, slot_label: &str) {
    ui.set_max_width(320.0);
    styled_label(ui, &item.name, theme::text(), 14.0);
    for line in &item.lore {
        styled_label(ui, line, theme::purple(), 12.5);
    }
    ui.add_space(4.0);
    ui.label(
        RichText::new(format!("{} × {}", item.count, item.id))
            .size(11.5)
            .color(theme::text_faint()),
    );
    if let Some((d, m)) = item.damage {
        ui.label(
            RichText::new(format!("Durability {}/{}", m - d, m))
                .size(11.5)
                .color(theme::text_faint()),
        );
    }
    if !slot_label.is_empty() {
        ui.label(
            RichText::new(slot_label)
                .size(11.5)
                .color(theme::text_faint()),
        );
    }
}

// ---------------------------------------------------------------------------
// Forms
// ---------------------------------------------------------------------------

/// A text field with a placeholder and an optional fixed width (clamped to
/// the space available).
pub fn text_field(ui: &mut Ui, value: &mut String, hint: &str, width: f32) -> Response {
    let width = width.min(ui.available_width()).max(60.0);
    ui.add(
        egui::TextEdit::singleline(value)
            .hint_text(hint)
            .desired_width(width),
    )
}

pub fn password_field(ui: &mut Ui, value: &mut String, hint: &str, width: f32) -> Response {
    let width = width.min(ui.available_width()).max(60.0);
    ui.add(
        egui::TextEdit::singleline(value)
            .hint_text(hint)
            .password(true)
            .desired_width(width),
    )
}

/// Label + widget rows in forms. On narrow layouts the label goes above.
pub fn form_row(ui: &mut Ui, label: &str, add: impl FnOnce(&mut Ui)) {
    if ui.available_width() < 360.0 {
        ui.label(RichText::new(label).color(theme::text_dim()).size(12.5));
        ui.horizontal_wrapped(add);
        ui.add_space(2.0);
    } else {
        ui.horizontal(|ui| {
            let h = ui.spacing().interact_size.y;
            ui.allocate_ui_with_layout(
                Vec2::new(150.0, h),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.set_min_width(150.0);
                    ui.add(
                        egui::Label::new(RichText::new(label).color(theme::text_dim())).truncate(),
                    );
                },
            );
            add(ui);
        });
    }
}

/// A switch with a title and a line of explanation under it.
pub fn setting_toggle(ui: &mut Ui, on: &mut bool, title: &str, description: &str) -> Response {
    let r = ui
        .vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            let r = toggle(ui, on, title);
            if !description.is_empty() {
                ui.horizontal(|ui| {
                    ui.add_space(40.0);
                    ui.add(
                        egui::Label::new(
                            RichText::new(description)
                                .size(12.0)
                                .color(theme::text_dim()),
                        )
                        .wrap(),
                    );
                });
            }
            r
        })
        .inner;
    ui.add_space(4.0);
    r
}

pub fn spinner_label(ui: &mut Ui, text: &str) {
    ui.horizontal(|ui| {
        ui.add(egui::Spinner::new().size(14.0));
        ui.label(RichText::new(text).color(theme::text_dim()));
    });
}

pub fn ok_err_icon(ok: Option<bool>) -> (&'static str, Color32) {
    match ok {
        Some(true) => (icons::CHECK_CIRCLE, theme::success()),
        Some(false) => (icons::X_CIRCLE, theme::error()),
        None => (icons::CIRCLE, theme::text_faint()),
    }
}

/// An RGB color picker button.
pub fn color_edit(ui: &mut Ui, rgb: &mut [u8; 3]) -> Response {
    let mut c = Color32::from_rgb(rgb[0], rgb[1], rgb[2]);
    let resp =
        egui::color_picker::color_edit_button_srgba(ui, &mut c, egui::color_picker::Alpha::Opaque);
    if resp.changed() {
        *rgb = [c.r(), c.g(), c.b()];
    }
    resp
}
