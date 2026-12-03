/*--------------------------------------------------------------------
 * bgworker.rs
 *		POSTGRES pluggable background workers implementation
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/backend/postmaster/bgworker.rs
 *
 * Ported from bgworker.c.
 *
 *-------------------------------------------------------------------------
 */

/*
 * The slot[] array of BackgroundWorkerArray is a flexible array member,
 * addressed through slot_at(), which computes the element's address as the
 * C does, without a bounds check.  struct BackgroundWorkerHandle is only
 * declared in postmaster/bgworker.h; it is defined here, and the exported
 * functions take pg_sys::BackgroundWorkerHandle and convert the pointer.
 *
 * The slots are read by the postmaster without locks, and written by
 * backends that hold BackgroundWorkerLock: pg_read_barrier(),
 * pg_write_barrier() and pg_memory_barrier() stand where the C has them, and
 * the slot fields are plain accesses, as in the C.
 *
 * The C's struct assignments of a BackgroundWorker (`rw->rw_worker =
 * *worker`) are byte copies (copy_nonoverlapping), as the C's memcpy() calls
 * are, so that the struct's padding goes with it into shared memory, as with
 * the compiled C.
 *
 * The sigsetjmp() block of BackgroundWorkerMain is sigsetjmp_block()
 * (port/RULES.md, section 7).  worker is assigned before the block and only
 * read after it; entrypt is declared before the block, as in the C, and
 * written and read only by the rest.  The signal set-up before the block
 * stays outside it.
 */

use core::ffi::*;
use core::mem::{offset_of, size_of, transmute};
use core::ptr::{copy_nonoverlapping, null, null_mut};

use pg_sys::libc::{memcpy, strcmp, strcpy};
use pg_sys::*;

pg_check_decl!(BackgroundWorkerStateChange(_));
pg_check_decl!(ForgetBackgroundWorker(_));
pg_check_decl!(ReportBackgroundWorkerPID(_));
pg_check_decl!(ReportBackgroundWorkerExit(_));
pg_check_decl!(BackgroundWorkerStopNotifications(_));
pg_check_decl!(ForgetUnstartedBackgroundWorkers());
pg_check_decl!(ResetBackgroundWorkerCrashTimes());
pg_check_decl!(BackgroundWorkerMain(_, _));
pg_check_decl!(BackgroundWorkerInitializeConnection(_, _, _));
pg_check_decl!(BackgroundWorkerInitializeConnectionByOid(_, _, _));
pg_check_decl!(BackgroundWorkerBlockSignals());
pg_check_decl!(BackgroundWorkerUnblockSignals());
pg_check_decl!(RegisterBackgroundWorker(_));
pg_check_decl!(RegisterDynamicBackgroundWorker(_, _));
pg_check_decl!(GetBackgroundWorkerPid(_, _));
pg_check_decl!(WaitForBackgroundWorkerStartup(_, _));
pg_check_decl!(WaitForBackgroundWorkerShutdown(_));
pg_check_decl!(TerminateBackgroundWorker(_));
pg_check_decl!(GetBackgroundWorkerTypeByPid(_));
pg_check_decl!(TerminateBackgroundWorkersForDatabase(_));

/*
 * The postmaster's list of registered background workers, in private memory.
 */
#[unsafe(no_mangle)]
pub static mut BackgroundWorkerList: dlist_head =
    unsafe { DLIST_STATIC_INIT(&raw mut BackgroundWorkerList) };

/* BackgroundWorkerList has the type postmaster/bgworker_internals.h declares */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut dlist_head; 2] = [
            &raw mut pg_sys::BackgroundWorkerList,
            &raw mut BackgroundWorkerList,
        ];
    }
};

/*
 * BackgroundWorkerSlots exist in shared memory and can be accessed (via
 * the BackgroundWorkerArray) by both the postmaster and by regular backends.
 * However, the postmaster cannot take locks, even spinlocks, because this
 * might allow it to crash or become wedged if shared memory gets corrupted.
 * Such an outcome is intolerable.  Therefore, we need a lockless protocol
 * for coordinating access to this data.
 *
 * The 'in_use' flag is used to hand off responsibility for the slot between
 * the postmaster and the rest of the system.  When 'in_use' is false,
 * the postmaster will ignore the slot entirely, except for the 'in_use' flag
 * itself, which it may read.  In this state, regular backends may modify the
 * slot.  Once a backend sets 'in_use' to true, the slot becomes the
 * responsibility of the postmaster.  Regular backends may no longer modify it,
 * but the postmaster may examine it.  Thus, a backend initializing a slot
 * must fully initialize the slot - and insert a write memory barrier - before
 * marking it as in use.
 *
 * As an exception, however, even when the slot is in use, regular backends
 * may set the 'terminate' flag for a slot, telling the postmaster not
 * to restart it.  Once the background worker is no longer running, the slot
 * will be released for reuse.
 *
 * In addition to coordinating with the postmaster, backends modifying this
 * data structure must coordinate with each other.  Since they can take locks,
 * this is straightforward: any backend wishing to manipulate a slot must
 * take BackgroundWorkerLock in exclusive mode.  Backends wishing to read
 * data that might get concurrently modified by other backends should take
 * this lock in shared mode.  No matter what, backends reading this data
 * structure must be able to tolerate concurrent modifications by the
 * postmaster.
 */
#[repr(C)]
struct BackgroundWorkerSlot {
    in_use: bool,
    terminate: bool,
    pid: pid_t,         /* InvalidPid = not started yet; 0 = dead */
    generation: uint64, /* incremented when slot is recycled */
    worker: BackgroundWorker,
}

/* the layout of the C's struct (checked against the C with offsetof) */
const _: () = assert!(size_of::<BackgroundWorkerSlot>() == 1488);
const _: () = assert!(offset_of!(BackgroundWorkerSlot, in_use) == 0);
const _: () = assert!(offset_of!(BackgroundWorkerSlot, terminate) == 1);
const _: () = assert!(offset_of!(BackgroundWorkerSlot, pid) == 4);
const _: () = assert!(offset_of!(BackgroundWorkerSlot, generation) == 8);
const _: () = assert!(offset_of!(BackgroundWorkerSlot, worker) == 16);

/*
 * In order to limit the total number of parallel workers (according to
 * max_parallel_workers GUC), we maintain the number of active parallel
 * workers.  Since the postmaster cannot take locks, two variables are used for
 * this purpose: the number of registered parallel workers (modified by the
 * backends, protected by BackgroundWorkerLock) and the number of terminated
 * parallel workers (modified only by the postmaster, lockless).  The active
 * number of parallel workers is the number of registered workers minus the
 * terminated ones.  These counters can of course overflow, but it's not
 * important here since the subtraction will still give the right number.
 */
#[repr(C)]
struct BackgroundWorkerArray {
    total_slots: c_int,
    parallel_register_count: uint32,
    parallel_terminate_count: uint32,
    slot: [BackgroundWorkerSlot; 0],
}

/* the layout of the C's struct (checked against the C with offsetof) */
const _: () = assert!(size_of::<BackgroundWorkerArray>() == 16);
const _: () = assert!(offset_of!(BackgroundWorkerArray, total_slots) == 0);
const _: () = assert!(offset_of!(BackgroundWorkerArray, parallel_register_count) == 4);
const _: () = assert!(offset_of!(BackgroundWorkerArray, parallel_terminate_count) == 8);
const _: () = assert!(offset_of!(BackgroundWorkerArray, slot) == 16);

#[repr(C)]
struct BackgroundWorkerHandle {
    slot: c_int,
    generation: uint64,
}

