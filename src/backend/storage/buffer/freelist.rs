/*-------------------------------------------------------------------------
 *
 * freelist.rs
 *	  routines for managing the buffer pool's replacement strategy.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/storage/buffer/freelist.rs
 *
 * Ported from freelist.c.
 *
 *-------------------------------------------------------------------------
 */

/*
 * struct BufferAccessStrategyData is only declared in storage/bufmgr.h; it
 * is defined here, shadowing the bindings' opaque type, and the exported
 * functions take and return pg_sys::BufferAccessStrategy.
 *
 * strategy->buffers[i] is addressed through buffers_at(), which computes
 * the element's address as the C does, without a bounds check.
 */

use core::ffi::*;
use core::mem::{offset_of, size_of};
use core::ptr::{null_mut, read_volatile};

use pg_sys::*;

pg_check_decl!(StrategyGetBuffer(_, _, _));
pg_check_decl!(StrategySyncStart(_, _));
pg_check_decl!(StrategyNotifyBgWriter(_));
pg_check_decl!(GetAccessStrategy(_));
pg_check_decl!(GetAccessStrategyWithSize(_, _));
pg_check_decl!(GetAccessStrategyBufferCount(_));
pg_check_decl!(GetAccessStrategyPinLimit(_));
pg_check_decl!(FreeAccessStrategy(_));
pg_check_decl!(IOContextForStrategy(_));
pg_check_decl!(StrategyRejectBuffer(_, _, _));

/// `#define INT_ACCESS_ONCE(var) ((int)(*((volatile int *)&(var))))`
#[inline(always)]
unsafe fn INT_ACCESS_ONCE(var: *mut c_int) -> c_int {
    read_volatile(var) as c_int
}

/*
 * The shared freelist control information.
 */
#[repr(C)]
struct BufferStrategyControl {
    /* Spinlock: protects the values below */
    buffer_strategy_lock: slock_t,

    /*
     * clock-sweep hand: index of next buffer to consider grabbing. Note that
     * this isn't a concrete buffer - we only ever increase the value. So, to
     * get an actual buffer, it needs to be used modulo NBuffers.
     */
    nextVictimBuffer: pg_atomic_uint32,

    /*
     * Statistics.  These counters should be wide enough that they can't
     * overflow during a single bgwriter cycle.
     */
    completePasses: uint32,            /* Complete cycles of the clock-sweep */
    numBufferAllocs: pg_atomic_uint32, /* Buffers allocated since last reset */

    /*
     * Bgworker process to be notified upon activity or -1 if none. See
     * StrategyNotifyBgWriter.
     */
    bgwprocno: c_int,
}

/* the layout of the C's struct (checked against the C with sizeof/offsetof) */
const _: () = assert!(size_of::<BufferStrategyControl>() == 20);
const _: () = assert!(offset_of!(BufferStrategyControl, buffer_strategy_lock) == 0);
const _: () = assert!(offset_of!(BufferStrategyControl, nextVictimBuffer) == 4);
const _: () = assert!(offset_of!(BufferStrategyControl, completePasses) == 8);
const _: () = assert!(offset_of!(BufferStrategyControl, numBufferAllocs) == 12);
const _: () = assert!(offset_of!(BufferStrategyControl, bgwprocno) == 16);

/* Pointers to shared state */
static mut StrategyControl: *mut BufferStrategyControl = null_mut();

/*
 * static void StrategyCtlShmemRequest(void *arg);
 * static void StrategyCtlShmemInit(void *arg);
 */

#[unsafe(no_mangle)]
pub static StrategyCtlShmemCallbacks: ShmemCallbacks = ShmemCallbacks {
    flags: 0,
    request_fn: Some(StrategyCtlShmemRequest),
    init_fn: Some(StrategyCtlShmemInit),
    attach_fn: None,
    opaque_arg: null_mut(),
};

/* StrategyCtlShmemCallbacks has the type storage/subsystems.h declares */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*const ShmemCallbacks; 2] = [
            &raw const pg_sys::StrategyCtlShmemCallbacks,
            &raw const StrategyCtlShmemCallbacks,
        ];
    }
};

/*
 * Private (non-shared) state for managing a ring of shared buffers to re-use.
 * This is currently the only kind of BufferAccessStrategy object, but someday
 * we might have more kinds.
 */
