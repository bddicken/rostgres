/*-------------------------------------------------------------------------
 *
 * publicationcmds.rs
 *		publication manipulation
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *		src/backend/commands/publicationcmds.rs
 *
 * Ported from publicationcmds.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::{MaybeUninit, offset_of, size_of, size_of_val};
use core::ptr::null_mut;

use pg_sys::libc::{memset, strcmp};
use pg_sys::*;

pg_check_decl!(pub_rf_contains_invalid_column(_, _, _, _));
pg_check_decl!(pub_contains_invalid_column(_, _, _, _, _, _, _));
pg_check_decl!(InvalidatePubRelSyncCache(_, _));
pg_check_decl!(CreatePublication(_, _));
pg_check_decl!(InvalidatePublicationRels(_));
pg_check_decl!(AlterPublication(_, _));
pg_check_decl!(RemovePublicationRelById(_));
pg_check_decl!(RemovePublicationById(_));
pg_check_decl!(RemovePublicationSchemaById(_));
pg_check_decl!(AlterPublicationOwner(_, _));
pg_check_decl!(AlterPublicationOwner_oid(_, _));

/*
 * Information used to validate the columns in the row filter expression. See
 * contain_invalid_rfcolumn_walker for details.
 */
#[repr(C)]
struct rf_context {
    bms_replident: *mut Bitmapset, /* bitset of replica identity columns */
    pubviaroot: bool,              /* true if we are validating the parent
                                    * relation's row filter */
    relid: Oid,    /* relid of the relation */
    parentid: Oid, /* relid of the parent relation */
}

/*
 * sizeof and offsetof from a C program with this struct, compiled against
 * the oracle's headers (arm64; every LP64 target gives the same).
 */
const _: () = assert!(size_of::<rf_context>() == 24);
const _: () = assert!(offset_of!(rf_context, bms_replident) == 0);
const _: () = assert!(offset_of!(rf_context, pubviaroot) == 8);
const _: () = assert!(offset_of!(rf_context, relid) == 12);
const _: () = assert!(offset_of!(rf_context, parentid) == 16);

#[allow(clippy::too_many_arguments)]
unsafe fn parse_publication_options(
    pstate: *mut ParseState,
    options: *mut List,
    publish_given: *mut bool,
    pubactions: *mut PublicationActions,
    publish_via_partition_root_given: *mut bool,
    publish_via_partition_root: *mut bool,
    publish_generated_columns_given: *mut bool,
    publish_generated_columns: *mut c_char,
) {
    pg_func!(parse_publication_options);
    let mut lc: *mut ListCell;

    *publish_given = false;
    *publish_via_partition_root_given = false;
    *publish_generated_columns_given = false;

    /* defaults */
    (*pubactions).pubinsert = true;
    (*pubactions).pubupdate = true;
    (*pubactions).pubdelete = true;
    (*pubactions).pubtruncate = true;
    *publish_via_partition_root = false;
    *publish_generated_columns = PUBLISH_GENCOLS_NONE as c_char;

    /* Parse options */
    foreach!(lc, options, {
        let defel: *mut DefElem = *lfirst(lc) as *mut DefElem;

        if strcmp((*defel).defname, c"publish".as_ptr()) == 0 {
            let publish: *mut c_char;
            let mut publish_list: *mut List = NIL; /* uninitialized in the C */
            let mut lc2: *mut ListCell;

            if *publish_given {
                errorConflictingDefElem(defel, pstate);
            }

            /*
             * If publish option was given only the explicitly listed actions
             * should be published.
             */
            (*pubactions).pubinsert = false;
            (*pubactions).pubupdate = false;
            (*pubactions).pubdelete = false;
            (*pubactions).pubtruncate = false;

            *publish_given = true;

            /*
             * SplitIdentifierString destructively modifies its input, so make
             * a copy so we don't modify the memory of the executing statement
             */
            publish = pstrdup(defGetString(defel));

            if !SplitIdentifierString(publish, b',' as c_char, &raw mut publish_list) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_SYNTAX_ERROR),
                    errmsg!(
                        "invalid list syntax in parameter \"%s\"",
                        c"publish".as_ptr()
                    )
                );
            }

            /* Process the option list. */
            foreach!(lc2, publish_list, {
                let publish_opt: *mut c_char = *lfirst(lc2) as *mut c_char;

                if strcmp(publish_opt, c"insert".as_ptr()) == 0 {
                    (*pubactions).pubinsert = true;
                } else if strcmp(publish_opt, c"update".as_ptr()) == 0 {
                    (*pubactions).pubupdate = true;
                } else if strcmp(publish_opt, c"delete".as_ptr()) == 0 {
                    (*pubactions).pubdelete = true;
                } else if strcmp(publish_opt, c"truncate".as_ptr()) == 0 {
                    (*pubactions).pubtruncate = true;
                } else {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_SYNTAX_ERROR),
                        errmsg!(
                            "unrecognized value for publication option \"%s\": \"%s\"",
                            c"publish".as_ptr(),
                            publish_opt
                        )
                    );
                }
            });
        } else if strcmp((*defel).defname, c"publish_via_partition_root".as_ptr()) == 0 {
            if *publish_via_partition_root_given {
                errorConflictingDefElem(defel, pstate);
            }
            *publish_via_partition_root_given = true;
            *publish_via_partition_root = defGetBoolean(defel);
        } else if strcmp((*defel).defname, c"publish_generated_columns".as_ptr()) == 0 {
            if *publish_generated_columns_given {
                errorConflictingDefElem(defel, pstate);
            }
            *publish_generated_columns_given = true;
            *publish_generated_columns = defGetGeneratedColsOption(defel);
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_SYNTAX_ERROR),
                errmsg!(
                    "unrecognized publication parameter: \"%s\"",
                    (*defel).defname
                )
            );
        }
    });
}

/*
 * Convert the PublicationObjSpecType list into schema oid list and
 * PublicationTable list.
 */
#[allow(unused_variables)] /* pstate is unused in the C too */
unsafe fn ObjectsInPublicationToOids(
    pubobjspec_list: *mut List,
    pstate: *mut ParseState,
    rels: *mut *mut List,
    exceptrels: *mut *mut List,
    schemas: *mut *mut List,
) {
    pg_func!(ObjectsInPublicationToOids);
    let mut cell: *mut ListCell;
    let mut pubobj: *mut PublicationObjSpec;

    if pubobjspec_list.is_null() {
        return;
    }

    foreach!(cell, pubobjspec_list, {
        let schemaid: Oid;
        let search_path: *mut List;

        pubobj = *lfirst(cell) as *mut PublicationObjSpec;

        match (*pubobj).pubobjtype {
            PUBLICATIONOBJ_EXCEPT_TABLE => {
                (*(*pubobj).pubtable).except = true;
                *exceptrels = lappend(*exceptrels, (*pubobj).pubtable.cast());
            }
            PUBLICATIONOBJ_TABLE => {
                (*(*pubobj).pubtable).except = false;
                *rels = lappend(*rels, (*pubobj).pubtable.cast());
            }
            PUBLICATIONOBJ_TABLES_IN_SCHEMA => {
                schemaid = get_namespace_oid((*pubobj).name, false);

                /* Filter out duplicates if user specifies "sch1, sch1" */
                *schemas = list_append_unique_oid(*schemas, schemaid);
            }
            PUBLICATIONOBJ_TABLES_IN_CUR_SCHEMA => {
                search_path = fetch_search_path(false);
                if search_path == NIL {
                    /* nothing valid in search_path? */
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_UNDEFINED_SCHEMA),
                        errmsg!("no schema has been selected for CURRENT_SCHEMA")
                    );
                }

                schemaid = linitial_oid(search_path);
                list_free(search_path);

                /* Filter out duplicates if user specifies "sch1, sch1" */
                *schemas = list_append_unique_oid(*schemas, schemaid);
            }
            _ => {
                /* shouldn't happen */
                elog!(
                    ERROR,
                    "invalid publication object type %d",
                    (*pubobj).pubobjtype as c_int
                );
            }
        }
    });
}

/*
 * Returns true if any of the columns used in the row filter WHERE expression is
 * not part of REPLICA IDENTITY, false otherwise.
 */
unsafe extern "C" fn contain_invalid_rfcolumn_walker(
    node: *mut Node,
    context: *mut rf_context,
) -> bool {
    if node.is_null() {
        return false;
    }

    if IsA(node, T_Var) {
        let var: *mut Var = node as *mut Var;
        let mut attnum: AttrNumber = (*var).varattno;

        /*
         * If pubviaroot is true, we are validating the row filter of the
         * parent table, but the bitmap contains the replica identity
         * information of the child table. So, get the column number of the
         * child table as parent and child column order could be different.
         */
        if (*context).pubviaroot {
            let colname: *mut c_char = get_attname((*context).parentid, attnum, false);

            attnum = get_attnum((*context).relid, colname);
        }

        /* an int16 minus a small constant, computed in int: cannot overflow */
        if !bms_is_member(
            attnum as c_int - FirstLowInvalidHeapAttributeNumber,
            (*context).bms_replident,
        ) {
            return true;
        }
    }

    expression_tree_walker(node, contain_invalid_rfcolumn_walker, context)
}

