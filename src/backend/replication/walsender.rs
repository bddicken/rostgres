/*-------------------------------------------------------------------------
 *
 * walsender.rs
 *
 * The WAL sender process (walsender) is new as of Postgres 9.0. It takes
 * care of sending XLOG from the primary server to a single recipient.
 * (Note that there can be more than one walsender process concurrently.)
 * It is started by the postmaster when the walreceiver of a standby server
 * connects to the primary server and requests XLOG streaming replication.
 *
 * A walsender is similar to a regular backend, ie. there is a one-to-one
 * relationship between a connection and a walsender process, but instead
 * of processing SQL queries, it understands a small set of special
 * replication-mode commands. The START_REPLICATION command begins streaming
 * WAL to the client. While streaming, the walsender keeps reading XLOG
 * records from the disk and sends them to the standby server over the
 * COPY protocol, until either side ends the replication by exiting COPY
 * mode (or until the connection is closed).
 *
 * Normal termination is by SIGTERM, which instructs the walsender to
 * close the connection and exit(0) at the next convenient moment. Emergency
 * termination is by SIGQUIT; like any backend, the walsender will simply
 * abort and exit on SIGQUIT. A close of the connection and a FATAL error
 * are treated as not a crash but approximately normal termination;
 * the walsender will exit quickly without sending any more XLOG records.
 *
 * If the server is shut down, checkpointer sends us
 * PROCSIG_WALSND_INIT_STOPPING after all regular backends have exited.  If
 * the backend is idle or runs an SQL query this causes the backend to
 * shutdown, if logical replication is in progress all existing WAL records
 * are processed followed by a shutdown.  Otherwise this causes the walsender
 * to switch to the "stopping" state. In this state, the walsender will reject
 * any further replication commands. The checkpointer begins the shutdown
 * checkpoint once all walsenders are confirmed as stopping. When the shutdown
 * checkpoint finishes, the postmaster sends us SIGUSR2. This instructs
 * walsender to send any outstanding WAL, including the shutdown checkpoint
 * record, wait for it to be replicated to the standby, and then exit.
 * This waiting time can be limited by the wal_sender_shutdown_timeout
 * parameter.
 *
 *
 * Portions Copyright (c) 2010-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/backend/replication/walsender.rs
 *
 * Ported from walsender.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::{MaybeUninit, offset_of, size_of, zeroed};
use core::ptr::{null, null_mut, read_volatile, write_volatile};

use pg_sys::cconv::double_to_int64_as_c;
use pg_sys::libc::{ENOENT, errno, memcpy, memset, strcmp, strlen};
use pg_sys::*;

pg_check_decl!(InitWalSender());
pg_check_decl!(WalSndErrorCleanup());
pg_check_decl!(PhysicalWakeupLogicalWalSnd());
pg_check_decl!(exec_replication_command(_));
pg_check_decl!(GetStandbyFlushRecPtr(_));
pg_check_decl!(WalSndRqstFileReload());
pg_check_decl!(HandleWalSndInitStopping());
pg_check_decl!(WalSndSignals());
pg_check_decl!(WalSndWakeup(_, _));
pg_check_decl!(WalSndInitStopping());
pg_check_decl!(WalSndWaitStopping());
pg_check_decl!(WalSndSetState(_));
pg_check_decl!(pg_stat_get_wal_senders(_));

/* Minimum interval used by walsender for stats flushes, in ms */
/* #define WALSENDER_STATS_FLUSH_INTERVAL 1000: an int */
const WALSENDER_STATS_FLUSH_INTERVAL: c_int = 1000;

/*
 * Maximum data payload in a WAL data message.  Must be >= XLOG_BLCKSZ.
 *
 * We don't have a good idea of what a good value would be; there's some
 * overhead per message in both walsender and walreceiver, but on the other
 * hand sending large batches makes walsender less responsive to signals
 * because signals are checked only between messages.  128kB (with
 * default 8k blocks) seems like a reasonable guess for now.
 */
/* #define MAX_SEND_SIZE (XLOG_BLCKSZ * 16): an int */
const MAX_SEND_SIZE: c_int = XLOG_BLCKSZ as c_int * 16;

/* Array of WalSnds in shared memory */
#[unsafe(no_mangle)]
pub static mut WalSndCtl: *mut WalSndCtlData = null_mut();

/*
 * static void WalSndShmemRequest(void *arg);
 * static void WalSndShmemInit(void *arg);
 */

#[unsafe(no_mangle)]
pub static WalSndShmemCallbacks: ShmemCallbacks = ShmemCallbacks {
    flags: 0,
    request_fn: Some(WalSndShmemRequest),
    init_fn: Some(WalSndShmemInit),
    attach_fn: None,
    opaque_arg: null_mut(),
};

/* My slot in the shared memory array */
#[unsafe(no_mangle)]
pub static mut MyWalSnd: *mut WalSnd = null_mut();

/* Global state */
#[unsafe(no_mangle)]
pub static mut am_walsender: bool = false; /* Am I a walsender process? */
/* Am I cascading WAL to another standby? */
#[unsafe(no_mangle)]
pub static mut am_cascading_walsender: bool = false;
#[unsafe(no_mangle)]
pub static mut am_db_walsender: bool = false; /* Connected to a database? */

/* GUC variables */
/* the maximum number of concurrent walsenders */
#[unsafe(no_mangle)]
pub static mut max_wal_senders: c_int = 10;
/* maximum time to send one WAL data message */
#[unsafe(no_mangle)]
pub static mut wal_sender_timeout: c_int = 60 * 1000;

/* maximum time to wait during shutdown for WAL replication */
#[unsafe(no_mangle)]
pub static mut wal_sender_shutdown_timeout: c_int = -1;

#[unsafe(no_mangle)]
pub static mut log_replication_commands: bool = false;

/*
 * State for WalSndWakeupRequest
 */
#[unsafe(no_mangle)]
pub static mut wake_wal_senders: bool = false;

/* the exported variables have the types the headers declare */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut *mut WalSndCtlData; 2] = [&raw mut pg_sys::WalSndCtl, &raw mut WalSndCtl];
        let _: [*const ShmemCallbacks; 2] = [
            &raw const pg_sys::WalSndShmemCallbacks,
            &raw const WalSndShmemCallbacks,
        ];
        let _: [*mut *mut WalSnd; 2] = [&raw mut pg_sys::MyWalSnd, &raw mut MyWalSnd];
        let _: [*mut bool; 10] = [
            &raw mut pg_sys::am_walsender,
            &raw mut am_walsender,
            &raw mut pg_sys::am_cascading_walsender,
            &raw mut am_cascading_walsender,
            &raw mut pg_sys::am_db_walsender,
            &raw mut am_db_walsender,
            &raw mut pg_sys::log_replication_commands,
            &raw mut log_replication_commands,
            &raw mut pg_sys::wake_wal_senders,
            &raw mut wake_wal_senders,
        ];
        let _: [*mut c_int; 6] = [
            &raw mut pg_sys::max_wal_senders,
            &raw mut max_wal_senders,
            &raw mut pg_sys::wal_sender_timeout,
            &raw mut wal_sender_timeout,
            &raw mut pg_sys::wal_sender_shutdown_timeout,
            &raw mut wal_sender_shutdown_timeout,
        ];
    }
};

/*
 * xlogreader used for replication.  Note that a WAL sender doing physical
 * replication does not need xlogreader to read WAL, but it needs one to
 * keep a state of its work.
 */
static mut xlogreader: *mut XLogReaderState = null_mut();

/*
 * If the UPLOAD_MANIFEST command is used to provide a backup manifest in
 * preparation for an incremental backup, uploaded_manifest will be point
 * to an object containing information about its contexts, and
 * uploaded_manifest_mcxt will point to the memory context that contains
 * that object and all of its subordinate data. Otherwise, both values will
 * be NULL.
 */
static mut uploaded_manifest: *mut IncrementalBackupInfo = null_mut();
static mut uploaded_manifest_mcxt: MemoryContext = null_mut();

/*
 * These variables keep track of the state of the timeline we're currently
 * sending. sendTimeLine identifies the timeline. If sendTimeLineIsHistoric,
 * the timeline is not the latest timeline on this server, and the server's
 * history forked off from that timeline at sendTimeLineValidUpto.
 */
static mut sendTimeLine: TimeLineID = 0;
static mut sendTimeLineNextTLI: TimeLineID = 0;
static mut sendTimeLineIsHistoric: bool = false;
static mut sendTimeLineValidUpto: XLogRecPtr = InvalidXLogRecPtr as XLogRecPtr;

/*
 * How far have we sent WAL already? This is also advertised in
 * MyWalSnd->sentPtr.  (Actually, this is the next WAL location to send.)
 */
static mut sentPtr: XLogRecPtr = InvalidXLogRecPtr as XLogRecPtr;

/* Buffers for constructing outgoing messages and processing reply messages. */
/* uninitialized in the C: zero */
static mut output_message: StringInfoData = StringInfoData {
    data: null_mut(),
    len: 0,
    maxlen: 0,
    cursor: 0,
};
static mut reply_message: StringInfoData = StringInfoData {
    data: null_mut(),
    len: 0,
    maxlen: 0,
    cursor: 0,
};
static mut tmpbuf: StringInfoData = StringInfoData {
    data: null_mut(),
    len: 0,
    maxlen: 0,
    cursor: 0,
};

/* Timestamp of last ProcessRepliesIfAny(). */
static mut last_processing: TimestampTz = 0;

/*
 * Timestamp of last ProcessRepliesIfAny() that saw a reply from the
 * standby. Set to 0 if wal_sender_timeout doesn't need to be active.
 */
static mut last_reply_timestamp: TimestampTz = 0;

/* Have we sent a heartbeat message asking for reply, since last reply? */
static mut waiting_for_ping_response: bool = false;

/* Timestamp when walsender received the shutdown request */
static mut shutdown_request_timestamp: TimestampTz = 0;

/*
 * Set after queueing the CommandComplete message that ends WAL streaming
 * during shutdown. This prevents WalSndDone() and WalSndDoneImmediate()
 * from queueing the same message twice.
 */
static mut shutdown_stream_done_queued: bool = false;

/*
 * While streaming WAL in Copy mode, streamingDoneSending is set to true
 * after we have sent CopyDone. We should not send any more CopyData messages
 * after that. streamingDoneReceiving is set to true when we receive CopyDone
 * from the other end. When both become true, it's time to exit Copy mode.
 */
/* uninitialized in the C: zero */
static mut streamingDoneSending: bool = false;
static mut streamingDoneReceiving: bool = false;

/* Are we there yet? */
static mut WalSndCaughtUp: bool = false;

/* Flags set by signal handlers for later service in main loop */
/* volatile sig_atomic_t in the C: every access is a read_volatile or write_volatile */
static mut got_SIGUSR2: sig_atomic_t = false as sig_atomic_t;
static mut got_STOPPING: sig_atomic_t = false as sig_atomic_t;

/*
 * This is set while we are streaming. When not set
 * PROCSIG_WALSND_INIT_STOPPING signal will be handled like SIGTERM. When set,
 * the main loop is responsible for checking got_STOPPING and terminating when
 * it's set (after streaming any remaining WAL).
 */
/* volatile sig_atomic_t in the C: every access is a read_volatile or write_volatile */
static mut replication_active: sig_atomic_t = false as sig_atomic_t;

static mut logical_decoding_ctx: *mut LogicalDecodingContext = null_mut();

/* A sample associating a WAL location with the time it was written. */
/* the C's struct has no tag; this name is the C's typedef */
#[repr(C)]
#[derive(Clone, Copy)]
struct WalTimeSample {
    lsn: XLogRecPtr,
    time: TimestampTz,
}

const _: () = assert!(
    size_of::<WalTimeSample>() == 16
        && offset_of!(WalTimeSample, lsn) == 0
        && offset_of!(WalTimeSample, time) == 8
);

/* The size of our buffer of time samples. */
/* #define LAG_TRACKER_BUFFER_SIZE 8192: an int */
const LAG_TRACKER_BUFFER_SIZE: c_int = 8192;

/* A mechanism for tracking replication lag. */
/* the C's struct has no tag; this name is the C's typedef */
#[repr(C)]
struct LagTracker {
    last_lsn: XLogRecPtr,
    buffer: [WalTimeSample; LAG_TRACKER_BUFFER_SIZE as usize],
    write_head: c_int,
    read_heads: [c_int; NUM_SYNC_REP_WAIT_MODE as usize],
    last_read: [WalTimeSample; NUM_SYNC_REP_WAIT_MODE as usize],

    /*
     * Overflow entries for read heads that collide with the write head.
     *
     * When the cyclic buffer fills (write head is about to collide with a
     * read head), we save that read head's current sample here and mark it as
     * using overflow (read_heads[i] = -1). This allows the write head to
     * continue advancing while the overflowed mode continues lag computation
     * using the saved sample.
     *
     * Once the standby's reported LSN advances past the overflow entry's LSN,
     * we transition back to normal buffer-based tracking.
     */
    overflowed: [WalTimeSample; NUM_SYNC_REP_WAIT_MODE as usize],
}

/* the numbers are the C's, from a program compiled against the oracle's headers */
const _: () = assert!(
    size_of::<LagTracker>() == 131192
        && offset_of!(LagTracker, last_lsn) == 0
        && offset_of!(LagTracker, buffer) == 8
        && offset_of!(LagTracker, write_head) == 131080
        && offset_of!(LagTracker, read_heads) == 131084
        && offset_of!(LagTracker, last_read) == 131096
        && offset_of!(LagTracker, overflowed) == 131144
);

static mut lag_tracker: *mut LagTracker = null_mut();

/* Signal handlers */
/* static void WalSndLastCycleHandler(SIGNAL_ARGS); */

/* Prototypes for private functions */
/* typedef void (*WalSndSendDataCallback) (void); */
type WalSndSendDataCallback = Option<unsafe extern "C" fn()>;
/*
 * static void WalSndLoop(WalSndSendDataCallback send_data);
 * static void InitWalSenderSlot(void);
 * static void WalSndKill(int code, Datum arg);
 * pg_noreturn static void WalSndShutdown(void);
 * static void XLogSendPhysical(void);
 * static void XLogSendLogical(void);
 * pg_noreturn static void WalSndDoneImmediate(void);
 * static void WalSndDone(WalSndSendDataCallback send_data);
 * static void IdentifySystem(void);
 * static void UploadManifest(void);
 * static bool HandleUploadManifestPacket(StringInfo buf, off_t *offset,
 *									   IncrementalBackupInfo *ib);
 * static void ReadReplicationSlot(ReadReplicationSlotCmd *cmd);
 * static void CreateReplicationSlot(CreateReplicationSlotCmd *cmd);
 * static void DropReplicationSlot(DropReplicationSlotCmd *cmd);
 * static void StartReplication(StartReplicationCmd *cmd);
 * static void StartLogicalReplication(StartReplicationCmd *cmd);
 * static void ProcessStandbyMessage(void);
 * static void ProcessStandbyReplyMessage(void);
 * static void ProcessStandbyHSFeedbackMessage(void);
 * static void ProcessStandbyPSRequestMessage(void);
 * static void ProcessRepliesIfAny(void);
 * static void ProcessPendingWrites(void);
 * static void WalSndKeepalive(bool requestReply, XLogRecPtr writePtr);
 * static void WalSndKeepaliveIfNecessary(void);
 * static void WalSndCheckTimeOut(void);
 * static void WalSndCheckShutdownTimeout(void);
 * static long WalSndComputeSleeptime(TimestampTz now);
 * static void WalSndWait(uint32 socket_events, long timeout, uint32 wait_event);
 * static void WalSndPrepareWrite(LogicalDecodingContext *ctx, XLogRecPtr lsn, TransactionId xid, bool last_write);
 * static void WalSndWriteData(LogicalDecodingContext *ctx, XLogRecPtr lsn, TransactionId xid, bool last_write);
 * static void WalSndUpdateProgress(LogicalDecodingContext *ctx, XLogRecPtr lsn, TransactionId xid,
 *								 bool skipped_xact);
 * static XLogRecPtr WalSndWaitForWal(XLogRecPtr loc);
 * static void LagTrackerWrite(XLogRecPtr lsn, TimestampTz local_flush_time);
 * static TimeOffset LagTrackerRead(int head, XLogRecPtr lsn, TimestampTz now);
 * static bool TransactionIdInRecentPast(TransactionId xid, uint32 epoch);
 *
 * static void WalSndSegmentOpen(XLogReaderState *state, XLogSegNo nextSegNo,
 *							  TimeLineID *tli_p);
 */

/* Initialize walsender process before entering the main command loop */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn InitWalSender() {
    am_cascading_walsender = RecoveryInProgress();

    /* Create a per-walsender data structure in shared memory */
    InitWalSenderSlot();

    /* need resource owner for e.g. basebackups */
    CreateAuxProcessResourceOwner();

    /*
     * Let postmaster know that we're a WAL sender. Once we've declared us as
     * a WAL sender process, postmaster will let us outlive the bgwriter and
     * kill us last in the shutdown sequence, so we get a chance to stream all
     * remaining WAL at shutdown, including the shutdown checkpoint. Note that
     * there's no going back, and we mustn't write any WAL records after this.
     */
    MarkPostmasterChildWalSender();
    SendPostmasterSignal(PMSIGNAL_ADVANCE_STATE_MACHINE);

    /*
     * If the client didn't specify a database to connect to, show in PGPROC
     * that our advertised xmin should affect vacuum horizons in all
     * databases.  This allows physical replication clients to send hot
     * standby feedback that will delay vacuum cleanup in all databases.
     */
    if MyDatabaseId == InvalidOid {
        Assert!((*MyProc).xmin == InvalidTransactionId);
        LWLockAcquire(ProcArrayLock(), LW_EXCLUSIVE);
        (*MyProc).statusFlags |= PROC_AFFECTS_ALL_HORIZONS as uint8;
        *(*ProcGlobal)
            .statusFlags
            .offset((*MyProc).pgxactoff as isize) = (*MyProc).statusFlags;
        LWLockRelease(ProcArrayLock());
    }

    /* Initialize empty timestamp buffer for lag tracking. */
    lag_tracker =
        MemoryContextAllocZero(TopMemoryContext, size_of::<LagTracker>()).cast::<LagTracker>();
}

/*
 * Clean up after an error.
 *
 * WAL sender processes don't use transactions like regular backends do.
 * This function does any cleanup required after an error in a WAL sender
 * process, similar to what transaction abort does in a regular backend.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn WalSndErrorCleanup() {
    LWLockReleaseAll();
    ConditionVariableCancelSleep();
    pgstat_report_wait_end();
    pgaio_error_cleanup();

    if !xlogreader.is_null() && (*xlogreader).seg.ws_file >= 0 {
        wal_segment_close(xlogreader);
    }

    xlogreader = null_mut();
    logical_decoding_ctx = null_mut();

    if !MyReplicationSlot.is_null() {
        ReplicationSlotRelease();
    }

    ReplicationSlotCleanup(false);

    write_volatile(&raw mut replication_active, false as sig_atomic_t);

    /*
     * If there is a transaction in progress, it will clean up our
     * ResourceOwner, but if a replication command set up a resource owner
     * without a transaction, we've got to clean that up now.
     */
    if !IsTransactionOrTransactionBlock() {
        ReleaseAuxProcessResources(false);
    }

    if read_volatile(&raw const got_STOPPING) != 0 || read_volatile(&raw const got_SIGUSR2) != 0 {
        proc_exit(0);
    }

    /* Revert back to startup state */
    WalSndSetState(WALSNDSTATE_STARTUP);
}

/*
 * Handle a client's connection abort in an orderly manner.
 */
unsafe fn WalSndShutdown() -> ! {
    /*
     * Reset whereToSendOutput to prevent ereport from attempting to send any
     * more messages to the standby.
     */
    if whereToSendOutput == DestRemote {
        whereToSendOutput = DestNone;
    }

    proc_exit(0);
    /* proc_exit() is pg_noreturn; the bindings declare it returning void */
    pg_unreachable()
}

/*
 * Handle the IDENTIFY_SYSTEM command.
 */
unsafe fn IdentifySystem() {
    let mut sysid: [c_char; 32] = [0; 32]; /* uninitialized in the C */
    let mut xloc: [c_char; MAXFNAMELEN as usize] = [0; MAXFNAMELEN as usize]; /* uninitialized in the C */
    let logptr: XLogRecPtr;
    let mut dbname: *mut c_char = null_mut();
    let dest: *mut DestReceiver;
    let tstate: *mut TupOutputState;
    let tupdesc: TupleDesc;
    let mut values: [Datum; 4] = [0; 4]; /* uninitialized in the C */
    let mut nulls: [bool; 4] = [false; 4];
    let mut currTLI: TimeLineID = 0; /* uninitialized in the C */

    /*
     * Reply with a result set with one row, four columns. First col is system
     * ID, second is timeline ID, third is current xlog location and the
     * fourth contains the database name if we are connected to one.
     */

    /* UINT64_FORMAT */
    snprintf!(
        sysid.as_mut_ptr(),
        size_of::<[c_char; 32]>(),
        "%llu",
        GetSystemIdentifier()
    );

    am_cascading_walsender = RecoveryInProgress();
    if am_cascading_walsender {
        logptr = GetStandbyFlushRecPtr(&raw mut currTLI);
    } else {
        logptr = GetFlushRecPtr(&raw mut currTLI);
    }

    snprintf!(
        xloc.as_mut_ptr(),
        size_of::<[c_char; MAXFNAMELEN as usize]>(),
        "%X/%08X",
        /* LSN_FORMAT_ARGS(logptr) */
        (logptr >> 32) as uint32,
        logptr as uint32
    );

    if MyDatabaseId != InvalidOid {
        let cur: MemoryContext = CurrentMemoryContext;

        /* syscache access needs a transaction env. */
        StartTransactionCommand();
        dbname = get_database_name(MyDatabaseId);
        /* copy dbname out of TX context */
        dbname = MemoryContextStrdup(cur, dbname);
        CommitTransactionCommand();
    }

    dest = CreateDestReceiver(DestRemoteSimple);

    /* need a tuple descriptor representing four columns */
    tupdesc = CreateTemplateTupleDesc(4);
    TupleDescInitBuiltinEntry(
        tupdesc,
        1 as AttrNumber,
        c"systemid".as_ptr(),
        TEXTOID as Oid,
        -1,
        0,
    );
    TupleDescInitBuiltinEntry(
        tupdesc,
        2 as AttrNumber,
        c"timeline".as_ptr(),
        INT8OID as Oid,
        -1,
        0,
    );
    TupleDescInitBuiltinEntry(
        tupdesc,
        3 as AttrNumber,
        c"xlogpos".as_ptr(),
        TEXTOID as Oid,
        -1,
        0,
    );
    TupleDescInitBuiltinEntry(
        tupdesc,
        4 as AttrNumber,
        c"dbname".as_ptr(),
        TEXTOID as Oid,
        -1,
        0,
    );
    TupleDescFinalize(tupdesc);

    /* prepare for projection of tuples */
    tstate = begin_tup_output_tupdesc(dest, tupdesc, &raw const TTSOpsVirtual);

    /* column 1: system identifier */
    values[0] = CStringGetTextDatum(sysid.as_ptr());

    /* column 2: timeline */
    values[1] = Int64GetDatum(currTLI as int64);

    /* column 3: wal location */
    values[2] = CStringGetTextDatum(xloc.as_ptr());

    /* column 4: database name, or NULL if none */
    if !dbname.is_null() {
        values[3] = CStringGetTextDatum(dbname);
    } else {
        nulls[3] = true;
    }

    /* send it to dest */
    do_tup_output(tstate, values.as_ptr(), nulls.as_ptr());

    end_tup_output(tstate);
}

