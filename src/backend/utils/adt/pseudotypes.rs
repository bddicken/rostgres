/*-------------------------------------------------------------------------
 *
 * pseudotypes.rs
 *	  Functions for the system pseudo-types.
 *
 * A pseudo-type isn't really a type and never has any operations, but
 * we do need to supply input and output functions to satisfy the links
 * in the pseudo-type's entry in pg_type.  In most cases the functions
 * just throw an error if invoked.  (XXX the error messages here cover
 * the most common case, but might be confusing in some contexts.  Can
 * we do better?)
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/utils/adt/pseudotypes.rs
 *
 * Ported from pseudotypes.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int};
use core::mem::MaybeUninit;

use pg_sys::libc::strlen;
use pg_sys::*;

pg_check_decl!(cstring_in(_));
pg_check_decl!(cstring_out(_));
pg_check_decl!(cstring_recv(_));
pg_check_decl!(cstring_send(_));
pg_check_decl!(anyarray_in(_));
pg_check_decl!(anyarray_recv(_));
pg_check_decl!(anyarray_out(_));
pg_check_decl!(anyarray_send(_));
pg_check_decl!(anycompatiblearray_in(_));
pg_check_decl!(anycompatiblearray_recv(_));
pg_check_decl!(anycompatiblearray_out(_));
pg_check_decl!(anycompatiblearray_send(_));
pg_check_decl!(anyenum_in(_));
pg_check_decl!(anyenum_out(_));
pg_check_decl!(anyrange_in(_));
pg_check_decl!(anyrange_out(_));
pg_check_decl!(anycompatiblerange_in(_));
pg_check_decl!(anycompatiblerange_out(_));
pg_check_decl!(anymultirange_in(_));
pg_check_decl!(anymultirange_out(_));
pg_check_decl!(anycompatiblemultirange_in(_));
pg_check_decl!(anycompatiblemultirange_out(_));
pg_check_decl!(void_in(_));
pg_check_decl!(void_out(_));
pg_check_decl!(void_recv(_));
pg_check_decl!(void_send(_));
pg_check_decl!(shell_in(_));
pg_check_decl!(shell_out(_));
pg_check_decl!(pg_node_tree_in(_));
pg_check_decl!(pg_node_tree_recv(_));
pg_check_decl!(pg_node_tree_out(_));
pg_check_decl!(pg_node_tree_send(_));
pg_check_decl!(pg_ddl_command_in(_));
pg_check_decl!(pg_ddl_command_out(_));
pg_check_decl!(pg_ddl_command_recv(_));
pg_check_decl!(pg_ddl_command_send(_));
pg_check_decl!(any_in(_));
pg_check_decl!(any_out(_));
pg_check_decl!(trigger_in(_));
pg_check_decl!(trigger_out(_));
pg_check_decl!(event_trigger_in(_));
pg_check_decl!(event_trigger_out(_));
pg_check_decl!(language_handler_in(_));
pg_check_decl!(language_handler_out(_));
pg_check_decl!(fdw_handler_in(_));
pg_check_decl!(fdw_handler_out(_));
pg_check_decl!(table_am_handler_in(_));
pg_check_decl!(table_am_handler_out(_));
pg_check_decl!(index_am_handler_in(_));
pg_check_decl!(index_am_handler_out(_));
pg_check_decl!(tsm_handler_in(_));
pg_check_decl!(tsm_handler_out(_));
pg_check_decl!(internal_in(_));
pg_check_decl!(internal_out(_));
pg_check_decl!(anyelement_in(_));
pg_check_decl!(anyelement_out(_));
pg_check_decl!(anynonarray_in(_));
pg_check_decl!(anynonarray_out(_));
pg_check_decl!(anycompatible_in(_));
pg_check_decl!(anycompatible_out(_));
pg_check_decl!(anycompatiblenonarray_in(_));
pg_check_decl!(anycompatiblenonarray_out(_));

/*
 * These macros generate input and output functions for a pseudo-type that
 * will reject all input and output attempts.  (But for some types, only
 * the input function need be dummy.)
 */
/*
 * The C macros build each function's name by pasting a suffix onto typname
 * (typname##_in and so on).  Rust has no token pasting, so every invocation
 * spells the pasted names out after typname, in the order the C macro
 * defines them.  #typname is stringify!(typname).
 *
 * The C's "PG_RETURN_VOID(); keep compiler quiet" after each ereport(ERROR)
 * has no counterpart: ereport!(ERROR, ...) has type `!`.  Nor has the
 * "extern int no_such_variable" each C macro ends in, which swallows the
 * semicolon after an invocation: a Rust macro invocation takes that
 * semicolon itself.
 */
