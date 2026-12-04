/*-------------------------------------------------------------------------
 *
 * walreceiverfuncs.rs
 *
 * This file contains functions used by the startup process to communicate
 * with the walreceiver process. Functions implementing walreceiver itself
 * are in walreceiver.c.
 *
 * Portions Copyright (c) 2010-2026, PostgreSQL Global Development Group
 *
 *
 * IDENTIFICATION
 *	  src/backend/replication/walreceiverfuncs.rs
 *
 * Ported from walreceiverfuncs.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::size_of;
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(WalRcvRunning());
pg_check_decl!(WalRcvGetState());
pg_check_decl!(WalRcvStreaming());
pg_check_decl!(ShutdownWalRcv());
pg_check_decl!(RequestXLogStreaming(_, _, _, _, _));
pg_check_decl!(GetWalRcvFlushRecPtr(_, _));
pg_check_decl!(GetWalRcvWriteRecPtr());
pg_check_decl!(GetReplicationApplyDelay());
pg_check_decl!(GetReplicationTransferLatency());

#[unsafe(no_mangle)]
pub static mut WalRcv: *mut WalRcvData = null_mut();

/* WalRcv has the type replication/walreceiver.h declares */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut *mut WalRcvData; 2] = [&raw mut pg_sys::WalRcv, &raw mut WalRcv];
    }
};

/*
 * static void WalRcvShmemRequest(void *arg);
 * static void WalRcvShmemInit(void *arg);
 */

#[unsafe(no_mangle)]
pub static WalRcvShmemCallbacks: ShmemCallbacks = ShmemCallbacks {
    flags: 0,
    request_fn: Some(WalRcvShmemRequest),
    init_fn: Some(WalRcvShmemInit),
    attach_fn: None,
    opaque_arg: null_mut(),
};

/* WalRcvShmemCallbacks has the type storage/subsystems.h declares */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*const ShmemCallbacks; 2] = [
            &raw const pg_sys::WalRcvShmemCallbacks,
            &raw const WalRcvShmemCallbacks,
        ];
    }
};

/*
 * How long to wait for walreceiver to start up after requesting
 * postmaster to launch it. In seconds.
 */
const WALRCV_STARTUP_TIMEOUT: c_int = 10;

/* Register shared memory space needed by walreceiver */
unsafe extern "C" fn WalRcvShmemRequest(_arg: *mut c_void) {
    ShmemRequestStruct!(
        name: c"Wal Receiver Ctl".as_ptr(),
        size: size_of::<WalRcvData>() as isize,
        ptr: (&raw mut WalRcv).cast::<*mut c_void>(),
    );
}

/* Initialize walreceiver-related shared memory */
unsafe extern "C" fn WalRcvShmemInit(_arg: *mut c_void) {
    MemSet(WalRcv, 0, size_of::<WalRcvData>());
    (*WalRcv).walRcvState = WALRCV_STOPPED;
    ConditionVariableInit(&raw mut (*WalRcv).walRcvStoppedCV);
    SpinLockInit(&raw mut (*WalRcv).mutex);
    pg_atomic_init_u64(&raw mut (*WalRcv).writtenUpto, 0);
    (*WalRcv).procno = INVALID_PROC_NUMBER;
}

/* Is walreceiver running (or starting up)? */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn WalRcvRunning() -> bool {
    let walrcv: *mut WalRcvData = WalRcv;
    let mut state: WalRcvState;
    let startTime: pg_time_t;

    SpinLockAcquire(&raw mut (*walrcv).mutex);

    state = (*walrcv).walRcvState;
    startTime = (*walrcv).startTime;

    SpinLockRelease(&raw mut (*walrcv).mutex);

    /*
     * If it has taken too long for walreceiver to start up, give up. Setting
     * the state to STOPPED ensures that if walreceiver later does start up
     * after all, it will see that it's not supposed to be running and die
     * without doing anything.
     */
    if state == WALRCV_STARTING {
        let now: pg_time_t = time(null_mut()) as pg_time_t;

        if now.wrapping_sub(startTime) > WALRCV_STARTUP_TIMEOUT as pg_time_t {
            let mut stopped: bool = false;

            SpinLockAcquire(&raw mut (*walrcv).mutex);
            if (*walrcv).walRcvState == WALRCV_STARTING {
                /* state = walrcv->walRcvState = WALRCV_STOPPED; */
                (*walrcv).walRcvState = WALRCV_STOPPED;
                state = WALRCV_STOPPED;
                stopped = true;
            }
            SpinLockRelease(&raw mut (*walrcv).mutex);

            if stopped {
                ConditionVariableBroadcast(&raw mut (*walrcv).walRcvStoppedCV);
            }
        }
    }

    /* if (state != WALRCV_STOPPED) return true; else return false; */
    state != WALRCV_STOPPED
}

