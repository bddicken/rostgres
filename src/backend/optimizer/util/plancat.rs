/*-------------------------------------------------------------------------
 *
 * plancat.rs
 *	   routines for accessing the system catalogs
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/optimizer/util/plancat.rs
 *
 * Ported from plancat.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::{MaybeUninit, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{memcmp, memcpy, memset, rint};
use pg_sys::*;

pg_check_decl!(get_relation_info(_, _, _, _));
pg_check_decl!(get_relation_notnullatts(_, _));
pg_check_decl!(find_relation_notnullatts(_, _));
pg_check_decl!(infer_arbiter_indexes(_));
pg_check_decl!(estimate_rel_size(_, _, _, _, _));
pg_check_decl!(get_rel_data_width(_, _));
pg_check_decl!(get_relation_data_width(_, _));
pg_check_decl!(relation_excluded_by_constraints(_, _, _));
pg_check_decl!(build_physical_tlist(_, _));
pg_check_decl!(restriction_selectivity(_, _, _, _, _));
pg_check_decl!(join_selectivity(_, _, _, _, _, _));
pg_check_decl!(function_selectivity(_, _, _, _, _, _, _, _));
pg_check_decl!(add_function_cost(_, _, _, _));
pg_check_decl!(get_function_rows(_, _, _));
pg_check_decl!(has_unique_index(_, _));
pg_check_decl!(has_row_triggers(_, _, _));
pg_check_decl!(has_transition_tables(_, _, _));
pg_check_decl!(has_stored_generated_columns(_, _));
pg_check_decl!(get_dependent_generated_columns(_, _, _));

/* GUC parameter */
#[unsafe(no_mangle)]
pub static mut constraint_exclusion: c_int = CONSTRAINT_EXCLUSION_PARTITION as c_int;

#[repr(C)]
struct NotnullHashEntry {
    relid: Oid,                     /* OID of the relation */
    notnullattnums: *mut Bitmapset, /* attnums of NOT NULL columns */
}

/*
 * Numbers from a C program with this struct, compiled against the oracle's
 * headers (arm64; every LP64 target gives the same).
 */
const _: () = assert!(size_of::<NotnullHashEntry>() == 16);
const _: () = assert!(core::mem::offset_of!(NotnullHashEntry, relid) == 0);
const _: () = assert!(core::mem::offset_of!(NotnullHashEntry, notnullattnums) == 8);

/*
 * sizeof applied to a struct field, as in "sizeof(info->conkey)": the size
 * of the type the pointer points to, taken without making a reference.
 */
#[inline(always)]
fn sizeof_field<T>(_field: *const T) -> usize {
    size_of::<T>()
}

/*
 * get_relation_info -
 *	  Retrieves catalog information for a given relation.
 *
 * Given the Oid of the relation, return the following info into fields
 * of the RelOptInfo struct:
 *
 *	min_attr	lowest valid AttrNumber
 *	max_attr	highest valid AttrNumber
 *	indexlist	list of IndexOptInfos for relation's indexes
 *	statlist	list of StatisticExtInfo for relation's statistic objects
 *	serverid	if it's a foreign table, the server OID
 *	fdwroutine	if it's a foreign table, the FDW function pointers
 *	pages		number of pages
 *	tuples		number of tuples
 *	rel_parallel_workers user-defined number of parallel workers
 *
 * Also, add information about the relation's foreign keys to root->fkey_list.
 *
 * Also, initialize the attr_needed[] and attr_widths[] arrays.  In most
 * cases these are left as zeroes, but sometimes we need to compute attr
 * widths here, and we may as well cache the results for costsize.c.
 *
 * If inhparent is true, all we need to do is set up the attr arrays:
 * the RelOptInfo actually represents the appendrel formed by an inheritance
 * tree, and so the parent rel's physical size and index information isn't
 * important for it, however, for partitioned tables, we do populate the
 * indexlist as the planner uses unique indexes as unique proofs for certain
 * optimizations.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_relation_info(
    root: *mut PlannerInfo,
    relationObjectId: Oid,
    inhparent: bool,
    rel: *mut RelOptInfo,
) {
    pg_func!(get_relation_info);
    let varno: Index = (*rel).relid;
    let relation: Relation;
    let hasindex: bool;
    let mut indexinfos: *mut List = NIL;

    /*
     * We need not lock the relation since it was already locked, either by
     * the rewriter or when expand_inherited_rtentry() added it to the query's
     * rangetable.
     */
    relation = table_open(relationObjectId, NoLock);

    /*
     * Relations without a table AM can be used in a query only if they are of
     * special-cased relkinds.  This check prevents us from crashing later if,
     * for example, a view's ON SELECT rule has gone missing.  Note that
     * table_open() already rejected indexes and composite types; spell the
     * error the same way it does.
     */
    if (*relation).rd_tableam.is_null() {
        if !((*(*relation).rd_rel).relkind == RELKIND_FOREIGN_TABLE as c_char
            || (*(*relation).rd_rel).relkind == RELKIND_PARTITIONED_TABLE as c_char)
        {
            ereport!(
                ERROR,
                errcode(ERRCODE_WRONG_OBJECT_TYPE),
                errmsg!(
                    "cannot open relation \"%s\"",
                    RelationGetRelationName(relation)
                ),
                errdetail_relkind_not_supported((*(*relation).rd_rel).relkind)
            );
        }
    }

    /* Temporary and unlogged relations are inaccessible during recovery. */
    if !RelationIsPermanent(relation) && RecoveryInProgress() {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("cannot access temporary or unlogged relations during recovery")
        );
    }

    (*rel).min_attr = (FirstLowInvalidHeapAttributeNumber + 1) as AttrNumber;
    (*rel).max_attr = RelationGetNumberOfAttributes(relation);
    (*rel).reltablespace = (*RelationGetForm(relation)).reltablespace;

    Assert!((*rel).max_attr >= (*rel).min_attr);
    (*rel).attr_needed = palloc0(
        (((*rel).max_attr as c_int - (*rel).min_attr as c_int + 1) as Size)
            .wrapping_mul(size_of::<Relids>()),
    ) as *mut Relids;
    (*rel).attr_widths = palloc0(
        (((*rel).max_attr as c_int - (*rel).min_attr as c_int + 1) as Size)
            .wrapping_mul(size_of::<int32>()),
    ) as *mut int32;

    /*
     * Record which columns are defined as NOT NULL.  We leave this
     * unpopulated for non-partitioned inheritance parent relations as it's
     * ambiguous as to what it means.  Some child tables may have a NOT NULL
     * constraint for a column while others may not.  We could work harder and
     * build a unioned set of all child relations notnullattnums, but there's
     * currently no need.  The RelOptInfo corresponding to the !inh
     * RangeTblEntry does get populated.
     */
    if !inhparent || (*(*relation).rd_rel).relkind == RELKIND_PARTITIONED_TABLE as c_char {
        (*rel).notnullattnums = find_relation_notnullatts(root, relationObjectId);
    }

    /*
     * Estimate relation size --- unless it's an inheritance parent, in which
     * case the size we want is not the rel's own size but the size of its
     * inheritance tree.  That will be computed in set_append_rel_size().
     */
    if !inhparent {
        estimate_rel_size(
            relation,
            (*rel).attr_widths.offset(-((*rel).min_attr as isize)),
            &raw mut (*rel).pages,
            &raw mut (*rel).tuples,
            &raw mut (*rel).allvisfrac,
        );
    }

    /* Retrieve the parallel_workers reloption, or -1 if not set. */
    (*rel).rel_parallel_workers = RelationGetParallelWorkers(relation, -1);

    /*
     * Make list of indexes.  Ignore indexes on system catalogs if told to.
     * Don't bother with indexes from traditional inheritance parents.  For
     * partitioned tables, we need a list of at least unique indexes as these
     * serve as unique proofs for certain planner optimizations.  However,
     * let's not discriminate here and just record all partitioned indexes
     * whether they're unique indexes or not.
     */
    if (inhparent && (*(*relation).rd_rel).relkind != RELKIND_PARTITIONED_TABLE as c_char)
        || (IgnoreSystemIndexes && IsSystemRelation(relation))
    {
        hasindex = false;
    } else {
        hasindex = (*(*relation).rd_rel).relhasindex;
    }

    if hasindex {
        let indexoidlist: *mut List;
        let lmode: LOCKMODE;
        let mut l: *mut ListCell;

        indexoidlist = RelationGetIndexList(relation);

        /*
         * For each index, we get the same type of lock that the executor will
         * need, and do not release it.  This saves a couple of trips to the
         * shared lock manager while not creating any real loss of
         * concurrency, because no schema changes could be happening on the
         * index while we hold lock on the parent rel, and no lock type used
         * for queries blocks any other kind of index operation.
         */
        lmode = (**(*root).simple_rte_array.offset(varno as isize)).rellockmode;

        foreach!(l, indexoidlist, {
            let indexoid: Oid = lfirst_oid(l);
            let indexRelation: Relation;
            let index: Form_pg_index;
            let mut amroutine: *const IndexAmRoutine = core::ptr::null();
            let info: *mut IndexOptInfo;
            let ncolumns: c_int;
            let nkeycolumns: c_int;
            let mut i: c_int;

            /*
             * Extract info from the relation descriptor for the index.
             */
            indexRelation = index_open(indexoid, lmode);
            index = (*indexRelation).rd_index;

            /*
             * Ignore invalid indexes, since they can't safely be used for
             * queries.  Note that this is OK because the data structure we
             * are constructing is only used by the planner --- the executor
             * still needs to insert into "invalid" indexes, if they're marked
             * indisready.
             */
            if !(*index).indisvalid {
                index_close(indexRelation, NoLock);
                continue;
            }

            /*
             * If the index is valid, but cannot yet be used, ignore it; but
             * mark the plan we are generating as transient. See
             * src/backend/access/heap/README.HOT for discussion.
             */
            if (*index).indcheckxmin
                && !TransactionIdPrecedes(
                    HeapTupleHeaderGetXmin((*(*indexRelation).rd_indextuple).t_data),
                    TransactionXmin,
                )
            {
                (*(*root).glob).transientPlan = true;
                index_close(indexRelation, NoLock);
                continue;
            }

            info = makeNode::<IndexOptInfo>(T_IndexOptInfo);

            (*info).indexoid = (*index).indexrelid;
            (*info).reltablespace = (*RelationGetForm(indexRelation)).reltablespace;
            (*info).rel = rel;
            ncolumns = (*index).indnatts as c_int;
            (*info).ncolumns = ncolumns;
            nkeycolumns = (*index).indnkeyatts as c_int;
            (*info).nkeycolumns = nkeycolumns;

            (*info).indexkeys = palloc_array::<c_int>(ncolumns as Size);
            (*info).indexcollations = palloc_array::<Oid>(nkeycolumns as Size);
            (*info).opfamily = palloc_array::<Oid>(nkeycolumns as Size);
            (*info).opcintype = palloc_array::<Oid>(nkeycolumns as Size);
            (*info).canreturn = palloc_array::<bool>(ncolumns as Size);

            i = 0;
            while i < ncolumns {
                *(*info).indexkeys.offset(i as isize) = *(&raw const (*index).indkey.values)
                    .cast::<int16>()
                    .offset(i as isize)
                    as c_int;
                *(*info).canreturn.offset(i as isize) = index_can_return(indexRelation, i + 1);
                i += 1;
            }

            i = 0;
            while i < nkeycolumns {
                *(*info).opfamily.offset(i as isize) =
                    *(*indexRelation).rd_opfamily.offset(i as isize);
                *(*info).opcintype.offset(i as isize) =
                    *(*indexRelation).rd_opcintype.offset(i as isize);
                *(*info).indexcollations.offset(i as isize) =
                    *(*indexRelation).rd_indcollation.offset(i as isize);
                i += 1;
            }

            (*info).relam = (*(*indexRelation).rd_rel).relam;

            /*
             * We don't have an AM for partitioned indexes, so we'll just
             * NULLify the AM related fields for those.
             */
            if (*(*indexRelation).rd_rel).relkind != RELKIND_PARTITIONED_INDEX as c_char {
                /* We copy just the fields we need, not all of rd_indam */
                amroutine = (*indexRelation).rd_indam;
                (*info).amcanorderbyop = (*amroutine).amcanorderbyop;
                (*info).amoptionalkey = (*amroutine).amoptionalkey;
                (*info).amsearcharray = (*amroutine).amsearcharray;
                (*info).amsearchnulls = (*amroutine).amsearchnulls;
                (*info).amcanparallel = (*amroutine).amcanparallel;
                (*info).amhasgettuple = (*amroutine).amgettuple.is_some();
                (*info).amhasgetbitmap = (*amroutine).amgetbitmap.is_some()
                    && (*(*relation).rd_tableam).scan_bitmap_next_tuple.is_some();
                (*info).amcanmarkpos =
                    (*amroutine).ammarkpos.is_some() && (*amroutine).amrestrpos.is_some();
                (*info).amcostestimate = (*amroutine).amcostestimate;
                Assert!((*info).amcostestimate.is_some());

                /* Fetch index opclass options */
                (*info).opclassoptions = RelationGetIndexAttOptions(indexRelation, true);

                /*
                 * Fetch the ordering information for the index, if any.
                 */
                if (*info).relam == BTREE_AM_OID as Oid {
                    /*
                     * If it's a btree index, we can use its opfamily OIDs
                     * directly as the sort ordering opfamily OIDs.
                     */
                    Assert!((*amroutine).amcanorder);

                    (*info).sortopfamily = (*info).opfamily;
                    (*info).reverse_sort = palloc_array::<bool>(nkeycolumns as Size);
                    (*info).nulls_first = palloc_array::<bool>(nkeycolumns as Size);

                    i = 0;
                    while i < nkeycolumns {
                        let opt: int16 = *(*indexRelation).rd_indoption.offset(i as isize);

                        *(*info).reverse_sort.offset(i as isize) =
                            (opt as c_int & INDOPTION_DESC) != 0;
                        *(*info).nulls_first.offset(i as isize) =
                            (opt as c_int & INDOPTION_NULLS_FIRST) != 0;
                        i += 1;
                    }
                } else if (*amroutine).amcanorder {
                    /*
                     * Otherwise, identify the corresponding btree opfamilies
                     * by trying to map this index's "<" operators into btree.
                     * Since "<" uniquely defines the behavior of a sort
                     * order, this is a sufficient test.
                     *
                     * XXX This method is rather slow and complicated.  It'd
                     * be better to have a way to explicitly declare the
                     * corresponding btree opfamily for each opfamily of the
                     * other index type.
                     */
                    (*info).sortopfamily = palloc_array::<Oid>(nkeycolumns as Size);
                    (*info).reverse_sort = palloc_array::<bool>(nkeycolumns as Size);
                    (*info).nulls_first = palloc_array::<bool>(nkeycolumns as Size);

                    i = 0;
                    while i < nkeycolumns {
                        let opt: int16 = *(*indexRelation).rd_indoption.offset(i as isize);
                        let ltopr: Oid;
                        let mut opfamily: Oid = 0;
                        let mut opcintype: Oid = 0;
                        let mut cmptype: CompareType = 0;

                        *(*info).reverse_sort.offset(i as isize) =
                            (opt as c_int & INDOPTION_DESC) != 0;
                        *(*info).nulls_first.offset(i as isize) =
                            (opt as c_int & INDOPTION_NULLS_FIRST) != 0;

                        ltopr = get_opfamily_member_for_cmptype(
                            *(*info).opfamily.offset(i as isize),
                            *(*info).opcintype.offset(i as isize),
                            *(*info).opcintype.offset(i as isize),
                            COMPARE_LT,
                        );
                        if OidIsValid(ltopr)
                            && get_ordering_op_properties(
                                ltopr,
                                &raw mut opfamily,
                                &raw mut opcintype,
                                &raw mut cmptype,
                            )
                            && opcintype == *(*info).opcintype.offset(i as isize)
                            && cmptype == COMPARE_LT
                        {
                            /* Successful mapping */
                            *(*info).sortopfamily.offset(i as isize) = opfamily;
                        } else {
                            /* Fail ... quietly treat index as unordered */
                            (*info).sortopfamily = null_mut();
                            (*info).reverse_sort = null_mut();
                            (*info).nulls_first = null_mut();
                            break;
                        }
                        i += 1;
                    }
                } else {
                    (*info).sortopfamily = null_mut();
                    (*info).reverse_sort = null_mut();
                    (*info).nulls_first = null_mut();
                }
            } else {
                (*info).amcanorderbyop = false;
                (*info).amoptionalkey = false;
                (*info).amsearcharray = false;
                (*info).amsearchnulls = false;
                (*info).amcanparallel = false;
                (*info).amhasgettuple = false;
                (*info).amhasgetbitmap = false;
                (*info).amcanmarkpos = false;
                (*info).amcostestimate = None;

                (*info).sortopfamily = null_mut();
                (*info).reverse_sort = null_mut();
                (*info).nulls_first = null_mut();
            }

            /*
             * Fetch the index expressions and predicate, if any.  We must
             * modify the copies we obtain from the relcache to have the
             * correct varno for the parent relation, so that they match up
             * correctly against qual clauses.
             *
             * After fixing the varnos, we need to run the index expressions
             * and predicate through const-simplification again, using a valid
             * "root".  This ensures that NullTest quals for Vars can be
             * properly reduced.
             */
            (*info).indexprs = RelationGetIndexExpressions(indexRelation);
            (*info).indpred = RelationGetIndexPredicate(indexRelation);
            if !(*info).indexprs.is_null() {
                if varno != 1 {
                    ChangeVarNodes((*info).indexprs as *mut Node, 1, varno as c_int, 0);
                }

                (*info).indexprs =
                    eval_const_expressions(root, (*info).indexprs as *mut Node) as *mut List;
            }
            if !(*info).indpred.is_null() {
                if varno != 1 {
                    ChangeVarNodes((*info).indpred as *mut Node, 1, varno as c_int, 0);
                }

                (*info).indpred =
                    eval_const_expressions(root, make_ands_explicit((*info).indpred) as *mut Node)
                        as *mut List;
                (*info).indpred = make_ands_implicit((*info).indpred as *mut Expr);
            }

            /* Build targetlist using the completed indexprs data */
            (*info).indextlist = build_index_tlist(root, info, relation);

            (*info).indrestrictinfo = NIL; /* set later, in indxpath.c */
            (*info).predOK = false; /* set later, in indxpath.c */
            (*info).unique = (*index).indisunique;
            (*info).nullsnotdistinct = (*index).indnullsnotdistinct;
            (*info).immediate = (*index).indimmediate;
            (*info).hypothetical = false;

            /*
             * Estimate the index size.  If it's not a partial index, we lock
             * the number-of-tuples estimate to equal the parent table; if it
             * is partial then we have to use the same methods as we would for
             * a table, except we can be sure that the index is not larger
             * than the table.  We must ignore partitioned indexes here as
             * there are not physical indexes.
             */
            if (*(*indexRelation).rd_rel).relkind != RELKIND_PARTITIONED_INDEX as c_char {
                if (*info).indpred == NIL {
                    (*info).pages = RelationGetNumberOfBlocks(indexRelation);
                    (*info).tuples = (*rel).tuples;
                } else {
                    let mut allvisfrac: f64 = 0.0; /* dummy */

                    estimate_rel_size(
                        indexRelation,
                        null_mut(),
                        &raw mut (*info).pages,
                        &raw mut (*info).tuples,
                        &raw mut allvisfrac,
                    );
                    if (*info).tuples > (*rel).tuples {
                        (*info).tuples = (*rel).tuples;
                    }
                }

                /*
                 * Get tree height while we have the index open
                 */
                if (*amroutine).amgettreeheight.is_some() {
                    (*info).tree_height =
                        (*amroutine).amgettreeheight.unwrap_unchecked()(indexRelation);
                } else {
                    /* For other index types, just set it to "unknown" for now */
                    (*info).tree_height = -1;
                }
            } else {
                /* Zero these out for partitioned indexes */
                (*info).pages = 0;
                (*info).tuples = 0.0;
                (*info).tree_height = -1;
            }

            index_close(indexRelation, NoLock);

            /*
             * We've historically used lcons() here.  It'd make more sense to
             * use lappend(), but that causes the planner to change behavior
             * in cases where two indexes seem equally attractive.  For now,
             * stick with lcons() --- few tables should have so many indexes
             * that the O(N^2) behavior of lcons() is really a problem.
             */
            indexinfos = lcons(info as *mut c_void, indexinfos);
        });

        list_free(indexoidlist);
    }

    (*rel).indexlist = indexinfos;

    (*rel).statlist = get_relation_statistics(root, rel, relation);

    /* Grab foreign-table info using the relcache, while we have it */
    if (*(*relation).rd_rel).relkind == RELKIND_FOREIGN_TABLE as c_char {
        /* Check if the access to foreign tables is restricted */
        if unlikely((restrict_nonsystem_relation_kind & RESTRICT_RELKIND_FOREIGN_TABLE) != 0) {
            /* there must not be built-in foreign tables */
            Assert!(RelationGetRelid(relation) >= FirstNormalObjectId as Oid);

            ereport!(
                ERROR,
                errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                errmsg!("access to non-system foreign table is restricted")
            );
        }

        (*rel).serverid = GetForeignServerIdByRelId(RelationGetRelid(relation));
        (*rel).fdwroutine = GetFdwRoutineForRelation(relation, true);
    } else {
        (*rel).serverid = InvalidOid;
        (*rel).fdwroutine = null_mut();
    }

    /* Collect info about relation's foreign keys, if relevant */
    get_relation_foreign_keys(root, rel, relation, inhparent);

    /* Collect info about functions implemented by the rel's table AM. */
    if !(*relation).rd_tableam.is_null()
        && (*(*relation).rd_tableam).scan_set_tidrange.is_some()
        && (*(*relation).rd_tableam)
            .scan_getnextslot_tidrange
            .is_some()
    {
        (*rel).amflags |= AMFLAG_HAS_TID_RANGE as uint32;
    }

    /*
     * Collect info about relation's partitioning scheme, if any. Only
     * inheritance parents may be partitioned.
     */
    if inhparent && (*(*relation).rd_rel).relkind == RELKIND_PARTITIONED_TABLE as c_char {
        set_relation_partition_info(root, rel, relation);
    }

    table_close(relation, NoLock);
}

