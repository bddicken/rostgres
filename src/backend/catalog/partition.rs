/*-------------------------------------------------------------------------
 *
 * partition.rs
 *		  Partitioning related data structures and functions.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *		  src/backend/catalog/partition.rs
 *
 * Ported from partition.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int};
use core::mem::MaybeUninit;
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(get_partition_parent(_, _));
pg_check_decl!(get_partition_ancestors(_));
pg_check_decl!(index_get_partition(_, _));
pg_check_decl!(map_partition_varattnos(_, _, _, _));
pg_check_decl!(has_partition_attrs(_, _, _));
pg_check_decl!(get_default_partition_oid(_));
pg_check_decl!(update_default_partition_oid(_, _));
pg_check_decl!(get_proposed_default_constraint(_));

/*
 * get_partition_parent
 *		Obtain direct parent of given relation
 *
 * Returns inheritance parent of a partition by scanning pg_inherits
 *
 * If the partition is in the process of being detached, an error is thrown,
 * unless even_if_detached is passed as true.
 *
 * Note: Because this function assumes that the relation whose OID is passed
 * as an argument will have precisely one parent, it should only be called
 * when it is known that the relation is a partition.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_partition_parent(relid: Oid, even_if_detached: bool) -> Oid {
    pg_func!(get_partition_parent);

    let catalogRelation: Relation;
    let result: Oid;
    let mut detach_pending: bool = false;

    catalogRelation = table_open(InheritsRelationId as Oid, AccessShareLock);

    result = get_partition_parent_worker(catalogRelation, relid, &raw mut detach_pending);

    if !OidIsValid(result) {
        elog!(
            ERROR,
            "could not find tuple for parent of relation %u",
            relid
        );
    }

    if detach_pending && !even_if_detached {
        elog!(
            ERROR,
            "relation %u has no parent because it's being detached",
            relid
        );
    }

    table_close(catalogRelation, AccessShareLock);

    result
}

/*
 * get_partition_parent_worker
 *		Scan the pg_inherits relation to return the OID of the parent of the
 *		given relation
 *
 * If the partition is being detached, *detach_pending is set true (but the
 * original parent is still returned.)
 */
unsafe fn get_partition_parent_worker(
    inhRel: Relation,
    relid: Oid,
    detach_pending: *mut bool,
) -> Oid {
    let scan: SysScanDesc;
    let mut key = MaybeUninit::<[ScanKeyData; 2]>::uninit();
    let mut result: Oid = InvalidOid;
    let tuple: HeapTuple;

    *detach_pending = false;

    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>(),
        Anum_pg_inherits_inhrelid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(relid),
    );
    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().add(1),
        Anum_pg_inherits_inhseqno as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_INT4EQ as RegProcedure,
        Int32GetDatum(1),
    );

    scan = systable_beginscan(
        inhRel,
        InheritsRelidSeqnoIndexId as Oid,
        true,
        null_mut(),
        2,
        key.as_mut_ptr().cast::<ScanKeyData>(),
    );
    tuple = systable_getnext(scan);
    if HeapTupleIsValid(tuple) {
        let form: Form_pg_inherits = GETSTRUCT(tuple) as Form_pg_inherits;

        /* Let caller know of partition being detached */
        if (*form).inhdetachpending {
            *detach_pending = true;
        }
        result = (*form).inhparent;
    }

    systable_endscan(scan);

    result
}

/*
 * get_partition_ancestors
 *		Obtain ancestors of given relation
 *
 * Returns a list of ancestors of the given relation.  The list is ordered:
 * The first element is the immediate parent and the last one is the topmost
 * parent in the partition hierarchy.
 *
 * A partition pending concurrent detach is treated as having no parent. The
 * list can therefore be empty even if the relation is still marked as a
 * partition in pg_class. If an ancestor is pending detach, the list ends at
 * that ancestor.
 *
 * Note: Because this function assumes that the relation whose OID is passed
 * as an argument and each ancestor will have precisely one parent, it should
 * only be called when it is known that the relation is a partition.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_partition_ancestors(relid: Oid) -> *mut List {
    let mut result: *mut List = NIL;
    let inhRel: Relation;

    inhRel = table_open(InheritsRelationId as Oid, AccessShareLock);

    get_partition_ancestors_worker(inhRel, relid, &raw mut result);

    table_close(inhRel, AccessShareLock);

    result
}

/*
 * get_partition_ancestors_worker
 *		recursive worker for get_partition_ancestors
 */
