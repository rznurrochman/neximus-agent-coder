//! A VNC viewer widget for Raven, used by the Virtual machines menu (screens of VMs) and by the Remote Access menu
//! (remote PCs). It knows nothing of VMs: the protocol is in rfb.rs, the transports in host.rs (`Stream`).
//!
//! Public API (UI thread unless said otherwise):
//!
//! ```text
//! // a transport (any thread): Stream::tcp(host, port, timeout) · Stream::unix(path)
//! //   · Stream::boxed(reader, writer)  (a child's stdout/stdin, e.g. `cloudflared access tcp --url …`)
//! //   · Stream::ssh_tcp(&Arc<SshConn>, host, port) / Stream::ssh_channel(conn, channel)  (an SSH tunnel)
//! let opts = VncOptions { password: Some(pw), ..VncOptions::default() };    // view_only, fit, depth 24/16/8,
//!                                       // encodings, compress, quality (JPEG), username (macOS), scancodes…
//! let vnc: Arc<Vnc> = display::connect(stream, &opts);   // handshake in a thread; any thread
//! let view = VncView::new(host_widget, vnc.clone(), &opts);  // adds a Custom filling `host_widget`
//! //   or VncView::on_widget(custom_from_xml, &opts) + view.attach(Some(vnc))
//! view.on_state(|s: &ConnState| …);     // Connecting / Connected / Closed(reason)
//! view.set_view_only(true); view.set_fit(false /* 1:1 */); view.set_message("…");
//! view.send_ctrl_alt_del(); view.type_text("…"); view.send_clipboard("…");
//! view.set_clipboard_sync(true);        // remote → local at once, local → remote when the view gets the focus
//! view.screenshot_png("/path.png")?;    view.latency_ms() -> Option<u32>;  view.size() -> (w, h, name)
//! view.popout("Title");                 // the same session in a native window of its own (and back)
//! view.fullscreen(true);                // a maximized window with only the screen (Raven has no true full screen)
//! view.record("/path.mp4", 10)?; view.stop_record();   // frames piped to the ffmpeg CLI when it is installed
//! view.close();                         // ends the connection
//! ```
//!
//! `Vnc` itself (rfb.rs) has `key`, `pointer`, `cut_text`, `take_clipboard`, `ctrl_alt_del`, `type_text`,
//! `refresh`, `latency_ms`, `size`, `state`, `connected`, `closed`, `close`, `security`, `bells`.
#![allow(dead_code)] // a library for the VM menu and the Remote Access menu: not all of it is used by both
use super::keys;
pub use super::rfb::{ConnState, Credentials, Stream, Vnc, VncConfig};
use parking_lot::Mutex;
use raven::*;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::c_void;
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// How to connect and show a session.
#[derive(Clone, Debug)]
pub struct VncOptions {
    /// the keyboard and the pointer are not sent
    pub view_only: bool,
    /// scaled to the widget (else one pixel per pixel)
    pub fit: bool,
    /// 24, 16 or 8 bits
    pub depth: u8,
    /// picture encodings, best first (empty: Tight, ZRLE, CopyRect, Raw)
    pub encodings: Vec<i32>,
    /// zlib level 0..9 (None: the server's)
    pub compress: Option<u8>,
    /// JPEG quality 0..9 for Tight (None: lossless)
    pub quality: Option<u8>,
    pub username: Option<String>,
    pub password: Option<String>,
    /// leave the other viewers connected
    pub shared: bool,
    /// QEMU's extended key events when the server has them (scancodes: the remote keyboard layout applies)
    pub scancodes: bool,
    /// the remote cursor shape drawn by the viewer
    pub remote_cursor: bool,
    /// the clipboard follows both ways
    pub clipboard_sync: bool,
}

impl Default for VncOptions {
    fn default() -> Self {
        VncOptions { view_only: false, fit: true, depth: 24, encodings: Vec::new(), compress: None, quality: None, username: None, password: None, shared: true, scancodes: true, remote_cursor: true, clipboard_sync: true }
    }
}

impl VncOptions {
    pub fn config(&self) -> VncConfig {
        VncConfig {
            credentials: Credentials { username: self.username.clone(), password: self.password.clone() },
            depth: self.depth,
            encodings: self.encodings.clone(),
            compress: self.compress,
            quality: self.quality,
            shared: self.shared,
            cursor: self.remote_cursor,
            scancodes: self.scancodes,
            max_fps: 60,
        }
    }
}

thread_local! {
    /// The views of each connection (Vnc::id → views), and every view by its own id.
    static VIEWS: RefCell<HashMap<u64, Vec<Weak<VncView>>>> = RefCell::new(HashMap::new());
    static BY_ID: RefCell<HashMap<u64, Weak<VncView>>> = RefCell::new(HashMap::new());
    static NEXT: Cell<u64> = const { Cell::new(1) };
    static BOUND: Cell<bool> = const { Cell::new(false) };
}