/*
 * Check if all columns referenced in the filter expression are part of the
 * REPLICA IDENTITY index or not.
 *
 * Returns true if any invalid column is found.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pub_rf_contains_invalid_column(
    pubid: Oid,
    relation: Relation,
    ancestors: *mut List,
    pubviaroot: bool,
) -> bool {
    let rftuple: HeapTuple;
    let relid: Oid = RelationGetRelid(relation);
    let mut publish_as_relid: Oid = RelationGetRelid(relation);
    let mut result: bool = false;
    let rfdatum: Datum;
    let mut rfisnull: bool = false; /* uninitialized in the C */

    /*
     * FULL means all columns are in the REPLICA IDENTITY, so all columns are
     * allowed in the row filter and we can skip the validation.
     */
    if (*(*relation).rd_rel).relreplident as c_int == REPLICA_IDENTITY_FULL as c_int {
        return false;
    }

    /*
     * For a partition, if pubviaroot is true, find the topmost ancestor that
     * is published via this publication as we need to use its row filter
     * expression to filter the partition's changes.
     *
     * Note that even though the row filter used is for an ancestor, the
     * REPLICA IDENTITY used will be for the actual child table.
     */
    if pubviaroot && (*(*relation).rd_rel).relispartition {
        publish_as_relid = GetTopMostAncestorInPublication(pubid, ancestors, null_mut());

        if !OidIsValid(publish_as_relid) {
            publish_as_relid = relid;
        }
    }

    rftuple = SearchSysCache2(
        PUBLICATIONRELMAP,
        ObjectIdGetDatum(publish_as_relid),
        ObjectIdGetDatum(pubid),
    );

    if !HeapTupleIsValid(rftuple) {
        return false;
    }

    rfdatum = SysCacheGetAttr(
        PUBLICATIONRELMAP,
        rftuple,
        Anum_pg_publication_rel_prqual as AttrNumber,
        &raw mut rfisnull,
    );

    if !rfisnull {
        /* rf_context context = {0}; */
        let mut context: rf_context = rf_context {
            bms_replident: null_mut(),
            pubviaroot: false,
            relid: 0,
            parentid: 0,
        };
        let rfnode: *mut Node;
        #[allow(unused_assignments)] /* the C's initializer, never read */
        let mut bms: *mut Bitmapset = null_mut();

        context.pubviaroot = pubviaroot;
        context.parentid = publish_as_relid;
        context.relid = relid;

        /* Remember columns that are part of the REPLICA IDENTITY */
        bms = RelationGetIndexAttrBitmap(relation, INDEX_ATTR_BITMAP_IDENTITY_KEY);

        context.bms_replident = bms;
        rfnode = stringToNode(TextDatumGetCString(rfdatum)) as *mut Node;
        result = contain_invalid_rfcolumn_walker(rfnode, &raw mut context);
    }

    ReleaseSysCache(rftuple);

    result
}

/*
 * Check for invalid columns in the publication table definition.
 *
 * This function evaluates two conditions:
 *
 * 1. Ensures that all columns referenced in the REPLICA IDENTITY are covered
 *    by the column list. If any column is missing, *invalid_column_list is set
 *    to true.
 * 2. Ensures that all the generated columns referenced in the REPLICA IDENTITY
 *    are published, either by being explicitly named in the column list or, if
 *    no column list is specified, by setting the option
 *    publish_generated_columns to stored. If any unpublished
 *    generated column is found, *invalid_gen_col is set to true.
 *
 * Returns true if any of the above conditions are not met.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pub_contains_invalid_column(
    pubid: Oid,
    relation: Relation,
    ancestors: *mut List,
    pubviaroot: bool,
    pubgencols_type: c_char,
    invalid_column_list: *mut bool,
    invalid_gen_col: *mut bool,
) -> bool {
    let relid: Oid = RelationGetRelid(relation);
    let mut publish_as_relid: Oid = RelationGetRelid(relation);
    let idattrs: *mut Bitmapset;
    let mut columns: *mut Bitmapset = null_mut();
    let desc: TupleDesc = RelationGetDescr(relation);
    let pub_: *mut Publication;
    let mut x: c_int;

    *invalid_column_list = false;
    *invalid_gen_col = false;

    /*
     * For a partition, if pubviaroot is true, find the topmost ancestor that
     * is published via this publication as we need to use its column list for
     * the changes.
     *
     * Note that even though the column list used is for an ancestor, the
     * REPLICA IDENTITY used will be for the actual child table.
     */
    if pubviaroot && (*(*relation).rd_rel).relispartition {
        publish_as_relid = GetTopMostAncestorInPublication(pubid, ancestors, null_mut());

        if !OidIsValid(publish_as_relid) {
            publish_as_relid = relid;
        }
    }

    /* Fetch the column list */
    pub_ = GetPublication(pubid);
    check_and_fetch_column_list(pub_, publish_as_relid, null_mut(), &raw mut columns);

    if (*(*relation).rd_rel).relreplident as c_int == REPLICA_IDENTITY_FULL as c_int {
        /* With REPLICA IDENTITY FULL, no column list is allowed. */
        *invalid_column_list = !columns.is_null();

        /*
         * As we don't allow a column list with REPLICA IDENTITY FULL, the
         * publish_generated_columns option must be set to stored if the table
         * has any stored generated columns.
         */
        if pubgencols_type as c_int != PUBLISH_GENCOLS_STORED as c_int
            && !(*(*relation).rd_att).constr.is_null()
            && (*(*(*relation).rd_att).constr).has_generated_stored
        {
            *invalid_gen_col = true;
        }

        /*
         * Virtual generated columns are currently not supported for logical
         * replication at all.
         */
        if !(*(*relation).rd_att).constr.is_null()
            && (*(*(*relation).rd_att).constr).has_generated_virtual
        {
            *invalid_gen_col = true;
        }

        if *invalid_gen_col && *invalid_column_list {
            return true;
        }
    }

    /* Remember columns that are part of the REPLICA IDENTITY */
    idattrs = RelationGetIndexAttrBitmap(relation, INDEX_ATTR_BITMAP_IDENTITY_KEY);

    /*
     * Attnums in the bitmap returned by RelationGetIndexAttrBitmap are offset
     * (to handle system columns the usual way), while column list does not
     * use offset, so we can't do bms_is_subset(). Instead, we have to loop
     * over the idattrs and check all of them are in the list.
     */
    x = -1;
    loop {
        x = bms_next_member(idattrs, x);
        if x < 0 {
            break;
        }
        /* x is a member (>= 0) plus a small negative constant: no overflow */
        let mut attnum: AttrNumber = (x + FirstLowInvalidHeapAttributeNumber) as AttrNumber;
        /* an int16 minus 1, computed in int: no overflow */
        let att: Form_pg_attribute = TupleDescAttr(desc, attnum as c_int - 1);

        if columns.is_null() {
            /*
             * The publish_generated_columns option must be set to stored if
             * the REPLICA IDENTITY contains any stored generated column.
             */
            if (*att).attgenerated as c_int == ATTRIBUTE_GENERATED_STORED as c_int
                && pubgencols_type as c_int != PUBLISH_GENCOLS_STORED as c_int
            {
                *invalid_gen_col = true;
                break;
            }

            /*
             * The equivalent setting for virtual generated columns does not
             * exist yet.
             */
            if (*att).attgenerated as c_int == ATTRIBUTE_GENERATED_VIRTUAL as c_int {
                *invalid_gen_col = true;
                break;
            }

            /* Skip validating the column list since it is not defined */
            continue;
        }

        /*
         * If pubviaroot is true, we are validating the column list of the
         * parent table, but the bitmap contains the replica identity
         * information of the child table. The parent/child attnums may not
         * match, so translate them to the parent - get the attname from the
         * child, and look it up in the parent.
         */
        if pubviaroot {
            /* attribute name in the child table */
            let colname: *mut c_char = get_attname(relid, attnum, false);

            /*
             * Determine the attnum for the attribute name in parent (we are
             * using the column list defined on the parent).
             */
            attnum = get_attnum(publish_as_relid, colname);
        }

        /* replica identity column, not covered by the column list */
        *invalid_column_list |= !bms_is_member(attnum as c_int, columns);

        if *invalid_column_list && *invalid_gen_col {
            break;
        }
    }

    bms_free(columns);
    bms_free(idattrs);

    *invalid_column_list || *invalid_gen_col
}

/*
 * Invalidate entries in the RelationSyncCache for relations included in the
 * specified publication, either via FOR TABLE or FOR TABLES IN SCHEMA.
 *
 * If 'puballtables' is true, invalidate all cache entries.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn InvalidatePubRelSyncCache(pubid: Oid, puballtables: bool) {
    if puballtables {
        CacheInvalidateRelSyncAll();
    } else {
        #[allow(unused_assignments)] /* the C's initializer, never read */
        let mut relids: *mut List = NIL;
        #[allow(unused_assignments)] /* the C's initializer, never read */
        let mut schemarelids: *mut List = NIL;

        /*
         * For partitioned tables, we must invalidate all partitions and
         * itself. WAL records for INSERT/UPDATE/DELETE specify leaf tables as
         * a target. However, WAL records for TRUNCATE specify both a root and
         * its leaves.
         */
        relids = GetIncludedPublicationRelations(pubid, PUBLICATION_PART_ALL);
        schemarelids = GetAllSchemaPublicationRelations(pubid, PUBLICATION_PART_ALL);

        relids = list_concat_unique_oid(relids, schemarelids);

        /* Invalidate the relsyncache */
        foreach_oid!(relid, relid__state, relids, {
            CacheInvalidateRelSync(relid);
        });
    }
}

/* check_functions_in_node callback */
#[allow(unused_variables)] /* context is unused in the C too */
unsafe extern "C" fn contain_mutable_or_user_functions_checker(
    func_id: Oid,
    context: *mut c_void,
) -> bool {
    func_volatile(func_id) as c_int != PROVOLATILE_IMMUTABLE as c_int
        || func_id >= FirstNormalObjectId as Oid
}

/*
 * The row filter walker checks if the row filter expression is a "simple
 * expression".
 *
 * It allows only simple or compound expressions such as:
 * - (Var Op Const)
 * - (Var Op Var)
 * - (Var Op Const) AND/OR (Var Op Const)
 * - etc
 * (where Var is a column of the table this filter belongs to)
 *
 * The simple expression has the following restrictions:
 * - User-defined operators are not allowed;
 * - User-defined functions are not allowed;
 * - User-defined types are not allowed;
 * - User-defined collations are not allowed;
 * - Non-immutable built-in functions are not allowed;
 * - System columns are not allowed.
 *
 * NOTES
 *
 * We don't allow user-defined functions/operators/types/collations because
 * (a) if a user drops a user-defined object used in a row filter expression or
 * if there is any other error while using it, the logical decoding
 * infrastructure won't be able to recover from such an error even if the
 * object is recreated again because a historic snapshot is used to evaluate
 * the row filter;
 * (b) a user-defined function can be used to access tables that could have
 * unpleasant results because a historic snapshot is used. That's why only
 * immutable built-in functions are allowed in row filter expressions.
 *
 * We don't allow system columns because currently, we don't have that
 * information in the tuple passed to downstream. Also, as we don't replicate
 * those to subscribers, there doesn't seem to be a need for a filter on those
 * columns.
 *
 * We can allow other node types after more analysis and testing.
 */
