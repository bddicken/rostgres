/*-------------------------------------------------------------------------
 *
 * launch_backend.rs
 *	  Functions for launching backends and other postmaster child
 *	  processes.
 *
 * On Unix systems, a new child process is launched with fork().  It inherits
 * all the global variables and data structures that had been initialized in
 * the postmaster.  After forking, the child process closes the file
 * descriptors that are not needed in the child process, and sets up the
 * mechanism to detect death of the parent postmaster process, etc.  After
 * that, it calls the right Main function depending on the kind of child
 * process.
 *
 * In EXEC_BACKEND mode, which is used on Windows but can be enabled on other
 * platforms for testing, the child process is launched by fork() + exec() (or
 * CreateProcess() on Windows).  It does not inherit the state from the
 * postmaster, so it needs to re-attach to the shared memory, re-initialize
 * global variables, reload the config file etc. to get the process to the
 * same state as after fork() on a Unix system.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/postmaster/launch_backend.rs
 *
 * Ported from launch_backend.c.
 *
 * #ifdef EXEC_BACKEND and USE_INJECTION_POINTS are cfgs of the same names
 * (src/pg_sys/config_cfgs.rs); #ifdef WIN32 is #[cfg(windows)], and
 * _WIN64 is #[cfg(target_pointer_width = "64")] inside it.  pg_sys has no
 * declarations of the Windows API, so a Windows build fails to compile in
 * the #[cfg(windows)] code until they are added.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
#[cfg(not(EXEC_BACKEND))]
use core::mem::size_of;
use core::ptr::null;

#[cfg(not(EXEC_BACKEND))]
use pg_sys::libc::memcpy;
use pg_sys::*;

#[cfg(EXEC_BACKEND)]
use exec_backend::internal_forkexec;

pg_check_decl!(PostmasterChildName(_));
pg_check_decl!(postmaster_child_launch(_, _, _, _, _));

/*
 * Information needed to launch different kinds of child processes.
 */
#[repr(C)]
#[derive(Clone, Copy)]
struct child_process_kind {
    name: *const c_char,
    main_fn: Option<unsafe extern "C" fn(startup_data: *const c_void, startup_data_len: usize)>,
    shmem_attach: bool,
}

/*
 * static child_process_kind child_process_kinds[] = {
 * #define PG_PROCTYPE(bktype, bkcategory, description, main_func, shmem_attach) \
 *	[bktype] = {description, main_func, shmem_attach},
 * #include "postmaster/proctypelist.h"
 * #undef PG_PROCTYPE
 * };
 *
 * The rows of postmaster/proctypelist.h, in its order, each put at the
 * index of its BackendType as the designated initializer does.  The array's
 * length is the highest index plus one, as in C (CHILD_PROCESS_KINDS_LEN).
 * The description is gettext_noop()'d: the untranslated string.
 */
const CHILD_PROCESS_KIND_ROWS: [(BackendType, child_process_kind); 18] = [
    (
        B_ARCHIVER,
        child_process_kind {
            name: c"archiver".as_ptr(),
            main_fn: Some(PgArchiverMain),
            shmem_attach: true,
        },
    ),
    (
        B_AUTOVAC_LAUNCHER,
        child_process_kind {
            name: c"autovacuum launcher".as_ptr(),
            main_fn: Some(AutoVacLauncherMain),
            shmem_attach: true,
        },
    ),
    (
        B_AUTOVAC_WORKER,
        child_process_kind {
            name: c"autovacuum worker".as_ptr(),
            main_fn: Some(AutoVacWorkerMain),
            shmem_attach: true,
        },
    ),
    (
        B_BACKEND,
        child_process_kind {
            name: c"client backend".as_ptr(),
            main_fn: Some(BackendMain),
            shmem_attach: true,
        },
    ),
    (
        B_BG_WORKER,
        child_process_kind {
            name: c"background worker".as_ptr(),
            main_fn: Some(BackgroundWorkerMain),
            shmem_attach: true,
        },
    ),
    (
        B_BG_WRITER,
        child_process_kind {
            name: c"background writer".as_ptr(),
            main_fn: Some(BackgroundWriterMain),
            shmem_attach: true,
        },
    ),
    (
        B_CHECKPOINTER,
        child_process_kind {
            name: c"checkpointer".as_ptr(),
            main_fn: Some(CheckpointerMain),
            shmem_attach: true,
        },
    ),
    (
        B_DEAD_END_BACKEND,
        child_process_kind {
            name: c"dead-end client backend".as_ptr(),
            main_fn: Some(BackendMain),
            shmem_attach: true,
        },
    ),
    (
        B_INVALID,
        child_process_kind {
            name: c"unrecognized".as_ptr(),
            main_fn: None,
            shmem_attach: false,
        },
    ),
    (
        B_IO_WORKER,
        child_process_kind {
            name: c"io worker".as_ptr(),
            main_fn: Some(IoWorkerMain),
            shmem_attach: true,
        },
    ),
    (
        B_LOGGER,
        child_process_kind {
            name: c"syslogger".as_ptr(),
            main_fn: Some(SysLoggerMain),
            shmem_attach: false,
        },
    ),
    (
        B_SLOTSYNC_WORKER,
        child_process_kind {
            name: c"slotsync worker".as_ptr(),
            main_fn: Some(ReplSlotSyncWorkerMain),
            shmem_attach: true,
        },
    ),
    (
        B_STANDALONE_BACKEND,
        child_process_kind {
            name: c"standalone backend".as_ptr(),
            main_fn: None,
            shmem_attach: false,
        },
    ),
    (
        B_STARTUP,
        child_process_kind {
            name: c"startup".as_ptr(),
            main_fn: Some(StartupProcessMain),
            shmem_attach: true,
        },
    ),
    (
        B_WAL_RECEIVER,
        child_process_kind {
            name: c"walreceiver".as_ptr(),
            main_fn: Some(WalReceiverMain),
            shmem_attach: true,
        },
    ),
    (
        B_WAL_SENDER,
        child_process_kind {
            name: c"walsender".as_ptr(),
            main_fn: None,
            shmem_attach: true,
        },
    ),
    (
        B_WAL_SUMMARIZER,
        child_process_kind {
            name: c"walsummarizer".as_ptr(),
            main_fn: Some(WalSummarizerMain),
            shmem_attach: true,
        },
    ),
    (
        B_WAL_WRITER,
        child_process_kind {
            name: c"walwriter".as_ptr(),
            main_fn: Some(WalWriterMain),
            shmem_attach: true,
        },
    ),
];

