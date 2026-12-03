/*-------------------------------------------------------------------------
 *
 * method_worker.rs
 *    AIO - perform AIO using worker processes
 *
 * IO workers consume IOs from a shared memory submission queue, run
 * traditional synchronous system calls, and perform the shared completion
 * handling immediately.  Client code submits most requests by pushing IOs
 * into the submission queue, and waits (if necessary) using condition
 * variables.  Some IOs cannot be performed in another process due to lack of
 * infrastructure for reopening the file, and must processed synchronously by
 * the client code when submitted.
 *
 * The pool of workers tries to stabilize at a size that can handle recently
 * seen variation in demand, within the configured limits.
 *
 * This method of AIO is available in all builds on all operating systems, and
 * is the default.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/storage/aio/method_worker.rs
 *
 * Ported from method_worker.c.
 *
 *-------------------------------------------------------------------------
 */

/*
 * The sigsetjmp() block of IoWorkerMain is sigsetjmp_block() (port/RULES.md,
 * section 7).  error_ioh and error_errno (volatile in the C) are written by
 * the rest of the function and read by the recovery code, so both closures
 * reach them through error_ioh_p and error_errno_p.  errcallback is pushed
 * onto error_context_stack before the block and its .arg is written by the
 * rest while error reporting may read it, so the closures reach it only
 * through errcallback_p, the pointer that was pushed.  idle_timeout_abs,
 * timeout_guc_used, cmd, hist_ios and hist_wakeups are used by the rest only;
 * the recovery code always ends in proc_exit(1), so the rest never runs
 * again after a jump and never reads a value carried across one.
 *
 * The submission queue's head and tail are uint32, advanced with
 * wrapping_add and masked with size - 1 (wrapping_sub), as the C's unsigned
 * arithmetic does.  sqes[] and workers[] are flexible array members,
 * addressed through pointers to their first element.
 */

use core::ffi::*;
use core::mem::{offset_of, size_of};
use core::ptr::{null_mut, read_volatile, write_volatile};

use pg_sys::libc::{CHAR_BIT, ENOENT, errno};
use pg_sys::*;

pg_check_decl!(pgaio_worker_pm_test_grow_signal_sent());
pg_check_decl!(pgaio_worker_pm_test_grow());
pg_check_decl!(pgaio_worker_pm_clear_grow_signal_sent());
pg_check_decl!(IoWorkerMain(_, _));
pg_check_decl!(pgaio_workers_enabled());

/*
 * Saturation for counters used to estimate wakeup:IO ratio.
 *
 * We maintain hist_wakeups for wakeups received and hist_ios for IOs
 * processed by each worker.  When either counter reaches this saturation
 * value, we divide both by two.  The result is an exponentially decaying
 * ratio of wakeups to IOs, with a very short memory.
 *
 * If a worker is itself experiencing useless wakeups, it assumes that
 * higher-numbered workers would experience even more, so it should end the
 * chain.
 */
const PGAIO_WORKER_WAKEUP_RATIO_SATURATE: c_int = 4;

/* Debugging support: show current IO and wakeups:ios statistics in ps. */
/* #define PGAIO_WORKER_SHOW_PS_INFO */

#[repr(C)]
struct PgAioWorkerSubmissionQueue {
    size: uint32,
    head: uint32,
    tail: uint32,
    sqes: [c_int; 0], /* FLEXIBLE_ARRAY_MEMBER */
}

/* the layout of the C's struct, as clang gives it on x86-64 and arm64 */
const _: () = assert!(size_of::<PgAioWorkerSubmissionQueue>() == 12);
const _: () = assert!(offset_of!(PgAioWorkerSubmissionQueue, size) == 0);
const _: () = assert!(offset_of!(PgAioWorkerSubmissionQueue, head) == 4);
const _: () = assert!(offset_of!(PgAioWorkerSubmissionQueue, tail) == 8);
const _: () = assert!(offset_of!(PgAioWorkerSubmissionQueue, sqes) == 12);

#[repr(C)]
struct PgAioWorkerSlot {
    proc_number: ProcNumber,
}

const _: () = assert!(size_of::<PgAioWorkerSlot>() == 4);

/*
 * Sets of worker IDs are held in a simple bitmap, accessed through functions
 * that provide a more readable abstraction.  If we wanted to support more
 * workers than that, the contention on the single queue would surely get too
 * high, so we might want to consider multiple pools instead of widening this.
 */
type PgAioWorkerSet = uint64;

/* #define PGAIO_WORKERSET_BITS (sizeof(PgAioWorkerSet) * CHAR_BIT): a size_t */
const PGAIO_WORKERSET_BITS: usize = size_of::<PgAioWorkerSet>() * CHAR_BIT as usize;

/* static_assert(PGAIO_WORKERSET_BITS >= MAX_IO_WORKERS, "too small"); */
const _: () = assert!(PGAIO_WORKERSET_BITS >= MAX_IO_WORKERS as usize, "too small");

#[repr(C)]
struct PgAioWorkerControl {
    /* Seen by postmaster */
    grow: bool,
    grow_signal_sent: bool,

    /* Protected by AioWorkerSubmissionQueueLock. */
    idle_workerset: PgAioWorkerSet,

    /* Protected by AioWorkerControlLock. */
    workerset: PgAioWorkerSet,
    nworkers: c_int,

    /* Protected by AioWorkerControlLock. */
    workers: [PgAioWorkerSlot; 0], /* FLEXIBLE_ARRAY_MEMBER */
}

