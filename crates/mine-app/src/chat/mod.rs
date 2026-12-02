//! A chat session's conversation as the app draws it (B§5.7): its transcript cut into list rows, which rows are expanded, what a
//! Question card has picked so far, and the one-line and diff forms of tool calls. Pure state; [`view`] draws it.

pub mod input;
pub mod view;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use mine_core::chat::{Ask, Body, Content, Item, Status, Transcript, With, open_request};
use mine_core::session::ChatInfo;
use serde_json::Value;

/// The input box's pickers (U§3.3): Claude Code 2.1.332's models, efforts, and `--permission-mode` list without `dontAsk`.
pub const MODELS: [&str; 4] = ["fable", "opus", "sonnet", "haiku"];
pub const EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];
pub const MODES: [&str; 5] = ["manual", "acceptEdits", "plan", "auto", "bypassPermissions"];
/// The effort picker's text while the environment sets the effort.
pub const EFFORT_LOCKED: &str = "Set by CLAUDE_CODE_EFFORT_LEVEL";

/// Enter sends the message, unless Shift is held (a new line) or an input method is composing (Enter commits the composition).
pub fn should_send(key: &str, shift: bool, composing: bool) -> bool {
    key == "enter" && !shift && !composing
}

/// The commands a `/` at the start of the input completes to: with no space typed yet, each of `commands` that starts with what
/// follows the `/`, as `/command`, in list order.
pub fn completions(input: &str, commands: &[String]) -> Vec<String> {
    let Some(typed) = input.strip_prefix('/').filter(|_| completing(input)) else {
        return Vec::new();
    };
    let matching = commands.iter().filter(|c| c.starts_with(typed));
    matching.map(|c| format!("/{c}")).collect()
}

/// The text shows the `/` list: a `/` at the start and no space yet.
pub fn completing(input: &str) -> bool {
    input.starts_with('/') && !input.contains(char::is_whitespace)
}

/// The largest pasted image attached, in raw bytes (Claude's per-image limit), and what the user reads past it.
pub const IMAGE_MAX: usize = 5 * 1024 * 1024;
pub const IMAGE_TOO_BIG: &str = "Images over 5 MB can't be attached.";

/// A pasted image as an attachment, or why it can't be one.
pub fn pasted_image(media_type: &str, bytes: &[u8]) -> Result<Content, &'static str> {
    if bytes.len() > IMAGE_MAX {
        return Err(IMAGE_TOO_BIG);
    }
    Ok(mine_core::chat::image(media_type, bytes))
}

/// Attaches each of `paths` that isn't attached yet, as given (mine never opens it).
pub fn add_paths(attachments: &mut Vec<Content>, paths: &[PathBuf]) {
    for path in paths {
        let content = Content::Path { path: path.clone() };
        if !attachments.contains(&content) {
            attachments.push(content);
        }
    }
}

/// The efforts the picker offers, or why it is locked.
pub fn effort_choices(info: &ChatInfo) -> Result<&'static [&'static str], &'static str> {
    if info.effort_locked {
        Err(EFFORT_LOCKED)
    } else {
        Ok(&EFFORTS)
    }
}

/// A picker's label for a model, effort or mode: the model's family for a full model name, `manual` for the CLI's `default` mode,
/// and words for camel case ("acceptEdits" → "Accept edits").
pub fn choice_label(value: &str) -> String {
    let family = MODELS.into_iter().find(|m| value.contains(m));
    let value = match family.unwrap_or(value) {
        "default" => "manual",
        v => v,
    };
    let mut label = String::new();
    for (i, c) in value.chars().enumerate() {
        if i == 0 {
            label.extend(c.to_uppercase());
        } else if c.is_uppercase() {
            label.push(' ');
            label.extend(c.to_lowercase());
        } else {
            label.push(c);
        }
    }
    label
}

/// When the running turn started: its first item after the last TurnEnd that isn't a Note (as `mine_core::chat::mid_turn` counts).
pub fn turn_start(items: &[Item]) -> Option<u64> {
    let end = items
        .iter()
        .rposition(|i| matches!(i.body, Body::TurnEnd { .. }));
    let after = &items[end.map_or(0, |e| e + 1)..];
    let first = after.iter().find(|i| !matches!(i.body, Body::Note { .. }));
    first.map(|i| i.ms)
}

