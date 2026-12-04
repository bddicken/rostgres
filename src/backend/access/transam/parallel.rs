/*-------------------------------------------------------------------------
 *
 * parallel.rs
 *	  Infrastructure for launching parallel workers
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/access/transam/parallel.rs
 *
 * Ported from parallel.c.
 *
 * Port notes.
 *
 * The C's forward declarations of its static functions have no
 * counterpart.  ParallelWorkerShutdown is passed to before_shmem_exit(), so
 * it is a private `unsafe extern "C" fn`; nothing compares its address.
 * FixedParallelState and the element type of InternalParallelWorkers[] are
 * private structs of the C, defined here with `#[repr(C)]`; their layouts
 * are asserted below with the numbers of a C program compiled against the
 * 19.0 headers (`sizeof`/`offsetof`).
 *
 * ParallelMessagePending is `volatile sig_atomic_t` in the C, set by
 * HandleParallelMessageInterrupt from a signal handler: every access here
 * is a write_volatile.  InterruptPending (globals.c) likewise.
 * ParallelWorkerNumber and InitializingParallelWorker are plain variables.
 *
 * The segment's table of contents is written by the leader and read by
 * workers: the keys, the order of the chunks and the bytes of
 * FixedParallelState are an interface between processes and are the C's.
 *
 *-------------------------------------------------------------------------
 */
#![allow(non_snake_case)]

use core::ffi::{c_char, c_int, c_void};
use core::mem::{MaybeUninit, offset_of, size_of, transmute};
use core::ptr::{null_mut, write_volatile};

use pg_sys::libc::{memcpy, memset, strcmp, strcpy, strlen};
use pg_sys::*;

pg_check_decl!(CreateParallelContext(_, _, _));
pg_check_decl!(InitializeParallelDSM(_));
pg_check_decl!(ReinitializeParallelDSM(_));
pg_check_decl!(ReinitializeParallelWorkers(_, _));
pg_check_decl!(LaunchParallelWorkers(_));
pg_check_decl!(WaitForParallelWorkersToAttach(_));
pg_check_decl!(WaitForParallelWorkersToFinish(_));
pg_check_decl!(DestroyParallelContext(_));
pg_check_decl!(ParallelContextActive());
pg_check_decl!(HandleParallelMessageInterrupt());
pg_check_decl!(ProcessParallelMessages());
pg_check_decl!(AtEOSubXact_Parallel(_, _));
pg_check_decl!(AtEOXact_Parallel(_));
pg_check_decl!(ParallelWorkerMain(_));
pg_check_decl!(ParallelWorkerReportLastRecEnd(_));

/*
 * We don't want to waste a lot of memory on an error queue which, most of
 * the time, will process only a handful of small messages.  However, it is
 * desirable to make it large enough that a typical ErrorResponse can be sent
 * without blocking.  That way, a worker that errors out can write the whole
 * message into the queue and terminate without waiting for the user backend.
 */
/* #define PARALLEL_ERROR_QUEUE_SIZE 16384: a plain int */
const PARALLEL_ERROR_QUEUE_SIZE: c_int = 16384;

/* Magic number for parallel context TOC. */
/* #define PARALLEL_MAGIC 0x50477c7c: a plain int; shm_toc_create and
 * shm_toc_attach take it as uint64 */
const PARALLEL_MAGIC: c_int = 0x50477c7c;

/*
 * Magic numbers for per-context parallel state sharing.  Higher-level code
 * should use smaller values, leaving these very large ones for use by this
 * module.
 */
const PARALLEL_KEY_FIXED: uint64 = UINT64CONST(0xFFFFFFFFFFFF0001);
const PARALLEL_KEY_ERROR_QUEUE: uint64 = UINT64CONST(0xFFFFFFFFFFFF0002);
const PARALLEL_KEY_LIBRARY: uint64 = UINT64CONST(0xFFFFFFFFFFFF0003);
const PARALLEL_KEY_GUC: uint64 = UINT64CONST(0xFFFFFFFFFFFF0004);
const PARALLEL_KEY_COMBO_CID: uint64 = UINT64CONST(0xFFFFFFFFFFFF0005);
const PARALLEL_KEY_TRANSACTION_SNAPSHOT: uint64 = UINT64CONST(0xFFFFFFFFFFFF0006);
const PARALLEL_KEY_ACTIVE_SNAPSHOT: uint64 = UINT64CONST(0xFFFFFFFFFFFF0007);
const PARALLEL_KEY_TRANSACTION_STATE: uint64 = UINT64CONST(0xFFFFFFFFFFFF0008);
const PARALLEL_KEY_ENTRYPOINT: uint64 = UINT64CONST(0xFFFFFFFFFFFF0009);
const PARALLEL_KEY_SESSION_DSM: uint64 = UINT64CONST(0xFFFFFFFFFFFF000A);
const PARALLEL_KEY_PENDING_SYNCS: uint64 = UINT64CONST(0xFFFFFFFFFFFF000B);
const PARALLEL_KEY_REINDEX_STATE: uint64 = UINT64CONST(0xFFFFFFFFFFFF000C);
const PARALLEL_KEY_RELMAPPER_STATE: uint64 = UINT64CONST(0xFFFFFFFFFFFF000D);
const PARALLEL_KEY_UNCOMMITTEDENUMS: uint64 = UINT64CONST(0xFFFFFFFFFFFF000E);
const PARALLEL_KEY_CLIENTCONNINFO: uint64 = UINT64CONST(0xFFFFFFFFFFFF000F);

/* Fixed-size parallel state. */
#[repr(C)]
struct FixedParallelState {
    /* Fixed-size state that workers must restore. */
    database_id: Oid,
    authenticated_user_id: Oid,
    session_user_id: Oid,
    outer_user_id: Oid,
    current_user_id: Oid,
    temp_namespace_id: Oid,
    temp_toast_namespace_id: Oid,
    sec_context: c_int,
    session_user_is_superuser: bool,
    role_is_superuser: bool,
    parallel_leader_pgproc: *mut PGPROC,
    parallel_leader_pid: pid_t,
    parallel_leader_proc_number: ProcNumber,
    xact_ts: TimestampTz,
    stmt_ts: TimestampTz,
    serializable_xact_handle: SerializableXactHandle,

    /* Mutex protects remaining fields. */
    mutex: slock_t,

    /* Maximum XactLastRecEnd of any worker. */
    last_xlog_end: XLogRecPtr,
}

/* the C's layout (arm64 and x86-64), from sizeof/offsetof against the 19.0
 * headers */
const _: () = {
    assert!(size_of::<FixedParallelState>() == 96);
    assert!(offset_of!(FixedParallelState, database_id) == 0);
    assert!(offset_of!(FixedParallelState, authenticated_user_id) == 4);
    assert!(offset_of!(FixedParallelState, session_user_id) == 8);
    assert!(offset_of!(FixedParallelState, outer_user_id) == 12);
    assert!(offset_of!(FixedParallelState, current_user_id) == 16);
    assert!(offset_of!(FixedParallelState, temp_namespace_id) == 20);
    assert!(offset_of!(FixedParallelState, temp_toast_namespace_id) == 24);
    assert!(offset_of!(FixedParallelState, sec_context) == 28);
    assert!(offset_of!(FixedParallelState, session_user_is_superuser) == 32);
    assert!(offset_of!(FixedParallelState, role_is_superuser) == 33);
    assert!(offset_of!(FixedParallelState, parallel_leader_pgproc) == 40);
    assert!(offset_of!(FixedParallelState, parallel_leader_pid) == 48);
    assert!(offset_of!(FixedParallelState, parallel_leader_proc_number) == 52);
    assert!(offset_of!(FixedParallelState, xact_ts) == 56);
    assert!(offset_of!(FixedParallelState, stmt_ts) == 64);
    assert!(offset_of!(FixedParallelState, serializable_xact_handle) == 72);
    assert!(offset_of!(FixedParallelState, mutex) == 80);
    assert!(offset_of!(FixedParallelState, last_xlog_end) == 88);
};

/*
 * Our parallel worker number.  We initialize this to -1, meaning that we are
 * not a parallel worker.  In parallel workers, it will be set to a value >= 0
 * and < the number of workers before any user code is invoked; each parallel
 * worker will get a different parallel worker number.
 */
#[unsafe(no_mangle)]
pub static mut ParallelWorkerNumber: c_int = -1;

/* Is there a parallel message pending which we need to receive? */
/* volatile sig_atomic_t in the C: every access is a write_volatile */
#[unsafe(no_mangle)]
pub static mut ParallelMessagePending: sig_atomic_t = false as sig_atomic_t;

/* Are we initializing a parallel worker? */
#[unsafe(no_mangle)]
pub static mut InitializingParallelWorker: bool = false;

/* The variables have the types the header declares. */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut c_int; 2] = [
            &raw mut pg_sys::ParallelWorkerNumber,
            &raw mut ParallelWorkerNumber,
        ];
        let _: [*mut sig_atomic_t; 2] = [
            &raw mut pg_sys::ParallelMessagePending,
            &raw mut ParallelMessagePending,
        ];
        let _: [*mut bool; 2] = [
            &raw mut pg_sys::InitializingParallelWorker,
            &raw mut InitializingParallelWorker,
        ];
    }
};

/* Pointer to our fixed parallel state. */
static mut MyFixedParallelState: *mut FixedParallelState = null_mut();