/* the layout of the C's struct, as clang gives it on x86-64 and arm64 */
const _: () = assert!(size_of::<PgAioWorkerControl>() == 32);
const _: () = assert!(offset_of!(PgAioWorkerControl, grow) == 0);
const _: () = assert!(offset_of!(PgAioWorkerControl, grow_signal_sent) == 1);
const _: () = assert!(offset_of!(PgAioWorkerControl, idle_workerset) == 8);
const _: () = assert!(offset_of!(PgAioWorkerControl, workerset) == 16);
const _: () = assert!(offset_of!(PgAioWorkerControl, nworkers) == 24);
const _: () = assert!(offset_of!(PgAioWorkerControl, workers) == 28);

/*
 * static void pgaio_worker_shmem_request(void *arg);
 * static void pgaio_worker_shmem_init(void *arg);
 *
 * static bool pgaio_worker_needs_synchronous_execution(PgAioHandle *ioh);
 * static int	pgaio_worker_submit(uint16 num_staged_ios, PgAioHandle **staged_ios);
 */

/* the members the C's designated initializers leave out are NULL, zero, false */
#[unsafe(no_mangle)]
pub static pgaio_worker_ops: IoMethodOps = IoMethodOps {
    wait_on_fd_before_close: false,
    shmem_callbacks: ShmemCallbacks {
        flags: 0,
        request_fn: Some(pgaio_worker_shmem_request),
        init_fn: Some(pgaio_worker_shmem_init),
        attach_fn: None,
        opaque_arg: null_mut(),
    },
    init_backend: None,
    needs_synchronous_execution: Some(pgaio_worker_needs_synchronous_execution),
    submit: Some(pgaio_worker_submit),
    wait_one: None,
    check_one: None,
};

/* GUCs */
#[unsafe(no_mangle)]
pub static mut io_min_workers: c_int = 2;
#[unsafe(no_mangle)]
pub static mut io_max_workers: c_int = 8;
#[unsafe(no_mangle)]
pub static mut io_worker_idle_timeout: c_int = 60000;
#[unsafe(no_mangle)]
pub static mut io_worker_launch_interval: c_int = 100;

/* the variables have the types storage/aio_internal.h and storage/io_worker.h
 * declare */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*const IoMethodOps; 2] = [
            &raw const pg_sys::pgaio_worker_ops,
            &raw const pgaio_worker_ops,
        ];
        let _: [*mut c_int; 2] = [&raw mut pg_sys::io_min_workers, &raw mut io_min_workers];
        let _: [*mut c_int; 2] = [&raw mut pg_sys::io_max_workers, &raw mut io_max_workers];
        let _: [*mut c_int; 2] = [
            &raw mut pg_sys::io_worker_idle_timeout,
            &raw mut io_worker_idle_timeout,
        ];
        let _: [*mut c_int; 2] = [
            &raw mut pg_sys::io_worker_launch_interval,
            &raw mut io_worker_launch_interval,
        ];
    }
};

static mut io_worker_queue_size: c_int = 64;
static mut MyIoWorkerId: c_int = -1;
static mut io_worker_submission_queue: *mut PgAioWorkerSubmissionQueue = null_mut();
static mut io_worker_control: *mut PgAioWorkerControl = null_mut();

unsafe fn pgaio_workerset_initialize(set: *mut PgAioWorkerSet) {
    *set = 0;
}

unsafe fn pgaio_workerset_is_empty(set: *mut PgAioWorkerSet) -> bool {
    *set == 0
}

unsafe fn pgaio_workerset_singleton(worker: c_int) -> PgAioWorkerSet {
    Assert!(worker >= 0 && worker < MAX_IO_WORKERS);
    /* UINT64_C(1) << worker; worker is below MAX_IO_WORKERS (32) */
    (1 as uint64) << worker
}

unsafe fn pgaio_workerset_all(set: *mut PgAioWorkerSet) {
    /* UINT64_MAX >> (PGAIO_WORKERSET_BITS - MAX_IO_WORKERS), in size_t: 32 */
    *set = uint64::MAX >> (PGAIO_WORKERSET_BITS - MAX_IO_WORKERS as usize);
}

unsafe fn pgaio_workerset_subtract(set1: *mut PgAioWorkerSet, set2: *const PgAioWorkerSet) {
    *set1 &= !*set2;
}

unsafe fn pgaio_workerset_insert(set: *mut PgAioWorkerSet, worker: c_int) {
    Assert!(worker >= 0 && worker < MAX_IO_WORKERS);
    *set |= pgaio_workerset_singleton(worker);
}

unsafe fn pgaio_workerset_remove(set: *mut PgAioWorkerSet, worker: c_int) {
    Assert!(worker >= 0 && worker < MAX_IO_WORKERS);
    *set &= !pgaio_workerset_singleton(worker);
}

unsafe fn pgaio_workerset_remove_lte(set: *mut PgAioWorkerSet, worker: c_int) {
    Assert!(worker >= 0 && worker < MAX_IO_WORKERS);
    /* worker + 1 is at most MAX_IO_WORKERS (32) */
    *set &= (!(0 as PgAioWorkerSet)) << (worker + 1);
}

unsafe fn pgaio_workerset_get_highest(set: *mut PgAioWorkerSet) -> c_int {
    Assert!(!pgaio_workerset_is_empty(set));
    pg_leftmost_one_pos64(*set)
}

unsafe fn pgaio_workerset_get_lowest(set: *mut PgAioWorkerSet) -> c_int {
    Assert!(!pgaio_workerset_is_empty(set));
    pg_rightmost_one_pos64(*set)
}

