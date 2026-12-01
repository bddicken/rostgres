/*-------------------------------------------------------------------------
 *
 * tsquery_util.rs
 *	  Utilities for tsquery datatype
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 *
 *
 * IDENTIFICATION
 *	  src/backend/utils/adt/tsquery_util.rs
 *
 * Ported from tsquery_util.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uint, c_void};
use core::mem::size_of;

use pg_sys::libc::{memcpy, memmove};
use pg_sys::*;

pg_check_decl!(QT2QTN(_, _));
pg_check_decl!(QTNFree(_));
pg_check_decl!(QTNodeCompare(_, _));
pg_check_decl!(QTNSort(_));
pg_check_decl!(QTNEq(_, _));
pg_check_decl!(QTNTernary(_));
pg_check_decl!(QTNBinary(_));
pg_check_decl!(QTN2QT(_));
pg_check_decl!(QTNCopy(_));
pg_check_decl!(QTNClearFlags(_, _));

/*
 * Build QTNode tree for a tsquery given in QueryItem array format.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn QT2QTN(in_: *mut QueryItem, operand: *mut c_char) -> *mut QTNode {
    let node: *mut QTNode = palloc0_object::<QTNode>();

    /* since this function recurses, it could be driven to stack overflow. */
    check_stack_depth();

    (*node).valnode = in_;

    if (*in_).type_ as c_int == QI_OPR {
        (*node).child = palloc0_array::<*mut QTNode>(2);
        *(*node).child.add(0) = QT2QTN(in_.add(1), operand);
        (*node).sign = (**(*node).child.add(0)).sign;
        if (*in_).qoperator.oper as c_int == OP_NOT {
            (*node).nchild = 1;
        } else {
            (*node).nchild = 2;
            /* left is a uint32 */
            *(*node).child.add(1) = QT2QTN(in_.add((*in_).qoperator.left as usize), operand);
            (*node).sign |= (**(*node).child.add(1)).sign;
        }
    } else if !operand.is_null() {
        /* distance is a 20-bit field of a uint32 */
        (*node).word = operand.add(QueryOperand::distance_raw(&raw const (*in_).qoperand) as usize);
        (*node).sign = (1 as uint32) << (((*in_).qoperand.valcrc as c_uint) % 32);
    }

    node
}

/*
 * Free a QTNode tree.
 *
 * Referenced "word" and "valnode" items are freed if marked as transient
 * by flags.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn QTNFree(in_: *mut QTNode) {
    if in_.is_null() {
        return;
    }

    /* since this function recurses, it could be driven to stack overflow. */
    check_stack_depth();

    /* QTN_xxx are ints, converted to the uint32 of flags */
    if (*(*in_).valnode).type_ as c_int == QI_VAL
        && !(*in_).word.is_null()
        && ((*in_).flags & QTN_WORDFREE as uint32) != 0
    {
        pfree((*in_).word as *mut c_void);
    }

    if (*(*in_).valnode).type_ as c_int == QI_OPR {
        let mut i: c_int;

        i = 0;
        while i < (*in_).nchild {
            QTNFree(*(*in_).child.offset(i as isize));
            i += 1;
        }
    }
    if !(*in_).child.is_null() {
        pfree((*in_).child as *mut c_void);
    }

    if ((*in_).flags & QTN_NEEDFREE as uint32) != 0 {
        pfree((*in_).valnode as *mut c_void);
    }

    pfree(in_ as *mut c_void);
}

