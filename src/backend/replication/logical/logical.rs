/*-------------------------------------------------------------------------
 * logical.rs
 *	   PostgreSQL logical decoding coordination
 *
 * Copyright (c) 2012-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/backend/replication/logical/logical.rs
 *
 * NOTES
 *	  This file coordinates interaction between the various modules that
 *	  together provide logical decoding, primarily by providing so
 *	  called LogicalDecodingContexts. The goal is to encapsulate most of the
 *	  internal complexity for consumers of logical decoding, so they can
 *	  create and consume a changestream with a low amount of code. Builtin
 *	  consumers are the walsender and SQL SRF interface, but it's possible to
 *	  add further ones without changing core code, e.g. to consume changes in
 *	  a bgworker.
 *
 *	  The idea is that a consumer provides three callbacks, one to read WAL,
 *	  one to prepare a data write, and a final one for actually writing since
 *	  their implementation depends on the type of consumer.  Check
 *	  logicalfuncs.c for an example implementation of a fairly simple consumer
 *	  and an implementation of a WAL reading callback that's suitable for
 *	  simple consumers.
 *
 * Ported from logical.c.
 *-------------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::{align_of, offset_of, size_of, transmute, zeroed};
use core::ptr::null_mut;

use pg_sys::libc::strcmp;
use pg_sys::*;

pg_check_decl!(check_output_plugin_libraries(_, _, _));
pg_check_decl!(CheckLogicalDecodingRequirements(_));
pg_check_decl!(CreateInitDecodingContext(_, _, _, _, _, _, _, _, _));
pg_check_decl!(CreateDecodingContext(_, _, _, _, _, _, _));
pg_check_decl!(DecodingContextReady(_));
pg_check_decl!(DecodingContextFindStartpoint(_));
pg_check_decl!(FreeDecodingContext(_));
pg_check_decl!(OutputPluginPrepareWrite(_, _));
pg_check_decl!(OutputPluginWrite(_, _));
pg_check_decl!(OutputPluginUpdateProgress(_, _));
pg_check_decl!(filter_prepare_cb_wrapper(_, _, _));
pg_check_decl!(filter_by_origin_cb_wrapper(_, _));
pg_check_decl!(LogicalIncreaseXminForSlot(_, _));
pg_check_decl!(LogicalIncreaseRestartDecodingForSlot(_, _));
pg_check_decl!(LogicalConfirmReceivedLocation(_));
pg_check_decl!(ResetLogicalStreamingState());
pg_check_decl!(UpdateDecodingStats(_));
pg_check_decl!(LogicalReplicationSlotCheckPendingWal(_, _));
pg_check_decl!(LogicalSlotAdvanceAndCheckSnapState(_, _));

/* data for errcontext callback */
#[repr(C)]
struct LogicalErrorCallbackState {
    ctx: *mut LogicalDecodingContext,
    callback_name: *const c_char,
    report_location: XLogRecPtr,
}

/* sizes and offsets of the C's struct, from a C program built against the headers */
const _: () = {
    assert!(size_of::<LogicalErrorCallbackState>() == 24);
    assert!(align_of::<LogicalErrorCallbackState>() == 8);
    assert!(offset_of!(LogicalErrorCallbackState, ctx) == 0);
    assert!(offset_of!(LogicalErrorCallbackState, callback_name) == 8);
    assert!(offset_of!(LogicalErrorCallbackState, report_location) == 16);
};

/* GUC variables */
#[unsafe(no_mangle)]
pub static mut output_plugin_libraries_string: *mut c_char = null_mut();

/* output_plugin_libraries_string has the type replication/logical.h declares */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut *mut c_char; 2] = [
            &raw mut pg_sys::output_plugin_libraries_string,
            &raw mut output_plugin_libraries_string,
        ];
    }
};

/* wrappers around output plugin callbacks */
/* static void output_plugin_error_callback(void *arg); */
/* static void startup_cb_wrapper(LogicalDecodingContext *ctx, OutputPluginOptions *opt,
bool is_init); */
/* static void shutdown_cb_wrapper(LogicalDecodingContext *ctx); */
/* static void begin_cb_wrapper(ReorderBuffer *cache, ReorderBufferTXN *txn); */
/* static void commit_cb_wrapper(ReorderBuffer *cache, ReorderBufferTXN *txn,
XLogRecPtr commit_lsn); */
/* static void begin_prepare_cb_wrapper(ReorderBuffer *cache, ReorderBufferTXN *txn); */
/* static void prepare_cb_wrapper(ReorderBuffer *cache, ReorderBufferTXN *txn,
XLogRecPtr prepare_lsn); */
/* static void commit_prepared_cb_wrapper(ReorderBuffer *cache, ReorderBufferTXN *txn,
XLogRecPtr commit_lsn); */
/* static void rollback_prepared_cb_wrapper(ReorderBuffer *cache, ReorderBufferTXN *txn,
XLogRecPtr prepare_end_lsn, TimestampTz prepare_time); */
/* static void change_cb_wrapper(ReorderBuffer *cache, ReorderBufferTXN *txn,
Relation relation, ReorderBufferChange *change); */
/* static void truncate_cb_wrapper(ReorderBuffer *cache, ReorderBufferTXN *txn,
int nrelations, Relation relations[], ReorderBufferChange *change); */
/* static void message_cb_wrapper(ReorderBuffer *cache, ReorderBufferTXN *txn,
XLogRecPtr message_lsn, bool transactional,
const char *prefix, Size message_size, const char *message); */

/* streaming callbacks */
/* static void stream_start_cb_wrapper(ReorderBuffer *cache, ReorderBufferTXN *txn,
XLogRecPtr first_lsn); */
/* static void stream_stop_cb_wrapper(ReorderBuffer *cache, ReorderBufferTXN *txn,
XLogRecPtr last_lsn); */
/* static void stream_abort_cb_wrapper(ReorderBuffer *cache, ReorderBufferTXN *txn,
XLogRecPtr abort_lsn); */
/* static void stream_prepare_cb_wrapper(ReorderBuffer *cache, ReorderBufferTXN *txn,
XLogRecPtr prepare_lsn); */
/* static void stream_commit_cb_wrapper(ReorderBuffer *cache, ReorderBufferTXN *txn,
XLogRecPtr commit_lsn); */
/* static void stream_change_cb_wrapper(ReorderBuffer *cache, ReorderBufferTXN *txn,
Relation relation, ReorderBufferChange *change); */
/* static void stream_message_cb_wrapper(ReorderBuffer *cache, ReorderBufferTXN *txn,
XLogRecPtr message_lsn, bool transactional,
const char *prefix, Size message_size, const char *message); */
/* static void stream_truncate_cb_wrapper(ReorderBuffer *cache, ReorderBufferTXN *txn,
int nrelations, Relation relations[], ReorderBufferChange *change); */

/* callback to update txn's progress */
/* static void update_progress_txn_cb_wrapper(ReorderBuffer *cache,
ReorderBufferTXN *txn,
XLogRecPtr lsn); */

/* static void LoadOutputPlugin(OutputPluginCallbacks *callbacks, const char *plugin); */

/* check_hook: validate new output_plugin_libraries value */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn check_output_plugin_libraries(
    newval: *mut *mut c_char,
    extra: *mut *mut c_void,
    source: GucSource,
) -> bool {
    let copy: *mut c_char;
    /* uninitialized in the C; SplitGUCList() sets it */
    let mut components: *mut List = NIL;
    let mut ok: bool = true;

    copy = guc_strdup(LOG, *newval);
    if copy.is_null() {
        return false;
    }

    /*
     * XXX SplitGUCList won't respect guc_malloc requirements, but this is
     * consistent with other check_hook implementations...
     */
    if !SplitGUCList(copy, b',' as c_char, &raw mut components) {
        GUC_check_errdetail!("List syntax is invalid.");
        ok = false;
    }

    /*
     * Like with related GUC_LIST_QUOTE variables, we check only syntax here
     * and not the existence of the plugins themselves.
     */

    list_free(components);
    guc_free(copy.cast::<c_void>());

    ok
}

/*
 * Make sure the current settings & environment are capable of doing logical
 * decoding.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CheckLogicalDecodingRequirements(repack: bool) {
    pg_func!(CheckLogicalDecodingRequirements);

    CheckSlotRequirements(repack);

    /*
     * NB: Adding a new requirement likely means that RestoreSlotFromDisk()
     * needs the same check.
     */

    if MyDatabaseId == InvalidOid {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("logical decoding requires a database connection")
        );
    }

    /* CheckSlotRequirements() has already checked if wal_level >= 'replica' */
    Assert!(wal_level >= WAL_LEVEL_REPLICA as c_int);

    /* Check if logical decoding is available on standby */
    if RecoveryInProgress() && !IsLogicalDecodingEnabled() {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!(
                "logical decoding on standby requires \"effective_wal_level\" >= \"logical\" on the primary"
            ),
            errhint!(
                "Set \"wal_level\" >= \"logical\" or create at least one logical slot when \"wal_level\" = \"replica\"."
            )
        );
    }
}

/*
 * Helper function for CreateInitDecodingContext() and
 * CreateDecodingContext() performing common tasks.
 */
