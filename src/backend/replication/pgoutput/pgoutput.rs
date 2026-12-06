/*-------------------------------------------------------------------------
 *
 * pgoutput.rs
 *		Logical Replication output plugin
 *
 * Copyright (c) 2012-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *		  src/backend/replication/pgoutput/pgoutput.rs
 *
 * Ported from pgoutput.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_ulong, c_void};
use core::mem::{MaybeUninit, align_of, offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{errno, memcpy, memset, strcmp, strtoul};
use pg_sys::*;

pg_check_decl!(_PG_output_plugin_init(_));

PG_MODULE_MAGIC_EXT!(
    .name = c"pgoutput",
    .version = PG_VERSION
);

static mut publications_valid: bool = false;

/*
 * Only 3 publication actions are used for row filtering ("insert", "update",
 * "delete"). See RelationSyncEntry.exprstate[].
 */
/* enum RowFilterPubAction */
const PUBACTION_INSERT: c_int = 0;
const PUBACTION_UPDATE: c_int = 1;
const PUBACTION_DELETE: c_int = 2;

const NUM_ROWFILTER_PUBACTIONS: c_int = PUBACTION_DELETE + 1;

/*
 * Entry in the map used to remember which relation schemas we sent.
 *
 * The schema_sent flag determines if the current schema record for the
 * relation (and for its ancestor if publish_as_relid is set) was already
 * sent to the subscriber (in which case we don't need to send it again).
 *
 * The schema cache on downstream is however updated only at commit time,
 * and with streamed transactions the commit order may be different from
 * the order the transactions are sent in. Also, the (sub) transactions
 * might get aborted so we need to send the schema for each (sub) transaction
 * so that we don't lose the schema information on abort. For handling this,
 * we maintain the list of xids (streamed_txns) for those we have already sent
 * the schema.
 *
 * For partitions, 'pubactions' considers not only the table's own
 * publications, but also those of all of its ancestors.
 */
#[repr(C)]
struct RelationSyncEntry {
    relid: Oid, /* relation oid */

    replicate_valid: bool, /* overall validity flag for entry */

    schema_sent: bool,

    /*
     * This will be PUBLISH_GENCOLS_STORED if the relation contains generated
     * columns and the 'publish_generated_columns' parameter is set to
     * PUBLISH_GENCOLS_STORED. Otherwise, it will be PUBLISH_GENCOLS_NONE,
     * indicating that no generated columns should be published, unless
     * explicitly specified in the column list.
     */
    include_gencols_type: PublishGencolsType,
    streamed_txns: *mut List, /* streamed toplevel transactions with this
                               * schema */

    /* are we publishing this rel? */
    pubactions: PublicationActions,

    /*
     * ExprState array for row filter. Different publication actions don't
     * allow multiple expressions to always be combined into one, because
     * updates or deletes restrict the column in expression to be part of the
     * replica identity index whereas inserts do not have this restriction, so
     * there is one ExprState per publication action.
     */
    exprstate: [*mut ExprState; NUM_ROWFILTER_PUBACTIONS as usize],
    estate: *mut EState,           /* executor state used for row filter */
    new_slot: *mut TupleTableSlot, /* slot for storing new tuple */
    old_slot: *mut TupleTableSlot, /* slot for storing old tuple */

    /*
     * OID of the relation to publish changes as.  For a partition, this may
     * be set to one of its ancestors whose schema will be used when
     * replicating changes, if publish_via_partition_root is set for the
     * publication.
     */
    publish_as_relid: Oid,

    /*
     * Map used when replicating using an ancestor's schema to convert tuples
     * from partition's type to the ancestor's; NULL if publish_as_relid is
     * same as 'relid' or if unnecessary due to partition and the ancestor
     * having identical TupleDesc.
     */
    attrmap: *mut AttrMap,

    /*
     * Columns included in the publication, or NULL if all columns are
     * included implicitly.  Note that the attnums in this bitmap are not
     * shifted by FirstLowInvalidHeapAttributeNumber.
     */
    columns: *mut Bitmapset,

    /*
     * Private context to store additional data for this entry - state for the
     * row filter expressions, column list, etc.
     */
    entry_cxt: MemoryContext,
}

/* the layout of the C's struct (sizeof/offsetof from the C compiler) */
const _: () = assert!(size_of::<RelationSyncEntry>() == 112);
const _: () = assert!(align_of::<RelationSyncEntry>() == 8);
const _: () = assert!(offset_of!(RelationSyncEntry, relid) == 0);
const _: () = assert!(offset_of!(RelationSyncEntry, replicate_valid) == 4);
const _: () = assert!(offset_of!(RelationSyncEntry, schema_sent) == 5);
const _: () = assert!(offset_of!(RelationSyncEntry, include_gencols_type) == 8);
const _: () = assert!(offset_of!(RelationSyncEntry, streamed_txns) == 16);
const _: () = assert!(offset_of!(RelationSyncEntry, pubactions) == 24);
const _: () = assert!(offset_of!(RelationSyncEntry, exprstate) == 32);
const _: () = assert!(offset_of!(RelationSyncEntry, estate) == 56);
const _: () = assert!(offset_of!(RelationSyncEntry, new_slot) == 64);
const _: () = assert!(offset_of!(RelationSyncEntry, old_slot) == 72);
const _: () = assert!(offset_of!(RelationSyncEntry, publish_as_relid) == 80);
const _: () = assert!(offset_of!(RelationSyncEntry, attrmap) == 88);
const _: () = assert!(offset_of!(RelationSyncEntry, columns) == 96);
const _: () = assert!(offset_of!(RelationSyncEntry, entry_cxt) == 104);

/*
 * Maintain a per-transaction level variable to track whether the transaction
 * has sent BEGIN. BEGIN is only sent when the first change in a transaction
 * is processed. This makes it possible to skip sending a pair of BEGIN/COMMIT
 * messages for empty transactions which saves network bandwidth.
 *
 * This optimization is not used for prepared transactions because if the
 * WALSender restarts after prepare of a transaction and before commit prepared
 * of the same transaction then we won't be able to figure out if we have
 * skipped sending BEGIN/PREPARE of a transaction as it was empty. This is
 * because we would have lost the in-memory txndata information that was
 * present prior to the restart. This will result in sending a spurious
 * COMMIT PREPARED without a corresponding prepared transaction at the
 * downstream which would lead to an error when it tries to process it.
 *
 * XXX We could achieve this optimization by changing protocol to send
 * additional information so that downstream can detect that the corresponding
 * prepare has not been sent. However, adding such a check for every
 * transaction in the downstream could be costly so we might want to do it
 * optionally.
 *
 * We also don't have this optimization for streamed transactions because
 * they can contain prepared transactions.
 */
#[repr(C)]
struct PGOutputTxnData {
    sent_begin_txn: bool, /* flag indicating whether BEGIN has been sent */
}

/* the layout of the C's struct (sizeof/offsetof from the C compiler) */
const _: () = assert!(size_of::<PGOutputTxnData>() == 1);
const _: () = assert!(align_of::<PGOutputTxnData>() == 1);

/* Map used to remember which relation schemas we sent. */
static mut RelationSyncCache: *mut HTAB = null_mut();

/* row filter routines */

/* column list routines */

/*
 * Specify output plugin callbacks
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _PG_output_plugin_init(cb: *mut OutputPluginCallbacks) {
    (*cb).startup_cb = Some(pgoutput_startup);
    (*cb).begin_cb = Some(pgoutput_begin_txn);
    (*cb).change_cb = Some(pgoutput_change);
    (*cb).truncate_cb = Some(pgoutput_truncate);
    (*cb).message_cb = Some(pgoutput_message);
    (*cb).commit_cb = Some(pgoutput_commit_txn);

    (*cb).begin_prepare_cb = Some(pgoutput_begin_prepare_txn);
    (*cb).prepare_cb = Some(pgoutput_prepare_txn);
    (*cb).commit_prepared_cb = Some(pgoutput_commit_prepared_txn);
    (*cb).rollback_prepared_cb = Some(pgoutput_rollback_prepared_txn);
    (*cb).filter_by_origin_cb = Some(pgoutput_origin_filter);
    (*cb).shutdown_cb = Some(pgoutput_shutdown);

    /* transaction streaming */
    (*cb).stream_start_cb = Some(pgoutput_stream_start);
    (*cb).stream_stop_cb = Some(pgoutput_stream_stop);
    (*cb).stream_abort_cb = Some(pgoutput_stream_abort);
    (*cb).stream_commit_cb = Some(pgoutput_stream_commit);
    (*cb).stream_change_cb = Some(pgoutput_change);
    (*cb).stream_message_cb = Some(pgoutput_message);
    (*cb).stream_truncate_cb = Some(pgoutput_truncate);
    /* transaction streaming - two-phase commit */
    (*cb).stream_prepare_cb = Some(pgoutput_stream_prepare_txn);
}

unsafe fn parse_output_parameters(options: *mut List, data: *mut PGOutputData) {
    pg_func!(parse_output_parameters);
    let mut lc: *mut ListCell;
    let mut protocol_version_given: bool = false;
    let mut publication_names_given: bool = false;
    let mut binary_option_given: bool = false;
    let mut messages_option_given: bool = false;
    let mut streaming_given: bool = false;
    let mut two_phase_option_given: bool = false;
    let mut origin_option_given: bool = false;

    /* Initialize optional parameters to defaults */
    (*data).binary = false;
    (*data).streaming = LOGICALREP_STREAM_OFF as c_char;
    (*data).messages = false;
    (*data).two_phase = false;
    (*data).publish_no_origin = false;

    foreach!(lc, options, {
        let defel: *mut DefElem = *lfirst(lc) as *mut DefElem;

        Assert!((*defel).arg.is_null() || IsA((*defel).arg, T_String));

        /* Check each param, whether or not we recognize it */
        if strcmp((*defel).defname, c"proto_version".as_ptr()) == 0 {
            let parsed: c_ulong;
            let mut endptr: *mut c_char = null_mut();
            let val: *const c_char = defGetString(defel);

            if protocol_version_given {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_SYNTAX_ERROR),
                    errmsg!("conflicting or redundant options")
                );
            }
            protocol_version_given = true;

            *errno() = 0;
            parsed = strtoul(val, &raw mut endptr, 10);
            if core::ptr::eq(endptr, val) || *errno() != 0 || *endptr != b'\0' as c_char {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!("invalid proto_version")
                );
            }

            if parsed > PG_UINT32_MAX as c_ulong {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!("proto_version \"%s\" out of range", val)
                );
            }

            (*data).protocol_version = parsed as uint32;
        } else if strcmp((*defel).defname, c"publication_names".as_ptr()) == 0 {
            if publication_names_given {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_SYNTAX_ERROR),
                    errmsg!("conflicting or redundant options")
                );
            }
            publication_names_given = true;

            /*
             * Pass a copy of the DefElem->arg since SplitIdentifierString
             * modifies its input.
             */
            if !SplitIdentifierString(
                pstrdup(defGetString(defel)),
                b',' as c_char,
                &raw mut (*data).publication_names,
            ) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_NAME),
                    errmsg!("invalid publication_names syntax")
                );
            }
        } else if strcmp((*defel).defname, c"binary".as_ptr()) == 0 {
            if binary_option_given {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_SYNTAX_ERROR),
                    errmsg!("conflicting or redundant options")
                );
            }
            binary_option_given = true;

            (*data).binary = defGetBoolean(defel);
        } else if strcmp((*defel).defname, c"messages".as_ptr()) == 0 {
            if messages_option_given {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_SYNTAX_ERROR),
                    errmsg!("conflicting or redundant options")
                );
            }
            messages_option_given = true;

            (*data).messages = defGetBoolean(defel);
        } else if strcmp((*defel).defname, c"streaming".as_ptr()) == 0 {
            if streaming_given {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_SYNTAX_ERROR),
                    errmsg!("conflicting or redundant options")
                );
            }
            streaming_given = true;

            (*data).streaming = defGetStreamingMode(defel);
        } else if strcmp((*defel).defname, c"two_phase".as_ptr()) == 0 {
            if two_phase_option_given {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_SYNTAX_ERROR),
                    errmsg!("conflicting or redundant options")
                );
            }
            two_phase_option_given = true;

            (*data).two_phase = defGetBoolean(defel);
        } else if strcmp((*defel).defname, c"origin".as_ptr()) == 0 {
            let origin: *mut c_char;

            if origin_option_given {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_SYNTAX_ERROR),
                    errmsg!("conflicting or redundant options")
                );
            }
            origin_option_given = true;

            origin = defGetString(defel);
            if pg_strcasecmp(origin, LOGICALREP_ORIGIN_NONE.as_ptr()) == 0 {
                (*data).publish_no_origin = true;
            } else if pg_strcasecmp(origin, LOGICALREP_ORIGIN_ANY.as_ptr()) == 0 {
                (*data).publish_no_origin = false;
            } else {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!("unrecognized origin value: \"%s\"", origin)
                );
            }
        } else {
            elog!(ERROR, "unrecognized pgoutput option: %s", (*defel).defname);
        }
    });

    /* Check required options */
    if !protocol_version_given {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("option \"%s\" missing", c"proto_version".as_ptr())
        );
    }
    if !publication_names_given {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("option \"%s\" missing", c"publication_names".as_ptr())
        );
    }
}