/* the layout of the C's struct (checked against the C with offsetof) */
const _: () = assert!(size_of::<BackgroundWorkerHandle>() == 16);
const _: () = assert!(offset_of!(BackgroundWorkerHandle, slot) == 0);
const _: () = assert!(offset_of!(BackgroundWorkerHandle, generation) == 8);

static mut BackgroundWorkerData: *mut BackgroundWorkerArray = null_mut();

/* &BackgroundWorkerData->slot[slotno] */
#[inline(always)]
unsafe fn slot_at(slotno: c_int) -> *mut BackgroundWorkerSlot {
    (&raw mut (*BackgroundWorkerData).slot)
        .cast::<BackgroundWorkerSlot>()
        .offset(slotno as isize)
}

/*
 * static void BackgroundWorkerShmemRequest(void *arg);
 * static void BackgroundWorkerShmemInit(void *arg);
 */

#[unsafe(no_mangle)]
pub static BackgroundWorkerShmemCallbacks: ShmemCallbacks = ShmemCallbacks {
    flags: 0,
    request_fn: Some(BackgroundWorkerShmemRequest),
    init_fn: Some(BackgroundWorkerShmemInit),
    attach_fn: None,
    opaque_arg: null_mut(),
};

/* BackgroundWorkerShmemCallbacks has the type storage/subsystems.h declares */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*const ShmemCallbacks; 2] = [
            &raw const pg_sys::BackgroundWorkerShmemCallbacks,
            &raw const BackgroundWorkerShmemCallbacks,
        ];
    }
};

/*
 * List of internal background worker entry points.  We need this for
 * reasons explained in LookupBackgroundWorkerFunction(), below.
 */
#[repr(C)]
struct InternalBGWorker {
    fn_name: *const c_char,
    fn_addr: bgworker_main_type,
}

/* the layout of the C's anonymous struct (checked against the C with
 * offsetof) */
const _: () = assert!(size_of::<InternalBGWorker>() == 16);
const _: () = assert!(offset_of!(InternalBGWorker, fn_name) == 0);
const _: () = assert!(offset_of!(InternalBGWorker, fn_addr) == 8);

/*
 * A Rust static must be Sync, which a struct holding a raw pointer is not by
 * default; each fn_name points to a string literal, and nothing writes to
 * the array, as the C's const array is never written.
 */
unsafe impl Sync for InternalBGWorker {}

static InternalBGWorkers: [InternalBGWorker; 7] = [
    InternalBGWorker {
        fn_name: c"ApplyLauncherMain".as_ptr(),
        fn_addr: Some(ApplyLauncherMain),
    },
    InternalBGWorker {
        fn_name: c"ApplyWorkerMain".as_ptr(),
        fn_addr: Some(ApplyWorkerMain),
    },
    InternalBGWorker {
        fn_name: c"ParallelApplyWorkerMain".as_ptr(),
        fn_addr: Some(ParallelApplyWorkerMain),
    },
    InternalBGWorker {
        fn_name: c"ParallelWorkerMain".as_ptr(),
        fn_addr: Some(ParallelWorkerMain),
    },
    InternalBGWorker {
        fn_name: c"RepackWorkerMain".as_ptr(),
        fn_addr: Some(RepackWorkerMain),
    },
    InternalBGWorker {
        fn_name: c"SequenceSyncWorkerMain".as_ptr(),
        fn_addr: Some(SequenceSyncWorkerMain),
    },
    InternalBGWorker {
        fn_name: c"TableSyncWorkerMain".as_ptr(),
        fn_addr: Some(TableSyncWorkerMain),
    },
];

/* Private functions. */
/* static bgworker_main_type LookupBackgroundWorkerFunction(const char *libraryname, const char *funcname); */

/*
 * Register shared memory needed for background workers.
 */
unsafe extern "C" fn BackgroundWorkerShmemRequest(_arg: *mut c_void) {
    let mut size: Size;

    /* Array of workers is variably sized. */
    size = offset_of!(BackgroundWorkerArray, slot);
    size = add_size(
        size,
        /* the int converted to Size */
        mul_size(
            max_worker_processes as Size,
            size_of::<BackgroundWorkerSlot>(),
        ),
    );
    /* the Size is converted to the field's ssize_t */
    ShmemRequestStruct!(
        name: c"Background Worker Data".as_ptr(),
        size: size as isize,
        ptr: (&raw mut BackgroundWorkerData).cast::<*mut c_void>(),
    );
}

/*
 * Initialize shared memory for background workers.
 */
unsafe extern "C" fn BackgroundWorkerShmemInit(_arg: *mut c_void) {
    let mut iter: dlist_iter = dlist_iter {
        cur: null_mut(),
        end: null_mut(),
    }; /* uninitialized in the C */
    let mut slotno: c_int = 0;

    (*BackgroundWorkerData).total_slots = max_worker_processes;
    (*BackgroundWorkerData).parallel_register_count = 0;
    (*BackgroundWorkerData).parallel_terminate_count = 0;

    /*
     * Copy contents of worker list into shared memory.  Record the shared
     * memory slot assigned to each worker.  This ensures a 1-to-1
     * correspondence between the postmaster's private list and the array in
     * shared memory.
     */
    dlist_foreach!(iter, &raw mut BackgroundWorkerList, {
        let slot: *mut BackgroundWorkerSlot = slot_at(slotno);
        let rw: *mut RegisteredBgWorker;

        rw = dlist_container!(RegisteredBgWorker, rw_lnode, iter.cur);
        Assert!(slotno < max_worker_processes);
        (*slot).in_use = true;
        (*slot).terminate = false;
        (*slot).pid = InvalidPid;
        (*slot).generation = 0;
        (*rw).rw_shmem_slot = slotno;
        (*rw).rw_worker.bgw_notify_pid = 0; /* might be reinit after crash */
        memcpy(
            (&raw mut (*slot).worker).cast::<c_void>(),
            (&raw const (*rw).rw_worker).cast::<c_void>(),
            size_of::<BackgroundWorker>(),
        );
        /* slotno is below max_worker_processes, the number of workers
         * RegisterBackgroundWorker() lets into the list */
        slotno += 1;
    });

    /*
     * Mark any remaining slots as not in use.
     */
    while slotno < max_worker_processes {
        let slot: *mut BackgroundWorkerSlot = slot_at(slotno);

        (*slot).in_use = false;
        slotno += 1;
    }
}

/*
 * Search the postmaster's backend-private list of RegisteredBgWorker objects
 * for the one that maps to the given slot number.
 */
unsafe fn FindRegisteredWorkerBySlotNumber(slotno: c_int) -> *mut RegisteredBgWorker {
    let mut iter: dlist_iter = dlist_iter {
        cur: null_mut(),
        end: null_mut(),
    }; /* uninitialized in the C */

    dlist_foreach!(iter, &raw mut BackgroundWorkerList, {
        let rw: *mut RegisteredBgWorker;

        rw = dlist_container!(RegisteredBgWorker, rw_lnode, iter.cur);
        if (*rw).rw_shmem_slot == slotno {
            return rw;
        }
    });

    null_mut()
}

