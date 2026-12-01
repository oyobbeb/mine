//! Claude Code's stream-json (B§5.4): [`line`] turns one stdout line into item changes, and the `*_line` functions and
//! [`answer`] build what mine writes to its stdin. Shapes follow `sdk.d.ts` of `@anthropic-ai/claude-agent-sdk`.

use serde_json::{Map, Value, json};

use super::{
    Answered, Ask, Body, Content, Item, Line, Priority, Status, TOOL_OUTPUT_MAX, Transcript, With,
};
use crate::hooks::ask_summary;

/// Lines carrying nothing for the screen, as `type` or `system/<subtype>`: the ones the fixtures show, plus the hook, state and
/// progress members of `sdk.d.ts`'s `SDKMessage`. Every `system/task_*` is ignored too: subagents group by `parent_tool_use_id`
/// for now (P-R14), so a group's title and status come from its `Agent` call.
const IGNORED: &[&str] = &[
    "command_lifecycle",
    "rate_limit_event",
    "system/status",
    "system/thinking_tokens",
    "system/hook_started",
    "system/hook_progress",
    "system/hook_response",
    "system/session_state_changed",
    "tool_progress",
];

/// What one stdout line means.
#[derive(Clone, Debug, PartialEq)]
#[allow(
    clippy::large_enum_variant,
    reason = "most are Items and live for one line, so a Box would only add an allocation each"
)]
pub enum Out {
    Item(Item),
    /// Text to append to an open Assistant or Thinking item.
    Delta {
        id: String,
        text: String,
    },
    /// From `system/init` (every field) and `result` (the id only).
    Session {
        id: String,
        model: Option<String>,
        mode: Option<String>,
        commands: Option<Vec<String>>,
    },
    /// The `control_response` to one of mine's requests.
    Response {
        request_id: String,
        error: Option<String>,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub enum Control {
    Interrupt,
    SetModel(String),
    SetEffort(String),
    SetMode(String),
}

/// Turns one stdout line into item changes. Stateless: `known` is the transcript before this line, and every id comes from
/// the stream or from the line's offset, so feeding the same line onto the same transcript gives the same changes. An
/// unparsable or unknown line (a torn tail included) becomes a Note with its raw text.
pub fn line(line: &Line, now_ms: u64, known: &Transcript) -> Vec<Out> {
    let at = format!("@{}", line.start);
    let note = || {
        let text = String::from_utf8_lossy(&line.bytes).into_owned();
        vec![item(at.clone(), None, now_ms, Body::Note { text })]
    };
    let Ok(v) = serde_json::from_slice::<Value>(&line.bytes) else {
        return note();
    };
    let parent = v["parent_tool_use_id"].as_str().map(String::from);
    let session = v["session_id"].as_str().filter(|s| !s.is_empty());
    let id = v["uuid"].as_str().map_or(at.clone(), String::from);
    let kind = match v["type"].as_str().unwrap_or_default() {
        "system" => format!("system/{}", v["subtype"].as_str().unwrap_or_default()),
        other => other.to_string(),
    };
    if IGNORED.contains(&kind.as_str()) || kind.starts_with("system/task_") {
        return Vec::new();
    }
    match kind.as_str() {
        // ponytail: `capabilities` isn't read; nothing branches on it yet.
        "system/init" => session
            .map(|id| Out::Session {
                id: id.into(),
                model: v["model"].as_str().map(String::from),
                mode: v["permissionMode"].as_str().map(String::from),
                commands: v["slash_commands"].as_array().map(|c| {
                    c.iter()
                        .filter_map(Value::as_str)
                        .map(String::from)
                        .collect()
                }),
            })
            .into_iter()
            .collect(),
        "system/compact_boundary" => {
            let text = "Conversation compacted".into();
            vec![item(at, None, now_ms, Body::Note { text })]
        }
        "stream_event" => stream(&v["event"], at, parent, now_ms, known),
        "assistant" => assistant(&v, parent, now_ms, known),
        "user" => user(&v, id, parent, now_ms, known),
        "result" => {
            let mut out: Vec<_> = known
                .items()
                .iter()
                .filter_map(|i| close(i, true))
                .collect();
            let error = (v["is_error"] == true).then(|| match v["result"].as_str() {
                Some(result) => result.to_string(),
                None if v["terminal_reason"]
                    .as_str()
                    .is_some_and(|r| r.starts_with("aborted")) =>
                {
                    "Interrupted".into()
                }
                None => v["subtype"].as_str().unwrap_or("error").into(),
            });
            let duration_ms = v["duration_ms"].as_u64().unwrap_or(0);
            let cost_usd = v["total_cost_usd"].as_f64();
            out.push(item(
                id,
                None,
                now_ms,
                Body::TurnEnd {
                    error,
                    duration_ms,
                    cost_usd,
                },
            ));
            if let Some(id) = session {
                out.push(Out::Session {
                    id: id.into(),
                    model: None,
                    mode: None,
                    commands: None,
                });
            }
            out
        }
        "control_request" if v["request"]["subtype"] == "can_use_tool" => {
            request(&v, line.start, now_ms, known)
        }
        "control_response" => {
            let r = &v["response"];
            let error = (r["subtype"] == "error")
                .then(|| r["error"].as_str().unwrap_or("error").to_string());
            vec![Out::Response {
                request_id: text(&r["request_id"]),
                error,
            }]
        }
        "control_cancel_request" => {
            let mut it = match known.get(&format!("req:{}", text(&v["request_id"]))) {
                Some(it) => it.clone(),
                None => return Vec::new(),
            };
            match answer_of(&mut it.body) {
                Some(answer) if answer.is_none() => *answer = Some(Answered::Cancelled),
                _ => return Vec::new(),
            }
            vec![Out::Item(it)]
        }
        _ => note(),
    }
}

/// `--include-partial-messages` events: a text or thinking block opens an item at the line's offset, deltas grow it, and the
/// next message start closes what the last one left open.
fn stream(
    ev: &Value,
    at: String,
    parent: Option<String>,
    now_ms: u64,
    known: &Transcript,
) -> Vec<Out> {
    match ev["type"].as_str() {
        Some("message_start") => known
            .items()
            .iter()
            .filter(|i| i.parent == parent)
            .filter_map(|i| close(i, false))
            .collect(),
        Some("content_block_start") => {
            let block = &ev["content_block"];
            let body = match block["type"].as_str() {
                Some("text") => Body::Assistant {
                    text: text(&block["text"]),
                    done: false,
                },
                Some("thinking") => Body::Thinking {
                    text: text(&block["thinking"]),
                    done: false,
                },
                _ => return Vec::new(),
            };
            vec![item(at, parent, now_ms, body)]
        }
        Some("content_block_delta") => {
            let delta = &ev["delta"];
            let (thinking, text) = match delta["type"].as_str() {
                Some("text_delta") => (false, &delta["text"]),
                Some("thinking_delta") => (true, &delta["thinking"]),
                _ => return Vec::new(),
            };
            let text = text.as_str().unwrap_or_default();
            let newest = known
                .items()
                .iter()
                .rev()
                .find(|i| i.parent == parent && open_text(i) == Some(thinking));
            match newest {
                Some(i) if !text.is_empty() => vec![Out::Delta {
                    id: i.id.clone(),
                    text: text.into(),
                }],
                _ => Vec::new(),
            }
        }
        _ => Vec::new(),
    }
}

/// A finished message. Its text and thinking blocks finish the items their stream opened, oldest first; tool calls become
/// Tool or Subagent items. AskUserQuestion and ExitPlanMode show as the cards their `can_use_tool` request makes instead.
fn assistant(v: &Value, parent: Option<String>, now_ms: u64, known: &Transcript) -> Vec<Out> {
    let uuid = v["uuid"].as_str().unwrap_or_default();
    let mut taken: Vec<&str> = Vec::new();
    let mut out = Vec::new();
    for (n, block) in blocks(&v["message"]["content"]).enumerate() {
        match block["type"].as_str() {
            Some(kind @ ("text" | "thinking")) => {
                let thinking = kind == "thinking";
                let open = known.items().iter().find(|i| {
                    i.parent == parent
                        && open_text(i) == Some(thinking)
                        && !taken.contains(&i.id.as_str())
                });
                let (id, ms) = match open {
                    Some(i) => {
                        taken.push(&i.id);
                        (i.id.clone(), i.ms)
                    }
                    None => (format!("{uuid}/{n}"), now_ms),
                };
                let text = text(&block[kind]);
                let body = match thinking {
                    true => Body::Thinking { text, done: true },
                    false => Body::Assistant { text, done: true },
                };
                out.push(item(id, parent.clone(), ms, body));
            }
            Some("tool_use") => {
                let name = block["name"].as_str().unwrap_or_default();
                let input = block["input"].clone();
                let body = match name {
                    "AskUserQuestion" | "ExitPlanMode" => continue,
                    "Task" | "Agent" => Body::Subagent {
                        title: [&input["description"], &input["subagent_type"]]
                            .iter()
                            .find_map(|t| t.as_str())
                            .unwrap_or(name)
                            .into(),
                        status: Status::Running,
                    },
                    _ => Body::Tool {
                        name: name.into(),
                        summary: ask_summary(name, &input),
                        input,
                        status: Status::Running,
                        output: String::new(),
                        took_ms: None,
                    },
                };
                out.push(item(text(&block["id"]), parent.clone(), now_ms, body));
            }
            _ => {}
        }
    }
    out
}

/// Tool results end their Tool or Subagent. Other content is the user's message when it's the replay of one mine sent
/// (`isReplay`, from `--replay-user-messages`) or a subagent's prompt, and a Note otherwise (the CLI's own
/// `[Request interrupted by user]`). Synthetic lines are the harness's, such as a subagent's hand-back, whose report its group
/// already shows, and give nothing.
fn user(
    v: &Value,
    id: String,
    parent: Option<String>,
    now_ms: u64,
    known: &Transcript,
) -> Vec<Out> {
    if v["isSynthetic"] == true {
        return Vec::new();
    }
    let content = &v["message"]["content"];
    let (mut out, mut texts, mut images) = (Vec::new(), Vec::new(), 0);
    texts.extend(content.as_str());
    for block in blocks(content) {
        match block["type"].as_str() {
            Some("tool_result") => out.extend(tool_result(block, now_ms, known)),
            Some("text") => texts.extend(block["text"].as_str()),
            Some("image") => images += 1,
            _ => {}
        }
    }
    if texts.is_empty() && images == 0 {
        return out;
    }
    let text = texts.join("\n");
    let body = match v["isReplay"] == true || parent.is_some() {
        true => Body::User {
            text,
            images,
            queued: false,
        },
        false => Body::Note { text },
    };
    out.push(item(id, parent, now_ms, body));
    out
}

fn tool_result(block: &Value, now_ms: u64, known: &Transcript) -> Option<Out> {
    let mut it = known.get(block["tool_use_id"].as_str()?)?.clone();
    let ended = match block["is_error"] == true {
        true => Status::Failed,
        false => Status::Succeeded,
    };
    match &mut it.body {
        Body::Tool {
            status,
            output,
            took_ms,
            ..
        } => {
            *status = ended;
            *output = keep_tail(result_text(&block["content"]));
            *took_ms = Some(now_ms.saturating_sub(it.ms));
        }
        Body::Subagent { status, .. } => *status = ended,
        _ => return None,
    }
    Some(Out::Item(it))
}

/// A permission request becomes a card: AskUserQuestion a Question, ExitPlanMode a Plan, anything else an Approval.
fn request(v: &Value, request: u64, now_ms: u64, known: &Transcript) -> Vec<Out> {
    let rid = text(&v["request_id"]);
    let id = format!("req:{rid}");
    if known.get(&id).is_some() {
        return Vec::new();
    }
    let r = &v["request"];
    let tool = r["tool_name"].as_str().unwrap_or_default();
    let input = r["input"].clone();
    let body = match tool {
        "AskUserQuestion" => Body::Question {
            request,
            rid,
            questions: blocks(&input["questions"])
                .map(|q| Ask {
                    question: text(&q["question"]),
                    header: text(&q["header"]),
                    options: blocks(&q["options"]).map(|o| text(&o["label"])).collect(),
                    multi: q["multiSelect"] == true,
                })
                .collect(),
            input,
            answer: None,
        },
        "ExitPlanMode" => Body::Plan {
            request,
            rid,
            plan: text(&input["plan"]),
            input,
            answer: None,
        },
        _ => Body::Approval {
            request,
            rid,
            tool: tool.into(),
            summary: ask_summary(tool, &input),
            input,
            suggestions: r["permission_suggestions"]
                .as_array()
                .filter(|s| !s.is_empty())
                .map(|s| Value::Array(s.clone())),
            answer: None,
        },
    };
    vec![item(id, None, now_ms, body)]
}

/// The `user` line for a message the user sends. A path goes as its text.
pub fn user_line(uuid: &str, content: &[Content], priority: Option<Priority>) -> Vec<u8> {
    let content: Vec<_> = content
        .iter()
        .map(|c| match c {
            Content::Text { text } => json!({"type": "text", "text": text}),
            Content::Image { media_type, data } => {
                json!({"type": "image", "source": {"type": "base64", "media_type": media_type, "data": data}})
            }
            Content::Path { path } => json!({"type": "text", "text": path.display().to_string()}),
        })
        .collect();
    let mut v = json!({
        "type": "user",
        "message": {"role": "user", "content": content},
        "parent_tool_use_id": null,
        "uuid": uuid,
    });
    if let Some(priority) = priority {
        v["priority"] = json!(priority);
    }
    to_line(&v)
}

pub fn control_line(request_id: &str, control: &Control) -> Vec<u8> {
    let request = match control {
        Control::Interrupt => json!({"subtype": "interrupt"}),
        Control::SetModel(model) => json!({"subtype": "set_model", "model": model}),
        Control::SetEffort(effort) => {
            json!({"subtype": "apply_flag_settings", "settings": {"effortLevel": effort}})
        }
        Control::SetMode(mode) => json!({"subtype": "set_permission_mode", "mode": mode}),
    };
    to_line(&json!({"type": "control_request", "request_id": request_id, "request": request}))
}

/// The `control_response` that answers an open request, and how the item records it. `None` if `item` isn't an open
/// request. A deny says `Keep planning` to a plan and `Denied from mine` to anything else.
pub fn answer(item: &Item, allow: bool, with: Option<&With>) -> Option<(Vec<u8>, Answered)> {
    let (rid, input, deny) = match &item.body {
        Body::Approval {
            rid,
            input,
            answer: None,
            ..
        }
        | Body::Question {
            rid,
            input,
            answer: None,
            ..
        } => (rid, input, "Denied from mine"),
        Body::Plan {
            rid,
            input,
            answer: None,
            ..
        } => (rid, input, "Keep planning"),
        _ => return None,
    };
    let (response, answered) = if allow {
        let mut response = json!({"behavior": "allow", "updatedInput": input});
        let answered = match (with, &item.body) {
            (
                Some(With::Always),
                Body::Approval {
                    suggestions: Some(s),
                    ..
                },
            ) => {
                response["updatedPermissions"] = s.clone();
                Answered::Always
            }
            (Some(With::Answers(answers)), Body::Question { questions, .. }) => {
                let map: Map<String, Value> = questions
                    .iter()
                    .zip(answers)
                    .map(|(q, a)| (q.question.clone(), Value::from(a.as_str())))
                    .collect();
                // An input that isn't an object goes back as it came: indexing into it would panic.
                if let Some(input) = response["updatedInput"].as_object_mut() {
                    input.insert("answers".into(), map.into());
                }
                Answered::Answers(answers.clone())
            }
            _ => Answered::Allowed,
        };
        (response, answered)
    } else {
        (
            json!({"behavior": "deny", "message": deny}),
            Answered::Denied,
        )
    };
    let line = json!({
        "type": "control_response",
        "response": {"subtype": "success", "request_id": rid, "response": response},
    });
    Some((to_line(&line), answered))
}

/// Note text and Tool input keep their tail like tool output. An Approval's input stays whole: [`answer`] sends it back as
/// `updatedInput`, so cutting it would change what the tool does.
fn item(id: String, parent: Option<String>, ms: u64, mut body: Body) -> Out {
    match &mut body {
        Body::Note { text } => *text = keep_tail(std::mem::take(text)),
        Body::Tool { input, .. } => cap(input),
        _ => {}
    }
    Out::Item(Item {
        id,
        parent,
        ms,
        body,
    })
}

fn text(v: &Value) -> String {
    v.as_str().unwrap_or_default().into()
}

fn blocks(v: &Value) -> impl Iterator<Item = &Value> {
    v.as_array().into_iter().flatten()
}

fn to_line(v: &Value) -> Vec<u8> {
    let mut bytes = v.to_string().into_bytes();
    bytes.push(b'\n');
    bytes
}

/// `Some(true)` for an open Thinking item, `Some(false)` for an open Assistant item.
fn open_text(i: &Item) -> Option<bool> {
    match i.body {
        Body::Assistant { done: false, .. } => Some(false),
        Body::Thinking { done: false, .. } => Some(true),
        _ => None,
    }
}

/// An open text item finished, or with `tools` a running Tool or Subagent failed. `None` if there's nothing to close.
fn close(i: &Item, tools: bool) -> Option<Out> {
    let mut it = i.clone();
    match &mut it.body {
        Body::Assistant { done, .. } | Body::Thinking { done, .. } if !*done => *done = true,
        Body::Tool { status, .. } | Body::Subagent { status, .. }
            if tools && *status == Status::Running =>
        {
            *status = Status::Failed
        }
        _ => return None,
    }
    Some(Out::Item(it))
}

fn answer_of(body: &mut Body) -> Option<&mut Option<Answered>> {
    match body {
        Body::Approval { answer, .. }
        | Body::Question { answer, .. }
        | Body::Plan { answer, .. } => Some(answer),
        _ => None,
    }
}

/// A tool result's text: a string, or its text blocks joined.
fn result_text(content: &Value) -> String {
    match content.as_str() {
        Some(s) => s.into(),
        None => blocks(content)
            .filter_map(|b| b["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
    }
}

/// [`keep_tail`] on every string in `v`.
fn cap(v: &mut Value) {
    match v {
        Value::String(s) => *s = keep_tail(std::mem::take(s)),
        Value::Array(a) => a.iter_mut().for_each(cap),
        Value::Object(o) => o.values_mut().for_each(cap),
        _ => {}
    }
}

/// At most [`TOOL_OUTPUT_MAX`] bytes from the end, cut on a char boundary, after a line saying how much was cut.
fn keep_tail(s: String) -> String {
    if s.len() <= TOOL_OUTPUT_MAX {
        return s;
    }
    let mut cut = s.len() - TOOL_OUTPUT_MAX;
    while !s.is_char_boundary(cut) {
        cut += 1;
    }
    format!("… ({cut} earlier bytes not shown)\n{}", &s[cut..])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::{Body, Lines, Status, TOOL_OUTPUT_MAX, image};
    use serde_json::{Value, json};

    const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/src/chat/fixtures");
    const ALL: [&str; 9] = [
        "plain",
        "tool",
        "approval",
        "question",
        "plan",
        "subagent",
        "interrupt",
        "resume",
        "queue",
    ];

    /// A fixture's stdout lines: `#` markers dropped, split by [`Lines`].
    fn fixture(name: &str) -> Vec<Line> {
        let text = std::fs::read_to_string(format!("{FIXTURES}/{name}.jsonl")).unwrap();
        let mut bytes = Vec::new();
        for l in text.lines().filter(|l| !l.starts_with('#')) {
            bytes.extend_from_slice(l.as_bytes());
            bytes.push(b'\n');
        }
        Lines::new(0).feed(&bytes)
    }

    fn lines_of(values: &[Value]) -> Vec<Line> {
        let mut bytes = Vec::new();
        for v in values {
            bytes.extend_from_slice(v.to_string().as_bytes());
            bytes.push(b'\n');
        }
        Lines::new(0).feed(&bytes)
    }

    fn find<'a>(lines: &'a [Line], needle: &str) -> &'a Line {
        lines
            .iter()
            .find(|l| String::from_utf8_lossy(&l.bytes).contains(needle))
            .unwrap()
    }

    fn parse(bytes: &[u8]) -> Value {
        serde_json::from_slice(bytes).unwrap()
    }

    /// Feeds lines in order with `now` = the line's start, so a run is reproducible. Applies items and deltas to `t`.
    fn feed(t: &mut Transcript, lines: &[Line]) -> Vec<Out> {
        let mut outs = Vec::new();
        for l in lines {
            for out in line(l, l.start, t) {
                match &out {
                    Out::Item(item) => {
                        t.apply(item.clone());
                    }
                    Out::Delta { id, text } => {
                        t.delta(id, text);
                    }
                    _ => {}
                }
                outs.push(out);
            }
        }
        outs
    }

    fn run(name: &str) -> (Transcript, Vec<Out>) {
        let mut t = Transcript::default();
        let outs = feed(&mut t, &fixture(name));
        (t, outs)
    }

    fn kind(item: &Item) -> String {
        serde_json::to_value(&item.body).unwrap()["t"]
            .as_str()
            .unwrap()
            .into()
    }

    fn first<'a>(t: &'a Transcript, kind_name: &str) -> &'a Item {
        t.items().iter().find(|i| kind(i) == kind_name).unwrap()
    }