/* Return the state of the walreceiver. */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn WalRcvGetState() -> WalRcvState {
    let walrcv: *mut WalRcvData = WalRcv;
    let state: WalRcvState;

    SpinLockAcquire(&raw mut (*walrcv).mutex);
    state = (*walrcv).walRcvState;
    SpinLockRelease(&raw mut (*walrcv).mutex);

    state
}

/*
 * Is walreceiver running and streaming (or at least attempting to connect,
 * or starting up)?
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn WalRcvStreaming() -> bool {
    let walrcv: *mut WalRcvData = WalRcv;
    let mut state: WalRcvState;
    let startTime: pg_time_t;

    SpinLockAcquire(&raw mut (*walrcv).mutex);

    state = (*walrcv).walRcvState;
    startTime = (*walrcv).startTime;

    SpinLockRelease(&raw mut (*walrcv).mutex);

    /*
     * If it has taken too long for walreceiver to start up, give up. Setting
     * the state to STOPPED ensures that if walreceiver later does start up
     * after all, it will see that it's not supposed to be running and die
     * without doing anything.
     */
    if state == WALRCV_STARTING {
        let now: pg_time_t = time(null_mut()) as pg_time_t;

        if now.wrapping_sub(startTime) > WALRCV_STARTUP_TIMEOUT as pg_time_t {
            let mut stopped: bool = false;

            SpinLockAcquire(&raw mut (*walrcv).mutex);
            if (*walrcv).walRcvState == WALRCV_STARTING {
                /* state = walrcv->walRcvState = WALRCV_STOPPED; */
                (*walrcv).walRcvState = WALRCV_STOPPED;
                state = WALRCV_STOPPED;
                stopped = true;
            }
            SpinLockRelease(&raw mut (*walrcv).mutex);

            if stopped {
                ConditionVariableBroadcast(&raw mut (*walrcv).walRcvStoppedCV);
            }
        }
    }

    /* if (...) return true; else return false; */
    state == WALRCV_STREAMING
        || state == WALRCV_STARTING
        || state == WALRCV_CONNECTING
        || state == WALRCV_RESTARTING
}

/*
 * Stop walreceiver (if running) and wait for it to die.
 * Executed by the Startup process.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ShutdownWalRcv() {
    let walrcv: *mut WalRcvData = WalRcv;
    let mut walrcvpid: pid_t = 0;
    let mut stopped: bool = false;

    /*
     * Request walreceiver to stop. Walreceiver will switch to WALRCV_STOPPED
     * mode once it's finished, and will also request postmaster to not
     * restart itself.
     */
    SpinLockAcquire(&raw mut (*walrcv).mutex);
    match (*walrcv).walRcvState {
        WALRCV_STOPPED => {}
        WALRCV_STARTING => {
            (*walrcv).walRcvState = WALRCV_STOPPED;
            stopped = true;
        }

        WALRCV_CONNECTING | WALRCV_STREAMING | WALRCV_WAITING | WALRCV_RESTARTING => {
            (*walrcv).walRcvState = WALRCV_STOPPING;
            /* pg_fallthrough; (the WALRCV_STOPPING case's code, duplicated) */
            walrcvpid = (*walrcv).pid;
        }
        WALRCV_STOPPING => {
            walrcvpid = (*walrcv).pid;
        }
        /* (no other value: the C's switch has no default) */
        _ => {}
    }
    SpinLockRelease(&raw mut (*walrcv).mutex);

    /* Unnecessary but consistent. */
    if stopped {
        ConditionVariableBroadcast(&raw mut (*walrcv).walRcvStoppedCV);
    }

    /*
     * Signal walreceiver process if it was still running.
     */
    if walrcvpid != 0 {
        kill(walrcvpid, SIGTERM);
    }

    /*
     * Wait for walreceiver to acknowledge its death by setting state to
     * WALRCV_STOPPED.
     */
    ConditionVariablePrepareToSleep(&raw mut (*walrcv).walRcvStoppedCV);
    while WalRcvRunning() {
        ConditionVariableSleep(
            &raw mut (*walrcv).walRcvStoppedCV,
            WAIT_EVENT_WAL_RECEIVER_EXIT,
        );
    }
    ConditionVariableCancelSleep();
}

