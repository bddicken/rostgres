/*-------------------------------------------------------------------------
 *
 * repack.rs
 *    REPACK a table; formerly known as CLUSTER.  VACUUM FULL also uses
 *    parts of this code.
 *
 * There are two somewhat different ways to rewrite a table.  In non-
 * concurrent mode, it's easy: take AccessExclusiveLock, create a new
 * transient relation, copy the tuples over to the relfilenode of the new
 * relation, swap the relfilenodes, then drop the old relation.
 *
 * In concurrent mode, we lock the table with only ShareUpdateExclusiveLock,
 * then do an initial copy as above.  However, while the tuples are being
 * copied, concurrent transactions could modify the table. To cope with those
 * changes, we rely on logical decoding to obtain them from WAL.  A bgworker
 * consumes WAL while the initial copy is ongoing (to prevent excessive WAL
 * from being reserved), and accumulates the changes in a file.  Once the
 * initial copy is complete, we read the changes from the file and re-apply
 * them on the new heap.  Then we upgrade our ShareUpdateExclusiveLock to
 * AccessExclusiveLock and swap the relfilenodes.  This way, the time we hold
 * a strong lock on the table is much reduced, and the bloat is eliminated.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994-5, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/commands/repack.rs
 *
 * Ported from repack.c.
 *
 * Port notes.
 *
 * The C's forward declarations of its static functions have no
 * counterpart.  stop_repack_decoding_worker_cb is passed to
 * before_shmem_exit(), so it is a private `unsafe extern "C" fn`; nothing
 * compares its address.  PG_ENSURE_ERROR_CLEANUP ... PG_END_ENSURE_ERROR_CLEANUP
 * (storage/ipc.h), used once, in cluster_rel, is a call of its twin with
 * the C's block as the closure.  The
 * `goto out` of cluster_rel and of ProcessRepackMessages are a labelled
 * block and a labelled loop.  The change files read by
 * apply_concurrent_changes and restore_tuple have no struct: their format
 * is the sequence of BufFileWrite calls in repack_store_change
 * (pgrepack.c): the kind (one char), t_len (uint32), the tuple bytes,
 * natt_ext (int), then each separately stored varlena whole; the snapshot
 * file is its Size followed by the serialized snapshot
 * (export_initial_snapshot in repack_worker.rs).  DecodingWorkerShared
 * comes from the bindings of commands/repack_internal.h, which
 * repack_worker.rs uses too.
 *
 *-------------------------------------------------------------------------
 */
#![allow(non_snake_case)]

use core::ffi::{c_char, c_int, c_long, c_ulong, c_void};
use core::mem::{MaybeUninit, offset_of, size_of};
use core::ptr::{null, null_mut, write_volatile};

use pg_sys::libc::{memcpy, memset, strcmp};
use pg_sys::*;

pg_check_decl!(ExecRepack(_, _, _));
pg_check_decl!(cluster_rel(_, _, _, _, _));
pg_check_decl!(check_index_is_clusterable(_, _, _));
pg_check_decl!(mark_index_clustered(_, _, _));
pg_check_decl!(make_new_heap(_, _, _, _, _));
pg_check_decl!(finish_heap_swap(_, _, _, _, _, _, _, _, _, _));
pg_check_decl!(DecodingWorkerFileName(_, _, _));
pg_check_decl!(HandleRepackMessageInterrupt());
pg_check_decl!(ProcessRepackMessages());

/*
 * This struct is used to pass around the information on tables to be
 * clustered. We need this so we can make a list of them when invoked without
 * a specific table/index pair.
 */
#[repr(C)]
struct RelToCluster {
    tableOid: Oid,
    indexOid: Oid,
}

/* Layout as the C compiler gives it (sizeof/offsetof against the 19.0 headers). */
const _: () = assert!(size_of::<RelToCluster>() == 8);
const _: () = assert!(offset_of!(RelToCluster, tableOid) == 0);
const _: () = assert!(offset_of!(RelToCluster, indexOid) == 4);

/*
 * The first file exported by the decoding worker must contain a snapshot, the
 * following ones contain the data changes.
 */
/* #define WORKER_FILE_SNAPSHOT	0 */
const WORKER_FILE_SNAPSHOT: c_int = 0;

/*
 * Information needed to apply concurrent data changes.
 */
#[repr(C)]
struct ChangeContext {
    /* The relation the changes are applied to. */
    cc_rel: Relation,

    /* Needed to update indexes of cc_rel. */
    cc_rri: *mut ResultRelInfo,
    cc_estate: *mut EState,

    /*
     * The tuple descriptor to deform decoded tuples with; it must have the
     * attmissingval values from the relation being repacked.
     */
    cc_tupdesc: TupleDesc,

    /*
     * Existing tuples to UPDATE and DELETE are located via this index. We
     * keep the scankey in partially initialized state to avoid repeated work.
     * sk_argument is completed on the fly.
     */
    cc_ident_index: Relation,
    cc_ident_key: ScanKey,
    cc_ident_key_nentries: c_int,

    /* The latest column we need to deform to have the tuple identity */
    cc_last_key_attno: AttrNumber,

    /* Sequential number of the file containing the changes. */
    cc_file_seq: c_int,
}

/* Layout as the C compiler gives it (sizeof/offsetof against the 19.0 headers). */
const _: () = assert!(size_of::<ChangeContext>() == 64);
const _: () = assert!(offset_of!(ChangeContext, cc_rel) == 0);
const _: () = assert!(offset_of!(ChangeContext, cc_rri) == 8);
const _: () = assert!(offset_of!(ChangeContext, cc_estate) == 16);
const _: () = assert!(offset_of!(ChangeContext, cc_tupdesc) == 24);
const _: () = assert!(offset_of!(ChangeContext, cc_ident_index) == 32);
const _: () = assert!(offset_of!(ChangeContext, cc_ident_key) == 40);
const _: () = assert!(offset_of!(ChangeContext, cc_ident_key_nentries) == 48);
const _: () = assert!(offset_of!(ChangeContext, cc_last_key_attno) == 52);
const _: () = assert!(offset_of!(ChangeContext, cc_file_seq) == 56);

/*
 * Backend-local information to control the decoding worker.
 */
#[repr(C)]
struct DecodingWorker {
    /* The worker. */
    handle: *mut BackgroundWorkerHandle,

    /* DecodingWorkerShared is in this segment. */
    seg: *mut dsm_segment,

    /* Handle of the error queue. */
    error_mqh: *mut shm_mq_handle,
}

/* Layout as the C compiler gives it (sizeof/offsetof against the 19.0 headers). */
const _: () = assert!(size_of::<DecodingWorker>() == 24);
const _: () = assert!(offset_of!(DecodingWorker, handle) == 0);
const _: () = assert!(offset_of!(DecodingWorker, seg) == 8);
const _: () = assert!(offset_of!(DecodingWorker, error_mqh) == 16);

/* Pointer to currently running decoding worker. */
static mut decoding_worker: *mut DecodingWorker = null_mut();

/*
 * Is there a message sent by a repack worker that the backend needs to
 * receive?
 *
 * volatile sig_atomic_t in the C: written with write_volatile (by
 * HandleRepackMessageInterrupt, a signal handler, and by
 * ProcessRepackMessages).  Nothing in this file reads it.
 */
#[unsafe(no_mangle)]
pub static mut RepackMessagePending: sig_atomic_t = false as sig_atomic_t;

/* The variable has the type the header declares. */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut sig_atomic_t; 2] = [
            &raw mut pg_sys::RepackMessagePending,
            &raw mut RepackMessagePending,
        ];
    }
};

/*
 * The repack code allows for processing multiple tables at once. Because
 * of this, we cannot just run everything on a single transaction, or we
 * would be forced to acquire exclusive locks on all the tables being
 * clustered, simultaneously --- very likely leading to deadlock.
 *
 * To solve this we follow a similar strategy to VACUUM code, processing each
 * relation in a separate transaction. For this to work, we need to:
 *
 *	- provide a separate memory context so that we can pass information in
 *	  a way that survives across transactions
 *	- start a new transaction every time a new relation is clustered
 *	- check for validity of the information on to-be-clustered relations,
 *	  as someone might have deleted a relation behind our back, or
 *	  clustered one on a different index
 *	- end the transaction
 *
 * The single-relation case does not have any such overhead.
 *
 * We also allow a relation to be repacked following an index, but without
 * naming a specific one.  In that case, the indisclustered bit will be
 * looked up, and an ERROR will be thrown if no so-marked index is found.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecRepack(
    pstate: *mut ParseState,
    stmt: *mut RepackStmt,
    isTopLevel: bool,
) {
    pg_func!(ExecRepack);

    let mut params: ClusterParams = ClusterParams { options: 0 };
    let mut rel: Relation = null_mut();
    let repack_context: MemoryContext;
    let lockmode: LOCKMODE;
    let rtcs: *mut List;
    let mut verbose: bool = false;
    let mut analyze: bool = false;
    let mut concurrently: bool = false;

    /* Parse option list */
    foreach_node!(DefElem, T_DefElem, opt, opt__state, (*stmt).params, {
        if strcmp((*opt).defname, c"verbose".as_ptr()) == 0 {
            verbose = defGetBoolean(opt);
        } else if strcmp((*opt).defname, c"analyze".as_ptr()) == 0
            || strcmp((*opt).defname, c"analyse".as_ptr()) == 0
        {
            if (*stmt).command != REPACK_COMMAND_REPACK {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                    errmsg!(
                        "ANALYZE option not supported for %s",
                        RepackCommandAsString((*stmt).command)
                    )
                );
            }
            analyze = defGetBoolean(opt);
        } else if strcmp((*opt).defname, c"concurrently".as_ptr()) == 0 {
            if (*stmt).command != REPACK_COMMAND_REPACK {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                    errmsg!(
                        "CONCURRENTLY option not supported for %s",
                        RepackCommandAsString((*stmt).command)
                    )
                );
            }
            concurrently = defGetBoolean(opt);
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_SYNTAX_ERROR),
                errmsg!(
                    "unrecognized %s option \"%s\"",
                    RepackCommandAsString((*stmt).command),
                    (*opt).defname
                ),
                parser_errposition(pstate, (*opt).location)
            );
        }
    });

    params.options |= ((if verbose { CLUOPT_VERBOSE } else { 0 })
        | (if analyze { CLUOPT_ANALYZE } else { 0 })
        | (if concurrently { CLUOPT_CONCURRENT } else { 0 })) as uint32;

    /* Determine the lock mode to use. */
    lockmode = RepackLockLevel((params.options & CLUOPT_CONCURRENT as uint32) != 0);

    if (params.options & CLUOPT_CONCURRENT as uint32) != 0 {
        /*
         * In concurrent mode, make sure we're not in a transaction block.
         *
         * The reason is that repack_setup_logical_decoding() could wait
         * indefinitely for our XID to complete. (The deadlock detector would
         * not recognize it because we'd be waiting for ourselves, i.e. no
         * real lock conflict.) It would be possible to run in a transaction
         * block if we had no XID, but this restriction is simpler for users
         * to understand and we don't lose any functionality.
         */
        PreventInTransactionBlock(isTopLevel, c"REPACK (CONCURRENTLY)".as_ptr());
    } else if (params.options & CLUOPT_ANALYZE as uint32) != 0 {
        /*
         * With ANALYZE, process_single_relation() would commit the current
         * transaction and start a new one, which would break our state if
         * we're in a transaction block or PL-execution environment.  Reject
         * the option in that case.  It may be possible to remove this
         * restriction in the future.
         */
        PreventInTransactionBlock(isTopLevel, c"REPACK (ANALYZE)".as_ptr());
    }

    /*
     * If a single relation is specified, process it and we're done ... unless
     * the relation is a partitioned table, in which case we fall through.
     */
    if !(*stmt).relation.is_null() {
        rel = process_single_relation(stmt, lockmode, isTopLevel, &raw mut params);
        if rel.is_null() {
            return; /* all done */
        }
    }

    /*
     * Don't allow ANALYZE in the multiple-relation case for now.  Maybe we
     * can add support for this later.
     */
    if (params.options & CLUOPT_ANALYZE as uint32) != 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!(
                "cannot execute %s on multiple tables",
                c"REPACK (ANALYZE)".as_ptr()
            )
        );
    }

    /*
     * By here, we know we are in a multi-table situation.
     *
     * Concurrent processing is currently considered rather special (e.g. in
     * terms of resources consumed) so it is not performed in bulk.
     */
    if (params.options & CLUOPT_CONCURRENT as uint32) != 0 {
        if !rel.is_null() {
            Assert!((*(*rel).rd_rel).relkind == RELKIND_PARTITIONED_TABLE as c_char);
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!(
                    "%s is not supported for partitioned tables",
                    c"REPACK (CONCURRENTLY)".as_ptr()
                ),
                errhint!("Consider running the command on individual partitions.")
            );
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!(
                    "%s requires an explicit table name",
                    c"REPACK (CONCURRENTLY)".as_ptr()
                )
            );
        }
    }

    /*
     * In order to avoid holding locks for too long, we want to process each
     * table in its own transaction.  This forces us to disallow running
     * inside a user transaction block.
     */
    PreventInTransactionBlock(isTopLevel, RepackCommandAsString((*stmt).command));

    /* Also, we need a memory context to hold our list of relations */
    repack_context = AllocSetContextCreate(
        PortalContext,
        c"Repack",
        /* ALLOCSET_DEFAULT_SIZES */
        ALLOCSET_DEFAULT_MINSIZE as Size,
        ALLOCSET_DEFAULT_INITSIZE as Size,
        ALLOCSET_DEFAULT_MAXSIZE as Size,
    );

    /*
     * Since we open a new transaction for each relation, we have to check
     * that the relation still is what we think it is.
     *
     * In single-transaction CLUSTER, we don't need the overhead.
     */
    params.options |= CLUOPT_RECHECK as uint32;

    /*
     * If we don't have a relation yet, determine a relation list.  If we do,
     * then it must be a partitioned table, and we want to process its
     * partitions.  Note that we don't acquire any locks on these tables, so
     * the returned list must be treated with suspicion.
     */
    if rel.is_null() {
        Assert!((*stmt).indexname.is_null());
        rtcs = get_tables_to_repack((*stmt).command, (*stmt).usingindex, repack_context);
        params.options |= CLUOPT_RECHECK_ISCLUSTERED as uint32;
    } else {
        rtcs = get_tables_to_repack_partitioned(stmt, rel, repack_context);
        rel = null_mut(); /* clobber no longer valid pointer */
    }

    /* Commit to get out of starting transaction */
    PopActiveSnapshot();
    CommitTransactionCommand();

    /* Cluster the tables, each in a separate transaction */
    Assert!(rel.is_null());
    foreach_ptr!(RelToCluster, rtc, rtc__state, rtcs, {
        /* Start a new transaction for each relation. */
        StartTransactionCommand();

        /*
         * Open the target table.  It may have been dropped or replaced with
         * something different, in which case silently skip it.
         */
        rel = try_relation_open((*rtc).tableOid, lockmode);
        if rel.is_null() {
            CommitTransactionCommand();
            continue;
        }
        if (*(*rel).rd_rel).relkind != RELKIND_RELATION as c_char
            && (*(*rel).rd_rel).relkind != RELKIND_MATVIEW as c_char
        {
            relation_close(rel, lockmode);
            CommitTransactionCommand();
            continue;
        }

        /* functions in indexes may want a snapshot set */
        PushActiveSnapshot(GetTransactionSnapshot());

        /* Process this table */
        cluster_rel(
            (*stmt).command,
            rel,
            (*rtc).indexOid,
            &raw mut params,
            isTopLevel,
        );
        /* cluster_rel closes the relation, but keeps lock */

        PopActiveSnapshot();
        CommitTransactionCommand();
    });

    /* Start a new transaction for the cleanup work. */
    StartTransactionCommand();

    /* Clean up working storage */
    MemoryContextDelete(repack_context);
}

/*
 * In the non-concurrent case, we obtain AccessExclusiveLock throughout the
 * operation to avoid any lock-upgrade hazards.  In the concurrent case, we
 * grab ShareUpdateExclusiveLock (just like VACUUM) for most of the
 * processing and only acquire AccessExclusiveLock at the end, to swap the
 * relation -- supposedly for a short time.
 */
unsafe fn RepackLockLevel(concurrent: bool) -> LOCKMODE {
    if concurrent {
        ShareUpdateExclusiveLock as LOCKMODE
    } else {
        AccessExclusiveLock as LOCKMODE
    }
}

