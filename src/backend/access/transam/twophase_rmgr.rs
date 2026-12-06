/*-------------------------------------------------------------------------
 *
 * twophase_rmgr.rs
 *	  Two-phase-commit resource managers tables
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/access/transam/twophase_rmgr.rs
 *
 * Ported from twophase_rmgr.c.
 *
 * Port notes.
 *
 * The four tables are `const` in the C: here they are immutable exported
 * statics (`#[unsafe(no_mangle)] pub static`), which rustc puts in a
 * read-only section, as the C compiler puts the C's.  An entry is
 * `Some(f)` for the C's function and `None` for its NULL; the functions
 * come from the bindings of the headers the C includes.  The header
 * declares each table with no length (`extern const TwoPhaseCallback
 * twophase_recover_callbacks[];`), which bindgen gives as
 * `[TwoPhaseCallback; 0]`: the check at the end ties the element type of
 * that declaration and of the definition here to the same written-out
 * type, and the length is TWOPHASE_RM_MAX_ID + 1 as in the C.
 *
 *-------------------------------------------------------------------------
 */

use pg_sys::*;

#[unsafe(no_mangle)]
pub static twophase_recover_callbacks: [TwoPhaseCallback; TWOPHASE_RM_MAX_ID as usize + 1] = [
    None,                                 /* END ID */
    Some(lock_twophase_recover),          /* Lock */
    None,                                 /* pgstat */
    Some(multixact_twophase_recover),     /* MultiXact */
    Some(predicatelock_twophase_recover), /* PredicateLock */
];

#[unsafe(no_mangle)]
pub static twophase_postcommit_callbacks: [TwoPhaseCallback; TWOPHASE_RM_MAX_ID as usize + 1] = [
    None,                                /* END ID */
    Some(lock_twophase_postcommit),      /* Lock */
    Some(pgstat_twophase_postcommit),    /* pgstat */
    Some(multixact_twophase_postcommit), /* MultiXact */
    None,                                /* PredicateLock */
];

#[unsafe(no_mangle)]
pub static twophase_postabort_callbacks: [TwoPhaseCallback; TWOPHASE_RM_MAX_ID as usize + 1] = [
    None,                               /* END ID */
    Some(lock_twophase_postabort),      /* Lock */
    Some(pgstat_twophase_postabort),    /* pgstat */
    Some(multixact_twophase_postabort), /* MultiXact */
    None,                               /* PredicateLock */
];

#[unsafe(no_mangle)]
pub static twophase_standby_recover_callbacks: [TwoPhaseCallback; TWOPHASE_RM_MAX_ID as usize + 1] = [
    None,                                /* END ID */
    Some(lock_twophase_standby_recover), /* Lock */
    None,                                /* pgstat */
    None,                                /* MultiXact */
    None,                                /* PredicateLock */
];

/*
 * The tables have the element type access/twophase_rmgr.h declares; the
 * header gives no length (see the file header).
 */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: *const [TwoPhaseCallback; 0] = &raw const pg_sys::twophase_recover_callbacks;
        let _: *const [TwoPhaseCallback; TWOPHASE_RM_MAX_ID as usize + 1] =
            &raw const twophase_recover_callbacks;
        let _: *const [TwoPhaseCallback; 0] = &raw const pg_sys::twophase_postcommit_callbacks;
        let _: *const [TwoPhaseCallback; TWOPHASE_RM_MAX_ID as usize + 1] =
            &raw const twophase_postcommit_callbacks;
        let _: *const [TwoPhaseCallback; 0] = &raw const pg_sys::twophase_postabort_callbacks;
        let _: *const [TwoPhaseCallback; TWOPHASE_RM_MAX_ID as usize + 1] =
            &raw const twophase_postabort_callbacks;
        let _: *const [TwoPhaseCallback; 0] = &raw const pg_sys::twophase_standby_recover_callbacks;
        let _: *const [TwoPhaseCallback; TWOPHASE_RM_MAX_ID as usize + 1] =
            &raw const twophase_standby_recover_callbacks;
    }
};