unsafe extern "C" fn check_simple_rowfilter_expr_walker(
    node: *mut Node,
    pstate: *mut ParseState,
) -> bool {
    pg_func!(check_simple_rowfilter_expr_walker);
    let mut errdetail_msg: *mut c_char = null_mut();

    if node.is_null() {
        return false;
    }

    match nodeTag(node) {
        T_Var => {
            /* System columns are not allowed. */
            if ((*(node as *mut Var)).varattno as c_int) < InvalidAttrNumber {
                errdetail_msg = gettext(c"System columns are not allowed.".as_ptr());
            }
        }
        T_OpExpr | T_DistinctExpr | T_NullIfExpr => {
            /* OK, except user-defined operators are not allowed. */
            if (*(node as *mut OpExpr)).opno >= FirstNormalObjectId as Oid {
                errdetail_msg = gettext(c"User-defined operators are not allowed.".as_ptr());
            }
        }
        T_ScalarArrayOpExpr => {
            /* OK, except user-defined operators are not allowed. */
            if (*(node as *mut ScalarArrayOpExpr)).opno >= FirstNormalObjectId as Oid {
                errdetail_msg = gettext(c"User-defined operators are not allowed.".as_ptr());
            }

            /*
             * We don't need to check the hashfuncid and negfuncid of
             * ScalarArrayOpExpr as those functions are only built for a
             * subquery.
             */
        }
        T_RowCompareExpr => {
            let mut opid: *mut ListCell;

            /* OK, except user-defined operators are not allowed. */
            foreach!(opid, (*(node as *mut RowCompareExpr)).opnos, {
                if lfirst_oid(opid) >= FirstNormalObjectId as Oid {
                    errdetail_msg = gettext(c"User-defined operators are not allowed.".as_ptr());
                    break;
                }
            });
        }
        T_Const | T_FuncExpr | T_BoolExpr | T_RelabelType | T_CollateExpr | T_CaseExpr
        | T_CaseTestExpr | T_ArrayExpr | T_RowExpr | T_CoalesceExpr | T_MinMaxExpr | T_XmlExpr
        | T_NullTest | T_BooleanTest | T_List => { /* OK, supported */ }
        _ => {
            errdetail_msg = gettext(
                c"Only columns, constants, built-in operators, built-in data types, built-in collations, and immutable built-in functions are allowed.".as_ptr(),
            );
        }
    }

    /*
     * For all the supported nodes, if we haven't already found a problem,
     * check the types, functions, and collations used in it.  We check List
     * by walking through each element.
     */
    if errdetail_msg.is_null() && !IsA(node, T_List) {
        if exprType(node) >= FirstNormalObjectId as Oid {
            errdetail_msg = gettext(c"User-defined types are not allowed.".as_ptr());
        } else if check_functions_in_node(
            node,
            Some(contain_mutable_or_user_functions_checker),
            pstate.cast::<c_void>(),
        ) {
            errdetail_msg =
                gettext(c"User-defined or built-in mutable functions are not allowed.".as_ptr());
        } else if exprCollation(node) >= FirstNormalObjectId as Oid
            || exprInputCollation(node) >= FirstNormalObjectId as Oid
        {
            errdetail_msg = gettext(c"User-defined collations are not allowed.".as_ptr());
        }
    }

    /*
     * If we found a problem in this node, throw error now. Otherwise keep
     * going.
     */
    if !errdetail_msg.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("invalid publication WHERE expression"),
            errdetail_internal!("%s", errdetail_msg),
            parser_errposition(pstate, exprLocation(node))
        );
    }

    expression_tree_walker(node, check_simple_rowfilter_expr_walker, pstate)
}

/*
 * Check if the row filter expression is a "simple expression".
 *
 * See check_simple_rowfilter_expr_walker for details.
 */
unsafe fn check_simple_rowfilter_expr(node: *mut Node, pstate: *mut ParseState) -> bool {
    check_simple_rowfilter_expr_walker(node, pstate)
}

/*
 * Transform the publication WHERE expression for all the relations in the list,
 * ensuring it is coerced to boolean and necessary collation information is
 * added if required, and add a new nsitem/RTE for the associated relation to
 * the ParseState's namespace list.
 *
 * Also check the publication row filter expression and throw an error if
 * anything not permitted or unexpected is encountered.
 */
unsafe fn TransformPubWhereClauses(
    tables: *mut List,
    queryString: *const c_char,
    pubviaroot: bool,
) {
    pg_func!(TransformPubWhereClauses);
    let mut lc: *mut ListCell;

    foreach!(lc, tables, {
        let nsitem: *mut ParseNamespaceItem;
        let mut whereclause: *mut Node = null_mut();
        let pstate: *mut ParseState;
        let pri: *mut PublicationRelInfo = *lfirst(lc) as *mut PublicationRelInfo;

        if (*pri).whereClause.is_null() {
            continue;
        }

        /*
         * If the publication doesn't publish changes via the root partitioned
         * table, the partition's row filter will be used. So disallow using
         * WHERE clause on partitioned table in this case.
         */
        if !pubviaroot
            && (*(*(*pri).relation).rd_rel).relkind as c_int == RELKIND_PARTITIONED_TABLE as c_int
        {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!(
                    "cannot use publication WHERE clause for relation \"%s\"",
                    RelationGetRelationName((*pri).relation)
                ),
                errdetail!(
                    "WHERE clause cannot be used for a partitioned table when %s is false.",
                    c"publish_via_partition_root".as_ptr()
                )
            );
        }

        /*
         * A fresh pstate is required so that we only have "this" table in its
         * rangetable
         */
        pstate = make_parsestate(null_mut());
        (*pstate).p_sourcetext = queryString;
        nsitem = addRangeTableEntryForRelation(
            pstate,
            (*pri).relation,
            AccessShareLock,
            null_mut(),
            false,
            false,
        );
        addNSItemToQuery(pstate, nsitem, false, true, true);

        whereclause = transformWhereClause(
            pstate,
            copyObject((*pri).whereClause),
            EXPR_KIND_WHERE,
            c"PUBLICATION WHERE".as_ptr(),
        );

        /* Fix up collation information */
        assign_expr_collations(pstate, whereclause);

        whereclause = expand_generated_columns_in_expr(whereclause, (*pri).relation, 1);

        /*
         * We allow only simple expressions in row filters. See
         * check_simple_rowfilter_expr_walker.
         */
        check_simple_rowfilter_expr(whereclause, pstate);

        free_parsestate(pstate);

        (*pri).whereClause = whereclause;
    });
}

/*
 * Given a list of tables that are going to be added to a publication,
 * verify that they fulfill the necessary preconditions, namely: no tables
 * have a column list if any schema is published; and partitioned tables do
 * not have column lists if publish_via_partition_root is not set.
 *
 * 'publish_schema' indicates that the publication contains any TABLES IN
 * SCHEMA elements (newly added in this command, or preexisting).
 * 'pubviaroot' is the value of publish_via_partition_root.
 */
unsafe fn CheckPubRelationColumnList(
    pubname: *mut c_char,
    tables: *mut List,
    publish_schema: bool,
    pubviaroot: bool,
) {
    pg_func!(CheckPubRelationColumnList);
    let mut lc: *mut ListCell;

    foreach!(lc, tables, {
        let pri: *mut PublicationRelInfo = *lfirst(lc) as *mut PublicationRelInfo;

        if (*pri).columns == NIL {
            continue;
        }

        /*
         * Disallow specifying column list if any schema is in the
         * publication.
         *
         * XXX We could instead just forbid the case when the publication
         * tries to publish the table with a column list and a schema for that
         * table. However, if we do that then we need a restriction during
         * ALTER TABLE ... SET SCHEMA to prevent such a case which doesn't
         * seem to be a good idea.
         */
        if publish_schema {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!(
                    "cannot use column list for relation \"%s.%s\" in publication \"%s\"",
                    get_namespace_name(RelationGetNamespace((*pri).relation)),
                    RelationGetRelationName((*pri).relation),
                    pubname
                ),
                errdetail!(
                    "Column lists cannot be specified in publications containing FOR TABLES IN SCHEMA elements."
                )
            );
        }

        /*
         * If the publication doesn't publish changes via the root partitioned
         * table, the partition's column list will be used. So disallow using
         * a column list on the partitioned table in this case.
         */
        if !pubviaroot
            && (*(*(*pri).relation).rd_rel).relkind as c_int == RELKIND_PARTITIONED_TABLE as c_int
        {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!(
                    "cannot use column list for relation \"%s.%s\" in publication \"%s\"",
                    get_namespace_name(RelationGetNamespace((*pri).relation)),
                    RelationGetRelationName((*pri).relation),
                    pubname
                ),
                errdetail!(
                    "Column lists cannot be specified for partitioned tables when %s is false.",
                    c"publish_via_partition_root".as_ptr()
                )
            );
        }
    });
}

