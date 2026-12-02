/*-------------------------------------------------------------------------
 *
 * indexcmds.rs
 *	  POSTGRES define and remove index code.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/commands/indexcmds.rs
 *
 * Ported from indexcmds.c.
 *
 *-------------------------------------------------------------------------
 */
#![allow(non_snake_case)]

use core::ffi::{c_char, c_int, c_void};
use core::mem::{MaybeUninit, offset_of, size_of, zeroed};
use core::ptr::null_mut;

use pg_sys::libc::{memcmp, memcpy, strcmp, strcpy, strlen};
use pg_sys::*;

pg_check_decl!(CheckIndexCompatible(_, _, _, _, _));
pg_check_decl!(WaitForOlderSnapshots(_, _));
pg_check_decl!(DefineIndex(_, _, _, _, _, _, _, _, _, _, _, _));
pg_check_decl!(ResolveOpClass(_, _, _, _));
pg_check_decl!(GetDefaultOpClass(_, _));
pg_check_decl!(GetOperatorFromCompareType(_, _, _, _, _));
pg_check_decl!(makeObjectName(_, _, _));
pg_check_decl!(ChooseRelationName(_, _, _, _, _));
pg_check_decl!(ExecReindex(_, _, _));
pg_check_decl!(IndexSetParentIndex(_, _));

/*
 * callback argument type for RangeVarCallbackForReindexIndex()
 */
#[repr(C)]
struct ReindexIndexCallbackState {
    params: ReindexParams, /* options from statement */
    locked_table_oid: Oid, /* tracks previously locked table */
}

/* Layout as the C compiler gives it (sizeof/offsetof against the 19.0 headers). */
const _: () = assert!(size_of::<ReindexIndexCallbackState>() == 12);
const _: () = assert!(offset_of!(ReindexIndexCallbackState, params) == 0);
const _: () = assert!(offset_of!(ReindexIndexCallbackState, locked_table_oid) == 8);

/*
 * callback arguments for reindex_error_callback()
 */
#[repr(C)]
struct ReindexErrorInfo {
    relname: *mut c_char,
    relnamespace: *mut c_char,
    relkind: c_char,
}

/* Layout as the C compiler gives it (sizeof/offsetof against the 19.0 headers). */
const _: () = assert!(size_of::<ReindexErrorInfo>() == 24);
const _: () = assert!(offset_of!(ReindexErrorInfo, relname) == 0);
const _: () = assert!(offset_of!(ReindexErrorInfo, relnamespace) == 8);
const _: () = assert!(offset_of!(ReindexErrorInfo, relkind) == 16);

/*
 * ReindexRelationConcurrently's local typedef, at file level here.
 */
#[repr(C)]
struct ReindexIndexInfo {
    indexId: Oid,
    tableId: Oid,
    amId: Oid,
    safe: bool, /* for set_indexsafe_procflags */
}

/* Layout as the C compiler gives it (sizeof/offsetof against the 19.0 headers). */
const _: () = assert!(size_of::<ReindexIndexInfo>() == 16);
const _: () = assert!(offset_of!(ReindexIndexInfo, indexId) == 0);
const _: () = assert!(offset_of!(ReindexIndexInfo, tableId) == 4);
const _: () = assert!(offset_of!(ReindexIndexInfo, amId) == 8);
const _: () = assert!(offset_of!(ReindexIndexInfo, safe) == 12);

/*
 * CheckIndexCompatible
 *		Determine whether an existing index definition is compatible with a
 *		prospective index definition, such that the existing index storage
 *		could become the storage of the new index, avoiding a rebuild.
 *
 * 'oldId': the OID of the existing index
 * 'accessMethodName': name of the AM to use.
 * 'attributeList': a list of IndexElem specifying columns and expressions
 *		to index on.
 * 'exclusionOpNames': list of names of exclusion-constraint operators,
 *		or NIL if not an exclusion constraint.
 * 'isWithoutOverlaps': true iff this index has a WITHOUT OVERLAPS clause.
 *
 * This is tailored to the needs of ALTER TABLE ALTER TYPE, which recreates
 * any indexes that depended on a changing column from their pg_get_indexdef
 * or pg_get_constraintdef definitions.  We omit some of the sanity checks of
 * DefineIndex.  We assume that the old and new indexes have the same number
 * of columns and that if one has an expression column or predicate, both do.
 * Errors arising from the attribute list still apply.
 *
 * Most column type changes that can skip a table rewrite do not invalidate
 * indexes.  We acknowledge this when all operator classes, collations and
 * exclusion operators match.  Though we could further permit intra-opfamily
 * changes for btree and hash indexes, that adds subtle complexity with no
 * concrete benefit for core types. Note, that INCLUDE columns aren't
 * checked by this function, for them it's enough that table rewrite is
 * skipped.
 *
 * When a comparison or exclusion operator has a polymorphic input type, the
 * actual input types must also match.  This defends against the possibility
 * that operators could vary behavior in response to get_fn_expr_argtype().
 * At present, this hazard is theoretical: check_exclusion_constraint() and
 * all core index access methods decline to set fn_expr for such calls.
 *
 * We do not yet implement a test to verify compatibility of expression
 * columns or predicates, so assume any such index is incompatible.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CheckIndexCompatible(
    oldId: Oid,
    accessMethodName: *const c_char,
    attributeList: *const List,
    exclusionOpNames: *const List,
    isWithoutOverlaps: bool,
) -> bool {
    pg_func!(CheckIndexCompatible);
    let isconstraint: bool;
    let typeIds: *mut Oid;
    let collationIds: *mut Oid;
    let opclassIds: *mut Oid;
    let opclassOptions: *mut Datum;
    let accessMethodId: Oid;
    let relationId: Oid;
    let mut tuple: HeapTuple;
    let indexForm: Form_pg_index;
    let accessMethodForm: Form_pg_am;
    let amRoutine: *const IndexAmRoutine;
    let amcanorder: bool;
    let amsummarizing: bool;
    let coloptions: *mut int16;
    let indexInfo: *mut IndexInfo;
    let numberOfAttributes: c_int;
    let old_natts: c_int;
    let mut ret: bool;
    let old_indclass: *mut oidvector;
    let old_indcollation: *mut oidvector;
    let irel: Relation;
    let mut i: c_int;
    let mut d: Datum;

    /* Caller should already have the relation locked in some way. */
    relationId = IndexGetRelation(oldId, false);

    /*
     * We can pretend isconstraint = false unconditionally.  It only serves to
     * decide the text of an error message that should never happen for us.
     */
    isconstraint = false;

    numberOfAttributes = list_length(attributeList);
    Assert!(numberOfAttributes > 0);
    Assert!(numberOfAttributes <= INDEX_MAX_KEYS);

    /* look up the access method */
    tuple = SearchSysCache1(AMNAME, PointerGetDatum(accessMethodName));
    if !HeapTupleIsValid(tuple) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!("access method \"%s\" does not exist", accessMethodName)
        );
    }
    accessMethodForm = GETSTRUCT(tuple) as Form_pg_am;
    accessMethodId = (*accessMethodForm).oid;
    amRoutine = GetIndexAmRoutine((*accessMethodForm).amhandler);
    ReleaseSysCache(tuple);

    amcanorder = (*amRoutine).amcanorder;
    amsummarizing = (*amRoutine).amsummarizing;

    /*
     * Compute the operator classes, collations, and exclusion operators for
     * the new index, so we can test whether it's compatible with the existing
     * one.  Note that ComputeIndexAttrs might fail here, but that's OK:
     * DefineIndex would have failed later.  Our attributeList contains only
     * key attributes, thus we're filling ii_NumIndexAttrs and
     * ii_NumIndexKeyAttrs with same value.
     */
    indexInfo = makeIndexInfo(
        numberOfAttributes,
        numberOfAttributes,
        accessMethodId,
        NIL,
        NIL,
        false,
        false,
        false,
        false,
        amsummarizing,
        isWithoutOverlaps,
    );
    typeIds = palloc_array::<Oid>(numberOfAttributes as Size);
    collationIds = palloc_array::<Oid>(numberOfAttributes as Size);
    opclassIds = palloc_array::<Oid>(numberOfAttributes as Size);
    opclassOptions = palloc_array::<Datum>(numberOfAttributes as Size);
    coloptions = palloc_array::<int16>(numberOfAttributes as Size);
    ComputeIndexAttrs(
        null_mut(),
        indexInfo,
        typeIds,
        collationIds,
        opclassIds,
        opclassOptions,
        coloptions,
        attributeList,
        exclusionOpNames,
        relationId,
        accessMethodName,
        accessMethodId,
        amcanorder,
        isconstraint,
        isWithoutOverlaps,
        InvalidOid,
        0,
        null_mut(),
    );

    /* Get the soon-obsolete pg_index tuple. */
    tuple = SearchSysCache1(INDEXRELID, ObjectIdGetDatum(oldId));
    if !HeapTupleIsValid(tuple) {
        elog!(ERROR, "cache lookup failed for index %u", oldId);
    }
    indexForm = GETSTRUCT(tuple) as Form_pg_index;

    /*
     * We don't assess expressions or predicates; assume incompatibility.
     * Also, if the index is invalid for any reason, treat it as incompatible.
     */
    if !(heap_attisnull(tuple, Anum_pg_index_indpred as c_int, null_mut())
        && heap_attisnull(tuple, Anum_pg_index_indexprs as c_int, null_mut())
        && (*indexForm).indisvalid)
    {
        ReleaseSysCache(tuple);
        return false;
    }

    /* Any change in operator class or collation breaks compatibility. */
    old_natts = (*indexForm).indnkeyatts as c_int;
    Assert!(old_natts == numberOfAttributes);

    d = SysCacheGetAttrNotNull(INDEXRELID, tuple, Anum_pg_index_indcollation as AttrNumber);
    old_indcollation = DatumGetPointer(d) as *mut oidvector;

    d = SysCacheGetAttrNotNull(INDEXRELID, tuple, Anum_pg_index_indclass as AttrNumber);
    old_indclass = DatumGetPointer(d) as *mut oidvector;

    ret = memcmp(
        (&raw const (*old_indclass).values).cast::<c_void>(),
        opclassIds.cast::<c_void>(),
        (old_natts as Size).wrapping_mul(size_of::<Oid>()) as _,
    ) == 0
        && memcmp(
            (&raw const (*old_indcollation).values).cast::<c_void>(),
            collationIds.cast::<c_void>(),
            (old_natts as Size).wrapping_mul(size_of::<Oid>()) as _,
        ) == 0;

    ReleaseSysCache(tuple);

    if !ret {
        return false;
    }

    /* For polymorphic opcintype, column type changes break compatibility. */
    irel = index_open(oldId, AccessShareLock as LOCKMODE); /* caller probably has a lock */
    i = 0;
    while i < old_natts {
        if IsPolymorphicType(get_opclass_input_type(*opclassIds.offset(i as isize)))
            && (*TupleDescAttr((*irel).rd_att, i)).atttypid != *typeIds.offset(i as isize)
        {
            ret = false;
            break;
        }
        i += 1;
    }

    /* Any change in opclass options break compatibility. */
    if ret {
        let oldOpclassOptions: *mut Datum = palloc_array::<Datum>(old_natts as Size);

        i = 0;
        while i < old_natts {
            *oldOpclassOptions.offset(i as isize) = get_attoptions(oldId, (i + 1) as int16);
            i += 1;
        }

        ret = CompareOpclassOptions(oldOpclassOptions, opclassOptions, old_natts);

        pfree(oldOpclassOptions.cast());
    }

    /* Any change in exclusion operator selections breaks compatibility. */
    if ret && !(*indexInfo).ii_ExclusionOps.is_null() {
        let mut old_operators: *mut Oid = null_mut();
        let mut old_procs: *mut Oid = null_mut();
        let mut old_strats: *mut uint16 = null_mut();

        RelationGetExclusionInfo(
            irel,
            &raw mut old_operators,
            &raw mut old_procs,
            &raw mut old_strats,
        );
        ret = memcmp(
            old_operators.cast::<c_void>(),
            (*indexInfo).ii_ExclusionOps.cast::<c_void>(),
            (old_natts as Size).wrapping_mul(size_of::<Oid>()) as _,
        ) == 0;

        /* Require an exact input type match for polymorphic operators. */
        if ret {
            i = 0;
            while i < old_natts && ret {
                let mut left: Oid = 0;
                let mut right: Oid = 0;

                op_input_types(
                    *(*indexInfo).ii_ExclusionOps.offset(i as isize),
                    &raw mut left,
                    &raw mut right,
                );
                if (IsPolymorphicType(left) || IsPolymorphicType(right))
                    && (*TupleDescAttr((*irel).rd_att, i)).atttypid != *typeIds.offset(i as isize)
                {
                    ret = false;
                    break;
                }
                i += 1;
            }
        }
    }

    index_close(irel, NoLock as LOCKMODE);
    ret
}

/*
 * CompareOpclassOptions
 *
 * Compare per-column opclass options which are represented by arrays of text[]
 * datums.  Both elements of arrays and array themselves can be NULL.
 */
unsafe fn CompareOpclassOptions(opts1: *const Datum, opts2: *const Datum, natts: c_int) -> bool {
    let mut i: c_int;
    let mut fm = MaybeUninit::<FmgrInfo>::uninit();

    if opts1.is_null() && opts2.is_null() {
        return true;
    }

    fmgr_info(F_ARRAY_EQ as Oid, fm.as_mut_ptr());
    i = 0;
    while i < natts {
        let opt1: Datum = if !opts1.is_null() {
            *opts1.offset(i as isize)
        } else {
            0 as Datum
        };
        let opt2: Datum = if !opts2.is_null() {
            *opts2.offset(i as isize)
        } else {
            0 as Datum
        };

        if opt1 == 0 as Datum {
            if opt2 == 0 as Datum {
                i += 1;
                continue;
            } else {
                return false;
            }
        } else if opt2 == 0 as Datum {
            return false;
        }

        /*
         * Compare non-NULL text[] datums.  Use C collation to enforce binary
         * equivalence of texts, because we don't know anything about the
         * semantics of opclass options.
         */
        if !DatumGetBool(FunctionCall2Coll(
            fm.as_mut_ptr(),
            C_COLLATION_OID as Oid,
            opt1,
            opt2,
        )) {
            return false;
        }
        i += 1;
    }

    true
}

/*
 * WaitForOlderSnapshots
 *
 * Wait for transactions that might have an older snapshot than the given xmin
 * limit, because it might not contain tuples deleted just before it has
 * been taken. Obtain a list of VXIDs of such transactions, and wait for them
 * individually. This is used when building an index concurrently.
 *
 * We can exclude any running transactions that have xmin > the xmin given;
 * their oldest snapshot must be newer than our xmin limit.
 * We can also exclude any transactions that have xmin = zero, since they
 * evidently have no live snapshot at all (and any one they might be in
 * process of taking is certainly newer than ours).  Transactions in other
 * DBs can be ignored too, since they'll never even be able to see the
 * index being worked on.
 *
 * We can also exclude autovacuum processes and processes running manual
 * lazy VACUUMs, because they won't be fazed by missing index entries
 * either.  (Manual ANALYZEs, however, can't be excluded because they
 * might be within transactions that are going to do arbitrary operations
 * later.)  Processes running CREATE INDEX CONCURRENTLY or REINDEX CONCURRENTLY
 * on indexes that are neither expressional nor partial are also safe to
 * ignore, since we know that those processes won't examine any data
 * outside the table they're indexing.
 *
 * Also, GetCurrentVirtualXIDs never reports our own vxid, so we need not
 * check for that.
 *
 * If a process goes idle-in-transaction with xmin zero, we do not need to
 * wait for it anymore, per the above argument.  We do not have the
 * infrastructure right now to stop waiting if that happens, but we can at
 * least avoid the folly of waiting when it is idle at the time we would
 * begin to wait.  We do this by repeatedly rechecking the output of
 * GetCurrentVirtualXIDs.  If, during any iteration, a particular vxid
 * doesn't show up in the output, we know we can forget about it.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn WaitForOlderSnapshots(limitXmin: TransactionId, progress: bool) {
    let mut n_old_snapshots: c_int = 0;
    let mut i: c_int;
    let old_snapshots: *mut VirtualTransactionId;

    old_snapshots = GetCurrentVirtualXIDs(
        limitXmin,
        true,
        false,
        PROC_IS_AUTOVACUUM | PROC_IN_VACUUM | PROC_IN_SAFE_IC,
        &raw mut n_old_snapshots,
    );
    if progress {
        pgstat_progress_update_param(PROGRESS_WAITFOR_TOTAL as c_int, n_old_snapshots as int64);
    }

    i = 0;
    while i < n_old_snapshots {
        if !VirtualTransactionIdIsValid(*old_snapshots.offset(i as isize)) {
            i += 1;
            continue; /* found uninteresting in previous cycle */
        }

        if i > 0 {
            /* see if anything's changed ... */
            let newer_snapshots: *mut VirtualTransactionId;
            let mut n_newer_snapshots: c_int = 0;
            let mut j: c_int;
            let mut k: c_int;

            newer_snapshots = GetCurrentVirtualXIDs(
                limitXmin,
                true,
                false,
                PROC_IS_AUTOVACUUM | PROC_IN_VACUUM | PROC_IN_SAFE_IC,
                &raw mut n_newer_snapshots,
            );
            j = i;
            while j < n_old_snapshots {
                if !VirtualTransactionIdIsValid(*old_snapshots.offset(j as isize)) {
                    j += 1;
                    continue; /* found uninteresting in previous cycle */
                }
                k = 0;
                while k < n_newer_snapshots {
                    if VirtualTransactionIdEquals(
                        *old_snapshots.offset(j as isize),
                        *newer_snapshots.offset(k as isize),
                    ) {
                        break;
                    }
                    k += 1;
                }
                if k >= n_newer_snapshots {
                    /* not there anymore */
                    SetInvalidVirtualTransactionId(old_snapshots.offset(j as isize));
                }
                j += 1;
            }
            pfree(newer_snapshots.cast());
        }

        if VirtualTransactionIdIsValid(*old_snapshots.offset(i as isize)) {
            /* If requested, publish who we're going to wait for. */
            if progress {
                let holder: *mut PGPROC =
                    ProcNumberGetProc((*old_snapshots.offset(i as isize)).procNumber);

                if !holder.is_null() {
                    pgstat_progress_update_param(
                        PROGRESS_WAITFOR_CURRENT_PID as c_int,
                        (*holder).pid as int64,
                    );
                }
            }
            VirtualXactLock(*old_snapshots.offset(i as isize), true);
        }

        if progress {
            pgstat_progress_update_param(PROGRESS_WAITFOR_DONE as c_int, (i + 1) as int64);
        }
        i += 1;
    }
}

/*
 * DefineIndex
 *		Creates a new index.
 *
 * This function manages the current userid according to the needs of pg_dump.
 * Recreating old-database catalog entries in new-database is fine, regardless
 * of which users would have permission to recreate those entries now.  That's
 * just preservation of state.  Running opaque expressions, like calling a
 * function named in a catalog entry or evaluating a pg_node_tree in a catalog
 * entry, as anyone other than the object owner, is not fine.  To adhere to
 * those principles and to remain fail-safe, use the table owner userid for
 * most ACL checks.  Use the original userid for ACL checks reached without
 * traversing opaque expressions.  (pg_dump can predict such ACL checks from
 * catalogs.)  Overall, this is a mess.  Future DDL development should
 * consider offering one DDL command for catalog setup and a separate DDL
 * command for steps that run opaque expressions.
 *
 * 'pstate': ParseState struct (used only for error reports; pass NULL if
 *		not available)
 * 'tableId': the OID of the table relation on which the index is to be
 *		created
 * 'stmt': IndexStmt describing the properties of the new index.
 * 'indexRelationId': normally InvalidOid, but during bootstrap can be
 *		nonzero to specify a preselected OID for the index.
 * 'parentIndexId': the OID of the parent index; InvalidOid if not the child
 *		of a partitioned index.
 * 'parentConstraintId': the OID of the parent constraint; InvalidOid if not
 *		the child of a constraint (only used when recursing)
 * 'total_parts': total number of direct and indirect partitions of relation;
 *		pass -1 if not known or rel is not partitioned.
 * 'is_alter_table': this is due to an ALTER rather than a CREATE operation.
 * 'check_rights': check for CREATE rights in namespace and tablespace.  (This
 *		should be true except when ALTER is deleting/recreating an index.)
 * 'check_not_in_use': check for table not already in use in current session.
 *		This should be true unless caller is holding the table open, in which
 *		case the caller had better have checked it earlier.
 * 'skip_build': make the catalog entries but don't create the index files
 * 'quiet': suppress the NOTICE chatter ordinarily provided for constraints.
 *
 * Returns the object address of the created index.
 */
