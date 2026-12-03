/*-------------------------------------------------------------------------
 *
 * pmsignal.rs
 *	  routines for signaling between the postmaster and its child processes
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/storage/ipc/pmsignal.rs
 *
 * Ported from pmsignal.c.
 *
 *-------------------------------------------------------------------------
 */

/*
 * PMSignalState is a `volatile PMSignalData *` in the C: every access to a
 * field through it is a read_volatile or a write_volatile, the flexible
 * array PMChildFlags[] reached through PMChildFlags_at(), which computes the
 * element's address as the C's subscript does, without a bounds check.
 * postmaster_possibly_dead is volatile sig_atomic_t, set by a signal
 * handler: every access is volatile too.
 *
 * Platform code, each #if a cfg of the same name, set by pg_sys's build
 * script from the system headers storage/pmsignal.h includes
 * (manual_cfgs.h, MANUAL_CFGS in build.rs):
 * - USE_POSTMASTER_DEATH_SIGNAL (pmsignal.h; Linux and FreeBSD, not macOS);
 * - the signal: SIGINFO (FreeBSD; macOS defines it too, but has no
 *   USE_POSTMASTER_DEATH_SIGNAL), else SIGPWR (Linux), else the C's #error;
 * - the request: PR_SET_PDEATHSIG (<sys/prctl.h>, Linux), else
 *   PROC_PDEATHSIG_CTL (<sys/procctl.h>, FreeBSD), else the C's #error;
 * - #ifndef WIN32 is cfg(not(windows)).
 *
 * NON_EXEC_STATIC PMSignalState is a static here, and exported under
 * EXEC_BACKEND as the C does; storage/pmsignal.h then declares it with the
 * opaque PMSignalData, of which this file's struct is the definition.
 */

use core::ffi::*;
use core::mem::{offset_of, size_of};
use core::ptr::{null_mut, read_volatile, write_volatile};

#[cfg(not(windows))]
use pg_sys::libc::errno;
use pg_sys::*;

pg_check_decl!(SendPostmasterSignal(_));
pg_check_decl!(CheckPostmasterSignal(_));
pg_check_decl!(SetQuitSignalReason(_));
pg_check_decl!(GetQuitSignalReason());
pg_check_decl!(MarkPostmasterChildSlotAssigned(_));
pg_check_decl!(MarkPostmasterChildSlotUnassigned(_));
pg_check_decl!(IsPostmasterChildWalSender(_));
pg_check_decl!(RegisterPostmasterChildActive());
pg_check_decl!(MarkPostmasterChildWalSender());
pg_check_decl!(PostmasterIsAliveInternal());
pg_check_decl!(PostmasterDeathSignalInit());

/*
 * The postmaster is signaled by its children by sending SIGUSR1.  The
 * specific reason is communicated via flags in shared memory.  We keep
 * a boolean flag for each possible "reason", so that different reasons
 * can be signaled by different backends at the same time.  (However,
 * if the same reason is signaled more than once simultaneously, the
 * postmaster will observe it only once.)
 *
 * The flags are actually declared as "volatile sig_atomic_t" for maximum
 * portability.  This should ensure that loads and stores of the flag
 * values are atomic, allowing us to dispense with any explicit locking.
 *
 * In addition to the per-reason flags, we store a set of per-child-process
 * flags that are currently used only for detecting whether a backend has
 * exited without performing proper shutdown.  The per-child-process flags
 * have three possible states: UNUSED, ASSIGNED, ACTIVE.  An UNUSED slot is
 * available for assignment.  An ASSIGNED slot is associated with a postmaster
 * child process, but either the process has not touched shared memory yet, or
 * it has successfully cleaned up after itself.  An ACTIVE slot means the
 * process is actively using shared memory.  The slots are assigned to child
 * processes by postmaster, and pmchild.c is responsible for tracking which
 * one goes with which PID.
 *
 * Actually there is a fourth state, WALSENDER.  This is just like ACTIVE,
 * but carries the extra information that the child is a WAL sender.
 * WAL senders too start in ACTIVE state, but switch to WALSENDER once they
 * start streaming the WAL (and they never go back to ACTIVE after that).
 *
 * We also have a shared-memory field that is used for communication in
 * the opposite direction, from postmaster to children: it tells why the
 * postmaster has broadcasted SIGQUIT signals, if indeed it has done so.
 */

