/*-------------------------------------------------------------------------
 *
 * syslogger.rs
 *
 * The system logger (syslogger) appeared in Postgres 8.0. It catches all
 * stderr output from the postmaster, backends, and other subprocesses
 * by redirecting to a pipe, and writes it to a set of logfiles.
 * It's possible to have size and age limits for the logfile configured
 * in postgresql.conf. If these limits are reached or passed, the
 * current logfile is closed and a new one is created (rotated).
 * The logfiles are stored in a subdirectory (configurable in
 * postgresql.conf), using a user-selectable naming scheme.
 *
 * Author: Andreas Pflug <pgadmin@pse-consulting.de>
 *
 * Copyright (c) 2004-2026, PostgreSQL Global Development Group
 *
 *
 * IDENTIFICATION
 *	  src/backend/postmaster/syslogger.rs
 *
 * Ported from syslogger.c.
 *
 * #ifdef EXEC_BACKEND is a cfg of the same name (src/pg_sys/config_cfgs.rs);
 * #ifdef WIN32 is #[cfg(windows)].  pg_sys has no declarations of the
 * Windows API, so a Windows build fails to compile in the #[cfg(windows)]
 * code until they are added.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{CStr, c_char, c_int, c_long, c_void};
#[cfg(EXEC_BACKEND)]
use core::mem::size_of;
use core::mem::{MaybeUninit, offset_of, size_of_val};
use core::ptr::{null, null_mut, read_volatile, write_volatile};

use pg_sys::libc::{
    ENOENT, INT_MAX, errno, fflush, memcpy, memmove, stderr, stdout, strcmp, strlen,
};
use pg_sys::*;

pg_check_decl!(SysLogger_Start(_));
pg_check_decl!(write_syslogger_file(_, _, _));
pg_check_decl!(SysLoggerMain(_, _));
pg_check_decl!(CheckLogrotateSignal());
pg_check_decl!(RemoveLogrotateSignalFiles());

/*
 * We read() into a temp buffer twice as big as a chunk, so that any fragment
 * left after processing can be moved down to the front and we'll still have
 * room to read a full chunk.
 */
/* #define READ_BUF_SIZE (2 * PIPE_CHUNK_SIZE) */
const READ_BUF_SIZE: c_int = 2 * PIPE_CHUNK_SIZE;

/* Log rotation signal file path, relative to $PGDATA */
/* #define LOGROTATE_SIGNAL_FILE	"logrotate" */
const LOGROTATE_SIGNAL_FILE: &CStr = c"logrotate";

/*
 * GUC parameters.  Logging_collector cannot be changed after postmaster
 * start, but the rest can change at SIGHUP.
 */
#[unsafe(no_mangle)]
pub static mut Logging_collector: bool = false;
#[unsafe(no_mangle)]
pub static mut Log_RotationAge: c_int = HOURS_PER_DAY * MINS_PER_HOUR;
#[unsafe(no_mangle)]
pub static mut Log_RotationSize: c_int = 10 * 1024;
#[unsafe(no_mangle)]
pub static mut Log_directory: *mut c_char = null_mut();
#[unsafe(no_mangle)]
pub static mut Log_filename: *mut c_char = null_mut();
#[unsafe(no_mangle)]
pub static mut Log_truncate_on_rotation: bool = false;
#[unsafe(no_mangle)]
pub static mut Log_file_mode: c_int = S_IRUSR | S_IWUSR;

/*
 * Indicates to be running in the syslogger process, and that the logging
 * file descriptor(s) have been set up.
 */
#[unsafe(no_mangle)]
pub static mut syslogger_setup_done: bool = false;

/*
 * Private state
 */
/* uninitialized in the C: a static, so zero */
static mut next_rotation_time: pg_time_t = 0;
static mut pipe_eof_seen: bool = false;
static mut rotation_disabled: bool = false;
static mut syslogFile: *mut FILE = null_mut();
static mut csvlogFile: *mut FILE = null_mut();
static mut jsonlogFile: *mut FILE = null_mut();
/*
 * NON_EXEC_STATIC pg_time_t first_syslogger_file_time = 0;
 *
 * c.h: NON_EXEC_STATIC is empty under EXEC_BACKEND (the variable is global,
 * and postmaster/syslogger.h declares it), and "static" otherwise.
 */
#[cfg_attr(EXEC_BACKEND, unsafe(no_mangle))]
static mut first_syslogger_file_time: pg_time_t = 0;
static mut last_sys_file_name: *mut c_char = null_mut();
static mut last_csv_file_name: *mut c_char = null_mut();
static mut last_json_file_name: *mut c_char = null_mut();

/*
 * Buffers for saving partial messages from different backends.
 *
 * Keep NBUFFER_LISTS lists of these, with the entry for a given source pid
 * being in the list numbered (pid % NBUFFER_LISTS), so as to cut down on
 * the number of entries we have to examine for any one incoming message.
 * There must never be more than one entry for the same source pid.
 *
 * An inactive buffer is not removed from its list, just held for re-use.
 * An inactive buffer has pid == 0 and undefined contents of data.
 */
#[repr(C)]
struct save_buffer {
    pid: int32,           /* PID of source process */
    data: StringInfoData, /* accumulated data, as a StringInfo */
}

/* #define NBUFFER_LISTS 256 */
const NBUFFER_LISTS: c_int = 256;
/* uninitialized in the C: a static, so NULL pointers */
static mut buffer_lists: [*mut List; NBUFFER_LISTS as usize] = [null_mut(); NBUFFER_LISTS as usize];

/* These must be exported for EXEC_BACKEND case ... annoying */
#[cfg(not(windows))]
#[unsafe(no_mangle)]
pub static mut syslogPipe: [c_int; 2] = [-1, -1];
#[cfg(windows)]
#[unsafe(no_mangle)]
pub static mut syslogPipe: [HANDLE; 2] = [0 as HANDLE, 0 as HANDLE];

#[cfg(windows)]
static mut threadHandle: HANDLE = 0 as HANDLE;
#[cfg(windows)]
static mut sysloggerSection: CRITICAL_SECTION = unsafe { MaybeUninit::zeroed().assume_init() };

/* the exported variables have the types postmaster/syslogger.h declares */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut bool; 2] = [
            &raw mut pg_sys::Logging_collector,
            &raw mut Logging_collector,
        ];
        let _: [*mut c_int; 2] = [&raw mut pg_sys::Log_RotationAge, &raw mut Log_RotationAge];
        let _: [*mut c_int; 2] = [&raw mut pg_sys::Log_RotationSize, &raw mut Log_RotationSize];
        let _: [*mut *mut c_char; 2] = [&raw mut pg_sys::Log_directory, &raw mut Log_directory];
        let _: [*mut *mut c_char; 2] = [&raw mut pg_sys::Log_filename, &raw mut Log_filename];
        let _: [*mut bool; 2] = [
            &raw mut pg_sys::Log_truncate_on_rotation,
            &raw mut Log_truncate_on_rotation,
        ];
        let _: [*mut c_int; 2] = [&raw mut pg_sys::Log_file_mode, &raw mut Log_file_mode];
        let _: [*mut bool; 2] = [
            &raw mut pg_sys::syslogger_setup_done,
            &raw mut syslogger_setup_done,
        ];
        let _ = [&raw mut pg_sys::syslogPipe, &raw mut syslogPipe];
        #[cfg(EXEC_BACKEND)]
        let _: [*mut pg_time_t; 2] = [
            &raw mut pg_sys::first_syslogger_file_time,
            &raw mut first_syslogger_file_time,
        ];
    }
};

/*
 * Flags set by interrupt handlers for later service in the main loop.
 */
/* volatile: every access is read_volatile() or write_volatile() */
static mut rotation_requested: sig_atomic_t = false as sig_atomic_t;