#[allow(clippy::too_many_arguments)]
unsafe fn StartupDecodingContext(
    output_plugin_options: *mut List,
    start_lsn: XLogRecPtr,
    xmin_horizon: TransactionId,
    need_full_snapshot: bool,
    fast_forward: bool,
    in_create: bool,
    for_repack: bool,
    xl_routine: *mut XLogReaderRoutine,
    prepare_write: LogicalOutputPluginWriterPrepareWrite,
    do_write: LogicalOutputPluginWriterWrite,
    update_progress: LogicalOutputPluginWriterUpdateProgress,
) -> *mut LogicalDecodingContext {
    pg_func!(StartupDecodingContext);

    let slot: *mut ReplicationSlot;
    let context: MemoryContext;
    let old_context: MemoryContext;
    let ctx: *mut LogicalDecodingContext;

    /* shorter lines... */
    slot = MyReplicationSlot;

    context = AllocSetContextCreate(
        CurrentMemoryContext,
        c"Logical decoding context",
        /* ALLOCSET_DEFAULT_SIZES */
        ALLOCSET_DEFAULT_MINSIZE as Size,
        ALLOCSET_DEFAULT_INITSIZE as Size,
        ALLOCSET_DEFAULT_MAXSIZE as Size,
    );
    old_context = MemoryContextSwitchTo(context);
    ctx = palloc0_object::<LogicalDecodingContext>();

    (*ctx).context = context;

    /*
     * (re-)load output plugins, so we detect a bad (removed) output plugin
     * now.
     */
    if !fast_forward {
        /*
         * Before loading this library, make sure it's been blessed for
         * logical decoding.
         */
        let plugin: *const c_char = NameStr(&raw const (*slot).data.plugin);
        let mut plugin_allowed: bool = false;

        if strcmp(plugin, c"pgrepack".as_ptr()) == 0 {
            /*
             * REPACK is a special case -- print a more helpful error message
             * here if we're not being called in the correct context.
             */
            if !for_repack || !AmRepackWorker() {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                    errmsg!(
                        "unsupported use of logical decoding plugin \"%s\"",
                        c"pgrepack".as_ptr()
                    ),
                    errdetail!(
                        "This plugin can only be used by %s.",
                        c"REPACK (CONCURRENTLY)".as_ptr()
                    )
                );
            }

            plugin_allowed = true;
        } else if !output_plugin_libraries_string.is_null()
            && *output_plugin_libraries_string.add(0) != 0
        {
            /* Check this plugin against output_plugin_libraries. */
            let rawstring: *mut c_char;
            let mut elemlist: *mut List = NIL;

            /* Need a modifiable copy */
            rawstring = pstrdup(output_plugin_libraries_string);

            /* The check_hook should have already handled syntax errors. */
            if !SplitGUCList(rawstring, b',' as c_char, &raw mut elemlist) {
                elog!(
                    ERROR,
                    "internal error: invalid output_plugin_libraries syntax after check_hook"
                );
            }

            foreach_ptr!(c_char, allowed, allowed__state, elemlist, {
                if strcmp(allowed, plugin) == 0 {
                    plugin_allowed = true;
                    break;
                }
            });

            list_free(elemlist);
            pfree(rawstring.cast::<c_void>());
        }

        if !plugin_allowed {
            /*
             * Use the same error message as check_restricted_library_name(),
             * but provide additional context for the DBA in the logs. (The
             * HINT will be sent to the client, but that's not a secret.)
             */
            ereport!(
                ERROR,
                errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
                errmsg!("library \"%s\" may not be used as an output plugin", plugin),
                /*- translator: The second %s is the value of the output_plugin_libraries GUC, which may contain whitespace, commas, and double-quotes (") */
                errdetail_log!(
                    "The configuration parameter \"%s\" (currently '%s') does not name this library as a trusted output plugin.",
                    c"output_plugin_libraries".as_ptr(),
                    output_plugin_libraries_string
                ),
                errhint!(
                    "If it is safe for all REPLICATION users to use this library as an output plugin, add it to \"%s\" and reload the server configuration.",
                    c"output_plugin_libraries".as_ptr()
                )
            );
        }

        LoadOutputPlugin(&raw mut (*ctx).callbacks, plugin);
    }

    /*
     * Now that the slot's xmin has been set, we can announce ourselves as a
     * logical decoding backend which doesn't need to be checked individually
     * when computing the xmin horizon because the xmin is enforced via
     * replication slots.
     *
     * We can only do so if we're outside of a transaction (i.e. the case when
     * streaming changes via walsender), otherwise an already setup
     * snapshot/xid would end up being ignored. That's not a particularly
     * bothersome restriction since the SQL interface can't be used for
     * streaming anyway.
     */
    if !IsTransactionOrTransactionBlock() {
        LWLockAcquire(ProcArrayLock(), LW_EXCLUSIVE);
        /* (the uint8 is promoted to int, and the result converted back) */
        (*MyProc).statusFlags =
            ((*MyProc).statusFlags as c_int | PROC_IN_LOGICAL_DECODING) as uint8;
        *(*ProcGlobal)
            .statusFlags
            .offset((*MyProc).pgxactoff as isize) = (*MyProc).statusFlags;
        LWLockRelease(ProcArrayLock());
    }

    (*ctx).slot = slot;

    (*ctx).reader = XLogReaderAllocate(
        wal_segment_size,
        null_mut(),
        xl_routine,
        ctx.cast::<c_void>(),
    );
    if (*ctx).reader.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_OUT_OF_MEMORY),
            errmsg!("out of memory"),
            errdetail!("Failed while allocating a WAL reading processor.")
        );
    }

    (*ctx).reorder = ReorderBufferAllocate();
    (*ctx).snapshot_builder = AllocateSnapshotBuilder(
        (*ctx).reorder,
        xmin_horizon,
        start_lsn,
        need_full_snapshot,
        in_create,
        (*slot).data.two_phase_at,
    );

    (*(*ctx).reorder).private_data = ctx.cast::<c_void>();

    /* wrap output plugin callbacks, so we can add error context information */
    (*(*ctx).reorder).begin = Some(begin_cb_wrapper);
    (*(*ctx).reorder).apply_change = Some(change_cb_wrapper);
    (*(*ctx).reorder).apply_truncate = Some(truncate_cb_wrapper);
    (*(*ctx).reorder).commit = Some(commit_cb_wrapper);
    (*(*ctx).reorder).message = Some(message_cb_wrapper);

    /*
     * To support streaming, we require start/stop/abort/commit/change
     * callbacks. The message and truncate callbacks are optional, similar to
     * regular output plugins. We however enable streaming when at least one
     * of the methods is enabled so that we can easily identify missing
     * methods.
     *
     * We decide it here, but only check it later in the wrappers.
     */
    (*ctx).streaming = (*ctx).callbacks.stream_start_cb.is_some()
        || (*ctx).callbacks.stream_stop_cb.is_some()
        || (*ctx).callbacks.stream_abort_cb.is_some()
        || (*ctx).callbacks.stream_commit_cb.is_some()
        || (*ctx).callbacks.stream_change_cb.is_some()
        || (*ctx).callbacks.stream_message_cb.is_some()
        || (*ctx).callbacks.stream_truncate_cb.is_some();

    /*
     * streaming callbacks
     *
     * stream_message and stream_truncate callbacks are optional, so we do not
     * fail with ERROR when missing, but the wrappers simply do nothing. We
     * must set the ReorderBuffer callbacks to something, otherwise the calls
     * from there will crash (we don't want to move the checks there).
     */
    (*(*ctx).reorder).stream_start = Some(stream_start_cb_wrapper);
    (*(*ctx).reorder).stream_stop = Some(stream_stop_cb_wrapper);
    (*(*ctx).reorder).stream_abort = Some(stream_abort_cb_wrapper);
    (*(*ctx).reorder).stream_prepare = Some(stream_prepare_cb_wrapper);
    (*(*ctx).reorder).stream_commit = Some(stream_commit_cb_wrapper);
    (*(*ctx).reorder).stream_change = Some(stream_change_cb_wrapper);
    (*(*ctx).reorder).stream_message = Some(stream_message_cb_wrapper);
    (*(*ctx).reorder).stream_truncate = Some(stream_truncate_cb_wrapper);

    /*
     * To support two-phase logical decoding, we require
     * begin_prepare/prepare/commit-prepare/abort-prepare callbacks. The
     * filter_prepare callback is optional. We however enable two-phase
     * logical decoding when at least one of the methods is enabled so that we
     * can easily identify missing methods.
     *
     * We decide it here, but only check it later in the wrappers.
     */
    (*ctx).twophase = (*ctx).callbacks.begin_prepare_cb.is_some()
        || (*ctx).callbacks.prepare_cb.is_some()
        || (*ctx).callbacks.commit_prepared_cb.is_some()
        || (*ctx).callbacks.rollback_prepared_cb.is_some()
        || (*ctx).callbacks.stream_prepare_cb.is_some()
        || (*ctx).callbacks.filter_prepare_cb.is_some();

    /*
     * Callback to support decoding at prepare time.
     */
    (*(*ctx).reorder).begin_prepare = Some(begin_prepare_cb_wrapper);
    (*(*ctx).reorder).prepare = Some(prepare_cb_wrapper);
    (*(*ctx).reorder).commit_prepared = Some(commit_prepared_cb_wrapper);
    (*(*ctx).reorder).rollback_prepared = Some(rollback_prepared_cb_wrapper);

    /*
     * Callback to support updating progress during sending data of a
     * transaction (and its subtransactions) to the output plugin.
     */
    (*(*ctx).reorder).update_progress_txn = Some(update_progress_txn_cb_wrapper);

    (*ctx).out = makeStringInfo();
    (*ctx).prepare_write = prepare_write;
    (*ctx).write = do_write;
    (*ctx).update_progress = update_progress;

    (*ctx).output_plugin_options = output_plugin_options;

    (*ctx).fast_forward = fast_forward;

    MemoryContextSwitchTo(old_context);

    ctx
}

/*
 * Create a new decoding context, for a new logical slot.
 *
 * plugin -- contains the name of the output plugin
 * output_plugin_options -- contains options passed to the output plugin
 * need_full_snapshot -- if true, must obtain a snapshot able to read all
 *		tables; if false, one that can read only catalogs is acceptable.
 * for_repack -- if true, we're going to be decoding for REPACK.
 * restart_lsn -- if given as invalid, it's this routine's responsibility to
 *		mark WAL as reserved by setting a convenient restart_lsn for the slot.
 *		Otherwise, we set for decoding to start from the given LSN without
 *		marking WAL reserved beforehand.  In that scenario, it's up to the
 *		caller to guarantee that WAL remains available.
 * xl_routine -- XLogReaderRoutine for underlying XLogReader
 * prepare_write, do_write, update_progress --
 *		callbacks that perform the use-case dependent, actual, work.
 *
 * Needs to be called while in a memory context that's at least as long lived
 * as the decoding context because further memory contexts will be created
 * inside it.
 *
 * Returns an initialized decoding context after calling the output plugin's
 * startup function.
 */
/* output_plugin_options is not used: StartupDecodingContext() is passed NIL, as in the C */
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments, unused_variables)]
pub unsafe extern "C" fn CreateInitDecodingContext(
    plugin: *const c_char,
    output_plugin_options: *mut List,
    need_full_snapshot: bool,
    for_repack: bool,
    restart_lsn: XLogRecPtr,
    xl_routine: *mut XLogReaderRoutine,
    prepare_write: LogicalOutputPluginWriterPrepareWrite,
    do_write: LogicalOutputPluginWriterWrite,
    update_progress: LogicalOutputPluginWriterUpdateProgress,
) -> *mut LogicalDecodingContext {
    pg_func!(CreateInitDecodingContext);

    /* (the C's initial value is overwritten before it is read) */
    #[allow(unused_assignments)]
    let mut xmin_horizon: TransactionId = InvalidTransactionId;
    let slot: *mut ReplicationSlot;
    /* uninitialized in the C; namestrcpy() fills it */
    let mut plugin_name: NameData = zeroed();
    let ctx: *mut LogicalDecodingContext;
    let old_context: MemoryContext;

    /*
     * On a standby, this check is also required while creating the slot.
     * Check the comments in the function.
     */
    CheckLogicalDecodingRequirements(for_repack);

    /* shorter lines... */
    slot = MyReplicationSlot;

    /* first some sanity checks that are unlikely to be violated */
    if slot.is_null() {
        elog!(
            ERROR,
            "cannot perform logical decoding without an acquired slot"
        );
    }

    if plugin.is_null() {
        elog!(
            ERROR,
            "cannot initialize logical decoding without a specified plugin"
        );
    }

    /* Make sure the passed slot is suitable. These are user facing errors. */
    if SlotIsPhysical(slot) {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("cannot use physical replication slot for logical decoding")
        );
    }

    if (*slot).data.database != MyDatabaseId {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!(
                "replication slot \"%s\" was not created in this database",
                NameStr(&raw const (*slot).data.name)
            )
        );
    }

    if IsTransactionState() && GetTopTransactionIdIfAny() != InvalidTransactionId {
        ereport!(
            ERROR,
            errcode(ERRCODE_ACTIVE_SQL_TRANSACTION),
            errmsg!(
                "cannot create logical replication slot in transaction that has performed writes"
            )
        );
    }

    /*
     * Register output plugin name with slot.  We need the mutex to avoid
     * concurrent reading of a partially copied string.  But we don't want any
     * complicated code while holding a spinlock, so do namestrcpy() outside.
     */
    namestrcpy(&raw mut plugin_name, plugin);
    SpinLockAcquire(&raw mut (*slot).mutex);
    (*slot).data.plugin = plugin_name;
    SpinLockRelease(&raw mut (*slot).mutex);

    if !XLogRecPtrIsValid(restart_lsn) {
        ReplicationSlotReserveWal();
    } else {
        SpinLockAcquire(&raw mut (*slot).mutex);
        (*slot).data.restart_lsn = restart_lsn;
        SpinLockRelease(&raw mut (*slot).mutex);
    }

    /* ----
     * This is a bit tricky: We need to determine a safe xmin horizon to start
     * decoding from, to avoid starting from a running xacts record referring
     * to xids whose rows have been vacuumed or pruned
     * already. GetOldestSafeDecodingTransactionId() returns such a value, but
     * without further interlock its return value might immediately be out of
     * date.
     *
     * So we have to acquire both the ReplicationSlotControlLock and the
     * ProcArrayLock to prevent concurrent computation and update of new xmin
     * horizons by other backends, get the safe decoding xid, and inform the
     * slot machinery about the new limit. Once that's done both locks can be
     * released as the slot machinery now is protecting against vacuum.
     *
     * Note that, temporarily, the data, not just the catalog, xmin has to be
     * reserved if a data snapshot is to be exported.  Otherwise the initial
     * data snapshot created here is not guaranteed to be valid. After that
     * the data xmin doesn't need to be managed anymore and the global xmin
     * should be recomputed. As we are fine with losing the pegged data xmin
     * after crash - no chance a snapshot would get exported anymore - we can
     * get away with just setting the slot's
     * effective_xmin. ReplicationSlotRelease will reset it again.
     *
     * ----
     */
    LWLockAcquire(ReplicationSlotControlLock(), LW_EXCLUSIVE);
    LWLockAcquire(ProcArrayLock(), LW_EXCLUSIVE);

    xmin_horizon = GetOldestSafeDecodingTransactionId(!need_full_snapshot);

    SpinLockAcquire(&raw mut (*slot).mutex);
    (*slot).effective_catalog_xmin = xmin_horizon;
    (*slot).data.catalog_xmin = xmin_horizon;
    if need_full_snapshot {
        (*slot).effective_xmin = xmin_horizon;
    }
    SpinLockRelease(&raw mut (*slot).mutex);

    ReplicationSlotsComputeRequiredXmin(true);

    LWLockRelease(ProcArrayLock());
    LWLockRelease(ReplicationSlotControlLock());

    ReplicationSlotMarkDirty();
    ReplicationSlotSave();

    ctx = StartupDecodingContext(
        NIL,
        restart_lsn,
        xmin_horizon,
        need_full_snapshot,
        false,
        true,
        for_repack,
        xl_routine,
        prepare_write,
        do_write,
        update_progress,
    );

    /* call output plugin initialization callback */
    old_context = MemoryContextSwitchTo((*ctx).context);
    if (*ctx).callbacks.startup_cb.is_some() {
        startup_cb_wrapper(ctx, &raw mut (*ctx).options, true);
    }
    MemoryContextSwitchTo(old_context);

    /*
     * We allow decoding of prepared transactions when the two_phase is
     * enabled at the time of slot creation, or when the two_phase option is
     * given at the streaming start, provided the plugin supports all the
     * callbacks for two-phase.
     */
    /* (bool &= bool: the int result of the & is 0 or 1) */
    (*ctx).twophase &= (*slot).data.two_phase;

    (*(*ctx).reorder).output_rewrites = (*ctx).options.receive_rewrites;

    ctx
}

