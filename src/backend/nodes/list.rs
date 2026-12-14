/*-------------------------------------------------------------------------
 *
 * list.rs
 *	  implementation for PostgreSQL generic list package
 *
 * See comments in pg_list.h.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/nodes/list.rs
 *
 * Ported from list.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_int, c_void};
use core::mem::{offset_of, size_of};

use pg_sys::libc::{memcpy, memmove};
use pg_sys::*;

pg_check_decl!(list_make1_impl(_, _));
pg_check_decl!(list_make2_impl(_, _, _));
pg_check_decl!(list_make3_impl(_, _, _, _));
pg_check_decl!(list_make4_impl(_, _, _, _, _));
pg_check_decl!(list_make5_impl(_, _, _, _, _, _));
pg_check_decl!(lappend(_, _));
pg_check_decl!(lappend_int(_, _));
pg_check_decl!(lappend_oid(_, _));
pg_check_decl!(lappend_xid(_, _));
pg_check_decl!(list_insert_nth(_, _, _));
pg_check_decl!(list_insert_nth_int(_, _, _));
pg_check_decl!(list_insert_nth_oid(_, _, _));
pg_check_decl!(lcons(_, _));
pg_check_decl!(lcons_int(_, _));
pg_check_decl!(lcons_oid(_, _));
pg_check_decl!(list_concat(_, _));
pg_check_decl!(list_concat_copy(_, _));
pg_check_decl!(list_truncate(_, _));
pg_check_decl!(list_member(_, _));
pg_check_decl!(list_member_ptr(_, _));
pg_check_decl!(list_member_int(_, _));
pg_check_decl!(list_member_oid(_, _));
pg_check_decl!(list_member_xid(_, _));
pg_check_decl!(list_delete_nth_cell(_, _));
pg_check_decl!(list_delete_cell(_, _));
pg_check_decl!(list_delete(_, _));
pg_check_decl!(list_delete_ptr(_, _));
pg_check_decl!(list_delete_int(_, _));
pg_check_decl!(list_delete_oid(_, _));
pg_check_decl!(list_delete_first(_));
pg_check_decl!(list_delete_last(_));
pg_check_decl!(list_delete_first_n(_, _));
pg_check_decl!(list_union(_, _));
pg_check_decl!(list_union_ptr(_, _));
pg_check_decl!(list_union_int(_, _));
pg_check_decl!(list_union_oid(_, _));
pg_check_decl!(list_intersection(_, _));
pg_check_decl!(list_intersection_int(_, _));
pg_check_decl!(list_difference(_, _));
pg_check_decl!(list_difference_ptr(_, _));
pg_check_decl!(list_difference_int(_, _));
pg_check_decl!(list_difference_oid(_, _));
pg_check_decl!(list_append_unique(_, _));
pg_check_decl!(list_append_unique_ptr(_, _));
pg_check_decl!(list_append_unique_int(_, _));
pg_check_decl!(list_append_unique_oid(_, _));
pg_check_decl!(list_concat_unique(_, _));
pg_check_decl!(list_concat_unique_ptr(_, _));
pg_check_decl!(list_concat_unique_int(_, _));
pg_check_decl!(list_concat_unique_oid(_, _));
pg_check_decl!(list_deduplicate_oid(_));
pg_check_decl!(list_free(_));
pg_check_decl!(list_free_deep(_));
pg_check_decl!(list_copy(_));
pg_check_decl!(list_copy_head(_, _));
pg_check_decl!(list_copy_tail(_, _));
pg_check_decl!(list_copy_deep(_));
pg_check_decl!(list_sort(_, _));
pg_check_decl!(list_int_cmp(_, _));
pg_check_decl!(list_oid_cmp(_, _));

/*
 * The previous List implementation, since it used a separate palloc chunk
 * for each cons cell, had the property that adding or deleting list cells
 * did not move the storage of other existing cells in the list.  Quite a
 * bit of existing code depended on that, by retaining ListCell pointers
 * across such operations on a list.  There is no such guarantee in this
 * implementation, so instead we have debugging support that is meant to
 * help flush out now-broken assumptions.  Defining DEBUG_LIST_MEMORY_USAGE
 * while building this file causes the List operations to forcibly move
 * all cells in a list whenever a cell is added or deleted.  In combination
 * with MEMORY_CONTEXT_CHECKING and/or Valgrind, this can usually expose
 * broken code.  It's a bit expensive though, as there's many more palloc
 * cycles and a lot more data-copying than in a default build.
 *
 * By default, we enable this when building for Valgrind.
 */
/*
 * #ifdef USE_VALGRIND
 * #define DEBUG_LIST_MEMORY_USAGE
 * #endif
 *
 * Both are developer-only cfgs (RULES.md, section 8).  A cfg cannot be
 * defined from another in the source, so each #ifdef DEBUG_LIST_MEMORY_USAGE
 * below tests any(DEBUG_LIST_MEMORY_USAGE, USE_VALGRIND).
 */

/* Overhead for the fixed part of a List header, measured in ListCells */
/*
 * #define LIST_HEADER_OVERHEAD  \
 *	((int) ((offsetof(List, initial_elements) - 1) / sizeof(ListCell) + 1))
 */
#[cfg_attr(any(DEBUG_LIST_MEMORY_USAGE, USE_VALGRIND), allow(dead_code))]
const LIST_HEADER_OVERHEAD: c_int =
    ((offset_of!(List, initial_elements) - 1) / size_of::<ListCell>() + 1) as c_int;

/*
 * Macros to simplify writing assertions about the type of a list; a
 * NIL list is considered to be an empty list of any type.
 */
/* #define IsPointerList(l)		((l) == NIL || IsA((l), List)) */
#[inline(always)]
unsafe fn IsPointerList(l: *const List) -> bool {
    l == NIL.cast_const() || IsA(l, T_List)
}
/* #define IsIntegerList(l)		((l) == NIL || IsA((l), IntList)) */
#[inline(always)]
unsafe fn IsIntegerList(l: *const List) -> bool {
    l == NIL.cast_const() || IsA(l, T_IntList)
}
/* #define IsOidList(l)			((l) == NIL || IsA((l), OidList)) */
#[inline(always)]
unsafe fn IsOidList(l: *const List) -> bool {
    l == NIL.cast_const() || IsA(l, T_OidList)
}
/* #define IsXidList(l)			((l) == NIL || IsA((l), XidList)) */
#[inline(always)]
unsafe fn IsXidList(l: *const List) -> bool {
    l == NIL.cast_const() || IsA(l, T_XidList)
}

/*
 * The address of list->initial_elements[0], to which an array-typed
 * expression of the C decays.
 */
#[inline(always)]
unsafe fn initial_elements(list: *const List) -> *mut ListCell {
    (&raw const (*list).initial_elements)
        .cast::<ListCell>()
        .cast_mut()
}

/*
 * #ifdef USE_ASSERT_CHECKING ... #else
 * #define check_list_invariants(l)  ((void) 0)
 * #endif
 *
 * The body is under if ASSERT_CHECKING; without assertions the function
 * does nothing, as the macro does.
 */
/*
 * Check that the specified List is valid (so far as we can tell).
 */
