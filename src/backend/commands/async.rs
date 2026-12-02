/*-------------------------------------------------------------------------
 *
 * async.rs
 *	  Asynchronous notification: NOTIFY, LISTEN, UNLISTEN
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/commands/async.rs
 *
 * Ported from async.c.
 *
 *-------------------------------------------------------------------------
 */

/*-------------------------------------------------------------------------
 * Async Notification Model as of v19:
 *
 * 1. Multiple backends on same machine.  Multiple backends may be listening
 *	  on each of several channels.
 *
 * 2. There is one central queue in disk-based storage (directory pg_notify/),
 *	  with actively-used pages mapped into shared memory by the slru.c module.
 *	  All notification messages are placed in the queue and later read out
 *	  by listening backends.  The single queue allows us to guarantee that
 *	  notifications are received in commit order.
 *
 *	  Although there is only one queue, notifications are treated as being
 *	  database-local; this is done by including the sender's database OID
 *	  in each notification message.  Listening backends ignore messages
 *	  that don't match their database OID.  This is important because it
 *	  ensures senders and receivers have the same database encoding and won't
 *	  misinterpret non-ASCII text in the channel name or payload string.
 *
 *	  Since notifications are not expected to survive database crashes,
 *	  we can simply clean out the pg_notify data at any reboot, and there
 *	  is no need for WAL support or fsync'ing.
 *
 * 3. Every backend that is listening on at least one channel registers by
 *	  entering its PID into the array in AsyncQueueControl. It then scans all
 *	  incoming notifications in the central queue and first compares the
 *	  database OID of the notification with its own database OID and then
 *	  compares the notified channel with the list of channels that it listens
 *	  to. In case there is a match it delivers the notification event to its
 *	  frontend.  Non-matching events are simply skipped.
 *
 * 4. The NOTIFY statement (routine Async_Notify) stores the notification in
 *	  a backend-local list which will not be processed until transaction end.
 *
 *	  Duplicate notifications from the same transaction are sent out as one
 *	  notification only. This is done to save work when for example a trigger
 *	  on a 2 million row table fires a notification for each row that has been
 *	  changed. If the application needs to receive every single notification
 *	  that has been sent, it can easily add some unique string into the extra
 *	  payload parameter.
 *
 *	  When the transaction is ready to commit, PreCommit_Notify() adds the
 *	  pending notifications to the head of the queue. The head pointer of the
 *	  queue always points to the next free position and a position is just a
 *	  page number and the offset in that page. This is done before marking the
 *	  transaction as committed in clog. If we run into problems writing the
 *	  notifications, we can still call elog(ERROR, ...) and the transaction
 *	  will roll back safely.
 *
 *	  Once we have put all of the notifications into the queue, we return to
 *	  CommitTransaction() which will then do the actual transaction commit.
 *
 *	  After commit we are called another time (AtCommit_Notify()). Here we
 *	  make any required updates to the effective listen state (see below).
 *	  Then we signal any backends that may be interested in our messages
 *	  (including our own backend, if listening).  This is done by
 *	  SignalBackends(), which sends a PROCSIG_NOTIFY_INTERRUPT signal to
 *	  each relevant backend, as described below.
 *
 *	  Finally, after we are out of the transaction altogether and about to go
 *	  idle, we scan the queue for messages that need to be sent to our
 *	  frontend (which might be notifies from other backends, or self-notifies
 *	  from our own).  This step is not part of the CommitTransaction sequence
 *	  for two important reasons.  First, we could get errors while sending
 *	  data to our frontend, and it's really bad for errors to happen in
 *	  post-commit cleanup.  Second, in cases where a procedure issues commits
 *	  within a single frontend command, we don't want to send notifies to our
 *	  frontend until the command is done; but notifies to other backends
 *	  should go out immediately after each commit.
 *
 * 5. Upon receipt of a PROCSIG_NOTIFY_INTERRUPT signal, the signal handler
 *	  sets the process's latch, which triggers the event to be processed
 *	  immediately if this backend is idle (i.e., it is waiting for a frontend
 *	  command and is not within a transaction block. C.f.
 *	  ProcessClientReadInterrupt()).  Otherwise the handler may only set a
 *	  flag, which will cause the processing to occur just before we next go
 *	  idle.
 *
 *	  Inbound-notify processing consists of reading all of the notifications
 *	  that have arrived since scanning last time. We read every notification
 *	  until we reach either a notification from an uncommitted transaction or
 *	  the head pointer's position.
 *
 * 6. To limit disk space consumption, the tail pointer needs to be advanced
 *	  so that old pages can be truncated. This is relatively expensive
 *	  (notably, it requires an exclusive lock), so we don't want to do it
 *	  often. We make sending backends do this work if they advanced the queue
 *	  head into a new page, but only once every QUEUE_CLEANUP_DELAY pages.
 *
 * 7. So far we have not discussed how backends change their listening state,
 *	  nor how notification senders know which backends to awaken.  To handle
 *	  the latter, we maintain a global channel table (implemented as a dynamic
 *	  shared hash table, or dshash) that maps channel names to the set of
 *	  backends listening on each channel.  This table is created lazily on the
 *	  first LISTEN command and grows dynamically as needed.  There is also a
 *	  local channel table (a plain dynahash table) in each listening backend,
 *	  tracking which channels that backend is listening to.  The local table
 *	  serves to reduce the number of accesses needed to the shared table.
 *
 *	  If the current transaction has executed any LISTEN/UNLISTEN actions,
 *	  PreCommit_Notify() prepares to commit those.  For LISTEN, it
 *	  pre-allocates entries in both the per-backend localChannelTable and the
 *	  shared globalChannelTable, marking new shared entries removeOnAbort.
 *	  It also records the final per-channel intent in pendingListenActions,
 *	  so post-commit/abort processing can apply that in a single step.
 *	  Since all these allocations happen before committing to clog, we can
 *	  safely abort the transaction on failure.
 *
 *	  After commit, AtCommit_Notify() runs through pendingListenActions and
 *	  applies the final per-channel listen/unlisten state.  This happens
 *	  before sending signals.
 *
 *	  SignalBackends() consults the shared global channel table to identify
 *	  listeners for the channels that the current transaction sent
 *	  notification(s) to.  Each selected backend is marked as having a wakeup
 *	  pending to avoid duplicate signals, and a PROCSIG_NOTIFY_INTERRUPT
 *	  signal is sent to it.
 *
 * 8. While writing notifications, PreCommit_Notify() records the queue head
 *	  position both before and after the write.  Because all writers serialize
 *	  on a cluster-wide heavyweight lock, no other backend can insert entries
 *	  between these two points.  SignalBackends() uses this fact to directly
 *	  advance the queue pointer for any backend that is still positioned at
 *	  the old head, or within the range written, but is not interested in any
 *	  of our notifications.  This avoids unnecessary wakeups for idle
 *	  listeners that have nothing to read.  Backends that are not interested
 *	  in our notifications, but cannot be directly advanced, are signaled only
 *	  if they are far behind the current queue head; that is to ensure that
 *	  we can advance the queue tail without undue delay.
 *
 * An application that listens on the same channel it notifies will get
 * NOTIFY messages for its own NOTIFYs.  These can be ignored, if not useful,
 * by comparing be_pid in the NOTIFY message to the application's own backend's
 * PID.  (As of FE/BE protocol 2.0, the backend's PID is provided to the
 * frontend during startup.)  The above design guarantees that notifies from
 * other backends will never be missed by ignoring self-notifies.
 *
 * The amount of shared memory used for notify management (notify_buffers)
 * can be varied without affecting anything but performance.  The maximum
 * amount of notification data that can be queued at one time is determined
 * by the max_notify_queue_pages GUC.
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_double, c_int, c_uchar, c_uint, c_void};
use core::mem::{MaybeUninit, align_of, offset_of, size_of, zeroed};
use core::ptr::{null_mut, read_volatile, write_volatile};

use pg_sys::libc::{memcmp, memcpy, memmove, memset, strcmp, strcpy, strlen, strnlen};
use pg_sys::*;

pg_check_decl!(pg_notify(_));
pg_check_decl!(Async_Notify(_, _));
pg_check_decl!(Async_Listen(_));
pg_check_decl!(Async_Unlisten(_));
pg_check_decl!(Async_UnlistenAll());
pg_check_decl!(pg_listening_channels(_));
pg_check_decl!(AtPrepare_Notify());
pg_check_decl!(PreCommit_Notify());
pg_check_decl!(AtCommit_Notify());
pg_check_decl!(pg_notification_queue_usage(_));
pg_check_decl!(AtAbort_Notify());
pg_check_decl!(AtSubCommit_Notify());
pg_check_decl!(AtSubAbort_Notify());
pg_check_decl!(HandleNotifyInterrupt());
pg_check_decl!(ProcessNotifyInterrupt(_));
pg_check_decl!(AsyncNotifyFreezeXids(_));
pg_check_decl!(NotifyMyFrontEnd(_, _, _));
pg_check_decl!(check_notify_buffers(_, _, _));

/*
 * Maximum size of a NOTIFY payload, including terminating NULL.  This
 * must be kept small enough so that a notification message fits on one
 * SLRU page.  The magic fudge factor here is noncritical as long as it's
 * more than AsyncQueueEntryEmptySize --- we make it significantly bigger
 * than that, so changes in that data structure won't affect user-visible
 * restrictions.
 */
/* #define NOTIFY_PAYLOAD_MAX_LENGTH	(BLCKSZ - NAMEDATALEN - 128) */
const NOTIFY_PAYLOAD_MAX_LENGTH: c_int = BLCKSZ - NAMEDATALEN - 128;

/*
 * Struct representing an entry in the global notify queue
 *
 * This struct declaration has the maximal length, but in a real queue entry
 * the data area is only big enough for the actual channel and payload strings
 * (each null-terminated).  AsyncQueueEntryEmptySize is the minimum possible
 * entry size, if both channel and payload strings are empty (but note it
 * doesn't include alignment padding).
 *
 * The "length" field should always be rounded up to the next QUEUEALIGN
 * multiple so that all fields are properly aligned.
 */
#[repr(C)]
struct AsyncQueueEntry {
    length: c_int,      /* total allocated length of entry */
    dboid: Oid,         /* sender's database OID */
    xid: TransactionId, /* sender's XID */
    srcPid: int32,      /* sender's PID */
    data: [c_char; (NAMEDATALEN + NOTIFY_PAYLOAD_MAX_LENGTH) as usize],
}

/* Layouts, from a C program compiled against the 19.0 headers */
const _: () = assert!(size_of::<AsyncQueueEntry>() == 8080);
const _: () = assert!(align_of::<AsyncQueueEntry>() == 4);
const _: () = assert!(offset_of!(AsyncQueueEntry, length) == 0);
const _: () = assert!(offset_of!(AsyncQueueEntry, dboid) == 4);
const _: () = assert!(offset_of!(AsyncQueueEntry, xid) == 8);
const _: () = assert!(offset_of!(AsyncQueueEntry, srcPid) == 12);
const _: () = assert!(offset_of!(AsyncQueueEntry, data) == 16);
const _: () = assert!(NOTIFY_PAYLOAD_MAX_LENGTH == 8000);

/* Currently, no field of AsyncQueueEntry requires more than int alignment */
/* #define QUEUEALIGN(len)		INTALIGN(len) */
#[allow(non_snake_case)]
const fn QUEUEALIGN(len: usize) -> usize {
    INTALIGN(len)
}

/* #define AsyncQueueEntryEmptySize	(offsetof(AsyncQueueEntry, data) + 2) */
const AsyncQueueEntryEmptySize: usize = offset_of!(AsyncQueueEntry, data) + 2;

const _: () = assert!(AsyncQueueEntryEmptySize == 18);
const _: () = assert!(QUEUEALIGN(AsyncQueueEntryEmptySize) == 20);

/*
 * Struct describing a queue position, and assorted macros for working with it
 */
#[repr(C)]
#[derive(Clone, Copy)]
struct QueuePosition {
    page: int64,   /* SLRU page number */
    offset: c_int, /* byte offset within page */
}

const _: () = assert!(size_of::<QueuePosition>() == 16);
const _: () = assert!(align_of::<QueuePosition>() == 8);
const _: () = assert!(offset_of!(QueuePosition, page) == 0);
const _: () = assert!(offset_of!(QueuePosition, offset) == 8);

/* #define QUEUE_POS_PAGE(x)		((x).page) */
#[allow(non_snake_case)]
fn QUEUE_POS_PAGE(x: QueuePosition) -> int64 {
    x.page
}

/* #define QUEUE_POS_OFFSET(x)		((x).offset) */
#[allow(non_snake_case)]
fn QUEUE_POS_OFFSET(x: QueuePosition) -> c_int {
    x.offset
}

/*
 * #define SET_QUEUE_POS(x,y,z) \
 *	do { \
 *		(x).page = (y); \
 *		(x).offset = (z); \
 *	} while (0)
 */
#[allow(non_snake_case)]
unsafe fn SET_QUEUE_POS(x: *mut QueuePosition, y: int64, z: c_int) {
    (*x).page = y;
    (*x).offset = z;
}

/*
 * #define QUEUE_POS_EQUAL(x,y) \
 *	((x).page == (y).page && (x).offset == (y).offset)
 */
#[allow(non_snake_case)]
fn QUEUE_POS_EQUAL(x: QueuePosition, y: QueuePosition) -> bool {
    x.page == y.page && x.offset == y.offset
}

/*
 * #define QUEUE_POS_IS_ZERO(x) \
 *	((x).page == 0 && (x).offset == 0)
 */
#[allow(non_snake_case)]
fn QUEUE_POS_IS_ZERO(x: QueuePosition) -> bool {
    x.page == 0 && x.offset == 0
}

/* choose logically smaller QueuePosition */
/*
 * #define QUEUE_POS_MIN(x,y) \
 *	(asyncQueuePagePrecedes((x).page, (y).page) ? (x) : \
 *	 (x).page != (y).page ? (y) : \
 *	 (x).offset < (y).offset ? (x) : (y))
 */
#[allow(non_snake_case)]
unsafe fn QUEUE_POS_MIN(x: QueuePosition, y: QueuePosition) -> QueuePosition {
    if asyncQueuePagePrecedes(x.page, y.page) {
        x
    } else if x.page != y.page {
        y
    } else if x.offset < y.offset {
        x
    } else {
        y
    }
}

/* choose logically larger QueuePosition */
/*
 * #define QUEUE_POS_MAX(x,y) \
 *	(asyncQueuePagePrecedes((x).page, (y).page) ? (y) : \
 *	 (x).page != (y).page ? (x) : \
 *	 (x).offset > (y).offset ? (x) : (y))
 */
#[allow(non_snake_case)]
#[allow(clippy::if_same_then_else)] /* the C's nested conditional, branch for branch */
unsafe fn QUEUE_POS_MAX(x: QueuePosition, y: QueuePosition) -> QueuePosition {
    if asyncQueuePagePrecedes(x.page, y.page) {
        y
    } else if x.page != y.page {
        x
    } else if x.offset > y.offset {
        x
    } else {
        y
    }
}

/* returns true if x comes before y in queue order */
/*
 * #define QUEUE_POS_PRECEDES(x,y) \
 *	(asyncQueuePagePrecedes((x).page, (y).page) || \
 *	 ((x).page == (y).page && (x).offset < (y).offset))
 */
#[allow(non_snake_case)]
unsafe fn QUEUE_POS_PRECEDES(x: QueuePosition, y: QueuePosition) -> bool {
    asyncQueuePagePrecedes(x.page, y.page) || (x.page == y.page && x.offset < y.offset)
}

/*
 * Parameter determining how often we try to advance the tail pointer:
 * we do that after every QUEUE_CLEANUP_DELAY pages of NOTIFY data.  This is
 * also the distance by which a backend that's not interested in our
 * notifications needs to be behind before we'll decide we need to wake it
 * up so it can advance its pointer.
 *
 * Resist the temptation to make this really large.  While that would save
 * work in some places, it would add cost in others.  In particular, this
 * should likely be less than notify_buffers, to ensure that backends
 * catch up before the pages they'll need to read fall out of SLRU cache.
 */
const QUEUE_CLEANUP_DELAY: c_int = 4;

/*
 * Struct describing a listening backend's status
 */
#[repr(C)]
struct QueueBackendStatus {
    pid: int32,               /* either a PID or InvalidPid */
    dboid: Oid,               /* backend's database OID, or InvalidOid */
    nextListener: ProcNumber, /* id of next listener, or INVALID_PROC_NUMBER */
    pos: QueuePosition,       /* backend has read queue up to here */
    wakeupPending: bool,      /* signal sent to backend, not yet processed */
    isAdvancing: bool,        /* backend is advancing its position */
}

const _: () = assert!(size_of::<QueueBackendStatus>() == 40);
const _: () = assert!(align_of::<QueueBackendStatus>() == 8);
const _: () = assert!(offset_of!(QueueBackendStatus, pid) == 0);
const _: () = assert!(offset_of!(QueueBackendStatus, dboid) == 4);
const _: () = assert!(offset_of!(QueueBackendStatus, nextListener) == 8);
const _: () = assert!(offset_of!(QueueBackendStatus, pos) == 16);
const _: () = assert!(offset_of!(QueueBackendStatus, wakeupPending) == 32);
const _: () = assert!(offset_of!(QueueBackendStatus, isAdvancing) == 33);

