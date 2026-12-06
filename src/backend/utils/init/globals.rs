/*-------------------------------------------------------------------------
 *
 * globals.rs
 *	  global variable declarations
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/utils/init/globals.rs
 *
 * NOTES
 *	  Globals used all over the place should be declared here and not
 *	  in other modules.
 *
 * Ported from globals.c.
 *
 * Port notes.
 *
 * Every variable is a `#[unsafe(no_mangle)] pub static mut` with the C's
 * name, type and initial value, in the C's order.  A C global without an
 * initializer is zero, so its Rust twin is initialized with zero (`0`,
 * `false as sig_atomic_t`, `null_mut()`, an array of zeros); each such line
 * says so.  The C's `volatile` qualifies the accesses, not the storage: the
 * definitions here are plain statics, as for ParallelMessagePending
 * (parallel.rs) and the other `volatile sig_atomic_t` flags already ported.
 * The readers and writers are elsewhere and reach the variables through
 * the bindings of miscadmin.h's volatile declarations, with read_volatile
 * and write_volatile (as the twins in pg_sys/include/miscadmin.rs do).
 * Nothing in this file reads or writes a variable.
 *
 * The block at the end checks each variable against the type its header
 * declares.  The headers declare the arrays with no length
 * (`extern char my_exec_path[];`), which bindgen gives as `[T; 0]`; for
 * those the check ties the element type of the bindings' declaration and
 * of the definition here to the same written-out type, and the length is
 * the C's (MAXPGPATH, MAX_CANCEL_KEY_LENGTH) by construction.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int};
use core::ptr::null_mut;

use pg_sys::*;

#[unsafe(no_mangle)]
pub static mut FrontendProtocol: ProtocolVersion = 0; /* no initializer in the C */

/* volatile sig_atomic_t in the C, as are the next ten */
#[unsafe(no_mangle)]
pub static mut InterruptPending: sig_atomic_t = false as sig_atomic_t;
#[unsafe(no_mangle)]
pub static mut QueryCancelPending: sig_atomic_t = false as sig_atomic_t;
#[unsafe(no_mangle)]
pub static mut ProcDiePending: sig_atomic_t = false as sig_atomic_t;
#[unsafe(no_mangle)]
pub static mut CheckClientConnectionPending: sig_atomic_t = false as sig_atomic_t;
#[unsafe(no_mangle)]
pub static mut ClientConnectionLost: sig_atomic_t = false as sig_atomic_t;
#[unsafe(no_mangle)]
pub static mut IdleInTransactionSessionTimeoutPending: sig_atomic_t = false as sig_atomic_t;
#[unsafe(no_mangle)]
pub static mut TransactionTimeoutPending: sig_atomic_t = false as sig_atomic_t;
#[unsafe(no_mangle)]
pub static mut IdleSessionTimeoutPending: sig_atomic_t = false as sig_atomic_t;
#[unsafe(no_mangle)]
pub static mut ProcSignalBarrierPending: sig_atomic_t = false as sig_atomic_t;
#[unsafe(no_mangle)]
pub static mut LogMemoryContextPending: sig_atomic_t = false as sig_atomic_t;
#[unsafe(no_mangle)]
pub static mut IdleStatsUpdateTimeoutPending: sig_atomic_t = false as sig_atomic_t;
/* volatile uint32 in the C, as are the next two */
#[unsafe(no_mangle)]
pub static mut InterruptHoldoffCount: uint32 = 0;
#[unsafe(no_mangle)]
pub static mut QueryCancelHoldoffCount: uint32 = 0;
#[unsafe(no_mangle)]
pub static mut CritSectionCount: uint32 = 0;
/* volatile int in the C, as is the next one */
#[unsafe(no_mangle)]
pub static mut ProcDieSenderPid: c_int = 0;
#[unsafe(no_mangle)]
pub static mut ProcDieSenderUid: c_int = 0;

#[unsafe(no_mangle)]
pub static mut MyProcPid: c_int = 0; /* no initializer in the C */
#[unsafe(no_mangle)]
pub static mut MyStartTime: pg_time_t = 0; /* no initializer in the C */
#[unsafe(no_mangle)]
pub static mut MyStartTimestamp: TimestampTz = 0; /* no initializer in the C */
#[unsafe(no_mangle)]
pub static mut MyClientSocket: *mut ClientSocket = null_mut(); /* no initializer in the C */
#[unsafe(no_mangle)]
pub static mut MyProcPort: *mut Port = null_mut(); /* no initializer in the C */
#[unsafe(no_mangle)]
pub static mut MyCancelKey: [uint8; MAX_CANCEL_KEY_LENGTH as usize] =
    [0; MAX_CANCEL_KEY_LENGTH as usize]; /* no initializer in the C */