#[inline(always)]
unsafe fn check_list_invariants(list: *const List) {
    if ASSERT_CHECKING {
        if list == NIL.cast_const() {
            return;
        }

        Assert!((*list).length > 0);
        Assert!((*list).length <= (*list).max_length);
        Assert!(!(*list).elements.is_null());

        Assert!(
            (*list).type_ == T_List
                || (*list).type_ == T_IntList
                || (*list).type_ == T_OidList
                || (*list).type_ == T_XidList
        );
    }
}

/*
 * Return a freshly allocated List with room for at least min_size cells.
 *
 * Since empty non-NIL lists are invalid, new_list() sets the initial length
 * to min_size, effectively marking that number of cells as valid; the caller
 * is responsible for filling in their data.
 */
#[cfg_attr(any(DEBUG_LIST_MEMORY_USAGE, USE_VALGRIND), allow(unused_mut))]
unsafe fn new_list(type_: NodeTag, min_size: c_int) -> *mut List {
    let newlist: *mut List;
    let mut max_size: c_int;

    Assert!(min_size > 0);

    /*
     * We allocate all the requested cells, and possibly some more, as part of
     * the same palloc request as the List header.  This is a big win for the
     * typical case of short fixed-length lists.  It can lose if we allocate a
     * moderately long list and then it gets extended; we'll be wasting more
     * initial_elements[] space than if we'd made the header small.  However,
     * rounding up the request as we do in the normal code path provides some
     * defense against small extensions.
     */

    #[cfg(not(any(DEBUG_LIST_MEMORY_USAGE, USE_VALGRIND)))]
    {
        /*
         * Normally, we set up a list with some extra cells, to allow it to grow
         * without a repalloc.  Prefer cell counts chosen to make the total
         * allocation a power-of-2, since palloc would round it up to that anyway.
         * (That stops being true for very large allocations, but very long lists
         * are infrequent, so it doesn't seem worth special logic for such cases.)
         *
         * The minimum allocation is 8 ListCell units, providing either 4 or 5
         * available ListCells depending on the machine's word width.  Counting
         * palloc's overhead, this uses the same amount of space as a one-cell
         * list did in the old implementation, and less space for any longer list.
         *
         * We needn't worry about integer overflow; no caller passes min_size
         * that's more than twice the size of an existing list, so the size limits
         * within palloc will ensure that we don't overflow here.
         */
        max_size = pg_nextpower2_32(Max(8, min_size + LIST_HEADER_OVERHEAD) as uint32) as c_int;
        max_size -= LIST_HEADER_OVERHEAD;
    }
    #[cfg(any(DEBUG_LIST_MEMORY_USAGE, USE_VALGRIND))]
    {
        /*
         * For debugging, don't allow any extra space.  This forces any cell
         * addition to go through enlarge_list() and thus move the existing data.
         */
        max_size = min_size;
    }

    newlist = palloc(
        offset_of!(List, initial_elements)
            .wrapping_add((max_size as Size).wrapping_mul(size_of::<ListCell>())),
    ) as *mut List;
    (*newlist).type_ = type_;
    (*newlist).length = min_size;
    (*newlist).max_length = max_size;
    (*newlist).elements = initial_elements(newlist);

    newlist
}

/*
 * Enlarge an existing non-NIL List to have room for at least min_size cells.
 *
 * This does *not* update list->length, as some callers would find that
 * inconvenient.  (list->length had better be the correct number of existing
 * valid cells, though.)
 */
unsafe fn enlarge_list(list: *mut List, min_size: c_int) {
    let new_max_len: c_int;

    Assert!(min_size > (*list).max_length); /* else we shouldn't be here */

    #[cfg(not(any(DEBUG_LIST_MEMORY_USAGE, USE_VALGRIND)))]
    {
        /*
         * As above, we prefer power-of-two total allocations; but here we need
         * not account for list header overhead.
         */

        /* clamp the minimum value to 16, a semi-arbitrary small power of 2 */
        new_max_len = pg_nextpower2_32(Max(16, min_size) as uint32) as c_int;
    }
    #[cfg(any(DEBUG_LIST_MEMORY_USAGE, USE_VALGRIND))]
    {
        /* As above, don't allocate anything extra */
        new_max_len = min_size;
    }

    if (*list).elements == initial_elements(list) {
        /*
         * Replace original in-line allocation with a separate palloc block.
         * Ensure it is in the same memory context as the List header.  (The
         * previous List implementation did not offer any guarantees about
         * keeping all list cells in the same context, but it seems reasonable
         * to create such a guarantee now.)
         */
        (*list).elements = MemoryContextAlloc(
            GetMemoryChunkContext(list as *mut c_void),
            (new_max_len as Size).wrapping_mul(size_of::<ListCell>()),
        ) as *mut ListCell;
        memcpy(
            (*list).elements as *mut c_void,
            initial_elements(list) as *const c_void,
            ((*list).length as usize).wrapping_mul(size_of::<ListCell>()),
        );

        /*
         * We must not move the list header, so it's unsafe to try to reclaim
         * the initial_elements[] space via repalloc.  In debugging builds,
         * however, we can clear that space and/or mark it inaccessible.
         * (wipe_mem includes VALGRIND_MAKE_MEM_NOACCESS.)
         */
        if CLOBBER_FREED_MEMORY {
            wipe_mem(
                initial_elements(list),
                ((*list).max_length as usize).wrapping_mul(size_of::<ListCell>()),
            );
        } else {
            VALGRIND_MAKE_MEM_NOACCESS(
                initial_elements(list),
                ((*list).max_length as Size).wrapping_mul(size_of::<ListCell>()),
            );
        }
    } else {
        #[cfg(not(any(DEBUG_LIST_MEMORY_USAGE, USE_VALGRIND)))]
        {
            /* Normally, let repalloc deal with enlargement */
            (*list).elements = repalloc(
                (*list).elements as *mut c_void,
                (new_max_len as Size).wrapping_mul(size_of::<ListCell>()),
            ) as *mut ListCell;
        }
        #[cfg(any(DEBUG_LIST_MEMORY_USAGE, USE_VALGRIND))]
        {
            /*
             * repalloc() might enlarge the space in-place, which we don't want
             * for debugging purposes, so forcibly move the data somewhere else.
             */
            let newelements: *mut ListCell;

            newelements = MemoryContextAlloc(
                GetMemoryChunkContext(list as *mut c_void),
                (new_max_len as Size).wrapping_mul(size_of::<ListCell>()),
            ) as *mut ListCell;
            memcpy(
                newelements as *mut c_void,
                (*list).elements as *const c_void,
                ((*list).length as usize).wrapping_mul(size_of::<ListCell>()),
            );
            pfree((*list).elements as *mut c_void);
            (*list).elements = newelements;
        }
    }

    (*list).max_length = new_max_len;
}