/*
 * Create new publication.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CreatePublication(
    pstate: *mut ParseState,
    stmt: *mut CreatePublicationStmt,
) -> ObjectAddress {
    pg_func!(CreatePublication);
    let rel: Relation;
    let mut myself = MaybeUninit::<ObjectAddress>::uninit();
    let mut puboid: Oid;
    let mut nulls: [bool; Natts_pg_publication as usize] = [false; Natts_pg_publication as usize]; /* uninitialized in the C */
    let mut values: [Datum; Natts_pg_publication as usize] = [0; Natts_pg_publication as usize]; /* uninitialized in the C */
    let tup: HeapTuple;
    let mut publish_given: bool = false; /* uninitialized in the C */
    let mut pubactions = MaybeUninit::<PublicationActions>::uninit();
    let mut publish_via_partition_root_given: bool = false; /* uninitialized in the C */
    let mut publish_via_partition_root: bool = false; /* uninitialized in the C */
    let mut publish_generated_columns_given: bool = false; /* uninitialized in the C */
    let mut publish_generated_columns: c_char = 0; /* uninitialized in the C */
    let aclresult: AclResult;
    let mut relations: *mut List = NIL;
    let mut exceptrelations: *mut List = NIL;
    let mut schemaidlist: *mut List = NIL;

    /* must have CREATE privilege on database */
    aclresult = object_aclcheck(
        DatabaseRelationId as Oid,
        MyDatabaseId,
        GetUserId(),
        ACL_CREATE as AclMode,
    );
    if aclresult != ACLCHECK_OK {
        aclcheck_error(aclresult, OBJECT_DATABASE, get_database_name(MyDatabaseId));
    }

    /* FOR ALL TABLES and FOR ALL SEQUENCES requires superuser */
    if !superuser() {
        if (*stmt).for_all_tables || (*stmt).for_all_sequences {
            ereport!(
                ERROR,
                errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
                errmsg!(
                    "must be superuser to create a FOR ALL TABLES or ALL SEQUENCES publication"
                )
            );
        }
    }

    rel = table_open(PublicationRelationId as Oid, RowExclusiveLock);

    /* Check if name is used */
    puboid = GetSysCacheOid1(
        PUBLICATIONNAME,
        Anum_pg_publication_oid as AttrNumber,
        CStringGetDatum((*stmt).pubname),
    );
    if OidIsValid(puboid) {
        ereport!(
            ERROR,
            errcode(ERRCODE_DUPLICATE_OBJECT),
            errmsg!("publication \"%s\" already exists", (*stmt).pubname)
        );
    }

    /* Form a tuple. */
    memset(values.as_mut_ptr().cast(), 0, size_of_val(&values));
    memset(
        nulls.as_mut_ptr().cast(),
        false as c_int,
        size_of_val(&nulls),
    );

    values[(Anum_pg_publication_pubname - 1) as usize] =
        DirectFunctionCall1(namein, CStringGetDatum((*stmt).pubname));
    values[(Anum_pg_publication_pubowner - 1) as usize] = ObjectIdGetDatum(GetUserId());

    parse_publication_options(
        pstate,
        (*stmt).options,
        &raw mut publish_given,
        pubactions.as_mut_ptr(),
        &raw mut publish_via_partition_root_given,
        &raw mut publish_via_partition_root,
        &raw mut publish_generated_columns_given,
        &raw mut publish_generated_columns,
    );

    if (*stmt).for_all_sequences
        && (publish_given || publish_via_partition_root_given || publish_generated_columns_given)
    {
        ereport!(
            NOTICE,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!(
                "publication parameters are not applicable to sequence synchronization and will be ignored for sequences"
            )
        );
    }

    puboid = GetNewOidWithIndex(
        rel,
        PublicationObjectIndexId as Oid,
        Anum_pg_publication_oid as AttrNumber,
    );
    values[(Anum_pg_publication_oid - 1) as usize] = ObjectIdGetDatum(puboid);
    values[(Anum_pg_publication_puballtables - 1) as usize] = BoolGetDatum((*stmt).for_all_tables);
    values[(Anum_pg_publication_puballsequences - 1) as usize] =
        BoolGetDatum((*stmt).for_all_sequences);
    values[(Anum_pg_publication_pubinsert - 1) as usize] =
        BoolGetDatum((*pubactions.as_ptr()).pubinsert);
    values[(Anum_pg_publication_pubupdate - 1) as usize] =
        BoolGetDatum((*pubactions.as_ptr()).pubupdate);
    values[(Anum_pg_publication_pubdelete - 1) as usize] =
        BoolGetDatum((*pubactions.as_ptr()).pubdelete);
    values[(Anum_pg_publication_pubtruncate - 1) as usize] =
        BoolGetDatum((*pubactions.as_ptr()).pubtruncate);
    values[(Anum_pg_publication_pubviaroot - 1) as usize] =
        BoolGetDatum(publish_via_partition_root);
    values[(Anum_pg_publication_pubgencols - 1) as usize] = CharGetDatum(publish_generated_columns);

    tup = heap_form_tuple(RelationGetDescr(rel), values.as_ptr(), nulls.as_ptr());

    /* Insert tuple into catalog. */
    CatalogTupleInsert(rel, tup);
    heap_freetuple(tup);

    recordDependencyOnOwner(PublicationRelationId as Oid, puboid, GetUserId());

    ObjectAddressSet(myself.as_mut_ptr(), PublicationRelationId as Oid, puboid);

    /* Make the changes visible. */
    CommandCounterIncrement();

    /* Associate objects with the publication. */
    ObjectsInPublicationToOids(
        (*stmt).pubobjects,
        pstate,
        &raw mut relations,
        &raw mut exceptrelations,
        &raw mut schemaidlist,
    );

    if (*stmt).for_all_tables {
        /* Process EXCEPT table list */
        if exceptrelations != NIL {
            let rels: *mut List;

            rels = OpenTableList(exceptrelations);
            PublicationAddTables(puboid, rels, true, null_mut());
            CloseTableList(rels);
        }

        /*
         * Invalidate relcache so that publication info is rebuilt. Sequences
         * publication doesn't require invalidation, as replica identity
         * checks don't apply to them.
         */
        CacheInvalidateRelcacheAll();
    } else if !(*stmt).for_all_sequences {
        /* FOR TABLES IN SCHEMA requires superuser */
        if schemaidlist != NIL && !superuser() {
            ereport!(
                ERROR,
                errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
                errmsg!("must be superuser to create FOR TABLES IN SCHEMA publication")
            );
        }

        if relations != NIL {
            let rels: *mut List;

            rels = OpenTableList(relations);
            TransformPubWhereClauses(rels, (*pstate).p_sourcetext, publish_via_partition_root);

            CheckPubRelationColumnList(
                (*stmt).pubname,
                rels,
                schemaidlist != NIL,
                publish_via_partition_root,
            );

            PublicationAddTables(puboid, rels, true, null_mut());
            CloseTableList(rels);
        }

        if schemaidlist != NIL {
            /*
             * Schema lock is held until the publication is created to prevent
             * concurrent schema deletion.
             */
            LockSchemaList(schemaidlist);
            PublicationAddSchemas(puboid, schemaidlist, true, null_mut());
        }
    }

    table_close(rel, RowExclusiveLock);

    InvokeObjectPostCreateHook(PublicationRelationId as Oid, puboid, 0);

    /*
     * We don't need this warning message when wal_level >= 'replica' since
     * logical decoding is automatically enabled up on a logical slot
     * creation.
     */
    if wal_level < WAL_LEVEL_REPLICA as c_int {
        ereport!(
            WARNING,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("logical decoding must be enabled to publish logical changes"),
            errhint!(
                "Before creating subscriptions, ensure that \"wal_level\" is set to \"replica\" or higher."
            )
        );
    }

    myself.assume_init()
}

/*
 * Change options of a publication.
 */
unsafe fn AlterPublicationOptions(
    pstate: *mut ParseState,
    stmt: *mut AlterPublicationStmt,
    rel: Relation,
    mut tup: HeapTuple,
) {
    pg_func!(AlterPublicationOptions);
    let mut nulls: [bool; Natts_pg_publication as usize] = [false; Natts_pg_publication as usize]; /* uninitialized in the C */
    let mut replaces: [bool; Natts_pg_publication as usize] =
        [false; Natts_pg_publication as usize]; /* uninitialized in the C */
    let mut values: [Datum; Natts_pg_publication as usize] = [0; Natts_pg_publication as usize]; /* uninitialized in the C */
    let mut publish_given: bool = false; /* uninitialized in the C */
    let mut pubactions = MaybeUninit::<PublicationActions>::uninit();
    let mut publish_via_partition_root_given: bool = false; /* uninitialized in the C */
    let mut publish_via_partition_root: bool = false; /* uninitialized in the C */
    let mut publish_generated_columns_given: bool = false; /* uninitialized in the C */
    let mut publish_generated_columns: c_char = 0; /* uninitialized in the C */
    let mut obj = MaybeUninit::<ObjectAddress>::uninit();
    let mut pubform: Form_pg_publication;
    let mut root_relids: *mut List = NIL;
    let mut lc: *mut ListCell;

    pubform = GETSTRUCT(tup) as Form_pg_publication;

    parse_publication_options(
        pstate,
        (*stmt).options,
        &raw mut publish_given,
        pubactions.as_mut_ptr(),
        &raw mut publish_via_partition_root_given,
        &raw mut publish_via_partition_root,
        &raw mut publish_generated_columns_given,
        &raw mut publish_generated_columns,
    );

    if (*pubform).puballsequences
        && (publish_given || publish_via_partition_root_given || publish_generated_columns_given)
    {
        ereport!(
            NOTICE,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!(
                "publication parameters are not applicable to sequence synchronization and will be ignored for sequences"
            )
        );
    }

    /*
     * If the publication doesn't publish changes via the root partitioned
     * table, the partition's row filter and column list will be used. So
     * disallow using WHERE clause and column lists on partitioned table in
     * this case.
     */
    if !(*pubform).puballtables && publish_via_partition_root_given && !publish_via_partition_root {
        root_relids = GetIncludedPublicationRelations((*pubform).oid, PUBLICATION_PART_ROOT);

        foreach!(lc, root_relids, {
            let relid: Oid = lfirst_oid(lc);
            let rftuple: HeapTuple;
            let relkind: c_char;
            let relname: *mut c_char;
            let has_rowfilter: bool;
            let has_collist: bool;

            /*
             * Beware: we don't have lock on the relations, so cope silently
             * with the cache lookups returning NULL.
             */

            rftuple = SearchSysCache2(
                PUBLICATIONRELMAP,
                ObjectIdGetDatum(relid),
                ObjectIdGetDatum((*pubform).oid),
            );
            if !HeapTupleIsValid(rftuple) {
                continue;
            }
            has_rowfilter = !heap_attisnull(rftuple, Anum_pg_publication_rel_prqual, null_mut());
            has_collist = !heap_attisnull(rftuple, Anum_pg_publication_rel_prattrs, null_mut());
            if !has_rowfilter && !has_collist {
                ReleaseSysCache(rftuple);
                continue;
            }

            relkind = get_rel_relkind(relid);
            if relkind as c_int != RELKIND_PARTITIONED_TABLE as c_int {
                ReleaseSysCache(rftuple);
                continue;
            }
            relname = get_rel_name(relid);
            if relname.is_null() {
                /* table concurrently dropped */
                ReleaseSysCache(rftuple);
                continue;
            }

            if has_rowfilter {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!(
                        "cannot set parameter \"%s\" to false for publication \"%s\"",
                        c"publish_via_partition_root".as_ptr(),
                        (*stmt).pubname
                    ),
                    errdetail!(
                        "The publication contains a WHERE clause for partitioned table \"%s\", which is not allowed when \"%s\" is false.",
                        relname,
                        c"publish_via_partition_root".as_ptr()
                    )
                );
            }
            Assert!(has_collist);
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!(
                    "cannot set parameter \"%s\" to false for publication \"%s\"",
                    c"publish_via_partition_root".as_ptr(),
                    (*stmt).pubname
                ),
                errdetail!(
                    "The publication contains a column list for partitioned table \"%s\", which is not allowed when \"%s\" is false.",
                    relname,
                    c"publish_via_partition_root".as_ptr()
                )
            );
        });
    }

    /* Everything ok, form a new tuple. */
    memset(values.as_mut_ptr().cast(), 0, size_of_val(&values));
    memset(
        nulls.as_mut_ptr().cast(),
        false as c_int,
        size_of_val(&nulls),
    );
    memset(
        replaces.as_mut_ptr().cast(),
        false as c_int,
        size_of_val(&replaces),
    );

    if publish_given {
        values[(Anum_pg_publication_pubinsert - 1) as usize] =
            BoolGetDatum((*pubactions.as_ptr()).pubinsert);
        replaces[(Anum_pg_publication_pubinsert - 1) as usize] = true;

        values[(Anum_pg_publication_pubupdate - 1) as usize] =
            BoolGetDatum((*pubactions.as_ptr()).pubupdate);
        replaces[(Anum_pg_publication_pubupdate - 1) as usize] = true;

        values[(Anum_pg_publication_pubdelete - 1) as usize] =
            BoolGetDatum((*pubactions.as_ptr()).pubdelete);
        replaces[(Anum_pg_publication_pubdelete - 1) as usize] = true;

        values[(Anum_pg_publication_pubtruncate - 1) as usize] =
            BoolGetDatum((*pubactions.as_ptr()).pubtruncate);
        replaces[(Anum_pg_publication_pubtruncate - 1) as usize] = true;
    }

    if publish_via_partition_root_given {
        values[(Anum_pg_publication_pubviaroot - 1) as usize] =
            BoolGetDatum(publish_via_partition_root);
        replaces[(Anum_pg_publication_pubviaroot - 1) as usize] = true;
    }

    if publish_generated_columns_given {
        values[(Anum_pg_publication_pubgencols - 1) as usize] =
            CharGetDatum(publish_generated_columns);
        replaces[(Anum_pg_publication_pubgencols - 1) as usize] = true;
    }

    tup = heap_modify_tuple(
        tup,
        RelationGetDescr(rel),
        values.as_ptr(),
        nulls.as_ptr(),
        replaces.as_ptr(),
    );

    /* Update the catalog. */
    CatalogTupleUpdate(rel, &raw mut (*tup).t_self, tup);

    CommandCounterIncrement();

    pubform = GETSTRUCT(tup) as Form_pg_publication;

    /* Invalidate the relcache. */
    if (*pubform).puballtables {
        CacheInvalidateRelcacheAll();
    } else {
        let mut relids: *mut List = NIL;
        #[allow(unused_assignments)] /* the C's initializer, never read */
        let mut schemarelids: *mut List = NIL;

        /*
         * For any partitioned tables contained in the publication, we must
         * invalidate all partitions contained in the respective partition
         * trees, not just those explicitly mentioned in the publication.
         */
        if root_relids == NIL {
            relids = GetIncludedPublicationRelations((*pubform).oid, PUBLICATION_PART_ALL);
        } else {
            /*
             * We already got tables explicitly mentioned in the publication.
             * Now get all partitions for the partitioned table in the list.
             */
            foreach!(lc, root_relids, {
                relids =
                    GetPubPartitionOptionRelations(relids, PUBLICATION_PART_ALL, lfirst_oid(lc));
            });
        }

        schemarelids = GetAllSchemaPublicationRelations((*pubform).oid, PUBLICATION_PART_ALL);
        relids = list_concat_unique_oid(relids, schemarelids);

        InvalidatePublicationRels(relids);
    }

    ObjectAddressSet(
        obj.as_mut_ptr(),
        PublicationRelationId as Oid,
        (*pubform).oid,
    );
    EventTriggerCollectSimpleCommand(obj.assume_init(), InvalidObjectAddress, stmt as *const Node);

    InvokeObjectPostAlterHook(PublicationRelationId as Oid, (*pubform).oid, 0);
}

