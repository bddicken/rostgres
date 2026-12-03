//! Twins of the macros in src/include/archive/archive_module.h.

/// Support for messages reported from archive module callbacks.
///
/// ```c
/// #define arch_module_check_errdetail \
///     pre_format_elog_string(errno, TEXTDOMAIN), \
///     arch_module_check_errdetail_string = format_elog_string
/// ```
///
/// Used as `arch_module_check_errdetail!("format", args...)`, for the C's
/// `arch_module_check_errdetail("format", args...)`: errno is read before
/// the arguments are evaluated, as the comma expression does; the format is
/// checked against the arguments at compile time.  The value is the string
/// stored in arch_module_check_errdetail_string.
#[macro_export]
macro_rules! arch_module_check_errdetail {
    ($($args:tt)+) => {{
        $crate::pre_format_elog_string(*$crate::libc::errno(), $crate::TEXTDOMAIN);
        $crate::arch_module_check_errdetail_string =
            $crate::__pg_printf!(($crate::format_elog_string) () $($args)+);
        $crate::arch_module_check_errdetail_string
    }};
}
