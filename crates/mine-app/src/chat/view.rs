//! Draws the attached chat session as a Liquid Glass conversation, to the user-approved mockup and its metrics
//! (`chat-mockup-metrics.md`): a bottom-anchored `gpui::list` of rows in a centered 720 px column, above the input box
//! ([`super::input`]). Paddings inside a 1 px edge use [`glass::pad`]; sizes are the mockup's rendered ones.

use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, Bounds, ClickEvent, Context, Div, Element, ElementId, Entity, ExternalPaths,
    FontWeight, GlobalElementId, Hsla, InspectorElementId, InteractiveElement, IntoElement,
    KeyDownEvent, LayoutId, MouseButton, ParentElement, Pixels, SharedString,
    StatefulInteractiveElement, Styled, Window, div, list, px, relative, rems,
};
use gpui_component::Theme as UiTheme;
use gpui_component::text::{TextView, TextViewStyle};
use gpui_component::{h_flex, v_flex};
use mine_core::chat::{Answered, Ask, Body, Item, Status};
use serde_json::Value;

use super::{Button, DiffLine, diff_lines, needs_submit, target, tool_line};
use crate::glass;
use crate::model::Effect;
use crate::terminal::FONT_FAMILY;
use crate::theme::{self, Theme, Tint};
use crate::workspace::Workspace;

/// The message column's widest, and the space between its rows.
const COLUMN: f32 = 720.;
const GAP: f32 = 14.;
/// The column's line height, as a multiple of each text's own size (the mockup's unitless `line-height: 1.55`).
const LINE: f32 = 1.55;
/// Mono text: tool names and targets, code, diff lines, the approval command.
const MONO: f32 = 12.5;
/// A tool card body's line height (1.7 × 12.5).
const CODE_LINE: f32 = 21.25;
/// The most lines an expanded tool card shows: a diff's first ones, an output's last.
const CARD_LINES: usize = 100;
/// How far a subagent's tool calls sit in from its card row: its status glyph (11.2 px in the 13 px UI font) and the 10 px gap, so
/// they line up under its title.
const NAME_INDENT: f32 = 21.;

/// The chat pane's content: the conversation, and below it the input box, so the last row is never under it (Ruling M-R1). Esc,
/// y and n reach `Model::chat_key` from the input, or from the pane's own focus, which is the terminal pane's (only one of them is
/// drawn) and which a click on the conversation takes. A card button gives focus to the input instead. A file dropped anywhere on
/// the pane is attached.
pub fn render(ws: &Workspace, cx: &mut Context<Workspace>) -> impl IntoElement {
    let entity = cx.entity();
    let conversation = ws.model.chat.as_ref().map(|_| {
        list(ws.chat_list.clone(), move |ix, window, cx| {
            row(&entity, ix, window, cx)
        })
        .flex_1()
        .min_h_0()
        .pt(glass::pad(24.))
        // Measured from the input box, not from the pane's edge.
        .pb(px(12.))
        .into_any_element()
    });
    v_flex()
        .size_full()
        .track_focus(&ws.term.focus)
        .on_key_down(cx.listener(|ws, ev: &KeyDownEvent, window, cx| ws.chat_key(ev, window, cx)))
        .on_drop(cx.listener(|ws, paths: &ExternalPaths, _, cx| ws.attach_paths(paths.paths(), cx)))
        .child(conversation.unwrap_or_else(|| div().flex_1().into_any_element()))
        .child(super::input::render(ws, cx))
}

impl Workspace {
    /// Esc, y and n in the chat pane, without modifiers. y and n answer only from the pane's own focus; anywhere else (the input
    /// box, a menu) they type (Ruling T8-R1). GPUI 0.2.2 gives a Korean input source's first ㅛ or ㅜ as `key` "y" / "n" with
    /// `key_char` from the Latin layout under the input method, before any composition starts, so the keystroke alone can't tell
    /// it from a Latin "y".
    fn chat_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = &ev.keystroke;
        if key.modifiers.modified() {
            return;
        }
        let on_pane = self.chat_pane_focused(window);
        let effects = self.model.chat_key(&key.key, on_pane);
        if !effects.is_empty() {
            self.apply(effects);
            cx.stop_propagation();
        }
    }

    /// Expands or collapses item `id`, or with `members` the subagent card it's in.
    fn chat_toggle(&mut self, id: &str, members: bool, cx: &mut Context<Self>) {
        let chat = self.model.chat.as_mut();
        let change = chat.and_then(|chat| match members {
            true => chat.toggle_members(id),
            false => chat.toggle(id),
        });
        if let Some(change) = change {
            self.apply(vec![Effect::List(change)]);
            cx.notify();
        }
    }

    /// A card button. A Question's pick shows at once; the row is visible, so the redraw measures it again.
    fn chat_press(&mut self, id: &str, button: Button, cx: &mut Context<Self>) {
        let effects = self.model.press(id, button);
        self.apply(effects);
        cx.notify();
    }
}