/*
 * Invalidate the relations.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn InvalidatePublicationRels(relids: *mut List) {
    /*
     * We don't want to send too many individual messages, at some point it's
     * cheaper to just reset whole relcache.
     */
    if list_length(relids) < MAX_RELCACHE_INVAL_MSGS {
        let mut lc: *mut ListCell;

        foreach!(lc, relids, {
            CacheInvalidateRelcacheByRelid(lfirst_oid(lc));
        });
    } else {
        CacheInvalidateRelcacheAll();
    }
}

/*
 * Add or remove table to/from publication.
 */
unsafe fn AlterPublicationTables(
    stmt: *mut AlterPublicationStmt,
    tup: HeapTuple,
    tables: *mut List,
    queryString: *const c_char,
    mut publish_schema: bool,
) {
    #[allow(unused_assignments)] /* the C's initializer, never read */ let mut rels: *mut List =
        NIL;
    let pubform: Form_pg_publication = GETSTRUCT(tup) as Form_pg_publication;
    let pubid: Oid = (*pubform).oid;

    /*
     * Nothing to do if no objects, except in SET: for that it is quite
     * possible that user has not specified any tables in which case we need
     * to remove all the existing tables.
     */
    if tables.is_null() && (*stmt).action != AP_SetObjects {
        return;
    }

    rels = OpenTableList(tables);

    if (*stmt).action == AP_AddObjects {
        TransformPubWhereClauses(rels, queryString, (*pubform).pubviaroot);

        publish_schema |= is_schema_publication(pubid);

        CheckPubRelationColumnList((*stmt).pubname, rels, publish_schema, (*pubform).pubviaroot);

        PublicationAddTables(pubid, rels, false, stmt);
    } else if (*stmt).action == AP_DropObjects {
        PublicationDropTables(pubid, rels, false);
    } else {
        /* AP_SetObjects */
        let mut oldrelids: *mut List = NIL;
        let mut delrels: *mut List = NIL;
        let mut oldlc: *mut ListCell;

        if (*stmt).for_all_tables || (*stmt).for_all_sequences {
            /*
             * In FOR ALL TABLES mode, relations are tracked as exclusions
             * (EXCEPT clause). Fetch the current excluded relations so they
             * can be reconciled with the specified EXCEPT list.
             *
             * This applies only if the existing publication is already
             * defined as FOR ALL TABLES; otherwise, there are no exclusion
             * entries to process.
             */
            if (*pubform).puballtables {
                oldrelids = GetExcludedPublicationTables(pubid, PUBLICATION_PART_ROOT);
            }
        } else {
            oldrelids = GetIncludedPublicationRelations(pubid, PUBLICATION_PART_ROOT);

            TransformPubWhereClauses(rels, queryString, (*pubform).pubviaroot);

            CheckPubRelationColumnList(
                (*stmt).pubname,
                rels,
                publish_schema,
                (*pubform).pubviaroot,
            );
        }

        /*
         * To recreate the relation list for the publication, look for
         * existing relations that do not need to be dropped.
         */
        foreach!(oldlc, oldrelids, {
            let oldrelid: Oid = lfirst_oid(oldlc);
            let mut newlc: *mut ListCell;
            let oldrel: *mut PublicationRelInfo;
            let mut found: bool = false;
            let rftuple: HeapTuple;
            let mut oldrelwhereclause: *mut Node = null_mut();
            let mut oldcolumns: *mut Bitmapset = null_mut();

            /* look up the cache for the old relmap */
            rftuple = SearchSysCache2(
                PUBLICATIONRELMAP,
                ObjectIdGetDatum(oldrelid),
                ObjectIdGetDatum(pubid),
            );

            /*
             * See if the existing relation currently has a WHERE clause or a
             * column list. We need to compare those too.
             */
            if HeapTupleIsValid(rftuple) {
                let mut isnull: bool = true;
                let whereClauseDatum: Datum;
                let columnListDatum: Datum;

                /* Load the WHERE clause for this table. */
                whereClauseDatum = SysCacheGetAttr(
                    PUBLICATIONRELMAP,
                    rftuple,
                    Anum_pg_publication_rel_prqual as AttrNumber,
                    &raw mut isnull,
                );
                if !isnull {
                    oldrelwhereclause =
                        stringToNode(TextDatumGetCString(whereClauseDatum)) as *mut Node;
                }

                /* Transform the int2vector column list to a bitmap. */
                columnListDatum = SysCacheGetAttr(
                    PUBLICATIONRELMAP,
                    rftuple,
                    Anum_pg_publication_rel_prattrs as AttrNumber,
                    &raw mut isnull,
                );

                if !isnull {
                    oldcolumns = pub_collist_to_bitmapset(null_mut(), columnListDatum, null_mut());
                }

                ReleaseSysCache(rftuple);
            }

            foreach!(newlc, rels, {
                let newpubrel: *mut PublicationRelInfo;
                let newrelid: Oid;
                let mut newcolumns: *mut Bitmapset = null_mut();

                newpubrel = *lfirst(newlc) as *mut PublicationRelInfo;
                newrelid = RelationGetRelid((*newpubrel).relation);

                /*
                 * Validate the column list.  If the column list or WHERE
                 * clause changes, then the validation done here will be
                 * duplicated inside PublicationAddTables().  The validation
                 * is cheap enough that that seems harmless.
                 */
                newcolumns = pub_collist_validate((*newpubrel).relation, (*newpubrel).columns);

                /*
                 * Check if any of the new set of relations matches with the
                 * existing relations in the publication. Additionally, if the
                 * relation has an associated WHERE clause, check the WHERE
                 * expressions also match. Same for the column list. Drop the
                 * rest.
                 */
                if newrelid == oldrelid {
                    if equal(
                        oldrelwhereclause as *const c_void,
                        (*newpubrel).whereClause as *const c_void,
                    ) && bms_equal(oldcolumns, newcolumns)
                    {
                        found = true;
                        break;
                    }
                }
            });

            /*
             * Add the non-matched relations to a list so that they can be
             * dropped.
             */
            if !found {
                oldrel = palloc_object::<PublicationRelInfo>();
                (*oldrel).whereClause = null_mut();
                (*oldrel).columns = NIL;
                (*oldrel).except = false;
                (*oldrel).relation = table_open(oldrelid, ShareUpdateExclusiveLock);
                delrels = lappend(delrels, oldrel.cast());
            }
        });

        /* And drop them. */
        PublicationDropTables(pubid, delrels, true);

        /*
         * Don't bother calculating the difference for adding, we'll catch and
         * skip existing ones when doing catalog update.
         */
        PublicationAddTables(pubid, rels, true, stmt);

        CloseTableList(delrels);
    }

    CloseTableList(rels);
}

/*
 * Alter the publication schemas.
 *
 * Add or remove schemas to/from publication.
 */
