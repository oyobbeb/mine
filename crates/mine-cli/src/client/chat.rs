//! A chat session as a text conversation (B§5.10): its items as plain lines above a one-line input, and the keys that send,
//! stop, and answer its requests.

use mine_core::chat::{Answered, Body, Content, Item, Status, Transcript, With, open_request};
use mine_core::proto::ToDaemon;
use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};

use crate::client::ui::{MUTED, YELLOW};

pub struct Chat {
    pub transcript: Transcript,
    pub input: String,
    /// Lines scrolled up from the bottom.
    pub scroll: usize,
    /// The labels picked so far for the questions of Question request `.0`.
    answers: (u64, Vec<String>),
    /// The start of a UTF-8 character whose rest comes in the next read.
    partial: Vec<u8>,
}

impl Chat {
    pub fn new(items: Vec<Item>) -> Chat {
        Chat {
            transcript: Transcript::from_items(items),
            input: String::new(),
            scroll: 0,
            answers: (0, Vec::new()),
            partial: Vec::new(),
        }
    }

    /// The whole conversation, wrapped at `width`. A subagent's items stay inside its one line.
    pub fn lines(&self, width: u16) -> Vec<Line<'static>> {
        let mut out = Vec::new();
        for item in self
            .transcript
            .items()
            .iter()
            .filter(|i| i.parent.is_none())
        {
            for (text, style) in self.item_lines(item) {
                wrap(&text, style, width, &mut out);
            }
        }
        out
    }

    fn item_lines(&self, item: &Item) -> Vec<(String, Style)> {
        let (plain, ask) = (Style::new(), Style::new().fg(YELLOW));
        let mut out = match &item.body {
            Body::User { text, queued, .. } => {
                let mut lines = split(&format!("> {text}"), plain);
                if let Some((last, _)) = lines.last_mut().filter(|_| *queued) {
                    last.push_str("  (queued)");
                }
                lines
            }
            Body::Assistant { text, .. } => split(text, plain),
            Body::Thinking { .. } => Vec::new(),
            Body::Tool {
                summary,
                status,
                took_ms,
                ..
            } => {
                let secs = took_ms
                    .filter(|_| *status != Status::Running)
                    .map_or(String::new(), |ms| format!(" {:.1}s", ms as f64 / 1000.0));
                vec![(format!("· {summary}  {}{secs}", mark(*status)), plain)]
            }
            Body::Subagent { title, status } => {
                let items = self.transcript.items();
                let n = items
                    .iter()
                    .filter(|i| i.parent.as_ref() == Some(&item.id))
                    .count();
                let text = format!("· Subagent  {title}  {}  ({n} steps)", mark(*status));
                vec![(text, plain)]
            }
            Body::Approval {
                summary,
                answer: None,
                ..
            } => vec![(format!("◆ Allow {summary}?  y Allow · n Deny"), ask)],
            Body::Approval {
                summary,
                answer: Some(a),
                ..
            } => vec![(answered(a, summary), plain)],
            Body::Question {
                request,
                questions,
                answer: None,
                ..
            } => {
                let next = questions.get(self.picked(*request).len());
                next.map(|q| {
                    let options = q.options.iter().enumerate();
                    let keys: Vec<_> = options.map(|(n, o)| format!("{} {o}", n + 1)).collect();
                    (format!("◆ {}  {}", q.question, keys.join(" · ")), ask)
                })
                .into_iter()
                .collect()
            }
            Body::Question {
                answer: Some(a), ..
            } => {
                let text = match a {
                    Answered::Allowed | Answered::Always => "· Answered".into(),
                    Answered::Denied => "· Skipped".into(),
                    a => answered(a, ""),
                };
                vec![(text, plain)]
            }
            Body::Plan { plan, answer, .. } => {
                let mut lines = split(plan, plain);
                lines.push(match answer {
                    None => (
                        "◆ Approve the plan?  y Approve · n Keep planning".into(),
                        ask,
                    ),
                    Some(a) => (answered(a, "the plan"), plain),
                });
                lines
            }
            Body::TurnEnd { error: Some(e), .. } => vec![(format!("— Error: {e}"), plain)],
            Body::TurnEnd {
                duration_ms,
                cost_usd,
                ..
            } => {
                let cost = cost_usd.map_or(String::new(), |c| format!(" · ${c:.2}"));
                let secs = *duration_ms as f64 / 1000.0;
                vec![(format!("— {secs:.1}s{cost}"), plain)]
            }
            Body::Note { text } => split(&format!("· {text}"), Style::new().fg(MUTED)),
        };
        // ratatui drops control characters, so a tab would lose its indent.
        for (text, _) in &mut out {
            if text.contains('\t') {
                *text = text.replace('\t', "    ");
            }
        }
        out
    }

    /// The labels picked so far for Question `request`.
    fn picked(&self, request: u64) -> &[String] {
        if self.answers.0 == request {
            &self.answers.1
        } else {
            &[]
        }
    }

    /// Typed keys. Enter sends the input, a lone Esc stops the turn, and other escape sequences (arrows, Alt) are dropped. With
    /// an empty input, `y`/`n` answer the oldest open Approval or Plan, and `1`–`9` the oldest open Question.
    pub fn keys(&mut self, id: &str, bytes: &[u8]) -> Vec<ToDaemon> {
        self.scroll = 0;
        if bytes == b"\x1b" {
            self.partial.clear();
            return vec![ToDaemon::Interrupt { id: id.into() }];
        }
        let mut data = std::mem::take(&mut self.partial);
        data.extend(without_escapes(bytes));
        if let Err(e) = std::str::from_utf8(&data)
            && e.error_len().is_none()
        {
            self.partial = data.split_off(e.valid_up_to());
        }
        let mut out = Vec::new();
        for c in String::from_utf8_lossy(&data).chars() {
            match c {
                '\r' if !self.input.trim().is_empty() => {
                    let text = std::mem::take(&mut self.input);
                    out.push(ToDaemon::Send {
                        id: id.into(),
                        content: vec![Content::Text { text }],
                        priority: None,
                    });
                }
                '\x7f' | '\x08' => {
                    self.input.pop();
                }
                c if self.input.is_empty() && self.answer(id, c, &mut out) => {}
                c if !c.is_control() => self.input.push(c),
                _ => {}
            }
        }
        out
    }

    /// Answers the oldest open request that takes key `c`: `y`/`n` an Approval or Plan, a digit a Question. A Question's answer
    /// goes out once each of its questions has a label. True if `c` was taken.
    fn answer(&mut self, id: &str, c: char, out: &mut Vec<ToDaemon>) -> bool {
        let takes = |body: &Body| match body {
            Body::Question { .. } => c.is_ascii_digit() && c != '0',
            _ => c == 'y' || c == 'n',
        };
        let items = self.transcript.items();
        let mut requests = items.iter().filter_map(|i| Some((i, open_request(i)?)));
        let Some((open, request)) = requests.find(|(i, _)| takes(&i.body)) else {
            return false;
        };
        let reply = |allow, with| ToDaemon::Answer {
            id: id.into(),
            request,
            allow,
            with,
        };
        match &open.body {
            Body::Question { questions, .. } => {
                if self.answers.0 != request {
                    self.answers = (request, Vec::new());
                }
                let picked = &mut self.answers.1;
                let option = c as usize - '1' as usize;
                let Some(label) = questions
                    .get(picked.len())
                    .and_then(|q| q.options.get(option))
                else {
                    return true;
                };
                picked.push(label.clone());
                if picked.len() == questions.len() {
                    out.push(reply(true, Some(With::Answers(std::mem::take(picked)))));
                }
            }
            _ => out.push(reply(c == 'y', None)),
        }
        true
    }

    /// Pasted text joins the input, its lines joined with one space and each tab a space. Terminals send a pasted line break as
    /// `\r`, `\n` or `\r\n`.
    pub fn paste(&mut self, text: &[u8]) {
        self.scroll = 0;
        let text = String::from_utf8_lossy(text);
        let lines: Vec<_> = text.split(['\r', '\n']).filter(|l| !l.is_empty()).collect();
        let joined = lines.join(" ").replace('\t', " ");
        self.input
            .extend(joined.chars().filter(|c| !c.is_control()));
    }

    /// Scrolls `step` lines up (down if negative), no further than the top of the conversation as `area` shows it.
    pub fn scroll_by(&mut self, step: i32, area: Rect) {
        let top = self.lines(area.width).len().saturating_sub(rows(area));
        self.scroll = self.scroll.saturating_add_signed(step as isize).min(top);
    }
}

