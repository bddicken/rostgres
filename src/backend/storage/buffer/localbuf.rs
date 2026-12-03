/*-------------------------------------------------------------------------
 *
 * localbuf.rs
 *	  local buffer manager. Fast buffer manager for temporary tables,
 *	  which never need to be WAL-logged or checkpointed, etc.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994-5, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/storage/buffer/localbuf.rs
 *
 * Ported from localbuf.c.
 *
 *-------------------------------------------------------------------------
 */

/*
 * Buffer numbers of local buffers are negative: buffer = -(bufid + 1), and
 * buf_id = -(bufid + 2).  Each such conversion is computed in int, as in the
 * C, with wrapping arithmetic.  LocalRefCount[i] and
 * LocalBufferBlockPointers[i] are addressed through LocalRefCount_at() and
 * LocalBufHdrGetBlock(), which compute the element's address as the C
 * indexes, without a bounds check.
 *
 * The C's `static` locals of GetLocalBufferStorage() are file-level statics
 * here, with the same names.
 */

use core::ffi::*;
use core::mem::{MaybeUninit, offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(PrefetchLocalBuffer(_, _, _));
pg_check_decl!(LocalBufferAlloc(_, _, _, _));
pg_check_decl!(FlushLocalBuffer(_, _));
pg_check_decl!(GetLocalPinLimit());
pg_check_decl!(GetAdditionalLocalPinLimit());
pg_check_decl!(LimitAdditionalLocalPins(_));
pg_check_decl!(ExtendBufferedRelLocal(_, _, _, _, _, _, _));
pg_check_decl!(MarkLocalBufferDirty(_));
pg_check_decl!(StartLocalBufferIO(_, _, _, _));
pg_check_decl!(TerminateLocalBufferIO(_, _, _, _));
pg_check_decl!(InvalidateLocalBuffer(_, _));
pg_check_decl!(DropRelationLocalBuffers(_, _, _, _));
pg_check_decl!(DropRelationAllLocalBuffers(_));
pg_check_decl!(PinLocalBuffer(_, _));
pg_check_decl!(UnpinLocalBuffer(_));
pg_check_decl!(UnpinLocalBufferNoOwner(_));
pg_check_decl!(check_temp_buffers(_, _, _));
pg_check_decl!(AtEOXact_LocalBuffers(_));
pg_check_decl!(AtProcExit_LocalBuffers());

/*#define LBDEBUG*/

/* entry for buffer lookup hashtable */
#[repr(C)]
struct LocalBufferLookupEnt {
    key: BufferTag, /* Tag of a disk page */
    id: c_int,      /* Associated local buffer's index */
}

/* the layout of the C's struct (checked against the C with sizeof/offsetof) */
const _: () = assert!(size_of::<LocalBufferLookupEnt>() == 24);
const _: () = assert!(offset_of!(LocalBufferLookupEnt, key) == 0);
const _: () = assert!(offset_of!(LocalBufferLookupEnt, id) == 20);

/* Note: this macro only works on local buffers, not shared ones! */
/*
 * #define LocalBufHdrGetBlock(bufHdr) \
 *     LocalBufferBlockPointers[-((bufHdr)->buf_id + 2)]
 *
 * Used as an lvalue too, so the address of the element is returned; the
 * index is computed in int.
 */
#[inline(always)]
unsafe fn LocalBufHdrGetBlock(bufHdr: *mut BufferDesc) -> *mut Block {
    LocalBufferBlockPointers
        .wrapping_offset((*bufHdr).buf_id.wrapping_add(2).wrapping_neg() as isize)
}

/* &LocalRefCount[i], as the C indexes */
#[inline(always)]
unsafe fn LocalRefCount_at(i: c_int) -> *mut int32 {
    LocalRefCount.wrapping_offset(i as isize)
}

#[unsafe(no_mangle)]
pub static mut NLocBuffer: c_int = 0; /* until buffers are initialized */

#[unsafe(no_mangle)]
pub static mut LocalBufferDescriptors: *mut BufferDesc = null_mut();
#[unsafe(no_mangle)]
pub static mut LocalBufferBlockPointers: *mut Block = null_mut();
#[unsafe(no_mangle)]
pub static mut LocalRefCount: *mut int32 = null_mut();

/* the four variables have the types storage/bufmgr.h and
 * storage/buf_internals.h declare */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut c_int; 2] = [&raw mut pg_sys::NLocBuffer, &raw mut NLocBuffer];
        let _: [*mut *mut BufferDesc; 2] = [
            &raw mut pg_sys::LocalBufferDescriptors,
            &raw mut LocalBufferDescriptors,
        ];
        let _: [*mut *mut Block; 2] = [
            &raw mut pg_sys::LocalBufferBlockPointers,
            &raw mut LocalBufferBlockPointers,
        ];
        let _: [*mut *mut int32; 2] = [&raw mut pg_sys::LocalRefCount, &raw mut LocalRefCount];
    }
};

static mut nextFreeLocalBufId: c_int = 0;

static mut LocalBufHash: *mut HTAB = null_mut();

/* number of local buffers pinned at least once */
static mut NLocalPinnedBuffers: c_int = 0;

/*
 * static void InitLocalBuffers(void);
 * static Block GetLocalBufferStorage(void);
 * static Buffer GetLocalVictimBuffer(void);
 */

