/*-------------------------------------------------------------------------
 *
 * exec.rs
 *		Functions for finding and validating executable files
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/common/exec.rs
 *
 * Ported from exec.c.  The C file stays in the tree for the frontend
 * programs that compile it (port/DECISIONS.md, 3); the server links
 * this port.
 *
 * #ifdef EXEC_BACKEND, ENABLE_NLS, HAVE_SYS_PERSONALITY_H and
 * HAVE_SYS_PROCCTL_H are cfgs of the same names (src/pg_sys/config_cfgs.rs);
 * #ifdef WIN32 is #[cfg(windows)], and !defined(_MSC_VER) inside it is
 * #[cfg(target_env = "gnu")] (mingw).  pg_sys has no declarations of the
 * Windows API, nor of FreeBSD's procctl(), so a Windows build, or a FreeBSD
 * build with EXEC_BACKEND, fails to compile in that code until they are
 * added.
 *
 *-------------------------------------------------------------------------
 */

/*
 * On macOS, "man realpath" avers:
 *    Defining _DARWIN_C_SOURCE or _DARWIN_BETTER_REALPATH before including
 *    stdlib.h will cause the provided implementation of realpath() to use
 *    F_GETPATH from fcntl(2) to discover the path.
 * This should be harmless everywhere else.
 */
/*
 * #define _DARWIN_BETTER_REALPATH: the bindings of realpath() come from
 * <stdlib.h> as the server's C sees it (src/pg_sys/system_headers.h), and
 * there, without _POSIX_C_SOURCE, macOS's header gives it the same link name
 * as _DARWIN_BETTER_REALPATH does: `realpath$DARWIN_EXTSN`.
 */

// FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).

