//! A chat session's state in the daemon (B§5.4): its transcript, the reader that splits the child's stdout into lines, and
//! the control requests waiting for an answer.
//!
//! Every item change is appended to `transcript.jsonl` before it's broadcast: one write per stdout line, at that line's end
//! offset (ruling P-R1). After a restart, reading `raw.jsonl` resumes from the last record, so no line is applied twice.
//! Deltas get no record of their own. The next record carries the text so far of every item that took them, so resuming past
//! their lines loses none.

use std::collections::HashMap;
use std::fs::File;
use std::io::Read;
use std::path::Path;

use anyhow::{Context, Result};
use mine_core::chat::claude::{self, Control, Out};
use mine_core::chat::{
    self as core, Answered, Body, Content, Item, Line, Lines, Priority, Status, Transcript, With,
    store,
};
use mine_core::hooks::now_ms;
use mine_core::session::{ChatInfo, Meta, PendingAsk, SessionState};

/// A change for the session's viewers.
#[allow(
    clippy::large_enum_variant,
    reason = "an event lives from its stdout line to its broadcast, so a Box would only add an allocation each"
)]
pub enum Event {
    Item(Item),
    Delta { item_id: String, text: String },
}

pub struct Chat {
    pub transcript: Transcript,
    lines: Lines,
    /// mine's control requests waiting for their `control_response`, by request id.
    // ponytail: in memory, so an answer that arrives after a daemon restart is dropped. The CLI answers controls at once.
    outgoing: HashMap<String, Control>,
    /// When this daemon loaded the chat. Request ids are `mine-<start>-<n>`, so they differ across daemon lives.
    start: u64,
    next: u64,
    info: ChatInfo,
    /// Items that took deltas since the last record.
    unrecorded: Vec<String>,
    /// A queued message's replay arrived and its turn hasn't ended. Its item sits before the previous TurnEnd, so until the
    /// turn's first block the items alone don't show it.
    turn_open: bool,
}

impl Chat {
    /// The session's transcript from `transcript.jsonl`. Reading `raw.jsonl` goes on from its last record. A transcript that is
    /// there but can't be read is an error ([`store::load`]).
    pub fn load(dir: &Path, effort_locked: bool) -> Result<Chat> {
        let (transcript, off) = store::load(dir)?;
        Ok(Chat {
            transcript,
            lines: Lines::new(off),
            ..Chat::new(effort_locked)
        })
    }

    /// A new chat session's empty conversation (ruling P-R3).
    pub fn new(effort_locked: bool) -> Chat {
        let info = ChatInfo {
            model: None,
            mode: None,
            commands: Vec::new(),
            effort_locked,
        };
        Chat {
            transcript: Transcript::default(),
            lines: Lines::new(0),
            outgoing: HashMap::new(),
            start: now_ms(),
            next: 0,
            info,
            unrecorded: Vec::new(),
            turn_open: false,
        }
    }

    /// Feeds `raw.jsonl` from where reading stopped up to `upto` (to its end with `None`): what the child wrote while no daemon
    /// read it. A partial line held from live output is dropped and read again from the file, so none is carried across
    /// holders (ruling P-R11). The bool is [`Chat::feed`]'s.
    pub fn catch_up(
        &mut self,
        dir: &Path,
        upto: Option<u64>,
        meta: &mut Meta,
    ) -> (Vec<Event>, bool) {
        let from = self.lines.boundary();
        if let Some(upto) = upto
            && upto < from
        {
            eprintln!(
                "{}: raw.jsonl is shorter than what was read ({upto} < {from}); reading on from its end",
                meta.id
            );
            self.lines = Lines::new(upto);
            return (Vec::new(), false);
        }
        self.lines = Lines::new(from);
        let data = store::read_raw(dir, from, upto).unwrap_or_else(|e| {
            eprintln!("{}: {e:#}", meta.id);
            Vec::new()
        });
        let read = from + data.len() as u64;
        let caught = self.feed(dir, &data, meta);
        // After a failed write the holder stops writing the file but goes on counting, so live output starts at `upto`.
        if let Some(upto) = upto
            && read < upto
        {
            eprintln!(
                "{}: raw.jsonl stops at {read} of {upto}; reading on from the live output",
                meta.id
            );
            self.lines = Lines::new(upto);
        }
        caught
    }

