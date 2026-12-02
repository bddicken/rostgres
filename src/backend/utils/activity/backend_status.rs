/* ----------
 * backend_status.rs
 *	  Backend status reporting infrastructure.
 *
 * Copyright (c) 2001-2026, PostgreSQL Global Development Group
 *
 *
 * IDENTIFICATION
 *	  src/backend/utils/activity/backend_status.rs
 *
 * Ported from backend_status.c.
 * ----------
 */

/*
 * Volatile accesses.  The C reaches the shared PgBackendStatus entries
 * through `volatile PgBackendStatus *` (and MyProc through a
 * `volatile PGPROC *`).  Every read or write of a member through such a
 * pointer is a read_volatile or write_volatile here, one per access the C
 * makes, in the C's order.  A pointer member read that way (st_activity_raw,
 * st_appname, ...) is itself volatile, but what it points to is not: the
 * stores and copies through it are plain, as in the C.  memcpy() of a whole
 * entry through unvolatize() is a plain memcpy(), as in the C.
 *
 * The changecount protocol (PGSTAT_BEGIN_WRITE_ACTIVITY and friends) is in
 * the twins of src/pg_sys/include/utils/backend_status.rs, with the
 * barriers and the critical section where the macros have them.
 *
 * TRACE_POSTGRESQL_STATEMENT_STATUS(), like every probe in a build without
 * dtrace, expands to "do {} while (0)" and evaluates none of its arguments;
 * it is kept below as a comment, in place.
 */

use core::ffi::*;
use core::ptr::{null_mut, read_volatile, write_volatile};

use pg_sys::libc::{bsearch, memcpy, memset, strcpy, strlen};
use pg_sys::*;

pg_check_decl!(pgstat_beinit());
pg_check_decl!(pgstat_bestart_initial());
pg_check_decl!(pgstat_bestart_security());
pg_check_decl!(pgstat_bestart_final());
pg_check_decl!(pgstat_clear_backend_activity_snapshot());
pg_check_decl!(pgstat_report_activity(_, _));
pg_check_decl!(pgstat_report_query_id(_, _));
pg_check_decl!(pgstat_report_plan_id(_, _));
pg_check_decl!(pgstat_report_appname(_));
pg_check_decl!(pgstat_report_xact_timestamp(_));
pg_check_decl!(pgstat_get_backend_current_activity(_, _));
pg_check_decl!(pgstat_get_crashed_backend_activity(_, _, _));
pg_check_decl!(pgstat_get_my_query_id());
pg_check_decl!(pgstat_get_my_plan_id());
pg_check_decl!(pgstat_get_beentry_by_proc_number(_));
pg_check_decl!(pgstat_get_local_beentry_by_proc_number(_));
pg_check_decl!(pgstat_get_local_beentry_by_index(_));
pg_check_decl!(pgstat_fetch_stat_numbackends());
pg_check_decl!(pgstat_clip_activity(_));

/* ----------
 * Total number of backends including auxiliary
 *
 * We reserve a slot for each possible PGPROC entry, including aux processes.
 * (But not including PGPROC entries reserved for prepared xacts; they are not
 * real processes.)
 * ----------
 */
/* #define NumBackendStatSlots (MaxBackends + NUM_AUXILIARY_PROCS) */
#[inline(always)]
unsafe fn NumBackendStatSlots() -> c_int {
    MaxBackends + NUM_AUXILIARY_PROCS as c_int
}

/* ----------
 * GUC parameters
 * ----------
 */
#[unsafe(no_mangle)]
pub static mut pgstat_track_activities: bool = false;
#[unsafe(no_mangle)]
pub static mut pgstat_track_activity_query_size: c_int = 1024;

/* exposed so that backend_progress.c can access it */
#[unsafe(no_mangle)]
pub static mut MyBEEntry: *mut PgBackendStatus = null_mut();

/* the exported variables have the types utils/backend_status.h declares */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut bool; 2] = [
            &raw mut pg_sys::pgstat_track_activities,
            &raw mut pgstat_track_activities,
        ];
        let _: [*mut c_int; 2] = [
            &raw mut pg_sys::pgstat_track_activity_query_size,
            &raw mut pgstat_track_activity_query_size,
        ];
        let _: [*mut *mut PgBackendStatus; 2] = [&raw mut pg_sys::MyBEEntry, &raw mut MyBEEntry];
    }
};

static mut BackendStatusArray: *mut PgBackendStatus = null_mut();
static mut BackendAppnameBuffer: *mut c_char = null_mut();
static mut BackendClientHostnameBuffer: *mut c_char = null_mut();
static mut BackendActivityBuffer: *mut c_char = null_mut();
static mut BackendActivityBufferSize: Size = 0;
#[cfg(USE_SSL)]
static mut BackendSslStatusBuffer: *mut PgBackendSSLStatus = null_mut();
#[cfg(ENABLE_GSS)]
static mut BackendGssStatusBuffer: *mut PgBackendGSSStatus = null_mut();

/* Status for backends including auxiliary */
static mut localBackendStatusTable: *mut LocalPgBackendStatus = null_mut();

/* Total number of backends including auxiliary */
static mut localNumBackends: c_int = 0;

/* uninitialized in the C: a tentative definition, so NULL */
static mut backendStatusSnapContext: MemoryContext = null_mut();

#[unsafe(no_mangle)]
pub static BackendStatusShmemCallbacks: ShmemCallbacks = ShmemCallbacks {
    flags: 0,
    request_fn: Some(BackendStatusShmemRequest),
    init_fn: Some(BackendStatusShmemInit),
    attach_fn: Some(BackendStatusShmemAttach),
    opaque_arg: null_mut(),
};

/* BackendStatusShmemCallbacks has the type storage/subsystems.h declares */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*const ShmemCallbacks; 2] = [
            &raw const pg_sys::BackendStatusShmemCallbacks,
            &raw const BackendStatusShmemCallbacks,
        ];
    }
};

/*
 * Register shared memory needs for backend status reporting.
 */