use core::ffi::{c_char, c_int, c_void};
use core::mem::{MaybeUninit, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{EPERM, S_ISDIR, S_ISREG, errno, fflush, strcmp, strlen};
use pg_sys::*;

pg_check_decl!(validate_exec(_));
pg_check_decl!(find_my_exec(_, _));
pg_check_decl!(find_other_exec(_, _, _, _));
pg_check_decl!(pipe_read_line(_));
pg_check_decl!(pclose_check(_));
pg_check_decl!(set_pglocale_pgservice(_, _));
#[cfg(EXEC_BACKEND)]
pg_check_decl!(pg_disable_aslr());

/* Inhibit mingw CRT's auto-globbing of command line arguments */
#[cfg(all(windows, target_env = "gnu"))]
#[unsafe(no_mangle)]
pub static mut _CRT_glob: c_int = 0; /* 0 turns off globbing; 1 turns it on */

/*
 * Hacky solution to allow expressing both frontend and backend error reports
 * in one macro call.  First argument of log_error is an errcode() call of
 * some sort (ignored if FRONTEND); the rest are errmsg_internal() arguments,
 * i.e. message string and any parameters for it.
 *
 * Caller must provide the gettext wrapper around the message string, if
 * appropriate, so that it gets translated in the FRONTEND case; this
 * motivates using errmsg_internal() not errmsg().  We handle appending a
 * newline, if needed, inside the macro, so that there's only one translatable
 * string per call not two.
 */
/*
 * #define log_error(errcodefn, ...) \
 *	ereport(LOG, (errcodefn, errmsg_internal(__VA_ARGS__)))
 */
macro_rules! log_error {
    ($errcodefn:expr, $($args:tt)+) => {
        ereport!(LOG, $errcodefn, errmsg_internal!($($args)+))
    };
}
// FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).

/*
 * static int	normalize_exec_path(char *path);
 * static char *pg_realpath(const char *fname);
 *
 * #ifdef WIN32
 * static BOOL GetTokenUser(HANDLE hToken, PTOKEN_USER *ppTokenUser);
 * #endif
 */

/*
 * validate_exec -- validate "path" as an executable file
 *
 * returns 0 if the file is found and no error is encountered.
 *		  -1 if the regular file "path" does not exist or cannot be executed.
 *		  -2 if the file is otherwise valid but cannot be read.
 * in the failure cases, errno is set appropriately
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn validate_exec(path: *const c_char) -> c_int {
    #[cfg(windows)]
    let mut path = path;
    let mut buf: MaybeUninit<stat> = MaybeUninit::uninit();
    let is_r: c_int;
    let is_x: c_int;

    #[cfg(windows)]
    let mut path_exe: [c_char; MAXPGPATH as usize + c".exe".count_bytes()] =
        [0; MAXPGPATH as usize + c".exe".count_bytes()];

    /* Win32 requires a .exe suffix for stat() */
    #[cfg(windows)]
    if strlen(path) < strlen(c".exe".as_ptr())
        || pg_strcasecmp(
            path.add(strlen(path)).sub(strlen(c".exe".as_ptr())),
            c".exe".as_ptr(),
        ) != 0
    {
        strlcpy(
            path_exe.as_mut_ptr(),
            path,
            (size_of::<[c_char; MAXPGPATH as usize + c".exe".count_bytes()]>() - 4) as _,
        );
        strcat(path_exe.as_mut_ptr(), c".exe".as_ptr());
        path = path_exe.as_ptr();
    }

    /*
     * Ensure that the file exists and is a regular file.
     *
     * XXX if you have a broken system where stat() looks at the symlink
     * instead of the underlying file, you lose.
     */
    if stat(path, buf.as_mut_ptr()) < 0 {
        return -1;
    }

    if S_ISREG((*buf.as_ptr()).st_mode) == 0 {
        /*
         * POSIX offers no errno code that's simply "not a regular file".  If
         * it's a directory we can use EISDIR.  Otherwise, it's most likely a
         * device special file, and EPERM (Operation not permitted) isn't too
         * horribly off base.
         */
        *errno() = if S_ISDIR((*buf.as_ptr()).st_mode) != 0 {
            EISDIR as c_int
        } else {
            EPERM
        };
        return -1;
    }

    /*
     * Ensure that the file is both executable and readable (required for
     * dynamic loading).
     */
    #[cfg(not(windows))]
    {
        is_r = (access(path, R_OK as c_int) == 0) as c_int;
        is_x = (access(path, X_OK as c_int) == 0) as c_int;
        /* access() will set errno if it returns -1 */
    }
    #[cfg(windows)]
    {
        is_r = ((*buf.as_ptr()).st_mode & S_IRUSR) as c_int;
        is_x = ((*buf.as_ptr()).st_mode & S_IXUSR) as c_int;
        *errno() = EACCES; /* appropriate thing if we return nonzero */
    }
    if is_x != 0 {
        if is_r != 0 { 0 } else { -2 }
    } else {
        -1
    }
}

