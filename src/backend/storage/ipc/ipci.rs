/*-------------------------------------------------------------------------
 *
 * ipci.rs
 *	  POSTGRES inter-process communication initialization code.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/storage/ipc/ipci.rs
 *
 * Ported from ipci.c.
 *
 *-------------------------------------------------------------------------
 */

/*
 * RegisterBuiltinShmemCallbacks() includes storage/subsystemlist.h with
 * PG_SHMEM_SUBSYSTEM(x) defined as `RegisterShmemCallbacks(&(x));`.  The
 * expansion is written out below, in the header's order, with the header's
 * comments and its #ifdef as a cfg.
 */

use core::ffi::*;
use core::ptr::null_mut;

use pg_sys::libc::strcmp;
use pg_sys::*;

pg_check_decl!(RequestAddinShmemSpace(_));
pg_check_decl!(CalculateShmemSize());
#[cfg(EXEC_BACKEND)]
pg_check_decl!(AttachSharedMemoryStructs());
pg_check_decl!(CreateSharedMemoryAndSemaphores());
pg_check_decl!(RegisterBuiltinShmemCallbacks());
pg_check_decl!(InitializeShmemGUCs());

/* GUCs */
/* (DEFAULT_SHARED_MEMORY_TYPE is an enum constant, an int, as bindgen gives it) */
#[unsafe(no_mangle)]
pub static mut shared_memory_type: c_int = DEFAULT_SHARED_MEMORY_TYPE;

#[unsafe(no_mangle)]
pub static mut shmem_startup_hook: shmem_startup_hook_type = None;

/* the two variables have the types storage/pg_shmem.h and storage/ipc.h
 * declare */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut c_int; 2] = [
            &raw mut pg_sys::shared_memory_type,
            &raw mut shared_memory_type,
        ];
        let _: [*mut shmem_startup_hook_type; 2] = [
            &raw mut pg_sys::shmem_startup_hook,
            &raw mut shmem_startup_hook,
        ];
    }
};

static mut total_addin_request: Size = 0;

/*
 * RequestAddinShmemSpace
 *		Request that extra shmem space be allocated for use by
 *		a loadable module.
 *
 * This may only be called via the shmem_request_hook of a library that is
 * loaded into the postmaster via shared_preload_libraries.  Calls from
 * elsewhere will fail.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RequestAddinShmemSpace(size: Size) {
    pg_func!(RequestAddinShmemSpace);
    if !process_shmem_requests_in_progress {
        elog!(
            FATAL,
            "cannot request additional shared memory outside shmem_request_hook"
        );
    }
    total_addin_request = add_size(total_addin_request, size);
}

/*
 * CalculateShmemSize
 *		Calculates the amount of shared memory needed.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CalculateShmemSize() -> Size {
    let mut size: Size;

    /*
     * Size of the Postgres shared-memory block is estimated via moderately-
     * accurate estimates for the big hogs, plus 100K for the stuff that's too
     * small to bother with estimating.
     *
     * We take some care to ensure that the total size request doesn't
     * overflow size_t.  If this gets through, we don't need to be so careful
     * during the actual allocation phase.
     */
    size = 100000;
    size = add_size(size, ShmemGetRequestedSize());

    /* include additional requested shmem from preload libraries */
    size = add_size(size, total_addin_request);

    /* might as well round it off to a multiple of a typical page size */
    /* (computed in size_t; size % 8192 is below 8192, so no wraparound) */
    size = add_size(size, 8192 - (size % 8192));

    size
}

/*
 * AttachSharedMemoryStructs
 *		Initialize a postmaster child process's access to shared memory
 *      structures.
 *
 * In !EXEC_BACKEND mode, we inherit everything through the fork, and this
 * isn't needed.
 */
#[cfg(EXEC_BACKEND)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AttachSharedMemoryStructs() {
    /* InitProcess must've been called already */
    Assert!(!MyProc.is_null());
    Assert!(IsUnderPostmaster);

    /*
     * In EXEC_BACKEND mode, backends don't inherit the number of fast-path
     * groups we calculated before setting the shmem up, so recalculate it.
     */
    InitializeFastPathLocks();

    /* Establish pointers to all shared memory areas in this backend */
    ShmemAttachRequested();

    /*
     * Now give loadable modules a chance to set up their shmem allocations
     */
    if let Some(hook) = shmem_startup_hook {
        hook();
    }
}

