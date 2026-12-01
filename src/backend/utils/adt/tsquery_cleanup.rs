/*-------------------------------------------------------------------------
 *
 * tsquery_cleanup.rs
 *	 Cleanup query from NOT values and/or stopword
 *	 Utility functions to correct work.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 *
 *
 * IDENTIFICATION
 *	  src/backend/utils/adt/tsquery_cleanup.rs
 *
 * Ported from tsquery_cleanup.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::size_of;
use core::ptr::null_mut;

use pg_sys::libc::memcpy;
use pg_sys::*;

pg_check_decl!(clean_NOT(_, _));
pg_check_decl!(cleanup_tsquery_stopwords(_, _));

#[repr(C)]
#[allow(clippy::upper_case_acronyms)] /* the C's name */
struct NODE {
    left: *mut NODE,
    right: *mut NODE,
    valnode: *mut QueryItem,
}

/*
 * make query tree from plain view of query
 */
unsafe fn maketree(in_: *mut QueryItem) -> *mut NODE {
    let node: *mut NODE = palloc_object::<NODE>();

    /* since this function recurses, it could be driven to stack overflow. */
    check_stack_depth();

    (*node).valnode = in_;
    /* node->right = node->left = NULL; */
    (*node).left = null_mut();
    (*node).right = (*node).left;
    if (*in_).type_ as c_int == QI_OPR {
        (*node).right = maketree(in_.add(1));
        if (*in_).qoperator.oper as c_int != OP_NOT {
            /* left is a uint32 */
            (*node).left = maketree(in_.add((*in_).qoperator.left as usize));
        }
    }
    node
}

/*
 * Internal state for plaintree and plainnode
 */
#[repr(C)]
#[allow(clippy::upper_case_acronyms)] /* the C's name */
struct PLAINTREE {
    ptr: *mut QueryItem,
    len: c_int, /* allocated size of ptr */
    cur: c_int, /* number of elements in ptr */
}

unsafe fn plainnode(state: *mut PLAINTREE, node: *mut NODE) {
    /* since this function recurses, it could be driven to stack overflow. */
    check_stack_depth();

    if (*state).cur == (*state).len {
        (*state).len = (*state).len.wrapping_mul(2);
        /* int * size_t is computed in size_t */
        (*state).ptr = repalloc(
            (*state).ptr as *mut c_void,
            ((*state).len as usize).wrapping_mul(size_of::<QueryItem>()),
        ) as *mut QueryItem;
    }
    memcpy(
        (*state).ptr.offset((*state).cur as isize) as *mut c_void,
        (*node).valnode as *const c_void,
        size_of::<QueryItem>(),
    );
    if (*(*node).valnode).type_ as c_int == QI_VAL {
        (*state).cur += 1;
    } else if (*(*node).valnode).qoperator.oper as c_int == OP_NOT {
        (*(*state).ptr.offset((*state).cur as isize)).qoperator.left = 1;
        (*state).cur += 1;
        plainnode(state, (*node).right);
    } else {
        let cur: c_int = (*state).cur;

        (*state).cur += 1;
        plainnode(state, (*node).right);
        /* the int difference is converted to the uint32 field */
        (*(*state).ptr.offset(cur as isize)).qoperator.left = ((*state).cur - cur) as uint32;
        plainnode(state, (*node).left);
    }
    pfree(node as *mut c_void);
}

/*
 * make plain view of tree from a NODE-tree representation
 */
unsafe fn plaintree(root: *mut NODE, len: *mut c_int) -> *mut QueryItem {
    /* every field is assigned below before it is read */
    let mut pl: PLAINTREE = PLAINTREE {
        ptr: null_mut(),
        len: 0,
        cur: 0,
    };

    pl.cur = 0;
    pl.len = 16;
    if !root.is_null()
        && ((*(*root).valnode).type_ as c_int == QI_VAL
            || (*(*root).valnode).type_ as c_int == QI_OPR)
    {
        pl.ptr = palloc((pl.len as usize).wrapping_mul(size_of::<QueryItem>())) as *mut QueryItem;
        plainnode(&raw mut pl, root);
    } else {
        pl.ptr = null_mut();
    }
    *len = pl.cur;
    pl.ptr
}