/*
 * cluster_rel
 *
 * This clusters the table by creating a new, clustered table and
 * swapping the relfilenumbers of the new table and the old table, so
 * the OID of the original table is preserved.  Thus we do not lose
 * GRANT, inheritance nor references to this table.
 *
 * Indexes are rebuilt too, via REINDEX. Since we are effectively bulk-loading
 * the new table, it's better to create the indexes afterwards than to fill
 * them incrementally while we load the table.
 *
 * If indexOid is InvalidOid, the table will be rewritten in physical order
 * instead of index order.
 *
 * Note that, in the concurrent case, the function releases the lock at some
 * point, in order to get AccessExclusiveLock for the final steps (i.e. to
 * swap the relation files). To make things simpler, the caller should expect
 * OldHeap to be closed on return, regardless CLUOPT_CONCURRENT. (The
 * AccessExclusiveLock is kept till the end of the transaction.)
 *
 * 'cmd' indicates which command is being executed, to be used for error
 * messages.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cluster_rel(
    cmd: RepackCommand,
    OldHeap: Relation,
    indexOid: Oid,
    params: *mut ClusterParams,
    isTopLevel: bool,
) {
    pg_func!(cluster_rel);

    let _ = isTopLevel;
    let tableOid: Oid = RelationGetRelid(OldHeap);
    let index: Relation;
    let lmode: LOCKMODE;
    let mut save_userid: Oid = InvalidOid;
    let mut save_sec_context: c_int = 0;
    let save_nestlevel: c_int;
    let verbose: bool = ((*params).options & CLUOPT_VERBOSE as uint32) != 0;
    let recheck: bool = ((*params).options & CLUOPT_RECHECK as uint32) != 0;
    let concurrent: bool = ((*params).options & CLUOPT_CONCURRENT as uint32) != 0;
    let mut ident_idx: Oid = InvalidOid;
    let progress_index: [c_int; 2] = [
        PROGRESS_REPACK_COMMAND as c_int,
        PROGRESS_REPACK_INDEX_RELID as c_int,
    ];
    let progress_values: [int64; 2] = [cmd as int64, indexOid as int64];

    /* Determine the lock mode to use. */
    lmode = RepackLockLevel(concurrent);

    /*
     * Check some preconditions in the concurrent case.  This also obtains the
     * replica index OID.
     */
    if concurrent {
        check_concurrent_repack_requirements(OldHeap, &raw mut ident_idx);
    }

    /*
     * In concurrent mode, also lock the toast table.  Otherwise it would be
     * possible for the toast relfilenode to change (e.g. because VACUUM FULL
     * or REPACK is run on it).  This would break concurrent repack's system
     * for skipping decoding changes in other tables -- see
     * change_useless_for_repack().
     */
    if concurrent && OidIsValid((*(*OldHeap).rd_rel).reltoastrelid) {
        LockRelationOid((*(*OldHeap).rd_rel).reltoastrelid, lmode);
    }

    /*
     * Also check the state of indexes; this can abort the command for REPACK.
     * Historically this hasn't affected CLUSTER or VACUUM FULL, so don't do
     * it for those commands.
     */
    if cmd == REPACK_COMMAND_REPACK {
        check_index_requirements(OldHeap, cmd);
    }

    /* Check for user-requested abort. */
    CHECK_FOR_INTERRUPTS();

    pgstat_progress_start_command(PROGRESS_COMMAND_REPACK, tableOid);
    /* Report the ordering index even when using a sequential scan and sort. */
    pgstat_progress_update_multi_param(2, progress_index.as_ptr(), progress_values.as_ptr());

    /*
     * Switch to the table owner's userid, so that any index functions are run
     * as that user.  Also lock down security-restricted operations and
     * arrange to make GUC variable changes local to this command.
     */
    GetUserIdAndSecContext(&raw mut save_userid, &raw mut save_sec_context);
    SetUserIdAndSecContext(
        (*(*OldHeap).rd_rel).relowner,
        save_sec_context | SECURITY_RESTRICTED_OPERATION as c_int,
    );
    save_nestlevel = NewGUCNestLevel();
    RestrictSearchPath();

    'out: {
        /*
         * Recheck that the relation is still what it was when we started.
         *
         * Note that it's critical to skip this in single-relation CLUSTER;
         * otherwise, we would reject an attempt to cluster using a
         * not-previously-clustered index.
         */
        if recheck
            && !cluster_rel_recheck(
                cmd,
                OldHeap,
                indexOid,
                save_userid,
                lmode,
                (*params).options as c_int,
            )
        {
            break 'out;
        }

        /*
         * We allow repacking shared catalogs only when not using an index. It
         * would work to use an index in most respects, but the index would only
         * get marked as indisclustered in the current database, leading to
         * unexpected behavior if CLUSTER were later invoked in another database.
         */
        if OidIsValid(indexOid) && (*(*OldHeap).rd_rel).relisshared {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                /*- translator: first %s is name of a SQL command, eg. REPACK */
                errmsg!(
                    "cannot execute %s on a shared catalog",
                    if cmd == REPACK_COMMAND_REPACK {
                        c"REPACK ... USING INDEX".as_ptr()
                    } else {
                        c"CLUSTER".as_ptr()
                    }
                ),
                errdetail!(
                    "Marking an index as clustered on a shared catalog would only take effect in the current database."
                )
            );
        }

        /*
         * The CONCURRENTLY case should have been rejected earlier because it does
         * not support system catalogs.
         */
        Assert!(!((*(*OldHeap).rd_rel).relisshared && concurrent));

        /*
         * Don't process temp tables of other backends ... their local buffer
         * manager is not going to cope.
         */
        if RELATION_IS_OTHER_TEMP(OldHeap) {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                /*- translator: first %s is name of a SQL command, eg. REPACK */
                errmsg!(
                    "cannot execute %s on temporary tables of other sessions",
                    RepackCommandAsString(cmd)
                )
            );
        }

        /*
         * Also check for active uses of the relation in the current transaction,
         * including open scans and pending AFTER trigger events.
         */
        CheckTableNotInUse(OldHeap, RepackCommandAsString(cmd));

        /* Check heap and index are valid to cluster on */
        if OidIsValid(indexOid) {
            /* verify the index is good and lock it */
            check_index_is_clusterable(OldHeap, indexOid, lmode);
            /* also open it */
            index = index_open(indexOid, NoLock as LOCKMODE);
        } else {
            index = null_mut();
        }

        /*
         * When allow_system_table_mods is turned off, we disallow repacking a
         * catalog on a particular index unless that's already the clustered index
         * for that catalog.
         *
         * XXX We don't check for this in CLUSTER, because it's historically been
         * allowed.
         */
        if cmd != REPACK_COMMAND_CLUSTER
            && !allowSystemTableMods
            && OidIsValid(indexOid)
            && IsCatalogRelation(OldHeap)
            && !(*(*index).rd_index).indisclustered
        {
            ereport!(
                ERROR,
                errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
                errmsg!(
                    "permission denied: \"%s\" is a system catalog",
                    RelationGetRelationName(OldHeap)
                ),
                errdetail!(
                    "System catalogs can only be clustered by the index they're already clustered on, if any, unless \"%s\" is enabled.",
                    c"allow_system_table_mods".as_ptr()
                )
            );
        }

        /*
         * Quietly ignore the request if this is a materialized view which has not
         * been populated from its query. No harm is done because there is no data
         * to deal with, and we don't want to throw an error if this is part of a
         * multi-relation request -- for example, CLUSTER was run on the entire
         * database.
         */
        if (*(*OldHeap).rd_rel).relkind == RELKIND_MATVIEW as c_char
            && !RelationIsPopulated(OldHeap)
        {
            if !index.is_null() {
                index_close(index, lmode);
            }
            relation_close(OldHeap, lmode);
            break 'out;
        }

        Assert!(
            (*(*OldHeap).rd_rel).relkind == RELKIND_RELATION as c_char
                || (*(*OldHeap).rd_rel).relkind == RELKIND_MATVIEW as c_char
                || (*(*OldHeap).rd_rel).relkind == RELKIND_TOASTVALUE as c_char
        );

        /*
         * All predicate locks on the tuples or pages are about to be made
         * invalid, because we move tuples around.  Promote them to relation
         * locks.  Predicate locks on indexes will be promoted when they are
         * reindexed.
         *
         * During concurrent processing, the heap as well as its indexes stay in
         * operation, so we postpone this step until they are locked using
         * AccessExclusiveLock near the end of the processing.
         */
        if !concurrent {
            TransferPredicateLocksToHeapRelation(OldHeap);
        }

        /*
         * rebuild_relation does all the dirty work, and closes OldHeap and index,
         * if valid.
         *
         * In concurrent mode, make sure the worker terminates; normally it does
         * so by itself, but a PG_ENSURE_ERROR_CLEANUP callback ensures that this
         * happens even in case this backend dies early on a FATAL exit.  Normal
         * mode doesn't need that overhead.
         */
        if concurrent {
            /*
             * PG_ENSURE_ERROR_CLEANUP(stop_repack_decoding_worker_cb, 0);
             * {
             *     rebuild_relation(OldHeap, index, verbose, ident_idx);
             * }
             * PG_END_ENSURE_ERROR_CLEANUP(stop_repack_decoding_worker_cb, 0);
             *
             * The closure is the body of a PG_TRY block (RULES.md section
             * 7); it writes no local of this function.
             */
            PG_ENSURE_ERROR_CLEANUP(Some(stop_repack_decoding_worker_cb), 0 as Datum, || {
                rebuild_relation(OldHeap, index, verbose, ident_idx);
            });
            stop_repack_decoding_worker();
        } else {
            rebuild_relation(OldHeap, index, verbose, ident_idx);
        }
    }

    /* out: */
    /* Roll back any GUC changes executed by index functions */
    AtEOXact_GUC(false, save_nestlevel);

    /* Restore userid and security context */
    SetUserIdAndSecContext(save_userid, save_sec_context);

    pgstat_progress_end_command();
}

/*
 * Check if the table (and its index) still meets the requirements of
 * cluster_rel().
 */
unsafe fn cluster_rel_recheck(
    cmd: RepackCommand,
    OldHeap: Relation,
    indexOid: Oid,
    userid: Oid,
    lmode: LOCKMODE,
    options: c_int,
) -> bool {
    pg_func!(cluster_rel_recheck);

    let tableOid: Oid = RelationGetRelid(OldHeap);

    Assert!(CheckRelationLockedByMe(OldHeap, lmode, false));

    /* Check that the user still has privileges for the relation */
    if !repack_is_permitted_for_relation(cmd, tableOid, userid, true) {
        relation_close(OldHeap, lmode);
        return false;
    }

    /*
     * Silently skip a temp table for a remote session.  Only doing this check
     * in the "recheck" case is appropriate (which currently means somebody is
     * executing a database-wide CLUSTER or on a partitioned table), because
     * there is another check in cluster() which will stop any attempt to
     * cluster remote temp tables by name.  There is another check in
     * cluster_rel which is redundant, but we leave it for extra safety.
     */
    if RELATION_IS_OTHER_TEMP(OldHeap) {
        relation_close(OldHeap, lmode);
        return false;
    }

    if OidIsValid(indexOid) {
        /*
         * Check that the index still exists
         */
        if !SearchSysCacheExists1(RELOID, ObjectIdGetDatum(indexOid)) {
            relation_close(OldHeap, lmode);
            return false;
        }

        /*
         * Check that the index is still the one with indisclustered set, if
         * needed.
         */
        if (options & CLUOPT_RECHECK_ISCLUSTERED) != 0 && !get_index_isclustered(indexOid) {
            relation_close(OldHeap, lmode);
            return false;
        }
    }

    true
}

/*
 * Verify that the specified heap and index are valid to cluster on
 *
 * Side effect: obtains lock on the index.  The caller may
 * in some cases already have a lock of the same strength on the table, but
 * not in all cases so we can't rely on the table-level lock for
 * protection here.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn check_index_is_clusterable(
    OldHeap: Relation,
    indexOid: Oid,
    lockmode: LOCKMODE,
) {
    pg_func!(check_index_is_clusterable);

    let OldIndex: Relation;

    OldIndex = index_open(indexOid, lockmode);

    /*
     * Check that index is in fact an index on the given relation
     */
    if (*OldIndex).rd_index.is_null()
        || (*(*OldIndex).rd_index).indrelid != RelationGetRelid(OldHeap)
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!(
                "\"%s\" is not an index for table \"%s\"",
                RelationGetRelationName(OldIndex),
                RelationGetRelationName(OldHeap)
            )
        );
    }

    /* Index AM must allow clustering */
    if !(*(*OldIndex).rd_indam).amclusterable {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!(
                "cannot cluster on index \"%s\" because access method does not support clustering",
                RelationGetRelationName(OldIndex)
            )
        );
    }

    /*
     * Disallow clustering on incomplete indexes (those that might not index
     * every row of the relation).  We could relax this by making a separate
     * seqscan pass over the table to copy the missing rows, but that seems
     * expensive and tedious.
     */
    if !heap_attisnull(
        (*OldIndex).rd_indextuple,
        Anum_pg_index_indpred as c_int,
        null_mut(),
    ) {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!(
                "cannot cluster on partial index \"%s\"",
                RelationGetRelationName(OldIndex)
            )
        );
    }

    /*
     * Disallow if index is left over from a failed CREATE INDEX CONCURRENTLY;
     * it might well not contain entries for every heap row, or might not even
     * be internally consistent.  (But note that we don't check indcheckxmin;
     * the worst consequence of following broken HOT chains would be that we
     * might put recently-dead tuples out-of-order in the new table, and there
     * is little harm in that.)
     */
    if !(*(*OldIndex).rd_index).indisvalid {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!(
                "cannot cluster on invalid index \"%s\"",
                RelationGetRelationName(OldIndex)
            )
        );
    }

    /* Drop relcache refcnt on OldIndex, but keep lock */
    index_close(OldIndex, NoLock as LOCKMODE);
}

/*
 * mark_index_clustered: mark the specified index as the one clustered on
 *
 * With indexOid == InvalidOid, will mark all indexes of rel not-clustered.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mark_index_clustered(rel: Relation, indexOid: Oid, is_internal: bool) {
    pg_func!(mark_index_clustered);

    let mut indexTuple: HeapTuple;
    let mut indexForm: Form_pg_index;
    let pg_index: Relation;
    let mut index: *mut ListCell;

    Assert!((*(*rel).rd_rel).relkind != RELKIND_PARTITIONED_TABLE as c_char);

    /*
     * If the index is already marked clustered, no need to do anything.
     */
    if OidIsValid(indexOid) && get_index_isclustered(indexOid) {
        return;
    }

    /*
     * Check each index of the relation and set/clear the bit as needed.
     */
    pg_index = table_open(IndexRelationId as Oid, RowExclusiveLock as LOCKMODE);

    foreach!(index, RelationGetIndexList(rel), {
        let thisIndexOid: Oid = lfirst_oid(index);

        indexTuple = SearchSysCacheCopy1(INDEXRELID, ObjectIdGetDatum(thisIndexOid));
        if !HeapTupleIsValid(indexTuple) {
            elog!(ERROR, "cache lookup failed for index %u", thisIndexOid);
        }
        indexForm = GETSTRUCT(indexTuple) as Form_pg_index;

        /*
         * Unset the bit if set.  We know it's wrong because we checked this
         * earlier.
         */
        if (*indexForm).indisclustered {
            (*indexForm).indisclustered = false;
            CatalogTupleUpdate(pg_index, &raw mut (*indexTuple).t_self, indexTuple);
        } else if thisIndexOid == indexOid {
            /* this was checked earlier, but let's be real sure */
            if !(*indexForm).indisvalid {
                elog!(ERROR, "cannot cluster on invalid index %u", indexOid);
            }
            (*indexForm).indisclustered = true;
            CatalogTupleUpdate(pg_index, &raw mut (*indexTuple).t_self, indexTuple);
        }

        InvokeObjectPostAlterHookArg(
            IndexRelationId as Oid,
            thisIndexOid,
            0,
            InvalidOid,
            is_internal,
        );

        heap_freetuple(indexTuple);
    });

    table_close(pg_index, RowExclusiveLock as LOCKMODE);
}

/*
 * check_index_requirements: verify index state on relation being processed
 *
 * Throw an error if any incompletely-built indexes are found.
 *
 * Indexes that are not ready for inserts, such as ones left behind by failed
 * CREATE INDEX CONCURRENTLY, are not maintained by DML.  Indexes that aren't
 * marked valid could have been in the middle of validation when their build
 * failed, and thus it's not certain that they could be built.  In both cases,
 * attempting to rebuild may fail altogether.  Throwing an error here forces
 * the user to take action on these indexes separately from the table
 * reconstruction, which prevents perpetuating them for no reason.
 */
unsafe fn check_index_requirements(rel: Relation, cmd: RepackCommand) {
    pg_func!(check_index_requirements);

    let indrel: Relation;
    let indscan: SysScanDesc;
    let mut skey = MaybeUninit::<ScanKeyData>::uninit();
    let mut htup: HeapTuple;
    let mut num_invalid_idxs: c_int = 0;
    let mut dest = MaybeUninit::<StringInfoData>::uninit();

    initStringInfo(dest.as_mut_ptr());

    /* Prepare to scan pg_index for entries having indrelid = this rel. */
    ScanKeyInit(
        skey.as_mut_ptr(),
        Anum_pg_index_indrelid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(RelationGetRelid(rel)),
    );

    indrel = table_open(IndexRelationId as Oid, AccessShareLock as LOCKMODE);
    indscan = systable_beginscan(
        indrel,
        IndexIndrelidIndexId as Oid,
        true,
        null_mut(),
        1,
        skey.as_mut_ptr(),
    );

    loop {
        htup = systable_getnext(indscan);
        if !HeapTupleIsValid(htup) {
            break;
        }

        let index: Form_pg_index = GETSTRUCT(htup) as Form_pg_index;

        if !(*index).indisvalid {
            if num_invalid_idxs == 0 {
                appendStringInfo!(
                    dest.as_mut_ptr(),
                    _("\"%s\""),
                    get_rel_name((*index).indexrelid)
                );
            } else {
                appendStringInfo!(
                    dest.as_mut_ptr(),
                    _(", \"%s\""),
                    get_rel_name((*index).indexrelid)
                );
            }
            num_invalid_idxs += 1;
        }
    }
    systable_endscan(indscan);
    table_close(indrel, AccessShareLock as LOCKMODE);

    if num_invalid_idxs > 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!(
                "cannot execute %s on relation \"%s\"",
                RepackCommandAsString(cmd),
                RelationGetRelationName(rel)
            ),
            errdetail_plural!(
                "An invalid index cannot be processed correctly: %s.",
                "Some invalid indexes cannot be processed correctly: %s.",
                num_invalid_idxs as c_ulong,
                (*dest.as_ptr()).data
            ),
            errhint!("Use DROP INDEX or REINDEX.")
        );
    }
}

/*
 * Check if the CONCURRENTLY option is legal for the relation.
 *
 * *Ident_idx_p receives OID of the identity index.
 */
unsafe fn check_concurrent_repack_requirements(rel: Relation, ident_idx_p: *mut Oid) {
    pg_func!(check_concurrent_repack_requirements);

    let relpersistence: c_char;
    let replident: c_char;
    let ident_idx: Oid;

    if wal_level < WAL_LEVEL_REPLICA as c_int {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!(
                "cannot execute %s in this configuration",
                c"REPACK (CONCURRENTLY)".as_ptr()
            ),
            errdetail!("This operation requires \"wal_level\" to be set to \"replica\" or higher.")
        );
    }

    /*
     * A table AM that doesn't support logical decoding would cause REPACK
     * (CONCURRENTLY) to silently lose the changes made during the rewrite.
     * Nothing in TableAmRoutine tells us whether it does, so for now restrict
     * to heap. Check the routine rather than the AM OID, so that an AM
     * reusing the heap handler still works.
     */
    if (*rel).rd_tableam != GetHeapamTableAmRoutine() {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!(
                "cannot execute %s on relation \"%s\"",
                c"REPACK (CONCURRENTLY)".as_ptr(),
                RelationGetRelationName(rel)
            ),
            errdetail!("This operation is only supported for the \"heap\" access method.")
        );
    }

    /* Data changes in system relations are not logically decoded. */
    if IsCatalogRelation(rel) {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!(
                "cannot execute %s on relation \"%s\"",
                c"REPACK (CONCURRENTLY)".as_ptr(),
                RelationGetRelationName(rel)
            ),
            errdetail!("This operation is not supported for system catalogs.")
        );
    }

    /*
     * REPACK (CONCURRENTLY) is not MVCC-safe; it doesn't preserve visibility
     * information, which logical decoding needs because it reads user catalog
     * tables under a historic snapshot. Removing this check requires making
     * it MVCC-safe and logical rewrite mappings.
     */
    if RelationIsUsedAsCatalogTable(rel) {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!(
                "cannot execute %s on relation \"%s\"",
                c"REPACK (CONCURRENTLY)".as_ptr(),
                RelationGetRelationName(rel)
            ),
            errdetail!("This operation is not supported for user catalog tables.")
        );
    }

    /*
     * reorderbuffer.c does not seem to handle processing of TOAST relation
     * alone.
     */
    if IsToastRelation(rel) {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!(
                "cannot execute %s on relation \"%s\"",
                c"REPACK (CONCURRENTLY)".as_ptr(),
                RelationGetRelationName(rel)
            ),
            errdetail!("This operation is not supported for TOAST tables.")
        );
    }

    relpersistence = (*(*rel).rd_rel).relpersistence;
    if relpersistence != RELPERSISTENCE_PERMANENT as c_char {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!(
                "cannot execute %s on relation \"%s\"",
                c"REPACK (CONCURRENTLY)".as_ptr(),
                RelationGetRelationName(rel)
            ),
            errdetail!("This operation is only supported for permanent relations.")
        );
    }

    /* A materialized view produces no logically decoded changes. */
    if (*(*rel).rd_rel).relkind == RELKIND_MATVIEW as c_char {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!(
                "cannot execute %s on relation \"%s\"",
                c"REPACK (CONCURRENTLY)".as_ptr(),
                RelationGetRelationName(rel)
            ),
            errdetail_relkind_not_supported((*(*rel).rd_rel).relkind)
        );
    }

    /*
     * With NOTHING, WAL does not contain the old tuple; FULL is not yet
     * supported.
     */
    replident = (*(*rel).rd_rel).relreplident;
    if replident == REPLICA_IDENTITY_NOTHING as c_char
        || replident == REPLICA_IDENTITY_FULL as c_char
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!(
                "cannot execute %s on relation \"%s\"",
                c"REPACK (CONCURRENTLY)".as_ptr(),
                RelationGetRelationName(rel)
            ),
            errdetail!(
                "This operation does not support tables with %s.",
                if replident == REPLICA_IDENTITY_NOTHING as c_char {
                    c"REPLICA IDENTITY NOTHING".as_ptr()
                } else {
                    c"REPLICA IDENTITY FULL".as_ptr()
                }
            )
        );
    }

    /*
     * Obtain the replica identity index to use.  If there isn't one, the
     * table cannot be repacked concurrently.  (Replica identity FULL is not
     * supported yet.)
     */
    ident_idx = RelationGetReplicaIndex(rel);
    if !OidIsValid(ident_idx) {
        /* This special case warrants its own error message */
        if OidIsValid((*rel).rd_pkindex) && (*rel).rd_ispkdeferrable {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!(
                    "cannot execute %s on relation \"%s\"",
                    c"REPACK (CONCURRENTLY)".as_ptr(),
                    RelationGetRelationName(rel)
                ),
                errdetail!("This operation does not support deferrable primary keys."),
                errhint!(
                    "Use ALTER TABLE ... REPLICA IDENTITY USING INDEX to designate another index as replica identity."
                )
            );
        }

        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!(
                "cannot execute %s on relation \"%s\"",
                c"REPACK (CONCURRENTLY)".as_ptr(),
                RelationGetRelationName(rel)
            ),
            errdetail!(
                "Relation \"%s\" has no identity index.",
                RelationGetRelationName(rel)
            )
        );
    }

    *ident_idx_p = ident_idx;
}

/*
 * rebuild_relation: rebuild an existing relation in index or physical order
 *
 * OldHeap: table to rebuild.  See cluster_rel() for comments on the required
 * lock strength.
 *
 * index: index to cluster by, or NULL to rewrite in physical order.
 *
 * ident_idx: identity index, to handle replaying of concurrent data changes
 * to the new heap. InvalidOid if there's no CONCURRENTLY option.
 *
 * On entry, heap and index (if one is given) must be open, and the
 * appropriate lock held on them -- AccessExclusiveLock for exclusive
 * processing and ShareUpdateExclusiveLock for concurrent processing.
 *
 * On exit, they are closed, but still locked with AccessExclusiveLock.
 * (The function handles the lock upgrade if 'concurrent' is true.)
 */