unsafe fn pgaio_workerset_pop_lowest(set: *mut PgAioWorkerSet) -> c_int {
    let worker: c_int = pgaio_workerset_get_lowest(set);

    pgaio_workerset_remove(set, worker);
    worker
}

/*
 * The C defines the next two functions only under #ifdef
 * USE_ASSERT_CHECKING.  Their only callers are Asserts, which Assert!
 * compiles in every build and evaluates only when ASSERT_CHECKING is true, so
 * the functions are defined in every build.
 */
unsafe fn pgaio_workerset_contains(set: *mut PgAioWorkerSet, worker: c_int) -> bool {
    Assert!(worker >= 0 && worker < MAX_IO_WORKERS);
    (*set & pgaio_workerset_singleton(worker)) != 0
}

unsafe fn pgaio_workerset_count(set: *mut PgAioWorkerSet) -> c_int {
    pg_popcount64(*set)
}

unsafe extern "C" fn pgaio_worker_shmem_request(_arg: *mut c_void) {
    let mut size: usize;
    let queue_size: c_int;

    /* Round size up to next power of two so we can make a mask. */
    queue_size = pg_nextpower2_32(io_worker_queue_size as uint32) as c_int;

    /* size_t plus size_t times int, in size_t; queue_size is 64 */
    size = offset_of!(PgAioWorkerSubmissionQueue, sqes) + size_of::<c_int>() * queue_size as usize;
    /* the size_t is converted to the field's ssize_t */
    ShmemRequestStruct!(
        name: c"AioWorkerSubmissionQueue".as_ptr(),
        size: size as isize,
        ptr: (&raw mut io_worker_submission_queue).cast::<*mut c_void>(),
    );

    /* constants */
    size = offset_of!(PgAioWorkerControl, workers)
        + size_of::<PgAioWorkerSlot>() * MAX_IO_WORKERS as usize;
    ShmemRequestStruct!(
        name: c"AioWorkerControl".as_ptr(),
        size: size as isize,
        ptr: (&raw mut io_worker_control).cast::<*mut c_void>(),
    );
}

unsafe extern "C" fn pgaio_worker_shmem_init(_arg: *mut c_void) {
    let queue_size: c_int;

    /* Round size up like in pgaio_worker_shmem_request() */
    queue_size = pg_nextpower2_32(io_worker_queue_size as uint32) as c_int;

    (*io_worker_submission_queue).size = queue_size as uint32;
    (*io_worker_submission_queue).head = 0;
    (*io_worker_submission_queue).tail = 0;
    (*io_worker_control).grow = false;
    pgaio_workerset_initialize(&raw mut (*io_worker_control).workerset);
    pgaio_workerset_initialize(&raw mut (*io_worker_control).idle_workerset);

    let mut i: c_int = 0;
    while i < MAX_IO_WORKERS {
        /* io_worker_control->workers[i] */
        (*(&raw mut (*io_worker_control).workers)
            .cast::<PgAioWorkerSlot>()
            .add(i as usize))
        .proc_number = INVALID_PROC_NUMBER;
        i += 1;
    }
}

/*
 * Tell postmaster that we think a new worker is needed.
 */
unsafe fn pgaio_worker_request_grow() {
    /*
     * Suppress useless signaling if we already know that we're at the
     * maximum.  This uses an unlocked read of nworkers, but that's OK for
     * this heuristic purpose.
     */
    if (*io_worker_control).nworkers >= io_max_workers {
        return;
    }

    /* Already requested? */
    if (*io_worker_control).grow {
        return;
    }

    (*io_worker_control).grow = true;
    pg_memory_barrier();

    /*
     * If the postmaster has already been signaled, don't do it again until
     * the postmaster clears this flag.  There is no point in repeated signals
     * if grow is being set and cleared repeatedly while the postmaster is
     * waiting for io_worker_launch_interval, which it applies even to
     * canceled requests.
     */
    if (*io_worker_control).grow_signal_sent {
        return;
    }

    (*io_worker_control).grow_signal_sent = true;
    pg_memory_barrier();
    SendPostmasterSignal(PMSIGNAL_IO_WORKER_GROW);
}

/*
 * Cancel any request for a new worker, after observing an empty queue.
 */
unsafe fn pgaio_worker_cancel_grow() {
    if !(*io_worker_control).grow {
        return;
    }

    (*io_worker_control).grow = false;
    pg_memory_barrier();
}

/*
 * Called by the postmaster to check if a new worker has been requested (but
 * possibly canceled since).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgaio_worker_pm_test_grow_signal_sent() -> bool {
    pg_memory_barrier();
    !io_worker_control.is_null() && (*io_worker_control).grow_signal_sent
}

/*
 * Called by the postmaster to check if a new worker has been requested and
 * not canceled since.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgaio_worker_pm_test_grow() -> bool {
    pg_memory_barrier();
    !io_worker_control.is_null() && (*io_worker_control).grow
}

/*
 * Called by the postmaster to clear the request for a new worker.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgaio_worker_pm_clear_grow_signal_sent() {
    if io_worker_control.is_null() {
        return;
    }

    (*io_worker_control).grow = false;
    (*io_worker_control).grow_signal_sent = false;
    pg_memory_barrier();
}

unsafe fn pgaio_worker_choose_idle(only_workers_above: c_int) -> c_int {
    let mut workerset: PgAioWorkerSet;
    let worker: c_int;

    Assert!(LWLockHeldByMeInMode(
        AioWorkerSubmissionQueueLock(),
        LW_EXCLUSIVE
    ));

    workerset = (*io_worker_control).idle_workerset;
    if only_workers_above >= 0 {
        pgaio_workerset_remove_lte(&raw mut workerset, only_workers_above);
    }
    if pgaio_workerset_is_empty(&raw mut workerset) {
        return -1;
    }

    /* Find the lowest numbered idle worker and mark it not idle. */
    worker = pgaio_workerset_get_lowest(&raw mut workerset);
    pgaio_workerset_remove(&raw mut (*io_worker_control).idle_workerset, worker);

    worker
}