/*
 * PrefetchLocalBuffer -
 *	  initiate asynchronous read of a block of a relation
 *
 * Do PrefetchBuffer's work for temporary relations.
 * No-op if prefetching isn't compiled in.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PrefetchLocalBuffer(
    smgr: SMgrRelation,
    forkNum: ForkNumber,
    blockNum: BlockNumber,
) -> PrefetchBufferResult {
    let mut result: PrefetchBufferResult = PrefetchBufferResult {
        recent_buffer: InvalidBuffer,
        initiated_io: false,
    };
    let mut newTag: MaybeUninit<BufferTag> = MaybeUninit::uninit(); /* identity of requested block */
    let hresult: *mut LocalBufferLookupEnt;

    InitBufferTag(
        newTag.as_mut_ptr(),
        &raw const (*smgr).smgr_rlocator.locator,
        forkNum,
        blockNum,
    );

    /* Initialize local buffers if first request in this session */
    if LocalBufHash.is_null() {
        InitLocalBuffers();
    }

    /* See if the desired buffer already exists */
    hresult = hash_search(
        LocalBufHash,
        newTag.as_ptr() as *const c_void,
        HASH_FIND,
        null_mut(),
    ) as *mut LocalBufferLookupEnt;

    if !hresult.is_null() {
        /* Yes, so nothing to do */
        result.recent_buffer = (*hresult).id.wrapping_neg().wrapping_sub(1);
    } else {
        #[cfg(USE_PREFETCH)]
        {
            /* Not in buffers, so initiate prefetch */
            if (io_direct_flags & IO_DIRECT_DATA) == 0 && smgrprefetch(smgr, forkNum, blockNum, 1) {
                result.initiated_io = true;
            }
        } /* USE_PREFETCH */
    }

    result
}

/*
 * LocalBufferAlloc -
 *	  Find or create a local buffer for the given page of the given relation.
 *
 * API is similar to bufmgr.c's BufferAlloc, except that we do not need to do
 * any locking since this is all local.  We support only default access
 * strategy (hence, usage_count is always advanced).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn LocalBufferAlloc(
    smgr: SMgrRelation,
    forkNum: ForkNumber,
    blockNum: BlockNumber,
    foundPtr: *mut bool,
) -> *mut BufferDesc {
    pg_func!(LocalBufferAlloc);
    let mut newTag: MaybeUninit<BufferTag> = MaybeUninit::uninit(); /* identity of requested block */
    let mut hresult: *mut LocalBufferLookupEnt;
    let bufHdr: *mut BufferDesc;
    let victim_buffer: Buffer;
    let bufid: c_int;
    let mut found: bool = false;

    InitBufferTag(
        newTag.as_mut_ptr(),
        &raw const (*smgr).smgr_rlocator.locator,
        forkNum,
        blockNum,
    );

    /* Initialize local buffers if first request in this session */
    if LocalBufHash.is_null() {
        InitLocalBuffers();
    }

    ResourceOwnerEnlarge(CurrentResourceOwner);

    /* See if the desired buffer already exists */
    hresult = hash_search(
        LocalBufHash,
        newTag.as_ptr() as *const c_void,
        HASH_FIND,
        null_mut(),
    ) as *mut LocalBufferLookupEnt;

    if !hresult.is_null() {
        bufid = (*hresult).id;
        bufHdr = GetLocalBufferDescriptor(bufid as uint32);
        Assert!(BufferTagsEqual(&raw const (*bufHdr).tag, newTag.as_ptr()));

        *foundPtr = PinLocalBuffer(bufHdr, true);
    } else {
        let mut buf_state: uint64;

        victim_buffer = GetLocalVictimBuffer();
        bufid = victim_buffer.wrapping_neg().wrapping_sub(1);
        bufHdr = GetLocalBufferDescriptor(bufid as uint32);

        hresult = hash_search(
            LocalBufHash,
            newTag.as_ptr() as *const c_void,
            HASH_ENTER,
            &raw mut found,
        ) as *mut LocalBufferLookupEnt;
        if found {
            /* shouldn't happen */
            elog!(ERROR, "local buffer hash table corrupted");
        }
        (*hresult).id = bufid;

        /*
         * it's all ours now.
         */
        (*bufHdr).tag = newTag.assume_init();

        buf_state = pg_atomic_read_u64(&raw mut (*bufHdr).state);
        buf_state &= !(BUF_FLAG_MASK | BUF_USAGECOUNT_MASK);
        buf_state |= BM_TAG_VALID | BUF_USAGECOUNT_ONE;
        pg_atomic_unlocked_write_u64(&raw mut (*bufHdr).state, buf_state);

        *foundPtr = false;
    }

    bufHdr
}

/*
 * Like FlushBuffer(), just for local buffers.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn FlushLocalBuffer(bufHdr: *mut BufferDesc, mut reln: SMgrRelation) {
    pg_func!(FlushLocalBuffer);
    let io_start: instr_time;
    let localpage: Page = *LocalBufHdrGetBlock(bufHdr) as *mut c_char;

    Assert!(
        *LocalRefCount_at(
            BufferDescriptorGetBuffer(bufHdr)
                .wrapping_neg()
                .wrapping_sub(1)
        ) > 0
    );

    /*
     * Try to start an I/O operation.  There currently are no reasons for
     * StartLocalBufferIO to return anything other than
     * BUFFER_IO_READY_FOR_IO, so we raise an error in that case.
     */
    if StartLocalBufferIO(bufHdr, false, true, null_mut()) != BUFFER_IO_READY_FOR_IO {
        elog!(ERROR, "failed to start write IO on local buffer");
    }

    /* Find smgr relation for buffer */
    if reln.is_null() {
        reln = smgropen(
            BufTagGetRelFileLocator(&raw const (*bufHdr).tag),
            MyProcNumber,
        );
    }

    PageSetChecksum(localpage, (*bufHdr).tag.blockNum);

    io_start = pgstat_prepare_io_time(track_io_timing);

    /* And write... */
    smgrwrite(
        reln,
        BufTagGetForkNum(&raw const (*bufHdr).tag),
        (*bufHdr).tag.blockNum,
        localpage as *const c_void,
        false,
    );

    /* Temporary table I/O does not use Buffer Access Strategies */
    /* (the int BLCKSZ is converted to the uint64 parameter) */
    pgstat_count_io_op_time(
        IOOBJECT_TEMP_RELATION,
        IOCONTEXT_NORMAL,
        IOOP_WRITE,
        io_start,
        1,
        BLCKSZ as uint64,
    );

    /* Mark not-dirty */
    TerminateLocalBufferIO(bufHdr, true, 0, false);

    pgBufferUsage.local_blks_written = pgBufferUsage.local_blks_written.wrapping_add(1);
}

