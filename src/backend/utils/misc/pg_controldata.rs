/*-------------------------------------------------------------------------
 *
 * pg_controldata.rs
 *
 * Routines to expose the contents of the control data file via
 * a set of SQL functions.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/utils/misc/pg_controldata.rs
 *
 * Ported from pg_controldata.c.
 *
 * Port notes.
 *
 * The values and nulls arrays, segno and xlogfilename are uninitialized in
 * the C and zeroed here; every element is set before use.  Each unsigned
 * field passed to Int32GetDatum() or Int64GetDatum() is converted to the
 * signed parameter type, as the C's implicit conversion does.  ControlFileLock
 * is the generated twin of lwlocknames.h's macro.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::c_char;
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(pg_control_system(_));
pg_check_decl!(pg_control_checkpoint(_));
pg_check_decl!(pg_control_recovery(_));
pg_check_decl!(pg_control_init(_));

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_control_system(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_control_system);
    /* uninitialized in the C */
    let mut values: [Datum; 4] = [0; 4];
    /* uninitialized in the C */
    let mut nulls: [bool; 4] = [false; 4];
    let mut tupdesc: TupleDesc = null_mut();
    let htup: HeapTuple;
    let ControlFile: *mut ControlFileData;
    let mut crc_ok: bool = false;

    if get_call_result_type(fcinfo, null_mut(), &raw mut tupdesc) != TYPEFUNC_COMPOSITE {
        elog!(ERROR, "return type must be a row type");
    }

    /* read the control file */
    LWLockAcquire(ControlFileLock(), LW_SHARED);
    ControlFile = get_controlfile(DataDir, &raw mut crc_ok);
    LWLockRelease(ControlFileLock());
    if !crc_ok {
        ereport!(
            ERROR,
            errmsg!("calculated CRC checksum does not match value stored in file")
        );
    }

    values[0] = Int32GetDatum((*ControlFile).pg_control_version as int32);
    nulls[0] = false;

    values[1] = Int32GetDatum((*ControlFile).catalog_version_no as int32);
    nulls[1] = false;

    values[2] = Int64GetDatum((*ControlFile).system_identifier as int64);
    nulls[2] = false;

    values[3] = TimestampTzGetDatum(time_t_to_timestamptz((*ControlFile).time));
    nulls[3] = false;

    htup = heap_form_tuple(tupdesc, values.as_ptr(), nulls.as_ptr());

    return HeapTupleGetDatum(htup);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_control_checkpoint(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_control_checkpoint);
    /* uninitialized in the C */
    let mut values: [Datum; 19] = [0; 19];
    /* uninitialized in the C */
    let mut nulls: [bool; 19] = [false; 19];
    let mut tupdesc: TupleDesc = null_mut();
    let htup: HeapTuple;
    let ControlFile: *mut ControlFileData;
    /* uninitialized in the C */
    let mut segno: XLogSegNo = 0;
    /* uninitialized in the C */
    let mut xlogfilename: [c_char; MAXFNAMELEN as usize] = [0; MAXFNAMELEN as usize];
    let mut crc_ok: bool = false;

    if get_call_result_type(fcinfo, null_mut(), &raw mut tupdesc) != TYPEFUNC_COMPOSITE {
        elog!(ERROR, "return type must be a row type");
    }

    /* Read the control file. */
    LWLockAcquire(ControlFileLock(), LW_SHARED);
    ControlFile = get_controlfile(DataDir, &raw mut crc_ok);
    LWLockRelease(ControlFileLock());
    if !crc_ok {
        ereport!(
            ERROR,
            errmsg!("calculated CRC checksum does not match value stored in file")
        );
    }

    /*
     * Calculate name of the WAL file containing the latest checkpoint's REDO
     * start point.
     */
    XLByteToSeg(
        (*ControlFile).checkPointCopy.redo,
        &raw mut segno,
        wal_segment_size,
    );
    XLogFileName(
        xlogfilename.as_mut_ptr(),
        (*ControlFile).checkPointCopy.ThisTimeLineID,
        segno,
        wal_segment_size,
    );

    /* Populate the values and null arrays */
    values[0] = LSNGetDatum((*ControlFile).checkPoint);
    nulls[0] = false;

    values[1] = LSNGetDatum((*ControlFile).checkPointCopy.redo);
    nulls[1] = false;

    values[2] = CStringGetTextDatum(xlogfilename.as_ptr());
    nulls[2] = false;

    values[3] = Int32GetDatum((*ControlFile).checkPointCopy.ThisTimeLineID as int32);
    nulls[3] = false;

    values[4] = Int32GetDatum((*ControlFile).checkPointCopy.PrevTimeLineID as int32);
    nulls[4] = false;

    values[5] = BoolGetDatum((*ControlFile).checkPointCopy.fullPageWrites);
    nulls[5] = false;

    values[6] = BoolGetDatum((*ControlFile).checkPointCopy.logicalDecodingEnabled);
    nulls[6] = false;

    values[7] = CStringGetTextDatum(psprintf!(
        "%u:%u",
        EpochFromFullTransactionId((*ControlFile).checkPointCopy.nextXid),
        XidFromFullTransactionId((*ControlFile).checkPointCopy.nextXid)
    ));
    nulls[7] = false;

    values[8] = ObjectIdGetDatum((*ControlFile).checkPointCopy.nextOid);
    nulls[8] = false;

    values[9] = TransactionIdGetDatum((*ControlFile).checkPointCopy.nextMulti);
    nulls[9] = false;

    values[10] = Int64GetDatum((*ControlFile).checkPointCopy.nextMultiOffset as int64);
    nulls[10] = false;

    values[11] = TransactionIdGetDatum((*ControlFile).checkPointCopy.oldestXid);
    nulls[11] = false;

    values[12] = ObjectIdGetDatum((*ControlFile).checkPointCopy.oldestXidDB);
    nulls[12] = false;

    values[13] = TransactionIdGetDatum((*ControlFile).checkPointCopy.oldestActiveXid);
    nulls[13] = false;

    values[14] = TransactionIdGetDatum((*ControlFile).checkPointCopy.oldestMulti);
    nulls[14] = false;

    values[15] = ObjectIdGetDatum((*ControlFile).checkPointCopy.oldestMultiDB);
    nulls[15] = false;

    values[16] = TransactionIdGetDatum((*ControlFile).checkPointCopy.oldestCommitTsXid);
    nulls[16] = false;

    values[17] = TransactionIdGetDatum((*ControlFile).checkPointCopy.newestCommitTsXid);
    nulls[17] = false;

    values[18] = TimestampTzGetDatum(time_t_to_timestamptz((*ControlFile).checkPointCopy.time));
    nulls[18] = false;

    htup = heap_form_tuple(tupdesc, values.as_ptr(), nulls.as_ptr());

    return HeapTupleGetDatum(htup);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_control_recovery(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_control_recovery);
    /* uninitialized in the C */
    let mut values: [Datum; 5] = [0; 5];
    /* uninitialized in the C */
    let mut nulls: [bool; 5] = [false; 5];
    let mut tupdesc: TupleDesc = null_mut();
    let htup: HeapTuple;
    let ControlFile: *mut ControlFileData;
    let mut crc_ok: bool = false;

    if get_call_result_type(fcinfo, null_mut(), &raw mut tupdesc) != TYPEFUNC_COMPOSITE {
        elog!(ERROR, "return type must be a row type");
    }

    /* read the control file */
    LWLockAcquire(ControlFileLock(), LW_SHARED);
    ControlFile = get_controlfile(DataDir, &raw mut crc_ok);
    LWLockRelease(ControlFileLock());
    if !crc_ok {
        ereport!(
            ERROR,
            errmsg!("calculated CRC checksum does not match value stored in file")
        );
    }

    values[0] = LSNGetDatum((*ControlFile).minRecoveryPoint);
    nulls[0] = false;

    values[1] = Int32GetDatum((*ControlFile).minRecoveryPointTLI as int32);
    nulls[1] = false;

    values[2] = LSNGetDatum((*ControlFile).backupStartPoint);
    nulls[2] = false;

    values[3] = LSNGetDatum((*ControlFile).backupEndPoint);
    nulls[3] = false;

    values[4] = BoolGetDatum((*ControlFile).backupEndRequired);
    nulls[4] = false;

    htup = heap_form_tuple(tupdesc, values.as_ptr(), nulls.as_ptr());

    return HeapTupleGetDatum(htup);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_control_init(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_control_init);
    /* uninitialized in the C */
    let mut values: [Datum; 12] = [0; 12];
    /* uninitialized in the C */
    let mut nulls: [bool; 12] = [false; 12];
    let mut tupdesc: TupleDesc = null_mut();
    let htup: HeapTuple;
    let ControlFile: *mut ControlFileData;
    let mut crc_ok: bool = false;

    if get_call_result_type(fcinfo, null_mut(), &raw mut tupdesc) != TYPEFUNC_COMPOSITE {
        elog!(ERROR, "return type must be a row type");
    }

    /* read the control file */
    LWLockAcquire(ControlFileLock(), LW_SHARED);
    ControlFile = get_controlfile(DataDir, &raw mut crc_ok);
    LWLockRelease(ControlFileLock());
    if !crc_ok {
        ereport!(
            ERROR,
            errmsg!("calculated CRC checksum does not match value stored in file")
        );
    }

    values[0] = Int32GetDatum((*ControlFile).maxAlign as int32);
    nulls[0] = false;

    values[1] = Int32GetDatum((*ControlFile).blcksz as int32);
    nulls[1] = false;

    values[2] = Int32GetDatum((*ControlFile).relseg_size as int32);
    nulls[2] = false;

    values[3] = Int32GetDatum((*ControlFile).xlog_blcksz as int32);
    nulls[3] = false;

    values[4] = Int32GetDatum((*ControlFile).xlog_seg_size as int32);
    nulls[4] = false;

    values[5] = Int32GetDatum((*ControlFile).nameDataLen as int32);
    nulls[5] = false;

    values[6] = Int32GetDatum((*ControlFile).indexMaxKeys as int32);
    nulls[6] = false;

    values[7] = Int32GetDatum((*ControlFile).toast_max_chunk_size as int32);
    nulls[7] = false;

    values[8] = Int32GetDatum((*ControlFile).loblksize as int32);
    nulls[8] = false;

    values[9] = BoolGetDatum((*ControlFile).float8ByVal);
    nulls[9] = false;

    values[10] = Int32GetDatum((*ControlFile).data_checksum_version_init as int32);
    nulls[10] = false;

    values[11] = BoolGetDatum((*ControlFile).default_char_signedness);
    nulls[11] = false;

    htup = heap_form_tuple(tupdesc, values.as_ptr(), nulls.as_ptr());

    return HeapTupleGetDatum(htup);
}