/* lengthof(child_process_kinds): the highest designated index plus one */
const CHILD_PROCESS_KINDS_LEN: usize = {
    let mut len = 0;
    let mut i = 0;
    while i < CHILD_PROCESS_KIND_ROWS.len() {
        if CHILD_PROCESS_KIND_ROWS[i].0 as usize + 1 > len {
            len = CHILD_PROCESS_KIND_ROWS[i].0 as usize + 1;
        }
        i += 1;
    }
    len
};

static mut child_process_kinds: [child_process_kind; CHILD_PROCESS_KINDS_LEN] = {
    let mut kinds = [child_process_kind {
        name: null(),
        main_fn: None,
        shmem_attach: false,
    }; CHILD_PROCESS_KINDS_LEN];
    let mut i = 0;
    while i < CHILD_PROCESS_KIND_ROWS.len() {
        let (bktype, row) = CHILD_PROCESS_KIND_ROWS[i];
        /* a designator used twice would be a mistake in the list */
        assert!(kinds[bktype as usize].name.is_null());
        kinds[bktype as usize] = row;
        i += 1;
    }
    kinds
};

/*
 * Not in the C, which has no check: every BackendType has its row, so that
 * the table is indexed by any value of the enum, and holds nothing else.
 */
const _: () = {
    assert!(CHILD_PROCESS_KINDS_LEN == BACKEND_NUM_TYPES as usize);
    assert!(CHILD_PROCESS_KIND_ROWS.len() == BACKEND_NUM_TYPES as usize);
};

/*
 * child_process_kinds[child_type], as the C indexes it: without a bounds
 * check.  Every caller passes a BackendType.
 */
#[inline(always)]
unsafe fn child_process_kind_of(child_type: BackendType) -> *mut child_process_kind {
    (&raw mut child_process_kinds)
        .cast::<child_process_kind>()
        .add(child_type as usize)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn PostmasterChildName(child_type: BackendType) -> *const c_char {
    return (*child_process_kind_of(child_type)).name;
}

/*
 * Start a new postmaster child process.
 *
 * The child process will be restored to roughly the same state whether
 * EXEC_BACKEND is used or not: it will be attached to shared memory if
 * appropriate, and fds and other resources that we've inherited from
 * postmaster that are not needed in a child process have been closed.
 *
 * 'child_slot' is the PMChildFlags array index reserved for the child
 * process.  'startup_data' is an optional contiguous chunk of data that is
 * passed to the child process.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn postmaster_child_launch(
    child_type: BackendType,
    child_slot: c_int,
    startup_data: *mut c_void,
    startup_data_len: usize,
    client_sock: *const ClientSocket,
) -> pid_t {
    pg_func!(postmaster_child_launch);

    let pid: pid_t;

    Assert!(IsPostmasterEnvironment && !IsUnderPostmaster);

    /* Capture time Postmaster initiates process creation for logging */
    if IsExternalConnectionBackend(child_type) {
        (*(startup_data as *mut BackendStartupData)).fork_started = GetCurrentTimestamp();
    }

    #[cfg(EXEC_BACKEND)]
    {
        pid = internal_forkexec(
            child_type,
            child_slot,
            startup_data,
            startup_data_len,
            client_sock,
        );
        /* the child process will arrive in SubPostmasterMain */
    }
    #[cfg(not(EXEC_BACKEND))]
    {
        pid = fork_process();
        if pid == 0
        /* child */
        {
            MyBackendType = child_type;

            /* Capture and transfer timings that may be needed for logging */
            if IsExternalConnectionBackend(child_type) {
                conn_timing.socket_create =
                    (*(startup_data as *mut BackendStartupData)).socket_created;
                conn_timing.fork_start = (*(startup_data as *mut BackendStartupData)).fork_started;
                conn_timing.fork_end = GetCurrentTimestamp();
            }

            /* Close the postmaster's sockets */
            ClosePostmasterPorts(child_type == B_LOGGER);

            /* Detangle from postmaster */
            InitPostmasterChild();

            /* Detach shared memory if not needed. */
            if !(*child_process_kind_of(child_type)).shmem_attach {
                dsm_detach_all();
                PGSharedMemoryDetach();
            }

            /*
             * Enter the Main function with TopMemoryContext.  The startup data is
             * allocated in PostmasterContext, so we cannot release it here yet.
             * The Main function will do it after it's done handling the startup
             * data.
             */
            MemoryContextSwitchTo(TopMemoryContext);

            MyPMChildSlot = child_slot;
            if !client_sock.is_null() {
                MyClientSocket = palloc_object::<ClientSocket>();
                memcpy(
                    MyClientSocket as *mut c_void,
                    client_sock as *const c_void,
                    size_of::<ClientSocket>(),
                );
            }

            /*
             * Run the appropriate Main function
             */
            (*child_process_kind_of(child_type))
                .main_fn
                .unwrap_unchecked()(startup_data, startup_data_len);
            pg_unreachable(); /* main_fn never returns */
        }
    }
    return pid;
}

/*
 * Everything the C has under #ifdef EXEC_BACKEND, apart from the call in
 * postmaster_child_launch() and the include lines.
 *
 * The size_t parameters of fread(), fwrite() and strlcpy() are c_ulong in
 * the macOS bindings and usize in glibc's: the sizes are converted at the
 * call with `as _`.
 */
#[cfg(EXEC_BACKEND)]
mod exec_backend {
    use core::ffi::{c_char, c_int, c_ulong, c_void};
    use core::mem::{MaybeUninit, offset_of, size_of};
    use core::ptr::null_mut;

    use pg_sys::libc::atoi;
    #[cfg(windows)]
    use pg_sys::libc::atol;
    use pg_sys::libc::{memcpy, memset, strncmp};
    use pg_sys::*;