/* List of active parallel contexts. */
static mut pcxt_list: dlist_head = unsafe { DLIST_STATIC_INIT(&raw mut pcxt_list) };

/* Backend-local copy of data from FixedParallelState. */
static mut ParallelLeaderPid: pid_t = 0;

/*
 * List of internal parallel worker entry points.  We need this for
 * reasons explained in LookupParallelWorkerFunction(), below.
 */
#[repr(C)]
struct InternalParallelWorker {
    fn_name: *const c_char,
    fn_addr: parallel_worker_main_type,
}

/* the layout of the C's anonymous struct (checked against the C with
 * offsetof) */
const _: () = assert!(size_of::<InternalParallelWorker>() == 16);
const _: () = assert!(offset_of!(InternalParallelWorker, fn_name) == 0);
const _: () = assert!(offset_of!(InternalParallelWorker, fn_addr) == 8);

/*
 * A Rust static must be Sync, which a struct holding a raw pointer is not by
 * default; each fn_name points to a string literal, and nothing writes to
 * the array, as the C's const array is never written.
 */
unsafe impl Sync for InternalParallelWorker {}

static InternalParallelWorkers: [InternalParallelWorker; 5] = [
    InternalParallelWorker {
        fn_name: c"ParallelQueryMain".as_ptr(),
        fn_addr: Some(ParallelQueryMain),
    },
    InternalParallelWorker {
        fn_name: c"_bt_parallel_build_main".as_ptr(),
        fn_addr: Some(_bt_parallel_build_main),
    },
    InternalParallelWorker {
        fn_name: c"_brin_parallel_build_main".as_ptr(),
        fn_addr: Some(_brin_parallel_build_main),
    },
    InternalParallelWorker {
        fn_name: c"_gin_parallel_build_main".as_ptr(),
        fn_addr: Some(_gin_parallel_build_main),
    },
    InternalParallelWorker {
        fn_name: c"parallel_vacuum_main".as_ptr(),
        fn_addr: Some(parallel_vacuum_main),
    },
];

/*
 * Establish a new parallel context.  This should be done after entering
 * parallel mode, and (unless there is an error) the context should be
 * destroyed before exiting the current subtransaction.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CreateParallelContext(
    library_name: *const c_char,
    function_name: *const c_char,
    nworkers: c_int,
) -> *mut ParallelContext {
    pg_func!(CreateParallelContext);

    let oldcontext: MemoryContext;
    let pcxt: *mut ParallelContext;

    /* It is unsafe to create a parallel context if not in parallel mode. */
    Assert!(IsInParallelMode());

    /* Number of workers should be non-negative. */
    Assert!(nworkers >= 0);

    /* We might be running in a short-lived memory context. */
    oldcontext = MemoryContextSwitchTo(TopTransactionContext);

    /* Initialize a new ParallelContext. */
    pcxt = palloc0_object::<ParallelContext>();
    (*pcxt).subid = GetCurrentSubTransactionId();
    (*pcxt).nworkers = nworkers;
    (*pcxt).nworkers_to_launch = nworkers;
    (*pcxt).library_name = pstrdup(library_name);
    (*pcxt).function_name = pstrdup(function_name);
    (*pcxt).error_context_stack = error_context_stack;
    shm_toc_initialize_estimator(&raw mut (*pcxt).estimator);
    dlist_push_head(&raw mut pcxt_list, &raw mut (*pcxt).node);

    /* Restore previous memory context. */
    MemoryContextSwitchTo(oldcontext);

    pcxt
}

