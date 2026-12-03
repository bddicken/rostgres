/*-------------------------------------------------------------------------
 *
 * gistbuildbuffers.rs
 *	  node buffer management functions for GiST buffering build algorithm.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/access/gist/gistbuildbuffers.rs
 *
 * Ported from gistbuildbuffers.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::{MaybeUninit, offset_of, size_of, zeroed};
use core::ptr::null_mut;

use pg_sys::libc::memcpy;
use pg_sys::*;

pg_check_decl!(gistInitBuildBuffers(_, _, _));
pg_check_decl!(gistGetNodeBuffer(_, _, _, _));
pg_check_decl!(gistPushItupToNodeBuffer(_, _, _));
pg_check_decl!(gistPopItupFromNodeBuffer(_, _, _));
pg_check_decl!(gistFreeBuildBuffers(_));
pg_check_decl!(gistRelocateBuildBuffersOnSplit(_, _, _, _, _, _));
pg_check_decl!(gistUnloadNodeBuffers(_));

/*
 * Initialize GiST build buffers.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gistInitBuildBuffers(
    pagesPerBuffer: c_int,
    levelStep: c_int,
    maxLevel: c_int,
) -> *mut GISTBuildBuffers {
    let gfbb: *mut GISTBuildBuffers;
    let mut hashCtl: HASHCTL = zeroed(); /* uninitialized in the C */

    gfbb = palloc_object::<GISTBuildBuffers>();
    (*gfbb).pagesPerBuffer = pagesPerBuffer;
    (*gfbb).levelStep = levelStep;

    /*
     * Create a temporary file to hold buffer pages that are swapped out of
     * memory.
     */
    (*gfbb).pfile = BufFileCreateTemp(false);
    (*gfbb).nFileBlocks = 0;

    /* Initialize free page management. */
    (*gfbb).nFreeBlocks = 0;
    (*gfbb).freeBlocksLen = 32;
    (*gfbb).freeBlocks = palloc_array::<c_long>((*gfbb).freeBlocksLen as Size);

    /*
     * Current memory context will be used for all in-memory data structures
     * of buffers which are persistent during buffering build.
     */
    (*gfbb).context = CurrentMemoryContext;

    /*
     * nodeBuffersTab hash is association between index blocks and it's
     * buffers.
     */
    hashCtl.keysize = size_of::<BlockNumber>();
    hashCtl.entrysize = size_of::<GISTNodeBuffer>();
    hashCtl.hcxt = CurrentMemoryContext;
    (*gfbb).nodeBuffersTab = hash_create(
        c"gistbuildbuffers".as_ptr(),
        1024,
        &raw mut hashCtl,
        HASH_ELEM | HASH_BLOBS | HASH_CONTEXT,
    );

    (*gfbb).bufferEmptyingQueue = NIL;

    /*
     * Per-level node buffers lists for final buffers emptying process. Node
     * buffers are inserted here when they are created.
     */
    (*gfbb).buffersOnLevelsLen = 1;
    (*gfbb).buffersOnLevels = palloc_array::<*mut List>((*gfbb).buffersOnLevelsLen as Size);
    *(*gfbb).buffersOnLevels.offset(0) = NIL;

    /*
     * Block numbers of node buffers which last pages are currently loaded
     * into main memory.
     */
    (*gfbb).loadedBuffersLen = 32;
    (*gfbb).loadedBuffers = palloc_array::<*mut GISTNodeBuffer>((*gfbb).loadedBuffersLen as Size);
    (*gfbb).loadedBuffersCount = 0;

    (*gfbb).rootlevel = maxLevel;

    gfbb
}