/*
 * get_relation_foreign_keys -
 *	  Retrieves foreign key information for a given relation.
 *
 * ForeignKeyOptInfos for relevant foreign keys are created and added to
 * root->fkey_list.  We do this now while we have the relcache entry open.
 * We could sometimes avoid making useless ForeignKeyOptInfos if we waited
 * until all RelOptInfos have been built, but the cost of re-opening the
 * relcache entries would probably exceed any savings.
 */
unsafe fn get_relation_foreign_keys(
    root: *mut PlannerInfo,
    rel: *mut RelOptInfo,
    relation: Relation,
    inhparent: bool,
) {
    let rtable: *mut List = (*(*root).parse).rtable;
    let cachedfkeys: *mut List;
    let mut lc: *mut ListCell;

    /*
     * If it's not a baserel, we don't care about its FKs.  Also, if the query
     * references only a single relation, we can skip the lookup since no FKs
     * could satisfy the requirements below.
     */
    if (*rel).reloptkind != RELOPT_BASEREL || list_length(rtable) < 2 {
        return;
    }

    /*
     * If it's the parent of an inheritance tree, ignore its FKs.  We could
     * make useful FK-based deductions if we found that all members of the
     * inheritance tree have equivalent FK constraints, but detecting that
     * would require code that hasn't been written.
     */
    if inhparent {
        return;
    }

    /*
     * Extract data about relation's FKs from the relcache.  Note that this
     * list belongs to the relcache and might disappear in a cache flush, so
     * we must not do any further catalog access within this function.
     */
    cachedfkeys = RelationGetFKeyList(relation);

    /*
     * Figure out which FKs are of interest for this query, and create
     * ForeignKeyOptInfos for them.  We want only FKs that reference some
     * other RTE of the current query.  In queries containing self-joins,
     * there might be more than one other RTE for a referenced table, and we
     * should make a ForeignKeyOptInfo for each occurrence.
     *
     * Ideally, we would ignore RTEs that correspond to non-baserels, but it's
     * too hard to identify those here, so we might end up making some useless
     * ForeignKeyOptInfos.  If so, match_foreign_keys_to_quals() will remove
     * them again.
     */
    foreach!(lc, cachedfkeys, {
        let cachedfk: *mut ForeignKeyCacheInfo = *lfirst(lc) as *mut ForeignKeyCacheInfo;
        let mut rti: Index;
        let mut lc2: *mut ListCell;

        /* conrelid should always be that of the table we're considering */
        Assert!((*cachedfk).conrelid == RelationGetRelid(relation));

        /* skip constraints currently not enforced */
        if !(*cachedfk).conenforced {
            continue;
        }

        /* Scan to find other RTEs matching confrelid */
        rti = 0;
        foreach!(lc2, rtable, {
            let rte: *mut RangeTblEntry = *lfirst(lc2) as *mut RangeTblEntry;
            let info: *mut ForeignKeyOptInfo;

            rti += 1;
            /* Ignore if not the correct table */
            if (*rte).rtekind != RTE_RELATION || (*rte).relid != (*cachedfk).confrelid {
                continue;
            }
            /* Ignore if it's an inheritance parent; doesn't really match */
            if (*rte).inh {
                continue;
            }
            /* Ignore self-referential FKs; we only care about joins */
            if rti == (*rel).relid {
                continue;
            }

            /* OK, let's make an entry */
            info = makeNode::<ForeignKeyOptInfo>(T_ForeignKeyOptInfo);
            (*info).con_relid = (*rel).relid;
            (*info).ref_relid = rti;
            (*info).nkeys = (*cachedfk).nkeys;
            memcpy(
                (&raw mut (*info).conkey) as *mut c_void,
                (&raw const (*cachedfk).conkey) as *const c_void,
                sizeof_field(&raw const (*info).conkey),
            );
            memcpy(
                (&raw mut (*info).confkey) as *mut c_void,
                (&raw const (*cachedfk).confkey) as *const c_void,
                sizeof_field(&raw const (*info).confkey),
            );
            memcpy(
                (&raw mut (*info).conpfeqop) as *mut c_void,
                (&raw const (*cachedfk).conpfeqop) as *const c_void,
                sizeof_field(&raw const (*info).conpfeqop),
            );
            /* zero out fields to be filled by match_foreign_keys_to_quals */
            (*info).nmatched_ec = 0;
            (*info).nconst_ec = 0;
            (*info).nmatched_rcols = 0;
            (*info).nmatched_ri = 0;
            memset(
                (&raw mut (*info).eclass) as *mut c_void,
                0,
                sizeof_field(&raw const (*info).eclass),
            );
            memset(
                (&raw mut (*info).fk_eclass_member) as *mut c_void,
                0,
                sizeof_field(&raw const (*info).fk_eclass_member),
            );
            memset(
                (&raw mut (*info).rinfos) as *mut c_void,
                0,
                sizeof_field(&raw const (*info).rinfos),
            );

            (*root).fkey_list = lappend((*root).fkey_list, info as *mut c_void);
        });
    });
}