unsafe extern "C" fn BackendStatusShmemRequest(_arg: *mut c_void) {
    ShmemRequestStruct!(
        name: c"Backend Status Array".as_ptr(),
        size: mul_size(size_of::<PgBackendStatus>(), NumBackendStatSlots() as Size) as isize,
        ptr: (&raw mut BackendStatusArray).cast::<*mut c_void>(),
    );

    ShmemRequestStruct!(
        name: c"Backend Application Name Buffer".as_ptr(),
        size: mul_size(NAMEDATALEN as Size, NumBackendStatSlots() as Size) as isize,
        ptr: (&raw mut BackendAppnameBuffer).cast::<*mut c_void>(),
    );

    ShmemRequestStruct!(
        name: c"Backend Client Host Name Buffer".as_ptr(),
        size: mul_size(NAMEDATALEN as Size, NumBackendStatSlots() as Size) as isize,
        ptr: (&raw mut BackendClientHostnameBuffer).cast::<*mut c_void>(),
    );

    BackendActivityBufferSize = mul_size(
        pgstat_track_activity_query_size as Size,
        NumBackendStatSlots() as Size,
    );
    ShmemRequestStruct!(
        name: c"Backend Activity Buffer".as_ptr(),
        size: BackendActivityBufferSize as isize,
        ptr: (&raw mut BackendActivityBuffer).cast::<*mut c_void>(),
    );

    #[cfg(USE_SSL)]
    ShmemRequestStruct!(
        name: c"Backend SSL Status Buffer".as_ptr(),
        size: mul_size(size_of::<PgBackendSSLStatus>(), NumBackendStatSlots() as Size) as isize,
        ptr: (&raw mut BackendSslStatusBuffer).cast::<*mut c_void>(),
    );

    #[cfg(ENABLE_GSS)]
    ShmemRequestStruct!(
        name: c"Backend GSS Status Buffer".as_ptr(),
        size: mul_size(size_of::<PgBackendGSSStatus>(), NumBackendStatSlots() as Size) as isize,
        ptr: (&raw mut BackendGssStatusBuffer).cast::<*mut c_void>(),
    );
}

/*
 * Initialize the shared status array and several string buffers
 * during postmaster startup.
 */
unsafe extern "C" fn BackendStatusShmemInit(_arg: *mut c_void) {
    let mut i: c_int;
    let mut buffer: *mut c_char;

    /* Initialize st_appname pointers. */
    buffer = BackendAppnameBuffer;
    i = 0;
    while i < NumBackendStatSlots() {
        (*BackendStatusArray.offset(i as isize)).st_appname = buffer;
        buffer = buffer.offset(NAMEDATALEN as isize);
        i += 1;
    }

    /* Initialize st_clienthostname pointers. */
    buffer = BackendClientHostnameBuffer;
    i = 0;
    while i < NumBackendStatSlots() {
        (*BackendStatusArray.offset(i as isize)).st_clienthostname = buffer;
        buffer = buffer.offset(NAMEDATALEN as isize);
        i += 1;
    }

    /* Initialize st_activity pointers. */
    buffer = BackendActivityBuffer;
    i = 0;
    while i < NumBackendStatSlots() {
        (*BackendStatusArray.offset(i as isize)).st_activity_raw = buffer;
        buffer = buffer.offset(pgstat_track_activity_query_size as isize);
        i += 1;
    }

    #[cfg(USE_SSL)]
    {
        let mut ptr: *mut PgBackendSSLStatus;

        /* Initialize st_sslstatus pointers. */
        ptr = BackendSslStatusBuffer;
        i = 0;
        while i < NumBackendStatSlots() {
            (*BackendStatusArray.offset(i as isize)).st_sslstatus = ptr;
            ptr = ptr.add(1);
            i += 1;
        }
    }

    #[cfg(ENABLE_GSS)]
    {
        let mut ptr: *mut PgBackendGSSStatus;

        /* Initialize st_gssstatus pointers. */
        ptr = BackendGssStatusBuffer;
        i = 0;
        while i < NumBackendStatSlots() {
            (*BackendStatusArray.offset(i as isize)).st_gssstatus = ptr;
            ptr = ptr.add(1);
            i += 1;
        }
    }
}

unsafe extern "C" fn BackendStatusShmemAttach(_arg: *mut c_void) {
    BackendActivityBufferSize = mul_size(
        pgstat_track_activity_query_size as Size,
        NumBackendStatSlots() as Size,
    );
}

/*
 * Initialize pgstats backend activity state, and set up our on-proc-exit
 * hook.  Called from InitPostgres and AuxiliaryProcessMain.  MyProcNumber must
 * be set, but we must not have started any transaction yet (since the exit
 * hook must run after the last transaction exit).
 *
 * NOTE: MyDatabaseId isn't set yet; so the shutdown hook has to be careful.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_beinit() {
    /* Initialize MyBEEntry */
    Assert!(MyProcNumber != INVALID_PROC_NUMBER);
    Assert!(MyProcNumber >= 0 && MyProcNumber < NumBackendStatSlots());
    MyBEEntry = BackendStatusArray.offset(MyProcNumber as isize);

    /* Set up a process-exit hook to clean up */
    on_shmem_exit(Some(pgstat_beshutdown_hook), 0 as Datum);
}

