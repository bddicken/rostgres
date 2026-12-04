/*-------------------------------------------------------------------------
 *
 * walreceiver.rs
 *
 * The WAL receiver process (walreceiver) is new as of Postgres 9.0. It
 * is the process in the standby server that takes charge of receiving
 * XLOG records from a primary server during streaming replication.
 *
 * When the startup process determines that it's time to start streaming,
 * it instructs postmaster to start walreceiver. Walreceiver first connects
 * to the primary server (it will be served by a walsender process
 * in the primary server), and then keeps receiving XLOG records and
 * writing them to the disk as long as the connection is alive. As XLOG
 * records are received and flushed to disk, it updates the
 * WalRcv->flushedUpto variable in shared memory, to inform the startup
 * process of how far it can proceed with XLOG replay.
 *
 * A WAL receiver cannot directly load GUC parameters used when establishing
 * its connection to the primary. Instead it relies on parameter values
 * that are passed down by the startup process when streaming is requested.
 * This applies, for example, to the replication slot and the connection
 * string to be used for the connection with the primary.
 *
 * If the primary server ends streaming, but doesn't disconnect, walreceiver
 * goes into "waiting" mode, and waits for the startup process to give new
 * instructions. The startup process will treat that the same as
 * disconnection, and will rescan the archive/pg_wal directory. But when the
 * startup process wants to try streaming replication again, it will just
 * nudge the existing walreceiver process that's waiting, instead of launching
 * a new one.
 *
 * Normal termination is by SIGTERM, which instructs the walreceiver to
 * ereport(FATAL). Emergency termination is by SIGQUIT; like any postmaster
 * child process, the walreceiver will simply abort and exit on SIGQUIT. A
 * close of the connection and a FATAL error are treated not as a crash but as
 * normal operation.
 *
 * This file contains the server-facing parts of walreceiver. The libpq-
 * specific parts are in the libpqwalreceiver module. It's loaded
 * dynamically to avoid linking the server with libpq.
 *
 * Portions Copyright (c) 2010-2026, PostgreSQL Global Development Group
 *
 *
 * IDENTIFICATION
 *	  src/backend/replication/walreceiver.rs
 *
 * Ported from walreceiver.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::{offset_of, size_of};
use core::ptr::{null_mut, read_volatile, write_volatile};

use pg_sys::libc::{ENOSPC, errno, memset, strcmp};
use pg_sys::*;

pg_check_decl!(WalReceiverMain(_, _));
pg_check_decl!(WalRcvRequestApplyReply());
pg_check_decl!(pg_stat_get_wal_receiver(_));

/*
 * GUC variables.  (Other variables that affect walreceiver are in xlog.c
 * because they're passed down from the startup process, for better
 * synchronization.)
 */
/* uninitialized in the C: tentative definitions (common symbols), so zero */
#[unsafe(no_mangle)]
pub static mut wal_receiver_status_interval: c_int = 0;
#[unsafe(no_mangle)]
pub static mut wal_receiver_timeout: c_int = 0;
#[unsafe(no_mangle)]
pub static mut hot_standby_feedback: bool = false;

/* libpqwalreceiver connection */
static mut wrconn: *mut WalReceiverConn = null_mut();
#[unsafe(no_mangle)]
pub static mut WalReceiverFunctions: *mut WalReceiverFunctionsType = null_mut();

/* the exported variables have the types replication/walreceiver.h declares */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut c_int; 4] = [
            &raw mut pg_sys::wal_receiver_status_interval,
            &raw mut wal_receiver_status_interval,
            &raw mut pg_sys::wal_receiver_timeout,
            &raw mut wal_receiver_timeout,
        ];
        let _: [*mut bool; 2] = [
            &raw mut pg_sys::hot_standby_feedback,
            &raw mut hot_standby_feedback,
        ];
        let _: [*mut *mut WalReceiverFunctionsType; 2] = [
            &raw mut pg_sys::WalReceiverFunctions,
            &raw mut WalReceiverFunctions,
        ];
    }
};

/*
 * These variables are used similarly to openLogFile/SegNo,
 * but for walreceiver to write the XLOG. recvFileTLI is the TimeLineID
 * corresponding the filename of recvFile.
 */
static mut recvFile: c_int = -1;
static mut recvFileTLI: TimeLineID = 0;
static mut recvSegNo: XLogSegNo = 0;

/*
 * LogstreamResult indicates the byte positions that we have already
 * written/fsynced.
 */
/* the C's struct has no tag; this name is the port's */
#[repr(C)]
struct LogstreamResultData {
    Write: XLogRecPtr, /* last byte + 1 written out in the standby */
    Flush: XLogRecPtr, /* last byte + 1 flushed in the standby */
}

const _: () = assert!(
    size_of::<LogstreamResultData>() == 16
        && offset_of!(LogstreamResultData, Write) == 0
        && offset_of!(LogstreamResultData, Flush) == 8
);

static mut LogstreamResult: LogstreamResultData = LogstreamResultData { Write: 0, Flush: 0 };

/*
 * Reasons to wake up and perform periodic tasks.
 */
/* typedef enum WalRcvWakeupReason: an enum with no negative value, unsigned int */
type WalRcvWakeupReason = c_uint;
const WALRCV_WAKEUP_TERMINATE: WalRcvWakeupReason = 0;
const WALRCV_WAKEUP_PING: WalRcvWakeupReason = 1;
const WALRCV_WAKEUP_REPLY: WalRcvWakeupReason = 2;
const WALRCV_WAKEUP_HSFEEDBACK: WalRcvWakeupReason = 3;
/* #define NUM_WALRCV_WAKEUPS (WALRCV_WAKEUP_HSFEEDBACK + 1): an int */
const NUM_WALRCV_WAKEUPS: c_int = WALRCV_WAKEUP_HSFEEDBACK as c_int + 1;

/*
 * Wake up times for periodic tasks.
 */
static mut wakeup: [TimestampTz; NUM_WALRCV_WAKEUPS as usize] = [0; NUM_WALRCV_WAKEUPS as usize];

/* &wakeup[reason]; every caller passes one of the four reasons */
#[inline(always)]
unsafe fn wakeup_at(reason: WalRcvWakeupReason) -> *mut TimestampTz {
    (&raw mut wakeup).cast::<TimestampTz>().add(reason as usize)
}

static mut reply_message: StringInfoData = StringInfoData {
    data: null_mut(),
    len: 0,
    maxlen: 0,
    cursor: 0,
};

/* Prototypes for private functions */
/*
 * static void WalRcvFetchTimeLineHistoryFiles(TimeLineID first, TimeLineID last);
 * static void WalRcvWaitForStartPosition(XLogRecPtr *startpoint, TimeLineID *startpointTLI);
 * static void WalRcvDie(int code, Datum arg);
 * static void XLogWalRcvProcessMsg(unsigned char type, char *buf, Size len,
 *                                  TimeLineID tli);
 * static void XLogWalRcvWrite(char *buf, Size nbytes, XLogRecPtr recptr,
 *                             TimeLineID tli);
 * static void XLogWalRcvFlush(bool dying, TimeLineID tli);
 * static void XLogWalRcvClose(XLogRecPtr recptr, TimeLineID tli);
 * static void XLogWalRcvSendReply(bool force, bool requestReply, bool checkApply);
 * static void XLogWalRcvSendHSFeedback(bool immed);
 * static void ProcessWalSndrMessage(XLogRecPtr walEnd, TimestampTz sendTime);
 * static void WalRcvComputeNextWakeup(WalRcvWakeupReason reason, TimestampTz now);
 */

