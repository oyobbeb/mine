//! Integration test for chat sessions in the daemon, on the harness in `common`.

mod common;

use std::fs;

use common::*;
use mine_core::paths::State;
use mine_core::proto::{FromDaemon, ToDaemon};
use mine_core::session::{Kind, Meta, Restore, View};

#[test]
fn old_client_is_refused_a_chat_session() {
    // An ended Claude chat session with nothing to resume, found when the daemon starts.
    let st = state();
    let id = st.id("notes");
    let dir = State {
        root: st.root.clone(),
    }
    .session_dir(&id);
    fs::create_dir_all(&dir).unwrap();
    Meta {
        id: id.clone(),
        project: st.project.clone(),
        name: "notes".into(),
        kind: Kind::Claude,
        account: None,
        model: None,
        restore: Restore::Resume,
        created_ms: 1,
        resume_id: None,
        closed: false,
        view: View::Chat,
        effort: None,
        mode: None,
    }
    .save(&dir)
    .unwrap();
    ls(&st); // Starts the daemon.
    let mut old = connect(&st);
    old.send(&ToDaemon::Hello { version: 4 });
    assert!(matches!(
        old.recv(),
        Some(FromDaemon::Hello { version: 4, .. })
    ));
    assert!(matches!(old.recv(), Some(FromDaemon::Profiles { .. })));
    old.send(&ToDaemon::Attach {
        id,
        cols: 80,
        rows: 24,
    });
    // `List` is answered after `Attach`, so whatever `Attach` got arrives before `Sessions`.
    old.send(&ToDaemon::List);
    let mut got = Vec::new();
    loop {
        match old.recv().expect("the connection dropped") {
            FromDaemon::Sessions { .. } => break,
            msg => got.push(msg),
        }
    }
    assert_eq!(
        got,
        [FromDaemon::Error {
            message: "notes is a chat session. Update mine to open it here.".into()
        }]
    );
    // A client that knows chat gets no Error (`attach` panics on one).
    client(&st).attach("notes");
}