unsafe fn rebuild_relation(OldHeap: Relation, index: Relation, verbose: bool, ident_idx: Oid) {
    let tableOid: Oid = RelationGetRelid(OldHeap);
    let accessMethod: Oid = (*(*OldHeap).rd_rel).relam;
    let tableSpace: Oid = (*(*OldHeap).rd_rel).reltablespace;
    let OIDNewHeap: Oid;
    let NewHeap: Relation;
    let relpersistence: c_char;
    /* uninitialized in the C; set by copy_table_data */
    let mut swap_toast_by_content: bool = false;
    let mut frozenXid: TransactionId = InvalidTransactionId;
    let mut cutoffMulti: MultiXactId = InvalidMultiXactId;
    let concurrent: bool = OidIsValid(ident_idx);
    let mut snapshot: Snapshot = null_mut();

    /* #if USE_ASSERT_CHECKING */
    /* declared only in assert-enabled builds in the C */
    let mut lmode: LOCKMODE = 0;

    if ASSERT_CHECKING {
        lmode = RepackLockLevel(concurrent);

        Assert!(CheckRelationLockedByMe(OldHeap, lmode, false));
        Assert!(index.is_null() || CheckRelationLockedByMe(index, lmode, false));
    }
    /* #endif */

    if concurrent {
        /*
         * The worker needs to be member of the locking group we're the leader
         * of. We ought to become the leader before the worker starts. The
         * worker will join the group as soon as it starts.
         *
         * This is to make sure that the deadlock described below is
         * detectable by deadlock.c: if the worker waits for a transaction to
         * complete and we are waiting for the worker output, then effectively
         * we (i.e. this backend) are waiting for that transaction.
         */
        BecomeLockGroupLeader();

        /*
         * If there is a toast table, it must have been locked already.
         * Otherwise we risk it changing underneath us (catastrophic).
         */
        Assert!(
            !OidIsValid((*(*OldHeap).rd_rel).reltoastrelid)
                || CheckRelationOidLockedByMe((*(*OldHeap).rd_rel).reltoastrelid, lmode, false)
        );

        /*
         * Start the worker that decodes data changes applied while we're
         * copying the table contents.
         *
         * Note that the worker has to wait for all transactions with XID
         * already assigned to finish. If some of those transactions is
         * waiting for a lock conflicting with ShareUpdateExclusiveLock on our
         * table or its TOAST relation (e.g. it runs CREATE INDEX), we can end
         * up in a deadlock.
         */
        start_repack_decoding_worker(tableOid);

        /*
         * Wait until the worker has the initial snapshot and retrieve it.
         */
        snapshot = get_initial_snapshot(decoding_worker);

        PushActiveSnapshot(snapshot);
    }

    /* for CLUSTER or REPACK USING INDEX, mark the index as the one to use */
    if !index.is_null() {
        mark_index_clustered(OldHeap, RelationGetRelid(index), true);
    }

    /* Remember info about rel before closing OldHeap */
    relpersistence = (*(*OldHeap).rd_rel).relpersistence;

    /*
     * Create the transient table that will receive the re-ordered data.
     *
     * OldHeap is already locked, so no need to lock it again.  make_new_heap
     * obtains AccessExclusiveLock on the new heap and its toast table.
     */
    OIDNewHeap = make_new_heap(
        tableOid,
        tableSpace,
        accessMethod,
        relpersistence,
        NoLock as LOCKMODE,
    );
    Assert!(CheckRelationOidLockedByMe(
        OIDNewHeap,
        AccessExclusiveLock as LOCKMODE,
        false
    ));
    NewHeap = table_open(OIDNewHeap, NoLock as LOCKMODE);

    /*
     * In concurrent mode, create a copy of the attribute defaults on the temp
     * table, which the executor needs when replaying concurrent data changes.
     */
    if concurrent {
        copy_attribute_defaults(tableOid, OIDNewHeap);
    }

    /* Copy the heap data into the new table in the desired order */
    copy_table_data(
        NewHeap,
        OldHeap,
        index,
        snapshot,
        verbose,
        &raw mut swap_toast_by_content,
        &raw mut frozenXid,
        &raw mut cutoffMulti,
    );

    /* The historic snapshot won't be needed anymore. */
    if !snapshot.is_null() {
        PopActiveSnapshot();
        UpdateActiveSnapshotCommandId();
    }

    if concurrent {
        Assert!(!swap_toast_by_content);

        /*
         * Close the index, but keep the lock. Both heaps will be closed by
         * the following call.
         */
        if !index.is_null() {
            index_close(index, NoLock as LOCKMODE);
        }

        rebuild_relation_finish_concurrent(NewHeap, OldHeap, ident_idx, frozenXid, cutoffMulti);

        pgstat_progress_update_param(
            PROGRESS_REPACK_PHASE as c_int,
            PROGRESS_REPACK_PHASE_FINAL_CLEANUP as int64,
        );
    } else {
        let is_system_catalog: bool = IsSystemRelation(OldHeap);

        /* Close relcache entries, but keep lock until transaction commit */
        table_close(OldHeap, NoLock as LOCKMODE);
        if !index.is_null() {
            index_close(index, NoLock as LOCKMODE);
        }

        /*
         * Close the new relation so it can be dropped as soon as the storage
         * is swapped. The relation is not visible to others, so no need to
         * unlock it explicitly.
         */
        table_close(NewHeap, NoLock as LOCKMODE);

        /*
         * Swap the physical files of the target and transient tables, then
         * rebuild the target's indexes and throw away the transient table.
         */
        finish_heap_swap(
            tableOid,
            OIDNewHeap,
            is_system_catalog,
            swap_toast_by_content,
            false,
            true,
            true, /* reindex */
            frozenXid,
            cutoffMulti,
            relpersistence,
        );
    }
}

/*
 * Create the transient table that will be filled with new data during
 * CLUSTER, ALTER TABLE, and similar operations.  The transient table
 * duplicates the logical structure of the OldHeap; but will have the
 * specified physical storage properties NewTableSpace, NewAccessMethod, and
 * relpersistence.
 *
 * After this, the caller should load the new heap with transferred/modified
 * data, then call finish_heap_swap to complete the operation.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn make_new_heap(
    OIDOldHeap: Oid,
    NewTableSpace: Oid,
    NewAccessMethod: Oid,
    relpersistence: c_char,
    lockmode: LOCKMODE,
) -> Oid {
    pg_func!(make_new_heap);

    let OldHeapDesc: TupleDesc;
    let mut NewHeapName = MaybeUninit::<[c_char; NAMEDATALEN as usize]>::uninit();
    let OIDNewHeap: Oid;
    let toastid: Oid;
    let OldHeap: Relation;
    let mut tuple: HeapTuple;
    let mut reloptions: Datum;
    let mut isNull: bool = false;
    let namespaceid: Oid;

    OldHeap = table_open(OIDOldHeap, lockmode);
    OldHeapDesc = RelationGetDescr(OldHeap);

    /*
     * Note that the NewHeap will not receive any of the defaults or
     * constraints associated with the OldHeap; we don't need 'em, and there's
     * no reason to spend cycles inserting them into the catalogs only to
     * delete them.
     */

    /*
     * But we do want to use reloptions of the old heap for new heap.
     */
    tuple = SearchSysCache1(RELOID, ObjectIdGetDatum(OIDOldHeap));
    if !HeapTupleIsValid(tuple) {
        elog!(ERROR, "cache lookup failed for relation %u", OIDOldHeap);
    }
    reloptions = SysCacheGetAttr(
        RELOID,
        tuple,
        Anum_pg_class_reloptions as AttrNumber,
        &raw mut isNull,
    );
    if isNull {
        reloptions = 0 as Datum;
    }

    if relpersistence == RELPERSISTENCE_TEMP as c_char {
        namespaceid = LookupCreationNamespace(c"pg_temp".as_ptr());
    } else {
        namespaceid = RelationGetNamespace(OldHeap);
    }

    /*
     * Create the new heap, using a temporary name in the same namespace as
     * the existing table.  NOTE: there is some risk of collision with user
     * relnames.  Working around this seems more trouble than it's worth; in
     * particular, we can't create the new heap in a different namespace from
     * the old, or we will have problems with the TEMP status of temp tables.
     *
     * Note: the new heap is not a shared relation, even if we are rebuilding
     * a shared rel.  However, we do make the new heap mapped if the source is
     * mapped.  This simplifies swap_relation_files, and is absolutely
     * necessary for rebuilding pg_class, for reasons explained there.
     */
    snprintf!(
        NewHeapName.as_mut_ptr().cast::<c_char>(),
        size_of::<[c_char; NAMEDATALEN as usize]>(),
        "pg_temp_%u",
        OIDOldHeap
    );

    OIDNewHeap = heap_create_with_catalog(
        NewHeapName.as_ptr().cast::<c_char>(),
        namespaceid,
        NewTableSpace,
        InvalidOid,
        InvalidOid,
        InvalidOid,
        (*(*OldHeap).rd_rel).relowner,
        NewAccessMethod,
        OldHeapDesc,
        NIL,
        RELKIND_RELATION as c_char,
        relpersistence,
        false,
        RelationIsMapped(OldHeap),
        ONCOMMIT_NOOP,
        reloptions,
        false,
        true,
        true,
        OIDOldHeap,
        null_mut(),
    );
    Assert!(OIDNewHeap != InvalidOid);

    ReleaseSysCache(tuple);

    /*
     * Advance command counter so that the newly-created relation's catalog
     * tuples will be visible to table_open.
     */
    CommandCounterIncrement();

    /*
     * If necessary, create a TOAST table for the new relation.
     *
     * If the relation doesn't have a TOAST table already, we can't need one
     * for the new relation.  The other way around is possible though: if some
     * wide columns have been dropped, NewHeapCreateToastTable can decide that
     * no TOAST table is needed for the new table.
     *
     * Note that NewHeapCreateToastTable ends with CommandCounterIncrement, so
     * that the TOAST table will be visible for insertion.
     */
    toastid = (*(*OldHeap).rd_rel).reltoastrelid;
    if OidIsValid(toastid) {
        /* keep the existing toast table's reloptions, if any */
        tuple = SearchSysCache1(RELOID, ObjectIdGetDatum(toastid));
        if !HeapTupleIsValid(tuple) {
            elog!(ERROR, "cache lookup failed for relation %u", toastid);
        }
        reloptions = SysCacheGetAttr(
            RELOID,
            tuple,
            Anum_pg_class_reloptions as AttrNumber,
            &raw mut isNull,
        );
        if isNull {
            reloptions = 0 as Datum;
        }

        NewHeapCreateToastTable(OIDNewHeap, reloptions, lockmode, toastid);

        ReleaseSysCache(tuple);
    }

    table_close(OldHeap, NoLock as LOCKMODE);

    OIDNewHeap
}

/*
 * Do the physical copying of table data.
 *
 * 'snapshot' and 'decoding_ctx': see table_relation_copy_for_cluster(). Pass
 * iff concurrent processing is required.
 *
 * There are three output parameters:
 * *pSwapToastByContent is set true if toast tables must be swapped by content.
 * *pFreezeXid receives the TransactionId used as freeze cutoff point.
 * *pCutoffMulti receives the MultiXactId used as a cutoff point.
 */
#[allow(clippy::too_many_arguments)]
unsafe fn copy_table_data(
    NewHeap: Relation,
    OldHeap: Relation,
    OldIndex: Relation,
    snapshot: Snapshot,
    verbose: bool,
    pSwapToastByContent: *mut bool,
    pFreezeXid: *mut TransactionId,
    pCutoffMulti: *mut MultiXactId,
) {
    pg_func!(copy_table_data);

    let relRelation: Relation;
    let reltup: HeapTuple;
    let relform: Form_pg_class;
    let oldTupDesc: TupleDesc; /* PG_USED_FOR_ASSERTS_ONLY */
    let newTupDesc: TupleDesc; /* PG_USED_FOR_ASSERTS_ONLY */
    let mut params = MaybeUninit::<VacuumParams>::uninit();
    let mut cutoffs = MaybeUninit::<VacuumCutoffs>::uninit();
    let use_sort: bool;
    let mut num_tuples: f64 = 0.0;
    let mut tups_vacuumed: f64 = 0.0;
    let mut tups_recently_dead: f64 = 0.0;
    let num_pages: BlockNumber;
    let elevel: c_int = if verbose { INFO } else { DEBUG2 };
    let mut ru0 = MaybeUninit::<PGRUsage>::uninit();
    let nspname: *mut c_char;
    let concurrent: bool = !snapshot.is_null();
    let lmode: LOCKMODE;

    lmode = RepackLockLevel(concurrent);

    pg_rusage_init(ru0.as_mut_ptr());

    /* Store a copy of the namespace name for logging purposes */
    nspname = get_namespace_name(RelationGetNamespace(OldHeap));

    /*
     * Their tuple descriptors should be exactly alike, but here we only need
     * assume that they have the same number of columns.
     */
    oldTupDesc = RelationGetDescr(OldHeap);
    newTupDesc = RelationGetDescr(NewHeap);
    Assert!((*newTupDesc).natts == (*oldTupDesc).natts);

    /*
     * If the OldHeap has a toast table, get lock on the toast table to keep
     * it from being vacuumed.  This is needed because autovacuum processes
     * toast tables independently of their main tables, with no lock on the
     * latter.  If an autovacuum were to start on the toast table after we
     * compute our OldestXmin below, it would use a later OldestXmin, and then
     * possibly remove as DEAD toast tuples belonging to main tuples we think
     * are only RECENTLY_DEAD.  Then we'd fail while trying to copy those
     * tuples.
     *
     * We don't need to open the toast relation here, just lock it.  The lock
     * will be held till end of transaction.
     *
     * Concurrent repack must hold this lock already; see cluster_rel().
     */
    if (*(*OldHeap).rd_rel).reltoastrelid != 0 {
        if !concurrent {
            LockRelationOid((*(*OldHeap).rd_rel).reltoastrelid, lmode);
        } else {
            Assert!(CheckRelationOidLockedByMe(
                (*(*OldHeap).rd_rel).reltoastrelid,
                lmode,
                false
            ));
        }
    }

    /*
     * If both tables have TOAST tables, perform toast swap by content.  It is
     * possible that the old table has a toast table but the new one doesn't,
     * if toastable columns have been dropped.  In that case we have to do
     * swap by links.  This is okay because swap by content is only essential
     * for system catalogs, and we don't support schema changes for them.
     */
    if (*(*OldHeap).rd_rel).reltoastrelid != 0
        && (*(*NewHeap).rd_rel).reltoastrelid != 0
        && !concurrent
    {
        *pSwapToastByContent = true;

        /*
         * When doing swap by content, any toast pointers written into NewHeap
         * must use the old toast table's OID, because that's where the toast
         * data will eventually be found.  Set this up by setting rd_toastoid.
         * This also tells toast_save_datum() to preserve the toast value
         * OIDs, which we want so as not to invalidate toast pointers in
         * system catalog caches, and to avoid making multiple copies of a
         * single toast value.
         *
         * Note that we must hold NewHeap open until we are done writing data,
         * since the relcache will not guarantee to remember this setting once
         * the relation is closed.  Also, this technique depends on the fact
         * that no one will try to read from the NewHeap until after we've
         * finished writing it and swapping the rels --- otherwise they could
         * follow the toast pointers to the wrong place.  (It would actually
         * work for values copied over from the old toast table, but not for
         * any values that we toast which were previously not toasted.)
         *
         * This would not work with CONCURRENTLY because we may need to delete
         * TOASTed tuples from the new heap. With this hack, we'd delete them
         * from the old heap.
         */
        (*NewHeap).rd_toastoid = (*(*OldHeap).rd_rel).reltoastrelid;
    } else {
        *pSwapToastByContent = false;
    }

    /*
     * Compute xids used to freeze and weed out dead tuples and multixacts.
     * Since we're going to rewrite the whole table anyway, there's no reason
     * not to be aggressive about this.
     */
    memset(
        params.as_mut_ptr().cast::<c_void>(),
        0,
        size_of::<VacuumParams>(),
    );
    vacuum_get_cutoffs(OldHeap, params.as_ptr(), cutoffs.as_mut_ptr());

    /*
     * FreezeXid will become the table's new relfrozenxid, and that mustn't go
     * backwards, so take the max.
     */
    {
        let relfrozenxid: TransactionId = (*(*OldHeap).rd_rel).relfrozenxid;

        if TransactionIdIsValid(relfrozenxid)
            && TransactionIdPrecedes((*cutoffs.as_ptr()).FreezeLimit, relfrozenxid)
        {
            (*cutoffs.as_mut_ptr()).FreezeLimit = relfrozenxid;
        }
    }

    /*
     * MultiXactCutoff, similarly, shouldn't go backwards either.
     */
    {
        let relminmxid: MultiXactId = (*(*OldHeap).rd_rel).relminmxid;

        if MultiXactIdIsValid(relminmxid)
            && MultiXactIdPrecedes((*cutoffs.as_ptr()).MultiXactCutoff, relminmxid)
        {
            (*cutoffs.as_mut_ptr()).MultiXactCutoff = relminmxid;
        }
    }

    /*
     * Decide whether to use an indexscan or seqscan-and-optional-sort to scan
     * the OldHeap.  If the index is a btree, ask the planner to choose via
     * normal path cost comparison.
     *
     * The underlying tuplesort.c code doesn't support AMs other than btree,
     * so we must always use a normal indexscan if a non-btree index is
     * specified -- or an unsorted seqscan if no index is given.
     */
    if !OldIndex.is_null() && (*(*OldIndex).rd_rel).relam == BTREE_AM_OID as Oid {
        use_sort = plan_cluster_use_sort(RelationGetRelid(OldHeap), RelationGetRelid(OldIndex));
    } else {
        use_sort = false;
    }

    /* Log what we're doing */
    if !OldIndex.is_null() && !use_sort {
        ereport!(
            elevel,
            errmsg!(
                "repacking \"%s.%s\" using index scan on \"%s\"",
                nspname,
                RelationGetRelationName(OldHeap),
                RelationGetRelationName(OldIndex)
            )
        );
    } else if use_sort {
        ereport!(
            elevel,
            errmsg!(
                "repacking \"%s.%s\" using sequential scan and sort",
                nspname,
                RelationGetRelationName(OldHeap)
            )
        );
    } else {
        ereport!(
            elevel,
            errmsg!(
                "repacking \"%s.%s\" in physical order",
                nspname,
                RelationGetRelationName(OldHeap)
            )
        );
    }

    /*
     * Hand off the actual copying to AM specific function, the generic code
     * cannot know how to deal with visibility across AMs. Note that this
     * routine is allowed to set FreezeXid / MultiXactCutoff to different
     * values (e.g. because the AM doesn't use freezing).
     */
    table_relation_copy_for_cluster(
        OldHeap,
        NewHeap,
        OldIndex,
        use_sort,
        (*cutoffs.as_ptr()).OldestXmin,
        snapshot,
        &raw mut (*cutoffs.as_mut_ptr()).FreezeLimit,
        &raw mut (*cutoffs.as_mut_ptr()).MultiXactCutoff,
        &raw mut num_tuples,
        &raw mut tups_vacuumed,
        &raw mut tups_recently_dead,
    );

    /* return selected values to caller, get set as relfrozenxid/minmxid */
    *pFreezeXid = (*cutoffs.as_ptr()).FreezeLimit;
    *pCutoffMulti = (*cutoffs.as_ptr()).MultiXactCutoff;

    /*
     * Reset rd_toastoid just to be tidy --- it shouldn't be looked at again.
     * In the CONCURRENTLY case, we need to set it again before applying the
     * concurrent changes.
     */
    (*NewHeap).rd_toastoid = InvalidOid;

    num_pages = RelationGetNumberOfBlocks(NewHeap);

    /* Log what we did */
    ereport!(
        elevel,
        errmsg!(
            "\"%s.%s\": found %.0f removable, %.0f nonremovable row versions in %u pages",
            nspname,
            RelationGetRelationName(OldHeap),
            tups_vacuumed,
            num_tuples,
            RelationGetNumberOfBlocks(OldHeap)
        ),
        errdetail!(
            "%.0f dead row versions cannot be removed yet.\n%s.",
            tups_recently_dead,
            pg_rusage_show(ru0.as_ptr())
        )
    );

    /* Update pg_class to reflect the correct values of pages and tuples. */
    relRelation = table_open(RelationRelationId as Oid, RowExclusiveLock as LOCKMODE);

    reltup = SearchSysCacheCopy1(RELOID, ObjectIdGetDatum(RelationGetRelid(NewHeap)));
    if !HeapTupleIsValid(reltup) {
        elog!(
            ERROR,
            "cache lookup failed for relation %u",
            RelationGetRelid(NewHeap)
        );
    }
    relform = GETSTRUCT(reltup) as Form_pg_class;

    (*relform).relpages = num_pages as int32;
    (*relform).reltuples = num_tuples as float4;

    /* Don't update the stats for pg_class.  See swap_relation_files. */
    if RelationGetRelid(OldHeap) != RelationRelationId as Oid {
        CatalogTupleUpdate(relRelation, &raw mut (*reltup).t_self, reltup);
    } else {
        CacheInvalidateRelcacheByTuple(reltup);
    }

    /* Clean up. */
    heap_freetuple(reltup);
    table_close(relRelation, RowExclusiveLock as LOCKMODE);

    /* Make the update visible */
    CommandCounterIncrement();
}

/*
 * Swap the physical files of two given relations.
 *
 * We swap the physical identity (reltablespace, relfilenumber) while keeping
 * the same logical identities of the two relations.  relpersistence is also
 * swapped, which is critical since it determines where buffers live for each
 * relation.
 *
 * We can swap associated TOAST data in either of two ways: recursively swap
 * the physical content of the toast tables (and their indexes), or swap the
 * TOAST links in the given relations' pg_class entries.  The former is needed
 * to manage rewrites of shared catalogs (where we cannot change the pg_class
 * links) while the latter is the only way to handle cases in which a toast
 * table is added or removed altogether.
 *
 * Additionally, the first relation is marked with relfrozenxid set to
 * frozenXid.  It seems a bit ugly to have this here, but the caller would
 * have to do it anyway, so having it here saves a heap_update.  Note: in
 * the swap-toast-links case, we assume we don't need to change the toast
 * table's relfrozenxid: the new version of the toast table should already
 * have relfrozenxid set to RecentXmin, which is good enough.
 *
 * Lastly, if r2 and its toast table and toast index (if any) are mapped,
 * their OIDs are emitted into mapped_tables[].  This is hacky but beats
 * having to look the information up again later in finish_heap_swap.
 */