/* Main entry point for walreceiver process */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn WalReceiverMain(_startup_data: *const c_void, startup_data_len: usize) {
    pg_func!(WalReceiverMain);
    /* uninitialized in the C */
    let mut conninfo: [c_char; MAXCONNINFO as usize] = [0; MAXCONNINFO as usize];
    let tmp_conninfo: *mut c_char;
    /* uninitialized in the C */
    let mut slotname: [c_char; NAMEDATALEN as usize] = [0; NAMEDATALEN as usize];
    let is_temp_slot: bool;
    let mut temp_slot_created: bool = false;
    let mut startpoint: XLogRecPtr;
    /*
     * Its address is handed to WalRcvDie by on_shmem_exit(); this function
     * never returns, so the local lives for the rest of the process, as in
     * the C.
     */
    let mut startpointTLI: TimeLineID;
    let mut primaryTLI: TimeLineID = 0; /* uninitialized in the C */
    let mut first_stream: bool;
    let mut upstream_catchup_logged: bool = false;
    let mut upstream_catchup_deadline: TimestampTz = 0;
    let walrcv: *mut WalRcvData;
    let mut now: TimestampTz;
    let mut err: *mut c_char = null_mut(); /* uninitialized in the C */
    let mut sender_host: *mut c_char = null_mut();
    let mut sender_port: c_int = 0;
    let appname: *const c_char;

    Assert!(startup_data_len == 0);

    AuxiliaryProcessMainCommon();

    /*
     * WalRcv should be set up already (if we are a backend, we inherit this
     * by fork() or EXEC_BACKEND mechanism from the postmaster).
     */
    walrcv = WalRcv;
    Assert!(!walrcv.is_null());

    /*
     * Mark walreceiver as running in shared memory.
     *
     * Do this as early as possible, so that if we fail later on, we'll set
     * state to STOPPED. If we die before this, the startup process will keep
     * waiting for us to start up, until it times out.
     */
    SpinLockAcquire(&raw mut (*walrcv).mutex);
    Assert!((*walrcv).pid == 0);
    match (*walrcv).walRcvState {
        WALRCV_STOPPING => {
            /* If we've already been requested to stop, don't start up. */
            (*walrcv).walRcvState = WALRCV_STOPPED;
            /* pg_fallthrough; the WALRCV_STOPPED case's code, duplicated */

            SpinLockRelease(&raw mut (*walrcv).mutex);
            ConditionVariableBroadcast(&raw mut (*walrcv).walRcvStoppedCV);
            proc_exit(1);
        }

        WALRCV_STOPPED => {
            SpinLockRelease(&raw mut (*walrcv).mutex);
            ConditionVariableBroadcast(&raw mut (*walrcv).walRcvStoppedCV);
            proc_exit(1);
        }

        WALRCV_STARTING => { /* The usual case */ }

        /* WALRCV_CONNECTING, WALRCV_WAITING, WALRCV_STREAMING, WALRCV_RESTARTING, default */
        _ => {
            /* Shouldn't happen */
            SpinLockRelease(&raw mut (*walrcv).mutex);
            elog!(
                PANIC,
                "walreceiver still running according to shared memory state"
            );
        }
    }
    /* Advertise our PID so that the startup process can kill us */
    (*walrcv).pid = MyProcPid;
    (*walrcv).walRcvState = WALRCV_CONNECTING;

    /* Fetch information required to start streaming */
    (*walrcv).ready_to_display = false;
    strlcpy(
        conninfo.as_mut_ptr(),
        (&raw const (*walrcv).conninfo).cast::<c_char>(),
        MAXCONNINFO as _,
    );
    strlcpy(
        slotname.as_mut_ptr(),
        (&raw const (*walrcv).slotname).cast::<c_char>(),
        NAMEDATALEN as _,
    );
    is_temp_slot = (*walrcv).is_temp_slot;
    startpoint = (*walrcv).receiveStart;
    startpointTLI = (*walrcv).receiveStartTLI;

    /*
     * At most one of is_temp_slot and slotname can be set; otherwise,
     * RequestXLogStreaming messed up.
     */
    Assert!(!is_temp_slot || (slotname[0] == 0));

    /* Initialise to a sanish value */
    now = GetCurrentTimestamp();
    /* walrcv->lastMsgSendTime = walrcv->lastMsgReceiptTime = walrcv->latestWalEndTime = now; */
    (*walrcv).latestWalEndTime = now;
    (*walrcv).lastMsgReceiptTime = (*walrcv).latestWalEndTime;
    (*walrcv).lastMsgSendTime = (*walrcv).lastMsgReceiptTime;

    /* Report our proc number so that others can wake us up */
    (*walrcv).procno = MyProcNumber;

    SpinLockRelease(&raw mut (*walrcv).mutex);

    /* Arrange to clean up at walreceiver exit */
    on_shmem_exit(Some(WalRcvDie), PointerGetDatum(&raw mut startpointTLI));

    /* Properly accept or ignore signals the postmaster might send us */
    pqsignal(SIGHUP, Some(SignalHandlerForConfigReload)); /* set flag to read config
     * file */
    pqsignal(SIGINT, PG_SIG_IGN());
    pqsignal(SIGTERM, Some(die)); /* request shutdown */
    /* SIGQUIT handler was already set up by InitPostmasterChild */
    pqsignal(SIGALRM, PG_SIG_IGN());
    pqsignal(SIGPIPE, PG_SIG_IGN());
    pqsignal(SIGUSR1, Some(procsignal_sigusr1_handler));
    pqsignal(SIGUSR2, PG_SIG_IGN());

    /* Reset some signals that are accepted by postmaster but not here */
    pqsignal(SIGCHLD, PG_SIG_DFL());

    /* Load the libpq-specific functions */
    load_file(c"libpqwalreceiver".as_ptr(), false);
    if WalReceiverFunctions.is_null() {
        elog!(ERROR, "libpqwalreceiver didn't initialize correctly");
    }

    /* Unblock signals (they were blocked when the postmaster forked us) */
    sigprocmask(SIG_SETMASK, &raw const UnBlockSig, null_mut());

    /*
     * Switch the WAL receiver state as ready for display before doing a
     * connection attempt, so as its connecting state is visible before
     * attempting to contact the primary server.  Note that this resets the
     * original conninfo, sender_port and sender_host, for security.  These
     * fields are filled once the connection is fully established.
     */
    SpinLockAcquire(&raw mut (*walrcv).mutex);
    memset(
        (&raw mut (*walrcv).conninfo).cast::<c_void>(),
        0,
        MAXCONNINFO as usize,
    );
    memset(
        (&raw mut (*walrcv).sender_host).cast::<c_void>(),
        0,
        NI_MAXHOST as usize,
    );
    (*walrcv).sender_port = 0;
    (*walrcv).ready_to_display = true;
    SpinLockRelease(&raw mut (*walrcv).mutex);

    /* Establish the connection to the primary for XLOG streaming */
    appname = if *cluster_name.offset(0) != 0 {
        cluster_name
    } else {
        c"walreceiver".as_ptr()
    };
    wrconn = walrcv_connect(conninfo.as_ptr(), true, false, false, appname, &raw mut err);
    if wrconn.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_CONNECTION_FAILURE),
            errmsg!(
                "streaming replication receiver \"%s\" could not connect to the primary server: %s",
                appname,
                err
            )
        );
    }

    /*
     * Save user-visible connection string, now that the connection has been
     * achieved.
     */
    tmp_conninfo = walrcv_get_conninfo(wrconn);
    walrcv_get_senderinfo(wrconn, &raw mut sender_host, &raw mut sender_port);
    SpinLockAcquire(&raw mut (*walrcv).mutex);
    if !tmp_conninfo.is_null() {
        strlcpy(
            (&raw mut (*walrcv).conninfo).cast::<c_char>(),
            tmp_conninfo,
            MAXCONNINFO as _,
        );
    }
    if !sender_host.is_null() {
        strlcpy(
            (&raw mut (*walrcv).sender_host).cast::<c_char>(),
            sender_host,
            NI_MAXHOST as _,
        );
    }
    (*walrcv).sender_port = sender_port;
    SpinLockRelease(&raw mut (*walrcv).mutex);

    if !tmp_conninfo.is_null() {
        pfree(tmp_conninfo.cast::<c_void>());
    }

    if !sender_host.is_null() {
        pfree(sender_host.cast::<c_void>());
    }

    /* Initialize buffers for processing messages */
    initStringInfo(&raw mut reply_message);

    first_stream = true;
    loop {
        let primary_sysid: *mut c_char;
        /* uninitialized in the C */
        let mut standby_sysid: [c_char; 32] = [0; 32];
        let mut primaryFlushPtr: XLogRecPtr = 0; /* uninitialized in the C */
        /* uninitialized in the C; each field the callee reads is set below */
        let mut options: WalRcvStreamOptions = core::mem::zeroed();

        /*
         * Check that we're connected to a valid server using the
         * IDENTIFY_SYSTEM replication command.
         */
        primary_sysid =
            walrcv_identify_system(wrconn, &raw mut primaryTLI, &raw mut primaryFlushPtr);

        /* UINT64_FORMAT */
        snprintf!(
            standby_sysid.as_mut_ptr(),
            size_of::<[c_char; 32]>(),
            "%llu",
            GetSystemIdentifier()
        );
        if strcmp(primary_sysid, standby_sysid.as_ptr()) != 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                errmsg!("database system identifier differs between the primary and standby"),
                errdetail!(
                    "The primary's identifier is %s, the standby's identifier is %s.",
                    primary_sysid,
                    standby_sysid.as_ptr()
                )
            );
        }
        pfree(primary_sysid.cast::<c_void>());

        /*
         * Confirm that the current timeline of the primary is the same or
         * ahead of ours.
         */
        if primaryTLI < startpointTLI {
            ereport!(
                ERROR,
                errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                errmsg!(
                    "highest timeline %u of the primary is behind recovery timeline %u",
                    primaryTLI,
                    startpointTLI
                )
            );
        }

        /*
         * If our requested startpoint is ahead of the upstream server's
         * current WAL flush position, we cannot start streaming yet.  (We say
         * "upstream" here and not "primary" because this condition can only
         * happen on a cascading standby.)  This can happen when such a
         * cascading standby has advanced past the upstream via archive
         * recovery but the intermediate standby has not caught up with that
         * yet.  In this case, wait for the upstream to catch up before
         * attempting START_REPLICATION, because that would fail with
         * "requested starting point is ahead of the WAL flush position".
         *
         * We only perform this check when we're on the same timeline as the
         * primary; when timelines differ, let START_REPLICATION handle the
         * timeline negotiation.
         *
         * We also only wait if the gap is within one WAL segment.  This is
         * the expected case because archive recovery processes whole segment
         * files: the cascade's next read position lands at the start of the
         * following segment while the upstream's flush position is still
         * inside the just-replayed one, producing at most a sub-segment gap.
         * A larger gap means the upstream is genuinely behind, so we let
         * START_REPLICATION fail normally and allow the startup process to
         * fall back to other WAL sources.
         *
         * Honor wal_receiver_timeout so the walreceiver doesn't wait
         * indefinitely: if the upstream hasn't caught up within the timeout,
         * exit and let the startup process retry normally.
         */
        if startpointTLI == primaryTLI
            && startpoint > primaryFlushPtr
            && startpoint.wrapping_sub(primaryFlushPtr) <= wal_segment_size as uint64
        {
            /* Set deadline on first iteration */
            if !upstream_catchup_logged && wal_receiver_timeout > 0 {
                upstream_catchup_deadline = TimestampTzPlusMilliseconds(
                    GetCurrentTimestamp(),
                    wal_receiver_timeout as int64,
                );
            }

            /* LSN_FORMAT_ARGS(startpoint), LSN_FORMAT_ARGS(primaryFlushPtr) */
            ereport!(
                if upstream_catchup_logged { DEBUG1 } else { LOG },
                errmsg!(
                    "walreceiver requested start point %X/%08X on timeline %u is ahead of the upstream server's flush position %X/%08X, waiting",
                    (startpoint >> 32) as uint32,
                    startpoint as uint32,
                    startpointTLI,
                    (primaryFlushPtr >> 32) as uint32,
                    primaryFlushPtr as uint32
                )
            );
            upstream_catchup_logged = true;

            let _ = WaitLatch(
                MyLatch,
                WL_EXIT_ON_PM_DEATH | WL_TIMEOUT | WL_LATCH_SET,
                wal_retrieve_retry_interval as c_long,
                WAIT_EVENT_WAL_RECEIVER_UPSTREAM_CATCHUP as uint32,
            );
            ResetLatch(MyLatch);

            if upstream_catchup_deadline > 0 && GetCurrentTimestamp() >= upstream_catchup_deadline {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_CONNECTION_FAILURE),
                    errmsg!(
                        "terminating walreceiver due to timeout while waiting for upstream to catch up"
                    )
                );
            }

            CHECK_FOR_INTERRUPTS();
            continue;
        } else {
            upstream_catchup_logged = false;
            upstream_catchup_deadline = 0;
        }

        /*
         * Get any missing history files. We do this always, even when we're
         * not interested in that timeline, so that if we're promoted to
         * become the primary later on, we don't select the same timeline that
         * was already used in the current primary. This isn't bullet-proof -
         * you'll need some external software to manage your cluster if you
         * need to ensure that a unique timeline id is chosen in every case,
         * but let's avoid the confusion of timeline id collisions where we
         * can.
         */
        WalRcvFetchTimeLineHistoryFiles(startpointTLI, primaryTLI);

        /*
         * Create a temporary replication slot if requested.  This only needs
         * to be done for the first streaming attempt on this connection
         * because the slot remains available while this connection is reused
         * for later streaming attempts.  Update the slot name in shared
         * memory each time because RequestXLogStreaming() clears it when
         * restarting streaming.
         */
        if is_temp_slot {
            if !temp_slot_created {
                snprintf!(
                    slotname.as_mut_ptr(),
                    size_of::<[c_char; NAMEDATALEN as usize]>(),
                    "pg_walreceiver_%lld",
                    walrcv_get_backend_pid(wrconn) as c_longlong
                );

                walrcv_create_slot(
                    wrconn,
                    slotname.as_ptr(),
                    true,
                    false,
                    false,
                    0 as CRSSnapshotAction,
                    null_mut(),
                );

                temp_slot_created = true;
            }

            SpinLockAcquire(&raw mut (*walrcv).mutex);
            strlcpy(
                (&raw mut (*walrcv).slotname).cast::<c_char>(),
                slotname.as_ptr(),
                NAMEDATALEN as _,
            );
            SpinLockRelease(&raw mut (*walrcv).mutex);
        }

        /*
         * Start streaming.
         *
         * We'll try to start at the requested starting point and timeline,
         * even if it's different from the server's latest timeline. In case
         * we've already reached the end of the old timeline, the server will
         * finish the streaming immediately, and we will go back to await
         * orders from the startup process. If recovery_target_timeline is
         * 'latest', the startup process will scan pg_wal and find the new
         * history file, bump recovery target timeline, and ask us to restart
         * on the new timeline.
         */
        options.logical = false;
        options.startpoint = startpoint;
        options.slotname = if slotname[0] != 0 {
            slotname.as_mut_ptr()
        } else {
            null_mut()
        };
        options.proto.physical.startpointTLI = startpointTLI;
        if walrcv_startstreaming(wrconn, &raw const options) {
            /* LSN_FORMAT_ARGS(startpoint) */
            if first_stream {
                ereport!(
                    LOG,
                    errmsg!(
                        "started streaming WAL from primary at %X/%08X on timeline %u",
                        (startpoint >> 32) as uint32,
                        startpoint as uint32,
                        startpointTLI
                    )
                );
            } else {
                ereport!(
                    LOG,
                    errmsg!(
                        "restarted WAL streaming at %X/%08X on timeline %u",
                        (startpoint >> 32) as uint32,
                        startpoint as uint32,
                        startpointTLI
                    )
                );
            }
            first_stream = false;

            /*
             * Switch to STREAMING after a successful connection if current
             * state is CONNECTING.  This switch happens after an initial
             * startup, or after a restart as determined by
             * WalRcvWaitForStartPosition().
             */
            SpinLockAcquire(&raw mut (*walrcv).mutex);
            if (*walrcv).walRcvState == WALRCV_CONNECTING {
                (*walrcv).walRcvState = WALRCV_STREAMING;
            }
            SpinLockRelease(&raw mut (*walrcv).mutex);

            /* Initialize LogstreamResult for processing messages */
            /* LogstreamResult.Write = LogstreamResult.Flush = GetXLogReplayRecPtr(NULL); */
            LogstreamResult.Flush = GetXLogReplayRecPtr(null_mut());
            LogstreamResult.Write = LogstreamResult.Flush;

            /* Initialize nap wakeup times. */
            now = GetCurrentTimestamp();
            let mut i: c_int = 0;
            while i < NUM_WALRCV_WAKEUPS {
                WalRcvComputeNextWakeup(i as WalRcvWakeupReason, now);
                i += 1;
            }

            /* Send initial reply/feedback messages. */
            XLogWalRcvSendReply(true, false, false);
            XLogWalRcvSendHSFeedback(true);

            /* Loop until end-of-streaming or error */
            loop {
                let mut buf: *mut c_char = null_mut(); /* uninitialized in the C */
                let mut len: c_int;
                let mut endofwal: bool = false;
                let mut wait_fd: pgsocket = PGINVALID_SOCKET as pgsocket;
                let rc: c_int;
                let mut nextWakeup: TimestampTz;
                let nap: c_long;

                /*
                 * Exit walreceiver if we're not in recovery. This should not
                 * happen, but cross-check the status here.
                 */
                if !RecoveryInProgress() {
                    ereport!(
                        FATAL,
                        errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                        errmsg!("cannot continue WAL streaming, recovery has already ended")
                    );
                }

                /* Process any requests or signals received recently */
                CHECK_FOR_INTERRUPTS();

                if read_volatile(&raw const ConfigReloadPending) != 0 {
                    write_volatile(&raw mut ConfigReloadPending, false as sig_atomic_t);
                    ProcessConfigFile(PGC_SIGHUP);
                    /* recompute wakeup times */
                    now = GetCurrentTimestamp();
                    let mut i: c_int = 0;
                    while i < NUM_WALRCV_WAKEUPS {
                        WalRcvComputeNextWakeup(i as WalRcvWakeupReason, now);
                        i += 1;
                    }
                    XLogWalRcvSendHSFeedback(true);
                }

                /* See if we can read data immediately */
                len = walrcv_receive(wrconn, &raw mut buf, &raw mut wait_fd);
                if len != 0 {
                    /*
                     * Process the received data, and any subsequent data we
                     * can read without blocking.
                     */
                    loop {
                        if len > 0 {
                            /*
                             * Something was received from primary, so adjust
                             * the ping and terminate wakeup times.
                             */
                            now = GetCurrentTimestamp();
                            WalRcvComputeNextWakeup(WALRCV_WAKEUP_TERMINATE, now);
                            WalRcvComputeNextWakeup(WALRCV_WAKEUP_PING, now);
                            /* (buf[0] is converted to the unsigned char parameter, len - 1 to Size) */
                            XLogWalRcvProcessMsg(
                                *buf.offset(0) as c_uchar,
                                buf.offset(1),
                                len.wrapping_sub(1) as Size,
                                startpointTLI,
                            );
                        } else if len == 0 {
                            break;
                        } else if len < 0 {
                            /* LSN_FORMAT_ARGS(LogstreamResult.Write) */
                            ereport!(
                                LOG,
                                errmsg!("replication terminated by primary server"),
                                errdetail!(
                                    "End of WAL reached on timeline %u at %X/%08X.",
                                    startpointTLI,
                                    (LogstreamResult.Write >> 32) as uint32,
                                    LogstreamResult.Write as uint32
                                )
                            );
                            endofwal = true;
                            break;
                        }
                        len = walrcv_receive(wrconn, &raw mut buf, &raw mut wait_fd);
                    }

                    /* Let the primary know that we received some data. */
                    XLogWalRcvSendReply(false, false, false);

                    /*
                     * If we've written some records, flush them to disk and
                     * let the startup process and primary server know about
                     * them.
                     */
                    XLogWalRcvFlush(false, startpointTLI);
                }

                /* Check if we need to exit the streaming loop. */
                if endofwal {
                    break;
                }

                /* Find the soonest wakeup time, to limit our nap. */
                nextWakeup = TIMESTAMP_INFINITY as TimestampTz;
                let mut i: c_int = 0;
                while i < NUM_WALRCV_WAKEUPS {
                    nextWakeup = Min(*wakeup_at(i as WalRcvWakeupReason), nextWakeup);
                    i += 1;
                }

                /* Calculate the nap time, clamping as necessary. */
                now = GetCurrentTimestamp();
                nap = TimestampDifferenceMilliseconds(now, nextWakeup);

                /*
                 * Ideally we would reuse a WaitEventSet object repeatedly
                 * here to avoid the overheads of WaitLatchOrSocket on epoll
                 * systems, but we can't be sure that libpq (or any other
                 * walreceiver implementation) has the same socket (even if
                 * the fd is the same number, it may have been closed and
                 * reopened since the last time).  In future, if there is a
                 * function for removing sockets from WaitEventSet, then we
                 * could add and remove just the socket each time, potentially
                 * avoiding some system calls.
                 */
                Assert!(wait_fd != PGINVALID_SOCKET as pgsocket);
                rc = WaitLatchOrSocket(
                    MyLatch,
                    WL_EXIT_ON_PM_DEATH | WL_SOCKET_READABLE | WL_TIMEOUT | WL_LATCH_SET,
                    wait_fd,
                    nap,
                    WAIT_EVENT_WAL_RECEIVER_MAIN as uint32,
                );
                if (rc & WL_LATCH_SET) != 0 {
                    ResetLatch(MyLatch);
                    CHECK_FOR_INTERRUPTS();

                    if (*walrcv).apply_reply_requested != 0 {
                        /*
                         * The recovery process has asked us to send apply
                         * feedback now.  Make sure the flag is really set to
                         * false in shared memory before sending the reply, so
                         * we don't miss a new request for a reply.
                         */
                        (*walrcv).apply_reply_requested = false as sig_atomic_t;
                        pg_memory_barrier();
                        XLogWalRcvSendReply(false, false, true);
                    }
                }
                if (rc & WL_TIMEOUT) != 0 {
                    /*
                     * We didn't receive anything new. If we haven't heard
                     * anything from the server for more than
                     * wal_receiver_timeout / 2, ping the server. Also, if
                     * it's been longer than wal_receiver_status_interval
                     * since the last update we sent, send a status update to
                     * the primary anyway, to report any progress in applying
                     * WAL.
                     */
                    let mut requestReply: bool = false;

                    /*
                     * Report pending statistics to the cumulative stats
                     * system.  This location is useful for the report as it
                     * is not within a tight loop in the WAL receiver, to
                     * avoid bloating pgstats with requests, while also making
                     * sure that the reports happen each time a status update
                     * is sent.
                     */
                    pgstat_report_wal(false);

                    /*
                     * Check if time since last receive from primary has
                     * reached the configured limit.
                     */
                    now = GetCurrentTimestamp();
                    if now >= *wakeup_at(WALRCV_WAKEUP_TERMINATE) {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_CONNECTION_FAILURE),
                            errmsg!("terminating walreceiver due to timeout")
                        );
                    }

                    /*
                     * If we didn't receive anything new for half of receiver
                     * replication timeout, then ping the server.
                     */
                    if now >= *wakeup_at(WALRCV_WAKEUP_PING) {
                        requestReply = true;
                        *wakeup_at(WALRCV_WAKEUP_PING) = TIMESTAMP_INFINITY as TimestampTz;
                    }

                    XLogWalRcvSendReply(requestReply, requestReply, false);
                    XLogWalRcvSendHSFeedback(false);
                }
            }

            /*
             * The backend finished streaming. Exit streaming COPY-mode from
             * our side, too.
             */
            walrcv_endstreaming(wrconn, &raw mut primaryTLI);

            /*
             * If the server had switched to a new timeline that we didn't
             * know about when we began streaming, fetch its timeline history
             * file now.
             */
            WalRcvFetchTimeLineHistoryFiles(startpointTLI, primaryTLI);
        } else {
            ereport!(
                LOG,
                errmsg!(
                    "primary server contains no more WAL on requested timeline %u",
                    startpointTLI
                )
            );
        }

        /*
         * End of WAL reached on the requested timeline. Close the last
         * segment, and await for new orders from the startup process.
         */
        if recvFile >= 0 {
            /* uninitialized in the C */
            let mut xlogfname: [c_char; MAXFNAMELEN as usize] = [0; MAXFNAMELEN as usize];

            XLogWalRcvFlush(false, startpointTLI);
            XLogFileName(
                xlogfname.as_mut_ptr(),
                recvFileTLI,
                recvSegNo,
                wal_segment_size,
            );
            if close(recvFile) != 0 {
                ereport!(
                    PANIC,
                    errcode_for_file_access(),
                    errmsg!("could not close WAL segment %s: %m", xlogfname.as_ptr())
                );
            }

            /*
             * Create .done file forcibly to prevent the streamed segment from
             * being archived later.
             */
            if XLogArchiveMode != ARCHIVE_MODE_ALWAYS as c_int {
                XLogArchiveForceDone(xlogfname.as_ptr());
            } else {
                XLogArchiveNotify(xlogfname.as_ptr());
            }
        }
        recvFile = -1;

        elog!(
            DEBUG1,
            "walreceiver ended streaming and awaits new instructions"
        );
        WalRcvWaitForStartPosition(&raw mut startpoint, &raw mut startpointTLI);
    }
    /* not reached */
}

