/*-------------------------------------------------------------------------
 *
 * syncscan.rs
 *	  scan synchronization support
 *
 * When multiple backends run a sequential scan on the same table, we try
 * to keep them synchronized to reduce the overall I/O needed.  The goal is
 * to read each page into shared buffer cache only once, and let all backends
 * that take part in the shared scan process the page before it falls out of
 * the cache.
 *
 * Since the "leader" in a pack of backends doing a seqscan will have to wait
 * for I/O, while the "followers" don't, there is a strong self-synchronizing
 * effect once we can get the backends examining approximately the same part
 * of the table at the same time.  Hence all that is really needed is to get
 * a new backend beginning a seqscan to begin it close to where other backends
 * are reading.  We can scan the table circularly, from block X up to the
 * end and then from block 0 to X-1, to ensure we visit all rows while still
 * participating in the common scan.
 *
 * To accomplish that, we keep track of the scan position of each table, and
 * start new scans close to where the previous scan(s) are.  We don't try to
 * do any extra synchronization to keep the scans together afterwards; some
 * scans might progress much more slowly than others, for example if the
 * results need to be transferred to the client over a slow network, and we
 * don't want such queries to slow down others.
 *
 * There can realistically only be a few large sequential scans on different
 * tables in progress at any time.  Therefore we just keep the scan positions
 * in a small LRU list which we scan every time we need to look up or update a
 * scan position.  The whole mechanism is only applied for tables exceeding
 * a threshold size (but that is not the concern of this module).
 *
 * INTERFACE ROUTINES
 *		ss_get_location		- return current scan location of a relation
 *		ss_report_location	- update current scan location
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/access/common/syncscan.rs
 *
 * Ported from syncscan.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::{offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(ss_get_location(_, _));
pg_check_decl!(ss_report_location(_, _));

/* GUC variables */
#[cfg(TRACE_SYNCSCAN)]
#[unsafe(no_mangle)]
pub static mut trace_syncscan: bool = false;

/*
 * Size of the LRU list.
 *
 * Note: the code assumes that SYNC_SCAN_NELEM > 1.
 *
 * XXX: What's a good value? It should be large enough to hold the
 * maximum number of large tables scanned simultaneously.  But a larger value
 * means more traversing of the LRU list when starting a new scan.
 */
const SYNC_SCAN_NELEM: c_int = 20;

/*
 * Interval between reports of the location of the current scan, in pages.
 *
 * Note: This should be smaller than the ring size (see buffer/freelist.c)
 * we use for bulk reads.  Otherwise a scan joining other scans might start
 * from a page that's no longer in the buffer cache.  This is a bit fuzzy;
 * there's no guarantee that the new scan will read the page before it leaves
 * the buffer cache anyway, and on the other hand the page is most likely
 * still in the OS cache.
 */
const SYNC_SCAN_REPORT_INTERVAL: c_int = 128 * 1024 / BLCKSZ;

/*
 * The scan locations structure is essentially a doubly-linked LRU with head
 * and tail pointer, but designed to hold a fixed maximum number of elements in
 * fixed-size shared memory.
 */
#[repr(C)]
#[derive(Clone, Copy)]
struct ss_scan_location_t {
    relfilelocator: RelFileLocator, /* identity of a relation */
    location: BlockNumber,          /* last-reported location in the relation */
}

#[repr(C)]
struct ss_lru_item_t {
    prev: *mut ss_lru_item_t,
    next: *mut ss_lru_item_t,
    location: ss_scan_location_t,
}

#[repr(C)]
struct ss_scan_locations_t {
    head: *mut ss_lru_item_t,
    tail: *mut ss_lru_item_t,
    items: [ss_lru_item_t; 0], /* SYNC_SCAN_NELEM items */
}

/* Layout as the C compiler gives it (sizeof/offsetof against the 19.0 headers). */
const _: () = assert!(size_of::<ss_scan_location_t>() == 16);
const _: () = assert!(offset_of!(ss_scan_location_t, relfilelocator) == 0);
const _: () = assert!(offset_of!(ss_scan_location_t, location) == 12);
const _: () = assert!(size_of::<ss_lru_item_t>() == 32);
const _: () = assert!(offset_of!(ss_lru_item_t, prev) == 0);
const _: () = assert!(offset_of!(ss_lru_item_t, next) == 8);
const _: () = assert!(offset_of!(ss_lru_item_t, location) == 16);
const _: () = assert!(offset_of!(ss_scan_locations_t, head) == 0);
const _: () = assert!(offset_of!(ss_scan_locations_t, tail) == 8);
const _: () = assert!(offset_of!(ss_scan_locations_t, items) == 16);
const _: () = assert!(SizeOfScanLocations(SYNC_SCAN_NELEM) == 656);