/// "Working · 41s", or with minutes "Working · 2m 5s".
pub fn working_label(secs: u64) -> String {
    match secs {
        0..60 => format!("Working · {secs}s"),
        _ => format!("Working · {}m {}s", secs / 60, secs % 60),
    }
}

/// How the conversation's list rows changed, for `gpui::ListState`'s `reset` and `splice`.
#[derive(Clone, Debug, PartialEq)]
pub enum ListChange {
    Reset(usize),
    Splice {
        at: usize,
        remove: usize,
        insert: usize,
    },
}

/// A button on a request card. On a Plan, Allow is Approve and Deny is Keep planning.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Button {
    Allow,
    Deny,
    Always,
    /// Option `.1` of question `.0`.
    Pick(usize, usize),
    Submit,
}

pub struct ChatState {
    pub transcript: Transcript,
    /// The Tool, Subagent and Thinking rows drawn expanded (for a subagent card, its members).
    pub expanded: HashSet<String>,
    /// The list rows in order, each the transcript indexes of its items: one top-level item, or a run of Subagents started side by
    /// side, which share one card (Ruling T7-R3).
    rows: Vec<Vec<usize>>,
    /// The row of each top-level item.
    row_of: HashMap<String, usize>,
    /// Parents that rows are waiting for: a child that came before its parent shows as a row until the parent comes.
    waiting: HashSet<String>,
    /// The options picked so far on Question cards: per item id, the picked option indexes of each question, in option order.
    picks: HashMap<String, Vec<Vec<usize>>>,
}

/// One row, changed in place.
fn splice(at: usize) -> ListChange {
    ListChange::Splice {
        at,
        remove: 1,
        insert: 1,
    }
}

fn is_subagent(item: &Item) -> bool {
    matches!(item.body, Body::Subagent { .. })
}

impl ChatState {
    /// The conversation from a `Transcript`, as one list reset. Diff tools show expanded.
    pub fn new(items: Vec<Item>) -> (ChatState, ListChange) {
        let mut chat = ChatState {
            transcript: Transcript::from_items(items),
            expanded: HashSet::new(),
            rows: Vec::new(),
            row_of: HashMap::new(),
            waiting: HashSet::new(),
            picks: HashMap::new(),
        };
        let diffs = chat.transcript.items().iter().filter(|i| is_diff(i));
        chat.expanded = diffs.map(|i| i.id.clone()).collect();
        let change = chat.rebuild();
        (chat, change)
    }

    /// A new or changed item. A top-level one is a row of its own, or joins the subagent card it was started next to; a
    /// subagent's item lives in its card, so it changes the card's row. A diff tool arrives expanded.
    pub fn apply(&mut self, item: Item) -> ListChange {
        let id = item.id.clone();
        let diff = is_diff(&item);
        let (at, new) = self.transcript.apply(item);
        if new && diff {
            self.expanded.insert(id.clone());
        }
        // ponytail: rare (the CLI sends a subagent's items after it), so the rows that waited for this item are rebuilt in one reset.
        if new && self.waiting.contains(&id) {
            return self.rebuild();
        }
        match self.row_for(&id) {
            Some(row) => splice(row),
            None => self.place(at),
        }
    }

    /// Text streamed into an open Assistant or Thinking item. `None` if there's no such item.
    pub fn delta(&mut self, item_id: &str, text: &str) -> Option<ListChange> {
        self.transcript.delta(item_id, text)?;
        self.row_for(item_id).map(splice)
    }

    /// Expands or collapses a Tool, Thinking or Subagent row (a subagent card's member). `None` for anything else.
    pub fn toggle(&mut self, id: &str) -> Option<ListChange> {
        let &row = self.row_of.get(id)?;
        let body = &self.transcript.get(id)?.body;
        if !matches!(
            body,
            Body::Tool { .. } | Body::Subagent { .. } | Body::Thinking { .. }
        ) {
            return None;
        }
        if !self.expanded.remove(id) {
            self.expanded.insert(id.into());
        }
        Some(splice(row))
    }

    /// The header of the subagent card that member `id` is in: collapses its members if any is expanded, else expands them all.
    /// `None` for anything else.
    pub fn toggle_members(&mut self, id: &str) -> Option<ListChange> {
        let &i = self.row_of.get(id)?;
        let ids: Vec<String> = self
            .members(i)
            .iter()
            .filter(|m| is_subagent(m))
            .map(|m| m.id.clone())
            .collect();
        if ids.is_empty() {
            return None;
        }
        if ids.iter().any(|id| self.expanded.contains(id)) {
            ids.iter().for_each(|id| {
                self.expanded.remove(id);
            });
        } else {
            self.expanded.extend(ids);
        }
        Some(splice(i))
    }

