/*
 *	qsort.rs: standard quicksort algorithm
 *
 * Ported from qsort.c.  The C file stays in the tree for the frontend
 * programs that compile it (port/DECISIONS.md, 3); the server links
 * this port.
 *
 * Port notes.
 *
 * The C defines the template's parameters and includes
 * lib/sort_template.h; here the same parameters go to st_sort!, the
 * template's twin (src/pg_sys/include/lib/sort_template.rs).  The empty
 * ST_SCOPE gives pg_qsort external linkage, as in the C: st_sort! makes it
 * `#[unsafe(no_mangle)] pub unsafe extern "C" fn pg_qsort(data: *mut
 * c_void, n: usize, element_size: usize, compare: Option<unsafe extern "C"
 * fn(*const c_void, *const c_void) -> c_int>)`, the comparator type that
 * the template writes out when no ST_COMPARATOR_TYPE_NAME is given.  The
 * pg_check_decl! line checks it against port.h.  The template's helpers
 * are local functions of the generated one, as the C's are static.
 */

use core::ffi::{c_char, c_int, c_void};

use pg_sys::libc::strcmp;
use pg_sys::*;

pg_check_decl!(pg_qsort(_, _, _, _));
pg_check_decl!(pg_qsort_strcmp(_, _));

st_sort! {
    ST_SORT = pg_qsort;
    ST_ELEMENT_TYPE_VOID;
    ST_COMPARE_RUNTIME_POINTER;
    ST_SCOPE;
    ST_DECLARE;
    ST_DEFINE;
}

/*
 * qsort comparator wrapper for strcmp.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_qsort_strcmp(a: *const c_void, b: *const c_void) -> c_int {
    strcmp(*(a as *const *const c_char), *(b as *const *const c_char))
}
