/*-------------------------------------------------------------------------
 *
 * postmaster.rs
 *	  This program acts as a clearing house for requests to the
 *	  POSTGRES system.  Frontend programs connect to the Postmaster,
 *	  and postmaster forks a new backend process to handle the
 *	  connection.
 *
 *	  The postmaster also manages system-wide operations such as
 *	  startup and shutdown. The postmaster itself doesn't do those
 *	  operations, mind you --- it just forks off a subprocess to do them
 *	  at the right times.  It also takes care of resetting the system
 *	  if a backend crashes.
 *
 *	  The postmaster process creates the shared memory and semaphore
 *	  pools during startup, but as a rule does not touch them itself.
 *	  In particular, it is not a member of the PGPROC array of backends
 *	  and so it cannot participate in lock-manager operations.  Keeping
 *	  the postmaster away from shared memory operations makes it simpler
 *	  and more reliable.  The postmaster is almost always able to recover
 *	  from crashes of individual backends by resetting shared memory;
 *	  if it did much with shared memory then it would be prone to crashing
 *	  along with the backends.
 *
 *	  When a request message is received, we now fork() immediately.
 *	  The child process performs authentication of the request, and
 *	  then becomes a backend if successful.  This allows the auth code
 *	  to be written in a simple single-threaded style (as opposed to the
 *	  crufty "poor man's multitasking" code that used to be needed).
 *	  More importantly, it ensures that blockages in non-multithreaded
 *	  libraries like SSL or PAM cannot cause denial of service to other
 *	  clients.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/postmaster/postmaster.rs
 *
 * NOTES
 *
 * Initialization:
 *		The Postmaster sets up shared memory data structures
 *		for the backends.
 *
 * Synchronization:
 *		The Postmaster shares memory with the backends but should avoid
 *		touching shared memory, so as not to become stuck if a crashing
 *		backend screws up locks or shared memory.  Likewise, the Postmaster
 *		should never block on messages from frontend clients.
 *
 * Garbage Collection:
 *		The Postmaster cleans up after backends if they have an emergency
 *		exit and/or core dump.
 *
 * Error Reporting:
 *		Use write_stderr() only for reporting "interactive" errors
 *		(essentially, bogus arguments on the command line).  Once the
 *		postmaster is launched, use ereport().
 *
 * Ported from postmaster.c.
 *
 * Port notes.
 *
 * The C's forward declarations of its static functions have no
 * counterpart.  BackendTypeMask is the C's private struct, #[repr(C)] and
 * passed by value as the C passes it; btmask_add() and btmask_all_except()
 * are macros of the C that build a compound-literal array and pass its
 * length and address to btmask_add_n() and btmask_all_except_n(): they are
 * private functions generic over the array's length, which do the same.
 * PMState and StartupStatusEnum are the C's enums: unsigned ints, as clang
 * gives an enum without negative values, with one constant per
 * enumerator.  NoShutdown and the other shutdown modes, MAXLISTEN,
 * SIGKILL_CHILDREN_AFTER_SECS, OPTS_FILE and MAX_BGWORKERS_TO_LAUNCH are
 * the C's #defines, as constants of the type the C's expressions give them.
 *
 * The six pending_pm_* flags are `volatile sig_atomic_t` in the C, set by
 * the signal handlers: each is read with read_volatile and written with
 * write_volatile, once at each place the C reads or writes it.  The signal
 * handlers (handle_pm_*_signal, dummy_handler) and the two on_proc_exit
 * callbacks are private `unsafe extern "C" fn`s with the C's parameter
 * types; nothing compares their addresses.  The handlers set their flags
 * and the latch, and nothing else, as the C's do.
 *
 * ExitPostmaster is `pg_noreturn` in the C and `-> !` here; it calls
 * proc_exit(), which the bindings declare returning void, so its end is
 * pg_unreachable().  PostmasterMain is `pg_noreturn` in postmaster.h, but
 * the bindings, and so the signature here, have it returning void; its
 * body ends in abort(), as the C's does.
 *
 * Stack frames.  Every backend runs on top of PostmasterMain, ServerLoop
 * and BackendStartup, so their frames are part of the depth at which a
 * runaway recursion stops, which the regression tests compare.  Each
 * function carries the inlining that clang gave it in the C object:
 * #[inline(never)] where the C object has a symbol of its own,
 * #[inline(always)] where it has none, so that the large locals
 * (ServerLoop's events[], CleanupBackend's namebuf[],
 * report_fork_failure_to_client's buffer[], checkControlFile's path[])
 * land in the same frames as in the C.  The C's char buffers and the event
 * array are filled in by callees before they are read: they are
 * MaybeUninit, so that no memset is added.
 *
 * Arrays (io_worker_children[], ListenSockets[], argv[], events[]) are
 * addressed through pointers, as the C does, without a bounds check.
 *
 * #ifdef EXEC_BACKEND, USE_SSL, USE_BONJOUR, USE_SYSTEMD, HAVE_SETSID,
 * HAVE_PTHREAD_IS_THREADED_NP, SIGTTIN, SIGTTOU and SIGXFSZ are cfgs of the
 * same names (src/pg_sys/build.rs); #ifdef WIN32 is cfg(windows).
 * #ifdef USE_ASSERT_CHECKING is `if ASSERT_CHECKING`.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{CStr, c_char, c_int, c_long, c_void};
use core::mem::{MaybeUninit, offset_of, size_of};
use core::ptr::{null, null_mut, read_volatile, write_volatile};

use pg_sys::libc::{
    ENOENT, WEXITSTATUS, WIFEXITED, WIFSIGNALED, WTERMSIG, abort, atoi, environ, errno, strcmp,
    strlen,
};
use pg_sys::*;

pg_check_decl!(PostmasterMain(_, _));
pg_check_decl!(ClosePostmasterPorts(_));
pg_check_decl!(InitProcessGlobals());
pg_check_decl!(PostmasterMarkPIDForWorkerNotify(_));

/*
 * CountChildren and SignalChildren take a bitmask argument to represent
 * BackendTypes to count or signal.  Define a separate type and functions to
 * work with the bitmasks, to avoid accidentally passing a plain BackendType
 * in place of a bitmask or vice versa.
 */
#[repr(C)]
#[derive(Clone, Copy)]
struct BackendTypeMask {
    mask: uint32,
}

/* The C's layout (sizeof and offsetof from a C program with the C's definition). */
const _: () = assert!(size_of::<BackendTypeMask>() == 4);
const _: () = assert!(offset_of!(BackendTypeMask, mask) == 0);

const _: () = assert!(BACKEND_NUM_TYPES < 32, "too many backend types for uint32");

static BTYPE_MASK_ALL: BackendTypeMask = BackendTypeMask {
    mask: ((1 << BACKEND_NUM_TYPES) - 1) as uint32,
};
static BTYPE_MASK_NONE: BackendTypeMask = BackendTypeMask { mask: 0 };

#[inline(always)]
fn btmask(t: BackendType) -> BackendTypeMask {
    let mask: BackendTypeMask = BackendTypeMask {
        mask: (1 << t) as uint32,
    };

    mask
}

#[inline(always)]
unsafe fn btmask_add_n(
    mut mask: BackendTypeMask,
    nargs: c_int,
    t: *mut BackendType,
) -> BackendTypeMask {
    let mut i: c_int = 0;
    while i < nargs {
        mask.mask |= (1 << *t.add(i as usize)) as uint32;
        i += 1;
    }
    mask
}

/// ```c
/// #define btmask_add(mask, ...) \
///     btmask_add_n(mask, \
///         lengthof(((BackendType[]){__VA_ARGS__})), \
///         (BackendType[]){__VA_ARGS__} \
///     )
/// ```
///
/// The compound literal is the array `t`; lengthof() is a size_t, converted
/// to the int parameter.
#[inline(always)]
unsafe fn btmask_add<const N: usize>(
    mask: BackendTypeMask,
    mut t: [BackendType; N],
) -> BackendTypeMask {
    btmask_add_n(mask, N as c_int, t.as_mut_ptr())
}

#[inline(always)]
fn btmask_del(mut mask: BackendTypeMask, t: BackendType) -> BackendTypeMask {
    mask.mask &= !((1 << t) as uint32);
    mask
}

#[inline(always)]
unsafe fn btmask_all_except_n(nargs: c_int, t: *mut BackendType) -> BackendTypeMask {
    let mut mask: BackendTypeMask = BTYPE_MASK_ALL;

    let mut i: c_int = 0;
    while i < nargs {
        mask = btmask_del(mask, *t.add(i as usize));
        i += 1;
    }
    mask
}

/// ```c
/// #define btmask_all_except(...) \
///     btmask_all_except_n( \
///         lengthof(((BackendType[]){__VA_ARGS__})), \
///         (BackendType[]){__VA_ARGS__} \
///     )
/// ```
///
/// As btmask_add.
#[inline(always)]
unsafe fn btmask_all_except<const N: usize>(mut t: [BackendType; N]) -> BackendTypeMask {
    btmask_all_except_n(N as c_int, t.as_mut_ptr())
}

#[inline(always)]
fn btmask_contains(mask: BackendTypeMask, t: BackendType) -> bool {
    (mask.mask & ((1 << t) as uint32)) != 0
}

#[unsafe(no_mangle)]
pub static mut MyBgworkerEntry: *mut BackgroundWorker = null_mut();

/* The socket number we are listening for connections on */
#[unsafe(no_mangle)]
pub static mut PostPortNumber: c_int = DEF_PGPORT;

/* The directory names for Unix socket(s) */
#[unsafe(no_mangle)]
pub static mut Unix_socket_directories: *mut c_char = null_mut();

/* The TCP listen address(es) */
#[unsafe(no_mangle)]
pub static mut ListenAddresses: *mut c_char = null_mut();

/*
 * SuperuserReservedConnections is the number of backends reserved for
 * superuser use, and ReservedConnections is the number of backends reserved
 * for use by roles with privileges of the pg_use_reserved_connections
 * predefined role.  These are taken out of the pool of MaxConnections backend
 * slots, so the number of backend slots available for roles that are neither
 * superuser nor have privileges of pg_use_reserved_connections is
 * (MaxConnections - SuperuserReservedConnections - ReservedConnections).
 *
 * If the number of remaining slots is less than or equal to
 * SuperuserReservedConnections, only superusers can make new connections.  If
 * the number of remaining slots is greater than SuperuserReservedConnections
 * but less than or equal to
 * (SuperuserReservedConnections + ReservedConnections), only superusers and
 * roles with privileges of pg_use_reserved_connections can make new
 * connections.  Note that pre-existing superuser and
 * pg_use_reserved_connections connections don't count against the limits.
 */
#[unsafe(no_mangle)]
pub static mut SuperuserReservedConnections: c_int = 0;
#[unsafe(no_mangle)]
pub static mut ReservedConnections: c_int = 0;

/* The socket(s) we're listening to. */
const MAXLISTEN: c_int = 64;
static mut NumListenSockets: c_int = 0;
static mut ListenSockets: *mut pgsocket = null_mut();

/* still more option variables */
#[unsafe(no_mangle)]
pub static mut EnableSSL: bool = false;

#[unsafe(no_mangle)]
pub static mut PreAuthDelay: c_int = 0;
#[unsafe(no_mangle)]
pub static mut AuthenticationTimeout: c_int = 60;

#[unsafe(no_mangle)]
pub static mut log_hostname: bool = false; /* for ps display and logging */

#[unsafe(no_mangle)]
pub static mut enable_bonjour: bool = false;
#[unsafe(no_mangle)]
pub static mut bonjour_name: *mut c_char = null_mut();
#[unsafe(no_mangle)]
pub static mut restart_after_crash: bool = true;
#[unsafe(no_mangle)]
pub static mut remove_temp_files_after_crash: bool = true;

/*
 * When terminating child processes after fatal errors, like a crash of a
 * child process, we normally send SIGQUIT -- and most other comments in this
 * file are written on the assumption that we do -- but developers might
 * prefer to use SIGABRT to collect per-child core dumps.
 */
#[unsafe(no_mangle)]
pub static mut send_abort_for_crash: bool = false;
#[unsafe(no_mangle)]
pub static mut send_abort_for_kill: bool = false;

/* special child processes; NULL when not running */
static mut StartupPMChild: *mut PMChild = null_mut();
static mut BgWriterPMChild: *mut PMChild = null_mut();
static mut CheckpointerPMChild: *mut PMChild = null_mut();
static mut WalWriterPMChild: *mut PMChild = null_mut();
static mut WalReceiverPMChild: *mut PMChild = null_mut();
static mut WalSummarizerPMChild: *mut PMChild = null_mut();
static mut AutoVacLauncherPMChild: *mut PMChild = null_mut();
static mut PgArchPMChild: *mut PMChild = null_mut();
static mut SysLoggerPMChild: *mut PMChild = null_mut();
static mut SlotSyncWorkerPMChild: *mut PMChild = null_mut();

/* Startup process's status */
type StartupStatusEnum = core::ffi::c_uint;
const STARTUP_NOT_RUNNING: StartupStatusEnum = 0;
const STARTUP_RUNNING: StartupStatusEnum = 1;
const STARTUP_SIGNALED: StartupStatusEnum = 2; /* we sent it a SIGQUIT or SIGKILL */
const STARTUP_CRASHED: StartupStatusEnum = 3;

static mut StartupStatus: StartupStatusEnum = STARTUP_NOT_RUNNING;

/* Startup/shutdown state */
const NoShutdown: c_int = 0;
const SmartShutdown: c_int = 1;
const FastShutdown: c_int = 2;
const ImmediateShutdown: c_int = 3;

static mut Shutdown: c_int = NoShutdown;

static mut FatalError: bool = false; /* T if recovering from backend crash */

/*
 * We use a simple state machine to control startup, shutdown, and
 * crash recovery (which is rather like shutdown followed by startup).
 *
 * After doing all the postmaster initialization work, we enter PM_STARTUP
 * state and the startup process is launched. The startup process begins by
 * reading the control file and other preliminary initialization steps.
 * In a normal startup, or after crash recovery, the startup process exits
 * with exit code 0 and we switch to PM_RUN state.  However, archive recovery
 * is handled specially since it takes much longer and we would like to support
 * hot standby during archive recovery.
 *
 * When the startup process is ready to start archive recovery, it signals the
 * postmaster, and we switch to PM_RECOVERY state. The background writer and
 * checkpointer are already running (as these are launched during PM_STARTUP),
 * and the startup process continues applying WAL.  If Hot Standby is enabled,
 * then, after reaching a consistent point in WAL redo, startup process
 * signals us again, and we switch to PM_HOT_STANDBY state and begin accepting
 * connections to perform read-only queries.  When archive recovery is
 * finished, the startup process exits with exit code 0 and we switch to
 * PM_RUN state.
 *
 * Normal child backends can only be launched when we are in PM_RUN or
 * PM_HOT_STANDBY state.  (connsAllowed can also restrict launching.)
 * In other states we handle connection requests by launching "dead-end"
 * child processes, which will simply send the client an error message and
 * quit.  (We track these in the ActiveChildList so that we can know when they
 * are all gone; this is important because they're still connected to shared
 * memory, and would interfere with an attempt to destroy the shmem segment,
 * possibly leading to SHMALL failure when we try to make a new one.)
 * In PM_WAIT_DEAD_END state we are waiting for all the dead-end children
 * to drain out of the system, and therefore stop accepting connection
 * requests at all until the last existing child has quit (which hopefully
 * will not be very long).
 *
 * Notice that this state variable does not distinguish *why* we entered
 * states later than PM_RUN --- Shutdown and FatalError must be consulted
 * to find that out.  FatalError is never true in PM_RECOVERY, PM_HOT_STANDBY,
 * or PM_RUN states, nor in PM_WAIT_XLOG_SHUTDOWN states (because we don't
 * enter those states when trying to recover from a crash).  It can be true in
 * PM_STARTUP state, because we don't clear it until we've successfully
 * started WAL redo.
 */
type PMState = core::ffi::c_uint;
const PM_INIT: PMState = 0; /* postmaster starting */
const PM_STARTUP: PMState = 1; /* waiting for startup subprocess */
const PM_RECOVERY: PMState = 2; /* in archive recovery mode */
const PM_HOT_STANDBY: PMState = 3; /* in hot standby mode */
const PM_RUN: PMState = 4; /* normal "database is alive" state */
const PM_STOP_BACKENDS: PMState = 5; /* need to stop remaining backends */
const PM_WAIT_BACKENDS: PMState = 6; /* waiting for live backends to exit */
const PM_WAIT_XLOG_SHUTDOWN: PMState = 7; /* waiting for checkpointer to do shutdown ckpt */
const PM_WAIT_XLOG_ARCHIVAL: PMState = 8; /* waiting for archiver and walsenders to finish */
const PM_WAIT_IO_WORKERS: PMState = 9; /* waiting for io workers to exit */
const PM_WAIT_CHECKPOINTER: PMState = 10; /* waiting for checkpointer to shut down */
const PM_WAIT_DEAD_END: PMState = 11; /* waiting for dead-end children to exit */
const PM_NO_CHILDREN: PMState = 12; /* all important children have exited */

static mut pmState: PMState = PM_INIT;

/*
 * While performing a "smart shutdown", we restrict new connections but stay
 * in PM_RUN or PM_HOT_STANDBY state until all the client backends are gone.
 * connsAllowed is a sub-state indicator showing the active restriction.
 * It is of no interest unless pmState is PM_RUN or PM_HOT_STANDBY.
 */
static mut connsAllowed: bool = true;

/* Start time of SIGKILL timeout during immediate shutdown or child crash */
/* Zero means timeout is not running */
static mut AbortStartTime: time_t = 0;

/* Length of said timeout */
const SIGKILL_CHILDREN_AFTER_SECS: c_int = 5;

#[unsafe(no_mangle)]
pub static mut ClientAuthInProgress: bool = false; /* T during new-client authentication */

#[unsafe(no_mangle)]
pub static mut redirection_done: bool = false; /* stderr redirected for syslogger? */

/* received START_AUTOVAC_LAUNCHER signal */
static mut start_autovac_launcher: bool = false;

/* the launcher needs to be signaled to communicate some condition */
static mut avlauncher_needs_signal: bool = false;

/* received START_WALRECEIVER signal */
static mut WalReceiverRequested: bool = false;

/* set when there's a worker that needs to be started up */
static mut StartWorkerNeeded: bool = true;
static mut HaveCrashedWorker: bool = false;

/* set when signals arrive */
static mut pending_pm_pmsignal: sig_atomic_t = 0;
static mut pending_pm_child_exit: sig_atomic_t = 0;
static mut pending_pm_reload_request: sig_atomic_t = 0;
static mut pending_pm_shutdown_request: sig_atomic_t = 0;
static mut pending_pm_fast_shutdown_request: sig_atomic_t = 0;
static mut pending_pm_immediate_shutdown_request: sig_atomic_t = 0;

/* event multiplexing object */
static mut pm_wait_set: *mut WaitEventSet = null_mut();

/* Set when and if SSL has been initialized properly */
#[cfg(USE_SSL)]
#[unsafe(no_mangle)]
pub static mut LoadedSSL: bool = false;

#[cfg(USE_BONJOUR)]
static mut bonjour_sdref: DNSServiceRef = null_mut();

/* State for IO worker management. */
static mut io_worker_launch_next_time: TimestampTz = 0;
static mut io_worker_count: c_int = 0;
static mut io_worker_children: [*mut PMChild; MAX_IO_WORKERS as usize] =
    [null_mut(); MAX_IO_WORKERS as usize];

/// The address of io_worker_children[i], computed as the C does, without
/// a bounds check: every caller's i is in [0, MAX_IO_WORKERS).
#[inline(always)]
unsafe fn io_worker_children_at(i: c_int) -> *mut *mut PMChild {
    (&raw mut io_worker_children)
        .cast::<*mut PMChild>()
        .add(i as usize)
}

#[cfg(windows)]
const WNOHANG: c_int = 0; /* ignored, so any integer value will do */

#[cfg(windows)]
static mut win32ChildQueue: HANDLE = null_mut();

#[cfg(windows)]
#[repr(C)]
struct win32_deadchild_waitinfo {
    waitHandle: HANDLE,
    procHandle: HANDLE,
    procId: DWORD,
}

/* Macros to check exit status of a child process */
#[inline(always)]
fn EXIT_STATUS_0(st: c_int) -> bool {
    st == 0
}
#[inline(always)]
fn EXIT_STATUS_1(st: c_int) -> bool {
    WIFEXITED(st) != 0 && WEXITSTATUS(st) == 1
}
#[inline(always)]
fn EXIT_STATUS_3(st: c_int) -> bool {
    WIFEXITED(st) != 0 && WEXITSTATUS(st) == 3
}

/*
 * File descriptors for pipe used to monitor if postmaster is alive.
 * First is POSTMASTER_FD_WATCH, second is POSTMASTER_FD_OWN.
 */
#[cfg(not(windows))]
#[unsafe(no_mangle)]
pub static mut postmaster_alive_fds: [c_int; 2] = [-1, -1];
/* Process handle of postmaster used for the same purpose on Windows */
#[cfg(windows)]
#[unsafe(no_mangle)]
pub static mut PostmasterHandle: HANDLE = null_mut();