/*
 * Request postmaster to start walreceiver.
 *
 * "recptr" indicates the position where streaming should begin.  "conninfo"
 * is a libpq connection string to use.  "slotname" is, optionally, the name
 * of a replication slot to acquire.  "create_temp_slot" indicates to create
 * a temporary slot when no "slotname" is given.
 *
 * WAL receivers do not directly load GUC parameters used for the connection
 * to the primary, and rely on the values passed down by the caller of this
 * routine instead.  Hence, the addition of any new parameters should happen
 * through this code path.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RequestXLogStreaming(
    tli: TimeLineID,
    mut recptr: XLogRecPtr,
    conninfo: *const c_char,
    slotname: *const c_char,
    create_temp_slot: bool,
) {
    let walrcv: *mut WalRcvData = WalRcv;
    let mut launch: bool = false;
    let now: pg_time_t = time(null_mut()) as pg_time_t;
    let walrcv_proc: ProcNumber;

    /*
     * We always start at the beginning of the segment. That prevents a broken
     * segment (i.e., with no records in the first half of a segment) from
     * being created by XLOG streaming, which might cause trouble later on if
     * the segment is e.g archived.
     */
    if XLogSegmentOffset(recptr, wal_segment_size) != 0 {
        /* (the offset is below recptr: no wrap) */
        recptr = recptr.wrapping_sub(XLogSegmentOffset(recptr, wal_segment_size));
    }

    SpinLockAcquire(&raw mut (*walrcv).mutex);

    /* It better be stopped if we try to restart it */
    Assert!((*walrcv).walRcvState == WALRCV_STOPPED || (*walrcv).walRcvState == WALRCV_WAITING);

    /*
     * Use configured replication slot if present, and ignore the value of
     * create_temp_slot as the slot name should be persistent.  Otherwise, use
     * create_temp_slot to determine whether this WAL receiver should create a
     * temporary slot by itself and use it, or not.
     */
    if !slotname.is_null() && *slotname.offset(0) != 0 {
        strlcpy(
            (&raw mut (*walrcv).slotname).cast::<c_char>(),
            slotname,
            NAMEDATALEN as _,
        );
        (*walrcv).is_temp_slot = false;
    } else {
        *(&raw mut (*walrcv).slotname).cast::<c_char>() = 0;
        (*walrcv).is_temp_slot = create_temp_slot;
    }

    /*
     * While waiting for instructions, the WAL receiver uses the same
     * connection, so do not clobber the user-visible conninfo already saved.
     */
    if (*walrcv).walRcvState == WALRCV_STOPPED {
        launch = true;
        (*walrcv).walRcvState = WALRCV_STARTING;

        if !conninfo.is_null() {
            strlcpy(
                (&raw mut (*walrcv).conninfo).cast::<c_char>(),
                conninfo,
                MAXCONNINFO as _,
            );
        } else {
            *(&raw mut (*walrcv).conninfo).cast::<c_char>() = 0;
        }
    } else {
        (*walrcv).walRcvState = WALRCV_RESTARTING;
    }
    (*walrcv).startTime = now;

    /*
     * If this is the first startup of walreceiver (on this timeline),
     * initialize flushedUpto and latestChunkStart to the starting point.
     */
    if !XLogRecPtrIsValid((*walrcv).receiveStart) || (*walrcv).receivedTLI != tli {
        (*walrcv).flushedUpto = recptr;
        (*walrcv).receivedTLI = tli;
        (*walrcv).latestChunkStart = recptr;

        /*
         * Pairs with pg_atomic_read_membarrier_u64() in
         * GetWalRcvWriteRecPtr().
         */
        pg_atomic_write_membarrier_u64(&raw mut (*walrcv).writtenUpto, recptr);
    }
    (*walrcv).receiveStart = recptr;
    (*walrcv).receiveStartTLI = tli;

    walrcv_proc = (*walrcv).procno;

    SpinLockRelease(&raw mut (*walrcv).mutex);

    if launch {
        SendPostmasterSignal(PMSIGNAL_START_WALRECEIVER);
    } else if walrcv_proc != INVALID_PROC_NUMBER {
        SetLatch(&raw mut (*GetPGProcByNumber(walrcv_proc)).procLatch);
    }
}