/*
 * Notice changes to shared memory made by other backends.
 * Accept new worker requests only if allow_new_workers is true.
 *
 * This code runs in the postmaster, so we must be very careful not to assume
 * that shared memory contents are sane.  Otherwise, a rogue backend could
 * take out the postmaster.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn BackgroundWorkerStateChange(allow_new_workers: bool) {
    pg_func!(BackgroundWorkerStateChange);
    let mut slotno: c_int;

    /*
     * The total number of slots stored in shared memory should match our
     * notion of max_worker_processes.  If it does not, something is very
     * wrong.  Further down, we always refer to this value as
     * max_worker_processes, in case shared memory gets corrupted while we're
     * looping.
     */
    if max_worker_processes != (*BackgroundWorkerData).total_slots {
        ereport!(
            LOG,
            errmsg!(
                "inconsistent background worker state (\"max_worker_processes\"=%d, total slots=%d)",
                max_worker_processes,
                (*BackgroundWorkerData).total_slots
            )
        );
        return;
    }

    /*
     * Iterate through slots, looking for newly-registered workers or workers
     * who must die.
     */
    slotno = 0;
    while slotno < max_worker_processes {
        let slot: *mut BackgroundWorkerSlot = slot_at(slotno);
        let mut rw: *mut RegisteredBgWorker;

        if !(*slot).in_use {
            slotno += 1;
            continue;
        }

        /*
         * Make sure we don't see the in_use flag before the updated slot
         * contents.
         */
        pg_read_barrier();

        /* See whether we already know about this worker. */
        rw = FindRegisteredWorkerBySlotNumber(slotno);
        if !rw.is_null() {
            /*
             * In general, the worker data can't change after it's initially
             * registered.  However, someone can set the terminate flag.
             */
            if (*slot).terminate && !(*rw).rw_terminate {
                (*rw).rw_terminate = true;
                if (*rw).rw_pid != 0 {
                    kill((*rw).rw_pid, SIGTERM);
                } else {
                    /* Report never-started, now-terminated worker as dead. */
                    ReportBackgroundWorkerPID(rw);
                }
            }
            slotno += 1;
            continue;
        }

        /*
         * If we aren't allowing new workers, then immediately mark it for
         * termination; the next stanza will take care of cleaning it up.
         * Doing this ensures that any process waiting for the worker will get
         * awoken, even though the worker will never be allowed to run.
         */
        if !allow_new_workers {
            (*slot).terminate = true;
        }

        /*
         * If the worker is marked for termination, we don't need to add it to
         * the registered workers list; we can just free the slot. However, if
         * bgw_notify_pid is set, the process that registered the worker may
         * need to know that we've processed the terminate request, so be sure
         * to signal it.
         */
        if (*slot).terminate {
            let notify_pid: c_int;

            /*
             * We need a memory barrier here to make sure that the load of
             * bgw_notify_pid and the update of parallel_terminate_count
             * complete before the store to in_use.
             */
            notify_pid = (*slot).worker.bgw_notify_pid;
            if ((*slot).worker.bgw_flags & BGWORKER_CLASS_PARALLEL) != 0 {
                (*BackgroundWorkerData).parallel_terminate_count = (*BackgroundWorkerData)
                    .parallel_terminate_count
                    .wrapping_add(1);
            }
            (*slot).pid = 0;

            pg_memory_barrier();
            (*slot).in_use = false;

            if notify_pid != 0 {
                kill(notify_pid, SIGUSR1);
            }

            slotno += 1;
            continue;
        }

        /*
         * Copy the registration data into the registered workers list.
         */
        rw = MemoryContextAllocExtended(
            PostmasterContext,
            size_of::<RegisteredBgWorker>(),
            MCXT_ALLOC_NO_OOM | MCXT_ALLOC_ZERO,
        )
        .cast::<RegisteredBgWorker>();
        if rw.is_null() {
            ereport!(
                LOG,
                errcode(ERRCODE_OUT_OF_MEMORY),
                errmsg!("out of memory")
            );
            return;
        }

        /*
         * Copy strings in a paranoid way.  If shared memory is corrupted, the
         * source data might not even be NUL-terminated.
         */
        ascii_safe_strlcpy(
            (&raw mut (*rw).rw_worker.bgw_name).cast::<c_char>(),
            (&raw const (*slot).worker.bgw_name).cast::<c_char>(),
            BGW_MAXLEN as usize,
        );
        ascii_safe_strlcpy(
            (&raw mut (*rw).rw_worker.bgw_type).cast::<c_char>(),
            (&raw const (*slot).worker.bgw_type).cast::<c_char>(),
            BGW_MAXLEN as usize,
        );
        ascii_safe_strlcpy(
            (&raw mut (*rw).rw_worker.bgw_library_name).cast::<c_char>(),
            (&raw const (*slot).worker.bgw_library_name).cast::<c_char>(),
            MAXPGPATH as usize,
        );
        ascii_safe_strlcpy(
            (&raw mut (*rw).rw_worker.bgw_function_name).cast::<c_char>(),
            (&raw const (*slot).worker.bgw_function_name).cast::<c_char>(),
            BGW_MAXLEN as usize,
        );

        /*
         * Copy various fixed-size fields.
         *
         * flags, start_time, and restart_time are examined by the postmaster,
         * but nothing too bad will happen if they are corrupted.  The
         * remaining fields will only be examined by the child process.  It
         * might crash, but we won't.
         */
        (*rw).rw_worker.bgw_flags = (*slot).worker.bgw_flags;
        (*rw).rw_worker.bgw_start_time = (*slot).worker.bgw_start_time;
        (*rw).rw_worker.bgw_restart_time = (*slot).worker.bgw_restart_time;
        (*rw).rw_worker.bgw_main_arg = (*slot).worker.bgw_main_arg;
        memcpy(
            (&raw mut (*rw).rw_worker.bgw_extra).cast::<c_void>(),
            (&raw const (*slot).worker.bgw_extra).cast::<c_void>(),
            BGW_EXTRALEN as usize,
        );

        /*
         * Copy the PID to be notified about state changes, but only if the
         * postmaster knows about a backend with that PID.  It isn't an error
         * if the postmaster doesn't know about the PID, because the backend
         * that requested the worker could have died (or been killed) just
         * after doing so.  Nonetheless, at least until we get some experience
         * with how this plays out in the wild, log a message at a relative
         * high debug level.
         */
        (*rw).rw_worker.bgw_notify_pid = (*slot).worker.bgw_notify_pid;
        if !PostmasterMarkPIDForWorkerNotify((*rw).rw_worker.bgw_notify_pid) {
            elog!(
                DEBUG1,
                "worker notification PID %d is not valid",
                (*rw).rw_worker.bgw_notify_pid as c_int
            );
            (*rw).rw_worker.bgw_notify_pid = 0;
        }

        /* Initialize postmaster bookkeeping. */
        (*rw).rw_pid = 0;
        (*rw).rw_crashed_at = 0;
        (*rw).rw_shmem_slot = slotno;
        (*rw).rw_terminate = false;

        /* Log it! */
        ereport!(
            DEBUG1,
            errmsg_internal!(
                "registering background worker \"%s\"",
                (&raw const (*rw).rw_worker.bgw_name).cast::<c_char>()
            )
        );

        dlist_push_head(&raw mut BackgroundWorkerList, &raw mut (*rw).rw_lnode);

        slotno += 1;
    }
}