/*
 * Shared memory state for LISTEN/NOTIFY (excluding its SLRU stuff)
 *
 * The AsyncQueueControl structure is protected by the NotifyQueueLock and
 * NotifyQueueTailLock.
 *
 * When holding NotifyQueueLock in SHARED mode, backends may only inspect
 * their own entries as well as the head and tail pointers. Consequently we
 * can allow a backend to update its own record while holding only SHARED lock
 * (since no other backend will inspect it).
 *
 * When holding NotifyQueueLock in EXCLUSIVE mode, backends can inspect the
 * entries of other backends and also change the head pointer. They can
 * also advance other backends' queue positions, unless the other backend
 * has isAdvancing set (i.e., is in process of doing that itself).
 *
 * When holding both NotifyQueueLock and NotifyQueueTailLock in EXCLUSIVE
 * mode, backends can change the tail pointers.
 *
 * SLRU buffer pool is divided in banks and bank wise SLRU lock is used as
 * the control lock for the pg_notify SLRU buffers.
 * In order to avoid deadlocks, whenever we need multiple locks, we first get
 * NotifyQueueTailLock, then NotifyQueueLock, then SLRU bank lock, and lastly
 * globalChannelTable partition locks.
 *
 * Each backend uses the backend[] array entry with index equal to its
 * ProcNumber.  We rely on this to make SendProcSignal fast.
 *
 * The backend[] array entries for actively-listening backends are threaded
 * together using firstListener and the nextListener links, so that we can
 * scan them without having to iterate over inactive entries.  We keep this
 * list in order by ProcNumber so that the scan is cache-friendly when there
 * are many active entries.
 */
#[repr(C)]
struct AsyncQueueControl {
    head: QueuePosition, /* head points to the next free location */
    tail: QueuePosition, /* tail must be <= the queue position of every
                          * listening backend */
    stopPage: int64, /* oldest unrecycled page; must be <=
                      * tail.page */
    firstListener: ProcNumber,                  /* id of first listener, or
                                                 * INVALID_PROC_NUMBER */
    lastQueueFillWarn: TimestampTz, /* time of last queue-full msg */
    globalChannelTableDSA: dsa_handle, /* global channel table's DSA handle */
    globalChannelTableDSH: dshash_table_handle, /* and its dshash handle */
    /* Array with room for MaxBackends entries: */
    backend: [QueueBackendStatus; 0],
}

const _: () = assert!(size_of::<AsyncQueueControl>() == 72);
const _: () = assert!(align_of::<AsyncQueueControl>() == 8);
const _: () = assert!(offset_of!(AsyncQueueControl, head) == 0);
const _: () = assert!(offset_of!(AsyncQueueControl, tail) == 16);
const _: () = assert!(offset_of!(AsyncQueueControl, stopPage) == 32);
const _: () = assert!(offset_of!(AsyncQueueControl, firstListener) == 40);
const _: () = assert!(offset_of!(AsyncQueueControl, lastQueueFillWarn) == 48);
const _: () = assert!(offset_of!(AsyncQueueControl, globalChannelTableDSA) == 56);
const _: () = assert!(offset_of!(AsyncQueueControl, globalChannelTableDSH) == 64);
const _: () = assert!(offset_of!(AsyncQueueControl, backend) == 72);

static mut asyncQueueControl: *mut AsyncQueueControl = null_mut();

/*
 * static void AsyncShmemRequest(void *arg);
 * static void AsyncShmemInit(void *arg);
 */

#[unsafe(no_mangle)]
pub static AsyncShmemCallbacks: ShmemCallbacks = ShmemCallbacks {
    flags: 0,
    request_fn: Some(AsyncShmemRequest),
    init_fn: Some(AsyncShmemInit),
    attach_fn: None,
    opaque_arg: null_mut(),
};

/* AsyncShmemCallbacks has the type storage/subsystems.h declares */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*const ShmemCallbacks; 2] = [
            &raw const pg_sys::AsyncShmemCallbacks,
            &raw const AsyncShmemCallbacks,
        ];
    }
};

/* #define QUEUE_HEAD					(asyncQueueControl->head) */
#[allow(non_snake_case)]
unsafe fn QUEUE_HEAD() -> *mut QueuePosition {
    &raw mut (*asyncQueueControl).head
}

/* #define QUEUE_TAIL					(asyncQueueControl->tail) */
#[allow(non_snake_case)]
unsafe fn QUEUE_TAIL() -> *mut QueuePosition {
    &raw mut (*asyncQueueControl).tail
}

/* #define QUEUE_STOP_PAGE				(asyncQueueControl->stopPage) */
#[allow(non_snake_case)]
unsafe fn QUEUE_STOP_PAGE() -> *mut int64 {
    &raw mut (*asyncQueueControl).stopPage
}

/* #define QUEUE_FIRST_LISTENER		(asyncQueueControl->firstListener) */
#[allow(non_snake_case)]
unsafe fn QUEUE_FIRST_LISTENER() -> *mut ProcNumber {
    &raw mut (*asyncQueueControl).firstListener
}

/* asyncQueueControl->backend[i], which the macros below share */
#[allow(non_snake_case)]
unsafe fn QUEUE_BACKEND(i: c_int) -> *mut QueueBackendStatus {
    (&raw mut (*asyncQueueControl).backend)
        .cast::<QueueBackendStatus>()
        .offset(i as isize)
}

/* #define QUEUE_BACKEND_PID(i)		(asyncQueueControl->backend[i].pid) */
#[allow(non_snake_case)]
unsafe fn QUEUE_BACKEND_PID(i: c_int) -> *mut int32 {
    &raw mut (*QUEUE_BACKEND(i)).pid
}

/* #define QUEUE_BACKEND_DBOID(i)		(asyncQueueControl->backend[i].dboid) */
#[allow(non_snake_case)]
unsafe fn QUEUE_BACKEND_DBOID(i: c_int) -> *mut Oid {
    &raw mut (*QUEUE_BACKEND(i)).dboid
}

/* #define QUEUE_NEXT_LISTENER(i)		(asyncQueueControl->backend[i].nextListener) */
#[allow(non_snake_case)]
unsafe fn QUEUE_NEXT_LISTENER(i: c_int) -> *mut ProcNumber {
    &raw mut (*QUEUE_BACKEND(i)).nextListener
}

/* #define QUEUE_BACKEND_POS(i)		(asyncQueueControl->backend[i].pos) */
#[allow(non_snake_case)]
unsafe fn QUEUE_BACKEND_POS(i: c_int) -> *mut QueuePosition {
    &raw mut (*QUEUE_BACKEND(i)).pos
}

/* #define QUEUE_BACKEND_WAKEUP_PENDING(i)	(asyncQueueControl->backend[i].wakeupPending) */
#[allow(non_snake_case)]
unsafe fn QUEUE_BACKEND_WAKEUP_PENDING(i: c_int) -> *mut bool {
    &raw mut (*QUEUE_BACKEND(i)).wakeupPending
}

/* #define QUEUE_BACKEND_IS_ADVANCING(i)	(asyncQueueControl->backend[i].isAdvancing) */
#[allow(non_snake_case)]
unsafe fn QUEUE_BACKEND_IS_ADVANCING(i: c_int) -> *mut bool {
    &raw mut (*QUEUE_BACKEND(i)).isAdvancing
}

/*
 * The SLRU buffer area through which we access the notification queue
 */
/*
 * static inline bool asyncQueuePagePrecedes(int64 p, int64 q);
 * static int	asyncQueueErrdetailForIoError(const void *opaque_data);
 */

static mut NotifySlruDesc: SlruDesc = unsafe { zeroed() };

/* #define NotifyCtl					(&NotifySlruDesc) */
#[allow(non_snake_case)]
fn NotifyCtl() -> *mut SlruDesc {
    &raw mut NotifySlruDesc
}

/* #define QUEUE_PAGESIZE				BLCKSZ */
const QUEUE_PAGESIZE: c_int = BLCKSZ;

const QUEUE_FULL_WARN_INTERVAL: c_int = 5000; /* warn at most once every 5s */

/*
 * Global channel table definitions
 *
 * This hash table maps (database OID, channel name) keys to arrays of
 * ProcNumbers representing the backends listening or about to listen
 * on each channel.  The removeOnAbort flags allow us to create hash table
 * entries pre-commit and not have to assume that creating them post-commit
 * will succeed.
 */
const INITIAL_LISTENERS_ARRAY_SIZE: c_int = 4;

#[repr(C)]
struct GlobalChannelKey {
    dboid: Oid,
    channel: [c_char; NAMEDATALEN as usize],
}

const _: () = assert!(size_of::<GlobalChannelKey>() == 68);
const _: () = assert!(align_of::<GlobalChannelKey>() == 4);
const _: () = assert!(offset_of!(GlobalChannelKey, dboid) == 0);
const _: () = assert!(offset_of!(GlobalChannelKey, channel) == 4);

#[repr(C)]
struct ListenerEntry {
    procNo: ProcNumber,  /* listener's ProcNumber */
    removeOnAbort: bool, /* remove entry if current xact aborts */
}

const _: () = assert!(size_of::<ListenerEntry>() == 8);
const _: () = assert!(align_of::<ListenerEntry>() == 4);
const _: () = assert!(offset_of!(ListenerEntry, procNo) == 0);
const _: () = assert!(offset_of!(ListenerEntry, removeOnAbort) == 4);

#[repr(C)]
struct GlobalChannelEntry {
    key: GlobalChannelKey,       /* hash key */
    listenersArray: dsa_pointer, /* DSA pointer to ListenerEntry array */
    numListeners: c_int,         /* Number of listeners currently stored */
    allocatedListeners: c_int,   /* Allocated size of array */
}

const _: () = assert!(size_of::<GlobalChannelEntry>() == 88);
const _: () = assert!(align_of::<GlobalChannelEntry>() == 8);
const _: () = assert!(offset_of!(GlobalChannelEntry, key) == 0);
const _: () = assert!(offset_of!(GlobalChannelEntry, listenersArray) == 72);
const _: () = assert!(offset_of!(GlobalChannelEntry, numListeners) == 80);
const _: () = assert!(offset_of!(GlobalChannelEntry, allocatedListeners) == 84);

static mut globalChannelTable: *mut dshash_table = null_mut();
static mut globalChannelDSA: *mut dsa_area = null_mut();

/*
 * localChannelTable caches the channel names this backend is listening on
 * (including those we have staged to be listened on, but not yet committed).
 * Used by IsListeningOn() for fast lookups when reading notifications.
 */
static mut localChannelTable: *mut HTAB = null_mut();

/* We test this condition to detect that we're not listening at all */
/*
 * #define LocalChannelTableIsEmpty() \
 *	(localChannelTable == NULL || hash_get_num_entries(localChannelTable) == 0)
 */
#[allow(non_snake_case)]
unsafe fn LocalChannelTableIsEmpty() -> bool {
    localChannelTable.is_null() || hash_get_num_entries(localChannelTable) == 0
}

/*
 * State for pending LISTEN/UNLISTEN actions consists of an ordered list of
 * all actions requested in the current transaction.  As explained above,
 * we don't actually change listen state until we reach transaction commit.
 *
 * The list is kept in CurTransactionContext.  In subtransactions, each
 * subtransaction has its own list in its own CurTransactionContext, but
 * successful subtransactions attach their lists to their parent's list.
 * Failed subtransactions simply discard their lists.
 */
type ListenActionKind = c_uint;
const LISTEN_LISTEN: ListenActionKind = 0;
const LISTEN_UNLISTEN: ListenActionKind = 1;
const LISTEN_UNLISTEN_ALL: ListenActionKind = 2;

const _: () = assert!(size_of::<ListenActionKind>() == 4);

#[repr(C)]
struct ListenAction {
    action: ListenActionKind,
    channel: [c_char; 0], /* nul-terminated string */
}

const _: () = assert!(size_of::<ListenAction>() == 4);
const _: () = assert!(align_of::<ListenAction>() == 4);
const _: () = assert!(offset_of!(ListenAction, action) == 0);
const _: () = assert!(offset_of!(ListenAction, channel) == 4);

#[repr(C)]
struct ActionList {
    nestingLevel: c_int,    /* current transaction nesting depth */
    actions: *mut List,     /* list of ListenAction structs */
    upper: *mut ActionList, /* details for upper transaction levels */
}

const _: () = assert!(size_of::<ActionList>() == 24);
const _: () = assert!(align_of::<ActionList>() == 8);
const _: () = assert!(offset_of!(ActionList, nestingLevel) == 0);
const _: () = assert!(offset_of!(ActionList, actions) == 8);
const _: () = assert!(offset_of!(ActionList, upper) == 16);

static mut pendingActions: *mut ActionList = null_mut();

/*
 * Hash table recording the final listen/unlisten intent per channel for
 * the current transaction.  Key is channel name, value is PENDING_LISTEN or
 * PENDING_UNLISTEN.  This keeps critical commit/abort processing to one step
 * per channel instead of replaying every action.  This is built from the
 * pendingActions list by PreCommit_Notify, then used by AtCommit_Notify or
 * AtAbort_Notify.
 */
type PendingListenAction = c_uint;
const PENDING_LISTEN: PendingListenAction = 0;
const PENDING_UNLISTEN: PendingListenAction = 1;

const _: () = assert!(size_of::<PendingListenAction>() == 4);

#[repr(C)]
struct PendingListenEntry {
    channel: [c_char; NAMEDATALEN as usize], /* hash key */
    action: PendingListenAction,             /* which action should we perform? */
}

const _: () = assert!(size_of::<PendingListenEntry>() == 68);
const _: () = assert!(align_of::<PendingListenEntry>() == 4);
const _: () = assert!(offset_of!(PendingListenEntry, channel) == 0);
const _: () = assert!(offset_of!(PendingListenEntry, action) == 64);

static mut pendingListenActions: *mut HTAB = null_mut();

/*
 * State for outbound notifies consists of a list of all channels+payloads
 * NOTIFYed in the current transaction.  We do not actually perform a NOTIFY
 * until and unless the transaction commits.  pendingNotifies is NULL if no
 * NOTIFYs have been done in the current (sub) transaction.
 *
 * We discard duplicate notify events issued in the same transaction.
 * Hence, in addition to the list proper (which we need to track the order
 * of the events, since we guarantee to deliver them in order), we build a
 * hash table which we can probe to detect duplicates.  Since building the
 * hash table is somewhat expensive, we do so only once we have at least
 * MIN_HASHABLE_NOTIFIES events queued in the current (sub) transaction;
 * before that we just scan the events linearly.
 *
 * The list is kept in CurTransactionContext.  In subtransactions, each
 * subtransaction has its own list in its own CurTransactionContext, but
 * successful subtransactions add their entries to their parent's list.
 * Failed subtransactions simply discard their lists.  Since these lists
 * are independent, there may be notify events in a subtransaction's list
 * that duplicate events in some ancestor (sub) transaction; we get rid of
 * the dups when merging the subtransaction's list into its parent's.
 *
 * Note: the action and notify lists do not interact within a transaction.
 * In particular, if a transaction does NOTIFY and then LISTEN on the same
 * condition name, it will get a self-notify at commit.  This is a bit odd
 * but is consistent with our historical behavior.
 */
#[repr(C)]
struct Notification {
    channel_len: uint16, /* length of channel-name string */
    payload_len: uint16, /* length of payload string */
    /* null-terminated channel name, then null-terminated payload follow */
    data: [c_char; 0],
}

const _: () = assert!(size_of::<Notification>() == 4);
const _: () = assert!(align_of::<Notification>() == 2);
const _: () = assert!(offset_of!(Notification, channel_len) == 0);
const _: () = assert!(offset_of!(Notification, payload_len) == 2);
const _: () = assert!(offset_of!(Notification, data) == 4);

#[repr(C)]
struct NotificationList {
    nestingLevel: c_int,           /* current transaction nesting depth */
    events: *mut List,             /* list of Notification structs */
    hashtab: *mut HTAB,            /* hash of NotificationHash structs, or NULL */
    uniqueChannelNames: *mut List, /* unique channel names being notified */
    uniqueChannelHash: *mut HTAB,  /* hash of unique channel names, or NULL */
    upper: *mut NotificationList,  /* details for upper transaction levels */
}

const _: () = assert!(size_of::<NotificationList>() == 48);
const _: () = assert!(align_of::<NotificationList>() == 8);
const _: () = assert!(offset_of!(NotificationList, nestingLevel) == 0);
const _: () = assert!(offset_of!(NotificationList, events) == 8);
const _: () = assert!(offset_of!(NotificationList, hashtab) == 16);
const _: () = assert!(offset_of!(NotificationList, uniqueChannelNames) == 24);
const _: () = assert!(offset_of!(NotificationList, uniqueChannelHash) == 32);
const _: () = assert!(offset_of!(NotificationList, upper) == 40);

const MIN_HASHABLE_NOTIFIES: c_int = 16; /* threshold to build hashtab */

#[repr(C)]
struct NotificationHash {
    event: *mut Notification, /* => the actual Notification struct */
}

const _: () = assert!(size_of::<NotificationHash>() == 8);
const _: () = assert!(align_of::<NotificationHash>() == 8);
const _: () = assert!(offset_of!(NotificationHash, event) == 0);

static mut pendingNotifies: *mut NotificationList = null_mut();

/*
 * Hash entry in NotificationList.uniqueChannelHash or localChannelTable
 * (both just carry the channel name, with no payload).
 */
#[repr(C)]
struct ChannelName {
    channel: [c_char; NAMEDATALEN as usize], /* hash key */
}

const _: () = assert!(size_of::<ChannelName>() == 64);
const _: () = assert!(align_of::<ChannelName>() == 1);
const _: () = assert!(offset_of!(ChannelName, channel) == 0);

