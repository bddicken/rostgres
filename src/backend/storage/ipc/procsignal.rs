/*-------------------------------------------------------------------------
 *
 * procsignal.rs
 *	  Routines for interprocess signaling
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/storage/ipc/procsignal.rs
 *
 * Ported from procsignal.c.
 *
 *-------------------------------------------------------------------------
 */

/*
 * pss_signalFlags is `volatile sig_atomic_t` in the C, and the C reaches
 * slots through `volatile ProcSignalSlot *` in SendProcSignal,
 * EmitProcSignalBarrier and CheckProcSignal: there every access to a plain
 * field (pss_signalFlags) is a read_volatile or a write_volatile.  The
 * atomics are the port/atomics.h twins, whose plain reads and writes are
 * volatile accesses already; the spinlock twins are compiler barriers, as in
 * the C.  ProcSignalBarrierPending and InterruptPending are volatile
 * sig_atomic_t (miscadmin.h).
 *
 * ProcSignalBarrierPending's PG_TRY (port/RULES.md, section 7): the body
 * writes `flags` (volatile in the C) and `success`; the handler reads
 * `flags`, the code after the block reads `success`.  Both are initialized
 * before the closure, which is not a move closure, and no &mut to either
 * reaches a function.
 *
 * The slots are reached through psh_slot_at(), which computes the element's
 * address as the C's subscript does, without a bounds check.
 *
 * NON_EXEC_STATIC ProcSignal is a static here, and exported under
 * EXEC_BACKEND as the C does; storage/procsignal.h then declares it with the
 * opaque ProcSignalHeader, of which this file's struct is the definition.
 *
 * #ifdef HAVE_SETSID is a cfg of the same name (manual_cfgs.h).
 */

use core::ffi::*;
use core::mem::{offset_of, size_of};
use core::ptr::{null_mut, read_volatile, write_volatile};

use pg_sys::libc::{ESRCH, errno, memcpy};
use pg_sys::*;

pg_check_decl!(ProcSignalInit(_, _));
pg_check_decl!(SendProcSignal(_, _, _));
pg_check_decl!(EmitProcSignalBarrier(_));
pg_check_decl!(WaitForProcSignalBarrier(_));
pg_check_decl!(ProcessProcSignalBarrier());
pg_check_decl!(procsignal_sigusr1_handler(_, _));
pg_check_decl!(SendCancelRequest(_, _, _));

/*
 * The SIGUSR1 signal is multiplexed to support signaling multiple event
 * types. The specific reason is communicated via flags in shared memory.
 * We keep a boolean flag for each possible "reason", so that different
 * reasons can be signaled to a process concurrently.  (However, if the same
 * reason is signaled more than once nearly simultaneously, the process may
 * observe it only once.)
 *
 * Each process that wants to receive signals registers its process ID
 * in the ProcSignalSlots array. The array is indexed by ProcNumber to make
 * slot allocation simple, and to avoid having to search the array when you
 * know the ProcNumber of the process you're signaling.  (We do support
 * signaling without ProcNumber, but it's a bit less efficient.)
 *
 * The fields in each slot are protected by a spinlock, pss_mutex. pss_pid can
 * also be read without holding the spinlock, as a quick preliminary check
 * when searching for a particular PID in the array.
 *
 * pss_signalFlags are intended to be set in cases where we don't need to
 * keep track of whether or not the target process has handled the signal,
 * but sometimes we need confirmation, as when making a global state change
 * that cannot be considered complete until all backends have taken notice
 * of it. For such use cases, we set a bit in pss_barrierCheckMask and then
 * increment the current "barrier generation"; when the new barrier generation
 * (or greater) appears in the pss_barrierGeneration flag of every process,
 * we know that the message has been received everywhere.
 */
#[repr(C)]
struct ProcSignalSlot {
    pss_pid: pg_atomic_uint32,
    pss_cancel_key_len: c_int, /* 0 means no cancellation is possible */
    pss_cancel_key: [uint8; MAX_CANCEL_KEY_LENGTH as usize],
    pss_signalFlags: [sig_atomic_t; NUM_PROCSIGNALS as usize], /* volatile in the C */
    pss_mutex: slock_t,                                        /* protects the above fields */

    /* Barrier-related fields (not protected by pss_mutex) */
    pss_barrierGeneration: pg_atomic_uint64,
    pss_barrierCheckMask: pg_atomic_uint32,
    pss_barrierCV: ConditionVariable,
}