/// List row `ix`: one top-level item in the column, 14 px below the row above it.
fn row(ws: &Entity<Workspace>, ix: usize, window: &mut Window, cx: &mut App) -> AnyElement {
    let Some(row) = Row::read(ws, ix, window, cx) else {
        return div().into_any_element();
    };
    let body = row.body(ws, window, cx);
    frame(ix)
        .child(column(&row.t).child(body))
        .into_any_element()
}

/// A row's frame: the scroll area's sides and the 14 px above the row. GPUI's list reads only its top and bottom padding
/// (`elements/list.rs`), so each row carries the sides, and the column is min(720, pane − 64).
///
/// A block, not a flex row: the list measures a row with a definite width and a min-content height, and a flex row sizes its
/// height from its column laid out before its width is known, where GPUI's text doesn't wrap (`elements/text.rs:347`). Each
/// wrapped line of Markdown then went uncounted, and the last row ran under the input box (capture pass D1).
fn frame(ix: usize) -> Div {
    div()
        .w_full()
        .px(glass::pad(32.))
        .when(ix > 0, |this| this.pt(px(GAP)))
}

/// The message column: at most 720 wide and centered in its row by its margins, with the column's text.
fn column(t: &Theme) -> Div {
    v_flex()
        .w_full()
        .max_w(px(COLUMN))
        .mx_auto()
        .text_size(px(14.))
        .line_height(relative(LINE))
        .text_color(t.text.hsla())
}

/// What one row draws, copied out of the workspace so that drawing can borrow the window and the app.
struct Row {
    t: Theme,
    session: String,
    item: Item,
    /// A subagent card's members (Ruling T7-R3).
    members: Vec<Member>,
    expanded: bool,
    /// y and n answer this card: its request is the oldest open one, and the pane's own focus has the keys (Ruling T8-R1).
    keyed: bool,
    /// A Question card's picks so far, per question.
    picks: Vec<Vec<usize>>,
    /// When the next row started: how long a finished thought took.
    next_ms: Option<u64>,
}

/// One subagent of a card, with its items.
struct Member {
    item: Item,
    children: Vec<Item>,
    expanded: bool,
}

impl Row {
    fn read(ws: &Entity<Workspace>, ix: usize, window: &Window, cx: &App) -> Option<Row> {
        let ws = ws.read(cx);
        let chat = ws.model.chat.as_ref().filter(|chat| ix < chat.rows())?;
        let item = chat.row(ix).clone();
        let keyed = ws.chat_pane_focused(window)
            && chat.open_request().is_some_and(|open| {
                open.id == item.id && !matches!(open.body, Body::Question { .. })
            });
        let member = |m: &Item| Member {
            item: m.clone(),
            children: chat.children(&m.id).into_iter().cloned().collect(),
            expanded: chat.expanded.contains(&m.id),
        };
        let (members, picks) = match &item.body {
            Body::Subagent { .. } => (
                chat.members(ix).into_iter().map(member).collect(),
                Vec::new(),
            ),
            Body::Question { questions, .. } => {
                let picks = (0..questions.len()).map(|n| chat.picked(&item.id, n).to_vec());
                (Vec::new(), picks.collect())
            }
            _ => Default::default(),
        };
        Some(Row {
            t: theme::current(cx).clone(),
            session: ws.model.attached.clone().unwrap_or_default(),
            members,
            expanded: chat.expanded.contains(&item.id),
            keyed,
            picks,
            next_ms: (ix + 1 < chat.rows()).then(|| chat.row(ix + 1).ms),
            item,
        })
    }

    /// One id per (session, item, action), so hover and click state never carries over to another session or item.
    fn id(&self, action: &str) -> ElementId {
        self.id_of(&self.item.id, action)
    }

    /// The id of an action on item `item` of this row (a subagent card's member).
    fn id_of(&self, item: &str, action: &str) -> ElementId {
        ElementId::Name(format!("{}/{item}/{action}", self.session).into())
    }