/*
 * Establish the dynamic shared memory segment for a parallel context and
 * copy state and other bookkeeping information that will be needed by
 * parallel workers into it.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn InitializeParallelDSM(pcxt: *mut ParallelContext) {
    pg_func!(InitializeParallelDSM);

    let oldcontext: MemoryContext;
    let mut library_len: Size = 0;
    let mut guc_len: Size = 0;
    let mut combocidlen: Size = 0;
    let mut tsnaplen: Size = 0;
    let mut asnaplen: Size = 0;
    let mut tstatelen: Size = 0;
    let mut pendingsyncslen: Size = 0;
    let mut reindexlen: Size = 0;
    let mut relmapperlen: Size = 0;
    let mut uncommittedenumslen: Size = 0;
    let mut clientconninfolen: Size = 0;
    let segsize: Size;
    let mut i: c_int;
    let fps: *mut FixedParallelState;
    let mut session_dsm_handle: dsm_handle = DSM_HANDLE_INVALID;
    let transaction_snapshot: Snapshot = GetTransactionSnapshot();
    let active_snapshot: Snapshot = GetActiveSnapshot();

    /* We might be running in a very short-lived memory context. */
    oldcontext = MemoryContextSwitchTo(TopTransactionContext);

    /* Allow space to store the fixed-size parallel state. */
    shm_toc_estimate_chunk(&raw mut (*pcxt).estimator, size_of::<FixedParallelState>());
    shm_toc_estimate_keys(&raw mut (*pcxt).estimator, 1);

    /*
     * If we manage to reach here while non-interruptible, it's unsafe to
     * launch any workers: we would fail to process interrupts sent by them.
     * We can deal with that edge case by pretending no workers were
     * requested.
     */
    if !INTERRUPTS_CAN_BE_PROCESSED() {
        (*pcxt).nworkers = 0;
    }

    /*
     * Normally, the user will have requested at least one worker process, but
     * if by chance they have not, we can skip a bunch of things here.
     */
    if (*pcxt).nworkers > 0 {
        /* Get (or create) the per-session DSM segment's handle. */
        session_dsm_handle = GetSessionDsmHandle();

        /*
         * If we weren't able to create a per-session DSM segment, then we can
         * continue but we can't safely launch any workers because their
         * record typmods would be incompatible so they couldn't exchange
         * tuples.
         */
        if session_dsm_handle == DSM_HANDLE_INVALID {
            (*pcxt).nworkers = 0;
        }
    }

    if (*pcxt).nworkers > 0 {
        const _: () = assert!(
            BUFFERALIGN(PARALLEL_ERROR_QUEUE_SIZE as usize) == PARALLEL_ERROR_QUEUE_SIZE as usize,
            "parallel error queue size not buffer-aligned"
        );

        /* Estimate space for various kinds of state sharing. */
        library_len = EstimateLibraryStateSpace();
        shm_toc_estimate_chunk(&raw mut (*pcxt).estimator, library_len);
        guc_len = EstimateGUCStateSpace();
        shm_toc_estimate_chunk(&raw mut (*pcxt).estimator, guc_len);
        combocidlen = EstimateComboCIDStateSpace();
        shm_toc_estimate_chunk(&raw mut (*pcxt).estimator, combocidlen);
        if IsolationUsesXactSnapshot() {
            tsnaplen = EstimateSnapshotSpace(transaction_snapshot);
            shm_toc_estimate_chunk(&raw mut (*pcxt).estimator, tsnaplen);
        }
        asnaplen = EstimateSnapshotSpace(active_snapshot);
        shm_toc_estimate_chunk(&raw mut (*pcxt).estimator, asnaplen);
        tstatelen = EstimateTransactionStateSpace();
        shm_toc_estimate_chunk(&raw mut (*pcxt).estimator, tstatelen);
        shm_toc_estimate_chunk(&raw mut (*pcxt).estimator, size_of::<dsm_handle>());
        pendingsyncslen = EstimatePendingSyncsSpace();
        shm_toc_estimate_chunk(&raw mut (*pcxt).estimator, pendingsyncslen);
        reindexlen = EstimateReindexStateSpace();
        shm_toc_estimate_chunk(&raw mut (*pcxt).estimator, reindexlen);
        relmapperlen = EstimateRelationMapSpace();
        shm_toc_estimate_chunk(&raw mut (*pcxt).estimator, relmapperlen);
        uncommittedenumslen = EstimateUncommittedEnumsSpace();
        shm_toc_estimate_chunk(&raw mut (*pcxt).estimator, uncommittedenumslen);
        clientconninfolen = EstimateClientConnectionInfoSpace();
        shm_toc_estimate_chunk(&raw mut (*pcxt).estimator, clientconninfolen);
        /* If you add more chunks here, you probably need to add keys. */
        shm_toc_estimate_keys(&raw mut (*pcxt).estimator, 12);

        /* Estimate space for error queues. */
        shm_toc_estimate_chunk(
            &raw mut (*pcxt).estimator,
            mul_size(PARALLEL_ERROR_QUEUE_SIZE as Size, (*pcxt).nworkers as Size),
        );
        shm_toc_estimate_keys(&raw mut (*pcxt).estimator, 1);

        /* Estimate how much we'll need for the entrypoint info. */
        shm_toc_estimate_chunk(
            &raw mut (*pcxt).estimator,
            strlen((*pcxt).library_name)
                .wrapping_add(strlen((*pcxt).function_name))
                .wrapping_add(2),
        );
        shm_toc_estimate_keys(&raw mut (*pcxt).estimator, 1);
    }

    /*
     * Create DSM and initialize with new table of contents.  But if the user
     * didn't request any workers, then don't bother creating a dynamic shared
     * memory segment; instead, just use backend-private memory.
     *
     * Also, if we can't create a dynamic shared memory segment because the
     * maximum number of segments have already been created, then fall back to
     * backend-private memory, and plan not to use any workers.  We hope this
     * won't happen very often, but it's better to abandon the use of
     * parallelism than to fail outright.
     */
    segsize = shm_toc_estimate(&raw mut (*pcxt).estimator);
    if (*pcxt).nworkers > 0 {
        (*pcxt).seg = dsm_create(segsize, DSM_CREATE_NULL_IF_MAXSEGMENTS);
    }
    if !(*pcxt).seg.is_null() {
        (*pcxt).toc = shm_toc_create(
            PARALLEL_MAGIC as uint64,
            dsm_segment_address((*pcxt).seg),
            segsize,
        );
    } else {
        (*pcxt).nworkers = 0;
        (*pcxt).private_memory = MemoryContextAlloc(TopMemoryContext, segsize);
        (*pcxt).toc = shm_toc_create(PARALLEL_MAGIC as uint64, (*pcxt).private_memory, segsize);
    }

    /* Initialize fixed-size state in shared memory. */
    fps = shm_toc_allocate((*pcxt).toc, size_of::<FixedParallelState>()) as *mut FixedParallelState;
    (*fps).database_id = MyDatabaseId;
    (*fps).authenticated_user_id = GetAuthenticatedUserId();
    (*fps).session_user_id = GetSessionUserId();
    (*fps).outer_user_id = GetCurrentRoleId();
    GetUserIdAndSecContext(&raw mut (*fps).current_user_id, &raw mut (*fps).sec_context);
    (*fps).session_user_is_superuser = GetSessionUserIsSuperuser();
    (*fps).role_is_superuser = current_role_is_superuser;
    GetTempNamespaceState(
        &raw mut (*fps).temp_namespace_id,
        &raw mut (*fps).temp_toast_namespace_id,
    );
    (*fps).parallel_leader_pgproc = MyProc;
    (*fps).parallel_leader_pid = MyProcPid as pid_t;
    (*fps).parallel_leader_proc_number = MyProcNumber;
    (*fps).xact_ts = GetCurrentTransactionStartTimestamp();
    (*fps).stmt_ts = GetCurrentStatementStartTimestamp();
    (*fps).serializable_xact_handle = ShareSerializableXact();
    SpinLockInit(&raw mut (*fps).mutex);
    (*fps).last_xlog_end = InvalidXLogRecPtr as XLogRecPtr;
    shm_toc_insert((*pcxt).toc, PARALLEL_KEY_FIXED, fps as *mut c_void);

    /* We can skip the rest of this if we're not budgeting for any workers. */
    if (*pcxt).nworkers > 0 {
        let libraryspace: *mut c_char;
        let gucspace: *mut c_char;
        let combocidspace: *mut c_char;
        let tsnapspace: *mut c_char;
        let asnapspace: *mut c_char;
        let tstatespace: *mut c_char;
        let pendingsyncsspace: *mut c_char;
        let reindexspace: *mut c_char;
        let relmapperspace: *mut c_char;
        let error_queue_space: *mut c_char;
        let session_dsm_handle_space: *mut c_char;
        let entrypointstate: *mut c_char;
        let uncommittedenumsspace: *mut c_char;
        let clientconninfospace: *mut c_char;
        let lnamelen: Size;

        /* Serialize shared libraries we have loaded. */
        libraryspace = shm_toc_allocate((*pcxt).toc, library_len) as *mut c_char;
        SerializeLibraryState(library_len, libraryspace);
        shm_toc_insert(
            (*pcxt).toc,
            PARALLEL_KEY_LIBRARY,
            libraryspace as *mut c_void,
        );

        /* Serialize GUC settings. */
        gucspace = shm_toc_allocate((*pcxt).toc, guc_len) as *mut c_char;
        SerializeGUCState(guc_len, gucspace);
        shm_toc_insert((*pcxt).toc, PARALLEL_KEY_GUC, gucspace as *mut c_void);

        /* Serialize combo CID state. */
        combocidspace = shm_toc_allocate((*pcxt).toc, combocidlen) as *mut c_char;
        SerializeComboCIDState(combocidlen, combocidspace);
        shm_toc_insert(
            (*pcxt).toc,
            PARALLEL_KEY_COMBO_CID,
            combocidspace as *mut c_void,
        );

        /*
         * Serialize the transaction snapshot if the transaction isolation
         * level uses a transaction snapshot.
         */
        if IsolationUsesXactSnapshot() {
            tsnapspace = shm_toc_allocate((*pcxt).toc, tsnaplen) as *mut c_char;
            SerializeSnapshot(transaction_snapshot, tsnapspace);
            shm_toc_insert(
                (*pcxt).toc,
                PARALLEL_KEY_TRANSACTION_SNAPSHOT,
                tsnapspace as *mut c_void,
            );
        }

        /* Serialize the active snapshot. */
        asnapspace = shm_toc_allocate((*pcxt).toc, asnaplen) as *mut c_char;
        SerializeSnapshot(active_snapshot, asnapspace);
        shm_toc_insert(
            (*pcxt).toc,
            PARALLEL_KEY_ACTIVE_SNAPSHOT,
            asnapspace as *mut c_void,
        );

        /* Provide the handle for per-session segment. */
        session_dsm_handle_space =
            shm_toc_allocate((*pcxt).toc, size_of::<dsm_handle>()) as *mut c_char;
        *(session_dsm_handle_space as *mut dsm_handle) = session_dsm_handle;
        shm_toc_insert(
            (*pcxt).toc,
            PARALLEL_KEY_SESSION_DSM,
            session_dsm_handle_space as *mut c_void,
        );

        /* Serialize transaction state. */
        tstatespace = shm_toc_allocate((*pcxt).toc, tstatelen) as *mut c_char;
        SerializeTransactionState(tstatelen, tstatespace);
        shm_toc_insert(
            (*pcxt).toc,
            PARALLEL_KEY_TRANSACTION_STATE,
            tstatespace as *mut c_void,
        );

        /* Serialize pending syncs. */
        pendingsyncsspace = shm_toc_allocate((*pcxt).toc, pendingsyncslen) as *mut c_char;
        SerializePendingSyncs(pendingsyncslen, pendingsyncsspace);
        shm_toc_insert(
            (*pcxt).toc,
            PARALLEL_KEY_PENDING_SYNCS,
            pendingsyncsspace as *mut c_void,
        );

        /* Serialize reindex state. */
        reindexspace = shm_toc_allocate((*pcxt).toc, reindexlen) as *mut c_char;
        SerializeReindexState(reindexlen, reindexspace);
        shm_toc_insert(
            (*pcxt).toc,
            PARALLEL_KEY_REINDEX_STATE,
            reindexspace as *mut c_void,
        );

        /* Serialize relmapper state. */
        relmapperspace = shm_toc_allocate((*pcxt).toc, relmapperlen) as *mut c_char;
        SerializeRelationMap(relmapperlen, relmapperspace);
        shm_toc_insert(
            (*pcxt).toc,
            PARALLEL_KEY_RELMAPPER_STATE,
            relmapperspace as *mut c_void,
        );

        /* Serialize uncommitted enum state. */
        uncommittedenumsspace = shm_toc_allocate((*pcxt).toc, uncommittedenumslen) as *mut c_char;
        SerializeUncommittedEnums(uncommittedenumsspace as *mut c_void, uncommittedenumslen);
        shm_toc_insert(
            (*pcxt).toc,
            PARALLEL_KEY_UNCOMMITTEDENUMS,
            uncommittedenumsspace as *mut c_void,
        );

        /* Serialize our ClientConnectionInfo. */
        clientconninfospace = shm_toc_allocate((*pcxt).toc, clientconninfolen) as *mut c_char;
        SerializeClientConnectionInfo(clientconninfolen, clientconninfospace);
        shm_toc_insert(
            (*pcxt).toc,
            PARALLEL_KEY_CLIENTCONNINFO,
            clientconninfospace as *mut c_void,
        );

        /* Allocate space for worker information. */
        (*pcxt).worker = palloc0_array::<ParallelWorkerInfo>((*pcxt).nworkers as Size);

        /*
         * Establish error queues in dynamic shared memory.
         *
         * These queues should be used only for transmitting ErrorResponse,
         * NoticeResponse, and NotifyResponse protocol messages.  Tuple data
         * should be transmitted via separate (possibly larger?) queues.
         */
        error_queue_space = shm_toc_allocate(
            (*pcxt).toc,
            mul_size(PARALLEL_ERROR_QUEUE_SIZE as Size, (*pcxt).nworkers as Size),
        ) as *mut c_char;
        i = 0;
        while i < (*pcxt).nworkers {
            let start: *mut c_char;
            let mq: *mut shm_mq;

            /* int arithmetic in the C */
            start = error_queue_space.offset(i.wrapping_mul(PARALLEL_ERROR_QUEUE_SIZE) as isize);
            mq = shm_mq_create(start as *mut c_void, PARALLEL_ERROR_QUEUE_SIZE as Size);
            shm_mq_set_receiver(mq, MyProc);
            (*(*pcxt).worker.offset(i as isize)).error_mqh =
                shm_mq_attach(mq, (*pcxt).seg, null_mut());
            i += 1;
        }
        shm_toc_insert(
            (*pcxt).toc,
            PARALLEL_KEY_ERROR_QUEUE,
            error_queue_space as *mut c_void,
        );

        /*
         * Serialize entrypoint information.  It's unsafe to pass function
         * pointers across processes, as the function pointer may be different
         * in each process in EXEC_BACKEND builds, so we always pass library
         * and function name.  (We use library name "postgres" for functions
         * in the core backend.)
         */
        lnamelen = strlen((*pcxt).library_name);
        entrypointstate = shm_toc_allocate(
            (*pcxt).toc,
            lnamelen
                .wrapping_add(strlen((*pcxt).function_name))
                .wrapping_add(2),
        ) as *mut c_char;
        strcpy(entrypointstate, (*pcxt).library_name);
        strcpy(entrypointstate.add(lnamelen).add(1), (*pcxt).function_name);
        shm_toc_insert(
            (*pcxt).toc,
            PARALLEL_KEY_ENTRYPOINT,
            entrypointstate as *mut c_void,
        );
    }

    /* Update nworkers_to_launch, in case we changed nworkers above. */
    (*pcxt).nworkers_to_launch = (*pcxt).nworkers;

    /* Restore previous memory context. */
    MemoryContextSwitchTo(oldcontext);
}