/* the layout of the C's struct (checked against the C with offsetof) */
const _: () = assert!(size_of::<ProcSignalSlot>() == 112);
const _: () = assert!(offset_of!(ProcSignalSlot, pss_pid) == 0);
const _: () = assert!(offset_of!(ProcSignalSlot, pss_cancel_key_len) == 4);
const _: () = assert!(offset_of!(ProcSignalSlot, pss_cancel_key) == 8);
const _: () = assert!(offset_of!(ProcSignalSlot, pss_signalFlags) == 40);
const _: () = assert!(offset_of!(ProcSignalSlot, pss_mutex) == 80);
const _: () = assert!(offset_of!(ProcSignalSlot, pss_barrierGeneration) == 88);
const _: () = assert!(offset_of!(ProcSignalSlot, pss_barrierCheckMask) == 96);
const _: () = assert!(offset_of!(ProcSignalSlot, pss_barrierCV) == 100);

/*
 * Information that is global to the entire ProcSignal system can be stored
 * here.
 *
 * psh_barrierGeneration is the highest barrier generation in existence.
 */
#[repr(C)]
struct ProcSignalHeader {
    psh_barrierGeneration: pg_atomic_uint64,
    psh_slot: [ProcSignalSlot; 0],
}

/* the layout of the C's struct (checked against the C with offsetof) */
const _: () = assert!(size_of::<ProcSignalHeader>() == 8);
const _: () = assert!(offset_of!(ProcSignalHeader, psh_barrierGeneration) == 0);
const _: () = assert!(offset_of!(ProcSignalHeader, psh_slot) == 8);

/* &ProcSignal->psh_slot[i] */
#[inline(always)]
unsafe fn psh_slot_at(i: c_int) -> *mut ProcSignalSlot {
    (&raw mut (*ProcSignal).psh_slot)
        .cast::<ProcSignalSlot>()
        .offset(i as isize)
}

/*
 * We reserve a slot for each possible ProcNumber, plus one for each
 * possible auxiliary process type.  (This scheme assumes there is not
 * more than one of any auxiliary process type at a time, except for
 * IO workers.)
 */
#[allow(non_snake_case)]
#[inline(always)]
unsafe fn NumProcSignalSlots() -> c_int {
    /* MaxBackends is at most MAX_BACKENDS (2^18 - 1): no overflow */
    MaxBackends + NUM_AUXILIARY_PROCS
}

/* Check whether the relevant type bit is set in the flags. */
/* #define BARRIER_SHOULD_CHECK(flags, type) (unused in the C) */

/* Clear the relevant type bit from the flags. */
/* #define BARRIER_CLEAR_BIT(flags, type) ((flags) &= ~(((uint32) 1) << (uint32) (type))) */

/*
 * static void ProcSignalShmemRequest(void *arg);
 * static void ProcSignalShmemInit(void *arg);
 */

#[unsafe(no_mangle)]
pub static ProcSignalShmemCallbacks: ShmemCallbacks = ShmemCallbacks {
    flags: 0,
    request_fn: Some(ProcSignalShmemRequest),
    init_fn: Some(ProcSignalShmemInit),
    attach_fn: None,
    opaque_arg: null_mut(),
};

/* ProcSignalShmemCallbacks has the type storage/subsystems.h declares */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*const ShmemCallbacks; 2] = [
            &raw const pg_sys::ProcSignalShmemCallbacks,
            &raw const ProcSignalShmemCallbacks,
        ];
    }
};

/* NON_EXEC_STATIC ProcSignalHeader *ProcSignal = NULL; */
#[cfg(EXEC_BACKEND)]
#[unsafe(no_mangle)]
pub static mut ProcSignal: *mut ProcSignalHeader = null_mut();
#[cfg(not(EXEC_BACKEND))]
static mut ProcSignal: *mut ProcSignalHeader = null_mut();

static mut MyProcSignalSlot: *mut ProcSignalSlot = null_mut();

/*
 * static bool CheckProcSignal(ProcSignalReason reason);
 * static void CleanupProcSignalState(int status, Datum arg);
 * static void ResetProcSignalBarrierBits(uint32 flags);
 */

/*
 * ProcSignalShmemRequest
 *		Register ProcSignal's shared memory needs at postmaster startup
 */