fn mark(status: Status) -> &'static str {
    match status {
        Status::Running => "…",
        Status::Succeeded => "✓",
        Status::Failed => "✗",
    }
}

/// An answered request's line. `summary` names what an Allow or Deny was for.
fn answered(answer: &Answered, summary: &str) -> String {
    match answer {
        Answered::Allowed | Answered::Always => format!("· Allowed {summary}"),
        Answered::Denied => format!("· Denied {summary}"),
        Answered::Answers(labels) => format!("· Answered: {}", labels.join(", ")),
        Answered::Cancelled => "· Cancelled".into(),
    }
}

/// `bytes` without escape sequences: CSI (`ESC [ … final`), SS3 (`ESC O x`), and Alt with a key (`ESC x`).
fn without_escapes(bytes: &[u8]) -> Vec<u8> {
    let (mut out, mut rest) = (Vec::new(), bytes);
    while let Some(n) = rest.iter().position(|&b| b == 0x1b) {
        out.extend_from_slice(&rest[..n]);
        rest = &rest[n + 1..];
        let len = match rest.first() {
            Some(b'[') => rest[1..]
                .iter()
                .position(|b| (0x40..=0x7e).contains(b))
                .map_or(rest.len(), |end| end + 2),
            Some(b'O') => 2,
            // Alt with a multibyte key drops the whole character.
            Some(&lead) if lead >= 0xc0 => lead.leading_ones() as usize,
            Some(_) => 1,
            None => 0,
        };
        rest = &rest[len.min(rest.len())..];
    }
    out.extend_from_slice(rest);
    out
}

