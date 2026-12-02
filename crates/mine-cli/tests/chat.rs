//! Integration tests for chat sessions in the daemon, on the harness in `common`. `tests/fake-claude` stands in for `claude`
//! and replays the recorded fixtures in `mine-core/src/chat/fixtures`.

mod common;

use std::collections::HashSet;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};

use common::*;
use mine_core::chat::{Answered, Body, Content, Item, With, open_request};
use mine_core::hooks::now_ms;
use mine_core::paths::State;
use mine_core::proto::{Decision, FromDaemon, HOLD_VERSION, HoldOut, ToDaemon, write_msg};
use mine_core::session::{Kind, Meta, NewSession, Restore, SessionInfo, SessionState, View};
use serde_json::{Value, json};

const FIXTURES: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../mine-core/src/chat/fixtures"
);
/// `plain`'s session id, which a resume passes back.
const PLAIN_SESSION: &str = "ef0920e3-bb1b-4252-a85b-5c04a5d52171";

/// A test's daemon with `tests/fake-claude` as `claude`. Dropping it stops the daemon and holders (`st` drops first).
struct Fake {
    st: St,
    /// `MINE_FAKE_LOG`: the fake's `<name>.argv` and `<name>.stdin`.
    log: tempfile::TempDir,
    _bin: tempfile::TempDir,
}

fn fake(fixtures: &Path) -> Fake {
    fake_env(fixtures, Vec::new())
}