/* ----------
 * pgstat_bestart_initial() -
 *
 * Initialize this backend's entry in the PgBackendStatus array.  Called
 * from InitPostgres and AuxiliaryProcessMain.
 *
 * Clears out a new pgstat entry, initializing it to suitable defaults and
 * reporting STATE_STARTING.  Backends should continue filling in any
 * transport security details as needed with pgstat_bestart_security(), and
 * must finally exit STATE_STARTING by calling pgstat_bestart_final().
 * ----------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_bestart_initial() {
    let vbeentry: *mut PgBackendStatus = MyBEEntry; /* volatile */
    let mut lbeentry: PgBackendStatus = core::mem::zeroed(); /* uninitialized in the C */

    /* pgstats state must be initialized from pgstat_beinit() */
    Assert!(!vbeentry.is_null());

    /*
     * To minimize the time spent modifying the PgBackendStatus entry, and
     * avoid risk of errors inside the critical section, we first copy the
     * shared-memory struct to a local variable, then modify the data in the
     * local variable, then copy the local variable back to shared memory.
     * Only the last step has to be inside the critical section.
     *
     * Most of the data we copy from shared memory is just going to be
     * overwritten, but the struct's not so large that it's worth the
     * maintenance hassle to copy only the needful fields.
     */
    memcpy(
        (&raw mut lbeentry).cast::<c_void>(),
        /* unvolatize(PgBackendStatus *, vbeentry) */
        vbeentry.cast::<c_void>(),
        size_of::<PgBackendStatus>(),
    );

    /*
     * Now fill in all the fields of lbeentry, except for strings that are
     * out-of-line data.  Those have to be handled separately, below.
     */
    lbeentry.st_procpid = MyProcPid;
    lbeentry.st_backendType = MyBackendType;
    lbeentry.st_proc_start_timestamp = MyStartTimestamp;
    lbeentry.st_activity_start_timestamp = 0;
    lbeentry.st_state_start_timestamp = 0;
    lbeentry.st_xact_start_timestamp = 0;
    lbeentry.st_databaseid = InvalidOid;
    lbeentry.st_userid = InvalidOid;

    /*
     * We may not have a MyProcPort (eg, if this is the autovacuum process).
     * If so, use all-zeroes client address, which is dealt with specially in
     * pg_stat_get_backend_client_addr and pg_stat_get_backend_client_port.
     */
    if !MyProcPort.is_null() {
        memcpy(
            (&raw mut lbeentry.st_clientaddr).cast::<c_void>(),
            (&raw const (*MyProcPort).raddr).cast::<c_void>(),
            size_of::<SockAddr>(),
        );
    } else {
        MemSet(&raw mut lbeentry.st_clientaddr, 0, size_of::<SockAddr>());
    }

    lbeentry.st_ssl = false;
    lbeentry.st_gss = false;

    lbeentry.st_state = STATE_STARTING;
    lbeentry.st_progress_command = PROGRESS_COMMAND_INVALID;
    lbeentry.st_progress_command_target = InvalidOid;
    lbeentry.st_query_id = 0;
    lbeentry.st_plan_id = 0;

    /*
     * we don't zero st_progress_param here to save cycles; nobody should
     * examine it until st_progress_command has been set to something other
     * than PROGRESS_COMMAND_INVALID
     */

    /*
     * We're ready to enter the critical section that fills the shared-memory
     * status entry.  We follow the protocol of bumping st_changecount before
     * and after; and make sure it's even afterwards.  We use a volatile
     * pointer here to ensure the compiler doesn't try to get cute.
     */
    PGSTAT_BEGIN_WRITE_ACTIVITY(vbeentry);

    /* make sure we'll memcpy the same st_changecount back */
    lbeentry.st_changecount = read_volatile(&raw const (*vbeentry).st_changecount);

    memcpy(
        /* unvolatize(PgBackendStatus *, vbeentry) */
        vbeentry.cast::<c_void>(),
        (&raw const lbeentry).cast::<c_void>(),
        size_of::<PgBackendStatus>(),
    );

    /*
     * We can write the out-of-line strings and structs using the pointers
     * that are in lbeentry; this saves some de-volatilizing messiness.
     */
    *lbeentry.st_appname.offset(0) = b'\0' as c_char;
    if !MyProcPort.is_null() && !(*MyProcPort).remote_hostname.is_null() {
        strlcpy(
            lbeentry.st_clienthostname,
            (*MyProcPort).remote_hostname,
            NAMEDATALEN as _,
        );
    } else {
        *lbeentry.st_clienthostname.offset(0) = b'\0' as c_char;
    }
    *lbeentry.st_activity_raw.offset(0) = b'\0' as c_char;
    /* Also make sure the last byte in each string area is always 0 */
    *lbeentry.st_appname.offset((NAMEDATALEN - 1) as isize) = b'\0' as c_char;
    *lbeentry
        .st_clienthostname
        .offset((NAMEDATALEN - 1) as isize) = b'\0' as c_char;
    *lbeentry
        .st_activity_raw
        .offset((pgstat_track_activity_query_size - 1) as isize) = b'\0' as c_char;

    /* These structs can just start from zeroes each time */
    #[cfg(USE_SSL)]
    memset(
        lbeentry.st_sslstatus.cast::<c_void>(),
        0,
        size_of::<PgBackendSSLStatus>(),
    );
    #[cfg(ENABLE_GSS)]
    memset(
        lbeentry.st_gssstatus.cast::<c_void>(),
        0,
        size_of::<PgBackendGSSStatus>(),
    );

    PGSTAT_END_WRITE_ACTIVITY(vbeentry);
}

/* ----------
 * pgstat_bestart_security() -
 *
 * Fill in SSL and GSS information for the pgstat entry.  This is the second
 * optional step taken when filling a backend's entry, not required for
 * auxiliary processes.
 *
 * This should only be called from backends with a MyProcPort.
 * ----------
 */
#[unsafe(no_mangle)]
/* ssl and gss are assigned only under USE_SSL and ENABLE_GSS */
#[allow(unused_mut)]
pub unsafe extern "C" fn pgstat_bestart_security() {
    let beentry: *mut PgBackendStatus = MyBEEntry; /* volatile */
    let mut ssl: bool = false;
    let mut gss: bool = false;
    #[cfg(USE_SSL)]
    let mut lsslstatus: PgBackendSSLStatus = core::mem::zeroed(); /* uninitialized in the C */
    #[cfg(USE_SSL)]
    let st_sslstatus: *mut PgBackendSSLStatus;
    #[cfg(ENABLE_GSS)]
    let mut lgssstatus: PgBackendGSSStatus = core::mem::zeroed(); /* uninitialized in the C */
    #[cfg(ENABLE_GSS)]
    let st_gssstatus: *mut PgBackendGSSStatus;

    /* pgstats state must be initialized from pgstat_beinit() */
    Assert!(!beentry.is_null());
    Assert!(!MyProcPort.is_null()); /* otherwise there's no point */

    #[cfg(USE_SSL)]
    {
        st_sslstatus = read_volatile(&raw const (*beentry).st_sslstatus);
        memset(
            (&raw mut lsslstatus).cast::<c_void>(),
            0,
            size_of::<PgBackendSSLStatus>(),
        );

        if (*MyProcPort).ssl_in_use {
            ssl = true;
            lsslstatus.ssl_bits = be_tls_get_cipher_bits(MyProcPort);
            strlcpy(
                lsslstatus.ssl_version.as_mut_ptr(),
                be_tls_get_version(MyProcPort),
                NAMEDATALEN as _,
            );
            strlcpy(
                lsslstatus.ssl_cipher.as_mut_ptr(),
                be_tls_get_cipher(MyProcPort),
                NAMEDATALEN as _,
            );
            be_tls_get_peer_subject_name(
                MyProcPort,
                lsslstatus.ssl_client_dn.as_mut_ptr(),
                NAMEDATALEN as _,
            );
            be_tls_get_peer_serial(
                MyProcPort,
                lsslstatus.ssl_client_serial.as_mut_ptr(),
                NAMEDATALEN as _,
            );
            be_tls_get_peer_issuer_name(
                MyProcPort,
                lsslstatus.ssl_issuer_dn.as_mut_ptr(),
                NAMEDATALEN as _,
            );
        }
    }

    #[cfg(ENABLE_GSS)]
    {
        st_gssstatus = read_volatile(&raw const (*beentry).st_gssstatus);
        memset(
            (&raw mut lgssstatus).cast::<c_void>(),
            0,
            size_of::<PgBackendGSSStatus>(),
        );

        if !(*MyProcPort).gss.is_null() {
            let princ: *const c_char = be_gssapi_get_princ(MyProcPort);

            gss = true;
            lgssstatus.gss_auth = be_gssapi_get_auth(MyProcPort);
            lgssstatus.gss_enc = be_gssapi_get_enc(MyProcPort);
            lgssstatus.gss_delegation = be_gssapi_get_delegation(MyProcPort);
            if !princ.is_null() {
                strlcpy(lgssstatus.gss_princ.as_mut_ptr(), princ, NAMEDATALEN as _);
            }
        }
    }

    /*
     * Update my status entry, following the protocol of bumping
     * st_changecount before and after.  We use a volatile pointer here to
     * ensure the compiler doesn't try to get cute.
     */
    PGSTAT_BEGIN_WRITE_ACTIVITY(beentry);

    write_volatile(&raw mut (*beentry).st_ssl, ssl);
    write_volatile(&raw mut (*beentry).st_gss, gss);

    #[cfg(USE_SSL)]
    memcpy(
        st_sslstatus.cast::<c_void>(),
        (&raw const lsslstatus).cast::<c_void>(),
        size_of::<PgBackendSSLStatus>(),
    );
    #[cfg(ENABLE_GSS)]
    memcpy(
        st_gssstatus.cast::<c_void>(),
        (&raw const lgssstatus).cast::<c_void>(),
        size_of::<PgBackendGSSStatus>(),
    );

    PGSTAT_END_WRITE_ACTIVITY(beentry);
}