/*
 * get_relation_notnullatts -
 *	  Retrieves column not-null constraint information for a given relation.
 *
 * We do this while we have the relcache entry open, and store the column
 * not-null constraint information in a hash table based on the relation OID.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_relation_notnullatts(root: *mut PlannerInfo, relation: Relation) {
    let relid: Oid = RelationGetRelid(relation);
    let hentry: *mut NotnullHashEntry;
    let mut found: bool = false;
    let mut notnullattnums: *mut Bitmapset = null_mut();

    /* bail out if the relation has no not-null constraints */
    if (*(*relation).rd_att).constr.is_null() || !(*(*(*relation).rd_att).constr).has_not_null {
        return;
    }

    /* create the hash table if it hasn't been created yet */
    if (*(*root).glob).rel_notnullatts_hash.is_null() {
        let hashtab: *mut HTAB;
        let mut hash_ctl = MaybeUninit::<HASHCTL>::uninit();

        (*hash_ctl.as_mut_ptr()).keysize = size_of::<Oid>();
        (*hash_ctl.as_mut_ptr()).entrysize = size_of::<NotnullHashEntry>();
        (*hash_ctl.as_mut_ptr()).hcxt = CurrentMemoryContext;

        hashtab = hash_create(
            c"Relation NOT NULL attnums".as_ptr(),
            64, /* arbitrary initial size */
            hash_ctl.as_ptr(),
            HASH_ELEM | HASH_BLOBS | HASH_CONTEXT,
        );

        (*(*root).glob).rel_notnullatts_hash = hashtab;
    }

    /*
     * Create a hash entry for this relation OID, if we don't have one
     * already.
     */
    hentry = hash_search(
        (*(*root).glob).rel_notnullatts_hash,
        (&raw const relid) as *const c_void,
        HASH_ENTER,
        &raw mut found,
    ) as *mut NotnullHashEntry;

    /* bail out if a hash entry already exists for this relation OID */
    if found {
        return;
    }

    /* collect the column not-null constraint information for this relation */
    let mut i: c_int = 0;
    while i < (*(*relation).rd_att).natts {
        let attr: *mut CompactAttribute = TupleDescCompactAttr((*relation).rd_att, i);

        Assert!((*attr).attnullability != ATTNULLABLE_UNKNOWN as c_char);

        if (*attr).attnullability == ATTNULLABLE_VALID as c_char {
            notnullattnums = bms_add_member(notnullattnums, i + 1);

            /*
             * Per RemoveAttributeById(), dropped columns will have their
             * attnotnull unset, so we needn't check for dropped columns in
             * the above condition.
             */
            Assert!(!CompactAttribute::attisdropped_raw(attr));
        }
        i += 1;
    }

    /* ... and initialize the new hash entry */
    (*hentry).notnullattnums = notnullattnums;
}

/*
 * find_relation_notnullatts -
 *	  Searches the hash table and returns the column not-null constraint
 *	  information for a given relation.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn find_relation_notnullatts(
    root: *mut PlannerInfo,
    relid: Oid,
) -> *mut Bitmapset {
    let hentry: *mut NotnullHashEntry;
    let mut found: bool = false;

    if (*(*root).glob).rel_notnullatts_hash.is_null() {
        return null_mut();
    }

    hentry = hash_search(
        (*(*root).glob).rel_notnullatts_hash,
        (&raw const relid) as *const c_void,
        HASH_FIND,
        &raw mut found,
    ) as *mut NotnullHashEntry;
    if !found {
        return null_mut();
    }

    (*hentry).notnullattnums
}

/*
 * infer_arbiter_indexes -
 *	  Determine the unique indexes used to arbitrate speculative insertion.
 *
 * Uses user-supplied inference clause expressions and predicate to match a
 * unique index from those defined and ready on the heap relation (target).
 * An exact match is required on columns/expressions (although they can appear
 * in any order).  However, the predicate given by the user need only restrict
 * insertion to a subset of some part of the table covered by some particular
 * unique index (in particular, a partial unique index) in order to be
 * inferred.
 *
 * The implementation does not consider which B-Tree operator class any
 * particular available unique index attribute uses, unless one was specified
 * in the inference specification. The same is true of collations.  In
 * particular, there is no system dependency on the default operator class for
 * the purposes of inference.  If no opclass (or collation) is specified, then
 * all matching indexes (that may or may not match the default in terms of
 * each attribute opclass/collation) are used for inference.
 *
 * If a named constraint was specified, none of that matching happens: the
 * constraint's index is used, along with any index that is an exact
 * structural equivalent of it.  Such equivalents exist transiently while
 * REINDEX CONCURRENTLY processes the constraint's index, and they must all
 * arbitrate together so that every concurrent session resolves conflicts
 * against the same set of indexes.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn infer_arbiter_indexes(root: *mut PlannerInfo) -> *mut List {
    pg_func!(infer_arbiter_indexes);
    let onconflict: *mut OnConflictExpr = (*(*root).parse).onConflict;

    /* Iteration state */
    let varno: Index;
    let rte: *mut RangeTblEntry;
    let relation: Relation;
    let mut indexRelFromConstraint: Relation = null_mut();
    let mut indexOidFromConstraint: Oid = InvalidOid;
    let indexList: *mut List;
    let mut indexRelList: *mut List = NIL;

    /* Normalized inference attributes and inference expressions: */
    let mut inferAttrs: *mut Bitmapset = null_mut();
    let mut inferElems: *mut List = NIL;

    /* Results */
    let mut results: *mut List = NIL;
    let mut foundValid: bool = false;

    /*
     * Quickly return NIL for ON CONFLICT DO NOTHING without an inference
     * specification or named constraint.  ON CONFLICT DO SELECT/UPDATE
     * statements must always provide one or the other (but parser ought to
     * have caught that already).
     */
    if (*onconflict).arbiterElems == NIL && (*onconflict).constraint == InvalidOid {
        return NIL;
    }

    /*
     * We need not lock the relation since it was already locked, either by
     * the rewriter or when expand_inherited_rtentry() added it to the query's
     * rangetable.
     */
    varno = (*(*root).parse).resultRelation as Index;
    rte = rt_fetch(varno as c_int, (*(*root).parse).rtable);

    relation = table_open((*rte).relid, NoLock);

    /*
     * Build normalized/BMS representation of plain indexed attributes, as
     * well as a separate list of expression items.  This simplifies matching
     * the cataloged definition of indexes.
     */
    foreach_ptr!(
        InferenceElem,
        elem,
        elem__state,
        (*onconflict).arbiterElems,
        {
            let var: *mut Var;
            let attno: c_int;

            /* we cannot also have a constraint name, per grammar */
            Assert!(!OidIsValid((*onconflict).constraint));

            if !IsA((*elem).expr, T_Var) {
                /* If not a plain Var, just shove it in inferElems for now */
                inferElems = lappend(inferElems, (*elem).expr as *mut c_void);
                continue;
            }

            var = (*elem).expr as *mut Var;
            attno = (*var).varattno as c_int;

            if attno == 0 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                    errmsg!("whole row unique index inference specifications are not supported")
                );
            }

            inferAttrs = bms_add_member(inferAttrs, attno - FirstLowInvalidHeapAttributeNumber);
        }
    );

    /*
     * Next, open all the indexes.  We need this list for two things: first,
     * if an ON CONSTRAINT clause was given, and that constraint's index is
     * undergoing REINDEX CONCURRENTLY, then we need to consider all matches
     * for that index.  Second, if an attribute list was specified in the ON
     * CONFLICT clause, we use the list to find the indexes whose attributes
     * match that list.
     */
    indexList = RelationGetIndexList(relation);
    foreach_oid!(indexoid, indexoid__state, indexList, {
        let idxRel: Relation;

        /* obtain the same lock type that the executor will ultimately use */
        idxRel = index_open(indexoid, (*rte).rellockmode);
        indexRelList = lappend(indexRelList, idxRel as *mut c_void);
    });

    /*
     * If a constraint was named in the command, look up its index.  We don't
     * return it immediately because we need some additional sanity checks,
     * and also because we need to include other indexes as arbiters to
     * account for REINDEX CONCURRENTLY processing it.
     */
    if (*onconflict).constraint != InvalidOid {
        /* we cannot also have an explicit list of elements, per grammar */
        Assert!((*onconflict).arbiterElems == NIL);

        indexOidFromConstraint = get_constraint_index((*onconflict).constraint);
        if indexOidFromConstraint == InvalidOid {
            ereport!(
                ERROR,
                errcode(ERRCODE_WRONG_OBJECT_TYPE),
                errmsg!("constraint in ON CONFLICT clause has no associated index")
            );
        }

        /*
         * Find that index in the list, so that candidate indexes can be
         * compared against it below.
         */
        foreach_ptr!(RelationData, idxRel, idxRel__state, indexRelList, {
            if indexOidFromConstraint == RelationGetRelid(idxRel) {
                Assert!((*(*idxRel).rd_index).indisready);
                indexRelFromConstraint = idxRel;
                break;
            }
        });
        if indexRelFromConstraint.is_null() {
            elog!(
                ERROR,
                "could not find index %u of ON CONFLICT constraint",
                indexOidFromConstraint
            );
        }
    }

    /*
     * Using that representation, iterate through the list of indexes on the
     * target relation to find matches.
     */
    foreach_ptr!(RelationData, idxRel, idxRel__state, indexRelList, {
        let idxForm: Form_pg_index;
        let mut indexedAttrs: *mut Bitmapset;
        let mut idxExprs: *mut List;
        let mut idxNonVarExprs: *mut List;
        let mut idxExprItem: *mut ListCell;
        let mut predExprs: *mut List;
        let mut natt: AttrNumber;
        let mut match_: bool;

        /*
         * Extract info from the relation descriptor for the index.
         *
         * Let executor complain about !indimmediate case directly, because
         * enforcement needs to occur there anyway when an inference clause is
         * omitted.
         */
        idxForm = (*idxRel).rd_index;

        /*
         * Ignore indexes that aren't indisready, because we cannot trust
         * their catalog structure yet.  However, if any indexes are marked
         * indisready but not yet indisvalid, we still consider them, because
         * they might turn valid while we're running.  Doing it this way
         * allows a concurrent transaction with a slightly later catalog
         * snapshot infer the same set of indexes, which is critical to
         * prevent spurious 'duplicate key' errors.
         *
         * However, another critical aspect is that a unique index that isn't
         * yet marked indisvalid=true might not be complete yet, meaning it
         * wouldn't detect possible duplicate rows.  In order to prevent false
         * negatives, we require that we include in the set of inferred
         * indexes at least one index that is marked valid.
         */
        if !(*idxForm).indisready {
            continue;
        }

        /*
         * Ignore invalid indexes for partitioned tables.  It's possible that
         * some partitions don't have the index (yet), and then we would not
         * find a match during ExecInitPartitionInfo.
         */
        if (*(*relation).rd_rel).relkind == RELKIND_PARTITIONED_TABLE as c_char
            && !(*idxForm).indisvalid
        {
            continue;
        }

        /*
         * Note that we do not perform a check against indcheckxmin (like e.g.
         * get_relation_info()) here to eliminate candidates, because
         * uniqueness checking only cares about the most recently committed
         * tuple versions.
         */

        /*
         * Look for match for "ON constraint_name" variant, which may not be a
         * unique constraint.  This can only be a constraint name.
         */
        if indexOidFromConstraint == (*idxForm).indexrelid {
            /*
             * ON CONFLICT DO UPDATE and ON CONFLICT DO SELECT are not
             * supported with exclusion constraints.
             */
            if (*idxForm).indisexclusion
                && ((*onconflict).action == ONCONFLICT_UPDATE
                    || (*onconflict).action == ONCONFLICT_SELECT)
            {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_WRONG_OBJECT_TYPE),
                    /* translator: %s is an ON CONFLICT clause */
                    errmsg!(
                        "%s not supported with exclusion constraints",
                        if (*onconflict).action == ONCONFLICT_UPDATE {
                            c"ON CONFLICT DO UPDATE".as_ptr()
                        } else {
                            c"ON CONFLICT DO SELECT".as_ptr()
                        }
                    )
                );
            }

            /* Consider this one a match already */
            results = lappend_oid(results, (*idxForm).indexrelid);
            foundValid |= (*idxForm).indisvalid;
            continue;
        } else if indexOidFromConstraint != InvalidOid {
            /*
             * When a constraint is named, the only other index that may
             * arbitrate is an exact structural equivalents of its index,
             * which exists while REINDEX CONCURRENTLY is processing it.
             */
            if IsIndexCompatibleAsArbiter(indexRelFromConstraint, idxRel) {
                results = lappend_oid(results, (*idxForm).indexrelid);
                foundValid |= (*idxForm).indisvalid;
            }
            continue;
        } else {
            /*
             * Only considering conventional inference at this point (not
             * named constraints), so index under consideration can be
             * immediately skipped if it's not unique.
             */
            if !(*idxForm).indisunique {
                continue;
            }
        }

        /*
         * So-called unique constraints with WITHOUT OVERLAPS are really
         * exclusion constraints, so skip those too.
         */
        if (*idxForm).indisexclusion {
            continue;
        }

        /* Simplify the index expressions the same way arbiterElems were */
        idxExprs = RelationGetIndexExpressions(idxRel);
        if !idxExprs.is_null() {
            if varno != 1 {
                ChangeVarNodes(idxExprs as *mut Node, 1, varno as c_int, 0);
            }

            idxExprs = eval_const_expressions(root, idxExprs as *mut Node) as *mut List;
        }

        /*
         * Build BMS representation of plain index attrs.  An index expression
         * that was simplified to a plain Var is treated as a plain attr too,
         * to match how arbiterElems are classified above.
         */
        indexedAttrs = null_mut();
        idxNonVarExprs = NIL;
        idxExprItem = list_head(idxExprs);
        natt = 0;
        while natt < (*idxForm).indnkeyatts {
            let mut attno: c_int = *(&raw const (*(*idxRel).rd_index).indkey.values)
                .cast::<int16>()
                .offset(natt as isize) as c_int;

            if attno == 0 {
                let idxExpr: *mut Node;

                if idxExprItem.is_null() {
                    elog!(ERROR, "wrong number of index expressions");
                }
                idxExpr = *lfirst(idxExprItem) as *mut Node;
                idxExprItem = lnext(idxExprs, idxExprItem);

                if !IsA(idxExpr, T_Var) || (*(idxExpr as *mut Var)).varattno == 0 {
                    idxNonVarExprs = lappend(idxNonVarExprs, idxExpr as *mut c_void);
                    natt += 1;
                    continue;
                }

                attno = (*(idxExpr as *mut Var)).varattno as c_int;
            }

            indexedAttrs = bms_add_member(indexedAttrs, attno - FirstLowInvalidHeapAttributeNumber);
            natt += 1;
        }

        /* Plain attributes (if any) must match */
        if !bms_equal(indexedAttrs, inferAttrs) {
            continue;
        }

        /* Check the arbiterElems against this index. */
        match_ = true;
        foreach_ptr!(
            InferenceElem,
            elem,
            elem__state,
            (*onconflict).arbiterElems,
            {
                /*
                 * Ensure that collation/opclass aspects of inference expression
                 * element match.  Even though this loop is primarily concerned
                 * with matching expressions, it is a convenient point to check
                 * this for both expressions and ordinary (non-expression)
                 * attributes appearing as inference elements.
                 */
                if !infer_collation_opclass_match(elem, idxRel, idxExprs) {
                    match_ = false;
                    break;
                }

                /*
                 * Plain Vars don't factor into count of expression elements, and
                 * the question of whether or not they satisfy the index
                 * definition has already been considered (they must).
                 */
                if IsA((*elem).expr, T_Var) {
                    continue;
                }

                /*
                 * Might as well avoid redundant check in the rare cases where
                 * infer_collation_opclass_match() is required to do real work.
                 * Otherwise, check that element expression appears in cataloged
                 * index definition.
                 */
                if (*elem).infercollid != InvalidOid
                    || (*elem).inferopclass != InvalidOid
                    || list_member(idxExprs, (*elem).expr as *const c_void)
                {
                    continue;
                }

                match_ = false;
                break;
            }
        );
        if !match_ {
            continue;
        }

        /*
         * Now that all inference elements were matched, ensure that the
         * expression elements from inference clause are not missing any
         * cataloged expressions.  This does the right thing when unique
         * indexes redundantly repeat the same attribute, or if attributes
         * redundantly appear multiple times within an inference clause.
         */
        if list_difference(idxNonVarExprs, inferElems) != NIL {
            continue;
        }

        predExprs = RelationGetIndexPredicate(idxRel);
        if !predExprs.is_null() {
            if varno != 1 {
                ChangeVarNodes(predExprs as *mut Node, 1, varno as c_int, 0);
            }

            predExprs = eval_const_expressions(root, make_ands_explicit(predExprs) as *mut Node)
                as *mut List;
            predExprs = make_ands_implicit(predExprs as *mut Expr);
        }

        /*
         * If it's a partial index, its predicate must be implied by the ON
         * CONFLICT's WHERE clause.
         */
        if !predicate_implied_by(predExprs, (*onconflict).arbiterWhere as *mut List, false) {
            continue;
        }

        /* All good -- consider this index a match */
        results = lappend_oid(results, (*idxForm).indexrelid);
        foundValid |= (*idxForm).indisvalid;
    });

    /* Close all indexes */
    foreach_ptr!(RelationData, idxRel, idxRel__state, indexRelList, {
        index_close(idxRel, NoLock);
    });

    list_free(indexList);
    list_free(indexRelList);
    table_close(relation, NoLock);

    /* We require at least one indisvalid index */
    if results == NIL || !foundValid {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_COLUMN_REFERENCE),
            errmsg!(
                "there is no unique or exclusion constraint matching the ON CONFLICT specification"
            )
        );
    }

    results
}