unsafe fn GetLocalVictimBuffer() -> Buffer {
    pg_func!(GetLocalVictimBuffer);
    let mut victim_bufid: c_int;
    let mut trycounter: c_int;
    let mut bufHdr: *mut BufferDesc;

    ResourceOwnerEnlarge(CurrentResourceOwner);

    /*
     * Need to get a new buffer.  We use a clock-sweep algorithm (essentially
     * the same as what freelist.c does now...)
     */
    trycounter = NLocBuffer;
    loop {
        victim_bufid = nextFreeLocalBufId;

        nextFreeLocalBufId = nextFreeLocalBufId.wrapping_add(1);
        if nextFreeLocalBufId >= NLocBuffer {
            nextFreeLocalBufId = 0;
        }

        bufHdr = GetLocalBufferDescriptor(victim_bufid as uint32);

        if *LocalRefCount_at(victim_bufid) == 0 {
            let mut buf_state: uint64 = pg_atomic_read_u64(&raw mut (*bufHdr).state);

            if BUF_STATE_GET_USAGECOUNT(buf_state) > 0 {
                buf_state = buf_state.wrapping_sub(BUF_USAGECOUNT_ONE);
                pg_atomic_unlocked_write_u64(&raw mut (*bufHdr).state, buf_state);
                trycounter = NLocBuffer;
            } else if BUF_STATE_GET_REFCOUNT(buf_state) > 0 {
                /*
                 * This can be reached if the backend initiated AIO for this
                 * buffer and then errored out.
                 */
            } else {
                /* Found a usable buffer */
                PinLocalBuffer(bufHdr, false);
                break;
            }
        } else {
            trycounter = trycounter.wrapping_sub(1);
            if trycounter == 0 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INSUFFICIENT_RESOURCES),
                    errmsg!("no empty local buffer available")
                );
            }
        }
    }

    /*
     * lazy memory allocation: allocate space on first use of a buffer.
     */
    if (*LocalBufHdrGetBlock(bufHdr)).is_null() {
        /* Set pointer for use by BufferGetBlock() macro */
        *LocalBufHdrGetBlock(bufHdr) = GetLocalBufferStorage();
    }

    /*
     * this buffer is not referenced but it might still be dirty. if that's
     * the case, write it out before reusing it!
     */
    if pg_atomic_read_u64(&raw mut (*bufHdr).state) & BM_DIRTY != 0 {
        FlushLocalBuffer(bufHdr, null_mut());
    }

    /*
     * Remove the victim buffer from the hashtable and mark as invalid.
     */
    if pg_atomic_read_u64(&raw mut (*bufHdr).state) & BM_TAG_VALID != 0 {
        InvalidateLocalBuffer(bufHdr, false);

        pgstat_count_io_op(IOOBJECT_TEMP_RELATION, IOCONTEXT_NORMAL, IOOP_EVICT, 1, 0);
    }

    BufferDescriptorGetBuffer(bufHdr)
}

/* see GetPinLimit() */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetLocalPinLimit() -> uint32 {
    /*
     * Every backend has its own temporary buffers, but we leave headroom for
     * concurrent pin-holders -- like multiple scans in the same query.
     */
    /* (the int quotient is converted to the uint32 result) */
    (num_temp_buffers / 4) as uint32
}

/* see GetAdditionalPinLimit() */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetAdditionalLocalPinLimit() -> uint32 {
    let total: uint32 = GetLocalPinLimit();

    Assert!(NLocalPinnedBuffers <= num_temp_buffers);

    /* (the int NLocalPinnedBuffers is converted to uint32, twice) */
    if NLocalPinnedBuffers as uint32 >= total {
        return 0;
    }
    total.wrapping_sub(NLocalPinnedBuffers as uint32)
}

/* see LimitAdditionalPins() */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn LimitAdditionalLocalPins(additional_pins: *mut uint32) {
    let max_pins: uint32;

    if *additional_pins <= 1 {
        return;
    }

    /*
     * In contrast to LimitAdditionalPins() other backends don't play a role
     * here. We can allow up to NLocBuffer pins in total, but it might not be
     * initialized yet so read num_temp_buffers.
     */
    /* (the int difference is converted to uint32 by the assignment) */
    max_pins = num_temp_buffers.wrapping_sub(NLocalPinnedBuffers) as uint32;

    if *additional_pins >= max_pins {
        *additional_pins = max_pins;
    }
}