/// Connects over `stream` (the handshake runs in a thread). Any thread. The views showing it repaint by themselves.
pub fn connect(stream: Stream, opts: &VncOptions) -> Arc<Vnc> {
    let dirty = Arc::new(AtomicBool::new(false));
    let id_cell: Arc<Mutex<u64>> = Arc::new(Mutex::new(0));
    let notify = {
        let id_cell = id_cell.clone();
        Arc::new(move || {
            if dirty.swap(true, Ordering::AcqRel) {
                return;
            }
            let id = *id_cell.lock();
            let dirty = dirty.clone();
            crate::rt::post(move || {
                dirty.store(false, Ordering::Release);
                dispatch(id);
            });
        }) as Arc<dyn Fn() + Send + Sync>
    };
    let vnc = Vnc::start(stream, opts.config(), notify);
    *id_cell.lock() = vnc.id;
    vnc
}

/// Something changed in connection `id`: its views repaint, hear of a new state, and take the remote clipboard.
fn dispatch(id: u64) {
    let views: Vec<Rc<VncView>> = VIEWS.with(|v| {
        let mut m = v.borrow_mut();
        let list = m.entry(id).or_default();
        list.retain(|w| w.strong_count() > 0);
        list.iter().filter_map(|w| w.upgrade()).collect()
    });
    let mut clip: Option<String> = None;
    for v in &views {
        if let Some(vnc) = v.vnc() {
            if clip.is_none() && v.clipboard_sync.get() {
                clip = vnc.take_clipboard();
            }
        }
    }
    if let Some(t) = &clip {
        if !t.is_empty() {
            crate::ui::clipboard_set(t);
            for v in &views {
                *v.sent_clip.borrow_mut() = t.clone();
            }
        }
    }
    for v in views {
        v.changed();
    }
}

struct Recorder {
    tx: std::sync::mpsc::SyncSender<Vec<u8>>,
    size: (u32, u32),
    timer: Rid,
}

pub struct VncView {
    pub widget: Rid,
    id: u64,
    vnc: RefCell<Option<Arc<Vnc>>>,
    texture: Cell<Rid>,
    tex_size: Cell<(u32, u32)>,
    shown_gen: Cell<u64>,
    cursor_tex: Cell<Rid>,
    cursor_gen: Cell<u64>,
    fit: Cell<bool>,
    view_only: Cell<bool>,
    clipboard_sync: Cell<bool>,
    /// where the picture was drawn: x, y, width, height (logical units)
    rect: Cell<(f32, f32, f32, f32)>,
    buttons: Cell<u8>,
    pressed: RefCell<HashMap<RKey, (u32, u32)>>,
    message: RefCell<String>,
    /// the last pointer position sent (remote pixels), and where the pointer is over the widget
    last: Cell<(u16, u16)>,
    hover: Cell<Option<(f32, f32)>>,
    last_state: RefCell<Option<ConnState>>,
    callbacks: RefCell<Vec<Rc<dyn Fn(&ConnState)>>>,
    sent_clip: RefCell<String>,
    opts: RefCell<VncOptions>,
    /// a window of its own: (window, its view, full screen)
    window: RefCell<Option<(Rid, Rc<VncView>, bool)>>,
    recorder: RefCell<Option<Recorder>>,
}

/// An empty screen is dark in both themes, as a monitor is.
const SCREEN_BG: (f32, f32, f32) = (0.02, 0.03, 0.05);

