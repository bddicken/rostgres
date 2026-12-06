/*-------------------------------------------------------------------------
 *
 * copyfuncs.rs
 *	  Copy functions for Postgres tree nodes.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/nodes/copyfuncs.rs
 *
 * Ported from copyfuncs.c.  The C #includes copyfuncs.funcs.c and
 * copyfuncs.switch.c, which gen_node_support.pl writes; this file includes
 * their Rust twins, copyfuncs.funcs.rs and copyfuncs.switch.rs, which the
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

use core::ffi::{c_int, c_void};
use core::ptr::null_mut;

use pg_sys::libc::memcpy;
use pg_sys::*;

use crate::size_of_pointee;

pg_check_decl!(copyObjectImpl(_));

/*
 * Macros to simplify copying of different kinds of fields.  Use these
 * wherever possible to reduce the chance for silly typos.  Note that these
 * hard-wire the convention that the local variables in a Copy routine are
 * named 'newnode' and 'from'.
 *
 * (The Rust macros take those two locals as their first arguments; the
 * field is named as in the C, see node_field! in crate.rs.)
 */

/* Copy a simple scalar field (int, float, bool, enum, etc) */
macro_rules! COPY_SCALAR_FIELD {
    ($newnode:ident, $from:ident, $($fldname:tt).+) => {
        node_field!($newnode, $($fldname).+) = node_field!($from, $($fldname).+)
    };
}

/* Copy a field that is a pointer to some kind of Node or Node tree */
macro_rules! COPY_NODE_FIELD {
    ($newnode:ident, $from:ident, $($fldname:tt).+) => {
        node_field!($newnode, $($fldname).+) =
            copyObjectImpl(node_field!($from, $($fldname).+) as *const c_void) as _
    };
}

/* Copy a field that is a pointer to a Bitmapset */
macro_rules! COPY_BITMAPSET_FIELD {
    ($newnode:ident, $from:ident, $($fldname:tt).+) => {
        node_field!($newnode, $($fldname).+) = bms_copy(node_field!($from, $($fldname).+))
    };
}

/* Copy a field that is a pointer to a C string, or perhaps NULL */
macro_rules! COPY_STRING_FIELD {
    ($newnode:ident, $from:ident, $($fldname:tt).+) => {
        node_field!($newnode, $($fldname).+) = if !node_field!($from, $($fldname).+).is_null() {
            pstrdup(node_field!($from, $($fldname).+))
        } else {
            null_mut()
        }
    };
}

/* Copy a field that is an inline array */
macro_rules! COPY_ARRAY_FIELD {
    ($newnode:ident, $from:ident, $($fldname:tt).+) => {
        memcpy(
            &raw mut node_field!($newnode, $($fldname).+) as *mut c_void,
            &raw const node_field!($from, $($fldname).+) as *const c_void,
            size_of_pointee(&raw const node_field!($newnode, $($fldname).+)),
        )
    };
}

/* Copy a field that is a pointer to a simple palloc'd object of size sz */
macro_rules! COPY_POINTER_FIELD {
    ($newnode:ident, $from:ident, $($fldname:tt).+, $sz:expr) => {{
        let _size: Size = $sz;
        if _size > 0 {
            node_field!($newnode, $($fldname).+) = palloc(_size) as _;
            memcpy(
                node_field!($newnode, $($fldname).+) as *mut c_void,
                node_field!($from, $($fldname).+) as *const c_void,
                _size,
            );
        }
    }};
}

/* Copy a parse location field (for Copy, this is same as scalar case) */
macro_rules! COPY_LOCATION_FIELD {
    ($newnode:ident, $from:ident, $($fldname:tt).+) => {
        node_field!($newnode, $($fldname).+) = node_field!($from, $($fldname).+)
    };
}

/* #include "copyfuncs.funcs.c" */
pg_sys::include_from_build_dir!("src/include/nodes/copyfuncs.funcs.rs");

/*
 * Support functions for nodes with custom_copy_equal attribute
 */