#[repr(C)]
struct BufferAccessStrategyData {
    /* Overall strategy type */
    btype: BufferAccessStrategyType,
    /* Number of elements in buffers[] array */
    nbuffers: c_int,

    /*
     * Index of the "current" slot in the ring, ie, the one most recently
     * returned by GetBufferFromRing.
     */
    current: c_int,

    /*
     * Array of buffer numbers.  InvalidBuffer (that is, zero) indicates we
     * have not yet selected a buffer for this ring slot.  For allocation
     * simplicity this is palloc'd together with the fixed fields of the
     * struct.
     */
    buffers: [Buffer; 0], /* FLEXIBLE_ARRAY_MEMBER */
}

type BufferAccessStrategy = *mut BufferAccessStrategyData;

/* the layout of the C's struct (checked against the C with sizeof/offsetof) */
const _: () = assert!(size_of::<BufferAccessStrategyData>() == 12);
const _: () = assert!(offset_of!(BufferAccessStrategyData, btype) == 0);
const _: () = assert!(offset_of!(BufferAccessStrategyData, nbuffers) == 4);
const _: () = assert!(offset_of!(BufferAccessStrategyData, current) == 8);
const _: () = assert!(offset_of!(BufferAccessStrategyData, buffers) == 12);

/* the address of strategy->buffers[i], without a bounds check, as the C indexes */
#[inline(always)]
unsafe fn buffers_at(strategy: BufferAccessStrategy, i: c_int) -> *mut Buffer {
    (&raw mut (*strategy).buffers)
        .cast::<Buffer>()
        .wrapping_offset(i as isize)
}

/* Prototypes for internal functions */
/*
 * static BufferDesc *GetBufferFromRing(BufferAccessStrategy strategy,
 *                                      uint64 *buf_state);
 * static void AddBufferToRing(BufferAccessStrategy strategy,
 *                             BufferDesc *buf);
 */

/*
 * ClockSweepTick - Helper routine for StrategyGetBuffer()
 *
 * Move the clock hand one buffer ahead of its current position and return the
 * id of the buffer now under the hand.
 */
#[inline(always)]
unsafe fn ClockSweepTick() -> uint32 {
    let mut victim: uint32;

    /*
     * Atomically move hand ahead one buffer - if there's several processes
     * doing this, this can lead to buffers being returned slightly out of
     * apparent order.
     */
    victim = pg_atomic_fetch_add_u32(&raw mut (*StrategyControl).nextVictimBuffer, 1);

    if victim >= NBuffers as uint32 {
        let originalVictim: uint32 = victim;

        /* always wrap what we look up in BufferDescriptors */
        victim %= NBuffers as uint32;

        /*
         * If we're the one that just caused a wraparound, force
         * completePasses to be incremented while holding the spinlock. We
         * need the spinlock so StrategySyncStart() can return a consistent
         * value consisting of nextVictimBuffer and completePasses.
         */
        if victim == 0 {
            let mut expected: uint32;
            let mut wrapped: uint32;
            let mut success: bool = false;

            expected = originalVictim.wrapping_add(1);

            while !success {
                /*
                 * Acquire the spinlock while increasing completePasses. That
                 * allows other readers to read nextVictimBuffer and
                 * completePasses in a consistent manner which is required for
                 * StrategySyncStart().  In theory delaying the increment
                 * could lead to an overflow of nextVictimBuffers, but that's
                 * highly unlikely and wouldn't be particularly harmful.
                 */
                SpinLockAcquire(&raw mut (*StrategyControl).buffer_strategy_lock);

                wrapped = expected % NBuffers as uint32;

                success = pg_atomic_compare_exchange_u32(
                    &raw mut (*StrategyControl).nextVictimBuffer,
                    &raw mut expected,
                    wrapped,
                );
                if success {
                    (*StrategyControl).completePasses =
                        (*StrategyControl).completePasses.wrapping_add(1);
                }
                SpinLockRelease(&raw mut (*StrategyControl).buffer_strategy_lock);
            }
        }
    }
    victim
}