const PM_CHILD_UNUSED: c_int = 0; /* these values must fit in sig_atomic_t */
const PM_CHILD_ASSIGNED: c_int = 1;
const PM_CHILD_ACTIVE: c_int = 2;
const PM_CHILD_WALSENDER: c_int = 3;

/* "typedef struct PMSignalData PMSignalData" appears in pmsignal.h */
#[repr(C)]
struct PMSignalData {
    /* per-reason flags for signaling the postmaster */
    PMSignalFlags: [sig_atomic_t; NUM_PMSIGNALS as usize],
    /* global flags for signals from postmaster to children */
    sigquit_reason: QuitSignalReason, /* why SIGQUIT was sent */
    /* per-child-process flags */
    num_child_flags: c_int, /* # of entries in PMChildFlags[] */
    PMChildFlags: [sig_atomic_t; 0],
}

/* the layout of the C's struct (checked against the C with offsetof) */
const _: () = assert!(size_of::<PMSignalData>() == 52);
const _: () = assert!(offset_of!(PMSignalData, PMSignalFlags) == 0);
const _: () = assert!(offset_of!(PMSignalData, sigquit_reason) == 44);
const _: () = assert!(offset_of!(PMSignalData, num_child_flags) == 48);
const _: () = assert!(offset_of!(PMSignalData, PMChildFlags) == 52);

/* PMSignalState pointer is valid in both postmaster and child processes */
/* NON_EXEC_STATIC volatile PMSignalData *PMSignalState = NULL; */
#[cfg(EXEC_BACKEND)]
#[unsafe(no_mangle)]
pub static mut PMSignalState: *mut PMSignalData = null_mut();
#[cfg(not(EXEC_BACKEND))]
static mut PMSignalState: *mut PMSignalData = null_mut();

/* &PMSignalState->PMSignalFlags[reason] */
#[inline(always)]
unsafe fn PMSignalFlags_at(reason: PMSignalReason) -> *mut sig_atomic_t {
    (&raw mut (*PMSignalState).PMSignalFlags)
        .cast::<sig_atomic_t>()
        .offset(reason as isize)
}

/* &PMSignalState->PMChildFlags[slot] */
#[inline(always)]
unsafe fn PMChildFlags_at(slot: c_int) -> *mut sig_atomic_t {
    (&raw mut (*PMSignalState).PMChildFlags)
        .cast::<sig_atomic_t>()
        .offset(slot as isize)
}

/*
 * static void PMSignalShmemRequest(void *);
 * static void PMSignalShmemInit(void *);
 */

#[unsafe(no_mangle)]
pub static PMSignalShmemCallbacks: ShmemCallbacks = ShmemCallbacks {
    flags: 0,
    request_fn: Some(PMSignalShmemRequest),
    init_fn: Some(PMSignalShmemInit),
    attach_fn: None,
    opaque_arg: null_mut(),
};

/* PMSignalShmemCallbacks has the type storage/subsystems.h declares */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*const ShmemCallbacks; 2] = [
            &raw const pg_sys::PMSignalShmemCallbacks,
            &raw const PMSignalShmemCallbacks,
        ];
    }
};

/*
 * Local copy of PMSignalState->num_child_flags, only valid in the
 * postmaster.  Postmaster keeps a local copy so that it doesn't need to
 * trust the value in shared memory.
 */
static mut num_child_flags: c_int = 0;

/*
 * Signal handler to be notified if postmaster dies.
 */
/* #ifdef USE_POSTMASTER_DEATH_SIGNAL */
#[cfg(USE_POSTMASTER_DEATH_SIGNAL)]
#[unsafe(no_mangle)]
pub static mut postmaster_possibly_dead: sig_atomic_t = false as sig_atomic_t;

/* postmaster_possibly_dead has the type storage/pmsignal.h declares */
#[cfg(USE_POSTMASTER_DEATH_SIGNAL)]
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut sig_atomic_t; 2] = [
            &raw mut pg_sys::postmaster_possibly_dead,
            &raw mut postmaster_possibly_dead,
        ];
    }
};

#[cfg(USE_POSTMASTER_DEATH_SIGNAL)]
unsafe extern "C" fn postmaster_death_handler(
    _postgres_signal_arg: c_int,
    _pg_siginfo: *const pg_signal_info,
) {
    write_volatile(&raw mut postmaster_possibly_dead, true as sig_atomic_t);
}