/*
 * Implementation of ExtendBufferedRelBy() and ExtendBufferedRelTo() for
 * temporary buffers.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExtendBufferedRelLocal(
    bmr: BufferManagerRelation,
    fork: ForkNumber,
    _flags: uint32,
    mut extend_by: uint32,
    extend_upto: BlockNumber,
    buffers: *mut Buffer,
    extended_by: *mut uint32,
) -> BlockNumber {
    pg_func!(ExtendBufferedRelLocal);
    let first_block: BlockNumber;
    let io_start: instr_time;

    /* Initialize local buffers if first request in this session */
    if LocalBufHash.is_null() {
        InitLocalBuffers();
    }

    LimitAdditionalLocalPins(&raw mut extend_by);

    let mut i: uint32 = 0;
    while i < extend_by {
        let buf_hdr: *mut BufferDesc;
        let buf_block: Block;

        *buffers.add(i as usize) = GetLocalVictimBuffer();
        /* (-buffers[i] - 1 is computed in int and converted to uint32) */
        buf_hdr = GetLocalBufferDescriptor(
            (*buffers.add(i as usize)).wrapping_neg().wrapping_sub(1) as uint32,
        );
        buf_block = *LocalBufHdrGetBlock(buf_hdr);

        /* new buffers are zero-filled */
        MemSet(buf_block, 0, BLCKSZ as Size);
        i += 1;
    }

    first_block = smgrnblocks(BMR_GET_SMGR(bmr), fork);

    if extend_upto != InvalidBlockNumber {
        /*
         * In contrast to shared relations, nothing could change the relation
         * size concurrently. Thus we shouldn't end up finding that we don't
         * need to do anything.
         */
        Assert!(first_block <= extend_upto);

        /* (a uint32 plus a uint32 in uint64: no overflow possible) */
        Assert!(first_block as uint64 + extend_by as uint64 <= extend_upto as uint64);
    }

    /* Fail if relation is already at maximum possible length */
    /* (a uint32 plus a uint32 in uint64: no overflow possible) */
    if first_block as uint64 + extend_by as uint64 >= MaxBlockNumber as uint64 {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
            errmsg!(
                "cannot extend relation %s beyond %u blocks",
                relpath((*BMR_GET_SMGR(bmr)).smgr_rlocator, fork)
                    .str_
                    .as_ptr(),
                MaxBlockNumber
            )
        );
    }

    let mut i: uint32 = 0;
    while i < extend_by {
        let victim_buf_id: c_int;
        let victim_buf_hdr: *mut BufferDesc;
        let mut tag: MaybeUninit<BufferTag> = MaybeUninit::uninit();
        let hresult: *mut LocalBufferLookupEnt;
        let mut found: bool = false;

        victim_buf_id = (*buffers.add(i as usize)).wrapping_neg().wrapping_sub(1);
        victim_buf_hdr = GetLocalBufferDescriptor(victim_buf_id as uint32);

        /* in case we need to pin an existing buffer below */
        ResourceOwnerEnlarge(CurrentResourceOwner);

        /* (first_block + i is computed in uint32; the check above bounds it) */
        InitBufferTag(
            tag.as_mut_ptr(),
            &raw const (*BMR_GET_SMGR(bmr)).smgr_rlocator.locator,
            fork,
            first_block.wrapping_add(i),
        );

        hresult = hash_search(
            LocalBufHash,
            tag.as_ptr() as *const c_void,
            HASH_ENTER,
            &raw mut found,
        ) as *mut LocalBufferLookupEnt;
        if found {
            let existing_hdr: *mut BufferDesc;
            let mut buf_state: uint64;

            UnpinLocalBuffer(BufferDescriptorGetBuffer(victim_buf_hdr));

            existing_hdr = GetLocalBufferDescriptor((*hresult).id as uint32);
            PinLocalBuffer(existing_hdr, false);
            *buffers.add(i as usize) = BufferDescriptorGetBuffer(existing_hdr);

            /*
             * Clear the BM_VALID bit, do StartLocalBufferIO() and proceed.
             */
            buf_state = pg_atomic_read_u64(&raw mut (*existing_hdr).state);
            Assert!(buf_state & BM_TAG_VALID != 0);
            Assert!(buf_state & BM_DIRTY == 0);
            buf_state &= !BM_VALID;
            pg_atomic_unlocked_write_u64(&raw mut (*existing_hdr).state, buf_state);

            /* no need to loop for local buffers */
            StartLocalBufferIO(existing_hdr, true, true, null_mut());
        } else {
            let mut buf_state: uint64 = pg_atomic_read_u64(&raw mut (*victim_buf_hdr).state);

            Assert!(buf_state & (BM_VALID | BM_TAG_VALID | BM_DIRTY) == 0);

            (*victim_buf_hdr).tag = tag.assume_init();

            buf_state |= BM_TAG_VALID | BUF_USAGECOUNT_ONE;

            pg_atomic_unlocked_write_u64(&raw mut (*victim_buf_hdr).state, buf_state);

            (*hresult).id = victim_buf_id;

            StartLocalBufferIO(victim_buf_hdr, true, true, null_mut());
        }
        i += 1;
    }

    io_start = pgstat_prepare_io_time(track_io_timing);

    /* actually extend relation */
    /* (the uint32 extend_by is converted to the int parameter) */
    smgrzeroextend(
        BMR_GET_SMGR(bmr),
        fork,
        first_block,
        extend_by as c_int,
        false,
    );

    /* (extend_by * BLCKSZ is computed in uint32, then converted to uint64) */
    pgstat_count_io_op_time(
        IOOBJECT_TEMP_RELATION,
        IOCONTEXT_NORMAL,
        IOOP_EXTEND,
        io_start,
        1,
        extend_by.wrapping_mul(BLCKSZ as uint32) as uint64,
    );

    let mut i: uint32 = 0;
    while i < extend_by {
        let buf: Buffer = *buffers.add(i as usize);
        let buf_hdr: *mut BufferDesc;
        let mut buf_state: uint64;

        buf_hdr = GetLocalBufferDescriptor(buf.wrapping_neg().wrapping_sub(1) as uint32);

        buf_state = pg_atomic_read_u64(&raw mut (*buf_hdr).state);
        buf_state |= BM_VALID;
        pg_atomic_unlocked_write_u64(&raw mut (*buf_hdr).state, buf_state);
        i += 1;
    }

    *extended_by = extend_by;

    /* (the uint32 is converted to the int64 counter) */
    pgBufferUsage.local_blks_written = pgBufferUsage
        .local_blks_written
        .wrapping_add(extend_by as int64);

    first_block
}