/*
 * Try to wake a worker by setting its latch, to tell it there are IOs to
 * process in the submission queue.
 */
unsafe fn pgaio_worker_wake(worker: c_int) {
    let proc_number: ProcNumber;

    /*
     * If the selected worker is concurrently exiting, then pgaio_worker_die()
     * had not yet removed it as of when we saw it in idle_workerset.  That's
     * OK, because it will wake all remaining workers to close wakeup-vs-exit
     * races: *someone* will see the queued IO.  If there are no workers
     * running, the postmaster will start a new one.
     */
    /* io_worker_control->workers[worker].proc_number */
    proc_number = (*(&raw mut (*io_worker_control).workers)
        .cast::<PgAioWorkerSlot>()
        .add(worker as usize))
    .proc_number;
    if proc_number != INVALID_PROC_NUMBER {
        SetLatch(&raw mut (*GetPGProcByNumber(proc_number)).procLatch);
    }
}

/*
 * Try to wake a set of workers.  Used on pool change, to close races
 * described in the callers.
 */
unsafe fn pgaio_workerset_wake(mut workerset: PgAioWorkerSet) {
    while !pgaio_workerset_is_empty(&raw mut workerset) {
        pgaio_worker_wake(pgaio_workerset_pop_lowest(&raw mut workerset));
    }
}

unsafe fn pgaio_worker_submission_queue_insert(ioh: *mut PgAioHandle) -> bool {
    pg_func!(pgaio_worker_submission_queue_insert);
    let queue: *mut PgAioWorkerSubmissionQueue;
    let new_head: uint32;

    Assert!(LWLockHeldByMeInMode(
        AioWorkerSubmissionQueueLock(),
        LW_EXCLUSIVE
    ));

    queue = io_worker_submission_queue;
    /* (queue->head + 1) & (queue->size - 1), in uint32 */
    new_head = (*queue).head.wrapping_add(1) & (*queue).size.wrapping_sub(1);
    if new_head == (*queue).tail {
        pgaio_debug!(
            DEBUG3,
            "io queue is full, at %u elements",
            (*io_worker_submission_queue).size
        );
        return false; /* full */
    }

    /* queue->sqes[queue->head] */
    *(&raw mut (*queue).sqes)
        .cast::<c_int>()
        .add((*queue).head as usize) = pgaio_io_get_id(ioh);
    (*queue).head = new_head;

    true
}

unsafe fn pgaio_worker_submission_queue_consume() -> c_int {
    let queue: *mut PgAioWorkerSubmissionQueue;
    let result: c_int;

    Assert!(LWLockHeldByMeInMode(
        AioWorkerSubmissionQueueLock(),
        LW_EXCLUSIVE
    ));

    queue = io_worker_submission_queue;
    if (*queue).tail == (*queue).head {
        return -1; /* empty */
    }

    /* queue->sqes[queue->tail] */
    result = *(&raw const (*queue).sqes)
        .cast::<c_int>()
        .add((*queue).tail as usize);
    /* (queue->tail + 1) & (queue->size - 1), in uint32 */
    (*queue).tail = (*queue).tail.wrapping_add(1) & (*queue).size.wrapping_sub(1);

    result
}

unsafe fn pgaio_worker_submission_queue_depth() -> uint32 {
    let mut head: uint32;
    let tail: uint32;

    Assert!(LWLockHeldByMeInMode(
        AioWorkerSubmissionQueueLock(),
        LW_EXCLUSIVE
    ));

    head = (*io_worker_submission_queue).head;
    tail = (*io_worker_submission_queue).tail;

    if tail > head {
        head = head.wrapping_add((*io_worker_submission_queue).size);
    }

    Assert!(head >= tail);

    head.wrapping_sub(tail)
}

unsafe extern "C" fn pgaio_worker_needs_synchronous_execution(ioh: *mut PgAioHandle) -> bool {
    !IsUnderPostmaster
        || ((*ioh).flags as c_int & PGAIO_HF_REFERENCES_LOCAL as c_int) != 0
        || !pgaio_io_can_reopen(ioh)
}