/*
 * The available signals depend on the OS.  SIGUSR1 and SIGUSR2 are already
 * used for other things, so choose another one.
 *
 * Currently, we assume that we can always find a signal to use.  That
 * seems like a reasonable assumption for all platforms that are modern
 * enough to have a parent-death signaling mechanism.
 */
/* #if defined(SIGINFO) */
#[cfg(all(USE_POSTMASTER_DEATH_SIGNAL, SIGINFO))]
const POSTMASTER_DEATH_SIGNAL: c_int = SIGINFO;
/* #elif defined(SIGPWR) */
#[cfg(all(USE_POSTMASTER_DEATH_SIGNAL, not(SIGINFO), SIGPWR))]
const POSTMASTER_DEATH_SIGNAL: c_int = SIGPWR;
/* #else */
#[cfg(all(USE_POSTMASTER_DEATH_SIGNAL, not(SIGINFO), not(SIGPWR)))]
compile_error!("cannot find a signal to use for postmaster death");
/* #endif */

/* #endif							/* USE_POSTMASTER_DEATH_SIGNAL */ */

/* static void MarkPostmasterChildInactive(int code, Datum arg); */

/*
 * PMSignalShmemRequest - Register pmsignal.c's shared memory needs
 */
unsafe extern "C" fn PMSignalShmemRequest(_arg: *mut c_void) {
    let size: usize;

    num_child_flags = MaxLivePostmasterChildren();

    /* num_child_flags, an int, converted to Size for mul_size() */
    size = add_size(
        offset_of!(PMSignalData, PMChildFlags),
        mul_size(num_child_flags as Size, size_of::<sig_atomic_t>()),
    );
    /* the size_t is converted to the field's ssize_t */
    ShmemRequestStruct!(
        name: c"PMSignalState".as_ptr(),
        size: size as isize,
        ptr: (&raw mut PMSignalState).cast::<*mut c_void>(),
    );
}

unsafe extern "C" fn PMSignalShmemInit(_arg: *mut c_void) {
    Assert!(!PMSignalState.is_null());
    Assert!(num_child_flags > 0);
    write_volatile(&raw mut (*PMSignalState).num_child_flags, num_child_flags);
}

/*
 * SendPostmasterSignal - signal the postmaster from a child process
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SendPostmasterSignal(reason: PMSignalReason) {
    /* If called in a standalone backend, do nothing */
    if !IsUnderPostmaster {
        return;
    }
    /* Atomically set the proper flag */
    write_volatile(PMSignalFlags_at(reason), true as sig_atomic_t);
    /* Send signal to postmaster */
    kill(PostmasterPid, SIGUSR1);
}

/*
 * CheckPostmasterSignal - check to see if a particular reason has been
 * signaled, and clear the signal flag.  Should be called by postmaster
 * after receiving SIGUSR1.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CheckPostmasterSignal(reason: PMSignalReason) -> bool {
    /* Careful here --- don't clear flag if we haven't seen it set */
    if read_volatile(PMSignalFlags_at(reason)) != 0 {
        write_volatile(PMSignalFlags_at(reason), false as sig_atomic_t);
        return true;
    }
    false
}

/*
 * SetQuitSignalReason - broadcast the reason for a system shutdown.
 * Should be called by postmaster before sending SIGQUIT to children.
 *
 * Note: in a crash-and-restart scenario, the "reason" field gets cleared
 * as a part of rebuilding shared memory; the postmaster need not do it
 * explicitly.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SetQuitSignalReason(reason: QuitSignalReason) {
    write_volatile(&raw mut (*PMSignalState).sigquit_reason, reason);
}

/*
 * GetQuitSignalReason - obtain the reason for a system shutdown.
 * Called by child processes when they receive SIGQUIT.
 * If the postmaster hasn't actually sent SIGQUIT, will return PMQUIT_NOT_SENT.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetQuitSignalReason() -> QuitSignalReason {
    /* This is called in signal handlers, so be extra paranoid. */
    if !IsUnderPostmaster || PMSignalState.is_null() {
        return PMQUIT_NOT_SENT;
    }
    read_volatile(&raw const (*PMSignalState).sigquit_reason)
}