/*
 * Returns a node buffer for given block. The buffer is created if it
 * doesn't exist yet.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn gistGetNodeBuffer(
    gfbb: *mut GISTBuildBuffers,
    giststate: *mut GISTSTATE,
    mut nodeBlocknum: BlockNumber,
    level: c_int,
) -> *mut GISTNodeBuffer {
    let nodeBuffer: *mut GISTNodeBuffer;
    let mut found: bool = false; /* uninitialized in the C */

    /* Find node buffer in hash table */
    nodeBuffer = hash_search(
        (*gfbb).nodeBuffersTab,
        (&raw mut nodeBlocknum).cast(),
        HASH_ENTER,
        &raw mut found,
    ) as *mut GISTNodeBuffer;
    if !found {
        /*
         * Node buffer wasn't found. Initialize the new buffer as empty.
         */
        let oldcxt: MemoryContext = MemoryContextSwitchTo((*gfbb).context);

        /* nodeBuffer->nodeBlocknum is the hash key and was filled in already */
        (*nodeBuffer).blocksCount = 0;
        (*nodeBuffer).pageBlocknum = InvalidBlockNumber;
        (*nodeBuffer).pageBuffer = null_mut();
        (*nodeBuffer).queuedForEmptying = false;
        (*nodeBuffer).isTemp = false;
        (*nodeBuffer).level = level;

        /*
         * Add this buffer to the list of buffers on this level. Enlarge
         * buffersOnLevels array if needed.
         */
        if level >= (*gfbb).buffersOnLevelsLen {
            let mut i: c_int;

            (*gfbb).buffersOnLevels = repalloc(
                (*gfbb).buffersOnLevels.cast(),
                ((level + 1) as usize).wrapping_mul(size_of::<*mut List>()),
            ) as *mut *mut List;

            /* initialize the enlarged portion */
            i = (*gfbb).buffersOnLevelsLen;
            while i <= level {
                *(*gfbb).buffersOnLevels.offset(i as isize) = NIL;
                i += 1;
            }
            (*gfbb).buffersOnLevelsLen = level + 1;
        }

        /*
         * Prepend the new buffer to the list of buffers on this level. It's
         * not arbitrary that the new buffer is put to the beginning of the
         * list: in the final emptying phase we loop through all buffers at
         * each level, and flush them. If a page is split during the emptying,
         * it's more efficient to flush the new split pages first, before
         * moving on to pre-existing pages on the level. The buffers just
         * created during the page split are likely still in cache, so
         * flushing them immediately is more efficient than putting them to
         * the end of the queue.
         */
        *(*gfbb).buffersOnLevels.offset(level as isize) = lcons(
            nodeBuffer.cast(),
            *(*gfbb).buffersOnLevels.offset(level as isize),
        );

        MemoryContextSwitchTo(oldcxt);
    }

    nodeBuffer
}

/*
 * Allocate memory for a buffer page.
 */
unsafe fn gistAllocateNewPageBuffer(gfbb: *mut GISTBuildBuffers) -> *mut GISTNodeBufferPage {
    let pageBuffer: *mut GISTNodeBufferPage;

    pageBuffer = MemoryContextAllocZero((*gfbb).context, BLCKSZ as Size) as *mut GISTNodeBufferPage;
    (*pageBuffer).prev = InvalidBlockNumber;

    /* Set page free space */
    *PAGE_FREE_SPACE(pageBuffer) = (BLCKSZ as usize - BUFFER_PAGE_DATA_OFFSET) as uint32;
    pageBuffer
}

/*
 * Add specified buffer into loadedBuffers array.
 */
unsafe fn gistAddLoadedBuffer(gfbb: *mut GISTBuildBuffers, nodeBuffer: *mut GISTNodeBuffer) {
    /* Never add a temporary buffer to the array */
    if (*nodeBuffer).isTemp {
        return;
    }

    /* Enlarge the array if needed */
    if (*gfbb).loadedBuffersCount >= (*gfbb).loadedBuffersLen {
        (*gfbb).loadedBuffersLen = (*gfbb).loadedBuffersLen.wrapping_mul(2);
        (*gfbb).loadedBuffers = repalloc(
            (*gfbb).loadedBuffers.cast(),
            ((*gfbb).loadedBuffersLen as usize).wrapping_mul(size_of::<*mut GISTNodeBuffer>()),
        ) as *mut *mut GISTNodeBuffer;
    }

    *(*gfbb)
        .loadedBuffers
        .offset((*gfbb).loadedBuffersCount as isize) = nodeBuffer;
    (*gfbb).loadedBuffersCount += 1;
}

/*
 * Load last page of node buffer into main memory.
 */
unsafe fn gistLoadNodeBuffer(gfbb: *mut GISTBuildBuffers, nodeBuffer: *mut GISTNodeBuffer) {
    /* Check if we really should load something */
    if (*nodeBuffer).pageBuffer.is_null() && (*nodeBuffer).blocksCount > 0 {
        /* Allocate memory for page */
        (*nodeBuffer).pageBuffer = gistAllocateNewPageBuffer(gfbb);

        /* Read block from temporary file */
        ReadTempFileBlock(
            (*gfbb).pfile,
            (*nodeBuffer).pageBlocknum as c_long,
            (*nodeBuffer).pageBuffer.cast(),
        );

        /* Mark file block as free */
        gistBuffersReleaseBlock(gfbb, (*nodeBuffer).pageBlocknum as c_long);

        /* Mark node buffer as loaded */
        gistAddLoadedBuffer(gfbb, nodeBuffer);
        (*nodeBuffer).pageBlocknum = InvalidBlockNumber;
    }
}