unsafe extern "C" fn ProcSignalShmemRequest(_arg: *mut c_void) {
    let mut size: Size;

    /* NumProcSignalSlots, an int, converted to Size for mul_size() */
    size = mul_size(NumProcSignalSlots() as Size, size_of::<ProcSignalSlot>());
    size = add_size(size, offset_of!(ProcSignalHeader, psh_slot));

    /* the Size is converted to the field's ssize_t */
    ShmemRequestStruct!(
        name: c"ProcSignal".as_ptr(),
        size: size as isize,
        ptr: (&raw mut ProcSignal).cast::<*mut c_void>(),
    );
}

unsafe extern "C" fn ProcSignalShmemInit(_arg: *mut c_void) {
    pg_atomic_init_u64(&raw mut (*ProcSignal).psh_barrierGeneration, 0);

    let mut i: c_int = 0;
    while i < NumProcSignalSlots() {
        let slot: *mut ProcSignalSlot = psh_slot_at(i);

        SpinLockInit(&raw mut (*slot).pss_mutex);
        pg_atomic_init_u32(&raw mut (*slot).pss_pid, 0);
        (*slot).pss_cancel_key_len = 0;
        MemSet(
            (&raw mut (*slot).pss_signalFlags).cast::<sig_atomic_t>(),
            0,
            size_of::<[sig_atomic_t; NUM_PROCSIGNALS as usize]>(),
        );
        pg_atomic_init_u64(&raw mut (*slot).pss_barrierGeneration, PG_UINT64_MAX);
        pg_atomic_init_u32(&raw mut (*slot).pss_barrierCheckMask, 0);
        ConditionVariableInit(&raw mut (*slot).pss_barrierCV);
        i += 1;
    }
}

/*
 * ProcSignalInit
 *		Register the current process in the ProcSignal array
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ProcSignalInit(cancel_key: *const uint8, cancel_key_len: c_int) {
    pg_func!(ProcSignalInit);
    let slot: *mut ProcSignalSlot;
    let barrier_generation: uint64;
    let old_pss_pid: uint32;

    Assert!(cancel_key_len >= 0 && cancel_key_len <= MAX_CANCEL_KEY_LENGTH);
    if MyProcNumber < 0 {
        elog!(ERROR, "MyProcNumber not set");
    }
    if MyProcNumber >= NumProcSignalSlots() {
        elog!(
            ERROR,
            "unexpected MyProcNumber %d in ProcSignalInit (max %d)",
            MyProcNumber,
            NumProcSignalSlots()
        );
    }
    slot = psh_slot_at(MyProcNumber);

    SpinLockAcquire(&raw mut (*slot).pss_mutex);

    /* Value used for sanity check below */
    old_pss_pid = pg_atomic_read_u32(&raw mut (*slot).pss_pid);

    /* Clear out any leftover signal reasons */
    MemSet(
        (&raw mut (*slot).pss_signalFlags).cast::<sig_atomic_t>(),
        0,
        NUM_PROCSIGNALS as Size * size_of::<sig_atomic_t>(),
    );

    /*
     * Publish the PID before reading the global barrier generation to ensure
     * that EmitProcSignalBarrier() doesn't skip us while we are grabbing an
     * older generation. We need a memory barrier here to make sure that the
     * update of pss_pid is ordered before the subsequent load of
     * psh_barrierGeneration.
     */
    pg_atomic_write_membarrier_u32(&raw mut (*slot).pss_pid, MyProcPid as uint32);

    /*
     * Initialize barrier state. Since we're a brand-new process, there
     * shouldn't be any leftover backend-private state that needs to be
     * updated. Therefore, we can broadcast the latest barrier generation and
     * disregard any previously-set check bits.
     *
     * NB: This only works if this initialization happens early enough in the
     * startup sequence that we haven't yet cached any state that might need
     * to be invalidated. That's also why we have a memory barrier here, to be
     * sure that any later reads of memory happen strictly after this.
     */
    pg_atomic_write_u32(&raw mut (*slot).pss_barrierCheckMask, 0);
    barrier_generation = pg_atomic_read_u64(&raw mut (*ProcSignal).psh_barrierGeneration);
    pg_atomic_write_u64(&raw mut (*slot).pss_barrierGeneration, barrier_generation);

    if cancel_key_len > 0 {
        memcpy(
            (&raw mut (*slot).pss_cancel_key).cast::<c_void>(),
            cancel_key.cast::<c_void>(),
            cancel_key_len as usize,
        );
    }
    (*slot).pss_cancel_key_len = cancel_key_len;

    SpinLockRelease(&raw mut (*slot).pss_mutex);

    /* Spinlock is released, do the check */
    if old_pss_pid != 0 {
        elog!(
            LOG,
            "process %d taking over ProcSignal slot %d, but it's not empty",
            MyProcPid,
            MyProcNumber
        );
    }

    /* Remember slot location for CheckProcSignal */
    MyProcSignalSlot = slot;

    /* Set up to release the slot on process exit */
    on_shmem_exit(Some(CleanupProcSignalState), 0 as Datum);
}