    use super::child_process_kind_of;

    pg_check_decl!(SubPostmasterMain(_, _));

    /* Type for a socket that can be inherited to a client process */
    #[cfg(windows)]
    #[repr(C)]
    #[derive(Clone, Copy)]
    pub(super) struct InheritableSocket {
        origsocket: SOCKET, /* Original socket value, or PGINVALID_SOCKET
                             * if not a socket */
        wsainfo: WSAPROTOCOL_INFO,
    }
    #[cfg(not(windows))]
    pub(super) type InheritableSocket = c_int;

    /*
     * Structure contains all variables passed to exec:ed backends
     */
    #[repr(C)]
    pub(super) struct BackendParameters {
        DataDir: [c_char; MAXPGPATH as usize],
        #[cfg(not(windows))]
        UsedShmemSegID: c_ulong,
        #[cfg(windows)]
        ShmemProtectiveRegion: *mut c_void,
        #[cfg(windows)]
        UsedShmemSegID: HANDLE,
        UsedShmemSegAddr: *mut c_void,
        #[cfg(USE_INJECTION_POINTS)]
        ActiveInjectionPoints: *mut InjectionPointsCtl,
        ProcGlobal: *mut PROC_HDR,
        AuxiliaryProcs: *mut PGPROC,
        PreparedXactProcs: *mut PGPROC,
        PMSignalState: *mut PMSignalData, /* volatile PMSignalData * */
        ProcSignal: *mut ProcSignalHeader,
        PostmasterPid: pid_t,
        PgStartTime: TimestampTz,
        PgReloadTime: TimestampTz,
        first_syslogger_file_time: pg_time_t,
        redirection_done: bool,
        IsBinaryUpgrade: bool,
        query_id_enabled: bool,
        max_safe_fds: c_int,
        MaxBackends: c_int,
        num_pmchild_slots: c_int,
        #[cfg(windows)]
        PostmasterHandle: HANDLE,
        #[cfg(windows)]
        initial_signal_pipe: HANDLE,
        #[cfg(windows)]
        syslogPipe: [HANDLE; 2],
        #[cfg(not(windows))]
        postmaster_alive_fds: [c_int; 2],
        #[cfg(not(windows))]
        syslogPipe: [c_int; 2],
        my_exec_path: [c_char; MAXPGPATH as usize],
        pkglib_path: [c_char; MAXPGPATH as usize],

        MyPMChildSlot: c_int,

        timing_tsc_frequency_khz: int32,

        /*
         * These are only used by backend processes, but are here because passing
         * a socket needs some special handling on Windows. 'client_sock' is an
         * explicit argument to postmaster_child_launch, but is stored in
         * MyClientSocket in the child process.
         */
        client_sock: ClientSocket,
        inh_sock: InheritableSocket,

        /*
         * Extra startup data, content depends on the child process.
         */
        startup_data_len: usize,
        startup_data: [c_char; 0], /* FLEXIBLE_ARRAY_MEMBER */
    }

    /*
     * #define SizeOfBackendParameters(startup_data_len) (offsetof(BackendParameters, startup_data) + startup_data_len)
     *
     * In size_t; the length is the caller's, so the addition wraps as in C.
     */
    #[inline(always)]
    fn SizeOfBackendParameters(startup_data_len: usize) -> usize {
        offset_of!(BackendParameters, startup_data).wrapping_add(startup_data_len)
    }

    /*
     * internal_forkexec non-win32 implementation
     *
     * - writes out backend variables to the parameter file
     * - fork():s, and then exec():s the child process
     */
    #[cfg(not(windows))]
    pub(super) unsafe fn internal_forkexec(
        child_kind: BackendType,
        child_slot: c_int,
        startup_data: *const c_void,
        startup_data_len: usize,
        client_sock: *const ClientSocket,
    ) -> pid_t {
        pg_func!(internal_forkexec);

        static mut tmpBackendFileNum: c_ulong = 0;
        let pid: pid_t;
        /* uninitialized in the C */
        let mut tmpfilename: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
        let paramsz: usize;
        let param: *mut BackendParameters;
        let mut fp: *mut FILE;
        /* uninitialized in the C */
        let mut argv: [*mut c_char; 4] = [null_mut(); 4];
        /* uninitialized in the C */
        let mut forkav: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];

        /*
         * Use palloc0 to make sure padding bytes are initialized, to prevent
         * Valgrind from complaining about writing uninitialized bytes to the
         * file.  This isn't performance critical, and the win32 implementation
         * initializes the padding bytes to zeros, so do it even when not using
         * Valgrind.
         */
        paramsz = SizeOfBackendParameters(startup_data_len);
        param = palloc0(paramsz) as *mut BackendParameters;
        if !save_backend_variables(
            param,
            child_slot,
            client_sock,
            startup_data,
            startup_data_len,
        ) {
            pfree(param as *mut c_void);
            return -1; /* log made by save_backend_variables */
        }

        /* Calculate name for temp file */
        tmpBackendFileNum = tmpBackendFileNum.wrapping_add(1);
        snprintf!(
            tmpfilename.as_mut_ptr(),
            MAXPGPATH as usize,
            "%s/%s.backend_var.%d.%lu",
            PG_TEMP_FILES_DIR.as_ptr(),
            PG_TEMP_FILE_PREFIX.as_ptr(),
            MyProcPid,
            tmpBackendFileNum
        );

        /* Open file */
        fp = AllocateFile(tmpfilename.as_ptr(), PG_BINARY_W.as_ptr());
        if fp.is_null() {
            /*
             * As in OpenTemporaryFileInTablespace, try to make the temp-file
             * directory, ignoring errors.
             */
            let _ = MakePGDirectory(PG_TEMP_FILES_DIR.as_ptr());

            fp = AllocateFile(tmpfilename.as_ptr(), PG_BINARY_W.as_ptr());
            if fp.is_null() {
                ereport!(
                    LOG,
                    errcode_for_file_access(),
                    errmsg!("could not create file \"%s\": %m", tmpfilename.as_ptr())
                );
                pfree(param as *mut c_void);
                return -1;
            }
        }

