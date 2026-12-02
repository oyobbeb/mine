//! The chat input box under the conversation, to the mockup's metrics (`chat-mockup-metrics.md`, "Input box"): the multi-line
//! input, then a row with attach, the profile chip, the model, effort and mode pickers, "Working · 41s", and stop (send while
//! no turn runs). Attachments and the `/` completions show above the input, inside the box. Paddings inside a 1 px edge use
//! [`glass::pad`].

use std::path::Path;

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, AppContext, ClipboardEntry, Context, Corner, Div, Entity, EntityInputHandler,
    Focusable, FontWeight, ImageFormat, InteractiveElement, Interactivity, IntoElement,
    ParentElement, PathPromptOptions, RenderOnce, SharedString, Stateful,
    StatefulInteractiveElement, StyleRefinement, Styled, Subscription, Window, div, px,
};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::menu::{DropdownMenu, PopupMenuItem};
use gpui_component::{Selectable, h_flex, v_flex};
use mine_core::chat::Content;
use mine_core::hooks::now_ms;
use mine_core::launch;
use mine_core::profiles::ProfileInfo;
use mine_core::session::{ChatInfo, SessionInfo, SessionState, View};

use super::{
    MODELS, MODES, add_paths, choice_label, completing, completions, effort_choices, pasted_image,
    should_send, turn_start, working_label,
};
use crate::actions::{CHAT_INPUT, CompleteChat, Paste, SendChat};
use crate::glass;
use crate::model::{Draft, Effect};
use crate::sidebar;
use crate::theme::{self, Theme, Tint};
use crate::workspace::Workspace;

/// The box's margin to the pane's sides and bottom, its padding (top, sides, bottom) and the gap between its rows.
const MARGIN: f32 = 16.;
const PAD_TOP: f32 = 12.;
const PAD_SIDE: f32 = 14.;
const PAD_BOTTOM: f32 = 10.;
const GAP: f32 = 10.;
/// The input's text: 14 px at line height 1.5. The mockup's textarea is two rows; it grows to `MAX_ROWS`, then scrolls.
const TEXT: f32 = 14.;
const TEXT_LINE: f32 = 21.;
const MIN_ROWS: usize = 2;
const MAX_ROWS: usize = 8;
const PLACEHOLDER: &str = "Message…";
/// The control row: 30 tall (the stop button), its items 6 apart, their text 12 px. A picker's line is `normal` for 12 px SF Pro,
/// 15 px, so it is 23 tall beside the 26 px profile chip (Ruling M-R3).
const ROW: f32 = 30.;
const ROW_GAP: f32 = 6.;
const SMALL: f32 = 12.;
const PICKER_LINE: f32 = 15.;
const ATTACH: f32 = 28.;
const STOP_SQUARE: f32 = 10.;
/// The most `/` completions shown at once; Tab takes the first.
const COMPLETIONS: usize = 8;

/// The input box of the attached chat session. Another session gets its own, with its draft (`Model::drafts`).
pub struct ChatInput {
    pub session: String,
    pub state: Entity<InputState>,
    pub attachments: Vec<Content>,
    /// Redraws the workspace when the `/` list can change.
    _changed: Subscription,
}

impl ChatInput {
    /// A box for `session` holding its `draft`.
    pub fn new(
        session: String,
        draft: Draft,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) -> ChatInput {
        let state = cx.new(|cx| {
            InputState::new(window, cx)
                .multi_line()
                .auto_grow(MIN_ROWS, MAX_ROWS)
                .placeholder(PLACEHOLDER)
        });
        let fresh = draft == Draft::default();
        let Draft {
            mut text,
            mut attachments,
        } = draft;
        if fresh {
            demo(&mut text, &mut attachments);
        }
        if !text.is_empty() {
            state.update(cx, |s, cx| s.insert(text.clone(), window, cx));
        }
        // The input redraws itself as it changes; the workspace only for the `/` list, while the text shows it or just stopped
        // showing it (fix round 1, M7).
        let mut listed = completing(&text);
        let changed = cx.subscribe(&state, move |_, state, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::Change) {
                let now = completing(&state.read(cx).value());
                if now || listed {
                    cx.notify();
                }
                listed = now;
            }
        });
        ChatInput {
            session,
            state,
            attachments,
            _changed: changed,
        }
    }

    fn text(&self, cx: &App) -> String {
        self.state.read(cx).value().to_string()
    }
}