/*
 * Memory context reset callback of PGOutputData->context.
 *
 * A static function, but registered with MemoryContextRegisterResetCallback()
 * as a C function pointer, so it has the C ABI.
 */
#[allow(unused_variables)] /* arg is unused, as in the C */
unsafe extern "C" fn pgoutput_memory_context_reset(arg: *mut c_void) {
    if !RelationSyncCache.is_null() {
        hash_destroy(RelationSyncCache);
        RelationSyncCache = null_mut();
    }
}

/*
 * Initialize this plugin
 */
unsafe extern "C" fn pgoutput_startup(
    ctx: *mut LogicalDecodingContext,
    opt: *mut OutputPluginOptions,
    is_init: bool,
) {
    pg_func!(pgoutput_startup);
    let data: *mut PGOutputData = palloc0_object::<PGOutputData>();
    static mut publication_callback_registered: bool = false;
    let mcallback: *mut MemoryContextCallback;

    /* Create our memory context for private allocations. */
    (*data).context = AllocSetContextCreate(
        (*ctx).context,
        c"logical replication output context",
        /* ALLOCSET_DEFAULT_SIZES */
        ALLOCSET_DEFAULT_MINSIZE as Size,
        ALLOCSET_DEFAULT_INITSIZE as Size,
        ALLOCSET_DEFAULT_MAXSIZE as Size,
    );

    (*data).cachectx = AllocSetContextCreate(
        (*ctx).context,
        c"logical replication cache context",
        /* ALLOCSET_DEFAULT_SIZES */
        ALLOCSET_DEFAULT_MINSIZE as Size,
        ALLOCSET_DEFAULT_INITSIZE as Size,
        ALLOCSET_DEFAULT_MAXSIZE as Size,
    );

    (*data).pubctx = AllocSetContextCreate(
        (*ctx).context,
        c"logical replication publication list context",
        /* ALLOCSET_SMALL_SIZES */
        ALLOCSET_SMALL_MINSIZE as Size,
        ALLOCSET_SMALL_INITSIZE as Size,
        ALLOCSET_SMALL_MAXSIZE as Size,
    );

    /*
     * Ensure to cleanup RelationSyncCache even when logical decoding invoked
     * via SQL interface ends up with an error.
     */
    mcallback = palloc0_object::<MemoryContextCallback>();
    (*mcallback).func = Some(pgoutput_memory_context_reset);
    MemoryContextRegisterResetCallback((*ctx).context, mcallback);

    (*ctx).output_plugin_private = data.cast::<c_void>();

    /* This plugin uses binary protocol. */
    (*opt).output_type = OUTPUT_PLUGIN_BINARY_OUTPUT;

    /*
     * This is replication start and not slot initialization.
     *
     * Parse and validate options passed by the client.
     */
    if !is_init {
        /* Parse the params and ERROR if we see any we don't recognize */
        parse_output_parameters((*ctx).output_plugin_options, data);

        /* Check if we support requested protocol */
        if (*data).protocol_version > LOGICALREP_PROTO_MAX_VERSION_NUM as uint32 {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!(
                    "client sent proto_version=%d but server only supports protocol %d or lower",
                    (*data).protocol_version as c_int,
                    LOGICALREP_PROTO_MAX_VERSION_NUM as c_int
                )
            );
        }

        if (*data).protocol_version < LOGICALREP_PROTO_MIN_VERSION_NUM as uint32 {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!(
                    "client sent proto_version=%d but server only supports protocol %d or higher",
                    (*data).protocol_version as c_int,
                    LOGICALREP_PROTO_MIN_VERSION_NUM as c_int
                )
            );
        }

        /*
         * Decide whether to enable streaming. It is disabled by default, in
         * which case we just update the flag in decoding context. Otherwise
         * we only allow it with sufficient version of the protocol, and when
         * the output plugin supports it.
         */
        if (*data).streaming as c_int == LOGICALREP_STREAM_OFF as c_int {
            (*ctx).streaming = false;
        } else if (*data).streaming as c_int == LOGICALREP_STREAM_ON as c_int
            && (*data).protocol_version < LOGICALREP_PROTO_STREAM_VERSION_NUM as uint32
        {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!(
                    "requested proto_version=%d does not support streaming, need %d or higher",
                    (*data).protocol_version as c_int,
                    LOGICALREP_PROTO_STREAM_VERSION_NUM as c_int
                )
            );
        } else if (*data).streaming as c_int == LOGICALREP_STREAM_PARALLEL as c_int
            && (*data).protocol_version < LOGICALREP_PROTO_STREAM_PARALLEL_VERSION_NUM as uint32
        {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!(
                    "requested proto_version=%d does not support parallel streaming, need %d or higher",
                    (*data).protocol_version as c_int,
                    LOGICALREP_PROTO_STREAM_PARALLEL_VERSION_NUM as c_int
                )
            );
        } else if !(*ctx).streaming {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("streaming requested, but not supported by output plugin")
            );
        }

        /*
         * Here, we just check whether the two-phase option is passed by
         * plugin and decide whether to enable it at later point of time. It
         * remains enabled if the previous start-up has done so. But we only
         * allow the option to be passed in with sufficient version of the
         * protocol, and when the output plugin supports it.
         */
        if !(*data).two_phase {
            (*ctx).twophase_opt_given = false;
        } else if (*data).protocol_version < LOGICALREP_PROTO_TWOPHASE_VERSION_NUM as uint32 {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!(
                    "requested proto_version=%d does not support two-phase commit, need %d or higher",
                    (*data).protocol_version as c_int,
                    LOGICALREP_PROTO_TWOPHASE_VERSION_NUM as c_int
                )
            );
        } else if !(*ctx).twophase {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("two-phase commit requested, but not supported by output plugin")
            );
        } else {
            (*ctx).twophase_opt_given = true;
        }

        /* Init publication state. */
        (*data).publications = NIL;
        publications_valid = false;

        /*
         * Register callback for pg_publication if we didn't already do that
         * during some previous call in this process.
         */
        if !publication_callback_registered {
            CacheRegisterSyscacheCallback(
                PUBLICATIONOID,
                Some(publication_invalidation_cb),
                0 as Datum,
            );
            CacheRegisterRelSyncCallback(Some(rel_sync_cache_relation_cb), 0 as Datum);
            publication_callback_registered = true;
        }

        /* Initialize relation schema cache. */
        init_rel_sync_cache(CacheMemoryContext);
    } else {
        /*
         * Disable the streaming and prepared transactions during the slot
         * initialization mode.
         */
        (*ctx).streaming = false;
        (*ctx).twophase = false;
    }
}

/*
 * BEGIN callback.
 *
 * Don't send the BEGIN message here instead postpone it until the first
 * change. In logical replication, a common scenario is to replicate a set of
 * tables (instead of all tables) and transactions whose changes were on
 * the table(s) that are not published will produce empty transactions. These
 * empty transactions will send BEGIN and COMMIT messages to subscribers,
 * using bandwidth on something with little/no use for logical replication.
 */
unsafe extern "C" fn pgoutput_begin_txn(
    ctx: *mut LogicalDecodingContext,
    txn: *mut ReorderBufferTXN,
) {
    let txndata: *mut PGOutputTxnData =
        MemoryContextAllocZero((*ctx).context, size_of::<PGOutputTxnData>())
            as *mut PGOutputTxnData;

    (*txn).output_plugin_private = txndata.cast::<c_void>();
}

/*
 * Send BEGIN.
 *
 * This is called while processing the first change of the transaction.
 */
unsafe fn pgoutput_send_begin(ctx: *mut LogicalDecodingContext, txn: *mut ReorderBufferTXN) {
    let send_replication_origin: bool = (*txn).origin_id as c_int != InvalidReplOriginId;
    let txndata: *mut PGOutputTxnData = (*txn).output_plugin_private as *mut PGOutputTxnData;

    Assert!(!txndata.is_null());
    Assert!(!(*txndata).sent_begin_txn);

    OutputPluginPrepareWrite(ctx, !send_replication_origin);
    logicalrep_write_begin((*ctx).out, txn);
    (*txndata).sent_begin_txn = true;

    send_repl_origin(
        ctx,
        (*txn).origin_id,
        (*txn).origin_lsn,
        send_replication_origin,
    );

    OutputPluginWrite(ctx, true);
}

/*
 * COMMIT callback
 */
unsafe extern "C" fn pgoutput_commit_txn(
    ctx: *mut LogicalDecodingContext,
    txn: *mut ReorderBufferTXN,
    commit_lsn: XLogRecPtr,
) {
    pg_func!(pgoutput_commit_txn);
    let txndata: *mut PGOutputTxnData = (*txn).output_plugin_private as *mut PGOutputTxnData;
    let sent_begin_txn: bool;

    Assert!(!txndata.is_null());

    /*
     * We don't need to send the commit message unless some relevant change
     * from this transaction has been sent to the downstream.
     */
    sent_begin_txn = (*txndata).sent_begin_txn;
    OutputPluginUpdateProgress(ctx, !sent_begin_txn);
    pfree(txndata.cast::<c_void>());
    (*txn).output_plugin_private = null_mut();

    if !sent_begin_txn {
        elog!(
            DEBUG1,
            "skipped replication of an empty transaction with XID: %u",
            (*txn).xid
        );
        return;
    }

    OutputPluginPrepareWrite(ctx, true);
    logicalrep_write_commit((*ctx).out, txn, commit_lsn);
    OutputPluginWrite(ctx, true);
}