/*
 * Inbound notifications are initially processed by HandleNotifyInterrupt(),
 * called from inside a signal handler. That just sets the
 * notifyInterruptPending flag and sets the process
 * latch. ProcessNotifyInterrupt() will then be called whenever it's safe to
 * actually deal with the interrupt.
 *
 * The C declares it volatile: every access below is a read_volatile or a
 * write_volatile.
 */
#[unsafe(no_mangle)]
pub static mut notifyInterruptPending: sig_atomic_t = false as sig_atomic_t;

/* notifyInterruptPending has the type commands/async.h declares for it */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut sig_atomic_t; 2] = [
            &raw mut pg_sys::notifyInterruptPending,
            &raw mut notifyInterruptPending,
        ];
    }
};

/* True if we've registered an on_shmem_exit cleanup */
static mut unlistenExitRegistered: bool = false;

/* True if we're currently registered as a listener in asyncQueueControl */
static mut amRegisteredListener: bool = false;

/*
 * Queue head positions for direct advancement.
 * These are captured during PreCommit_Notify while holding the heavyweight
 * lock on database 0, ensuring no other backend can insert notifications
 * between them.  SignalBackends uses these to advance idle backends.
 */
static mut queueHeadBeforeWrite: QueuePosition = QueuePosition { page: 0, offset: 0 };
static mut queueHeadAfterWrite: QueuePosition = QueuePosition { page: 0, offset: 0 };

/*
 * Workspace arrays for SignalBackends.  These are preallocated in
 * PreCommit_Notify to avoid needing memory allocation after committing to
 * clog.
 */
static mut signalPids: *mut int32 = null_mut();
static mut signalProcnos: *mut ProcNumber = null_mut();

/* have we advanced to a page that's a multiple of QUEUE_CLEANUP_DELAY? */
static mut tryAdvanceTail: bool = false;

/* GUC parameters */
#[unsafe(no_mangle)]
pub static mut Trace_notify: bool = false;

/* For 8 KB pages this gives 8 GB of disk space */
#[unsafe(no_mangle)]
pub static mut max_notify_queue_pages: c_int = 1048576;

/* Trace_notify and max_notify_queue_pages have the types commands/async.h declares */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut bool; 2] = [&raw mut pg_sys::Trace_notify, &raw mut Trace_notify];
        let _: [*mut c_int; 2] = [
            &raw mut pg_sys::max_notify_queue_pages,
            &raw mut max_notify_queue_pages,
        ];
    }
};

/*
 * local function prototypes
 *
 * static inline int64 asyncQueuePageDiff(int64 p, int64 q);
 * static inline void GlobalChannelKeyInit(GlobalChannelKey *key, Oid dboid,
 *										const char *channel);
 * static dshash_hash globalChannelTableHash(const void *key, size_t size,
 *										  void *arg);
 * static void initGlobalChannelTable(void);
 * static void initLocalChannelTable(void);
 * static void queue_listen(ListenActionKind action, const char *channel);
 * static void Async_UnlistenOnExit(int code, Datum arg);
 * static void BecomeRegisteredListener(void);
 * static void PrepareTableEntriesForListen(const char *channel);
 * static void PrepareTableEntriesForUnlisten(const char *channel);
 * static void PrepareTableEntriesForUnlistenAll(void);
 * static void RemoveListenerFromChannel(GlobalChannelEntry **entry_ptr,
 *									  ListenerEntry *listeners,
 *									  int idx);
 * static void ApplyPendingListenActions(bool isCommit);
 * static void CleanupListenersOnExit(void);
 * static bool IsListeningOn(const char *channel);
 * static void asyncQueueUnregister(void);
 * static bool asyncQueueIsFull(void);
 * static bool asyncQueueAdvance(volatile QueuePosition *position, int entryLength);
 * static void asyncQueueNotificationToEntry(Notification *n, AsyncQueueEntry *qe);
 * static ListCell *asyncQueueAddEntries(ListCell *nextNotify);
 * static double asyncQueueUsage(void);
 * static void asyncQueueFillWarning(void);
 * static void SignalBackends(void);
 * static void asyncQueueReadAllNotifications(void);
 * static bool asyncQueueProcessPageEntries(QueuePosition *current,
 *										 QueuePosition stop,
 *										 Snapshot snapshot);
 * static void asyncQueueAdvanceTail(void);
 * static void ProcessIncomingNotify(bool flush);
 * static bool AsyncExistsPendingNotify(Notification *n);
 * static void AddEventToPendingNotifies(Notification *n);
 * static uint32 notification_hash(const void *key, Size keysize);
 * static int	notification_match(const void *key1, const void *key2, Size keysize);
 * static void ClearPendingActionsAndNotifies(void);
 */

/* the SLRU's errdetail_for_io_error callback */
unsafe extern "C" fn asyncQueueErrdetailForIoError(opaque_data: *const c_void) -> c_int {
    let position: *const QueuePosition = opaque_data as *const QueuePosition;

    /* "%" PRId64 */
    errdetail!(
        "Could not access async queue at page %lld, offset %d.",
        (*position).page,
        (*position).offset
    )
}

/*
 * Compute the difference between two queue page numbers.
 * Previously this function accounted for a wraparound.
 */
#[inline]
fn asyncQueuePageDiff(p: int64, q: int64) -> int64 {
    p.wrapping_sub(q)
}

/*
 * Determines whether p precedes q.
 * Previously this function accounted for a wraparound.
 *
 * Also the SLRU's PagePrecedes callback.
 */
#[inline]
unsafe extern "C" fn asyncQueuePagePrecedes(p: int64, q: int64) -> bool {
    p < q
}

/*
 * GlobalChannelKeyInit
 *		Prepare a global channel table key for hashing.
 */
#[inline]
unsafe fn GlobalChannelKeyInit(key: *mut GlobalChannelKey, dboid: Oid, channel: *const c_char) {
    memset(key.cast::<c_void>(), 0, size_of::<GlobalChannelKey>());
    (*key).dboid = dboid;
    strlcpy(
        (&raw mut (*key).channel).cast::<c_char>(),
        channel,
        NAMEDATALEN as _,
    );
}

/*
 * globalChannelTableHash
 *		Hash function for global channel table keys.
 */
unsafe extern "C" fn globalChannelTableHash(
    key: *const c_void,
    _size: usize,
    _arg: *mut c_void,
) -> dshash_hash {
    let k: *const GlobalChannelKey = key as *const GlobalChannelKey;
    let mut h: dshash_hash;

    h = DatumGetUInt32(hash_uint32((*k).dboid));
    /* strnlen's size_t result is converted to hash_any's int parameter */
    h ^= DatumGetUInt32(hash_any(
        (&raw const (*k).channel).cast::<c_uchar>(),
        strnlen(
            (&raw const (*k).channel).cast::<c_char>(),
            NAMEDATALEN as usize,
        ) as c_int,
    ));

    h
}

/* parameters for the global channel table */
static globalChannelTableDSHParams: dshash_parameters = dshash_parameters {
    key_size: size_of::<GlobalChannelKey>(),
    entry_size: size_of::<GlobalChannelEntry>(),
    compare_function: Some(dshash_memcmp),
    hash_function: Some(globalChannelTableHash),
    copy_function: Some(dshash_memcpy),
    tranche_id: LWTRANCHE_NOTIFY_CHANNEL_HASH as c_int,
};

/*
 * initGlobalChannelTable
 *		Lazy initialization of the global channel table.
 */
unsafe fn initGlobalChannelTable() {
    let oldcontext: MemoryContext;

    /* Quick exit if we already did this */
    if (*asyncQueueControl).globalChannelTableDSH != DSHASH_HANDLE_INVALID
        && !globalChannelTable.is_null()
    {
        return;
    }

    /* Otherwise, use a lock to ensure only one process creates the table */
    LWLockAcquire(NotifyQueueLock(), LW_EXCLUSIVE);

    /* Be sure any local memory allocated by DSA routines is persistent */
    oldcontext = MemoryContextSwitchTo(TopMemoryContext);

    if (*asyncQueueControl).globalChannelTableDSH == DSHASH_HANDLE_INVALID {
        /* Initialize dynamic shared hash table for global channels */
        globalChannelDSA = dsa_create(LWTRANCHE_NOTIFY_CHANNEL_HASH as c_int);
        dsa_pin(globalChannelDSA);
        dsa_pin_mapping(globalChannelDSA);
        globalChannelTable = dshash_create(
            globalChannelDSA,
            &raw const globalChannelTableDSHParams,
            null_mut(),
        );

        /* Store handles in shared memory for other backends to use */
        (*asyncQueueControl).globalChannelTableDSA = dsa_get_handle(globalChannelDSA);
        (*asyncQueueControl).globalChannelTableDSH =
            dshash_get_hash_table_handle(globalChannelTable);
    } else if globalChannelTable.is_null() {
        /* Attach to existing dynamic shared hash table */
        globalChannelDSA = dsa_attach((*asyncQueueControl).globalChannelTableDSA);
        dsa_pin_mapping(globalChannelDSA);
        globalChannelTable = dshash_attach(
            globalChannelDSA,
            &raw const globalChannelTableDSHParams,
            (*asyncQueueControl).globalChannelTableDSH,
            null_mut(),
        );
    }

    MemoryContextSwitchTo(oldcontext);
    LWLockRelease(NotifyQueueLock());
}

/*
 * initLocalChannelTable
 *		Lazy initialization of the local channel table.
 *		Once created, this table lasts for the life of the session.
 */
unsafe fn initLocalChannelTable() {
    let mut hash_ctl = MaybeUninit::<HASHCTL>::uninit();

    /* Quick exit if we already did this */
    if !localChannelTable.is_null() {
        return;
    }

    /* Initialize local hash table for this backend's listened channels */
    (*hash_ctl.as_mut_ptr()).keysize = NAMEDATALEN as Size;
    (*hash_ctl.as_mut_ptr()).entrysize = size_of::<ChannelName>();

    localChannelTable = hash_create(
        c"Local Listen Channels".as_ptr(),
        64,
        hash_ctl.as_ptr(),
        HASH_ELEM | HASH_STRINGS,
    );
}

/*
 * initPendingListenActions
 *		Lazy initialization of the pending listen actions hash table.
 *		This is allocated in CurTransactionContext during PreCommit_Notify,
 *		and destroyed at transaction end.
 */
unsafe fn initPendingListenActions() {
    let mut hash_ctl = MaybeUninit::<HASHCTL>::uninit();

    if !pendingListenActions.is_null() {
        return;
    }

    (*hash_ctl.as_mut_ptr()).keysize = NAMEDATALEN as Size;
    (*hash_ctl.as_mut_ptr()).entrysize = size_of::<PendingListenEntry>();
    (*hash_ctl.as_mut_ptr()).hcxt = CurTransactionContext;

    /* list_length's int is converted to hash_create's int64 parameter */
    pendingListenActions = hash_create(
        c"Pending Listen Actions".as_ptr(),
        list_length((*pendingActions).actions) as int64,
        hash_ctl.as_ptr(),
        HASH_ELEM | HASH_STRINGS | HASH_CONTEXT,
    );
}

/*
 * Register our shared memory needs
 */
unsafe extern "C" fn AsyncShmemRequest(_arg: *mut c_void) {
    let mut size: Size;

    /* MaxBackends is converted to Size, mul_size's parameter type */
    size = mul_size(MaxBackends as Size, size_of::<QueueBackendStatus>());
    size = add_size(size, offset_of!(AsyncQueueControl, backend));

    /* the Size is converted to the field's ssize_t */
    ShmemRequestStruct!(
        name: c"Async Queue Control".as_ptr(),
        size: size as isize,
        ptr: (&raw mut asyncQueueControl).cast::<*mut c_void>(),
    );

    SimpleLruRequest!(
        desc: &raw mut NotifySlruDesc,
        name: c"notify".as_ptr(),
        Dir: c"pg_notify".as_ptr(),

        /* long segment names are used in order to avoid wraparound */
        long_segment_names: true,

        nslots: notify_buffers,

        sync_handler: SYNC_HANDLER_NONE,
        PagePrecedes: Some(asyncQueuePagePrecedes),
        errdetail_for_io_error: Some(asyncQueueErrdetailForIoError),

        buffer_tranche_id: LWTRANCHE_NOTIFY_BUFFER as c_int,
        bank_tranche_id: LWTRANCHE_NOTIFY_SLRU as c_int,
    );
}

unsafe extern "C" fn AsyncShmemInit(_arg: *mut c_void) {
    SET_QUEUE_POS(QUEUE_HEAD(), 0, 0);
    SET_QUEUE_POS(QUEUE_TAIL(), 0, 0);
    *QUEUE_STOP_PAGE() = 0;
    *QUEUE_FIRST_LISTENER() = INVALID_PROC_NUMBER;
    (*asyncQueueControl).lastQueueFillWarn = 0;
    (*asyncQueueControl).globalChannelTableDSA = DSA_HANDLE_INVALID;
    (*asyncQueueControl).globalChannelTableDSH = DSHASH_HANDLE_INVALID;
    let mut i: c_int = 0;
    while i < MaxBackends {
        *QUEUE_BACKEND_PID(i) = InvalidPid;
        *QUEUE_BACKEND_DBOID(i) = InvalidOid;
        *QUEUE_NEXT_LISTENER(i) = INVALID_PROC_NUMBER;
        SET_QUEUE_POS(QUEUE_BACKEND_POS(i), 0, 0);
        *QUEUE_BACKEND_WAKEUP_PENDING(i) = false;
        *QUEUE_BACKEND_IS_ADVANCING(i) = false;
        i += 1;
    }

    /*
     * During start or reboot, clean out the pg_notify directory.
     */
    let _ = SlruScanDirectory(NotifyCtl(), Some(SlruScanDirCbDeleteAll), null_mut());
}

/*
 * pg_notify -
 *	  SQL function to send a notification event
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_notify(fcinfo: FunctionCallInfo) -> Datum {
    let channel: *const c_char;
    let payload: *const c_char;

    if PG_ARGISNULL(fcinfo, 0) {
        channel = c"".as_ptr();
    } else {
        channel = text_to_cstring(PG_GETARG_TEXT_PP(fcinfo, 0));
    }

    if PG_ARGISNULL(fcinfo, 1) {
        payload = c"".as_ptr();
    } else {
        payload = text_to_cstring(PG_GETARG_TEXT_PP(fcinfo, 1));
    }

    /* For NOTIFY as a statement, this is checked in ProcessUtility */
    PreventCommandDuringRecovery(c"NOTIFY".as_ptr());

    Async_Notify(channel, payload);

    /* PG_RETURN_VOID() */
    0 as Datum
}

/*
 * Async_Notify
 *
 *		This is executed by the SQL notify command.
 *
 *		Adds the message to the list of pending notifies.
 *		Actual notification happens during transaction commit.
 *		^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Async_Notify(channel: *const c_char, payload: *const c_char) {
    pg_func!(Async_Notify);
    let my_level: c_int = GetCurrentTransactionNestLevel();
    let channel_len: usize;
    let payload_len: usize;
    let n: *mut Notification;
    let oldcontext: MemoryContext;

    if IsParallelWorker() {
        elog!(ERROR, "cannot send notifications from a parallel worker");
    }

    if Trace_notify {
        elog!(DEBUG1, "Async_Notify(%s)", channel);
    }

    channel_len = if !channel.is_null() {
        strlen(channel)
    } else {
        0
    };
    payload_len = if !payload.is_null() {
        strlen(payload)
    } else {
        0
    };

    /* a channel name must be specified */
    if channel_len == 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("channel name cannot be empty")
        );
    }

    /* enforce length limits */
    /* each int constant is converted to size_t for the comparison */
    if channel_len >= NAMEDATALEN as usize {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("channel name too long")
        );
    }

    if payload_len >= NOTIFY_PAYLOAD_MAX_LENGTH as usize {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("payload string too long")
        );
    }

    /*
     * We must construct the Notification entry, even if we end up not using
     * it, in order to compare it cheaply to existing list entries.
     *
     * The notification list needs to live until end of transaction, so store
     * it in the transaction context.
     */
    oldcontext = MemoryContextSwitchTo(CurTransactionContext);

    n = palloc(offset_of!(Notification, data) + channel_len + payload_len + 2) as *mut Notification;
    /* the size_t lengths are converted to the uint16 fields */
    (*n).channel_len = channel_len as uint16;
    (*n).payload_len = payload_len as uint16;
    strcpy((&raw mut (*n).data).cast::<c_char>(), channel);
    if !payload.is_null() {
        strcpy(
            (&raw mut (*n).data).cast::<c_char>().add(channel_len + 1),
            payload,
        );
    } else {
        *(&raw mut (*n).data).cast::<c_char>().add(channel_len + 1) = b'\0' as c_char;
    }

    if pendingNotifies.is_null() || my_level > (*pendingNotifies).nestingLevel {
        let notifies: *mut NotificationList;

        /*
         * First notify event in current (sub)xact. Note that we allocate the
         * NotificationList in TopTransactionContext; the nestingLevel might
         * get changed later by AtSubCommit_Notify.
         */
        notifies = MemoryContextAlloc(TopTransactionContext, size_of::<NotificationList>())
            as *mut NotificationList;
        (*notifies).nestingLevel = my_level;
        (*notifies).events = list_make1(n);
        /* We certainly don't need a hashtable yet */
        (*notifies).hashtab = null_mut();
        /* We won't build uniqueChannelNames/Hash till later, either */
        (*notifies).uniqueChannelNames = NIL;
        (*notifies).uniqueChannelHash = null_mut();
        (*notifies).upper = pendingNotifies;
        pendingNotifies = notifies;
    } else {
        /* Now check for duplicates */
        if AsyncExistsPendingNotify(n) {
            /* It's a dup, so forget it */
            pfree(n.cast::<c_void>());
            MemoryContextSwitchTo(oldcontext);
            return;
        }

        /* Append more events to existing list */
        AddEventToPendingNotifies(n);
    }

    MemoryContextSwitchTo(oldcontext);
}