/*
 * Create a new decoding context, for a logical slot that has previously been
 * used already.
 *
 * start_lsn
 *		The LSN at which to start decoding.  If InvalidXLogRecPtr, restart
 *		from the slot's confirmed_flush; otherwise, start from the specified
 *		location (but move it forwards to confirmed_flush if it's older than
 *		that, see below).
 *
 * output_plugin_options
 *		options passed to the output plugin.
 *
 * fast_forward
 *		bypass the generation of logical changes.
 *
 * xl_routine
 *		XLogReaderRoutine used by underlying xlogreader
 *
 * prepare_write, do_write, update_progress
 *		callbacks that have to be filled to perform the use-case dependent,
 *		actual work.
 *
 * Needs to be called while in a memory context that's at least as long lived
 * as the decoding context because further memory contexts will be created
 * inside it.
 *
 * Returns an initialized decoding context after calling the output plugin's
 * startup function.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CreateDecodingContext(
    mut start_lsn: XLogRecPtr,
    output_plugin_options: *mut List,
    fast_forward: bool,
    xl_routine: *mut XLogReaderRoutine,
    prepare_write: LogicalOutputPluginWriterPrepareWrite,
    do_write: LogicalOutputPluginWriterWrite,
    update_progress: LogicalOutputPluginWriterUpdateProgress,
) -> *mut LogicalDecodingContext {
    pg_func!(CreateDecodingContext);

    let ctx: *mut LogicalDecodingContext;
    let slot: *mut ReplicationSlot;
    let old_context: MemoryContext;

    /* shorter lines... */
    slot = MyReplicationSlot;

    /* first some sanity checks that are unlikely to be violated */
    if slot.is_null() {
        elog!(
            ERROR,
            "cannot perform logical decoding without an acquired slot"
        );
    }

    /* make sure the passed slot is suitable, these are user facing errors */
    if SlotIsPhysical(slot) {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("cannot use physical replication slot for logical decoding")
        );
    }

    /*
     * We need to access the system tables during decoding to build the
     * logical changes unless we are in fast_forward mode where no changes are
     * generated.
     */
    if (*slot).data.database != MyDatabaseId && !fast_forward {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!(
                "replication slot \"%s\" was not created in this database",
                NameStr(&raw const (*slot).data.name)
            )
        );
    }

    /*
     * The slots being synced from the primary can't be used for decoding as
     * they are used after failover. However, we do allow advancing the LSNs
     * during the synchronization of slots. See update_local_synced_slot.
     */
    if RecoveryInProgress() && (*slot).data.synced && !IsSyncingReplicationSlots() {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!(
                "cannot use replication slot \"%s\" for logical decoding",
                NameStr(&raw const (*slot).data.name)
            ),
            errdetail!("This replication slot is being synchronized from the primary server."),
            errhint!("Specify another replication slot.")
        );
    }

    /* slot must be valid to allow decoding */
    Assert!((*slot).data.invalidated == RS_INVAL_NONE);
    Assert!(XLogRecPtrIsValid((*slot).data.restart_lsn));

    if !XLogRecPtrIsValid(start_lsn) {
        /* continue from last position */
        start_lsn = (*slot).data.confirmed_flush;
    } else if start_lsn < (*slot).data.confirmed_flush {
        /*
         * It might seem like we should error out in this case, but it's
         * pretty common for a client to acknowledge a LSN it doesn't have to
         * do anything for, and thus didn't store persistently, because the
         * xlog records didn't result in anything relevant for logical
         * decoding. Clients have to be able to do that to support synchronous
         * replication.
         *
         * Starting at a different LSN than requested might not catch certain
         * kinds of client errors; so the client may wish to check that
         * confirmed_flush_lsn matches its expectations.
         */
        elog!(
            LOG,
            "%X/%08X has been already streamed, forwarding to %X/%08X",
            /* LSN_FORMAT_ARGS(start_lsn) */
            (start_lsn >> 32) as uint32,
            start_lsn as uint32,
            /* LSN_FORMAT_ARGS(slot->data.confirmed_flush) */
            ((*slot).data.confirmed_flush >> 32) as uint32,
            (*slot).data.confirmed_flush as uint32
        );

        start_lsn = (*slot).data.confirmed_flush;
    }

    ctx = StartupDecodingContext(
        output_plugin_options,
        start_lsn,
        InvalidTransactionId,
        false,
        fast_forward,
        false,
        false,
        xl_routine,
        prepare_write,
        do_write,
        update_progress,
    );

    /* call output plugin initialization callback */
    old_context = MemoryContextSwitchTo((*ctx).context);
    if (*ctx).callbacks.startup_cb.is_some() {
        startup_cb_wrapper(ctx, &raw mut (*ctx).options, false);
    }
    MemoryContextSwitchTo(old_context);

    /*
     * We allow decoding of prepared transactions when the two_phase is
     * enabled at the time of slot creation, or when the two_phase option is
     * given at the streaming start, provided the plugin supports all the
     * callbacks for two-phase.
     */
    /* (bool &= int: the int result of the & is 0 or 1) */
    (*ctx).twophase &= (*slot).data.two_phase || (*ctx).twophase_opt_given;

    /* Mark slot to allow two_phase decoding if not already marked */
    if (*ctx).twophase && !(*slot).data.two_phase {
        SpinLockAcquire(&raw mut (*slot).mutex);
        (*slot).data.two_phase = true;
        (*slot).data.two_phase_at = start_lsn;
        SpinLockRelease(&raw mut (*slot).mutex);
        ReplicationSlotMarkDirty();
        ReplicationSlotSave();
        SnapBuildSetTwoPhaseAt((*ctx).snapshot_builder, start_lsn);
    }

    (*(*ctx).reorder).output_rewrites = (*ctx).options.receive_rewrites;

    ereport!(
        LogicalDecodingLogLevel(),
        errmsg!(
            "starting logical decoding for slot \"%s\"",
            NameStr(&raw const (*slot).data.name)
        ),
        errdetail!(
            "Streaming transactions committing after %X/%08X, reading WAL from %X/%08X.",
            /* LSN_FORMAT_ARGS(slot->data.confirmed_flush) */
            ((*slot).data.confirmed_flush >> 32) as uint32,
            (*slot).data.confirmed_flush as uint32,
            /* LSN_FORMAT_ARGS(slot->data.restart_lsn) */
            ((*slot).data.restart_lsn >> 32) as uint32,
            (*slot).data.restart_lsn as uint32
        )
    );

    ctx
}

/*
 * Returns true if a consistent initial decoding snapshot has been built.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DecodingContextReady(ctx: *mut LogicalDecodingContext) -> bool {
    SnapBuildCurrentState((*ctx).snapshot_builder) == SNAPBUILD_CONSISTENT
}

/*
 * Read from the decoding slot, until it is ready to start extracting changes.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DecodingContextFindStartpoint(ctx: *mut LogicalDecodingContext) {
    pg_func!(DecodingContextFindStartpoint);

    let slot: *mut ReplicationSlot = (*ctx).slot;

    /* Initialize from where to start reading WAL. */
    XLogBeginRead((*ctx).reader, (*slot).data.restart_lsn);

    elog!(
        DEBUG1,
        "searching for logical decoding starting point, starting at %X/%08X",
        /* LSN_FORMAT_ARGS(slot->data.restart_lsn) */
        ((*slot).data.restart_lsn >> 32) as uint32,
        (*slot).data.restart_lsn as uint32
    );

    /* Wait for a consistent starting point */
    loop {
        let record: *mut XLogRecord;
        let mut err: *mut c_char = null_mut();

        /* the read_page callback waits for new WAL */
        record = XLogReadRecord((*ctx).reader, &raw mut err);
        if !err.is_null() {
            elog!(
                ERROR,
                "could not find logical decoding starting point: %s",
                err
            );
        }
        if record.is_null() {
            elog!(ERROR, "could not find logical decoding starting point");
        }

        LogicalDecodingProcessRecord(ctx, (*ctx).reader);

        /* only continue till we found a consistent spot */
        if DecodingContextReady(ctx) {
            break;
        }

        CHECK_FOR_INTERRUPTS();
    }

    SpinLockAcquire(&raw mut (*slot).mutex);
    (*slot).data.confirmed_flush = (*(*ctx).reader).EndRecPtr;
    if (*slot).data.two_phase {
        (*slot).data.two_phase_at = (*(*ctx).reader).EndRecPtr;
    }
    SpinLockRelease(&raw mut (*slot).mutex);
}

/*
 * Free a previously allocated decoding context, invoking the shutdown
 * callback if necessary.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn FreeDecodingContext(ctx: *mut LogicalDecodingContext) {
    if (*ctx).callbacks.shutdown_cb.is_some() {
        shutdown_cb_wrapper(ctx);
    }

    ReorderBufferFree((*ctx).reorder);
    FreeSnapshotBuilder((*ctx).snapshot_builder);
    XLogReaderFree((*ctx).reader);
    MemoryContextDelete((*ctx).context);
}

/*
 * Prepare a write using the context's output routine.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn OutputPluginPrepareWrite(
    ctx: *mut LogicalDecodingContext,
    last_write: bool,
) {
    pg_func!(OutputPluginPrepareWrite);

    if !(*ctx).accept_writes {
        elog!(
            ERROR,
            "writes are only accepted in commit, begin and change callbacks"
        );
    }

    (*ctx).prepare_write.unwrap_unchecked()(
        ctx,
        (*ctx).write_location,
        (*ctx).write_xid,
        last_write,
    );
    (*ctx).prepared_write = true;
}

/*
 * Perform a write using the context's output routine.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn OutputPluginWrite(ctx: *mut LogicalDecodingContext, last_write: bool) {
    pg_func!(OutputPluginWrite);

    if !(*ctx).prepared_write {
        elog!(
            ERROR,
            "OutputPluginPrepareWrite needs to be called before OutputPluginWrite"
        );
    }

    (*ctx).write.unwrap_unchecked()(ctx, (*ctx).write_location, (*ctx).write_xid, last_write);
    (*ctx).prepared_write = false;
}

/*
 * Update progress tracking (if supported).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn OutputPluginUpdateProgress(
    ctx: *mut LogicalDecodingContext,
    skipped_xact: bool,
) {
    if (*ctx).update_progress.is_none() {
        return;
    }

    (*ctx).update_progress.unwrap_unchecked()(
        ctx,
        (*ctx).write_location,
        (*ctx).write_xid,
        skipped_xact,
    );
}

/*
 * Load the output plugin, lookup its output plugin init function, and check
 * that it provides the required callbacks. The caller must have checked that
 * the current user has the necessary privileges to load the given plugin;
 * standard LOAD restrictions are not applied here.
 */