/*
 * Wait for startup process to set receiveStart and receiveStartTLI.
 */
unsafe fn WalRcvWaitForStartPosition(startpoint: *mut XLogRecPtr, startpointTLI: *mut TimeLineID) {
    pg_func!(WalRcvWaitForStartPosition);
    let walrcv: *mut WalRcvData = WalRcv;
    let state: c_int;

    SpinLockAcquire(&raw mut (*walrcv).mutex);
    /* (the WalRcvState is converted to the int local) */
    state = (*walrcv).walRcvState as c_int;
    if state != WALRCV_STREAMING as c_int && state != WALRCV_CONNECTING as c_int {
        SpinLockRelease(&raw mut (*walrcv).mutex);
        if state == WALRCV_STOPPING as c_int {
            proc_exit(0);
        } else {
            elog!(FATAL, "unexpected walreceiver state");
        }
    }
    (*walrcv).walRcvState = WALRCV_WAITING;
    (*walrcv).receiveStart = InvalidXLogRecPtr as XLogRecPtr;
    (*walrcv).receiveStartTLI = 0;
    SpinLockRelease(&raw mut (*walrcv).mutex);

    set_ps_display(c"idle".as_ptr());

    /*
     * nudge startup process to notice that we've stopped streaming and are
     * now waiting for instructions.
     */
    WakeupRecovery();
    loop {
        ResetLatch(MyLatch);

        CHECK_FOR_INTERRUPTS();

        SpinLockAcquire(&raw mut (*walrcv).mutex);
        Assert!(
            (*walrcv).walRcvState == WALRCV_RESTARTING
                || (*walrcv).walRcvState == WALRCV_WAITING
                || (*walrcv).walRcvState == WALRCV_STOPPING
        );
        if (*walrcv).walRcvState == WALRCV_RESTARTING {
            /*
             * No need to handle changes in primary_conninfo or
             * primary_slot_name here. Startup process will signal us to
             * terminate in case those change.
             */
            *startpoint = (*walrcv).receiveStart;
            *startpointTLI = (*walrcv).receiveStartTLI;
            (*walrcv).walRcvState = WALRCV_CONNECTING;
            SpinLockRelease(&raw mut (*walrcv).mutex);
            break;
        }
        if (*walrcv).walRcvState == WALRCV_STOPPING {
            /*
             * We should've received SIGTERM if the startup process wants us
             * to die, but might as well check it here too.
             */
            SpinLockRelease(&raw mut (*walrcv).mutex);
            proc_exit(1);
        }
        SpinLockRelease(&raw mut (*walrcv).mutex);

        let _ = WaitLatch(
            MyLatch,
            WL_LATCH_SET | WL_EXIT_ON_PM_DEATH,
            0,
            WAIT_EVENT_WAL_RECEIVER_WAIT_START as uint32,
        );
    }

    if update_process_title {
        /* uninitialized in the C */
        let mut activitymsg: [c_char; 50] = [0; 50];

        /* LSN_FORMAT_ARGS(*startpoint) */
        snprintf!(
            activitymsg.as_mut_ptr(),
            size_of::<[c_char; 50]>(),
            "restarting at %X/%08X",
            (*startpoint >> 32) as uint32,
            *startpoint as uint32
        );
        set_ps_display(activitymsg.as_ptr());
    }
}