/*
 * #define SizeOfScanLocations(N) \
 *	(offsetof(ss_scan_locations_t, items) + (N) * sizeof(ss_lru_item_t))
 *
 * N, an int, is converted to size_t for the multiplication.
 */
const fn SizeOfScanLocations(N: c_int) -> usize {
    offset_of!(ss_scan_locations_t, items) + (N as usize) * size_of::<ss_lru_item_t>()
}

/*
 * static void SyncScanShmemRequest(void *arg);
 * static void SyncScanShmemInit(void *arg);
 */

#[unsafe(no_mangle)]
pub static SyncScanShmemCallbacks: ShmemCallbacks = ShmemCallbacks {
    flags: 0,
    request_fn: Some(SyncScanShmemRequest),
    init_fn: Some(SyncScanShmemInit),
    attach_fn: None,
    opaque_arg: null_mut(),
};

/* SyncScanShmemCallbacks has the type storage/subsystems.h declares */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*const ShmemCallbacks; 2] = [
            &raw const pg_sys::SyncScanShmemCallbacks,
            &raw const SyncScanShmemCallbacks,
        ];
    }
};

/* Pointer to struct in shared memory */
static mut scan_locations: *mut ss_scan_locations_t = null_mut();

/* &scan_locations->items[i] */
#[inline(always)]
unsafe fn items_at(i: c_int) -> *mut ss_lru_item_t {
    (&raw mut (*scan_locations).items)
        .cast::<ss_lru_item_t>()
        .offset(i as isize)
}

/* prototypes for internal functions */
/*
 * static BlockNumber ss_search(RelFileLocator relfilelocator,
 *							 BlockNumber location, bool set);
 */

/*
 * SyncScanShmemRequest --- register this module's shared memory
 */
#[allow(unused_variables)]
unsafe extern "C" fn SyncScanShmemRequest(arg: *mut c_void) {
    /* the size_t is converted to the field's ssize_t */
    ShmemRequestStruct!(
        name: c"Sync Scan Locations List".as_ptr(),
        size: SizeOfScanLocations(SYNC_SCAN_NELEM) as isize,
        ptr: (&raw mut scan_locations).cast::<*mut c_void>(),
    );
}

/*
 * SyncScanShmemInit --- initialize this module's shared memory
 */
#[allow(unused_variables)]
unsafe extern "C" fn SyncScanShmemInit(arg: *mut c_void) {
    let mut i: c_int;

    (*scan_locations).head = items_at(0);
    (*scan_locations).tail = items_at(SYNC_SCAN_NELEM - 1);

    i = 0;
    while i < SYNC_SCAN_NELEM {
        let item: *mut ss_lru_item_t = items_at(i);

        /*
         * Initialize all slots with invalid values. As scans are started,
         * these invalid entries will fall off the LRU list and get replaced
         * with real entries.
         */
        (*item).location.relfilelocator.spcOid = InvalidOid;
        (*item).location.relfilelocator.dbOid = InvalidOid;
        (*item).location.relfilelocator.relNumber = InvalidRelFileNumber;
        (*item).location.location = InvalidBlockNumber;

        (*item).prev = if i > 0 { items_at(i - 1) } else { null_mut() };
        (*item).next = if i < SYNC_SCAN_NELEM - 1 {
            items_at(i + 1)
        } else {
            null_mut()
        };
        i += 1;
    }
}

/*
 * ss_search --- search the scan_locations structure for an entry with the
 *		given relfilelocator.
 *
 * If "set" is true, the location is updated to the given location.  If no
 * entry for the given relfilelocator is found, it will be created at the head
 * of the list with the given location, even if "set" is false.
 *
 * In any case, the location after possible update is returned.
 *
 * Caller is responsible for having acquired suitable lock on the shared
 * data structure.
 */