#[unsafe(no_mangle)]
#[allow(clippy::needless_bool_assign)] /* as the C has it */
pub unsafe extern "C" fn DefineIndex(
    pstate: *mut ParseState,
    tableId: Oid,
    stmt: *const IndexStmt,
    mut indexRelationId: Oid,
    parentIndexId: Oid,
    parentConstraintId: Oid,
    mut total_parts: c_int,
    is_alter_table: bool,
    check_rights: bool,
    check_not_in_use: bool,
    skip_build: bool,
    quiet: bool,
) -> ObjectAddress {
    pg_func!(DefineIndex);
    let concurrent: bool;
    let mut indexRelationName: *mut c_char;
    let mut accessMethodName: *mut c_char;
    let typeIds: *mut Oid;
    let collationIds: *mut Oid;
    let opclassIds: *mut Oid;
    let opclassOptions: *mut Datum;
    let accessMethodId: Oid;
    let namespaceId: Oid;
    let mut tablespaceId: Oid;
    let mut createdConstraintId: Oid = InvalidOid;
    let indexColNames: *mut List;
    let allIndexParams: *mut List;
    let rel: Relation;
    let mut tuple: HeapTuple;
    let accessMethodForm: Form_pg_am;
    let amRoutine: *const IndexAmRoutine;
    let amcanorder: bool;
    let amissummarizing: bool;
    let amoptions: amoptions_function;
    let exclusion: bool;
    let partitioned: bool;
    let safe_index: bool;
    let reloptions: Datum;
    let coloptions: *mut int16;
    let mut indexInfo: *mut IndexInfo;
    let mut flags: uint16;
    let mut constr_flags: uint16;
    let numberOfAttributes: c_int;
    let numberOfKeyAttributes: c_int;
    let limitXmin: TransactionId;
    let mut address: ObjectAddress = zeroed(); /* uninitialized in the C */
    let mut heaprelid: LockRelId;
    let mut heaplocktag: LOCKTAG = zeroed(); /* uninitialized in the C */
    let lockmode: LOCKMODE;
    let snapshot: Snapshot;
    let mut root_save_userid: Oid = 0;
    let mut root_save_sec_context: c_int = 0;
    let mut root_save_nestlevel: c_int;

    root_save_nestlevel = NewGUCNestLevel();

    RestrictSearchPath();

    /*
     * Some callers need us to run with an empty default_tablespace; this is a
     * necessary hack to be able to reproduce catalog state accurately when
     * recreating indexes after table-rewriting ALTER TABLE.
     */
    if (*stmt).reset_default_tblspc {
        let _ = set_config_option(
            c"default_tablespace".as_ptr(),
            c"".as_ptr(),
            PGC_USERSET,
            PGC_S_SESSION,
            GUC_ACTION_SAVE,
            true,
            0,
            false,
        );
    }

    /*
     * Force non-concurrent build on temporary relations, even if CONCURRENTLY
     * was requested.  Other backends can't access a temporary relation, so
     * there's no harm in grabbing a stronger lock, and a non-concurrent DROP
     * is more efficient.  Do this before any use of the concurrent option is
     * done.
     */
    if (*stmt).concurrent && get_rel_persistence(tableId) != RELPERSISTENCE_TEMP as c_char {
        concurrent = true;
    } else {
        concurrent = false;
    }

    /*
     * Start progress report.  If we're building a partition, this was already
     * done.
     */
    if !OidIsValid(parentIndexId) {
        pgstat_progress_start_command(PROGRESS_COMMAND_CREATE_INDEX, tableId);
        pgstat_progress_update_param(
            PROGRESS_CREATEIDX_COMMAND as c_int,
            if concurrent {
                PROGRESS_CREATEIDX_COMMAND_CREATE_CONCURRENTLY as int64
            } else {
                PROGRESS_CREATEIDX_COMMAND_CREATE as int64
            },
        );
    }

    /*
     * No index OID to report yet
     */
    pgstat_progress_update_param(PROGRESS_CREATEIDX_INDEX_OID as c_int, InvalidOid as int64);

    /*
     * count key attributes in index
     */
    numberOfKeyAttributes = list_length((*stmt).indexParams);

    /*
     * Calculate the new list of index columns including both key columns and
     * INCLUDE columns.  Later we can determine which of these are key
     * columns, and which are just part of the INCLUDE list by checking the
     * list position.  A list item in a position less than ii_NumIndexKeyAttrs
     * is part of the key columns, and anything equal to and over is part of
     * the INCLUDE columns.
     */
    allIndexParams = list_concat_copy((*stmt).indexParams, (*stmt).indexIncludingParams);
    numberOfAttributes = list_length(allIndexParams);

    if numberOfKeyAttributes <= 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
            errmsg!("must specify at least one column")
        );
    }
    if numberOfAttributes > INDEX_MAX_KEYS {
        ereport!(
            ERROR,
            errcode(ERRCODE_TOO_MANY_COLUMNS),
            errmsg!(
                "cannot use more than %d columns in an index",
                INDEX_MAX_KEYS
            )
        );
    }

    /*
     * Only SELECT ... FOR UPDATE/SHARE are allowed while doing a standard
     * index build; but for concurrent builds we allow INSERT/UPDATE/DELETE
     * (but not VACUUM).
     *
     * NB: Caller is responsible for making sure that tableId refers to the
     * relation on which the index should be built; except in bootstrap mode,
     * this will typically require the caller to have already locked the
     * relation.  To avoid lock upgrade hazards, that lock should be at least
     * as strong as the one we take here.
     *
     * NB: If the lock strength here ever changes, code that is run by
     * parallel workers under the control of certain particular ambuild
     * functions will need to be updated, too.
     */
    lockmode = if concurrent {
        ShareUpdateExclusiveLock as LOCKMODE
    } else {
        ShareLock as LOCKMODE
    };
    rel = table_open(tableId, lockmode);

    /*
     * Switch to the table owner's userid, so that any index functions are run
     * as that user.  Also lock down security-restricted operations.  We
     * already arranged to make GUC variable changes local to this command.
     */
    GetUserIdAndSecContext(&raw mut root_save_userid, &raw mut root_save_sec_context);
    SetUserIdAndSecContext(
        (*(*rel).rd_rel).relowner,
        root_save_sec_context | SECURITY_RESTRICTED_OPERATION,
    );

    namespaceId = RelationGetNamespace(rel);

    /*
     * It has exclusion constraint behavior if it's an EXCLUDE constraint or a
     * temporal PRIMARY KEY/UNIQUE constraint
     */
    exclusion = !(*stmt).excludeOpNames.is_null() || (*stmt).iswithoutoverlaps;

    /* Ensure that it makes sense to index this kind of relation */
    match (*(*rel).rd_rel).relkind as u8 {
        RELKIND_RELATION | RELKIND_MATVIEW | RELKIND_PARTITIONED_TABLE => { /* OK */ }
        _ => {
            ereport!(
                ERROR,
                errcode(ERRCODE_WRONG_OBJECT_TYPE),
                errmsg!(
                    "cannot create index on relation \"%s\"",
                    RelationGetRelationName(rel)
                ),
                errdetail_relkind_not_supported((*(*rel).rd_rel).relkind)
            );
        }
    }

    /*
     * Establish behavior for partitioned tables, and verify sanity of
     * parameters.
     *
     * We do not build an actual index in this case; we only create a few
     * catalog entries.  The actual indexes are built by recursing for each
     * partition.
     */
    partitioned = (*(*rel).rd_rel).relkind == RELKIND_PARTITIONED_TABLE as c_char;
    if partitioned {
        /*
         * Note: we check 'stmt->concurrent' rather than 'concurrent', so that
         * the error is thrown also for temporary tables.  Seems better to be
         * consistent, even though we could do it on temporary table because
         * we're not actually doing it concurrently.
         */
        if (*stmt).concurrent {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!(
                    "cannot create index on partitioned table \"%s\" concurrently",
                    RelationGetRelationName(rel)
                )
            );
        }
    }

    /*
     * Don't try to CREATE INDEX on temp tables of other backends.
     */
    if RELATION_IS_OTHER_TEMP(rel) {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("cannot create indexes on temporary tables of other sessions")
        );
    }

    /*
     * Unless our caller vouches for having checked this already, insist that
     * the table not be in use by our own session, either.  Otherwise we might
     * fail to make entries in the new index (for instance, if an INSERT or
     * UPDATE is in progress and has already made its list of target indexes).
     */
    if check_not_in_use {
        CheckTableNotInUse(rel, c"CREATE INDEX".as_ptr());
    }

    /*
     * Verify we (still) have CREATE rights in the rel's namespace.
     * (Presumably we did when the rel was created, but maybe not anymore.)
     * Skip check if caller doesn't want it.  Also skip check if
     * bootstrapping, since permissions machinery may not be working yet.
     */
    if check_rights && !IsBootstrapProcessingMode() {
        let aclresult: AclResult;

        aclresult = object_aclcheck(
            NamespaceRelationId as Oid,
            namespaceId,
            root_save_userid,
            ACL_CREATE as AclMode,
        );
        if aclresult != ACLCHECK_OK {
            aclcheck_error(aclresult, OBJECT_SCHEMA, get_namespace_name(namespaceId));
        }
    }

    /*
     * Select tablespace to use.  If not specified, use default tablespace
     * (which may in turn default to database's default).
     */
    if !(*stmt).tableSpace.is_null() {
        tablespaceId = get_tablespace_oid((*stmt).tableSpace, false);
        if partitioned && tablespaceId == MyDatabaseTableSpace {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!("cannot specify default tablespace for partitioned relations")
            );
        }
    } else {
        tablespaceId = GetDefaultTablespace((*(*rel).rd_rel).relpersistence, partitioned);
        /* note InvalidOid is OK in this case */
    }

    /* Check tablespace permissions */
    if check_rights && OidIsValid(tablespaceId) && tablespaceId != MyDatabaseTableSpace {
        let aclresult: AclResult;

        aclresult = object_aclcheck(
            TableSpaceRelationId as Oid,
            tablespaceId,
            root_save_userid,
            ACL_CREATE as AclMode,
        );
        if aclresult != ACLCHECK_OK {
            aclcheck_error(
                aclresult,
                OBJECT_TABLESPACE,
                get_tablespace_name(tablespaceId),
            );
        }
    }

    /*
     * Force shared indexes into the pg_global tablespace.  This is a bit of a
     * hack but seems simpler than marking them in the BKI commands.  On the
     * other hand, if it's not shared, don't allow it to be placed there.
     */
    if (*(*rel).rd_rel).relisshared {
        tablespaceId = GLOBALTABLESPACE_OID as Oid;
    } else if tablespaceId == GLOBALTABLESPACE_OID as Oid {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("only shared relations can be placed in pg_global tablespace")
        );
    }

    /*
     * Choose the index column names.
     */
    indexColNames = ChooseIndexColumnNames(allIndexParams);

    /*
     * Select name for index if caller didn't specify
     */
    indexRelationName = (*stmt).idxname;
    if indexRelationName.is_null() {
        indexRelationName = ChooseIndexName(
            RelationGetRelationName(rel),
            namespaceId,
            indexColNames,
            (*stmt).excludeOpNames,
            (*stmt).primary,
            (*stmt).isconstraint,
        );
    }

    /*
     * look up the access method, verify it can handle the requested features
     */
    accessMethodName = (*stmt).accessMethod;
    tuple = SearchSysCache1(AMNAME, PointerGetDatum(accessMethodName));
    if !HeapTupleIsValid(tuple) {
        /*
         * Hack to provide more-or-less-transparent updating of old RTREE
         * indexes to GiST: if RTREE is requested and not found, use GIST.
         */
        if strcmp(accessMethodName, c"rtree".as_ptr()) == 0 {
            ereport!(
                NOTICE,
                errmsg!("substituting access method \"gist\" for obsolete method \"rtree\"")
            );
            accessMethodName = c"gist".as_ptr() as *mut c_char;
            tuple = SearchSysCache1(AMNAME, PointerGetDatum(accessMethodName));
        }

        if !HeapTupleIsValid(tuple) {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_OBJECT),
                errmsg!("access method \"%s\" does not exist", accessMethodName)
            );
        }
    }
    accessMethodForm = GETSTRUCT(tuple) as Form_pg_am;
    accessMethodId = (*accessMethodForm).oid;
    amRoutine = GetIndexAmRoutine((*accessMethodForm).amhandler);

    pgstat_progress_update_param(
        PROGRESS_CREATEIDX_ACCESS_METHOD_OID as c_int,
        accessMethodId as int64,
    );

    if (*stmt).unique && !(*stmt).iswithoutoverlaps && !(*amRoutine).amcanunique {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!(
                "access method \"%s\" does not support unique indexes",
                accessMethodName
            )
        );
    }
    if !(*stmt).indexIncludingParams.is_null() && !(*amRoutine).amcaninclude {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!(
                "access method \"%s\" does not support included columns",
                accessMethodName
            )
        );
    }
    if numberOfKeyAttributes > 1 && !(*amRoutine).amcanmulticol {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!(
                "access method \"%s\" does not support multicolumn indexes",
                accessMethodName
            )
        );
    }
    if exclusion && (*amRoutine).amgettuple.is_none() {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!(
                "access method \"%s\" does not support exclusion constraints",
                accessMethodName
            )
        );
    }
    if (*stmt).iswithoutoverlaps && strcmp(accessMethodName, c"gist".as_ptr()) != 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!(
                "access method \"%s\" does not support WITHOUT OVERLAPS constraints",
                accessMethodName
            )
        );
    }

    amcanorder = (*amRoutine).amcanorder;
    amoptions = (*amRoutine).amoptions;
    amissummarizing = (*amRoutine).amsummarizing;

    ReleaseSysCache(tuple);

    /*
     * Validate predicate, if given
     */
    if !(*stmt).whereClause.is_null() {
        CheckPredicate((*stmt).whereClause as *mut Expr);
    }

    /*
     * Parse AM-specific options, convert to text array form, validate.
     */
    reloptions = transformRelOptions(
        0 as Datum,
        (*stmt).options,
        null_mut(),
        null_mut(),
        false,
        false,
    );

    let _ = index_reloptions(amoptions, reloptions, true);

    /*
     * Prepare arguments for index_create, primarily an IndexInfo structure.
     * Note that predicates must be in implicit-AND format.  In a concurrent
     * build, mark it not-ready-for-inserts.
     */
    indexInfo = makeIndexInfo(
        numberOfAttributes,
        numberOfKeyAttributes,
        accessMethodId,
        NIL, /* expressions, NIL for now */
        make_ands_implicit((*stmt).whereClause as *mut Expr),
        (*stmt).unique,
        (*stmt).nulls_not_distinct,
        !concurrent,
        concurrent,
        amissummarizing,
        (*stmt).iswithoutoverlaps,
    );

    typeIds = palloc_array::<Oid>(numberOfAttributes as Size);
    collationIds = palloc_array::<Oid>(numberOfAttributes as Size);
    opclassIds = palloc_array::<Oid>(numberOfAttributes as Size);
    opclassOptions = palloc_array::<Datum>(numberOfAttributes as Size);
    coloptions = palloc_array::<int16>(numberOfAttributes as Size);
    ComputeIndexAttrs(
        pstate,
        indexInfo,
        typeIds,
        collationIds,
        opclassIds,
        opclassOptions,
        coloptions,
        allIndexParams,
        (*stmt).excludeOpNames,
        tableId,
        accessMethodName,
        accessMethodId,
        amcanorder,
        (*stmt).isconstraint,
        (*stmt).iswithoutoverlaps,
        root_save_userid,
        root_save_sec_context,
        &raw mut root_save_nestlevel,
    );

    /*
     * The below call to index_create() creates the dependencies on types.  We
     * are responsible for checking USAGE.
     */
    if check_rights {
        if !(*indexInfo).ii_Expressions.is_null() {
            CheckUsageOnTypesInSingleRelExpr(
                (*indexInfo).ii_Expressions as *mut Node,
                tableId,
                root_save_userid,
            );
        }
        if !(*indexInfo).ii_Predicate.is_null() {
            CheckUsageOnTypesInSingleRelExpr(
                (*indexInfo).ii_Predicate as *mut Node,
                tableId,
                root_save_userid,
            );
        }
    }

    /*
     * Extra checks when creating a PRIMARY KEY index.
     */
    if (*stmt).primary {
        index_check_primary_key(rel, indexInfo, is_alter_table, stmt);
    }

    /*
     * If this table is partitioned and we're creating a unique index, primary
     * key, or exclusion constraint, make sure that the partition key is a
     * subset of the index's columns.  Otherwise it would be possible to
     * violate uniqueness by putting values that ought to be unique in
     * different partitions.
     *
     * We could lift this limitation if we had global indexes, but those have
     * their own problems, so this is a useful feature combination.
     */
    if partitioned && ((*stmt).unique || exclusion) {
        let key: PartitionKey = RelationGetPartitionKey(rel);
        let constraint_type: *const c_char;
        let mut i: c_int;

        if (*stmt).primary {
            constraint_type = c"PRIMARY KEY".as_ptr();
        } else if (*stmt).unique {
            constraint_type = c"UNIQUE".as_ptr();
        } else if !(*stmt).excludeOpNames.is_null() {
            constraint_type = c"EXCLUDE".as_ptr();
        } else {
            elog!(ERROR, "unknown constraint type");
            /* constraint_type = NULL; keep compiler quiet */
        }

        /*
         * Verify that all the columns in the partition key appear in the
         * unique key definition, with the same notion of equality.
         */
        i = 0;
        while i < (*key).partnatts as c_int {
            let mut found: bool = false;
            let eq_strategy: c_int;
            let ptkey_eqop: Oid;
            let mut j: c_int;

            /*
             * Identify the equality operator associated with this partkey
             * column.  For list and range partitioning, partkeys use btree
             * operator classes; hash partitioning uses hash operator classes.
             * (Keep this in sync with ComputePartitionAttrs!)
             */
            if (*key).strategy == PARTITION_STRATEGY_HASH {
                eq_strategy = HTEqualStrategyNumber;
            } else {
                eq_strategy = BTEqualStrategyNumber;
            }

            ptkey_eqop = get_opfamily_member(
                *(*key).partopfamily.offset(i as isize),
                *(*key).partopcintype.offset(i as isize),
                *(*key).partopcintype.offset(i as isize),
                eq_strategy as int16,
            );
            if !OidIsValid(ptkey_eqop) {
                elog!(
                    ERROR,
                    "missing operator %d(%u,%u) in partition opfamily %u",
                    eq_strategy,
                    *(*key).partopcintype.offset(i as isize),
                    *(*key).partopcintype.offset(i as isize),
                    *(*key).partopfamily.offset(i as isize)
                );
            }

            /*
             * It may be possible to support UNIQUE constraints when partition
             * keys are expressions, but is it worth it?  Give up for now.
             */
            if *(*key).partattrs.offset(i as isize) == 0 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                    errmsg!(
                        "unsupported %s constraint with partition key definition",
                        constraint_type
                    ),
                    errdetail!(
                        "%s constraints cannot be used when partition keys include expressions.",
                        constraint_type
                    )
                );
            }

            /* Search the index column(s) for a match */
            j = 0;
            while j < (*indexInfo).ii_NumIndexKeyAttrs {
                if *(*key).partattrs.offset(i as isize)
                    == *(&raw const (*indexInfo).ii_IndexAttrNumbers)
                        .cast::<AttrNumber>()
                        .offset(j as isize)
                {
                    /*
                     * Matched the column, now what about the collation and
                     * equality op?
                     */
                    let mut idx_opfamily: Oid = 0;
                    let mut idx_opcintype: Oid = 0;

                    if *(*key).partcollation.offset(i as isize) != *collationIds.offset(j as isize)
                    {
                        j += 1;
                        continue;
                    }

                    if get_opclass_opfamily_and_input_type(
                        *opclassIds.offset(j as isize),
                        &raw mut idx_opfamily,
                        &raw mut idx_opcintype,
                    ) {
                        let mut idx_eqop: Oid = InvalidOid;

                        if (*stmt).unique && !(*stmt).iswithoutoverlaps {
                            idx_eqop = get_opfamily_member_for_cmptype(
                                idx_opfamily,
                                idx_opcintype,
                                idx_opcintype,
                                COMPARE_EQ,
                            );
                        } else if exclusion {
                            idx_eqop = *(*indexInfo).ii_ExclusionOps.offset(j as isize);
                        }

                        if idx_eqop == 0 {
                            ereport!(
                                ERROR,
                                errcode(ERRCODE_UNDEFINED_OBJECT),
                                errmsg!(
                                    "could not identify an equality operator for type %s",
                                    format_type_be(idx_opcintype)
                                ),
                                errdetail!(
                                    "There is no suitable operator in operator family \"%s\" for access method \"%s\".",
                                    get_opfamily_name(idx_opfamily, false),
                                    get_am_name(get_opfamily_method(idx_opfamily))
                                )
                            );
                        }

                        if ptkey_eqop == idx_eqop {
                            found = true;
                            break;
                        } else if exclusion {
                            /*
                             * We found a match, but it's not an equality
                             * operator. Instead of failing below with an
                             * error message about a missing column, fail now
                             * and explain that the operator is wrong.
                             */
                            let att: Form_pg_attribute = TupleDescAttr(
                                RelationGetDescr(rel),
                                *(*key).partattrs.offset(i as isize) as c_int - 1,
                            );

                            ereport!(
                                ERROR,
                                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                                errmsg!(
                                    "cannot match partition key to index on column \"%s\" using non-equal operator \"%s\"",
                                    NameStr(&raw const (*att).attname),
                                    get_opname(*(*indexInfo).ii_ExclusionOps.offset(j as isize))
                                )
                            );
                        }
                    }
                }
                j += 1;
            }

            if !found {
                let att: Form_pg_attribute;

                att = TupleDescAttr(
                    RelationGetDescr(rel),
                    *(*key).partattrs.offset(i as isize) as c_int - 1,
                );
                ereport!(
                    ERROR,
                    errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                    /* translator: %s is UNIQUE, PRIMARY KEY, etc */
                    errmsg!(
                        "%s constraint on partitioned table must include all partitioning columns",
                        constraint_type
                    ),
                    /* translator: first %s is UNIQUE, PRIMARY KEY, etc */
                    errdetail!(
                        "%s constraint on table \"%s\" lacks column \"%s\" which is part of the partition key.",
                        constraint_type,
                        RelationGetRelationName(rel),
                        NameStr(&raw const (*att).attname)
                    )
                );
            }
            i += 1;
        }
    }

    /*
     * We disallow indexes on system columns.  They would not necessarily get
     * updated correctly, and they don't seem useful anyway.
     *
     * Also disallow virtual generated columns in indexes (use expression
     * index instead).
     */
    {
        let mut i: c_int = 0;
        while i < (*indexInfo).ii_NumIndexAttrs {
            let attno: AttrNumber = *(&raw const (*indexInfo).ii_IndexAttrNumbers)
                .cast::<AttrNumber>()
                .offset(i as isize);

            if attno < 0 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                    errmsg!("index creation on system columns is not supported")
                );
            }

            if attno > 0
                && (*TupleDescAttr(RelationGetDescr(rel), attno as c_int - 1)).attgenerated
                    == ATTRIBUTE_GENERATED_VIRTUAL as c_char
            {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                    if (*stmt).primary {
                        errmsg!("primary keys on virtual generated columns are not supported")
                    } else if (*stmt).isconstraint {
                        errmsg!("unique constraints on virtual generated columns are not supported")
                    } else {
                        errmsg!("indexes on virtual generated columns are not supported")
                    }
                );
            }
            i += 1;
        }
    }

    /*
     * Also check for system and generated columns used in expressions or
     * predicates.
     */
    if !(*indexInfo).ii_Expressions.is_null() || !(*indexInfo).ii_Predicate.is_null() {
        let mut indexattrs: *mut Bitmapset = null_mut();
        let mut j: c_int;

        pull_varattnos(
            (*indexInfo).ii_Expressions as *mut Node,
            1,
            &raw mut indexattrs,
        );
        pull_varattnos(
            (*indexInfo).ii_Predicate as *mut Node,
            1,
            &raw mut indexattrs,
        );

        {
            let mut i: c_int = FirstLowInvalidHeapAttributeNumber + 1;
            while i < 0 {
                if bms_is_member(i - FirstLowInvalidHeapAttributeNumber, indexattrs) {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                        errmsg!("index creation on system columns is not supported")
                    );
                }
                i += 1;
            }
        }

        /*
         * XXX Virtual generated columns in index expressions or predicates
         * could be supported, but it needs support in
         * RelationGetIndexExpressions() and RelationGetIndexPredicate().
         */
        j = -1;
        loop {
            j = bms_next_member(indexattrs, j);
            if j < 0 {
                break;
            }
            let attno: AttrNumber =
                j.wrapping_add(FirstLowInvalidHeapAttributeNumber) as AttrNumber;

            if attno > 0
                && (*TupleDescAttr(RelationGetDescr(rel), attno as c_int - 1)).attgenerated
                    == ATTRIBUTE_GENERATED_VIRTUAL as c_char
            {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                    if (*stmt).isconstraint {
                        errmsg!("unique constraints on virtual generated columns are not supported")
                    } else {
                        errmsg!("indexes on virtual generated columns are not supported")
                    }
                );
            }
        }
    }

    /* Is index safe for others to ignore?  See set_indexsafe_procflags() */
    safe_index = (*indexInfo).ii_Expressions.is_null() && (*indexInfo).ii_Predicate.is_null();

    /*
     * Report index creation if appropriate (delay this till after most of the
     * error checks)
     */
    if (*stmt).isconstraint && !quiet {
        let constraint_type: *const c_char;

        if (*stmt).primary {
            constraint_type = c"PRIMARY KEY".as_ptr();
        } else if (*stmt).unique {
            constraint_type = c"UNIQUE".as_ptr();
        } else if !(*stmt).excludeOpNames.is_null() {
            constraint_type = c"EXCLUDE".as_ptr();
        } else {
            elog!(ERROR, "unknown constraint type");
            /* constraint_type = NULL; keep compiler quiet */
        }

        ereport!(
            DEBUG1,
            errmsg_internal!(
                "%s %s will create implicit index \"%s\" for table \"%s\"",
                if is_alter_table {
                    c"ALTER TABLE / ADD".as_ptr()
                } else {
                    c"CREATE TABLE /".as_ptr()
                },
                constraint_type,
                indexRelationName,
                RelationGetRelationName(rel)
            )
        );
    }

    /*
     * A valid stmt->oldNumber implies that we already have a built form of
     * the index.  The caller should also decline any index build.
     */
    Assert!(!RelFileNumberIsValid((*stmt).oldNumber) || (skip_build && !concurrent));

    /*
     * Make the catalog entries for the index, including constraints. This
     * step also actually builds the index, except if caller requested not to
     * or in concurrent mode, in which case it'll be done later, or doing a
     * partitioned index (because those don't have storage).
     */
    constr_flags = 0;
    flags = constr_flags;
    if (*stmt).isconstraint {
        flags |= INDEX_CREATE_ADD_CONSTRAINT as uint16;
    }
    if skip_build || concurrent || partitioned {
        flags |= INDEX_CREATE_SKIP_BUILD as uint16;
    }
    if (*stmt).if_not_exists {
        flags |= INDEX_CREATE_IF_NOT_EXISTS as uint16;
    }
    if concurrent {
        flags |= INDEX_CREATE_CONCURRENT as uint16;
    }
    if partitioned {
        flags |= INDEX_CREATE_PARTITIONED as uint16;
    }
    if (*stmt).primary {
        flags |= INDEX_CREATE_IS_PRIMARY as uint16;
    }

    /*
     * If the table is partitioned, and recursion was declined but partitions
     * exist, mark the index as invalid.
     */
    if partitioned && !(*stmt).relation.is_null() && !(*(*stmt).relation).inh {
        let pd: PartitionDesc = RelationGetPartitionDesc(rel, true);

        if (*pd).nparts != 0 {
            flags |= INDEX_CREATE_INVALID as uint16;
        }
    }

    if (*stmt).deferrable {
        constr_flags |= INDEX_CONSTR_CREATE_DEFERRABLE as uint16;
    }
    if (*stmt).initdeferred {
        constr_flags |= INDEX_CONSTR_CREATE_INIT_DEFERRED as uint16;
    }
    if (*stmt).iswithoutoverlaps {
        constr_flags |= INDEX_CONSTR_CREATE_WITHOUT_OVERLAPS as uint16;
    }

    indexRelationId = index_create(
        rel,
        indexRelationName,
        indexRelationId,
        parentIndexId,
        parentConstraintId,
        (*stmt).oldNumber,
        indexInfo,
        indexColNames,
        accessMethodId,
        tablespaceId,
        collationIds,
        opclassIds,
        opclassOptions,
        coloptions,
        null_mut(),
        reloptions,
        flags,
        constr_flags,
        allowSystemTableMods,
        !check_rights,
        &raw mut createdConstraintId,
    );

    ObjectAddressSet(&raw mut address, RelationRelationId as Oid, indexRelationId);

    if !OidIsValid(indexRelationId) {
        /*
         * Roll back any GUC changes executed by index functions.  Also revert
         * to original default_tablespace if we changed it above.
         */
        AtEOXact_GUC(false, root_save_nestlevel);

        /* Restore userid and security context */
        SetUserIdAndSecContext(root_save_userid, root_save_sec_context);

        table_close(rel, NoLock as LOCKMODE);

        /* If this is the top-level index, we're done */
        if !OidIsValid(parentIndexId) {
            pgstat_progress_end_command();
        }

        return address;
    }

    /*
     * Roll back any GUC changes executed by index functions, and keep
     * subsequent changes local to this command.  This is essential if some
     * index function changed a behavior-affecting GUC, e.g. search_path.
     */
    AtEOXact_GUC(false, root_save_nestlevel);
    root_save_nestlevel = NewGUCNestLevel();
    RestrictSearchPath();

    /* Add any requested comment */
    if !(*stmt).idxcomment.is_null() {
        CreateComments(
            indexRelationId,
            RelationRelationId as Oid,
            0,
            (*stmt).idxcomment,
        );
    }

    if partitioned {
        let partdesc: PartitionDesc;

        /*
         * Unless caller specified to skip this step (via ONLY), process each
         * partition to make sure they all contain a corresponding index.
         *
         * If we're called internally (no stmt->relation), recurse always.
         */
        partdesc = RelationGetPartitionDesc(rel, true);
        if ((*stmt).relation.is_null() || (*(*stmt).relation).inh) && (*partdesc).nparts > 0 {
            let nparts: c_int = (*partdesc).nparts;
            let part_oids: *mut Oid = palloc_array::<Oid>(nparts as Size);
            let mut invalidate_parent: bool = false;
            let parentIndex: Relation;
            let parentDesc: TupleDesc;

            /*
             * Report the total number of partitions at the start of the
             * command; don't update it when being called recursively.
             */
            if !OidIsValid(parentIndexId) {
                /*
                 * When called by ProcessUtilitySlow, the number of partitions
                 * is passed in as an optimization; but other callers pass -1
                 * since they don't have the value handy.  This should count
                 * partitions the same way, ie one less than the number of
                 * relations find_all_inheritors reports.
                 *
                 * We assume we needn't ask find_all_inheritors to take locks,
                 * because that should have happened already for all callers.
                 * Even if it did not, this is safe as long as we don't try to
                 * touch the partitions here; the worst consequence would be a
                 * bogus progress-reporting total.
                 */
                if total_parts < 0 {
                    let children: *mut List =
                        find_all_inheritors(tableId, NoLock as LOCKMODE, null_mut());

                    total_parts = list_length(children).wrapping_sub(1);
                    list_free(children);
                }

                pgstat_progress_update_param(
                    PROGRESS_CREATEIDX_PARTITIONS_TOTAL as c_int,
                    total_parts as int64,
                );
            }

            /* Make a local copy of partdesc->oids[], just for safety */
            memcpy(
                part_oids.cast::<c_void>(),
                (*partdesc).oids.cast::<c_void>(),
                size_of::<Oid>().wrapping_mul(nparts as Size) as _,
            );

            /*
             * We'll need an IndexInfo describing the parent index.  The one
             * built above is almost good enough, but not quite, because (for
             * example) its predicate expression if any hasn't been through
             * expression preprocessing.  The most reliable way to get an
             * IndexInfo that will match those for child indexes is to build
             * it the same way, using BuildIndexInfo().
             */
            parentIndex = index_open(indexRelationId, lockmode);
            indexInfo = BuildIndexInfo(parentIndex);

            parentDesc = RelationGetDescr(rel);

            /*
             * For each partition, scan all existing indexes; if one matches
             * our index definition and is not already attached to some other
             * parent index, attach it to the one we just created.
             *
             * If none matches, build a new index by calling ourselves
             * recursively with the same options (except for the index name).
             */
            let mut i: c_int = 0;
            while i < nparts {
                let childRelid: Oid = *part_oids.offset(i as isize);
                let childrel: Relation;
                let mut child_save_userid: Oid = 0;
                let mut child_save_sec_context: c_int = 0;
                let child_save_nestlevel: c_int;
                let childidxs: *mut List;
                let mut cell: *mut ListCell;
                let attmap: *mut AttrMap;
                let mut found: bool = false;

                childrel = table_open(childRelid, lockmode);

                GetUserIdAndSecContext(&raw mut child_save_userid, &raw mut child_save_sec_context);
                SetUserIdAndSecContext(
                    (*(*childrel).rd_rel).relowner,
                    child_save_sec_context | SECURITY_RESTRICTED_OPERATION,
                );
                child_save_nestlevel = NewGUCNestLevel();
                RestrictSearchPath();

                /*
                 * Don't try to create indexes on foreign tables, though. Skip
                 * those if a regular index, or fail if trying to create a
                 * constraint index.
                 */
                if (*(*childrel).rd_rel).relkind == RELKIND_FOREIGN_TABLE as c_char {
                    if (*stmt).unique || (*stmt).primary {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_WRONG_OBJECT_TYPE),
                            errmsg!(
                                "cannot create unique index on partitioned table \"%s\"",
                                RelationGetRelationName(rel)
                            ),
                            errdetail!(
                                "Table \"%s\" contains partitions that are foreign tables.",
                                RelationGetRelationName(rel)
                            )
                        );
                    }

                    AtEOXact_GUC(false, child_save_nestlevel);
                    SetUserIdAndSecContext(child_save_userid, child_save_sec_context);
                    table_close(childrel, lockmode);
                    i += 1;
                    continue;
                }

                childidxs = RelationGetIndexList(childrel);
                attmap = build_attrmap_by_name(RelationGetDescr(childrel), parentDesc, false);

                foreach!(cell, childidxs, {
                    let cldidxid: Oid = lfirst_oid(cell);
                    let cldidx: Relation;
                    let cldIdxInfo: *mut IndexInfo;

                    /* this index is already partition of another one */
                    if has_superclass(cldidxid) {
                        continue;
                    }

                    cldidx = index_open(cldidxid, lockmode);
                    cldIdxInfo = BuildIndexInfo(cldidx);
                    if CompareIndexInfo(
                        cldIdxInfo,
                        indexInfo,
                        (*cldidx).rd_indcollation,
                        (*parentIndex).rd_indcollation,
                        (*cldidx).rd_opfamily,
                        (*parentIndex).rd_opfamily,
                        attmap,
                    ) {
                        let mut cldConstrOid: Oid = InvalidOid;

                        /*
                         * Found a match.
                         *
                         * If this index is being created in the parent
                         * because of a constraint, then the child needs to
                         * have a constraint also, so look for one.  If there
                         * is no such constraint, this index is no good, so
                         * keep looking.
                         */
                        if createdConstraintId != InvalidOid {
                            cldConstrOid = get_relation_idx_constraint_oid(childRelid, cldidxid);
                            if cldConstrOid == InvalidOid {
                                index_close(cldidx, lockmode);
                                continue;
                            }
                        }

                        /* Attach index to parent and we're done. */
                        IndexSetParentIndex(cldidx, indexRelationId);
                        if createdConstraintId != InvalidOid {
                            ConstraintSetParentConstraint(
                                cldConstrOid,
                                createdConstraintId,
                                childRelid,
                            );
                        }

                        if !(*(*cldidx).rd_index).indisvalid {
                            invalidate_parent = true;
                        }

                        found = true;

                        /*
                         * Report this partition as processed.  Note that if
                         * the partition has children itself, we'd ideally
                         * count the children and update the progress report
                         * for all of them; but that seems unduly expensive.
                         * Instead, the progress report will act like all such
                         * indirect children were processed in zero time at
                         * the end of the command.
                         */
                        pgstat_progress_incr_param(PROGRESS_CREATEIDX_PARTITIONS_DONE as c_int, 1);

                        /* keep lock till commit */
                        index_close(cldidx, NoLock as LOCKMODE);
                        break;
                    }

                    index_close(cldidx, lockmode);
                });

                list_free(childidxs);
                AtEOXact_GUC(false, child_save_nestlevel);
                SetUserIdAndSecContext(child_save_userid, child_save_sec_context);
                table_close(childrel, NoLock as LOCKMODE);

                /*
                 * If no matching index was found, create our own.
                 */
                if !found {
                    let childStmt: *mut IndexStmt;
                    let childAddr: ObjectAddress;

                    /*
                     * Build an IndexStmt describing the desired child index
                     * in the same way that we do during ATTACH PARTITION.
                     * Notably, we rely on generateClonedIndexStmt to produce
                     * a search-path-independent representation, which the
                     * original IndexStmt might not be.
                     */
                    childStmt =
                        generateClonedIndexStmt(null_mut(), parentIndex, attmap, null_mut());

                    /*
                     * Recurse as the starting user ID.  Callee will use that
                     * for permission checks, then switch again.
                     */
                    Assert!(GetUserId() == child_save_userid);
                    SetUserIdAndSecContext(root_save_userid, root_save_sec_context);
                    childAddr = DefineIndex(
                        null_mut(), /* original pstate not applicable */
                        childRelid,
                        childStmt,
                        InvalidOid,      /* no predefined OID */
                        indexRelationId, /* this is our child */
                        createdConstraintId,
                        -1,
                        is_alter_table,
                        check_rights,
                        check_not_in_use,
                        skip_build,
                        quiet,
                    );
                    SetUserIdAndSecContext(child_save_userid, child_save_sec_context);

                    /*
                     * Check if the index just created is valid or not, as it
                     * could be possible that it has been switched as invalid
                     * when recursing across multiple partition levels.
                     */
                    if !get_index_isvalid(childAddr.objectId) {
                        invalidate_parent = true;
                    }
                }

                free_attrmap(attmap);
                i += 1;
            }

            index_close(parentIndex, lockmode);

            /*
             * The pg_index row we inserted for this index was marked
             * indisvalid=true.  But if we attached an existing index that is
             * invalid, this is incorrect, so update our row to invalid too.
             */
            if invalidate_parent {
                let pg_index: Relation =
                    table_open(IndexRelationId as Oid, RowExclusiveLock as LOCKMODE);
                let tup: HeapTuple;
                let newtup: HeapTuple;

                tup = SearchSysCache1(INDEXRELID, ObjectIdGetDatum(indexRelationId));
                if !HeapTupleIsValid(tup) {
                    elog!(ERROR, "cache lookup failed for index %u", indexRelationId);
                }
                newtup = heap_copytuple(tup);
                (*(GETSTRUCT(newtup) as Form_pg_index)).indisvalid = false;
                CatalogTupleUpdate(pg_index, &raw const (*tup).t_self, newtup);
                ReleaseSysCache(tup);
                table_close(pg_index, RowExclusiveLock as LOCKMODE);
                heap_freetuple(newtup);

                /*
                 * CCI here to make this update visible, in case this recurses
                 * across multiple partition levels.
                 */
                CommandCounterIncrement();
            }
        }

        /*
         * Indexes on partitioned tables are not themselves built, so we're
         * done here.
         */
        AtEOXact_GUC(false, root_save_nestlevel);
        SetUserIdAndSecContext(root_save_userid, root_save_sec_context);
        table_close(rel, NoLock as LOCKMODE);
        if !OidIsValid(parentIndexId) {
            pgstat_progress_end_command();
        } else {
            /* Update progress for an intermediate partitioned index itself */
            pgstat_progress_incr_param(PROGRESS_CREATEIDX_PARTITIONS_DONE as c_int, 1);
        }

        return address;
    }

    AtEOXact_GUC(false, root_save_nestlevel);
    SetUserIdAndSecContext(root_save_userid, root_save_sec_context);

    if !concurrent {
        /* Close the heap and we're done, in the non-concurrent case */
        table_close(rel, NoLock as LOCKMODE);

        /*
         * If this is the top-level index, the command is done overall;
         * otherwise, increment progress to report one child index is done.
         */
        if !OidIsValid(parentIndexId) {
            pgstat_progress_end_command();
        } else {
            pgstat_progress_incr_param(PROGRESS_CREATEIDX_PARTITIONS_DONE as c_int, 1);
        }

        return address;
    }

    /* save lockrelid and locktag for below, then close rel */
    heaprelid = (*rel).rd_lockInfo.lockRelId;
    SET_LOCKTAG_RELATION(&raw mut heaplocktag, heaprelid.dbId, heaprelid.relId);
    table_close(rel, NoLock as LOCKMODE);

    /*
     * For a concurrent build, it's important to make the catalog entries
     * visible to other transactions before we start to build the index. That
     * will prevent them from making incompatible HOT updates.  The new index
     * will be marked not indisready and not indisvalid, so that no one else
     * tries to either insert into it or use it for queries.
     *
     * We must commit our current transaction so that the index becomes
     * visible; then start another.  Note that all the data structures we just
     * built are lost in the commit.  The only data we keep past here are the
     * relation IDs.
     *
     * Before committing, get a session-level lock on the table, to ensure
     * that neither it nor the index can be dropped before we finish. This
     * cannot block, even if someone else is waiting for access, because we
     * already have the same lock within our transaction.
     *
     * Note: we don't currently bother with a session lock on the index,
     * because there are no operations that could change its state while we
     * hold lock on the parent table.  This might need to change later.
     */
    LockRelationIdForSession(&raw mut heaprelid, ShareUpdateExclusiveLock as LOCKMODE);

    PopActiveSnapshot();
    CommitTransactionCommand();
    StartTransactionCommand();

    /* Tell concurrent index builds to ignore us, if index qualifies */
    if safe_index {
        set_indexsafe_procflags();
    }

    /*
     * The index is now visible, so we can report the OID.  While on it,
     * include the report for the beginning of phase 2.
     */
    {
        let progress_cols: [c_int; 2] = [
            PROGRESS_CREATEIDX_INDEX_OID as c_int,
            PROGRESS_CREATEIDX_PHASE as c_int,
        ];
        let progress_vals: [int64; 2] = [
            indexRelationId as int64,
            PROGRESS_CREATEIDX_PHASE_WAIT_1 as int64,
        ];

        pgstat_progress_update_multi_param(2, progress_cols.as_ptr(), progress_vals.as_ptr());
    }

    /*
     * Phase 2 of concurrent index build (see comments for validate_index()
     * for an overview of how this works)
     *
     * Now we must wait until no running transaction could have the table open
     * with the old list of indexes.  Use ShareLock to consider running
     * transactions that hold locks that permit writing to the table.  Note we
     * do not need to worry about xacts that open the table for writing after
     * this point; they will see the new index when they open it.
     *
     * Note: the reason we use actual lock acquisition here, rather than just
     * checking the ProcArray and sleeping, is that deadlock is possible if
     * one of the transactions in question is blocked trying to acquire an
     * exclusive lock on our table.  The lock code will detect deadlock and
     * error out properly.
     */
    WaitForLockers(heaplocktag, ShareLock as LOCKMODE, true);

    /*
     * At this moment we are sure that there are no transactions with the
     * table open for write that don't have this new index in their list of
     * indexes.  We have waited out all the existing transactions and any new
     * transaction will have the new index in its list, but the index is still
     * marked as "not-ready-for-inserts".  The index is consulted while
     * deciding HOT-safety though.  This arrangement ensures that no new HOT
     * chains can be created where the new tuple and the old tuple in the
     * chain have different index keys.
     *
     * We now take a new snapshot, and build the index using all tuples that
     * are visible in this snapshot.  We can be sure that any HOT updates to
     * these tuples will be compatible with the index, since any updates made
     * by transactions that didn't know about the index are now committed or
     * rolled back.  Thus, each visible tuple is either the end of its
     * HOT-chain or the extension of the chain is HOT-safe for this index.
     */

    /* Set ActiveSnapshot since functions in the indexes may need it */
    PushActiveSnapshot(GetTransactionSnapshot());

    /* Perform concurrent build of index */
    index_concurrently_build(tableId, indexRelationId);

    /* we can do away with our snapshot */
    PopActiveSnapshot();

    /*
     * Commit this transaction to make the indisready update visible.
     */
    CommitTransactionCommand();
    StartTransactionCommand();

    /* Tell concurrent index builds to ignore us, if index qualifies */
    if safe_index {
        set_indexsafe_procflags();
    }

    /*
     * Phase 3 of concurrent index build
     *
     * We once again wait until no transaction can have the table open with
     * the index marked as read-only for updates.
     */
    pgstat_progress_update_param(
        PROGRESS_CREATEIDX_PHASE as c_int,
        PROGRESS_CREATEIDX_PHASE_WAIT_2 as int64,
    );
    WaitForLockers(heaplocktag, ShareLock as LOCKMODE, true);

    /*
     * Now take the "reference snapshot" that will be used by validate_index()
     * to filter candidate tuples.  Beware!  There might still be snapshots in
     * use that treat some transaction as in-progress that our reference
     * snapshot treats as committed.  If such a recently-committed transaction
     * deleted tuples in the table, we will not include them in the index; yet
     * those transactions which see the deleting one as still-in-progress will
     * expect such tuples to be there once we mark the index as valid.
     *
     * We solve this by waiting for all endangered transactions to exit before
     * we mark the index as valid.
     *
     * We also set ActiveSnapshot to this snap, since functions in indexes may
     * need a snapshot.
     */
    snapshot = RegisterSnapshot(GetTransactionSnapshot());
    PushActiveSnapshot(snapshot);

    /*
     * Scan the index and the heap, insert any missing index entries.
     */
    validate_index(tableId, indexRelationId, snapshot);

    /*
     * Drop the reference snapshot.  We must do this before waiting out other
     * snapshot holders, else we will deadlock against other processes also
     * doing CREATE INDEX CONCURRENTLY, which would see our snapshot as one
     * they must wait for.  But first, save the snapshot's xmin to use as
     * limitXmin for GetCurrentVirtualXIDs().
     */
    limitXmin = (*snapshot).xmin;

    PopActiveSnapshot();
    UnregisterSnapshot(snapshot);

    /*
     * The snapshot subsystem could still contain registered snapshots that
     * are holding back our process's advertised xmin; in particular, if
     * default_transaction_isolation = serializable, there is a transaction
     * snapshot that is still active.  The CatalogSnapshot is likewise a
     * hazard.  To ensure no deadlocks, we must commit and start yet another
     * transaction, and do our wait before any snapshot has been taken in it.
     */
    CommitTransactionCommand();
    StartTransactionCommand();

    /* Tell concurrent index builds to ignore us, if index qualifies */
    if safe_index {
        set_indexsafe_procflags();
    }

    /* We should now definitely not be advertising any xmin. */
    Assert!((*MyProc).xmin == InvalidTransactionId);

    /*
     * The index is now valid in the sense that it contains all currently
     * interesting tuples.  But since it might not contain tuples deleted just
     * before the reference snap was taken, we have to wait out any
     * transactions that might have older snapshots.
     */
    INJECTION_POINT(c"define-index-before-set-valid".as_ptr(), null_mut());
    pgstat_progress_update_param(
        PROGRESS_CREATEIDX_PHASE as c_int,
        PROGRESS_CREATEIDX_PHASE_WAIT_3 as int64,
    );
    WaitForOlderSnapshots(limitXmin, true);

    /*
     * Updating pg_index might involve TOAST table access, so ensure we have a
     * valid snapshot.
     */
    PushActiveSnapshot(GetTransactionSnapshot());

    /*
     * Index can now be marked valid -- update its pg_index entry
     */
    index_set_state_flags(indexRelationId, INDEX_CREATE_SET_VALID);

    PopActiveSnapshot();

    /*
     * The pg_index update will cause backends (including this one) to update
     * relcache entries for the index itself, but we should also send a
     * relcache inval on the parent table to force replanning of cached plans.
     * Otherwise existing sessions might fail to use the new index where it
     * would be useful.  (Note that our earlier commits did not create reasons
     * to replan; so relcache flush on the index itself was sufficient.)
     */
    CacheInvalidateRelcacheByRelid(heaprelid.relId);

    /*
     * Last thing to do is release the session-level lock on the parent table.
     */
    UnlockRelationIdForSession(&raw mut heaprelid, ShareUpdateExclusiveLock as LOCKMODE);

    pgstat_progress_end_command();

    address
}

