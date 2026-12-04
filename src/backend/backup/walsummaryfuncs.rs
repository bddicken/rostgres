/*-------------------------------------------------------------------------
 *
 * walsummaryfuncs.rs
 *	  SQL-callable functions for accessing WAL summary data.
 *
 * Portions Copyright (c) 2010-2026, PostgreSQL Global Development Group
 *
 * src/backend/backup/walsummaryfuncs.rs
 *
 * Ported from walsummaryfuncs.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::{MaybeUninit, size_of_val};
use core::ptr::null_mut;

use pg_sys::libc::memset;
use pg_sys::*;

pg_check_decl!(pg_available_wal_summaries(_));
pg_check_decl!(pg_wal_summary_contents(_));
pg_check_decl!(pg_get_wal_summarizer_state(_));

/* #define NUM_WS_ATTS			3 */
const NUM_WS_ATTS: usize = 3;
/* #define NUM_SUMMARY_ATTS	6 */
const NUM_SUMMARY_ATTS: usize = 6;
/* #define NUM_STATE_ATTS		4 */
const NUM_STATE_ATTS: usize = 4;
/* #define MAX_BLOCKS_PER_CALL	256: an int */
const MAX_BLOCKS_PER_CALL: c_int = 256;

/*
 * List the WAL summary files available in pg_wal/summaries.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_available_wal_summaries(fcinfo: FunctionCallInfo) -> Datum {
    let rsi: *mut ReturnSetInfo;
    let wslist: *mut List;
    let mut lc: *mut ListCell;
    let mut values: [Datum; NUM_WS_ATTS] = [0; NUM_WS_ATTS]; /* uninitialized in the C */
    let mut nulls: [bool; NUM_WS_ATTS] = [false; NUM_WS_ATTS]; /* uninitialized in the C */

    InitMaterializedSRF(fcinfo, 0);
    rsi = (*fcinfo).resultinfo as *mut ReturnSetInfo;

    memset(nulls.as_mut_ptr() as *mut c_void, 0, size_of_val(&nulls));

    wslist = GetWalSummaries(
        0,
        InvalidXLogRecPtr as XLogRecPtr,
        InvalidXLogRecPtr as XLogRecPtr,
    );
    foreach!(lc, wslist, {
        let ws: *mut WalSummaryFile = *lfirst(lc) as *mut WalSummaryFile;
        let tuple: HeapTuple;

        CHECK_FOR_INTERRUPTS();

        values[0] = Int64GetDatum((*ws).tli as int64);
        values[1] = LSNGetDatum((*ws).start_lsn);
        values[2] = LSNGetDatum((*ws).end_lsn);

        tuple = heap_form_tuple((*rsi).setDesc, values.as_ptr(), nulls.as_ptr());
        tuplestore_puttuple((*rsi).setResult, tuple);
    });

    0 as Datum
}