    pub fn rows(&self) -> usize {
        self.rows.len()
    }

    /// Row `i`'s item; a subagent card's first member.
    pub fn row(&self, i: usize) -> &Item {
        &self.transcript.items()[self.rows[i][0]]
    }

    /// Row `i`'s items: one, or a subagent card's members.
    pub fn members(&self, i: usize) -> Vec<&Item> {
        let items = self.transcript.items();
        self.rows[i].iter().map(|&at| &items[at]).collect()
    }

    /// The items grouped under `id`, in transcript order. The harness's own `SubagentHandback` call is left out of the card (the
    /// Task 2 quirk); the transcript keeps it.
    pub fn children(&self, id: &str) -> Vec<&Item> {
        let items = self.transcript.items().iter();
        let handback =
            |i: &Item| matches!(&i.body, Body::Tool { name, .. } if name == "SubagentHandback");
        let children = items.filter(|i| i.parent.as_deref() == Some(id));
        children.filter(|i| !handback(i)).collect()
    }

    /// The oldest open Approval, Question, or Plan.
    pub fn open_request(&self) -> Option<&Item> {
        let mut items = self.transcript.items().iter();
        items.find(|i| open_request(i).is_some())
    }

    /// The rows from the whole transcript: each top-level item (no parent, or a parent that hasn't come) in order.
    fn rebuild(&mut self) -> ListChange {
        self.rows.clear();
        self.row_of.clear();
        self.waiting.clear();
        let items = self.transcript.items();
        let top = (0..items.len()).filter(|&at| {
            let parent = items[at].parent.as_deref();
            parent.is_none_or(|p| self.transcript.get(p).is_none())
        });
        for at in top.collect::<Vec<_>>() {
            self.place(at);
        }
        ListChange::Reset(self.rows.len())
    }

    /// Adds top-level item `at` as the last row, or to the last row's card when both are Subagents.
    fn place(&mut self, at: usize) -> ListChange {
        let item = &self.transcript.items()[at];
        let (id, parent) = (item.id.clone(), item.parent.clone());
        let last = self.rows.len().checked_sub(1);
        let joins = is_subagent(item) && last.is_some_and(|row| is_subagent(self.row(row)));
        // A child whose parent hasn't come shows as a row until it does.
        self.waiting.extend(parent);
        match last.filter(|_| joins) {
            Some(row) => {
                self.rows[row].push(at);
                self.row_of.insert(id, row);
                splice(row)
            }
            None => {
                let row = self.rows.len();
                self.rows.push(vec![at]);
                self.row_of.insert(id, row);
                ListChange::Splice {
                    at: row,
                    remove: 0,
                    insert: 1,
                }
            }
        }
    }

    /// The row an item shows in: its own, or the card of the top-level item it's grouped under.
    fn row_for<'a>(&'a self, mut id: &'a str) -> Option<usize> {
        // ponytail: subagents nest a level or two; a parent loop in a broken transcript stops here rather than spinning.
        for _ in 0..16 {
            if let Some(&row) = self.row_of.get(id) {
                return Some(row);
            }
            id = self.transcript.get(id)?.parent.as_deref()?;
        }
        None
    }

    /// The questions of open Question `id`.
    fn questions(&self, id: &str) -> Option<&[Ask]> {
        match &self.transcript.get(id)?.body {
            Body::Question {
                questions,
                answer: None,
                ..
            } => Some(questions),
            _ => None,
        }
    }

    /// The options picked on question `question` of Question card `id`.
    pub fn picked(&self, id: &str, question: usize) -> &[usize] {
        let picks = self.picks.get(id).and_then(|p| p.get(question));
        picks.map_or(&[], Vec::as_slice)
    }

    /// Picks option `option` of question `question` on open Question card `id`: a multi-select question toggles it, any other takes
    /// it in place of its last pick. A card of one single-select question returns its answer, to send now; any other card sends
    /// from its Submit ([`ChatState::answers`]), so its picks can change until then (Ruling T7-R5).
    pub fn pick(&mut self, id: &str, question: usize, option: usize) -> Option<With> {
        let questions = self.questions(id)?;
        let ask = questions
            .get(question)
            .filter(|q| option < q.options.len())?;
        let (multi, count, submit) = (ask.multi, questions.len(), needs_submit(questions));
        let picks = self.picks.entry(id.into()).or_default();
        picks.resize(count, Vec::new());
        let picked = &mut picks[question];
        match picked.binary_search(&option) {
            Ok(at) if multi => {
                picked.remove(at);
            }
            Err(at) if multi => picked.insert(at, option),
            _ => *picked = vec![option],
        }
        self.answers(id).filter(|_| !submit)
    }

    /// The answer of Question card `id` once every question has a pick: one label per question in order, a multi-select's
    /// joined with ", " in option order.
    pub fn answers(&self, id: &str) -> Option<With> {
        let questions = self.questions(id)?;
        let labels = questions.iter().enumerate().map(|(n, q)| {
            let picked = self.picked(id, n);
            let labels: Vec<&str> = picked.iter().map(|&o| q.options[o].as_str()).collect();
            (!labels.is_empty()).then(|| labels.join(", "))
        });
        labels.collect::<Option<Vec<_>>>().map(With::Answers)
    }
}