/*
 * CheckPredicate
 *		Checks that the given partial-index predicate is valid.
 *
 * This used to also constrain the form of the predicate to forms that
 * indxpath.c could do something with.  However, that seems overly
 * restrictive.  One useful application of partial indexes is to apply
 * a UNIQUE constraint across a subset of a table, and in that scenario
 * any evaluable predicate will work.  So accept any predicate here
 * (except ones requiring a plan), and let indxpath.c fend for itself.
 */
unsafe fn CheckPredicate(predicate: *mut Expr) {
    pg_func!(CheckPredicate);
    /*
     * transformExpr() should have already rejected subqueries, aggregates,
     * and window functions, based on the EXPR_KIND_ for a predicate.
     */

    /*
     * A predicate using mutable functions is probably wrong, for the same
     * reasons that we don't allow an index expression to use one.
     */
    if contain_mutable_functions_after_planning(predicate) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
            errmsg!("functions in index predicate must be marked IMMUTABLE")
        );
    }
}

/*
 * Compute per-index-column information, including indexed column numbers
 * or index expressions, opclasses and their options. Note, all output vectors
 * should be allocated for all columns, including "including" ones.
 *
 * If the caller switched to the table owner, ddl_userid is the role for ACL
 * checks reached without traversing opaque expressions.  Otherwise, it's
 * InvalidOid, and other ddl_* arguments are undefined.
 */