unsafe fn freetree(node: *mut NODE) {
    /* since this function recurses, it could be driven to stack overflow. */
    check_stack_depth();

    if node.is_null() {
        return;
    }
    if !(*node).left.is_null() {
        freetree((*node).left);
    }
    if !(*node).right.is_null() {
        freetree((*node).right);
    }
    pfree(node as *mut c_void);
}

/*
 * clean tree for ! operator.
 * It's useful for debug, but in
 * other case, such view is used with search in index.
 * Operator ! always return TRUE
 */
unsafe fn clean_NOT_intree(node: *mut NODE) -> *mut NODE {
    /* since this function recurses, it could be driven to stack overflow. */
    check_stack_depth();

    if (*(*node).valnode).type_ as c_int == QI_VAL {
        return node;
    }

    if (*(*node).valnode).qoperator.oper as c_int == OP_NOT {
        freetree(node);
        return null_mut();
    }

    /* operator & or | */
    if (*(*node).valnode).qoperator.oper as c_int == OP_OR {
        /*
         * if ((node->left = clean_NOT_intree(node->left)) == NULL ||
         *     (node->right = clean_NOT_intree(node->right)) == NULL)
         *
         * The right side is evaluated only if the left one is false, as
         * with ||.
         */
        let mut failed: bool;

        (*node).left = clean_NOT_intree((*node).left);
        failed = (*node).left.is_null();
        if !failed {
            (*node).right = clean_NOT_intree((*node).right);
            failed = (*node).right.is_null();
        }
        if failed {
            freetree(node);
            return null_mut();
        }
    } else {
        let mut res: *mut NODE = node;

        Assert!(
            (*(*node).valnode).qoperator.oper as c_int == OP_AND
                || (*(*node).valnode).qoperator.oper as c_int == OP_PHRASE
        );

        (*node).left = clean_NOT_intree((*node).left);
        (*node).right = clean_NOT_intree((*node).right);
        if (*node).left.is_null() && (*node).right.is_null() {
            pfree(node as *mut c_void);
            res = null_mut();
        } else if (*node).left.is_null() {
            res = (*node).right;
            pfree(node as *mut c_void);
        } else if (*node).right.is_null() {
            res = (*node).left;
            pfree(node as *mut c_void);
        }
        return res;
    }
    node
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn clean_NOT(ptr: *mut QueryItem, len: *mut c_int) -> *mut QueryItem {
    let root: *mut NODE = maketree(ptr);

    plaintree(clean_NOT_intree(root), len)
}

/*
 * Remove QI_VALSTOP (stopword) nodes from query tree.
 *
 * Returns NULL if the query degenerates to nothing.  Input must not be NULL.
 *
 * When we remove a phrase operator due to removing one or both of its
 * arguments, we might need to adjust the distance of a parent phrase
 * operator.  For example, 'a' is a stopword, so:
 *		(b <-> a) <-> c  should become	b <2> c
 *		b <-> (a <-> c)  should become	b <2> c
 *		(b <-> (a <-> a)) <-> c  should become	b <3> c
 *		b <-> ((a <-> a) <-> c)  should become	b <3> c
 * To handle that, we define two output parameters:
 *		ladd: amount to add to a phrase distance to the left of this node
 *		radd: amount to add to a phrase distance to the right of this node
 * We need two outputs because we could need to bubble up adjustments to two
 * different parent phrase operators.  Consider
 *		w <-> (((a <-> x) <2> (y <3> a)) <-> z)
 * After we've removed the two a's and are considering the <2> node (which is
 * now just x <2> y), we have an ladd distance of 1 that needs to propagate
 * up to the topmost (leftmost) <->, and an radd distance of 3 that needs to
 * propagate to the rightmost <->, so that we'll end up with
 *		w <2> ((x <2> y) <4> z)
 * Near the bottom of the tree, we may have subtrees consisting only of
 * stopwords.  The distances of any phrase operators within such a subtree are
 * summed and propagated to both ladd and radd, since we don't know which side
 * of the lowest surviving phrase operator we are in.  The rule is that any
 * subtree that degenerates to NULL must return equal values of ladd and radd,
 * and the parent node dealing with it should incorporate only one of those.
 *
 * Currently, we only implement this adjustment for adjacent phrase operators.
 * Thus for example 'x <-> ((a <-> y) | z)' will become 'x <-> (y | z)', which
 * isn't ideal, but there is no way to represent the really desired semantics
 * without some redesign of the tsquery structure.  Certainly it would not be
 * any better to convert that to 'x <2> (y | z)'.  Since this is such a weird
 * corner case, let it go for now.  But we can fix it in cases where the
 * intervening non-phrase operator also gets removed, for example
 * '((x <-> a) | a) <-> y' will become 'x <2> y'.
 */
unsafe fn clean_stopword_intree(node: *mut NODE, ladd: *mut c_int, radd: *mut c_int) -> *mut NODE {
    /* since this function recurses, it could be driven to stack overflow. */
    check_stack_depth();

    /* default output parameters indicate no change in parent distance */
    /* *ladd = *radd = 0; */
    *radd = 0;
    *ladd = *radd;

    if (*(*node).valnode).type_ as c_int == QI_VAL {
        return node;
    } else if (*(*node).valnode).type_ as c_int == QI_VALSTOP {
        pfree(node as *mut c_void);
        return null_mut();
    }

    Assert!((*(*node).valnode).type_ as c_int == QI_OPR);

    if (*(*node).valnode).qoperator.oper as c_int == OP_NOT {
        /* NOT doesn't change pattern width, so just report child distances */
        (*node).right = clean_stopword_intree((*node).right, ladd, radd);
        if (*node).right.is_null() {
            freetree(node);
            return null_mut();
        }
    } else {
        let mut res: *mut NODE = node;
        let isphrase: bool;
        let ndistance: c_int;
        /* uninitialized in the C; each is set by the recursive calls */
        let mut lladd: c_int = 0;
        let mut lradd: c_int = 0;
        let mut rladd: c_int = 0;
        let mut rradd: c_int = 0;

        /* First, recurse */
        (*node).left = clean_stopword_intree((*node).left, &raw mut lladd, &raw mut lradd);
        (*node).right = clean_stopword_intree((*node).right, &raw mut rladd, &raw mut rradd);

        /* Check if current node is OP_PHRASE, get its distance */
        isphrase = (*(*node).valnode).qoperator.oper as c_int == OP_PHRASE;
        /* distance is an int16, promoted to int */
        ndistance = if isphrase {
            (*(*node).valnode).qoperator.distance as c_int
        } else {
            0
        };

        if (*node).left.is_null() && (*node).right.is_null() {
            /*
             * When we collapse out a phrase node entirely, propagate its own
             * distance into both *ladd and *radd; it is the responsibility of
             * the parent node to count it only once.  Also, for a phrase
             * node, distances coming from children are summed and propagated
             * up to parent (we assume lladd == lradd and rladd == rradd, else
             * rule was broken at a lower level).  But if this isn't a phrase
             * node, take the larger of the two child distances; that
             * corresponds to what TS_execute will do in non-stopword cases.
             */
            if isphrase {
                /* *ladd = *radd = lladd + ndistance + rladd; */
                *radd = lladd.wrapping_add(ndistance).wrapping_add(rladd);
                *ladd = *radd;
            } else {
                /* *ladd = *radd = Max(lladd, rladd); */
                *radd = Max(lladd, rladd);
                *ladd = *radd;
            }
            freetree(node);
            return null_mut();
        } else if (*node).left.is_null() {
            /* Removing this operator and left subnode */
            /* lladd and lradd are equal/redundant, don't count both */
            if isphrase {
                /* operator's own distance must propagate to left */
                *ladd = lladd.wrapping_add(ndistance).wrapping_add(rladd);
                *radd = rradd;
            } else {
                /* at non-phrase op, just forget the left subnode entirely */
                *ladd = rladd;
                *radd = rradd;
            }
            res = (*node).right;
            pfree(node as *mut c_void);
        } else if (*node).right.is_null() {
            /* Removing this operator and right subnode */
            /* rladd and rradd are equal/redundant, don't count both */
            if isphrase {
                /* operator's own distance must propagate to right */
                *ladd = lladd;
                *radd = lradd.wrapping_add(ndistance).wrapping_add(rradd);
            } else {
                /* at non-phrase op, just forget the right subnode entirely */
                *ladd = lladd;
                *radd = lradd;
            }
            res = (*node).left;
            pfree(node as *mut c_void);
        } else if isphrase {
            /* Absorb appropriate corrections at this level */
            /* int16 += int is computed in int and truncated back */
            (*(*node).valnode).qoperator.distance = ((*(*node).valnode).qoperator.distance as c_int)
                .wrapping_add(lradd.wrapping_add(rladd))
                as int16;
            /* Propagate up any unaccounted-for corrections */
            *ladd = lladd;
            *radd = rradd;
        } else {
            /* We're keeping a non-phrase operator, so ladd/radd remain 0 */
        }

        return res;
    }
    node
}

/*
 * Number of elements in query tree
 */
#[allow(unused_assignments)] /* size's initializer is the C's, though never read */
unsafe fn calcstrlen(node: *mut NODE) -> int32 {
    let mut size: int32 = 0;

    if (*(*node).valnode).type_ as c_int == QI_VAL {
        /* length is a 12-bit field of a uint32, promoted to int */
        size = QueryOperand::length_raw(&raw const (*(*node).valnode).qoperand) as c_int + 1;
    } else {
        Assert!((*(*node).valnode).type_ as c_int == QI_OPR);

        size = calcstrlen((*node).right);
        if (*(*node).valnode).qoperator.oper as c_int != OP_NOT {
            size = size.wrapping_add(calcstrlen((*node).left));
        }
    }

    size
}

/*
 * Remove QI_VALSTOP (stopword) nodes from TSQuery.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cleanup_tsquery_stopwords(in_: TSQuery, noisy: bool) -> TSQuery {
    pg_func!(cleanup_tsquery_stopwords);
    /* len is set by plaintree() */
    let mut len: int32 = 0;
    let lenstr: int32;
    let commonlen: int32;
    let mut i: int32;
    let root: *mut NODE;
    /* ladd and radd are set by clean_stopword_intree() */
    let mut ladd: c_int = 0;
    let mut radd: c_int = 0;
    let out: TSQuery;
    let mut items: *mut QueryItem;
    let mut operands: *mut c_char;

    if (*in_).size == 0 {
        return in_;
    }

    /* eliminate stop words */
    root = clean_stopword_intree(maketree(GETQUERY(in_)), &raw mut ladd, &raw mut radd);
    if root.is_null() {
        if noisy {
            ereport!(
                NOTICE,
                errmsg!(
                    "text-search query contains only stop words or doesn't contain lexemes, ignored"
                )
            );
        }
        out = palloc(HDRSIZETQ) as TSQuery;
        (*out).size = 0;
        SET_VARSIZE(out, HDRSIZETQ);
        return out;
    }

    /*
     * Build TSQuery from plain view
     */

    lenstr = calcstrlen(root);
    items = plaintree(root, &raw mut len);
    /* the size_t is converted to int32 by the assignment */
    commonlen = COMPUTESIZE(len, lenstr) as int32;

    /* commonlen is converted to Size, with sign extension, by each call */
    out = palloc(commonlen as Size) as TSQuery;
    SET_VARSIZE(out, commonlen as Size);
    (*out).size = len;

    memcpy(
        GETQUERY(out) as *mut c_void,
        items as *const c_void,
        (len as usize).wrapping_mul(size_of::<QueryItem>()),
    );

    items = GETQUERY(out);
    operands = GETOPERAND(out);
    i = 0;
    while i < (*out).size {
        let op: *mut QueryOperand = items.offset(i as isize) as *mut QueryOperand;

        if (*op).type_ as c_int != QI_VAL {
            i += 1;
            continue;
        }

        /*
         * distance and length are bit-fields of a uint32, narrower than an
         * int, so each is promoted to int where it is used.
         */
        memcpy(
            operands as *mut c_void,
            GETOPERAND(in_).offset(QueryOperand::distance_raw(op) as c_int as isize)
                as *const c_void,
            QueryOperand::length_raw(op) as c_int as usize,
        );
        *operands.offset(QueryOperand::length_raw(op) as c_int as isize) = b'\0' as c_char;
        /* the ptrdiff_t is converted to the 20-bit unsigned field */
        QueryOperand::set_distance_raw(op, operands.offset_from(GETOPERAND(out)) as uint32);
        operands = operands.offset((QueryOperand::length_raw(op) as c_int + 1) as isize);
        i += 1;
    }

    out
}