/*
 * StrategyGetBuffer
 *
 *	Called by the bufmgr to get the next candidate buffer to use in
 *	GetVictimBuffer(). The only hard requirement GetVictimBuffer() has is that
 *	the selected buffer must not currently be pinned by anyone.
 *
 *	strategy is a BufferAccessStrategy object, or NULL for default strategy.
 *
 *	It is the callers responsibility to ensure the buffer ownership can be
 *	tracked via TrackNewBufferPin().
 *
 *	The buffer is pinned and marked as owned, using TrackNewBufferPin(),
 *	before returning.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn StrategyGetBuffer(
    strategy: pg_sys::BufferAccessStrategy,
    buf_state: *mut uint64,
    from_ring: *mut bool,
) -> *mut BufferDesc {
    pg_func!(StrategyGetBuffer);
    let strategy: BufferAccessStrategy = strategy as BufferAccessStrategy;
    let mut buf: *mut BufferDesc;
    let bgwprocno: c_int;
    let mut trycounter: c_int;

    *from_ring = false;

    /*
     * If given a strategy object, see whether it can select a buffer. We
     * assume strategy objects don't need buffer_strategy_lock.
     */
    if !strategy.is_null() {
        buf = GetBufferFromRing(strategy, buf_state);
        if !buf.is_null() {
            *from_ring = true;
            return buf;
        }
    }

    /*
     * If asked, we need to waken the bgwriter. Since we don't want to rely on
     * a spinlock for this we force a read from shared memory once, and then
     * set the latch based on that value. We need to go through that length
     * because otherwise bgwprocno might be reset while/after we check because
     * the compiler might just reread from memory.
     *
     * This can possibly set the latch of the wrong process if the bgwriter
     * dies in the wrong moment. But since PGPROC->procLatch is never
     * deallocated the worst consequence of that is that we set the latch of
     * some arbitrary process.
     */
    bgwprocno = INT_ACCESS_ONCE(&raw mut (*StrategyControl).bgwprocno);
    if bgwprocno != -1 {
        /* reset bgwprocno first, before setting the latch */
        (*StrategyControl).bgwprocno = -1;

        /*
         * Not acquiring ProcArrayLock here which is slightly icky. It's
         * actually fine because procLatch isn't ever freed, so we just can
         * potentially set the wrong process' (or no process') latch.
         */
        SetLatch(&raw mut (*GetPGProcByNumber(bgwprocno)).procLatch);
    }

    /*
     * We count buffer allocation requests so that the bgwriter can estimate
     * the rate of buffer consumption.  Note that buffers recycled by a
     * strategy object are intentionally not counted here.
     */
    pg_atomic_fetch_add_u32(&raw mut (*StrategyControl).numBufferAllocs, 1);

    /* Use the "clock sweep" algorithm to find a free buffer */
    trycounter = NBuffers;
    loop {
        let mut old_buf_state: uint64;
        let mut local_buf_state: uint64;

        buf = GetBufferDescriptor(ClockSweepTick());

        /*
         * Check whether the buffer can be used and pin it if so. Do this
         * using a CAS loop, to avoid having to lock the buffer header.
         */
        old_buf_state = pg_atomic_read_u64(&raw mut (*buf).state);
        loop {
            local_buf_state = old_buf_state;

            /*
             * If the buffer is pinned or has a nonzero usage_count, we cannot
             * use it; decrement the usage_count (unless pinned) and keep
             * scanning.
             */

            if BUF_STATE_GET_REFCOUNT(local_buf_state) != 0 {
                trycounter = trycounter.wrapping_sub(1);
                if trycounter == 0 {
                    /*
                     * We've scanned all the buffers without making any state
                     * changes, so all the buffers are pinned (or were when we
                     * looked at them). We could hope that someone will free
                     * one eventually, but it's probably better to fail than
                     * to risk getting stuck in an infinite loop.
                     */
                    elog!(ERROR, "no unpinned buffers available");
                }
                break;
            }

            /* See equivalent code in PinBuffer() */
            if unlikely(local_buf_state & BM_LOCKED != 0) {
                old_buf_state = WaitBufHdrUnlocked(buf);
                continue;
            }

            if BUF_STATE_GET_USAGECOUNT(local_buf_state) != 0 {
                local_buf_state = local_buf_state.wrapping_sub(BUF_USAGECOUNT_ONE);

                if pg_atomic_compare_exchange_u64(
                    &raw mut (*buf).state,
                    &raw mut old_buf_state,
                    local_buf_state,
                ) {
                    trycounter = NBuffers;
                    break;
                }
            } else {
                /* pin the buffer if the CAS succeeds */
                local_buf_state = local_buf_state.wrapping_add(BUF_REFCOUNT_ONE as uint64);

                if pg_atomic_compare_exchange_u64(
                    &raw mut (*buf).state,
                    &raw mut old_buf_state,
                    local_buf_state,
                ) {
                    /* Found a usable buffer */
                    if !strategy.is_null() {
                        AddBufferToRing(strategy, buf);
                    }
                    *buf_state = local_buf_state;

                    TrackNewBufferPin(BufferDescriptorGetBuffer(buf));

                    return buf;
                }
            }
        }
    }
}

