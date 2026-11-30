/*-------------------------------------------------------------------------
 *
 * ilist.rs
 *	  support for integrated/inline doubly- and singly- linked lists
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/lib/ilist.rs
 *
 * NOTES
 *	  This file only contains functions that are too big to be considered
 *	  for inlining.  See ilist.h for most of the goodies.
 *
 *	  Ported from ilist.c.
 *
 *-------------------------------------------------------------------------
 */

use pg_sys::*;

pg_check_decl!(slist_delete(_, _));

/*
 * Delete 'node' from list.
 *
 * It is not allowed to delete a 'node' which is not in the list 'head'
 *
 * Caution: this is O(n); consider using slist_delete_current() instead.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn slist_delete(head: *mut slist_head, node: *const slist_node) {
    let mut last: *mut slist_node = &raw mut (*head).head;
    let mut cur: *mut slist_node;
    let mut found: bool = false; /* PG_USED_FOR_ASSERTS_ONLY */

    loop {
        cur = (*last).next;
        if cur.is_null() {
            break;
        }

        if cur.cast_const() == node {
            (*last).next = (*cur).next;
            if ASSERT_CHECKING {
                found = true;
            }
            break;
        }
        last = cur;
    }
    Assert!(found);

    slist_check(head);
}

/*
 * dlist_member_check
 *		Validate that 'node' is a member of 'head'
 */
#[cfg(ILIST_DEBUG)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dlist_member_check(head: *const dlist_head, node: *const dlist_node) {
    pg_func!(dlist_member_check);
    let mut cur: *const dlist_node;

    /* iteration open-coded to due to the use of const */
    cur = (*head).head.next;
    while cur != &raw const (*head).head {
        if cur == node {
            return;
        }
        cur = (*cur).next;
    }
    elog!(ERROR, "double linked list member check failure");
}

/*
 * Verify integrity of a doubly linked list
 */
#[cfg(ILIST_DEBUG)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dlist_check(head: *const dlist_head) {
    pg_func!(dlist_check);
    let mut cur: *mut dlist_node;

    if head.is_null() {
        elog!(ERROR, "doubly linked list head address is NULL");
    }

    if (*head).head.next.is_null() && (*head).head.prev.is_null() {
        return; /* OK, initialized as zeroes */
    }

    /* iterate in forward direction */
    cur = (*head).head.next;
    while cur.cast_const() != &raw const (*head).head {
        if cur.is_null()
            || (*cur).next.is_null()
            || (*cur).prev.is_null()
            || (*(*cur).prev).next != cur
            || (*(*cur).next).prev != cur
        {
            elog!(ERROR, "doubly linked list is corrupted");
        }
        cur = (*cur).next;
    }

    /* iterate in backward direction */
    cur = (*head).head.prev;
    while cur.cast_const() != &raw const (*head).head {
        if cur.is_null()
            || (*cur).next.is_null()
            || (*cur).prev.is_null()
            || (*(*cur).prev).next != cur
            || (*(*cur).next).prev != cur
        {
            elog!(ERROR, "doubly linked list is corrupted");
        }
        cur = (*cur).prev;
    }
}

/*
 * Verify integrity of a singly linked list
 */
#[cfg(ILIST_DEBUG)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn slist_check(head: *const slist_head) {
    pg_func!(slist_check);
    let mut cur: *mut slist_node;

    if head.is_null() {
        elog!(ERROR, "singly linked list head address is NULL");
    }

    /*
     * there isn't much we can test in a singly linked list except that it
     * actually ends sometime, i.e. hasn't introduced a cycle or similar
     */
    cur = (*head).head.next;
    while !cur.is_null() {
        cur = (*cur).next;
    }
}