/*
 * CreateSharedMemoryAndSemaphores
 *		Creates and initializes shared memory and semaphores.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CreateSharedMemoryAndSemaphores() {
    pg_func!(CreateSharedMemoryAndSemaphores);
    let mut shim: *mut PGShmemHeader = null_mut();
    let seghdr: *mut PGShmemHeader;
    let size: Size;

    Assert!(!IsUnderPostmaster);

    /* Compute the size of the shared-memory block */
    size = CalculateShmemSize();
    elog!(DEBUG3, "invoking IpcMemoryCreate(size=%zu)", size);

    /*
     * Create the shmem segment
     */
    seghdr = PGSharedMemoryCreate(size, &raw mut shim);

    /*
     * Make sure that huge pages are never reported as "unknown" while the
     * server is running.
     */
    Assert!(
        strcmp(
            c"unknown".as_ptr(),
            GetConfigOption(c"huge_pages_status".as_ptr(), false, false)
        ) != 0
    );

    /*
     * Set up shared memory allocation mechanism
     */
    InitShmemAllocator(seghdr);

    /* Initialize all shmem areas */
    ShmemInitRequested();

    /* Initialize dynamic shared memory facilities. */
    dsm_postmaster_startup(shim);

    /*
     * Now give loadable modules a chance to set up their shmem allocations
     */
    if let Some(hook) = shmem_startup_hook {
        hook();
    }
}

/*
 * Early initialization of various subsystems, giving them a chance to
 * register their shared memory needs before the shared memory segment is
 * allocated.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RegisterBuiltinShmemCallbacks() {
    /*
     * Call RegisterShmemCallbacks(...) on each subsystem listed in
     * subsystemlist.h
     */
    /*
     * #define PG_SHMEM_SUBSYSTEM(subsystem_callbacks) \
     *     RegisterShmemCallbacks(&(subsystem_callbacks));
     *
     * #include "storage/subsystemlist.h"
     *
     * #undef PG_SHMEM_SUBSYSTEM
     */

    /*
     * Note: there are some inter-dependencies between these, so the order of some
     * of these matter.
     */

    /*
     * LWLocks first, in case any of the other shmem init functions use LWLocks.
     * (Nothing else can be running during startup, so they don't need to do any
     * locking yet, but we nevertheless allow it.)
     */
    RegisterShmemCallbacks(&raw const LWLockCallbacks);

    RegisterShmemCallbacks(&raw const dsm_shmem_callbacks);
    RegisterShmemCallbacks(&raw const DSMRegistryShmemCallbacks);

    /* xlog, clog, and buffers */
    RegisterShmemCallbacks(&raw const VarsupShmemCallbacks);
    RegisterShmemCallbacks(&raw const XLOGShmemCallbacks);
    RegisterShmemCallbacks(&raw const XLogPrefetchShmemCallbacks);
    RegisterShmemCallbacks(&raw const XLogRecoveryShmemCallbacks);
    RegisterShmemCallbacks(&raw const CLOGShmemCallbacks);
    RegisterShmemCallbacks(&raw const CommitTsShmemCallbacks);
    RegisterShmemCallbacks(&raw const SUBTRANSShmemCallbacks);
    RegisterShmemCallbacks(&raw const MultiXactShmemCallbacks);
    RegisterShmemCallbacks(&raw const BufferManagerShmemCallbacks);
    RegisterShmemCallbacks(&raw const StrategyCtlShmemCallbacks);
    RegisterShmemCallbacks(&raw const BufTableShmemCallbacks);

    /* lock manager */
    RegisterShmemCallbacks(&raw const LockManagerShmemCallbacks);

    /* predicate lock manager */
    RegisterShmemCallbacks(&raw const PredicateLockShmemCallbacks);

    /* process table */
    RegisterShmemCallbacks(&raw const ProcGlobalShmemCallbacks);
    RegisterShmemCallbacks(&raw const ProcArrayShmemCallbacks);
    RegisterShmemCallbacks(&raw const BackendStatusShmemCallbacks);
    RegisterShmemCallbacks(&raw const TwoPhaseShmemCallbacks);
    RegisterShmemCallbacks(&raw const BackgroundWorkerShmemCallbacks);

    /* shared-inval messaging */
    RegisterShmemCallbacks(&raw const SharedInvalShmemCallbacks);

    /* interprocess signaling mechanisms */
    RegisterShmemCallbacks(&raw const PMSignalShmemCallbacks);
    RegisterShmemCallbacks(&raw const ProcSignalShmemCallbacks);
    RegisterShmemCallbacks(&raw const CheckpointerShmemCallbacks);
    RegisterShmemCallbacks(&raw const AutoVacuumShmemCallbacks);
    RegisterShmemCallbacks(&raw const ReplicationSlotsShmemCallbacks);
    RegisterShmemCallbacks(&raw const ReplicationOriginShmemCallbacks);
    RegisterShmemCallbacks(&raw const WalSndShmemCallbacks);
    RegisterShmemCallbacks(&raw const WalRcvShmemCallbacks);
    RegisterShmemCallbacks(&raw const WalSummarizerShmemCallbacks);
    RegisterShmemCallbacks(&raw const PgArchShmemCallbacks);
    RegisterShmemCallbacks(&raw const ApplyLauncherShmemCallbacks);
    RegisterShmemCallbacks(&raw const SlotSyncShmemCallbacks);

    /* other modules that need some shared memory space */
    RegisterShmemCallbacks(&raw const BTreeShmemCallbacks);
    RegisterShmemCallbacks(&raw const SyncScanShmemCallbacks);
    RegisterShmemCallbacks(&raw const AsyncShmemCallbacks);
    RegisterShmemCallbacks(&raw const StatsShmemCallbacks);
    RegisterShmemCallbacks(&raw const WaitEventCustomShmemCallbacks);
    #[cfg(USE_INJECTION_POINTS)]
    RegisterShmemCallbacks(&raw const InjectionPointShmemCallbacks);
    RegisterShmemCallbacks(&raw const WaitLSNShmemCallbacks);
    RegisterShmemCallbacks(&raw const LogicalDecodingCtlShmemCallbacks);

    /* AIO subsystem. This delegates to the method-specific callbacks */
    RegisterShmemCallbacks(&raw const AioShmemCallbacks);
}