#[cfg_attr(not(EXEC_BACKEND), allow(dead_code))]
#[repr(C)]
struct SysloggerStartupData {
    syslogFile: c_int,
    csvlogFile: c_int,
    jsonlogFile: c_int,
}

/*
 * Main entry point for syslogger process
 * argc/argv parameters are valid only in EXEC_BACKEND case.
 *
 * pg_noreturn in the header; the bindings declare it returning void, so the
 * definition does too, and never returns.
 */
#[unsafe(no_mangle)]
#[cfg_attr(not(EXEC_BACKEND), allow(unused_variables))]
pub unsafe extern "C" fn SysLoggerMain(startup_data: *const c_void, startup_data_len: usize) {
    pg_func!(SysLoggerMain);

    /* uninitialized in the C */
    #[cfg(not(windows))]
    let mut logbuffer: [c_char; READ_BUF_SIZE as usize] = [0; READ_BUF_SIZE as usize];
    #[cfg(not(windows))]
    let mut bytes_in_logbuffer: c_int = 0;
    let mut currentLogDir: *mut c_char;
    let mut currentLogFilename: *mut c_char;
    let mut currentLogRotationAge: c_int;
    let mut now: pg_time_t;
    let wes: *mut WaitEventSet;

    /*
     * In !EXEC_BACKEND, syslogger is immediately ready to take over: the
     * output files were already opened by postmaster before forking.  For the
     * other case we must wait until the file descriptors have been restored,
     * below.
     */
    #[cfg(not(EXEC_BACKEND))]
    {
        syslogger_setup_done = true;
    }

    /*
     * Re-open the error output files that were opened by SysLogger_Start().
     *
     * We expect this will always succeed, which is too optimistic, but if it
     * fails there's not a lot we can do to report the problem anyway.  As
     * coded, we'll just crash on a null pointer dereference after failure...
     */
    #[cfg(EXEC_BACKEND)]
    {
        let slsdata: *const SysloggerStartupData = startup_data as *const SysloggerStartupData;

        Assert!(startup_data_len == size_of::<SysloggerStartupData>());
        syslogFile = syslogger_fdopen((*slsdata).syslogFile);
        csvlogFile = syslogger_fdopen((*slsdata).csvlogFile);
        jsonlogFile = syslogger_fdopen((*slsdata).jsonlogFile);

        syslogger_setup_done = true;
    }
    #[cfg(not(EXEC_BACKEND))]
    Assert!(startup_data_len == 0);

    /*
     * Now that we're done reading the startup data, release postmaster's
     * working memory context.
     */
    if !PostmasterContext.is_null() {
        MemoryContextDelete(PostmasterContext);
        PostmasterContext = null_mut();
    }

    now = MyStartTime;

    init_ps_display(null());

    /*
     * If we restarted, our stderr is already redirected into our own input
     * pipe.  This is of course pretty useless, not to mention that it
     * interferes with detecting pipe EOF.  Point stderr to /dev/null. This
     * assumes that all interesting messages generated in the syslogger will
     * come through elog.c and will be sent to write_syslogger_file.
     */
    if redirection_done {
        let fd: c_int = open(DEVNULL.as_ptr(), O_WRONLY, 0 as c_int);

        /*
         * The closes might look redundant, but they are not: we want to be
         * darn sure the pipe gets closed even if the open failed.  We can
         * survive running with stderr pointing nowhere, but we can't afford
         * to have extra pipe input descriptors hanging around.
         *
         * As we're just trying to reset these to go to DEVNULL, there's not
         * much point in checking for failure from the close/dup2 calls here,
         * if they fail then presumably the file descriptors are closed and
         * any writes will go into the bitbucket anyway.
         */
        close(STDOUT_FILENO);
        close(STDERR_FILENO);
        if fd != -1 {
            let _ = dup2(fd, STDOUT_FILENO);
            let _ = dup2(fd, STDERR_FILENO);
            close(fd);
        }
    }
    /*
     * Syslogger's own stderr can't be the syslogPipe, so set it back to text
     * mode if we didn't just close it. (It was set to binary in
     * SubPostmasterMain).
     */
    /*
     * #ifdef WIN32: the "else" of the test above.  redirection_done is not
     * changed in between, so testing it again is the same test.
     */
    #[cfg(windows)]
    if !redirection_done {
        _setmode(STDERR_FILENO, _O_TEXT);
    }

    /*
     * Also close our copy of the write end of the pipe.  This is needed to
     * ensure we can detect pipe EOF correctly.  (But note that in the restart
     * case, the postmaster already did this.)
     */
    #[cfg(not(windows))]
    {
        if syslogPipe[1] >= 0 {
            close(syslogPipe[1]);
        }
        syslogPipe[1] = -1;
    }
    #[cfg(windows)]
    {
        if syslogPipe[1] != 0 as HANDLE {
            CloseHandle(syslogPipe[1]);
        }
        syslogPipe[1] = 0 as HANDLE;
    }

    /*
     * Properly accept or ignore signals the postmaster might send us
     *
     * Note: we ignore all termination signals, and instead exit only when all
     * upstream processes are gone, to ensure we don't miss any dying gasps of
     * broken backends...
     */

    pqsignal(SIGHUP, Some(SignalHandlerForConfigReload)); /* set flag to read config file */
    pqsignal(SIGINT, PG_SIG_IGN());
    pqsignal(SIGTERM, PG_SIG_IGN());
    pqsignal(SIGQUIT, PG_SIG_IGN());
    pqsignal(SIGALRM, PG_SIG_IGN());
    pqsignal(SIGPIPE, PG_SIG_IGN());
    pqsignal(SIGUSR1, Some(sigUsr1Handler)); /* request log rotation */
    pqsignal(SIGUSR2, PG_SIG_IGN());

    /*
     * Reset some signals that are accepted by postmaster but not here
     */
    pqsignal(SIGCHLD, PG_SIG_DFL());

    sigprocmask(SIG_SETMASK, &raw const UnBlockSig, null_mut());

    #[cfg(windows)]
    {
        /* Fire up separate data transfer thread */
        InitializeCriticalSection(&raw mut sysloggerSection);
        EnterCriticalSection(&raw mut sysloggerSection);

        threadHandle =
            _beginthreadex(null_mut(), 0, Some(pipeThread), null_mut(), 0, null_mut()) as HANDLE;
        if threadHandle == 0 as HANDLE {
            elog!(FATAL, "could not create syslogger data transfer thread: %m");
        }
    }
    /* WIN32 */

    /*
     * Remember active logfiles' name(s).  We recompute 'em from the reference
     * time because passing down just the pg_time_t is a lot cheaper than
     * passing a whole file path in the EXEC_BACKEND case.
     */
    last_sys_file_name = logfile_getname(first_syslogger_file_time, null());
    if !csvlogFile.is_null() {
        last_csv_file_name = logfile_getname(first_syslogger_file_time, c".csv".as_ptr());
    }
    if !jsonlogFile.is_null() {
        last_json_file_name = logfile_getname(first_syslogger_file_time, c".json".as_ptr());
    }

    /* remember active logfile parameters */
    currentLogDir = pstrdup(Log_directory);
    currentLogFilename = pstrdup(Log_filename);
    currentLogRotationAge = Log_RotationAge;
    /* set next planned rotation time */
    set_next_rotation_time();
    update_metainfo_datafile();

    /*
     * Reset whereToSendOutput, as the postmaster will do (but hasn't yet, at
     * the point where we forked).  This prevents duplicate output of messages
     * from syslogger itself.
     */
    whereToSendOutput = DestNone;

    /*
     * Set up a reusable WaitEventSet object we'll use to wait for our latch,
     * and (except on Windows) our socket.
     *
     * Unlike all other postmaster child processes, we'll ignore postmaster
     * death because we want to collect final log output from all backends and
     * then exit last.  We'll do that by running until we see EOF on the
     * syslog pipe, which implies that all other backends have exited
     * (including the postmaster).
     */
    wes = CreateWaitEventSet(null_mut(), 2);
    AddWaitEventToSet(
        wes,
        WL_LATCH_SET as uint32,
        PGINVALID_SOCKET,
        MyLatch,
        null_mut(),
    );
    #[cfg(not(windows))]
    AddWaitEventToSet(
        wes,
        WL_SOCKET_READABLE as uint32,
        syslogPipe[0],
        null_mut(),
        null_mut(),
    );

    /* main worker loop */
    loop {
        let mut time_based_rotation: bool = false;
        let mut size_rotation_for: c_int = 0;
        let cur_timeout: c_long;
        /* filled in by WaitEventSetWait() */
        let mut event = MaybeUninit::<WaitEvent>::uninit();

        #[cfg(not(windows))]
        let rc: c_int;

        /* Clear any already-pending wakeups */
        ResetLatch(MyLatch);

        /*
         * Process any requests or signals received recently.
         */
        if read_volatile(&raw const ConfigReloadPending) != 0 {
            write_volatile(&raw mut ConfigReloadPending, false as sig_atomic_t);
            ProcessConfigFile(PGC_SIGHUP);

            /*
             * Check if the log directory or filename pattern changed in
             * postgresql.conf. If so, force rotation to make sure we're
             * writing the logfiles in the right place.
             */
            if strcmp(Log_directory, currentLogDir) != 0 {
                pfree(currentLogDir as *mut c_void);
                currentLogDir = pstrdup(Log_directory);
                write_volatile(&raw mut rotation_requested, true as sig_atomic_t);

                /*
                 * Also, create new directory if not present; ignore errors
                 */
                let _ = MakePGDirectory(Log_directory);
            }
            if strcmp(Log_filename, currentLogFilename) != 0 {
                pfree(currentLogFilename as *mut c_void);
                currentLogFilename = pstrdup(Log_filename);
                write_volatile(&raw mut rotation_requested, true as sig_atomic_t);
            }

            /*
             * Force a rotation if CSVLOG output was just turned on or off and
             * we need to open or close csvlogFile accordingly.
             */
            if ((Log_destination & LOG_DESTINATION_CSVLOG) != 0) != (!csvlogFile.is_null()) {
                write_volatile(&raw mut rotation_requested, true as sig_atomic_t);
            }

            /*
             * Force a rotation if JSONLOG output was just turned on or off
             * and we need to open or close jsonlogFile accordingly.
             */
            if ((Log_destination & LOG_DESTINATION_JSONLOG) != 0) != (!jsonlogFile.is_null()) {
                write_volatile(&raw mut rotation_requested, true as sig_atomic_t);
            }

            /*
             * If rotation time parameter changed, reset next rotation time,
             * but don't immediately force a rotation.
             */
            if currentLogRotationAge != Log_RotationAge {
                currentLogRotationAge = Log_RotationAge;
                set_next_rotation_time();
            }

            /*
             * If we had a rotation-disabling failure, re-enable rotation
             * attempts after SIGHUP, and force one immediately.
             */
            if rotation_disabled {
                rotation_disabled = false;
                write_volatile(&raw mut rotation_requested, true as sig_atomic_t);
            }

            /*
             * Force rewriting last log filename when reloading configuration.
             * Even if rotation_requested is false, log_destination may have
             * been changed and we don't want to wait the next file rotation.
             */
            update_metainfo_datafile();
        }

        if Log_RotationAge > 0 && !rotation_disabled {
            /* Do a logfile rotation if it's time */
            now = time(null_mut()) as pg_time_t;
            if now >= next_rotation_time {
                /* rotation_requested = time_based_rotation = true; */
                time_based_rotation = true;
                write_volatile(
                    &raw mut rotation_requested,
                    time_based_rotation as sig_atomic_t,
                );
            }
        }

        if read_volatile(&raw const rotation_requested) == 0
            && Log_RotationSize > 0
            && !rotation_disabled
        {
            /*
             * Log_RotationSize * (pgoff_t) 1024 below: an int times 1024 in
             * 64 bits, bounded by construction (|int| * 1024 < 2^41).
             */
            /* Do a rotation if file is too big */
            if ftello(syslogFile) >= Log_RotationSize as pgoff_t * 1024 {
                write_volatile(&raw mut rotation_requested, true as sig_atomic_t);
                size_rotation_for |= LOG_DESTINATION_STDERR;
            }
            if !csvlogFile.is_null() && ftello(csvlogFile) >= Log_RotationSize as pgoff_t * 1024 {
                write_volatile(&raw mut rotation_requested, true as sig_atomic_t);
                size_rotation_for |= LOG_DESTINATION_CSVLOG;
            }
            if !jsonlogFile.is_null() && ftello(jsonlogFile) >= Log_RotationSize as pgoff_t * 1024 {
                write_volatile(&raw mut rotation_requested, true as sig_atomic_t);
                size_rotation_for |= LOG_DESTINATION_JSONLOG;
            }
        }

        if read_volatile(&raw const rotation_requested) != 0 {
            /*
             * Force rotation when both values are zero. It means the request
             * was sent by pg_rotate_logfile() or "pg_ctl logrotate".
             */
            if !time_based_rotation && size_rotation_for == 0 {
                size_rotation_for =
                    LOG_DESTINATION_STDERR | LOG_DESTINATION_CSVLOG | LOG_DESTINATION_JSONLOG;
            }
            logfile_rotate(time_based_rotation, size_rotation_for);
        }

        /*
         * Calculate time till next time-based rotation, so that we don't
         * sleep longer than that.  We assume the value of "now" obtained
         * above is still close enough.  Note we can't make this calculation
         * until after calling logfile_rotate(), since it will advance
         * next_rotation_time.
         *
         * Also note that we need to beware of overflow in calculation of the
         * timeout: with large settings of Log_RotationAge, next_rotation_time
         * could be more than INT_MAX msec in the future.  In that case we'll
         * wait no more than INT_MAX msec, and try again.
         */
        if Log_RotationAge > 0 && !rotation_disabled {
            let mut delay: pg_time_t;

            delay = next_rotation_time.wrapping_sub(now);
            if delay > 0 {
                if delay > (INT_MAX / 1000) as pg_time_t {
                    delay = (INT_MAX / 1000) as pg_time_t;
                }
                /* delay * 1000L: at most INT_MAX / 1000 * 1000, by the test above */
                cur_timeout = (delay * 1000) as c_long; /* msec */
            } else {
                cur_timeout = 0;
            }
        } else {
            cur_timeout = -1;
        }

        /*
         * Sleep until there's something to do
         */
        #[cfg(not(windows))]
        {
            rc = WaitEventSetWait(
                wes,
                cur_timeout,
                event.as_mut_ptr(),
                1,
                WAIT_EVENT_SYSLOGGER_MAIN,
            );

            if rc == 1 && (*event.as_ptr()).events == WL_SOCKET_READABLE as uint32 {
                let bytesRead: c_int;

                /*
                 * logbuffer + bytes_in_logbuffer, and sizeof(logbuffer) -
                 * bytes_in_logbuffer in size_t: bytes_in_logbuffer is from 0
                 * to sizeof(logbuffer), as process_pipe_input() leaves it.
                 */
                bytesRead = read(
                    syslogPipe[0],
                    logbuffer
                        .as_mut_ptr()
                        .offset(bytes_in_logbuffer as isize)
                        .cast::<c_void>(),
                    size_of_val(&logbuffer).wrapping_sub(bytes_in_logbuffer as usize),
                ) as c_int;
                if bytesRead < 0 {
                    if *errno() != EINTR {
                        ereport!(
                            LOG,
                            errcode_for_socket_access(),
                            errmsg!("could not read from logger pipe: %m")
                        );
                    }
                } else if bytesRead > 0 {
                    /* at most sizeof(logbuffer), by the read's length */
                    bytes_in_logbuffer += bytesRead;
                    process_pipe_input(logbuffer.as_mut_ptr(), &raw mut bytes_in_logbuffer);
                    continue;
                } else {
                    /*
                     * Zero bytes read when select() is saying read-ready means
                     * EOF on the pipe: that is, there are no longer any processes
                     * with the pipe write end open.  Therefore, the postmaster
                     * and all backends are shut down, and we are done.
                     */
                    pipe_eof_seen = true;

                    /* if there's any data left then force it out now */
                    flush_pipe_input(logbuffer.as_mut_ptr(), &raw mut bytes_in_logbuffer);
                }
            }
        }
        #[cfg(windows)]
        {
            /* WIN32 */

            /*
             * On Windows we leave it to a separate thread to transfer data and
             * detect pipe EOF.  The main thread just wakes up to handle SIGHUP
             * and rotation conditions.
             *
             * Server code isn't generally thread-safe, so we ensure that only one
             * of the threads is active at a time by entering the critical section
             * whenever we're not sleeping.
             */
            LeaveCriticalSection(&raw mut sysloggerSection);

            let _ = WaitEventSetWait(
                wes,
                cur_timeout,
                event.as_mut_ptr(),
                1,
                WAIT_EVENT_SYSLOGGER_MAIN,
            );

            EnterCriticalSection(&raw mut sysloggerSection);
        }
        /* WIN32 */

        if pipe_eof_seen {
            /*
             * seeing this message on the real stderr is annoying - so we make
             * it DEBUG1 to suppress in normal use.
             */
            ereport!(DEBUG1, errmsg_internal!("logger shutting down"));

            /*
             * Normal exit from the syslogger is here.  Note that we
             * deliberately do not close syslogFile before exiting; this is to
             * allow for the possibility of elog messages being generated
             * inside proc_exit.  Regular exit() will take care of flushing
             * and closing stdio channels.
             */
            proc_exit(0);
        }
    }
}