/*
 * Convenience functions to construct short Lists from given values.
 * (These are normally invoked via the list_makeN macros.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn list_make1_impl(t: NodeTag, datum1: ListCell) -> *mut List {
    let list: *mut List = new_list(t, 1);

    *(*list).elements.offset(0) = datum1;
    check_list_invariants(list);
    list
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn list_make2_impl(
    t: NodeTag,
    datum1: ListCell,
    datum2: ListCell,
) -> *mut List {
    let list: *mut List = new_list(t, 2);

    *(*list).elements.offset(0) = datum1;
    *(*list).elements.offset(1) = datum2;
    check_list_invariants(list);
    list
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn list_make3_impl(
    t: NodeTag,
    datum1: ListCell,
    datum2: ListCell,
    datum3: ListCell,
) -> *mut List {
    let list: *mut List = new_list(t, 3);

    *(*list).elements.offset(0) = datum1;
    *(*list).elements.offset(1) = datum2;
    *(*list).elements.offset(2) = datum3;
    check_list_invariants(list);
    list
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn list_make4_impl(
    t: NodeTag,
    datum1: ListCell,
    datum2: ListCell,
    datum3: ListCell,
    datum4: ListCell,
) -> *mut List {
    let list: *mut List = new_list(t, 4);

    *(*list).elements.offset(0) = datum1;
    *(*list).elements.offset(1) = datum2;
    *(*list).elements.offset(2) = datum3;
    *(*list).elements.offset(3) = datum4;
    check_list_invariants(list);
    list
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn list_make5_impl(
    t: NodeTag,
    datum1: ListCell,
    datum2: ListCell,
    datum3: ListCell,
    datum4: ListCell,
    datum5: ListCell,
) -> *mut List {
    let list: *mut List = new_list(t, 5);

    *(*list).elements.offset(0) = datum1;
    *(*list).elements.offset(1) = datum2;
    *(*list).elements.offset(2) = datum3;
    *(*list).elements.offset(3) = datum4;
    *(*list).elements.offset(4) = datum5;
    check_list_invariants(list);
    list
}

/*
 * Make room for a new head cell in the given (non-NIL) list.
 *
 * The data in the new head cell is undefined; the caller should be
 * sure to fill it in
 */
unsafe fn new_head_cell(list: *mut List) {
    /* Enlarge array if necessary */
    if (*list).length >= (*list).max_length {
        enlarge_list(list, (*list).length + 1);
    }
    /* Now shove the existing data over */
    memmove(
        (*list).elements.offset(1) as *mut c_void,
        (*list).elements.offset(0) as *const c_void,
        ((*list).length as usize).wrapping_mul(size_of::<ListCell>()),
    );
    (*list).length += 1;
}

/*
 * Make room for a new tail cell in the given (non-NIL) list.
 *
 * The data in the new tail cell is undefined; the caller should be
 * sure to fill it in
 */
unsafe fn new_tail_cell(list: *mut List) {
    /* Enlarge array if necessary */
    if (*list).length >= (*list).max_length {
        enlarge_list(list, (*list).length + 1);
    }
    (*list).length += 1;
}

/*
 * PERF: lappend(), lappend_int(), lappend_oid() and lappend_xid() test this
 * first and, when it holds, append in place: new_tail_cell() would not
 * enlarge the list, so all it does is length++, and the cell is then filled
 * in as 19.0 does.  Otherwise the function hands the call on to its _grow
 * twin, which is 19.0's code.  Keeping new_list() and enlarge_list() out of
 * line lets the common case run without a stack frame.
 */
#[inline(always)]
unsafe fn append_has_room(list: *const List) -> bool {
    list != NIL && (*list).length < (*list).max_length
}

/*
 * Append a pointer to the list. A pointer to the modified list is
 * returned. Note that this function may or may not destructively
 * modify the list; callers should always use this function's return
 * value, rather than continuing to use the pointer passed as the
 * first argument.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn lappend(list: *mut List, datum: *mut c_void) -> *mut List {
    Assert!(IsPointerList(list));

    /* PERF: the common case, see append_has_room() */
    if append_has_room(list) {
        (*list).length += 1;
        *llast(list) = datum;
        check_list_invariants(list);
        return list;
    }
    lappend_grow(list, datum)
}

/* PERF: the rest of lappend(), as 19.0 writes it; see append_has_room() */
#[inline(never)]
unsafe fn lappend_grow(mut list: *mut List, datum: *mut c_void) -> *mut List {
    if list == NIL {
        list = new_list(T_List, 1);
    } else {
        new_tail_cell(list);
    }

    *llast(list) = datum;
    check_list_invariants(list);
    list
}

/*
 * Append an integer to the specified list. See lappend()
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn lappend_int(list: *mut List, datum: c_int) -> *mut List {
    Assert!(IsIntegerList(list));

    /* PERF: the common case, see append_has_room() */
    if append_has_room(list) {
        (*list).length += 1;
        *llast_int(list) = datum;
        check_list_invariants(list);
        return list;
    }
    lappend_int_grow(list, datum)
}

/* PERF: the rest of lappend_int(), as 19.0 writes it; see append_has_room() */
#[inline(never)]
unsafe fn lappend_int_grow(mut list: *mut List, datum: c_int) -> *mut List {
    if list == NIL {
        list = new_list(T_IntList, 1);
    } else {
        new_tail_cell(list);
    }

    *llast_int(list) = datum;
    check_list_invariants(list);
    list
}

/*
 * Append an OID to the specified list. See lappend()
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn lappend_oid(list: *mut List, datum: Oid) -> *mut List {
    Assert!(IsOidList(list));

    /* PERF: the common case, see append_has_room() */
    if append_has_room(list) {
        (*list).length += 1;
        /* llast_oid(list) = datum; */
        (*list_last_cell(list)).oid_value = datum;
        check_list_invariants(list);
        return list;
    }
    lappend_oid_grow(list, datum)
}

/* PERF: the rest of lappend_oid(), as 19.0 writes it; see append_has_room() */
#[inline(never)]
unsafe fn lappend_oid_grow(mut list: *mut List, datum: Oid) -> *mut List {
    if list == NIL {
        list = new_list(T_OidList, 1);
    } else {
        new_tail_cell(list);
    }

    /* llast_oid(list) = datum; */
    (*list_last_cell(list)).oid_value = datum;
    check_list_invariants(list);
    list
}

/*
 * Append a TransactionId to the specified list. See lappend()
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn lappend_xid(list: *mut List, datum: TransactionId) -> *mut List {
    Assert!(IsXidList(list));

    /* PERF: the common case, see append_has_room() */
    if append_has_room(list) {
        (*list).length += 1;
        *llast_xid(list) = datum;
        check_list_invariants(list);
        return list;
    }
    lappend_xid_grow(list, datum)
}

/* PERF: the rest of lappend_xid(), as 19.0 writes it; see append_has_room() */
#[inline(never)]
unsafe fn lappend_xid_grow(mut list: *mut List, datum: TransactionId) -> *mut List {
    if list == NIL {
        list = new_list(T_XidList, 1);
    } else {
        new_tail_cell(list);
    }

    *llast_xid(list) = datum;
    check_list_invariants(list);
    list
}

/*
 * Make room for a new cell at position 'pos' (measured from 0).
 * The data in the cell is left undefined, and must be filled in by the
 * caller. 'list' is assumed to be non-NIL, and 'pos' must be a valid
 * list position, ie, 0 <= pos <= list's length.
 * Returns address of the new cell.
 */