/*
 * Forget about a background worker that's no longer needed.
 *
 * NOTE: The entry is unlinked from BackgroundWorkerList.  If the caller is
 * iterating through it, better use a mutable iterator!
 *
 * Caller is responsible for notifying bgw_notify_pid, if appropriate.
 *
 * This function must be invoked only in the postmaster.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ForgetBackgroundWorker(rw: *mut RegisteredBgWorker) {
    pg_func!(ForgetBackgroundWorker);
    let slot: *mut BackgroundWorkerSlot;

    Assert!((*rw).rw_shmem_slot < max_worker_processes);
    slot = slot_at((*rw).rw_shmem_slot);
    Assert!((*slot).in_use);

    /*
     * We need a memory barrier here to make sure that the update of
     * parallel_terminate_count completes before the store to in_use.
     */
    if ((*rw).rw_worker.bgw_flags & BGWORKER_CLASS_PARALLEL) != 0 {
        (*BackgroundWorkerData).parallel_terminate_count = (*BackgroundWorkerData)
            .parallel_terminate_count
            .wrapping_add(1);
    }

    pg_memory_barrier();
    (*slot).in_use = false;

    ereport!(
        DEBUG1,
        errmsg_internal!(
            "unregistering background worker \"%s\"",
            (&raw const (*rw).rw_worker.bgw_name).cast::<c_char>()
        )
    );

    dlist_delete(&raw mut (*rw).rw_lnode);
    pfree(rw.cast::<c_void>());
}

/*
 * Report the PID of a newly-launched background worker in shared memory.
 *
 * This function should only be called from the postmaster.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReportBackgroundWorkerPID(rw: *mut RegisteredBgWorker) {
    let slot: *mut BackgroundWorkerSlot;

    Assert!((*rw).rw_shmem_slot < max_worker_processes);
    slot = slot_at((*rw).rw_shmem_slot);
    (*slot).pid = (*rw).rw_pid;

    if (*rw).rw_worker.bgw_notify_pid != 0 {
        kill((*rw).rw_worker.bgw_notify_pid, SIGUSR1);
    }
}

/*
 * Report that the PID of a background worker is now zero because a
 * previously-running background worker has exited.
 *
 * NOTE: The entry may be unlinked from BackgroundWorkerList.  If the caller
 * is iterating through it, better use a mutable iterator!
 *
 * This function should only be called from the postmaster.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReportBackgroundWorkerExit(rw: *mut RegisteredBgWorker) {
    let slot: *mut BackgroundWorkerSlot;
    let notify_pid: c_int;

    Assert!((*rw).rw_shmem_slot < max_worker_processes);
    slot = slot_at((*rw).rw_shmem_slot);
    (*slot).pid = (*rw).rw_pid;
    notify_pid = (*rw).rw_worker.bgw_notify_pid;

    /*
     * If this worker is slated for deregistration, do that before notifying
     * the process which started it.  Otherwise, if that process tries to
     * reuse the slot immediately, it might not be available yet.  In theory
     * that could happen anyway if the process checks slot->pid at just the
     * wrong moment, but this makes the window narrower.
     */
    if (*rw).rw_terminate || (*rw).rw_worker.bgw_restart_time == BGW_NEVER_RESTART {
        ForgetBackgroundWorker(rw);
    }

    if notify_pid != 0 {
        kill(notify_pid, SIGUSR1);
    }
}

/*
 * Cancel SIGUSR1 notifications for a PID belonging to an exiting backend.
 *
 * This function should only be called from the postmaster.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn BackgroundWorkerStopNotifications(pid: pid_t) {
    let mut iter: dlist_iter = dlist_iter {
        cur: null_mut(),
        end: null_mut(),
    }; /* uninitialized in the C */

    dlist_foreach!(iter, &raw mut BackgroundWorkerList, {
        let rw: *mut RegisteredBgWorker;

        rw = dlist_container!(RegisteredBgWorker, rw_lnode, iter.cur);
        if (*rw).rw_worker.bgw_notify_pid == pid {
            (*rw).rw_worker.bgw_notify_pid = 0;
        }
    });
}

/*
 * Cancel any not-yet-started worker requests that have waiting processes.
 *
 * This is called during a normal ("smart" or "fast") database shutdown.
 * After this point, no new background workers will be started, so anything
 * that might be waiting for them needs to be kicked off its wait.  We do
 * that by canceling the bgworker registration entirely, which is perhaps
 * overkill, but since we're shutting down it does not matter whether the
 * registration record sticks around.
 *
 * This function should only be called from the postmaster.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ForgetUnstartedBackgroundWorkers() {
    let mut iter: dlist_mutable_iter = dlist_mutable_iter {
        cur: null_mut(),
        next: null_mut(),
        end: null_mut(),
    }; /* uninitialized in the C */

    dlist_foreach_modify!(iter, &raw mut BackgroundWorkerList, {
        let rw: *mut RegisteredBgWorker;
        let slot: *mut BackgroundWorkerSlot;

        rw = dlist_container!(RegisteredBgWorker, rw_lnode, iter.cur);
        Assert!((*rw).rw_shmem_slot < max_worker_processes);
        slot = slot_at((*rw).rw_shmem_slot);

        /* If it's not yet started, and there's someone waiting ... */
        if (*slot).pid == InvalidPid && (*rw).rw_worker.bgw_notify_pid != 0 {
            /* ... then zap it, and notify the waiter */
            let notify_pid: c_int = (*rw).rw_worker.bgw_notify_pid;

            ForgetBackgroundWorker(rw);
            if notify_pid != 0 {
                kill(notify_pid, SIGUSR1);
            }
        }
    });
}

/*
 * Reset background worker crash state.
 *
 * We assume that, after a crash-and-restart cycle, background workers without
 * the never-restart flag should be restarted immediately, instead of waiting
 * for bgw_restart_time to elapse.  On the other hand, workers with that flag
 * should be forgotten immediately, since we won't ever restart them.
 *
 * This function should only be called from the postmaster.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ResetBackgroundWorkerCrashTimes() {
    let mut iter: dlist_mutable_iter = dlist_mutable_iter {
        cur: null_mut(),
        next: null_mut(),
        end: null_mut(),
    }; /* uninitialized in the C */

    dlist_foreach_modify!(iter, &raw mut BackgroundWorkerList, {
        let rw: *mut RegisteredBgWorker;

        rw = dlist_container!(RegisteredBgWorker, rw_lnode, iter.cur);

        if (*rw).rw_worker.bgw_restart_time == BGW_NEVER_RESTART {
            /*
             * Workers marked BGW_NEVER_RESTART shouldn't get relaunched after
             * the crash, so forget about them.  (If we wait until after the
             * crash to forget about them, and they are parallel workers,
             * parallel_terminate_count will get incremented after we've
             * already zeroed parallel_register_count, which would be bad.)
             */
            ForgetBackgroundWorker(rw);
        } else {
            /*
             * The accounting which we do via parallel_register_count and
             * parallel_terminate_count would get messed up if a worker marked
             * parallel could survive a crash and restart cycle. All such
             * workers should be marked BGW_NEVER_RESTART, and thus control
             * should never reach this branch.
             */
            Assert!(((*rw).rw_worker.bgw_flags & BGWORKER_CLASS_PARALLEL) == 0);

            /*
             * Allow this worker to be restarted immediately after we finish
             * resetting.
             */
            (*rw).rw_crashed_at = 0;
            (*rw).rw_pid = 0;

            /*
             * If there was anyone waiting for it, they're history.
             */
            (*rw).rw_worker.bgw_notify_pid = 0;
        }
    });
}

/*
 * Complain about the BackgroundWorker definition using error level elevel.
 * Return true if it looks ok, false if not (unless elevel >= ERROR, in
 * which case we won't return at all in the not-OK case).
 */