    /// Feeds the child's stdout. Each complete line's item changes are applied, then appended to the transcript in one write
    /// at the line's end. The bool says what the list shows changed: `meta`, which the caller saves, or the chat info.
    pub fn feed(&mut self, dir: &Path, data: &[u8], meta: &mut Meta) -> (Vec<Event>, bool) {
        let (mut events, mut changed) = (Vec::new(), false);
        for line in self.lines.feed(data) {
            let mut items = Vec::new();
            for out in claude::line(&line, now_ms(), &self.transcript) {
                match out {
                    Out::Item(item) => {
                        match &item.body {
                            Body::TurnEnd { .. } => self.turn_open = false,
                            Body::User { queued: false, .. } if self.queued(&item.id) => {
                                self.turn_open = true
                            }
                            _ => {}
                        }
                        items.push(self.apply(item));
                    }
                    Out::Delta { id, text } => {
                        if self.transcript.delta(&id, &text).is_some() {
                            if !self.unrecorded.contains(&id) {
                                self.unrecorded.push(id.clone());
                            }
                            events.push(Event::Delta { item_id: id, text });
                        }
                    }
                    Out::Session {
                        id,
                        model,
                        mode,
                        commands,
                    } => {
                        changed |= replace(&mut meta.resume_id, id);
                        // `result` names only the id: what init said stays (ruling P-R4).
                        changed |= keep(&mut self.info.model, model);
                        changed |= keep(&mut self.info.mode, mode);
                        if let Some(commands) = commands
                            && commands != self.info.commands
                        {
                            self.info.commands = commands;
                            changed = true;
                        }
                    }
                    Out::Response { request_id, error } => {
                        // Anything not waiting is the CLI's echo of an answer, or an answer from before a restart.
                        let Some(control) = self.outgoing.remove(&request_id) else {
                            continue;
                        };
                        match self.response(control, error, meta) {
                            Ok(shown) => changed |= shown,
                            Err(text) => items.push(self.apply(note(&line, text))),
                        }
                    }
                }
            }
            if !items.is_empty() {
                self.record(dir, line.end, &items);
                events.extend(items.into_iter().map(Event::Item));
            }
        }
        (events, changed)
    }

    /// A message the user sends: the `user` line for stdin, and its queued User item, recorded. The item's text is what the
    /// replay will carry: the text blocks, a path as one of its own, joined with `\n`.
    pub fn send(
        &mut self,
        dir: &Path,
        content: Vec<Content>,
        priority: Option<Priority>,
    ) -> Result<(Vec<u8>, Item)> {
        let id = uuid_v4()?;
        let line = claude::user_line(&id, &content, priority);
        let (mut texts, mut images) = (Vec::new(), 0);
        for c in content {
            match c {
                Content::Text { text } => texts.push(text),
                Content::Path { path } => texts.push(path.display().to_string()),
                Content::Image { .. } => images += 1,
            }
        }
        let body = Body::User {
            text: texts.join("\n"),
            images,
            queued: true,
        };
        let item = self.apply(Item {
            id,
            parent: None,
            ms: now_ms(),
            body,
        });
        self.record(dir, self.lines.boundary(), std::slice::from_ref(&item));
        Ok((line, item))
    }

    /// The `control_request` line for stdin. Its request id is `mine-<start>-<n>`.
    pub fn control(&mut self, control: Control) -> Vec<u8> {
        self.next += 1;
        let id = format!("mine-{}-{}", self.start, self.next);
        let line = claude::control_line(&id, &control);
        self.outgoing.insert(id, control);
        line
    }

    /// The user's answer to open request `request` ([`claude::answer`]): the `control_response` line for stdin, and the
    /// request's item with its answer, for [`Chat::close`] once the line is on its way. A record lost after the line leaves
    /// the card open, and answering again is harmless. `None` if no request `request` is open.
    pub fn answer(
        &self,
        request: u64,
        allow: bool,
        with: Option<&With>,
    ) -> Option<(Vec<u8>, Item)> {
        let mut items = self.transcript.items().iter();
        let item = items.find(|i| core::open_request(i) == Some(request))?;
        let (line, how) = claude::answer(item, allow, with)?;
        Some((line, answered(item, how)))
    }