unsafe fn get_partition_ancestors_worker(inhRel: Relation, relid: Oid, ancestors: *mut *mut List) {
    let parentOid: Oid;
    let mut detach_pending: bool = false;

    /*
     * Recursion ends at the topmost level, ie., when there's no parent; also
     * when the partition is being detached.
     */
    parentOid = get_partition_parent_worker(inhRel, relid, &raw mut detach_pending);
    if parentOid == InvalidOid || detach_pending {
        return;
    }

    *ancestors = lappend_oid(*ancestors, parentOid);
    get_partition_ancestors_worker(inhRel, parentOid, ancestors);
}

/*
 * index_get_partition
 *		Return the OID of index of the given partition that is a child
 *		of the given index, or InvalidOid if there isn't one.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn index_get_partition(partition: Relation, indexId: Oid) -> Oid {
    pg_func!(index_get_partition);

    let idxlist: *mut List = RelationGetIndexList(partition);
    let mut l: *mut ListCell;

    foreach!(l, idxlist, {
        let partIdx: Oid = lfirst_oid(l);
        let tup: HeapTuple;
        let classForm: Form_pg_class;
        let ispartition: bool;

        tup = SearchSysCache1(RELOID, ObjectIdGetDatum(partIdx));
        if !HeapTupleIsValid(tup) {
            elog!(ERROR, "cache lookup failed for relation %u", partIdx);
        }
        classForm = GETSTRUCT(tup) as Form_pg_class;
        ispartition = (*classForm).relispartition;
        ReleaseSysCache(tup);
        if !ispartition {
            continue;
        }
        if get_partition_parent(partIdx, false) == indexId {
            list_free(idxlist);
            return partIdx;
        }
    });

    list_free(idxlist);
    InvalidOid
}

/*
 * map_partition_varattnos - maps varattnos of all Vars in 'expr' (that have
 * varno 'fromrel_varno') from the attnums of 'from_rel' to the attnums of
 * 'to_rel', each of which may be either a leaf partition or a partitioned
 * table, but both of which must be from the same partitioning hierarchy.
 *
 * We need this because even though all of the same column names must be
 * present in all relations in the hierarchy, and they must also have the
 * same types, the attnums may be different.
 *
 * Note: this will work on any node tree, so really the argument and result
 * should be declared "Node *".  But a substantial majority of the callers
 * are working on Lists, so it's less messy to do the casts internally.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn map_partition_varattnos(
    mut expr: *mut List,
    fromrel_varno: c_int,
    to_rel: Relation,
    from_rel: Relation,
) -> *mut List {
    if expr != NIL {
        let part_attmap: *mut AttrMap;
        let mut found_whole_row: bool = false;

        part_attmap =
            build_attrmap_by_name(RelationGetDescr(to_rel), RelationGetDescr(from_rel), false);
        expr = map_variable_attnos(
            expr as *mut Node,
            fromrel_varno,
            0,
            part_attmap,
            (*RelationGetForm(to_rel)).reltype,
            &raw mut found_whole_row,
        ) as *mut List;
        /* Since we provided a to_rowtype, we may ignore found_whole_row. */
    }

    expr
}

