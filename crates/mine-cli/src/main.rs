use std::io::Write as _;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use mine_core::conn::Conn;
use mine_core::profiles::Profiles;
use mine_core::proto::{FromDaemon, ToDaemon};
use mine_core::session::{self, Kind, NewSession, SessionInfo, SessionState, View, session_id};
use mine_core::{hooks, paths, project};

mod chat;
mod client;
mod daemon;
mod hold;
mod profile_cmd;

#[derive(Parser)]
#[command(name = "mine", version, about = "AI coding agent session multiplexer")]
struct Cli {
    /// Project directory. If omitted, it is looked up from the current directory.
    #[arg(long)]
    project: Option<PathBuf>,
    #[command(subcommand)]
    cmd: Option<Cmd>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Print the registered project paths, one per line.
    Projects,
    /// Run the daemon. Other commands start it automatically if it isn't running.
    Daemon,
    /// Print the session list. Each line is tab-separated: `symbol project-folder name account state waiting-text`.
    Ls,
    /// Create a new session.
    New(NewArgs),
    /// Close a session. The session directory and its history are kept.
    Kill {
        /// Session name.
        name: String,
    },
    /// Claude and Codex profiles: list, add, log in, relink shared items, remove.
    #[command(subcommand)]
    Profile(profile_cmd::Cmd),
    /// Open the desktop app: the installed mine.app, else a `mine-app` next to `mine` or on PATH.
    App,
    /// Holder process that owns a session's PTY, or its pipes for a chat session. The daemon starts it.
    #[command(hide = true)]
    Hold {
        /// Pipe mode: the child gets stdin and stdout pipes instead of a PTY, and its stdout is also appended to `--raw`.
        #[arg(long, requires = "raw")]
        pipe: bool,
        /// The file pipe mode appends the child's stdout to (`sessions/<id>/raw.jsonl`).
        #[arg(long, requires = "pipe")]
        raw: Option<PathBuf>,
        /// Unix socket path the daemon connects to.
        #[arg(long)]
        sock: PathBuf,
        /// File path to write the child's exit code to.
        #[arg(long)]
        exit: PathBuf,
        /// Working directory the child starts in.
        #[arg(long)]
        cwd: PathBuf,
        /// Environment variable to add for the child (`K=V`). Can be given multiple times.
        #[arg(long = "env", value_name = "K=V", value_parser = parse_env)]
        env: Vec<(String, String)>,
        /// Child command and its arguments.
        #[arg(last = true, required = true)]
        argv: Vec<String>,
    },
    /// Called by CLI hooks. Records the hook payload from standard input in the session directory and notifies the daemon.
    #[command(name = "_event", hide = true)]
    Event {
        /// Session directory (`<state directory>/sessions/<id>`).
        dir: PathBuf,
        /// Claude's `PermissionRequest` hook: ask the daemon to hold the request for an answer from the app or the TUI, and print
        /// the decision.
        #[arg(long)]
        ask: bool,
    },
}

#[derive(clap::Args)]
struct NewArgs {
    /// Session name, unique within the project.
    name: String,
    /// Session kind. Defaults to the profile's kind, or shell without a profile.
    #[arg(long, value_parser = parse_kind)]
    kind: Option<Kind>,
    /// Profile id (`claude-a`, `codex`, or one from `[profiles]` in config.toml). `--account` is the old name.
    #[arg(long, alias = "account")]
    profile: Option<String>,
    /// Model.
    #[arg(long)]
    model: Option<String>,
}

impl NewArgs {
    /// The spec to send. The profile is checked here so a typo fails before anything starts; the daemon checks it again.
    fn spec(self, project: PathBuf, profiles: &Profiles) -> Result<NewSession> {
        let profile_kind = self.profile.as_deref().and_then(|id| profiles.get(id));
        let kind = (self.kind)
            .or(profile_kind.map(|p| p.kind.into()))
            .unwrap_or(Kind::Shell);
        session::profile(kind, self.profile.as_deref(), profiles)?;
        Ok(NewSession {
            project,
            name: self.name,
            kind,
            account: self.profile,
            model: self.model,
            // Only the launchers open Claude as a chat; `mine new` stays a terminal (U§3.6).
            view: View::Terminal,
        })
    }
}