unsafe fn insert_new_cell(list: *mut List, pos: c_int) -> *mut ListCell {
    Assert!(pos >= 0 && pos <= (*list).length);

    /* Enlarge array if necessary */
    if (*list).length >= (*list).max_length {
        enlarge_list(list, (*list).length + 1);
    }
    /* Now shove the existing data over */
    if pos < (*list).length {
        memmove(
            (*list).elements.offset((pos + 1) as isize) as *mut c_void,
            (*list).elements.offset(pos as isize) as *const c_void,
            (((*list).length - pos) as usize).wrapping_mul(size_of::<ListCell>()),
        );
    }
    (*list).length += 1;

    (*list).elements.offset(pos as isize)
}

/*
 * Insert the given datum at position 'pos' (measured from 0) in the list.
 * 'pos' must be valid, ie, 0 <= pos <= list's length.
 *
 * Note that this takes time proportional to the distance to the end of the
 * list, since the following entries must be moved.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn list_insert_nth(
    list: *mut List,
    pos: c_int,
    datum: *mut c_void,
) -> *mut List {
    if list == NIL {
        Assert!(pos == 0);
        return list_make1(datum);
    }
    Assert!(IsPointerList(list));
    *lfirst(insert_new_cell(list, pos)) = datum;
    check_list_invariants(list);
    list
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn list_insert_nth_int(
    list: *mut List,
    pos: c_int,
    datum: c_int,
) -> *mut List {
    if list == NIL {
        Assert!(pos == 0);
        return list_make1_int(datum);
    }
    Assert!(IsIntegerList(list));
    *lfirst_int(insert_new_cell(list, pos)) = datum;
    check_list_invariants(list);
    list
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn list_insert_nth_oid(list: *mut List, pos: c_int, datum: Oid) -> *mut List {
    if list == NIL {
        Assert!(pos == 0);
        return list_make1_oid(datum);
    }
    Assert!(IsOidList(list));
    /* lfirst_oid(insert_new_cell(list, pos)) = datum; */
    (*insert_new_cell(list, pos)).oid_value = datum;
    check_list_invariants(list);
    list
}

/*
 * Prepend a new element to the list. A pointer to the modified list
 * is returned. Note that this function may or may not destructively
 * modify the list; callers should always use this function's return
 * value, rather than continuing to use the pointer passed as the
 * second argument.
 *
 * Note that this takes time proportional to the length of the list,
 * since the existing entries must be moved.
 *
 * Caution: before Postgres 8.0, the original List was unmodified and
 * could be considered to retain its separate identity.  This is no longer
 * the case.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn lcons(datum: *mut c_void, mut list: *mut List) -> *mut List {
    Assert!(IsPointerList(list));

    if list == NIL {
        list = new_list(T_List, 1);
    } else {
        new_head_cell(list);
    }

    *linitial(list) = datum;
    check_list_invariants(list);
    list
}

/*
 * Prepend an integer to the list. See lcons()
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn lcons_int(datum: c_int, mut list: *mut List) -> *mut List {
    Assert!(IsIntegerList(list));

    if list == NIL {
        list = new_list(T_IntList, 1);
    } else {
        new_head_cell(list);
    }

    *linitial_int(list) = datum;
    check_list_invariants(list);
    list
}

/*
 * Prepend an OID to the list. See lcons()
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn lcons_oid(datum: Oid, mut list: *mut List) -> *mut List {
    Assert!(IsOidList(list));

    if list == NIL {
        list = new_list(T_OidList, 1);
    } else {
        new_head_cell(list);
    }

    /* linitial_oid(list) = datum; */
    (*list_nth_cell(list, 0)).oid_value = datum;
    check_list_invariants(list);
    list
}

/*
 * Concatenate list2 to the end of list1, and return list1.
 *
 * This is equivalent to lappend'ing each element of list2, in order, to list1.
 * list1 is destructively changed, list2 is not.  (However, in the case of
 * pointer lists, list1 and list2 will point to the same structures.)
 *
 * Callers should be sure to use the return value as the new pointer to the
 * concatenated list: the 'list1' input pointer may or may not be the same
 * as the returned pointer.
 *
 * Note that this takes at least time proportional to the length of list2.
 * It'd typically be the case that we have to enlarge list1's storage,
 * probably adding time proportional to the length of list1.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn list_concat(list1: *mut List, list2: *const List) -> *mut List {
    let new_len: c_int;

    if list1 == NIL {
        return list_copy(list2);
    }
    if list2 == NIL.cast_const() {
        return list1;
    }

    Assert!((*list1).type_ == (*list2).type_);

    new_len = (*list1).length + (*list2).length;
    /* Enlarge array if necessary */
    if new_len > (*list1).max_length {
        enlarge_list(list1, new_len);
    }

    /* Even if list1 == list2, using memcpy should be safe here */
    memcpy(
        (*list1).elements.offset((*list1).length as isize) as *mut c_void,
        (*list2).elements.offset(0) as *const c_void,
        ((*list2).length as usize).wrapping_mul(size_of::<ListCell>()),
    );
    (*list1).length = new_len;

    check_list_invariants(list1);
    list1
}

/*
 * Form a new list by concatenating the elements of list1 and list2.
 *
 * Neither input list is modified.  (However, if they are pointer lists,
 * the output list will point to the same structures.)
 *
 * This is equivalent to, but more efficient than,
 * list_concat(list_copy(list1), list2).
 * Note that some pre-v13 code might list_copy list2 as well, but that's
 * pointless now.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn list_concat_copy(list1: *const List, list2: *const List) -> *mut List {
    let result: *mut List;
    let new_len: c_int;

    if list1 == NIL.cast_const() {
        return list_copy(list2);
    }
    if list2 == NIL.cast_const() {
        return list_copy(list1);
    }

    Assert!((*list1).type_ == (*list2).type_);

    new_len = (*list1).length + (*list2).length;
    result = new_list((*list1).type_, new_len);
    memcpy(
        (*result).elements as *mut c_void,
        (*list1).elements as *const c_void,
        ((*list1).length as usize).wrapping_mul(size_of::<ListCell>()),
    );
    memcpy(
        (*result).elements.offset((*list1).length as isize) as *mut c_void,
        (*list2).elements as *const c_void,
        ((*list2).length as usize).wrapping_mul(size_of::<ListCell>()),
    );

    check_list_invariants(result);
    result
}

/*
 * Truncate 'list' to contain no more than 'new_size' elements. This
 * modifies the list in-place! Despite this, callers should use the
 * pointer returned by this function to refer to the newly truncated
 * list -- it may or may not be the same as the pointer that was
 * passed.
 *
 * Note that any cells removed by list_truncate() are NOT pfree'd.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn list_truncate(list: *mut List, new_size: c_int) -> *mut List {
    if new_size <= 0 {
        return NIL; /* truncate to zero length */
    }

    /* If asked to effectively extend the list, do nothing */
    if new_size < list_length(list) {
        (*list).length = new_size;
    }

    /*
     * Note: unlike the individual-list-cell deletion functions, we don't move
     * the list cells to new storage, even in DEBUG_LIST_MEMORY_USAGE mode.
     * This is because none of them can move in this operation, so just like
     * in the old cons-cell-based implementation, this function doesn't
     * invalidate any pointers to cells of the list.  This is also the reason
     * for not wiping the memory of the deleted cells: the old code didn't
     * free them either.  Perhaps later we'll tighten this up.
     */

    list
}