/*
 * Fetch any missing timeline history files between 'first' and 'last'
 * (inclusive) from the server.
 */
unsafe fn WalRcvFetchTimeLineHistoryFiles(first: TimeLineID, last: TimeLineID) {
    pg_func!(WalRcvFetchTimeLineHistoryFiles);
    let mut tli: TimeLineID;

    tli = first;
    while tli <= last {
        /* there's no history file for timeline 1 */
        if tli != 1 && !existsTimeLineHistory(tli) {
            let mut fname: *mut c_char = null_mut(); /* uninitialized in the C */
            let mut content: *mut c_char = null_mut(); /* uninitialized in the C */
            let mut len: c_int = 0; /* uninitialized in the C */
            /* uninitialized in the C */
            let mut expectedfname: [c_char; MAXFNAMELEN as usize] = [0; MAXFNAMELEN as usize];

            ereport!(
                LOG,
                errmsg!(
                    "fetching timeline history file for timeline %u from primary server",
                    tli
                )
            );

            walrcv_readtimelinehistoryfile(
                wrconn,
                tli,
                &raw mut fname,
                &raw mut content,
                &raw mut len,
            );

            /*
             * Check that the filename on the primary matches what we
             * calculated ourselves. This is just a sanity check, it should
             * always match.
             */
            TLHistoryFileName(expectedfname.as_mut_ptr(), tli);
            if strcmp(fname, expectedfname.as_ptr()) != 0 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_PROTOCOL_VIOLATION),
                    errmsg_internal!(
                        "primary reported unexpected file name for timeline history file of timeline %u",
                        tli
                    )
                );
            }

            /*
             * Write the file to pg_wal.
             */
            writeTimeLineHistoryFile(tli, content, len);

            /*
             * Mark the streamed history file as ready for archiving if
             * archive_mode is always.
             */
            if XLogArchiveMode != ARCHIVE_MODE_ALWAYS as c_int {
                XLogArchiveForceDone(fname);
            } else {
                XLogArchiveNotify(fname);
            }

            pfree(fname.cast::<c_void>());
            pfree(content.cast::<c_void>());
        }
        /* (the C's TimeLineID loop counter; tli <= last holds before the step) */
        tli = tli.wrapping_add(1);
    }
}