    /// Every open request becomes Cancelled: nothing can answer it any more.
    pub fn cancel_open(&mut self, dir: &Path) -> Vec<Event> {
        let items = (self.transcript.items().iter())
            .filter(|i| core::open_request(i).is_some())
            .map(|i| answered(i, Answered::Cancelled))
            .collect();
        self.close(dir, items)
    }

    pub fn info(&self) -> ChatInfo {
        self.info.clone()
    }

    /// The session's state ([`core::status`]). It's Working too from a queued message's replay to its turn's end.
    pub fn status(
        &self,
        viewed_ms: Option<u64>,
    ) -> (SessionState, Option<String>, Option<PendingAsk>) {
        match core::status(self.transcript.items(), viewed_ms) {
            (SessionState::Done | SessionState::Idle, waiting, pending) if self.turn_open => {
                (SessionState::Working, waiting, pending)
            }
            status => status,
        }
    }

    /// The child is gone, so its turn is over (ruling T4-R2). Its open requests are cancelled ([`Chat::cancel_open`]). Each
    /// message still queued is shown as taken, with a Note that it wasn't sent, and a turn cut off is closed: open text
    /// finishes, a running tool fails, and an interrupted TurnEnd follows. Settling again, or after a restart, finds nothing
    /// left to do.
    pub fn settle(&mut self, dir: &Path) -> Vec<Event> {
        self.turn_open = false;
        let mut events = self.cancel_open(dir);
        let mut items = Vec::new();
        let queued: Vec<Item> = (self.transcript.items().iter())
            .filter(|i| matches!(i.body, Body::User { queued: true, .. }))
            .cloned()
            .collect();
        for mut user in queued {
            if let Body::User { queued, .. } = &mut user.body {
                *queued = false;
            }
            let unsent = Item {
                id: format!("{}/unsent", user.id),
                parent: None,
                ms: now_ms(),
                body: Body::Note {
                    text: "This message wasn't sent.".into(),
                },
            };
            items.push(self.apply(user));
            items.push(self.apply(unsent));
        }
        if core::mid_turn(self.transcript.items()) {
            let open: Vec<Item> = self.transcript.items().iter().filter_map(ended).collect();
            for item in open {
                items.push(self.apply(item));
            }
            let end = Item {
                // Unique: the transcript only grows.
                id: format!("end@{}", self.transcript.items().len()),
                parent: None,
                ms: now_ms(),
                body: Body::TurnEnd {
                    error: Some("Interrupted".into()),
                    duration_ms: 0,
                    cost_usd: None,
                },
            };
            items.push(self.apply(end));
        }
        if !items.is_empty() {
            self.record(dir, self.lines.boundary(), &items);
        }
        events.extend(items.into_iter().map(Event::Item));
        events
    }

    /// Applies answered requests and records them at the boundary.
    pub fn close(&mut self, dir: &Path, items: Vec<Item>) -> Vec<Event> {
        let items: Vec<Item> = items.into_iter().map(|i| self.apply(i)).collect();
        if !items.is_empty() {
            self.record(dir, self.lines.boundary(), &items);
        }
        items.into_iter().map(Event::Item).collect()
    }

    fn queued(&self, id: &str) -> bool {
        let item = self.transcript.get(id);
        matches!(item.map(|i| &i.body), Some(Body::User { queued: true, .. }))
    }

    /// Applies an item change and returns the item as it now stands (its first `ms` kept).
    fn apply(&mut self, item: Item) -> Item {
        let (i, _) = self.transcript.apply(item);
        self.transcript.items()[i].clone()
    }

    /// Appends item changes at `off`, after the text so far of each item that took deltas since the last record. Otherwise a
    /// record past their lines (a send, a Note) would leave a gap in that text after a restart.
    fn record(&mut self, dir: &Path, off: u64, items: &[Item]) {
        let grown: Vec<Item> = std::mem::take(&mut self.unrecorded)
            .iter()
            .filter(|id| !items.iter().any(|i| &&i.id == id))
            .filter_map(|id| self.transcript.get(id).cloned())
            .collect();
        let written = match grown.is_empty() {
            true => store::append(dir, off, items),
            false => store::append(dir, off, &[grown, items.to_vec()].concat()),
        };
        if let Err(e) = written {
            eprintln!("{e:#}");
        }
    }