/*
 * Postmaster subroutine to start a syslogger subprocess.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SysLogger_Start(child_slot: c_int) -> c_int {
    pg_func!(SysLogger_Start);

    let sysloggerPid: pid_t;
    let mut filename: *mut c_char;
    /* uninitialized in the C */
    #[cfg(EXEC_BACKEND)]
    let mut startup_data: SysloggerStartupData = SysloggerStartupData {
        syslogFile: 0,
        csvlogFile: 0,
        jsonlogFile: 0,
    };

    Assert!(Logging_collector);

    /*
     * If first time through, create the pipe which will receive stderr
     * output.
     *
     * If the syslogger crashes and needs to be restarted, we continue to use
     * the same pipe (indeed must do so, since extant backends will be writing
     * into that pipe).
     *
     * This means the postmaster must continue to hold the read end of the
     * pipe open, so we can pass it down to the reincarnated syslogger. This
     * is a bit klugy but we have little choice.
     *
     * Also note that we don't bother counting the pipe FDs by calling
     * Reserve/ReleaseExternalFD.  There's no real need to account for them
     * accurately in the postmaster or syslogger process, and both ends of the
     * pipe will wind up closed in all other postmaster children.
     */
    #[cfg(not(windows))]
    if syslogPipe[0] < 0 {
        if pipe((&raw mut syslogPipe).cast::<c_int>()) < 0 {
            ereport!(
                FATAL,
                errcode_for_socket_access(),
                errmsg!("could not create pipe for syslog: %m")
            );
        }
    }
    #[cfg(windows)]
    if syslogPipe[0] == 0 as HANDLE {
        /* uninitialized in the C */
        let mut sa: SECURITY_ATTRIBUTES = core::mem::zeroed();

        pg_sys::libc::memset(
            (&raw mut sa).cast::<c_void>(),
            0,
            core::mem::size_of::<SECURITY_ATTRIBUTES>(),
        );
        sa.nLength = core::mem::size_of::<SECURITY_ATTRIBUTES>() as _;
        sa.bInheritHandle = TRUE;

        if CreatePipe(
            (&raw mut syslogPipe).cast::<HANDLE>(),
            (&raw mut syslogPipe).cast::<HANDLE>().add(1),
            &raw mut sa,
            32768,
        ) == 0
        {
            ereport!(
                FATAL,
                errcode_for_file_access(),
                errmsg!("could not create pipe for syslog: %m")
            );
        }
    }

    /*
     * Create log directory if not present; ignore errors
     */
    let _ = MakePGDirectory(Log_directory);

    /*
     * The initial logfile is created right in the postmaster, to verify that
     * the Log_directory is writable.  We save the reference time so that the
     * syslogger child process can recompute this file name.
     *
     * It might look a bit strange to re-do this during a syslogger restart,
     * but we must do so since the postmaster closed syslogFile after the
     * previous fork (and remembering that old file wouldn't be right anyway).
     * Note we always append here, we won't overwrite any existing file.  This
     * is consistent with the normal rules, because by definition this is not
     * a time-based rotation.
     */
    first_syslogger_file_time = time(null_mut()) as pg_time_t;

    filename = logfile_getname(first_syslogger_file_time, null());

    syslogFile = logfile_open(filename, c"a".as_ptr(), false);

    pfree(filename as *mut c_void);

    /*
     * Likewise for the initial CSV log file, if that's enabled.  (Note that
     * we open syslogFile even when only CSV output is nominally enabled,
     * since some code paths will write to syslogFile anyway.)
     */
    if (Log_destination & LOG_DESTINATION_CSVLOG) != 0 {
        filename = logfile_getname(first_syslogger_file_time, c".csv".as_ptr());

        csvlogFile = logfile_open(filename, c"a".as_ptr(), false);

        pfree(filename as *mut c_void);
    }

    /*
     * Likewise for the initial JSON log file, if that's enabled.  (Note that
     * we open syslogFile even when only JSON output is nominally enabled,
     * since some code paths will write to syslogFile anyway.)
     */
    if (Log_destination & LOG_DESTINATION_JSONLOG) != 0 {
        filename = logfile_getname(first_syslogger_file_time, c".json".as_ptr());

        jsonlogFile = logfile_open(filename, c"a".as_ptr(), false);

        pfree(filename as *mut c_void);
    }

    #[cfg(EXEC_BACKEND)]
    {
        startup_data.syslogFile = syslogger_fdget(syslogFile);
        startup_data.csvlogFile = syslogger_fdget(csvlogFile);
        startup_data.jsonlogFile = syslogger_fdget(jsonlogFile);
        sysloggerPid = postmaster_child_launch(
            B_LOGGER,
            child_slot,
            (&raw mut startup_data).cast::<c_void>(),
            size_of::<SysloggerStartupData>(),
            null(),
        );
    }
    #[cfg(not(EXEC_BACKEND))]
    {
        sysloggerPid = postmaster_child_launch(B_LOGGER, child_slot, null_mut(), 0, null());
    }
    /* EXEC_BACKEND */

    if sysloggerPid == -1 {
        ereport!(LOG, errmsg!("could not fork system logger: %m"));
        return 0;
    }

    /* success, in postmaster */

    /* now we redirect stderr, if not done already */
    if !redirection_done {
        #[cfg(windows)]
        let fd: c_int;

        /*
         * Leave a breadcrumb trail when redirecting, in case the user forgets
         * that redirection is active and looks only at the original stderr
         * target file.
         */
        ereport!(
            LOG,
            errmsg!("redirecting log output to logging collector process"),
            errhint!(
                "Future log output will appear in directory \"%s\".",
                Log_directory
            )
        );

        #[cfg(not(windows))]
        {
            fflush(stdout);
            if dup2(syslogPipe[1], STDOUT_FILENO) < 0 {
                ereport!(
                    FATAL,
                    errcode_for_file_access(),
                    errmsg!("could not redirect stdout: %m")
                );
            }
            fflush(stderr);
            if dup2(syslogPipe[1], STDERR_FILENO) < 0 {
                ereport!(
                    FATAL,
                    errcode_for_file_access(),
                    errmsg!("could not redirect stderr: %m")
                );
            }
            /* Now we are done with the write end of the pipe. */
            close(syslogPipe[1]);
            syslogPipe[1] = -1;
        }
        #[cfg(windows)]
        {
            /*
             * open the pipe in binary mode and make sure stderr is binary after
             * it's been dup'ed into, to avoid disturbing the pipe chunking
             * protocol.
             */
            fflush(stderr);
            fd = _open_osfhandle(syslogPipe[1] as intptr_t, _O_APPEND | _O_BINARY);
            if dup2(fd, STDERR_FILENO) < 0 {
                ereport!(
                    FATAL,
                    errcode_for_file_access(),
                    errmsg!("could not redirect stderr: %m")
                );
            }
            close(fd);
            _setmode(STDERR_FILENO, _O_BINARY);

            /*
             * Now we are done with the write end of the pipe.  CloseHandle() must
             * not be called because the preceding close() closes the underlying
             * handle.
             */
            syslogPipe[1] = 0 as HANDLE;
        }
        redirection_done = true;
    }

    /* postmaster will never write the file(s); close 'em */
    fclose(syslogFile);
    syslogFile = null_mut();
    if !csvlogFile.is_null() {
        fclose(csvlogFile);
        csvlogFile = null_mut();
    }
    if !jsonlogFile.is_null() {
        fclose(jsonlogFile);
        jsonlogFile = null_mut();
    }
    return sysloggerPid as c_int;
}