macro_rules! PSEUDOTYPE_DUMMY_INPUT_FUNC {
    ($typname:ident, $typname_in:ident) => {
        #[unsafe(no_mangle)]
        #[allow(unused_variables)]
        pub unsafe extern "C" fn $typname_in(fcinfo: FunctionCallInfo) -> Datum {
            pg_func!($typname_in);
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!(
                    "cannot accept a value of type %s",
                    concat!(stringify!($typname), "\0")
                        .as_ptr()
                        .cast::<c_char>()
                )
            );
        }
    };
}

macro_rules! PSEUDOTYPE_DUMMY_IO_FUNCS {
    ($typname:ident, $typname_in:ident, $typname_out:ident) => {
        PSEUDOTYPE_DUMMY_INPUT_FUNC!($typname, $typname_in);

        #[unsafe(no_mangle)]
        #[allow(unused_variables)]
        pub unsafe extern "C" fn $typname_out(fcinfo: FunctionCallInfo) -> Datum {
            pg_func!($typname_out);
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!(
                    "cannot display a value of type %s",
                    concat!(stringify!($typname), "\0")
                        .as_ptr()
                        .cast::<c_char>()
                )
            );
        }
    };
}

/*
 * Likewise for binary send/receive functions.  We don't bother with these
 * at all for many pseudotypes, but some have them.  (By convention, if
 * a type has a send function it should have a receive function, even if
 * that's only dummy.)
 */
macro_rules! PSEUDOTYPE_DUMMY_RECEIVE_FUNC {
    ($typname:ident, $typname_recv:ident) => {
        #[unsafe(no_mangle)]
        #[allow(unused_variables)]
        pub unsafe extern "C" fn $typname_recv(fcinfo: FunctionCallInfo) -> Datum {
            pg_func!($typname_recv);
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!(
                    "cannot accept a value of type %s",
                    concat!(stringify!($typname), "\0")
                        .as_ptr()
                        .cast::<c_char>()
                )
            );
        }
    };
}

macro_rules! PSEUDOTYPE_DUMMY_BINARY_IO_FUNCS {
    ($typname:ident, $typname_recv:ident, $typname_send:ident) => {
        PSEUDOTYPE_DUMMY_RECEIVE_FUNC!($typname, $typname_recv);

        #[unsafe(no_mangle)]
        #[allow(unused_variables)]
        pub unsafe extern "C" fn $typname_send(fcinfo: FunctionCallInfo) -> Datum {
            pg_func!($typname_send);
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!(
                    "cannot display a value of type %s",
                    concat!(stringify!($typname), "\0")
                        .as_ptr()
                        .cast::<c_char>()
                )
            );
        }
    };
}

/*
 * cstring
 *
 * cstring is marked as a pseudo-type because we don't want people using it
 * in tables.  But it's really a perfectly functional type, so provide
 * a full set of working I/O functions for it.  Among other things, this
 * allows manual invocation of datatype I/O functions, along the lines of
 * "SELECT foo_in('blah')" or "SELECT foo_out(some-foo-value)".
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cstring_in(fcinfo: FunctionCallInfo) -> Datum {
    let str: *mut c_char = PG_GETARG_CSTRING(fcinfo, 0);

    CStringGetDatum(pstrdup(str))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn cstring_out(fcinfo: FunctionCallInfo) -> Datum {
    let str: *mut c_char = PG_GETARG_CSTRING(fcinfo, 0);

    CStringGetDatum(pstrdup(str))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn cstring_recv(fcinfo: FunctionCallInfo) -> Datum {
    let buf: StringInfo = PG_GETARG_POINTER(fcinfo, 0) as StringInfo;
    let str: *mut c_char;
    let mut nbytes: c_int = 0;

    str = pq_getmsgtext(buf, (*buf).len.wrapping_sub((*buf).cursor), &raw mut nbytes);
    CStringGetDatum(str)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn cstring_send(fcinfo: FunctionCallInfo) -> Datum {
    let str: *mut c_char = PG_GETARG_CSTRING(fcinfo, 0);
    let mut buf = MaybeUninit::<StringInfoData>::uninit();

    pq_begintypsend(buf.as_mut_ptr());
    pq_sendtext(buf.as_mut_ptr(), str, strlen(str) as c_int);
    PointerGetDatum(pq_endtypsend(buf.as_mut_ptr()))
}

/*
 * anyarray
 *
 * We need to allow output of anyarray so that, e.g., pg_statistic columns
 * can be printed.  Input has to be disallowed, however.
 *
 * XXX anyarray_recv could actually be made to work, since the incoming
 * array data would contain the element type OID.  It seems unlikely that
 * it'd be sufficiently type-safe, though.
 */
