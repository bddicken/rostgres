/*-------------------------------------------------------------------------
 *
 * miscinit.rs
 *	  miscellaneous initialization support stuff
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/utils/init/miscinit.rs
 *
 * Ported from miscinit.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{CStr, c_char, c_int, c_long, c_ulong, c_void};
use core::mem::{MaybeUninit, size_of, size_of_val};
use core::ptr::null_mut;

use pg_sys::libc::{
    EACCES, EEXIST, ENOENT, ENOSPC, ENOTDIR, EPERM, ESRCH, S_ISDIR, atoi, atol, errno, getpid,
    memcpy, sigdelset, sscanf, strchr, strcmp, strlen, strtol,
};
use pg_sys::*;

pg_check_decl!(InitPostmasterChild());
pg_check_decl!(InitStandaloneProcess(_));
pg_check_decl!(SwitchToSharedLatch());
pg_check_decl!(InitProcessLocalLatch());
pg_check_decl!(SwitchBackToLocalLatch());
pg_check_decl!(GetBackendTypeDesc(_));
pg_check_decl!(SetDatabasePath(_));
pg_check_decl!(checkDataDir());
pg_check_decl!(SetDataDir(_));
pg_check_decl!(ChangeToDataDir());
pg_check_decl!(GetUserId());
pg_check_decl!(GetOuterUserId());
pg_check_decl!(GetSessionUserId());
pg_check_decl!(GetSessionUserIsSuperuser());
pg_check_decl!(GetSystemUser());
pg_check_decl!(GetAuthenticatedUserId());
pg_check_decl!(SetAuthenticatedUserId(_));
pg_check_decl!(GetUserIdAndSecContext(_, _));
pg_check_decl!(SetUserIdAndSecContext(_, _));
pg_check_decl!(InLocalUserIdChange());
pg_check_decl!(InSecurityRestrictedOperation());
pg_check_decl!(InNoForceRLSOperation());
pg_check_decl!(GetUserIdAndContext(_, _));
pg_check_decl!(SetUserIdAndContext(_, _));
pg_check_decl!(has_rolreplication(_));
pg_check_decl!(InitializeSessionUserId(_, _, _));
pg_check_decl!(InitializeSessionUserIdStandalone());
pg_check_decl!(InitializeSystemUser(_, _));
pg_check_decl!(system_user(_));
pg_check_decl!(SetSessionAuthorization(_, _));
pg_check_decl!(GetCurrentRoleId());
pg_check_decl!(SetCurrentRoleId(_, _));
pg_check_decl!(GetUserNameFromId(_, _));
pg_check_decl!(EstimateClientConnectionInfoSpace());
pg_check_decl!(SerializeClientConnectionInfo(_, _));
pg_check_decl!(RestoreClientConnectionInfo(_));
pg_check_decl!(CreateDataDirLockFile(_));
pg_check_decl!(CreateSocketLockFile(_, _, _));
pg_check_decl!(TouchSocketLockFiles());
pg_check_decl!(AddToDataDirLockFile(_, _));
pg_check_decl!(RecheckDataDirLockFile());
pg_check_decl!(ValidatePgVersion(_));
pg_check_decl!(process_shared_preload_libraries());
pg_check_decl!(process_session_preload_libraries());
pg_check_decl!(process_shmem_requests());
pg_check_decl!(pg_bindtextdomain(_));

/* #define DIRECTORY_LOCK_FILE		"postmaster.pid" */
const DIRECTORY_LOCK_FILE: &CStr = c"postmaster.pid";

#[unsafe(no_mangle)]
pub static mut Mode: ProcessingMode = InitProcessing;

/* uninitialized in the C: a tentative definition, so zero (B_INVALID) */
#[unsafe(no_mangle)]
pub static mut MyBackendType: BackendType = 0;
const _: () = assert!(B_INVALID == 0);

/* Mode and MyBackendType have the types miscadmin.h declares for them */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut ProcessingMode; 2] = [&raw mut pg_sys::Mode, &raw mut Mode];
        let _: [*mut BackendType; 2] = [&raw mut pg_sys::MyBackendType, &raw mut MyBackendType];
    }
};

/* List of lock files to be removed at proc exit */
static mut lock_files: *mut List = NIL;

/* uninitialized in the C: a static, so zero */
static mut LocalLatchData: Latch = unsafe { MaybeUninit::zeroed().assume_init() };

/* ----------------------------------------------------------------
 *		ignoring system indexes support stuff
 *
 * NOTE: "ignoring system indexes" means we do not use the system indexes
 * for lookups (either in hardwired catalog accesses or in planner-generated
 * plans).  We do, however, still update the indexes when a catalog
 * modification is made.
 * ----------------------------------------------------------------
 */

#[unsafe(no_mangle)]
pub static mut IgnoreSystemIndexes: bool = false;

/* IgnoreSystemIndexes has the type miscadmin.h declares for it */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut bool; 2] = [
            &raw mut pg_sys::IgnoreSystemIndexes,
            &raw mut IgnoreSystemIndexes,
        ];
    }
};

/* ----------------------------------------------------------------
 *	common process startup code
 * ----------------------------------------------------------------
 */

/*
 * Initialize the basic environment for a postmaster child
 *
 * Should be called as early as possible after the child's startup. However,
 * on EXEC_BACKEND builds it does need to be after read_backend_variables().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn InitPostmasterChild() {
    pg_func!(InitPostmasterChild);

    IsUnderPostmaster = true; /* we are a postmaster subprocess now */

    /*
     * Start our win32 signal implementation. This has to be done after we
     * read the backend variables, because we need to pick up the signal pipe
     * from the parent process.
     */
    #[cfg(windows)]
    pgwin32_signal_initialize();

    InitProcessGlobals();

    /*
     * make sure stderr is in binary mode before anything can possibly be
     * written to it, in case it's actually the syslogger pipe, so the pipe
     * chunking protocol isn't disturbed. Non-logpipe data gets translated on
     * redirection (e.g. via pg_ctl -l) anyway.
     */
    #[cfg(windows)]
    _setmode(fileno(pg_sys::libc::stderr), _O_BINARY);

    /* We don't want the postmaster's proc_exit() handlers */
    on_exit_reset();

    /* In EXEC_BACKEND case we will not have inherited BlockSig etc values */
    #[cfg(EXEC_BACKEND)]
    pqinitmask();

    /* Initialize process-local latch support */
    InitializeWaitEventSupport();
    InitProcessLocalLatch();
    InitializeLatchWaitSet();

    /*
     * If possible, make this process a group leader, so that the postmaster
     * can signal any child processes too. Not all processes will have
     * children, but for consistency we make all postmaster child processes do
     * this.
     */
    /* #ifdef HAVE_SETSID: port.h defines it everywhere except WIN32 */
    #[cfg(not(windows))]
    if setsid() < 0 {
        elog!(FATAL, "setsid() failed: %m");
    }

    /*
     * Every postmaster child process is expected to respond promptly to
     * SIGQUIT at all times.  Therefore we centrally remove SIGQUIT from
     * BlockSig and install a suitable signal handler.  (Client-facing
     * processes may choose to replace this default choice of handler with
     * quickdie().)  All other blockable signals remain blocked for now.
     */
    pqsignal(SIGQUIT, Some(SignalHandlerForCrashExit));

    sigdelset(&raw mut BlockSig, SIGQUIT);
    sigprocmask(SIG_SETMASK, &raw const BlockSig, null_mut());

    /* Request a signal if the postmaster dies, if possible. */
    PostmasterDeathSignalInit();

    /* Don't give the pipe to subprograms that we execute. */
    #[cfg(not(windows))]
    if fcntl(
        postmaster_alive_fds[POSTMASTER_FD_WATCH as usize],
        F_SETFD,
        FD_CLOEXEC,
    ) < 0
    {
        ereport!(
            FATAL,
            errcode_for_socket_access(),
            errmsg_internal!(
                "could not set postmaster death monitoring pipe to FD_CLOEXEC mode: %m"
            )
        );
    }
}