/*
 * Mark us as STOPPED in shared memory at exit.
 */
unsafe extern "C" fn WalRcvDie(_code: c_int, arg: Datum) {
    let walrcv: *mut WalRcvData = WalRcv;
    let startpointTLI_p: *mut TimeLineID = DatumGetPointer(arg).cast::<TimeLineID>();

    Assert!(*startpointTLI_p != 0);

    /* Ensure that all WAL records received are flushed to disk */
    XLogWalRcvFlush(true, *startpointTLI_p);

    /* Mark ourselves inactive in shared memory */
    SpinLockAcquire(&raw mut (*walrcv).mutex);
    Assert!(
        (*walrcv).walRcvState == WALRCV_STREAMING
            || (*walrcv).walRcvState == WALRCV_CONNECTING
            || (*walrcv).walRcvState == WALRCV_RESTARTING
            || (*walrcv).walRcvState == WALRCV_STARTING
            || (*walrcv).walRcvState == WALRCV_WAITING
            || (*walrcv).walRcvState == WALRCV_STOPPING
    );
    Assert!((*walrcv).pid == MyProcPid);
    (*walrcv).walRcvState = WALRCV_STOPPED;
    (*walrcv).pid = 0;
    (*walrcv).procno = INVALID_PROC_NUMBER;
    (*walrcv).ready_to_display = false;
    SpinLockRelease(&raw mut (*walrcv).mutex);

    ConditionVariableBroadcast(&raw mut (*walrcv).walRcvStoppedCV);

    /* Terminate the connection gracefully. */
    if !wrconn.is_null() {
        walrcv_disconnect(wrconn);
    }

    /* Wake up the startup process to notice promptly that we're gone */
    WakeupRecovery();
}

/*
 * Accept the message from XLOG stream, and process it.
 */
unsafe fn XLogWalRcvProcessMsg(
    type_: c_uchar,
    mut buf: *mut c_char,
    mut len: Size,
    tli: TimeLineID,
) {
    pg_func!(XLogWalRcvProcessMsg);
    let hdrlen: c_int;
    let dataStart: XLogRecPtr;
    let walEnd: XLogRecPtr;
    let sendTime: TimestampTz;
    let replyRequested: bool;

    match type_ {
        PqReplMsg_WALData => {
            /* uninitialized in the C; initReadOnlyStringInfo() sets every field */
            let mut incoming_message: StringInfoData = StringInfoData {
                data: null_mut(),
                len: 0,
                maxlen: 0,
                cursor: 0,
            };

            /* (the size_t sum is converted to the int local) */
            hdrlen = (size_of::<int64>() + size_of::<int64>() + size_of::<int64>()) as c_int;
            /* (len < hdrlen is computed in size_t) */
            if len < hdrlen as Size {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_PROTOCOL_VIOLATION),
                    errmsg_internal!("invalid WAL message received from primary")
                );
            }

            /* initialize a StringInfo with the given buffer */
            initReadOnlyStringInfo(&raw mut incoming_message, buf, hdrlen);

            /* read the fields */
            dataStart = pq_getmsgint64(&raw mut incoming_message) as XLogRecPtr;
            walEnd = pq_getmsgint64(&raw mut incoming_message) as XLogRecPtr;
            sendTime = pq_getmsgint64(&raw mut incoming_message);
            ProcessWalSndrMessage(walEnd, sendTime);

            buf = buf.offset(hdrlen as isize);
            len = len.wrapping_sub(hdrlen as Size);
            XLogWalRcvWrite(buf, len, dataStart, tli);
        }
        PqReplMsg_Keepalive => {
            /* uninitialized in the C; initReadOnlyStringInfo() sets every field */
            let mut incoming_message: StringInfoData = StringInfoData {
                data: null_mut(),
                len: 0,
                maxlen: 0,
                cursor: 0,
            };

            /* (the size_t sum is converted to the int local) */
            hdrlen = (size_of::<int64>() + size_of::<int64>() + size_of::<c_char>()) as c_int;
            /* (len != hdrlen is computed in size_t) */
            if len != hdrlen as Size {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_PROTOCOL_VIOLATION),
                    errmsg_internal!("invalid keepalive message received from primary")
                );
            }

            /* initialize a StringInfo with the given buffer */
            initReadOnlyStringInfo(&raw mut incoming_message, buf, hdrlen);

            /* read the fields */
            walEnd = pq_getmsgint64(&raw mut incoming_message) as XLogRecPtr;
            sendTime = pq_getmsgint64(&raw mut incoming_message);
            /* (the int result is converted to the bool local) */
            replyRequested = pq_getmsgbyte(&raw mut incoming_message) != 0;

            ProcessWalSndrMessage(walEnd, sendTime);

            /* If the primary requested a reply, send one immediately */
            if replyRequested {
                XLogWalRcvSendReply(true, false, false);
            }
        }
        _ => {
            /* (the unsigned char is promoted to int for %d) */
            ereport!(
                ERROR,
                errcode(ERRCODE_PROTOCOL_VIOLATION),
                errmsg_internal!("invalid replication message type %d", type_ as c_int)
            );
        }
    }
}

/*
 * Write XLOG data to disk.
 */
