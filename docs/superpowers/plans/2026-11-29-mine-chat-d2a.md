# mine D2a: Claude chat view Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Claude sessions open as a conversation mine draws: a Liquid Glass chat view with an input box in the app, and a text conversation in the TUI. A pipe-mode holder runs `claude -p` over stream-json, and the daemon's transcript never doubles or drops an item across app or daemon restarts.

**Architecture:**
- **Holder.** `mine hold --pipe` runs the child on pipes. It appends every stdout byte to `sessions/<id>/raw.jsonl` and reports the file's length in `Hello`, so the daemon can resume at an exact byte offset even when its 2 MiB ring has wrapped.
- **Core.** `mine_core::chat` holds the common items (base 5.4), the `Transcript`, the line splitter, and the file store. `chat::claude` is a stateless adapter: one stdout line plus the transcript gives the item changes. Item ids come from the stream or from the line's byte offset, so feeding a line twice is harmless.
- **Daemon.** It processes `raw.jsonl` from the last transcript record's offset. It sends `Transcript`, `Item` and `ItemDelta` (protocol 5), writes control messages to the child's stdin, and computes status and approvals from the items. Clients only draw: the TUI as text lines, the app as a virtualized `gpui::list` of glass cards.

**Tech Stack:** Rust 2024 workspace (mine-core, mine-cli, mine-app). tokio daemon, std-thread holder, ratatui TUI. GPUI 0.2.2 and gpui-component 0.4.1 (`TextView::markdown`, `InputState`). Claude Code 2.1.332 stream-json.

**Spec:** `docs/superpowers/specs/2026-11-29-mine-chat-d2-design.md` (the update, "U§") and `docs/superpowers/specs/2026-11-23-mine-desktop-design.md` (the base, "B§" 5.1–5.4, 5.7, 5.9, 5.10, 6–8). Codex parts are D2b and out of scope.

## Global Constraints

- **Working location:** worktree `/Users/me/.gitbutler-worktrees/mine/feat-desktop`, branch `feat/chat`. Base: `383d40e` (the spec commit).
- **Committing:**
  - Commit with GitButler from the worktree: `but commit -F - <paths>`, no `-b`. Never use git write commands, and don't change git config.
  - Conventional Commits in English: `type(scope): imperative summary`, with a body stating what, why, and verification.
  - The last line is `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`, or the model that did the work.
- **Language:** everything is English: code comments, user-facing strings, fixtures, docs, and commit messages. Copy follows `.superpowers/sdd/GLOSSARY.md`. `README.ko.md` mirrors `README.md` in the polite register and changes with it.
- **Privacy:** the repository is public. Never write the real home path, username, emails, or company names in code, fixtures, docs, or commits. Examples use `/Users/me`, `me`, `me@example.com`.
- **Toolchain and dependencies:**
  - Edition 2024, rust-version 1.89.
  - GPUI pins stay `gpui =0.2.2` (runtime_shaders) and `gpui-component =0.4.1`, in mine-app only. mine-core and mine-cli never pull in GPUI, and the holder, adapter and transcript never depend on the app (U§3.7).
  - No new dependency:
    - Markdown uses gpui-component's `TextView::markdown`. It's built on the `markdown` crate, already in `Cargo.lock`, so pulldown-cmark isn't needed (B§6).
    - UUIDs are 16 bytes from `/dev/urandom` formatted as v4.
    - base64 comes from mine-core.
- **Versions (U§3.1):** Claude Code 2.1.332, confirmed with `claude --help`. Codex 0.171.0 is untouched: Codex sessions stay terminal until D2b.
- **Protocol:**
  - `VERSION = 5`, `MIN_CLIENT_VERSION = 3`, `HOLD_VERSION = 1`.
  - Features `["profiles", "presence", "ask", "chat"]`.
  - Clients make themselves known by version: a client below 5 doesn't know chat.
- **Chat launch line (B§5.4), exact order:**
  - `claude -p --input-format stream-json --output-format stream-json --verbose --include-partial-messages --permission-prompt-tool stdio --forward-subagent-text --replay-user-messages`
  - then, each only when set: `--permission-mode <mode>`, `--model <model>`, `--effort <effort>`, `--resume <id>`.
  - No `--bare` and no mine hooks (`--settings`): status comes from the stream (B§5.3).
  - Profile resolution, env, and `CLAUDE_CONFIG_DIR` are exactly as for terminal sessions (U§3.2).
- **Choices:**
  - Permission modes `manual`, `acceptEdits`, `plan`, `auto`, `bypassPermissions`. That's 2.1.332's `--permission-mode` list without `dontAsk`; it has `manual` where B§5.3 says `default`.
  - Efforts `low`, `medium`, `high`, `xhigh`, `max`.
  - Models `fable`, `opus`, `sonnet`, `haiku`.
- **Files per chat session:**
  - `sessions/<id>/raw.jsonl`: exact child stdout, written by the holder.
  - `sessions/<id>/transcript.jsonl`: one record `{"off":<u64>,"item":{…}}` per item change.
- **Views (U§3.6):** `view` defaults to `Terminal` everywhere, so sessions created before D2 and older clients' `New` stay terminal. New Claude sessions from the launchers are `Chat`. Codex and shell are always `Terminal`.
- **Not built:**
  - Terminal → chat continuation: B§5.3 allows it, but no section asks for a command.
  - A priority control: `Send` always carries `priority: None`.
  - Token usage in `TurnEnd`: cost and duration only.
  - The Agent SDK `initialize` request: the model list is fixed.
- **Look (U§3.5):**
  - The chat view is pixel-exact to the user-approved mockup and its metrics file. It's drawn with the theme tokens and `glass` helpers only, never a color literal outside `theme.rs` (`tests/no_literal_colors.rs`).
  - Every new text-on-surface stack joins `contrast_floors_hold_for_every_palette`. Its six palettes cover clear, balanced (glass), and solid (opaque).
- **Safety (U§4):**
  - Never touch `~/.mine` or the user's running `~/.cargo/bin/mine daemon`; tests use temp `MINE_STATE_DIR`s.
  - The daemon test harness defaults `MINE_NOTIFY` to `/usr/bin/true`; never run the real `osascript`.
  - GUI checks launch with `MINE_APP_NO_ACTIVATE=1` and capture only by window id (`screencapture -l <id>`, D-R4). No key automation: the user is using this Mac.
  - mine never opens `.credentials.json`, the Keychain, or Codex `auth.json`.
  - Only Task 2's recording step runs the real `claude`; everything else uses `crates/mine-cli/tests/fake-claude`. Clean up every process you start.
- **Check command:** `cargo fmt --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace`. The known flake `session_size_follows_last_input_client` may be rerun once if it alone fails; say so.

## Review Focus

1. Enter that commits a Korean (IME) composition in the input box must finish the syllable, not send a half-typed message. Covered by Task 8 `enter_while_composing_does_not_send`.
2. A tool that prints megabytes (a test log, `cat` of a big file) must not bloat the transcript, the attach message, or the list. Output is capped per item with the tail kept. Covered by Task 2 `huge_tool_output_keeps_the_tail`.
3. A daemon restart (an upgrade) while a chat approval waits must leave it ◆ and answerable, without a second notification. Covered by Task 5 `chat_approval_survives_daemon_restart`.
4. A Claude process that ends while a request is open must clear ◆ and its buttons, and a relaunch with `--resume` must not show that request as open. Covered by Task 5 `exit_cancels_open_requests`.
5. In a 5,000-item conversation, a streamed delta or an item update must touch one list row, never re-measure the list (B§7: no stutter). Covered by Task 7 `deltas_splice_one_row_in_a_long_transcript`.

---

### Task 1: Pipe-mode holder, chat items, transcript store

**Files:**
- Modify: `crates/mine-cli/src/hold.rs` (pipe mode, raw file, `total`), `crates/mine-cli/src/main.rs` (`Hold` gets `--pipe`, `--raw`)
- Modify: `crates/mine-core/src/proto.rs` (`HoldOut::Hello.total`), `crates/mine-core/src/lib.rs` (`pub mod chat;`)
- Create: `crates/mine-core/src/chat/mod.rs` (items, `Transcript`, `Lines`), `crates/mine-core/src/chat/store.rs`
- Test: `crates/mine-cli/tests/hold.rs`, unit tests in the new files

