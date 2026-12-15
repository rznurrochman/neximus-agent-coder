//! One program in a pseudo-terminal (an agent's CLI, a Konsole tab, an SSH session): its process, the emulated
//! screen (alacritty_terminal) and what it is doing. A reader thread parses the output into the screen and tells the
//! UI thread to repaint, at most once a frame.
use crate::os::posix::libc;
use alacritty_terminal::event::{Event, EventListener, WindowSize};
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::{Config, Term};
use alacritty_terminal::vte::ansi::{Processor, StdSyncHandler};
use parking_lot::Mutex;
use portable_pty::{native_pty_system, Child, CommandBuilder, MasterPty, PtySize};
use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU16, AtomicU32, Ordering};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

/// Output within this window means the program is working.
const WORK_WINDOW_MS: i64 = 1500;
/// Output this soon after a keystroke is its echo, not work.
const ECHO_WINDOW_MS: i64 = 400;

pub fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Running,
    Stopping,
    Stopped,
    Exited,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Activity {
    Working,
    /// it worked since the last keystroke and is quiet now: your turn
    Waiting,
    Idle,
}

pub struct Size {
    pub cols: u16,
    pub rows: u16,
}

impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.rows as usize
    }
    fn screen_lines(&self) -> usize {
        self.rows as usize
    }
    fn columns(&self) -> usize {
        self.cols as usize
    }
}

