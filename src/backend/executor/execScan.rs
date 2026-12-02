/*-------------------------------------------------------------------------
 *
 * execScan.rs
 *	  This code provides support for generalized relation scans. ExecScan
 *	  is passed a node and a pointer to a function to "do the right thing"
 *	  and return a tuple from the relation. ExecScan then does the tedious
 *	  stuff - checking the qualification and projecting the tuple
 *	  appropriately.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/executor/execScan.rs
 *
 * Ported from execScan.c.
 *
 *-------------------------------------------------------------------------
 */
#![allow(non_snake_case)]

use core::ffi::c_int;

use pg_sys::*;

pg_check_decl!(ExecScan(_, _, _));
pg_check_decl!(ExecAssignScanProjectionInfo(_));
pg_check_decl!(ExecAssignScanProjectionInfoWithVarno(_, _));
pg_check_decl!(ExecScanReScan(_));

/* ----------------------------------------------------------------
 *		ExecScan
 *
 *		Scans the relation using the 'access method' indicated and
 *		returns the next qualifying tuple.
 *		The access method returns the next tuple and ExecScan() is
 *		responsible for checking the tuple returned against the qual-clause.
 *
 *		A 'recheck method' must also be provided that can check an
 *		arbitrary tuple of the relation against any qual conditions
 *		that are implemented internal to the access method.
 *
 *		Conditions:
 *		  -- the "cursor" maintained by the AMI is positioned at the tuple
 *			 returned previously.
 *
 *		Initial States:
 *		  -- the relation indicated is opened for scanning so that the
 *			 "cursor" is positioned before the first qualifying tuple.
 * ----------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecScan(
    node: *mut ScanState,
    accessMtd: ExecScanAccessMtd, /* function returning a tuple */
    recheckMtd: ExecScanRecheckMtd,
) -> *mut TupleTableSlot {
    let epqstate: *mut EPQState;
    let qual: *mut ExprState;
    let projInfo: *mut ProjectionInfo;

    epqstate = (*(*node).ps.state).es_epq_active;
    qual = (*node).ps.qual;
    projInfo = (*node).ps.ps_ProjInfo;

    ExecScanExtended(node, accessMtd, recheckMtd, epqstate, qual, projInfo)
}

/*
 * ExecAssignScanProjectionInfo
 *		Set up projection info for a scan node, if necessary.
 *
 * We can avoid a projection step if the requested tlist exactly matches
 * the underlying tuple type.  If so, we just set ps_ProjInfo to NULL.
 * Note that this case occurs not only for simple "SELECT * FROM ...", but
 * also in most cases where there are joins or other processing nodes above
 * the scan node, because the planner will preferentially generate a matching
 * tlist.
 *
 * The scan slot's descriptor must have been set already.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecAssignScanProjectionInfo(node: *mut ScanState) {
    let scan: *mut Scan = (*node).ps.plan as *mut Scan;
    let tupdesc: TupleDesc = (*(*node).ss_ScanTupleSlot).tts_tupleDescriptor;

    ExecConditionalAssignProjectionInfo(&raw mut (*node).ps, tupdesc, (*scan).scanrelid as c_int);
}

/*
 * ExecAssignScanProjectionInfoWithVarno
 *		As above, but caller can specify varno expected in Vars in the tlist.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecAssignScanProjectionInfoWithVarno(node: *mut ScanState, varno: c_int) {
    let tupdesc: TupleDesc = (*(*node).ss_ScanTupleSlot).tts_tupleDescriptor;

    ExecConditionalAssignProjectionInfo(&raw mut (*node).ps, tupdesc, varno);
}

/*
 * ExecScanReScan
 *
 * This must be called within the ReScan function of any plan node type
 * that uses ExecScan().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecScanReScan(node: *mut ScanState) {
    pg_func!(ExecScanReScan);
    let estate: *mut EState = (*node).ps.state;

    /*
     * We must clear the scan tuple so that observers (e.g., execCurrent.c)
     * can tell that this plan node is not positioned on a tuple.
     */
    ExecClearTuple((*node).ss_ScanTupleSlot);

    /*
     * Rescan EvalPlanQual tuple(s) if we're inside an EvalPlanQual recheck.
     * But don't lose the "blocked" status of blocked target relations.
     */
    if !(*estate).es_epq_active.is_null() {
        let epqstate: *mut EPQState = (*estate).es_epq_active;
        let scanrelid: Index = (*((*node).ps.plan as *mut Scan)).scanrelid;

        if scanrelid > 0 {
            *(*epqstate).relsubs_done.add((scanrelid - 1) as usize) =
                *(*epqstate).relsubs_blocked.add((scanrelid - 1) as usize);
        } else {
            let relids: *mut Bitmapset;
            let mut rtindex: c_int = -1;

            /*
             * If an FDW or custom scan provider has replaced the join with a
             * scan, there are multiple RTIs; reset the relsubs_done flag for
             * all of them.
             */
            if IsA((*node).ps.plan, T_ForeignScan) {
                relids = (*((*node).ps.plan as *mut ForeignScan)).fs_base_relids;
            } else if IsA((*node).ps.plan, T_CustomScan) {
                relids = (*((*node).ps.plan as *mut CustomScan)).custom_relids;
            } else {
                elog!(
                    ERROR,
                    "unexpected scan node: %d",
                    nodeTag((*node).ps.plan) as c_int
                );
            }

            loop {
                rtindex = bms_next_member(relids, rtindex);
                if rtindex < 0 {
                    break;
                }
                Assert!(rtindex > 0);
                *(*epqstate).relsubs_done.offset((rtindex - 1) as isize) =
                    *(*epqstate).relsubs_blocked.offset((rtindex - 1) as isize);
            }
        }
    }
}