/*
 * Write last page of node buffer to the disk.
 */
unsafe fn gistUnloadNodeBuffer(gfbb: *mut GISTBuildBuffers, nodeBuffer: *mut GISTNodeBuffer) {
    /* Check if we have something to write */
    if !(*nodeBuffer).pageBuffer.is_null() {
        let blkno: BlockNumber;

        /* Get free file block */
        blkno = gistBuffersGetFreeBlock(gfbb) as BlockNumber;

        /* Write block to the temporary file */
        WriteTempFileBlock(
            (*gfbb).pfile,
            blkno as c_long,
            (*nodeBuffer).pageBuffer.cast(),
        );

        /* Free memory of that page */
        pfree((*nodeBuffer).pageBuffer.cast());
        (*nodeBuffer).pageBuffer = null_mut();

        /* Save block number */
        (*nodeBuffer).pageBlocknum = blkno;
    }
}

/*
 * Write last pages of all node buffers to the disk.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gistUnloadNodeBuffers(gfbb: *mut GISTBuildBuffers) {
    let mut i: c_int;

    /* Unload all the buffers that have a page loaded in memory. */
    i = 0;
    while i < (*gfbb).loadedBuffersCount {
        gistUnloadNodeBuffer(gfbb, *(*gfbb).loadedBuffers.offset(i as isize));
        i += 1;
    }

    /* Now there are no node buffers with loaded last page */
    (*gfbb).loadedBuffersCount = 0;
}

/*
 * Add index tuple to buffer page.
 */
unsafe fn gistPlaceItupToPage(pageBuffer: *mut GISTNodeBufferPage, itup: IndexTuple) {
    let itupsz: Size = IndexTupleSize(itup);
    let ptr: *mut c_char;

    /* There should be enough of space. */
    Assert!(*PAGE_FREE_SPACE(pageBuffer) as usize >= MAXALIGN(itupsz));

    /* Reduce free space value of page to reserve a spot for the tuple. */
    *PAGE_FREE_SPACE(pageBuffer) =
        (*PAGE_FREE_SPACE(pageBuffer) as usize).wrapping_sub(MAXALIGN(itupsz)) as uint32;

    /* Get pointer to the spot we reserved (ie. end of free space). */
    ptr = (pageBuffer as *mut c_char)
        .add(BUFFER_PAGE_DATA_OFFSET)
        .add(*PAGE_FREE_SPACE(pageBuffer) as usize);

    /* Copy the index tuple there. */
    memcpy(ptr.cast(), itup.cast(), itupsz);
}

/*
 * Get last item from buffer page and remove it from page.
 */
unsafe fn gistGetItupFromPage(pageBuffer: *mut GISTNodeBufferPage, itup: *mut IndexTuple) {
    let ptr: IndexTuple;
    let itupsz: Size;

    Assert!(!PAGE_IS_EMPTY(pageBuffer)); /* Page shouldn't be empty */

    /* Get pointer to last index tuple */
    ptr = (pageBuffer as *mut c_char)
        .add(BUFFER_PAGE_DATA_OFFSET)
        .add(*PAGE_FREE_SPACE(pageBuffer) as usize) as IndexTuple;
    itupsz = IndexTupleSize(ptr);

    /* Make a copy of the tuple */
    *itup = palloc(itupsz) as IndexTuple;
    memcpy((*itup).cast(), ptr.cast(), itupsz);

    /* Mark the space used by the tuple as free */
    *PAGE_FREE_SPACE(pageBuffer) =
        (*PAGE_FREE_SPACE(pageBuffer) as usize).wrapping_add(MAXALIGN(itupsz)) as uint32;
}

