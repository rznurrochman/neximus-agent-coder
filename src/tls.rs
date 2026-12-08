//! Thread-local values for the Android app.
//!
//! Rust's std keeps each `thread_local!` static of an Android build in a pthread key of its own, and Android gives a
//! process about 128 of them: this program declares over 300 (the state of every menu), so opening enough menus
//! aborted the app ("lazy_init" in std's key code). On Android, `thread_local!` is this module's macro instead
//! (src/main.rs declares it before every other module): the same syntax and the same methods (`with`, `try_with`,
//! `with_borrow`, `with_borrow_mut`, `set`, `get`, `take`, `replace`), with every value in the slots of ONE std
//! thread-local. The desktop keeps std's.
#![allow(dead_code)]
use std::any::Any;
use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicUsize, Ordering};

/// `thread_local! { [#[attr]] [pub] static NAME: Type = init; ... }`, as std's.
#[cfg(target_os = "android")]
macro_rules! thread_local {
    () => {};
    // (`= const { ... }`: edition 2021's `expr` fragment does not take a const block)
    ($(#[$attr:meta])* $vis:vis static $name:ident : $t:ty = const $init:block ; $($rest:tt)*) => {
        $(#[$attr])* $vis static $name: $crate::tls::Local<$t> = $crate::tls::Local::new(|| $init);
        thread_local!($($rest)*);
    };
    ($(#[$attr:meta])* $vis:vis static $name:ident : $t:ty = const $init:block) => {
        $(#[$attr])* $vis static $name: $crate::tls::Local<$t> = $crate::tls::Local::new(|| $init);
    };
    ($(#[$attr:meta])* $vis:vis static $name:ident : $t:ty = $init:expr ; $($rest:tt)*) => {
        $(#[$attr])* $vis static $name: $crate::tls::Local<$t> = $crate::tls::Local::new(|| $init);
        thread_local!($($rest)*);
    };
    ($(#[$attr:meta])* $vis:vis static $name:ident : $t:ty = $init:expr) => {
        $(#[$attr])* $vis static $name: $crate::tls::Local<$t> = $crate::tls::Local::new(|| $init);
    };
}

/// One thread-local value: its slot number (given on first use, the same on every thread) and how to make it.
pub struct Local<T: 'static> {
    init: fn() -> T,
    slot: AtomicUsize,
}

// (the value itself is never shared: each thread has its own, in its own slots)
unsafe impl<T: 'static> Sync for Local<T> {}

/// The value could not be reached: its thread is ending (as std's AccessError).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AccessError;

impl std::fmt::Display for AccessError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("already destroyed")
    }
}

impl std::error::Error for AccessError {}

static NEXT: AtomicUsize = AtomicUsize::new(1);

std::thread_local! {
    /// every value of this thread, boxed (their addresses stay when the list grows)
    static SLOTS: RefCell<Vec<Option<Box<dyn Any>>>> = const { RefCell::new(Vec::new()) };
}

impl<T: 'static> Local<T> {
    pub const fn new(init: fn() -> T) -> Local<T> {
        Local { init, slot: AtomicUsize::new(0) }
    }

    fn index(&self) -> usize {
        let s = self.slot.load(Ordering::Acquire);
        if s != 0 {
            return s - 1;
        }
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        match self.slot.compare_exchange(0, n, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => n - 1,
            Err(cur) => cur - 1,
        }
    }

    /// This thread's value (made on first use), or None while the thread ends.
    fn ptr(&'static self) -> Option<*const T> {
        let i = self.index();
        let found = SLOTS.try_with(|s| s.borrow().get(i).and_then(|v| v.as_ref()).and_then(|b| b.downcast_ref::<T>()).map(|v| v as *const T)).ok()?;
        if found.is_some() {
            return found;
        }
        // made without the list borrowed: the initializer may use other thread-locals
        let value: Box<dyn Any> = Box::new((self.init)());
        SLOTS
            .try_with(|s| {
                let mut s = s.borrow_mut();
                if s.len() <= i {
                    s.resize_with(i + 1, || None);
                }
                // (an initializer that used this same value made it already: that one stays)
                if s[i].is_none() {
                    s[i] = Some(value);
                }
                s[i].as_ref().and_then(|b| b.downcast_ref::<T>()).map(|v| v as *const T)
            })
            .ok()
            .flatten()
    }

    pub fn try_with<R>(&'static self, f: impl FnOnce(&T) -> R) -> Result<R, AccessError> {
        match self.ptr() {
            // SAFETY: the box lives in this thread's slots until the thread ends, and is never removed before
            Some(p) => Ok(f(unsafe { &*p })),
            None => Err(AccessError),
        }
    }

    /// As std's; while the thread ends (another value's destructor), a fresh value instead of a panic.
    pub fn with<R>(&'static self, f: impl FnOnce(&T) -> R) -> R {
        match self.ptr() {
            Some(p) => f(unsafe { &*p }),
            None => f(&(self.init)()),
        }
    }
}

impl<T: 'static> Local<RefCell<T>> {
    pub fn with_borrow<R>(&'static self, f: impl FnOnce(&T) -> R) -> R {
        self.with(|c| f(&c.borrow()))
    }
    pub fn with_borrow_mut<R>(&'static self, f: impl FnOnce(&mut T) -> R) -> R {
        self.with(|c| f(&mut c.borrow_mut()))
    }
    pub fn set(&'static self, value: T) {
        self.with(|c| *c.borrow_mut() = value)
    }
    pub fn replace(&'static self, value: T) -> T {
        self.with(|c| c.replace(value))
    }
    pub fn take(&'static self) -> T
    where
        T: Default,
    {
        self.with(|c| c.take())
    }
}

impl<T: 'static> Local<Cell<T>> {
    pub fn set(&'static self, value: T) {
        self.with(|c| c.set(value))
    }
    pub fn get(&'static self) -> T
    where
        T: Copy,
    {
        self.with(|c| c.get())
    }
    pub fn replace(&'static self, value: T) -> T {
        self.with(|c| c.replace(value))
    }
    pub fn take(&'static self) -> T
    where
        T: Default,
    {
        self.with(|c| c.take())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    static COUNT: Local<Cell<u32>> = Local::new(|| Cell::new(7));
    static LIST: Local<RefCell<Vec<String>>> = Local::new(|| RefCell::new(Vec::new()));
    static DERIVED: Local<u32> = Local::new(|| COUNT.get() + 1);

    #[test]
    fn values_per_thread_and_methods() {
        assert_eq!(COUNT.get(), 7);
        COUNT.set(9);
        assert_eq!(COUNT.replace(10), 9);
        LIST.with_borrow_mut(|l| l.push("a".into()));
        assert_eq!(LIST.with_borrow(|l| l.len()), 1);
        // an initializer that reads another value
        assert_eq!(DERIVED.with(|d| *d), 11);
        std::thread::spawn(|| {
            assert_eq!(COUNT.get(), 7, "each thread has its own");
            assert!(LIST.with_borrow(|l| l.is_empty()));
        })
        .join()
        .unwrap();
        assert_eq!(LIST.take(), vec!["a".to_string()]);
        assert_eq!(COUNT.take(), 10);
        assert!(COUNT.try_with(|c| c.get()).is_ok());
    }

    #[test]
    fn many_values_need_one_key() {
        // more values than Android's 128 keys
        static MANY: [Local<Cell<usize>>; 300] = [const { Local::new(|| Cell::new(0)) }; 300];
        for (i, l) in MANY.iter().enumerate() {
            l.set(i);
        }
        assert!(MANY.iter().enumerate().all(|(i, l)| l.get() == i));
    }
}
