/*-------------------------------------------------------------------------
 *
 * xlogwait.rs
 *	  Implements waiting for WAL operations to reach specific LSNs.
 *
 * Copyright (c) 2025-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/backend/access/transam/xlogwait.rs
 *
 * Ported from xlogwait.c.
 *
 * NOTES
 *		This file implements waiting for WAL operations to reach specific LSNs
 *		on both physical standby and primary servers. The core idea is simple:
 *		every process that wants to wait publishes the LSN it needs to the
 *		shared memory, and the appropriate process (startup on standby,
 *		walreceiver on standby, or WAL writer/backend on primary) wakes it
 *		once that LSN has been reached.
 *
 *		The shared memory used by this module comprises a procInfos
 *		per-backend array with the information of the awaited LSN for each
 *		of the backend processes.  The elements of that array are organized
 *		into pairing heaps (waitersHeap), one for each WaitLSNType, which
 *		allows for very fast finding of the least awaited LSN for each type.
 *
 *		In addition, the least-awaited LSN for each type is cached in the
 *		minWaitedLSN array.  The waiter process publishes information about
 *		itself to the shared memory and waits on the latch until it is woken
 *		up by the appropriate process, standby is promoted, or the postmaster
 *		dies.  Then, it cleans information about itself in the shared memory.
 *
 *		On standby servers:
 *		- After replaying a WAL record, the startup process performs a fast
 *		  path check minWaitedLSN[REPLAY] > replayLSN.  If this check is
 *		  negative, it checks waitersHeap[REPLAY] and wakes up the backends
 *		  whose awaited LSNs are reached.
 *		- After receiving WAL, the walreceiver process performs similar checks
 *		  against the flush and write LSNs, waking up waiters in the FLUSH
 *		  and WRITE heaps, respectively.
 *
 *		On primary servers: After flushing WAL, the WAL writer or backend
 *		process performs a similar check against the flush LSN and wakes up
 *		waiters whose target flush LSNs have been reached.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::{offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::libc::memset;
use pg_sys::*;

pg_check_decl!(GetCurrentLSNForWaitType(_));
pg_check_decl!(WaitLSNWakeup(_, _));
pg_check_decl!(WaitLSNCleanup());
pg_check_decl!(WaitForLSN(_, _, _));

/*
 * static int	waitlsn_cmp(const pairingheap_node *a, const pairingheap_node *b,
 *						void *arg);
 */

#[unsafe(no_mangle)]
pub static mut waitLSNState: *mut WaitLSNState = null_mut();

/* waitLSNState has the type access/xlogwait.h declares */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*const *mut WaitLSNState; 2] =
            [&raw const pg_sys::waitLSNState, &raw const waitLSNState];
    }
};

static mut waitLSNShmemExitRegistered: bool = false;

/*
 * static void WaitLSNShmemRequest(void *arg);
 * static void WaitLSNShmemInit(void *arg);
 * static void WaitLSNShmemExit(int code, Datum arg);
 * static void RegisterWaitLSNShmemExit(void);
 */

#[unsafe(no_mangle)]
pub static WaitLSNShmemCallbacks: ShmemCallbacks = ShmemCallbacks {
    flags: 0,
    request_fn: Some(WaitLSNShmemRequest),
    init_fn: Some(WaitLSNShmemInit),
    attach_fn: None,
    opaque_arg: null_mut(),
};

/* WaitLSNShmemCallbacks has the type storage/subsystems.h declares */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*const ShmemCallbacks; 2] = [
            &raw const pg_sys::WaitLSNShmemCallbacks,
            &raw const WaitLSNShmemCallbacks,
        ];
    }
};

/*
 * Wait event for each WaitLSNType, used with WaitLatch() to report
 * the wait in pg_stat_activity.
 */
