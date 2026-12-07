/*-------------------------------------------------------------------------
 *
 * binaryheap.rs
 *	  A simple binary heap implementation
 *
 * Portions Copyright (c) 2012-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/common/binaryheap.rs
 *
 * Ported from binaryheap.c.  The C file stays in the tree for the frontend
 * programs that compile it (port/DECISIONS.md, 3); the server links
 * this port.
 *
 *-------------------------------------------------------------------------
 */

// FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).

use core::ffi::{c_int, c_void};
use core::mem::{offset_of, size_of};

use pg_sys::*;

pg_check_decl!(binaryheap_allocate(_, _, _));
pg_check_decl!(binaryheap_reset(_));
pg_check_decl!(binaryheap_free(_));
pg_check_decl!(binaryheap_add_unordered(_, _));
pg_check_decl!(binaryheap_build(_));
pg_check_decl!(binaryheap_add(_, _));
pg_check_decl!(binaryheap_first(_));
pg_check_decl!(binaryheap_remove_first(_));
pg_check_decl!(binaryheap_remove_node(_, _));
pg_check_decl!(binaryheap_replace_first(_, _));

/*
 * heap->bh_nodes[i]: the flexible array member (bound as a zero-length
 * field), addressed through a raw pointer to element i.  The C indexes it
 * with an int; so does this.
 */
#[inline(always)]
unsafe fn bh_nodes(heap: *mut binaryheap, i: c_int) -> *mut bh_node_type {
    (&raw mut (*heap).bh_nodes)
        .cast::<bh_node_type>()
        .offset(i as isize)
}

/*
 * binaryheap_allocate
 *
 * Returns a pointer to a newly-allocated heap that has the capacity to
 * store the given number of nodes, with the heap property defined by
 * the given comparator function, which will be invoked with the additional
 * argument specified by 'arg'.
 */
/*
 * The size is computed in size_t (the int capacity converted to it, as the
 * C's usual arithmetic conversions do) and stored in the int sz, which
 * palloc() takes as a Size again: both conversions are the C's.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn binaryheap_allocate(
    capacity: c_int,
    compare: binaryheap_comparator,
    arg: *mut c_void,
) -> *mut binaryheap {
    let sz: c_int;
    let heap: *mut binaryheap;

    sz = offset_of!(binaryheap, bh_nodes)
        .wrapping_add(size_of::<bh_node_type>().wrapping_mul(capacity as usize)) as c_int;
    heap = palloc(sz as Size) as *mut binaryheap;
    (*heap).bh_space = capacity;
    (*heap).bh_compare = compare;
    (*heap).bh_arg = arg;

    (*heap).bh_size = 0;
    (*heap).bh_has_heap_property = true;

    heap
}

/*
 * binaryheap_reset
 *
 * Resets the heap to an empty state, losing its data content but not the
 * parameters passed at allocation.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn binaryheap_reset(heap: *mut binaryheap) {
    (*heap).bh_size = 0;
    (*heap).bh_has_heap_property = true;
}

/*
 * binaryheap_free
 *
 * Releases memory used by the given binaryheap.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn binaryheap_free(heap: *mut binaryheap) {
    pfree(heap as *mut c_void);
}

/*
 * These utility functions return the offset of the left child, right
 * child, and parent of the node at the given index, respectively.
 *
 * The heap is represented as an array of nodes, with the root node
 * stored at index 0. The left child of node i is at index 2*i+1, and
 * the right child at 2*i+2. The parent of node i is at index (i-1)/2.
 */

/* int arithmetic, which wraps (-fwrapv); the division truncates toward zero */
#[inline(always)]
fn left_offset(i: c_int) -> c_int {
    (2 as c_int).wrapping_mul(i).wrapping_add(1)
}

#[inline(always)]
fn right_offset(i: c_int) -> c_int {
    (2 as c_int).wrapping_mul(i).wrapping_add(2)
}