/*
 * syslogger_fdget() -
 *
 * Utility wrapper to grab the file descriptor of an opened error output
 * file.  Used when building the command to fork the logging collector.
 */
#[cfg(EXEC_BACKEND)]
unsafe fn syslogger_fdget(file: *mut FILE) -> c_int {
    #[cfg(not(windows))]
    {
        if !file.is_null() {
            return fileno(file);
        } else {
            return -1;
        }
    }
    #[cfg(windows)]
    {
        if !file.is_null() {
            return _get_osfhandle(_fileno(file)) as c_int;
        } else {
            return 0;
        }
    }
    /* WIN32 */
}

/*
 * syslogger_fdopen() -
 *
 * Utility wrapper to re-open an error output file, using the given file
 * descriptor.  Used when parsing arguments in a forked logging collector.
 */
#[cfg(EXEC_BACKEND)]
/* fd is reassigned only on Windows */
#[cfg_attr(not(windows), allow(unused_mut))]
unsafe fn syslogger_fdopen(mut fd: c_int) -> *mut FILE {
    let mut file: *mut FILE = null_mut();

    #[cfg(not(windows))]
    if fd != -1 {
        file = fdopen(fd, c"a".as_ptr());
        setvbuf(file, null_mut(), PG_IOLBF, 0);
    }
    #[cfg(windows)]
    {
        /* WIN32 */
        if fd != 0 {
            fd = _open_osfhandle(fd as intptr_t, _O_APPEND | _O_TEXT);
            if fd > 0 {
                file = fdopen(fd, c"a".as_ptr());
                setvbuf(file, null_mut(), PG_IOLBF, 0);
            }
        }
    }
    /* WIN32 */

    return file;
}
/* EXEC_BACKEND */