/*
 * Initialize the basic environment for a standalone process.
 *
 * argv0 has to be suitable to find the program's executable.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn InitStandaloneProcess(argv0: *const c_char) {
    pg_func!(InitStandaloneProcess);

    Assert!(!IsPostmasterEnvironment);

    MyBackendType = B_STANDALONE_BACKEND;

    /*
     * Start our win32 signal implementation
     */
    #[cfg(windows)]
    pgwin32_signal_initialize();

    InitProcessGlobals();

    /* Initialize process-local latch support */
    InitializeWaitEventSupport();
    InitProcessLocalLatch();
    InitializeLatchWaitSet();

    /*
     * For consistency with InitPostmasterChild, initialize signal mask here.
     * But we don't unblock SIGQUIT or provide a default handler for it.
     */
    pqinitmask();
    sigprocmask(SIG_SETMASK, &raw const BlockSig, null_mut());

    /* Compute paths, no postmaster to inherit from */
    if *(&raw const my_exec_path).cast::<c_char>() == b'\0' as c_char {
        if find_my_exec(argv0, (&raw mut my_exec_path).cast::<c_char>()) < 0 {
            elog!(FATAL, "%s: could not locate my own executable path", argv0);
        }
    }

    if *(&raw const pkglib_path).cast::<c_char>() == b'\0' as c_char {
        get_pkglib_path(
            (&raw const my_exec_path).cast::<c_char>(),
            (&raw mut pkglib_path).cast::<c_char>(),
        );
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn SwitchToSharedLatch() {
    Assert!(MyLatch == &raw mut LocalLatchData);
    Assert!(!MyProc.is_null());

    MyLatch = &raw mut (*MyProc).procLatch;

    if !FeBeWaitSet.is_null() {
        /* WL_LATCH_SET is an int, converted to uint32 */
        ModifyWaitEvent(
            FeBeWaitSet,
            FeBeWaitSetLatchPos,
            WL_LATCH_SET as uint32,
            MyLatch,
        );
    }

    /*
     * Set the shared latch as the local one might have been set. This
     * shouldn't normally be necessary as code is supposed to check the
     * condition before waiting for the latch, but a bit care can't hurt.
     */
    SetLatch(MyLatch);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn InitProcessLocalLatch() {
    MyLatch = &raw mut LocalLatchData;
    InitLatch(MyLatch);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn SwitchBackToLocalLatch() {
    Assert!(MyLatch != &raw mut LocalLatchData);
    Assert!(!MyProc.is_null() && MyLatch == &raw mut (*MyProc).procLatch);

    MyLatch = &raw mut LocalLatchData;

    if !FeBeWaitSet.is_null() {
        /* WL_LATCH_SET is an int, converted to uint32 */
        ModifyWaitEvent(
            FeBeWaitSet,
            FeBeWaitSetLatchPos,
            WL_LATCH_SET as uint32,
            MyLatch,
        );
    }

    SetLatch(MyLatch);
}

/*
 * Return a human-readable string representation of a BackendType.
 *
 * The string is not localized here, but we mark the strings for translation
 * so that callers can invoke _() on the result.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetBackendTypeDesc(backendType: BackendType) -> *const c_char {
    let mut backendDesc: *const c_char = c"unknown process type".as_ptr();

    /*
     * #define PG_PROCTYPE(bktype, bkcategory, description, main_func, shmem_attach) \
     *     case bktype: backendDesc = description; break;
     * #include "postmaster/proctypelist.h"
     */
    match backendType {
        B_ARCHIVER => backendDesc = c"archiver".as_ptr(),
        B_AUTOVAC_LAUNCHER => backendDesc = c"autovacuum launcher".as_ptr(),
        B_AUTOVAC_WORKER => backendDesc = c"autovacuum worker".as_ptr(),
        B_BACKEND => backendDesc = c"client backend".as_ptr(),
        B_BG_WORKER => backendDesc = c"background worker".as_ptr(),
        B_BG_WRITER => backendDesc = c"background writer".as_ptr(),
        B_CHECKPOINTER => backendDesc = c"checkpointer".as_ptr(),
        B_DEAD_END_BACKEND => backendDesc = c"dead-end client backend".as_ptr(),
        B_INVALID => backendDesc = c"unrecognized".as_ptr(),
        B_IO_WORKER => backendDesc = c"io worker".as_ptr(),
        B_LOGGER => backendDesc = c"syslogger".as_ptr(),
        B_SLOTSYNC_WORKER => backendDesc = c"slotsync worker".as_ptr(),
        B_STANDALONE_BACKEND => backendDesc = c"standalone backend".as_ptr(),
        B_STARTUP => backendDesc = c"startup".as_ptr(),
        B_WAL_RECEIVER => backendDesc = c"walreceiver".as_ptr(),
        B_WAL_SENDER => backendDesc = c"walsender".as_ptr(),
        B_WAL_SUMMARIZER => backendDesc = c"walsummarizer".as_ptr(),
        B_WAL_WRITER => backendDesc = c"walwriter".as_ptr(),
        _ => {}
    }
    backendDesc
}

/* ----------------------------------------------------------------
 *				database path / name support stuff
 * ----------------------------------------------------------------
 */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn SetDatabasePath(path: *const c_char) {
    /* This should happen only once per process */
    Assert!(DatabasePath.is_null());
    DatabasePath = MemoryContextStrdup(TopMemoryContext, path);
}

/*
 * Validate the proposed data directory.
 *
 * Also initialize file and directory create modes and mode mask.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn checkDataDir() {
    pg_func!(checkDataDir);
    let mut stat_buf: MaybeUninit<stat> = MaybeUninit::uninit();

    Assert!(!DataDir.is_null());

    if stat(DataDir, stat_buf.as_mut_ptr()) != 0 {
        if *errno() == ENOENT {
            ereport!(
                FATAL,
                errcode_for_file_access(),
                errmsg!("data directory \"%s\" does not exist", DataDir)
            );
        } else {
            ereport!(
                FATAL,
                errcode_for_file_access(),
                errmsg!(
                    "could not read permissions of directory \"%s\": %m",
                    DataDir
                )
            );
        }
    }
    let stat_buf: *const stat = stat_buf.as_ptr();

    /* eventual chdir would fail anyway, but let's test ... */
    if S_ISDIR((*stat_buf).st_mode) == 0 {
        ereport!(
            FATAL,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!(
                "specified data directory \"%s\" is not a directory",
                DataDir
            )
        );
    }

    /*
     * Check that the directory belongs to my userid; if not, reject.
     *
     * This check is an essential part of the interlock that prevents two
     * postmasters from starting in the same directory (see CreateLockFile()).
     * Do not remove or weaken it.
     *
     * XXX can we safely enable this check on Windows?
     */
    #[cfg(not(any(windows, target_os = "cygwin")))]
    if (*stat_buf).st_uid != geteuid() {
        ereport!(
            FATAL,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("data directory \"%s\" has wrong ownership", DataDir),
            errhint!("The server must be started by the user that owns the data directory.")
        );
    }

    /*
     * Check if the directory has correct permissions.  If not, reject.
     *
     * Only two possible modes are allowed, 0700 and 0750.  The latter mode
     * indicates that group read/execute should be allowed on all newly
     * created files and directories.
     *
     * XXX temporarily suppress check when on Windows, because there may not
     * be proper support for Unix-y file permissions.  Need to think of a
     * reasonable check to apply on Windows.
     */
    /*
     * st_mode & PG_MODE_MASK_GROUP: computed in int where mode_t is 16 bits
     * (macOS) and in mode_t where it is 32 bits unsigned (glibc); the mask,
     * 027, fits in either, so the result is nonzero in the same cases.
     */
    #[cfg(not(any(windows, target_os = "cygwin")))]
    if (*stat_buf).st_mode & PG_MODE_MASK_GROUP as mode_t != 0 {
        ereport!(
            FATAL,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("data directory \"%s\" has invalid permissions", DataDir),
            errdetail!("Permissions should be u=rwx (0700) or u=rwx,g=rx (0750).")
        );
    }

    /*
     * Reset creation modes and mask based on the mode of the data directory.
     *
     * The mask was set earlier in startup to disallow group permissions on
     * newly created files and directories.  However, if group read/execute
     * are present on the data directory then modify the create modes and mask
     * to allow group read/execute on newly created files and directories and
     * set the data_directory_mode GUC.
     *
     * Suppress when on Windows, because there may not be proper support for
     * Unix-y file permissions.
     */
    #[cfg(not(any(windows, target_os = "cygwin")))]
    {
        /* mode_t is converted to int for the argument */
        SetDataDirectoryCreatePerm((*stat_buf).st_mode as c_int);

        /* int is converted to mode_t for the argument */
        umask(pg_mode_mask as mode_t);
        data_directory_mode = pg_dir_create_mode;
    }

    /* Check for PG_VERSION */
    ValidatePgVersion(DataDir);
}

/*
 * Set data directory, but make sure it's an absolute path.  Use this,
 * never set DataDir directly.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SetDataDir(dir: *const c_char) {
    let new: *mut c_char;

    Assert!(!dir.is_null());

    /* If presented path is relative, convert to absolute */
    new = make_absolute_path(dir);

    free(DataDir as *mut c_void);
    DataDir = new;
}

/*
 * Change working directory to DataDir.  Most of the postmaster and backend
 * code assumes that we are in DataDir so it can use relative paths to access
 * stuff in and under the data directory.  For convenience during path
 * setup, however, we don't force the chdir to occur during SetDataDir.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ChangeToDataDir() {
    pg_func!(ChangeToDataDir);

    Assert!(!DataDir.is_null());

    if chdir(DataDir) < 0 {
        ereport!(
            FATAL,
            errcode_for_file_access(),
            errmsg!("could not change directory to \"%s\": %m", DataDir)
        );
    }
}

/* ----------------------------------------------------------------
 *	User ID state
 *
 * We have to track several different values associated with the concept
 * of "user ID".
 *
 * AuthenticatedUserId is determined at connection start and never changes.
 *
 * SessionUserId is initially the same as AuthenticatedUserId, but can be
 * changed by SET SESSION AUTHORIZATION (if AuthenticatedUserId is a
 * superuser).  This is the ID reported by the SESSION_USER SQL function.
 *
 * OuterUserId is the current user ID in effect at the "outer level" (outside
 * any transaction or function).  This is initially the same as SessionUserId,
 * but can be changed by SET ROLE to any role that SessionUserId is a
 * member of.  (XXX rename to something like CurrentRoleId?)
 *
 * CurrentUserId is the current effective user ID; this is the one to use
 * for all normal permissions-checking purposes.  At outer level this will
 * be the same as OuterUserId, but it changes during calls to SECURITY
 * DEFINER functions, as well as locally in some specialized commands.
 *
 * SecurityRestrictionContext holds flags indicating reason(s) for changing
 * CurrentUserId.  In some cases we need to lock down operations that are
 * not directly controlled by privilege settings, and this provides a
 * convenient way to do it.
 * ----------------------------------------------------------------
 */