#[allow(clippy::too_many_arguments)]
unsafe fn swap_relation_files(
    r1: Oid,
    r2: Oid,
    target_is_pg_class: bool,
    swap_toast_by_content: bool,
    is_internal: bool,
    frozenXid: TransactionId,
    cutoffMulti: MultiXactId,
    mut mapped_tables: *mut Oid,
) {
    pg_func!(swap_relation_files);

    let relRelation: Relation;
    let reltup1: HeapTuple;
    let reltup2: HeapTuple;
    let relform1: Form_pg_class;
    let relform2: Form_pg_class;
    let mut relfilenumber1: RelFileNumber;
    let mut relfilenumber2: RelFileNumber;
    let mut swaptemp: RelFileNumber;
    let swptmpchr: c_char;
    let relam1: Oid;
    let relam2: Oid;

    /* We need writable copies of both pg_class tuples. */
    relRelation = table_open(RelationRelationId as Oid, RowExclusiveLock as LOCKMODE);

    reltup1 = SearchSysCacheCopy1(RELOID, ObjectIdGetDatum(r1));
    if !HeapTupleIsValid(reltup1) {
        elog!(ERROR, "cache lookup failed for relation %u", r1);
    }
    relform1 = GETSTRUCT(reltup1) as Form_pg_class;

    reltup2 = SearchSysCacheCopy1(RELOID, ObjectIdGetDatum(r2));
    if !HeapTupleIsValid(reltup2) {
        elog!(ERROR, "cache lookup failed for relation %u", r2);
    }
    relform2 = GETSTRUCT(reltup2) as Form_pg_class;

    relfilenumber1 = (*relform1).relfilenode;
    relfilenumber2 = (*relform2).relfilenode;
    relam1 = (*relform1).relam;
    relam2 = (*relform2).relam;

    if RelFileNumberIsValid(relfilenumber1) && RelFileNumberIsValid(relfilenumber2) {
        /*
         * Normal non-mapped relations: swap relfilenumbers, reltablespaces,
         * relpersistence
         */
        Assert!(!target_is_pg_class);

        swaptemp = (*relform1).relfilenode;
        (*relform1).relfilenode = (*relform2).relfilenode;
        (*relform2).relfilenode = swaptemp;

        swaptemp = (*relform1).reltablespace;
        (*relform1).reltablespace = (*relform2).reltablespace;
        (*relform2).reltablespace = swaptemp;

        swaptemp = (*relform1).relam;
        (*relform1).relam = (*relform2).relam;
        (*relform2).relam = swaptemp;

        swptmpchr = (*relform1).relpersistence;
        (*relform1).relpersistence = (*relform2).relpersistence;
        (*relform2).relpersistence = swptmpchr;

        /* Also swap toast links, if we're swapping by links */
        if !swap_toast_by_content {
            swaptemp = (*relform1).reltoastrelid;
            (*relform1).reltoastrelid = (*relform2).reltoastrelid;
            (*relform2).reltoastrelid = swaptemp;
        }
    } else {
        /*
         * Mapped-relation case.  Here we have to swap the relation mappings
         * instead of modifying the pg_class columns.  Both must be mapped.
         */
        if RelFileNumberIsValid(relfilenumber1) || RelFileNumberIsValid(relfilenumber2) {
            elog!(
                ERROR,
                "cannot swap mapped relation \"%s\" with non-mapped relation",
                NameStr(&raw const (*relform1).relname)
            );
        }

        /*
         * We can't change the tablespace nor persistence of a mapped rel, and
         * we can't handle toast link swapping for one either, because we must
         * not apply any critical changes to its pg_class row.  These cases
         * should be prevented by upstream permissions tests, so these checks
         * are non-user-facing emergency backstop.
         */
        if (*relform1).reltablespace != (*relform2).reltablespace {
            elog!(
                ERROR,
                "cannot change tablespace of mapped relation \"%s\"",
                NameStr(&raw const (*relform1).relname)
            );
        }
        if (*relform1).relpersistence != (*relform2).relpersistence {
            elog!(
                ERROR,
                "cannot change persistence of mapped relation \"%s\"",
                NameStr(&raw const (*relform1).relname)
            );
        }
        if (*relform1).relam != (*relform2).relam {
            elog!(
                ERROR,
                "cannot change access method of mapped relation \"%s\"",
                NameStr(&raw const (*relform1).relname)
            );
        }
        if !swap_toast_by_content
            && ((*relform1).reltoastrelid != 0 || (*relform2).reltoastrelid != 0)
        {
            elog!(
                ERROR,
                "cannot swap toast by links for mapped relation \"%s\"",
                NameStr(&raw const (*relform1).relname)
            );
        }

        /*
         * Fetch the mappings --- shouldn't fail, but be paranoid
         */
        relfilenumber1 = RelationMapOidToFilenumber(r1, (*relform1).relisshared);
        if !RelFileNumberIsValid(relfilenumber1) {
            elog!(
                ERROR,
                "could not find relation mapping for relation \"%s\", OID %u",
                NameStr(&raw const (*relform1).relname),
                r1
            );
        }
        relfilenumber2 = RelationMapOidToFilenumber(r2, (*relform2).relisshared);
        if !RelFileNumberIsValid(relfilenumber2) {
            elog!(
                ERROR,
                "could not find relation mapping for relation \"%s\", OID %u",
                NameStr(&raw const (*relform2).relname),
                r2
            );
        }

        /*
         * Send replacement mappings to relmapper.  Note these won't actually
         * take effect until CommandCounterIncrement.
         */
        RelationMapUpdateMap(r1, relfilenumber2, (*relform1).relisshared, false);
        RelationMapUpdateMap(r2, relfilenumber1, (*relform2).relisshared, false);

        /* Pass OIDs of mapped r2 tables back to caller */
        /* *mapped_tables++ = r2; */
        *mapped_tables = r2;
        mapped_tables = mapped_tables.add(1);
    }

    /*
     * Recognize that rel1's relfilenumber (swapped from rel2) is new in this
     * subtransaction. The rel2 storage (swapped from rel1) may or may not be
     * new.
     */
    {
        let rel1: Relation;
        let rel2: Relation;

        rel1 = relation_open(r1, NoLock as LOCKMODE);
        rel2 = relation_open(r2, NoLock as LOCKMODE);
        (*rel2).rd_createSubid = (*rel1).rd_createSubid;
        (*rel2).rd_newRelfilelocatorSubid = (*rel1).rd_newRelfilelocatorSubid;
        (*rel2).rd_firstRelfilelocatorSubid = (*rel1).rd_firstRelfilelocatorSubid;
        RelationAssumeNewRelfilelocator(rel1);
        relation_close(rel1, NoLock as LOCKMODE);
        relation_close(rel2, NoLock as LOCKMODE);
    }

    /*
     * In the case of a shared catalog, these next few steps will only affect
     * our own database's pg_class row; but that's okay, because they are all
     * noncritical updates.  That's also an important fact for the case of a
     * mapped catalog, because it's possible that we'll commit the map change
     * and then fail to commit the pg_class update.
     */

    /* set rel1's frozen Xid and minimum MultiXid */
    if (*relform1).relkind != RELKIND_INDEX as c_char {
        Assert!(!TransactionIdIsValid(frozenXid) || TransactionIdIsNormal(frozenXid));
        (*relform1).relfrozenxid = frozenXid;
        (*relform1).relminmxid = cutoffMulti;
    }

    /* swap size statistics too, since new rel has freshly-updated stats */
    {
        let swap_pages: int32;
        let swap_tuples: float4;
        let swap_allvisible: int32;
        let swap_allfrozen: int32;

        swap_pages = (*relform1).relpages;
        (*relform1).relpages = (*relform2).relpages;
        (*relform2).relpages = swap_pages;

        swap_tuples = (*relform1).reltuples;
        (*relform1).reltuples = (*relform2).reltuples;
        (*relform2).reltuples = swap_tuples;

        swap_allvisible = (*relform1).relallvisible;
        (*relform1).relallvisible = (*relform2).relallvisible;
        (*relform2).relallvisible = swap_allvisible;

        swap_allfrozen = (*relform1).relallfrozen;
        (*relform1).relallfrozen = (*relform2).relallfrozen;
        (*relform2).relallfrozen = swap_allfrozen;
    }

    /*
     * Update the tuples in pg_class --- unless the target relation of the
     * swap is pg_class itself.  In that case, there is zero point in making
     * changes because we'd be updating the old data that we're about to throw
     * away.  Because the real work being done here for a mapped relation is
     * just to change the relation map settings, it's all right to not update
     * the pg_class rows in this case. The most important changes will instead
     * performed later, in finish_heap_swap() itself.
     */
    if !target_is_pg_class {
        let indstate: CatalogIndexState;

        indstate = CatalogOpenIndexes(relRelation);
        CatalogTupleUpdateWithInfo(relRelation, &raw mut (*reltup1).t_self, reltup1, indstate);
        CatalogTupleUpdateWithInfo(relRelation, &raw mut (*reltup2).t_self, reltup2, indstate);
        CatalogCloseIndexes(indstate);
    } else {
        /* no update ... but we do still need relcache inval */
        CacheInvalidateRelcacheByTuple(reltup1);
        CacheInvalidateRelcacheByTuple(reltup2);
    }

    /*
     * Now that pg_class has been updated with its relevant information for
     * the swap, update the dependency of the relations to point to their new
     * table AM, if it has changed.
     */
    if relam1 != relam2 {
        if changeDependencyFor(
            RelationRelationId as Oid,
            r1,
            AccessMethodRelationId as Oid,
            relam1,
            relam2,
        ) != 1
        {
            elog!(
                ERROR,
                "could not change access method dependency for relation \"%s.%s\"",
                get_namespace_name(get_rel_namespace(r1)),
                get_rel_name(r1)
            );
        }
        if changeDependencyFor(
            RelationRelationId as Oid,
            r2,
            AccessMethodRelationId as Oid,
            relam2,
            relam1,
        ) != 1
        {
            elog!(
                ERROR,
                "could not change access method dependency for relation \"%s.%s\"",
                get_namespace_name(get_rel_namespace(r2)),
                get_rel_name(r2)
            );
        }
    }

    /*
     * Post alter hook for modified relations. The change to r2 is always
     * internal, but r1 depends on the invocation context.
     */
    InvokeObjectPostAlterHookArg(RelationRelationId as Oid, r1, 0, InvalidOid, is_internal);
    InvokeObjectPostAlterHookArg(RelationRelationId as Oid, r2, 0, InvalidOid, true);

    /*
     * If we have toast tables associated with the relations being swapped,
     * deal with them too.
     */
    if (*relform1).reltoastrelid != 0 || (*relform2).reltoastrelid != 0 {
        if swap_toast_by_content {
            if (*relform1).reltoastrelid != 0 && (*relform2).reltoastrelid != 0 {
                /* Recursively swap the contents of the toast tables */
                swap_relation_files(
                    (*relform1).reltoastrelid,
                    (*relform2).reltoastrelid,
                    target_is_pg_class,
                    swap_toast_by_content,
                    is_internal,
                    frozenXid,
                    cutoffMulti,
                    mapped_tables,
                );
            } else {
                /* caller messed up */
                elog!(
                    ERROR,
                    "cannot swap toast files by content when there's only one"
                );
            }
        } else {
            /*
             * We swapped the ownership links, so we need to change dependency
             * data to match.
             *
             * NOTE: it is possible that only one table has a toast table.
             *
             * NOTE: at present, a TOAST table's only dependency is the one on
             * its owning table.  If more are ever created, we'd need to use
             * something more selective than deleteDependencyRecordsFor() to
             * get rid of just the link we want.
             */
            /* uninitialized in the C */
            let mut baseobject: ObjectAddress = ObjectAddress {
                classId: 0,
                objectId: 0,
                objectSubId: 0,
            };
            /* uninitialized in the C */
            let mut toastobject: ObjectAddress = ObjectAddress {
                classId: 0,
                objectId: 0,
                objectSubId: 0,
            };
            let mut count: c_long;

            /*
             * We disallow this case for system catalogs, to avoid the
             * possibility that the catalog we're rebuilding is one of the
             * ones the dependency changes would change.  It's too late to be
             * making any data changes to the target catalog.
             */
            if IsSystemClass(r1, relform1) {
                elog!(
                    ERROR,
                    "cannot swap toast files by links for system catalogs"
                );
            }

            /* Delete old dependencies */
            if (*relform1).reltoastrelid != 0 {
                count = deleteDependencyRecordsFor(
                    RelationRelationId as Oid,
                    (*relform1).reltoastrelid,
                    false,
                );
                if count != 1 {
                    elog!(
                        ERROR,
                        "expected one dependency record for TOAST table, found %ld",
                        count
                    );
                }
            }
            if (*relform2).reltoastrelid != 0 {
                count = deleteDependencyRecordsFor(
                    RelationRelationId as Oid,
                    (*relform2).reltoastrelid,
                    false,
                );
                if count != 1 {
                    elog!(
                        ERROR,
                        "expected one dependency record for TOAST table, found %ld",
                        count
                    );
                }
            }

            /* Register new dependencies */
            baseobject.classId = RelationRelationId as Oid;
            baseobject.objectSubId = 0;
            toastobject.classId = RelationRelationId as Oid;
            toastobject.objectSubId = 0;

            if (*relform1).reltoastrelid != 0 {
                baseobject.objectId = r1;
                toastobject.objectId = (*relform1).reltoastrelid;
                recordDependencyOn(
                    &raw const toastobject,
                    &raw const baseobject,
                    DEPENDENCY_INTERNAL,
                );
            }

            if (*relform2).reltoastrelid != 0 {
                baseobject.objectId = r2;
                toastobject.objectId = (*relform2).reltoastrelid;
                recordDependencyOn(
                    &raw const toastobject,
                    &raw const baseobject,
                    DEPENDENCY_INTERNAL,
                );
            }
        }
    }

    /*
     * If we're swapping two toast tables by content, do the same for their
     * valid index. The swap can actually be safely done only if the relations
     * have indexes.
     */
    if swap_toast_by_content
        && (*relform1).relkind == RELKIND_TOASTVALUE as c_char
        && (*relform2).relkind == RELKIND_TOASTVALUE as c_char
    {
        let toastIndex1: Oid;
        let toastIndex2: Oid;

        /* Get valid index for each relation */
        toastIndex1 = toast_get_valid_index(r1, AccessExclusiveLock as LOCKMODE);
        toastIndex2 = toast_get_valid_index(r2, AccessExclusiveLock as LOCKMODE);

        swap_relation_files(
            toastIndex1,
            toastIndex2,
            target_is_pg_class,
            swap_toast_by_content,
            is_internal,
            InvalidTransactionId,
            InvalidMultiXactId,
            mapped_tables,
        );
    }

    /* Clean up. */
    heap_freetuple(reltup1);
    heap_freetuple(reltup2);

    table_close(relRelation, RowExclusiveLock as LOCKMODE);
}

/*
 * Remove the transient table that was built by make_new_heap, and finish
 * cleaning up (including rebuilding all indexes on the old heap).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn finish_heap_swap(
    OIDOldHeap: Oid,
    OIDNewHeap: Oid,
    is_system_catalog: bool,
    swap_toast_by_content: bool,
    check_constraints: bool,
    is_internal: bool,
    reindex: bool,
    frozenXid: TransactionId,
    cutoffMulti: MultiXactId,
    newrelpersistence: c_char,
) {
    pg_func!(finish_heap_swap);

    let mut object = MaybeUninit::<ObjectAddress>::uninit();
    let mut mapped_tables = MaybeUninit::<[Oid; 4]>::uninit();
    let mut i: c_int;

    /* Report that we are now swapping relation files */
    pgstat_progress_update_param(
        PROGRESS_REPACK_PHASE as c_int,
        PROGRESS_REPACK_PHASE_SWAP_REL_FILES as int64,
    );

    /* Zero out possible results from swapped_relation_files */
    memset(
        mapped_tables.as_mut_ptr().cast::<c_void>(),
        0,
        size_of::<[Oid; 4]>(),
    );

    /*
     * Swap the contents of the heap relations (including any toast tables).
     * Also set old heap's relfrozenxid to frozenXid.
     */
    swap_relation_files(
        OIDOldHeap,
        OIDNewHeap,
        OIDOldHeap == RelationRelationId as Oid,
        swap_toast_by_content,
        is_internal,
        frozenXid,
        cutoffMulti,
        mapped_tables.as_mut_ptr().cast::<Oid>(),
    );

    /*
     * If it's a system catalog, queue a sinval message to flush all catcaches
     * on the catalog when we reach CommandCounterIncrement.
     */
    if is_system_catalog {
        CacheInvalidateCatalog(OIDOldHeap);
    }

    if reindex {
        let mut reindex_flags: c_int;
        let reindex_params: ReindexParams = ReindexParams {
            options: 0,
            tablespaceOid: 0,
        };

        /*
         * Rebuild each index on the relation (but not the toast table, which
         * is all-new at this point).  It is important to do this before the
         * DROP step because if we are processing a system catalog that will
         * be used during DROP, we want to have its indexes available.  There
         * is no advantage to the other order anyway because this is all
         * transactional, so no chance to reclaim disk space before commit. We
         * do not need a final CommandCounterIncrement() because
         * reindex_relation does it.
         *
         * Note: because index_build is called via reindex_relation, it will
         * never set indcheckxmin true for the indexes.  This is OK even
         * though in some sense we are building new indexes rather than
         * rebuilding existing ones, because the new heap won't contain any
         * HOT chains at all, let alone broken ones, so it can't be necessary
         * to set indcheckxmin.
         */
        reindex_flags = REINDEX_REL_SUPPRESS_INDEX_USE as c_int;
        if check_constraints {
            reindex_flags |= REINDEX_REL_CHECK_CONSTRAINTS as c_int;
        }

        /*
         * Ensure that the indexes have the same persistence as the parent
         * relation.
         */
        if newrelpersistence == RELPERSISTENCE_UNLOGGED as c_char {
            reindex_flags |= REINDEX_REL_FORCE_INDEXES_UNLOGGED as c_int;
        } else if newrelpersistence == RELPERSISTENCE_PERMANENT as c_char {
            reindex_flags |= REINDEX_REL_FORCE_INDEXES_PERMANENT as c_int;
        }

        /* Report that we are now reindexing relations */
        pgstat_progress_update_param(
            PROGRESS_REPACK_PHASE as c_int,
            PROGRESS_REPACK_PHASE_REBUILD_INDEX as int64,
        );

        reindex_relation(null(), OIDOldHeap, reindex_flags, &raw const reindex_params);
    }

    /* Report that we are now doing clean up */
    pgstat_progress_update_param(
        PROGRESS_REPACK_PHASE as c_int,
        PROGRESS_REPACK_PHASE_FINAL_CLEANUP as int64,
    );

    /*
     * If the relation being rebuilt is pg_class, swap_relation_files()
     * couldn't update pg_class's own pg_class entry (check comments in
     * swap_relation_files()), thus relfrozenxid was not updated. That's
     * annoying because a potential reason for doing a VACUUM FULL is a
     * imminent or actual anti-wraparound shutdown.  So, now that we can
     * access the new relation using its indices, update relfrozenxid.
     * pg_class doesn't have a toast relation, so we don't need to update the
     * corresponding toast relation. Not that there's little point moving all
     * relfrozenxid updates here since swap_relation_files() needs to write to
     * pg_class for non-mapped relations anyway.
     */
    if OIDOldHeap == RelationRelationId as Oid {
        let relRelation: Relation;
        let reltup: HeapTuple;
        let relform: Form_pg_class;

        relRelation = table_open(RelationRelationId as Oid, RowExclusiveLock as LOCKMODE);

        reltup = SearchSysCacheCopy1(RELOID, ObjectIdGetDatum(OIDOldHeap));
        if !HeapTupleIsValid(reltup) {
            elog!(ERROR, "cache lookup failed for relation %u", OIDOldHeap);
        }
        relform = GETSTRUCT(reltup) as Form_pg_class;

        (*relform).relfrozenxid = frozenXid;
        (*relform).relminmxid = cutoffMulti;

        CatalogTupleUpdate(relRelation, &raw mut (*reltup).t_self, reltup);

        table_close(relRelation, RowExclusiveLock as LOCKMODE);
    }

    /* Destroy new heap with old filenumber */
    (*object.as_mut_ptr()).classId = RelationRelationId as Oid;
    (*object.as_mut_ptr()).objectId = OIDNewHeap;
    (*object.as_mut_ptr()).objectSubId = 0;

    if !reindex {
        /*
         * Make sure the changes in pg_class are visible. This is especially
         * important if !swap_toast_by_content, so that the correct TOAST
         * relation is dropped. (reindex_relation() above did not help in this
         * case))
         */
        CommandCounterIncrement();
    }

    /*
     * The new relation is local to our transaction and we know nothing
     * depends on it, so DROP_RESTRICT should be OK.
     */
    performDeletion(
        object.as_ptr(),
        DROP_RESTRICT,
        PERFORM_DELETION_INTERNAL as c_int,
    );

    /* performDeletion does CommandCounterIncrement at end */

    /*
     * Now we must remove any relation mapping entries that we set up for the
     * transient table, as well as its toast table and toast index if any. If
     * we fail to do this before commit, the relmapper will complain about new
     * permanent map entries being added post-bootstrap.
     *
     * (mapped_tables[i] is read through a pointer, as the C does: at most
     * three entries are ever set, so the fourth stops the loop.)
     */
    i = 0;
    while OidIsValid(*mapped_tables.as_ptr().cast::<Oid>().offset(i as isize)) {
        RelationMapRemoveMapping(*mapped_tables.as_ptr().cast::<Oid>().offset(i as isize));
        i += 1;
    }

    /*
     * At this point, everything is kosher except that, if we did toast swap
     * by links, the toast table's name corresponds to the transient table.
     * The name is irrelevant to the backend because it's referenced by OID,
     * but users looking at the catalogs could be confused.  Rename it to
     * prevent this problem.
     *
     * Note no lock required on the relation, because we already hold an
     * exclusive lock on it.
     */
    if !swap_toast_by_content {
        let newrel: Relation;

        newrel = table_open(OIDOldHeap, NoLock as LOCKMODE);
        if OidIsValid((*(*newrel).rd_rel).reltoastrelid) {
            let toastidx: Oid;
            let mut NewToastName = MaybeUninit::<[c_char; NAMEDATALEN as usize]>::uninit();

            /* Get the associated valid index to be renamed */
            toastidx = toast_get_valid_index(
                (*(*newrel).rd_rel).reltoastrelid,
                AccessExclusiveLock as LOCKMODE,
            );

            /* rename the toast table ... */
            snprintf!(
                NewToastName.as_mut_ptr().cast::<c_char>(),
                NAMEDATALEN as usize,
                "pg_toast_%u",
                OIDOldHeap
            );
            RenameRelationInternal(
                (*(*newrel).rd_rel).reltoastrelid,
                NewToastName.as_ptr().cast::<c_char>(),
                true,
                false,
            );

            /* ... and its valid index too. */
            snprintf!(
                NewToastName.as_mut_ptr().cast::<c_char>(),
                NAMEDATALEN as usize,
                "pg_toast_%u_index",
                OIDOldHeap
            );

            RenameRelationInternal(toastidx, NewToastName.as_ptr().cast::<c_char>(), true, true);

            /*
             * Reset the relrewrite for the toast. The command-counter
             * increment is required here as we are about to update the tuple
             * that is updated as part of RenameRelationInternal.
             */
            CommandCounterIncrement();
            ResetRelRewrite((*(*newrel).rd_rel).reltoastrelid);
        }
        relation_close(newrel, NoLock as LOCKMODE);
    }

    /* if it's not a catalog table, clear any missing attribute settings */
    if !is_system_catalog {
        let newrel: Relation;

        newrel = table_open(OIDOldHeap, NoLock as LOCKMODE);
        RelationClearMissing(newrel);
        relation_close(newrel, NoLock as LOCKMODE);
    }
}