PSEUDOTYPE_DUMMY_INPUT_FUNC!(anyarray, anyarray_in);
PSEUDOTYPE_DUMMY_RECEIVE_FUNC!(anyarray, anyarray_recv);

#[unsafe(no_mangle)]
pub unsafe extern "C" fn anyarray_out(fcinfo: FunctionCallInfo) -> Datum {
    array_out(fcinfo)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn anyarray_send(fcinfo: FunctionCallInfo) -> Datum {
    array_send(fcinfo)
}

/*
 * anycompatiblearray
 *
 * We may as well allow output, since we do for anyarray.
 */
PSEUDOTYPE_DUMMY_INPUT_FUNC!(anycompatiblearray, anycompatiblearray_in);
PSEUDOTYPE_DUMMY_RECEIVE_FUNC!(anycompatiblearray, anycompatiblearray_recv);

#[unsafe(no_mangle)]
pub unsafe extern "C" fn anycompatiblearray_out(fcinfo: FunctionCallInfo) -> Datum {
    array_out(fcinfo)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn anycompatiblearray_send(fcinfo: FunctionCallInfo) -> Datum {
    array_send(fcinfo)
}

/*
 * anyenum
 *
 * We may as well allow output, since enum_out will in fact work.
 */
PSEUDOTYPE_DUMMY_INPUT_FUNC!(anyenum, anyenum_in);

#[unsafe(no_mangle)]
pub unsafe extern "C" fn anyenum_out(fcinfo: FunctionCallInfo) -> Datum {
    enum_out(fcinfo)
}

/*
 * anyrange
 *
 * We may as well allow output, since range_out will in fact work.
 */
PSEUDOTYPE_DUMMY_INPUT_FUNC!(anyrange, anyrange_in);

#[unsafe(no_mangle)]
pub unsafe extern "C" fn anyrange_out(fcinfo: FunctionCallInfo) -> Datum {
    range_out(fcinfo)
}

/*
 * anycompatiblerange
 *
 * We may as well allow output, since range_out will in fact work.
 */
PSEUDOTYPE_DUMMY_INPUT_FUNC!(anycompatiblerange, anycompatiblerange_in);

#[unsafe(no_mangle)]
pub unsafe extern "C" fn anycompatiblerange_out(fcinfo: FunctionCallInfo) -> Datum {
    range_out(fcinfo)
}

/*
 * anymultirange
 *
 * We may as well allow output, since multirange_out will in fact work.
 */
PSEUDOTYPE_DUMMY_INPUT_FUNC!(anymultirange, anymultirange_in);

#[unsafe(no_mangle)]
pub unsafe extern "C" fn anymultirange_out(fcinfo: FunctionCallInfo) -> Datum {
    multirange_out(fcinfo)
}

/*
 * anycompatiblemultirange
 *
 * We may as well allow output, since multirange_out will in fact work.
 */
PSEUDOTYPE_DUMMY_INPUT_FUNC!(anycompatiblemultirange, anycompatiblemultirange_in);

#[unsafe(no_mangle)]
pub unsafe extern "C" fn anycompatiblemultirange_out(fcinfo: FunctionCallInfo) -> Datum {
    multirange_out(fcinfo)
}

/*
 * void
 *
 * We support void_in so that PL functions can return VOID without any
 * special hack in the PL handler.  Whatever value the PL thinks it's
 * returning will just be ignored.  Conversely, void_out and void_send
 * are needed so that "SELECT function_returning_void(...)" works.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn void_in(fcinfo: FunctionCallInfo) -> Datum {
    /* PG_RETURN_VOID() */
    0 as Datum /* you were expecting something different? */
}

#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn void_out(fcinfo: FunctionCallInfo) -> Datum {
    CStringGetDatum(pstrdup(c"".as_ptr()))
}

