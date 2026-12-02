/*-------------------------------------------------------------------------
 *
 * statscmds.rs
 *	  Commands for creating and altering extended statistics objects
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/commands/statscmds.rs
 *
 * Ported from statscmds.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::{size_of, size_of_val};
use core::ptr::null_mut;

use pg_sys::libc::{memset, strcmp, strlen};
use pg_sys::*;

pg_check_decl!(CreateStatistics(_, _, _));
pg_check_decl!(AlterStatistics(_));
pg_check_decl!(RemoveStatisticsDataById(_, _));
pg_check_decl!(RemoveStatisticsById(_));
pg_check_decl!(StatisticsGetRelation(_, _));

/* qsort comparator for the attnums in CreateStatistics */
unsafe extern "C" fn compare_int16(a: *const c_void, b: *const c_void) -> c_int {
    let av: c_int = *(a as *const int16) as c_int;
    let bv: c_int = *(b as *const int16) as c_int;

    /* this can't overflow if int is wider than int16 */
    av - bv
}

/*
 *		CREATE STATISTICS
 *
 * relids is a list of OIDs of relations specified in the FROM clause, on which
 * the statistics object is defined. We identify the target by the passed-in
 * OID rather than re-resolving stmt->relations by name, so that we operate
 * on exactly the relation the caller looked up. Only a single relation is
 * supported for now.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CreateStatistics(
    relids: *mut List,
    stmt: *mut CreateStatsStmt,
    check_rights: bool,
) -> ObjectAddress {
    pg_func!(CreateStatistics);

    let mut attnums: [int16; STATS_MAX_DIMENSIONS as usize] = [0; STATS_MAX_DIMENSIONS as usize];
    let mut nattnums: c_int = 0;
    let numcols: c_int;
    let mut namestr: *mut c_char = null_mut();
    /* uninitialized in the C */
    let mut stxname: NameData = NameData {
        data: [0; NAMEDATALEN as usize],
    };
    let statoid: Oid;
    let namespaceId: Oid;
    let stxowner: Oid = if OidIsValid((*stmt).owner) {
        (*stmt).owner
    } else {
        GetUserId()
    };
    let htup: HeapTuple;
    let mut values: [Datum; Natts_pg_statistic_ext as usize] = [0; Natts_pg_statistic_ext as usize];
    let mut nulls: [bool; Natts_pg_statistic_ext as usize] =
        [false; Natts_pg_statistic_ext as usize];
    let stxkeys: *mut int2vector;
    let mut stxexprs: *mut List = NIL;
    let exprsDatum: Datum;
    let statrel: Relation;
    let mut rel: Relation = null_mut();
    let mut relid: Oid = InvalidOid;
    /* uninitialized in the C */
    let mut parentobject: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };
    /* uninitialized in the C */
    let mut myself: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };
    let mut types: [Datum; 4] = [0; 4]; /* one for each possible type of statistic */
    let mut ntypes: c_int;
    let stxkind: *mut ArrayType;
    let mut build_ndistinct: bool;
    let mut build_dependencies: bool;
    let mut build_mcv: bool;
    let build_expressions: bool;
    let mut requested_type: bool = false;
    let mut i: c_int;
    let mut cell: *mut ListCell;
    let mut cell2: *mut ListCell;

    Assert!(IsA(stmt, T_CreateStatsStmt));

    /*
     * Currently, we only allow the FROM clause to be a single simple table,
     * but later we'll probably allow multiple tables and JOIN syntax.  The
     * grammar and the loop below are already prepared for that, but examining
     * the FROM clause is the caller's job, so all we do here is assert that
     * the caller rejected what we can't support.
     */
    Assert!(list_length(relids) == 1);

    foreach!(cell, relids, {
        relid = lfirst_oid(cell);

        /*
         * CREATE STATISTICS will influence future execution plans but does
         * not interfere with currently executing plans.  So it should be
         * enough to take only ShareUpdateExclusiveLock on relation,
         * conflicting with ANALYZE and other DDL that sets statistical
         * information, but not with normal queries.
         */
        rel = relation_open(relid, ShareUpdateExclusiveLock as LOCKMODE);

        /* Restrict to allowed relation types */
        if (*(*rel).rd_rel).relkind != RELKIND_RELATION as c_char
            && (*(*rel).rd_rel).relkind != RELKIND_MATVIEW as c_char
            && (*(*rel).rd_rel).relkind != RELKIND_FOREIGN_TABLE as c_char
            && (*(*rel).rd_rel).relkind != RELKIND_PARTITIONED_TABLE as c_char
        {
            ereport!(
                ERROR,
                errcode(ERRCODE_WRONG_OBJECT_TYPE),
                errmsg!(
                    "cannot define statistics for relation \"%s\"",
                    RelationGetRelationName(rel)
                ),
                errdetail_relkind_not_supported((*(*rel).rd_rel).relkind)
            );
        }

        /*
         * You must own the relation to create stats on it. Skip check if
         * caller doesn't want it.
         */
        if check_rights
            && !object_ownercheck(RelationRelationId as Oid, RelationGetRelid(rel), stxowner)
        {
            aclcheck_error(
                ACLCHECK_NOT_OWNER,
                get_relkind_objtype((*(*rel).rd_rel).relkind),
                RelationGetRelationName(rel),
            );
        }

        /* Creating statistics on system catalogs is not allowed */
        if !allowSystemTableMods && IsSystemRelation(rel) {
            ereport!(
                ERROR,
                errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
                errmsg!(
                    "permission denied: \"%s\" is a system catalog",
                    RelationGetRelationName(rel)
                )
            );
        }
    });

    Assert!(!rel.is_null());

    /*
     * If the node has a name, split it up and determine creation namespace.
     * If not, put the object in the same namespace as the relation, and cons
     * up a name for it.  (This can happen either via "CREATE STATISTICS ..."
     * or via "CREATE TABLE ... (LIKE)".)
     */
    if !(*stmt).defnames.is_null() {
        namespaceId = QualifiedNameGetCreationNamespace((*stmt).defnames, &raw mut namestr);
    } else {
        namespaceId = RelationGetNamespace(rel);
        namestr = ChooseExtendedStatisticName(
            RelationGetRelationName(rel),
            ChooseExtendedStatisticNameAddition((*stmt).exprs),
            c"stat".as_ptr(),
            namespaceId,
        );
    }
    namestrcpy(&raw mut stxname, namestr);

    /*
     * Check we have creation rights in target namespace.  Skip check if
     * caller doesn't want it.
     */
    if check_rights {
        let aclresult: AclResult;

        aclresult = object_aclcheck(
            NamespaceRelationId as Oid,
            namespaceId,
            GetUserId(),
            ACL_CREATE as AclMode,
        );
        if aclresult != ACLCHECK_OK {
            aclcheck_error(aclresult, OBJECT_SCHEMA, get_namespace_name(namespaceId));
        }
    }

    /*
     * Deal with the possibility that the statistics object already exists.
     */
    if SearchSysCacheExists2(
        STATEXTNAMENSP,
        CStringGetDatum(namestr),
        ObjectIdGetDatum(namespaceId),
    ) {
        if (*stmt).if_not_exists {
            /*
             * Since stats objects aren't members of extensions (see comments
             * below), no need for checkMembershipInCurrentExtension here.
             */
            ereport!(
                NOTICE,
                errcode(ERRCODE_DUPLICATE_OBJECT),
                errmsg!("statistics object \"%s\" already exists, skipping", namestr)
            );
            relation_close(rel, NoLock as LOCKMODE);
            return InvalidObjectAddress;
        }

        ereport!(
            ERROR,
            errcode(ERRCODE_DUPLICATE_OBJECT),
            errmsg!("statistics object \"%s\" already exists", namestr)
        );
    }

    /*
     * Make sure no more than STATS_MAX_DIMENSIONS columns are used. There
     * might be duplicates and so on, but we'll deal with those later.
     */
    numcols = list_length((*stmt).exprs);
    if numcols > STATS_MAX_DIMENSIONS {
        ereport!(
            ERROR,
            errcode(ERRCODE_TOO_MANY_COLUMNS),
            errmsg!(
                "cannot have more than %d columns in statistics",
                STATS_MAX_DIMENSIONS as c_int
            )
        );
    }

    /*
     * Convert the expression list to a simple array of attnums, but also keep
     * a list of more complex expressions.  While at it, enforce some
     * constraints - we don't allow extended statistics on system attributes,
     * and we require the data type to have a less-than operator, if we're
     * building multivariate statistics.
     *
     * There are many ways to "mask" a simple attribute reference as an
     * expression, for example "(a+0)" etc. We can't possibly detect all of
     * them, but we handle at least the simple case with the attribute in
     * parens. There'll always be a way around this, if the user is determined
     * (like the "(a+0)" example), but this makes it somewhat consistent with
     * how indexes treat attributes/expressions.
     */
    foreach!(cell, (*stmt).exprs, {
        let selem: *mut StatsElem = lfirst_node::<StatsElem>(T_StatsElem, cell);

        if !(*selem).name.is_null() {
            /* column reference */
            let attname: *mut c_char;
            let atttuple: HeapTuple;
            let attForm: Form_pg_attribute;
            let type_: *mut TypeCacheEntry;

            attname = (*selem).name;

            atttuple = SearchSysCacheAttName(relid, attname);
            if !HeapTupleIsValid(atttuple) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_UNDEFINED_COLUMN),
                    errmsg!("column \"%s\" does not exist", attname)
                );
            }
            attForm = GETSTRUCT(atttuple) as Form_pg_attribute;

            /* Disallow use of system attributes in extended stats */
            if (*attForm).attnum <= 0 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                    errmsg!("statistics creation on system columns is not supported")
                );
            }

            /*
             * Disallow data types without a less-than operator in
             * multivariate statistics.
             */
            if numcols > 1 {
                type_ = lookup_type_cache((*attForm).atttypid, TYPECACHE_LT_OPR as c_int);
                if (*type_).lt_opr == InvalidOid {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                        errmsg!(
                            "cannot create multivariate statistics on column \"%s\"",
                            attname
                        ),
                        errdetail!(
                            "The type %s has no default btree operator class.",
                            format_type_be((*attForm).atttypid)
                        )
                    );
                }
            }

            /* Treat virtual generated columns as expressions */
            if (*attForm).attgenerated == ATTRIBUTE_GENERATED_VIRTUAL as c_char {
                let expr: *mut Node;

                expr = makeVar(
                    1,
                    (*attForm).attnum,
                    (*attForm).atttypid,
                    (*attForm).atttypmod,
                    (*attForm).attcollation,
                    0,
                ) as *mut Node;
                stxexprs = lappend(stxexprs, expr as *mut c_void);
            } else {
                /* attnums[nattnums] = attForm->attnum; numcols <= STATS_MAX_DIMENSIONS */
                *attnums.as_mut_ptr().offset(nattnums as isize) = (*attForm).attnum;
                nattnums += 1;
            }
            ReleaseSysCache(atttuple);
        } else if IsA((*selem).expr, T_Var) {
            /* column reference in parens */
            let var: *mut Var = (*selem).expr as *mut Var;
            let type_: *mut TypeCacheEntry;

            /* Disallow use of system attributes in extended stats */
            if (*var).varattno <= 0 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                    errmsg!("statistics creation on system columns is not supported")
                );
            }

            /*
             * Disallow data types without a less-than operator in
             * multivariate statistics.
             */
            if numcols > 1 {
                type_ = lookup_type_cache((*var).vartype, TYPECACHE_LT_OPR as c_int);
                if (*type_).lt_opr == InvalidOid {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                        errmsg!(
                            "cannot create multivariate statistics on column \"%s\"",
                            get_attname(relid, (*var).varattno, false)
                        ),
                        errdetail!(
                            "The type %s has no default btree operator class.",
                            format_type_be((*var).vartype)
                        )
                    );
                }
            }

            /* Treat virtual generated columns as expressions */
            if get_attgenerated(relid, (*var).varattno) == ATTRIBUTE_GENERATED_VIRTUAL as c_char {
                stxexprs = lappend(stxexprs, var as *mut Node as *mut c_void);
            } else {
                /* attnums[nattnums] = var->varattno; numcols <= STATS_MAX_DIMENSIONS */
                *attnums.as_mut_ptr().offset(nattnums as isize) = (*var).varattno;
                nattnums += 1;
            }
        } else {
            /* expression */
            let expr: *mut Node = (*selem).expr;
            let atttype: Oid;
            let type_: *mut TypeCacheEntry;
            let mut attnums: *mut Bitmapset = null_mut();
            let mut k: c_int;

            Assert!(!expr.is_null());

            pull_varattnos(expr, 1, &raw mut attnums);

            k = -1;
            loop {
                k = bms_next_member(attnums, k);
                if k < 0 {
                    break;
                }
                /* k >= 0, and the constant is negative: no overflow */
                let attnum: AttrNumber = (k + FirstLowInvalidHeapAttributeNumber) as AttrNumber;

                /* Disallow expressions referencing system attributes. */
                if attnum <= 0 {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                        errmsg!("statistics creation on system columns is not supported")
                    );
                }
            }

            atttype = exprType(expr);

            /*
             * The expression must be of a type that's safe to store in the
             * statistics; e.g., not an anonymous record, whose typmod is only
             * valid in the session that built the statistics.
             */
            CheckAttributeType(null_mut(), atttype, exprCollation(expr), NIL, 0);

            /*
             * Disallow data types without a less-than operator in
             * multivariate statistics.
             */
            if numcols > 1 {
                type_ = lookup_type_cache(atttype, TYPECACHE_LT_OPR as c_int);
                if (*type_).lt_opr == InvalidOid {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                        errmsg!("cannot create multivariate statistics on this expression"),
                        errdetail!(
                            "The type %s has no default btree operator class.",
                            format_type_be(atttype)
                        )
                    );
                }
            }

            stxexprs = lappend(stxexprs, expr as *mut c_void);
        }
    });

    /*
     * Check that at least two columns were specified in the statement, or
     * that we're building statistics on a single expression (or virtual
     * generated column).
     */
    if numcols < 2 && list_length(stxexprs) != 1 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
            errmsg!("cannot create extended statistics on a single non-virtual column"),
            errdetail!(
                "Univariate statistics are already built for each individual non-virtual table column."
            )
        );
    }

    /*
     * Parse the statistics kinds (not allowed when building univariate
     * statistics).
     */
    if numcols == 1 && (*stmt).stat_types != NIL {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("cannot specify statistics kinds when building univariate statistics")
        );
    }

    build_ndistinct = false;
    build_dependencies = false;
    build_mcv = false;
    foreach!(cell, (*stmt).stat_types, {
        let type_: *mut c_char = strVal(*lfirst(cell));

        if strcmp(type_, c"ndistinct".as_ptr()) == 0 {
            build_ndistinct = true;
            requested_type = true;
        } else if strcmp(type_, c"dependencies".as_ptr()) == 0 {
            build_dependencies = true;
            requested_type = true;
        } else if strcmp(type_, c"mcv".as_ptr()) == 0 {
            build_mcv = true;
            requested_type = true;
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_SYNTAX_ERROR),
                errmsg!("unrecognized statistics kind \"%s\"", type_)
            );
        }
    });

    /*
     * If no statistic type was specified, build them all (but only when the
     * statistics is defined on more than one column/expression).
     */
    if (!requested_type) && (numcols >= 2) {
        build_ndistinct = true;
        build_dependencies = true;
        build_mcv = true;
    }

    /*
     * When there are non-trivial expressions, build the expression stats
     * automatically. This allows calculating good estimates for stats that
     * consider per-clause estimates (e.g. functional dependencies).
     */
    build_expressions = stxexprs != NIL;

    /*
     * Sort the attnums, which makes detecting duplicates somewhat easier, and
     * it does not hurt (it does not matter for the contents, unlike for
     * indexes, for example).
     */
    qsort(
        attnums.as_mut_ptr(),
        nattnums as usize,
        size_of::<int16>(),
        compare_int16,
    );

    /*
     * Check for duplicates in the list of columns. The attnums are sorted so
     * just check consecutive elements.
     */
    i = 1;
    while i < nattnums {
        if *attnums.as_ptr().offset(i as isize) == *attnums.as_ptr().offset((i - 1) as isize) {
            ereport!(
                ERROR,
                errcode(ERRCODE_DUPLICATE_COLUMN),
                errmsg!("duplicate column name in statistics definition")
            );
        }
        i += 1;
    }

    /*
     * Check for duplicate expressions. We do two loops, counting the
     * occurrences of each expression. This is O(N^2) but we only allow small
     * number of expressions and it's not executed often.
     *
     * XXX We don't cross-check attributes and expressions, because it does
     * not seem worth it. In principle we could check that expressions don't
     * contain trivial attribute references like "(a)", but the reasoning is
     * similar to why we don't bother with extracting columns from
     * expressions. It's either expensive or very easy to defeat for
     * determined user, and there's no risk if we allow such statistics (the
     * statistics is useless, but harmless).
     */
    foreach!(cell, stxexprs, {
        let expr1: *mut Node = *lfirst(cell) as *mut Node;
        let mut cnt: c_int = 0;

        foreach!(cell2, stxexprs, {
            let expr2: *mut Node = *lfirst(cell2) as *mut Node;

            if equal(expr1 as *const c_void, expr2 as *const c_void) {
                cnt += 1;
            }
        });

        /* every expression should find at least itself */
        Assert!(cnt >= 1);

        if cnt > 1 {
            ereport!(
                ERROR,
                errcode(ERRCODE_DUPLICATE_COLUMN),
                errmsg!("duplicate expression in statistics definition")
            );
        }
    });

    /* Form an int2vector representation of the sorted column list */
    stxkeys = buildint2vector(attnums.as_ptr(), nattnums);

    /* construct the char array of enabled statistic types */
    ntypes = 0;
    if build_ndistinct {
        *types.as_mut_ptr().offset(ntypes as isize) = CharGetDatum(STATS_EXT_NDISTINCT as c_char);
        ntypes += 1;
    }
    if build_dependencies {
        *types.as_mut_ptr().offset(ntypes as isize) =
            CharGetDatum(STATS_EXT_DEPENDENCIES as c_char);
        ntypes += 1;
    }
    if build_mcv {
        *types.as_mut_ptr().offset(ntypes as isize) = CharGetDatum(STATS_EXT_MCV as c_char);
        ntypes += 1;
    }
    if build_expressions {
        *types.as_mut_ptr().offset(ntypes as isize) = CharGetDatum(STATS_EXT_EXPRESSIONS as c_char);
        ntypes += 1;
    }
    Assert!(ntypes > 0 && ntypes as usize <= types.len());
    stxkind = construct_array_builtin(types.as_mut_ptr(), ntypes, CHAROID as Oid);

    /* convert the expressions (if any) to a text datum */
    if stxexprs != NIL {
        let exprsString: *mut c_char;

        exprsString = nodeToString(stxexprs as *const c_void);
        exprsDatum = CStringGetTextDatum(exprsString);
        pfree(exprsString as *mut c_void);
    } else {
        exprsDatum = 0 as Datum;
    }

    statrel = table_open(StatisticExtRelationId as Oid, RowExclusiveLock as LOCKMODE);

    /*
     * Everything seems fine, so let's build the pg_statistic_ext tuple.
     */
    memset(values.as_mut_ptr() as *mut c_void, 0, size_of_val(&values));
    memset(
        nulls.as_mut_ptr() as *mut c_void,
        false as c_int,
        size_of_val(&nulls),
    );

    statoid = GetNewOidWithIndex(
        statrel,
        StatisticExtOidIndexId as Oid,
        Anum_pg_statistic_ext_oid as AttrNumber,
    );
    values[(Anum_pg_statistic_ext_oid - 1) as usize] = ObjectIdGetDatum(statoid);
    values[(Anum_pg_statistic_ext_stxrelid - 1) as usize] = ObjectIdGetDatum(relid);
    values[(Anum_pg_statistic_ext_stxname - 1) as usize] = NameGetDatum(&raw const stxname);
    values[(Anum_pg_statistic_ext_stxnamespace - 1) as usize] = ObjectIdGetDatum(namespaceId);
    values[(Anum_pg_statistic_ext_stxowner - 1) as usize] = ObjectIdGetDatum(stxowner);
    values[(Anum_pg_statistic_ext_stxkeys - 1) as usize] = PointerGetDatum(stxkeys);
    nulls[(Anum_pg_statistic_ext_stxstattarget - 1) as usize] = true;
    values[(Anum_pg_statistic_ext_stxkind - 1) as usize] = PointerGetDatum(stxkind);

    values[(Anum_pg_statistic_ext_stxexprs - 1) as usize] = exprsDatum;
    if exprsDatum == 0 as Datum {
        nulls[(Anum_pg_statistic_ext_stxexprs - 1) as usize] = true;
    }

    /* insert it into pg_statistic_ext */
    htup = heap_form_tuple((*statrel).rd_att, values.as_ptr(), nulls.as_ptr());
    CatalogTupleInsert(statrel, htup);
    heap_freetuple(htup);

    relation_close(statrel, RowExclusiveLock as LOCKMODE);

    /*
     * We used to create the pg_statistic_ext_data tuple too, but it's not
     * clear what value should the stxdinherit flag have (it depends on
     * whether the rel is partitioned, contains data, etc.)
     */

    InvokeObjectPostCreateHook(StatisticExtRelationId as Oid, statoid, 0);

    /*
     * Invalidate relcache so that others see the new statistics object.
     */
    CacheInvalidateRelcache(rel);

    relation_close(rel, NoLock as LOCKMODE);

    /*
     * Add an AUTO dependency on each column used in the stats, so that the
     * stats object goes away if any or all of them get dropped.
     */
    ObjectAddressSet(&raw mut myself, StatisticExtRelationId as Oid, statoid);

    /* add dependencies for plain column references */
    i = 0;
    while i < nattnums {
        ObjectAddressSubSet(
            &raw mut parentobject,
            RelationRelationId as Oid,
            relid,
            *attnums.as_ptr().offset(i as isize) as int32,
        );
        recordDependencyOn(&raw const myself, &raw const parentobject, DEPENDENCY_AUTO);
        i += 1;
    }

    /*
     * If there are no dependencies on a column, give the statistics object an
     * auto dependency on the whole table.  In most cases, this will be
     * redundant, but it might not be if the statistics expressions contain no
     * Vars (which might seem strange but possible). This is consistent with
     * what we do for indexes in index_create.
     *
     * XXX We intentionally don't consider the expressions before adding this
     * dependency, because recordDependencyOnSingleRelExpr may not create any
     * dependencies for whole-row Vars.
     */
    if nattnums == 0 {
        ObjectAddressSet(&raw mut parentobject, RelationRelationId as Oid, relid);
        recordDependencyOn(&raw const myself, &raw const parentobject, DEPENDENCY_AUTO);
    }

    /*
     * Store dependencies on anything mentioned in statistics expressions,
     * just like we do for index expressions.
     */
    if !stxexprs.is_null() {
        if check_rights {
            CheckUsageOnTypesInSingleRelExpr(stxexprs as *mut Node, relid, GetUserId());
        }

        recordDependencyOnSingleRelExpr(
            &raw const myself,
            stxexprs as *mut Node,
            relid,
            DEPENDENCY_NORMAL,
            DEPENDENCY_AUTO,
            false,
        );
    }

    /*
     * Also add dependencies on namespace and owner.  These are required
     * because the stats object might have a different namespace and/or owner
     * than the underlying table(s).
     */
    ObjectAddressSet(
        &raw mut parentobject,
        NamespaceRelationId as Oid,
        namespaceId,
    );
    recordDependencyOn(
        &raw const myself,
        &raw const parentobject,
        DEPENDENCY_NORMAL,
    );

    recordDependencyOnOwner(StatisticExtRelationId as Oid, statoid, stxowner);

    /*
     * XXX probably there should be a recordDependencyOnCurrentExtension call
     * here too, but we'd have to add support for ALTER EXTENSION ADD/DROP
     * STATISTICS, which is more work than it seems worth.
     */

    /* Add any requested comment */
    if !(*stmt).stxcomment.is_null() {
        CreateComments(
            statoid,
            StatisticExtRelationId as Oid,
            0,
            (*stmt).stxcomment,
        );
    }

    /* Return stats object's address */
    myself
}