/*
 * Determine which relations to process, when REPACK/CLUSTER is called
 * without specifying a table name.  The exact process depends on whether
 * USING INDEX was given or not, and in any case we only return tables and
 * materialized views that the current user has privileges to repack/cluster.
 *
 * If USING INDEX was given, we scan pg_index to find those that have
 * indisclustered set; if it was not given, scan pg_class and return all
 * tables.
 *
 * Return it as a list of RelToCluster in the given memory context.
 */
unsafe fn get_tables_to_repack(
    cmd: RepackCommand,
    usingindex: bool,
    permcxt: MemoryContext,
) -> *mut List {
    let catalog: Relation;
    let scan: TableScanDesc;
    let mut tuple: HeapTuple;
    let mut rtcs: *mut List = NIL;

    if usingindex {
        let mut entry = MaybeUninit::<ScanKeyData>::uninit();

        /*
         * For USING INDEX, scan pg_index to find those with indisclustered.
         *
         * Note we don't obtain lock of any kind on the index, which means the
         * index or its owning table could be gone or change at any point.  We
         * have to be extra careful when examining catalog state for them.
         */
        catalog = table_open(IndexRelationId as Oid, AccessShareLock as LOCKMODE);
        ScanKeyInit(
            entry.as_mut_ptr(),
            Anum_pg_index_indisclustered as AttrNumber,
            BTEqualStrategyNumber as StrategyNumber,
            F_BOOLEQ as RegProcedure,
            BoolGetDatum(true),
        );
        scan = table_beginscan_catalog(catalog, 1, entry.as_mut_ptr());
        loop {
            tuple = heap_getnext(scan, ForwardScanDirection);
            if tuple.is_null() {
                break;
            }

            let rtc: *mut RelToCluster;
            let index: Form_pg_index;
            let classtup: HeapTuple;
            let relnamespace: Oid;
            let relpersistence: c_char;
            let oldcxt: MemoryContext;

            index = GETSTRUCT(tuple) as Form_pg_index;

            classtup = SearchSysCache1(RELOID, ObjectIdGetDatum((*index).indrelid));
            if !HeapTupleIsValid(classtup) {
                continue;
            }
            relnamespace = (*(GETSTRUCT(classtup) as Form_pg_class)).relnamespace;
            relpersistence = (*(GETSTRUCT(classtup) as Form_pg_class)).relpersistence;
            ReleaseSysCache(classtup);

            /* Skip temp relations belonging to other sessions */
            if relpersistence == RELPERSISTENCE_TEMP as c_char
                && !isTempOrTempToastNamespace(relnamespace)
            {
                continue;
            }

            /* noisily skip rels which the user can't process */
            if !repack_is_permitted_for_relation(cmd, (*index).indrelid, GetUserId(), false) {
                continue;
            }

            /* Use a permanent memory context for the result list */
            oldcxt = MemoryContextSwitchTo(permcxt);
            rtc = palloc_object::<RelToCluster>();
            (*rtc).tableOid = (*index).indrelid;
            (*rtc).indexOid = (*index).indexrelid;
            rtcs = lappend(rtcs, rtc as *mut c_void);
            MemoryContextSwitchTo(oldcxt);
        }
    } else {
        catalog = table_open(RelationRelationId as Oid, AccessShareLock as LOCKMODE);
        scan = table_beginscan_catalog(catalog, 0, null_mut());

        loop {
            tuple = heap_getnext(scan, ForwardScanDirection);
            if tuple.is_null() {
                break;
            }

            let rtc: *mut RelToCluster;
            let class: Form_pg_class;
            let oldcxt: MemoryContext;

            class = GETSTRUCT(tuple) as Form_pg_class;

            /* Can only process plain tables and matviews */
            if (*class).relkind != RELKIND_RELATION as c_char
                && (*class).relkind != RELKIND_MATVIEW as c_char
            {
                continue;
            }

            /* Skip temp relations belonging to other sessions */
            if (*class).relpersistence == RELPERSISTENCE_TEMP as c_char
                && !isTempOrTempToastNamespace((*class).relnamespace)
            {
                continue;
            }

            /* noisily skip rels which the user can't process */
            if !repack_is_permitted_for_relation(cmd, (*class).oid, GetUserId(), false) {
                continue;
            }

            /* Use a permanent memory context for the result list */
            oldcxt = MemoryContextSwitchTo(permcxt);
            rtc = palloc_object::<RelToCluster>();
            (*rtc).tableOid = (*class).oid;
            (*rtc).indexOid = InvalidOid;
            rtcs = lappend(rtcs, rtc as *mut c_void);
            MemoryContextSwitchTo(oldcxt);
        }
    }

    table_endscan(scan);
    table_close(catalog, AccessShareLock as LOCKMODE);

    rtcs
}

/*
 * Determine relations to process, when REPACK/CLUSTER is called with a
 * partitioning table; that is, a list of its leaf partitions.  That table has
 * already been opened by caller and is passed as 'rel'.  It is closed and
 * unlocked here before return, so caller should clobber its pointer to avoid
 * confusion.
 *
 * Return it as a list of RelToCluster.
 *
 * XXX we don't support CONCURRENTLY for partitioned tables yet.
 */
unsafe fn get_tables_to_repack_partitioned(
    stmt: *mut RepackStmt,
    rel: Relation,
    permcxt: MemoryContext,
) -> *mut List {
    pg_func!(get_tables_to_repack_partitioned);

    let relid: Oid;
    let rel_is_index: bool;
    let inhoids: *mut List;
    let mut rtcs: *mut List = NIL;

    Assert!((*(*rel).rd_rel).relkind == RELKIND_PARTITIONED_TABLE as c_char);
    Assert!(CheckRelationLockedByMe(
        rel,
        AccessExclusiveLock as LOCKMODE,
        false
    ));

    /*
     * We find the list of tables by looking for inheritors.  If USING INDEX
     * was given, look for inheritors of that index, whose name we resolve
     * now.
     *
     * Otherwise we look for inheritors of the table itself.
     */
    if (*stmt).usingindex {
        /*
         * If no index name was specified when repacking a partitioned table,
         * punt for now.  Maybe we can improve this later.
         */
        if (*stmt).indexname.is_null() {
            if (*stmt).command == REPACK_COMMAND_CLUSTER {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                    errmsg!(
                        "there is no previously clustered index for table \"%s\"",
                        RelationGetRelationName(rel)
                    )
                );
            } else {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                    /*- translator: first %s is name of a SQL command, eg. REPACK */
                    errmsg!(
                        "cannot execute %s on partitioned table \"%s\" USING INDEX with no index name",
                        RepackCommandAsString((*stmt).command),
                        RelationGetRelationName(rel)
                    )
                );
            }
        }

        relid = determine_clustered_index(rel, (*stmt).usingindex, (*stmt).indexname);
        if !OidIsValid(relid) {
            elog!(ERROR, "unable to determine index to cluster on");
        }
        check_index_is_clusterable(rel, relid, AccessExclusiveLock as LOCKMODE);

        rel_is_index = true;
    } else {
        relid = RelationGetRelid(rel);
        rel_is_index = false;
    }

    /*
     * Do not lock the children until they're processed.  Note that we do hold
     * a lock on the parent partitioned table.
     */
    inhoids = find_all_inheritors(relid, NoLock as LOCKMODE, null_mut());
    foreach_oid!(child_oid, child_oid__state, inhoids, {
        let table_oid: Oid;
        let index_oid: Oid;
        let rtc: *mut RelToCluster;
        let oldcxt: MemoryContext;

        if rel_is_index {
            /* consider only leaf indexes */
            if get_rel_relkind(child_oid) != RELKIND_INDEX as c_char {
                continue;
            }

            /*
             * Although we do have a lock on some ancestor partitioned index,
             * we may not have one on the immediate parent, so this lookup may
             * still return invalid.
             */
            table_oid = IndexGetRelation(child_oid, true);
            if !OidIsValid(table_oid) {
                continue;
            }
            index_oid = child_oid;
        } else {
            /* consider only leaf relations */
            if get_rel_relkind(child_oid) != RELKIND_RELATION as c_char {
                continue;
            }

            table_oid = child_oid;
            index_oid = InvalidOid;
        }

        /*
         * It's possible that the user does not have privileges to CLUSTER the
         * leaf partition despite having them on the partitioned table.  Skip
         * if so.
         */
        if !repack_is_permitted_for_relation((*stmt).command, table_oid, GetUserId(), false) {
            continue;
        }

        /* Use a permanent memory context for the result list */
        oldcxt = MemoryContextSwitchTo(permcxt);
        rtc = palloc_object::<RelToCluster>();
        (*rtc).tableOid = table_oid;
        (*rtc).indexOid = index_oid;
        rtcs = lappend(rtcs, rtc as *mut c_void);
        MemoryContextSwitchTo(oldcxt);
    });

    /* close parent relation, releasing lock on it */
    table_close(rel, AccessExclusiveLock as LOCKMODE);

    rtcs
}

/*
 * Return whether userid has privileges to execute REPACK/CLUSTER on relid.
 *
 * The relation may already be locked by caller, in which case it cannot
 * possibly go missing; otherwise it may have been removed recently.  If
 * it's been removed, silently return false.  If the relation exists but
 * the user doesn't have the required privs, emit a WARNING and return false.
 *
 * Otherwise the relation exists and user has required perms, so return true.
 */
unsafe fn repack_is_permitted_for_relation(
    cmd: RepackCommand,
    relid: Oid,
    userid: Oid,
    already_locked: bool,
) -> bool {
    pg_func!(repack_is_permitted_for_relation);

    let mut is_missing: bool = false;
    let result: AclResult;
    let relname: *mut c_char;

    Assert!(cmd == REPACK_COMMAND_CLUSTER || cmd == REPACK_COMMAND_REPACK);
    Assert!(
        !already_locked || CheckRelationOidLockedByMe(relid, AccessShareLock as LOCKMODE, true)
    );

    result = pg_class_aclcheck_ext(relid, userid, ACL_MAINTAIN as AclMode, &raw mut is_missing);

    /*
     * If the relation was concurrently dropped, nothing to do.  This is only
     * reachable when the caller doesn't already have a lock on the relation.
     */
    if is_missing {
        Assert!(!already_locked);
        return false;
    }

    if result == ACLCHECK_OK {
        return true;
    }

    /*
     * The relation can also be dropped after we tested its ACL and before we
     * read its relname, so be careful here.
     */
    relname = get_rel_name(relid);
    if !relname.is_null() {
        ereport!(
            WARNING,
            errmsg!(
                "permission denied to execute %s on \"%s\", skipping it",
                RepackCommandAsString(cmd),
                relname
            )
        );
        pfree(relname as *mut c_void);
    }

    false
}

/*
 * Given a RepackStmt with an indicated relation name, resolve the relation
 * name, obtain lock on it, then determine what to do based on the relation
 * type: if it's table and not partitioned, repack it as indicated (using an
 * existing clustered index, or following the given one), and return NULL.
 *
 * On the other hand, if the table is partitioned, do nothing further and
 * instead return the opened and locked relcache entry, so that caller can
 * process the partitions using the multiple-table handling code.  In this
 * case, if an index name is given, it's up to the caller to resolve it.
 */
unsafe fn process_single_relation(
    stmt: *mut RepackStmt,
    lockmode: LOCKMODE,
    isTopLevel: bool,
    params: *mut ClusterParams,
) -> Relation {
    pg_func!(process_single_relation);

    let rel: Relation;
    let tableOid: Oid;

    Assert!(!(*stmt).relation.is_null());
    Assert!((*stmt).command == REPACK_COMMAND_CLUSTER || (*stmt).command == REPACK_COMMAND_REPACK);

    /*
     * Make sure ANALYZE is specified if a column list is present.
     */
    if ((*params).options & CLUOPT_ANALYZE as uint32) == 0 && (*(*stmt).relation).va_cols != NIL {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("ANALYZE option must be specified when a column list is provided")
        );
    }

    /* Find, lock, and check permissions on the table. */
    tableOid = RangeVarGetRelidExtended(
        (*(*stmt).relation).relation,
        lockmode,
        0,
        Some(RangeVarCallbackMaintainsTable),
        null_mut(),
    );
    rel = table_open(tableOid, NoLock as LOCKMODE);

    /*
     * Reject clustering a remote temp table ... their local buffer manager is
     * not going to cope.
     */
    if RELATION_IS_OTHER_TEMP(rel) {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            /*- translator: first %s is name of a SQL command, eg. REPACK */
            errmsg!(
                "cannot execute %s on temporary tables of other sessions",
                RepackCommandAsString((*stmt).command)
            )
        );
    }

    /*
     * For partitioned tables, let caller handle this.  Otherwise, process it
     * here and we're done.
     */
    if (*(*rel).rd_rel).relkind == RELKIND_PARTITIONED_TABLE as c_char {
        rel
    } else {
        /* The C initializes it and then assigns it at once. */
        #[allow(unused_assignments)]
        let mut indexOid: Oid = InvalidOid;

        indexOid = determine_clustered_index(rel, (*stmt).usingindex, (*stmt).indexname);
        if OidIsValid(indexOid) {
            check_index_is_clusterable(rel, indexOid, lockmode);
        }

        cluster_rel((*stmt).command, rel, indexOid, params, isTopLevel);

        /*
         * Do an analyze, if requested.  We close the transaction and start a
         * new one, so that we don't hold the stronger lock for longer than
         * needed.
         */
        if ((*params).options & CLUOPT_ANALYZE as uint32) != 0 {
            /* VacuumParams vac_params = {0}; */
            let mut vac_params: VacuumParams = MaybeUninit::zeroed().assume_init();

            PopActiveSnapshot();
            CommitTransactionCommand();

            StartTransactionCommand();
            PushActiveSnapshot(GetTransactionSnapshot());

            vac_params.options |= VACOPT_ANALYZE as uint32;
            if ((*params).options & CLUOPT_VERBOSE as uint32) != 0 {
                vac_params.options |= VACOPT_VERBOSE as uint32;
            }
            analyze_rel(
                tableOid,
                null_mut(),
                &raw const vac_params,
                (*(*stmt).relation).va_cols,
                true,
                null_mut(),
            );
            PopActiveSnapshot();
            CommandCounterIncrement();
        }

        null_mut()
    }
}

/*
 * Given a relation and the usingindex/indexname options in a
 * REPACK USING INDEX or CLUSTER command, return the OID of the
 * index to use for clustering the table.
 *
 * Caller must hold lock on the relation so that the set of indexes
 * doesn't change, and must call check_index_is_clusterable.
 */
unsafe fn determine_clustered_index(
    rel: Relation,
    usingindex: bool,
    indexname: *const c_char,
) -> Oid {
    pg_func!(determine_clustered_index);

    let mut indexOid: Oid;

    if indexname.is_null() && usingindex {
        /*
         * If USING INDEX with no name is given, find a clustered index, or
         * error out if none.
         */
        indexOid = InvalidOid;
        foreach_oid!(idxoid, idxoid__state, RelationGetIndexList(rel), {
            if get_index_isclustered(idxoid) {
                indexOid = idxoid;
                break;
            }
        });

        if !OidIsValid(indexOid) {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_OBJECT),
                errmsg!(
                    "there is no previously clustered index for table \"%s\"",
                    RelationGetRelationName(rel)
                )
            );
        }
    } else if !indexname.is_null() {
        /* An index was specified; obtain its OID. */
        indexOid = get_relname_relid(indexname, (*(*rel).rd_rel).relnamespace);
        if !OidIsValid(indexOid) {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_OBJECT),
                errmsg!(
                    "index \"%s\" for table \"%s\" does not exist",
                    indexname,
                    RelationGetRelationName(rel)
                )
            );
        }
    } else {
        indexOid = InvalidOid;
    }

    indexOid
}

unsafe fn RepackCommandAsString(cmd: RepackCommand) -> *const c_char {
    match cmd {
        REPACK_COMMAND_REPACK => return c"REPACK".as_ptr(),
        REPACK_COMMAND_VACUUMFULL => return c"VACUUM".as_ptr(),
        REPACK_COMMAND_CLUSTER => return c"CLUSTER".as_ptr(),
        _ => {}
    }
    c"???".as_ptr() /* keep compiler quiet */
}

/*
 * Apply all the changes stored in 'file'.
 */