/*
 * find_my_exec -- find an absolute path to this program's executable
 *
 *	argv0 is the name passed on the command line
 *	retpath is the output area (must be of size MAXPGPATH)
 *	Returns 0 if OK, -1 if error.
 *
 * The reason we have to work so hard to find an absolute path is that
 * on some platforms we can't do dynamic loading unless we know the
 * executable's location.  Also, we need an absolute path not a relative
 * path because we may later change working directory.  Finally, we want
 * a true path not a symlink location, so that we can locate other files
 * that are part of our installation relative to the executable.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn find_my_exec(argv0: *const c_char, retpath: *mut c_char) -> c_int {
    pg_func!(find_my_exec);
    let path: *mut c_char;

    /*
     * If argv0 contains a separator, then PATH wasn't used.
     */
    strlcpy(retpath, argv0, MAXPGPATH as _);
    if !first_dir_separator(retpath).is_null() {
        if validate_exec(retpath) == 0 {
            return normalize_exec_path(retpath);
        }

        log_error!(
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            _("invalid binary \"%s\": %m"),
            retpath
        );
        return -1;
    }

    /* Win32 checks the current directory first for names without slashes */
    #[cfg(windows)]
    if validate_exec(retpath) == 0 {
        return normalize_exec_path(retpath);
    }

    /*
     * Since no explicit path was supplied, the user must have been relying on
     * PATH.  We'll search the same PATH.
     */
    path = getenv(c"PATH".as_ptr());
    if !path.is_null() && *path != 0 {
        let mut startp: *mut c_char = null_mut();
        let mut endp: *mut c_char = null_mut();

        loop {
            if startp.is_null() {
                startp = path;
            } else {
                startp = endp.offset(1);
            }

            endp = first_path_var_separator(startp);
            if endp.is_null() {
                endp = startp.add(strlen(startp)); /* point to end */
            }

            strlcpy(
                retpath,
                startp,
                Min(endp.offset_from(startp) + 1, MAXPGPATH as isize) as _,
            );

            join_path_components(retpath, retpath, argv0);
            canonicalize_path(retpath);

            match validate_exec(retpath) {
                0 => {
                    /* found ok */
                    return normalize_exec_path(retpath);
                }
                -1 => { /* wasn't even a candidate, keep looking */ }
                -2 => {
                    /* found but disqualified */
                    log_error!(
                        errcode(ERRCODE_WRONG_OBJECT_TYPE),
                        _("could not read binary \"%s\": %m"),
                        retpath
                    );
                }
                _ => {}
            }
            if *endp == 0 {
                break;
            }
        }
    }

    log_error!(
        errcode(ERRCODE_UNDEFINED_FILE),
        _("could not find a \"%s\" to execute"),
        argv0
    );
    -1
}

/*
 * normalize_exec_path - resolve symlinks and convert to absolute path
 *
 * Given a path that refers to an executable, chase through any symlinks
 * to find the real file location; then convert that to an absolute path.
 *
 * On success, replaces the contents of "path" with the absolute path.
 * ("path" is assumed to be of size MAXPGPATH.)
 * Returns 0 if OK, -1 if error.
 */
unsafe fn normalize_exec_path(path: *mut c_char) -> c_int {
    pg_func!(normalize_exec_path);
    /*
     * We used to do a lot of work ourselves here, but now we just let
     * realpath(3) do all the heavy lifting.
     */
    let abspath: *mut c_char = pg_realpath(path);

    if abspath.is_null() {
        log_error!(
            errcode_for_file_access(),
            _("could not resolve path \"%s\" to absolute form: %m"),
            path
        );
        return -1;
    }
    strlcpy(path, abspath, MAXPGPATH as _);
    free(abspath as *mut c_void);

    /* On Windows, be sure to convert '\' to '/' */
    #[cfg(windows)]
    canonicalize_path(path);

    0
}

/*
 * pg_realpath() - realpath(3) with POSIX.1-2008 semantics
 *
 * This is equivalent to realpath(fname, NULL), in that it returns a
 * malloc'd buffer containing the absolute path equivalent to fname.
 * On error, returns NULL with errno set.
 *
 * On Windows, what you get is spelled per platform conventions,
 * so you probably want to apply canonicalize_path() to the result.
 *
 * For now, this is needed only here so mark it static.  If you choose to
 * move it into its own file, move the _DARWIN_BETTER_REALPATH #define too!
 */
unsafe fn pg_realpath(fname: *const c_char) -> *mut c_char {
    let path: *mut c_char;

    #[cfg(not(windows))]
    {
        path = realpath(fname, null_mut());
    }
    /* WIN32 */
    #[cfg(windows)]
    {
        /*
         * Microsoft is resolutely non-POSIX, but _fullpath() does the same thing.
         * The documentation claims it reports errors by setting errno, which is a
         * bit surprising for Microsoft, but we'll believe that until it's proven
         * wrong.  Clear errno first, though, so we can at least tell if a failure
         * occurs and doesn't set it.
         */
        *errno() = 0;
        path = _fullpath(null_mut(), fname, 0);
    }

    path
}