/*
 * static const uint32 WaitLSNWaitEvents[] = {
 *	[WAIT_LSN_TYPE_STANDBY_REPLAY] = WAIT_EVENT_WAIT_FOR_WAL_REPLAY,
 *	[WAIT_LSN_TYPE_STANDBY_WRITE] = WAIT_EVENT_WAIT_FOR_WAL_WRITE,
 *	[WAIT_LSN_TYPE_STANDBY_FLUSH] = WAIT_EVENT_WAIT_FOR_WAL_FLUSH,
 *	[WAIT_LSN_TYPE_PRIMARY_FLUSH] = WAIT_EVENT_WAIT_FOR_WAL_FLUSH,
 * };
 *
 * The array's length is one more than the largest designator, as C gives
 * it; elements no designator names are zero.
 */
const WaitLSNWaitEvents_len: usize = {
    let mut n: WaitLSNType = WAIT_LSN_TYPE_STANDBY_REPLAY;
    if WAIT_LSN_TYPE_STANDBY_WRITE > n {
        n = WAIT_LSN_TYPE_STANDBY_WRITE;
    }
    if WAIT_LSN_TYPE_STANDBY_FLUSH > n {
        n = WAIT_LSN_TYPE_STANDBY_FLUSH;
    }
    if WAIT_LSN_TYPE_PRIMARY_FLUSH > n {
        n = WAIT_LSN_TYPE_PRIMARY_FLUSH;
    }
    n as usize + 1
};

static WaitLSNWaitEvents: [uint32; WaitLSNWaitEvents_len] = {
    let mut a: [uint32; WaitLSNWaitEvents_len] = [0; WaitLSNWaitEvents_len];
    a[WAIT_LSN_TYPE_STANDBY_REPLAY as usize] = WAIT_EVENT_WAIT_FOR_WAL_REPLAY as uint32;
    a[WAIT_LSN_TYPE_STANDBY_WRITE as usize] = WAIT_EVENT_WAIT_FOR_WAL_WRITE as uint32;
    a[WAIT_LSN_TYPE_STANDBY_FLUSH as usize] = WAIT_EVENT_WAIT_FOR_WAL_FLUSH as uint32;
    a[WAIT_LSN_TYPE_PRIMARY_FLUSH as usize] = WAIT_EVENT_WAIT_FOR_WAL_FLUSH as uint32;
    a
};

/*
 * StaticAssertDecl(lengthof(WaitLSNWaitEvents) == WAIT_LSN_TYPE_COUNT,
 *				 "WaitLSNWaitEvents must match WaitLSNType enum");
 */
const _: () = assert!(
    WaitLSNWaitEvents_len == WAIT_LSN_TYPE_COUNT as usize,
    "WaitLSNWaitEvents must match WaitLSNType enum"
);

/* &waitLSNState->minWaitedLSN[i] */
#[inline(always)]
unsafe fn minWaitedLSN_at(i: c_int) -> *mut pg_atomic_uint64 {
    (&raw mut (*waitLSNState).minWaitedLSN)
        .cast::<pg_atomic_uint64>()
        .offset(i as isize)
}

/* &waitLSNState->waitersHeap[i] */
#[inline(always)]
unsafe fn waitersHeap_at(i: c_int) -> *mut pairingheap {
    (&raw mut (*waitLSNState).waitersHeap)
        .cast::<pairingheap>()
        .offset(i as isize)
}

/* &waitLSNState->procInfos[i] */
#[inline(always)]
unsafe fn procInfos_at(i: c_int) -> *mut WaitLSNProcInfo {
    (&raw mut (*waitLSNState).procInfos)
        .cast::<WaitLSNProcInfo>()
        .offset(i as isize)
}