#[inline(always)]
fn parent_offset(i: c_int) -> c_int {
    i.wrapping_sub(1) / 2
}

/*
 * binaryheap_add_unordered
 *
 * Adds the given datum to the end of the heap's list of nodes in O(1) without
 * preserving the heap property. This is a convenience to add elements quickly
 * to a new heap. To obtain a valid heap, one must call binaryheap_build()
 * afterwards.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn binaryheap_add_unordered(heap: *mut binaryheap, d: bh_node_type) {
    pg_func!(binaryheap_add_unordered);

    if (*heap).bh_size >= (*heap).bh_space {
        // FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).
        elog!(ERROR, "out of binary heap slots");
    }
    (*heap).bh_has_heap_property = false;
    *bh_nodes(heap, (*heap).bh_size) = d;
    (*heap).bh_size += 1;
}

/*
 * binaryheap_build
 *
 * Assembles a valid heap in O(n) from the nodes added by
 * binaryheap_add_unordered(). Not needed otherwise.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn binaryheap_build(heap: *mut binaryheap) {
    let mut i: c_int;

    i = parent_offset((*heap).bh_size - 1);
    while i >= 0 {
        sift_down(heap, i);
        i -= 1;
    }
    (*heap).bh_has_heap_property = true;
}

/*
 * binaryheap_add
 *
 * Adds the given datum to the heap in O(log n) time, while preserving
 * the heap property.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn binaryheap_add(heap: *mut binaryheap, d: bh_node_type) {
    pg_func!(binaryheap_add);

    if (*heap).bh_size >= (*heap).bh_space {
        // FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).
        elog!(ERROR, "out of binary heap slots");
    }
    *bh_nodes(heap, (*heap).bh_size) = d;
    (*heap).bh_size += 1;
    sift_up(heap, (*heap).bh_size - 1);
}

/*
 * binaryheap_first
 *
 * Returns a pointer to the first (root, topmost) node in the heap
 * without modifying the heap. The caller must ensure that this
 * routine is not used on an empty heap. Always O(1).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn binaryheap_first(heap: *mut binaryheap) -> bh_node_type {
    Assert!(!binaryheap_empty(heap) && (*heap).bh_has_heap_property);
    *bh_nodes(heap, 0)
}

/*
 * binaryheap_remove_first
 *
 * Removes the first (root, topmost) node in the heap and returns a
 * pointer to it after rebalancing the heap. The caller must ensure
 * that this routine is not used on an empty heap. O(log n) worst
 * case.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn binaryheap_remove_first(heap: *mut binaryheap) -> bh_node_type {
    let result: bh_node_type;

    Assert!(!binaryheap_empty(heap) && (*heap).bh_has_heap_property);

    /* extract the root node, which will be the result */
    result = *bh_nodes(heap, 0);

    /* easy if heap contains one element */
    if (*heap).bh_size == 1 {
        (*heap).bh_size -= 1;
        return result;
    }

    /*
     * Remove the last node, placing it in the vacated root entry, and sift
     * the new root node down to its correct position.
     */
    /* heap->bh_nodes[0] = heap->bh_nodes[--heap->bh_size]; */
    (*heap).bh_size -= 1;
    *bh_nodes(heap, 0) = *bh_nodes(heap, (*heap).bh_size);
    sift_down(heap, 0);

    result
}

/*
 * binaryheap_remove_node
 *
 * Removes the nth (zero based) node from the heap.  The caller must ensure
 * that there are at least (n + 1) nodes in the heap.  O(log n) worst case.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn binaryheap_remove_node(heap: *mut binaryheap, n: c_int) {
    let cmp: c_int;

    Assert!(!binaryheap_empty(heap) && (*heap).bh_has_heap_property);
    Assert!(n >= 0 && n < (*heap).bh_size);

    /* compare last node to the one that is being removed */
    /* the first argument is heap->bh_nodes[--heap->bh_size] */
    (*heap).bh_size -= 1;
    cmp = (*heap).bh_compare.unwrap_unchecked()(
        *bh_nodes(heap, (*heap).bh_size),
        *bh_nodes(heap, n),
        (*heap).bh_arg,
    );

    /* remove the last node, placing it in the vacated entry */
    *bh_nodes(heap, n) = *bh_nodes(heap, (*heap).bh_size);

    /* sift as needed to preserve the heap property */
    if cmp > 0 {
        sift_up(heap, n);
    } else if cmp < 0 {
        sift_down(heap, n);
    }
}