/*
 *		ALTER STATISTICS
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AlterStatistics(stmt: *mut AlterStatsStmt) -> ObjectAddress {
    pg_func!(AlterStatistics);

    let rel: Relation;
    let stxoid: Oid;
    let oldtup: HeapTuple;
    let newtup: HeapTuple;
    let mut repl_val: [Datum; Natts_pg_statistic_ext as usize] =
        [0; Natts_pg_statistic_ext as usize];
    let mut repl_null: [bool; Natts_pg_statistic_ext as usize] =
        [false; Natts_pg_statistic_ext as usize];
    let mut repl_repl: [bool; Natts_pg_statistic_ext as usize] =
        [false; Natts_pg_statistic_ext as usize];
    /* uninitialized in the C */
    let mut address: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };
    let mut newtarget: c_int = 0;
    let newtarget_default: bool;

    /* -1 was used in previous versions for the default setting */
    if !(*stmt).stxstattarget.is_null() && intVal((*stmt).stxstattarget) != -1 {
        newtarget = intVal((*stmt).stxstattarget);
        newtarget_default = false;
    } else {
        newtarget_default = true;
    }

    if !newtarget_default {
        /* Limit statistics target to a sane range */
        if newtarget < 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("statistics target %d is too low", newtarget)
            );
        } else if newtarget > MAX_STATISTICS_TARGET {
            newtarget = MAX_STATISTICS_TARGET;
            ereport!(
                WARNING,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("lowering statistics target to %d", newtarget)
            );
        }
    }

    /* lookup OID of the statistics object */
    stxoid = get_statistics_object_oid((*stmt).defnames, (*stmt).missing_ok);

    /*
     * If we got here and the OID is not valid, it means the statistics object
     * does not exist, but the command specified IF EXISTS. So report this as
     * a simple NOTICE and we're done.
     */
    if !OidIsValid(stxoid) {
        let mut schemaname: *mut c_char = null_mut();
        let mut statname: *mut c_char = null_mut();

        Assert!((*stmt).missing_ok);

        DeconstructQualifiedName((*stmt).defnames, &raw mut schemaname, &raw mut statname);

        if !schemaname.is_null() {
            ereport!(
                NOTICE,
                errmsg!(
                    "statistics object \"%s.%s\" does not exist, skipping",
                    schemaname,
                    statname
                )
            );
        } else {
            ereport!(
                NOTICE,
                errmsg!(
                    "statistics object \"%s\" does not exist, skipping",
                    statname
                )
            );
        }

        return InvalidObjectAddress;
    }

    /* Search pg_statistic_ext */
    rel = table_open(StatisticExtRelationId as Oid, RowExclusiveLock as LOCKMODE);

    oldtup = SearchSysCache1(STATEXTOID, ObjectIdGetDatum(stxoid));
    if !HeapTupleIsValid(oldtup) {
        elog!(
            ERROR,
            "cache lookup failed for extended statistics object %u",
            stxoid
        );
    }

    /* Must be owner of the existing statistics object */
    if !object_ownercheck(StatisticExtRelationId as Oid, stxoid, GetUserId()) {
        aclcheck_error(
            ACLCHECK_NOT_OWNER,
            OBJECT_STATISTIC_EXT,
            NameListToString((*stmt).defnames),
        );
    }

    /* Build new tuple. */
    memset(
        repl_val.as_mut_ptr() as *mut c_void,
        0,
        size_of_val(&repl_val),
    );
    memset(
        repl_null.as_mut_ptr() as *mut c_void,
        false as c_int,
        size_of_val(&repl_null),
    );
    memset(
        repl_repl.as_mut_ptr() as *mut c_void,
        false as c_int,
        size_of_val(&repl_repl),
    );

    /* replace the stxstattarget column */
    repl_repl[(Anum_pg_statistic_ext_stxstattarget - 1) as usize] = true;
    if !newtarget_default {
        repl_val[(Anum_pg_statistic_ext_stxstattarget - 1) as usize] =
            Int16GetDatum(newtarget as int16);
    } else {
        repl_null[(Anum_pg_statistic_ext_stxstattarget - 1) as usize] = true;
    }

    newtup = heap_modify_tuple(
        oldtup,
        RelationGetDescr(rel),
        repl_val.as_ptr(),
        repl_null.as_ptr(),
        repl_repl.as_ptr(),
    );

    /* Update system catalog. */
    CatalogTupleUpdate(rel, &raw mut (*newtup).t_self, newtup);

    InvokeObjectPostAlterHook(StatisticExtRelationId as Oid, stxoid, 0);

    ObjectAddressSet(&raw mut address, StatisticExtRelationId as Oid, stxoid);

    /*
     * NOTE: because we only support altering the statistics target, not the
     * other fields, there is no need to update dependencies.
     */

    heap_freetuple(newtup);
    ReleaseSysCache(oldtup);

    table_close(rel, RowExclusiveLock as LOCKMODE);

    address
}