/// Dev builds only: `MINE_APP_DEMO_INPUT` types its text into a box with no draft and `MINE_APP_DEMO_ATTACH` attaches its path, so the capture
/// script can show the `/` list and an attachment chip without keys or a drop (no automation, Ruling D-R4).
#[cfg(debug_assertions)]
fn demo(text: &mut String, attachments: &mut Vec<Content>) {
    if let Ok(demo) = std::env::var("MINE_APP_DEMO_INPUT") {
        text.push_str(&demo);
    }
    if let Some(path) = std::env::var_os("MINE_APP_DEMO_ATTACH") {
        add_paths(attachments, &[path.into()]);
    }
}

#[cfg(not(debug_assertions))]
fn demo(_: &mut String, _: &mut Vec<Content>) {}

impl Workspace {
    /// Makes the input box follow the attached session: one for a chat session, none otherwise. The box it replaces leaves its
    /// draft behind, and the new one takes its session's draft and focus.
    pub(crate) fn sync_chat_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let id = self.model.attached.clone();
        let id = id.filter(|_| self.model.chat_attached());
        if self.chat_input.as_ref().map(|i| &i.session) == id.as_ref() {
            return;
        }
        // A closed session's box leaves nothing behind, nor does one opened in a terminal.
        let old = self.chat_input.take();
        let chat = |id: &str| {
            self.model
                .session(id)
                .is_some_and(|s| s.meta.view == View::Chat)
        };
        if let Some(old) = old.filter(|old| chat(&old.session)) {
            let text = old.text(cx);
            let draft = Draft {
                text,
                attachments: old.attachments,
            };
            self.model.keep_draft(&old.session, draft);
        }
        if let Some(id) = id {
            let draft = self.model.take_draft(&id);
            let input = ChatInput::new(id, draft, window, cx);
            window.focus(&input.state.focus_handle(cx));
            self.chat_input = Some(input);
        }
    }

    /// The pane's own focus has the keys: only then do y and n answer (Ruling T8-R1). A click on the conversation puts focus
    /// there; the input box, an open picker menu or a context menu each have their own, where y and n type.
    pub(crate) fn chat_pane_focused(&self, window: &Window) -> bool {
        self.term.focus.is_focused(window)
    }

    /// A mouse-down of any button anywhere on the input box puts focus in its input, so the next key types (fix round 1, I1;
    /// final review I1): the box's padding, its control row and its chips included. It also keeps the pane under the box from taking focus.
    /// A left press on a card button does the same, so the next card can't be answered by a y or n meant for the box.
    pub(super) fn focus_chat_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(input) = &self.chat_input {
            window.focus(&input.state.focus_handle(cx));
        }
        window.prevent_default();
    }

    /// The attached chat session's live settings, as the daemon published them.
    fn chat_info(&self) -> Option<&ChatInfo> {
        let id = self.model.attached.as_deref()?;
        self.model.session(id)?.chat.as_ref()
    }

    fn chat_completions(&self, cx: &App) -> Vec<String> {
        let (Some(input), Some(info)) = (&self.chat_input, self.chat_info()) else {
            return Vec::new();
        };
        completions(&input.text(cx), &info.commands)
    }

    /// Enter: sends the text and the attachments and empties the box. While an input method composes, Enter is its own: it
    /// commits the composition (Review Focus 1). A blank box sends nothing.
    fn send_chat(&mut self, _: &SendChat, window: &mut Window, cx: &mut Context<Self>) {
        let Some(input) = &mut self.chat_input else {
            return cx.propagate();
        };
        let composing = input
            .state
            .update(cx, |s, cx| s.marked_text_range(window, cx).is_some());
        if !should_send("enter", false, composing) {
            return cx.propagate();
        }
        let text = input.text(cx);
        let effects = self.model.send_chat(&text, input.attachments.clone());
        if effects.is_empty() {
            return;
        }
        input.attachments.clear();
        input.state.update(cx, |s, cx| s.set_value("", window, cx));
        self.apply(effects);
        cx.notify();
    }

    /// Tab: the first `/` completion. With none, Tab is the input's own.
    fn complete_chat(&mut self, _: &CompleteChat, window: &mut Window, cx: &mut Context<Self>) {
        match self.chat_completions(cx).into_iter().next() {
            Some(command) => self.insert_command(&command, window, cx),
            None => cx.propagate(),
        }
    }

    /// Replaces the text with `command` and a space, which closes the list.
    fn insert_command(&mut self, command: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(input) = &self.chat_input {
            input.state.update(cx, |s, cx| {
                s.set_value("", window, cx);
                s.insert(format!("{command} "), window, cx);
            });
            cx.notify();
        }
    }

    /// ⌘V: an image on the clipboard becomes an attachment; one over 5 MB is refused in the message capsule under the pane
    /// (`Model::message`, as a daemon error shows). Anything else is the input's own paste.
    fn paste_chat(&mut self, _: &Paste, _: &mut Window, cx: &mut Context<Self>) {
        let image = cx.read_from_clipboard().and_then(|item| {
            item.entries().iter().find_map(|entry| match entry {
                ClipboardEntry::Image(image) if sendable(image.format) => {
                    Some(pasted_image(image.format.mime_type(), &image.bytes))
                }
                _ => None,
            })
        });
        match (image, &mut self.chat_input) {
            (Some(Ok(image)), Some(input)) => input.attachments.push(image),
            (Some(Err(why)), Some(_)) => self.model.message = Some(why.into()),
            _ => return cx.propagate(),
        }
        cx.notify();
    }

    /// Files dropped on the chat pane, or picked with "+": each path not attached yet, as given, becomes an attachment. mine never
    /// opens them.
    pub(crate) fn attach_paths(&mut self, paths: &[std::path::PathBuf], cx: &mut Context<Self>) {
        if let Some(input) = &mut self.chat_input {
            add_paths(&mut input.attachments, paths);
            cx.notify();
        }
    }

    /// The system's file picker, for "+".
    fn pick_attachments(&mut self, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Attach".into()),
        });
        cx.spawn(async move |this, cx| {
            // Cancelled, or the picker couldn't open.
            if let Ok(Ok(Some(paths))) = picked.await {
                let _ = this.update(cx, |ws, cx| ws.attach_paths(&paths, cx));
            }
        })
        .detach();
    }

    fn remove_attachment(&mut self, at: usize, cx: &mut Context<Self>) {
        if let Some(input) = self
            .chat_input
            .as_mut()
            .filter(|i| at < i.attachments.len())
        {
            input.attachments.remove(at);
            cx.notify();
        }
    }

    /// The attached chat is Working: the box shows "Working · 41s", ticking.
    pub(crate) fn chat_working(&self) -> bool {
        let id = self
            .model
            .attached
            .as_deref()
            .filter(|_| self.model.chat_attached());
        let state = id.and_then(|id| self.model.session(id)).map(|s| &s.state);
        matches!(state, Some(SessionState::Working))
    }
}