fn split(text: &str, style: Style) -> Vec<(String, Style)> {
    text.lines().map(|l| (l.to_string(), style)).collect()
}

fn cols(c: char) -> usize {
    Span::raw(&*c.encode_utf8(&mut [0; 4])).width()
}

/// Cuts `text` into rows no wider than `width` columns.
///
/// ponytail: breaks mid-word; word wrap when long replies read badly.
fn wrap(text: &str, style: Style, width: u16, out: &mut Vec<Line<'static>>) {
    let max = usize::from(width.max(1));
    let (mut row, mut used) = (String::new(), 0);
    for c in text.chars() {
        if used + cols(c) > max && !row.is_empty() {
            out.push(Line::styled(std::mem::take(&mut row), style));
            used = 0;
        }
        row.push(c);
        used += cols(c);
    }
    out.push(Line::styled(row, style));
}

/// The rows above the input row.
fn rows(area: Rect) -> usize {
    usize::from(area.height.saturating_sub(1))
}

/// Paints the bottom of the conversation, `scroll` lines up, above the input row `› {input}`. Returns where the input's cursor
/// goes. An input wider than the row shows its end.
///
/// ponytail: rewraps the whole conversation each frame; keep each item's lines if a long chat lags.
pub fn draw(buf: &mut Buffer, area: Rect, chat: &Chat) -> Position {
    if area.is_empty() {
        return area.as_position();
    }
    let lines = chat.lines(area.width);
    let end = lines.len() - chat.scroll.min(lines.len().saturating_sub(rows(area)));
    for (y, line) in (area.y..).zip(&lines[end.saturating_sub(rows(area))..end]) {
        buf.set_line(area.x, y, line, area.width);
    }
    // Two columns for `› `, and one left for the cursor.
    let room = usize::from(area.width).saturating_sub(3);
    let (mut start, mut used) = (chat.input.len(), 0);
    for (i, c) in chat.input.char_indices().rev() {
        used += cols(c);
        if used > room {
            break;
        }
        start = i;
    }
    let y = area.bottom() - 1;
    let row = Line::raw(format!("› {}", &chat.input[start..]));
    let (x, _) = buf.set_line(area.x, y, &row, area.width);
    Position::new(x.min(area.right() - 1), y)
}

#[cfg(test)]
mod tests {
    use super::*;
    use mine_core::chat::{Answered, Ask, Body, Content, Status, With};
    use serde_json::json;

    fn item(id: &str, body: Body) -> Item {
        Item {
            id: id.into(),
            parent: None,
            ms: 0,
            body,
        }
    }

    fn user(id: &str, text: &str, queued: bool) -> Item {
        let text = text.into();
        item(
            id,
            Body::User {
                text,
                images: 0,
                queued,
            },
        )
    }

    fn note(id: &str, text: &str) -> Item {
        item(id, Body::Note { text: text.into() })
    }

    fn tool(id: &str, summary: &str, status: Status, took_ms: Option<u64>) -> Item {
        let body = Body::Tool {
            name: "Bash".into(),
            summary: summary.into(),
            input: json!({}),
            status,
            output: String::new(),
            took_ms,
        };
        item(id, body)
    }