/*
 * Reinitialize the dynamic shared memory segment for a parallel context such
 * that we could launch workers for it again.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReinitializeParallelDSM(pcxt: *mut ParallelContext) {
    pg_func!(ReinitializeParallelDSM);

    let oldcontext: MemoryContext;
    let fps: *mut FixedParallelState;

    /* We might be running in a very short-lived memory context. */
    oldcontext = MemoryContextSwitchTo(TopTransactionContext);

    /* Wait for any old workers to exit. */
    if (*pcxt).nworkers_launched > 0 {
        WaitForParallelWorkersToFinish(pcxt);
        WaitForParallelWorkersToExit(pcxt);
        (*pcxt).nworkers_launched = 0;
        if !(*pcxt).known_attached_workers.is_null() {
            pfree((*pcxt).known_attached_workers as *mut c_void);
            (*pcxt).known_attached_workers = null_mut();
            (*pcxt).nknown_attached_workers = 0;
        }
    }

    /* Reset a few bits of fixed parallel state to a clean state. */
    fps = shm_toc_lookup((*pcxt).toc, PARALLEL_KEY_FIXED, false) as *mut FixedParallelState;
    (*fps).last_xlog_end = InvalidXLogRecPtr as XLogRecPtr;

    /* Recreate error queues (if they exist). */
    if (*pcxt).nworkers > 0 {
        let error_queue_space: *mut c_char;
        let mut i: c_int;

        error_queue_space =
            shm_toc_lookup((*pcxt).toc, PARALLEL_KEY_ERROR_QUEUE, false) as *mut c_char;
        i = 0;
        while i < (*pcxt).nworkers {
            let start: *mut c_char;
            let mq: *mut shm_mq;

            /* int arithmetic in the C */
            start = error_queue_space.offset(i.wrapping_mul(PARALLEL_ERROR_QUEUE_SIZE) as isize);
            mq = shm_mq_create(start as *mut c_void, PARALLEL_ERROR_QUEUE_SIZE as Size);
            shm_mq_set_receiver(mq, MyProc);
            (*(*pcxt).worker.offset(i as isize)).error_mqh =
                shm_mq_attach(mq, (*pcxt).seg, null_mut());
            i += 1;
        }
    }

    /* Restore previous memory context. */
    MemoryContextSwitchTo(oldcontext);
}

/*
 * Reinitialize parallel workers for a parallel context such that we could
 * launch a different number of workers.  This is required for cases where
 * we need to reuse the same DSM segment, but the number of workers can
 * vary from run-to-run.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ReinitializeParallelWorkers(
    pcxt: *mut ParallelContext,
    nworkers_to_launch: c_int,
) {
    /*
     * The number of workers that need to be launched must be less than the
     * number of workers with which the parallel context is initialized.  But
     * the caller might not know that InitializeParallelDSM reduced nworkers,
     * so just silently trim the request.
     */
    (*pcxt).nworkers_to_launch = Min((*pcxt).nworkers, nworkers_to_launch);
}

/*
 * Launch parallel workers.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn LaunchParallelWorkers(pcxt: *mut ParallelContext) {
    pg_func!(LaunchParallelWorkers);

    let oldcontext: MemoryContext;
    /* uninitialized in the C; memset below */
    let mut worker: BackgroundWorker = MaybeUninit::zeroed().assume_init();
    let mut i: c_int;
    let mut any_registrations_failed: bool = false;

    /* Skip this if we have no workers. */
    if (*pcxt).nworkers == 0 || (*pcxt).nworkers_to_launch == 0 {
        return;
    }

    /* We need to be a lock group leader. */
    BecomeLockGroupLeader();

    /* If we do have workers, we'd better have a DSM segment. */
    Assert!(!(*pcxt).seg.is_null());

    /* We might be running in a short-lived memory context. */
    oldcontext = MemoryContextSwitchTo(TopTransactionContext);

    /* Configure a worker. */
    memset(
        (&raw mut worker).cast::<c_void>(),
        0,
        size_of::<BackgroundWorker>(),
    );
    snprintf!(
        worker.bgw_name.as_mut_ptr(),
        BGW_MAXLEN as usize,
        "parallel worker for PID %d",
        MyProcPid
    );
    snprintf!(
        worker.bgw_type.as_mut_ptr(),
        BGW_MAXLEN as usize,
        "parallel worker"
    );
    worker.bgw_flags =
        BGWORKER_SHMEM_ACCESS | BGWORKER_BACKEND_DATABASE_CONNECTION | BGWORKER_CLASS_PARALLEL;
    worker.bgw_start_time = BgWorkerStart_ConsistentState;
    worker.bgw_restart_time = BGW_NEVER_RESTART;
    sprintf!(worker.bgw_library_name.as_mut_ptr(), "postgres");
    sprintf!(worker.bgw_function_name.as_mut_ptr(), "ParallelWorkerMain");
    worker.bgw_main_arg = UInt32GetDatum(dsm_segment_handle((*pcxt).seg));
    worker.bgw_notify_pid = MyProcPid as pid_t;

    /*
     * Start workers.
     *
     * The caller must be able to tolerate ending up with fewer workers than
     * expected, so there is no need to throw an error here if registration
     * fails.  It wouldn't help much anyway, because registering the worker in
     * no way guarantees that it will start up and initialize successfully.
     */
    i = 0;
    while i < (*pcxt).nworkers_to_launch {
        memcpy(
            worker.bgw_extra.as_mut_ptr().cast::<c_void>(),
            (&raw const i).cast::<c_void>(),
            size_of::<c_int>(),
        );
        if !any_registrations_failed
            && RegisterDynamicBackgroundWorker(
                &raw mut worker,
                &raw mut (*(*pcxt).worker.offset(i as isize)).bgwhandle,
            )
        {
            shm_mq_set_handle(
                (*(*pcxt).worker.offset(i as isize)).error_mqh,
                (*(*pcxt).worker.offset(i as isize)).bgwhandle,
            );
            (*pcxt).nworkers_launched += 1;
        } else {
            /*
             * If we weren't able to register the worker, then we've bumped up
             * against the max_worker_processes limit, and future
             * registrations will probably fail too, so arrange to skip them.
             * But we still have to execute this code for the remaining slots
             * to make sure that we forget about the error queues we budgeted
             * for those workers.  Otherwise, we'll wait for them to start,
             * but they never will.
             */
            any_registrations_failed = true;
            (*(*pcxt).worker.offset(i as isize)).bgwhandle = null_mut();
            shm_mq_detach((*(*pcxt).worker.offset(i as isize)).error_mqh);
            (*(*pcxt).worker.offset(i as isize)).error_mqh = null_mut();
        }
        i += 1;
    }

    /*
     * Now that nworkers_launched has taken its final value, we can initialize
     * known_attached_workers.
     */
    if (*pcxt).nworkers_launched > 0 {
        (*pcxt).known_attached_workers = palloc0_array::<bool>((*pcxt).nworkers_launched as Size);
        (*pcxt).nknown_attached_workers = 0;
    }

    /* Restore previous memory context. */
    MemoryContextSwitchTo(oldcontext);
}