/* The exported variables have the types postmaster/postmaster.h and the
 * other headers declare. */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut *mut BackgroundWorker; 2] =
            [&raw mut pg_sys::MyBgworkerEntry, &raw mut MyBgworkerEntry];
        let _: [*mut c_int; 2] = [&raw mut pg_sys::PostPortNumber, &raw mut PostPortNumber];
        let _: [*mut *mut c_char; 2] = [
            &raw mut pg_sys::Unix_socket_directories,
            &raw mut Unix_socket_directories,
        ];
        let _: [*mut *mut c_char; 2] = [&raw mut pg_sys::ListenAddresses, &raw mut ListenAddresses];
        let _: [*mut c_int; 2] = [
            &raw mut pg_sys::SuperuserReservedConnections,
            &raw mut SuperuserReservedConnections,
        ];
        let _: [*mut c_int; 2] = [
            &raw mut pg_sys::ReservedConnections,
            &raw mut ReservedConnections,
        ];
        let _: [*mut bool; 2] = [&raw mut pg_sys::EnableSSL, &raw mut EnableSSL];
        let _: [*mut c_int; 2] = [&raw mut pg_sys::PreAuthDelay, &raw mut PreAuthDelay];
        let _: [*mut c_int; 2] = [
            &raw mut pg_sys::AuthenticationTimeout,
            &raw mut AuthenticationTimeout,
        ];
        let _: [*mut bool; 2] = [&raw mut pg_sys::log_hostname, &raw mut log_hostname];
        let _: [*mut bool; 2] = [&raw mut pg_sys::enable_bonjour, &raw mut enable_bonjour];
        let _: [*mut *mut c_char; 2] = [&raw mut pg_sys::bonjour_name, &raw mut bonjour_name];
        let _: [*mut bool; 2] = [
            &raw mut pg_sys::restart_after_crash,
            &raw mut restart_after_crash,
        ];
        let _: [*mut bool; 2] = [
            &raw mut pg_sys::remove_temp_files_after_crash,
            &raw mut remove_temp_files_after_crash,
        ];
        let _: [*mut bool; 2] = [
            &raw mut pg_sys::send_abort_for_crash,
            &raw mut send_abort_for_crash,
        ];
        let _: [*mut bool; 2] = [
            &raw mut pg_sys::send_abort_for_kill,
            &raw mut send_abort_for_kill,
        ];
        let _: [*mut bool; 2] = [
            &raw mut pg_sys::ClientAuthInProgress,
            &raw mut ClientAuthInProgress,
        ];
        let _: [*mut bool; 2] = [&raw mut pg_sys::redirection_done, &raw mut redirection_done];
        #[cfg(USE_SSL)]
        let _: [*mut bool; 2] = [&raw mut pg_sys::LoadedSSL, &raw mut LoadedSSL];
        #[cfg(not(windows))]
        let _: [*mut [c_int; 2]; 2] = [
            &raw mut pg_sys::postmaster_alive_fds,
            &raw mut postmaster_alive_fds,
        ];
        #[cfg(windows)]
        let _: [*mut HANDLE; 2] = [&raw mut pg_sys::PostmasterHandle, &raw mut PostmasterHandle];
    }
};

/*
 * Postmaster main entry point
 */
/* own symbol in the C object, and the bottom frame of every backend: keep it out of line */
#[inline(never)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PostmasterMain(argc: c_int, argv: *mut *mut c_char) {
    pg_func!(PostmasterMain);

    /* uninitialized in the C; pg_getopt_start() fills it in */
    let mut optctx: pg_getopt_ctx = core::mem::zeroed();
    let mut opt: c_int;
    let mut status: c_int;
    let mut userDoption: *mut c_char = null_mut();
    let mut listen_addr_saved: bool = false;
    let mut output_config_variable: *mut c_char = null_mut();

    InitProcessGlobals();

    PostmasterPid = MyProcPid;

    IsPostmasterEnvironment = true;

    /*
     * Start our win32 signal implementation
     */
    #[cfg(windows)]
    pgwin32_signal_initialize();

    /*
     * We should not be creating any files or directories before we check the
     * data directory (see checkDataDir()), but just in case set the umask to
     * the most restrictive (owner-only) permissions.
     *
     * checkDataDir() will reset the umask based on the data directory
     * permissions.
     */
    umask(PG_MODE_MASK_OWNER as mode_t);

    /*
     * By default, palloc() requests in the postmaster will be allocated in
     * the PostmasterContext, which is space that can be recycled by backends.
     * Allocated data that needs to be available to backends should be
     * allocated in TopMemoryContext.
     */
    PostmasterContext = AllocSetContextCreate(
        TopMemoryContext,
        c"Postmaster",
        /* ALLOCSET_DEFAULT_SIZES */
        ALLOCSET_DEFAULT_MINSIZE as Size,
        ALLOCSET_DEFAULT_INITSIZE as Size,
        ALLOCSET_DEFAULT_MAXSIZE as Size,
    );
    MemoryContextSwitchTo(PostmasterContext);

    /* Initialize paths to installation files */
    getInstallationPaths(*argv.add(0));

    /*
     * Set up signal handlers for the postmaster process.
     *
     * CAUTION: when changing this list, check for side-effects on the signal
     * handling setup of child processes.  See tcop/postgres.c,
     * bootstrap/bootstrap.c, postmaster/bgwriter.c, postmaster/walwriter.c,
     * postmaster/autovacuum.c, postmaster/pgarch.c, postmaster/syslogger.c,
     * postmaster/bgworker.c and postmaster/checkpointer.c.
     */
    pqinitmask();
    sigprocmask(SIG_SETMASK, &raw const BlockSig, null_mut());

    pqsignal(SIGHUP, Some(handle_pm_reload_request_signal));
    pqsignal(SIGINT, Some(handle_pm_shutdown_request_signal));
    pqsignal(SIGQUIT, Some(handle_pm_shutdown_request_signal));
    pqsignal(SIGTERM, Some(handle_pm_shutdown_request_signal));
    pqsignal(SIGALRM, PG_SIG_IGN()); /* ignored */
    pqsignal(SIGPIPE, PG_SIG_IGN()); /* ignored */
    pqsignal(SIGUSR1, Some(handle_pm_pmsignal_signal));
    pqsignal(SIGUSR2, Some(dummy_handler)); /* unused, reserve for children */
    pqsignal(SIGCHLD, Some(handle_pm_child_exit_signal));

    /* This may configure SIGURG, depending on platform. */
    InitializeWaitEventSupport();
    InitProcessLocalLatch();

    /*
     * No other place in Postgres should touch SIGTTIN/SIGTTOU handling.  We
     * ignore those signals in a postmaster environment, so that there is no
     * risk of a child process freezing up due to writing to stderr.  But for
     * a standalone backend, their default handling is reasonable.  Hence, all
     * child processes should just allow the inherited settings to stand.
     */
    #[cfg(SIGTTIN)]
    pqsignal(SIGTTIN, PG_SIG_IGN()); /* ignored */
    #[cfg(SIGTTOU)]
    pqsignal(SIGTTOU, PG_SIG_IGN()); /* ignored */

    /* ignore SIGXFSZ, so that ulimit violations work like disk full */
    #[cfg(SIGXFSZ)]
    pqsignal(SIGXFSZ, PG_SIG_IGN()); /* ignored */

    /* Begin accepting signals. */
    sigprocmask(SIG_SETMASK, &raw const UnBlockSig, null_mut());

    /*
     * Options setup
     */
    InitializeGUCOptions();

    /*
     * Parse command-line options.  CAUTION: keep this in sync with
     * tcop/postgres.c (the option sets should not conflict) and with the
     * common help() function in main/main.c.
     */
    pg_getopt_start(
        &raw mut optctx,
        argc,
        argv,
        c"B:bC:c:D:d:EeFf:h:ijk:lN:OPp:r:S:sTt:W:-:".as_ptr(),
    );
    optctx.opterr = 1;
    loop {
        opt = pg_getopt_next(&raw mut optctx);
        if opt == -1 {
            break;
        }
        match opt {
            x if x == b'B' as c_int => {
                SetConfigOption(
                    c"shared_buffers".as_ptr(),
                    optctx.optarg,
                    PGC_POSTMASTER,
                    PGC_S_ARGV,
                );
            }

            x if x == b'b' as c_int => {
                /* Undocumented flag used for binary upgrades */
                IsBinaryUpgrade = true;
            }

            x if x == b'C' as c_int => {
                output_config_variable = strdup(optctx.optarg);
            }

            /* case '-': falls through to case 'c' */
            x if x == b'-' as c_int || x == b'c' as c_int => {
                if x == b'-' as c_int {
                    /*
                     * Error if the user misplaced a special must-be-first option
                     * for dispatching to a subprogram.  parse_dispatch_option()
                     * returns DISPATCH_POSTMASTER if it doesn't find a match, so
                     * error for anything else.
                     */
                    if parse_dispatch_option(optctx.optarg) != DISPATCH_POSTMASTER {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_SYNTAX_ERROR),
                            errmsg!("--%s must be first argument", optctx.optarg)
                        );
                    }

                    /* pg_fallthrough; */
                }
                {
                    let mut name: *mut c_char = null_mut(); /* uninitialized in the C */
                    let mut value: *mut c_char = null_mut(); /* uninitialized in the C */

                    ParseLongOption(optctx.optarg, &raw mut name, &raw mut value);
                    if value.is_null() {
                        if opt == b'-' as c_int {
                            ereport!(
                                ERROR,
                                errcode(ERRCODE_SYNTAX_ERROR),
                                errmsg!("--%s requires a value", optctx.optarg)
                            );
                        } else {
                            ereport!(
                                ERROR,
                                errcode(ERRCODE_SYNTAX_ERROR),
                                errmsg!("-c %s requires a value", optctx.optarg)
                            );
                        }
                    }

                    SetConfigOption(name, value, PGC_POSTMASTER, PGC_S_ARGV);
                    pfree(name.cast());
                    pfree(value.cast());
                }
            }

            x if x == b'D' as c_int => {
                userDoption = strdup(optctx.optarg);
            }

            x if x == b'd' as c_int => {
                set_debug_options(atoi(optctx.optarg), PGC_POSTMASTER, PGC_S_ARGV);
            }

            x if x == b'E' as c_int => {
                SetConfigOption(
                    c"log_statement".as_ptr(),
                    c"all".as_ptr(),
                    PGC_POSTMASTER,
                    PGC_S_ARGV,
                );
            }

            x if x == b'e' as c_int => {
                SetConfigOption(
                    c"datestyle".as_ptr(),
                    c"euro".as_ptr(),
                    PGC_POSTMASTER,
                    PGC_S_ARGV,
                );
            }

            x if x == b'F' as c_int => {
                SetConfigOption(
                    c"fsync".as_ptr(),
                    c"false".as_ptr(),
                    PGC_POSTMASTER,
                    PGC_S_ARGV,
                );
            }

            x if x == b'f' as c_int => {
                if !set_plan_disabling_options(optctx.optarg, PGC_POSTMASTER, PGC_S_ARGV) {
                    write_stderr!(
                        "%s: invalid argument for option -f: \"%s\"\n",
                        progname,
                        optctx.optarg
                    );
                    ExitPostmaster(1);
                }
            }

            x if x == b'h' as c_int => {
                SetConfigOption(
                    c"listen_addresses".as_ptr(),
                    optctx.optarg,
                    PGC_POSTMASTER,
                    PGC_S_ARGV,
                );
            }

            x if x == b'i' as c_int => {
                SetConfigOption(
                    c"listen_addresses".as_ptr(),
                    c"*".as_ptr(),
                    PGC_POSTMASTER,
                    PGC_S_ARGV,
                );
            }

            x if x == b'j' as c_int => { /* only used by interactive backend */ }

            x if x == b'k' as c_int => {
                SetConfigOption(
                    c"unix_socket_directories".as_ptr(),
                    optctx.optarg,
                    PGC_POSTMASTER,
                    PGC_S_ARGV,
                );
            }

            x if x == b'l' as c_int => {
                SetConfigOption(
                    c"ssl".as_ptr(),
                    c"true".as_ptr(),
                    PGC_POSTMASTER,
                    PGC_S_ARGV,
                );
            }

            x if x == b'N' as c_int => {
                SetConfigOption(
                    c"max_connections".as_ptr(),
                    optctx.optarg,
                    PGC_POSTMASTER,
                    PGC_S_ARGV,
                );
            }

            x if x == b'O' as c_int => {
                SetConfigOption(
                    c"allow_system_table_mods".as_ptr(),
                    c"true".as_ptr(),
                    PGC_POSTMASTER,
                    PGC_S_ARGV,
                );
            }

            x if x == b'P' as c_int => {
                SetConfigOption(
                    c"ignore_system_indexes".as_ptr(),
                    c"true".as_ptr(),
                    PGC_POSTMASTER,
                    PGC_S_ARGV,
                );
            }

            x if x == b'p' as c_int => {
                SetConfigOption(c"port".as_ptr(), optctx.optarg, PGC_POSTMASTER, PGC_S_ARGV);
            }

            x if x == b'r' as c_int => { /* only used by single-user backend */ }

            x if x == b'S' as c_int => {
                SetConfigOption(
                    c"work_mem".as_ptr(),
                    optctx.optarg,
                    PGC_POSTMASTER,
                    PGC_S_ARGV,
                );
            }

            x if x == b's' as c_int => {
                SetConfigOption(
                    c"log_statement_stats".as_ptr(),
                    c"true".as_ptr(),
                    PGC_POSTMASTER,
                    PGC_S_ARGV,
                );
            }

            x if x == b'T' as c_int => {
                /*
                 * This option used to be defined as sending SIGSTOP after a
                 * backend crash, but sending SIGABRT seems more useful.
                 */
                SetConfigOption(
                    c"send_abort_for_crash".as_ptr(),
                    c"true".as_ptr(),
                    PGC_POSTMASTER,
                    PGC_S_ARGV,
                );
            }

            x if x == b't' as c_int => {
                let tmp: *const c_char = get_stats_option_name(optctx.optarg);

                if !tmp.is_null() {
                    SetConfigOption(tmp, c"true".as_ptr(), PGC_POSTMASTER, PGC_S_ARGV);
                } else {
                    write_stderr!(
                        "%s: invalid argument for option -t: \"%s\"\n",
                        progname,
                        optctx.optarg
                    );
                    ExitPostmaster(1);
                }
            }

            x if x == b'W' as c_int => {
                SetConfigOption(
                    c"post_auth_delay".as_ptr(),
                    optctx.optarg,
                    PGC_POSTMASTER,
                    PGC_S_ARGV,
                );
            }

            _ => {
                write_stderr!("Try \"%s --help\" for more information.\n", progname);
                ExitPostmaster(1);
            }
        }
    }

    /*
     * Postmaster accepts no non-option switch arguments.
     */
    if optctx.optind < argc {
        write_stderr!(
            "%s: invalid argument: \"%s\"\n",
            progname,
            *argv.add(optctx.optind as usize)
        );
        write_stderr!("Try \"%s --help\" for more information.\n", progname);
        ExitPostmaster(1);
    }

    /*
     * Locate the proper configuration files and data directory, and read
     * postgresql.conf for the first time.
     */
    if !SelectConfigFiles(userDoption, progname) {
        ExitPostmaster(2);
    }

    if !output_config_variable.is_null() {
        /*
         * If this is a runtime-computed GUC, it hasn't yet been initialized,
         * and the present value is not useful.  However, this is a convenient
         * place to print the value for most GUCs because it is safe to run
         * postmaster startup to this point even if the server is already
         * running.  For the handful of runtime-computed GUCs that we cannot
         * provide meaningful values for yet, we wait until later in
         * postmaster startup to print the value.  We won't be able to use -C
         * on running servers for those GUCs, but using this option now would
         * lead to incorrect results for them.
         */
        let flags: c_int = GetConfigOptionFlags(output_config_variable, true);

        if (flags & GUC_RUNTIME_COMPUTED) == 0 {
            /*
             * "-C guc" was specified, so print GUC's value and exit.  No
             * extra permission check is needed because the user is reading
             * inside the data dir.
             */
            let config_val: *const c_char = GetConfigOption(output_config_variable, false, false);

            puts(if !config_val.is_null() {
                config_val
            } else {
                c"".as_ptr()
            });
            ExitPostmaster(0);
        }

        /*
         * A runtime-computed GUC will be printed later on.  As we initialize
         * a server startup sequence, silence any log messages that may show
         * up in the output generated.  FATAL and more severe messages are
         * useful to show, even if one would only expect at least PANIC.  LOG
         * entries are hidden.
         */
        SetConfigOption(
            c"log_min_messages".as_ptr(),
            c"FATAL".as_ptr(),
            PGC_SUSET,
            PGC_S_OVERRIDE,
        );
    }

    /* Verify that DataDir looks reasonable */
    checkDataDir();

    /* Check that pg_control exists */
    checkControlFile();

    /* And switch working directory into it */
    ChangeToDataDir();

    /*
     * Check for invalid combinations of GUC settings.
     */
    if SuperuserReservedConnections.wrapping_add(ReservedConnections) >= MaxConnections {
        write_stderr!(
            "%s: \"superuser_reserved_connections\" (%d) plus \"reserved_connections\" (%d) must be less than \"max_connections\" (%d)\n",
            progname,
            SuperuserReservedConnections,
            ReservedConnections,
            MaxConnections
        );
        ExitPostmaster(1);
    }
    if XLogArchiveMode > ARCHIVE_MODE_OFF as c_int && wal_level == WAL_LEVEL_MINIMAL as c_int {
        ereport!(
            ERROR,
            errmsg!("WAL archival cannot be enabled when \"wal_level\" is \"minimal\"")
        );
    }
    if max_wal_senders > 0 && wal_level == WAL_LEVEL_MINIMAL as c_int {
        ereport!(
            ERROR,
            errmsg!(
                "WAL streaming (\"max_wal_senders\" > 0) requires \"wal_level\" to be \"replica\" or \"logical\""
            )
        );
    }
    if summarize_wal && wal_level == WAL_LEVEL_MINIMAL as c_int {
        ereport!(
            ERROR,
            errmsg!("WAL cannot be summarized when \"wal_level\" is \"minimal\"")
        );
    }
    if sync_replication_slots && wal_level == WAL_LEVEL_MINIMAL as c_int {
        ereport!(
            ERROR,
            errmsg!(
                "replication slot synchronization (\"sync_replication_slots\" = on) requires \"wal_level\" to be \"replica\" or \"logical\""
            )
        );
    }

    /*
     * Other one-time internal sanity checks can go here, if they are fast.
     * (Put any slow processing further down, after postmaster.pid creation.)
     */
    if !CheckDateTokenTables() {
        write_stderr!("%s: invalid datetoken tables, please fix\n", progname);
        ExitPostmaster(1);
    }

    /* For debugging: display postmaster environment */
    if message_level_is_interesting(DEBUG3) {
        /* extern char **environ; (pg_sys::libc) */
        let mut p: *mut *mut c_char;
        let mut si: StringInfoData = core::mem::zeroed(); /* uninitialized in the C */

        initStringInfo(&raw mut si);

        appendStringInfoString(&raw mut si, c"initial environment dump:".as_ptr());
        p = environ;
        while !(*p).is_null() {
            appendStringInfo!(&raw mut si, "\n%s", *p);
            p = p.add(1);
        }

        ereport!(DEBUG3, errmsg_internal!("%s", si.data));
        pfree(si.data.cast());
    }

    /*
     * Create lockfile for data directory.
     *
     * We want to do this before we try to grab the input sockets, because the
     * data directory interlock is more reliable than the socket-file
     * interlock (thanks to whoever decided to put socket files in /tmp :-().
     * For the same reason, it's best to grab the TCP socket(s) before the
     * Unix socket(s).
     *
     * Also note that this internally sets up the on_proc_exit function that
     * is responsible for removing both data directory and socket lockfiles;
     * so it must happen before opening sockets so that at exit, the socket
     * lockfiles go away after CloseServerPorts runs.
     */
    CreateDataDirLockFile(true);

    /*
     * Read the control file (for error checking and config info).
     *
     * Since we verify the control file's CRC, this has a useful side effect
     * on machines where we need a run-time test for CRC support instructions.
     * The postmaster will do the test once at startup, and then its child
     * processes will inherit the correct function pointer and not need to
     * repeat the test.
     */
    LocalProcessControlFile(false);

    /*
     * Register the apply launcher.  It's probably a good idea to call this
     * before any modules had a chance to take the background worker slots.
     */
    ApplyLauncherRegister();

    /*
     * Register the shared memory needs of all core subsystems.
     */
    RegisterBuiltinShmemCallbacks();

    /*
     * process any libraries that should be preloaded at postmaster start
     */
    process_shared_preload_libraries();

    /*
     * Initialize SSL library, if specified.
     */
    #[cfg(USE_SSL)]
    if EnableSSL {
        let _ = secure_initialize(true);
        LoadedSSL = true;
    }

    /*
     * Now that loadable modules have had their chance to alter any GUCs,
     * calculate MaxBackends and initialize the machinery to track child
     * processes.
     */
    InitializeMaxBackends();
    InitPostmasterChildSlots();

    /*
     * Calculate the size of the PGPROC fast-path lock arrays.
     */
    InitializeFastPathLocks();

    /*
     * Also call any legacy shmem request hooks that might've been installed
     * by preloaded libraries.
     *
     * Note: this must be done before ShmemCallRequestCallbacks(), because the
     * hooks may request LWLocks with RequestNamedLWLockTranche(), which in
     * turn affects the size of the LWLock array calculated in lwlock.c.
     */
    process_shmem_requests();

    /*
     * Ask all subsystems, including preloaded libraries, to register their
     * shared memory needs.
     */
    ShmemCallRequestCallbacks();

    /*
     * Now that loadable modules have had their chance to request additional
     * shared memory, determine the value of any runtime-computed GUCs that
     * depend on the amount of shared memory required.
     */
    InitializeShmemGUCs();

    /*
     * Now that modules have been loaded, we can process any custom resource
     * managers specified in the wal_consistency_checking GUC.
     */
    InitializeWalConsistencyChecking();

    /*
     * If -C was specified with a runtime-computed GUC, we held off printing
     * the value earlier, as the GUC was not yet initialized.  We handle -C
     * for most GUCs before we lock the data directory so that the option may
     * be used on a running server.  However, a handful of GUCs are runtime-
     * computed and do not have meaningful values until after locking the data
     * directory, and we cannot safely calculate their values earlier on a
     * running server.  At this point, such GUCs should be properly
     * initialized, and we haven't yet set up shared memory, so this is a good
     * time to handle the -C option for these special GUCs.
     */
    if !output_config_variable.is_null() {
        let config_val: *const c_char = GetConfigOption(output_config_variable, false, false);

        puts(if !config_val.is_null() {
            config_val
        } else {
            c"".as_ptr()
        });
        ExitPostmaster(0);
    }

    /*
     * Set up shared memory and semaphores.
     *
     * Note: if using SysV shmem and/or semas, each postmaster startup will
     * normally choose the same IPC keys.  This helps ensure that we will
     * clean up dead IPC objects if the postmaster crashes and is restarted.
     */
    CreateSharedMemoryAndSemaphores();

    /*
     * Estimate number of openable files.  This must happen after setting up
     * semaphores, because on some platforms semaphores count as open files.
     */
    set_max_safe_fds();

    /*
     * Initialize pipe (or process handle on Windows) that allows children to
     * wake up from sleep on postmaster death.
     */
    InitPostmasterDeathWatchHandle();

    #[cfg(windows)]
    {
        /*
         * Initialize I/O completion port used to deliver list of dead children.
         */
        win32ChildQueue = CreateIoCompletionPort(INVALID_HANDLE_VALUE, null_mut(), 0, 1);
        if win32ChildQueue.is_null() {
            ereport!(
                FATAL,
                errmsg!("could not create I/O completion port for child queue")
            );
        }
    }

    #[cfg(EXEC_BACKEND)]
    {
        /* Write out nondefault GUC settings for child processes to use */
        write_nondefault_variables(PGC_POSTMASTER);

        /*
         * Clean out the temp directory used to transmit parameters to child
         * processes (see internal_forkexec).  We must do this before launching
         * any child processes, else we have a race condition: we could remove a
         * parameter file before the child can read it.  It should be safe to do
         * so now, because we verified earlier that there are no conflicting
         * Postgres processes in this data directory.
         */
        RemovePgTempFilesInDir(PG_TEMP_FILES_DIR.as_ptr(), true, false);
    }

    /*
     * Forcibly remove the files signaling a standby promotion request.
     * Otherwise, the existence of those files triggers a promotion too early,
     * whether a user wants that or not.
     *
     * This removal of files is usually unnecessary because they can exist
     * only during a few moments during a standby promotion. However there is
     * a race condition: if pg_ctl promote is executed and creates the files
     * during a promotion, the files can stay around even after the server is
     * brought up to be the primary.  Then, if a new standby starts by using
     * the backup taken from the new primary, the files can exist at server
     * startup and must be removed in order to avoid an unexpected promotion.
     *
     * Note that promotion signal files need to be removed before the startup
     * process is invoked. Because, after that, they can be used by
     * postmaster's SIGUSR1 signal handler.
     */
    RemovePromoteSignalFiles();

    /* Do the same for logrotate signal file */
    RemoveLogrotateSignalFiles();

    /* Remove any outdated file holding the current log filenames. */
    if unlink(LOG_METAINFO_DATAFILE.as_ptr()) < 0 && *errno() != ENOENT {
        ereport!(
            LOG,
            errcode_for_file_access(),
            errmsg!(
                "could not remove file \"%s\": %m",
                LOG_METAINFO_DATAFILE.as_ptr()
            )
        );
    }

    /*
     * If enabled, start up syslogger collection subprocess
     */
    if Logging_collector {
        StartSysLogger();
    }

    /*
     * Reset whereToSendOutput from DestDebug (its starting state) to
     * DestNone. This stops ereport from sending log messages to stderr unless
     * Log_destination permits.  We don't do this until the postmaster is
     * fully launched, since startup failures may as well be reported to
     * stderr.
     *
     * If we are in fact disabling logging to stderr, first emit a log message
     * saying so, to provide a breadcrumb trail for users who may not remember
     * that their logging is configured to go somewhere else.
     */
    if (Log_destination & LOG_DESTINATION_STDERR) == 0 {
        ereport!(
            LOG,
            errmsg!("ending log output to stderr"),
            errhint!(
                "Future log output will go to log destination \"%s\".",
                Log_destination_string
            )
        );
    }

    whereToSendOutput = DestNone;

    /*
     * Report server startup in log.  While we could emit this much earlier,
     * it seems best to do so after starting the log collector, if we intend
     * to use one.
     */
    ereport!(LOG, errmsg!("starting %s", PG_VERSION_STR.as_ptr()));

    /*
     * Establish input sockets.
     *
     * First set up an on_proc_exit function that's charged with closing the
     * sockets again at postmaster shutdown.
     */
    ListenSockets = palloc(MAXLISTEN as usize * size_of::<pgsocket>()).cast();
    on_proc_exit(Some(CloseServerPorts), 0 as Datum);

    if !ListenAddresses.is_null() {
        let rawstring: *mut c_char;
        let mut elemlist: *mut List = null_mut(); /* uninitialized in the C */
        let mut l: *mut ListCell;
        let mut success: c_int = 0;

        /* Need a modifiable copy of ListenAddresses */
        rawstring = pstrdup(ListenAddresses);

        /* Parse string into list of hostnames */
        if !SplitGUCList(rawstring, b',' as c_char, &raw mut elemlist) {
            /* syntax error in list */
            ereport!(
                FATAL,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!(
                    "invalid list syntax in parameter \"%s\"",
                    c"listen_addresses".as_ptr()
                )
            );
        }

        foreach!(l, elemlist, {
            let curhost: *mut c_char = (*lfirst(l)).cast();

            if strcmp(curhost, c"*".as_ptr()) == 0 {
                status = ListenServerPort(
                    AF_UNSPEC,
                    null(),
                    PostPortNumber as u16,
                    null(),
                    ListenSockets,
                    &raw mut NumListenSockets,
                    MAXLISTEN,
                );
            } else {
                status = ListenServerPort(
                    AF_UNSPEC,
                    curhost,
                    PostPortNumber as u16,
                    null(),
                    ListenSockets,
                    &raw mut NumListenSockets,
                    MAXLISTEN,
                );
            }

            if status == STATUS_OK {
                success += 1;
                /* record the first successful host addr in lockfile */
                if !listen_addr_saved {
                    AddToDataDirLockFile(LOCK_FILE_LINE_LISTEN_ADDR, curhost);
                    listen_addr_saved = true;
                }
            } else {
                ereport!(
                    WARNING,
                    errmsg!("could not create listen socket for \"%s\"", curhost)
                );
            }
        });

        if success == 0 && !elemlist.is_null() {
            ereport!(FATAL, errmsg!("could not create any TCP/IP sockets"));
        }

        list_free(elemlist);
        pfree(rawstring.cast());
    }

    #[cfg(USE_BONJOUR)]
    {
        /* Register for Bonjour only if we opened TCP socket(s) */
        if enable_bonjour && NumListenSockets > 0 {
            let err: DNSServiceErrorType;

            /*
             * We pass 0 for interface_index, which will result in registering on
             * all "applicable" interfaces.  It's not entirely clear from the
             * DNS-SD docs whether this would be appropriate if we have bound to
             * just a subset of the available network interfaces.
             */
            err = DNSServiceRegister(
                &raw mut bonjour_sdref,
                0,
                0,
                bonjour_name,
                c"_postgresql._tcp.".as_ptr(),
                null(),
                null(),
                pg_hton16(PostPortNumber as uint16),
                0,
                null(),
                None,
                null_mut(),
            );
            if err != kDNSServiceErr_NoError as DNSServiceErrorType {
                ereport!(
                    LOG,
                    errmsg!("DNSServiceRegister() failed: error code %ld", err as c_long)
                );
            }

            /*
             * We don't bother to read the mDNS daemon's reply, and we expect that
             * it will automatically terminate our registration when the socket is
             * closed at postmaster termination.  So there's nothing more to be
             * done here.  However, the bonjour_sdref is kept around so that
             * forked children can close their copies of the socket.
             */
        }
    }

    if !Unix_socket_directories.is_null() {
        let rawstring: *mut c_char;
        let mut elemlist: *mut List = null_mut(); /* uninitialized in the C */
        let mut l: *mut ListCell;
        let mut success: c_int = 0;

        /* Need a modifiable copy of Unix_socket_directories */
        rawstring = pstrdup(Unix_socket_directories);

        /* Parse string into list of directories */
        if !SplitDirectoriesString(rawstring, b',' as c_char, &raw mut elemlist) {
            /* syntax error in list */
            ereport!(
                FATAL,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!(
                    "invalid list syntax in parameter \"%s\"",
                    c"unix_socket_directories".as_ptr()
                )
            );
        }

        foreach!(l, elemlist, {
            let socketdir: *mut c_char = (*lfirst(l)).cast();

            status = ListenServerPort(
                AF_UNIX,
                null(),
                PostPortNumber as u16,
                socketdir,
                ListenSockets,
                &raw mut NumListenSockets,
                MAXLISTEN,
            );

            if status == STATUS_OK {
                success += 1;
                /* record the first successful Unix socket in lockfile */
                if success == 1 {
                    AddToDataDirLockFile(LOCK_FILE_LINE_SOCKET_DIR, socketdir);
                }
            } else {
                ereport!(
                    WARNING,
                    errmsg!(
                        "could not create Unix-domain socket in directory \"%s\"",
                        socketdir
                    )
                );
            }
        });

        if success == 0 && !elemlist.is_null() {
            ereport!(FATAL, errmsg!("could not create any Unix-domain sockets"));
        }

        list_free_deep(elemlist);
        pfree(rawstring.cast());
    }

    /*
     * check that we have some socket to listen on
     */
    if NumListenSockets == 0 {
        ereport!(FATAL, errmsg!("no socket created for listening"));
    }

    /*
     * If no valid TCP ports, write an empty line for listen address,
     * indicating the Unix socket must be used.  Note that this line is not
     * added to the lock file until there is a socket backing it.
     */
    if !listen_addr_saved {
        AddToDataDirLockFile(LOCK_FILE_LINE_LISTEN_ADDR, c"".as_ptr());
    }

    /*
     * Record postmaster options.  We delay this till now to avoid recording
     * bogus options (eg, unusable port number).
     */
    if !CreateOptsFile(argc, argv, (&raw mut my_exec_path).cast::<c_char>()) {
        ExitPostmaster(1);
    }

    /*
     * Write the external PID file if requested
     */
    if !external_pid_file.is_null() {
        let fpidfile: *mut FILE = fopen(external_pid_file, c"w".as_ptr());

        if !fpidfile.is_null() {
            fprintf!(fpidfile, "%d\n", MyProcPid);
            fclose(fpidfile);

            /* Make PID file world readable */
            if chmod(
                external_pid_file,
                (S_IRUSR | S_IWUSR | S_IRGRP | S_IROTH) as mode_t,
            ) != 0
            {
                write_stderr!(
                    "%s: could not change permissions of external PID file \"%s\": %m\n",
                    progname,
                    external_pid_file
                );
            }
        } else {
            write_stderr!(
                "%s: could not write external PID file \"%s\": %m\n",
                progname,
                external_pid_file
            );
        }

        on_proc_exit(Some(unlink_external_pid_file), 0 as Datum);
    }

    /*
     * Remove old temporary files.  At this point there can be no other
     * Postgres processes running in this directory, so this should be safe.
     */
    RemovePgTempFiles();

    /*
     * Initialize the autovacuum subsystem (again, no process start yet)
     */
    autovac_init();

    /*
     * Load configuration files for client authentication.
     */
    if !load_hba() {
        /*
         * It makes no sense to continue if we fail to load the HBA file,
         * since there is no way to connect to the database in this case.
         */
        ereport!(
            FATAL,
            /* translator: %s is a configuration file */
            errmsg!("could not load %s", HbaFileName)
        );
    }
    if !load_ident() {
        /*
         * We can start up without the IDENT file, although it means that you
         * cannot log in using any of the authentication methods that need a
         * user name mapping. load_ident() already logged the details of error
         * to the log.
         */
    }

    #[cfg(HAVE_PTHREAD_IS_THREADED_NP)]
    {
        /*
         * On macOS, libintl replaces setlocale() with a version that calls
         * CFLocaleCopyCurrent() when its second argument is "" and every relevant
         * environment variable is unset or empty.  CFLocaleCopyCurrent() makes
         * the process multithreaded.  The postmaster calls sigprocmask() and
         * calls fork() without an immediate exec(), both of which have undefined
         * behavior in a multithreaded program.  A multithreaded postmaster is the
         * normal case on Windows, which offers neither fork() nor sigprocmask().
         * Currently, macOS is the only platform having pthread_is_threaded_np(),
         * so we need not worry whether this HINT is appropriate elsewhere.
         */
        if pthread_is_threaded_np() != 0 {
            ereport!(
                FATAL,
                errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                errmsg!("postmaster became multithreaded during startup"),
                errhint!("Set the LC_ALL environment variable to a valid locale.")
            );
        }
    }

    /*
     * Remember postmaster startup time
     */
    PgStartTime = GetCurrentTimestamp();

    /*
     * Report postmaster status in the postmaster.pid file, to allow pg_ctl to
     * see what's happening.
     */
    AddToDataDirLockFile(LOCK_FILE_LINE_PM_STATUS, PM_STATUS_STARTING.as_ptr());

    UpdatePMState(PM_STARTUP);

    /* Make sure we can perform I/O while starting up. */
    maybe_start_io_workers();

    /* Start bgwriter and checkpointer so they can help with recovery */
    if CheckpointerPMChild.is_null() {
        CheckpointerPMChild = StartChildProcess(B_CHECKPOINTER);
    }
    if BgWriterPMChild.is_null() {
        BgWriterPMChild = StartChildProcess(B_BG_WRITER);
    }

    /*
     * We're ready to rock and roll...
     */
    StartupPMChild = StartChildProcess(B_STARTUP);
    Assert!(!StartupPMChild.is_null());
    StartupStatus = STARTUP_RUNNING;

    /* Some workers may be scheduled to start now */
    maybe_start_bgworkers();

    status = ServerLoop();

    /*
     * ServerLoop probably shouldn't ever return, but if it does, close down.
     */
    ExitPostmaster((status != STATUS_OK) as c_int);

    #[allow(unreachable_code)]
    {
        abort(); /* not reached */
    }
}