/* --------------------------------
 *		pipe protocol handling
 * --------------------------------
 */

/*
 * Process data received through the syslogger pipe.
 *
 * This routine interprets the log pipe protocol which sends log messages as
 * (hopefully atomic) chunks - such chunks are detected and reassembled here.
 *
 * The protocol has a header that starts with two nul bytes, then has a 16 bit
 * length, the pid of the sending process, and a flag to indicate if it is
 * the last chunk in a message. Incomplete chunks are saved until we read some
 * more, and non-final chunks are accumulated until we get the final chunk.
 *
 * All of this is to avoid 2 problems:
 * . partial messages being written to logfiles (messes rotation), and
 * . messages from different backends being interleaved (messages garbled).
 *
 * Any non-protocol messages are written out directly. These should only come
 * from non-PostgreSQL sources, however (e.g. third party libraries writing to
 * stderr).
 *
 * logbuffer is the data input buffer, and *bytes_in_logbuffer is the number
 * of bytes present.  On exit, any not-yet-eaten data is left-justified in
 * logbuffer, and *bytes_in_logbuffer is updated.
 */
unsafe fn process_pipe_input(logbuffer: *mut c_char, bytes_in_logbuffer: *mut c_int) {
    let mut cursor: *mut c_char = logbuffer;
    let mut count: c_int = *bytes_in_logbuffer;
    let mut dest: c_int = LOG_DESTINATION_STDERR;

    /* While we have enough for a header, process data... */
    while count >= (offset_of!(PipeProtoHeader, data) + 1) as c_int {
        /* filled in by the memcpy() below, up to the data member */
        let mut p = MaybeUninit::<PipeProtoHeader>::uninit();
        let mut chunklen: c_int;
        let dest_flags: uint8;

        /* Do we have a valid header? */
        memcpy(
            p.as_mut_ptr().cast::<c_void>(),
            cursor as *const c_void,
            offset_of!(PipeProtoHeader, data),
        );
        let p: *const PipeProtoHeader = p.as_ptr();
        /* the int result of & stored in a uint8 */
        dest_flags = ((*p).flags as c_int
            & (PIPE_PROTO_DEST_STDERR | PIPE_PROTO_DEST_CSVLOG | PIPE_PROTO_DEST_JSONLOG))
            as uint8;
        if (*p).nuls[0] == b'\0' as c_char
            && (*p).nuls[1] == b'\0' as c_char
            && (*p).len as c_int > 0
            && (*p).len as c_int <= PIPE_MAX_PAYLOAD
            && (*p).pid != 0
            /* a uint8 index into a table of 256 */
            && pg_number_of_ones[dest_flags as usize] == 1
        {
            let mut buffer_list: *mut List;
            let mut cell: *mut ListCell;
            let mut existing_slot: *mut save_buffer = null_mut();
            let mut free_slot: *mut save_buffer = null_mut();
            let str: StringInfo;

            /*
             * PIPE_HEADER_SIZE + p.len in size_t, stored in an int: at most
             * PIPE_CHUNK_SIZE, by the test of p.len above.
             */
            chunklen = (PIPE_HEADER_SIZE + (*p).len as usize) as c_int;

            /* Fall out of loop if we don't have the whole chunk yet */
            if count < chunklen {
                break;
            }

            if ((*p).flags as c_int & PIPE_PROTO_DEST_STDERR) != 0 {
                dest = LOG_DESTINATION_STDERR;
            } else if ((*p).flags as c_int & PIPE_PROTO_DEST_CSVLOG) != 0 {
                dest = LOG_DESTINATION_CSVLOG;
            } else if ((*p).flags as c_int & PIPE_PROTO_DEST_JSONLOG) != 0 {
                dest = LOG_DESTINATION_JSONLOG;
            } else {
                /* this should never happen as of the header validation */
                Assert!(false);
            }

            /* Locate any existing buffer for this source pid */
            buffer_list = *buffer_list_slot((*p).pid);
            foreach!(cell, buffer_list, {
                let buf: *mut save_buffer = *lfirst(cell) as *mut save_buffer;

                if (*buf).pid == (*p).pid {
                    existing_slot = buf;
                    break;
                }
                if (*buf).pid == 0 && free_slot.is_null() {
                    free_slot = buf;
                }
            });

            if ((*p).flags as c_int & PIPE_PROTO_IS_LAST) == 0 {
                /*
                 * Save a complete non-final chunk in a per-pid buffer
                 */
                if !existing_slot.is_null() {
                    /* Add chunk to data from preceding chunks */
                    str = &raw mut (*existing_slot).data;
                    appendBinaryStringInfo(
                        str,
                        cursor.add(PIPE_HEADER_SIZE) as *const c_void,
                        (*p).len as c_int,
                    );
                } else {
                    /* First chunk of message, save in a new buffer */
                    if free_slot.is_null() {
                        /*
                         * Need a free slot, but there isn't one in the list,
                         * so create a new one and extend the list with it.
                         */
                        free_slot = palloc_object::<save_buffer>();
                        buffer_list = lappend(buffer_list, free_slot as *mut c_void);
                        *buffer_list_slot((*p).pid) = buffer_list;
                    }
                    (*free_slot).pid = (*p).pid;
                    str = &raw mut (*free_slot).data;
                    initStringInfo(str);
                    appendBinaryStringInfo(
                        str,
                        cursor.add(PIPE_HEADER_SIZE) as *const c_void,
                        (*p).len as c_int,
                    );
                }
            } else {
                /*
                 * Final chunk --- add it to anything saved for that pid, and
                 * either way write the whole thing out.
                 */
                if !existing_slot.is_null() {
                    str = &raw mut (*existing_slot).data;
                    appendBinaryStringInfo(
                        str,
                        cursor.add(PIPE_HEADER_SIZE) as *const c_void,
                        (*p).len as c_int,
                    );
                    write_syslogger_file((*str).data, (*str).len, dest);
                    /* Mark the buffer unused, and reclaim string storage */
                    (*existing_slot).pid = 0;
                    pfree((*str).data as *mut c_void);
                } else {
                    /* The whole message was one chunk, evidently. */
                    write_syslogger_file(cursor.add(PIPE_HEADER_SIZE), (*p).len as c_int, dest);
                }
            }

            /* Finished processing this chunk */
            /* chunklen is at most count, by the test above */
            cursor = cursor.offset(chunklen as isize);
            count -= chunklen;
        } else {
            /* Process non-protocol data */

            /*
             * Look for the start of a protocol header.  If found, dump data
             * up to there and repeat the loop.  Otherwise, dump it all and
             * fall out of the loop.  (Note: we want to dump it all if at all
             * possible, so as to avoid dividing non-protocol messages across
             * logfiles.  We expect that in many scenarios, a non-protocol
             * message will arrive all in one read(), and we want to respect
             * the read() boundary if possible.)
             */
            chunklen = 1;
            while chunklen < count {
                if *cursor.offset(chunklen as isize) == b'\0' as c_char {
                    break;
                }
                chunklen += 1;
            }
            /* fall back on the stderr log as the destination */
            write_syslogger_file(cursor, chunklen, LOG_DESTINATION_STDERR);
            /* chunklen is at most count, by the loop above */
            cursor = cursor.offset(chunklen as isize);
            count -= chunklen;
        }
    }

    /* We don't have a full chunk, so left-align what remains in the buffer */
    if count > 0 && cursor != logbuffer {
        memmove(
            logbuffer as *mut c_void,
            cursor as *const c_void,
            count as usize,
        );
    }
    *bytes_in_logbuffer = count;
}