/*
 * infer_collation_opclass_match - ensure infer element opclass/collation match
 *
 * Given unique index inference element from inference specification, if
 * collation was specified, or if opclass was specified, verify that there is
 * at least one matching indexed attribute (occasionally, there may be more).
 * Skip this in the common case where inference specification does not include
 * collation or opclass (instead matching everything, regardless of cataloged
 * collation/opclass of indexed attribute).
 *
 * At least historically, Postgres has not offered collations or opclasses
 * with alternative-to-default notions of equality, so these additional
 * criteria should only be required infrequently.  XXX That is no longer
 * true: nondeterministic collations, supported since PostgreSQL 12, do
 * equate values that the default notion of equality keeps distinct.
 *
 * Don't give up immediately when an inference element matches some attribute
 * cataloged as indexed but not matching additional opclass/collation
 * criteria.  This is done so that the implementation is as forgiving as
 * possible of redundancy within cataloged index attributes (or, less
 * usefully, within inference specification elements).  If collations actually
 * differ between apparently redundantly indexed attributes (redundant within
 * or across indexes), then there really is no redundancy as such.
 *
 * Note that if an inference element specifies an opclass and a collation at
 * once, both must match in at least one particular attribute within index
 * catalog definition in order for that inference element to be considered
 * inferred/satisfied.
 */
unsafe fn infer_collation_opclass_match(
    elem: *mut InferenceElem,
    idxRel: Relation,
    idxExprs: *mut List,
) -> bool {
    let mut natt: AttrNumber;
    let mut inferopfamily: Oid = InvalidOid; /* OID of opclass opfamily */
    let mut inferopcinputtype: Oid = InvalidOid; /* OID of opclass input type */
    let mut nplain: c_int = 0; /* # plain attrs observed */

    /*
     * If inference specification element lacks collation/opclass, then no
     * need to check for exact match.
     */
    if (*elem).infercollid == InvalidOid && (*elem).inferopclass == InvalidOid {
        return true;
    }

    /*
     * Lookup opfamily and input type, for matching indexes
     */
    if (*elem).inferopclass != 0 {
        inferopfamily = get_opclass_family((*elem).inferopclass);
        inferopcinputtype = get_opclass_input_type((*elem).inferopclass);
    }

    natt = 1;
    while natt as c_int <= (*(*idxRel).rd_att).natts {
        let opfamily: Oid = *(*idxRel).rd_opfamily.offset((natt as c_int - 1) as isize);
        let opcinputtype: Oid = *(*idxRel).rd_opcintype.offset((natt as c_int - 1) as isize);
        let collation: Oid = *(*idxRel)
            .rd_indcollation
            .offset((natt as c_int - 1) as isize);
        let attno: c_int = *(&raw const (*(*idxRel).rd_index).indkey.values)
            .cast::<int16>()
            .offset((natt as c_int - 1) as isize) as c_int;

        if attno != 0 {
            nplain += 1;
        }

        if (*elem).inferopclass != InvalidOid
            && (inferopfamily != opfamily || inferopcinputtype != opcinputtype)
        {
            /* Attribute needed to match opclass, but didn't */
            natt += 1;
            continue;
        }

        if (*elem).infercollid != InvalidOid && (*elem).infercollid != collation {
            /* Attribute needed to match collation, but didn't */
            natt += 1;
            continue;
        }

        /* If one matching index att found, good enough -- return true */
        if attno != 0 {
            if IsA((*elem).expr, T_Var) && (*((*elem).expr as *mut Var)).varattno as c_int == attno
            {
                return true;
            }
        } else {
            let nattExpr: *mut Node = list_nth(idxExprs, (natt as c_int - 1) - nplain) as *mut Node;

            /*
             * Note that unlike routines like match_index_to_operand() we
             * don't need to care about RelabelType.  Neither the index
             * definition nor the inference clause should contain them.
             */
            if equal((*elem).expr as *const c_void, nattExpr as *const c_void) {
                return true;
            }
        }
        natt += 1;
    }

    false
}

/*
 * estimate_rel_size - estimate # pages and # tuples in a table or index
 *
 * We also estimate the fraction of the pages that are marked all-visible in
 * the visibility map, for use in estimation of index-only scans.
 *
 * If attr_widths isn't NULL, it points to the zero-index entry of the
 * relation's attr_widths[] cache; we fill this in if we have need to compute
 * the attribute widths for estimation purposes.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn estimate_rel_size(
    rel: Relation,
    attr_widths: *mut int32,
    pages: *mut BlockNumber,
    tuples: *mut f64,
    allvisfrac: *mut f64,
) {
    let mut curpages: BlockNumber;
    let mut relpages: BlockNumber;
    let reltuples: f64;
    let relallvisible: BlockNumber;
    let density: f64;

    if RELKIND_HAS_TABLE_AM((*(*rel).rd_rel).relkind) {
        table_relation_estimate_size(rel, attr_widths, pages, tuples, allvisfrac);
    } else if (*(*rel).rd_rel).relkind == RELKIND_INDEX as c_char {
        /*
         * XXX: It'd probably be good to move this into a callback, individual
         * index types e.g. know if they have a metapage.
         */

        /* it has storage, ok to call the smgr */
        curpages = RelationGetNumberOfBlocks(rel);

        /* report estimated # pages */
        *pages = curpages;
        /* quick exit if rel is clearly empty */
        if curpages == 0 {
            *tuples = 0.0;
            *allvisfrac = 0.0;
            return;
        }

        /* coerce values in pg_class to more desirable types */
        relpages = (*(*rel).rd_rel).relpages as BlockNumber;
        reltuples = (*(*rel).rd_rel).reltuples as f64;
        relallvisible = (*(*rel).rd_rel).relallvisible as BlockNumber;

        /*
         * Discount the metapage while estimating the number of tuples. This
         * is a kluge because it assumes more than it ought to about index
         * structure.  Currently it's OK for btree, hash, and GIN indexes but
         * suspect for GiST indexes.
         */
        if relpages > 0 {
            /* curpages is not 0 here: the quick exit above saw to that */
            curpages -= 1;
            relpages -= 1;
        }

        /* estimate number of tuples from previous tuple density */
        if reltuples >= 0.0 && relpages > 0 {
            density = reltuples / relpages as f64;
        } else {
            /*
             * If we have no data because the relation was never vacuumed,
             * estimate tuple width from attribute datatypes.  We assume here
             * that the pages are completely full, which is OK for tables
             * (since they've presumably not been VACUUMed yet) but is
             * probably an overestimate for indexes.  Fortunately
             * get_relation_info() can clamp the overestimate to the parent
             * table's size.
             *
             * Note: this code intentionally disregards alignment
             * considerations, because (a) that would be gilding the lily
             * considering how crude the estimate is, and (b) it creates
             * platform dependencies in the default plans which are kind of a
             * headache for regression testing.
             *
             * XXX: Should this logic be more index specific?
             */
            let mut tuple_width: int32;

            tuple_width = get_rel_data_width(rel, attr_widths);
            tuple_width =
                (tuple_width as usize).wrapping_add(MAXALIGN(SizeofHeapTupleHeader)) as int32;
            tuple_width = (tuple_width as usize).wrapping_add(size_of::<ItemIdData>()) as int32;
            /* note: integer division is intentional here */
            /*
             * Computed in size_t, as in the C.  tuple_width is at least the
             * two sizes just added to a width that clamp_width_est() keeps
             * between 0 and MaxAllocSize, so the divisor is not zero.
             */
            density = (((BLCKSZ as usize) - SizeOfPageHeaderData) / (tuple_width as usize)) as f64;
        }
        *tuples = rint(density * curpages as f64);

        /*
         * We use relallvisible as-is, rather than scaling it up like we do
         * for the pages and tuples counts, on the theory that any pages added
         * since the last VACUUM are most likely not marked all-visible.  But
         * costsize.c wants it converted to a fraction.
         */
        /* the C's "curpages <= 0": curpages is unsigned */
        if relallvisible == 0 || curpages == 0 {
            *allvisfrac = 0.0;
        } else if relallvisible as f64 >= curpages as f64 {
            *allvisfrac = 1.0;
        } else {
            *allvisfrac = relallvisible as f64 / curpages as f64;
        }
    } else {
        /*
         * Just use whatever's in pg_class.  This covers foreign tables,
         * sequences, and also relkinds without storage (shouldn't get here?);
         * see initializations in AddNewRelationTuple().  Note that FDW must
         * cope if reltuples is -1!
         */
        *pages = (*(*rel).rd_rel).relpages as BlockNumber;
        *tuples = (*(*rel).rd_rel).reltuples as f64;
        *allvisfrac = 0.0;
    }
}

