/*-------------------------------------------------------------------------
 *
 * pgrepack.c
 *		Logical Replication output plugin for REPACK command
 *
 * Copyright (c) 2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *		  src/backend/replication/pgrepack/pgrepack.c
 *
 * Ported from pgrepack.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_int, c_void};

use pg_sys::*;

pg_check_decl!(_PG_output_plugin_init(_));

PG_MODULE_MAGIC_EXT!(
    .name = c"pgrepack",
    .version = PG_VERSION
);

/*
 * static void repack_startup(LogicalDecodingContext *ctx,
 *							  OutputPluginOptions *opt, bool is_init);
 * static void repack_shutdown(LogicalDecodingContext *ctx);
 * static void repack_begin_txn(LogicalDecodingContext *ctx,
 *								ReorderBufferTXN *txn);
 * static void repack_commit_txn(LogicalDecodingContext *ctx,
 *								 ReorderBufferTXN *txn, XLogRecPtr commit_lsn);
 * static void repack_process_change(LogicalDecodingContext *ctx, ReorderBufferTXN *txn,
 *									 Relation relation, ReorderBufferChange *change);
 * static void repack_store_change(LogicalDecodingContext *ctx, Relation relation,
 *								   ConcurrentChangeKind kind, HeapTuple tuple);
 */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _PG_output_plugin_init(cb: *mut OutputPluginCallbacks) {
    (*cb).startup_cb = Some(repack_startup);
    (*cb).begin_cb = Some(repack_begin_txn);
    (*cb).change_cb = Some(repack_process_change);
    (*cb).commit_cb = Some(repack_commit_txn);
    (*cb).shutdown_cb = Some(repack_shutdown);
}

/* initialize this plugin */
unsafe extern "C" fn repack_startup(
    ctx: *mut LogicalDecodingContext,
    opt: *mut OutputPluginOptions,
    is_init: bool,
) {
    pg_func!(repack_startup);
    let _ = is_init;
    let dstate: *mut RepackDecodingState;

    if !AmRepackWorker() {
        /* StartupDecodingContext() should have caught this case already */
        elog!(
            FATAL,
            "unexpected pgrepack startup outside of repack worker"
        );
    }

    /* Initial setup of our private state */
    Assert!(CurrentMemoryContext == (*ctx).context);
    dstate = palloc0_object::<RepackDecodingState>();
    (*dstate).change_cxt = AllocSetContextCreate(
        (*ctx).context,
        c"REPACK - change",
        /* ALLOCSET_DEFAULT_SIZES */
        ALLOCSET_DEFAULT_MINSIZE as Size,
        ALLOCSET_DEFAULT_INITSIZE as Size,
        ALLOCSET_DEFAULT_MAXSIZE as Size,
    );
    /* repack_setup_logical_decoding fills in the rest */
    (*ctx).output_writer_private = dstate as *mut c_void;

    /* Probably unnecessary, as we don't use the SQL interface ... */
    (*opt).output_type = OUTPUT_PLUGIN_BINARY_OUTPUT;

    if (*ctx).output_plugin_options != NIL {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("this plugin does not expect any options")
        );
    }
}

unsafe extern "C" fn repack_shutdown(ctx: *mut LogicalDecodingContext) {
    let _ = ctx;
}

/*
 * As we don't release the slot during processing of particular table, there's
 * no room for SQL interface, even for debugging purposes. Therefore we need
 * neither OutputPluginPrepareWrite() nor OutputPluginWrite() in the plugin
 * callbacks. (Although we might want to write custom callbacks, this API
 * seems to be unnecessarily generic for our purposes.)
 */

/* BEGIN callback */
unsafe extern "C" fn repack_begin_txn(
    ctx: *mut LogicalDecodingContext,
    txn: *mut ReorderBufferTXN,
) {
    let _ = (ctx, txn);
}