/*
 * binaryheap_replace_first
 *
 * Replace the topmost element of a non-empty heap, preserving the heap
 * property.  O(1) in the best case, or O(log n) if it must fall back to
 * sifting the new node down.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn binaryheap_replace_first(heap: *mut binaryheap, d: bh_node_type) {
    Assert!(!binaryheap_empty(heap) && (*heap).bh_has_heap_property);

    *bh_nodes(heap, 0) = d;

    if (*heap).bh_size > 1 {
        sift_down(heap, 0);
    }
}

/*
 * Sift a node up to the highest position it can hold according to the
 * comparator.
 */
unsafe fn sift_up(heap: *mut binaryheap, mut node_off: c_int) {
    let node_val: bh_node_type = *bh_nodes(heap, node_off);

    /*
     * Within the loop, the node_off'th array entry is a "hole" that
     * notionally holds node_val, but we don't actually store node_val there
     * till the end, saving some unnecessary data copying steps.
     */
    while node_off != 0 {
        let cmp: c_int;
        let parent_off: c_int;
        let parent_val: bh_node_type;

        /*
         * If this node is smaller than its parent, the heap condition is
         * satisfied, and we're done.
         */
        parent_off = parent_offset(node_off);
        parent_val = *bh_nodes(heap, parent_off);
        cmp = (*heap).bh_compare.unwrap_unchecked()(node_val, parent_val, (*heap).bh_arg);
        if cmp <= 0 {
            break;
        }

        /*
         * Otherwise, swap the parent value with the hole, and go on to check
         * the node's new parent.
         */
        *bh_nodes(heap, node_off) = parent_val;
        node_off = parent_off;
    }
    /* Re-fill the hole */
    *bh_nodes(heap, node_off) = node_val;
}

/*
 * Sift a node down from its current position to satisfy the heap
 * property.
 */
unsafe fn sift_down(heap: *mut binaryheap, mut node_off: c_int) {
    let node_val: bh_node_type = *bh_nodes(heap, node_off);

    /*
     * Within the loop, the node_off'th array entry is a "hole" that
     * notionally holds node_val, but we don't actually store node_val there
     * till the end, saving some unnecessary data copying steps.
     */
    loop {
        let left_off: c_int = left_offset(node_off);
        let right_off: c_int = right_offset(node_off);
        let mut swap_off: c_int = left_off;

        /* Is the right child larger than the left child? */
        if right_off < (*heap).bh_size
            && (*heap).bh_compare.unwrap_unchecked()(
                *bh_nodes(heap, left_off),
                *bh_nodes(heap, right_off),
                (*heap).bh_arg,
            ) < 0
        {
            swap_off = right_off;
        }

        /*
         * If no children or parent is >= the larger child, heap condition is
         * satisfied, and we're done.
         */
        if left_off >= (*heap).bh_size
            || (*heap).bh_compare.unwrap_unchecked()(
                node_val,
                *bh_nodes(heap, swap_off),
                (*heap).bh_arg,
            ) >= 0
        {
            break;
        }

        /*
         * Otherwise, swap the hole with the child that violates the heap
         * property; then go on to check its children.
         */
        *bh_nodes(heap, node_off) = *bh_nodes(heap, swap_off);
        node_off = swap_off;
    }
    /* Re-fill the hole */
    *bh_nodes(heap, node_off) = node_val;
}
