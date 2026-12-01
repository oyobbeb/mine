//! The chat view's common model (B§5.4): the items a Claude or Codex conversation becomes, the transcript that holds them, and
//! [`Lines`], which splits a chat child's stdout into lines at their byte offsets in `raw.jsonl`. Enums name their variant in
//! the `t` field like [`crate::proto`], except [`Answered`] and [`With`].

pub mod claude;
pub mod store;

use std::collections::HashMap;
use std::path::PathBuf;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::session::{PendingAsk, SessionState};

/// One entry of a conversation. An adapter sends the same `id` again to change it in place.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Item {
    pub id: String,
    /// The item this one is grouped under (a subagent's), if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    /// When the item first appeared (Unix milliseconds).
    pub ms: u64,
    pub body: Body,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "t")]
pub enum Body {
    /// A message the user sent. `queued` until the agent takes it in.
    User {
        text: String,
        #[serde(default)]
        images: u32,
        queued: bool,
    },
    /// Markdown text. Deltas grow it until it's `done`.
    Assistant {
        text: String,
        done: bool,
    },
    Thinking {
        text: String,
        done: bool,
    },
    /// A tool call. `summary` is its one-line form, `output` its result, and `took_ms` is set once it ends.
    Tool {
        name: String,
        summary: String,
        input: Value,
        status: Status,
        output: String,
        took_ms: Option<u64>,
    },
    /// A permission request. `request` is mine's number for it and `rid` the agent's; `answer` is set once it's answered.
    Approval {
        request: u64,
        rid: String,
        tool: String,
        summary: String,
        input: Value,
        suggestions: Option<Value>,
        answer: Option<Answered>,
    },
    /// AskUserQuestion.
    Question {
        request: u64,
        rid: String,
        input: Value,
        questions: Vec<Ask>,
        answer: Option<Answered>,
    },
    /// A plan waiting for approval.
    Plan {
        request: u64,
        rid: String,
        input: Value,
        plan: String,
        answer: Option<Answered>,
    },
    /// A subagent's group. Its items name this one as their `parent`.
    Subagent {
        title: String,
        status: Status,
    },
    TurnEnd {
        error: Option<String>,
        duration_ms: u64,
        cost_usd: Option<f64>,
    },
    /// Compaction, retries, and the raw text of anything unknown.
    Note {
        text: String,
    },
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub enum Status {
    Running,
    Succeeded,
    Failed,
}

/// One question of AskUserQuestion.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Ask {
    pub question: String,
    pub header: String,
    pub options: Vec<String>,
    pub multi: bool,
}

/// How a request was answered. Externally tagged (`"Allowed"`, `{"Answers":[…]}`): serde's internal tag can't carry the `Vec`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub enum Answered {
    Allowed,
    Always,
    Denied,
    Answers(Vec<String>),
    Cancelled,
}

/// What an answer adds to a plain allow. `Answers` holds one answer per question, in order; a multi-select joins its labels with
/// `", "`. Externally tagged like [`Answered`].
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub enum With {
    Always,
    Answers(Vec<String>),
}

/// The most of a tool's output an item keeps.
pub const TOOL_OUTPUT_MAX: usize = 32 * 1024; // ponytail: the tail is kept; the full text stays in raw.jsonl

/// A piece of a message the user sends.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "t")]
pub enum Content {
    Text {
        text: String,
    },
    /// `data` is base64.
    Image {
        media_type: String,
        data: String,
    },
    Path {
        path: PathBuf,
    },
}

/// When a message sent during a turn is taken in.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Priority {
    Now,
    Next,
    Later,
}

pub fn image(media_type: &str, bytes: &[u8]) -> Content {
    Content::Image {
        media_type: media_type.into(),
        data: STANDARD.encode(bytes),
    }
}

/// A conversation's items in order, found by id.
#[derive(Default, Clone, Debug)]
pub struct Transcript {
    items: Vec<Item>,
    index: HashMap<String, usize>,
}

impl Transcript {
    /// Folds items in order, as [`Transcript::apply`] does.
    pub fn from_items(items: Vec<Item>) -> Transcript {
        let mut t = Transcript::default();
        for item in items {
            t.apply(item);
        }
        t
    }

    pub fn items(&self) -> &[Item] {
        &self.items
    }

