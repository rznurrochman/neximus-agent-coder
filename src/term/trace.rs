//! Timing of the terminal, for NEXIMUS_TERM_TRACE=1: when a key was sent, when the program's answer arrived, when
//! the UI thread took it and when the frame that shows it was painted. Prints one line per key that got an answer.
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::LazyLock;
use std::time::Instant;

static ON: LazyLock<bool> = LazyLock::new(|| std::env::var_os("NEXIMUS_TERM_TRACE").is_some());
static BASE: LazyLock<Instant> = LazyLock::new(Instant::now);
static KEY: AtomicI64 = AtomicI64::new(0);
static OUT: AtomicI64 = AtomicI64::new(0);
static UI: AtomicI64 = AtomicI64::new(0);

fn now() -> i64 {
    BASE.elapsed().as_micros() as i64
}

pub fn key() {
    if *ON {
        KEY.store(now(), Ordering::Relaxed);
        OUT.store(0, Ordering::Relaxed);
        UI.store(0, Ordering::Relaxed);
    }
}

pub fn output() {
    if *ON && KEY.load(Ordering::Relaxed) > 0 && OUT.load(Ordering::Relaxed) == 0 {
        OUT.store(now(), Ordering::Relaxed);
    }
}

pub fn ui() {
    if *ON && OUT.load(Ordering::Relaxed) > 0 && UI.load(Ordering::Relaxed) == 0 {
        UI.store(now(), Ordering::Relaxed);
    }
}

/// After a paint that took `paint_us`.
pub fn painted(start: i64) {
    if !*ON {
        return;
    }
    let (k, o, u) = (KEY.load(Ordering::Relaxed), OUT.load(Ordering::Relaxed), UI.load(Ordering::Relaxed));
    let end = now();
    if k > 0 && o > 0 && u > 0 && start >= u {
        eprintln!(
            "term-trace: key→output {:.2} ms, output→ui {:.2} ms, ui→paint {:.2} ms, paint {:.2} ms, total {:.2} ms",
            (o - k) as f64 / 1000.0,
            (u - o) as f64 / 1000.0,
            (start - u) as f64 / 1000.0,
            (end - start) as f64 / 1000.0,
            (end - k) as f64 / 1000.0
        );
        KEY.store(0, Ordering::Relaxed);
    } else if start > 0 {
        static LAST: AtomicI64 = AtomicI64::new(0);
        let gap = start - LAST.swap(start, Ordering::Relaxed);
        let mut st: raven::RFrameStats = unsafe { std::mem::zeroed() };
        unsafe { raven::Rwindow_get_frame_stats(crate::app::window(), &mut st) };
        eprintln!(
            "term-trace: frame gap {:.1} ms paint {:.2} ms | window layout {:.2} paint {:.2} render {:.2} ms, widgets {}, draws {}, backdrops {}, frame {}",
            gap as f64 / 1000.0,
            (end - start) as f64 / 1000.0,
            st.layout_ms,
            st.paint_ms,
            st.render_ms,
            st.widget_count,
            st.draw_call_count,
            st.backdrop_count,
            st.frame_index
        );
    }
}

pub fn start() -> i64 {
    if *ON {
        now()
    } else {
        0
    }
}
