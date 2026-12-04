/*-------------------------------------------------------------------------
 *
 * visibilitymap.rs
 *	  bitmap for tracking visibility of heap tuples
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/access/heap/visibilitymap.rs
 *
 * Ported from visibilitymap.c.
 *
 * INTERFACE ROUTINES
 *		visibilitymap_clear  - clear bits for one page in the visibility map
 *		visibilitymap_pin	 - pin a map page for setting a bit
 *		visibilitymap_pin_ok - check whether correct map page is already pinned
 *		visibilitymap_set	 - set bit(s) in a previously pinned page
 *		visibilitymap_get_status - get status of bits
 *		visibilitymap_count  - count number of bits set in visibility map
 *		visibilitymap_prepare_truncate -
 *			prepare for truncation of the visibility map
 *
 * NOTES
 *
 * The visibility map is a bitmap with two bits (all-visible and all-frozen)
 * per heap page. A set all-visible bit means that all tuples on the page are
 * known visible to all transactions, and therefore the page doesn't need to
 * be vacuumed. A set all-frozen bit means that all tuples on the page are
 * completely frozen, and therefore the page doesn't need to be vacuumed even
 * if whole table scanning vacuum is required (e.g. anti-wraparound vacuum).
 * The all-frozen bit must be set only when the page is already all-visible.
 *
 * The map is conservative in the sense that we make sure that whenever a bit
 * is set, we know the condition is true, but if a bit is not set, it might or
 * might not be true.
 *
 * Changes to the visibility map bits are not separately WAL-logged. Callers
 * must make sure that whenever a visibility map bit is cleared, the bit is
 * cleared on WAL replay of the updating operation. And whenever a visibility
 * map bit is set, the bit is set on WAL replay of the operation that rendered
 * the page all-visible/all-frozen.
 *
 * The visibility map bits operate as a hint in one direction: if they are
 * clear, it may still be the case that every tuple on the page is visible to
 * all transactions (we just don't know that for certain). However, if they
 * are set, we may skip vacuuming pages and advance relfrozenxid or skip
 * reading heap pages for an index-only scan. If they are incorrectly set,
 * this can lead to data corruption and wrong results.
 *
 * Additionally, it is critical that the heap-page level PD_ALL_VISIBLE bit be
 * correctly set and cleared along with the VM bits.
 *
 * When clearing the VM, if a crash occurs after the heap page makes it to
 * disk but before the VM page makes it to disk, replay must clear the VM or
 * the next index-only scan can return wrong results or vacuum may incorrectly
 * advance relfrozenxid.
 *
 * When setting the VM, if a crash occurs after the visibility map page makes
 * it to disk and before the updated heap page makes it to disk, redo must set
 * the bit on the heap page. Otherwise, the next insert, update, or delete on
 * the heap page will fail to realize that the visibility map bit must be
 * cleared, possibly causing index-only scans to return wrong answers.
 *
 * VACUUM will normally skip pages for which the visibility map bit is set;
 * such pages can't contain any dead tuples and therefore don't need vacuuming.
 *
 * LOCKING
 *
 * In heapam.c, whenever a page is modified so that not all tuples on the
 * page are visible to everyone anymore, the corresponding bit in the
 * visibility map is cleared. In order to be crash-safe, we need to do this
 * while still holding a lock on the heap page and in the same critical
 * section that logs the page modification. However, we don't want to hold
 * the buffer lock over any I/O that may be required to read in the visibility
 * map page.  To avoid this, we examine the heap page before locking it;
 * if the page-level PD_ALL_VISIBLE bit is set, we pin the visibility map
 * bit.  Then, we lock the buffer.  But this creates a race condition: there
 * is a possibility that in the time it takes to lock the buffer, the
 * PD_ALL_VISIBLE bit gets set.  If that happens, we have to unlock the
 * buffer, pin the visibility map page, and relock the buffer.  This shouldn't
 * happen often, because only VACUUM currently sets visibility map bits,
 * and the race will only occur if VACUUM processes a given page at almost
 * exactly the same time that someone tries to further modify it.
 *
 * To set a bit, you need to hold a lock on the heap page. That prevents
 * the race condition where VACUUM sees that all tuples on the page are
 * visible to everyone, but another backend modifies the page before VACUUM
 * sets the bit in the visibility map.
 *
 * When a bit is set, the LSN of the visibility map page is updated to make
 * sure that the visibility map update doesn't get written to disk before the
 * WAL record of the changes that made it possible to set the bit is flushed.
 * But when a bit is cleared, we don't have to do that because it's always
 * safe to clear a bit in the map from correctness point of view.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uint};
use core::ptr::{null_mut, read_volatile};

use pg_sys::*;

pg_check_decl!(visibilitymap_clear(_, _, _, _));
pg_check_decl!(visibilitymap_pin(_, _, _));
pg_check_decl!(visibilitymap_pin_ok(_, _));
pg_check_decl!(visibilitymap_set(_, _, _, _));
pg_check_decl!(visibilitymap_get_status(_, _, _));
pg_check_decl!(visibilitymap_count(_, _, _));
pg_check_decl!(visibilitymap_prepare_truncate(_, _));
pg_check_decl!(visibilitymap_truncation_length(_));

/*#define TRACE_VISIBILITYMAP */
/* (a cfg of the same name; port/RULES.md, section 8) */