/*
 * Get the current LSN for the specified wait type.  Provide memory
 * barrier semantics before getting the value.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetCurrentLSNForWaitType(lsnType: WaitLSNType) -> XLogRecPtr {
    pg_func!(GetCurrentLSNForWaitType);

    /*
     * Assert(lsnType >= 0 && lsnType < WAIT_LSN_TYPE_COUNT): the enum is
     * unsigned, so the first test is always true and is not written.
     */
    Assert!(lsnType < WAIT_LSN_TYPE_COUNT as WaitLSNType);

    /*
     * All of the cases below provide memory barrier semantics:
     * GetWalRcvWriteRecPtr() and GetFlushRecPtr() have explicit barriers,
     * while GetXLogReplayRecPtr() and GetWalRcvFlushRecPtr() use spinlocks.
     */
    match lsnType {
        WAIT_LSN_TYPE_STANDBY_REPLAY => {
            return GetXLogReplayRecPtr(null_mut());
        }

        WAIT_LSN_TYPE_STANDBY_WRITE => {
            let recptr: XLogRecPtr = GetWalRcvWriteRecPtr();
            let replay: XLogRecPtr = GetXLogReplayRecPtr(null_mut());

            /*
             * Use the replay position as a floor.  WAL up to the replay
             * point is already on disk from a base backup, archive
             * restore, or prior streaming, so there is no reason to wait
             * for the walreceiver to re-receive it.
             */
            return Max(recptr, replay);
        }

        WAIT_LSN_TYPE_STANDBY_FLUSH => {
            let recptr: XLogRecPtr = GetWalRcvFlushRecPtr(null_mut(), null_mut());
            let replay: XLogRecPtr = GetXLogReplayRecPtr(null_mut());

            /* Same floor as standby_write; see comment above. */
            return Max(recptr, replay);
        }

        WAIT_LSN_TYPE_PRIMARY_FLUSH => {
            return GetFlushRecPtr(null_mut());
        }

        _ => {}
    }

    /* (the unsigned enum is passed for %d, as the C passes it) */
    elog!(ERROR, "invalid LSN wait type: %d", lsnType as c_int);
    /* pg_unreachable(); */
}

/* Register the shared memory space needed for WaitLSNState. */
#[allow(unused_variables)]
unsafe extern "C" fn WaitLSNShmemRequest(arg: *mut c_void) {
    let mut size: Size;

    size = offset_of!(WaitLSNState, procInfos);
    /* (the int sum is converted to the Size parameter) */
    size = add_size(
        size,
        mul_size(
            MaxBackends.wrapping_add(NUM_AUXILIARY_PROCS) as Size,
            size_of::<WaitLSNProcInfo>(),
        ),
    );
    /* the size_t is converted to the field's ssize_t */
    ShmemRequestStruct!(
        name: c"WaitLSNState".as_ptr(),
        size: size as isize,
        ptr: (&raw mut waitLSNState).cast::<*mut c_void>(),
    );
}

/* Initialize the WaitLSNState in the shared memory. */
#[allow(unused_variables)]
unsafe extern "C" fn WaitLSNShmemInit(arg: *mut c_void) {
    /* Initialize heaps and tracking */
    let mut i: c_int = 0;
    while i < WAIT_LSN_TYPE_COUNT {
        pg_atomic_init_u64(minWaitedLSN_at(i), PG_UINT64_MAX);
        pairingheap_initialize(waitersHeap_at(i), Some(waitlsn_cmp), null_mut());
        i += 1;
    }

    /* Initialize process info array */
    /* (the int sum is converted to size_t for the multiplication) */
    memset(
        (&raw mut (*waitLSNState).procInfos).cast::<c_void>(),
        0,
        (MaxBackends.wrapping_add(NUM_AUXILIARY_PROCS) as usize)
            .wrapping_mul(size_of::<WaitLSNProcInfo>()),
    );
}

/*
 * Comparison function for LSN waiters heaps. Waiting processes are ordered by
 * LSN, so that the waiter with smallest LSN is at the top.
 */