unsafe fn ss_search(
    relfilelocator: RelFileLocator,
    location: BlockNumber,
    set: bool,
) -> BlockNumber {
    let mut item: *mut ss_lru_item_t;

    item = (*scan_locations).head;
    loop {
        let match_: bool;

        match_ = RelFileLocatorEquals((*item).location.relfilelocator, relfilelocator);

        if match_ || (*item).next.is_null() {
            /*
             * If we reached the end of list and no match was found, take over
             * the last entry
             */
            if !match_ {
                (*item).location.relfilelocator = relfilelocator;
                (*item).location.location = location;
            } else if set {
                (*item).location.location = location;
            }

            /* Move the entry to the front of the LRU list */
            if item != (*scan_locations).head {
                /* unlink */
                if item == (*scan_locations).tail {
                    (*scan_locations).tail = (*item).prev;
                }
                (*(*item).prev).next = (*item).next;
                if !(*item).next.is_null() {
                    (*(*item).next).prev = (*item).prev;
                }

                /* link */
                (*item).prev = null_mut();
                (*item).next = (*scan_locations).head;
                (*(*scan_locations).head).prev = item;
                (*scan_locations).head = item;
            }

            return (*item).location.location;
        }

        item = (*item).next;
    }

    /* not reached */
}

/*
 * ss_get_location --- get the optimal starting location for scan
 *
 * Returns the last-reported location of a sequential scan on the
 * relation, or 0 if no valid location is found.
 *
 * We expect the caller has just done RelationGetNumberOfBlocks(), and
 * so that number is passed in rather than computing it again.  The result
 * is guaranteed less than relnblocks (assuming that's > 0).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ss_get_location(rel: Relation, relnblocks: BlockNumber) -> BlockNumber {
    #[cfg(TRACE_SYNCSCAN)]
    pg_func!(ss_get_location);
    let mut startloc: BlockNumber;

    LWLockAcquire(SyncScanLock(), LW_EXCLUSIVE);
    startloc = ss_search((*rel).rd_locator, 0, false);
    LWLockRelease(SyncScanLock());

    /*
     * If the location is not a valid block number for this scan, start at 0.
     *
     * This can happen if for instance a VACUUM truncated the table since the
     * location was saved.
     */
    if startloc >= relnblocks {
        startloc = 0;
    }

    #[cfg(TRACE_SYNCSCAN)]
    if trace_syncscan {
        elog!(
            LOG,
            "SYNC_SCAN: start \"%s\" (size %u) at %u",
            RelationGetRelationName(rel),
            relnblocks,
            startloc
        );
    }

    startloc
}

/*
 * ss_report_location --- update the current scan location
 *
 * Writes an entry into the shared Sync Scan state of the form
 * (relfilelocator, blocknumber), overwriting any existing entry for the
 * same relfilelocator.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ss_report_location(rel: Relation, location: BlockNumber) {
    #[cfg(TRACE_SYNCSCAN)]
    pg_func!(ss_report_location);

    #[cfg(TRACE_SYNCSCAN)]
    if trace_syncscan {
        /* (location % 1024) == 0 */
        if location.is_multiple_of(1024) {
            elog!(
                LOG,
                "SYNC_SCAN: scanning \"%s\" at %u",
                RelationGetRelationName(rel),
                location
            );
        }
    }

    /*
     * To reduce lock contention, only report scan progress every N pages. For
     * the same reason, don't block if the lock isn't immediately available.
     * Missing a few updates isn't critical, it just means that a new scan
     * that wants to join the pack will start a little bit behind the head of
     * the scan.  Hopefully the pages are still in OS cache and the scan
     * catches up quickly.
     */
    /*
     * (location % SYNC_SCAN_REPORT_INTERVAL) == 0: the int interval (16) is
     * converted to the BlockNumber's unsigned int
     */
    if location.is_multiple_of(SYNC_SCAN_REPORT_INTERVAL as BlockNumber) {
        /* without TRACE_SYNCSCAN, the C's if has no else */
        #[cfg(not(TRACE_SYNCSCAN))]
        if LWLockConditionalAcquire(SyncScanLock(), LW_EXCLUSIVE) {
            let _ = ss_search((*rel).rd_locator, location, true);
            LWLockRelease(SyncScanLock());
        }
        #[cfg(TRACE_SYNCSCAN)]
        if LWLockConditionalAcquire(SyncScanLock(), LW_EXCLUSIVE) {
            let _ = ss_search((*rel).rd_locator, location, true);
            LWLockRelease(SyncScanLock());
        } else if trace_syncscan {
            elog!(
                LOG,
                "SYNC_SCAN: missed update for \"%s\" at %u",
                RelationGetRelationName(rel),
                location
            );
        }
    }
}
