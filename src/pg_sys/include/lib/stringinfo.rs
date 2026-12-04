//! Twins for src/include/lib/stringinfo.h.

use core::ffi::*;

use crate::*;

/// initReadOnlyStringInfo
/// Initialize a StringInfoData struct from an existing string without copying
/// the string.
///
/// ```c
/// static inline void
/// initReadOnlyStringInfo(StringInfo str, char *data, int len)
/// {
///     str->data = data;
///     str->len = len;
///     str->maxlen = 0;            /* read-only */
///     str->cursor = 0;
/// }
/// ```
#[inline(always)]
pub unsafe fn initReadOnlyStringInfo(str: StringInfo, data: *mut c_char, len: c_int) {
    (*str).data = data;
    (*str).len = len;
    (*str).maxlen = 0; /* read-only */
    (*str).cursor = 0;
}

/// appendStringInfoCharMacro
/// As above, but a macro for even more speed where it matters.
/// Caution: str argument will be evaluated multiple times.
///
/// ```c
/// #define appendStringInfoCharMacro(str,ch) \
///     (((str)->len + 1 >= (str)->maxlen) ? \
///      appendStringInfoChar(str, ch) : \
///      (void)((str)->data[(str)->len] = (ch), (str)->data[++(str)->len] = '\0'))
/// ```
///
/// The arithmetic is in int, as in C.
#[inline(always)]
pub unsafe fn appendStringInfoCharMacro(str: StringInfo, ch: c_char) {
    if (*str).len.wrapping_add(1) >= (*str).maxlen {
        appendStringInfoChar(str, ch);
    } else {
        *(*str).data.offset((*str).len as isize) = ch;
        (*str).len = (*str).len.wrapping_add(1);
        *(*str).data.offset((*str).len as isize) = b'\0' as c_char;
    }
}

/// ```c
/// extern void appendStringInfo(StringInfo str, const char *fmt,...)
///     pg_attribute_printf(2, 3);
/// ```
///
/// Format text data under the control of fmt (an sprintf-style format string)
/// and append it to whatever is already in str.  The function is in
/// stringinfo.c; this is its call with the arguments checked against the
/// format at compile time, which is what pg_attribute_printf gives the C (see
/// printf.rs).  Used as `appendStringInfo!(str, "format", args...)`, or
/// `appendStringInfo!(str, _("format"), args...)` where the C translates
/// the format with `_()`, or
/// `appendStringInfo!(str, ngettext("singular", "plural", n as c_ulong), args...)`
/// where the C chooses it with `ngettext()`: the arguments are checked
/// against the plural format, which decides how each is passed, and the
/// singular format must take the same ones (as for errmsg_plural!).
#[macro_export]
macro_rules! appendStringInfo {
    ($str:expr, ngettext($fmt_singular:literal, $fmt_plural:literal, $n:expr $(,)?)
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
        $crate::__pg_appendStringInfo_ngettext!(
            ($str)
            (
                $crate::ngettext(
                    ::core::concat!($fmt_singular, "\0").as_ptr().cast::<::core::ffi::c_char>(),
                    ::core::concat!($fmt_plural, "\0").as_ptr().cast::<::core::ffi::c_char>(),
                    $n,
                )
            )
            (0usize) () $($arg),*)
    }};
    ($str:expr, $($args:tt)+) => {
        $crate::__pg_printf!(($crate::appendStringInfo) ($str) $($args)+)
    };
}

/// The argument conversions of `appendStringInfo!` with an `ngettext()`
/// format, as `__pg_printf!` does them for a literal one.
#[macro_export]
#[doc(hidden)]
macro_rules! __pg_appendStringInfo_ngettext {
    (($str:expr) ($fmt:expr) ($idx:expr) ($($done:expr,)*)) => {
        $crate::appendStringInfo($str, $fmt, $($done,)*)
    };
    (($str:expr) ($fmt:expr) ($idx:expr) ($($done:expr,)*) $head:expr $(, $rest:expr)*) => {
        $crate::__pg_appendStringInfo_ngettext!(($str) ($fmt) ($idx + 1usize)
            (
                $($done,)*
                <_ as $crate::printf::PrintfArg<{ __PG_FMT.kinds[$idx] }>>::into_abi($head),
            )
            $($rest),*)
    };
}

/* added by e50 */

unsafe extern "C" {
    /// ```c
    /// extern int appendStringInfoVA(StringInfo str, const char *fmt, va_list args) pg_attribute_printf(2, 0);
    /// ```
    ///
    /// Bound by hand (the name is in BLOCKLIST in build.rs) with the C
    /// `va_list` as `core::ffi::VaList`, which has that type's layout and
    /// ABI on every platform: by value where it is a pointer (arm64 macOS),
    /// by address where it is an array type that decays to one (x86-64
    /// Linux) or a struct (arm64 Linux).  Bindgen's `va_list` is a
    /// different Rust type on each of those, and a `VaList` cannot be
    /// converted to it portably.  A caller passes a `VaList` it owns (a
    /// clone, `va_copy`, of its own list), which the callee consumes as C's
    /// callee consumes its `va_list` argument.
    pub fn appendStringInfoVA(str_: StringInfo, fmt: *const c_char, args: VaList<'_>) -> c_int;
}

/* added by e53 */

/// initStringInfoFromString
/// Initialize a StringInfoData struct from an existing string without copying
/// the string.  'data' must be a valid palloc'd chunk of memory that can have
/// repalloc() called should more space be required during a call to any of the
/// appendStringInfo functions.
///
/// 'data' must be NUL terminated at 'len' bytes.
///
/// ```c
/// static inline void
/// initStringInfoFromString(StringInfo str, char *data, int len)
/// {
///     Assert(data[len] == '\0');
///
///     str->data = data;
///     str->len = len;
///     str->maxlen = len + 1;
///     str->cursor = 0;
/// }
/// ```
///
/// `len + 1` is computed in int, wrapping as the C does under -fwrapv.
#[inline(always)]
pub unsafe fn initStringInfoFromString(str: StringInfo, data: *mut c_char, len: c_int) {
    Assert!(*data.offset(len as isize) == 0);

    (*str).data = data;
    (*str).len = len;
    (*str).maxlen = len.wrapping_add(1);
    (*str).cursor = 0;
}
