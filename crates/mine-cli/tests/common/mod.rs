//! The daemon test harness shared by `tests/daemon.rs` and `tests/chat.rs`. Starts the daemon and holder processes with the real binary.
//!
//! Every `mine` command runs in a temporary project directory with a `.git` folder, with a separate short `/tmp` state directory
//! (`MINE_STATE_DIR`), a temporary `HOME` (so the real `~/.claude` is never linked or read), `SHELL=/bin/sh` and a no-op `MINE_NOTIFY`.
//! The test process's own environment is left untouched.

// Each test crate uses a part of it.
#![allow(dead_code)]

use std::ffi::OsString;
use std::fs::{self, File, TryLockError};
use std::io::{BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use mine_core::project::project_key;
use mine_core::proto::{FromDaemon, HoldIn, ToDaemon, VERSION, read_msg, write_msg};
use mine_core::session::session_id;

/// Maximum time for socket reads and waiting on conditions. Generous so that it holds up even when many tests run together and slow things down.
pub const WAIT: Duration = Duration::from_secs(10);

/// The project directory and state directory one test uses. When dropped, it cleans up the daemon and holder processes.
pub struct St {
    pub root: PathBuf,
    pub project: PathBuf,
    /// The `HOME` every command gets: an empty directory unless a test fills it.
    pub home: PathBuf,
    /// If set, it's prepended to `PATH` (a fake `claude`, etc.).
    pub path_front: Option<PathBuf>,
    /// Environment variables to add to the `mine` command (and the daemon it starts). Overrides the earlier defaults (`SHELL`, etc.).
    pub env: Vec<(&'static str, OsString)>,
    _state: tempfile::TempDir,
    _project: tempfile::TempDir,
}

pub fn tmp() -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix("m")
        .tempdir_in("/tmp")
        .unwrap()
}

pub fn state() -> St {
    let state = tmp();
    let project = tmp();
    fs::create_dir(project.path().join(".git")).unwrap();
    let home = state.path().join("h");
    fs::create_dir(&home).unwrap();
    St {
        root: state.path().join("s"),
        project: project.path().canonicalize().unwrap(),
        home,
        path_front: None,
        env: Vec::new(),
        _state: state,
        _project: project,
    }
}

pub fn state_with_path(dir: &Path) -> St {
    let mut st = state();
    st.path_front = Some(dir.to_path_buf());
    st
}

impl St {
    pub fn sock(&self) -> PathBuf {
        self.root.join("daemon.sock")
    }

    pub fn id(&self, name: &str) -> String {
        session_id(&project_key(&self.project), name)
    }

    pub fn command(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_mine"));
        cmd.args(args)
            .current_dir(&self.project)
            .env("MINE_STATE_DIR", &self.root)
            .env("HOME", &self.home)
            .env("SHELL", "/bin/sh")
            // Never pop real notifications on the user's screen. A test that checks them sets its own fake.
            .env("MINE_NOTIFY", "/usr/bin/true");
        if let Some(front) = &self.path_front {
            let path = std::env::var_os("PATH").unwrap_or_default();
            let mut joined = front.clone().into_os_string();
            joined.push(":");
            joined.push(path);
            cmd.env("PATH", joined);
        }
        for (key, value) in &self.env {
            cmd.env(key, value);
        }
        cmd
    }
}

impl Drop for St {
    fn drop(&mut self) {
        // Kill the daemon first so it doesn't reattach to the holder processes.
        if let Some(pid) = daemon_pid(self) {
            // SAFETY: kill takes only integer arguments. The pid was read from the pid file locked by the daemon this test started.
            unsafe { libc::kill(pid, libc::SIGKILL) };
            let deadline = Instant::now() + WAIT;
            while UnixStream::connect(self.sock()).is_ok() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        let socks: Vec<PathBuf> = fs::read_dir(self.root.join("run"))
            .map(|entries| entries.filter_map(|e| e.ok().map(|e| e.path())).collect())
            .unwrap_or_default();
        for sock in &socks {
            kill_holder(sock);
        }
    }
}

/// Sends `Kill` to the holder process, then reads and discards the replay until it ends (up to `WAIT`).
pub fn kill_holder(sock: &Path) {
    let Ok(stream) = UnixStream::connect(sock) else {
        return;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_millis(50)));
    let _ = write_msg(&mut &stream, &HoldIn::Kill);
    let mut sink = vec![0u8; 64 * 1024];
    let deadline = Instant::now() + WAIT;
    while Instant::now() < deadline && sock.exists() {
        if let Ok(0) = (&stream).read(&mut sink) {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

/// pid of the live daemon. The daemon keeps the pid file locked, so if it can be locked, there is no daemon.
pub fn daemon_pid(st: &St) -> Option<i32> {
    let path = st.root.join("daemon.pid");
    let file = File::open(&path).ok()?;
    match file.try_lock() {
        Err(TryLockError::WouldBlock) => fs::read_to_string(&path).ok()?.trim().parse().ok(),
        _ => None,
    }
}

/// Runs `mine` and checks that it succeeded.
pub fn mine(st: &St, args: &[&str]) -> Output {
    let out = mine_raw(st, args);
    assert!(
        out.status.success(),
        "mine {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    out
}

pub fn mine_raw(st: &St, args: &[&str]) -> Output {
    st.command(args)
        .stdin(Stdio::null())
        .output()
        .expect("couldn't run mine")
}

pub fn mine_stdin(st: &St, args: &[&str], input: &str) -> Output {
    let mut child = st
        .command(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "mine {args:?} failed");
    out
}

pub fn ls(st: &St) -> Vec<Vec<String>> {
    let out = mine(st, &["ls"]);
    String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .map(|line| line.split('\t').map(str::to_owned).collect())
        .collect()
}

pub fn session_dir(st: &St, name: &str) -> String {
    st.root
        .join("sessions")
        .join(st.id(name))
        .to_string_lossy()
        .into_owned()
}

/// SIGKILLs the daemon via the pid file and waits until the socket no longer accepts connections.
pub fn kill_daemon(st: &St) {
    let pid = daemon_pid(st).expect("the daemon isn't running");
    // SAFETY: kill takes only integer arguments. The pid was read from the pid file that this test's daemon keeps locked.
    assert_eq!(unsafe { libc::kill(pid, libc::SIGKILL) }, 0);
    wait_until(|| UnixStream::connect(st.sock()).is_err());
}

/// Waits up to `WAIT` for the condition to become true.
pub fn wait_until(mut cond: impl FnMut() -> bool) {
    let deadline = Instant::now() + WAIT;
    while !cond() {
        assert!(
            Instant::now() < deadline,
            "the condition didn't become true within {WAIT:?}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A small socket client that imitates `Conn`.
pub struct Client {
    pub reader: BufReader<UnixStream>,
    pub writer: UnixStream,
    pub key: String,
    pub attached: Option<String>,
}

/// Attaches to an already running daemon without saying Hello.
pub fn connect(st: &St) -> Client {
    let stream = UnixStream::connect(st.sock()).expect("couldn't connect to the daemon");
    Client {
        writer: stream.try_clone().unwrap(),
        reader: BufReader::new(stream),
        key: project_key(&st.project),
        attached: None,
    }
}

/// Attaches to an already running daemon, exchanges Hello, and takes the profile list that follows it.
pub fn client(st: &St) -> Client {
    let mut c = connect(st);
    c.send(&ToDaemon::Hello { version: VERSION });
    assert!(matches!(c.recv(), Some(FromDaemon::Hello { version, .. }) if version == VERSION));
    assert!(matches!(c.recv(), Some(FromDaemon::Profiles { .. })));
    c
}

impl Client {
    pub fn send(&mut self, msg: &ToDaemon) {
        write_msg(&mut self.writer, msg).unwrap();
    }

    /// The next message. `None` if the connection has ended. Panics if none arrives within `WAIT`.
    pub fn recv(&mut self) -> Option<FromDaemon> {
        self.reader.get_ref().set_read_timeout(Some(WAIT)).unwrap();
        read_msg(&mut self.reader).expect("couldn't read a message in time")
    }

    /// Attaches at size 80x24 and returns the snapshot as text.
    pub fn attach(&mut self, name: &str) -> String {
        self.attach_sized(name, 80, 24)
    }

    pub fn attach_sized(&mut self, name: &str, cols: u16, rows: u16) -> String {
        let id = session_id(&self.key, name);
        self.send(&ToDaemon::Attach {
            id: id.clone(),
            cols,
            rows,
        });
        self.attached = Some(id.clone());
        loop {
            match self.recv().expect("the connection dropped") {
                FromDaemon::Snapshot { id: got, data } if got == id => {
                    return String::from_utf8_lossy(&data).into_owned();
                }
                FromDaemon::Error { message } => panic!("couldn't attach: {message}"),
                _ => {}
            }
        }
    }

    pub fn input(&mut self, text: &str) {
        let id = self.attached.clone().expect("no attached session");
        self.send(&ToDaemon::Input {
            id,
            data: text.as_bytes().to_vec(),
        });
    }

    /// Reads up to `WAIT` until `needle` appears in the attached session's output.
    pub fn wait_output(&mut self, needle: &str) {
        self.read_output(
            |seen| String::from_utf8_lossy(seen).contains(needle),
            needle,
            false,
        );
    }

    /// Reads up to `WAIT` until the attached session's output exceeds `n` bytes or the daemon drops this lagging client.
    pub fn wait_bytes_or_drop(&mut self, n: usize) {
        self.read_output(|seen| seen.len() > n, &format!("{n} bytes"), true);
    }

    pub fn read_output(&mut self, mut done: impl FnMut(&[u8]) -> bool, what: &str, eof_ok: bool) {
        let id = self.attached.clone().expect("no attached session");
        let deadline = Instant::now() + WAIT;
        let mut seen = Vec::new();
        loop {
            let left = deadline
                .checked_duration_since(Instant::now())
                .unwrap_or_else(|| {
                    panic!(
                        "{what} not in the output: {:?}",
                        String::from_utf8_lossy(&seen)
                    )
                });
            self.reader.get_ref().set_read_timeout(Some(left)).unwrap();
            match read_msg::<_, FromDaemon>(&mut self.reader) {
                Ok(Some(FromDaemon::Output { id: got, data })) if got == id => {
                    seen.extend(data);
                    if done(&seen) {
                        return;
                    }
                }
                Ok(Some(_)) => {}
                Ok(None) if eof_ok => return,
                Ok(None) => panic!("the connection dropped"),
                Err(e) => panic!(
                    "{what} not in the output ({e}): {:?}",
                    String::from_utf8_lossy(&seen)
                ),
            }
        }
    }
}