/*
 * CleanupProcSignalState
 *		Remove current process from ProcSignal mechanism
 *
 * This function is called via on_shmem_exit() during backend shutdown.
 */
unsafe extern "C" fn CleanupProcSignalState(_status: c_int, _arg: Datum) {
    pg_func!(CleanupProcSignalState);
    let old_pid: pid_t;
    let slot: *mut ProcSignalSlot = MyProcSignalSlot;

    /*
     * Clear MyProcSignalSlot, so that a SIGUSR1 received after this point
     * won't try to access it after it's no longer ours (and perhaps even
     * after we've unmapped the shared memory segment).
     */
    Assert!(!MyProcSignalSlot.is_null());
    MyProcSignalSlot = null_mut();

    /* sanity check */
    SpinLockAcquire(&raw mut (*slot).pss_mutex);
    old_pid = pg_atomic_read_u32(&raw mut (*slot).pss_pid) as pid_t;
    if old_pid != MyProcPid {
        /*
         * don't ERROR here. We're exiting anyway, and don't want to get into
         * infinite loop trying to exit
         */
        SpinLockRelease(&raw mut (*slot).pss_mutex);
        elog!(
            LOG,
            "process %d releasing ProcSignal slot %d, but it contains %d",
            MyProcPid,
            slot.offset_from(psh_slot_at(0)) as c_int,
            old_pid as c_int
        );
        return; /* XXX better to zero the slot anyway? */
    }

    /* Mark the slot as unused */
    pg_atomic_write_u32(&raw mut (*slot).pss_pid, 0);
    (*slot).pss_cancel_key_len = 0;

    /*
     * Make this slot look like it's absorbed all possible barriers, so that
     * no barrier waits block on it.
     */
    pg_atomic_write_u64(&raw mut (*slot).pss_barrierGeneration, PG_UINT64_MAX);

    SpinLockRelease(&raw mut (*slot).pss_mutex);

    ConditionVariableBroadcast(&raw mut (*slot).pss_barrierCV);
}

/*
 * SendProcSignal
 *		Send a signal to a Postgres process
 *
 * Providing procNumber is optional, but it will speed up the operation.
 *
 * On success (a signal was sent), zero is returned.
 * On error, -1 is returned, and errno is set (typically to ESRCH or EPERM).
 *
 * Not to be confused with ProcSendSignal
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SendProcSignal(
    pid: pid_t,
    reason: ProcSignalReason,
    procNumber: ProcNumber,
) -> c_int {
    let mut slot: *mut ProcSignalSlot; /* volatile in the C */

    if procNumber != INVALID_PROC_NUMBER {
        Assert!(procNumber < NumProcSignalSlots());
        slot = psh_slot_at(procNumber);

        SpinLockAcquire(&raw mut (*slot).pss_mutex);
        /* the pid_t is converted to uint32 for the comparison */
        if pg_atomic_read_u32(&raw mut (*slot).pss_pid) == pid as uint32 {
            /* Atomically set the proper flag */
            write_volatile(
                (&raw mut (*slot).pss_signalFlags)
                    .cast::<sig_atomic_t>()
                    .offset(reason as isize),
                true as sig_atomic_t,
            );
            SpinLockRelease(&raw mut (*slot).pss_mutex);
            /* Send signal */
            return kill(pid, SIGUSR1);
        }
        SpinLockRelease(&raw mut (*slot).pss_mutex);
    } else {
        /*
         * procNumber not provided, so search the array using pid.  We search
         * the array back to front so as to reduce search overhead.  Passing
         * INVALID_PROC_NUMBER means that the target is most likely an
         * auxiliary process, which will have a slot near the end of the
         * array.
         */
        let mut i: c_int;

        i = NumProcSignalSlots() - 1;
        while i >= 0 {
            slot = psh_slot_at(i);

            if pg_atomic_read_u32(&raw mut (*slot).pss_pid) == pid as uint32 {
                SpinLockAcquire(&raw mut (*slot).pss_mutex);
                if pg_atomic_read_u32(&raw mut (*slot).pss_pid) == pid as uint32 {
                    /* Atomically set the proper flag */
                    write_volatile(
                        (&raw mut (*slot).pss_signalFlags)
                            .cast::<sig_atomic_t>()
                            .offset(reason as isize),
                        true as sig_atomic_t,
                    );
                    SpinLockRelease(&raw mut (*slot).pss_mutex);
                    /* Send signal */
                    return kill(pid, SIGUSR1);
                }
                SpinLockRelease(&raw mut (*slot).pss_mutex);
            }
            i -= 1;
        }
    }

    *errno() = ESRCH;
    -1
}

