/*-------------------------------------------------------------------------
 *
 * fsmpage.rs
 *	  routines to search and manipulate one FSM page.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/storage/freespace/fsmpage.rs
 *
 * NOTES:
 *
 *	The public functions in this file form an API that hides the internal
 *	structure of a FSM page. This allows freespace.c to treat each FSM page
 *	as a black box with SlotsPerPage "slots". fsm_set_avail() and
 *	fsm_get_avail() let you get/set the value of a slot, and
 *	fsm_search_avail() lets you search for a slot with value >= X.
 *
 * Ported from fsmpage.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::c_int;
use core::mem::MaybeUninit;

use pg_sys::*;

pg_check_decl!(fsm_set_avail(_, _, _));
pg_check_decl!(fsm_get_avail(_, _));
pg_check_decl!(fsm_get_max_avail(_));
pg_check_decl!(fsm_search_avail(_, _, _, _));
pg_check_decl!(fsm_truncate_avail(_, _));
pg_check_decl!(fsm_rebuild_page(_));

/*
 * The address of fsmpage->fp_nodes[x], the C's indexing of the flexible
 * array member, for the index types the C uses (int, and size_t for
 * NodesPerPage).
 */
#[inline(always)]
unsafe fn fp_nodes(fsmpage: FSMPage, x: isize) -> *mut uint8 {
    (&raw mut (*fsmpage).fp_nodes)
        .cast::<uint8>()
        .wrapping_offset(x)
}

/* Macros to navigate the tree within a page. Root has index zero. */
/*
 * Node numbers are below NodesPerPage wherever these are applied (and
 * parentof(0) is 0, the C's int division truncating towards zero as Rust's
 * does), so the int arithmetic cannot overflow.
 */
/* #define leftchild(x)	(2 * (x) + 1) */
#[inline(always)]
fn leftchild(x: c_int) -> c_int {
    2 * (x) + 1
}
/* #define rightchild(x)	(2 * (x) + 2) */
#[allow(dead_code)] /* unused in the C too */
#[inline(always)]
fn rightchild(x: c_int) -> c_int {
    2 * (x) + 2
}
/* #define parentof(x)		(((x) - 1) / 2) */
#[inline(always)]
fn parentof(x: c_int) -> c_int {
    ((x) - 1) / 2
}

/*
 * Find right neighbor of x, wrapping around within the level
 */
unsafe fn rightneighbor(mut x: c_int) -> c_int {
    /*
     * Move right. This might wrap around, stepping to the leftmost node at
     * the next level.
     */
    x += 1;

    /*
     * Check if we stepped to the leftmost node at next level, and correct if
     * so. The leftmost nodes at each level are numbered x = 2^level - 1, so
     * check if (x + 1) is a power of two, using a standard
     * twos-complement-arithmetic trick.
     */
    if ((x + 1) & x) == 0 {
        x = parentof(x);
    }

    x
}

/*
 * Sets the value of a slot on page. Returns true if the page was modified.
 *
 * The caller must hold an exclusive lock on the page.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fsm_set_avail(page: Page, slot: c_int, value: uint8) -> bool {
    let mut nodeno: c_int = NonLeafNodesPerPage.wrapping_add(slot);
    let fsmpage: FSMPage = PageGetContents(page) as FSMPage;
    let mut oldvalue: uint8;

    /* slot (an int) is converted to size_t */
    Assert!((slot as usize) < LeafNodesPerPage);

    oldvalue = *fp_nodes(fsmpage, nodeno as isize);

    /* If the value hasn't changed, we don't need to do anything */
    if oldvalue == value && value <= *fp_nodes(fsmpage, 0) {
        return false;
    }

    *fp_nodes(fsmpage, nodeno as isize) = value;

    /*
     * Propagate up, until we hit the root or a node that doesn't need to be
     * updated.
     */
    loop {
        #[allow(unused_assignments)] /* the C initializes it, then assigns it */
        let mut newvalue: uint8 = 0;
        let lchild: c_int;
        let rchild: c_int;

        nodeno = parentof(nodeno);
        lchild = leftchild(nodeno);
        rchild = lchild + 1;

        newvalue = *fp_nodes(fsmpage, lchild as isize);
        /* rchild (an int) is converted to size_t */
        if (rchild as usize) < NodesPerPage {
            /* Max() of two uint8 values, computed in int */
            newvalue = Max(
                newvalue as c_int,
                *fp_nodes(fsmpage, rchild as isize) as c_int,
            ) as uint8;
        }

        oldvalue = *fp_nodes(fsmpage, nodeno as isize);
        if oldvalue == newvalue {
            break;
        }

        *fp_nodes(fsmpage, nodeno as isize) = newvalue;
        if !(nodeno > 0) {
            break;
        }
    }

    /*
     * sanity check: if the new value is (still) higher than the value at the
     * top, the tree is corrupt.  If so, rebuild.
     */
    if value > *fp_nodes(fsmpage, 0) {
        fsm_rebuild_page(page);
    }

    true
}