unsafe fn XLogWalRcvWrite(
    mut buf: *mut c_char,
    mut nbytes: Size,
    mut recptr: XLogRecPtr,
    tli: TimeLineID,
) {
    pg_func!(XLogWalRcvWrite);
    let mut startoff: c_int;
    let mut byteswritten: c_int;
    let mut start: instr_time;

    Assert!(tli != 0);

    while nbytes > 0 {
        let segbytes: c_int;

        /* Close the current segment if it's completed */
        if recvFile >= 0 && !XLByteInSeg(recptr, recvSegNo, wal_segment_size) {
            XLogWalRcvClose(recptr, tli);
        }

        if recvFile < 0 {
            /* Create/use new log file */
            XLByteToSeg(recptr, &raw mut recvSegNo, wal_segment_size);
            recvFile = XLogFileInit(recvSegNo, tli);
            recvFileTLI = tli;
        }

        /* Calculate the start offset of the received logs */
        /* (the uint64 is converted to the int local) */
        startoff = XLogSegmentOffset(recptr, wal_segment_size) as c_int;

        /* (startoff + nbytes is computed in size_t, and compared with the int converted to it) */
        if (startoff as Size).wrapping_add(nbytes) > wal_segment_size as Size {
            segbytes = wal_segment_size.wrapping_sub(startoff);
        } else {
            /* (the Size is converted to the int local) */
            segbytes = nbytes as c_int;
        }

        /* OK to write the logs */
        *errno() = 0;

        /*
         * Measure I/O timing to write WAL data, for pg_stat_io.
         */
        start = pgstat_prepare_io_time(track_wal_io_timing);

        pgstat_report_wait_start(WAIT_EVENT_WAL_WRITE as uint32);
        /* (the ssize_t result is converted to the int local) */
        byteswritten = pg_pwrite(
            recvFile,
            buf.cast::<c_void>(),
            segbytes as usize,
            startoff as pgoff_t,
        ) as c_int;
        pgstat_report_wait_end();

        if byteswritten <= 0 {
            /* uninitialized in the C */
            let mut xlogfname: [c_char; MAXFNAMELEN as usize] = [0; MAXFNAMELEN as usize];
            let save_errno: c_int;

            /* if write didn't set errno, assume no disk space */
            if *errno() == 0 {
                *errno() = ENOSPC;
            }

            save_errno = *errno();
            XLogFileName(
                xlogfname.as_mut_ptr(),
                recvFileTLI,
                recvSegNo,
                wal_segment_size,
            );
            *errno() = save_errno;
            ereport!(
                PANIC,
                errcode_for_file_access(),
                errmsg!(
                    "could not write to WAL segment %s at offset %d, length %d: %m",
                    xlogfname.as_ptr(),
                    startoff,
                    segbytes
                )
            );
        }

        /* (byteswritten is converted to the uint64 parameter; it is positive here) */
        pgstat_count_io_op_time(
            IOOBJECT_WAL,
            IOCONTEXT_NORMAL,
            IOOP_WRITE,
            start,
            1,
            byteswritten as uint64,
        );

        /* Update state for write */
        /* (the int is converted to uint64, and to size_t below) */
        recptr = recptr.wrapping_add(byteswritten as XLogRecPtr);

        nbytes = nbytes.wrapping_sub(byteswritten as Size);
        buf = buf.offset(byteswritten as isize);

        LogstreamResult.Write = recptr;
    }

    /* Update shared-memory status */
    pg_atomic_write_membarrier_u64(&raw mut (*WalRcv).writtenUpto, LogstreamResult.Write);

    /*
     * Wake up processes waiting for standby write LSN to reach current write
     * position.
     */
    WaitLSNWakeup(WAIT_LSN_TYPE_STANDBY_WRITE, LogstreamResult.Write);

    /*
     * Close the current segment if it's fully written up in the last cycle of
     * the loop, to create its archive notification file soon. Otherwise WAL
     * archiving of the segment will be delayed until any data in the next
     * segment is received and written.
     */
    if recvFile >= 0 && !XLByteInSeg(recptr, recvSegNo, wal_segment_size) {
        XLogWalRcvClose(recptr, tli);
    }
}

/*
 * Flush the log to disk.
 *
 * If we're in the midst of dying, it's unwise to do anything that might throw
 * an error, so we skip sending a reply in that case.
 */
unsafe fn XLogWalRcvFlush(dying: bool, tli: TimeLineID) {
    Assert!(tli != 0);

    if LogstreamResult.Flush < LogstreamResult.Write {
        let walrcv: *mut WalRcvData = WalRcv;

        issue_xlog_fsync(recvFile, recvSegNo, tli);

        LogstreamResult.Flush = LogstreamResult.Write;

        /* Update shared-memory status */
        SpinLockAcquire(&raw mut (*walrcv).mutex);
        if (*walrcv).flushedUpto < LogstreamResult.Flush {
            (*walrcv).latestChunkStart = (*walrcv).flushedUpto;
            (*walrcv).flushedUpto = LogstreamResult.Flush;
            (*walrcv).receivedTLI = tli;
        }
        SpinLockRelease(&raw mut (*walrcv).mutex);

        /*
         * Wake up processes waiting for standby flush LSN to reach current
         * flush position.
         */
        WaitLSNWakeup(WAIT_LSN_TYPE_STANDBY_FLUSH, LogstreamResult.Flush);

        /* Signal the startup process and walsender that new WAL has arrived */
        WakeupRecovery();
        if AllowCascadeReplication() {
            WalSndWakeup(true, false);
        }

        /* Report XLOG streaming progress in PS display */
        if update_process_title {
            /* uninitialized in the C */
            let mut activitymsg: [c_char; 50] = [0; 50];

            /* LSN_FORMAT_ARGS(LogstreamResult.Write) */
            snprintf!(
                activitymsg.as_mut_ptr(),
                size_of::<[c_char; 50]>(),
                "streaming %X/%08X",
                (LogstreamResult.Write >> 32) as uint32,
                LogstreamResult.Write as uint32
            );
            set_ps_display(activitymsg.as_ptr());
        }

        /* Also let the primary know that we made some progress */
        if !dying {
            XLogWalRcvSendReply(false, false, false);
            XLogWalRcvSendHSFeedback(false);
        }
    }
}

/*
 * Close the current segment.
 *
 * Flush the segment to disk before closing it. Otherwise we have to
 * reopen and fsync it later.
 *
 * Create an archive notification file since the segment is known completed.
 */
unsafe fn XLogWalRcvClose(recptr: XLogRecPtr, tli: TimeLineID) {
    pg_func!(XLogWalRcvClose);
    /* uninitialized in the C */
    let mut xlogfname: [c_char; MAXFNAMELEN as usize] = [0; MAXFNAMELEN as usize];

    Assert!(recvFile >= 0 && !XLByteInSeg(recptr, recvSegNo, wal_segment_size));
    Assert!(tli != 0);

    /*
     * fsync() and close current file before we switch to next one. We would
     * otherwise have to reopen this file to fsync it later
     */
    XLogWalRcvFlush(false, tli);

    XLogFileName(
        xlogfname.as_mut_ptr(),
        recvFileTLI,
        recvSegNo,
        wal_segment_size,
    );

    /*
     * XLOG segment files will be re-read by recovery in startup process soon,
     * so we don't advise the OS to release cache pages associated with the
     * file like XLogFileClose() does.
     */
    if close(recvFile) != 0 {
        ereport!(
            PANIC,
            errcode_for_file_access(),
            errmsg!("could not close WAL segment %s: %m", xlogfname.as_ptr())
        );
    }

    /*
     * Create .done file forcibly to prevent the streamed segment from being
     * archived later.
     */
    if XLogArchiveMode != ARCHIVE_MODE_ALWAYS as c_int {
        XLogArchiveForceDone(xlogfname.as_ptr());
    } else {
        XLogArchiveNotify(xlogfname.as_ptr());
    }

    recvFile = -1;
}

/*
 * Send reply message to primary, indicating our current WAL locations and
 * time.
 *
 * The message is sent if 'force' is set, if enough time has passed since the
 * last update to reach wal_receiver_status_interval, or if WAL locations have
 * advanced since the previous status update. If wal_receiver_status_interval
 * is disabled and neither 'force' nor 'checkApply' is set, this function does
 * nothing. Set 'force' to send the message unconditionally.
 *
 * Whether WAL locations are considered "advanced" depends on 'checkApply'.
 * If 'checkApply' is false, only the write and flush locations are checked.
 * This should be used when the call is triggered by write/flush activity
 * (e.g., after walreceiver writes or flushes WAL), and avoids the
 * apply-location check, which requires a spinlock. If 'checkApply' is true,
 * the apply location is also considered. This should be used when the apply
 * location is expected to advance (e.g., when the startup process requests
 * an apply notification).
 *
 * If 'requestReply' is true, requests the server to reply immediately upon
 * receiving this message. This is used for heartbeats, when approaching
 * wal_receiver_timeout.
 */
