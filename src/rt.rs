//! The UI thread: work posted from other threads, timers, and the action router.
//!
//! Raven runs every widget call on the UI thread. Threads (a PTY reader, an SSH session, a Docker request) hand their
//! results over with `post`, which queues a closure for the next frame and wakes the loop.
use raven::*;
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::os::raw::c_char;

type Task = Box<dyn FnOnce() + Send>;

unsafe extern "C" fn run_task(data: *mut c_void) {
    let task = Box::from_raw(data as *mut Task);
    task();
}

/// Runs `f` on the UI thread at the next frame. Callable from any thread.
pub fn post(f: impl FnOnce() + Send + 'static) {
    let task: Box<Task> = Box::new(Box::new(f));
    unsafe { Rtask_post(Some(run_task), Box::into_raw(task) as *mut c_void) };
}

type TimerFn = Box<dyn FnMut() -> bool>;

/// A timer's closure and whether it is running. A callback that opens a modal dialog (Rdialog_run, ui::confirm)
/// runs a nested event loop, and there the same repeating timer comes due again: calling the closure a second time
/// while the first call is still on the stack, then freeing it twice, corrupted the heap (the native app crashed
/// with "Rtimer_destroy: invalid timer" followed by SIGSEGV). A timer that is due while it runs is skipped instead.
struct TimerBox {
    f: std::cell::UnsafeCell<TimerFn>,
    running: std::cell::Cell<bool>,
    /// what its calls are (`Ctx`): `every`'s poll, `later`'s as the code that made it
    ctx: Ctx,
    /// the id `every` returned (callers keep it): the Raven timer behind it changes when the app is paused (Android)
    key: std::cell::Cell<Rid>,
}

// The Android app in the background: its timers are destroyed (not merely skipped, so the CPU is not woken for
// them) and made again when it comes back. `every`'s ids stay the callers' handles: LIVE maps them to the live timer.
thread_local! {
    static LIVE: RefCell<HashMap<Rid, (Rid, f64, *mut TimerBox)>> = RefCell::new(HashMap::new());
    static PAUSED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static NEXT_KEY: std::cell::Cell<Rid> = const { std::cell::Cell::new(0xF000_0000) };
}

/// The Android app went to the background (true) or came back (false): every timer stops, or starts again.
#[allow(dead_code)]
pub fn set_paused(paused: bool) {
    if PAUSED.with(|p| p.replace(paused)) == paused {
        return;
    }
    LIVE.with(|l| {
        for (_, (current, seconds, data)) in l.borrow_mut().iter_mut() {
            if paused {
                if unsafe { Rtimer_is_valid(*current) } != 0 {
                    unsafe { Rtimer_destroy(*current) };
                }
                *current = R_INVALID_ID;
            } else {
                *current = unsafe { Rtimer_create(*seconds, 1, Some(run_timer), *data as *mut c_void) };
            }
        }
    });
}

fn live_timer(key: Rid) -> Rid {
    match LIVE.with(|l| l.borrow().get(&key).map(|t| t.0)) {
        Some(t) => t,
        // (an Android key of a timer that ended)
        None if cfg!(target_os = "android") => R_INVALID_ID,
        None => key,
    }
}

unsafe extern "C" fn run_timer(timer: Rid, data: *mut c_void) {
    let tb = &*(data as *const TimerBox);
    if tb.running.get() {
        return;
    }
    tb.running.set(true);
    let outer = CTX.with(|t| t.replace(tb.ctx));
    let keep = (*tb.f.get())();
    CTX.with(|t| t.set(outer));
    tb.running.set(false);
    if !keep {
        // the callback may have cancelled its own timer already
        if Rtimer_is_valid(timer) != 0 {
            Rtimer_destroy(timer);
        }
        let key = tb.key.get();
        LIVE.with(|l| l.borrow_mut().remove(&key));
        drop(Box::from_raw(data as *mut TimerBox));
    }
}

/// Calls `f` every `seconds` on the UI thread while it returns true.
pub fn every(seconds: f64, f: impl FnMut() -> bool + 'static) -> Rid {
    timer(seconds, Ctx::Poll, f)
}

/// What the code on the UI thread runs for, to know how late a server's answer may be (src/os/cache.rs).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Ctx {
    /// anything else: the start, a task posted by a thread, a callback of a widget
    Other,
    /// a repeating timer (`every`): it looks again soon
    Poll,
    /// an action the user made (`on`, `on_arg`), and the `later`s it schedules
    User,
}