/*
 * Delete entry in pg_statistic_ext_data catalog. We don't know if the row
 * exists, so don't error out.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RemoveStatisticsDataById(statsOid: Oid, inh: bool) {
    let relation: Relation;
    let tup: HeapTuple;

    relation = table_open(
        StatisticExtDataRelationId as Oid,
        RowExclusiveLock as LOCKMODE,
    );

    tup = SearchSysCache2(
        STATEXTDATASTXOID,
        ObjectIdGetDatum(statsOid),
        BoolGetDatum(inh),
    );

    /* We don't know if the data row for inh value exists. */
    if HeapTupleIsValid(tup) {
        CatalogTupleDelete(relation, &raw mut (*tup).t_self);

        ReleaseSysCache(tup);
    }

    table_close(relation, RowExclusiveLock as LOCKMODE);
}

/*
 * Guts of statistics object deletion.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RemoveStatisticsById(statsOid: Oid) {
    pg_func!(RemoveStatisticsById);

    let relation: Relation;
    let rel: Relation;
    let tup: HeapTuple;
    let statext: Form_pg_statistic_ext;
    let relid: Oid;

    /*
     * Delete the pg_statistic_ext tuple.  Also send out a cache inval on the
     * associated table, so that dependent plans will be rebuilt.
     */
    relation = table_open(StatisticExtRelationId as Oid, RowExclusiveLock as LOCKMODE);

    tup = SearchSysCache1(STATEXTOID, ObjectIdGetDatum(statsOid));

    if !HeapTupleIsValid(tup) {
        /* should not happen */
        elog!(
            ERROR,
            "cache lookup failed for statistics object %u",
            statsOid
        );
    }

    statext = GETSTRUCT(tup) as Form_pg_statistic_ext;
    relid = (*statext).stxrelid;

    /*
     * Delete the pg_statistic_ext_data tuples holding the actual statistical
     * data. There might be data with/without inheritance, so attempt deleting
     * both. We lock the user table first, to prevent other processes (e.g.
     * DROP STATISTICS) from removing the row concurrently.
     */
    rel = table_open(relid, ShareUpdateExclusiveLock as LOCKMODE);

    RemoveStatisticsDataById(statsOid, true);
    RemoveStatisticsDataById(statsOid, false);

    CacheInvalidateRelcacheByRelid(relid);

    CatalogTupleDelete(relation, &raw mut (*tup).t_self);

    ReleaseSysCache(tup);

    /* Keep lock until the end of the transaction. */
    table_close(rel, NoLock as LOCKMODE);

    table_close(relation, RowExclusiveLock as LOCKMODE);
}

