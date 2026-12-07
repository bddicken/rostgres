/*
 *	qsort_arg.rs: qsort with a passthrough "void *" argument
 *
 * Ported from qsort_arg.c.  The C file stays in the tree for the frontend
 * programs that compile it (port/DECISIONS.md, 3); the server links
 * this port.
 *
 * Port notes.
 *
 * As qsort.rs: the template's parameters go to st_sort!, the twin of
 * lib/sort_template.h.  The empty ST_SCOPE makes qsort_arg
 * `#[unsafe(no_mangle)] pub unsafe extern "C" fn qsort_arg(data: *mut
 * c_void, n: usize, element_size: usize, compare: qsort_arg_comparator,
 * arg: *mut c_void)`, which the pg_check_decl! line checks against port.h.
 */

use pg_sys::*;

pg_check_decl!(qsort_arg(_, _, _, _, _));

st_sort! {
    ST_SORT = qsort_arg;
    ST_ELEMENT_TYPE_VOID;
    ST_COMPARATOR_TYPE_NAME = qsort_arg_comparator;
    ST_COMPARE_RUNTIME_POINTER;
    ST_COMPARE_ARG_TYPE = core::ffi::c_void;
    ST_SCOPE;
    ST_DEFINE;
}