/*
 * Returns the value of given slot on page.
 *
 * Since this is just a read-only access of a single byte, the page doesn't
 * need to be locked.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fsm_get_avail(page: Page, slot: c_int) -> uint8 {
    let fsmpage: FSMPage = PageGetContents(page) as FSMPage;

    /* slot (an int) is converted to size_t */
    Assert!((slot as usize) < LeafNodesPerPage);

    *fp_nodes(fsmpage, NonLeafNodesPerPage.wrapping_add(slot) as isize)
}

/*
 * Returns the value at the root of a page.
 *
 * Since this is just a read-only access of a single byte, the page doesn't
 * need to be locked.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fsm_get_max_avail(page: Page) -> uint8 {
    let fsmpage: FSMPage = PageGetContents(page) as FSMPage;

    *fp_nodes(fsmpage, 0)
}

/*
 * Searches for a slot with category at least minvalue.
 * Returns slot number, or -1 if none found.
 *
 * The caller must hold at least a shared lock on the page, and this
 * function can unlock and lock the page again in exclusive mode if it
 * needs to be updated. exclusive_lock_held should be set to true if the
 * caller is already holding an exclusive lock, to avoid extra work.
 *
 * If advancenext is false, fp_next_slot is set to point to the returned
 * slot, and if it's true, to the slot after the returned slot.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fsm_search_avail(
    buf: Buffer,
    minvalue: uint8,
    advancenext: bool,
    mut exclusive_lock_held: bool,
) -> c_int {
    pg_func!(fsm_search_avail);
    let page: Page = BufferGetPage(buf);
    let fsmpage: FSMPage = PageGetContents(page) as FSMPage;
    let mut nodeno: c_int;
    let mut target: c_int;
    let slot: uint16;

    /* restart: */
    'restart: loop {
        /*
         * Check the root first, and exit quickly if there's no leaf with enough
         * free space
         */
        if *fp_nodes(fsmpage, 0) < minvalue {
            return -1;
        }

        /*
         * Start search using fp_next_slot.  It's just a hint, so check that it's
         * sane.  (This also handles wrapping around when the prior call returned
         * the last slot on the page.)
         */
        target = (*fsmpage).fp_next_slot;
        /* target, not negative here, is converted to size_t */
        if target < 0 || target as usize >= LeafNodesPerPage {
            target = 0;
        }
        /* target is below LeafNodesPerPage: cannot overflow */
        target += NonLeafNodesPerPage;

        /*----------
         * Start the search from the target slot.  At every step, move one
         * node to the right, then climb up to the parent.  Stop when we reach
         * a node with enough free space (as we must, since the root has enough
         * space).
         *
         * The idea is to gradually expand our "search triangle", that is, all
         * nodes covered by the current node, and to be sure we search to the
         * right from the start point.  At the first step, only the target slot
         * is examined.  When we move up from a left child to its parent, we are
         * adding the right-hand subtree of that parent to the search triangle.
         * When we move right then up from a right child, we are dropping the
         * current search triangle (which we know doesn't contain any suitable
         * page) and instead looking at the next-larger-size triangle to its
         * right.  So we never look left from our original start point, and at
         * each step the size of the search triangle doubles, ensuring it takes
         * only log2(N) work to search N pages.
         *
         * The "move right" operation will wrap around if it hits the right edge
         * of the tree, so the behavior is still good if we start near the right.
         * Note also that the move-and-climb behavior ensures that we can't end
         * up on one of the missing nodes at the right of the leaf level.
         *
         * For example, consider this tree:
         *
         *		   7
         *	   7	   6
         *	 5	 7	 6	 5
         *	4 5 5 7 2 6 5 2
         *				T
         *
         * Assume that the target node is the node indicated by the letter T,
         * and we're searching for a node with value of 6 or higher. The search
         * begins at T. At the first iteration, we move to the right, then to the
         * parent, arriving at the rightmost 5. At the second iteration, we move
         * to the right, wrapping around, then climb up, arriving at the 7 on the
         * third level.  7 satisfies our search, so we descend down to the bottom,
         * following the path of sevens.  This is in fact the first suitable page
         * to the right of (allowing for wraparound) our start point.
         *----------
         */
        nodeno = target;
        while nodeno > 0 {
            if *fp_nodes(fsmpage, nodeno as isize) >= minvalue {
                break;
            }

            /*
             * Move to the right, wrapping around on same level if necessary, then
             * climb up.
             */
            nodeno = parentof(rightneighbor(nodeno));
        }

        /*
         * We're now at a node with enough free space, somewhere in the middle of
         * the tree. Descend to the bottom, following a path with enough free
         * space, preferring to move left if there's a choice.
         */
        while nodeno < NonLeafNodesPerPage {
            let mut childnodeno: c_int = leftchild(nodeno);

            /* childnodeno (an int) is converted to size_t */
            if (childnodeno as usize) < NodesPerPage
                && *fp_nodes(fsmpage, childnodeno as isize) >= minvalue
            {
                nodeno = childnodeno;
                continue;
            }
            childnodeno += 1; /* point to right child */
            if (childnodeno as usize) < NodesPerPage
                && *fp_nodes(fsmpage, childnodeno as isize) >= minvalue
            {
                nodeno = childnodeno;
            } else {
                /*
                 * Oops. The parent node promised that either left or right child
                 * has enough space, but neither actually did. This can happen in
                 * case of a "torn page", IOW if we crashed earlier while writing
                 * the page to disk, and only part of the page made it to disk.
                 *
                 * Fix the corruption and restart.
                 */
                let mut rlocator: MaybeUninit<RelFileLocator> = MaybeUninit::uninit();
                let mut forknum: MaybeUninit<ForkNumber> = MaybeUninit::uninit();
                let mut blknum: MaybeUninit<BlockNumber> = MaybeUninit::uninit();

                BufferGetTag(
                    buf,
                    rlocator.as_mut_ptr(),
                    forknum.as_mut_ptr(),
                    blknum.as_mut_ptr(),
                );
                elog!(
                    DEBUG1,
                    "fixing corrupt FSM block %u, relation %u/%u/%u",
                    blknum.assume_init(),
                    (*rlocator.as_ptr()).spcOid,
                    (*rlocator.as_ptr()).dbOid,
                    (*rlocator.as_ptr()).relNumber
                );

                /* make sure we hold an exclusive lock */
                if !exclusive_lock_held {
                    LockBuffer(buf, BUFFER_LOCK_UNLOCK);
                    LockBuffer(buf, BUFFER_LOCK_EXCLUSIVE);
                    exclusive_lock_held = true;
                }
                fsm_rebuild_page(page);
                MarkBufferDirtyHint(buf, false);
                continue 'restart;
            }
        }
        break;
    }

    /* We're now at the bottom level, at a node with enough space. */
    /* nodeno is a leaf here, at least NonLeafNodesPerPage */
    slot = (nodeno - NonLeafNodesPerPage) as uint16;

    /*
     * Update the next-target pointer. Note that we do this even if we're only
     * holding a shared lock, on the grounds that it's better to use a shared
     * lock and get a garbled next pointer every now and then, than take the
     * concurrency hit of an exclusive lock.
     *
     * Without an exclusive lock, we need to use the hint bit infrastructure
     * to be allowed to modify the page.
     *
     * Wrap-around is handled at the beginning of this function.
     */
    if exclusive_lock_held || BufferBeginSetHintBits(buf) {
        /* slot (a uint16) is promoted to int */
        (*fsmpage).fp_next_slot = slot as c_int + (if advancenext { 1 } else { 0 });

        if !exclusive_lock_held {
            BufferFinishSetHintBits(buf, false, false);
        }
    }

    slot as c_int
}