/*
 * queue_listen
 *		Common code for listen, unlisten, unlisten all commands.
 *
 *		Adds the request to the list of pending actions.
 *		Actual update of localChannelTable and globalChannelTable happens during
 *		PreCommit_Notify, with staged changes committed in AtCommit_Notify.
 */
unsafe fn queue_listen(action: ListenActionKind, channel: *const c_char) {
    let oldcontext: MemoryContext;
    let actrec: *mut ListenAction;
    let my_level: c_int = GetCurrentTransactionNestLevel();

    /*
     * Unlike Async_Notify, we don't try to collapse out duplicates here. We
     * keep the ordered list to preserve interactions like UNLISTEN ALL; the
     * final per-channel intent is computed during PreCommit_Notify.
     */
    oldcontext = MemoryContextSwitchTo(CurTransactionContext);

    /* space for terminating null is included in sizeof(ListenAction) */
    actrec = palloc(offset_of!(ListenAction, channel) + strlen(channel) + 1) as *mut ListenAction;
    (*actrec).action = action;
    strcpy((&raw mut (*actrec).channel).cast::<c_char>(), channel);

    if pendingActions.is_null() || my_level > (*pendingActions).nestingLevel {
        let actions: *mut ActionList;

        /*
         * First action in current sub(xact). Note that we allocate the
         * ActionList in TopTransactionContext; the nestingLevel might get
         * changed later by AtSubCommit_Notify.
         */
        actions =
            MemoryContextAlloc(TopTransactionContext, size_of::<ActionList>()) as *mut ActionList;
        (*actions).nestingLevel = my_level;
        (*actions).actions = list_make1(actrec);
        (*actions).upper = pendingActions;
        pendingActions = actions;
    } else {
        (*pendingActions).actions = lappend((*pendingActions).actions, actrec.cast::<c_void>());
    }

    MemoryContextSwitchTo(oldcontext);
}

/*
 * Async_Listen
 *
 *		This is executed by the SQL listen command.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Async_Listen(channel: *const c_char) {
    pg_func!(Async_Listen);
    if Trace_notify {
        elog!(DEBUG1, "Async_Listen(%s,%d)", channel, MyProcPid);
    }

    queue_listen(LISTEN_LISTEN, channel);
}

/*
 * Async_Unlisten
 *
 *		This is executed by the SQL unlisten command.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Async_Unlisten(channel: *const c_char) {
    pg_func!(Async_Unlisten);
    if Trace_notify {
        elog!(DEBUG1, "Async_Unlisten(%s,%d)", channel, MyProcPid);
    }

    /* If we couldn't possibly be listening, no need to queue anything */
    if pendingActions.is_null() && !unlistenExitRegistered {
        return;
    }

    queue_listen(LISTEN_UNLISTEN, channel);
}

/*
 * Async_UnlistenAll
 *
 *		This is invoked by UNLISTEN * command, and also at backend exit.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Async_UnlistenAll() {
    pg_func!(Async_UnlistenAll);
    if Trace_notify {
        elog!(DEBUG1, "Async_UnlistenAll(%d)", MyProcPid);
    }

    /* If we couldn't possibly be listening, no need to queue anything */
    if pendingActions.is_null() && !unlistenExitRegistered {
        return;
    }

    queue_listen(LISTEN_UNLISTEN_ALL, c"".as_ptr());
}

/*
 * SQL function: return a set of the channel names this backend is actively
 * listening to.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_listening_channels(fcinfo: FunctionCallInfo) -> Datum {
    let rsinfo: *mut ReturnSetInfo = (*fcinfo).resultinfo as *mut ReturnSetInfo;

    /* the int flag is converted to uint32, the parameter's type */
    InitMaterializedSRF(fcinfo, MAT_SRF_USE_EXPECTED_DESC as uint32);

    /*
     * Complete the hash scan in one call, since the caller might not fetch
     * all the rows and would otherwise leave the scan registered until
     * transaction end.
     */
    if !localChannelTable.is_null() {
        let mut status = MaybeUninit::<HASH_SEQ_STATUS>::uninit();
        let mut channelEntry: *mut ChannelName;

        hash_seq_init(status.as_mut_ptr(), localChannelTable);
        loop {
            channelEntry = hash_seq_search(status.as_mut_ptr()) as *mut ChannelName;
            if channelEntry.is_null() {
                break;
            }
            let mut values: [Datum; 1] = [0 as Datum; 1]; /* uninitialized in the C */
            let mut nulls: [bool; 1] = [false; 1]; /* uninitialized in the C */

            values[0] = CStringGetTextDatum((&raw const (*channelEntry).channel).cast::<c_char>());
            nulls[0] = false;
            tuplestore_putvalues(
                (*rsinfo).setResult,
                (*rsinfo).setDesc,
                values.as_ptr(),
                nulls.as_ptr(),
            );
        }
    }

    0 as Datum
}

/*
 * Async_UnlistenOnExit
 *
 * This is executed at backend exit if we have done any LISTENs in this
 * backend.  It might not be necessary anymore, if the user UNLISTENed
 * everything, but we don't try to detect that case.
 */
unsafe extern "C" fn Async_UnlistenOnExit(_code: c_int, _arg: Datum) {
    CleanupListenersOnExit();
    asyncQueueUnregister();
}

/*
 * AtPrepare_Notify
 *
 *		This is called at the prepare phase of a two-phase
 *		transaction.  Save the state for possible commit later.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AtPrepare_Notify() {
    pg_func!(AtPrepare_Notify);
    /* It's not allowed to have any pending LISTEN/UNLISTEN/NOTIFY actions */
    if !pendingActions.is_null() || !pendingNotifies.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("cannot PREPARE a transaction that has executed LISTEN, UNLISTEN, or NOTIFY")
        );
    }
}

/*
 * PreCommit_Notify
 *
 *		This is called at transaction commit, before actually committing to
 *		clog.
 *
 *		If there are pending LISTEN actions, make sure we are listed in the
 *		shared-memory listener array.  This must happen before commit to
 *		ensure we don't miss any notifies from transactions that commit
 *		just after ours.
 *
 *		If there are outbound notify requests in the pendingNotifies list,
 *		add them to the global queue.  We do that before commit so that
 *		we can still throw error if we run out of queue space.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PreCommit_Notify() {
    pg_func!(PreCommit_Notify);
    let mut p: *mut ListCell;

    if pendingActions.is_null() && pendingNotifies.is_null() {
        return; /* no relevant statements in this xact */
    }

    if Trace_notify {
        elog!(DEBUG1, "PreCommit_Notify");
    }

    /* Preflight for any pending listen/unlisten actions */
    initGlobalChannelTable();

    if !pendingActions.is_null() {
        /* Ensure we have a local channel table */
        initLocalChannelTable();
        /* Create pendingListenActions hash table for this transaction */
        initPendingListenActions();

        /* Stage all the actions this transaction wants to perform */
        foreach!(p, (*pendingActions).actions, {
            let actrec: *mut ListenAction = *lfirst(p) as *mut ListenAction;

            match (*actrec).action {
                LISTEN_LISTEN => {
                    BecomeRegisteredListener();
                    PrepareTableEntriesForListen((&raw const (*actrec).channel).cast::<c_char>());
                }
                LISTEN_UNLISTEN => {
                    PrepareTableEntriesForUnlisten((&raw const (*actrec).channel).cast::<c_char>());
                }
                LISTEN_UNLISTEN_ALL => {
                    PrepareTableEntriesForUnlistenAll();
                }
                _ => {}
            }
        });
    }

    /* Queue any pending notifies (must happen after the above) */
    if !pendingNotifies.is_null() {
        let mut nextNotify: *mut ListCell;
        let mut firstIteration: bool = true;

        /*
         * Build list of unique channel names being notified for use by
         * SignalBackends().
         *
         * If uniqueChannelHash is available, use it to efficiently get the
         * unique channels.  Otherwise, fall back to the O(N^2) approach.
         */
        (*pendingNotifies).uniqueChannelNames = NIL;
        if !(*pendingNotifies).uniqueChannelHash.is_null() {
            let mut status = MaybeUninit::<HASH_SEQ_STATUS>::uninit();
            let mut channelEntry: *mut ChannelName;

            hash_seq_init(status.as_mut_ptr(), (*pendingNotifies).uniqueChannelHash);
            loop {
                channelEntry = hash_seq_search(status.as_mut_ptr()) as *mut ChannelName;
                if channelEntry.is_null() {
                    break;
                }
                (*pendingNotifies).uniqueChannelNames = lappend(
                    (*pendingNotifies).uniqueChannelNames,
                    (&raw mut (*channelEntry).channel).cast::<c_void>(),
                );
            }
        } else {
            /* O(N^2) approach is better for small number of notifications */
            foreach_ptr!(Notification, n, n__state, (*pendingNotifies).events, {
                let channel: *mut c_char = (&raw mut (*n).data).cast::<c_char>();
                let mut found: bool = false;

                /* Name present in list? */
                foreach_ptr!(
                    c_char,
                    oldchan,
                    oldchan__state,
                    (*pendingNotifies).uniqueChannelNames,
                    {
                        if strcmp(oldchan, channel) == 0 {
                            found = true;
                            break;
                        }
                    }
                );
                /* Add if not already in list */
                if !found {
                    (*pendingNotifies).uniqueChannelNames = lappend(
                        (*pendingNotifies).uniqueChannelNames,
                        channel.cast::<c_void>(),
                    );
                }
            });
        }

        /* Preallocate workspace that will be needed by SignalBackends() */
        /* MaxBackends is converted to size_t for the multiplication */
        if signalPids.is_null() {
            signalPids = MemoryContextAlloc(
                TopMemoryContext,
                (MaxBackends as Size).wrapping_mul(size_of::<int32>()),
            ) as *mut int32;
        }

        if signalProcnos.is_null() {
            signalProcnos = MemoryContextAlloc(
                TopMemoryContext,
                (MaxBackends as Size).wrapping_mul(size_of::<ProcNumber>()),
            ) as *mut ProcNumber;
        }

        /*
         * Make sure that we have an XID assigned to the current transaction.
         * GetCurrentTransactionId is cheap if we already have an XID, but not
         * so cheap if we don't, and we'd prefer not to do that work while
         * holding NotifyQueueLock.
         */
        let _ = GetCurrentTransactionId();

        /*
         * Serialize writers by acquiring a special lock that we hold till
         * after commit.  This ensures that queue entries appear in commit
         * order, and in particular that there are never uncommitted queue
         * entries ahead of committed ones, so an uncommitted transaction
         * can't block delivery of deliverable notifications.
         *
         * We use a heavyweight lock so that it'll automatically be released
         * after either commit or abort.  This also allows deadlocks to be
         * detected, though really a deadlock shouldn't be possible here.
         *
         * The lock is on "database 0", which is pretty ugly but it doesn't
         * seem worth inventing a special locktag category just for this.
         * (Historical note: before PG 9.0, a similar lock on "database 0" was
         * used by the flatfiles mechanism.)
         */
        LockSharedObject(
            DatabaseRelationId as Oid,
            InvalidOid,
            0,
            AccessExclusiveLock,
        );

        /*
         * For the direct advancement optimization in SignalBackends(), we
         * need to ensure that no other backend can insert queue entries
         * between queueHeadBeforeWrite and queueHeadAfterWrite.  The
         * heavyweight lock above provides this guarantee, since it serializes
         * all writers.
         *
         * Note: if the heavyweight lock were ever removed for scalability
         * reasons, we could achieve the same guarantee by holding
         * NotifyQueueLock in EXCLUSIVE mode across all our insertions, rather
         * than releasing and reacquiring it for each page as we do below.
         */

        /* Initialize values to a safe default in case list is empty */
        SET_QUEUE_POS(&raw mut queueHeadBeforeWrite, 0, 0);
        SET_QUEUE_POS(&raw mut queueHeadAfterWrite, 0, 0);

        /* Now push the notifications into the queue */
        nextNotify = list_head((*pendingNotifies).events);
        while !nextNotify.is_null() {
            /*
             * Add the pending notifications to the queue.  We acquire and
             * release NotifyQueueLock once per page, which might be overkill
             * but it does allow readers to get in while we're doing this.
             *
             * A full queue is very uncommon and should really not happen,
             * given that we have so much space available in the SLRU pages.
             * Nevertheless we need to deal with this possibility. Note that
             * when we get here we are in the process of committing our
             * transaction, but we have not yet committed to clog, so at this
             * point in time we can still roll the transaction back.
             */
            LWLockAcquire(NotifyQueueLock(), LW_EXCLUSIVE);
            if firstIteration {
                queueHeadBeforeWrite = *QUEUE_HEAD();
                firstIteration = false;
            }
            asyncQueueFillWarning();
            if asyncQueueIsFull() {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
                    errmsg!("too many notifications in the NOTIFY queue")
                );
            }
            nextNotify = asyncQueueAddEntries(nextNotify);
            queueHeadAfterWrite = *QUEUE_HEAD();
            LWLockRelease(NotifyQueueLock());
        }

        /* Note that we don't clear pendingNotifies; AtCommit_Notify will. */
    }
}

/*
 * AtCommit_Notify
 *
 *		This is called at transaction commit, after committing to clog.
 *
 *		Apply pending listen/unlisten changes and clear transaction-local state.
 *
 *		If we issued any notifications in the transaction, send signals to
 *		listening backends (possibly including ourselves) to process them.
 *		Also, if we filled enough queue pages with new notifies, try to
 *		advance the queue tail pointer.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AtCommit_Notify() {
    pg_func!(AtCommit_Notify);
    /*
     * Allow transactions that have not executed LISTEN/UNLISTEN/NOTIFY to
     * return as soon as possible
     */
    if pendingActions.is_null() && pendingNotifies.is_null() {
        return;
    }

    if Trace_notify {
        elog!(DEBUG1, "AtCommit_Notify");
    }

    /* Apply staged listen/unlisten changes */
    ApplyPendingListenActions(true);

    /* If no longer listening to anything, get out of listener array */
    if amRegisteredListener && LocalChannelTableIsEmpty() {
        asyncQueueUnregister();
    }

    /*
     * Send signals to listening backends.  We need do this only if there are
     * pending notifies, which were previously added to the shared queue by
     * PreCommit_Notify().
     */
    if !pendingNotifies.is_null() {
        SignalBackends();
    }

    /*
     * If it's time to try to advance the global tail pointer, do that.
     *
     * (It might seem odd to do this in the sender, when more than likely the
     * listeners won't yet have read the messages we just sent.  However,
     * there's less contention if only the sender does it, and there is little
     * need for urgency in advancing the global tail.  So this typically will
     * be clearing out messages that were sent some time ago.)
     */
    if tryAdvanceTail {
        tryAdvanceTail = false;
        asyncQueueAdvanceTail();
    }

    /* And clean up */
    ClearPendingActionsAndNotifies();
}

/*
 * BecomeRegisteredListener --- subroutine for PreCommit_Notify
 *
 * This function must make sure we are ready to catch any incoming messages.
 */
unsafe fn BecomeRegisteredListener() {
    pg_func!(BecomeRegisteredListener);
    let head: QueuePosition;
    let mut max: QueuePosition;
    let mut prevListener: ProcNumber;

    /*
     * Nothing to do if we are already listening to something, nor if we
     * already ran this routine in this transaction.
     */
    if amRegisteredListener {
        return;
    }

    if Trace_notify {
        elog!(DEBUG1, "BecomeRegisteredListener(%d)", MyProcPid);
    }

    /*
     * Before registering, make sure we will unlisten before dying. (Note:
     * this action does not get undone if we abort later.)
     */
    if !unlistenExitRegistered {
        before_shmem_exit(Some(Async_UnlistenOnExit), 0 as Datum);
        unlistenExitRegistered = true;
    }

    /*
     * This is our first LISTEN, so establish our pointer.
     *
     * We set our pointer to the global tail pointer and then move it forward
     * over already-committed notifications.  This ensures we cannot miss any
     * not-yet-committed notifications.  We might get a few more but that
     * doesn't hurt.
     *
     * In some scenarios there might be a lot of committed notifications that
     * have not yet been pruned away (because some backend is being lazy about
     * reading them).  To reduce our startup time, we can look at other
     * backends and adopt the maximum "pos" pointer of any backend that's in
     * our database; any notifications it's already advanced over are surely
     * committed and need not be re-examined by us.  (We must consider only
     * backends connected to our DB, because others will not have bothered to
     * check committed-ness of notifications in our DB.)
     *
     * We need exclusive lock here so we can look at other backends' entries
     * and manipulate the list links.
     */
    LWLockAcquire(NotifyQueueLock(), LW_EXCLUSIVE);
    head = *QUEUE_HEAD();
    max = *QUEUE_TAIL();
    prevListener = INVALID_PROC_NUMBER;
    let mut i: ProcNumber = *QUEUE_FIRST_LISTENER();
    while i != INVALID_PROC_NUMBER {
        if *QUEUE_BACKEND_DBOID(i) == MyDatabaseId {
            max = QUEUE_POS_MAX(max, *QUEUE_BACKEND_POS(i));
        }
        /* Also find last listening backend before this one */
        if i < MyProcNumber {
            prevListener = i;
        }
        i = *QUEUE_NEXT_LISTENER(i);
    }
    *QUEUE_BACKEND_POS(MyProcNumber) = max;
    *QUEUE_BACKEND_PID(MyProcNumber) = MyProcPid;
    *QUEUE_BACKEND_DBOID(MyProcNumber) = MyDatabaseId;
    *QUEUE_BACKEND_WAKEUP_PENDING(MyProcNumber) = false;
    *QUEUE_BACKEND_IS_ADVANCING(MyProcNumber) = false;
    /* Insert backend into list of listeners at correct position */
    if prevListener != INVALID_PROC_NUMBER {
        *QUEUE_NEXT_LISTENER(MyProcNumber) = *QUEUE_NEXT_LISTENER(prevListener);
        *QUEUE_NEXT_LISTENER(prevListener) = MyProcNumber;
    } else {
        *QUEUE_NEXT_LISTENER(MyProcNumber) = *QUEUE_FIRST_LISTENER();
        *QUEUE_FIRST_LISTENER() = MyProcNumber;
    }
    LWLockRelease(NotifyQueueLock());

    /* Now we are listed in the global array, so remember we're listening */
    amRegisteredListener = true;

    /*
     * Try to move our pointer forward as far as possible.  This will skip
     * over already-committed notifications, which we want to do because they
     * might be quite stale.  Note that we are not yet listening on anything,
     * so we won't deliver such notifications to our frontend.  Also, although
     * our transaction might have executed NOTIFY, those message(s) aren't
     * queued yet so we won't skip them here.
     */
    if !QUEUE_POS_EQUAL(max, head) {
        asyncQueueReadAllNotifications();
    }
}