/*
 * Checks if any of the 'attnums' is a partition key attribute for rel
 *
 * Sets *used_in_expr if any of the 'attnums' is found to be referenced in some
 * partition key expression.  It's possible for a column to be both used
 * directly and as part of an expression; if that happens, *used_in_expr may
 * end up as either true or false.  That's OK for current uses of this
 * function, because *used_in_expr is only used to tailor the error message
 * text.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_partition_attrs(
    rel: Relation,
    attnums: *mut Bitmapset,
    used_in_expr: *mut bool,
) -> bool {
    let key: PartitionKey;
    let partnatts: c_int;
    let partexprs: *mut List;
    let mut partexprs_item: *mut ListCell;
    let mut i: c_int;

    if attnums.is_null() || (*(*rel).rd_rel).relkind != RELKIND_PARTITIONED_TABLE as c_char {
        return false;
    }

    key = RelationGetPartitionKey(rel);
    partnatts = get_partition_natts(key);
    partexprs = get_partition_exprs(key);

    partexprs_item = list_head(partexprs);
    i = 0;
    while i < partnatts {
        let partattno: AttrNumber = get_partition_col_attnum(key, i);

        if partattno != 0 {
            /* the AttrNumber is promoted to int for the subtraction */
            if bms_is_member(
                partattno as c_int - FirstLowInvalidHeapAttributeNumber,
                attnums,
            ) {
                if !used_in_expr.is_null() {
                    *used_in_expr = false;
                }
                return true;
            }
        } else {
            /* Arbitrary expression */
            let expr: *mut Node = *lfirst(partexprs_item) as *mut Node;
            let mut expr_attrs: *mut Bitmapset = null_mut();

            /* Find all attributes referenced */
            pull_varattnos(expr, 1, &raw mut expr_attrs);
            partexprs_item = lnext(partexprs, partexprs_item);

            if bms_overlap(attnums, expr_attrs) {
                if !used_in_expr.is_null() {
                    *used_in_expr = true;
                }
                return true;
            }
        }
        i += 1;
    }

    false
}

/*
 * get_default_partition_oid
 *
 * Given a relation OID, return the OID of the default partition, if one
 * exists.  Use get_default_oid_from_partdesc where possible, for
 * efficiency.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_default_partition_oid(parentId: Oid) -> Oid {
    let tuple: HeapTuple;
    let mut defaultPartId: Oid = InvalidOid;

    tuple = SearchSysCache1(PARTRELID, ObjectIdGetDatum(parentId));

    if HeapTupleIsValid(tuple) {
        let part_table_form: Form_pg_partitioned_table;

        part_table_form = GETSTRUCT(tuple) as Form_pg_partitioned_table;
        defaultPartId = (*part_table_form).partdefid;
        ReleaseSysCache(tuple);
    }

    defaultPartId
}

/*
 * update_default_partition_oid
 *
 * Update pg_partitioned_table.partdefid with a new default partition OID.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn update_default_partition_oid(parentId: Oid, defaultPartId: Oid) {
    pg_func!(update_default_partition_oid);

    let tuple: HeapTuple;
    let pg_partitioned_table: Relation;
    let part_table_form: Form_pg_partitioned_table;

    pg_partitioned_table = table_open(PartitionedRelationId as Oid, RowExclusiveLock);

    tuple = SearchSysCacheCopy1(PARTRELID, ObjectIdGetDatum(parentId));

    if !HeapTupleIsValid(tuple) {
        elog!(
            ERROR,
            "cache lookup failed for partition key of relation %u",
            parentId
        );
    }

    part_table_form = GETSTRUCT(tuple) as Form_pg_partitioned_table;
    (*part_table_form).partdefid = defaultPartId;
    CatalogTupleUpdate(pg_partitioned_table, &raw const (*tuple).t_self, tuple);

    heap_freetuple(tuple);
    table_close(pg_partitioned_table, RowExclusiveLock);
}

/*
 * get_proposed_default_constraint
 *
 * This function returns the negation of new_part_constraints, which
 * would be an integral part of the default partition constraints after
 * addition of the partition to which the new_part_constraints belongs.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_proposed_default_constraint(
    new_part_constraints: *mut List,
) -> *mut List {
    let mut defPartConstraint: *mut Expr;

    defPartConstraint = make_ands_explicit(new_part_constraints);

    /*
     * Derive the partition constraints of default partition by negating the
     * given partition constraints. The partition constraint never evaluates
     * to NULL, so negating it like this is safe.
     */
    defPartConstraint = makeBoolExpr(NOT_EXPR, list_make1(defPartConstraint), -1);

    /* Simplify, to put the negated expression into canonical form */
    defPartConstraint =
        eval_const_expressions(null_mut(), defPartConstraint as *mut Node) as *mut Expr;
    defPartConstraint = canonicalize_qual(defPartConstraint, true);

    make_ands_implicit(defPartConstraint)
}