    /// Expands or collapses item `id`, or with `members` the subagent card it's in.
    fn on_toggle(
        &self,
        ws: &Entity<Workspace>,
        id: &str,
        members: bool,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        let (ws, id) = (ws.clone(), id.to_string());
        move |_, _, cx| ws.update(cx, |ws, cx| ws.chat_toggle(&id, members, cx))
    }

    fn on_press(
        &self,
        ws: &Entity<Workspace>,
        button: Button,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        let (ws, id) = (ws.clone(), self.item.id.clone());
        move |_, _, cx| ws.update(cx, |ws, cx| ws.chat_press(&id, button, cx))
    }

    /// The item as its card (B§5.7).
    fn body(&self, ws: &Entity<Workspace>, window: &mut Window, cx: &mut App) -> AnyElement {
        let t = &self.t;
        match &self.item.body {
            Body::User {
                text,
                images,
                queued,
            } => self.bubble(text, *images, *queued),
            Body::Assistant { text, .. } => self.markdown("text", text, window, cx),
            Body::Thinking { text, done } => self.thinking(text, *done, ws),
            Body::Tool { .. } => self.tool(ws),
            Body::Subagent { .. } => self.subagents(ws),
            Body::Approval {
                tool,
                summary,
                input,
                suggestions,
                answer,
                ..
            } => match answer {
                None => self.approval(tool, summary, input, suggestions.is_some(), ws),
                Some(answer) => dim(t, approval_answered(answer, summary)),
            },
            Body::Question {
                questions, answer, ..
            } => match answer {
                None => self.question(questions, ws),
                Some(answer) => dim(t, question_answered(answer)),
            },
            Body::Plan { plan, answer, .. } => v_flex()
                .gap(px(GAP))
                .child(self.markdown("plan", plan, window, cx))
                .child(match answer {
                    None => self.plan_card(ws),
                    Some(answer) => dim(t, plan_answered(answer)),
                })
                .into_any_element(),
            Body::TurnEnd { error, .. } => v_flex()
                .gap(px(GAP))
                .child(div().h(px(1.)).bg(t.edge.hsla()))
                .when_some(error.as_ref(), |this, e| {
                    this.child(dim(t, format!("Error: {e}")))
                })
                .into_any_element(),
            Body::Note { text } => dim(t, text.clone()),
        }
    }

    /// A user message: right-aligned, at most 72 % of the column plus its padding (the mockup's content-box `max-width`). The row
    /// reaches 28 px left of the column and is padded 28 % of the column's width, which leaves exactly that room.
    fn bubble(&self, text: &str, images: u32, queued: bool) -> AnyElement {
        let t = &self.t;
        let color = if queued { t.text_secondary } else { t.text };
        let bubble = glass::bubble(t, queued)
            .flex()
            .flex_col()
            .min_w_0()
            .py(glass::pad(10.))
            .px(glass::pad(14.))
            .text_color(color.hsla())
            .when(queued, |b| b.font_weight(t.secondary_weight))
            .child(text.to_string())
            .when(images > 0, |b| {
                let label = if images == 1 {
                    "1 image".into()
                } else {
                    format!("{images} images")
                };
                b.child(div().text_color(t.text_tertiary.hsla()).child(label))
            })
            .when(queued, |b| {
                // ponytail: GPUI has no letter-spacing, so the mockup's 0.06 em is left out (as the task list's headers, Ruling G-R10).
                let label = div()
                    .mt(px(2.))
                    .text_size(px(11.))
                    .text_color(t.text_tertiary.hsla());
                b.child(label.child("QUEUED"))
            });
        h_flex()
            .ml(px(-28.))
            .pl(relative(0.28))
            .justify_end()
            .child(bubble)
            .into_any_element()
    }

    /// Markdown: an Assistant's text or a plan. Paragraphs sit 14 apart, like the column's rows; a code block is the command box's
    /// shape on the `scrim`. Inline code sits on `code_inline` ([`CodeInline`]), links take `accent_text` (`theme::install`).
    fn markdown(&self, what: &str, text: &str, window: &mut Window, cx: &mut App) -> AnyElement {
        let mut code = div()
            .bg(self.t.scrim.hsla())
            .rounded(px(10.))
            .px(px(12.))
            .py(px(8.));
        let style = TextViewStyle::default()
            .paragraph_gap(rems(GAP / f32::from(window.rem_size())))
            .code_block(code.style().clone());
        let view = TextView::markdown(self.id(what), text.to_string(), window, cx)
            .style(style)
            .w_full();
        CodeInline {
            child: view.into_any_element(),
            fill: self.t.code_inline.hsla(),
        }
        .into_any_element()
    }