**Interfaces:**
- **Produces:**
  ```rust
  // proto.rs — additive, so HOLD_VERSION stays 1. Pipe mode: the length of raw.jsonl, where the ring that follows ends.
  HoldOut::Hello { version: u32, child_pid: u32, #[serde(default)] total: u64 }
  // hold.rs — `raw: Some` is pipe mode. CLI: `mine hold --pipe --raw <file> …` (`--raw` requires `--pipe`).
  pub fn run(sock: &Path, exit_file: &Path, cwd: &Path, env: Vec<(String, String)>, argv: Vec<String>, raw: Option<&Path>) -> Result<()>;
  // chat/mod.rs (serde: enums tagged "t" like proto)
  pub struct Item { pub id: String, #[serde(default, skip_serializing_if = "Option::is_none")] pub parent: Option<String>, pub ms: u64, pub body: Body }
  pub enum Body {
      User { text: String, #[serde(default)] images: u32, queued: bool },
      Assistant { text: String, done: bool },
      Thinking { text: String, done: bool },
      Tool { name: String, summary: String, input: Value, status: Status, output: String, took_ms: Option<u64> },
      Approval { request: u64, rid: String, tool: String, summary: String, input: Value, suggestions: Option<Value>, answer: Option<Answered> },
      Question { request: u64, rid: String, input: Value, questions: Vec<Ask>, answer: Option<Answered> },
      Plan { request: u64, rid: String, input: Value, plan: String, answer: Option<Answered> },
      Subagent { title: String, status: Status },
      TurnEnd { error: Option<String>, duration_ms: u64, cost_usd: Option<f64> },
      Note { text: String },
  }
  pub enum Status { Running, Succeeded, Failed }
  pub struct Ask { pub question: String, pub header: String, pub options: Vec<String>, pub multi: bool }
  pub enum Answered { Allowed, Always, Denied, Answers(Vec<String>), Cancelled }
  pub enum Content { Text { text: String }, Image { media_type: String, data: String /* base64 */ }, Path { path: PathBuf } }
  #[serde(rename_all = "lowercase")] pub enum Priority { Now, Next, Later }
  pub fn image(media_type: &str, bytes: &[u8]) -> Content;
  #[derive(Default)] pub struct Transcript { /* items: Vec<Item>, index: HashMap<String, usize> */ }
  impl Transcript {
      pub fn from_items(items: Vec<Item>) -> Transcript;
      pub fn items(&self) -> &[Item];
      pub fn get(&self, id: &str) -> Option<&Item>;
      pub fn apply(&mut self, item: Item) -> (usize, bool);        // replaces in place (keeping the first `ms`) or appends; (index, new)
      pub fn delta(&mut self, id: &str, text: &str) -> Option<usize>; // only a not-done Assistant or Thinking
  }
  pub struct Line { pub start: u64, pub end: u64, pub bytes: Vec<u8> } // bytes without '\n'; end is just past it
  pub struct Lines { /* at: u64, buf: Vec<u8> */ }
  impl Lines { pub fn new(at: u64) -> Lines; pub fn feed(&mut self, data: &[u8]) -> Vec<Line>; pub fn boundary(&self) -> u64; } // boundary: end of the last complete line
  // chat/store.rs
  pub const RAW_FILE: &str = "raw.jsonl";
  pub const TRANSCRIPT_FILE: &str = "transcript.jsonl";
  pub fn load(dir: &Path) -> (Transcript, u64);                  // folds records; skips torn or unparsable lines; offset = last good record's `off` (0 if none)
  pub fn append(dir: &Path, off: u64, item: &Item) -> Result<()>; // one line, one write_all
  pub fn read_raw(dir: &Path, from: u64, upto: Option<u64>) -> Result<Vec<u8>>; // bytes [from, upto or EOF)
  ```

- [ ] **Step 1: Write the failing tests.**
  - `tests/hold.rs` `pipe_mode_relays_stdin_and_stdout`:
    - Hold `--pipe --raw <tmp>/raw.jsonl -- sh -c 'while read l; do echo "got $l"; done'`.
    - The first connection's `Hello.total == 0`. `Input "a\n"` gives an `Output` with `got a\n`, and `raw.jsonl == "got a\n"`.
    - A second connection gets `Hello.total == 6`, and its ring ends with `got a\n`.
  - `pipe_mode_appends_after_a_torn_line`: with `raw.jsonl` pre-filled with `x` (no newline), the file starts `x\n` and the first `Hello.total == 2`.
  - `pipe_mode_stderr_stays_out_of_stdout`: the child `echo err >&2; echo out` gives only `out\n` in `Output` and in `raw.jsonl`.
  - `pipe_mode_kill_writes_the_exit_file`: `Kill` ends `sh -c 'cat'`. The exit file holds `signal` or a code, and `Exited` arrives.
  - `chat::tests::lines_split_across_chunks_and_utf8_boundaries`:
    - Feed `{"a":"한` plus the first byte of `글`, then the rest of `글` plus `"}\n{`.
    - That gives exactly one `Line { start: 0, end: 15, bytes: br#"{"a":"한글"}"# }`, and `boundary() == 15` with `{` held.
  - `apply_replaces_by_id_and_keeps_order_and_ms`: apply a (ms 1), b, then a' (ms 9). Items are `[a', b]`, and `a'.ms == 1`.
  - `delta_appends_only_to_open_text`: a delta to an open Assistant appends. A delta to a done one, a Tool, or an unknown id is `None`.
  - `store::tests::load_folds_records_and_skips_a_torn_tail`:
    - `append` a@10, b@20, a'@30, then write half a line.
    - `load` gives items `[a', b]` and offset 30.
    - A missing file gives `(empty, 0)`.
  - `read_raw_returns_the_range`: `[2, Some(5))` of `abcdefg` is `cde`, and `None` reads to EOF.
- [ ] **Step 2: Confirm the failure.** Run: `cargo test -p mine-core chat:: && cargo test -p mine-cli --test hold pipe_mode` → FAIL (no `chat` module, no `--pipe`).
- [ ] **Step 3: Implement.**
  - **Pipe mode.** Spawn with `std::process::Command`, stdin and stdout piped, and stderr inherited: the daemon points it at `hold-<id>.log` (B§5.1). Use `process_group(0)`, so `signal_group(pid)` still reaches grandchildren. `Resize` is a no-op. Accept, kill, the exit file, and `Exited` are shared with PTY mode.
  - **Raw file.**
    - Open `raw` with `create` + `append`. If it's non-empty and doesn't end in `\n`, write `\n` first.
    - `total` starts at the file length.
    - `Hub::publish` writes the chunk to the file, then adds it to `total`, then pushes the ring. All under the hub lock, so `Hello.total` and the ring snapshot agree.
    - In PTY mode `total` counts published bytes and nothing is written.
  - **Lines** works on bytes and decodes nothing.
- [ ] **Step 4: Confirm the tests pass.** Run the check command → PASS.
- [ ] **Step 5: Commit** `crates/mine-cli/src/hold.rs crates/mine-cli/src/main.rs crates/mine-cli/tests/hold.rs crates/mine-core/src/proto.rs crates/mine-core/src/lib.rs crates/mine-core/src/chat/`: `feat(hold): add a pipe mode that keeps child stdout in raw.jsonl, and a transcript store that resumes by offset`.

### Task 2: Recorded fixtures and the Claude adapter

**Files:**
- Create: `crates/mine-core/src/chat/claude.rs`
- Create: `crates/mine-core/src/chat/fixtures/{plain,tool,approval,question,plan,subagent,interrupt,resume,queue}.jsonl` and `fixtures/README.md`
- Modify: `crates/mine-core/src/chat/mod.rs` (`With`, `TOOL_OUTPUT_MAX`, `pub mod claude;`)