/*
 * &buffer_lists[pid % NBUFFER_LISTS], as the C computes it: an int remainder
 * (negative for a negative pid, which the header test does not exclude, as
 * in C) used as the index without a bounds check.
 */
#[inline(always)]
unsafe fn buffer_list_slot(pid: int32) -> *mut *mut List {
    (&raw mut buffer_lists)
        .cast::<*mut List>()
        .offset((pid % NBUFFER_LISTS) as isize)
}

/*
 * Force out any buffered data
 *
 * This is currently used only at syslogger shutdown, but could perhaps be
 * useful at other times, so it is careful to leave things in a clean state.
 */
unsafe fn flush_pipe_input(logbuffer: *mut c_char, bytes_in_logbuffer: *mut c_int) {
    let mut i: c_int;

    /* Dump any incomplete protocol messages */
    i = 0;
    while i < NBUFFER_LISTS {
        /* i is below NBUFFER_LISTS, the array's length */
        let list: *mut List = buffer_lists[i as usize];
        let mut cell: *mut ListCell;

        foreach!(cell, list, {
            let buf: *mut save_buffer = *lfirst(cell) as *mut save_buffer;

            if (*buf).pid != 0 {
                let str: StringInfo = &raw mut (*buf).data;

                write_syslogger_file((*str).data, (*str).len, LOG_DESTINATION_STDERR);
                /* Mark the buffer unused, and reclaim string storage */
                (*buf).pid = 0;
                pfree((*str).data as *mut c_void);
            }
        });
        i += 1;
    }

    /*
     * Force out any remaining pipe data as-is; we don't bother trying to
     * remove any protocol headers that may exist in it.
     */
    if *bytes_in_logbuffer > 0 {
        write_syslogger_file(logbuffer, *bytes_in_logbuffer, LOG_DESTINATION_STDERR);
    }
    *bytes_in_logbuffer = 0;
}

/* --------------------------------
 *		logfile routines
 * --------------------------------
 */

/*
 * Write text to the currently open logfile
 *
 * This is exported so that elog.c can call it when MyBackendType is B_LOGGER.
 * This allows the syslogger process to record elog messages of its own,
 * even though its stderr does not point at the syslog pipe.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn write_syslogger_file(
    buffer: *const c_char,
    count: c_int,
    destination: c_int,
) {
    let rc: c_int;
    let logfile: *mut FILE;

    /*
     * If we're told to write to a structured log file, but it's not open,
     * dump the data to syslogFile (which is always open) instead.  This can
     * happen if structured output is enabled after postmaster start and we've
     * been unable to open logFile.  There are also race conditions during a
     * parameter change whereby backends might send us structured output
     * before we open the logFile or after we close it.  Writing formatted
     * output to the regular log file isn't great, but it beats dropping log
     * output on the floor.
     *
     * Think not to improve this by trying to open logFile on-the-fly.  Any
     * failure in that would lead to recursion.
     */
    if (destination & LOG_DESTINATION_CSVLOG) != 0 && !csvlogFile.is_null() {
        logfile = csvlogFile;
    } else if (destination & LOG_DESTINATION_JSONLOG) != 0 && !jsonlogFile.is_null() {
        logfile = jsonlogFile;
    } else {
        logfile = syslogFile;
    }

    /*
     * count converted to size_t, the result back to int, as in C (the size_t
     * parameters are c_ulong in the macOS bindings, usize in glibc's)
     */
    rc = fwrite(buffer as *const c_void, 1, count as usize as _, logfile) as c_int;

    /*
     * Try to report any failure.  We mustn't use ereport because it would
     * just recurse right back here, but write_stderr is OK: it will write
     * either to the postmaster's original stderr, or to /dev/null, but never
     * to our input pipe which would result in a different sort of looping.
     */
    if rc != count {
        write_stderr!("could not write to log file: %m\n");
    }
}

/*
 * Worker thread to transfer data from the pipe to the current logfile.
 *
 * We need this because on Windows, WaitForMultipleObjects does not work on
 * unnamed pipes: it always reports "signaled", so the blocking ReadFile won't
 * allow for SIGHUP; and select is for sockets only.
 */
