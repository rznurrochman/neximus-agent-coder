//! The POSIX interface the shared code is written against: libc and std's unix extensions, on every platform.
//!
//! The code says `use crate::os::posix::libc;` and `crate::os::posix::fs::PermissionsExt` (net, process, io, fd,
//! ffi) where it would say `libc` and `std::os::unix`. On Unix (the Linux desktop, the server, Android) these are libc
//! and std's extensions themselves: nothing changes there. On Windows they are the same names with the Windows meaning
//! where there is one (src/os/win/posix.rs: a kill ends the process, poll waits on sockets, a unix socket is an
//! AF_UNIX socket of Windows 10 and later) and a harmless value where there is none (a file's mode, a user id).
//!
//! Code that has no Windows meaning at all (inotify, cgroups, /proc, pidfds) is not stubbed here: it is behind
//! `#[cfg(unix)]` where it is, with its Windows side next to it (docs/windows.md lists them).

#[cfg(unix)]
pub use ::libc;
#[cfg(unix)]
pub use std::os::fd;
#[cfg(unix)]
pub use std::os::unix::{ffi, fs, io, net, process};

#[cfg(windows)]
pub use super::win::posix::{fd, ffi, fs, io, libc, net, process};