static mut AuthenticatedUserId: Oid = InvalidOid;
static mut SessionUserId: Oid = InvalidOid;
static mut OuterUserId: Oid = InvalidOid;
static mut CurrentUserId: Oid = InvalidOid;
static mut SystemUser: *const c_char = core::ptr::null();

/* We also have to remember the superuser state of the session user */
static mut SessionUserIsSuperuser: bool = false;

static mut SecurityRestrictionContext: c_int = 0;

/* We also remember if a SET ROLE is currently active */
static mut SetRoleIsActive: bool = false;

/*
 * GetUserId - get the current effective user ID.
 *
 * Note: there's no SetUserId() anymore; use SetUserIdAndSecContext().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetUserId() -> Oid {
    Assert!(OidIsValid(CurrentUserId));
    CurrentUserId
}

/*
 * GetOuterUserId/SetOuterUserId - get/set the outer-level user ID.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetOuterUserId() -> Oid {
    Assert!(OidIsValid(OuterUserId));
    OuterUserId
}

unsafe fn SetOuterUserId(userid: Oid, is_superuser: bool) {
    Assert!(SecurityRestrictionContext == 0);
    Assert!(OidIsValid(userid));
    OuterUserId = userid;

    /* We force the effective user ID to match, too */
    CurrentUserId = userid;

    /* Also update the is_superuser GUC to match OuterUserId's property */
    SetConfigOption(
        c"is_superuser".as_ptr(),
        if is_superuser {
            c"on".as_ptr()
        } else {
            c"off".as_ptr()
        },
        PGC_INTERNAL,
        PGC_S_DYNAMIC_DEFAULT,
    );
}

/*
 * GetSessionUserId/SetSessionUserId - get/set the session user ID.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetSessionUserId() -> Oid {
    Assert!(OidIsValid(SessionUserId));
    SessionUserId
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetSessionUserIsSuperuser() -> bool {
    Assert!(OidIsValid(SessionUserId));
    SessionUserIsSuperuser
}

unsafe fn SetSessionUserId(userid: Oid, is_superuser: bool) {
    Assert!(SecurityRestrictionContext == 0);
    Assert!(OidIsValid(userid));
    SessionUserId = userid;
    SessionUserIsSuperuser = is_superuser;
}

/*
 * Return the system user representing the authenticated identity.
 * It is defined in InitializeSystemUser() as auth_method:authn_id.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetSystemUser() -> *const c_char {
    SystemUser
}

/*
 * GetAuthenticatedUserId/SetAuthenticatedUserId - get/set the authenticated
 * user ID
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetAuthenticatedUserId() -> Oid {
    Assert!(OidIsValid(AuthenticatedUserId));
    AuthenticatedUserId
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn SetAuthenticatedUserId(userid: Oid) {
    Assert!(OidIsValid(userid));

    /* call only once */
    Assert!(!OidIsValid(AuthenticatedUserId));

    AuthenticatedUserId = userid;

    /* Also mark our PGPROC entry with the authenticated user id */
    /* (We assume this is an atomic store so no lock is needed) */
    (*MyProc).roleId = userid;
}

/*
 * GetUserIdAndSecContext/SetUserIdAndSecContext - get/set the current user ID
 * and the SecurityRestrictionContext flags.
 *
 * Currently there are three valid bits in SecurityRestrictionContext:
 *
 * SECURITY_LOCAL_USERID_CHANGE indicates that we are inside an operation
 * that is temporarily changing CurrentUserId via these functions.  This is
 * needed to indicate that the actual value of CurrentUserId is not in sync
 * with guc.c's internal state, so SET ROLE has to be disallowed.
 *
 * SECURITY_RESTRICTED_OPERATION indicates that we are inside an operation
 * that does not wish to trust called user-defined functions at all.  The
 * policy is to use this before operations, e.g. autovacuum and REINDEX, that
 * enumerate relations of a database or schema and run functions associated
 * with each found relation.  The relation owner is the new user ID.  Set this
 * as soon as possible after locking the relation.  Restore the old user ID as
 * late as possible before closing the relation; restoring it shortly after
 * close is also tolerable.  If a command has both relation-enumerating and
 * non-enumerating modes, e.g. ANALYZE, both modes set this bit.  This bit
 * prevents not only SET ROLE, but various other changes of session state that
 * normally is unprotected but might possibly be used to subvert the calling
 * session later.  An example is replacing an existing prepared statement with
 * new code, which will then be executed with the outer session's permissions
 * when the prepared statement is next used.  These restrictions are fairly
 * draconian, but the functions called in relation-enumerating operations are
 * really supposed to be side-effect-free anyway.
 *
 * SECURITY_NOFORCE_RLS indicates that we are inside an operation which should
 * ignore the FORCE ROW LEVEL SECURITY per-table indication.  This is used to
 * ensure that FORCE RLS does not mistakenly break referential integrity
 * checks.  Note that this is intentionally only checked when running as the
 * owner of the table (which should always be the case for referential
 * integrity checks).
 *
 * Unlike GetUserId, GetUserIdAndSecContext does *not* Assert that the current
 * value of CurrentUserId is valid; nor does SetUserIdAndSecContext require
 * the new value to be valid.  In fact, these routines had better not
 * ever throw any kind of error.  This is because they are used by
 * StartTransaction and AbortTransaction to save/restore the settings,
 * and during the first transaction within a backend, the value to be saved
 * and perhaps restored is indeed invalid.  We have to be able to get
 * through AbortTransaction without asserting in case InitPostgres fails.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetUserIdAndSecContext(userid: *mut Oid, sec_context: *mut c_int) {
    *userid = CurrentUserId;
    *sec_context = SecurityRestrictionContext;
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn SetUserIdAndSecContext(userid: Oid, sec_context: c_int) {
    CurrentUserId = userid;
    SecurityRestrictionContext = sec_context;
}

/*
 * InLocalUserIdChange - are we inside a local change of CurrentUserId?
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn InLocalUserIdChange() -> bool {
    (SecurityRestrictionContext & SECURITY_LOCAL_USERID_CHANGE) != 0
}

/*
 * InSecurityRestrictedOperation - are we inside a security-restricted command?
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn InSecurityRestrictedOperation() -> bool {
    (SecurityRestrictionContext & SECURITY_RESTRICTED_OPERATION) != 0
}

/*
 * InNoForceRLSOperation - are we ignoring FORCE ROW LEVEL SECURITY ?
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn InNoForceRLSOperation() -> bool {
    (SecurityRestrictionContext & SECURITY_NOFORCE_RLS) != 0
}

/*
 * These are obsolete versions of Get/SetUserIdAndSecContext that are
 * only provided for bug-compatibility with some rather dubious code in
 * pljava.  We allow the userid to be set, but only when not inside a
 * security restriction context.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetUserIdAndContext(userid: *mut Oid, sec_def_context: *mut bool) {
    *userid = CurrentUserId;
    *sec_def_context = InLocalUserIdChange();
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn SetUserIdAndContext(userid: Oid, sec_def_context: bool) {
    pg_func!(SetUserIdAndContext);

    /* We throw the same error SET ROLE would. */
    if InSecurityRestrictedOperation() {
        ereport!(
            ERROR,
            errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
            errmsg!(
                "cannot set parameter \"%s\" within security-restricted operation",
                c"role".as_ptr()
            )
        );
    }
    CurrentUserId = userid;
    if sec_def_context {
        SecurityRestrictionContext |= SECURITY_LOCAL_USERID_CHANGE;
    } else {
        SecurityRestrictionContext &= !SECURITY_LOCAL_USERID_CHANGE;
    }
}

/*
 * Check whether specified role has explicit REPLICATION privilege
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_rolreplication(roleid: Oid) -> bool {
    let mut result: bool = false;
    let utup: HeapTuple;

    /* Superusers bypass all permission checking. */
    if superuser_arg(roleid) {
        return true;
    }

    utup = SearchSysCache1(AUTHOID, ObjectIdGetDatum(roleid));
    if HeapTupleIsValid(utup) {
        result = (*(GETSTRUCT(utup) as Form_pg_authid)).rolreplication;
        ReleaseSysCache(utup);
    }
    result
}

