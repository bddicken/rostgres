//! Twins for src/include/lib/stringinfo.h.

/// ```c
/// extern void appendStringInfo(StringInfo str, const char *fmt,...)
///     pg_attribute_printf(2, 3);
/// ```
///
/// Format text data under the control of fmt (an sprintf-style format string)
/// and append it to whatever is already in str.  The function is in
/// stringinfo.c; this is its call with the arguments checked against the
/// format at compile time, which is what pg_attribute_printf gives the C (see
/// printf.rs).  Used as `appendStringInfo!(str, "format", args...)`.
#[macro_export]
macro_rules! appendStringInfo {
    ($str:expr, $($args:tt)+) => {
        $crate::__pg_printf!(($crate::appendStringInfo) ($str) $($args)+)
    };
}