#[allow(clippy::too_many_arguments)]
unsafe fn ComputeIndexAttrs(
    pstate: *mut ParseState,
    indexInfo: *mut IndexInfo,
    typeOids: *mut Oid,
    collationOids: *mut Oid,
    opclassOids: *mut Oid,
    opclassOptions: *mut Datum,
    colOptions: *mut int16,
    attList: *const List, /* list of IndexElem's */
    exclusionOpNames: *const List,
    relId: Oid,
    accessMethodName: *const c_char,
    accessMethodId: Oid,
    amcanorder: bool,
    isconstraint: bool,
    iswithoutoverlaps: bool,
    ddl_userid: Oid,
    ddl_sec_context: c_int,
    ddl_save_nestlevel: *mut c_int,
) {
    pg_func!(ComputeIndexAttrs);
    let mut nextExclOp: *mut ListCell;
    let mut lc: *mut ListCell;
    let mut attn: c_int;
    let nkeycols: c_int = (*indexInfo).ii_NumIndexKeyAttrs;
    let mut save_userid: Oid = 0;
    let mut save_sec_context: c_int = 0;

    /* Allocate space for exclusion operator info, if needed */
    if !exclusionOpNames.is_null() {
        Assert!(list_length(exclusionOpNames) == nkeycols);
        (*indexInfo).ii_ExclusionOps = palloc_array::<Oid>(nkeycols as Size);
        (*indexInfo).ii_ExclusionProcs = palloc_array::<Oid>(nkeycols as Size);
        (*indexInfo).ii_ExclusionStrats = palloc_array::<uint16>(nkeycols as Size);
        nextExclOp = list_head(exclusionOpNames);
    } else {
        nextExclOp = null_mut();
    }

    /*
     * If this is a WITHOUT OVERLAPS constraint, we need space for exclusion
     * ops, but we don't need to parse anything, so we can let nextExclOp be
     * NULL. Note that for partitions/inheriting/LIKE, exclusionOpNames will
     * be set, so we already allocated above.
     */
    if iswithoutoverlaps {
        if exclusionOpNames.is_null() {
            (*indexInfo).ii_ExclusionOps = palloc_array::<Oid>(nkeycols as Size);
            (*indexInfo).ii_ExclusionProcs = palloc_array::<Oid>(nkeycols as Size);
            (*indexInfo).ii_ExclusionStrats = palloc_array::<uint16>(nkeycols as Size);
        }
        nextExclOp = null_mut();
    }

    if OidIsValid(ddl_userid) {
        GetUserIdAndSecContext(&raw mut save_userid, &raw mut save_sec_context);
    }

    /*
     * process attributeList
     */
    attn = 0;
    foreach!(lc, attList, {
        let attribute: *mut IndexElem = *lfirst(lc) as *mut IndexElem;
        let atttype: Oid;
        let mut attcollation: Oid;

        /*
         * Process the column-or-expression to be indexed.
         */
        if !(*attribute).name.is_null() {
            /* Simple index attribute */
            let atttuple: HeapTuple;
            let attform: Form_pg_attribute;

            Assert!((*attribute).expr.is_null());
            atttuple = SearchSysCacheAttName(relId, (*attribute).name);
            if !HeapTupleIsValid(atttuple) {
                /* difference in error message spellings is historical */
                if isconstraint {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_UNDEFINED_COLUMN),
                        errmsg!(
                            "column \"%s\" named in key does not exist",
                            (*attribute).name
                        ),
                        parser_errposition(pstate, (*attribute).location)
                    );
                } else {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_UNDEFINED_COLUMN),
                        errmsg!("column \"%s\" does not exist", (*attribute).name),
                        parser_errposition(pstate, (*attribute).location)
                    );
                }
            }
            attform = GETSTRUCT(atttuple) as Form_pg_attribute;
            *(&raw mut (*indexInfo).ii_IndexAttrNumbers)
                .cast::<AttrNumber>()
                .offset(attn as isize) = (*attform).attnum;
            atttype = (*attform).atttypid;
            attcollation = (*attform).attcollation;
            ReleaseSysCache(atttuple);
        } else {
            /* Index expression */
            let mut expr: *mut Node = (*attribute).expr;

            Assert!(!expr.is_null());

            if attn >= nkeycols {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                    errmsg!("expressions are not supported in included columns"),
                    parser_errposition(pstate, (*attribute).location)
                );
            }
            atttype = exprType(expr);
            attcollation = exprCollation(expr);

            /*
             * Strip any top-level COLLATE clause.  This ensures that we treat
             * "x COLLATE y" and "(x COLLATE y)" alike.
             */
            while IsA(expr, T_CollateExpr) {
                expr = (*(expr as *mut CollateExpr)).arg as *mut Node;
            }

            if IsA(expr, T_Var) && (*(expr as *mut Var)).varattno != InvalidAttrNumber as AttrNumber
            {
                /*
                 * User wrote "(column)" or "(column COLLATE something)".
                 * Treat it like simple attribute anyway.
                 */
                *(&raw mut (*indexInfo).ii_IndexAttrNumbers)
                    .cast::<AttrNumber>()
                    .offset(attn as isize) = (*(expr as *mut Var)).varattno;
            } else {
                *(&raw mut (*indexInfo).ii_IndexAttrNumbers)
                    .cast::<AttrNumber>()
                    .offset(attn as isize) = 0; /* marks expression */
                (*indexInfo).ii_Expressions = lappend((*indexInfo).ii_Expressions, expr.cast());

                /*
                 * transformExpr() should have already rejected subqueries,
                 * aggregates, and window functions, based on the EXPR_KIND_
                 * for an index expression.
                 */

                /*
                 * An expression using mutable functions is probably wrong,
                 * since if you aren't going to get the same result for the
                 * same data every time, it's not clear what the index entries
                 * mean at all.
                 */
                if contain_mutable_functions_after_planning(expr as *mut Expr) {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                        errmsg!("functions in index expression must be marked IMMUTABLE"),
                        parser_errposition(pstate, (*attribute).location)
                    );
                }
            }
        }

        *typeOids.offset(attn as isize) = atttype;

        /*
         * Included columns have no collation, no opclass and no ordering
         * options.
         */
        if attn >= nkeycols {
            if !(*attribute).collation.is_null() {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                    errmsg!("including column does not support a collation"),
                    parser_errposition(pstate, (*attribute).location)
                );
            }
            if !(*attribute).opclass.is_null() {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                    errmsg!("including column does not support an operator class"),
                    parser_errposition(pstate, (*attribute).location)
                );
            }
            if (*attribute).ordering != SORTBY_DEFAULT {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                    errmsg!("including column does not support ASC/DESC options"),
                    parser_errposition(pstate, (*attribute).location)
                );
            }
            if (*attribute).nulls_ordering != SORTBY_NULLS_DEFAULT {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                    errmsg!("including column does not support NULLS FIRST/LAST options"),
                    parser_errposition(pstate, (*attribute).location)
                );
            }

            *opclassOids.offset(attn as isize) = InvalidOid;
            *opclassOptions.offset(attn as isize) = 0 as Datum;
            *colOptions.offset(attn as isize) = 0;
            *collationOids.offset(attn as isize) = InvalidOid;
            attn += 1;

            continue;
        }

        /*
         * Apply collation override if any.  Use of ddl_userid is necessary
         * due to ACL checks therein, and it's safe because collations don't
         * contain opaque expressions (or non-opaque expressions).
         */
        if !(*attribute).collation.is_null() {
            if OidIsValid(ddl_userid) {
                AtEOXact_GUC(false, *ddl_save_nestlevel);
                SetUserIdAndSecContext(ddl_userid, ddl_sec_context);
            }
            attcollation = get_collation_oid((*attribute).collation, false);
            if OidIsValid(ddl_userid) {
                SetUserIdAndSecContext(save_userid, save_sec_context);
                *ddl_save_nestlevel = NewGUCNestLevel();
                RestrictSearchPath();
            }
        }

        /*
         * Check we have a collation iff it's a collatable type.  The only
         * expected failures here are (1) COLLATE applied to a noncollatable
         * type, or (2) index expression had an unresolved collation.  But we
         * might as well code this to be a complete consistency check.
         */
        if type_is_collatable(atttype) {
            if !OidIsValid(attcollation) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INDETERMINATE_COLLATION),
                    errmsg!("could not determine which collation to use for index expression"),
                    errhint!("Use the COLLATE clause to set the collation explicitly."),
                    parser_errposition(pstate, (*attribute).location)
                );
            }
        } else if OidIsValid(attcollation) {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATATYPE_MISMATCH),
                errmsg!(
                    "collations are not supported by type %s",
                    format_type_be(atttype)
                ),
                parser_errposition(pstate, (*attribute).location)
            );
        }

        *collationOids.offset(attn as isize) = attcollation;

        /*
         * Identify the opclass to use.  Use of ddl_userid is necessary due to
         * ACL checks therein.  This is safe despite opclasses containing
         * opaque expressions (specifically, functions), because only
         * superusers can define opclasses.
         */
        if OidIsValid(ddl_userid) {
            AtEOXact_GUC(false, *ddl_save_nestlevel);
            SetUserIdAndSecContext(ddl_userid, ddl_sec_context);
        }
        *opclassOids.offset(attn as isize) = ResolveOpClass(
            (*attribute).opclass,
            atttype,
            accessMethodName,
            accessMethodId,
        );
        if OidIsValid(ddl_userid) {
            SetUserIdAndSecContext(save_userid, save_sec_context);
            *ddl_save_nestlevel = NewGUCNestLevel();
            RestrictSearchPath();
        }

        /*
         * Identify the exclusion operator, if any.
         */
        if !nextExclOp.is_null() {
            let opname: *mut List = *lfirst(nextExclOp) as *mut List;
            let opid: Oid;
            let opfamily: Oid;
            let strat: c_int;

            /*
             * Find the operator --- it must accept the column datatype
             * without runtime coercion (but binary compatibility is OK).
             * Operators contain opaque expressions (specifically, functions).
             * compatible_oper_opid() boils down to oper() and
             * IsBinaryCoercible().  PostgreSQL would have security problems
             * elsewhere if oper() started calling opaque expressions.
             */
            if OidIsValid(ddl_userid) {
                AtEOXact_GUC(false, *ddl_save_nestlevel);
                SetUserIdAndSecContext(ddl_userid, ddl_sec_context);
            }
            opid = compatible_oper_opid(opname, atttype, atttype, false);
            if OidIsValid(ddl_userid) {
                SetUserIdAndSecContext(save_userid, save_sec_context);
                *ddl_save_nestlevel = NewGUCNestLevel();
                RestrictSearchPath();
            }

            /*
             * Only allow commutative operators to be used in exclusion
             * constraints. If X conflicts with Y, but Y does not conflict
             * with X, bad things will happen.
             */
            if get_commutator(opid) != opid {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_WRONG_OBJECT_TYPE),
                    errmsg!("operator %s is not commutative", format_operator(opid)),
                    errdetail!("Only commutative operators can be used in exclusion constraints."),
                    parser_errposition(pstate, (*attribute).location)
                );
            }

            /*
             * Operator must be a member of the right opfamily, too
             */
            opfamily = get_opclass_family(*opclassOids.offset(attn as isize));
            strat = get_op_opfamily_strategy(opid, opfamily);
            if strat == 0 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_WRONG_OBJECT_TYPE),
                    errmsg!(
                        "operator %s is not a member of operator family \"%s\"",
                        format_operator(opid),
                        get_opfamily_name(opfamily, false)
                    ),
                    errdetail!(
                        "The exclusion operator must be related to the index operator class for the constraint."
                    ),
                    parser_errposition(pstate, (*attribute).location)
                );
            }

            *(*indexInfo).ii_ExclusionOps.offset(attn as isize) = opid;
            *(*indexInfo).ii_ExclusionProcs.offset(attn as isize) = get_opcode(opid);
            *(*indexInfo).ii_ExclusionStrats.offset(attn as isize) = strat as uint16;
            nextExclOp = lnext(exclusionOpNames, nextExclOp);
        } else if iswithoutoverlaps {
            let cmptype: CompareType;
            let mut strat: StrategyNumber = 0;
            let mut opid: Oid = 0;

            if attn == nkeycols - 1 {
                cmptype = COMPARE_OVERLAP;
            } else {
                cmptype = COMPARE_EQ;
            }
            GetOperatorFromCompareType(
                *opclassOids.offset(attn as isize),
                InvalidOid,
                cmptype,
                &raw mut opid,
                &raw mut strat,
            );
            *(*indexInfo).ii_ExclusionOps.offset(attn as isize) = opid;
            *(*indexInfo).ii_ExclusionProcs.offset(attn as isize) = get_opcode(opid);
            *(*indexInfo).ii_ExclusionStrats.offset(attn as isize) = strat;
        }

        /*
         * Set up the per-column options (indoption field).  For now, this is
         * zero for any un-ordered index, while ordered indexes have DESC and
         * NULLS FIRST/LAST options.
         */
        *colOptions.offset(attn as isize) = 0;
        if amcanorder {
            /* default ordering is ASC */
            if (*attribute).ordering == SORTBY_DESC {
                *colOptions.offset(attn as isize) |= INDOPTION_DESC as int16;
            }
            /* default null ordering is LAST for ASC, FIRST for DESC */
            if (*attribute).nulls_ordering == SORTBY_NULLS_DEFAULT {
                if (*attribute).ordering == SORTBY_DESC {
                    *colOptions.offset(attn as isize) |= INDOPTION_NULLS_FIRST as int16;
                }
            } else if (*attribute).nulls_ordering == SORTBY_NULLS_FIRST {
                *colOptions.offset(attn as isize) |= INDOPTION_NULLS_FIRST as int16;
            }
        } else {
            /* index AM does not support ordering */
            if (*attribute).ordering != SORTBY_DEFAULT {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                    errmsg!(
                        "access method \"%s\" does not support ASC/DESC options",
                        accessMethodName
                    ),
                    parser_errposition(pstate, (*attribute).location)
                );
            }
            if (*attribute).nulls_ordering != SORTBY_NULLS_DEFAULT {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                    errmsg!(
                        "access method \"%s\" does not support NULLS FIRST/LAST options",
                        accessMethodName
                    ),
                    parser_errposition(pstate, (*attribute).location)
                );
            }
        }

        /* Set up the per-column opclass options (attoptions field). */
        if !(*attribute).opclassopts.is_null() {
            Assert!(attn < nkeycols);

            *opclassOptions.offset(attn as isize) = transformRelOptions(
                0 as Datum,
                (*attribute).opclassopts,
                null_mut(),
                null_mut(),
                false,
                false,
            );
        } else {
            *opclassOptions.offset(attn as isize) = 0 as Datum;
        }

        attn += 1;
    });
}

/*
 * Resolve possibly-defaulted operator class specification
 *
 * Note: This is used to resolve operator class specifications in index and
 * partition key definitions.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ResolveOpClass(
    opclass: *const List,
    attrType: Oid,
    accessMethodName: *const c_char,
    accessMethodId: Oid,
) -> Oid {
    pg_func!(ResolveOpClass);
    let mut schemaname: *mut c_char = null_mut();
    let mut opcname: *mut c_char = null_mut();
    let tuple: HeapTuple;
    let opform: Form_pg_opclass;
    let mut opClassId: Oid;
    let opInputType: Oid;

    if opclass.is_null() {
        /* no operator class specified, so find the default */
        opClassId = GetDefaultOpClass(attrType, accessMethodId);
        if !OidIsValid(opClassId) {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_OBJECT),
                errmsg!(
                    "data type %s has no default operator class for access method \"%s\"",
                    format_type_be(attrType),
                    accessMethodName
                ),
                errhint!(
                    "You must specify an operator class for the index or define a default operator class for the data type."
                )
            );
        }
        return opClassId;
    }

    /*
     * Specific opclass name given, so look up the opclass.
     */

    /* deconstruct the name list */
    DeconstructQualifiedName(opclass, &raw mut schemaname, &raw mut opcname);

    if !schemaname.is_null() {
        /* Look in specific schema only */
        let namespaceId: Oid;

        namespaceId = LookupExplicitNamespace(schemaname, false);
        tuple = SearchSysCache3(
            CLAAMNAMENSP,
            ObjectIdGetDatum(accessMethodId),
            PointerGetDatum(opcname),
            ObjectIdGetDatum(namespaceId),
        );
    } else {
        /* Unqualified opclass name, so search the search path */
        opClassId = OpclassnameGetOpcid(accessMethodId, opcname);
        if !OidIsValid(opClassId) {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_OBJECT),
                errmsg!(
                    "operator class \"%s\" does not exist for access method \"%s\"",
                    opcname,
                    accessMethodName
                )
            );
        }
        tuple = SearchSysCache1(CLAOID, ObjectIdGetDatum(opClassId));
    }

    if !HeapTupleIsValid(tuple) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!(
                "operator class \"%s\" does not exist for access method \"%s\"",
                NameListToString(opclass),
                accessMethodName
            )
        );
    }

    /*
     * Verify that the index operator class accepts this datatype.  Note we
     * will accept binary compatibility.
     */
    opform = GETSTRUCT(tuple) as Form_pg_opclass;
    opClassId = (*opform).oid;
    opInputType = (*opform).opcintype;

    if !IsBinaryCoercible(attrType, opInputType) {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATATYPE_MISMATCH),
            errmsg!(
                "operator class \"%s\" does not accept data type %s",
                NameListToString(opclass),
                format_type_be(attrType)
            )
        );
    }

    ReleaseSysCache(tuple);

    opClassId
}