/*
 * Size of the bitmap on each visibility map page, in bytes. There's no
 * extra headers, so the whole page minus the standard page header is
 * used for the bitmap.
 */
/*
 * #define MAPSIZE (BLCKSZ - MAXALIGN(SizeOfPageHeaderData))
 *
 * A size_t: MAXALIGN yields one, and BLCKSZ (an int) is converted to it.
 */
const MAPSIZE: Size = (BLCKSZ as Size) - MAXALIGN(SizeOfPageHeaderData);

/* Number of heap blocks we can represent in one byte */
/* #define HEAPBLOCKS_PER_BYTE (BITS_PER_BYTE / BITS_PER_HEAPBLOCK): an int */
const HEAPBLOCKS_PER_BYTE: c_int = BITS_PER_BYTE / BITS_PER_HEAPBLOCK;

/* Number of heap blocks we can represent in one visibility map page. */
/* #define HEAPBLOCKS_PER_PAGE (MAPSIZE * HEAPBLOCKS_PER_BYTE): a size_t */
const HEAPBLOCKS_PER_PAGE: Size = MAPSIZE * HEAPBLOCKS_PER_BYTE as Size;

/* the values the C compiler gives (BLCKSZ 8192) */
const _: () = assert!(BLCKSZ != 8192 || (MAPSIZE == 8168 && HEAPBLOCKS_PER_PAGE == 32672));
const _: () = assert!(HEAPBLOCKS_PER_BYTE == 4);

/*
 * Mapping from heap block number to the right bit in the visibility map.
 *
 * Every use applies these macros to a BlockNumber (uint32).  The first
 * three compute in size_t, as HEAPBLOCKS_PER_PAGE is one; the callers
 * convert the result to the type of the variable it is assigned to.
 * HEAPBLK_TO_OFFSET computes in unsigned int: the int constants are
 * converted to it.
 */
/* #define HEAPBLK_TO_MAPBLOCK(x) ((x) / HEAPBLOCKS_PER_PAGE) */
#[inline(always)]
fn HEAPBLK_TO_MAPBLOCK(x: BlockNumber) -> Size {
    x as Size / HEAPBLOCKS_PER_PAGE
}
/*
 * #define HEAPBLK_TO_MAPBLOCK_LIMIT(x) \
 *	(((x) + HEAPBLOCKS_PER_PAGE - 1) / HEAPBLOCKS_PER_PAGE)
 *
 * In size_t, which is 64 bits wide, so the sum does not wrap for any
 * BlockNumber.
 */