/*
 * Wait for all workers to attach to their error queues, and throw an error if
 * any worker fails to do this.
 *
 * Callers can assume that if this function returns successfully, then the
 * number of workers given by pcxt->nworkers_launched have initialized and
 * attached to their error queues.  Whether or not these workers are guaranteed
 * to still be running depends on what code the caller asked them to run;
 * this function does not guarantee that they have not exited.  However, it
 * does guarantee that any workers which exited must have done so cleanly and
 * after successfully performing the work with which they were tasked.
 *
 * If this function is not called, then some of the workers that were launched
 * may not have been started due to a fork() failure, or may have exited during
 * early startup prior to attaching to the error queue, so nworkers_launched
 * cannot be viewed as completely reliable.  It will never be less than the
 * number of workers which actually started, but it might be more.  Any workers
 * that failed to start will still be discovered by
 * WaitForParallelWorkersToFinish and an error will be thrown at that time,
 * provided that function is eventually reached.
 *
 * In general, the leader process should do as much work as possible before
 * calling this function.  fork() failures and other early-startup failures
 * are very uncommon, and having the leader sit idle when it could be doing
 * useful work is undesirable.  However, if the leader needs to wait for
 * all of its workers or for a specific worker, it may want to call this
 * function before doing so.  If not, it must make some other provision for
 * the failure-to-start case, lest it wait forever.  On the other hand, a
 * leader which never waits for a worker that might not be started yet, or
 * at least never does so prior to WaitForParallelWorkersToFinish(), need not
 * call this function at all.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn WaitForParallelWorkersToAttach(pcxt: *mut ParallelContext) {
    pg_func!(WaitForParallelWorkersToAttach);

    let mut i: c_int;

    /* Skip this if we have no launched workers. */
    if (*pcxt).nworkers_launched == 0 {
        return;
    }

    loop {
        /*
         * This will process any parallel messages that are pending and it may
         * also throw an error propagated from a worker.
         */
        CHECK_FOR_INTERRUPTS();

        i = 0;
        while i < (*pcxt).nworkers_launched {
            let status: BgwHandleStatus;
            let mq: *mut shm_mq;
            let rc: c_int;
            /* uninitialized in the C; filled in by GetBackgroundWorkerPid */
            let mut pid: pid_t = 0;

            if *(*pcxt).known_attached_workers.offset(i as isize) {
                i += 1;
                continue;
            }

            /*
             * If error_mqh is NULL, then the worker has already exited
             * cleanly.
             */
            if (*(*pcxt).worker.offset(i as isize)).error_mqh.is_null() {
                *(*pcxt).known_attached_workers.offset(i as isize) = true;
                (*pcxt).nknown_attached_workers += 1;
                i += 1;
                continue;
            }

            status = GetBackgroundWorkerPid(
                (*(*pcxt).worker.offset(i as isize)).bgwhandle,
                &raw mut pid,
            );
            if status == BGWH_STARTED {
                /* Has the worker attached to the error queue? */
                mq = shm_mq_get_queue((*(*pcxt).worker.offset(i as isize)).error_mqh);
                if !shm_mq_get_sender(mq).is_null() {
                    /* Yes, so it is known to be attached. */
                    *(*pcxt).known_attached_workers.offset(i as isize) = true;
                    (*pcxt).nknown_attached_workers += 1;
                }
            } else if status == BGWH_STOPPED {
                /*
                 * If the worker stopped without attaching to the error queue,
                 * throw an error.
                 */
                mq = shm_mq_get_queue((*(*pcxt).worker.offset(i as isize)).error_mqh);
                if shm_mq_get_sender(mq).is_null() {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                        errmsg!("parallel worker failed to initialize"),
                        errhint!("More details may be available in the server log.")
                    );
                }

                *(*pcxt).known_attached_workers.offset(i as isize) = true;
                (*pcxt).nknown_attached_workers += 1;
            } else {
                /*
                 * Worker not yet started, so we must wait.  The postmaster
                 * will notify us if the worker's state changes.  Our latch
                 * might also get set for some other reason, but if so we'll
                 * just end up waiting for the same worker again.
                 */
                rc = WaitLatch(
                    MyLatch,
                    WL_LATCH_SET | WL_EXIT_ON_PM_DEATH,
                    -1,
                    WAIT_EVENT_BGWORKER_STARTUP as uint32,
                );

                if (rc & WL_LATCH_SET) != 0 {
                    ResetLatch(MyLatch);
                }
            }
            i += 1;
        }

        /* If all workers are known to have started, we're done. */
        if (*pcxt).nknown_attached_workers >= (*pcxt).nworkers_launched {
            Assert!((*pcxt).nknown_attached_workers == (*pcxt).nworkers_launched);
            break;
        }
    }
}

/*
 * Wait for all workers to finish computing.
 *
 * Even if the parallel operation seems to have completed successfully, it's
 * important to call this function afterwards.  We must not miss any errors
 * the workers may have thrown during the parallel operation, or any that they
 * may yet throw while shutting down.
 *
 * Also, we want to update our notion of XactLastRecEnd based on worker
 * feedback.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn WaitForParallelWorkersToFinish(pcxt: *mut ParallelContext) {
    pg_func!(WaitForParallelWorkersToFinish);

    loop {
        let mut anyone_alive: bool = false;
        let mut nfinished: c_int = 0;
        let mut i: c_int;

        /*
         * This will process any parallel messages that are pending, which may
         * change the outcome of the loop that follows.  It may also throw an
         * error propagated from a worker.
         */
        CHECK_FOR_INTERRUPTS();

        /*
         * An autovacuum worker running a parallel vacuum (leader) propagates
         * changes to the cost-based delay parameters to its parallel workers
         * at its own cost delay points, which it no longer reaches while
         * waiting here. Do it here instead, on every wakeup, so that a config
         * reload or a change in the number of autovacuum workers sharing the
         * cost limit reaches the parallel workers before they finish.
         */
        if AmAutoVacuumWorkerProcess() {
            parallel_vacuum_refresh_cost_params();
        }

        i = 0;
        while i < (*pcxt).nworkers_launched {
            /*
             * If error_mqh is NULL, then the worker has already exited
             * cleanly.  If we have received a message through error_mqh from
             * the worker, we know it started up cleanly, and therefore we're
             * certain to be notified when it exits.
             */
            if (*(*pcxt).worker.offset(i as isize)).error_mqh.is_null() {
                nfinished += 1;
            } else if *(*pcxt).known_attached_workers.offset(i as isize) {
                anyone_alive = true;
                break;
            }
            i += 1;
        }

        if !anyone_alive {
            /* If all workers are known to have finished, we're done. */
            if nfinished >= (*pcxt).nworkers_launched {
                Assert!(nfinished == (*pcxt).nworkers_launched);
                break;
            }

            /*
             * We didn't detect any living workers, but not all workers are
             * known to have exited cleanly.  Either not all workers have
             * launched yet, or maybe some of them failed to start or
             * terminated abnormally.
             */
            i = 0;
            while i < (*pcxt).nworkers_launched {
                /* uninitialized in the C; filled in by GetBackgroundWorkerPid */
                let mut pid: pid_t = 0;
                let mq: *mut shm_mq;

                /*
                 * If the worker is BGWH_NOT_YET_STARTED or BGWH_STARTED, we
                 * should just keep waiting.  If it is BGWH_STOPPED, then
                 * further investigation is needed.
                 */
                if (*(*pcxt).worker.offset(i as isize)).error_mqh.is_null()
                    || (*(*pcxt).worker.offset(i as isize)).bgwhandle.is_null()
                    || GetBackgroundWorkerPid(
                        (*(*pcxt).worker.offset(i as isize)).bgwhandle,
                        &raw mut pid,
                    ) != BGWH_STOPPED
                {
                    i += 1;
                    continue;
                }

                /*
                 * Check whether the worker ended up stopped without ever
                 * attaching to the error queue.  If so, the postmaster was
                 * unable to fork the worker or it exited without initializing
                 * properly.  We must throw an error, since the caller may
                 * have been expecting the worker to do some work before
                 * exiting.
                 */
                mq = shm_mq_get_queue((*(*pcxt).worker.offset(i as isize)).error_mqh);
                if shm_mq_get_sender(mq).is_null() {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                        errmsg!("parallel worker failed to initialize"),
                        errhint!("More details may be available in the server log.")
                    );
                }

                /*
                 * The worker is stopped, but is attached to the error queue.
                 * Unless there's a bug somewhere, this will only happen when
                 * the worker writes messages and terminates after the
                 * CHECK_FOR_INTERRUPTS() near the top of this function and
                 * before the call to GetBackgroundWorkerPid().  In that case,
                 * our latch should have been set as well and the right things
                 * will happen on the next pass through the loop.
                 */
                i += 1;
            }
        }

        WaitLatch(
            MyLatch,
            WL_LATCH_SET | WL_EXIT_ON_PM_DEATH,
            -1,
            WAIT_EVENT_PARALLEL_FINISH as uint32,
        );
        ResetLatch(MyLatch);
    }

    if !(*pcxt).toc.is_null() {
        let fps: *mut FixedParallelState;

        fps = shm_toc_lookup((*pcxt).toc, PARALLEL_KEY_FIXED, false) as *mut FixedParallelState;
        if (*fps).last_xlog_end > XactLastRecEnd {
            XactLastRecEnd = (*fps).last_xlog_end;
        }
    }
}

/*
 * Wait for all workers to exit.
 *
 * This function ensures that workers have been completely shutdown.  The
 * difference between WaitForParallelWorkersToFinish and this function is
 * that the former just ensures that last message sent by a worker backend is
 * received by the leader backend whereas this ensures the complete shutdown.
 */
unsafe fn WaitForParallelWorkersToExit(pcxt: *mut ParallelContext) {
    pg_func!(WaitForParallelWorkersToExit);

    let mut i: c_int;

    /* Wait until the workers actually die. */
    i = 0;
    while i < (*pcxt).nworkers_launched {
        let status: BgwHandleStatus;

        if (*pcxt).worker.is_null() || (*(*pcxt).worker.offset(i as isize)).bgwhandle.is_null() {
            i += 1;
            continue;
        }

        status = WaitForBackgroundWorkerShutdown((*(*pcxt).worker.offset(i as isize)).bgwhandle);

        /*
         * If the postmaster kicked the bucket, we have no chance of cleaning
         * up safely -- we won't be able to tell when our workers are actually
         * dead.  This doesn't necessitate a PANIC since they will all abort
         * eventually, but we can't safely continue this session.
         */
        if status == BGWH_POSTMASTER_DIED {
            ereport!(
                FATAL,
                errcode(ERRCODE_ADMIN_SHUTDOWN),
                errmsg!("postmaster exited during a parallel transaction")
            );
        }

        /* Release memory. */
        pfree((*(*pcxt).worker.offset(i as isize)).bgwhandle as *mut c_void);
        (*(*pcxt).worker.offset(i as isize)).bgwhandle = null_mut();
        i += 1;
    }
}

