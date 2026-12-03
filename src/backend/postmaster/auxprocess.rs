/*-------------------------------------------------------------------------
 * auxprocess.rs
 *	  functions related to auxiliary processes.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/postmaster/auxprocess.rs
 *
 * Ported from auxprocess.c.
 *-------------------------------------------------------------------------
 */

use core::ffi::*;
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(AuxiliaryProcessMainCommon());

/*
 * static void ShutdownAuxiliaryProcess(int code, Datum arg);
 */

/*
 *	 AuxiliaryProcessMainCommon
 *
 *	 Common initialization code for auxiliary processes, such as the bgwriter,
 *	 walwriter, walreceiver, and the startup process.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AuxiliaryProcessMainCommon() {
    Assert!(IsUnderPostmaster);

    /* Release postmaster's working memory context */
    if !PostmasterContext.is_null() {
        MemoryContextDelete(PostmasterContext);
        PostmasterContext = null_mut();
    }

    init_ps_display(null_mut());

    Assert!(GetProcessingMode() == InitProcessing);

    IgnoreSystemIndexes = true;

    /*
     * As an auxiliary process, we aren't going to do the full InitPostgres
     * pushups, but there are a couple of things that need to get lit up even
     * in an auxiliary process.
     */

    /*
     * Create a PGPROC so we can use LWLocks and access shared memory.
     */
    InitAuxiliaryProcess();

    BaseInit();

    ProcSignalInit(null_mut(), 0);

    /*
     * Initialize the process-local logical info WAL logging state.
     *
     * This must be called after ProcSignalInit() so that the process can
     * participate in procsignal-based barriers that update this state.
     */
    InitializeProcessXLogLogicalInfo();

    /*
     * Auxiliary processes don't run transactions, but they may need a
     * resource owner anyway to manage buffer pins acquired outside
     * transactions (and, perhaps, other things in future).
     */
    CreateAuxProcessResourceOwner();

    /* Initialize backend status information */
    pgstat_beinit();
    pgstat_bestart_initial();
    pgstat_bestart_final();

    /* register a before-shutdown callback for LWLock cleanup */
    before_shmem_exit(Some(ShutdownAuxiliaryProcess), 0 as Datum);

    SetProcessingMode(NormalProcessing);
}

/*
 * Begin shutdown of an auxiliary process.  This is approximately the equivalent
 * of ShutdownPostgres() in postinit.c.  We can't run transactions in an
 * auxiliary process, so most of the work of AbortTransaction() is not needed,
 * but we do need to make sure we've released any LWLocks we are holding.
 * (This is only critical during an error exit.)
 */
unsafe extern "C" fn ShutdownAuxiliaryProcess(_code: c_int, _arg: Datum) {
    LWLockReleaseAll();
    ConditionVariableCancelSleep();
    pgstat_report_wait_end();
}