#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn void_recv(fcinfo: FunctionCallInfo) -> Datum {
    /*
     * Note that since we consume no bytes, an attempt to send anything but an
     * empty string will result in an "invalid message format" error.
     */
    /* PG_RETURN_VOID() */
    0 as Datum
}

#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn void_send(fcinfo: FunctionCallInfo) -> Datum {
    let mut buf = MaybeUninit::<StringInfoData>::uninit();

    /* send an empty string */
    pq_begintypsend(buf.as_mut_ptr());
    PointerGetDatum(pq_endtypsend(buf.as_mut_ptr()))
}

/*
 * shell
 *
 * shell_in and shell_out are entered in pg_type for "shell" types
 * (those not yet filled in).  They should be unreachable, but we
 * set them up just in case some code path tries to do I/O without
 * having checked pg_type.typisdefined anywhere along the way.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn shell_in(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(shell_in);
    ereport!(
        ERROR,
        errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
        errmsg!("cannot accept a value of a shell type")
    );

    /* PG_RETURN_VOID(); keep compiler quiet */
}

#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn shell_out(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(shell_out);
    ereport!(
        ERROR,
        errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
        errmsg!("cannot display a value of a shell type")
    );

    /* PG_RETURN_VOID(); keep compiler quiet */
}

/*
 * pg_node_tree
 *
 * pg_node_tree isn't really a pseudotype --- it's real enough to be a table
 * column --- but it presently has no operations of its own, and disallows
 * input too, so its I/O functions seem to fit here as much as anywhere.
 *
 * We must disallow input of pg_node_tree values because the SQL functions
 * that operate on the type are not secure against malformed input.
 * We do want to allow output, though.
 */
PSEUDOTYPE_DUMMY_INPUT_FUNC!(pg_node_tree, pg_node_tree_in);
PSEUDOTYPE_DUMMY_RECEIVE_FUNC!(pg_node_tree, pg_node_tree_recv);

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_node_tree_out(fcinfo: FunctionCallInfo) -> Datum {
    textout(fcinfo)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_node_tree_send(fcinfo: FunctionCallInfo) -> Datum {
    textsend(fcinfo)
}

/*
 * pg_ddl_command
 *
 * Like pg_node_tree, pg_ddl_command isn't really a pseudotype; it's here
 * for the same reasons as that one.
 *
 * We don't have any good way to output this type directly, so punt
 * for output as well as input.
 */
PSEUDOTYPE_DUMMY_IO_FUNCS!(pg_ddl_command, pg_ddl_command_in, pg_ddl_command_out);
PSEUDOTYPE_DUMMY_BINARY_IO_FUNCS!(pg_ddl_command, pg_ddl_command_recv, pg_ddl_command_send);

/*
 * Dummy I/O functions for various other pseudotypes.
 */
PSEUDOTYPE_DUMMY_IO_FUNCS!(any, any_in, any_out);
PSEUDOTYPE_DUMMY_IO_FUNCS!(trigger, trigger_in, trigger_out);
PSEUDOTYPE_DUMMY_IO_FUNCS!(event_trigger, event_trigger_in, event_trigger_out);
PSEUDOTYPE_DUMMY_IO_FUNCS!(language_handler, language_handler_in, language_handler_out);
PSEUDOTYPE_DUMMY_IO_FUNCS!(fdw_handler, fdw_handler_in, fdw_handler_out);
PSEUDOTYPE_DUMMY_IO_FUNCS!(table_am_handler, table_am_handler_in, table_am_handler_out);
PSEUDOTYPE_DUMMY_IO_FUNCS!(index_am_handler, index_am_handler_in, index_am_handler_out);
PSEUDOTYPE_DUMMY_IO_FUNCS!(tsm_handler, tsm_handler_in, tsm_handler_out);
PSEUDOTYPE_DUMMY_IO_FUNCS!(internal, internal_in, internal_out);
PSEUDOTYPE_DUMMY_IO_FUNCS!(anyelement, anyelement_in, anyelement_out);
PSEUDOTYPE_DUMMY_IO_FUNCS!(anynonarray, anynonarray_in, anynonarray_out);
PSEUDOTYPE_DUMMY_IO_FUNCS!(anycompatible, anycompatible_in, anycompatible_out);
PSEUDOTYPE_DUMMY_IO_FUNCS!(
    anycompatiblenonarray,
    anycompatiblenonarray_in,
    anycompatiblenonarray_out
);