fn fake_env(fixtures: &Path, env: Vec<(&'static str, std::ffi::OsString)>) -> Fake {
    let bin = tmp();
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fake-claude");
    std::os::unix::fs::symlink(script, bin.path().join("claude")).unwrap();
    let log = tmp();
    let mut st = state_with_path(bin.path());
    st.env.push(("MINE_FAKE_FIXTURES", fixtures.into()));
    st.env.push(("MINE_FAKE_LOG", log.path().into()));
    st.env.extend(env);
    Fake { st, log, _bin: bin }
}

impl Fake {
    fn argv(&self, name: &str) -> String {
        fs::read_to_string(self.log.path().join(format!("{name}.argv"))).unwrap_or_default()
    }

    /// The lines the fake read from its stdin, parsed.
    fn stdin(&self, name: &str) -> Vec<Value> {
        let text =
            fs::read_to_string(self.log.path().join(format!("{name}.stdin"))).unwrap_or_default();
        text.lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    /// Ends the fake, as if claude had exited.
    fn end(&self, name: &str) {
        let pid = fs::read_to_string(self.log.path().join(format!("{name}.pid"))).unwrap();
        let pid: i32 = pid.trim().parse().unwrap();
        // SAFETY: kill takes only integer arguments. The pid is the fake this test started, which is still running.
        assert_eq!(unsafe { libc::kill(pid, libc::SIGTERM) }, 0);
    }

    fn dir(&self, name: &str) -> PathBuf {
        PathBuf::from(session_dir(&self.st, name))
    }
}

/// A folder of fixtures for one test.
fn fixtures_with(files: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tmp();
    for (name, text) in files {
        fs::write(dir.path().join(format!("{name}.jsonl")), text).unwrap();
    }
    dir
}

fn fixture(name: &str) -> String {
    fs::read_to_string(format!("{FIXTURES}/{name}.jsonl")).unwrap()
}

fn next(c: &mut Client) -> FromDaemon {
    c.recv().expect("the connection dropped")
}

/// A client that knows chat and gets list changes. It says it's looking at nothing, so a finished turn stays Done.
fn chat_client(st: &St) -> Client {
    let mut c = client(st);
    c.send(&ToDaemon::Presence {
        visible: false,
        last_input_ms: 0,
        viewing: None,
    });
    c.send(&ToDaemon::List);
    while !matches!(next(&mut c), FromDaemon::Sessions { .. }) {}
    c
}

/// `New` for a Claude chat session, waiting until the list holds it.
fn new_chat(c: &mut Client, st: &St, name: &str) -> SessionInfo {
    c.send(&ToDaemon::New {
        spec: NewSession {
            project: st.project.clone(),
            name: name.into(),
            kind: Kind::Claude,
            account: None,
            model: None,
            view: View::Chat,
        },
    });
    let id = st.id(name);
    loop {
        match next(c) {
            FromDaemon::Sessions { sessions } => {
                if let Some(s) = sessions.into_iter().find(|s| s.meta.id == id) {
                    return s;
                }
            }
            FromDaemon::Error { message } => panic!("couldn't create {name}: {message}"),
            _ => {}
        }
    }
}

/// Attaches to a chat session and returns its `Transcript`.
fn attach_chat(c: &mut Client, st: &St, name: &str) -> Vec<Item> {
    let id = st.id(name);
    c.send(&ToDaemon::Attach {
        id: id.clone(),
        cols: 80,
        rows: 24,
    });
    c.attached = Some(id.clone());
    loop {
        match next(c) {
            FromDaemon::Transcript { id: got, items } if got == id => return items,
            FromDaemon::Snapshot { .. } => panic!("a chat session was answered with a Snapshot"),
            FromDaemon::Error { message } => panic!("couldn't attach: {message}"),
            _ => {}
        }
    }
}

fn send_text(c: &mut Client, st: &St, name: &str, text: &str) {
    c.send(&ToDaemon::Send {
        id: st.id(name),
        content: vec![Content::Text { text: text.into() }],
        priority: None,
    });
}

/// What a chat client saw, in order.
#[derive(Debug)]
#[allow(clippy::large_enum_variant, reason = "a test's short list")]
enum Seen {
    Item(Item),
    Delta(String, String),
    State(SessionState),
}

/// Reads until `done` holds for what was seen so far. A state is kept only when it changes, and only once an item arrived.
fn read_until(c: &mut Client, mut done: impl FnMut(&[Seen]) -> bool) -> Vec<Seen> {
    let id = c.attached.clone().expect("no attached session");
    let mut seen = Vec::new();
    while !done(&seen) {
        match next(c) {
            FromDaemon::Item { id: got, item } if got == id => seen.push(Seen::Item(item)),
            FromDaemon::ItemDelta {
                id: got,
                item_id,
                text,
            } if got == id => seen.push(Seen::Delta(item_id, text)),
            FromDaemon::Sessions { sessions } if !seen.is_empty() => {
                let state = sessions
                    .into_iter()
                    .find(|s| s.meta.id == id)
                    .unwrap()
                    .state;
                let last = seen.iter().rev().find_map(|s| match s {
                    Seen::State(s) => Some(s),
                    _ => None,
                });
                if last != Some(&state) {
                    seen.push(Seen::State(state));
                }
            }
            _ => {}
        }
    }
    seen
}

fn turn_ends(seen: &[Seen]) -> usize {
    seen.iter()
        .filter(|s| {
            matches!(
                s,
                Seen::Item(Item {
                    body: Body::TurnEnd { .. },
                    ..
                })
            )
        })
        .count()
}

/// Reads until `n` turns have ended and the state that follows them arrived.
fn read_turns(c: &mut Client, n: usize) -> Vec<Seen> {
    read_until(c, |seen| {
        turn_ends(seen) == n && matches!(seen.last(), Some(Seen::State(SessionState::Done)))
    })
}

fn kind(item: &Item) -> &'static str {
    match item.body {
        Body::User { .. } => "User",
        Body::Assistant { .. } => "Assistant",
        Body::TurnEnd { .. } => "TurnEnd",
        _ => "other",
    }
}

/// The final text of a fixture's first assistant message.
fn final_text(name: &str) -> String {
    let text = fixture(name);
    let line = text
        .lines()
        .find(|l| l.starts_with(r#"{"type":"assistant""#))
        .unwrap();
    let v: Value = serde_json::from_str(line).unwrap();
    v["message"]["content"][0]["text"].as_str().unwrap().into()
}

/// The transcript is one User, Assistant and TurnEnd, each once.
fn assert_one_turn(items: &[Item]) {
    let kinds: Vec<_> = items.iter().map(kind).collect();
    assert_eq!(kinds, ["User", "Assistant", "TurnEnd"], "{items:#?}");
    let ids: HashSet<_> = items.iter().map(|i| &i.id).collect();
    assert_eq!(ids.len(), 3);
    assert!(matches!(items[0].body, Body::User { queued: false, .. }));
    let Body::Assistant { text, done: true } = &items[1].body else {
        panic!("{:?}", items[1]);
    };
    assert_eq!(*text, final_text("plain"));
}

/// Writes an Ended chat session's meta for the daemon to find when it starts.
fn seed_chat(st: &St, name: &str, resume_id: Option<&str>) -> String {
    let id = st.id(name);
    let dir = State {
        root: st.root.clone(),
    }
    .session_dir(&id);
    fs::create_dir_all(&dir).unwrap();
    Meta {
        id: id.clone(),
        project: st.project.clone(),
        name: name.into(),
        kind: Kind::Claude,
        account: None,
        model: None,
        restore: Restore::Resume,
        created_ms: 1,
        resume_id: resume_id.map(Into::into),
        closed: false,
        view: View::Chat,
        effort: None,
        mode: None,
    }
    .save(&dir)
    .unwrap();
    id
}

/// Says Hello as a v4 client, which doesn't know chat.
fn old_client(st: &St) -> Client {
    let mut old = connect(st);
    old.send(&ToDaemon::Hello { version: 4 });
    assert!(matches!(
        old.recv(),
        Some(FromDaemon::Hello { version: 4, .. })
    ));
    assert!(matches!(old.recv(), Some(FromDaemon::Profiles { .. })));
    old
}

/// Sends `List` and returns what arrived before its answer, and the answer.
fn until_list(c: &mut Client) -> (Vec<FromDaemon>, Vec<SessionInfo>) {
    c.send(&ToDaemon::List);
    let mut got = Vec::new();
    loop {
        match next(c) {
            FromDaemon::Sessions { sessions } => return (got, sessions),
            msg => got.push(msg),
        }
    }
}

#[test]
fn old_client_is_refused_a_chat_session() {
    // An ended Claude chat session with nothing to resume, found when the daemon starts.
    let st = state();
    let id = seed_chat(&st, "notes", None);
    ls(&st); // Starts the daemon.
    let mut old = old_client(&st);
    old.send(&ToDaemon::Attach {
        id,
        cols: 80,
        rows: 24,
    });
    // `List` is answered after `Attach`, so whatever `Attach` got arrives before `Sessions`.
    let (got, _) = until_list(&mut old);
    assert_eq!(
        got,
        [FromDaemon::Error {
            message: "notes is a chat session. Update mine to open it here.".into()
        }]
    );
    // A client that knows chat gets no Error.
    attach_chat(&mut client(&st), &st, "notes");
}

#[test]
fn old_client_never_relaunches_an_ended_chat() {
    // Ruling T3-R2: the refusal comes before the relaunch of an Ended chat that has something to resume.
    let f = fake(Path::new(FIXTURES));
    let id = seed_chat(&f.st, "plain", Some("s1"));
    ls(&f.st);
    let mut old = old_client(&f.st);
    old.send(&ToDaemon::Attach {
        id,
        cols: 80,
        rows: 24,
    });
    let (got, sessions) = until_list(&mut old);
    assert!(
        matches!(&got[..], [FromDaemon::Error { message }] if message.contains("is a chat session")),
        "{got:?}"
    );
    assert_eq!(
        (sessions[0].state.clone(), sessions[0].alive),
        (SessionState::Ended, false)
    );
    assert!(!f.log.path().join("plain.argv").exists());
}

#[test]
fn chat_session_runs_over_pipes() {
    let f = fake(Path::new(FIXTURES));
    ls(&f.st);
    let mut c = chat_client(&f.st);
    new_chat(&mut c, &f.st, "plain");
    wait_until(|| !f.argv("plain").is_empty());
    let argv = f.argv("plain");
    assert!(argv.starts_with("-p "), "{argv}");
    assert!(!argv.contains("--settings"), "{argv}");
    assert!(f.dir("plain").join("raw.jsonl").exists());
    assert_eq!(attach_chat(&mut c, &f.st, "plain"), []);
}

#[test]
fn shell_new_with_a_chat_view_stays_terminal() {
    // Ruling T3-R1: only a Claude session can be a chat.
    let st = state();
    ls(&st);
    let mut c = client(&st);
    c.send(&ToDaemon::New {
        spec: NewSession {
            project: st.project.clone(),
            name: "sh".into(),
            kind: Kind::Shell,
            account: None,
            model: None,
            view: View::Chat,
        },
    });
    loop {
        match next(&mut c) {
            FromDaemon::Sessions { .. } => break,
            FromDaemon::Error { message } => panic!("{message}"),
            _ => {}
        }
    }
    let dir = PathBuf::from(session_dir(&st, "sh"));
    assert_eq!(Meta::load(&dir).unwrap().view, View::Terminal);
    assert!(!dir.join("raw.jsonl").exists());
    c.attach("sh"); // A Snapshot, from a PTY.
    let id = st.id("sh");
    c.send(&ToDaemon::Interrupt { id: id.clone() });
    loop {
        if let FromDaemon::Error { message } = next(&mut c) {
            assert_eq!(message, format!("No such chat session: {id}"));
            break;
        }
    }
}

#[test]
fn send_reaches_stdin_and_the_transcript_follows() {
    let f = fake(Path::new(FIXTURES));
    let st = &f.st;
    ls(st);
    let mut c = chat_client(st);
    new_chat(&mut c, st, "plain");
    attach_chat(&mut c, st, "plain");
    send_text(&mut c, st, "plain", "hello");
    let seen = read_turns(&mut c, 1);

    let Some(Seen::Item(first)) = seen.first() else {
        panic!("{seen:?}");
    };
    let user = first.id.clone();
    assert_eq!(
        first.body,
        Body::User {
            text: "hello".into(),
            images: 0,
            queued: true
        }
    );
    let stdin = f.stdin("plain");
    assert_eq!(stdin.len(), 1, "{stdin:?}");
    assert_eq!(stdin[0]["type"], "user");
    assert_eq!(stdin[0]["message"]["content"][0]["text"], "hello");
    assert_eq!(stdin[0]["uuid"], user.as_str());
    assert_eq!((user.len(), &user[14..15]), (36, "4"), "a v4 uuid: {user}");

    let mut shape = Vec::new();
    let (mut deltas, mut open) = (String::new(), String::new());
    for s in &seen {
        shape.push(match s {
            Seen::Item(Item {
                id,
                body: Body::User { queued, .. },
                ..
            }) => {
                assert_eq!(*id, user);
                if *queued { "User queued" } else { "User" }
            }
            Seen::Item(Item {
                id,
                body: Body::Assistant { text, done },
                ..
            }) => match done {
                true => {
                    assert_eq!((id, text), (&open, &final_text("plain")));
                    "Assistant done"
                }
                false => {
                    open = id.clone();
                    "Assistant"
                }
            },
            Seen::Item(i) => kind(i),
            Seen::Delta(item, text) => {
                assert_eq!(*item, open);
                deltas.push_str(text);
                "Delta"
            }
            Seen::State(SessionState::Working) => "Working",
            Seen::State(SessionState::Done) => "Done",
            Seen::State(other) => panic!("{other:?}"),
        });
    }
    assert_eq!(
        shape,
        [
            "User queued",
            "Working",
            "User",
            "Assistant",
            "Delta",
            "Assistant done",
            "TurnEnd",
            "Done"
        ]
    );
    assert_eq!(deltas, final_text("plain"));

    // A second message before the first turn's `result` waits its turn.
    new_chat(&mut c, st, "queue");
    attach_chat(&mut c, st, "queue");
    send_text(&mut c, st, "queue", "first");
    send_text(&mut c, st, "queue", "second");
    let seen = read_turns(&mut c, 2);
    let queued: Vec<(String, String)> = seen
        .iter()
        .filter_map(|s| match s {
            Seen::Item(Item {
                id,
                body: Body::User {
                    text, queued: true, ..
                },
                ..
            }) => Some((id.clone(), text.clone())),
            _ => None,
        })
        .collect();
    let texts: Vec<_> = queued.iter().map(|(_, t)| t.as_str()).collect();
    assert_eq!(texts, ["first", "second"]);
    let sent: Vec<_> = f.stdin("queue").iter().map(|v| v["uuid"].clone()).collect();
    let ids: Vec<_> = queued.iter().map(|(id, _)| json!(id)).collect();
    assert_eq!(sent, ids);
    // Each was taken in, in order.
    let taken: Vec<_> = seen
        .iter()
        .filter_map(|s| match s {
            Seen::Item(Item {
                id,
                body: Body::User { queued: false, .. },
                ..
            }) => Some(json!(id)),
            _ => None,
        })
        .collect();
    assert_eq!(taken, ids);
}

#[test]
fn raw_input_never_reaches_a_chat_stdin() {
    let fx = fixtures_with(&[("idle", "")]);
    let f = fake(fx.path());
    let st = &f.st;
    ls(st);
    let mut c = chat_client(st);
    new_chat(&mut c, st, "idle");
    attach_chat(&mut c, st, "idle");
    let id = st.id("idle");
    c.input("hello\n");
    c.send(&ToDaemon::Resize {
        id: id.clone(),
        cols: 100,
        rows: 30,
    });
    c.send(&ToDaemon::Colors {
        fg: "#0a0b0c".into(),
        bg: "#010203".into(),
    });
    // Handled in order: once this reaches stdin, the messages before it were handled too.
    c.send(&ToDaemon::Interrupt { id });
    wait_until(|| !f.stdin("idle").is_empty());
    let stdin = f.stdin("idle");
    assert_eq!(stdin.len(), 1, "{stdin:?}");
    assert_eq!(stdin[0]["request"]["subtype"], "interrupt");
}

#[test]
fn daemon_restart_mid_turn_keeps_every_item_once() {
    // `plain`, with the turn held up after its first delta.
    let mut text = String::new();
    let mut held = false;
    for l in fixture("plain").lines() {
        text += l;
        text += "\n";
        if !held && l.contains("content_block_delta") {
            text += "#sleep 3\n";
            held = true;
        }
    }
    let fx = fixtures_with(&[("plain", &text)]);
    let f = fake(fx.path());
    let st = &f.st;
    ls(st);
    let mut c = chat_client(st);
    new_chat(&mut c, st, "plain");
    attach_chat(&mut c, st, "plain");
    send_text(&mut c, st, "plain", "hello");
    read_until(&mut c, |seen| matches!(seen.last(), Some(Seen::Delta(..))));
    kill_daemon(st);
    // The holder keeps the turn going: wait for its last line to reach raw.jsonl.
    let last = format!("{}\n", text.lines().last().unwrap());
    let raw = f.dir("plain").join("raw.jsonl");
    wait_until(|| {
        fs::read_to_string(&raw)
            .unwrap_or_default()
            .ends_with(&last)
    });
    ls(st); // Starts the daemon again.
    let items = attach_chat(&mut chat_client(st), st, "plain");
    assert_one_turn(&items);
}

#[test]
fn controls_go_out_and_land_in_meta() {
    let fx = fixtures_with(&[("controls", "")]);
    let f = fake(fx.path());
    let st = &f.st;
    ls(st);
    let mut c = chat_client(st);
    new_chat(&mut c, st, "controls");
    let id = st.id("controls");
    c.send(&ToDaemon::Interrupt { id: id.clone() });
    c.send(&ToDaemon::SetModel {
        id: id.clone(),
        model: "opus".into(),
    });
    c.send(&ToDaemon::SetEffort {
        id: id.clone(),
        effort: "high".into(),
    });
    c.send(&ToDaemon::SetPermissionMode {
        id: id.clone(),
        mode: "plan".into(),
    });
    // The fake answers each with success; the list follows the last answer.
    let info = loop {
        if let FromDaemon::Sessions { sessions } = next(&mut c)
            && sessions[0].meta.mode.as_deref() == Some("plan")
        {
            break sessions.into_iter().next().unwrap();
        }
    };
    let stdin = f.stdin("controls");
    // `mine-<when the daemon loaded the chat>-<n>`.
    let first = stdin[0]["request_id"].as_str().unwrap();
    let base = first.strip_suffix("-1").unwrap();
    assert!(
        base.strip_prefix("mine-").unwrap().parse::<u64>().is_ok(),
        "{first}"
    );
    let request = |n: u32, request: Value| json!({"type": "control_request", "request_id": format!("{base}-{n}"), "request": request});
    assert_eq!(
        stdin,
        [
            request(1, json!({"subtype": "interrupt"})),
            request(2, json!({"subtype": "set_model", "model": "opus"})),
            request(
                3,
                json!({"subtype": "apply_flag_settings", "settings": {"effortLevel": "high"}})
            ),
            request(4, json!({"subtype": "set_permission_mode", "mode": "plan"})),
        ]
    );
    let meta = Meta::load(&f.dir("controls")).unwrap();
    for m in [&meta, &info.meta] {
        assert_eq!(
            (m.model.as_deref(), m.effort.as_deref(), m.mode.as_deref()),
            (Some("opus"), Some("high"), Some("plan"))
        );
    }
    // The pickers read the chat info, so it follows too (ruling P-R4).
    let chat = info.chat.unwrap();
    assert_eq!(
        (chat.model.as_deref(), chat.mode.as_deref()),
        (Some("opus"), Some("plan"))
    );
}

#[test]
fn effort_is_locked_by_the_environment() {
    let fx = fixtures_with(&[("controls", "")]);
    let f = fake_env(fx.path(), vec![("CLAUDE_CODE_EFFORT_LEVEL", "high".into())]);
    let st = &f.st;
    ls(st);
    let mut c = chat_client(st);
    let info = new_chat(&mut c, st, "controls");
    assert!(info.chat.unwrap().effort_locked);
    let id = st.id("controls");
    c.send(&ToDaemon::SetEffort {
        id: id.clone(),
        effort: "low".into(),
    });
    loop {
        if let FromDaemon::Error { message } = next(&mut c) {
            assert_eq!(message, "Effort is set by CLAUDE_CODE_EFFORT_LEVEL.");
            break;
        }
    }
    c.send(&ToDaemon::SetModel {
        id,
        model: "opus".into(),
    });
    wait_until(|| !f.stdin("controls").is_empty());
    let stdin = f.stdin("controls");
    assert_eq!(stdin.len(), 1, "{stdin:?}");
    assert_eq!(stdin[0]["request"]["subtype"], "set_model");
    assert_eq!(Meta::load(&f.dir("controls")).unwrap().effort, None);
}

#[test]
fn exited_chat_resumes_with_its_history() {
    let f = fake(Path::new(FIXTURES));
    let st = &f.st;
    ls(st);
    let mut c = chat_client(st);
    new_chat(&mut c, st, "plain");
    attach_chat(&mut c, st, "plain");
    send_text(&mut c, st, "plain", "hello");
    read_turns(&mut c, 1);
    let meta = Meta::load(&f.dir("plain")).unwrap();
    assert_eq!(meta.resume_id.as_deref(), Some(PLAIN_SESSION));

    // Claude exits, and its holder with it. (`kill_holder` would take the holder's one connection from the daemon.)
    f.end("plain");
    loop {
        if let FromDaemon::Sessions { sessions } = next(&mut c)
            && sessions[0].state == SessionState::Ended
        {
            break;
        }
    }
    // Nothing would read it, and the message would stay queued.
    send_text(&mut c, st, "plain", "again");
    loop {
        if let FromDaemon::Error { message } = next(&mut c) {
            assert_eq!(
                message,
                "Couldn't reach plain: it isn't running. Open it to start it again."
            );
            break;
        }
    }
    let items = attach_chat(&mut c, st, "plain");
    wait_until(|| f.argv("plain").lines().count() == 2);
    let relaunch = f.argv("plain").lines().nth(1).unwrap().to_string();
    assert!(
        relaunch.ends_with(&format!("--resume {PLAIN_SESSION}")),
        "{relaunch}"
    );
    assert_one_turn(&items);
}

/// Final review M1: a chat's holder signalled mid-turn takes claude with it. In pipe mode no PTY hangs the child up, so
/// otherwise claude would go on with the turn (here, a tool that outlasts the test) while the chat reads Interrupted.
#[test]
fn a_signalled_holder_takes_claude_with_it() {
    let fx = fixtures_with(&[("busy", "#wait\n#sleep 60\n")]);
    let f = fake(fx.path());
    let st = &f.st;
    ls(st);
    let mut c = chat_client(st);
    new_chat(&mut c, st, "busy");
    attach_chat(&mut c, st, "busy");
    send_text(&mut c, st, "busy", "go");
    wait_until(|| f.stdin("busy").len() == 1);
    let claude = fs::read_to_string(f.log.path().join("busy.pid")).unwrap();
    let ps = std::process::Command::new("ps")
        .args(["-o", "ppid=", "-p", claude.trim()])
        .output()
        .unwrap();
    let holder: i32 = String::from_utf8_lossy(&ps.stdout).trim().parse().unwrap();
    let claude: i32 = claude.trim().parse().unwrap();
    assert!(holder > 1 && Some(holder) != daemon_pid(st), "{holder}");

    // SAFETY: kill takes only integer arguments. The pid is the fake's parent, this test's holder.
    assert_eq!(unsafe { libc::kill(holder, libc::SIGTERM) }, 0);
    // SAFETY: killpg with signal 0 sends nothing; it only checks whether the fake's process group (it and its sleep) is left.
    wait_until(|| unsafe { libc::killpg(claude, 0) } == -1);
}

/// A chat the daemon leaves out because its transcript can't be read keeps its name: a `New` under it would clear the chat's
/// files and overwrite its meta.json.
#[test]
fn a_chat_left_out_keeps_its_name() {
    let f = fake(Path::new(FIXTURES));
    let st = &f.st;
    let id = seed_chat(st, "plain", Some(PLAIN_SESSION));
    let dir = f.dir("plain");
    fs::write(dir.join("raw.jsonl"), fixture("plain")).unwrap();
    // A directory in its place, so reading it fails.
    fs::create_dir(dir.join("transcript.jsonl")).unwrap();
    let meta = fs::read(dir.join("meta.json")).unwrap();
    ls(st); // Starts the daemon.
    let mut c = chat_client(st);
    c.send(&ToDaemon::New {
        spec: NewSession {
            project: st.project.clone(),
            name: "plain".into(),
            kind: Kind::Claude,
            account: None,
            model: None,
            view: View::Chat,
        },
    });
    loop {
        match next(&mut c) {
            FromDaemon::Error { message } => {
                assert_eq!(
                    message,
                    "A session with the same name already exists: plain"
                );
                break;
            }
            FromDaemon::Sessions { sessions } => {
                assert!(sessions.iter().all(|s| s.meta.id != id));
            }
            _ => {}
        }
    }
    assert_eq!(fs::read(dir.join("meta.json")).unwrap(), meta);
    assert_eq!(
        fs::read(dir.join("raw.jsonl")).unwrap(),
        fixture("plain").as_bytes()
    );
    assert!(!f.log.path().join("plain.argv").exists());
}

#[test]
fn recreated_chat_starts_empty() {
    // Ruling P-R3: closing a chat and creating one with the same name doesn't bring the old conversation back.
    let f = fake(Path::new(FIXTURES));
    let st = &f.st;
    ls(st);
    let mut c = chat_client(st);
    new_chat(&mut c, st, "plain");
    attach_chat(&mut c, st, "plain");
    send_text(&mut c, st, "plain", "hello");
    read_turns(&mut c, 1);
    // Not subscribed, so its one `Sessions` is the answer, sent once the holder is gone.
    let mut k = client(st);
    k.send(&ToDaemon::Kill { id: st.id("plain") });
    while !matches!(next(&mut k), FromDaemon::Sessions { .. }) {}
    new_chat(&mut c, st, "plain");
    assert_eq!(attach_chat(&mut c, st, "plain"), []);
    assert_eq!(fs::read(f.dir("plain").join("raw.jsonl")).unwrap(), b"");
}

/// Sends `OpenInTerminal` from a client that isn't subscribed. Returns what arrived before the list that answers it (an error is
/// answered by asking for the list), and that list.
fn open_in_terminal(st: &St, name: &str) -> (Vec<FromDaemon>, Vec<SessionInfo>) {
    let mut k = client(st);
    k.send(&ToDaemon::OpenInTerminal { id: st.id(name) });
    let mut got = Vec::new();
    loop {
        match next(&mut k) {
            FromDaemon::Sessions { sessions } => return (got, sessions),
            msg @ FromDaemon::Error { .. } => {
                got.push(msg);
                k.send(&ToDaemon::List);
            }
            msg => got.push(msg),
        }
    }
}

#[test]
fn open_in_terminal_continues_with_resume() {
    let f = fake(Path::new(FIXTURES));
    let st = &f.st;
    ls(st);
    let mut c = chat_client(st);
    new_chat(&mut c, st, "plain");
    attach_chat(&mut c, st, "plain");
    send_text(&mut c, st, "plain", "hello");
    read_turns(&mut c, 1);
    let pid = fs::read_to_string(f.log.path().join("plain.pid")).unwrap();
    let pid: i32 = pid.trim().parse().unwrap();

    let (got, sessions) = open_in_terminal(st, "plain");
    assert_eq!(got, []);
    assert_eq!(sessions.len(), 1);
    let s = &sessions[0];
    assert_eq!(
        (s.meta.id.as_str(), s.meta.view, s.alive),
        (st.id("plain").as_str(), View::Terminal, true)
    );
    let meta = Meta::load(&f.dir("plain")).unwrap();
    assert_eq!(
        (meta.view, meta.resume_id.as_deref(), meta.closed),
        (View::Terminal, Some(PLAIN_SESSION), false)
    );
    // The terminal claude resumes the conversation, with the usual mine hooks, and only once the chat's claude is gone: the chat's
    // holder reaps it before its connection ends, and the terminal starts after that (review M4).
    wait_until(|| f.argv("plain").lines().count() == 2);
    // SAFETY: kill with signal 0 sends nothing; it only checks that the process exists.
    let chat_claude = unsafe { libc::kill(pid, 0) };
    assert_eq!(
        chat_claude, -1,
        "the chat's claude outlived the terminal's start"
    );
    let last = f.argv("plain").lines().last().unwrap().to_string();
    assert!(!last.split(' ').any(|arg| arg == "-p"), "{last}");
    assert!(last.starts_with("--settings "), "{last}");
    assert!(
        last.ends_with(&format!("--resume {PLAIN_SESSION}")),
        "{last}"
    );
    // A viewer never saw the session leave the list: the same id, so the same tab, goes from chat to terminal.
    loop {
        let FromDaemon::Sessions { sessions } = next(&mut c) else {
            continue;
        };
        let s = sessions.iter().find(|s| s.meta.id == st.id("plain"));
        assert!(s.is_some(), "{sessions:?}");
        if s.unwrap().meta.view == View::Terminal {
            break;
        }
    }
}

#[test]
fn open_in_terminal_before_init_refuses() {
    // Claude says nothing, so the conversation has no id to resume yet.
    let fx = fixtures_with(&[("silent", "")]);
    let f = fake(fx.path());
    let st = &f.st;
    ls(st);
    let mut c = chat_client(st);
    new_chat(&mut c, st, "silent");
    wait_until(|| !f.argv("silent").is_empty());
    let (got, sessions) = open_in_terminal(st, "silent");
    assert_eq!(
        got,
        [FromDaemon::Error {
            message: "Can't open silent in a terminal before its conversation has started.".into()
        }]
    );
    let s = &sessions[0];
    assert_eq!((s.meta.view, s.alive), (View::Chat, true));
    assert_ne!(s.state, SessionState::Ended);
    assert_eq!(f.argv("silent").lines().count(), 1);
    assert_eq!(Meta::load(&f.dir("silent")).unwrap().view, View::Chat);
}

#[test]
fn open_in_terminal_refuses_when_the_profile_is_gone() {
    // Review M2: the profile is checked before the kill, so the chat keeps running.
    let f = fake(Path::new(FIXTURES));
    let st = &f.st;
    ls(st);
    let mut c = chat_client(st);
    new_chat(&mut c, st, "plain");
    attach_chat(&mut c, st, "plain");
    send_text(&mut c, st, "plain", "hello");
    read_turns(&mut c, 1);
    // claude-a, the chat's profile, leaves the config.
    let codex_only = "[profiles.codex]\nkind = \"codex\"\nhome = \"default\"\n";
    fs::write(st.root.join("config.toml"), codex_only).unwrap();
    let mut k = client(st);
    k.send(&ToDaemon::ReloadProfiles);
    while !matches!(next(&mut k), FromDaemon::Profiles { .. }) {}
    let (got, sessions) = open_in_terminal(st, "plain");
    assert_eq!(
        got,
        [FromDaemon::Error {
            message: "Unknown profile: claude-a".into()
        }]
    );
    assert_eq!(
        (sessions[0].meta.view, sessions[0].alive),
        (View::Chat, true)
    );
    assert_eq!(f.argv("plain").lines().count(), 1);
}

#[test]
fn open_in_terminal_never_overlaps_a_holder_that_hasnt_ended() {
    // Review I1: a holder that ignores Kill outlives KILL_WAIT. Until it ends, neither a retried Open in terminal nor an Attach
    // may start a second process on the conversation.
    let f = fake(Path::new(FIXTURES));
    let st = &f.st;
    let id = seed_chat(st, "notes", Some("s1"));
    let paths = State {
        root: st.root.clone(),
    };
    fs::create_dir_all(paths.run_dir()).unwrap();
    let sock = paths.hold_sock(&id);
    let listener = UnixListener::bind(&sock).unwrap();
    std::thread::spawn(move || {
        let mut open = Vec::new();
        for conn in listener.incoming().flatten() {
            let hello = HoldOut::Hello {
                version: HOLD_VERSION,
                child_pid: 1,
                total: 0,
            };
            let _ = write_msg(&mut &conn, &hello);
            let _ = write_msg(&mut &conn, &HoldOut::Output { data: Vec::new() });
            open.push(conn);
        }
    });
    ls(st);
    let mut c = client(st);
    wait_until(|| until_list(&mut c).1[0].alive);
    let (got, _) = open_in_terminal(st, "notes");
    assert!(
        matches!(&got[..], [FromDaemon::Error { message }] if message.starts_with("The holder process didn't exit within")),
        "{got:?}"
    );
    // A retry is refused while that holder lives.
    let (got, _) = open_in_terminal(st, "notes");
    assert_eq!(
        got,
        [FromDaemon::Error {
            message: "notes is busy. Try again in a moment.".into()
        }]
    );
    // An Attach shows the ended chat without starting it again.
    attach_chat(&mut c, st, "notes");
    let (_, sessions) = until_list(&mut c);
    assert_eq!(
        (sessions[0].meta.view, sessions[0].alive),
        (View::Chat, false)
    );
    assert!(!f.log.path().join("notes.argv").exists());
    // Clear away the fake socket so the cleanup step doesn't attach to it.
    fs::remove_file(&sock).unwrap();
}

/// The first `n` lines of a fixture, as a fixture of their own: claude stops there, and the test ends it.
fn cut(name: &str, n: usize) -> String {
    fixture(name)
        .lines()
        .take(n)
        .map(|l| format!("{l}\n"))
        .collect()
}

/// Ends the fake and returns the conversation its viewers get once the daemon has settled the turn.
fn end_and_settle(f: &Fake, c: &mut Client, name: &str) -> Vec<Item> {
    f.end(name);
    loop {
        if let FromDaemon::Transcript { items, .. } = next(c) {
            return items;
        }
    }
}

/// Restarts the daemon, then a client's `Attach` resumes the session. Returns its transcript and the list's state after it.
fn restart_and_resume(f: &Fake, name: &str) -> (Vec<Item>, SessionState) {
    kill_daemon(&f.st);
    ls(&f.st);
    let mut c = chat_client(&f.st);
    let items = attach_chat(&mut c, &f.st, name);
    wait_until(|| f.argv(name).lines().count() == 2);
    assert!(f.argv(name).lines().nth(1).unwrap().contains("--resume "));
    let (_, sessions) = until_list(&mut c);
    (items, sessions[0].state.clone())
}

fn count(items: &[Item], what: impl Fn(&Body) -> bool) -> usize {
    items.iter().filter(|i| what(&i.body)).count()
}

fn interrupted(body: &Body) -> bool {
    matches!(body, Body::TurnEnd { error: Some(e), .. } if e == "Interrupted")
}

#[test]
fn a_message_never_sent_is_settled_when_claude_exits() {
    // Ruling T4-R2. `queue` up to the `#wait` for its second message: claude exits before it replays it.
    let fx = fixtures_with(&[("cut", &cut("queue", 10))]);
    let f = fake(fx.path());
    let st = &f.st;
    ls(st);
    let mut c = chat_client(st);
    new_chat(&mut c, st, "cut");
    attach_chat(&mut c, st, "cut");
    send_text(&mut c, st, "cut", "first");
    read_until(&mut c, |seen| matches!(seen.last(), Some(Seen::Delta(..))));
    send_text(&mut c, st, "cut", "second");
    wait_until(|| f.stdin("cut").len() == 2);
    let settled = |items: &[Item]| {
        let unsent = Body::Note {
            text: "This message wasn't sent.".into(),
        };
        let second = Body::User {
            text: "second".into(),
            images: 0,
            queued: false,
        };
        assert_eq!(count(items, |b| *b == second), 1, "{items:#?}");
        assert_eq!(count(items, |b| *b == unsent), 1, "{items:#?}");
        assert_eq!(
            count(items, |b| matches!(b, Body::User { queued: true, .. })),
            0
        );
        assert_eq!(count(items, interrupted), 1, "{items:#?}");
    };
    settled(&end_and_settle(&f, &mut c, "cut"));
    let (items, state) = restart_and_resume(&f, "cut");
    settled(&items);
    assert_ne!(state, SessionState::Working);
}

#[test]
fn a_turn_cut_off_ends_once_across_a_restart() {
    // Ruling T4-R2. `plain` up to its first delta: claude exits mid-answer.
    let n = fixture("plain")
        .lines()
        .position(|l| l.contains("content_block_delta"))
        .unwrap();
    let fx = fixtures_with(&[("cut", &cut("plain", n + 1))]);
    let f = fake(fx.path());
    let st = &f.st;
    ls(st);
    let mut c = chat_client(st);
    new_chat(&mut c, st, "cut");
    attach_chat(&mut c, st, "cut");
    send_text(&mut c, st, "cut", "hello");
    read_until(&mut c, |seen| matches!(seen.last(), Some(Seen::Delta(..))));
    let ended = |items: &[Item]| {
        let kinds: Vec<_> = items.iter().map(kind).collect();
        assert_eq!(kinds, ["User", "Assistant", "TurnEnd"], "{items:#?}");
        assert!(matches!(items[1].body, Body::Assistant { done: true, .. }));
        assert!(interrupted(&items[2].body));
    };
    ended(&end_and_settle(&f, &mut c, "cut"));
    let (items, state) = restart_and_resume(&f, "cut");
    ended(&items);
    assert_ne!(state, SessionState::Working);
}

#[test]
fn an_unlinked_chat_is_reconnecting() {
    // A holder that answers with another version: it may be alive, so the session is kept, unlinked (review M7).
    let st = state();
    let id = seed_chat(&st, "notes", Some("s1"));
    let paths = State {
        root: st.root.clone(),
    };
    fs::create_dir_all(paths.run_dir()).unwrap();
    let sock = paths.hold_sock(&id);
    let listener = UnixListener::bind(&sock).unwrap();
    std::thread::spawn(move || {
        let mut open = Vec::new();
        for conn in listener.incoming().flatten() {
            let hello = HoldOut::Hello {
                version: 999,
                child_pid: 1,
                total: 0,
            };
            let _ = write_msg(&mut &conn, &hello);
            open.push(conn);
        }
    });
    ls(&st);
    let mut c = client(&st);
    // A message, or an answer, written now would go nowhere.
    send_text(&mut c, &st, "notes", "hi");
    answer(&mut c, &st, "notes", 1, true, None);
    for _ in 0..2 {
        loop {
            if let FromDaemon::Error { message } = next(&mut c) {
                assert_eq!(
                    message,
                    "Couldn't reach notes: it's reconnecting. Open it to try again."
                );
                break;
            }
        }
    }
    // Clear away the fake socket so the cleanup step doesn't attach to it.
    fs::remove_file(&sock).unwrap();
}

fn answered(item: &Item) -> Option<&Answered> {
    match &item.body {
        Body::Approval { answer, .. }
        | Body::Question { answer, .. }
        | Body::Plan { answer, .. } => answer.as_ref(),
        _ => None,
    }
}

/// Creates chat `name`, attaches `c` to it, sends a message, and reads until a request is open. Returns its item.
fn ask(c: &mut Client, st: &St, name: &str) -> Item {
    new_chat(c, st, name);
    attach_chat(c, st, name);
    send_text(c, st, name, "go");
    let seen = read_until(
        c,
        |seen| matches!(seen.last(), Some(Seen::Item(i)) if open_request(i).is_some()),
    );
    match seen.into_iter().last() {
        Some(Seen::Item(item)) => item,
        _ => unreachable!("read until an item"),
    }
}

fn answer(c: &mut Client, st: &St, name: &str, request: u64, allow: bool, with: Option<With>) {
    c.send(&ToDaemon::Answer {
        id: st.id(name),
        request,
        allow,
        with,
    });
}

/// The `control_response` lines the fake read, once there are at least `n`.
fn responses(f: &Fake, name: &str, n: usize) -> Vec<Value> {
    let read = || {
        let stdin = f.stdin(name).into_iter();
        stdin
            .filter(|v| v["type"] == "control_response")
            .collect::<Vec<_>>()
    };
    wait_until(|| read().len() >= n);
    read()
}

/// The session as the list shows it now. A subscribed client could get an earlier change first; this one gets only the
/// answer to its `List`.
fn listed(st: &St, name: &str) -> SessionInfo {
    let (_, sessions) = until_list(&mut client(st));
    let id = st.id(name);
    sessions.into_iter().find(|s| s.meta.id == id).unwrap()
}

/// The request id of a fixture's first `can_use_tool` request.
fn first_rid(name: &str) -> String {
    let text = fixture(name);
    let line = text
        .lines()
        .find(|l| l.contains(r#""subtype":"can_use_tool""#))
        .unwrap();
    let v: Value = serde_json::from_str(line).unwrap();
    v["request_id"].as_str().unwrap().into()
}

/// A [`Fake`] whose notifications land in `calls` in the returned folder: a fake `MINE_NOTIFY` appends each call's
/// arguments as one line, as in `tests/daemon.rs`.
fn fake_notify(fixtures: &Path) -> (Fake, tempfile::TempDir) {
    let bin = tmp();
    let script = bin.path().join("notify");
    let calls = bin.path().join("calls");
    let text = format!(
        "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\n",
        calls.display()
    );
    fs::write(&script, text).unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    (
        fake_env(fixtures, vec![("MINE_NOTIFY", script.into())]),
        bin,
    )
}

fn notify_calls(bin: &tempfile::TempDir) -> Vec<String> {
    let text = fs::read_to_string(bin.path().join("calls")).unwrap_or_default();
    text.lines().map(Into::into).collect()
}

#[test]
fn chat_approval_raises_pending_and_allow_answers_it() {
    let f = fake(Path::new(FIXTURES));
    let st = &f.st;
    ls(st);
    let mut c = chat_client(st);
    let asked = ask(&mut c, st, "approval");
    let request = open_request(&asked).unwrap();
    let info = listed(st, "approval");
    assert_eq!(info.state, SessionState::Approval);
    let waiting = info.waiting.unwrap_or_default();
    assert!(waiting.starts_with("Allow Write("), "{waiting}");
    assert_eq!(info.pending.map(|p| p.request), Some(request));

    answer(&mut c, st, "approval", request, true, None);
    // The card shows the answer, and the turn goes on to its `result`.
    let seen = read_turns(&mut c, 1);
    assert!(
        seen.iter().any(|s| matches!(s, Seen::Item(i)
            if i.id == asked.id && answered(i) == Some(&Answered::Allowed))),
        "{seen:?}"
    );
    let sent = responses(&f, "approval", 1);
    assert_eq!(sent.len(), 1, "{sent:?}");
    let response = &sent[0]["response"];
    assert_eq!(response["request_id"], first_rid("approval").as_str());
    assert_eq!(response["response"]["behavior"], "allow");
}

#[test]
fn always_allow_sends_the_suggestion() {
    let f = fake(Path::new(FIXTURES));
    let st = &f.st;
    ls(st);
    let mut c = chat_client(st);
    let asked = ask(&mut c, st, "approval");
    let Body::Approval {
        request,
        suggestions: Some(suggestions),
        ..
    } = &asked.body
    else {
        panic!("{asked:?}");
    };
    answer(&mut c, st, "approval", *request, true, Some(With::Always));
    let sent = responses(&f, "approval", 1);
    assert_eq!(
        sent[0]["response"]["response"]["updatedPermissions"],
        *suggestions
    );
}

#[test]
fn question_answer_carries_the_choice() {
    let f = fake(Path::new(FIXTURES));
    let st = &f.st;
    ls(st);
    let mut c = chat_client(st);
    let asked = ask(&mut c, st, "question");
    let info = listed(st, "question");
    assert_eq!(info.state, SessionState::Approval);
    // Allow/Deny can't answer a question, so the list holds no pending request.
    assert_eq!(info.pending, None);
    assert_eq!(info.waiting.as_deref(), Some("Do you prefer red or blue?"));
    let request = open_request(&asked).unwrap();
    let with = With::Answers(vec!["Blue".into()]);
    answer(&mut c, st, "question", request, true, Some(with));
    let sent = responses(&f, "question", 1);
    assert_eq!(
        sent[0]["response"]["response"]["updatedInput"]["answers"],
        json!({"Do you prefer red or blue?": "Blue"})
    );
}

#[test]
fn plan_keep_planning_denies() {
    let f = fake(Path::new(FIXTURES));
    let st = &f.st;
    ls(st);
    let mut c = chat_client(st);
    let asked = ask(&mut c, st, "plan");
    assert!(matches!(asked.body, Body::Plan { .. }), "{asked:?}");
    answer(
        &mut c,
        st,
        "plan",
        open_request(&asked).unwrap(),
        false,
        None,
    );
    let sent = responses(&f, "plan", 1);
    assert_eq!(
        sent[0]["response"]["response"],
        json!({"behavior": "deny", "message": "Keep planning"})
    );
}

#[test]
fn second_chat_answer_is_ignored() {
    let f = fake(Path::new(FIXTURES));
    let st = &f.st;
    ls(st);
    let mut c = chat_client(st);
    let request = open_request(&ask(&mut c, st, "approval")).unwrap();
    answer(&mut c, st, "approval", request, true, None);
    answer(&mut c, st, "approval", request, false, None);
    // Handled in order: once this reaches stdin, both answers were handled.
    c.send(&ToDaemon::Interrupt {
        id: st.id("approval"),
    });
    wait_until(|| (f.stdin("approval").iter()).any(|v| v["type"] == "control_request"));
    let sent = responses(&f, "approval", 1);
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert_eq!(sent[0]["response"]["response"]["behavior"], "allow");
}

#[test]
fn cancel_request_clears_approval() {
    // `approval` up to its request, which the CLI then takes back.
    let mut text = cut("approval", 15);
    assert!(text.ends_with("}}\n") && text.contains("can_use_tool"));
    let cancel = json!({"type": "control_cancel_request", "request_id": first_rid("approval")});
    text += &format!("{cancel}\n");
    let fx = fixtures_with(&[("cancel", &text)]);
    let f = fake(fx.path());
    let st = &f.st;
    ls(st);
    let mut c = chat_client(st);
    let asked = ask(&mut c, st, "cancel");
    read_until(&mut c, |seen| {
        seen.iter().any(|s| {
            matches!(s, Seen::Item(i)
            if i.id == asked.id && answered(i) == Some(&Answered::Cancelled))
        })
    });
    let info = listed(st, "cancel");
    assert_ne!(info.state, SessionState::Approval);
    assert_eq!((info.waiting, info.pending), (None, None));
}

#[test]
fn chat_approval_notifies_once_when_nobody_watches() {
    let fx = fixtures_with(&[
        ("seen", &fixture("approval")),
        ("unseen", &fixture("approval")),
    ]);
    let (f, bin) = fake_notify(fx.path());
    let st = &f.st;
    ls(st);
    // `seen` has a present viewer.
    let mut viewer = client(st);
    viewer.send(&ToDaemon::Presence {
        visible: true,
        last_input_ms: now_ms(),
        viewing: Some(st.id("seen")),
    });
    until_list(&mut viewer);
    let mut c = chat_client(st);
    ask(&mut c, st, "seen");
    assert_eq!(listed(st, "seen").state, SessionState::Approval);
    // Nobody watches `unseen`. Its notification comes after any `seen` would have started.
    let request = open_request(&ask(&mut c, st, "unseen")).unwrap();
    wait_until(|| !notify_calls(&bin).is_empty());
    let calls = notify_calls(&bin);
    assert_eq!(calls.len(), 1, "{calls:?}");
    let folder = st.project.file_name().unwrap().to_string_lossy();
    assert!(
        calls[0].starts_with(r#"-e display notification "Allow Write("#),
        "{calls:?}"
    );
    assert!(
        calls[0].ends_with(&format!(r#"subtitle "{folder}/unseen""#)),
        "{calls:?}"
    );
    // Rereading the list, the answer and the turn's end pop nothing more.
    until_list(&mut c);
    answer(&mut c, st, "unseen", request, true, None);
    read_turns(&mut c, 1);
    assert_eq!(notify_calls(&bin).len(), 1);
}

#[test]
fn chat_approval_survives_daemon_restart() {
    let (f, bin) = fake_notify(Path::new(FIXTURES));
    let st = &f.st;
    ls(st);
    let mut c = chat_client(st);
    let asked = ask(&mut c, st, "approval");
    let request = open_request(&asked).unwrap();
    wait_until(|| notify_calls(&bin).len() == 1);

    kill_daemon(st);
    ls(st); // Starts the daemon again.
    let mut c = chat_client(st);
    let info = listed(st, "approval");
    assert_eq!(info.state, SessionState::Approval);
    assert_eq!(info.pending.map(|p| p.request), Some(request));
    attach_chat(&mut c, st, "approval");
    answer(&mut c, st, "approval", request, true, None);
    // The same claude, not a relaunch, gets it and finishes its turn.
    read_turns(&mut c, 1);
    let sent = responses(&f, "approval", 1);
    assert_eq!(
        sent[0]["response"]["request_id"],
        first_rid("approval").as_str()
    );
    assert_eq!(f.argv("approval").lines().count(), 1);
    assert_eq!(notify_calls(&bin).len(), 1);

    // The answer survives a restart too (review M3).
    kill_daemon(st);
    ls(st);
    let mut c = chat_client(st);
    let items = attach_chat(&mut c, st, "approval");
    let card = items.iter().find(|i| i.id == asked.id).unwrap();
    assert_eq!(answered(card), Some(&Answered::Allowed), "{items:#?}");
    assert_ne!(listed(st, "approval").state, SessionState::Approval);
}

#[test]
fn exit_cancels_open_requests() {
    let f = fake(Path::new(FIXTURES));
    let st = &f.st;
    ls(st);
    let mut c = chat_client(st);
    let asked = ask(&mut c, st, "approval");
    // Claude exits with the request open. (`kill_holder` would take the holder's one connection from the daemon.)
    // Settled once, before the turn's end, and not again after a restart.
    let cancelled = |items: &[Item]| {
        let item = items.iter().position(|i| i.id == asked.id).unwrap();
        assert_eq!(
            answered(&items[item]),
            Some(&Answered::Cancelled),
            "{items:#?}"
        );
        assert_eq!(count(items, interrupted), 1, "{items:#?}");
        assert!(interrupted(&items.last().unwrap().body), "{items:#?}");
    };
    cancelled(&end_and_settle(&f, &mut c, "approval"));
    let info = listed(st, "approval");
    assert_eq!((info.state, info.pending), (SessionState::Ended, None));
    let (items, state) = restart_and_resume(&f, "approval");
    cancelled(&items);
    assert_ne!(state, SessionState::Approval);
}

#[test]
fn chat_session_ask_passes() {
    // A chat launch carries no hook, so this is a stale one's: Claude's own stream asks instead.
    let st = state();
    let id = seed_chat(&st, "notes", None);
    ls(&st);
    let mut hook = client(&st);
    hook.send(&ToDaemon::Ask {
        id,
        tool: "Write".into(),
        summary: "Write(out.txt)".into(),
    });
    // A held Ask would get no reply until ASK_TIMEOUT, so `next` would time out first.
    loop {
        if let FromDaemon::AskReply { decision } = next(&mut hook) {
            assert_eq!(decision, Decision::Pass);
            break;
        }
    }
}

#[test]
fn a_row_names_the_request_its_allow_answers() {
    // Review I1: a question and an approval open at once. Allow/Deny can only answer the approval, so the row shows it.
    let request = |name| {
        let text = fixture(name);
        let line = text.lines().find(|l| l.contains("can_use_tool")).unwrap();
        format!("{line}\n")
    };
    let text = format!("#wait\n{}{}", request("question"), request("approval"));
    let fx = fixtures_with(&[("both", &text)]);
    let f = fake(fx.path());
    let st = &f.st;
    ls(st);
    let mut c = chat_client(st);
    ask(&mut c, st, "both");
    read_until(
        &mut c,
        |seen| matches!(seen.last(), Some(Seen::Item(i)) if open_request(i).is_some()),
    );
    let info = listed(st, "both");
    let pending = info.pending.unwrap();
    assert!(pending.summary.starts_with("Write("), "{pending:?}");
    assert_eq!(info.waiting, Some(format!("Allow {}?", pending.summary)));
    answer(&mut c, st, "both", pending.request, true, None);
    let sent = responses(&f, "both", 1);
    assert_eq!(
        sent[0]["response"]["request_id"],
        first_rid("approval").as_str()
    );
    // The question is left, which Allow/Deny can't answer.
    let info = listed(st, "both");
    assert_eq!(info.state, SessionState::Approval);
    assert_eq!(info.pending, None);
    assert_eq!(info.waiting.as_deref(), Some("Do you prefer red or blue?"));
}