/*
 * Find another program in our binary's directory,
 * then make sure it is the proper version.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn find_other_exec(
    argv0: *const c_char,
    target: *const c_char,
    versionstr: *const c_char,
    retpath: *mut c_char,
) -> c_int {
    let mut cmd: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize]; /* uninitialized in the C */
    let line: *mut c_char;

    if find_my_exec(argv0, retpath) < 0 {
        return -1;
    }

    /* Trim off program name and keep just directory */
    *last_dir_separator(retpath) = b'\0' as c_char;
    canonicalize_path(retpath);

    /* Now append the other program's name */
    snprintf!(
        retpath.add(strlen(retpath)),
        (MAXPGPATH as usize).wrapping_sub(strlen(retpath)),
        "/%s%s",
        target,
        EXE.as_ptr()
    );

    if validate_exec(retpath) != 0 {
        return -1;
    }

    snprintf!(
        cmd.as_mut_ptr(),
        size_of::<[c_char; MAXPGPATH as usize]>(),
        "\"%s\" -V",
        retpath
    );

    line = pipe_read_line(cmd.as_mut_ptr());
    if line.is_null() {
        return -1;
    }

    if strcmp(line, versionstr) != 0 {
        pfree(line as *mut c_void);
        return -2;
    }

    pfree(line as *mut c_void);
    0
}

/*
 * Execute a command in a pipe and read the first line from it. The returned
 * string is palloc'd (malloc'd in frontend code), the caller is responsible
 * for freeing.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pipe_read_line(cmd: *mut c_char) -> *mut c_char {
    pg_func!(pipe_read_line);
    let pipe_cmd: *mut FILE;
    let line: *mut c_char;

    fflush(null_mut());

    *errno() = 0;
    pipe_cmd = popen(cmd, c"r".as_ptr());
    if pipe_cmd.is_null() {
        log_error!(
            errcode(ERRCODE_SYSTEM_ERROR),
            _("could not execute command \"%s\": %m"),
            cmd
        );
        return null_mut();
    }

    /* Make sure popen() didn't change errno */
    *errno() = 0;
    line = pg_get_line(pipe_cmd, null_mut());

    if line.is_null() {
        if ferror(pipe_cmd) != 0 {
            log_error!(
                errcode_for_file_access(),
                _("could not read from command \"%s\": %m"),
                cmd
            );
        } else {
            log_error!(
                errcode(ERRCODE_NO_DATA),
                _("no data was returned by command \"%s\""),
                cmd
            );
        }
    }

    let _ = pclose_check(pipe_cmd);

    line
}

/*
 * pclose() plus useful error reporting
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pclose_check(stream: *mut FILE) -> c_int {
    pg_func!(pclose_check);
    let exitstatus: c_int;
    let reason: *mut c_char;

    exitstatus = pclose(stream);

    if exitstatus == 0 {
        return 0; /* all is well */
    }

    if exitstatus == -1 {
        /* pclose() itself failed, and hopefully set errno */
        log_error!(
            errcode(ERRCODE_SYSTEM_ERROR),
            _("%s() failed: %m"),
            c"pclose".as_ptr()
        );
    } else {
        reason = wait_result_to_str(exitstatus);
        log_error!(errcode(ERRCODE_SYSTEM_ERROR), "%s", reason);
        pfree(reason as *mut c_void);
    }
    exitstatus
}

/* PG_TEXTDOMAIN("postgres"): ("postgres" "-" PG_MAJORVERSION), written out */
const PG_TEXTDOMAIN_postgres: &core::ffi::CStr = c"postgres-19";

/* ... and checked against PG_MAJORVERSION */
const _: () = {
    let full = PG_TEXTDOMAIN_postgres.to_bytes();
    let prefix = b"postgres-";
    let major = PG_MAJORVERSION.to_bytes();
    assert!(full.len() == prefix.len() + major.len());
    let mut i = 0;
    while i < prefix.len() {
        assert!(full[i] == prefix[i]);
        i += 1;
    }
    let mut j = 0;
    while j < major.len() {
        assert!(full[prefix.len() + j] == major[j]);
        j += 1;
    }
};