unsafe fn SanityCheckBackgroundWorker(worker: *mut BackgroundWorker, elevel: c_int) -> bool {
    pg_func!(SanityCheckBackgroundWorker);

    /* sanity check for flags */

    /*
     * We used to support workers not connected to shared memory, but don't
     * anymore. Thus this is a required flag now. We're not removing the flag
     * for compatibility reasons and because the flag still provides some
     * signal when reading code.
     */
    if ((*worker).bgw_flags & BGWORKER_SHMEM_ACCESS) == 0 {
        ereport!(
            elevel,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!(
                "background worker \"%s\": background workers without shared memory access are not supported",
                (&raw const (*worker).bgw_name).cast::<c_char>()
            )
        );
        return false;
    }

    if ((*worker).bgw_flags & BGWORKER_BACKEND_DATABASE_CONNECTION) != 0 {
        if (*worker).bgw_start_time == BgWorkerStart_PostmasterStart {
            ereport!(
                elevel,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!(
                    "background worker \"%s\": cannot request database access if starting at postmaster start",
                    (&raw const (*worker).bgw_name).cast::<c_char>()
                )
            );
            return false;
        }

        /* XXX other checks? */
    }

    /* Interruptible workers require a database connection */
    if ((*worker).bgw_flags & BGWORKER_INTERRUPTIBLE) != 0
        && ((*worker).bgw_flags & BGWORKER_BACKEND_DATABASE_CONNECTION) == 0
    {
        ereport!(
            elevel,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!(
                "background worker \"%s\": cannot make background workers interruptible without database access",
                (&raw const (*worker).bgw_name).cast::<c_char>()
            )
        );
        return false;
    }

    /* the int bgw_restart_time is converted to int64 for the comparison
     * with USECS_PER_DAY / 1000 */
    if ((*worker).bgw_restart_time < 0 && (*worker).bgw_restart_time != BGW_NEVER_RESTART)
        || ((*worker).bgw_restart_time as int64 > USECS_PER_DAY / 1000)
    {
        ereport!(
            elevel,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!(
                "background worker \"%s\": invalid restart interval",
                (&raw const (*worker).bgw_name).cast::<c_char>()
            )
        );
        return false;
    }

    /*
     * Parallel workers may not be configured for restart, because the
     * parallel_register_count/parallel_terminate_count accounting can't
     * handle parallel workers lasting through a crash-and-restart cycle.
     */
    if (*worker).bgw_restart_time != BGW_NEVER_RESTART
        && ((*worker).bgw_flags & BGWORKER_CLASS_PARALLEL) != 0
    {
        ereport!(
            elevel,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!(
                "background worker \"%s\": parallel workers may not be configured for restart",
                (&raw const (*worker).bgw_name).cast::<c_char>()
            )
        );
        return false;
    }

    /*
     * If bgw_type is not filled in, use bgw_name.
     */
    if strcmp(
        (&raw const (*worker).bgw_type).cast::<c_char>(),
        c"".as_ptr(),
    ) == 0
    {
        strcpy(
            (&raw mut (*worker).bgw_type).cast::<c_char>(),
            (&raw const (*worker).bgw_name).cast::<c_char>(),
        );
    }

    true
}

/*
 * Main entry point for background worker processes.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn BackgroundWorkerMain(
    startup_data: *const c_void,
    startup_data_len: usize,
) {
    pg_func!(BackgroundWorkerMain);
    /* sigjmp_buf local_sigjmp_buf: in sigsetjmp_block() */
    let worker: *mut BackgroundWorker;
    let mut entrypt: bgworker_main_type = None; /* uninitialized in the C */

    if startup_data.is_null() {
        elog!(FATAL, "unable to find bgworker entry");
    }
    Assert!(startup_data_len == size_of::<BackgroundWorker>());
    worker = MemoryContextAlloc(TopMemoryContext, size_of::<BackgroundWorker>())
        .cast::<BackgroundWorker>();
    memcpy(
        worker.cast::<c_void>(),
        startup_data,
        size_of::<BackgroundWorker>(),
    );

    /*
     * Now that we're done reading the startup data, release postmaster's
     * working memory context.
     */
    if !PostmasterContext.is_null() {
        MemoryContextDelete(PostmasterContext);
        PostmasterContext = null_mut();
    }

    MyBgworkerEntry = worker;
    init_ps_display((&raw const (*worker).bgw_name).cast::<c_char>());

    Assert!(GetProcessingMode() == InitProcessing);

    /* Apply PostAuthDelay */
    if PostAuthDelay > 0 {
        /* computed in long */
        pg_usleep((PostAuthDelay as c_long).wrapping_mul(1000000));
    }

    /*
     * Set up signal handlers.
     */
    if ((*worker).bgw_flags & BGWORKER_BACKEND_DATABASE_CONNECTION) != 0 {
        /*
         * SIGINT is used to signal canceling the current action
         */
        pqsignal(SIGINT, Some(StatementCancelHandler));
        pqsignal(SIGUSR1, Some(procsignal_sigusr1_handler));
        pqsignal(SIGFPE, Some(FloatExceptionHandler));

        /* XXX Any other handlers needed here? */
    } else {
        pqsignal(SIGINT, PG_SIG_IGN());
        pqsignal(SIGUSR1, PG_SIG_IGN());
        pqsignal(SIGFPE, PG_SIG_IGN());
    }
    pqsignal(SIGTERM, Some(die));
    /* SIGQUIT handler was already set up by InitPostmasterChild */
    pqsignal(SIGHUP, PG_SIG_IGN());

    InitializeTimeouts(); /* establishes SIGALRM handler */

    pqsignal(SIGPIPE, PG_SIG_IGN());
    pqsignal(SIGUSR2, PG_SIG_IGN());
    pqsignal(SIGCHLD, PG_SIG_DFL());

    /*
     * If an exception is encountered, processing resumes here.
     *
     * We just need to clean up, report the error, and go away.
     */
    sigsetjmp_block(
        || {
            /* Since not using PG_TRY, must reset error stack by hand */
            error_context_stack = null_mut();

            /* Prevent interrupts while cleaning up */
            HOLD_INTERRUPTS();

            /*
             * sigsetjmp will have blocked all signals, but we may need to accept
             * signals while communicating with our parallel leader.  Once we've
             * done HOLD_INTERRUPTS() it should be safe to unblock signals.
             */
            BackgroundWorkerUnblockSignals();

            /* Report the error to the parallel leader and the server log */
            EmitErrorReport();

            /*
             * Do we need more cleanup here?  For shmem-connected bgworkers, we
             * will call InitProcess below, which will install ProcKill as exit
             * callback.  That will take care of releasing locks, etc.
             */

            /* and go away */
            proc_exit(1);
        },
        || {
            /* We can now handle ereport(ERROR) */
            /* PG_exception_stack = &local_sigjmp_buf; (sigsetjmp_block's) */

            /*
             * Create a per-backend PGPROC struct in shared memory.  We must do this
             * before we can use LWLocks or access any shared memory.
             */
            InitProcess();

            /*
             * Early initialization.
             */
            BaseInit();

            /*
             * Look up the entry point function, loading its library if necessary.
             */
            entrypt = LookupBackgroundWorkerFunction(
                (&raw const (*worker).bgw_library_name).cast::<c_char>(),
                (&raw const (*worker).bgw_function_name).cast::<c_char>(),
            );

            /*
             * Note that in normal processes, we would call InitPostgres here.  For a
             * worker, however, we don't know what database to connect to, yet; so we
             * need to wait until the user code does it via
             * BackgroundWorkerInitializeConnection().
             */

            /*
             * Now invoke the user-defined worker code
             */
            entrypt.unwrap_unchecked()((*worker).bgw_main_arg);

            /* ... and if it returns, we're done */
            proc_exit(0);
        },
    );
}