    /// A control's answer. A change that went through lands in `meta`, and the model and mode in the info too (ruling P-R4):
    /// `Ok(true)` if either changed. One that failed gives the text of its Note.
    fn response(
        &mut self,
        control: Control,
        error: Option<String>,
        meta: &mut Meta,
    ) -> Result<bool, String> {
        let what = match (&control, error) {
            (Control::Interrupt, Some(e)) => {
                eprintln!("{}: couldn't interrupt: {e}", meta.id);
                return Ok(false);
            }
            (_, None) => None,
            (Control::SetModel(_), Some(e)) => Some(("model", e)),
            (Control::SetEffort(_), Some(e)) => Some(("effort", e)),
            (Control::SetMode(_), Some(e)) => Some(("mode", e)),
        };
        if let Some((what, e)) = what {
            return Err(format!("Couldn't change the {what}: {e}"));
        }
        Ok(match control {
            Control::Interrupt => false,
            Control::SetModel(model) => {
                let shown = replace(&mut self.info.model, model.clone());
                replace(&mut meta.model, model) || shown
            }
            Control::SetEffort(effort) => replace(&mut meta.effort, effort),
            Control::SetMode(mode) => {
                let shown = replace(&mut self.info.mode, mode.clone());
                replace(&mut meta.mode, mode) || shown
            }
        })
    }
}

/// What a turn cut off leaves of an item: open text finished, a running tool or subagent failed. `None` if nothing changes.
fn ended(i: &Item) -> Option<Item> {
    let mut it = i.clone();
    match &mut it.body {
        Body::Assistant { done, .. } | Body::Thinking { done, .. } if !*done => *done = true,
        Body::Tool { status, .. } | Body::Subagent { status, .. } if *status == Status::Running => {
            *status = Status::Failed
        }
        _ => return None,
    }
    Some(it)
}

/// A request's item with its answer.
fn answered(i: &Item, how: Answered) -> Item {
    let mut it = i.clone();
    if let Some(answer) = core::answer_of(&mut it.body) {
        *answer = Some(how);
    }
    it
}

/// A Note on `line`, with the id the adapter gives a line's own Note.
fn note(line: &Line, text: String) -> Item {
    Item {
        id: format!("@{}", line.start),
        parent: None,
        ms: now_ms(),
        body: Body::Note { text },
    }
}

/// Sets `slot` to `value`. Returns whether it changed.
fn replace(slot: &mut Option<String>, value: String) -> bool {
    let changed = slot.as_ref() != Some(&value);
    *slot = Some(value);
    changed
}

/// Sets `slot` to `value` when there is one. Returns whether it changed.
fn keep(slot: &mut Option<String>, value: Option<String>) -> bool {
    value.is_some_and(|v| replace(slot, v))
}