/*
 * Initialize user identity during normal backend startup
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn InitializeSessionUserId(
    rolename: *const c_char,
    mut roleid: Oid,
    bypass_login_check: bool,
) {
    pg_func!(InitializeSessionUserId);
    let roleTup: HeapTuple;
    let rform: Form_pg_authid;
    let rname: *mut c_char;
    let is_superuser: bool;

    /*
     * In a parallel worker, we don't have to do anything here.
     * ParallelWorkerMain already set our output variables, and we aren't
     * going to enforce either rolcanlogin or rolconnlimit.  Furthermore, we
     * don't really want to perform a catalog lookup for the role: we don't
     * want to fail if it's been dropped.
     */
    if InitializingParallelWorker {
        Assert!(bypass_login_check);
        return;
    }

    /*
     * Don't do scans if we're bootstrapping, none of the system catalogs
     * exist yet, and they should be owned by postgres anyway.
     */
    Assert!(!IsBootstrapProcessingMode());

    /*
     * Make sure syscache entries are flushed for recent catalog changes. This
     * allows us to find roles that were created on-the-fly during
     * authentication.
     */
    AcceptInvalidationMessages();

    /*
     * Look up the role, either by name if that's given or by OID if not.
     */
    if !rolename.is_null() {
        roleTup = SearchSysCache1(AUTHNAME, PointerGetDatum(rolename));
        if !HeapTupleIsValid(roleTup) {
            ereport!(
                FATAL,
                errcode(ERRCODE_INVALID_AUTHORIZATION_SPECIFICATION),
                errmsg!("role \"%s\" does not exist", rolename)
            );
        }
    } else {
        roleTup = SearchSysCache1(AUTHOID, ObjectIdGetDatum(roleid));
        if !HeapTupleIsValid(roleTup) {
            ereport!(
                FATAL,
                errcode(ERRCODE_INVALID_AUTHORIZATION_SPECIFICATION),
                errmsg!("role with OID %u does not exist", roleid)
            );
        }
    }

    rform = GETSTRUCT(roleTup) as Form_pg_authid;
    roleid = (*rform).oid;
    rname = NameStr(&raw const (*rform).rolname);
    is_superuser = (*rform).rolsuper;

    SetAuthenticatedUserId(roleid);

    /*
     * Set SessionUserId and related variables, including "role", via the GUC
     * mechanisms.
     *
     * Note: ideally we would use PGC_S_DYNAMIC_DEFAULT here, so that
     * session_authorization could subsequently be changed from
     * pg_db_role_setting entries.  Instead, session_authorization in
     * pg_db_role_setting has no effect.  Changing that would require solving
     * two problems:
     *
     * 1. If pg_db_role_setting has values for both session_authorization and
     * role, we could not be sure which order those would be applied in, and
     * it would matter.
     *
     * 2. Sites may have years-old session_authorization entries.  There's not
     * been any particular reason to remove them.  Ending the dormancy of
     * those entries could seriously change application behavior, so only a
     * major release should do that.
     */
    SetConfigOption(
        c"session_authorization".as_ptr(),
        rname,
        PGC_BACKEND,
        PGC_S_OVERRIDE,
    );

    /*
     * These next checks are not enforced when in standalone mode, so that
     * there is a way to recover from sillinesses like "UPDATE pg_authid SET
     * rolcanlogin = false;".
     */
    if IsUnderPostmaster {
        /*
         * Is role allowed to login at all?  (But background workers can
         * override this by setting bypass_login_check.)
         */
        if !bypass_login_check && !(*rform).rolcanlogin {
            ereport!(
                FATAL,
                errcode(ERRCODE_INVALID_AUTHORIZATION_SPECIFICATION),
                errmsg!("role \"%s\" is not permitted to log in", rname)
            );
        }

        /*
         * Check connection limit for this role.  We enforce the limit only
         * for regular backends, since other process types have their own
         * PGPROC pools.
         *
         * There is a race condition here --- we create our PGPROC before
         * checking for other PGPROCs.  If two backends did this at about the
         * same time, they might both think they were over the limit, while
         * ideally one should succeed and one fail.  Getting that to work
         * exactly seems more trouble than it is worth, however; instead we
         * just document that the connection limit is approximate.
         */
        if (*rform).rolconnlimit >= 0
            && AmRegularBackendProcess()
            && !is_superuser
            && CountUserBackends(roleid) > (*rform).rolconnlimit
        {
            ereport!(
                FATAL,
                errcode(ERRCODE_TOO_MANY_CONNECTIONS),
                errmsg!("too many connections for role \"%s\"", rname)
            );
        }
    }

    ReleaseSysCache(roleTup);
}

/*
 * Initialize user identity during special backend startup
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn InitializeSessionUserIdStandalone() {
    /*
     * This function should only be called in single-user mode, in autovacuum
     * workers, in slot sync worker and in background workers.
     */
    Assert!(
        !IsUnderPostmaster
            || AmAutoVacuumWorkerProcess()
            || AmLogicalSlotSyncWorkerProcess()
            || AmBackgroundWorkerProcess()
    );

    /* call only once */
    Assert!(!OidIsValid(AuthenticatedUserId));

    /* BOOTSTRAP_SUPERUSERID is an int, converted to Oid */
    AuthenticatedUserId = BOOTSTRAP_SUPERUSERID as Oid;

    /*
     * XXX Ideally we'd do this via SetConfigOption("session_authorization"),
     * but we lack the role name needed to do that, and we can't fetch it
     * because one reason for this special case is to be able to start up even
     * if something's happened to the BOOTSTRAP_SUPERUSERID's pg_authid row.
     * Since we don't set the GUC itself, C code will see the value as NULL,
     * and current_setting() will report an empty string within this session.
     */
    SetSessionAuthorization(BOOTSTRAP_SUPERUSERID as Oid, true);

    /* We could do SetConfigOption("role"), but let's be consistent */
    SetCurrentRoleId(InvalidOid, false);
}

/*
 * Initialize the system user.
 *
 * This is built as auth_method:authn_id.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn InitializeSystemUser(authn_id: *const c_char, auth_method: *const c_char) {
    let system_user: *mut c_char;

    /* call only once */
    Assert!(SystemUser.is_null());

    /*
     * InitializeSystemUser should be called only when authn_id is not NULL,
     * meaning that auth_method is valid.
     */
    Assert!(!authn_id.is_null());

    system_user = psprintf!("%s:%s", auth_method, authn_id);

    /* Store SystemUser in long-lived storage */
    SystemUser = MemoryContextStrdup(TopMemoryContext, system_user);
    pfree(system_user as *mut c_void);
}

/*
 * SQL-function SYSTEM_USER
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn system_user(fcinfo: FunctionCallInfo) -> Datum {
    let sysuser: *const c_char = GetSystemUser();

    if !sysuser.is_null() {
        CStringGetTextDatum(sysuser)
    } else {
        PG_RETURN_NULL!(fcinfo);
    }
}

/*
 * Change session auth ID while running
 *
 * The SQL standard says that SET SESSION AUTHORIZATION implies SET ROLE NONE.
 * We mechanize that at higher levels not here, because this is the GUC
 * assign hook for "session_authorization", and it must be commutative with
 * SetCurrentRoleId (the hook for "role") because guc.c provides no guarantees
 * which will run first during cases such as transaction rollback.  Therefore,
 * we update derived state (OuterUserId/CurrentUserId/is_superuser) only if
 * !SetRoleIsActive.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SetSessionAuthorization(userid: Oid, is_superuser: bool) {
    SetSessionUserId(userid, is_superuser);

    if !SetRoleIsActive {
        SetOuterUserId(userid, is_superuser);
    }
}

/*
 * Report current role id
 *		This follows the semantics of SET ROLE, ie return the outer-level ID
 *		not the current effective ID, and return InvalidOid when the setting
 *		is logically SET ROLE NONE.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetCurrentRoleId() -> Oid {
    if SetRoleIsActive {
        OuterUserId
    } else {
        InvalidOid
    }
}

/*
 * Change Role ID while running (SET ROLE)
 *
 * If roleid is InvalidOid, we are doing SET ROLE NONE: revert to the
 * session user authorization.  In this case the is_superuser argument
 * is ignored.
 *
 * When roleid is not InvalidOid, the caller must have checked whether
 * the session user has permission to become that role.  (We cannot check
 * here because this routine must be able to execute in a failed transaction
 * to restore a prior value of the ROLE GUC variable.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SetCurrentRoleId(mut roleid: Oid, mut is_superuser: bool) {
    /*
     * Get correct info if it's SET ROLE NONE
     *
     * If SessionUserId hasn't been set yet, do nothing beyond updating
     * SetRoleIsActive --- the eventual SetSessionAuthorization call will
     * update the derived state.  This is needed since we will get called
     * during GUC initialization.
     */
    if !OidIsValid(roleid) {
        SetRoleIsActive = false;

        if !OidIsValid(SessionUserId) {
            return;
        }

        roleid = SessionUserId;
        is_superuser = SessionUserIsSuperuser;
    } else {
        SetRoleIsActive = true;
    }

    SetOuterUserId(roleid, is_superuser);
}

/*
 * Get user name from user oid, returns NULL for nonexistent roleid if noerr
 * is true.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetUserNameFromId(roleid: Oid, noerr: bool) -> *mut c_char {
    pg_func!(GetUserNameFromId);
    let tuple: HeapTuple;
    let result: *mut c_char;

    tuple = SearchSysCache1(AUTHOID, ObjectIdGetDatum(roleid));
    if !HeapTupleIsValid(tuple) {
        if !noerr {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_OBJECT),
                errmsg!("invalid role OID: %u", roleid)
            );
        }
        result = null_mut();
    } else {
        result = pstrdup(NameStr(
            &raw const (*(GETSTRUCT(tuple) as Form_pg_authid)).rolname,
        ));
        ReleaseSysCache(tuple);
    }
    result
}

/* ------------------------------------------------------------------------
 *				Client connection state shared with parallel workers
 *
 * ClientConnectionInfo contains pieces of information about the client that
 * need to be synced to parallel workers when they initialize.
 *-------------------------------------------------------------------------
 */