/*
 * StrategySyncStart -- tell BgBufferSync where to start syncing
 *
 * The result is the buffer index of the best buffer to sync first.
 * BgBufferSync() will proceed circularly around the buffer array from there.
 *
 * In addition, we return the completed-pass count (which is effectively
 * the higher-order bits of nextVictimBuffer) and the count of recent buffer
 * allocs if non-NULL pointers are passed.  The alloc count is reset after
 * being read.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn StrategySyncStart(
    complete_passes: *mut uint32,
    num_buf_alloc: *mut uint32,
) -> c_int {
    let nextVictimBuffer: uint32;
    let result: c_int;

    SpinLockAcquire(&raw mut (*StrategyControl).buffer_strategy_lock);
    nextVictimBuffer = pg_atomic_read_u32(&raw mut (*StrategyControl).nextVictimBuffer);
    result = (nextVictimBuffer % NBuffers as uint32) as c_int;

    if !complete_passes.is_null() {
        *complete_passes = (*StrategyControl).completePasses;

        /*
         * Additionally add the number of wraparounds that happened before
         * completePasses could be incremented. C.f. ClockSweepTick().
         */
        *complete_passes = (*complete_passes).wrapping_add(nextVictimBuffer / NBuffers as uint32);
    }

    if !num_buf_alloc.is_null() {
        *num_buf_alloc = pg_atomic_exchange_u32(&raw mut (*StrategyControl).numBufferAllocs, 0);
    }
    SpinLockRelease(&raw mut (*StrategyControl).buffer_strategy_lock);
    result
}

/*
 * StrategyNotifyBgWriter -- set or clear allocation notification latch
 *
 * If bgwprocno isn't -1, the next invocation of StrategyGetBuffer will
 * set that latch.  Pass -1 to clear the pending notification before it
 * happens.  This feature is used by the bgwriter process to wake itself up
 * from hibernation, and is not meant for anybody else to use.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn StrategyNotifyBgWriter(bgwprocno: c_int) {
    /*
     * We acquire buffer_strategy_lock just to ensure that the store appears
     * atomic to StrategyGetBuffer.  The bgwriter should call this rather
     * infrequently, so there's no performance penalty from being safe.
     */
    SpinLockAcquire(&raw mut (*StrategyControl).buffer_strategy_lock);
    (*StrategyControl).bgwprocno = bgwprocno;
    SpinLockRelease(&raw mut (*StrategyControl).buffer_strategy_lock);
}

/*
 * StrategyCtlShmemRequest -- request shared memory for the buffer
 *		cache replacement strategy.
 */
unsafe extern "C" fn StrategyCtlShmemRequest(_arg: *mut c_void) {
    /* the size_t is converted to the field's ssize_t */
    ShmemRequestStruct!(
        name: c"Buffer Strategy Status".as_ptr(),
        size: size_of::<BufferStrategyControl>() as isize,
        ptr: (&raw mut StrategyControl).cast::<*mut c_void>(),
    );
}

/*
 * StrategyCtlShmemInit -- initialize the buffer cache replacement strategy.
 */
unsafe extern "C" fn StrategyCtlShmemInit(_arg: *mut c_void) {
    SpinLockInit(&raw mut (*StrategyControl).buffer_strategy_lock);

    /* Initialize the clock-sweep pointer */
    pg_atomic_init_u32(&raw mut (*StrategyControl).nextVictimBuffer, 0);

    /* Clear statistics */
    (*StrategyControl).completePasses = 0;
    pg_atomic_init_u32(&raw mut (*StrategyControl).numBufferAllocs, 0);

    /* No pending notification */
    (*StrategyControl).bgwprocno = -1;
}