/*
 * Returns the last+1 byte position that walreceiver has flushed.
 *
 * Optionally, returns the previous chunk start, that is the first byte
 * written in the most recent walreceiver flush cycle.  Callers not
 * interested in that value may pass NULL for latestChunkStart. Same for
 * receiveTLI.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetWalRcvFlushRecPtr(
    latestChunkStart: *mut XLogRecPtr,
    receiveTLI: *mut TimeLineID,
) -> XLogRecPtr {
    let walrcv: *mut WalRcvData = WalRcv;
    let recptr: XLogRecPtr;

    SpinLockAcquire(&raw mut (*walrcv).mutex);
    recptr = (*walrcv).flushedUpto;
    if !latestChunkStart.is_null() {
        *latestChunkStart = (*walrcv).latestChunkStart;
    }
    if !receiveTLI.is_null() {
        *receiveTLI = (*walrcv).receivedTLI;
    }
    SpinLockRelease(&raw mut (*walrcv).mutex);

    recptr
}

/*
 * Returns the last+1 byte position that walreceiver has written.
 *
 * Use pg_atomic_read_membarrier_u64() to ensure that callers see up-to-date
 * shared memory state, matching the barrier semantics provided by the
 * spinlock in GetWalRcvFlushRecPtr() and other LSN-position functions.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetWalRcvWriteRecPtr() -> XLogRecPtr {
    let walrcv: *mut WalRcvData = WalRcv;

    pg_atomic_read_membarrier_u64(&raw mut (*walrcv).writtenUpto)
}

/*
 * Returns the replication apply delay in ms or -1
 * if the apply delay info is not available
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetReplicationApplyDelay() -> c_int {
    let walrcv: *mut WalRcvData = WalRcv;
    let receivePtr: XLogRecPtr;
    let replayPtr: XLogRecPtr;
    let chunkReplayStartTime: TimestampTz;

    SpinLockAcquire(&raw mut (*walrcv).mutex);
    receivePtr = (*walrcv).flushedUpto;
    SpinLockRelease(&raw mut (*walrcv).mutex);

    replayPtr = GetXLogReplayRecPtr(null_mut());

    if receivePtr == replayPtr {
        return 0;
    }

    chunkReplayStartTime = GetCurrentChunkReplayStartTime();

    if chunkReplayStartTime == 0 {
        return -1;
    }

    /* (the long is converted to the int result) */
    TimestampDifferenceMilliseconds(chunkReplayStartTime, GetCurrentTimestamp()) as c_int
}

/*
 * Returns the network latency in ms, note that this includes any
 * difference in clock settings between the servers, as well as timezone.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetReplicationTransferLatency() -> c_int {
    let walrcv: *mut WalRcvData = WalRcv;
    let lastMsgSendTime: TimestampTz;
    let lastMsgReceiptTime: TimestampTz;

    SpinLockAcquire(&raw mut (*walrcv).mutex);
    lastMsgSendTime = (*walrcv).lastMsgSendTime;
    lastMsgReceiptTime = (*walrcv).lastMsgReceiptTime;
    SpinLockRelease(&raw mut (*walrcv).mutex);

    /* (the long is converted to the int result) */
    TimestampDifferenceMilliseconds(lastMsgSendTime, lastMsgReceiptTime) as c_int
}