/* uninitialized in the C: a tentative definition, so zero */
#[unsafe(no_mangle)]
pub static mut MyClientConnectionInfo: ClientConnectionInfo = ClientConnectionInfo {
    authn_id: core::ptr::null(),
    auth_method: 0,
};

/* MyClientConnectionInfo has the type libpq/libpq-be.h declares for it */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut ClientConnectionInfo; 2] = [
            &raw mut pg_sys::MyClientConnectionInfo,
            &raw mut MyClientConnectionInfo,
        ];
    }
};

/*
 * Intermediate representation of ClientConnectionInfo for easier
 * serialization.  Variable-length fields are allocated right after this
 * header.
 */
#[repr(C)]
#[derive(Clone, Copy)]
struct SerializedClientConnectionInfo {
    authn_id_len: int32, /* strlen(authn_id), or -1 if NULL */
    auth_method: UserAuth,
}

/* the C's layout: two 4-byte fields, no padding */
const _: () = assert!(size_of::<SerializedClientConnectionInfo>() == 8);
const _: () = assert!(size_of::<UserAuth>() == 4);

/*
 * Calculate the space needed to serialize MyClientConnectionInfo.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn EstimateClientConnectionInfoSpace() -> Size {
    let mut size: Size = 0;

    size = add_size(size, size_of::<SerializedClientConnectionInfo>());

    if !MyClientConnectionInfo.authn_id.is_null() {
        size = add_size(size, strlen(MyClientConnectionInfo.authn_id) + 1);
    }

    size
}

/*
 * Serialize MyClientConnectionInfo for use by parallel workers.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SerializeClientConnectionInfo(
    mut maxsize: Size,
    mut start_address: *mut c_char,
) {
    let mut serialized: SerializedClientConnectionInfo = SerializedClientConnectionInfo {
        authn_id_len: 0,
        auth_method: 0,
    };

    serialized.authn_id_len = -1;
    serialized.auth_method = MyClientConnectionInfo.auth_method;

    if !MyClientConnectionInfo.authn_id.is_null() {
        /* size_t is converted to int32 */
        serialized.authn_id_len = strlen(MyClientConnectionInfo.authn_id) as int32;
    }

    /* Copy serialized representation to buffer */
    Assert!(maxsize >= size_of_val(&serialized));
    memcpy(
        start_address as *mut c_void,
        &raw const serialized as *const c_void,
        size_of_val(&serialized),
    );

    maxsize = maxsize.wrapping_sub(size_of_val(&serialized));
    start_address = start_address.add(size_of_val(&serialized));

    /* Copy authn_id into the space after the struct */
    if serialized.authn_id_len >= 0 {
        /* the int sum is converted to size_t for the comparison */
        Assert!(maxsize >= serialized.authn_id_len.wrapping_add(1) as Size);
        memcpy(
            start_address as *mut c_void,
            MyClientConnectionInfo.authn_id as *const c_void,
            /* include the NULL terminator to ease deserialization */
            serialized.authn_id_len.wrapping_add(1) as usize,
        );
    }
    let _ = maxsize; /* PG_USED_FOR_ASSERTS_ONLY */
}

/*
 * Restore MyClientConnectionInfo from its serialized representation.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RestoreClientConnectionInfo(conninfo: *mut c_char) {
    let mut serialized: MaybeUninit<SerializedClientConnectionInfo> = MaybeUninit::uninit();

    memcpy(
        serialized.as_mut_ptr() as *mut c_void,
        conninfo as *const c_void,
        size_of::<SerializedClientConnectionInfo>(),
    );
    let serialized: SerializedClientConnectionInfo = serialized.assume_init();

    /* Copy the fields back into place */
    MyClientConnectionInfo.authn_id = core::ptr::null();
    MyClientConnectionInfo.auth_method = serialized.auth_method;

    if serialized.authn_id_len >= 0 {
        let authn_id: *mut c_char;

        authn_id = conninfo.add(size_of_val(&serialized));
        MyClientConnectionInfo.authn_id = MemoryContextStrdup(TopMemoryContext, authn_id);
    }
}

/*-------------------------------------------------------------------------
 *				Interlock-file support
 *
 * These routines are used to create both a data-directory lockfile
 * ($DATADIR/postmaster.pid) and Unix-socket-file lockfiles ($SOCKFILE.lock).
 * Both kinds of files contain the same info initially, although we can add
 * more information to a data-directory lockfile after it's created, using
 * AddToDataDirLockFile().  See pidfile.h for documentation of the contents
 * of these lockfiles.
 *
 * On successful lockfile creation, a proc_exit callback to remove the
 * lockfile is automatically created.
 *-------------------------------------------------------------------------
 */

/*
 * proc_exit callback to remove lockfiles.
 */
#[allow(unused_variables)]
unsafe extern "C" fn UnlinkLockFiles(status: c_int, arg: Datum) {
    pg_func!(UnlinkLockFiles);
    let mut l: *mut ListCell;

    foreach!(l, lock_files, {
        let curfile: *mut c_char = *lfirst(l) as *mut c_char;

        unlink(curfile);
        /* Should we complain if the unlink fails? */
    });
    /* Since we're about to exit, no need to reclaim storage */

    /*
     * Lock file removal should always be the last externally visible action
     * of a postmaster or standalone backend, while we won't come here at all
     * when exiting postmaster child processes.  Therefore, this is a good
     * place to log completion of shutdown.  We could alternatively teach
     * proc_exit() to do it, but that seems uglier.  In a standalone backend,
     * use NOTICE elevel to be less chatty.
     */
    ereport!(
        if IsPostmasterEnvironment { LOG } else { NOTICE },
        errmsg!("database system is shut down")
    );
}

/*
 * Create a lockfile.
 *
 * filename is the path name of the lockfile to create.
 * amPostmaster is used to determine how to encode the output PID.
 * socketDir is the Unix socket directory path to include (possibly empty).
 * isDDLock and refName are used to determine what error message to produce.
 */
