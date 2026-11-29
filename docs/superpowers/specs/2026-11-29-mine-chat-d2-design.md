# mine D2 chat view: what changed since the desktop design

- Written: 2026-11-29
- Status: approved by the user (2026-11-29)
- Base document: [2026-11-23-mine-desktop-design.md](2026-11-23-mine-desktop-design.md), sections 5.1–5.4, 5.7, 5.10, 7 and 8. Everything there still holds unless this document changes it.
- Later stage that builds on this: agent orchestration (after D2). Its workers are chat sessions without a window.

## 1. Intent

D2 lets Claude and Codex sessions open as a chat view that mine draws, instead of the stock CLI in a terminal pane:
- Messages queue while the agent works.
- The model and effort can change while running.
- Stop works from the view.
- Approvals and questions are buttons.
- Subagents group into cards.
- The TUI shows the same session as a text conversation.

The design was approved on 2026-11-23. Since then three stages landed:
- D1, the window.
- D1.5, profiles and held approvals.
- Liquid Glass, the look.

This document records how D2 fits them, and how the work is split.

## 2. Approaches (how to stage the work)

| Approach | Trade-off | Decision |
|---|---|---|
| A. All of D2 in one plan | One branch, but the biggest review surface so far, and Codex blocks Claude | Rejected |
| **B. D2a Claude chat end to end, then D2b Codex chat** | Each part is usable and reviewable on its own. Claude comes first because orchestration needs it first | **Chosen** (user approved 2026-11-29) |

- **D2a:** everything in the base sections for Claude:
  - the holder's pipe mode
  - the transcript, with no duplicates and no gaps
  - the protocol messages
  - the Claude adapter
  - the chat view in the app
  - the text conversation in the TUI
  - approvals, questions and plan approval
  - status from the stream, and notifications
  - the launcher choice and Open in terminal
- **D2b:** the Codex adapter over `codex app-server`, its approvals, and the Codex choices in the input box. Until D2b lands, Codex sessions keep opening as terminals.

## 3. Changes to the base design

1. **Confirmed versions:** Claude Code 2.1.332 and Codex CLI 0.171.0. Every flag in base 5.4's launch line exists in 2.1.332.
2. **Profiles (D1.5):**
   - A chat session launches through the same profile resolution as a terminal session. It gets the same environment and config folder (`CLAUDE_CONFIG_DIR`) and the same sharing rules.
   - The account chip is the profile's chip.
   - The input box shows the profile and can't change it, as base 5.7 says.
3. **Approvals take two paths onto one screen:**
   - Terminal sessions keep D1.5's hook-held approvals.
   - Chat sessions take approvals from the stream (`can_use_tool` through `--permission-prompt-tool=stdio`).
   - Both raise the same ◆ status, the same Allow/Deny controls in the task list, tabs and view, and the same daemon notification.
   - The `mine` hook must not hold or answer a request from a chat session; the stream path owns it there. The builder confirms whether the PermissionRequest hook fires in `-p` mode and makes the hook pass chat sessions through.
4. **Protocol:**
   - The client↔daemon `VERSION` becomes 5, and a `"chat"` feature joins the advertised features.
   - A client that doesn't advertise it is refused when it attaches to a chat session, with a message to update mine. It is never sent a blank screen.
   - The base 5.2 message set is otherwise unchanged.
5. **Look:**
   - The chat view is drawn with the Liquid Glass tokens and `glass` helpers. The base 5.5 colors are obsolete.
   - No color literals outside `theme.rs`; the existing scan test enforces this.
   - Every new text-on-surface stack joins the contrast test at all three glass levels.
   - The view's look gets a mockup the user approves before the UI task starts. The controller makes it while the earlier tasks run.
6. **Default view:**
   - Once D2a lands, new Claude sessions open as chat by default. The launcher offers "Open in terminal" as base 5.5 says.
   - Codex stays terminal until D2b.
   - Sessions created before D2 keep their view (terminal).
7. **Orchestration later:** nothing is built for it now. The pipe-mode holder, the adapter and the transcript live in the daemon and must not depend on the app, so a session without a window works the same. Base 5.1 already places them there.
8. **Fixtures:**
   - Base 8's recorded Claude output is captured with the user's own `claude` login, in a temp folder, using short neutral prompts. That costs a few small turns.
   - Before a fixture is committed, it is scrubbed of the home path, the username, emails and company names, since the repository is public.

## 4. Constraints carried from earlier stages

- **Rust only.** GPUI stays pinned (`gpui =0.2.2`, `gpui-component =0.4.1`). Add no new dependency without a reason in the commit body.
- **Safety:**
  - Never touch `~/.mine` or the user's running daemon; use temp `MINE_STATE_DIR`s.
  - Launch the GUI with `MINE_APP_NO_ACTIVATE=1` and capture only by window id. No key automation.
  - mine never opens credential files.
- **Repository text and commits are English.** `README.ko.md` mirrors `README.md`.
- **Failure conditions:** base section 7 applies in full, chat history especially: nothing missing or doubled across app and daemon restarts.

## 5. Left to the builder

Everything in base section 6, plus:
- how the hook tells a chat session apart
- the refusal message for old clients
- how the mockup's metrics map onto the GPUI list