/*
 * Destroy a parallel context.
 *
 * If expecting a clean exit, you should use WaitForParallelWorkersToFinish()
 * first, before calling this function.  When this function is invoked, any
 * remaining workers are forcibly killed; the dynamic shared memory segment
 * is unmapped; and we then wait (uninterruptibly) for the workers to exit.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DestroyParallelContext(pcxt: *mut ParallelContext) {
    let mut i: c_int;

    /*
     * Be careful about order of operations here!  We remove the parallel
     * context from the list before we do anything else; otherwise, if an
     * error occurs during a subsequent step, we might try to nuke it again
     * from AtEOXact_Parallel or AtEOSubXact_Parallel.
     */
    dlist_delete(&raw mut (*pcxt).node);

    /* Kill each worker in turn, and forget their error queues. */
    if !(*pcxt).worker.is_null() {
        i = 0;
        while i < (*pcxt).nworkers_launched {
            if !(*(*pcxt).worker.offset(i as isize)).error_mqh.is_null() {
                TerminateBackgroundWorker((*(*pcxt).worker.offset(i as isize)).bgwhandle);

                shm_mq_detach((*(*pcxt).worker.offset(i as isize)).error_mqh);
                (*(*pcxt).worker.offset(i as isize)).error_mqh = null_mut();
            }
            i += 1;
        }
    }

    /*
     * If we have allocated a shared memory segment, detach it.  This will
     * implicitly detach the error queues, and any other shared memory queues,
     * stored there.
     */
    if !(*pcxt).seg.is_null() {
        dsm_detach((*pcxt).seg);
        (*pcxt).seg = null_mut();
    }

    /*
     * If this parallel context is actually in backend-private memory rather
     * than shared memory, free that memory instead.
     */
    if !(*pcxt).private_memory.is_null() {
        pfree((*pcxt).private_memory);
        (*pcxt).private_memory = null_mut();
    }

    /*
     * We can't finish transaction commit or abort until all of the workers
     * have exited.  This means, in particular, that we can't respond to
     * interrupts at this stage.
     */
    HOLD_INTERRUPTS();
    WaitForParallelWorkersToExit(pcxt);
    RESUME_INTERRUPTS();

    /* Free the worker array itself. */
    if !(*pcxt).worker.is_null() {
        pfree((*pcxt).worker as *mut c_void);
        (*pcxt).worker = null_mut();
    }

    /* Free memory. */
    pfree((*pcxt).library_name as *mut c_void);
    pfree((*pcxt).function_name as *mut c_void);
    pfree(pcxt as *mut c_void);
}

/*
 * Are there any parallel contexts currently active?
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ParallelContextActive() -> bool {
    !dlist_is_empty(&raw const pcxt_list)
}

/*
 * Handle receipt of an interrupt indicating a parallel worker message.
 *
 * Note: this is called within a signal handler!  All we can do is set
 * a flag that will cause the next CHECK_FOR_INTERRUPTS() to invoke
 * ProcessParallelMessages().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn HandleParallelMessageInterrupt() {
    write_volatile(&raw mut InterruptPending, true as sig_atomic_t);
    write_volatile(&raw mut ParallelMessagePending, true as sig_atomic_t);
    /* latch will be set by procsignal_sigusr1_handler */
}

/*
 * Process any queued protocol messages received from parallel workers.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ProcessParallelMessages() {
    pg_func!(ProcessParallelMessages);

    /* uninitialized in the C; dlist_foreach sets both fields */
    let mut iter: dlist_iter = MaybeUninit::zeroed().assume_init();
    let oldcontext: MemoryContext;

    static mut hpm_context: MemoryContext = null_mut();

    /*
     * This is invoked from ProcessInterrupts(), and since some of the
     * functions it calls contain CHECK_FOR_INTERRUPTS(), there is a potential
     * for recursive calls if more signals are received while this runs.  It's
     * unclear that recursive entry would be safe, and it doesn't seem useful
     * even if it is safe, so let's block interrupts until done.
     */
    HOLD_INTERRUPTS();

    /*
     * Moreover, CurrentMemoryContext might be pointing almost anywhere.  We
     * don't want to risk leaking data into long-lived contexts, so let's do
     * our work here in a private context that we can reset on each use.
     */
    if hpm_context.is_null() {
        /* first time through? */
        hpm_context = AllocSetContextCreate(
            TopMemoryContext,
            c"ProcessParallelMessages",
            /* ALLOCSET_DEFAULT_SIZES */
            ALLOCSET_DEFAULT_MINSIZE as Size,
            ALLOCSET_DEFAULT_INITSIZE as Size,
            ALLOCSET_DEFAULT_MAXSIZE as Size,
        );
    } else {
        MemoryContextReset(hpm_context);
    }

    oldcontext = MemoryContextSwitchTo(hpm_context);

    /* OK to process messages.  Reset the flag saying there are more to do. */
    write_volatile(&raw mut ParallelMessagePending, false as sig_atomic_t);

    dlist_foreach!(iter, &raw mut pcxt_list, {
        let pcxt: *mut ParallelContext;
        let mut i: c_int;

        pcxt = dlist_container!(ParallelContext, node, iter.cur);
        if (*pcxt).worker.is_null() {
            continue;
        }

        i = 0;
        while i < (*pcxt).nworkers_launched {
            /*
             * Read as many messages as we can from each worker, but stop when
             * either (1) the worker's error queue goes away, which can happen
             * if we receive a Terminate message from the worker; or (2) no
             * more messages can be read from the worker without blocking.
             */
            while !(*(*pcxt).worker.offset(i as isize)).error_mqh.is_null() {
                let res: shm_mq_result;
                /* uninitialized in the C; filled in by shm_mq_receive */
                let mut nbytes: Size = 0;
                /* uninitialized in the C; filled in by shm_mq_receive */
                let mut data: *mut c_void = null_mut();

                res = shm_mq_receive(
                    (*(*pcxt).worker.offset(i as isize)).error_mqh,
                    &raw mut nbytes,
                    &raw mut data,
                    true,
                );
                if res == SHM_MQ_WOULD_BLOCK {
                    break;
                } else if res == SHM_MQ_SUCCESS {
                    let mut msg = MaybeUninit::<StringInfoData>::uninit();

                    initStringInfo(msg.as_mut_ptr());
                    /* nbytes is converted to the int appendBinaryStringInfo
                     * takes */
                    appendBinaryStringInfo(msg.as_mut_ptr(), data, nbytes as c_int);
                    ProcessParallelMessage(pcxt, i, msg.as_mut_ptr());
                    pfree((*msg.as_ptr()).data as *mut c_void);
                } else {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                        errmsg!("lost connection to parallel worker")
                    );
                }
            }
            i += 1;
        }
    });

    MemoryContextSwitchTo(oldcontext);

    /* Might as well clear the context on our way out */
    MemoryContextReset(hpm_context);

    RESUME_INTERRUPTS();
}

/*
 * Process a single protocol message received from a single parallel worker.
 */
unsafe fn ProcessParallelMessage(pcxt: *mut ParallelContext, i: c_int, msg: StringInfo) {
    pg_func!(ProcessParallelMessage);

    let msgtype: c_char;

    if !(*pcxt).known_attached_workers.is_null()
        && !*(*pcxt).known_attached_workers.offset(i as isize)
    {
        *(*pcxt).known_attached_workers.offset(i as isize) = true;
        (*pcxt).nknown_attached_workers += 1;
    }

    msgtype = pq_getmsgbyte(msg) as c_char;

    match msgtype as u8 {
        PqMsg_ErrorResponse | PqMsg_NoticeResponse => {
            /* uninitialized in the C; filled in by pq_parse_errornotice */
            let mut edata: ErrorData = MaybeUninit::zeroed().assume_init();
            let save_error_context_stack: *mut ErrorContextCallback;

            /* Parse ErrorResponse or NoticeResponse. */
            pq_parse_errornotice(msg, &raw mut edata);

            /* Death of a worker isn't enough justification for suicide. */
            edata.elevel = Min(edata.elevel, ERROR);

            /*
             * If desired, add a context line to show that this is a
             * message propagated from a parallel worker.  Otherwise, it
             * can sometimes be confusing to understand what actually
             * happened.  (We don't do this in DEBUG_PARALLEL_REGRESS mode
             * because it causes test-result instability depending on
             * whether a parallel worker is actually used or not.)
             */
            if debug_parallel_query != DEBUG_PARALLEL_REGRESS as c_int {
                if !edata.context.is_null() {
                    edata.context = psprintf!(
                        "%s\n%s",
                        edata.context,
                        gettext(c"parallel worker".as_ptr())
                    );
                } else {
                    edata.context = pstrdup(gettext(c"parallel worker".as_ptr()));
                }
            }

            /*
             * Context beyond that should use the error context callbacks
             * that were in effect when the ParallelContext was created,
             * not the current ones.
             */
            save_error_context_stack = error_context_stack;
            error_context_stack = (*pcxt).error_context_stack;

            /* Rethrow error or print notice. */
            ThrowErrorData(&raw mut edata);

            /* Not an error, so restore previous context stack. */
            error_context_stack = save_error_context_stack;
        }

        PqMsg_NotificationResponse => {
            /* Propagate NotifyResponse. */
            let pid: int32;
            let channel: *const c_char;
            let payload: *const c_char;

            pid = pq_getmsgint(msg, 4) as int32;
            channel = pq_getmsgrawstring(msg);
            payload = pq_getmsgrawstring(msg);
            pq_endmessage(msg);

            NotifyMyFrontEnd(channel, payload, pid);
        }

        PqMsg_Progress => {
            /*
             * Only incremental progress reporting is currently supported.
             * However, it's possible to add more fields to the message to
             * allow for handling of other backend progress APIs.
             */
            let index: c_int = pq_getmsgint(msg, 4) as c_int;
            let incr: int64 = pq_getmsgint64(msg);

            pq_getmsgend(msg);

            pgstat_progress_incr_param(index, incr);
        }

        PqMsg_Terminate => {
            shm_mq_detach((*(*pcxt).worker.offset(i as isize)).error_mqh);
            (*(*pcxt).worker.offset(i as isize)).error_mqh = null_mut();
        }

        _ => {
            /* msgtype, a char, is promoted to int for %c */
            elog!(
                ERROR,
                "unrecognized message type received from parallel worker: %c (message length %d bytes)",
                msgtype as c_int,
                (*msg).len
            );
        }
    }
}