/*
 * Select a nonconflicting name for a new statistics object.
 *
 * name1, name2, and label are used the same way as for makeObjectName(),
 * except that the label can't be NULL; digits will be appended to the label
 * if needed to create a name that is unique within the specified namespace.
 *
 * Returns a palloc'd string.
 *
 * Note: it is theoretically possible to get a collision anyway, if someone
 * else chooses the same name concurrently.  This is fairly unlikely to be
 * a problem in practice, especially if one is holding a share update
 * exclusive lock on the relation identified by name1.  However, if choosing
 * multiple names within a single command, you'd better create the new object
 * and do CommandCounterIncrement before choosing the next one!
 */
unsafe fn ChooseExtendedStatisticName(
    name1: *const c_char,
    name2: *const c_char,
    label: *const c_char,
    namespaceid: Oid,
) -> *mut c_char {
    let mut pass: c_int = 0;
    let mut stxname: *mut c_char;
    let mut modlabel: [c_char; NAMEDATALEN as usize] = [0; NAMEDATALEN as usize];

    /* try the unmodified label first */
    strlcpy(modlabel.as_mut_ptr(), label, size_of_val(&modlabel) as _);

    loop {
        let existingstats: Oid;

        stxname = makeObjectName(name1, name2, modlabel.as_ptr());

        existingstats = GetSysCacheOid2(
            STATEXTNAMENSP,
            Anum_pg_statistic_ext_oid as AttrNumber,
            PointerGetDatum(stxname),
            ObjectIdGetDatum(namespaceid),
        );
        if !OidIsValid(existingstats) {
            break;
        }

        /* found a conflict, so try a new name component */
        pfree(stxname as *mut c_void);
        /* ++pass: a loop counter */
        pass += 1;
        snprintf!(
            modlabel.as_mut_ptr(),
            size_of_val(&modlabel),
            "%s%d",
            label,
            pass
        );
    }

    stxname
}