/*
 * get_rel_data_width
 *
 * Estimate the average width of (the data part of) the relation's tuples.
 *
 * If attr_widths isn't NULL, it points to the zero-index entry of the
 * relation's attr_widths[] cache; use and update that cache as appropriate.
 *
 * Currently we ignore dropped columns.  Ideally those should be included
 * in the result, but we haven't got any way to get info about them; and
 * since they might be mostly NULLs, treating them as zero-width is not
 * necessarily the wrong thing anyway.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_rel_data_width(rel: Relation, attr_widths: *mut int32) -> int32 {
    let mut tuple_width: int64 = 0;
    let mut i: c_int;

    i = 1;
    while i <= RelationGetNumberOfAttributes(rel) as c_int {
        let att: Form_pg_attribute = TupleDescAttr((*rel).rd_att, i - 1);
        let mut item_width: int32;

        if (*att).attisdropped {
            i += 1;
            continue;
        }

        /* use previously cached data, if any */
        if !attr_widths.is_null() && *attr_widths.offset(i as isize) > 0 {
            tuple_width = tuple_width.wrapping_add(*attr_widths.offset(i as isize) as int64);
            i += 1;
            continue;
        }

        /* This should match set_rel_width() in costsize.c */
        item_width = get_attavgwidth(RelationGetRelid(rel), i as AttrNumber);
        if item_width <= 0 {
            item_width = get_typavgwidth((*att).atttypid, (*att).atttypmod);
            Assert!(item_width > 0);
        }
        if !attr_widths.is_null() {
            *attr_widths.offset(i as isize) = item_width;
        }
        tuple_width = tuple_width.wrapping_add(item_width as int64);
        i += 1;
    }

    clamp_width_est(tuple_width)
}

/*
 * get_relation_data_width
 *
 * External API for get_rel_data_width: same behavior except we have to
 * open the relcache entry.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_relation_data_width(relid: Oid, attr_widths: *mut int32) -> int32 {
    let result: int32;
    let relation: Relation;

    /* As above, assume relation is already locked */
    relation = table_open(relid, NoLock);

    result = get_rel_data_width(relation, attr_widths);

    table_close(relation, NoLock);

    result
}

/*
 * get_relation_constraints
 *
 * Retrieve the applicable constraint expressions of the given relation.
 * Only constraints that have been validated are considered.
 *
 * Returns a List (possibly empty) of constraint expressions.  Each one
 * has been canonicalized, and its Vars are changed to have the varno
 * indicated by rel->relid.  This allows the expressions to be easily
 * compared to expressions taken from WHERE.
 *
 * If include_noinherit is true, it's okay to include constraints that
 * are marked NO INHERIT.
 *
 * If include_notnull is true, "col IS NOT NULL" expressions are generated
 * and added to the result for each column that's marked attnotnull.
 *
 * If include_partition is true, and the relation is a partition,
 * also include the partitioning constraints.
 *
 * Note: at present this is invoked at most once per relation per planner
 * run, and in many cases it won't be invoked at all, so there seems no
 * point in caching the data in RelOptInfo.
 */
unsafe fn get_relation_constraints(
    root: *mut PlannerInfo,
    relationObjectId: Oid,
    rel: *mut RelOptInfo,
    include_noinherit: bool,
    include_notnull: bool,
    include_partition: bool,
) -> *mut List {
    let mut result: *mut List = NIL;
    let varno: Index = (*rel).relid;
    let relation: Relation;
    let constr: *mut TupleConstr;

    /*
     * We assume the relation has already been safely locked.
     */
    relation = table_open(relationObjectId, NoLock);

    constr = (*(*relation).rd_att).constr;
    if !constr.is_null() {
        let num_check: c_int = (*constr).num_check as c_int;
        let mut i: c_int;

        i = 0;
        while i < num_check {
            let mut cexpr: *mut Node;

            /*
             * If this constraint hasn't been fully validated yet, we must
             * ignore it here.
             */
            if !(*(*constr).check.offset(i as isize)).ccvalid {
                i += 1;
                continue;
            }

            /*
             * NOT ENFORCED constraints are always marked as invalid, which
             * should have been ignored.
             */
            Assert!((*(*constr).check.offset(i as isize)).ccenforced);

            /*
             * Also ignore if NO INHERIT and we weren't told that that's safe.
             */
            if (*(*constr).check.offset(i as isize)).ccnoinherit && !include_noinherit {
                i += 1;
                continue;
            }

            cexpr = stringToNode((*(*constr).check.offset(i as isize)).ccbin) as *mut Node;

            /*
             * Fix Vars to have the desired varno.  This must be done before
             * const-simplification because eval_const_expressions reduces
             * NullTest for Vars based on varno.
             */
            if varno != 1 {
                ChangeVarNodes(cexpr, 1, varno as c_int, 0);
            }

            /*
             * Run each expression through const-simplification and
             * canonicalization.  This is not just an optimization, but is
             * necessary, because we will be comparing it to
             * similarly-processed qual clauses, and may fail to detect valid
             * matches without this.  This must match the processing done to
             * qual clauses in preprocess_expression()!  (We can skip the
             * stuff involving subqueries, however, since we don't allow any
             * in check constraints.)
             */
            cexpr = eval_const_expressions(root, cexpr);

            cexpr = canonicalize_qual(cexpr as *mut Expr, true) as *mut Node;

            /*
             * Finally, convert to implicit-AND format (that is, a List) and
             * append the resulting item(s) to our output list.
             */
            result = list_concat(result, make_ands_implicit(cexpr as *mut Expr));
            i += 1;
        }

        /* Add NOT NULL constraints in expression form, if requested */
        if include_notnull && (*constr).has_not_null {
            let natts: c_int = (*(*relation).rd_att).natts;

            i = 1;
            while i <= natts {
                let att: *mut CompactAttribute = TupleDescCompactAttr((*relation).rd_att, i - 1);

                if (*att).attnullability == ATTNULLABLE_VALID as c_char
                    && !CompactAttribute::attisdropped_raw(att)
                {
                    let wholeatt: Form_pg_attribute = TupleDescAttr((*relation).rd_att, i - 1);
                    let ntest: *mut NullTest = makeNode::<NullTest>(T_NullTest);

                    (*ntest).arg = makeVar(
                        varno as c_int,
                        i as AttrNumber,
                        (*wholeatt).atttypid,
                        (*wholeatt).atttypmod,
                        (*wholeatt).attcollation,
                        0,
                    ) as *mut Expr;
                    (*ntest).nulltesttype = IS_NOT_NULL;

                    /*
                     * argisrow=false is correct even for a composite column,
                     * because attnotnull does not represent a SQL-spec IS NOT
                     * NULL test in such a case, just IS DISTINCT FROM NULL.
                     */
                    (*ntest).argisrow = false;
                    (*ntest).location = -1;
                    result = lappend(result, ntest as *mut c_void);
                }
                i += 1;
            }
        }
    }

    /*
     * Add partitioning constraints, if requested.
     */
    if include_partition && (*(*relation).rd_rel).relispartition {
        /* make sure rel->partition_qual is set */
        set_baserel_partition_constraint(relation, rel);
        result = list_concat(result, (*rel).partition_qual);
    }

    /*
     * Expand virtual generated columns in the constraint expressions.
     */
    if !result.is_null() {
        result = expand_generated_columns_in_expr(result as *mut Node, relation, varno as c_int)
            as *mut List;
    }

    table_close(relation, NoLock);

    result
}

/*
 * Try loading data for the statistics object.
 *
 * We don't know if the data (specified by statOid and inh value) exist.
 * The result is stored in stainfos list.
 */
unsafe fn get_relation_statistics_worker(
    stainfos: *mut *mut List,
    rel: *mut RelOptInfo,
    statOid: Oid,
    inh: bool,
    keys: *mut Bitmapset,
    exprs: *mut List,
) {
    let dataForm: Form_pg_statistic_ext_data;
    let dtup: HeapTuple;

    dtup = SearchSysCache2(
        STATEXTDATASTXOID,
        ObjectIdGetDatum(statOid),
        BoolGetDatum(inh),
    );
    if !HeapTupleIsValid(dtup) {
        return;
    }

    dataForm = GETSTRUCT(dtup) as Form_pg_statistic_ext_data;

    /* add one StatisticExtInfo for each kind built */
    if statext_is_kind_built(dtup, STATS_EXT_NDISTINCT as c_char) {
        let info: *mut StatisticExtInfo = makeNode::<StatisticExtInfo>(T_StatisticExtInfo);

        (*info).statOid = statOid;
        (*info).inherit = (*dataForm).stxdinherit;
        (*info).rel = rel;
        (*info).kind = STATS_EXT_NDISTINCT as c_char;
        (*info).keys = bms_copy(keys);
        (*info).exprs = exprs;

        *stainfos = lappend(*stainfos, info as *mut c_void);
    }

    if statext_is_kind_built(dtup, STATS_EXT_DEPENDENCIES as c_char) {
        let info: *mut StatisticExtInfo = makeNode::<StatisticExtInfo>(T_StatisticExtInfo);

        (*info).statOid = statOid;
        (*info).inherit = (*dataForm).stxdinherit;
        (*info).rel = rel;
        (*info).kind = STATS_EXT_DEPENDENCIES as c_char;
        (*info).keys = bms_copy(keys);
        (*info).exprs = exprs;

        *stainfos = lappend(*stainfos, info as *mut c_void);
    }

    if statext_is_kind_built(dtup, STATS_EXT_MCV as c_char) {
        let info: *mut StatisticExtInfo = makeNode::<StatisticExtInfo>(T_StatisticExtInfo);

        (*info).statOid = statOid;
        (*info).inherit = (*dataForm).stxdinherit;
        (*info).rel = rel;
        (*info).kind = STATS_EXT_MCV as c_char;
        (*info).keys = bms_copy(keys);
        (*info).exprs = exprs;

        *stainfos = lappend(*stainfos, info as *mut c_void);
    }

    if statext_is_kind_built(dtup, STATS_EXT_EXPRESSIONS as c_char) {
        let info: *mut StatisticExtInfo = makeNode::<StatisticExtInfo>(T_StatisticExtInfo);

        (*info).statOid = statOid;
        (*info).inherit = (*dataForm).stxdinherit;
        (*info).rel = rel;
        (*info).kind = STATS_EXT_EXPRESSIONS as c_char;
        (*info).keys = bms_copy(keys);
        (*info).exprs = exprs;

        *stainfos = lappend(*stainfos, info as *mut c_void);
    }

    ReleaseSysCache(dtup);
}

/*
 * get_relation_statistics
 *		Retrieve extended statistics defined on the table.
 *
 * Returns a List (possibly empty) of StatisticExtInfo objects describing
 * the statistics.  Note that this doesn't load the actual statistics data,
 * just the identifying metadata.  Only stats actually built are considered.
 */
unsafe fn get_relation_statistics(
    root: *mut PlannerInfo,
    rel: *mut RelOptInfo,
    relation: Relation,
) -> *mut List {
    pg_func!(get_relation_statistics);
    let varno: Index = (*rel).relid;
    let statoidlist: *mut List;
    let mut stainfos: *mut List = NIL;
    let mut l: *mut ListCell;

    statoidlist = RelationGetStatExtList(relation);

    foreach!(l, statoidlist, {
        let statOid: Oid = lfirst_oid(l);
        let staForm: Form_pg_statistic_ext;
        let htup: HeapTuple;
        let mut keys: *mut Bitmapset = null_mut();
        let mut exprs: *mut List = NIL;
        let mut i: c_int;

        htup = SearchSysCache1(STATEXTOID, ObjectIdGetDatum(statOid));
        if !HeapTupleIsValid(htup) {
            elog!(
                ERROR,
                "cache lookup failed for statistics object %u",
                statOid
            );
        }
        staForm = GETSTRUCT(htup) as Form_pg_statistic_ext;

        /*
         * First, build the array of columns covered.  This is ultimately
         * wasted if no stats within the object have actually been built, but
         * it doesn't seem worth troubling over that case.
         */
        i = 0;
        while i < (*staForm).stxkeys.dim1 {
            keys = bms_add_member(
                keys,
                *(&raw const (*staForm).stxkeys.values)
                    .cast::<int16>()
                    .offset(i as isize) as c_int,
            );
            i += 1;
        }

        /*
         * Preprocess expressions (if any). We read the expressions, fix the
         * varnos, and run them through eval_const_expressions.
         *
         * XXX We don't know yet if there are any data for this stats object,
         * with either stxdinherit value. But it's reasonable to assume there
         * is at least one of those, possibly both. So it's better to process
         * keys and expressions here.
         */
        {
            let mut isnull: bool = false;
            let datum: Datum;

            /* decode expression (if any) */
            datum = SysCacheGetAttr(
                STATEXTOID,
                htup,
                Anum_pg_statistic_ext_stxexprs as AttrNumber,
                &raw mut isnull,
            );

            if !isnull {
                let exprsString: *mut c_char;

                exprsString = TextDatumGetCString(datum);
                exprs = stringToNode(exprsString) as *mut List;
                pfree(exprsString as *mut c_void);

                /* Expand virtual generated columns in the expressions */
                exprs =
                    expand_generated_columns_in_expr(exprs as *mut Node, relation, 1) as *mut List;

                /*
                 * Modify the copies we obtain from the relcache to have the
                 * correct varno for the parent relation, so that they match
                 * up correctly against qual clauses.
                 *
                 * This must be done before const-simplification because
                 * eval_const_expressions reduces NullTest for Vars based on
                 * varno.
                 */
                if varno != 1 {
                    ChangeVarNodes(exprs as *mut Node, 1, varno as c_int, 0);
                }

                /*
                 * Run the expressions through eval_const_expressions. This is
                 * not just an optimization, but is necessary, because the
                 * planner will be comparing them to similarly-processed qual
                 * clauses, and may fail to detect valid matches without this.
                 * We must not use canonicalize_qual, however, since these
                 * aren't qual expressions.
                 */
                exprs = eval_const_expressions(root, exprs as *mut Node) as *mut List;

                /* May as well fix opfuncids too */
                fix_opfuncids(exprs as *mut Node);
            }
        }

        /* extract statistics for possible values of stxdinherit flag */

        get_relation_statistics_worker(&raw mut stainfos, rel, statOid, true, keys, exprs);

        get_relation_statistics_worker(&raw mut stainfos, rel, statOid, false, keys, exprs);

        ReleaseSysCache(htup);
        bms_free(keys);
    });

    list_free(statoidlist);

    stainfos
}