/*
 * End-of-subtransaction cleanup for parallel contexts.
 *
 * Here we remove only parallel contexts initiated within the current
 * subtransaction.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AtEOSubXact_Parallel(isCommit: bool, mySubId: SubTransactionId) {
    pg_func!(AtEOSubXact_Parallel);

    while !dlist_is_empty(&raw const pcxt_list) {
        let pcxt: *mut ParallelContext;

        pcxt = dlist_head_element!(ParallelContext, node, &raw mut pcxt_list);
        if (*pcxt).subid != mySubId {
            break;
        }
        if isCommit {
            elog!(WARNING, "leaked parallel context");
        }
        DestroyParallelContext(pcxt);
    }
}

/*
 * End-of-transaction cleanup for parallel contexts.
 *
 * We nuke all remaining parallel contexts.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AtEOXact_Parallel(isCommit: bool) {
    pg_func!(AtEOXact_Parallel);

    while !dlist_is_empty(&raw const pcxt_list) {
        let pcxt: *mut ParallelContext;

        pcxt = dlist_head_element!(ParallelContext, node, &raw mut pcxt_list);
        if isCommit {
            elog!(WARNING, "leaked parallel context");
        }
        DestroyParallelContext(pcxt);
    }
}

/*
 * Main entrypoint for parallel workers.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ParallelWorkerMain(main_arg: Datum) {
    pg_func!(ParallelWorkerMain);

    let seg: *mut dsm_segment;
    let toc: *mut shm_toc;
    let fps: *mut FixedParallelState;
    let error_queue_space: *mut c_char;
    let mq: *mut shm_mq;
    let mqh: *mut shm_mq_handle;
    let libraryspace: *mut c_char;
    let entrypointstate: *mut c_char;
    let library_name: *mut c_char;
    let function_name: *mut c_char;
    let entrypt: parallel_worker_main_type;
    let gucspace: *mut c_char;
    let combocidspace: *mut c_char;
    let tsnapspace: *mut c_char;
    let asnapspace: *mut c_char;
    let tstatespace: *mut c_char;
    let pendingsyncsspace: *mut c_char;
    let reindexspace: *mut c_char;
    let relmapperspace: *mut c_char;
    let uncommittedenumsspace: *mut c_char;
    let clientconninfospace: *mut c_char;
    let session_dsm_handle_space: *mut c_char;
    let tsnapshot: Snapshot;
    let asnapshot: Snapshot;

    /* Set flag to indicate that we're initializing a parallel worker. */
    InitializingParallelWorker = true;

    /* Establish signal handlers. */
    BackgroundWorkerUnblockSignals();

    /* Determine and set our parallel worker number. */
    Assert!(ParallelWorkerNumber == -1);
    memcpy(
        (&raw mut ParallelWorkerNumber).cast::<c_void>(),
        (*MyBgworkerEntry).bgw_extra.as_ptr().cast::<c_void>(),
        size_of::<c_int>(),
    );

    /* Set up a memory context to work in, just for cleanliness. */
    CurrentMemoryContext = AllocSetContextCreate(
        TopMemoryContext,
        c"Parallel worker",
        /* ALLOCSET_DEFAULT_SIZES */
        ALLOCSET_DEFAULT_MINSIZE as Size,
        ALLOCSET_DEFAULT_INITSIZE as Size,
        ALLOCSET_DEFAULT_MAXSIZE as Size,
    );

    /*
     * Attach to the dynamic shared memory segment for the parallel query, and
     * find its table of contents.
     *
     * Note: at this point, we have not created any ResourceOwner in this
     * process.  This will result in our DSM mapping surviving until process
     * exit, which is fine.  If there were a ResourceOwner, it would acquire
     * ownership of the mapping, but we have no need for that.
     */
    seg = dsm_attach(DatumGetUInt32(main_arg));
    if seg.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("could not map dynamic shared memory segment")
        );
    }
    toc = shm_toc_attach(PARALLEL_MAGIC as uint64, dsm_segment_address(seg));
    if toc.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("invalid magic number in dynamic shared memory segment")
        );
    }

    /* Look up fixed parallel state. */
    fps = shm_toc_lookup(toc, PARALLEL_KEY_FIXED, false) as *mut FixedParallelState;
    MyFixedParallelState = fps;

    /* Arrange to signal the leader if we exit. */
    ParallelLeaderPid = (*fps).parallel_leader_pid;
    ParallelLeaderProcNumber = (*fps).parallel_leader_proc_number;
    before_shmem_exit(Some(ParallelWorkerShutdown), PointerGetDatum(seg));

    /*
     * Now we can find and attach to the error queue provided for us.  That's
     * good, because until we do that, any errors that happen here will not be
     * reported back to the process that requested that this worker be
     * launched.
     */
    error_queue_space = shm_toc_lookup(toc, PARALLEL_KEY_ERROR_QUEUE, false) as *mut c_char;
    /* int arithmetic in the C */
    mq = error_queue_space
        .offset(ParallelWorkerNumber.wrapping_mul(PARALLEL_ERROR_QUEUE_SIZE) as isize)
        as *mut shm_mq;
    shm_mq_set_sender(mq, MyProc);
    mqh = shm_mq_attach(mq, seg, null_mut());
    pq_redirect_to_shm_mq(seg, mqh);
    pq_set_parallel_leader(
        (*fps).parallel_leader_pid,
        (*fps).parallel_leader_proc_number,
    );

    /*
     * Hooray! Primary initialization is complete.  Now, we need to set up our
     * backend-local state to match the original backend.
     */

    /*
     * Join locking group.  We must do this before anything that could try to
     * acquire a heavyweight lock, because any heavyweight locks acquired to
     * this point could block either directly against the parallel group
     * leader or against some process which in turn waits for a lock that
     * conflicts with the parallel group leader, causing an undetected
     * deadlock.  (If we can't join the lock group, the leader has gone away,
     * so just exit quietly.)
     */
    if !BecomeLockGroupMember((*fps).parallel_leader_pgproc, (*fps).parallel_leader_pid) {
        return;
    }

    /*
     * Restore transaction and statement start-time timestamps.  This must
     * happen before anything that would start a transaction, else asserts in
     * xact.c will fire.
     */
    SetParallelStartTimestamps((*fps).xact_ts, (*fps).stmt_ts);

    /*
     * Identify the entry point to be called.  In theory this could result in
     * loading an additional library, though most likely the entry point is in
     * the core backend or in a library we just loaded.
     */
    entrypointstate = shm_toc_lookup(toc, PARALLEL_KEY_ENTRYPOINT, false) as *mut c_char;
    library_name = entrypointstate;
    function_name = entrypointstate.add(strlen(library_name)).add(1);

    entrypt = LookupParallelWorkerFunction(library_name, function_name);

    /*
     * Restore current session authorization and role id.  No verification
     * happens here, we just blindly adopt the leader's state.  Note that this
     * has to happen before InitPostgres, since InitializeSessionUserId will
     * not set these variables.
     */
    SetAuthenticatedUserId((*fps).authenticated_user_id);
    SetSessionAuthorization((*fps).session_user_id, (*fps).session_user_is_superuser);
    SetCurrentRoleId((*fps).outer_user_id, (*fps).role_is_superuser);

    /*
     * Restore database connection.  We skip connection authorization checks,
     * reasoning that (a) the leader checked these things when it started, and
     * (b) we do not want parallel mode to cause these failures, because that
     * would make use of parallel query plans not transparent to applications.
     */
    BackgroundWorkerInitializeConnectionByOid(
        (*fps).database_id,
        (*fps).authenticated_user_id,
        (BGWORKER_BYPASS_ALLOWCONN | BGWORKER_BYPASS_ROLELOGINCHECK) as uint32,
    );

    /*
     * Set the client encoding to the database encoding, since that is what
     * the leader will expect.  (We're cheating a bit by not calling
     * PrepareClientEncoding first.  It's okay because this call will always
     * result in installing a no-op conversion.  No error should be possible,
     * but check anyway.)
     */
    if SetClientEncoding(GetDatabaseEncoding()) < 0 {
        elog!(ERROR, "SetClientEncoding(%d) failed", GetDatabaseEncoding());
    }

    /*
     * Load libraries that were loaded by original backend.  We want to do
     * this before restoring GUCs, because the libraries might define custom
     * variables.
     */
    libraryspace = shm_toc_lookup(toc, PARALLEL_KEY_LIBRARY, false) as *mut c_char;
    StartTransactionCommand();
    RestoreLibraryState(libraryspace);
    CommitTransactionCommand();

    /* Crank up a transaction state appropriate to a parallel worker. */
    tstatespace = shm_toc_lookup(toc, PARALLEL_KEY_TRANSACTION_STATE, false) as *mut c_char;
    StartParallelWorkerTransaction(tstatespace);

    /*
     * Restore state that affects catalog access.  Ideally we'd do this even
     * before calling InitPostgres, but that has order-of-initialization
     * problems, and also the relmapper would get confused during the
     * CommitTransactionCommand call above.
     */
    pendingsyncsspace = shm_toc_lookup(toc, PARALLEL_KEY_PENDING_SYNCS, false) as *mut c_char;
    RestorePendingSyncs(pendingsyncsspace);
    relmapperspace = shm_toc_lookup(toc, PARALLEL_KEY_RELMAPPER_STATE, false) as *mut c_char;
    RestoreRelationMap(relmapperspace);
    reindexspace = shm_toc_lookup(toc, PARALLEL_KEY_REINDEX_STATE, false) as *mut c_char;
    RestoreReindexState(reindexspace as *const c_void);
    combocidspace = shm_toc_lookup(toc, PARALLEL_KEY_COMBO_CID, false) as *mut c_char;
    RestoreComboCIDState(combocidspace);

    /* Attach to the per-session DSM segment and contained objects. */
    session_dsm_handle_space = shm_toc_lookup(toc, PARALLEL_KEY_SESSION_DSM, false) as *mut c_char;
    AttachSession(*(session_dsm_handle_space as *mut dsm_handle));

    /*
     * If the transaction isolation level is REPEATABLE READ or SERIALIZABLE,
     * the leader has serialized the transaction snapshot and we must restore
     * it. At lower isolation levels, there is no transaction-lifetime
     * snapshot, but we need TransactionXmin to get set to a value which is
     * less than or equal to the xmin of every snapshot that will be used by
     * this worker. The easiest way to accomplish that is to install the
     * active snapshot as the transaction snapshot. Code running in this
     * parallel worker might take new snapshots via GetTransactionSnapshot()
     * or GetLatestSnapshot(), but it shouldn't have any way of acquiring a
     * snapshot older than the active snapshot.
     */
    asnapspace = shm_toc_lookup(toc, PARALLEL_KEY_ACTIVE_SNAPSHOT, false) as *mut c_char;
    tsnapspace = shm_toc_lookup(toc, PARALLEL_KEY_TRANSACTION_SNAPSHOT, true) as *mut c_char;
    asnapshot = RestoreSnapshot(asnapspace);
    tsnapshot = if !tsnapspace.is_null() {
        RestoreSnapshot(tsnapspace)
    } else {
        asnapshot
    };
    RestoreTransactionSnapshot(tsnapshot, (*fps).parallel_leader_pgproc);
    PushActiveSnapshot(asnapshot);

    /*
     * We've changed which tuples we can see, and must therefore invalidate
     * system caches.
     */
    InvalidateSystemCaches();

    /*
     * Restore GUC values from launching backend.  We can't do this earlier,
     * because GUC check hooks that do catalog lookups need to see the same
     * database state as the leader.  Also, the check hooks for
     * session_authorization and role assume we already set the correct role
     * OIDs.
     */
    gucspace = shm_toc_lookup(toc, PARALLEL_KEY_GUC, false) as *mut c_char;
    RestoreGUCState(gucspace as *mut c_void);

    /*
     * Restore current user ID and security context.  No verification happens
     * here, we just blindly adopt the leader's state.  We can't do this till
     * after restoring GUCs, else we'll get complaints about restoring
     * session_authorization and role.  (In effect, we're assuming that all
     * the restored values are okay to set, even if we are now inside a
     * restricted context.)
     */
    SetUserIdAndSecContext((*fps).current_user_id, (*fps).sec_context);

    /* Restore temp-namespace state to ensure search path matches leader's. */
    SetTempNamespaceState((*fps).temp_namespace_id, (*fps).temp_toast_namespace_id);

    /* Restore uncommitted enums. */
    uncommittedenumsspace =
        shm_toc_lookup(toc, PARALLEL_KEY_UNCOMMITTEDENUMS, false) as *mut c_char;
    RestoreUncommittedEnums(uncommittedenumsspace as *mut c_void);

    /* Restore the ClientConnectionInfo. */
    clientconninfospace = shm_toc_lookup(toc, PARALLEL_KEY_CLIENTCONNINFO, false) as *mut c_char;
    RestoreClientConnectionInfo(clientconninfospace);

    /*
     * Initialize SystemUser now that MyClientConnectionInfo is restored. Also
     * ensure that auth_method is actually valid, aka authn_id is not NULL.
     */
    if !MyClientConnectionInfo.authn_id.is_null() {
        InitializeSystemUser(
            MyClientConnectionInfo.authn_id,
            hba_authname(MyClientConnectionInfo.auth_method),
        );
    }

    /* Attach to the leader's serializable transaction, if SERIALIZABLE. */
    AttachSerializableXact((*fps).serializable_xact_handle);

    /*
     * We've initialized all of our state now; nothing should change
     * hereafter.
     */
    InitializingParallelWorker = false;
    EnterParallelMode();

    /*
     * Time to do the real work: invoke the caller-supplied code.
     */
    entrypt.unwrap_unchecked()(seg, toc);

    /* Must exit parallel mode to pop active snapshot. */
    ExitParallelMode();

    /* Must pop active snapshot so snapmgr.c doesn't complain. */
    PopActiveSnapshot();

    /* Shut down the parallel-worker transaction. */
    EndParallelWorkerTransaction();

    /* Detach from the per-session DSM segment. */
    DetachSession();

    /* Report success. */
    pq_putmessage(PqMsg_Terminate as c_char, null_mut(), 0);
}