/// The image formats Claude takes.
fn sendable(format: ImageFormat) -> bool {
    matches!(
        format,
        ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::Gif | ImageFormat::Webp
    )
}

/// The input box, `MARGIN` in from the pane's sides and bottom (inside its 1 px edge). Nothing until a frame has made the input.
pub fn render(ws: &Workspace, cx: &mut Context<Workspace>) -> AnyElement {
    let t = theme::current(cx).clone();
    let session = ws
        .model
        .attached
        .as_deref()
        .and_then(|id| ws.model.session(id));
    let (Some(input), Some(session)) = (&ws.chat_input, session) else {
        return div().into_any_element();
    };
    let entity = cx.entity();
    let completions = ws.chat_completions(cx);
    glass::input_box(&t)
        .flex_shrink_0()
        .mx(glass::pad(MARGIN))
        .mb(glass::pad(MARGIN))
        .pt(glass::pad(PAD_TOP))
        .px(glass::pad(PAD_SIDE))
        .pb(glass::pad(PAD_BOTTOM))
        .flex()
        .flex_col()
        .gap(px(GAP))
        .key_context(CHAT_INPUT)
        // Any button: a right or middle click left to the pane would focus it, where y and n answer (T8-R1, review I1).
        .on_any_mouse_down(cx.listener(|ws, _, window, cx| ws.focus_chat_input(window, cx)))
        .on_action(cx.listener(Workspace::send_chat))
        .on_action(cx.listener(Workspace::complete_chat))
        .on_action(cx.listener(Workspace::paste_chat))
        .when(!completions.is_empty(), |b| {
            b.child(completion_list(&t, &entity, &completions))
        })
        .when(!input.attachments.is_empty(), |b| {
            b.child(attachment_chips(&t, &entity, &input.attachments))
        })
        .child(
            // The input lays its text out in the size it inherits; its own line height is set on it.
            div().text_size(px(TEXT)).child(
                Input::new(&input.state)
                    .appearance(false)
                    .text_size(px(TEXT))
                    .line_height(px(TEXT_LINE))
                    .px(px(2.))
                    .py(px(0.)),
            ),
        )
        .child(controls(&t, ws, &entity, session))
        .into_any_element()
}