/* Handle READ_REPLICATION_SLOT command */
unsafe fn ReadReplicationSlot(cmd: *mut ReadReplicationSlotCmd) {
    pg_func!(ReadReplicationSlot);
    /* #define READ_REPLICATION_SLOT_COLS 3: an int */
    const READ_REPLICATION_SLOT_COLS: c_int = 3;
    let slot: *mut ReplicationSlot;
    let dest: *mut DestReceiver;
    let tstate: *mut TupOutputState;
    let tupdesc: TupleDesc;
    let mut values: [Datum; READ_REPLICATION_SLOT_COLS as usize] =
        [0; READ_REPLICATION_SLOT_COLS as usize];
    /* uninitialized in the C; the memset() below fills it */
    let mut nulls: [bool; READ_REPLICATION_SLOT_COLS as usize] =
        [false; READ_REPLICATION_SLOT_COLS as usize];

    tupdesc = CreateTemplateTupleDesc(READ_REPLICATION_SLOT_COLS);
    TupleDescInitBuiltinEntry(
        tupdesc,
        1 as AttrNumber,
        c"slot_type".as_ptr(),
        TEXTOID as Oid,
        -1,
        0,
    );
    TupleDescInitBuiltinEntry(
        tupdesc,
        2 as AttrNumber,
        c"restart_lsn".as_ptr(),
        TEXTOID as Oid,
        -1,
        0,
    );
    /* TimeLineID is unsigned, so int4 is not wide enough. */
    TupleDescInitBuiltinEntry(
        tupdesc,
        3 as AttrNumber,
        c"restart_tli".as_ptr(),
        INT8OID as Oid,
        -1,
        0,
    );
    TupleDescFinalize(tupdesc);

    memset(
        nulls.as_mut_ptr().cast::<c_void>(),
        true as c_int,
        READ_REPLICATION_SLOT_COLS as usize * size_of::<bool>(),
    );

    LWLockAcquire(ReplicationSlotControlLock(), LW_SHARED);
    slot = SearchNamedReplicationSlot((*cmd).slotname, false);
    if slot.is_null() || !(*slot).in_use {
        LWLockRelease(ReplicationSlotControlLock());
    } else {
        let slot_contents: ReplicationSlot;
        let mut i: c_int = 0;

        /* Copy slot contents while holding spinlock */
        SpinLockAcquire(&raw mut (*slot).mutex);
        slot_contents = *slot;
        SpinLockRelease(&raw mut (*slot).mutex);
        LWLockRelease(ReplicationSlotControlLock());

        if OidIsValid(slot_contents.data.database) {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!(
                    "cannot use %s with a logical replication slot",
                    c"READ_REPLICATION_SLOT".as_ptr()
                )
            );
        }

        /* slot type */
        values[i as usize] = CStringGetTextDatum(c"physical".as_ptr());
        nulls[i as usize] = false;
        i += 1;

        /* start LSN */
        if XLogRecPtrIsValid(slot_contents.data.restart_lsn) {
            let mut xloc: [c_char; 64] = [0; 64]; /* uninitialized in the C */

            snprintf!(
                xloc.as_mut_ptr(),
                size_of::<[c_char; 64]>(),
                "%X/%08X",
                /* LSN_FORMAT_ARGS(slot_contents.data.restart_lsn) */
                (slot_contents.data.restart_lsn >> 32) as uint32,
                slot_contents.data.restart_lsn as uint32
            );
            values[i as usize] = CStringGetTextDatum(xloc.as_ptr());
            nulls[i as usize] = false;
        }
        i += 1;

        /* timeline this WAL was produced on */
        if XLogRecPtrIsValid(slot_contents.data.restart_lsn) {
            let slots_position_timeline: TimeLineID;
            let mut current_timeline: TimeLineID = 0; /* uninitialized in the C */
            #[allow(unused_assignments)]
            let mut timeline_history: *mut List = NIL;

            /*
             * While in recovery, use as timeline the currently-replaying one
             * to get the LSN position's history.
             */
            if RecoveryInProgress() {
                let _ = GetXLogReplayRecPtr(&raw mut current_timeline);
            } else {
                current_timeline = GetWALInsertionTimeLine();
            }

            timeline_history = readTimeLineHistory(current_timeline);
            slots_position_timeline =
                tliOfPointInHistory(slot_contents.data.restart_lsn, timeline_history);
            values[i as usize] = Int64GetDatum(slots_position_timeline as int64);
            nulls[i as usize] = false;
        }
        i += 1;

        Assert!(i == READ_REPLICATION_SLOT_COLS);
    }

    dest = CreateDestReceiver(DestRemoteSimple);
    tstate = begin_tup_output_tupdesc(dest, tupdesc, &raw const TTSOpsVirtual);
    do_tup_output(tstate, values.as_ptr(), nulls.as_ptr());
    end_tup_output(tstate);
}

/*
 * Handle TIMELINE_HISTORY command.
 */
unsafe fn SendTimeLineHistory(cmd: *mut TimeLineHistoryCmd) {
    pg_func!(SendTimeLineHistory);
    let dest: *mut DestReceiver;
    let tupdesc: TupleDesc;
    /* uninitialized in the C; pq_beginmessage() fills it */
    let mut buf: StringInfoData = zeroed();
    let mut histfname: [c_char; MAXFNAMELEN as usize] = [0; MAXFNAMELEN as usize]; /* uninitialized in the C */
    let mut path: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize]; /* uninitialized in the C */
    let fd: c_int;
    let histfilelen: off_t;
    let mut bytesleft: off_t;
    let len: Size;

    dest = CreateDestReceiver(DestRemoteSimple);

    /*
     * Reply with a result set with one row, and two columns. The first col is
     * the name of the history file, 2nd is the contents.
     */
    tupdesc = CreateTemplateTupleDesc(2);
    TupleDescInitBuiltinEntry(
        tupdesc,
        1 as AttrNumber,
        c"filename".as_ptr(),
        TEXTOID as Oid,
        -1,
        0,
    );
    TupleDescInitBuiltinEntry(
        tupdesc,
        2 as AttrNumber,
        c"content".as_ptr(),
        TEXTOID as Oid,
        -1,
        0,
    );
    TupleDescFinalize(tupdesc);

    TLHistoryFileName(histfname.as_mut_ptr(), (*cmd).timeline);
    TLHistoryFilePath(path.as_mut_ptr(), (*cmd).timeline);

    /* Send a RowDescription message */
    (*dest).rStartup.unwrap_unchecked()(dest, CMD_SELECT as c_int, tupdesc);

    /* Send a DataRow message */
    pq_beginmessage(&raw mut buf, PqMsg_DataRow as c_char);
    pq_sendint16(&raw mut buf, 2); /* # of columns */
    len = strlen(histfname.as_ptr());
    pq_sendint32(&raw mut buf, len as uint32); /* col1 len */
    pq_sendbytes(
        &raw mut buf,
        histfname.as_ptr().cast::<c_void>(),
        len as c_int,
    );

    fd = OpenTransientFile(path.as_ptr(), O_RDONLY as c_int | PG_BINARY as c_int);
    if fd < 0 {
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!("could not open file \"%s\": %m", path.as_ptr())
        );
    }

    /* Determine file length and send it to client */
    histfilelen = lseek(fd, 0, SEEK_END as c_int);
    if histfilelen < 0 {
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!("could not seek to end of file \"%s\": %m", path.as_ptr())
        );
    }
    if lseek(fd, 0, SEEK_SET as c_int) != 0 {
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!(
                "could not seek to beginning of file \"%s\": %m",
                path.as_ptr()
            )
        );
    }

    pq_sendint32(&raw mut buf, histfilelen as uint32); /* col2 len */

    bytesleft = histfilelen;
    while bytesleft > 0 {
        /* uninitialized in the C; read() fills it */
        let mut rbuf: MaybeUninit<PGAlignedBlock> = MaybeUninit::uninit();
        let nread: c_int;

        pgstat_report_wait_start(WAIT_EVENT_WALSENDER_TIMELINE_HISTORY_READ as uint32);
        nread = read(
            fd,
            (&raw mut (*rbuf.as_mut_ptr()).data).cast::<c_void>(),
            size_of::<PGAlignedBlock>(),
        ) as c_int;
        pgstat_report_wait_end();
        if nread < 0 {
            ereport!(
                ERROR,
                errcode_for_file_access(),
                errmsg!("could not read file \"%s\": %m", path.as_ptr())
            );
        } else if nread == 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATA_CORRUPTED),
                errmsg!(
                    "could not read file \"%s\": read %d of %zu",
                    path.as_ptr(),
                    nread,
                    bytesleft as Size
                )
            );
        }

        pq_sendbytes(
            &raw mut buf,
            (&raw const (*rbuf.as_ptr()).data).cast::<c_void>(),
            nread,
        );
        bytesleft = bytesleft.wrapping_sub(nread as off_t);
    }

    if CloseTransientFile(fd) != 0 {
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!("could not close file \"%s\": %m", path.as_ptr())
        );
    }

    pq_endmessage(&raw mut buf);
}

/*
 * Handle UPLOAD_MANIFEST command.
 */
unsafe fn UploadManifest() {
    let mcxt: MemoryContext;
    let ib: *mut IncrementalBackupInfo;
    let mut offset: off_t = 0;
    /* uninitialized in the C; pq_beginmessage() fills it */
    let mut buf: StringInfoData = zeroed();

    /*
     * parsing the manifest will use the cryptohash stuff, which requires a
     * resource owner
     */
    Assert!(!AuxProcessResourceOwner.is_null());
    Assert!(CurrentResourceOwner == AuxProcessResourceOwner || CurrentResourceOwner.is_null());
    CurrentResourceOwner = AuxProcessResourceOwner;

    /* Prepare to read manifest data into a temporary context. */
    mcxt = AllocSetContextCreate(
        CurrentMemoryContext,
        c"incremental backup information",
        /* ALLOCSET_DEFAULT_SIZES */
        ALLOCSET_DEFAULT_MINSIZE as Size,
        ALLOCSET_DEFAULT_INITSIZE as Size,
        ALLOCSET_DEFAULT_MAXSIZE as Size,
    );
    ib = CreateIncrementalBackupInfo(mcxt);

    /* Send a CopyInResponse message */
    pq_beginmessage(&raw mut buf, PqMsg_CopyInResponse as c_char);
    pq_sendbyte(&raw mut buf, 0);
    pq_sendint16(&raw mut buf, 0);
    pq_endmessage_reuse(&raw mut buf);
    pq_flush();

    /* Receive packets from client until done. */
    while HandleUploadManifestPacket(&raw mut buf, &raw mut offset, ib) {}

    /* Finish up manifest processing. */
    FinalizeIncrementalManifest(ib);

    /*
     * Discard any old manifest information and arrange to preserve the new
     * information we just got.
     *
     * We assume that MemoryContextDelete and MemoryContextSetParent won't
     * fail, and thus we shouldn't end up bailing out of here in such a way as
     * to leave dangling pointers.
     */
    if !uploaded_manifest_mcxt.is_null() {
        MemoryContextDelete(uploaded_manifest_mcxt);
    }
    MemoryContextSetParent(mcxt, CacheMemoryContext);
    uploaded_manifest = ib;
    uploaded_manifest_mcxt = mcxt;

    /* clean up the resource owner we created */
    ReleaseAuxProcessResources(true);
}

/*
 * Process one packet received during the handling of an UPLOAD_MANIFEST
 * operation.
 *
 * 'buf' is scratch space. This function expects it to be initialized, doesn't
 * care what the current contents are, and may override them with completely
 * new contents.
 *
 * The return value is true if the caller should continue processing
 * additional packets and false if the UPLOAD_MANIFEST operation is complete.
 */
/* offset is not used, as in the C */
#[allow(unused_variables)]
unsafe fn HandleUploadManifestPacket(
    buf: StringInfo,
    offset: *mut off_t,
    ib: *mut IncrementalBackupInfo,
) -> bool {
    pg_func!(HandleUploadManifestPacket);
    let mtype: c_int;
    let maxmsglen: c_int;

    HOLD_CANCEL_INTERRUPTS();

    pq_startmsgread();
    mtype = pq_getbyte();
    if mtype == EOF {
        ereport!(
            ERROR,
            errcode(ERRCODE_CONNECTION_FAILURE),
            errmsg!("unexpected EOF on client connection with an open transaction")
        );
    }

    match mtype {
        m if m == PqMsg_CopyData as c_int => {
            maxmsglen = PQ_LARGE_MESSAGE_LIMIT as c_int;
        }
        m if m == PqMsg_CopyDone as c_int
            || m == PqMsg_CopyFail as c_int
            || m == PqMsg_Flush as c_int
            || m == PqMsg_Sync as c_int =>
        {
            maxmsglen = PQ_SMALL_MESSAGE_LIMIT as c_int;
        }
        _ => {
            ereport!(
                ERROR,
                errcode(ERRCODE_PROTOCOL_VIOLATION),
                errmsg!(
                    "unexpected message type 0x%02X during COPY from stdin",
                    /* an int in the C, read by %X as unsigned */
                    mtype as c_uint
                )
            );
            /* maxmsglen = 0;		keep compiler quiet */
        }
    }

    /* Now collect the message body */
    if pq_getmessage(buf, maxmsglen) != 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_CONNECTION_FAILURE),
            errmsg!("unexpected EOF on client connection with an open transaction")
        );
    }
    RESUME_CANCEL_INTERRUPTS();

    /* Process the message */
    match mtype {
        m if m == PqMsg_CopyData as c_int => {
            AppendIncrementalManifestData(ib, (*buf).data, (*buf).len);
            return true;
        }

        m if m == PqMsg_CopyDone as c_int => {
            return false;
        }

        m if m == PqMsg_Sync as c_int || m == PqMsg_Flush as c_int => {
            /* Ignore these while in CopyOut mode as we do elsewhere. */
            return true;
        }

        m if m == PqMsg_CopyFail as c_int => {
            ereport!(
                ERROR,
                errcode(ERRCODE_QUERY_CANCELED),
                errmsg!("COPY from stdin failed: %s", pq_getmsgstring(buf))
            );
        }

        _ => {}
    }

    /* Not reached. */
    Assert!(false);
    false
}

/*
 * Handle START_REPLICATION command.
 *
 * At the moment, this never returns, but an ereport(ERROR) will take us back
 * to the main loop.
 */
unsafe fn StartReplication(cmd: *mut StartReplicationCmd) {
    pg_func!(StartReplication);
    /* uninitialized in the C; pq_beginmessage() fills it */
    let mut buf: StringInfoData = zeroed();
    let FlushPtr: XLogRecPtr;
    let mut FlushTLI: TimeLineID = 0; /* uninitialized in the C */

    /* create xlogreader for physical replication */
    xlogreader = XLogReaderAllocate(
        wal_segment_size,
        null(),
        XL_ROUTINE!(
            segment_open: Some(WalSndSegmentOpen),
            segment_close: Some(wal_segment_close),
        ),
        null_mut(),
    );

    if xlogreader.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_OUT_OF_MEMORY),
            errmsg!("out of memory"),
            errdetail!("Failed while allocating a WAL reading processor.")
        );
    }

    /*
     * We assume here that we're logging enough information in the WAL for
     * log-shipping, since this is checked in PostmasterMain().
     *
     * NOTE: wal_level can only change at shutdown, so in most cases it is
     * difficult for there to be WAL data that we can still see that was
     * written at wal_level='minimal'.
     */

    if !(*cmd).slotname.is_null() {
        ReplicationSlotAcquire((*cmd).slotname, true, true);
        if SlotIsLogical(MyReplicationSlot) {
            ereport!(
                ERROR,
                errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                errmsg!("cannot use a logical replication slot for physical replication")
            );
        }

        /*
         * We don't need to verify the slot's restart_lsn here; instead we
         * rely on the caller requesting the starting point to use.  If the
         * WAL segment doesn't exist, we'll fail later.
         */
    }

    /*
     * Select the timeline. If it was given explicitly by the client, use
     * that. Otherwise use the timeline of the last replayed record.
     */
    am_cascading_walsender = RecoveryInProgress();
    if am_cascading_walsender {
        FlushPtr = GetStandbyFlushRecPtr(&raw mut FlushTLI);
    } else {
        FlushPtr = GetFlushRecPtr(&raw mut FlushTLI);
    }

    if (*cmd).timeline != 0 {
        let switchpoint: XLogRecPtr;

        sendTimeLine = (*cmd).timeline;
        if sendTimeLine == FlushTLI {
            sendTimeLineIsHistoric = false;
            sendTimeLineValidUpto = InvalidXLogRecPtr as XLogRecPtr;
        } else {
            let timeLineHistory: *mut List;

            sendTimeLineIsHistoric = true;

            /*
             * Check that the timeline the client requested exists, and the
             * requested start location is on that timeline.
             */
            timeLineHistory = readTimeLineHistory(FlushTLI);
            switchpoint = tliSwitchPoint(
                (*cmd).timeline,
                timeLineHistory,
                &raw mut sendTimeLineNextTLI,
            );
            list_free_deep(timeLineHistory);

            /*
             * Found the requested timeline in the history. Check that
             * requested startpoint is on that timeline in our history.
             *
             * This is quite loose on purpose. We only check that we didn't
             * fork off the requested timeline before the switchpoint. We
             * don't check that we switched *to* it before the requested
             * starting point. This is because the client can legitimately
             * request to start replication from the beginning of the WAL
             * segment that contains switchpoint, but on the new timeline, so
             * that it doesn't end up with a partial segment. If you ask for
             * too old a starting point, you'll get an error later when we
             * fail to find the requested WAL segment in pg_wal.
             *
             * XXX: we could be more strict here and only allow a startpoint
             * that's older than the switchpoint, if it's still in the same
             * WAL segment.
             */
            if XLogRecPtrIsValid(switchpoint) && switchpoint < (*cmd).startpoint {
                ereport!(
                    ERROR,
                    errmsg!(
                        "requested starting point %X/%08X on timeline %u is not in this server's history",
                        /* LSN_FORMAT_ARGS(cmd->startpoint) */
                        ((*cmd).startpoint >> 32) as uint32,
                        (*cmd).startpoint as uint32,
                        (*cmd).timeline
                    ),
                    errdetail!(
                        "This server's history forked from timeline %u at %X/%08X.",
                        (*cmd).timeline,
                        /* LSN_FORMAT_ARGS(switchpoint) */
                        (switchpoint >> 32) as uint32,
                        switchpoint as uint32
                    )
                );
            }
            sendTimeLineValidUpto = switchpoint;
        }
    } else {
        sendTimeLine = FlushTLI;
        sendTimeLineValidUpto = InvalidXLogRecPtr as XLogRecPtr;
        sendTimeLineIsHistoric = false;
    }

    /* streamingDoneSending = streamingDoneReceiving = false; */
    streamingDoneReceiving = false;
    streamingDoneSending = false;

    /* If there is nothing to stream, don't even enter COPY mode */
    if !sendTimeLineIsHistoric || (*cmd).startpoint < sendTimeLineValidUpto {
        /*
         * When we first start replication the standby will be behind the
         * primary. For some applications, for example synchronous
         * replication, it is important to have a clear state for this initial
         * catchup mode, so we can trigger actions when we change streaming
         * state later. We may stay in this state for a long time, which is
         * exactly why we want to be able to monitor whether or not we are
         * still here.
         */
        WalSndSetState(WALSNDSTATE_CATCHUP);

        /* Send a CopyBothResponse message, and start streaming */
        pq_beginmessage(&raw mut buf, PqMsg_CopyBothResponse as c_char);
        pq_sendbyte(&raw mut buf, 0);
        pq_sendint16(&raw mut buf, 0);
        pq_endmessage(&raw mut buf);
        pq_flush();

        /*
         * Don't allow a request to stream from a future point in WAL that
         * hasn't been flushed to disk in this server yet.
         */
        if FlushPtr < (*cmd).startpoint {
            ereport!(
                ERROR,
                errmsg!(
                    "requested starting point %X/%08X is ahead of the WAL flush position of this server %X/%08X",
                    /* LSN_FORMAT_ARGS(cmd->startpoint) */
                    ((*cmd).startpoint >> 32) as uint32,
                    (*cmd).startpoint as uint32,
                    /* LSN_FORMAT_ARGS(FlushPtr) */
                    (FlushPtr >> 32) as uint32,
                    FlushPtr as uint32
                )
            );
        }

        /* Start streaming from the requested point */
        sentPtr = (*cmd).startpoint;

        /* Initialize shared memory status, too */
        SpinLockAcquire(&raw mut (*MyWalSnd).mutex);
        (*MyWalSnd).sentPtr = sentPtr;
        SpinLockRelease(&raw mut (*MyWalSnd).mutex);

        SyncRepInitConfig();

        /* Main loop of walsender */
        write_volatile(&raw mut replication_active, true as sig_atomic_t);

        WalSndLoop(Some(XLogSendPhysical));

        write_volatile(&raw mut replication_active, false as sig_atomic_t);
        if read_volatile(&raw const got_STOPPING) != 0 {
            proc_exit(0);
        }
        WalSndSetState(WALSNDSTATE_STARTUP);

        Assert!(streamingDoneSending && streamingDoneReceiving);
    }

    XLogReaderFree(xlogreader);
    xlogreader = null_mut();

    if !(*cmd).slotname.is_null() {
        ReplicationSlotRelease();
    }

    /*
     * Copy is finished now. Send a single-row result set indicating the next
     * timeline.
     */
    if sendTimeLineIsHistoric {
        let mut startpos_str: [c_char; 8 + 1 + 8 + 1] = [0; 8 + 1 + 8 + 1]; /* uninitialized in the C */
        let dest: *mut DestReceiver;
        let tstate: *mut TupOutputState;
        let tupdesc: TupleDesc;
        let mut values: [Datum; 2] = [0; 2]; /* uninitialized in the C */
        let nulls: [bool; 2] = [false; 2];

        snprintf!(
            startpos_str.as_mut_ptr(),
            size_of::<[c_char; 8 + 1 + 8 + 1]>(),
            "%X/%08X",
            /* LSN_FORMAT_ARGS(sendTimeLineValidUpto) */
            (sendTimeLineValidUpto >> 32) as uint32,
            sendTimeLineValidUpto as uint32
        );

        dest = CreateDestReceiver(DestRemoteSimple);

        /*
         * Need a tuple descriptor representing two columns. int8 may seem
         * like a surprising data type for this, but in theory int4 would not
         * be wide enough for this, as TimeLineID is unsigned.
         */
        tupdesc = CreateTemplateTupleDesc(2);
        TupleDescInitBuiltinEntry(
            tupdesc,
            1 as AttrNumber,
            c"next_tli".as_ptr(),
            INT8OID as Oid,
            -1,
            0,
        );
        TupleDescInitBuiltinEntry(
            tupdesc,
            2 as AttrNumber,
            c"next_tli_startpos".as_ptr(),
            TEXTOID as Oid,
            -1,
            0,
        );
        TupleDescFinalize(tupdesc);

        /* prepare for projection of tuple */
        tstate = begin_tup_output_tupdesc(dest, tupdesc, &raw const TTSOpsVirtual);

        values[0] = Int64GetDatum(sendTimeLineNextTLI as int64);
        values[1] = CStringGetTextDatum(startpos_str.as_ptr());

        /* send it to dest */
        do_tup_output(tstate, values.as_ptr(), nulls.as_ptr());

        end_tup_output(tstate);
    }

    /* Send CommandComplete message */
    EndReplicationCommand(c"START_STREAMING".as_ptr());
}

