/*-------------------------------------------------------------------------
 *
 * basebackup_progress.rs
 *	  Basebackup sink implementing progress tracking, including but not
 *	  limited to command progress reporting.
 *
 * This should be used even if the PROGRESS option to the replication
 * command BASE_BACKUP is not specified. Without that option, we won't
 * have tallied up the size of the files that are going to need to be
 * backed up, but we can still report to the command progress reporting
 * facility how much data we've processed.
 *
 * Moreover, we also use this as a convenient place to update certain
 * fields of the bbsink_state. That work is accurately described as
 * keeping track of our progress, but it's not just for introspection.
 * We need those fields to be updated properly in order for base backups
 * to work.
 *
 * This particular basebackup sink requires extra callbacks that most base
 * backup sinks don't. Rather than cramming those into the interface, we just
 * have a few extra functions here that basebackup.c can call. (We could put
 * the logic directly into that file as it's fairly simple, but it seems
 * cleaner to have everything related to progress reporting in one place.)
 *
 * Portions Copyright (c) 2010-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/backend/backup/basebackup_progress.rs
 *
 * Ported from basebackup_progress.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::*;

use pg_sys::*;

pg_check_decl!(bbsink_progress_new(_, _, _));
pg_check_decl!(basebackup_progress_wait_checkpoint());
pg_check_decl!(basebackup_progress_estimate_backup_size());
pg_check_decl!(basebackup_progress_wait_wal_archive(_));
pg_check_decl!(basebackup_progress_transfer_wal());

/*
 * bbsink_progress_begin_backup, bbsink_progress_archive_contents,
 * bbsink_progress_end_archive and bbsink_progress_cleanup are static in the
 * C, but are called through the function pointers of the table below, so
 * they have the C ABI.
 */
static bbsink_progress_ops: bbsink_ops = bbsink_ops {
    begin_backup: Some(bbsink_progress_begin_backup),
    begin_archive: Some(bbsink_forward_begin_archive),
    archive_contents: Some(bbsink_progress_archive_contents),
    end_archive: Some(bbsink_progress_end_archive),
    begin_manifest: Some(bbsink_forward_begin_manifest),
    manifest_contents: Some(bbsink_forward_manifest_contents),
    end_manifest: Some(bbsink_forward_end_manifest),
    end_backup: Some(bbsink_forward_end_backup),
    cleanup: Some(bbsink_progress_cleanup),
};

/*
 * Create a new basebackup sink that performs progress tracking functions and
 * forwards data to a successor sink.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn bbsink_progress_new(
    next: *mut bbsink,
    estimate_backup_size: bool,
    incremental: bool,
) -> *mut bbsink {
    let sink: *mut bbsink;

    Assert!(!next.is_null());

    sink = palloc0_object::<bbsink>();
    /* *((const bbsink_ops **) &sink->bbs_ops) = &bbsink_progress_ops; */
    (*sink).bbs_ops = &raw const bbsink_progress_ops;
    (*sink).bbs_next = next;

    /*
     * Report that a base backup is in progress, and set the total size of the
     * backup to -1, which will get translated to NULL. If we're estimating
     * the backup size, we'll insert the real estimate when we have it. Also,
     * the backup type is set.
     */
    pgstat_progress_start_command(PROGRESS_COMMAND_BASEBACKUP, InvalidOid);
    pgstat_progress_update_param(PROGRESS_BASEBACKUP_BACKUP_TOTAL, -1);
    pgstat_progress_update_param(
        PROGRESS_BASEBACKUP_BACKUP_TYPE,
        (if incremental {
            PROGRESS_BASEBACKUP_BACKUP_TYPE_INCREMENTAL
        } else {
            PROGRESS_BASEBACKUP_BACKUP_TYPE_FULL
        }) as int64,
    );

    sink
}

/*
 * Progress reporting at start of backup.
 */
unsafe extern "C" fn bbsink_progress_begin_backup(sink: *mut bbsink) {
    let index: [c_int; 3] = [
        PROGRESS_BASEBACKUP_PHASE,
        PROGRESS_BASEBACKUP_BACKUP_TOTAL,
        PROGRESS_BASEBACKUP_TBLSPC_TOTAL,
    ];
    let mut val: [int64; 3] = [0; 3]; /* uninitialized in the C */

    /*
     * Report that we are now streaming database files as a base backup. Also
     * advertise the number of tablespaces, and, if known, the estimated total
     * backup size.
     */
    val[0] = PROGRESS_BASEBACKUP_PHASE_STREAM_BACKUP as int64;
    if (*(*sink).bbs_state).bytes_total_is_valid {
        /* the uint64 converted to the int64 element */
        val[1] = (*(*sink).bbs_state).bytes_total as int64;
    } else {
        val[1] = -1;
    }
    val[2] = list_length((*(*sink).bbs_state).tablespaces) as int64;
    pgstat_progress_update_multi_param(3, index.as_ptr(), val.as_ptr());

    /* Delegate to next sink. */
    bbsink_forward_begin_backup(sink);
}

/*
 * End-of archive progress reporting.
 */