/*
 * Push an index tuple to node buffer.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gistPushItupToNodeBuffer(
    gfbb: *mut GISTBuildBuffers,
    nodeBuffer: *mut GISTNodeBuffer,
    itup: IndexTuple,
) {
    /*
     * Most part of memory operations will be in buffering build persistent
     * context. So, let's switch to it.
     */
    let oldcxt: MemoryContext = MemoryContextSwitchTo((*gfbb).context);

    /*
     * If the buffer is currently empty, create the first page.
     */
    if (*nodeBuffer).blocksCount == 0 {
        (*nodeBuffer).pageBuffer = gistAllocateNewPageBuffer(gfbb);
        (*nodeBuffer).blocksCount = 1;
        gistAddLoadedBuffer(gfbb, nodeBuffer);
    }

    /* Load last page of node buffer if it wasn't in memory already */
    if (*nodeBuffer).pageBuffer.is_null() {
        gistLoadNodeBuffer(gfbb, nodeBuffer);
    }

    /*
     * Check if there is enough space on the last page for the tuple.
     */
    if PAGE_NO_SPACE((*nodeBuffer).pageBuffer, itup) {
        /*
         * Nope. Swap previous block to disk and allocate a new one.
         */
        let blkno: BlockNumber;

        /* Write filled page to the disk */
        blkno = gistBuffersGetFreeBlock(gfbb) as BlockNumber;
        WriteTempFileBlock(
            (*gfbb).pfile,
            blkno as c_long,
            (*nodeBuffer).pageBuffer.cast(),
        );

        /*
         * Reset the in-memory page as empty, and link the previous block to
         * the new page by storing its block number in the prev-link.
         */
        *PAGE_FREE_SPACE((*nodeBuffer).pageBuffer) =
            (BLCKSZ as usize - MAXALIGN(offset_of!(GISTNodeBufferPage, tupledata))) as uint32;
        (*(*nodeBuffer).pageBuffer).prev = blkno;

        /* We've just added one more page */
        (*nodeBuffer).blocksCount = (*nodeBuffer).blocksCount.wrapping_add(1);
    }

    gistPlaceItupToPage((*nodeBuffer).pageBuffer, itup);

    /*
     * If the buffer just overflowed, add it to the emptying queue.
     */
    if BUFFER_HALF_FILLED(nodeBuffer, gfbb) && !(*nodeBuffer).queuedForEmptying {
        (*gfbb).bufferEmptyingQueue = lcons(nodeBuffer.cast(), (*gfbb).bufferEmptyingQueue);
        (*nodeBuffer).queuedForEmptying = true;
    }

    /* Restore memory context */
    MemoryContextSwitchTo(oldcxt);
}

/*
 * Removes one index tuple from node buffer. Returns true if success and false
 * if node buffer is empty.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gistPopItupFromNodeBuffer(
    gfbb: *mut GISTBuildBuffers,
    nodeBuffer: *mut GISTNodeBuffer,
    itup: *mut IndexTuple,
) -> bool {
    /*
     * If node buffer is empty then return false.
     */
    if (*nodeBuffer).blocksCount <= 0 {
        return false;
    }

    /* Load last page of node buffer if needed */
    if (*nodeBuffer).pageBuffer.is_null() {
        gistLoadNodeBuffer(gfbb, nodeBuffer);
    }

    /*
     * Get index tuple from last non-empty page.
     */
    gistGetItupFromPage((*nodeBuffer).pageBuffer, itup);

    /*
     * If we just removed the last tuple from the page, fetch previous page on
     * this node buffer (if any).
     */
    if PAGE_IS_EMPTY((*nodeBuffer).pageBuffer) {
        let prevblkno: BlockNumber;

        /*
         * blocksCount includes the page in pageBuffer, so decrease it now.
         */
        (*nodeBuffer).blocksCount -= 1;

        /*
         * If there's more pages, fetch previous one.
         */
        prevblkno = (*(*nodeBuffer).pageBuffer).prev;
        if prevblkno != InvalidBlockNumber {
            /* There is a previous page. Fetch it. */
            Assert!((*nodeBuffer).blocksCount > 0);
            ReadTempFileBlock(
                (*gfbb).pfile,
                prevblkno as c_long,
                (*nodeBuffer).pageBuffer.cast(),
            );

            /*
             * Now that we've read the block in memory, we can release its
             * on-disk block for reuse.
             */
            gistBuffersReleaseBlock(gfbb, prevblkno as c_long);
        } else {
            /* No more pages. Free memory. */
            Assert!((*nodeBuffer).blocksCount == 0);
            pfree((*nodeBuffer).pageBuffer.cast());
            (*nodeBuffer).pageBuffer = null_mut();
        }
    }
    true
}

/*
 * Select a currently unused block for writing to.
 */
