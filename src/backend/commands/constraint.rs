/*-------------------------------------------------------------------------
 *
 * constraint.rs
 *	  PostgreSQL CONSTRAINT support code.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/commands/constraint.rs
 *
 * Ported from constraint.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_void};
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(unique_key_recheck(_));

/*
 * unique_key_recheck - trigger function to do a deferred uniqueness check.
 *
 * This now also does deferred exclusion-constraint checks, so the name is
 * somewhat historical.
 *
 * This is invoked as an AFTER ROW trigger for both INSERT and UPDATE,
 * for any rows recorded as potentially violating a deferrable unique
 * or exclusion constraint.
 *
 * This may be an end-of-statement check, a commit-time check, or a
 * check triggered by a SET CONSTRAINTS command.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn unique_key_recheck(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(unique_key_recheck);

    let trigdata: *mut TriggerData = (*fcinfo).context as *mut TriggerData;
    let funcname: *const c_char = c"unique_key_recheck".as_ptr();
    let mut checktid: ItemPointerData;
    let mut tmptid: ItemPointerData;
    let indexRel: Relation;
    let indexInfo: *mut IndexInfo;
    let estate: *mut EState;
    let econtext: *mut ExprContext;
    let slot: *mut TupleTableSlot;
    /* uninitialized in the C */
    let mut values: [Datum; INDEX_MAX_KEYS as usize] = [0; INDEX_MAX_KEYS as usize];
    /* uninitialized in the C */
    let mut isnull: [bool; INDEX_MAX_KEYS as usize] = [false; INDEX_MAX_KEYS as usize];

    /*
     * Make sure this is being called as an AFTER ROW trigger.  Note:
     * translatable error strings are shared with ri_triggers.c, so resist the
     * temptation to fold the function name into them.
     */
    if !CALLED_AS_TRIGGER(fcinfo) {
        ereport!(
            ERROR,
            errcode(ERRCODE_E_R_I_E_TRIGGER_PROTOCOL_VIOLATED),
            errmsg!(
                "function \"%s\" was not called by trigger manager",
                funcname
            )
        );
    }

    if !TRIGGER_FIRED_AFTER((*trigdata).tg_event)
        || TRIGGER_FIRED_FOR_ROW((*trigdata).tg_event) == 0
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_E_R_I_E_TRIGGER_PROTOCOL_VIOLATED),
            errmsg!("function \"%s\" must be fired AFTER ROW", funcname)
        );
    }

    /*
     * Get the new data that was inserted/updated.
     */
    if TRIGGER_FIRED_BY_INSERT((*trigdata).tg_event) {
        checktid = (*(*trigdata).tg_trigslot).tts_tid;
    } else if TRIGGER_FIRED_BY_UPDATE((*trigdata).tg_event) {
        checktid = (*(*trigdata).tg_newslot).tts_tid;
    } else {
        ereport!(
            ERROR,
            errcode(ERRCODE_E_R_I_E_TRIGGER_PROTOCOL_VIOLATED),
            errmsg!(
                "function \"%s\" must be fired for INSERT or UPDATE",
                funcname
            )
        );
        /*
         * ItemPointerSetInvalid(&checktid); keep compiler quiet: unreachable,
         * ereport!(ERROR) has type !
         */
    }

    slot = table_slot_create((*trigdata).tg_relation, null_mut());

    /*
     * If the row pointed at by checktid is now dead (ie, inserted and then
     * deleted within our transaction), we can skip the check.  However, we
     * have to be careful, because this trigger gets queued only in response
     * to index insertions; which means it does not get queued e.g. for HOT
     * updates.  The row we are called for might now be dead, but have a live
     * HOT child, in which case we still need to make the check ---
     * effectively, we're applying the check against the live child row,
     * although we can use the values from this row since by definition all
     * columns of interest to us are the same.
     *
     * This might look like just an optimization, because the index AM will
     * make this identical test before throwing an error.  But it's actually
     * needed for correctness, because the index AM will also throw an error
     * if it doesn't find the index entry for the row.  If the row's dead then
     * it's possible the index entry has also been marked dead, and even
     * removed.
     */
    tmptid = checktid;
    {
        let scan: *mut IndexFetchTableData =
            table_index_fetch_begin((*trigdata).tg_relation, SO_NONE as uint32);
        let mut call_again: bool = false;

        if !table_index_fetch_tuple(
            scan,
            &raw mut tmptid,
            SnapshotSelf(),
            slot,
            &raw mut call_again,
            null_mut(),
        ) {
            /*
             * All rows referenced by the index entry are dead, so skip the
             * check.
             */
            ExecDropSingleTupleTableSlot(slot);
            table_index_fetch_end(scan);
            return PointerGetDatum(null_mut::<c_void>());
        }
        table_index_fetch_end(scan);
    }

    /*
     * Open the index, acquiring a RowExclusiveLock, just as if we were going
     * to update it.  (This protects against possible changes of the index
     * schema, not against concurrent updates.)
     */
    indexRel = index_open((*(*trigdata).tg_trigger).tgconstrindid, RowExclusiveLock);
    indexInfo = BuildIndexInfo(indexRel);

    /*
     * Typically the index won't have expressions, but if it does we need an
     * EState to evaluate them.  We need it for exclusion constraints too,
     * even if they are just on simple columns.
     */
    if !(*indexInfo).ii_Expressions.is_null() || !(*indexInfo).ii_ExclusionOps.is_null() {
        estate = CreateExecutorState();
        econtext = GetPerTupleExprContext(estate);
        (*econtext).ecxt_scantuple = slot;
    } else {
        estate = null_mut();
    }

    /*
     * Form the index values and isnull flags for the index entry that we need
     * to check.
     *
     * Note: if the index uses functions that are not as immutable as they are
     * supposed to be, this could produce an index tuple different from the
     * original.  The index AM can catch such errors by verifying that it
     * finds a matching index entry with the tuple's TID.  For exclusion
     * constraints we check this in check_exclusion_constraint().
     */
    FormIndexDatum(
        indexInfo,
        slot,
        estate,
        values.as_mut_ptr(),
        isnull.as_mut_ptr(),
    );

    /*
     * Now do the appropriate check.
     */
    if (*indexInfo).ii_ExclusionOps.is_null() {
        /*
         * Note: this is not a real insert; it is a check that the index entry
         * that has already been inserted is unique.  Passing the tuple's tid
         * (i.e. unmodified by table_index_fetch_tuple()) is correct even if
         * the row is now dead, because that is the TID the index will know
         * about.
         */
        index_insert(
            indexRel,
            values.as_mut_ptr(),
            isnull.as_mut_ptr(),
            &raw mut checktid,
            (*trigdata).tg_relation,
            UNIQUE_CHECK_EXISTING,
            false,
            indexInfo,
        );

        /* Cleanup cache possibly initialized by index_insert. */
        index_insert_cleanup(indexRel, indexInfo);
    } else {
        /*
         * For exclusion constraints we just do the normal check, but now it's
         * okay to throw error.  In the HOT-update case, we must use the live
         * HOT child's TID here, else check_exclusion_constraint will think
         * the child is a conflict.
         */
        check_exclusion_constraint(
            (*trigdata).tg_relation,
            indexRel,
            indexInfo,
            &raw const tmptid,
            values.as_ptr(),
            isnull.as_ptr(),
            estate,
            false,
        );
    }

    /*
     * If that worked, then this index entry is unique or non-excluded, and we
     * are done.
     */
    if !estate.is_null() {
        FreeExecutorState(estate);
    }

    ExecDropSingleTupleTableSlot(slot);

    index_close(indexRel, RowExclusiveLock);

    PointerGetDatum(null_mut::<c_void>())
}