/// Attach, the profile chip, the pickers, the spacer, the turn's time, and stop or send.
fn controls(t: &Theme, ws: &Workspace, entity: &Entity<Workspace>, s: &SessionInfo) -> Div {
    let info = s.chat.clone().unwrap_or(ChatInfo {
        model: None,
        mode: None,
        commands: Vec::new(),
        effort_locked: false,
    });
    let working = ws.chat_working();
    // A turn waiting on a request still runs: stop shows for it too.
    let running = working || s.state == SessionState::Approval;
    let items = ws.model.chat.as_ref().map(|c| c.transcript.items());
    let since = items.and_then(turn_start).filter(|_| working);
    let elapsed = since.map(|ms| now_ms().saturating_sub(ms) / 1000);
    let account = s.meta.account.as_deref();
    let profile = account.and_then(|a| launch::profile(&ws.model.profiles, a));
    let id = &s.meta.id;
    let model = Pick::new(id, "model", info.model.as_deref(), "Model", &MODELS);
    let mode = Pick::new(id, "mode", info.mode.as_deref(), "Mode", &MODES);
    let effort = match effort_choices(&info) {
        Ok(efforts) => {
            let effort = s.meta.effort.as_deref();
            let pick = Pick::new(id, "effort", effort, "Effort", efforts);
            pick.render(t, entity, |ws, v| ws.model.set_effort(v))
        }
        // Locked: not a control, and the reason in place of the value.
        Err(locked) => picker_capsule(t)
            .text_color(t.text_tertiary.hsla())
            .font_weight(t.secondary_weight)
            .child(locked)
            .into_any_element(),
    };
    h_flex()
        .h(px(ROW))
        .gap(px(ROW_GAP))
        .text_size(px(SMALL))
        .child(attach_button(t, entity))
        .children(profile.map(|p| profile_chip(t, p)))
        .child(model.render(t, entity, |ws, v| ws.model.set_model(v)))
        .child(effort)
        .child(mode.render(t, entity, |ws, v| ws.model.set_mode(v)))
        .child(open_in_terminal(t, entity))
        .child(div().flex_1())
        .children(elapsed.map(|secs| {
            div()
                .text_color(t.text_tertiary.hsla())
                .font_weight(t.secondary_weight)
                .child(working_label(secs))
        }))
        .child(if running {
            stop_button(t, entity)
        } else {
            send_button(t, entity)
        })
}