    pub fn get(&self, id: &str) -> Option<&Item> {
        self.index.get(id).map(|&i| &self.items[i])
    }

    /// Replaces the item with the same id in place, keeping its first `ms`, or appends it. Returns its index and whether it's new.
    pub fn apply(&mut self, mut item: Item) -> (usize, bool) {
        if let Some(&i) = self.index.get(&item.id) {
            item.ms = self.items[i].ms;
            self.items[i] = item;
            return (i, false);
        }
        self.index.insert(item.id.clone(), self.items.len());
        self.items.push(item);
        (self.items.len() - 1, true)
    }

    /// Appends text to an Assistant or Thinking item that isn't done. Returns its index, or `None` if there's no such item.
    pub fn delta(&mut self, id: &str, text: &str) -> Option<usize> {
        let &i = self.index.get(id)?;
        match &mut self.items[i].body {
            Body::Assistant {
                text: t,
                done: false,
            }
            | Body::Thinking {
                text: t,
                done: false,
            } => {
                t.push_str(text);
                Some(i)
            }
            _ => None,
        }
    }
}

/// The number of an open request: an Approval, Question or Plan not answered yet.
pub fn open_request(item: &Item) -> Option<u64> {
    match &item.body {
        Body::Approval {
            request,
            answer: None,
            ..
        }
        | Body::Question {
            request,
            answer: None,
            ..
        }
        | Body::Plan {
            request,
            answer: None,
            ..
        } => Some(*request),
        _ => None,
    }
}

/// A request's answer, if `body` is an Approval, Question or Plan.
pub fn answer_of(body: &mut Body) -> Option<&mut Option<Answered>> {
    match body {
        Body::Approval { answer, .. }
        | Body::Question { answer, .. }
        | Body::Plan { answer, .. } => Some(answer),
        _ => None,
    }
}

/// A chat session's state from its items, as the list shows it. Ended is the daemon's (no holder).
///
/// - Approval when a request is open. `pending` is the oldest open Approval only, since Allow/Deny can't answer a question
///   or a plan. `waiting` is its text, "Allow <summary>?", so a row's text names what its Allow answers. With no open
///   Approval, `waiting` is the oldest open request's text: its first question, or "Approve the plan?".
/// - Working while a User item is queued (ruling P-R8), or [`mid_turn`]. A queued message's replay replaces its item in place,
///   before the TurnEnd of the turn it was sent in, so the items show its own turn from its first block. The daemon also knows
///   the moment before that.
/// - Done when the last TurnEnd is newer than `viewed_ms`; else Idle.
pub fn status(
    items: &[Item],
    viewed_ms: Option<u64>,
) -> (SessionState, Option<String>, Option<PendingAsk>) {
    let (mut waiting, mut pending) = (None, None);
    for i in items.iter().filter(|i| open_request(i).is_some()) {
        let text = match &i.body {
            Body::Approval {
                request, summary, ..
            } => {
                pending.get_or_insert_with(|| PendingAsk {
                    request: *request,
                    summary: summary.clone(),
                    since_ms: i.ms,
                });
                continue;
            }
            Body::Question { questions, .. } => questions
                .first()
                .map(|q| q.question.clone())
                .unwrap_or_default(),
            _ => "Approve the plan?".into(),
        };
        waiting.get_or_insert(text);
    }
    if let Some(p) = &pending {
        waiting = Some(format!("Allow {}?", p.summary));
    }
    if waiting.is_some() {
        return (SessionState::Approval, waiting, pending);
    }
    let queued = items
        .iter()
        .any(|i| matches!(i.body, Body::User { queued: true, .. }));
    let state = if queued || mid_turn(items) {
        SessionState::Working
    } else {
        match last_turn_end(items).map(|e| items[e].ms) {
            Some(ms) if viewed_ms.is_none_or(|v| v < ms) => SessionState::Done,
            _ => SessionState::Idle,
        }
    };
    (state, None, None)
}

/// Anything but a Note follows the last TurnEnd: a turn has started and not ended.
pub fn mid_turn(items: &[Item]) -> bool {
    let after = &items[last_turn_end(items).map_or(0, |e| e + 1)..];
    after.iter().any(|i| !matches!(i.body, Body::Note { .. }))
}

fn last_turn_end(items: &[Item]) -> Option<usize> {
    items
        .iter()
        .rposition(|i| matches!(i.body, Body::TurnEnd { .. }))
}