**Interfaces:**
- **Consumes:** Task 1 `Item`, `Body`, `Transcript`, `Line`, `Content`, `Priority`; `hooks::ask_summary(tool, input)`.
- **Produces:**
  ```rust
  // chat/mod.rs
  pub enum With { Always, Answers(Vec<String>) }   // Answers: one per question, in order; several labels of a multi-select joined with ", "
  pub const TOOL_OUTPUT_MAX: usize = 32 * 1024;     // ponytail: tail kept; the full text stays in raw.jsonl
  // chat/claude.rs
  pub enum Out {
      Item(Item),
      Delta { id: String, text: String },
      Session { id: String, model: Option<String>, mode: Option<String>, commands: Option<Vec<String>> }, // system/init (all fields), result (id only)
      Response { request_id: String, error: Option<String> },  // control_response to one of mine's requests
  }
  pub fn line(line: &Line, now_ms: u64, known: &Transcript) -> Vec<Out>;  // stateless
  pub enum Control { Interrupt, SetModel(String), SetEffort(String), SetMode(String) }
  pub fn user_line(uuid: &str, content: &[Content], priority: Option<Priority>) -> Vec<u8>;
  pub fn control_line(request_id: &str, control: &Control) -> Vec<u8>;
  pub fn answer(item: &Item, allow: bool, with: Option<&With>) -> Option<(Vec<u8>, Answered)>; // None: not an open request
  ```