/// A random (v4) UUID from `/dev/urandom`.
fn uuid_v4() -> Result<String> {
    let mut b = [0u8; 16];
    File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut b))
        .context("Couldn't make the message's id: /dev/urandom can't be read")?;
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let hex: String = b.iter().map(|x| format!("{x:02x}")).collect();
    Ok(format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use mine_core::session::{Kind, Restore, View};
    use serde_json::Value;
    use std::collections::VecDeque;
    use std::fs;
    use std::io::Write;

    const FIXTURES: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../mine-core/src/chat/fixtures"
    );

    fn tmp() -> tempfile::TempDir {
        tempfile::Builder::new()
            .prefix("m")
            .tempdir_in("/tmp")
            .unwrap()
    }

    fn meta() -> Meta {
        Meta {
            id: "k-chat".into(),
            project: "/Users/me/chat".into(),
            name: "chat".into(),
            kind: Kind::Claude,
            account: None,
            model: None,
            restore: Restore::Resume,
            created_ms: 0,
            resume_id: None,
            closed: false,
            view: View::Chat,
            effort: None,
            mode: None,
        }
    }

    /// A fixture's stdout: its lines without the `#` markers.
    fn stdout(name: &str) -> String {
        let text = fs::read_to_string(format!("{FIXTURES}/{name}.jsonl")).unwrap();
        text.lines()
            .filter(|l| !l.starts_with('#'))
            .map(|l| format!("{l}\n"))
            .collect()
    }

    /// Items without their `ms` and a tool's `took_ms`, which are the clock's.
    fn shapes(chat: &Chat) -> Vec<(String, Option<String>, Body)> {
        let items = chat.transcript.items().iter();
        items
            .map(|i| {
                let mut body = i.body.clone();
                if let Body::Tool { took_ms, .. } = &mut body {
                    *took_ms = took_ms.map(|_| 0);
                }
                (i.id.clone(), i.parent.clone(), body)
            })
            .collect()
    }

    fn kinds(chat: &Chat) -> Vec<&'static str> {
        let items = chat.transcript.items().iter();
        items
            .map(|i| match &i.body {
                Body::User { queued: true, .. } => "User queued",
                Body::User { .. } => "User",
                Body::Assistant { done: false, .. } => "Assistant open",
                Body::Assistant { .. } => "Assistant",
                Body::Note { .. } => "Note",
                Body::TurnEnd { .. } => "TurnEnd",
                _ => "other",
            })
            .collect()
    }

    fn text(text: &str) -> Vec<Content> {
        vec![Content::Text { text: text.into() }]
    }

    fn response(rid: &str, error: Option<&str>) -> String {
        match error {
            None => format!(
                r#"{{"type":"control_response","response":{{"subtype":"success","request_id":"{rid}"}}}}"#
            ),
            Some(e) => format!(
                r#"{{"type":"control_response","response":{{"subtype":"error","request_id":"{rid}","error":"{e}"}}}}"#
            ),
        }
    }

    fn request_id(line: &[u8]) -> String {
        let v: Value = serde_json::from_slice(line).unwrap();
        v["request_id"].as_str().unwrap().into()
    }

    /// Runs a fixture's lines through `chat` as the daemon and `fake-claude` would: a `#wait` sends a message, each replay
    /// carries the uuid of the oldest message not replayed yet (ruling P-R2), and every printed line is also appended to
    /// raw.jsonl. Returns (fixture line number, state after it).
    fn replay(chat: &mut Chat, dir: &Path, lines: &[&str]) -> Vec<(usize, SessionState)> {
        let mut raw = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join(store::RAW_FILE))
            .unwrap();
        let mut sent = VecDeque::new();
        let mut seen = Vec::new();
        for (n, l) in lines.iter().enumerate() {
            if *l == "#wait" {
                let (_, item) = chat.send(dir, text("x"), None).unwrap();
                sent.push_back(item.id);
            } else if !l.starts_with('#') {
                let mut line = l.to_string();
                if l.contains(r#""isReplay":true"#) {
                    let v: Value = serde_json::from_str(l).unwrap();
                    line = l.replace(v["uuid"].as_str().unwrap(), &sent.pop_front().unwrap());
                }
                line.push('\n');
                raw.write_all(line.as_bytes()).unwrap();
                chat.feed(dir, line.as_bytes(), &mut meta());
            }
            seen.push((n + 1, chat.status(None).0));
        }
        seen
    }

    fn items(events: &[Event]) -> Vec<&Item> {
        events
            .iter()
            .filter_map(|e| match e {
                Event::Item(i) => Some(i),
                Event::Delta { .. } => None,
            })
            .collect()
    }

    /// The daemon stopped after any record of a one-chunk catch-up (preflight F1): starting again from the transcript gives
    /// every item once, as an uninterrupted run does.
    #[test]
    fn restart_after_any_record_gives_each_item_once() {
        for name in ["plain", "tool", "subagent"] {
            let run = tmp();
            fs::write(run.path().join(store::RAW_FILE), stdout(name)).unwrap();
            let mut whole = Chat::load(run.path(), false).unwrap();
            whole.catch_up(run.path(), None, &mut meta());
            let records = fs::read_to_string(run.path().join(store::TRANSCRIPT_FILE)).unwrap();
            let records: Vec<&str> = records.lines().collect();
            assert!(records.len() > 2, "{name}");
            for kept in 0..=records.len() {
                let dir = tmp();
                fs::copy(
                    run.path().join(store::RAW_FILE),
                    dir.path().join(store::RAW_FILE),
                )
                .unwrap();
                let prefix: String = records[..kept].iter().map(|r| format!("{r}\n")).collect();
                fs::write(dir.path().join(store::TRANSCRIPT_FILE), prefix).unwrap();
                let mut again = Chat::load(dir.path(), false).unwrap();
                again.catch_up(dir.path(), None, &mut meta());
                assert_eq!(
                    shapes(&again),
                    shapes(&whole),
                    "{name}, {kept} records kept"
                );
                // And the file it left folds to the same.
                assert_eq!(
                    shapes(&Chat::load(dir.path(), false).unwrap()),
                    shapes(&whole)
                );
            }
        }
    }

    #[test]
    fn responses_land_in_meta_or_a_note() {
        let dir = tmp();
        let mut chat = Chat::load(dir.path(), true).unwrap();
        let mut m = meta();
        let init = r#"{"type":"system","subtype":"init","session_id":"s1","model":"claude-x","permissionMode":"default","slash_commands":["compact"]}"#;
        let (_, changed) = chat.feed(dir.path(), format!("{init}\n").as_bytes(), &mut m);
        assert!(changed);
        assert_eq!(m.resume_id.as_deref(), Some("s1"));
        let model = request_id(&chat.control(Control::SetModel("opus".into())));
        let mode = request_id(&chat.control(Control::SetMode("plan".into())));
        let effort = request_id(&chat.control(Control::SetEffort("max".into())));
        // `mine-<load ms>-<n>`, so a daemon started again doesn't reuse an id.
        let ids = [1, 2, 3].map(|n| format!("mine-{}-{n}", chat.start));
        assert_eq!([&model, &mode, &effort], [&ids[0], &ids[1], &ids[2]]);
        let lines = [
            response(&model, None),
            response(&mode, Some("bad mode")),
            response(&effort, None),
            // Not waiting: the CLI's echo of an answer, and a second answer to the model's request.
            response("ea7ee011", None),
            response(&model, Some("late")),
            r#"{"type":"result","session_id":"s1","duration_ms":5}"#.to_string(),
        ];
        let data: String = lines.iter().map(|l| format!("{l}\n")).collect();
        let (events, changed) = chat.feed(dir.path(), data.as_bytes(), &mut m);
        assert!(changed);
        assert_eq!(
            (m.model.as_deref(), m.mode.as_deref(), m.effort.as_deref()),
            (Some("opus"), None, Some("max"))
        );
        // `result`'s id-only Session doesn't clear what init said (ruling P-R4).
        let info = chat.info();
        assert_eq!(
            (
                info.model.as_deref(),
                info.mode.as_deref(),
                info.effort_locked
            ),
            (Some("opus"), Some("default"), true)
        );
        assert_eq!(info.commands, ["compact"]);
        let got = items(&events);
        assert_eq!(got.len(), 2, "{:?}", got);
        let note_start = init.len() + 1 + lines[0].len() + 1;
        assert_eq!(got[0].id, format!("@{note_start}"));
        assert_eq!(
            got[0].body,
            Body::Note {
                text: "Couldn't change the mode: bad mode".into()
            }
        );
        assert!(matches!(got[1].body, Body::TurnEnd { .. }));
        // Both are on disk, each at the end of its line.
        let (t, off) = store::load(dir.path()).unwrap();
        assert_eq!(t.items().len(), 2);
        assert_eq!(off, (init.len() + 1 + data.len()) as u64);
    }

    #[test]
    fn send_queues_the_text_its_replay_carries() {
        let dir = tmp();
        let mut chat = Chat::load(dir.path(), false).unwrap();
        let content = vec![
            Content::Text {
                text: "look".into(),
            },
            Content::Path {
                path: "/Users/me/a.png".into(),
            },
            mine_core::chat::image("image/png", b"hi"),
        ];
        let (line, item) = chat.send(dir.path(), content, None).unwrap();
        assert_eq!(
            item.body,
            Body::User {
                text: "look\n/Users/me/a.png".into(),
                images: 1,
                queued: true
            }
        );
        assert_eq!(
            store::load(dir.path()).unwrap().0.items(),
            std::slice::from_ref(&item)
        );
        let mut sent: serde_json::Value = serde_json::from_slice(&line).unwrap();
        assert_eq!(sent["uuid"], item.id.as_str());
        // `--replay-user-messages` echoes it back with the same uuid: the item is taken in, its text unchanged.
        sent["isReplay"] = true.into();
        let (events, _) = chat.feed(dir.path(), format!("{sent}\n").as_bytes(), &mut meta());
        assert_eq!(items(&events).len(), 1);
        assert_eq!(
            chat.transcript.items()[0].body,
            Body::User {
                text: "look\n/Users/me/a.png".into(),
                images: 1,
                queued: false
            }
        );
    }

    /// `raw.jsonl` written past what the holder counted, a partial line held at a relaunch, and a file shorter than the count.
    #[test]
    fn catch_up_reads_from_where_reading_stopped() {
        let dir = tmp();
        let raw = dir.path().join(store::RAW_FILE);
        let note = r#"{"type":"from_the_future"}"#;
        fs::write(&raw, format!("{note}\n{note}")).unwrap();
        let mut chat = Chat::load(dir.path(), false).unwrap();
        let first = note.len() as u64 + 1;
        // Only what the holder counted is read; the rest comes live.
        let (events, _) = chat.catch_up(dir.path(), Some(first), &mut meta());
        assert_eq!(items(&events).len(), 1);
        // A partial line held live is read again from the file (here closed with `\n` by a relaunch), never glued to it.
        chat.feed(dir.path(), &note.as_bytes()[..10], &mut meta());
        fs::write(&raw, format!("{note}\n{note}\n")).unwrap();
        let (events, _) = chat.catch_up(dir.path(), Some(2 * first), &mut meta());
        let got = items(&events);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].id, format!("@{first}"));
        assert_eq!(got[0].body, Body::Note { text: note.into() });
        // A file cut short (a failed raw write) is read as far as it goes; live output then counts from `upto`.
        let (events, _) = chat.catch_up(dir.path(), Some(3 * first), &mut meta());
        assert!(events.is_empty());
        let (events, _) = chat.feed(dir.path(), format!("{note}\n").as_bytes(), &mut meta());
        assert_eq!(items(&events)[0].id, format!("@{}", 3 * first));
        // A file replaced by a shorter one: reading goes on from its end.
        let (events, _) = chat.catch_up(dir.path(), Some(5), &mut meta());
        assert!(events.is_empty());
        let (events, _) = chat.feed(dir.path(), format!("{note}\n").as_bytes(), &mut meta());
        assert_eq!(items(&events)[0].id, "@5");
    }

    /// The `queue` fixture: a message sent during a turn comes back as its own turn after the first `result`. Its item sits
    /// before the first TurnEnd, yet the state stays Working through both turns, its first-token wait included (`turn_open`).
    #[test]
    fn status_stays_working_through_the_queue_fixture() {
        let dir = tmp();
        let mut chat = Chat::load(dir.path(), false).unwrap();
        let text = fs::read_to_string(format!("{FIXTURES}/queue.jsonl")).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        let results: Vec<usize> = (lines.iter().enumerate())
            .filter(|(_, l)| l.contains(r#""type":"result""#))
            .map(|(n, _)| n + 1)
            .collect();
        assert_eq!(results, [25, 38]);
        let seen = replay(&mut chat, dir.path(), &lines);
        let early: Vec<_> = (seen[..37].iter())
            .filter(|(_, s)| *s != SessionState::Working)
            .collect();
        assert!(early.is_empty(), "{early:?}");
        assert_eq!(
            seen[37..],
            [(38, SessionState::Done), (39, SessionState::Done)]
        );
    }

    /// Ruling T4-R2. `queue` up to its second `#wait`: claude goes away mid-answer, with a second message queued.
    #[test]
    fn settling_closes_the_turn_once() {
        let dir = tmp();
        let mut chat = Chat::load(dir.path(), false).unwrap();
        let text = fs::read_to_string(format!("{FIXTURES}/queue.jsonl")).unwrap();
        let lines: Vec<&str> = text.lines().take(10).collect();
        assert_eq!(lines[9], "#wait");
        replay(&mut chat, dir.path(), &lines);
        assert_eq!(kinds(&chat), ["User", "Assistant open", "User queued"]);
        let events = chat.settle(dir.path());
        assert_eq!(items(&events).len(), 4);
        assert_eq!(
            kinds(&chat),
            ["User", "Assistant", "User", "Note", "TurnEnd"]
        );
        let unsent = &chat.transcript.items()[3];
        assert_eq!(
            unsent.id,
            format!("{}/unsent", chat.transcript.items()[2].id)
        );
        assert_eq!(
            unsent.body,
            Body::Note {
                text: "This message wasn't sent.".into()
            }
        );
        let Body::TurnEnd { error, .. } = &chat.transcript.items()[4].body else {
            unreachable!("checked by kinds");
        };
        assert_eq!(error.as_deref(), Some("Interrupted"));
        assert_eq!(chat.status(None).0, SessionState::Done);
        // Again, and after a restart: nothing more.
        assert!(chat.settle(dir.path()).is_empty());
        let mut again = Chat::load(dir.path(), false).unwrap();
        again.catch_up(dir.path(), None, &mut meta());
        assert!(again.settle(dir.path()).is_empty());
        assert_eq!(shapes(&again), shapes(&chat));
    }

    /// A send between a block's deltas records the text so far (review M2), so a restart before the block ends leaves no gap.
    #[test]
    fn a_record_mid_stream_keeps_the_text_so_far() {
        let dir = tmp();
        let plain = stdout("plain");
        let lines: Vec<&str> = plain.lines().collect();
        let start = (lines.iter())
            .position(|l| l.contains("content_block_start"))
            .unwrap();
        let delta = lines.iter().find(|l| l.contains("text_delta")).unwrap();
        let delta = |t: &str| delta.replace(r#""text":"hello""#, &format!(r#""text":"{t}""#));
        let head: String = lines[..=start].iter().map(|l| format!("{l}\n")).collect();
        let raw = format!("{head}{}\n{}\n{}\n", delta("hel"), delta("lo"), delta("!"));
        fs::write(dir.path().join(store::RAW_FILE), &raw).unwrap();
        let upto = raw.len() - delta("!").len() - 1;
        let mut chat = Chat::load(dir.path(), false).unwrap();
        chat.catch_up(dir.path(), Some(upto as u64), &mut meta());
        chat.send(dir.path(), text("more"), None).unwrap();
        // The daemon stops here and starts again.
        let mut again = Chat::load(dir.path(), false).unwrap();
        again.catch_up(dir.path(), None, &mut meta());
        let texts: Vec<&str> = (again.transcript.items().iter())
            .filter_map(|i| match &i.body {
                Body::Assistant { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(texts, ["hello!"]);
    }

    /// The list shows the chat info, so a change to it alone counts (review M4).
    #[test]
    fn info_changes_alone_count() {
        let dir = tmp();
        let mut chat = Chat::load(dir.path(), false).unwrap();
        let mut m = meta();
        m.model = Some("opus".into());
        m.resume_id = Some("s1".into());
        let init = |model: &str| {
            format!(
                r#"{{"type":"system","subtype":"init","session_id":"s1","model":"{model}","permissionMode":"default","slash_commands":["compact"]}}{}"#,
                "\n"
            )
        };
        assert!(chat.feed(dir.path(), init("claude-x").as_bytes(), &mut m).1);
        assert!(!chat.feed(dir.path(), init("claude-x").as_bytes(), &mut m).1);
        // The meta already says opus; the info said claude-x.
        let rid = request_id(&chat.control(Control::SetModel("opus".into())));
        let answer = format!("{}\n", response(&rid, None));
        assert!(chat.feed(dir.path(), answer.as_bytes(), &mut m).1);
        assert_eq!(chat.info().model.as_deref(), Some("opus"));
    }
}
