/*-------------------------------------------------------------------------
 *
 * pairingheap.rs
 *	  A Pairing Heap implementation
 *
 * A pairing heap is a data structure that's useful for implementing
 * priority queues. It is simple to implement, and provides amortized O(1)
 * insert and find-min operations, and amortized O(log n) delete-min.
 *
 * The pairing heap was first described in this paper:
 *
 *	Michael L. Fredman, Robert Sedgewick, Daniel D. Sleator, and Robert E.
 *	 Tarjan. 1986.
 *	The pairing heap: a new form of self-adjusting heap.
 *	Algorithmica 1, 1 (January 1986), pages 111-129. DOI: 10.1007/BF01840439
 *
 * Portions Copyright (c) 2012-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/backend/lib/pairingheap.rs
 *
 * Ported from pairingheap.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::c_void;
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(pairingheap_allocate(_, _));
pg_check_decl!(pairingheap_initialize(_, _, _));
pg_check_decl!(pairingheap_free(_));
pg_check_decl!(pairingheap_add(_, _));
pg_check_decl!(pairingheap_first(_));
pg_check_decl!(pairingheap_remove_first(_));
pg_check_decl!(pairingheap_remove(_, _));

/*
 * pairingheap_allocate
 *
 * Returns a pointer to a newly-allocated heap, with the heap property defined
 * by the given comparator function, which will be invoked with the additional
 * argument specified by 'arg'.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pairingheap_allocate(
    compare: pairingheap_comparator,
    arg: *mut c_void,
) -> *mut pairingheap {
    let heap: *mut pairingheap;

    heap = palloc_object::<pairingheap>();
    pairingheap_initialize(heap, compare, arg);

    heap
}

/*
 * pairingheap_initialize
 *
 * Same as pairingheap_allocate(), but initializes the pairing heap in-place
 * rather than allocating a new chunk of memory.  Useful to store the pairing
 * heap in a shared memory.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pairingheap_initialize(
    heap: *mut pairingheap,
    compare: pairingheap_comparator,
    arg: *mut c_void,
) {
    (*heap).ph_compare = compare;
    (*heap).ph_arg = arg;

    (*heap).ph_root = null_mut();
}

/*
 * pairingheap_free
 *
 * Releases memory used by the given pairingheap.
 *
 * Note: The nodes in the heap are not freed!
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pairingheap_free(heap: *mut pairingheap) {
    pfree(heap.cast());
}

/*
 * A helper function to merge two subheaps into one.
 *
 * The subheap with smaller value is put as a child of the other one (assuming
 * a max-heap).
 *
 * The next_sibling and prev_or_parent pointers of the input nodes are
 * ignored. On return, the returned node's next_sibling and prev_or_parent
 * pointers are garbage.
 */
unsafe fn merge(
    heap: *mut pairingheap,
    mut a: *mut pairingheap_node,
    mut b: *mut pairingheap_node,
) -> *mut pairingheap_node {
    if a.is_null() {
        return b;
    }
    if b.is_null() {
        return a;
    }

    /* swap 'a' and 'b' so that 'a' is the one with larger value */
    if (*heap).ph_compare.unwrap_unchecked()(a, b, (*heap).ph_arg) < 0 {
        let tmp: *mut pairingheap_node;

        tmp = a;
        a = b;
        b = tmp;
    }

    /* and put 'b' as a child of 'a' */
    if !(*a).first_child.is_null() {
        (*(*a).first_child).prev_or_parent = b;
    }
    (*b).prev_or_parent = a;
    (*b).next_sibling = (*a).first_child;
    (*a).first_child = b;

    a
}

/*
 * pairingheap_add
 *
 * Adds the given node to the heap in O(1) time.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pairingheap_add(heap: *mut pairingheap, node: *mut pairingheap_node) {
    (*node).first_child = null_mut();

    /* Link the new node as a new tree */
    (*heap).ph_root = merge(heap, (*heap).ph_root, node);
    (*(*heap).ph_root).prev_or_parent = null_mut();
    (*(*heap).ph_root).next_sibling = null_mut();
}

/*
 * pairingheap_first
 *
 * Returns a pointer to the first (root, topmost) node in the heap without
 * modifying the heap. The caller must ensure that this routine is not used on
 * an empty heap. Always O(1).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pairingheap_first(heap: *mut pairingheap) -> *mut pairingheap_node {
    Assert!(!pairingheap_is_empty(heap));

    (*heap).ph_root
}

/*
 * pairingheap_remove_first
 *
 * Removes the first (root, topmost) node in the heap and returns a pointer to
 * it after rebalancing the heap. The caller must ensure that this routine is
 * not used on an empty heap. O(log n) amortized.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pairingheap_remove_first(heap: *mut pairingheap) -> *mut pairingheap_node {
    let result: *mut pairingheap_node;
    let children: *mut pairingheap_node;

    Assert!(!pairingheap_is_empty(heap));

    /* Remove the root, and form a new heap of its children. */
    result = (*heap).ph_root;
    children = (*result).first_child;

    (*heap).ph_root = merge_children(heap, children);
    if !(*heap).ph_root.is_null() {
        (*(*heap).ph_root).prev_or_parent = null_mut();
        (*(*heap).ph_root).next_sibling = null_mut();
    }

    result
}

