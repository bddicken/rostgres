//! Twins of the macros in src/include/utils/guc.h.

#[allow(unused_imports)]
use core::ffi::*;

#[allow(unused_imports)]
use crate::*;

/// ```c
/// #define GUC_check_errmsg \
///     pre_format_elog_string(errno, TEXTDOMAIN), \
///     GUC_check_errmsg_string = format_elog_string
/// ```
///
/// Used as `GUC_check_errmsg!("format", args...)`.  The C is a comma
/// expression: errno is read and pre_format_elog_string() called first, then
/// format_elog_string() with the caller's arguments, whose result is stored.
/// The format is checked against the arguments as errmsg!'s is.
#[macro_export]
macro_rules! GUC_check_errmsg {
    ($($args:tt)+) => {{
        $crate::pre_format_elog_string(*$crate::libc::errno(), $crate::TEXTDOMAIN);
        $crate::GUC_check_errmsg_string =
            $crate::__pg_printf!(($crate::format_elog_string) () $($args)+);
    }};
}

/// ```c
/// #define GUC_check_errdetail \
///     pre_format_elog_string(errno, TEXTDOMAIN), \
///     GUC_check_errdetail_string = format_elog_string
/// ```
///
/// See GUC_check_errmsg!.
#[macro_export]
macro_rules! GUC_check_errdetail {
    ($($args:tt)+) => {{
        $crate::pre_format_elog_string(*$crate::libc::errno(), $crate::TEXTDOMAIN);
        $crate::GUC_check_errdetail_string =
            $crate::__pg_printf!(($crate::format_elog_string) () $($args)+);
    }};
}

/// ```c
/// #define GUC_check_errhint \
///     pre_format_elog_string(errno, TEXTDOMAIN), \
///     GUC_check_errhint_string = format_elog_string
/// ```
///
/// See GUC_check_errmsg!.
#[macro_export]
macro_rules! GUC_check_errhint {
    ($($args:tt)+) => {{
        $crate::pre_format_elog_string(*$crate::libc::errno(), $crate::TEXTDOMAIN);
        $crate::GUC_check_errhint_string =
            $crate::__pg_printf!(($crate::format_elog_string) () $($args)+);
    }};
}