unsafe fn LoadOutputPlugin(callbacks: *mut OutputPluginCallbacks, plugin: *const c_char) {
    pg_func!(LoadOutputPlugin);

    let plugin_init: LogicalOutputPluginInit;

    /* (LogicalOutputPluginInit) load_external_function(...): void * to a
     * function pointer, as the C's cast converts it */
    plugin_init = transmute::<*mut c_void, LogicalOutputPluginInit>(load_external_function(
        plugin,
        c"_PG_output_plugin_init".as_ptr(),
        false,
        null_mut(),
    ));

    if plugin_init.is_none() {
        elog!(
            ERROR,
            "output plugins have to declare the _PG_output_plugin_init symbol"
        );
    }

    /* ask the output plugin to fill the callback struct */
    plugin_init.unwrap_unchecked()(callbacks);

    if (*callbacks).begin_cb.is_none() {
        elog!(ERROR, "output plugins have to register a begin callback");
    }
    if (*callbacks).change_cb.is_none() {
        elog!(ERROR, "output plugins have to register a change callback");
    }
    if (*callbacks).commit_cb.is_none() {
        elog!(ERROR, "output plugins have to register a commit callback");
    }
}

unsafe extern "C" fn output_plugin_error_callback(arg: *mut c_void) {
    let state: *mut LogicalErrorCallbackState = arg.cast::<LogicalErrorCallbackState>();

    /* not all callbacks have an associated LSN  */
    if XLogRecPtrIsValid((*state).report_location) {
        errcontext!(
            "slot \"%s\", output plugin \"%s\", in the %s callback, associated LSN %X/%08X",
            NameStr(&raw const (*(*(*state).ctx).slot).data.name),
            NameStr(&raw const (*(*(*state).ctx).slot).data.plugin),
            (*state).callback_name,
            /* LSN_FORMAT_ARGS(state->report_location) */
            ((*state).report_location >> 32) as uint32,
            (*state).report_location as uint32
        );
    } else {
        errcontext!(
            "slot \"%s\", output plugin \"%s\", in the %s callback",
            NameStr(&raw const (*(*(*state).ctx).slot).data.name),
            NameStr(&raw const (*(*(*state).ctx).slot).data.plugin),
            (*state).callback_name
        );
    }
}

unsafe fn startup_cb_wrapper(
    ctx: *mut LogicalDecodingContext,
    opt: *mut OutputPluginOptions,
    is_init: bool,
) {
    /* uninitialized in the C; every field is set below */
    let mut state: LogicalErrorCallbackState = zeroed();
    /* uninitialized in the C; every field is set below */
    let mut errcallback: ErrorContextCallback = zeroed();

    Assert!(!(*ctx).fast_forward);

    /* Push callback + info on the error context stack */
    state.ctx = ctx;
    state.callback_name = c"startup".as_ptr();
    state.report_location = InvalidXLogRecPtr as XLogRecPtr;
    errcallback.callback = Some(output_plugin_error_callback);
    errcallback.arg = (&raw mut state).cast::<c_void>();
    errcallback.previous = error_context_stack;
    error_context_stack = &raw mut errcallback;

    /* set output state */
    (*ctx).accept_writes = false;
    (*ctx).end_xact = false;

    /* do the actual work: call callback */
    (*ctx).callbacks.startup_cb.unwrap_unchecked()(ctx, opt, is_init);

    /* Pop the error context stack */
    error_context_stack = errcallback.previous;
}

unsafe fn shutdown_cb_wrapper(ctx: *mut LogicalDecodingContext) {
    /* uninitialized in the C; every field is set below */
    let mut state: LogicalErrorCallbackState = zeroed();
    /* uninitialized in the C; every field is set below */
    let mut errcallback: ErrorContextCallback = zeroed();

    Assert!(!(*ctx).fast_forward);

    /* Push callback + info on the error context stack */
    state.ctx = ctx;
    state.callback_name = c"shutdown".as_ptr();
    state.report_location = InvalidXLogRecPtr as XLogRecPtr;
    errcallback.callback = Some(output_plugin_error_callback);
    errcallback.arg = (&raw mut state).cast::<c_void>();
    errcallback.previous = error_context_stack;
    error_context_stack = &raw mut errcallback;

    /* set output state */
    (*ctx).accept_writes = false;
    (*ctx).end_xact = false;

    /* do the actual work: call callback */
    (*ctx).callbacks.shutdown_cb.unwrap_unchecked()(ctx);

    /* Pop the error context stack */
    error_context_stack = errcallback.previous;
}

/*
 * Callbacks for ReorderBuffer which add in some more information and then call
 * output_plugin.h plugins.
 */
unsafe extern "C" fn begin_cb_wrapper(cache: *mut ReorderBuffer, txn: *mut ReorderBufferTXN) {
    let ctx: *mut LogicalDecodingContext = (*cache).private_data.cast::<LogicalDecodingContext>();
    /* uninitialized in the C; every field is set below */
    let mut state: LogicalErrorCallbackState = zeroed();
    /* uninitialized in the C; every field is set below */
    let mut errcallback: ErrorContextCallback = zeroed();

    Assert!(!(*ctx).fast_forward);

    /* Push callback + info on the error context stack */
    state.ctx = ctx;
    state.callback_name = c"begin".as_ptr();
    state.report_location = (*txn).first_lsn;
    errcallback.callback = Some(output_plugin_error_callback);
    errcallback.arg = (&raw mut state).cast::<c_void>();
    errcallback.previous = error_context_stack;
    error_context_stack = &raw mut errcallback;

    /* set output state */
    (*ctx).accept_writes = true;
    (*ctx).write_xid = (*txn).xid;
    (*ctx).write_location = (*txn).first_lsn;
    (*ctx).end_xact = false;

    /* do the actual work: call callback */
    (*ctx).callbacks.begin_cb.unwrap_unchecked()(ctx, txn);

    /* Pop the error context stack */
    error_context_stack = errcallback.previous;
}

unsafe extern "C" fn commit_cb_wrapper(
    cache: *mut ReorderBuffer,
    txn: *mut ReorderBufferTXN,
    commit_lsn: XLogRecPtr,
) {
    let ctx: *mut LogicalDecodingContext = (*cache).private_data.cast::<LogicalDecodingContext>();
    /* uninitialized in the C; every field is set below */
    let mut state: LogicalErrorCallbackState = zeroed();
    /* uninitialized in the C; every field is set below */
    let mut errcallback: ErrorContextCallback = zeroed();

    Assert!(!(*ctx).fast_forward);

    /* Push callback + info on the error context stack */
    state.ctx = ctx;
    state.callback_name = c"commit".as_ptr();
    state.report_location = (*txn).final_lsn; /* beginning of commit record */
    errcallback.callback = Some(output_plugin_error_callback);
    errcallback.arg = (&raw mut state).cast::<c_void>();
    errcallback.previous = error_context_stack;
    error_context_stack = &raw mut errcallback;

    /* set output state */
    (*ctx).accept_writes = true;
    (*ctx).write_xid = (*txn).xid;
    (*ctx).write_location = (*txn).end_lsn; /* points to the end of the record */
    (*ctx).end_xact = true;

    /* do the actual work: call callback */
    (*ctx).callbacks.commit_cb.unwrap_unchecked()(ctx, txn, commit_lsn);

    /* Pop the error context stack */
    error_context_stack = errcallback.previous;
}

/*
 * The functionality of begin_prepare is quite similar to begin with the
 * exception that this will have gid (global transaction id) information which
 * can be used by plugin. Now, we thought about extending the existing begin
 * but that would break the replication protocol and additionally this looks
 * cleaner.
 */
unsafe extern "C" fn begin_prepare_cb_wrapper(
    cache: *mut ReorderBuffer,
    txn: *mut ReorderBufferTXN,
) {
    pg_func!(begin_prepare_cb_wrapper);

    let ctx: *mut LogicalDecodingContext = (*cache).private_data.cast::<LogicalDecodingContext>();
    /* uninitialized in the C; every field is set below */
    let mut state: LogicalErrorCallbackState = zeroed();
    /* uninitialized in the C; every field is set below */
    let mut errcallback: ErrorContextCallback = zeroed();

    Assert!(!(*ctx).fast_forward);

    /* We're only supposed to call this when two-phase commits are supported */
    Assert!((*ctx).twophase);

    /* Push callback + info on the error context stack */
    state.ctx = ctx;
    state.callback_name = c"begin_prepare".as_ptr();
    state.report_location = (*txn).first_lsn;
    errcallback.callback = Some(output_plugin_error_callback);
    errcallback.arg = (&raw mut state).cast::<c_void>();
    errcallback.previous = error_context_stack;
    error_context_stack = &raw mut errcallback;

    /* set output state */
    (*ctx).accept_writes = true;
    (*ctx).write_xid = (*txn).xid;
    (*ctx).write_location = (*txn).first_lsn;
    (*ctx).end_xact = false;

    /*
     * If the plugin supports two-phase commits then begin prepare callback is
     * mandatory
     */
    if (*ctx).callbacks.begin_prepare_cb.is_none() {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!(
                "logical replication at prepare time requires a %s callback",
                c"begin_prepare_cb".as_ptr()
            )
        );
    }

    /* do the actual work: call callback */
    (*ctx).callbacks.begin_prepare_cb.unwrap_unchecked()(ctx, txn);

    /* Pop the error context stack */
    error_context_stack = errcallback.previous;
}

unsafe extern "C" fn prepare_cb_wrapper(
    cache: *mut ReorderBuffer,
    txn: *mut ReorderBufferTXN,
    prepare_lsn: XLogRecPtr,
) {
    pg_func!(prepare_cb_wrapper);

    let ctx: *mut LogicalDecodingContext = (*cache).private_data.cast::<LogicalDecodingContext>();
    /* uninitialized in the C; every field is set below */
    let mut state: LogicalErrorCallbackState = zeroed();
    /* uninitialized in the C; every field is set below */
    let mut errcallback: ErrorContextCallback = zeroed();

    Assert!(!(*ctx).fast_forward);

    /* We're only supposed to call this when two-phase commits are supported */
    Assert!((*ctx).twophase);

    /* Push callback + info on the error context stack */
    state.ctx = ctx;
    state.callback_name = c"prepare".as_ptr();
    state.report_location = (*txn).final_lsn; /* beginning of prepare record */
    errcallback.callback = Some(output_plugin_error_callback);
    errcallback.arg = (&raw mut state).cast::<c_void>();
    errcallback.previous = error_context_stack;
    error_context_stack = &raw mut errcallback;

    /* set output state */
    (*ctx).accept_writes = true;
    (*ctx).write_xid = (*txn).xid;
    (*ctx).write_location = (*txn).end_lsn; /* points to the end of the record */
    (*ctx).end_xact = true;

    /*
     * If the plugin supports two-phase commits then prepare callback is
     * mandatory
     */
    if (*ctx).callbacks.prepare_cb.is_none() {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!(
                "logical replication at prepare time requires a %s callback",
                c"prepare_cb".as_ptr()
            )
        );
    }

    /* do the actual work: call callback */
    (*ctx).callbacks.prepare_cb.unwrap_unchecked()(ctx, txn, prepare_lsn);

    /* Pop the error context stack */
    error_context_stack = errcallback.previous;
}

unsafe extern "C" fn commit_prepared_cb_wrapper(
    cache: *mut ReorderBuffer,
    txn: *mut ReorderBufferTXN,
    commit_lsn: XLogRecPtr,
) {
    pg_func!(commit_prepared_cb_wrapper);

    let ctx: *mut LogicalDecodingContext = (*cache).private_data.cast::<LogicalDecodingContext>();
    /* uninitialized in the C; every field is set below */
    let mut state: LogicalErrorCallbackState = zeroed();
    /* uninitialized in the C; every field is set below */
    let mut errcallback: ErrorContextCallback = zeroed();

    Assert!(!(*ctx).fast_forward);

    /* We're only supposed to call this when two-phase commits are supported */
    Assert!((*ctx).twophase);

    /* Push callback + info on the error context stack */
    state.ctx = ctx;
    state.callback_name = c"commit_prepared".as_ptr();
    state.report_location = (*txn).final_lsn; /* beginning of commit record */
    errcallback.callback = Some(output_plugin_error_callback);
    errcallback.arg = (&raw mut state).cast::<c_void>();
    errcallback.previous = error_context_stack;
    error_context_stack = &raw mut errcallback;

    /* set output state */
    (*ctx).accept_writes = true;
    (*ctx).write_xid = (*txn).xid;
    (*ctx).write_location = (*txn).end_lsn; /* points to the end of the record */
    (*ctx).end_xact = true;

    /*
     * If the plugin support two-phase commits then commit prepared callback
     * is mandatory
     */
    if (*ctx).callbacks.commit_prepared_cb.is_none() {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!(
                "logical replication at prepare time requires a %s callback",
                c"commit_prepared_cb".as_ptr()
            )
        );
    }

    /* do the actual work: call callback */
    (*ctx).callbacks.commit_prepared_cb.unwrap_unchecked()(ctx, txn, commit_lsn);

    /* Pop the error context stack */
    error_context_stack = errcallback.previous;
}

