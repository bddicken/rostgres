/*-------------------------------------------------------------------------
 *
 * equalfuncs.rs
 *	  Equality functions to compare node trees.
 *
 * NOTE: it is intentional that parse location fields (in nodes that have
 * one) are not compared.  This is because we want, for example, a variable
 * "x" to be considered equal() to another reference to "x" in the query.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/nodes/equalfuncs.rs
 *
 * Ported from equalfuncs.c.  The C #includes equalfuncs.funcs.c and
 * equalfuncs.switch.c, which gen_node_support.pl writes; this file includes
 * their Rust twins, equalfuncs.funcs.rs and equalfuncs.switch.rs, which the
 * script writes beside them in the build directory.
 *
 *-------------------------------------------------------------------------
 */
#![allow(non_snake_case)]
/*
 * A generated function for a node type without fields does not use its
 * parameters; the C compiler does not warn about that.
 */
#![allow(unused_variables)]
/* the generated functions compare function pointers, as the C does */
#![allow(unpredictable_function_pointer_comparisons)]

use core::ffi::{c_char, c_int, c_void};

use pg_sys::libc::{memcmp, strcmp};
use pg_sys::*;

pg_check_decl!(equal(_, _));

/*
 * Macros to simplify comparison of different kinds of fields.  Use these
 * wherever possible to reduce the chance for silly typos.  Note that these
 * hard-wire the convention that the local variables in an Equal routine are
 * named 'a' and 'b'.
 *
 * (The Rust macros take those two locals as their first arguments; the
 * field is named as in the C, see node_field! in crate.rs.)
 */

/* Compare a simple scalar field (int, float, bool, enum, etc) */
macro_rules! COMPARE_SCALAR_FIELD {
    ($a:ident, $b:ident, $($fldname:tt).+) => {
        if node_field!($a, $($fldname).+) != node_field!($b, $($fldname).+) {
            return false;
        }
    };
}

/* Compare a field that is a pointer to some kind of Node or Node tree */
macro_rules! COMPARE_NODE_FIELD {
    ($a:ident, $b:ident, $($fldname:tt).+) => {
        if !equal(
            node_field!($a, $($fldname).+) as *const c_void,
            node_field!($b, $($fldname).+) as *const c_void,
        ) {
            return false;
        }
    };
}

/* Compare a field that is a pointer to a Bitmapset */
macro_rules! COMPARE_BITMAPSET_FIELD {
    ($a:ident, $b:ident, $($fldname:tt).+) => {
        if !bms_equal(node_field!($a, $($fldname).+), node_field!($b, $($fldname).+)) {
            return false;
        }
    };
}

/* Compare a field that is a pointer to a C string, or perhaps NULL */
macro_rules! COMPARE_STRING_FIELD {
    ($a:ident, $b:ident, $($fldname:tt).+) => {
        if !equalstr(node_field!($a, $($fldname).+), node_field!($b, $($fldname).+)) {
            return false;
        }
    };
}

/* Macro for comparing string fields that might be NULL */
#[inline(always)]
unsafe fn equalstr(a: *const c_char, b: *const c_char) -> bool {
    if !a.is_null() && !b.is_null() {
        strcmp(a, b) == 0
    } else {
        a == b
    }
}

/* Compare a field that is an inline array */
#[allow(unused_macros)] /* no node type has one that is compared */
macro_rules! COMPARE_ARRAY_FIELD {
    ($a:ident, $b:ident, $($fldname:tt).+) => {
        if memcmp(
            &raw const node_field!($a, $($fldname).+) as *const c_void,
            &raw const node_field!($b, $($fldname).+) as *const c_void,
            crate::size_of_pointee(&raw const node_field!($a, $($fldname).+)),
        ) != 0
        {
            return false;
        }
    };
}

/* Compare a field that is a pointer to a simple palloc'd object of size sz */
macro_rules! COMPARE_POINTER_FIELD {
    ($a:ident, $b:ident, $($fldname:tt).+, $sz:expr) => {
        if memcmp(
            node_field!($a, $($fldname).+) as *const c_void,
            node_field!($b, $($fldname).+) as *const c_void,
            $sz,
        ) != 0
        {
            return false;
        }
    };
}

/* Compare a parse location field (this is a no-op, per note above) */
macro_rules! COMPARE_LOCATION_FIELD {
    ($a:ident, $b:ident, $($fldname:tt).+) => {};
}

/* Compare a CoercionForm field (also a no-op, per comment in primnodes.h) */
#[allow(unused_macros)]
macro_rules! COMPARE_COERCIONFORM_FIELD {
    ($a:ident, $b:ident, $($fldname:tt).+) => {};
}

/* #include "equalfuncs.funcs.c" */
pg_sys::include_from_build_dir!("src/include/nodes/equalfuncs.funcs.rs");

/*
 * Support functions for nodes with custom_copy_equal attribute
 */