unsafe extern "C" fn pgaio_worker_submit(
    num_staged_ios: uint16,
    staged_ios: *mut *mut PgAioHandle,
) -> c_int {
    let mut synchronous_ios: *mut *mut PgAioHandle = null_mut();
    let mut nsync: c_int = 0;
    #[allow(unused_assignments)] /* the C's initializer, never read */ let mut worker: c_int = -1;

    Assert!(num_staged_ios as c_int <= PGAIO_SUBMIT_BATCH_SIZE);

    let mut i: c_int = 0;
    while i < num_staged_ios as c_int {
        pgaio_io_prepare_submit(*staged_ios.add(i as usize));
        i += 1;
    }

    if LWLockConditionalAcquire(AioWorkerSubmissionQueueLock(), LW_EXCLUSIVE) {
        let mut i: c_int = 0;
        while i < num_staged_ios as c_int {
            Assert!(!pgaio_worker_needs_synchronous_execution(
                *staged_ios.add(i as usize)
            ));
            if !pgaio_worker_submission_queue_insert(*staged_ios.add(i as usize)) {
                /*
                 * Do the rest synchronously. If the queue is full, give up
                 * and do the rest synchronously. We're holding an exclusive
                 * lock on the queue so nothing can consume entries.
                 */
                synchronous_ios = staged_ios.add(i as usize);
                /* uint16 promoted to int; i is at most num_staged_ios */
                nsync = num_staged_ios as c_int - i;

                break;
            }
            i += 1;
        }
        /* Choose one worker to wake for this batch. */
        worker = pgaio_worker_choose_idle(-1);
        LWLockRelease(AioWorkerSubmissionQueueLock());

        /* Wake up chosen worker.  It will wake peers if necessary. */
        if worker != -1 {
            pgaio_worker_wake(worker);
        }
    } else {
        /* do everything synchronously, no wakeup needed */
        synchronous_ios = staged_ios;
        nsync = num_staged_ios as c_int;
    }

    /* Run whatever is left synchronously. */
    if nsync > 0 {
        let mut i: c_int = 0;
        while i < nsync {
            pgaio_io_perform_synchronously(*synchronous_ios.add(i as usize));
            i += 1;
        }
    }

    num_staged_ios as c_int
}

/*
 * on_shmem_exit() callback that releases the worker's slot in
 * io_worker_control.
 */
unsafe extern "C" fn pgaio_worker_die(_code: c_int, _arg: Datum) {
    let notify_set: PgAioWorkerSet;

    LWLockAcquire(AioWorkerSubmissionQueueLock(), LW_EXCLUSIVE);
    pgaio_workerset_remove(&raw mut (*io_worker_control).idle_workerset, MyIoWorkerId);
    LWLockRelease(AioWorkerSubmissionQueueLock());

    LWLockAcquire(AioWorkerControlLock(), LW_EXCLUSIVE);
    /* io_worker_control->workers[MyIoWorkerId] */
    Assert!(
        (*(&raw mut (*io_worker_control).workers)
            .cast::<PgAioWorkerSlot>()
            .add(MyIoWorkerId as usize))
        .proc_number
            == MyProcNumber
    );
    (*(&raw mut (*io_worker_control).workers)
        .cast::<PgAioWorkerSlot>()
        .add(MyIoWorkerId as usize))
    .proc_number = INVALID_PROC_NUMBER;
    Assert!(pgaio_workerset_contains(
        &raw mut (*io_worker_control).workerset,
        MyIoWorkerId
    ));
    pgaio_workerset_remove(&raw mut (*io_worker_control).workerset, MyIoWorkerId);
    notify_set = (*io_worker_control).workerset;
    Assert!((*io_worker_control).nworkers > 0);
    (*io_worker_control).nworkers = (*io_worker_control).nworkers.wrapping_sub(1);
    Assert!(
        pgaio_workerset_count(&raw mut (*io_worker_control).workerset)
            == (*io_worker_control).nworkers
    );
    LWLockRelease(AioWorkerControlLock());

    /*
     * Notify other workers on pool change.  This allows the new highest
     * worker to know that it is now the one that can time out, and closes a
     * wakeup-loss race described in pgaio_worker_wake().
     */
    pgaio_workerset_wake(notify_set);
}

/*
 * Register the worker in shared memory, assign MyIoWorkerId and register a
 * shutdown callback to release registration.
 */
unsafe fn pgaio_worker_register() {
    pg_func!(pgaio_worker_register);
    let mut free_workerset: PgAioWorkerSet = 0; /* uninitialized in the C */
    let mut old_workerset: PgAioWorkerSet;

    MyIoWorkerId = -1;

    LWLockAcquire(AioWorkerControlLock(), LW_EXCLUSIVE);
    /* Find lowest unused worker ID. */
    pgaio_workerset_all(&raw mut free_workerset);
    pgaio_workerset_subtract(
        &raw mut free_workerset,
        &raw const (*io_worker_control).workerset,
    );
    if !pgaio_workerset_is_empty(&raw mut free_workerset) {
        MyIoWorkerId = pgaio_workerset_get_lowest(&raw mut free_workerset);
    }
    if MyIoWorkerId == -1 {
        elog!(ERROR, "couldn't find a free worker ID");
    }

    /* io_worker_control->workers[MyIoWorkerId] */
    Assert!(
        (*(&raw mut (*io_worker_control).workers)
            .cast::<PgAioWorkerSlot>()
            .add(MyIoWorkerId as usize))
        .proc_number
            == INVALID_PROC_NUMBER
    );
    (*(&raw mut (*io_worker_control).workers)
        .cast::<PgAioWorkerSlot>()
        .add(MyIoWorkerId as usize))
    .proc_number = MyProcNumber;

    old_workerset = (*io_worker_control).workerset;
    Assert!(!pgaio_workerset_contains(
        &raw mut old_workerset,
        MyIoWorkerId
    ));
    pgaio_workerset_insert(&raw mut (*io_worker_control).workerset, MyIoWorkerId);
    (*io_worker_control).nworkers = (*io_worker_control).nworkers.wrapping_add(1);
    Assert!((*io_worker_control).nworkers <= MAX_IO_WORKERS);
    Assert!(
        pgaio_workerset_count(&raw mut (*io_worker_control).workerset)
            == (*io_worker_control).nworkers
    );
    LWLockRelease(AioWorkerControlLock());

    /*
     * Notify other workers on pool change.  If we were the highest worker,
     * this allows the new highest worker to know that it can time out.
     */
    pgaio_workerset_wake(old_workerset);

    on_shmem_exit(Some(pgaio_worker_die), 0 as Datum);
}