/*
 * MarkLocalBufferDirty -
 *	  mark a local buffer dirty
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn MarkLocalBufferDirty(buffer: Buffer) {
    let bufid: c_int;
    let bufHdr: *mut BufferDesc;
    let mut buf_state: uint64;

    Assert!(BufferIsLocal(buffer));

    #[cfg(LBDEBUG)]
    {
        fprintf!(pg_sys::libc::stderr, "LB DIRTY %d\n", buffer);
    }

    bufid = buffer.wrapping_neg().wrapping_sub(1);

    Assert!(*LocalRefCount_at(bufid) > 0);

    bufHdr = GetLocalBufferDescriptor(bufid as uint32);

    buf_state = pg_atomic_read_u64(&raw mut (*bufHdr).state);

    if buf_state & BM_DIRTY == 0 {
        pgBufferUsage.local_blks_dirtied = pgBufferUsage.local_blks_dirtied.wrapping_add(1);
    }

    buf_state |= BM_DIRTY;

    pg_atomic_unlocked_write_u64(&raw mut (*bufHdr).state, buf_state);
}

/*
 * Like StartSharedBufferIO, but for local buffers
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn StartLocalBufferIO(
    bufHdr: *mut BufferDesc,
    forInput: bool,
    wait: bool,
    io_wref: *mut PgAioWaitRef,
) -> StartBufferIOResult {
    let buf_state: uint64;

    /*
     * With AIO the buffer could have IO in progress, e.g. when there are two
     * scans of the same relation.  Either wait for the other IO (if wait =
     * true and io_wref == NULL) or return BUFFER_IO_IN_PROGRESS;
     */
    if pgaio_wref_valid(&raw mut (*bufHdr).io_wref) {
        let mut buf_wref: PgAioWaitRef = (*bufHdr).io_wref;

        if !io_wref.is_null() {
            /* We've already asynchronously started this IO, so join it */
            *io_wref = buf_wref;
            return BUFFER_IO_IN_PROGRESS;
        }

        /*
         * For temp buffers we should never need to wait in
         * StartLocalBufferIO() when called with io_wref == NULL while there
         * are staged IOs, as it's not allowed to call code that is not aware
         * of AIO while in batch mode.
         */
        Assert!(!pgaio_have_staged());

        if !wait {
            return BUFFER_IO_IN_PROGRESS;
        }

        pgaio_wref_wait(&raw mut buf_wref);
    }

    /* Once we get here, there is definitely no I/O active on this buffer */

    /* Check if someone else already did the I/O */
    buf_state = pg_atomic_read_u64(&raw mut (*bufHdr).state);
    if if forInput {
        buf_state & BM_VALID != 0
    } else {
        buf_state & BM_DIRTY == 0
    } {
        return BUFFER_IO_ALREADY_DONE;
    }

    /* BM_IO_IN_PROGRESS isn't currently used for local buffers */

    /* local buffers don't track IO using resowners */

    BUFFER_IO_READY_FOR_IO
}

/*
 * Like TerminateBufferIO, but for local buffers
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn TerminateLocalBufferIO(
    bufHdr: *mut BufferDesc,
    clear_dirty: bool,
    set_flag_bits: uint64,
    release_aio: bool,
) {
    /* Only need to adjust flags */
    let mut buf_state: uint64 = pg_atomic_read_u64(&raw mut (*bufHdr).state);

    /* BM_IO_IN_PROGRESS isn't currently used for local buffers */

    /* Clear earlier errors, if this IO failed, it'll be marked again */
    buf_state &= !BM_IO_ERROR;

    if clear_dirty {
        buf_state &= !BM_DIRTY;
    }

    if release_aio {
        /* release pin held by IO subsystem, see also buffer_stage_common() */
        Assert!(BUF_STATE_GET_REFCOUNT(buf_state) > 0);
        buf_state = buf_state.wrapping_sub(BUF_REFCOUNT_ONE as uint64);
        pgaio_wref_clear(&raw mut (*bufHdr).io_wref);
    }

    buf_state |= set_flag_bits;
    pg_atomic_unlocked_write_u64(&raw mut (*bufHdr).state, buf_state);

    /* local buffers don't track IO using resowners */

    /* local buffers don't use the IO CV, as no other process can see buffer */

    /* local buffers don't use BM_PIN_COUNT_WAITER, so no need to wake */
}

