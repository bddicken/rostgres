/*-------------------------------------------------------------------------
 *
 * pg_numa.rs
 * 		Basic NUMA portability routines
 *
 *
 * Copyright (c) 2025-2026, PostgreSQL Global Development Group
 *
 *
 * IDENTIFICATION
 *	  src/port/pg_numa.rs
 *
 * Ported from pg_numa.c.  The C file stays in the tree for the frontend
 * programs that compile it (port/DECISIONS.md, 3); the server links this
 * port.
 *
 * Neither build here has libnuma, so the USE_LIBNUMA arm has never been
 * compiled; its names come from <numa.h> and <numaif.h>, which
 * src/pg_sys's system_headers.h includes under the same symbol.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_int, c_ulong, c_void};

#[cfg(USE_LIBNUMA)]
use pg_sys::libc::{EPERM, errno};
use pg_sys::*;

pg_check_decl!(pg_numa_init());
pg_check_decl!(pg_numa_query_pages(_, _, _, _));
pg_check_decl!(pg_numa_get_max_node());

/*
 * #include "c.h"
 * #include <unistd.h>
 *
 * #include "miscadmin.h"
 * #include "port/pg_numa.h"
 */

/*
 * At this point we provide support only for Linux thanks to libnuma, but in
 * future support for other platforms e.g. Win32 or FreeBSD might be possible
 * too. For Win32 NUMA APIs see
 * https://learn.microsoft.com/en-us/windows/win32/procthread/numa-support
 */
/* #ifdef USE_LIBNUMA */

/*
 * #include <numa.h>
 * #include <numaif.h>
 */

/*
 * numa_move_pages() chunk size, has to be <= 16 to work around a kernel bug
 * in do_pages_stat() (chunked by DO_PAGES_STAT_CHUNK_NR). By using the same
 * chunk size, we make it work even on unfixed kernels.
 *
 * 64-bit system are not affected by the bug, and so use much larger chunks.
 *
 * #if SIZEOF_SIZE_T == 4: a test of size_t's size, a constant.  The macro is
 * an int, converted where Min() compares it with an unsigned long.
 */
#[cfg(USE_LIBNUMA)]
const NUMA_QUERY_CHUNK_SIZE: c_int = if size_of::<usize>() == 4 { 16 } else { 1024 };

/* libnuma requires initialization as per numa(3) on Linux */
#[cfg(USE_LIBNUMA)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_numa_init() -> c_int {
    let r: c_int;

    /*
     * XXX libnuma versions before 2.0.19 don't handle EPERM by disabling
     * NUMA, which then leads to unexpected failures later. This affects
     * containers that disable get_mempolicy by a seccomp profile.
     */
    if get_mempolicy(
        core::ptr::null_mut(),
        core::ptr::null_mut(),
        0,
        core::ptr::null_mut(),
        0,
    ) < 0
        && (*errno() == EPERM)
    {
        r = -1;
    } else {
        r = numa_available();
    }

    r
}

/*
 * We use move_pages(2) syscall here - instead of get_mempolicy(2) - as the
 * first one allows us to batch and query about many memory pages in one single
 * giant system call that is way faster.
 *
 * We call numa_move_pages() for smaller chunks of the whole array. The first
 * reason is to work around a kernel bug, but also to allow interrupting the
 * query between the calls (for many pointers processing the whole array can
 * take a lot of time).
 */
#[cfg(USE_LIBNUMA)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_numa_query_pages(
    pid: c_int,
    count: c_ulong,
    pages: *mut *mut c_void,
    status: *mut c_int,
) -> c_int {
    let mut next: c_ulong = 0;
    let mut ret: c_int;

    /*
     * Chunk pointers passed to numa_move_pages to NUMA_QUERY_CHUNK_SIZE
     * items, to work around a kernel bug in do_pages_stat().
     */
    while next < count {
        let count_chunk: c_ulong = Min(count - next, NUMA_QUERY_CHUNK_SIZE as c_ulong);

        /* #ifndef FRONTEND */
        CHECK_FOR_INTERRUPTS();
        /* #endif */

        /*
         * Bail out if any of the chunks errors out (ret<0). We ignore (ret>0)
         * which is used to return number of nonmigrated pages, but we're not
         * migrating any pages here.
         */
        /* numa_move_pages() returns a long, which the int ret receives */
        ret = numa_move_pages(
            pid,
            count_chunk,
            pages.add(next as usize),
            core::ptr::null(),
            status.add(next as usize),
            0,
        ) as c_int;
        if ret < 0 {
            /* plain error, return as is */
            return ret;
        }

        next += count_chunk;
    }

    /* should have consumed the input array exactly */
    Assert!(next == count);

    0
}

#[cfg(USE_LIBNUMA)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_numa_get_max_node() -> c_int {
    numa_max_node()
}

/* #else */

/* Empty wrappers */
#[cfg(not(USE_LIBNUMA))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_numa_init() -> c_int {
    /* We state that NUMA is not available */
    -1
}

#[cfg(not(USE_LIBNUMA))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_numa_query_pages(
    pid: c_int,
    count: c_ulong,
    pages: *mut *mut c_void,
    status: *mut c_int,
) -> c_int {
    let _ = (pid, count, pages, status);
    0
}

#[cfg(not(USE_LIBNUMA))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_numa_get_max_node() -> c_int {
    0
}

/* #endif */
