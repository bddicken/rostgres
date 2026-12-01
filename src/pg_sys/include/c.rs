//! Twins of macros in src/include/c.h and src/include/postgres_ext.h.

use core::ffi::*;

use crate::*;

/// `#define InvalidOid ((Oid) 0)`
pub const InvalidOid: Oid = 0;

/// `#define OidIsValid(objectId)  ((bool) ((objectId) != InvalidOid))`
#[inline(always)]
pub fn OidIsValid(objectId: Oid) -> bool {
    objectId != InvalidOid
}

/// Historical names for limits in <stdint.h>.
///
/// `#define PG_UINT32_MAX UINT32_MAX`
pub const PG_UINT32_MAX: uint32 = 0xffffffff;
/// 64-bit integers
///
/// `#define UINT64CONST(x) UINT64_C(x)`
///
/// The C macro pastes a suffix onto a literal to give it a 64-bit unsigned
/// type.  The twin gets the same effect from its parameter type: a literal
/// passed to it is typed as `uint64`.  It is a `const fn` because the C uses
/// it in constant expressions.
#[inline(always)]
pub const fn UINT64CONST(x: uint64) -> uint64 {
    x
}

/// `#define NameStr(name) ((name).data)`
///
/// The C macro takes a NameData lvalue and yields its `data` array, which
/// then decays to a `char *`.  The twin takes the address of the NameData:
/// `NameStr(*name)` is written `NameStr(name)`.
#[inline(always)]
pub unsafe fn NameStr(name: *const NameData) -> *mut c_char {
    (&raw const (*name).data).cast::<c_char>().cast_mut()
}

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

/// `#define TYPEALIGN(ALIGNVAL,LEN) (((uintptr_t) (LEN) + ((ALIGNVAL) - 1)) & ~((uintptr_t) ((ALIGNVAL) - 1)))`
///
/// NOTE: TYPEALIGN will not work if ALIGNVAL is not a power of 2.
///
/// The C macro accepts an alignment of any integer type and a length or a
/// pointer.  The twin takes both as uintptr_t, which is what the macro
/// converts them to; the caller writes that conversion.  For every positive
/// alignment the result is the C's.
#[inline(always)]
pub const fn TYPEALIGN(ALIGNVAL: usize, LEN: usize) -> usize {
    LEN.wrapping_add(ALIGNVAL.wrapping_sub(1)) & !(ALIGNVAL.wrapping_sub(1))
}

/// `#define SHORTALIGN(LEN) TYPEALIGN(ALIGNOF_SHORT, (LEN))`
///
/// ALIGNOF_SHORT is a plain int in pg_config.h.  As for TYPEALIGN, the
/// result is a uintptr_t and the caller writes the conversion of LEN to it.
#[inline(always)]
pub const fn SHORTALIGN(LEN: usize) -> usize {
    TYPEALIGN(ALIGNOF_SHORT as usize, LEN)
}

/// `#define MAXALIGN(LEN) TYPEALIGN(MAXIMUM_ALIGNOF, (LEN))`
#[inline(always)]
pub const fn MAXALIGN(LEN: usize) -> usize {
    TYPEALIGN(MAXIMUM_ALIGNOF as usize, LEN)
}

/// `#define IS_HIGHBIT_SET(ch) ((unsigned char)(ch) & HIGHBIT)`
///
/// The result is an int, as the C expression is: HIGHBIT or zero.  Callers
/// that use it as a condition write `!= 0`.
///
/// The C macro takes any integer and casts it; the twin takes a `char`,
/// which is what it is used on.
#[inline(always)]
pub fn IS_HIGHBIT_SET(ch: c_char) -> c_int {
    (ch as c_uchar as c_int) & HIGHBIT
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

/// Thin wrappers that convert strings to exactly 64-bit integers, matching our
/// definition of int64.  (For the naming, compare that POSIX has
/// strtoimax()/strtoumax() which return intmax_t/uintmax_t.)
///
/// ```c
/// #if SIZEOF_LONG == 8
/// #define strtou64(str, endptr, base) ((uint64) strtoul(str, endptr, base))
/// #elif SIZEOF_LONG_LONG == 8
/// #define strtou64(str, endptr, base) ((uint64) strtoull(str, endptr, base))
/// #else
/// #error "cannot find integer type of the same size as int64_t"
/// #endif
/// ```
///
/// SIZEOF_LONG is a value in pg_config.h, not a defined-or-not symbol, so the
/// `#if` is written as a test of the size of `c_ulong`, which is what
/// SIZEOF_LONG measures; the `#error` is the assertion below.  The test is a
/// constant, so only the taken branch is compiled into the code.
#[inline(always)]
pub unsafe fn strtou64(str: *const c_char, endptr: *mut *mut c_char, base: c_int) -> uint64 {
    if size_of::<c_ulong>() == 8 {
        crate::libc::strtoul(str, endptr, base) as uint64
    } else {
        crate::libc::strtoull(str, endptr, base) as uint64
    }
}

const _: () = assert!(
    size_of::<c_ulong>() == 8 || size_of::<c_ulonglong>() == 8,
    "cannot find integer type of the same size as int64_t"
);
