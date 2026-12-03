/*-------------------------------------------------------------------------
 *
 * sharedfileset.rs
 *	  Shared temporary file management.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/storage/file/sharedfileset.rs
 *
 * Ported from sharedfileset.c.
 *
 * SharedFileSets provide a temporary namespace (think directory) so that
 * files can be discovered by name, and a shared ownership semantics so that
 * shared files survive until the last user detaches.
 *
 *-------------------------------------------------------------------------
 */

use pg_sys::*;

pg_check_decl!(SharedFileSetInit(_, _));
pg_check_decl!(SharedFileSetAttach(_, _));
pg_check_decl!(SharedFileSetDeleteAll(_));

/*
 * Initialize a space for temporary files that can be opened by other backends.
 * Other backends must attach to it before accessing it.  Associate this
 * SharedFileSet with 'seg'.  Any contained files will be deleted when the
 * last backend detaches.
 *
 * Under the covers the set is one or more directories which will eventually
 * be deleted.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SharedFileSetInit(fileset: *mut SharedFileSet, seg: *mut dsm_segment) {
    /* Initialize the shared fileset specific members. */
    SpinLockInit(&raw mut (*fileset).mutex);
    (*fileset).refcnt = 1;

    /* Initialize the fileset. */
    FileSetInit(&raw mut (*fileset).fs);

    /* Register our cleanup callback. */
    if !seg.is_null() {
        on_dsm_detach(seg, Some(SharedFileSetOnDetach), PointerGetDatum(fileset));
    }
}

/*
 * Attach to a set of directories that was created with SharedFileSetInit.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SharedFileSetAttach(fileset: *mut SharedFileSet, seg: *mut dsm_segment) {
    pg_func!(SharedFileSetAttach);

    let success: bool;

    SpinLockAcquire(&raw mut (*fileset).mutex);
    if (*fileset).refcnt == 0 {
        success = false;
    } else {
        (*fileset).refcnt = (*fileset).refcnt.wrapping_add(1);
        success = true;
    }
    SpinLockRelease(&raw mut (*fileset).mutex);

    if !success {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("could not attach to a SharedFileSet that is already destroyed")
        );
    }

    /* Register our cleanup callback. */
    on_dsm_detach(seg, Some(SharedFileSetOnDetach), PointerGetDatum(fileset));
}

/*
 * Delete all files in the set.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SharedFileSetDeleteAll(fileset: *mut SharedFileSet) {
    FileSetDeleteAll(&raw mut (*fileset).fs);
}

/*
 * Callback function that will be invoked when this backend detaches from a
 * DSM segment holding a SharedFileSet that it has created or attached to.  If
 * we are the last to detach, then try to remove the directories and
 * everything in them.  We can't raise an error on failures, because this runs
 * in error cleanup paths.
 */
unsafe extern "C" fn SharedFileSetOnDetach(_segment: *mut dsm_segment, datum: Datum) {
    let mut unlink_all: bool = false;
    let fileset: *mut SharedFileSet = DatumGetPointer(datum) as *mut SharedFileSet;

    SpinLockAcquire(&raw mut (*fileset).mutex);
    Assert!((*fileset).refcnt > 0);
    (*fileset).refcnt = (*fileset).refcnt.wrapping_sub(1);
    if (*fileset).refcnt == 0 {
        unlink_all = true;
    }
    SpinLockRelease(&raw mut (*fileset).mutex);

    /*
     * If we are the last to detach, we delete the directory in all
     * tablespaces.  Note that we are still actually attached for the rest of
     * this function so we can safely access its data.
     */
    if unlink_all {
        FileSetDeleteAll(&raw mut (*fileset).fs);
    }
}