/*
 * MarkPostmasterChildSlotAssigned - mark the given slot as ASSIGNED for a
 * new postmaster child process.
 *
 * Only the postmaster is allowed to execute this routine, so we need no
 * special locking.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn MarkPostmasterChildSlotAssigned(mut slot: c_int) {
    pg_func!(MarkPostmasterChildSlotAssigned);
    Assert!(slot > 0 && slot <= num_child_flags);
    /* slot--: a slot number from pmchild.c, at least 1 */
    slot = slot.wrapping_sub(1);

    if read_volatile(PMChildFlags_at(slot)) != PM_CHILD_UNUSED {
        elog!(FATAL, "postmaster child slot is already in use");
    }

    write_volatile(PMChildFlags_at(slot), PM_CHILD_ASSIGNED);
}

/*
 * MarkPostmasterChildSlotUnassigned - release a slot after death of a
 * postmaster child process.  This must be called in the postmaster process.
 *
 * Returns true if the slot had been in ASSIGNED state (the expected case),
 * false otherwise (implying that the child failed to clean itself up).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn MarkPostmasterChildSlotUnassigned(mut slot: c_int) -> bool {
    let result: bool;

    Assert!(slot > 0 && slot <= num_child_flags);
    /* slot--: a slot number from pmchild.c, at least 1 */
    slot = slot.wrapping_sub(1);

    /*
     * Note: the slot state might already be unused, because the logic in
     * postmaster.c is such that this might get called twice when a child
     * crashes.  So we don't try to Assert anything about the state.
     */
    result = read_volatile(PMChildFlags_at(slot)) == PM_CHILD_ASSIGNED;
    write_volatile(PMChildFlags_at(slot), PM_CHILD_UNUSED);
    result
}

/*
 * IsPostmasterChildWalSender - check if given slot is in use by a
 * walsender process.  This is called only by the postmaster.
 */
#[unsafe(no_mangle)]
#[allow(clippy::needless_bool)]
pub unsafe extern "C" fn IsPostmasterChildWalSender(mut slot: c_int) -> bool {
    Assert!(slot > 0 && slot <= num_child_flags);
    /* slot--: a slot number from pmchild.c, at least 1 */
    slot = slot.wrapping_sub(1);

    if read_volatile(PMChildFlags_at(slot)) == PM_CHILD_WALSENDER {
        true
    } else {
        false
    }
}

/*
 * RegisterPostmasterChildActive - mark a postmaster child as about to begin
 * actively using shared memory.  This is called in the child process.
 *
 * This register an shmem exit hook to mark us as inactive again when the
 * process exits normally.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RegisterPostmasterChildActive() {
    let mut slot: c_int = MyPMChildSlot;

    Assert!(slot > 0 && slot <= read_volatile(&raw const (*PMSignalState).num_child_flags));
    /* slot--: MyPMChildSlot, at least 1 */
    slot = slot.wrapping_sub(1);
    Assert!(read_volatile(PMChildFlags_at(slot)) == PM_CHILD_ASSIGNED);
    write_volatile(PMChildFlags_at(slot), PM_CHILD_ACTIVE);

    /* Arrange to clean up at exit. */
    on_shmem_exit(Some(MarkPostmasterChildInactive), 0 as Datum);
}

/*
 * MarkPostmasterChildWalSender - mark a postmaster child as a WAL sender
 * process.  This is called in the child process, sometime after marking the
 * child as active.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn MarkPostmasterChildWalSender() {
    let mut slot: c_int = MyPMChildSlot;

    Assert!(am_walsender);

    Assert!(slot > 0 && slot <= read_volatile(&raw const (*PMSignalState).num_child_flags));
    /* slot--: MyPMChildSlot, at least 1 */
    slot = slot.wrapping_sub(1);
    Assert!(read_volatile(PMChildFlags_at(slot)) == PM_CHILD_ACTIVE);
    write_volatile(PMChildFlags_at(slot), PM_CHILD_WALSENDER);
}

/*
 * MarkPostmasterChildInactive - mark a postmaster child as done using
 * shared memory.  This is called in the child process.
 */
unsafe extern "C" fn MarkPostmasterChildInactive(_code: c_int, _arg: Datum) {
    let mut slot: c_int = MyPMChildSlot;

    Assert!(slot > 0 && slot <= read_volatile(&raw const (*PMSignalState).num_child_flags));
    /* slot--: MyPMChildSlot, at least 1 */
    slot = slot.wrapping_sub(1);
    Assert!(
        read_volatile(PMChildFlags_at(slot)) == PM_CHILD_ACTIVE
            || read_volatile(PMChildFlags_at(slot)) == PM_CHILD_WALSENDER
    );
    write_volatile(PMChildFlags_at(slot), PM_CHILD_ASSIGNED);
}