impl VncView {
    /// A view of `vnc` in a new `Custom` widget added to `host` (a container).
    pub fn new(host: Rid, vnc: Arc<Vnc>, opts: &VncOptions) -> Rc<VncView> {
        let custom = widget_from_xml(r#"<Custom Clip="true" Slot.Fill="1"/>"#);
        unsafe { Rwidget_add_child(host, custom) };
        let v = VncView::on_widget(custom, opts);
        v.attach(Some(vnc));
        v
    }

    /// Makes an existing `Custom` widget a view (nothing shown until `attach`). It lives as long as the widget.
    pub fn on_widget(widget: Rid, opts: &VncOptions) -> Rc<VncView> {
        let id = NEXT.with(|n| {
            let v = n.get();
            n.set(v + 1);
            v
        });
        let v = Rc::new(VncView {
            widget,
            id,
            vnc: RefCell::new(None),
            texture: Cell::new(R_INVALID_ID),
            tex_size: Cell::new((0, 0)),
            shown_gen: Cell::new(u64::MAX),
            cursor_tex: Cell::new(R_INVALID_ID),
            cursor_gen: Cell::new(u64::MAX),
            fit: Cell::new(opts.fit),
            view_only: Cell::new(opts.view_only),
            clipboard_sync: Cell::new(opts.clipboard_sync),
            rect: Cell::new((0.0, 0.0, 0.0, 0.0)),
            buttons: Cell::new(0),
            pressed: RefCell::new(HashMap::new()),
            message: RefCell::new(String::new()),
            last: Cell::new((0, 0)),
            hover: Cell::new(None),
            last_state: RefCell::new(None),
            callbacks: RefCell::new(Vec::new()),
            sent_clip: RefCell::new(String::new()),
            opts: RefCell::new(opts.clone()),
            window: RefCell::new(None),
            recorder: RefCell::new(None),
        });
        BY_ID.with(|m| m.borrow_mut().insert(id, Rc::downgrade(&v)));
        let data = Rc::into_raw(v.clone()) as *mut c_void;
        unsafe {
            Rwidget_set_focusable(widget, 1);
            Rcustom_set_paint_callback(widget, Some(paint_cb), data);
            Rwidget_set_event_callback(widget, Some(event_cb), data);
            Rwidget_set_destroy_callback(widget, Some(destroy_cb), data);
        }
        bind_actions();
        v
    }

    /// Shows a connection (None: nothing, with the message).
    pub fn attach(self: &Rc<Self>, vnc: Option<Arc<Vnc>>) {
        let same = match (self.vnc.borrow().as_ref(), vnc.as_ref()) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        if same {
            self.repaint();
            return;
        }
        self.release_all();
        if let Some(old) = self.vnc.borrow().as_ref() {
            VIEWS.with(|m| m.borrow_mut().entry(old.id).or_default().retain(|w| w.upgrade().is_some_and(|v| v.id != self.id)));
        }
        if let Some(n) = &vnc {
            VIEWS.with(|m| m.borrow_mut().entry(n.id).or_default().push(Rc::downgrade(self)));
            n.refresh();
        }
        *self.vnc.borrow_mut() = vnc;
        *self.last_state.borrow_mut() = None;
        self.shown_gen.set(u64::MAX);
        self.cursor_gen.set(u64::MAX);
        self.changed();
    }

    pub fn vnc(&self) -> Option<Arc<Vnc>> {
        self.vnc.borrow().clone()
    }

    pub fn state(&self) -> Option<ConnState> {
        self.vnc().map(|v| v.state.lock().clone())
    }

    /// (width, height, desktop name) of the remote screen.
    pub fn size(&self) -> (u32, u32, String) {
        self.vnc().map(|v| v.size()).unwrap_or_default()
    }

    /// Called on the UI thread with each new state of the connection shown.
    pub fn on_state(&self, f: impl Fn(&ConnState) + 'static) {
        self.callbacks.borrow_mut().push(Rc::new(f));
    }

    pub fn set_message(&self, text: &str) {
        *self.message.borrow_mut() = text.to_string();
        self.repaint();
    }

    pub fn set_fit(&self, fit: bool) {
        self.fit.set(fit);
        self.repaint();
    }

    pub fn fit(&self) -> bool {
        self.fit.get()
    }

    pub fn set_view_only(&self, on: bool) {
        self.release_all();
        self.view_only.set(on);
        self.opts.borrow_mut().view_only = on;
        self.update_cursor_shape();
    }

    pub fn view_only(&self) -> bool {
        self.view_only.get()
    }

    pub fn set_clipboard_sync(&self, on: bool) {
        self.clipboard_sync.set(on);
    }

    pub fn send_ctrl_alt_del(&self) {
        if let Some(v) = self.connected_vnc().filter(|_| !self.view_only.get()) {
            v.ctrl_alt_del();
        }
    }

    pub fn type_text(&self, text: &str) {
        if let Some(v) = self.connected_vnc().filter(|_| !self.view_only.get()) {
            v.type_text(text);
        }
    }

    /// Gives text to the remote clipboard.
    pub fn send_clipboard(&self, text: &str) {
        if let Some(v) = self.connected_vnc() {
            v.cut_text(text);
            *self.sent_clip.borrow_mut() = text.to_string();
        }
    }

    pub fn latency_ms(&self) -> Option<u32> {
        self.vnc().and_then(|v| v.latency_ms())
    }

    /// The remote screen as a PNG file.
    pub fn screenshot_png(&self, path: &str) -> Result<(), String> {
        let v = self.vnc().ok_or("Not connected.")?;
        let png = {
            let f = v.fb.lock();
            if f.width == 0 {
                return Err("No picture yet.".into());
            }
            png_rgba(f.width, f.height, &f.pixels)
        };
        crate::os::fs::write(path, png).map_err(|e| format!("{path}: {e}"))
    }

    pub fn repaint(&self) {
        unsafe {
            if Rwidget_is_valid(self.widget) != 0 {
                Rwidget_invalidate(self.widget);
            }
        }
    }

    pub fn focus(&self) {
        unsafe { Rwidget_focus(self.widget) };
    }

    /// Ends the connection (every view of it shows the reason).
    pub fn close(&self) {
        self.stop_record();
        self.close_window();
        if let Some(v) = self.vnc() {
            v.close();
        }
    }

    // ----- windows of its own -----

    /// The same session in a native window of its own (focused when it is open already). Returns the window.
    pub fn popout(self: &Rc<Self>, title: &str) -> Rid {
        self.open_window(title, false)
    }

    /// A maximized window with only the screen (Escape is sent to the remote; close the window to leave). `false`
    /// closes it. Raven has no full-screen window, so this is the closest.
    pub fn fullscreen(self: &Rc<Self>, on: bool) {
        if on {
            let title = self.size().2;
            let w = self.open_window(&title, true);
            unsafe { Rwindow_maximize(w) };
        } else if self.window.borrow().as_ref().is_some_and(|x| x.2) {
            self.close_window();
        }
    }

    pub fn popped_out(&self) -> bool {
        self.window.borrow().is_some()
    }

    pub fn close_window(&self) {
        if let Some((w, view, _)) = self.window.borrow_mut().take() {
            view.release_all();
            unsafe {
                if Rwindow_is_valid(w) != 0 {
                    Rwindow_destroy(w);
                }
            }
        }
    }

    fn open_window(self: &Rc<Self>, title: &str, full: bool) -> Rid {
        if let Some((w, _, _)) = self.window.borrow().as_ref() {
            unsafe { Rwindow_focus(*w) };
            return *w;
        }
        let id = self.id;
        let bar = if full {
            String::new()
        } else {
            format!(
                r#"<WrapBox Spacing="6" Slot.Padding="10,6">
      <Label Text="{t}" TextSize="15" Slot.VAlign="Center"/>
      <Button Text="Ctrl+Alt+Del" Style="Flat" OnClicked="vncview.win:cad|{id}"/>
      <Button Text="&#xf065; Fit / 1:1" Style="Flat" OnClicked="vncview.win:fit|{id}"/>
      <Button Text="&#xf06e; View only" Style="Flat" OnClicked="vncview.win:viewonly|{id}"/>
      <Button Text="&#xf11c; Type clipboard" Style="Flat" OnClicked="vncview.win:type|{id}"/>
      <Button Text="&#xf31e; Maximize" Style="Flat" OnClicked="vncview.win:max|{id}"/>
    </WrapBox>"#,
                t = crate::ui::esc(title)
            )
        };
        let xml = format!(
            r#"<Window Title="{} — Neximus" Width="1100" Height="760" MinWidth="380" MinHeight="300">
  <VBox Spacing="0">
    {bar}
    <Custom Name="vncview.win.screen" Clip="true" Slot.Fill="1"/>
  </VBox>
</Window>"#,
            crate::ui::esc(title)
        );
        let win = window_from_xml(&xml);
        let opts = self.opts.borrow().clone();
        let view = VncView::on_widget(crate::ui::find(win, "vncview.win.screen"), &opts);
        view.fit.set(self.fit.get() || full);
        view.set_message(&self.message.borrow());
        for cb in self.callbacks.borrow().iter() {
            let cb = cb.clone();
            view.on_state(move |s| cb(s));
        }
        view.attach(self.vnc());
        view.focus();
        unsafe { Rwindow_set_close_callback(win, Some(window_closed), std::ptr::null_mut()) };
        *self.window.borrow_mut() = Some((win, view, full));
        win
    }

    // ----- recording -----

    /// Records the screen to a video file with the ffmpeg CLI (`fps` frames a second) until `stop_record`, the
    /// end of the connection or a change of the screen size.
    pub fn record(self: &Rc<Self>, path: &str, fps: u32) -> Result<(), String> {
        let ffmpeg = crate::agents::which("ffmpeg").ok_or("Recording needs ffmpeg (sudo pacman -S ffmpeg).")?;
        let v = self.connected_vnc().ok_or("Not connected.")?;
        self.stop_record();
        let (w, h, _) = v.size();
        let fps = fps.clamp(1, 30);
        let mut child = crate::os::process::Command::new(ffmpeg)
            .args(["-loglevel", "error", "-y", "-f", "rawvideo", "-pix_fmt", "rgba", "-s", &format!("{w}x{h}"), "-r", &fps.to_string(), "-i", "-", "-vf", "scale=trunc(iw/2)*2:trunc(ih/2)*2", "-c:v", "libx264", "-preset", "veryfast", "-pix_fmt", "yuv420p", path])
            .stdin(crate::os::process::Stdio::piped())
            .stdout(crate::os::process::Stdio::null())
            .stderr(crate::os::process::Stdio::null())
            .spawn()
            .map_err(|e| format!("ffmpeg: {e}"))?;
        let mut stdin = child.stdin.take().ok_or("ffmpeg has no input")?;
        let (tx, rx) = std::sync::mpsc::sync_channel::<Vec<u8>>(3);
        std::thread::Builder::new()
            .name("vnc-record".into())
            .spawn(move || {
                use std::io::Write;
                while let Ok(frame) = rx.recv() {
                    if stdin.write_all(&frame).is_err() {
                        break;
                    }
                }
                drop(stdin);
                let _ = child.wait();
            })
            .map_err(|e| e.to_string())?;
        let weak = Rc::downgrade(self);
        let timer = crate::rt::every(1.0 / fps as f64, move || {
            let Some(view) = weak.upgrade() else { return false };
            let Some(v) = view.connected_vnc() else {
                view.stop_record();
                return false;
            };
            let frame = {
                let f = v.fb.lock();
                if (f.width, f.height) != (w, h) {
                    None
                } else {
                    Some(f.pixels.clone())
                }
            };
            match frame {
                Some(px) => {
                    let ok = view.recorder.borrow().as_ref().map(|r| !matches!(r.tx.try_send(px), Err(std::sync::mpsc::TrySendError::Disconnected(_)))).unwrap_or(false);
                    if !ok {
                        view.recorder.borrow_mut().take();
                    }
                    ok
                }
                None => {
                    view.recorder.borrow_mut().take();
                    false
                }
            }
        });
        *self.recorder.borrow_mut() = Some(Recorder { tx, size: (w, h), timer });
        Ok(())
    }

    pub fn recording(&self) -> bool {
        self.recorder.borrow().is_some()
    }

    pub fn stop_record(&self) {
        if let Some(r) = self.recorder.borrow_mut().take() {
            let _ = r.size;
            crate::rt::cancel(r.timer);
        }
    }

    // ----- inside -----

    fn connected_vnc(&self) -> Option<Arc<Vnc>> {
        self.vnc().filter(|v| v.connected())
    }

    /// The connection changed: a new state is told, the picture repainted.
    fn changed(&self) {
        let state = self.state();
        let new = {
            let mut l = self.last_state.borrow_mut();
            let c = *l != state;
            *l = state.clone();
            c
        };
        if new {
            if let Some(s) = &state {
                let cbs: Vec<Rc<dyn Fn(&ConnState)>> = self.callbacks.borrow().clone();
                for cb in cbs {
                    cb(s);
                }
            }
            self.update_cursor_shape();
        }
        if self.vnc().is_some_and(|v| v.cursor_gen.load(Ordering::Relaxed) != self.cursor_gen.get()) {
            self.update_cursor_shape();
        }
        self.repaint();
    }

    /// The pointer of the system is hidden over the screen when the remote cursor is drawn.
    fn update_cursor_shape(&self) {
        let remote = self.connected_vnc().is_some_and(|v| v.cursor.lock().is_some()) && !self.view_only.get();
        unsafe { Rwidget_set_cursor(self.widget, if remote { R_CURSOR_NONE } else { R_CURSOR_ARROW }) };
    }

    /// Lets go of the keys and buttons held (the widget lost the keyboard: the remote must not see them stuck).
    fn release_all(&self) {
        let keys: Vec<(u32, u32)> = self.pressed.borrow_mut().drain().map(|(_, v)| v).collect();
        if let Some(v) = self.connected_vnc() {
            for (sym, code) in keys {
                v.key(false, sym, code);
            }
            if self.buttons.get() != 0 {
                let (x, y) = self.last.get();
                v.pointer(0, x, y);
            }
        }
        self.buttons.set(0);
    }

    fn paint(&self, painter: *mut RPainter, width: f32, height: f32) {
        unsafe { Rdraw_rect(painter, 0.0, 0.0, width, height, 0.0, SCREEN_BG.0, SCREEN_BG.1, SCREEN_BG.2, 1.0) };
        let vnc = self.vnc();
        let mut note = self.message.borrow().clone();
        if let Some(v) = &vnc {
            match v.state.lock().clone() {
                ConnState::Connecting => note = "Connecting…".into(),
                ConnState::Closed(why) => note = format!("Closed: {why}"),
                ConnState::Connected => {}
            }
        }
        let mut drawn = false;
        if let Some(v) = vnc.filter(|v| v.connected()) {
            let gen = v.generation.load(Ordering::Relaxed);
            let (fw, fh) = {
                let f = v.fb.lock();
                (f.width, f.height)
            };
            if fw > 0 && fh > 0 {
                if gen != self.shown_gen.get() || self.texture.get() == R_INVALID_ID || self.tex_size.get() != (fw, fh) {
                    let f = v.fb.lock();
                    if f.pixels.len() == (f.width * f.height * 4) as usize {
                        upload(&self.texture, &f.pixels, f.width, f.height);
                        self.tex_size.set((f.width, f.height));
                    }
                    self.shown_gen.set(gen);
                }
                let scale = unsafe { Rwindow_get_scale(Rwidget_get_window(self.widget)) }.max(0.5);
                let (w, h) = if self.fit.get() {
                    let k = (width / fw as f32).min(height / fh as f32);
                    (fw as f32 * k, fh as f32 * k)
                } else {
                    (fw as f32 / scale, fh as f32 / scale)
                };
                let x = ((width - w) / 2.0).max(0.0).floor();
                let y = ((height - h) / 2.0).max(0.0).floor();
                self.rect.set((x, y, w, h));
                let t = self.texture.get();
                if t != R_INVALID_ID {
                    unsafe {
                        let exact = (w * scale - fw as f32).abs() < 0.5;
                        Rtexture_set_filter(t, if exact { R_FILTER_NEAREST } else { R_FILTER_LINEAR });
                        Rdraw_push_clip_rect(painter, 0.0, 0.0, width, height);
                        Rdraw_image(painter, t, x, y, w, h, 1.0, 1.0, 1.0, 1.0);
                    }
                    drawn = true;
                    // the remote cursor, where the pointer is
                    if let (Some((px, py)), false) = (self.hover.get(), self.view_only.get()) {
                        let cg = v.cursor_gen.load(Ordering::Relaxed);
                        if let Some(c) = v.cursor.lock().as_ref().filter(|c| c.width > 0 && c.height > 0) {
                            if cg != self.cursor_gen.get() || self.cursor_tex.get() == R_INVALID_ID {
                                upload(&self.cursor_tex, &c.rgba, c.width, c.height);
                                self.cursor_gen.set(cg);
                            }
                            let k = w / fw as f32;
                            unsafe { Rdraw_image(painter, self.cursor_tex.get(), px - c.hot_x as f32 * k, py - c.hot_y as f32 * k, c.width as f32 * k, c.height as f32 * k, 1.0, 1.0, 1.0, 1.0) };
                        }
                    }
                    unsafe { Rdraw_pop_clip_rect(painter) };
                }
            }
        }
        if !drawn && !note.is_empty() {
            // centred, roughly: 7 units a character at the theme size
            let lines: Vec<&str> = note.lines().collect();
            for (i, line) in lines.iter().enumerate() {
                let tw = line.chars().count() as f32 * 7.0;
                let x = ((width - tw) / 2.0).max(8.0);
                let y = height / 2.0 - 10.0 * lines.len() as f32 + 20.0 * i as f32;
                unsafe { Rdraw_text(painter, R_INVALID_ID, 0.0, x, y, cstr(line).as_ptr(), 0.64, 0.70, 0.80, 1.0) };
            }
        }
        if drawn && unsafe { Rwidget_is_focused(self.widget) } != 0 && !self.view_only.get() {
            let (x, y, w, h) = self.rect.get();
            unsafe { Rdraw_rect_outline(painter, x, y, w, h, 0.0, 1.0, 0.18, 0.42, 1.0, 0.55) };
        }
    }

    /// The remote pixel under a point of the widget.
    fn remote_point(&self, lx: f32, ly: f32) -> Option<(u16, u16)> {
        let v = self.connected_vnc()?;
        let (fw, fh, _) = v.size();
        let (x, y, w, h) = self.rect.get();
        if w <= 0.0 || h <= 0.0 || fw == 0 {
            return None;
        }
        Some(map_point(lx, ly, (x, y, w, h), (fw, fh)))
    }

    fn send_pointer(&self, lx: f32, ly: f32) {
        if let (Some(v), Some((gx, gy))) = (self.connected_vnc(), self.remote_point(lx, ly)) {
            self.last.set((gx, gy));
            v.pointer(self.buttons.get(), gx, gy);
        }
    }

    fn event(&self, e: &REvent) -> bool {
        let Some(v) = self.connected_vnc() else {
            if e.type_ == R_EVENT_MOUSE_DOWN {
                self.focus();
            }
            return false;
        };
        match e.type_ {
            R_EVENT_FOCUS_GAINED => {
                // the local clipboard goes to the remote when the screen gets the keyboard
                if self.clipboard_sync.get() && !self.view_only.get() {
                    let t = crate::ui::clipboard_get();
                    if !t.is_empty() && *self.sent_clip.borrow() != t {
                        v.cut_text(&t);
                        *self.sent_clip.borrow_mut() = t;
                    }
                }
                self.repaint();
                false
            }
            R_EVENT_FOCUS_LOST => {
                self.release_all();
                self.repaint();
                false
            }
            R_EVENT_MOUSE_LEAVE => {
                self.hover.set(None);
                self.repaint();
                false
            }
            R_EVENT_MOUSE_MOVE => {
                self.hover.set(Some((e.local_x, e.local_y)));
                if v.cursor.lock().is_some() {
                    self.repaint();
                }
                if !self.view_only.get() {
                    self.send_pointer(e.local_x, e.local_y);
                }
                true
            }
            R_EVENT_MOUSE_DOWN | R_EVENT_MOUSE_UP => {
                self.focus();
                if self.view_only.get() {
                    return true;
                }
                let bit = match e.button {
                    R_MOUSE_LEFT => 1,
                    R_MOUSE_MIDDLE => 2,
                    R_MOUSE_RIGHT => 4,
                    _ => return true,
                };
                let b = self.buttons.get();
                self.buttons.set(if e.type_ == R_EVENT_MOUSE_DOWN { b | bit } else { b & !bit });
                self.send_pointer(e.local_x, e.local_y);
                true
            }
            R_EVENT_MOUSE_WHEEL => {
                if self.view_only.get() {
                    return true;
                }
                let Some((gx, gy)) = self.remote_point(e.local_x, e.local_y) else { return true };
                let mut steps = e.wheel_y.round() as i32;
                if steps == 0 && e.wheel_y.abs() > 0.3 {
                    steps = e.wheel_y.signum() as i32;
                }
                let bit = if steps > 0 { 8 } else { 16 };
                for _ in 0..steps.unsigned_abs().min(10) {
                    v.pointer(self.buttons.get() | bit, gx, gy);
                    v.pointer(self.buttons.get(), gx, gy);
                }
                true
            }
            R_EVENT_KEY_DOWN => {
                if self.view_only.get() {
                    return false;
                }
                let shift = e.modifiers & R_MOD_SHIFT as u32 != 0;
                if let Some(mapped) = keys::map(e.key, shift) {
                    // a repeat keeps the keysym of the first press
                    let (sym, code) = *self.pressed.borrow_mut().entry(e.key).or_insert(mapped);
                    v.key(true, sym, code);
                    return true;
                }
                false
            }
            R_EVENT_KEY_UP => {
                if self.view_only.get() {
                    return false;
                }
                let held = self.pressed.borrow_mut().remove(&e.key);
                let shift = e.modifiers & R_MOD_SHIFT as u32 != 0;
                if let Some((sym, code)) = held.or_else(|| keys::map(e.key, shift)) {
                    v.key(false, sym, code);
                    return true;
                }
                false
            }
            R_EVENT_TEXT => {
                if self.view_only.get() {
                    return false;
                }
                // characters of keys Raven has no code for (an é key of the user's layout): keysym only
                if e.key != R_KEY_UNKNOWN && keys::map(e.key, false).is_some() {
                    return true;
                }
                let Some(c) = char::from_u32(e.codepoint) else { return true };
                if c.is_control() || (c.is_ascii() && !self.pressed.borrow().is_empty()) {
                    return true;
                }
                let sym = keys::keysym_for_char(c);
                v.key(true, sym, 0);
                v.key(false, sym, 0);
                true
            }
            _ => false,
        }
    }

    fn destroyed(&self) {
        self.pressed.borrow_mut().clear();
        self.stop_record();
        if let Some(v) = self.vnc.borrow_mut().take() {
            VIEWS.with(|m| m.borrow_mut().entry(v.id).or_default().retain(|w| w.upgrade().is_some_and(|x| x.id != self.id)));
        }
        BY_ID.with(|m| m.borrow_mut().remove(&self.id));
        for t in [self.texture.replace(R_INVALID_ID), self.cursor_tex.replace(R_INVALID_ID)] {
            if t != R_INVALID_ID {
                unsafe { Rtexture_destroy(t) };
            }
        }
    }
}

/// Puts RGBA pixels into a texture (made the first time).
fn upload(cell: &Cell<Rid>, rgba: &[u8], w: u32, h: u32) {
    unsafe {
        let t = cell.get();
        if t != R_INVALID_ID && Rtexture_is_valid(t) != 0 {
            Rtexture_update(t, rgba.as_ptr(), w as i32, h as i32);
        } else {
            cell.set(Rtexture_create_from_pixels(rgba.as_ptr(), w as i32, h as i32));
        }
    }
}

fn view_by_id(id: u64) -> Option<Rc<VncView>> {
    BY_ID.with(|m| m.borrow().get(&id).and_then(|w| w.upgrade()))
}

fn bind_actions() {
    if BOUND.with(|b| b.replace(true)) {
        return;
    }
    crate::rt::on_arg("vncview.win", |arg, _| {
        let (op, id) = arg.split_once('|').unwrap_or((arg, ""));
        let Some(view) = id.parse().ok().and_then(view_by_id) else { return };
        match op {
            "cad" => view.send_ctrl_alt_del(),
            "fit" => view.set_fit(!view.fit()),
            "viewonly" => view.set_view_only(!view.view_only()),
            "type" => view.type_text(&crate::ui::clipboard_get()),
            "max" => {
                let w = unsafe { Rwidget_get_window(view.widget) };
                unsafe {
                    if Rwindow_is_maximized(w) != 0 {
                        Rwindow_restore(w)
                    } else {
                        Rwindow_maximize(w)
                    }
                }
            }
            _ => {}
        }
    });
}

unsafe extern "C" fn window_closed(window: Rid, _d: *mut c_void) -> i32 {
    let owners: Vec<Rc<VncView>> = BY_ID.with(|m| m.borrow().values().filter_map(|w| w.upgrade()).collect());
    for v in owners {
        let mine = v.window.borrow().as_ref().is_some_and(|x| x.0 == window);
        if mine {
            if let Some((_, child, _)) = v.window.borrow_mut().take() {
                child.release_all();
            }
        }
    }
    1
}

/// A point of the widget → a pixel of the remote screen, for a picture drawn at `rect` (x, y, w, h) of `fb`.
pub fn map_point(lx: f32, ly: f32, rect: (f32, f32, f32, f32), fb: (u32, u32)) -> (u16, u16) {
    let (x, y, w, h) = rect;
    let gx = ((lx - x) / w * fb.0 as f32).floor().clamp(0.0, fb.0.saturating_sub(1) as f32);
    let gy = ((ly - y) / h * fb.1 as f32).floor().clamp(0.0, fb.1.saturating_sub(1) as f32);
    (gx as u16, gy as u16)
}

/// A PNG file of RGBA pixels (8 bits per channel, no interlace).
pub fn png_rgba(w: u32, h: u32, rgba: &[u8]) -> Vec<u8> {
    use std::io::Write;
    fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        out.extend_from_slice(kind);
        out.extend_from_slice(data);
        let mut c = crc32fast::Hasher::new();
        c.update(kind);
        c.update(data);
        out.extend_from_slice(&c.finalize().to_be_bytes());
    }
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&w.to_be_bytes());
    ihdr.extend_from_slice(&h.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &ihdr);
    let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
    let row = w as usize * 4;
    for r in 0..h as usize {
        let _ = z.write_all(&[0]);
        let _ = z.write_all(&rgba[r * row..(r + 1) * row]);
    }
    chunk(&mut out, b"IDAT", &z.finish().unwrap_or_default());
    chunk(&mut out, b"IEND", &[]);
    out
}