/* ----------------------------------------------------------------
 *				Backend-private buffer ring management
 * ----------------------------------------------------------------
 */

/*
 * GetAccessStrategy -- create a BufferAccessStrategy object
 *
 * The object is allocated in the current memory context.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetAccessStrategy(
    btype: BufferAccessStrategyType,
) -> pg_sys::BufferAccessStrategy {
    pg_func!(GetAccessStrategy);
    let mut ring_size_kb: c_int;

    /*
     * Select ring size to use.  See buffer/README for rationales.
     *
     * Note: if you change the ring size for BAS_BULKREAD, see also
     * SYNC_SCAN_REPORT_INTERVAL in access/heap/syncscan.c.
     */
    match btype {
        BAS_NORMAL => {
            /* if someone asks for NORMAL, just give 'em a "default" object */
            return null_mut();
        }

        BAS_BULKREAD => {
            let mut ring_max_kb: c_int;

            /*
             * The ring always needs to be large enough to allow some
             * separation in time between providing a buffer to the user
             * of the strategy and that buffer being reused. Otherwise the
             * user's pin will prevent reuse of the buffer, even without
             * concurrent activity.
             *
             * We also need to ensure the ring always is large enough for
             * SYNC_SCAN_REPORT_INTERVAL, as noted above.
             *
             * Thus we start out a minimal size and increase the size
             * further if appropriate.
             */
            ring_size_kb = 256;

            /*
             * There's no point in a larger ring if we won't be allowed to
             * pin sufficiently many buffers.  But we never limit to less
             * than the minimal size above.
             */
            /* uint32 * int is computed in uint32, then converted to int */
            ring_max_kb = GetPinLimit().wrapping_mul((BLCKSZ / 1024) as uint32) as c_int;
            ring_max_kb = Max(ring_size_kb, ring_max_kb);

            /*
             * We would like the ring to additionally have space for the
             * configured degree of IO concurrency. While being read in,
             * buffers can obviously not yet be reused.
             *
             * Each IO can be up to io_combine_limit blocks large, and we
             * want to start up to effective_io_concurrency IOs.
             *
             * Note that effective_io_concurrency may be 0, which disables
             * AIO.
             */
            ring_size_kb = ring_size_kb.wrapping_add(
                (BLCKSZ / 1024)
                    .wrapping_mul(io_combine_limit)
                    .wrapping_mul(effective_io_concurrency),
            );

            if ring_size_kb > ring_max_kb {
                ring_size_kb = ring_max_kb;
            }
        }
        BAS_BULKWRITE => {
            ring_size_kb = 16 * 1024;
        }
        BAS_VACUUM => {
            ring_size_kb = 2048;
        }

        _ => {
            elog!(
                ERROR,
                "unrecognized buffer access strategy: %d",
                btype as c_int
            );
            #[allow(unreachable_code)]
            return null_mut(); /* keep compiler quiet */
        }
    }

    GetAccessStrategyWithSize(btype, ring_size_kb)
}

/*
 * GetAccessStrategyWithSize -- create a BufferAccessStrategy object with a
 *		number of buffers equivalent to the passed in size.
 *
 * If the given ring size is 0, no BufferAccessStrategy will be created and
 * the function will return NULL.  ring_size_kb must not be negative.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetAccessStrategyWithSize(
    btype: BufferAccessStrategyType,
    ring_size_kb: c_int,
) -> pg_sys::BufferAccessStrategy {
    let mut ring_buffers: c_int;
    let strategy: BufferAccessStrategy;

    Assert!(ring_size_kb >= 0);

    /* Figure out how many buffers ring_size_kb is */
    /* (the divisor is the constant 8: this division cannot overflow) */
    ring_buffers = ring_size_kb / (BLCKSZ / 1024);

    /* 0 means unlimited, so no BufferAccessStrategy required */
    if ring_buffers == 0 {
        return null_mut();
    }

    /* Cap to 1/8th of shared_buffers */
    ring_buffers = Min(NBuffers / 8, ring_buffers);

    /* NBuffers should never be less than 16, so this shouldn't happen */
    Assert!(ring_buffers > 0);

    /* Allocate the object and initialize all elements to zeroes */
    /* (the int ring_buffers is converted to size_t for the product) */
    strategy = palloc0(
        offset_of!(BufferAccessStrategyData, buffers)
            .wrapping_add((ring_buffers as Size).wrapping_mul(size_of::<Buffer>())),
    ) as BufferAccessStrategy;

    /* Set fields that don't start out zero */
    (*strategy).btype = btype;
    (*strategy).nbuffers = ring_buffers;

    strategy as pg_sys::BufferAccessStrategy
}