/*
 * relation_excluded_by_constraints
 *
 * Detect whether the relation need not be scanned because it has either
 * self-inconsistent restrictions, or restrictions inconsistent with the
 * relation's applicable constraints.
 *
 * Note: this examines only rel->relid, rel->reloptkind, and
 * rel->baserestrictinfo; therefore it can be called before filling in
 * other fields of the RelOptInfo.
 */
#[allow(clippy::needless_bool)] /* as the C has it */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn relation_excluded_by_constraints(
    root: *mut PlannerInfo,
    rel: *mut RelOptInfo,
    rte: *mut RangeTblEntry,
) -> bool {
    let include_noinherit: bool;
    let include_notnull: bool;
    let mut include_partition: bool = false;
    let mut safe_restrictions: *mut List;
    let constraint_pred: *mut List;
    let mut safe_constraints: *mut List;
    let mut lc: *mut ListCell;

    /* As of now, constraint exclusion works only with simple relations. */
    Assert!(IS_SIMPLE_REL(rel));

    /*
     * If there are no base restriction clauses, we have no hope of proving
     * anything below, so fall out quickly.
     */
    if (*rel).baserestrictinfo == NIL {
        return false;
    }

    /*
     * Regardless of the setting of constraint_exclusion, detect
     * constant-FALSE-or-NULL restriction clauses.  Although const-folding
     * will reduce "anything AND FALSE" to just "FALSE", the baserestrictinfo
     * list can still have other members besides the FALSE constant, due to
     * qual pushdown and other mechanisms; so check them all.  This doesn't
     * fire very often, but it seems cheap enough to be worth doing anyway.
     * (Without this, we'd miss some optimizations that 9.5 and earlier found
     * via much more roundabout methods.)
     */
    foreach!(lc, (*rel).baserestrictinfo, {
        let rinfo: *mut RestrictInfo = *lfirst(lc) as *mut RestrictInfo;
        let clause: *mut Expr = (*rinfo).clause;

        if !clause.is_null()
            && IsA(clause, T_Const)
            && ((*(clause as *mut Const)).constisnull
                || !DatumGetBool((*(clause as *mut Const)).constvalue))
        {
            return true;
        }
    });

    /*
     * Skip further tests, depending on constraint_exclusion.
     */
    'switch: {
        match constraint_exclusion as ConstraintExclusionType {
            CONSTRAINT_EXCLUSION_OFF => {
                /* In 'off' mode, never make any further tests */
                return false;
            }

            CONSTRAINT_EXCLUSION_PARTITION => {
                /*
                 * When constraint_exclusion is set to 'partition' we only handle
                 * appendrel members.  Partition pruning has already been applied,
                 * so there is no need to consider the rel's partition constraints
                 * here.
                 */
                if (*rel).reloptkind == RELOPT_OTHER_MEMBER_REL {
                    break 'switch; /* appendrel member, so process it */
                }
                return false;
            }

            CONSTRAINT_EXCLUSION_ON => {
                /*
                 * In 'on' mode, always apply constraint exclusion.  If we are
                 * considering a baserel that is a partition (i.e., it was
                 * directly named rather than expanded from a parent table), then
                 * its partition constraints haven't been considered yet, so
                 * include them in the processing here.
                 */
                if (*rel).reloptkind == RELOPT_BASEREL {
                    include_partition = true;
                }
                break 'switch; /* always try to exclude */
            }

            /* the C's switch has no default: any other value does nothing */
            _ => {}
        }
    }

    /*
     * Check for self-contradictory restriction clauses.  We dare not make
     * deductions with non-immutable functions, but any immutable clauses that
     * are self-contradictory allow us to conclude the scan is unnecessary.
     *
     * Note: strip off RestrictInfo because predicate_refuted_by() isn't
     * expecting to see any in its predicate argument.
     */
    safe_restrictions = NIL;
    foreach!(lc, (*rel).baserestrictinfo, {
        let rinfo: *mut RestrictInfo = *lfirst(lc) as *mut RestrictInfo;

        if !contain_mutable_functions((*rinfo).clause as *mut Node) {
            safe_restrictions = lappend(safe_restrictions, (*rinfo).clause as *mut c_void);
        }
    });

    /*
     * We can use weak refutation here, since we're comparing restriction
     * clauses with restriction clauses.
     */
    if predicate_refuted_by(safe_restrictions, safe_restrictions, true) {
        return true;
    }

    /*
     * Only plain relations have constraints, so stop here for other rtekinds.
     */
    if (*rte).rtekind != RTE_RELATION {
        return false;
    }

    /*
     * If we are scanning just this table, we can use NO INHERIT constraints,
     * but not if we're scanning its children too.  (Note that partitioned
     * tables should never have NO INHERIT constraints; but it's not necessary
     * for us to assume that here.)
     */
    include_noinherit = !(*rte).inh;

    /*
     * Currently, attnotnull constraints must be treated as NO INHERIT unless
     * this is a partitioned table.  In future we might track their
     * inheritance status more accurately, allowing this to be refined.
     *
     * XXX do we need/want to change this?
     */
    include_notnull = !(*rte).inh || (*rte).relkind == RELKIND_PARTITIONED_TABLE as c_char;

    /*
     * Fetch the appropriate set of constraint expressions.
     */
    constraint_pred = get_relation_constraints(
        root,
        (*rte).relid,
        rel,
        include_noinherit,
        include_notnull,
        include_partition,
    );

    /*
     * We do not currently enforce that CHECK constraints contain only
     * immutable functions, so it's necessary to check here. We daren't draw
     * conclusions from plan-time evaluation of non-immutable functions. Since
     * they're ANDed, we can just ignore any mutable constraints in the list,
     * and reason about the rest.
     */
    safe_constraints = NIL;
    foreach!(lc, constraint_pred, {
        let pred: *mut Node = *lfirst(lc) as *mut Node;

        if !contain_mutable_functions(pred) {
            safe_constraints = lappend(safe_constraints, pred as *mut c_void);
        }
    });

    /*
     * The constraints are effectively ANDed together, so we can just try to
     * refute the entire collection at once.  This may allow us to make proofs
     * that would fail if we took them individually.
     *
     * Note: we use rel->baserestrictinfo, not safe_restrictions as might seem
     * an obvious optimization.  Some of the clauses might be OR clauses that
     * have volatile and nonvolatile subclauses, and it's OK to make
     * deductions with the nonvolatile parts.
     *
     * We need strong refutation because we have to prove that the constraints
     * would yield false, not just NULL.
     */
    if predicate_refuted_by(safe_constraints, (*rel).baserestrictinfo, false) {
        return true;
    }

    false
}

/*
 * build_physical_tlist
 *
 * Build a targetlist consisting of exactly the relation's user attributes,
 * in order.  The executor can special-case such tlists to avoid a projection
 * step at runtime, so we use such tlists preferentially for scan nodes.
 *
 * Exception: if there are any dropped or missing columns, we punt and return
 * NIL.  Ideally we would like to handle these cases too.  However this
 * creates problems for ExecTypeFromTL, which may be asked to build a tupdesc
 * for a tlist that includes vars of no-longer-existent types.  In theory we
 * could dig out the required info from the pg_attribute entries of the
 * relation, but that data is not readily available to ExecTypeFromTL.
 * For now, we don't apply the physical-tlist optimization when there are
 * dropped cols.
 *
 * We also support building a "physical" tlist for subqueries, functions,
 * values lists, table expressions, and CTEs, since the same optimization can
 * occur in SubqueryScan, FunctionScan, ValuesScan, CteScan, TableFunc,
 * NamedTuplestoreScan, and WorkTableScan nodes.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn build_physical_tlist(
    root: *mut PlannerInfo,
    rel: *mut RelOptInfo,
) -> *mut List {
    pg_func!(build_physical_tlist);
    let mut tlist: *mut List = NIL;
    let varno: Index = (*rel).relid;
    let rte: *mut RangeTblEntry = planner_rt_fetch(varno, root);
    let relation: Relation;
    let subquery: *mut Query;
    let mut var: *mut Var;
    let mut l: *mut ListCell;
    let mut attrno: c_int;
    let numattrs: c_int;
    let mut colvars: *mut List = null_mut();

    match (*rte).rtekind {
        RTE_RELATION => {
            /* Assume we already have adequate lock */
            relation = table_open((*rte).relid, NoLock);

            numattrs = RelationGetNumberOfAttributes(relation) as c_int;
            attrno = 1;
            while attrno <= numattrs {
                let att_tup: Form_pg_attribute = TupleDescAttr((*relation).rd_att, attrno - 1);

                if (*att_tup).attisdropped || (*att_tup).atthasmissing {
                    /* found a dropped or missing col, so punt */
                    tlist = NIL;
                    break;
                }

                var = makeVar(
                    varno as c_int,
                    attrno as AttrNumber,
                    (*att_tup).atttypid,
                    (*att_tup).atttypmod,
                    (*att_tup).attcollation,
                    0,
                );

                tlist = lappend(
                    tlist,
                    makeTargetEntry(var as *mut Expr, attrno as AttrNumber, null_mut(), false)
                        as *mut c_void,
                );
                attrno += 1;
            }

            table_close(relation, NoLock);
        }

        RTE_SUBQUERY => {
            subquery = (*rte).subquery;
            foreach!(l, (*subquery).targetList, {
                let tle: *mut TargetEntry = *lfirst(l) as *mut TargetEntry;

                /*
                 * A resjunk column of the subquery can be reflected as
                 * resjunk in the physical tlist; we need not punt.
                 */
                var = makeVarFromTargetEntry(varno as c_int, tle);

                tlist = lappend(
                    tlist,
                    makeTargetEntry(var as *mut Expr, (*tle).resno, null_mut(), (*tle).resjunk)
                        as *mut c_void,
                );
            });
        }

        RTE_FUNCTION | RTE_TABLEFUNC | RTE_VALUES | RTE_CTE | RTE_NAMEDTUPLESTORE | RTE_RESULT => {
            /* Not all of these can have dropped cols, but share code anyway */
            expandRTE(
                rte,
                varno as c_int,
                0,
                VAR_RETURNING_DEFAULT,
                -1,
                true, /* include dropped */
                null_mut(),
                &raw mut colvars,
            );
            foreach!(l, colvars, {
                var = *lfirst(l) as *mut Var;

                /*
                 * A non-Var in expandRTE's output means a dropped column;
                 * must punt.
                 */
                if !IsA(var, T_Var) {
                    tlist = NIL;
                    break;
                }

                tlist = lappend(
                    tlist,
                    makeTargetEntry(var as *mut Expr, (*var).varattno, null_mut(), false)
                        as *mut c_void,
                );
            });
        }

        _ => {
            /* caller error */
            elog!(
                ERROR,
                "unsupported RTE kind %d in build_physical_tlist",
                (*rte).rtekind as c_int
            );
        }
    }

    tlist
}

/*
 * build_index_tlist
 *
 * Build a targetlist representing the columns of the specified index.
 * Each column is represented by a Var for the corresponding base-relation
 * column, or an expression in base-relation Vars, as appropriate.
 *
 * There are never any dropped columns in indexes, so unlike
 * build_physical_tlist, we need no failure case.
 */
#[allow(unused_variables)] /* root is unused, as in the C */
unsafe fn build_index_tlist(
    root: *mut PlannerInfo,
    index: *mut IndexOptInfo,
    heapRelation: Relation,
) -> *mut List {
    pg_func!(build_index_tlist);
    let mut tlist: *mut List = NIL;
    let varno: Index = (*(*index).rel).relid;
    let mut indexpr_item: *mut ListCell;
    let mut i: c_int;

    indexpr_item = list_head((*index).indexprs);
    i = 0;
    while i < (*index).ncolumns {
        let indexkey: c_int = *(*index).indexkeys.offset(i as isize);
        let indexvar: *mut Expr;

        if indexkey != 0 {
            /* simple column */
            let att_tup: *const FormData_pg_attribute;

            if indexkey < 0 {
                att_tup = SystemAttributeDefinition(indexkey as AttrNumber);
            } else {
                att_tup = TupleDescAttr((*heapRelation).rd_att, indexkey - 1);
            }

            indexvar = makeVar(
                varno as c_int,
                indexkey as AttrNumber,
                (*att_tup).atttypid,
                (*att_tup).atttypmod,
                (*att_tup).attcollation,
                0,
            ) as *mut Expr;
        } else {
            /* expression column */
            if indexpr_item.is_null() {
                elog!(ERROR, "wrong number of index expressions");
            }
            indexvar = *lfirst(indexpr_item) as *mut Expr;
            indexpr_item = lnext((*index).indexprs, indexpr_item);
        }

        tlist = lappend(
            tlist,
            makeTargetEntry(indexvar, (i + 1) as AttrNumber, null_mut(), false) as *mut c_void,
        );
        i += 1;
    }
    if !indexpr_item.is_null() {
        elog!(ERROR, "wrong number of index expressions");
    }

    tlist
}