/*
 *	set_pglocale_pgservice
 *
 *	Set application-specific locale and service directory
 *
 *	This function takes the value of argv[0] rather than a full path.
 *
 * (You may be wondering why this is in exec.c.  It requires this module's
 * services and doesn't introduce any new dependencies, so this seems as
 * good as anyplace.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn set_pglocale_pgservice(argv0: *const c_char, app: *const c_char) {
    let mut path: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize]; /* uninitialized in the C */
    let mut my_exec_path_: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize]; /* uninitialized in the C */
    /* my_exec_path_ is the C's my_exec_path: `my_exec_path` is a static of pg_sys */

    /* don't set LC_ALL in the backend */
    if strcmp(app, PG_TEXTDOMAIN_postgres.as_ptr()) != 0 {
        setlocale(LC_ALL as c_int, c"".as_ptr());

        /*
         * One could make a case for reproducing here PostmasterMain()'s test
         * for whether the process is multithreaded.  Unlike the postmaster,
         * no frontend program calls sigprocmask() or otherwise provides for
         * mutual exclusion between signal handlers.  While frontends using
         * fork(), if multithreaded, are formally exposed to undefined
         * behavior, we have not witnessed a concrete bug.  Therefore,
         * complaining about multithreading here may be mere pedantry.
         */
    }

    if find_my_exec(argv0, my_exec_path_.as_mut_ptr()) < 0 {
        return;
    }

    #[cfg(ENABLE_NLS)]
    {
        get_locale_path(my_exec_path_.as_ptr(), path.as_mut_ptr());
        bindtextdomain(app, path.as_ptr());
        textdomain(app);
        /* set for libpq to use, but don't override existing setting */
        setenv(c"PGLOCALEDIR".as_ptr(), path.as_ptr(), 0);
    }

    if getenv(c"PGSYSCONFDIR".as_ptr()).is_null() {
        get_etc_path(my_exec_path_.as_ptr(), path.as_mut_ptr());
        /* set for libpq to use */
        setenv(c"PGSYSCONFDIR".as_ptr(), path.as_ptr(), 0);
    }
}

/*
 * For the benefit of PostgreSQL developers testing EXEC_BACKEND on Unix
 * systems (code paths normally exercised only on Windows), provide a way to
 * disable address space layout randomization, if we know how on this platform.
 * Otherwise, backends may fail to attach to shared memory at the fixed address
 * chosen by the postmaster.  (See also the macOS-specific hack in
 * sysv_shmem.c.)
 */
#[cfg(EXEC_BACKEND)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_disable_aslr() -> c_int {
    #[cfg(HAVE_SYS_PERSONALITY_H)]
    {
        personality(ADDR_NO_RANDOMIZE as _)
    }
    /*
     * #elif defined(HAVE_SYS_PROCCTL_H) && defined(PROC_ASLR_FORCE_DISABLE):
     * PROC_ASLR_FORCE_DISABLE is a macro of FreeBSD's <sys/procctl.h> (13.0
     * and later), which no cfg can test; this arm takes it as defined.
     */
    #[cfg(all(not(HAVE_SYS_PERSONALITY_H), HAVE_SYS_PROCCTL_H))]
    {
        let mut data: c_int = PROC_ASLR_FORCE_DISABLE as c_int;

        procctl(
            P_PID,
            0,
            PROC_ASLR_CTL as c_int,
            (&raw mut data) as *mut c_void,
        )
    }
    #[cfg(not(any(HAVE_SYS_PERSONALITY_H, HAVE_SYS_PROCCTL_H)))]
    {
        *errno() = ENOSYS as c_int;
        -1
    }
}