/* COMMIT callback */
unsafe extern "C" fn repack_commit_txn(
    ctx: *mut LogicalDecodingContext,
    txn: *mut ReorderBufferTXN,
    commit_lsn: XLogRecPtr,
) {
    let _ = (ctx, txn, commit_lsn);
}

/*
 * Callback for individual changed tuples
 */
unsafe extern "C" fn repack_process_change(
    ctx: *mut LogicalDecodingContext,
    txn: *mut ReorderBufferTXN,
    relation: Relation,
    change: *mut ReorderBufferChange,
) {
    pg_func!(repack_process_change);
    let _ = txn;
    /* PG_USED_FOR_ASSERTS_ONLY */
    #[allow(unused_variables)]
    let private: *mut RepackDecodingState =
        (*ctx).output_writer_private as *mut RepackDecodingState;

    /* Changes of other relation should not have been decoded. */
    Assert!(RelationGetRelid(relation) == (*private).relid);

    /* Decode entry depending on its type */
    match (*change).action {
        REORDER_BUFFER_CHANGE_INSERT => {
            let newtuple: HeapTuple;

            newtuple = (*change).data.tp.newtuple;

            /*
             * Identity checks in the main function should have made this
             * impossible.
             */
            if newtuple.is_null() {
                elog!(ERROR, "incomplete insert info");
            }

            repack_store_change(
                ctx,
                relation,
                CHANGE_INSERT as ConcurrentChangeKind,
                newtuple,
            );
        }
        REORDER_BUFFER_CHANGE_UPDATE => {
            let oldtuple: HeapTuple;
            let newtuple: HeapTuple;

            oldtuple = (*change).data.tp.oldtuple;
            newtuple = (*change).data.tp.newtuple;

            if newtuple.is_null() {
                elog!(ERROR, "incomplete update info");
            }

            if !oldtuple.is_null() {
                repack_store_change(
                    ctx,
                    relation,
                    CHANGE_UPDATE_OLD as ConcurrentChangeKind,
                    oldtuple,
                );
            }

            repack_store_change(
                ctx,
                relation,
                CHANGE_UPDATE_NEW as ConcurrentChangeKind,
                newtuple,
            );
        }
        REORDER_BUFFER_CHANGE_DELETE => {
            let oldtuple: HeapTuple;

            oldtuple = (*change).data.tp.oldtuple;

            if oldtuple.is_null() {
                elog!(ERROR, "incomplete delete info");
            }

            repack_store_change(
                ctx,
                relation,
                CHANGE_DELETE as ConcurrentChangeKind,
                oldtuple,
            );
        }
        _ => {
            /*
             * Should not come here. This includes TRUNCATE of the table being
             * processed. heap_decode() cannot check the file locator easily,
             * but we assume that TRUNCATE uses AccessExclusiveLock on the
             * table so it should not occur during REPACK (CONCURRENTLY).
             */
            Assert!(false);
        }
    }
}

/*
 * Write the given tuple, with the given change kind, to the repack spill
 * file.  Later, the repack steering process can read these and replay
 * the operations on the new copy of the table.
 *
 * For each change affecting the table being repacked, we store enough
 * information about each tuple in it, so that it can be replayed in the
 * new copy of the table.
 */