    #[test]
    fn plain_turn_gives_user_assistant_turn_end() {
        let (t, outs) = run("plain");
        assert_eq!(
            t.items().iter().map(kind).collect::<Vec<_>>(),
            ["User", "Assistant", "TurnEnd"]
        );
        assert!(
            matches!(&t.items()[0].body, Body::User { text, images: 0, queued: false } if text == "Reply with the word hello.")
        );
        assert!(
            matches!(&t.items()[1].body, Body::Assistant { text, done: true } if !text.is_empty())
        );
        assert!(matches!(
            &t.items()[2].body,
            Body::TurnEnd {
                error: None,
                cost_usd: Some(_),
                ..
            }
        ));
        let init = outs.iter().find_map(|o| match o {
            Out::Session {
                id,
                model: Some(model),
                mode: Some(mode),
                commands: Some(commands),
            } => Some((id, model, mode, commands)),
            _ => None,
        });
        let (id, model, mode, commands) = init.unwrap();
        assert!(!id.is_empty());
        assert_eq!(
            (model.as_str(), mode.as_str()),
            ("claude-haiku-5-5", "auto")
        );
        assert!(commands.iter().any(|c| c == "compact"));
        // `result` repeats the id alone.
        assert!(outs.iter().any(|o| *o
            == Out::Session {
                id: id.clone(),
                model: None,
                mode: None,
                commands: None
            }));
    }