unsafe fn AlterPublicationSchemas(
    stmt: *mut AlterPublicationStmt,
    tup: HeapTuple,
    schemaidlist: *mut List,
) {
    pg_func!(AlterPublicationSchemas);
    let pubform: Form_pg_publication = GETSTRUCT(tup) as Form_pg_publication;

    /*
     * Nothing to do if no objects, except in SET: for that it is quite
     * possible that user has not specified any schemas in which case we need
     * to remove all the existing schemas.
     */
    if schemaidlist.is_null() && (*stmt).action != AP_SetObjects {
        return;
    }

    /*
     * Schema lock is held until the publication is altered to prevent
     * concurrent schema deletion.
     */
    LockSchemaList(schemaidlist);
    if (*stmt).action == AP_AddObjects {
        let mut lc: *mut ListCell;
        let reloids: *mut List;

        reloids = GetIncludedPublicationRelations((*pubform).oid, PUBLICATION_PART_ROOT);

        foreach!(lc, reloids, {
            let coltuple: HeapTuple;

            coltuple = SearchSysCache2(
                PUBLICATIONRELMAP,
                ObjectIdGetDatum(lfirst_oid(lc)),
                ObjectIdGetDatum((*pubform).oid),
            );

            if !HeapTupleIsValid(coltuple) {
                continue;
            }

            /*
             * Disallow adding schema if column list is already part of the
             * publication. See CheckPubRelationColumnList.
             */
            if !heap_attisnull(coltuple, Anum_pg_publication_rel_prattrs, null_mut()) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!("cannot add schema to publication \"%s\"", (*stmt).pubname),
                    errdetail!(
                        "Schemas cannot be added if any tables that specify a column list are already part of the publication."
                    )
                );
            }

            ReleaseSysCache(coltuple);
        });

        PublicationAddSchemas((*pubform).oid, schemaidlist, false, stmt);
    } else if (*stmt).action == AP_DropObjects {
        PublicationDropSchemas((*pubform).oid, schemaidlist, false);
    } else {
        /* AP_SetObjects */
        let oldschemaids: *mut List = GetPublicationSchemas((*pubform).oid);
        #[allow(unused_assignments)] /* the C's initializer, never read */
        let mut delschemas: *mut List = NIL;

        /* Identify which schemas should be dropped */
        delschemas = list_difference_oid(oldschemaids, schemaidlist);

        /*
         * Schema lock is held until the publication is altered to prevent
         * concurrent schema deletion.
         */
        LockSchemaList(delschemas);

        /* And drop them */
        PublicationDropSchemas((*pubform).oid, delschemas, true);

        /*
         * Don't bother calculating the difference for adding, we'll catch and
         * skip existing ones when doing catalog update.
         */
        PublicationAddSchemas((*pubform).oid, schemaidlist, true, stmt);
    }
}

/*
 * Check if relations and schemas can be in a given publication and throw
 * appropriate error if not.
 */
unsafe fn CheckAlterPublication(
    stmt: *mut AlterPublicationStmt,
    tup: HeapTuple,
    tables: *mut List,
    schemaidlist: *mut List,
) {
    pg_func!(CheckAlterPublication);
    let pubform: Form_pg_publication = GETSTRUCT(tup) as Form_pg_publication;

    if ((*stmt).action == AP_AddObjects || (*stmt).action == AP_SetObjects)
        && !schemaidlist.is_null()
        && !superuser()
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
            errmsg!("must be superuser to add or set schemas")
        );
    }

    if (*stmt).for_all_tables && !superuser() {
        ereport!(
            ERROR,
            errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
            errmsg!("must be superuser to set ALL TABLES")
        );
    }

    if (*stmt).for_all_sequences && !superuser() {
        ereport!(
            ERROR,
            errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
            errmsg!("must be superuser to set ALL SEQUENCES")
        );
    }

    /*
     * Check that user is allowed to manipulate the publication tables in
     * schema
     */
    if !schemaidlist.is_null() && ((*pubform).puballtables || (*pubform).puballsequences) {
        if (*pubform).puballtables && (*pubform).puballsequences {
            ereport!(
                ERROR,
                errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                errmsg!(
                    "publication \"%s\" is defined as FOR ALL TABLES, ALL SEQUENCES",
                    NameStr(&raw const (*pubform).pubname)
                ),
                errdetail!(
                    "Schemas cannot be added to or dropped from FOR ALL TABLES, ALL SEQUENCES publications."
                )
            );
        } else if (*pubform).puballtables {
            ereport!(
                ERROR,
                errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                errmsg!(
                    "publication \"%s\" is defined as FOR ALL TABLES",
                    NameStr(&raw const (*pubform).pubname)
                ),
                errdetail!(
                    "Schemas cannot be added to or dropped from FOR ALL TABLES publications."
                )
            );
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                errmsg!(
                    "publication \"%s\" is defined as FOR ALL SEQUENCES",
                    NameStr(&raw const (*pubform).pubname)
                ),
                errdetail!(
                    "Schemas cannot be added to or dropped from FOR ALL SEQUENCES publications."
                )
            );
        }
    }

    /* Check that user is allowed to manipulate the publication tables. */
    if !tables.is_null() && ((*pubform).puballtables || (*pubform).puballsequences) {
        if (*pubform).puballtables && (*pubform).puballsequences {
            ereport!(
                ERROR,
                errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                errmsg!(
                    "publication \"%s\" is defined as FOR ALL TABLES, ALL SEQUENCES",
                    NameStr(&raw const (*pubform).pubname)
                ),
                errdetail!(
                    "Tables or sequences cannot be added to or dropped from FOR ALL TABLES, ALL SEQUENCES publications."
                )
            );
        } else if (*pubform).puballtables {
            ereport!(
                ERROR,
                errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                errmsg!(
                    "publication \"%s\" is defined as FOR ALL TABLES",
                    NameStr(&raw const (*pubform).pubname)
                ),
                errdetail!(
                    "Tables or sequences cannot be added to or dropped from FOR ALL TABLES publications."
                )
            );
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                errmsg!(
                    "publication \"%s\" is defined as FOR ALL SEQUENCES",
                    NameStr(&raw const (*pubform).pubname)
                ),
                errdetail!(
                    "Tables or sequences cannot be added to or dropped from FOR ALL SEQUENCES publications."
                )
            );
        }
    }

    if (*stmt).for_all_tables || (*stmt).for_all_sequences {
        /*
         * If the publication already contains specific tables or schemas, we
         * prevent switching to a ALL state.
         */
        if is_table_publication((*pubform).oid) || is_schema_publication((*pubform).oid) {
            ereport!(
                ERROR,
                errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                if (*stmt).for_all_tables {
                    errmsg!(
                        "publication \"%s\" does not support ALL TABLES operations",
                        NameStr(&raw const (*pubform).pubname)
                    )
                } else {
                    errmsg!(
                        "publication \"%s\" does not support ALL SEQUENCES operations",
                        NameStr(&raw const (*pubform).pubname)
                    )
                },
                errdetail!(
                    "This operation requires the publication to be defined as FOR ALL TABLES/SEQUENCES or to be empty."
                )
            );
        }
    }
}

/*
 * Update FOR ALL TABLES / FOR ALL SEQUENCES flags of a publication.
 */
unsafe fn AlterPublicationAllFlags(
    stmt: *mut AlterPublicationStmt,
    rel: Relation,
    mut tup: HeapTuple,
) {
    let pubform: Form_pg_publication;
    let nulls: [bool; Natts_pg_publication as usize] = [false; Natts_pg_publication as usize];
    let mut replaces: [bool; Natts_pg_publication as usize] =
        [false; Natts_pg_publication as usize];
    let mut values: [Datum; Natts_pg_publication as usize] = [0; Natts_pg_publication as usize];
    let mut dirty: bool = false;

    if !(*stmt).for_all_tables && !(*stmt).for_all_sequences {
        return;
    }

    pubform = GETSTRUCT(tup) as Form_pg_publication;

    /* Update FOR ALL TABLES flag if changed */
    if (*stmt).for_all_tables != (*pubform).puballtables {
        values[(Anum_pg_publication_puballtables - 1) as usize] =
            BoolGetDatum((*stmt).for_all_tables);
        replaces[(Anum_pg_publication_puballtables - 1) as usize] = true;
        dirty = true;
    }

    /* Update FOR ALL SEQUENCES flag if changed */
    if (*stmt).for_all_sequences != (*pubform).puballsequences {
        values[(Anum_pg_publication_puballsequences - 1) as usize] =
            BoolGetDatum((*stmt).for_all_sequences);
        replaces[(Anum_pg_publication_puballsequences - 1) as usize] = true;
        dirty = true;
    }

    if dirty {
        tup = heap_modify_tuple(
            tup,
            RelationGetDescr(rel),
            values.as_ptr(),
            nulls.as_ptr(),
            replaces.as_ptr(),
        );
        CatalogTupleUpdate(rel, &raw mut (*tup).t_self, tup);
        CommandCounterIncrement();

        /* For ALL TABLES, we must invalidate all relcache entries */
        if replaces[(Anum_pg_publication_puballtables - 1) as usize] {
            CacheInvalidateRelcacheAll();
        }
    }
}

/*
 * Alter the existing publication.
 *
 * This is dispatcher function for AlterPublicationOptions,
 * AlterPublicationSchemas and AlterPublicationTables.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AlterPublication(
    pstate: *mut ParseState,
    stmt: *mut AlterPublicationStmt,
) {
    pg_func!(AlterPublication);
    let rel: Relation;
    let mut tup: HeapTuple;
    let pubform: Form_pg_publication;
    let mut relations: *mut List = NIL;
    let mut exceptrelations: *mut List = NIL;
    let mut schemaidlist: *mut List = NIL;
    let pubid: Oid;

    rel = table_open(PublicationRelationId as Oid, RowExclusiveLock);

    tup = SearchSysCacheCopy1(PUBLICATIONNAME, CStringGetDatum((*stmt).pubname));

    if !HeapTupleIsValid(tup) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!("publication \"%s\" does not exist", (*stmt).pubname)
        );
    }

    pubform = GETSTRUCT(tup) as Form_pg_publication;

    /* must be owner */
    if !object_ownercheck(PublicationRelationId as Oid, (*pubform).oid, GetUserId()) {
        aclcheck_error(ACLCHECK_NOT_OWNER, OBJECT_PUBLICATION, (*stmt).pubname);
    }

    pubid = (*pubform).oid;

    /*
     * Resolve publication objects to OIDs when altering the publication
     * objects.
     */
    if (*stmt).options.is_null() {
        ObjectsInPublicationToOids(
            (*stmt).pubobjects,
            pstate,
            &raw mut relations,
            &raw mut exceptrelations,
            &raw mut schemaidlist,
        );
    }

    heap_freetuple(tup);

    /*
     * Lock the publication while we validate and update it. This prevents
     * concurrent changes to the publication's relation and schema set, such
     * as adding partitioned table(s) with WHERE clause(s) and/or column
     * lists, which are not allowed when not publishing via root. It also
     * ensures that the publication definition does not change via SET ALL
     * TABLES between the validation performed by AlterPublicationOptions()
     * and the subsequent catalog update.
     */
    LockDatabaseObject(
        PublicationRelationId as Oid,
        pubid,
        0,
        if !(*stmt).options.is_null() {
            AccessShareLock
        } else {
            AccessExclusiveLock
        },
    );

    /*
     * It is possible that by the time we acquire the lock on publication,
     * concurrent DDL has removed it. We can test this by checking the
     * existence of publication. We get the tuple again to avoid the risk of
     * any publication option getting changed.
     */
    tup = SearchSysCacheCopy1(PUBLICATIONOID, ObjectIdGetDatum(pubid));
    if !HeapTupleIsValid(tup) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!("publication \"%s\" does not exist", (*stmt).pubname)
        );
    }

    if !(*stmt).options.is_null() {
        AlterPublicationOptions(pstate, stmt, rel, tup);
    } else {
        CheckAlterPublication(stmt, tup, relations, schemaidlist);

        relations = list_concat(relations, exceptrelations);
        AlterPublicationTables(
            stmt,
            tup,
            relations,
            (*pstate).p_sourcetext,
            schemaidlist != NIL,
        );
        AlterPublicationSchemas(stmt, tup, schemaidlist);
        AlterPublicationAllFlags(stmt, rel, tup);
    }

    /* Cleanup. */
    heap_freetuple(tup);
    table_close(rel, RowExclusiveLock);
}