unsafe fn CreateLockFile(
    filename: *const c_char,
    amPostmaster: bool,
    socketDir: *const c_char,
    isDDLock: bool,
    refName: *const c_char,
) {
    pg_func!(CreateLockFile);
    let mut fd: c_int;
    /* uninitialized in the C */
    let mut buffer: [c_char; (MAXPGPATH * 2 + 256) as usize] = [0; (MAXPGPATH * 2 + 256) as usize];
    let mut ntries: c_int;
    let mut len: c_int;
    let mut encoded_pid: c_int;
    let mut other_pid: pid_t;
    let my_pid: pid_t;
    let my_p_pid: pid_t;
    let my_gp_pid: pid_t;
    let envvar: *const c_char;

    /*
     * If the PID in the lockfile is our own PID or our parent's or
     * grandparent's PID, then the file must be stale (probably left over from
     * a previous system boot cycle).  We need to check this because of the
     * likelihood that a reboot will assign exactly the same PID as we had in
     * the previous reboot, or one that's only one or two counts larger and
     * hence the lockfile's PID now refers to an ancestor shell process.  We
     * allow pg_ctl to pass down its parent shell PID (our grandparent PID)
     * via the environment variable PG_GRANDPARENT_PID; this is so that
     * launching the postmaster via pg_ctl can be just as reliable as
     * launching it directly.  There is no provision for detecting
     * further-removed ancestor processes, but if the init script is written
     * carefully then all but the immediate parent shell will be root-owned
     * processes and so the kill test will fail with EPERM.  Note that we
     * cannot get a false negative this way, because an existing postmaster
     * would surely never launch a competing postmaster or pg_ctl process
     * directly.
     */
    my_pid = getpid();

    #[cfg(not(windows))]
    {
        my_p_pid = getppid();
    }
    #[cfg(windows)]
    {
        /*
         * Windows hasn't got getppid(), but doesn't need it since it's not using
         * real kill() either...
         */
        my_p_pid = 0;
    }

    envvar = getenv(c"PG_GRANDPARENT_PID".as_ptr());
    if !envvar.is_null() {
        my_gp_pid = atoi(envvar);
    } else {
        my_gp_pid = 0;
    }

    /*
     * We need a loop here because of race conditions.  But don't loop forever
     * (for example, a non-writable $PGDATA directory might cause a failure
     * that won't go away).  100 tries seems like plenty.
     */
    ntries = 0;
    loop {
        /*
         * Try to create the lock file --- O_EXCL makes this atomic.
         *
         * Think not to make the file protection weaker than 0600/0640.  See
         * comments below.
         */
        fd = open(filename, O_RDWR | O_CREAT | O_EXCL, pg_file_create_mode);
        if fd >= 0 {
            break; /* Success; exit the retry loop */
        }

        /*
         * Couldn't create the pid file. Probably it already exists.
         */
        if (*errno() != EEXIST && *errno() != EACCES) || ntries > 100 {
            ereport!(
                FATAL,
                errcode_for_file_access(),
                errmsg!("could not create lock file \"%s\": %m", filename)
            );
        }

        /*
         * Read the file to get the old owner's PID.  Note race condition
         * here: file might have been deleted since we tried to create it.
         */
        fd = open(filename, O_RDONLY, pg_file_create_mode);
        if fd < 0 {
            if *errno() == ENOENT {
                ntries += 1;
                continue; /* race condition; try again */
            }
            ereport!(
                FATAL,
                errcode_for_file_access(),
                errmsg!("could not open lock file \"%s\": %m", filename)
            );
        }
        pgstat_report_wait_start(WAIT_EVENT_LOCK_FILE_CREATE_READ);
        /* ssize_t is converted to int */
        len = read(
            fd,
            buffer.as_mut_ptr() as *mut c_void,
            size_of_val(&buffer) - 1,
        ) as c_int;
        if len < 0 {
            ereport!(
                FATAL,
                errcode_for_file_access(),
                errmsg!("could not read lock file \"%s\": %m", filename)
            );
        }
        pgstat_report_wait_end();
        close(fd);

        if len == 0 {
            ereport!(
                FATAL,
                errcode(ERRCODE_LOCK_FILE_EXISTS),
                errmsg!("lock file \"%s\" is empty", filename),
                errhint!(
                    "Either another server is starting, or the lock file is the remnant of a previous server startup crash."
                )
            );
        }

        /* 0 < len < sizeof(buffer), from read() */
        *buffer.as_mut_ptr().add(len as usize) = b'\0' as c_char;
        encoded_pid = atoi(buffer.as_ptr());

        /* if pid < 0, the pid is for postgres, not postmaster */
        other_pid = (if encoded_pid < 0 {
            encoded_pid.wrapping_neg()
        } else {
            encoded_pid
        }) as pid_t;

        if other_pid <= 0 {
            elog!(
                FATAL,
                "bogus data in lock file \"%s\": \"%s\"",
                filename,
                buffer.as_ptr()
            );
        }

        /*
         * Check to see if the other process still exists
         *
         * Per discussion above, my_pid, my_p_pid, and my_gp_pid can be
         * ignored as false matches.
         *
         * Normally kill() will fail with ESRCH if the given PID doesn't
         * exist.
         *
         * We can treat the EPERM-error case as okay because that error
         * implies that the existing process has a different userid than we
         * do, which means it cannot be a competing postmaster.  A postmaster
         * cannot successfully attach to a data directory owned by a userid
         * other than its own, as enforced in checkDataDir(). Also, since we
         * create the lockfiles mode 0600/0640, we'd have failed above if the
         * lockfile belonged to another userid --- which means that whatever
         * process kill() is reporting about isn't the one that made the
         * lockfile.  (NOTE: this last consideration is the only one that
         * keeps us from blowing away a Unix socket file belonging to an
         * instance of Postgres being run by someone else, at least on
         * machines where /tmp hasn't got a stickybit.)
         */
        if other_pid != my_pid && other_pid != my_p_pid && other_pid != my_gp_pid {
            if kill(other_pid, 0) == 0 || (*errno() != ESRCH && *errno() != EPERM) {
                /* lockfile belongs to a live process */
                ereport!(
                    FATAL,
                    errcode(ERRCODE_LOCK_FILE_EXISTS),
                    errmsg!("lock file \"%s\" already exists", filename),
                    if isDDLock {
                        if encoded_pid < 0 {
                            errhint!(
                                "Is another postgres (PID %d) running in data directory \"%s\"?",
                                other_pid as c_int,
                                refName
                            )
                        } else {
                            errhint!(
                                "Is another postmaster (PID %d) running in data directory \"%s\"?",
                                other_pid as c_int,
                                refName
                            )
                        }
                    } else if encoded_pid < 0 {
                        errhint!(
                            "Is another postgres (PID %d) using socket file \"%s\"?",
                            other_pid as c_int,
                            refName
                        )
                    } else {
                        errhint!(
                            "Is another postmaster (PID %d) using socket file \"%s\"?",
                            other_pid as c_int,
                            refName
                        )
                    }
                );
            }
        }

        /*
         * No, the creating process did not exist.  However, it could be that
         * the postmaster crashed (or more likely was kill -9'd by a clueless
         * admin) but has left orphan backends behind.  Check for this by
         * looking to see if there is an associated shmem segment that is
         * still in use.
         *
         * Note: because postmaster.pid is written in multiple steps, we might
         * not find the shmem ID values in it; we can't treat that as an
         * error.
         */
        if isDDLock {
            let mut ptr: *mut c_char = buffer.as_mut_ptr();
            let mut id1: c_ulong = 0;
            let mut id2: c_ulong = 0;
            let mut lineno: c_int;

            lineno = 1;
            while lineno < LOCK_FILE_LINE_SHMEM_KEY {
                ptr = strchr(ptr, b'\n' as c_int);
                if ptr.is_null() {
                    break;
                }
                ptr = ptr.add(1);
                lineno += 1;
            }

            /* sscanf() is variadic: "%lu %lu" takes two unsigned long * */
            if !ptr.is_null() && sscanf(ptr, c"%lu %lu".as_ptr(), &raw mut id1, &raw mut id2) == 2 {
                if PGSharedMemoryIsInUse(id1, id2) {
                    ereport!(
                        FATAL,
                        errcode(ERRCODE_LOCK_FILE_EXISTS),
                        errmsg!(
                            "pre-existing shared memory block (key %lu, ID %lu) is still in use",
                            id1,
                            id2
                        ),
                        errhint!(
                            "Terminate any old server processes associated with data directory \"%s\".",
                            refName
                        )
                    );
                }
            }
        }

        /*
         * Looks like nobody's home.  Unlink the file and try again to create
         * it.  Need a loop because of possible race condition against other
         * would-be creators.
         */
        if unlink(filename) < 0 {
            ereport!(
                FATAL,
                errcode_for_file_access(),
                errmsg!("could not remove old lock file \"%s\": %m", filename),
                errhint!(
                    "The file seems accidentally left over, but it could not be removed. Please remove the file by hand and try again."
                )
            );
        }
        ntries += 1;
    }

    /*
     * Successfully created the file, now fill it.  See comment in pidfile.h
     * about the contents.  Note that we write the same first five lines into
     * both datadir and socket lockfiles; although more stuff may get added to
     * the datadir lockfile later.
     */
    /*
     * "%d\n%s\n" INT64_FORMAT "\n%d\n%s\n".  INT64_FORMAT is "%" PRId64:
     * "%lld" on macOS, "%ld" in glibc; the literal below is written with
     * "%lld" and an int64 on both (RULES.md, section 5).
     */
    const _: () = assert!(cstr_eq(INT64_FORMAT, c"%lld") || cstr_eq(INT64_FORMAT, c"%ld"));
    snprintf!(
        buffer.as_mut_ptr(),
        size_of_val(&buffer),
        "%d\n%s\n%lld\n%d\n%s\n",
        if amPostmaster {
            my_pid as c_int
        } else {
            (my_pid as c_int).wrapping_neg()
        },
        DataDir,
        MyStartTime,
        PostPortNumber,
        socketDir
    );

    /*
     * In a standalone backend, the next line (LOCK_FILE_LINE_LISTEN_ADDR)
     * will never receive data, so fill it in as empty now.
     */
    if isDDLock && !amPostmaster {
        /* size_t is c_ulong in the macOS bindings, usize elsewhere */
        strlcat(
            buffer.as_mut_ptr(),
            c"\n".as_ptr(),
            size_of_val(&buffer) as _,
        );
    }

    *errno() = 0;
    pgstat_report_wait_start(WAIT_EVENT_LOCK_FILE_CREATE_WRITE);
    /* ssize_t is converted to size_t for the comparison */
    if write(
        fd,
        buffer.as_ptr() as *const c_void,
        strlen(buffer.as_ptr()),
    ) as usize
        != strlen(buffer.as_ptr())
    {
        let save_errno: c_int = *errno();

        close(fd);
        unlink(filename);
        /* if write didn't set errno, assume problem is no disk space */
        *errno() = if save_errno != 0 { save_errno } else { ENOSPC };
        ereport!(
            FATAL,
            errcode_for_file_access(),
            errmsg!("could not write lock file \"%s\": %m", filename)
        );
    }
    pgstat_report_wait_end();

    pgstat_report_wait_start(WAIT_EVENT_LOCK_FILE_CREATE_SYNC);
    if pg_fsync(fd) != 0 {
        let save_errno: c_int = *errno();

        close(fd);
        unlink(filename);
        *errno() = save_errno;
        ereport!(
            FATAL,
            errcode_for_file_access(),
            errmsg!("could not write lock file \"%s\": %m", filename)
        );
    }
    pgstat_report_wait_end();
    if close(fd) != 0 {
        let save_errno: c_int = *errno();

        unlink(filename);
        *errno() = save_errno;
        ereport!(
            FATAL,
            errcode_for_file_access(),
            errmsg!("could not write lock file \"%s\": %m", filename)
        );
    }

    /*
     * Arrange to unlink the lock file(s) at proc_exit.  If this is the first
     * one, set up the on_proc_exit function to do it; then add this lock file
     * to the list of files to unlink.
     */
    if lock_files == NIL {
        on_proc_exit(Some(UnlinkLockFiles), 0 as Datum);
    }

    /*
     * Use lcons so that the lock files are unlinked in reverse order of
     * creation; this is critical!
     */
    lock_files = lcons(pstrdup(filename) as *mut c_void, lock_files);
}

/* the two C strings are the same, byte for byte */
const fn cstr_eq(a: &CStr, b: &CStr) -> bool {
    let a = a.to_bytes();
    let b = b.to_bytes();
    let mut i = 0;

    if a.len() != b.len() {
        return false;
    }
    while i < a.len() {
        if a[i] != b[i] {
            return false;
        }
        i += 1;
    }
    true
}