/*
 * on_proc_exit callback to close server's listen sockets
 */
/* own symbol in the C object: keep it out of line */
#[inline(never)]
#[allow(unused_variables)]
unsafe extern "C" fn CloseServerPorts(status: c_int, arg: Datum) {
    pg_func!(CloseServerPorts);

    let mut i: c_int;

    /*
     * First, explicitly close all the socket FDs.  We used to just let this
     * happen implicitly at postmaster exit, but it's better to close them
     * before we remove the postmaster.pid lockfile; otherwise there's a race
     * condition if a new postmaster wants to re-use the TCP port number.
     */
    i = 0;
    while i < NumListenSockets {
        if closesocket(*ListenSockets.add(i as usize)) != 0 {
            elog!(LOG, "could not close listen socket: %m");
        }
        i += 1;
    }
    NumListenSockets = 0;

    /*
     * Next, remove any filesystem entries for Unix sockets.  To avoid race
     * conditions against incoming postmasters, this must happen after closing
     * the sockets and before removing lock files.
     */
    RemoveSocketFiles();

    /*
     * We don't do anything about socket lock files here; those will be
     * removed in a later on_proc_exit callback.
     */
}

/*
 * on_proc_exit callback to delete external_pid_file
 */
/* own symbol in the C object: keep it out of line */
#[inline(never)]
#[allow(unused_variables)]
unsafe extern "C" fn unlink_external_pid_file(status: c_int, arg: Datum) {
    if !external_pid_file.is_null() {
        unlink(external_pid_file);
    }
}

/*
 * Compute and check the directory paths to files that are part of the
 * installation (as deduced from the postgres executable's own location)
 */
/* no symbol of its own in the C object: clang inlines it into PostmasterMain */
#[inline(always)]
unsafe fn getInstallationPaths(argv0: *const c_char) {
    pg_func!(getInstallationPaths);

    let pdir: *mut DIR;

    /* Locate the postgres executable itself */
    if find_my_exec(argv0, (&raw mut my_exec_path).cast::<c_char>()) < 0 {
        ereport!(
            FATAL,
            errmsg!("%s: could not locate my own executable path", argv0)
        );
    }

    #[cfg(EXEC_BACKEND)]
    {
        /* Locate executable backend before we change working directory */
        if find_other_exec(
            argv0,
            c"postgres".as_ptr(),
            PG_BACKEND_VERSIONSTR.as_ptr(),
            (&raw mut postgres_exec_path).cast::<c_char>(),
        ) < 0
        {
            ereport!(
                FATAL,
                errmsg!("%s: could not locate matching postgres executable", argv0)
            );
        }
    }

    /*
     * Locate the pkglib directory --- this has to be set early in case we try
     * to load any modules from it in response to postgresql.conf entries.
     */
    get_pkglib_path(
        (&raw const my_exec_path).cast::<c_char>(),
        (&raw mut pkglib_path).cast::<c_char>(),
    );

    /*
     * Verify that there's a readable directory there; otherwise the Postgres
     * installation is incomplete or corrupt.  (A typical cause of this
     * failure is that the postgres executable has been moved or hardlinked to
     * some directory that's not a sibling of the installation lib/
     * directory.)
     */
    pdir = AllocateDir((&raw const pkglib_path).cast::<c_char>());
    if pdir.is_null() {
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!(
                "could not open directory \"%s\": %m",
                (&raw const pkglib_path).cast::<c_char>()
            ),
            errhint!(
                "This may indicate an incomplete PostgreSQL installation, or that the file \"%s\" has been moved away from its proper location.",
                (&raw const my_exec_path).cast::<c_char>()
            )
        );
    }
    FreeDir(pdir);

    /*
     * It's not worth checking the share/ directory.  If the lib/ directory is
     * there, then share/ probably is too.
     */
}

/*
 * Check that pg_control exists in the correct location in the data directory.
 *
 * No attempt is made to validate the contents of pg_control here.  This is
 * just a sanity check to see if we are looking at a real data directory.
 */
/* no symbol of its own in the C object: clang inlines it into PostmasterMain */
#[inline(always)]
unsafe fn checkControlFile() {
    let mut path: MaybeUninit<[c_char; MAXPGPATH as usize]> = MaybeUninit::uninit();
    let fp: *mut FILE;

    snprintf!(
        path.as_mut_ptr().cast::<c_char>(),
        size_of::<[c_char; MAXPGPATH as usize]>(),
        "%s/%s",
        DataDir,
        XLOG_CONTROL_FILE.as_ptr()
    );

    fp = AllocateFile(path.as_ptr().cast::<c_char>(), PG_BINARY_R.as_ptr());
    if fp.is_null() {
        write_stderr!(
            "%s: could not find the database system\nExpected to find it in the directory \"%s\",\nbut could not open file \"%s\": %m\n",
            progname,
            DataDir,
            path.as_ptr().cast::<c_char>()
        );
        ExitPostmaster(2);
    }
    FreeFile(fp);
}

/*
 * Determine how long should we let ServerLoop sleep, in milliseconds.
 *
 * In normal conditions we wait at most one minute, to ensure that the other
 * background tasks handled by ServerLoop get done even when no requests are
 * arriving.  However, if there are background workers waiting to be started,
 * we don't actually sleep so that they are quickly serviced.  Other exception
 * cases are as shown in the code.
 */
/* no symbol of its own in the C object: clang inlines it into ServerLoop */
#[inline(always)]
unsafe fn DetermineSleepTime() -> c_int {
    let mut next_wakeup: TimestampTz;

    /*
     * If in ImmediateShutdown with a SIGKILL timeout, ignore everything else
     * and wait for that.
     *
     * XXX Shouldn't this also test FatalError?
     */
    if Shutdown >= ImmediateShutdown {
        if AbortStartTime != 0 {
            let curtime: time_t = time(null_mut());
            let seconds: c_int;

            /*
             * time left to abort; clamp to 0 if it already expired, or if
             * time goes backwards
             */
            if curtime < AbortStartTime
                || curtime.wrapping_sub(AbortStartTime) >= SIGKILL_CHILDREN_AFTER_SECS as time_t
            {
                seconds = 0;
            } else {
                seconds = (SIGKILL_CHILDREN_AFTER_SECS as time_t)
                    .wrapping_sub(curtime.wrapping_sub(AbortStartTime))
                    as c_int;
            }

            return seconds.wrapping_mul(1000);
        }
    }

    /* Time of next maybe_start_io_workers() call, or 0 for none. */
    next_wakeup = maybe_start_io_workers_scheduled_at();

    /* Ignore bgworkers during shutdown. */
    if StartWorkerNeeded && Shutdown == NoShutdown {
        return 0;
    }

    if HaveCrashedWorker && Shutdown == NoShutdown {
        let mut iter: dlist_mutable_iter = dlist_mutable_iter {
            cur: null_mut(),
            next: null_mut(),
            end: null_mut(),
        };

        /*
         * When there are crashed bgworkers, we sleep just long enough that
         * they are restarted when they request to be.  Scan the list to
         * determine the minimum of all wakeup times according to most recent
         * crash time and requested restart interval.
         */
        dlist_foreach_modify!(iter, &raw mut BackgroundWorkerList, {
            let rw: *mut RegisteredBgWorker;
            let this_wakeup: TimestampTz;

            rw = dlist_container!(RegisteredBgWorker, rw_lnode, iter.cur);

            if (*rw).rw_crashed_at == 0 {
                continue;
            }

            if (*rw).rw_worker.bgw_restart_time == BGW_NEVER_RESTART || (*rw).rw_terminate {
                ForgetBackgroundWorker(rw);
                continue;
            }

            this_wakeup = TimestampTzPlusMilliseconds(
                (*rw).rw_crashed_at,
                (1000 as c_long).wrapping_mul((*rw).rw_worker.bgw_restart_time as c_long) as int64,
            );
            if next_wakeup == 0 || this_wakeup < next_wakeup {
                next_wakeup = this_wakeup;
            }
        });
    }

    if next_wakeup != 0 {
        let ms: c_int;

        /* result of TimestampDifferenceMilliseconds is in [0, INT_MAX] */
        ms = TimestampDifferenceMilliseconds(GetCurrentTimestamp(), next_wakeup) as c_int;
        return Min(60 * 1000, ms);
    }

    60 * 1000
}