/*
 * Connect background worker to a database.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn BackgroundWorkerInitializeConnection(
    dbname: *const c_char,
    username: *const c_char,
    flags: uint32,
) {
    pg_func!(BackgroundWorkerInitializeConnection);
    let worker: *mut BackgroundWorker = MyBgworkerEntry;
    let mut init_flags: uint32 = 0; /* never honor session_preload_libraries */

    /* ignore datallowconn and ACL_CONNECT? */
    if flags & BGWORKER_BYPASS_ALLOWCONN as uint32 != 0 {
        init_flags |= INIT_PG_OVERRIDE_ALLOW_CONNS as uint32;
    }
    /* ignore rolcanlogin? */
    if flags & BGWORKER_BYPASS_ROLELOGINCHECK as uint32 != 0 {
        init_flags |= INIT_PG_OVERRIDE_ROLE_LOGIN as uint32;
    }

    /* XXX is this the right errcode? */
    if ((*worker).bgw_flags & BGWORKER_BACKEND_DATABASE_CONNECTION) == 0 {
        ereport!(
            FATAL,
            errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
            errmsg!("database connection requirement not indicated during registration")
        );
    }

    InitPostgres(
        dbname,
        InvalidOid as Oid, /* database to connect to */
        username,
        InvalidOid as Oid, /* role to connect as */
        init_flags,
        null_mut(), /* no out_dbname */
    );

    /* it had better not gotten out of "init" mode yet */
    if !IsInitProcessingMode() {
        ereport!(
            ERROR,
            errmsg!("invalid processing mode in background worker")
        );
    }
    SetProcessingMode(NormalProcessing);
}

/*
 * Connect background worker to a database using OIDs.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn BackgroundWorkerInitializeConnectionByOid(
    dboid: Oid,
    useroid: Oid,
    flags: uint32,
) {
    pg_func!(BackgroundWorkerInitializeConnectionByOid);
    let worker: *mut BackgroundWorker = MyBgworkerEntry;
    let mut init_flags: uint32 = 0; /* never honor session_preload_libraries */

    /* ignore datallowconn and ACL_CONNECT? */
    if flags & BGWORKER_BYPASS_ALLOWCONN as uint32 != 0 {
        init_flags |= INIT_PG_OVERRIDE_ALLOW_CONNS as uint32;
    }
    /* ignore rolcanlogin? */
    if flags & BGWORKER_BYPASS_ROLELOGINCHECK as uint32 != 0 {
        init_flags |= INIT_PG_OVERRIDE_ROLE_LOGIN as uint32;
    }

    /* XXX is this the right errcode? */
    if ((*worker).bgw_flags & BGWORKER_BACKEND_DATABASE_CONNECTION) == 0 {
        ereport!(
            FATAL,
            errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
            errmsg!("database connection requirement not indicated during registration")
        );
    }

    InitPostgres(
        null(),
        dboid, /* database to connect to */
        null(),
        useroid, /* role to connect as */
        init_flags,
        null_mut(), /* no out_dbname */
    );

    /* it had better not gotten out of "init" mode yet */
    if !IsInitProcessingMode() {
        ereport!(
            ERROR,
            errmsg!("invalid processing mode in background worker")
        );
    }
    SetProcessingMode(NormalProcessing);
}

/*
 * Block/unblock signals in a background worker
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn BackgroundWorkerBlockSignals() {
    sigprocmask(SIG_SETMASK, &raw const BlockSig, null_mut());
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn BackgroundWorkerUnblockSignals() {
    sigprocmask(SIG_SETMASK, &raw const UnBlockSig, null_mut());
}

/*
 * Register a new static background worker.
 *
 * This can only be called directly from postmaster or in the _PG_init
 * function of a module library that's loaded by shared_preload_libraries;
 * otherwise it will have no effect.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RegisterBackgroundWorker(worker: *mut BackgroundWorker) {
    pg_func!(RegisterBackgroundWorker);
    let rw: *mut RegisteredBgWorker;
    static mut numworkers: c_int = 0;

    /*
     * Static background workers can only be registered in the postmaster
     * process.
     */
    if IsUnderPostmaster || !IsPostmasterEnvironment {
        /*
         * In EXEC_BACKEND or single-user mode, we process
         * shared_preload_libraries in backend processes too.  We cannot
         * register static background workers at that stage, but many
         * libraries' _PG_init() functions don't distinguish whether they're
         * being loaded in the postmaster or in a backend, they just check
         * process_shared_preload_libraries_in_progress.  It's a bit sloppy,
         * but for historical reasons we tolerate it.  In EXEC_BACKEND mode,
         * the background workers should already have been registered when the
         * library was loaded in postmaster.
         */
        if process_shared_preload_libraries_in_progress {
            return;
        }
        ereport!(
            LOG,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!(
                "background worker \"%s\": must be registered in \"shared_preload_libraries\"",
                (&raw const (*worker).bgw_name).cast::<c_char>()
            )
        );
        return;
    }

    /*
     * Cannot register static background workers after calling
     * BackgroundWorkerShmemInit().
     */
    if !BackgroundWorkerData.is_null() {
        elog!(
            ERROR,
            "cannot register background worker \"%s\" after shmem init",
            (&raw const (*worker).bgw_name).cast::<c_char>()
        );
    }

    ereport!(
        DEBUG1,
        errmsg_internal!(
            "registering background worker \"%s\"",
            (&raw const (*worker).bgw_name).cast::<c_char>()
        )
    );

    if !SanityCheckBackgroundWorker(worker, LOG) {
        return;
    }

    if (*worker).bgw_notify_pid != 0 {
        ereport!(
            LOG,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!(
                "background worker \"%s\": only dynamic background workers can request notification",
                (&raw const (*worker).bgw_name).cast::<c_char>()
            )
        );
        return;
    }

    /*
     * Enforce maximum number of workers.  Note this is overly restrictive: we
     * could allow more non-shmem-connected workers, because these don't count
     * towards the MAX_BACKENDS limit elsewhere.  For now, it doesn't seem
     * important to relax this restriction.
     */
    /* ++numworkers: counts every registration that gets here */
    numworkers = numworkers.wrapping_add(1);
    if numworkers > max_worker_processes {
        ereport!(
            LOG,
            errcode(ERRCODE_CONFIGURATION_LIMIT_EXCEEDED),
            errmsg!("too many background workers"),
            errdetail_plural!(
                "Up to %d background worker can be registered with the current settings.",
                "Up to %d background workers can be registered with the current settings.",
                max_worker_processes as c_ulong,
                max_worker_processes
            ),
            errhint!(
                "Consider increasing the configuration parameter \"%s\".",
                c"max_worker_processes".as_ptr()
            )
        );
        return;
    }

    /*
     * Copy the registration data into the registered workers list.
     */
    rw = MemoryContextAllocExtended(
        PostmasterContext,
        size_of::<RegisteredBgWorker>(),
        MCXT_ALLOC_NO_OOM,
    )
    .cast::<RegisteredBgWorker>();
    if rw.is_null() {
        ereport!(
            LOG,
            errcode(ERRCODE_OUT_OF_MEMORY),
            errmsg!("out of memory")
        );
        return;
    }

    /* rw->rw_worker = *worker; */
    copy_nonoverlapping(worker.cast_const(), &raw mut (*rw).rw_worker, 1);
    (*rw).rw_pid = 0;
    (*rw).rw_crashed_at = 0;
    (*rw).rw_terminate = false;

    dlist_push_head(&raw mut BackgroundWorkerList, &raw mut (*rw).rw_lnode);
}