#[inline(always)]
fn HEAPBLK_TO_MAPBLOCK_LIMIT(x: BlockNumber) -> Size {
    (x as Size)
        .wrapping_add(HEAPBLOCKS_PER_PAGE)
        .wrapping_sub(1)
        / HEAPBLOCKS_PER_PAGE
}
/* #define HEAPBLK_TO_MAPBYTE(x) (((x) % HEAPBLOCKS_PER_PAGE) / HEAPBLOCKS_PER_BYTE) */
#[inline(always)]
fn HEAPBLK_TO_MAPBYTE(x: BlockNumber) -> Size {
    (x as Size % HEAPBLOCKS_PER_PAGE) / HEAPBLOCKS_PER_BYTE as Size
}
/* #define HEAPBLK_TO_OFFSET(x) (((x) % HEAPBLOCKS_PER_BYTE) * BITS_PER_HEAPBLOCK) */
#[inline(always)]
fn HEAPBLK_TO_OFFSET(x: BlockNumber) -> c_uint {
    (x % HEAPBLOCKS_PER_BYTE as c_uint).wrapping_mul(BITS_PER_HEAPBLOCK as c_uint)
}

/* Masks for counting subsets of bits in the visibility map. */
/* #define VISIBLE_MASK8	(0x55): an int */
const VISIBLE_MASK8: c_int = 0x55; /* The lower bit of each bit pair */
/* #define FROZEN_MASK8	(0xaa): an int */
const FROZEN_MASK8: c_int = 0xaa; /* The upper bit of each bit pair */

/* prototypes for internal routines */
/* static Buffer vm_readbuf(Relation rel, BlockNumber blkno, bool extend); */
/* static Buffer vm_extend(Relation rel, BlockNumber vm_nblocks); */

/*
 *	visibilitymap_clear - clear specified bits for one page in visibility map
 *
 * You must pass a buffer containing the correct map page to this function,
 * which already needs to be pinned and locked exclusively.
 *
 * This function doesn't do any I/O. Returns true if any bits have been
 * cleared and false otherwise.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn visibilitymap_clear(
    rel: Relation,
    heapBlk: BlockNumber,
    vmbuf: Buffer,
    flags: uint8,
) -> bool {
    pg_func!(visibilitymap_clear);
    let mapByte: c_int = HEAPBLK_TO_MAPBYTE(heapBlk) as c_int;
    let mapOffset: c_int = HEAPBLK_TO_OFFSET(heapBlk) as c_int;
    let mapBlock: BlockNumber = HEAPBLK_TO_MAPBLOCK(heapBlk) as BlockNumber;
    /* flags is promoted to int, shifted, and truncated to the uint8 */
    let mask: uint8 = ((flags as c_int) << mapOffset) as uint8;
    let page: Page;
    let map: *mut c_char;
    let mut cleared: bool = false;

    /* Must never clear all_visible bit while leaving all_frozen bit set */
    Assert!((flags as c_int & VISIBILITYMAP_VALID_BITS) != 0);
    Assert!(flags as c_int != VISIBILITYMAP_ALL_VISIBLE);

    #[cfg(TRACE_VISIBILITYMAP)]
    elog!(
        DEBUG1,
        "vm_clear %s %d",
        RelationGetRelationName(rel),
        heapBlk as c_int
    );
    #[cfg(not(TRACE_VISIBILITYMAP))]
    let _ = rel;

    if !BufferIsValid(vmbuf) || BufferGetBlockNumber(vmbuf) != mapBlock {
        elog!(ERROR, "wrong buffer passed to visibilitymap_clear");
    }

    Assert!(BufferIsLockedByMeInMode(vmbuf, BUFFER_LOCK_EXCLUSIVE));

    page = BufferGetPage(vmbuf);
    map = PageGetContents(page);

    /* map[mapByte] (a char) and mask are promoted to int */
    if (*map.offset(mapByte as isize) as c_int & mask as c_int) != 0 {
        *map.offset(mapByte as isize) =
            (*map.offset(mapByte as isize) as c_int & !(mask as c_int)) as c_char;

        MarkBufferDirty(vmbuf);
        cleared = true;
    }

    cleared
}