/*
 * Activate or deactivate notifications of server socket events.  Since we
 * don't currently have a way to remove events from an existing WaitEventSet,
 * we'll just destroy and recreate the whole thing.  This is called during
 * shutdown so we can wait for backends to exit without accepting new
 * connections, and during crash reinitialization when we need to start
 * listening for new connections again.  The WaitEventSet will be freed in fork
 * children by ClosePostmasterPorts().
 */
/* own symbol in the C object: keep it out of line */
#[inline(never)]
unsafe fn ConfigurePostmasterWaitSet(accept_connections: bool) {
    if !pm_wait_set.is_null() {
        FreeWaitEventSet(pm_wait_set);
    }
    pm_wait_set = null_mut();

    pm_wait_set = CreateWaitEventSet(
        null_mut(),
        if accept_connections {
            1 + NumListenSockets
        } else {
            1
        },
    );
    AddWaitEventToSet(
        pm_wait_set,
        WL_LATCH_SET as uint32,
        PGINVALID_SOCKET,
        MyLatch,
        null_mut(),
    );

    if accept_connections {
        let mut i: c_int = 0;
        while i < NumListenSockets {
            AddWaitEventToSet(
                pm_wait_set,
                WL_SOCKET_ACCEPT as uint32,
                *ListenSockets.add(i as usize),
                null_mut(),
                null_mut(),
            );
            i += 1;
        }
    }
}

/*
 * Main idle loop of postmaster
 */
/* own symbol in the C object, and under every backend's frames: keep it out of line */
#[inline(never)]
#[allow(clippy::identity_op)] /* the C's `1 * SECS_PER_MINUTE` */
unsafe fn ServerLoop() -> c_int {
    pg_func!(ServerLoop);

    let mut last_lockfile_recheck_time: time_t;
    let mut last_touch_time: time_t;
    let mut events: MaybeUninit<[WaitEvent; MAXLISTEN as usize]> = MaybeUninit::uninit();
    let mut nevents: c_int;

    ConfigurePostmasterWaitSet(true);
    last_touch_time = time(null_mut());
    last_lockfile_recheck_time = last_touch_time;

    loop {
        let now: time_t;

        nevents = WaitEventSetWait(
            pm_wait_set,
            DetermineSleepTime() as c_long,
            events.as_mut_ptr().cast::<WaitEvent>(),
            MAXLISTEN as usize as c_int, /* lengthof(events) */
            0,                           /* postmaster posts no wait_events */
        );

        /*
         * Latch set by signal handler, or new connection pending on any of
         * our sockets? If the latter, fork a child process to deal with it.
         */
        let mut i: c_int = 0;
        while i < nevents {
            if ((*events.as_mut_ptr().cast::<WaitEvent>().add(i as usize)).events
                & WL_LATCH_SET as uint32)
                != 0
            {
                ResetLatch(MyLatch);
            }

            /*
             * The following requests are handled unconditionally, even if we
             * didn't see WL_LATCH_SET.  This gives high priority to shutdown
             * and reload requests where the latch happens to appear later in
             * events[] or will be reported by a later call to
             * WaitEventSetWait().
             */
            if read_volatile(&raw const pending_pm_shutdown_request) != 0 {
                process_pm_shutdown_request();
            }
            if read_volatile(&raw const pending_pm_reload_request) != 0 {
                process_pm_reload_request();
            }
            if read_volatile(&raw const pending_pm_child_exit) != 0 {
                process_pm_child_exit();
            }
            if read_volatile(&raw const pending_pm_pmsignal) != 0 {
                process_pm_pmsignal();
            }

            if ((*events.as_mut_ptr().cast::<WaitEvent>().add(i as usize)).events
                & WL_SOCKET_ACCEPT as uint32)
                != 0
            {
                let mut s: MaybeUninit<ClientSocket> = MaybeUninit::uninit();

                if AcceptConnection(
                    (*events.as_mut_ptr().cast::<WaitEvent>().add(i as usize)).fd,
                    s.as_mut_ptr(),
                ) == STATUS_OK
                {
                    BackendStartup(s.as_mut_ptr());
                }

                /* We no longer need the open socket in this process */
                if (*s.as_ptr()).sock != PGINVALID_SOCKET {
                    if closesocket((*s.as_ptr()).sock) != 0 {
                        elog!(LOG, "could not close client socket: %m");
                    }
                }
            }
            i += 1;
        }

        /*
         * If we need to launch any background processes after changing state
         * or because some exited, do so now.
         */
        LaunchMissingBackgroundProcesses();

        /* If we need to signal the autovacuum launcher, do so now */
        if avlauncher_needs_signal {
            avlauncher_needs_signal = false;
            if !AutoVacLauncherPMChild.is_null() {
                signal_child(AutoVacLauncherPMChild, SIGUSR2);
            }
        }

        /*
         * With assertions enabled, check regularly for appearance of
         * additional threads.  All builds check at start and exit.
         */
        #[cfg(HAVE_PTHREAD_IS_THREADED_NP)]
        Assert!(pthread_is_threaded_np() == 0);

        /*
         * Lastly, check to see if it's time to do some things that we don't
         * want to do every single time through the loop, because they're a
         * bit expensive.  Note that there's up to a minute of slop in when
         * these tasks will be performed, since DetermineSleepTime() will let
         * us sleep at most that long; except for SIGKILL timeout which has
         * special-case logic there.
         */
        now = time(null_mut());

        /*
         * If we already sent SIGQUIT to children and they are slow to shut
         * down, it's time to send them SIGKILL (or SIGABRT if requested).
         * This doesn't happen normally, but under certain conditions backends
         * can get stuck while shutting down.  This is a last measure to get
         * them unwedged.
         *
         * Note we also do this during recovery from a process crash.
         */
        if (Shutdown >= ImmediateShutdown || FatalError)
            && AbortStartTime != 0
            && now.wrapping_sub(AbortStartTime) >= SIGKILL_CHILDREN_AFTER_SECS as time_t
        {
            /* We were gentle with them before. Not anymore */
            ereport!(
                LOG,
                /* translator: %s is SIGKILL or SIGABRT */
                errmsg!(
                    "issuing %s to recalcitrant children",
                    if send_abort_for_kill {
                        c"SIGABRT".as_ptr()
                    } else {
                        c"SIGKILL".as_ptr()
                    }
                )
            );
            TerminateChildren(if send_abort_for_kill {
                SIGABRT
            } else {
                SIGKILL
            });
            /* reset flag so we don't SIGKILL again */
            AbortStartTime = 0;
        }

        /*
         * Once a minute, verify that postmaster.pid hasn't been removed or
         * overwritten.  If it has, we force a shutdown.  This avoids having
         * postmasters and child processes hanging around after their database
         * is gone, and maybe causing problems if a new database cluster is
         * created in the same place.  It also provides some protection
         * against a DBA foolishly removing postmaster.pid and manually
         * starting a new postmaster.  Data corruption is likely to ensue from
         * that anyway, but we can minimize the damage by aborting ASAP.
         */
        if now.wrapping_sub(last_lockfile_recheck_time) >= (1 * SECS_PER_MINUTE) as time_t {
            if !RecheckDataDirLockFile() {
                ereport!(
                    LOG,
                    errmsg!(
                        "performing immediate shutdown because data directory lock file is invalid"
                    )
                );
                kill(MyProcPid, SIGQUIT);
            }
            last_lockfile_recheck_time = now;
        }

        /*
         * Touch Unix socket and lock files every 58 minutes, to ensure that
         * they are not removed by overzealous /tmp-cleaning tasks.  We assume
         * no one runs cleaners with cutoff times of less than an hour ...
         */
        if now.wrapping_sub(last_touch_time) >= (58 * SECS_PER_MINUTE) as time_t {
            TouchSocketFiles();
            TouchSocketLockFiles();
            last_touch_time = now;
        }
    }
}

/*
 * canAcceptConnections --- check to see if database state allows connections
 * of the specified type.  backend_type can be B_BACKEND or B_AUTOVAC_WORKER.
 * (Note that we don't yet know whether a normal B_BACKEND connection might
 * turn into a walsender.)
 */
/* no symbol of its own in the C object: clang inlines it into its callers */
#[inline(always)]
unsafe fn canAcceptConnections(backend_type: BackendType) -> CAC_state {
    let result: CAC_state = CAC_OK;

    Assert!(backend_type == B_BACKEND || backend_type == B_AUTOVAC_WORKER);

    /*
     * Can't start backends when in startup/shutdown/inconsistent recovery
     * state.  We treat autovac workers the same as user backends for this
     * purpose.
     */
    if pmState != PM_RUN && pmState != PM_HOT_STANDBY {
        if Shutdown > NoShutdown {
            return CAC_SHUTDOWN; /* shutdown is pending */
        } else if !FatalError && pmState == PM_STARTUP {
            return CAC_STARTUP; /* normal startup */
        } else if !FatalError && pmState == PM_RECOVERY {
            return CAC_NOTHOTSTANDBY; /* not yet ready for hot standby */
        } else {
            return CAC_RECOVERY; /* else must be crash recovery */
        }
    }

    /*
     * "Smart shutdown" restrictions are applied only to normal connections,
     * not to autovac workers.
     */
    if !connsAllowed && backend_type == B_BACKEND {
        return CAC_SHUTDOWN; /* shutdown is pending */
    }

    result
}

/*
 * ClosePostmasterPorts -- close all the postmaster's open sockets
 *
 * This is called during child process startup to release file descriptors
 * that are not needed by that child process.  The postmaster still has
 * them open, of course.
 *
 * Note: we pass am_syslogger as a boolean because we don't want to set
 * the global variable yet when this is called.
 */
/* own symbol in the C object: keep it out of line */
#[inline(never)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ClosePostmasterPorts(am_syslogger: bool) {
    pg_func!(ClosePostmasterPorts);

    /* Release resources held by the postmaster's WaitEventSet. */
    if !pm_wait_set.is_null() {
        FreeWaitEventSetAfterFork(pm_wait_set);
        pm_wait_set = null_mut();
    }

    #[cfg(not(windows))]
    {
        /*
         * Close the write end of postmaster death watch pipe. It's important to
         * do this as early as possible, so that if postmaster dies, others won't
         * think that it's still running because we're holding the pipe open.
         */
        if close(postmaster_alive_fds[POSTMASTER_FD_OWN as usize]) != 0 {
            ereport!(
                FATAL,
                errcode_for_file_access(),
                errmsg_internal!(
                    "could not close postmaster death monitoring pipe in child process: %m"
                )
            );
        }
        postmaster_alive_fds[POSTMASTER_FD_OWN as usize] = -1;
        /* Notify fd.c that we released one pipe FD. */
        ReleaseExternalFD();
    }

    /*
     * Close the postmaster's listen sockets.  These aren't tracked by fd.c,
     * so we don't call ReleaseExternalFD() here.
     *
     * The listen sockets are marked as FD_CLOEXEC, so this isn't needed in
     * EXEC_BACKEND mode.
     */
    #[cfg(not(EXEC_BACKEND))]
    {
        if !ListenSockets.is_null() {
            let mut i: c_int = 0;
            while i < NumListenSockets {
                if closesocket(*ListenSockets.add(i as usize)) != 0 {
                    elog!(LOG, "could not close listen socket: %m");
                }
                i += 1;
            }
            pfree(ListenSockets.cast());
        }
        NumListenSockets = 0;
        ListenSockets = null_mut();
    }

    /*
     * If using syslogger, close the read side of the pipe.  We don't bother
     * tracking this in fd.c, either.
     */
    if !am_syslogger {
        #[cfg(not(windows))]
        {
            if syslogPipe[0] >= 0 {
                close(syslogPipe[0]);
            }
            syslogPipe[0] = -1;
        }
        #[cfg(windows)]
        {
            if !syslogPipe[0].is_null() {
                CloseHandle(syslogPipe[0]);
            }
            syslogPipe[0] = null_mut();
        }
    }

    #[cfg(USE_BONJOUR)]
    {
        /* If using Bonjour, close the connection to the mDNS daemon */
        if !bonjour_sdref.is_null() {
            close(DNSServiceRefSockFD(bonjour_sdref));
        }
    }
}

/*
 * InitProcessGlobals -- set MyStartTime[stamp], random seeds
 *
 * Called early in the postmaster and every backend.
 */
/* own symbol in the C object: keep it out of line */
#[inline(never)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn InitProcessGlobals() {
    MyStartTimestamp = GetCurrentTimestamp();
    MyStartTime = timestamptz_to_time_t(MyStartTimestamp);

    /* initialize timing infrastructure (required for INSTR_* calls) */
    pg_initialize_timing();

    /*
     * Set a different global seed in every process.  We want something
     * unpredictable, so if possible, use high-quality random bits for the
     * seed.  Otherwise, fall back to a seed based on timestamp and PID.
     */
    if unlikely(!pg_prng_strong_seed(&raw mut pg_global_prng_state)) {
        let rseed: uint64;

        /*
         * Since PIDs and timestamps tend to change more frequently in their
         * least significant bits, shift the timestamp left to allow a larger
         * total number of seeds in a given time period.  Since that would
         * leave only 20 bits of the timestamp that cycle every ~1 second,
         * also mix in some higher bits.
         */
        rseed = (MyProcPid as uint64)
            ^ ((MyStartTimestamp as uint64) << 12)
            ^ ((MyStartTimestamp as uint64) >> 20);

        pg_prng_seed(&raw mut pg_global_prng_state, rseed);
    }

    /*
     * Also make sure that we've set a good seed for random(3).  Use of that
     * is deprecated in core Postgres, but extensions might use it.
     */
    #[cfg(not(windows))]
    srandom(pg_prng_uint32(&raw mut pg_global_prng_state));
}

/*
 * Child processes use SIGUSR1 to notify us of 'pmsignals'.  pg_ctl uses
 * SIGUSR1 to ask postmaster to check for logrotate and promote files.
 */
/* own symbol in the C object: keep it out of line */
#[inline(never)]
#[allow(unused_variables)]
unsafe extern "C" fn handle_pm_pmsignal_signal(
    postgres_signal_arg: c_int,
    pg_siginfo: *const pg_signal_info,
) {
    write_volatile(&raw mut pending_pm_pmsignal, true as sig_atomic_t);
    SetLatch(MyLatch);
}

/*
 * pg_ctl uses SIGHUP to request a reload of the configuration files.
 */
/* own symbol in the C object: keep it out of line */
#[inline(never)]
#[allow(unused_variables)]
unsafe extern "C" fn handle_pm_reload_request_signal(
    postgres_signal_arg: c_int,
    pg_siginfo: *const pg_signal_info,
) {
    write_volatile(&raw mut pending_pm_reload_request, true as sig_atomic_t);
    SetLatch(MyLatch);
}

/*
 * Re-read config files, and tell children to do same.
 */
/* no symbol of its own in the C object: clang inlines it into ServerLoop */
#[inline(always)]
unsafe fn process_pm_reload_request() {
    pg_func!(process_pm_reload_request);

    write_volatile(&raw mut pending_pm_reload_request, false as sig_atomic_t);

    ereport!(
        DEBUG2,
        errmsg_internal!("postmaster received reload request signal")
    );

    if Shutdown <= SmartShutdown {
        ereport!(
            LOG,
            errmsg!("received SIGHUP, reloading configuration files")
        );
        ProcessConfigFile(PGC_SIGHUP);
        SignalChildren(SIGHUP, btmask_all_except([B_DEAD_END_BACKEND]));

        /* Reload authentication config files too */
        if !load_hba() {
            ereport!(
                LOG,
                /* translator: %s is a configuration file */
                errmsg!("%s was not reloaded", HbaFileName)
            );
        }

        if !load_ident() {
            ereport!(LOG, errmsg!("%s was not reloaded", IdentFileName));
        }

        #[cfg(USE_SSL)]
        {
            /* Reload SSL configuration as well */
            if EnableSSL {
                if secure_initialize(false) == 0 {
                    LoadedSSL = true;
                } else {
                    ereport!(LOG, errmsg!("SSL configuration was not reloaded"));
                }
            } else {
                secure_destroy();
                LoadedSSL = false;
            }
        }

        #[cfg(EXEC_BACKEND)]
        {
            /* Update the starting-point file for future children */
            write_nondefault_variables(PGC_SIGHUP);
        }
    }
}

/*
 * pg_ctl uses SIGTERM, SIGINT and SIGQUIT to request different types of
 * shutdown.
 */
/* own symbol in the C object: keep it out of line */
#[inline(never)]
#[allow(unused_variables)]
unsafe extern "C" fn handle_pm_shutdown_request_signal(
    postgres_signal_arg: c_int,
    pg_siginfo: *const pg_signal_info,
) {
    match postgres_signal_arg {
        SIGTERM => {
            /* smart is implied if the other two flags aren't set */
            write_volatile(&raw mut pending_pm_shutdown_request, true as sig_atomic_t);
        }
        SIGINT => {
            write_volatile(
                &raw mut pending_pm_fast_shutdown_request,
                true as sig_atomic_t,
            );
            write_volatile(&raw mut pending_pm_shutdown_request, true as sig_atomic_t);
        }
        SIGQUIT => {
            write_volatile(
                &raw mut pending_pm_immediate_shutdown_request,
                true as sig_atomic_t,
            );
            write_volatile(&raw mut pending_pm_shutdown_request, true as sig_atomic_t);
        }
        _ => {}
    }
    SetLatch(MyLatch);
}

/*
 * Process shutdown request.
 */
/* no symbol of its own in the C object: clang inlines it into ServerLoop */
#[inline(always)]
unsafe fn process_pm_shutdown_request() {
    pg_func!(process_pm_shutdown_request);

    let mode: c_int;

    ereport!(
        DEBUG2,
        errmsg_internal!("postmaster received shutdown request signal")
    );

    write_volatile(&raw mut pending_pm_shutdown_request, false as sig_atomic_t);

    /*
     * If more than one shutdown request signal arrived since the last server
     * loop, take the one that is the most immediate.  That matches the
     * priority that would apply if we processed them one by one in any order.
     */
    if read_volatile(&raw const pending_pm_immediate_shutdown_request) != 0 {
        write_volatile(
            &raw mut pending_pm_immediate_shutdown_request,
            false as sig_atomic_t,
        );
        write_volatile(
            &raw mut pending_pm_fast_shutdown_request,
            false as sig_atomic_t,
        );
        mode = ImmediateShutdown;
    } else if read_volatile(&raw const pending_pm_fast_shutdown_request) != 0 {
        write_volatile(
            &raw mut pending_pm_fast_shutdown_request,
            false as sig_atomic_t,
        );
        mode = FastShutdown;
    } else {
        mode = SmartShutdown;
    }

    match mode {
        SmartShutdown => 'case: {
            /*
             * Smart Shutdown:
             *
             * Wait for children to end their work, then shut down.
             */
            if Shutdown >= SmartShutdown {
                break 'case;
            }
            Shutdown = SmartShutdown;
            ereport!(LOG, errmsg!("received smart shutdown request"));

            /* Report status */
            AddToDataDirLockFile(LOCK_FILE_LINE_PM_STATUS, PM_STATUS_STOPPING.as_ptr());
            #[cfg(USE_SYSTEMD)]
            sd_notify(0, c"STOPPING=1".as_ptr());

            /*
             * If we reached normal running, we go straight to waiting for
             * client backends to exit.  If already in PM_STOP_BACKENDS or a
             * later state, do not change it.
             */
            if pmState == PM_RUN || pmState == PM_HOT_STANDBY {
                connsAllowed = false;
            } else if pmState == PM_STARTUP || pmState == PM_RECOVERY {
                /* There should be no clients, so proceed to stop children */
                UpdatePMState(PM_STOP_BACKENDS);
            }

            /*
             * Now wait for online backup mode to end and backends to exit. If
             * that is already the case, PostmasterStateMachine will take the
             * next step.
             */
            PostmasterStateMachine();
        }

        FastShutdown => 'case: {
            /*
             * Fast Shutdown:
             *
             * Abort all children with SIGTERM (rollback active transactions
             * and exit) and shut down when they are gone.
             */
            if Shutdown >= FastShutdown {
                break 'case;
            }
            Shutdown = FastShutdown;
            ereport!(LOG, errmsg!("received fast shutdown request"));

            /* Report status */
            AddToDataDirLockFile(LOCK_FILE_LINE_PM_STATUS, PM_STATUS_STOPPING.as_ptr());
            #[cfg(USE_SYSTEMD)]
            sd_notify(0, c"STOPPING=1".as_ptr());

            if pmState == PM_STARTUP || pmState == PM_RECOVERY {
                /* Just shut down background processes silently */
                UpdatePMState(PM_STOP_BACKENDS);
            } else if pmState == PM_RUN || pmState == PM_HOT_STANDBY {
                /* Report that we're about to zap live client sessions */
                ereport!(LOG, errmsg!("aborting any active transactions"));
                UpdatePMState(PM_STOP_BACKENDS);
            }

            /*
             * PostmasterStateMachine will issue any necessary signals, or
             * take the next step if no child processes need to be killed.
             */
            PostmasterStateMachine();
        }

        ImmediateShutdown => 'case: {
            /*
             * Immediate Shutdown:
             *
             * abort all children with SIGQUIT, wait for them to exit,
             * terminate remaining ones with SIGKILL, then exit without
             * attempt to properly shut down the data base system.
             */
            if Shutdown >= ImmediateShutdown {
                break 'case;
            }
            Shutdown = ImmediateShutdown;
            ereport!(LOG, errmsg!("received immediate shutdown request"));

            /* Report status */
            AddToDataDirLockFile(LOCK_FILE_LINE_PM_STATUS, PM_STATUS_STOPPING.as_ptr());
            #[cfg(USE_SYSTEMD)]
            sd_notify(0, c"STOPPING=1".as_ptr());

            /* tell children to shut down ASAP */
            /* (note we don't apply send_abort_for_crash here) */
            SetQuitSignalReason(PMQUIT_FOR_STOP);
            TerminateChildren(SIGQUIT);
            UpdatePMState(PM_WAIT_BACKENDS);

            /* set stopwatch for them to die */
            AbortStartTime = time(null_mut());

            /*
             * Now wait for backends to exit.  If there are none,
             * PostmasterStateMachine will take the next step.
             */
            PostmasterStateMachine();
        }

        _ => {}
    }
}