/*
 * EmitProcSignalBarrier
 *		Send a signal to every Postgres process
 *
 * The return value of this function is the barrier "generation" created
 * by this operation. This value can be passed to WaitForProcSignalBarrier
 * to wait until it is known that every participant in the ProcSignal
 * mechanism has absorbed the signal (or started afterwards).
 *
 * Note that it would be a bad idea to use this for anything that happens
 * frequently, as interrupting every backend could cause a noticeable
 * performance hit.
 *
 * Callers are entitled to assume that this function will not throw ERROR
 * or FATAL.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn EmitProcSignalBarrier(type_: ProcSignalBarrierType) -> uint64 {
    /* 1 << (uint32) type: an int shifted, then converted to uint32 */
    let flagbit: uint32 = (1 as c_int).wrapping_shl(type_ as uint32) as uint32;
    let generation: uint64;

    /*
     * Set all the flags.
     *
     * Note that pg_atomic_fetch_or_u32 has full barrier semantics, so this is
     * totally ordered with respect to anything the caller did before, and
     * anything that we do afterwards. (This is also true of the later call to
     * pg_atomic_add_fetch_u64.)
     */
    let mut i: c_int = 0;
    while i < NumProcSignalSlots() {
        let slot: *mut ProcSignalSlot = psh_slot_at(i); /* volatile in the C */

        pg_atomic_fetch_or_u32(&raw mut (*slot).pss_barrierCheckMask, flagbit);
        i += 1;
    }

    /*
     * Increment the generation counter.
     */
    generation = pg_atomic_add_fetch_u64(&raw mut (*ProcSignal).psh_barrierGeneration, 1);

    /*
     * Signal all the processes, so that they update their advertised barrier
     * generation.
     *
     * Concurrency is not a problem here. Backends that have exited don't
     * matter, and new backends that have joined since we entered this
     * function must already have current state, since the caller is
     * responsible for making sure that the relevant state is entirely visible
     * before calling this function in the first place. We still have to wake
     * them up - because we can't distinguish between such backends and older
     * backends that need to update state - but they won't actually need to
     * change any state.
     */
    let mut i: c_int = NumProcSignalSlots() - 1;
    while i >= 0 {
        let slot: *mut ProcSignalSlot = psh_slot_at(i); /* volatile in the C */
        let mut pid: pid_t = pg_atomic_read_u32(&raw mut (*slot).pss_pid) as pid_t;

        if pid != 0 {
            SpinLockAcquire(&raw mut (*slot).pss_mutex);
            pid = pg_atomic_read_u32(&raw mut (*slot).pss_pid) as pid_t;
            if pid != 0 {
                /* see SendProcSignal for details */
                write_volatile(
                    (&raw mut (*slot).pss_signalFlags)
                        .cast::<sig_atomic_t>()
                        .offset(PROCSIG_BARRIER as isize),
                    true as sig_atomic_t,
                );
                SpinLockRelease(&raw mut (*slot).pss_mutex);
                kill(pid, SIGUSR1);
            } else {
                SpinLockRelease(&raw mut (*slot).pss_mutex);
            }
        }
        i -= 1;
    }

    generation
}