/* ----------
 * pgstat_bestart_final() -
 *
 * Finalizes the state of this backend's entry by filling in the user and
 * database IDs, clearing STATE_STARTING, and reporting the application_name.
 *
 * We must be inside a transaction if this is not an auxiliary process, as
 * we may need to do encoding conversion.
 * ----------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_bestart_final() {
    let beentry: *mut PgBackendStatus = MyBEEntry; /* volatile */
    let userid: Oid;

    /* pgstats state must be initialized from pgstat_beinit() */
    Assert!(!beentry.is_null());

    /* We have userid for client-backends, wal-sender and bgworker processes */
    if MyBackendType == B_BACKEND || MyBackendType == B_WAL_SENDER || MyBackendType == B_BG_WORKER {
        userid = GetSessionUserId();
    } else {
        userid = InvalidOid;
    }

    /*
     * Update my status entry, following the protocol of bumping
     * st_changecount before and after.  We use a volatile pointer here to
     * ensure the compiler doesn't try to get cute.
     */
    PGSTAT_BEGIN_WRITE_ACTIVITY(beentry);

    write_volatile(&raw mut (*beentry).st_databaseid, MyDatabaseId);
    write_volatile(&raw mut (*beentry).st_userid, userid);
    write_volatile(&raw mut (*beentry).st_state, STATE_UNDEFINED);

    PGSTAT_END_WRITE_ACTIVITY(beentry);

    /* Create the backend statistics entry */
    if pgstat_tracks_backend_bktype(MyBackendType) {
        pgstat_create_backend(MyProcNumber);
    }

    /* Update app name to current GUC setting */
    if !application_name.is_null() {
        pgstat_report_appname(application_name);
    }
}

/*
 * Clear out our entry in the PgBackendStatus array.
 */
unsafe extern "C" fn pgstat_beshutdown_hook(_code: c_int, _arg: Datum) {
    let beentry: *mut PgBackendStatus = MyBEEntry; /* volatile */

    /*
     * Clear my status entry, following the protocol of bumping st_changecount
     * before and after.  We use a volatile pointer here to ensure the
     * compiler doesn't try to get cute.
     */
    PGSTAT_BEGIN_WRITE_ACTIVITY(beentry);

    write_volatile(&raw mut (*beentry).st_procpid, 0); /* mark invalid */

    PGSTAT_END_WRITE_ACTIVITY(beentry);

    /* so that functions can check if backend_status.c is up via MyBEEntry */
    MyBEEntry = null_mut();
}

/*
 * Discard any data collected in the current transaction.  Any subsequent
 * request will cause new snapshots to be read.
 *
 * This is also invoked during transaction commit or abort to discard the
 * no-longer-wanted snapshot.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_clear_backend_activity_snapshot() {
    /* Release memory, if any was allocated */
    if !backendStatusSnapContext.is_null() {
        MemoryContextDelete(backendStatusSnapContext);
        backendStatusSnapContext = null_mut();
    }

    /* Reset variables */
    localBackendStatusTable = null_mut();
    localNumBackends = 0;
}

unsafe fn pgstat_setup_backend_status_context() {
    if backendStatusSnapContext.is_null() {
        backendStatusSnapContext = AllocSetContextCreate(
            TopMemoryContext,
            c"Backend Status Snapshot",
            /* ALLOCSET_SMALL_SIZES */
            ALLOCSET_SMALL_MINSIZE as Size,
            ALLOCSET_SMALL_INITSIZE as Size,
            ALLOCSET_SMALL_MAXSIZE as Size,
        );
    }
}