/// Sends the terminal's answers (cursor position, colours, ...) back to the program, and keeps its title.
/// A writer that never blocks its caller: what is written is queued, and a thread of its own writes it to `inner`.
///
/// A program that does not read its input (a build that runs) lets the PTY's buffer fill up, and a write to it then
/// waits. Typed and pasted text is written by the window's thread, and the answers to the program's questions (cursor
/// position...) by the thread that reads its output: with a direct write, a large paste froze the window, and the two
/// threads could wait on each other for ever. The thread ends when the writer is dropped.
pub fn queued_writer(inner: Box<dyn Write + Send>) -> Box<dyn Write + Send> {
    struct Queue(std::sync::mpsc::Sender<Vec<u8>>);
    impl Write for Queue {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.send(buf.to_vec()).map_err(|_| std::io::Error::from(std::io::ErrorKind::BrokenPipe))?;
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let (tx, rx) = std::sync::mpsc::channel::<Vec<u8>>();
    let mut inner = inner;
    let started = std::thread::Builder::new().name("pty-input".into()).spawn(move || {
        while let Ok(data) = rx.recv() {
            if inner.write_all(&data).is_err() || inner.flush().is_err() {
                break;
            }
        }
    });
    match started {
        Ok(_) => Box::new(Queue(tx)),
        // no thread could be started: nothing can be written (the session shows as it is)
        Err(_) => Box::new(std::io::sink()),
    }
}

#[derive(Clone)]
pub struct Listener {
    writer: Arc<Mutex<Option<Box<dyn Write + Send>>>>,
    /// while old output is replayed, its questions (cursor position, colours...) must not be answered again
    mute: Arc<AtomicBool>,
    pub title: Arc<Mutex<String>>,
    size: Arc<(AtomicU16, AtomicU16, AtomicU16, AtomicU16)>,
}

impl EventListener for Listener {
    fn send_event(&self, event: Event) {
        match event {
            Event::PtyWrite(text) => {
                if self.mute.load(Ordering::Relaxed) {
                    return;
                }
                if let Some(w) = self.writer.lock().as_mut() {
                    let _ = w.write_all(text.as_bytes());
                    let _ = w.flush();
                }
            }
            Event::Title(t) => *self.title.lock() = t,
            Event::ResetTitle => self.title.lock().clear(),
            Event::TextAreaSizeRequest(format) => {
                if self.mute.load(Ordering::Relaxed) {
                    return;
                }
                let (c, r, w, h) = (&self.size.0, &self.size.1, &self.size.2, &self.size.3);
                let size = WindowSize {
                    num_cols: c.load(Ordering::Relaxed),
                    num_lines: r.load(Ordering::Relaxed),
                    cell_width: w.load(Ordering::Relaxed),
                    cell_height: h.load(Ordering::Relaxed),
                };
                let reply = format(size);
                if let Some(wr) = self.writer.lock().as_mut() {
                    let _ = wr.write_all(reply.as_bytes());
                }
            }
            Event::ClipboardStore(_, text) => {
                crate::rt::post(move || crate::ui::clipboard_set(&text));
            }
            _ => {}
        }
    }
}

pub struct Launch {
    pub program: String,
    pub args: Vec<String>,
    pub cwd: String,
    pub env: Vec<(String, String)>,
    /// written to the screen before the program's output (a dim Neximus note)
    pub banner: String,
}

/// The output of a session as the program wrote it (for terminals in a browser, which draw it themselves): the last
/// `RAW_KEEP` bytes for a terminal that opens later, and the terminals open now.
#[derive(Default)]
pub struct RawTap {
    buf: std::collections::VecDeque<u8>,
    subs: Vec<(u64, tokio::sync::mpsc::UnboundedSender<Vec<u8>>)>,
    next: u64,
}

const RAW_KEEP: usize = 512 * 1024;

impl RawTap {
    fn push(&mut self, bytes: &[u8]) {
        self.buf.extend(bytes);
        if self.buf.len() > RAW_KEEP {
            let cut = self.buf.len() - RAW_KEEP;
            self.buf.drain(..cut);
        }
        if !self.subs.is_empty() {
            self.subs.retain(|(_, tx)| tx.send(bytes.to_vec()).is_ok());
        }
    }
}

pub struct Session {
    /// the output as written, for the web
    raw: Mutex<RawTap>,
    pub term: Arc<FairMutex<Term<Listener>>>,
    listener: Listener,
    master: Mutex<Option<Box<dyn MasterPty + Send>>>,
    child: Mutex<Option<Box<dyn Child + Send + Sync>>>,
    pid: AtomicU32,
    /// held by the terminal daemon (outlives the app): its client and the session's id there
    remote: Option<(Arc<super::daemon::Client>, String)>,
    /// the parser of the output that arrives from the daemon
    parser: Mutex<Processor<StdSyncHandler>>,
    /// an asciicast v2 recording of the output (agents' sessions), and when it started
    recorder: Mutex<Option<(crate::os::fs::File, std::time::Instant)>>,
    pub command: String,
    pub started_at: i64,
    state: Mutex<State>,
    pub exit_code: Mutex<Option<i32>>,
    stop_requested: AtomicBool,
    last_input: AtomicI64,
    last_work: AtomicI64,
    worked_since_input: AtomicBool,
    /// a repaint is already queued for the UI thread
    dirty: Arc<AtomicBool>,
    /// what the UI does when the screen changed or the state changed (set by the owner)
    on_change: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
}

impl Session {
    pub fn spawn(launch: Launch, cols: u16, rows: u16) -> Result<Arc<Session>, String> {
        // (the Android app: every terminal is a session of the server's daemon, never a shell of the phone)
        if crate::os::link::get().is_some() {
            if !super::remote::available() {
                return Err("The terminals of the server cannot be reached right now.".into());
            }
            static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let id = format!("phone:{}-{}", crate::history::now_ms_for_ids(), N.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
            return super::remote::spawn(&id, &launch, cols, rows, serde_json::json!({ "transient": true }));
        }
        let pty = native_pty_system();
        let pair = pty
            .openpty(PtySize { rows, cols, pixel_width: 0, pixel_height: 0 })
            .map_err(|e| format!("could not open a terminal: {e}"))?;
        let mut cmd = CommandBuilder::new(&launch.program);
        cmd.args(&launch.args);
        cmd.cwd(&launch.cwd);
        cmd.env("TERM", "xterm-256color");
        cmd.env("COLORTERM", "truecolor");
        for (k, v) in &launch.env {
            cmd.env(k, v);
        }
        let child = pair.slave.spawn_command(cmd).map_err(|e| format!("could not start {}: {e}", launch.program))?;
        drop(pair.slave);
        let pid = child.process_id();
        let mut reader = pair.master.try_clone_reader().map_err(|e| e.to_string())?;
        let writer = pair.master.take_writer().map_err(|e| e.to_string())?;

        let listener = Listener {
            writer: Arc::new(Mutex::new(Some(queued_writer(writer)))),
            title: Arc::new(Mutex::new(String::new())),
            mute: Arc::new(AtomicBool::new(false)),
            size: Arc::new((AtomicU16::new(cols), AtomicU16::new(rows), AtomicU16::new(8), AtomicU16::new(16))),
        };
        let config = Config { scrolling_history: 10_000, ..Config::default() };
        let term = Arc::new(FairMutex::new(Term::new(config, &Size { cols, rows }, listener.clone())));
        let command = std::iter::once(launch.program.clone()).chain(launch.args.iter().cloned()).collect::<Vec<_>>().join(" ");
        let now = now_ms();
        let session = Arc::new(Session {
            raw: Mutex::new(RawTap::default()),
            term: term.clone(),
            listener,
            master: Mutex::new(Some(pair.master)),
            child: Mutex::new(Some(child)),
            pid: AtomicU32::new(pid.unwrap_or(0)),
            remote: None,
            parser: Mutex::new(Processor::new()),
            recorder: Mutex::new(None),
            command,
            started_at: now,
            state: Mutex::new(State::Running),
            exit_code: Mutex::new(None),
            stop_requested: AtomicBool::new(false),
            last_input: AtomicI64::new(0),
            last_work: AtomicI64::new(now),
            worked_since_input: AtomicBool::new(true),
            dirty: Arc::new(AtomicBool::new(false)),
            on_change: Mutex::new(None),
        });
        if !launch.banner.is_empty() {
            session.feed(launch.banner.as_bytes());
        }

        // the reader: output into the screen, then one repaint per frame at most
        let s = session.clone();
        std::thread::Builder::new()
            .name("pty-reader".into())
            .spawn(move || {
                let mut parser: Processor<StdSyncHandler> = Processor::new();
                let mut buf = vec![0u8; 64 * 1024];
                loop {
                    match reader.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            super::trace::output();
                            let t = now_ms();
                            if t - s.last_input.load(Ordering::Relaxed) > ECHO_WINDOW_MS {
                                s.last_work.store(t, Ordering::Relaxed);
                                s.worked_since_input.store(true, Ordering::Relaxed);
                            }
                            {
                                let mut term = s.term.lock();
                                parser.advance(&mut *term, &buf[..n]);
                            }
                            s.raw.lock().push(&buf[..n]);
                            s.record(&buf[..n]);
                            s.changed();
                        }
                    }
                }
                s.finished();
            })
            .map_err(|e| e.to_string())?;
        // Windows: the output of a ConPTY ends when the console is closed, not when its program ends; once the
        // program is gone, closing it (the master) lets the reader see the end, as on Linux
        #[cfg(windows)]
        {
            let weak = Arc::downgrade(&session);
            std::thread::Builder::new()
                .name("pty-exit".into())
                .spawn(move || loop {
                    std::thread::sleep(std::time::Duration::from_millis(200));
                    let Some(s) = weak.upgrade() else { break };
                    let gone = s.child.lock().as_mut().map(|c| matches!(c.try_wait(), Ok(Some(_)))).unwrap_or(true);
                    if gone {
                        s.master.lock().take();
                        break;
                    }
                })
                .map_err(|e| e.to_string())?;
        }
        Ok(session)
    }

    /// A session held by the terminal daemon: its screen lives here, its program there.
    pub fn remote(client: Arc<super::daemon::Client>, id: &str, command: String, cols: u16, rows: u16, started_at: i64) -> Arc<Session> {
        struct RemoteWriter(Arc<super::daemon::Client>, String);
        impl Write for RemoteWriter {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                if self.0.send(super::daemon::INPUT, &super::daemon::with_id(&self.1, buf)) {
                    Ok(buf.len())
                } else {
                    Err(std::io::Error::new(std::io::ErrorKind::BrokenPipe, "terminal daemon gone"))
                }
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let listener = Listener {
            writer: Arc::new(Mutex::new(Some(Box::new(RemoteWriter(client.clone(), id.to_string())) as Box<dyn Write + Send>))),
            title: Arc::new(Mutex::new(String::new())),
            mute: Arc::new(AtomicBool::new(false)),
            size: Arc::new((AtomicU16::new(cols), AtomicU16::new(rows), AtomicU16::new(8), AtomicU16::new(16))),
        };
        let config = Config { scrolling_history: 10_000, ..Config::default() };
        let term = Arc::new(FairMutex::new(Term::new(config, &Size { cols, rows }, listener.clone())));
        Arc::new(Session {
            raw: Mutex::new(RawTap::default()),
            term,
            listener,
            master: Mutex::new(None),
            child: Mutex::new(None),
            pid: AtomicU32::new(0),
            remote: Some((client, id.to_string())),
            parser: Mutex::new(Processor::new()),
            recorder: Mutex::new(None),
            command,
            started_at,
            state: Mutex::new(State::Running),
            exit_code: Mutex::new(None),
            stop_requested: AtomicBool::new(false),
            last_input: AtomicI64::new(0),
            last_work: AtomicI64::new(now_ms()),
            worked_since_input: AtomicBool::new(true),
            dirty: Arc::new(AtomicBool::new(false)),
            on_change: Mutex::new(None),
        })
    }

    pub fn pid(&self) -> Option<u32> {
        Some(self.pid.load(Ordering::Relaxed)).filter(|p| *p != 0)
    }

    pub fn set_pid(&self, pid: u32) {
        self.pid.store(pid, Ordering::Relaxed);
    }

    pub fn is_remote(&self) -> bool {
        self.remote.is_some()
    }

    /// Output from the daemon. `replay`: what it printed before the app connected (not new work).
    pub fn on_output(&self, bytes: &[u8], replay: bool) {
        super::trace::output();
        if !replay {
            let t = now_ms();
            if t - self.last_input.load(Ordering::Relaxed) > ECHO_WINDOW_MS {
                self.last_work.store(t, Ordering::Relaxed);
                self.worked_since_input.store(true, Ordering::Relaxed);
            }
        }
        {
            let mut parser = self.parser.lock();
            let mut term = self.term.lock();
            if replay {
                parser.advance(&mut *term, b"\x1bc"); // a fresh screen for what the daemon kept
                self.listener.mute.store(true, Ordering::Relaxed);
            }
            parser.advance(&mut *term, bytes);
            self.listener.mute.store(false, Ordering::Relaxed);
        }
        {
            let mut raw = self.raw.lock();
            if replay {
                // what the daemon kept: the start of what the browser shows again
                raw.buf.clear();
            }
            raw.push(bytes);
        }
        if !replay {
            self.record(bytes);
        }
        self.changed();
    }

    /// For a terminal in a browser: what the session printed so far (its last 512 KB, starting at a whole character)
    /// and what it prints from now on. `untap` with the id when the terminal closes.
    pub fn tap(&self) -> (u64, String, tokio::sync::mpsc::UnboundedReceiver<Vec<u8>>) {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let mut raw = self.raw.lock();
        let (a, b) = raw.buf.as_slices();
        let mut bytes = Vec::with_capacity(a.len() + b.len());
        bytes.extend_from_slice(a);
        bytes.extend_from_slice(b);
        // (the cut of the buffer may have split a character: start at the next whole one)
        let start = bytes.iter().position(|c| (*c as i8) >= -0x40).unwrap_or(bytes.len());
        let text = String::from_utf8_lossy(&bytes[start..]).into_owned();
        raw.next += 1;
        let id = raw.next;
        raw.subs.push((id, tx));
        (id, text, rx)
    }

    pub fn untap(&self, id: u64) {
        self.raw.lock().subs.retain(|(i, _)| *i != id);
    }

    /// Records the output from now on into `path` (asciicast v2: a header line, then [seconds, "o", text] lines).
    pub fn start_recording(&self, path: &std::path::Path, title: &str) {
        let Some(dir) = path.parent() else { return };
        let _ = crate::os::fs::create_dir_all(dir);
        let Ok(mut f) = crate::os::fs::File::create(path) else { return };
        let (cols, rows) = (self.listener.size.0.load(Ordering::Relaxed), self.listener.size.1.load(Ordering::Relaxed));
        let header = serde_json::json!({"version": 2, "width": cols, "height": rows, "timestamp": now_ms() / 1000, "title": title, "env": {"TERM": "xterm-256color"}});
        let _ = f.write_all(format!("{header}\n").as_bytes());
        *self.recorder.lock() = Some((f, std::time::Instant::now()));
    }

    fn record(&self, bytes: &[u8]) {
        if let Some((f, start)) = self.recorder.lock().as_mut() {
            // one write per line: `writeln!(file, "{json}")` made a write call for every fragment the JSON is
            // printed in (two for each escaped ESC, CR or LF), thousands per chunk of output
            let line = format!("{}\n", serde_json::json!([start.elapsed().as_secs_f64(), "o", String::from_utf8_lossy(bytes)]));
            let _ = f.write_all(line.as_bytes());
        }
    }

    /// A terminal with no program: a replay shows a recording in it.
    pub fn viewer(cols: u16, rows: u16) -> Arc<Session> {
        let listener = Listener {
            writer: Arc::new(Mutex::new(None)),
            title: Arc::new(Mutex::new(String::new())),
            mute: Arc::new(AtomicBool::new(false)),
            size: Arc::new((AtomicU16::new(cols), AtomicU16::new(rows), AtomicU16::new(8), AtomicU16::new(16))),
        };
        let config = Config { scrolling_history: 10_000, ..Config::default() };
        let term = Arc::new(FairMutex::new(Term::new(config, &Size { cols, rows }, listener.clone())));
        Arc::new(Session {
            raw: Mutex::new(RawTap::default()),
            term,
            listener,
            master: Mutex::new(None),
            child: Mutex::new(None),
            pid: AtomicU32::new(0),
            remote: None,
            parser: Mutex::new(Processor::new()),
            recorder: Mutex::new(None),
            command: String::new(),
            started_at: now_ms(),
            state: Mutex::new(State::Stopped),
            exit_code: Mutex::new(None),
            stop_requested: AtomicBool::new(false),
            last_input: AtomicI64::new(0),
            last_work: AtomicI64::new(0),
            worked_since_input: AtomicBool::new(false),
            dirty: Arc::new(AtomicBool::new(false)),
            on_change: Mutex::new(None),
        })
    }

    /// Feeds recorded output to a viewer (and repaints).
    pub fn play(&self, bytes: &[u8]) {
        {
            let mut parser = self.parser.lock();
            let mut term = self.term.lock();
            parser.advance(&mut *term, bytes);
        }
        self.changed();
    }

    /// The program ended (daemon session).
    pub fn on_exit(&self, code: i32) {
        if !self.is_live() {
            return;
        }
        *self.exit_code.lock() = Some(code);
        let stopped = self.stop_requested.load(Ordering::Relaxed);
        *self.state.lock() = if stopped { State::Stopped } else { State::Exited };
        let reason = if stopped { "stopped from Neximus".to_string() } else { format!("exited with code {code}") };
        self.feed(format!("\r\n\x1b[90m[neximus] process {reason}\x1b[0m\r\n").as_bytes());
        self.changed();
    }

    /// Writes text to the screen as if the program printed it (notes of Neximus).
    pub fn feed(&self, bytes: &[u8]) {
        self.raw.lock().push(bytes);
        let mut parser: Processor<StdSyncHandler> = Processor::new();
        let mut term = self.term.lock();
        parser.advance(&mut *term, bytes);
    }

    fn finished(&self) {
        let code = self.child.lock().as_mut().and_then(|c| c.wait().ok()).map(|s| s.exit_code() as i32);
        *self.exit_code.lock() = code;
        let stopped = self.stop_requested.load(Ordering::Relaxed);
        *self.state.lock() = if stopped { State::Stopped } else { State::Exited };
        let reason = if stopped { "stopped from Neximus".to_string() } else { format!("exited with code {}", code.unwrap_or(-1)) };
        self.feed(format!("\r\n\x1b[90m[neximus] process {reason}\x1b[0m\r\n").as_bytes());
        *self.listener.writer.lock() = None;
        self.changed();
    }

    /// Queues one repaint of whoever shows this session.
    fn changed(&self) {
        if self.dirty.swap(true, Ordering::AcqRel) {
            return;
        }
        let cb = self.on_change.lock().clone();
        let dirty = self.dirty.clone();
        crate::rt::post(move || {
            super::trace::ui();
            dirty.store(false, Ordering::Release);
            if let Some(cb) = cb {
                cb();
            }
        });
    }

    pub fn set_on_change(&self, f: impl Fn() + Send + Sync + 'static) {
        *self.on_change.lock() = Some(Arc::new(f));
    }

    pub fn state(&self) -> State {
        *self.state.lock()
    }

    pub fn is_live(&self) -> bool {
        matches!(self.state(), State::Running | State::Stopping)
    }

    pub fn activity(&self) -> Option<Activity> {
        if self.state() != State::Running {
            return None;
        }
        let since = now_ms() - self.last_work.load(Ordering::Relaxed);
        Some(if since < WORK_WINDOW_MS {
            Activity::Working
        } else if self.worked_since_input.load(Ordering::Relaxed) {
            Activity::Waiting
        } else {
            Activity::Idle
        })
    }

    pub fn title(&self) -> String {
        self.listener.title.lock().clone()
    }

    /// Keystrokes and pasted text. Focus reports (ESC [ I / ESC [ O) are not keystrokes.
    pub fn write(&self, data: &[u8]) {
        if data != b"\x1b[I" && data != b"\x1b[O" {
            self.last_input.store(now_ms(), Ordering::Relaxed);
            self.worked_since_input.store(false, Ordering::Relaxed);
        }
        if let Some(w) = self.listener.writer.lock().as_mut() {
            let _ = w.write_all(data);
            let _ = w.flush();
        }
    }

    pub fn resize(&self, cols: u16, rows: u16, cell_w: u16, cell_h: u16) {
        if !(10..=500).contains(&cols) || !(4..=300).contains(&rows) {
            return;
        }
        {
            let size = &self.listener.size;
            size.0.store(cols, Ordering::Relaxed);
            size.1.store(rows, Ordering::Relaxed);
            size.2.store(cell_w, Ordering::Relaxed);
            size.3.store(cell_h, Ordering::Relaxed);
        }
        self.term.lock().resize(Size { cols, rows });
        if let Some((client, id)) = &self.remote {
            client.send(super::daemon::RESIZE, serde_json::json!({"id": id, "cols": cols, "rows": rows, "cw": cell_w, "ch": cell_h}).to_string().as_bytes());
        }
        if let Some(m) = self.master.lock().as_ref() {
            let _ = m.resize(PtySize { rows, cols, pixel_width: cols * cell_w, pixel_height: rows * cell_h });
        }
    }

    /// Ends the program: a hang-up to its process group, as when a terminal window closes, then a kill.
    pub fn stop(self: &Arc<Self>) {
        if !self.is_live() {
            return;
        }
        self.stop_requested.store(true, Ordering::Relaxed);
        *self.state.lock() = State::Stopping;
        if let Some((client, id)) = &self.remote {
            client.send(super::daemon::STOP, id.as_bytes());
            self.changed();
            return;
        }
        if let Some(pid) = self.pid() {
            unsafe {
                crate::os::kill(-(pid as i32), libc::SIGHUP);
                crate::os::kill(pid as i32, libc::SIGHUP);
            }
        }
        let s = self.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(1500));
            if s.is_live() {
                if let Some(c) = s.child.lock().as_mut() {
                    let _ = c.kill();
                }
            }
        });
        self.changed();
    }

    /// The visible screen and its scrollback as plain text (the last `max` lines), long lines joined again.
    pub fn text(&self, max: usize) -> String {
        use alacritty_terminal::index::{Column, Line, Point};
        let term = self.term.lock();
        let grid = term.grid();
        let top = -(grid.history_size() as i32);
        let bottom = grid.screen_lines() as i32 - 1;
        let start = (bottom - max as i32 + 1).max(top);
        let mut out: Vec<String> = Vec::new();
        for line in start..=bottom {
            let row = &grid[Line(line)];
            let mut s = String::new();
            for col in 0..grid.columns() {
                let cell = &row[Column(col)];
                if cell.flags.contains(alacritty_terminal::term::cell::Flags::WIDE_CHAR_SPACER) {
                    continue;
                }
                s.push(cell.c);
            }
            let wrapped = line > start && grid[Line(line - 1)][Column(grid.columns() - 1)].flags.contains(alacritty_terminal::term::cell::Flags::WRAPLINE);
            if wrapped {
                if let Some(last) = out.last_mut() {
                    last.push_str(&s);
                    continue;
                }
            }
            out.push(s);
        }
        let _ = Point::new(Line(0), Column(0));
        out.iter().map(|l| l.trim_end()).collect::<Vec<_>>().join("\n").trim_end().to_string()
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if let Some(c) = self.child.lock().as_mut() {
            let _ = c.kill();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn wait(secs: u64, f: impl Fn() -> bool) -> bool {
        let t = Instant::now();
        while t.elapsed() < Duration::from_secs(secs) {
            if f() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        f()
    }

    /// An agent's terminal: a program starts in its folder, takes typed input, shows its output, and stops.
    #[test]
    #[cfg(unix)]
    fn pty_session_runs_types_and_stops() {
        let dir = std::env::temp_dir();
        let launch = Launch {
            program: "sh".into(),
            args: vec![],
            cwd: dir.to_string_lossy().into(),
            env: vec![("NX_AUDIT".into(), "ok".into())],
            banner: String::new(),
        };
        let s = Session::spawn(launch, 80, 24).expect("spawn sh");
        assert!(s.is_live());
        s.write(b"echo nx-$((6*7))-$NX_AUDIT; pwd\n");
        assert!(wait(10, || s.text(50).contains("nx-42-ok")), "output: {}", s.text(50));
        assert!(s.text(50).contains(&*dir.to_string_lossy().trim_end_matches('/').to_string()));
        s.stop();
        assert!(wait(10, || !s.is_live()), "still live: {:?}", s.state());
    }

    /// The same on Windows: PowerShell in a ConPTY, in the app's process.
    #[test]
    #[cfg(windows)]
    fn pty_session_runs_powershell() {
        let dir = std::env::temp_dir();
        let launch = Launch {
            program: crate::agents::which("powershell").expect("powershell.exe on PATH"),
            args: vec!["-NoLogo".into(), "-NoProfile".into()],
            cwd: dir.to_string_lossy().into(),
            env: vec![("NX_AUDIT".into(), "ok".into())],
            banner: String::new(),
        };
        let s = Session::spawn(launch, 120, 30).expect("spawn powershell");
        assert!(s.is_live());
        assert!(wait(30, || s.text(50).contains("PS ")), "no prompt: {}", s.text(50));
        s.write(b"Write-Output \"nx-$(6*7)-$env:NX_AUDIT\"\r");
        assert!(wait(30, || s.text(50).contains("nx-42-ok")), "output: {}", s.text(50));
        s.stop();
        assert!(wait(15, || !s.is_live()), "still live: {:?}", s.state());
    }
}