/*
 * AddUserToTokenDacl(HANDLE hToken)
 *
 * This function adds the current user account to the restricted
 * token used when we create a restricted process.
 *
 * This is required because of some security changes in Windows
 * that appeared in patches to XP/2K3 and in Vista/2008.
 *
 * On these machines, the Administrator account is not included in
 * the default DACL - you just get Administrators + System. For
 * regular users you get User + System. Because we strip Administrators
 * when we create the restricted token, we are left with only System
 * in the DACL which leads to access denied errors for later CreatePipe()
 * and CreateProcess() calls when running as Administrator.
 *
 * This function fixes this problem by modifying the DACL of the
 * token the process will use, and explicitly re-adding the current
 * user account.  This is still secure because the Administrator account
 * inherits its privileges from the Administrators group - it doesn't
 * have any of its own.
 */
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AddUserToTokenDacl(hToken: HANDLE) -> BOOL {
    pg_func!(AddUserToTokenDacl);
    let mut i: c_int;
    let mut asi: MaybeUninit<ACL_SIZE_INFORMATION> = MaybeUninit::uninit();
    let mut pace: *mut ACCESS_ALLOWED_ACE = null_mut(); /* uninitialized in the C */
    let dwNewAclSize: DWORD;
    let mut dwSize: DWORD = 0;
    let dwTokenInfoLength: DWORD = 0;
    let mut pacl: PACL = null_mut();
    let mut pTokenUser: PTOKEN_USER = null_mut();
    let mut tddNew: MaybeUninit<TOKEN_DEFAULT_DACL> = MaybeUninit::uninit();
    let mut ptdd: *mut TOKEN_DEFAULT_DACL = null_mut();
    let tic: TOKEN_INFORMATION_CLASS = TokenDefaultDacl;
    let mut ret: BOOL = FALSE;

    'cleanup: {
        /* Figure out the buffer size for the DACL info */
        if GetTokenInformation(
            hToken,
            tic,
            null_mut::<c_void>() as LPVOID,
            dwTokenInfoLength,
            &raw mut dwSize,
        ) == 0
        {
            if GetLastError() == ERROR_INSUFFICIENT_BUFFER {
                ptdd = LocalAlloc(LPTR, dwSize as _) as *mut TOKEN_DEFAULT_DACL;
                if ptdd.is_null() {
                    log_error!(errcode(ERRCODE_OUT_OF_MEMORY), _("out of memory"));
                    break 'cleanup;
                }

                if GetTokenInformation(hToken, tic, ptdd as LPVOID, dwSize, &raw mut dwSize) == 0 {
                    log_error!(
                        errcode(ERRCODE_SYSTEM_ERROR),
                        "could not get token information: error code %lu",
                        GetLastError()
                    );
                    break 'cleanup;
                }
            } else {
                log_error!(
                    errcode(ERRCODE_SYSTEM_ERROR),
                    "could not get token information buffer size: error code %lu",
                    GetLastError()
                );
                break 'cleanup;
            }
        }

        /* Get the ACL info */
        if GetAclInformation(
            (*ptdd).DefaultDacl,
            asi.as_mut_ptr() as LPVOID,
            size_of::<ACL_SIZE_INFORMATION>() as DWORD,
            AclSizeInformation,
        ) == 0
        {
            log_error!(
                errcode(ERRCODE_SYSTEM_ERROR),
                "could not get ACL information: error code %lu",
                GetLastError()
            );
            break 'cleanup;
        }

        /* Get the current user SID */
        if GetTokenUser(hToken, &raw mut pTokenUser) == 0 {
            break 'cleanup; /* callee printed a message */
        }

        /* Figure out the size of the new ACL */
        dwNewAclSize = (*asi.as_ptr())
            .AclBytesInUse
            .wrapping_add(size_of::<ACCESS_ALLOWED_ACE>() as DWORD)
            .wrapping_add(GetLengthSid((*pTokenUser).User.Sid))
            .wrapping_sub(size_of::<DWORD>() as DWORD);

        /* Allocate the ACL buffer & initialize it */
        pacl = LocalAlloc(LPTR, dwNewAclSize as _) as PACL;
        if pacl.is_null() {
            log_error!(errcode(ERRCODE_OUT_OF_MEMORY), _("out of memory"));
            break 'cleanup;
        }

        if InitializeAcl(pacl, dwNewAclSize, ACL_REVISION) == 0 {
            log_error!(
                errcode(ERRCODE_SYSTEM_ERROR),
                "could not initialize ACL: error code %lu",
                GetLastError()
            );
            break 'cleanup;
        }

        /* Loop through the existing ACEs, and build the new ACL */
        i = 0;
        while i < (*asi.as_ptr()).AceCount as c_int {
            if GetAce(
                (*ptdd).DefaultDacl,
                i as DWORD,
                (&raw mut pace) as *mut LPVOID,
            ) == 0
            {
                log_error!(
                    errcode(ERRCODE_SYSTEM_ERROR),
                    "could not get ACE: error code %lu",
                    GetLastError()
                );
                break 'cleanup;
            }

            if AddAce(
                pacl,
                ACL_REVISION,
                MAXDWORD,
                pace as LPVOID,
                (*(pace as PACE_HEADER)).AceSize as DWORD,
            ) == 0
            {
                log_error!(
                    errcode(ERRCODE_SYSTEM_ERROR),
                    "could not add ACE: error code %lu",
                    GetLastError()
                );
                break 'cleanup;
            }
            i += 1;
        }

        /* Add the new ACE for the current user */
        if AddAccessAllowedAceEx(
            pacl,
            ACL_REVISION,
            OBJECT_INHERIT_ACE,
            GENERIC_ALL,
            (*pTokenUser).User.Sid,
        ) == 0
        {
            log_error!(
                errcode(ERRCODE_SYSTEM_ERROR),
                "could not add access allowed ACE: error code %lu",
                GetLastError()
            );
            break 'cleanup;
        }

        /* Set the new DACL in the token */
        (*tddNew.as_mut_ptr()).DefaultDacl = pacl;

        if SetTokenInformation(hToken, tic, tddNew.as_mut_ptr() as LPVOID, dwNewAclSize) == 0 {
            log_error!(
                errcode(ERRCODE_SYSTEM_ERROR),
                "could not set token information: error code %lu",
                GetLastError()
            );
            break 'cleanup;
        }

        ret = TRUE;
    }

    /* cleanup: */
    if !pTokenUser.is_null() {
        LocalFree(pTokenUser as HLOCAL);
    }

    if !pacl.is_null() {
        LocalFree(pacl as HLOCAL);
    }

    if !ptdd.is_null() {
        LocalFree(ptdd as HLOCAL);
    }

    ret
}