unsafe extern "C" fn bbsink_progress_end_archive(sink: *mut bbsink) {
    /*
     * We expect one archive per tablespace, so reaching the end of an archive
     * also means reaching the end of a tablespace. (Some day we might have a
     * reason to decouple these concepts.)
     *
     * If WAL is included in the backup, we'll mark the last tablespace
     * complete before the last archive is complete, so we need a guard here
     * to ensure that the number of tablespaces streamed doesn't exceed the
     * total.
     */
    if (*(*sink).bbs_state).tablespace_num < list_length((*(*sink).bbs_state).tablespaces) {
        /* int + 1, converted to the int64 parameter */
        pgstat_progress_update_param(
            PROGRESS_BASEBACKUP_TBLSPC_STREAMED,
            (*(*sink).bbs_state).tablespace_num.wrapping_add(1) as int64,
        );
    }

    /* Delegate to next sink. */
    bbsink_forward_end_archive(sink);

    /*
     * This is a convenient place to update the bbsink_state's notion of which
     * is the current tablespace. Note that the bbsink_state object is shared
     * across all bbsink objects involved, but we're the outermost one and
     * this is the very last thing we do.
     */
    (*(*sink).bbs_state).tablespace_num = (*(*sink).bbs_state).tablespace_num.wrapping_add(1);
}

/*
 * Handle progress tracking for new archive contents.
 *
 * Increment the counter for the amount of data already streamed
 * by the given number of bytes, and update the progress report for
 * pg_stat_progress_basebackup.
 */
unsafe extern "C" fn bbsink_progress_archive_contents(sink: *mut bbsink, len: usize) {
    let state: *mut bbsink_state = (*sink).bbs_state;
    let index: [c_int; 2] = [
        PROGRESS_BASEBACKUP_BACKUP_STREAMED,
        PROGRESS_BASEBACKUP_BACKUP_TOTAL,
    ];
    let mut val: [int64; 2] = [0; 2]; /* uninitialized in the C */
    let mut nparam: c_int = 0;

    /* First update bbsink_state with # of bytes done. */
    /* uint64 += size_t */
    (*state).bytes_done = (*state).bytes_done.wrapping_add(len as uint64);

    /* Now forward to next sink. */
    bbsink_forward_archive_contents(sink, len);

    /* Prepare to set # of bytes done for command progress reporting. */
    /* val[nparam++] = state->bytes_done; (uint64 to int64) */
    val[nparam as usize] = (*state).bytes_done as int64;
    nparam += 1;

    /*
     * We may also want to update # of total bytes, to avoid overflowing past
     * 100% or the full size. This may make the total size number change as we
     * approach the end of the backup (the estimate will always be wrong if
     * WAL is included), but that's better than having the done column be
     * bigger than the total.
     */
    if (*state).bytes_total_is_valid && (*state).bytes_done > (*state).bytes_total {
        val[nparam as usize] = (*state).bytes_done as int64;
        nparam += 1;
    }

    pgstat_progress_update_multi_param(nparam, index.as_ptr(), val.as_ptr());
}

/*
 * Clean up progress reporting.
 */
unsafe extern "C" fn bbsink_progress_cleanup(sink: *mut bbsink) {
    pgstat_progress_end_command();
    bbsink_forward_cleanup(sink);
}

/*
 * Advertise that we are waiting for the start-of-backup checkpoint.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn basebackup_progress_wait_checkpoint() {
    pgstat_progress_update_param(
        PROGRESS_BASEBACKUP_PHASE,
        PROGRESS_BASEBACKUP_PHASE_WAIT_CHECKPOINT as int64,
    );
}

/*
 * Advertise that we are estimating the backup size.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn basebackup_progress_estimate_backup_size() {
    pgstat_progress_update_param(
        PROGRESS_BASEBACKUP_PHASE,
        PROGRESS_BASEBACKUP_PHASE_ESTIMATE_BACKUP_SIZE as int64,
    );
}

/*
 * Advertise that we are waiting for WAL archiving at end-of-backup.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn basebackup_progress_wait_wal_archive(state: *mut bbsink_state) {
    let index: [c_int; 2] = [
        PROGRESS_BASEBACKUP_PHASE,
        PROGRESS_BASEBACKUP_TBLSPC_STREAMED,
    ];
    let mut val: [int64; 2] = [0; 2]; /* uninitialized in the C */

    /*
     * We report having finished all tablespaces at this point, even if the
     * archive for the main tablespace is still open, because what's going to
     * be added is WAL files, not files that are really from the main
     * tablespace.
     */
    val[0] = PROGRESS_BASEBACKUP_PHASE_WAIT_WAL_ARCHIVE as int64;
    val[1] = list_length((*state).tablespaces) as int64;
    pgstat_progress_update_multi_param(2, index.as_ptr(), val.as_ptr());
}

/*
 * Advertise that we are transferring WAL files into the final archive.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn basebackup_progress_transfer_wal() {
    pgstat_progress_update_param(
        PROGRESS_BASEBACKUP_PHASE,
        PROGRESS_BASEBACKUP_PHASE_TRANSFER_WAL as int64,
    );
}