#[unsafe(no_mangle)]
pub static mut MyCancelKeyLength: c_int = 0;
#[unsafe(no_mangle)]
pub static mut MyPMChildSlot: c_int = 0; /* no initializer in the C */

/*
 * MyLatch points to the latch that should be used for signal handling by the
 * current process. It will either point to a process local latch if the
 * current process does not have a PGPROC entry in that moment, or to
 * PGPROC->procLatch if it has. Thus it can always be used in signal handlers,
 * without checking for its existence.
 */
#[unsafe(no_mangle)]
pub static mut MyLatch: *mut Latch = null_mut(); /* no initializer in the C */

/*
 * DataDir is the absolute path to the top level of the PGDATA directory tree.
 * Except during early startup, this is also the server's working directory;
 * most code therefore can simply use relative paths and not reference DataDir
 * explicitly.
 */
#[unsafe(no_mangle)]
pub static mut DataDir: *mut c_char = null_mut();

/*
 * Mode of the data directory.  The default is 0700 but it may be changed in
 * checkDataDir() to 0750 if the data directory actually has that mode.
 */
#[unsafe(no_mangle)]
pub static mut data_directory_mode: c_int = PG_DIR_MODE_OWNER;

/* no initializer in the C, as for the next two */
#[unsafe(no_mangle)]
pub static mut OutputFileName: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize]; /* debugging output file */

#[unsafe(no_mangle)]
pub static mut my_exec_path: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize]; /* full path to my executable */
#[unsafe(no_mangle)]
pub static mut pkglib_path: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize]; /* full path to lib directory */

/* #ifdef EXEC_BACKEND; no initializer in the C */
#[cfg(EXEC_BACKEND)]
#[unsafe(no_mangle)]
pub static mut postgres_exec_path: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize]; /* full path to backend */

/* note: currently this is not valid in backend processes */
/* #endif */

#[unsafe(no_mangle)]
pub static mut MyProcNumber: ProcNumber = INVALID_PROC_NUMBER;

#[unsafe(no_mangle)]
pub static mut ParallelLeaderProcNumber: ProcNumber = INVALID_PROC_NUMBER;

#[unsafe(no_mangle)]
pub static mut MyDatabaseId: Oid = InvalidOid;

#[unsafe(no_mangle)]
pub static mut MyDatabaseTableSpace: Oid = InvalidOid;

#[unsafe(no_mangle)]
pub static mut MyDatabaseHasLoginEventTriggers: bool = false;

/*
 * DatabasePath is the path (relative to DataDir) of my database's
 * primary directory, ie, its directory in the default tablespace.
 */
#[unsafe(no_mangle)]
pub static mut DatabasePath: *mut c_char = null_mut();

#[unsafe(no_mangle)]
pub static mut PostmasterPid: pid_t = 0;

/*
 * IsPostmasterEnvironment is true in a postmaster process and any postmaster
 * child process; it is false in a standalone process (bootstrap or
 * standalone backend).  IsUnderPostmaster is true in postmaster child
 * processes.  Note that "child process" includes all children, not only
 * regular backends.  These should be set correctly as early as possible
 * in the execution of a process, so that error handling will do the right
 * things if an error should occur during process initialization.
 *
 * These are initialized for the bootstrap/standalone case.
 */
#[unsafe(no_mangle)]
pub static mut IsPostmasterEnvironment: bool = false;
#[unsafe(no_mangle)]
pub static mut IsUnderPostmaster: bool = false;
#[unsafe(no_mangle)]
pub static mut IsBinaryUpgrade: bool = false;

#[unsafe(no_mangle)]
pub static mut ExitOnAnyError: bool = false;

#[unsafe(no_mangle)]
pub static mut DateStyle: c_int = USE_ISO_DATES;
#[unsafe(no_mangle)]
pub static mut DateOrder: c_int = DATEORDER_MDY;
#[unsafe(no_mangle)]
pub static mut IntervalStyle: c_int = INTSTYLE_POSTGRES;

#[unsafe(no_mangle)]
pub static mut enableFsync: bool = true;
#[unsafe(no_mangle)]
pub static mut allowSystemTableMods: bool = false;
#[unsafe(no_mangle)]
pub static mut work_mem: c_int = 4096;
#[unsafe(no_mangle)]
pub static mut hash_mem_multiplier: f64 = 2.0;
#[unsafe(no_mangle)]
pub static mut maintenance_work_mem: c_int = 65536;
#[unsafe(no_mangle)]
pub static mut max_parallel_maintenance_workers: c_int = 2;