unsafe extern "C" fn rollback_prepared_cb_wrapper(
    cache: *mut ReorderBuffer,
    txn: *mut ReorderBufferTXN,
    prepare_end_lsn: XLogRecPtr,
    prepare_time: TimestampTz,
) {
    pg_func!(rollback_prepared_cb_wrapper);

    let ctx: *mut LogicalDecodingContext = (*cache).private_data.cast::<LogicalDecodingContext>();
    /* uninitialized in the C; every field is set below */
    let mut state: LogicalErrorCallbackState = zeroed();
    /* uninitialized in the C; every field is set below */
    let mut errcallback: ErrorContextCallback = zeroed();

    Assert!(!(*ctx).fast_forward);

    /* We're only supposed to call this when two-phase commits are supported */
    Assert!((*ctx).twophase);

    /* Push callback + info on the error context stack */
    state.ctx = ctx;
    state.callback_name = c"rollback_prepared".as_ptr();
    state.report_location = (*txn).final_lsn; /* beginning of commit record */
    errcallback.callback = Some(output_plugin_error_callback);
    errcallback.arg = (&raw mut state).cast::<c_void>();
    errcallback.previous = error_context_stack;
    error_context_stack = &raw mut errcallback;

    /* set output state */
    (*ctx).accept_writes = true;
    (*ctx).write_xid = (*txn).xid;
    (*ctx).write_location = (*txn).end_lsn; /* points to the end of the record */
    (*ctx).end_xact = true;

    /*
     * If the plugin support two-phase commits then rollback prepared callback
     * is mandatory
     */
    if (*ctx).callbacks.rollback_prepared_cb.is_none() {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!(
                "logical replication at prepare time requires a %s callback",
                c"rollback_prepared_cb".as_ptr()
            )
        );
    }

    /* do the actual work: call callback */
    (*ctx).callbacks.rollback_prepared_cb.unwrap_unchecked()(
        ctx,
        txn,
        prepare_end_lsn,
        prepare_time,
    );

    /* Pop the error context stack */
    error_context_stack = errcallback.previous;
}

unsafe extern "C" fn change_cb_wrapper(
    cache: *mut ReorderBuffer,
    txn: *mut ReorderBufferTXN,
    relation: Relation,
    change: *mut ReorderBufferChange,
) {
    let ctx: *mut LogicalDecodingContext = (*cache).private_data.cast::<LogicalDecodingContext>();
    /* uninitialized in the C; every field is set below */
    let mut state: LogicalErrorCallbackState = zeroed();
    /* uninitialized in the C; every field is set below */
    let mut errcallback: ErrorContextCallback = zeroed();

    Assert!(!(*ctx).fast_forward);

    /* Push callback + info on the error context stack */
    state.ctx = ctx;
    state.callback_name = c"change".as_ptr();
    state.report_location = (*change).lsn;
    errcallback.callback = Some(output_plugin_error_callback);
    errcallback.arg = (&raw mut state).cast::<c_void>();
    errcallback.previous = error_context_stack;
    error_context_stack = &raw mut errcallback;

    /* set output state */
    (*ctx).accept_writes = true;
    (*ctx).write_xid = (*txn).xid;

    /*
     * Report this change's lsn so replies from clients can give an up-to-date
     * answer. This won't ever be enough (and shouldn't be!) to confirm
     * receipt of this transaction, but it might allow another transaction's
     * commit to be confirmed with one message.
     */
    (*ctx).write_location = (*change).lsn;

    (*ctx).end_xact = false;

    (*ctx).callbacks.change_cb.unwrap_unchecked()(ctx, txn, relation, change);

    /* Pop the error context stack */
    error_context_stack = errcallback.previous;
}

unsafe extern "C" fn truncate_cb_wrapper(
    cache: *mut ReorderBuffer,
    txn: *mut ReorderBufferTXN,
    nrelations: c_int,
    relations: *mut Relation,
    change: *mut ReorderBufferChange,
) {
    let ctx: *mut LogicalDecodingContext = (*cache).private_data.cast::<LogicalDecodingContext>();
    /* uninitialized in the C; every field is set below */
    let mut state: LogicalErrorCallbackState = zeroed();
    /* uninitialized in the C; every field is set below */
    let mut errcallback: ErrorContextCallback = zeroed();

    Assert!(!(*ctx).fast_forward);

    if (*ctx).callbacks.truncate_cb.is_none() {
        return;
    }

    /* Push callback + info on the error context stack */
    state.ctx = ctx;
    state.callback_name = c"truncate".as_ptr();
    state.report_location = (*change).lsn;
    errcallback.callback = Some(output_plugin_error_callback);
    errcallback.arg = (&raw mut state).cast::<c_void>();
    errcallback.previous = error_context_stack;
    error_context_stack = &raw mut errcallback;

    /* set output state */
    (*ctx).accept_writes = true;
    (*ctx).write_xid = (*txn).xid;

    /*
     * Report this change's lsn so replies from clients can give an up-to-date
     * answer. This won't ever be enough (and shouldn't be!) to confirm
     * receipt of this transaction, but it might allow another transaction's
     * commit to be confirmed with one message.
     */
    (*ctx).write_location = (*change).lsn;

    (*ctx).end_xact = false;

    (*ctx).callbacks.truncate_cb.unwrap_unchecked()(ctx, txn, nrelations, relations, change);

    /* Pop the error context stack */
    error_context_stack = errcallback.previous;
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn filter_prepare_cb_wrapper(
    ctx: *mut LogicalDecodingContext,
    xid: TransactionId,
    gid: *const c_char,
) -> bool {
    /* uninitialized in the C; every field is set below */
    let mut state: LogicalErrorCallbackState = zeroed();
    /* uninitialized in the C; every field is set below */
    let mut errcallback: ErrorContextCallback = zeroed();
    let ret: bool;

    Assert!(!(*ctx).fast_forward);

    /* Push callback + info on the error context stack */
    state.ctx = ctx;
    state.callback_name = c"filter_prepare".as_ptr();
    state.report_location = InvalidXLogRecPtr as XLogRecPtr;
    errcallback.callback = Some(output_plugin_error_callback);
    errcallback.arg = (&raw mut state).cast::<c_void>();
    errcallback.previous = error_context_stack;
    error_context_stack = &raw mut errcallback;

    /* set output state */
    (*ctx).accept_writes = false;
    (*ctx).end_xact = false;

    /* do the actual work: call callback */
    ret = (*ctx).callbacks.filter_prepare_cb.unwrap_unchecked()(ctx, xid, gid);

    /* Pop the error context stack */
    error_context_stack = errcallback.previous;

    ret
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn filter_by_origin_cb_wrapper(
    ctx: *mut LogicalDecodingContext,
    origin_id: ReplOriginId,
) -> bool {
    /* uninitialized in the C; every field is set below */
    let mut state: LogicalErrorCallbackState = zeroed();
    /* uninitialized in the C; every field is set below */
    let mut errcallback: ErrorContextCallback = zeroed();
    let ret: bool;

    Assert!(!(*ctx).fast_forward);

    /* Push callback + info on the error context stack */
    state.ctx = ctx;
    state.callback_name = c"filter_by_origin".as_ptr();
    state.report_location = InvalidXLogRecPtr as XLogRecPtr;
    errcallback.callback = Some(output_plugin_error_callback);
    errcallback.arg = (&raw mut state).cast::<c_void>();
    errcallback.previous = error_context_stack;
    error_context_stack = &raw mut errcallback;

    /* set output state */
    (*ctx).accept_writes = false;
    (*ctx).end_xact = false;

    /* do the actual work: call callback */
    ret = (*ctx).callbacks.filter_by_origin_cb.unwrap_unchecked()(ctx, origin_id);

    /* Pop the error context stack */
    error_context_stack = errcallback.previous;

    ret
}

unsafe extern "C" fn message_cb_wrapper(
    cache: *mut ReorderBuffer,
    txn: *mut ReorderBufferTXN,
    message_lsn: XLogRecPtr,
    transactional: bool,
    prefix: *const c_char,
    message_size: Size,
    message: *const c_char,
) {
    let ctx: *mut LogicalDecodingContext = (*cache).private_data.cast::<LogicalDecodingContext>();
    /* uninitialized in the C; every field is set below */
    let mut state: LogicalErrorCallbackState = zeroed();
    /* uninitialized in the C; every field is set below */
    let mut errcallback: ErrorContextCallback = zeroed();

    Assert!(!(*ctx).fast_forward);

    if (*ctx).callbacks.message_cb.is_none() {
        return;
    }

    /* Push callback + info on the error context stack */
    state.ctx = ctx;
    state.callback_name = c"message".as_ptr();
    state.report_location = message_lsn;
    errcallback.callback = Some(output_plugin_error_callback);
    errcallback.arg = (&raw mut state).cast::<c_void>();
    errcallback.previous = error_context_stack;
    error_context_stack = &raw mut errcallback;

    /* set output state */
    (*ctx).accept_writes = true;
    (*ctx).write_xid = if !txn.is_null() {
        (*txn).xid
    } else {
        InvalidTransactionId
    };
    (*ctx).write_location = message_lsn;
    (*ctx).end_xact = false;

    /* do the actual work: call callback */
    (*ctx).callbacks.message_cb.unwrap_unchecked()(
        ctx,
        txn,
        message_lsn,
        transactional,
        prefix,
        message_size,
        message,
    );

    /* Pop the error context stack */
    error_context_stack = errcallback.previous;
}

unsafe extern "C" fn stream_start_cb_wrapper(
    cache: *mut ReorderBuffer,
    txn: *mut ReorderBufferTXN,
    first_lsn: XLogRecPtr,
) {
    pg_func!(stream_start_cb_wrapper);

    let ctx: *mut LogicalDecodingContext = (*cache).private_data.cast::<LogicalDecodingContext>();
    /* uninitialized in the C; every field is set below */
    let mut state: LogicalErrorCallbackState = zeroed();
    /* uninitialized in the C; every field is set below */
    let mut errcallback: ErrorContextCallback = zeroed();

    Assert!(!(*ctx).fast_forward);

    /* We're only supposed to call this when streaming is supported. */
    Assert!((*ctx).streaming);

    /* Push callback + info on the error context stack */
    state.ctx = ctx;
    state.callback_name = c"stream_start".as_ptr();
    state.report_location = first_lsn;
    errcallback.callback = Some(output_plugin_error_callback);
    errcallback.arg = (&raw mut state).cast::<c_void>();
    errcallback.previous = error_context_stack;
    error_context_stack = &raw mut errcallback;

    /* set output state */
    (*ctx).accept_writes = true;
    (*ctx).write_xid = (*txn).xid;

    /*
     * Report this message's lsn so replies from clients can give an
     * up-to-date answer. This won't ever be enough (and shouldn't be!) to
     * confirm receipt of this transaction, but it might allow another
     * transaction's commit to be confirmed with one message.
     */
    (*ctx).write_location = first_lsn;

    (*ctx).end_xact = false;

    /* in streaming mode, stream_start_cb is required */
    if (*ctx).callbacks.stream_start_cb.is_none() {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!(
                "logical streaming requires a %s callback",
                c"stream_start_cb".as_ptr()
            )
        );
    }

    (*ctx).callbacks.stream_start_cb.unwrap_unchecked()(ctx, txn);

    /* Pop the error context stack */
    error_context_stack = errcallback.previous;
}

unsafe extern "C" fn stream_stop_cb_wrapper(
    cache: *mut ReorderBuffer,
    txn: *mut ReorderBufferTXN,
    last_lsn: XLogRecPtr,
) {
    pg_func!(stream_stop_cb_wrapper);

    let ctx: *mut LogicalDecodingContext = (*cache).private_data.cast::<LogicalDecodingContext>();
    /* uninitialized in the C; every field is set below */
    let mut state: LogicalErrorCallbackState = zeroed();
    /* uninitialized in the C; every field is set below */
    let mut errcallback: ErrorContextCallback = zeroed();

    Assert!(!(*ctx).fast_forward);

    /* We're only supposed to call this when streaming is supported. */
    Assert!((*ctx).streaming);

    /* Push callback + info on the error context stack */
    state.ctx = ctx;
    state.callback_name = c"stream_stop".as_ptr();
    state.report_location = last_lsn;
    errcallback.callback = Some(output_plugin_error_callback);
    errcallback.arg = (&raw mut state).cast::<c_void>();
    errcallback.previous = error_context_stack;
    error_context_stack = &raw mut errcallback;

    /* set output state */
    (*ctx).accept_writes = true;
    (*ctx).write_xid = (*txn).xid;

    /*
     * Report this message's lsn so replies from clients can give an
     * up-to-date answer. This won't ever be enough (and shouldn't be!) to
     * confirm receipt of this transaction, but it might allow another
     * transaction's commit to be confirmed with one message.
     */
    (*ctx).write_location = last_lsn;

    (*ctx).end_xact = false;

    /* in streaming mode, stream_stop_cb is required */
    if (*ctx).callbacks.stream_stop_cb.is_none() {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!(
                "logical streaming requires a %s callback",
                c"stream_stop_cb".as_ptr()
            )
        );
    }

    (*ctx).callbacks.stream_stop_cb.unwrap_unchecked()(ctx, txn);

    /* Pop the error context stack */
    error_context_stack = errcallback.previous;
}