/*
 * PrepareTableEntriesForListen --- subroutine for PreCommit_Notify
 *
 * Prepare a LISTEN by recording it in pendingListenActions, pre-allocating
 * an entry in localChannelTable, and pre-allocating an entry in the shared
 * globalChannelTable with removeOnAbort set.  AtCommit_Notify will clear
 * removeOnAbort; abort processing will remove entries still marked so.
 */
unsafe fn PrepareTableEntriesForListen(channel: *const c_char) {
    let mut key = MaybeUninit::<GlobalChannelKey>::uninit();
    let entry: *mut GlobalChannelEntry;
    let mut found: bool = false; /* set by dshash_find_or_insert */
    let mut listeners: *mut ListenerEntry;
    let pending: *mut PendingListenEntry;

    /*
     * Record in local pending hash that we want to LISTEN, overwriting any
     * earlier attempt to UNLISTEN.
     */
    pending = hash_search(
        pendingListenActions,
        channel.cast::<c_void>(),
        HASH_ENTER,
        null_mut(),
    ) as *mut PendingListenEntry;
    (*pending).action = PENDING_LISTEN;

    /*
     * Ensure that there is an entry for the channel in localChannelTable.
     * (Should this fail, we can just roll back.)  If the transaction fails
     * after this point, we will remove the entry if appropriate during
     * ApplyPendingListenActions.  Note that this entry allows IsListeningOn()
     * to return TRUE; we assume nothing is going to consult that before
     * AtCommit_Notify/AtAbort_Notify.  However, if later actions attempt to
     * UNLISTEN this channel or UNLISTEN *, we need to have the local entry
     * present to ensure they do the right things; see
     * PrepareTableEntriesForUnlisten and PrepareTableEntriesForUnlistenAll.
     */
    let _ = hash_search(
        localChannelTable,
        channel.cast::<c_void>(),
        HASH_ENTER,
        null_mut(),
    );

    /* Pre-allocate entry in shared globalChannelTable */
    GlobalChannelKeyInit(key.as_mut_ptr(), MyDatabaseId, channel);
    entry = dshash_find_or_insert(
        globalChannelTable,
        key.as_ptr().cast::<c_void>(),
        &raw mut found,
    ) as *mut GlobalChannelEntry;

    if !found {
        /* New channel entry, so initialize it to a safe state */
        (*entry).listenersArray = InvalidDsaPointer;
        (*entry).numListeners = 0;
        (*entry).allocatedListeners = 0;
    }

    /*
     * Create listenersArray if entry doesn't have one.  It's tempting to fold
     * this into the !found case, but this coding allows us to cope in case
     * dsa_allocate() failed in an earlier attempt.
     */
    if !DsaPointerIsValid((*entry).listenersArray) {
        /* the int constant is converted to size_t for the multiplication */
        (*entry).listenersArray = dsa_allocate(
            globalChannelDSA,
            size_of::<ListenerEntry>() * INITIAL_LISTENERS_ARRAY_SIZE as usize,
        );
        (*entry).allocatedListeners = INITIAL_LISTENERS_ARRAY_SIZE;
    }

    listeners = dsa_get_address(globalChannelDSA, (*entry).listenersArray) as *mut ListenerEntry;

    /*
     * Check if we already have a ListenerEntry (possibly from earlier in this
     * transaction)
     */
    let mut i: c_int = 0;
    while i < (*entry).numListeners {
        if (*listeners.offset(i as isize)).procNo == MyProcNumber {
            /* Already have an entry; leave removeOnAbort as-is */
            dshash_release_lock(globalChannelTable, entry.cast::<c_void>());
            return;
        }
        i += 1;
    }

    /* Need to add a new entry; grow array if necessary */
    if (*entry).numListeners >= (*entry).allocatedListeners {
        let new_size: c_int = (*entry).allocatedListeners.wrapping_mul(2);
        let old_array: dsa_pointer = (*entry).listenersArray;
        /* new_size is converted to size_t for the multiplication */
        let new_array: dsa_pointer = dsa_allocate(
            globalChannelDSA,
            size_of::<ListenerEntry>().wrapping_mul(new_size as usize),
        );
        let new_listeners: *mut ListenerEntry =
            dsa_get_address(globalChannelDSA, new_array) as *mut ListenerEntry;

        memcpy(
            new_listeners.cast::<c_void>(),
            listeners.cast::<c_void>(),
            size_of::<ListenerEntry>().wrapping_mul((*entry).numListeners as usize),
        );
        (*entry).listenersArray = new_array;
        (*entry).allocatedListeners = new_size;
        dsa_free(globalChannelDSA, old_array);
        listeners = new_listeners;
    }

    (*listeners.offset((*entry).numListeners as isize)).procNo = MyProcNumber;
    (*listeners.offset((*entry).numListeners as isize)).removeOnAbort = true;
    (*entry).numListeners += 1;

    dshash_release_lock(globalChannelTable, entry.cast::<c_void>());
}

/*
 * PrepareTableEntriesForUnlisten --- subroutine for PreCommit_Notify
 *
 * Prepare an UNLISTEN by recording it in pendingListenActions, but only if
 * we're currently listening (committed or staged).  We don't touch
 * globalChannelTable yet - the listener keeps receiving signals until
 * commit, when the entry is removed.
 */
unsafe fn PrepareTableEntriesForUnlisten(channel: *const c_char) {
    let pending: *mut PendingListenEntry;

    /*
     * If the channel name is not in localChannelTable, then we are neither
     * listening on it nor preparing to listen on it, so we don't need to
     * record an UNLISTEN action.
     */
    Assert!(!localChannelTable.is_null());
    if hash_search(
        localChannelTable,
        channel.cast::<c_void>(),
        HASH_FIND,
        null_mut(),
    )
    .is_null()
    {
        return;
    }

    /*
     * Record in local pending hash that we want to UNLISTEN, overwriting any
     * earlier attempt to LISTEN.  Don't touch localChannelTable or
     * globalChannelTable yet - we keep receiving signals until commit.
     */
    pending = hash_search(
        pendingListenActions,
        channel.cast::<c_void>(),
        HASH_ENTER,
        null_mut(),
    ) as *mut PendingListenEntry;
    (*pending).action = PENDING_UNLISTEN;
}

/*
 * PrepareTableEntriesForUnlistenAll --- subroutine for PreCommit_Notify
 *
 * Prepare UNLISTEN * by recording an UNLISTEN for all listened or
 * about-to-be-listened channels in pendingListenActions.
 */
unsafe fn PrepareTableEntriesForUnlistenAll() {
    let mut seq = MaybeUninit::<HASH_SEQ_STATUS>::uninit();
    let mut channelEntry: *mut ChannelName;
    let mut pending: *mut PendingListenEntry;

    /*
     * Scan localChannelTable, which will have the names of all channels that
     * we are listening on or have prepared to listen on.  Record an UNLISTEN
     * action for each one, overwriting any earlier attempt to LISTEN.
     */
    hash_seq_init(seq.as_mut_ptr(), localChannelTable);
    loop {
        channelEntry = hash_seq_search(seq.as_mut_ptr()) as *mut ChannelName;
        if channelEntry.is_null() {
            break;
        }
        pending = hash_search(
            pendingListenActions,
            (&raw const (*channelEntry).channel).cast::<c_void>(),
            HASH_ENTER,
            null_mut(),
        ) as *mut PendingListenEntry;
        (*pending).action = PENDING_UNLISTEN;
    }
}

/*
 * RemoveListenerFromChannel --- remove idx'th listener from global channel entry
 *
 * Decrements numListeners, compacts the array, and frees the entry if empty.
 * Sets *entry_ptr to NULL if the entry was deleted.
 *
 * We could get the listeners pointer from the entry, but all callers
 * already have it at hand.
 */
unsafe fn RemoveListenerFromChannel(
    entry_ptr: *mut *mut GlobalChannelEntry,
    listeners: *mut ListenerEntry,
    idx: c_int,
) {
    let entry: *mut GlobalChannelEntry = *entry_ptr;

    (*entry).numListeners -= 1;
    if idx < (*entry).numListeners {
        /* the int difference is converted to size_t for the multiplication */
        memmove(
            listeners.offset(idx as isize).cast::<c_void>(),
            listeners.offset((idx + 1) as isize).cast::<c_void>(),
            size_of::<ListenerEntry>() * ((*entry).numListeners - idx) as usize,
        );
    }

    if (*entry).numListeners == 0 {
        dsa_free(globalChannelDSA, (*entry).listenersArray);
        dshash_delete_entry(globalChannelTable, entry.cast::<c_void>());
        /* tells caller not to release the entry's lock: */
        *entry_ptr = null_mut();
    }
}

/*
 * ApplyPendingListenActions
 *
 * Apply, or revert, staged listen/unlisten changes to the local and global
 * hash tables.
 */
unsafe fn ApplyPendingListenActions(isCommit: bool) {
    pg_func!(ApplyPendingListenActions);
    let mut seq = MaybeUninit::<HASH_SEQ_STATUS>::uninit();
    let mut pending: *mut PendingListenEntry;

    /* Quick exit if nothing to do */
    if pendingListenActions.is_null() {
        return;
    }

    /* We made a globalChannelTable before building pendingListenActions */
    if globalChannelTable.is_null() {
        elog!(PANIC, "global channel table missing post-commit/abort");
    }

    /* For each staged action ... */
    hash_seq_init(seq.as_mut_ptr(), pendingListenActions);
    loop {
        pending = hash_seq_search(seq.as_mut_ptr()) as *mut PendingListenEntry;
        if pending.is_null() {
            break;
        }
        let mut key = MaybeUninit::<GlobalChannelKey>::uninit();
        let mut entry: *mut GlobalChannelEntry;
        let mut removeLocal: bool = true;
        let mut foundListener: bool = false;

        /*
         * Find the global entry for this channel.  If isCommit, it had better
         * exist (it was created in PreCommit).  In an abort, it might not
         * exist, in which case we are not listening and should discard any
         * local entry that PreCommit may have managed to create.
         */
        GlobalChannelKeyInit(
            key.as_mut_ptr(),
            MyDatabaseId,
            (&raw const (*pending).channel).cast::<c_char>(),
        );
        entry = dshash_find(globalChannelTable, key.as_ptr().cast::<c_void>(), true)
            as *mut GlobalChannelEntry;
        if !entry.is_null() {
            /* Scan entry to find the ListenerEntry for this backend */
            let listeners: *mut ListenerEntry;

            listeners =
                dsa_get_address(globalChannelDSA, (*entry).listenersArray) as *mut ListenerEntry;

            let mut i: c_int = 0;
            while i < (*entry).numListeners {
                if (*listeners.offset(i as isize)).procNo != MyProcNumber {
                    i += 1;
                    continue;
                }
                foundListener = true;
                if isCommit {
                    if (*pending).action == PENDING_LISTEN {
                        /*
                         * LISTEN being committed: entry is now permanent.
                         * localChannelTable entry was created during
                         * PreCommit and should be kept.
                         */
                        (*listeners.offset(i as isize)).removeOnAbort = false;
                        removeLocal = false;
                    } else {
                        /*
                         * UNLISTEN being committed: remove pre-allocated
                         * entries from both tables.
                         */
                        RemoveListenerFromChannel(&raw mut entry, listeners, i);
                    }
                } else {
                    /*
                     * Note: this part is reachable only if the transaction
                     * aborts after PreCommit_Notify() has made some
                     * pendingListenActions entries, so it's pretty hard to
                     * test.
                     */
                    if (*listeners.offset(i as isize)).removeOnAbort {
                        /*
                         * Staged LISTEN (or LISTEN+UNLISTEN) being aborted,
                         * so remove pre-allocated entries from both tables.
                         */
                        RemoveListenerFromChannel(&raw mut entry, listeners, i);
                    } else {
                        /*
                         * Entry predates this transaction, so keep the
                         * localChannelTable entry.
                         */
                        removeLocal = false;
                    }
                }
                break; /* there shouldn't be another match */
            }

            /* We might have already released the entry by removing it */
            if !entry.is_null() {
                dshash_release_lock(globalChannelTable, entry.cast::<c_void>());
            }
        }

        /*
         * If we're committing a LISTEN action, we should have found a
         * matching ListenerEntry, but otherwise it's okay if we didn't.
         */
        if isCommit && (*pending).action == PENDING_LISTEN && !foundListener {
            elog!(
                PANIC,
                "could not find listener entry for channel \"%s\" backend %d",
                (&raw const (*pending).channel).cast::<c_char>(),
                MyProcNumber
            );
        }

        /*
         * If we did not find a globalChannelTable entry for our backend, or
         * if we are unlistening, remove any localChannelTable entry that may
         * exist.  (Note in particular that this cleans up if we created a
         * localChannelTable entry and then failed while trying to create a
         * globalChannelTable entry.)
         */
        if removeLocal && !localChannelTable.is_null() {
            let _ = hash_search(
                localChannelTable,
                (&raw const (*pending).channel).cast::<c_void>(),
                HASH_REMOVE,
                null_mut(),
            );
        }
    }
}

/*
 * CleanupListenersOnExit --- called from Async_UnlistenOnExit
 *
 *		Remove this backend from all channels in the shared global table.
 */
unsafe fn CleanupListenersOnExit() {
    pg_func!(CleanupListenersOnExit);
    let mut status = MaybeUninit::<dshash_seq_status>::uninit();
    let mut entry: *mut GlobalChannelEntry;

    if Trace_notify {
        elog!(DEBUG1, "CleanupListenersOnExit(%d)", MyProcPid);
    }

    /* Clear our local cache (not really necessary, but be consistent) */
    if !localChannelTable.is_null() {
        hash_destroy(localChannelTable);
        localChannelTable = null_mut();
    }

    /* Now remove our entries from the shared globalChannelTable */
    if globalChannelTable.is_null() {
        return;
    }

    dshash_seq_init(status.as_mut_ptr(), globalChannelTable, true);
    loop {
        entry = dshash_seq_next(status.as_mut_ptr()) as *mut GlobalChannelEntry;
        if entry.is_null() {
            break;
        }
        let listeners: *mut ListenerEntry;

        if (*entry).key.dboid != MyDatabaseId {
            continue; /* not relevant */
        }

        listeners =
            dsa_get_address(globalChannelDSA, (*entry).listenersArray) as *mut ListenerEntry;

        let mut i: c_int = 0;
        while i < (*entry).numListeners {
            if (*listeners.offset(i as isize)).procNo == MyProcNumber {
                (*entry).numListeners -= 1;
                if i < (*entry).numListeners {
                    /* the int difference is converted to size_t for the multiplication */
                    memmove(
                        listeners.offset(i as isize).cast::<c_void>(),
                        listeners.offset((i + 1) as isize).cast::<c_void>(),
                        size_of::<ListenerEntry>() * ((*entry).numListeners - i) as usize,
                    );
                }

                if (*entry).numListeners == 0 {
                    dsa_free(globalChannelDSA, (*entry).listenersArray);
                    dshash_delete_current(status.as_mut_ptr());
                }
                break;
            }
            i += 1;
        }
    }
    dshash_seq_term(status.as_mut_ptr());
}

/*
 * Test whether we are actively listening on the given channel name.
 *
 * Note: this function is executed for every notification found in the queue.
 */
unsafe fn IsListeningOn(channel: *const c_char) -> bool {
    if localChannelTable.is_null() {
        return false;
    }

    !hash_search(
        localChannelTable,
        channel.cast::<c_void>(),
        HASH_FIND,
        null_mut(),
    )
    .is_null()
}

/*
 * Remove our entry from the listeners array when we are no longer listening
 * on any channel.  NB: must not fail if we're already not listening.
 */
