/*-------------------------------------------------------------------------
 *
 * shell_archive.rs
 *
 * This archiving function uses a user-specified shell command (the
 * archive_command GUC) to copy write-ahead log files.  It is used as the
 * default, but other modules may define their own custom archiving logic.
 *
 * Copyright (c) 2022-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/backend/archive/shell_archive.rs
 *
 * Ported from shell_archive.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int};
use core::ptr::null_mut;

use pg_sys::libc::{WEXITSTATUS, WIFEXITED, WIFSIGNALED, WTERMSIG, fflush};
use pg_sys::*;

pg_check_decl!(shell_archive_init());

/*
 * shell_archive_configured, shell_archive_file and shell_archive_shutdown are
 * static in the C, but are called through the function pointers of the
 * table below, so they have the C ABI.
 */
static shell_archive_callbacks: ArchiveModuleCallbacks = ArchiveModuleCallbacks {
    startup_cb: None,
    check_configured_cb: Some(shell_archive_configured),
    archive_file_cb: Some(shell_archive_file),
    shutdown_cb: Some(shell_archive_shutdown),
};

#[unsafe(no_mangle)]
pub unsafe extern "C" fn shell_archive_init() -> *const ArchiveModuleCallbacks {
    &raw const shell_archive_callbacks
}

#[allow(unused_variables)]
unsafe extern "C" fn shell_archive_configured(state: *mut ArchiveModuleState) -> bool {
    if *XLogArchiveCommand.add(0) != b'\0' as c_char {
        return true;
    }

    arch_module_check_errdetail!("\"%s\" is not set.", c"archive_command".as_ptr());
    false
}

#[allow(unused_variables)]
unsafe extern "C" fn shell_archive_file(
    state: *mut ArchiveModuleState,
    file: *const c_char,
    path: *const c_char,
) -> bool {
    pg_func!(shell_archive_file);

    let xlogarchcmd: *mut c_char;
    let mut nativePath: *mut c_char = null_mut();
    let rc: c_int;

    if !path.is_null() {
        nativePath = pstrdup(path);
        make_native_path(nativePath);
    }

    xlogarchcmd = replace_percent_placeholders(
        XLogArchiveCommand,
        c"archive_command".as_ptr(),
        c"fp".as_ptr(),
        file,
        nativePath,
    );

    ereport!(
        DEBUG3,
        errmsg_internal!("executing archive command \"%s\"", xlogarchcmd)
    );

    fflush(null_mut());
    pgstat_report_wait_start(WAIT_EVENT_ARCHIVE_COMMAND);
    rc = system(xlogarchcmd);
    pgstat_report_wait_end();

    if rc != 0 {
        /*
         * If either the shell itself, or a called command, died on a signal,
         * abort the archiver.  We do this because system() ignores SIGINT and
         * SIGQUIT while waiting; so a signal is very likely something that
         * should have interrupted us too.  Also die if the shell got a hard
         * "command not found" type of error.  If we overreact it's no big
         * deal, the postmaster will just start the archiver again.
         */
        let lev: c_int = if wait_result_is_any_signal(rc, true) {
            FATAL
        } else {
            LOG
        };

        if WIFEXITED(rc) != 0 {
            ereport!(
                lev,
                errmsg!("archive command failed with exit code %d", WEXITSTATUS(rc)),
                errdetail!("The failed archive command was: %s", xlogarchcmd)
            );
        } else if WIFSIGNALED(rc) != 0 {
            #[cfg(windows)]
            ereport!(
                lev,
                errmsg!(
                    "archive command was terminated by exception 0x%X",
                    WTERMSIG(rc)
                ),
                errhint!(
                    "See C include file \"ntstatus.h\" for a description of the hexadecimal value."
                ),
                errdetail!("The failed archive command was: %s", xlogarchcmd)
            );
            #[cfg(not(windows))]
            ereport!(
                lev,
                errmsg!(
                    "archive command was terminated by signal %d: %s",
                    WTERMSIG(rc),
                    pg_strsignal(WTERMSIG(rc))
                ),
                errdetail!("The failed archive command was: %s", xlogarchcmd)
            );
        } else {
            ereport!(
                lev,
                errmsg!("archive command exited with unrecognized status %d", rc),
                errdetail!("The failed archive command was: %s", xlogarchcmd)
            );
        }
        pfree(xlogarchcmd.cast());

        return false;
    }
    pfree(xlogarchcmd.cast());

    elog!(DEBUG1, "archived write-ahead log file \"%s\"", file);
    true
}

#[allow(unused_variables)]
unsafe extern "C" fn shell_archive_shutdown(state: *mut ArchiveModuleState) {
    pg_func!(shell_archive_shutdown);

    elog!(DEBUG1, "archiver process shutting down");
}