/*
 * XLogReaderRoutine->page_read callback for logical decoding contexts, as a
 * walsender process.
 *
 * Inside the walsender we can do better than read_local_xlog_page,
 * which has to do a plain sleep/busy loop, because the walsender's latch gets
 * set every time WAL is flushed.
 */
/* the C's targetRecPtr is not used, as in the C */
#[allow(unused_variables)]
unsafe extern "C" fn logical_read_xlog_page(
    state: *mut XLogReaderState,
    targetPagePtr: XLogRecPtr,
    reqLen: c_int,
    targetRecPtr: XLogRecPtr,
    cur_page: *mut c_char,
) -> c_int {
    let flushptr: XLogRecPtr;
    let count: c_int;
    /* uninitialized in the C; WALRead() fills it on failure */
    let mut errinfo: MaybeUninit<WALReadError> = MaybeUninit::uninit();
    let mut segno: XLogSegNo = 0; /* uninitialized in the C */
    let mut currTLI: TimeLineID = 0; /* uninitialized in the C */

    /*
     * Make sure we have enough WAL available before retrieving the current
     * timeline.
     */
    flushptr = WalSndWaitForWal(targetPagePtr.wrapping_add(reqLen as XLogRecPtr));

    /* Fail if not enough (implies we are going to shut down) */
    if flushptr < targetPagePtr.wrapping_add(reqLen as XLogRecPtr) {
        return -1;
    }

    /*
     * Since logical decoding is also permitted on a standby server, we need
     * to check if the server is in recovery to decide how to get the current
     * timeline ID (so that it also covers the promotion or timeline change
     * cases). We must determine am_cascading_walsender after waiting for the
     * required WAL so that it is correct when the walsender wakes up after a
     * promotion.
     */
    am_cascading_walsender = RecoveryInProgress();

    if am_cascading_walsender {
        let insertTLI: TimeLineID;

        /*
         * If the insertion timeline has already been set, use it.
         * InsertTimeLineID is set before the WAL segments of the old timeline
         * are removed, before SharedRecoveryState switches to
         * RECOVERY_STATE_DONE.
         *
         * There is a window where RecoveryInProgress() still returns true but
         * the old timeline's WAL segments have already been removed or
         * recycled.  Using the WAL insertion timeline avoids attempting to
         * read from those removed segments, improving availability, and is a
         * safe thing to do as promotion copies the contents in the last
         * segment of the old timeline to the first segment of the new
         * timeline, up to the switchpoint.
         */
        insertTLI = GetWALInsertionTimeLineIfSet();
        if insertTLI != 0 {
            currTLI = insertTLI;
        } else {
            GetXLogReplayRecPtr(&raw mut currTLI);
        }
    } else {
        currTLI = GetWALInsertionTimeLine();
    }

    XLogReadDetermineTimeline(state, targetPagePtr, reqLen as uint32, currTLI);
    sendTimeLineIsHistoric = (*state).currTLI != currTLI;
    sendTimeLine = (*state).currTLI;
    sendTimeLineValidUpto = (*state).currTLIValidUntil;
    sendTimeLineNextTLI = (*state).nextTLI;

    if targetPagePtr.wrapping_add(XLOG_BLCKSZ as XLogRecPtr) <= flushptr {
        count = XLOG_BLCKSZ as c_int; /* more than one block available */
    } else {
        count = flushptr.wrapping_sub(targetPagePtr) as c_int; /* part of the page available */
    }

    /* now actually read the data, we know it's there */
    if !WALRead(
        state,
        cur_page,
        targetPagePtr,
        count as Size,
        currTLI, /* Pass the current TLI because only
                  * WalSndSegmentOpen controls whether new TLI
                  * is needed. */
        errinfo.as_mut_ptr(),
    ) {
        WALReadRaiseError(errinfo.as_mut_ptr());
    }

    /*
     * After reading into the buffer, check that what we read was valid. We do
     * this after reading, because even though the segment was present when we
     * opened it, it might get recycled or removed while we read it. The
     * read() succeeds in that case, but the data we tried to read might
     * already have been overwritten with new WAL records.
     */
    XLByteToSeg(targetPagePtr, &raw mut segno, (*state).segcxt.ws_segsize);
    CheckXLogRemoved(segno, (*state).seg.ws_tli);

    count
}

/*
 * Process extra options given to CREATE_REPLICATION_SLOT.
 */
unsafe fn parseCreateReplSlotOptions(
    cmd: *mut CreateReplicationSlotCmd,
    reserve_wal: *mut bool,
    snapshot_action: *mut CRSSnapshotAction,
    two_phase: *mut bool,
    failover: *mut bool,
) {
    pg_func!(parseCreateReplSlotOptions);
    let mut lc: *mut ListCell;
    let mut snapshot_action_given: bool = false;
    let mut reserve_wal_given: bool = false;
    let mut two_phase_given: bool = false;
    let mut failover_given: bool = false;

    /* Parse options */
    foreach!(lc, (*cmd).options, {
        let defel: *mut DefElem = *lfirst(lc) as *mut DefElem;

        if strcmp((*defel).defname, c"snapshot".as_ptr()) == 0 {
            let action: *mut c_char;

            if snapshot_action_given || (*cmd).kind != REPLICATION_KIND_LOGICAL {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_SYNTAX_ERROR),
                    errmsg!("conflicting or redundant options")
                );
            }

            action = defGetString(defel);
            snapshot_action_given = true;

            if strcmp(action, c"export".as_ptr()) == 0 {
                *snapshot_action = CRS_EXPORT_SNAPSHOT;
            } else if strcmp(action, c"nothing".as_ptr()) == 0 {
                *snapshot_action = CRS_NOEXPORT_SNAPSHOT;
            } else if strcmp(action, c"use".as_ptr()) == 0 {
                *snapshot_action = CRS_USE_SNAPSHOT;
            } else {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!(
                        "unrecognized value for %s option \"%s\": \"%s\"",
                        c"CREATE_REPLICATION_SLOT".as_ptr(),
                        (*defel).defname,
                        action
                    )
                );
            }
        } else if strcmp((*defel).defname, c"reserve_wal".as_ptr()) == 0 {
            if reserve_wal_given || (*cmd).kind != REPLICATION_KIND_PHYSICAL {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_SYNTAX_ERROR),
                    errmsg!("conflicting or redundant options")
                );
            }

            reserve_wal_given = true;
            *reserve_wal = defGetBoolean(defel);
        } else if strcmp((*defel).defname, c"two_phase".as_ptr()) == 0 {
            if two_phase_given || (*cmd).kind != REPLICATION_KIND_LOGICAL {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_SYNTAX_ERROR),
                    errmsg!("conflicting or redundant options")
                );
            }
            two_phase_given = true;
            *two_phase = defGetBoolean(defel);
        } else if strcmp((*defel).defname, c"failover".as_ptr()) == 0 {
            if failover_given || (*cmd).kind != REPLICATION_KIND_LOGICAL {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_SYNTAX_ERROR),
                    errmsg!("conflicting or redundant options")
                );
            }
            failover_given = true;
            *failover = defGetBoolean(defel);
        } else {
            elog!(ERROR, "unrecognized option: %s", (*defel).defname);
        }
    });
}

/*
 * Create a new replication slot.
 */
/* XL_ROUTINE names every field of the routine; the macro would zero the rest */
#[allow(clippy::needless_update)]
unsafe fn CreateReplicationSlot(cmd: *mut CreateReplicationSlotCmd) {
    pg_func!(CreateReplicationSlot);
    let mut snapshot_name: *const c_char = null();
    let mut xloc: [c_char; MAXFNAMELEN as usize] = [0; MAXFNAMELEN as usize]; /* uninitialized in the C */
    let slot_name: *mut c_char;
    let mut reserve_wal: bool = false;
    let mut two_phase: bool = false;
    let mut failover: bool = false;
    let mut snapshot_action: CRSSnapshotAction = CRS_EXPORT_SNAPSHOT;
    let dest: *mut DestReceiver;
    let tstate: *mut TupOutputState;
    let tupdesc: TupleDesc;
    let mut values: [Datum; 4] = [0; 4]; /* uninitialized in the C */
    let mut nulls: [bool; 4] = [false; 4];

    Assert!(MyReplicationSlot.is_null());

    parseCreateReplSlotOptions(
        cmd,
        &raw mut reserve_wal,
        &raw mut snapshot_action,
        &raw mut two_phase,
        &raw mut failover,
    );

    if (*cmd).kind == REPLICATION_KIND_PHYSICAL {
        ReplicationSlotCreate(
            (*cmd).slotname,
            false,
            if (*cmd).temporary {
                RS_TEMPORARY
            } else {
                RS_PERSISTENT
            },
            false,
            false,
            false,
            false,
        );

        if reserve_wal {
            ReplicationSlotReserveWal();

            ReplicationSlotMarkDirty();

            /* Write this slot to disk if it's a permanent one. */
            if !(*cmd).temporary {
                ReplicationSlotSave();
            }
        }
    } else {
        let ctx: *mut LogicalDecodingContext;
        let mut need_full_snapshot: bool = false;

        Assert!((*cmd).kind == REPLICATION_KIND_LOGICAL);

        CheckLogicalDecodingRequirements(false);

        /*
         * Initially create persistent slot as ephemeral - that allows us to
         * nicely handle errors during initialization because it'll get
         * dropped if this transaction fails. We'll make it persistent at the
         * end. Temporary slots can be created as temporary from beginning as
         * they get dropped on error as well.
         */
        ReplicationSlotCreate(
            (*cmd).slotname,
            true,
            if (*cmd).temporary {
                RS_TEMPORARY
            } else {
                RS_EPHEMERAL
            },
            two_phase,
            false,
            failover,
            false,
        );

        /*
         * Do options check early so that we can bail before calling the
         * DecodingContextFindStartpoint which can take long time.
         */
        if snapshot_action == CRS_EXPORT_SNAPSHOT {
            if IsTransactionBlock() {
                ereport!(
                    ERROR,
                    /*- translator: %s is a CREATE_REPLICATION_SLOT statement */
                    errmsg!(
                        "%s must not be called inside a transaction",
                        c"CREATE_REPLICATION_SLOT ... (SNAPSHOT 'export')".as_ptr()
                    )
                );
            }

            need_full_snapshot = true;
        } else if snapshot_action == CRS_USE_SNAPSHOT {
            if !IsTransactionBlock() {
                ereport!(
                    ERROR,
                    /*- translator: %s is a CREATE_REPLICATION_SLOT statement */
                    errmsg!(
                        "%s must be called inside a transaction",
                        c"CREATE_REPLICATION_SLOT ... (SNAPSHOT 'use')".as_ptr()
                    )
                );
            }

            if XactIsoLevel != XACT_REPEATABLE_READ as c_int {
                ereport!(
                    ERROR,
                    /*- translator: %s is a CREATE_REPLICATION_SLOT statement */
                    errmsg!(
                        "%s must be called in REPEATABLE READ isolation mode transaction",
                        c"CREATE_REPLICATION_SLOT ... (SNAPSHOT 'use')".as_ptr()
                    )
                );
            }
            if !XactReadOnly {
                ereport!(
                    ERROR,
                    /*- translator: %s is a CREATE_REPLICATION_SLOT statement */
                    errmsg!(
                        "%s must be called in a read-only transaction",
                        c"CREATE_REPLICATION_SLOT ... (SNAPSHOT 'use')".as_ptr()
                    )
                );
            }

            if FirstSnapshotSet {
                ereport!(
                    ERROR,
                    /*- translator: %s is a CREATE_REPLICATION_SLOT statement */
                    errmsg!(
                        "%s must be called before any query",
                        c"CREATE_REPLICATION_SLOT ... (SNAPSHOT 'use')".as_ptr()
                    )
                );
            }

            if IsSubTransaction() {
                ereport!(
                    ERROR,
                    /*- translator: %s is a CREATE_REPLICATION_SLOT statement */
                    errmsg!(
                        "%s must not be called in a subtransaction",
                        c"CREATE_REPLICATION_SLOT ... (SNAPSHOT 'use')".as_ptr()
                    )
                );
            }

            need_full_snapshot = true;
        }

        /*
         * Ensure the logical decoding is enabled before initializing the
         * logical decoding context.
         */
        EnsureLogicalDecodingEnabled();

        /* See the comment in create_logical_replication_slot() */
        Assert!(RecoveryInProgress() || IsLogicalDecodingEnabled());

        ctx = CreateInitDecodingContext(
            (*cmd).plugin,
            NIL,
            need_full_snapshot,
            false,
            InvalidXLogRecPtr as XLogRecPtr,
            XL_ROUTINE!(
                page_read: Some(logical_read_xlog_page),
                segment_open: Some(WalSndSegmentOpen),
                segment_close: Some(wal_segment_close),
            ),
            Some(WalSndPrepareWrite),
            Some(WalSndWriteData),
            Some(WalSndUpdateProgress),
        );

        /*
         * Signal that we don't need the timeout mechanism. We're just
         * creating the replication slot and don't yet accept feedback
         * messages or send keepalives. As we possibly need to wait for
         * further WAL the walsender would otherwise possibly be killed too
         * soon.
         */
        last_reply_timestamp = 0;

        /* build initial snapshot, might take a while */
        DecodingContextFindStartpoint(ctx);

        /*
         * Export or use the snapshot if we've been asked to do so.
         *
         * NB. We will convert the snapbuild.c kind of snapshot to normal
         * snapshot when doing this.
         */
        if snapshot_action == CRS_EXPORT_SNAPSHOT {
            snapshot_name = SnapBuildExportSnapshot((*ctx).snapshot_builder);
        } else if snapshot_action == CRS_USE_SNAPSHOT {
            let snap: Snapshot;

            snap = SnapBuildInitialSnapshot((*ctx).snapshot_builder);
            RestoreTransactionSnapshot(snap, MyProc);
        }

        /* don't need the decoding context anymore */
        FreeDecodingContext(ctx);

        if !(*cmd).temporary {
            ReplicationSlotPersist();
        }
    }

    snprintf!(
        xloc.as_mut_ptr(),
        size_of::<[c_char; MAXFNAMELEN as usize]>(),
        "%X/%08X",
        /* LSN_FORMAT_ARGS(MyReplicationSlot->data.confirmed_flush) */
        ((*MyReplicationSlot).data.confirmed_flush >> 32) as uint32,
        (*MyReplicationSlot).data.confirmed_flush as uint32
    );

    dest = CreateDestReceiver(DestRemoteSimple);

    /*----------
     * Need a tuple descriptor representing four columns:
     * - first field: the slot name
     * - second field: LSN at which we became consistent
     * - third field: exported snapshot's name
     * - fourth field: output plugin
     */
    tupdesc = CreateTemplateTupleDesc(4);
    TupleDescInitBuiltinEntry(
        tupdesc,
        1 as AttrNumber,
        c"slot_name".as_ptr(),
        TEXTOID as Oid,
        -1,
        0,
    );
    TupleDescInitBuiltinEntry(
        tupdesc,
        2 as AttrNumber,
        c"consistent_point".as_ptr(),
        TEXTOID as Oid,
        -1,
        0,
    );
    TupleDescInitBuiltinEntry(
        tupdesc,
        3 as AttrNumber,
        c"snapshot_name".as_ptr(),
        TEXTOID as Oid,
        -1,
        0,
    );
    TupleDescInitBuiltinEntry(
        tupdesc,
        4 as AttrNumber,
        c"output_plugin".as_ptr(),
        TEXTOID as Oid,
        -1,
        0,
    );
    TupleDescFinalize(tupdesc);

    /* prepare for projection of tuples */
    tstate = begin_tup_output_tupdesc(dest, tupdesc, &raw const TTSOpsVirtual);

    /* slot_name */
    slot_name = NameStr(&raw const (*MyReplicationSlot).data.name);
    values[0] = CStringGetTextDatum(slot_name);

    /* consistent wal location */
    values[1] = CStringGetTextDatum(xloc.as_ptr());

    /* snapshot name, or NULL if none */
    if !snapshot_name.is_null() {
        values[2] = CStringGetTextDatum(snapshot_name);
    } else {
        nulls[2] = true;
    }

    /* plugin, or NULL if none */
    if !(*cmd).plugin.is_null() {
        values[3] = CStringGetTextDatum((*cmd).plugin);
    } else {
        nulls[3] = true;
    }

    /* send it to dest */
    do_tup_output(tstate, values.as_ptr(), nulls.as_ptr());
    end_tup_output(tstate);

    ReplicationSlotRelease();
}

/*
 * Get rid of a replication slot that is no longer wanted.
 */
unsafe fn DropReplicationSlot(cmd: *mut DropReplicationSlotCmd) {
    ReplicationSlotDrop((*cmd).slotname, !(*cmd).wait);
}

/*
 * Change the definition of a replication slot.
 */
unsafe fn AlterReplicationSlot(cmd: *mut AlterReplicationSlotCmd) {
    pg_func!(AlterReplicationSlot);
    let mut failover_given: bool = false;
    let mut two_phase_given: bool = false;
    let mut failover: bool = false; /* uninitialized in the C */
    let mut two_phase: bool = false; /* uninitialized in the C */

    /* Parse options */
    foreach_ptr!(DefElem, defel, defel__state, (*cmd).options, {
        if strcmp((*defel).defname, c"failover".as_ptr()) == 0 {
            if failover_given {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_SYNTAX_ERROR),
                    errmsg!("conflicting or redundant options")
                );
            }
            failover_given = true;
            failover = defGetBoolean(defel);
        } else if strcmp((*defel).defname, c"two_phase".as_ptr()) == 0 {
            if two_phase_given {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_SYNTAX_ERROR),
                    errmsg!("conflicting or redundant options")
                );
            }
            two_phase_given = true;
            two_phase = defGetBoolean(defel);
        } else {
            elog!(ERROR, "unrecognized option: %s", (*defel).defname);
        }
    });

    ReplicationSlotAlter(
        (*cmd).slotname,
        if failover_given {
            &raw const failover
        } else {
            null()
        },
        if two_phase_given {
            &raw const two_phase
        } else {
            null()
        },
    );
}

/*
 * Load previously initiated logical slot and prepare for sending data (via
 * WalSndLoop).
 */
/* XL_ROUTINE names every field of the routine; the macro would zero the rest */
#[allow(clippy::needless_update)]
unsafe fn StartLogicalReplication(cmd: *mut StartReplicationCmd) {
    pg_func!(StartLogicalReplication);
    /* uninitialized in the C; pq_beginmessage() fills it */
    let mut buf: StringInfoData = zeroed();
    /* uninitialized in the C; SetQueryCompletion() fills it */
    let mut qc: MaybeUninit<QueryCompletion> = MaybeUninit::uninit();

    /* make sure that our requirements are still fulfilled */
    CheckLogicalDecodingRequirements(false);

    Assert!(MyReplicationSlot.is_null());

    ReplicationSlotAcquire((*cmd).slotname, true, true);

    /*
     * Force a disconnect, so that the decoding code doesn't need to care
     * about an eventual switch from running in recovery, to running in a
     * normal environment. Client code is expected to handle reconnects.
     */
    if am_cascading_walsender && !RecoveryInProgress() {
        ereport!(
            LOG,
            errmsg!("terminating walsender process after promotion")
        );
        write_volatile(&raw mut got_STOPPING, true as sig_atomic_t);
    }

    /*
     * Create our decoding context, making it start at the previously ack'ed
     * position.
     *
     * Do this before sending a CopyBothResponse message, so that any errors
     * are reported early.
     */
    logical_decoding_ctx = CreateDecodingContext(
        (*cmd).startpoint,
        (*cmd).options,
        false,
        XL_ROUTINE!(
            page_read: Some(logical_read_xlog_page),
            segment_open: Some(WalSndSegmentOpen),
            segment_close: Some(wal_segment_close),
        ),
        Some(WalSndPrepareWrite),
        Some(WalSndWriteData),
        Some(WalSndUpdateProgress),
    );
    xlogreader = (*logical_decoding_ctx).reader;

    WalSndSetState(WALSNDSTATE_CATCHUP);

    /* Send a CopyBothResponse message, and start streaming */
    pq_beginmessage(&raw mut buf, PqMsg_CopyBothResponse as c_char);
    pq_sendbyte(&raw mut buf, 0);
    pq_sendint16(&raw mut buf, 0);
    pq_endmessage(&raw mut buf);
    pq_flush();

    /* Start reading WAL from the oldest required WAL. */
    XLogBeginRead(
        (*logical_decoding_ctx).reader,
        (*MyReplicationSlot).data.restart_lsn,
    );

    /*
     * Report the location after which we'll send out further commits as the
     * current sentPtr.
     */
    sentPtr = (*MyReplicationSlot).data.confirmed_flush;

    /* Also update the sent position status in shared memory */
    SpinLockAcquire(&raw mut (*MyWalSnd).mutex);
    (*MyWalSnd).sentPtr = (*MyReplicationSlot).data.restart_lsn;
    SpinLockRelease(&raw mut (*MyWalSnd).mutex);

    write_volatile(&raw mut replication_active, true as sig_atomic_t);

    SyncRepInitConfig();

    /* Main loop of walsender */
    WalSndLoop(Some(XLogSendLogical));

    FreeDecodingContext(logical_decoding_ctx);
    logical_decoding_ctx = null_mut();
    xlogreader = null_mut();
    ReplicationSlotRelease();

    write_volatile(&raw mut replication_active, false as sig_atomic_t);
    if read_volatile(&raw const got_STOPPING) != 0 {
        proc_exit(0);
    }
    WalSndSetState(WALSNDSTATE_STARTUP);

    /* Get out of COPY mode (CommandComplete). */
    SetQueryCompletion(qc.as_mut_ptr(), CMDTAG_COPY, 0);
    EndCommand(qc.as_ptr(), DestRemote, false);
}

/*
 * LogicalDecodingContext 'prepare_write' callback.
 *
 * Prepare a write into a StringInfo.
 *
 * Don't do anything lasting in here, it's quite possible that nothing will be done
 * with the data.
 */
/* xid is not used, as in the C */
#[allow(unused_variables)]
unsafe extern "C" fn WalSndPrepareWrite(
    ctx: *mut LogicalDecodingContext,
    mut lsn: XLogRecPtr,
    xid: TransactionId,
    last_write: bool,
) {
    /* can't have sync rep confused by sending the same LSN several times */
    if !last_write {
        lsn = InvalidXLogRecPtr as XLogRecPtr;
    }

    resetStringInfo((*ctx).out);

    pq_sendbyte((*ctx).out, PqReplMsg_WALData);
    pq_sendint64((*ctx).out, lsn); /* dataStart */
    pq_sendint64((*ctx).out, lsn); /* walEnd */

    /*
     * Fill out the sendtime later, just as it's done in XLogSendPhysical, but
     * reserve space here.
     */
    pq_sendint64((*ctx).out, 0); /* sendtime */
}