/*
 *	visibilitymap_pin - pin a map page for setting a bit
 *
 * Setting a bit in the visibility map is a two-phase operation. First, call
 * visibilitymap_pin, to pin the visibility map page containing the bit for
 * the heap page. Because that can require I/O to read the map page, you
 * shouldn't hold a lock on the heap page while doing that. Then, call
 * visibilitymap_set to actually set the bit.
 *
 * On entry, *vmbuf should be InvalidBuffer or a valid buffer returned by
 * an earlier call to visibilitymap_pin or visibilitymap_get_status on the same
 * relation. On return, *vmbuf is a valid buffer with the map page containing
 * the bit for heapBlk.
 *
 * If the page doesn't exist in the map file yet, it is extended.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn visibilitymap_pin(
    rel: Relation,
    heapBlk: BlockNumber,
    vmbuf: *mut Buffer,
) {
    let mapBlock: BlockNumber = HEAPBLK_TO_MAPBLOCK(heapBlk) as BlockNumber;

    /* Reuse the old pinned buffer if possible */
    if BufferIsValid(*vmbuf) {
        if BufferGetBlockNumber(*vmbuf) == mapBlock {
            return;
        }

        ReleaseBuffer(*vmbuf);
    }
    *vmbuf = vm_readbuf(rel, mapBlock, true);
}

/*
 *	visibilitymap_pin_ok - do we already have the correct page pinned?
 *
 * On entry, vmbuf should be InvalidBuffer or a valid buffer returned by
 * an earlier call to visibilitymap_pin or visibilitymap_get_status on the same
 * relation.  The return value indicates whether the buffer covers the
 * given heapBlk.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn visibilitymap_pin_ok(heapBlk: BlockNumber, vmbuf: Buffer) -> bool {
    let mapBlock: BlockNumber = HEAPBLK_TO_MAPBLOCK(heapBlk) as BlockNumber;

    BufferIsValid(vmbuf) && BufferGetBlockNumber(vmbuf) == mapBlock
}

/*
 * Set VM (visibility map) flags in the VM block in vmBuf.
 *
 * This function is intended for callers that log VM changes together
 * with the heap page modifications that rendered the page all-visible.
 *
 * vmBuf must be pinned and exclusively locked, and it must cover the VM bits
 * corresponding to heapBlk.
 *
 * In normal operation (not recovery), this must be called inside a critical
 * section that also applies the necessary heap page changes and, if
 * applicable, emits WAL.
 *
 * The caller is responsible for ensuring consistency between the heap page
 * and the VM page by holding a pin and exclusive lock on the buffer
 * containing heapBlk.
 *
 * rlocator is used only for debugging messages.
 *
 * Returns the state of the page's VM bits before setting flags.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn visibilitymap_set(
    heapBlk: BlockNumber,
    vmBuf: Buffer,
    flags: uint8,
    rlocator: RelFileLocator,
) -> uint8 {
    pg_func!(visibilitymap_set);
    let mapBlock: BlockNumber = HEAPBLK_TO_MAPBLOCK(heapBlk) as BlockNumber;
    let mapByte: uint32 = HEAPBLK_TO_MAPBYTE(heapBlk) as uint32;
    let mapOffset: uint8 = HEAPBLK_TO_OFFSET(heapBlk) as uint8;
    let page: Page;
    let map: *mut uint8;
    let status: uint8;

    #[cfg(TRACE_VISIBILITYMAP)]
    {
        /* the path lives until the message is made, as the C's temporary does */
        let path: RelPathStr = relpathbackend(rlocator, MyProcNumber, MAIN_FORKNUM);

        elog!(
            DEBUG1,
            "vm_set flags 0x%02X for %s %d",
            flags as c_uint,
            path.str_.as_ptr(),
            heapBlk as c_int
        );
    }
    #[cfg(not(TRACE_VISIBILITYMAP))]
    let _ = rlocator;

    /* Call in same critical section where WAL is emitted. */
    Assert!(InRecovery || read_volatile(&raw const CritSectionCount) > 0);

    /* Flags should be valid. Also never clear bits with this function */
    Assert!((flags as c_int & VISIBILITYMAP_VALID_BITS) == flags as c_int);

    /* Must never set all_frozen bit without also setting all_visible bit */
    Assert!(flags as c_int != VISIBILITYMAP_ALL_FROZEN);

    /* Check that we have the right VM page pinned */
    if !BufferIsValid(vmBuf) || BufferGetBlockNumber(vmBuf) != mapBlock {
        elog!(ERROR, "wrong VM buffer passed to visibilitymap_set");
    }

    Assert!(BufferIsLockedByMeInMode(vmBuf, BUFFER_LOCK_EXCLUSIVE));

    page = BufferGetPage(vmBuf);
    map = PageGetContents(page) as *mut uint8;

    /* the uint8s are promoted to int for the shift and the mask */
    status = (((*map.add(mapByte as usize) as c_int) >> mapOffset as c_int)
        & VISIBILITYMAP_VALID_BITS) as uint8;
    if flags != status {
        *map.add(mapByte as usize) = (*map.add(mapByte as usize) as c_int
            | ((flags as c_int) << mapOffset as c_int))
            as uint8;
        MarkBufferDirty(vmBuf);
    }

    status
}