/*
 * InvalidateLocalBuffer -- mark a local buffer invalid.
 *
 * If check_unreferenced is true, error out if the buffer is still
 * pinned. Passing false is appropriate when calling InvalidateLocalBuffer()
 * as part of changing the identity of a buffer, instead of just dropping the
 * buffer.
 *
 * See also InvalidateBuffer().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn InvalidateLocalBuffer(bufHdr: *mut BufferDesc, check_unreferenced: bool) {
    pg_func!(InvalidateLocalBuffer);
    let buffer: Buffer = BufferDescriptorGetBuffer(bufHdr);
    let bufid: c_int = buffer.wrapping_neg().wrapping_sub(1);
    let mut buf_state: uint64;
    let hresult: *mut LocalBufferLookupEnt;

    /*
     * It's possible that we started IO on this buffer before e.g. aborting
     * the transaction that created a table. We need to wait for that IO to
     * complete before removing / reusing the buffer.
     */
    if pgaio_wref_valid(&raw mut (*bufHdr).io_wref) {
        let mut iow: PgAioWaitRef = (*bufHdr).io_wref;

        pgaio_wref_wait(&raw mut iow);
        Assert!(!pgaio_wref_valid(&raw mut (*bufHdr).io_wref));
    }

    buf_state = pg_atomic_read_u64(&raw mut (*bufHdr).state);

    /*
     * We need to test not just LocalRefCount[bufid] but also the BufferDesc
     * itself, as the latter is used to represent a pin by the AIO subsystem.
     * This can happen if AIO is initiated and then the query errors out.
     */
    if check_unreferenced
        && (*LocalRefCount_at(bufid) != 0 || BUF_STATE_GET_REFCOUNT(buf_state) != 0)
    {
        elog!(
            ERROR,
            "block %u of %s is still referenced (local %d)",
            (*bufHdr).tag.blockNum,
            relpathbackend(
                BufTagGetRelFileLocator(&raw const (*bufHdr).tag),
                MyProcNumber,
                BufTagGetForkNum(&raw const (*bufHdr).tag)
            )
            .str_
            .as_ptr(),
            *LocalRefCount_at(bufid)
        );
    }

    /* Remove entry from hashtable */
    hresult = hash_search(
        LocalBufHash,
        &raw const (*bufHdr).tag as *const c_void,
        HASH_REMOVE,
        null_mut(),
    ) as *mut LocalBufferLookupEnt;
    if hresult.is_null() {
        /* shouldn't happen */
        elog!(ERROR, "local buffer hash table corrupted");
    }
    /* Mark buffer invalid */
    ClearBufferTag(&raw mut (*bufHdr).tag);
    buf_state &= !BUF_FLAG_MASK;
    buf_state &= !BUF_USAGECOUNT_MASK;
    pg_atomic_unlocked_write_u64(&raw mut (*bufHdr).state, buf_state);
}

/*
 * DropRelationLocalBuffers
 *		This function removes from the buffer pool all the pages of the
 *		specified relation that have block numbers >= firstDelBlock.
 *		(In particular, with firstDelBlock = 0, all pages are removed.)
 *		Dirty pages are simply dropped, without bothering to write them
 *		out first.  Therefore, this is NOT rollback-able, and so should be
 *		used only with extreme caution!
 *
 *		See DropRelationBuffers in bufmgr.c for more notes.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DropRelationLocalBuffers(
    rlocator: RelFileLocator,
    forkNum: *mut ForkNumber,
    nforks: c_int,
    firstDelBlock: *mut BlockNumber,
) {
    let mut i: c_int;
    let mut j: c_int;

    i = 0;
    while i < NLocBuffer {
        let bufHdr: *mut BufferDesc = GetLocalBufferDescriptor(i as uint32);
        let buf_state: uint64;

        buf_state = pg_atomic_read_u64(&raw mut (*bufHdr).state);

        if buf_state & BM_TAG_VALID == 0
            || !BufTagMatchesRelFileLocator(&raw const (*bufHdr).tag, &raw const rlocator)
        {
            i += 1;
            continue;
        }

        j = 0;
        while j < nforks {
            if BufTagGetForkNum(&raw const (*bufHdr).tag) == *forkNum.offset(j as isize)
                && (*bufHdr).tag.blockNum >= *firstDelBlock.offset(j as isize)
            {
                InvalidateLocalBuffer(bufHdr, true);
                break;
            }
            j += 1;
        }
        i += 1;
    }
}

/*
 * DropRelationAllLocalBuffers
 *		This function removes from the buffer pool all pages of all forks
 *		of the specified relation.
 *
 *		See DropRelationsAllBuffers in bufmgr.c for more notes.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DropRelationAllLocalBuffers(rlocator: RelFileLocator) {
    let mut i: c_int;

    i = 0;
    while i < NLocBuffer {
        let bufHdr: *mut BufferDesc = GetLocalBufferDescriptor(i as uint32);
        let buf_state: uint64;

        buf_state = pg_atomic_read_u64(&raw mut (*bufHdr).state);

        if (buf_state & BM_TAG_VALID != 0)
            && BufTagMatchesRelFileLocator(&raw const (*bufHdr).tag, &raw const rlocator)
        {
            InvalidateLocalBuffer(bufHdr, true);
        }
        i += 1;
    }
}

/*
 * InitLocalBuffers -
 *	  init the local buffer cache. Since most queries (esp. multi-user ones)
 *	  don't involve local buffers, we delay allocating actual memory for the
 *	  buffers until we need them; just make the buffer headers here.
 */