/// The session's profile, display only (U§3.2), as the task list shows it: 4 / 10 / 4 / 5 inside its edge around the 18 px chip.
/// The label's line is the pickers' 15 px, under the chip's 18, so the capsule is 26 tall (capture pass D2).
fn profile_chip(t: &Theme, p: &ProfileInfo) -> Div {
    glass::input_control(t, t.input_capsule)
        .flex()
        .items_center()
        .gap(px(6.))
        .pt(glass::pad(4.))
        .pr(glass::pad(10.))
        .pb(glass::pad(4.))
        .pl(glass::pad(5.))
        .line_height(px(PICKER_LINE))
        .child(sidebar::chip(p.chip.clone(), p.rgb()))
        .child(p.label.clone())
}

/// A picker capsule on the input box: 4 × 10 around a 15 px line, an [`glass::input_control`] of `input_capsule` (its 1 px edge
/// lights on hover, and is the dark ring).
fn picker_capsule(t: &Theme) -> Div {
    glass::input_control(t, t.input_capsule)
        .flex()
        .items_center()
        .py(glass::pad(4.))
        .px(glass::pad(10.))
        .line_height(px(PICKER_LINE))
        .text_color(t.text.hsla())
}

/// A picker: its element id, the value the daemon published (or `unset`'s word), and its choices.
struct Pick {
    id: String,
    shown: String,
    choices: &'static [&'static str],
}

impl Pick {
    /// Picker `what` of session `session`. The id names both, so an open menu can't carry over to another session (fix round
    /// 1, M5): gpui-component keeps a menu's state by its trigger's id.
    fn new(
        session: &str,
        what: &str,
        value: Option<&str>,
        unset: &str,
        choices: &'static [&'static str],
    ) -> Pick {
        let shown = value.map_or_else(|| unset.to_string(), choice_label);
        let id = format!("chat-{session}-{what}");
        Pick { id, shown, choices }
    }

    /// The capsule ("Opus ▾"), opening a menu of the choices above it with the shown one checked. A pick sends `set`'s message;
    /// the label follows once the daemon publishes the change.
    fn render(
        self,
        t: &Theme,
        entity: &Entity<Workspace>,
        set: fn(&Workspace, &str) -> Vec<Effect>,
    ) -> AnyElement {
        let id = SharedString::from(self.id);
        let trigger = picker_capsule(t).id(id).child(format!("{} ▾", self.shown));
        let trigger = glass::hover_edge(trigger, t.highlight);
        let (entity, shown, choices) = (entity.clone(), self.shown, self.choices);
        Picker(trigger)
            .dropdown_menu_with_anchor(Corner::BottomLeft, move |mut menu, _, _| {
                for &choice in choices {
                    let label = choice_label(choice);
                    let mark = if label == shown { "✓ " } else { "" };
                    let entity = entity.clone();
                    let item =
                        PopupMenuItem::new(format!("{mark}{label}")).on_click(move |_, _, cx| {
                            entity.update(cx, |ws, _| ws.apply(set(ws, choice)));
                        });
                    menu = menu.item(item);
                }
                menu
            })
            .into_any_element()
    }
}

/// "Open in terminal", a capsule like the pickers': continues the conversation in a terminal session, after asking (B§5.7). It's
/// for what a chat can't do, such as agent teams and `/login`.
fn open_in_terminal(t: &Theme, entity: &Entity<Workspace>) -> AnyElement {
    let entity = entity.clone();
    let button = picker_capsule(t)
        .id("chat-open-in-terminal")
        .child("Open in terminal")
        .on_click(move |_, window, cx| entity.update(cx, |ws, cx| ws.open_in_terminal(window, cx)));
    glass::hover_edge(button, t.highlight).into_any_element()
}

/// The round "+": a 28 px circle with the `attach` fill. It opens the file picker; a drop or a pasted image attaches too.
fn attach_button(t: &Theme, entity: &Entity<Workspace>) -> AnyElement {
    let entity = entity.clone();
    let button = round(t, ATTACH, t.attach)
        .id("chat-attach")
        .text_size(px(15.))
        .text_color(t.text_secondary.hsla())
        .font_weight(t.secondary_weight)
        .on_click(move |_, _, cx| entity.update(cx, |ws, cx| ws.pick_attachments(cx)))
        .child("+");
    glass::hover_edge(button, t.highlight).into_any_element()
}