/*
 * Register a new background worker from a regular backend.
 *
 * Returns true on success and false on failure.  Failure typically indicates
 * that no background worker slots are currently available.
 *
 * If handle != NULL, we'll set *handle to a pointer that can subsequently
 * be used as an argument to GetBackgroundWorkerPid().  The caller can
 * free this pointer using pfree(), if desired.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RegisterDynamicBackgroundWorker(
    worker: *mut BackgroundWorker,
    handle: *mut *mut pg_sys::BackgroundWorkerHandle,
) -> bool {
    let handle: *mut *mut BackgroundWorkerHandle = handle.cast();
    let mut slotno: c_int;
    let mut success: bool = false;
    let parallel: bool;
    let mut generation: uint64 = 0;

    /*
     * We can't register dynamic background workers from the postmaster. If
     * this is a standalone backend, we're the only process and can't start
     * any more.  In a multi-process environment, it might be theoretically
     * possible, but we don't currently support it due to locking
     * considerations; see comments on the BackgroundWorkerSlot data
     * structure.
     */
    if !IsUnderPostmaster {
        return false;
    }

    if !SanityCheckBackgroundWorker(worker, ERROR) {
        return false;
    }

    parallel = ((*worker).bgw_flags & BGWORKER_CLASS_PARALLEL) != 0;

    LWLockAcquire(BackgroundWorkerLock(), LW_EXCLUSIVE);

    /*
     * If this is a parallel worker, check whether there are already too many
     * parallel workers; if so, don't register another one.  Our view of
     * parallel_terminate_count may be slightly stale, but that doesn't really
     * matter: we would have gotten the same result if we'd arrived here
     * slightly earlier anyway.  There's no help for it, either, since the
     * postmaster must not take locks; a memory barrier wouldn't guarantee
     * anything useful.
     */
    /* the uint32 difference; the int max_parallel_workers is converted to
     * uint32 for the comparison */
    if parallel
        && ((*BackgroundWorkerData)
            .parallel_register_count
            .wrapping_sub((*BackgroundWorkerData).parallel_terminate_count))
            >= max_parallel_workers as uint32
    {
        Assert!(
            (*BackgroundWorkerData)
                .parallel_register_count
                .wrapping_sub((*BackgroundWorkerData).parallel_terminate_count)
                <= MAX_PARALLEL_WORKER_LIMIT as uint32
        );
        LWLockRelease(BackgroundWorkerLock());
        return false;
    }

    /*
     * Look for an unused slot.  If we find one, grab it.
     */
    slotno = 0;
    while slotno < (*BackgroundWorkerData).total_slots {
        let slot: *mut BackgroundWorkerSlot = slot_at(slotno);

        if !(*slot).in_use {
            memcpy(
                (&raw mut (*slot).worker).cast::<c_void>(),
                worker.cast::<c_void>(),
                size_of::<BackgroundWorker>(),
            );
            (*slot).pid = InvalidPid; /* indicates not started yet */
            (*slot).generation = (*slot).generation.wrapping_add(1);
            (*slot).terminate = false;
            generation = (*slot).generation;
            if parallel {
                (*BackgroundWorkerData).parallel_register_count = (*BackgroundWorkerData)
                    .parallel_register_count
                    .wrapping_add(1);
            }

            /*
             * Make sure postmaster doesn't see the slot as in use before it
             * sees the new contents.
             */
            pg_write_barrier();

            (*slot).in_use = true;
            success = true;
            break;
        }
        slotno += 1;
    }

    LWLockRelease(BackgroundWorkerLock());

    /* If we found a slot, tell the postmaster to notice the change. */
    if success {
        SendPostmasterSignal(PMSIGNAL_BACKGROUND_WORKER_CHANGE);
    }

    /*
     * If we found a slot and the user has provided a handle, initialize it.
     */
    if success && !handle.is_null() {
        *handle = palloc_object::<BackgroundWorkerHandle>();
        (**handle).slot = slotno;
        (**handle).generation = generation;
    }

    success
}

/*
 * Get the PID of a dynamically-registered background worker.
 *
 * If the worker is determined to be running, the return value will be
 * BGWH_STARTED and *pidp will get the PID of the worker process.  If the
 * postmaster has not yet attempted to start the worker, the return value will
 * be BGWH_NOT_YET_STARTED.  Otherwise, the return value is BGWH_STOPPED.
 *
 * BGWH_STOPPED can indicate either that the worker is temporarily stopped
 * (because it is configured for automatic restart and exited non-zero),
 * or that the worker is permanently stopped (because it exited with exit
 * code 0, or was not configured for automatic restart), or even that the
 * worker was unregistered without ever starting (either because startup
 * failed and the worker is not configured for automatic restart, or because
 * TerminateBackgroundWorker was used before the worker was successfully
 * started).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetBackgroundWorkerPid(
    handle: *mut pg_sys::BackgroundWorkerHandle,
    pidp: *mut pid_t,
) -> BgwHandleStatus {
    let handle: *mut BackgroundWorkerHandle = handle.cast();
    let slot: *mut BackgroundWorkerSlot;
    let pid: pid_t;

    Assert!((*handle).slot < max_worker_processes);
    slot = slot_at((*handle).slot);

    /*
     * We could probably arrange to synchronize access to data using memory
     * barriers only, but for now, let's just keep it simple and grab the
     * lock.  It seems unlikely that there will be enough traffic here to
     * result in meaningful contention.
     */
    LWLockAcquire(BackgroundWorkerLock(), LW_SHARED);

    /*
     * The generation number can't be concurrently changed while we hold the
     * lock.  The pid, which is updated by the postmaster, can change at any
     * time, but we assume such changes are atomic.  So the value we read
     * won't be garbage, but it might be out of date by the time the caller
     * examines it (but that's unavoidable anyway).
     *
     * The in_use flag could be in the process of changing from true to false,
     * but if it is already false then it can't change further.
     */
    if (*handle).generation != (*slot).generation || !(*slot).in_use {
        pid = 0;
    } else {
        pid = (*slot).pid;
    }

    /* All done. */
    LWLockRelease(BackgroundWorkerLock());

    if pid == 0 {
        return BGWH_STOPPED;
    } else if pid == InvalidPid {
        return BGWH_NOT_YET_STARTED;
    }
    *pidp = pid;
    BGWH_STARTED
}

/*
 * Wait for a background worker to start up.
 *
 * This is like GetBackgroundWorkerPid(), except that if the worker has not
 * yet started, we wait for it to do so; thus, BGWH_NOT_YET_STARTED is never
 * returned.  However, if the postmaster has died, we give up and return
 * BGWH_POSTMASTER_DIED, since it that case we know that startup will not
 * take place.
 *
 * The caller *must* have set our PID as the worker's bgw_notify_pid,
 * else we will not be awoken promptly when the worker's state changes.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn WaitForBackgroundWorkerStartup(
    handle: *mut pg_sys::BackgroundWorkerHandle,
    pidp: *mut pid_t,
) -> BgwHandleStatus {
    let mut status: BgwHandleStatus;
    let mut rc: c_int;

    loop {
        let mut pid: pid_t = 0; /* uninitialized in the C */

        CHECK_FOR_INTERRUPTS();

        status = GetBackgroundWorkerPid(handle, &raw mut pid);
        if status == BGWH_STARTED {
            *pidp = pid;
        }
        if status != BGWH_NOT_YET_STARTED {
            break;
        }

        rc = WaitLatch(
            MyLatch,
            WL_LATCH_SET | WL_POSTMASTER_DEATH,
            0,
            WAIT_EVENT_BGWORKER_STARTUP as uint32,
        );

        if rc & WL_POSTMASTER_DEATH != 0 {
            status = BGWH_POSTMASTER_DIED;
            break;
        }

        ResetLatch(MyLatch);
    }

    status
}

