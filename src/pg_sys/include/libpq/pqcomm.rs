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

/// ```c
/// #define UNIXSOCK_PATH(path, port, sockdir) \
///        (AssertMacro(sockdir), \
///         AssertMacro(*(sockdir) != '\0'), \
///         snprintf(path, sizeof(path), "%s/.s.PGSQL.%d", \
///                  (sockdir), (port)))
/// ```
///
/// `path` is an array in every caller, so `sizeof(path)` is its length: the
/// twin takes a pointer to the array.  `port` is passed through the
/// variadic snprintf(), so it arrives as an int whatever its declared type.
/// The value of the comma expression is snprintf()'s.
#[inline(always)]
pub unsafe fn UNIXSOCK_PATH<const N: usize>(
    path: *mut [c_char; N],
    port: c_int,
    sockdir: *const c_char,
) -> c_int {
    crate::Assert!(!sockdir.is_null());
    crate::Assert!(*sockdir != b'\0' as c_char);
    crate::snprintf!(path.cast::<c_char>(), N, "%s/.s.PGSQL.%d", sockdir, port)
}

/// The maximum workable length of a socket path is what will fit into
/// struct sockaddr_un.  This is usually only 100 or so bytes :-(.
///
/// For consistency, always pass a MAXPGPATH-sized buffer to UNIXSOCK_PATH(),
/// then complain if the resulting string is >= UNIXSOCK_PATH_BUFLEN bytes.
/// (Because the standard API for getaddrinfo doesn't allow it to complain in
/// a useful way when the socket pathname is too long, we have to test for
/// this explicitly, instead of just letting the subroutine return an error.)
///
/// `#define UNIXSOCK_PATH_BUFLEN sizeof(((struct sockaddr_un *) NULL)->sun_path)`
///
/// A size_t; bindgen gives an int (BLOCKLIST).  The struct comes from the
/// system headers (SYSTEM_ALLOWLIST): 104 bytes on macOS, 108 in glibc.
pub const UNIXSOCK_PATH_BUFLEN: usize = {
    let un: sockaddr_un = unsafe { core::mem::zeroed() };
    core::mem::size_of_val(&un.sun_path)
};

/// ```c
/// #define PG_ALPN_PROTOCOL "postgresql"
/// #define PG_ALPN_PROTOCOL_VECTOR { 10, 'p','o','s','t','g','r','e','s','q','l' }
/// ```
///
/// "The #define can be used to initialize a char[] vector to use directly
/// in the API."  Bindgen evaluates the braced list as a comma expression
/// (BLOCKLIST in build.rs); the twin is the array it initializes in
/// libpq/be-secure-openssl.c (`static const unsigned char alpn_protos[]`):
/// the length byte, then the name, checked below against PG_ALPN_PROTOCOL.
pub const PG_ALPN_PROTOCOL_VECTOR: [c_uchar; 11] = [
    10, b'p', b'o', b's', b't', b'g', b'r', b'e', b's', b'q', b'l',
];

const _: () = {
    let name = PG_ALPN_PROTOCOL.to_bytes();
    assert!(PG_ALPN_PROTOCOL_VECTOR[0] as usize == name.len());
    assert!(PG_ALPN_PROTOCOL_VECTOR.len() == 1 + name.len());
    let mut i = 0;
    while i < name.len() {
        assert!(PG_ALPN_PROTOCOL_VECTOR[1 + i] == name[i]);
        i += 1;
    }
};