/*
 * BEGIN PREPARE callback
 */
unsafe extern "C" fn pgoutput_begin_prepare_txn(
    ctx: *mut LogicalDecodingContext,
    txn: *mut ReorderBufferTXN,
) {
    let send_replication_origin: bool = (*txn).origin_id as c_int != InvalidReplOriginId;

    OutputPluginPrepareWrite(ctx, !send_replication_origin);
    logicalrep_write_begin_prepare((*ctx).out, txn);

    send_repl_origin(
        ctx,
        (*txn).origin_id,
        (*txn).origin_lsn,
        send_replication_origin,
    );

    OutputPluginWrite(ctx, true);
}

/*
 * PREPARE callback
 */
unsafe extern "C" fn pgoutput_prepare_txn(
    ctx: *mut LogicalDecodingContext,
    txn: *mut ReorderBufferTXN,
    prepare_lsn: XLogRecPtr,
) {
    OutputPluginUpdateProgress(ctx, false);

    OutputPluginPrepareWrite(ctx, true);
    logicalrep_write_prepare((*ctx).out, txn, prepare_lsn);
    OutputPluginWrite(ctx, true);
}

/*
 * COMMIT PREPARED callback
 */
unsafe extern "C" fn pgoutput_commit_prepared_txn(
    ctx: *mut LogicalDecodingContext,
    txn: *mut ReorderBufferTXN,
    commit_lsn: XLogRecPtr,
) {
    OutputPluginUpdateProgress(ctx, false);

    OutputPluginPrepareWrite(ctx, true);
    logicalrep_write_commit_prepared((*ctx).out, txn, commit_lsn);
    OutputPluginWrite(ctx, true);
}

/*
 * ROLLBACK PREPARED callback
 */
unsafe extern "C" fn pgoutput_rollback_prepared_txn(
    ctx: *mut LogicalDecodingContext,
    txn: *mut ReorderBufferTXN,
    prepare_end_lsn: XLogRecPtr,
    prepare_time: TimestampTz,
) {
    OutputPluginUpdateProgress(ctx, false);

    OutputPluginPrepareWrite(ctx, true);
    logicalrep_write_rollback_prepared((*ctx).out, txn, prepare_end_lsn, prepare_time);
    OutputPluginWrite(ctx, true);
}

/*
 * Write the current schema of the relation and its ancestor (if any) if not
 * done yet.
 */
unsafe fn maybe_send_schema(
    ctx: *mut LogicalDecodingContext,
    change: *mut ReorderBufferChange,
    relation: Relation,
    relentry: *mut RelationSyncEntry,
) {
    let data: *mut PGOutputData = (*ctx).output_plugin_private as *mut PGOutputData;
    let schema_sent: bool;
    let mut xid: TransactionId = InvalidTransactionId;
    let topxid: TransactionId;

    /*
     * Remember XID of the (sub)transaction for the change. We don't care if
     * it's top-level transaction or not (we have already sent that XID in
     * start of the current streaming block).
     *
     * If we're not in a streaming block, just use InvalidTransactionId and
     * the write methods will not include it.
     */
    if (*data).in_streaming {
        xid = (*(*change).txn).xid;
    }

    if rbtxn_is_subtxn((*change).txn) {
        topxid = (*rbtxn_get_toptxn((*change).txn)).xid;
    } else {
        topxid = xid;
    }

    /*
     * Do we need to send the schema? We do track streamed transactions
     * separately, because those may be applied later (and the regular
     * transactions won't see their effects until then) and in an order that
     * we don't know at this point.
     *
     * XXX There is a scope of optimization here. Currently, we always send
     * the schema first time in a streaming transaction but we can probably
     * avoid that by checking 'relentry->schema_sent' flag. However, before
     * doing that we need to study its impact on the case where we have a mix
     * of streaming and non-streaming transactions.
     */
    if (*data).in_streaming {
        schema_sent = get_schema_sent_in_streamed_txn(relentry, topxid);
    } else {
        schema_sent = (*relentry).schema_sent;
    }

    /* Nothing to do if we already sent the schema. */
    if schema_sent {
        return;
    }

    /*
     * Send the schema.  If the changes will be published using an ancestor's
     * schema, not the relation's own, send that ancestor's schema before
     * sending relation's own (XXX - maybe sending only the former suffices?).
     */
    if (*relentry).publish_as_relid != RelationGetRelid(relation) {
        let ancestor: Relation = RelationIdGetRelation((*relentry).publish_as_relid);

        send_relation_and_attrs(ancestor, xid, ctx, relentry);
        RelationClose(ancestor);
    }

    send_relation_and_attrs(relation, xid, ctx, relentry);

    if (*data).in_streaming {
        set_schema_sent_in_streamed_txn(relentry, topxid);
    } else {
        (*relentry).schema_sent = true;
    }
}

/*
 * Sends a relation
 */
unsafe fn send_relation_and_attrs(
    relation: Relation,
    xid: TransactionId,
    ctx: *mut LogicalDecodingContext,
    relentry: *mut RelationSyncEntry,
) {
    let desc: TupleDesc = RelationGetDescr(relation);
    let columns: *mut Bitmapset = (*relentry).columns;
    let include_gencols_type: PublishGencolsType = (*relentry).include_gencols_type;
    let mut i: c_int;

    /*
     * Write out type info if needed.  We do that only for user-created types.
     * We use FirstGenbkiObjectId as the cutoff, so that we only consider
     * objects with hand-assigned OIDs to be "built in", not for instance any
     * function or type defined in the information_schema. This is important
     * because only hand-assigned OIDs can be expected to remain stable across
     * major versions.
     */
    i = 0;
    while i < (*desc).natts {
        let att: Form_pg_attribute = TupleDescAttr(desc, i);

        if !logicalrep_should_publish_column(att, columns, include_gencols_type) {
            i += 1;
            continue;
        }

        if (*att).atttypid < FirstGenbkiObjectId as Oid {
            i += 1;
            continue;
        }

        OutputPluginPrepareWrite(ctx, false);
        logicalrep_write_typ((*ctx).out, xid, (*att).atttypid);
        OutputPluginWrite(ctx, false);
        i += 1;
    }

    OutputPluginPrepareWrite(ctx, false);
    logicalrep_write_rel((*ctx).out, xid, relation, columns, include_gencols_type);
    OutputPluginWrite(ctx, false);
}

/*
 * Executor state preparation for evaluation of row filter expressions for the
 * specified relation.
 */
unsafe fn create_estate_for_relation(rel: Relation) -> *mut EState {
    let estate: *mut EState;
    let rte: *mut RangeTblEntry;
    let mut perminfos: *mut List = NIL;

    estate = CreateExecutorState();

    rte = makeNode::<RangeTblEntry>(T_RangeTblEntry);
    (*rte).rtekind = RTE_RELATION;
    (*rte).relid = RelationGetRelid(rel);
    (*rte).relkind = (*(*rel).rd_rel).relkind;
    (*rte).rellockmode = AccessShareLock as c_int;

    addRTEPermissionInfo(&raw mut perminfos, rte);

    ExecInitRangeTable(estate, list_make1(rte), perminfos, bms_make_singleton(1));

    (*estate).es_output_cid = GetCurrentCommandId(false);

    estate
}

/*
 * Evaluates row filter.
 *
 * If the row filter evaluates to NULL, it is taken as false i.e. the change
 * isn't replicated.
 */
unsafe fn pgoutput_row_filter_exec_expr(state: *mut ExprState, econtext: *mut ExprContext) -> bool {
    pg_func!(pgoutput_row_filter_exec_expr);
    let ret: Datum;
    let mut isnull: bool = false;

    Assert!(!state.is_null());

    ret = ExecEvalExprSwitchContext(state, econtext, &raw mut isnull);

    elog!(
        DEBUG3,
        "row filter evaluates to %s (isnull: %s)",
        if isnull {
            c"false".as_ptr()
        } else if DatumGetBool(ret) {
            c"true".as_ptr()
        } else {
            c"false".as_ptr()
        },
        if isnull {
            c"true".as_ptr()
        } else {
            c"false".as_ptr()
        }
    );

    if isnull {
        return false;
    }

    DatumGetBool(ret)
}

/*
 * Make sure the per-entry memory context exists.
 */
unsafe fn pgoutput_ensure_entry_cxt(data: *mut PGOutputData, entry: *mut RelationSyncEntry) {
    let relation: Relation;

    /* The context may already exist, in which case bail out. */
    if !(*entry).entry_cxt.is_null() {
        return;
    }

    relation = RelationIdGetRelation((*entry).publish_as_relid);

    (*entry).entry_cxt = AllocSetContextCreate(
        (*data).cachectx,
        c"entry private context",
        /* ALLOCSET_SMALL_SIZES */
        ALLOCSET_SMALL_MINSIZE as Size,
        ALLOCSET_SMALL_INITSIZE as Size,
        ALLOCSET_SMALL_MAXSIZE as Size,
    );

    MemoryContextCopyAndSetIdentifier((*entry).entry_cxt, RelationGetRelationName(relation));
}

/*
 * Initialize the row filter.
 */