unsafe fn asyncQueueUnregister() {
    Assert!(LocalChannelTableIsEmpty()); /* else caller error */

    if !amRegisteredListener {
        /* nothing to do */
        return;
    }

    /*
     * Need exclusive lock here to manipulate list links.
     */
    LWLockAcquire(NotifyQueueLock(), LW_EXCLUSIVE);
    /* Mark our entry as invalid */
    *QUEUE_BACKEND_PID(MyProcNumber) = InvalidPid;
    *QUEUE_BACKEND_DBOID(MyProcNumber) = InvalidOid;
    *QUEUE_BACKEND_WAKEUP_PENDING(MyProcNumber) = false;
    *QUEUE_BACKEND_IS_ADVANCING(MyProcNumber) = false;
    /* and remove it from the list */
    if *QUEUE_FIRST_LISTENER() == MyProcNumber {
        *QUEUE_FIRST_LISTENER() = *QUEUE_NEXT_LISTENER(MyProcNumber);
    } else {
        let mut i: ProcNumber = *QUEUE_FIRST_LISTENER();
        while i != INVALID_PROC_NUMBER {
            if *QUEUE_NEXT_LISTENER(i) == MyProcNumber {
                *QUEUE_NEXT_LISTENER(i) = *QUEUE_NEXT_LISTENER(MyProcNumber);
                break;
            }
            i = *QUEUE_NEXT_LISTENER(i);
        }
    }
    *QUEUE_NEXT_LISTENER(MyProcNumber) = INVALID_PROC_NUMBER;
    LWLockRelease(NotifyQueueLock());

    /* mark ourselves as no longer listed in the global array */
    amRegisteredListener = false;
}

/*
 * Test whether there is room to insert more notification messages.
 *
 * Caller must hold at least shared NotifyQueueLock.
 */
unsafe fn asyncQueueIsFull() -> bool {
    let headPage: int64 = QUEUE_POS_PAGE(*QUEUE_HEAD());
    let tailPage: int64 = QUEUE_POS_PAGE(*QUEUE_TAIL());
    let occupied: int64 = headPage.wrapping_sub(tailPage);

    /* max_notify_queue_pages is converted to int64 for the comparison */
    occupied >= max_notify_queue_pages as int64
}

/*
 * Advance the QueuePosition to the next entry, assuming that the current
 * entry is of length entryLength.  If we jump to a new page the function
 * returns true, else false.
 *
 * The C's parameter is "volatile QueuePosition *": its reads and writes
 * through it are read_volatile and write_volatile here.
 */
unsafe fn asyncQueueAdvance(position: *mut QueuePosition, entryLength: c_int) -> bool {
    /* QUEUE_POS_PAGE(*position) */
    let mut pageno: int64 = read_volatile(&raw const (*position).page);
    /* QUEUE_POS_OFFSET(*position) */
    let mut offset: c_int = read_volatile(&raw const (*position).offset);
    let mut pageJump: bool = false;

    /*
     * Move to the next writing position: First jump over what we have just
     * written or read.
     */
    offset = offset.wrapping_add(entryLength);
    Assert!(offset <= QUEUE_PAGESIZE);

    /*
     * In a second step check if another entry can possibly be written to the
     * page. If so, stay here, we have reached the next position. If not, then
     * we need to move on to the next page.
     */
    /* offset and QUEUE_PAGESIZE are converted to uintptr_t, QUEUEALIGN's type */
    if (offset as usize).wrapping_add(QUEUEALIGN(AsyncQueueEntryEmptySize))
        > QUEUE_PAGESIZE as usize
    {
        pageno = pageno.wrapping_add(1);
        offset = 0;
        pageJump = true;
    }

    /* SET_QUEUE_POS(*position, pageno, offset), through the volatile pointer */
    write_volatile(&raw mut (*position).page, pageno);
    write_volatile(&raw mut (*position).offset, offset);
    pageJump
}

/*
 * Fill the AsyncQueueEntry at *qe with an outbound notification message.
 */
unsafe fn asyncQueueNotificationToEntry(n: *mut Notification, qe: *mut AsyncQueueEntry) {
    let channellen: usize = (*n).channel_len as usize;
    let payloadlen: usize = (*n).payload_len as usize;
    let mut entryLength: c_int;

    Assert!(channellen < NAMEDATALEN as usize);
    Assert!(payloadlen < NOTIFY_PAYLOAD_MAX_LENGTH as usize);

    /* The terminators are already included in AsyncQueueEntryEmptySize */
    /* the size_t sum is converted to int on assignment */
    entryLength = (AsyncQueueEntryEmptySize + payloadlen + channellen) as c_int;
    /* QUEUEALIGN converts the int to uintptr_t; the result back to int */
    entryLength = QUEUEALIGN(entryLength as usize) as c_int;
    (*qe).length = entryLength;
    (*qe).dboid = MyDatabaseId;
    (*qe).xid = GetCurrentTransactionId();
    (*qe).srcPid = MyProcPid;
    memcpy(
        (&raw mut (*qe).data).cast::<c_void>(),
        (&raw const (*n).data).cast::<c_void>(),
        channellen + payloadlen + 2,
    );
}

/*
 * Add pending notifications to the queue.
 *
 * We go page by page here, i.e. we stop once we have to go to a new page but
 * we will be called again and then fill that next page. If an entry does not
 * fit into the current page, we write a dummy entry with an InvalidOid as the
 * database OID in order to fill the page. So every page is always used up to
 * the last byte which simplifies reading the page later.
 *
 * We are passed the list cell (in pendingNotifies->events) containing the next
 * notification to write and return the first still-unwritten cell back.
 * Eventually we will return NULL indicating all is done.
 *
 * We are holding NotifyQueueLock already from the caller and grab
 * page specific SLRU bank lock locally in this function.
 */
unsafe fn asyncQueueAddEntries(mut nextNotify: *mut ListCell) -> *mut ListCell {
    let mut qe: AsyncQueueEntry = zeroed(); /* uninitialized in the C */
    let mut queue_head: QueuePosition;
    let mut pageno: int64;
    let mut offset: c_int;
    let mut slotno: c_int;
    let mut prevlock: *mut LWLock;

    /*
     * We work with a local copy of QUEUE_HEAD, which we write back to shared
     * memory upon exiting.  The reason for this is that if we have to advance
     * to a new page, SimpleLruZeroPage might fail (out of disk space, for
     * instance), and we must not advance QUEUE_HEAD if it does.  (Otherwise,
     * subsequent insertions would try to put entries into a page that slru.c
     * thinks doesn't exist yet.)  So, use a local position variable.  Note
     * that if we do fail, any already-inserted queue entries are forgotten;
     * this is okay, since they'd be useless anyway after our transaction
     * rolls back.
     */
    queue_head = *QUEUE_HEAD();

    /*
     * If this is the first write since the postmaster started, we need to
     * initialize the first page of the async SLRU.  Otherwise, the current
     * page should be initialized already, so just fetch it.
     */
    pageno = QUEUE_POS_PAGE(queue_head);
    prevlock = SimpleLruGetBankLock(NotifyCtl(), pageno);

    /* We hold both NotifyQueueLock and SLRU bank lock during this operation */
    LWLockAcquire(prevlock, LW_EXCLUSIVE);

    if QUEUE_POS_IS_ZERO(queue_head) {
        slotno = SimpleLruZeroPage(NotifyCtl(), pageno);
    } else {
        slotno = SimpleLruReadPage(
            NotifyCtl(),
            pageno,
            true,
            (&raw const queue_head).cast::<c_void>(),
        );
    }

    /* Note we mark the page dirty before writing in it */
    *(*(*NotifyCtl()).shared).page_dirty.offset(slotno as isize) = true;

    while !nextNotify.is_null() {
        let n: *mut Notification = *lfirst(nextNotify) as *mut Notification;

        /* Construct a valid queue entry in local variable qe */
        asyncQueueNotificationToEntry(n, &raw mut qe);

        offset = QUEUE_POS_OFFSET(queue_head);

        /* Check whether the entry really fits on the current page */
        if offset.wrapping_add(qe.length) <= QUEUE_PAGESIZE {
            /* OK, so advance nextNotify past this item */
            nextNotify = lnext((*pendingNotifies).events, nextNotify);
        } else {
            /*
             * Write a dummy entry to fill up the page. Actually readers will
             * only check dboid and since it won't match any reader's database
             * OID, they will ignore this entry and move on.
             */
            qe.length = QUEUE_PAGESIZE.wrapping_sub(offset);
            qe.dboid = InvalidOid;
            qe.xid = InvalidTransactionId;
            qe.data[0] = b'\0' as c_char; /* empty channel */
            qe.data[1] = b'\0' as c_char; /* empty payload */
        }

        /* Now copy qe into the shared buffer page */
        /* qe.length is converted to size_t, memcpy's parameter type */
        memcpy(
            (*(*(*NotifyCtl()).shared).page_buffer.offset(slotno as isize))
                .offset(offset as isize)
                .cast::<c_void>(),
            (&raw const qe).cast::<c_void>(),
            qe.length as usize,
        );

        /* Advance queue_head appropriately, and detect if page is full */
        if asyncQueueAdvance(&raw mut queue_head, qe.length) {
            let lock: *mut LWLock;

            pageno = QUEUE_POS_PAGE(queue_head);
            lock = SimpleLruGetBankLock(NotifyCtl(), pageno);
            if lock != prevlock {
                LWLockRelease(prevlock);
                LWLockAcquire(lock, LW_EXCLUSIVE);
                prevlock = lock;
            }

            /*
             * Page is full, so we're done here, but first fill the next page
             * with zeroes.  The reason to do this is to ensure that slru.c's
             * idea of the head page is always the same as ours, which avoids
             * boundary problems in SimpleLruTruncate.  The test in
             * asyncQueueIsFull() ensured that there is room to create this
             * page without overrunning the queue.
             */
            #[allow(unused_assignments)] /* as in the C, slotno is not read again */
            {
                slotno = SimpleLruZeroPage(NotifyCtl(), QUEUE_POS_PAGE(queue_head));
            }

            /*
             * If the new page address is a multiple of QUEUE_CLEANUP_DELAY,
             * set flag to remember that we should try to advance the tail
             * pointer (we don't want to actually do that right here).
             */
            if QUEUE_POS_PAGE(queue_head) % QUEUE_CLEANUP_DELAY as int64 == 0 {
                tryAdvanceTail = true;
            }

            /* And exit the loop */
            break;
        }
    }

    /* Success, so update the global QUEUE_HEAD */
    *QUEUE_HEAD() = queue_head;

    LWLockRelease(prevlock);

    nextNotify
}

/*
 * SQL function to return the fraction of the notification queue currently
 * occupied.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_notification_queue_usage(_fcinfo: FunctionCallInfo) -> Datum {
    let usage: c_double;

    /* Advance the queue tail so we don't report a too-large result */
    asyncQueueAdvanceTail();

    LWLockAcquire(NotifyQueueLock(), LW_SHARED);
    usage = asyncQueueUsage();
    LWLockRelease(NotifyQueueLock());

    /* PG_RETURN_FLOAT8(usage) */
    Float8GetDatum(usage)
}

/*
 * Return the fraction of the queue that is currently occupied.
 *
 * The caller must hold NotifyQueueLock in (at least) shared mode.
 *
 * Note: we measure the distance to the logical tail page, not the physical
 * tail page.  In some sense that's wrong, but the relative position of the
 * physical tail is affected by details such as SLRU segment boundaries,
 * so that a result based on that is unpleasantly unstable.
 */
unsafe fn asyncQueueUsage() -> c_double {
    let headPage: int64 = QUEUE_POS_PAGE(*QUEUE_HEAD());
    let tailPage: int64 = QUEUE_POS_PAGE(*QUEUE_TAIL());
    let occupied: int64 = headPage.wrapping_sub(tailPage);

    if occupied == 0 {
        return 0 as c_double; /* fast exit for common case */
    }

    occupied as c_double / max_notify_queue_pages as c_double
}

/*
 * Check whether the queue is at least half full, and emit a warning if so.
 *
 * This is unlikely given the size of the queue, but possible.
 * The warnings show up at most once every QUEUE_FULL_WARN_INTERVAL.
 *
 * Caller must hold exclusive NotifyQueueLock.
 */
unsafe fn asyncQueueFillWarning() {
    pg_func!(asyncQueueFillWarning);
    let fillDegree: c_double;
    let t: TimestampTz;

    fillDegree = asyncQueueUsage();
    if fillDegree < 0.5 {
        return;
    }

    t = GetCurrentTimestamp();

    if TimestampDifferenceExceeds(
        (*asyncQueueControl).lastQueueFillWarn,
        t,
        QUEUE_FULL_WARN_INTERVAL,
    ) {
        let mut min: QueuePosition = *QUEUE_HEAD();
        let mut minPid: int32 = InvalidPid;

        let mut i: ProcNumber = *QUEUE_FIRST_LISTENER();
        while i != INVALID_PROC_NUMBER {
            Assert!(*QUEUE_BACKEND_PID(i) != InvalidPid);
            min = QUEUE_POS_MIN(min, *QUEUE_BACKEND_POS(i));
            if QUEUE_POS_EQUAL(min, *QUEUE_BACKEND_POS(i)) {
                minPid = *QUEUE_BACKEND_PID(i);
            }
            i = *QUEUE_NEXT_LISTENER(i);
        }

        /* the int 100 is converted to double for the multiplication */
        ereport!(
            WARNING,
            errmsg!("NOTIFY queue is %.0f%% full", fillDegree * 100 as c_double),
            if minPid != InvalidPid {
                errdetail!(
                    "The server process with PID %d is among those with the oldest transactions.",
                    minPid
                )
            } else {
                0
            },
            if minPid != InvalidPid {
                errhint!(
                    "The NOTIFY queue cannot be emptied until that process ends its current transaction."
                )
            } else {
                0
            }
        );

        (*asyncQueueControl).lastQueueFillWarn = t;
    }
}

/*
 * Send signals to listening backends.
 *
 * Normally we signal only backends that are interested in the notifies that
 * we just sent.  However, that will leave idle listeners falling further and
 * further behind.  Waken them anyway if they're far enough behind, so they'll
 * advance their queue position pointers, allowing the global tail to advance.
 *
 * Since we know the ProcNumber and the Pid the signaling is quite cheap.
 *
 * This is called during CommitTransaction(), so it's important for it
 * to have very low probability of failure.
 */
unsafe fn SignalBackends() {
    pg_func!(SignalBackends);
    let mut count: c_int;

    /* Can't get here without PreCommit_Notify having made the global table */
    Assert!(!globalChannelTable.is_null());

    /* It should have set up these arrays, too */
    Assert!(!signalPids.is_null() && !signalProcnos.is_null());

    /*
     * Identify backends that we need to signal.  We don't want to send
     * signals while holding the NotifyQueueLock, so this part just builds a
     * list of target PIDs in signalPids[] and signalProcnos[].
     */
    count = 0;

    LWLockAcquire(NotifyQueueLock(), LW_EXCLUSIVE);

    /* Scan each channel name that we notified in this transaction */
    foreach_ptr!(
        c_char,
        channel,
        channel__state,
        (*pendingNotifies).uniqueChannelNames,
        {
            let mut key = MaybeUninit::<GlobalChannelKey>::uninit();
            let entry: *mut GlobalChannelEntry;
            let listeners: *mut ListenerEntry;

            GlobalChannelKeyInit(key.as_mut_ptr(), MyDatabaseId, channel);
            entry = dshash_find(globalChannelTable, key.as_ptr().cast::<c_void>(), false)
                as *mut GlobalChannelEntry;
            if entry.is_null() {
                continue; /* nobody is listening */
            }

            listeners =
                dsa_get_address(globalChannelDSA, (*entry).listenersArray) as *mut ListenerEntry;

            /*
             * Identify listeners that now need waking, add them to arrays.
             *
             * Note that we signal listeners regardless of the state of their
             * removeOnAbort flags.  Hence a new listener that reached PreCommit,
             * but then failed before AtCommit_Notify, can receive a signal even
             * though it was never really listening.  This is okay because it will
             * not do anything in response to that signal.  If we did not do it
             * like this then a new listener might miss some messages due to the
             * direct-advance logic below.
             */
            let mut j: c_int = 0;
            while j < (*entry).numListeners {
                let i: ProcNumber = (*listeners.offset(j as isize)).procNo;
                let pid: int32;
                let pos: QueuePosition;

                if *QUEUE_BACKEND_WAKEUP_PENDING(i) {
                    j += 1;
                    continue; /* already signaled, no need to repeat */
                }

                pid = *QUEUE_BACKEND_PID(i);
                pos = *QUEUE_BACKEND_POS(i);

                if QUEUE_POS_EQUAL(pos, *QUEUE_HEAD()) {
                    j += 1;
                    continue; /* it's fully caught up already */
                }

                Assert!(pid != InvalidPid);

                *QUEUE_BACKEND_WAKEUP_PENDING(i) = true;
                *signalPids.offset(count as isize) = pid;
                *signalProcnos.offset(count as isize) = i;
                count += 1;
                j += 1;
            }

            dshash_release_lock(globalChannelTable, entry.cast::<c_void>());
        }
    );

    /*
     * Scan all listeners.  Any that are not already pending wakeup must not
     * be interested in our notifications (else we'd have set their wakeup
     * flags above).  Check to see if we can directly advance their queue
     * pointers to save a wakeup.  Otherwise, if they are far behind, wake
     * them anyway so they will catch up.
     */
    let mut i: ProcNumber = *QUEUE_FIRST_LISTENER();
    while i != INVALID_PROC_NUMBER {
        let pid: int32;
        let pos: QueuePosition;

        if *QUEUE_BACKEND_WAKEUP_PENDING(i) {
            i = *QUEUE_NEXT_LISTENER(i);
            continue;
        }

        /* If it's currently advancing, we should not touch it */
        if *QUEUE_BACKEND_IS_ADVANCING(i) {
            i = *QUEUE_NEXT_LISTENER(i);
            continue;
        }

        pid = *QUEUE_BACKEND_PID(i);
        pos = *QUEUE_BACKEND_POS(i);

        /*
         * We can directly advance the other backend's queue pointer if it's
         * not currently advancing (else there are race conditions), and its
         * current pointer is not behind queueHeadBeforeWrite (else we'd make
         * it miss some older messages), and we'd not be moving the pointer
         * backward.
         */
        if !QUEUE_POS_PRECEDES(pos, queueHeadBeforeWrite)
            && QUEUE_POS_PRECEDES(pos, queueHeadAfterWrite)
        {
            /* We can directly advance its pointer past what we wrote */
            *QUEUE_BACKEND_POS(i) = queueHeadAfterWrite;
        } else if asyncQueuePageDiff(QUEUE_POS_PAGE(*QUEUE_HEAD()), QUEUE_POS_PAGE(pos))
            >= QUEUE_CLEANUP_DELAY as int64
        {
            /* It's idle and far behind, so wake it up */
            Assert!(pid != InvalidPid);

            *QUEUE_BACKEND_WAKEUP_PENDING(i) = true;
            *signalPids.offset(count as isize) = pid;
            *signalProcnos.offset(count as isize) = i;
            count += 1;
        }
        i = *QUEUE_NEXT_LISTENER(i);
    }

    LWLockRelease(NotifyQueueLock());

    /* Now send signals */
    let mut i: c_int = 0;
    while i < count {
        let pid: int32 = *signalPids.offset(i as isize);

        /*
         * If we are signaling our own process, no need to involve the kernel;
         * just set the flag directly.
         */
        if pid == MyProcPid {
            write_volatile(&raw mut notifyInterruptPending, true as sig_atomic_t);
            i += 1;
            continue;
        }

        /*
         * Note: assuming things aren't broken, a signal failure here could
         * only occur if the target backend exited since we released
         * NotifyQueueLock; which is unlikely but certainly possible. So we
         * just log a low-level debug message if it happens.
         */
        if SendProcSignal(
            pid,
            PROCSIG_NOTIFY_INTERRUPT,
            *signalProcnos.offset(i as isize),
        ) < 0
        {
            elog!(DEBUG3, "could not signal backend with PID %d: %m", pid);
        }
        i += 1;
    }
}

