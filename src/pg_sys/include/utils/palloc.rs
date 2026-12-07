//! Twins of the macros in src/include/utils/palloc.h.

use core::ffi::*;
use core::mem::size_of;

use crate::*;

/// `#define palloc_object(type) ((type *) palloc(sizeof(type)))`
///
/// Allocate space for one object of type "type"
#[inline(always)]
pub unsafe fn palloc_object<T>() -> *mut T {
    palloc(size_of::<T>()).cast()
}

/// `#define palloc0_object(type) ((type *) palloc0(sizeof(type)))`
#[inline(always)]
pub unsafe fn palloc0_object<T>() -> *mut T {
    palloc0(size_of::<T>()).cast()
}

/// `#define palloc_array(type, count) ((type *) palloc_mul(sizeof(type), count))`
///
/// Allocate space for "count" objects of type "type"
///
/// `count` is converted to Size by the call to palloc_mul(); the caller
/// writes that conversion.
#[inline(always)]
pub unsafe fn palloc_array<T>(count: Size) -> *mut T {
    palloc_mul(size_of::<T>(), count).cast()
}

/// `#define palloc0_array(type, count) ((type *) palloc0_mul(sizeof(type), count))`
#[inline(always)]
pub unsafe fn palloc0_array<T>(count: Size) -> *mut T {
    palloc0_mul(size_of::<T>(), count).cast()
}

/// `#define palloc_array_extended(type, count, flags) ((type *) palloc_mul_extended(sizeof(type), count, flags))`
///
/// `count` is converted to Size by the call to palloc_mul_extended(); the
/// caller writes that conversion.
#[inline(always)]
pub unsafe fn palloc_array_extended<T>(count: Size, flags: c_int) -> *mut T {
    palloc_mul_extended(size_of::<T>(), count, flags).cast()
}

/// `#define repalloc_array(pointer, type, count) ((type *) repalloc_mul(pointer, sizeof(type), count))`
///
/// `count` is converted to Size by the call to repalloc_mul(); the caller
/// writes that conversion.
#[inline(always)]
pub unsafe fn repalloc_array<T>(pointer: *mut T, count: Size) -> *mut T {
    repalloc_mul(pointer.cast(), size_of::<T>(), count).cast()
}

/// `#define repalloc_array_extended(pointer, type, count, flags) ((type *) repalloc_mul_extended(pointer, sizeof(type), count, flags))`
///
/// `count` is converted to Size by the call to repalloc_mul_extended(); the
/// caller writes that conversion.
#[inline(always)]
pub unsafe fn repalloc_array_extended<T>(pointer: *mut T, count: Size, flags: c_int) -> *mut T {
    repalloc_mul_extended(pointer.cast(), size_of::<T>(), count, flags).cast()
}

/// `#define repalloc0_array(pointer, type, oldcount, count) ((type *) repalloc0(pointer, mul_size(sizeof(type), oldcount), mul_size(sizeof(type), count)))`
///
/// `oldcount` and `count` are converted to Size by the calls to mul_size();
/// the caller writes those conversions.
#[inline(always)]
pub unsafe fn repalloc0_array<T>(pointer: *mut T, oldcount: Size, count: Size) -> *mut T {
    repalloc0(
        pointer.cast(),
        mul_size(size_of::<T>(), oldcount),
        mul_size(size_of::<T>(), count),
    )
    .cast()
}

/// ```c
/// static inline MemoryContext
/// MemoryContextSwitchTo(MemoryContext context)
/// ```
#[inline(always)]
pub unsafe fn MemoryContextSwitchTo(context: MemoryContext) -> MemoryContext {
    let old: MemoryContext = CurrentMemoryContext;

    CurrentMemoryContext = context;
    old
}

/// `extern char *psprintf(const char *fmt, ...) pg_attribute_printf(1, 2);`
///
/// sprintf into a palloc'd buffer.  The function is in psprintf.c; this is
/// its call with the arguments checked against the format at compile time,
/// which is what pg_attribute_printf gives the C (see printf.rs).  Used as
/// `psprintf!("format", args...)`, `psprintf!(_("format"), args...)` where
/// the C translates the format with `_()`, or
/// `psprintf!(ngettext("singular", "plural", n as c_ulong), args...)` where
/// the C chooses it with `ngettext()` (libpq/crypt.c): the arguments are
/// checked against the plural format, which decides how each is passed, and
/// the singular format must take the same ones (as for appendStringInfo!).
#[macro_export]
macro_rules! psprintf {
    (ngettext($fmt_singular:literal, $fmt_plural:literal, $n:expr $(,)?)
     $(, $arg:expr)* $(,)?) => {{
        const __PG_FMT: $crate::printf::Parsed = $crate::printf::parse($fmt_plural);
        const _: () = $crate::printf::check_count(
            &__PG_FMT,
            0usize $(+ $crate::__pg_one!($arg))*,
        );
        const _: () = $crate::printf::check_same(
            &$crate::printf::parse($fmt_singular),
            &__PG_FMT,
        );
        $crate::__pg_psprintf_ngettext!(
            (
                $crate::ngettext(
                    ::core::concat!($fmt_singular, "\0").as_ptr().cast::<::core::ffi::c_char>(),
                    ::core::concat!($fmt_plural, "\0").as_ptr().cast::<::core::ffi::c_char>(),
                    $n,
                )
            )
            (0usize) () $($arg),*)
    }};
    ($($args:tt)+) => {
        $crate::__pg_printf!(($crate::psprintf) () $($args)+)
    };
}

/// The argument conversions of `psprintf!` with an `ngettext()` format, as
/// `__pg_printf!` does them for a literal one.
#[macro_export]
#[doc(hidden)]
macro_rules! __pg_psprintf_ngettext {
    (($fmt:expr) ($idx:expr) ($($done:expr,)*)) => {
        $crate::psprintf($fmt, $($done,)*)
    };
    (($fmt:expr) ($idx:expr) ($($done:expr,)*) $head:expr $(, $rest:expr)*) => {
        $crate::__pg_psprintf_ngettext!(($fmt) ($idx + 1usize)
            (
                $($done,)*
                <_ as $crate::printf::PrintfArg<{ __PG_FMT.kinds[$idx] }>>::into_abi($head),
            )
            $($rest),*)
    };
}

/* added by c3 */

unsafe extern "C" {
    /// ```c
    /// extern size_t pvsnprintf(char *buf, size_t len, const char *fmt, va_list args) pg_attribute_printf(3, 0);
    /// ```
    ///
    /// Bound by hand (the name is in BLOCKLIST in build.rs) with the C
    /// `va_list` as `core::ffi::VaList`, as appendStringInfoVA is (see
    /// include/lib/stringinfo.rs).  common/psprintf.rs defines it with the
    /// same type, which its check ties to this declaration; nothing checks
    /// this declaration against the header, its reviewer does.
    pub fn pvsnprintf(buf: *mut c_char, len: usize, fmt: *const c_char, args: VaList<'_>) -> usize;
}