unsafe fn pgoutput_row_filter_init(
    data: *mut PGOutputData,
    publications: *mut List,
    entry: *mut RelationSyncEntry,
) {
    let mut lc: *mut ListCell;
    let mut rfnodes: [*mut List; 3] = [NIL, NIL, NIL]; /* One per pubaction */
    let mut no_filter: [bool; 3] = [false, false, false]; /* One per pubaction */
    let oldctx: MemoryContext;
    let mut idx: c_int;
    let mut has_filter: bool = true;
    let schemaid: Oid = get_rel_namespace((*entry).publish_as_relid);

    /*
     * Find if there are any row filters for this relation. If there are, then
     * prepare the necessary ExprState and cache it in entry->exprstate. To
     * build an expression state, we need to ensure the following:
     *
     * All the given publication-table mappings must be checked.
     *
     * Multiple publications might have multiple row filters for this
     * relation. Since row filter usage depends on the DML operation, there
     * are multiple lists (one for each operation) to which row filters will
     * be appended.
     *
     * FOR ALL TABLES and FOR TABLES IN SCHEMA implies "don't use row filter
     * expression" so it takes precedence.
     */
    foreach!(lc, publications, {
        let pub_: *mut Publication = *lfirst(lc) as *mut Publication;
        let mut rftuple: HeapTuple = null_mut();
        let mut rfdatum: Datum = 0 as Datum;
        let mut pub_no_filter: bool = true;

        /*
         * If the publication is FOR ALL TABLES, or the publication includes a
         * FOR TABLES IN SCHEMA where the table belongs to the referred
         * schema, then it is treated the same as if there are no row filters
         * (even if other publications have a row filter).
         */
        if !(*pub_).alltables
            && !SearchSysCacheExists2(
                PUBLICATIONNAMESPACEMAP,
                ObjectIdGetDatum(schemaid),
                ObjectIdGetDatum((*pub_).oid),
            )
        {
            /*
             * Check for the presence of a row filter in this publication.
             */
            rftuple = SearchSysCache2(
                PUBLICATIONRELMAP,
                ObjectIdGetDatum((*entry).publish_as_relid),
                ObjectIdGetDatum((*pub_).oid),
            );

            if HeapTupleIsValid(rftuple) {
                /* Null indicates no filter. */
                rfdatum = SysCacheGetAttr(
                    PUBLICATIONRELMAP,
                    rftuple,
                    Anum_pg_publication_rel_prqual as AttrNumber,
                    &raw mut pub_no_filter,
                );
            }
        }

        if pub_no_filter {
            if !rftuple.is_null() {
                ReleaseSysCache(rftuple);
            }

            no_filter[PUBACTION_INSERT as usize] |= (*pub_).pubactions.pubinsert;
            no_filter[PUBACTION_UPDATE as usize] |= (*pub_).pubactions.pubupdate;
            no_filter[PUBACTION_DELETE as usize] |= (*pub_).pubactions.pubdelete;

            /*
             * Quick exit if all the DML actions are publicized via this
             * publication.
             */
            if no_filter[PUBACTION_INSERT as usize]
                && no_filter[PUBACTION_UPDATE as usize]
                && no_filter[PUBACTION_DELETE as usize]
            {
                has_filter = false;
                break;
            }

            /* No additional work for this publication. Next one. */
            continue;
        }

        /* Form the per pubaction row filter lists. */
        if (*pub_).pubactions.pubinsert && !no_filter[PUBACTION_INSERT as usize] {
            rfnodes[PUBACTION_INSERT as usize] = lappend(
                rfnodes[PUBACTION_INSERT as usize],
                TextDatumGetCString(rfdatum).cast::<c_void>(),
            );
        }
        if (*pub_).pubactions.pubupdate && !no_filter[PUBACTION_UPDATE as usize] {
            rfnodes[PUBACTION_UPDATE as usize] = lappend(
                rfnodes[PUBACTION_UPDATE as usize],
                TextDatumGetCString(rfdatum).cast::<c_void>(),
            );
        }
        if (*pub_).pubactions.pubdelete && !no_filter[PUBACTION_DELETE as usize] {
            rfnodes[PUBACTION_DELETE as usize] = lappend(
                rfnodes[PUBACTION_DELETE as usize],
                TextDatumGetCString(rfdatum).cast::<c_void>(),
            );
        }

        ReleaseSysCache(rftuple);
    }); /* loop all subscribed publications */

    /* Clean the row filter */
    idx = 0;
    while idx < NUM_ROWFILTER_PUBACTIONS {
        if no_filter[idx as usize] {
            list_free_deep(rfnodes[idx as usize]);
            rfnodes[idx as usize] = NIL;
        }
        idx += 1;
    }

    if has_filter {
        let relation: Relation = RelationIdGetRelation((*entry).publish_as_relid);

        pgoutput_ensure_entry_cxt(data, entry);

        /*
         * Now all the filters for all pubactions are known. Combine them when
         * their pubactions are the same.
         */
        oldctx = MemoryContextSwitchTo((*entry).entry_cxt);
        (*entry).estate = create_estate_for_relation(relation);
        idx = 0;
        while idx < NUM_ROWFILTER_PUBACTIONS {
            let mut filters: *mut List = NIL;
            let rfnode: *mut Expr;

            if rfnodes[idx as usize] == NIL {
                idx += 1;
                continue;
            }

            foreach!(lc, rfnodes[idx as usize], {
                filters = lappend(
                    filters,
                    expand_generated_columns_in_expr(
                        stringToNode(*lfirst(lc) as *mut c_char) as *mut Node,
                        relation,
                        1,
                    )
                    .cast::<c_void>(),
                );
            });

            /* combine the row filter and cache the ExprState */
            rfnode = make_orclause(filters);
            (*entry).exprstate[idx as usize] = ExecPrepareExpr(rfnode, (*entry).estate);
            idx += 1;
        } /* for each pubaction */
        MemoryContextSwitchTo(oldctx);

        RelationClose(relation);
    }
}

/*
 * If the table contains a generated column, check for any conflicting
 * values of 'publish_generated_columns' parameter in the publications.
 */
#[allow(unused_variables)] /* data is unused, as in the C */
unsafe fn check_and_init_gencol(
    data: *mut PGOutputData,
    publications: *mut List,
    entry: *mut RelationSyncEntry,
) {
    pg_func!(check_and_init_gencol);
    let relation: Relation = RelationIdGetRelation((*entry).publish_as_relid);
    let desc: TupleDesc = RelationGetDescr(relation);
    let mut gencolpresent: bool = false;
    let mut first: bool = true;

    /* Check if there is any generated column present. */
    let mut i: c_int = 0;
    while i < (*desc).natts {
        let att: *mut CompactAttribute = TupleDescCompactAttr(desc, i);

        if CompactAttribute::attgenerated_raw(att) {
            gencolpresent = true;
            break;
        }
        i += 1;
    }

    /* There are no generated columns to be published. */
    if !gencolpresent {
        (*entry).include_gencols_type = PUBLISH_GENCOLS_NONE;
        return;
    }

    /*
     * There may be a conflicting value for 'publish_generated_columns'
     * parameter in the publications.
     */
    foreach_ptr!(Publication, pub_, pub___state, publications, {
        /*
         * The column list takes precedence over the
         * 'publish_generated_columns' parameter. Those will be checked later,
         * see pgoutput_column_list_init.
         */
        if check_and_fetch_column_list(pub_, (*entry).publish_as_relid, null_mut(), null_mut()) {
            continue;
        }

        if first {
            (*entry).include_gencols_type = (*pub_).pubgencols_type;
            first = false;
        } else if (*entry).include_gencols_type != (*pub_).pubgencols_type {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!(
                    "cannot use different values of publish_generated_columns for table \"%s.%s\" in different publications",
                    get_namespace_name(RelationGetNamespace(relation)),
                    RelationGetRelationName(relation)
                )
            );
        }
    });
}

/*
 * Initialize the column list.
 */
unsafe fn pgoutput_column_list_init(
    data: *mut PGOutputData,
    publications: *mut List,
    entry: *mut RelationSyncEntry,
) {
    pg_func!(pgoutput_column_list_init);
    let mut lc: *mut ListCell;
    let mut first: bool = true;
    let relation: Relation = RelationIdGetRelation((*entry).publish_as_relid);
    let mut found_pub_collist: bool = false;
    let mut relcols: *mut Bitmapset = null_mut();

    pgoutput_ensure_entry_cxt(data, entry);

    /*
     * Find if there are any column lists for this relation. If there are,
     * build a bitmap using the column lists.
     *
     * Multiple publications might have multiple column lists for this
     * relation.
     *
     * Note that we don't support the case where the column list is different
     * for the same table when combining publications. See comments atop
     * fetch_relation_list. But one can later change the publication so we
     * still need to check all the given publication-table mappings and report
     * an error if any publications have a different column list.
     */
    foreach!(lc, publications, {
        let pub_: *mut Publication = *lfirst(lc) as *mut Publication;
        let mut cols: *mut Bitmapset = null_mut();

        /* Retrieve the bitmap of columns for a column list publication. */
        found_pub_collist |= check_and_fetch_column_list(
            pub_,
            (*entry).publish_as_relid,
            (*entry).entry_cxt,
            &raw mut cols,
        );

        /*
         * For non-column list publications — e.g. TABLE (without a column
         * list), ALL TABLES, or ALL TABLES IN SCHEMA, we consider all columns
         * of the table (including generated columns when
         * 'publish_generated_columns' parameter is true).
         */
        if cols.is_null() {
            /*
             * Cache the table columns for the first publication with no
             * specified column list to detect publication with a different
             * column list.
             */
            if relcols.is_null() && (list_length(publications) > 1) {
                let oldcxt: MemoryContext = MemoryContextSwitchTo((*entry).entry_cxt);

                relcols = pub_form_cols_map(relation, (*entry).include_gencols_type);
                MemoryContextSwitchTo(oldcxt);
            }

            cols = relcols;
        }

        if first {
            (*entry).columns = cols;
            first = false;
        } else if !bms_equal((*entry).columns, cols) {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!(
                    "cannot use different column lists for table \"%s.%s\" in different publications",
                    get_namespace_name(RelationGetNamespace(relation)),
                    RelationGetRelationName(relation)
                )
            );
        }
    }); /* loop all subscribed publications */

    /*
     * If no column list publications exist, columns to be published will be
     * computed later according to the 'publish_generated_columns' parameter.
     */
    if !found_pub_collist {
        (*entry).columns = null_mut();
    }

    RelationClose(relation);
}

/*
 * Initialize the slot for storing new and old tuples, and build the map that
 * will be used to convert the relation's tuples into the ancestor's format.
 */
unsafe fn init_tuple_slot(
    data: *mut PGOutputData,
    relation: Relation,
    entry: *mut RelationSyncEntry,
) {
    let mut oldctx: MemoryContext;
    let oldtupdesc: TupleDesc;
    let newtupdesc: TupleDesc;

    oldctx = MemoryContextSwitchTo((*data).cachectx);

    /*
     * Create tuple table slots. Create a copy of the TupleDesc as it needs to
     * live as long as the cache remains.
     */
    oldtupdesc = CreateTupleDescCopyConstr(RelationGetDescr(relation));
    newtupdesc = CreateTupleDescCopyConstr(RelationGetDescr(relation));

    (*entry).old_slot = MakeSingleTupleTableSlot(oldtupdesc, &raw const TTSOpsHeapTuple);
    (*entry).new_slot = MakeSingleTupleTableSlot(newtupdesc, &raw const TTSOpsHeapTuple);

    MemoryContextSwitchTo(oldctx);

    /*
     * Cache the map that will be used to convert the relation's tuples into
     * the ancestor's format, if needed.
     */
    if (*entry).publish_as_relid != RelationGetRelid(relation) {
        let ancestor: Relation = RelationIdGetRelation((*entry).publish_as_relid);
        let indesc: TupleDesc = RelationGetDescr(relation);
        let outdesc: TupleDesc = RelationGetDescr(ancestor);

        /* Map must live as long as the logical decoding context. */
        oldctx = MemoryContextSwitchTo((*data).cachectx);

        (*entry).attrmap = build_attrmap_by_name_if_req(indesc, outdesc, false);

        MemoryContextSwitchTo(oldctx);
        RelationClose(ancestor);
    }
}

/*
 * Change is checked against the row filter if any.
 *
 * Returns true if the change is to be replicated, else false.
 *
 * For inserts, evaluate the row filter for new tuple.
 * For deletes, evaluate the row filter for old tuple.
 * For updates, evaluate the row filter for old and new tuple.
 *
 * For updates, if both evaluations are true, we allow sending the UPDATE and
 * if both the evaluations are false, it doesn't replicate the UPDATE. Now, if
 * only one of the tuples matches the row filter expression, we transform
 * UPDATE to DELETE or INSERT to avoid any data inconsistency based on the
 * following rules:
 *
 * Case 1: old-row (no match)    new-row (no match)  -> (drop change)
 * Case 2: old-row (no match)    new row (match)     -> INSERT
 * Case 3: old-row (match)       new-row (no match)  -> DELETE
 * Case 4: old-row (match)       new row (match)     -> UPDATE
 *
 * The new action is updated in the action parameter.
 *
 * The new slot could be updated when transforming the UPDATE into INSERT,
 * because the original new tuple might not have column values from the replica
 * identity.
 *
 * Examples:
 * Let's say the old tuple satisfies the row filter but the new tuple doesn't.
 * Since the old tuple satisfies, the initial table synchronization copied this
 * row (or another method was used to guarantee that there is data
 * consistency).  However, after the UPDATE the new tuple doesn't satisfy the
 * row filter, so from a data consistency perspective, that row should be
 * removed on the subscriber. The UPDATE should be transformed into a DELETE
 * statement and be sent to the subscriber. Keeping this row on the subscriber
 * is undesirable because it doesn't reflect what was defined in the row filter
 * expression on the publisher. This row on the subscriber would likely not be
 * modified by replication again. If someone inserted a new row with the same
 * old identifier, replication could stop due to a constraint violation.
 *
 * Let's say the old tuple doesn't match the row filter but the new tuple does.
 * Since the old tuple doesn't satisfy, the initial table synchronization
 * probably didn't copy this row. However, after the UPDATE the new tuple does
 * satisfy the row filter, so from a data consistency perspective, that row
 * should be inserted on the subscriber. Otherwise, subsequent UPDATE or DELETE
 * statements have no effect (it matches no row -- see
 * apply_handle_update_internal()). So, the UPDATE should be transformed into a
 * INSERT statement and be sent to the subscriber. However, this might surprise
 * someone who expects the data set to satisfy the row filter expression on the
 * provider.
 */