    fn approval(request: u64, answer: Option<Answered>) -> Item {
        let body = Body::Approval {
            request,
            rid: "r1".into(),
            tool: "Write".into(),
            summary: "Write(out.txt)".into(),
            input: json!({}),
            suggestions: None,
            answer,
        };
        item(&format!("req:{request}"), body)
    }

    fn ask(question: &str, options: &[&str]) -> Ask {
        Ask {
            question: question.into(),
            header: String::new(),
            options: options.iter().map(|o| o.to_string()).collect(),
            multi: false,
        }
    }

    fn question(request: u64, questions: Vec<Ask>, answer: Option<Answered>) -> Item {
        let body = Body::Question {
            request,
            rid: "r2".into(),
            input: json!({}),
            questions,
            answer,
        };
        item(&format!("req:{request}"), body)
    }

    fn plan(request: u64, answer: Option<Answered>) -> Item {
        let body = Body::Plan {
            request,
            rid: "r3".into(),
            input: json!({}),
            plan: "1. add bye\n2. test it".into(),
            answer,
        };
        item(&format!("req:{request}"), body)
    }

    fn text(chat: &Chat, width: u16) -> Vec<String> {
        chat.lines(width).iter().map(ToString::to_string).collect()
    }

    fn answer(request: u64, allow: bool, with: Option<With>) -> ToDaemon {
        ToDaemon::Answer {
            id: "s1".into(),
            request,
            allow,
            with,
        }
    }

    #[test]
    fn conversation_follows_the_text_format() {
        let mut child = tool("c1", "Read(notes.md)", Status::Succeeded, Some(10));
        child.parent = Some("sa".into());
        let mut second = child.clone();
        second.id = "c2".into();
        let chat = Chat::new(vec![
            user("u1", "hi", false),
            user("u2", "more", true),
            item(
                "th",
                Body::Thinking {
                    text: "hm".into(),
                    done: true,
                },
            ),
            item(
                "a1",
                Body::Assistant {
                    text: "line one\nline two".into(),
                    done: true,
                },
            ),
            tool("t1", "Bash(cargo test)", Status::Succeeded, Some(3200)),
            item(
                "sa",
                Body::Subagent {
                    title: "read notes".into(),
                    status: Status::Succeeded,
                },
            ),
            child,
            second,
            item(
                "e1",
                Body::TurnEnd {
                    error: None,
                    duration_ms: 4100,
                    cost_usd: Some(0.034),
                },
            ),
        ]);
        assert_eq!(
            text(&chat, 80),
            [
                "> hi",
                "> more  (queued)",
                "line one",
                "line two",
                "· Bash(cargo test)  ✓ 3.2s",
                "· Subagent  read notes  ✓  (2 steps)",
                "— 4.1s · $0.03",
            ]
        );
        // A running tool has no time yet, a failed one says so, and a turn that failed shows its error.
        let chat = Chat::new(vec![
            tool("t1", "Bash(ls)", Status::Running, None),
            tool("t2", "Bash(false)", Status::Failed, Some(400)),
            note("n1", "Conversation compacted"),
            item(
                "e1",
                Body::TurnEnd {
                    error: Some("Interrupted".into()),
                    duration_ms: 1,
                    cost_usd: None,
                },
            ),
        ]);
        assert_eq!(
            text(&chat, 80),
            [
                "· Bash(ls)  …",
                "· Bash(false)  ✗ 0.4s",
                "· Conversation compacted",
                "— Error: Interrupted",
            ]
        );
    }

    #[test]
    fn open_requests_show_their_keys() {
        let chat = Chat::new(vec![
            approval(42, None),
            question(43, vec![ask("Red or blue?", &["Red", "Blue"])], None),
            plan(44, None),
        ]);
        assert_eq!(
            text(&chat, 80),
            [
                "◆ Allow Write(out.txt)?  y Allow · n Deny",
                "◆ Red or blue?  1 Red · 2 Blue",
                "1. add bye",
                "2. test it",
                "◆ Approve the plan?  y Approve · n Keep planning",
            ]
        );
    }