/*
 * Sort comparator for QTNodes.
 *
 * The sort order is somewhat arbitrary.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn QTNodeCompare(an: *mut QTNode, bn: *mut QTNode) -> c_int {
    pg_func!(QTNodeCompare);

    /* since this function recurses, it could be driven to stack overflow. */
    check_stack_depth();

    if (*(*an).valnode).type_ != (*(*bn).valnode).type_ {
        return if (*(*an).valnode).type_ > (*(*bn).valnode).type_ {
            -1
        } else {
            1
        };
    }

    if (*(*an).valnode).type_ as c_int == QI_OPR {
        let ao: *mut QueryOperator = &raw mut (*(*an).valnode).qoperator;
        let bo: *mut QueryOperator = &raw mut (*(*bn).valnode).qoperator;

        if (*ao).oper != (*bo).oper {
            return if (*ao).oper > (*bo).oper { -1 } else { 1 };
        }

        if (*an).nchild != (*bn).nchild {
            return if (*an).nchild > (*bn).nchild { -1 } else { 1 };
        }

        {
            let mut i: c_int;
            let mut res: c_int;

            i = 0;
            while i < (*an).nchild {
                res = QTNodeCompare(
                    *(*an).child.offset(i as isize),
                    *(*bn).child.offset(i as isize),
                );
                if res != 0 {
                    return res;
                }
                i += 1;
            }
        }

        if (*ao).oper as c_int == OP_PHRASE && (*ao).distance != (*bo).distance {
            return if (*ao).distance > (*bo).distance {
                -1
            } else {
                1
            };
        }

        0
    } else if (*(*an).valnode).type_ as c_int == QI_VAL {
        let ao: *mut QueryOperand = &raw mut (*(*an).valnode).qoperand;
        let bo: *mut QueryOperand = &raw mut (*(*bn).valnode).qoperand;

        if (*ao).valcrc != (*bo).valcrc {
            return if (*ao).valcrc > (*bo).valcrc { -1 } else { 1 };
        }

        /* length is a 12-bit field of a uint32, converted to the int parameter */
        tsCompareString(
            (*an).word,
            QueryOperand::length_raw(ao) as c_int,
            (*bn).word,
            QueryOperand::length_raw(bo) as c_int,
            false,
        )
    } else {
        elog!(
            ERROR,
            "unrecognized QueryItem type: %d",
            (*(*an).valnode).type_ as c_int
        );
    }
}

/*
 * qsort comparator for QTNode pointers.
 *
 * Static in the C, but called through the comparator argument of qsort(),
 * a C function pointer, so it has the C ABI.
 */
unsafe extern "C" fn cmpQTN(a: *const c_void, b: *const c_void) -> c_int {
    QTNodeCompare(*(a as *const *mut QTNode), *(b as *const *mut QTNode))
}

/*
 * Canonicalize a QTNode tree by sorting the children of AND/OR nodes
 * into an arbitrary but well-defined order.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn QTNSort(in_: *mut QTNode) {
    let mut i: c_int;

    /* since this function recurses, it could be driven to stack overflow. */
    check_stack_depth();

    if (*(*in_).valnode).type_ as c_int != QI_OPR {
        return;
    }

    i = 0;
    while i < (*in_).nchild {
        QTNSort(*(*in_).child.offset(i as isize));
        i += 1;
    }
    if (*in_).nchild > 1 && (*(*in_).valnode).qoperator.oper as c_int != OP_PHRASE {
        /* nchild is an int32, converted to the size_t parameter */
        qsort(
            (*in_).child,
            (*in_).nchild as usize,
            size_of::<*mut QTNode>(),
            cmpQTN,
        );
    }
}

/*
 * Are two QTNode trees equal according to QTNodeCompare?
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn QTNEq(a: *mut QTNode, b: *mut QTNode) -> bool {
    let sign: uint32 = (*a).sign & (*b).sign;

    if !(sign == (*a).sign && sign == (*b).sign) {
        return false;
    }

    QTNodeCompare(a, b) == 0
}

/*
 * Remove unnecessary intermediate nodes. For example:
 *
 *	OR			OR
 * a  OR	-> a b c
 *	 b	c
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn QTNTernary(in_: *mut QTNode) {
    let mut i: c_int;

    /* since this function recurses, it could be driven to stack overflow. */
    check_stack_depth();

    if (*(*in_).valnode).type_ as c_int != QI_OPR {
        return;
    }

    i = 0;
    while i < (*in_).nchild {
        QTNTernary(*(*in_).child.offset(i as isize));
        i += 1;
    }

    /* Only AND and OR are associative, so don't flatten other node types */
    if (*(*in_).valnode).qoperator.oper as c_int != OP_AND
        && (*(*in_).valnode).qoperator.oper as c_int != OP_OR
    {
        return;
    }

    i = 0;
    while i < (*in_).nchild {
        let cc: *mut QTNode = *(*in_).child.offset(i as isize);

        if (*(*cc).valnode).type_ as c_int == QI_OPR
            && (*(*in_).valnode).qoperator.oper == (*(*cc).valnode).qoperator.oper
        {
            let oldnchild: c_int = (*in_).nchild;

            (*in_).nchild = (*in_).nchild.wrapping_add((*cc).nchild.wrapping_sub(1));
            /* nchild is an int32, converted to the Size parameter */
            (*in_).child = repalloc_array((*in_).child, (*in_).nchild as Size);

            if i + 1 != oldnchild {
                /* the int count is converted to size_t by the multiplication */
                memmove(
                    (*in_)
                        .child
                        .offset(i as isize)
                        .offset((*cc).nchild as isize) as *mut c_void,
                    (*in_).child.offset(i as isize).offset(1) as *const c_void,
                    ((oldnchild - i - 1) as usize).wrapping_mul(size_of::<*mut QTNode>()),
                );
            }

            memcpy(
                (*in_).child.offset(i as isize) as *mut c_void,
                (*cc).child as *const c_void,
                ((*cc).nchild as usize).wrapping_mul(size_of::<*mut QTNode>()),
            );
            i += (*cc).nchild - 1;

            if ((*cc).flags & QTN_NEEDFREE as uint32) != 0 {
                pfree((*cc).valnode as *mut c_void);
            }
            pfree(cc as *mut c_void);
        }
        i += 1;
    }
}

