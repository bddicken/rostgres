/*-------------------------------------------------------------------------
 *
 * plpgsql.rs		- Rust view of plpgsql.h, the module's own header
 *
 * The bindings of plpgsql.h, with the YYSTYPE union and the token codes
 * of pl_gram.h, which build.rs generates, and the twins of the header's
 * macros that the ported files use (port/RULES.md, sections 4 and 12).
 * The bindings refer to the server's types by pg_sys's names, so that a
 * Datum or a List is one Rust type in the whole module.
 *
 * A ported file of this module imports
 *
 *     use pg_sys::*;
 *     use crate::plpgsql::*;
 *     use crate::plpgsql::{elog, ereport, yytokentype, YYSTYPE, ...};
 *
 * The last line names each item it uses that pg_sys's root also has
 * (the grammar's yytokentype; the macros below, which expand plpgsql.h's
 * TEXTDOMAIN where pg_sys's expand the server's): an explicit import
 * shadows both glob imports.  Without it the compiler rejects the name as
 * ambiguous, so none can be taken from pg_sys by mistake.
 *
 * src/pl/plpgsql/src/plpgsql.h
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::*;

/*
 * No `use pg_sys::*` here: the bindings' yytokentype and YYSTYPE must be
 * the only ones this module exports, and pg_sys's root has the core
 * grammar's yytokentype (and an opaque YYSTYPE).
 */

/* The bindings: plpgsql.h, and YYSTYPE and yytokentype of pl_gram.h. */
mod bindings {
    #![allow(dead_code, unused_imports, clippy::all)]

    use pg_sys::*;

    include!(concat!(env!("OUT_DIR"), "/plpgsql_bindings.rs"));
}

pub use bindings::*;

/// The member of a YYSTYPE, at its address and with its type:
/// `*union_member(&raw mut (*yylvalp).str_)` is the C's `yylvalp->str`.
///
/// Bindgen emits pl_gram.h's union as a struct whose members are
/// zero-sized `__BindgenUnionField<T>`, all at offset 0 (checked by the
/// bindings' layout assertions), as it does the core grammar's
/// (`core_yystype_of` in src/backend/parser/parser.rs): it cannot make a
/// Rust union of members whose types it does not derive Copy for, here
/// core_YYSTYPE, which is pg_sys's.  The member `str` is `str_`.
#[inline(always)]
pub fn union_member<T>(member: *mut bindings::__BindgenUnionField<T>) -> *mut T {
    member.cast::<T>()
}

/*
 * A YYSTYPE is copied by assignment in the C (`*yylvalp = aux1.lval`), and
 * is plain data: its members are pointers, ints, bools and structs of
 * those.  Bindgen derives neither Copy nor Clone for it because one member
 * type, core_YYSTYPE, is pg_sys's (blocklisted here), so the impls are
 * written out; the struct's one field with storage is a byte array, which
 * is Copy.
 */
impl Clone for YYSTYPE {
    #[inline(always)]
    fn clone(&self) -> Self {
        *self
    }
}
impl Copy for YYSTYPE {}

/// Check at compile time that a ported function has exactly the type
/// plpgsql.h declares for it: `pg_sys::pg_check_decl!`, against this
/// module's bindings rather than pg_sys's.
macro_rules! pg_check_decl {
    ($name:ident ( $($param:tt),* )) => {
        const _: () = {
            #[allow(dead_code, clippy::type_complexity)]
            fn check() {
                let _: [unsafe extern "C" fn($($param),*) -> _; 2] =
                    [$crate::plpgsql::$name, $name];
            }
        };
    };
}
pub(crate) use pg_check_decl;

/**********************************************************************
 * Definitions
 **********************************************************************/

/// ```c
/// /* define our text domain for translations */
/// #undef TEXTDOMAIN
/// #define TEXTDOMAIN PG_TEXTDOMAIN("plpgsql")
/// ```
///
/// `PG_TEXTDOMAIN(domain)` is `(domain "-" PG_MAJORVERSION)` (c.h, without
/// SO_MAJOR_VERSION), which pastes string literals together; written out in
/// full and checked against PG_MAJORVERSION when the crate is compiled.
/// The macros below pass it where the C's expand TEXTDOMAIN.
pub const TEXTDOMAIN: &CStr = c"plpgsql-19";