/* ----------
 * pgstat_report_activity() -
 *
 *	Called from tcop/postgres.c to report what the backend is actually doing
 *	(but note cmd_str can be NULL for certain cases).
 *
 * All updates of the status entry follow the protocol of bumping
 * st_changecount before and after.  We use a volatile pointer here to
 * ensure the compiler doesn't try to get cute.
 * ----------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_report_activity(state: BackendState, cmd_str: *const c_char) {
    let beentry: *mut PgBackendStatus = MyBEEntry; /* volatile */
    let start_timestamp: TimestampTz;
    let current_timestamp: TimestampTz;
    let mut len: c_int = 0;

    /* TRACE_POSTGRESQL_STATEMENT_STATUS(cmd_str); */

    if beentry.is_null() {
        return;
    }

    if !pgstat_track_activities {
        if read_volatile(&raw const (*beentry).st_state) != STATE_DISABLED {
            let proc_: *mut PGPROC = MyProc; /* volatile */

            /*
             * track_activities is disabled, but we last reported a
             * non-disabled state.  As our final update, change the state and
             * clear fields we will not be updating anymore.
             */
            PGSTAT_BEGIN_WRITE_ACTIVITY(beentry);
            write_volatile(&raw mut (*beentry).st_state, STATE_DISABLED);
            write_volatile(&raw mut (*beentry).st_state_start_timestamp, 0);
            *read_volatile(&raw const (*beentry).st_activity_raw).offset(0) = b'\0' as c_char;
            write_volatile(&raw mut (*beentry).st_activity_start_timestamp, 0);
            /* st_xact_start_timestamp and wait_event_info are also disabled */
            write_volatile(&raw mut (*beentry).st_xact_start_timestamp, 0);
            write_volatile(&raw mut (*beentry).st_query_id, 0);
            write_volatile(&raw mut (*beentry).st_plan_id, 0);
            write_volatile(&raw mut (*proc_).wait_event_info, 0);
            PGSTAT_END_WRITE_ACTIVITY(beentry);
        }
        return;
    }

    /*
     * To minimize the time spent modifying the entry, and avoid risk of
     * errors inside the critical section, fetch all the needed data first.
     */
    start_timestamp = GetCurrentStatementStartTimestamp();
    if !cmd_str.is_null() {
        /*
         * Compute length of to-be-stored string unaware of multi-byte
         * characters. For speed reasons that'll get corrected on read, rather
         * than computed every write.
         */
        /* Min(size_t, int): the int is converted to size_t */
        len = Min(
            strlen(cmd_str),
            (pgstat_track_activity_query_size - 1) as usize,
        ) as c_int;
    }
    current_timestamp = GetCurrentTimestamp();

    /*
     * If the state has changed from "active" or "idle in transaction",
     * calculate the duration.
     */
    if (read_volatile(&raw const (*beentry).st_state) == STATE_RUNNING
        || read_volatile(&raw const (*beentry).st_state) == STATE_FASTPATH
        || read_volatile(&raw const (*beentry).st_state) == STATE_IDLEINTRANSACTION
        || read_volatile(&raw const (*beentry).st_state) == STATE_IDLEINTRANSACTION_ABORTED)
        && state != read_volatile(&raw const (*beentry).st_state)
    {
        let mut secs: c_long = 0;
        let mut usecs: c_int = 0;

        TimestampDifference(
            read_volatile(&raw const (*beentry).st_state_start_timestamp),
            current_timestamp,
            &raw mut secs,
            &raw mut usecs,
        );

        if read_volatile(&raw const (*beentry).st_state) == STATE_RUNNING
            || read_volatile(&raw const (*beentry).st_state) == STATE_FASTPATH
        {
            pgstat_count_conn_active_time(
                (secs as PgStat_Counter)
                    .wrapping_mul(1000000)
                    .wrapping_add(usecs as PgStat_Counter),
            );
        } else {
            pgstat_count_conn_txn_idle_time(
                (secs as PgStat_Counter)
                    .wrapping_mul(1000000)
                    .wrapping_add(usecs as PgStat_Counter),
            );
        }
    }

    /*
     * Now update the status entry
     */
    PGSTAT_BEGIN_WRITE_ACTIVITY(beentry);

    write_volatile(&raw mut (*beentry).st_state, state);
    write_volatile(
        &raw mut (*beentry).st_state_start_timestamp,
        current_timestamp,
    );

    /*
     * If a new query is started, we reset the query identifier as it'll only
     * be known after parse analysis, to avoid reporting last query's
     * identifier.
     */
    if state == STATE_RUNNING {
        write_volatile(&raw mut (*beentry).st_query_id, 0);
        write_volatile(&raw mut (*beentry).st_plan_id, 0);
    }

    if !cmd_str.is_null() {
        memcpy(
            read_volatile(&raw const (*beentry).st_activity_raw).cast::<c_void>(),
            cmd_str.cast::<c_void>(),
            len as usize,
        );
        *read_volatile(&raw const (*beentry).st_activity_raw).offset(len as isize) =
            b'\0' as c_char;
        write_volatile(
            &raw mut (*beentry).st_activity_start_timestamp,
            start_timestamp,
        );
    }

    PGSTAT_END_WRITE_ACTIVITY(beentry);
}

/* --------
 * pgstat_report_query_id() -
 *
 * Called to update top-level query identifier.
 * --------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_report_query_id(query_id: int64, force: bool) {
    let beentry: *mut PgBackendStatus = MyBEEntry; /* volatile */

    /*
     * if track_activities is disabled, st_query_id should already have been
     * reset
     */
    if beentry.is_null() || !pgstat_track_activities {
        return;
    }

    /*
     * We only report the top-level query identifiers.  The stored query_id is
     * reset when a backend calls pgstat_report_activity(STATE_RUNNING), or
     * with an explicit call to this function using the force flag.  If the
     * saved query identifier is not zero it means that it's not a top-level
     * command, so ignore the one provided unless it's an explicit call to
     * reset the identifier.
     */
    if read_volatile(&raw const (*beentry).st_query_id) != 0 && !force {
        return;
    }

    /*
     * Update my status entry, following the protocol of bumping
     * st_changecount before and after.  We use a volatile pointer here to
     * ensure the compiler doesn't try to get cute.
     */
    PGSTAT_BEGIN_WRITE_ACTIVITY(beentry);
    write_volatile(&raw mut (*beentry).st_query_id, query_id);
    PGSTAT_END_WRITE_ACTIVITY(beentry);
}

/* --------
 * pgstat_report_plan_id() -
 *
 * Called to update top-level plan identifier.
 * --------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_report_plan_id(plan_id: int64, force: bool) {
    let beentry: *mut PgBackendStatus = MyBEEntry; /* volatile */

    /*
     * if track_activities is disabled, st_plan_id should already have been
     * reset
     */
    if beentry.is_null() || !pgstat_track_activities {
        return;
    }

    /*
     * We only report the top-level plan identifiers.  The stored plan_id is
     * reset when a backend calls pgstat_report_activity(STATE_RUNNING), or
     * with an explicit call to this function using the force flag.  If the
     * saved plan identifier is not zero it means that it's not a top-level
     * command, so ignore the one provided unless it's an explicit call to
     * reset the identifier.
     */
    if read_volatile(&raw const (*beentry).st_plan_id) != 0 && !force {
        return;
    }

    /*
     * Update my status entry, following the protocol of bumping
     * st_changecount before and after.  We use a volatile pointer here to
     * ensure the compiler doesn't try to get cute.
     */
    PGSTAT_BEGIN_WRITE_ACTIVITY(beentry);
    write_volatile(&raw mut (*beentry).st_plan_id, plan_id);
    PGSTAT_END_WRITE_ACTIVITY(beentry);
}

/* ----------
 * pgstat_report_appname() -
 *
 *	Called to update our application name.
 * ----------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_report_appname(appname: *const c_char) {
    let beentry: *mut PgBackendStatus = MyBEEntry; /* volatile */
    let len: c_int;

    if beentry.is_null() {
        return;
    }

    /* This should be unnecessary if GUC did its job, but be safe */
    len = pg_mbcliplen(appname, strlen(appname) as c_int, NAMEDATALEN as c_int - 1);

    /*
     * Update my status entry, following the protocol of bumping
     * st_changecount before and after.  We use a volatile pointer here to
     * ensure the compiler doesn't try to get cute.
     */
    PGSTAT_BEGIN_WRITE_ACTIVITY(beentry);

    memcpy(
        read_volatile(&raw const (*beentry).st_appname).cast::<c_void>(),
        appname.cast::<c_void>(),
        len as usize,
    );
    *read_volatile(&raw const (*beentry).st_appname).offset(len as isize) = b'\0' as c_char;

    PGSTAT_END_WRITE_ACTIVITY(beentry);
}