/*
 * Convert a tree to binary tree by inserting intermediate nodes.
 * (Opposite of QTNTernary)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn QTNBinary(in_: *mut QTNode) {
    let mut i: c_int;

    /* since this function recurses, it could be driven to stack overflow. */
    check_stack_depth();

    if (*(*in_).valnode).type_ as c_int != QI_OPR {
        return;
    }

    i = 0;
    while i < (*in_).nchild {
        QTNBinary(*(*in_).child.offset(i as isize));
        i += 1;
    }

    while (*in_).nchild > 2 {
        let nn: *mut QTNode = palloc0_object::<QTNode>();

        (*nn).valnode = palloc0_object::<QueryItem>();
        (*nn).child = palloc0_array::<*mut QTNode>(2);

        (*nn).nchild = 2;
        /* QTN_NEEDFREE is an int, converted to the uint32 of flags */
        (*nn).flags = QTN_NEEDFREE as uint32;

        *(*nn).child.add(0) = *(*in_).child.add(0);
        *(*nn).child.add(1) = *(*in_).child.add(1);
        (*nn).sign = (**(*nn).child.add(0)).sign | (**(*nn).child.add(1)).sign;

        (*(*nn).valnode).type_ = (*(*in_).valnode).type_;
        (*(*nn).valnode).qoperator.oper = (*(*in_).valnode).qoperator.oper;

        *(*in_).child.add(0) = nn;
        *(*in_).child.add(1) = *(*in_).child.offset(((*in_).nchild - 1) as isize);
        (*in_).nchild -= 1;
    }
}

/*
 * Count the total length of operand strings in tree (including '\0'-
 * terminators) and the total number of nodes.
 * Caller must initialize *sumlen and *nnode to zeroes.
 */
unsafe fn cntsize(in_: *mut QTNode, sumlen: *mut usize, nnode: *mut usize) {
    /* since this function recurses, it could be driven to stack overflow. */
    check_stack_depth();

    *nnode = (*nnode).wrapping_add(1);
    if (*(*in_).valnode).type_ as c_int == QI_OPR {
        let mut i: c_int;

        i = 0;
        while i < (*in_).nchild {
            cntsize(*(*in_).child.offset(i as isize), sumlen, nnode);
            i += 1;
        }
    } else {
        /* length + 1 is computed in uint32 (it is at most 4096), then converted */
        *sumlen = (*sumlen).wrapping_add(
            (QueryOperand::length_raw(&raw const (*(*in_).valnode).qoperand) + 1) as usize,
        );
    }
}

#[repr(C)]
struct QTN2QTState {
    curitem: *mut QueryItem,
    operand: *mut c_char,
    curoperand: *mut c_char,
}

/*
 * Recursively convert a QTNode tree into flat tsquery format.
 * Caller must have allocated arrays of the correct size.
 */
unsafe fn fillQT(state: *mut QTN2QTState, in_: *mut QTNode) {
    pg_func!(fillQT);

    /* since this function recurses, it could be driven to stack overflow. */
    check_stack_depth();

    if (*(*in_).valnode).type_ as c_int == QI_VAL {
        let distance: usize;
        /* length is a 12-bit field of a uint32 */
        let length: uint32 = QueryOperand::length_raw(&raw const (*(*in_).valnode).qoperand);

        memcpy(
            (*state).curitem as *mut c_void,
            (*in_).valnode as *const c_void,
            size_of::<QueryOperand>(),
        );

        memcpy(
            (*state).curoperand as *mut c_void,
            (*in_).word as *const c_void,
            length as usize,
        );
        /* the ptrdiff_t is converted to size_t by the assignment */
        distance = (*state).curoperand.offset_from((*state).operand) as usize;
        /* MAXSTRPOS is an int, converted to size_t by the comparison */
        if distance > MAXSTRPOS as usize {
            ereport!(
                ERROR,
                errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
                errmsg!("tsquery is too large")
            );
        }
        /* stored into the 20-bit field, keeping the low 20 bits */
        QueryOperand::set_distance_raw(&raw mut (*(*state).curitem).qoperand, distance as uint32);
        *(*state).curoperand.add(length as usize) = b'\0' as c_char;
        (*state).curoperand = (*state).curoperand.add((length + 1) as usize);
        (*state).curitem = (*state).curitem.add(1);
    } else {
        let curitem: *mut QueryItem = (*state).curitem;

        Assert!((*(*in_).valnode).type_ as c_int == QI_OPR);

        memcpy(
            (*state).curitem as *mut c_void,
            (*in_).valnode as *const c_void,
            size_of::<QueryOperator>(),
        );

        Assert!((*in_).nchild <= 2);
        (*state).curitem = (*state).curitem.add(1);

        fillQT(state, *(*in_).child.add(0));

        if (*in_).nchild == 2 {
            /* the ptrdiff_t is converted to the uint32 of left */
            (*curitem).qoperator.left = (*state).curitem.offset_from(curitem) as uint32;
            fillQT(state, *(*in_).child.add(1));
        }
    }
}