unsafe fn repack_store_change(
    ctx: *mut LogicalDecodingContext,
    relation: Relation,
    kind: ConcurrentChangeKind,
    tuple: HeapTuple,
) {
    let dstate: *mut RepackDecodingState;
    let oldcxt: MemoryContext;
    let file: *mut BufFile;
    let mut attrs_ext: *mut List = NIL;
    let natt_ext: c_int;

    dstate = (*ctx).output_writer_private as *mut RepackDecodingState;
    file = (*dstate).file;

    /* Store the change kind. */
    BufFileWrite(file, (&raw const kind).cast::<c_void>(), 1);

    /* Use a frequently-reset context to avoid dealing with leaks manually */
    oldcxt = MemoryContextSwitchTo((*dstate).change_cxt);

    /*
     * If the tuple contains "external indirect" attributes, we need to write
     * the contents to the file because we have no control over that memory.
     */
    if HeapTupleHasExternal(tuple) {
        let desc: TupleDesc = RelationGetDescr(relation);
        let slot: *mut TupleTableSlot;

        /* Initialize the slot, if not done already */
        if (*dstate).slot.is_null() {
            let saveResourceOwner: ResourceOwner;

            MemoryContextSwitchTo((*dstate).worker_cxt);
            saveResourceOwner = CurrentResourceOwner;
            CurrentResourceOwner = (*dstate).worker_resowner;
            (*dstate).slot = MakeSingleTupleTableSlot(desc, &raw const TTSOpsHeapTuple);
            MemoryContextSwitchTo((*dstate).change_cxt);
            CurrentResourceOwner = saveResourceOwner;
        }

        slot = (*dstate).slot;
        ExecStoreHeapTuple(tuple, slot, false);

        /*
         * Loop over all attributes, and find out which ones we need to spill
         * separately, to wit: each one that's a non-null varlena and stored
         * out of line.
         */
        let mut i: c_int = 0;
        while i < (*desc).natts {
            let attr: *mut CompactAttribute = TupleDescCompactAttr(desc, i);
            let varlen: *mut varlena;

            /* i < natts <= MaxTupleAttributeNumber, so i + 1 cannot overflow */
            /* attisdropped is a bool:1 bit-field of CompactAttribute */
            if CompactAttribute::attisdropped_raw(attr)
                || (*attr).attlen as c_int != -1
                || slot_attisnull(slot, i + 1)
            {
                i += 1;
                continue;
            }

            slot_getsomeattrs(slot, i + 1);

            /*
             * This is a non-null varlena datum, but we only care if it's
             * out-of-line
             */
            varlen = DatumGetPointer(*(*slot).tts_values.offset(i as isize)) as *mut varlena;
            if !VARATT_IS_EXTERNAL(varlen) {
                i += 1;
                continue;
            }

            /*
             * We spill any indirect-external attributes separately from the
             * heap tuple.  Anything else is written as is.
             */
            if VARATT_IS_EXTERNAL_INDIRECT(varlen) {
                attrs_ext = lappend(attrs_ext, varlen as *mut c_void);
            } else {
                /*
                 * Logical decoding should not produce "external expanded"
                 * attributes (those actually should never appear on disk), so
                 * only TOASTed attribute can be seen here.
                 *
                 * We get here if the table has external values but only
                 * in-line values are being updated now.
                 */
                Assert!(VARATT_IS_EXTERNAL_ONDISK(varlen));
            }
            i += 1;
        }

        ExecClearTuple(slot);
    }

    /*
     * First, write the original heap tuple, prefixed by its length.  Note
     * that the external-toast tag for each toasted attribute will be present
     * in what we write, so that we know where to restore each one later.
     */
    BufFileWrite(
        file,
        (&raw const (*tuple).t_len).cast::<c_void>(),
        size_of::<uint32>(),
    );
    BufFileWrite(
        file,
        (*tuple).t_data as *const c_void,
        (*tuple).t_len as usize,
    );

    /* Then, write the number of external attributes we found. */
    natt_ext = list_length(attrs_ext);
    BufFileWrite(
        file,
        (&raw const natt_ext).cast::<c_void>(),
        size_of::<c_int>(),
    );

    /* Finally, the attributes themselves, if any */
    foreach_ptr!(varlena, attr_val, attr_val__state, attrs_ext, {
        attr_val = detoast_external_attr(attr_val);
        BufFileWrite(file, attr_val as *const c_void, VARSIZE_ANY(attr_val));
        /* These attributes could be large, so free them right away */
        pfree(attr_val as *mut c_void);
    });

    /* Cleanup. */
    MemoryContextSwitchTo(oldcxt);
    MemoryContextReset((*dstate).change_cxt);
}