/*
 * Primary determinants of sizes of shared-memory structures.
 *
 * MaxBackends is computed by PostmasterMain after modules have had a chance to
 * register background workers.
 */
#[unsafe(no_mangle)]
pub static mut NBuffers: c_int = 16384;
#[unsafe(no_mangle)]
pub static mut MaxConnections: c_int = 100;
#[unsafe(no_mangle)]
pub static mut max_worker_processes: c_int = 8;
#[unsafe(no_mangle)]
pub static mut max_parallel_workers: c_int = 8;
#[unsafe(no_mangle)]
pub static mut autovacuum_max_parallel_workers: c_int = 0;
#[unsafe(no_mangle)]
pub static mut MaxBackends: c_int = 0;

/* GUC parameters for vacuum */
#[unsafe(no_mangle)]
pub static mut VacuumBufferUsageLimit: c_int = 2048;

#[unsafe(no_mangle)]
pub static mut VacuumCostPageHit: c_int = 1;
#[unsafe(no_mangle)]
pub static mut VacuumCostPageMiss: c_int = 2;
#[unsafe(no_mangle)]
pub static mut VacuumCostPageDirty: c_int = 20;
#[unsafe(no_mangle)]
pub static mut VacuumCostLimit: c_int = 200;
#[unsafe(no_mangle)]
pub static mut VacuumCostDelay: f64 = 0.0; /* `= 0` in the C, converted to double */

#[unsafe(no_mangle)]
pub static mut VacuumCostBalance: c_int = 0; /* working state for vacuum */
#[unsafe(no_mangle)]
pub static mut VacuumCostActive: bool = false;

/* configurable SLRU buffer sizes */
#[unsafe(no_mangle)]
pub static mut commit_timestamp_buffers: c_int = 0;
#[unsafe(no_mangle)]
pub static mut multixact_member_buffers: c_int = 32;
#[unsafe(no_mangle)]
pub static mut multixact_offset_buffers: c_int = 16;
#[unsafe(no_mangle)]
pub static mut notify_buffers: c_int = 16;
#[unsafe(no_mangle)]
pub static mut serializable_buffers: c_int = 32;
#[unsafe(no_mangle)]
pub static mut subtransaction_buffers: c_int = 0;
#[unsafe(no_mangle)]
pub static mut transaction_buffers: c_int = 0;

