/*-------------------------------------------------------------------------
 *
 * logicalfuncs.rs
 *
 *	   Support functions for using logical decoding and management of
 *	   logical replication slots via SQL.
 *
 *
 * Copyright (c) 2012-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/backend/replication/logical/logicalfuncs.rs
 *
 * Ported from logicalfuncs.c.
 *-------------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::{align_of, offset_of, size_of, size_of_val};
use core::ptr::null_mut;

use pg_sys::libc::memset;
use pg_sys::*;

pg_check_decl!(pg_logical_slot_get_changes(_));
pg_check_decl!(pg_logical_slot_peek_changes(_));
pg_check_decl!(pg_logical_slot_get_binary_changes(_));
pg_check_decl!(pg_logical_slot_peek_binary_changes(_));
pg_check_decl!(pg_logical_emit_message_bytea(_));
pg_check_decl!(pg_logical_emit_message_text(_));

/* Private data for writing out data */
#[repr(C)]
struct DecodingOutputState {
    tupstore: *mut Tuplestorestate,
    tupdesc: TupleDesc,
    binary_output: bool,
    returned_rows: int64,
}

/* the layout of the C's struct (checked against the C with sizeof/offsetof) */
const _: () = assert!(size_of::<DecodingOutputState>() == 32);
const _: () = assert!(align_of::<DecodingOutputState>() == 8);
const _: () = assert!(offset_of!(DecodingOutputState, tupstore) == 0);
const _: () = assert!(offset_of!(DecodingOutputState, tupdesc) == 8);
const _: () = assert!(offset_of!(DecodingOutputState, binary_output) == 16);
const _: () = assert!(offset_of!(DecodingOutputState, returned_rows) == 24);

/*
 * Prepare for an output plugin write.
 */
unsafe extern "C" fn LogicalOutputPrepareWrite(
    ctx: *mut LogicalDecodingContext,
    _lsn: XLogRecPtr,
    _xid: TransactionId,
    _last_write: bool,
) {
    resetStringInfo((*ctx).out);
}

/*
 * Perform output plugin write into tuplestore.
 */
unsafe extern "C" fn LogicalOutputWrite(
    ctx: *mut LogicalDecodingContext,
    lsn: XLogRecPtr,
    xid: TransactionId,
    _last_write: bool,
) {
    pg_func!(LogicalOutputWrite);

    /* uninitialized in the C; every element is set before the use */
    let mut values: [Datum; 3] = [0; 3];
    /* uninitialized in the C; memset() fills it */
    let mut nulls: [bool; 3] = [false; 3];
    let p: *mut DecodingOutputState;

    /* SQL Datums can only be of a limited length... */
    /* (the int len is converted to Size for the comparison) */
    if (*(*ctx).out).len as Size > MaxAllocSize - VARHDRSZ as Size {
        elog!(ERROR, "too much output for sql interface");
    }

    p = (*ctx).output_writer_private as *mut DecodingOutputState;

    memset(
        nulls.as_mut_ptr().cast::<c_void>(),
        0,
        size_of_val(&nulls) as _,
    );
    values[0] = LSNGetDatum(lsn);
    values[1] = TransactionIdGetDatum(xid);

    /*
     * Assert ctx->out is in database encoding when we're writing textual
     * output.
     */
    if !(*p).binary_output {
        Assert!(pg_verify_mbstr(
            GetDatabaseEncoding(),
            (*(*ctx).out).data,
            (*(*ctx).out).len,
            false
        ));
    }

    /* ick, but cstring_to_text_with_len works for bytea perfectly fine */
    values[2] = PointerGetDatum(cstring_to_text_with_len(
        (*(*ctx).out).data,
        (*(*ctx).out).len,
    ));

    tuplestore_putvalues((*p).tupstore, (*p).tupdesc, values.as_ptr(), nulls.as_ptr());
    /* (one row per output plugin write: an int64 that does not overflow) */
    (*p).returned_rows += 1;
}

/*
 * Helper function for the various SQL callable logical decoding functions.
 */
/*
 * XL_ROUTINE! names every field of XLogReaderRoutine here, as the C does, so
 * its zeroed rest is empty.  The decoding loop's condition reads
 * ctx->reader->EndRecPtr, which XLogReadRecord() advances through the
 * pointer: clippy cannot see that.
 */