#[cfg(windows)]
unsafe extern "system" fn pipeThread(arg: *mut c_void) -> core::ffi::c_uint {
    pg_func!(pipeThread);

    let _ = arg;
    /* uninitialized in the C */
    let mut logbuffer: [c_char; READ_BUF_SIZE as usize] = [0; READ_BUF_SIZE as usize];
    let mut bytes_in_logbuffer: c_int = 0;

    loop {
        /* uninitialized in the C */
        let mut bytesRead: DWORD = 0;
        let result: BOOL;

        result = ReadFile(
            syslogPipe[0],
            logbuffer
                .as_mut_ptr()
                .offset(bytes_in_logbuffer as isize)
                .cast::<c_void>(),
            size_of_val(&logbuffer).wrapping_sub(bytes_in_logbuffer as usize) as DWORD,
            &raw mut bytesRead,
            null_mut(),
        );

        /*
         * Enter critical section before doing anything that might touch
         * global state shared by the main thread. Anything that uses
         * palloc()/pfree() in particular are not safe outside the critical
         * section.
         */
        EnterCriticalSection(&raw mut sysloggerSection);
        if result == 0 {
            let error: DWORD = GetLastError();

            if error == ERROR_HANDLE_EOF || error == ERROR_BROKEN_PIPE {
                break;
            }
            _dosmaperr(error);
            ereport!(
                LOG,
                errcode_for_file_access(),
                errmsg!("could not read from logger pipe: %m")
            );
        } else if bytesRead > 0 {
            bytes_in_logbuffer += bytesRead as c_int;
            process_pipe_input(logbuffer.as_mut_ptr(), &raw mut bytes_in_logbuffer);
        }

        /*
         * If we've filled the current logfile, nudge the main thread to do a
         * log rotation.
         */
        if Log_RotationSize > 0 {
            if ftello(syslogFile) >= Log_RotationSize as pgoff_t * 1024
                || (!csvlogFile.is_null()
                    && ftello(csvlogFile) >= Log_RotationSize as pgoff_t * 1024)
                || (!jsonlogFile.is_null()
                    && ftello(jsonlogFile) >= Log_RotationSize as pgoff_t * 1024)
            {
                SetLatch(MyLatch);
            }
        }
        LeaveCriticalSection(&raw mut sysloggerSection);
    }

    /* We exit the above loop only upon detecting pipe EOF */
    pipe_eof_seen = true;

    /* if there's any data left then force it out now */
    flush_pipe_input(logbuffer.as_mut_ptr(), &raw mut bytes_in_logbuffer);

    /* set the latch to waken the main thread, which will quit */
    SetLatch(MyLatch);

    LeaveCriticalSection(&raw mut sysloggerSection);
    _endthread();
    return 0;
}
/* WIN32 */

/*
 * Open a new logfile with proper permissions and buffering options.
 *
 * If allow_errors is true, we just log any open failure and return NULL
 * (with errno still correct for the fopen failure).
 * Otherwise, errors are treated as fatal.
 */
unsafe fn logfile_open(
    filename: *const c_char,
    mode: *const c_char,
    allow_errors: bool,
) -> *mut FILE {
    pg_func!(logfile_open);

    let fh: *mut FILE;
    let oumask: mode_t;

    /*
     * Note we do not let Log_file_mode disable IWUSR, since we certainly want
     * to be able to write the files ourselves.
     */
    oumask = umask(((!(Log_file_mode | S_IWUSR)) & (S_IRWXU | S_IRWXG | S_IRWXO)) as mode_t);
    fh = fopen(filename, mode);
    umask(oumask);

    if !fh.is_null() {
        setvbuf(fh, null_mut(), PG_IOLBF, 0);

        /* use CRLF line endings on Windows */
        #[cfg(windows)]
        _setmode(_fileno(fh), _O_TEXT);
    } else {
        let save_errno: c_int = *errno();

        ereport!(
            if allow_errors { LOG } else { FATAL },
            errcode_for_file_access(),
            errmsg!("could not open log file \"%s\": %m", filename)
        );
        *errno() = save_errno;
    }

    return fh;
}

/*
 * Do logfile rotation for a single destination, as specified by target_dest.
 * The information stored in *last_file_name and *logFile is updated on a
 * successful file rotation.
 *
 * Returns false if the rotation has been stopped, or true to move on to
 * the processing of other formats.
 */
unsafe fn logfile_rotate_dest(
    time_based_rotation: bool,
    size_rotation_for: c_int,
    fntime: pg_time_t,
    target_dest: c_int,
    last_file_name: *mut *mut c_char,
    logFile: *mut *mut FILE,
) -> bool {
    pg_func!(logfile_rotate_dest);

    let mut logFileExt: *const c_char = null();
    let filename: *mut c_char;
    let fh: *mut FILE;

    /*
     * If the target destination was just turned off, close the previous file
     * and unregister its data.  This cannot happen for stderr as syslogFile
     * is assumed to be always opened even if stderr is disabled in
     * log_destination.
     */
    if (Log_destination & target_dest) == 0 && target_dest != LOG_DESTINATION_STDERR {
        if !(*logFile).is_null() {
            fclose(*logFile);
        }
        *logFile = null_mut();
        if !(*last_file_name).is_null() {
            pfree(*last_file_name as *mut c_void);
        }
        *last_file_name = null_mut();
        return true;
    }

    /*
     * Leave if it is not time for a rotation or if the target destination has
     * no need to do a rotation based on the size of its file.
     */
    if !time_based_rotation && (size_rotation_for & target_dest) == 0 {
        return true;
    }

    /* file extension depends on the destination type */
    if target_dest == LOG_DESTINATION_STDERR {
        logFileExt = null();
    } else if target_dest == LOG_DESTINATION_CSVLOG {
        logFileExt = c".csv".as_ptr();
    } else if target_dest == LOG_DESTINATION_JSONLOG {
        logFileExt = c".json".as_ptr();
    } else {
        /* cannot happen */
        Assert!(false);
    }

    /* build the new file name */
    filename = logfile_getname(fntime, logFileExt);

    /*
     * Decide whether to overwrite or append.  We can overwrite if (a)
     * Log_truncate_on_rotation is set, (b) the rotation was triggered by
     * elapsed time and not something else, and (c) the computed file name is
     * different from what we were previously logging into.
     */
    if Log_truncate_on_rotation
        && time_based_rotation
        && !(*last_file_name).is_null()
        && strcmp(filename, *last_file_name) != 0
    {
        fh = logfile_open(filename, c"w".as_ptr(), true);
    } else {
        fh = logfile_open(filename, c"a".as_ptr(), true);
    }

    if fh.is_null() {
        /*
         * ENFILE/EMFILE are not too surprising on a busy system; just keep
         * using the old file till we manage to get a new one.  Otherwise,
         * assume something's wrong with Log_directory and stop trying to
         * create files.
         */
        if *errno() != ENFILE && *errno() != EMFILE {
            ereport!(
                LOG,
                errmsg!("disabling automatic rotation (use SIGHUP to re-enable)")
            );
            rotation_disabled = true;
        }

        if !filename.is_null() {
            pfree(filename as *mut c_void);
        }
        return false;
    }

    /* fill in the new information */
    if !(*logFile).is_null() {
        fclose(*logFile);
    }
    *logFile = fh;

    /* instead of pfree'ing filename, remember it for next time */
    if !(*last_file_name).is_null() {
        pfree(*last_file_name as *mut c_void);
    }
    *last_file_name = filename;

    return true;
}

/*
 * perform logfile rotation
 */