/*
 * Return true iff 'datum' is a member of the list. Equality is
 * determined via equal(), so callers should ensure that they pass a
 * Node as 'datum'.
 *
 * This does a simple linear search --- avoid using it on long lists.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn list_member(list: *const List, datum: *const c_void) -> bool {
    let mut cell: *const ListCell;

    Assert!(IsPointerList(list));
    check_list_invariants(list);

    foreach!(cell, list, {
        if equal(*lfirst(cell), datum) {
            return true;
        }
    });

    false
}

/*
 * Return true iff 'datum' is a member of the list. Equality is
 * determined by using simple pointer comparison.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn list_member_ptr(list: *const List, datum: *const c_void) -> bool {
    let mut cell: *const ListCell;

    Assert!(IsPointerList(list));
    check_list_invariants(list);

    foreach!(cell, list, {
        if (*lfirst(cell)).cast_const() == datum {
            return true;
        }
    });

    false
}

/*
 * Return true iff the integer 'datum' is a member of the list.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn list_member_int(list: *const List, datum: c_int) -> bool {
    let mut cell: *const ListCell;

    Assert!(IsIntegerList(list));
    check_list_invariants(list);

    foreach!(cell, list, {
        if *lfirst_int(cell) == datum {
            return true;
        }
    });

    false
}

/*
 * Return true iff the OID 'datum' is a member of the list.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn list_member_oid(list: *const List, datum: Oid) -> bool {
    let mut cell: *const ListCell;

    Assert!(IsOidList(list));
    check_list_invariants(list);

    foreach!(cell, list, {
        if lfirst_oid(cell) == datum {
            return true;
        }
    });

    false
}

/*
 * Return true iff the TransactionId 'datum' is a member of the list.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn list_member_xid(list: *const List, datum: TransactionId) -> bool {
    let mut cell: *const ListCell;

    Assert!(IsXidList(list));
    check_list_invariants(list);

    foreach!(cell, list, {
        if *lfirst_xid(cell) == datum {
            return true;
        }
    });

    false
}

/*
 * Delete the n'th cell (counting from 0) in list.
 *
 * The List is pfree'd if this was the last member.
 *
 * Note that this takes time proportional to the distance to the end of the
 * list, since the following entries must be moved.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn list_delete_nth_cell(list: *mut List, n: c_int) -> *mut List {
    check_list_invariants(list);

    Assert!(n >= 0 && n < (*list).length);

    /*
     * If we're about to delete the last node from the list, free the whole
     * list instead and return NIL, which is the only valid representation of
     * a zero-length list.
     */
    if (*list).length == 1 {
        list_free(list);
        return NIL;
    }

    /*
     * Otherwise, we normally just collapse out the removed element.  But for
     * debugging purposes, move the whole list contents someplace else.
     *
     * (Note that we *must* keep the contents in the same memory context.)
     */
    #[cfg(not(any(DEBUG_LIST_MEMORY_USAGE, USE_VALGRIND)))]
    {
        memmove(
            (*list).elements.offset(n as isize) as *mut c_void,
            (*list).elements.offset((n + 1) as isize) as *const c_void,
            (((*list).length - 1 - n) as usize).wrapping_mul(size_of::<ListCell>()),
        );
        (*list).length -= 1;
    }
    #[cfg(any(DEBUG_LIST_MEMORY_USAGE, USE_VALGRIND))]
    {
        let newelems: *mut ListCell;
        let newmaxlen: c_int = (*list).length - 1;

        newelems = MemoryContextAlloc(
            GetMemoryChunkContext(list as *mut c_void),
            (newmaxlen as Size).wrapping_mul(size_of::<ListCell>()),
        ) as *mut ListCell;
        memcpy(
            newelems as *mut c_void,
            (*list).elements as *const c_void,
            (n as usize).wrapping_mul(size_of::<ListCell>()),
        );
        memcpy(
            newelems.offset(n as isize) as *mut c_void,
            (*list).elements.offset((n + 1) as isize) as *const c_void,
            (((*list).length - 1 - n) as usize).wrapping_mul(size_of::<ListCell>()),
        );
        if (*list).elements != initial_elements(list) {
            pfree((*list).elements as *mut c_void);
        } else {
            /*
             * As in enlarge_list(), clear the initial_elements[] space and/or
             * mark it inaccessible.
             */
            if CLOBBER_FREED_MEMORY {
                wipe_mem(
                    initial_elements(list),
                    ((*list).max_length as usize).wrapping_mul(size_of::<ListCell>()),
                );
            } else {
                VALGRIND_MAKE_MEM_NOACCESS(
                    initial_elements(list),
                    ((*list).max_length as Size).wrapping_mul(size_of::<ListCell>()),
                );
            }
        }
        (*list).elements = newelems;
        (*list).max_length = newmaxlen;
        (*list).length -= 1;
        check_list_invariants(list);
    }

    list
}

/*
 * Delete 'cell' from 'list'.
 *
 * The List is pfree'd if this was the last member.  However, we do not
 * touch any data the cell might've been pointing to.
 *
 * Note that this takes time proportional to the distance to the end of the
 * list, since the following entries must be moved.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn list_delete_cell(list: *mut List, cell: *mut ListCell) -> *mut List {
    list_delete_nth_cell(list, cell.offset_from((*list).elements) as c_int)
}

/*
 * Delete the first cell in list that matches datum, if any.
 * Equality is determined via equal().
 *
 * This does a simple linear search --- avoid using it on long lists.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn list_delete(list: *mut List, datum: *mut c_void) -> *mut List {
    let mut cell: *mut ListCell;

    Assert!(IsPointerList(list));
    check_list_invariants(list);

    foreach!(cell, list, {
        if equal(*lfirst(cell), datum) {
            return list_delete_cell(list, cell);
        }
    });

    /* Didn't find a match: return the list unmodified */
    list
}

/* As above, but use simple pointer equality */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn list_delete_ptr(list: *mut List, datum: *mut c_void) -> *mut List {
    let mut cell: *mut ListCell;

    Assert!(IsPointerList(list));
    check_list_invariants(list);

    foreach!(cell, list, {
        if *lfirst(cell) == datum {
            return list_delete_cell(list, cell);
        }
    });

    /* Didn't find a match: return the list unmodified */
    list
}

/* As above, but for integers */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn list_delete_int(list: *mut List, datum: c_int) -> *mut List {
    let mut cell: *mut ListCell;

    Assert!(IsIntegerList(list));
    check_list_invariants(list);

    foreach!(cell, list, {
        if *lfirst_int(cell) == datum {
            return list_delete_cell(list, cell);
        }
    });

    /* Didn't find a match: return the list unmodified */
    list
}

/* As above, but for OIDs */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn list_delete_oid(list: *mut List, datum: Oid) -> *mut List {
    let mut cell: *mut ListCell;

    Assert!(IsOidList(list));
    check_list_invariants(list);

    foreach!(cell, list, {
        if lfirst_oid(cell) == datum {
            return list_delete_cell(list, cell);
        }
    });

    /* Didn't find a match: return the list unmodified */
    list
}