/*
 * restriction_selectivity
 *
 * Returns the selectivity of a specified restriction operator clause.
 * This code executes registered procedures stored in the
 * operator relation, by calling the function manager.
 *
 * See clause_selectivity() for the meaning of the additional parameters.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn restriction_selectivity(
    root: *mut PlannerInfo,
    operatorid: Oid,
    args: *mut List,
    inputcollid: Oid,
    varRelid: c_int,
) -> Selectivity {
    pg_func!(restriction_selectivity);
    let oprrest: RegProcedure = get_oprrest(operatorid);
    let result: float8;

    /*
     * if the oprrest procedure is missing for whatever reason, use a
     * selectivity of 0.5
     */
    if oprrest == 0 {
        return 0.5 as Selectivity;
    }

    result = DatumGetFloat8(OidFunctionCall4Coll(
        oprrest,
        inputcollid,
        PointerGetDatum(root),
        ObjectIdGetDatum(operatorid),
        PointerGetDatum(args),
        Int32GetDatum(varRelid),
    ));

    if result < 0.0 || result > 1.0 {
        elog!(ERROR, "invalid restriction selectivity: %f", result);
    }

    result as Selectivity
}

/*
 * join_selectivity
 *
 * Returns the selectivity of a specified join operator clause.
 * This code executes registered procedures stored in the
 * operator relation, by calling the function manager.
 *
 * See clause_selectivity() for the meaning of the additional parameters.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn join_selectivity(
    root: *mut PlannerInfo,
    operatorid: Oid,
    args: *mut List,
    inputcollid: Oid,
    jointype: JoinType,
    sjinfo: *mut SpecialJoinInfo,
) -> Selectivity {
    pg_func!(join_selectivity);
    let oprjoin: RegProcedure = get_oprjoin(operatorid);
    let result: float8;

    /*
     * if the oprjoin procedure is missing for whatever reason, use a
     * selectivity of 0.5
     */
    if oprjoin == 0 {
        return 0.5 as Selectivity;
    }

    result = DatumGetFloat8(OidFunctionCall5Coll(
        oprjoin,
        inputcollid,
        PointerGetDatum(root),
        ObjectIdGetDatum(operatorid),
        PointerGetDatum(args),
        Int16GetDatum(jointype as int16),
        PointerGetDatum(sjinfo),
    ));

    if result < 0.0 || result > 1.0 {
        elog!(ERROR, "invalid join selectivity: %f", result);
    }

    result as Selectivity
}

/*
 * function_selectivity
 *
 * Attempt to estimate the selectivity of a specified boolean function clause
 * by asking its support function.  If the function lacks support, return -1.
 *
 * See clause_selectivity() for the meaning of the additional parameters.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn function_selectivity(
    root: *mut PlannerInfo,
    funcid: Oid,
    args: *mut List,
    inputcollid: Oid,
    is_join: bool,
    varRelid: c_int,
    jointype: JoinType,
    sjinfo: *mut SpecialJoinInfo,
) -> Selectivity {
    pg_func!(function_selectivity);
    let prosupport: RegProcedure = get_func_support(funcid);
    /* uninitialized in the C */
    let mut req: SupportRequestSelectivity = core::mem::zeroed();
    let sresult: *mut SupportRequestSelectivity;

    if prosupport == 0 {
        return -1 as Selectivity; /* no support function */
    }

    req.type_ = T_SupportRequestSelectivity;
    req.root = root;
    req.funcid = funcid;
    req.args = args;
    req.inputcollid = inputcollid;
    req.is_join = is_join;
    req.varRelid = varRelid;
    req.jointype = jointype;
    req.sjinfo = sjinfo;
    req.selectivity = -1 as Selectivity; /* to catch failure to set the value */

    sresult = DatumGetPointer(OidFunctionCall1(prosupport, PointerGetDatum(&raw mut req)))
        as *mut SupportRequestSelectivity;

    if sresult != &raw mut req {
        return -1 as Selectivity; /* function did not honor request */
    }

    if req.selectivity < 0.0 || req.selectivity > 1.0 {
        elog!(ERROR, "invalid function selectivity: %f", req.selectivity);
    }

    req.selectivity as Selectivity
}

/*
 * add_function_cost
 *
 * Get an estimate of the execution cost of a function, and *add* it to
 * the contents of *cost.  The estimate may include both one-time and
 * per-tuple components, since QualCost does.
 *
 * The funcid must always be supplied.  If it is being called as the
 * implementation of a specific parsetree node (FuncExpr, OpExpr,
 * WindowFunc, etc), pass that as "node", else pass NULL.
 *
 * In some usages root might be NULL, too.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn add_function_cost(
    root: *mut PlannerInfo,
    funcid: Oid,
    node: *mut Node,
    cost: *mut QualCost,
) {
    pg_func!(add_function_cost);
    let proctup: HeapTuple;
    let procform: Form_pg_proc;

    /*
     * PERF: a function without a support function costs procost, which the
     * memo of pg_proc rows in lsyscache.rs answers as the catalog cache
     * would.  With a support function, 19.0's path below.
     */
    {
        let mut prosupport: RegProcedure = InvalidOid;
        let mut procost: float4 = 0.0;
        let mut prorows: float4 = 0.0;
        let mut proretset: bool = false;

        if pg_rs_proc_memo_cost(
            funcid,
            &raw mut prosupport,
            &raw mut procost,
            &raw mut prorows,
            &raw mut proretset,
        ) && !OidIsValid(prosupport)
        {
            (*cost).per_tuple += procost as f64 * cpu_operator_cost;
            return;
        }
    }

    proctup = SearchSysCache1(PROCOID, ObjectIdGetDatum(funcid));
    if !HeapTupleIsValid(proctup) {
        elog!(ERROR, "cache lookup failed for function %u", funcid);
    }
    procform = GETSTRUCT(proctup) as Form_pg_proc;

    if OidIsValid((*procform).prosupport) {
        /* uninitialized in the C */
        let mut req: SupportRequestCost = core::mem::zeroed();
        let sresult: *mut SupportRequestCost;

        req.type_ = T_SupportRequestCost;
        req.root = root;
        req.funcid = funcid;
        req.node = node;

        /* Initialize cost fields so that support function doesn't have to */
        req.startup = 0 as Cost;
        req.per_tuple = 0 as Cost;

        sresult = DatumGetPointer(OidFunctionCall1(
            (*procform).prosupport,
            PointerGetDatum(&raw mut req),
        )) as *mut SupportRequestCost;

        if sresult == &raw mut req {
            /* Success, so accumulate support function's estimate into *cost */
            (*cost).startup += req.startup;
            (*cost).per_tuple += req.per_tuple;
            ReleaseSysCache(proctup);
            return;
        }
    }

    /* No support function, or it failed, so rely on procost */
    (*cost).per_tuple += (*procform).procost as f64 * cpu_operator_cost;

    ReleaseSysCache(proctup);
}

unsafe extern "C" {
    /* lsyscache.rs */
    fn pg_rs_proc_memo_cost(
        funcid: Oid,
        prosupport: *mut RegProcedure,
        procost: *mut float4,
        prorows: *mut float4,
        proretset: *mut bool,
    ) -> bool;
}

/*
 * get_function_rows
 *
 * Get an estimate of the number of rows returned by a set-returning function.
 *
 * The funcid must always be supplied.  In current usage, the calling node
 * will always be supplied, and will be either a FuncExpr or OpExpr.
 * But it's a good idea to not fail if it's NULL.
 *
 * In some usages root might be NULL, too.
 *
 * Note: this returns the unfiltered result of the support function, if any.
 * It's usually a good idea to apply clamp_row_est() to the result, but we
 * leave it to the caller to do so.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_function_rows(
    root: *mut PlannerInfo,
    funcid: Oid,
    node: *mut Node,
) -> f64 {
    pg_func!(get_function_rows);
    let proctup: HeapTuple;
    let procform: Form_pg_proc;
    let result: f64;

    /* PERF: without a support function, prorows from the memo, as above */
    {
        let mut prosupport: RegProcedure = InvalidOid;
        let mut procost: float4 = 0.0;
        let mut prorows: float4 = 0.0;
        let mut proretset: bool = false;

        if pg_rs_proc_memo_cost(
            funcid,
            &raw mut prosupport,
            &raw mut procost,
            &raw mut prorows,
            &raw mut proretset,
        ) && !OidIsValid(prosupport)
        {
            Assert!(proretset); /* else caller error */
            return prorows as f64;
        }
    }

    proctup = SearchSysCache1(PROCOID, ObjectIdGetDatum(funcid));
    if !HeapTupleIsValid(proctup) {
        elog!(ERROR, "cache lookup failed for function %u", funcid);
    }
    procform = GETSTRUCT(proctup) as Form_pg_proc;

    Assert!((*procform).proretset); /* else caller error */

    if OidIsValid((*procform).prosupport) {
        /* uninitialized in the C */
        let mut req: SupportRequestRows = core::mem::zeroed();
        let sresult: *mut SupportRequestRows;

        req.type_ = T_SupportRequestRows;
        req.root = root;
        req.funcid = funcid;
        req.node = node;

        req.rows = 0.0; /* just for sanity */

        sresult = DatumGetPointer(OidFunctionCall1(
            (*procform).prosupport,
            PointerGetDatum(&raw mut req),
        )) as *mut SupportRequestRows;

        if sresult == &raw mut req {
            /* Success */
            ReleaseSysCache(proctup);
            return req.rows;
        }
    }

    /* No support function, or it failed, so rely on prorows */
    result = (*procform).prorows as f64;

    ReleaseSysCache(proctup);

    result
}

/*
 * has_unique_index
 *
 * Detect whether there is a unique index on the specified attribute
 * of the specified relation, thus allowing us to conclude that all
 * the (non-null) values of the attribute are distinct.
 *
 * This function does not check the index's indimmediate property, which
 * means that uniqueness may transiently fail to hold intra-transaction.
 * That's appropriate when we are making statistical estimates, but beware
 * of using this for any correctness proofs.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_unique_index(rel: *mut RelOptInfo, attno: AttrNumber) -> bool {
    let mut ilist: *mut ListCell;

    foreach!(ilist, (*rel).indexlist, {
        let index: *mut IndexOptInfo = *lfirst(ilist) as *mut IndexOptInfo;

        /*
         * Note: ignore partial indexes, since they don't allow us to conclude
         * that all attr values are distinct, *unless* they are marked predOK
         * which means we know the index's predicate is satisfied by the
         * query. We don't take any interest in expressional indexes either.
         * Also, a multicolumn unique index doesn't allow us to conclude that
         * just the specified attr is unique.
         */
        if (*index).unique
            && (*index).nkeycolumns == 1
            && *(*index).indexkeys.offset(0) == attno as c_int
            && ((*index).indpred == NIL || (*index).predOK)
        {
            return true;
        }
    });
    false
}

/*
 * has_row_triggers
 *
 * Detect whether the specified relation has any row-level triggers for event.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_row_triggers(
    root: *mut PlannerInfo,
    rti: Index,
    event: CmdType,
) -> bool {
    pg_func!(has_row_triggers);
    let rte: *mut RangeTblEntry = planner_rt_fetch(rti, root);
    let relation: Relation;
    let trigDesc: *mut TriggerDesc;
    let mut result: bool = false;

    /* Assume we already have adequate lock */
    relation = table_open((*rte).relid, NoLock);

    trigDesc = (*relation).trigdesc;
    match event {
        CMD_INSERT => {
            if !trigDesc.is_null()
                && ((*trigDesc).trig_insert_after_row || (*trigDesc).trig_insert_before_row)
            {
                result = true;
            }
        }
        CMD_UPDATE => {
            if !trigDesc.is_null()
                && ((*trigDesc).trig_update_after_row || (*trigDesc).trig_update_before_row)
            {
                result = true;
            }
        }
        CMD_DELETE => {
            if !trigDesc.is_null()
                && ((*trigDesc).trig_delete_after_row || (*trigDesc).trig_delete_before_row)
            {
                result = true;
            }
        }
        /* There is no separate event for MERGE, only INSERT/UPDATE/DELETE */
        CMD_MERGE => {
            result = false;
        }
        _ => {
            elog!(ERROR, "unrecognized CmdType: %d", event as c_int);
        }
    }

    table_close(relation, NoLock);
    result
}