unsafe fn pgoutput_row_filter(
    relation: Relation,
    old_slot: *mut TupleTableSlot,
    new_slot_ptr: *mut *mut TupleTableSlot,
    entry: *mut RelationSyncEntry,
    action: *mut ReorderBufferChangeType,
) -> bool {
    pg_func!(pgoutput_row_filter);
    let desc: TupleDesc;
    let mut i: c_int;
    let old_matched: bool;
    let new_matched: bool;
    let result: bool;
    let mut tmp_new_slot: *mut TupleTableSlot;
    let new_slot: *mut TupleTableSlot = *new_slot_ptr;
    let ecxt: *mut ExprContext;
    let filter_exprstate: *mut ExprState;

    /*
     * We need this map to avoid relying on ReorderBufferChangeType enums
     * having specific values.
     */
    static map_changetype_pubaction: [c_int; 3] = {
        let mut m: [c_int; 3] = [0; 3];
        m[REORDER_BUFFER_CHANGE_INSERT as usize] = PUBACTION_INSERT;
        m[REORDER_BUFFER_CHANGE_UPDATE as usize] = PUBACTION_UPDATE;
        m[REORDER_BUFFER_CHANGE_DELETE as usize] = PUBACTION_DELETE;
        m
    };
    /* the C array's length is the largest of the three designators plus one */
    const _: () = assert!(
        REORDER_BUFFER_CHANGE_INSERT as usize <= 2
            && REORDER_BUFFER_CHANGE_UPDATE as usize <= 2
            && REORDER_BUFFER_CHANGE_DELETE as usize == 2
    );

    Assert!(
        *action == REORDER_BUFFER_CHANGE_INSERT
            || *action == REORDER_BUFFER_CHANGE_UPDATE
            || *action == REORDER_BUFFER_CHANGE_DELETE
    );

    Assert!(!new_slot.is_null() || !old_slot.is_null());

    /* Get the corresponding row filter */
    /* (read through a pointer, unchecked, as the C indexes its array) */
    filter_exprstate =
        (*entry).exprstate[*map_changetype_pubaction.as_ptr().offset(*action as isize) as usize];

    /* Bail out if there is no row filter */
    if filter_exprstate.is_null() {
        return true;
    }

    elog!(
        DEBUG3,
        "table \"%s.%s\" has row filter",
        get_namespace_name(RelationGetNamespace(relation)),
        RelationGetRelationName(relation)
    );

    ResetPerTupleExprContext((*entry).estate);

    ecxt = GetPerTupleExprContext((*entry).estate);

    /*
     * For the following occasions where there is only one tuple, we can
     * evaluate the row filter for that tuple and return.
     *
     * For inserts, we only have the new tuple.
     *
     * For updates, we can have only a new tuple when none of the replica
     * identity columns changed and none of those columns have external data
     * but we still need to evaluate the row filter for the new tuple as the
     * existing values of those columns might not match the filter. Also,
     * users can use constant expressions in the row filter, so we anyway need
     * to evaluate it for the new tuple.
     *
     * For deletes, we only have the old tuple.
     */
    if new_slot.is_null() || old_slot.is_null() {
        (*ecxt).ecxt_scantuple = if !new_slot.is_null() {
            new_slot
        } else {
            old_slot
        };
        result = pgoutput_row_filter_exec_expr(filter_exprstate, ecxt);

        return result;
    }

    /*
     * Both the old and new tuples must be valid only for updates and need to
     * be checked against the row filter.
     */
    Assert!(*map_changetype_pubaction.as_ptr().offset(*action as isize) == PUBACTION_UPDATE);

    slot_getallattrs(new_slot);
    slot_getallattrs(old_slot);

    tmp_new_slot = null_mut();
    desc = RelationGetDescr(relation);

    /*
     * The new tuple might not have all the replica identity columns, in which
     * case it needs to be copied over from the old tuple.
     */
    i = 0;
    while i < (*desc).natts {
        let att: *mut CompactAttribute = TupleDescCompactAttr(desc, i);

        /*
         * if the column in the new tuple or old tuple is null, nothing to do
         */
        if *(*new_slot).tts_isnull.offset(i as isize) || *(*old_slot).tts_isnull.offset(i as isize)
        {
            i += 1;
            continue;
        }

        /*
         * Unchanged toasted replica identity columns are only logged in the
         * old tuple. Copy this over to the new tuple. The changed (or WAL
         * Logged) toast values are always assembled in memory and set as
         * VARTAG_INDIRECT. See ReorderBufferToastReplace.
         */
        if (*att).attlen as c_int == -1
            && VARATT_IS_EXTERNAL_ONDISK(DatumGetPointer(
                *(*new_slot).tts_values.offset(i as isize),
            ))
            && !VARATT_IS_EXTERNAL_ONDISK(DatumGetPointer(
                *(*old_slot).tts_values.offset(i as isize),
            ))
        {
            if tmp_new_slot.is_null() {
                tmp_new_slot = MakeSingleTupleTableSlot(desc, &raw const TTSOpsVirtual);
                ExecClearTuple(tmp_new_slot);

                /* (natts is at most MaxTupleAttributeNumber: no overflow) */
                memcpy(
                    (*tmp_new_slot).tts_values.cast::<c_void>(),
                    (*new_slot).tts_values.cast::<c_void>(),
                    (*desc).natts as Size * size_of::<Datum>(),
                );
                memcpy(
                    (*tmp_new_slot).tts_isnull.cast::<c_void>(),
                    (*new_slot).tts_isnull.cast::<c_void>(),
                    (*desc).natts as Size * size_of::<bool>(),
                );
            }

            *(*tmp_new_slot).tts_values.offset(i as isize) =
                *(*old_slot).tts_values.offset(i as isize);
            *(*tmp_new_slot).tts_isnull.offset(i as isize) =
                *(*old_slot).tts_isnull.offset(i as isize);
        }
        i += 1;
    }

    (*ecxt).ecxt_scantuple = old_slot;
    old_matched = pgoutput_row_filter_exec_expr(filter_exprstate, ecxt);

    if !tmp_new_slot.is_null() {
        ExecStoreVirtualTuple(tmp_new_slot);
        (*ecxt).ecxt_scantuple = tmp_new_slot;
    } else {
        (*ecxt).ecxt_scantuple = new_slot;
    }

    new_matched = pgoutput_row_filter_exec_expr(filter_exprstate, ecxt);

    /*
     * Case 1: if both tuples don't match the row filter, bailout. Send
     * nothing.
     */
    if !old_matched && !new_matched {
        return false;
    }

    /*
     * Case 2: if the old tuple doesn't satisfy the row filter but the new
     * tuple does, transform the UPDATE into INSERT.
     *
     * Use the newly transformed tuple that must contain the column values for
     * all the replica identity columns. This is required to ensure that the
     * while inserting the tuple in the downstream node, we have all the
     * required column values.
     */
    if !old_matched && new_matched {
        *action = REORDER_BUFFER_CHANGE_INSERT;

        if !tmp_new_slot.is_null() {
            *new_slot_ptr = tmp_new_slot;
        }
    }
    /*
     * Case 3: if the old tuple satisfies the row filter but the new tuple
     * doesn't, transform the UPDATE into DELETE.
     *
     * This transformation does not require another tuple. The Old tuple will
     * be used for DELETE.
     */
    else if old_matched && !new_matched {
        *action = REORDER_BUFFER_CHANGE_DELETE;
    }

    /*
     * Case 4: if both tuples match the row filter, transformation isn't
     * required. (*action is default UPDATE).
     */

    true
}

/*
 * Sends the decoded DML over wire.
 *
 * This is called both in streaming and non-streaming modes.
 */