/*
 * LogicalDecodingContext 'write' callback.
 *
 * Actually write out data previously prepared by WalSndPrepareWrite out to
 * the network. Take as long as needed, but process replies from the other
 * side and check timeouts during that.
 */
/* lsn, xid and last_write are not used, as in the C */
#[allow(unused_variables)]
unsafe extern "C" fn WalSndWriteData(
    ctx: *mut LogicalDecodingContext,
    lsn: XLogRecPtr,
    xid: TransactionId,
    last_write: bool,
) {
    let now: TimestampTz;

    /*
     * Fill the send timestamp last, so that it is taken as late as possible.
     * This is somewhat ugly, but the protocol is set as it's already used for
     * several releases by streaming physical replication.
     */
    resetStringInfo(&raw mut tmpbuf);
    now = GetCurrentTimestamp();
    pq_sendint64(&raw mut tmpbuf, now as uint64);
    memcpy(
        (*(*ctx).out)
            .data
            .add(1 + size_of::<int64>() + size_of::<int64>())
            .cast::<c_void>(),
        tmpbuf.data.cast::<c_void>(),
        size_of::<int64>(),
    );

    /* output previously gathered data in a CopyData packet */
    pq_putmessage_noblock(
        PqMsg_CopyData as c_char,
        (*(*ctx).out).data,
        (*(*ctx).out).len as usize,
    );

    CHECK_FOR_INTERRUPTS();

    /* Try to flush pending output to the client */
    if pq_flush_if_writable() != 0 {
        WalSndShutdown();
    }

    /* Try taking fast path unless we get too close to walsender timeout. */
    if now < TimestampTzPlusMilliseconds(last_reply_timestamp, (wal_sender_timeout / 2) as int64)
        && !pq_is_send_pending()
    {
        return;
    }

    /* If we have pending write here, go to slow path */
    ProcessPendingWrites();
}

/*
 * Handle configuration reload.
 *
 * Process the pending configuration file reload and reinitializes synchronous
 * replication settings. Also releases any waiters that may now be satisfied due
 * to changes in synchronous replication requirements.
 */
unsafe fn WalSndHandleConfigReload() {
    /* ConfigReloadPending is volatile sig_atomic_t */
    if read_volatile(&raw const ConfigReloadPending) == 0 {
        return;
    }

    write_volatile(&raw mut ConfigReloadPending, false as sig_atomic_t);
    ProcessConfigFile(PGC_SIGHUP);
    SyncRepInitConfig();

    /*
     * Recheck and release any now-satisfied waiters after config reload
     * changes synchronous replication requirements (e.g., reducing the number
     * of sync standbys or changing the standby names).
     */
    if !am_cascading_walsender {
        SyncRepReleaseWaiters();
    }
}

/*
 * Wait until there is no pending write. Also process replies from the other
 * side and check timeouts during that.
 */
unsafe fn ProcessPendingWrites() {
    loop {
        let sleeptime: c_long;

        /* Check for input from the client */
        ProcessRepliesIfAny();

        /* die if timeout was reached */
        WalSndCheckTimeOut();

        /*
         * During shutdown, die if the shutdown timeout expires. Call this
         * before WalSndComputeSleeptime() so the timeout is considered when
         * computing sleep time.
         */
        WalSndCheckShutdownTimeout();

        /* Send keepalive if the time has come */
        WalSndKeepaliveIfNecessary();

        if !pq_is_send_pending() {
            break;
        }

        sleeptime = WalSndComputeSleeptime(GetCurrentTimestamp());

        /* Sleep until something happens or we time out */
        WalSndWait(
            (WL_SOCKET_WRITEABLE | WL_SOCKET_READABLE) as uint32,
            sleeptime,
            WAIT_EVENT_WAL_SENDER_WRITE_DATA as uint32,
        );

        /* Clear any already-pending wakeups */
        ResetLatch(MyLatch);

        CHECK_FOR_INTERRUPTS();

        /* Process any requests or signals received recently */
        WalSndHandleConfigReload();

        /* Try to flush pending output to the client */
        if pq_flush_if_writable() != 0 {
            WalSndShutdown();
        }
    }

    /* reactivate latch so WalSndLoop knows to continue */
    SetLatch(MyLatch);
}

/*
 * LogicalDecodingContext 'update_progress' callback.
 *
 * Write the current position to the lag tracker (see XLogSendPhysical).
 *
 * When skipping empty transactions, send a keepalive message if necessary.
 */
/* xid is not used, as in the C */
#[allow(unused_variables)]
unsafe extern "C" fn WalSndUpdateProgress(
    ctx: *mut LogicalDecodingContext,
    lsn: XLogRecPtr,
    xid: TransactionId,
    skipped_xact: bool,
) {
    static mut sendTime: TimestampTz = 0;
    let now: TimestampTz = GetCurrentTimestamp();
    let mut pending_writes: bool = false;
    let end_xact: bool = (*ctx).end_xact;

    /*
     * Track lag no more than once per WALSND_LOGICAL_LAG_TRACK_INTERVAL_MS to
     * avoid flooding the lag tracker when we commit frequently.
     *
     * We don't have a mechanism to get the ack for any LSN other than end
     * xact LSN from the downstream. So, we track lag only for end of
     * transaction LSN.
     */
    /* #define WALSND_LOGICAL_LAG_TRACK_INTERVAL_MS 1000: an int */
    const WALSND_LOGICAL_LAG_TRACK_INTERVAL_MS: c_int = 1000;
    if end_xact && TimestampDifferenceExceeds(sendTime, now, WALSND_LOGICAL_LAG_TRACK_INTERVAL_MS) {
        LagTrackerWrite(lsn, now);
        sendTime = now;
    }

    /*
     * When skipping empty transactions in synchronous replication, we send a
     * keepalive message to avoid delaying such transactions.
     *
     * It is okay to check sync_standbys_status without lock here as in the
     * worst case we will just send an extra keepalive message when it is
     * really not required.
     */
    if skipped_xact
        && SyncRepRequested()
        /* ((volatile WalSndCtlData *) WalSndCtl)->sync_standbys_status */
        && (read_volatile(&raw const (*WalSndCtl).sync_standbys_status) as c_int
            & SYNC_STANDBY_DEFINED as c_int)
            != 0
    {
        WalSndKeepalive(false, lsn);

        /* Try to flush pending output to the client */
        if pq_flush_if_writable() != 0 {
            WalSndShutdown();
        }

        /* If we have pending write here, make sure it's actually flushed */
        if pq_is_send_pending() {
            pending_writes = true;
        }
    }

    /*
     * Process pending writes if any or try to send a keepalive if required.
     * We don't need to try sending keep alive messages at the transaction end
     * as that will be done at a later point in time. This is required only
     * for large transactions where we don't send any changes to the
     * downstream and the receiver can timeout due to that.
     */
    if pending_writes
        || (!end_xact
            && now
                >= TimestampTzPlusMilliseconds(
                    last_reply_timestamp,
                    (wal_sender_timeout / 2) as int64,
                ))
    {
        ProcessPendingWrites();
    }
}

/*
 * Wake up the logical walsender processes with logical failover slots if the
 * currently acquired physical slot is specified in synchronized_standby_slots GUC.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PhysicalWakeupLogicalWalSnd() {
    Assert!(!MyReplicationSlot.is_null() && SlotIsPhysical(MyReplicationSlot));

    /*
     * If we are running in a standby, there is no need to wake up walsenders.
     * This is because we do not support syncing slots to cascading standbys,
     * so, there are no walsenders waiting for standbys to catch up.
     */
    if RecoveryInProgress() {
        return;
    }

    if SlotExistsInSyncStandbySlots(NameStr(&raw const (*MyReplicationSlot).data.name)) {
        ConditionVariableBroadcast(&raw mut (*WalSndCtl).wal_confirm_rcv_cv);
    }
}

/*
 * Returns true if not all standbys have caught up to the flushed position
 * (flushed_lsn) when the current acquired slot is a logical failover
 * slot and we are streaming; otherwise, returns false.
 *
 * If returning true, the function sets the appropriate wait event in
 * wait_event; otherwise, wait_event is set to 0.
 */
unsafe fn NeedToWaitForStandbys(flushed_lsn: XLogRecPtr, wait_event: *mut uint32) -> bool {
    let elevel: c_int = if read_volatile(&raw const got_STOPPING) != 0 {
        ERROR as c_int
    } else {
        WARNING as c_int
    };
    let failover_slot: bool;

    failover_slot =
        read_volatile(&raw const replication_active) != 0 && (*MyReplicationSlot).data.failover;

    /*
     * Note that after receiving the shutdown signal, an ERROR is reported if
     * any slots are dropped, invalidated, or inactive. This measure is taken
     * to prevent the walsender from waiting indefinitely.
     */
    if failover_slot && !StandbySlotsHaveCaughtup(flushed_lsn, elevel) {
        *wait_event = WAIT_EVENT_WAIT_FOR_STANDBY_CONFIRMATION as uint32;
        return true;
    }

    *wait_event = 0;
    false
}

/*
 * Returns true if we need to wait for WALs to be flushed to disk, or if not
 * all standbys have caught up to the flushed position (flushed_lsn) when the
 * current acquired slot is a logical failover slot and we are
 * streaming; otherwise, returns false.
 *
 * If returning true, the function sets the appropriate wait event in
 * wait_event; otherwise, wait_event is set to 0.
 */
unsafe fn NeedToWaitForWal(
    target_lsn: XLogRecPtr,
    flushed_lsn: XLogRecPtr,
    wait_event: *mut uint32,
) -> bool {
    /* Check if we need to wait for WALs to be flushed to disk */
    if target_lsn > flushed_lsn {
        *wait_event = WAIT_EVENT_WAL_SENDER_WAIT_FOR_WAL as uint32;
        return true;
    }

    /* Check if the standby slots have caught up to the flushed position */
    NeedToWaitForStandbys(flushed_lsn, wait_event)
}

/*
 * Wait till WAL < loc is flushed to disk so it can be safely sent to client.
 *
 * If the walsender holds a logical failover slot, we also wait for all the
 * specified streaming replication standby servers to confirm receipt of WAL
 * up to RecentFlushPtr. It is beneficial to wait here for the confirmation
 * up to RecentFlushPtr rather than waiting before transmitting each change
 * to logical subscribers, which is already covered by RecentFlushPtr.
 *
 * Returns end LSN of flushed WAL.  Normally this will be >= loc, but if we
 * detect a shutdown request (either from postmaster or client) we will return
 * early, so caller must always check.
 */
unsafe fn WalSndWaitForWal(loc: XLogRecPtr) -> XLogRecPtr {
    let mut wakeEvents: c_int;
    let mut wait_event: uint32 = 0;
    static mut RecentFlushPtr: XLogRecPtr = InvalidXLogRecPtr as XLogRecPtr;
    let mut last_flush: TimestampTz = 0;

    /*
     * Fast path to avoid acquiring the spinlock in case we already know we
     * have enough WAL available and all the standby servers have confirmed
     * receipt of WAL up to RecentFlushPtr. This is particularly interesting
     * if we're far behind.
     */
    if XLogRecPtrIsValid(RecentFlushPtr)
        && !NeedToWaitForWal(loc, RecentFlushPtr, &raw mut wait_event)
    {
        return RecentFlushPtr;
    }

    /*
     * Within the loop, we wait for the necessary WALs to be flushed to disk
     * first, followed by waiting for standbys to catch up if there are enough
     * WALs (see NeedToWaitForWal()) or upon receiving the shutdown signal.
     */
    loop {
        let mut wait_for_standby_at_stop: bool = false;
        let sleeptime: c_long;
        let now: TimestampTz;

        /* Clear any already-pending wakeups */
        ResetLatch(MyLatch);

        CHECK_FOR_INTERRUPTS();

        /* Process any requests or signals received recently */
        WalSndHandleConfigReload();

        /* Check for input from the client */
        ProcessRepliesIfAny();

        /*
         * If we're shutting down, trigger pending WAL to be written out,
         * otherwise we'd possibly end up waiting for WAL that never gets
         * written, because walwriter has shut down already.
         *
         * Note that GetXLogInsertEndRecPtr() is used to obtain the WAL flush
         * request location instead of GetXLogInsertRecPtr(). Because if the
         * last WAL record ends at a page boundary, GetXLogInsertRecPtr() can
         * return an LSN pointing past the page header, which may cause
         * XLogFlush() to report an error.
         */
        if read_volatile(&raw const got_STOPPING) != 0 && !RecoveryInProgress() {
            XLogFlush(GetXLogInsertEndRecPtr());
        }

        /*
         * To avoid the scenario where standbys need to catch up to a newer
         * WAL location in each iteration, we update our idea of the currently
         * flushed position only if we are not waiting for standbys to catch
         * up.
         */
        if wait_event != WAIT_EVENT_WAIT_FOR_STANDBY_CONFIRMATION as uint32 {
            if !RecoveryInProgress() {
                RecentFlushPtr = GetFlushRecPtr(null_mut());
            } else {
                RecentFlushPtr = GetXLogReplayRecPtr(null_mut());
            }
        }

        /*
         * If postmaster asked us to stop and the standby slots have caught up
         * to the flushed position, don't wait anymore.
         *
         * It's important to do this check after the recomputation of
         * RecentFlushPtr, so we can send all remaining data before shutting
         * down.
         */
        if read_volatile(&raw const got_STOPPING) != 0 {
            if NeedToWaitForStandbys(RecentFlushPtr, &raw mut wait_event) {
                wait_for_standby_at_stop = true;
            } else {
                break;
            }
        }

        /*
         * We only send regular messages to the client for full decoded
         * transactions, but a synchronous replication and walsender shutdown
         * possibly are waiting for a later location. So, before sleeping, we
         * send a ping containing the flush location. If the receiver is
         * otherwise idle, this keepalive will trigger a reply. Processing the
         * reply will update these MyWalSnd locations.
         */
        if (*MyWalSnd).flush < sentPtr && (*MyWalSnd).write < sentPtr && !waiting_for_ping_response
        {
            WalSndKeepalive(false, InvalidXLogRecPtr as XLogRecPtr);
        }

        /*
         * Exit the loop if already caught up and doesn't need to wait for
         * standby slots.
         */
        if !wait_for_standby_at_stop && !NeedToWaitForWal(loc, RecentFlushPtr, &raw mut wait_event)
        {
            break;
        }

        /*
         * Waiting for new WAL or waiting for standbys to catch up. Since we
         * need to wait, we're now caught up.
         */
        WalSndCaughtUp = true;

        /*
         * Try to flush any pending output to the client.
         */
        if pq_flush_if_writable() != 0 {
            WalSndShutdown();
        }

        /*
         * If we have received CopyDone from the client, sent CopyDone
         * ourselves, and the output buffer is empty, it's time to exit
         * streaming, so fail the current WAL fetch request.
         */
        if streamingDoneReceiving && streamingDoneSending && !pq_is_send_pending() {
            break;
        }

        /* die if timeout was reached */
        WalSndCheckTimeOut();

        /*
         * During shutdown, die if the shutdown timeout expires. Call this
         * before WalSndComputeSleeptime() so the timeout is considered when
         * computing sleep time.
         */
        WalSndCheckShutdownTimeout();

        /* Send keepalive if the time has come */
        WalSndKeepaliveIfNecessary();

        /*
         * Sleep until something happens or we time out.  Also wait for the
         * socket becoming writable, if there's still pending output.
         * Otherwise we might sit on sendable output data while waiting for
         * new WAL to be generated.  (But if we have nothing to send, we don't
         * want to wake on socket-writable.)
         */
        now = GetCurrentTimestamp();
        sleeptime = WalSndComputeSleeptime(now);

        wakeEvents = WL_SOCKET_READABLE as c_int;

        if pq_is_send_pending() {
            wakeEvents |= WL_SOCKET_WRITEABLE as c_int;
        }

        Assert!(wait_event != 0);

        /* Report IO statistics, if needed */
        if TimestampDifferenceExceeds(last_flush, now, WALSENDER_STATS_FLUSH_INTERVAL) {
            pgstat_flush_io(false);
            let _ = pgstat_flush_backend(false, PGSTAT_BACKEND_FLUSH_IO as uint32);
            last_flush = now;
        }

        WalSndWait(wakeEvents as uint32, sleeptime, wait_event);
    }

    /* reactivate latch so WalSndLoop knows to continue */
    SetLatch(MyLatch);
    RecentFlushPtr
}

/*
 * Execute an incoming replication command.
 *
 * Returns true if the cmd_string was recognized as WalSender command, false
 * if not.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exec_replication_command(cmd_string: *const c_char) -> bool {
    pg_func!(exec_replication_command);
    let mut scanner: yyscan_t = null_mut(); /* uninitialized in the C */
    let parse_rc: c_int;
    let mut cmd_node: *mut Node = null_mut(); /* uninitialized in the C */
    let cmdtag: *const c_char;
    let old_context: MemoryContext = CurrentMemoryContext;

    /* We save and re-use the cmd_context across calls */
    static mut cmd_context: MemoryContext = null_mut();

    /*
     * If WAL sender has been told that shutdown is getting close, switch its
     * status accordingly to handle the next replication commands correctly.
     */
    if read_volatile(&raw const got_STOPPING) != 0 {
        WalSndSetState(WALSNDSTATE_STOPPING);
    }

    /*
     * Throw error if in stopping mode.  We need prevent commands that could
     * generate WAL while the shutdown checkpoint is being written.  To be
     * safe, we just prohibit all new commands.
     */
    if (*MyWalSnd).state == WALSNDSTATE_STOPPING {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("cannot execute new commands while WAL sender is in stopping mode")
        );
    }

    /*
     * CREATE_REPLICATION_SLOT ... LOGICAL exports a snapshot until the next
     * command arrives. Clean up the old stuff if there's anything.
     */
    SnapBuildClearExportedSnapshot();

    CHECK_FOR_INTERRUPTS();

    Assert!(xlogreader.is_null());
    Assert!(logical_decoding_ctx.is_null());

    /*
     * Prepare to parse and execute the command.
     *
     * Because replication command execution can involve beginning or ending
     * transactions, we need a working context that will survive that, so we
     * make it a child of TopMemoryContext.  That in turn creates a hazard of
     * long-lived memory leaks if we lose track of the working context.  We
     * deal with that by creating it only once per walsender, and resetting it
     * for each new command.  (Normally this reset is a no-op, but if the
     * prior exec_replication_command call failed with an error, it won't be.)
     *
     * This is subtler than it looks.  The transactions we manage can extend
     * across replication commands, indeed SnapBuildClearExportedSnapshot
     * might have just ended one.  Because transaction exit will revert to the
     * memory context that was current at transaction start, we need to be
     * sure that that context is still valid.  That motivates re-using the
     * same cmd_context rather than making a new one each time.
     */
    if cmd_context.is_null() {
        cmd_context = AllocSetContextCreate(
            TopMemoryContext,
            c"Replication command context",
            /* ALLOCSET_DEFAULT_SIZES */
            ALLOCSET_DEFAULT_MINSIZE as Size,
            ALLOCSET_DEFAULT_INITSIZE as Size,
            ALLOCSET_DEFAULT_MAXSIZE as Size,
        );
    } else {
        MemoryContextReset(cmd_context);
    }

    MemoryContextSwitchTo(cmd_context);

    replication_scanner_init(cmd_string, &raw mut scanner);

    /*
     * Is it a WalSender command?
     */
    if !replication_scanner_is_replication_command(scanner) {
        /* Nope; clean up and get out. */
        replication_scanner_finish(scanner);

        MemoryContextSwitchTo(old_context);
        MemoryContextReset(cmd_context);

        /* XXX this is a pretty random place to make this check */
        if MyDatabaseId == InvalidOid {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!("cannot execute SQL commands in WAL sender for physical replication")
            );
        }

        /* Tell the caller that this wasn't a WalSender command. */
        return false;
    }

    /*
     * Looks like a WalSender command, so parse it.
     */
    parse_rc = replication_yyparse(&raw mut cmd_node, scanner);
    if parse_rc != 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_SYNTAX_ERROR),
            errmsg_internal!("replication command parser returned %d", parse_rc)
        );
    }
    replication_scanner_finish(scanner);

    /*
     * Report query to various monitoring facilities.  For this purpose, we
     * report replication commands just like SQL commands.
     */
    debug_query_string = cmd_string;

    pgstat_report_activity(STATE_RUNNING, cmd_string);

    /*
     * Log replication command if log_replication_commands is enabled. Even
     * when it's disabled, log the command with DEBUG1 level for backward
     * compatibility.
     */
    ereport!(
        if log_replication_commands {
            LOG
        } else {
            DEBUG1
        },
        errmsg!("received replication command: %s", cmd_string)
    );

    /*
     * Disallow replication commands in aborted transaction blocks.
     */
    if IsAbortedTransactionBlockState() {
        ereport!(
            ERROR,
            errcode(ERRCODE_IN_FAILED_SQL_TRANSACTION),
            errmsg!(
                "current transaction is aborted, commands ignored until end of transaction block"
            )
        );
    }

    CHECK_FOR_INTERRUPTS();

    /*
     * Allocate buffers that will be used for each outgoing and incoming
     * message.  We do this just once per command to reduce palloc overhead.
     */
    initStringInfo(&raw mut output_message);
    initStringInfo(&raw mut reply_message);
    initStringInfo(&raw mut tmpbuf);

    match (*cmd_node).type_ {
        T_IdentifySystemCmd => {
            cmdtag = c"IDENTIFY_SYSTEM".as_ptr();
            set_ps_display(cmdtag);
            IdentifySystem();
            EndReplicationCommand(cmdtag);
        }

        T_ReadReplicationSlotCmd => {
            cmdtag = c"READ_REPLICATION_SLOT".as_ptr();
            set_ps_display(cmdtag);
            ReadReplicationSlot(cmd_node as *mut ReadReplicationSlotCmd);
            EndReplicationCommand(cmdtag);
        }

        T_BaseBackupCmd => {
            cmdtag = c"BASE_BACKUP".as_ptr();
            set_ps_display(cmdtag);
            PreventInTransactionBlock(true, cmdtag);
            SendBaseBackup(cmd_node as *mut BaseBackupCmd, uploaded_manifest);
            EndReplicationCommand(cmdtag);
        }

        T_CreateReplicationSlotCmd => {
            cmdtag = c"CREATE_REPLICATION_SLOT".as_ptr();
            set_ps_display(cmdtag);
            CreateReplicationSlot(cmd_node as *mut CreateReplicationSlotCmd);
            EndReplicationCommand(cmdtag);
        }

        T_DropReplicationSlotCmd => {
            cmdtag = c"DROP_REPLICATION_SLOT".as_ptr();
            set_ps_display(cmdtag);
            DropReplicationSlot(cmd_node as *mut DropReplicationSlotCmd);
            EndReplicationCommand(cmdtag);
        }

        T_AlterReplicationSlotCmd => {
            cmdtag = c"ALTER_REPLICATION_SLOT".as_ptr();
            set_ps_display(cmdtag);
            AlterReplicationSlot(cmd_node as *mut AlterReplicationSlotCmd);
            EndReplicationCommand(cmdtag);
        }

        T_StartReplicationCmd => {
            let cmd: *mut StartReplicationCmd = cmd_node as *mut StartReplicationCmd;

            cmdtag = c"START_REPLICATION".as_ptr();
            set_ps_display(cmdtag);
            PreventInTransactionBlock(true, cmdtag);

            if (*cmd).kind == REPLICATION_KIND_PHYSICAL {
                StartReplication(cmd);
            } else {
                StartLogicalReplication(cmd);
            }

            /* dupe, but necessary per libpqrcv_endstreaming */
            EndReplicationCommand(cmdtag);
        }

        T_TimeLineHistoryCmd => {
            cmdtag = c"TIMELINE_HISTORY".as_ptr();
            set_ps_display(cmdtag);
            PreventInTransactionBlock(true, cmdtag);
            SendTimeLineHistory(cmd_node as *mut TimeLineHistoryCmd);
            EndReplicationCommand(cmdtag);
        }

        T_VariableShowStmt => {
            let dest: *mut DestReceiver = CreateDestReceiver(DestRemoteSimple);
            let n: *mut VariableShowStmt = cmd_node as *mut VariableShowStmt;

            cmdtag = c"SHOW".as_ptr();
            set_ps_display(cmdtag);

            /* syscache access needs a transaction environment */
            StartTransactionCommand();
            GetPGVariable((*n).name, dest);
            CommitTransactionCommand();
            EndReplicationCommand(cmdtag);
        }

        T_UploadManifestCmd => {
            cmdtag = c"UPLOAD_MANIFEST".as_ptr();
            set_ps_display(cmdtag);
            PreventInTransactionBlock(true, cmdtag);
            UploadManifest();
            EndReplicationCommand(cmdtag);
        }

        _ => {
            elog!(
                ERROR,
                "unrecognized replication command node tag: %u",
                (*cmd_node).type_ as c_uint
            );
        }
    }

    /*
     * Done.  Revert to caller's memory context, and clean out the cmd_context
     * to recover memory right away.
     */
    MemoryContextSwitchTo(old_context);
    MemoryContextReset(cmd_context);

    /*
     * We need not update ps display or pg_stat_activity, because PostgresMain
     * will reset those to "idle".  But we must reset debug_query_string to
     * ensure it doesn't become a dangling pointer.
     */
    debug_query_string = null();

    true
}