/*
 * has_transition_tables
 *
 * Detect whether the specified relation has any transition tables for event.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_transition_tables(
    root: *mut PlannerInfo,
    rti: Index,
    event: CmdType,
) -> bool {
    pg_func!(has_transition_tables);
    let rte: *mut RangeTblEntry = planner_rt_fetch(rti, root);
    let relation: Relation;
    let trigDesc: *mut TriggerDesc;
    let mut result: bool = false;

    Assert!((*rte).rtekind == RTE_RELATION);

    /* Currently foreign tables cannot have transition tables */
    if (*rte).relkind == RELKIND_FOREIGN_TABLE as c_char {
        return result;
    }

    /* Assume we already have adequate lock */
    relation = table_open((*rte).relid, NoLock);

    trigDesc = (*relation).trigdesc;
    match event {
        CMD_INSERT => {
            if !trigDesc.is_null() && (*trigDesc).trig_insert_new_table {
                result = true;
            }
        }
        CMD_UPDATE => {
            if !trigDesc.is_null()
                && ((*trigDesc).trig_update_old_table || (*trigDesc).trig_update_new_table)
            {
                result = true;
            }
        }
        CMD_DELETE => {
            if !trigDesc.is_null() && (*trigDesc).trig_delete_old_table {
                result = true;
            }
        }
        /* There is no separate event for MERGE, only INSERT/UPDATE/DELETE */
        CMD_MERGE => {
            result = false;
        }
        _ => {
            elog!(ERROR, "unrecognized CmdType: %d", event as c_int);
        }
    }

    table_close(relation, NoLock);
    result
}

/*
 * has_stored_generated_columns
 *
 * Does table identified by RTI have any STORED GENERATED columns?
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_stored_generated_columns(root: *mut PlannerInfo, rti: Index) -> bool {
    let rte: *mut RangeTblEntry = planner_rt_fetch(rti, root);
    let relation: Relation;
    let tupdesc: TupleDesc;
    #[allow(unused_assignments)] /* the C's initializer, never read */ let mut result: bool = false;

    /* Assume we already have adequate lock */
    relation = table_open((*rte).relid, NoLock);

    tupdesc = RelationGetDescr(relation);
    result = !(*tupdesc).constr.is_null() && (*(*tupdesc).constr).has_generated_stored;

    table_close(relation, NoLock);

    result
}

/*
 * get_dependent_generated_columns
 *
 * Get the column numbers of any STORED GENERATED columns of the relation
 * that depend on any column listed in target_cols.  Both the input and
 * result bitmapsets contain column numbers offset by
 * FirstLowInvalidHeapAttributeNumber.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_dependent_generated_columns(
    root: *mut PlannerInfo,
    rti: Index,
    target_cols: *mut Bitmapset,
) -> *mut Bitmapset {
    let mut dependentCols: *mut Bitmapset = null_mut();
    let rte: *mut RangeTblEntry = planner_rt_fetch(rti, root);
    let relation: Relation;
    let tupdesc: TupleDesc;
    let constr: *mut TupleConstr;

    /* Assume we already have adequate lock */
    relation = table_open((*rte).relid, NoLock);

    tupdesc = RelationGetDescr(relation);
    constr = (*tupdesc).constr;

    if !constr.is_null() && (*constr).has_generated_stored {
        let mut i: c_int = 0;
        while i < (*constr).num_defval as c_int {
            let defval: *mut AttrDefault = (*constr).defval.offset(i as isize);
            let expr: *mut Node;
            let mut attrs_used: *mut Bitmapset = null_mut();

            /* skip if not generated column */
            if !CompactAttribute::attgenerated_raw(TupleDescCompactAttr(
                tupdesc,
                (*defval).adnum as c_int - 1,
            )) {
                i += 1;
                continue;
            }

            /* identify columns this generated column depends on */
            expr = stringToNode((*defval).adbin) as *mut Node;
            pull_varattnos(expr, 1, &raw mut attrs_used);

            if bms_overlap(target_cols, attrs_used) {
                dependentCols = bms_add_member(
                    dependentCols,
                    (*defval).adnum as c_int - FirstLowInvalidHeapAttributeNumber,
                );
            }
            i += 1;
        }
    }

    table_close(relation, NoLock);

    dependentCols
}

/*
 * set_relation_partition_info
 *
 * Set partitioning scheme and related information for a partitioned table.
 */
unsafe fn set_relation_partition_info(
    root: *mut PlannerInfo,
    rel: *mut RelOptInfo,
    relation: Relation,
) {
    let partdesc: PartitionDesc;

    /*
     * Create the PartitionDirectory infrastructure if we didn't already.
     */
    if (*(*root).glob).partition_directory.is_null() {
        (*(*root).glob).partition_directory = CreatePartitionDirectory(CurrentMemoryContext, true);
    }

    partdesc = PartitionDirectoryLookup((*(*root).glob).partition_directory, relation);
    (*rel).part_scheme = find_partition_scheme(root, relation);
    Assert!(!partdesc.is_null() && !(*rel).part_scheme.is_null());
    (*rel).boundinfo = (*partdesc).boundinfo;
    (*rel).nparts = (*partdesc).nparts;
    set_baserel_partition_key_exprs(relation, rel);
    set_baserel_partition_constraint(relation, rel);
}

/*
 * find_partition_scheme
 *
 * Find or create a PartitionScheme for this Relation.
 */
unsafe fn find_partition_scheme(root: *mut PlannerInfo, relation: Relation) -> PartitionScheme {
    let partkey: PartitionKey = RelationGetPartitionKey(relation);
    let mut lc: *mut ListCell;
    let partnatts: c_int;
    let mut i: c_int;
    let mut part_scheme: PartitionScheme;

    /* A partitioned table should have a partition key. */
    Assert!(!partkey.is_null());

    partnatts = (*partkey).partnatts as c_int;

    /* Search for a matching partition scheme and return if found one. */
    foreach!(lc, (*root).part_schemes, {
        part_scheme = *lfirst(lc) as PartitionScheme;

        /* Match partitioning strategy and number of keys. */
        if (*partkey).strategy != (*part_scheme).strategy as c_int as PartitionStrategy
            || partnatts != (*part_scheme).partnatts as c_int
        {
            continue;
        }

        /* Match partition key type properties. */
        if memcmp(
            (*partkey).partopfamily as *const c_void,
            (*part_scheme).partopfamily as *const c_void,
            size_of::<Oid>().wrapping_mul(partnatts as usize),
        ) != 0
            || memcmp(
                (*partkey).partopcintype as *const c_void,
                (*part_scheme).partopcintype as *const c_void,
                size_of::<Oid>().wrapping_mul(partnatts as usize),
            ) != 0
            || memcmp(
                (*partkey).partcollation as *const c_void,
                (*part_scheme).partcollation as *const c_void,
                size_of::<Oid>().wrapping_mul(partnatts as usize),
            ) != 0
        {
            continue;
        }

        /*
         * Length and byval information should match when partopcintype
         * matches.
         */
        Assert!(
            memcmp(
                (*partkey).parttyplen as *const c_void,
                (*part_scheme).parttyplen as *const c_void,
                size_of::<int16>().wrapping_mul(partnatts as usize),
            ) == 0
        );
        Assert!(
            memcmp(
                (*partkey).parttypbyval as *const c_void,
                (*part_scheme).parttypbyval as *const c_void,
                size_of::<bool>().wrapping_mul(partnatts as usize),
            ) == 0
        );

        /*
         * If partopfamily and partopcintype matched, must have the same
         * partition comparison functions.  Note that we cannot reliably
         * Assert the equality of function structs themselves for they might
         * be different across PartitionKey's, so just Assert for the function
         * OIDs.
         */
        if ASSERT_CHECKING {
            i = 0;
            while i < (*partkey).partnatts as c_int {
                Assert!(
                    (*(*partkey).partsupfunc.offset(i as isize)).fn_oid
                        == (*(*part_scheme).partsupfunc.offset(i as isize)).fn_oid
                );
                i += 1;
            }
        }

        /* Found matching partition scheme. */
        return part_scheme;
    });

    /*
     * Did not find matching partition scheme. Create one copying relevant
     * information from the relcache. We need to copy the contents of the
     * array since the relcache entry may not survive after we have closed the
     * relation.
     */
    part_scheme = palloc0_object::<PartitionSchemeData>();
    (*part_scheme).strategy = (*partkey).strategy as c_char;
    (*part_scheme).partnatts = (*partkey).partnatts;

    (*part_scheme).partopfamily = palloc_array::<Oid>(partnatts as Size);
    memcpy(
        (*part_scheme).partopfamily as *mut c_void,
        (*partkey).partopfamily as *const c_void,
        size_of::<Oid>().wrapping_mul(partnatts as usize),
    );

    (*part_scheme).partopcintype = palloc_array::<Oid>(partnatts as Size);
    memcpy(
        (*part_scheme).partopcintype as *mut c_void,
        (*partkey).partopcintype as *const c_void,
        size_of::<Oid>().wrapping_mul(partnatts as usize),
    );

    (*part_scheme).partcollation = palloc_array::<Oid>(partnatts as Size);
    memcpy(
        (*part_scheme).partcollation as *mut c_void,
        (*partkey).partcollation as *const c_void,
        size_of::<Oid>().wrapping_mul(partnatts as usize),
    );

    (*part_scheme).parttyplen = palloc_array::<int16>(partnatts as Size);
    memcpy(
        (*part_scheme).parttyplen as *mut c_void,
        (*partkey).parttyplen as *const c_void,
        size_of::<int16>().wrapping_mul(partnatts as usize),
    );

    (*part_scheme).parttypbyval = palloc_array::<bool>(partnatts as Size);
    memcpy(
        (*part_scheme).parttypbyval as *mut c_void,
        (*partkey).parttypbyval as *const c_void,
        size_of::<bool>().wrapping_mul(partnatts as usize),
    );

    (*part_scheme).partsupfunc = palloc_array::<FmgrInfo>(partnatts as Size);
    i = 0;
    while i < partnatts {
        fmgr_info_copy(
            (*part_scheme).partsupfunc.offset(i as isize),
            (*partkey).partsupfunc.offset(i as isize),
            CurrentMemoryContext,
        );
        i += 1;
    }

    /* Add the partitioning scheme to PlannerInfo. */
    (*root).part_schemes = lappend((*root).part_schemes, part_scheme as *mut c_void);

    part_scheme
}

/*
 * set_baserel_partition_key_exprs
 *
 * Builds partition key expressions for the given base relation and fills
 * rel->partexprs.
 */
unsafe fn set_baserel_partition_key_exprs(relation: Relation, rel: *mut RelOptInfo) {
    pg_func!(set_baserel_partition_key_exprs);
    let partkey: PartitionKey = RelationGetPartitionKey(relation);
    let partnatts: c_int;
    let mut cnt: c_int;
    let partexprs: *mut *mut List;
    let mut lc: *mut ListCell;
    let varno: Index = (*rel).relid;

    Assert!(IS_SIMPLE_REL(rel) && (*rel).relid > 0);

    /* A partitioned table should have a partition key. */
    Assert!(!partkey.is_null());

    partnatts = (*partkey).partnatts as c_int;
    partexprs = palloc_array::<*mut List>(partnatts as Size);
    lc = list_head((*partkey).partexprs);

    cnt = 0;
    while cnt < partnatts {
        let partexpr: *mut Expr;
        let attno: AttrNumber = *(*partkey).partattrs.offset(cnt as isize);

        if attno != InvalidAttrNumber as AttrNumber {
            /* Single column partition key is stored as a Var node. */
            Assert!(attno > 0);

            partexpr = makeVar(
                varno as c_int,
                attno,
                *(*partkey).parttypid.offset(cnt as isize),
                *(*partkey).parttypmod.offset(cnt as isize),
                *(*partkey).parttypcoll.offset(cnt as isize),
                0,
            ) as *mut Expr;
        } else {
            if lc.is_null() {
                elog!(ERROR, "wrong number of partition key expressions");
            }

            /* Re-stamp the expression with given varno. */
            partexpr = copyObject(*lfirst(lc)) as *mut Expr;
            ChangeVarNodes(partexpr as *mut Node, 1, varno as c_int, 0);
            lc = lnext((*partkey).partexprs, lc);
        }

        /* Base relations have a single expression per key. */
        *partexprs.offset(cnt as isize) = list_make1(partexpr);
        cnt += 1;
    }

    (*rel).partexprs = partexprs;

    /*
     * A base relation does not have nullable partition key expressions, since
     * no outer join is involved.  We still allocate an array of empty
     * expression lists to keep partition key expression handling code simple.
     * See build_joinrel_partition_info() and match_expr_to_partition_keys().
     */
    (*rel).nullable_partexprs = palloc0_array::<*mut List>(partnatts as Size);
}

/*
 * set_baserel_partition_constraint
 *
 * Builds the partition constraint for the given base relation and sets it
 * in the given RelOptInfo.  All Var nodes are restamped with the relid of the
 * given relation.
 */
unsafe fn set_baserel_partition_constraint(relation: Relation, rel: *mut RelOptInfo) {
    let mut partconstr: *mut List;

    if !(*rel).partition_qual.is_null() {
        /* already done */
        return;
    }

    /*
     * Run the partition quals through const-simplification similar to check
     * constraints.  We skip canonicalize_qual, though, because partition
     * quals should be in canonical form already; also, since the qual is in
     * implicit-AND format, we'd have to explicitly convert it to explicit-AND
     * format and back again.
     */
    partconstr = RelationGetPartitionQual(relation);
    if !partconstr.is_null() {
        partconstr = expression_planner(partconstr as *mut Expr) as *mut List;
        if (*rel).relid != 1 {
            ChangeVarNodes(partconstr as *mut Node, 1, (*rel).relid as c_int, 0);
        }
        (*rel).partition_qual = partconstr;
    }
}
