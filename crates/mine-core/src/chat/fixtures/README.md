# Claude stream-json fixtures

Real stdout of Claude Code 2.1.333 in chat mode, recorded once with a real login (U§3.8). `chat::claude`'s tests feed
them through the adapter, and the daemon tests replay them through `fake-claude`.

## How they were recorded

- **Folder:** a fresh temp folder holding only `notes.txt` (`first line`, `second line`). It appears as `/Users/me/chat`.
- **Command:** the chat launch line plus `--safe-mode --model haiku`, then each fixture's extra flags. Stdin came from a
  FIFO, and stdout was saved as is:

  ```
  claude -p --input-format stream-json --output-format stream-json --verbose --include-partial-messages \
    --permission-prompt-tool stdio --forward-subagent-text --replay-user-messages --safe-mode --model haiku [extra]
  ```
- **Stdin:** every line was written by hand.
  - A message is `{"type":"user","message":{"role":"user","content":[{"type":"text","text":"<prompt>"}]},"parent_tool_use_id":null,"uuid":"<v4>"}`.
  - A request is answered `{"type":"control_response","response":{"subtype":"success","request_id":"<id>","response":{"behavior":"allow","updatedInput":<input>}}}`.

## Markers

- `#wait`: the fake reads one stdin line here, at the point where the recording wrote one.
- `#sleep <s>`: the fake sleeps. None are recorded; tests add them to temp copies.
- Readers skip every line starting with `#`.

## Fixtures

| Fixture | Extra flags | Stdin, one line per `#wait` | Turns |
|---|---|---|---|
| `plain` | | "Reply with the word hello." | 1 |
| `tool` | | "Read notes.txt and repeat its first line." | 1 |
| `approval` | `--permission-mode manual` | "Use the Write tool to create out.txt containing hi.", then allow the `Write` request | 1 |
| `question` | | "Use AskUserQuestion to ask whether I prefer red or blue, then reply with my answer.", then allow with `answers` `{"Do you prefer red or blue?":"Blue"}` | 1 |
| `plan` | `--permission-mode plan` | "Plan adding a line bye to notes.txt.", then allow `ExitPlanMode`, then allow the `Edit` that follows | 1 |
| `subagent` | | "Use the Task tool to have a subagent read notes.txt and report its first line." | 1 |
| `interrupt` | | "Count from 1 to 200, one number per line.", then `{"type":"control_request","request_id":"mine-1","request":{"subtype":"interrupt"}}` after the third text delta | 1, interrupted |
| `resume` | `--resume <plain's session id>`, in plain's folder | "What word did you reply with?" | 1 |
| `queue` | | "Count from 1 to 30, one per line.", then "Now say done." after the first text delta | 2 |

## What the recording showed

- `system/init` comes only after the first stdin line, and again at the start of every turn.
- Every message mine sends comes back with `isReplay: true` and the same `uuid`. A queued message comes back only when its turn
  starts, after the previous `result` (`queue`).
- `--resume` in `-p` mode doesn't re-emit earlier turns (`resume`).
- The CLI echoes each `can_use_tool` answer as a `control_response` on stdout (`approval`, `question`, `plan`). The line
  after the interrupt's `#wait` is the CLI's own answer to `mine-1`.
- A plain request ("Create out.txt containing hi.") ran as `Bash` with no request, because the recording login allows
  `Bash(*)`. So `approval` names the Write tool.
- `--safe-mode` keeps user skills and MCP servers out of `system/init`, but it still lists installed plugins. See the scrub
  rule below.
- **PermissionRequest hook in `-p` mode (U§3.3): it fires.** `approval` was run once more without `--safe-mode`, with
  `--settings` holding a `PermissionRequest` hook that appended its input to a temp file. The hook got the `Write` request
  (`permission_mode: "default"`), printed nothing, and the same request then reached stdout as `can_use_tool`. That run
  isn't committed.
- Controls, from the same run: `set_permission_mode` `manual` answers `{"mode":"default"}`, `set_model` `haiku` answers
  `{"model":"claude-haiku-5-5"}`, and `apply_flag_settings` `{"effortLevel":"high"}` answers success with no payload.

## Scrub rule

Before committing, every fixture is scrubbed as follows:

- The temp folder becomes `/Users/me/chat`, and its munged form becomes `-Users-me-chat`.
- The home folder becomes `/Users/me`, and the username becomes `me`.
- Emails become `me@example.com`. Organization names and account or org ids are removed. The recordings held no emails or ids.
- `system/init`'s `plugins` keeps only the built-in entries.
- Each `rate_limit_event`'s `rate_limit_info` becomes `{"status":"allowed"}`, dropping the account's usage and overage settings.
  The lines stay, so the adapter's ignoring them is still tested.
- Streamed deltas can split a path across lines. So a delta block whose joined text holds one of these strings is merged into
  its first delta line before the replacements. The joined text stays equal to the final message.

`fixtures_are_scrubbed` checks that no file here holds a home path other than `/Users/me` (macOS or Linux) or an email
address other than `me@example.com`.