#[allow(clippy::needless_update, clippy::while_immutable_condition)]
unsafe fn pg_logical_slot_get_changes_guts(
    fcinfo: FunctionCallInfo,
    confirm: bool,
    binary: bool,
) -> Datum {
    pg_func!(pg_logical_slot_get_changes_guts);

    let name: Name;
    let upto_lsn: XLogRecPtr;
    let upto_nchanges: int32;
    let rsinfo: *mut ReturnSetInfo = (*fcinfo).resultinfo as *mut ReturnSetInfo;
    let per_query_ctx: MemoryContext;
    let oldcontext: MemoryContext;
    let end_of_wal: XLogRecPtr;
    /* written in the PG_TRY body: initialized (RULES.md section 7) */
    let mut wait_for_wal_lsn: XLogRecPtr = 0;
    /* written in the PG_TRY body: initialized (RULES.md section 7) */
    let mut ctx: *mut LogicalDecodingContext = null_mut();
    let old_resowner: ResourceOwner = CurrentResourceOwner; /* PG_USED_FOR_ASSERTS_ONLY */
    let arr: *mut ArrayType;
    let ndim: Size;
    let mut options: *mut List = NIL;
    let p: *mut DecodingOutputState;

    CheckSlotPermissions();

    CheckLogicalDecodingRequirements(false);

    if PG_ARGISNULL(fcinfo, 0) {
        ereport!(
            ERROR,
            errcode(ERRCODE_NULL_VALUE_NOT_ALLOWED),
            errmsg!("slot name must not be null")
        );
    }
    name = PG_GETARG_NAME(fcinfo, 0);

    if PG_ARGISNULL(fcinfo, 1) {
        upto_lsn = InvalidXLogRecPtr as XLogRecPtr;
    } else {
        upto_lsn = PG_GETARG_LSN(fcinfo, 1);
    }

    if PG_ARGISNULL(fcinfo, 2) {
        upto_nchanges = 0;
    } else {
        upto_nchanges = PG_GETARG_INT32(fcinfo, 2);
    }

    if PG_ARGISNULL(fcinfo, 3) {
        ereport!(
            ERROR,
            errcode(ERRCODE_NULL_VALUE_NOT_ALLOWED),
            errmsg!("options array must not be null")
        );
    }
    arr = PG_GETARG_ARRAYTYPE_P(fcinfo, 3);

    /* state to write output to */
    p = palloc0_object::<DecodingOutputState>();

    (*p).binary_output = binary;

    per_query_ctx = (*(*rsinfo).econtext).ecxt_per_query_memory;
    oldcontext = MemoryContextSwitchTo(per_query_ctx);

    /* Deconstruct options array */
    /* (the int is converted to Size) */
    ndim = ARR_NDIM(arr) as Size;
    if ndim > 1 {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("array must be one-dimensional")
        );
    } else if array_contains_nulls(arr) {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("array must not contain nulls")
        );
    } else if ndim == 1 {
        let mut nelems: c_int = 0;
        let mut datum_opts: *mut Datum = null_mut();
        let mut i: c_int;

        Assert!(ARR_ELEMTYPE(arr) == TEXTOID as Oid);

        deconstruct_array_builtin(
            arr,
            TEXTOID as Oid,
            &raw mut datum_opts,
            null_mut(),
            &raw mut nelems,
        );

        if nelems % 2 != 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!("array must have even number of elements")
            );
        }

        /* (i + 1 < nelems: nelems is even) */
        i = 0;
        while i < nelems {
            let optname: *mut c_char = TextDatumGetCString(*datum_opts.offset(i as isize));
            let opt: *mut c_char = TextDatumGetCString(*datum_opts.offset((i + 1) as isize));

            options = lappend(
                options,
                makeDefElem(optname, makeString(opt) as *mut Node, -1).cast::<c_void>(),
            );
            i += 2;
        }
    }

    InitMaterializedSRF(fcinfo, 0);
    (*p).tupstore = (*rsinfo).setResult;
    (*p).tupdesc = (*rsinfo).setDesc;

    /*
     * Compute the current end-of-wal.
     */
    if !RecoveryInProgress() {
        end_of_wal = GetFlushRecPtr(null_mut());
    } else {
        end_of_wal = GetXLogReplayRecPtr(null_mut());
    }

    ReplicationSlotAcquire(NameStr(name), true, true);

    let mut pg_try = PG_TRY(|| {
        /* restart at slot's confirmed_flush */
        ctx = CreateDecodingContext(
            InvalidXLogRecPtr as XLogRecPtr,
            options,
            false,
            XL_ROUTINE!(
                page_read: Some(read_local_xlog_page),
                segment_open: Some(wal_segment_open),
                segment_close: Some(wal_segment_close),
            ),
            Some(LogicalOutputPrepareWrite),
            Some(LogicalOutputWrite),
            None,
        );

        MemoryContextSwitchTo(oldcontext);

        /*
         * Check whether the output plugin writes textual output if that's
         * what we need.
         */
        if !binary && (*ctx).options.output_type != OUTPUT_PLUGIN_TEXTUAL_OUTPUT {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!(
                    "logical decoding output plugin \"%s\" produces binary output, but function \"%s\" expects textual data",
                    NameStr(&raw const (*MyReplicationSlot).data.plugin),
                    format_procedure((*(*fcinfo).flinfo).fn_oid)
                )
            );
        }

        /*
         * Wait for specified streaming replication standby servers (if any)
         * to confirm receipt of WAL up to wait_for_wal_lsn.
         */
        if !XLogRecPtrIsValid(upto_lsn) {
            wait_for_wal_lsn = end_of_wal;
        } else {
            wait_for_wal_lsn = Min(upto_lsn, end_of_wal);
        }

        WaitForStandbyConfirmation(wait_for_wal_lsn);

        (*ctx).output_writer_private = p.cast::<c_void>();

        /*
         * Decoding of WAL must start at restart_lsn so that the entirety of
         * xacts that committed after the slot's confirmed_flush can be
         * accumulated into reorder buffers.
         */
        XLogBeginRead((*ctx).reader, (*MyReplicationSlot).data.restart_lsn);

        /* invalidate non-timetravel entries */
        InvalidateSystemCaches();

        /* Decode until we run out of records */
        while (*(*ctx).reader).EndRecPtr < end_of_wal {
            let record: *mut XLogRecord;
            let mut errm: *mut c_char = null_mut();

            record = XLogReadRecord((*ctx).reader, &raw mut errm);
            if !errm.is_null() {
                elog!(
                    ERROR,
                    "could not find record for logical decoding: %s",
                    errm
                );
            }

            /*
             * The {begin_txn,change,commit_txn}_wrapper callbacks above will
             * store the description into our tuplestore.
             */
            if !record.is_null() {
                LogicalDecodingProcessRecord(ctx, (*ctx).reader);

                /*
                 * We used to have bugs where logical decoding would fail to
                 * preserve the resource owner.  Verify that that doesn't
                 * happen anymore.  XXX this could be removed once it's been
                 * battle-tested.
                 */
                Assert!(CurrentResourceOwner == old_resowner);
            }

            /* check limits */
            if XLogRecPtrIsValid(upto_lsn) && upto_lsn <= (*(*ctx).reader).EndRecPtr {
                break;
            }
            /* (the int32 is converted to int64 for the comparison) */
            if upto_nchanges != 0 && upto_nchanges as int64 <= (*p).returned_rows {
                break;
            }
            CHECK_FOR_INTERRUPTS();
        }

        /*
         * Next time, start where we left off. (Hunting things, the family
         * business..)
         */
        if XLogRecPtrIsValid((*(*ctx).reader).EndRecPtr) && confirm {
            LogicalConfirmReceivedLocation((*(*ctx).reader).EndRecPtr);

            /*
             * If only the confirmed_flush_lsn has changed the slot won't get
             * marked as dirty by the above. Callers on the walsender
             * interface are expected to keep track of their own progress and
             * don't need it written out. But SQL-interface users cannot
             * specify their own start positions and it's harder for them to
             * keep track of their progress, so we should make more of an
             * effort to save it for them.
             *
             * Dirty the slot so it's written out at the next checkpoint.
             * We'll still lose its position on crash, as documented, but it's
             * better than always losing the position even on clean restart.
             */
            ReplicationSlotMarkDirty();
        }

        /* free context, call shutdown callback */
        FreeDecodingContext(ctx);

        ReplicationSlotRelease();
        InvalidateSystemCaches();
    });
    if PG_CATCH(&mut pg_try) {
        /* clear all timetravel entries */
        InvalidateSystemCaches();

        PG_RE_THROW();
    }
    PG_END_TRY(pg_try);

    0 as Datum
}