unsafe fn gistBuffersGetFreeBlock(gfbb: *mut GISTBuildBuffers) -> c_long {
    /*
     * If there are multiple free blocks, we select the one appearing last in
     * freeBlocks[].  If there are none, assign the next block at the end of
     * the file (causing the file to be extended).
     */
    if (*gfbb).nFreeBlocks > 0 {
        (*gfbb).nFreeBlocks -= 1;
        *(*gfbb).freeBlocks.offset((*gfbb).nFreeBlocks as isize)
    } else {
        let blk: c_long = (*gfbb).nFileBlocks; /* gfbb->nFileBlocks++ */
        (*gfbb).nFileBlocks = (*gfbb).nFileBlocks.wrapping_add(1);
        blk
    }
}

/*
 * Return a block# to the freelist.
 */
unsafe fn gistBuffersReleaseBlock(gfbb: *mut GISTBuildBuffers, blocknum: c_long) {
    let ndx: c_int;

    /* Enlarge freeBlocks array if full. */
    if (*gfbb).nFreeBlocks >= (*gfbb).freeBlocksLen {
        (*gfbb).freeBlocksLen = (*gfbb).freeBlocksLen.wrapping_mul(2);
        (*gfbb).freeBlocks = repalloc(
            (*gfbb).freeBlocks.cast(),
            ((*gfbb).freeBlocksLen as usize).wrapping_mul(size_of::<c_long>()),
        ) as *mut c_long;
    }

    /* Add blocknum to array */
    ndx = (*gfbb).nFreeBlocks;
    (*gfbb).nFreeBlocks += 1;
    *(*gfbb).freeBlocks.offset(ndx as isize) = blocknum;
}

/*
 * Free buffering build data structure.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gistFreeBuildBuffers(gfbb: *mut GISTBuildBuffers) {
    /* Close buffers file. */
    BufFileClose((*gfbb).pfile);

    /* All other things will be freed on memory context release */
}

/*
 * Data structure representing information about node buffer for index tuples
 * relocation from split node buffer.
 */
#[repr(C)]
struct RelocationBufferInfo {
    entry: [GISTENTRY; INDEX_MAX_KEYS as usize],
    isnull: [bool; INDEX_MAX_KEYS as usize],
    splitinfo: *mut GISTPageSplitInfo,
    nodeBuffer: *mut GISTNodeBuffer,
}

/* sizeof and offsetof as the C compiler gives them (arm64 and x86-64) */
const _: () = {
    assert!(size_of::<RelocationBufferInfo>() == 1072);
    assert!(offset_of!(RelocationBufferInfo, entry) == 0);
    assert!(offset_of!(RelocationBufferInfo, isnull) == 1024);
    assert!(offset_of!(RelocationBufferInfo, splitinfo) == 1056);
    assert!(offset_of!(RelocationBufferInfo, nodeBuffer) == 1064);
};

/*
 * At page split, distribute tuples from the buffer of the split page to
 * new buffers for the created page halves. This also adjusts the downlinks
 * in 'splitinfo' to include the tuples in the buffers.
 */