/*
 * Delete the first element of the list.
 *
 * This is useful to replace the Lisp-y code "list = lnext(list);" in cases
 * where the intent is to alter the list rather than just traverse it.
 * Beware that the list is modified, whereas the Lisp-y coding leaves
 * the original list head intact in case there's another pointer to it.
 *
 * Note that this takes time proportional to the length of the list,
 * since the remaining entries must be moved.  Consider reversing the
 * list order so that you can use list_delete_last() instead.  However,
 * if that causes you to replace lappend() with lcons(), you haven't
 * improved matters.  (In short, you can make an efficient stack from
 * a List, but not an efficient FIFO queue.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn list_delete_first(list: *mut List) -> *mut List {
    check_list_invariants(list);

    if list == NIL {
        return NIL; /* would an error be better? */
    }

    list_delete_nth_cell(list, 0)
}

/*
 * Delete the last element of the list.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn list_delete_last(list: *mut List) -> *mut List {
    check_list_invariants(list);

    if list == NIL {
        return NIL; /* would an error be better? */
    }

    /* list_truncate won't free list if it goes to empty, but this should */
    if list_length(list) <= 1 {
        list_free(list);
        return NIL;
    }

    list_truncate(list, list_length(list) - 1)
}

/*
 * Delete the first N cells of the list.
 *
 * The List is pfree'd if the request causes all cells to be deleted.
 *
 * Note that this takes time proportional to the distance to the end of the
 * list, since the following entries must be moved.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn list_delete_first_n(list: *mut List, n: c_int) -> *mut List {
    check_list_invariants(list);

    /* No-op request? */
    if n <= 0 {
        return list;
    }

    /* Delete whole list? */
    if n >= list_length(list) {
        list_free(list);
        return NIL;
    }

    /*
     * Otherwise, we normally just collapse out the removed elements.  But for
     * debugging purposes, move the whole list contents someplace else.
     *
     * (Note that we *must* keep the contents in the same memory context.)
     */
    #[cfg(not(any(DEBUG_LIST_MEMORY_USAGE, USE_VALGRIND)))]
    {
        memmove(
            (*list).elements.offset(0) as *mut c_void,
            (*list).elements.offset(n as isize) as *const c_void,
            (((*list).length - n) as usize).wrapping_mul(size_of::<ListCell>()),
        );
        (*list).length -= n;
    }
    #[cfg(any(DEBUG_LIST_MEMORY_USAGE, USE_VALGRIND))]
    {
        let newelems: *mut ListCell;
        let newmaxlen: c_int = (*list).length - n;

        newelems = MemoryContextAlloc(
            GetMemoryChunkContext(list as *mut c_void),
            (newmaxlen as Size).wrapping_mul(size_of::<ListCell>()),
        ) as *mut ListCell;
        memcpy(
            newelems as *mut c_void,
            (*list).elements.offset(n as isize) as *const c_void,
            (newmaxlen as usize).wrapping_mul(size_of::<ListCell>()),
        );
        if (*list).elements != initial_elements(list) {
            pfree((*list).elements as *mut c_void);
        } else {
            /*
             * As in enlarge_list(), clear the initial_elements[] space and/or
             * mark it inaccessible.
             */
            if CLOBBER_FREED_MEMORY {
                wipe_mem(
                    initial_elements(list),
                    ((*list).max_length as usize).wrapping_mul(size_of::<ListCell>()),
                );
            } else {
                VALGRIND_MAKE_MEM_NOACCESS(
                    initial_elements(list),
                    ((*list).max_length as Size).wrapping_mul(size_of::<ListCell>()),
                );
            }
        }
        (*list).elements = newelems;
        (*list).max_length = newmaxlen;
        (*list).length = newmaxlen;
        check_list_invariants(list);
    }

    list
}