/*
 *	visibilitymap_get_status - get status of bits
 *
 * Are all tuples on heapBlk visible to all or are marked frozen, according
 * to the visibility map?
 *
 * On entry, *vmbuf should be InvalidBuffer or a valid buffer returned by an
 * earlier call to visibilitymap_pin or visibilitymap_get_status on the same
 * relation. On return, *vmbuf is a valid buffer with the map page containing
 * the bit for heapBlk, or InvalidBuffer. The caller is responsible for
 * releasing *vmbuf after it's done testing and setting bits.
 *
 * NOTE: This function is typically called without a lock on the heap page,
 * so somebody else could change the bit just after we look at it.  In fact,
 * since we don't lock the visibility map page either, it's even possible that
 * someone else could have changed the bit just before we look at it, but yet
 * we might see the old value.  It is the caller's responsibility to deal with
 * all concurrency issues!
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn visibilitymap_get_status(
    rel: Relation,
    heapBlk: BlockNumber,
    vmbuf: *mut Buffer,
) -> uint8 {
    pg_func!(visibilitymap_get_status);
    let mapBlock: BlockNumber = HEAPBLK_TO_MAPBLOCK(heapBlk) as BlockNumber;
    let mapByte: uint32 = HEAPBLK_TO_MAPBYTE(heapBlk) as uint32;
    let mapOffset: uint8 = HEAPBLK_TO_OFFSET(heapBlk) as uint8;
    let map: *mut c_char;
    let result: uint8;

    #[cfg(TRACE_VISIBILITYMAP)]
    elog!(
        DEBUG1,
        "vm_get_status %s %d",
        RelationGetRelationName(rel),
        heapBlk as c_int
    );

    /* Reuse the old pinned buffer if possible */
    if BufferIsValid(*vmbuf) {
        if BufferGetBlockNumber(*vmbuf) != mapBlock {
            ReleaseBuffer(*vmbuf);
            *vmbuf = InvalidBuffer;
        }
    }

    if !BufferIsValid(*vmbuf) {
        *vmbuf = vm_readbuf(rel, mapBlock, false);
        if !BufferIsValid(*vmbuf) {
            return 0 as uint8;
        }
    }

    map = PageGetContents(BufferGetPage(*vmbuf));

    /*
     * A single byte read is atomic.  There could be memory-ordering effects
     * here, but for performance reasons we make it the caller's job to worry
     * about that.
     */
    /* map[mapByte] (a char) is promoted to int before the shift */
    result = (((*map.add(mapByte as usize) as c_int) >> mapOffset as c_int)
        & VISIBILITYMAP_VALID_BITS) as uint8;
    result
}