/*
 * Build flat tsquery from a QTNode tree.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn QTN2QT(in_: *mut QTNode) -> TSQuery {
    pg_func!(QTN2QT);
    let out: TSQuery;
    let len: c_int;
    let mut sumlen: usize = 0;
    let mut nnode: usize = 0;
    /* every field is assigned below before it is read */
    let mut state: QTN2QTState = QTN2QTState {
        curitem: core::ptr::null_mut(),
        operand: core::ptr::null_mut(),
        curoperand: core::ptr::null_mut(),
    };

    cntsize(in_, &raw mut sumlen, &raw mut nnode);

    if TSQUERY_TOO_BIG(nnode, sumlen) {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
            errmsg!("tsquery is too large")
        );
    }
    /*
     * COMPUTESIZE is computed in size_t and the result converted to int.  The
     * twin takes its operands as int32; TSQUERY_TOO_BIG has just bounded both
     * size_t values below MaxAllocSize, so the round trip through int32 is
     * exact and the sum is the C's.
     */
    len = COMPUTESIZE(nnode as int32, sumlen as int32) as c_int;

    /* len is converted to the Size parameters */
    out = palloc0(len as Size) as TSQuery;
    SET_VARSIZE(out, len as Size);
    /* the size_t is converted to the int32 of size */
    (*out).size = nnode as int32;

    state.curitem = GETQUERY(out);
    state.curoperand = GETOPERAND(out);
    state.operand = state.curoperand;

    fillQT(&raw mut state, in_);
    out
}

/*
 * Copy a QTNode tree.
 *
 * Modifiable copies of the words and valnodes are made, too.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn QTNCopy(in_: *mut QTNode) -> *mut QTNode {
    let out: *mut QTNode;

    /* since this function recurses, it could be driven to stack overflow. */
    check_stack_depth();

    out = palloc_object::<QTNode>();

    *out = *in_;
    (*out).valnode = palloc_object::<QueryItem>();
    *(*out).valnode = *(*in_).valnode;
    (*out).flags |= QTN_NEEDFREE as uint32;

    if (*(*in_).valnode).type_ as c_int == QI_VAL {
        /* length is a 12-bit field of a uint32 */
        let length: uint32 = QueryOperand::length_raw(&raw const (*(*in_).valnode).qoperand);

        (*out).word = palloc((length + 1) as Size) as *mut c_char;
        memcpy(
            (*out).word as *mut c_void,
            (*in_).word as *const c_void,
            length as usize,
        );
        *(*out).word.add(length as usize) = b'\0' as c_char;
        (*out).flags |= QTN_WORDFREE as uint32;
    } else {
        let mut i: c_int;

        /* nchild is an int32, converted to the Size parameter */
        (*out).child = palloc_array::<*mut QTNode>((*in_).nchild as Size);

        i = 0;
        while i < (*in_).nchild {
            *(*out).child.offset(i as isize) = QTNCopy(*(*in_).child.offset(i as isize));
            i += 1;
        }
    }

    out
}

/*
 * Clear the specified flag bit(s) in all nodes of a QTNode tree.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn QTNClearFlags(in_: *mut QTNode, flags: uint32) {
    /* since this function recurses, it could be driven to stack overflow. */
    check_stack_depth();

    (*in_).flags &= !flags;

    if (*(*in_).valnode).type_ as c_int != QI_VAL {
        let mut i: c_int;

        i = 0;
        while i < (*in_).nchild {
            QTNClearFlags(*(*in_).child.offset(i as isize), flags);
            i += 1;
        }
    }
}
