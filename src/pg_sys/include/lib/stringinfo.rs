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
/// the format with `_()`.
#[macro_export]
macro_rules! appendStringInfo {
    ($str:expr, $($args:tt)+) => {
        $crate::__pg_printf!(($crate::appendStringInfo) ($str) $($args)+)
    };
}