unsafe fn InitLocalBuffers() {
    pg_func!(InitLocalBuffers);
    let nbufs: c_int = num_temp_buffers;
    let mut info: HASHCTL = MaybeUninit::<HASHCTL>::zeroed().assume_init(); /* uninitialized in the C */
    let mut i: c_int;

    /*
     * Parallel workers can't access data in temporary tables, because they
     * have no visibility into the local buffers of their leader.  This is a
     * convenient, low-cost place to provide a backstop check for that.  Note
     * that we don't wish to prevent a parallel worker from accessing catalog
     * metadata about a temp table, so checks at higher levels would be
     * inappropriate.
     */
    if IsParallelWorker() {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_TRANSACTION_STATE),
            errmsg!("cannot access temporary tables during a parallel operation")
        );
    }

    /* Allocate and zero buffer headers and auxiliary arrays */
    /* (the int nbufs is converted to calloc's size_t) */
    LocalBufferDescriptors =
        calloc(nbufs as Size as _, size_of::<BufferDesc>() as _) as *mut BufferDesc;
    LocalBufferBlockPointers = calloc(nbufs as Size as _, size_of::<Block>() as _) as *mut Block;
    LocalRefCount = calloc(nbufs as Size as _, size_of::<int32>() as _) as *mut int32;
    if LocalBufferDescriptors.is_null()
        || LocalBufferBlockPointers.is_null()
        || LocalRefCount.is_null()
    {
        ereport!(
            FATAL,
            errcode(ERRCODE_OUT_OF_MEMORY),
            errmsg!("out of memory")
        );
    }

    nextFreeLocalBufId = 0;

    /* initialize fields that need to start off nonzero */
    i = 0;
    while i < nbufs {
        let buf: *mut BufferDesc = GetLocalBufferDescriptor(i as uint32);

        /*
         * negative to indicate local buffer. This is tricky: shared buffers
         * start with 0. We have to start with -2. (Note that the routine
         * BufferDescriptorGetBuffer adds 1 to buf_id so our first buffer id
         * is -1.)
         */
        (*buf).buf_id = i.wrapping_neg().wrapping_sub(2);

        pgaio_wref_clear(&raw mut (*buf).io_wref);

        /*
         * Intentionally do not initialize the buffer's atomic variable
         * (besides zeroing the underlying memory above). That way we get
         * errors on platforms without atomics, if somebody (re-)introduces
         * atomic operations for local buffers.
         */
        i += 1;
    }

    /* Create the lookup hash table */
    info.keysize = size_of::<BufferTag>();
    info.entrysize = size_of::<LocalBufferLookupEnt>();

    /* (the int nbufs is converted to the int64 parameter) */
    LocalBufHash = hash_create(
        c"Local Buffer Lookup Table".as_ptr(),
        nbufs as int64,
        &raw const info,
        HASH_ELEM | HASH_BLOBS,
    );

    if LocalBufHash.is_null() {
        elog!(ERROR, "could not initialize local buffer hash table");
    }

    /* Initialization done, mark buffers allocated */
    NLocBuffer = nbufs;
}

/*
 * XXX: We could have a slightly more efficient version of PinLocalBuffer()
 * that does not support adjusting the usagecount - but so far it does not
 * seem worth the trouble.
 *
 * Note that ResourceOwnerEnlarge() must have been done already.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PinLocalBuffer(buf_hdr: *mut BufferDesc, adjust_usagecount: bool) -> bool {
    let mut buf_state: uint64;
    let buffer: Buffer = BufferDescriptorGetBuffer(buf_hdr);
    let bufid: c_int = buffer.wrapping_neg().wrapping_sub(1);

    buf_state = pg_atomic_read_u64(&raw mut (*buf_hdr).state);

    if *LocalRefCount_at(bufid) == 0 {
        NLocalPinnedBuffers = NLocalPinnedBuffers.wrapping_add(1);
        buf_state = buf_state.wrapping_add(BUF_REFCOUNT_ONE as uint64);
        /* (the int BM_MAX_USAGE_COUNT is converted to uint32) */
        if adjust_usagecount && BUF_STATE_GET_USAGECOUNT(buf_state) < BM_MAX_USAGE_COUNT as uint32 {
            buf_state = buf_state.wrapping_add(BUF_USAGECOUNT_ONE);
        }
        pg_atomic_unlocked_write_u64(&raw mut (*buf_hdr).state, buf_state);

        /*
         * See comment in PinBuffer().
         *
         * If the buffer isn't allocated yet, it'll be marked as defined in
         * GetLocalBufferStorage().
         */
        if !(*LocalBufHdrGetBlock(buf_hdr)).is_null() {
            VALGRIND_MAKE_MEM_DEFINED(*LocalBufHdrGetBlock(buf_hdr), BLCKSZ as Size);
        }
    }
    *LocalRefCount_at(bufid) = (*LocalRefCount_at(bufid)).wrapping_add(1);
    ResourceOwnerRememberBuffer(CurrentResourceOwner, BufferDescriptorGetBuffer(buf_hdr));

    buf_state & BM_VALID != 0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn UnpinLocalBuffer(buffer: Buffer) {
    UnpinLocalBufferNoOwner(buffer);
    ResourceOwnerForgetBuffer(CurrentResourceOwner, buffer);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn UnpinLocalBufferNoOwner(buffer: Buffer) {
    let buffid: c_int = buffer.wrapping_neg().wrapping_sub(1);

    Assert!(BufferIsLocal(buffer));
    Assert!(*LocalRefCount_at(buffid) > 0);
    Assert!(NLocalPinnedBuffers > 0);

    *LocalRefCount_at(buffid) = (*LocalRefCount_at(buffid)).wrapping_sub(1);
    if *LocalRefCount_at(buffid) == 0 {
        let buf_hdr: *mut BufferDesc = GetLocalBufferDescriptor(buffid as uint32);
        let mut buf_state: uint64;

        NLocalPinnedBuffers = NLocalPinnedBuffers.wrapping_sub(1);

        buf_state = pg_atomic_read_u64(&raw mut (*buf_hdr).state);
        Assert!(BUF_STATE_GET_REFCOUNT(buf_state) > 0);
        buf_state = buf_state.wrapping_sub(BUF_REFCOUNT_ONE as uint64);
        pg_atomic_unlocked_write_u64(&raw mut (*buf_hdr).state, buf_state);

        /* see comment in UnpinBufferNoOwner */
        VALGRIND_MAKE_MEM_NOACCESS(*LocalBufHdrGetBlock(buf_hdr), BLCKSZ as Size);
    }
}

/*
 * GUC check_hook for temp_buffers
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn check_temp_buffers(
    newval: *mut c_int,
    _extra: *mut *mut c_void,
    source: GucSource,
) -> bool {
    /*
     * Once local buffers have been initialized, it's too late to change this.
     * However, if this is only a test call, allow it.
     */
    if source != PGC_S_TEST && NLocBuffer != 0 && NLocBuffer != *newval {
        GUC_check_errdetail!(
            "\"temp_buffers\" cannot be changed after any temporary tables have been accessed in the session."
        );
        return false;
    }
    true
}