unsafe extern "C" fn pgoutput_change(
    ctx: *mut LogicalDecodingContext,
    txn: *mut ReorderBufferTXN,
    relation: Relation,
    change: *mut ReorderBufferChange,
) {
    pg_func!(pgoutput_change);
    let data: *mut PGOutputData = (*ctx).output_plugin_private as *mut PGOutputData;
    let txndata: *mut PGOutputTxnData = (*txn).output_plugin_private as *mut PGOutputTxnData;
    let old: MemoryContext;
    let relentry: *mut RelationSyncEntry;
    let mut xid: TransactionId = InvalidTransactionId;
    let mut ancestor: Relation = null_mut();
    let mut targetrel: Relation = relation;
    let mut action: ReorderBufferChangeType = (*change).action;
    let mut old_slot: *mut TupleTableSlot = null_mut();
    let mut new_slot: *mut TupleTableSlot = null_mut();

    if !is_publishable_relation(relation) {
        return;
    }

    /*
     * Remember the xid for the change in streaming mode. We need to send xid
     * with each change in the streaming mode so that subscriber can make
     * their association and on aborts, it can discard the corresponding
     * changes.
     */
    if (*data).in_streaming {
        xid = (*(*change).txn).xid;
    }

    relentry = get_rel_sync_entry(data, relation);

    /* First check the table filter */
    match action {
        REORDER_BUFFER_CHANGE_INSERT => {
            if !(*relentry).pubactions.pubinsert {
                return;
            }
        }
        REORDER_BUFFER_CHANGE_UPDATE => {
            if !(*relentry).pubactions.pubupdate {
                return;
            }
        }
        REORDER_BUFFER_CHANGE_DELETE => {
            if !(*relentry).pubactions.pubdelete {
                return;
            }

            /*
             * This is only possible if deletes are allowed even when replica
             * identity is not defined for a table. Since the DELETE action
             * can't be published, we simply return.
             */
            if (*change).data.tp.oldtuple.is_null() {
                elog!(
                    DEBUG1,
                    "didn't send DELETE change because of missing oldtuple"
                );
                return;
            }
        }
        _ => {
            Assert!(false);
        }
    }

    /* Avoid leaking memory by using and resetting our own context */
    old = MemoryContextSwitchTo((*data).context);

    /* Switch relation if publishing via root. */
    if (*relentry).publish_as_relid != RelationGetRelid(relation) {
        Assert!((*(*relation).rd_rel).relispartition);
        ancestor = RelationIdGetRelation((*relentry).publish_as_relid);
        targetrel = ancestor;
    }

    if !(*change).data.tp.oldtuple.is_null() {
        old_slot = (*relentry).old_slot;
        ExecStoreHeapTuple((*change).data.tp.oldtuple, old_slot, false);

        /* Convert tuple if needed. */
        if !(*relentry).attrmap.is_null() {
            let slot: *mut TupleTableSlot =
                MakeTupleTableSlot(RelationGetDescr(targetrel), &raw const TTSOpsVirtual, 0);

            old_slot = execute_attr_map_slot((*relentry).attrmap, old_slot, slot);
        }
    }

    if !(*change).data.tp.newtuple.is_null() {
        new_slot = (*relentry).new_slot;
        ExecStoreHeapTuple((*change).data.tp.newtuple, new_slot, false);

        /* Convert tuple if needed. */
        if !(*relentry).attrmap.is_null() {
            let slot: *mut TupleTableSlot =
                MakeTupleTableSlot(RelationGetDescr(targetrel), &raw const TTSOpsVirtual, 0);

            new_slot = execute_attr_map_slot((*relentry).attrmap, new_slot, slot);
        }
    }

    'cleanup: {
        /*
         * Check row filter.
         *
         * Updates could be transformed to inserts or deletes based on the results
         * of the row filter for old and new tuple.
         */
        if !pgoutput_row_filter(
            targetrel,
            old_slot,
            &raw mut new_slot,
            relentry,
            &raw mut action,
        ) {
            break 'cleanup;
        }

        /*
         * Send BEGIN if we haven't yet.
         *
         * We send the BEGIN message after ensuring that we will actually send the
         * change. This avoids sending a pair of BEGIN/COMMIT messages for empty
         * transactions.
         */
        if !txndata.is_null() && !(*txndata).sent_begin_txn {
            pgoutput_send_begin(ctx, txn);
        }

        /*
         * Schema should be sent using the original relation because it also sends
         * the ancestor's relation.
         */
        maybe_send_schema(ctx, change, relation, relentry);

        OutputPluginPrepareWrite(ctx, true);

        /* Send the data */
        match action {
            REORDER_BUFFER_CHANGE_INSERT => {
                logicalrep_write_insert(
                    (*ctx).out,
                    xid,
                    targetrel,
                    new_slot,
                    (*data).binary,
                    (*relentry).columns,
                    (*relentry).include_gencols_type,
                );
            }
            REORDER_BUFFER_CHANGE_UPDATE => {
                logicalrep_write_update(
                    (*ctx).out,
                    xid,
                    targetrel,
                    old_slot,
                    new_slot,
                    (*data).binary,
                    (*relentry).columns,
                    (*relentry).include_gencols_type,
                );
            }
            REORDER_BUFFER_CHANGE_DELETE => {
                logicalrep_write_delete(
                    (*ctx).out,
                    xid,
                    targetrel,
                    old_slot,
                    (*data).binary,
                    (*relentry).columns,
                    (*relentry).include_gencols_type,
                );
            }
            _ => {
                Assert!(false);
            }
        }

        OutputPluginWrite(ctx, true);
    }

    /* cleanup: */
    if RelationIsValid(ancestor) {
        RelationClose(ancestor);
        #[allow(unused_assignments)]
        {
            ancestor = null_mut();
        }
    }

    /* Drop the new slots that were used to store the converted tuples. */
    if !(*relentry).attrmap.is_null() {
        if !old_slot.is_null() {
            ExecDropSingleTupleTableSlot(old_slot);
        }

        if !new_slot.is_null() {
            ExecDropSingleTupleTableSlot(new_slot);
        }
    }

    MemoryContextSwitchTo(old);
    MemoryContextReset((*data).context);
}

unsafe extern "C" fn pgoutput_truncate(
    ctx: *mut LogicalDecodingContext,
    txn: *mut ReorderBufferTXN,
    nrelations: c_int,
    relations: *mut Relation,
    change: *mut ReorderBufferChange,
) {
    let data: *mut PGOutputData = (*ctx).output_plugin_private as *mut PGOutputData;
    let txndata: *mut PGOutputTxnData = (*txn).output_plugin_private as *mut PGOutputTxnData;
    let old: MemoryContext;
    let mut relentry: *mut RelationSyncEntry;
    let mut i: c_int;
    let mut nrelids: c_int;
    let relids: *mut Oid;
    let mut xid: TransactionId = InvalidTransactionId;

    /* Remember the xid for the change in streaming mode. See pgoutput_change. */
    if (*data).in_streaming {
        xid = (*(*change).txn).xid;
    }

    old = MemoryContextSwitchTo((*data).context);

    /* (int * size_t, computed in size_t as the C does) */
    relids = palloc0((nrelations as Size).wrapping_mul(size_of::<Oid>())) as *mut Oid;
    nrelids = 0;

    i = 0;
    while i < nrelations {
        let relation: Relation = *relations.offset(i as isize);
        let relid: Oid = RelationGetRelid(relation);

        if !is_publishable_relation(relation) {
            i += 1;
            continue;
        }

        relentry = get_rel_sync_entry(data, relation);

        if !(*relentry).pubactions.pubtruncate {
            i += 1;
            continue;
        }

        /*
         * Don't send partitions if the publication wants to send only the
         * root tables through it.
         */
        if (*(*relation).rd_rel).relispartition && (*relentry).publish_as_relid != relid {
            i += 1;
            continue;
        }

        *relids.offset(nrelids as isize) = relid;
        nrelids += 1;

        /* Send BEGIN if we haven't yet */
        if !txndata.is_null() && !(*txndata).sent_begin_txn {
            pgoutput_send_begin(ctx, txn);
        }

        maybe_send_schema(ctx, change, relation, relentry);
        i += 1;
    }

    if nrelids > 0 {
        OutputPluginPrepareWrite(ctx, true);
        logicalrep_write_truncate(
            (*ctx).out,
            xid,
            nrelids,
            relids,
            (*change).data.truncate.cascade,
            (*change).data.truncate.restart_seqs,
        );
        OutputPluginWrite(ctx, true);
    }

    MemoryContextSwitchTo(old);
    MemoryContextReset((*data).context);
}

unsafe extern "C" fn pgoutput_message(
    ctx: *mut LogicalDecodingContext,
    txn: *mut ReorderBufferTXN,
    message_lsn: XLogRecPtr,
    transactional: bool,
    prefix: *const c_char,
    sz: Size,
    message: *const c_char,
) {
    let data: *mut PGOutputData = (*ctx).output_plugin_private as *mut PGOutputData;
    let mut xid: TransactionId = InvalidTransactionId;

    if !(*data).messages {
        return;
    }

    /*
     * Remember the xid for the message in streaming mode. See
     * pgoutput_change.
     */
    if (*data).in_streaming {
        xid = (*txn).xid;
    }

    /*
     * Output BEGIN if we haven't yet. Avoid for non-transactional messages.
     */
    if transactional {
        let txndata: *mut PGOutputTxnData = (*txn).output_plugin_private as *mut PGOutputTxnData;

        /* Send BEGIN if we haven't yet */
        if !txndata.is_null() && !(*txndata).sent_begin_txn {
            pgoutput_send_begin(ctx, txn);
        }
    }

    OutputPluginPrepareWrite(ctx, true);
    logicalrep_write_message(
        (*ctx).out,
        xid,
        message_lsn,
        transactional,
        prefix,
        sz,
        message,
    );
    OutputPluginWrite(ctx, true);
}

/*
 * Return true if the data is associated with an origin and the user has
 * requested the changes that don't have an origin, false otherwise.
 */
#[allow(clippy::needless_bool)] /* the C ends with if (...) return true; return false; */
unsafe extern "C" fn pgoutput_origin_filter(
    ctx: *mut LogicalDecodingContext,
    origin_id: ReplOriginId,
) -> bool {
    let data: *mut PGOutputData = (*ctx).output_plugin_private as *mut PGOutputData;

    if (*data).publish_no_origin && origin_id as c_int != InvalidReplOriginId {
        return true;
    }

    false
}

/*
 * Shutdown the output plugin.
 *
 * Note, we don't need to clean the data->context, data->cachectx, and
 * data->pubctx as they are child contexts of the ctx->context so they
 * will be cleaned up by logical decoding machinery.
 */
#[allow(unused_variables)] /* ctx is unused, as in the C */
unsafe extern "C" fn pgoutput_shutdown(ctx: *mut LogicalDecodingContext) {
    pgoutput_memory_context_reset(null_mut());
}

/*
 * Load publications from the list of publication names.
 *
 * Here, we skip the publications that don't exist yet. This will allow us
 * to silently continue the replication in the absence of a missing publication.
 * This is required because we allow the users to create publications after they
 * have specified the required publications at the time of replication start.
 */
#[allow(non_snake_case)]
unsafe fn LoadPublications(pubnames: *mut List) -> *mut List {
    pg_func!(LoadPublications);
    let mut result: *mut List = NIL;
    let mut lc: *mut ListCell;

    foreach!(lc, pubnames, {
        let pubname: *mut c_char = *lfirst(lc) as *mut c_char;
        let pub_: *mut Publication = GetPublicationByName(pubname, true);

        if !pub_.is_null() {
            result = lappend(result, pub_.cast::<c_void>());
        } else {
            ereport!(
                WARNING,
                errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                errmsg!("skipped loading publication \"%s\"", pubname),
                errdetail!("The publication does not exist at this point in the WAL."),
                errhint!("Create the publication if it does not exist.")
            );
        }
    });

    result
}

/*
 * Publication syscache invalidation callback.
 *
 * Called for invalidations on pg_publication.
 *
 * A static function, but registered with CacheRegisterSyscacheCallback() as
 * a C function pointer, so it has the C ABI.
 */
#[allow(unused_variables)] /* the parameters are unused, as in the C */
unsafe extern "C" fn publication_invalidation_cb(
    arg: Datum,
    cacheid: SysCacheIdentifier,
    hashvalue: uint32,
) {
    publications_valid = false;
}

/*
 * START STREAM callback
 */
unsafe extern "C" fn pgoutput_stream_start(
    ctx: *mut LogicalDecodingContext,
    txn: *mut ReorderBufferTXN,
) {
    let data: *mut PGOutputData = (*ctx).output_plugin_private as *mut PGOutputData;
    let mut send_replication_origin: bool = (*txn).origin_id as c_int != InvalidReplOriginId;

    /* we can't nest streaming of transactions */
    Assert!(!(*data).in_streaming);

    /*
     * If we already sent the first stream for this transaction then don't
     * send the origin id in the subsequent streams.
     */
    if rbtxn_is_streamed(txn) {
        send_replication_origin = false;
    }

    OutputPluginPrepareWrite(ctx, !send_replication_origin);
    logicalrep_write_stream_start((*ctx).out, (*txn).xid, !rbtxn_is_streamed(txn));

    send_repl_origin(
        ctx,
        (*txn).origin_id,
        InvalidXLogRecPtr as XLogRecPtr,
        send_replication_origin,
    );

    OutputPluginWrite(ctx, true);

    /* we're streaming a chunk of transaction now */
    (*data).in_streaming = true;
}

/*
 * STOP STREAM callback
 */
#[allow(unused_variables)] /* txn is unused, as in the C */
unsafe extern "C" fn pgoutput_stream_stop(
    ctx: *mut LogicalDecodingContext,
    txn: *mut ReorderBufferTXN,
) {
    let data: *mut PGOutputData = (*ctx).output_plugin_private as *mut PGOutputData;

    /* we should be streaming a transaction */
    Assert!((*data).in_streaming);

    OutputPluginPrepareWrite(ctx, true);
    logicalrep_write_stream_stop((*ctx).out);
    OutputPluginWrite(ctx, true);

    /* we've stopped streaming a transaction */
    (*data).in_streaming = false;
}