/* Whether s is "plpgsql-" followed by major. */
const fn is_plpgsql_textdomain(s: &CStr, major: &CStr) -> bool {
    let s = s.to_bytes();
    let major = major.to_bytes();
    let prefix = b"plpgsql-";
    let mut i = 0;

    if s.len() != prefix.len() + major.len() {
        return false;
    }
    while i < prefix.len() {
        if s[i] != prefix[i] {
            return false;
        }
        i += 1;
    }
    i = 0;
    while i < major.len() {
        if s[prefix.len() + i] != major[i] {
            return false;
        }
        i += 1;
    }
    true
}

const _: () = assert!(is_plpgsql_textdomain(TEXTDOMAIN, pg_sys::PG_MAJORVERSION));

/*
 * #undef _
 * #define _(x) dgettext(TEXTDOMAIN, x)
 *
 * `_` is not a Rust identifier: a call of `_(x)` is written as its
 * expansion, `dgettext(TEXTDOMAIN.as_ptr(), x)` (twin in pg_sys's
 * include/c.rs).
 */

/// ```c
/// #define PLPGSQL_XCHECK_ALL ((int) ~0)
/// ```
pub const PLPGSQL_XCHECK_ALL: c_int = !0;

/*
 * The macros of elog.h and guc.h that expand TEXTDOMAIN.  In the C they
 * expand it where they are used, so in this module they pass plpgsql.h's
 * domain; pg_sys's twins of the same names pass the server's (NULL).
 * Without NLS the domain translates nothing, but errstart() and the
 * others store it in the ErrorData.  Each body is that of pg_sys's twin
 * (include/utils/elog.rs, include/utils/guc.rs) with TEXTDOMAIN replaced;
 * see the comments there.
 */

/// ereport, as `pg_sys::ereport!` with plpgsql.h's TEXTDOMAIN.
macro_rules! ereport {
    (ERROR, $($aux:expr),+ $(,)?) => {
        $crate::plpgsql::ereport!(@noreturn ::pg_sys::ERROR, $($aux),+)
    };
    (FATAL, $($aux:expr),+ $(,)?) => {
        $crate::plpgsql::ereport!(@noreturn ::pg_sys::FATAL, $($aux),+)
    };
    (PANIC, $($aux:expr),+ $(,)?) => {
        $crate::plpgsql::ereport!(@noreturn ::pg_sys::PANIC, $($aux),+)
    };
    (@noreturn $elevel:expr, $($aux:expr),+) => {{
        if ::pg_sys::errstart_cold($elevel, $crate::plpgsql::TEXTDOMAIN.as_ptr()) {
            $( $aux; )+
            ::pg_sys::errfinish(
                ::pg_sys::__pg_file!(),
                ::core::line!() as ::core::ffi::c_int,
                __PG_FUNC__,
            );
        }
        ::pg_sys::pg_unreachable()
    }};
    ($elevel:expr, $($aux:expr),+ $(,)?) => {{
        let __elevel: ::core::ffi::c_int = $elevel;
        if ::pg_sys::errstart(__elevel, $crate::plpgsql::TEXTDOMAIN.as_ptr()) {
            $( $aux; )+
            ::pg_sys::errfinish(
                ::pg_sys::__pg_file!(),
                ::core::line!() as ::core::ffi::c_int,
                __PG_FUNC__,
            );
        }
        if __elevel >= ::pg_sys::ERROR {
            ::pg_sys::pg_unreachable()
        }
    }};
}
pub(crate) use ereport;

/// elog, as `pg_sys::elog!` with plpgsql.h's TEXTDOMAIN.
///
/// `#define elog(elevel, ...) ereport(elevel, errmsg_internal(__VA_ARGS__))`
#[allow(unused_macros)]
macro_rules! elog {
    (ERROR, $($fmt:tt)+) => {
        $crate::plpgsql::ereport!(ERROR, ::pg_sys::errmsg_internal!($($fmt)+))
    };
    (FATAL, $($fmt:tt)+) => {
        $crate::plpgsql::ereport!(FATAL, ::pg_sys::errmsg_internal!($($fmt)+))
    };
    (PANIC, $($fmt:tt)+) => {
        $crate::plpgsql::ereport!(PANIC, ::pg_sys::errmsg_internal!($($fmt)+))
    };
    ($elevel:expr, $($fmt:tt)+) => {
        $crate::plpgsql::ereport!($elevel, ::pg_sys::errmsg_internal!($($fmt)+))
    };
}
#[allow(unused_imports)]
pub(crate) use elog;

