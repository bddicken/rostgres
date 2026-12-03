/*-------------------------------------------------------------------------
 *
 * aio_target.rs
 *	  AIO - Functionality related to executing IO for different targets
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *    src/backend/storage/aio/aio_target.rs
 *
 * Ported from aio_target.c.
 *
 *-------------------------------------------------------------------------
 */

/*
 * pgaio_target_info[ioh->target] is read through the table's pointer, as the
 * C indexes it: the uint8 target comes from shared memory, and an index the
 * Assert does not check reads past the table in the C as here, where an
 * array index would panic instead.
 */

use core::ffi::*;

use pg_sys::*;

pg_check_decl!(pgaio_io_has_target(_));
pg_check_decl!(pgaio_io_get_target_name(_));
pg_check_decl!(pgaio_io_set_target(_, _));
pg_check_decl!(pgaio_io_get_target_data(_));
pg_check_decl!(pgaio_io_get_target_description(_));
pg_check_decl!(pgaio_io_can_reopen(_));
pg_check_decl!(pgaio_io_reopen(_));

/*
 * The table is a static array of pointers to const structs in the C, and its
 * first element points to a compound literal.  A Rust static must be Sync,
 * which neither a PgAioTargetInfo (it holds a name pointer) nor an array of
 * raw pointers is; nothing ever writes to either.  The wrappers are
 * transparent, so the objects have the C's layout.
 */
#[repr(transparent)]
struct ConstTargetInfo(PgAioTargetInfo);

unsafe impl Sync for ConstTargetInfo {}

#[repr(transparent)]
struct TargetInfoTable<const N: usize>([*const PgAioTargetInfo; N]);

unsafe impl<const N: usize> Sync for TargetInfoTable<N> {}

/* (PgAioTargetInfo) { .name = "invalid", } */
static pgaio_target_info_invalid: ConstTargetInfo = ConstTargetInfo(PgAioTargetInfo {
    reopen: None,
    describe_identity: None,
    name: c"invalid".as_ptr(),
});

/*
 * Registry for entities that can be the target of AIO.
 */
static pgaio_target_info: TargetInfoTable<2> = TargetInfoTable([
    /* [PGAIO_TID_INVALID] = */ &raw const pgaio_target_info_invalid.0,
    /* [PGAIO_TID_SMGR] = */ &raw const aio_smgr_target_info,
]);

const _: () = assert!(PGAIO_TID_INVALID == 0 && PGAIO_TID_SMGR == 1);

/* --------------------------------------------------------------------------------
 * Public target related functions operating on IO Handles
 * --------------------------------------------------------------------------------
 */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgaio_io_has_target(ioh: *mut PgAioHandle) -> bool {
    (*ioh).target as PgAioTargetID != PGAIO_TID_INVALID
}

/*
 * Return the name for the target associated with the IO. Mostly useful for
 * debugging/logging.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgaio_io_get_target_name(ioh: *mut PgAioHandle) -> *const c_char {
    /* explicitly allow INVALID here, function used by debug messages */
    Assert!(
        (*ioh).target as c_int >= PGAIO_TID_INVALID as c_int
            && ((*ioh).target as c_int) < PGAIO_TID_COUNT
    );

    (**pgaio_target_info.0.as_ptr().add((*ioh).target as usize)).name
}

/*
 * Assign a target to the IO.
 *
 * This has to be called exactly once before pgaio_io_start_*() is called.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgaio_io_set_target(ioh: *mut PgAioHandle, targetid: PgAioTargetID) {
    Assert!((*ioh).state as PgAioHandleState == PGAIO_HS_HANDED_OUT);
    Assert!((*ioh).target as PgAioTargetID == PGAIO_TID_INVALID);

    /* the enum is converted to the uint8 field */
    (*ioh).target = targetid as uint8;
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgaio_io_get_target_data(ioh: *mut PgAioHandle) -> *mut PgAioTargetData {
    &raw mut (*ioh).target_data
}

/*
 * Return a stringified description of the IO's target.
 *
 * The string is localized and allocated in the current memory context.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgaio_io_get_target_description(ioh: *mut PgAioHandle) -> *mut c_char {
    /* disallow INVALID, there wouldn't be a description */
    Assert!(
        (*ioh).target as c_int > PGAIO_TID_INVALID as c_int
            && ((*ioh).target as c_int) < PGAIO_TID_COUNT
    );

    (**pgaio_target_info.0.as_ptr().add((*ioh).target as usize))
        .describe_identity
        .unwrap_unchecked()(&raw const (*ioh).target_data)
}

/* --------------------------------------------------------------------------------
 * Internal target related functions operating on IO Handles
 * --------------------------------------------------------------------------------
 */

/*
 * Internal: Check if pgaio_io_reopen() is available for the IO.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgaio_io_can_reopen(ioh: *mut PgAioHandle) -> bool {
    Assert!(
        (*ioh).target as c_int > PGAIO_TID_INVALID as c_int
            && ((*ioh).target as c_int) < PGAIO_TID_COUNT
    );

    (**pgaio_target_info.0.as_ptr().add((*ioh).target as usize))
        .reopen
        .is_some()
}

/*
 * Internal: Before executing an IO outside of the context of the process the
 * IO has been staged in, the file descriptor has to be reopened - any FD
 * referenced in the IO itself, won't be valid in the separate process.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pgaio_io_reopen(ioh: *mut PgAioHandle) {
    Assert!(
        (*ioh).target as c_int > PGAIO_TID_INVALID as c_int
            && ((*ioh).target as c_int) < PGAIO_TID_COUNT
    );
    Assert!(
        (*ioh).op as c_int > PGAIO_OP_INVALID as c_int && ((*ioh).op as c_int) < PGAIO_OP_COUNT
    );

    (**pgaio_target_info.0.as_ptr().add((*ioh).target as usize))
        .reopen
        .unwrap_unchecked()(ioh);
}