/*
 * Update shared memory with the ending location of the last WAL record we
 * wrote, if it's greater than the value already stored there.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ParallelWorkerReportLastRecEnd(last_xlog_end: XLogRecPtr) {
    pg_func!(ParallelWorkerReportLastRecEnd);

    let fps: *mut FixedParallelState = MyFixedParallelState;

    Assert!(!fps.is_null());
    SpinLockAcquire(&raw mut (*fps).mutex);
    if (*fps).last_xlog_end < last_xlog_end {
        (*fps).last_xlog_end = last_xlog_end;
    }
    SpinLockRelease(&raw mut (*fps).mutex);
}

/*
 * Make sure the leader tries to read from our error queue one more time.
 * This guards against the case where we exit uncleanly without sending an
 * ErrorResponse to the leader, for example because some code calls proc_exit
 * directly.
 *
 * Also explicitly detach from dsm segment so that subsystems using
 * on_dsm_detach() have a chance to send stats before the stats subsystem is
 * shut down as part of a before_shmem_exit() hook.
 *
 * One might think this could instead be solved by carefully ordering the
 * attaching to dsm segments, so that the pgstats segments get detached from
 * later than the parallel query one. That turns out to not work because the
 * stats hash might need to grow which can cause new segments to be allocated,
 * which then will be detached from earlier.
 */
#[allow(unused_variables)]
unsafe extern "C" fn ParallelWorkerShutdown(code: c_int, arg: Datum) {
    SendProcSignal(
        ParallelLeaderPid,
        PROCSIG_PARALLEL_MESSAGE,
        ParallelLeaderProcNumber,
    );

    dsm_detach(DatumGetPointer(arg) as *mut dsm_segment);
}

/*
 * Look up (and possibly load) a parallel worker entry point function.
 *
 * For functions contained in the core code, we use library name "postgres"
 * and consult the InternalParallelWorkers array.  External functions are
 * looked up, and loaded if necessary, using load_external_function().
 *
 * The point of this is to pass function names as strings across process
 * boundaries.  We can't pass actual function addresses because of the
 * possibility that the function has been loaded at a different address
 * in a different process.  This is obviously a hazard for functions in
 * loadable libraries, but it can happen even for functions in the core code
 * on platforms using EXEC_BACKEND (e.g., Windows).
 *
 * At some point it might be worthwhile to get rid of InternalParallelWorkers[]
 * in favor of applying load_external_function() for core functions too;
 * but that raises portability issues that are not worth addressing now.
 */
unsafe fn LookupParallelWorkerFunction(
    libraryname: *const c_char,
    funcname: *const c_char,
) -> parallel_worker_main_type {
    pg_func!(LookupParallelWorkerFunction);

    /*
     * If the function is to be loaded from postgres itself, search the
     * InternalParallelWorkers array.
     */
    if strcmp(libraryname, c"postgres".as_ptr()) == 0 {
        let mut i: c_int;

        /* the int i is converted to size_t for the comparison with
         * lengthof() */
        i = 0;
        while (i as usize) < InternalParallelWorkers.len() {
            let w: *const InternalParallelWorker =
                InternalParallelWorkers.as_ptr().offset(i as isize);

            if strcmp((*w).fn_name, funcname) == 0 {
                return (*w).fn_addr;
            }
            i += 1;
        }

        /* We can only reach this by programming error. */
        elog!(ERROR, "internal function \"%s\" not found", funcname);
    }

    /* Otherwise load from external library. */
    /* (parallel_worker_main_type) load_external_function(...): void * to a
     * function pointer, as the C's cast converts it */
    transmute::<*mut c_void, parallel_worker_main_type>(load_external_function(
        libraryname,
        funcname,
        true,
        null_mut(),
    ))
}