/*
 * Create the data directory lockfile.
 *
 * When this is called, we must have already switched the working
 * directory to DataDir, so we can just use a relative path.  This
 * helps ensure that we are locking the directory we should be.
 *
 * Note that the socket directory path line is initially written as empty.
 * postmaster.c will rewrite it upon creating the first Unix socket.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CreateDataDirLockFile(amPostmaster: bool) {
    CreateLockFile(
        DIRECTORY_LOCK_FILE.as_ptr(),
        amPostmaster,
        c"".as_ptr(),
        true,
        DataDir,
    );
}

/*
 * Create a lockfile for the specified Unix socket file.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CreateSocketLockFile(
    socketfile: *const c_char,
    amPostmaster: bool,
    socketDir: *const c_char,
) {
    /* uninitialized in the C */
    let mut lockfile: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];

    snprintf!(
        lockfile.as_mut_ptr(),
        size_of_val(&lockfile),
        "%s.lock",
        socketfile
    );
    CreateLockFile(
        lockfile.as_ptr(),
        amPostmaster,
        socketDir,
        false,
        socketfile,
    );
}

/*
 * TouchSocketLockFiles -- mark socket lock files as recently accessed
 *
 * This routine should be called every so often to ensure that the socket
 * lock files have a recent mod or access date.  That saves them
 * from being removed by overenthusiastic /tmp-directory-cleaner daemons.
 * (Another reason we should never have put the socket file in /tmp...)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn TouchSocketLockFiles() {
    let mut l: *mut ListCell;

    foreach!(l, lock_files, {
        let socketLockFile: *mut c_char = *lfirst(l) as *mut c_char;

        /* No need to touch the data directory lock file, we trust */
        if strcmp(socketLockFile, DIRECTORY_LOCK_FILE.as_ptr()) == 0 {
            continue;
        }

        /* we just ignore any error here */
        let _ = utime(socketLockFile, core::ptr::null());
    });
}

/*
 * Add (or replace) a line in the data directory lock file.
 * The given string should not include a trailing newline.
 *
 * Note: because we don't truncate the file, if we were to rewrite a line
 * with less data than it had before, there would be garbage after the last
 * line.  While we could fix that by adding a truncate call, that would make
 * the file update non-atomic, which we'd rather avoid.  Therefore, callers
 * should endeavor never to shorten a line once it's been written.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AddToDataDirLockFile(target_line: c_int, str: *const c_char) {
    pg_func!(AddToDataDirLockFile);
    let fd: c_int;
    let mut len: c_int;
    let mut lineno: c_int;
    let mut srcptr: *mut c_char;
    let mut destptr: *mut c_char;
    /* uninitialized in the C */
    let mut srcbuffer: [c_char; BLCKSZ as usize] = [0; BLCKSZ as usize];
    let mut destbuffer: [c_char; BLCKSZ as usize] = [0; BLCKSZ as usize];

    fd = open(DIRECTORY_LOCK_FILE.as_ptr(), O_RDWR | PG_BINARY, 0);
    if fd < 0 {
        ereport!(
            LOG,
            errcode_for_file_access(),
            errmsg!(
                "could not open file \"%s\": %m",
                DIRECTORY_LOCK_FILE.as_ptr()
            )
        );
        return;
    }
    pgstat_report_wait_start(WAIT_EVENT_LOCK_FILE_ADDTODATADIR_READ);
    /* ssize_t is converted to int */
    len = read(
        fd,
        srcbuffer.as_mut_ptr() as *mut c_void,
        size_of_val(&srcbuffer) - 1,
    ) as c_int;
    pgstat_report_wait_end();
    if len < 0 {
        ereport!(
            LOG,
            errcode_for_file_access(),
            errmsg!(
                "could not read from file \"%s\": %m",
                DIRECTORY_LOCK_FILE.as_ptr()
            )
        );
        close(fd);
        return;
    }
    /* 0 <= len < sizeof(srcbuffer), from read() */
    *srcbuffer.as_mut_ptr().add(len as usize) = b'\0' as c_char;

    /*
     * Advance over lines we are not supposed to rewrite, then copy them to
     * destbuffer.
     */
    srcptr = srcbuffer.as_mut_ptr();
    lineno = 1;
    while lineno < target_line {
        let eol: *mut c_char = strchr(srcptr, b'\n' as c_int);

        if eol.is_null() {
            break; /* not enough lines in file yet */
        }
        srcptr = eol.add(1);
        lineno += 1;
    }
    /* the ptrdiff_t is converted to size_t for the argument */
    memcpy(
        destbuffer.as_mut_ptr() as *mut c_void,
        srcbuffer.as_ptr() as *const c_void,
        srcptr.offset_from(srcbuffer.as_ptr()) as usize,
    );
    destptr = destbuffer
        .as_mut_ptr()
        .offset(srcptr.offset_from(srcbuffer.as_ptr()));

    /*
     * Fill in any missing lines before the target line, in case lines are
     * added to the file out of order.
     */
    while lineno < target_line {
        if destptr < destbuffer.as_mut_ptr().add(size_of_val(&destbuffer)) {
            *destptr = b'\n' as c_char;
            destptr = destptr.add(1);
        }
        lineno += 1;
    }

    /*
     * Write or rewrite the target line.
     */
    /* the ptrdiff_t is converted to size_t for the argument */
    snprintf!(
        destptr,
        destbuffer
            .as_mut_ptr()
            .add(size_of_val(&destbuffer))
            .offset_from(destptr) as usize,
        "%s\n",
        str
    );
    destptr = destptr.add(strlen(destptr));

    /*
     * If there are more lines in the old file, append them to destbuffer.
     */
    srcptr = strchr(srcptr, b'\n' as c_int);
    if !srcptr.is_null() {
        srcptr = srcptr.add(1);
        snprintf!(
            destptr,
            destbuffer
                .as_mut_ptr()
                .add(size_of_val(&destbuffer))
                .offset_from(destptr) as usize,
            "%s",
            srcptr
        );
    }

    /*
     * And rewrite the data.  Since we write in a single kernel call, this
     * update should appear atomic to onlookers.
     */
    /* size_t is converted to int */
    len = strlen(destbuffer.as_ptr()) as c_int;
    *errno() = 0;
    pgstat_report_wait_start(WAIT_EVENT_LOCK_FILE_ADDTODATADIR_WRITE);
    /* len is converted to size_t for the argument, to ssize_t for the comparison */
    if pg_pwrite(fd, destbuffer.as_ptr() as *const c_void, len as usize, 0) != len as isize {
        pgstat_report_wait_end();
        /* if write didn't set errno, assume problem is no disk space */
        if *errno() == 0 {
            *errno() = ENOSPC;
        }
        ereport!(
            LOG,
            errcode_for_file_access(),
            errmsg!(
                "could not write to file \"%s\": %m",
                DIRECTORY_LOCK_FILE.as_ptr()
            )
        );
        close(fd);
        return;
    }
    pgstat_report_wait_end();
    pgstat_report_wait_start(WAIT_EVENT_LOCK_FILE_ADDTODATADIR_SYNC);
    if pg_fsync(fd) != 0 {
        ereport!(
            LOG,
            errcode_for_file_access(),
            errmsg!(
                "could not write to file \"%s\": %m",
                DIRECTORY_LOCK_FILE.as_ptr()
            )
        );
    }
    pgstat_report_wait_end();
    if close(fd) != 0 {
        ereport!(
            LOG,
            errcode_for_file_access(),
            errmsg!(
                "could not write to file \"%s\": %m",
                DIRECTORY_LOCK_FILE.as_ptr()
            )
        );
    }
}

/*
 * Recheck that the data directory lock file still exists with expected
 * content.  Return true if the lock file appears OK, false if it isn't.
 *
 * We call this periodically in the postmaster.  The idea is that if the
 * lock file has been removed or replaced by another postmaster, we should
 * do a panic database shutdown.  Therefore, we should return true if there
 * is any doubt: we do not want to cause a panic shutdown unnecessarily.
 * Transient failures like EINTR or ENFILE should not cause us to fail.
 * (If there really is something wrong, we'll detect it on a future recheck.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RecheckDataDirLockFile() -> bool {
    pg_func!(RecheckDataDirLockFile);
    let fd: c_int;
    let len: c_int;
    let file_pid: c_long;
    /* uninitialized in the C */
    let mut buffer: [c_char; BLCKSZ as usize] = [0; BLCKSZ as usize];

    fd = open(DIRECTORY_LOCK_FILE.as_ptr(), O_RDWR | PG_BINARY, 0);
    if fd < 0 {
        /*
         * There are many foreseeable false-positive error conditions.  For
         * safety, fail only on enumerated clearly-something-is-wrong
         * conditions.
         */
        match *errno() {
            ENOENT | ENOTDIR => {
                /* disaster */
                ereport!(
                    LOG,
                    errcode_for_file_access(),
                    errmsg!(
                        "could not open file \"%s\": %m",
                        DIRECTORY_LOCK_FILE.as_ptr()
                    )
                );
                return false;
            }
            _ => {
                /* non-fatal, at least for now */
                ereport!(
                    LOG,
                    errcode_for_file_access(),
                    errmsg!(
                        "could not open file \"%s\": %m; continuing anyway",
                        DIRECTORY_LOCK_FILE.as_ptr()
                    )
                );
                return true;
            }
        }
    }
    pgstat_report_wait_start(WAIT_EVENT_LOCK_FILE_RECHECKDATADIR_READ);
    /* ssize_t is converted to int */
    len = read(
        fd,
        buffer.as_mut_ptr() as *mut c_void,
        size_of_val(&buffer) - 1,
    ) as c_int;
    pgstat_report_wait_end();
    if len < 0 {
        ereport!(
            LOG,
            errcode_for_file_access(),
            errmsg!(
                "could not read from file \"%s\": %m",
                DIRECTORY_LOCK_FILE.as_ptr()
            )
        );
        close(fd);
        return true; /* treat read failure as nonfatal */
    }
    /* 0 <= len < sizeof(buffer), from read() */
    *buffer.as_mut_ptr().add(len as usize) = b'\0' as c_char;
    close(fd);
    file_pid = atol(buffer.as_ptr());
    /* the pid_t is converted to long for the comparison */
    if file_pid == getpid() as c_long {
        return true; /* all is well */
    }

    /* Trouble: someone's overwritten the lock file */
    ereport!(
        LOG,
        errmsg!(
            "lock file \"%s\" contains wrong PID: %ld instead of %ld",
            DIRECTORY_LOCK_FILE.as_ptr(),
            file_pid,
            getpid() as c_long
        )
    );
    false
}