/// One complete line of a chat child's stdout.
#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    /// Byte offset of the line in `raw.jsonl`.
    pub start: u64,
    /// Byte offset just past its `\n`.
    pub end: u64,
    /// The line without its `\n`.
    pub bytes: Vec<u8>,
}

/// Splits a byte stream into [`Line`]s, holding a partial line until its `\n` arrives. Works on bytes and decodes nothing, so
/// a chunk may end anywhere, even inside a UTF-8 character. After a relaunch, start a new one at the chat's resume offset (the
/// end of the last line read), then catch up from `raw.jsonl`, so no stale partial line is kept (P-R11).
pub struct Lines {
    /// Offset of the first held byte: the end of the last complete line.
    at: u64,
    buf: Vec<u8>,
}

impl Lines {
    pub fn new(at: u64) -> Lines {
        Lines {
            at,
            buf: Vec::new(),
        }
    }

    pub fn feed(&mut self, mut data: &[u8]) -> Vec<Line> {
        let mut out = Vec::new();
        while let Some(n) = data.iter().position(|&b| b == b'\n') {
            self.buf.extend_from_slice(&data[..n]);
            let bytes = std::mem::take(&mut self.buf);
            let start = self.at;
            self.at += bytes.len() as u64 + 1;
            out.push(Line {
                start,
                end: self.at,
                bytes,
            });
            data = &data[n + 1..];
        }
        self.buf.extend_from_slice(data);
        out
    }