/// A Question card sends from a Submit unless it is one single-select question, which sends on its pick (Ruling T7-R5).
pub fn needs_submit(questions: &[Ask]) -> bool {
    !matches!(questions, [only] if !only.multi)
}

/// An Edit, MultiEdit or Write call, which shows as a diff.
fn is_diff(item: &Item) -> bool {
    matches!(&item.body, Body::Tool { name, input, .. } if diff_lines(name, input).is_some())
}

/// A Tool item's one line: its name ("Shell" for Bash), its main argument, and its status with how long it took (`"✓ 3.2s"`,
/// `"✗ 0.4s"`, or `"…"` while it runs). `None` for anything but a Tool.
pub fn tool_line(item: &Item) -> Option<(String, String, String)> {
    let Body::Tool {
        name,
        input,
        status,
        took_ms,
        ..
    } = &item.body
    else {
        return None;
    };
    let shown = if name == "Bash" { "Shell" } else { name };
    let secs = |ms: &u64| format!("{:.1}s", *ms as f64 / 1000.0);
    let state = match (status, took_ms) {
        (Status::Running, _) => "…".into(),
        (Status::Succeeded, ms) => format!("✓ {}", ms.as_ref().map_or(String::new(), secs)),
        (Status::Failed, ms) => format!("✗ {}", ms.as_ref().map_or(String::new(), secs)),
    };
    Some((shown.into(), target(input), state.trim_end().into()))
}

/// A tool call's main argument: the command, path, pattern or address its input names first, else nothing.
pub fn target(input: &Value) -> String {
    const KEYS: [&str; 7] = [
        "command",
        "file_path",
        "notebook_path",
        "pattern",
        "path",
        "url",
        "query",
    ];
    let arg = KEYS.iter().find_map(|k| input.get(k)?.as_str());
    arg.unwrap_or_default().into()
}

/// A line of an Edit or Write diff.
#[derive(Clone, Debug, PartialEq)]
pub enum DiffLine {
    Removed(String),
    Added(String),
}

