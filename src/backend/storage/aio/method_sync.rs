/*-------------------------------------------------------------------------
 *
 * method_sync.rs
 *    AIO - perform "AIO" by executing it synchronously
 *
 * This method is mainly to check if AIO use causes regressions. Other IO
 * methods might also fall back to the synchronous method for functionality
 * they cannot provide.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/storage/aio/method_sync.rs
 *
 * Ported from method_sync.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::*;
use core::ptr::null_mut;

use pg_sys::*;

/*
 * static bool pgaio_sync_needs_synchronous_execution(PgAioHandle *ioh);
 * static int	pgaio_sync_submit(uint16 num_staged_ios, PgAioHandle **staged_ios);
 */

/* the members the C's designated initializers leave out are NULL, zero, false */
#[unsafe(no_mangle)]
pub static pgaio_sync_ops: IoMethodOps = IoMethodOps {
    wait_on_fd_before_close: false,
    shmem_callbacks: ShmemCallbacks {
        flags: 0,
        request_fn: None,
        init_fn: None,
        attach_fn: None,
        opaque_arg: null_mut(),
    },
    init_backend: None,
    needs_synchronous_execution: Some(pgaio_sync_needs_synchronous_execution),
    submit: Some(pgaio_sync_submit),
    wait_one: None,
    check_one: None,
};

/* pgaio_sync_ops has the type storage/aio_internal.h declares */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*const IoMethodOps; 2] =
            [&raw const pg_sys::pgaio_sync_ops, &raw const pgaio_sync_ops];
    }
};

unsafe extern "C" fn pgaio_sync_needs_synchronous_execution(_ioh: *mut PgAioHandle) -> bool {
    true
}

unsafe extern "C" fn pgaio_sync_submit(
    _num_staged_ios: uint16,
    _staged_ios: *mut *mut PgAioHandle,
) -> c_int {
    pg_func!(pgaio_sync_submit);

    elog!(ERROR, "IO should have been executed synchronously");

    /* return 0; */
}