/*
 * Generate the union of two lists. This is calculated by copying
 * list1 via list_copy(), then adding to it all the members of list2
 * that aren't already in list1.
 *
 * Whether an element is already a member of the list is determined
 * via equal().
 *
 * The returned list is newly-allocated, although the content of the
 * cells is the same (i.e. any pointed-to objects are not copied).
 *
 * NB: this function will NOT remove any duplicates that are present
 * in list1 (so it only performs a "union" if list1 is known unique to
 * start with).  Also, if you are about to write "x = list_union(x, y)"
 * you probably want to use list_concat_unique() instead to avoid wasting
 * the storage of the old x list.
 *
 * Note that this takes time proportional to the product of the list
 * lengths, so beware of using it on long lists.  (We could probably
 * improve that, but really you should be using some other data structure
 * if this'd be a performance bottleneck.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn list_union(list1: *const List, list2: *const List) -> *mut List {
    let mut result: *mut List;
    let mut cell: *const ListCell;

    Assert!(IsPointerList(list1));
    Assert!(IsPointerList(list2));

    result = list_copy(list1);
    foreach!(cell, list2, {
        if !list_member(result, *lfirst(cell)) {
            result = lappend(result, *lfirst(cell));
        }
    });

    check_list_invariants(result);
    result
}

/*
 * This variant of list_union() determines duplicates via simple
 * pointer comparison.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn list_union_ptr(list1: *const List, list2: *const List) -> *mut List {
    let mut result: *mut List;
    let mut cell: *const ListCell;

    Assert!(IsPointerList(list1));
    Assert!(IsPointerList(list2));

    result = list_copy(list1);
    foreach!(cell, list2, {
        if !list_member_ptr(result, *lfirst(cell)) {
            result = lappend(result, *lfirst(cell));
        }
    });

    check_list_invariants(result);
    result
}

/*
 * This variant of list_union() operates upon lists of integers.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn list_union_int(list1: *const List, list2: *const List) -> *mut List {
    let mut result: *mut List;
    let mut cell: *const ListCell;

    Assert!(IsIntegerList(list1));
    Assert!(IsIntegerList(list2));

    result = list_copy(list1);
    foreach!(cell, list2, {
        if !list_member_int(result, *lfirst_int(cell)) {
            result = lappend_int(result, *lfirst_int(cell));
        }
    });

    check_list_invariants(result);
    result
}

/*
 * This variant of list_union() operates upon lists of OIDs.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn list_union_oid(list1: *const List, list2: *const List) -> *mut List {
    let mut result: *mut List;
    let mut cell: *const ListCell;

    Assert!(IsOidList(list1));
    Assert!(IsOidList(list2));

    result = list_copy(list1);
    foreach!(cell, list2, {
        if !list_member_oid(result, lfirst_oid(cell)) {
            result = lappend_oid(result, lfirst_oid(cell));
        }
    });

    check_list_invariants(result);
    result
}

/*
 * Return a list that contains all the cells that are in both list1 and
 * list2.  The returned list is freshly allocated via palloc(), but the
 * cells themselves point to the same objects as the cells of the
 * input lists.
 *
 * Duplicate entries in list1 will not be suppressed, so it's only a true
 * "intersection" if list1 is known unique beforehand.
 *
 * This variant works on lists of pointers, and determines list
 * membership via equal().  Note that the list1 member will be pointed
 * to in the result.
 *
 * Note that this takes time proportional to the product of the list
 * lengths, so beware of using it on long lists.  (We could probably
 * improve that, but really you should be using some other data structure
 * if this'd be a performance bottleneck.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn list_intersection(list1: *const List, list2: *const List) -> *mut List {
    let mut result: *mut List;
    let mut cell: *const ListCell;

    if list1 == NIL.cast_const() || list2 == NIL.cast_const() {
        return NIL;
    }

    Assert!(IsPointerList(list1));
    Assert!(IsPointerList(list2));

    result = NIL;
    foreach!(cell, list1, {
        if list_member(list2, *lfirst(cell)) {
            result = lappend(result, *lfirst(cell));
        }
    });

    check_list_invariants(result);
    result
}

/*
 * As list_intersection but operates on lists of integers.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn list_intersection_int(
    list1: *const List,
    list2: *const List,
) -> *mut List {
    let mut result: *mut List;
    let mut cell: *const ListCell;

    if list1 == NIL.cast_const() || list2 == NIL.cast_const() {
        return NIL;
    }

    Assert!(IsIntegerList(list1));
    Assert!(IsIntegerList(list2));

    result = NIL;
    foreach!(cell, list1, {
        if list_member_int(list2, *lfirst_int(cell)) {
            result = lappend_int(result, *lfirst_int(cell));
        }
    });

    check_list_invariants(result);
    result
}

/*
 * Return a list that contains all the cells in list1 that are not in
 * list2. The returned list is freshly allocated via palloc(), but the
 * cells themselves point to the same objects as the cells of the
 * input lists.
 *
 * This variant works on lists of pointers, and determines list
 * membership via equal()
 *
 * Note that this takes time proportional to the product of the list
 * lengths, so beware of using it on long lists.  (We could probably
 * improve that, but really you should be using some other data structure
 * if this'd be a performance bottleneck.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn list_difference(list1: *const List, list2: *const List) -> *mut List {
    let mut cell: *const ListCell;
    let mut result: *mut List = NIL;

    Assert!(IsPointerList(list1));
    Assert!(IsPointerList(list2));

    if list2 == NIL.cast_const() {
        return list_copy(list1);
    }

    foreach!(cell, list1, {
        if !list_member(list2, *lfirst(cell)) {
            result = lappend(result, *lfirst(cell));
        }
    });

    check_list_invariants(result);
    result
}

/*
 * This variant of list_difference() determines list membership via
 * simple pointer equality.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn list_difference_ptr(list1: *const List, list2: *const List) -> *mut List {
    let mut cell: *const ListCell;
    let mut result: *mut List = NIL;

    Assert!(IsPointerList(list1));
    Assert!(IsPointerList(list2));

    if list2 == NIL.cast_const() {
        return list_copy(list1);
    }

    foreach!(cell, list1, {
        if !list_member_ptr(list2, *lfirst(cell)) {
            result = lappend(result, *lfirst(cell));
        }
    });

    check_list_invariants(result);
    result
}

/*
 * This variant of list_difference() operates upon lists of integers.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn list_difference_int(list1: *const List, list2: *const List) -> *mut List {
    let mut cell: *const ListCell;
    let mut result: *mut List = NIL;

    Assert!(IsIntegerList(list1));
    Assert!(IsIntegerList(list2));

    if list2 == NIL.cast_const() {
        return list_copy(list1);
    }

    foreach!(cell, list1, {
        if !list_member_int(list2, *lfirst_int(cell)) {
            result = lappend_int(result, *lfirst_int(cell));
        }
    });

    check_list_invariants(result);
    result
}

/*
 * This variant of list_difference() operates upon lists of OIDs.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn list_difference_oid(list1: *const List, list2: *const List) -> *mut List {
    let mut cell: *const ListCell;
    let mut result: *mut List = NIL;

    Assert!(IsOidList(list1));
    Assert!(IsOidList(list2));

    if list2 == NIL.cast_const() {
        return list_copy(list1);
    }

    foreach!(cell, list1, {
        if !list_member_oid(list2, lfirst_oid(cell)) {
            result = lappend_oid(result, lfirst_oid(cell));
        }
    });

    check_list_invariants(result);
    result
}

/*
 * Append datum to list, but only if it isn't already in the list.
 *
 * Whether an element is already a member of the list is determined
 * via equal().
 *
 * This does a simple linear search --- avoid using it on long lists.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn list_append_unique(list: *mut List, datum: *mut c_void) -> *mut List {
    if list_member(list, datum) {
        list
    } else {
        lappend(list, datum)
    }
}

/*
 * This variant of list_append_unique() determines list membership via
 * simple pointer equality.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn list_append_unique_ptr(list: *mut List, datum: *mut c_void) -> *mut List {
    if list_member_ptr(list, datum) {
        list
    } else {
        lappend(list, datum)
    }
}

/*
 * This variant of list_append_unique() operates upon lists of integers.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn list_append_unique_int(list: *mut List, datum: c_int) -> *mut List {
    if list_member_int(list, datum) {
        list
    } else {
        lappend_int(list, datum)
    }
}

/*
 * This variant of list_append_unique() operates upon lists of OIDs.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn list_append_unique_oid(list: *mut List, datum: Oid) -> *mut List {
    if list_member_oid(list, datum) {
        list
    } else {
        lappend_oid(list, datum)
    }
}

/*
 * Append to list1 each member of list2 that isn't already in list1.
 *
 * Whether an element is already a member of the list is determined
 * via equal().
 *
 * This is almost the same functionality as list_union(), but list1 is
 * modified in-place rather than being copied. However, callers of this
 * function may have strict ordering expectations -- i.e. that the relative
 * order of those list2 elements that are not duplicates is preserved.
 *
 * Note that this takes time proportional to the product of the list
 * lengths, so beware of using it on long lists.  (We could probably
 * improve that, but really you should be using some other data structure
 * if this'd be a performance bottleneck.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn list_concat_unique(mut list1: *mut List, list2: *const List) -> *mut List {
    let mut cell: *mut ListCell;

    Assert!(IsPointerList(list1));
    Assert!(IsPointerList(list2));

    foreach!(cell, list2, {
        if !list_member(list1, *lfirst(cell)) {
            list1 = lappend(list1, *lfirst(cell));
        }
    });

    check_list_invariants(list1);
    list1
}

/*
 * This variant of list_concat_unique() determines list membership via
 * simple pointer equality.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn list_concat_unique_ptr(
    mut list1: *mut List,
    list2: *const List,
) -> *mut List {
    let mut cell: *mut ListCell;

    Assert!(IsPointerList(list1));
    Assert!(IsPointerList(list2));

    foreach!(cell, list2, {
        if !list_member_ptr(list1, *lfirst(cell)) {
            list1 = lappend(list1, *lfirst(cell));
        }
    });

    check_list_invariants(list1);
    list1
}

/*
 * This variant of list_concat_unique() operates upon lists of integers.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn list_concat_unique_int(
    mut list1: *mut List,
    list2: *const List,
) -> *mut List {
    let mut cell: *mut ListCell;

    Assert!(IsIntegerList(list1));
    Assert!(IsIntegerList(list2));

    foreach!(cell, list2, {
        if !list_member_int(list1, *lfirst_int(cell)) {
            list1 = lappend_int(list1, *lfirst_int(cell));
        }
    });

    check_list_invariants(list1);
    list1
}

/*
 * This variant of list_concat_unique() operates upon lists of OIDs.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn list_concat_unique_oid(
    mut list1: *mut List,
    list2: *const List,
) -> *mut List {
    let mut cell: *mut ListCell;

    Assert!(IsOidList(list1));
    Assert!(IsOidList(list2));

    foreach!(cell, list2, {
        if !list_member_oid(list1, lfirst_oid(cell)) {
            list1 = lappend_oid(list1, lfirst_oid(cell));
        }
    });

    check_list_invariants(list1);
    list1
}

/*
 * Remove adjacent duplicates in a list of OIDs.
 *
 * It is caller's responsibility to have sorted the list to bring duplicates
 * together, perhaps via list_sort(list, list_oid_cmp).
 *
 * Note that this takes time proportional to the length of the list.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn list_deduplicate_oid(list: *mut List) {
    let len: c_int;

    Assert!(IsOidList(list));
    len = list_length(list);
    if len > 1 {
        let elements: *mut ListCell = (*list).elements;
        let mut i: c_int = 0;

        let mut j: c_int = 1;
        while j < len {
            if (*elements.offset(i as isize)).oid_value != (*elements.offset(j as isize)).oid_value
            {
                i += 1;
                (*elements.offset(i as isize)).oid_value = (*elements.offset(j as isize)).oid_value;
            }
            j += 1;
        }
        (*list).length = i + 1;
    }
    check_list_invariants(list);
}

/*
 * Free all storage in a list, and optionally the pointed-to elements
 */