unsafe fn _copyConst(from: *const Const) -> *mut Const {
    let newnode: *mut Const = makeNode::<Const>(T_Const);

    COPY_SCALAR_FIELD!(newnode, from, consttype);
    COPY_SCALAR_FIELD!(newnode, from, consttypmod);
    COPY_SCALAR_FIELD!(newnode, from, constcollid);
    COPY_SCALAR_FIELD!(newnode, from, constlen);

    if (*from).constbyval || (*from).constisnull {
        /*
         * passed by value so just copy the datum. Also, don't try to copy
         * struct when value is null!
         */
        (*newnode).constvalue = (*from).constvalue;
    } else {
        /*
         * passed by reference.  We need a palloc'd copy.
         */
        (*newnode).constvalue = datumCopy(
            (*from).constvalue,
            (*from).constbyval,
            (*from).constlen as c_int,
        );
    }

    COPY_SCALAR_FIELD!(newnode, from, constisnull);
    COPY_SCALAR_FIELD!(newnode, from, constbyval);
    COPY_LOCATION_FIELD!(newnode, from, location);

    newnode
}

unsafe fn _copyA_Const(from: *const A_Const) -> *mut A_Const {
    pg_func!(_copyA_Const);
    let newnode: *mut A_Const = makeNode::<A_Const>(T_A_Const);

    COPY_SCALAR_FIELD!(newnode, from, isnull);
    if !(*from).isnull {
        /* This part must duplicate other _copy*() functions. */
        COPY_SCALAR_FIELD!(newnode, from, val.node.type);
        match nodeTag(&raw const (*from).val) {
            T_Integer => {
                COPY_SCALAR_FIELD!(newnode, from, val.ival.ival);
            }
            T_Float => {
                COPY_STRING_FIELD!(newnode, from, val.fval.fval);
            }
            T_Boolean => {
                COPY_SCALAR_FIELD!(newnode, from, val.boolval.boolval);
            }
            T_String => {
                COPY_STRING_FIELD!(newnode, from, val.sval.sval);
            }
            T_BitString => {
                COPY_STRING_FIELD!(newnode, from, val.bsval.bsval);
            }
            _ => {
                elog!(
                    ERROR,
                    "unrecognized node type: %d",
                    nodeTag(&raw const (*from).val) as c_int
                );
            }
        }
    }

    COPY_LOCATION_FIELD!(newnode, from, location);

    newnode
}

unsafe fn _copyExtensibleNode(from: *const ExtensibleNode) -> *mut ExtensibleNode {
    let newnode: *mut ExtensibleNode;
    let methods: *const ExtensibleNodeMethods;

    methods = GetExtensibleNodeMethods((*from).extnodename, false);
    newnode = newNode((*methods).node_size, T_ExtensibleNode) as *mut ExtensibleNode;
    COPY_STRING_FIELD!(newnode, from, extnodename);

    /* copy the private fields */
    (*methods).nodeCopy.unwrap_unchecked()(newnode, from);

    newnode
}

unsafe fn _copyBitmapset(from: *const Bitmapset) -> *mut Bitmapset {
    bms_copy(from)
}

/* #include "copyfuncs.switch.c": the macro copyfuncs_switch!, used below */
pg_sys::include_from_build_dir!("src/include/nodes/copyfuncs.switch.rs");

/*
 * copyObjectImpl -- implementation of copyObject(); see nodes/nodes.h
 *
 * Create a copy of a Node tree or list.  This is a "deep" copy: all
 * substructure is copied too, recursively.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn copyObjectImpl(from: *const c_void) -> *mut c_void {
    pg_func!(copyObjectImpl);
    let retval: *mut c_void;

    if from.is_null() {
        return null_mut();
    }

    /* Guard against stack overflow due to overly complex expressions */
    check_stack_depth();

    copyfuncs_switch!(from, retval,
        T_List => {
            retval = list_copy_deep(from as *const List) as *mut c_void;
        }

        /*
         * Lists of integers, OIDs and XIDs don't need to be deep-copied,
         * so we perform a shallow copy via list_copy()
         */
        T_IntList | T_OidList | T_XidList => {
            retval = list_copy(from as *const List) as *mut c_void;
        }

        _ => {
            elog!(ERROR, "unrecognized node type: %d", nodeTag(from) as c_int);
            /* retval = NULL;		keep compiler quiet */
        }
    );

    retval
}