unsafe extern "C" fn paint_cb(_w: Rid, painter: *mut RPainter, width: f32, height: f32, data: *mut c_void) {
    let d = &*(data as *const VncView);
    d.paint(painter, width, height);
}

unsafe extern "C" fn event_cb(_w: Rid, event: *const REvent, data: *mut c_void) -> i32 {
    let d = &*(data as *const VncView);
    d.event(&*event) as i32
}

unsafe extern "C" fn destroy_cb(_w: Rid, data: *mut c_void) {
    let d = Rc::from_raw(data as *const VncView);
    d.destroyed();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pointer_mapping() {
        // a 1024x768 screen drawn at half size, 10 units from the left
        let r = (10.0, 0.0, 512.0, 384.0);
        assert_eq!(map_point(10.0, 0.0, r, (1024, 768)), (0, 0));
        assert_eq!(map_point(266.0, 192.0, r, (1024, 768)), (512, 384));
        assert_eq!(map_point(5000.0, 5000.0, r, (1024, 768)), (1023, 767));
        assert_eq!(map_point(-5.0, -5.0, r, (1024, 768)), (0, 0));
    }

    #[test]
    fn png_round_trip() {
        let px: Vec<u8> = (0..3 * 2 * 4).map(|i| (i * 10) as u8).collect();
        let png = png_rgba(3, 2, &px);
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
        // Raven's decoder reads it back
        let (mut w, mut h) = (0, 0);
        let out = unsafe { Rimage_decode(png.as_ptr() as *const c_void, png.len(), &mut w, &mut h) };
        assert!(!out.is_null());
        let back = unsafe { std::slice::from_raw_parts(out, 24) }.to_vec();
        unsafe { Rpixels_free(out) };
        assert_eq!((w, h), (3, 2));
        assert_eq!(back, px);
    }

    #[test]
    fn options() {
        let o = VncOptions { depth: 16, quality: Some(5), password: Some("p".into()), ..Default::default() };
        let c = o.config();
        assert_eq!(c.depth, 16);
        assert_eq!(c.credentials.password.as_deref(), Some("p"));
        assert!(c.cursor && c.scancodes);
    }
}