/*
 * Process any incoming messages while streaming. Also checks if the remote
 * end has closed the connection.
 */
unsafe fn ProcessRepliesIfAny() {
    pg_func!(ProcessRepliesIfAny);
    let mut firstchar: c_uchar = 0; /* uninitialized in the C */
    let mut maxmsglen: c_int;
    let mut r: c_int;
    let mut received: bool = false;

    last_processing = GetCurrentTimestamp();

    /*
     * If we already received a CopyDone from the frontend, any subsequent
     * message is the beginning of a new command, and should be processed in
     * the main processing loop.
     */
    while !streamingDoneReceiving {
        pq_startmsgread();
        r = pq_getbyte_if_available(&raw mut firstchar);
        if r < 0 {
            /* unexpected error or EOF */
            ereport!(
                COMMERROR,
                errcode(ERRCODE_PROTOCOL_VIOLATION),
                errmsg!("unexpected EOF on standby connection")
            );
            proc_exit(0);
        }
        if r == 0 {
            /* no data available without blocking */
            pq_endmsgread();
            break;
        }

        /* Validate message type and set packet size limit */
        match firstchar {
            PqMsg_CopyData => {
                maxmsglen = PQ_LARGE_MESSAGE_LIMIT as c_int;
            }
            PqMsg_CopyDone | PqMsg_Terminate => {
                maxmsglen = PQ_SMALL_MESSAGE_LIMIT as c_int;
            }
            _ => {
                ereport!(
                    FATAL,
                    errcode(ERRCODE_PROTOCOL_VIOLATION),
                    errmsg!(
                        "invalid standby message type \"%c\"",
                        /* an unsigned char, promoted to int */
                        firstchar as c_int
                    )
                );
                /* maxmsglen = 0;	keep compiler quiet */
            }
        }

        /* Read the message contents */
        resetStringInfo(&raw mut reply_message);
        if pq_getmessage(&raw mut reply_message, maxmsglen) != 0 {
            ereport!(
                COMMERROR,
                errcode(ERRCODE_PROTOCOL_VIOLATION),
                errmsg!("unexpected EOF on standby connection")
            );
            proc_exit(0);
        }

        /* ... and process it */
        match firstchar {
            /*
             * PqMsg_CopyData means a standby reply wrapped in a CopyData
             * packet.
             */
            PqMsg_CopyData => {
                ProcessStandbyMessage();
                received = true;
            }

            /*
             * PqMsg_CopyDone means the standby requested to finish
             * streaming.  Reply with CopyDone, if we had not sent that
             * already.
             */
            PqMsg_CopyDone => {
                if !streamingDoneSending {
                    pq_putmessage_noblock(PqMsg_CopyDone as c_char, null(), 0);
                    streamingDoneSending = true;
                }

                streamingDoneReceiving = true;
                received = true;
            }

            /*
             * PqMsg_Terminate means that the standby is closing down the
             * socket.
             */
            PqMsg_Terminate => {
                proc_exit(0);
                /* proc_exit() is pg_noreturn: the C's fall-through to the default is never taken */
            }

            _ => {
                Assert!(false); /* NOT REACHED */
            }
        }
    }

    /*
     * Save the last reply timestamp if we've received at least one reply.
     */
    if received {
        last_reply_timestamp = last_processing;
        waiting_for_ping_response = false;
    }
}

/*
 * Process a status update message received from standby.
 */
unsafe fn ProcessStandbyMessage() {
    pg_func!(ProcessStandbyMessage);
    let msgtype: c_char;

    /*
     * Check message type from the first byte.
     */
    msgtype = pq_getmsgbyte(&raw mut reply_message) as c_char;

    /* the char is promoted to int for the comparisons, as in the C */
    match msgtype as c_int {
        m if m == PqReplMsg_StandbyStatusUpdate as c_int => {
            ProcessStandbyReplyMessage();
        }

        m if m == PqReplMsg_HotStandbyFeedback as c_int => {
            ProcessStandbyHSFeedbackMessage();
        }

        m if m == PqReplMsg_PrimaryStatusRequest as c_int => {
            ProcessStandbyPSRequestMessage();
        }

        _ => {
            ereport!(
                COMMERROR,
                errcode(ERRCODE_PROTOCOL_VIOLATION),
                errmsg!("unexpected message type \"%c\"", msgtype as c_int)
            );
            proc_exit(0);
        }
    }
}

/*
 * Remember that a walreceiver just confirmed receipt of lsn `lsn`.
 */
unsafe fn PhysicalConfirmReceivedLocation(lsn: XLogRecPtr) {
    let mut changed: bool = false;
    let slot: *mut ReplicationSlot = MyReplicationSlot;

    Assert!(XLogRecPtrIsValid(lsn));
    SpinLockAcquire(&raw mut (*slot).mutex);
    if (*slot).data.restart_lsn != lsn {
        changed = true;
        (*slot).data.restart_lsn = lsn;
    }
    SpinLockRelease(&raw mut (*slot).mutex);

    if changed {
        ReplicationSlotMarkDirty();
        ReplicationSlotsComputeRequiredLSN();
        PhysicalWakeupLogicalWalSnd();
    }

    /*
     * One could argue that the slot should be saved to disk now, but that'd
     * be energy wasted - the worst thing lost information could cause here is
     * to give wrong information in a statistics view - we'll just potentially
     * be more conservative in removing files.
     */
}

/*
 * Regular reply from standby advising of WAL locations on standby server.
 */
unsafe fn ProcessStandbyReplyMessage() {
    pg_func!(ProcessStandbyReplyMessage);
    let writePtr: XLogRecPtr;
    let flushPtr: XLogRecPtr;
    let applyPtr: XLogRecPtr;
    let replyRequested: bool;
    let writeLag: TimeOffset;
    let flushLag: TimeOffset;
    let applyLag: TimeOffset;
    let clearLagTimes: bool;
    let now: TimestampTz;
    let replyTime: TimestampTz;

    static mut prevWritePtr: XLogRecPtr = InvalidXLogRecPtr as XLogRecPtr;
    static mut prevFlushPtr: XLogRecPtr = InvalidXLogRecPtr as XLogRecPtr;
    static mut prevApplyPtr: XLogRecPtr = InvalidXLogRecPtr as XLogRecPtr;

    /* the caller already consumed the msgtype byte */
    writePtr = pq_getmsgint64(&raw mut reply_message) as XLogRecPtr;
    flushPtr = pq_getmsgint64(&raw mut reply_message) as XLogRecPtr;
    applyPtr = pq_getmsgint64(&raw mut reply_message) as XLogRecPtr;
    replyTime = pq_getmsgint64(&raw mut reply_message);
    /* the int is converted to bool */
    replyRequested = pq_getmsgbyte(&raw mut reply_message) != 0;

    if message_level_is_interesting(DEBUG2) {
        let replyTimeStr: *mut c_char;

        /* Copy because timestamptz_to_str returns a static buffer */
        replyTimeStr = pstrdup(timestamptz_to_str(replyTime));

        elog!(
            DEBUG2,
            "write %X/%08X flush %X/%08X apply %X/%08X%s reply_time %s",
            /* LSN_FORMAT_ARGS(writePtr) */
            (writePtr >> 32) as uint32,
            writePtr as uint32,
            /* LSN_FORMAT_ARGS(flushPtr) */
            (flushPtr >> 32) as uint32,
            flushPtr as uint32,
            /* LSN_FORMAT_ARGS(applyPtr) */
            (applyPtr >> 32) as uint32,
            applyPtr as uint32,
            if replyRequested {
                c" (reply requested)".as_ptr()
            } else {
                c"".as_ptr()
            },
            replyTimeStr
        );

        pfree(replyTimeStr.cast::<c_void>());
    }

    /* See if we can compute the round-trip lag for these positions. */
    now = GetCurrentTimestamp();
    writeLag = LagTrackerRead(SYNC_REP_WAIT_WRITE, writePtr, now);
    flushLag = LagTrackerRead(SYNC_REP_WAIT_FLUSH, flushPtr, now);
    applyLag = LagTrackerRead(SYNC_REP_WAIT_APPLY, applyPtr, now);

    /*
     * If the standby reports that it has fully replayed the WAL, and the
     * write/flush/apply positions remain unchanged across two consecutive
     * reply messages, forget the lag times measured when it last
     * wrote/flushed/applied a WAL record.
     *
     * The second message with unchanged positions typically results from
     * wal_receiver_status_interval expiring on the standby, so lag values are
     * usually cleared after that interval when there is no activity. This
     * avoids displaying stale lag data until more WAL traffic arrives.
     */
    clearLagTimes = applyPtr == sentPtr
        && flushPtr == sentPtr
        && writePtr == prevWritePtr
        && flushPtr == prevFlushPtr
        && applyPtr == prevApplyPtr;

    prevWritePtr = writePtr;
    prevFlushPtr = flushPtr;
    prevApplyPtr = applyPtr;

    /* Send a reply if the standby requested one. */
    if replyRequested {
        WalSndKeepalive(false, InvalidXLogRecPtr as XLogRecPtr);
    }

    /*
     * Update shared state for this WalSender process based on reply data from
     * standby.
     */
    {
        let walsnd: *mut WalSnd = MyWalSnd;

        SpinLockAcquire(&raw mut (*walsnd).mutex);
        (*walsnd).write = writePtr;
        (*walsnd).flush = flushPtr;
        (*walsnd).apply = applyPtr;
        if writeLag != -1 || clearLagTimes {
            (*walsnd).writeLag = writeLag;
        }
        if flushLag != -1 || clearLagTimes {
            (*walsnd).flushLag = flushLag;
        }
        if applyLag != -1 || clearLagTimes {
            (*walsnd).applyLag = applyLag;
        }
        (*walsnd).replyTime = replyTime;
        SpinLockRelease(&raw mut (*walsnd).mutex);
    }

    if !am_cascading_walsender {
        SyncRepReleaseWaiters();
    }

    /*
     * Advance our local xmin horizon when the client confirmed a flush.
     */
    if !MyReplicationSlot.is_null() && XLogRecPtrIsValid(flushPtr) {
        if SlotIsLogical(MyReplicationSlot) {
            LogicalConfirmReceivedLocation(flushPtr);
        } else {
            PhysicalConfirmReceivedLocation(flushPtr);
        }
    }
}

/* compute new replication slot xmin horizon if needed */
unsafe fn PhysicalReplicationSlotNewXmin(
    feedbackXmin: TransactionId,
    feedbackCatalogXmin: TransactionId,
) {
    let mut changed: bool = false;
    let slot: *mut ReplicationSlot = MyReplicationSlot;

    SpinLockAcquire(&raw mut (*slot).mutex);
    (*MyProc).xmin = InvalidTransactionId;

    /*
     * For physical replication we don't need the interlock provided by xmin
     * and effective_xmin since the consequences of a missed increase are
     * limited to query cancellations, so set both at once.
     */
    if !TransactionIdIsNormal((*slot).data.xmin)
        || !TransactionIdIsNormal(feedbackXmin)
        || TransactionIdPrecedes((*slot).data.xmin, feedbackXmin)
    {
        changed = true;
        (*slot).data.xmin = feedbackXmin;
        (*slot).effective_xmin = feedbackXmin;
    }
    if !TransactionIdIsNormal((*slot).data.catalog_xmin)
        || !TransactionIdIsNormal(feedbackCatalogXmin)
        || TransactionIdPrecedes((*slot).data.catalog_xmin, feedbackCatalogXmin)
    {
        changed = true;
        (*slot).data.catalog_xmin = feedbackCatalogXmin;
        (*slot).effective_catalog_xmin = feedbackCatalogXmin;
    }
    SpinLockRelease(&raw mut (*slot).mutex);

    if changed {
        ReplicationSlotMarkDirty();
        ReplicationSlotsComputeRequiredXmin(false);
    }
}

/*
 * Check that the provided xmin/epoch are sane, that is, not in the future
 * and not so far back as to be already wrapped around.
 *
 * Epoch of nextXid should be same as standby, or if the counter has
 * wrapped, then one greater than standby.
 *
 * This check doesn't care about whether clog exists for these xids
 * at all.
 */
unsafe fn TransactionIdInRecentPast(xid: TransactionId, epoch: uint32) -> bool {
    let nextFullXid: FullTransactionId;
    let nextXid: TransactionId;
    let nextEpoch: uint32;

    nextFullXid = ReadNextFullTransactionId();
    nextXid = XidFromFullTransactionId(nextFullXid);
    nextEpoch = EpochFromFullTransactionId(nextFullXid);

    if xid <= nextXid {
        if epoch != nextEpoch {
            return false;
        }
    } else {
        /* uint32: wraps */
        if epoch.wrapping_add(1) != nextEpoch {
            return false;
        }
    }

    if !TransactionIdPrecedesOrEquals(xid, nextXid) {
        return false; /* epoch OK, but it's wrapped around */
    }

    true
}

/*
 * Hot Standby feedback
 */
unsafe fn ProcessStandbyHSFeedbackMessage() {
    pg_func!(ProcessStandbyHSFeedbackMessage);
    let feedbackXmin: TransactionId;
    let feedbackEpoch: uint32;
    let feedbackCatalogXmin: TransactionId;
    let feedbackCatalogEpoch: uint32;
    let replyTime: TimestampTz;

    /*
     * Decipher the reply message. The caller already consumed the msgtype
     * byte. See XLogWalRcvSendHSFeedback() in walreceiver.c for the creation
     * of this message.
     */
    replyTime = pq_getmsgint64(&raw mut reply_message);
    feedbackXmin = pq_getmsgint(&raw mut reply_message, 4);
    feedbackEpoch = pq_getmsgint(&raw mut reply_message, 4);
    feedbackCatalogXmin = pq_getmsgint(&raw mut reply_message, 4);
    feedbackCatalogEpoch = pq_getmsgint(&raw mut reply_message, 4);

    if message_level_is_interesting(DEBUG2) {
        let replyTimeStr: *mut c_char;

        /* Copy because timestamptz_to_str returns a static buffer */
        replyTimeStr = pstrdup(timestamptz_to_str(replyTime));

        elog!(
            DEBUG2,
            "hot standby feedback xmin %u epoch %u, catalog_xmin %u epoch %u reply_time %s",
            feedbackXmin,
            feedbackEpoch,
            feedbackCatalogXmin,
            feedbackCatalogEpoch,
            replyTimeStr
        );

        pfree(replyTimeStr.cast::<c_void>());
    }

    /*
     * Update shared state for this WalSender process based on reply data from
     * standby.
     */
    {
        let walsnd: *mut WalSnd = MyWalSnd;

        SpinLockAcquire(&raw mut (*walsnd).mutex);
        (*walsnd).replyTime = replyTime;
        SpinLockRelease(&raw mut (*walsnd).mutex);
    }

    /*
     * Unset WalSender's xmins if the feedback message values are invalid.
     * This happens when the downstream turned hot_standby_feedback off.
     */
    if !TransactionIdIsNormal(feedbackXmin) && !TransactionIdIsNormal(feedbackCatalogXmin) {
        (*MyProc).xmin = InvalidTransactionId;
        if !MyReplicationSlot.is_null() {
            PhysicalReplicationSlotNewXmin(feedbackXmin, feedbackCatalogXmin);
        }
        return;
    }

    /*
     * Check that the provided xmin/epoch are sane, that is, not in the future
     * and not so far back as to be already wrapped around.  Ignore if not.
     */
    if TransactionIdIsNormal(feedbackXmin)
        && !TransactionIdInRecentPast(feedbackXmin, feedbackEpoch)
    {
        return;
    }

    if TransactionIdIsNormal(feedbackCatalogXmin)
        && !TransactionIdInRecentPast(feedbackCatalogXmin, feedbackCatalogEpoch)
    {
        return;
    }

    /*
     * Set the WalSender's xmin equal to the standby's requested xmin, so that
     * the xmin will be taken into account by GetSnapshotData() /
     * ComputeXidHorizons().  This will hold back the removal of dead rows and
     * thereby prevent the generation of cleanup conflicts on the standby
     * server.
     *
     * There is a small window for a race condition here: although we just
     * checked that feedbackXmin precedes nextXid, the nextXid could have
     * gotten advanced between our fetching it and applying the xmin below,
     * perhaps far enough to make feedbackXmin wrap around.  In that case the
     * xmin we set here would be "in the future" and have no effect.  No point
     * in worrying about this since it's too late to save the desired data
     * anyway.  Assuming that the standby sends us an increasing sequence of
     * xmins, this could only happen during the first reply cycle, else our
     * own xmin would prevent nextXid from advancing so far.
     *
     * We don't bother taking the ProcArrayLock here.  Setting the xmin field
     * is assumed atomic, and there's no real need to prevent concurrent
     * horizon determinations.  (If we're moving our xmin forward, this is
     * obviously safe, and if we're moving it backwards, well, the data is at
     * risk already since a VACUUM could already have determined the horizon.)
     *
     * If we're using a replication slot we reserve the xmin via that,
     * otherwise via the walsender's PGPROC entry. We can only track the
     * catalog xmin separately when using a slot, so we store the least of the
     * two provided when not using a slot.
     *
     * XXX: It might make sense to generalize the ephemeral slot concept and
     * always use the slot mechanism to handle the feedback xmin.
     */
    if !MyReplicationSlot.is_null() {
        /* XXX: persistency configurable? */
        PhysicalReplicationSlotNewXmin(feedbackXmin, feedbackCatalogXmin);
    } else {
        if TransactionIdIsNormal(feedbackCatalogXmin)
            && TransactionIdPrecedes(feedbackCatalogXmin, feedbackXmin)
        {
            (*MyProc).xmin = feedbackCatalogXmin;
        } else {
            (*MyProc).xmin = feedbackXmin;
        }
    }
}

/*
 * Process the request for a primary status update message.
 */
unsafe fn ProcessStandbyPSRequestMessage() {
    pg_func!(ProcessStandbyPSRequestMessage);
    #[allow(unused_assignments)]
    let mut lsn: XLogRecPtr = InvalidXLogRecPtr as XLogRecPtr;
    let mut oldestXidInCommit: TransactionId;
    let oldestGXidInCommit: TransactionId;
    let nextFullXid: FullTransactionId;
    let fullOldestXidInCommit: FullTransactionId;
    let walsnd: *mut WalSnd = MyWalSnd;
    let replyTime: TimestampTz;

    /*
     * This shouldn't happen because we don't support getting primary status
     * message from standby.
     */
    if RecoveryInProgress() {
        elog!(ERROR, "the primary status is unavailable during recovery");
    }

    replyTime = pq_getmsgint64(&raw mut reply_message);

    /*
     * Update shared state for this WalSender process based on reply data from
     * standby.
     */
    SpinLockAcquire(&raw mut (*walsnd).mutex);
    (*walsnd).replyTime = replyTime;
    SpinLockRelease(&raw mut (*walsnd).mutex);

    /*
     * Consider transactions in the current database, as only these are the
     * ones replicated.
     */
    oldestXidInCommit = GetOldestActiveTransactionId(true, false);
    oldestGXidInCommit = TwoPhaseGetOldestXidInCommit();

    /*
     * Update the oldest xid for standby transmission if an older prepared
     * transaction exists and is currently in commit phase.
     */
    if TransactionIdIsValid(oldestGXidInCommit)
        && TransactionIdPrecedes(oldestGXidInCommit, oldestXidInCommit)
    {
        oldestXidInCommit = oldestGXidInCommit;
    }

    nextFullXid = ReadNextFullTransactionId();
    fullOldestXidInCommit = FullTransactionIdFromAllowableAt(nextFullXid, oldestXidInCommit);

    /*
     * Report the end of the last inserted WAL record rather than the WAL
     * write position.  A transaction that commits asynchronously (with
     * synchronous_commit = off) clears DELAY_CHKPT_IN_COMMIT without flushing
     * its commit record, so it is visible to neither the in-commit scan above
     * nor a write position that has not yet reached its commit record.  The
     * subscriber waits until it has applied and flushed up to the reported
     * position before advancing its non-removable transaction ID, so the
     * reported position must cover every transaction that has already
     * committed, as each of those already carries a commit timestamp earlier
     * than this reply.  A transaction's commit timestamp is written as part
     * of its commit record, so it cannot have committed without that record
     * already being at or before the insert position.  A transaction that has
     * determined its commit timestamp but not yet inserted the record is
     * still in the commit phase, and so is reported by the in-commit scan
     * above.
     *
     * GetXLogInsertEndRecPtr() is used rather than GetXLogInsertRecPtr()
     * because the latter can return a position past the page header when the
     * last record ends at a page boundary, which can never match a record end
     * and would needlessly stall the subscriber's wait.
     */
    lsn = GetXLogInsertEndRecPtr();

    elog!(DEBUG2, "sending primary status");

    /* construct the message... */
    resetStringInfo(&raw mut output_message);
    pq_sendbyte(&raw mut output_message, PqReplMsg_PrimaryStatusUpdate);
    pq_sendint64(&raw mut output_message, lsn);
    pq_sendint64(
        &raw mut output_message,
        U64FromFullTransactionId(fullOldestXidInCommit) as int64 as uint64,
    );
    pq_sendint64(
        &raw mut output_message,
        U64FromFullTransactionId(nextFullXid) as int64 as uint64,
    );
    pq_sendint64(&raw mut output_message, GetCurrentTimestamp() as uint64);

    /* ... and send it wrapped in CopyData */
    pq_putmessage_noblock(
        PqMsg_CopyData as c_char,
        output_message.data,
        output_message.len as usize,
    );
}

