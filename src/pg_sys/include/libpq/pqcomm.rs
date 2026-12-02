//! Twins of the macros in src/include/libpq/pqcomm.h.
//!
//! The protocol-version macros take whatever integer type the caller passes,
//! as the C's do: `PG_PROTOCOL_MAJOR(proto)` computes in uint32 for a
//! ProtocolVersion and `PG_PROTOCOL_MAJOR(PG_PROTOCOL_EARLIEST)` in int.

use core::ffi::*;
use core::ops::{BitAnd, BitOr, Shl, Shr};

use crate::*;

/// If a backend supports version m.n of the protocol it must actually support
/// versions m.[0..n].  Backend support for version m-1 can be dropped after a
/// `reasonable' length of time.
///
/// `#define PG_PROTOCOL_MAJOR(v) ((v) >> 16)`
#[inline(always)]
pub fn PG_PROTOCOL_MAJOR<T: Shr<c_int, Output = T>>(v: T) -> T {
    v >> 16
}

/// `#define PG_PROTOCOL_MINOR(v) ((v) & 0x0000ffff)`
///
/// The constant is an int, converted to the operand's type by the usual
/// arithmetic conversions, which `From<u16>` does for every type the twin
/// is called with.
#[inline(always)]
pub fn PG_PROTOCOL_MINOR<T: BitAnd<Output = T> + From<u16>>(v: T) -> T {
    v & T::from(0x0000ffff)
}

/// `#define PG_PROTOCOL(m,n) (((m) << 16) | (n))`
#[inline(always)]
pub fn PG_PROTOCOL<T: Shl<c_int, Output = T> + BitOr<Output = T>>(m: T, n: T) -> T {
    (m << 16) | n
}

/* the constants built with PG_PROTOCOL() are ints, as bindgen gives them */
const _: () = assert!(PG_PROTOCOL_EARLIEST == (3 << 16));
const _: () = assert!(PG_PROTOCOL_LATEST == ((3 << 16) | 2));
const _: () = assert!(CANCEL_REQUEST_CODE == ((1234 << 16) | 5678));