#[allow(unused_variables)]
unsafe extern "C" fn waitlsn_cmp(
    a: *const pairingheap_node,
    b: *const pairingheap_node,
    arg: *mut c_void,
) -> c_int {
    let aproc: *const WaitLSNProcInfo = pairingheap_const_container!(WaitLSNProcInfo, heapNode, a);
    let bproc: *const WaitLSNProcInfo = pairingheap_const_container!(WaitLSNProcInfo, heapNode, b);

    if (*aproc).waitLSN < (*bproc).waitLSN {
        1
    } else if (*aproc).waitLSN > (*bproc).waitLSN {
        -1
    } else {
        0
    }
}

/*
 * Update minimum waited LSN for the specified LSN type
 */
unsafe fn updateMinWaitedLSN(lsnType: WaitLSNType) {
    let mut minWaitedLSN: XLogRecPtr = PG_UINT64_MAX;
    let i: c_int = lsnType as c_int;

    Assert!(i >= 0 && i < WAIT_LSN_TYPE_COUNT);

    if !pairingheap_is_empty(waitersHeap_at(i)) {
        let node: *mut pairingheap_node = pairingheap_first(waitersHeap_at(i));
        let procInfo: *mut WaitLSNProcInfo =
            pairingheap_container!(WaitLSNProcInfo, heapNode, node);

        minWaitedLSN = (*procInfo).waitLSN;
    }
    /* Pairs with pg_atomic_read_membarrier_u64() in WaitLSNWakeup(). */
    pg_atomic_write_membarrier_u64(minWaitedLSN_at(i), minWaitedLSN);
}

/*
 * Add current process to appropriate waiters heap based on LSN type
 */
unsafe fn addLSNWaiter(lsn: XLogRecPtr, lsnType: WaitLSNType) {
    let procInfo: *mut WaitLSNProcInfo = procInfos_at(MyProcNumber);
    let i: c_int = lsnType as c_int;

    Assert!(i >= 0 && i < WAIT_LSN_TYPE_COUNT);

    LWLockAcquire(WaitLSNLock(), LW_EXCLUSIVE);

    (*procInfo).procno = MyProcNumber;
    (*procInfo).waitLSN = lsn;
    (*procInfo).lsnType = lsnType;

    Assert!(!(*procInfo).inHeap);
    pairingheap_add(waitersHeap_at(i), &raw mut (*procInfo).heapNode);
    (*procInfo).inHeap = true;
    updateMinWaitedLSN(lsnType);

    LWLockRelease(WaitLSNLock());

    INJECTION_POINT(c"wait-for-lsn-after-register".as_ptr(), null_mut());
}

/*
 * Remove current process from appropriate waiters heap based on LSN type
 */
unsafe fn deleteLSNWaiter(lsnType: WaitLSNType) {
    let procInfo: *mut WaitLSNProcInfo = procInfos_at(MyProcNumber);
    let i: c_int = lsnType as c_int;

    Assert!(i >= 0 && i < WAIT_LSN_TYPE_COUNT);

    /*
     * Avoid taking WaitLSNLock if a waker has already removed us.  Only this
     * backend can set inHeap; other processes can only clear it.  Therefore
     * false is conclusive, while a stale true is harmless because it is
     * rechecked under WaitLSNLock below.
     */
    if !(*procInfo).inHeap {
        return;
    }

    LWLockAcquire(WaitLSNLock(), LW_EXCLUSIVE);

    Assert!((*procInfo).lsnType == lsnType);

    if (*procInfo).inHeap {
        pairingheap_remove(waitersHeap_at(i), &raw mut (*procInfo).heapNode);
        (*procInfo).inHeap = false;
        updateMinWaitedLSN(lsnType);
    }

    LWLockRelease(WaitLSNLock());
}

/*
 * Size of a static array of procs to wakeup by WaitLSNWakeup() allocated
 * on the stack.  It should be enough to take single iteration for most cases.
 */
/* #define	WAKEUP_PROC_STATIC_ARRAY_SIZE (16) */
const WAKEUP_PROC_STATIC_ARRAY_SIZE: c_int = 16;