/*
 * Report current transaction start timestamp as the specified value.
 * Zero means there is no active transaction.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_report_xact_timestamp(tstamp: TimestampTz) {
    let beentry: *mut PgBackendStatus = MyBEEntry; /* volatile */

    if !pgstat_track_activities || beentry.is_null() {
        return;
    }

    /*
     * Update my status entry, following the protocol of bumping
     * st_changecount before and after.  We use a volatile pointer here to
     * ensure the compiler doesn't try to get cute.
     */
    PGSTAT_BEGIN_WRITE_ACTIVITY(beentry);

    write_volatile(&raw mut (*beentry).st_xact_start_timestamp, tstamp);

    PGSTAT_END_WRITE_ACTIVITY(beentry);
}

/* ----------
 * pgstat_read_current_status() -
 *
 *	Copy the current contents of the PgBackendStatus array to local memory,
 *	if not already done in this transaction.
 * ----------
 */
unsafe fn pgstat_read_current_status() {
    let mut beentry: *mut PgBackendStatus; /* volatile */
    let localtable: *mut LocalPgBackendStatus;
    let mut localentry: *mut LocalPgBackendStatus;
    let mut localappname: *mut c_char;
    let mut localclienthostname: *mut c_char;
    let mut localactivity: *mut c_char;
    #[cfg(USE_SSL)]
    let mut localsslstatus: *mut PgBackendSSLStatus;
    #[cfg(ENABLE_GSS)]
    let mut localgssstatus: *mut PgBackendGSSStatus;
    let mut procNumber: ProcNumber;

    if !localBackendStatusTable.is_null() {
        return; /* already done */
    }

    pgstat_setup_backend_status_context();

    /*
     * Allocate storage for local copy of state data.  We can presume that
     * none of these requests overflow size_t, because we already calculated
     * the same values using mul_size during shmem setup.  However, with
     * probably-silly values of pgstat_track_activity_query_size and
     * max_connections, the localactivity buffer could exceed 1GB, so use
     * "huge" allocation for that one.
     */
    localtable = MemoryContextAlloc(
        backendStatusSnapContext,
        size_of::<LocalPgBackendStatus>().wrapping_mul(NumBackendStatSlots() as Size),
    )
    .cast::<LocalPgBackendStatus>();
    localappname = MemoryContextAlloc(
        backendStatusSnapContext,
        (NAMEDATALEN as c_int).wrapping_mul(NumBackendStatSlots()) as Size,
    )
    .cast::<c_char>();
    localclienthostname = MemoryContextAlloc(
        backendStatusSnapContext,
        (NAMEDATALEN as c_int).wrapping_mul(NumBackendStatSlots()) as Size,
    )
    .cast::<c_char>();
    localactivity = MemoryContextAllocHuge(
        backendStatusSnapContext,
        (pgstat_track_activity_query_size as Size).wrapping_mul(NumBackendStatSlots() as Size),
    )
    .cast::<c_char>();
    #[cfg(USE_SSL)]
    {
        localsslstatus = MemoryContextAlloc(
            backendStatusSnapContext,
            size_of::<PgBackendSSLStatus>().wrapping_mul(NumBackendStatSlots() as Size),
        )
        .cast::<PgBackendSSLStatus>();
    }
    #[cfg(ENABLE_GSS)]
    {
        localgssstatus = MemoryContextAlloc(
            backendStatusSnapContext,
            size_of::<PgBackendGSSStatus>().wrapping_mul(NumBackendStatSlots() as Size),
        )
        .cast::<PgBackendGSSStatus>();
    }

    localNumBackends = 0;

    beentry = BackendStatusArray;
    localentry = localtable;
    procNumber = 0;
    while procNumber < NumBackendStatSlots() {
        /*
         * Follow the protocol of retrying if st_changecount changes while we
         * copy the entry, or if it's odd.  (The check for odd is needed to
         * cover the case where we are able to completely copy the entry while
         * the source backend is between increment steps.)	We use a volatile
         * pointer here to ensure the compiler doesn't try to get cute.
         */
        loop {
            let mut before_changecount: c_int = 0;
            let mut after_changecount: c_int = 0;

            pgstat_begin_read_activity(beentry, &raw mut before_changecount);

            (*localentry).backendStatus.st_procpid =
                read_volatile(&raw const (*beentry).st_procpid);
            /* Skip all the data-copying work if entry is not in use */
            if (*localentry).backendStatus.st_procpid > 0 {
                memcpy(
                    (&raw mut (*localentry).backendStatus).cast::<c_void>(),
                    /* unvolatize(PgBackendStatus *, beentry) */
                    beentry.cast::<c_void>(),
                    size_of::<PgBackendStatus>(),
                );

                /*
                 * For each PgBackendStatus field that is a pointer, copy the
                 * pointed-to data, then adjust the local copy of the pointer
                 * field to point at the local copy of the data.
                 *
                 * strcpy is safe even if the string is modified concurrently,
                 * because there's always a \0 at the end of the buffer.
                 */
                strcpy(
                    localappname,
                    read_volatile(&raw const (*beentry).st_appname).cast_const(),
                );
                (*localentry).backendStatus.st_appname = localappname;
                strcpy(
                    localclienthostname,
                    read_volatile(&raw const (*beentry).st_clienthostname).cast_const(),
                );
                (*localentry).backendStatus.st_clienthostname = localclienthostname;
                strcpy(
                    localactivity,
                    read_volatile(&raw const (*beentry).st_activity_raw).cast_const(),
                );
                (*localentry).backendStatus.st_activity_raw = localactivity;
                #[cfg(USE_SSL)]
                if read_volatile(&raw const (*beentry).st_ssl) {
                    memcpy(
                        localsslstatus.cast::<c_void>(),
                        read_volatile(&raw const (*beentry).st_sslstatus).cast::<c_void>(),
                        size_of::<PgBackendSSLStatus>(),
                    );
                    (*localentry).backendStatus.st_sslstatus = localsslstatus;
                }
                #[cfg(ENABLE_GSS)]
                if read_volatile(&raw const (*beentry).st_gss) {
                    memcpy(
                        localgssstatus.cast::<c_void>(),
                        read_volatile(&raw const (*beentry).st_gssstatus).cast::<c_void>(),
                        size_of::<PgBackendGSSStatus>(),
                    );
                    (*localentry).backendStatus.st_gssstatus = localgssstatus;
                }
            }

            pgstat_end_read_activity(beentry, &raw mut after_changecount);

            if pgstat_read_activity_complete(before_changecount, after_changecount) {
                break;
            }

            /* Make sure we can break out of loop if stuck... */
            CHECK_FOR_INTERRUPTS();
        }

        /* Only valid entries get included into the local array */
        if (*localentry).backendStatus.st_procpid > 0 {
            /*
             * The BackendStatusArray index is exactly the ProcNumber of the
             * source backend.  Note that this means localBackendStatusTable
             * is in order by proc_number. pgstat_get_beentry_by_proc_number()
             * depends on that.
             */
            (*localentry).proc_number = procNumber;
            ProcNumberGetTransactionIds(
                procNumber,
                &raw mut (*localentry).backend_xid,
                &raw mut (*localentry).backend_xmin,
                &raw mut (*localentry).backend_subxact_count,
                &raw mut (*localentry).backend_subxact_overflowed,
            );

            localentry = localentry.add(1);
            localappname = localappname.offset(NAMEDATALEN as isize);
            localclienthostname = localclienthostname.offset(NAMEDATALEN as isize);
            localactivity = localactivity.offset(pgstat_track_activity_query_size as isize);
            #[cfg(USE_SSL)]
            {
                localsslstatus = localsslstatus.add(1);
            }
            #[cfg(ENABLE_GSS)]
            {
                localgssstatus = localgssstatus.add(1);
            }
            localNumBackends += 1;
        }

        beentry = beentry.add(1);
        procNumber += 1;
    }

    /* Set the pointer only after completion of a valid table */
    localBackendStatusTable = localtable;
}