/*
 * AtAbort_Notify
 *
 *	This is called at transaction abort.
 *
 *	Revert any staged listen/unlisten changes and clean up transaction state.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AtAbort_Notify() {
    /*
     * If we failed during asyncQueueReadAllNotifications(), clear our
     * isAdvancing flag, else SignalBackends() would never wake us again.
     * Since only our own process changes this flag, it is safe to check it
     * without the lock.
     */
    if amRegisteredListener && *QUEUE_BACKEND_IS_ADVANCING(MyProcNumber) {
        LWLockAcquire(NotifyQueueLock(), LW_SHARED);
        *QUEUE_BACKEND_IS_ADVANCING(MyProcNumber) = false;
        LWLockRelease(NotifyQueueLock());
    }

    /* Revert any staged listen/unlisten changes */
    ApplyPendingListenActions(false);

    /* If we're no longer listening on anything, unregister */
    if amRegisteredListener && LocalChannelTableIsEmpty() {
        asyncQueueUnregister();
    }

    /* And clean up */
    ClearPendingActionsAndNotifies();
}

/*
 * AtSubCommit_Notify() --- Take care of subtransaction commit.
 *
 * Reassign all items in the pending lists to the parent transaction.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AtSubCommit_Notify() {
    let my_level: c_int = GetCurrentTransactionNestLevel();

    /* If there are actions at our nesting level, we must reparent them. */
    if !pendingActions.is_null() && (*pendingActions).nestingLevel >= my_level {
        if (*pendingActions).upper.is_null()
            || (*(*pendingActions).upper).nestingLevel < my_level - 1
        {
            /* nothing to merge; give the whole thing to the parent */
            (*pendingActions).nestingLevel -= 1;
        } else {
            let childPendingActions: *mut ActionList = pendingActions;

            pendingActions = (*pendingActions).upper;

            /*
             * Mustn't try to eliminate duplicates here --- see queue_listen()
             */
            (*pendingActions).actions =
                list_concat((*pendingActions).actions, (*childPendingActions).actions);
            pfree(childPendingActions.cast::<c_void>());
        }
    }

    /* If there are notifies at our nesting level, we must reparent them. */
    if !pendingNotifies.is_null() && (*pendingNotifies).nestingLevel >= my_level {
        Assert!((*pendingNotifies).nestingLevel == my_level);

        if (*pendingNotifies).upper.is_null()
            || (*(*pendingNotifies).upper).nestingLevel < my_level - 1
        {
            /* nothing to merge; give the whole thing to the parent */
            (*pendingNotifies).nestingLevel -= 1;
        } else {
            /*
             * Formerly, we didn't bother to eliminate duplicates here, but
             * now we must, else we fall foul of "Assert(!found)", either here
             * or during a later attempt to build the parent-level hashtable.
             */
            let childPendingNotifies: *mut NotificationList = pendingNotifies;
            let mut l: *mut ListCell;

            pendingNotifies = (*pendingNotifies).upper;
            /* Insert all the subxact's events into parent, except for dups */
            foreach!(l, (*childPendingNotifies).events, {
                let childn: *mut Notification = *lfirst(l) as *mut Notification;

                if !AsyncExistsPendingNotify(childn) {
                    AddEventToPendingNotifies(childn);
                }
            });
            pfree(childPendingNotifies.cast::<c_void>());
        }
    }
}

/*
 * AtSubAbort_Notify() --- Take care of subtransaction abort.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AtSubAbort_Notify() {
    let my_level: c_int = GetCurrentTransactionNestLevel();

    /*
     * All we have to do is pop the stack --- the actions/notifies made in
     * this subxact are no longer interesting, and the space will be freed
     * when CurTransactionContext is recycled. We still have to free the
     * ActionList and NotificationList objects themselves, though, because
     * those are allocated in TopTransactionContext.
     *
     * Note that there might be no entries at all, or no entries for the
     * current subtransaction level, either because none were ever created, or
     * because we reentered this routine due to trouble during subxact abort.
     */
    while !pendingActions.is_null() && (*pendingActions).nestingLevel >= my_level {
        let childPendingActions: *mut ActionList = pendingActions;

        pendingActions = (*pendingActions).upper;
        pfree(childPendingActions.cast::<c_void>());
    }

    while !pendingNotifies.is_null() && (*pendingNotifies).nestingLevel >= my_level {
        let childPendingNotifies: *mut NotificationList = pendingNotifies;

        pendingNotifies = (*pendingNotifies).upper;
        pfree(childPendingNotifies.cast::<c_void>());
    }
}

/*
 * HandleNotifyInterrupt
 *
 *		Signal handler portion of interrupt handling. Let the backend know
 *		that there's a pending notify interrupt. If we're currently reading
 *		from the client, this will interrupt the read and
 *		ProcessClientReadInterrupt() will call ProcessNotifyInterrupt().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn HandleNotifyInterrupt() {
    /*
     * Note: this is called by a SIGNAL HANDLER. You must be very wary what
     * you do here.
     */

    /* signal that work needs to be done */
    write_volatile(&raw mut notifyInterruptPending, true as sig_atomic_t);

    /* latch will be set by procsignal_sigusr1_handler */
}

/*
 * ProcessNotifyInterrupt
 *
 *		This is called if we see notifyInterruptPending set, just before
 *		transmitting ReadyForQuery at the end of a frontend command, and
 *		also if a notify signal occurs while reading from the frontend.
 *		HandleNotifyInterrupt() will cause the read to be interrupted
 *		via the process's latch, and this routine will get called.
 *		If we are truly idle (ie, *not* inside a transaction block),
 *		process the incoming notifies.
 *
 *		If "flush" is true, force any frontend messages out immediately.
 *		This can be false when being called at the end of a frontend command,
 *		since we'll flush after sending ReadyForQuery.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ProcessNotifyInterrupt(flush: bool) {
    if IsTransactionOrTransactionBlock() {
        return; /* not really idle */
    }

    /* Loop in case another signal arrives while sending messages */
    while read_volatile(&raw const notifyInterruptPending) != 0 {
        ProcessIncomingNotify(flush);
    }
}

/*
 * Read all pending notifications from the queue, and deliver appropriate
 * ones to my frontend.  Stop when we reach queue head or an uncommitted
 * notification.
 */
unsafe fn asyncQueueReadAllNotifications() {
    let mut pos: QueuePosition;
    let head: QueuePosition;
    let snapshot: Snapshot;

    /*
     * Fetch current state, indicate to others that we have woken up, and that
     * we are in process of advancing our position.
     */
    LWLockAcquire(NotifyQueueLock(), LW_SHARED);
    /* Assert checks that we have a valid state entry */
    Assert!(MyProcPid == *QUEUE_BACKEND_PID(MyProcNumber));
    *QUEUE_BACKEND_WAKEUP_PENDING(MyProcNumber) = false;
    pos = *QUEUE_BACKEND_POS(MyProcNumber);
    head = *QUEUE_HEAD();

    if QUEUE_POS_EQUAL(pos, head) {
        /* Nothing to do, we have read all notifications already. */
        LWLockRelease(NotifyQueueLock());
        return;
    }

    *QUEUE_BACKEND_IS_ADVANCING(MyProcNumber) = true;
    LWLockRelease(NotifyQueueLock());

    /*----------
     * Get snapshot we'll use to decide which xacts are still in progress.
     * This is trickier than it might seem, because of race conditions.
     * Consider the following example:
     *
     * Backend 1:					 Backend 2:
     *
     * transaction starts
     * UPDATE foo SET ...;
     * NOTIFY foo;
     * commit starts
     * queue the notify message
     *								 transaction starts
     *								 LISTEN foo;  -- first LISTEN in session
     *								 SELECT * FROM foo WHERE ...;
     * commit to clog
     *								 commit starts
     *								 add backend 2 to array of listeners
     *								 advance to queue head (this code)
     *								 commit to clog
     *
     * Transaction 2's SELECT has not seen the UPDATE's effects, since that
     * wasn't committed yet.  Ideally we'd ensure that client 2 would
     * eventually get transaction 1's notify message, but there's no way
     * to do that; until we're in the listener array, there's no guarantee
     * that the notify message doesn't get removed from the queue.
     *
     * Therefore the coding technique transaction 2 is using is unsafe:
     * applications must commit a LISTEN before inspecting database state,
     * if they want to ensure they will see notifications about subsequent
     * changes to that state.
     *
     * What we do guarantee is that we'll see all notifications from
     * transactions committing after the snapshot we take here.
     * BecomeRegisteredListener has already added us to the listener array,
     * so no not-yet-committed messages can be removed from the queue
     * before we see them.
     *----------
     */
    snapshot = RegisterSnapshot(GetLatestSnapshot());

    /*
     * It is possible that we fail while trying to send a message to our
     * frontend (for example, because of encoding conversion failure).  If
     * that happens it is critical that we not try to send the same message
     * over and over again.  Therefore, we set ExitOnAnyError to upgrade any
     * ERRORs to FATAL, causing the client connection to be closed on error.
     *
     * We used to only skip over the offending message and try to soldier on,
     * but it was somewhat questionable to lose a notification and give the
     * client an ERROR instead.  A client application is not be prepared for
     * that and can't tell that a notification was missed.  It was also not
     * very useful in practice because notifications are often processed while
     * a connection is idle and reading a message from the client, and in that
     * state, any error is upgraded to FATAL anyway.  Closing the connection
     * is a clear signal to the application that it might have missed
     * notifications.
     */
    {
        let save_ExitOnAnyError: bool = ExitOnAnyError;
        let mut reachedStop: bool;

        ExitOnAnyError = true;

        loop {
            /*
             * Process messages up to the stop position, end of page, or an
             * uncommitted message.
             *
             * Our stop position is what we found to be the head's position
             * when we entered this function. It might have changed already.
             * But if it has, we will receive (or have already received and
             * queued) another signal and come here again.
             *
             * We are not holding NotifyQueueLock here! The queue can only
             * extend beyond the head pointer (see above) and we leave our
             * backend's pointer where it is so nobody will truncate or
             * rewrite pages under us. Especially we don't want to hold a lock
             * while sending the notifications to the frontend.
             */
            reachedStop = asyncQueueProcessPageEntries(&raw mut pos, head, snapshot);
            if reachedStop {
                break;
            }
        }

        /* Update shared state */
        LWLockAcquire(NotifyQueueLock(), LW_SHARED);
        *QUEUE_BACKEND_POS(MyProcNumber) = pos;
        *QUEUE_BACKEND_IS_ADVANCING(MyProcNumber) = false;
        LWLockRelease(NotifyQueueLock());

        ExitOnAnyError = save_ExitOnAnyError;
    }

    /* Done with snapshot */
    UnregisterSnapshot(snapshot);
}

/*
 * Fetch notifications from the shared queue, beginning at position current,
 * and deliver relevant ones to my frontend.
 *
 * The function returns true once we have reached the stop position or an
 * uncommitted notification, and false if we have finished with the page.
 * In other words: once it returns true there is no need to look further.
 * The QueuePosition *current is advanced past all processed messages.
 */
unsafe fn asyncQueueProcessPageEntries(
    current: *mut QueuePosition,
    stop: QueuePosition,
    snapshot: Snapshot,
) -> bool {
    let curpage: int64 = QUEUE_POS_PAGE(*current);
    let slotno: c_int;
    let page_buffer: *mut c_char;
    let mut reachedStop: bool = false;
    let mut reachedEndOfPage: bool;

    /*
     * We copy the entries into a local buffer to avoid holding the SLRU lock
     * while we transmit them to our frontend.  The local buffer must be
     * adequately aligned.
     */
    /* alignas(AsyncQueueEntry) char local_buf[QUEUE_PAGESIZE]; */
    #[repr(C, align(4))]
    struct LocalBuf([c_char; QUEUE_PAGESIZE as usize]);
    const _: () = assert!(align_of::<LocalBuf>() == align_of::<AsyncQueueEntry>());
    const _: () = assert!(size_of::<LocalBuf>() == QUEUE_PAGESIZE as usize);
    let mut local_buf = MaybeUninit::<LocalBuf>::uninit();
    let mut local_buf_end: *mut c_char = local_buf.as_mut_ptr().cast::<c_char>();

    slotno = SimpleLruReadPage_ReadOnly(NotifyCtl(), curpage, current.cast::<c_void>());
    page_buffer = *(*(*NotifyCtl()).shared).page_buffer.offset(slotno as isize);

    'outer: loop {
        let thisentry: QueuePosition = *current;
        let qe: *mut AsyncQueueEntry;

        if QUEUE_POS_EQUAL(thisentry, stop) {
            break;
        }

        qe = page_buffer.offset(QUEUE_POS_OFFSET(thisentry) as isize) as *mut AsyncQueueEntry;

        /*
         * Advance *current over this message, possibly to the next page. As
         * noted in the comments for asyncQueueReadAllNotifications, we must
         * do this before possibly failing while processing the message.
         */
        reachedEndOfPage = asyncQueueAdvance(current, (*qe).length);

        /*
         * The C's "continue" below goes to the do-while's test; here it
         * leaves the labelled block, which ends just before that test.
         */
        'body: {
            /* Ignore messages destined for other databases */
            if (*qe).dboid == MyDatabaseId {
                if XidInMVCCSnapshot((*qe).xid, snapshot) {
                    /*
                     * The source transaction is still in progress, so we can't
                     * process this message yet.  Break out of the loop, but first
                     * back up *current so we will reprocess the message next
                     * time.  (Note: it is unlikely but not impossible for
                     * TransactionIdDidCommit to fail, so we can't really avoid
                     * this advance-then-back-up behavior when dealing with an
                     * uncommitted message.)
                     *
                     * Note that we must test XidInMVCCSnapshot before we test
                     * TransactionIdDidCommit, else we might return a message from
                     * a transaction that is not yet visible to snapshots; compare
                     * the comments at the head of heapam_visibility.c.
                     *
                     * Also, while our own xact won't be listed in the snapshot,
                     * we need not check for TransactionIdIsCurrentTransactionId
                     * because our transaction cannot (yet) have queued any
                     * messages.
                     */
                    *current = thisentry;
                    reachedStop = true;
                    break 'outer;
                }

                /*
                 * Quick check for the case that we're not listening on any
                 * channels, before calling TransactionIdDidCommit().  This makes
                 * that case a little faster, but more importantly, it ensures
                 * that if there's a bad entry in the queue for which
                 * TransactionIdDidCommit() fails for some reason, we can skip
                 * over it on the first LISTEN in a session, and not get stuck on
                 * it indefinitely.  (This is a little trickier than it looks: it
                 * works because BecomeRegisteredListener runs this code before we
                 * have made the first entry in localChannelTable.)
                 */
                if LocalChannelTableIsEmpty() {
                    break 'body; /* continue */
                }

                if TransactionIdDidCommit((*qe).xid) {
                    /* qe->length is converted to size_t, memcpy's parameter type */
                    memcpy(
                        local_buf_end.cast::<c_void>(),
                        qe.cast::<c_void>(),
                        (*qe).length as usize,
                    );
                    local_buf_end = local_buf_end.offset((*qe).length as isize);
                } else {
                    /*
                     * The source transaction aborted or crashed, so we just
                     * ignore its notifications.
                     */
                }
            }
        }

        /* Loop back if we're not at end of page */
        if reachedEndOfPage {
            break;
        }
    }

    /* Release lock that we got from SimpleLruReadPage_ReadOnly() */
    LWLockRelease(SimpleLruGetBankLock(NotifyCtl(), curpage));

    /*
     * Now that we have let go of the SLRU bank lock, send the notifications
     * to our backend
     */
    Assert!(local_buf_end.offset_from(local_buf.as_mut_ptr().cast::<c_char>()) <= BLCKSZ as isize);
    let mut p: *mut c_char = local_buf.as_mut_ptr().cast::<c_char>();
    while p < local_buf_end {
        let qe: *mut AsyncQueueEntry = p as *mut AsyncQueueEntry;

        /* qe->data is the null-terminated channel name */
        let channel: *mut c_char = (&raw mut (*qe).data).cast::<c_char>();

        if IsListeningOn(channel) {
            /* payload follows channel name */
            let payload: *mut c_char = (&raw mut (*qe).data)
                .cast::<c_char>()
                .add(strlen(channel) + 1);

            NotifyMyFrontEnd(channel, payload, (*qe).srcPid);
        }

        p = p.offset((*qe).length as isize);
    }

    if QUEUE_POS_EQUAL(*current, stop) {
        reachedStop = true;
    }

    reachedStop
}