/*
 * GetDefaultOpClass
 *
 * Given the OIDs of a datatype and an access method, find the default
 * operator class, if any.  Returns InvalidOid if there is none.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetDefaultOpClass(mut type_id: Oid, am_id: Oid) -> Oid {
    pg_func!(GetDefaultOpClass);
    let mut result: Oid = InvalidOid;
    let mut nexact: c_int = 0;
    let mut ncompatible: c_int = 0;
    let mut ncompatiblepreferred: c_int = 0;
    let rel: Relation;
    let mut skey = MaybeUninit::<[ScanKeyData; 1]>::uninit();
    let scan: SysScanDesc;
    let mut tup: HeapTuple;
    let tcategory: TYPCATEGORY;

    /* If it's a domain, look at the base type instead */
    type_id = getBaseType(type_id);

    tcategory = TypeCategory(type_id);

    /*
     * We scan through all the opclasses available for the access method,
     * looking for one that is marked default and matches the target type
     * (either exactly or binary-compatibly, but prefer an exact match).
     *
     * We could find more than one binary-compatible match.  If just one is
     * for a preferred type, use that one; otherwise we fail, forcing the user
     * to specify which one he wants.  (The preferred-type special case is a
     * kluge for varchar: it's binary-compatible to both text and bpchar, so
     * we need a tiebreaker.)  If we find more than one exact match, then
     * someone put bogus entries in pg_opclass.
     */
    rel = table_open(OperatorClassRelationId as Oid, AccessShareLock as LOCKMODE);

    ScanKeyInit(
        skey.as_mut_ptr().cast::<ScanKeyData>().offset(0),
        Anum_pg_opclass_opcmethod as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(am_id),
    );

    scan = systable_beginscan(
        rel,
        OpclassAmNameNspIndexId as Oid,
        true,
        null_mut(),
        1,
        skey.as_mut_ptr().cast::<ScanKeyData>(),
    );

    loop {
        tup = systable_getnext(scan);
        if !HeapTupleIsValid(tup) {
            break;
        }
        let opclass: Form_pg_opclass = GETSTRUCT(tup) as Form_pg_opclass;

        /* ignore altogether if not a default opclass */
        if !(*opclass).opcdefault {
            continue;
        }
        if (*opclass).opcintype == type_id {
            nexact += 1;
            result = (*opclass).oid;
        } else if nexact == 0 && IsBinaryCoercible(type_id, (*opclass).opcintype) {
            if IsPreferredType(tcategory, (*opclass).opcintype) {
                ncompatiblepreferred += 1;
                result = (*opclass).oid;
            } else if ncompatiblepreferred == 0 {
                ncompatible += 1;
                result = (*opclass).oid;
            }
        }
    }

    systable_endscan(scan);

    table_close(rel, AccessShareLock as LOCKMODE);

    /* raise error if pg_opclass contains inconsistent data */
    if nexact > 1 {
        ereport!(
            ERROR,
            errcode(ERRCODE_DUPLICATE_OBJECT),
            errmsg!(
                "there are multiple default operator classes for data type %s",
                format_type_be(type_id)
            )
        );
    }

    if nexact == 1 || ncompatiblepreferred == 1 || (ncompatiblepreferred == 0 && ncompatible == 1) {
        return result;
    }

    InvalidOid
}

/*
 * GetOperatorFromCompareType
 *
 * opclass - the opclass to use
 * rhstype - the type for the right-hand side, or InvalidOid to use the type of the given opclass.
 * cmptype - kind of operator to find
 * opid - holds the operator we found
 * strat - holds the output strategy number
 *
 * Finds an operator from a CompareType.  This is used for temporal index
 * constraints (and other temporal features) to look up equality and overlaps
 * operators.  We ask an opclass support function to translate from the
 * compare type to the internal strategy numbers.  Raises ERROR on search
 * failure.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetOperatorFromCompareType(
    opclass: Oid,
    mut rhstype: Oid,
    cmptype: CompareType,
    opid: *mut Oid,
    strat: *mut StrategyNumber,
) {
    pg_func!(GetOperatorFromCompareType);
    let amid: Oid;
    let mut opfamily: Oid = 0;
    let mut opcintype: Oid = 0;

    Assert!(cmptype == COMPARE_EQ || cmptype == COMPARE_OVERLAP || cmptype == COMPARE_CONTAINED_BY);

    /*
     * Use the opclass to get the opfamily, opcintype, and access method. If
     * any of this fails, quit early.
     */
    if !get_opclass_opfamily_and_input_type(opclass, &raw mut opfamily, &raw mut opcintype) {
        elog!(ERROR, "cache lookup failed for opclass %u", opclass);
    }

    amid = get_opclass_method(opclass);

    /*
     * Ask the index AM to translate to its internal stratnum
     */
    *strat = IndexAmTranslateCompareType(cmptype, amid, opfamily, true);
    if *strat == InvalidStrategy {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            if cmptype == COMPARE_EQ {
                errmsg!(
                    "could not identify an equality operator for type %s",
                    format_type_be(opcintype)
                )
            } else if cmptype == COMPARE_OVERLAP {
                errmsg!(
                    "could not identify an overlaps operator for type %s",
                    format_type_be(opcintype)
                )
            } else if cmptype == COMPARE_CONTAINED_BY {
                errmsg!(
                    "could not identify a contained-by operator for type %s",
                    format_type_be(opcintype)
                )
            } else {
                0
            },
            errdetail!(
                "Could not translate compare type %d for operator family \"%s\" of access method \"%s\".",
                cmptype as c_int,
                get_opfamily_name(opfamily, false),
                get_am_name(amid)
            )
        );
    }

    /*
     * We parameterize rhstype so foreign keys can ask for a <@ operator whose
     * rhs matches the aggregate function. For example range_agg returns
     * anymultirange.
     */
    if !OidIsValid(rhstype) {
        rhstype = opcintype;
    }
    *opid = get_opfamily_member(opfamily, opcintype, rhstype, *strat as int16);

    if !OidIsValid(*opid) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            if cmptype == COMPARE_EQ {
                errmsg!(
                    "could not identify an equality operator for type %s",
                    format_type_be(opcintype)
                )
            } else if cmptype == COMPARE_OVERLAP {
                errmsg!(
                    "could not identify an overlaps operator for type %s",
                    format_type_be(opcintype)
                )
            } else if cmptype == COMPARE_CONTAINED_BY {
                errmsg!(
                    "could not identify a contained-by operator for type %s",
                    format_type_be(opcintype)
                )
            } else {
                0
            },
            errdetail!(
                "There is no suitable operator in operator family \"%s\" for access method \"%s\".",
                get_opfamily_name(opfamily, false),
                get_am_name(amid)
            )
        );
    }
}

/*
 *	makeObjectName()
 *
 *	Create a name for an implicitly created index, sequence, constraint,
 *	extended statistics, etc.
 *
 *	The parameters are typically: the original table name, the original field
 *	name, and a "type" string (such as "seq" or "pkey").    The field name
 *	and/or type can be NULL if not relevant.
 *
 *	The result is a palloc'd string.
 *
 *	The basic result we want is "name1_name2_label", omitting "_name2" or
 *	"_label" when those parameters are NULL.  However, we must generate
 *	a name with less than NAMEDATALEN characters!  So, we truncate one or
 *	both names if necessary to make a short-enough string.  The label part
 *	is never truncated (so it had better be reasonably short).
 *
 *	The caller is responsible for checking uniqueness of the generated
 *	name and retrying as needed; retrying will be done by altering the
 *	"label" string (which is why we never truncate that part).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn makeObjectName(
    name1: *const c_char,
    name2: *const c_char,
    label: *const c_char,
) -> *mut c_char {
    let name: *mut c_char;
    let mut overhead: c_int = 0; /* chars needed for label and underscores */
    let availchars: c_int; /* chars available for name(s) */
    let mut name1chars: c_int; /* chars allocated to name1 */
    let mut name2chars: c_int; /* chars allocated to name2 */
    let mut ndx: c_int;

    name1chars = strlen(name1) as c_int;
    if !name2.is_null() {
        name2chars = strlen(name2) as c_int;
        overhead += 1; /* allow for separating underscore */
    } else {
        name2chars = 0;
    }
    if !label.is_null() {
        /* int += size_t: computed in size_t, converted back to int */
        overhead = (overhead as Size)
            .wrapping_add(strlen(label) as Size)
            .wrapping_add(1) as c_int;
    }

    availchars = NAMEDATALEN.wrapping_sub(1).wrapping_sub(overhead);
    Assert!(availchars > 0); /* else caller chose a bad label */

    /*
     * If we must truncate, preferentially truncate the longer name. This
     * logic could be expressed without a loop, but it's simple and obvious as
     * a loop.
     */
    while name1chars.wrapping_add(name2chars) > availchars {
        if name1chars > name2chars {
            name1chars = name1chars.wrapping_sub(1);
        } else {
            name2chars = name2chars.wrapping_sub(1);
        }
    }

    name1chars = pg_mbcliplen(name1, name1chars, name1chars);
    if !name2.is_null() {
        name2chars = pg_mbcliplen(name2, name2chars, name2chars);
    }

    /* Now construct the string using the chosen lengths */
    name = palloc(
        name1chars
            .wrapping_add(name2chars)
            .wrapping_add(overhead)
            .wrapping_add(1) as Size,
    ) as *mut c_char;
    memcpy(name.cast(), name1.cast(), name1chars as Size as _);
    ndx = name1chars;
    if !name2.is_null() {
        *name.offset(ndx as isize) = b'_' as c_char;
        ndx += 1;
        memcpy(
            name.offset(ndx as isize).cast(),
            name2.cast(),
            name2chars as Size as _,
        );
        ndx += name2chars;
    }
    if !label.is_null() {
        *name.offset(ndx as isize) = b'_' as c_char;
        ndx += 1;
        strcpy(name.offset(ndx as isize), label);
    } else {
        *name.offset(ndx as isize) = b'\0' as c_char;
    }

    name
}

/*
 * Select a nonconflicting name for a new relation.  This is ordinarily
 * used to choose index names (which is why it's here) but it can also
 * be used for sequences, or any autogenerated relation kind.
 *
 * name1, name2, and label are used the same way as for makeObjectName(),
 * except that the label can't be NULL; digits will be appended to the label
 * if needed to create a name that is unique within the specified namespace.
 *
 * If isconstraint is true, we also avoid choosing a name matching any
 * existing constraint in the same namespace.  (This is stricter than what
 * Postgres itself requires, but the SQL standard says that constraint names
 * should be unique within schemas, so we follow that for autogenerated
 * constraint names.)
 *
 * Note: it is theoretically possible to get a collision anyway, if someone
 * else chooses the same name concurrently.  We shorten the race condition
 * window by checking for conflicting relations using SnapshotDirty, but
 * that doesn't close the window entirely.  This is fairly unlikely to be
 * a problem in practice, especially if one is holding an exclusive lock on
 * the relation identified by name1.  However, if choosing multiple names
 * within a single command, you'd better create the new object and do
 * CommandCounterIncrement before choosing the next one!
 *
 * Returns a palloc'd string.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ChooseRelationName(
    name1: *const c_char,
    name2: *const c_char,
    label: *const c_char,
    namespaceid: Oid,
    isconstraint: bool,
) -> *mut c_char {
    let mut pass: c_int = 0;
    let mut relname: *mut c_char; /* = NULL in the C; the loop always assigns it first */
    /* uninitialized in the C */
    let mut modlabel: [c_char; NAMEDATALEN as usize] = [0; NAMEDATALEN as usize];
    let mut SnapshotDirty = MaybeUninit::<SnapshotData>::uninit();
    let pgclassrel: Relation;

    /* prepare to search pg_class with a dirty snapshot */
    InitDirtySnapshot(SnapshotDirty.as_mut_ptr());
    pgclassrel = table_open(RelationRelationId as Oid, AccessShareLock as LOCKMODE);

    /* try the unmodified label first */
    strlcpy(
        modlabel.as_mut_ptr(),
        label,
        size_of::<[c_char; NAMEDATALEN as usize]>() as _,
    );

    loop {
        let mut key = MaybeUninit::<[ScanKeyData; 2]>::uninit();
        let scan: SysScanDesc;
        let collides: bool;

        relname = makeObjectName(name1, name2, modlabel.as_ptr());

        /* is there any conflicting relation name? */
        ScanKeyInit(
            key.as_mut_ptr().cast::<ScanKeyData>().offset(0),
            Anum_pg_class_relname as AttrNumber,
            BTEqualStrategyNumber as StrategyNumber,
            F_NAMEEQ as RegProcedure,
            CStringGetDatum(relname),
        );
        ScanKeyInit(
            key.as_mut_ptr().cast::<ScanKeyData>().offset(1),
            Anum_pg_class_relnamespace as AttrNumber,
            BTEqualStrategyNumber as StrategyNumber,
            F_OIDEQ as RegProcedure,
            ObjectIdGetDatum(namespaceid),
        );

        scan = systable_beginscan(
            pgclassrel,
            ClassNameNspIndexId as Oid,
            true, /* indexOK */
            SnapshotDirty.as_mut_ptr(),
            2,
            key.as_mut_ptr().cast::<ScanKeyData>(),
        );

        collides = HeapTupleIsValid(systable_getnext(scan));

        systable_endscan(scan);

        /* break out of loop if no conflict */
        if !collides && (!isconstraint || !ConstraintNameExists(relname, namespaceid)) {
            /*
             * The C nests the second test inside "if (!collides)"; the
             * short-circuit order is the same.
             */
            break;
        }

        /* found a conflict, so try a new name component */
        pfree(relname.cast());
        pass += 1;
        snprintf!(
            modlabel.as_mut_ptr(),
            size_of::<[c_char; NAMEDATALEN as usize]>(),
            "%s%d",
            label,
            pass
        );
    }

    table_close(pgclassrel, AccessShareLock as LOCKMODE);

    relname
}

/*
 * Select the name to be used for an index.
 *
 * The argument list is pretty ad-hoc :-(
 */
unsafe fn ChooseIndexName(
    tabname: *const c_char,
    namespaceId: Oid,
    colnames: *const List,
    exclusionOpNames: *const List,
    primary: bool,
    isconstraint: bool,
) -> *mut c_char {
    let indexname: *mut c_char;

    if primary {
        /* the primary key's name does not depend on the specific column(s) */
        indexname = ChooseRelationName(tabname, null_mut(), c"pkey".as_ptr(), namespaceId, true);
    } else if !exclusionOpNames.is_null() {
        indexname = ChooseRelationName(
            tabname,
            ChooseIndexNameAddition(colnames),
            c"excl".as_ptr(),
            namespaceId,
            true,
        );
    } else if isconstraint {
        indexname = ChooseRelationName(
            tabname,
            ChooseIndexNameAddition(colnames),
            c"key".as_ptr(),
            namespaceId,
            true,
        );
    } else {
        indexname = ChooseRelationName(
            tabname,
            ChooseIndexNameAddition(colnames),
            c"idx".as_ptr(),
            namespaceId,
            false,
        );
    }

    indexname
}

/*
 * Generate "name2" for a new index given the list of column names for it
 * (as produced by ChooseIndexColumnNames).  This will be passed to
 * ChooseRelationName along with the parent table name and a suitable label.
 *
 * We know that less than NAMEDATALEN characters will actually be used,
 * so we can truncate the result once we've generated that many.
 *
 * XXX See also ChooseForeignKeyConstraintNameAddition and
 * ChooseExtendedStatisticNameAddition.
 */
unsafe fn ChooseIndexNameAddition(colnames: *const List) -> *mut c_char {
    /* uninitialized in the C */
    let mut buf: [c_char; (NAMEDATALEN * 2) as usize] = [0; (NAMEDATALEN * 2) as usize];
    let mut buflen: c_int = 0;
    let mut lc: *mut ListCell;

    *buf.as_mut_ptr().offset(0) = b'\0' as c_char;
    foreach!(lc, colnames, {
        let name: *const c_char = *lfirst(lc) as *const c_char;

        if buflen > 0 {
            *buf.as_mut_ptr().offset(buflen as isize) = b'_' as c_char; /* insert _ between names */
            buflen += 1;
        }

        /*
         * At this point we have buflen <= NAMEDATALEN.  name should be less
         * than NAMEDATALEN already, but use strlcpy for paranoia.
         */
        strlcpy(
            buf.as_mut_ptr().offset(buflen as isize),
            name,
            NAMEDATALEN as _,
        );
        /* int += size_t: computed in size_t, converted back to int */
        buflen = (buflen as Size).wrapping_add(strlen(buf.as_ptr().offset(buflen as isize)) as Size)
            as c_int;
        if buflen >= NAMEDATALEN {
            break;
        }
    });
    pstrdup(buf.as_ptr())
}

/*
 * Select the actual names to be used for the columns of an index, given the
 * list of IndexElems for the columns.  This is mostly about ensuring the
 * names are unique so we don't get a conflicting-attribute-names error.
 *
 * Returns a List of plain strings (char *, not String nodes).
 */
unsafe fn ChooseIndexColumnNames(indexElems: *const List) -> *mut List {
    let mut result: *mut List = NIL;
    let mut lc: *mut ListCell;

    foreach!(lc, indexElems, {
        let ielem: *mut IndexElem = *lfirst(lc) as *mut IndexElem;
        let origname: *const c_char;
        let mut curname: *const c_char;
        let mut i: c_int;
        /* uninitialized in the C */
        let mut buf: [c_char; NAMEDATALEN as usize] = [0; NAMEDATALEN as usize];

        /* Get the preliminary name from the IndexElem */
        if !(*ielem).indexcolname.is_null() {
            origname = (*ielem).indexcolname; /* caller-specified name */
        } else if !(*ielem).name.is_null() {
            origname = (*ielem).name; /* simple column reference */
        } else {
            origname = c"expr".as_ptr(); /* default name for expression */
        }

        /* If it conflicts with any previous column, tweak it */
        curname = origname;
        i = 1;
        loop {
            let mut lc2: *mut ListCell;
            /* uninitialized in the C */
            let mut nbuf: [c_char; 32] = [0; 32];
            let nlen: c_int;

            foreach!(lc2, result, {
                if strcmp(curname, *lfirst(lc2) as *const c_char) == 0 {
                    break;
                }
            });
            if lc2.is_null() {
                break; /* found nonconflicting name */
            }

            sprintf!(nbuf.as_mut_ptr(), "%d", i);

            /* Ensure generated names are shorter than NAMEDATALEN */
            nlen = pg_mbcliplen(
                origname,
                strlen(origname) as c_int,
                ((NAMEDATALEN - 1) as Size).wrapping_sub(strlen(nbuf.as_ptr()) as Size) as c_int,
            );
            memcpy(buf.as_mut_ptr().cast(), origname.cast(), nlen as Size as _);
            strcpy(buf.as_mut_ptr().offset(nlen as isize), nbuf.as_ptr());
            curname = buf.as_ptr();
            i += 1;
        }

        /* And attach to the result list */
        result = lappend(result, pstrdup(curname).cast());
    });
    result
}

/*
 * ExecReindex
 *
 * Primary entry point for manual REINDEX commands.  This is mainly a
 * preparation wrapper for the real operations that will happen in
 * each subroutine of REINDEX.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecReindex(
    pstate: *mut ParseState,
    stmt: *const ReindexStmt,
    isTopLevel: bool,
) {
    pg_func!(ExecReindex);
    let mut params: ReindexParams = ReindexParams {
        options: 0,
        tablespaceOid: 0,
    };
    let mut lc: *mut ListCell;
    let mut concurrently: bool = false;
    let mut verbose: bool = false;
    let mut tablespacename: *mut c_char = null_mut();

    /* Parse option list */
    foreach!(lc, (*stmt).params, {
        let opt: *mut DefElem = *lfirst(lc) as *mut DefElem;

        if strcmp((*opt).defname, c"verbose".as_ptr()) == 0 {
            verbose = defGetBoolean(opt);
        } else if strcmp((*opt).defname, c"concurrently".as_ptr()) == 0 {
            concurrently = defGetBoolean(opt);
        } else if strcmp((*opt).defname, c"tablespace".as_ptr()) == 0 {
            tablespacename = defGetString(opt);
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_SYNTAX_ERROR),
                errmsg!(
                    "unrecognized %s option \"%s\"",
                    c"REINDEX".as_ptr(),
                    (*opt).defname
                ),
                parser_errposition(pstate, (*opt).location)
            );
        }
    });

    if concurrently {
        PreventInTransactionBlock(isTopLevel, c"REINDEX CONCURRENTLY".as_ptr());
    }

    params.options = ((if verbose { REINDEXOPT_VERBOSE } else { 0 })
        | (if concurrently {
            REINDEXOPT_CONCURRENTLY
        } else {
            0
        })) as uint32;

    /*
     * Assign the tablespace OID to move indexes to, with InvalidOid to do
     * nothing.
     */
    if !tablespacename.is_null() {
        params.tablespaceOid = get_tablespace_oid(tablespacename, false);

        /* Check permissions except when moving to database's default */
        if OidIsValid(params.tablespaceOid) && params.tablespaceOid != MyDatabaseTableSpace {
            let aclresult: AclResult;

            aclresult = object_aclcheck(
                TableSpaceRelationId as Oid,
                params.tablespaceOid,
                GetUserId(),
                ACL_CREATE as AclMode,
            );
            if aclresult != ACLCHECK_OK {
                aclcheck_error(
                    aclresult,
                    OBJECT_TABLESPACE,
                    get_tablespace_name(params.tablespaceOid),
                );
            }
        }
    } else {
        params.tablespaceOid = InvalidOid;
    }

    match (*stmt).kind {
        REINDEX_OBJECT_INDEX => {
            ReindexIndex(stmt, &raw const params, isTopLevel);
        }
        REINDEX_OBJECT_TABLE => {
            ReindexTable(stmt, &raw const params, isTopLevel);
        }
        REINDEX_OBJECT_SCHEMA | REINDEX_OBJECT_SYSTEM | REINDEX_OBJECT_DATABASE => {
            /*
             * This cannot run inside a user transaction block; if we were
             * inside a transaction, then its commit- and
             * start-transaction-command calls would not have the intended
             * effect!
             */
            PreventInTransactionBlock(
                isTopLevel,
                if (*stmt).kind == REINDEX_OBJECT_SCHEMA {
                    c"REINDEX SCHEMA".as_ptr()
                } else if (*stmt).kind == REINDEX_OBJECT_SYSTEM {
                    c"REINDEX SYSTEM".as_ptr()
                } else {
                    c"REINDEX DATABASE".as_ptr()
                },
            );
            ReindexMultipleTables(stmt, &raw const params);
        }
        _ => {
            elog!(ERROR, "unrecognized object type: %d", (*stmt).kind as c_int);
        }
    }
}