/*
 * GetLocalBufferStorage()'s static locals:
 *
 * static char *cur_block = NULL;
 * static int	next_buf_in_block = 0;
 * static int	num_bufs_in_block = 0;
 * static int	total_bufs_allocated = 0;
 * static MemoryContext LocalBufferContext = NULL;
 */
static mut cur_block: *mut c_char = null_mut();
static mut next_buf_in_block: c_int = 0;
static mut num_bufs_in_block: c_int = 0;
static mut total_bufs_allocated: c_int = 0;
static mut LocalBufferContext: MemoryContext = null_mut();

/*
 * GetLocalBufferStorage - allocate memory for a local buffer
 *
 * The idea of this function is to aggregate our requests for storage
 * so that the memory manager doesn't see a whole lot of relatively small
 * requests.  Since we'll never give back a local buffer once it's created
 * within a particular process, no point in burdening memmgr with separately
 * managed chunks.
 */
unsafe fn GetLocalBufferStorage() -> Block {
    let this_buf: *mut c_char;

    Assert!(total_bufs_allocated < NLocBuffer);

    if next_buf_in_block >= num_bufs_in_block {
        /* Need to make a new request to memmgr */
        let mut num_bufs: c_int;

        /*
         * We allocate local buffers in a context of their own, so that the
         * space eaten for them is easily recognizable in MemoryContextStats
         * output.  Create the context on first use.
         */
        if LocalBufferContext.is_null() {
            LocalBufferContext = AllocSetContextCreate(
                TopMemoryContext,
                c"LocalBufferContext",
                /* ALLOCSET_DEFAULT_SIZES */
                ALLOCSET_DEFAULT_MINSIZE as Size,
                ALLOCSET_DEFAULT_INITSIZE as Size,
                ALLOCSET_DEFAULT_MAXSIZE as Size,
            );
        }

        /* Start with a 16-buffer request; subsequent ones double each time */
        num_bufs = Max(num_bufs_in_block.wrapping_mul(2), 16);
        /* But not more than what we need for all remaining local bufs */
        num_bufs = Min(num_bufs, NLocBuffer.wrapping_sub(total_bufs_allocated));
        /* And don't overflow MaxAllocSize, either */
        /*
         * (Min compares the int with the size_t quotient in size_t, and the
         * size_t result is converted to int by the assignment)
         */
        num_bufs = Min(num_bufs as Size, MaxAllocSize / BLCKSZ as Size) as c_int;

        /* Buffers should be I/O aligned. */
        /* (num_bufs * BLCKSZ is computed in int and converted to Size) */
        cur_block = MemoryContextAllocAligned(
            LocalBufferContext,
            num_bufs.wrapping_mul(BLCKSZ) as Size,
            PG_IO_ALIGN_SIZE as Size,
            0,
        ) as *mut c_char;

        next_buf_in_block = 0;
        num_bufs_in_block = num_bufs;
    }

    /* Allocate next buffer in current memory block */
    /* (next_buf_in_block * BLCKSZ is computed in int) */
    this_buf = cur_block.wrapping_offset(next_buf_in_block.wrapping_mul(BLCKSZ) as isize);
    next_buf_in_block = next_buf_in_block.wrapping_add(1);
    total_bufs_allocated = total_bufs_allocated.wrapping_add(1);

    /*
     * Caller's PinLocalBuffer() was too early for Valgrind updates, so do it
     * here.  The block is actually undefined, but we want consistency with
     * the regular case of not needing to allocate memory.  This is
     * specifically needed when method_io_uring.c fills the block, because
     * Valgrind doesn't recognize io_uring reads causing undefined memory to
     * become defined.
     */
    VALGRIND_MAKE_MEM_DEFINED(this_buf, BLCKSZ as Size);

    this_buf as Block
}

/*
 * CheckForLocalBufferLeaks - ensure this backend holds no local buffer pins
 *
 * This is just like CheckForBufferLeaks(), but for local buffers.
 */
unsafe fn CheckForLocalBufferLeaks() {
    pg_func!(CheckForLocalBufferLeaks);
    if ASSERT_CHECKING {
        if !LocalRefCount.is_null() {
            let mut RefCountErrors: c_int = 0;
            let mut i: c_int;

            i = 0;
            while i < NLocBuffer {
                if *LocalRefCount_at(i) != 0 {
                    let b: Buffer = i.wrapping_neg().wrapping_sub(1);
                    let s: *mut c_char;

                    s = DebugPrintBufferRefcount(b);
                    elog!(WARNING, "local buffer refcount leak: %s", s);
                    pfree(s as *mut c_void);

                    RefCountErrors += 1;
                }
                i += 1;
            }
            Assert!(RefCountErrors == 0);
        }
    }
}

/*
 * AtEOXact_LocalBuffers - clean up at end of transaction.
 *
 * This is just like AtEOXact_Buffers, but for local buffers.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AtEOXact_LocalBuffers(_isCommit: bool) {
    CheckForLocalBufferLeaks();
}

/*
 * AtProcExit_LocalBuffers - ensure we have dropped pins during backend exit.
 *
 * This is just like AtProcExit_Buffers, but for local buffers.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AtProcExit_LocalBuffers() {
    /*
     * We shouldn't be holding any remaining pins; if we are, and assertions
     * aren't enabled, we'll fail later in DropRelationBuffers while trying to
     * drop the temp rels.
     */
    CheckForLocalBufferLeaks();
}