/*
 * InitializeShmemGUCs
 *
 * This function initializes runtime-computed GUCs related to the amount of
 * shared memory required for the current configuration.
 */
#[allow(clippy::manual_checked_ops, clippy::manual_is_multiple_of)] /* the C's / and % */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn InitializeShmemGUCs() {
    let mut buf: [c_char; 64] = [0; 64]; /* uninitialized in the C */
    let size_b: Size;
    let size_mb: Size;
    let mut hp_size: Size = 0;

    /*
     * Calculate the shared memory size and round up to the nearest megabyte.
     */
    size_b = CalculateShmemSize();
    size_mb = add_size(size_b, (1024 * 1024) - 1) / (1024 * 1024);
    sprintf!(buf.as_mut_ptr(), "%zu", size_mb);
    SetConfigOption(
        c"shared_memory_size".as_ptr(),
        buf.as_ptr(),
        PGC_INTERNAL,
        PGC_S_DYNAMIC_DEFAULT,
    );

    /*
     * Calculate the number of huge pages required.
     */
    GetHugePageSize(&raw mut hp_size, null_mut());
    if hp_size != 0 {
        let mut hp_required: Size;

        hp_required = size_b / hp_size;
        if size_b % hp_size != 0 {
            hp_required = add_size(hp_required, 1);
        }
        sprintf!(buf.as_mut_ptr(), "%zu", hp_required);
        SetConfigOption(
            c"shared_memory_size_in_huge_pages".as_ptr(),
            buf.as_ptr(),
            PGC_INTERNAL,
            PGC_S_DYNAMIC_DEFAULT,
        );
    }

    sprintf!(buf.as_mut_ptr(), "%d", ProcGlobalSemas());
    SetConfigOption(
        c"num_os_semaphores".as_ptr(),
        buf.as_ptr(),
        PGC_INTERNAL,
        PGC_S_DYNAMIC_DEFAULT,
    );
}