/// errsave, as `pg_sys::errsave!` with plpgsql.h's TEXTDOMAIN.
#[allow(unused_macros)]
macro_rules! errsave {
    ($context:expr, $($aux:expr),+ $(,)?) => {{
        let __context: *mut ::pg_sys::Node = $context;
        if ::pg_sys::errsave_start(__context, $crate::plpgsql::TEXTDOMAIN.as_ptr()) {
            $( $aux; )+
            ::pg_sys::errsave_finish(
                __context,
                ::pg_sys::__pg_file!(),
                ::core::line!() as ::core::ffi::c_int,
                __PG_FUNC__,
            );
        }
    }};
}
#[allow(unused_imports)]
pub(crate) use errsave;

/// ereturn, as `pg_sys::ereturn!` with plpgsql.h's TEXTDOMAIN.
#[allow(unused_macros)]
macro_rules! ereturn {
    ($context:expr, $dummy_value:expr, $($aux:expr),+ $(,)?) => {{
        $crate::plpgsql::errsave!($context, $($aux),+);
        return $dummy_value;
    }};
}
#[allow(unused_imports)]
pub(crate) use ereturn;

/// errcontext, as `pg_sys::errcontext!` with plpgsql.h's TEXTDOMAIN.
///
/// `#define errcontext set_errcontext_domain(TEXTDOMAIN), errcontext_msg`
#[allow(unused_macros)]
macro_rules! errcontext {
    ($($args:tt)+) => {{
        ::pg_sys::set_errcontext_domain($crate::plpgsql::TEXTDOMAIN.as_ptr());
        ::pg_sys::errcontext_msg!($($args)+)
    }};
}
#[allow(unused_imports)]
pub(crate) use errcontext;

/// GUC_check_errmsg, as `pg_sys::GUC_check_errmsg!` with plpgsql.h's
/// TEXTDOMAIN.
#[allow(unused_macros)]
macro_rules! GUC_check_errmsg {
    ($($args:tt)+) => {{
        ::pg_sys::pre_format_elog_string(
            *::pg_sys::libc::errno(),
            $crate::plpgsql::TEXTDOMAIN.as_ptr(),
        );
        ::pg_sys::GUC_check_errmsg_string =
            ::pg_sys::__pg_printf!((::pg_sys::format_elog_string) () $($args)+);
    }};
}
#[allow(unused_imports)]
pub(crate) use GUC_check_errmsg;

/// GUC_check_errdetail, as `pg_sys::GUC_check_errdetail!` with plpgsql.h's
/// TEXTDOMAIN.
macro_rules! GUC_check_errdetail {
    ($($args:tt)+) => {{
        ::pg_sys::pre_format_elog_string(
            *::pg_sys::libc::errno(),
            $crate::plpgsql::TEXTDOMAIN.as_ptr(),
        );
        ::pg_sys::GUC_check_errdetail_string =
            ::pg_sys::__pg_printf!((::pg_sys::format_elog_string) () $($args)+);
    }};
}
pub(crate) use GUC_check_errdetail;

/// GUC_check_errhint, as `pg_sys::GUC_check_errhint!` with plpgsql.h's
/// TEXTDOMAIN.
#[allow(unused_macros)]
macro_rules! GUC_check_errhint {
    ($($args:tt)+) => {{
        ::pg_sys::pre_format_elog_string(
            *::pg_sys::libc::errno(),
            $crate::plpgsql::TEXTDOMAIN.as_ptr(),
        );
        ::pg_sys::GUC_check_errhint_string =
            ::pg_sys::__pg_printf!((::pg_sys::format_elog_string) () $($args)+);
    }};
}
#[allow(unused_imports)]
pub(crate) use GUC_check_errhint;