fn parse_kind(s: &str) -> Result<Kind, String> {
    match s {
        "claude" => Ok(Kind::Claude),
        "codex" => Ok(Kind::Codex),
        "shell" => Ok(Kind::Shell),
        _ => Err(format!("must be one of claude, codex, shell: {s}")),
    }
}

/// Finds the project root from `--project` or the current directory.
fn project_root(cli_project: Option<PathBuf>, state: &paths::State) -> Result<PathBuf> {
    let start = match cli_project {
        Some(dir) => dir,
        None => std::env::current_dir().context("Couldn't determine the current directory")?,
    };
    project::project_root(&start, state)
}

/// Sends the request and receives the `Sessions` reply.
fn request_sessions(state: &paths::State, msg: &ToDaemon) -> Result<Vec<SessionInfo>> {
    match Conn::connect_or_spawn(state)?.request(msg)? {
        FromDaemon::Sessions { sessions } => Ok(sessions),
        other => bail!("The daemon sent an unexpected reply: {other:?}"),
    }
}

/// Replaces tabs and newlines with spaces so they can't break the line format. An empty value becomes `-`.
fn field(s: &str) -> String {
    let s: String = s
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    if s.is_empty() { "-".to_string() } else { s }
}

/// One line of `mine ls`.
fn ls_line(info: &SessionInfo) -> String {
    let (symbol, word) = match info.state {
        SessionState::Approval => ("◆", "approval"),
        SessionState::Working => ("◐", "working"),
        SessionState::Done => ("✓", "done"),
        SessionState::Idle => ("○", "idle"),
        SessionState::Ended => ("✓", "ended"),
    };
    let meta = &info.meta;
    let folder = meta
        .project
        .file_name()
        .unwrap_or(meta.project.as_os_str())
        .to_string_lossy();
    [
        symbol.to_string(),
        field(&folder),
        field(&meta.name),
        field(meta.account.as_deref().unwrap_or("")),
        word.to_string(),
        field(info.waiting.as_deref().unwrap_or("")),
    ]
    .join("\t")
}

/// Splits `K=V` at the first `=`.
fn parse_env(s: &str) -> Result<(String, String), String> {
    match s.split_once('=') {
        Some((key, value)) if !key.is_empty() => Ok((key.to_string(), value.to_string())),
        _ => Err(format!("must be in `K=V` form: {s}")),
    }
}