#[unsafe(no_mangle)]
#[allow(unused_assignments)] /* the C's initializers and stores */
pub unsafe extern "C" fn gistRelocateBuildBuffersOnSplit(
    gfbb: *mut GISTBuildBuffers,
    giststate: *mut GISTSTATE,
    r: Relation,
    level: c_int,
    buffer: Buffer,
    splitinfo: *mut List,
) {
    let relocationBuffersInfos: *mut RelocationBufferInfo;
    let mut found: bool = false; /* uninitialized in the C */
    let nodeBuffer: *mut GISTNodeBuffer;
    let mut blocknum: BlockNumber;
    let mut itup: IndexTuple = null_mut(); /* uninitialized in the C */
    let mut splitPagesCount: c_int = 0;
    let mut entry: MaybeUninit<[GISTENTRY; INDEX_MAX_KEYS as usize]> = MaybeUninit::uninit();
    let mut isnull: MaybeUninit<[bool; INDEX_MAX_KEYS as usize]> = MaybeUninit::uninit();
    let mut oldBuf: GISTNodeBuffer = zeroed(); /* uninitialized in the C */
    let mut lc: *mut ListCell;

    /* If the split page doesn't have buffers, we have nothing to do. */
    if !LEVEL_HAS_BUFFERS(level, gfbb) {
        return;
    }

    /*
     * Get the node buffer of the split page.
     */
    blocknum = BufferGetBlockNumber(buffer);
    nodeBuffer = hash_search(
        (*gfbb).nodeBuffersTab,
        (&raw mut blocknum).cast(),
        HASH_FIND,
        &raw mut found,
    ) as *mut GISTNodeBuffer;
    if !found {
        /* The page has no buffer, so we have nothing to do. */
        return;
    }

    /*
     * Make a copy of the old buffer, as we're going reuse it as the buffer
     * for the new left page, which is on the same block as the old page.
     * That's not true for the root page, but that's fine because we never
     * have a buffer on the root page anyway. The original algorithm as
     * described by Arge et al did, but it's of no use, as you might as well
     * read the tuples straight from the heap instead of the root buffer.
     */
    Assert!(blocknum != GIST_ROOT_BLKNO as BlockNumber);
    memcpy(
        (&raw mut oldBuf).cast(),
        nodeBuffer.cast(),
        size_of::<GISTNodeBuffer>(),
    );
    oldBuf.isTemp = true;

    /* Reset the old buffer, used for the new left page from now on */
    (*nodeBuffer).blocksCount = 0;
    (*nodeBuffer).pageBuffer = null_mut();
    (*nodeBuffer).pageBlocknum = InvalidBlockNumber;

    /*
     * Allocate memory for information about relocation buffers.
     */
    splitPagesCount = list_length(splitinfo);
    relocationBuffersInfos = palloc_array::<RelocationBufferInfo>(splitPagesCount as Size);

    /*
     * Fill relocation buffers information for node buffers of pages produced
     * by split.
     */
    foreach!(lc, splitinfo, lc__state, {
        let si: *mut GISTPageSplitInfo = *lfirst(lc) as *mut GISTPageSplitInfo;
        let newNodeBuffer: *mut GISTNodeBuffer;
        let i: c_int = foreach_current_index!(lc__state);

        /* Decompress parent index tuple of node buffer page. */
        gistDeCompressAtt(
            giststate,
            r,
            (*si).downlink,
            null_mut(),
            0 as OffsetNumber,
            (&raw mut (*relocationBuffersInfos.offset(i as isize)).entry).cast::<GISTENTRY>(),
            (&raw mut (*relocationBuffersInfos.offset(i as isize)).isnull).cast::<bool>(),
        );

        /*
         * Create a node buffer for the page. The leftmost half is on the same
         * block as the old page before split, so for the leftmost half this
         * will return the original buffer. The tuples on the original buffer
         * were relinked to the temporary buffer, so the original one is now
         * empty.
         */
        newNodeBuffer = gistGetNodeBuffer(gfbb, giststate, BufferGetBlockNumber((*si).buf), level);

        (*relocationBuffersInfos.offset(i as isize)).nodeBuffer = newNodeBuffer;
        (*relocationBuffersInfos.offset(i as isize)).splitinfo = si;
    });

    /*
     * Loop through all index tuples in the buffer of the page being split,
     * moving them to buffers for the new pages.  We try to move each tuple to
     * the page that will result in the lowest penalty for the leading column
     * or, in the case of a tie, the lowest penalty for the earliest column
     * that is not tied.
     *
     * The page searching logic is very similar to gistchoose().
     */
    while gistPopItupFromNodeBuffer(gfbb, &raw mut oldBuf, &raw mut itup) {
        let mut best_penalty: [f32; INDEX_MAX_KEYS as usize] = [0.0; INDEX_MAX_KEYS as usize]; /* uninitialized in the C */
        let mut i: c_int;
        let mut which: c_int;
        let newtup: IndexTuple;
        let targetBufferInfo: *mut RelocationBufferInfo;

        gistDeCompressAtt(
            giststate,
            r,
            itup,
            null_mut(),
            0 as OffsetNumber,
            entry.as_mut_ptr().cast::<GISTENTRY>(),
            isnull.as_mut_ptr().cast::<bool>(),
        );

        /* default to using first page (shouldn't matter) */
        which = 0;

        /*
         * best_penalty[j] is the best penalty we have seen so far for column
         * j, or -1 when we haven't yet examined column j.  Array entries to
         * the right of the first -1 are undefined.
         */
        *best_penalty.as_mut_ptr() = -1.0;

        /*
         * Loop over possible target pages, looking for one to move this tuple
         * to.
         */
        i = 0;
        while i < splitPagesCount {
            let splitPageInfo: *mut RelocationBufferInfo =
                relocationBuffersInfos.offset(i as isize);
            let mut zero_penalty: bool;
            let mut j: c_int;

            zero_penalty = true;

            /* Loop over index attributes. */
            j = 0;
            while j < IndexRelationGetNumberOfKeyAttributes(r) as c_int {
                let usize: f32;

                /* Compute penalty for this column. */
                usize = gistpenalty(
                    giststate,
                    j,
                    (&raw mut (*splitPageInfo).entry)
                        .cast::<GISTENTRY>()
                        .offset(j as isize),
                    *(&raw mut (*splitPageInfo).isnull)
                        .cast::<bool>()
                        .offset(j as isize),
                    entry.as_mut_ptr().cast::<GISTENTRY>().offset(j as isize),
                    *isnull.as_mut_ptr().cast::<bool>().offset(j as isize),
                );
                if usize > 0.0 {
                    zero_penalty = false;
                }

                if *best_penalty.as_mut_ptr().offset(j as isize) < 0.0
                    || usize < *best_penalty.as_mut_ptr().offset(j as isize)
                {
                    /*
                     * New best penalty for column.  Tentatively select this
                     * page as the target, and record the best penalty.  Then
                     * reset the next column's penalty to "unknown" (and
                     * indirectly, the same for all the ones to its right).
                     * This will force us to adopt this page's penalty values
                     * as the best for all the remaining columns during
                     * subsequent loop iterations.
                     */
                    which = i;
                    *best_penalty.as_mut_ptr().offset(j as isize) = usize;

                    if j < IndexRelationGetNumberOfKeyAttributes(r) as c_int - 1 {
                        *best_penalty.as_mut_ptr().offset((j + 1) as isize) = -1.0;
                    }
                } else if *best_penalty.as_mut_ptr().offset(j as isize) == usize {
                    /*
                     * The current page is exactly as good for this column as
                     * the best page seen so far.  The next iteration of this
                     * loop will compare the next column.
                     */
                } else {
                    /*
                     * The current page is worse for this column than the best
                     * page seen so far.  Skip the remaining columns and move
                     * on to the next page, if any.
                     */
                    zero_penalty = false; /* so outer loop won't exit */
                    break;
                }
                j += 1;
            }

            /*
             * If we find a page with zero penalty for all columns, there's no
             * need to examine remaining pages; just break out of the loop and
             * return it.
             */
            if zero_penalty {
                break;
            }
            i += 1;
        }

        /* OK, "which" is the page index to push the tuple to */
        targetBufferInfo = relocationBuffersInfos.offset(which as isize);

        /* Push item to selected node buffer */
        gistPushItupToNodeBuffer(gfbb, (*targetBufferInfo).nodeBuffer, itup);

        /* Adjust the downlink for this page, if needed. */
        newtup = gistgetadjusted(
            r,
            (*(*targetBufferInfo).splitinfo).downlink,
            itup,
            giststate,
        );
        if !newtup.is_null() {
            gistDeCompressAtt(
                giststate,
                r,
                newtup,
                null_mut(),
                0 as OffsetNumber,
                (&raw mut (*targetBufferInfo).entry).cast::<GISTENTRY>(),
                (&raw mut (*targetBufferInfo).isnull).cast::<bool>(),
            );

            (*(*targetBufferInfo).splitinfo).downlink = newtup;
        }
    }

    pfree(relocationBuffersInfos.cast());
}

/*
 * Wrappers around BufFile operations. The main difference is that these
 * wrappers report errors with ereport(), so that the callers don't need
 * to check the return code.
 */

unsafe fn ReadTempFileBlock(file: *mut BufFile, blknum: c_long, ptr: *mut c_void) {
    pg_func!(ReadTempFileBlock);
    if BufFileSeekBlock(file, blknum as int64) != 0 {
        elog!(
            ERROR,
            "could not seek to block %ld in temporary file",
            blknum
        );
    }
    BufFileReadExact(file, ptr, BLCKSZ as usize);
}

unsafe fn WriteTempFileBlock(file: *mut BufFile, blknum: c_long, ptr: *const c_void) {
    pg_func!(WriteTempFileBlock);
    if BufFileSeekBlock(file, blknum as int64) != 0 {
        elog!(
            ERROR,
            "could not seek to block %ld in temporary file",
            blknum
        );
    }
    BufFileWrite(file, ptr, BLCKSZ as usize);
}