/*
 * Wait for a background worker to stop.
 *
 * If the worker hasn't yet started, or is running, we wait for it to stop
 * and then return BGWH_STOPPED.  However, if the postmaster has died, we give
 * up and return BGWH_POSTMASTER_DIED, because it's the postmaster that
 * notifies us when a worker's state changes.
 *
 * The caller *must* have set our PID as the worker's bgw_notify_pid,
 * else we will not be awoken promptly when the worker's state changes.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn WaitForBackgroundWorkerShutdown(
    handle: *mut pg_sys::BackgroundWorkerHandle,
) -> BgwHandleStatus {
    let mut status: BgwHandleStatus;
    let mut rc: c_int;

    loop {
        let mut pid: pid_t = 0; /* uninitialized in the C */

        CHECK_FOR_INTERRUPTS();

        status = GetBackgroundWorkerPid(handle, &raw mut pid);
        if status == BGWH_STOPPED {
            break;
        }

        rc = WaitLatch(
            MyLatch,
            WL_LATCH_SET | WL_POSTMASTER_DEATH,
            0,
            WAIT_EVENT_BGWORKER_SHUTDOWN as uint32,
        );

        if rc & WL_POSTMASTER_DEATH != 0 {
            status = BGWH_POSTMASTER_DIED;
            break;
        }

        ResetLatch(MyLatch);
    }

    status
}

/*
 * Instruct the postmaster to terminate a background worker.
 *
 * Note that it's safe to do this without regard to whether the worker is
 * still running, or even if the worker may already have exited and been
 * unregistered.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn TerminateBackgroundWorker(handle: *mut pg_sys::BackgroundWorkerHandle) {
    let handle: *mut BackgroundWorkerHandle = handle.cast();
    let slot: *mut BackgroundWorkerSlot;
    let mut signal_postmaster: bool = false;

    Assert!((*handle).slot < max_worker_processes);
    slot = slot_at((*handle).slot);

    /* Set terminate flag in shared memory, unless slot has been reused. */
    LWLockAcquire(BackgroundWorkerLock(), LW_EXCLUSIVE);
    if (*handle).generation == (*slot).generation {
        (*slot).terminate = true;
        signal_postmaster = true;
    }
    LWLockRelease(BackgroundWorkerLock());

    /* Make sure the postmaster notices the change to shared memory. */
    if signal_postmaster {
        SendPostmasterSignal(PMSIGNAL_BACKGROUND_WORKER_CHANGE);
    }
}

/*
 * Look up (and possibly load) a bgworker entry point function.
 *
 * For functions contained in the core code, we use library name "postgres"
 * and consult the InternalBGWorkers array.  External functions are
 * looked up, and loaded if necessary, using load_external_function().
 *
 * The point of this is to pass function names as strings across process
 * boundaries.  We can't pass actual function addresses because of the
 * possibility that the function has been loaded at a different address
 * in a different process.  This is obviously a hazard for functions in
 * loadable libraries, but it can happen even for functions in the core code
 * on platforms using EXEC_BACKEND (e.g., Windows).
 *
 * At some point it might be worthwhile to get rid of InternalBGWorkers[]
 * in favor of applying load_external_function() for core functions too;
 * but that raises portability issues that are not worth addressing now.
 */
unsafe fn LookupBackgroundWorkerFunction(
    libraryname: *const c_char,
    funcname: *const c_char,
) -> bgworker_main_type {
    pg_func!(LookupBackgroundWorkerFunction);

    /*
     * If the function is to be loaded from postgres itself, search the
     * InternalBGWorkers array.
     */
    if strcmp(libraryname, c"postgres".as_ptr()) == 0 {
        let mut i: c_int;

        /* the int i is converted to size_t for the comparison with
         * lengthof() */
        i = 0;
        while (i as usize) < InternalBGWorkers.len() {
            let w: *const InternalBGWorker = InternalBGWorkers.as_ptr().offset(i as isize);

            if strcmp((*w).fn_name, funcname) == 0 {
                return (*w).fn_addr;
            }
            i += 1;
        }

        /* We can only reach this by programming error. */
        elog!(ERROR, "internal function \"%s\" not found", funcname);
    }

    /* Otherwise load from external library. */
    /* (bgworker_main_type) load_external_function(...): void * to a
     * function pointer, as the C's cast converts it */
    transmute::<*mut c_void, bgworker_main_type>(load_external_function(
        libraryname,
        funcname,
        true,
        null_mut(),
    ))
}

/*
 * Given a PID, get the bgw_type of the background worker.  Returns NULL if
 * not a valid background worker.
 *
 * The return value is in static memory belonging to this function, so it has
 * to be used before calling this function again.  This is so that the caller
 * doesn't have to worry about the background worker locking protocol.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetBackgroundWorkerTypeByPid(pid: pid_t) -> *const c_char {
    let mut slotno: c_int;
    let mut found: bool = false;
    static mut result: [c_char; BGW_MAXLEN as usize] = [0; BGW_MAXLEN as usize];

    LWLockAcquire(BackgroundWorkerLock(), LW_SHARED);

    slotno = 0;
    while slotno < (*BackgroundWorkerData).total_slots {
        let slot: *mut BackgroundWorkerSlot = slot_at(slotno);

        if (*slot).pid > 0 && (*slot).pid == pid {
            strcpy(
                (&raw mut result).cast::<c_char>(),
                (&raw const (*slot).worker.bgw_type).cast::<c_char>(),
            );
            found = true;
            break;
        }
        slotno += 1;
    }

    LWLockRelease(BackgroundWorkerLock());

    if !found {
        return null();
    }

    (&raw const result).cast::<c_char>()
}

/*
 * Terminate all background workers connected to the given database, if the
 * workers can be interrupted.  The workers are signaled directly, so that
 * they can be restarted based on their bgw_restart_time.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn TerminateBackgroundWorkersForDatabase(databaseId: Oid) {
    pg_func!(TerminateBackgroundWorkersForDatabase);
    let pids: *mut pid_t;
    let mut npids: c_int = 0;

    elog!(
        DEBUG1,
        "attempting worker termination for database %u",
        databaseId
    );

    /* the int converted to Size */
    pids = palloc_array::<pid_t>((*BackgroundWorkerData).total_slots as Size);

    LWLockAcquire(BackgroundWorkerLock(), LW_SHARED);

    /*
     * Iterate through slots, looking for workers connected to the given
     * database.
     */
    let mut slotno: c_int = 0;
    while slotno < (*BackgroundWorkerData).total_slots {
        let slot: *mut BackgroundWorkerSlot = slot_at(slotno);

        if (*slot).in_use && ((*slot).worker.bgw_flags & BGWORKER_INTERRUPTIBLE) != 0 {
            let proc: *mut PGPROC;
            let pid: pid_t = (*slot).pid;

            LWLockAcquire(ProcArrayLock(), LW_SHARED);
            proc = BackendPidGetProcWithLock(pid);
            if !proc.is_null() && (*proc).databaseId == databaseId {
                /* npids is below total_slots: at most one per slot */
                *pids.offset(npids as isize) = pid;
                npids += 1;
            }
            LWLockRelease(ProcArrayLock());
        }
        slotno += 1;
    }

    LWLockRelease(BackgroundWorkerLock());

    /*
     * Signal the workers, avoiding kill() while holding the locks.
     */
    let mut i: c_int = 0;
    while i < npids {
        elog!(
            DEBUG1,
            "termination requested for worker (PID %d) on database %u",
            *pids.offset(i as isize) as c_int,
            databaseId
        );
        let _ = kill(*pids.offset(i as isize), SIGTERM); /* ignore any error */
        i += 1;
    }

    pfree(pids.cast::<c_void>());
}