/* ----------
 * pgstat_get_backend_current_activity() -
 *
 *	Return a string representing the current activity of the backend with
 *	the specified PID.  This looks directly at the BackendStatusArray,
 *	and so will provide current information regardless of the age of our
 *	transaction's snapshot of the status array.
 *
 *	It is the caller's responsibility to invoke this only for backends whose
 *	state is expected to remain stable while the result is in use.  The
 *	only current use is in deadlock reporting, where we can expect that
 *	the target backend is blocked on a lock.  (There are corner cases
 *	where the target's wait could get aborted while we are looking at it,
 *	but the very worst consequence is to return a pointer to a string
 *	that's been changed, so we won't worry too much.)
 *
 *	Note: return strings for special cases match pg_stat_get_backend_activity.
 * ----------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_get_backend_current_activity(
    pid: c_int,
    checkUser: bool,
) -> *const c_char {
    let mut beentry: *mut PgBackendStatus;
    let mut i: c_int;

    beentry = BackendStatusArray;
    i = 1;
    while i <= MaxBackends {
        /*
         * Although we expect the target backend's entry to be stable, that
         * doesn't imply that anyone else's is.  To avoid identifying the
         * wrong backend, while we check for a match to the desired PID we
         * must follow the protocol of retrying if st_changecount changes
         * while we examine the entry, or if it's odd.  (This might be
         * unnecessary, since fetching or storing an int is almost certainly
         * atomic, but let's play it safe.)  We use a volatile pointer here to
         * ensure the compiler doesn't try to get cute.
         */
        let vbeentry: *mut PgBackendStatus = beentry; /* volatile */
        let mut found: bool;

        loop {
            let mut before_changecount: c_int = 0;
            let mut after_changecount: c_int = 0;

            pgstat_begin_read_activity(vbeentry, &raw mut before_changecount);

            found = read_volatile(&raw const (*vbeentry).st_procpid) == pid;

            pgstat_end_read_activity(vbeentry, &raw mut after_changecount);

            if pgstat_read_activity_complete(before_changecount, after_changecount) {
                break;
            }

            /* Make sure we can break out of loop if stuck... */
            CHECK_FOR_INTERRUPTS();
        }

        if found {
            /* Now it is safe to use the non-volatile pointer */
            if checkUser && !superuser() && (*beentry).st_userid != GetUserId() {
                return c"<insufficient privilege>".as_ptr();
            } else if *(*beentry).st_activity_raw == b'\0' as c_char {
                return c"<command string not enabled>".as_ptr();
            } else {
                /* this'll leak a bit of memory, but that seems acceptable */
                return pgstat_clip_activity((*beentry).st_activity_raw);
            }
        }

        beentry = beentry.add(1);
        i += 1;
    }

    /* If we get here, caller is in error ... */
    c"<backend information not available>".as_ptr()
}

/* ----------
 * pgstat_get_crashed_backend_activity() -
 *
 *	Return a string representing the current activity of the backend with
 *	the specified PID.  Like the function above, but reads shared memory with
 *	the expectation that it may be corrupt.  On success, copy the string
 *	into the "buffer" argument and return that pointer.  On failure,
 *	return NULL.
 *
 *	This function is only intended to be used by the postmaster to report the
 *	query that crashed a backend.  In particular, no attempt is made to
 *	follow the correct concurrency protocol when accessing the
 *	BackendStatusArray.  But that's OK, in the worst case we'll return a
 *	corrupted message.  We also must take care not to trip on ereport(ERROR).
 * ----------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_get_crashed_backend_activity(
    pid: c_int,
    buffer: *mut c_char,
    buflen: c_int,
) -> *const c_char {
    let mut beentry: *mut PgBackendStatus; /* volatile */
    let mut i: c_int;

    beentry = BackendStatusArray;

    /*
     * We probably shouldn't get here before shared memory has been set up,
     * but be safe.
     */
    if beentry.is_null() || BackendActivityBuffer.is_null() {
        return core::ptr::null();
    }

    i = 1;
    while i <= MaxBackends {
        if read_volatile(&raw const (*beentry).st_procpid) == pid {
            /* Read pointer just once, so it can't change after validation */
            let activity: *const c_char =
                read_volatile(&raw const (*beentry).st_activity_raw).cast_const();
            let activity_last: *const c_char;

            /*
             * We mustn't access activity string before we verify that it
             * falls within the BackendActivityBuffer. To make sure that the
             * entire string including its ending is contained within the
             * buffer, subtract one activity length from the buffer size.
             */
            activity_last = BackendActivityBuffer
                .wrapping_add(BackendActivityBufferSize)
                .wrapping_offset(-(pgstat_track_activity_query_size as isize));

            if activity < BackendActivityBuffer || activity > activity_last {
                return core::ptr::null();
            }

            /* If no string available, no point in a report */
            if *activity.offset(0) == b'\0' as c_char {
                return core::ptr::null();
            }

            /*
             * Copy only ASCII-safe characters so we don't run into encoding
             * problems when reporting the message; and be sure not to run off
             * the end of memory.  As only ASCII characters are reported, it
             * doesn't seem necessary to perform multibyte aware clipping.
             */
            ascii_safe_strlcpy(
                buffer,
                activity,
                Min(buflen, pgstat_track_activity_query_size) as usize,
            );

            return buffer;
        }

        beentry = beentry.add(1);
        i += 1;
    }

    /* PID not found */
    core::ptr::null()
}