fn main() -> Result<()> {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        // Arguments `_event` can't parse still must not fail the stock CLI: clap would exit with 2, and a hook exiting 2 blocks it.
        Err(_) if std::env::args().nth(1).as_deref() == Some("_event") => return Ok(()),
        Err(e) => e.exit(),
    };
    match cli.cmd {
        // The holder process doesn't use the state directory, so it starts even without HOME.
        Some(Cmd::Hold {
            sock,
            exit,
            cwd,
            env,
            argv,
            pipe: _,
            raw,
        }) => hold::run(&sock, &exit, &cwd, env, argv, raw.as_deref())?,
        // A hook must not block or fail the stock CLI: it exits 0 and prints nothing, and a failure goes to logs/hooks.log.
        // Without a state directory there is nowhere to note it.
        Some(Cmd::Event { dir, ask }) => {
            let Ok(state) = paths::State::from_env() else {
                return Ok(());
            };
            let stdin = std::io::stdin().lock();
            if !ask {
                hooks::run_event_cmd(&state, &dir, stdin);
            } else if let Some(decision) = hooks::run_ask_cmd(&state, &dir, stdin) {
                // Only the decision goes to stdout, and a closed stdout must not fail the hook either.
                let _ = writeln!(std::io::stdout(), "{decision}");
            }
        }
        Some(Cmd::App) => run_app()?,
        Some(Cmd::Profile(cmd)) => profile_cmd::run(cmd)?,
        Some(Cmd::Projects) => {
            let state = paths::State::from_env()?;
            for p in project::registered(&state)? {
                println!("{}", p.display());
            }
        }
        Some(Cmd::Daemon) => {
            let state = paths::State::from_env()?;
            tokio::runtime::Runtime::new()?.block_on(daemon::run(state))?;
        }
        Some(Cmd::Ls) => {
            let state = paths::State::from_env()?;
            for info in request_sessions(&state, &ToDaemon::List)? {
                println!("{}", ls_line(&info));
            }
        }
        Some(Cmd::New(new)) => {
            let state = paths::State::from_env()?;
            let project = project_root(cli.project, &state)?;
            let (profiles, warnings) = Profiles::load(&state);
            for warning in warnings {
                eprintln!("Warning: {warning}");
            }
            let spec = new.spec(project, &profiles)?;
            request_sessions(&state, &ToDaemon::New { spec })?;
        }
        Some(Cmd::Kill { name }) => {
            let state = paths::State::from_env()?;
            let project = project_root(cli.project, &state)?;
            let id = session_id(&project::project_key(&project), &name);
            request_sessions(&state, &ToDaemon::Kill { id })
                .with_context(|| format!("Couldn't close the session: {name}"))?;
        }
        // With no command it's the client screen. The project is found the same way as for `mine new`.
        None => {
            let state = paths::State::from_env()?;
            let project = project_root(cli.project, &state)?;
            tokio::runtime::Runtime::new()?.block_on(client::run(state, project))?;
        }
    }
    Ok(())
}

/// The desktop app's executable, inside `mine.app/Contents/MacOS` and when installed with cargo.
const APP_BIN: &str = "mine-app";

/// How `mine app` starts the desktop app.
#[derive(Debug, PartialEq)]
enum AppLaunch {
    /// The `.app` bundle, started with `open`.
    Open(PathBuf),
    /// The `mine-app` binary, started detached.
    Exec(PathBuf),
    Missing,
}

/// Picks how to start the desktop app: the first existing bundle, then `mine-app` next to this executable, then the
/// `mine-app` found on PATH (`path_lookup`, already resolved by the caller).
fn app_launch(
    bundles: &[PathBuf],
    exe_dir: Option<&Path>,
    path_lookup: Option<PathBuf>,
) -> AppLaunch {
    if let Some(bundle) = bundles.iter().find(|b| b.is_dir()) {
        return AppLaunch::Open(bundle.clone());
    }
    exe_dir
        .map(|dir| dir.join(APP_BIN))
        .filter(|bin| bin.is_file())
        .or(path_lookup)
        .map_or(AppLaunch::Missing, AppLaunch::Exec)
}