/*
 * The variables have the types their headers declare (miscadmin.h,
 * libpq/libpq-be.h, libpq/pqcomm.h, postmaster/postmaster.h,
 * storage/procnumber.h).  The arrays are declared there with no length,
 * `[T; 0]` in the bindings: see the file header.
 */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut ProtocolVersion; 2] =
            [&raw mut pg_sys::FrontendProtocol, &raw mut FrontendProtocol];

        let _: [*mut sig_atomic_t; 2] =
            [&raw mut pg_sys::InterruptPending, &raw mut InterruptPending];
        let _: [*mut sig_atomic_t; 2] = [
            &raw mut pg_sys::QueryCancelPending,
            &raw mut QueryCancelPending,
        ];
        let _: [*mut sig_atomic_t; 2] = [&raw mut pg_sys::ProcDiePending, &raw mut ProcDiePending];
        let _: [*mut sig_atomic_t; 2] = [
            &raw mut pg_sys::CheckClientConnectionPending,
            &raw mut CheckClientConnectionPending,
        ];
        let _: [*mut sig_atomic_t; 2] = [
            &raw mut pg_sys::ClientConnectionLost,
            &raw mut ClientConnectionLost,
        ];
        let _: [*mut sig_atomic_t; 2] = [
            &raw mut pg_sys::IdleInTransactionSessionTimeoutPending,
            &raw mut IdleInTransactionSessionTimeoutPending,
        ];
        let _: [*mut sig_atomic_t; 2] = [
            &raw mut pg_sys::TransactionTimeoutPending,
            &raw mut TransactionTimeoutPending,
        ];
        let _: [*mut sig_atomic_t; 2] = [
            &raw mut pg_sys::IdleSessionTimeoutPending,
            &raw mut IdleSessionTimeoutPending,
        ];
        let _: [*mut sig_atomic_t; 2] = [
            &raw mut pg_sys::ProcSignalBarrierPending,
            &raw mut ProcSignalBarrierPending,
        ];
        let _: [*mut sig_atomic_t; 2] = [
            &raw mut pg_sys::LogMemoryContextPending,
            &raw mut LogMemoryContextPending,
        ];
        let _: [*mut sig_atomic_t; 2] = [
            &raw mut pg_sys::IdleStatsUpdateTimeoutPending,
            &raw mut IdleStatsUpdateTimeoutPending,
        ];
        let _: [*mut uint32; 2] = [
            &raw mut pg_sys::InterruptHoldoffCount,
            &raw mut InterruptHoldoffCount,
        ];
        let _: [*mut uint32; 2] = [
            &raw mut pg_sys::QueryCancelHoldoffCount,
            &raw mut QueryCancelHoldoffCount,
        ];
        let _: [*mut uint32; 2] = [&raw mut pg_sys::CritSectionCount, &raw mut CritSectionCount];
        let _: [*mut c_int; 2] = [&raw mut pg_sys::ProcDieSenderPid, &raw mut ProcDieSenderPid];
        let _: [*mut c_int; 2] = [&raw mut pg_sys::ProcDieSenderUid, &raw mut ProcDieSenderUid];

        let _: [*mut c_int; 2] = [&raw mut pg_sys::MyProcPid, &raw mut MyProcPid];
        let _: [*mut pg_time_t; 2] = [&raw mut pg_sys::MyStartTime, &raw mut MyStartTime];
        let _: [*mut TimestampTz; 2] =
            [&raw mut pg_sys::MyStartTimestamp, &raw mut MyStartTimestamp];
        let _: [*mut *mut ClientSocket; 2] =
            [&raw mut pg_sys::MyClientSocket, &raw mut MyClientSocket];
        let _: [*mut *mut Port; 2] = [&raw mut pg_sys::MyProcPort, &raw mut MyProcPort];
        let _: *mut [uint8; 0] = &raw mut pg_sys::MyCancelKey;
        let _: *mut [uint8; MAX_CANCEL_KEY_LENGTH as usize] = &raw mut MyCancelKey;
        let _: [*mut c_int; 2] = [
            &raw mut pg_sys::MyCancelKeyLength,
            &raw mut MyCancelKeyLength,
        ];
        let _: [*mut c_int; 2] = [&raw mut pg_sys::MyPMChildSlot, &raw mut MyPMChildSlot];

        let _: [*mut *mut Latch; 2] = [&raw mut pg_sys::MyLatch, &raw mut MyLatch];

        let _: [*mut *mut c_char; 2] = [&raw mut pg_sys::DataDir, &raw mut DataDir];

        let _: [*mut c_int; 2] = [
            &raw mut pg_sys::data_directory_mode,
            &raw mut data_directory_mode,
        ];

        let _: *mut [c_char; 0] = &raw mut pg_sys::OutputFileName;
        let _: *mut [c_char; MAXPGPATH as usize] = &raw mut OutputFileName;

        let _: *mut [c_char; 0] = &raw mut pg_sys::my_exec_path;
        let _: *mut [c_char; MAXPGPATH as usize] = &raw mut my_exec_path;
        let _: *mut [c_char; 0] = &raw mut pg_sys::pkglib_path;
        let _: *mut [c_char; MAXPGPATH as usize] = &raw mut pkglib_path;

        #[cfg(EXEC_BACKEND)]
        {
            let _: *mut [c_char; 0] = &raw mut pg_sys::postgres_exec_path;
            let _: *mut [c_char; MAXPGPATH as usize] = &raw mut postgres_exec_path;
        }

        let _: [*mut ProcNumber; 2] = [&raw mut pg_sys::MyProcNumber, &raw mut MyProcNumber];

        let _: [*mut ProcNumber; 2] = [
            &raw mut pg_sys::ParallelLeaderProcNumber,
            &raw mut ParallelLeaderProcNumber,
        ];

        let _: [*mut Oid; 2] = [&raw mut pg_sys::MyDatabaseId, &raw mut MyDatabaseId];

        let _: [*mut Oid; 2] = [
            &raw mut pg_sys::MyDatabaseTableSpace,
            &raw mut MyDatabaseTableSpace,
        ];

        let _: [*mut bool; 2] = [
            &raw mut pg_sys::MyDatabaseHasLoginEventTriggers,
            &raw mut MyDatabaseHasLoginEventTriggers,
        ];

        let _: [*mut *mut c_char; 2] = [&raw mut pg_sys::DatabasePath, &raw mut DatabasePath];

        let _: [*mut pid_t; 2] = [&raw mut pg_sys::PostmasterPid, &raw mut PostmasterPid];

        let _: [*mut bool; 2] = [
            &raw mut pg_sys::IsPostmasterEnvironment,
            &raw mut IsPostmasterEnvironment,
        ];
        let _: [*mut bool; 2] = [
            &raw mut pg_sys::IsUnderPostmaster,
            &raw mut IsUnderPostmaster,
        ];
        let _: [*mut bool; 2] = [&raw mut pg_sys::IsBinaryUpgrade, &raw mut IsBinaryUpgrade];

        let _: [*mut bool; 2] = [&raw mut pg_sys::ExitOnAnyError, &raw mut ExitOnAnyError];

        let _: [*mut c_int; 2] = [&raw mut pg_sys::DateStyle, &raw mut DateStyle];
        let _: [*mut c_int; 2] = [&raw mut pg_sys::DateOrder, &raw mut DateOrder];
        let _: [*mut c_int; 2] = [&raw mut pg_sys::IntervalStyle, &raw mut IntervalStyle];

        let _: [*mut bool; 2] = [&raw mut pg_sys::enableFsync, &raw mut enableFsync];
        let _: [*mut bool; 2] = [
            &raw mut pg_sys::allowSystemTableMods,
            &raw mut allowSystemTableMods,
        ];
        let _: [*mut c_int; 2] = [&raw mut pg_sys::work_mem, &raw mut work_mem];
        let _: [*mut f64; 2] = [
            &raw mut pg_sys::hash_mem_multiplier,
            &raw mut hash_mem_multiplier,
        ];
        let _: [*mut c_int; 2] = [
            &raw mut pg_sys::maintenance_work_mem,
            &raw mut maintenance_work_mem,
        ];
        let _: [*mut c_int; 2] = [
            &raw mut pg_sys::max_parallel_maintenance_workers,
            &raw mut max_parallel_maintenance_workers,
        ];

        let _: [*mut c_int; 2] = [&raw mut pg_sys::NBuffers, &raw mut NBuffers];
        let _: [*mut c_int; 2] = [&raw mut pg_sys::MaxConnections, &raw mut MaxConnections];
        let _: [*mut c_int; 2] = [
            &raw mut pg_sys::max_worker_processes,
            &raw mut max_worker_processes,
        ];
        let _: [*mut c_int; 2] = [
            &raw mut pg_sys::max_parallel_workers,
            &raw mut max_parallel_workers,
        ];
        let _: [*mut c_int; 2] = [
            &raw mut pg_sys::autovacuum_max_parallel_workers,
            &raw mut autovacuum_max_parallel_workers,
        ];
        let _: [*mut c_int; 2] = [&raw mut pg_sys::MaxBackends, &raw mut MaxBackends];

        let _: [*mut c_int; 2] = [
            &raw mut pg_sys::VacuumBufferUsageLimit,
            &raw mut VacuumBufferUsageLimit,
        ];

        let _: [*mut c_int; 2] = [
            &raw mut pg_sys::VacuumCostPageHit,
            &raw mut VacuumCostPageHit,
        ];
        let _: [*mut c_int; 2] = [
            &raw mut pg_sys::VacuumCostPageMiss,
            &raw mut VacuumCostPageMiss,
        ];
        let _: [*mut c_int; 2] = [
            &raw mut pg_sys::VacuumCostPageDirty,
            &raw mut VacuumCostPageDirty,
        ];
        let _: [*mut c_int; 2] = [&raw mut pg_sys::VacuumCostLimit, &raw mut VacuumCostLimit];
        let _: [*mut f64; 2] = [&raw mut pg_sys::VacuumCostDelay, &raw mut VacuumCostDelay];

        let _: [*mut c_int; 2] = [
            &raw mut pg_sys::VacuumCostBalance,
            &raw mut VacuumCostBalance,
        ];
        let _: [*mut bool; 2] = [&raw mut pg_sys::VacuumCostActive, &raw mut VacuumCostActive];

        let _: [*mut c_int; 2] = [
            &raw mut pg_sys::commit_timestamp_buffers,
            &raw mut commit_timestamp_buffers,
        ];
        let _: [*mut c_int; 2] = [
            &raw mut pg_sys::multixact_member_buffers,
            &raw mut multixact_member_buffers,
        ];
        let _: [*mut c_int; 2] = [
            &raw mut pg_sys::multixact_offset_buffers,
            &raw mut multixact_offset_buffers,
        ];
        let _: [*mut c_int; 2] = [&raw mut pg_sys::notify_buffers, &raw mut notify_buffers];
        let _: [*mut c_int; 2] = [
            &raw mut pg_sys::serializable_buffers,
            &raw mut serializable_buffers,
        ];
        let _: [*mut c_int; 2] = [
            &raw mut pg_sys::subtransaction_buffers,
            &raw mut subtransaction_buffers,
        ];
        let _: [*mut c_int; 2] = [
            &raw mut pg_sys::transaction_buffers,
            &raw mut transaction_buffers,
        ];
    }
};