/*
 * SQL function returning the changestream as text, consuming the data.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_logical_slot_get_changes(fcinfo: FunctionCallInfo) -> Datum {
    pg_logical_slot_get_changes_guts(fcinfo, true, false)
}

/*
 * SQL function returning the changestream as text, only peeking ahead.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_logical_slot_peek_changes(fcinfo: FunctionCallInfo) -> Datum {
    pg_logical_slot_get_changes_guts(fcinfo, false, false)
}

/*
 * SQL function returning the changestream in binary, consuming the data.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_logical_slot_get_binary_changes(fcinfo: FunctionCallInfo) -> Datum {
    pg_logical_slot_get_changes_guts(fcinfo, true, true)
}

/*
 * SQL function returning the changestream in binary, only peeking ahead.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_logical_slot_peek_binary_changes(fcinfo: FunctionCallInfo) -> Datum {
    pg_logical_slot_get_changes_guts(fcinfo, false, true)
}

/*
 * SQL function for writing logical decoding message into WAL.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_logical_emit_message_bytea(fcinfo: FunctionCallInfo) -> Datum {
    let transactional: bool = PG_GETARG_BOOL(fcinfo, 0);
    let prefix: *mut c_char = text_to_cstring(PG_GETARG_TEXT_PP(fcinfo, 1));
    let data: *mut bytea = PG_GETARG_BYTEA_PP(fcinfo, 2);
    let flush: bool = PG_GETARG_BOOL(fcinfo, 3);
    let lsn: XLogRecPtr;

    lsn = LogLogicalMessage(
        prefix,
        VARDATA_ANY(data),
        VARSIZE_ANY_EXHDR(data),
        transactional,
        flush,
    );
    LSNGetDatum(lsn)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_logical_emit_message_text(fcinfo: FunctionCallInfo) -> Datum {
    /* bytea and text are compatible */
    pg_logical_emit_message_bytea(fcinfo)
}