/*
 *	visibilitymap_count  - count number of bits set in visibility map
 *
 * Note: we ignore the possibility of race conditions when the table is being
 * extended concurrently with the call.  New pages added to the table aren't
 * going to be marked all-visible or all-frozen, so they won't affect the result.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn visibilitymap_count(
    rel: Relation,
    all_visible: *mut BlockNumber,
    all_frozen: *mut BlockNumber,
) {
    let mut mapBlock: BlockNumber;
    let mut nvisible: BlockNumber = 0;
    let mut nfrozen: BlockNumber = 0;

    /* all_visible must be specified */
    Assert!(!all_visible.is_null());

    mapBlock = 0;
    loop {
        let mapBuffer: Buffer;
        let map: *mut uint64;

        /*
         * Read till we fall off the end of the map.  We assume that any extra
         * bytes in the last page are zeroed, so we don't bother excluding
         * them from the count.
         */
        mapBuffer = vm_readbuf(rel, mapBlock, false);
        if !BufferIsValid(mapBuffer) {
            break;
        }

        /*
         * We choose not to lock the page, since the result is going to be
         * immediately stale anyway if anyone is concurrently setting or
         * clearing bits, and we only really need an approximate value.
         */
        map = PageGetContents(BufferGetPage(mapBuffer)) as *mut uint64;

        /*
         * nvisible (a BlockNumber) is converted to uint64 for the sum and the
         * sum back to BlockNumber; MAPSIZE is converted to int and the int
         * masks to uint8, as the parameters are typed.
         */
        nvisible = (nvisible as uint64).wrapping_add(pg_popcount_masked(
            map as *const c_char,
            MAPSIZE as c_int,
            VISIBLE_MASK8 as uint8,
        )) as BlockNumber;
        if !all_frozen.is_null() {
            nfrozen = (nfrozen as uint64).wrapping_add(pg_popcount_masked(
                map as *const c_char,
                MAPSIZE as c_int,
                FROZEN_MASK8 as uint8,
            )) as BlockNumber;
        }

        ReleaseBuffer(mapBuffer);
        mapBlock += 1;
    }

    *all_visible = nvisible;
    if !all_frozen.is_null() {
        *all_frozen = nfrozen;
    }
}

