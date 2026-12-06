/*
 *	qsort_interruptible.rs: qsort_arg that includes CHECK_FOR_INTERRUPTS
 *
 * Ported from qsort_interruptible.c.
 *
 * Port notes.
 *
 * The C defines the template's parameters and includes
 * lib/sort_template.h; here the same parameters go to st_sort!, the
 * template's twin (src/pg_sys/include/lib/sort_template.rs).  The empty
 * ST_SCOPE gives the function external linkage, as in the C: st_sort!
 * makes it `#[unsafe(no_mangle)] pub unsafe extern "C" fn
 * qsort_interruptible(data: *mut c_void, n: usize, element_size: usize,
 * compare: qsort_arg_comparator, arg: *mut c_void)`, the template's
 * parameter names, which the C's definition has too (port.h's declaration
 * names them base, nel, elsize, cmp and arg).  The pg_check_decl! line
 * checks it against port.h.  The template's helpers med3, swap and swapn
 * are local functions of the generated one, as the C's are static.
 */

use pg_sys::*;

pg_check_decl!(qsort_interruptible(_, _, _, _, _));

st_sort! {
    ST_SORT = qsort_interruptible;
    ST_ELEMENT_TYPE_VOID;
    ST_COMPARATOR_TYPE_NAME = qsort_arg_comparator;
    ST_COMPARE_RUNTIME_POINTER;
    ST_COMPARE_ARG_TYPE = core::ffi::c_void;
    ST_SCOPE;
    ST_DEFINE;
    ST_CHECK_FOR_INTERRUPTS;
}