unsafe extern "C" fn stream_abort_cb_wrapper(
    cache: *mut ReorderBuffer,
    txn: *mut ReorderBufferTXN,
    abort_lsn: XLogRecPtr,
) {
    pg_func!(stream_abort_cb_wrapper);

    let ctx: *mut LogicalDecodingContext = (*cache).private_data.cast::<LogicalDecodingContext>();
    /* uninitialized in the C; every field is set below */
    let mut state: LogicalErrorCallbackState = zeroed();
    /* uninitialized in the C; every field is set below */
    let mut errcallback: ErrorContextCallback = zeroed();

    Assert!(!(*ctx).fast_forward);

    /* We're only supposed to call this when streaming is supported. */
    Assert!((*ctx).streaming);

    /* Push callback + info on the error context stack */
    state.ctx = ctx;
    state.callback_name = c"stream_abort".as_ptr();
    state.report_location = abort_lsn;
    errcallback.callback = Some(output_plugin_error_callback);
    errcallback.arg = (&raw mut state).cast::<c_void>();
    errcallback.previous = error_context_stack;
    error_context_stack = &raw mut errcallback;

    /* set output state */
    (*ctx).accept_writes = true;
    (*ctx).write_xid = (*txn).xid;
    (*ctx).write_location = abort_lsn;
    (*ctx).end_xact = true;

    /* in streaming mode, stream_abort_cb is required */
    if (*ctx).callbacks.stream_abort_cb.is_none() {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!(
                "logical streaming requires a %s callback",
                c"stream_abort_cb".as_ptr()
            )
        );
    }

    (*ctx).callbacks.stream_abort_cb.unwrap_unchecked()(ctx, txn, abort_lsn);

    /* Pop the error context stack */
    error_context_stack = errcallback.previous;
}

unsafe extern "C" fn stream_prepare_cb_wrapper(
    cache: *mut ReorderBuffer,
    txn: *mut ReorderBufferTXN,
    prepare_lsn: XLogRecPtr,
) {
    pg_func!(stream_prepare_cb_wrapper);

    let ctx: *mut LogicalDecodingContext = (*cache).private_data.cast::<LogicalDecodingContext>();
    /* uninitialized in the C; every field is set below */
    let mut state: LogicalErrorCallbackState = zeroed();
    /* uninitialized in the C; every field is set below */
    let mut errcallback: ErrorContextCallback = zeroed();

    Assert!(!(*ctx).fast_forward);

    /*
     * We're only supposed to call this when streaming and two-phase commits
     * are supported.
     */
    Assert!((*ctx).streaming);
    Assert!((*ctx).twophase);

    /* Push callback + info on the error context stack */
    state.ctx = ctx;
    state.callback_name = c"stream_prepare".as_ptr();
    state.report_location = (*txn).final_lsn;
    errcallback.callback = Some(output_plugin_error_callback);
    errcallback.arg = (&raw mut state).cast::<c_void>();
    errcallback.previous = error_context_stack;
    error_context_stack = &raw mut errcallback;

    /* set output state */
    (*ctx).accept_writes = true;
    (*ctx).write_xid = (*txn).xid;
    (*ctx).write_location = (*txn).end_lsn;
    (*ctx).end_xact = true;

    /* in streaming mode with two-phase commits, stream_prepare_cb is required */
    if (*ctx).callbacks.stream_prepare_cb.is_none() {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!(
                "logical streaming at prepare time requires a %s callback",
                c"stream_prepare_cb".as_ptr()
            )
        );
    }

    (*ctx).callbacks.stream_prepare_cb.unwrap_unchecked()(ctx, txn, prepare_lsn);

    /* Pop the error context stack */
    error_context_stack = errcallback.previous;
}

unsafe extern "C" fn stream_commit_cb_wrapper(
    cache: *mut ReorderBuffer,
    txn: *mut ReorderBufferTXN,
    commit_lsn: XLogRecPtr,
) {
    pg_func!(stream_commit_cb_wrapper);

    let ctx: *mut LogicalDecodingContext = (*cache).private_data.cast::<LogicalDecodingContext>();
    /* uninitialized in the C; every field is set below */
    let mut state: LogicalErrorCallbackState = zeroed();
    /* uninitialized in the C; every field is set below */
    let mut errcallback: ErrorContextCallback = zeroed();

    Assert!(!(*ctx).fast_forward);

    /* We're only supposed to call this when streaming is supported. */
    Assert!((*ctx).streaming);

    /* Push callback + info on the error context stack */
    state.ctx = ctx;
    state.callback_name = c"stream_commit".as_ptr();
    state.report_location = (*txn).final_lsn;
    errcallback.callback = Some(output_plugin_error_callback);
    errcallback.arg = (&raw mut state).cast::<c_void>();
    errcallback.previous = error_context_stack;
    error_context_stack = &raw mut errcallback;

    /* set output state */
    (*ctx).accept_writes = true;
    (*ctx).write_xid = (*txn).xid;
    (*ctx).write_location = (*txn).end_lsn;
    (*ctx).end_xact = true;

    /* in streaming mode, stream_commit_cb is required */
    if (*ctx).callbacks.stream_commit_cb.is_none() {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!(
                "logical streaming requires a %s callback",
                c"stream_commit_cb".as_ptr()
            )
        );
    }

    (*ctx).callbacks.stream_commit_cb.unwrap_unchecked()(ctx, txn, commit_lsn);

    /* Pop the error context stack */
    error_context_stack = errcallback.previous;
}

unsafe extern "C" fn stream_change_cb_wrapper(
    cache: *mut ReorderBuffer,
    txn: *mut ReorderBufferTXN,
    relation: Relation,
    change: *mut ReorderBufferChange,
) {
    pg_func!(stream_change_cb_wrapper);

    let ctx: *mut LogicalDecodingContext = (*cache).private_data.cast::<LogicalDecodingContext>();
    /* uninitialized in the C; every field is set below */
    let mut state: LogicalErrorCallbackState = zeroed();
    /* uninitialized in the C; every field is set below */
    let mut errcallback: ErrorContextCallback = zeroed();

    Assert!(!(*ctx).fast_forward);

    /* We're only supposed to call this when streaming is supported. */
    Assert!((*ctx).streaming);

    /* Push callback + info on the error context stack */
    state.ctx = ctx;
    state.callback_name = c"stream_change".as_ptr();
    state.report_location = (*change).lsn;
    errcallback.callback = Some(output_plugin_error_callback);
    errcallback.arg = (&raw mut state).cast::<c_void>();
    errcallback.previous = error_context_stack;
    error_context_stack = &raw mut errcallback;

    /* set output state */
    (*ctx).accept_writes = true;
    (*ctx).write_xid = (*txn).xid;

    /*
     * Report this change's lsn so replies from clients can give an up-to-date
     * answer. This won't ever be enough (and shouldn't be!) to confirm
     * receipt of this transaction, but it might allow another transaction's
     * commit to be confirmed with one message.
     */
    (*ctx).write_location = (*change).lsn;

    (*ctx).end_xact = false;

    /* in streaming mode, stream_change_cb is required */
    if (*ctx).callbacks.stream_change_cb.is_none() {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!(
                "logical streaming requires a %s callback",
                c"stream_change_cb".as_ptr()
            )
        );
    }

    (*ctx).callbacks.stream_change_cb.unwrap_unchecked()(ctx, txn, relation, change);

    /* Pop the error context stack */
    error_context_stack = errcallback.previous;
}

unsafe extern "C" fn stream_message_cb_wrapper(
    cache: *mut ReorderBuffer,
    txn: *mut ReorderBufferTXN,
    message_lsn: XLogRecPtr,
    transactional: bool,
    prefix: *const c_char,
    message_size: Size,
    message: *const c_char,
) {
    let ctx: *mut LogicalDecodingContext = (*cache).private_data.cast::<LogicalDecodingContext>();
    /* uninitialized in the C; every field is set below */
    let mut state: LogicalErrorCallbackState = zeroed();
    /* uninitialized in the C; every field is set below */
    let mut errcallback: ErrorContextCallback = zeroed();

    Assert!(!(*ctx).fast_forward);

    /* We're only supposed to call this when streaming is supported. */
    Assert!((*ctx).streaming);

    /* this callback is optional */
    if (*ctx).callbacks.stream_message_cb.is_none() {
        return;
    }

    /* Push callback + info on the error context stack */
    state.ctx = ctx;
    state.callback_name = c"stream_message".as_ptr();
    state.report_location = message_lsn;
    errcallback.callback = Some(output_plugin_error_callback);
    errcallback.arg = (&raw mut state).cast::<c_void>();
    errcallback.previous = error_context_stack;
    error_context_stack = &raw mut errcallback;

    /* set output state */
    (*ctx).accept_writes = true;
    (*ctx).write_xid = if !txn.is_null() {
        (*txn).xid
    } else {
        InvalidTransactionId
    };
    (*ctx).write_location = message_lsn;
    (*ctx).end_xact = false;

    /* do the actual work: call callback */
    (*ctx).callbacks.stream_message_cb.unwrap_unchecked()(
        ctx,
        txn,
        message_lsn,
        transactional,
        prefix,
        message_size,
        message,
    );

    /* Pop the error context stack */
    error_context_stack = errcallback.previous;
}

unsafe extern "C" fn stream_truncate_cb_wrapper(
    cache: *mut ReorderBuffer,
    txn: *mut ReorderBufferTXN,
    nrelations: c_int,
    relations: *mut Relation,
    change: *mut ReorderBufferChange,
) {
    let ctx: *mut LogicalDecodingContext = (*cache).private_data.cast::<LogicalDecodingContext>();
    /* uninitialized in the C; every field is set below */
    let mut state: LogicalErrorCallbackState = zeroed();
    /* uninitialized in the C; every field is set below */
    let mut errcallback: ErrorContextCallback = zeroed();

    Assert!(!(*ctx).fast_forward);

    /* We're only supposed to call this when streaming is supported. */
    Assert!((*ctx).streaming);

    /* this callback is optional */
    if (*ctx).callbacks.stream_truncate_cb.is_none() {
        return;
    }

    /* Push callback + info on the error context stack */
    state.ctx = ctx;
    state.callback_name = c"stream_truncate".as_ptr();
    state.report_location = (*change).lsn;
    errcallback.callback = Some(output_plugin_error_callback);
    errcallback.arg = (&raw mut state).cast::<c_void>();
    errcallback.previous = error_context_stack;
    error_context_stack = &raw mut errcallback;

    /* set output state */
    (*ctx).accept_writes = true;
    (*ctx).write_xid = (*txn).xid;

    /*
     * Report this change's lsn so replies from clients can give an up-to-date
     * answer. This won't ever be enough (and shouldn't be!) to confirm
     * receipt of this transaction, but it might allow another transaction's
     * commit to be confirmed with one message.
     */
    (*ctx).write_location = (*change).lsn;

    (*ctx).end_xact = false;

    (*ctx).callbacks.stream_truncate_cb.unwrap_unchecked()(ctx, txn, nrelations, relations, change);

    /* Pop the error context stack */
    error_context_stack = errcallback.previous;
}