unsafe fn logfile_rotate(time_based_rotation: bool, size_rotation_for: c_int) {
    let fntime: pg_time_t;

    write_volatile(&raw mut rotation_requested, false as sig_atomic_t);

    /*
     * When doing a time-based rotation, invent the new logfile name based on
     * the planned rotation time, not current time, to avoid "slippage" in the
     * file name when we don't do the rotation immediately.
     */
    if time_based_rotation {
        fntime = next_rotation_time;
    } else {
        fntime = time(null_mut()) as pg_time_t;
    }

    /* file rotation for stderr */
    if !logfile_rotate_dest(
        time_based_rotation,
        size_rotation_for,
        fntime,
        LOG_DESTINATION_STDERR,
        &raw mut last_sys_file_name,
        &raw mut syslogFile,
    ) {
        return;
    }

    /* file rotation for csvlog */
    if !logfile_rotate_dest(
        time_based_rotation,
        size_rotation_for,
        fntime,
        LOG_DESTINATION_CSVLOG,
        &raw mut last_csv_file_name,
        &raw mut csvlogFile,
    ) {
        return;
    }

    /* file rotation for jsonlog */
    if !logfile_rotate_dest(
        time_based_rotation,
        size_rotation_for,
        fntime,
        LOG_DESTINATION_JSONLOG,
        &raw mut last_json_file_name,
        &raw mut jsonlogFile,
    ) {
        return;
    }

    update_metainfo_datafile();

    set_next_rotation_time();
}

/*
 * construct logfile name using timestamp information
 *
 * If suffix isn't NULL, append it to the name, replacing any ".log"
 * that may be in the pattern.
 *
 * Result is palloc'd.
 */
unsafe fn logfile_getname(timestamp: pg_time_t, suffix: *const c_char) -> *mut c_char {
    let filename: *mut c_char;
    let mut len: c_int;

    filename = palloc(MAXPGPATH as usize) as *mut c_char;

    snprintf!(filename, MAXPGPATH as usize, "%s/", Log_directory);

    /* below MAXPGPATH: snprintf() truncates to fit */
    len = strlen(filename) as c_int;

    /* treat Log_filename as a strftime pattern */
    /* MAXPGPATH - len: positive, as len is below MAXPGPATH */
    pg_strftime(
        filename.offset(len as isize),
        (MAXPGPATH - len) as usize,
        Log_filename,
        pg_localtime(&raw const timestamp, log_timezone),
    );

    if !suffix.is_null() {
        /* below MAXPGPATH: pg_strftime() stays within its size */
        len = strlen(filename) as c_int;
        if len > 4 && strcmp(filename.offset((len - 4) as isize), c".log".as_ptr()) == 0 {
            len -= 4;
        }
        strlcpy(
            filename.offset(len as isize),
            suffix,
            (MAXPGPATH - len) as usize as _,
        );
    }

    return filename;
}

/*
 * Determine the next planned rotation time, and store in next_rotation_time.
 */
unsafe fn set_next_rotation_time() {
    let mut now: pg_time_t;
    let tm: *mut pg_tm;
    let rotinterval: c_int;

    /* nothing to do if time-based rotation is disabled */
    if Log_RotationAge <= 0 {
        return;
    }

    /*
     * The requirements here are to choose the next time > now that is a
     * "multiple" of the log rotation interval.  "Multiple" can be interpreted
     * fairly loosely.  In this version we align to log_timezone rather than
     * GMT.
     */
    rotinterval = Log_RotationAge.wrapping_mul(SECS_PER_MINUTE); /* convert to seconds */
    now = time(null_mut()) as pg_time_t;
    tm = pg_localtime(&raw const now, log_timezone);
    now = now.wrapping_add((*tm).tm_gmtoff as pg_time_t);
    now = now.wrapping_sub(now.wrapping_rem(rotinterval as pg_time_t));
    now = now.wrapping_add(rotinterval as pg_time_t);
    now = now.wrapping_sub((*tm).tm_gmtoff as pg_time_t);
    next_rotation_time = now;
}

/*
 * Store the name of the file(s) where the log collector, when enabled, writes
 * log messages.  Useful for finding the name(s) of the current log file(s)
 * when there is time-based logfile rotation.  Filenames are stored in a
 * temporary file and which is renamed into the final destination for
 * atomicity.  The file is opened with the same permissions as what gets
 * created in the data directory and has proper buffering options.
 */
unsafe fn update_metainfo_datafile() {
    pg_func!(update_metainfo_datafile);

    let fh: *mut FILE;
    let oumask: mode_t;

    if (Log_destination & LOG_DESTINATION_STDERR) == 0
        && (Log_destination & LOG_DESTINATION_CSVLOG) == 0
        && (Log_destination & LOG_DESTINATION_JSONLOG) == 0
    {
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
        return;
    }

    /* use the same permissions as the data directory for the new file */
    oumask = umask(pg_mode_mask as mode_t);
    fh = fopen(LOG_METAINFO_DATAFILE_TMP.as_ptr(), c"w".as_ptr());
    umask(oumask);

    if !fh.is_null() {
        setvbuf(fh, null_mut(), PG_IOLBF, 0);

        /* use CRLF line endings on Windows */
        #[cfg(windows)]
        _setmode(_fileno(fh), _O_TEXT);
    } else {
        ereport!(
            LOG,
            errcode_for_file_access(),
            errmsg!(
                "could not open file \"%s\": %m",
                LOG_METAINFO_DATAFILE_TMP.as_ptr()
            )
        );
        return;
    }

    if !last_sys_file_name.is_null() && (Log_destination & LOG_DESTINATION_STDERR) != 0 {
        if fprintf!(fh, "stderr %s\n", last_sys_file_name) < 0 {
            ereport!(
                LOG,
                errcode_for_file_access(),
                errmsg!(
                    "could not write file \"%s\": %m",
                    LOG_METAINFO_DATAFILE_TMP.as_ptr()
                )
            );
            fclose(fh);
            return;
        }
    }

    if !last_csv_file_name.is_null() && (Log_destination & LOG_DESTINATION_CSVLOG) != 0 {
        if fprintf!(fh, "csvlog %s\n", last_csv_file_name) < 0 {
            ereport!(
                LOG,
                errcode_for_file_access(),
                errmsg!(
                    "could not write file \"%s\": %m",
                    LOG_METAINFO_DATAFILE_TMP.as_ptr()
                )
            );
            fclose(fh);
            return;
        }
    }

    if !last_json_file_name.is_null() && (Log_destination & LOG_DESTINATION_JSONLOG) != 0 {
        if fprintf!(fh, "jsonlog %s\n", last_json_file_name) < 0 {
            ereport!(
                LOG,
                errcode_for_file_access(),
                errmsg!(
                    "could not write file \"%s\": %m",
                    LOG_METAINFO_DATAFILE_TMP.as_ptr()
                )
            );
            fclose(fh);
            return;
        }
    }
    fclose(fh);

    if rename(
        LOG_METAINFO_DATAFILE_TMP.as_ptr(),
        LOG_METAINFO_DATAFILE.as_ptr(),
    ) != 0
    {
        ereport!(
            LOG,
            errcode_for_file_access(),
            errmsg!(
                "could not rename file \"%s\" to \"%s\": %m",
                LOG_METAINFO_DATAFILE_TMP.as_ptr(),
                LOG_METAINFO_DATAFILE.as_ptr()
            )
        );
    }
}

/* --------------------------------
 *		signal handler routines
 * --------------------------------
 */

/*
 * Check to see if a log rotation request has arrived.  Should be
 * called by postmaster after receiving SIGUSR1.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CheckLogrotateSignal() -> bool {
    /* filled in by stat() */
    let mut stat_buf = MaybeUninit::<stat>::uninit();

    if stat(LOGROTATE_SIGNAL_FILE.as_ptr(), stat_buf.as_mut_ptr()) == 0 {
        return true;
    }

    return false;
}

/*
 * Remove the file signaling a log rotation request.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RemoveLogrotateSignalFiles() {
    unlink(LOGROTATE_SIGNAL_FILE.as_ptr());
}

/* SIGUSR1: set flag to rotate logfile */
unsafe extern "C" fn sigUsr1Handler(
    _postgres_signal_arg: c_int,
    _pg_siginfo: *const pg_signal_info,
) {
    write_volatile(&raw mut rotation_requested, true as sig_atomic_t);
    SetLatch(MyLatch);
}