/*
 *	visibilitymap_prepare_truncate -
 *			prepare for truncation of the visibility map
 *
 * nheapblocks is the new size of the heap.
 *
 * Return the number of blocks of new visibility map.
 * If it's InvalidBlockNumber, there is nothing to truncate;
 * otherwise the caller is responsible for calling smgrtruncate()
 * to truncate the visibility map pages.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn visibilitymap_prepare_truncate(
    rel: Relation,
    nheapblocks: BlockNumber,
) -> BlockNumber {
    pg_func!(visibilitymap_prepare_truncate);
    let newnblocks: BlockNumber;

    /* last remaining block, byte, and bit */
    let truncBlock: BlockNumber = HEAPBLK_TO_MAPBLOCK(nheapblocks) as BlockNumber;
    let truncByte: uint32 = HEAPBLK_TO_MAPBYTE(nheapblocks) as uint32;
    let truncOffset: uint8 = HEAPBLK_TO_OFFSET(nheapblocks) as uint8;

    #[cfg(TRACE_VISIBILITYMAP)]
    elog!(
        DEBUG1,
        "vm_truncate %s %d",
        RelationGetRelationName(rel),
        nheapblocks as c_int
    );

    /*
     * If no visibility map has been created yet for this relation, there's
     * nothing to truncate.
     */
    if !smgrexists(RelationGetSmgr(rel), VISIBILITYMAP_FORKNUM) {
        return InvalidBlockNumber;
    }

    /*
     * Unless the new size is exactly at a visibility map page boundary, the
     * tail bits in the last remaining map page, representing truncated heap
     * blocks, need to be cleared. This is not only tidy, but also necessary
     * because we don't get a chance to clear the bits if the heap is extended
     * again.
     */
    if truncByte != 0 || truncOffset != 0 {
        let mapBuffer: Buffer;
        let page: Page;
        let map: *mut c_char;

        /* truncBlock is at most HEAPBLK_TO_MAPBLOCK(UINT32_MAX), 131,457 */
        newnblocks = truncBlock.wrapping_add(1);

        mapBuffer = vm_readbuf(rel, truncBlock, false);
        if !BufferIsValid(mapBuffer) {
            /* nothing to do, the file was already smaller */
            return InvalidBlockNumber;
        }

        page = BufferGetPage(mapBuffer);
        map = PageGetContents(page);

        LockBuffer(mapBuffer, BUFFER_LOCK_EXCLUSIVE);

        /* NO EREPORT(ERROR) from here till changes are logged */
        START_CRIT_SECTION();

        /* Clear out the unwanted bytes. */
        /* truncByte + 1 is a uint32, converted to size_t for the length */
        MemSet(
            map.add(truncByte.wrapping_add(1) as usize),
            0,
            MAPSIZE.wrapping_sub(truncByte.wrapping_add(1) as Size),
        );

        /*----
         * Mask out the unwanted bits of the last remaining byte.
         *
         * ((1 << 0) - 1) = 00000000
         * ((1 << 1) - 1) = 00000001
         * ...
         * ((1 << 6) - 1) = 00111111
         * ((1 << 7) - 1) = 01111111
         *----
         */
        /* computed in int, truncated to the char */
        *map.add(truncByte as usize) =
            (*map.add(truncByte as usize) as c_int & ((1 << truncOffset as c_int) - 1)) as c_char;

        /*
         * Truncation of a relation is WAL-logged at a higher-level, and we
         * will be called at WAL replay. But if checksums are enabled, we need
         * to still write a WAL record to protect against a torn page, if the
         * page is flushed to disk before the truncation WAL record. We cannot
         * use MarkBufferDirtyHint here, because that will not dirty the page
         * during recovery.
         */
        MarkBufferDirty(mapBuffer);
        if !InRecovery && RelationNeedsWAL(rel) && XLogHintBitIsNeeded() {
            log_newpage_buffer(mapBuffer, false);
        }

        END_CRIT_SECTION();

        UnlockReleaseBuffer(mapBuffer);
    } else {
        newnblocks = truncBlock;
    }

    if smgrnblocks(RelationGetSmgr(rel), VISIBILITYMAP_FORKNUM) <= newnblocks {
        /* nothing to do, the file was already smaller than requested size */
        return InvalidBlockNumber;
    }

    newnblocks
}

/*
 *	visibilitymap_truncation_length -
 *			compute truncation length for visibility map
 *
 * Given a proposed truncation length for the main fork, compute the
 * correct truncation length for the visibility map. Should return the
 * same answer as visibilitymap_prepare_truncate(), but without modifying
 * anything.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn visibilitymap_truncation_length(nheapblocks: BlockNumber) -> BlockNumber {
    HEAPBLK_TO_MAPBLOCK_LIMIT(nheapblocks) as BlockNumber
}

/*
 * Read a visibility map page.
 *
 * If the page doesn't exist, InvalidBuffer is returned, or if 'extend' is
 * true, the visibility map file is extended.
 */