/*
 * Generate "name2" for a new statistics object given the list of column
 * names for it.  This will be passed to ChooseExtendedStatisticName along
 * with the parent table name and a suitable label.
 *
 * We know that less than NAMEDATALEN characters will actually be used,
 * so we can truncate the result once we've generated that many.
 *
 * XXX see also ChooseForeignKeyConstraintNameAddition and
 * ChooseIndexNameAddition.
 */
unsafe fn ChooseExtendedStatisticNameAddition(exprs: *mut List) -> *mut c_char {
    let mut buf: [c_char; (NAMEDATALEN * 2) as usize] = [0; (NAMEDATALEN * 2) as usize];
    let mut buflen: c_int = 0;
    let mut lc: *mut ListCell;

    buf[0] = b'\0' as c_char;
    foreach!(lc, exprs, {
        let selem: *mut StatsElem = *lfirst(lc) as *mut StatsElem;
        let mut name: *const c_char;

        /* It should be one of these, but just skip if it happens not to be */
        if !IsA(selem, T_StatsElem) {
            continue;
        }

        name = (*selem).name;

        if buflen > 0 {
            /* buf[buflen++] = '_'; buflen < NAMEDATALEN here */
            *buf.as_mut_ptr().offset(buflen as isize) = b'_' as c_char; /* insert _ between names */
            buflen += 1;
        }

        /*
         * We use fixed 'expr' for expressions, which have empty column names.
         * For indexes this is handled in ChooseIndexColumnNames, but we have
         * no such function for stats and it does not seem worth adding. If a
         * better name is needed, the user can specify it explicitly.
         */
        if name.is_null() {
            name = c"expr".as_ptr();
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
        /* buflen <= NAMEDATALEN and strlcpy copied < NAMEDATALEN bytes */
        buflen += strlen(buf.as_ptr().offset(buflen as isize)) as c_int;
        if buflen >= NAMEDATALEN {
            break;
        }
    });
    pstrdup(buf.as_ptr())
}

/*
 * StatisticsGetRelation: given a statistics object's OID, get the OID of
 * the relation it is defined on.  Uses the system cache.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn StatisticsGetRelation(statId: Oid, missing_ok: bool) -> Oid {
    pg_func!(StatisticsGetRelation);

    let tuple: HeapTuple;
    let stx: Form_pg_statistic_ext;
    let result: Oid;

    tuple = SearchSysCache1(STATEXTOID, ObjectIdGetDatum(statId));
    if !HeapTupleIsValid(tuple) {
        if missing_ok {
            return InvalidOid;
        }
        elog!(
            ERROR,
            "cache lookup failed for statistics object %u",
            statId
        );
    }
    stx = GETSTRUCT(tuple) as Form_pg_statistic_ext;
    Assert!((*stx).oid == statId);

    result = (*stx).stxrelid;
    ReleaseSysCache(tuple);
    result
}
