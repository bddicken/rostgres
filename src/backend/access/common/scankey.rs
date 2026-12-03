/*-------------------------------------------------------------------------
 *
 * scankey.rs
 *	  scan key support code
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/access/common/scankey.rs
 *
 * Ported from scankey.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::size_of;

use pg_sys::*;

pg_check_decl!(ScanKeyEntryInitialize(_, _, _, _, _, _, _, _));
pg_check_decl!(ScanKeyInit(_, _, _, _, _));
pg_check_decl!(ScanKeyEntryInitializeWithInfo(_, _, _, _, _, _, _, _));

/*
 * ScanKeyEntryInitialize
 *		Initializes a scan key entry given all the field values.
 *		The target procedure is specified by OID (but can be invalid
 *		if SK_SEARCHNULL or SK_SEARCHNOTNULL is set).
 *
 * Note: CurrentMemoryContext at call should be as long-lived as the ScanKey
 * itself, because that's what will be used for any subsidiary info attached
 * to the ScanKey's FmgrInfo record.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ScanKeyEntryInitialize(
    entry: ScanKey,
    flags: c_int,
    attributeNumber: AttrNumber,
    strategy: StrategyNumber,
    subtype: Oid,
    collation: Oid,
    procedure: RegProcedure,
    argument: Datum,
) {
    (*entry).sk_flags = flags;
    (*entry).sk_attno = attributeNumber;
    (*entry).sk_strategy = strategy;
    (*entry).sk_subtype = subtype;
    (*entry).sk_collation = collation;
    (*entry).sk_argument = argument;
    if RegProcedureIsValid(procedure) {
        fmgr_info(procedure, &raw mut (*entry).sk_func);
    } else {
        Assert!((flags & (SK_SEARCHNULL | SK_SEARCHNOTNULL)) != 0);
        MemSet(&raw mut (*entry).sk_func, 0, size_of::<FmgrInfo>());
    }
}

/*
 * ScanKeyInit
 *		Shorthand version of ScanKeyEntryInitialize: flags and subtype
 *		are assumed to be zero (the usual value), and collation is defaulted.
 *
 * This is the recommended version for hardwired lookups in system catalogs.
 * It cannot handle NULL arguments, unary operators, or nondefault operators,
 * but we need none of those features for most hardwired lookups.
 *
 * We set collation to C_COLLATION_OID always.  This is the correct value
 * for all collation-aware columns in system catalogs, and it will be ignored
 * for other column types, so it's not worth trying to be more finicky.
 *
 * Note: CurrentMemoryContext at call should be as long-lived as the ScanKey
 * itself, because that's what will be used for any subsidiary info attached
 * to the ScanKey's FmgrInfo record.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ScanKeyInit(
    entry: ScanKey,
    attributeNumber: AttrNumber,
    strategy: StrategyNumber,
    procedure: RegProcedure,
    argument: Datum,
) {
    (*entry).sk_flags = 0;
    (*entry).sk_attno = attributeNumber;
    (*entry).sk_strategy = strategy;
    (*entry).sk_subtype = InvalidOid;
    (*entry).sk_collation = C_COLLATION_OID as Oid;
    (*entry).sk_argument = argument;
    fmgr_info(procedure, &raw mut (*entry).sk_func);
}

/*
 * ScanKeyEntryInitializeWithInfo
 *		Initializes a scan key entry using an already-completed FmgrInfo
 *		function lookup record.
 *
 * Note: CurrentMemoryContext at call should be as long-lived as the ScanKey
 * itself, because that's what will be used for any subsidiary info attached
 * to the ScanKey's FmgrInfo record.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ScanKeyEntryInitializeWithInfo(
    entry: ScanKey,
    flags: c_int,
    attributeNumber: AttrNumber,
    strategy: StrategyNumber,
    subtype: Oid,
    collation: Oid,
    finfo: *mut FmgrInfo,
    argument: Datum,
) {
    (*entry).sk_flags = flags;
    (*entry).sk_attno = attributeNumber;
    (*entry).sk_strategy = strategy;
    (*entry).sk_subtype = subtype;
    (*entry).sk_collation = collation;
    (*entry).sk_argument = argument;
    fmgr_info_copy(&raw mut (*entry).sk_func, finfo, CurrentMemoryContext);
}