/*
 * Compute how long send/receive loops should sleep.
 *
 * If wal_sender_timeout is enabled we want to wake up in time to send
 * keepalives and to abort the connection if wal_sender_timeout has been
 * reached.
 *
 * If wal_sender_shutdown_timeout is enabled, during shutdown, we want to
 * wake up in time to exit when it expires.
 */
unsafe fn WalSndComputeSleeptime(now: TimestampTz) -> c_long {
    let mut wakeup_time: TimestampTz;
    let mut sleeptime: c_long = 10000; /* 10 s */

    if wal_sender_timeout > 0 && last_reply_timestamp > 0 {
        /*
         * At the latest stop sleeping once wal_sender_timeout has been
         * reached.
         */
        wakeup_time =
            TimestampTzPlusMilliseconds(last_reply_timestamp, wal_sender_timeout as int64);

        /*
         * If no ping has been sent yet, wakeup when it's time to do so.
         * WalSndKeepaliveIfNecessary() wants to send a keepalive once half of
         * the timeout passed without a response.
         */
        if !waiting_for_ping_response {
            wakeup_time = TimestampTzPlusMilliseconds(
                last_reply_timestamp,
                (wal_sender_timeout / 2) as int64,
            );
        }

        /* Compute relative time until wakeup. */
        sleeptime = TimestampDifferenceMilliseconds(now, wakeup_time);
    }

    if shutdown_request_timestamp != 0 && wal_sender_shutdown_timeout > 0 {
        let shutdown_sleeptime: c_long;

        wakeup_time = TimestampTzPlusMilliseconds(
            shutdown_request_timestamp,
            wal_sender_shutdown_timeout as int64,
        );

        shutdown_sleeptime = TimestampDifferenceMilliseconds(now, wakeup_time);

        /* Choose the earliest wakeup. */
        if shutdown_sleeptime < sleeptime {
            sleeptime = shutdown_sleeptime;
        }
    }

    sleeptime
}

/*
 * Check whether there have been responses by the client within
 * wal_sender_timeout and shutdown if not.  Using last_processing as the
 * reference point avoids counting server-side stalls against the client.
 * However, a long server-side stall can make WalSndKeepaliveIfNecessary()
 * postdate last_processing by more than wal_sender_timeout.  If that happens,
 * the client must reply almost immediately to avoid a timeout.  This rarely
 * affects the default configuration, under which clients spontaneously send a
 * message every standby_message_timeout = wal_sender_timeout/6 = 10s.  We
 * could eliminate that problem by recognizing timeout expiration at
 * wal_sender_timeout/2 after the keepalive.
 */
unsafe fn WalSndCheckTimeOut() {
    pg_func!(WalSndCheckTimeOut);
    let timeout: TimestampTz;

    /* don't bail out if we're doing something that doesn't require timeouts */
    if last_reply_timestamp <= 0 {
        return;
    }

    timeout = TimestampTzPlusMilliseconds(last_reply_timestamp, wal_sender_timeout as int64);

    if wal_sender_timeout > 0 && last_processing >= timeout {
        /*
         * Since typically expiration of replication timeout means
         * communication problem, we don't send the error message to the
         * standby.
         */
        ereport!(
            COMMERROR,
            errmsg!("terminating walsender process due to replication timeout")
        );

        WalSndShutdown();
    }
}

/*
 * Check whether the walsender process should terminate due to the expiration
 * of wal_sender_shutdown_timeout after the receipt of a shutdown request.
 */
unsafe fn WalSndCheckShutdownTimeout() {
    let now: TimestampTz;

    /* Do nothing if shutdown has not been requested yet */
    if !(read_volatile(&raw const got_STOPPING) != 0 || read_volatile(&raw const got_SIGUSR2) != 0)
    {
        return;
    }

    /* Terminate immediately if the timeout is set to 0 */
    if wal_sender_shutdown_timeout == 0 {
        WalSndDoneImmediate();
    }

    /*
     * Record the shutdown request timestamp even if
     * wal_sender_shutdown_timeout is disabled (-1), since the setting may
     * change during shutdown and the timestamp will be needed in that case.
     */
    if shutdown_request_timestamp == 0 {
        shutdown_request_timestamp = GetCurrentTimestamp();
        return;
    }

    /* Do not check the timeout if it's disabled */
    if wal_sender_shutdown_timeout == -1 {
        return;
    }

    /* Terminate immediately if the timeout expires */
    now = GetCurrentTimestamp();
    if TimestampDifferenceExceeds(shutdown_request_timestamp, now, wal_sender_shutdown_timeout) {
        WalSndDoneImmediate();
    }
}

/* Main loop of walsender process that streams the WAL over Copy messages. */
/* the C compares send_data with XLogSendLogical's address (RULES section 3) */
#[allow(unpredictable_function_pointer_comparisons)]
unsafe fn WalSndLoop(send_data: WalSndSendDataCallback) {
    pg_func!(WalSndLoop);
    let mut last_flush: TimestampTz = 0;

    /*
     * Initialize the last reply timestamp. That enables timeout processing
     * from hereon.
     */
    last_reply_timestamp = GetCurrentTimestamp();
    waiting_for_ping_response = false;

    /*
     * Loop until we reach the end of this timeline or the client requests to
     * stop streaming.
     */
    loop {
        /* Clear any already-pending wakeups */
        ResetLatch(MyLatch);

        CHECK_FOR_INTERRUPTS();

        /* Process any requests or signals received recently */
        WalSndHandleConfigReload();

        /* Check for input from the client */
        ProcessRepliesIfAny();

        /*
         * If we have received CopyDone from the client, sent CopyDone
         * ourselves, and the output buffer is empty, it's time to exit
         * streaming.
         */
        if streamingDoneReceiving && streamingDoneSending && !pq_is_send_pending() {
            break;
        }

        /*
         * If we don't have any pending data in the output buffer, try to send
         * some more.  If there is some, we don't bother to call send_data
         * again until we've flushed it ... but we'd better assume we are not
         * caught up.
         */
        if !pq_is_send_pending() {
            send_data.unwrap_unchecked()();
        } else {
            WalSndCaughtUp = false;
        }

        /* Try to flush pending output to the client */
        if pq_flush_if_writable() != 0 {
            WalSndShutdown();
        }

        /* If nothing remains to be sent right now ... */
        if WalSndCaughtUp && !pq_is_send_pending() {
            /*
             * If we're in catchup state, move to streaming.  This is an
             * important state change for users to know about, since before
             * this point data loss might occur if the primary dies and we
             * need to failover to the standby. The state change is also
             * important for synchronous replication, since commits that
             * started to wait at that point might wait for some time.
             */
            if (*MyWalSnd).state == WALSNDSTATE_CATCHUP {
                ereport!(
                    DEBUG1,
                    errmsg_internal!(
                        "\"%s\" has now caught up with upstream server",
                        application_name
                    )
                );
                WalSndSetState(WALSNDSTATE_STREAMING);
            }

            /*
             * When SIGUSR2 arrives, we send any outstanding logs up to the
             * shutdown checkpoint record (i.e., the latest record), wait for
             * them to be replicated to the standby, and exit. This may be a
             * normal termination at shutdown, or a promotion, the walsender
             * is not sure which.
             */
            if read_volatile(&raw const got_SIGUSR2) != 0 {
                WalSndDone(send_data);
            }
        }

        /* Check for replication timeout. */
        WalSndCheckTimeOut();

        /*
         * During shutdown, die if the shutdown timeout expires. Call this
         * before WalSndComputeSleeptime() so the timeout is considered when
         * computing sleep time.
         */
        WalSndCheckShutdownTimeout();

        /* Send keepalive if the time has come */
        WalSndKeepaliveIfNecessary();

        /*
         * Block if we have unsent data.  XXX For logical replication, let
         * WalSndWaitForWal() handle any other blocking; idle receivers need
         * its additional actions.  For physical replication, also block if
         * caught up; its send_data does not block.
         *
         * The IO statistics are reported in WalSndWaitForWal() for the
         * logical WAL senders.
         */
        if (WalSndCaughtUp && send_data != Some(XLogSendLogical) && !streamingDoneSending)
            || pq_is_send_pending()
        {
            let sleeptime: c_long;
            let mut wakeEvents: c_int;
            let now: TimestampTz;

            if !streamingDoneReceiving {
                wakeEvents = WL_SOCKET_READABLE as c_int;
            } else {
                wakeEvents = 0;
            }

            /*
             * Use fresh timestamp, not last_processing, to reduce the chance
             * of reaching wal_sender_timeout before sending a keepalive.
             */
            now = GetCurrentTimestamp();
            sleeptime = WalSndComputeSleeptime(now);

            if pq_is_send_pending() {
                wakeEvents |= WL_SOCKET_WRITEABLE as c_int;
            }

            /* Report IO statistics, if needed */
            if TimestampDifferenceExceeds(last_flush, now, WALSENDER_STATS_FLUSH_INTERVAL) {
                pgstat_flush_io(false);
                let _ = pgstat_flush_backend(false, PGSTAT_BACKEND_FLUSH_IO as uint32);
                last_flush = now;
            }

            /* Sleep until something happens or we time out */
            WalSndWait(
                wakeEvents as uint32,
                sleeptime,
                WAIT_EVENT_WAL_SENDER_MAIN as uint32,
            );
        }
    }
}

/* Initialize a per-walsender data structure for this walsender process */
unsafe fn InitWalSenderSlot() {
    let mut i: c_int;

    /*
     * WalSndCtl should be set up already (we inherit this by fork() or
     * EXEC_BACKEND mechanism from the postmaster).
     */
    Assert!(!WalSndCtl.is_null());
    Assert!(MyWalSnd.is_null());

    /*
     * Find a free walsender slot and reserve it. This must not fail due to
     * the prior check for free WAL senders in InitProcess().
     */
    i = 0;
    while i < max_wal_senders {
        /* &WalSndCtl->walsnds[i] */
        let walsnd: *mut WalSnd = (&raw mut (*WalSndCtl).walsnds)
            .cast::<WalSnd>()
            .offset(i as isize);

        SpinLockAcquire(&raw mut (*walsnd).mutex);

        if (*walsnd).pid != 0 {
            SpinLockRelease(&raw mut (*walsnd).mutex);
            i += 1;
            continue;
        } else {
            /*
             * Found a free slot. Reserve it for us.
             */
            (*walsnd).pid = MyProcPid;
            (*walsnd).state = WALSNDSTATE_STARTUP;
            (*walsnd).sentPtr = InvalidXLogRecPtr as XLogRecPtr;
            (*walsnd).needreload = false;
            (*walsnd).write = InvalidXLogRecPtr as XLogRecPtr;
            (*walsnd).flush = InvalidXLogRecPtr as XLogRecPtr;
            (*walsnd).apply = InvalidXLogRecPtr as XLogRecPtr;
            (*walsnd).writeLag = -1;
            (*walsnd).flushLag = -1;
            (*walsnd).applyLag = -1;
            (*walsnd).sync_standby_priority = 0;
            (*walsnd).replyTime = 0;

            /*
             * The kind assignment is done here and not in StartReplication()
             * and StartLogicalReplication(). Indeed, the logical walsender
             * needs to read WAL records (like snapshot of running
             * transactions) during the slot creation. So it needs to be woken
             * up based on its kind.
             *
             * The kind assignment could also be done in StartReplication(),
             * StartLogicalReplication() and CREATE_REPLICATION_SLOT but it
             * seems better to set it on one place.
             */
            if MyDatabaseId == InvalidOid {
                (*walsnd).kind = REPLICATION_KIND_PHYSICAL;
            } else {
                (*walsnd).kind = REPLICATION_KIND_LOGICAL;
            }

            SpinLockRelease(&raw mut (*walsnd).mutex);
            /* don't need the lock anymore */
            MyWalSnd = walsnd;

            break;
        }
    }

    Assert!(!MyWalSnd.is_null());

    /* Arrange to clean up at walsender exit */
    on_shmem_exit(Some(WalSndKill), 0 as Datum);
}

/* Destroy the per-walsender data structure for this walsender process */
/* code and arg are not used, as in the C */
#[allow(unused_variables)]
unsafe extern "C" fn WalSndKill(code: c_int, arg: Datum) {
    let walsnd: *mut WalSnd = MyWalSnd;

    Assert!(!walsnd.is_null());

    MyWalSnd = null_mut();

    SpinLockAcquire(&raw mut (*walsnd).mutex);
    /* Mark WalSnd struct as no longer being in use. */
    (*walsnd).pid = 0;
    SpinLockRelease(&raw mut (*walsnd).mutex);
}

/* XLogReaderRoutine->segment_open callback */
unsafe extern "C" fn WalSndSegmentOpen(
    state: *mut XLogReaderState,
    nextSegNo: XLogSegNo,
    tli_p: *mut TimeLineID,
) {
    pg_func!(WalSndSegmentOpen);
    /* uninitialized in the C; XLogFilePath() fills it */
    let mut path: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];

    /*-------
     * When reading from a historic timeline, and there is a timeline switch
     * within this segment, read from the WAL segment belonging to the new
     * timeline.
     *
     * For example, imagine that this server is currently on timeline 5, and
     * we're streaming timeline 4. The switch from timeline 4 to 5 happened at
     * 0/13002088. In pg_wal, we have these files:
     *
     * ...
     * 000000040000000000000012
     * 000000040000000000000013
     * 000000050000000000000013
     * 000000050000000000000014
     * ...
     *
     * In this situation, when requested to send the WAL from segment 0x13, on
     * timeline 4, we read the WAL from file 000000050000000000000013. Archive
     * recovery prefers files from newer timelines, so if the segment was
     * restored from the archive on this server, the file belonging to the old
     * timeline, 000000040000000000000013, might not exist. Their contents are
     * equal up to the switchpoint, because at a timeline switch, the used
     * portion of the old segment is copied to the new file.
     */
    *tli_p = sendTimeLine;
    if sendTimeLineIsHistoric {
        let mut endSegNo: XLogSegNo = 0; /* uninitialized in the C */

        XLByteToSeg(
            sendTimeLineValidUpto,
            &raw mut endSegNo,
            (*state).segcxt.ws_segsize,
        );
        if nextSegNo == endSegNo {
            *tli_p = sendTimeLineNextTLI;
        }
    }

    XLogFilePath(
        path.as_mut_ptr(),
        *tli_p,
        nextSegNo,
        (*state).segcxt.ws_segsize,
    );
    (*state).seg.ws_file = BasicOpenFile(path.as_ptr(), O_RDONLY | PG_BINARY);
    if (*state).seg.ws_file >= 0 {
        return;
    }

    /*
     * If the file is not found, assume it's because the standby asked for a
     * too old WAL segment that has already been removed or recycled.
     */
    if *errno() == ENOENT {
        /* uninitialized in the C; XLogFileName() fills it */
        let mut xlogfname: [c_char; MAXFNAMELEN as usize] = [0; MAXFNAMELEN as usize];
        let save_errno: c_int = *errno();

        XLogFileName(xlogfname.as_mut_ptr(), *tli_p, nextSegNo, wal_segment_size);
        *errno() = save_errno;
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!(
                "requested WAL segment %s has already been removed",
                xlogfname.as_ptr()
            )
        );
    } else {
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!("could not open file \"%s\": %m", path.as_ptr())
        );
    }
}

/*
 * Send out the WAL in its normal physical/stored form.
 *
 * Read up to MAX_SEND_SIZE bytes of WAL that's been flushed to disk,
 * but not yet sent to the client, and buffer it in the libpq output
 * buffer.
 *
 * If there is no unsent WAL remaining, WalSndCaughtUp is set to true,
 * otherwise WalSndCaughtUp is set to false.
 */
/* the C's if/else assigning true or false is kept */
#[allow(clippy::needless_bool_assign)]
unsafe extern "C" fn XLogSendPhysical() {
    pg_func!(XLogSendPhysical);
    let mut SendRqstPtr: XLogRecPtr;
    let mut startptr: XLogRecPtr;
    let mut endptr: XLogRecPtr;
    let mut nbytes: Size;
    let mut segno: XLogSegNo = 0; /* uninitialized in the C */
    /* uninitialized in the C; WALRead() fills it on failure */
    let mut errinfo: MaybeUninit<WALReadError> = MaybeUninit::uninit();
    let mut rbytes: Size;

    /* If requested switch the WAL sender to the stopping state. */
    if read_volatile(&raw const got_STOPPING) != 0 {
        WalSndSetState(WALSNDSTATE_STOPPING);
    }

    if streamingDoneSending {
        WalSndCaughtUp = true;
        return;
    }

    /* Figure out how far we can safely send the WAL. */
    if sendTimeLineIsHistoric {
        /*
         * Streaming an old timeline that's in this server's history, but is
         * not the one we're currently inserting or replaying. It can be
         * streamed up to the point where we switched off that timeline.
         */
        SendRqstPtr = sendTimeLineValidUpto;
    } else if am_cascading_walsender {
        let mut SendRqstTLI: TimeLineID = 0; /* uninitialized in the C */

        /*
         * Streaming the latest timeline on a standby.
         *
         * Attempt to send all WAL that has already been replayed, so that we
         * know it's valid. If we're receiving WAL through streaming
         * replication, it's also OK to send any WAL that has been received
         * but not replayed.
         *
         * The timeline we're recovering from can change, or we can be
         * promoted. In either case, the current timeline becomes historic. We
         * need to detect that so that we don't try to stream past the point
         * where we switched to another timeline. We check for promotion or
         * timeline switch after calculating FlushPtr, to avoid a race
         * condition: if the timeline becomes historic just after we checked
         * that it was still current, it's still be OK to stream it up to the
         * FlushPtr that was calculated before it became historic.
         */
        let mut becameHistoric: bool = false;

        SendRqstPtr = GetStandbyFlushRecPtr(&raw mut SendRqstTLI);

        if !RecoveryInProgress() {
            /* We have been promoted. */
            SendRqstTLI = GetWALInsertionTimeLine();
            am_cascading_walsender = false;
            becameHistoric = true;
        } else {
            /*
             * Still a cascading standby. But is the timeline we're sending
             * still the one recovery is recovering from?
             */
            if sendTimeLine != SendRqstTLI {
                becameHistoric = true;
            }
        }

        if becameHistoric {
            /*
             * The timeline we were sending has become historic. Read the
             * timeline history file of the new timeline to see where exactly
             * we forked off from the timeline we were sending.
             */
            let history: *mut List;

            history = readTimeLineHistory(SendRqstTLI);
            sendTimeLineValidUpto =
                tliSwitchPoint(sendTimeLine, history, &raw mut sendTimeLineNextTLI);

            Assert!(sendTimeLine < sendTimeLineNextTLI);
            list_free_deep(history);

            sendTimeLineIsHistoric = true;

            SendRqstPtr = sendTimeLineValidUpto;
        }
    } else {
        /*
         * Streaming the current timeline on a primary.
         *
         * Attempt to send all data that's already been written out and
         * fsync'd to disk.  We cannot go further than what's been written out
         * given the current implementation of WALRead().  And in any case
         * it's unsafe to send WAL that is not securely down to disk on the
         * primary: if the primary subsequently crashes and restarts, standbys
         * must not have applied any WAL that got lost on the primary.
         */
        SendRqstPtr = GetFlushRecPtr(null_mut());
    }

    /*
     * Record the current system time as an approximation of the time at which
     * this WAL location was written for the purposes of lag tracking.
     *
     * In theory we could make XLogFlush() record a time in shmem whenever WAL
     * is flushed and we could get that time as well as the LSN when we call
     * GetFlushRecPtr() above (and likewise for the cascading standby
     * equivalent), but rather than putting any new code into the hot WAL path
     * it seems good enough to capture the time here.  We should reach this
     * after XLogFlush() runs WalSndWakeupProcessRequests(), and although that
     * may take some time, we read the WAL flush pointer and take the time
     * very close to together here so that we'll get a later position if it is
     * still moving.
     *
     * Because LagTrackerWrite ignores samples when the LSN hasn't advanced,
     * this gives us a cheap approximation for the WAL flush time for this
     * LSN.
     *
     * Note that the LSN is not necessarily the LSN for the data contained in
     * the present message; it's the end of the WAL, which might be further
     * ahead.  All the lag tracking machinery cares about is finding out when
     * that arbitrary LSN is eventually reported as written, flushed and
     * applied, so that it can measure the elapsed time.
     */
    LagTrackerWrite(SendRqstPtr, GetCurrentTimestamp());

    /*
     * If this is a historic timeline and we've reached the point where we
     * forked to the next timeline, stop streaming.
     *
     * Note: We might already have sent WAL > sendTimeLineValidUpto. The
     * startup process will normally replay all WAL that has been received
     * from the primary, before promoting, but if the WAL streaming is
     * terminated at a WAL page boundary, the valid portion of the timeline
     * might end in the middle of a WAL record. We might've already sent the
     * first half of that partial WAL record to the cascading standby, so that
     * sentPtr > sendTimeLineValidUpto. That's OK; the cascading standby can't
     * replay the partial WAL record either, so it can still follow our
     * timeline switch.
     */
    if sendTimeLineIsHistoric && sendTimeLineValidUpto <= sentPtr {
        /* close the current file. */
        if (*xlogreader).seg.ws_file >= 0 {
            wal_segment_close(xlogreader);
        }

        /* Send CopyDone */
        pq_putmessage_noblock(PqMsg_CopyDone as c_char, null(), 0);
        streamingDoneSending = true;

        WalSndCaughtUp = true;

        elog!(
            DEBUG1,
            "walsender reached end of timeline at %X/%08X (sent up to %X/%08X)",
            /* LSN_FORMAT_ARGS(sendTimeLineValidUpto) */
            (sendTimeLineValidUpto >> 32) as uint32,
            sendTimeLineValidUpto as uint32,
            /* LSN_FORMAT_ARGS(sentPtr) */
            (sentPtr >> 32) as uint32,
            sentPtr as uint32
        );
        return;
    }

    /* Do we have any work to do? */
    Assert!(sentPtr <= SendRqstPtr);
    if SendRqstPtr <= sentPtr {
        WalSndCaughtUp = true;
        return;
    }

    /*
     * Figure out how much to send in one message. If there's no more than
     * MAX_SEND_SIZE bytes to send, send everything. Otherwise send
     * MAX_SEND_SIZE bytes, but round back to logfile or page boundary.
     *
     * The rounding is not only for performance reasons. Walreceiver relies on
     * the fact that we never split a WAL record across two messages. Since a
     * long WAL record is split at page boundary into continuation records,
     * page boundary is always a safe cut-off point. We also assume that
     * SendRqstPtr never points to the middle of a WAL record.
     */
    startptr = sentPtr;
    endptr = startptr;
    /* the int is converted to uint64; the sum wraps */
    endptr = endptr.wrapping_add(MAX_SEND_SIZE as XLogRecPtr);

    /* if we went beyond SendRqstPtr, back off */
    if SendRqstPtr <= endptr {
        endptr = SendRqstPtr;
        if sendTimeLineIsHistoric {
            WalSndCaughtUp = false;
        } else {
            WalSndCaughtUp = true;
        }
    } else {
        /* round down to page boundary. */
        endptr = endptr.wrapping_sub(endptr % XLOG_BLCKSZ as XLogRecPtr);
        WalSndCaughtUp = false;
    }

    /* uint64, converted to size_t */
    nbytes = endptr.wrapping_sub(startptr) as Size;
    Assert!(nbytes <= MAX_SEND_SIZE as Size);

    /*
     * OK to read and send the slice.
     */
    resetStringInfo(&raw mut output_message);
    pq_sendbyte(&raw mut output_message, PqReplMsg_WALData);

    pq_sendint64(&raw mut output_message, startptr); /* dataStart */
    pq_sendint64(&raw mut output_message, SendRqstPtr); /* walEnd */
    pq_sendint64(&raw mut output_message, 0); /* sendtime, filled in last */

    /*
     * Read the log directly into the output buffer to avoid extra memcpy
     * calls.
     */
    /* the size_t is converted to the int parameter */
    enlargeStringInfo(&raw mut output_message, nbytes as c_int);

    /* retry: (the C's goto retry is a continue of this loop, RULES section 8) */
    'retry: loop {
        /* attempt to read WAL from WAL buffers first */
        rbytes = WALReadFromBuffers(
            output_message.data.offset(output_message.len as isize),
            startptr,
            nbytes,
            (*xlogreader).seg.ws_tli,
        );
        /* int += size_t: computed in size_t, converted back to int */
        output_message.len = (output_message.len as Size).wrapping_add(rbytes) as c_int;
        startptr = startptr.wrapping_add(rbytes as XLogRecPtr);
        nbytes = nbytes.wrapping_sub(rbytes);

        /* now read the remaining WAL from WAL file */
        if nbytes > 0
            && !WALRead(
                xlogreader,
                output_message.data.offset(output_message.len as isize),
                startptr,
                nbytes,
                (*xlogreader).seg.ws_tli, /* Pass the current TLI because
                                           * only WalSndSegmentOpen controls
                                           * whether new TLI is needed. */
                errinfo.as_mut_ptr(),
            )
        {
            WALReadRaiseError(errinfo.as_mut_ptr());
        }

        /* See logical_read_xlog_page(). */
        XLByteToSeg(startptr, &raw mut segno, (*xlogreader).segcxt.ws_segsize);
        CheckXLogRemoved(segno, (*xlogreader).seg.ws_tli);

        /*
         * During recovery, the currently-open WAL file might be replaced with the
         * file of the same name retrieved from archive. So we always need to
         * check what we read was valid after reading into the buffer. If it's
         * invalid, we try to open and read the file again.
         */
        if am_cascading_walsender {
            let walsnd: *mut WalSnd = MyWalSnd;
            let reload: bool;

            SpinLockAcquire(&raw mut (*walsnd).mutex);
            reload = (*walsnd).needreload;
            (*walsnd).needreload = false;
            SpinLockRelease(&raw mut (*walsnd).mutex);

            if reload && (*xlogreader).seg.ws_file >= 0 {
                wal_segment_close(xlogreader);

                continue 'retry;
            }
        }

        break;
    }

    /* int += size_t: computed in size_t, converted back to int */
    output_message.len = (output_message.len as Size).wrapping_add(nbytes) as c_int;
    *output_message.data.offset(output_message.len as isize) = b'\0' as c_char;

    /*
     * Fill the send timestamp last, so that it is taken as late as possible.
     */
    resetStringInfo(&raw mut tmpbuf);
    pq_sendint64(&raw mut tmpbuf, GetCurrentTimestamp() as uint64);
    memcpy(
        output_message
            .data
            .add(1 + size_of::<int64>() + size_of::<int64>())
            .cast::<c_void>(),
        tmpbuf.data.cast::<c_void>(),
        size_of::<int64>(),
    );

    pq_putmessage_noblock(
        PqMsg_CopyData as c_char,
        output_message.data,
        output_message.len as usize,
    );

    sentPtr = endptr;

    /* Update shared memory status */
    {
        let walsnd: *mut WalSnd = MyWalSnd;

        SpinLockAcquire(&raw mut (*walsnd).mutex);
        (*walsnd).sentPtr = sentPtr;
        SpinLockRelease(&raw mut (*walsnd).mutex);
    }

    /* Report progress of XLOG streaming in PS display */
    if update_process_title {
        let mut activitymsg: [c_char; 50] = [0; 50]; /* uninitialized in the C */

        snprintf!(
            activitymsg.as_mut_ptr(),
            size_of::<[c_char; 50]>(),
            "streaming %X/%08X",
            /* LSN_FORMAT_ARGS(sentPtr) */
            (sentPtr >> 32) as uint32,
            sentPtr as uint32
        );
        set_ps_display(activitymsg.as_ptr());
    }
}

