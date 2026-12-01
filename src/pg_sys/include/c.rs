//! Twins of macros in src/include/c.h and src/include/postgres_ext.h.

use core::ffi::c_char;

use crate::{ASSERT_CHECKING, Oid, libc, uint32};

/// `#define InvalidOid ((Oid) 0)`
pub const InvalidOid: Oid = 0;

/// Historical names for limits in <stdint.h>.
///
/// `#define PG_UINT32_MAX UINT32_MAX`
pub const PG_UINT32_MAX: uint32 = 0xffffffff;

/// Assert
///      Generates a fatal exception if the given condition is false.
///
/// Compiled in or out with the C side's USE_ASSERT_CHECKING, not with the
/// Cargo profile.  As in C, the condition is not evaluated when assertions
/// are off.
#[macro_export]
macro_rules! Assert {
    ($condition:expr) => {
        if $crate::ASSERT_CHECKING && !($condition) {
            $crate::ExceptionalCondition(
                ::core::concat!(::core::stringify!($condition), "\0")
                    .as_ptr()
                    .cast::<::core::ffi::c_char>(),
                $crate::__pg_file!(),
                ::core::line!() as ::core::ffi::c_int,
            )
        }
    };
}

/// `__FILE__` as a C string.
#[macro_export]
#[doc(hidden)]
macro_rules! __pg_file {
    () => {
        ::core::concat!(::core::file!(), "\0")
            .as_ptr()
            .cast::<::core::ffi::c_char>()
    };
}

/// pg_unreachable
///
/// Tells the compiler a point cannot be reached.  In assert-enabled builds
/// it aborts instead, as the C macro does.
#[inline(always)]
pub unsafe fn pg_unreachable() -> ! {
    if ASSERT_CHECKING {
        libc::abort()
    } else {
        core::hint::unreachable_unchecked()
    }
}

/// Hints to the compiler about the likelihood of a branch. Both likely() and
/// unlikely() return the boolean value of the contained expression.
///
/// `#define unlikely(x) __builtin_expect((x) != 0, 0)`
///
/// The `!= 0` is written by the caller when `x` is not already a boolean.
#[inline(always)]
pub fn unlikely(x: bool) -> bool {
    if x {
        core::hint::cold_path();
    }
    x
}

/// Max
///      Return the maximum of two numbers.
///
/// `#define Max(x, y) ((x) > (y) ? (x) : (y))`
///
/// The C macro's result has the type its two arguments are brought to by the
/// usual arithmetic conversions.  The twin takes both in that type: the
/// caller writes the conversions out, as for any other C operator.
#[inline(always)]
pub fn Max<T: PartialOrd>(x: T, y: T) -> T {
    if x > y { x } else { y }
}

/// Min
///      Return the minimum of two numbers.
///
/// `#define Min(x, y) ((x) < (y) ? (x) : (y))`
///
/// See Max for how the operands' types are handled.
#[inline(always)]
pub fn Min<T: PartialOrd>(x: T, y: T) -> T {
    if x < y { x } else { y }
}

/// `#define SQL_STR_DOUBLE(ch, escape_backslash)`
#[inline(always)]
pub fn SQL_STR_DOUBLE(ch: c_char, escape_backslash: bool) -> bool {
    ch == b'\'' as c_char || (ch == b'\\' as c_char && escape_backslash)
}

/// Check at compile time that a ported function has exactly the type its C
/// header declares for it.
///
/// A ported function replaces a C function that C callers were compiled
/// against, so its signature must not drift from the declaration in the
/// header.  Write one line per exported function, with one `_` per parameter:
///
/// ```ignore
/// pg_check_decl!(pairingheap_add(_, _));
/// ```
///
/// The function must be declared in a header listed in wrapper.h.
#[macro_export]
macro_rules! pg_check_decl {
    ($name:ident ( $($param:tt),* )) => {
        const _: () = {
            #[allow(dead_code, clippy::type_complexity)]
            fn check() {
                let _: [unsafe extern "C" fn($($param),*) -> _; 2] = [$crate::$name, $name];
            }
        };
    };
}