        if fwrite(param as *const c_void, paramsz as _, 1, fp) != 1 {
            ereport!(
                LOG,
                errcode_for_file_access(),
                errmsg!("could not write to file \"%s\": %m", tmpfilename.as_ptr())
            );
            FreeFile(fp);
            pfree(param as *mut c_void);
            return -1;
        }
        pfree(param as *mut c_void);

        /* Release file */
        if FreeFile(fp) != 0 {
            ereport!(
                LOG,
                errcode_for_file_access(),
                errmsg!("could not write to file \"%s\": %m", tmpfilename.as_ptr())
            );
            return -1;
        }

        /* set up argv properly */
        argv[0] = c"postgres".as_ptr() as *mut c_char;
        snprintf!(
            forkav.as_mut_ptr(),
            MAXPGPATH as usize,
            "--forkchild=%d",
            child_kind as c_int
        );
        argv[1] = forkav.as_mut_ptr();
        /* Insert temp file name after --forkchild argument */
        argv[2] = tmpfilename.as_mut_ptr();
        argv[3] = null_mut();

        /* Fire off execv in child */
        pid = fork_process();
        if pid == 0 {
            if execv(
                (&raw const postgres_exec_path).cast::<c_char>(),
                argv.as_ptr() as _,
            ) < 0
            {
                ereport!(
                    LOG,
                    errmsg!(
                        "could not execute server process \"%s\": %m",
                        (&raw const postgres_exec_path).cast::<c_char>()
                    )
                );
                /* We're already in the child process here, can't return */
                exit(1);
            }
        }

