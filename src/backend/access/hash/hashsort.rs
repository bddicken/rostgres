/*-------------------------------------------------------------------------
 *
 * hashsort.rs
 *		Sort tuples for insertion into a new hash index.
 *
 * When building a very large hash index, we pre-sort the tuples by bucket
 * number to improve locality of access to the index, and thereby avoid
 * thrashing.  We use tuplesort.c to sort the given index tuples into order.
 *
 * Note: if the number of rows in the table has been underestimated,
 * bucket splits may occur during the index build.  In that case we'd
 * be inserting into two or more buckets for each possible masked-off
 * hash code value.  That's no big problem though, since we'll still have
 * plenty of locality of access.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/access/hash/hashsort.rs
 *
 * Ported from hashsort.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::c_void;
use core::mem::{align_of, offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(_h_spoolinit(_, _, _));
pg_check_decl!(_h_spooldestroy(_));
pg_check_decl!(_h_spool(_, _, _, _));
pg_check_decl!(_h_indexbuild(_, _));

/*
 * Status record for spooling/sorting phase.
 */
#[repr(C)]
struct HSpool {
    sortstate: *mut Tuplesortstate, /* state data for tuplesort.c */
    index: Relation,

    /*
     * We sort the hash keys based on the buckets they belong to, then by the
     * hash values themselves, to optimize insertions onto hash pages.  The
     * masks below are used in _hash_hashkey2bucket to determine the bucket of
     * a given hash key.
     */
    high_mask: uint32,
    low_mask: uint32,
    max_buckets: uint32,
}

/* sizeof and offsetof from the C, compiled against the oracle's headers */
const _: () = assert!(size_of::<HSpool>() == 32);
const _: () = assert!(align_of::<HSpool>() == 8);
const _: () = assert!(offset_of!(HSpool, sortstate) == 0);
const _: () = assert!(offset_of!(HSpool, index) == 8);
const _: () = assert!(offset_of!(HSpool, high_mask) == 16);
const _: () = assert!(offset_of!(HSpool, low_mask) == 20);
const _: () = assert!(offset_of!(HSpool, max_buckets) == 24);

/*
 * create and initialize a spool structure
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _h_spoolinit(
    heap: Relation,
    index: Relation,
    num_buckets: uint32,
) -> *mut pg_sys::HSpool {
    let hspool: *mut HSpool = palloc0_object::<HSpool>();

    (*hspool).index = index;

    /*
     * Determine the bitmask for hash code values.  Since there are currently
     * num_buckets buckets in the index, the appropriate mask can be computed
     * as follows.
     *
     * NOTE : This hash mask calculation should be in sync with similar
     * calculation in _hash_init_metabuffer.
     */
    (*hspool).high_mask = pg_nextpower2_32(num_buckets.wrapping_add(1)).wrapping_sub(1);
    (*hspool).low_mask = (*hspool).high_mask >> 1;
    (*hspool).max_buckets = num_buckets.wrapping_sub(1);

    /*
     * We size the sort area as maintenance_work_mem rather than work_mem to
     * speed index creation.  This should be OK since a single backend can't
     * run multiple index creations in parallel.
     */
    (*hspool).sortstate = tuplesort_begin_index_hash(
        heap,
        index,
        (*hspool).high_mask,
        (*hspool).low_mask,
        (*hspool).max_buckets,
        maintenance_work_mem,
        null_mut(),
        TUPLESORT_NONE,
    );

    hspool as *mut pg_sys::HSpool
}

/*
 * clean up a spool structure and its substructures.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _h_spooldestroy(hspool: *mut pg_sys::HSpool) {
    let hspool = hspool as *mut HSpool;

    tuplesort_end((*hspool).sortstate);
    pfree(hspool as *mut c_void);
}

/*
 * spool an index entry into the sort file.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _h_spool(
    hspool: *mut pg_sys::HSpool,
    self_: *const ItemPointerData,
    values: *const Datum,
    isnull: *const bool,
) {
    let hspool = hspool as *mut HSpool;

    tuplesort_putindextuplevalues((*hspool).sortstate, (*hspool).index, self_, values, isnull);
}

/*
 * given a spool loaded by successive calls to _h_spool,
 * create an entire index.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _h_indexbuild(hspool: *mut pg_sys::HSpool, heapRel: Relation) {
    let hspool = hspool as *mut HSpool;
    let mut itup: IndexTuple;
    let mut tups_done: int64 = 0;
    /* #ifdef USE_ASSERT_CHECKING */
    let mut hashkey: uint32 = 0;
    /* #endif */

    tuplesort_performsort((*hspool).sortstate);

    loop {
        itup = tuplesort_getindextuple((*hspool).sortstate, true);
        if itup.is_null() {
            break;
        }

        /*
         * Technically, it isn't critical that hash keys be found in sorted
         * order, since this sorting is only used to increase locality of
         * access as a performance optimization.  It still seems like a good
         * idea to test tuplesort.c's handling of hash index tuple sorts
         * through an assertion, though.
         */
        if ASSERT_CHECKING {
            let lasthashkey: uint32 = hashkey;

            hashkey = _hash_hashkey2bucket(
                _hash_get_indextuple_hashkey(itup),
                (*hspool).max_buckets,
                (*hspool).high_mask,
                (*hspool).low_mask,
            );
            Assert!(hashkey >= lasthashkey);
        }

        /* the tuples are sorted by hashkey, so pass 'sorted' as true */
        _hash_doinsert((*hspool).index, itup, heapRel, true);

        /* allow insertion phase to be interrupted, and track progress */
        CHECK_FOR_INTERRUPTS();

        /* tups_done counts tuples, far below 2^63 */
        tups_done += 1;
        pgstat_progress_update_param(PROGRESS_CREATEIDX_TUPLES_DONE, tups_done);
    }
}