/*
 * ReindexIndex
 *		Recreate a specific index.
 */
unsafe fn ReindexIndex(stmt: *const ReindexStmt, params: *const ReindexParams, isTopLevel: bool) {
    let indexRelation: *const RangeVar = (*stmt).relation;
    let mut state: ReindexIndexCallbackState = zeroed(); /* uninitialized in the C */
    let indOid: Oid;
    let persistence: c_char;
    let relkind: c_char;

    /*
     * Find and lock index, and check permissions on table; use callback to
     * obtain lock on table first, to avoid deadlock hazard.  The lock level
     * used here must match the index lock obtained in reindex_index().
     *
     * If it's a temporary index, we will perform a non-concurrent reindex,
     * even if CONCURRENTLY was requested.  In that case, reindex_index() will
     * upgrade the lock, but that's OK, because other sessions can't hold
     * locks on our temporary table.
     */
    state.params = *params;
    state.locked_table_oid = InvalidOid;
    indOid = RangeVarGetRelidExtended(
        indexRelation,
        if ((*params).options & REINDEXOPT_CONCURRENTLY as uint32) != 0 {
            ShareUpdateExclusiveLock as LOCKMODE
        } else {
            AccessExclusiveLock as LOCKMODE
        },
        0,
        Some(RangeVarCallbackForReindexIndex),
        (&raw mut state).cast::<c_void>(),
    );

    /*
     * Obtain the current persistence and kind of the existing index.  We
     * already hold a lock on the index.
     */
    persistence = get_rel_persistence(indOid);
    relkind = get_rel_relkind(indOid);

    if relkind == RELKIND_PARTITIONED_INDEX as c_char {
        ReindexPartitions(stmt, indOid, params, isTopLevel);
    } else if ((*params).options & REINDEXOPT_CONCURRENTLY as uint32) != 0
        && persistence != RELPERSISTENCE_TEMP as c_char
    {
        ReindexRelationConcurrently(stmt, indOid, params);
    } else {
        let mut newparams: ReindexParams = *params;

        newparams.options |= REINDEXOPT_REPORT_PROGRESS as uint32;
        reindex_index(stmt, indOid, false, persistence, &raw const newparams);
    }
}

/*
 * Check permissions on table before acquiring relation lock; also lock
 * the heap before the RangeVarGetRelidExtended takes the index lock, to avoid
 * deadlocks.
 */
unsafe extern "C" fn RangeVarCallbackForReindexIndex(
    relation: *const RangeVar,
    relId: Oid,
    oldRelId: Oid,
    arg: *mut c_void,
) {
    pg_func!(RangeVarCallbackForReindexIndex);
    let relkind: c_char;
    let state: *mut ReindexIndexCallbackState = arg as *mut ReindexIndexCallbackState;
    let table_lockmode: LOCKMODE;
    let table_oid: Oid;
    let aclresult: AclResult;

    /*
     * Lock level here should match table lock in reindex_index() for
     * non-concurrent case and table locks used by index_concurrently_*() for
     * concurrent case.
     */
    table_lockmode = if ((*state).params.options & REINDEXOPT_CONCURRENTLY as uint32) != 0 {
        ShareUpdateExclusiveLock as LOCKMODE
    } else {
        ShareLock as LOCKMODE
    };

    /*
     * If we previously locked some other index's heap, and the name we're
     * looking up no longer refers to that relation, release the now-useless
     * lock.
     */
    if relId != oldRelId && OidIsValid(oldRelId) {
        UnlockRelationOid((*state).locked_table_oid, table_lockmode);
        (*state).locked_table_oid = InvalidOid;
    }

    /* If the relation does not exist, there's nothing more to do. */
    if !OidIsValid(relId) {
        return;
    }

    /* If the relation does exist, check whether it's an index. */
    relkind = get_rel_relkind(relId);
    if relkind != RELKIND_INDEX as c_char && relkind != RELKIND_PARTITIONED_INDEX as c_char {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!("\"%s\" is not an index", (*relation).relname)
        );
    }

    /* Look up the index's table. */
    table_oid = IndexGetRelation(relId, false);

    /*
     * In the unlikely event that, upon retry, we get the same index OID with
     * a different table OID, fail.  RangeVarGetRelidExtended() will have
     * already locked the index in this case, and it won't retry again, so we
     * can't lock the newly discovered table OID without risking deadlock.
     * Also, while this corner case is indeed possible, it is extremely
     * unlikely to happen in practice, so it's probably not worth any more
     * effort than this.
     */
    if relId == oldRelId && table_oid != (*state).locked_table_oid {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!("index \"%s\" was concurrently dropped", (*relation).relname)
        );
    }

    /* Check permissions. */
    aclresult = pg_class_aclcheck(table_oid, GetUserId(), ACL_MAINTAIN as AclMode);
    if aclresult != ACLCHECK_OK {
        aclcheck_error(aclresult, OBJECT_INDEX, (*relation).relname);
    }

    /* Lock heap before index to avoid deadlock. */
    if relId != oldRelId {
        LockRelationOid(table_oid, table_lockmode);
        (*state).locked_table_oid = table_oid;
    }
}

/*
 * ReindexTable
 *		Recreate all indexes of a table (and of its toast table, if any)
 */
unsafe fn ReindexTable(
    stmt: *const ReindexStmt,
    params: *const ReindexParams,
    isTopLevel: bool,
) -> Oid {
    pg_func!(ReindexTable);
    let heapOid: Oid;
    let result: bool;
    let relation: *const RangeVar = (*stmt).relation;

    /*
     * The lock level used here should match reindex_relation().
     *
     * If it's a temporary table, we will perform a non-concurrent reindex,
     * even if CONCURRENTLY was requested.  In that case, reindex_relation()
     * will upgrade the lock, but that's OK, because other sessions can't hold
     * locks on our temporary table.
     */
    heapOid = RangeVarGetRelidExtended(
        relation,
        if ((*params).options & REINDEXOPT_CONCURRENTLY as uint32) != 0 {
            ShareUpdateExclusiveLock as LOCKMODE
        } else {
            ShareLock as LOCKMODE
        },
        0,
        Some(RangeVarCallbackMaintainsTable),
        null_mut(),
    );

    if get_rel_relkind(heapOid) == RELKIND_PARTITIONED_TABLE as c_char {
        ReindexPartitions(stmt, heapOid, params, isTopLevel);
    } else if ((*params).options & REINDEXOPT_CONCURRENTLY as uint32) != 0
        && get_rel_persistence(heapOid) != RELPERSISTENCE_TEMP as c_char
    {
        result = ReindexRelationConcurrently(stmt, heapOid, params);

        if !result {
            ereport!(
                NOTICE,
                errmsg!(
                    "table \"%s\" has no indexes that can be reindexed concurrently",
                    (*relation).relname
                )
            );
        }
    } else {
        let mut newparams: ReindexParams = *params;

        newparams.options |= REINDEXOPT_REPORT_PROGRESS as uint32;
        result = reindex_relation(
            stmt,
            heapOid,
            REINDEX_REL_PROCESS_TOAST | REINDEX_REL_CHECK_CONSTRAINTS,
            &raw const newparams,
        );
        if !result {
            ereport!(
                NOTICE,
                errmsg!(
                    "table \"%s\" has no indexes to reindex",
                    (*relation).relname
                )
            );
        }
    }

    heapOid
}

/*
 * ReindexMultipleTables
 *		Recreate indexes of tables selected by objectName/objectKind.
 *
 * To reduce the probability of deadlocks, each table is reindexed in a
 * separate transaction, so we can release the lock on it right away.
 * That means this must not be called within a user transaction block!
 */
#[allow(clippy::if_same_then_else)] /* as the C has it */
unsafe fn ReindexMultipleTables(stmt: *const ReindexStmt, params: *const ReindexParams) {
    pg_func!(ReindexMultipleTables);
    let objectOid: Oid;
    let relationRelation: Relation;
    let scan: TableScanDesc;
    let mut scan_keys = MaybeUninit::<[ScanKeyData; 1]>::uninit();
    let mut tuple: HeapTuple;
    let private_context: MemoryContext;
    let mut old: MemoryContext;
    let mut relids: *mut List = NIL;
    let num_keys: c_int;
    let mut concurrent_warning: bool = false;
    let mut tablespace_warning: bool = false;
    let objectName: *const c_char = (*stmt).name;
    let objectKind: ReindexObjectType = (*stmt).kind;

    Assert!(
        objectKind == REINDEX_OBJECT_SCHEMA
            || objectKind == REINDEX_OBJECT_SYSTEM
            || objectKind == REINDEX_OBJECT_DATABASE
    );

    /*
     * This matches the options enforced by the grammar, where the object name
     * is optional for DATABASE and SYSTEM.
     */
    Assert!(!objectName.is_null() || objectKind != REINDEX_OBJECT_SCHEMA);

    if objectKind == REINDEX_OBJECT_SYSTEM
        && ((*params).options & REINDEXOPT_CONCURRENTLY as uint32) != 0
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("cannot reindex system catalogs concurrently")
        );
    }

    /*
     * Get OID of object to reindex, being the database currently being used
     * by session for a database or for system catalogs, or the schema defined
     * by caller. At the same time do permission checks that need different
     * processing depending on the object type.
     */
    if objectKind == REINDEX_OBJECT_SCHEMA {
        objectOid = get_namespace_oid(objectName, false);

        if !object_ownercheck(NamespaceRelationId as Oid, objectOid, GetUserId())
            && !has_privs_of_role(GetUserId(), ROLE_PG_MAINTAIN as Oid)
        {
            aclcheck_error(ACLCHECK_NOT_OWNER, OBJECT_SCHEMA, objectName);
        }
    } else {
        objectOid = MyDatabaseId;

        if !objectName.is_null() && strcmp(objectName, get_database_name(objectOid)) != 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!("can only reindex the currently open database")
            );
        }
        if !object_ownercheck(DatabaseRelationId as Oid, objectOid, GetUserId())
            && !has_privs_of_role(GetUserId(), ROLE_PG_MAINTAIN as Oid)
        {
            aclcheck_error(
                ACLCHECK_NOT_OWNER,
                OBJECT_DATABASE,
                get_database_name(objectOid),
            );
        }
    }

    /*
     * Create a memory context that will survive forced transaction commits we
     * do below.  Since it is a child of PortalContext, it will go away
     * eventually even if we suffer an error; there's no need for special
     * abort cleanup logic.
     */
    private_context = AllocSetContextCreate(
        PortalContext,
        c"ReindexMultipleTables",
        /* ALLOCSET_SMALL_SIZES */
        ALLOCSET_SMALL_MINSIZE as Size,
        ALLOCSET_SMALL_INITSIZE as Size,
        ALLOCSET_SMALL_MAXSIZE as Size,
    );

    /*
     * Define the search keys to find the objects to reindex. For a schema, we
     * select target relations using relnamespace, something not necessary for
     * a database-wide operation.
     */
    if objectKind == REINDEX_OBJECT_SCHEMA {
        num_keys = 1;
        ScanKeyInit(
            scan_keys.as_mut_ptr().cast::<ScanKeyData>().offset(0),
            Anum_pg_class_relnamespace as AttrNumber,
            BTEqualStrategyNumber as StrategyNumber,
            F_OIDEQ as RegProcedure,
            ObjectIdGetDatum(objectOid),
        );
    } else {
        num_keys = 0;
    }

    /*
     * Scan pg_class to build a list of the relations we need to reindex.
     *
     * We only consider plain relations and materialized views here (toast
     * rels will be processed indirectly by reindex_relation).
     */
    relationRelation = table_open(RelationRelationId as Oid, AccessShareLock as LOCKMODE);
    scan = table_beginscan_catalog(
        relationRelation,
        num_keys,
        scan_keys.as_mut_ptr().cast::<ScanKeyData>(),
    );
    loop {
        tuple = heap_getnext(scan, ForwardScanDirection);
        if tuple.is_null() {
            break;
        }
        let classtuple: Form_pg_class = GETSTRUCT(tuple) as Form_pg_class;
        let relid: Oid = (*classtuple).oid;

        /*
         * Only regular tables and matviews can have indexes, so ignore any
         * other kind of relation.
         *
         * Partitioned tables/indexes are skipped but matching leaf partitions
         * are processed.
         */
        if (*classtuple).relkind != RELKIND_RELATION as c_char
            && (*classtuple).relkind != RELKIND_MATVIEW as c_char
        {
            continue;
        }

        /* Skip temp tables of other backends; we can't reindex them at all */
        if (*classtuple).relpersistence == RELPERSISTENCE_TEMP as c_char
            && !isTempNamespace((*classtuple).relnamespace)
        {
            continue;
        }

        /*
         * Check user/system classification.  SYSTEM processes all the
         * catalogs, and DATABASE processes everything that's not a catalog.
         */
        if objectKind == REINDEX_OBJECT_SYSTEM && !IsCatalogRelationOid(relid) {
            continue;
        } else if objectKind == REINDEX_OBJECT_DATABASE && IsCatalogRelationOid(relid) {
            continue;
        }

        /*
         * We already checked privileges on the database or schema, but we
         * further restrict reindexing shared catalogs to roles with the
         * MAINTAIN privilege on the relation.
         */
        if (*classtuple).relisshared
            && pg_class_aclcheck(relid, GetUserId(), ACL_MAINTAIN as AclMode) != ACLCHECK_OK
        {
            continue;
        }

        /*
         * Skip system tables, since index_create() would reject indexing them
         * concurrently (and it would likely fail if we tried).
         */
        if ((*params).options & REINDEXOPT_CONCURRENTLY as uint32) != 0
            && IsCatalogRelationOid(relid)
        {
            if !concurrent_warning {
                ereport!(
                    WARNING,
                    errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                    errmsg!("cannot reindex system catalogs concurrently, skipping all")
                );
            }
            concurrent_warning = true;
            continue;
        }

        /*
         * If a new tablespace is set, check if this relation has to be
         * skipped.
         */
        if OidIsValid((*params).tablespaceOid) {
            let mut skip_rel: bool = false;

            /*
             * Mapped relations cannot be moved to different tablespaces (in
             * particular this eliminates all shared catalogs.).
             */
            if RELKIND_HAS_STORAGE((*classtuple).relkind)
                && !RelFileNumberIsValid((*classtuple).relfilenode)
            {
                skip_rel = true;
            }

            /*
             * A system relation is always skipped, even with
             * allow_system_table_mods enabled.
             */
            if IsSystemClass(relid, classtuple) {
                skip_rel = true;
            }

            if skip_rel {
                if !tablespace_warning {
                    ereport!(
                        WARNING,
                        errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
                        errmsg!("cannot move system relations, skipping all")
                    );
                }
                tablespace_warning = true;
                continue;
            }
        }

        /* Save the list of relation OIDs in private context */
        old = MemoryContextSwitchTo(private_context);

        /*
         * We always want to reindex pg_class first if it's selected to be
         * reindexed.  This ensures that if there is any corruption in
         * pg_class' indexes, they will be fixed before we process any other
         * tables.  This is critical because reindexing itself will try to
         * update pg_class.
         */
        if relid == RelationRelationId as Oid {
            relids = lcons_oid(relid, relids);
        } else {
            relids = lappend_oid(relids, relid);
        }

        MemoryContextSwitchTo(old);
    }
    table_endscan(scan);
    table_close(relationRelation, AccessShareLock as LOCKMODE);

    /*
     * Process each relation listed in a separate transaction.  Note that this
     * commits and then starts a new transaction immediately.
     */
    ReindexMultipleInternal(stmt, relids, params);

    MemoryContextDelete(private_context);
}

/*
 * Error callback specific to ReindexPartitions().
 */
unsafe extern "C" fn reindex_error_callback(arg: *mut c_void) {
    let errinfo: *mut ReindexErrorInfo = arg as *mut ReindexErrorInfo;

    Assert!(RELKIND_HAS_PARTITIONS((*errinfo).relkind));

    if (*errinfo).relkind == RELKIND_PARTITIONED_TABLE as c_char {
        errcontext!(
            "while reindexing partitioned table \"%s.%s\"",
            (*errinfo).relnamespace,
            (*errinfo).relname
        );
    } else if (*errinfo).relkind == RELKIND_PARTITIONED_INDEX as c_char {
        errcontext!(
            "while reindexing partitioned index \"%s.%s\"",
            (*errinfo).relnamespace,
            (*errinfo).relname
        );
    }
}

/*
 * ReindexPartitions
 *
 * Reindex a set of partitions, per the partitioned index or table given
 * by the caller.
 */
unsafe fn ReindexPartitions(
    stmt: *const ReindexStmt,
    relid: Oid,
    params: *const ReindexParams,
    isTopLevel: bool,
) {
    let mut partitions: *mut List = NIL;
    let relkind: c_char = get_rel_relkind(relid);
    let relname: *mut c_char = get_rel_name(relid);
    let relnamespace: *mut c_char = get_namespace_name(get_rel_namespace(relid));
    let reindex_context: MemoryContext;
    let inhoids: *mut List;
    let mut lc: *mut ListCell;
    let mut errcallback: ErrorContextCallback = zeroed(); /* uninitialized in the C */
    let mut errinfo: ReindexErrorInfo = zeroed(); /* uninitialized in the C */

    Assert!(RELKIND_HAS_PARTITIONS(relkind));

    /*
     * Check if this runs in a transaction block, with an error callback to
     * provide more context under which a problem happens.
     */
    errinfo.relname = pstrdup(relname);
    errinfo.relnamespace = pstrdup(relnamespace);
    errinfo.relkind = relkind;
    errcallback.callback = Some(reindex_error_callback);
    errcallback.arg = (&raw mut errinfo).cast::<c_void>();
    errcallback.previous = error_context_stack;
    error_context_stack = &raw mut errcallback;

    PreventInTransactionBlock(
        isTopLevel,
        if relkind == RELKIND_PARTITIONED_TABLE as c_char {
            c"REINDEX TABLE".as_ptr()
        } else {
            c"REINDEX INDEX".as_ptr()
        },
    );

    /* Pop the error context stack */
    error_context_stack = errcallback.previous;

    /*
     * Create special memory context for cross-transaction storage.
     *
     * Since it is a child of PortalContext, it will go away eventually even
     * if we suffer an error so there is no need for special abort cleanup
     * logic.
     */
    reindex_context = AllocSetContextCreate(
        PortalContext,
        c"Reindex",
        /* ALLOCSET_DEFAULT_SIZES */
        ALLOCSET_DEFAULT_MINSIZE as Size,
        ALLOCSET_DEFAULT_INITSIZE as Size,
        ALLOCSET_DEFAULT_MAXSIZE as Size,
    );

    /* ShareLock is enough to prevent schema modifications */
    inhoids = find_all_inheritors(relid, ShareLock as LOCKMODE, null_mut());

    /*
     * The list of relations to reindex are the physical partitions of the
     * tree so discard any partitioned table or index.
     */
    foreach!(lc, inhoids, {
        let partoid: Oid = lfirst_oid(lc);
        let partkind: c_char = get_rel_relkind(partoid);
        let old_context: MemoryContext;

        /*
         * This discards partitioned tables, partitioned indexes and foreign
         * tables.
         */
        if !RELKIND_HAS_STORAGE(partkind) {
            continue;
        }

        Assert!(partkind == RELKIND_INDEX as c_char || partkind == RELKIND_RELATION as c_char);

        /* Save partition OID */
        old_context = MemoryContextSwitchTo(reindex_context);
        partitions = lappend_oid(partitions, partoid);
        MemoryContextSwitchTo(old_context);
    });

    /*
     * Process each partition listed in a separate transaction.  Note that
     * this commits and then starts a new transaction immediately.
     */
    ReindexMultipleInternal(stmt, partitions, params);

    /*
     * Clean up working storage --- note we must do this after
     * StartTransactionCommand, else we might be trying to delete the active
     * context!
     */
    MemoryContextDelete(reindex_context);
}

/*
 * ReindexMultipleInternal
 *
 * Reindex a list of relations, each one being processed in its own
 * transaction.  This commits the existing transaction immediately,
 * and starts a new transaction when finished.
 */