/*
 * Stream out logically decoded data.
 */
/* its address is compared: a section of its own (port/RULES.md, section 3) */
#[unsafe(link_section = pg_sys::fn_address_section!("xlsendlg"))]
unsafe extern "C" fn XLogSendLogical() {
    pg_func!(XLogSendLogical);
    let record: *mut XLogRecord;
    let mut errm: *mut c_char = null_mut(); /* uninitialized in the C; XLogReadRecord() sets it */

    /*
     * We'll use the current flush point to determine whether we've caught up.
     * This variable is static in order to cache it across calls.  Caching is
     * helpful because GetFlushRecPtr() needs to acquire a heavily-contended
     * spinlock.
     */
    static mut flushPtr: XLogRecPtr = InvalidXLogRecPtr as XLogRecPtr;

    /*
     * Don't know whether we've caught up yet. We'll set WalSndCaughtUp to
     * true in WalSndWaitForWal, if we're actually waiting. We also set to
     * true if XLogReadRecord() had to stop reading but WalSndWaitForWal
     * didn't wait - i.e. when we're shutting down.
     */
    WalSndCaughtUp = false;

    record = XLogReadRecord((*logical_decoding_ctx).reader, &raw mut errm);

    /* xlog record was invalid */
    if !errm.is_null() {
        elog!(
            ERROR,
            "could not find record while sending logically-decoded data: %s",
            errm
        );
    }

    if !record.is_null() {
        /*
         * Note the lack of any call to LagTrackerWrite() which is handled by
         * WalSndUpdateProgress which is called by output plugin through
         * logical decoding write api.
         */
        LogicalDecodingProcessRecord(logical_decoding_ctx, (*logical_decoding_ctx).reader);

        sentPtr = (*(*logical_decoding_ctx).reader).EndRecPtr;
    }

    /*
     * If first time through in this session, initialize flushPtr.  Otherwise,
     * we only need to update flushPtr if EndRecPtr is past it.
     */
    if !XLogRecPtrIsValid(flushPtr) || (*(*logical_decoding_ctx).reader).EndRecPtr >= flushPtr {
        /*
         * For cascading logical WAL senders, we use the replay LSN instead of
         * the flush LSN, since logical decoding on a standby only processes
         * WAL that has been replayed.  This distinction becomes particularly
         * important during shutdown, as new WAL is no longer replayed and the
         * last replayed LSN marks the furthest point up to which decoding can
         * proceed.
         */
        if am_cascading_walsender {
            flushPtr = GetXLogReplayRecPtr(null_mut());
        } else {
            flushPtr = GetFlushRecPtr(null_mut());
        }
    }

    /* If EndRecPtr is still past our flushPtr, it means we caught up. */
    if (*(*logical_decoding_ctx).reader).EndRecPtr >= flushPtr {
        WalSndCaughtUp = true;
    }

    /*
     * If we're caught up and have been requested to stop, have WalSndLoop()
     * terminate the connection in an orderly manner, after writing out all
     * the pending data.
     */
    if WalSndCaughtUp && read_volatile(&raw const got_STOPPING) != 0 {
        write_volatile(&raw mut got_SIGUSR2, true as sig_atomic_t);
    }

    /* Update shared memory status */
    {
        let walsnd: *mut WalSnd = MyWalSnd;

        SpinLockAcquire(&raw mut (*walsnd).mutex);
        (*walsnd).sentPtr = sentPtr;
        SpinLockRelease(&raw mut (*walsnd).mutex);
    }
}

/*
 * Forced shutdown of walsender if wal_sender_shutdown_timeout has expired.
 */
/* pg_noreturn in the C */
unsafe fn WalSndDoneImmediate() -> ! {
    pg_func!(WalSndDoneImmediate);
    let state: WalSndState = (*MyWalSnd).state;

    if (state == WALSNDSTATE_CATCHUP
        || state == WALSNDSTATE_STREAMING
        || state == WALSNDSTATE_STOPPING)
        && !shutdown_stream_done_queued
    {
        /* uninitialized in the C; SetQueryCompletion() fills it */
        let mut qc: MaybeUninit<QueryCompletion> = MaybeUninit::uninit();

        /* Try to inform receiver that XLOG streaming is done */
        SetQueryCompletion(qc.as_mut_ptr(), CMDTAG_COPY, 0);
        EndCommandExtended(qc.as_ptr(), DestRemote, false, true);
        shutdown_stream_done_queued = true;

        /*
         * Note that the output buffer may be full during the forced shutdown
         * of walsender. If pq_flush() is called at that time, the walsender
         * process will be stuck. Therefore, call pq_flush_if_writable()
         * instead. Successful reception of the done message with the
         * walsender forced into a shutdown is not guaranteed.
         */
        pq_flush_if_writable();
    }

    /*
     * Prevent ereport from attempting to send any more messages to the
     * standby. Otherwise, it can cause the process to get stuck if the output
     * buffers are full.
     */
    if whereToSendOutput == DestRemote {
        whereToSendOutput = DestNone;
    }

    ereport!(
        WARNING,
        errmsg!("terminating walsender process due to replication shutdown timeout"),
        errdetail!(
            "Walsender process might have been terminated before all WAL data was replicated to the receiver."
        )
    );

    proc_exit(0);
    /* proc_exit() is pg_noreturn; the bindings declare it returning void */
    pg_unreachable()
}

/*
 * Shutdown if the sender is caught up.
 *
 * NB: This should only be called when the shutdown signal has been received
 * from postmaster.
 *
 * Note that if we determine that there's still more data to send, this
 * function will return control to the caller.
 */
unsafe fn WalSndDone(send_data: WalSndSendDataCallback) {
    let replicatedPtr: XLogRecPtr;

    /* ... let's just be real sure we're caught up ... */
    send_data.unwrap_unchecked()();

    /*
     * To figure out whether all WAL has successfully been replicated, check
     * flush location if valid, write otherwise. Tools like pg_receivewal will
     * usually (unless in synchronous mode) return an invalid flush location.
     */
    replicatedPtr = if XLogRecPtrIsValid((*MyWalSnd).flush) {
        (*MyWalSnd).flush
    } else {
        (*MyWalSnd).write
    };

    if WalSndCaughtUp && sentPtr == replicatedPtr && !pq_is_send_pending() {
        /* uninitialized in the C; SetQueryCompletion() fills it */
        let mut qc: MaybeUninit<QueryCompletion> = MaybeUninit::uninit();

        Assert!(!shutdown_stream_done_queued);

        /* Inform the standby that XLOG streaming is done */
        SetQueryCompletion(qc.as_mut_ptr(), CMDTAG_COPY, 0);
        EndCommandExtended(qc.as_ptr(), DestRemote, false, true);
        shutdown_stream_done_queued = true;

        /*
         * Reset last_reply_timestamp so subsequent WalSndComputeSleeptime()
         * calls ignore wal_sender_timeout during shutdown.
         */
        last_reply_timestamp = 0;

        /*
         * Do not call pq_flush() here, since it can block indefinitely while
         * waiting for the socket to become writable, preventing
         * wal_sender_shutdown_timeout from being enforced. Instead, use the
         * walsender nonblocking flush path so the shutdown timeout continues
         * to be checked while the send buffer drains.
         */
        loop {
            let sleeptime: c_long;

            /*
             * During shutdown, die if the shutdown timeout expires. Call this
             * before WalSndComputeSleeptime() so the timeout is considered
             * when computing sleep time.
             */
            WalSndCheckShutdownTimeout();

            if !pq_is_send_pending() {
                break;
            }

            sleeptime = WalSndComputeSleeptime(GetCurrentTimestamp());

            /* Sleep until something happens or we time out */
            WalSndWait(
                WL_SOCKET_WRITEABLE as uint32,
                sleeptime,
                WAIT_EVENT_WAL_SENDER_WRITE_DATA as uint32,
            );

            /* Clear any already-pending wakeups */
            ResetLatch(MyLatch);

            CHECK_FOR_INTERRUPTS();

            /* Try to flush pending output to the client */
            if pq_flush_if_writable() != 0 {
                WalSndShutdown();
            }
        }

        proc_exit(0);
    }
    if !waiting_for_ping_response {
        WalSndKeepalive(true, InvalidXLogRecPtr as XLogRecPtr);
    }
}

/*
 * Returns the latest point in WAL that has been safely flushed to disk.
 * This should only be called when in recovery.
 *
 * This is called either by cascading walsender to find WAL position to be sent
 * to a cascaded standby or by slot synchronization operation to validate remote
 * slot's lsn before syncing it locally.
 *
 * As a side-effect, *tli is updated to the TLI of the last
 * replayed WAL record.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetStandbyFlushRecPtr(tli: *mut TimeLineID) -> XLogRecPtr {
    let replayPtr: XLogRecPtr;
    let mut replayTLI: TimeLineID = 0; /* uninitialized in the C */
    let receivePtr: XLogRecPtr;
    let mut receiveTLI: TimeLineID = 0; /* uninitialized in the C */
    let mut result: XLogRecPtr;

    Assert!(am_cascading_walsender || IsSyncingReplicationSlots());

    /*
     * We can safely send what's already been replayed. Also, if walreceiver
     * is streaming WAL from the same timeline, we can send anything that it
     * has streamed, but hasn't been replayed yet.
     */

    receivePtr = GetWalRcvFlushRecPtr(null_mut(), &raw mut receiveTLI);
    replayPtr = GetXLogReplayRecPtr(&raw mut replayTLI);

    if !tli.is_null() {
        *tli = replayTLI;
    }

    result = replayPtr;
    if receiveTLI == replayTLI && receivePtr > replayPtr {
        result = receivePtr;
    }

    result
}

/*
 * Request walsenders to reload the currently-open WAL file
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn WalSndRqstFileReload() {
    let mut i: c_int;

    i = 0;
    while i < max_wal_senders {
        /* &WalSndCtl->walsnds[i] */
        let walsnd: *mut WalSnd = (&raw mut (*WalSndCtl).walsnds)
            .cast::<WalSnd>()
            .offset(i as isize);

        SpinLockAcquire(&raw mut (*walsnd).mutex);
        if (*walsnd).pid == 0 {
            SpinLockRelease(&raw mut (*walsnd).mutex);
            i += 1;
            continue;
        }
        (*walsnd).needreload = true;
        SpinLockRelease(&raw mut (*walsnd).mutex);
        i += 1;
    }
}

/*
 * Handle PROCSIG_WALSND_INIT_STOPPING signal.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn HandleWalSndInitStopping() {
    Assert!(am_walsender);

    /*
     * If replication has not yet started, die like with SIGTERM. If
     * replication is active, only set a flag and wake up the main loop. It
     * will send any outstanding WAL, wait for it to be replicated to the
     * standby, and then exit gracefully.
     */
    if read_volatile(&raw const replication_active) == 0 {
        kill(MyProcPid, SIGTERM);
    } else {
        write_volatile(&raw mut got_STOPPING, true as sig_atomic_t);
    }

    /* latch will be set by procsignal_sigusr1_handler */
}

/*
 * SIGUSR2: set flag to do a last cycle and shut down afterwards. The WAL
 * sender should already have been switched to WALSNDSTATE_STOPPING at
 * this point.
 */
/* SIGNAL_ARGS: the arguments are not used, as in the C */
#[allow(unused_variables)]
unsafe extern "C" fn WalSndLastCycleHandler(
    postgres_signal_arg: c_int,
    pg_siginfo: *const pg_signal_info,
) {
    write_volatile(&raw mut got_SIGUSR2, true as sig_atomic_t);
    SetLatch(MyLatch);
}

/* Set up signal handlers */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn WalSndSignals() {
    /* Set up signal handlers */
    pqsignal(SIGHUP, Some(SignalHandlerForConfigReload));
    pqsignal(SIGINT, Some(StatementCancelHandler)); /* query cancel */
    pqsignal(SIGTERM, Some(die)); /* request shutdown */
    /* SIGQUIT handler was already set up by InitPostmasterChild */
    InitializeTimeouts(); /* establishes SIGALRM handler */
    pqsignal(SIGPIPE, PG_SIG_IGN());
    pqsignal(SIGUSR1, Some(procsignal_sigusr1_handler));
    pqsignal(SIGUSR2, Some(WalSndLastCycleHandler)); /* request a last cycle and
     * shutdown */

    /* Reset some signals that are accepted by postmaster but not here */
    pqsignal(SIGCHLD, PG_SIG_DFL());
}

/* Register shared-memory space needed by walsender */
/* arg is not used, as in the C */
#[allow(unused_variables)]
unsafe extern "C" fn WalSndShmemRequest(arg: *mut c_void) {
    let mut size: Size;

    size = offset_of!(WalSndCtlData, walsnds);
    size = add_size(size, mul_size(max_wal_senders as Size, size_of::<WalSnd>()));
    /* the size_t is converted to the field's ssize_t */
    ShmemRequestStruct!(
        name: c"Wal Sender Ctl".as_ptr(),
        size: size as isize,
        ptr: (&raw mut WalSndCtl).cast::<*mut c_void>(),
    );
}

/* Initialize walsender-related shared memory */
/* arg is not used, as in the C */
#[allow(unused_variables)]
unsafe extern "C" fn WalSndShmemInit(arg: *mut c_void) {
    /* for (int i = 0; ...): i belongs to the loop */
    {
        let mut i: c_int = 0;
        while i < NUM_SYNC_REP_WAIT_MODE {
            /* &(WalSndCtl->SyncRepQueue[i]) */
            dlist_init(
                (&raw mut (*WalSndCtl).SyncRepQueue)
                    .cast::<dlist_head>()
                    .offset(i as isize),
            );
            i += 1;
        }
    }

    /* for (int i = 0; ...): i belongs to the loop */
    {
        let mut i: c_int = 0;
        while i < max_wal_senders {
            /* &WalSndCtl->walsnds[i] */
            let walsnd: *mut WalSnd = (&raw mut (*WalSndCtl).walsnds)
                .cast::<WalSnd>()
                .offset(i as isize);

            SpinLockInit(&raw mut (*walsnd).mutex);
            i += 1;
        }
    }

    ConditionVariableInit(&raw mut (*WalSndCtl).wal_flush_cv);
    ConditionVariableInit(&raw mut (*WalSndCtl).wal_replay_cv);
    ConditionVariableInit(&raw mut (*WalSndCtl).wal_confirm_rcv_cv);
}

/*
 * Wake up physical, logical or both kinds of walsenders
 *
 * The distinction between physical and logical walsenders is done, because:
 * - physical walsenders can't send data until it's been flushed
 * - logical walsenders on standby can't decode and send data until it's been
 *   applied
 *
 * For cascading replication we need to wake up physical walsenders separately
 * from logical walsenders (see the comment before calling WalSndWakeup() in
 * ApplyWalRecord() for more details).
 *
 * This will be called inside critical sections, so throwing an error is not
 * advisable.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn WalSndWakeup(physical: bool, logical: bool) {
    /*
     * Wake up all the walsenders waiting on WAL being flushed or replayed
     * respectively.  Note that waiting walsender would have prepared to sleep
     * on the CV (i.e., added itself to the CV's waitlist) in WalSndWait()
     * before actually waiting.
     */
    if physical {
        ConditionVariableBroadcast(&raw mut (*WalSndCtl).wal_flush_cv);
    }

    if logical {
        ConditionVariableBroadcast(&raw mut (*WalSndCtl).wal_replay_cv);
    }
}

/*
 * Wait for readiness on the FeBe socket, or a timeout.  The mask should be
 * composed of optional WL_SOCKET_WRITEABLE and WL_SOCKET_READABLE flags.  Exit
 * on postmaster death.
 */
unsafe fn WalSndWait(socket_events: uint32, timeout: c_long, wait_event: uint32) {
    /* uninitialized in the C; WaitEventSetWait() fills it */
    let mut event: MaybeUninit<WaitEvent> = MaybeUninit::uninit();

    ModifyWaitEvent(FeBeWaitSet, FeBeWaitSetSocketPos, socket_events, null_mut());

    /*
     * We use a condition variable to efficiently wake up walsenders in
     * WalSndWakeup().
     *
     * Every walsender prepares to sleep on a shared memory CV. Note that it
     * just prepares to sleep on the CV (i.e., adds itself to the CV's
     * waitlist), but does not actually wait on the CV (IOW, it never calls
     * ConditionVariableSleep()). It still uses WaitEventSetWait() for
     * waiting, because we also need to wait for socket events. The processes
     * (startup process, walreceiver etc.) wanting to wake up walsenders use
     * ConditionVariableBroadcast(), which in turn calls SetLatch(), helping
     * walsenders come out of WaitEventSetWait().
     *
     * This approach is simple and efficient because, one doesn't have to loop
     * through all the walsenders slots, with a spinlock acquisition and
     * release for every iteration, just to wake up only the waiting
     * walsenders. It makes WalSndWakeup() callers' life easy.
     *
     * XXX: A desirable future improvement would be to add support for CVs
     * into WaitEventSetWait().
     *
     * And, we use separate shared memory CVs for physical and logical
     * walsenders for selective wake ups, see WalSndWakeup() for more details.
     *
     * If the wait event is WAIT_FOR_STANDBY_CONFIRMATION, wait on another CV
     * until awakened by physical walsenders after the walreceiver confirms
     * the receipt of the LSN.
     */
    if wait_event == WAIT_EVENT_WAIT_FOR_STANDBY_CONFIRMATION as uint32 {
        ConditionVariablePrepareToSleep(&raw mut (*WalSndCtl).wal_confirm_rcv_cv);
    } else if (*MyWalSnd).kind == REPLICATION_KIND_PHYSICAL {
        ConditionVariablePrepareToSleep(&raw mut (*WalSndCtl).wal_flush_cv);

        /*
         * Recheck the conditions tested by XLogSendPhysical() now that we're
         * on the waitlist. Otherwise, we could miss a wakeup for a WAL flush,
         * promotion, or timeline switch that occurred before we joined it.
         */
        if wait_event == WAIT_EVENT_WAL_SENDER_MAIN as uint32
            && !sendTimeLineIsHistoric
            && !pq_is_send_pending()
        {
            let flushPtr: XLogRecPtr;
            let mut becameHistoric: bool = false;

            Assert!(WalSndCaughtUp);
            Assert!(!streamingDoneSending);

            if am_cascading_walsender {
                let mut flushTLI: TimeLineID = 0; /* uninitialized in the C */

                flushPtr = GetStandbyFlushRecPtr(&raw mut flushTLI);

                /*
                 * Promotion or a timeline switch need not advance the flush
                 * pointer.  Let XLogSendPhysical() handle the now-historic
                 * timeline.
                 */
                becameHistoric = !RecoveryInProgress() || sendTimeLine != flushTLI;
            } else {
                flushPtr = GetFlushRecPtr(null_mut());
            }

            if flushPtr > sentPtr || becameHistoric {
                ConditionVariableCancelSleep();
                return;
            }
        }
    } else if (*MyWalSnd).kind == REPLICATION_KIND_LOGICAL {
        ConditionVariablePrepareToSleep(&raw mut (*WalSndCtl).wal_replay_cv);
    }

    if WaitEventSetWait(FeBeWaitSet, timeout, event.as_mut_ptr(), 1, wait_event) == 1
        && ((*event.as_ptr()).events & WL_POSTMASTER_DEATH as uint32) != 0
    {
        ConditionVariableCancelSleep();
        proc_exit(1);
    }

    ConditionVariableCancelSleep();
}