/* own symbol in the C object: keep it out of line */
#[inline(never)]
#[allow(unused_variables)]
unsafe extern "C" fn handle_pm_child_exit_signal(
    postgres_signal_arg: c_int,
    pg_siginfo: *const pg_signal_info,
) {
    write_volatile(&raw mut pending_pm_child_exit, true as sig_atomic_t);
    SetLatch(MyLatch);
}

/*
 * Cleanup after a child process dies.
 */
/* no symbol of its own in the C object: clang inlines it into ServerLoop */
#[inline(always)]
unsafe fn process_pm_child_exit() {
    pg_func!(process_pm_child_exit);

    let mut pid: c_int; /* process id of dead child process */
    let mut exitstatus: c_int = 0; /* its exit status */

    write_volatile(&raw mut pending_pm_child_exit, false as sig_atomic_t);

    ereport!(DEBUG4, errmsg_internal!("reaping dead processes"));

    loop {
        pid = waitpid(-1, &raw mut exitstatus, WNOHANG);
        if pid <= 0 {
            break;
        }

        let pmchild: *mut PMChild;

        /*
         * Check if this child was a startup process.
         */
        if !StartupPMChild.is_null() && pid == (*StartupPMChild).pid {
            ReleasePostmasterChildSlot(StartupPMChild);
            StartupPMChild = null_mut();

            /*
             * Startup process exited in response to a shutdown request (or it
             * completed normally regardless of the shutdown request).
             */
            if Shutdown > NoShutdown && (EXIT_STATUS_0(exitstatus) || EXIT_STATUS_1(exitstatus)) {
                StartupStatus = STARTUP_NOT_RUNNING;
                UpdatePMState(PM_WAIT_BACKENDS);
                /* PostmasterStateMachine logic does the rest */
                continue;
            }

            if EXIT_STATUS_3(exitstatus) {
                ereport!(LOG, errmsg!("shutdown at recovery target"));
                StartupStatus = STARTUP_NOT_RUNNING;
                Shutdown = Max(Shutdown, SmartShutdown);
                TerminateChildren(SIGTERM);
                UpdatePMState(PM_WAIT_BACKENDS);
                /* PostmasterStateMachine logic does the rest */
                continue;
            }

            /*
             * Any unexpected exit (including FATAL exit) of the startup
             * process is catastrophic, so kill other children, and set
             * StartupStatus so we don't try to reinitialize after they're
             * gone.  Exception: if StartupStatus is STARTUP_SIGNALED, then we
             * previously sent the startup process a SIGQUIT; so that's
             * probably the reason it died, and we do want to try to restart
             * in that case.
             *
             * This stanza also handles the case where we sent a SIGQUIT
             * during PM_STARTUP due to some dead-end child crashing: in that
             * situation, if the startup process dies on the SIGQUIT, we need
             * to transition to PM_WAIT_BACKENDS state which will allow
             * PostmasterStateMachine to restart the startup process.  (On the
             * other hand, the startup process might complete normally, if we
             * were too late with the SIGQUIT.  In that case we'll fall
             * through and commence normal operations.)
             */
            if !EXIT_STATUS_0(exitstatus) {
                if StartupStatus == STARTUP_SIGNALED {
                    StartupStatus = STARTUP_NOT_RUNNING;
                    if pmState == PM_STARTUP {
                        UpdatePMState(PM_WAIT_BACKENDS);
                    }
                } else {
                    StartupStatus = STARTUP_CRASHED;
                }

                /*
                 * If FatalError is already set, we are reinitializing after a
                 * previous crash, and HandleChildCrash() would do nothing,
                 * leaving the state machine stuck at PM_STARTUP.  Give up,
                 * signal the remaining children and head for PM_NO_CHILDREN,
                 * where STARTUP_CRASHED makes us exit.
                 */
                if StartupStatus == STARTUP_CRASHED && FatalError && Shutdown != ImmediateShutdown {
                    LogChildExit(LOG, gettext(c"startup process".as_ptr()), pid, exitstatus);
                    ereport!(
                        LOG,
                        errmsg!("aborting startup due to startup process failure")
                    );
                    HandleFatalError(PMQUIT_FOR_CRASH, true);
                } else {
                    HandleChildCrash(pid, exitstatus, gettext(c"startup process".as_ptr()));
                }
                continue;
            }

            /*
             * Startup succeeded, commence normal operations
             */
            StartupStatus = STARTUP_NOT_RUNNING;
            FatalError = false;
            AbortStartTime = 0;
            UpdatePMState(PM_RUN);
            connsAllowed = true;

            /*
             * At the next iteration of the postmaster's main loop, we will
             * crank up the background tasks like the autovacuum launcher and
             * background workers that were not started earlier already.
             */
            StartWorkerNeeded = true;

            /* at this point we are really open for business */
            ereport!(
                LOG,
                errmsg!("database system is ready to accept connections")
            );

            /* Report status */
            AddToDataDirLockFile(LOCK_FILE_LINE_PM_STATUS, PM_STATUS_READY.as_ptr());
            #[cfg(USE_SYSTEMD)]
            sd_notify(0, c"READY=1".as_ptr());

            continue;
        }

        /*
         * Was it the bgwriter?  Normal exit can be ignored; we'll start a new
         * one at the next iteration of the postmaster's main loop, if
         * necessary.  Any other exit condition is treated as a crash.
         */
        if !BgWriterPMChild.is_null() && pid == (*BgWriterPMChild).pid {
            ReleasePostmasterChildSlot(BgWriterPMChild);
            BgWriterPMChild = null_mut();
            if !EXIT_STATUS_0(exitstatus) {
                HandleChildCrash(
                    pid,
                    exitstatus,
                    gettext(c"background writer process".as_ptr()),
                );
            }
            continue;
        }

        /*
         * Was it the checkpointer?
         */
        if !CheckpointerPMChild.is_null() && pid == (*CheckpointerPMChild).pid {
            ReleasePostmasterChildSlot(CheckpointerPMChild);
            CheckpointerPMChild = null_mut();
            if EXIT_STATUS_0(exitstatus) && pmState == PM_WAIT_CHECKPOINTER {
                /*
                 * OK, we saw normal exit of the checkpointer after it's been
                 * told to shut down.  We know checkpointer wrote a shutdown
                 * checkpoint, otherwise we'd still be in
                 * PM_WAIT_XLOG_SHUTDOWN state.
                 *
                 * At this point only dead-end children and logger should be
                 * left.
                 */
                UpdatePMState(PM_WAIT_DEAD_END);
                ConfigurePostmasterWaitSet(false);
                SignalChildren(SIGTERM, btmask_all_except([B_LOGGER]));
            } else {
                /*
                 * Any unexpected exit of the checkpointer (including FATAL
                 * exit) is treated as a crash.
                 */
                HandleChildCrash(pid, exitstatus, gettext(c"checkpointer process".as_ptr()));
            }

            continue;
        }

        /*
         * Was it the wal writer?  Normal exit can be ignored; we'll start a
         * new one at the next iteration of the postmaster's main loop, if
         * necessary.  Any other exit condition is treated as a crash.
         */
        if !WalWriterPMChild.is_null() && pid == (*WalWriterPMChild).pid {
            ReleasePostmasterChildSlot(WalWriterPMChild);
            WalWriterPMChild = null_mut();
            if !EXIT_STATUS_0(exitstatus) {
                HandleChildCrash(pid, exitstatus, gettext(c"WAL writer process".as_ptr()));
            }
            continue;
        }

        /*
         * Was it the wal receiver?  If exit status is zero (normal) or one
         * (FATAL exit), we assume everything is all right just like normal
         * backends.  (If we need a new wal receiver, we'll start one at the
         * next iteration of the postmaster's main loop.)
         */
        if !WalReceiverPMChild.is_null() && pid == (*WalReceiverPMChild).pid {
            ReleasePostmasterChildSlot(WalReceiverPMChild);
            WalReceiverPMChild = null_mut();
            if !EXIT_STATUS_0(exitstatus) && !EXIT_STATUS_1(exitstatus) {
                HandleChildCrash(pid, exitstatus, gettext(c"WAL receiver process".as_ptr()));
            }
            continue;
        }

        /*
         * Was it the wal summarizer? Normal exit can be ignored; we'll start
         * a new one at the next iteration of the postmaster's main loop, if
         * necessary.  Any other exit condition is treated as a crash.
         */
        if !WalSummarizerPMChild.is_null() && pid == (*WalSummarizerPMChild).pid {
            ReleasePostmasterChildSlot(WalSummarizerPMChild);
            WalSummarizerPMChild = null_mut();
            if !EXIT_STATUS_0(exitstatus) {
                HandleChildCrash(pid, exitstatus, gettext(c"WAL summarizer process".as_ptr()));
            }
            continue;
        }

        /*
         * Was it the autovacuum launcher?	Normal exit can be ignored; we'll
         * start a new one at the next iteration of the postmaster's main
         * loop, if necessary.  Any other exit condition is treated as a
         * crash.
         */
        if !AutoVacLauncherPMChild.is_null() && pid == (*AutoVacLauncherPMChild).pid {
            ReleasePostmasterChildSlot(AutoVacLauncherPMChild);
            AutoVacLauncherPMChild = null_mut();
            if !EXIT_STATUS_0(exitstatus) {
                HandleChildCrash(
                    pid,
                    exitstatus,
                    gettext(c"autovacuum launcher process".as_ptr()),
                );
            }
            continue;
        }

        /*
         * Was it the archiver?  If exit status is zero (normal) or one (FATAL
         * exit), we assume everything is all right just like normal backends
         * and just try to start a new one on the next cycle of the
         * postmaster's main loop, to retry archiving remaining files.
         */
        if !PgArchPMChild.is_null() && pid == (*PgArchPMChild).pid {
            ReleasePostmasterChildSlot(PgArchPMChild);
            PgArchPMChild = null_mut();
            if !EXIT_STATUS_0(exitstatus) && !EXIT_STATUS_1(exitstatus) {
                HandleChildCrash(pid, exitstatus, gettext(c"archiver process".as_ptr()));
            }
            continue;
        }

        /* Was it the system logger?  If so, try to start a new one */
        if !SysLoggerPMChild.is_null() && pid == (*SysLoggerPMChild).pid {
            ReleasePostmasterChildSlot(SysLoggerPMChild);
            SysLoggerPMChild = null_mut();

            /* for safety's sake, launch new logger *first* */
            if Logging_collector {
                StartSysLogger();
            }

            if !EXIT_STATUS_0(exitstatus) {
                LogChildExit(
                    LOG,
                    gettext(c"system logger process".as_ptr()),
                    pid,
                    exitstatus,
                );
            }
            continue;
        }

        /*
         * Was it the slot sync worker? Normal exit or FATAL exit can be
         * ignored (FATAL can be caused by libpqwalreceiver on receiving
         * shutdown request by the startup process during promotion); we'll
         * start a new one at the next iteration of the postmaster's main
         * loop, if necessary. Any other exit condition is treated as a crash.
         */
        if !SlotSyncWorkerPMChild.is_null() && pid == (*SlotSyncWorkerPMChild).pid {
            ReleasePostmasterChildSlot(SlotSyncWorkerPMChild);
            SlotSyncWorkerPMChild = null_mut();
            if !EXIT_STATUS_0(exitstatus) && !EXIT_STATUS_1(exitstatus) {
                HandleChildCrash(
                    pid,
                    exitstatus,
                    gettext(c"slot sync worker process".as_ptr()),
                );
            }
            continue;
        }

        /* Was it an IO worker? */
        if maybe_reap_io_worker(pid) {
            if !EXIT_STATUS_0(exitstatus) && !EXIT_STATUS_1(exitstatus) {
                HandleChildCrash(pid, exitstatus, gettext(c"io worker".as_ptr()));
            }

            /*
             * A worker that exited with an error might have brought the pool
             * size below io_min_workers, or allowed the queue to grow to the
             * point where another worker called for growth.
             *
             * In the common case that a worker timed out due to idleness, no
             * replacement needs to be started.  maybe_start_io_workers() will
             * figure that out.
             */
            maybe_start_io_workers();

            continue;
        }

        /*
         * Was it a backend or a background worker?
         */
        pmchild = FindPostmasterChildByPid(pid);
        if !pmchild.is_null() {
            CleanupBackend(pmchild, exitstatus);
        }
        /*
         * We don't know anything about this child process.  That's highly
         * unexpected, as we do track all the child processes that we fork.
         */
        else {
            if !EXIT_STATUS_0(exitstatus) && !EXIT_STATUS_1(exitstatus) {
                HandleChildCrash(
                    pid,
                    exitstatus,
                    gettext(c"untracked child process".as_ptr()),
                );
            } else {
                LogChildExit(
                    LOG,
                    gettext(c"untracked child process".as_ptr()),
                    pid,
                    exitstatus,
                );
            }
        }
    } /* loop over pending child-death reports */

    /*
     * After cleaning out the SIGCHLD queue, see if we have any state changes
     * or actions to make.
     */
    PostmasterStateMachine();
}

/*
 * CleanupBackend -- cleanup after terminated backend or background worker.
 *
 * Remove all local state associated with the child process and release its
 * PMChild slot.
 */
/* no symbol of its own in the C object: clang inlines it into ServerLoop */
#[inline(always)]
#[allow(unused_assignments)]
unsafe fn CleanupBackend(mut bp: *mut PMChild, exitstatus: c_int /* child's exit status. */) {
    let mut namebuf: MaybeUninit<[c_char; MAXPGPATH as usize]> = MaybeUninit::uninit();
    let procname: *const c_char;
    let mut crashed: bool = false;
    let mut logged: bool = false;
    let bp_pid: pid_t;
    let bp_bgworker_notify: bool;
    let bp_bkend_type: BackendType;
    let rw: *mut RegisteredBgWorker;

    /* Construct a process name for the log message */
    if (*bp).bkend_type == B_BG_WORKER {
        snprintf!(
            namebuf.as_mut_ptr().cast::<c_char>(),
            MAXPGPATH as usize,
            _("background worker \"%s\""),
            (&raw const (*(*bp).rw).rw_worker.bgw_type).cast::<c_char>()
        );
        procname = namebuf.as_ptr().cast::<c_char>();
    } else {
        procname = gettext(GetBackendTypeDesc((*bp).bkend_type));
    }

    /*
     * If a backend dies in an ugly way then we must signal all other backends
     * to quickdie.  If exit status is zero (normal) or one (FATAL exit), we
     * assume everything is all right and proceed to remove the backend from
     * the active child list.
     */
    if !EXIT_STATUS_0(exitstatus) && !EXIT_STATUS_1(exitstatus) {
        crashed = true;
    }

    #[cfg(windows)]
    {
        /*
         * On win32, also treat ERROR_WAIT_NO_CHILDREN (128) as nonfatal case,
         * since that sometimes happens under load when the process fails to start
         * properly (long before it starts using shared memory). Microsoft reports
         * it is related to mutex failure:
         * http://archives.postgresql.org/pgsql-hackers/2010-09/msg00790.php
         */
        if exitstatus == ERROR_WAIT_NO_CHILDREN as c_int {
            LogChildExit(LOG, procname, (*bp).pid, exitstatus);
            logged = true;
            crashed = false;
        }
    }

    /*
     * Release the PMChild entry.
     *
     * If the process attached to shared memory, this also checks that it
     * detached cleanly.
     */
    bp_pid = (*bp).pid;
    bp_bgworker_notify = (*bp).bgworker_notify;
    bp_bkend_type = (*bp).bkend_type;
    rw = (*bp).rw;
    if !ReleasePostmasterChildSlot(bp) {
        /*
         * Uh-oh, the child failed to clean itself up.  Treat as a crash after
         * all.
         */
        crashed = true;
    }
    bp = null_mut();

    /*
     * In a crash case, exit immediately without resetting background worker
     * state. However, if restart_after_crash is enabled, the background
     * worker state (e.g., rw_pid) still needs be reset so the worker can
     * restart after crash recovery. This reset is handled in
     * ResetBackgroundWorkerCrashTimes(), not here.
     */
    if crashed {
        HandleChildCrash(bp_pid, exitstatus, procname);
        return;
    }

    /*
     * This backend may have been slated to receive SIGUSR1 when some
     * background worker started or stopped.  Cancel those notifications, as
     * we don't want to signal PIDs that are not PostgreSQL backends.  This
     * gets skipped in the (probably very common) case where the backend has
     * never requested any such notifications.
     */
    if bp_bgworker_notify {
        BackgroundWorkerStopNotifications(bp_pid);
    }

    /*
     * If it was an autovacuum worker, wake up the launcher so that it can
     * immediately launch a new worker or rebalance to cost limit setting of
     * the remaining workers.
     */
    if bp_bkend_type == B_AUTOVAC_WORKER && !AutoVacLauncherPMChild.is_null() {
        signal_child(AutoVacLauncherPMChild, SIGUSR2);
    }

    /*
     * If it was a background worker, also update its RegisteredBgWorker
     * entry.
     */
    if bp_bkend_type == B_BG_WORKER {
        if !EXIT_STATUS_0(exitstatus) {
            /* Record timestamp, so we know when to restart the worker. */
            (*rw).rw_crashed_at = GetCurrentTimestamp();
        } else {
            /* Zero exit status means terminate */
            (*rw).rw_crashed_at = 0;
            (*rw).rw_terminate = true;
        }

        (*rw).rw_pid = 0;
        ReportBackgroundWorkerExit(rw); /* report child death */

        if !logged {
            LogChildExit(
                if EXIT_STATUS_0(exitstatus) {
                    DEBUG1
                } else {
                    LOG
                },
                procname,
                bp_pid,
                exitstatus,
            );
            logged = true;
        }

        /* have it be restarted */
        HaveCrashedWorker = true;
    }

    if !logged {
        LogChildExit(DEBUG2, procname, bp_pid, exitstatus);
    }
}

/*
 * Transition into FatalError state, in response to something bad having
 * happened. Commonly the caller will have logged the reason for entering
 * FatalError state.
 *
 * This should only be called when not already in ImmediateShutdown state.
 */
/* own symbol in the C object: keep it out of line */
#[inline(never)]
unsafe fn HandleFatalError(reason: QuitSignalReason, consider_sigabrt: bool) {
    let sigtosend: c_int;

    Assert!(Shutdown != ImmediateShutdown);

    SetQuitSignalReason(reason);

    if consider_sigabrt && send_abort_for_crash {
        sigtosend = SIGABRT;
    } else {
        sigtosend = SIGQUIT;
    }

    /*
     * Signal all other child processes to exit.
     *
     * We could exclude dead-end children here, but at least when sending
     * SIGABRT it seems better to include them.
     */
    TerminateChildren(sigtosend);

    FatalError = true;

    /*
     * Choose the appropriate new state to react to the fatal error. Unless we
     * were already in the process of shutting down, we go through
     * PM_WAIT_BACKENDS. For errors during the shutdown sequence, we directly
     * switch to PM_WAIT_DEAD_END.
     */
    match pmState {
        PM_INIT => {
            /* shouldn't have any children */
            Assert!(false);
        }

        /* wait for children to die */
        PM_STARTUP | PM_RECOVERY | PM_HOT_STANDBY | PM_RUN | PM_STOP_BACKENDS => {
            UpdatePMState(PM_WAIT_BACKENDS);
        }

        PM_WAIT_BACKENDS => { /* there might be more backends to wait for */ }

        PM_WAIT_XLOG_SHUTDOWN
        | PM_WAIT_XLOG_ARCHIVAL
        | PM_WAIT_CHECKPOINTER
        | PM_WAIT_IO_WORKERS => {
            /*
             * NB: Similar code exists in PostmasterStateMachine()'s handling
             * of FatalError in PM_STOP_BACKENDS/PM_WAIT_BACKENDS states.
             */
            ConfigurePostmasterWaitSet(false);
            UpdatePMState(PM_WAIT_DEAD_END);
        }

        PM_WAIT_DEAD_END | PM_NO_CHILDREN => {}

        _ => {}
    }

    /*
     * .. and if this doesn't happen quickly enough, now the clock is ticking
     * for us to kill them without mercy.
     */
    if AbortStartTime == 0 {
        AbortStartTime = time(null_mut());
    }
}

/*
 * HandleChildCrash -- cleanup after failed backend, bgwriter, checkpointer,
 * walwriter, autovacuum, archiver, slot sync worker, or background worker.
 *
 * The objectives here are to clean up our local state about the child
 * process, and to signal all other remaining children to quickdie.
 *
 * The caller has already released its PMChild slot.
 */
/* no symbol of its own in the C object: clang inlines it into its callers */
#[inline(always)]
unsafe fn HandleChildCrash(pid: c_int, exitstatus: c_int, procname: *const c_char) {
    pg_func!(HandleChildCrash);

    /*
     * We only log messages and send signals if this is the first process
     * crash and we're not doing an immediate shutdown; otherwise, we're only
     * here to update postmaster's idea of live processes.  If we have already
     * signaled children, nonzero exit status is to be expected, so don't
     * clutter log.
     */
    if FatalError || Shutdown == ImmediateShutdown {
        return;
    }

    LogChildExit(LOG, procname, pid, exitstatus);
    ereport!(
        LOG,
        errmsg!("terminating any other active server processes")
    );

    /*
     * Switch into error state. The crashed process has already been removed
     * from ActiveChildList.
     */
    HandleFatalError(PMQUIT_FOR_CRASH, true);
}

/*
 * Log the death of a child process.
 */