/*
 * Notify downstream to discard the streamed transaction (along with all
 * its subtransactions, if it's a toplevel transaction).
 */
unsafe extern "C" fn pgoutput_stream_abort(
    ctx: *mut LogicalDecodingContext,
    txn: *mut ReorderBufferTXN,
    abort_lsn: XLogRecPtr,
) {
    let toptxn: *mut ReorderBufferTXN;
    let data: *mut PGOutputData = (*ctx).output_plugin_private as *mut PGOutputData;
    let write_abort_info: bool = (*data).streaming as c_int == LOGICALREP_STREAM_PARALLEL as c_int;

    /*
     * The abort should happen outside streaming block, even for streamed
     * transactions. The transaction has to be marked as streamed, though.
     */
    Assert!(!(*data).in_streaming);

    /* determine the toplevel transaction */
    toptxn = rbtxn_get_toptxn(txn);

    Assert!(rbtxn_is_streamed(toptxn));

    OutputPluginPrepareWrite(ctx, true);
    logicalrep_write_stream_abort(
        (*ctx).out,
        (*toptxn).xid,
        (*txn).xid,
        abort_lsn,
        (*txn).__bindgen_anon_1.abort_time,
        write_abort_info,
    );

    OutputPluginWrite(ctx, true);

    cleanup_rel_sync_cache((*toptxn).xid, false);
}

/*
 * Notify downstream to apply the streamed transaction (along with all
 * its subtransactions).
 */
unsafe extern "C" fn pgoutput_stream_commit(
    ctx: *mut LogicalDecodingContext,
    txn: *mut ReorderBufferTXN,
    commit_lsn: XLogRecPtr,
) {
    /* PG_USED_FOR_ASSERTS_ONLY */
    #[allow(unused_variables)]
    let data: *mut PGOutputData = (*ctx).output_plugin_private as *mut PGOutputData;

    /*
     * The commit should happen outside streaming block, even for streamed
     * transactions. The transaction has to be marked as streamed, though.
     */
    Assert!(!(*data).in_streaming);
    Assert!(rbtxn_is_streamed(txn));

    OutputPluginUpdateProgress(ctx, false);

    OutputPluginPrepareWrite(ctx, true);
    logicalrep_write_stream_commit((*ctx).out, txn, commit_lsn);
    OutputPluginWrite(ctx, true);

    cleanup_rel_sync_cache((*txn).xid, true);
}

/*
 * PREPARE callback (for streaming two-phase commit).
 *
 * Notify the downstream to prepare the transaction.
 */
unsafe extern "C" fn pgoutput_stream_prepare_txn(
    ctx: *mut LogicalDecodingContext,
    txn: *mut ReorderBufferTXN,
    prepare_lsn: XLogRecPtr,
) {
    Assert!(rbtxn_is_streamed(txn));

    OutputPluginUpdateProgress(ctx, false);
    OutputPluginPrepareWrite(ctx, true);
    logicalrep_write_stream_prepare((*ctx).out, txn, prepare_lsn);
    OutputPluginWrite(ctx, true);

    /* Schema cache updates at PREPARE survive ROLLBACK PREPARED. */
    cleanup_rel_sync_cache((*txn).xid, true);
}

/*
 * Initialize the relation schema sync cache for a decoding session.
 *
 * The hash table is destroyed at the end of a decoding session. While
 * relcache invalidations still exist and will still be invoked, they
 * will just see the null hash table global and take no action.
 */
unsafe fn init_rel_sync_cache(cachectx: MemoryContext) {
    let mut ctl = MaybeUninit::<HASHCTL>::uninit();
    static mut relation_callbacks_registered: bool = false;

    /* Nothing to do if hash table already exists */
    if !RelationSyncCache.is_null() {
        return;
    }

    /* Make a new hash table for the cache */
    (*ctl.as_mut_ptr()).keysize = size_of::<Oid>();
    (*ctl.as_mut_ptr()).entrysize = size_of::<RelationSyncEntry>();
    (*ctl.as_mut_ptr()).hcxt = cachectx;

    RelationSyncCache = hash_create(
        c"logical replication output relation cache".as_ptr(),
        128,
        ctl.as_ptr(),
        HASH_ELEM | HASH_CONTEXT | HASH_BLOBS,
    );

    Assert!(!RelationSyncCache.is_null());

    /* No more to do if we already registered callbacks */
    if relation_callbacks_registered {
        return;
    }

    /* We must update the cache entry for a relation after a relcache flush */
    CacheRegisterRelcacheCallback(Some(rel_sync_cache_relation_cb), 0 as Datum);

    /*
     * Flush all cache entries after a pg_namespace change, in case it was a
     * schema rename affecting a relation being replicated.
     *
     * XXX: It is not a good idea to invalidate all the relation entries in
     * RelationSyncCache on schema rename. We can optimize it to invalidate
     * only the required relations by either having a specific invalidation
     * message containing impacted relations or by having schema information
     * in each RelationSyncCache entry and using hashvalue of pg_namespace.oid
     * passed to the callback.
     */
    CacheRegisterSyscacheCallback(
        NAMESPACEOID,
        Some(rel_sync_cache_publication_cb),
        0 as Datum,
    );

    relation_callbacks_registered = true;
}

/*
 * We expect relatively small number of streamed transactions.
 */
unsafe fn get_schema_sent_in_streamed_txn(
    entry: *mut RelationSyncEntry,
    xid: TransactionId,
) -> bool {
    list_member_xid((*entry).streamed_txns, xid)
}

/*
 * Add the xid in the rel sync entry for which we have already sent the schema
 * of the relation.
 */
unsafe fn set_schema_sent_in_streamed_txn(entry: *mut RelationSyncEntry, xid: TransactionId) {
    let oldctx: MemoryContext;

    oldctx = MemoryContextSwitchTo(CacheMemoryContext);

    (*entry).streamed_txns = lappend_xid((*entry).streamed_txns, xid);

    MemoryContextSwitchTo(oldctx);
}

/*
 * Find or create entry in the relation schema cache.
 *
 * This looks up publications that the given relation is directly or
 * indirectly part of (the latter if it's really the relation's ancestor that
 * is part of a publication) and fills up the found entry with the information
 * about which operations to publish and whether to use an ancestor's schema
 * when publishing.
 */