/*
 * Remove relation from publication by mapping OID.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RemovePublicationRelById(proid: Oid) {
    pg_func!(RemovePublicationRelById);
    let rel: Relation;
    let tup: HeapTuple;
    let pubrel: Form_pg_publication_rel;
    let mut relids: *mut List = NIL;

    rel = table_open(PublicationRelRelationId as Oid, RowExclusiveLock);

    tup = SearchSysCache1(PUBLICATIONREL, ObjectIdGetDatum(proid));

    if !HeapTupleIsValid(tup) {
        elog!(ERROR, "cache lookup failed for publication table %u", proid);
    }

    pubrel = GETSTRUCT(tup) as Form_pg_publication_rel;

    /*
     * Invalidate relcache so that publication info is rebuilt.
     *
     * For the partitioned tables, we must invalidate all partitions contained
     * in the respective partition hierarchies, not just the one explicitly
     * mentioned in the publication. This is required because we implicitly
     * publish the child tables when the parent table is published.
     */
    relids = GetPubPartitionOptionRelations(relids, PUBLICATION_PART_ALL, (*pubrel).prrelid);

    InvalidatePublicationRels(relids);

    CatalogTupleDelete(rel, &raw mut (*tup).t_self);

    ReleaseSysCache(tup);

    table_close(rel, RowExclusiveLock);
}

/*
 * Remove the publication by mapping OID.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RemovePublicationById(pubid: Oid) {
    pg_func!(RemovePublicationById);
    let rel: Relation;
    let tup: HeapTuple;
    let pubform: Form_pg_publication;

    rel = table_open(PublicationRelationId as Oid, RowExclusiveLock);

    tup = SearchSysCache1(PUBLICATIONOID, ObjectIdGetDatum(pubid));
    if !HeapTupleIsValid(tup) {
        elog!(ERROR, "cache lookup failed for publication %u", pubid);
    }

    pubform = GETSTRUCT(tup) as Form_pg_publication;

    /* Invalidate relcache so that publication info is rebuilt. */
    if (*pubform).puballtables {
        CacheInvalidateRelcacheAll();
    }

    CatalogTupleDelete(rel, &raw mut (*tup).t_self);

    ReleaseSysCache(tup);

    table_close(rel, RowExclusiveLock);
}

/*
 * Remove schema from publication by mapping OID.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RemovePublicationSchemaById(psoid: Oid) {
    pg_func!(RemovePublicationSchemaById);
    let rel: Relation;
    let tup: HeapTuple;
    #[allow(unused_assignments)] /* the C's initializer, never read */
    let mut schemaRels: *mut List = NIL;
    let pubsch: Form_pg_publication_namespace;

    rel = table_open(PublicationNamespaceRelationId as Oid, RowExclusiveLock);

    tup = SearchSysCache1(PUBLICATIONNAMESPACE, ObjectIdGetDatum(psoid));

    if !HeapTupleIsValid(tup) {
        elog!(
            ERROR,
            "cache lookup failed for publication schema %u",
            psoid
        );
    }

    pubsch = GETSTRUCT(tup) as Form_pg_publication_namespace;

    /*
     * Invalidate relcache so that publication info is rebuilt. See
     * RemovePublicationRelById for why we need to consider all the
     * partitions.
     */
    schemaRels = GetSchemaPublicationRelations((*pubsch).pnnspid, PUBLICATION_PART_ALL);
    InvalidatePublicationRels(schemaRels);

    CatalogTupleDelete(rel, &raw mut (*tup).t_self);

    ReleaseSysCache(tup);

    table_close(rel, RowExclusiveLock);
}

/*
 * Open relations specified by a PublicationTable list.
 * The returned tables are locked in ShareUpdateExclusiveLock mode in order to
 * add them to a publication.
 */
unsafe fn OpenTableList(tables: *mut List) -> *mut List {
    pg_func!(OpenTableList);
    let mut relids: *mut List = NIL;
    let mut rels: *mut List = NIL;
    let mut lc: *mut ListCell;
    let mut relids_with_rf: *mut List = NIL;
    let mut relids_with_collist: *mut List = NIL;

    /*
     * Open, share-lock, and check all the explicitly-specified relations
     */
    foreach!(lc, tables, {
        let t: *mut PublicationTable = lfirst_node::<PublicationTable>(T_PublicationTable, lc);
        let recurse: bool = (*(*t).relation).inh;
        let mut rel: Relation;
        let myrelid: Oid;
        let mut pub_rel: *mut PublicationRelInfo;

        /* Allow query cancel in case this takes a long time */
        CHECK_FOR_INTERRUPTS();

        rel = table_openrv((*t).relation, ShareUpdateExclusiveLock);
        myrelid = RelationGetRelid(rel);

        /*
         * Filter out duplicates if user specifies "foo, foo".
         *
         * Note that this algorithm is known to not be very efficient (O(N^2))
         * but given that it only works on list of tables given to us by user
         * it's deemed acceptable.
         */
        if list_member_oid(relids, myrelid) {
            /* Disallow duplicate tables if there are any with row filters. */
            if !(*t).whereClause.is_null() || list_member_oid(relids_with_rf, myrelid) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_DUPLICATE_OBJECT),
                    errmsg!(
                        "conflicting or redundant WHERE clauses for table \"%s\"",
                        RelationGetRelationName(rel)
                    )
                );
            }

            /* Disallow duplicate tables if there are any with column lists. */
            if !(*t).columns.is_null() || list_member_oid(relids_with_collist, myrelid) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_DUPLICATE_OBJECT),
                    errmsg!(
                        "conflicting or redundant column lists for table \"%s\"",
                        RelationGetRelationName(rel)
                    )
                );
            }

            table_close(rel, ShareUpdateExclusiveLock);
            continue;
        }

        pub_rel = palloc_object::<PublicationRelInfo>();
        (*pub_rel).relation = rel;
        (*pub_rel).whereClause = (*t).whereClause;
        (*pub_rel).columns = (*t).columns;
        (*pub_rel).except = (*t).except;
        rels = lappend(rels, pub_rel.cast());
        relids = lappend_oid(relids, myrelid);

        if !(*t).whereClause.is_null() {
            relids_with_rf = lappend_oid(relids_with_rf, myrelid);
        }

        if !(*t).columns.is_null() {
            relids_with_collist = lappend_oid(relids_with_collist, myrelid);
        }

        /*
         * Add children of this rel, if requested, so that they too are added
         * to the publication.  A partitioned table can't have any inheritance
         * children other than its partitions, which need not be explicitly
         * added to the publication.
         */
        if recurse && (*(*rel).rd_rel).relkind as c_int != RELKIND_PARTITIONED_TABLE as c_int {
            let children: *mut List;
            let mut child: *mut ListCell;

            children = find_all_inheritors(myrelid, ShareUpdateExclusiveLock, null_mut());

            foreach!(child, children, {
                let childrelid: Oid = lfirst_oid(child);

                /* Allow query cancel in case this takes a long time */
                CHECK_FOR_INTERRUPTS();

                /*
                 * Skip duplicates if user specified both parent and child
                 * tables.
                 */
                if list_member_oid(relids, childrelid) {
                    /*
                     * We don't allow to specify row filter for both parent
                     * and child table at the same time as it is not very
                     * clear which one should be given preference.
                     */
                    if childrelid != myrelid
                        && (!(*t).whereClause.is_null()
                            || list_member_oid(relids_with_rf, childrelid))
                    {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_DUPLICATE_OBJECT),
                            errmsg!(
                                "conflicting or redundant WHERE clauses for table \"%s\"",
                                RelationGetRelationName(rel)
                            )
                        );
                    }

                    /*
                     * We don't allow to specify column list for both parent
                     * and child table at the same time as it is not very
                     * clear which one should be given preference.
                     */
                    if childrelid != myrelid
                        && (!(*t).columns.is_null()
                            || list_member_oid(relids_with_collist, childrelid))
                    {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_DUPLICATE_OBJECT),
                            errmsg!(
                                "conflicting or redundant column lists for table \"%s\"",
                                RelationGetRelationName(rel)
                            )
                        );
                    }

                    continue;
                }

                /* find_all_inheritors already got lock */
                rel = table_open(childrelid, NoLock);
                pub_rel = palloc_object::<PublicationRelInfo>();
                (*pub_rel).relation = rel;
                /* child inherits WHERE clause from parent */
                (*pub_rel).whereClause = (*t).whereClause;

                /* child inherits column list from parent */
                (*pub_rel).columns = (*t).columns;
                (*pub_rel).except = (*t).except;
                rels = lappend(rels, pub_rel.cast());
                relids = lappend_oid(relids, childrelid);

                if !(*t).whereClause.is_null() {
                    relids_with_rf = lappend_oid(relids_with_rf, childrelid);
                }

                if !(*t).columns.is_null() {
                    relids_with_collist = lappend_oid(relids_with_collist, childrelid);
                }
            });
        }
    });

    list_free(relids);
    list_free(relids_with_rf);

    rels
}

/*
 * Close all relations in the list.
 */
unsafe fn CloseTableList(rels: *mut List) {
    let mut lc: *mut ListCell;

    foreach!(lc, rels, {
        let pub_rel: *mut PublicationRelInfo;

        pub_rel = *lfirst(lc) as *mut PublicationRelInfo;
        table_close((*pub_rel).relation, NoLock);
    });

    list_free_deep(rels);
}

/*
 * Lock the schemas specified in the schema list in AccessShareLock mode in
 * order to prevent concurrent schema deletion.
 */