unsafe fn XLogWalRcvSendReply(force: bool, requestReply: bool, checkApply: bool) {
    pg_func!(XLogWalRcvSendReply);
    static mut writePtr: XLogRecPtr = InvalidXLogRecPtr as XLogRecPtr;
    static mut flushPtr: XLogRecPtr = InvalidXLogRecPtr as XLogRecPtr;
    static mut applyPtr: XLogRecPtr = InvalidXLogRecPtr as XLogRecPtr;
    let mut latestApplyPtr: XLogRecPtr = InvalidXLogRecPtr as XLogRecPtr;
    let now: TimestampTz;

    /*
     * If status reporting is disabled, skip non-forced replies unless the
     * startup process has requested an apply notification.  Backends waiting
     * with synchronous_commit = remote_apply depend on these notifications.
     */
    if !force && !checkApply && wal_receiver_status_interval <= 0 {
        return;
    }

    /* Get current timestamp. */
    now = GetCurrentTimestamp();

    /*
     * We can compare the write and flush positions to the last message we
     * sent without taking any lock, but the apply position requires a spin
     * lock, so we don't check that unless it is expected to advance since the
     * previous update, i.e., when 'checkApply' is true.
     */
    if !force && now < *wakeup_at(WALRCV_WAKEUP_REPLY) {
        if checkApply {
            latestApplyPtr = GetXLogReplayRecPtr(null_mut());
        }

        if writePtr == LogstreamResult.Write
            && flushPtr == LogstreamResult.Flush
            && (!checkApply || applyPtr == latestApplyPtr)
        {
            return;
        }
    }

    /* Make sure we wake up when it's time to send another reply. */
    WalRcvComputeNextWakeup(WALRCV_WAKEUP_REPLY, now);

    /* Construct a new message */
    writePtr = LogstreamResult.Write;
    flushPtr = LogstreamResult.Flush;
    applyPtr = if XLogRecPtrIsValid(latestApplyPtr) {
        latestApplyPtr
    } else {
        GetXLogReplayRecPtr(null_mut())
    };

    resetStringInfo(&raw mut reply_message);
    pq_sendbyte(&raw mut reply_message, PqReplMsg_StandbyStatusUpdate);
    pq_sendint64(&raw mut reply_message, writePtr);
    pq_sendint64(&raw mut reply_message, flushPtr);
    pq_sendint64(&raw mut reply_message, applyPtr);
    pq_sendint64(&raw mut reply_message, GetCurrentTimestamp() as uint64);
    pq_sendbyte(&raw mut reply_message, if requestReply { 1 } else { 0 });

    /* Send it */
    /* LSN_FORMAT_ARGS(writePtr), LSN_FORMAT_ARGS(flushPtr), LSN_FORMAT_ARGS(applyPtr) */
    elog!(
        DEBUG2,
        "sending write %X/%08X flush %X/%08X apply %X/%08X%s",
        (writePtr >> 32) as uint32,
        writePtr as uint32,
        (flushPtr >> 32) as uint32,
        flushPtr as uint32,
        (applyPtr >> 32) as uint32,
        applyPtr as uint32,
        if requestReply {
            c" (reply requested)".as_ptr()
        } else {
            c"".as_ptr()
        }
    );

    walrcv_send(wrconn, reply_message.data, reply_message.len);
}

/*
 * Send hot standby feedback message to primary, plus the current time,
 * in case they don't have a watch.
 *
 * If the user disables feedback, send one final message to tell sender
 * to forget about the xmin on this standby. We also send this message
 * on first connect because a previous connection might have set xmin
 * on a replication slot. (If we're not using a slot it's harmless to
 * send a feedback message explicitly setting InvalidTransactionId).
 */
unsafe fn XLogWalRcvSendHSFeedback(immed: bool) {
    pg_func!(XLogWalRcvSendHSFeedback);
    let now: TimestampTz;
    let nextFullXid: FullTransactionId;
    let nextXid: TransactionId;
    let mut xmin_epoch: uint32;
    let mut catalog_xmin_epoch: uint32;
    let mut xmin: TransactionId = 0; /* uninitialized in the C */
    let mut catalog_xmin: TransactionId = 0; /* uninitialized in the C */

    /* initially true so we always send at least one feedback message */
    static mut primary_has_standby_xmin: bool = true;

    /*
     * If the user doesn't want status to be reported to the primary, be sure
     * to exit before doing anything at all.
     */
    if (wal_receiver_status_interval <= 0 || !hot_standby_feedback) && !primary_has_standby_xmin {
        return;
    }

    /* Get current timestamp. */
    now = GetCurrentTimestamp();

    /* Send feedback at most once per wal_receiver_status_interval. */
    if !immed && now < *wakeup_at(WALRCV_WAKEUP_HSFEEDBACK) {
        return;
    }

    /* Make sure we wake up when it's time to send feedback again. */
    WalRcvComputeNextWakeup(WALRCV_WAKEUP_HSFEEDBACK, now);

    /*
     * If Hot Standby is not yet accepting connections there is nothing to
     * send. Check this after the interval has expired to reduce number of
     * calls.
     *
     * Bailing out here also ensures that we don't send feedback until we've
     * read our own replication slot state, so we don't tell the primary to
     * discard needed xmin or catalog_xmin from any slots that may exist on
     * this replica.
     */
    if !HotStandbyActive() {
        return;
    }

    /*
     * Make the expensive call to get the oldest xmin once we are certain
     * everything else has been checked.
     */
    if hot_standby_feedback {
        GetReplicationHorizons(&raw mut xmin, &raw mut catalog_xmin);
    } else {
        xmin = InvalidTransactionId;
        catalog_xmin = InvalidTransactionId;
    }

    /*
     * Get epoch and adjust if nextXid and oldestXmin are different sides of
     * the epoch boundary.
     */
    nextFullXid = ReadNextFullTransactionId();
    nextXid = XidFromFullTransactionId(nextFullXid);
    xmin_epoch = EpochFromFullTransactionId(nextFullXid);
    catalog_xmin_epoch = xmin_epoch;
    if nextXid < xmin {
        xmin_epoch = xmin_epoch.wrapping_sub(1);
    }
    if nextXid < catalog_xmin {
        catalog_xmin_epoch = catalog_xmin_epoch.wrapping_sub(1);
    }

    elog!(
        DEBUG2,
        "sending hot standby feedback xmin %u epoch %u catalog_xmin %u catalog_xmin_epoch %u",
        xmin,
        xmin_epoch,
        catalog_xmin,
        catalog_xmin_epoch
    );

    /* Construct the message and send it. */
    resetStringInfo(&raw mut reply_message);
    pq_sendbyte(&raw mut reply_message, PqReplMsg_HotStandbyFeedback);
    pq_sendint64(&raw mut reply_message, GetCurrentTimestamp() as uint64);
    pq_sendint32(&raw mut reply_message, xmin);
    pq_sendint32(&raw mut reply_message, xmin_epoch);
    pq_sendint32(&raw mut reply_message, catalog_xmin);
    pq_sendint32(&raw mut reply_message, catalog_xmin_epoch);
    walrcv_send(wrconn, reply_message.data, reply_message.len);
    /* the C's if/else, kept in its shape */
    #[allow(clippy::needless_bool_assign)]
    if TransactionIdIsValid(xmin) || TransactionIdIsValid(catalog_xmin) {
        primary_has_standby_xmin = true;
    } else {
        primary_has_standby_xmin = false;
    }
}

/*
 * Update shared memory status upon receiving a message from primary.
 *
 * 'walEnd' and 'sendTime' are the end-of-WAL and timestamp of the latest
 * message, reported by primary.
 */
unsafe fn ProcessWalSndrMessage(walEnd: XLogRecPtr, sendTime: TimestampTz) {
    pg_func!(ProcessWalSndrMessage);
    let walrcv: *mut WalRcvData = WalRcv;
    let lastMsgReceiptTime: TimestampTz = GetCurrentTimestamp();

    /* Update shared-memory status */
    SpinLockAcquire(&raw mut (*walrcv).mutex);
    if (*walrcv).latestWalEnd < walEnd {
        (*walrcv).latestWalEndTime = sendTime;
    }
    (*walrcv).latestWalEnd = walEnd;
    (*walrcv).lastMsgSendTime = sendTime;
    (*walrcv).lastMsgReceiptTime = lastMsgReceiptTime;
    SpinLockRelease(&raw mut (*walrcv).mutex);

    if message_level_is_interesting(DEBUG2) {
        let sendtime: *mut c_char;
        let receipttime: *mut c_char;
        let applyDelay: c_int;

        /* Copy because timestamptz_to_str returns a static buffer */
        sendtime = pstrdup(timestamptz_to_str(sendTime));
        receipttime = pstrdup(timestamptz_to_str(lastMsgReceiptTime));
        applyDelay = GetReplicationApplyDelay();

        /* apply delay is not available */
        if applyDelay == -1 {
            elog!(
                DEBUG2,
                "sendtime %s receipttime %s replication apply delay (N/A) transfer latency %d ms",
                sendtime,
                receipttime,
                GetReplicationTransferLatency()
            );
        } else {
            elog!(
                DEBUG2,
                "sendtime %s receipttime %s replication apply delay %d ms transfer latency %d ms",
                sendtime,
                receipttime,
                applyDelay,
                GetReplicationTransferLatency()
            );
        }

        pfree(sendtime.cast::<c_void>());
        pfree(receipttime.cast::<c_void>());
    }
}

/*
 * Compute the next wakeup time for a given wakeup reason.  Can be called to
 * initialize a wakeup time, to adjust it for the next wakeup, or to
 * reinitialize it when GUCs have changed.  We ask the caller to pass in the
 * value of "now" because this frequently avoids multiple calls of
 * GetCurrentTimestamp().  It had better be a reasonably up-to-date value
 * though.
 */
unsafe fn WalRcvComputeNextWakeup(reason: WalRcvWakeupReason, now: TimestampTz) {
    match reason {
        WALRCV_WAKEUP_TERMINATE => {
            if wal_receiver_timeout <= 0 {
                *wakeup_at(reason) = TIMESTAMP_INFINITY as TimestampTz;
            } else {
                *wakeup_at(reason) =
                    TimestampTzPlusMilliseconds(now, wal_receiver_timeout as int64);
            }
        }
        WALRCV_WAKEUP_PING => {
            if wal_receiver_timeout <= 0 {
                *wakeup_at(reason) = TIMESTAMP_INFINITY as TimestampTz;
            } else {
                /* (wal_receiver_timeout / 2 is an int: positive here) */
                *wakeup_at(reason) =
                    TimestampTzPlusMilliseconds(now, (wal_receiver_timeout / 2) as int64);
            }
        }
        WALRCV_WAKEUP_HSFEEDBACK => {
            if !hot_standby_feedback || wal_receiver_status_interval <= 0 {
                *wakeup_at(reason) = TIMESTAMP_INFINITY as TimestampTz;
            } else {
                *wakeup_at(reason) =
                    TimestampTzPlusSeconds(now, wal_receiver_status_interval as int64);
            }
        }
        WALRCV_WAKEUP_REPLY => {
            if wal_receiver_status_interval <= 0 {
                *wakeup_at(reason) = TIMESTAMP_INFINITY as TimestampTz;
            } else {
                *wakeup_at(reason) =
                    TimestampTzPlusSeconds(now, wal_receiver_status_interval as int64);
            }
        }
        /* there's intentionally no default: here */
        _ => {}
    }
}

