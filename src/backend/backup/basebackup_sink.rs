/*-------------------------------------------------------------------------
 *
 * basebackup_sink.rs
 *	  Default implementations for bbsink (basebackup sink) callbacks.
 *
 * Portions Copyright (c) 2010-2026, PostgreSQL Global Development Group
 *
 * src/backend/backup/basebackup_sink.rs
 *
 * Ported from basebackup_sink.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::*;

use pg_sys::*;

pg_check_decl!(bbsink_forward_begin_backup(_));
pg_check_decl!(bbsink_forward_begin_archive(_, _));
pg_check_decl!(bbsink_forward_archive_contents(_, _));
pg_check_decl!(bbsink_forward_end_archive(_));
pg_check_decl!(bbsink_forward_begin_manifest(_));
pg_check_decl!(bbsink_forward_manifest_contents(_, _));
pg_check_decl!(bbsink_forward_end_manifest(_));
pg_check_decl!(bbsink_forward_end_backup(_, _, _));
pg_check_decl!(bbsink_forward_cleanup(_));

/*
 * Forward begin_backup callback.
 *
 * Only use this implementation if you want the bbsink you're implementing to
 * share a buffer with the successor bbsink.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bbsink_forward_begin_backup(sink: *mut bbsink) {
    Assert!(!(*sink).bbs_next.is_null());
    Assert!(!(*sink).bbs_state.is_null());
    /* the size_t bbs_buffer_length passed as the int parameter */
    bbsink_begin_backup(
        (*sink).bbs_next,
        (*sink).bbs_state,
        (*sink).bbs_buffer_length as c_int,
    );
    (*sink).bbs_buffer = (*(*sink).bbs_next).bbs_buffer;
}

/*
 * Forward begin_archive callback.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bbsink_forward_begin_archive(
    sink: *mut bbsink,
    archive_name: *const c_char,
) {
    Assert!(!(*sink).bbs_next.is_null());
    bbsink_begin_archive((*sink).bbs_next, archive_name);
}

/*
 * Forward archive_contents callback.
 *
 * Code that wants to use this should initialize its own bbs_buffer and
 * bbs_buffer_length fields to the values from the successor sink. In cases
 * where the buffer isn't shared, the data needs to be copied before forwarding
 * the callback. We don't do try to do that here, because there's really no
 * reason to have separately allocated buffers containing the same identical
 * data.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bbsink_forward_archive_contents(sink: *mut bbsink, len: usize) {
    Assert!(!(*sink).bbs_next.is_null());
    Assert!((*sink).bbs_buffer == (*(*sink).bbs_next).bbs_buffer);
    Assert!((*sink).bbs_buffer_length == (*(*sink).bbs_next).bbs_buffer_length);
    bbsink_archive_contents((*sink).bbs_next, len);
}

/*
 * Forward end_archive callback.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bbsink_forward_end_archive(sink: *mut bbsink) {
    Assert!(!(*sink).bbs_next.is_null());
    bbsink_end_archive((*sink).bbs_next);
}

/*
 * Forward begin_manifest callback.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bbsink_forward_begin_manifest(sink: *mut bbsink) {
    Assert!(!(*sink).bbs_next.is_null());
    bbsink_begin_manifest((*sink).bbs_next);
}

/*
 * Forward manifest_contents callback.
 *
 * As with the archive_contents callback, it's expected that the buffer is
 * shared.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bbsink_forward_manifest_contents(sink: *mut bbsink, len: usize) {
    Assert!(!(*sink).bbs_next.is_null());
    Assert!((*sink).bbs_buffer == (*(*sink).bbs_next).bbs_buffer);
    Assert!((*sink).bbs_buffer_length == (*(*sink).bbs_next).bbs_buffer_length);
    bbsink_manifest_contents((*sink).bbs_next, len);
}

/*
 * Forward end_manifest callback.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bbsink_forward_end_manifest(sink: *mut bbsink) {
    Assert!(!(*sink).bbs_next.is_null());
    bbsink_end_manifest((*sink).bbs_next);
}

/*
 * Forward end_backup callback.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bbsink_forward_end_backup(
    sink: *mut bbsink,
    endptr: XLogRecPtr,
    endtli: TimeLineID,
) {
    Assert!(!(*sink).bbs_next.is_null());
    bbsink_end_backup((*sink).bbs_next, endptr, endtli);
}

/*
 * Forward cleanup callback.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bbsink_forward_cleanup(sink: *mut bbsink) {
    Assert!(!(*sink).bbs_next.is_null());
    bbsink_cleanup((*sink).bbs_next);
}