    #[test]
    fn streamed_text_and_its_final_message_are_one_item() {
        let start = find(&fixture("plain"), r#""type":"content_block_start""#).start;
        let (t, outs) = run("plain");
        let a = first(&t, "Assistant");
        assert_eq!(a.id, format!("@{start}"));
        let streamed: String = outs
            .iter()
            .filter_map(|o| match o {
                Out::Delta { id, text } if *id == a.id => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert!(
            matches!(&a.body, Body::Assistant { text, .. } if *text == streamed),
            "{streamed}"
        );
    }

    #[test]
    fn tool_call_succeeds_with_output() {
        let (t, _) = run("tool");
        let tools: Vec<_> = t.items().iter().filter(|i| kind(i) == "Tool").collect();
        assert_eq!(tools.len(), 1);
        let Body::Tool {
            name,
            summary,
            status,
            output,
            took_ms,
            ..
        } = &tools[0].body
        else {
            unreachable!()
        };
        assert_eq!((name.as_str(), *status), ("Read", Status::Succeeded));
        assert_eq!(summary, "Read(/Users/me/chat/notes.txt)");
        assert!(took_ms.is_some());
        assert!(output.contains("first line"), "{output}");
    }

    #[test]
    fn requests_become_cards_not_tools() {
        let req = find(&fixture("approval"), "can_use_tool").clone();
        let rid = parse(&req.bytes)["request_id"]
            .as_str()
            .unwrap()
            .to_string();
        let (t, _) = run("approval");
        let a = t.get(&format!("req:{rid}")).unwrap();
        assert!(
            matches!(&a.body, Body::Approval { request, rid: r, tool, summary, suggestions: Some(_), answer: None, .. }
                if *request == req.start && *r == rid && tool == "Write" && summary == "Write(/Users/me/chat/out.txt)"),
            "{a:?}"
        );

        let (t, _) = run("question");
        let Body::Question {
            questions,
            answer: None,
            ..
        } = &first(&t, "Question").body
        else {
            panic!("no open question")
        };
        assert_eq!(questions[0].question, "Do you prefer red or blue?");
        assert_eq!(questions[0].options, ["Red", "Blue"]);
        assert!(!questions[0].multi);

        let (t, _) = run("plan");
        assert!(
            matches!(&first(&t, "Plan").body, Body::Plan { plan, answer: None, .. } if plan.contains("bye"))
        );

        for name in ["approval", "question", "plan"] {
            let (t, _) = run(name);
            assert!(
                !t.items()
                    .iter()
                    .any(|i| matches!(&i.body, Body::Tool { name, .. } if name == "AskUserQuestion" || name == "ExitPlanMode")),
                "{name}"
            );
        }
    }

    #[test]
    fn cancel_request_marks_the_card_cancelled() {
        let (mut t, _) = run("approval");
        let Body::Approval { rid, .. } = &first(&t, "Approval").body else {
            unreachable!()
        };
        let cancel = lines_of(&[json!({"type": "control_cancel_request", "request_id": rid})]);
        let id = format!("req:{rid}");
        feed(&mut t, &cancel);
        assert!(matches!(
            &t.get(&id).unwrap().body,
            Body::Approval {
                answer: Some(Answered::Cancelled),
                ..
            }
        ));
        // Cancelling again, or an unknown request, changes nothing.
        assert!(line(&cancel[0], 1, &t).is_empty());
        let other = lines_of(&[json!({"type": "control_cancel_request", "request_id": "nope"})]);
        assert!(line(&other[0], 1, &t).is_empty());
    }

    #[test]
    fn subagent_children_carry_their_parent() {
        let (t, _) = run("subagent");
        let subs: Vec<_> = t.items().iter().filter(|i| kind(i) == "Subagent").collect();
        assert_eq!(subs.len(), 1);
        assert_eq!(
            subs[0].body,
            Body::Subagent {
                title: "Read notes.txt first line".into(),
                status: Status::Succeeded
            }
        );
        let children: Vec<_> = t
            .items()
            .iter()
            .filter(|i| i.parent.as_ref() == Some(&subs[0].id))
            .collect();
        assert!(
            children
                .iter()
                .any(|i| matches!(&i.body, Body::Tool { name, .. } if name == "Read")),
            "{children:?}"
        );
        // The subagent's hand-back is the harness's, not the user's.
        assert_eq!(
            t.items()
                .iter()
                .filter(|i| kind(i) == "User" && i.parent.is_none())
                .count(),
            1
        );
    }

    #[test]
    fn interrupt_leaves_no_open_text() {
        let (t, _) = run("interrupt");
        assert!(!t.items().iter().any(|i| matches!(
            i.body,
            Body::Assistant { done: false, .. } | Body::Thinking { done: false, .. }
        )));
        assert!(
            matches!(&first(&t, "TurnEnd").body, Body::TurnEnd { error: Some(e), .. } if e == "Interrupted")
        );
        // The CLI's own `[Request interrupted by user]` isn't a message the user sent.
        assert_eq!(t.items().iter().filter(|i| kind(i) == "User").count(), 1);
    }

    #[test]
    fn unknown_and_broken_lines_become_notes() {
        let torn = [
            &br#"{"type":"assistant","message":{"content":[{"type":"text","text":""#[..],
            "한".as_bytes(),
        ]
        .concat();
        let torn = &torn[..torn.len() - 1];
        for raw in [&br#"{"type":"from_the_future"}"#[..], b"not json", torn] {
            let l = Line {
                start: 7,
                end: 8 + raw.len() as u64,
                bytes: raw.to_vec(),
            };
            let note = Item {
                id: "@7".into(),
                parent: None,
                ms: 1,
                body: Body::Note {
                    text: String::from_utf8_lossy(raw).into(),
                },
            };
            assert_eq!(line(&l, 1, &Transcript::default()), [Out::Item(note)]);
        }
    }

    #[test]
    fn hooks_and_progress_are_ignored_and_compaction_is_a_note() {
        for quiet in [
            json!({"type": "system", "subtype": "hook_started", "hook_id": "h", "hook_name": "SessionStart:startup", "hook_event": "SessionStart"}),
            json!({"type": "system", "subtype": "hook_progress", "hook_id": "h", "stdout": "x"}),
            json!({"type": "system", "subtype": "hook_response", "hook_id": "h", "outcome": "success"}),
            json!({"type": "system", "subtype": "session_state_changed", "state": "idle"}),
            json!({"type": "tool_progress", "tool_use_id": "tu1", "tool_name": "Bash", "elapsed_time_seconds": 3}),
        ] {
            let l = &lines_of(std::slice::from_ref(&quiet))[0];
            assert_eq!(line(l, 1, &Transcript::default()), [], "{quiet}");
        }
        let l = &lines_of(&[
            json!({"type": "system", "subtype": "compact_boundary", "compact_metadata": {"trigger": "auto"}}),
        ])[0];
        let text = "Conversation compacted".into();
        assert_eq!(
            line(l, 1, &Transcript::default()),
            [item("@0".into(), None, 1, Body::Note { text })]
        );
    }

    #[test]
    fn init_and_result_without_a_session_id_give_no_session() {
        let lines = lines_of(&[
            json!({"type": "system", "subtype": "init", "session_id": "", "model": "m"}),
            json!({"type": "system", "subtype": "init", "model": "m"}),
            json!({"type": "result", "subtype": "success", "session_id": "", "uuid": "r1"}),
        ]);
        let outs = feed(&mut Transcript::default(), &lines);
        assert!(
            !outs.iter().any(|o| matches!(o, Out::Session { .. })),
            "{outs:?}"
        );
        assert!(matches!(
            &outs[..],
            [Out::Item(Item {
                body: Body::TurnEnd { .. },
                ..
            })]
        ));
    }

    /// B§3: no input kills the adapter, even a request whose input isn't an object.
    #[test]
    fn a_question_whose_input_is_not_an_object_still_answers() {
        for input in [json!("x"), json!([1])] {
            let mut t = Transcript::default();
            feed(
                &mut t,
                &lines_of(&[
                    json!({"type": "control_request", "request_id": "r1", "request": {"subtype": "can_use_tool", "tool_name": "AskUserQuestion", "input": input}}),
                ]),
            );
            let q = t.get("req:r1").unwrap();
            let blue = With::Answers(vec!["Blue".into()]);
            let (bytes, answered) = answer(q, true, Some(&blue)).unwrap();
            assert_eq!(parse(&bytes)["response"]["response"]["updatedInput"], input);
            assert_eq!(answered, Answered::Answers(vec!["Blue".into()]));
        }
    }

    /// Notes and tool inputs keep their tail like tool output. An Approval's input is sent back as `updatedInput`, so it stays
    /// whole.
    #[test]
    fn long_notes_and_tool_inputs_keep_the_tail() {
        let big = "x".repeat(TOOL_OUTPUT_MAX * 2);
        let raw = json!({"type": "from_the_future", "data": big}).to_string();
        let l = Line {
            start: 0,
            end: raw.len() as u64 + 1,
            bytes: raw.clone().into_bytes(),
        };
        let [
            Out::Item(Item {
                body: Body::Note { text },
                ..
            }),
        ] = &line(&l, 1, &Transcript::default())[..]
        else {
            panic!("no note")
        };
        assert!(text.starts_with("… ("), "{}", &text[..20]);
        assert!(text.len() < TOOL_OUTPUT_MAX + 64, "{}", text.len());
        assert!(text.ends_with(&raw[raw.len() - 100..]));

        let input = json!({"file_path": "/Users/me/a.txt", "content": big});
        let mut t = Transcript::default();
        feed(
            &mut t,
            &lines_of(&[
                json!({"type": "assistant", "message": {"content": [{"type": "tool_use", "id": "tu1", "name": "Write", "input": input}]}, "parent_tool_use_id": null, "uuid": "u1"}),
                json!({"type": "control_request", "request_id": "r1", "request": {"subtype": "can_use_tool", "tool_name": "Write", "input": input}}),
            ]),
        );
        let Body::Tool {
            input: kept,
            summary,
            ..
        } = &t.get("tu1").unwrap().body
        else {
            unreachable!()
        };
        assert_eq!(summary, "Write(/Users/me/a.txt)");
        assert_eq!(kept["file_path"], "/Users/me/a.txt");
        let content = kept["content"].as_str().unwrap();
        assert!(content.len() < TOOL_OUTPUT_MAX + 64, "{}", content.len());
        assert!(content.starts_with("… (") && content.ends_with(&big[big.len() - 100..]));
        let a = t.get("req:r1").unwrap();
        assert!(matches!(&a.body, Body::Approval { input: whole, .. } if *whole == input));
        let (bytes, _) = answer(a, true, None).unwrap();
        assert_eq!(parse(&bytes)["response"]["response"]["updatedInput"], input);
    }

    /// A daemon that dies after line p keeps the items it recorded and the end T of the last line that gave one. Feeding every
    /// line from T onto those items ends where one uninterrupted run does (P-R1).
    #[test]
    fn refeeding_after_the_last_record_changes_nothing() {
        for name in ALL {
            let lines = fixture(name);
            let whole = run(name).0;
            for p in 0..=lines.len() {
                let mut t = Transcript::default();
                let (mut records, mut resume) = (Vec::new(), 0);
                for l in &lines[..p] {
                    for out in feed(&mut t, std::slice::from_ref(l)) {
                        if let Out::Item(item) = out {
                            records.push(item);
                            resume = l.end;
                        }
                    }
                }
                let mut t = Transcript::from_items(records);
                let rest: Vec<_> = lines
                    .iter()
                    .filter(|l| l.start >= resume)
                    .cloned()
                    .collect();
                feed(&mut t, &rest);
                assert_eq!(t.items(), whole.items(), "{name}, crash after line {p}");
            }
        }
    }

    #[test]
    fn huge_tool_output_keeps_the_tail() {
        // 3-byte characters, so a plain byte cut would land inside one.
        let big = "가".repeat((1 << 20) / 3 + 1);
        let mut t = Transcript::default();
        feed(
            &mut t,
            &lines_of(&[
                json!({"type": "assistant", "message": {"content": [{"type": "tool_use", "id": "tu1", "name": "Bash", "input": {"command": "yes"}}]}, "parent_tool_use_id": null, "uuid": "u1"}),
                json!({"type": "user", "message": {"content": [{"type": "tool_result", "tool_use_id": "tu1", "content": big}]}, "parent_tool_use_id": null, "uuid": "u2"}),
            ]),
        );
        let Body::Tool { output, status, .. } = &t.get("tu1").unwrap().body else {
            unreachable!()
        };
        assert_eq!(*status, Status::Succeeded);
        let (cut, tail) = output
            .strip_prefix("… (")
            .unwrap()
            .split_once(" earlier bytes not shown)\n")
            .unwrap();
        let cut: usize = cut.parse().unwrap();
        assert_eq!(tail, &big[cut..]);
        assert!(
            tail.len() <= TOOL_OUTPUT_MAX && tail.len() + 3 > TOOL_OUTPUT_MAX,
            "{}",
            tail.len()
        );
        assert!(
            output
                .as_bytes()
                .ends_with(&big.as_bytes()[big.len() - 100..])
        );
    }

    #[test]
    fn answers_build_control_responses() {
        let (t, _) = run("approval");
        let a = first(&t, "Approval");
        let Body::Approval {
            rid,
            input,
            suggestions,
            ..
        } = &a.body
        else {
            unreachable!()
        };
        let reply = |inner: Value| json!({"type": "control_response", "response": {"subtype": "success", "request_id": rid, "response": inner}});
        let (bytes, answered) = answer(a, true, None).unwrap();
        assert_eq!(bytes.last(), Some(&b'\n'));
        assert_eq!(
            parse(&bytes),
            reply(json!({"behavior": "allow", "updatedInput": input}))
        );
        assert_eq!(answered, Answered::Allowed);
        let (bytes, answered) = answer(a, true, Some(&With::Always)).unwrap();
        assert_eq!(
            parse(&bytes),
            reply(
                json!({"behavior": "allow", "updatedInput": input, "updatedPermissions": suggestions})
            )
        );
        assert_eq!(answered, Answered::Always);
        let (bytes, answered) = answer(a, false, None).unwrap();
        assert_eq!(
            parse(&bytes),
            reply(json!({"behavior": "deny", "message": "Denied from mine"}))
        );
        assert_eq!(answered, Answered::Denied);

        let (t, _) = run("question");
        let q = first(&t, "Question");
        let Body::Question { input, .. } = &q.body else {
            unreachable!()
        };
        let blue = With::Answers(vec!["Blue".into()]);
        let (bytes, answered) = answer(q, true, Some(&blue)).unwrap();
        let updated = &parse(&bytes)["response"]["response"]["updatedInput"];
        assert_eq!(
            updated["answers"],
            json!({"Do you prefer red or blue?": "Blue"})
        );
        assert_eq!(updated["questions"], input["questions"]);
        assert_eq!(answered, Answered::Answers(vec!["Blue".into()]));

        let (t, _) = run("plan");
        let p = first(&t, "Plan");
        let (bytes, answered) = answer(p, false, None).unwrap();
        assert_eq!(
            parse(&bytes)["response"]["response"],
            json!({"behavior": "deny", "message": "Keep planning"})
        );
        assert_eq!(answered, Answered::Denied);
        let (bytes, _) = answer(p, true, None).unwrap();
        assert_eq!(parse(&bytes)["response"]["response"]["behavior"], "allow");

        for closed in [Answered::Allowed, Answered::Cancelled] {
            let mut done = a.clone();
            if let Body::Approval { answer, .. } = &mut done.body {
                *answer = Some(closed);
            }
            assert_eq!(answer(&done, true, None), None);
        }
        assert_eq!(answer(first(&t, "User"), true, None), None);
    }

    #[test]
    fn control_and_user_lines() {
        assert_eq!(
            parse(&control_line("mine-1", &Control::Interrupt)),
            json!({"type": "control_request", "request_id": "mine-1", "request": {"subtype": "interrupt"}})
        );
        for (control, request) in [
            (
                Control::SetModel("opus".into()),
                json!({"subtype": "set_model", "model": "opus"}),
            ),
            (
                Control::SetEffort("high".into()),
                json!({"subtype": "apply_flag_settings", "settings": {"effortLevel": "high"}}),
            ),
            (
                Control::SetMode("plan".into()),
                json!({"subtype": "set_permission_mode", "mode": "plan"}),
            ),
        ] {
            assert_eq!(parse(&control_line("mine-2", &control))["request"], request);
        }
        let content = [
            Content::Text { text: "hi".into() },
            image("image/png", b"hi"),
            Content::Path {
                path: "/Users/me/a.png".into(),
            },
        ];
        let bytes = user_line("u1", &content, None);
        assert_eq!(bytes.last(), Some(&b'\n'));
        assert_eq!(
            parse(&bytes),
            json!({"type": "user", "message": {"role": "user", "content": [
                {"type": "text", "text": "hi"},
                {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "aGk="}},
                {"type": "text", "text": "/Users/me/a.png"},
            ]}, "parent_tool_use_id": null, "uuid": "u1"})
        );
        assert_eq!(
            parse(&user_line("u2", &content[..1], Some(Priority::Next)))["priority"],
            "next"
        );
    }

    #[test]
    fn fixtures_are_scrubbed() {
        for entry in std::fs::read_dir(FIXTURES).unwrap() {
            let path = entry.unwrap().path();
            let text = std::fs::read_to_string(&path).unwrap();
            let name = path.display();
            assert!(!text.contains("/home/"), "{name}");
            for (i, _) in text.match_indices("/Users/") {
                let rest = &text[i + "/Users/".len()..];
                let ok = rest.strip_prefix("me").is_some_and(|r| {
                    !r.starts_with(|c: char| c.is_alphanumeric() || "-_.".contains(c))
                });
                assert!(
                    ok,
                    "{name}: /Users/{}",
                    rest.chars().take(20).collect::<String>()
                );
            }
            for (i, _) in text.match_indices('@') {
                let domain: String = text[i + 1..]
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric() || *c == '.' || *c == '-')
                    .collect();
                let domain = domain.trim_end_matches('.');
                assert!(
                    !domain.contains('.') || domain == "example.com",
                    "{name}: @{domain}"
                );
            }
        }
    }
}