unsafe fn _equalConst(a: *const Const, b: *const Const) -> bool {
    COMPARE_SCALAR_FIELD!(a, b, consttype);
    COMPARE_SCALAR_FIELD!(a, b, consttypmod);
    COMPARE_SCALAR_FIELD!(a, b, constcollid);
    COMPARE_SCALAR_FIELD!(a, b, constlen);
    COMPARE_SCALAR_FIELD!(a, b, constisnull);
    COMPARE_SCALAR_FIELD!(a, b, constbyval);
    COMPARE_LOCATION_FIELD!(a, b, location);

    /*
     * We treat all NULL constants of the same type as equal. Someday this
     * might need to change?  But datumIsEqual doesn't work on nulls, so...
     */
    if (*a).constisnull {
        return true;
    }
    datumIsEqual(
        (*a).constvalue,
        (*b).constvalue,
        (*a).constbyval,
        (*a).constlen as c_int,
    )
}

#[allow(clippy::needless_bool)] /* the C's if (...) return false; return true; */
unsafe fn _equalExtensibleNode(a: *const ExtensibleNode, b: *const ExtensibleNode) -> bool {
    let methods: *const ExtensibleNodeMethods;

    COMPARE_STRING_FIELD!(a, b, extnodename);

    /* At this point, we know extnodename is the same for both nodes. */
    methods = GetExtensibleNodeMethods((*a).extnodename, false);

    /* compare the private fields */
    if !(*methods).nodeEqual.unwrap_unchecked()(a, b) {
        return false;
    }

    true
}

unsafe fn _equalA_Const(a: *const A_Const, b: *const A_Const) -> bool {
    COMPARE_SCALAR_FIELD!(a, b, isnull);
    /* Hack for in-line val field.  Also val is not valid if isnull is true */
    if !(*a).isnull
        && !equal(
            &raw const (*a).val as *const c_void,
            &raw const (*b).val as *const c_void,
        )
    {
        return false;
    }
    COMPARE_LOCATION_FIELD!(a, b, location);

    true
}

unsafe fn _equalBitmapset(a: *const Bitmapset, b: *const Bitmapset) -> bool {
    bms_equal(a, b)
}

/*
 * Lists are handled specially
 */
unsafe fn _equalList(a: *const List, b: *const List) -> bool {
    pg_func!(_equalList);
    let mut item_a: *const ListCell;
    let mut item_b: *const ListCell;

    /*
     * Try to reject by simple scalar checks before grovelling through all the
     * list elements...
     */
    COMPARE_SCALAR_FIELD!(a, b, type);
    COMPARE_SCALAR_FIELD!(a, b, length);

    /*
     * We place the switch outside the loop for the sake of efficiency; this
     * may not be worth doing...
     */
    match (*a).type_ {
        T_List => {
            forboth!(item_a, a, item_b, b, {
                if !equal(*lfirst(item_a), *lfirst(item_b)) {
                    return false;
                }
            });
        }
        T_IntList => {
            forboth!(item_a, a, item_b, b, {
                if *lfirst_int(item_a) != *lfirst_int(item_b) {
                    return false;
                }
            });
        }
        T_OidList => {
            forboth!(item_a, a, item_b, b, {
                if lfirst_oid(item_a) != lfirst_oid(item_b) {
                    return false;
                }
            });
        }
        T_XidList => {
            forboth!(item_a, a, item_b, b, {
                if *lfirst_xid(item_a) != *lfirst_xid(item_b) {
                    return false;
                }
            });
        }
        _ => {
            elog!(
                ERROR,
                "unrecognized list node type: %d",
                (*a).type_ as c_int
            );
            /* return false;		keep compiler quiet */
        }
    }

    /*
     * If we got here, we should have run out of elements of both lists
     */
    Assert!(item_a.is_null());
    Assert!(item_b.is_null());

    true
}

/* #include "equalfuncs.switch.c": the macro equalfuncs_switch!, used below */
pg_sys::include_from_build_dir!("src/include/nodes/equalfuncs.switch.rs");

/*
 * equal
 *	  returns whether two nodes are equal
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn equal(a: *const c_void, b: *const c_void) -> bool {
    pg_func!(equal);
    let retval: bool;

    if a == b {
        return true;
    }

    /*
     * note that a!=b, so only one of them can be NULL
     */
    if a.is_null() || b.is_null() {
        return false;
    }

    /*
     * are they the same type of nodes?
     */
    if nodeTag(a) != nodeTag(b) {
        return false;
    }

    /* Guard against stack overflow due to overly complex expressions */
    check_stack_depth();

    equalfuncs_switch!(a, b, retval,
        T_List | T_IntList | T_OidList | T_XidList => {
            retval = _equalList(a as *const List, b as *const List);
        }

        _ => {
            elog!(ERROR, "unrecognized node type: %d", nodeTag(a) as c_int);
            /* retval = false;		keep compiler quiet */
        }
    );

    retval
}
