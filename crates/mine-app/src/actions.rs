//! App shortcuts. The table follows the plan's Global Constraints. The terminal pane binds ⌘C·⌘V (Tasks 5·6) and
//! ⌘F (Task 6). When the terminal pane has focus, every key without ⌘ goes to the session.

use gpui::{Action, KeyBinding, NoAction, actions};

actions!(
    mine,
    [
        Quit,
        NewTask,
        CloseSession,
        PrevSession,
        NextSession,
        PrevProject,
        NextProject,
        ToggleSidebar,
        Paste,
        Copy,
        Find,
        FindPrev,
        CloseFind,
        SendChat,
        CompleteChat
    ]
);

/// The key context around the chat input box. Its keys bind as `ChatInput > Input`: as deep as gpui-component's own `Input`
/// bindings and added after them, so they come first, and a handler that passes the key on lets the input's own run next.
pub const CHAT_INPUT: &str = "ChatInput";
const CHAT_KEYS: &str = "ChatInput > Input";

/// ⌘1–⌘9: select a tab. The value is the 0-based tab slot.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = mine, no_json)]
pub struct SelectTab(pub usize);

/// The key context of the root view (`Workspace`) where the shortcuts apply.
pub const CONTEXT: &str = "Workspace";

/// The shortcuts the app binds. Only ⌘Q is heard everywhere; the rest are heard when focus is inside the root view.
pub fn bindings() -> Vec<KeyBinding> {
    let ws = Some(CONTEXT);
    let term = Some(crate::terminal::CONTEXT);
    let find = Some(crate::terminal::FIND_CONTEXT);
    let chat = Some(CHAT_KEYS);
    let mut keys = vec![
        KeyBinding::new("cmd-q", Quit, None),
        KeyBinding::new("cmd-n", NewTask, ws),
        KeyBinding::new("cmd-w", CloseSession, ws),
        KeyBinding::new("cmd-[", PrevSession, ws),
        KeyBinding::new("cmd-]", NextSession, ws),
        // ⌘⇧[·⌘⇧]: macOS reports the character changed by ⇧ as the key and drops the ⇧ (`{`·`}` on a US layout).
        KeyBinding::new("cmd-{", PrevProject, ws),
        KeyBinding::new("cmd-}", NextProject, ws),
        KeyBinding::new("cmd-b", ToggleSidebar, ws),
        KeyBinding::new("cmd-v", Paste, term),
        KeyBinding::new("cmd-c", Copy, term),
        KeyBinding::new("cmd-f", Find, term),
        // In the find box: Shift+Enter steps back (Enter is the input's own `PressEnter`), Esc closes it. The input
        // binds Esc too, deeper, and a single-line input passes it on, so this one runs next.
        KeyBinding::new("shift-enter", FindPrev, find),
        KeyBinding::new("escape", CloseFind, find),
        // gpui-component's Root binds Tab and Shift+Tab to move focus, and bindings run before the pane's key-down
        // listener. NoAction in the deeper Terminal context masks them, so the session gets both keys.
        KeyBinding::new("tab", NoAction, term),
        KeyBinding::new("shift-tab", NoAction, term),
        // The chat input box (multi-line): Enter sends, unless an input method is composing; Shift+Enter is the input's own new
        // line. ⌘V takes an image from the clipboard, else the input pastes text; Tab completes a `/` command, else it indents.
        KeyBinding::new("enter", SendChat, chat),
        KeyBinding::new(
            "shift-enter",
            gpui_component::input::Enter { secondary: false },
            chat,
        ),
        KeyBinding::new("cmd-v", Paste, chat),
        KeyBinding::new("tab", CompleteChat, chat),
    ];
    keys.extend((1..=9).map(|n| KeyBinding::new(&format!("cmd-{n}"), SelectTab(n - 1), ws)));
    keys
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{KeyContext, Keymap, Keystroke, Modifiers};

    // Stands in for gpui-component's Root `Tab`/`TabPrev` (private), bound the same way: `tab`/`shift-tab` in "Root".
    actions!(test_root, [RootTab]);

    #[test]
    fn terminal_masks_root_tab_so_the_session_gets_it() {
        // The same order as main.rs: gpui-component's bindings first, then the app's.
        let mut keymap = Keymap::default();
        keymap.add_bindings([
            KeyBinding::new("tab", RootTab, Some("Root")),
            KeyBinding::new("shift-tab", RootTab, Some("Root")),
        ]);
        keymap.add_bindings(bindings());
        let stack = |names: &[&str]| -> Vec<KeyContext> {
            names
                .iter()
                .map(|n| KeyContext::parse(n).unwrap())
                .collect()
        };
        let pane = stack(&["Root", "Workspace", crate::terminal::CONTEXT]);
        let outside = stack(&["Root", "Workspace"]);
        for key in ["tab", "shift-tab"] {
            let input = [Keystroke::parse(key).unwrap()];
            // No binding and nothing pending: gpui's dispatch_key_event then runs the key-down listeners, so the
            // pane's listener sends the key to the session.
            let (hits, pending) = keymap.bindings_for_input(&input, &pane);
            assert!(hits.is_empty() && !pending, "{key} in the pane: {hits:?}");
            // Outside the pane (launcher, list) Root still moves focus with it.
            let (hits, _) = keymap.bindings_for_input(&input, &outside);
            assert!(hits[0].action().partial_eq(&RootTab), "{key} outside");
        }
    }

    fn table() -> Vec<(String, String)> {
        bindings()
            .iter()
            .map(|b| {
                let keys: Vec<_> = b.keystrokes().iter().map(|k| k.unparse()).collect();
                (keys.join(" "), b.action().name().to_string())
            })
            .collect()
    }

    #[test]
    fn shortcuts_follow_the_table() {
        let got = table();
        for (keys, action) in [
            ("cmd-q", "mine::Quit"),
            ("cmd-n", "mine::NewTask"),
            ("cmd-w", "mine::CloseSession"),
            ("cmd-[", "mine::PrevSession"),
            ("cmd-]", "mine::NextSession"),
            ("cmd-{", "mine::PrevProject"),
            ("cmd-}", "mine::NextProject"),
            ("cmd-b", "mine::ToggleSidebar"),
            ("cmd-v", "mine::Paste"),
            ("cmd-c", "mine::Copy"),
            ("cmd-f", "mine::Find"),
        ] {
            assert!(
                got.contains(&(keys.to_string(), action.to_string())),
                "{keys} → {action}: {got:?}"
            );
        }
        // ⌘1–⌘9 select a 0-based tab slot.
        let all = bindings();
        for n in 1..=9 {
            let keys = format!("cmd-{n}");
            let b = all
                .iter()
                .find(|b| b.keystrokes()[0].unparse() == keys)
                .unwrap_or_else(|| panic!("{keys}"));
            assert!(b.action().partial_eq(&SelectTab(n - 1)), "{keys}");
        }
        // 11 shortcuts, ⌘1–⌘9, the two Tab masks, the find box's Shift+Enter and Esc, and the chat input's four keys.
        assert_eq!(all.len(), 11 + 9 + 2 + 2 + 4);
    }

    // Stands in for gpui-component's Input `Escape` (private), bound the same way: `escape` in "Input".
    actions!(test_input, [InputEscape]);

    #[test]
    fn find_box_keys_reach_the_find_actions() {
        let mut keymap = Keymap::default();
        keymap.add_bindings([KeyBinding::new("escape", InputEscape, Some("Input"))]);
        keymap.add_bindings(bindings());
        let stack = |names: &[&str]| -> Vec<KeyContext> {
            names
                .iter()
                .map(|n| KeyContext::parse(n).unwrap())
                .collect()
        };
        let input = stack(&["Root", "Workspace", crate::terminal::FIND_CONTEXT, "Input"]);
        let hits = |key: &str, at: &[KeyContext]| {
            let (hits, _) = keymap.bindings_for_input(&[Keystroke::parse(key).unwrap()], at);
            hits.iter()
                .map(|b| b.action().name().to_string())
                .collect::<Vec<_>>()
        };
        // The input's own Escape comes first; a single-line input passes it on, and CloseFind is next in line.
        assert_eq!(
            hits("escape", &input),
            ["test_input::InputEscape", "mine::CloseFind"]
        );
        assert_eq!(hits("shift-enter", &input), ["mine::FindPrev"]);
        // In the pane itself, Esc and Shift+Enter go to the session.
        let pane = stack(&["Root", "Workspace", crate::terminal::CONTEXT]);
        assert!(hits("escape", &pane).is_empty());
        assert!(hits("shift-enter", &pane).is_empty());
    }

    // Stand in for gpui-component's Input `Enter`, `Paste` and `IndentInline`, bound the same way in "Input".
    actions!(test_input, [InputEnter, InputPaste, InputIndent]);

    /// In the chat input box, Enter sends ahead of the input's new line, ⌘V sees an image before the input pastes text, and Tab
    /// completes a command before it indents; each handler can pass the key on to the input's own. Shift+Enter is a new line.
    #[test]
    fn chat_input_keys_come_before_the_input_s_own() {
        let mut keymap = Keymap::default();
        keymap.add_bindings([
            KeyBinding::new("enter", InputEnter, Some("Input")),
            KeyBinding::new("cmd-v", InputPaste, Some("Input")),
            KeyBinding::new("tab", InputIndent, Some("Input")),
        ]);
        keymap.add_bindings(bindings());
        let stack: Vec<KeyContext> = ["Root", "Workspace", CHAT_INPUT, "Input"]
            .iter()
            .map(|n| KeyContext::parse(n).unwrap())
            .collect();
        let hits = |key: &str| {
            let (hits, _) = keymap.bindings_for_input(&[Keystroke::parse(key).unwrap()], &stack);
            hits.iter()
                .map(|b| b.action().name().to_string())
                .collect::<Vec<_>>()
        };
        assert_eq!(hits("enter"), ["mine::SendChat", "test_input::InputEnter"]);
        assert_eq!(hits("cmd-v"), ["mine::Paste", "test_input::InputPaste"]);
        assert_eq!(
            hits("tab"),
            ["mine::CompleteChat", "test_input::InputIndent"]
        );
        assert_eq!(hits("shift-enter"), ["input::Enter"]);
    }

    #[test]
    fn cmd_shift_bracket_arrives_as_brace_and_steps_projects() {
        // macOS reports ⌘⇧[ as `{` without ⇧ (GPUI `parse_keystroke`). That key selects the previous project.
        let typed = |key: &str| Keystroke {
            modifiers: Modifiers {
                platform: true,
                ..Default::default()
            },
            key: key.into(),
            key_char: None,
        };
        let action = |key: &str| {
            bindings()
                .into_iter()
                .find(|b| b.match_keystrokes(&[typed(key)]) == Some(false))
                .map(|b| b.action().boxed_clone())
                .unwrap_or_else(|| panic!("{key}"))
        };
        assert!(action("{").partial_eq(&PrevProject));
        assert!(action("}").partial_eq(&NextProject));
        assert!(action("[").partial_eq(&PrevSession));
    }
}