/// What an Edit, MultiEdit or Write changes: each edit's old lines removed, then its new lines added; a Write's whole content added.
/// `None` for any other tool.
pub fn diff_lines(name: &str, input: &Value) -> Option<Vec<DiffLine>> {
    let text = |v: &Value, key: &str| v[key].as_str().unwrap_or_default().to_string();
    let lines = |s: String, line: fn(String) -> DiffLine| {
        s.lines().map(|l| line(l.into())).collect::<Vec<_>>()
    };
    let edit = |e: &Value| {
        let mut out = lines(text(e, "old_string"), DiffLine::Removed);
        out.extend(lines(text(e, "new_string"), DiffLine::Added));
        out
    };
    match name {
        "Edit" => Some(edit(input)),
        "MultiEdit" => Some(input["edits"].as_array()?.iter().flat_map(edit).collect()),
        "Write" => Some(lines(text(input, "content"), DiffLine::Added)),
        _ => None,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use serde_json::json;

    pub(crate) fn item(id: &str, body: Body) -> Item {
        Item {
            id: id.into(),
            parent: None,
            ms: 0,
            body,
        }
    }

    pub(crate) fn note(id: &str) -> Item {
        item(id, Body::Note { text: id.into() })
    }

    fn child(id: &str, parent: &str) -> Item {
        Item {
            parent: Some(parent.into()),
            ..note(id)
        }
    }

    fn subagent(id: &str) -> Item {
        let body = Body::Subagent {
            title: "Find other rounding calls".into(),
            status: Status::Running,
        };
        item(id, body)
    }

    pub(crate) fn tool(
        id: &str,
        name: &str,
        input: Value,
        status: Status,
        took_ms: Option<u64>,
    ) -> Item {
        let body = Body::Tool {
            name: name.into(),
            summary: String::new(),
            input,
            status,
            output: String::new(),
            took_ms,
        };
        item(id, body)
    }

    pub(crate) fn question(id: &str, request: u64, multi: &[bool]) -> Item {
        let questions = multi
            .iter()
            .enumerate()
            .map(|(n, &multi)| Ask {
                question: format!("Question {n}?"),
                header: String::new(),
                options: vec!["a".into(), "b".into(), "c".into()],
                multi,
            })
            .collect();
        let body = Body::Question {
            request,
            rid: format!("r{request}"),
            input: json!({}),
            questions,
            answer: None,
        };
        item(id, body)
    }

    fn ids(items: Vec<&Item>) -> Vec<&str> {
        items.iter().map(|i| i.id.as_str()).collect()
    }

    #[test]
    fn transcript_resets_then_items_splice() {
        let (mut chat, change) = ChatState::new(vec![note("a"), note("b")]);
        assert_eq!(change, ListChange::Reset(2));
        let splice = |at, remove| ListChange::Splice {
            at,
            remove,
            insert: 1,
        };
        assert_eq!(chat.apply(note("c")), splice(2, 0));
        let changed = item("a", Body::Note { text: "a2".into() });
        assert_eq!(chat.apply(changed), splice(0, 1));
        assert_eq!(chat.rows(), 3);
        assert_eq!(chat.row(0).body, Body::Note { text: "a2".into() });
        assert_eq!(chat.row(2).id, "c");
    }

    /// Review Focus 5: one event changes one row, however long the conversation.
    #[test]
    fn deltas_splice_one_row_in_a_long_transcript() {
        let mut items: Vec<Item> = (0..5000).map(|i| note(&format!("i{i}"))).collect();
        items[10] = subagent("i10");
        let open = Body::Assistant {
            text: String::new(),
            done: false,
        };
        items[4999] = item("i4999", open);
        let (mut chat, change) = ChatState::new(items);
        assert_eq!(change, ListChange::Reset(5000));
        let one = |at| ListChange::Splice {
            at,
            remove: 1,
            insert: 1,
        };
        assert_eq!(chat.delta("i4999", "Tax"), Some(one(4999)));
        assert_eq!(
            chat.row(4999).body,
            Body::Assistant {
                text: "Tax".into(),
                done: false
            }
        );
        assert_eq!(chat.apply(child("c1", "i10")), one(10));
        assert_eq!(chat.rows(), 5000);
        // A delta for an item that isn't there, or isn't open text, changes nothing.
        assert_eq!(chat.delta("gone", "x"), None);
        assert_eq!(chat.delta("i3", "x"), None);
    }

    #[test]
    fn subagent_children_live_in_their_card() {
        let items = vec![subagent("s"), child("t1", "s"), note("n"), child("t2", "s")];
        let (mut chat, change) = ChatState::new(items);
        assert_eq!(change, ListChange::Reset(2));
        assert_eq!(chat.row(1).id, "n");
        // A lone subagent is a card of one.
        assert_eq!(ids(chat.members(0)), ["s"]);
        assert_eq!(ids(chat.children("s")), ["t1", "t2"]);
        // A child of a child splices the card it lives in.
        let at_card = ListChange::Splice {
            at: 0,
            remove: 1,
            insert: 1,
        };
        assert_eq!(chat.apply(child("t3", "t1")), at_card);
        assert_eq!(chat.toggle("s"), Some(at_card.clone()));
        assert!(chat.expanded.contains("s"));
        assert_eq!(chat.toggle("s"), Some(at_card));
        assert!(!chat.expanded.contains("s"));
        // A child isn't a row, and a Note doesn't expand.
        assert_eq!(chat.toggle("t1"), None);
        assert_eq!(chat.toggle("n"), None);
        // A child whose parent never arrived still shows, as a row of its own.
        assert_eq!(
            chat.apply(child("lost", "nowhere")),
            ListChange::Splice {
                at: 2,
                remove: 0,
                insert: 1
            }
        );
    }

    #[test]
    fn tool_rows_collapse_to_one_line() {
        let line = |name, input, status, took| tool_line(&tool("t", name, input, status, took));
        let bash = || json!({"command": "cargo test"});
        let s = |a: &str, b: &str, c: &str| Some((a.into(), b.into(), c.into()));
        assert_eq!(
            line("Bash", bash(), Status::Succeeded, Some(3200)),
            s("Shell", "cargo test", "✓ 3.2s")
        );
        assert_eq!(
            line("Bash", bash(), Status::Failed, Some(400)),
            s("Shell", "cargo test", "✗ 0.4s")
        );
        assert_eq!(
            line("Bash", bash(), Status::Running, None),
            s("Shell", "cargo test", "…")
        );
        let read = json!({"file_path": "src/checkout/total.rs"});
        assert_eq!(
            line("Read", read, Status::Succeeded, Some(100)),
            s("Read", "src/checkout/total.rs", "✓ 0.1s")
        );
        // A tool with no main argument shows its name alone.
        assert_eq!(
            line("TodoWrite", json!({}), Status::Succeeded, Some(0)),
            s("TodoWrite", "", "✓ 0.0s")
        );
        assert_eq!(tool_line(&note("n")), None);
    }

    #[test]
    fn edit_and_write_show_as_diffs() {
        use DiffLine::{Added, Removed};
        let edit = json!({"file_path": "a.rs", "old_string": "a\nb", "new_string": "a\nc"});
        assert_eq!(
            diff_lines("Edit", &edit),
            Some(vec![
                Removed("a".into()),
                Removed("b".into()),
                Added("a".into()),
                Added("c".into())
            ])
        );
        let multi = json!({"edits": [{"old_string": "x", "new_string": "y"}, {"old_string": "p", "new_string": "q"}]});
        assert_eq!(
            diff_lines("MultiEdit", &multi),
            Some(vec![
                Removed("x".into()),
                Added("y".into()),
                Removed("p".into()),
                Added("q".into())
            ])
        );
        assert_eq!(
            diff_lines("Write", &json!({"content": "x"})),
            Some(vec![Added("x".into())])
        );
        assert_eq!(diff_lines("Read", &json!({"file_path": "a.rs"})), None);
        // A diff tool shows expanded from the start; a user's collapse then sticks through its updates.
        let (mut chat, _) =
            ChatState::new(vec![tool("e", "Edit", edit.clone(), Status::Running, None)]);
        assert!(chat.expanded.contains("e"));
        chat.toggle("e");
        chat.apply(tool("e", "Edit", edit, Status::Succeeded, Some(5)));
        assert!(!chat.expanded.contains("e"));
    }

    /// A Question's picks answer it in question order, one label per question (a multi-select's joined with ", " in option
    /// order). Only a card of one single-select question sends on its pick; any other sends from its Submit (Ruling T7-R5).
    #[test]
    fn question_picks_answer_in_question_order() {
        let (mut chat, _) = ChatState::new(vec![question("one", 4, &[false])]);
        let c = Some(With::Answers(vec!["c".into()]));
        assert_eq!(chat.pick("one", 0, 2), c);
        let (mut chat, _) = ChatState::new(vec![question("m", 3, &[true, false])]);
        assert_eq!(chat.pick("m", 1, 0), None);
        assert_eq!(chat.pick("m", 0, 2), None);
        assert_eq!(chat.pick("m", 0, 0), None);
        assert_eq!(chat.pick("m", 0, 1), None);
        // Toggled off again.
        assert_eq!(chat.pick("m", 0, 1), None);
        assert_eq!(
            chat.answers("m"),
            Some(With::Answers(vec!["a, c".into(), "a".into()]))
        );
        // Out of range, or not a Question: nothing.
        assert_eq!(chat.pick("m", 5, 0), None);
        assert_eq!(chat.pick("m", 0, 9), None);
        assert_eq!(chat.pick("nope", 0, 0), None);
        assert!(needs_submit(&[ask(true)]) && needs_submit(&[ask(false), ask(false)]));
        assert!(!needs_submit(&[ask(false)]));
    }

    fn ask(multi: bool) -> Ask {
        Ask {
            question: String::new(),
            header: String::new(),
            options: vec!["a".into()],
            multi,
        }
    }

    /// Several single-select questions send nothing on their picks, which can change until Submit (Ruling T7-R5).
    #[test]
    fn single_select_questions_wait_for_submit() {
        let (mut chat, _) = ChatState::new(vec![question("q", 2, &[false, false])]);
        assert_eq!(chat.pick("q", 1, 2), None);
        assert_eq!(chat.answers("q"), None);
        assert_eq!(chat.pick("q", 0, 1), None);
        // Every question has a pick, and it still waits; picking again replaces a single-select pick.
        assert_eq!(chat.pick("q", 1, 0), None);
        let picked = Some(With::Answers(vec!["b".into(), "a".into()]));
        assert_eq!(chat.answers("q"), picked);
    }

    /// Ruling T7-R3: subagents started side by side share one card (the mockup's "2 subagents"), and the card is one row.
    #[test]
    fn adjacent_subagents_share_one_card() {
        let one = |at| ListChange::Splice {
            at,
            remove: 1,
            insert: 1,
        };
        let items = vec![note("u"), subagent("s1"), child("x", "s1"), subagent("s2")];
        let (mut chat, change) = ChatState::new(items);
        // A child of the first between them doesn't part them.
        assert_eq!(change, ListChange::Reset(2));
        assert_eq!(ids(chat.members(1)), ["s1", "s2"]);
        assert_eq!(chat.row(1).id, "s1");
        // A subagent started next to them joins the card, and a child of any member splices that one row.
        assert_eq!(chat.apply(subagent("s3")), one(1));
        assert_eq!(chat.apply(child("c", "s2")), one(1));
        assert_eq!(chat.rows(), 2);
        assert_eq!(ids(chat.children("s2")), ["c"]);
        // A member expands on its own; the header expands them all, or collapses them all once any is open.
        assert_eq!(chat.toggle("s2"), Some(one(1)));
        assert!(chat.expanded.contains("s2") && !chat.expanded.contains("s1"));
        assert_eq!(chat.toggle_members("s3"), Some(one(1)));
        assert!(
            ["s1", "s2", "s3"]
                .iter()
                .all(|m| !chat.expanded.contains(*m))
        );
        assert_eq!(chat.toggle_members("s3"), Some(one(1)));
        assert!(
            ["s1", "s2", "s3"]
                .iter()
                .all(|m| chat.expanded.contains(*m))
        );
        assert_eq!(chat.toggle_members("u"), None);
        // Anything between two subagents parts them into two cards.
        let items = vec![subagent("a"), note("n"), subagent("b")];
        let (chat, change) = ChatState::new(items);
        assert_eq!(change, ListChange::Reset(3));
        assert_eq!(ids(chat.members(2)), ["b"]);
    }

    /// Review Focus 1: Enter while an input method composes (Korean) commits the composition and never sends; Shift+Enter is a new line.
    #[test]
    fn enter_while_composing_does_not_send() {
        assert!(!should_send("enter", false, true));
        assert!(!should_send("enter", true, false));
        assert!(should_send("enter", false, false));
        assert!(!should_send("tab", false, false));
    }

    #[test]
    fn pasted_png_becomes_an_image_block() {
        assert_eq!(
            mine_core::chat::image("image/png", b"\x89PNG"),
            mine_core::chat::Content::Image {
                media_type: "image/png".into(),
                data: "iVBORw==".into()
            }
        );
    }

    #[test]
    fn slash_completes_from_commands() {
        let commands: Vec<String> = ["review", "resume", "help"].map(Into::into).into();
        assert_eq!(completions("/re", &commands), ["/review", "/resume"]);
        assert_eq!(completions("/", &commands).len(), 3);
        assert!(completions("/re x", &commands).is_empty());
        assert!(completions("re", &commands).is_empty());
        assert!(completions("/zz", &commands).is_empty());
        // Only such text can show the list (fix round 1 M7: the box redraws the workspace for it alone).
        assert!(completing("/") && completing("/re"));
        assert!(!completing("/re x") && !completing("re") && !completing(""));
    }

    /// Fix round 1 M1: a path already attached isn't attached again, in one drop or across them.
    #[test]
    fn a_path_is_attached_once() {
        let path = |p: &str| Content::Path { path: p.into() };
        let mut attachments = vec![path("/Users/me/a.rs")];
        let dropped: Vec<PathBuf> = ["/Users/me/a.rs", "/Users/me/b.rs", "/Users/me/b.rs"]
            .map(PathBuf::from)
            .into();
        add_paths(&mut attachments, &dropped);
        assert_eq!(
            attachments,
            [path("/Users/me/a.rs"), path("/Users/me/b.rs")]
        );
    }

    /// Fix round 1 M1: a pasted image over 5 MB is refused with a short reason; up to 5 MB it attaches.
    #[test]
    fn images_over_5_mb_are_refused() {
        let at_limit = vec![0u8; IMAGE_MAX];
        assert!(matches!(
            pasted_image("image/png", &at_limit),
            Ok(Content::Image { .. })
        ));
        let over = vec![0u8; IMAGE_MAX + 1];
        assert_eq!(pasted_image("image/png", &over), Err(IMAGE_TOO_BIG));
        assert_eq!(IMAGE_MAX, 5 * 1024 * 1024);
    }

    fn info(effort_locked: bool) -> ChatInfo {
        ChatInfo {
            model: None,
            mode: None,
            commands: Vec::new(),
            effort_locked,
        }
    }

    #[test]
    fn effort_locked_disables_the_effort_picker() {
        assert_eq!(effort_choices(&info(true)), Err(EFFORT_LOCKED));
        assert_eq!(effort_choices(&info(false)), Ok(&EFFORTS[..]));
    }

    #[test]
    fn picker_labels_read_as_words() {
        let labels = [
            "claude-haiku-5-5",
            "opus",
            "xhigh",
            "default",
            "acceptEdits",
            "bypassPermissions",
        ]
        .map(choice_label);
        assert_eq!(
            labels,
            [
                "Haiku",
                "Opus",
                "Xhigh",
                "Manual",
                "Accept edits",
                "Bypass permissions"
            ]
        );
    }

    #[test]
    fn working_counts_from_the_turn_start() {
        let at = |id: &str, ms, body| Item {
            ms,
            ..item(id, body)
        };
        let end = || Body::TurnEnd {
            error: None,
            duration_ms: 0,
            cost_usd: None,
        };
        let user = || Body::User {
            text: "hi".into(),
            images: 0,
            queued: false,
        };
        let items = vec![
            at("u1", 1_000, user()),
            at("e1", 2_000, end()),
            at(
                "n",
                3_000,
                Body::Note {
                    text: "compacted".into(),
                },
            ),
            at("u2", 4_000, user()),
            at("t", 5_000, Body::Note { text: "x".into() }),
        ];
        assert_eq!(turn_start(&items), Some(4_000));
        assert_eq!(turn_start(&items[..2]), None);
        assert_eq!(turn_start(&items[..1]), Some(1_000));
        assert_eq!(working_label(41), "Working · 41s");
        assert_eq!(working_label(125), "Working · 2m 5s");
    }

    /// The Task 2 quirk: the harness's own `SubagentHandback` call is a Tool child of the subagent. The card leaves it out; the
    /// transcript keeps it.
    #[test]
    fn subagent_handback_stays_out_of_the_card() {
        let handback = Item {
            parent: Some("s".into()),
            ..tool(
                "h",
                "SubagentHandback",
                json!({}),
                Status::Succeeded,
                Some(1),
            )
        };
        let read = Item {
            parent: Some("s".into()),
            ..tool("r", "Read", json!({}), Status::Succeeded, Some(1))
        };
        let (chat, _) = ChatState::new(vec![subagent("s"), read, handback]);
        assert_eq!(ids(chat.children("s")), ["r"]);
        assert!(chat.transcript.get("h").is_some());
    }

    /// Review minor 2: a child that came before its parent shows as a row until the parent comes, then moves into its card.
    #[test]
    fn a_child_moves_into_its_card_when_the_parent_comes() {
        let (mut chat, change) = ChatState::new(vec![note("n"), child("c", "s")]);
        assert_eq!(change, ListChange::Reset(2));
        assert_eq!(chat.row(1).id, "c");
        // Rare, so the list resets rather than tracking where the row went.
        assert_eq!(chat.apply(subagent("s")), ListChange::Reset(2));
        assert_eq!(chat.row(1).id, "s");
        assert_eq!(ids(chat.children("s")), ["c"]);
        assert_eq!(chat.apply(child("d", "s")), splice(1));
    }
}