unsafe fn apply_concurrent_changes(file: *mut BufFile, chgcxt: *mut ChangeContext) {
    pg_func!(apply_concurrent_changes);

    let mut kind: ConcurrentChangeKind = b'\0' as ConcurrentChangeKind;
    let rel: Relation = (*chgcxt).cc_rel;
    let spilled_tuple: *mut TupleTableSlot;
    let old_update_tuple: *mut TupleTableSlot;
    let ondisk_tuple: *mut TupleTableSlot;
    let mut have_old_tuple: bool = false;
    let oldcxt: MemoryContext;

    /*
     * Set up the tuple table slots for the operations.
     *
     * spilled_tuple is a tuple we read from the file spilled by the decoding
     * worker.  It must be read using the tuple descriptor of the original
     * relation, because it may contain attributes with 'attmissingval'.
     *
     * old_update_tuple is an update's OLD tuple to extract the tuple's key
     * from, read from the spill file, so we also use the original rel's
     * tupdesc.  (XXX Many places aren't prepared for that tupdesc's attribute
     * layout to differ from the transient rel's tupdesc.)
     *
     * ondisk_tuple is the tuple in the transient relation for UPDATEs and
     * DELETEs, as obtained by searching by replication identity.  It uses
     * tupdesc and tuptable ops appropriate for the transient relation.
     */
    spilled_tuple = MakeSingleTupleTableSlot((*chgcxt).cc_tupdesc, &raw const TTSOpsVirtual);
    old_update_tuple = MakeSingleTupleTableSlot((*chgcxt).cc_tupdesc, &raw const TTSOpsVirtual);
    ondisk_tuple = MakeSingleTupleTableSlot(RelationGetDescr(rel), table_slot_callbacks(rel));

    oldcxt = MemoryContextSwitchTo(GetPerTupleMemoryContext((*chgcxt).cc_estate));

    loop {
        let nread: usize;
        let prevkind: ConcurrentChangeKind = kind;

        CHECK_FOR_INTERRUPTS();

        nread = BufFileReadMaybeEOF(file, (&raw mut kind).cast::<c_void>(), 1, true);
        if nread == 0 {
            /* done with the file? */
            break;
        }

        /*
         * If this is the old tuple for an update, read it into the tuple slot
         * and go to the next one.  The update itself will be executed on the
         * next iteration, when we receive the NEW tuple.
         */
        if kind == CHANGE_UPDATE_OLD as ConcurrentChangeKind {
            restore_tuple(file, rel, old_update_tuple);
            have_old_tuple = true;
            continue;
        }

        /*
         * Just before an UPDATE or DELETE, we must update the command
         * counter, because the change could refer to a tuple that we have
         * just inserted; and before an INSERT, we have to do this also if the
         * previous command was either update or delete.
         *
         * With this approach we don't spend so many CCIs for long strings of
         * only INSERTs, which can't affect one another.
         */
        if kind == CHANGE_UPDATE_NEW as ConcurrentChangeKind
            || kind == CHANGE_DELETE as ConcurrentChangeKind
            || (kind == CHANGE_INSERT as ConcurrentChangeKind
                && (prevkind == CHANGE_UPDATE_NEW as ConcurrentChangeKind
                    || prevkind == CHANGE_DELETE as ConcurrentChangeKind))
        {
            CommandCounterIncrement();
            UpdateActiveSnapshotCommandId();
        }

        /*
         * Now restore the tuple into the slot and execute the change.
         */
        restore_tuple(file, rel, spilled_tuple);

        if kind == CHANGE_INSERT as ConcurrentChangeKind {
            apply_concurrent_insert(rel, spilled_tuple, chgcxt);
        } else if kind == CHANGE_DELETE as ConcurrentChangeKind {
            let found: bool;

            /* Find the tuple to be deleted */
            found = find_target_tuple(rel, chgcxt, spilled_tuple, ondisk_tuple);
            if !found {
                elog!(ERROR, "could not find target tuple");
            }
            apply_concurrent_delete(rel, ondisk_tuple);
        } else if kind == CHANGE_UPDATE_NEW as ConcurrentChangeKind {
            let key: *mut TupleTableSlot;
            let found: bool;

            if have_old_tuple {
                key = old_update_tuple;
            } else {
                key = spilled_tuple;
            }

            /* Find the tuple to be updated or deleted. */
            found = find_target_tuple(rel, chgcxt, key, ondisk_tuple);
            if !found {
                elog!(ERROR, "could not find target tuple");
            }

            /*
             * Adjust spilled_tuple so that it can be used as the new tuple in
             * the update that we're about to replay.  This fixes TOAST
             * pointers.
             */
            prepare_concurrent_update(spilled_tuple, ondisk_tuple);

            apply_concurrent_update(rel, spilled_tuple, ondisk_tuple, chgcxt);

            ExecClearTuple(old_update_tuple);
            have_old_tuple = false;
        } else {
            elog!(ERROR, "unrecognized kind of change: %d", kind as c_int);
        }

        ResetPerTupleExprContext((*chgcxt).cc_estate);
    }

    /* Cleanup. */
    ExecDropSingleTupleTableSlot(spilled_tuple);
    ExecDropSingleTupleTableSlot(ondisk_tuple);
    ExecDropSingleTupleTableSlot(old_update_tuple);

    MemoryContextSwitchTo(oldcxt);
}

/*
 * Apply an insert from the spill of concurrent changes to the new copy of the
 * table.
 */
unsafe fn apply_concurrent_insert(
    rel: Relation,
    slot: *mut TupleTableSlot,
    chgcxt: *mut ChangeContext,
) {
    /* Put the tuple in the table, but make sure it won't be decoded */
    table_tuple_insert(
        rel,
        slot,
        GetCurrentCommandId(true),
        TABLE_INSERT_NO_LOGICAL as uint32,
        null_mut(),
    );

    /* Update indexes with this new tuple. */
    ExecInsertIndexTuples(
        (*chgcxt).cc_rri,
        (*chgcxt).cc_estate,
        0,
        slot,
        NIL,
        null_mut(),
    );
    pgstat_progress_incr_param(PROGRESS_REPACK_HEAP_TUPLES_INSERTED as c_int, 1);
}

/*
 * Apply an update from the spill of concurrent changes to the new copy of the
 * table.
 */
unsafe fn apply_concurrent_update(
    rel: Relation,
    spilled_tuple: *mut TupleTableSlot,
    ondisk_tuple: *mut TupleTableSlot,
    chgcxt: *mut ChangeContext,
) {
    pg_func!(apply_concurrent_update);

    /* uninitialized in the C; filled in by table_tuple_update */
    let mut lockmode: LockTupleMode = 0;
    let mut tmfd = MaybeUninit::<TM_FailureData>::uninit();
    /* uninitialized in the C; filled in by table_tuple_update */
    let mut update_indexes: TU_UpdateIndexes = TU_None;
    let res: TM_Result;

    /*
     * Carry out the update, skipping logical decoding for it.
     */
    res = table_tuple_update(
        rel,
        &raw mut (*ondisk_tuple).tts_tid,
        spilled_tuple,
        GetCurrentCommandId(true),
        TABLE_UPDATE_NO_LOGICAL as uint32,
        InvalidSnapshot,
        InvalidSnapshot,
        false,
        tmfd.as_mut_ptr(),
        &raw mut lockmode,
        &raw mut update_indexes,
    );
    if res != TM_Ok {
        ereport!(
            ERROR,
            errcode(ERRCODE_T_R_SERIALIZATION_FAILURE),
            errmsg!(
                "could not apply concurrent %s on relation \"%s\"",
                c"UPDATE".as_ptr(),
                RelationGetRelationName(rel)
            )
        );
    }

    if update_indexes != TU_None {
        let mut flags: uint32 = EIIT_IS_UPDATE as uint32;

        if update_indexes == TU_Summarizing {
            flags |= EIIT_ONLY_SUMMARIZING as uint32;
        }
        ExecInsertIndexTuples(
            (*chgcxt).cc_rri,
            (*chgcxt).cc_estate,
            flags,
            spilled_tuple,
            NIL,
            null_mut(),
        );
    }

    pgstat_progress_incr_param(PROGRESS_REPACK_HEAP_TUPLES_UPDATED as c_int, 1);
}

unsafe fn apply_concurrent_delete(rel: Relation, slot: *mut TupleTableSlot) {
    pg_func!(apply_concurrent_delete);

    let res: TM_Result;
    let mut tmfd = MaybeUninit::<TM_FailureData>::uninit();

    /*
     * Delete tuple from the new heap, skipping logical decoding for it.
     */
    res = table_tuple_delete(
        rel,
        &raw mut (*slot).tts_tid,
        GetCurrentCommandId(true),
        TABLE_DELETE_NO_LOGICAL as uint32,
        InvalidSnapshot,
        InvalidSnapshot,
        false,
        tmfd.as_mut_ptr(),
    );

    if res != TM_Ok {
        ereport!(
            ERROR,
            errcode(ERRCODE_T_R_SERIALIZATION_FAILURE),
            errmsg!(
                "could not apply concurrent %s on relation \"%s\"",
                c"DELETE".as_ptr(),
                RelationGetRelationName(rel)
            )
        );
    }

    pgstat_progress_incr_param(PROGRESS_REPACK_HEAP_TUPLES_DELETED as c_int, 1);
}

/*
 * Read tuple from file and put it in the input slot.  All memory is allocated
 * in the current memory context; caller is responsible for freeing it as
 * appropriate.
 *
 * External attributes are stored in separate memory chunks, in order to avoid
 * exceeding MaxAllocSize - that could happen if the individual attributes are
 * smaller than MaxAllocSize but the whole tuple is bigger.
 */
unsafe fn restore_tuple(file: *mut BufFile, relation: Relation, slot: *mut TupleTableSlot) {
    pg_func!(restore_tuple);

    /* uninitialized in the C; filled in by BufFileReadExact */
    let mut t_len: uint32 = 0;
    let tup: HeapTuple;
    let desc: TupleDesc = (*slot).tts_tupleDescriptor;
    /* uninitialized in the C; filled in by BufFileReadExact */
    let mut natt_ext: c_int = 0;

    /* Read the tuple. */
    BufFileReadExact(file, (&raw mut t_len).cast::<c_void>(), size_of::<uint32>());
    tup = palloc(HEAPTUPLESIZE.wrapping_add(t_len as usize)) as HeapTuple;
    (*tup).t_data = (tup as *mut c_char).add(HEAPTUPLESIZE) as HeapTupleHeader;
    BufFileReadExact(file, (*tup).t_data.cast::<c_void>(), t_len as usize);
    (*tup).t_len = t_len;
    ItemPointerSetInvalid(&raw mut (*tup).t_self);
    (*tup).t_tableOid = RelationGetRelid(relation);

    /*
     * Put the tuple we read in a slot. This deforms it, so that we can hack
     * the external attributes in place.
     */
    ExecForceStoreHeapTuple(tup, slot, false);

    /*
     * Dropped columns can still have values in some tuples.  Null them out.
     * This saves space, and the new heap might not even have a TOAST table.
     */
    {
        let mut i: c_int = 0;
        while i < (*desc).natts {
            if CompactAttribute::attisdropped_raw(TupleDescCompactAttr(desc, i)) {
                *(*slot).tts_isnull.offset(i as isize) = true;
            }
            i += 1;
        }
    }

    /*
     * Next, read any attributes we stored separately into the tts_values
     * array elements expecting them, if any.  This matches
     * repack_store_change.
     */
    BufFileReadExact(
        file,
        (&raw mut natt_ext).cast::<c_void>(),
        size_of::<c_int>(),
    );
    if natt_ext > 0 {
        let mut i: c_int = 0;
        while i < (*desc).natts {
            let attr: *mut CompactAttribute = TupleDescCompactAttr(desc, i);
            let varlen: *mut varlena;
            /* uninitialized in the C; filled in by BufFileReadExact */
            let mut chunk_header: uint64 = 0;
            let value: *mut c_void;
            let varlensz: Size;

            if CompactAttribute::attisdropped_raw(attr) || (*attr).attlen != -1 {
                i += 1;
                continue;
            }
            if slot_attisnull(slot, i + 1) {
                i += 1;
                continue;
            }
            varlen = DatumGetPointer(*(*slot).tts_values.offset(i as isize)) as *mut varlena;
            if !VARATT_IS_EXTERNAL_INDIRECT(varlen) {
                i += 1;
                continue;
            }
            slot_getsomeattrs(slot, i + 1);

            BufFileReadExact(
                file,
                (&raw mut chunk_header).cast::<c_void>(),
                VARHDRSZ as usize,
            );
            varlensz = VARSIZE_ANY(&raw const chunk_header);

            value = palloc(varlensz);
            memcpy(
                value,
                (&raw const chunk_header).cast::<c_void>(),
                VARHDRSZ as usize,
            );
            BufFileReadExact(
                file,
                value
                    .cast::<c_char>()
                    .add(VARHDRSZ as usize)
                    .cast::<c_void>(),
                varlensz.wrapping_sub(VARHDRSZ as Size),
            );

            *(*slot).tts_values.offset(i as isize) = PointerGetDatum(value);
            natt_ext = natt_ext.wrapping_sub(1);
            if natt_ext < 0 {
                elog!(ERROR, "insufficient number of attributes stored separately");
            }
            i += 1;
        }

        if natt_ext != 0 {
            elog!(
                ERROR,
                "unexpected number of attributes stored separately (%d remaining)",
                natt_ext
            );
        }
    }
}

/*
 * Adjust the tuple in 'dest' so that it can be used as the NEW tuple in an
 * update that we're about to replay.
 *
 * We perform the following critical change:
 * - Update any EXTERNAL_ONDISK toast pointers so that they point to the
 *   corresponding toast values in 'src' (the transient table) instead.
 *   The TOAST storage for 'dest' is going to be dropped, so these values
 *   cannot be used any longer.
 */
unsafe fn prepare_concurrent_update(dest: *mut TupleTableSlot, src: *mut TupleTableSlot) {
    let desc: TupleDesc = (*dest).tts_tupleDescriptor;

    let mut i: c_int = 0;
    while i < (*desc).natts {
        let attr: *mut CompactAttribute = TupleDescCompactAttr(desc, i);
        let varlena_dst: *mut varlena;

        if CompactAttribute::attisdropped_raw(attr) {
            i += 1;
            continue;
        }
        if (*attr).attlen != -1 {
            i += 1;
            continue;
        }
        if slot_attisnull(dest, i + 1) {
            i += 1;
            continue;
        }

        slot_getsomeattrs(dest, i + 1);

        varlena_dst = DatumGetPointer(*(*dest).tts_values.offset(i as isize)) as *mut varlena;
        if !VARATT_IS_EXTERNAL_ONDISK(varlena_dst) {
            i += 1;
            continue;
        }
        slot_getsomeattrs(src, i + 1);

        *(*dest).tts_values.offset(i as isize) = *(*src).tts_values.offset(i as isize);
        i += 1;
    }
}

/*
 * Find the tuple to be updated or deleted by the given data change, whose
 * tuple has already been loaded into locator.
 *
 * If the tuple is found, put it in retrieved and return true.  If the tuple is
 * not found, return false.
 */
unsafe fn find_target_tuple(
    rel: Relation,
    chgcxt: *mut ChangeContext,
    locator: *mut TupleTableSlot,
    retrieved: *mut TupleTableSlot,
) -> bool {
    let idx: Form_pg_index = (*(*chgcxt).cc_ident_index).rd_index;
    let scan: IndexScanDesc;
    let mut retval: bool = false;

    /*
     * Scan key is passed by caller, so it does not have to be constructed
     * multiple times. Key entries have all fields initialized, except for
     * sk_argument.
     *
     * Use the incoming tuple to finalize the scan key.
     */
    {
        let mut i: c_int = 0;
        while i < (*chgcxt).cc_ident_key_nentries {
            let entry: ScanKey = (*chgcxt).cc_ident_key.offset(i as isize);
            let attno: AttrNumber = *(&raw const (*idx).indkey.values)
                .cast::<int16>()
                .offset(i as isize);

            (*entry).sk_argument = *(*locator).tts_values.offset((attno as c_int - 1) as isize);
            Assert!(!*(*locator).tts_isnull.offset((attno as c_int - 1) as isize));
            i += 1;
        }
    }

    /* XXX no instrumentation for now */
    scan = index_beginscan(
        rel,
        (*chgcxt).cc_ident_index,
        GetActiveSnapshot(),
        null_mut(),
        (*chgcxt).cc_ident_key_nentries,
        0,
        0,
    );
    index_rescan(
        scan,
        (*chgcxt).cc_ident_key,
        (*chgcxt).cc_ident_key_nentries,
        null_mut(),
        0,
    );
    while index_getnext_slot(scan, ForwardScanDirection, retrieved) {
        /* Be wary of temporal constraints */
        if (*scan).xs_recheck && !identity_key_equal(chgcxt, locator, retrieved) {
            CHECK_FOR_INTERRUPTS();
            continue;
        }

        retval = true;
        break;
    }
    index_endscan(scan);

    retval
}

/*
 * Check whether the candidate tuple matches the locator tuple on all replica
 * identity key columns, using the same equality operators as the identity
 * index scan.  The locator tuple has already been loaded into cc_ident_key.
 *
 * This is needed to filter lossy index matches, such as GiST multirange scans
 * used for temporal constraints.
 */
unsafe fn identity_key_equal(
    chgcxt: *mut ChangeContext,
    locator: *mut TupleTableSlot,
    candidate: *mut TupleTableSlot,
) -> bool {
    slot_getsomeattrs(locator, (*chgcxt).cc_last_key_attno as c_int);
    slot_getsomeattrs(candidate, (*chgcxt).cc_last_key_attno as c_int);

    let mut i: c_int = 0;
    while i < (*chgcxt).cc_ident_key_nentries {
        let entry: ScanKey = (*chgcxt).cc_ident_key.offset(i as isize);
        let attno: AttrNumber = *(&raw const (*(*(*chgcxt).cc_ident_index).rd_index).indkey.values)
            .cast::<int16>()
            .offset(i as isize);

        Assert!(attno > 0);

        if *(*locator).tts_isnull.offset((attno as c_int - 1) as isize)
            != *(*candidate)
                .tts_isnull
                .offset((attno as c_int - 1) as isize)
        {
            return false;
        }

        if *(*locator).tts_isnull.offset((attno as c_int - 1) as isize) {
            i += 1;
            continue;
        }

        if !DatumGetBool(FunctionCall2Coll(
            &raw mut (*entry).sk_func,
            (*entry).sk_collation,
            *(*candidate)
                .tts_values
                .offset((attno as c_int - 1) as isize),
            (*entry).sk_argument,
        )) {
            return false;
        }
        i += 1;
    }

    true
}

/*
 * Decode and apply concurrent changes, up to (and including) the record whose
 * LSN is 'end_of_wal'.
 *
 * XXX the names "process_concurrent_changes" and "apply_concurrent_changes"
 * are far too similar to each other.
 */
unsafe fn process_concurrent_changes(
    end_of_wal: XLogRecPtr,
    chgcxt: *mut ChangeContext,
    done: bool,
) {
    let shared: *mut DecodingWorkerShared;
    let mut fname = MaybeUninit::<[c_char; MAXPGPATH as usize]>::uninit();
    let file: *mut BufFile;

    pgstat_progress_update_param(
        PROGRESS_REPACK_PHASE as c_int,
        PROGRESS_REPACK_PHASE_CATCH_UP as int64,
    );

    /* Ask the worker for the file. */
    shared = dsm_segment_address((*decoding_worker).seg) as *mut DecodingWorkerShared;
    SpinLockAcquire(&raw mut (*shared).mutex);
    (*shared).lsn_upto = end_of_wal;
    (*shared).done = done;
    SpinLockRelease(&raw mut (*shared).mutex);

    /*
     * The worker needs to finish processing of the current WAL record. Even
     * if it's idle, it'll need to close the output file. Thus we're likely to
     * wait, so prepare for sleep.
     */
    ConditionVariablePrepareToSleep(&raw mut (*shared).cv);
    loop {
        let last_exported: c_int;

        SpinLockAcquire(&raw mut (*shared).mutex);
        last_exported = (*shared).last_exported;
        SpinLockRelease(&raw mut (*shared).mutex);

        /*
         * Has the worker exported the file we are waiting for?
         */
        if last_exported == (*chgcxt).cc_file_seq {
            break;
        }

        ConditionVariableSleep(
            &raw mut (*shared).cv,
            WAIT_EVENT_REPACK_WORKER_EXPORT as uint32,
        );
    }
    ConditionVariableCancelSleep();

    /* Open the file. */
    DecodingWorkerFileName(
        fname.as_mut_ptr().cast::<c_char>(),
        (*shared).relid,
        (*chgcxt).cc_file_seq as uint32,
    );
    file = BufFileOpenFileSet(
        &raw mut (*shared).sfs.fs,
        fname.as_ptr().cast::<c_char>(),
        O_RDONLY,
        false,
    );
    apply_concurrent_changes(file, chgcxt);

    BufFileClose(file);

    /* Get ready for the next file. */
    (*chgcxt).cc_file_seq = (*chgcxt).cc_file_seq.wrapping_add(1);
}

/*
 * Initialize ChangeContext to propagate changes of src_relation (the relation
 * being repacked) into tgt_relation (the transient relation), using the given
 * index (on tgt_relation) as identity.
 */