        return pid; /* Parent returns pid, or -1 on fork failure */
    }

    /*
     * internal_forkexec win32 implementation
     *
     * - starts backend using CreateProcess(), in suspended state
     * - writes out backend variables to the parameter file
     *	- during this, duplicates handles and sockets required for
     *	  inheritance into the new process
     * - resumes execution of the new process once the backend parameter
     *	 file is complete.
     */
    #[cfg(windows)]
    pub(super) unsafe fn internal_forkexec(
        child_kind: BackendType,
        child_slot: c_int,
        startup_data: *const c_void,
        startup_data_len: usize,
        client_sock: *const ClientSocket,
    ) -> pid_t {
        pg_func!(internal_forkexec);

        let mut retry_count: c_int = 0;
        /* uninitialized in the C */
        let mut si: STARTUPINFO = core::mem::zeroed();
        /* uninitialized in the C */
        let mut pi: PROCESS_INFORMATION = core::mem::zeroed();
        /* uninitialized in the C */
        let mut cmdLine: [c_char; MAXPGPATH as usize * 2] = [0; MAXPGPATH as usize * 2];
        let mut paramHandle: HANDLE;
        let mut param: *mut BackendParameters;
        /* uninitialized in the C */
        let mut sa: SECURITY_ATTRIBUTES = core::mem::zeroed();
        let paramsz: usize;
        /* uninitialized in the C */
        let mut paramHandleStr: [c_char; 32] = [0; 32];
        let mut l: c_int;

        paramsz = SizeOfBackendParameters(startup_data_len);

        /* Resume here if we need to retry */
        'retry: loop {
            /* Set up shared memory for parameter passing */
            ZeroMemory(
                (&raw mut sa).cast::<c_void>(),
                size_of::<SECURITY_ATTRIBUTES>(),
            );
            sa.nLength = size_of::<SECURITY_ATTRIBUTES>() as _;
            sa.bInheritHandle = TRUE;
            paramHandle = CreateFileMapping(
                INVALID_HANDLE_VALUE,
                &raw mut sa,
                PAGE_READWRITE,
                0,
                paramsz as _,
                null_mut(),
            );
            if paramHandle == INVALID_HANDLE_VALUE {
                ereport!(
                    LOG,
                    errmsg!(
                        "could not create backend parameter file mapping: error code %lu",
                        GetLastError()
                    )
                );
                return -1;
            }
            param =
                MapViewOfFile(paramHandle, FILE_MAP_WRITE, 0, 0, paramsz) as *mut BackendParameters;
            if param.is_null() {
                ereport!(
                    LOG,
                    errmsg!(
                        "could not map backend parameter memory: error code %lu",
                        GetLastError()
                    )
                );
                CloseHandle(paramHandle);
                return -1;
            }

            /* Format the cmd line */
            #[cfg(target_pointer_width = "64")]
            sprintf!(
                paramHandleStr.as_mut_ptr(),
                "%llu",
                paramHandle as LONG_PTR as u64
            );
            #[cfg(not(target_pointer_width = "64"))]
            sprintf!(
                paramHandleStr.as_mut_ptr(),
                "%lu",
                paramHandle as DWORD as c_ulong
            );
            l = snprintf!(
                cmdLine.as_mut_ptr(),
                size_of::<[c_char; MAXPGPATH as usize * 2]>() - 1,
                "\"%s\" --forkchild=%d %s",
                (&raw const postgres_exec_path).cast::<c_char>(),
                child_kind as c_int,
                paramHandleStr.as_ptr()
            );
            /* l >= sizeof(cmdLine): an int compared with a size_t, in size_t */
            if l as usize >= size_of::<[c_char; MAXPGPATH as usize * 2]>() {
                ereport!(LOG, errmsg!("subprocess command line too long"));
                UnmapViewOfFile(param as *const c_void);
                CloseHandle(paramHandle);
                return -1;
            }

            memset(
                (&raw mut pi).cast::<c_void>(),
                0,
                size_of::<PROCESS_INFORMATION>(),
            );
            memset((&raw mut si).cast::<c_void>(), 0, size_of::<STARTUPINFO>());
            si.cb = size_of::<STARTUPINFO>() as _;

            /*
             * Create the subprocess in a suspended state. This will be resumed later,
             * once we have written out the parameter file.
             */
            if CreateProcess(
                null_mut(),
                cmdLine.as_mut_ptr(),
                null_mut(),
                null_mut(),
                TRUE,
                CREATE_SUSPENDED,
                null_mut(),
                null_mut(),
                &raw mut si,
                &raw mut pi,
            ) == 0
            {
                ereport!(
                    LOG,
                    errmsg!(
                        "CreateProcess() call failed: %m (error code %lu)",
                        GetLastError()
                    )
                );
                UnmapViewOfFile(param as *const c_void);
                CloseHandle(paramHandle);
                return -1;
            }

            if !save_backend_variables(
                param,
                child_slot,
                client_sock,
                pi.hProcess,
                pi.dwProcessId as pid_t,
                startup_data,
                startup_data_len,
            ) {
                /*
                 * log made by save_backend_variables, but we have to clean up the
                 * mess with the half-started process
                 */
                if TerminateProcess(pi.hProcess, 255) == 0 {
                    ereport!(
                        LOG,
                        errmsg_internal!(
                            "could not terminate unstarted process: error code %lu",
                            GetLastError()
                        )
                    );
                }
                CloseHandle(pi.hProcess);
                CloseHandle(pi.hThread);
                UnmapViewOfFile(param as *const c_void);
                CloseHandle(paramHandle);
                return -1; /* log made by save_backend_variables */
            }

            /* Drop the parameter shared memory that is now inherited to the backend */
            if UnmapViewOfFile(param as *const c_void) == 0 {
                ereport!(
                    LOG,
                    errmsg!(
                        "could not unmap view of backend parameter file: error code %lu",
                        GetLastError()
                    )
                );
            }
            if CloseHandle(paramHandle) == 0 {
                ereport!(
                    LOG,
                    errmsg!(
                        "could not close handle to backend parameter file: error code %lu",
                        GetLastError()
                    )
                );
            }

            /*
             * Reserve the memory region used by our main shared memory segment before
             * we resume the child process.  Normally this should succeed, but if ASLR
             * is active then it might sometimes fail due to the stack or heap having
             * gotten mapped into that range.  In that case, just terminate the
             * process and retry.
             */
            if !pgwin32_ReserveSharedMemoryRegion(pi.hProcess) {
                /* pgwin32_ReserveSharedMemoryRegion already made a log entry */
                if TerminateProcess(pi.hProcess, 255) == 0 {
                    ereport!(
                        LOG,
                        errmsg_internal!(
                            "could not terminate process that failed to reserve memory: error code %lu",
                            GetLastError()
                        )
                    );
                }
                CloseHandle(pi.hProcess);
                CloseHandle(pi.hThread);
                retry_count += 1;
                if retry_count < 100 {
                    continue 'retry;
                }
                ereport!(
                    LOG,
                    errmsg!("giving up after too many tries to reserve shared memory"),
                    errhint!("This might be caused by ASLR or antivirus software.")
                );
                return -1;
            }
            break;
        }

        /*
         * Now that the backend variables are written out, we start the child
         * thread so it can start initializing while we set up the rest of the
         * parent state.
         */
        if ResumeThread(pi.hThread) == -1i32 as DWORD {
            if TerminateProcess(pi.hProcess, 255) == 0 {
                ereport!(
                    LOG,
                    errmsg_internal!(
                        "could not terminate unstartable process: error code %lu",
                        GetLastError()
                    )
                );
                CloseHandle(pi.hProcess);
                CloseHandle(pi.hThread);
                return -1;
            }
            CloseHandle(pi.hProcess);
            CloseHandle(pi.hThread);
            ereport!(
                LOG,
                errmsg_internal!(
                    "could not resume thread of unstarted process: error code %lu",
                    GetLastError()
                )
            );
            return -1;
        }

        /* Set up notification when the child process dies */
        pgwin32_register_deadchild_callback(pi.hProcess, pi.dwProcessId);

        /* Don't close pi.hProcess, it's owned by the deadchild callback now */

        CloseHandle(pi.hThread);

        return pi.dwProcessId as pid_t;
    }

    /*
     * SubPostmasterMain -- Get the fork/exec'd process into a state equivalent
     *			to what it would be if we'd simply forked on Unix, and then
     *			dispatch to the appropriate place.
     *
     * The first two command line arguments are expected to be "--forkchild=<kind>",
     * where <kind> indicates which process type we are to become, and
     * the name of a variables file that we can read to load data that would
     * have been inherited by fork() on Unix.
     *
     * pg_noreturn in the header; the bindings declare it returning void, so
     * the definition does too, and never returns.
     */
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn SubPostmasterMain(argc: c_int, argv: *mut *mut c_char) {
        pg_func!(SubPostmasterMain);

        /* uninitialized in the C */
        let mut startup_data: *mut c_void = null_mut();
        /* uninitialized in the C */
        let mut startup_data_len: usize = 0;
        let child_kind: *mut c_char;
        let child_type: BackendType;
        let fork_end: TimestampTz;

        /* In EXEC_BACKEND case we will not have inherited these settings */
        IsPostmasterEnvironment = true;
        whereToSendOutput = DestNone;

        /*
         * Capture the end of process creation for logging. We don't include the
         * time spent copying data from shared memory and setting up the backend.
         */
        fork_end = GetCurrentTimestamp();

        /* Setup essential subsystems (to ensure elog() behaves sanely) */
        InitializeGUCOptions();

        /* Check we got appropriate args */
        if argc != 3 {
            elog!(FATAL, "invalid subpostmaster invocation");
        }

        /*
         * Parse the --forkchild argument to find our process type.  We rely with
         * malice aforethought on atoi returning 0 (B_INVALID) on error.
         */
        if strncmp(*argv.add(1), c"--forkchild=".as_ptr(), 12) != 0 {
            elog!(
                FATAL,
                "invalid subpostmaster invocation (--forkchild argument missing)"
            );
        }
        child_kind = (*argv.add(1)).add(12);
        child_type = atoi(child_kind) as BackendType;
        /*
         * child_type is an enum with no negative values, an unsigned int in
         * C; BACKEND_NUM_TYPES - 1 is an int, converted to it.
         */
        if child_type <= B_INVALID || child_type > (BACKEND_NUM_TYPES - 1) as BackendType {
            elog!(ERROR, "unknown child kind %s", child_kind);
        }
        MyBackendType = child_type;

        /* Read in the variables file */
        read_backend_variables(
            *argv.add(2),
            &raw mut startup_data,
            &raw mut startup_data_len,
        );

        /* Close the postmaster's sockets (as soon as we know them) */
        ClosePostmasterPorts(child_type == B_LOGGER);

        /* Setup as postmaster child */
        InitPostmasterChild();

        /*
         * If appropriate, physically re-attach to shared memory segment. We want
         * to do this before going any further to ensure that we can attach at the
         * same address the postmaster used.  On the other hand, if we choose not
         * to re-attach, we may have other cleanup to do.
         *
         * If testing EXEC_BACKEND on Linux, you should run this as root before
         * starting the postmaster:
         *
         * sysctl -w kernel.randomize_va_space=0
         *
         * This prevents using randomized stack and code addresses that cause the
         * child process's memory map to be different from the parent's, making it
         * sometimes impossible to attach to shared memory at the desired address.
         * Return the setting to its old value (usually '1' or '2') when finished.
         */
        if (*child_process_kind_of(child_type)).shmem_attach {
            PGSharedMemoryReAttach();
        } else {
            PGSharedMemoryNoReAttach();
        }

        /* Read in remaining GUC variables */
        read_nondefault_variables();

        /* Capture and transfer timings that may be needed for log_connections */
        if IsExternalConnectionBackend(child_type) {
            conn_timing.socket_create = (*(startup_data as *mut BackendStartupData)).socket_created;
            conn_timing.fork_start = (*(startup_data as *mut BackendStartupData)).fork_started;
            conn_timing.fork_end = fork_end;
        }

        /*
         * Check that the data directory looks valid, which will also check the
         * privileges on the data directory and update our umask and file/group
         * variables for creating files later.  Note: this should really be done
         * before we create any files or directories.
         */
        checkDataDir();

        /*
         * (re-)read control file, as it contains config. The postmaster will
         * already have read this, but this process doesn't know about that.
         */
        LocalProcessControlFile(false);

        RegisterBuiltinShmemCallbacks();

        /*
         * Reload any libraries that were preloaded by the postmaster.  Since we
         * exec'd this process, those libraries didn't come along with us; but we
         * should load them into all child processes to be consistent with the
         * non-EXEC_BACKEND behavior.
         */
        process_shared_preload_libraries();

        /* Restore basic shared memory pointers */
        if !UsedShmemSegAddr.is_null() {
            InitShmemAllocator(UsedShmemSegAddr as *mut PGShmemHeader);
            ShmemCallRequestCallbacks();
        }

        /*
         * Run the appropriate Main function
         */
        (*child_process_kind_of(child_type))
            .main_fn
            .unwrap_unchecked()(startup_data, startup_data_len);
        pg_unreachable(); /* main_fn never returns */
    }

    /*
     * #ifndef WIN32
     * #define write_inheritable_socket(dest, src, childpid) ((*(dest) = (src)), true)
     * #define read_inheritable_socket(dest, src) (*(dest) = *(src))
     * #endif
     *
     * The macro drops its childpid argument unevaluated (save_backend_variables
     * has no childPid outside WIN32), so the function has no such parameter.
     */
    #[cfg(not(windows))]
    #[inline(always)]
    unsafe fn write_inheritable_socket(dest: *mut InheritableSocket, src: pgsocket) -> bool {
        *dest = src;
        true
    }

    #[cfg(not(windows))]
    #[inline(always)]
    unsafe fn read_inheritable_socket(dest: *mut pgsocket, src: *mut InheritableSocket) {
        *dest = *src;
    }

    /* Save critical backend variables into the BackendParameters struct */
    unsafe fn save_backend_variables(
        param: *mut BackendParameters,
        child_slot: c_int,
        client_sock: *const ClientSocket,
        #[cfg(windows)] childProcess: HANDLE,
        #[cfg(windows)] childPid: pid_t,
        startup_data: *const c_void,
        startup_data_len: usize,
    ) -> bool {
        if !client_sock.is_null() {
            memcpy(
                (&raw mut (*param).client_sock).cast::<c_void>(),
                client_sock as *const c_void,
                size_of::<ClientSocket>(),
            );
        } else {
            memset(
                (&raw mut (*param).client_sock).cast::<c_void>(),
                0,
                size_of::<ClientSocket>(),
            );
        }
        #[cfg(not(windows))]
        if !write_inheritable_socket(
            &raw mut (*param).inh_sock,
            if !client_sock.is_null() {
                (*client_sock).sock
            } else {
                PGINVALID_SOCKET
            },
        ) {
            return false;
        }
        #[cfg(windows)]
        if !write_inheritable_socket(
            &raw mut (*param).inh_sock,
            if !client_sock.is_null() {
                (*client_sock).sock
            } else {
                PGINVALID_SOCKET
            },
            childPid,
        ) {
            return false;
        }

        strlcpy(
            (*param).DataDir.as_mut_ptr(),
            DataDir,
            MAXPGPATH as usize as _,
        );

        (*param).MyPMChildSlot = child_slot;

        #[cfg(windows)]
        {
            (*param).ShmemProtectiveRegion = ShmemProtectiveRegion;
        }
        (*param).UsedShmemSegID = UsedShmemSegID;
        (*param).UsedShmemSegAddr = UsedShmemSegAddr;

        #[cfg(USE_INJECTION_POINTS)]
        {
            (*param).ActiveInjectionPoints = ActiveInjectionPoints;
        }

        (*param).ProcGlobal = ProcGlobal;
        (*param).AuxiliaryProcs = AuxiliaryProcs;
        (*param).PreparedXactProcs = PreparedXactProcs;
        (*param).PMSignalState = PMSignalState as *mut PMSignalData;
        (*param).ProcSignal = ProcSignal;

        (*param).PostmasterPid = PostmasterPid;
        (*param).PgStartTime = PgStartTime;
        (*param).PgReloadTime = PgReloadTime;
        (*param).first_syslogger_file_time = first_syslogger_file_time;

        (*param).redirection_done = redirection_done;
        (*param).IsBinaryUpgrade = IsBinaryUpgrade;
        (*param).query_id_enabled = query_id_enabled;
        (*param).max_safe_fds = max_safe_fds;

        (*param).MaxBackends = MaxBackends;
        (*param).num_pmchild_slots = num_pmchild_slots;

        (*param).timing_tsc_frequency_khz = timing_tsc_frequency_khz;

        #[cfg(windows)]
        {
            (*param).PostmasterHandle = PostmasterHandle;
            if !write_duplicated_handle(
                &raw mut (*param).initial_signal_pipe,
                pgwin32_create_signal_listener(childPid),
                childProcess,
            ) {
                return false;
            }
        }
        #[cfg(not(windows))]
        memcpy(
            (&raw mut (*param).postmaster_alive_fds).cast::<c_void>(),
            (&raw const postmaster_alive_fds).cast::<c_void>(),
            size_of::<[c_int; 2]>(),
        );

        /* sizeof(syslogPipe): the variable's, int[2] or HANDLE[2] */
        memcpy(
            (&raw mut (*param).syslogPipe).cast::<c_void>(),
            (&raw const syslogPipe).cast::<c_void>(),
            size_of_pointee(&raw const syslogPipe),
        );

        strlcpy(
            (*param).my_exec_path.as_mut_ptr(),
            (&raw const my_exec_path).cast::<c_char>(),
            MAXPGPATH as usize as _,
        );

        strlcpy(
            (*param).pkglib_path.as_mut_ptr(),
            (&raw const pkglib_path).cast::<c_char>(),
            MAXPGPATH as usize as _,
        );

        (*param).startup_data_len = startup_data_len;
        if startup_data_len > 0 {
            memcpy(
                (&raw mut (*param).startup_data).cast::<c_void>(),
                startup_data,
                startup_data_len,
            );
        }

        return true;
    }

    /*
     * sizeof(x): the size of the type x is declared with (syslogPipe is
     * int[2], or HANDLE[2] on Windows)
     */
    #[inline(always)]
    fn size_of_pointee<T>(_: *const T) -> usize {
        size_of::<T>()
    }

    /*
     * Duplicate a handle for usage in a child process, and write the child
     * process instance of the handle to the parameter file.
     */
    #[cfg(windows)]
    unsafe fn write_duplicated_handle(
        dest: *mut HANDLE,
        src: HANDLE,
        childProcess: HANDLE,
    ) -> bool {
        pg_func!(write_duplicated_handle);

        let mut hChild: HANDLE = INVALID_HANDLE_VALUE;

        if DuplicateHandle(
            GetCurrentProcess(),
            src,
            childProcess,
            &raw mut hChild,
            0,
            TRUE,
            DUPLICATE_CLOSE_SOURCE | DUPLICATE_SAME_ACCESS,
        ) == 0
        {
            ereport!(
                LOG,
                errmsg_internal!(
                    "could not duplicate handle to be written to backend parameter file: error code %lu",
                    GetLastError()
                )
            );
            return false;
        }

        *dest = hChild;
        return true;
    }

    /*
     * Duplicate a socket for usage in a child process, and write the resulting
     * structure to the parameter file.
     * This is required because a number of LSPs (Layered Service Providers) very
     * common on Windows (antivirus, firewalls, download managers etc) break
     * straight socket inheritance.
     */
    #[cfg(windows)]
    unsafe fn write_inheritable_socket(
        dest: *mut InheritableSocket,
        src: SOCKET,
        childpid: pid_t,
    ) -> bool {
        pg_func!(write_inheritable_socket);

        (*dest).origsocket = src;
        if src != 0 && src != PGINVALID_SOCKET {
            /* Actual socket */
            if WSADuplicateSocket(src, childpid as _, &raw mut (*dest).wsainfo) != 0 {
                ereport!(
                    LOG,
                    errmsg!(
                        "could not duplicate socket %d for use in backend: error code %d",
                        src as c_int,
                        WSAGetLastError()
                    )
                );
                return false;
            }
        }
        return true;
    }

    /*
     * Read a duplicate socket structure back, and get the socket descriptor.
     */
    #[cfg(windows)]
    unsafe fn read_inheritable_socket(dest: *mut SOCKET, src: *mut InheritableSocket) {
        let s: SOCKET;

        if (*src).origsocket == PGINVALID_SOCKET || (*src).origsocket == 0 {
            /* Not a real socket! */
            *dest = (*src).origsocket;
        } else {
            /* Actual socket, so create from structure */
            s = WSASocket(
                FROM_PROTOCOL_INFO,
                FROM_PROTOCOL_INFO,
                FROM_PROTOCOL_INFO,
                &raw mut (*src).wsainfo,
                0,
                0,
            );
            if s == INVALID_SOCKET {
                write_stderr!(
                    "could not create inherited socket: error code %d\n",
                    WSAGetLastError()
                );
                exit(1);
            }
            *dest = s;

            /*
             * To make sure we don't get two references to the same socket, close
             * the original one. (This would happen when inheritance actually
             * works..
             */
            closesocket((*src).origsocket);
        }
    }

    unsafe fn read_backend_variables(
        id: *mut c_char,
        startup_data: *mut *mut c_void,
        startup_data_len: *mut usize,
    ) {
        /* uninitialized in the C */
        let mut param = MaybeUninit::<BackendParameters>::zeroed();

        #[cfg(not(windows))]
        {
            /* Non-win32 implementation reads from file */
            let fp: *mut FILE;

            /* Open file */
            fp = AllocateFile(id, PG_BINARY_R.as_ptr());
            if fp.is_null() {
                write_stderr!("could not open backend variables file \"%s\": %m\n", id);
                exit(1);
            }

            if fread(
                param.as_mut_ptr().cast::<c_void>(),
                size_of::<BackendParameters>() as _,
                1,
                fp,
            ) != 1
            {
                write_stderr!(
                    "could not read from backend variables file \"%s\": %m\n",
                    id
                );
                exit(1);
            }

            /* read startup data */
            *startup_data_len = (*param.as_ptr()).startup_data_len;
            if (*param.as_ptr()).startup_data_len > 0 {
                *startup_data = palloc(*startup_data_len);
                if fread(*startup_data, *startup_data_len as _, 1, fp) != 1 {
                    write_stderr!(
                        "could not read startup data from backend variables file \"%s\": %m\n",
                        id
                    );
                    exit(1);
                }
            } else {
                *startup_data = null_mut();
            }

            /* Release file */
            FreeFile(fp);
            if unlink(id) != 0 {
                write_stderr!("could not remove file \"%s\": %m\n", id);
                exit(1);
            }
        }
        #[cfg(windows)]
        {
            /* Win32 version uses mapped file */
            let paramHandle: HANDLE;
            let paramp: *mut BackendParameters;

            #[cfg(target_pointer_width = "64")]
            {
                paramHandle = _atoi64(id) as HANDLE;
            }
            #[cfg(not(target_pointer_width = "64"))]
            {
                paramHandle = atol(id) as HANDLE;
            }
            paramp = MapViewOfFile(paramHandle, FILE_MAP_READ, 0, 0, 0) as *mut BackendParameters;
            if paramp.is_null() {
                write_stderr!(
                    "could not map view of backend variables: error code %lu\n",
                    GetLastError()
                );
                exit(1);
            }

            memcpy(
                param.as_mut_ptr().cast::<c_void>(),
                paramp as *const c_void,
                size_of::<BackendParameters>(),
            );

            /* read startup data */
            *startup_data_len = (*param.as_ptr()).startup_data_len;
            if (*param.as_ptr()).startup_data_len > 0 {
                *startup_data = palloc((*paramp).startup_data_len);
                memcpy(
                    *startup_data,
                    (&raw const (*paramp).startup_data).cast::<c_void>(),
                    (*param.as_ptr()).startup_data_len,
                );
            } else {
                *startup_data = null_mut();
            }

            if UnmapViewOfFile(paramp as *const c_void) == 0 {
                write_stderr!(
                    "could not unmap view of backend variables: error code %lu\n",
                    GetLastError()
                );
                exit(1);
            }

            if CloseHandle(paramHandle) == 0 {
                write_stderr!(
                    "could not close handle to backend parameter variables: error code %lu\n",
                    GetLastError()
                );
                exit(1);
            }
        }

        restore_backend_variables(param.as_mut_ptr());
    }

    /* Restore critical backend variables from the BackendParameters struct */
    unsafe fn restore_backend_variables(param: *mut BackendParameters) {
        if (*param).client_sock.sock != PGINVALID_SOCKET {
            MyClientSocket = MemoryContextAlloc(TopMemoryContext, size_of::<ClientSocket>())
                as *mut ClientSocket;
            memcpy(
                MyClientSocket as *mut c_void,
                (&raw const (*param).client_sock).cast::<c_void>(),
                size_of::<ClientSocket>(),
            );
            read_inheritable_socket(&raw mut (*MyClientSocket).sock, &raw mut (*param).inh_sock);
        }

        SetDataDir((*param).DataDir.as_ptr());

        MyPMChildSlot = (*param).MyPMChildSlot;

        #[cfg(windows)]
        {
            ShmemProtectiveRegion = (*param).ShmemProtectiveRegion;
        }
        UsedShmemSegID = (*param).UsedShmemSegID;
        UsedShmemSegAddr = (*param).UsedShmemSegAddr;

        #[cfg(USE_INJECTION_POINTS)]
        {
            ActiveInjectionPoints = (*param).ActiveInjectionPoints;
        }

        ProcGlobal = (*param).ProcGlobal;
        AuxiliaryProcs = (*param).AuxiliaryProcs;
        PreparedXactProcs = (*param).PreparedXactProcs;
        PMSignalState = (*param).PMSignalState as _;
        ProcSignal = (*param).ProcSignal;

        PostmasterPid = (*param).PostmasterPid;
        PgStartTime = (*param).PgStartTime;
        PgReloadTime = (*param).PgReloadTime;
        first_syslogger_file_time = (*param).first_syslogger_file_time;

        redirection_done = (*param).redirection_done;
        IsBinaryUpgrade = (*param).IsBinaryUpgrade;
        query_id_enabled = (*param).query_id_enabled;
        max_safe_fds = (*param).max_safe_fds;

        MaxBackends = (*param).MaxBackends;
        num_pmchild_slots = (*param).num_pmchild_slots;

        timing_tsc_frequency_khz = (*param).timing_tsc_frequency_khz;

        /* Re-run logic usually done by assign_timing_clock_source */
        pg_initialize_timing();
        pg_set_timing_clock_source(timing_clock_source as TimingClockSourceType);

        #[cfg(windows)]
        {
            PostmasterHandle = (*param).PostmasterHandle;
            pgwin32_initial_signal_pipe = (*param).initial_signal_pipe;
        }
        #[cfg(not(windows))]
        memcpy(
            (&raw mut postmaster_alive_fds).cast::<c_void>(),
            (&raw const (*param).postmaster_alive_fds).cast::<c_void>(),
            size_of::<[c_int; 2]>(),
        );

        memcpy(
            (&raw mut syslogPipe).cast::<c_void>(),
            (&raw const (*param).syslogPipe).cast::<c_void>(),
            size_of_pointee(&raw const syslogPipe),
        );

        strlcpy(
            (&raw mut my_exec_path).cast::<c_char>(),
            (*param).my_exec_path.as_ptr(),
            MAXPGPATH as usize as _,
        );

        strlcpy(
            (&raw mut pkglib_path).cast::<c_char>(),
            (*param).pkglib_path.as_ptr(),
            MAXPGPATH as usize as _,
        );

        /*
         * We need to restore fd.c's counts of externally-opened FDs; to avoid
         * confusion, be sure to do this after restoring max_safe_fds.  (Note:
         * BackendInitialize will handle this for (*client_sock)->sock.)
         */
        #[cfg(not(windows))]
        {
            if postmaster_alive_fds[0] >= 0 {
                ReserveExternalFD();
            }
            if postmaster_alive_fds[1] >= 0 {
                ReserveExternalFD();
            }
        }
    }
}