/// Stop: a 30 px circle with a 10 px square. It stops the turn, as Esc does.
fn stop_button(t: &Theme, entity: &Entity<Workspace>) -> AnyElement {
    let entity = entity.clone();
    let square = div()
        .size(px(STOP_SQUARE))
        .rounded(px(2.))
        .bg(t.stop_glyph.hsla());
    let button = glass::stop_button(t)
        .size(px(ROW))
        .flex()
        .items_center()
        .justify_center()
        .id("chat-stop")
        .on_click(move |_, _, cx| entity.update(cx, |ws, _| ws.apply(ws.model.stop())))
        .child(square);
    glass::hover_edge(button, t.highlight).into_any_element()
}

/// Send, in stop's place while no turn runs (the mockup draws only the working state): the accent circle with an arrow.
fn send_button(t: &Theme, entity: &Entity<Workspace>) -> AnyElement {
    let entity = entity.clone();
    let button = glass::accent_capsule(t)
        .size(px(ROW))
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(15.))
        .font_weight(FontWeight::BOLD)
        .text_color(t.on_accent.hsla())
        .id("chat-send")
        .on_click(move |_, window, cx| {
            entity.update(cx, |ws, cx| ws.send_chat(&SendChat, window, cx));
        })
        .child("↑");
    glass::hover_edge(button, t.highlight).into_any_element()
}

/// A round control of `size`: an [`glass::input_control`] of `fill`.
fn round(t: &Theme, size: f32, fill: Tint) -> Div {
    glass::input_control(t, fill)
        .flex_shrink_0()
        .size(px(size))
        .flex()
        .items_center()
        .justify_center()
}

/// The `/` completions, the first lit (Tab takes it); a click takes any.
fn completion_list(t: &Theme, entity: &Entity<Workspace>, completions: &[String]) -> Div {
    let rows = completions.iter().take(COMPLETIONS).enumerate();
    let rows = rows.map(|(n, command)| {
        let (entity, take) = (entity.clone(), command.clone());
        completion_row(t, n == 0)
            .id(SharedString::from(format!("chat-complete-{command}")))
            .on_click(move |_, window, cx| {
                entity.update(cx, |ws, cx| ws.insert_command(&take, window, cx));
            })
            .child(command.clone())
    });
    v_flex().children(rows)
}

/// A `/` completion row. The lit one is an [`glass::input_control`] like the box's other controls, so it shows in every
/// palette: by its fill where that shows, by the edge ring in balanced and solid, where the fill is clear or the box's own
/// colour. The others keep a clear 1 px edge in the padding's place, so lighting a row moves nothing.
fn completion_row(t: &Theme, lit: bool) -> Div {
    let row = if lit {
        glass::input_control(t, t.input_capsule)
    } else {
        div().rounded_full().border_1()
    };
    row.px(px(9.))
        .py(px(3.))
        .cursor_pointer()
        .text_size(px(13.))
}

/// The attachments, each a capsule with its name and a ✕ that removes it.
fn attachment_chips(t: &Theme, entity: &Entity<Workspace>, attachments: &[Content]) -> Div {
    let chips = attachments.iter().enumerate().map(|(at, content)| {
        let entity = entity.clone();
        let remove = div()
            .id(("chat-detach", at))
            .cursor_pointer()
            .text_color(t.text_secondary.hsla())
            .font_weight(t.secondary_weight)
            .on_click(move |_, _, cx| entity.update(cx, |ws, cx| ws.remove_attachment(at, cx)))
            .child("✕");
        glass::input_control(t, t.input_capsule)
            .flex()
            .items_center()
            .gap(px(6.))
            .px(glass::pad(10.))
            .py(glass::pad(4.))
            .text_size(px(SMALL))
            .line_height(px(PICKER_LINE))
            .child(attachment_name(content))
            .child(remove)
    });
    h_flex().flex_wrap().gap(px(ROW_GAP)).children(chips)
}