unsafe fn initialize_change_context(
    chgcxt: *mut ChangeContext,
    src_relation: Relation,
    tgt_relation: Relation,
    ident_index_id: Oid,
) {
    pg_func!(initialize_change_context);

    (*chgcxt).cc_rel = tgt_relation;

    /*
     * Use the descriptor of the source relation as the one to deform the
     * decoded tuples with; in particular, this descriptor contains all the
     * missing attributes.  Tuples formed with it are also valid for the
     * transient relation, as the attributes are otherwise identical.
     */
    (*chgcxt).cc_tupdesc = RelationGetDescr(src_relation);

    /* Only initialize fields needed by ExecInsertIndexTuples(). */
    (*chgcxt).cc_estate = CreateExecutorState();

    /*
     * Set up a range table for the executor, containing our repacked table as
     * its only member.
     */
    {
        let rte: *mut RangeTblEntry;
        let desc: TupleDesc = RelationGetDescr(tgt_relation);
        let mut perminfos: *mut List = NIL;
        let mut updatedCols: *mut Bitmapset = null_mut();
        let perminfo: *mut RTEPermissionInfo;

        /*
         * For our use, the RTE only needs to have perminfoindex initialized,
         * but there's no reason to not set the fields whose values we have at
         * hand.
         */
        rte = makeNode::<RangeTblEntry>(T_RangeTblEntry);
        (*rte).rtekind = RTE_RELATION;
        (*rte).relid = RelationGetRelid(tgt_relation);
        (*rte).relkind = (*RelationGetForm(tgt_relation)).relkind;
        /* Create the RTEPermissionInfo instance (and set ->perminfoindex). */
        addRTEPermissionInfo(&raw mut perminfos, rte);

        /*
         * Initialize updatedCols to show that all columns are updated.  This
         * is of course not necessarily true, and we cannot know this early;
         * but this is only used by ExecInsertIndexTuples to flag index
         * updates with no logical value changes, so if it's wrong, nothing
         * terribly bad happens. We may want to improve this someday though.
         *
         * Don't claim that dropped columns are changed though.
         */
        let mut i: c_int = 0;
        while i < (*desc).natts {
            let attr: *mut CompactAttribute = TupleDescCompactAttr(desc, i);

            if CompactAttribute::attisdropped_raw(attr) {
                i += 1;
                continue;
            }
            updatedCols = bms_add_member(updatedCols, i + 1 - FirstLowInvalidHeapAttributeNumber);
            i += 1;
        }

        /* install updatedCols in the right place */
        perminfo = getRTEPermissionInfo(perminfos, rte);
        (*perminfo).updatedCols = updatedCols;

        /* finally we can initialize the range table proper */
        ExecInitRangeTable(
            (*chgcxt).cc_estate,
            list_make1(rte),
            perminfos,
            bms_make_singleton(1),
        );
    }

    /* Set up our ResultRelInfo to use for index updates */
    (*chgcxt).cc_rri = makeNode::<ResultRelInfo>(T_ResultRelInfo);
    InitResultRelInfo((*chgcxt).cc_rri, tgt_relation, 1, null_mut(), 0);
    ExecOpenIndices((*chgcxt).cc_rri, false);

    /*
     * The table's relcache entry already has the relcache entry for the
     * identity index; find that.
     */
    (*chgcxt).cc_ident_index = null_mut();
    {
        let mut i: c_int = 0;
        while i < (*(*chgcxt).cc_rri).ri_NumIndices {
            let ind_rel: Relation;

            ind_rel = *(*(*chgcxt).cc_rri).ri_IndexRelationDescs.offset(i as isize);
            if (*ind_rel).rd_id == ident_index_id {
                (*chgcxt).cc_ident_index = ind_rel;
                break;
            }
            i += 1;
        }
    }
    if (*chgcxt).cc_ident_index.is_null() {
        elog!(ERROR, "could not find identity index");
    }

    /* Set up for scanning said identity index */
    {
        let indexForm: Form_pg_index;

        indexForm = (*(*chgcxt).cc_ident_index).rd_index;
        (*chgcxt).cc_ident_key_nentries = (*indexForm).indnkeyatts as c_int;
        (*chgcxt).cc_ident_key =
            palloc_array::<ScanKeyData>((*indexForm).indnkeyatts as Size) as ScanKey;
        let mut i: c_int = 0;
        while i < (*indexForm).indnkeyatts as c_int {
            let entry: ScanKey;
            let opfamily: Oid;
            let opcintype: Oid;
            let opno: Oid;
            let opcode: Oid;
            let eq_strategy: StrategyNumber;

            entry = (*chgcxt).cc_ident_key.offset(i as isize);

            opfamily = *(*(*chgcxt).cc_ident_index).rd_opfamily.offset(i as isize);
            opcintype = *(*(*chgcxt).cc_ident_index).rd_opcintype.offset(i as isize);
            eq_strategy = IndexAmTranslateCompareType(
                COMPARE_EQ,
                (*(*(*chgcxt).cc_ident_index).rd_rel).relam,
                opfamily,
                false,
            );
            if eq_strategy == InvalidStrategy {
                elog!(
                    ERROR,
                    "could not find equality strategy for index operator family %u for type %u",
                    opfamily,
                    opcintype
                );
            }
            opno = get_opfamily_member(opfamily, opcintype, opcintype, eq_strategy as int16);
            if !OidIsValid(opno) {
                elog!(
                    ERROR,
                    "missing operator %d(%u,%u) in opfamily %u",
                    eq_strategy as c_int,
                    opcintype,
                    opcintype,
                    opfamily
                );
            }
            opcode = get_opcode(opno);
            if !OidIsValid(opcode) {
                elog!(ERROR, "missing oprcode for operator %u", opno);
            }

            /* Initialize everything but argument. */
            ScanKeyInit(
                entry,
                (i + 1) as AttrNumber,
                eq_strategy,
                opcode,
                0 as Datum,
            );
            (*entry).sk_collation = *(*(*chgcxt).cc_ident_index)
                .rd_indcollation
                .offset(i as isize);
            i += 1;
        }
    }

    /* Determine the last column we must deform to read the identity */
    (*chgcxt).cc_last_key_attno = InvalidAttrNumber as AttrNumber;
    {
        let mut i: c_int = 0;
        while i < (*chgcxt).cc_ident_key_nentries {
            let attno: AttrNumber =
                *(&raw const (*(*(*chgcxt).cc_ident_index).rd_index).indkey.values)
                    .cast::<int16>()
                    .offset(i as isize);

            Assert!(attno > 0);
            (*chgcxt).cc_last_key_attno = Max((*chgcxt).cc_last_key_attno, attno);
            i += 1;
        }
    }

    (*chgcxt).cc_file_seq = WORKER_FILE_SNAPSHOT + 1;
}

/*
 * Free up resources taken by a ChangeContext.
 */
unsafe fn release_change_context(chgcxt: *mut ChangeContext) {
    ExecCloseIndices((*chgcxt).cc_rri);
    FreeExecutorState((*chgcxt).cc_estate);
    /* XXX are these pfrees necessary? */
    pfree((*chgcxt).cc_rri as *mut c_void);
    pfree((*chgcxt).cc_ident_key as *mut c_void);
}

/*
 * The final steps of rebuild_relation() for concurrent processing.
 *
 * On entry, NewHeap is locked in AccessExclusiveLock mode. OldHeap and its
 * clustering index (if one is passed) are still locked in a mode that allows
 * concurrent data changes. On exit, both tables and their indexes are closed,
 * but locked in AccessExclusiveLock mode.
 */
unsafe fn rebuild_relation_finish_concurrent(
    NewHeap: Relation,
    OldHeap: Relation,
    identIdx: Oid,
    frozenXid: TransactionId,
    cutoffMulti: MultiXactId,
) {
    pg_func!(rebuild_relation_finish_concurrent);

    let ind_oids_new: *mut List;
    let old_table_oid: Oid = RelationGetRelid(OldHeap);
    let new_table_oid: Oid = RelationGetRelid(NewHeap);
    let ind_oids_old: *mut List = RelationGetIndexList(OldHeap);
    let mut lc: *mut ListCell;
    let mut lc2: *mut ListCell;
    let relpersistence: c_char;
    let is_system_catalog: bool;
    let mut ident_idx_new: Oid;
    let mut end_of_wal: XLogRecPtr;
    let mut indexrels: *mut List;
    let mut chgcxt = MaybeUninit::<ChangeContext>::uninit();

    Assert!(CheckRelationLockedByMe(
        OldHeap,
        ShareUpdateExclusiveLock as LOCKMODE,
        false
    ));
    Assert!(CheckRelationLockedByMe(
        NewHeap,
        AccessExclusiveLock as LOCKMODE,
        false
    ));

    /*
     * Unlike the exclusive case, we build new indexes for the new relation
     * rather than swapping the storage and reindexing the old relation. The
     * point is that the index build can take some time, so we do it before we
     * get AccessExclusiveLock on the old heap and therefore we cannot swap
     * the heap storage yet.
     *
     * index_create() will lock the new indexes using AccessExclusiveLock - no
     * need to change that. At the same time, we use ShareUpdateExclusiveLock
     * to lock the existing indexes - that should be enough to prevent others
     * from changing them while we're repacking the relation. The lock on
     * table should prevent others from changing the index column list, but
     * might not be enough for commands like ALTER INDEX ... SET ... (Those
     * are not necessarily dangerous, but can make user confused if the
     * changes they do get lost due to REPACK.)
     */
    ind_oids_new = build_new_indexes(NewHeap, OldHeap, ind_oids_old);

    /*
     * The identity index in the new relation appears in the same relative
     * position as the corresponding index in the old relation.  Find it.
     */
    ident_idx_new = InvalidOid;
    foreach_oid!(ind_old, ind_old__state, ind_oids_old, {
        if identIdx == ind_old {
            let pos: c_int = foreach_current_index!(ind_old__state);

            if list_length(ind_oids_new) <= pos {
                elog!(ERROR, "list of new indexes too short");
            }
            ident_idx_new = list_nth_oid(ind_oids_new, pos);
            break;
        }
    });
    if !OidIsValid(ident_idx_new) {
        elog!(
            ERROR,
            "could not find index matching \"%s\" at the new relation",
            get_rel_name(identIdx)
        );
    }

    /* Gather information to apply concurrent changes. */
    initialize_change_context(chgcxt.as_mut_ptr(), OldHeap, NewHeap, ident_idx_new);

    /*
     * During testing, wait for another backend to perform concurrent data
     * changes which we will process below.
     */
    INJECTION_POINT(c"repack-concurrently-before-lock".as_ptr(), null_mut());

    /*
     * Flush all WAL records inserted so far (possibly except for the last
     * incomplete page; see GetInsertRecPtr), to minimize the amount of data
     * we need to flush while holding exclusive lock on the source table.
     */
    XLogFlush(GetXLogInsertEndRecPtr());
    end_of_wal = GetFlushRecPtr(null_mut());

    /*
     * Apply concurrent changes first time, to minimize the time we need to
     * hold AccessExclusiveLock. (Quite some amount of WAL could have been
     * written during the data copying and index creation.)
     */
    process_concurrent_changes(end_of_wal, chgcxt.as_mut_ptr(), false);

    /*
     * Acquire AccessExclusiveLock on the table, its TOAST relation (if there
     * is one), all its indexes, so that we can swap the files.
     */
    LockRelationOid(old_table_oid, AccessExclusiveLock as LOCKMODE);

    /*
     * Lock all indexes now, not only the clustering one: all indexes need to
     * have their files swapped. While doing that, store their relation
     * references in a zero-terminated array, to handle predicate locks below.
     */
    indexrels = NIL;
    foreach_oid!(ind_oid, ind_oid__state, ind_oids_old, {
        let index: Relation;

        index = index_open(ind_oid, AccessExclusiveLock as LOCKMODE);

        /*
         * Some things about the index may have changed before we locked the
         * index, such as ALTER INDEX RENAME.  We don't need to do anything
         * here to absorb those changes in the new index.
         */
        indexrels = lappend(indexrels, index as *mut c_void);
    });

    /*
     * Lock the OldHeap's TOAST relation exclusively - again, the lock is
     * needed to swap the files.
     */
    if OidIsValid((*(*OldHeap).rd_rel).reltoastrelid) {
        LockRelationOid(
            (*(*OldHeap).rd_rel).reltoastrelid,
            AccessExclusiveLock as LOCKMODE,
        );
    }

    /*
     * Tuples and pages of the old heap will be gone, but the heap will stay.
     */
    TransferPredicateLocksToHeapRelation(OldHeap);
    foreach_ptr!(RelationData, index, index__state, indexrels, {
        TransferPredicateLocksToHeapRelation(index);
        index_close(index, NoLock as LOCKMODE);
    });
    list_free(indexrels);

    /*
     * Flush WAL again, to make sure that all changes committed while we were
     * waiting for the exclusive lock are available for decoding.
     */
    XLogFlush(GetXLogInsertEndRecPtr());
    end_of_wal = GetFlushRecPtr(null_mut());

    /*
     * Apply the concurrent changes again. Indicate that the decoding worker
     * won't be needed anymore.
     */
    process_concurrent_changes(end_of_wal, chgcxt.as_mut_ptr(), true);

    /* Remember info about rel before closing OldHeap */
    relpersistence = (*(*OldHeap).rd_rel).relpersistence;
    is_system_catalog = IsSystemRelation(OldHeap);

    pgstat_progress_update_param(
        PROGRESS_REPACK_PHASE as c_int,
        PROGRESS_REPACK_PHASE_SWAP_REL_FILES as int64,
    );

    /*
     * Even ShareUpdateExclusiveLock should have prevented others from
     * creating / dropping indexes (even using the CONCURRENTLY option), so we
     * do not need to check whether the lists match.
     */
    forboth!(lc, ind_oids_old, lc2, ind_oids_new, {
        let ind_old: Oid = lfirst_oid(lc);
        let ind_new: Oid = lfirst_oid(lc2);
        let mut mapped_tables: [Oid; 4] = [0; 4];

        swap_relation_files(
            ind_old,
            ind_new,
            old_table_oid == RelationRelationId as Oid,
            false, /* swap_toast_by_content */
            true,
            InvalidTransactionId,
            InvalidMultiXactId,
            mapped_tables.as_mut_ptr(),
        );

        /* #ifdef USE_ASSERT_CHECKING */
        if ASSERT_CHECKING {
            /*
             * Concurrent processing is not supported for system relations, so
             * there should be no mapped tables.
             */
            let mut i: c_int = 0;
            while i < 4 {
                Assert!(!OidIsValid(*mapped_tables.as_ptr().offset(i as isize)));
                i += 1;
            }
        }
        /* #endif */
    });

    /* The new indexes must be visible for deletion. */
    CommandCounterIncrement();

    /* Close the old heap but keep lock until transaction commit. */
    table_close(OldHeap, NoLock as LOCKMODE);
    /* Close the new heap. (We didn't have to open its indexes). */
    table_close(NewHeap, NoLock as LOCKMODE);

    /* Cleanup what we don't need anymore. (And close the identity index.) */
    release_change_context(chgcxt.as_mut_ptr());

    /*
     * Swap the relations and their TOAST relations and TOAST indexes. This
     * also drops the new relation and its indexes.
     *
     * (System catalogs are currently not supported.)
     */
    Assert!(!is_system_catalog);
    finish_heap_swap(
        old_table_oid,
        new_table_oid,
        is_system_catalog,
        false, /* swap_toast_by_content */
        false,
        true,
        false, /* reindex */
        frozenXid,
        cutoffMulti,
        relpersistence,
    );
}

/*
 * Build indexes on NewHeap according to those on OldHeap.
 *
 * OldIndexes is the list of index OIDs on OldHeap. The contained indexes end
 * up locked using ShareUpdateExclusiveLock.
 *
 * A list of OIDs of the corresponding indexes created on NewHeap is
 * returned. The order of items does match, so we can use these arrays to swap
 * index storage.
 */
unsafe fn build_new_indexes(
    NewHeap: Relation,
    OldHeap: Relation,
    OldIndexes: *mut List,
) -> *mut List {
    let _ = OldHeap;
    let mut result: *mut List = NIL;

    pgstat_progress_update_param(
        PROGRESS_REPACK_PHASE as c_int,
        PROGRESS_REPACK_PHASE_REBUILD_INDEX as int64,
    );

    foreach_oid!(oldindex, oldindex__state, OldIndexes, {
        let newindex: Oid;
        let newName: *mut c_char;
        let ind: Relation;

        ind = index_open(oldindex, ShareUpdateExclusiveLock as LOCKMODE);

        newName = ChooseRelationName(
            get_rel_name(oldindex),
            null(),
            c"repacknew".as_ptr(),
            get_rel_namespace((*(*ind).rd_index).indrelid),
            false,
        );
        newindex = index_create_copy(
            NewHeap,
            INDEX_CREATE_SUPPRESS_PROGRESS as uint16,
            oldindex,
            (*(*ind).rd_rel).reltablespace,
            newName,
        );
        copy_index_constraints(ind, newindex, RelationGetRelid(NewHeap));
        result = lappend_oid(result, newindex);

        index_close(ind, NoLock as LOCKMODE);

        pgstat_progress_incr_param(PROGRESS_REPACK_INDEX_REBUILD_COUNT as c_int, 1);
    });

    result
}

/*
 * Create a transient copy of a constraint -- supported by a transient
 * copy of the index that supports the original constraint.
 *
 * When repacking a table that contains exclusion constraints, the executor
 * relies on these constraints being properly catalogued.  These copies are
 * to support that.
 *
 * We don't need the constraints for anything else (the original constraints
 * will be there once repack completes), so we add pg_depend entries so that
 * they are dropped when the transient table is dropped.
 */
unsafe fn copy_index_constraints(old_index: Relation, new_index_id: Oid, new_heap_id: Oid) {
    let mut skey = MaybeUninit::<ScanKeyData>::uninit();
    let rel: Relation;
    let desc: TupleDesc;
    let scan: SysScanDesc;
    let mut tup: HeapTuple;
    let mut objrel = MaybeUninit::<ObjectAddress>::uninit();

    rel = table_open(ConstraintRelationId as Oid, RowExclusiveLock as LOCKMODE);
    ObjectAddressSet(objrel.as_mut_ptr(), RelationRelationId as Oid, new_heap_id);

    /*
     * Retrieve the constraints supported by the old index and create an
     * identical one that points to the new index.
     */
    ScanKeyInit(
        skey.as_mut_ptr(),
        Anum_pg_constraint_conrelid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum((*(*old_index).rd_index).indrelid),
    );
    scan = systable_beginscan(
        rel,
        ConstraintRelidTypidNameIndexId as Oid,
        true,
        null_mut(),
        1,
        skey.as_mut_ptr(),
    );
    desc = RelationGetDescr(rel);
    loop {
        tup = systable_getnext(scan);
        if !HeapTupleIsValid(tup) {
            break;
        }

        let conform: Form_pg_constraint = GETSTRUCT(tup) as Form_pg_constraint;
        let oid: Oid;
        let mut values: [Datum; Natts_pg_constraint as usize] = [0; Natts_pg_constraint as usize];
        let nulls: [bool; Natts_pg_constraint as usize] = [false; Natts_pg_constraint as usize];
        let mut replaces: [bool; Natts_pg_constraint as usize] =
            [false; Natts_pg_constraint as usize];
        let new_tup: HeapTuple;
        let mut objcon = MaybeUninit::<ObjectAddress>::uninit();

        if (*conform).conindid != RelationGetRelid(old_index) {
            continue;
        }

        oid = GetNewOidWithIndex(
            rel,
            ConstraintOidIndexId as Oid,
            Anum_pg_constraint_oid as AttrNumber,
        );
        values[Anum_pg_constraint_oid as usize - 1] = ObjectIdGetDatum(oid);
        replaces[Anum_pg_constraint_oid as usize - 1] = true;
        values[Anum_pg_constraint_conrelid as usize - 1] = ObjectIdGetDatum(new_heap_id);
        replaces[Anum_pg_constraint_conrelid as usize - 1] = true;
        values[Anum_pg_constraint_conindid as usize - 1] = ObjectIdGetDatum(new_index_id);
        replaces[Anum_pg_constraint_conindid as usize - 1] = true;

        new_tup = heap_modify_tuple(
            tup,
            desc,
            values.as_ptr(),
            nulls.as_ptr(),
            replaces.as_ptr(),
        );

        /* Insert it into the catalog. */
        CatalogTupleInsert(rel, new_tup);

        /* Create a dependency so it's removed when we drop the new heap. */
        ObjectAddressSet(objcon.as_mut_ptr(), ConstraintRelationId as Oid, oid);
        recordDependencyOn(objcon.as_ptr(), objrel.as_ptr(), DEPENDENCY_AUTO);
    }
    systable_endscan(scan);

    table_close(rel, RowExclusiveLock as LOCKMODE);

    CommandCounterIncrement();
}

/*
 * Create a transient copy of attribute defaults.
 *
 * When repacking a table that has stored generated columns, the executor
 * relies on these entries to generate the values for them during apply of
 * concurrent operations.  These copies are there to support that.
 *
 * We don't need the defaults for anything else, so we add pg_depend entries
 * so that they are dropped when the transient table is dropped.
 */