/* own symbol in the C object (with its 1 kB buffer): keep it out of line */
#[inline(never)]
unsafe fn LogChildExit(lev: c_int, procname: *const c_char, pid: c_int, exitstatus: c_int) {
    pg_func!(LogChildExit);

    /*
     * size of activity_buffer is arbitrary, but set equal to default
     * track_activity_query_size
     */
    let mut activity_buffer: MaybeUninit<[c_char; 1024]> = MaybeUninit::uninit();
    let mut activity: *const c_char = null();

    if !EXIT_STATUS_0(exitstatus) {
        activity = pgstat_get_crashed_backend_activity(
            pid,
            activity_buffer.as_mut_ptr().cast::<c_char>(),
            size_of::<[c_char; 1024]>() as c_int,
        );
    }

    if WIFEXITED(exitstatus) != 0 {
        ereport!(
            lev,
            /*------
            translator: %s is a noun phrase describing a child process, such as
            "server process" */
            errmsg!(
                "%s (PID %d) exited with exit code %d",
                procname,
                pid,
                WEXITSTATUS(exitstatus)
            ),
            if !activity.is_null() {
                errdetail!("Failed process was running: %s", activity)
            } else {
                0
            }
        );
    } else if WIFSIGNALED(exitstatus) != 0 {
        #[cfg(windows)]
        ereport!(
            lev,
            /*------
            translator: %s is a noun phrase describing a child process, such as
            "server process" */
            errmsg!(
                "%s (PID %d) was terminated by exception 0x%X",
                procname,
                pid,
                WTERMSIG(exitstatus) as core::ffi::c_uint
            ),
            errhint!(
                "See C include file \"ntstatus.h\" for a description of the hexadecimal value."
            ),
            if !activity.is_null() {
                errdetail!("Failed process was running: %s", activity)
            } else {
                0
            }
        );
        #[cfg(not(windows))]
        ereport!(
            lev,
            /*------
            translator: %s is a noun phrase describing a child process, such as
            "server process" */
            errmsg!(
                "%s (PID %d) was terminated by signal %d: %s",
                procname,
                pid,
                WTERMSIG(exitstatus),
                pg_strsignal(WTERMSIG(exitstatus))
            ),
            if !activity.is_null() {
                errdetail!("Failed process was running: %s", activity)
            } else {
                0
            }
        );
    } else {
        ereport!(
            lev,
            /*------
            translator: %s is a noun phrase describing a child process, such as
            "server process" */
            errmsg!(
                "%s (PID %d) exited with unrecognized status %d",
                procname,
                pid,
                exitstatus
            ),
            if !activity.is_null() {
                errdetail!("Failed process was running: %s", activity)
            } else {
                0
            }
        );
    }
}

/*
 * Advance the postmaster's state machine and take actions as appropriate
 *
 * This is common code for process_pm_shutdown_request(),
 * process_pm_child_exit() and process_pm_pmsignal(), which process the signals
 * that might mean we need to change state.
 */
/* own symbol in the C object: keep it out of line */
#[inline(never)]
unsafe fn PostmasterStateMachine() {
    pg_func!(PostmasterStateMachine);

    /* If we're doing a smart shutdown, try to advance that state. */
    if pmState == PM_RUN || pmState == PM_HOT_STANDBY {
        if !connsAllowed {
            /*
             * This state ends when we have no normal client backends running.
             * Then we're ready to stop other children.
             */
            if CountChildren(btmask(B_BACKEND)) == 0 {
                UpdatePMState(PM_STOP_BACKENDS);
            }
        }
    }

    /*
     * In the PM_WAIT_BACKENDS state, wait for all the regular backends and
     * processes like autovacuum and background workers that are comparable to
     * backends to exit.
     *
     * PM_STOP_BACKENDS is a transient state that means the same as
     * PM_WAIT_BACKENDS, but we signal the processes first, before waiting for
     * them.  Treating it as a distinct pmState allows us to share this code
     * across multiple shutdown code paths.
     */
    if pmState == PM_STOP_BACKENDS || pmState == PM_WAIT_BACKENDS {
        let mut targetMask: BackendTypeMask = BTYPE_MASK_NONE;

        /*
         * PM_WAIT_BACKENDS state ends when we have no regular backends, no
         * autovac launcher or workers, and no bgworkers (including
         * unconnected ones).
         */
        targetMask = btmask_add(
            targetMask,
            [B_BACKEND, B_AUTOVAC_LAUNCHER, B_AUTOVAC_WORKER, B_BG_WORKER],
        );

        /*
         * No walwriter, bgwriter, slot sync worker, or WAL summarizer either.
         */
        targetMask = btmask_add(
            targetMask,
            [
                B_WAL_WRITER,
                B_BG_WRITER,
                B_SLOTSYNC_WORKER,
                B_WAL_SUMMARIZER,
            ],
        );

        /* If we're in recovery, also stop startup and walreceiver procs */
        targetMask = btmask_add(targetMask, [B_STARTUP, B_WAL_RECEIVER]);

        /*
         * If we are doing crash recovery or an immediate shutdown then we
         * expect archiver, checkpointer, io workers and walsender to exit as
         * well, otherwise not.
         */
        if FatalError || Shutdown >= ImmediateShutdown {
            targetMask = btmask_add(
                targetMask,
                [B_CHECKPOINTER, B_ARCHIVER, B_IO_WORKER, B_WAL_SENDER],
            );
        }

        /*
         * Normally archiver, checkpointer, IO workers and walsenders will
         * continue running; they will be terminated later after writing the
         * checkpoint record.  We also let dead-end children to keep running
         * for now.  The syslogger process exits last.
         *
         * This assertion checks that we have covered all backend types,
         * either by including them in targetMask, or by noting here that they
         * are allowed to continue running.
         */
        if ASSERT_CHECKING {
            let mut remainMask: BackendTypeMask = BTYPE_MASK_NONE;

            remainMask = btmask_add(remainMask, [B_DEAD_END_BACKEND, B_LOGGER]);

            /*
             * Archiver, checkpointer, IO workers, and walsender may or may
             * not be in targetMask already.
             */
            remainMask = btmask_add(
                remainMask,
                [B_ARCHIVER, B_CHECKPOINTER, B_IO_WORKER, B_WAL_SENDER],
            );

            /* these are not real postmaster children */
            remainMask = btmask_add(remainMask, [B_INVALID, B_STANDALONE_BACKEND]);

            /* All types should be included in targetMask or remainMask */
            Assert!((remainMask.mask | targetMask.mask) == BTYPE_MASK_ALL.mask);
        }

        /* If we had not yet signaled the processes to exit, do so now */
        if pmState == PM_STOP_BACKENDS {
            /*
             * Forget any pending requests for background workers, since we're
             * no longer willing to launch any new workers.  (If additional
             * requests arrive, BackgroundWorkerStateChange will reject them.)
             */
            ForgetUnstartedBackgroundWorkers();

            SignalChildren(SIGTERM, targetMask);

            UpdatePMState(PM_WAIT_BACKENDS);
        }

        /* Are any of the target processes still running? */
        if CountChildren(targetMask) == 0 {
            if Shutdown >= ImmediateShutdown || FatalError {
                /*
                 * Stop any dead-end children and stop creating new ones.
                 *
                 * NB: Similar code exists in HandleFatalError(), when the
                 * error happens in pmState > PM_WAIT_BACKENDS.
                 */
                UpdatePMState(PM_WAIT_DEAD_END);
                ConfigurePostmasterWaitSet(false);
                SignalChildren(SIGQUIT, btmask(B_DEAD_END_BACKEND));

                /*
                 * We already SIGQUIT'd auxiliary processes (other than
                 * logger), if any, when we started immediate shutdown or
                 * entered FatalError state.
                 */
            } else {
                /*
                 * If we get here, we are proceeding with normal shutdown. All
                 * the regular children are gone, and it's time to tell the
                 * checkpointer to do a shutdown checkpoint.
                 */
                Assert!(Shutdown > NoShutdown);
                /* Start the checkpointer if not running */
                if CheckpointerPMChild.is_null() {
                    CheckpointerPMChild = StartChildProcess(B_CHECKPOINTER);
                }
                /* And tell it to write the shutdown checkpoint */
                if !CheckpointerPMChild.is_null() {
                    signal_child(CheckpointerPMChild, SIGINT);
                    UpdatePMState(PM_WAIT_XLOG_SHUTDOWN);
                } else {
                    /*
                     * If we failed to fork a checkpointer, just shut down.
                     * Any required cleanup will happen at next restart. We
                     * set FatalError so that an "abnormal shutdown" message
                     * gets logged when we exit.
                     *
                     * We don't consult send_abort_for_crash here, as it's
                     * unlikely that dumping cores would illuminate the reason
                     * for checkpointer fork failure.
                     *
                     * XXX: It may be worth to introduce a different PMQUIT
                     * value that signals that the cluster is in a bad state,
                     * without a process having crashed. But right now this
                     * path is very unlikely to be reached, so it isn't
                     * obviously worthwhile adding a distinct error message in
                     * quickdie().
                     */
                    HandleFatalError(PMQUIT_FOR_CRASH, false);
                }
            }
        }
    }

    /*
     * The state transition from PM_WAIT_XLOG_SHUTDOWN to
     * PM_WAIT_XLOG_ARCHIVAL is in process_pm_pmsignal(), in response to
     * PMSIGNAL_XLOG_IS_SHUTDOWN.
     */

    if pmState == PM_WAIT_XLOG_ARCHIVAL {
        /*
         * PM_WAIT_XLOG_ARCHIVAL state ends when there are no children other
         * than checkpointer, io workers and dead-end children left. There
         * shouldn't be any regular backends left by now anyway; what we're
         * really waiting for is for walsenders and archiver to exit.
         */
        if CountChildren(btmask_all_except([
            B_CHECKPOINTER,
            B_IO_WORKER,
            B_LOGGER,
            B_DEAD_END_BACKEND,
        ])) == 0
        {
            UpdatePMState(PM_WAIT_IO_WORKERS);
            SignalChildren(SIGUSR2, btmask(B_IO_WORKER));
        }
    }

    if pmState == PM_WAIT_IO_WORKERS {
        /*
         * PM_WAIT_IO_WORKERS state ends when there's only checkpointer and
         * dead-end children left.
         */
        if io_worker_count == 0 {
            UpdatePMState(PM_WAIT_CHECKPOINTER);

            /*
             * Now that the processes mentioned above are gone, tell
             * checkpointer to shut down too. That allows checkpointer to
             * perform some last bits of cleanup without other processes
             * interfering.
             */
            if !CheckpointerPMChild.is_null() {
                signal_child(CheckpointerPMChild, SIGUSR2);
            }
        }
    }

    /*
     * The state transition from PM_WAIT_CHECKPOINTER to PM_WAIT_DEAD_END is
     * in process_pm_child_exit().
     */

    if pmState == PM_WAIT_DEAD_END {
        /*
         * PM_WAIT_DEAD_END state ends when all other children are gone except
         * for the logger.  During normal shutdown, all that remains are
         * dead-end backends, but in FatalError processing we jump straight
         * here with more processes remaining.  Note that they have already
         * been sent appropriate shutdown signals, either during a normal
         * state transition leading up to PM_WAIT_DEAD_END, or during
         * FatalError processing.
         *
         * The reason we wait is to protect against a new postmaster starting
         * conflicting subprocesses; this isn't an ironclad protection, but it
         * at least helps in the shutdown-and-immediately-restart scenario.
         */
        if CountChildren(btmask_all_except([B_LOGGER])) == 0 {
            /* These other guys should be dead already */
            Assert!(StartupPMChild.is_null());
            Assert!(WalReceiverPMChild.is_null());
            Assert!(WalSummarizerPMChild.is_null());
            Assert!(BgWriterPMChild.is_null());
            Assert!(CheckpointerPMChild.is_null());
            Assert!(WalWriterPMChild.is_null());
            Assert!(AutoVacLauncherPMChild.is_null());
            Assert!(SlotSyncWorkerPMChild.is_null());
            /* syslogger is not considered here */
            UpdatePMState(PM_NO_CHILDREN);
        }
    }

    /*
     * If we've been told to shut down, we exit as soon as there are no
     * remaining children.  If there was a crash, cleanup will occur at the
     * next startup.  (Before PostgreSQL 8.3, we tried to recover from the
     * crash before exiting, but that seems unwise if we are quitting because
     * we got SIGTERM from init --- there may well not be time for recovery
     * before init decides to SIGKILL us.)
     *
     * Note that the syslogger continues to run.  It will exit when it sees
     * EOF on its input pipe, which happens when there are no more upstream
     * processes.
     */
    if Shutdown > NoShutdown && pmState == PM_NO_CHILDREN {
        if FatalError {
            ereport!(LOG, errmsg!("abnormal database system shutdown"));
            ExitPostmaster(1);
        } else {
            /*
             * Normal exit from the postmaster is here.  We don't need to log
             * anything here, since the UnlinkLockFiles proc_exit callback
             * will do so, and that should be the last user-visible action.
             */
            ExitPostmaster(0);
        }
    }

    /*
     * If the startup process failed, or the user does not want an automatic
     * restart after backend crashes, wait for all non-syslogger children to
     * exit, and then exit postmaster.  We don't try to reinitialize when the
     * startup process fails, because more than likely it will just fail again
     * and we will keep trying forever.
     */
    if pmState == PM_NO_CHILDREN {
        if StartupStatus == STARTUP_CRASHED {
            ereport!(LOG, errmsg!("shutting down due to startup process failure"));
            ExitPostmaster(1);
        }
        if !restart_after_crash {
            ereport!(
                LOG,
                errmsg!("shutting down because \"restart_after_crash\" is off")
            );
            ExitPostmaster(1);
        }
    }

    /*
     * If we need to recover from a crash, wait for all non-syslogger children
     * to exit, then reset shmem and start the startup process.
     */
    if FatalError && pmState == PM_NO_CHILDREN {
        ereport!(
            LOG,
            errmsg!("all server processes terminated; reinitializing")
        );

        /* remove leftover temporary files after a crash */
        if remove_temp_files_after_crash {
            RemovePgTempFiles();
        }

        /* allow background workers to immediately restart */
        ResetBackgroundWorkerCrashTimes();

        shmem_exit(1);

        /* re-read control file into local memory */
        LocalProcessControlFile(true);

        /*
         * Re-initialize shared memory and semaphores.  Note: We don't call
         * RegisterBuiltinShmemCallbacks(), we keep the old registrations.  In
         * order to re-register structs in extensions, we'd need to reload
         * shared preload libraries, and we don't want to do that.
         */
        ResetShmemAllocator();
        ShmemCallRequestCallbacks();
        CreateSharedMemoryAndSemaphores();

        UpdatePMState(PM_STARTUP);

        /* Make sure we can perform I/O while starting up. */
        maybe_start_io_workers();

        StartupPMChild = StartChildProcess(B_STARTUP);
        Assert!(!StartupPMChild.is_null());
        StartupStatus = STARTUP_RUNNING;
        /* crash recovery started, reset SIGKILL flag */
        AbortStartTime = 0;

        /* start accepting server socket connection events again */
        ConfigurePostmasterWaitSet(true);
    }
}

/// ```c
/// #define PM_TOSTR_CASE(sym) case sym: return #sym
/// ```
/* no symbol of its own in the C object: clang inlines it into UpdatePMState */
#[inline(always)]
unsafe fn pmstate_name(state: PMState) -> *const c_char {
    match state {
        PM_INIT => return c"PM_INIT".as_ptr(),
        PM_STARTUP => return c"PM_STARTUP".as_ptr(),
        PM_RECOVERY => return c"PM_RECOVERY".as_ptr(),
        PM_HOT_STANDBY => return c"PM_HOT_STANDBY".as_ptr(),
        PM_RUN => return c"PM_RUN".as_ptr(),
        PM_STOP_BACKENDS => return c"PM_STOP_BACKENDS".as_ptr(),
        PM_WAIT_BACKENDS => return c"PM_WAIT_BACKENDS".as_ptr(),
        PM_WAIT_XLOG_SHUTDOWN => return c"PM_WAIT_XLOG_SHUTDOWN".as_ptr(),
        PM_WAIT_XLOG_ARCHIVAL => return c"PM_WAIT_XLOG_ARCHIVAL".as_ptr(),
        PM_WAIT_IO_WORKERS => return c"PM_WAIT_IO_WORKERS".as_ptr(),
        PM_WAIT_DEAD_END => return c"PM_WAIT_DEAD_END".as_ptr(),
        PM_WAIT_CHECKPOINTER => return c"PM_WAIT_CHECKPOINTER".as_ptr(),
        PM_NO_CHILDREN => return c"PM_NO_CHILDREN".as_ptr(),
        _ => {}
    }

    pg_unreachable();
    /* return "";  silence compiler */
}

/*
 * Simple wrapper for updating pmState. The main reason to have this wrapper
 * is that it makes it easy to log all state transitions.
 */
/* own symbol in the C object: keep it out of line */
#[inline(never)]
unsafe fn UpdatePMState(newState: PMState) {
    pg_func!(UpdatePMState);

    elog!(
        DEBUG1,
        "updating PMState from %s to %s",
        pmstate_name(pmState),
        pmstate_name(newState)
    );
    pmState = newState;
}

/*
 * Launch background processes after state change, or relaunch after an
 * existing process has exited.
 *
 * Check the current pmState and the status of any background processes.  If
 * there are any background processes missing that should be running in the
 * current state, but are not, launch them.
 */
/* no symbol of its own in the C object: clang inlines it into ServerLoop */
#[inline(always)]
unsafe fn LaunchMissingBackgroundProcesses() {
    /* Syslogger is active in all states */
    if SysLoggerPMChild.is_null() && Logging_collector {
        StartSysLogger();
    }

    /*
     * The number of configured workers might have changed, or a prior start
     * of a worker might have failed. Check if we need to start/stop any
     * workers.
     *
     * A config file change will always lead to this function being called, so
     * we always will process the config change in a timely manner.
     */
    maybe_start_io_workers();

    /*
     * The checkpointer and the background writer are active from the start,
     * until shutdown is initiated.
     *
     * (If the checkpointer is not running when we enter the
     * PM_WAIT_XLOG_SHUTDOWN state, it is launched one more time to perform
     * the shutdown checkpoint.  That's done in PostmasterStateMachine(), not
     * here.)
     */
    if pmState == PM_RUN
        || pmState == PM_RECOVERY
        || pmState == PM_HOT_STANDBY
        || pmState == PM_STARTUP
    {
        if CheckpointerPMChild.is_null() {
            CheckpointerPMChild = StartChildProcess(B_CHECKPOINTER);
        }
        if BgWriterPMChild.is_null() {
            BgWriterPMChild = StartChildProcess(B_BG_WRITER);
        }
    }

    /*
     * WAL writer is needed only in normal operation (else we cannot be
     * writing any new WAL).
     */
    if WalWriterPMChild.is_null() && pmState == PM_RUN {
        WalWriterPMChild = StartChildProcess(B_WAL_WRITER);
    }

    /*
     * We don't want autovacuum to run in binary upgrade mode because
     * autovacuum might update relfrozenxid for empty tables before the
     * physical files are put in place.
     */
    if !IsBinaryUpgrade
        && AutoVacLauncherPMChild.is_null()
        && (AutoVacuumingActive() || start_autovac_launcher)
        && pmState == PM_RUN
    {
        AutoVacLauncherPMChild = StartChildProcess(B_AUTOVAC_LAUNCHER);
        if !AutoVacLauncherPMChild.is_null() {
            start_autovac_launcher = false; /* signal processed */
        }
    }

    /*
     * If WAL archiving is enabled always, we are allowed to start archiver
     * even during recovery.
     */
    if PgArchPMChild.is_null()
        && ((XLogArchivingActive() && pmState == PM_RUN)
            || (XLogArchivingAlways() && (pmState == PM_RECOVERY || pmState == PM_HOT_STANDBY)))
        && PgArchCanRestart()
    {
        PgArchPMChild = StartChildProcess(B_ARCHIVER);
    }

    /*
     * If we need to start a slot sync worker, try to do that now
     *
     * We allow to start the slot sync worker when we are on a hot standby,
     * fast or immediate shutdown is not in progress, slot sync parameters are
     * configured correctly, and it is the first time of worker's launch, or
     * enough time has passed since the worker was launched last.
     */
    if SlotSyncWorkerPMChild.is_null()
        && pmState == PM_HOT_STANDBY
        && Shutdown <= SmartShutdown
        && sync_replication_slots
        && ValidateSlotSyncParams(LOG)
        && SlotSyncWorkerCanRestart()
    {
        SlotSyncWorkerPMChild = StartChildProcess(B_SLOTSYNC_WORKER);
    }

    /*
     * If we need to start a WAL receiver, try to do that now
     *
     * Note: if a walreceiver process is already running, it might seem that
     * we should clear WalReceiverRequested.  However, there's a race
     * condition if the walreceiver terminates and the startup process
     * immediately requests a new one: it's quite possible to get the signal
     * for the request before reaping the dead walreceiver process.  Better to
     * risk launching an extra walreceiver than to miss launching one we need.
     * (The walreceiver code has logic to recognize that it should go away if
     * not needed.)
     */
    if WalReceiverRequested {
        if WalReceiverPMChild.is_null()
            && (pmState == PM_STARTUP || pmState == PM_RECOVERY || pmState == PM_HOT_STANDBY)
            && Shutdown <= SmartShutdown
        {
            WalReceiverPMChild = StartChildProcess(B_WAL_RECEIVER);
            if !WalReceiverPMChild.is_null() {
                WalReceiverRequested = false;
            }
            /* else leave the flag set, so we'll try again later */
        }
    }

    /* If we need to start a WAL summarizer, try to do that now */
    if summarize_wal
        && WalSummarizerPMChild.is_null()
        && (pmState == PM_RUN || pmState == PM_HOT_STANDBY)
        && Shutdown <= SmartShutdown
    {
        WalSummarizerPMChild = StartChildProcess(B_WAL_SUMMARIZER);
    }

    /* Get other worker processes running, if needed */
    if StartWorkerNeeded || HaveCrashedWorker {
        maybe_start_bgworkers();
    }
}

/*
 * Return string representation of signal.
 *
 * Because this is only implemented for signals we already rely on in this
 * file we don't need to deal with unimplemented or same-numeric-value signals
 * (as we'd e.g. have to for EWOULDBLOCK / EAGAIN).
 */