/*
 * List the contents of a WAL summary file identified by TLI, start LSN,
 * and end LSN.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_wal_summary_contents(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_wal_summary_contents);
    let rsi: *mut ReturnSetInfo;
    let mut values: [Datum; NUM_SUMMARY_ATTS] = [0; NUM_SUMMARY_ATTS]; /* uninitialized in the C */
    let mut nulls: [bool; NUM_SUMMARY_ATTS] = [false; NUM_SUMMARY_ATTS]; /* uninitialized in the C */
    let mut ws: WalSummaryFile = core::mem::zeroed(); /* uninitialized in the C */
    let mut io: WalSummaryIO = core::mem::zeroed(); /* uninitialized in the C */
    let reader: *mut BlockRefTableReader;
    let raw_tli: int64;
    let mut rlocator: MaybeUninit<RelFileLocator> = MaybeUninit::uninit();
    let mut forknum: MaybeUninit<ForkNumber> = MaybeUninit::uninit();
    let mut limit_block: MaybeUninit<BlockNumber> = MaybeUninit::uninit();

    InitMaterializedSRF(fcinfo, 0);
    rsi = (*fcinfo).resultinfo as *mut ReturnSetInfo;
    memset(nulls.as_mut_ptr() as *mut c_void, 0, size_of_val(&nulls));

    /*
     * Since the timeline could at least in theory be more than 2^31, and
     * since we don't have unsigned types at the SQL level, it is passed as a
     * 64-bit integer. Test whether it's out of range.
     */
    raw_tli = PG_GETARG_INT64(fcinfo, 0);
    /* int64 against the int PG_INT32_MAX, converted to int64 */
    if raw_tli < 1 || raw_tli > PG_INT32_MAX as int64 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("invalid timeline %lld", raw_tli)
        );
    }

    /* Prepare to read the specified WAL summary file. */
    ws.tli = raw_tli as TimeLineID;
    ws.start_lsn = PG_GETARG_LSN(fcinfo, 1);
    ws.end_lsn = PG_GETARG_LSN(fcinfo, 2);
    io.filepos = 0;
    io.file = OpenWalSummaryFile(&raw mut ws, false);
    reader = CreateBlockRefTableReader(
        Some(ReadWalSummary),
        (&raw mut io).cast::<c_void>(),
        FilePathName(io.file),
        Some(ReportWalSummaryError),
        null_mut(),
    );

    /* Loop over relation forks. */
    while BlockRefTableReaderNextRelation(
        reader,
        rlocator.as_mut_ptr(),
        forknum.as_mut_ptr(),
        limit_block.as_mut_ptr(),
    ) {
        let mut blocks: MaybeUninit<[BlockNumber; MAX_BLOCKS_PER_CALL as usize]> =
            MaybeUninit::uninit();
        let mut tuple: HeapTuple;

        CHECK_FOR_INTERRUPTS();

        values[0] = ObjectIdGetDatum((*rlocator.as_ptr()).relNumber);
        values[1] = ObjectIdGetDatum((*rlocator.as_ptr()).spcOid);
        values[2] = ObjectIdGetDatum((*rlocator.as_ptr()).dbOid);
        values[3] = Int16GetDatum(*forknum.as_ptr() as int16);

        /*
         * If the limit block is not InvalidBlockNumber, emit an extra row
         * with that block number and limit_block = true.
         *
         * There is no point in doing this when the limit_block is
         * InvalidBlockNumber, because no block with that number or any higher
         * number can ever exist.
         */
        if BlockNumberIsValid(*limit_block.as_ptr()) {
            values[4] = Int64GetDatum(*limit_block.as_ptr() as int64);
            values[5] = BoolGetDatum(true);

            tuple = heap_form_tuple((*rsi).setDesc, values.as_ptr(), nulls.as_ptr());
            tuplestore_puttuple((*rsi).setResult, tuple);
        }

        /* Loop over blocks within the current relation fork. */
        loop {
            let nblocks: c_uint;
            let mut i: c_uint;

            CHECK_FOR_INTERRUPTS();

            nblocks = BlockRefTableReaderGetBlocks(
                reader,
                blocks.as_mut_ptr().cast::<BlockNumber>(),
                MAX_BLOCKS_PER_CALL,
            );
            if nblocks == 0 {
                break;
            }

            /*
             * For each block that we specifically know to have been modified,
             * emit a row with that block number and limit_block = false.
             */
            values[5] = BoolGetDatum(false);
            i = 0;
            while i < nblocks {
                values[4] =
                    Int64GetDatum(*blocks.as_ptr().cast::<BlockNumber>().add(i as usize) as int64);

                tuple = heap_form_tuple((*rsi).setDesc, values.as_ptr(), nulls.as_ptr());
                tuplestore_puttuple((*rsi).setResult, tuple);
                i += 1;
            }
        }
    }

    /* Cleanup */
    DestroyBlockRefTableReader(reader);
    FileClose(io.file);

    0 as Datum
}

/*
 * Returns information about the state of the WAL summarizer process.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_get_wal_summarizer_state(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_get_wal_summarizer_state);
    let mut values: [Datum; NUM_STATE_ATTS] = [0; NUM_STATE_ATTS]; /* uninitialized in the C */
    let mut nulls: [bool; NUM_STATE_ATTS] = [false; NUM_STATE_ATTS]; /* uninitialized in the C */
    let mut summarized_tli: TimeLineID = 0; /* uninitialized in the C */
    let mut summarized_lsn: XLogRecPtr = 0; /* uninitialized in the C */
    let mut pending_lsn: XLogRecPtr = 0; /* uninitialized in the C */
    let mut summarizer_pid: c_int = 0; /* uninitialized in the C */
    let mut tupdesc: TupleDesc = null_mut(); /* uninitialized in the C */
    let htup: HeapTuple;

    GetWalSummarizerState(
        &raw mut summarized_tli,
        &raw mut summarized_lsn,
        &raw mut pending_lsn,
        &raw mut summarizer_pid,
    );

    if get_call_result_type(fcinfo, null_mut(), &raw mut tupdesc) != TYPEFUNC_COMPOSITE {
        elog!(ERROR, "return type must be a row type");
    }

    memset(nulls.as_mut_ptr() as *mut c_void, 0, size_of_val(&nulls));

    values[0] = Int64GetDatum(summarized_tli as int64);
    values[1] = LSNGetDatum(summarized_lsn);
    values[2] = LSNGetDatum(pending_lsn);

    if summarizer_pid < 0 {
        nulls[3] = true;
    } else {
        values[3] = Int32GetDatum(summarizer_pid);
    }

    htup = heap_form_tuple(tupdesc, values.as_ptr(), nulls.as_ptr());

    /* PG_RETURN_DATUM(HeapTupleGetDatum(htup)) */
    HeapTupleGetDatum(htup)
}