/* ----------
 * pgstat_get_my_query_id() -
 *
 * Return current backend's query identifier.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_get_my_query_id() -> int64 {
    if MyBEEntry.is_null() {
        return 0;
    }

    /*
     * There's no need for a lock around pgstat_begin_read_activity /
     * pgstat_end_read_activity here as it's only called from
     * pg_stat_get_activity which is already protected, or from the same
     * backend which means that there won't be concurrent writes.
     */
    (*MyBEEntry).st_query_id
}

/* ----------
 * pgstat_get_my_plan_id() -
 *
 * Return current backend's plan identifier.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_get_my_plan_id() -> int64 {
    if MyBEEntry.is_null() {
        return 0;
    }

    /* No need for a lock, for roughly the same reasons as above. */
    (*MyBEEntry).st_plan_id
}

/* ----------
 * cmp_lbestatus
 *
 *	Comparison function for bsearch() on an array of LocalPgBackendStatus.
 *	The proc_number field is used to compare the arguments.
 * ----------
 */
unsafe extern "C" fn cmp_lbestatus(a: *const c_void, b: *const c_void) -> c_int {
    let lbestatus1: *const LocalPgBackendStatus = a as *const LocalPgBackendStatus;
    let lbestatus2: *const LocalPgBackendStatus = b as *const LocalPgBackendStatus;

    (*lbestatus1)
        .proc_number
        .wrapping_sub((*lbestatus2).proc_number)
}

/* ----------
 * pgstat_get_beentry_by_proc_number() -
 *
 *	Support function for the SQL-callable pgstat* functions. Returns
 *	our local copy of the current-activity entry for one backend,
 *	or NULL if the given beid doesn't identify any known session.
 *
 *	The argument is the ProcNumber of the desired session
 *	(note that this is unlike pgstat_get_local_beentry_by_index()).
 *
 *	NB: caller is responsible for a check if the user is permitted to see
 *	this info (especially the querystring).
 * ----------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_get_beentry_by_proc_number(
    procNumber: ProcNumber,
) -> *mut PgBackendStatus {
    let ret: *mut LocalPgBackendStatus = pgstat_get_local_beentry_by_proc_number(procNumber);

    if !ret.is_null() {
        return &raw mut (*ret).backendStatus;
    }

    null_mut()
}

/* ----------
 * pgstat_get_local_beentry_by_proc_number() -
 *
 *	Like pgstat_get_beentry_by_proc_number() but with locally computed additions
 *	(like xid and xmin values of the backend)
 *
 *	The argument is the ProcNumber of the desired session
 *	(note that this is unlike pgstat_get_local_beentry_by_index()).
 *
 *	NB: caller is responsible for checking if the user is permitted to see this
 *	info (especially the querystring).
 * ----------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_get_local_beentry_by_proc_number(
    procNumber: ProcNumber,
) -> *mut LocalPgBackendStatus {
    let mut key: LocalPgBackendStatus = core::mem::zeroed(); /* uninitialized in the C */

    pgstat_read_current_status();

    /*
     * Since the localBackendStatusTable is in order by proc_number, we can
     * use bsearch() to search it efficiently.
     */
    key.proc_number = procNumber;
    bsearch(
        (&raw const key).cast::<c_void>(),
        localBackendStatusTable.cast::<c_void>(),
        localNumBackends as usize,
        size_of::<LocalPgBackendStatus>(),
        Some(cmp_lbestatus),
    )
    .cast::<LocalPgBackendStatus>()
}

/* ----------
 * pgstat_get_local_beentry_by_index() -
 *
 *	Like pgstat_get_beentry_by_proc_number() but with locally computed
 *	additions (like xid and xmin values of the backend)
 *
 *	The idx argument is a 1-based index in the localBackendStatusTable
 *	(note that this is unlike pgstat_get_beentry_by_proc_number()).
 *	Returns NULL if the argument is out of range (no current caller does that).
 *
 *	NB: caller is responsible for a check if the user is permitted to see
 *	this info (especially the querystring).
 * ----------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_get_local_beentry_by_index(
    idx: c_int,
) -> *mut LocalPgBackendStatus {
    pgstat_read_current_status();

    if idx < 1 || idx > localNumBackends {
        return null_mut();
    }

    localBackendStatusTable.offset((idx - 1) as isize)
}

/* ----------
 * pgstat_fetch_stat_numbackends() -
 *
 *	Support function for the SQL-callable pgstat* functions. Returns
 *	the number of sessions known in the localBackendStatusTable, i.e.
 *	the maximum 1-based index to pass to pgstat_get_local_beentry_by_index().
 * ----------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_fetch_stat_numbackends() -> c_int {
    pgstat_read_current_status();

    localNumBackends
}

/*
 * Convert a potentially unsafely truncated activity string (see
 * PgBackendStatus.st_activity_raw's documentation) into a correctly truncated
 * one.
 *
 * The returned string is allocated in the caller's memory context and may be
 * freed.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgstat_clip_activity(raw_activity: *const c_char) -> *mut c_char {
    let activity: *mut c_char;
    let rawlen: c_int;
    let cliplen: c_int;

    /*
     * Some callers, like pgstat_get_backend_current_activity(), do not
     * guarantee that the buffer isn't concurrently modified. We try to take
     * care that the buffer is always terminated by a NUL byte regardless, but
     * let's still be paranoid about the string's length. In those cases the
     * underlying buffer is guaranteed to be pgstat_track_activity_query_size
     * large.
     */
    activity = pnstrdup(raw_activity, (pgstat_track_activity_query_size - 1) as Size);

    /* now double-guaranteed to be NUL terminated */
    rawlen = strlen(activity) as c_int;

    /*
     * All supported server-encodings make it possible to determine the length
     * of a multi-byte character from its first byte (this is not the case for
     * client encodings, see GB18030). As st_activity is always stored using
     * server encoding, this allows us to perform multi-byte aware truncation,
     * even if the string earlier was truncated in the middle of a multi-byte
     * character.
     */
    cliplen = pg_mbcliplen(activity, rawlen, pgstat_track_activity_query_size - 1);

    *activity.offset(cliplen as isize) = b'\0' as c_char;

    activity
}
