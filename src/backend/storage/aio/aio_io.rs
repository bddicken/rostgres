/*-------------------------------------------------------------------------
 *
 * aio_io.rs
 *    AIO - Low Level IO Handling
 *
 * Functions related to associating IO operations to IO Handles and IO-method
 * independent support functions for actually performing IO.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *    src/backend/storage/aio/aio_io.rs
 *
 * Ported from aio_io.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::*;

use pg_sys::libc::errno;
use pg_sys::*;

pg_check_decl!(pgaio_io_get_iovec(_, _));
pg_check_decl!(pgaio_io_get_op(_));
pg_check_decl!(pgaio_io_get_op_data(_));
pg_check_decl!(pgaio_io_start_readv(_, _, _, _));
pg_check_decl!(pgaio_io_start_writev(_, _, _, _));
pg_check_decl!(pgaio_io_perform_synchronously(_));
pg_check_decl!(pgaio_io_get_op_name(_));
pg_check_decl!(pgaio_io_uses_fd(_, _));
pg_check_decl!(pgaio_io_get_iovec_length(_, _));

/*
 * static void pgaio_io_before_start(PgAioHandle *ioh);
 */

/* --------------------------------------------------------------------------------
 * Public IO related functions operating on IO Handles
 * --------------------------------------------------------------------------------
 */

/*
 * Scatter/gather IO needs to associate an iovec with the Handle. To support
 * worker mode this data needs to be in shared memory.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgaio_io_get_iovec(ioh: *mut PgAioHandle, iov: *mut *mut iovec) -> c_int {
    Assert!((*ioh).state as PgAioHandleState == PGAIO_HS_HANDED_OUT);

    *iov = (*pgaio_ctl).iovecs.add((*ioh).iovec_off as usize);

    PG_IOV_MAX
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgaio_io_get_op(ioh: *mut PgAioHandle) -> PgAioOp {
    (*ioh).op as PgAioOp
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgaio_io_get_op_data(ioh: *mut PgAioHandle) -> *mut PgAioOpData {
    &raw mut (*ioh).op_data
}

/* --------------------------------------------------------------------------------
 * "Start" routines for individual IO operations
 *
 * These are called by the code actually initiating an IO, to associate the IO
 * specific data with an AIO handle.
 *
 * Each of the "start" routines first needs to call pgaio_io_before_start(),
 * then fill IO specific fields in the handle and then finally call
 * pgaio_io_stage().
 * --------------------------------------------------------------------------------
 */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgaio_io_start_readv(
    ioh: *mut PgAioHandle,
    fd: c_int,
    iovcnt: c_int,
    offset: uint64,
) {
    pgaio_io_before_start(ioh);

    (*ioh).op_data.read.fd = fd;
    (*ioh).op_data.read.offset = offset;
    /* the int is converted to the uint16 field */
    (*ioh).op_data.read.iov_length = iovcnt as uint16;

    pgaio_io_stage(ioh, PGAIO_OP_READV);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgaio_io_start_writev(
    ioh: *mut PgAioHandle,
    fd: c_int,
    iovcnt: c_int,
    offset: uint64,
) {
    pgaio_io_before_start(ioh);

    (*ioh).op_data.write.fd = fd;
    (*ioh).op_data.write.offset = offset;
    /* the int is converted to the uint16 field */
    (*ioh).op_data.write.iov_length = iovcnt as uint16;

    pgaio_io_stage(ioh, PGAIO_OP_WRITEV);
}

/* --------------------------------------------------------------------------------
 * Internal IO related functions operating on IO Handles
 * --------------------------------------------------------------------------------
 */

/*
 * Execute IO operation synchronously. This is implemented here, not in
 * method_sync.c, because other IO methods also might use it / fall back to
 * it.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgaio_io_perform_synchronously(ioh: *mut PgAioHandle) {
    pg_func!(pgaio_io_perform_synchronously);
    let mut result: isize = 0;
    let iov: *mut iovec = (*pgaio_ctl).iovecs.add((*ioh).iovec_off as usize);

    START_CRIT_SECTION();

    /* Perform IO. */
    match (*ioh).op as PgAioOp {
        PGAIO_OP_READV => {
            pgstat_report_wait_start(WAIT_EVENT_DATA_FILE_READ as uint32);
            /* the uint16 length is promoted to int, the uint64 offset converted to pgoff_t */
            result = pg_preadv(
                (*ioh).op_data.read.fd,
                iov,
                (*ioh).op_data.read.iov_length as c_int,
                (*ioh).op_data.read.offset as pgoff_t,
            );
            pgstat_report_wait_end();
        }
        PGAIO_OP_WRITEV => {
            pgstat_report_wait_start(WAIT_EVENT_DATA_FILE_WRITE as uint32);
            result = pg_pwritev(
                (*ioh).op_data.write.fd,
                iov,
                (*ioh).op_data.write.iov_length as c_int,
                (*ioh).op_data.write.offset as pgoff_t,
            );
            pgstat_report_wait_end();
        }
        PGAIO_OP_INVALID => {
            elog!(ERROR, "trying to execute invalid IO operation");
        }
        /* no case label matches: the C's switch does nothing */
        _ => {}
    }

    /*
     * The conditional has type ssize_t (-errno is converted to it), and is
     * converted to the int32 field.
     */
    (*ioh).result = (if result < 0 {
        (*errno()).wrapping_neg() as isize
    } else {
        result
    }) as int32;

    pgaio_io_process_completion(ioh, (*ioh).result);

    END_CRIT_SECTION();
}