unsafe fn vm_readbuf(rel: Relation, blkno: BlockNumber, extend: bool) -> Buffer {
    let buf: Buffer;
    let reln: SMgrRelation;

    /*
     * Caution: re-using this smgr pointer could fail if the relcache entry
     * gets closed.  It's safe as long as we only do smgr-level operations
     * between here and the last use of the pointer.
     */
    reln = RelationGetSmgr(rel);

    /*
     * If we haven't cached the size of the visibility map fork yet, check it
     * first.
     */
    if (*reln).smgr_cached_nblocks[VISIBILITYMAP_FORKNUM as usize] == InvalidBlockNumber {
        if smgrexists(reln, VISIBILITYMAP_FORKNUM) {
            smgrnblocks(reln, VISIBILITYMAP_FORKNUM);
        } else {
            (*reln).smgr_cached_nblocks[VISIBILITYMAP_FORKNUM as usize] = 0;
        }
    }

    /*
     * For reading we use ZERO_ON_ERROR mode, and initialize the page if
     * necessary. It's always safe to clear bits, so it's better to clear
     * corrupt pages than error out.
     *
     * We use the same path below to initialize pages when extending the
     * relation, as a concurrent extension can end up with vm_extend()
     * returning an already-initialized page.
     */
    if blkno >= (*reln).smgr_cached_nblocks[VISIBILITYMAP_FORKNUM as usize] {
        if extend {
            /* blkno is a map block, at most 131,457 */
            buf = vm_extend(rel, blkno.wrapping_add(1));
        } else {
            return InvalidBuffer;
        }
    } else {
        buf = ReadBufferExtended(
            rel,
            VISIBILITYMAP_FORKNUM,
            blkno,
            RBM_ZERO_ON_ERROR,
            null_mut(),
        );
    }

    /*
     * Initializing the page when needed is trickier than it looks, because of
     * the possibility of multiple backends doing this concurrently, and our
     * desire to not uselessly take the buffer lock in the normal path where
     * the page is OK.  We must take the lock to initialize the page, so
     * recheck page newness after we have the lock, in case someone else
     * already did it.  Also, because we initially check PageIsNew with no
     * lock, it's possible to fall through and return the buffer while someone
     * else is still initializing the page (i.e., we might see pd_upper as set
     * but other page header fields are still zeroes).  This is harmless for
     * callers that will take a buffer lock themselves, but some callers
     * inspect the page without any lock at all.  The latter is OK only so
     * long as it doesn't depend on the page header having correct contents.
     * Current usage is safe because PageGetContents() does not require that.
     */
    if PageIsNew(BufferGetPage(buf)) {
        LockBuffer(buf, BUFFER_LOCK_EXCLUSIVE);
        if PageIsNew(BufferGetPage(buf)) {
            PageInit(BufferGetPage(buf), BLCKSZ as Size, 0);
        }
        LockBuffer(buf, BUFFER_LOCK_UNLOCK);
    }
    buf
}

/*
 * Ensure that the visibility map fork is at least vm_nblocks long, extending
 * it if necessary with zeroed pages.
 */
unsafe fn vm_extend(rel: Relation, vm_nblocks: BlockNumber) -> Buffer {
    let buf: Buffer;

    /* the enum constants are OR-ed in int and converted to the uint32 flags */
    buf = ExtendBufferedRelTo(
        BMR_REL(rel),
        VISIBILITYMAP_FORKNUM,
        null_mut(),
        (EB_CREATE_FORK_IF_NEEDED | EB_CLEAR_SIZE_CACHE) as uint32,
        vm_nblocks,
        RBM_ZERO_ON_ERROR,
    );

    /*
     * Send a shared-inval message to force other backends to close any smgr
     * references they may have for this rel, which we are about to change.
     * This is a useful optimization because it means that backends don't have
     * to keep checking for creation or extension of the file, which happens
     * infrequently.
     */
    CacheInvalidateSmgr((*RelationGetSmgr(rel)).smgr_rlocator);

    buf
}