thread_local! {
    static CTX: std::cell::Cell<Ctx> = const { std::cell::Cell::new(Ctx::Other) };
    static UI: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// What the running code is for (`Ctx`); Ctx::User on any other thread than the UI's (a worker wants the truth).
pub fn context() -> Ctx {
    if !UI.with(|u| u.get()) {
        return Ctx::User;
    }
    CTX.with(|t| t.get())
}

fn timer(seconds: f64, ctx: Ctx, f: impl FnMut() -> bool + 'static) -> Rid {
    let boxed = Box::new(TimerBox { f: std::cell::UnsafeCell::new(Box::new(f)), running: std::cell::Cell::new(false), ctx, key: std::cell::Cell::new(R_INVALID_ID) });
    let data = Box::into_raw(boxed);
    let id = unsafe { Rtimer_create(seconds, 1, Some(run_timer), data as *mut c_void) };
    if !cfg!(target_os = "android") {
        unsafe { (*data).key.set(id) };
        return id;
    }
    // (Android: an id of its own, as Raven may give a destroyed timer's id to another one)
    let key = NEXT_KEY.with(|k| {
        let v = k.get();
        k.set(if v == u32::MAX { 0xF000_0000 } else { v + 1 });
        v
    });
    unsafe { (*data).key.set(key) };
    let current = if PAUSED.with(|p| p.get()) {
        unsafe { Rtimer_destroy(id) };
        R_INVALID_ID
    } else {
        id
    };
    LIVE.with(|l| l.borrow_mut().insert(key, (current, seconds, data)));
    key
}

/// Stops a timer of `every` / `later` that may have ended already (a `later` ends by itself once it ran): a stale
/// id is ignored instead of reported. Its closure is not freed (it may be running), a small leak per cancel.
pub fn cancel(timer: Rid) {
    let live = live_timer(timer);
    LIVE.with(|l| l.borrow_mut().remove(&timer));
    if live != R_INVALID_ID && unsafe { Rtimer_is_valid(live) } != 0 {
        unsafe { Rtimer_destroy(live) };
    }
}

/// Calls `f` once after `seconds`.
pub fn later(seconds: f64, f: impl FnOnce() + 'static) -> Rid {
    let mut f = Some(f);
    timer(seconds, CTX.with(|t| t.get()), move || {
        if let Some(f) = f.take() {
            f();
        }
        false
    })
}

// ---------- actions ----------
//
// XML names an action (`OnClicked="agent.open:ID"`). Plain names are bound with `on`; names with an argument after
// a colon go to the handler of their prefix (`on_arg("agent.open", |id| ...)`), through Raven's default handler.

type ArgFn = Box<dyn Fn(&str, Rid)>;

thread_local! {
    static ROUTES: RefCell<HashMap<String, std::rc::Rc<ArgFn>>> = RefCell::new(HashMap::new());
}

unsafe extern "C" fn route(sender: Rid, action: *const c_char, _data: *mut c_void) {
    let name = text(action);
    let (prefix, arg) = match name.split_once(':') {
        Some((p, a)) => (p.to_string(), a.to_string()),
        None => (name.clone(), String::new()),
    };
    let handler = ROUTES.with(|r| r.borrow().get(&prefix).cloned());
    if let Some(h) = handler {
        // (what the user did, even in a dialog a timer opened: not a poll)
        let outer = CTX.with(|t| t.replace(Ctx::User));
        h(&arg, sender);
        CTX.with(|t| t.set(outer));
    }
}

pub fn init() {
    UI.with(|u| u.set(true));
    unsafe { Raction_set_default_handler(Some(route), std::ptr::null_mut()) };
}

/// Binds `prefix:ARG` actions (and `prefix` alone, with an empty argument).
pub fn on_arg(prefix: &str, f: impl Fn(&str, Rid) + 'static) {
    ROUTES.with(|r| r.borrow_mut().insert(prefix.to_string(), std::rc::Rc::new(Box::new(f))));
}

/// Binds a plain action.
pub fn on(name: &str, f: impl Fn() + 'static) {
    on_arg(name, move |_, _| f());
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::rc::Rc;

    /// A timer that comes due again inside its own callback (a modal dialog's nested loop) runs once, and its
    /// closure is freed once.
    #[test]
    fn reentrant_timer_runs_once() {
        let calls = Rc::new(std::cell::Cell::new(0));
        let freed = Rc::new(std::cell::Cell::new(0));
        struct OnDrop(Rc<std::cell::Cell<i32>>);
        impl Drop for OnDrop {
            fn drop(&mut self) {
                self.0.set(self.0.get() + 1);
            }
        }
        let guard = OnDrop(freed.clone());
        let c = calls.clone();
        let data: Rc<std::cell::Cell<*mut c_void>> = Rc::new(std::cell::Cell::new(std::ptr::null_mut()));
        let d2 = data.clone();
        let f = move || {
            let _keep = &guard;
            c.set(c.get() + 1);
            // the nested loop fires the same timer while this call runs
            unsafe { run_timer(R_INVALID_ID, d2.get()) };
            false
        };
        let boxed = Box::new(TimerBox { f: std::cell::UnsafeCell::new(Box::new(f)), running: std::cell::Cell::new(false), ctx: Ctx::Poll, key: std::cell::Cell::new(R_INVALID_ID) });
        let ptr = Box::into_raw(boxed) as *mut c_void;
        data.set(ptr);
        unsafe { run_timer(R_INVALID_ID, ptr) };
        assert_eq!(calls.get(), 1);
        assert_eq!(freed.get(), 1);
    }
}