/*
 * GetTokenUser(HANDLE hToken, PTOKEN_USER *ppTokenUser)
 *
 * Get the users token information from a process token.
 *
 * The caller of this function is responsible for calling LocalFree() on the
 * returned TOKEN_USER memory.
 */
#[cfg(windows)]
unsafe fn GetTokenUser(hToken: HANDLE, ppTokenUser: *mut PTOKEN_USER) -> BOOL {
    pg_func!(GetTokenUser);
    let mut dwLength: DWORD = 0; /* uninitialized in the C */

    *ppTokenUser = null_mut();

    if GetTokenInformation(hToken, TokenUser, null_mut(), 0, &raw mut dwLength) == 0 {
        if GetLastError() == ERROR_INSUFFICIENT_BUFFER {
            *ppTokenUser = LocalAlloc(LPTR, dwLength as _) as PTOKEN_USER;

            if (*ppTokenUser).is_null() {
                log_error!(errcode(ERRCODE_OUT_OF_MEMORY), _("out of memory"));
                return FALSE;
            }
        } else {
            log_error!(
                errcode(ERRCODE_SYSTEM_ERROR),
                "could not get token information buffer size: error code %lu",
                GetLastError()
            );
            return FALSE;
        }
    }

    if GetTokenInformation(
        hToken,
        TokenUser,
        *ppTokenUser as LPVOID,
        dwLength,
        &raw mut dwLength,
    ) == 0
    {
        LocalFree(*ppTokenUser as HLOCAL);
        *ppTokenUser = null_mut();

        log_error!(
            errcode(ERRCODE_SYSTEM_ERROR),
            "could not get token information: error code %lu",
            GetLastError()
        );
        return FALSE;
    }

    /* Memory in *ppTokenUser is LocalFree():d by the caller */
    TRUE
}