/*
 * GetAccessStrategyBufferCount -- an accessor for the number of buffers in
 *		the ring
 *
 * Returns 0 on NULL input to match behavior of GetAccessStrategyWithSize()
 * returning NULL with 0 size.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetAccessStrategyBufferCount(
    strategy: pg_sys::BufferAccessStrategy,
) -> c_int {
    let strategy: BufferAccessStrategy = strategy as BufferAccessStrategy;

    if strategy.is_null() {
        return 0;
    }

    (*strategy).nbuffers
}

/*
 * GetAccessStrategyPinLimit -- get cap of number of buffers that should be pinned
 *
 * When pinning extra buffers to look ahead, users of a ring-based strategy are
 * in danger of pinning too much of the ring at once while performing look-ahead.
 * For some strategies, that means "escaping" from the ring, and in others it
 * means forcing dirty data to disk very frequently with associated WAL
 * flushing.  Since external code has no insight into any of that, allow
 * individual strategy types to expose a clamp that should be applied when
 * deciding on a maximum number of buffers to pin at once.
 *
 * Callers should combine this number with other relevant limits and take the
 * minimum.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetAccessStrategyPinLimit(
    strategy: pg_sys::BufferAccessStrategy,
) -> c_int {
    let strategy: BufferAccessStrategy = strategy as BufferAccessStrategy;

    if strategy.is_null() {
        return NBuffers;
    }

    match (*strategy).btype {
        BAS_BULKREAD => {
            /*
             * Since BAS_BULKREAD uses StrategyRejectBuffer(), dirty buffers
             * shouldn't be a problem and the caller is free to pin up to the
             * entire ring at once.
             */
            (*strategy).nbuffers
        }

        _ => {
            /*
             * Tell caller not to pin more than half the buffers in the ring.
             * This is a trade-off between look ahead distance and deferring
             * writeback and associated WAL traffic.
             */
            (*strategy).nbuffers / 2
        }
    }
}

/*
 * FreeAccessStrategy -- release a BufferAccessStrategy object
 *
 * A simple pfree would do at the moment, but we would prefer that callers
 * don't assume that much about the representation of BufferAccessStrategy.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn FreeAccessStrategy(strategy: pg_sys::BufferAccessStrategy) {
    /* don't crash if called on a "default" strategy */
    if !strategy.is_null() {
        pfree(strategy as *mut c_void);
    }
}

/*
 * GetBufferFromRing -- returns a buffer from the ring, or NULL if the
 *		ring is empty / not usable.
 *
 * The buffer is pinned and marked as owned, using TrackNewBufferPin(), before
 * returning.
 */