/*
 * Helper function to be called by IO operation preparation functions, before
 * any data in the handle is set.  Mostly to centralize assertions.
 */
unsafe fn pgaio_io_before_start(ioh: *mut PgAioHandle) {
    Assert!((*ioh).state as PgAioHandleState == PGAIO_HS_HANDED_OUT);
    Assert!((*pgaio_my_backend).handed_out_io == ioh);
    Assert!(pgaio_io_has_target(ioh));
    Assert!((*ioh).op as PgAioOp == PGAIO_OP_INVALID);

    /*
     * Otherwise the FDs referenced by the IO could be closed due to interrupt
     * processing.
     */
    Assert!(!INTERRUPTS_CAN_BE_PROCESSED());
}

/*
 * Could be made part of the public interface, but it's not clear there's
 * really a use case for that.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgaio_io_get_op_name(ioh: *mut PgAioHandle) -> *const c_char {
    /* the uint8 is promoted to int */
    Assert!((*ioh).op as c_int >= 0 && ((*ioh).op as c_int) < PGAIO_OP_COUNT);

    match (*ioh).op as PgAioOp {
        PGAIO_OP_INVALID => return c"invalid".as_ptr(),
        PGAIO_OP_READV => return c"readv".as_ptr(),
        PGAIO_OP_WRITEV => return c"writev".as_ptr(),
        _ => {}
    }

    core::ptr::null() /* silence compiler */
}

/*
 * Used to determine if an IO needs to be waited upon before the file
 * descriptor can be closed.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgaio_io_uses_fd(ioh: *mut PgAioHandle, fd: c_int) -> bool {
    Assert!((*ioh).state as PgAioHandleState >= PGAIO_HS_DEFINED);

    match (*ioh).op as PgAioOp {
        PGAIO_OP_READV => return (*ioh).op_data.read.fd == fd,
        PGAIO_OP_WRITEV => return (*ioh).op_data.write.fd == fd,
        PGAIO_OP_INVALID => return false,
        _ => {}
    }

    false /* silence compiler */
}

/*
 * Return the iovec and its length. Currently only expected to be used by
 * debugging infrastructure
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgaio_io_get_iovec_length(
    ioh: *mut PgAioHandle,
    iov: *mut *mut iovec,
) -> c_int {
    Assert!((*ioh).state as PgAioHandleState >= PGAIO_HS_DEFINED);

    *iov = (*pgaio_ctl).iovecs.add((*ioh).iovec_off as usize);

    match (*ioh).op as PgAioOp {
        PGAIO_OP_READV => (*ioh).op_data.read.iov_length as c_int,
        PGAIO_OP_WRITEV => (*ioh).op_data.write.iov_length as c_int,
        _ => {
            pg_unreachable();
            /* return 0; */
        }
    }
}