/*
 * Sets the available space to zero for all slots numbered >= nslots.
 * Returns true if the page was modified.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fsm_truncate_avail(page: Page, nslots: c_int) -> bool {
    let fsmpage: FSMPage = PageGetContents(page) as FSMPage;
    let mut ptr: *mut uint8;
    let mut changed: bool = false;

    /* nslots (an int) is converted to size_t for the second comparison */
    Assert!(nslots >= 0 && (nslots as usize) < LeafNodesPerPage);

    /* Clear all truncated leaf nodes */
    ptr = fp_nodes(fsmpage, NonLeafNodesPerPage.wrapping_add(nslots) as isize);
    while ptr < fp_nodes(fsmpage, NodesPerPage as isize) {
        if *ptr != 0 {
            changed = true;
        }
        *ptr = 0;
        ptr = ptr.add(1);
    }

    /* Fix upper nodes. */
    if changed {
        fsm_rebuild_page(page);
    }

    changed
}

/*
 * Reconstructs the upper levels of a page. Returns true if the page
 * was modified.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fsm_rebuild_page(page: Page) -> bool {
    let fsmpage: FSMPage = PageGetContents(page) as FSMPage;
    let mut changed: bool = false;
    let mut nodeno: c_int;

    /*
     * Start from the lowest non-leaf level, at last node, working our way
     * backwards, through all non-leaf nodes at all levels, up to the root.
     */
    nodeno = NonLeafNodesPerPage - 1;
    while nodeno >= 0 {
        let lchild: c_int = leftchild(nodeno);
        let rchild: c_int = lchild + 1;
        let mut newvalue: uint8 = 0;

        /* The first few nodes we examine might have zero or one child. */
        /* lchild and rchild (ints) are converted to size_t */
        if (lchild as usize) < NodesPerPage {
            newvalue = *fp_nodes(fsmpage, lchild as isize);
        }

        if (rchild as usize) < NodesPerPage {
            /* Max() of two uint8 values, computed in int */
            newvalue = Max(
                newvalue as c_int,
                *fp_nodes(fsmpage, rchild as isize) as c_int,
            ) as uint8;
        }

        if *fp_nodes(fsmpage, nodeno as isize) != newvalue {
            *fp_nodes(fsmpage, nodeno as isize) = newvalue;
            changed = true;
        }
        nodeno -= 1;
    }

    changed
}