unsafe fn ReindexMultipleInternal(
    stmt: *const ReindexStmt,
    relids: *const List,
    params: *const ReindexParams,
) {
    pg_func!(ReindexMultipleInternal);
    let mut l: *mut ListCell;

    PopActiveSnapshot();
    CommitTransactionCommand();

    foreach!(l, relids, {
        let relid: Oid = lfirst_oid(l);
        let relkind: c_char;
        let relpersistence: c_char;

        StartTransactionCommand();

        /* functions in indexes may want a snapshot set */
        PushActiveSnapshot(GetTransactionSnapshot());

        /* check if the relation still exists */
        if !SearchSysCacheExists1(RELOID, ObjectIdGetDatum(relid)) {
            PopActiveSnapshot();
            CommitTransactionCommand();
            continue;
        }

        /*
         * Check permissions except when moving to database's default if a new
         * tablespace is chosen.  Note that this check also happens in
         * ExecReindex(), but we do an extra check here as this runs across
         * multiple transactions.
         */
        if OidIsValid((*params).tablespaceOid) && (*params).tablespaceOid != MyDatabaseTableSpace {
            let aclresult: AclResult;

            aclresult = object_aclcheck(
                TableSpaceRelationId as Oid,
                (*params).tablespaceOid,
                GetUserId(),
                ACL_CREATE as AclMode,
            );
            if aclresult != ACLCHECK_OK {
                aclcheck_error(
                    aclresult,
                    OBJECT_TABLESPACE,
                    get_tablespace_name((*params).tablespaceOid),
                );
            }
        }

        relkind = get_rel_relkind(relid);
        relpersistence = get_rel_persistence(relid);

        /*
         * Partitioned tables and indexes can never be processed directly, and
         * a list of their leaves should be built first.
         */
        Assert!(!RELKIND_HAS_PARTITIONS(relkind));

        if ((*params).options & REINDEXOPT_CONCURRENTLY as uint32) != 0
            && relpersistence != RELPERSISTENCE_TEMP as c_char
        {
            let mut newparams: ReindexParams = *params;

            newparams.options |= REINDEXOPT_MISSING_OK as uint32;
            let _ = ReindexRelationConcurrently(stmt, relid, &raw const newparams);
            if ActiveSnapshotSet() {
                PopActiveSnapshot();
            }
            /* ReindexRelationConcurrently() does the verbose output */
        } else if relkind == RELKIND_INDEX as c_char {
            let mut newparams: ReindexParams = *params;

            newparams.options |= (REINDEXOPT_REPORT_PROGRESS | REINDEXOPT_MISSING_OK) as uint32;
            reindex_index(stmt, relid, false, relpersistence, &raw const newparams);
            PopActiveSnapshot();
            /* reindex_index() does the verbose output */
        } else {
            let result: bool;
            let mut newparams: ReindexParams = *params;

            newparams.options |= (REINDEXOPT_REPORT_PROGRESS | REINDEXOPT_MISSING_OK) as uint32;
            result = reindex_relation(
                stmt,
                relid,
                REINDEX_REL_PROCESS_TOAST | REINDEX_REL_CHECK_CONSTRAINTS,
                &raw const newparams,
            );

            if result && ((*params).options & REINDEXOPT_VERBOSE as uint32) != 0 {
                ereport!(
                    INFO,
                    errmsg!(
                        "table \"%s.%s\" was reindexed",
                        get_namespace_name(get_rel_namespace(relid)),
                        get_rel_name(relid)
                    )
                );
            }

            PopActiveSnapshot();
        }

        CommitTransactionCommand();
    });

    StartTransactionCommand();
}

/*
 * ReindexPinRelations
 *
 * Pin the relations listed in "relationLocks".  Session locks do not conflict
 * with their own holder, hence this protects the relations reindexed from
 * concurrent activity happening within the REINDEX itself.
 */
unsafe fn ReindexPinRelations(relationLocks: *const List) -> *mut List {
    let mut relations: *mut List = NIL;
    let mut lc: *mut ListCell;

    foreach!(lc, relationLocks, {
        let lockrelid: *mut LockRelId = *lfirst(lc) as *mut LockRelId;

        /* session lock already held on this relation, NoLock is fine */
        relations = lappend(
            relations,
            relation_open((*lockrelid).relId, NoLock as LOCKMODE).cast(),
        );
    });

    relations
}

/*
 * ReindexUnpinRelations
 *
 * Close the relations opened by ReindexPinRelations().
 */
unsafe fn ReindexUnpinRelations(relations: *mut List) {
    let mut lc: *mut ListCell;

    foreach!(lc, relations, {
        relation_close(*lfirst(lc) as Relation, NoLock as LOCKMODE);
    });

    list_free(relations);
}

/*
 * ReindexRelationConcurrently - process REINDEX CONCURRENTLY for given
 * relation OID
 *
 * 'relationOid' can either belong to an index, a table or a materialized
 * view.  For tables and materialized views, all its indexes will be rebuilt,
 * excluding invalid indexes and any indexes used in exclusion constraints,
 * but including its associated toast table indexes.  For indexes, the index
 * itself will be rebuilt.
 *
 * The locks taken on parent tables and involved indexes are kept until the
 * transaction is committed, at which point a session lock is taken on each
 * relation.  Both of these protect against concurrent schema changes.
 *
 * Returns true if any indexes have been rebuilt (including toast table's
 * indexes, when relevant), otherwise returns false.
 *
 * NOTE: This cannot be used on temporary relations.  A concurrent build would
 * cause issues with ON COMMIT actions triggered by the transactions of the
 * concurrent build.  Temporary relations are not subject to concurrent
 * concerns, so there's no need for the more complicated concurrent build,
 * anyway, and a non-concurrent reindex is more efficient.
 */
unsafe fn ReindexRelationConcurrently(
    stmt: *const ReindexStmt,
    relationOid: Oid,
    params: *const ReindexParams,
) -> bool {
    pg_func!(ReindexRelationConcurrently);
    /* typedef struct ReindexIndexInfo: defined at file level above */
    let mut heapRelationIds: *mut List = NIL;
    let mut indexIds: *mut List = NIL;
    let mut newIndexIds: *mut List = NIL;
    let mut relationLocks: *mut List = NIL;
    let mut lockTags: *mut List = NIL;
    let mut lc: *mut ListCell;
    let mut lc2: *mut ListCell;
    let private_context: MemoryContext;
    let mut oldcontext: MemoryContext;
    let relkind: c_char;
    let mut relationName: *mut c_char = null_mut();
    let mut relationNamespace: *mut c_char = null_mut();
    let mut ru0 = MaybeUninit::<PGRUsage>::uninit();
    let progress_index: [c_int; 4] = [
        PROGRESS_CREATEIDX_COMMAND as c_int,
        PROGRESS_CREATEIDX_PHASE as c_int,
        PROGRESS_CREATEIDX_INDEX_OID as c_int,
        PROGRESS_CREATEIDX_ACCESS_METHOD_OID as c_int,
    ];
    /* uninitialized in the C */
    let mut progress_vals: [int64; 4] = [0; 4];

    /*
     * Create a memory context that will survive forced transaction commits we
     * do below.  Since it is a child of PortalContext, it will go away
     * eventually even if we suffer an error; there's no need for special
     * abort cleanup logic.
     */
    private_context = AllocSetContextCreate(
        PortalContext,
        c"ReindexConcurrent",
        /* ALLOCSET_SMALL_SIZES */
        ALLOCSET_SMALL_MINSIZE as Size,
        ALLOCSET_SMALL_INITSIZE as Size,
        ALLOCSET_SMALL_MAXSIZE as Size,
    );

    if ((*params).options & REINDEXOPT_VERBOSE as uint32) != 0 {
        /* Save data needed by REINDEX VERBOSE in private context */
        oldcontext = MemoryContextSwitchTo(private_context);

        relationName = get_rel_name(relationOid);
        relationNamespace = get_namespace_name(get_rel_namespace(relationOid));

        pg_rusage_init(ru0.as_mut_ptr());

        MemoryContextSwitchTo(oldcontext);
    }

    relkind = get_rel_relkind(relationOid);

    /*
     * Extract the list of indexes that are going to be rebuilt based on the
     * relation Oid given by caller.
     */
    'switch: {
        match relkind as u8 {
            RELKIND_RELATION | RELKIND_MATVIEW | RELKIND_TOASTVALUE => {
                /*
                 * In the case of a relation, find all its indexes including
                 * toast indexes.
                 */
                let heapRelation: Relation;

                /* Save the list of relation OIDs in private context */
                oldcontext = MemoryContextSwitchTo(private_context);

                /* Track this relation for session locks */
                heapRelationIds = lappend_oid(heapRelationIds, relationOid);

                MemoryContextSwitchTo(oldcontext);

                if IsCatalogRelationOid(relationOid) {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                        errmsg!("cannot reindex system catalogs concurrently")
                    );
                }

                /* Open relation to get its indexes */
                if ((*params).options & REINDEXOPT_MISSING_OK as uint32) != 0 {
                    heapRelation =
                        try_table_open(relationOid, ShareUpdateExclusiveLock as LOCKMODE);
                    /* leave if relation does not exist */
                    if heapRelation.is_null() {
                        break 'switch;
                    }
                } else {
                    heapRelation = table_open(relationOid, ShareUpdateExclusiveLock as LOCKMODE);
                }

                if OidIsValid((*params).tablespaceOid) && IsSystemRelation(heapRelation) {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                        errmsg!(
                            "cannot move system relation \"%s\"",
                            RelationGetRelationName(heapRelation)
                        )
                    );
                }

                /* Add all the valid indexes of relation to list */
                foreach!(lc, RelationGetIndexList(heapRelation), {
                    let cellOid: Oid = lfirst_oid(lc);
                    let indexRelation: Relation =
                        index_open(cellOid, ShareUpdateExclusiveLock as LOCKMODE);

                    if !(*(*indexRelation).rd_index).indisvalid {
                        ereport!(
                            WARNING,
                            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                            errmsg!(
                                "skipping reindex of invalid index \"%s.%s\"",
                                get_namespace_name(get_rel_namespace(cellOid)),
                                get_rel_name(cellOid)
                            ),
                            errhint!("Use DROP INDEX or REINDEX INDEX.")
                        );
                    } else if (*(*indexRelation).rd_index).indisexclusion {
                        ereport!(
                            WARNING,
                            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                            errmsg!(
                                "cannot reindex exclusion constraint index \"%s.%s\" concurrently, skipping",
                                get_namespace_name(get_rel_namespace(cellOid)),
                                get_rel_name(cellOid)
                            )
                        );
                    } else {
                        let idx: *mut ReindexIndexInfo;

                        /* Save the list of relation OIDs in private context */
                        oldcontext = MemoryContextSwitchTo(private_context);

                        idx = palloc_object::<ReindexIndexInfo>();
                        (*idx).indexId = cellOid;
                        /* other fields set later */

                        indexIds = lappend(indexIds, idx.cast());

                        MemoryContextSwitchTo(oldcontext);
                    }

                    index_close(indexRelation, NoLock as LOCKMODE);
                });

                /* Also add the toast indexes */
                if OidIsValid((*(*heapRelation).rd_rel).reltoastrelid) {
                    let toastOid: Oid = (*(*heapRelation).rd_rel).reltoastrelid;
                    let toastRelation: Relation =
                        table_open(toastOid, ShareUpdateExclusiveLock as LOCKMODE);

                    /* Save the list of relation OIDs in private context */
                    oldcontext = MemoryContextSwitchTo(private_context);

                    /* Track this relation for session locks */
                    heapRelationIds = lappend_oid(heapRelationIds, toastOid);

                    MemoryContextSwitchTo(oldcontext);

                    foreach!(lc2, RelationGetIndexList(toastRelation), {
                        let cellOid: Oid = lfirst_oid(lc2);
                        let indexRelation: Relation =
                            index_open(cellOid, ShareUpdateExclusiveLock as LOCKMODE);

                        if !(*(*indexRelation).rd_index).indisvalid {
                            ereport!(
                                WARNING,
                                errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                                errmsg!(
                                    "skipping reindex of invalid index \"%s.%s\"",
                                    get_namespace_name(get_rel_namespace(cellOid)),
                                    get_rel_name(cellOid)
                                ),
                                errhint!("Use DROP INDEX or REINDEX INDEX.")
                            );
                        } else {
                            let idx: *mut ReindexIndexInfo;

                            /*
                             * Save the list of relation OIDs in private
                             * context
                             */
                            oldcontext = MemoryContextSwitchTo(private_context);

                            idx = palloc_object::<ReindexIndexInfo>();
                            (*idx).indexId = cellOid;
                            indexIds = lappend(indexIds, idx.cast());
                            /* other fields set later */

                            MemoryContextSwitchTo(oldcontext);
                        }

                        index_close(indexRelation, NoLock as LOCKMODE);
                    });

                    table_close(toastRelation, NoLock as LOCKMODE);
                }

                table_close(heapRelation, NoLock as LOCKMODE);
            }
            RELKIND_INDEX => {
                let heapId: Oid = IndexGetRelation(
                    relationOid,
                    ((*params).options & REINDEXOPT_MISSING_OK as uint32) != 0,
                );
                let heapRelation: Relation;
                let idx: *mut ReindexIndexInfo;

                /* if relation is missing, leave */
                if !OidIsValid(heapId) {
                    break 'switch;
                }

                if IsCatalogRelationOid(heapId) {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                        errmsg!("cannot reindex system catalogs concurrently")
                    );
                }

                /*
                 * Don't allow reindex for an invalid index on TOAST table, as
                 * if rebuilt it would not be possible to drop it.  Match
                 * error message in reindex_index().
                 */
                if IsToastNamespace(get_rel_namespace(relationOid))
                    && !get_index_isvalid(relationOid)
                {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                        errmsg!("cannot reindex invalid index on TOAST table")
                    );
                }

                /*
                 * Check if parent relation can be locked and if it exists,
                 * this needs to be done at this stage as the list of indexes
                 * to rebuild is not complete yet, and REINDEXOPT_MISSING_OK
                 * should not be used once all the session locks are taken.
                 */
                if ((*params).options & REINDEXOPT_MISSING_OK as uint32) != 0 {
                    heapRelation = try_table_open(heapId, ShareUpdateExclusiveLock as LOCKMODE);
                    /* leave if relation does not exist */
                    if heapRelation.is_null() {
                        break 'switch;
                    }
                } else {
                    heapRelation = table_open(heapId, ShareUpdateExclusiveLock as LOCKMODE);
                }

                if OidIsValid((*params).tablespaceOid) && IsSystemRelation(heapRelation) {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                        errmsg!(
                            "cannot move system relation \"%s\"",
                            get_rel_name(relationOid)
                        )
                    );
                }

                table_close(heapRelation, NoLock as LOCKMODE);

                /* Save the list of relation OIDs in private context */
                oldcontext = MemoryContextSwitchTo(private_context);

                /* Track the heap relation of this index for session locks */
                heapRelationIds = list_make1_oid(heapId);

                /*
                 * Save the list of relation OIDs in private context.  Note
                 * that invalid indexes are allowed here.
                 */
                idx = palloc_object::<ReindexIndexInfo>();
                (*idx).indexId = relationOid;
                indexIds = lappend(indexIds, idx.cast());
                /* other fields set later */

                MemoryContextSwitchTo(oldcontext);
            }

            /* RELKIND_PARTITIONED_TABLE, RELKIND_PARTITIONED_INDEX and default */
            _ => {
                /* Return error if type of relation is not supported */
                ereport!(
                    ERROR,
                    errcode(ERRCODE_WRONG_OBJECT_TYPE),
                    errmsg!("cannot reindex this type of relation concurrently")
                );
            }
        }
    }

    /*
     * Definitely no indexes, so leave.  Any checks based on
     * REINDEXOPT_MISSING_OK should be done only while the list of indexes to
     * work on is built as the session locks taken before this transaction
     * commits will make sure that they cannot be dropped by a concurrent
     * session until this operation completes.
     */
    if indexIds.is_null() {
        return false;
    }

    /* It's not a shared catalog, so refuse to move it to shared tablespace */
    if (*params).tablespaceOid == GLOBALTABLESPACE_OID as Oid {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!(
                "cannot move non-shared relation to tablespace \"%s\"",
                get_tablespace_name((*params).tablespaceOid)
            )
        );
    }

    Assert!(!heapRelationIds.is_null());

    /*-----
     * Now we have all the indexes we want to process in indexIds.
     *
     * The phases now are:
     *
     * 1. create new indexes in the catalog
     * 2. build new indexes
     * 3. let new indexes catch up with tuples inserted in the meantime
     * 4. swap index names
     * 5. mark old indexes as dead
     * 6. drop old indexes
     *
     * We process each phase for all indexes before moving to the next phase,
     * for efficiency.
     */

    /*
     * Phase 1 of REINDEX CONCURRENTLY
     *
     * Create a new index with the same properties as the old one, but it is
     * only registered in catalogs and will be built later.  Then get session
     * locks on all involved tables.  See analogous code in DefineIndex() for
     * more detailed comments.
     */

    foreach!(lc, indexIds, {
        let concurrentName: *mut c_char;
        let idx: *mut ReindexIndexInfo = *lfirst(lc) as *mut ReindexIndexInfo;
        let newidx: *mut ReindexIndexInfo;
        let newIndexId: Oid;
        let indexRel: Relation;
        let heapRel: Relation;
        let mut save_userid: Oid = 0;
        let mut save_sec_context: c_int = 0;
        let save_nestlevel: c_int;
        let newIndexRel: Relation;
        let mut lockrelid: *mut LockRelId;
        let tablespaceid: Oid;

        indexRel = index_open((*idx).indexId, ShareUpdateExclusiveLock as LOCKMODE);
        heapRel = table_open(
            (*(*indexRel).rd_index).indrelid,
            ShareUpdateExclusiveLock as LOCKMODE,
        );

        /*
         * Switch to the table owner's userid, so that any index functions are
         * run as that user.  Also lock down security-restricted operations
         * and arrange to make GUC variable changes local to this command.
         */
        GetUserIdAndSecContext(&raw mut save_userid, &raw mut save_sec_context);
        SetUserIdAndSecContext(
            (*(*heapRel).rd_rel).relowner,
            save_sec_context | SECURITY_RESTRICTED_OPERATION,
        );
        save_nestlevel = NewGUCNestLevel();
        RestrictSearchPath();

        /* determine safety of this index for set_indexsafe_procflags */
        (*idx).safe = RelationGetIndexExpressions(indexRel).is_null()
            && RelationGetIndexPredicate(indexRel).is_null();

        /* #ifdef USE_INJECTION_POINTS */
        #[cfg(USE_INJECTION_POINTS)]
        {
            if (*idx).safe {
                INJECTION_POINT(c"reindex-conc-index-safe".as_ptr(), null_mut());
            } else {
                INJECTION_POINT(c"reindex-conc-index-not-safe".as_ptr(), null_mut());
            }
        }
        /* #endif */

        (*idx).tableId = RelationGetRelid(heapRel);
        (*idx).amId = (*(*indexRel).rd_rel).relam;

        /* This function shouldn't be called for temporary relations. */
        if (*(*indexRel).rd_rel).relpersistence == RELPERSISTENCE_TEMP as c_char {
            elog!(ERROR, "cannot reindex a temporary table concurrently");
        }

        pgstat_progress_start_command(PROGRESS_COMMAND_CREATE_INDEX, (*idx).tableId);

        progress_vals[0] = PROGRESS_CREATEIDX_COMMAND_REINDEX_CONCURRENTLY as int64;
        progress_vals[1] = 0; /* initializing */
        progress_vals[2] = (*idx).indexId as int64;
        progress_vals[3] = (*idx).amId as int64;
        pgstat_progress_update_multi_param(4, progress_index.as_ptr(), progress_vals.as_ptr());

        /* Choose a temporary relation name for the new index */
        concurrentName = ChooseRelationName(
            get_rel_name((*idx).indexId),
            null_mut(),
            c"ccnew".as_ptr(),
            get_rel_namespace((*(*indexRel).rd_index).indrelid),
            false,
        );

        /* Choose the new tablespace, indexes of toast tables are not moved */
        if OidIsValid((*params).tablespaceOid)
            && (*(*heapRel).rd_rel).relkind != RELKIND_TOASTVALUE as c_char
        {
            tablespaceid = (*params).tablespaceOid;
        } else {
            tablespaceid = (*(*indexRel).rd_rel).reltablespace;
        }

        /* Create new index definition based on given index */
        newIndexId = index_create_copy(
            heapRel,
            (INDEX_CREATE_CONCURRENT | INDEX_CREATE_SKIP_BUILD | INDEX_CREATE_SUPPRESS_PROGRESS)
                as uint16,
            (*idx).indexId,
            tablespaceid,
            concurrentName,
        );

        /*
         * Now open the relation of the new index, a session-level lock is
         * also needed on it.
         */
        newIndexRel = index_open(newIndexId, ShareUpdateExclusiveLock as LOCKMODE);

        /*
         * Save the list of OIDs and locks in private context
         */
        oldcontext = MemoryContextSwitchTo(private_context);

        newidx = palloc_object::<ReindexIndexInfo>();
        (*newidx).indexId = newIndexId;
        (*newidx).safe = (*idx).safe;
        (*newidx).tableId = (*idx).tableId;
        (*newidx).amId = (*idx).amId;

        newIndexIds = lappend(newIndexIds, newidx.cast());

        /*
         * Save lockrelid to protect each relation from drop then close
         * relations. The lockrelid on parent relation is not taken here to
         * avoid multiple locks taken on the same relation, instead we rely on
         * parentRelationIds built earlier.
         */
        lockrelid = palloc_object::<LockRelId>();
        *lockrelid = (*indexRel).rd_lockInfo.lockRelId;
        relationLocks = lappend(relationLocks, lockrelid.cast());
        lockrelid = palloc_object::<LockRelId>();
        *lockrelid = (*newIndexRel).rd_lockInfo.lockRelId;
        relationLocks = lappend(relationLocks, lockrelid.cast());

        MemoryContextSwitchTo(oldcontext);

        index_close(indexRel, NoLock as LOCKMODE);
        index_close(newIndexRel, NoLock as LOCKMODE);

        /* Roll back any GUC changes executed by index functions */
        AtEOXact_GUC(false, save_nestlevel);

        /* Restore userid and security context */
        SetUserIdAndSecContext(save_userid, save_sec_context);

        table_close(heapRel, NoLock as LOCKMODE);

        /*
         * If a statement is available, telling that this comes from a REINDEX
         * command, collect the new index for event triggers.
         */
        if !stmt.is_null() {
            let mut address: ObjectAddress = zeroed(); /* uninitialized in the C */

            ObjectAddressSet(&raw mut address, RelationRelationId as Oid, newIndexId);
            EventTriggerCollectSimpleCommand(address, InvalidObjectAddress, stmt as *const Node);
        }
    });

    /*
     * Save the heap lock for following visibility checks with other backends
     * might conflict with this session.
     */
    foreach!(lc, heapRelationIds, {
        let heapRelation: Relation =
            table_open(lfirst_oid(lc), ShareUpdateExclusiveLock as LOCKMODE);
        let lockrelid: *mut LockRelId;
        let heaplocktag: *mut LOCKTAG;

        /* Save the list of locks in private context */
        oldcontext = MemoryContextSwitchTo(private_context);

        /* Add lockrelid of heap relation to the list of locked relations */
        lockrelid = palloc_object::<LockRelId>();
        *lockrelid = (*heapRelation).rd_lockInfo.lockRelId;
        relationLocks = lappend(relationLocks, lockrelid.cast());

        heaplocktag = palloc_object::<LOCKTAG>();

        /* Save the LOCKTAG for this parent relation for the wait phase */
        SET_LOCKTAG_RELATION(heaplocktag, (*lockrelid).dbId, (*lockrelid).relId);
        lockTags = lappend(lockTags, heaplocktag.cast());

        MemoryContextSwitchTo(oldcontext);

        /* Close heap relation */
        table_close(heapRelation, NoLock as LOCKMODE);
    });

    /* Get a session-level lock on each table. */
    foreach!(lc, relationLocks, {
        let lockrelid: *mut LockRelId = *lfirst(lc) as *mut LockRelId;

        LockRelationIdForSession(lockrelid, ShareUpdateExclusiveLock as LOCKMODE);
    });

    PopActiveSnapshot();
    CommitTransactionCommand();
    StartTransactionCommand();

    /*
     * Because we don't take a snapshot in this transaction, there's no need
     * to set the PROC_IN_SAFE_IC flag here.
     */

    /*
     * Phase 2 of REINDEX CONCURRENTLY
     *
     * Build the new indexes in a separate transaction for each index to avoid
     * having open transactions for an unnecessary long time.  But before
     * doing that, wait until no running transactions could have the table of
     * the index open with the old list of indexes.  See "phase 2" in
     * DefineIndex() for more details.
     */

    pgstat_progress_update_param(
        PROGRESS_CREATEIDX_PHASE as c_int,
        PROGRESS_CREATEIDX_PHASE_WAIT_1 as int64,
    );
    WaitForLockersMultiple(lockTags, ShareLock as LOCKMODE, true);
    CommitTransactionCommand();

    foreach!(lc, newIndexIds, {
        let newidx: *mut ReindexIndexInfo = *lfirst(lc) as *mut ReindexIndexInfo;
        let pinnedRels: *mut List;

        /* Start new transaction for this index's concurrent build */
        StartTransactionCommand();

        /*
         * Check for user-requested abort.  This is inside a transaction so as
         * xact.c does not issue a useless WARNING, and ensures that
         * session-level locks are cleaned up on abort.
         */
        CHECK_FOR_INTERRUPTS();

        /* Tell concurrent indexing to ignore us, if index qualifies */
        if (*newidx).safe {
            set_indexsafe_procflags();
        }

        /* Set ActiveSnapshot since functions in the indexes may need it */
        PushActiveSnapshot(GetTransactionSnapshot());

        /*
         * Update progress for the index to build, with the correct parent
         * table involved.
         */
        pgstat_progress_start_command(PROGRESS_COMMAND_CREATE_INDEX, (*newidx).tableId);
        progress_vals[0] = PROGRESS_CREATEIDX_COMMAND_REINDEX_CONCURRENTLY as int64;
        progress_vals[1] = PROGRESS_CREATEIDX_PHASE_BUILD as int64;
        progress_vals[2] = (*newidx).indexId as int64;
        progress_vals[3] = (*newidx).amId as int64;
        pgstat_progress_update_multi_param(4, progress_index.as_ptr(), progress_vals.as_ptr());

        /*
         * Index expressions and predicates are evaluated below, so pin the
         * relations.
         */
        pinnedRels = ReindexPinRelations(relationLocks);

        /* Perform concurrent build of new index */
        index_concurrently_build((*newidx).tableId, (*newidx).indexId);

        ReindexUnpinRelations(pinnedRels);

        PopActiveSnapshot();
        CommitTransactionCommand();
    });

    INJECTION_POINT(c"reindex-conc-index-built".as_ptr(), null_mut());

    StartTransactionCommand();

    /*
     * Because we don't take a snapshot or Xid in this transaction, there's no
     * need to set the PROC_IN_SAFE_IC flag here.
     */

    /*
     * Phase 3 of REINDEX CONCURRENTLY
     *
     * During this phase the old indexes catch up with any new tuples that
     * were created during the previous phase.  See "phase 3" in DefineIndex()
     * for more details.
     */

    pgstat_progress_update_param(
        PROGRESS_CREATEIDX_PHASE as c_int,
        PROGRESS_CREATEIDX_PHASE_WAIT_2 as int64,
    );
    WaitForLockersMultiple(lockTags, ShareLock as LOCKMODE, true);
    CommitTransactionCommand();

    foreach!(lc, newIndexIds, {
        let newidx: *mut ReindexIndexInfo = *lfirst(lc) as *mut ReindexIndexInfo;
        let limitXmin: TransactionId;
        let snapshot: Snapshot;
        let pinnedRels: *mut List;

        StartTransactionCommand();

        /*
         * Check for user-requested abort.  This is inside a transaction so as
         * xact.c does not issue a useless WARNING, and ensures that
         * session-level locks are cleaned up on abort.
         */
        CHECK_FOR_INTERRUPTS();

        /* Tell concurrent indexing to ignore us, if index qualifies */
        if (*newidx).safe {
            set_indexsafe_procflags();
        }

        /*
         * Take the "reference snapshot" that will be used by validate_index()
         * to filter candidate tuples.
         */
        snapshot = RegisterSnapshot(GetTransactionSnapshot());
        PushActiveSnapshot(snapshot);

        /*
         * Update progress for the index to build, with the correct parent
         * table involved.
         */
        pgstat_progress_start_command(PROGRESS_COMMAND_CREATE_INDEX, (*newidx).tableId);
        progress_vals[0] = PROGRESS_CREATEIDX_COMMAND_REINDEX_CONCURRENTLY as int64;
        progress_vals[1] = PROGRESS_CREATEIDX_PHASE_VALIDATE_IDXSCAN as int64;
        progress_vals[2] = (*newidx).indexId as int64;
        progress_vals[3] = (*newidx).amId as int64;
        pgstat_progress_update_multi_param(4, progress_index.as_ptr(), progress_vals.as_ptr());

        /*
         * Index expressions and predicates are evaluated below, so pin the
         * relations.
         */
        pinnedRels = ReindexPinRelations(relationLocks);

        validate_index((*newidx).tableId, (*newidx).indexId, snapshot);

        ReindexUnpinRelations(pinnedRels);

        /*
         * We can now do away with our active snapshot, we still need to save
         * the xmin limit to wait for older snapshots.
         */
        limitXmin = (*snapshot).xmin;

        PopActiveSnapshot();
        UnregisterSnapshot(snapshot);

        /*
         * To ensure no deadlocks, we must commit and start yet another
         * transaction, and do our wait before any snapshot has been taken in
         * it.
         */
        CommitTransactionCommand();
        StartTransactionCommand();

        /*
         * The index is now valid in the sense that it contains all currently
         * interesting tuples.  But since it might not contain tuples deleted
         * just before the reference snap was taken, we have to wait out any
         * transactions that might have older snapshots.
         *
         * Because we don't take a snapshot or Xid in this transaction,
         * there's no need to set the PROC_IN_SAFE_IC flag here.
         */
        pgstat_progress_update_param(
            PROGRESS_CREATEIDX_PHASE as c_int,
            PROGRESS_CREATEIDX_PHASE_WAIT_3 as int64,
        );
        WaitForOlderSnapshots(limitXmin, true);

        CommitTransactionCommand();
    });

    /*
     * Phase 4 of REINDEX CONCURRENTLY
     *
     * Now that the new indexes have been validated, swap each new index with
     * its corresponding old index.
     *
     * We mark the new indexes as valid and the old indexes as not valid at
     * the same time to make sure we only get constraint violations from the
     * indexes with the correct names.
     */

    INJECTION_POINT(
        c"reindex-relation-concurrently-before-swap".as_ptr(),
        null_mut(),
    );
    StartTransactionCommand();

    /*
     * Because this transaction only does catalog manipulations and doesn't do
     * any index operations, we can set the PROC_IN_SAFE_IC flag here
     * unconditionally.
     */
    set_indexsafe_procflags();

    forboth!(lc, indexIds, lc2, newIndexIds, {
        let oldidx: *mut ReindexIndexInfo = *lfirst(lc) as *mut ReindexIndexInfo;
        let newidx: *mut ReindexIndexInfo = *lfirst(lc2) as *mut ReindexIndexInfo;
        let oldName: *mut c_char;

        /*
         * Check for user-requested abort.  This is inside a transaction so as
         * xact.c does not issue a useless WARNING, and ensures that
         * session-level locks are cleaned up on abort.
         */
        CHECK_FOR_INTERRUPTS();

        /* Choose a relation name for old index */
        oldName = ChooseRelationName(
            get_rel_name((*oldidx).indexId),
            null_mut(),
            c"ccold".as_ptr(),
            get_rel_namespace((*oldidx).tableId),
            false,
        );

        /*
         * Swapping the indexes might involve TOAST table access, so ensure we
         * have a valid snapshot.
         */
        PushActiveSnapshot(GetTransactionSnapshot());

        /*
         * Swap old index with the new one.  This also marks the new one as
         * valid and the old one as not valid.
         */
        index_concurrently_swap((*newidx).indexId, (*oldidx).indexId, oldName);

        PopActiveSnapshot();

        /*
         * Invalidate the relcache for the table, so that after this commit
         * all sessions will refresh any cached plans that might reference the
         * index.
         */
        CacheInvalidateRelcacheByRelid((*oldidx).tableId);

        /*
         * CCI here so that subsequent iterations see the oldName in the
         * catalog and can choose a nonconflicting name for their oldName.
         * Otherwise, this could lead to conflicts if a table has two indexes
         * whose names are equal for the first NAMEDATALEN-minus-a-few
         * characters.
         */
        CommandCounterIncrement();
    });

    /* Commit this transaction and make index swaps visible */
    CommitTransactionCommand();
    StartTransactionCommand();

    /*
     * While we could set PROC_IN_SAFE_IC if all indexes qualified, there's no
     * real need for that, because we only acquire an Xid after the wait is
     * done, and that lasts for a very short period.
     */

    /*
     * Phase 5 of REINDEX CONCURRENTLY
     *
     * Mark the old indexes as dead.  First we must wait until no running
     * transaction could be using the index for a query.  See also
     * index_drop() for more details.
     */

    INJECTION_POINT(
        c"reindex-relation-concurrently-before-set-dead".as_ptr(),
        null_mut(),
    );
    pgstat_progress_update_param(
        PROGRESS_CREATEIDX_PHASE as c_int,
        PROGRESS_CREATEIDX_PHASE_WAIT_4 as int64,
    );
    WaitForLockersMultiple(lockTags, AccessExclusiveLock as LOCKMODE, true);

    foreach!(lc, indexIds, {
        let oldidx: *mut ReindexIndexInfo = *lfirst(lc) as *mut ReindexIndexInfo;

        /*
         * Check for user-requested abort.  This is inside a transaction so as
         * xact.c does not issue a useless WARNING, and ensures that
         * session-level locks are cleaned up on abort.
         */
        CHECK_FOR_INTERRUPTS();

        /*
         * Updating pg_index might involve TOAST table access, so ensure we
         * have a valid snapshot.
         */
        PushActiveSnapshot(GetTransactionSnapshot());

        index_concurrently_set_dead((*oldidx).tableId, (*oldidx).indexId);

        PopActiveSnapshot();
    });

    /* Commit this transaction to make the updates visible. */
    CommitTransactionCommand();
    StartTransactionCommand();

    /*
     * While we could set PROC_IN_SAFE_IC if all indexes qualified, there's no
     * real need for that, because we only acquire an Xid after the wait is
     * done, and that lasts for a very short period.
     */

    /*
     * Phase 6 of REINDEX CONCURRENTLY
     *
     * Drop the old indexes.
     */

    INJECTION_POINT(
        c"reindex-relation-concurrently-before-drop".as_ptr(),
        null_mut(),
    );
    pgstat_progress_update_param(
        PROGRESS_CREATEIDX_PHASE as c_int,
        PROGRESS_CREATEIDX_PHASE_WAIT_5 as int64,
    );
    WaitForLockersMultiple(lockTags, AccessExclusiveLock as LOCKMODE, true);

    PushActiveSnapshot(GetTransactionSnapshot());

    {
        let objects: *mut ObjectAddresses = new_object_addresses();

        foreach!(lc, indexIds, {
            let idx: *mut ReindexIndexInfo = *lfirst(lc) as *mut ReindexIndexInfo;
            let mut object: ObjectAddress = zeroed(); /* uninitialized in the C */

            object.classId = RelationRelationId as Oid;
            object.objectId = (*idx).indexId;
            object.objectSubId = 0;

            add_exact_object_address(&raw const object, objects);
        });

        /*
         * Use PERFORM_DELETION_CONCURRENT_LOCK so that index_drop() uses the
         * right lock level.
         */
        performMultipleDeletions(
            objects,
            DROP_RESTRICT,
            PERFORM_DELETION_CONCURRENT_LOCK | PERFORM_DELETION_INTERNAL,
        );
    }

    PopActiveSnapshot();
    CommitTransactionCommand();

    /*
     * Finally, release the session-level lock on the table.
     */
    foreach!(lc, relationLocks, {
        let lockrelid: *mut LockRelId = *lfirst(lc) as *mut LockRelId;

        UnlockRelationIdForSession(lockrelid, ShareUpdateExclusiveLock as LOCKMODE);
    });

    /* Start a new transaction to finish process properly */
    StartTransactionCommand();

    /* Log what we did */
    if ((*params).options & REINDEXOPT_VERBOSE as uint32) != 0 {
        if relkind == RELKIND_INDEX as c_char {
            ereport!(
                INFO,
                errmsg!(
                    "index \"%s.%s\" was reindexed",
                    relationNamespace,
                    relationName
                ),
                errdetail!("%s.", pg_rusage_show(ru0.as_ptr()))
            );
        } else {
            foreach!(lc, newIndexIds, {
                let idx: *mut ReindexIndexInfo = *lfirst(lc) as *mut ReindexIndexInfo;
                let indOid: Oid = (*idx).indexId;

                ereport!(
                    INFO,
                    errmsg!(
                        "index \"%s.%s\" was reindexed",
                        get_namespace_name(get_rel_namespace(indOid)),
                        get_rel_name(indOid)
                    )
                );
                /* Don't show rusage here, since it's not per index. */
            });

            ereport!(
                INFO,
                errmsg!(
                    "table \"%s.%s\" was reindexed",
                    relationNamespace,
                    relationName
                ),
                errdetail!("%s.", pg_rusage_show(ru0.as_ptr()))
            );
        }
    }

    MemoryContextDelete(private_context);

    pgstat_progress_end_command();

    true
}