unsafe fn copy_attribute_defaults(old_heap_oid: Oid, new_heap_oid: Oid) {
    pg_func!(copy_attribute_defaults);

    let mut skey = MaybeUninit::<ScanKeyData>::uninit();
    let rel: Relation;
    let att_rel: Relation;
    let scan: SysScanDesc;
    let mut def_tup: HeapTuple;
    let mut objrel = MaybeUninit::<ObjectAddress>::uninit();

    rel = table_open(AttrDefaultRelationId as Oid, RowExclusiveLock as LOCKMODE);
    att_rel = table_open(AttributeRelationId as Oid, RowExclusiveLock as LOCKMODE);

    ObjectAddressSet(objrel.as_mut_ptr(), RelationRelationId as Oid, new_heap_oid);

    ScanKeyInit(
        skey.as_mut_ptr(),
        Anum_pg_attrdef_adrelid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(old_heap_oid),
    );
    scan = systable_beginscan(
        rel,
        AttrDefaultIndexId as Oid,
        true,
        null_mut(),
        1,
        skey.as_mut_ptr(),
    );
    loop {
        def_tup = systable_getnext(scan);
        if !HeapTupleIsValid(def_tup) {
            break;
        }

        let adform: Form_pg_attrdef;
        let oid: Oid;
        /* uninitialized in the C; heap_modify_tuple reads only the replaced entries */
        let mut def_values: [Datum; Natts_pg_attrdef as usize] = [0; Natts_pg_attrdef as usize];
        /* uninitialized in the C; heap_modify_tuple reads only the replaced entries */
        let mut def_nulls: [bool; Natts_pg_attrdef as usize] = [false; Natts_pg_attrdef as usize];
        let mut def_replaces: [bool; Natts_pg_attrdef as usize] =
            [false; Natts_pg_attrdef as usize];
        /* uninitialized in the C; heap_modify_tuple reads only the replaced entries */
        let mut att_values: [Datum; Natts_pg_attribute as usize] = [0; Natts_pg_attribute as usize];
        /* uninitialized in the C; heap_modify_tuple reads only the replaced entries */
        let mut att_nulls: [bool; Natts_pg_attribute as usize] =
            [false; Natts_pg_attribute as usize];
        let mut att_replaces: [bool; Natts_pg_attribute as usize] =
            [false; Natts_pg_attribute as usize];
        let new_def_tup: HeapTuple;
        let att_tup: HeapTuple;
        let new_att_tup: HeapTuple;
        let mut objad = MaybeUninit::<ObjectAddress>::uninit();

        adform = GETSTRUCT(def_tup) as Form_pg_attrdef;
        Assert!((*adform).adrelid == old_heap_oid);

        /*
         * Insert a new tuple that's identical to the existing one, other than
         * its OID and the relation it refers to.
         */
        oid = GetNewOidWithIndex(
            rel,
            AttrDefaultOidIndexId as Oid,
            Anum_pg_attrdef_oid as AttrNumber,
        );
        def_values[Anum_pg_attrdef_oid as usize - 1] = ObjectIdGetDatum(oid);
        def_nulls[Anum_pg_attrdef_oid as usize - 1] = false;
        def_replaces[Anum_pg_attrdef_oid as usize - 1] = true;
        def_values[Anum_pg_attrdef_adrelid as usize - 1] = ObjectIdGetDatum(new_heap_oid);
        def_nulls[Anum_pg_attrdef_adrelid as usize - 1] = false;
        def_replaces[Anum_pg_attrdef_adrelid as usize - 1] = true;
        new_def_tup = heap_modify_tuple(
            def_tup,
            RelationGetDescr(rel),
            def_values.as_ptr(),
            def_nulls.as_ptr(),
            def_replaces.as_ptr(),
        );
        CatalogTupleInsert(rel, new_def_tup);

        /* Set atthasdef for this attribute in the transient table */
        att_tup = SearchSysCache2(
            ATTNUM,
            ObjectIdGetDatum(new_heap_oid),
            ObjectIdGetDatum((*adform).adnum as Oid),
        );
        if !HeapTupleIsValid(att_tup) {
            elog!(
                ERROR,
                "cache lookup failed for attribute %d of relation %u",
                (*adform).adnum as c_int,
                new_heap_oid
            );
        }
        att_values[Anum_pg_attribute_atthasdef as usize - 1] = BoolGetDatum(true);
        att_nulls[Anum_pg_attribute_atthasdef as usize - 1] = false;
        att_replaces[Anum_pg_attribute_atthasdef as usize - 1] = true;
        new_att_tup = heap_modify_tuple(
            att_tup,
            RelationGetDescr(att_rel),
            att_values.as_ptr(),
            att_nulls.as_ptr(),
            att_replaces.as_ptr(),
        );
        CatalogTupleUpdate(att_rel, &raw mut (*new_att_tup).t_self, new_att_tup);
        ReleaseSysCache(att_tup);

        /* Add a pg_depend record so it's removed with the transient table */
        ObjectAddressSet(objad.as_mut_ptr(), AttrDefaultRelationId as Oid, oid);
        recordDependencyOn(objad.as_ptr(), objrel.as_ptr(), DEPENDENCY_AUTO);
    }
    systable_endscan(scan);

    table_close(rel, RowExclusiveLock as LOCKMODE);
    table_close(att_rel, RowExclusiveLock as LOCKMODE);

    CommandCounterIncrement();
}

/*
 * Try to start a background worker to perform logical decoding of data
 * changes applied to relation while REPACK CONCURRENTLY is copying its
 * contents to a new table.
 */
unsafe fn start_repack_decoding_worker(relid: Oid) {
    pg_func!(start_repack_decoding_worker);

    let size: Size;
    let shared: *mut DecodingWorkerShared;
    let mq: *mut shm_mq;
    /* uninitialized in the C; memset below */
    let mut bgw: BackgroundWorker = MaybeUninit::zeroed().assume_init();

    decoding_worker = palloc0_object::<DecodingWorker>();

    /* Setup shared memory. */
    size = BUFFERALIGN(offset_of!(DecodingWorkerShared, error_queue))
        + BUFFERALIGN(REPACK_ERROR_QUEUE_SIZE as usize);
    (*decoding_worker).seg = dsm_create(size, 0);

    shared = dsm_segment_address((*decoding_worker).seg) as *mut DecodingWorkerShared;
    (*shared).initialized = false;
    (*shared).lsn_upto = InvalidXLogRecPtr as XLogRecPtr;
    (*shared).done = false;
    SharedFileSetInit(&raw mut (*shared).sfs, (*decoding_worker).seg);
    (*shared).last_exported = -1;
    SpinLockInit(&raw mut (*shared).mutex);
    (*shared).dbid = MyDatabaseId;

    /*
     * This is the UserId set in cluster_rel(). Security context shouldn't be
     * needed for decoding worker.
     */
    (*shared).roleid = GetUserId();
    (*shared).relid = relid;
    ConditionVariableInit(&raw mut (*shared).cv);
    (*shared).backend_pid = MyProcPid as pid_t;
    (*shared).backend_proc_number = MyProcNumber;

    /*
     * Transmit any relevant settings to the worker too.  These would override
     * any role- or database-level configuration with that from this session.
     */
    (*shared).lock_timeout = LockTimeout;
    (*shared).transaction_timeout = TransactionTimeout;
    (*shared).temp_file_limit = temp_file_limit;

    mq = shm_mq_create(
        BUFFERALIGN((&raw mut (*shared).error_queue).cast::<c_char>() as usize) as *mut c_char
            as *mut c_void,
        REPACK_ERROR_QUEUE_SIZE as Size,
    );
    shm_mq_set_receiver(mq, MyProc);

    (*decoding_worker).error_mqh = shm_mq_attach(mq, (*decoding_worker).seg, null_mut());

    memset(
        (&raw mut bgw).cast::<c_void>(),
        0,
        size_of::<BackgroundWorker>(),
    );
    snprintf!(
        bgw.bgw_name.as_mut_ptr(),
        BGW_MAXLEN as usize,
        "REPACK decoding worker for relation \"%s\"",
        get_rel_name(relid)
    );
    snprintf!(
        bgw.bgw_type.as_mut_ptr(),
        BGW_MAXLEN as usize,
        "REPACK decoding worker"
    );
    bgw.bgw_flags = BGWORKER_SHMEM_ACCESS | BGWORKER_BACKEND_DATABASE_CONNECTION;
    bgw.bgw_start_time = BgWorkerStart_RecoveryFinished;
    bgw.bgw_restart_time = BGW_NEVER_RESTART;
    snprintf!(
        bgw.bgw_library_name.as_mut_ptr(),
        MAXPGPATH as usize,
        "postgres"
    );
    snprintf!(
        bgw.bgw_function_name.as_mut_ptr(),
        BGW_MAXLEN as usize,
        "RepackWorkerMain"
    );
    bgw.bgw_main_arg = UInt32GetDatum(dsm_segment_handle((*decoding_worker).seg));
    bgw.bgw_notify_pid = MyProcPid as pid_t;

    if !RegisterDynamicBackgroundWorker(&raw mut bgw, &raw mut (*decoding_worker).handle) {
        ereport!(
            ERROR,
            errcode(ERRCODE_CONFIGURATION_LIMIT_EXCEEDED),
            errmsg!("out of background worker slots"),
            errhint!(
                "You might need to increase \"%s\".",
                c"max_worker_processes".as_ptr()
            )
        );
    }

    /*
     * Now that the worker is registered, connect the error message queue to
     * it.
     */
    shm_mq_set_handle((*decoding_worker).error_mqh, (*decoding_worker).handle);

    /*
     * Make sure the worker has started before we wait for it to initialize
     * decoding below, so that the failure-to-start case does not hang
     * forever.
     */
    wait_for_repack_decoding_worker();

    /*
     * The decoding setup must be done before the caller can have XID assigned
     * for any reason, otherwise the worker might end up in a deadlock,
     * waiting for the caller's transaction to end. Therefore wait here until
     * the worker indicates that it has the logical decoding initialized.
     */
    ConditionVariablePrepareToSleep(&raw mut (*shared).cv);
    loop {
        let initialized: bool;

        SpinLockAcquire(&raw mut (*shared).mutex);
        initialized = (*shared).initialized;
        SpinLockRelease(&raw mut (*shared).mutex);

        if initialized {
            break;
        }

        ConditionVariableSleep(
            &raw mut (*shared).cv,
            WAIT_EVENT_REPACK_WORKER_EXPORT as uint32,
        );
    }
    ConditionVariableCancelSleep();
}

/*
 * Wait for the decoding worker to start up, and throw an error if it fails
 * to do so.
 *
 * This is similar to WaitForParallelWorkersToAttach(). The only reliable way
 * to tell a worker that failed to start (fork failure, or an exit before it
 * attached) from one that is merely slow is to check whether it became the
 * sender on the error message queue. If it stopped without attaching, nothing
 * was queued and we report the generic failure ourselves. If it attached, any
 * error it reported is in the queue and is thrown when we process pending
 * messages, either here or later while we wait for it to initialize decoding.
 */
unsafe fn wait_for_repack_decoding_worker() {
    pg_func!(wait_for_repack_decoding_worker);

    loop {
        let status: BgwHandleStatus;
        let mq: *mut shm_mq;
        let rc: c_int;
        /* uninitialized in the C; filled in by GetBackgroundWorkerPid */
        let mut pid: pid_t = 0;

        /*
         * This will process any repack messages that are pending and it may
         * also throw an error propagated from a worker.
         */
        CHECK_FOR_INTERRUPTS();

        /* If error_mqh is NULL, the worker has exited cleanly */
        if (*decoding_worker).error_mqh.is_null() {
            break;
        }

        status = GetBackgroundWorkerPid((*decoding_worker).handle, &raw mut pid);
        if status == BGWH_STARTED {
            /* Has the worker attached to the error message queue? */
            mq = shm_mq_get_queue((*decoding_worker).error_mqh);
            if !shm_mq_get_sender(mq).is_null() {
                break;
            }
        } else if status == BGWH_STOPPED {
            /*
             * If the worker stopped without attaching to the error message
             * queue, throw an error. Otherwise, assume it attached and
             * reported an error before exiting, so mark it attached and let
             * the next attempt to process pending messages, here or later
             * while the initial snapshot is set up, throw that error.
             */
            mq = shm_mq_get_queue((*decoding_worker).error_mqh);
            if shm_mq_get_sender(mq).is_null() {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                    errmsg!("REPACK decoding worker failed to start"),
                    errhint!("More details may be available in the server log.")
                );
            }
            break;
        }

        /* Worker neither started or stopped yet, so wait. */
        rc = WaitLatch(
            MyLatch,
            WL_LATCH_SET | WL_EXIT_ON_PM_DEATH,
            -1,
            WAIT_EVENT_BGWORKER_STARTUP as uint32,
        );

        if (rc & WL_LATCH_SET) != 0 {
            ResetLatch(MyLatch);
        }
    }
}

/*
 * Stop the decoding worker and cleanup the related resources.
 *
 * The worker stops on its own when it knows there is no more work to do, but
 * we need to stop it explicitly at least on ERROR in the launching backend.
 */
unsafe fn stop_repack_decoding_worker() {
    pg_func!(stop_repack_decoding_worker);

    /* Nothing to do if no worker was set up. */
    if decoding_worker.is_null() {
        return;
    }

    /* Terminate the decoding worker, if one is running */
    if !(*decoding_worker).handle.is_null() {
        TerminateBackgroundWorker((*decoding_worker).handle);
    }

    /*
     * The error queue should have already been nulled out during worker
     * shutdown, but if that didn't happen, do it now.
     */
    if !(*decoding_worker).error_mqh.is_null() {
        shm_mq_detach((*decoding_worker).error_mqh);
        (*decoding_worker).error_mqh = null_mut();
    }

    /*
     * Cancel any sleep on the condition variable before detaching the shared
     * memory segment, because the CV lives in that segment.  Otherwise later
     * cleanup would touch freed memory.
     */
    ConditionVariableCancelSleep();

    /*
     * We can't finish the REPACK command until the worker has exited.  This
     * means, in particular, that we can't respond to interrupts at this
     * stage.
     */
    if !(*decoding_worker).handle.is_null() {
        let status: BgwHandleStatus;

        HOLD_INTERRUPTS();
        status = WaitForBackgroundWorkerShutdown((*decoding_worker).handle);
        RESUME_INTERRUPTS();

        if status == BGWH_POSTMASTER_DIED {
            ereport!(
                FATAL,
                errcode(ERRCODE_ADMIN_SHUTDOWN),
                errmsg!("postmaster exited during REPACK command")
            );
        }
    }

    /*
     * Detach from the shared memory segment only now that the worker is gone.
     * The worker attaches to the shared file set after it maps the segment,
     * so detaching any earlier can destroy the file set under a worker that
     * is still starting up.
     */
    if !(*decoding_worker).seg.is_null() {
        dsm_detach((*decoding_worker).seg);
        (*decoding_worker).seg = null_mut();
    }

    pfree(decoding_worker as *mut c_void);
    decoding_worker = null_mut();
}

/* stop_repack_decoding_worker, wrapped as a before_shmem_exit callback */
unsafe extern "C" fn stop_repack_decoding_worker_cb(_code: c_int, _arg: Datum) {
    stop_repack_decoding_worker();
}

/*
 * Get the initial snapshot from the decoding worker.
 */
unsafe fn get_initial_snapshot(worker: *mut DecodingWorker) -> Snapshot {
    let shared: *mut DecodingWorkerShared;
    let mut fname = MaybeUninit::<[c_char; MAXPGPATH as usize]>::uninit();
    let file: *mut BufFile;
    /* uninitialized in the C; filled in by BufFileReadExact */
    let mut snap_size: Size = 0;
    let snap_space: *mut c_char;
    let snapshot: Snapshot;

    shared = dsm_segment_address((*worker).seg) as *mut DecodingWorkerShared;

    /*
     * The worker needs to initialize the logical decoding, which usually
     * takes some time. Therefore it makes sense to prepare for the sleep
     * first.
     */
    ConditionVariablePrepareToSleep(&raw mut (*shared).cv);
    loop {
        let last_exported: c_int;

        SpinLockAcquire(&raw mut (*shared).mutex);
        last_exported = (*shared).last_exported;
        SpinLockRelease(&raw mut (*shared).mutex);

        /*
         * Has the worker exported the file we are waiting for?
         */
        if last_exported == WORKER_FILE_SNAPSHOT {
            break;
        }

        ConditionVariableSleep(
            &raw mut (*shared).cv,
            WAIT_EVENT_REPACK_WORKER_EXPORT as uint32,
        );
    }
    ConditionVariableCancelSleep();

    /* Read the snapshot from a file. */
    DecodingWorkerFileName(
        fname.as_mut_ptr().cast::<c_char>(),
        (*shared).relid,
        WORKER_FILE_SNAPSHOT as uint32,
    );
    file = BufFileOpenFileSet(
        &raw mut (*shared).sfs.fs,
        fname.as_ptr().cast::<c_char>(),
        O_RDONLY,
        false,
    );
    BufFileReadExact(
        file,
        (&raw mut snap_size).cast::<c_void>(),
        size_of::<Size>(),
    );
    snap_space = palloc(snap_size) as *mut c_char;
    BufFileReadExact(file, snap_space as *mut c_void, snap_size);
    BufFileClose(file);

    /* Restore it. */
    snapshot = RestoreSnapshot(snap_space);
    pfree(snap_space as *mut c_void);

    snapshot
}

/*
 * Generate worker's file name into 'fname', which must be of size MAXPGPATH.
 * If relations of the same 'relid' happen to be processed at the same time,
 * they must be from different databases and therefore different backends must
 * be involved.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DecodingWorkerFileName(fname: *mut c_char, relid: Oid, seq: uint32) {
    /* The PID is already present in the fileset name, so we needn't add it */
    snprintf!(fname, MAXPGPATH as usize, "%u-%u", relid, seq);
}

/*
 * Handle receipt of an interrupt indicating a repack worker message.
 *
 * Note: this is called within a signal handler!  All we can do is set
 * a flag that will cause the next CHECK_FOR_INTERRUPTS() to invoke
 * ProcessRepackMessages().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn HandleRepackMessageInterrupt() {
    write_volatile(&raw mut InterruptPending, true as sig_atomic_t);
    write_volatile(&raw mut RepackMessagePending, true as sig_atomic_t);
    SetLatch(MyLatch);
}

/*
 * Process any queued protocol messages received from the repack worker.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ProcessRepackMessages() {
    pg_func!(ProcessRepackMessages);

    let oldcontext: MemoryContext;
    static mut hpm_context: MemoryContext = null_mut();

    /*
     * Nothing to do if we haven't launched the worker yet or have already
     * terminated it. Stopping the worker detaches the error message queue
     * before clearing decoding_worker, so also bail out once error_mqh is
     * gone.
     */
    if decoding_worker.is_null() || (*decoding_worker).error_mqh.is_null() {
        return;
    }

    /*
     * This is invoked from ProcessInterrupts(), and since some of the
     * functions it calls contain CHECK_FOR_INTERRUPTS(), there is a potential
     * for recursive calls if more signals are received while this runs.  It's
     * unclear that recursive entry would be safe, and it doesn't seem useful
     * even if it is safe, so let's block interrupts until done.
     */
    HOLD_INTERRUPTS();

    /*
     * Moreover, CurrentMemoryContext might be pointing almost anywhere.  We
     * don't want to risk leaking data into long-lived contexts, so let's do
     * our work here in a private context that we can reset on each use.
     */
    if hpm_context.is_null() {
        /* first time through? */
        hpm_context = AllocSetContextCreate(
            TopMemoryContext,
            c"ProcessRepackMessages",
            /* ALLOCSET_DEFAULT_SIZES */
            ALLOCSET_DEFAULT_MINSIZE as Size,
            ALLOCSET_DEFAULT_INITSIZE as Size,
            ALLOCSET_DEFAULT_MAXSIZE as Size,
        );
    } else {
        MemoryContextReset(hpm_context);
    }

    oldcontext = MemoryContextSwitchTo(hpm_context);

    /* OK to process messages.  Reset the flag saying there are more to do. */
    write_volatile(&raw mut RepackMessagePending, false as sig_atomic_t);

    /*
     * Read messages from the worker, but stop if the error queue disappears,
     * which happens when a PqRepackMsg_Terminate is received; or as soon as
     * no more messages can be read without blocking.  Messages are
     * infrequent, so no point optimizing stringinfo allocation.
     */
    'out: while !(*decoding_worker).error_mqh.is_null() {
        let res: shm_mq_result;
        /* uninitialized in the C; filled in by shm_mq_receive */
        let mut nbytes: Size = 0;
        /* uninitialized in the C; filled in by shm_mq_receive */
        let mut data: *mut c_void = null_mut();
        let mut msg = MaybeUninit::<StringInfoData>::uninit();

        res = shm_mq_receive(
            (*decoding_worker).error_mqh,
            &raw mut nbytes,
            &raw mut data,
            true,
        );
        match res {
            SHM_MQ_SUCCESS => {
                initStringInfo(msg.as_mut_ptr());
                appendBinaryStringInfo(msg.as_mut_ptr(), data, nbytes as c_int);
                ProcessRepackMessage(msg.as_mut_ptr());
                pfree((*msg.as_ptr()).data as *mut c_void);
            }

            SHM_MQ_WOULD_BLOCK => {
                /* no more messages to process for now */
                break 'out;
            }

            SHM_MQ_DETACHED => {
                /*
                 * Normal worker stop sends a Terminate message, causing
                 * ProcessRepackMessage to set error_mqh to NULL, thus exiting
                 * this loop; so this case should never happen.  If it does,
                 * the worker terminated abnormally, so report that.
                 */
                ereport!(
                    ERROR,
                    errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                    errmsg!("lost connection to REPACK decoding worker"),
                    errhint!("More details may be available in the server log.")
                );
            }

            _ => {}
        }
    }

    /* out: */
    MemoryContextSwitchTo(oldcontext);

    /* Might as well clear the context on our way out */
    MemoryContextReset(hpm_context);

    RESUME_INTERRUPTS();
}

/*
 * Process a single protocol message received from a repack worker.
 */
unsafe fn ProcessRepackMessage(msg: StringInfo) {
    pg_func!(ProcessRepackMessage);

    let msgtype: c_char;

    msgtype = pq_getmsgbyte(msg) as c_char;

    match msgtype as u8 {
        PqMsg_ErrorResponse | PqMsg_NoticeResponse => {
            /* uninitialized in the C; filled in by pq_parse_errornotice */
            let mut edata: ErrorData = MaybeUninit::zeroed().assume_init();

            /* Parse ErrorResponse or NoticeResponse. */
            pq_parse_errornotice(msg, &raw mut edata);

            /* Death of a worker isn't enough justification for suicide. */
            edata.elevel = Min(edata.elevel, ERROR);

            /*
             * Add a context line to show that this is a message
             * propagated from the worker.  Otherwise, it can sometimes be
             * confusing to understand what actually happened.
             */
            if !edata.context.is_null() {
                edata.context = psprintf!(
                    "%s\n%s",
                    edata.context,
                    gettext(c"REPACK decoding worker".as_ptr())
                );
            } else {
                edata.context = pstrdup(gettext(c"REPACK decoding worker".as_ptr()));
            }

            /* Rethrow error or print notice. */
            ThrowErrorData(&raw mut edata);
        }

        PqRepackMsg_Terminate => {
            /*
             * The worker has completed its work; stop watching its message
             * queue now for orderly shutdown.
             */
            shm_mq_detach((*decoding_worker).error_mqh);
            (*decoding_worker).error_mqh = null_mut();
        }

        _ => {
            elog!(
                ERROR,
                "unrecognized message type received from decoding worker: %c (message length %d bytes)",
                msgtype as c_int,
                (*msg).len
            );
        }
    }
}