/*-------------------------------------------------------------------------
 *				Version checking support
 *-------------------------------------------------------------------------
 */

/*
 * Determine whether the PG_VERSION file in directory `path' indicates
 * a data version compatible with the version of this program.
 *
 * If compatible, return. Otherwise, ereport(FATAL).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ValidatePgVersion(path: *const c_char) {
    pg_func!(ValidatePgVersion);
    /* uninitialized in the C */
    let mut full_path: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
    let file: *mut FILE;
    let ret: c_int;
    let file_major: c_long;
    let my_major: c_long;
    let mut endptr: *mut c_char = null_mut();
    /* uninitialized in the C */
    let mut file_version_string: [c_char; 64] = [0; 64];
    let my_version_string: *const c_char = PG_VERSION.as_ptr();

    my_major = strtol(my_version_string, &raw mut endptr, 10);

    snprintf!(
        full_path.as_mut_ptr(),
        size_of_val(&full_path),
        "%s/PG_VERSION",
        path
    );

    file = AllocateFile(full_path.as_ptr(), c"r".as_ptr());
    if file.is_null() {
        if *errno() == ENOENT {
            ereport!(
                FATAL,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("\"%s\" is not a valid data directory", path),
                errdetail!("File \"%s\" is missing.", full_path.as_ptr())
            );
        } else {
            ereport!(
                FATAL,
                errcode_for_file_access(),
                errmsg!("could not open file \"%s\": %m", full_path.as_ptr())
            );
        }
    }

    file_version_string[0] = b'\0' as c_char;
    /* fscanf() is variadic: "%63s" takes a char * */
    ret = fscanf(file, c"%63s".as_ptr(), file_version_string.as_mut_ptr());
    file_major = strtol(file_version_string.as_ptr(), &raw mut endptr, 10);

    if ret != 1 || endptr == file_version_string.as_mut_ptr() {
        ereport!(
            FATAL,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("\"%s\" is not a valid data directory", path),
            errdetail!(
                "File \"%s\" does not contain valid data.",
                full_path.as_ptr()
            ),
            errhint!("You might need to initdb.")
        );
    }

    FreeFile(file);

    if my_major != file_major {
        ereport!(
            FATAL,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("database files are incompatible with server"),
            errdetail!(
                "The data directory was initialized by PostgreSQL version %s, which is not compatible with this version %s.",
                file_version_string.as_ptr(),
                my_version_string
            )
        );
    }
}

/*-------------------------------------------------------------------------
 *				Library preload support
 *-------------------------------------------------------------------------
 */

/*
 * GUC variables: lists of library names to be preloaded at postmaster
 * start and at backend start
 */
#[unsafe(no_mangle)]
pub static mut session_preload_libraries_string: *mut c_char = null_mut();
#[unsafe(no_mangle)]
pub static mut shared_preload_libraries_string: *mut c_char = null_mut();
#[unsafe(no_mangle)]
pub static mut local_preload_libraries_string: *mut c_char = null_mut();

/* Flag telling that we are loading shared_preload_libraries */
#[unsafe(no_mangle)]
pub static mut process_shared_preload_libraries_in_progress: bool = false;
#[unsafe(no_mangle)]
pub static mut process_shared_preload_libraries_done: bool = false;

#[unsafe(no_mangle)]
pub static mut shmem_request_hook: shmem_request_hook_type = None;
#[unsafe(no_mangle)]
pub static mut process_shmem_requests_in_progress: bool = false;

/* each has the type miscadmin.h declares for it */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut *mut c_char; 2] = [
            &raw mut pg_sys::session_preload_libraries_string,
            &raw mut session_preload_libraries_string,
        ];
        let _: [*mut *mut c_char; 2] = [
            &raw mut pg_sys::shared_preload_libraries_string,
            &raw mut shared_preload_libraries_string,
        ];
        let _: [*mut *mut c_char; 2] = [
            &raw mut pg_sys::local_preload_libraries_string,
            &raw mut local_preload_libraries_string,
        ];
        let _: [*mut bool; 2] = [
            &raw mut pg_sys::process_shared_preload_libraries_in_progress,
            &raw mut process_shared_preload_libraries_in_progress,
        ];
        let _: [*mut bool; 2] = [
            &raw mut pg_sys::process_shared_preload_libraries_done,
            &raw mut process_shared_preload_libraries_done,
        ];
        let _: [*mut shmem_request_hook_type; 2] = [
            &raw mut pg_sys::shmem_request_hook,
            &raw mut shmem_request_hook,
        ];
        let _: [*mut bool; 2] = [
            &raw mut pg_sys::process_shmem_requests_in_progress,
            &raw mut process_shmem_requests_in_progress,
        ];
    }
};

/*
 * load the shared libraries listed in 'libraries'
 *
 * 'gucname': name of GUC variable, for error reports
 * 'restricted': if true, force libraries to be in $libdir/plugins/
 */
unsafe fn load_libraries(libraries: *const c_char, gucname: *const c_char, restricted: bool) {
    pg_func!(load_libraries);
    let rawstring: *mut c_char;
    let mut elemlist: *mut List = NIL;
    let mut l: *mut ListCell;

    if libraries.is_null() || *libraries == b'\0' as c_char {
        return; /* nothing to do */
    }

    /* Need a modifiable copy of string */
    rawstring = pstrdup(libraries);

    /* Parse string into list of filename paths */
    if !SplitDirectoriesString(rawstring, b',' as c_char, &raw mut elemlist) {
        /* syntax error in list */
        list_free_deep(elemlist);
        pfree(rawstring as *mut c_void);
        ereport!(
            LOG,
            errcode(ERRCODE_SYNTAX_ERROR),
            errmsg!("invalid list syntax in parameter \"%s\"", gucname)
        );
        return;
    }

    foreach!(l, elemlist, {
        /* Note that filename was already canonicalized */
        let mut filename: *mut c_char = *lfirst(l) as *mut c_char;
        let mut expanded: *mut c_char = null_mut();

        /* If restricting, insert $libdir/plugins if not mentioned already */
        if restricted && first_dir_separator(filename).is_null() {
            expanded = psprintf!("$libdir/plugins/%s", filename);
            filename = expanded;
        }
        load_file(filename, restricted);
        ereport!(DEBUG1, errmsg_internal!("loaded library \"%s\"", filename));
        if !expanded.is_null() {
            pfree(expanded as *mut c_void);
        }
    });

    list_free_deep(elemlist);
    pfree(rawstring as *mut c_void);
}

/*
 * process any libraries that should be preloaded at postmaster start
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn process_shared_preload_libraries() {
    process_shared_preload_libraries_in_progress = true;
    load_libraries(
        shared_preload_libraries_string,
        c"shared_preload_libraries".as_ptr(),
        false,
    );
    process_shared_preload_libraries_in_progress = false;
    process_shared_preload_libraries_done = true;
}

/*
 * process any libraries that should be preloaded at backend start
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn process_session_preload_libraries() {
    load_libraries(
        session_preload_libraries_string,
        c"session_preload_libraries".as_ptr(),
        false,
    );
    load_libraries(
        local_preload_libraries_string,
        c"local_preload_libraries".as_ptr(),
        true,
    );
}

/*
 * process any shared memory requests from preloaded libraries
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn process_shmem_requests() {
    process_shmem_requests_in_progress = true;
    /* the hook is read twice, as in the C */
    if core::ptr::read(&raw const shmem_request_hook).is_some() {
        core::ptr::read(&raw const shmem_request_hook).unwrap_unchecked()();
    }
    process_shmem_requests_in_progress = false;
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_bindtextdomain(domain: *const c_char) {
    #[cfg(ENABLE_NLS)]
    if *(&raw const my_exec_path).cast::<c_char>() != b'\0' as c_char {
        /* uninitialized in the C */
        let mut locale_path: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];

        get_locale_path(
            (&raw const my_exec_path).cast::<c_char>(),
            locale_path.as_mut_ptr(),
        );
        bindtextdomain(domain, locale_path.as_ptr());
        pg_bind_textdomain_codeset(domain);
    }
    #[cfg(not(ENABLE_NLS))]
    let _ = domain;
}