/* no symbol of its own in the C object: clang inlines it into signal_child */
#[inline(always)]
unsafe fn pm_signame(signal: c_int) -> *const c_char {
    /* #define PM_TOSTR_CASE(sym) case sym: return #sym */
    match signal {
        SIGABRT => return c"SIGABRT".as_ptr(),
        SIGCHLD => return c"SIGCHLD".as_ptr(),
        SIGHUP => return c"SIGHUP".as_ptr(),
        SIGINT => return c"SIGINT".as_ptr(),
        SIGKILL => return c"SIGKILL".as_ptr(),
        SIGQUIT => return c"SIGQUIT".as_ptr(),
        SIGTERM => return c"SIGTERM".as_ptr(),
        SIGUSR1 => return c"SIGUSR1".as_ptr(),
        SIGUSR2 => return c"SIGUSR2".as_ptr(),
        _ => {
            /* all signals sent by postmaster should be listed here */
            Assert!(false);
            return c"(unknown)".as_ptr();
        }
    }

    /* return "";  silence compiler */
}

/*
 * Send a signal to a postmaster child process
 *
 * On systems that have setsid(), each child process sets itself up as a
 * process group leader.  For signals that are generally interpreted in the
 * appropriate fashion, we signal the entire process group not just the
 * direct child process.  This allows us to, for example, SIGQUIT a blocked
 * archive_recovery script, or SIGINT a script being run by a backend via
 * system().
 *
 * There is a race condition for recently-forked children: they might not
 * have executed setsid() yet.  So we signal the child directly as well as
 * the group.  We assume such a child will handle the signal before trying
 * to spawn any grandchild processes.  We also assume that signaling the
 * child twice will not cause any problems.
 */
/* own symbol in the C object: keep it out of line */
#[inline(never)]
unsafe fn signal_child(pmchild: *mut PMChild, signal: c_int) {
    pg_func!(signal_child);

    let pid: pid_t = (*pmchild).pid;

    ereport!(
        DEBUG3,
        errmsg_internal!(
            "sending signal %d/%s to %s process with pid %d",
            signal,
            pm_signame(signal),
            GetBackendTypeDesc((*pmchild).bkend_type),
            (*pmchild).pid as c_int
        )
    );

    if kill(pid, signal) < 0 {
        elog!(DEBUG3, "kill(%ld,%d) failed: %m", pid as c_long, signal);
    }
    #[cfg(HAVE_SETSID)]
    match signal {
        SIGINT | SIGTERM | SIGQUIT | SIGKILL | SIGABRT => {
            if kill(pid.wrapping_neg(), signal) < 0 {
                elog!(
                    DEBUG3,
                    "kill(%ld,%d) failed: %m",
                    pid.wrapping_neg() as c_long,
                    signal
                );
            }
        }
        _ => {}
    }
}

/*
 * Send a signal to the targeted children.
 */
/* no symbol of its own in the C object: clang inlines it into its callers */
#[inline(always)]
unsafe fn SignalChildren(signal: c_int, targetMask: BackendTypeMask) -> bool {
    let mut iter: dlist_iter = dlist_iter {
        cur: null_mut(),
        end: null_mut(),
    };
    let mut signaled: bool = false;

    dlist_foreach!(iter, &raw mut ActiveChildList, {
        let bp: *mut PMChild = dlist_container!(PMChild, elem, iter.cur);

        /*
         * If we need to distinguish between B_BACKEND and B_WAL_SENDER, check
         * if any B_BACKEND backends have recently announced that they are
         * actually WAL senders.
         */
        if btmask_contains(targetMask, B_WAL_SENDER) != btmask_contains(targetMask, B_BACKEND)
            && (*bp).bkend_type == B_BACKEND
        {
            if IsPostmasterChildWalSender((*bp).child_slot) {
                (*bp).bkend_type = B_WAL_SENDER;
            }
        }

        if !btmask_contains(targetMask, (*bp).bkend_type) {
            continue;
        }

        signal_child(bp, signal);
        signaled = true;
    });
    signaled
}

/*
 * Send a termination signal to children.  This considers all of our children
 * processes, except syslogger.
 */
/* no symbol of its own in the C object: clang inlines it into its callers */
#[inline(always)]
unsafe fn TerminateChildren(signal: c_int) {
    SignalChildren(signal, btmask_all_except([B_LOGGER]));
    if !StartupPMChild.is_null() {
        if signal == SIGQUIT || signal == SIGKILL || signal == SIGABRT {
            StartupStatus = STARTUP_SIGNALED;
        }
    }
}

/*
 * BackendStartup -- start backend process
 *
 * returns: STATUS_ERROR if the fork failed, STATUS_OK otherwise.
 *
 * Note: if you change this code, also consider StartAutovacuumWorker and
 * StartBackgroundWorker.
 */
/* no symbol of its own in the C object: clang inlines it into ServerLoop,
 * which every backend's frames sit on */
#[inline(always)]
unsafe fn BackendStartup(client_sock: *mut ClientSocket) -> c_int {
    pg_func!(BackendStartup);

    let mut bn: *mut PMChild = null_mut();
    let pid: pid_t;
    let mut startup_data: BackendStartupData = core::mem::zeroed(); /* uninitialized in the C */
    let mut cac: CAC_state;

    /*
     * Capture time that Postmaster got a socket from accept (for logging
     * connection establishment and setup total duration).
     */
    startup_data.socket_created = GetCurrentTimestamp();

    /*
     * Allocate and assign the child slot.  Note we must do this before
     * forking, so that we can handle failures (out of memory or child-process
     * slots) cleanly.
     */
    cac = canAcceptConnections(B_BACKEND);
    if cac == CAC_OK {
        /* Can change later to B_WAL_SENDER */
        bn = AssignPostmasterChildSlot(B_BACKEND);
        if bn.is_null() {
            /*
             * Too many regular child processes; launch a dead-end child
             * process instead.
             */
            cac = CAC_TOOMANY;
        }
    }
    if bn.is_null() {
        bn = AllocDeadEndChild();
        if bn.is_null() {
            ereport!(
                LOG,
                errcode(ERRCODE_OUT_OF_MEMORY),
                errmsg!("out of memory")
            );
            return STATUS_ERROR;
        }
    }

    /* Pass down canAcceptConnections state */
    startup_data.canAcceptConnections = cac;
    (*bn).rw = null_mut();

    /* Hasn't asked to be notified about any bgworkers yet */
    (*bn).bgworker_notify = false;

    pid = postmaster_child_launch(
        (*bn).bkend_type,
        (*bn).child_slot,
        (&raw mut startup_data).cast::<c_void>(),
        size_of::<BackendStartupData>(),
        client_sock,
    );
    if pid < 0 {
        /* in parent, fork failed */
        let save_errno: c_int = *errno();

        let _ = ReleasePostmasterChildSlot(bn);
        *errno() = save_errno;
        ereport!(
            LOG,
            errmsg!("could not fork new process for connection: %m")
        );
        report_fork_failure_to_client(client_sock, save_errno);
        return STATUS_ERROR;
    }

    /* in parent, successful fork */
    ereport!(
        DEBUG2,
        errmsg_internal!(
            "forked new %s, pid=%d socket=%d",
            GetBackendTypeDesc((*bn).bkend_type),
            pid as c_int,
            (*client_sock).sock as c_int
        )
    );

    /*
     * Everything's been successful, it's safe to add this backend to our list
     * of backends.
     */
    (*bn).pid = pid;
    STATUS_OK
}

/*
 * Try to report backend fork() failure to client before we close the
 * connection.  Since we do not care to risk blocking the postmaster on
 * this connection, we set the connection to non-blocking and try only once.
 *
 * This is grungy special-purpose code; we cannot use backend libpq since
 * it's not up and running.
 */
/* no symbol of its own in the C object: clang inlines it into ServerLoop */
#[inline(always)]
unsafe fn report_fork_failure_to_client(client_sock: *mut ClientSocket, errnum: c_int) {
    let mut buffer: MaybeUninit<[c_char; 1000]> = MaybeUninit::uninit();
    let mut rc: c_int;

    /* Format the error message packet (always V2 protocol) */
    snprintf!(
        buffer.as_mut_ptr().cast::<c_char>(),
        size_of::<[c_char; 1000]>(),
        "E%s%s\n",
        gettext(c"could not fork new process for connection: ".as_ptr()),
        pg_strerror(errnum)
    );

    /* Set port to non-blocking.  Don't do send() if this fails */
    if !pg_set_noblock((*client_sock).sock) {
        return;
    }

    /* We'll retry after EINTR, but ignore all other failures */
    loop {
        rc = send(
            (*client_sock).sock,
            buffer.as_ptr().cast::<c_void>(),
            strlen(buffer.as_ptr().cast::<c_char>()) + 1,
            0,
        ) as c_int;
        if !(rc < 0 && *errno() == EINTR) {
            break;
        }
    }
}

/*
 * ExitPostmaster -- cleanup
 *
 * Do NOT call exit() directly --- always go through here!
 */
/* own symbol in the C object: keep it out of line */
#[inline(never)]
unsafe fn ExitPostmaster(status: c_int) -> ! {
    pg_func!(ExitPostmaster);

    #[cfg(HAVE_PTHREAD_IS_THREADED_NP)]
    {
        /*
         * There is no known cause for a postmaster to become multithreaded after
         * startup.  However, we might reach here via an error exit before
         * reaching the test in PostmasterMain, so provide the same hint as there.
         * This message uses LOG level, because an unclean shutdown at this point
         * would usually not look much different from a clean shutdown.
         */
        if pthread_is_threaded_np() != 0 {
            ereport!(
                LOG,
                errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                errmsg!("postmaster became multithreaded"),
                errhint!("Set the LC_ALL environment variable to a valid locale.")
            );
        }
    }

    /* should cleanup shared memory and kill all backends */

    /*
     * Not sure of the semantics here.  When the Postmaster dies, should the
     * backends all be killed? probably not.
     *
     * MUST		-- vadim 05-10-1999
     */

    proc_exit(status);
    /* proc_exit() is pg_noreturn; the bindings declare it returning void */
    pg_unreachable()
}

/*
 * Handle pmsignal conditions representing requests from backends,
 * and check for promote and logrotate requests from pg_ctl.
 */
/* no symbol of its own in the C object: clang inlines it into ServerLoop */
#[inline(always)]
unsafe fn process_pm_pmsignal() {
    pg_func!(process_pm_pmsignal);

    let mut request_state_update: bool = false;

    write_volatile(&raw mut pending_pm_pmsignal, false as sig_atomic_t);

    ereport!(
        DEBUG2,
        errmsg_internal!("postmaster received pmsignal signal")
    );

    /*
     * RECOVERY_STARTED and BEGIN_HOT_STANDBY signals are ignored in
     * unexpected states. If the startup process quickly starts up, completes
     * recovery, exits, we might process the death of the startup process
     * first. We don't want to go back to recovery in that case.
     */
    if CheckPostmasterSignal(PMSIGNAL_RECOVERY_STARTED)
        && pmState == PM_STARTUP
        && Shutdown == NoShutdown
    {
        /* WAL redo has started. We're out of reinitialization. */
        FatalError = false;
        AbortStartTime = 0;
        reachedConsistency = false;

        /*
         * Start the archiver if we're responsible for (re-)archiving received
         * files.
         */
        Assert!(PgArchPMChild.is_null());
        if XLogArchivingAlways() {
            PgArchPMChild = StartChildProcess(B_ARCHIVER);
        }

        /*
         * If we aren't planning to enter hot standby mode later, treat
         * RECOVERY_STARTED as meaning we're out of startup, and report status
         * accordingly.
         */
        if !EnableHotStandby {
            AddToDataDirLockFile(LOCK_FILE_LINE_PM_STATUS, PM_STATUS_STANDBY.as_ptr());
            #[cfg(USE_SYSTEMD)]
            sd_notify(0, c"READY=1".as_ptr());
        }

        UpdatePMState(PM_RECOVERY);
    }

    if CheckPostmasterSignal(PMSIGNAL_RECOVERY_CONSISTENT)
        && pmState == PM_RECOVERY
        && Shutdown == NoShutdown
    {
        reachedConsistency = true;
    }

    if CheckPostmasterSignal(PMSIGNAL_BEGIN_HOT_STANDBY)
        && (pmState == PM_RECOVERY && Shutdown == NoShutdown)
    {
        ereport!(
            LOG,
            errmsg!("database system is ready to accept read-only connections")
        );

        /* Report status */
        AddToDataDirLockFile(LOCK_FILE_LINE_PM_STATUS, PM_STATUS_READY.as_ptr());
        #[cfg(USE_SYSTEMD)]
        sd_notify(0, c"READY=1".as_ptr());

        UpdatePMState(PM_HOT_STANDBY);
        connsAllowed = true;

        /* Some workers may be scheduled to start now */
        StartWorkerNeeded = true;
    }

    /* Process IO worker start requests. */
    if CheckPostmasterSignal(PMSIGNAL_IO_WORKER_GROW) {
        /*
         * No local flag, as the state is exposed through pgaio_worker_*()
         * functions.  This signal is received on potentially actionable level
         * changes, so that maybe_start_io_workers() will run.
         */
    }

    /* Process background worker state changes. */
    if CheckPostmasterSignal(PMSIGNAL_BACKGROUND_WORKER_CHANGE) {
        /* Accept new worker requests only if not stopping. */
        BackgroundWorkerStateChange(pmState < PM_STOP_BACKENDS);
        StartWorkerNeeded = true;
    }

    /* Tell syslogger to rotate logfile if requested */
    if !SysLoggerPMChild.is_null() {
        if CheckLogrotateSignal() {
            signal_child(SysLoggerPMChild, SIGUSR1);
            RemoveLogrotateSignalFiles();
        } else if CheckPostmasterSignal(PMSIGNAL_ROTATE_LOGFILE) {
            signal_child(SysLoggerPMChild, SIGUSR1);
        }
    }

    if CheckPostmasterSignal(PMSIGNAL_START_AUTOVAC_LAUNCHER)
        && Shutdown <= SmartShutdown
        && pmState < PM_STOP_BACKENDS
    {
        /*
         * Start one iteration of the autovacuum daemon, even if autovacuuming
         * is nominally not enabled.  This is so we can have an active defense
         * against transaction ID wraparound.  We set a flag for the main loop
         * to do it rather than trying to do it here --- this is because the
         * autovac process itself may send the signal, and we want to handle
         * that by launching another iteration as soon as the current one
         * completes.
         */
        start_autovac_launcher = true;
    }

    if CheckPostmasterSignal(PMSIGNAL_START_AUTOVAC_WORKER)
        && Shutdown <= SmartShutdown
        && pmState < PM_STOP_BACKENDS
    {
        /* The autovacuum launcher wants us to start a worker process. */
        StartAutovacuumWorker();
    }

    if CheckPostmasterSignal(PMSIGNAL_START_WALRECEIVER) {
        /* Startup Process wants us to start the walreceiver process. */
        WalReceiverRequested = true;
    }

    if CheckPostmasterSignal(PMSIGNAL_XLOG_IS_SHUTDOWN) {
        /* Checkpointer completed the shutdown checkpoint */
        if pmState == PM_WAIT_XLOG_SHUTDOWN {
            /*
             * If we have an archiver subprocess, tell it to do a last archive
             * cycle and quit. Likewise, if we have walsender processes, tell
             * them to send any remaining WAL and quit.
             */
            Assert!(Shutdown > NoShutdown);

            /* Waken archiver for the last time */
            if !PgArchPMChild.is_null() {
                signal_child(PgArchPMChild, SIGUSR2);
            }

            /*
             * Waken walsenders for the last time. No regular backends should
             * be around anymore.
             */
            SignalChildren(SIGUSR2, btmask(B_WAL_SENDER));

            UpdatePMState(PM_WAIT_XLOG_ARCHIVAL);
        } else if !FatalError && Shutdown != ImmediateShutdown {
            /*
             * Checkpointer only ought to perform the shutdown checkpoint
             * during shutdown.  If somehow checkpointer did so in another
             * situation, we have no choice but to crash-restart.
             *
             * It's possible however that we get PMSIGNAL_XLOG_IS_SHUTDOWN
             * outside of PM_WAIT_XLOG_SHUTDOWN if an orderly shutdown was
             * "interrupted" by a crash or an immediate shutdown.
             */
            ereport!(LOG, errmsg!("WAL was shut down unexpectedly"));

            /*
             * Doesn't seem likely to help to take send_abort_for_crash into
             * account here.
             */
            HandleFatalError(PMQUIT_FOR_CRASH, false);
        }

        /*
         * Need to run PostmasterStateMachine() to check if we already can go
         * to the next state.
         */
        request_state_update = true;
    }

    /*
     * Try to advance postmaster's state machine, if a child requests it.
     */
    if CheckPostmasterSignal(PMSIGNAL_ADVANCE_STATE_MACHINE) {
        request_state_update = true;
    }

    /*
     * Be careful about the order of this action relative to this function's
     * other actions.  Generally, this should be after other actions, in case
     * they have effects PostmasterStateMachine would need to know about.
     * However, we should do it before the CheckPromoteSignal step, which
     * cannot have any (immediate) effect on the state machine, but does
     * depend on what state we're in now.
     */
    if request_state_update {
        PostmasterStateMachine();
    }

    if !StartupPMChild.is_null()
        && (pmState == PM_STARTUP || pmState == PM_RECOVERY || pmState == PM_HOT_STANDBY)
        && CheckPromoteSignal()
    {
        /*
         * Tell startup process to finish recovery.
         *
         * Leave the promote signal file in place and let the Startup process
         * do the unlink.
         */
        signal_child(StartupPMChild, SIGUSR2);
    }
}

/*
 * Dummy signal handler
 *
 * We use this for signals that we don't actually use in the postmaster,
 * but we do use in backends.  If we were to PG_SIG_IGN such signals in the
 * postmaster, then a newly started backend might drop a signal that arrives
 * before it's able to reconfigure its signal processing.  (See notes in
 * tcop/postgres.c.)
 */
/* own symbol in the C object: keep it out of line */
#[inline(never)]
#[allow(unused_variables)]
unsafe extern "C" fn dummy_handler(postgres_signal_arg: c_int, pg_siginfo: *const pg_signal_info) {}

/*
 * Count up number of child processes of specified types.
 */
/* own symbol in the C object: keep it out of line */
#[inline(never)]
unsafe fn CountChildren(targetMask: BackendTypeMask) -> c_int {
    pg_func!(CountChildren);

    let mut iter: dlist_iter = dlist_iter {
        cur: null_mut(),
        end: null_mut(),
    };
    let mut cnt: c_int = 0;

    dlist_foreach!(iter, &raw mut ActiveChildList, {
        let bp: *mut PMChild = dlist_container!(PMChild, elem, iter.cur);

        /*
         * If we need to distinguish between B_BACKEND and B_WAL_SENDER, check
         * if any B_BACKEND backends have recently announced that they are
         * actually WAL senders.
         */
        if btmask_contains(targetMask, B_WAL_SENDER) != btmask_contains(targetMask, B_BACKEND)
            && (*bp).bkend_type == B_BACKEND
        {
            if IsPostmasterChildWalSender((*bp).child_slot) {
                (*bp).bkend_type = B_WAL_SENDER;
            }
        }

        if !btmask_contains(targetMask, (*bp).bkend_type) {
            continue;
        }

        ereport!(
            DEBUG4,
            errmsg_internal!(
                "%s process %d is still running",
                GetBackendTypeDesc((*bp).bkend_type),
                (*bp).pid as c_int
            )
        );

        cnt += 1;
    });
    cnt
}

/*
 * StartChildProcess -- start an auxiliary process for the postmaster
 *
 * "type" determines what kind of child will be started.  All child types
 * initially go to AuxiliaryProcessMain, which will handle common setup.
 *
 * Return value of StartChildProcess is subprocess' PMChild entry, or NULL on
 * failure.
 */
/* own symbol in the C object: keep it out of line */
#[inline(never)]
unsafe fn StartChildProcess(type_: BackendType) -> *mut PMChild {
    pg_func!(StartChildProcess);

    let pmchild: *mut PMChild;
    let pid: pid_t;

    pmchild = AssignPostmasterChildSlot(type_);
    if pmchild.is_null() {
        if type_ == B_AUTOVAC_WORKER {
            ereport!(
                LOG,
                errcode(ERRCODE_CONFIGURATION_LIMIT_EXCEEDED),
                errmsg!("no slot available for new autovacuum worker process")
            );
        } else {
            /* shouldn't happen because we allocate enough slots */
            elog!(LOG, "no postmaster child slot available for aux process");
        }
        return null_mut();
    }

    pid = postmaster_child_launch(type_, (*pmchild).child_slot, null_mut(), 0, null());
    if pid < 0 {
        /* in parent, fork failed */
        ReleasePostmasterChildSlot(pmchild);
        ereport!(
            LOG,
            errmsg!(
                "could not fork \"%s\" process: %m",
                PostmasterChildName(type_)
            )
        );

        /*
         * fork failure is fatal during startup, but there's no need to choke
         * immediately if starting other child types fails.
         */
        if type_ == B_STARTUP {
            ExitPostmaster(1);
        }
        return null_mut();
    }

    /* in parent, successful fork */
    (*pmchild).pid = pid;
    pmchild
}

/*
 * StartSysLogger -- start the syslogger process
 */
/* own symbol in the C object: keep it out of line */
#[inline(never)]
unsafe fn StartSysLogger() {
    pg_func!(StartSysLogger);

    Assert!(SysLoggerPMChild.is_null());

    SysLoggerPMChild = AssignPostmasterChildSlot(B_LOGGER);
    if SysLoggerPMChild.is_null() {
        elog!(PANIC, "no postmaster child slot available for syslogger");
    }
    (*SysLoggerPMChild).pid = SysLogger_Start((*SysLoggerPMChild).child_slot);
    if (*SysLoggerPMChild).pid == 0 {
        ReleasePostmasterChildSlot(SysLoggerPMChild);
        SysLoggerPMChild = null_mut();
    }
}

/*
 * StartAutovacuumWorker
 *		Start an autovac worker process.
 *
 * This function is here because it enters the resulting PID into the
 * postmaster's private backends list.
 *
 * NB -- this code very roughly matches BackendStartup.
 */
