/*-------------------------------------------------------------------------
 *
 * pg_rusage.rs
 *	  Resource usage measurement support routines.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/utils/misc/pg_rusage.rs
 *
 * Ported from pg_rusage.c.
 *
 * Port notes.
 *
 * The fields of struct timeval and struct rusage have the platform's types
 * (tv_usec is an int on macOS and a long in glibc), so each subtraction is
 * done in the fields' own type and then cast to int, as the C does.  The
 * format is translated (_()), so it is not a literal that snprintf! can
 * check; pg_snprintf() is called directly with each argument an int, as
 * every %d of the format takes.  The fields' arithmetic wraps, as C's does
 * under -fwrapv.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int};
use core::mem::{MaybeUninit, size_of};
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(pg_rusage_init(_));
pg_check_decl!(pg_rusage_show(_));

/*
 * Initialize usage snapshot.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_rusage_init(ru0: *mut PGRUsage) {
    getrusage(RUSAGE_SELF as _, &raw mut (*ru0).ru);
    gettimeofday(&raw mut (*ru0).tv, null_mut());
}

/*
 * Compute elapsed time since ru0 usage snapshot, and format into
 * a displayable string.  Result is in a static string, which is
 * tacky, but no one ever claimed that the Postgres backend is
 * threadable...
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_rusage_show(ru0: *const PGRUsage) -> *const c_char {
    static mut result: [c_char; 100] = [0; 100];
    let mut ru1 = MaybeUninit::<PGRUsage>::uninit();
    let ru1 = ru1.as_mut_ptr();

    pg_rusage_init(ru1);

    if (*ru1).tv.tv_usec < (*ru0).tv.tv_usec {
        (*ru1).tv.tv_sec = (*ru1).tv.tv_sec.wrapping_sub(1);
        (*ru1).tv.tv_usec = (*ru1).tv.tv_usec.wrapping_add(1000000);
    }
    if (*ru1).ru.ru_stime.tv_usec < (*ru0).ru.ru_stime.tv_usec {
        (*ru1).ru.ru_stime.tv_sec = (*ru1).ru.ru_stime.tv_sec.wrapping_sub(1);
        (*ru1).ru.ru_stime.tv_usec = (*ru1).ru.ru_stime.tv_usec.wrapping_add(1000000);
    }
    if (*ru1).ru.ru_utime.tv_usec < (*ru0).ru.ru_utime.tv_usec {
        (*ru1).ru.ru_utime.tv_sec = (*ru1).ru.ru_utime.tv_sec.wrapping_sub(1);
        (*ru1).ru.ru_utime.tv_usec = (*ru1).ru.ru_utime.tv_usec.wrapping_add(1000000);
    }

    pg_snprintf(
        (&raw mut result).cast::<c_char>(),
        size_of::<[c_char; 100]>(),
        gettext(c"CPU: user: %d.%02d s, system: %d.%02d s, elapsed: %d.%02d s".as_ptr()),
        (*ru1)
            .ru
            .ru_utime
            .tv_sec
            .wrapping_sub((*ru0).ru.ru_utime.tv_sec) as c_int,
        (*ru1)
            .ru
            .ru_utime
            .tv_usec
            .wrapping_sub((*ru0).ru.ru_utime.tv_usec) as c_int
            / 10000,
        (*ru1)
            .ru
            .ru_stime
            .tv_sec
            .wrapping_sub((*ru0).ru.ru_stime.tv_sec) as c_int,
        (*ru1)
            .ru
            .ru_stime
            .tv_usec
            .wrapping_sub((*ru0).ru.ru_stime.tv_usec) as c_int
            / 10000,
        (*ru1).tv.tv_sec.wrapping_sub((*ru0).tv.tv_sec) as c_int,
        (*ru1).tv.tv_usec.wrapping_sub((*ru0).tv.tv_usec) as c_int / 10000,
    );

    return (&raw const result).cast::<c_char>();
}
