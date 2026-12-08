//! The ONLY file of the Remote Access menu that uses the VNC client of the Virtual machines menu
//! (src/vms/rfb.rs, src/vms/display.rs, declared in src/views/vms.rs as `vmcore`). A change of that API is a fix
//! here only.
//!
//! What the menu gets: a connection (`Conn`, over TCP to the address the route gave), a screen (`View`, on a Raven
//! `Custom` widget) with fit / 1:1, view-only, Ctrl+Alt+Del, the clipboard, quality presets (encodings, depth,
//! compression, JPEG quality), latency, screenshot, record, pop-out and full screen.
use crate::views::vms::vmcore::display::{self, ConnState, Stream, Vnc, VncOptions, VncView};
use crate::views::vms::vmcore::rfb;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

/// Quality presets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Quality {
    /// fast network: raw first, full colour, no lossy compression
    Lan,
    /// Tight with good JPEG, ZRLE
    Broadband,
    /// Tight with strong JPEG and zlib 9, 16-bit colour
    Slow,
}

impl Quality {
    pub const ALL: [Quality; 3] = [Quality::Lan, Quality::Broadband, Quality::Slow];
    pub fn key(self) -> &'static str {
        match self {
            Quality::Lan => "lan",
            Quality::Broadband => "broadband",
            Quality::Slow => "slow",
        }
    }
    pub fn from_key(k: &str) -> Quality {
        match k {
            "lan" => Quality::Lan,
            "slow" => Quality::Slow,
            _ => Quality::Broadband,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Quality::Lan => "LAN (best picture)",
            Quality::Broadband => "Broadband",
            Quality::Slow => "Slow link (most compression)",
        }
    }
    /// Picture encodings, best first.
    pub fn encodings(self) -> Vec<i32> {
        match self {
            Quality::Lan => vec![rfb::ENC_RAW, rfb::ENC_COPYRECT, rfb::ENC_ZRLE, rfb::ENC_TIGHT],
            Quality::Broadband => vec![rfb::ENC_TIGHT, rfb::ENC_ZRLE, rfb::ENC_COPYRECT, rfb::ENC_RAW],
            Quality::Slow => vec![rfb::ENC_TIGHT, rfb::ENC_ZRLE, rfb::ENC_COPYRECT],
        }
    }
    pub fn depth(self) -> u8 {
        match self {
            Quality::Slow => 16,
            _ => 24,
        }
    }
    /// (zlib level, JPEG quality)
    pub fn compression(self) -> (Option<u8>, Option<u8>) {
        match self {
            Quality::Lan => (Some(1), None),
            Quality::Broadband => (Some(6), Some(8)),
            Quality::Slow => (Some(9), Some(4)),
        }
    }
}

/// How a session starts.
#[derive(Clone, Debug)]
pub struct Settings {
    pub quality: Quality,
    pub view_only: bool,
    pub fit: bool,
    pub username: Option<String>,
    pub password: Option<String>,
    pub clipboard: bool,
}

pub fn options(s: &Settings) -> VncOptions {
    let (compress, quality) = s.quality.compression();
    VncOptions {
        view_only: s.view_only,
        fit: s.fit,
        depth: s.quality.depth(),
        encodings: s.quality.encodings(),
        compress,
        quality,
        username: s.username.clone().filter(|u| !u.is_empty()),
        password: s.password.clone().filter(|p| !p.is_empty()),
        clipboard_sync: s.clipboard,
        ..VncOptions::default()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum State {
    Connecting,
    Connected,
    Closed(String),
}

fn state_of(s: &ConnState) -> State {
    match s {
        ConnState::Connecting => State::Connecting,
        ConnState::Connected => State::Connected,
        ConnState::Closed(why) => State::Closed(why.clone()),
    }
}

/// A connection (cheap to clone).
#[derive(Clone)]
pub struct Conn(Arc<Vnc>);

impl Conn {
    /// Connects to host:port (blocks for the TCP connect, then the handshake runs in a thread). Any thread.
    pub fn dial(host: &str, port: u16, s: &Settings) -> Result<Conn, String> {
        let stream = Stream::tcp(host, port, Duration::from_secs(10))?;
        Ok(Conn(display::connect(stream, &options(s))))
    }
    pub fn state(&self) -> State {
        state_of(&self.0.state.lock())
    }
    pub fn latency_ms(&self) -> Option<u32> {
        self.0.latency_ms()
    }
    /// (width, height, desktop name)
    pub fn size(&self) -> (u32, u32, String) {
        self.0.size()
    }
    pub fn close(&self) {
        self.0.close();
    }
}

/// A screen widget.
pub struct View(Rc<VncView>);

impl View {
    /// Makes a `Custom` widget a screen.
    pub fn new(widget: raven::Rid, s: &Settings) -> View {
        View(VncView::on_widget(widget, &options(s)))
    }
    pub fn show(&self, conn: Option<&Conn>) {
        self.0.attach(conn.map(|c| c.0.clone()));
    }
    pub fn on_state(&self, f: impl Fn(State) + 'static) {
        self.0.on_state(move |s| f(state_of(s)));
    }
    pub fn set_fit(&self, fit: bool) {
        self.0.set_fit(fit);
    }
    pub fn fit(&self) -> bool {
        self.0.fit()
    }
    pub fn set_view_only(&self, on: bool) {
        self.0.set_view_only(on);
    }
    pub fn view_only(&self) -> bool {
        self.0.view_only()
    }
    pub fn set_clipboard(&self, on: bool) {
        self.0.set_clipboard_sync(on);
    }
    pub fn set_message(&self, t: &str) {
        self.0.set_message(t);
    }
    pub fn ctrl_alt_del(&self) {
        self.0.send_ctrl_alt_del();
    }
    pub fn type_text(&self, t: &str) {
        self.0.type_text(t);
    }
    pub fn send_clipboard(&self, t: &str) {
        self.0.send_clipboard(t);
    }
    pub fn latency_ms(&self) -> Option<u32> {
        self.0.latency_ms()
    }
    pub fn size(&self) -> (u32, u32, String) {
        self.0.size()
    }
    pub fn screenshot(&self, path: &str) -> Result<(), String> {
        self.0.screenshot_png(path)
    }
    pub fn record(&self, path: &str) -> Result<(), String> {
        self.0.record(path, 10)
    }
    pub fn recording(&self) -> bool {
        self.0.recording()
    }
    pub fn stop_record(&self) {
        self.0.stop_record();
    }
    pub fn popout(&self, title: &str) {
        self.0.popout(title);
    }
    pub fn fullscreen(&self) {
        self.0.fullscreen(true);
    }
    pub fn focus(&self) {
        self.0.focus();
    }
    /// The monitors of the remote desktop (ExtendedDesktopSize). The shared client does not report them yet: the
    /// whole desktop is one screen.
    pub fn monitors(&self) -> Vec<(u32, u32, u32, u32)> {
        let (w, h, _) = self.size();
        vec![(0, 0, w, h)]
    }
    pub fn close(&self) {
        self.0.close();
    }
}