/*
 * Signal all walsenders to move to stopping state.
 *
 * This will trigger walsenders to move to a state where no further WAL can be
 * generated. See this file's header for details.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn WalSndInitStopping() {
    let mut i: c_int;

    i = 0;
    while i < max_wal_senders {
        /* &WalSndCtl->walsnds[i] */
        let walsnd: *mut WalSnd = (&raw mut (*WalSndCtl).walsnds)
            .cast::<WalSnd>()
            .offset(i as isize);
        let pid: pid_t;

        SpinLockAcquire(&raw mut (*walsnd).mutex);
        pid = (*walsnd).pid;
        SpinLockRelease(&raw mut (*walsnd).mutex);

        if pid == 0 {
            i += 1;
            continue;
        }

        SendProcSignal(
            pid,
            PROCSIG_WALSND_INIT_STOPPING,
            INVALID_PROC_NUMBER as ProcNumber,
        );
        i += 1;
    }
}

/*
 * Wait that all the WAL senders have quit or reached the stopping state. This
 * is used by the checkpointer to control when the shutdown checkpoint can
 * safely be performed.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn WalSndWaitStopping() {
    loop {
        let mut i: c_int;
        let mut all_stopped: bool = true;

        i = 0;
        while i < max_wal_senders {
            /* &WalSndCtl->walsnds[i] */
            let walsnd: *mut WalSnd = (&raw mut (*WalSndCtl).walsnds)
                .cast::<WalSnd>()
                .offset(i as isize);

            SpinLockAcquire(&raw mut (*walsnd).mutex);

            if (*walsnd).pid == 0 {
                SpinLockRelease(&raw mut (*walsnd).mutex);
                i += 1;
                continue;
            }

            if (*walsnd).state != WALSNDSTATE_STOPPING {
                all_stopped = false;
                SpinLockRelease(&raw mut (*walsnd).mutex);
                break;
            }
            SpinLockRelease(&raw mut (*walsnd).mutex);
            i += 1;
        }

        /* safe to leave if confirmation is done for all WAL senders */
        if all_stopped {
            return;
        }

        pg_usleep(10000); /* wait for 10 msec */
    }
}

/* Set state for current walsender (only called in walsender) */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn WalSndSetState(state: WalSndState) {
    let walsnd: *mut WalSnd = MyWalSnd;

    Assert!(am_walsender);

    if (*walsnd).state == state {
        return;
    }

    SpinLockAcquire(&raw mut (*walsnd).mutex);
    (*walsnd).state = state;
    SpinLockRelease(&raw mut (*walsnd).mutex);
}

/*
 * Return a string constant representing the state. This is used
 * in system views, and should *not* be translated.
 */
unsafe fn WalSndGetStateString(state: WalSndState) -> *const c_char {
    match state {
        WALSNDSTATE_STARTUP => return c"startup".as_ptr(),
        WALSNDSTATE_BACKUP => return c"backup".as_ptr(),
        WALSNDSTATE_CATCHUP => return c"catchup".as_ptr(),
        WALSNDSTATE_STREAMING => return c"streaming".as_ptr(),
        WALSNDSTATE_STOPPING => return c"stopping".as_ptr(),
        _ => {}
    }
    c"UNKNOWN".as_ptr()
}

unsafe fn offset_to_interval(offset: TimeOffset) -> *mut Interval {
    let result: *mut Interval = palloc_object::<Interval>();

    (*result).month = 0;
    (*result).day = 0;
    (*result).time = offset;

    result
}

/*
 * Returns activity of walsenders, including pids and xlog locations sent to
 * standby servers.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_stat_get_wal_senders(fcinfo: FunctionCallInfo) -> Datum {
    /* #define PG_STAT_GET_WAL_SENDERS_COLS 12: an int */
    const PG_STAT_GET_WAL_SENDERS_COLS: c_int = 12;
    let rsinfo: *mut ReturnSetInfo = (*fcinfo).resultinfo as *mut ReturnSetInfo;
    /* uninitialized in the C; SyncRepGetCandidateStandbys() sets it */
    let mut sync_standbys: *mut SyncRepStandbyData = null_mut();
    let num_standbys: c_int;
    let mut i: c_int;

    InitMaterializedSRF(fcinfo, 0);

    /*
     * Get the currently active synchronous standbys.  This could be out of
     * date before we're done, but we'll use the data anyway.
     */
    num_standbys = SyncRepGetCandidateStandbys(&raw mut sync_standbys);

    i = 0;
    while i < max_wal_senders {
        /* &WalSndCtl->walsnds[i] */
        let walsnd: *mut WalSnd = (&raw mut (*WalSndCtl).walsnds)
            .cast::<WalSnd>()
            .offset(i as isize);
        let sent_ptr: XLogRecPtr;
        let write: XLogRecPtr;
        let flush: XLogRecPtr;
        let apply: XLogRecPtr;
        let writeLag: TimeOffset;
        let flushLag: TimeOffset;
        let applyLag: TimeOffset;
        let mut priority: c_int;
        let pid: c_int;
        let state: WalSndState;
        let replyTime: TimestampTz;
        let mut is_sync_standby: bool;
        /* uninitialized in the C */
        let mut values: [Datum; PG_STAT_GET_WAL_SENDERS_COLS as usize] =
            [0; PG_STAT_GET_WAL_SENDERS_COLS as usize];
        let mut nulls: [bool; PG_STAT_GET_WAL_SENDERS_COLS as usize] =
            [false; PG_STAT_GET_WAL_SENDERS_COLS as usize];
        let mut j: c_int;

        /* Collect data from shared memory */
        SpinLockAcquire(&raw mut (*walsnd).mutex);
        if (*walsnd).pid == 0 {
            SpinLockRelease(&raw mut (*walsnd).mutex);
            i += 1;
            continue;
        }
        pid = (*walsnd).pid;
        sent_ptr = (*walsnd).sentPtr;
        state = (*walsnd).state;
        write = (*walsnd).write;
        flush = (*walsnd).flush;
        apply = (*walsnd).apply;
        writeLag = (*walsnd).writeLag;
        flushLag = (*walsnd).flushLag;
        applyLag = (*walsnd).applyLag;
        priority = (*walsnd).sync_standby_priority;
        replyTime = (*walsnd).replyTime;
        SpinLockRelease(&raw mut (*walsnd).mutex);

        /*
         * Detect whether walsender is/was considered synchronous.  We can
         * provide some protection against stale data by checking the PID
         * along with walsnd_index.
         */
        is_sync_standby = false;
        j = 0;
        while j < num_standbys {
            /* sync_standbys[j] */
            if (*sync_standbys.offset(j as isize)).walsnd_index == i
                && (*sync_standbys.offset(j as isize)).pid == pid
            {
                is_sync_standby = true;
                break;
            }
            j += 1;
        }

        values[0] = Int32GetDatum(pid);

        if !has_privs_of_role(GetUserId(), ROLE_PG_READ_ALL_STATS as Oid) {
            /*
             * Only superusers and roles with privileges of pg_read_all_stats
             * can see details. Other users only get the pid value to know
             * it's a walsender, but no details.
             */
            MemSet(
                nulls.as_mut_ptr().add(1),
                true as c_int,
                (PG_STAT_GET_WAL_SENDERS_COLS - 1) as Size,
            );
        } else {
            values[1] = CStringGetTextDatum(WalSndGetStateString(state));

            if !XLogRecPtrIsValid(sent_ptr) {
                nulls[2] = true;
            }
            values[2] = LSNGetDatum(sent_ptr);

            if !XLogRecPtrIsValid(write) {
                nulls[3] = true;
            }
            values[3] = LSNGetDatum(write);

            if !XLogRecPtrIsValid(flush) {
                nulls[4] = true;
            }
            values[4] = LSNGetDatum(flush);

            if !XLogRecPtrIsValid(apply) {
                nulls[5] = true;
            }
            values[5] = LSNGetDatum(apply);

            /*
             * Treat a standby such as a pg_basebackup background process
             * which always returns an invalid flush location, as an
             * asynchronous standby.
             */
            priority = if XLogRecPtrIsValid(flush) {
                priority
            } else {
                0
            };

            if writeLag < 0 {
                nulls[6] = true;
            } else {
                values[6] = IntervalPGetDatum(offset_to_interval(writeLag));
            }

            if flushLag < 0 {
                nulls[7] = true;
            } else {
                values[7] = IntervalPGetDatum(offset_to_interval(flushLag));
            }

            if applyLag < 0 {
                nulls[8] = true;
            } else {
                values[8] = IntervalPGetDatum(offset_to_interval(applyLag));
            }

            values[9] = Int32GetDatum(priority);

            /*
             * More easily understood version of standby state. This is purely
             * informational.
             *
             * In quorum-based sync replication, the role of each standby
             * listed in synchronous_standby_names can be changing very
             * frequently. Any standbys considered as "sync" at one moment can
             * be switched to "potential" ones at the next moment. So, it's
             * basically useless to report "sync" or "potential" as their sync
             * states. We report just "quorum" for them.
             */
            if priority == 0 {
                values[10] = CStringGetTextDatum(c"async".as_ptr());
            } else if is_sync_standby {
                /* the uint8 is promoted to int for the comparison */
                values[10] = if (*SyncRepConfig).syncrep_method as c_int == SYNC_REP_PRIORITY {
                    CStringGetTextDatum(c"sync".as_ptr())
                } else {
                    CStringGetTextDatum(c"quorum".as_ptr())
                };
            } else {
                values[10] = CStringGetTextDatum(c"potential".as_ptr());
            }

            if replyTime == 0 {
                nulls[11] = true;
            } else {
                values[11] = TimestampTzGetDatum(replyTime);
            }
        }

        tuplestore_putvalues(
            (*rsinfo).setResult,
            (*rsinfo).setDesc,
            values.as_ptr(),
            nulls.as_ptr(),
        );
        i += 1;
    }

    0 as Datum
}

/*
 * Send a keepalive message to standby.
 *
 * If requestReply is set, the message requests the other party to send
 * a message back to us, for heartbeat purposes.  We also set a flag to
 * let nearby code know that we're waiting for that response, to avoid
 * repeated requests.
 *
 * writePtr is the location up to which the WAL is sent. It is essentially
 * the same as sentPtr but in some cases, we need to send keep alive before
 * sentPtr is updated like when skipping empty transactions.
 */
unsafe fn WalSndKeepalive(requestReply: bool, writePtr: XLogRecPtr) {
    pg_func!(WalSndKeepalive);
    elog!(DEBUG2, "sending replication keepalive");

    /* construct the message... */
    resetStringInfo(&raw mut output_message);
    pq_sendbyte(&raw mut output_message, PqReplMsg_Keepalive);
    pq_sendint64(
        &raw mut output_message,
        if XLogRecPtrIsValid(writePtr) {
            writePtr
        } else {
            sentPtr
        },
    );
    pq_sendint64(&raw mut output_message, GetCurrentTimestamp() as uint64);
    /* the int is converted to uint8 */
    pq_sendbyte(
        &raw mut output_message,
        (if requestReply { 1 } else { 0 }) as uint8,
    );

    /* ... and send it wrapped in CopyData */
    pq_putmessage_noblock(
        PqMsg_CopyData as c_char,
        output_message.data,
        output_message.len as usize,
    );

    /* Set local flag */
    if requestReply {
        waiting_for_ping_response = true;
    }
}

/*
 * Send keepalive message if too much time has elapsed.
 */
unsafe fn WalSndKeepaliveIfNecessary() {
    let ping_time: TimestampTz;

    /*
     * Don't send keepalive messages if timeouts are globally disabled or
     * we're doing something not partaking in timeouts.
     */
    if wal_sender_timeout <= 0 || last_reply_timestamp <= 0 {
        return;
    }

    if waiting_for_ping_response {
        return;
    }

    /*
     * If half of wal_sender_timeout has lapsed without receiving any reply
     * from the standby, send a keep-alive message to the standby requesting
     * an immediate reply.
     */
    ping_time =
        TimestampTzPlusMilliseconds(last_reply_timestamp, (wal_sender_timeout / 2) as int64);
    if last_processing >= ping_time {
        WalSndKeepalive(true, InvalidXLogRecPtr as XLogRecPtr);

        /* Try to flush pending output to the client */
        if pq_flush_if_writable() != 0 {
            WalSndShutdown();
        }
    }
}

/*
 * Record the end of the WAL and the time it was flushed locally, so that
 * LagTrackerRead can compute the elapsed time (lag) when this WAL location is
 * eventually reported to have been written, flushed and applied by the
 * standby in a reply message.
 */
unsafe fn LagTrackerWrite(lsn: XLogRecPtr, local_flush_time: TimestampTz) {
    let new_write_head: c_int;
    let mut i: c_int;

    if !am_walsender {
        return;
    }

    /*
     * If the lsn hasn't advanced since last time, then do nothing.  This way
     * we only record a new sample when new WAL has been written.
     */
    if (*lag_tracker).last_lsn == lsn {
        return;
    }
    (*lag_tracker).last_lsn = lsn;

    /*
     * If advancing the write head of the circular buffer would crash into any
     * of the read heads, then the buffer is full.  In other words, the
     * slowest reader (presumably apply) is the one that controls the release
     * of space.
     */
    new_write_head = (*lag_tracker).write_head.wrapping_add(1) % LAG_TRACKER_BUFFER_SIZE;
    i = 0;
    while i < NUM_SYNC_REP_WAIT_MODE {
        /*
         * If the buffer is full, move the slowest reader to a separate
         * overflow entry and free its space in the buffer so the write head
         * can advance.
         */
        if new_write_head
            == *(&raw mut (*lag_tracker).read_heads)
                .cast::<c_int>()
                .offset(i as isize)
        {
            *(&raw mut (*lag_tracker).overflowed)
                .cast::<WalTimeSample>()
                .offset(i as isize) = *(&raw mut (*lag_tracker).buffer)
                .cast::<WalTimeSample>()
                .offset(
                    *(&raw mut (*lag_tracker).read_heads)
                        .cast::<c_int>()
                        .offset(i as isize) as isize,
                );
            *(&raw mut (*lag_tracker).read_heads)
                .cast::<c_int>()
                .offset(i as isize) = -1;
        }
        i += 1;
    }

    /* Store a sample at the current write head position. */
    (*(&raw mut (*lag_tracker).buffer)
        .cast::<WalTimeSample>()
        .offset((*lag_tracker).write_head as isize))
    .lsn = lsn;
    (*(&raw mut (*lag_tracker).buffer)
        .cast::<WalTimeSample>()
        .offset((*lag_tracker).write_head as isize))
    .time = local_flush_time;
    (*lag_tracker).write_head = new_write_head;
}

/*
 * Find out how much time has elapsed between the moment WAL location 'lsn'
 * (or the highest known earlier LSN) was flushed locally and the time 'now'.
 * We have a separate read head for each of the reported LSN locations we
 * receive in replies from standby; 'head' controls which read head is
 * used.  Whenever a read head crosses an LSN which was written into the
 * lag buffer with LagTrackerWrite, we can use the associated timestamp to
 * find out the time this LSN (or an earlier one) was flushed locally, and
 * therefore compute the lag.
 *
 * Return -1 if no new sample data is available, and otherwise the elapsed
 * time in microseconds.
 */
unsafe fn LagTrackerRead(head: c_int, lsn: XLogRecPtr, now: TimestampTz) -> TimeOffset {
    let mut time: TimestampTz = 0;

    /*
     * If 'lsn' has not passed the WAL position stored in the overflow entry,
     * return the elapsed time (in microseconds) since the saved local flush
     * time. If the flush time is in the future (due to clock drift), return
     * -1 to treat as no valid sample.
     *
     * Otherwise, switch back to using the buffer to control the read head and
     * compute the elapsed time.  The read head is then reset to point to the
     * oldest entry in the buffer.
     */
    if *(&raw mut (*lag_tracker).read_heads)
        .cast::<c_int>()
        .offset(head as isize)
        == -1
    {
        if (*(&raw mut (*lag_tracker).overflowed)
            .cast::<WalTimeSample>()
            .offset(head as isize))
        .lsn > lsn
        {
            return if now
                >= (*(&raw mut (*lag_tracker).overflowed)
                    .cast::<WalTimeSample>()
                    .offset(head as isize))
                .time
            {
                now.wrapping_sub(
                    (*(&raw mut (*lag_tracker).overflowed)
                        .cast::<WalTimeSample>()
                        .offset(head as isize))
                    .time,
                )
            } else {
                -1
            };
        }

        time = (*(&raw mut (*lag_tracker).overflowed)
            .cast::<WalTimeSample>()
            .offset(head as isize))
        .time;
        *(&raw mut (*lag_tracker).last_read)
            .cast::<WalTimeSample>()
            .offset(head as isize) = *(&raw mut (*lag_tracker).overflowed)
            .cast::<WalTimeSample>()
            .offset(head as isize);
        *(&raw mut (*lag_tracker).read_heads)
            .cast::<c_int>()
            .offset(head as isize) =
            (*lag_tracker).write_head.wrapping_add(1) % LAG_TRACKER_BUFFER_SIZE;
    }

    /* Read all unread samples up to this LSN or end of buffer. */
    while *(&raw mut (*lag_tracker).read_heads)
        .cast::<c_int>()
        .offset(head as isize)
        != (*lag_tracker).write_head
        && (*(&raw mut (*lag_tracker).buffer)
            .cast::<WalTimeSample>()
            .offset(
                *(&raw mut (*lag_tracker).read_heads)
                    .cast::<c_int>()
                    .offset(head as isize) as isize,
            ))
        .lsn <= lsn
    {
        time = (*(&raw mut (*lag_tracker).buffer)
            .cast::<WalTimeSample>()
            .offset(
                *(&raw mut (*lag_tracker).read_heads)
                    .cast::<c_int>()
                    .offset(head as isize) as isize,
            ))
        .time;
        *(&raw mut (*lag_tracker).last_read)
            .cast::<WalTimeSample>()
            .offset(head as isize) = *(&raw mut (*lag_tracker).buffer)
            .cast::<WalTimeSample>()
            .offset(
                *(&raw mut (*lag_tracker).read_heads)
                    .cast::<c_int>()
                    .offset(head as isize) as isize,
            );
        *(&raw mut (*lag_tracker).read_heads)
            .cast::<c_int>()
            .offset(head as isize) = (*(&raw mut (*lag_tracker).read_heads)
            .cast::<c_int>()
            .offset(head as isize))
        .wrapping_add(1)
            % LAG_TRACKER_BUFFER_SIZE;
    }

    /*
     * If the lag tracker is empty, that means the standby has processed
     * everything we've ever sent so we should now clear 'last_read'.  If we
     * didn't do that, we'd risk using a stale and irrelevant sample for
     * interpolation at the beginning of the next burst of WAL after a period
     * of idleness.
     */
    if *(&raw mut (*lag_tracker).read_heads)
        .cast::<c_int>()
        .offset(head as isize)
        == (*lag_tracker).write_head
    {
        (*(&raw mut (*lag_tracker).last_read)
            .cast::<WalTimeSample>()
            .offset(head as isize))
        .time = 0;
    }

    if time > now {
        /* If the clock somehow went backwards, treat as not found. */
        return -1;
    } else if time == 0 {
        /*
         * We didn't cross a time.  If there is a future sample that we
         * haven't reached yet, and we've already reached at least one sample,
         * let's interpolate the local flushed time.  This is mainly useful
         * for reporting a completely stuck apply position as having
         * increasing lag, since otherwise we'd have to wait for it to
         * eventually start moving again and cross one of our samples before
         * we can show the lag increasing.
         */
        if *(&raw mut (*lag_tracker).read_heads)
            .cast::<c_int>()
            .offset(head as isize)
            == (*lag_tracker).write_head
        {
            /* There are no future samples, so we can't interpolate. */
            return -1;
        } else if (*(&raw mut (*lag_tracker).last_read)
            .cast::<WalTimeSample>()
            .offset(head as isize))
        .time
            != 0
        {
            /* We can interpolate between last_read and the next sample. */
            let fraction: f64;
            let prev: WalTimeSample = *(&raw mut (*lag_tracker).last_read)
                .cast::<WalTimeSample>()
                .offset(head as isize);
            let next: WalTimeSample = *(&raw mut (*lag_tracker).buffer)
                .cast::<WalTimeSample>()
                .offset(
                    *(&raw mut (*lag_tracker).read_heads)
                        .cast::<c_int>()
                        .offset(head as isize) as isize,
                );

            if lsn < prev.lsn {
                /*
                 * Reported LSNs shouldn't normally go backwards, but it's
                 * possible when there is a timeline change.  Treat as not
                 * found.
                 */
                return -1;
            }

            Assert!(prev.lsn < next.lsn);

            if prev.time > next.time {
                /* If the clock somehow went backwards, treat as not found. */
                return -1;
            }

            /* See how far we are between the previous and next samples. */
            fraction = lsn.wrapping_sub(prev.lsn) as f64 / next.lsn.wrapping_sub(prev.lsn) as f64;

            /* Scale the local flush time proportionally. */
            /*
             * (TimestampTz) of a double: the C's conversion, as compiled C
             * gives it on each CPU (RULES section 5)
             */
            time = double_to_int64_as_c(
                prev.time as f64 + next.time.wrapping_sub(prev.time) as f64 * fraction,
            );
        } else {
            /*
             * We have only a future sample, implying that we were entirely
             * caught up but and now there is a new burst of WAL and the
             * standby hasn't processed the first sample yet.  Until the
             * standby reaches the future sample the best we can do is report
             * the hypothetical lag if that sample were to be replayed now.
             */
            time = (*(&raw mut (*lag_tracker).buffer)
                .cast::<WalTimeSample>()
                .offset(
                    *(&raw mut (*lag_tracker).read_heads)
                        .cast::<c_int>()
                        .offset(head as isize) as isize,
                ))
            .time;
        }
    }

    /* Return the elapsed time since local flush time in microseconds. */
    Assert!(time != 0);
    now.wrapping_sub(time)
}