unsafe extern "C" fn update_progress_txn_cb_wrapper(
    cache: *mut ReorderBuffer,
    txn: *mut ReorderBufferTXN,
    lsn: XLogRecPtr,
) {
    let ctx: *mut LogicalDecodingContext = (*cache).private_data.cast::<LogicalDecodingContext>();
    /* uninitialized in the C; every field is set below */
    let mut state: LogicalErrorCallbackState = zeroed();
    /* uninitialized in the C; every field is set below */
    let mut errcallback: ErrorContextCallback = zeroed();

    Assert!(!(*ctx).fast_forward);

    /* Push callback + info on the error context stack */
    state.ctx = ctx;
    state.callback_name = c"update_progress_txn".as_ptr();
    state.report_location = lsn;
    errcallback.callback = Some(output_plugin_error_callback);
    errcallback.arg = (&raw mut state).cast::<c_void>();
    errcallback.previous = error_context_stack;
    error_context_stack = &raw mut errcallback;

    /* set output state */
    (*ctx).accept_writes = false;
    (*ctx).write_xid = (*txn).xid;

    /*
     * Report this change's lsn so replies from clients can give an up-to-date
     * answer. This won't ever be enough (and shouldn't be!) to confirm
     * receipt of this transaction, but it might allow another transaction's
     * commit to be confirmed with one message.
     */
    (*ctx).write_location = lsn;

    (*ctx).end_xact = false;

    OutputPluginUpdateProgress(ctx, false);

    /* Pop the error context stack */
    error_context_stack = errcallback.previous;
}

/*
 * Set the required catalog xmin horizon for historic snapshots in the current
 * replication slot.
 *
 * Note that in the most cases, we won't be able to immediately use the xmin
 * to increase the xmin horizon: we need to wait till the client has confirmed
 * receiving current_lsn with LogicalConfirmReceivedLocation().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn LogicalIncreaseXminForSlot(current_lsn: XLogRecPtr, xmin: TransactionId) {
    pg_func!(LogicalIncreaseXminForSlot);

    let mut updated_xmin: bool = false;
    let slot: *mut ReplicationSlot;
    let mut got_new_xmin: bool = false;

    slot = MyReplicationSlot;

    Assert!(!slot.is_null());

    SpinLockAcquire(&raw mut (*slot).mutex);

    /*
     * don't overwrite if we already have a newer xmin. This can happen if we
     * restart decoding in a slot.
     */
    if TransactionIdPrecedesOrEquals(xmin, (*slot).data.catalog_xmin) {
    }
    /*
     * If the client has already confirmed up to this lsn, we directly can
     * mark this as accepted. This can happen if we restart decoding in a
     * slot.
     */
    else if current_lsn <= (*slot).data.confirmed_flush {
        (*slot).candidate_catalog_xmin = xmin;
        (*slot).candidate_xmin_lsn = current_lsn;

        /* our candidate can directly be used */
        updated_xmin = true;
    }
    /*
     * Only increase if the previous values have been applied, otherwise we
     * might never end up updating if the receiver acks too slowly.
     */
    else if !XLogRecPtrIsValid((*slot).candidate_xmin_lsn) {
        (*slot).candidate_catalog_xmin = xmin;
        (*slot).candidate_xmin_lsn = current_lsn;

        /*
         * Log new xmin at an appropriate log level after releasing the
         * spinlock.
         */
        got_new_xmin = true;
    }
    SpinLockRelease(&raw mut (*slot).mutex);

    if got_new_xmin {
        elog!(
            DEBUG1,
            "got new catalog xmin %u at %X/%08X",
            xmin,
            /* LSN_FORMAT_ARGS(current_lsn) */
            (current_lsn >> 32) as uint32,
            current_lsn as uint32
        );
    }

    /* candidate already valid with the current flush position, apply */
    if updated_xmin {
        LogicalConfirmReceivedLocation((*slot).data.confirmed_flush);
    }
}

/*
 * Mark the minimal LSN (restart_lsn) we need to read to replay all
 * transactions that have not yet committed at current_lsn.
 *
 * Just like LogicalIncreaseXminForSlot this only takes effect when the
 * client has confirmed to have received current_lsn.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn LogicalIncreaseRestartDecodingForSlot(
    current_lsn: XLogRecPtr,
    restart_lsn: XLogRecPtr,
) {
    pg_func!(LogicalIncreaseRestartDecodingForSlot);

    let mut updated_lsn: bool = false;
    let slot: *mut ReplicationSlot;

    slot = MyReplicationSlot;

    Assert!(!slot.is_null());
    Assert!(XLogRecPtrIsValid(restart_lsn));
    Assert!(XLogRecPtrIsValid(current_lsn));

    SpinLockAcquire(&raw mut (*slot).mutex);

    /* don't overwrite if have a newer restart lsn */
    if restart_lsn <= (*slot).data.restart_lsn {
        SpinLockRelease(&raw mut (*slot).mutex);
    }
    /*
     * We might have already flushed far enough to directly accept this lsn,
     * in this case there is no need to check for existing candidate LSNs
     */
    else if current_lsn <= (*slot).data.confirmed_flush {
        (*slot).candidate_restart_valid = current_lsn;
        (*slot).candidate_restart_lsn = restart_lsn;
        SpinLockRelease(&raw mut (*slot).mutex);

        /* our candidate can directly be used */
        updated_lsn = true;
    }
    /*
     * Only increase if the previous values have been applied, otherwise we
     * might never end up updating if the receiver acks too slowly. A missed
     * value here will just cause some extra effort after reconnecting.
     */
    else if !XLogRecPtrIsValid((*slot).candidate_restart_valid) {
        (*slot).candidate_restart_valid = current_lsn;
        (*slot).candidate_restart_lsn = restart_lsn;
        SpinLockRelease(&raw mut (*slot).mutex);

        elog!(
            DEBUG1,
            "got new restart lsn %X/%08X at %X/%08X",
            /* LSN_FORMAT_ARGS(restart_lsn) */
            (restart_lsn >> 32) as uint32,
            restart_lsn as uint32,
            /* LSN_FORMAT_ARGS(current_lsn) */
            (current_lsn >> 32) as uint32,
            current_lsn as uint32
        );
    } else {
        let candidate_restart_lsn: XLogRecPtr;
        let candidate_restart_valid: XLogRecPtr;
        let confirmed_flush: XLogRecPtr;

        candidate_restart_lsn = (*slot).candidate_restart_lsn;
        candidate_restart_valid = (*slot).candidate_restart_valid;
        confirmed_flush = (*slot).data.confirmed_flush;
        SpinLockRelease(&raw mut (*slot).mutex);

        elog!(
            DEBUG1,
            "failed to increase restart lsn: proposed %X/%08X, after %X/%08X, current candidate %X/%08X, current after %X/%08X, flushed up to %X/%08X",
            /* LSN_FORMAT_ARGS(restart_lsn) */
            (restart_lsn >> 32) as uint32,
            restart_lsn as uint32,
            /* LSN_FORMAT_ARGS(current_lsn) */
            (current_lsn >> 32) as uint32,
            current_lsn as uint32,
            /* LSN_FORMAT_ARGS(candidate_restart_lsn) */
            (candidate_restart_lsn >> 32) as uint32,
            candidate_restart_lsn as uint32,
            /* LSN_FORMAT_ARGS(candidate_restart_valid) */
            (candidate_restart_valid >> 32) as uint32,
            candidate_restart_valid as uint32,
            /* LSN_FORMAT_ARGS(confirmed_flush) */
            (confirmed_flush >> 32) as uint32,
            confirmed_flush as uint32
        );
    }

    /* candidates are already valid with the current flush position, apply */
    if updated_lsn {
        LogicalConfirmReceivedLocation((*slot).data.confirmed_flush);
    }
}

/*
 * Handle a consumer's confirmation having received all changes up to lsn.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn LogicalConfirmReceivedLocation(lsn: XLogRecPtr) {
    pg_func!(LogicalConfirmReceivedLocation);

    Assert!(XLogRecPtrIsValid(lsn));

    /* Do an unlocked check for candidate_lsn first. */
    if XLogRecPtrIsValid((*MyReplicationSlot).candidate_xmin_lsn)
        || XLogRecPtrIsValid((*MyReplicationSlot).candidate_restart_valid)
    {
        let mut updated_xmin: bool = false;
        let mut updated_restart: bool = false;
        /* pg_attribute_unused(): read only under USE_INJECTION_POINTS */
        #[allow(unused_variables)]
        let restart_lsn: XLogRecPtr;

        SpinLockAcquire(&raw mut (*MyReplicationSlot).mutex);

        /* remember the old restart lsn */
        #[allow(unused_assignments)]
        {
            restart_lsn = (*MyReplicationSlot).data.restart_lsn;
        }

        /*
         * Prevent moving the confirmed_flush backwards, as this could lead to
         * data duplication issues caused by replicating already replicated
         * changes.
         *
         * This can happen when a client acknowledges an LSN it doesn't have
         * to do anything for, and thus didn't store persistently. After a
         * restart, the client can send the prior LSN that it stored
         * persistently as an acknowledgement, but we need to ignore such an
         * LSN. See similar case handling in CreateDecodingContext.
         */
        if lsn > (*MyReplicationSlot).data.confirmed_flush {
            (*MyReplicationSlot).data.confirmed_flush = lsn;
        }

        /* if we're past the location required for bumping xmin, do so */
        if XLogRecPtrIsValid((*MyReplicationSlot).candidate_xmin_lsn)
            && (*MyReplicationSlot).candidate_xmin_lsn <= lsn
        {
            /*
             * We have to write the changed xmin to disk *before* we change
             * the in-memory value, otherwise after a crash we wouldn't know
             * that some catalog tuples might have been removed already.
             *
             * Ensure that by first writing to ->xmin and only update
             * ->effective_xmin once the new state is synced to disk. After a
             * crash ->effective_xmin is set to ->xmin.
             */
            if TransactionIdIsValid((*MyReplicationSlot).candidate_catalog_xmin)
                && (*MyReplicationSlot).data.catalog_xmin
                    != (*MyReplicationSlot).candidate_catalog_xmin
            {
                (*MyReplicationSlot).data.catalog_xmin =
                    (*MyReplicationSlot).candidate_catalog_xmin;
                (*MyReplicationSlot).candidate_catalog_xmin = InvalidTransactionId;
                (*MyReplicationSlot).candidate_xmin_lsn = InvalidXLogRecPtr as XLogRecPtr;
                updated_xmin = true;
            }
        }

        if XLogRecPtrIsValid((*MyReplicationSlot).candidate_restart_valid)
            && (*MyReplicationSlot).candidate_restart_valid <= lsn
        {
            Assert!(XLogRecPtrIsValid(
                (*MyReplicationSlot).candidate_restart_lsn
            ));

            (*MyReplicationSlot).data.restart_lsn = (*MyReplicationSlot).candidate_restart_lsn;
            (*MyReplicationSlot).candidate_restart_lsn = InvalidXLogRecPtr as XLogRecPtr;
            (*MyReplicationSlot).candidate_restart_valid = InvalidXLogRecPtr as XLogRecPtr;
            updated_restart = true;
        }

        SpinLockRelease(&raw mut (*MyReplicationSlot).mutex);

        /* first write new xmin to disk, so we know what's up after a crash */
        if updated_xmin || updated_restart {
            #[cfg(USE_INJECTION_POINTS)]
            {
                /* uninitialized in the C; XLByteToSeg() sets both */
                let mut seg1: XLogSegNo = 0;
                /* uninitialized in the C; XLByteToSeg() sets both */
                let mut seg2: XLogSegNo = 0;

                XLByteToSeg(restart_lsn, &raw mut seg1, wal_segment_size);
                XLByteToSeg(
                    (*MyReplicationSlot).data.restart_lsn,
                    &raw mut seg2,
                    wal_segment_size,
                );

                /* trigger injection point, but only if segment changes */
                if seg1 != seg2 {
                    INJECTION_POINT(
                        c"logical-replication-slot-advance-segment".as_ptr(),
                        null_mut(),
                    );
                }
            }

            ReplicationSlotMarkDirty();
            ReplicationSlotSave();
            /* (the bools are promoted to int for %u) */
            elog!(
                DEBUG1,
                "updated xmin: %u restart: %u",
                updated_xmin as c_uint,
                updated_restart as c_uint
            );
        }

        /*
         * Now the new xmin is safely on disk, we can let the global value
         * advance. We do not take ProcArrayLock or similar since we only
         * advance xmin here and there's not much harm done by a concurrent
         * computation missing that.
         */
        if updated_xmin {
            SpinLockAcquire(&raw mut (*MyReplicationSlot).mutex);
            (*MyReplicationSlot).effective_catalog_xmin = (*MyReplicationSlot).data.catalog_xmin;
            SpinLockRelease(&raw mut (*MyReplicationSlot).mutex);

            ReplicationSlotsComputeRequiredXmin(false);
        }

        /*
         * Now that the new restart_lsn is safely on disk, recompute the
         * global WAL retention requirement.
         */
        if updated_restart {
            ReplicationSlotsComputeRequiredLSN();
        }
    } else {
        SpinLockAcquire(&raw mut (*MyReplicationSlot).mutex);

        /*
         * Prevent moving the confirmed_flush backwards. See comments above
         * for the details.
         */
        if lsn > (*MyReplicationSlot).data.confirmed_flush {
            (*MyReplicationSlot).data.confirmed_flush = lsn;
        }

        SpinLockRelease(&raw mut (*MyReplicationSlot).mutex);
    }
}