/*
 * Remove waiters whose LSN has been reached from the heap and set their
 * latches.  If InvalidXLogRecPtr is given, remove all waiters from the heap
 * and set latches for all waiters.
 *
 * This function first accumulates waiters to wake up into an array, then
 * wakes them up without holding a WaitLSNLock.  The array size is static and
 * equal to WAKEUP_PROC_STATIC_ARRAY_SIZE.  That should be more than enough
 * to wake up all the waiters at once in the vast majority of cases.  However,
 * if there are more waiters, this function will loop to process them in
 * multiple chunks.
 */
unsafe fn wakeupWaiters(lsnType: WaitLSNType, currentLSN: XLogRecPtr) {
    /* uninitialized in the C */
    let mut wakeUpProcs: [ProcNumber; WAKEUP_PROC_STATIC_ARRAY_SIZE as usize] =
        [0; WAKEUP_PROC_STATIC_ARRAY_SIZE as usize];
    let mut numWakeUpProcs: c_int;
    let i: c_int = lsnType as c_int;

    Assert!(i >= 0 && i < WAIT_LSN_TYPE_COUNT);

    loop {
        let mut j: c_int;

        numWakeUpProcs = 0;
        LWLockAcquire(WaitLSNLock(), LW_EXCLUSIVE);

        /*
         * Iterate the waiters heap until we find LSN not yet reached. Record
         * process numbers to wake up, but send wakeups after releasing lock.
         */
        while !pairingheap_is_empty(waitersHeap_at(i)) {
            let node: *mut pairingheap_node = pairingheap_first(waitersHeap_at(i));
            let procInfo: *mut WaitLSNProcInfo;

            /* Get procInfo using appropriate heap node */
            procInfo = pairingheap_container!(WaitLSNProcInfo, heapNode, node);

            if XLogRecPtrIsValid(currentLSN) && (*procInfo).waitLSN > currentLSN {
                break;
            }

            Assert!(numWakeUpProcs < WAKEUP_PROC_STATIC_ARRAY_SIZE);
            /*
             * wakeUpProcs[numWakeUpProcs++] = procInfo->procno;
             *
             * numWakeUpProcs is below WAKEUP_PROC_STATIC_ARRAY_SIZE here: the
             * loop stops when it reaches it.
             */
            *wakeUpProcs.as_mut_ptr().offset(numWakeUpProcs as isize) = (*procInfo).procno;
            numWakeUpProcs += 1;
            let _ = pairingheap_remove_first(waitersHeap_at(i));

            /* Update appropriate flag */
            (*procInfo).inHeap = false;

            if numWakeUpProcs == WAKEUP_PROC_STATIC_ARRAY_SIZE {
                break;
            }
        }

        updateMinWaitedLSN(lsnType);
        LWLockRelease(WaitLSNLock());

        /*
         * Set latches for processes whose waited LSNs have been reached.
         * Since SetLatch() is a time-consuming operation, we do this outside
         * of WaitLSNLock. This is safe because procLatch is never freed, so
         * at worst we may set a latch for the wrong process or for no process
         * at all, which is harmless.
         */
        j = 0;
        while j < numWakeUpProcs {
            SetLatch(
                &raw mut (*GetPGProcByNumber(*wakeUpProcs.as_ptr().offset(j as isize))).procLatch,
            );
            j += 1;
        }

        if numWakeUpProcs != WAKEUP_PROC_STATIC_ARRAY_SIZE {
            break;
        }
    }
}

/*
 * Wake up processes waiting for LSN to reach currentLSN
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn WaitLSNWakeup(lsnType: WaitLSNType, currentLSN: XLogRecPtr) {
    let i: c_int = lsnType as c_int;

    Assert!(i >= 0 && i < WAIT_LSN_TYPE_COUNT);

    /*
     * Fast path check.  Skip if currentLSN is InvalidXLogRecPtr, which means
     * "wake all waiters" (e.g., during promotion when recovery ends). Pairs
     * with pg_atomic_write_membarrier_u64() in updateMinWaitedLSN().
     */
    if XLogRecPtrIsValid(currentLSN)
        && pg_atomic_read_membarrier_u64(minWaitedLSN_at(i)) > currentLSN
    {
        return;
    }

    wakeupWaiters(lsnType, currentLSN);
}