/// A chip's name: a file's name only, or "Image" for a pasted one.
fn attachment_name(content: &Content) -> String {
    match content {
        Content::Path { path } => Path::new(path).file_name().map_or_else(
            || path.display().to_string(),
            |n| n.to_string_lossy().into(),
        ),
        Content::Image { .. } => "Image".into(),
        Content::Text { text } => text.clone(),
    }
}

/// A capsule that opens a gpui-component menu: `DropdownMenu` wants a `Selectable` trigger.
#[derive(IntoElement)]
struct Picker(Stateful<Div>);

impl RenderOnce for Picker {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        self.0
    }
}

impl Styled for Picker {
    fn style(&mut self) -> &mut StyleRefinement {
        self.0.style()
    }
}

impl InteractiveElement for Picker {
    fn interactivity(&mut self) -> &mut Interactivity {
        self.0.interactivity()
    }
}

impl Selectable for Picker {
    fn selected(self, _: bool) -> Self {
        self
    }

    fn is_selected(&self) -> bool {
        false
    }
}

impl DropdownMenu for Picker {}

#[cfg(test)]
mod tests {
    use super::*;

    /// Fix round 1 M8: the clipboard formats Claude takes (ruling 9), and nothing else.
    #[test]
    fn only_claude_s_image_formats_attach() {
        use ImageFormat::*;
        for format in [Png, Jpeg, Gif, Webp] {
            assert!(sendable(format), "{format:?}");
        }
        for format in [Svg, Bmp, Tiff] {
            assert!(!sendable(format), "{format:?}");
        }
    }

    /// Fix round 1 M8: a chip names a file by its name only (ruling 6), and a pasted image "Image".
    #[test]
    fn chips_name_files_only() {
        let path = Content::Path {
            path: "/Users/me/shop-front/src/checkout/total.rs".into(),
        };
        assert_eq!(attachment_name(&path), "total.rs");
        let root = Content::Path { path: "/".into() };
        assert_eq!(attachment_name(&root), "/");
        let image = mine_core::chat::image("image/png", b"\x89PNG");
        assert_eq!(attachment_name(&image), "Image");
    }

    /// Ledger 169: the lit `/` completion shows in balanced and solid too, by the controls' edge ring; the others' edge is clear.
    #[test]
    fn the_lit_completion_shows_in_every_palette() {
        let (dark, light) = (Theme::dark_glass(), Theme::light_glass());
        for th in [dark.opaque(), light.opaque(), dark, light] {
            let mut lit = completion_row(&th, true);
            assert_eq!(lit.style().border_color, Some(th.edge.hsla()));
            assert_eq!(completion_row(&th, false).style().border_color, None);
        }
    }

    /// Capture pass D2: the profile chip is 26 tall. Its label's line (15) sits under the 18 px chip, which with 4 + 4 inside the
    /// 1 px edge sets the height; GPUI's default line (1.618 × 12 ≈ 19.4) made it 28.
    #[test]
    fn the_profile_chip_is_26_tall() {
        use gpui::{AbsoluteLength, DefiniteLength};
        let profile = crate::model::profile(
            "claude-a",
            mine_core::profiles::ProfileKind::Claude,
            "personal",
            "#e5c07b",
        );
        let mut chip = profile_chip(&crate::theme::Theme::dark_clear(), &profile);
        let style = chip.style();
        let line = style.text.as_ref().and_then(|text| text.line_height);
        assert_eq!(
            line,
            Some(DefiniteLength::Absolute(AbsoluteLength::Pixels(px(
                PICKER_LINE
            ))))
        );
        let top = style.padding.top;
        assert_eq!(
            top,
            Some(DefiniteLength::Absolute(AbsoluteLength::Pixels(px(3.))))
        );
        // The line fits under the 18 px chip, so the chip sets the height: 1 + 3 + 18 + 3 + 1 = 26.
        const { assert!(PICKER_LINE <= 18.) };
    }
}