/*
 * Insert or delete an appropriate pg_inherits tuple to make the given index
 * be a partition of the indicated parent index.
 *
 * This also corrects the pg_depend information for the affected index.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn IndexSetParentIndex(partitionIdx: Relation, parentOid: Oid) {
    pg_func!(IndexSetParentIndex);
    let pg_inherits: Relation;
    let mut key = MaybeUninit::<[ScanKeyData; 2]>::uninit();
    let scan: SysScanDesc;
    let partRelid: Oid = RelationGetRelid(partitionIdx);
    let tuple: HeapTuple;
    let fix_dependencies: bool;

    /* Make sure this is an index */
    Assert!(
        (*(*partitionIdx).rd_rel).relkind == RELKIND_INDEX as c_char
            || (*(*partitionIdx).rd_rel).relkind == RELKIND_PARTITIONED_INDEX as c_char
    );

    /*
     * Scan pg_inherits for rows linking our index to some parent.
     */
    pg_inherits = relation_open(InheritsRelationId as Oid, RowExclusiveLock as LOCKMODE);
    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(0),
        Anum_pg_inherits_inhrelid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(partRelid),
    );
    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(1),
        Anum_pg_inherits_inhseqno as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_INT4EQ as RegProcedure,
        Int32GetDatum(1),
    );
    scan = systable_beginscan(
        pg_inherits,
        InheritsRelidSeqnoIndexId as Oid,
        true,
        null_mut(),
        2,
        key.as_mut_ptr().cast::<ScanKeyData>(),
    );
    tuple = systable_getnext(scan);

    if !HeapTupleIsValid(tuple) {
        if parentOid == InvalidOid {
            /*
             * No pg_inherits row, and no parent wanted: nothing to do in this
             * case.
             */
            fix_dependencies = false;
        } else {
            StoreSingleInheritance(partRelid, parentOid, 1);
            fix_dependencies = true;
        }
    } else {
        let inhForm: Form_pg_inherits = GETSTRUCT(tuple) as Form_pg_inherits;

        if parentOid == InvalidOid {
            /*
             * There exists a pg_inherits row, which we want to clear; do so.
             */
            CatalogTupleDelete(pg_inherits, &raw const (*tuple).t_self);
            fix_dependencies = true;
        } else {
            /*
             * A pg_inherits row exists.  If it's the same we want, then we're
             * good; if it differs, that amounts to a corrupt catalog and
             * should not happen.
             */
            if (*inhForm).inhparent != parentOid {
                /* unexpected: we should not get called in this case */
                elog!(
                    ERROR,
                    "bogus pg_inherit row: inhrelid %u inhparent %u",
                    (*inhForm).inhrelid,
                    (*inhForm).inhparent
                );
            }

            /* already in the right state */
            fix_dependencies = false;
        }
    }

    /* done with pg_inherits */
    systable_endscan(scan);
    relation_close(pg_inherits, RowExclusiveLock as LOCKMODE);

    /* set relhassubclass if an index partition has been added to the parent */
    if OidIsValid(parentOid) {
        LockRelationOid(parentOid, ShareUpdateExclusiveLock as LOCKMODE);
        SetRelationHasSubclass(parentOid, true);
    }

    /* set relispartition correctly on the partition */
    update_relispartition(partRelid, OidIsValid(parentOid));

    if fix_dependencies {
        /*
         * Insert/delete pg_depend rows.  If setting a parent, add PARTITION
         * dependencies on the parent index and the table; if removing a
         * parent, delete PARTITION dependencies.
         */
        if OidIsValid(parentOid) {
            let mut partIdx: ObjectAddress = zeroed(); /* uninitialized in the C */
            let mut parentIdx: ObjectAddress = zeroed(); /* uninitialized in the C */
            let mut partitionTbl: ObjectAddress = zeroed(); /* uninitialized in the C */

            ObjectAddressSet(&raw mut partIdx, RelationRelationId as Oid, partRelid);
            ObjectAddressSet(&raw mut parentIdx, RelationRelationId as Oid, parentOid);
            ObjectAddressSet(
                &raw mut partitionTbl,
                RelationRelationId as Oid,
                (*(*partitionIdx).rd_index).indrelid,
            );
            recordDependencyOn(
                &raw const partIdx,
                &raw const parentIdx,
                DEPENDENCY_PARTITION_PRI,
            );
            recordDependencyOn(
                &raw const partIdx,
                &raw const partitionTbl,
                DEPENDENCY_PARTITION_SEC,
            );
        } else {
            deleteDependencyRecordsForClass(
                RelationRelationId as Oid,
                partRelid,
                RelationRelationId as Oid,
                DEPENDENCY_PARTITION_PRI as c_char,
            );
            deleteDependencyRecordsForClass(
                RelationRelationId as Oid,
                partRelid,
                RelationRelationId as Oid,
                DEPENDENCY_PARTITION_SEC as c_char,
            );
        }

        /* make our updates visible */
        CommandCounterIncrement();
    }
}

/*
 * Subroutine of IndexSetParentIndex to update the relispartition flag of the
 * given index to the given value.
 */
unsafe fn update_relispartition(relationId: Oid, newval: bool) {
    pg_func!(update_relispartition);
    let tup: HeapTuple;
    let classRel: Relation;
    let otid: ItemPointerData;

    classRel = table_open(RelationRelationId as Oid, RowExclusiveLock as LOCKMODE);
    tup = SearchSysCacheLockedCopy1(RELOID, ObjectIdGetDatum(relationId));
    if !HeapTupleIsValid(tup) {
        elog!(ERROR, "cache lookup failed for relation %u", relationId);
    }
    otid = (*tup).t_self;
    Assert!((*(GETSTRUCT(tup) as Form_pg_class)).relispartition != newval);
    (*(GETSTRUCT(tup) as Form_pg_class)).relispartition = newval;
    CatalogTupleUpdate(classRel, &raw const otid, tup);
    UnlockTuple(
        classRel,
        &raw const otid,
        InplaceUpdateTupleLock as LOCKMODE,
    );
    heap_freetuple(tup);
    table_close(classRel, RowExclusiveLock as LOCKMODE);
}

/*
 * Set the PROC_IN_SAFE_IC flag in MyProc->statusFlags.
 *
 * When doing concurrent index builds, we can set this flag
 * to tell other processes concurrently running CREATE
 * INDEX CONCURRENTLY or REINDEX CONCURRENTLY to ignore us when
 * doing their waits for concurrent snapshots.  On one hand it
 * avoids pointlessly waiting for a process that's not interesting
 * anyway; but more importantly it avoids deadlocks in some cases.
 *
 * This can be done safely only for indexes that don't execute any
 * expressions that could access other tables, so index must not be
 * expressional nor partial.  Caller is responsible for only calling
 * this routine when that assumption holds true.
 *
 * (The flag is reset automatically at transaction end, so it must be
 * set for each transaction.)
 */
#[inline]
unsafe fn set_indexsafe_procflags() {
    /*
     * This should only be called before installing xid or xmin in MyProc;
     * otherwise, concurrent processes could see an Xmin that moves backwards.
     */
    Assert!((*MyProc).xid == InvalidTransactionId && (*MyProc).xmin == InvalidTransactionId);

    LWLockAcquire(ProcArrayLock(), LW_EXCLUSIVE);
    (*MyProc).statusFlags |= PROC_IN_SAFE_IC as uint8;
    *(*ProcGlobal)
        .statusFlags
        .offset((*MyProc).pgxactoff as isize) = (*MyProc).statusFlags;
    LWLockRelease(ProcArrayLock());
}