/*
 * Wake up the walreceiver main loop.
 *
 * This is called by the startup process whenever interesting xlog records
 * are applied, so that walreceiver can check if it needs to send an apply
 * notification back to the primary which may be waiting in a COMMIT with
 * synchronous_commit = remote_apply.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn WalRcvRequestApplyReply() {
    let procno: ProcNumber;

    (*WalRcv).apply_reply_requested = true as sig_atomic_t;
    /* fetching the proc number is probably atomic, but don't rely on it */
    SpinLockAcquire(&raw mut (*WalRcv).mutex);
    procno = (*WalRcv).procno;
    SpinLockRelease(&raw mut (*WalRcv).mutex);
    if procno != INVALID_PROC_NUMBER {
        SetLatch(&raw mut (*GetPGProcByNumber(procno)).procLatch);
    }
}

/*
 * Return a string constant representing the state. This is used
 * in system functions and views, and should *not* be translated.
 */
fn WalRcvGetStateString(state: WalRcvState) -> *const c_char {
    match state {
        WALRCV_STOPPED => return c"stopped".as_ptr(),
        WALRCV_STARTING => return c"starting".as_ptr(),
        WALRCV_CONNECTING => return c"connecting".as_ptr(),
        WALRCV_STREAMING => return c"streaming".as_ptr(),
        WALRCV_WAITING => return c"waiting".as_ptr(),
        WALRCV_RESTARTING => return c"restarting".as_ptr(),
        WALRCV_STOPPING => return c"stopping".as_ptr(),
        _ => {}
    }
    c"UNKNOWN".as_ptr()
}

/*
 * Returns activity of WAL receiver, including pid, state and xlog locations
 * received from the WAL sender of another server.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_stat_get_wal_receiver(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_stat_get_wal_receiver);
    let mut tupdesc: TupleDesc = null_mut();
    let values: *mut Datum;
    let nulls: *mut bool;
    let pid: c_int;
    let ready_to_display: bool;
    let state: WalRcvState;
    let receive_start_lsn: XLogRecPtr;
    let receive_start_tli: TimeLineID;
    let written_lsn: XLogRecPtr;
    let flushed_lsn: XLogRecPtr;
    let received_tli: TimeLineID;
    let last_send_time: TimestampTz;
    let last_receipt_time: TimestampTz;
    let latest_end_lsn: XLogRecPtr;
    let latest_end_time: TimestampTz;
    /* uninitialized in the C */
    let mut sender_host: [c_char; NI_MAXHOST as usize] = [0; NI_MAXHOST as usize];
    #[allow(unused_assignments)] /* the C's initializer */ let mut sender_port: c_int = 0;
    /* uninitialized in the C */
    let mut slotname: [c_char; NAMEDATALEN as usize] = [0; NAMEDATALEN as usize];
    /* uninitialized in the C */
    let mut conninfo: [c_char; MAXCONNINFO as usize] = [0; MAXCONNINFO as usize];

    /* Take a lock to ensure value consistency */
    SpinLockAcquire(&raw mut (*WalRcv).mutex);
    pid = (*WalRcv).pid as c_int;
    ready_to_display = (*WalRcv).ready_to_display;
    state = (*WalRcv).walRcvState;
    receive_start_lsn = (*WalRcv).receiveStart;
    receive_start_tli = (*WalRcv).receiveStartTLI;
    flushed_lsn = (*WalRcv).flushedUpto;
    received_tli = (*WalRcv).receivedTLI;
    last_send_time = (*WalRcv).lastMsgSendTime;
    last_receipt_time = (*WalRcv).lastMsgReceiptTime;
    latest_end_lsn = (*WalRcv).latestWalEnd;
    latest_end_time = (*WalRcv).latestWalEndTime;
    strlcpy(
        slotname.as_mut_ptr(),
        (&raw const (*WalRcv).slotname).cast::<c_char>(),
        size_of::<[c_char; NAMEDATALEN as usize]>() as _,
    );
    strlcpy(
        sender_host.as_mut_ptr(),
        (&raw const (*WalRcv).sender_host).cast::<c_char>(),
        size_of::<[c_char; NI_MAXHOST as usize]>() as _,
    );
    sender_port = (*WalRcv).sender_port;
    strlcpy(
        conninfo.as_mut_ptr(),
        (&raw const (*WalRcv).conninfo).cast::<c_char>(),
        size_of::<[c_char; MAXCONNINFO as usize]>() as _,
    );
    SpinLockRelease(&raw mut (*WalRcv).mutex);

    /*
     * No WAL receiver (or not ready yet), just return a tuple with NULL
     * values
     */
    if pid == 0 || !ready_to_display {
        PG_RETURN_NULL!(fcinfo);
    }

    /*
     * Read "writtenUpto" without holding a spinlock.  Note that it may not be
     * consistent with the other shared variables of the WAL receiver
     * protected by a spinlock, but this should not be used for data integrity
     * checks.
     */
    written_lsn = pg_atomic_read_u64(&raw mut (*WalRcv).writtenUpto);

    /* determine result type */
    if get_call_result_type(fcinfo, null_mut(), &raw mut tupdesc) != TYPEFUNC_COMPOSITE {
        elog!(ERROR, "return type must be a row type");
    }

    /* (the int natts is converted to the Size count) */
    values = palloc0_array::<Datum>((*tupdesc).natts as Size);
    nulls = palloc0_array::<bool>((*tupdesc).natts as Size);

    /* Fetch values */
    *values.add(0) = Int32GetDatum(pid);

    if !has_privs_of_role(GetUserId(), ROLE_PG_READ_ALL_STATS as Oid) {
        /*
         * Only superusers and roles with privileges of pg_read_all_stats can
         * see details. Other users only get the pid value to know whether it
         * is a WAL receiver, but no details.
         */
        /* (natts - 1 is an int, converted to size_t for the product) */
        memset(
            nulls.add(1).cast::<c_void>(),
            true as c_int,
            size_of::<bool>().wrapping_mul((*tupdesc).natts.wrapping_sub(1) as usize),
        );
    } else {
        *values.add(1) = CStringGetTextDatum(WalRcvGetStateString(state));

        if !XLogRecPtrIsValid(receive_start_lsn) {
            *nulls.add(2) = true;
        } else {
            *values.add(2) = LSNGetDatum(receive_start_lsn);
        }
        /* (the TimeLineID is converted to the int32 parameter) */
        *values.add(3) = Int32GetDatum(receive_start_tli as int32);
        if !XLogRecPtrIsValid(written_lsn) {
            *nulls.add(4) = true;
        } else {
            *values.add(4) = LSNGetDatum(written_lsn);
        }
        if !XLogRecPtrIsValid(flushed_lsn) {
            *nulls.add(5) = true;
        } else {
            *values.add(5) = LSNGetDatum(flushed_lsn);
        }
        *values.add(6) = Int32GetDatum(received_tli as int32);
        if last_send_time == 0 {
            *nulls.add(7) = true;
        } else {
            *values.add(7) = TimestampTzGetDatum(last_send_time);
        }
        if last_receipt_time == 0 {
            *nulls.add(8) = true;
        } else {
            *values.add(8) = TimestampTzGetDatum(last_receipt_time);
        }
        if !XLogRecPtrIsValid(latest_end_lsn) {
            *nulls.add(9) = true;
        } else {
            *values.add(9) = LSNGetDatum(latest_end_lsn);
        }
        if latest_end_time == 0 {
            *nulls.add(10) = true;
        } else {
            *values.add(10) = TimestampTzGetDatum(latest_end_time);
        }
        if slotname[0] == 0 {
            *nulls.add(11) = true;
        } else {
            *values.add(11) = CStringGetTextDatum(slotname.as_ptr());
        }
        if sender_host[0] == 0 {
            *nulls.add(12) = true;
        } else {
            *values.add(12) = CStringGetTextDatum(sender_host.as_ptr());
        }
        if sender_port == 0 {
            *nulls.add(13) = true;
        } else {
            *values.add(13) = Int32GetDatum(sender_port);
        }
        if conninfo[0] == 0 {
            *nulls.add(14) = true;
        } else {
            *values.add(14) = CStringGetTextDatum(conninfo.as_ptr());
        }
    }

    /* Returns the record as Datum */
    HeapTupleGetDatum(heap_form_tuple(tupdesc, values, nulls))
}