/*
 * Clean up any LSN wait state for the current process.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn WaitLSNCleanup() {
    /*
     * deleteLSNWaiter() starts with the same lockless inHeap check, so
     * calling it unconditionally costs nothing when this process isn't
     * waiting.  Its lsnType is then unused, and reading it is harmless in any
     * case: an entry that was never used is zeroed, which is a valid
     * WaitLSNType.
     */
    if !waitLSNState.is_null() {
        deleteLSNWaiter((*procInfos_at(MyProcNumber)).lsnType);
    }
}

/*
 * Exit callback to clean up any LSN wait state left behind if this process
 * exits while waiting.  Transaction abort paths call WaitLSNCleanup()
 * directly.
 */
#[allow(unused_variables)]
unsafe extern "C" fn WaitLSNShmemExit(code: c_int, arg: Datum) {
    WaitLSNCleanup();
}

/*
 * Register shared-memory exit cleanup once per process.  A backend may
 * execute WAIT FOR LSN more than once.
 */
unsafe fn RegisterWaitLSNShmemExit() {
    if !waitLSNShmemExitRegistered {
        on_shmem_exit(Some(WaitLSNShmemExit), 0 as Datum);
        waitLSNShmemExitRegistered = true;
    }
}

/*
 * Check if the given LSN type requires recovery to be in progress.
 * Standby wait types (replay, write, flush) require recovery;
 * primary wait types (flush) do not.
 */
#[inline]
fn WaitLSNTypeRequiresRecovery(t: WaitLSNType) -> bool {
    t == WAIT_LSN_TYPE_STANDBY_REPLAY
        || t == WAIT_LSN_TYPE_STANDBY_WRITE
        || t == WAIT_LSN_TYPE_STANDBY_FLUSH
}