    /// "▸ Thought for 4s", left-aligned and dim; it expands to the thinking.
    fn thinking(&self, text: &str, done: bool, ws: &Entity<Workspace>) -> AnyElement {
        let t = &self.t;
        let arrow = if self.expanded { "▾" } else { "▸" };
        let label = match (done, self.next_ms) {
            (false, _) => format!("{arrow} Thinking…"),
            (true, Some(next)) => {
                let secs = (next.saturating_sub(self.item.ms) + 500) / 1000;
                format!("{arrow} Thought for {secs}s")
            }
            (true, None) => format!("{arrow} Thought"),
        };
        let quiet = |d: Div| tertiary(t, d).px(px(4.)).text_size(px(MONO));
        v_flex()
            .items_start()
            .child(
                quiet(div())
                    .id(self.id("toggle"))
                    .cursor_pointer()
                    .on_click(self.on_toggle(ws, &self.item.id, false))
                    .child(label),
            )
            .when(self.expanded && !text.is_empty(), |this| {
                this.child(quiet(div()).child(text.to_string()))
            })
            .into_any_element()
    }

    /// A tool call: one 34 px row (name, target, status, time) that expands into a card with its diff, or its input and output.
    fn tool(&self, ws: &Entity<Workspace>) -> AnyElement {
        let t = &self.t;
        let Body::Tool {
            name,
            input,
            output,
            status,
            ..
        } = &self.item.body
        else {
            return div().into_any_element();
        };
        let (shown, target, state) = tool_line(&self.item).unwrap_or_default();
        let diff = diff_lines(name, input).filter(|_| self.expanded);
        let header = h_flex()
            .id(self.id("toggle"))
            .cursor_pointer()
            .on_click(self.on_toggle(ws, &self.item.id, false))
            .px(glass::pad(12.))
            .gap(px(10.))
            .text_size(px(12.))
            .child(mono(div()).font_weight(FontWeight::SEMIBOLD).child(shown))
            .child(
                mono(div())
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(t.text_secondary.hsla())
                    .font_weight(t.secondary_weight)
                    .child(target),
            )
            .map(|header| match &diff {
                // The Edit card's header counts its lines instead.
                Some(lines) => {
                    let added = lines
                        .iter()
                        .filter(|l| matches!(l, DiffLine::Added(_)))
                        .count();
                    header
                        .child(div().text_color(t.done.hsla()).child(format!("+{added}")))
                        .child(
                            div()
                                .text_color(t.error.hsla())
                                .child(format!("−{}", lines.len() - added)),
                        )
                }
                None => {
                    let (glyph, took) = state.split_once(' ').unwrap_or((&state, ""));
                    header
                        .child(
                            div()
                                .text_color(status_color(t, *status).hsla())
                                .child(glyph.to_string()),
                        )
                        .when(!took.is_empty(), |header| {
                            header.child(tertiary(t, div()).child(took.to_string()))
                        })
                }
            })
            .when(self.expanded, |header| {
                header.child(tertiary(t, div()).child("▾"))
            });
        if !self.expanded {
            let row = header.h(px(34.)).rounded(px(12.)).bg(t.scrim.hsla());
            return row
                .border_1()
                .border_color(t.edge.hsla())
                .into_any_element();
        }
        let body = match diff {
            Some(lines) => diff_body(t, &lines),
            None => output_body(t, name, input, output),
        };
        v_flex()
            .rounded(px(14.))
            .bg(t.scrim.hsla())
            .border_1()
            .border_color(t.edge.hsla())
            .overflow_hidden()
            // Inside the card's 1 px edge: the mockup's 34 px header row.
            .child(header.h(px(33.)))
            .child(body)
            .into_any_element()
    }