/*
 * WaitForProcSignalBarrier - wait until it is guaranteed that all changes
 * requested by a specific call to EmitProcSignalBarrier() have taken effect.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn WaitForProcSignalBarrier(generation: uint64) {
    pg_func!(WaitForProcSignalBarrier);
    Assert!(generation <= pg_atomic_read_u64(&raw mut (*ProcSignal).psh_barrierGeneration));

    /* UINT64_FORMAT is "%" PRIu64 */
    elog!(
        DEBUG1,
        "waiting for all backends to process ProcSignalBarrier generation %llu",
        generation
    );

    let mut i: c_int = NumProcSignalSlots() - 1;
    while i >= 0 {
        let slot: *mut ProcSignalSlot = psh_slot_at(i);
        let mut oldval: uint64;

        /*
         * It's important that we check only pss_barrierGeneration here and
         * not pss_barrierCheckMask. Bits in pss_barrierCheckMask get cleared
         * before the barrier is actually absorbed, but pss_barrierGeneration
         * is updated only afterward.
         */
        oldval = pg_atomic_read_u64(&raw mut (*slot).pss_barrierGeneration);
        while oldval < generation {
            if ConditionVariableTimedSleep(
                &raw mut (*slot).pss_barrierCV,
                5000,
                WAIT_EVENT_PROC_SIGNAL_BARRIER as uint32,
            ) {
                ereport!(
                    LOG,
                    errmsg!(
                        "still waiting for backend with PID %d to accept ProcSignalBarrier",
                        pg_atomic_read_u32(&raw mut (*slot).pss_pid) as c_int
                    )
                );
            }
            oldval = pg_atomic_read_u64(&raw mut (*slot).pss_barrierGeneration);
        }
        ConditionVariableCancelSleep();
        i -= 1;
    }

    elog!(
        DEBUG1,
        "finished waiting for all backends to process ProcSignalBarrier generation %llu",
        generation
    );

    /*
     * The caller is probably calling this function because it wants to read
     * the shared state or perform further writes to shared state once all
     * backends are known to have absorbed the barrier. However, the read of
     * pss_barrierGeneration was performed unlocked; insert a memory barrier
     * to separate it from whatever follows.
     */
    pg_memory_barrier();
}

/*
 * Handle receipt of an interrupt indicating a global barrier event.
 *
 * All the actual work is deferred to ProcessProcSignalBarrier(), because we
 * cannot safely access the barrier generation inside the signal handler as
 * 64bit atomics might use spinlock based emulation, even for reads. As this
 * routine only gets called when PROCSIG_BARRIER is sent that won't cause a
 * lot of unnecessary work.
 */
unsafe fn HandleProcSignalBarrierInterrupt() {
    write_volatile(&raw mut InterruptPending, true as sig_atomic_t);
    write_volatile(&raw mut ProcSignalBarrierPending, true as sig_atomic_t);
    /* latch will be set by procsignal_sigusr1_handler */
}