    #[test]
    fn answered_requests_shrink_to_one_line() {
        let blue = Answered::Answers(vec!["Blue".into(), "Big, Small".into()]);
        let chat = Chat::new(vec![
            approval(1, Some(Answered::Allowed)),
            approval(2, Some(Answered::Always)),
            approval(3, Some(Answered::Denied)),
            question(4, vec![ask("Red or blue?", &["Red", "Blue"])], Some(blue)),
            question(5, vec![], Some(Answered::Cancelled)),
            question(7, vec![], Some(Answered::Allowed)),
            question(8, vec![], Some(Answered::Denied)),
            plan(6, Some(Answered::Allowed)),
        ]);
        assert_eq!(
            text(&chat, 80),
            [
                "· Allowed Write(out.txt)",
                "· Allowed Write(out.txt)",
                "· Denied Write(out.txt)",
                "· Answered: Blue, Big, Small",
                "· Cancelled",
                "· Answered",
                "· Skipped",
                "1. add bye",
                "2. test it",
                "· Allowed the plan",
            ]
        );
    }

    #[test]
    fn each_key_goes_to_the_oldest_request_that_takes_it() {
        // An open Question older than an open Approval: `y` still answers the Approval, and a digit the Question.
        let mut chat = Chat::new(vec![
            question(5, vec![ask("Red or blue?", &["Red", "Blue"])], None),
            approval(42, None),
        ]);
        assert_eq!(chat.keys("s1", b"y"), [answer(42, true, None)]);
        let blue = With::Answers(vec!["Blue".into()]);
        assert_eq!(chat.keys("s1", b"2"), [answer(5, true, Some(blue))]);
        assert_eq!(chat.input, "");
    }

    #[test]
    fn y_and_n_answer_only_with_an_empty_input() {
        let mut chat = Chat::new(vec![approval(42, None)]);
        assert_eq!(chat.keys("s1", b"y"), [answer(42, true, None)]);
        assert_eq!(chat.keys("s1", b"x"), []);
        assert_eq!(chat.keys("s1", b"y"), []);
        assert_eq!(chat.input, "xy");
        chat.keys("s1", b"\x7f\x7f");
        assert_eq!(chat.keys("s1", b"n"), [answer(42, false, None)]);
        // A plan takes y and n the same way.
        let mut chat = Chat::new(vec![plan(7, None)]);
        assert_eq!(chat.keys("s1", b"n"), [answer(7, false, None)]);
        // With nothing open, y is just a letter.
        let mut chat = Chat::new(vec![approval(42, Some(Answered::Allowed))]);
        assert_eq!(chat.keys("s1", b"y"), []);
        assert_eq!(chat.input, "y");
    }

    #[test]
    fn digits_answer_questions_in_order() {
        let questions = vec![
            ask("Red or blue?", &["Red", "Blue"]),
            ask("Small or big?", &["Small", "Big"]),
        ];
        let mut chat = Chat::new(vec![question(9, questions, None)]);
        assert_eq!(chat.keys("s1", b"2"), []);
        // The next question takes the line, and a digit with no option does nothing.
        assert_eq!(text(&chat, 80), ["◆ Small or big?  1 Small · 2 Big"]);
        assert_eq!(chat.keys("s1", b"3"), []);
        assert_eq!(chat.input, "");
        let both = With::Answers(vec!["Blue".into(), "Small".into()]);
        assert_eq!(chat.keys("s1", b"1"), [answer(9, true, Some(both))]);
    }

    #[test]
    fn enter_sends_esc_interrupts_arrows_do_nothing() {
        let mut chat = Chat::new(Vec::new());
        assert_eq!(chat.keys("s1", b"hello"), []);
        let send = ToDaemon::Send {
            id: "s1".into(),
            content: vec![Content::Text {
                text: "hello".into(),
            }],
            priority: None,
        };
        assert_eq!(chat.keys("s1", b"\r"), [send]);
        assert_eq!(chat.input, "");
        // Blank input sends nothing.
        assert_eq!(chat.keys("s1", b"\r"), []);
        assert_eq!(chat.keys("s1", b"  \r"), []);
        assert_eq!(
            chat.keys("s1", b"\x1b"),
            [ToDaemon::Interrupt { id: "s1".into() }]
        );
        for arrow in [b"\x1b[A".as_slice(), b"\x1b[D", b"\x1bOB", b"\x1bx"] {
            assert_eq!(chat.keys("s1", arrow), []);
        }
        assert_eq!(chat.input, "  ");
        // Text read together with a sequence is kept; only the sequence goes.
        assert_eq!(chat.keys("s1", b"ab\x1b[Acd\x1b[1;5C"), []);
        assert_eq!(chat.input, "  abcd");
    }