unsafe fn GetBufferFromRing(
    strategy: BufferAccessStrategy,
    buf_state: *mut uint64,
) -> *mut BufferDesc {
    let buf: *mut BufferDesc;
    let bufnum: Buffer;
    let mut old_buf_state: uint64;
    let mut local_buf_state: uint64; /* to avoid repeated (de-)referencing */

    /* Advance to next ring slot */
    (*strategy).current = (*strategy).current.wrapping_add(1);
    if (*strategy).current >= (*strategy).nbuffers {
        (*strategy).current = 0;
    }

    /*
     * If the slot hasn't been filled yet, tell the caller to allocate a new
     * buffer with the normal allocation strategy.  He will then fill this
     * slot by calling AddBufferToRing with the new buffer.
     */
    bufnum = *buffers_at(strategy, (*strategy).current);
    if bufnum == InvalidBuffer {
        return null_mut();
    }

    /* (the int bufnum - 1 is converted to the uint32 parameter) */
    buf = GetBufferDescriptor(bufnum.wrapping_sub(1) as uint32);

    /*
     * Check whether the buffer can be used and pin it if so. Do this using a
     * CAS loop, to avoid having to lock the buffer header.
     */
    old_buf_state = pg_atomic_read_u64(&raw mut (*buf).state);
    loop {
        local_buf_state = old_buf_state;

        /*
         * If the buffer is pinned we cannot use it under any circumstances.
         *
         * If usage_count is 0 or 1 then the buffer is fair game (we expect 1,
         * since our own previous usage of the ring element would have left it
         * there, but it might've been decremented by clock-sweep since then).
         * A higher usage_count indicates someone else has touched the buffer,
         * so we shouldn't re-use it.
         */
        if BUF_STATE_GET_REFCOUNT(local_buf_state) != 0
            || BUF_STATE_GET_USAGECOUNT(local_buf_state) > 1
        {
            break;
        }

        /* See equivalent code in PinBuffer() */
        if unlikely(local_buf_state & BM_LOCKED != 0) {
            old_buf_state = WaitBufHdrUnlocked(buf);
            continue;
        }

        /* pin the buffer if the CAS succeeds */
        local_buf_state = local_buf_state.wrapping_add(BUF_REFCOUNT_ONE as uint64);

        if pg_atomic_compare_exchange_u64(
            &raw mut (*buf).state,
            &raw mut old_buf_state,
            local_buf_state,
        ) {
            *buf_state = local_buf_state;

            TrackNewBufferPin(BufferDescriptorGetBuffer(buf));
            return buf;
        }
    }

    /*
     * Tell caller to allocate a new buffer with the normal allocation
     * strategy.  He'll then replace this ring element via AddBufferToRing.
     */
    null_mut()
}

/*
 * AddBufferToRing -- add a buffer to the buffer ring
 */
unsafe fn AddBufferToRing(strategy: BufferAccessStrategy, buf: *mut BufferDesc) {
    *buffers_at(strategy, (*strategy).current) = BufferDescriptorGetBuffer(buf);
}

/*
 * Utility function returning the IOContext of a given BufferAccessStrategy's
 * strategy ring.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn IOContextForStrategy(strategy: pg_sys::BufferAccessStrategy) -> IOContext {
    pg_func!(IOContextForStrategy);
    let strategy: BufferAccessStrategy = strategy as BufferAccessStrategy;

    if strategy.is_null() {
        return IOCONTEXT_NORMAL;
    }

    match (*strategy).btype {
        BAS_NORMAL => {
            /*
             * Currently, GetAccessStrategy() returns NULL for
             * BufferAccessStrategyType BAS_NORMAL, so this case is
             * unreachable.
             */
            pg_unreachable();
        }
        BAS_BULKREAD => return IOCONTEXT_BULKREAD,
        BAS_BULKWRITE => return IOCONTEXT_BULKWRITE,
        BAS_VACUUM => return IOCONTEXT_VACUUM,
        _ => {}
    }

    /* (the enum, an unsigned int, is passed to %d) */
    elog!(
        ERROR,
        "unrecognized BufferAccessStrategyType: %d",
        (*strategy).btype as c_int
    );
    #[allow(unreachable_code)]
    pg_unreachable();
}

/*
 * StrategyRejectBuffer -- consider rejecting a dirty buffer
 *
 * When a nondefault strategy is used, the buffer manager calls this function
 * when it turns out that the buffer selected by StrategyGetBuffer needs to
 * be written out and doing so would require flushing WAL too.  This gives us
 * a chance to choose a different victim.
 *
 * Returns true if buffer manager should ask for a new victim, and false
 * if this buffer should be written and re-used.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn StrategyRejectBuffer(
    strategy: pg_sys::BufferAccessStrategy,
    buf: *mut BufferDesc,
    from_ring: bool,
) -> bool {
    let strategy: BufferAccessStrategy = strategy as BufferAccessStrategy;

    /* We only do this in bulkread mode */
    if (*strategy).btype != BAS_BULKREAD {
        return false;
    }

    /* Don't muck with behavior of normal buffer-replacement strategy */
    if !from_ring || *buffers_at(strategy, (*strategy).current) != BufferDescriptorGetBuffer(buf) {
        return false;
    }

    /*
     * Remove the dirty buffer from the ring; necessary to prevent infinite
     * loop if all ring members are dirty.
     */
    *buffers_at(strategy, (*strategy).current) = InvalidBuffer;

    true
}