    /// The end of the last complete line.
    pub fn boundary(&self) -> u64 {
        self.at
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn item(id: &str, ms: u64, body: Body) -> Item {
        Item {
            id: id.into(),
            parent: None,
            ms,
            body,
        }
    }

    fn note(id: &str, ms: u64, text: &str) -> Item {
        item(id, ms, Body::Note { text: text.into() })
    }

    fn user(id: &str, queued: bool) -> Item {
        let text = "hi".into();
        item(
            id,
            1,
            Body::User {
                text,
                images: 0,
                queued,
            },
        )
    }

    fn turn_end(id: &str, ms: u64) -> Item {
        let body = Body::TurnEnd {
            error: None,
            duration_ms: 1,
            cost_usd: None,
        };
        item(id, ms, body)
    }

    fn approval(answer: Option<Answered>) -> Item {
        let body = Body::Approval {
            request: 3,
            rid: "r1".into(),
            tool: "Write".into(),
            summary: "Write(out.txt)".into(),
            input: json!({"file_path": "out.txt"}),
            suggestions: None,
            answer,
        };
        item("req:r1", 7, body)
    }

    fn question(answer: Option<Answered>) -> Item {
        let ask = Ask {
            question: "Red or blue?".into(),
            header: "Color".into(),
            options: vec!["Red".into(), "Blue".into()],
            multi: false,
        };
        let body = Body::Question {
            request: 5,
            rid: "r2".into(),
            input: json!({}),
            questions: vec![ask],
            answer,
        };
        item("req:r2", 8, body)
    }

    #[test]
    fn status_from_items() {
        use SessionState::*;
        let state = |items: &[Item], viewed| status(items, viewed).0;
        assert_eq!(status(&[], None), (Idle, None, None));
        assert_eq!(state(&[user("u", false)], None), Working);
        assert_eq!(state(&[turn_end("e", 50), user("u", false)], None), Working);
        let done = [user("u", false), turn_end("e", 50)];
        assert_eq!(status(&done, None), (Done, None, None));
        assert_eq!(state(&done, Some(40)), Done);
        assert_eq!(state(&done, Some(60)), Idle);
        // A message sent during the turn is still to run (ruling P-R8), and so is a turn whose replay sits before the last TurnEnd.
        let queued = [user("u", false), user("q", true), turn_end("e", 50)];
        assert_eq!(state(&queued, Some(60)), Working);
        let open = Body::Assistant {
            text: String::new(),
            done: false,
        };
        let next = [
            user("u", false),
            user("q", false),
            turn_end("e", 50),
            item("@9", 51, open),
        ];
        assert_eq!(state(&next, Some(60)), Working);
        // A Note after the turn starts nothing.
        let noted = [user("u", false), turn_end("e", 50), note("n", 51, "x")];
        assert_eq!(state(&noted, Some(60)), Idle);

        let pending = PendingAsk {
            request: 3,
            summary: "Write(out.txt)".into(),
            since_ms: 7,
        };
        assert_eq!(
            status(&[user("u", false), approval(None)], None),
            (
                Approval,
                Some("Allow Write(out.txt)?".into()),
                Some(pending.clone())
            )
        );
        assert_eq!(
            status(&[user("u", false), question(None)], None),
            (Approval, Some("Red or blue?".into()), None)
        );
        let plan = Body::Plan {
            request: 6,
            rid: "r3".into(),
            input: json!({}),
            plan: "1. add bye".into(),
            answer: None,
        };
        assert_eq!(
            status(&[user("u", false), item("req:r3", 9, plan)], None),
            (Approval, Some("Approve the plan?".into()), None)
        );
        // Pending is the oldest open Approval, since Allow/Deny can't answer a question, and the waiting text is its own, so a
        // row never shows a question next to an Allow that approves a Write (review I1).
        assert_eq!(
            status(&[question(None), approval(None)], None),
            (
                Approval,
                Some("Allow Write(out.txt)?".into()),
                Some(pending)
            )
        );
        let blue = Answered::Answers(vec!["Blue".into()]);
        for closed in [
            [
                approval(Some(Answered::Allowed)),
                question(Some(Answered::Cancelled)),
            ],
            [approval(Some(Answered::Cancelled)), question(Some(blue))],
        ] {
            let items = [
                vec![user("u", false)],
                closed.to_vec(),
                vec![turn_end("e", 50)],
            ]
            .concat();
            assert_eq!(status(&items, None), (Done, None, None));
        }
    }

    #[test]
    fn lines_split_across_chunks_and_utf8_boundaries() {
        let geul = "글".as_bytes();
        let mut lines = Lines::new(0);
        let first = [r#"{"a":"한"#.as_bytes(), &geul[..1]].concat();
        assert!(lines.feed(&first).is_empty());
        let second = [&geul[1..], r#""}"#.as_bytes(), b"\n{"].concat();
        assert_eq!(
            lines.feed(&second),
            [Line {
                start: 0,
                end: 15,
                bytes: r#"{"a":"한글"}"#.as_bytes().to_vec(),
            }]
        );
        assert_eq!(lines.boundary(), 15);
        // The `{` is held and starts the next line.
        assert_eq!(
            lines.feed(b"}\n"),
            [Line {
                start: 15,
                end: 18,
                bytes: b"{}".to_vec(),
            }]
        );
        assert_eq!(lines.boundary(), 18);
    }

    #[test]
    fn apply_replaces_by_id_and_keeps_order_and_ms() {
        let mut t = Transcript::default();
        assert_eq!(t.apply(note("a", 1, "a")), (0, true));
        assert_eq!(t.apply(note("b", 2, "b")), (1, true));
        assert_eq!(t.apply(note("a", 9, "a'")), (0, false));
        assert_eq!(t.items(), [note("a", 1, "a'"), note("b", 2, "b")]);
        assert_eq!(t.get("b"), Some(&note("b", 2, "b")));
        assert_eq!(t.get("c"), None);
        let again = Transcript::from_items(vec![note("a", 1, "a"), note("a", 9, "a'")]);
        assert_eq!(again.items(), [note("a", 1, "a'")]);
    }

    #[test]
    fn delta_appends_only_to_open_text() {
        let mut t = Transcript::from_items(vec![
            item(
                "a",
                1,
                Body::Assistant {
                    text: "he".into(),
                    done: false,
                },
            ),
            item(
                "th",
                2,
                Body::Thinking {
                    text: "hm".into(),
                    done: false,
                },
            ),
            item(
                "d",
                3,
                Body::Assistant {
                    text: "x".into(),
                    done: true,
                },
            ),
            item(
                "tool",
                4,
                Body::Tool {
                    name: "Bash".into(),
                    summary: "ls".into(),
                    input: json!({}),
                    status: Status::Running,
                    output: String::new(),
                    took_ms: None,
                },
            ),
        ]);
        assert_eq!(t.delta("a", "llo"), Some(0));
        assert_eq!(t.delta("th", "m"), Some(1));
        let texts: Vec<_> = t.items()[..2]
            .iter()
            .map(|i| match &i.body {
                Body::Assistant { text, .. } | Body::Thinking { text, .. } => text.as_str(),
                _ => "",
            })
            .collect();
        assert_eq!(texts, ["hello", "hmm"]);
        assert_eq!(t.delta("d", "!"), None);
        assert_eq!(t.delta("tool", "!"), None);
        assert_eq!(t.delta("nope", "!"), None);
    }

    /// Every enum survives a JSON round trip, and `Answered` keeps its external tag (an internal one can't carry `Answers`'s Vec).
    #[test]
    fn items_and_content_round_trip_through_json() {
        let ask = Ask {
            question: "Red or blue?".into(),
            header: "Color".into(),
            options: vec!["Red".into(), "Blue".into()],
            multi: false,
        };
        let bodies = [
            Body::User {
                text: "hi".into(),
                images: 1,
                queued: true,
            },
            Body::Assistant {
                text: "**hello**".into(),
                done: true,
            },
            Body::Thinking {
                text: "hm".into(),
                done: false,
            },
            Body::Tool {
                name: "Read".into(),
                summary: "notes.txt".into(),
                input: json!({"file_path": "/Users/me/notes.txt"}),
                status: Status::Succeeded,
                output: "first line".into(),
                took_ms: Some(12),
            },
            Body::Approval {
                request: 1,
                rid: "r1".into(),
                tool: "Write".into(),
                summary: "out.txt".into(),
                input: json!({"file_path": "out.txt"}),
                suggestions: Some(json!([{"type": "setMode"}])),
                answer: Some(Answered::Always),
            },
            Body::Question {
                request: 2,
                rid: "r2".into(),
                input: json!({}),
                questions: vec![ask],
                answer: Some(Answered::Answers(vec!["Blue".into()])),
            },
            Body::Plan {
                request: 3,
                rid: "r3".into(),
                input: json!({}),
                plan: "1. add bye".into(),
                answer: None,
            },
            Body::Subagent {
                title: "read notes".into(),
                status: Status::Failed,
            },
            Body::TurnEnd {
                error: None,
                duration_ms: 4100,
                cost_usd: Some(0.034),
            },
            Body::Note {
                text: "Conversation compacted".into(),
            },
        ];
        for (n, body) in bodies.into_iter().enumerate() {
            let it = Item {
                id: format!("i{n}"),
                parent: (n % 2 == 0).then(|| "p".to_string()),
                ms: n as u64,
                body,
            };
            let text = serde_json::to_string(&it).unwrap();
            assert_eq!(serde_json::from_str::<Item>(&text).unwrap(), it, "{text}");
        }
        for answered in [
            Answered::Allowed,
            Answered::Always,
            Answered::Denied,
            Answered::Answers(vec!["a".into(), "b, c".into()]),
            Answered::Cancelled,
        ] {
            let text = serde_json::to_string(&answered).unwrap();
            assert_eq!(serde_json::from_str::<Answered>(&text).unwrap(), answered);
        }
        assert_eq!(
            serde_json::to_value(Answered::Answers(vec!["Blue".into()])).unwrap(),
            json!({"Answers": ["Blue"]})
        );
        assert_eq!(
            serde_json::to_value(note("n", 1, "x")).unwrap(),
            json!({"id": "n", "ms": 1, "body": {"t": "Note", "text": "x"}})
        );
        for content in [
            Content::Text { text: "hi".into() },
            image("image/png", b"hi"),
            Content::Path {
                path: "/Users/me/a.png".into(),
            },
        ] {
            let text = serde_json::to_string(&content).unwrap();
            assert_eq!(serde_json::from_str::<Content>(&text).unwrap(), content);
        }
        assert_eq!(
            image("image/png", b"hi"),
            Content::Image {
                media_type: "image/png".into(),
                data: "aGk=".into()
            }
        );
        assert_eq!(serde_json::to_value(Priority::Next).unwrap(), json!("next"));
        for with in [
            With::Always,
            With::Answers(vec!["Blue".into(), "a, b".into()]),
        ] {
            let text = serde_json::to_string(&with).unwrap();
            assert_eq!(serde_json::from_str::<With>(&text).unwrap(), with);
        }
        assert_eq!(
            serde_json::to_value(With::Answers(vec!["Blue".into()])).unwrap(),
            json!({"Answers": ["Blue"]})
        );
    }
}