unsafe fn get_rel_sync_entry(
    data: *mut PGOutputData,
    relation: Relation,
) -> *mut RelationSyncEntry {
    let entry: *mut RelationSyncEntry;
    let mut found: bool = false;
    let oldctx: MemoryContext;
    let relid: Oid = RelationGetRelid(relation);

    Assert!(!RelationSyncCache.is_null());

    /* Find cached relation info, creating if not found */
    entry = hash_search(
        RelationSyncCache,
        (&raw const relid).cast::<c_void>(),
        HASH_ENTER,
        &raw mut found,
    ) as *mut RelationSyncEntry;
    Assert!(!entry.is_null());

    /* initialize entry, if it's new */
    if !found {
        (*entry).replicate_valid = false;
        (*entry).schema_sent = false;
        (*entry).include_gencols_type = PUBLISH_GENCOLS_NONE;
        (*entry).streamed_txns = NIL;
        (*entry).pubactions.pubtruncate = false;
        (*entry).pubactions.pubdelete = (*entry).pubactions.pubtruncate;
        (*entry).pubactions.pubupdate = (*entry).pubactions.pubdelete;
        (*entry).pubactions.pubinsert = (*entry).pubactions.pubupdate;
        (*entry).new_slot = null_mut();
        (*entry).old_slot = null_mut();
        memset(
            (&raw mut (*entry).exprstate).cast::<c_void>(),
            0,
            size_of::<[*mut ExprState; NUM_ROWFILTER_PUBACTIONS as usize]>(),
        );
        (*entry).entry_cxt = null_mut();
        (*entry).publish_as_relid = InvalidOid;
        (*entry).columns = null_mut();
        (*entry).attrmap = null_mut();
    }

    /* Validate the entry */
    if !(*entry).replicate_valid {
        let schemaId: Oid = get_rel_namespace(relid);
        let pubids: *mut List = GetRelationIncludedPublications(relid);

        /*
         * We don't acquire a lock on the namespace system table as we build
         * the cache entry using a historic snapshot and all the later changes
         * are absorbed while decoding WAL.
         */
        let schemaPubids: *mut List = GetSchemaPublications(schemaId);
        let mut lc: *mut ListCell;
        let mut publish_as_relid: Oid = relid;
        let mut publish_ancestor_level: c_int = 0;
        let relkind: c_char = get_rel_relkind(relid);
        let mut rel_publications: *mut List = NIL;
        let mut ancestors: *mut List = NIL;

        /*
         * A partition whose concurrent detach has been committed but not
         * finalized reports no ancestors, even though relispartition is still
         * set. Treat it as a standalone table. Its changes are no longer
         * published via its former ancestors, but can still be published via
         * its own publications.
         */
        if get_rel_relispartition(relid) {
            ancestors = get_partition_ancestors(relid);
        }

        /* Reload publications if needed before use. */
        if !publications_valid {
            MemoryContextReset((*data).pubctx);

            oldctx = MemoryContextSwitchTo((*data).pubctx);
            (*data).publications = LoadPublications((*data).publication_names);
            MemoryContextSwitchTo(oldctx);
            publications_valid = true;
        }

        /*
         * Reset schema_sent status as the relation definition may have
         * changed.  Also reset pubactions to empty in case rel was dropped
         * from a publication.  Also free any objects that depended on the
         * earlier definition.
         */
        (*entry).schema_sent = false;
        (*entry).include_gencols_type = PUBLISH_GENCOLS_NONE;
        list_free((*entry).streamed_txns);
        (*entry).streamed_txns = NIL;
        bms_free((*entry).columns);
        (*entry).columns = null_mut();
        (*entry).pubactions.pubinsert = false;
        (*entry).pubactions.pubupdate = false;
        (*entry).pubactions.pubdelete = false;
        (*entry).pubactions.pubtruncate = false;

        /*
         * Tuple slots cleanups. (Will be rebuilt later if needed).
         */
        if !(*entry).old_slot.is_null() {
            let desc: TupleDesc = (*(*entry).old_slot).tts_tupleDescriptor;

            Assert!((*desc).tdrefcount == -1);

            ExecDropSingleTupleTableSlot((*entry).old_slot);

            /*
             * ExecDropSingleTupleTableSlot() would not free the TupleDesc, so
             * do it now to avoid any leaks.
             */
            FreeTupleDesc(desc);
        }
        if !(*entry).new_slot.is_null() {
            let desc: TupleDesc = (*(*entry).new_slot).tts_tupleDescriptor;

            Assert!((*desc).tdrefcount == -1);

            ExecDropSingleTupleTableSlot((*entry).new_slot);

            /*
             * ExecDropSingleTupleTableSlot() would not free the TupleDesc, so
             * do it now to avoid any leaks.
             */
            FreeTupleDesc(desc);
        }

        (*entry).old_slot = null_mut();
        (*entry).new_slot = null_mut();

        if !(*entry).attrmap.is_null() {
            free_attrmap((*entry).attrmap);
        }
        (*entry).attrmap = null_mut();

        /*
         * Row filter cache cleanups.
         */
        if !(*entry).entry_cxt.is_null() {
            MemoryContextDelete((*entry).entry_cxt);
        }

        (*entry).entry_cxt = null_mut();
        (*entry).estate = null_mut();
        memset(
            (&raw mut (*entry).exprstate).cast::<c_void>(),
            0,
            size_of::<[*mut ExprState; NUM_ROWFILTER_PUBACTIONS as usize]>(),
        );

        /*
         * Build publication cache. We can't use one provided by relcache as
         * relcache considers all publications that the given relation is in,
         * but here we only need to consider ones that the subscriber
         * requested.
         */
        foreach!(lc, (*data).publications, {
            let pub_: *mut Publication = *lfirst(lc) as *mut Publication;
            let mut publish: bool = false;

            /*
             * Under what relid should we publish changes in this publication?
             * We'll use the top-most relid across all publications. Also
             * track the ancestor level for this publication.
             */
            let mut pub_relid: Oid = relid;
            let mut ancestor_level: c_int = 0;

            /*
             * If this is a FOR ALL TABLES publication, pick the partition
             * root and set the ancestor level accordingly.
             */
            if (*pub_).alltables {
                let exceptpubids: *mut List;

                if !ancestors.is_null() {
                    let last_ancestor_relid: Oid = llast_oid(ancestors);

                    /*
                     * For a partition, changes are published via top-most
                     * ancestor when pubviaroot is true, so populate pub_relid
                     * accordingly.
                     */
                    if (*pub_).pubviaroot {
                        pub_relid = last_ancestor_relid;
                        ancestor_level = list_length(ancestors);
                    }

                    /*
                     * Only the top-most ancestor can appear in the EXCEPT
                     * clause. Therefore, for a partition, exclusion must be
                     * evaluated at the top-most ancestor.
                     */
                    exceptpubids = GetRelationExcludedPublications(last_ancestor_relid);
                } else {
                    /*
                     * For a regular table or a root partitioned table, check
                     * exclusion on table itself.
                     */
                    exceptpubids = GetRelationExcludedPublications(pub_relid);
                }

                if !list_member_oid(exceptpubids, (*pub_).oid) {
                    publish = true;
                }

                list_free(exceptpubids);

                if !publish {
                    continue;
                }
            }

            if !publish {
                let mut ancestor_published: bool = false;

                /*
                 * For a partition, check if any of the ancestors are
                 * published.  If so, note down the topmost ancestor that is
                 * published via this publication, which will be used as the
                 * relation via which to publish the partition's changes.
                 */
                if !ancestors.is_null() {
                    let ancestor: Oid;
                    let mut level: c_int = 0;

                    ancestor =
                        GetTopMostAncestorInPublication((*pub_).oid, ancestors, &raw mut level);

                    if ancestor != InvalidOid {
                        ancestor_published = true;
                        if (*pub_).pubviaroot {
                            pub_relid = ancestor;
                            ancestor_level = level;
                        }
                    }
                }

                if list_member_oid(pubids, (*pub_).oid)
                    || list_member_oid(schemaPubids, (*pub_).oid)
                    || ancestor_published
                {
                    publish = true;
                }
            }

            /*
             * If the relation is to be published, determine actions to
             * publish, and list of columns, if appropriate.
             *
             * Don't publish changes for partitioned tables, because
             * publishing those of its partitions suffices, unless partition
             * changes won't be published due to pubviaroot being set.
             */
            if publish && (relkind != RELKIND_PARTITIONED_TABLE as c_char || (*pub_).pubviaroot) {
                (*entry).pubactions.pubinsert |= (*pub_).pubactions.pubinsert;
                (*entry).pubactions.pubupdate |= (*pub_).pubactions.pubupdate;
                (*entry).pubactions.pubdelete |= (*pub_).pubactions.pubdelete;
                (*entry).pubactions.pubtruncate |= (*pub_).pubactions.pubtruncate;

                /*
                 * We want to publish the changes as the top-most ancestor
                 * across all publications. So we need to check if the already
                 * calculated level is higher than the new one. If yes, we can
                 * ignore the new value (as it's a child). Otherwise the new
                 * value is an ancestor, so we keep it.
                 */
                if publish_ancestor_level > ancestor_level {
                    continue;
                }

                /*
                 * If we found an ancestor higher up in the tree, discard the
                 * list of publications through which we replicate it, and use
                 * the new ancestor.
                 */
                if publish_ancestor_level < ancestor_level {
                    publish_as_relid = pub_relid;
                    publish_ancestor_level = ancestor_level;

                    /* reset the publication list for this relation */
                    rel_publications = NIL;
                } else {
                    /* Same ancestor level, has to be the same OID. */
                    Assert!(publish_as_relid == pub_relid);
                }

                /* Track publications for this ancestor. */
                rel_publications = lappend(rel_publications, pub_.cast::<c_void>());
            }
        });

        (*entry).publish_as_relid = publish_as_relid;

        /*
         * Initialize the tuple slot, map, and row filter. These are only used
         * when publishing inserts, updates, or deletes.
         */
        if (*entry).pubactions.pubinsert
            || (*entry).pubactions.pubupdate
            || (*entry).pubactions.pubdelete
        {
            /* Initialize the tuple slot and map */
            init_tuple_slot(data, relation, entry);

            /* Initialize the row filter */
            pgoutput_row_filter_init(data, rel_publications, entry);

            /* Check whether to publish generated columns. */
            check_and_init_gencol(data, rel_publications, entry);

            /* Initialize the column list */
            pgoutput_column_list_init(data, rel_publications, entry);
        }

        list_free(pubids);
        list_free(schemaPubids);
        list_free(rel_publications);
        list_free(ancestors);

        (*entry).replicate_valid = true;
    }

    entry
}

/*
 * Cleanup list of streamed transactions and update the schema_sent flag.
 *
 * When a streamed transaction commits, aborts or prepares, we need to remove
 * the toplevel XID from the schema cache. If the transaction aborted, the
 * subscriber will simply throw away the schema records we streamed, so we
 * don't need to do anything else.
 *
 * If the transaction is committed or prepared, the subscriber will update
 * the relation cache - so tweak the schema_sent flag accordingly.
 */
unsafe fn cleanup_rel_sync_cache(xid: TransactionId, mark_schema_sent: bool) {
    let mut hash_seq = MaybeUninit::<HASH_SEQ_STATUS>::uninit();
    let mut entry: *mut RelationSyncEntry;

    Assert!(!RelationSyncCache.is_null());

    hash_seq_init(hash_seq.as_mut_ptr(), RelationSyncCache);
    loop {
        entry = hash_seq_search(hash_seq.as_mut_ptr()) as *mut RelationSyncEntry;
        if entry.is_null() {
            break;
        }
        /*
         * We can set the schema_sent flag for an entry that has a committed
         * or prepared xid in the list as that ensures that the subscriber
         * would have the corresponding schema and we don't need to send it
         * unless there is any invalidation for that relation.
         */
        foreach_xid!(streamed_txn, streamed_txn__state, (*entry).streamed_txns, {
            if xid == streamed_txn {
                if mark_schema_sent {
                    (*entry).schema_sent = true;
                }

                (*entry).streamed_txns =
                    foreach_delete_current!((*entry).streamed_txns, streamed_txn__state);
                break;
            }
        });
    }
}

/*
 * Relcache invalidation callback
 *
 * A static function, but registered with CacheRegisterRelcacheCallback() and
 * CacheRegisterRelSyncCallback() as a C function pointer, so it has the C ABI.
 */
#[allow(unused_variables)] /* arg is unused, as in the C */
unsafe extern "C" fn rel_sync_cache_relation_cb(arg: Datum, relid: Oid) {
    let mut entry: *mut RelationSyncEntry;

    /*
     * We can get here if the plugin was used in SQL interface as the
     * RelationSyncCache is destroyed when the decoding finishes, but there is
     * no way to unregister the relcache invalidation callback.
     */
    if RelationSyncCache.is_null() {
        return;
    }

    /*
     * Nobody keeps pointers to entries in this hash table around outside
     * logical decoding callback calls - but invalidation events can come in
     * *during* a callback if we do any syscache access in the callback.
     * Because of that we must mark the cache entry as invalid but not damage
     * any of its substructure here.  The next get_rel_sync_entry() call will
     * rebuild it all.
     */
    if OidIsValid(relid) {
        /*
         * Getting invalidations for relations that aren't in the table is
         * entirely normal.  So we don't care if it's found or not.
         */
        entry = hash_search(
            RelationSyncCache,
            (&raw const relid).cast::<c_void>(),
            HASH_FIND,
            null_mut(),
        ) as *mut RelationSyncEntry;
        if !entry.is_null() {
            (*entry).replicate_valid = false;
        }
    } else {
        /* Whole cache must be flushed. */
        let mut status = MaybeUninit::<HASH_SEQ_STATUS>::uninit();

        hash_seq_init(status.as_mut_ptr(), RelationSyncCache);
        loop {
            entry = hash_seq_search(status.as_mut_ptr()) as *mut RelationSyncEntry;
            if entry.is_null() {
                break;
            }
            (*entry).replicate_valid = false;
        }
    }
}

/*
 * Publication relation/schema map syscache invalidation callback
 *
 * Called for invalidations on pg_namespace.
 *
 * A static function, but registered with CacheRegisterSyscacheCallback() as
 * a C function pointer, so it has the C ABI.
 */
#[allow(unused_variables)] /* the parameters are unused, as in the C */
unsafe extern "C" fn rel_sync_cache_publication_cb(
    arg: Datum,
    cacheid: SysCacheIdentifier,
    hashvalue: uint32,
) {
    let mut status = MaybeUninit::<HASH_SEQ_STATUS>::uninit();
    let mut entry: *mut RelationSyncEntry;

    /*
     * We can get here if the plugin was used in SQL interface as the
     * RelationSyncCache is destroyed when the decoding finishes, but there is
     * no way to unregister the invalidation callbacks.
     */
    if RelationSyncCache.is_null() {
        return;
    }

    /*
     * We have no easy way to identify which cache entries this invalidation
     * event might have affected, so just mark them all invalid.
     */
    hash_seq_init(status.as_mut_ptr(), RelationSyncCache);
    loop {
        entry = hash_seq_search(status.as_mut_ptr()) as *mut RelationSyncEntry;
        if entry.is_null() {
            break;
        }
        (*entry).replicate_valid = false;
    }
}

/* Send Replication origin */
unsafe fn send_repl_origin(
    ctx: *mut LogicalDecodingContext,
    origin_id: ReplOriginId,
    origin_lsn: XLogRecPtr,
    send_origin: bool,
) {
    if send_origin {
        let mut origin: *mut c_char = null_mut();

        /*----------
         * XXX: which behaviour do we want here?
         *
         * Alternatives:
         *  - don't send origin message if origin name not found
         *    (that's what we do now)
         *  - throw error - that will break replication, not good
         *  - send some special "unknown" origin
         *----------
         */
        if replorigin_by_oid(origin_id, true, &raw mut origin) {
            /* Message boundary */
            OutputPluginWrite(ctx, false);
            OutputPluginPrepareWrite(ctx, true);

            logicalrep_write_origin((*ctx).out, origin, origin_lsn);
        }
    }
}
