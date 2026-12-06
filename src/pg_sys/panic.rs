//! What a Rust panic does in server code: the body of the panic handler
//! of `postgres` (src/backend/crate.rs) and of every loadable module built
//! from Rust (each module's crate.rs), which install it with
//! `pg_sys::pg_panic_handler!();`.
//!
//! Not a twin of anything in the C headers.  Moved here from
//! src/backend/crate.rs unchanged (added by m1), so that a module, which
//! must have a panic handler of its own (it is a static library, linked
//! without the backend's crates), reports a panic exactly as the server
//! does.  It holds no state, so it does not matter that a module has its
//! own copy of it: each copy writes the same line to stderr and aborts.

use core::ffi::{c_char, c_int};
use core::fmt::Write;
use core::panic::PanicInfo;

use crate::libc::{abort, getpid};

/// A fixed-size, always NUL-terminated buffer to format into.  Output that
/// does not fit is truncated.  Allocating is not an option here.
struct CBuf<const N: usize> {
    buf: [u8; N],
    len: usize,
}

impl<const N: usize> CBuf<N> {
    fn new() -> Self {
        CBuf {
            buf: [0; N],
            len: 0,
        }
    }

    fn as_ptr(&self) -> *const c_char {
        self.buf.as_ptr().cast()
    }
}

impl<const N: usize> Write for CBuf<N> {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        for &b in s.as_bytes() {
            if self.len + 1 >= N {
                break;
            }
            /* a NUL inside the message would end it early; show it instead */
            self.buf[self.len] = if b == 0 { b'?' } else { b };
            self.len += 1;
        }
        Ok(())
    }
}

/// A Rust panic in the backend is handled like a failed Assert: report it on
/// stderr in the format ExceptionalCondition() uses and abort, which makes
/// the postmaster restart the cluster.
///
/// Panics must never unwind.  Frames between here and the nearest PG_TRY are
/// a mix of C and Rust, and error recovery is done with longjmp().
pub fn rust_panic(info: &PanicInfo) -> ! {
    let mut message = CBuf::<512>::new();
    let _ = write!(message, "{}", info.message());

    let mut file = CBuf::<256>::new();
    let mut line: c_int = 0;
    if let Some(location) = info.location() {
        let _ = file.write_str(location.file());
        line = location.line() as c_int;
    }

    unsafe {
        crate::write_stderr(
            c"TRAP: Rust panic: \"%s\", File: \"%s\", Line: %d, PID: %d\n".as_ptr(),
            message.as_ptr(),
            file.as_ptr(),
            line,
            getpid(),
        );
        abort()
    }
}

/// Defines the crate's `#[panic_handler]` as `rust_panic()`.  Written once
/// in the crate root of `postgres`'s Rust library and of each module crate.
#[macro_export]
macro_rules! pg_panic_handler {
    () => {
        #[panic_handler]
        fn panic(info: &::core::panic::PanicInfo) -> ! {
            $crate::panic::rust_panic(info)
        }
    };
}