unsafe extern "C" fn pgaio_worker_error_callback(arg: *mut c_void) {
    let owner: ProcNumber;
    let owner_proc: *mut PGPROC;
    let owner_pid: int32;
    let ioh: *mut PgAioHandle = arg as *mut PgAioHandle;

    if ioh.is_null() {
        return;
    }

    Assert!((*ioh).owner_procno != MyProcNumber);
    Assert!(MyBackendType == B_IO_WORKER);

    owner = (*ioh).owner_procno;
    owner_proc = GetPGProcByNumber(owner);
    owner_pid = (*owner_proc).pid;

    errcontext!(
        "I/O worker executing I/O on behalf of process %d",
        owner_pid
    );
}

/*
 * Check if this backend is allowed to time out, and thus should use a
 * non-infinite sleep time.  Only the highest-numbered worker is allowed to
 * time out, and only if the pool is above io_min_workers.  Serializing
 * timeouts keeps IDs in a range 0..N without gaps, and avoids undershooting
 * io_min_workers.
 *
 * The result is only instantaneously true and may be temporarily inconsistent
 * in different workers around transitions, but all workers are woken up on
 * pool size or GUC changes making the result eventually consistent.
 */
#[allow(clippy::needless_bool)] /* the C ends with if (...) return false; return true; */
unsafe fn pgaio_worker_can_timeout() -> bool {
    let mut workerset: PgAioWorkerSet;

    if MyIoWorkerId < io_min_workers {
        return false;
    }

    /* Serialize against pool size changes. */
    LWLockAcquire(AioWorkerControlLock(), LW_SHARED);
    workerset = (*io_worker_control).workerset;
    LWLockRelease(AioWorkerControlLock());

    if MyIoWorkerId != pgaio_workerset_get_highest(&raw mut workerset) {
        return false;
    }

    true
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn IoWorkerMain(_startup_data: *const c_void, _startup_data_len: usize) {
    pg_func!(IoWorkerMain);
    /* sigjmp_buf local_sigjmp_buf: in sigsetjmp_block() */
    let mut idle_timeout_abs: TimestampTz = 0;
    let mut timeout_guc_used: c_int = 0;
    let mut error_ioh: *mut PgAioHandle = null_mut(); /* PgAioHandle *volatile in the C */
    let mut errcallback: ErrorContextCallback = core::mem::zeroed(); /* = {0} */
    let mut error_errno: c_int = 0; /* volatile int in the C */
    let mut cmd: [c_char; 128] = [0; 128]; /* uninitialized in the C */
    let mut hist_ios: c_int = 0;
    let mut hist_wakeups: c_int = 0;

    AuxiliaryProcessMainCommon();

    pqsignal(SIGHUP, Some(SignalHandlerForConfigReload));
    pqsignal(SIGINT, Some(die)); /* to allow manually triggering worker restart */

    /*
     * Ignore SIGTERM, will get explicit shutdown via SIGUSR2 later in the
     * shutdown sequence, similar to checkpointer.
     */
    pqsignal(SIGTERM, PG_SIG_IGN());
    /* SIGQUIT handler was already set up by InitPostmasterChild */
    pqsignal(SIGALRM, PG_SIG_IGN());
    pqsignal(SIGPIPE, PG_SIG_IGN());
    pqsignal(SIGUSR1, Some(procsignal_sigusr1_handler));
    pqsignal(SIGUSR2, Some(SignalHandlerForShutdownRequest));

    /* also registers a shutdown callback to unregister */
    pgaio_worker_register();

    sprintf!((&raw mut cmd).cast::<c_char>(), "%d", MyIoWorkerId);
    set_ps_display((&raw const cmd).cast::<c_char>());

    errcallback.callback = Some(pgaio_worker_error_callback);
    errcallback.previous = error_context_stack;
    /* used only through this pointer from here on (RULES.md section 7) */
    let errcallback_p: *mut ErrorContextCallback = &raw mut errcallback;
    error_context_stack = errcallback_p;

    let error_ioh_p: *mut *mut PgAioHandle = &raw mut error_ioh;
    let error_errno_p: *mut c_int = &raw mut error_errno;

    /* see PostgresMain() */
    sigsetjmp_block(
        || {
            error_context_stack = null_mut();
            HOLD_INTERRUPTS();

            EmitErrorReport();

            /*
             * In the - very unlikely - case that the IO failed in a way that
             * raises an error we need to mark the IO as failed.
             *
             * Need to do just enough error recovery so that we can mark the IO as
             * failed and then exit (postmaster will start a new worker).
             */
            LWLockReleaseAll();

            if !(*error_ioh_p).is_null() {
                /* should never fail without setting error_errno */
                Assert!(*error_errno_p != 0);

                *errno() = *error_errno_p;

                START_CRIT_SECTION();
                pgaio_io_process_completion(*error_ioh_p, (*error_errno_p).wrapping_neg());
                END_CRIT_SECTION();
            }

            proc_exit(1);
        },
        || {
            /* We can now handle ereport(ERROR) */
            /* PG_exception_stack = &local_sigjmp_buf; (sigsetjmp_block's) */

            sigprocmask(SIG_SETMASK, &raw const UnBlockSig, null_mut());

            while read_volatile(&raw const ShutdownRequestPending) == 0 {
                let io_index: uint32;
                let mut worker: c_int = -1;
                let mut queue_depth: c_int = 0;
                let mut maybe_grow: bool = false;

                /*
                 * Try to get a job to do.
                 *
                 * The lwlock acquisition also provides the necessary memory barrier
                 * to ensure that we don't see an outdated data in the handle.
                 */
                LWLockAcquire(AioWorkerSubmissionQueueLock(), LW_EXCLUSIVE);
                /*
                 * (io_index = pgaio_worker_submission_queue_consume()) == -1: the
                 * int result is converted to uint32, and so is the -1 it is
                 * compared with
                 */
                io_index = pgaio_worker_submission_queue_consume() as uint32;
                if io_index == -1_i32 as uint32 {
                    /* Nothing to do.  Mark self idle. */
                    pgaio_workerset_insert(
                        &raw mut (*io_worker_control).idle_workerset,
                        MyIoWorkerId,
                    );
                } else {
                    /* Got one.  Clear idle flag. */
                    pgaio_workerset_remove(
                        &raw mut (*io_worker_control).idle_workerset,
                        MyIoWorkerId,
                    );

                    /*
                     * See if we should wake up a higher numbered peer.  Only do that
                     * if this worker is not receiving spurious wakeups itself.  The
                     * intention is create a frontier beyond which idle workers stay
                     * asleep.
                     *
                     * This heuristic tries to discover the useful wakeup propagation
                     * chain length when IOs are very fast and workers wake up to find
                     * that all IOs have already been taken.
                     *
                     * If we chose not to wake a worker when we ideally should have,
                     * then the ratio will soon change to correct that.
                     */
                    if hist_wakeups <= hist_ios {
                        /* the uint32 depth is converted to int */
                        queue_depth = pgaio_worker_submission_queue_depth() as c_int;
                        if queue_depth > 0 {
                            /* Choose a worker higher than me to wake. */
                            worker = pgaio_worker_choose_idle(MyIoWorkerId);
                            if worker == -1 {
                                maybe_grow = true;
                            }
                        }
                    }
                }
                LWLockRelease(AioWorkerSubmissionQueueLock());

                /* Propagate wakeups. */
                if worker != -1 {
                    pgaio_worker_wake(worker);
                } else if maybe_grow {
                    /*
                     * We know there was at least one more item in the queue, and we
                     * failed to find a higher-numbered idle worker to wake.  Now we
                     * decide if we should try to start one more worker.
                     *
                     * We do this with a simple heuristic: is the queue depth greater
                     * than the current number of workers?
                     *
                     * Consider the following situations:
                     *
                     * 1. The queue depth is constantly increasing, because IOs are
                     * arriving faster than they can possibly be serviced.  It doesn't
                     * matter much which threshold we choose, as we will surely hit
                     * it.  Crossing the current worker count is a useful signal
                     * because it's clearly too deep to avoid queuing latency already,
                     * but still leaves a small window of opportunity to improve the
                     * situation before the queue overflows.
                     *
                     * 2. The worker pool is keeping up, no latency is being
                     * introduced and an extra worker would be a waste of resources.
                     * Queue depth distributions tend to be heavily skewed, with long
                     * tails of low probability spikes (due to submission clustering,
                     * scheduling, jitter, stalls, noisy neighbors, etc).  We want a
                     * number that is very unlikely to be triggered by an outlier, and
                     * we bet that an exponential or similar distribution whose
                     * outliers never reach this threshold must be almost entirely
                     * concentrated at the low end.  If we do see a spike as big as
                     * the worker count, we take it as a signal that the distribution
                     * is surely too wide.
                     *
                     * On its own, this is an extremely crude signal.  When combined
                     * with the wakeup propagation test that precedes it (but on its
                     * own tends to overshoot) and io_worker_launch_interval, the
                     * result is that we gradually test each pool size until we find
                     * one that doesn't trigger further expansion, and then hold it
                     * for at least io_worker_idle_timeout.
                     *
                     * XXX Perhaps ideas from queueing theory or control theory could
                     * do a better job of this.
                     */

                    /* Read nworkers without lock for this heuristic purpose. */
                    if queue_depth > (*io_worker_control).nworkers {
                        pgaio_worker_request_grow();
                    }
                }

                if io_index != -1_i32 as uint32 {
                    #[allow(unused_assignments)] /* the C's initializer, never read */
                    let mut ioh: *mut PgAioHandle = null_mut();

                    /* Cancel timeout and update wakeup:work ratio. */
                    idle_timeout_abs = 0;
                    /* hist_ios is below PGAIO_WORKER_WAKEUP_RATIO_SATURATE here */
                    hist_ios += 1;
                    if hist_ios == PGAIO_WORKER_WAKEUP_RATIO_SATURATE {
                        hist_wakeups /= 2;
                        hist_ios /= 2;
                    }

                    ioh = (*pgaio_ctl).io_handles.add(io_index as usize);
                    *error_ioh_p = ioh;
                    (*errcallback_p).arg = ioh as *mut c_void;

                    pgaio_debug_io!(
                        DEBUG4,
                        ioh,
                        "io %-10d|op %-5s|target %-4s|state %-16s: worker %d processing IO",
                        MyIoWorkerId
                    );

                    /*
                     * Prevent interrupts between pgaio_io_reopen() and
                     * pgaio_io_perform_synchronously() that otherwise could lead to
                     * the FD getting closed in that window.
                     */
                    HOLD_INTERRUPTS();

                    /*
                     * It's very unlikely, but possible, that reopen fails. E.g. due
                     * to memory allocations failing or file permissions changing or
                     * such.  In that case we need to fail the IO.
                     *
                     * There's not really a good errno we can report here.
                     */
                    *error_errno_p = ENOENT;
                    pgaio_io_reopen(ioh);

                    /*
                     * To be able to exercise the reopen-fails path, allow injection
                     * points to trigger a failure at this point.
                     */
                    INJECTION_POINT(c"aio-worker-after-reopen".as_ptr(), ioh as *mut c_void);

                    *error_errno_p = 0;
                    *error_ioh_p = null_mut();

                    /*
                     * As part of IO completion the buffer will be marked as NOACCESS,
                     * until the buffer is pinned again - which never happens in io
                     * workers. Therefore the next time there is IO for the same
                     * buffer, the memory will be considered inaccessible. To avoid
                     * that, explicitly allow access to the memory before reading data
                     * into it.
                     */
                    #[cfg(USE_VALGRIND)]
                    {
                        let mut iov: *mut iovec = null_mut(); /* uninitialized in the C */
                        let iov_length: uint16 =
                            pgaio_io_get_iovec_length(ioh, &raw mut iov) as uint16;

                        let mut i: c_int = 0;
                        while i < iov_length as c_int {
                            VALGRIND_MAKE_MEM_UNDEFINED(
                                (*iov.add(i as usize)).iov_base,
                                (*iov.add(i as usize)).iov_len,
                            );
                            i += 1;
                        }
                    }

                    #[cfg(PGAIO_WORKER_SHOW_PS_INFO)]
                    {
                        let description: *mut c_char = pgaio_io_get_target_description(ioh);

                        sprintf!(
                            (&raw mut cmd).cast::<c_char>(),
                            "%d: [%s] %s",
                            MyIoWorkerId,
                            pgaio_io_get_op_name(ioh),
                            description
                        );
                        pfree(description as *mut c_void);
                        set_ps_display((&raw const cmd).cast::<c_char>());
                    }

                    /*
                     * We don't expect this to ever fail with ERROR or FATAL, no need
                     * to keep error_ioh set to the IO.
                     * pgaio_io_perform_synchronously() contains a critical section to
                     * ensure we don't accidentally fail.
                     */
                    pgaio_io_perform_synchronously(ioh);

                    RESUME_INTERRUPTS();
                    (*errcallback_p).arg = null_mut();
                } else {
                    let timeout_ms: c_int;

                    /* Cancel new worker request if pending. */
                    pgaio_worker_cancel_grow();

                    /* Compute the remaining allowed idle time. */
                    if io_worker_idle_timeout == -1 {
                        /* Never time out. */
                        timeout_ms = -1;
                    } else {
                        let now: TimestampTz = GetCurrentTimestamp();

                        /* If the GUC changes, reset timer. */
                        if idle_timeout_abs != 0 && io_worker_idle_timeout != timeout_guc_used {
                            idle_timeout_abs = 0;
                        }

                        /* Only the highest-numbered worker can time out. */
                        if pgaio_worker_can_timeout() {
                            if idle_timeout_abs == 0 {
                                /*
                                 * I have just been promoted to the timeout worker, or
                                 * the GUC changed.  Compute new absolute time from
                                 * now.
                                 */
                                idle_timeout_abs = TimestampTzPlusMilliseconds(
                                    now,
                                    io_worker_idle_timeout as int64,
                                );
                                timeout_guc_used = io_worker_idle_timeout;
                            }
                            /* the long result is converted to int */
                            timeout_ms =
                                TimestampDifferenceMilliseconds(now, idle_timeout_abs) as c_int;
                        } else {
                            /* No timeout for me. */
                            idle_timeout_abs = 0;
                            timeout_ms = -1;
                        }
                    }

                    #[cfg(PGAIO_WORKER_SHOW_PS_INFO)]
                    {
                        sprintf!(
                            (&raw mut cmd).cast::<c_char>(),
                            "%d: idle, wakeups:ios = %d:%d",
                            MyIoWorkerId,
                            hist_wakeups,
                            hist_ios
                        );
                        set_ps_display((&raw const cmd).cast::<c_char>());
                    }

                    /* the int timeout is converted to long */
                    if WaitLatch(
                        MyLatch,
                        WL_LATCH_SET | WL_EXIT_ON_PM_DEATH | WL_TIMEOUT,
                        timeout_ms as c_long,
                        WAIT_EVENT_IO_WORKER_MAIN as uint32,
                    ) == WL_TIMEOUT
                    {
                        /* WL_TIMEOUT */
                        if pgaio_worker_can_timeout() {
                            if GetCurrentTimestamp() >= idle_timeout_abs {
                                break;
                            }
                        }
                    } else {
                        /* WL_LATCH_SET */
                        /* hist_wakeups is below PGAIO_WORKER_WAKEUP_RATIO_SATURATE here */
                        hist_wakeups += 1;
                        if hist_wakeups == PGAIO_WORKER_WAKEUP_RATIO_SATURATE {
                            hist_wakeups /= 2;
                            hist_ios /= 2;
                        }
                    }
                    ResetLatch(MyLatch);
                }

                CHECK_FOR_INTERRUPTS();

                if read_volatile(&raw const ConfigReloadPending) != 0 {
                    write_volatile(&raw mut ConfigReloadPending, false as sig_atomic_t);
                    ProcessConfigFile(PGC_SIGHUP);

                    /* If io_max_workers has been decreased, exit highest first. */
                    if MyIoWorkerId >= io_max_workers {
                        break;
                    }
                }
            }

            error_context_stack = (*errcallback_p).previous;
            proc_exit(0);
        },
    );
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgaio_workers_enabled() -> bool {
    io_method == IOMETHOD_WORKER as c_int
}