unsafe fn list_free_private(list: *mut List, deep: bool) {
    if list == NIL {
        return; /* nothing to do */
    }

    check_list_invariants(list);

    if deep {
        let mut i: c_int = 0;
        while i < (*list).length {
            pfree(*lfirst((*list).elements.offset(i as isize)));
            i += 1;
        }
    }
    if (*list).elements != initial_elements(list) {
        pfree((*list).elements as *mut c_void);
    }
    pfree(list as *mut c_void);
}

/*
 * Free all the cells of the list, as well as the list itself. Any
 * objects that are pointed-to by the cells of the list are NOT
 * free'd.
 *
 * On return, the argument to this function has been freed, so the
 * caller would be wise to set it to NIL for safety's sake.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn list_free(list: *mut List) {
    list_free_private(list, false);
}

/*
 * Free all the cells of the list, the list itself, and all the
 * objects pointed-to by the cells of the list (each element in the
 * list must contain a pointer to a palloc()'d region of memory!)
 *
 * On return, the argument to this function has been freed, so the
 * caller would be wise to set it to NIL for safety's sake.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn list_free_deep(list: *mut List) {
    /*
     * A "deep" free operation only makes sense on a list of pointers.
     */
    Assert!(IsPointerList(list));
    list_free_private(list, true);
}

/*
 * Return a shallow copy of the specified list.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn list_copy(oldlist: *const List) -> *mut List {
    let newlist: *mut List;

    if oldlist == NIL.cast_const() {
        return NIL;
    }

    newlist = new_list((*oldlist).type_, (*oldlist).length);
    memcpy(
        (*newlist).elements as *mut c_void,
        (*oldlist).elements as *const c_void,
        ((*newlist).length as usize).wrapping_mul(size_of::<ListCell>()),
    );

    check_list_invariants(newlist);
    newlist
}

/*
 * Return a shallow copy of the specified list containing only the first 'len'
 * elements.  If oldlist is shorter than 'len' then we copy the entire list.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn list_copy_head(oldlist: *const List, mut len: c_int) -> *mut List {
    let newlist: *mut List;

    if oldlist == NIL.cast_const() || len <= 0 {
        return NIL;
    }

    len = Min((*oldlist).length, len);

    newlist = new_list((*oldlist).type_, len);
    memcpy(
        (*newlist).elements as *mut c_void,
        (*oldlist).elements as *const c_void,
        (len as usize).wrapping_mul(size_of::<ListCell>()),
    );

    check_list_invariants(newlist);
    newlist
}

/*
 * Return a shallow copy of the specified list, without the first N elements.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn list_copy_tail(oldlist: *const List, mut nskip: c_int) -> *mut List {
    let newlist: *mut List;

    if nskip < 0 {
        nskip = 0; /* would it be better to elog? */
    }

    if oldlist == NIL.cast_const() || nskip >= (*oldlist).length {
        return NIL;
    }

    newlist = new_list((*oldlist).type_, (*oldlist).length - nskip);
    memcpy(
        (*newlist).elements as *mut c_void,
        (*oldlist).elements.offset(nskip as isize) as *const c_void,
        ((*newlist).length as usize).wrapping_mul(size_of::<ListCell>()),
    );

    check_list_invariants(newlist);
    newlist
}

/*
 * Return a deep copy of the specified list.
 *
 * The list elements are copied via copyObject(), so that this function's
 * idea of a "deep" copy is considerably deeper than what list_free_deep()
 * means by the same word.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn list_copy_deep(oldlist: *const List) -> *mut List {
    let newlist: *mut List;

    if oldlist == NIL.cast_const() {
        return NIL;
    }

    /* This is only sensible for pointer Lists */
    Assert!(IsA(oldlist, T_List));

    newlist = new_list((*oldlist).type_, (*oldlist).length);
    let mut i: c_int = 0;
    while i < (*newlist).length {
        *lfirst((*newlist).elements.offset(i as isize)) =
            copyObjectImpl(*lfirst((*oldlist).elements.offset(i as isize)));
        i += 1;
    }

    check_list_invariants(newlist);
    newlist
}

/*
 * Sort a list according to the specified comparator function.
 *
 * The list is sorted in-place.
 *
 * The comparator function is declared to receive arguments of type
 * const ListCell *; this allows it to use lfirst() and variants
 * without casting its arguments.  Otherwise it behaves the same as
 * the comparator function for standard qsort().
 *
 * Like qsort(), this provides no guarantees about sort stability
 * for equal keys.
 *
 * This is based on qsort(), so it likewise has O(N log N) runtime.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn list_sort(list: *mut List, cmp: list_sort_comparator) {
    type qsort_comparator =
        Option<unsafe extern "C" fn(a: *const c_void, b: *const c_void) -> c_int>;
    let len: c_int;

    check_list_invariants(list);

    /* Nothing to do if there's less than two elements */
    len = list_length(list);
    if len > 1 {
        /*
         * qsort is port.h's macro for pg_qsort.  It is called directly so
         * that the comparator is passed as the C passes it: converted to
         * qsort_comparator, and not tested for NULL.
         */
        pg_qsort(
            (*list).elements as *mut c_void,
            len as usize,
            size_of::<ListCell>(),
            core::mem::transmute::<list_sort_comparator, qsort_comparator>(cmp),
        );
    }
}

/*
 * list_sort comparator for sorting a list into ascending int order.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn list_int_cmp(p1: *const ListCell, p2: *const ListCell) -> c_int {
    let v1: c_int = *lfirst_int(p1);
    let v2: c_int = *lfirst_int(p2);

    pg_cmp_s32(v1, v2)
}

/*
 * list_sort comparator for sorting a list into ascending OID order.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn list_oid_cmp(p1: *const ListCell, p2: *const ListCell) -> c_int {
    let v1: Oid = lfirst_oid(p1);
    let v2: Oid = lfirst_oid(p2);

    pg_cmp_u32(v1, v2)
}
