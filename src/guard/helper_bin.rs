//! `neximus-guard-helper`: the root helper of the guard as a small program of its own (std and libc only), the one
//! copied to /usr/local/libexec and run through pkexec. All of it is in helper.rs.
#[path = "helper.rs"]
mod helper;

fn main() {
    std::process::exit(helper::run());
}