/*
 * Clear logical streaming state during (sub)transaction abort.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ResetLogicalStreamingState() {
    CheckXidAlive = InvalidTransactionId;
    bsysscan = false;
}

/*
 * Report stats for a slot.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn UpdateDecodingStats(ctx: *mut LogicalDecodingContext) {
    pg_func!(UpdateDecodingStats);

    let rb: *mut ReorderBuffer = (*ctx).reorder;
    /* uninitialized in the C; zeroed: only the fields set below are read */
    let mut repSlotStat: PgStat_StatReplSlotEntry = zeroed();

    /* Nothing to do if we don't have any replication stats to be sent. */
    if (*rb).spillBytes <= 0
        && (*rb).streamBytes <= 0
        && (*rb).totalBytes <= 0
        && (*rb).memExceededCount <= 0
    {
        return;
    }

    elog!(
        DEBUG2,
        "UpdateDecodingStats: updating stats %p %lld %lld %lld %lld %lld %lld %lld %lld %lld",
        rb.cast::<c_void>(),
        (*rb).spillTxns,
        (*rb).spillCount,
        (*rb).spillBytes,
        (*rb).streamTxns,
        (*rb).streamCount,
        (*rb).streamBytes,
        (*rb).memExceededCount,
        (*rb).totalTxns,
        (*rb).totalBytes
    );

    repSlotStat.spill_txns = (*rb).spillTxns;
    repSlotStat.spill_count = (*rb).spillCount;
    repSlotStat.spill_bytes = (*rb).spillBytes;
    repSlotStat.stream_txns = (*rb).streamTxns;
    repSlotStat.stream_count = (*rb).streamCount;
    repSlotStat.stream_bytes = (*rb).streamBytes;
    repSlotStat.mem_exceeded_count = (*rb).memExceededCount;
    repSlotStat.total_txns = (*rb).totalTxns;
    repSlotStat.total_bytes = (*rb).totalBytes;

    pgstat_report_replslot((*ctx).slot, &raw const repSlotStat);

    (*rb).spillTxns = 0;
    (*rb).spillCount = 0;
    (*rb).spillBytes = 0;
    (*rb).streamTxns = 0;
    (*rb).streamCount = 0;
    (*rb).streamBytes = 0;
    (*rb).memExceededCount = 0;
    (*rb).totalTxns = 0;
    (*rb).totalBytes = 0;
}

/*
 * Read up to the end of WAL starting from the decoding slot's restart_lsn
 * to end_of_wal in order to check if any meaningful/decodable WAL records
 * are encountered. scan_cutoff_lsn is the LSN, where we can terminate the
 * WAL scan early if we find a decodable WAL record after this LSN.
 *
 * Returns the last LSN decodable WAL record's LSN if found, otherwise
 * returns InvalidXLogRecPtr.
 */
/*
 * XL_ROUTINE! names every field of XLogReaderRoutine here, as the C does, so
 * its zeroed rest is empty.  The loop's condition reads
 * ctx->reader->EndRecPtr, which XLogReadRecord() advances through the
 * pointer: clippy cannot see that.
 */
#[unsafe(no_mangle)]
#[allow(clippy::needless_update, clippy::while_immutable_condition)]
pub unsafe extern "C" fn LogicalReplicationSlotCheckPendingWal(
    end_of_wal: XLogRecPtr,
    scan_cutoff_lsn: XLogRecPtr,
) -> XLogRecPtr {
    pg_func!(LogicalReplicationSlotCheckPendingWal);

    /* written in the PG_TRY body: initialized (RULES.md section 7) */
    let mut last_pending_wal: XLogRecPtr = InvalidXLogRecPtr as XLogRecPtr;

    Assert!(!MyReplicationSlot.is_null());
    Assert!(end_of_wal >= scan_cutoff_lsn);

    let mut pg_try = PG_TRY(|| {
        let ctx: *mut LogicalDecodingContext;

        /*
         * Create our decoding context in fast_forward mode, passing start_lsn
         * as InvalidXLogRecPtr, so that we start processing from the slot's
         * confirmed_flush.
         */
        ctx = CreateDecodingContext(
            InvalidXLogRecPtr as XLogRecPtr,
            NIL,
            true, /* fast_forward */
            XL_ROUTINE!(
                page_read: Some(read_local_xlog_page),
                segment_open: Some(wal_segment_open),
                segment_close: Some(wal_segment_close),
            ),
            None,
            None,
            None,
        );

        /*
         * Start reading at the slot's restart_lsn, which we know points to a
         * valid record.
         */
        XLogBeginRead((*ctx).reader, (*MyReplicationSlot).data.restart_lsn);

        /* Invalidate non-timetravel entries */
        InvalidateSystemCaches();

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

            if !record.is_null() {
                LogicalDecodingProcessRecord(ctx, (*ctx).reader);
            }

            if (*ctx).processing_required {
                last_pending_wal = (*(*ctx).reader).ReadRecPtr;

                /*
                 * If we find a decodable WAL after the scan_cutoff_lsn point,
                 * we can terminate the scan early.
                 */
                if last_pending_wal >= scan_cutoff_lsn {
                    break;
                }

                /* Reset the flag and continue checking */
                (*ctx).processing_required = false;
            }

            CHECK_FOR_INTERRUPTS();
        }

        /* Clean up */
        FreeDecodingContext(ctx);
        InvalidateSystemCaches();
    });
    if PG_CATCH(&mut pg_try) {
        /* clear all timetravel entries */
        InvalidateSystemCaches();

        PG_RE_THROW();
    }
    PG_END_TRY(pg_try);

    last_pending_wal
}

/*
 * Helper function for advancing our logical replication slot forward.
 *
 * The slot's restart_lsn is used as start point for reading records, while
 * confirmed_flush is used as base point for the decoding context.
 *
 * We cannot just do LogicalConfirmReceivedLocation to update confirmed_flush,
 * because we need to digest WAL to advance restart_lsn allowing to recycle
 * WAL and removal of old catalog tuples.  As decoding is done in fast_forward
 * mode, no changes are generated anyway.
 *
 * *found_consistent_snapshot will be true if the initial decoding snapshot has
 * been built; Otherwise, it will be false.
 */
/*
 * XL_ROUTINE! names every field of XLogReaderRoutine here, as the C does, so
 * its zeroed rest is empty.  The loop's condition reads
 * ctx->reader->EndRecPtr, which XLogReadRecord() advances through the
 * pointer: clippy cannot see that.
 */
#[unsafe(no_mangle)]
#[allow(clippy::needless_update, clippy::while_immutable_condition)]
pub unsafe extern "C" fn LogicalSlotAdvanceAndCheckSnapState(
    moveto: XLogRecPtr,
    found_consistent_snapshot: *mut bool,
) -> XLogRecPtr {
    pg_func!(LogicalSlotAdvanceAndCheckSnapState);

    /* written in the PG_TRY body: initialized (RULES.md section 7) */
    let mut ctx: *mut LogicalDecodingContext = null_mut();
    /* written in the PG_TRY body: initialized (RULES.md section 7) */
    let mut retlsn: XLogRecPtr = 0;

    Assert!(XLogRecPtrIsValid(moveto));

    if !found_consistent_snapshot.is_null() {
        *found_consistent_snapshot = false;
    }

    let mut pg_try = PG_TRY(|| {
        /*
         * Create our decoding context in fast_forward mode, passing start_lsn
         * as InvalidXLogRecPtr, so that we start processing from my slot's
         * confirmed_flush.
         */
        ctx = CreateDecodingContext(
            InvalidXLogRecPtr as XLogRecPtr,
            NIL,
            true, /* fast_forward */
            XL_ROUTINE!(
                page_read: Some(read_local_xlog_page),
                segment_open: Some(wal_segment_open),
                segment_close: Some(wal_segment_close),
            ),
            None,
            None,
            None,
        );

        /*
         * Wait for specified streaming replication standby servers (if any)
         * to confirm receipt of WAL up to moveto lsn.
         */
        WaitForStandbyConfirmation(moveto);

        /*
         * Start reading at the slot's restart_lsn, which we know to point to
         * a valid record.
         */
        XLogBeginRead((*ctx).reader, (*MyReplicationSlot).data.restart_lsn);

        /* invalidate non-timetravel entries */
        InvalidateSystemCaches();

        /* Decode records until we reach the requested target */
        while (*(*ctx).reader).EndRecPtr < moveto {
            let mut errm: *mut c_char = null_mut();
            let record: *mut XLogRecord;

            /*
             * Read records.  No changes are generated in fast_forward mode,
             * but snapbuilder/slot statuses are updated properly.
             */
            record = XLogReadRecord((*ctx).reader, &raw mut errm);
            if !errm.is_null() {
                elog!(
                    ERROR,
                    "could not find record while advancing replication slot: %s",
                    errm
                );
            }

            /*
             * Process the record.  Storage-level changes are ignored in
             * fast_forward mode, but other modules (such as snapbuilder)
             * might still have critical updates to do.
             */
            if !record.is_null() {
                LogicalDecodingProcessRecord(ctx, (*ctx).reader);
            }

            CHECK_FOR_INTERRUPTS();
        }

        if !found_consistent_snapshot.is_null() && DecodingContextReady(ctx) {
            *found_consistent_snapshot = true;
        }

        if XLogRecPtrIsValid((*(*ctx).reader).EndRecPtr) {
            LogicalConfirmReceivedLocation(moveto);

            /*
             * If only the confirmed_flush LSN has changed the slot won't get
             * marked as dirty by the above. Callers on the walsender
             * interface are expected to keep track of their own progress and
             * don't need it written out. But SQL-interface users cannot
             * specify their own start positions and it's harder for them to
             * keep track of their progress, so we should make more of an
             * effort to save it for them.
             *
             * Dirty the slot so it is written out at the next checkpoint. The
             * LSN position advanced to may still be lost on a crash but this
             * makes the data consistent after a clean shutdown.
             */
            ReplicationSlotMarkDirty();
        }

        retlsn = (*MyReplicationSlot).data.confirmed_flush;

        /* free context, call shutdown callback */
        FreeDecodingContext(ctx);

        InvalidateSystemCaches();
    });
    if PG_CATCH(&mut pg_try) {
        /* clear all timetravel entries */
        InvalidateSystemCaches();

        PG_RE_THROW();
    }
    PG_END_TRY(pg_try);

    retlsn
}