/* no symbol of its own in the C object: clang inlines it into ServerLoop */
#[inline(always)]
unsafe fn StartAutovacuumWorker() {
    let bn: *mut PMChild;

    /*
     * If not in condition to run a process, don't try, but handle it like a
     * fork failure.  This does not normally happen, since the signal is only
     * supposed to be sent by autovacuum launcher when it's OK to do it, but
     * we have to check to avoid race-condition problems during DB state
     * changes.
     */
    if canAcceptConnections(B_AUTOVAC_WORKER) == CAC_OK {
        bn = StartChildProcess(B_AUTOVAC_WORKER);
        if !bn.is_null() {
            (*bn).bgworker_notify = false;
            (*bn).rw = null_mut();
            return;
        } else {
            /*
             * fork failed, fall through to report -- actual error message was
             * logged by StartChildProcess
             */
        }
    }

    /*
     * Report the failure to the launcher, if it's running.  (If it's not, we
     * might not even be connected to shared memory, so don't try to call
     * AutoVacWorkerFailed.)  Note that we also need to signal it so that it
     * responds to the condition, but we don't do that here, instead waiting
     * for ServerLoop to do it.  This way we avoid a ping-pong signaling in
     * quick succession between the autovac launcher and postmaster in case
     * things get ugly.
     */
    if !AutoVacLauncherPMChild.is_null() {
        AutoVacWorkerFailed();
        avlauncher_needs_signal = true;
    }
}

/*
 * Create the opts file
 */
/* own symbol in the C object: keep it out of line */
#[inline(never)]
unsafe fn CreateOptsFile(argc: c_int, argv: *mut *mut c_char, fullprogname: *mut c_char) -> bool {
    pg_func!(CreateOptsFile);

    let fp: *mut FILE;
    let mut i: c_int;

    const OPTS_FILE: &CStr = c"postmaster.opts";

    fp = fopen(OPTS_FILE.as_ptr(), c"w".as_ptr());
    if fp.is_null() {
        ereport!(
            LOG,
            errcode_for_file_access(),
            errmsg!("could not create file \"%s\": %m", OPTS_FILE.as_ptr())
        );
        return false;
    }

    fprintf!(fp, "%s", fullprogname);
    i = 1;
    while i < argc {
        fprintf!(fp, " \"%s\"", *argv.add(i as usize));
        i += 1;
    }
    fputs(c"\n".as_ptr(), fp);

    if fclose(fp) != 0 {
        ereport!(
            LOG,
            errcode_for_file_access(),
            errmsg!("could not write file \"%s\": %m", OPTS_FILE.as_ptr())
        );
        return false;
    }

    true
}

/*
 * Start a new bgworker.
 * Starting time conditions must have been checked already.
 *
 * Returns true on success, false on failure.
 * In either case, update the RegisteredBgWorker's state appropriately.
 *
 * NB -- this code very roughly matches BackendStartup.
 */
/* no symbol of its own in the C object: clang inlines it into maybe_start_bgworkers */
#[inline(always)]
unsafe fn StartBackgroundWorker(rw: *mut RegisteredBgWorker) -> bool {
    pg_func!(StartBackgroundWorker);

    let bn: *mut PMChild;
    let worker_pid: pid_t;

    Assert!((*rw).rw_pid == 0);

    /*
     * Allocate and assign the child slot.  Note we must do this before
     * forking, so that we can handle failures (out of memory or child-process
     * slots) cleanly.
     *
     * Treat failure as though the worker had crashed.  That way, the
     * postmaster will wait a bit before attempting to start it again; if we
     * tried again right away, most likely we'd find ourselves hitting the
     * same resource-exhaustion condition.
     */
    bn = AssignPostmasterChildSlot(B_BG_WORKER);
    if bn.is_null() {
        ereport!(
            LOG,
            errcode(ERRCODE_CONFIGURATION_LIMIT_EXCEEDED),
            errmsg!("no slot available for new background worker process")
        );
        (*rw).rw_crashed_at = GetCurrentTimestamp();
        return false;
    }
    (*bn).rw = rw;
    (*bn).bkend_type = B_BG_WORKER;
    (*bn).bgworker_notify = false;

    ereport!(
        DEBUG1,
        errmsg_internal!(
            "starting background worker process \"%s\"",
            (&raw const (*rw).rw_worker.bgw_name).cast::<c_char>()
        )
    );

    worker_pid = postmaster_child_launch(
        B_BG_WORKER,
        (*bn).child_slot,
        (&raw mut (*rw).rw_worker).cast::<c_void>(),
        size_of::<BackgroundWorker>(),
        null(),
    );
    if worker_pid == -1 {
        /* in postmaster, fork failed ... */
        ereport!(LOG, errmsg!("could not fork background worker process: %m"));
        /* undo what AssignPostmasterChildSlot did */
        ReleasePostmasterChildSlot(bn);

        /* mark entry as crashed, so we'll try again later */
        (*rw).rw_crashed_at = GetCurrentTimestamp();
        return false;
    }

    /* in postmaster, fork successful ... */
    (*rw).rw_pid = worker_pid;
    (*bn).pid = (*rw).rw_pid;
    ReportBackgroundWorkerPID(rw);
    true
}

/*
 * Does the current postmaster state require starting a worker with the
 * specified start_time?
 */
/* no symbol of its own in the C object: clang inlines it into maybe_start_bgworkers */
#[inline(always)]
unsafe fn bgworker_should_start_now(start_time: BgWorkerStartTime) -> bool {
    /*
     * The C's PM_RUN case falls through to PM_HOT_STANDBY's, which falls
     * through to the PM_RECOVERY/PM_STARTUP/PM_INIT case: each arm here
     * repeats the tests of the cases it falls into.
     */
    match pmState {
        PM_NO_CHILDREN
        | PM_WAIT_CHECKPOINTER
        | PM_WAIT_DEAD_END
        | PM_WAIT_XLOG_ARCHIVAL
        | PM_WAIT_XLOG_SHUTDOWN
        | PM_WAIT_IO_WORKERS
        | PM_WAIT_BACKENDS
        | PM_STOP_BACKENDS => {}

        PM_RUN => {
            if start_time == BgWorkerStart_RecoveryFinished {
                return true;
            }
            /* pg_fallthrough; */
            if start_time == BgWorkerStart_ConsistentState {
                return true;
            }
            /* pg_fallthrough; */
            if start_time == BgWorkerStart_PostmasterStart {
                return true;
            }
        }

        PM_HOT_STANDBY => {
            if start_time == BgWorkerStart_ConsistentState {
                return true;
            }
            /* pg_fallthrough; */
            if start_time == BgWorkerStart_PostmasterStart {
                return true;
            }
        }

        PM_RECOVERY | PM_STARTUP | PM_INIT => {
            if start_time == BgWorkerStart_PostmasterStart {
                return true;
            }
        }

        _ => {}
    }

    false
}

/*
 * If the time is right, start background worker(s).
 *
 * As a side effect, the bgworker control variables are set or reset
 * depending on whether more workers may need to be started.
 *
 * We limit the number of workers started per call, to avoid consuming the
 * postmaster's attention for too long when many such requests are pending.
 * As long as StartWorkerNeeded is true, ServerLoop will not block and will
 * call this function again after dealing with any other issues.
 */
/* own symbol in the C object: keep it out of line */
#[inline(never)]
unsafe fn maybe_start_bgworkers() {
    const MAX_BGWORKERS_TO_LAUNCH: c_int = 100;
    let mut num_launched: c_int = 0;
    let mut now: TimestampTz = 0;
    let mut iter: dlist_mutable_iter = dlist_mutable_iter {
        cur: null_mut(),
        next: null_mut(),
        end: null_mut(),
    };

    /*
     * During crash recovery, we have no need to be called until the state
     * transition out of recovery.
     */
    if FatalError {
        StartWorkerNeeded = false;
        HaveCrashedWorker = false;
        return;
    }

    /* Don't need to be called again unless we find a reason for it below */
    StartWorkerNeeded = false;
    HaveCrashedWorker = false;

    dlist_foreach_modify!(iter, &raw mut BackgroundWorkerList, {
        let rw: *mut RegisteredBgWorker;

        rw = dlist_container!(RegisteredBgWorker, rw_lnode, iter.cur);

        /* ignore if already running */
        if (*rw).rw_pid != 0 {
            continue;
        }

        /* if marked for death, clean up and remove from list */
        if (*rw).rw_terminate {
            ForgetBackgroundWorker(rw);
            continue;
        }

        /*
         * If this worker has crashed previously, maybe it needs to be
         * restarted (unless on registration it specified it doesn't want to
         * be restarted at all).  Check how long ago did a crash last happen.
         * If the last crash is too recent, don't start it right away; let it
         * be restarted once enough time has passed.
         */
        if (*rw).rw_crashed_at != 0 {
            if (*rw).rw_worker.bgw_restart_time == BGW_NEVER_RESTART {
                let notify_pid: c_int;

                notify_pid = (*rw).rw_worker.bgw_notify_pid;

                ForgetBackgroundWorker(rw);

                /* Report worker is gone now. */
                if notify_pid != 0 {
                    kill(notify_pid, SIGUSR1);
                }

                continue;
            }

            /* read system time only when needed */
            if now == 0 {
                now = GetCurrentTimestamp();
            }

            if !TimestampDifferenceExceeds(
                (*rw).rw_crashed_at,
                now,
                (*rw).rw_worker.bgw_restart_time.wrapping_mul(1000),
            ) {
                /* Set flag to remember that we have workers to start later */
                HaveCrashedWorker = true;
                continue;
            }
        }

        if bgworker_should_start_now((*rw).rw_worker.bgw_start_time) {
            /* reset crash time before trying to start worker */
            (*rw).rw_crashed_at = 0;

            /*
             * Try to start the worker.
             *
             * On failure, give up processing workers for now, but set
             * StartWorkerNeeded so we'll come back here on the next iteration
             * of ServerLoop to try again.  (We don't want to wait, because
             * there might be additional ready-to-run workers.)  We could set
             * HaveCrashedWorker as well, since this worker is now marked
             * crashed, but there's no need because the next run of this
             * function will do that.
             */
            if !StartBackgroundWorker(rw) {
                StartWorkerNeeded = true;
                return;
            }

            /*
             * If we've launched as many workers as allowed, quit, but have
             * ServerLoop call us again to look for additional ready-to-run
             * workers.  There might not be any, but we'll find out the next
             * time we run.
             */
            num_launched += 1;
            if num_launched >= MAX_BGWORKERS_TO_LAUNCH {
                StartWorkerNeeded = true;
                return;
            }
        }
    });
}

/* no symbol of its own in the C object: clang inlines it into ServerLoop */
#[inline(always)]
unsafe fn maybe_reap_io_worker(pid: c_int) -> bool {
    let mut i: c_int = 0;
    while i < MAX_IO_WORKERS {
        if !(*io_worker_children_at(i)).is_null() && (**io_worker_children_at(i)).pid == pid {
            ReleasePostmasterChildSlot(*io_worker_children_at(i));

            io_worker_count -= 1;
            *io_worker_children_at(i) = null_mut();
            return true;
        }
        i += 1;
    }
    false
}

/*
 * Returns the next time at which maybe_start_io_workers() would start one or
 * more I/O workers.  Any time in the past means ASAP, and 0 means no worker
 * is currently scheduled.
 *
 * This is called by DetermineSleepTime() and also maybe_start_io_workers()
 * itself, to make sure that they agree.
 */
/* no symbol of its own in the C object: clang inlines it into its callers */
#[inline(always)]
unsafe fn maybe_start_io_workers_scheduled_at() -> TimestampTz {
    if !pgaio_workers_enabled() {
        return 0;
    }

    /*
     * If we're in final shutting down state, then we're just waiting for all
     * processes to exit.
     */
    if pmState >= PM_WAIT_IO_WORKERS {
        return 0;
    }

    /* Don't start new workers during an immediate shutdown either. */
    if Shutdown >= ImmediateShutdown {
        return 0;
    }

    /*
     * Don't start new workers if we're in the shutdown phase of a crash
     * restart. But we *do* need to start if we're already starting up again.
     */
    if FatalError && pmState >= PM_STOP_BACKENDS {
        return 0;
    }

    /*
     * Don't start a worker if we're at or above the maximum.  (Excess workers
     * exit when the GUC is lowered, but the count can be temporarily too high
     * until they are reaped.)
     */
    if io_worker_count >= io_max_workers {
        return 0;
    }

    /* If we're under the minimum, start a worker as soon as possible. */
    if io_worker_count < io_min_workers {
        return TIMESTAMP_MINUS_INFINITY; /* start worker ASAP */
    }

    /* Only proceed if a "grow" signal has been received from a worker. */
    if !pgaio_worker_pm_test_grow_signal_sent() {
        return 0;
    }

    /*
     * maybe_start_io_workers() should start a new I/O worker after this time,
     * or as soon as possible if is already in the past.
     */
    io_worker_launch_next_time
}

/*
 * Start I/O workers if required.  Used at startup, to respond to change of
 * the io_min_workers GUC, when asked to start a new one due to submission
 * queue backlog, and after workers terminate in response to errors (by
 * starting "replacement" workers).
 */
/* own symbol in the C object: keep it out of line */
#[inline(never)]
unsafe fn maybe_start_io_workers() {
    pg_func!(maybe_start_io_workers);

    let mut scheduled_at: TimestampTz;

    loop {
        scheduled_at = maybe_start_io_workers_scheduled_at();
        if scheduled_at == 0 {
            break;
        }

        let now: TimestampTz = GetCurrentTimestamp();
        let child: *mut PMChild;
        let mut i: c_int;

        Assert!(pmState < PM_WAIT_IO_WORKERS);

        /* Still waiting for the scheduled time? */
        if scheduled_at > now {
            break;
        }

        /*
         * Compute next launch time relative to the previous value, so that
         * time spent on the postmaster's other duties don't result in an
         * inaccurate launch interval.
         */
        io_worker_launch_next_time = TimestampTzPlusMilliseconds(
            io_worker_launch_next_time,
            io_worker_launch_interval as int64,
        );

        /*
         * If that's already in the past, the interval is either impossibly
         * short or we received no requests for new workers for a period.
         * Compute a new future time relative to now instead.
         */
        if io_worker_launch_next_time <= now {
            io_worker_launch_next_time =
                TimestampTzPlusMilliseconds(now, io_worker_launch_interval as int64);
        }

        /*
         * Check if a grow signal has been received, but the grow request has
         * been canceled since then because work ran out.  We've still
         * advanced the next launch time, to suppress repeat signals from
         * workers until then.
         */
        if io_worker_count >= io_min_workers && !pgaio_worker_pm_test_grow() {
            pgaio_worker_pm_clear_grow_signal_sent();
            break;
        }

        /* find unused entry in io_worker_children array */
        i = 0;
        while i < MAX_IO_WORKERS {
            if (*io_worker_children_at(i)).is_null() {
                break;
            }
            i += 1;
        }
        if i == MAX_IO_WORKERS {
            elog!(ERROR, "could not find a free IO worker slot");
        }

        /* Try to launch one. */
        child = StartChildProcess(B_IO_WORKER);
        if !child.is_null() {
            *io_worker_children_at(i) = child;
            io_worker_count += 1;
        } else {
            /*
             * Fork failure: we'll try again after the launch interval
             * expires, or be called again without delay if we don't yet have
             * io_min_workers.  Don't loop here though, the postmaster has
             * other duties.
             */
            break;
        }
    }

    /*
     * Workers decide when to shut down by themselves, according to the
     * io_max_workers and io_worker_idle_timeout GUCs.
     */
}

/*
 * When a backend asks to be notified about worker state changes, we
 * set a flag in its backend entry.  The background worker machinery needs
 * to know when such backends exit.
 */
/* own symbol in the C object: keep it out of line */
#[inline(never)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PostmasterMarkPIDForWorkerNotify(pid: c_int) -> bool {
    let mut iter: dlist_iter = dlist_iter {
        cur: null_mut(),
        end: null_mut(),
    };
    let mut bp: *mut PMChild;

    dlist_foreach!(iter, &raw mut ActiveChildList, {
        bp = dlist_container!(PMChild, elem, iter.cur);
        if (*bp).pid == pid {
            (*bp).bgworker_notify = true;
            return true;
        }
    });
    false
}

/*
 * Subset implementation of waitpid() for Windows.  We assume pid is -1
 * (that is, check all child processes) and options is WNOHANG (don't wait).
 */
#[cfg(windows)]
#[allow(unused_variables)]
unsafe fn waitpid(mut pid: pid_t, exitstatus: *mut c_int, options: c_int) -> pid_t {
    let childinfo: *mut win32_deadchild_waitinfo;
    let mut exitcode: DWORD = 0;
    let mut dwd: DWORD = 0;
    let mut key: ULONG_PTR = 0;
    let mut ovl: *mut OVERLAPPED = null_mut();

    /* Try to consume one win32_deadchild_waitinfo from the queue. */
    if GetQueuedCompletionStatus(win32ChildQueue, &raw mut dwd, &raw mut key, &raw mut ovl, 0) == 0
    {
        *errno() = EAGAIN;
        return -1;
    }

    childinfo = key as *mut win32_deadchild_waitinfo;
    pid = (*childinfo).procId as pid_t;

    /*
     * Remove handle from wait - required even though it's set to wait only
     * once
     */
    UnregisterWaitEx((*childinfo).waitHandle, null_mut());

    if GetExitCodeProcess((*childinfo).procHandle, &raw mut exitcode) == 0 {
        /*
         * Should never happen. Inform user and set a fixed exitcode.
         */
        write_stderr!("could not read exit code for process\n");
        exitcode = 255;
    }
    *exitstatus = exitcode as c_int;

    /*
     * Close the process handle.  Only after this point can the PID can be
     * recycled by the kernel.
     */
    CloseHandle((*childinfo).procHandle);

    /*
     * Free struct that was allocated before the call to
     * RegisterWaitForSingleObject()
     */
    pfree(childinfo.cast());

    pid
}

/*
 * Note! Code below executes on a thread pool! All operations must
 * be thread safe! Note that elog() and friends must *not* be used.
 */
#[cfg(windows)]
unsafe extern "system" fn pgwin32_deadchild_callback(
    lpParameter: PVOID,
    TimerOrWaitFired: BOOLEAN,
) {
    /* Should never happen, since we use INFINITE as timeout value. */
    if TimerOrWaitFired != 0 {
        return;
    }

    /*
     * Post the win32_deadchild_waitinfo object for waitpid() to deal with. If
     * that fails, we leak the object, but we also leak a whole process and
     * get into an unrecoverable state, so there's not much point in worrying
     * about that.  We'd like to panic, but we can't use that infrastructure
     * from this thread.
     */
    if PostQueuedCompletionStatus(win32ChildQueue, 0, lpParameter as ULONG_PTR, null_mut()) == 0 {
        write_stderr!("could not post child completion status\n");
    }

    /* Queue SIGCHLD signal. */
    pg_queue_signal(SIGCHLD);
}

/*
 * Queue a waiter to signal when this child dies.  The wait will be handled
 * automatically by an operating system thread pool.  The memory and the
 * process handle will be freed by a later call to waitpid().
 */
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgwin32_register_deadchild_callback(procHandle: HANDLE, procId: DWORD) {
    pg_func!(pgwin32_register_deadchild_callback);

    let childinfo: *mut win32_deadchild_waitinfo;

    childinfo = palloc_object::<win32_deadchild_waitinfo>();
    (*childinfo).procHandle = procHandle;
    (*childinfo).procId = procId;

    if RegisterWaitForSingleObject(
        &raw mut (*childinfo).waitHandle,
        procHandle,
        Some(pgwin32_deadchild_callback),
        childinfo.cast(),
        INFINITE,
        WT_EXECUTEONLYONCE | WT_EXECUTEINWAITTHREAD,
    ) == 0
    {
        ereport!(
            FATAL,
            errmsg_internal!(
                "could not register process for wait: error code %lu",
                GetLastError()
            )
        );
    }
}

/*
 * Initialize one and only handle for monitoring postmaster death.
 *
 * Called once in the postmaster, so that child processes can subsequently
 * monitor if their parent is dead.
 */
/* own symbol in the C object: keep it out of line */
#[inline(never)]
unsafe fn InitPostmasterDeathWatchHandle() {
    pg_func!(InitPostmasterDeathWatchHandle);

    #[cfg(not(windows))]
    {
        /*
         * Create a pipe. Postmaster holds the write end of the pipe open
         * (POSTMASTER_FD_OWN), and children hold the read end. Children can pass
         * the read file descriptor to select() to wake up in case postmaster
         * dies, or check for postmaster death with a (read() == 0). Children must
         * close the write end as soon as possible after forking, because EOF
         * won't be signaled in the read end until all processes have closed the
         * write fd. That is taken care of in ClosePostmasterPorts().
         */
        Assert!(MyProcPid == PostmasterPid);
        if pipe((&raw mut postmaster_alive_fds).cast::<c_int>()) < 0 {
            ereport!(
                FATAL,
                errcode_for_file_access(),
                errmsg_internal!("could not create pipe to monitor postmaster death: %m")
            );
        }

        /* Notify fd.c that we've eaten two FDs for the pipe. */
        ReserveExternalFD();
        ReserveExternalFD();

        /*
         * Set O_NONBLOCK to allow testing for the fd's presence with a read()
         * call.
         */
        if fcntl(
            postmaster_alive_fds[POSTMASTER_FD_WATCH as usize],
            F_SETFL,
            O_NONBLOCK,
        ) == -1
        {
            ereport!(
                FATAL,
                errcode_for_socket_access(),
                errmsg_internal!(
                    "could not set postmaster death monitoring pipe to nonblocking mode: %m"
                )
            );
        }
    }
    #[cfg(windows)]
    {
        /*
         * On Windows, we use a process handle for the same purpose.
         */
        if DuplicateHandle(
            GetCurrentProcess(),
            GetCurrentProcess(),
            GetCurrentProcess(),
            &raw mut PostmasterHandle,
            0,
            TRUE,
            DUPLICATE_SAME_ACCESS,
        ) == 0
        {
            ereport!(
                FATAL,
                errmsg_internal!(
                    "could not duplicate postmaster handle: error code %lu",
                    GetLastError()
                )
            );
        }
    }
}