/*
 * PostmasterIsAliveInternal - check whether postmaster process is still alive
 *
 * This is the slow path of PostmasterIsAlive(), where the caller has already
 * checked 'postmaster_possibly_dead'.  (On platforms that don't support
 * a signal for parent death, PostmasterIsAlive() is just an alias for this.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PostmasterIsAliveInternal() -> bool {
    pg_func!(PostmasterIsAliveInternal);
    /* #ifdef USE_POSTMASTER_DEATH_SIGNAL */
    /*
     * Reset the flag before checking, so that we don't miss a signal if
     * postmaster dies right after the check.  If postmaster was indeed dead,
     * we'll re-arm it before returning to caller.
     */
    #[cfg(USE_POSTMASTER_DEATH_SIGNAL)]
    write_volatile(&raw mut postmaster_possibly_dead, false as sig_atomic_t);
    /* #endif */

    /* #ifndef WIN32 */
    #[cfg(not(windows))]
    {
        let mut c: c_char = 0;
        let rc: isize;

        rc = read(
            postmaster_alive_fds[POSTMASTER_FD_WATCH as usize],
            (&raw mut c).cast::<c_void>(),
            1,
        );

        /*
         * In the usual case, the postmaster is still alive, and there is no
         * data in the pipe.
         */
        if rc < 0 && (*errno() == EAGAIN || *errno() == EWOULDBLOCK) {
            true
        } else {
            /*
             * Postmaster is dead, or something went wrong with the read()
             * call.
             */

            /* #ifdef USE_POSTMASTER_DEATH_SIGNAL */
            #[cfg(USE_POSTMASTER_DEATH_SIGNAL)]
            write_volatile(&raw mut postmaster_possibly_dead, true as sig_atomic_t);
            /* #endif */

            if rc < 0 {
                elog!(FATAL, "read on postmaster death monitoring pipe failed: %m");
            } else if rc > 0 {
                elog!(FATAL, "unexpected data in postmaster death monitoring pipe");
            }

            false
        }
    }

    /* #else							/* WIN32 */ */
    #[cfg(windows)]
    {
        if WaitForSingleObject(PostmasterHandle, 0) == WAIT_TIMEOUT {
            true
        } else {
            /* #ifdef USE_POSTMASTER_DEATH_SIGNAL */
            #[cfg(USE_POSTMASTER_DEATH_SIGNAL)]
            write_volatile(&raw mut postmaster_possibly_dead, true as sig_atomic_t);
            /* #endif */
            false
        }
    }
    /* #endif							/* WIN32 */ */
}

/*
 * PostmasterDeathSignalInit - request signal on postmaster death if possible
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PostmasterDeathSignalInit() {
    /* #ifdef USE_POSTMASTER_DEATH_SIGNAL */
    #[cfg(USE_POSTMASTER_DEATH_SIGNAL)]
    {
        pg_func!(PostmasterDeathSignalInit);
        #[allow(unused_mut)]
        let mut signum: c_int = POSTMASTER_DEATH_SIGNAL;

        /* Register our signal handler. */
        pqsignal(signum, Some(postmaster_death_handler));

        /* Request a signal on parent exit. */
        /* #if defined(PR_SET_PDEATHSIG) */
        #[cfg(PR_SET_PDEATHSIG)]
        if prctl(PR_SET_PDEATHSIG as _, signum) < 0 {
            elog!(ERROR, "could not request parent death signal: %m");
        }
        /* #elif defined(PROC_PDEATHSIG_CTL) */
        #[cfg(all(not(PR_SET_PDEATHSIG), PROC_PDEATHSIG_CTL))]
        if procctl(
            P_PID,
            0 as _,
            PROC_PDEATHSIG_CTL as _,
            (&raw mut signum).cast::<c_void>(),
        ) < 0
        {
            elog!(ERROR, "could not request parent death signal: %m");
        }
        /* #else */
        #[cfg(all(not(PR_SET_PDEATHSIG), not(PROC_PDEATHSIG_CTL)))]
        compile_error!(
            "USE_POSTMASTER_DEATH_SIGNAL set, but there is no mechanism to request the signal"
        );
        /* #endif */

        /*
         * Just in case the parent was gone already and we missed it, we'd better
         * check the slow way on the first call.
         */
        write_volatile(&raw mut postmaster_possibly_dead, true as sig_atomic_t);
    }
    /* #endif							/* USE_POSTMASTER_DEATH_SIGNAL */ */
}