/// Starts the desktop app and returns right away.
fn run_app() -> Result<()> {
    let bundles: Vec<PathBuf> = std::env::home_dir()
        .into_iter()
        .map(|home| home.join("Applications/mine.app"))
        .chain([PathBuf::from("/Applications/mine.app")])
        .collect();
    // Look next to the real file, not next to a symlink to it.
    let exe_dir = std::env::current_exe()
        .and_then(|exe| exe.canonicalize())
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf));
    let on_path = std::env::var_os("PATH").and_then(|path| {
        std::env::split_paths(&path)
            .map(|dir| dir.join(APP_BIN))
            .find(|bin| bin.is_file())
    });
    match app_launch(&bundles, exe_dir.as_deref(), on_path) {
        AppLaunch::Open(app) => {
            let status = Command::new("open")
                .arg(&app)
                .status()
                .context("Couldn't run open")?;
            if !status.success() {
                bail!("Couldn't open {}: {status}", app.display());
            }
        }
        AppLaunch::Exec(bin) => {
            let mut cmd = Command::new(&bin);
            cmd.stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            // SAFETY: after fork and before exec, only setsid, which is async-signal-safe, is called.
            unsafe {
                cmd.pre_exec(|| match libc::setsid() {
                    -1 => Err(std::io::Error::last_os_error()),
                    _ => Ok(()),
                });
            }
            // Not waited on: the app outlives this command and launchd adopts it.
            cmd.spawn()
                .with_context(|| format!("Couldn't start {}", bin.display()))?;
        }
        AppLaunch::Missing => {
            eprintln!(
                "Couldn't find mine-app. Build it with scripts/bundle-app.sh or run cargo install --path crates/mine-app"
            );
            std::process::exit(1);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn app_launch_prefers_bundle_then_sibling_then_path() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let bundles = [
            root.join("home/Applications/mine.app"),
            root.join("Applications/mine.app"),
        ];
        let exe_dir = root.join("bin");
        let sibling = exe_dir.join("mine-app");
        let on_path = root.join("path/mine-app");
        let launch = |path| app_launch(&bundles, Some(&exe_dir), path);

        // Nothing exists.
        assert_eq!(launch(None), AppLaunch::Missing);
        assert_eq!(app_launch(&bundles, None, None), AppLaunch::Missing);
        // Only on PATH.
        assert_eq!(
            launch(Some(on_path.clone())),
            AppLaunch::Exec(on_path.clone())
        );
        // Next to this executable beats PATH.
        fs::create_dir_all(&exe_dir).unwrap();
        fs::write(&sibling, "").unwrap();
        assert_eq!(
            launch(Some(on_path.clone())),
            AppLaunch::Exec(sibling.clone())
        );
        assert_eq!(app_launch(&bundles, None, None), AppLaunch::Missing);
        // Any bundle beats the sibling, and the earlier bundle wins.
        fs::create_dir_all(&bundles[1]).unwrap();
        assert_eq!(
            launch(Some(on_path.clone())),
            AppLaunch::Open(bundles[1].clone())
        );
        fs::create_dir_all(&bundles[0]).unwrap();
        assert_eq!(launch(Some(on_path)), AppLaunch::Open(bundles[0].clone()));
    }

    #[test]
    fn new_profile_and_account_give_the_same_spec() {
        let state = paths::State {
            root: PathBuf::from("/s"),
        };
        let (profiles, _) = Profiles::parse(Some("[profiles.team]\nkind = \"claude\"\n"), &state);
        let spec = |args: &[&str]| -> Result<NewSession> {
            let Some(Cmd::New(new)) = Cli::try_parse_from(args).unwrap().cmd else {
                panic!("not new: {args:?}");
            };
            new.spec(PathBuf::from("/p"), &profiles)
        };
        let team = spec(&["mine", "new", "x", "--profile", "team"]).unwrap();
        assert_eq!(
            spec(&["mine", "new", "x", "--account", "team"]).unwrap(),
            team
        );
        assert_eq!(
            (team.kind, team.account.as_deref(), team.name.as_str()),
            (Kind::Claude, Some("team"), "x")
        );
        // `--kind` still works, and has to agree with the profile.
        let old = spec(&["mine", "new", "x", "--kind", "claude", "--account", "team"]);
        assert_eq!(old.unwrap(), team);
        let err = |args: &[&str]| spec(args).unwrap_err().to_string();
        assert_eq!(
            err(&["mine", "new", "x", "--kind", "codex", "--profile", "team"]),
            "Profile team is a claude profile"
        );
        assert_eq!(
            err(&["mine", "new", "x", "--profile", "nope"]),
            "Unknown profile: nope"
        );
        // No profile: a shell, as before.
        let shell = spec(&["mine", "new", "x"]).unwrap();
        assert_eq!((shell.kind, shell.account), (Kind::Shell, None));
    }
}
