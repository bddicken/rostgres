//! Twins of the error-reporting macros in src/include/utils/elog.h.
//!
//! C:
//! ```c
//! ereport(ERROR,
//!         (errcode(ERRCODE_DIVISION_BY_ZERO),
//!          errmsg("division by zero: %d", n)));
//! ```
//! Rust:
//! ```ignore
//! pg_func!(my_function);          /* once, at the top of the function */
//! ...
//! ereport!(ERROR,
//!          errcode(ERRCODE_DIVISION_BY_ZERO),
//!          errmsg!("division by zero: %d", n));
//! ```
//!
//! Differences from the C to keep in mind:
//!
//! * The functions that take a format string (errmsg, errdetail, errhint,
//!   ...) are used through the macro of the same name, which checks the
//!   arguments against the format at compile time (see printf.rs).  The
//!   format is a plain string literal; the macro adds the terminating NUL.
//!   Message text must be byte-for-byte what the C has.
//!
//! * C passes `__func__` to errfinish().  Rust has no equivalent, so every
//!   function that reports an error starts with `pg_func!(name)`, giving the
//!   name the C function has.
//!
//! * `ereport!(ERROR, ...)`, and likewise FATAL and PANIC, has type `!`, so
//!   it can end a function the way the C does.  The level must be written as
//!   that bare word for this to apply.
//!
//! ereport(ERROR) leaves by longjmp().  No value with a destructor may be
//! live at a point that can raise an error; see port/RULES.md.

use core::ffi::c_char;

/// `#define TEXTDOMAIN NULL`
pub const TEXTDOMAIN: *const c_char = core::ptr::null();

/// Declare the name the enclosing function has in C, for error reports.
#[macro_export]
macro_rules! pg_func {
    ($name:ident) => {
        #[allow(dead_code)]
        const __PG_FUNC__: *const ::core::ffi::c_char =
            ::core::concat!(::core::stringify!($name), "\0")
                .as_ptr()
                .cast();
    };
}

#[macro_export]
#[doc(hidden)]
macro_rules! __ereport_noreturn {
    ($elevel:expr, $($aux:expr),+) => {{
        if $crate::errstart_cold($elevel, $crate::TEXTDOMAIN) {
            $( $aux; )+
            $crate::errfinish(
                $crate::__pg_file!(),
                ::core::line!() as ::core::ffi::c_int,
                __PG_FUNC__,
            );
        }
        $crate::pg_unreachable()
    }};
}

/// ereport
///
/// Report an error, warning or other message.  See the module comment.
#[macro_export]
macro_rules! ereport {
    (ERROR, $($aux:expr),+ $(,)?) => {
        $crate::__ereport_noreturn!($crate::ERROR, $($aux),+)
    };
    (FATAL, $($aux:expr),+ $(,)?) => {
        $crate::__ereport_noreturn!($crate::FATAL, $($aux),+)
    };
    (PANIC, $($aux:expr),+ $(,)?) => {
        $crate::__ereport_noreturn!($crate::PANIC, $($aux),+)
    };
    ($elevel:expr, $($aux:expr),+ $(,)?) => {{
        let __elevel: ::core::ffi::c_int = $elevel;
        if $crate::errstart(__elevel, $crate::TEXTDOMAIN) {
            $( $aux; )+
            $crate::errfinish(
                $crate::__pg_file!(),
                ::core::line!() as ::core::ffi::c_int,
                __PG_FUNC__,
            );
        }
        if __elevel >= $crate::ERROR {
            $crate::pg_unreachable()
        }
    }};
}

/// elog
///
/// `#define elog(elevel, ...) ereport(elevel, errmsg_internal(__VA_ARGS__))`
#[macro_export]
macro_rules! elog {
    (ERROR, $($fmt:tt)+) => {
        $crate::ereport!(ERROR, $crate::errmsg_internal!($($fmt)+))
    };
    (FATAL, $($fmt:tt)+) => {
        $crate::ereport!(FATAL, $crate::errmsg_internal!($($fmt)+))
    };
    (PANIC, $($fmt:tt)+) => {
        $crate::ereport!(PANIC, $crate::errmsg_internal!($($fmt)+))
    };
    ($elevel:expr, $($fmt:tt)+) => {
        $crate::ereport!($elevel, $crate::errmsg_internal!($($fmt)+))
    };
}

/// errsave
///
/// Report a "soft" error: one that is stored in `context` if that is an
/// ErrorSaveContext, and thrown like ereport(ERROR) otherwise.
#[macro_export]
macro_rules! errsave {
    ($context:expr, $($aux:expr),+ $(,)?) => {{
        let __context: *mut $crate::Node = $context;
        if $crate::errsave_start(__context, $crate::TEXTDOMAIN) {
            $( $aux; )+
            $crate::errsave_finish(
                __context,
                $crate::__pg_file!(),
                ::core::line!() as ::core::ffi::c_int,
                __PG_FUNC__,
            );
        }
    }};
}

/// ereturn
///
/// "ereturn(context, dummy_value, ...);" is exactly the same as
/// "errsave(context, ...); return dummy_value;".
#[macro_export]
macro_rules! ereturn {
    ($context:expr, $dummy_value:expr, $($aux:expr),+ $(,)?) => {{
        $crate::errsave!($context, $($aux),+);
        return $dummy_value;
    }};
}

/// Defines a macro that calls the elog.h function of the same name with a
/// format string checked at compile time.
macro_rules! format_function {
    ($d:tt $($name:ident),+) => {
        $(
            #[macro_export]
            macro_rules! $name {
                ($d($d args:tt)+) => {
                    $crate::__pg_printf!(($crate::$name) () $d($d args)+)
                };
            }
        )+
    };
}

format_function!($
    errmsg,
    errmsg_internal,
    errdetail,
    errdetail_internal,
    errdetail_log,
    errhint,
    errhint_internal,
    errcontext_msg
);