/*
 * Remove 'node' from the heap. O(log n) amortized.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pairingheap_remove(heap: *mut pairingheap, node: *mut pairingheap_node) {
    let children: *mut pairingheap_node;
    let replacement: *mut pairingheap_node;
    let next_sibling: *mut pairingheap_node;
    let prev_ptr: *mut *mut pairingheap_node;

    /*
     * If the removed node happens to be the root node, do it with
     * pairingheap_remove_first().
     */
    if node == (*heap).ph_root {
        let _ = pairingheap_remove_first(heap);
        return;
    }

    /*
     * Before we modify anything, remember the removed node's first_child and
     * next_sibling pointers.
     */
    children = (*node).first_child;
    next_sibling = (*node).next_sibling;

    /*
     * Also find the pointer to the removed node in its previous sibling, or
     * if this is the first child of its parent, in its parent.
     */
    if (*(*node).prev_or_parent).first_child == node {
        prev_ptr = &raw mut (*(*node).prev_or_parent).first_child;
    } else {
        prev_ptr = &raw mut (*(*node).prev_or_parent).next_sibling;
    }
    Assert!(*prev_ptr == node);

    /*
     * If this node has children, make a new subheap of the children and link
     * the subheap in place of the removed node. Otherwise just unlink this
     * node.
     */
    if !children.is_null() {
        replacement = merge_children(heap, children);

        (*replacement).prev_or_parent = (*node).prev_or_parent;
        (*replacement).next_sibling = (*node).next_sibling;
        *prev_ptr = replacement;
        if !next_sibling.is_null() {
            (*next_sibling).prev_or_parent = replacement;
        }
    } else {
        *prev_ptr = next_sibling;
        if !next_sibling.is_null() {
            (*next_sibling).prev_or_parent = (*node).prev_or_parent;
        }
    }
}

/*
 * Merge a list of subheaps into a single heap.
 *
 * This implements the basic two-pass merging strategy, first forming pairs
 * from left to right, and then merging the pairs.
 */
unsafe fn merge_children(
    heap: *mut pairingheap,
    children: *mut pairingheap_node,
) -> *mut pairingheap_node {
    let mut curr: *mut pairingheap_node;
    let mut next: *mut pairingheap_node;
    let mut pairs: *mut pairingheap_node;
    let mut newroot: *mut pairingheap_node;

    if children.is_null() || (*children).next_sibling.is_null() {
        return children;
    }

    /* Walk the subheaps from left to right, merging in pairs */
    next = children;
    pairs = null_mut();
    loop {
        curr = next;

        if curr.is_null() {
            break;
        }

        if (*curr).next_sibling.is_null() {
            /* last odd node at the end of list */
            (*curr).next_sibling = pairs;
            pairs = curr;
            break;
        }

        next = (*(*curr).next_sibling).next_sibling;

        /* merge this and the next subheap, and add to 'pairs' list. */

        curr = merge(heap, curr, (*curr).next_sibling);
        (*curr).next_sibling = pairs;
        pairs = curr;
    }

    /*
     * Merge all the pairs together to form a single heap.
     */
    newroot = pairs;
    next = (*pairs).next_sibling;
    while !next.is_null() {
        curr = next;
        next = (*curr).next_sibling;

        newroot = merge(heap, newroot, curr);
    }

    newroot
}

/*
 * A debug function to dump the contents of the heap as a string.
 *
 * The 'dumpfunc' callback appends a string representation of a single node
 * to the StringInfo. 'opaque' can be used to pass more information to the
 * callback.
 */
#[cfg(PAIRINGHEAP_DEBUG)]
type pairingheap_dumpfunc =
    Option<unsafe extern "C" fn(node: *mut pairingheap_node, buf: StringInfo, opaque: *mut c_void)>;

#[cfg(PAIRINGHEAP_DEBUG)]
unsafe fn pairingheap_dump_recurse(
    buf: StringInfo,
    mut node: *mut pairingheap_node,
    dumpfunc: pairingheap_dumpfunc,
    opaque: *mut c_void,
    depth: core::ffi::c_int,
    mut prev_or_parent: *mut pairingheap_node,
) {
    while !node.is_null() {
        Assert!((*node).prev_or_parent == prev_or_parent);

        appendStringInfoSpaces(buf, depth.wrapping_mul(4));
        dumpfunc.unwrap_unchecked()(node, buf, opaque);
        appendStringInfoChar(buf, b'\n' as core::ffi::c_char);
        if !(*node).first_child.is_null() {
            pairingheap_dump_recurse(
                buf,
                (*node).first_child,
                dumpfunc,
                opaque,
                depth.wrapping_add(1),
                node,
            );
        }
        prev_or_parent = node;
        node = (*node).next_sibling;
    }
}

#[cfg(PAIRINGHEAP_DEBUG)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pairingheap_dump(
    heap: *mut pairingheap,
    dumpfunc: pairingheap_dumpfunc,
    opaque: *mut c_void,
) -> *mut core::ffi::c_char {
    let mut buf = core::mem::MaybeUninit::<StringInfoData>::uninit();

    if (*heap).ph_root.is_null() {
        return pstrdup(c"(empty)".as_ptr());
    }

    initStringInfo(buf.as_mut_ptr());

    pairingheap_dump_recurse(
        buf.as_mut_ptr(),
        (*heap).ph_root,
        dumpfunc,
        opaque,
        0,
        null_mut(),
    );

    (*buf.as_ptr()).data
}