    /// Subagents started side by side, as the mockup's one card (Ruling T7-R3): "◐ 2 subagents ▸" (13 semibold) over a row per
    /// subagent with its status, title and "6 tools · 18s" (13). A row expands to its tool calls, under its title; the header
    /// expands or collapses them all. A lone subagent is the same card, "1 subagent" over its one row.
    fn subagents(&self, ws: &Entity<Workspace>) -> AnyElement {
        let t = &self.t;
        let statuses = self.members.iter().map(|m| status_of(&m.item));
        let status = statuses.fold(Status::Succeeded, |all, s| match (all, s) {
            (Status::Running, _) | (_, Status::Running) => Status::Running,
            (Status::Failed, _) | (_, Status::Failed) => Status::Failed,
            _ => Status::Succeeded,
        });
        let label = match self.members.len() {
            1 => "1 subagent".into(),
            n => format!("{n} subagents"),
        };
        let open = self.members.iter().any(|m| m.expanded);
        let header = h_flex()
            .id(self.id_of(&self.item.id, "members"))
            .cursor_pointer()
            .on_click(self.on_toggle(ws, &self.item.id, true))
            .gap(px(8.))
            .text_size(px(13.))
            .font_weight(FontWeight::SEMIBOLD)
            .child(
                div()
                    .text_color(status_color(t, status).hsla())
                    .child(status_glyph(status)),
            )
            .child(label)
            .child(div().flex_1())
            .child(
                tertiary(t, div())
                    .text_size(px(12.))
                    .font_weight(FontWeight::NORMAL)
                    .child(if open { "▾" } else { "▸" }),
            );
        let mut card = v_flex()
            .rounded(px(16.))
            .bg(t.subagent_card.hsla())
            .border_1()
            .border_color(t.edge.hsla())
            .px(glass::pad(14.))
            .py(glass::pad(12.))
            .gap(px(8.))
            .child(header);
        for m in &self.members {
            let row = child_row(t, &m.item, &m.children).map(|row| {
                row.id(self.id_of(&m.item.id, "toggle"))
                    .cursor_pointer()
                    .on_click(self.on_toggle(ws, &m.item.id, false))
            });
            card = card.children(row).when(m.expanded, |card| {
                let calls = m.children.iter().filter_map(|c| child_row(t, c, &[]));
                card.children(calls.map(|row| row.pl(px(NAME_INDENT))))
            });
        }
        card.into_any_element()
    }

    /// An open permission request: the tool, the command or path it's for, and Allow, Deny and (with suggestions) Always allow.
    fn approval(
        &self,
        tool: &str,
        summary: &str,
        input: &Value,
        always: bool,
        ws: &Entity<Workspace>,
    ) -> AnyElement {
        let t = &self.t;
        let command = Some(target(input)).filter(|c| !c.is_empty());
        let command = div()
            .px(px(12.))
            .py(px(8.))
            .rounded(px(10.))
            .bg(t.command.hsla())
            .font_family(FONT_FAMILY)
            .text_size(px(MONO))
            .text_color(t.accent_text.hsla())
            .child(command.unwrap_or_else(|| summary.to_string()));
        let buttons = h_flex()
            .gap(px(8.))
            .child(self.allow("Allow", Button::Allow, ws))
            .child(self.deny("Deny", ws))
            .when(always, |row| {
                let quiet = glass::pill(t, false)
                    .px(glass::pad(14.))
                    .text_color(t.text_secondary.hsla())
                    .font_weight(t.secondary_weight);
                row.child(self.button(
                    quiet,
                    "always",
                    "Always allow".into(),
                    None,
                    Button::Always,
                    ws,
                ))
            });
        card(t)
            .child(title(t, format!("Allow {tool}?")))
            .child(command)
            .child(buttons)
            .into_any_element()
    }

    /// The plan's buttons, under its Markdown.
    fn plan_card(&self, ws: &Entity<Workspace>) -> AnyElement {
        let buttons = h_flex()
            .gap(px(8.))
            .child(self.allow("Approve", Button::Allow, ws))
            .child(self.deny("Keep planning", ws));
        card(&self.t)
            .child(title(&self.t, "Approve the plan?".into()))
            .child(buttons)
            .into_any_element()
    }