    #[test]
    fn paste_joins_its_lines_with_one_space_whatever_ends_them() {
        let mut chat = Chat::new(Vec::new());
        for (pasted, input) in [
            (b"a\rb".as_slice(), "a b"),
            (b"a\r\nb", "a b"),
            (b"a\nb\n", "a b"),
            (b"a\r\n\r\nb\tc", "a b c"),
            (b"a\tb", "a b"),
        ] {
            chat.input.clear();
            chat.paste(pasted);
            assert_eq!(chat.input, input, "{pasted:?}");
        }
    }

    #[test]
    fn korean_input_backspaces_whole_characters() {
        let mut chat = Chat::new(Vec::new());
        chat.keys("s1", "한글".as_bytes());
        chat.keys("s1", b"\x7f");
        assert_eq!(chat.input, "한");
        // A character split across two reads is joined, not dropped.
        let geul = "글".as_bytes();
        chat.keys("s1", &geul[..1]);
        assert_eq!(chat.input, "한");
        chat.keys("s1", &geul[1..]);
        assert_eq!(chat.input, "한글");
        // A paste joins its lines with spaces.
        chat.paste("둘\r\n셋".as_bytes());
        assert_eq!(chat.input, "한글둘 셋");
    }

    /// The rows of `buf`, trailing spaces trimmed. The cell a wide character covers is skipped.
    fn rows(buf: &Buffer) -> Vec<String> {
        let a = buf.area;
        (a.y..a.bottom())
            .map(|y| {
                let (mut row, mut x) = (String::new(), a.x);
                while x < a.right() {
                    let symbol = buf[(x, y)].symbol();
                    row.push_str(symbol);
                    x += Span::raw(symbol).width().max(1) as u16;
                }
                row.trim_end().to_string()
            })
            .collect()
    }

    #[test]
    fn draw_shows_the_bottom_above_the_input_row_and_wraps_by_width() {
        let notes = (0..5).map(|i| note(&format!("n{i}"), &format!("n{i}")));
        let mut chat = Chat::new(notes.collect());
        chat.input = "ab".into();
        let area = Rect::new(0, 0, 12, 3);
        let mut buf = Buffer::empty(area);
        draw(&mut buf, area, &chat);
        assert_eq!(rows(&buf), ["· n3", "· n4", "› ab"]);
        chat.scroll = 2;
        let mut buf = Buffer::empty(area);
        draw(&mut buf, area, &chat);
        assert_eq!(rows(&buf), ["· n1", "· n2", "› ab"]);
        // A line wider than the pane wraps at its width, by display width.
        let chat = Chat::new(vec![note("n", "abcdefgh"), user("u", "한글한", false)]);
        assert_eq!(text(&chat, 5), ["· abc", "defgh", "> 한", "글한"]);
    }

    #[test]
    fn input_row_shows_the_end_of_a_long_input_and_places_the_cursor() {
        let mut chat = Chat::new(vec![note("n", "한글")]);
        let row = |chat: &Chat, area: Rect| {
            let mut buf = Buffer::empty(area);
            let cursor = draw(&mut buf, area, chat);
            (rows(&buf).last().cloned().unwrap_or_default(), cursor)
        };
        // An 8-column pane at (10, 5): `› ` and one column for the cursor leave 5 for the input.
        let area = Rect::new(10, 5, 8, 2);
        chat.input = "ab".into();
        assert_eq!(row(&chat, area), ("› ab".into(), Position::new(14, 6)));
        chat.input = "abcdefgh".into();
        assert_eq!(row(&chat, area), ("› defgh".into(), Position::new(17, 6)));
        // A wide character that doesn't fit is left out whole.
        chat.input = "한글한".into();
        assert_eq!(row(&chat, area), ("› 글한".into(), Position::new(16, 6)));
        // Narrow and empty panes don't panic; the cursor stays inside.
        let (_, cursor) = row(&chat, Rect::new(10, 5, 1, 3));
        assert_eq!(cursor, Position::new(10, 7));
        let (_, cursor) = row(&chat, Rect::new(10, 5, 2, 1));
        assert_eq!(cursor, Position::new(11, 5));
        assert_eq!(row(&chat, Rect::new(10, 5, 0, 3)).1, Position::new(10, 5));
        assert_eq!(row(&chat, Rect::new(10, 5, 8, 0)).1, Position::new(10, 5));
        assert_eq!(text(&chat, 1), ["·", " ", "한", "글"]);
        assert_eq!(text(&chat, 0), text(&chat, 1));
    }
}