/*
 * Wait using MyLatch till the given LSN is reached, the replica gets
 * promoted, or the postmaster dies.
 *
 * Returns WAIT_LSN_RESULT_SUCCESS if target LSN was reached.
 * Returns WAIT_LSN_RESULT_NOT_IN_RECOVERY if run not in recovery,
 * or replica got promoted before the target LSN reached.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn WaitForLSN(
    lsnType: WaitLSNType,
    targetLSN: XLogRecPtr,
    timeout: c_int,
) -> WaitLSNResult {
    pg_func!(WaitForLSN);
    let mut currentLSN: XLogRecPtr;
    let procInfo: *mut WaitLSNProcInfo;
    let mut endtime: TimestampTz = 0;
    let mut wake_events: c_int = WL_LATCH_SET | WL_POSTMASTER_DEATH;

    /* Shouldn't be called when shmem isn't initialized */
    Assert!(!waitLSNState.is_null());

    /* Should have a valid proc number */
    Assert!(MyProcNumber >= 0 && MyProcNumber < MaxBackends.wrapping_add(NUM_AUXILIARY_PROCS));

    procInfo = procInfos_at(MyProcNumber);

    /*
     * Ensure cleanup is registered before publishing our waiter entry.
     * on_shmem_exit callbacks run in reverse registration order, so this
     * callback runs before the earlier-registered ProcKill() and removes the
     * entry before our PGPROC slot can be reused.
     */
    RegisterWaitLSNShmemExit();

    if timeout > 0 {
        /* (the int timeout is converted to the int64 parameter) */
        endtime = TimestampTzPlusMilliseconds(GetCurrentTimestamp(), timeout as int64);
        wake_events |= WL_TIMEOUT;
    }

    /*
     * Add our process to the waiters heap.  It might happen that target LSN
     * gets reached before we do.  The check at the beginning of the loop
     * below prevents the race condition.
     */
    addLSNWaiter(targetLSN, lsnType);

    loop {
        let rc: c_int;
        let mut delay_ms: c_long = -1;

        /* Get current LSN for the wait type */
        currentLSN = GetCurrentLSNForWaitType(lsnType);

        /* Check that recovery is still in-progress */
        if WaitLSNTypeRequiresRecovery(lsnType) && !RecoveryInProgress() {
            /*
             * Recovery has ended, but check if target LSN was already
             * reached.
             */
            deleteLSNWaiter(lsnType);

            /*
             * Recovery may have advanced the current position after
             * currentLSN was read above.  Once RecoveryInProgress() returns
             * false, the final position is stable, so read it again before
             * deciding whether promotion reached the target.
             */
            currentLSN = GetCurrentLSNForWaitType(lsnType);

            if PromoteIsTriggered() && targetLSN <= currentLSN {
                return WAIT_LSN_RESULT_SUCCESS;
            }
            return WAIT_LSN_RESULT_NOT_IN_RECOVERY;
        } else {
            /* Check if the waited LSN has been reached */
            if targetLSN <= currentLSN {
                break;
            }
        }

        CHECK_FOR_INTERRUPTS();

        /*
         * The target is not reached.  Normally we remain in the waiters heap
         * and can sleep again.  A wakeup can become stale, however, if the
         * position moves backwards after the waker removed us.  That happens
         * with the walreceiver-tracked positions: when streaming starts on a
         * new timeline, or after receiveStart was reset,
         * RequestXLogStreaming() re-seeds writtenUpto and flushedUpto with
         * the requested start position, which can be below what was published
         * before.  Re-register in that case and reread the position, since an
         * advance between the previous read and the re-add could not have
         * woken us.
         *
         * A wakeup that goes stale again sends us around the loop once more,
         * so interrupts are processed before we re-register: however often
         * that repeats, the wait stays cancellable.  Repeating requires a
         * fresh wakeup, hence the position reaching the target and falling
         * back below it, so it follows streaming restarts rather than burning
         * CPU.  The deadline is checked on every iteration that goes on to
         * sleep, which is the only place it matters.
         *
         * It is safe to read inHeap without the lock because only this
         * process sets it true.  If a waker clears it concurrently, it also
         * sets our latch, so we will recheck and re-register if necessary.
         */
        if !(*procInfo).inHeap {
            addLSNWaiter(targetLSN, lsnType);
            continue;
        }

        if timeout > 0 {
            delay_ms = TimestampDifferenceMilliseconds(GetCurrentTimestamp(), endtime);
            if delay_ms <= 0 {
                break;
            }
        }

        /* (WaitLSNWaitEvents[lsnType] is read through a pointer, unchecked, as in the C) */
        rc = WaitLatch(
            MyLatch,
            wake_events,
            delay_ms,
            *WaitLSNWaitEvents.as_ptr().add(lsnType as usize),
        );

        /*
         * Emergency bailout if postmaster has died.  This is to avoid the
         * necessity for manual cleanup of all postmaster children.
         */
        if (rc & WL_POSTMASTER_DEATH) != 0 {
            ereport!(
                FATAL,
                errcode(ERRCODE_ADMIN_SHUTDOWN),
                errmsg!("terminating connection due to unexpected postmaster exit"),
                errcontext!("while waiting for LSN")
            );
        }

        ResetLatch(MyLatch);
    }

    /*
     * A progress waker, such as the startup process during WAL replay, may
     * already have removed this waiter through WaitLSNWakeup() before setting
     * its latch.  The inHeap flag makes this cleanup safe whether or not the
     * entry remains in the heap.
     */
    deleteLSNWaiter(lsnType);

    /*
     * If we didn't reach the target LSN, we must be exited by timeout.
     */
    if targetLSN > currentLSN {
        return WAIT_LSN_RESULT_TIMEOUT;
    }

    WAIT_LSN_RESULT_SUCCESS
}