/*
 * Perform global barrier related interrupt checking.
 *
 * Any backend that participates in ProcSignal signaling must arrange to
 * call this function periodically. It is called from CHECK_FOR_INTERRUPTS(),
 * which is enough for normal backends, but not necessarily for all types of
 * background processes.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ProcessProcSignalBarrier() {
    let local_gen: uint64;
    let shared_gen: uint64;
    let mut flags: uint32; /* volatile in the C */

    Assert!(!MyProcSignalSlot.is_null());

    /* Exit quickly if there's no work to do. */
    if read_volatile(&raw const ProcSignalBarrierPending) == 0 {
        return;
    }
    write_volatile(&raw mut ProcSignalBarrierPending, false as sig_atomic_t);

    /*
     * It's not unlikely to process multiple barriers at once, before the
     * signals for all the barriers have arrived. To avoid unnecessary work in
     * response to subsequent signals, exit early if we already have processed
     * all of them.
     */
    local_gen = pg_atomic_read_u64(&raw mut (*MyProcSignalSlot).pss_barrierGeneration);
    shared_gen = pg_atomic_read_u64(&raw mut (*ProcSignal).psh_barrierGeneration);

    Assert!(local_gen <= shared_gen);

    if local_gen == shared_gen {
        return;
    }

    /*
     * Get and clear the flags that are set for this backend. Note that
     * pg_atomic_exchange_u32 is a full barrier, so we're guaranteed that the
     * read of the barrier generation above happens before we atomically
     * extract the flags, and that any subsequent state changes happen
     * afterward.
     *
     * NB: In order to avoid race conditions, we must zero
     * pss_barrierCheckMask first and only afterwards try to do barrier
     * processing. If we did it in the other order, someone could send us
     * another barrier of some type right after we called the
     * barrier-processing function but before we cleared the bit. We would
     * have no way of knowing that the bit needs to stay set in that case, so
     * the need to call the barrier-processing function again would just get
     * forgotten. So instead, we tentatively clear all the bits and then put
     * back any for which we don't manage to successfully absorb the barrier.
     */
    flags = pg_atomic_exchange_u32(&raw mut (*MyProcSignalSlot).pss_barrierCheckMask, 0);

    /*
     * If there are no flags set, then we can skip doing any real work.
     * Otherwise, establish a PG_TRY block, so that we don't lose track of
     * which types of barrier processing are needed if an ERROR occurs.
     */
    if flags != 0 {
        let mut success: bool = true;

        let mut pg_try = PG_TRY(|| {
            /*
             * Process each type of barrier. The barrier-processing functions
             * should normally return true, but may return false if the
             * barrier can't be absorbed at the current time. This should be
             * rare, because it's pretty expensive.  Every single
             * CHECK_FOR_INTERRUPTS() will return here until we manage to
             * absorb the barrier, and that cost will add up in a hurry.
             *
             * NB: It ought to be OK to call the barrier-processing functions
             * unconditionally, but it's more efficient to call only the ones
             * that might need us to do something based on the flags.
             */
            while flags != 0 {
                let type_: ProcSignalBarrierType;
                let mut processed: bool = true;

                type_ = pg_rightmost_one_pos32(flags) as ProcSignalBarrierType;
                match type_ {
                    PROCSIGNAL_BARRIER_SMGRRELEASE => {
                        processed = ProcessBarrierSmgrRelease();
                    }
                    PROCSIGNAL_BARRIER_UPDATE_XLOG_LOGICAL_INFO => {
                        processed = ProcessBarrierUpdateXLogLogicalInfo();
                    }
                    /* the C's switch has no default */
                    _ => {}
                }

                /*
                 * To avoid an infinite loop, we must always unset the bit in
                 * flags.
                 */
                /* BARRIER_CLEAR_BIT(flags, type); type is below 32 */
                flags &= !((1 as uint32) << (type_ as uint32));

                /*
                 * If we failed to process the barrier, reset the shared bit
                 * so we try again later, and set a flag so that we don't bump
                 * our generation.
                 */
                if !processed {
                    ResetProcSignalBarrierBits((1 as uint32) << type_);
                    success = false;
                }
            }
        });
        if PG_CATCH(&mut pg_try) {
            /*
             * If an ERROR occurred, we'll need to try again later to handle
             * that barrier type and any others that haven't been handled yet
             * or weren't successfully absorbed.
             */
            ResetProcSignalBarrierBits(flags);
            PG_RE_THROW();
        }
        PG_END_TRY(pg_try);

        /*
         * If some barrier types were not successfully absorbed, we will have
         * to try again later.
         */
        if !success {
            return;
        }
    }

    /*
     * State changes related to all types of barriers that might have been
     * emitted have now been handled, so we can update our notion of the
     * generation to the one we observed before beginning the updates. If
     * things have changed further, it'll get fixed up when this function is
     * next called.
     */
    pg_atomic_write_u64(
        &raw mut (*MyProcSignalSlot).pss_barrierGeneration,
        shared_gen,
    );
    ConditionVariableBroadcast(&raw mut (*MyProcSignalSlot).pss_barrierCV);
}

/*
 * If it turns out that we couldn't absorb one or more barrier types, either
 * because the barrier-processing functions returned false or due to an error,
 * arrange for processing to be retried later.
 */
unsafe fn ResetProcSignalBarrierBits(flags: uint32) {
    pg_atomic_fetch_or_u32(&raw mut (*MyProcSignalSlot).pss_barrierCheckMask, flags);
    write_volatile(&raw mut ProcSignalBarrierPending, true as sig_atomic_t);
    write_volatile(&raw mut InterruptPending, true as sig_atomic_t);
}

/*
 * CheckProcSignal - check to see if a particular reason has been
 * signaled, and clear the signal flag.  Should be called after receiving
 * SIGUSR1.
 */
unsafe fn CheckProcSignal(reason: ProcSignalReason) -> bool {
    let slot: *mut ProcSignalSlot = MyProcSignalSlot; /* volatile in the C */

    if !slot.is_null() {
        let flag: *mut sig_atomic_t = (&raw mut (*slot).pss_signalFlags)
            .cast::<sig_atomic_t>()
            .offset(reason as isize);

        /*
         * Careful here --- don't clear flag if we haven't seen it set.
         * pss_signalFlags is of type "volatile sig_atomic_t" to allow us to
         * read it here safely, without holding the spinlock.
         */
        if read_volatile(flag) != 0 {
            write_volatile(flag, false as sig_atomic_t);
            return true;
        }
    }

    false
}