unsafe fn LockSchemaList(schemalist: *mut List) {
    pg_func!(LockSchemaList);
    let mut lc: *mut ListCell;

    foreach!(lc, schemalist, {
        let schemaid: Oid = lfirst_oid(lc);

        /* Allow query cancel in case this takes a long time */
        CHECK_FOR_INTERRUPTS();
        LockDatabaseObject(NamespaceRelationId as Oid, schemaid, 0, AccessShareLock);

        /*
         * It is possible that by the time we acquire the lock on schema,
         * concurrent DDL has removed it. We can test this by checking the
         * existence of schema.
         */
        if !SearchSysCacheExists1(NAMESPACEOID, ObjectIdGetDatum(schemaid)) {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_SCHEMA),
                errmsg!("schema with OID %u does not exist", schemaid)
            );
        }
    });
}

/*
 * Add listed tables to the publication.
 */
unsafe fn PublicationAddTables(
    pubid: Oid,
    rels: *mut List,
    if_not_exists: bool,
    stmt: *mut AlterPublicationStmt,
) {
    let mut lc: *mut ListCell;

    foreach!(lc, rels, {
        let pub_rel: *mut PublicationRelInfo = *lfirst(lc) as *mut PublicationRelInfo;
        let rel: Relation = (*pub_rel).relation;
        let obj: ObjectAddress;

        /* Must be owner of the table or superuser. */
        if !object_ownercheck(
            RelationRelationId as Oid,
            RelationGetRelid(rel),
            GetUserId(),
        ) {
            aclcheck_error(
                ACLCHECK_NOT_OWNER,
                get_relkind_objtype((*(*rel).rd_rel).relkind),
                RelationGetRelationName(rel),
            );
        }

        obj = publication_add_relation(pubid, pub_rel, if_not_exists, stmt);
        if !stmt.is_null() {
            EventTriggerCollectSimpleCommand(obj, InvalidObjectAddress, stmt as *const Node);

            InvokeObjectPostCreateHook(PublicationRelRelationId as Oid, obj.objectId, 0);
        }
    });
}

/*
 * Remove listed tables from the publication.
 */
unsafe fn PublicationDropTables(pubid: Oid, rels: *mut List, missing_ok: bool) {
    pg_func!(PublicationDropTables);
    let mut obj = MaybeUninit::<ObjectAddress>::uninit();
    let mut lc: *mut ListCell;
    let mut prid: Oid;

    foreach!(lc, rels, {
        let pubrel: *mut PublicationRelInfo = *lfirst(lc) as *mut PublicationRelInfo;
        let rel: Relation = (*pubrel).relation;
        let relid: Oid = RelationGetRelid(rel);

        if !(*pubrel).columns.is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_SYNTAX_ERROR),
                errmsg!("column list must not be specified in ALTER PUBLICATION ... DROP")
            );
        }

        prid = GetSysCacheOid2(
            PUBLICATIONRELMAP,
            Anum_pg_publication_rel_oid as AttrNumber,
            ObjectIdGetDatum(relid),
            ObjectIdGetDatum(pubid),
        );
        if !OidIsValid(prid) {
            if missing_ok {
                continue;
            }

            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_OBJECT),
                errmsg!(
                    "relation \"%s\" is not part of the publication",
                    RelationGetRelationName(rel)
                )
            );
        }

        if !(*pubrel).whereClause.is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_SYNTAX_ERROR),
                errmsg!("cannot use a WHERE clause when removing a table from a publication")
            );
        }

        ObjectAddressSet(obj.as_mut_ptr(), PublicationRelRelationId as Oid, prid);
        performDeletion(obj.as_ptr(), DROP_CASCADE, 0);
    });
}

/*
 * Add listed schemas to the publication.
 */
unsafe fn PublicationAddSchemas(
    pubid: Oid,
    schemas: *mut List,
    if_not_exists: bool,
    stmt: *mut AlterPublicationStmt,
) {
    let mut lc: *mut ListCell;

    foreach!(lc, schemas, {
        let schemaid: Oid = lfirst_oid(lc);
        let obj: ObjectAddress;

        obj = publication_add_schema(pubid, schemaid, if_not_exists);
        if !stmt.is_null() {
            EventTriggerCollectSimpleCommand(obj, InvalidObjectAddress, stmt as *const Node);

            InvokeObjectPostCreateHook(PublicationNamespaceRelationId as Oid, obj.objectId, 0);
        }
    });
}

/*
 * Remove listed schemas from the publication.
 */
unsafe fn PublicationDropSchemas(pubid: Oid, schemas: *mut List, missing_ok: bool) {
    pg_func!(PublicationDropSchemas);
    let mut obj = MaybeUninit::<ObjectAddress>::uninit();
    let mut lc: *mut ListCell;
    let mut psid: Oid;

    foreach!(lc, schemas, {
        let schemaid: Oid = lfirst_oid(lc);

        psid = GetSysCacheOid2(
            PUBLICATIONNAMESPACEMAP,
            Anum_pg_publication_namespace_oid as AttrNumber,
            ObjectIdGetDatum(schemaid),
            ObjectIdGetDatum(pubid),
        );
        if !OidIsValid(psid) {
            if missing_ok {
                continue;
            }

            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_OBJECT),
                errmsg!(
                    "tables from schema \"%s\" are not part of the publication",
                    get_namespace_name(schemaid)
                )
            );
        }

        ObjectAddressSet(
            obj.as_mut_ptr(),
            PublicationNamespaceRelationId as Oid,
            psid,
        );
        performDeletion(obj.as_ptr(), DROP_CASCADE, 0);
    });
}

/*
 * Internal workhorse for changing a publication owner
 */
unsafe fn AlterPublicationOwner_internal(rel: Relation, tup: HeapTuple, newOwnerId: Oid) {
    pg_func!(AlterPublicationOwner_internal);
    let form: Form_pg_publication;

    form = GETSTRUCT(tup) as Form_pg_publication;

    if (*form).pubowner == newOwnerId {
        return;
    }

    if !superuser() {
        let aclresult: AclResult;

        /* Must be owner */
        if !object_ownercheck(PublicationRelationId as Oid, (*form).oid, GetUserId()) {
            aclcheck_error(
                ACLCHECK_NOT_OWNER,
                OBJECT_PUBLICATION,
                NameStr(&raw const (*form).pubname),
            );
        }

        /* Must be able to become new owner */
        check_can_set_role(GetUserId(), newOwnerId);

        /* New owner must have CREATE privilege on database */
        aclresult = object_aclcheck(
            DatabaseRelationId as Oid,
            MyDatabaseId,
            newOwnerId,
            ACL_CREATE as AclMode,
        );
        if aclresult != ACLCHECK_OK {
            aclcheck_error(aclresult, OBJECT_DATABASE, get_database_name(MyDatabaseId));
        }

        if !superuser_arg(newOwnerId) {
            if (*form).puballtables || (*form).puballsequences || is_schema_publication((*form).oid)
            {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
                    errmsg!(
                        "permission denied to change owner of publication \"%s\"",
                        NameStr(&raw const (*form).pubname)
                    ),
                    errhint!(
                        "The owner of a FOR ALL TABLES or ALL SEQUENCES or TABLES IN SCHEMA publication must be a superuser."
                    )
                );
            }
        }
    }

    (*form).pubowner = newOwnerId;
    CatalogTupleUpdate(rel, &raw mut (*tup).t_self, tup);

    /* Update owner dependency reference */
    changeDependencyOnOwner(PublicationRelationId as Oid, (*form).oid, newOwnerId);

    InvokeObjectPostAlterHook(PublicationRelationId as Oid, (*form).oid, 0);
}

/*
 * Change publication owner -- by name
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AlterPublicationOwner(
    name: *const c_char,
    newOwnerId: Oid,
) -> ObjectAddress {
    pg_func!(AlterPublicationOwner);
    let pubid: Oid;
    let tup: HeapTuple;
    let rel: Relation;
    let mut address = MaybeUninit::<ObjectAddress>::uninit();
    let pubform: Form_pg_publication;

    rel = table_open(PublicationRelationId as Oid, RowExclusiveLock);

    tup = SearchSysCacheCopy1(PUBLICATIONNAME, CStringGetDatum(name));

    if !HeapTupleIsValid(tup) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!("publication \"%s\" does not exist", name)
        );
    }

    pubform = GETSTRUCT(tup) as Form_pg_publication;
    pubid = (*pubform).oid;

    AlterPublicationOwner_internal(rel, tup, newOwnerId);

    ObjectAddressSet(address.as_mut_ptr(), PublicationRelationId as Oid, pubid);

    heap_freetuple(tup);

    table_close(rel, RowExclusiveLock);

    address.assume_init()
}

/*
 * Change publication owner -- by OID
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AlterPublicationOwner_oid(pubid: Oid, newOwnerId: Oid) {
    pg_func!(AlterPublicationOwner_oid);
    let tup: HeapTuple;
    let rel: Relation;

    rel = table_open(PublicationRelationId as Oid, RowExclusiveLock);

    tup = SearchSysCacheCopy1(PUBLICATIONOID, ObjectIdGetDatum(pubid));

    if !HeapTupleIsValid(tup) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!("publication with OID %u does not exist", pubid)
        );
    }

    AlterPublicationOwner_internal(rel, tup, newOwnerId);

    heap_freetuple(tup);

    table_close(rel, RowExclusiveLock);
}

/*
 * Extract the publish_generated_columns option value from a DefElem. "stored"
 * and "none" values are accepted.
 */
unsafe fn defGetGeneratedColsOption(def: *mut DefElem) -> c_char {
    pg_func!(defGetGeneratedColsOption);
    let mut sval: *mut c_char = c"".as_ptr().cast_mut();

    /*
     * A parameter value is required.
     */
    if !(*def).arg.is_null() {
        sval = defGetString(def);

        if pg_strcasecmp(sval, c"none".as_ptr()) == 0 {
            return PUBLISH_GENCOLS_NONE as c_char;
        }
        if pg_strcasecmp(sval, c"stored".as_ptr()) == 0 {
            return PUBLISH_GENCOLS_STORED as c_char;
        }
    }

    ereport!(
        ERROR,
        errcode(ERRCODE_SYNTAX_ERROR),
        errmsg!(
            "invalid value for publication parameter \"%s\": \"%s\"",
            (*def).defname,
            sval
        ),
        errdetail!(
            "Valid values are \"%s\" and \"%s\".",
            c"none".as_ptr(),
            c"stored".as_ptr()
        )
    );

    /* return PUBLISH_GENCOLS_NONE;	keep compiler quiet */
}