    /// AskUserQuestion: each question with its options. A pick marks its option; with a multi-select question, or several, Submit
    /// shows once each has a pick. One single-select question answers on its pick.
    fn question(&self, questions: &[Ask], ws: &Entity<Workspace>) -> AnyElement {
        let t = &self.t;
        let mut card = card(t);
        for (n, q) in questions.iter().enumerate() {
            let picked = self.picks.get(n).map_or(&[][..], Vec::as_slice);
            let options = q.options.iter().enumerate().map(|(o, label)| {
                let on = picked.contains(&o);
                let color = if on { t.accent_text } else { t.text };
                let capsule = glass::clear_capsule(t)
                    .px(glass::pad(18.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(color.hsla());
                let label = if on {
                    format!("✓ {label}")
                } else {
                    label.clone()
                };
                let action = format!("pick-{n}-{o}");
                self.button(capsule, &action, label, None, Button::Pick(n, o), ws)
            });
            card = card
                .child(title(t, q.question.clone()))
                .child(h_flex().flex_wrap().gap(px(8.)).children(options));
        }
        let submit = needs_submit(questions);
        let complete = self.picks.iter().all(|p| !p.is_empty());
        card.when(submit && complete, |card| {
            card.child(h_flex().child(self.allow("Submit", Button::Submit, ws)))
        })
        .into_any_element()
    }

    /// The accent button (Allow, Approve, Submit), with the `y` hint on the card keys answer.
    fn allow(&self, label: &str, button: Button, ws: &Entity<Workspace>) -> AnyElement {
        let t = &self.t;
        let capsule = glass::accent_capsule(t)
            .px(glass::pad(18.))
            .text_color(t.on_accent.hsla())
            .font_weight(FontWeight::BOLD);
        let hint = self.keyed.then(|| kbd(t.accent_kbd, t.on_accent, "y"));
        self.button(capsule, "allow", label.into(), hint, button, ws)
    }

    /// The plain button (Deny, Keep planning), with the `n` hint on the card keys answer.
    fn deny(&self, label: &str, ws: &Entity<Workspace>) -> AnyElement {
        let t = &self.t;
        let capsule = glass::clear_capsule(t)
            .px(glass::pad(18.))
            .text_color(t.text.hsla())
            .font_weight(FontWeight::SEMIBOLD);
        let hint = self.keyed.then(|| kbd(t.kbd, t.text_secondary, "n"));
        self.button(capsule, "deny", label.into(), hint, Button::Deny, ws)
    }

    /// A card button: 13 px text, 7 px above and below inside its edge, the hint 6 px after the label. Hover lights its edge: the
    /// card's stack has no room for a fill in `balanced`.
    fn button(
        &self,
        capsule: Div,
        action: &str,
        label: String,
        hint: Option<Div>,
        button: Button,
        ws: &Entity<Workspace>,
    ) -> AnyElement {
        let button = capsule
            .id(self.id(action))
            .flex()
            .items_center()
            .gap(px(6.))
            .py(glass::pad(7.))
            .text_size(px(13.))
            // On the press, before the pane's own mouse-down: the pane never takes focus, so the next y or n types instead of
            // answering the next card, and the hints hide (T8-R1, the user's decision).
            .on_mouse_down(MouseButton::Left, {
                let ws = ws.clone();
                move |_, window, cx| ws.update(cx, |ws, cx| ws.focus_chat_input(window, cx))
            })
            .on_click(self.on_press(ws, button))
            .child(label)
            .children(hint);
        glass::hover_edge(button, self.t.highlight).into_any_element()
    }
}

/// A request card: the `row_pending` card, 14 × 16 inside, its parts 10 apart.
fn card(t: &Theme) -> Div {
    glass::pending_card(t)
        .flex()
        .flex_col()
        .px(glass::pad(16.))
        .py(glass::pad(14.))
        .gap(px(10.))
}

/// A request card's title: ◆ and the question, 14 semibold.
fn title(t: &Theme, text: String) -> Div {
    h_flex()
        .gap(px(8.))
        .text_size(px(14.))
        .font_weight(FontWeight::SEMIBOLD)
        .child(div().text_color(t.approval.hsla()).child("◆"))
        .child(text)
}

/// A key hint: an 18 px pill with its key, 11 semibold.
fn kbd(fill: Tint, color: Tint, key: &'static str) -> Div {
    div()
        .flex()
        .items_center()
        .justify_center()
        .min_w(px(18.))
        .h(px(18.))
        .px(px(5.))
        .rounded(px(9.))
        .bg(fill.hsla())
        .text_size(px(11.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(color.hsla())
        .child(key)
}

fn mono(d: Div) -> Div {
    d.font_family(FONT_FAMILY).text_size(px(MONO))
}

/// Tertiary text, one weight heavier in `clear` like all secondary text.
fn tertiary(t: &Theme, d: Div) -> Div {
    d.text_color(t.text_tertiary.hsla())
        .font_weight(t.secondary_weight)
}

/// A dim line: a Note, an answered request, a turn's error.
fn dim(t: &Theme, text: impl Into<SharedString>) -> AnyElement {
    tertiary(t, div())
        .px(px(4.))
        .text_size(px(MONO))
        .child(text.into())
        .into_any_element()
}

fn status_glyph(status: Status) -> &'static str {
    match status {
        Status::Running => "◐",
        Status::Succeeded => "✓",
        Status::Failed => "✗",
    }
}

fn status_color(t: &Theme, status: Status) -> Tint {
    match status {
        Status::Running => t.working,
        Status::Succeeded => t.done,
        Status::Failed => t.error,
    }
}

fn took(item: &Item) -> u64 {
    match item.body {
        Body::Tool { took_ms, .. } => took_ms.unwrap_or(0),
        _ => 0,
    }
}

fn status_of(item: &Item) -> Status {
    match item.body {
        Body::Subagent { status, .. } | Body::Tool { status, .. } => status,
        _ => Status::Succeeded,
    }
}

/// A line of a subagent card (13, gap 10): a subagent with "6 tools · 18s" from its `children`, or one of its tool calls with its
/// time. The time a finished subagent took runs to its latest item's end.
fn child_row(t: &Theme, item: &Item, children: &[Item]) -> Option<Div> {
    let (status, label, meta) = match &item.body {
        Body::Tool { status, .. } => {
            let (name, target, state) = tool_line(item)?;
            let took = state.split_once(' ').map_or("", |(_, took)| took);
            (*status, format!("{name} {target}"), took.to_string())
        }
        Body::Subagent { title, status } => {
            let tools = children
                .iter()
                .filter(|c| matches!(c.body, Body::Tool { .. }));
            let mut meta = match tools.count() {
                0 => String::new(),
                1 => "1 tool".into(),
                n => format!("{n} tools"),
            };
            let end = children.iter().map(|c| c.ms + took(c)).max();
            if let Some(ms) = end.filter(|_| *status != Status::Running) {
                let sep = if meta.is_empty() { "" } else { " · " };
                let secs = (ms.saturating_sub(item.ms) + 500) / 1000;
                meta.push_str(&format!("{sep}{secs}s"));
            }
            (*status, title.clone(), meta)
        }
        _ => return None,
    };
    let row = h_flex()
        .gap(px(10.))
        .text_size(px(13.))
        .child(
            div()
                .text_color(status_color(t, status).hsla())
                .child(status_glyph(status)),
        )
        .child(div().flex_1().min_w_0().truncate().child(label))
        .child(tertiary(t, div()).text_size(px(12.)).child(meta));
    Some(row)
}

/// Code as it's drawn: tabs as four spaces (spaces are kept as typed).
fn code(text: &str) -> String {
    text.replace('\t', "    ")
}

/// The mono body of an expanded tool card: 4 above, 8 below its last line.
fn card_body() -> Div {
    v_flex()
        .pt(px(4.))
        .pb(glass::pad(8.))
        .font_family(FONT_FAMILY)
        .text_size(px(MONO))
        .line_height(px(CODE_LINE))
}

/// A diff, each line tinted edge to edge: "− old" or "+ new" with one space after the sign and no gutter (Ruling M-R3).
fn diff_body(t: &Theme, lines: &[DiffLine]) -> Div {
    let shown = lines.iter().take(CARD_LINES).map(|line| {
        let (sign, text, fill, color) = match line {
            DiffLine::Removed(text) => ("−", text, t.diff_remove, t.diff_remove_text),
            DiffLine::Added(text) => ("+", text, t.diff_add, t.diff_add_text),
        };
        div()
            .px(glass::pad(14.))
            .bg(fill.hsla())
            .text_color(color.hsla())
            .child(format!("{sign} {}", code(text)))
    });
    card_body()
        .children(shown)
        .when(lines.len() > CARD_LINES, |body| {
            body.child(more(t, lines.len() - CARD_LINES))
        })
}

/// A tool's input (a Shell command as typed, anything else as JSON) and the last lines of its output.
fn output_body(t: &Theme, name: &str, input: &Value, output: &str) -> Div {
    let input = match name {
        "Bash" => target(input),
        _ => serde_json::to_string_pretty(input).unwrap_or_default(),
    };
    let lines: Vec<&str> = output.lines().collect();
    let cut = lines.len().saturating_sub(CARD_LINES);
    card_body()
        .gap(px(8.))
        .child(
            div()
                .px(glass::pad(14.))
                .text_color(t.text_secondary.hsla())
                .font_weight(t.secondary_weight)
                .child(code(&input)),
        )
        .when(cut > 0, |body| body.child(more(t, cut)))
        .when(!output.trim().is_empty(), |body| {
            let tail = code(&lines[cut..].join("\n"));
            body.child(div().px(glass::pad(14.)).child(tail))
        })
}

/// How many lines a tool card leaves out.
fn more(t: &Theme, n: usize) -> Div {
    let text = if n == 1 {
        "1 more line".into()
    } else {
        format!("{n} more lines")
    };
    tertiary(t, div()).px(glass::pad(14.)).child(text)
}

fn approval_answered(answer: &Answered, summary: &str) -> String {
    match answer {
        Answered::Allowed => format!("Allowed {summary}"),
        Answered::Always => format!("Always allowed {summary}"),
        Answered::Denied => format!("Denied {summary}"),
        Answered::Answers(_) | Answered::Cancelled => format!("Cancelled {summary}"),
    }
}

fn question_answered(answer: &Answered) -> String {
    match answer {
        Answered::Answers(labels) => format!("Answered: {}", labels.join(", ")),
        Answered::Allowed | Answered::Always => "Answered".into(),
        Answered::Denied => "Skipped".into(),
        Answered::Cancelled => "Cancelled".into(),
    }
}

fn plan_answered(answer: &Answered) -> String {
    match answer {
        Answered::Allowed | Answered::Always | Answered::Answers(_) => "Approved the plan".into(),
        Answered::Denied => "Kept planning".into(),
        Answered::Cancelled => "Cancelled".into(),
    }
}

/// Lays its child out with gpui-component's `accent` set to `fill`, then puts the old one back. TextView paints inline code on
/// `accent` and reads it only while it lays out (`text/node.rs:623` keeps the colour in its highlights for paint), so the menus that
/// hover on `accent` elsewhere keep gpui-component's own (Ruling T7-R2). It takes no layout of its own: the child's is its own.
struct CodeInline {
    child: AnyElement,
    fill: Hsla,
}

impl IntoElement for CodeInline {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for CodeInline {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let child = &mut self.child;
        let layout = swapped(cx, accent, self.fill, |cx| child.request_layout(window, cx));
        (layout, ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.child.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.child.paint(window, cx);
    }
}

/// gpui-component's `accent`, for [`CodeInline`]'s swap.
///
/// Invariant: nothing observes the `gpui_component::Theme` global. gpui-component observes only its `ThemeRegistry`, and mine-app
/// observes no global. Each `global_mut` notifies that global's observers, so the swap notifies twice per Markdown row per frame.
/// An `observe_global::<gpui_component::Theme>` that redraws (a picker of Task 8's, or a gpui-component update) would then redraw
/// every frame without end. If one lands, set `accent` once in `theme::install` instead, and give the menus their own hover.
fn accent(cx: &mut App) -> &mut Hsla {
    &mut UiTheme::global_mut(cx).accent
}

/// Runs `f` with the value at `slot` set to `value`, and puts the old one back after it, also when `f` panics.
fn swapped<C, T, R>(
    cx: &mut C,
    slot: fn(&mut C) -> &mut T,
    value: T,
    f: impl FnOnce(&mut C) -> R,
) -> R {
    let old = std::mem::replace(slot(cx), value);
    let out = catch_unwind(AssertUnwindSafe(|| f(cx)));
    *slot(cx) = old;
    out.unwrap_or_else(|panic| resume_unwind(panic))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Capture pass D1: a row is a block around its column, never a flex row. GPUI's list measures a row with a definite width and a
    /// min-content height, and a flex row sizes its height from its column laid out before its width is known; GPUI's text wraps
    /// only at a known width (gpui `elements/text.rs:347`), so every wrapped line of Markdown went uncounted and the last row ran
    /// under the input box. As a block, the column gets its width first and its height counts every line.
    #[test]
    fn rows_are_blocks_around_a_centered_column() {
        use gpui::{Display, Length};
        let mut frame = frame(1);
        assert_ne!(frame.style().display, Some(Display::Flex));
        let mut column = column(&Theme::dark_clear());
        let margin = column.style().margin.clone();
        assert_eq!(
            (margin.left, margin.right),
            (Some(Length::Auto), Some(Length::Auto))
        );
    }

    /// The swap `CodeInline` makes around a TextView's layout, on a stand-in for the app (the real `accent` needs a GPUI `App`).
    #[test]
    fn accent_is_swapped_only_while_the_markdown_lays_out() {
        struct Cx {
            accent: u8,
        }
        fn slot(cx: &mut Cx) -> &mut u8 {
            &mut cx.accent
        }
        let mut cx = Cx { accent: 1 };
        assert_eq!(swapped(&mut cx, slot, 2, |cx| cx.accent), 2);
        assert_eq!(cx.accent, 1);
        // A layout that panics still puts it back, and the panic goes on.
        let panicked = catch_unwind(AssertUnwindSafe(|| {
            swapped(&mut cx, slot, 3, |_| panic!("layout failed"))
        }));
        assert!(panicked.is_err());
        assert_eq!(cx.accent, 1);
    }
}