/*
 * procsignal_sigusr1_handler - handle SIGUSR1 signal.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn procsignal_sigusr1_handler(
    _postgres_signal_arg: c_int,
    _pg_siginfo: *const pg_signal_info,
) {
    if CheckProcSignal(PROCSIG_CATCHUP_INTERRUPT) {
        HandleCatchupInterrupt();
    }

    if CheckProcSignal(PROCSIG_NOTIFY_INTERRUPT) {
        HandleNotifyInterrupt();
    }

    if CheckProcSignal(PROCSIG_PARALLEL_MESSAGE) {
        HandleParallelMessageInterrupt();
    }

    if CheckProcSignal(PROCSIG_WALSND_INIT_STOPPING) {
        HandleWalSndInitStopping();
    }

    if CheckProcSignal(PROCSIG_BARRIER) {
        HandleProcSignalBarrierInterrupt();
    }

    if CheckProcSignal(PROCSIG_LOG_MEMORY_CONTEXT) {
        HandleLogMemoryContextInterrupt();
    }

    if CheckProcSignal(PROCSIG_PARALLEL_APPLY_MESSAGE) {
        HandleParallelApplyMessageInterrupt();
    }

    if CheckProcSignal(PROCSIG_REPACK_MESSAGE) {
        HandleRepackMessageInterrupt();
    }

    if CheckProcSignal(PROCSIG_SLOTSYNC_MESSAGE) {
        HandleSlotSyncMessageInterrupt();
    }

    if CheckProcSignal(PROCSIG_RECOVERY_CONFLICT) {
        HandleRecoveryConflictInterrupt();
    }

    SetLatch(MyLatch);
}

/*
 * Send a query cancellation signal to backend.
 *
 * Note: This is called from a backend process before authentication.  We
 * cannot take LWLocks yet, but that's OK; we rely on atomic reads of the
 * fields in the ProcSignal slots.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SendCancelRequest(
    backendPID: c_int,
    cancel_key: *const uint8,
    cancel_key_len: c_int,
) {
    pg_func!(SendCancelRequest);
    if backendPID == 0 {
        ereport!(LOG, errmsg!("invalid cancel request with PID 0"));
        return;
    }

    /*
     * See if we have a matching backend. Reading the pss_pid and
     * pss_cancel_key fields is racy, a backend might die and remove itself
     * from the array at any time.  The probability of the cancellation key
     * matching wrong process is miniscule, however, so we can live with that.
     * PIDs are reused too, so sending the signal based on PID is inherently
     * racy anyway, although OS's avoid reusing PIDs too soon.
     */
    let mut i: c_int = 0;
    while i < NumProcSignalSlots() {
        let slot: *mut ProcSignalSlot = psh_slot_at(i);
        let match_: bool;

        /* the int is converted to uint32 for the comparison */
        if pg_atomic_read_u32(&raw mut (*slot).pss_pid) != backendPID as uint32 {
            i += 1;
            continue;
        }

        /* Acquire the spinlock and re-check */
        SpinLockAcquire(&raw mut (*slot).pss_mutex);
        if pg_atomic_read_u32(&raw mut (*slot).pss_pid) != backendPID as uint32 {
            SpinLockRelease(&raw mut (*slot).pss_mutex);
            i += 1;
            continue;
        } else {
            /* cancel_key_len, an int, converted to size_t */
            match_ = (*slot).pss_cancel_key_len == cancel_key_len
                && timingsafe_bcmp(
                    (&raw const (*slot).pss_cancel_key).cast::<c_void>(),
                    cancel_key.cast::<c_void>(),
                    cancel_key_len as usize,
                ) == 0;

            SpinLockRelease(&raw mut (*slot).pss_mutex);

            if match_ {
                /* Found a match; signal that backend to cancel current op */
                ereport!(
                    DEBUG2,
                    errmsg_internal!(
                        "processing cancel request: sending SIGINT to process %d",
                        backendPID
                    )
                );

                /*
                 * If we have setsid(), signal the backend's whole process
                 * group
                 */
                /* #ifdef HAVE_SETSID */
                /* -backendPID: the int negated, as the C's -fwrapv does */
                #[cfg(HAVE_SETSID)]
                kill(backendPID.wrapping_neg(), SIGINT);
                #[cfg(not(HAVE_SETSID))]
                kill(backendPID, SIGINT);
            } else {
                /* Right PID, wrong key: no way, Jose */
                ereport!(
                    LOG,
                    errmsg!("wrong key in cancel request for process %d", backendPID)
                );
            }
            return;
        }
    }

    /* No matching backend */
    ereport!(
        LOG,
        errmsg!(
            "PID %d in cancel request did not match any process",
            backendPID
        )
    );
}
