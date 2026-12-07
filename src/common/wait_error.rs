/*-------------------------------------------------------------------------
 *
 * wait_error.rs
 *		Convert a wait/waitpid(2) result code to a human-readable string
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/common/wait_error.rs
 *
 * Ported from wait_error.c.  The C file stays in the tree for the frontend
 * programs that compile it (port/DECISIONS.md, 3); the server links
 * this port.
 *
 * #if defined(WIN32) is #[cfg(windows)].
 *
 *-------------------------------------------------------------------------
 */

// FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).

use core::ffi::{c_char, c_int};
use core::mem::size_of;

use pg_sys::libc::{WEXITSTATUS, WIFEXITED, WIFSIGNALED, WTERMSIG};
use pg_sys::*;

pg_check_decl!(wait_result_to_str(_));
pg_check_decl!(wait_result_is_signal(_, _));
pg_check_decl!(wait_result_is_any_signal(_, _));
pg_check_decl!(wait_result_to_exit_code(_));

/*
 * Return a human-readable string explaining the reason a child process
 * terminated. The argument is a return code returned by wait(2) or
 * waitpid(2), which also applies to pclose(3) and system(3). The result is a
 * translated, palloc'd or malloc'd string.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wait_result_to_str(exitstatus: c_int) -> *mut c_char {
    let mut str: [c_char; 512] = [0; 512]; /* uninitialized in the C */

    /*
     * To simplify using this after pclose() and system(), handle status -1
     * first.  In that case, there is no wait result but some error indicated
     * by errno.
     */
    if exitstatus == -1 {
        snprintf!(str.as_mut_ptr(), size_of::<[c_char; 512]>(), "%m");
    } else if WIFEXITED(exitstatus) != 0 {
        /*
         * Give more specific error message for some common exit codes that
         * have a special meaning in shells.
         */
        match WEXITSTATUS(exitstatus) {
            126 => {
                snprintf!(
                    str.as_mut_ptr(),
                    size_of::<[c_char; 512]>(),
                    _("command not executable")
                );
            }

            127 => {
                snprintf!(
                    str.as_mut_ptr(),
                    size_of::<[c_char; 512]>(),
                    _("command not found")
                );
            }

            _ => {
                snprintf!(
                    str.as_mut_ptr(),
                    size_of::<[c_char; 512]>(),
                    _("child process exited with exit code %d"),
                    WEXITSTATUS(exitstatus)
                );
            }
        }
    } else if WIFSIGNALED(exitstatus) != 0 {
        #[cfg(windows)]
        snprintf!(
            str.as_mut_ptr(),
            size_of::<[c_char; 512]>(),
            _("child process was terminated by exception 0x%X"),
            WTERMSIG(exitstatus)
        );
        #[cfg(not(windows))]
        snprintf!(
            str.as_mut_ptr(),
            size_of::<[c_char; 512]>(),
            _("child process was terminated by signal %d: %s"),
            WTERMSIG(exitstatus),
            pg_strsignal(WTERMSIG(exitstatus))
        );
    } else {
        snprintf!(
            str.as_mut_ptr(),
            size_of::<[c_char; 512]>(),
            _("child process exited with unrecognized status %d"),
            exitstatus
        );
    }

    pstrdup(str.as_ptr())
}

/*
 * Return true if a wait(2) result indicates that the child process
 * died due to the specified signal.
 *
 * The reason this is worth having a wrapper function for is that
 * there are two cases: the signal might have been received by our
 * immediate child process, or there might've been a shell process
 * between us and the child that died.  The shell will, per POSIX,
 * report the child death using exit code 128 + signal number.
 *
 * If there is no possibility of an intermediate shell, this function
 * need not (and probably should not) be used.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wait_result_is_signal(exit_status: c_int, signum: c_int) -> bool {
    if WIFSIGNALED(exit_status) != 0 && WTERMSIG(exit_status) == signum {
        return true;
    }
    if WIFEXITED(exit_status) != 0 && WEXITSTATUS(exit_status) == 128i32.wrapping_add(signum) {
        return true;
    }
    false
}

/*
 * Return true if a wait(2) result indicates that the child process
 * died due to any signal.  We consider either direct child death
 * or a shell report of child process death as matching the condition.
 *
 * If include_command_not_found is true, also return true for shell
 * exit codes indicating "command not found" and the like
 * (specifically, exit codes 126 and 127; see above).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wait_result_is_any_signal(
    exit_status: c_int,
    include_command_not_found: bool,
) -> bool {
    if WIFSIGNALED(exit_status) != 0 {
        return true;
    }
    if WIFEXITED(exit_status) != 0
        && WEXITSTATUS(exit_status) > (if include_command_not_found { 125 } else { 128 })
    {
        return true;
    }
    false
}

/*
 * Return the shell exit code (normally 0 to 255) that corresponds to the
 * given wait status.  The argument is a wait status as returned by wait(2)
 * or waitpid(2), which also applies to pclose(3) and system(3).  To support
 * the latter two cases, we pass through "-1" unchanged.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wait_result_to_exit_code(exit_status: c_int) -> c_int {
    if exit_status == -1 {
        return -1; /* failure of pclose() or system() */
    }
    if WIFEXITED(exit_status) != 0 {
        return WEXITSTATUS(exit_status);
    }
    if WIFSIGNALED(exit_status) != 0 {
        return 128 + WTERMSIG(exit_status);
    }
    /* On many systems, this is unreachable */
    -1
}