- [ ] **Step 1: Read the reference.**
  - `npm pack @anthropic-ai/claude-agent-sdk` into a `mktemp -d` folder and read its `sdk.d.ts`.
  - Look for the shapes of `interrupt`, `set_model`, `set_permission_mode`, the effort change (`apply_flag_settings`), the `can_use_tool` response (allow with `updatedInput` and `updatedPermissions`, deny with `message`, AskUserQuestion's `answers`), and `control_cancel_request`.
  - Nothing from it is committed. Where it and this plan disagree on a JSON shape, `sdk.d.ts` wins; say so in the report.
- [ ] **Step 2: Record the fixtures (U§3.8).**
  - **Setup.** Use the user's own login in a `mktemp -d` folder holding only `notes.txt` (`first line`, `second line`). Run `claude --safe-mode` plus the chat launch line, with stdin from a FIFO and stdout saved as `<name>.jsonl`. `--safe-mode` keeps the user's plugins, MCP servers, and skill names out of `system/init` while the login works.
  - **Markers.** Write each stdin line by hand. Add `#wait` where the fake must read one stdin line, and `#sleep <s>` where a test needs a gap. Keep each prompt short and neutral:
    - `plain`: "Reply with the word hello."
    - `tool`: "Read notes.txt and repeat its first line."
    - `approval`: `--permission-mode manual`, "Create out.txt containing hi." Answer allow.
    - `question`: "Use AskUserQuestion to ask whether I prefer red or blue, then reply with my answer." Answer Blue.
    - `plan`: `--permission-mode plan`, "Plan adding a line bye to notes.txt." Approve.
    - `subagent`: "Use the Task tool to have a subagent read notes.txt and report its first line."
    - `interrupt`: "Count from 1 to 200, one number per line." Send `interrupt` after the first deltas.
    - `resume`: `--resume <plain's session_id>`, "What word did you reply with?"
    - `queue`: "Count from 1 to 30, one per line." Send "Now say done." before the first `result`, so the fixture shows when the replay arrives.
  - **Hook check (U§3.3).** Run `approval` once more without `--safe-mode`, with `--settings` holding a `PermissionRequest` hook that appends to a temp file. Note in `fixtures/README.md` whether it fired in `-p` mode, and don't commit that run.
  - **Scrub.** Grep every fixture for your username, the home path, the git email and its domain, and organization names from your local config. Replace them with `me`, `/Users/me`, and `me@example.com`, or delete them. `README.md` records the prompts, the markers, and the scrub rule.
- [ ] **Step 3: Write the failing tests** in `claude.rs`. The helper `run(name)` strips `#` lines, splits with `Lines`, feeds `line()`, and applies each `Out::Item` and `Out::Delta` to one `Transcript`.
  - `plain_turn_gives_user_assistant_turn_end`:
    - The kinds are `[User, Assistant, TurnEnd]`, the Assistant is done with non-empty text, and `TurnEnd.error` is `None`.
    - A `Session` with a non-empty id was produced.
  - `streamed_text_and_its_final_message_are_one_item`: in `plain`, the Assistant's id is the one created at `content_block_start`, and the concatenated deltas equal its final text.
  - `tool_call_succeeds_with_output`: `tool` has one `Tool { name: "Read", status: Succeeded, took_ms: Some(_) }`, and its output contains `first line`.
  - `requests_become_cards_not_tools`:
    - `approval` has an open `Approval { tool: "Write", .. }` whose `request` is its line's `start` and whose id is `req:<rid>`.
    - `question` has a `Question` with options `["Red", "Blue"]` or the fixture's labels. `plan` has a `Plan` with a non-empty plan.
    - No `Tool` named `AskUserQuestion` or `ExitPlanMode` appears.
  - `subagent_children_carry_their_parent`: `subagent` has one `Subagent` (Succeeded) and ≥ 1 item whose `parent` is its id.
  - `interrupt_leaves_no_open_text`: after `interrupt`, no Assistant or Thinking has `done == false`, and a `TurnEnd` exists.
  - `unknown_and_broken_lines_become_notes`: `{"type":"from_the_future"}` and `not json` each give one `Note` with the raw text and id `@<start>`.
  - `refeeding_after_the_last_record_changes_nothing`:
    - For every fixture and every prefix length p, simulate a daemon crash after line p. Keep only the `Out::Item` values (records) and T, the end of the last line that gave one. Rebuild a `Transcript` from them, then feed every line with `start ≥ T`.
    - The final items equal one uninterrupted run.
  - `huge_tool_output_keeps_the_tail` (Review Focus 2):
    - A synthetic `tool_use` plus a 1 MiB `tool_result` gives output ≤ `TOOL_OUTPUT_MAX` plus the prefix.
    - It ends with the original's last 100 bytes, starts with `… (` followed by the cut byte count and ` earlier bytes not shown)\n`, and is cut on a char boundary.
  - `answers_build_control_responses`:
    - Approval allow is `{"type":"control_response","response":{"subtype":"success","request_id":<rid>,"response":{"behavior":"allow","updatedInput":<input>}}}`, and `Always` adds `"updatedPermissions":<suggestions>`.
    - Deny is `{"behavior":"deny","message":"Denied from mine"}`.
    - The Question with `Answers(["Blue"])` sets `updatedInput.answers == {"<question>":"Blue"}`.
    - Plan deny has the message `Keep planning`.
    - An answered or cancelled item gives `None`.
  - `control_and_user_lines`:
    - `control_line("mine-1", &Interrupt)` is `{"type":"control_request","request_id":"mine-1","request":{"subtype":"interrupt"}}`.
    - `user_line` with text, an image, and a path gives `message.content` `[text, image (base64 source), text (the path)]`, with `uuid` and `parent_tool_use_id: null`.
  - `fixtures_are_scrubbed`: no fixture contains `/Users/` other than `/Users/me`, `/home/`, or an `@…` address other than `@example.com`.
- [ ] **Step 4: Confirm the failure.** Run: `cargo test -p mine-core chat::claude` → FAIL.
- [ ] **Step 5: Implement `line()`.** The rules, all stateless:
  - **`system`:**
    - `init` gives `Session` (session_id, model, permissionMode, slash_commands). `capabilities` isn't read: nothing branches on it yet, so leave a `ponytail:` comment.
    - `compact_boundary` gives the Note `Conversation compacted`.
    - Subtypes the fixtures show carrying nothing for the screen (`status`, `task_*`) go in `const IGNORED`.
    - Any other subtype gives a Note with the raw line.
  - **`stream_event`:**
    - `message_start` closes (`done = true`) open Assistant and Thinking items with the same parent.
    - `content_block_start` of `text` or `thinking` gives a new open item, id `@<line start>`, parent `parent_tool_use_id`.
    - `text_delta` and `thinking_delta` give a `Delta` to the newest open item of that kind and parent, or nothing if there is none.
    - Everything else gives nothing.
  - **`assistant`**, per content block:
    - `text` and `thinking` take the id of the oldest open item of that kind and parent, else `<uuid>/<block position>`, and arrive done.
    - A `tool_use` named `AskUserQuestion` or `ExitPlanMode` gives nothing.
    - `Task` or `Agent` gives a `Subagent { title: input.description, else subagent_type, else name }`.
    - Any other gives `Tool { summary: ask_summary(name, input) }`, id = the block id.
  - **`user`:**
    - Each `tool_result` updates the known Tool or Subagent by `tool_use_id`: status from `is_error`, output capped, `took_ms = now − item.ms`. An unknown id gives nothing.
    - Other content gives `User { queued: false }`, id = the line's `uuid`, with an image count.
  - **`result`:** close every open item, then a `TurnEnd` (error = the result text when `is_error`, `duration_ms`, `total_cost_usd`), plus `Session { id }`.
  - **`control_request` `can_use_tool`:**
    - `AskUserQuestion` gives a Question, `ExitPlanMode` gives a Plan, and anything else gives an Approval (`suggestions` = non-empty `permission_suggestions`).
    - The id is `req:<request_id>` and `request` is the line's `start`. Skip it if `known` has that id.
  - **The rest:**
    - `control_response` gives `Response`.
    - `control_cancel_request` marks the known open request `Cancelled`.
    - Unknown types and bad JSON give a Note.
- [ ] **Step 6: Confirm the tests pass.** Run the check command → PASS.
- [ ] **Step 7: Commit** `crates/mine-core/src/chat/`: `feat(chat): turn Claude's stream-json into conversation items, with recorded fixtures`. The body states the hook finding from Step 2.

### Task 3: Protocol 5, chat metadata, old-client refusal

**Files:**
- Modify: `crates/mine-core/src/proto.rs`, `crates/mine-core/src/session.rs`, `crates/mine-cli/src/daemon.rs` (features, `CHAT_SINCE`, the refusal, the new arms)
- Modify: every `Meta { … }`, `NewSession { … }`, and `ToDaemon::Answer { … }` literal in the workspace (`launch.rs`, `view.rs`, `main.rs`, `client/`, the app's `model.rs`, tests)
- Create: `crates/mine-cli/tests/chat.rs`

**Interfaces:**
- **Consumes:** Task 1 `Item`, `Content`, `Priority`; Task 2 `With`.
- **Produces:**
  ```rust
  // proto.rs — VERSION = 5; the doc comment lists what 5 added
  FromDaemon::Transcript { id: String, items: Vec<Item> }   // in place of Snapshot for a chat session
  FromDaemon::Item { id: String, item: Item }
  FromDaemon::ItemDelta { id: String, item_id: String, text: String }
  ToDaemon::Send { id: String, content: Vec<Content>, #[serde(default)] priority: Option<Priority> }
  ToDaemon::Interrupt { id: String }
  ToDaemon::SetModel { id: String, model: String }
  ToDaemon::SetEffort { id: String, effort: String }
  ToDaemon::SetPermissionMode { id: String, mode: String }
  ToDaemon::OpenInTerminal { id: String }
  ToDaemon::Answer { id: String, request: u64, allow: bool, #[serde(default, skip_serializing_if = "Option::is_none")] with: Option<With> }
  // session.rs
  #[derive(Default, Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)] pub enum View { #[default] Terminal, Chat }
  Meta { …, #[serde(default)] pub view: View,
         #[serde(default, skip_serializing_if = "Option::is_none")] pub effort: Option<String>,
         #[serde(default, skip_serializing_if = "Option::is_none")] pub mode: Option<String> }
  NewSession { …, #[serde(default)] pub view: View }
  SessionInfo { …, #[serde(default)] pub chat: Option<ChatInfo> }
  pub struct ChatInfo { pub model: Option<String>, pub mode: Option<String>, pub commands: Vec<String>, pub effort_locked: bool }
  // daemon.rs
  const FEATURES: &[&str] = &["profiles", "presence", "ask", "chat"];
  const CHAT_SINCE: u32 = 5;
  ```

- [ ] **Step 1: Write the failing tests.**
  - `proto::tests::v5_messages_round_trip`: every new message survives `write_msg` and `read_msg`. The v4 line `{"t":"Answer","id":"a","request":1,"allow":true}` parses with `with: None`.
  - `session::tests::old_meta_and_specs_default_to_terminal`: `meta.json` and `NewSession` JSON without `view`, `effort`, or `mode` give `Terminal` and `None`, and `SessionInfo` without `chat` gives `None`.
  - Update `tests/daemon.rs` `v4_hello_has_features_and_identity`: `features == ["profiles", "presence", "ask", "chat"]`.
  - `tests/chat.rs` `old_client_is_refused_a_chat_session`:
    - Before the daemon starts, write `sessions/<id>/meta.json` with `kind: Claude`, `view: Chat`, `closed: false`, and no `resume_id`.
    - A `Hello { version: 4 }` client's `Attach` gets exactly `Error { message: "<name> is a chat session. Update mine to open it here." }` and no `Snapshot`.
    - A version 5 client gets no `Error`.
- [ ] **Step 2: Confirm the failure.** Run: `cargo test -p mine-core proto:: session:: && cargo test -p mine-cli --test chat --test daemon v4_hello` → FAIL.
- [ ] **Step 3: Implement.**
  - **Daemon.**
    - `create` copies `spec.view` into `Meta`.
    - `Daemon::attach` refuses a `View::Chat` session to a client with `version < CHAT_SINCE`. It sends the error and changes no attachment.
    - The new `ToDaemon` arms are one no-op arm that Tasks 4, 5, and 9 replace.
  - **Clients.** Every client literal sets `view: View::Terminal`, and every `Answer` sets `with: None`, so behavior doesn't change yet.
- [ ] **Step 4: Confirm the tests pass.** Run the check command → PASS.
- [ ] **Step 5: Commit** (the paths above): `feat(proto): add protocol 5 with chat messages and refuse older clients a chat session`.

### Task 4: Daemon chat sessions with status from the stream

**Files:**
- Create: `crates/mine-cli/src/chat.rs` (the daemon's per-session chat state; `mod chat;` in `main.rs`), `crates/mine-cli/tests/fake-claude` (executable `sh`)
- Modify: `crates/mine-core/src/session.rs` (`launch` for chat), `crates/mine-core/src/chat/mod.rs` (`status`), `crates/mine-cli/src/daemon.rs`
- Test: `crates/mine-cli/tests/chat.rs`, unit tests in `session.rs` and `chat/mod.rs`

**Interfaces:**
- **Consumes:** Tasks 1–3.
- **Produces:**
  ```rust
  // mine-core chat/mod.rs
  /// Approval when a request is open (waiting: "Allow <summary>?", the first question, or "Approve the plan?"; pending: the oldest
  /// open Approval only, since Allow/Deny can't answer a question or a plan); Working when a User item follows the last TurnEnd;
  /// Done when the last TurnEnd is newer than viewed_ms; else Idle. Ended is the daemon's (no holder).
  pub fn status(items: &[Item], viewed_ms: Option<u64>) -> (SessionState, Option<String>, Option<PendingAsk>);
  // mine-cli chat.rs
  pub enum Event { Item(Item), Delta { item_id: String, text: String } }
  pub struct Chat { pub transcript: Transcript, /* lines: Lines, outgoing: HashMap<String, Control>, next: u64, info: ChatInfo */ }
  impl Chat {
      pub fn load(dir: &Path, effort_locked: bool) -> Chat;                          // store::load; lines start at its offset
      pub fn catch_up(&mut self, dir: &Path, upto: Option<u64>, meta: &mut Meta) -> (Vec<Event>, bool); // raw [offset, upto); bool: meta changed
      pub fn feed(&mut self, dir: &Path, data: &[u8], meta: &mut Meta) -> (Vec<Event>, bool);
      pub fn send(&mut self, dir: &Path, content: Vec<Content>, priority: Option<Priority>) -> (Vec<u8>, Event); // queued User item
      pub fn control(&mut self, control: Control) -> Vec<u8>;                         // request ids "mine-<n>"
      pub fn info(&self) -> ChatInfo;
  }
  ```
  - Every item change is appended to `transcript.jsonl` with `off = lines.boundary()` before it's broadcast. `Session` sets `meta.resume_id` and the info. A successful `Response` applies the outgoing `SetModel`, `SetEffort`, or `SetMode` to `meta.model`, `effort`, or `mode`. An error `Response` becomes the Note `Couldn't change the <model|effort|mode>: <error>`.
  - **The fake (`tests/fake-claude`):**
    - It reads `$MINE_FAKE_FIXTURES/<name>.jsonl`, where `<name>` is `${MINE_SESSION##*-}`.
    - It appends its argv as one line to `$MINE_FAKE_LOG/<name>.argv`, and every stdin line it reads to `$MINE_FAKE_LOG/<name>.stdin`.
    - It prints fixture lines in order: `#wait` reads one stdin line, and `#sleep <s>` sleeps.
    - It answers any stdin `control_request` right away with `{"type":"control_response","response":{"subtype":"success","request_id":"<its id>"}}`.
    - After the fixture it logs stdin until EOF. Without `-p` in argv (a terminal session) it only logs argv and runs `cat`.

- [ ] **Step 1: Write the failing tests.**
  - `session::tests::chat_launch_is_the_stream_json_line`:
    - A `View::Chat` Claude meta with mode `plan`, model `opus`, effort `high`, and resume `s1` gives exactly the Global Constraints line and then those four flags, with no `--settings`.
    - A managed profile still sets `CLAUDE_CONFIG_DIR` (`chat_launch_keeps_the_profile_env`).
  - `chat::tests::status_from_items`:
    - No items gives `Idle`. `[User]` and `[TurnEnd, User]` give `Working`.
    - `[User, TurnEnd@50]` gives `Done` with `viewed_ms` `None` or 40, and `Idle` with 60.
    - An open Approval gives `(Approval, "Allow Write(out.txt)?", Some(PendingAsk { request, summary, since_ms: item.ms }))`.
    - An open Question gives `(Approval, "<question>", None)`, and an open Plan gives `(Approval, "Approve the plan?", None)`.
    - Answered or `Cancelled` requests don't count.
  - `tests/chat.rs`, with `state_with_path(<dir with fake-claude as claude>)`, `MINE_FAKE_FIXTURES` = the fixtures folder or a temp copy, and `MINE_FAKE_LOG` = a temp folder:
    - `chat_session_runs_over_pipes`: `New { view: Chat, name: "plain" }` writes the argv log with `-p` and no `--settings`, creates `raw.jsonl`, and the attach is answered with `Transcript`, not `Snapshot`.
    - `send_reaches_stdin_and_the_transcript_follows`:
      - `Send` "hello" puts a `user` line with that text and a uuid in the stdin log.
      - The client gets `Item User { queued: true }`, then the same id with `queued: false`, then `ItemDelta`s, the final Assistant, and `TurnEnd`.
      - The list goes `Working` → `Done`. A second `Send` before `result` (`queue`) gives two queued User items in stdin order.
    - `raw_input_never_reaches_a_chat_stdin`: `Input`, `Resize`, and `Colors` for a chat session leave the stdin log unchanged.
    - `daemon_restart_mid_turn_keeps_every_item_once`:
      - Copy `plain.jsonl` with `#sleep 3` after its first `content_block_delta`. `Send`, wait for the first `ItemDelta`, kill the daemon (`kill_daemon`), and wait 4 s.
      - A new client's `Transcript` holds `[User, Assistant, TurnEnd]`: ids unique, the User not queued, and the Assistant text equal to the fixture's final text.
    - `controls_go_out_and_land_in_meta`:
      - `Interrupt`, `SetModel "opus"`, `SetEffort "high"`, and `SetPermissionMode "plan"` each put one `control_request` in the stdin log with the `sdk.d.ts` shape.
      - After the fake's responses, `meta.json` and the list's `meta` have model `opus`, effort `high`, and mode `plan`.
    - `effort_is_locked_by_the_environment`: with `CLAUDE_CODE_EFFORT_LEVEL=high` in the daemon env, `SessionInfo.chat.effort_locked` is true. `SetEffort` is answered `Error { message: "Effort is set by CLAUDE_CODE_EFFORT_LEVEL." }` and writes nothing.
    - `exited_chat_resumes_with_its_history`:
      - After `plain`, `meta.json` has `resume_id` = the fixture's session id.
      - Killing the holder (`kill_holder`) makes it `Ended`. `Attach` relaunches with `--resume <id>` in the argv log, and its `Transcript` still holds the earlier items once each.
- [ ] **Step 2: Confirm the failure.** Run: `cargo test -p mine-core chat:: session:: && cargo test -p mine-cli --test chat` → FAIL.
- [ ] **Step 3: Implement.**
  - **`start_holder`.** For `View::Chat` it adds `--pipe --raw <dir>/raw.jsonl` and omits `TERM` and `COLORTERM`. `connect_holder` keeps `Hello.total` in `Link`.
  - **Wiring.**
    - `Sess.chat: Option<Chat>` is loaded in `restore`, `create`, and `attach` for chat metas.
    - `install` calls `catch_up(Some(total))` and ignores the ring for chat. `restore` without a holder calls `catch_up(None)`.
    - `on_output` calls `feed`, broadcasts `Item` or `ItemDelta` to viewers, saves meta when it changed, and runs `refresh` and `publish` when an item changed.
    - If `upto` is below the chat's offset (`raw.jsonl` was replaced), log it and continue from `upto`.
  - **Attach, input, and status.**
    - `attach` for chat sends `Transcript` and never resizes. `input` and `resize` ignore chat sessions.
    - `refresh` uses `chat::status` for chat sessions in place of the hook fold, and `info()` carries `chat.info()`.
    - `effort_locked` is `CLAUDE_CODE_EFFORT_LEVEL` being non-empty in the daemon's env.
  - **Handlers.** `Send`, `Interrupt`, `SetModel`, `SetEffort`, and `SetPermissionMode` for a non-chat or unknown session are answered `Error { message: "No such chat session: <id>" }`.
- [ ] **Step 4: Confirm the tests pass.** Run the check command → PASS.
- [ ] **Step 5: Commit** (the paths above): `feat(daemon): run Claude chat sessions over stream-json with status from the stream`.

### Task 5: Approvals, questions, plan approval, notifications

**Files:**
- Modify: `crates/mine-cli/src/chat.rs`, `crates/mine-cli/src/daemon.rs`
- Test: `crates/mine-cli/tests/chat.rs`

**Interfaces:**
- **Consumes:** Task 2 `claude::answer`; Task 4 `Chat`, `status`, the fake.
- **Produces:**
  ```rust
  impl Chat {
      pub fn answer(&mut self, dir: &Path, request: u64, allow: bool, with: Option<&With>) -> Option<(Vec<u8>, Event)>; // None: no open request `request`
      pub fn cancel_open(&mut self, dir: &Path) -> Vec<Event>; // every open request → Cancelled
  }
  ```
  - `Answer` for a chat session goes through `Chat::answer`, writes the line to the holder, broadcasts, and runs `refresh` and `publish`. `None` logs the existing `Ignoring an answer to a request that is no longer pending` line.
  - `SessionInfo.pending` for chat comes from `status`, so the task list and tab Allow/Deny (with `with: None`) work unchanged (U§3.3).
  - `gone()` runs `cancel_open` for a chat session before `refresh`. `hold()` returns `None` (Pass) for a chat session. Chat launches carry no hook, so this guards a stale hook only.
  - Notifications use `refresh`'s existing step into Approval and `notify(meta, waiting)`. Nothing new is added.

- [ ] **Step 1: Write the failing tests** (`tests/chat.rs`, fake `MINE_NOTIFY` as in `tests/daemon.rs`):
  - `chat_approval_raises_pending_and_allow_answers_it`:
    - `approval` makes the list show `Approval`, with `waiting` starting `Allow Write(` and `pending.request` = the item's `request`.
    - `Answer { allow: true, with: None }` puts one `control_response` with the fixture's `request_id` and `"behavior":"allow"` in stdin.
    - The item becomes `Allowed`, and the state reaches `Done` after the fixture's `result`.
  - `always_allow_sends_the_suggestion`: `with: Some(Always)` gives `updatedPermissions` equal to the item's `suggestions`.
  - `question_answer_carries_the_choice`: `question` gives `Approval` with `pending: None` and `waiting` = the question. `with: Some(Answers(["Blue"]))` gives `updatedInput.answers` mapping it to `Blue`.
  - `plan_keep_planning_denies`: `plan` plus `allow: false` gives `"behavior":"deny"` and `"message":"Keep planning"`.
  - `second_chat_answer_is_ignored`: two `Answer`s for one request leave exactly one `control_response` in stdin.
  - `cancel_request_clears_approval`: a temp fixture of `approval` up to its `control_request`, then `{"type":"control_cancel_request","request_id":"<same>"}`, makes the item `Cancelled` and the state leave `Approval`.
  - `chat_approval_notifies_once_when_nobody_watches`: one notify call whose message starts `Allow Write(` and whose subtitle is `<folder>/<name>`. With a present viewer (`presence` helper) there are none.
  - `chat_approval_survives_daemon_restart` (Review Focus 3):
    - While the approval waits, kill the daemon and start it again.
    - The list still shows `Approval` with the same `pending.request`, and the notify calls didn't grow.
    - `Answer` reaches the same fake's stdin.
  - `exit_cancels_open_requests` (Review Focus 4):
    - While the approval waits, `kill_holder` makes the state `Ended`, `pending` `None`, and the item `Cancelled`.
    - `Attach` relaunches with `--resume`, and the state isn't `Approval`.
  - `chat_session_ask_passes`: an `Ask` for a chat session id is answered `AskReply { decision: Pass }` at once.
- [ ] **Step 2: Confirm the failure.** Run: `cargo test -p mine-cli --test chat` → FAIL.
- [ ] **Step 3: Implement** per the Interfaces.
- [ ] **Step 4: Confirm the tests pass.** Run the check command → PASS.
- [ ] **Step 5: Commit** (the paths above): `feat(daemon): answer chat approvals, questions, and plans, and notify for them`. The body repeats Task 2's hook finding.

### Task 6: Chat sessions in the TUI (B§5.10)

**Files:**
- Create: `crates/mine-cli/src/client/chat.rs`
- Modify: `crates/mine-cli/src/client/mod.rs` (`App.chat`, `on_msg`, key and paste routing, wheel, `draw`), `crates/mine-cli/src/client/ui.rs` (status-line hints for a chat session)

**Interfaces:**
- **Consumes:** Task 1 `Transcript`, `Item`; Task 3 messages.
- **Produces:**
  ```rust
  pub struct Chat { pub transcript: Transcript, pub input: String, pub scroll: usize, /* answers: Vec<String> */ }
  impl Chat {
      pub fn new(items: Vec<Item>) -> Chat;
      pub fn lines(&self, width: u16) -> Vec<Line<'static>>;          // the whole conversation, wrapped
      pub fn keys(&mut self, id: &str, bytes: &[u8]) -> Vec<ToDaemon>;
      pub fn paste(&mut self, text: &[u8]);
  }
  pub fn draw(buf: &mut Buffer, area: Rect, chat: &Chat); // the bottom of `lines` above the input row, minus `scroll`
  ```
  - **Line formats, exact:**
    - User: `> {text}`, plus `  (queued)` while queued.
    - Assistant: its raw text.
    - Tool: `· {summary}  {✓|✗|…} {secs:.1}s`, without the time while running.
    - Subagent: `· Subagent  {title}  {✓|✗|…}  ({n} steps)`. Its children aren't shown.
    - Open Approval: `◆ Allow {summary}?  y Allow · n Deny`.
    - Open Plan: the plan text, then `◆ Approve the plan?  y Approve · n Keep planning`.
    - Open Question: the first unanswered question as `◆ {question}  1 {label} · 2 {label} …`.
    - Answered requests: `· Allowed {summary}`, `· Denied {summary}`, `· Answered: {answers, ", "}`, `· Cancelled`.
    - TurnEnd: `— {secs:.1}s · ${cost:.2}`, or `— Error: {error}`.
    - Note: `· {text}`, dim. Thinking isn't shown.
    - The input row is `› {input}`.
  - **Keys:**
    - With an empty input and an open Approval or Plan: `y` and `n` give `Answer { allow, with: None }`.
    - With an open Question: `1`–`9` take that option. After the last question, one `Answer { allow: true, with: Some(Answers) }`.
    - Enter (`\r`) on non-blank input gives `Send { content: [Text], priority: None }` and clears it.
    - `\x7f` drops the last char. A lone `\x1b` gives `Interrupt`. Other escape sequences are ignored, and printable UTF-8 is appended.
    - The prefix key and `⌃a a` (approvals) work as before.

- [ ] **Step 1: Write the failing tests** (`client/chat.rs` unit tests):
  - `conversation_follows_the_text_format`: a transcript of a User, a queued User, a two-line Assistant, a Tool `Bash(cargo test)` Succeeded in 3200 ms, a Subagent with two children, and a TurnEnd of 4100 ms and $0.034 gives exactly:
    ```
    > hi
    > more  (queued)
    line one
    line two
    · Bash(cargo test)  ✓ 3.2s
    · Subagent  read notes  ✓  (2 steps)
    — 4.1s · $0.03
    ```
  - `open_requests_show_their_keys`: `◆ Allow Write(out.txt)?  y Allow · n Deny` and `◆ Red or blue?  1 Red · 2 Blue`.
  - `y_and_n_answer_only_with_an_empty_input`: with request 42 open, `y` gives `[Answer { id, request: 42, allow: true, with: None }]`. After typing `x`, `y` makes the input `xy` and sends nothing.
  - `digits_answer_questions_in_order`: two questions plus `2`, `1` give one `Answer` with `Answers(["Blue", "Small"])`.
  - `enter_sends_esc_interrupts_arrows_do_nothing`.
  - `korean_input_backspaces_whole_characters`: `한글` then `\x7f` leaves `한`.
  - In `client/mod.rs` tests, `chat_transcript_replaces_the_screen_and_takes_the_keys`: `Transcript` for the attached id sets `chat`. Typed keys then go out as `Send`, never `Input`. `Item` and `ItemDelta` for another id are dropped.
- [ ] **Step 2: Confirm the failure.** Run: `cargo test -p mine-cli client::` → FAIL.
- [ ] **Step 3: Implement.**
  - **App.** `App.chat` is set by `Transcript` for the attached id and cleared on attach to another session. The wheel moves `scroll` by `WHEEL_LINES`.
  - **Draw.** `draw` paints the chat over `areas.term` unless the launcher or the approvals panel covers it.
  - **Copy mode** and the IME anchor need a `Screen`, so they do nothing for chat.
- [ ] **Step 4: Confirm the tests pass.** Run the check command → PASS. Then run a tmux smoke test with a temp `MINE_STATE_DIR` and the fake on PATH: attach to `approval`, press `y`, and see `· Allowed …`.
- [ ] **Step 5: Commit** (the paths above): `feat(tui): show chat sessions as a text conversation`.

### Task 7: App chat view

**Files:**
- Create: `crates/mine-app/src/chat/mod.rs` (pure state), `crates/mine-app/src/chat/view.rs` (GPUI), plus `mod chat;` in `main.rs`
- Modify: `crates/mine-app/src/model.rs`, `crates/mine-app/src/workspace.rs` (`center`, the `ListState`, `Effect::List`), `crates/mine-app/src/theme.rs` (tokens, contrast stacks), `crates/mine-app/src/glass.rs` (only helpers the mockup needs)

**Interfaces:**
- **Consumes:** Task 1 items; Task 2 `With`; Task 3 messages.
- **Produces:**
  ```rust
  // chat/mod.rs
  #[derive(Debug, PartialEq)] pub enum ListChange { Reset(usize), Splice { at: usize, remove: usize, insert: usize } }
  pub struct ChatState { pub transcript: Transcript, pub expanded: HashSet<String>, /* rows: top-level ids in order */ }
  impl ChatState {
      pub fn new(items: Vec<Item>) -> (ChatState, ListChange);
      pub fn apply(&mut self, item: Item) -> ListChange;          // a child splices its card's row
      pub fn delta(&mut self, item_id: &str, text: &str) -> Option<ListChange>;
      pub fn toggle(&mut self, id: &str) -> Option<ListChange>;   // expand or collapse a Tool or Subagent row
      pub fn rows(&self) -> usize; pub fn row(&self, i: usize) -> &Item; pub fn children(&self, id: &str) -> Vec<&Item>;
      pub fn open_request(&self) -> Option<&Item>;                // oldest open Approval, Question, or Plan
  }
  pub fn tool_line(item: &Item) -> Option<(String, String, String)>; // ("Shell" for Bash, else the name; the main argument; "✓ 3.2s" | "✗ 0.4s" | "…")
  pub enum DiffLine { Removed(String), Added(String) }
  pub fn diff_lines(name: &str, input: &Value) -> Option<Vec<DiffLine>>; // Edit, MultiEdit: old lines removed, then new added; Write: content added
  // model.rs
  pub enum Effect { Send(ToDaemon), List(ListChange) }
  pub chat: Option<ChatState>;
  pub fn chat_key(&mut self, key: &str, input_empty: bool) -> Vec<Effect>; // "y" | "n" on an open Approval or Plan; "escape" → Interrupt
  pub fn answer(&self, id: &str, request: u64, allow: bool, with: Option<With>) -> Vec<Effect>;
  ```

- [ ] **Step 1: Gate.** The controller supplies the user-approved mockup and its metrics file: `/Users/me/.gitbutler-worktrees/mine/feat-desktop/.superpowers/sdd/2026-11-29-mine-chat-d2a/chat-mockup-metrics.md`. Read it first.
  - Every size, radius, gap, font, line height, and fill in this task comes from it.
  - New tokens are named for what they paint (for example `bubble`, `diff_add`, `diff_remove`), with values from it.
  - If the file is missing, or the metrics can't be met with `TextViewStyle` and the theme, stop and report to the controller.
- [ ] **Step 2: Write the failing tests** (model-level, no GPUI):
  - `transcript_resets_then_items_splice`: `new([a, b])` gives `Reset(2)`. A new item gives `Splice { at: 2, remove: 0, insert: 1 }`, and an update of `a` gives `Splice { at: 0, remove: 1, insert: 1 }`.
  - `deltas_splice_one_row_in_a_long_transcript` (Review Focus 5):
    - `new` of 5,000 items gives exactly `Reset(5000)`.
    - A delta to the last item gives `Splice { at: 4999, remove: 1, insert: 1 }`.
    - A child of row 10's Subagent gives `Splice { at: 10, remove: 1, insert: 1 }`, and `rows()` stays 5000.
  - `subagent_children_live_in_their_card`: children aren't rows. `children(id)` keeps transcript order, and `toggle` splices the card's row.
  - `tool_rows_collapse_to_one_line`: Bash `cargo test` Succeeded in 3200 ms gives `("Shell", "cargo test", "✓ 3.2s")`. Failed gives `✗`, and Running gives `…`.
  - `edit_and_write_show_as_diffs`:
    - Edit `{old_string: "a\nb", new_string: "a\nc"}` gives `[Removed a, Removed b, Added a, Added c]`.
    - Write `{content: "x"}` gives `[Added x]`. Read gives `None`.
  - `chat_keys_answer_and_stop`: an empty input plus `y` on an open Approval gives `Answer { allow: true, with: None }`, and `n` gives deny. `y` with no open request gives nothing, and `escape` gives `Interrupt`.
  - `card_buttons_send_their_answers`: Always gives `with: Some(Always)`. A Question choice gives `Answers` in question order. Approve and Keep planning give `allow` true and false.
  - `chat_attach_does_not_wait_for_the_terminal_grid`: attaching a chat session with `grid == None` still sends `Attach` (size 80×24), and `set_grid` sends no `Resize` for it.
  - `transcript_for_another_session_is_dropped`, and `switching_sessions_drops_the_chat`.
  - Extend `theme.rs` `surface_stacks` and the `tokens` list with every new fill and text token. Body text has floor 4.5, symbols and diff marks 3.0, and the clear floors over white follow the existing rule.
- [ ] **Step 3: Confirm the failure.** Run: `cargo test -p mine-app chat:: model:: theme::` → FAIL.
- [ ] **Step 4: Implement.**
  - **List.**
    - `center` draws the chat pane for a `View::Chat` session.
    - It's a `gpui::list` over a `ListState` (`ListAlignment::Bottom`) held in `Workspace`. `Workspace::apply` turns `Effect::List` into `reset` or `splice`, never a rebuild per event.
  - **Cards (B§5.7):**
    - User: a right-aligned bubble, dimmed while queued.
    - Assistant: `TextView::markdown(item.id, text, …)` styled from the metrics.
    - Thinking: collapsed.
    - Tool: one line that expands to input and output, with diffs for Edit and Write.
    - Subagent: a card with its children when expanded.
    - Approval: a highlighted card with Allow, Deny, and Always allow when `suggestions` is set.
    - Plan: the plan as Markdown with Approve and Keep planning.
    - Question: choice buttons, with multi-select toggles and a Submit.
    - TurnEnd: a thin line.
    - Note: dim.
  - **Keys.** Esc, y, and n reach `chat_key` from the chat pane's focus. Element ids are per (session, item, action).
- [ ] **Step 5: Confirm the tests pass.** Run the check command → PASS.
- [ ] **Step 6: Visual check.**
  - Launch with a temp `MINE_STATE_DIR`, the fake on PATH replaying `subagent`, `approval`, and `plan`, and `MINE_APP_NO_ACTIVATE=1`.
  - Capture by window id in dark clear, light clear, and dark balanced, and compare with the mockup. Report any difference over 1 px with its cause.
  - Kill everything you started.
- [ ] **Step 7: Commit** (the paths above): `feat(app): draw chat sessions as a Liquid Glass conversation`.

### Task 8: App chat input box

**Files:**
- Create: `crates/mine-app/src/chat/input.rs` (GPUI)
- Modify: `crates/mine-app/src/chat/mod.rs` (pure helpers), `crates/mine-app/src/model.rs`, `crates/mine-app/src/workspace.rs` (⌘V, file drop, focus), `crates/mine-app/src/theme.rs` (only new tokens and their stacks)

**Interfaces:**
- **Consumes:** Task 7 `ChatState`, `chat_key`; Task 3 `ChatInfo`; Task 1 `chat::image`, `Content`.
- **Produces:**
  ```rust
  // chat/mod.rs
  pub const MODELS: [&str; 4] = ["fable", "opus", "sonnet", "haiku"];
  pub const EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];
  pub const MODES: [&str; 5] = ["manual", "acceptEdits", "plan", "auto", "bypassPermissions"];
  pub const EFFORT_LOCKED: &str = "Set by CLAUDE_CODE_EFFORT_LEVEL";
  pub fn should_send(key: &str, shift: bool, composing: bool) -> bool;       // "enter" && !shift && !composing
  pub fn completions(input: &str, commands: &[String]) -> Vec<String>;       // "/x" with no space → "/cmd" for commands starting with x, list order
  pub fn effort_choices(info: &ChatInfo) -> Result<&'static [&'static str], &'static str>; // Err(EFFORT_LOCKED) when locked
  // model.rs
  pub fn send_chat(&mut self, text: &str, attachments: Vec<Content>) -> Vec<Effect>; // nothing for blank text without attachments
  pub fn set_model(&self, model: &str) -> Vec<Effect>; pub fn set_effort(&self, effort: &str) -> Vec<Effect>;
  pub fn set_mode(&self, mode: &str) -> Vec<Effect>;   pub fn stop(&self) -> Vec<Effect>;
  ```

- [ ] **Step 1: Gate.** Same as Task 7 Step 1. The input box's layout, the pickers, the chip, the stop button, and the attachment chips come from the metrics file.
- [ ] **Step 2: Write the failing tests:**
  - `enter_while_composing_does_not_send` (Review Focus 1): `should_send("enter", false, true) == false`, `("enter", true, false) == false`, `("enter", false, false) == true`.
  - `blank_input_sends_nothing`: `""`, `"  \n"`.
  - `send_carries_text_then_attachments`: `send_chat("look", [image, path])` gives `Send { content: [Text "look", Image, Path], priority: None }`.
  - `pasted_png_becomes_an_image_block`: `chat::image("image/png", b"\x89PNG")` gives `Image { media_type: "image/png", data: "iVBORw==" }`.
  - `slash_completes_from_commands`: `completions("/re", ["review", "resume", "help"]) == ["/review", "/resume"]`. `"/re x"` and `"re"` give `[]`.
  - `pickers_send_set_messages`: `set_model("opus")`, `set_effort("high")`, and `set_mode("plan")` give `SetModel`, `SetEffort`, and `SetPermissionMode` for the attached id. `stop()` gives `Interrupt`.
  - `effort_locked_disables_the_effort_picker`: `effort_choices` with `effort_locked` gives `Err(EFFORT_LOCKED)`.
  - `y_and_n_type_when_the_input_has_text`: `chat_key("y", false)` gives nothing.
- [ ] **Step 3: Confirm the failure.** Run: `cargo test -p mine-app chat:: model::` → FAIL.
- [ ] **Step 4: Implement.**
  - **Input.**
    - `InputState::multi_line().auto_grow(1, <max rows from metrics>)` in a key context `ChatInput`. `enter` is bound to a `SendChat` action there, ahead of gpui-component's binding. `shift-enter` keeps the newline.
    - `SendChat` reads `composing` from `EntityInputHandler::marked_text_range(..).is_some()` and checks `should_send` before sending and clearing. Sending while Working is just `Send`: the daemon marks it queued.
    - y and n reach `chat_key` only while the input is empty.
  - **Controls.**
    - Model, effort, and mode pickers show `ChatInfo.model`, `meta.effort`, and `ChatInfo.mode`.
    - The account chip is the profile's (`sidebar::chip`), display only (U§3.2).
    - The stop button calls `stop()`, like Esc.
  - **Attachments.** ⌘V with a clipboard image adds an attachment chip (`chat::image`), and a dropped file (`ExternalPaths`) adds a `Content::Path`. Each chip has a ✕.
  - **Completion.** `/` shows `completions` from `ChatInfo.commands`. Tab or a click inserts the command.
- [ ] **Step 5: Confirm the tests pass.** Run the check command → PASS.
- [ ] **Step 6: Visual check** as in Task 7 Step 6. Show the input with text, an attachment chip, the effort picker locked, and the `/` list. Kill everything you started.
- [ ] **Step 7: Commit** (the paths above): `feat(app): add the chat input box with pickers, attachments, and stop`.

### Task 9: Launcher default, Open in terminal, READMEs

**Files:**
- Modify: `crates/mine-core/src/launch.rs`, `crates/mine-core/src/view.rs` (`parse_new` takes the view), `crates/mine-cli/src/client/{launcher.rs,mod.rs}`, `crates/mine-app/src/{launcher.rs,model.rs,workspace.rs,chat/view.rs}`, `crates/mine-cli/src/daemon.rs` (`OpenInTerminal`), `crates/mine-cli/src/main.rs` (`mine new` stays `Terminal`)
- Modify: `README.md`, `README.ko.md`; Create: `docs/images/mine-chat.png`
- Test: unit tests in those files, `crates/mine-cli/tests/chat.rs`

**Interfaces:**
- **Consumes:** Tasks 3–8.
- **Produces:**
  ```rust
  // launch.rs
  pub fn new_session(choice: &Choice, name: &str, project: &Path, profiles: &[ProfileInfo], terminal: bool) -> Option<NewSession>; // Claude → Chat unless `terminal`
  pub const CHAT_HINT: &str = "Chat can't run agent teams or terminal commands like /login. Press t to open in a terminal.";
  // view.rs
  pub fn parse_new(input: &str, project: &Path, profiles: &[ProfileInfo], terminal: bool) -> Result<NewSession>;
  // model.rs (app)
  pub launch_terminal: bool;                         // `t` toggles it; reset when the launcher closes
  pub fn open_in_terminal(&mut self) -> Option<String>;               // the chat session's name for the prompt
  pub fn confirm_open_in_terminal(&mut self, yes: bool) -> Vec<Effect>; // yes → OpenInTerminal { id }
  ```
  - **Daemon `OpenInTerminal { id }` (B§5.3, 5.7):**
    - The session must be a chat session with a `resume_id`. Otherwise it's `Error { message: "Can't open <name> in a terminal before its conversation has started." }` and nothing changes.
    - Otherwise: `kill` it, await the holder's end (`KILL_WAIT`), then create the same name as `View::Terminal` with the same account and model and `resume_id`, and reply `Sessions`.
    - The same name keeps the same id and tab.
  - **App model.** When the attached session's `view` changes in a list, it drops the chat and resends `Attach`.
  - **Copy:**
    - App launcher: the toggle capsule reads `Open in terminal` (lit when on). Claude rows' meta reads `Claude · chat` or `Claude · terminal`. `CHAT_HINT` sits under the rows.
    - TUI launcher: `t` toggles too, and its footer shows `CHAT_HINT`.
    - The prompt's title is `Open <name> in a terminal?`, its detail `The conversation continues in a terminal, and this chat closes.`, and its buttons `Open in terminal` and `Cancel` (Cancel is the default, like the close prompt).

- [ ] **Step 1: Write the failing tests.**
  - `launch::tests::claude_opens_as_chat_unless_t`: a Claude profile gives `Chat`, and with `terminal` gives `Terminal`. Codex and shell always give `Terminal`. `parse_new` follows the flag.
  - App `t_toggles_terminal_for_the_next_pick`: `t` then `1` gives `New { view: Terminal }`. Closing the launcher resets it, so the next `1` gives `Chat`.
  - App `open_in_terminal_confirms_then_sends`, and `view_change_reattaches`: a `Sessions` list where the attached id is now `Terminal` gives one `Attach`.
  - TUI `launcher_t_toggles_terminal`.
  - `tests/chat.rs` `open_in_terminal_continues_with_resume`:
    - After `plain`'s init, `OpenInTerminal` makes the list show the same name with `view: Terminal`.
    - The argv log's last line lacks `-p` and has `--resume <fixture session id>`, and the chat holder's socket is gone.
  - `open_in_terminal_before_init_refuses`: an empty fixture `silent` gets the exact error, and the session stays alive as chat.
- [ ] **Step 2: Confirm the failure.** Run: `cargo test --workspace launch:: model:: launcher && cargo test -p mine-cli --test chat open_in_terminal` → FAIL.
- [ ] **Step 3: Implement**, then the docs:
  - **README.md.**
    - A "Chat sessions" section: what chat does, the input box, y and n, Esc, Open in terminal, and what still needs a terminal.
    - The TUI keys for chat, and the launcher's `t`.
    - A `docs/images/mine-chat.png` capture (D-R4, dark clear, fake data from the fixtures only).
  - **README.ko.md** mirrors all of it.
- [ ] **Step 4: Confirm the tests pass.** Run the check command → PASS. Kill everything you started.
- [ ] **Step 5: Commit** (the paths above): `feat(launcher): open new Claude sessions as chat, with Open in terminal`.