/*
 * Advance the shared queue tail variable to the minimum of all the
 * per-backend tail pointers.  Truncate pg_notify space if possible.
 *
 * This is (usually) called during CommitTransaction(), so it's important for
 * it to have very low probability of failure.
 */
unsafe fn asyncQueueAdvanceTail() {
    let mut min: QueuePosition;
    let oldtailpage: int64;
    let newtailpage: int64;
    let boundary: int64;

    /* Restrict task to one backend per cluster; see SimpleLruTruncate(). */
    LWLockAcquire(NotifyQueueTailLock(), LW_EXCLUSIVE);

    /*
     * Compute the new tail.  Pre-v13, it's essential that QUEUE_TAIL be exact
     * (ie, exactly match at least one backend's queue position), so it must
     * be updated atomically with the actual computation.  Since v13, we could
     * get away with not doing it like that, but it seems prudent to keep it
     * so.
     *
     * Also, because incoming backends will scan forward from QUEUE_TAIL, that
     * must be advanced before we can truncate any data.  Thus, QUEUE_TAIL is
     * the logical tail, while QUEUE_STOP_PAGE is the physical tail, or oldest
     * un-truncated page.  When QUEUE_STOP_PAGE != QUEUE_POS_PAGE(QUEUE_TAIL),
     * there are pages we can truncate but haven't yet finished doing so.
     *
     * For concurrency's sake, we don't want to hold NotifyQueueLock while
     * performing SimpleLruTruncate.  This is OK because no backend will try
     * to access the pages we are in the midst of truncating.
     */
    LWLockAcquire(NotifyQueueLock(), LW_EXCLUSIVE);
    min = *QUEUE_HEAD();
    let mut i: ProcNumber = *QUEUE_FIRST_LISTENER();
    while i != INVALID_PROC_NUMBER {
        Assert!(*QUEUE_BACKEND_PID(i) != InvalidPid);
        min = QUEUE_POS_MIN(min, *QUEUE_BACKEND_POS(i));
        i = *QUEUE_NEXT_LISTENER(i);
    }
    *QUEUE_TAIL() = min;
    oldtailpage = *QUEUE_STOP_PAGE();
    LWLockRelease(NotifyQueueLock());

    /*
     * We can truncate something if the global tail advanced across an SLRU
     * segment boundary.
     *
     * XXX it might be better to truncate only once every several segments, to
     * reduce the number of directory scans.
     */
    newtailpage = QUEUE_POS_PAGE(min);
    /* SLRU_PAGES_PER_SEGMENT is converted to int64 for the remainder */
    boundary = newtailpage.wrapping_sub(newtailpage % SLRU_PAGES_PER_SEGMENT as int64);
    if asyncQueuePagePrecedes(oldtailpage, boundary) {
        /*
         * SimpleLruTruncate() will ask for SLRU bank locks but will also
         * release the lock again.
         */
        SimpleLruTruncate(NotifyCtl(), newtailpage);

        LWLockAcquire(NotifyQueueLock(), LW_EXCLUSIVE);
        *QUEUE_STOP_PAGE() = newtailpage;
        LWLockRelease(NotifyQueueLock());
    }

    LWLockRelease(NotifyQueueTailLock());
}

/*
 * AsyncNotifyFreezeXids
 *
 * Prepare the async notification queue for CLOG truncation by freezing
 * transaction IDs that are about to become inaccessible.
 *
 * This function is called by VACUUM before advancing datfrozenxid. It scans
 * the notification queue and replaces XIDs that would become inaccessible
 * after CLOG truncation with special markers:
 * - Committed transactions are set to FrozenTransactionId
 * - Aborted/crashed transactions are set to InvalidTransactionId
 *
 * Only XIDs < newFrozenXid are processed, as those are the ones whose CLOG
 * pages will be truncated. If XID < newFrozenXid, it cannot still be running
 * (or it would have held back newFrozenXid through ProcArray).
 * Therefore, if TransactionIdDidCommit returns false, we know the transaction
 * either aborted explicitly or crashed, and we can safely mark it invalid.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AsyncNotifyFreezeXids(newFrozenXid: TransactionId) {
    let mut pos: QueuePosition;
    let head: QueuePosition;
    let mut curpage: int64 = -1;
    let mut slotno: c_int = -1;
    let mut page_buffer: *mut c_char = null_mut();
    let mut page_dirty: bool = false;

    /*
     * Acquire locks in the correct order to avoid deadlocks. As per the
     * locking protocol: NotifyQueueTailLock, then NotifyQueueLock, then SLRU
     * bank locks.
     *
     * We only need SHARED mode since we're just reading the head/tail
     * positions, not modifying them.
     */
    LWLockAcquire(NotifyQueueTailLock(), LW_SHARED);
    LWLockAcquire(NotifyQueueLock(), LW_SHARED);

    pos = *QUEUE_TAIL();
    head = *QUEUE_HEAD();

    /* Release NotifyQueueLock early, we only needed to read the positions */
    LWLockRelease(NotifyQueueLock());

    /*
     * Scan the queue from tail to head, freezing XIDs as needed. We hold
     * NotifyQueueTailLock throughout to ensure the tail doesn't move while
     * we're working.
     */
    while !QUEUE_POS_EQUAL(pos, head) {
        let qe: *mut AsyncQueueEntry;
        let xid: TransactionId;
        let pageno: int64 = QUEUE_POS_PAGE(pos);
        let offset: c_int = QUEUE_POS_OFFSET(pos);

        /* If we need a different page, release old lock and get new one */
        if pageno != curpage {
            let lock: *mut LWLock;

            /* Release previous page if any */
            if slotno >= 0 {
                if page_dirty {
                    *(*(*NotifyCtl()).shared).page_dirty.offset(slotno as isize) = true;
                    page_dirty = false;
                }
                LWLockRelease(SimpleLruGetBankLock(NotifyCtl(), curpage));
            }

            lock = SimpleLruGetBankLock(NotifyCtl(), pageno);
            LWLockAcquire(lock, LW_EXCLUSIVE);
            slotno =
                SimpleLruReadPage(NotifyCtl(), pageno, true, (&raw const pos).cast::<c_void>());
            page_buffer = *(*(*NotifyCtl()).shared).page_buffer.offset(slotno as isize);
            curpage = pageno;
        }

        qe = page_buffer.offset(offset as isize) as *mut AsyncQueueEntry;
        xid = (*qe).xid;

        if TransactionIdIsNormal(xid) && TransactionIdPrecedes(xid, newFrozenXid) {
            if TransactionIdDidCommit(xid) {
                (*qe).xid = FrozenTransactionId;
                page_dirty = true;
            } else {
                (*qe).xid = InvalidTransactionId;
                page_dirty = true;
            }
        }

        /* Advance to next entry */
        asyncQueueAdvance(&raw mut pos, (*qe).length);
    }

    /* Release final page lock if we acquired one */
    if slotno >= 0 {
        if page_dirty {
            *(*(*NotifyCtl()).shared).page_dirty.offset(slotno as isize) = true;
        }
        LWLockRelease(SimpleLruGetBankLock(NotifyCtl(), curpage));
    }

    LWLockRelease(NotifyQueueTailLock());
}

/*
 * ProcessIncomingNotify
 *
 *		Scan the queue for arriving notifications and report them to the front
 *		end.  The notifications might be from other sessions, or our own;
 *		there's no need to distinguish here.
 *
 *		If "flush" is true, force any frontend messages out immediately.
 *
 *		NOTE: since we are outside any transaction, we must create our own.
 */
unsafe fn ProcessIncomingNotify(flush: bool) {
    pg_func!(ProcessIncomingNotify);
    /* We *must* reset the flag */
    write_volatile(&raw mut notifyInterruptPending, false as sig_atomic_t);

    /* Do nothing else if we aren't actively listening */
    if LocalChannelTableIsEmpty() {
        return;
    }

    if Trace_notify {
        elog!(DEBUG1, "ProcessIncomingNotify");
    }

    set_ps_display(c"notify interrupt".as_ptr());

    /*
     * We must run asyncQueueReadAllNotifications inside a transaction, else
     * bad things happen if it gets an error.
     */
    StartTransactionCommand();

    asyncQueueReadAllNotifications();

    CommitTransactionCommand();

    /*
     * If this isn't an end-of-command case, we must flush the notify messages
     * to ensure frontend gets them promptly.
     */
    if flush {
        pq_flush();
    }

    set_ps_display(c"idle".as_ptr());

    if Trace_notify {
        elog!(DEBUG1, "ProcessIncomingNotify: done");
    }
}

/*
 * Send NOTIFY message to my front end.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn NotifyMyFrontEnd(
    channel: *const c_char,
    payload: *const c_char,
    srcPid: int32,
) {
    pg_func!(NotifyMyFrontEnd);
    if whereToSendOutput == DestRemote {
        let mut buf = MaybeUninit::<StringInfoData>::uninit();

        pq_beginmessage(buf.as_mut_ptr(), PqMsg_NotificationResponse as c_char);
        /* srcPid is converted to uint32, the parameter's type */
        pq_sendint32(buf.as_mut_ptr(), srcPid as uint32);
        pq_sendstring(buf.as_mut_ptr(), channel);
        pq_sendstring(buf.as_mut_ptr(), payload);
        pq_endmessage(buf.as_mut_ptr());

        /*
         * NOTE: we do not do pq_flush() here.  Some level of caller will
         * handle it later, allowing this message to be combined into a packet
         * with other ones.
         */
    } else {
        elog!(INFO, "NOTIFY for \"%s\" payload \"%s\"", channel, payload);
    }
}

/* Does pendingNotifies include a match for the given event? */
unsafe fn AsyncExistsPendingNotify(n: *mut Notification) -> bool {
    if pendingNotifies.is_null() {
        return false;
    }

    if !(*pendingNotifies).hashtab.is_null() {
        /* Use the hash table to probe for a match */
        if !hash_search(
            (*pendingNotifies).hashtab,
            (&raw const n).cast::<c_void>(),
            HASH_FIND,
            null_mut(),
        )
        .is_null()
        {
            return true;
        }
    } else {
        /* Must scan the event list */
        let mut l: *mut ListCell;

        foreach!(l, (*pendingNotifies).events, {
            let oldn: *mut Notification = *lfirst(l) as *mut Notification;

            /* the int sum is converted to size_t, memcmp's parameter type */
            if (*n).channel_len == (*oldn).channel_len
                && (*n).payload_len == (*oldn).payload_len
                && memcmp(
                    (&raw const (*n).data).cast::<c_void>(),
                    (&raw const (*oldn).data).cast::<c_void>(),
                    ((*n).channel_len as c_int + (*n).payload_len as c_int + 2) as usize,
                ) == 0
            {
                return true;
            }
        });
    }

    false
}

/*
 * Add a notification event to a pre-existing pendingNotifies list.
 *
 * Because pendingNotifies->events is already nonempty, this works
 * correctly no matter what CurrentMemoryContext is.
 */
unsafe fn AddEventToPendingNotifies(n: *mut Notification) {
    Assert!((*pendingNotifies).events != NIL);

    /* Create the hash tables if it's time to */
    if list_length((*pendingNotifies).events) >= MIN_HASHABLE_NOTIFIES
        && (*pendingNotifies).hashtab.is_null()
    {
        let mut hash_ctl = MaybeUninit::<HASHCTL>::uninit();
        let mut l: *mut ListCell;

        /* Create the hash table */
        (*hash_ctl.as_mut_ptr()).keysize = size_of::<*mut Notification>();
        (*hash_ctl.as_mut_ptr()).entrysize = size_of::<NotificationHash>();
        (*hash_ctl.as_mut_ptr()).hash = Some(notification_hash);
        (*hash_ctl.as_mut_ptr()).match_ = Some(notification_match);
        (*hash_ctl.as_mut_ptr()).hcxt = CurTransactionContext;
        (*pendingNotifies).hashtab = hash_create(
            c"Pending Notifies".as_ptr(),
            256,
            hash_ctl.as_ptr(),
            HASH_ELEM | HASH_FUNCTION | HASH_COMPARE | HASH_CONTEXT,
        );

        /* Create the unique channel name table */
        Assert!((*pendingNotifies).uniqueChannelHash.is_null());
        (*hash_ctl.as_mut_ptr()).keysize = NAMEDATALEN as Size;
        (*hash_ctl.as_mut_ptr()).entrysize = size_of::<ChannelName>();
        (*hash_ctl.as_mut_ptr()).hcxt = CurTransactionContext;
        (*pendingNotifies).uniqueChannelHash = hash_create(
            c"Pending Notify Channel Names".as_ptr(),
            64,
            hash_ctl.as_ptr(),
            HASH_ELEM | HASH_STRINGS | HASH_CONTEXT,
        );

        /* Insert all the already-existing events */
        foreach!(l, (*pendingNotifies).events, {
            let oldn: *mut Notification = *lfirst(l) as *mut Notification;
            let channel: *mut c_char = (&raw mut (*oldn).data).cast::<c_char>();
            let mut found: bool = false; /* set by hash_search */

            let _ = hash_search(
                (*pendingNotifies).hashtab,
                (&raw const oldn).cast::<c_void>(),
                HASH_ENTER,
                &raw mut found,
            );
            Assert!(!found);

            /* Add channel name to uniqueChannelHash; might be there already */
            let _ = hash_search(
                (*pendingNotifies).uniqueChannelHash,
                channel.cast::<c_void>(),
                HASH_ENTER,
                null_mut(),
            );
        });
    }

    /* Add new event to the list, in order */
    (*pendingNotifies).events = lappend((*pendingNotifies).events, n.cast::<c_void>());

    /* Add event to the hash tables if needed */
    if !(*pendingNotifies).hashtab.is_null() {
        let channel: *mut c_char = (&raw mut (*n).data).cast::<c_char>();
        let mut found: bool = false; /* set by hash_search */

        let _ = hash_search(
            (*pendingNotifies).hashtab,
            (&raw const n).cast::<c_void>(),
            HASH_ENTER,
            &raw mut found,
        );
        Assert!(!found);

        /* Add channel name to uniqueChannelHash; might be there already */
        let _ = hash_search(
            (*pendingNotifies).uniqueChannelHash,
            channel.cast::<c_void>(),
            HASH_ENTER,
            null_mut(),
        );
    }
}

/*
 * notification_hash: hash function for notification hash table
 *
 * The hash "keys" are pointers to Notification structs.
 */
unsafe extern "C" fn notification_hash(key: *const c_void, keysize: Size) -> uint32 {
    let k: *const Notification = *(key as *const *const Notification);

    Assert!(keysize == size_of::<*mut Notification>());
    /* We don't bother to include the payload's trailing null in the hash */
    DatumGetUInt32(hash_any(
        (&raw const (*k).data).cast::<c_uchar>(),
        (*k).channel_len as c_int + (*k).payload_len as c_int + 1,
    ))
}

/*
 * notification_match: match function to use with notification_hash
 */
unsafe extern "C" fn notification_match(
    key1: *const c_void,
    key2: *const c_void,
    keysize: Size,
) -> c_int {
    let k1: *const Notification = *(key1 as *const *const Notification);
    let k2: *const Notification = *(key2 as *const *const Notification);

    Assert!(keysize == size_of::<*mut Notification>());
    /* the int sum is converted to size_t, memcmp's parameter type */
    if (*k1).channel_len == (*k2).channel_len
        && (*k1).payload_len == (*k2).payload_len
        && memcmp(
            (&raw const (*k1).data).cast::<c_void>(),
            (&raw const (*k2).data).cast::<c_void>(),
            ((*k1).channel_len as c_int + (*k1).payload_len as c_int + 2) as usize,
        ) == 0
    {
        return 0; /* equal */
    }
    1 /* not equal */
}

/* Clear the pendingActions and pendingNotifies lists. */
unsafe fn ClearPendingActionsAndNotifies() {
    /*
     * Everything's allocated in either TopTransactionContext or the context
     * for the subtransaction to which it corresponds.  So, there's nothing to
     * do here except reset the pointers; the space will be reclaimed when the
     * contexts are deleted.
     */
    pendingActions = null_mut();
    pendingNotifies = null_mut();
    /* Also clear pendingListenActions, which is derived from pendingActions */
    pendingListenActions = null_mut();
}

/*
 * GUC check_hook for notify_buffers
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn check_notify_buffers(
    newval: *mut c_int,
    _extra: *mut *mut c_void,
    _source: GucSource,
) -> bool {
    check_slru_buffers(c"notify_buffers".as_ptr(), newval)
}
