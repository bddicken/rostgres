/*-------------------------------------------------------------------------
 *
 * view.rs
 *	  use rewrite rules to construct views
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/commands/view.rs
 *
 * Ported from view.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int};
use core::ptr::null_mut;

use pg_sys::libc::strcmp;
use pg_sys::*;

pg_check_decl!(DefineView(_, _, _, _));
pg_check_decl!(StoreViewQuery(_, _, _));

/*---------------------------------------------------------------------
 * DefineVirtualRelation
 *
 * Create a view relation and use the rules system to store the query
 * for the view.
 *
 * EventTriggerAlterTableStart must have been called already.
 *---------------------------------------------------------------------
 */
unsafe fn DefineVirtualRelation(
    relation: *mut RangeVar,
    tlist: *mut List,
    replace: bool,
    options: *mut List,
    viewParse: *mut Query,
) -> ObjectAddress {
    pg_func!(DefineVirtualRelation);

    /* uninitialized in the C; filled in by the callee */
    let mut viewOid: Oid = InvalidOid;
    let lockmode: LOCKMODE;
    let mut attrList: *mut List;
    let mut t: *mut ListCell;

    /*
     * create a list of ColumnDef nodes based on the names and types of the
     * (non-junk) targetlist items from the view's SELECT list.
     */
    attrList = NIL;
    foreach!(t, tlist, {
        let tle: *mut TargetEntry = *lfirst(t) as *mut TargetEntry;

        if !(*tle).resjunk {
            let def: *mut ColumnDef = makeColumnDef(
                (*tle).resname,
                exprType((*tle).expr as *mut Node),
                exprTypmod((*tle).expr as *mut Node),
                exprCollation((*tle).expr as *mut Node),
            );

            /*
             * It's possible that the column is of a collatable type but the
             * collation could not be resolved, so double-check.
             */
            if type_is_collatable(exprType((*tle).expr as *mut Node)) {
                if !OidIsValid((*def).collOid) {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_INDETERMINATE_COLLATION),
                        errmsg!(
                            "could not determine which collation to use for view column \"%s\"",
                            (*def).colname
                        ),
                        errhint!("Use the COLLATE clause to set the collation explicitly.")
                    );
                }
            } else {
                Assert!(!OidIsValid((*def).collOid));
            }

            attrList = lappend(attrList, def.cast());
        }
    });

    /*
     * Look up, check permissions on, and lock the creation namespace; also
     * check for a preexisting view with the same name.  This will also set
     * relation->relpersistence to RELPERSISTENCE_TEMP if the selected
     * namespace is temporary.
     */
    lockmode = if replace { AccessExclusiveLock } else { NoLock };
    let _ = RangeVarGetAndCheckCreationNamespace(relation, lockmode, &raw mut viewOid);

    if OidIsValid(viewOid) && replace {
        let rel: Relation;
        let descriptor: TupleDesc;
        let mut atcmds: *mut List = NIL;
        let mut atcmd: *mut AlterTableCmd;
        /* uninitialized in the C */
        let mut address: ObjectAddress = ObjectAddress {
            classId: 0,
            objectId: 0,
            objectSubId: 0,
        };

        /* Relation is already locked, but we must build a relcache entry. */
        rel = relation_open(viewOid, NoLock);

        /* Make sure it *is* a view. */
        if (*(*rel).rd_rel).relkind != RELKIND_VIEW as c_char {
            ereport!(
                ERROR,
                errcode(ERRCODE_WRONG_OBJECT_TYPE),
                errmsg!("\"%s\" is not a view", RelationGetRelationName(rel))
            );
        }

        /* Also check it's not in use already */
        CheckTableNotInUse(rel, c"CREATE OR REPLACE VIEW".as_ptr());

        /*
         * Due to the namespace visibility rules for temporary objects, we
         * should only end up replacing a temporary view with another
         * temporary view, and similarly for permanent views.
         */
        Assert!((*relation).relpersistence == (*(*rel).rd_rel).relpersistence);

        /*
         * Create a tuple descriptor to compare against the existing view, and
         * verify that the old column list is an initial prefix of the new
         * column list.
         */
        descriptor = BuildDescForRelation(attrList);
        checkViewColumns(descriptor, (*rel).rd_att);

        /*
         * If new attributes have been added, we must add pg_attribute entries
         * for them.  It is convenient (although overkill) to use the ALTER
         * TABLE ADD COLUMN infrastructure for this.
         *
         * Note that we must do this before updating the query for the view,
         * since the rules system requires that the correct view columns be in
         * place when defining the new rules.
         *
         * Also note that ALTER TABLE doesn't run parse transformation on
         * AT_AddColumnToView commands.  The ColumnDef we supply must be ready
         * to execute as-is.
         */
        if list_length(attrList) > (*(*rel).rd_att).natts {
            let mut c: *mut ListCell;
            let mut skip: c_int = (*(*rel).rd_att).natts;

            foreach!(c, attrList, {
                if skip > 0 {
                    /* skip counts down from natts, which is positive here */
                    skip -= 1;
                    continue;
                }
                atcmd = makeNode::<AlterTableCmd>(T_AlterTableCmd);
                (*atcmd).subtype = AT_AddColumnToView;
                (*atcmd).def = *lfirst(c) as *mut Node;
                atcmds = lappend(atcmds, atcmd.cast());
            });

            /* EventTriggerAlterTableStart called by ProcessUtilitySlow */
            AlterTableInternal(viewOid, atcmds, true);

            /* Make the new view columns visible */
            CommandCounterIncrement();
        }

        /*
         * Update the query for the view.
         *
         * Note that we must do this before updating the view options, because
         * the new options may not be compatible with the old view query (for
         * example if we attempt to add the WITH CHECK OPTION, we require that
         * the new view be automatically updatable, but the old view may not
         * have been).
         */
        StoreViewQuery(viewOid, viewParse, replace);

        /* Make the new view query visible */
        CommandCounterIncrement();

        /*
         * Update the view's options.
         *
         * The new options list replaces the existing options list, even if
         * it's empty.
         */
        atcmd = makeNode::<AlterTableCmd>(T_AlterTableCmd);
        (*atcmd).subtype = AT_ReplaceRelOptions;
        (*atcmd).def = options as *mut Node;
        atcmds = list_make1(atcmd);

        /* EventTriggerAlterTableStart called by ProcessUtilitySlow */
        AlterTableInternal(viewOid, atcmds, true);

        /*
         * There is very little to do here to update the view's dependencies.
         * Most view-level dependency relationships, such as those on the
         * owner, schema, and associated composite type, aren't changing.
         * Because we don't allow changing type or collation of an existing
         * view column, those dependencies of the existing columns don't
         * change either, while the AT_AddColumnToView machinery took care of
         * adding such dependencies for new view columns.  The dependencies of
         * the view's query could have changed arbitrarily, but that was dealt
         * with inside StoreViewQuery.  What remains is only to check that
         * view replacement is allowed when we're creating an extension.
         */
        ObjectAddressSet(&raw mut address, RelationRelationId as Oid, viewOid);

        recordDependencyOnCurrentExtension(&raw const address, true);

        /*
         * Seems okay, so return the OID of the pre-existing view.
         */
        relation_close(rel, NoLock); /* keep the lock! */

        address
    } else {
        let createStmt: *mut CreateStmt = makeNode::<CreateStmt>(T_CreateStmt);
        let address: ObjectAddress;

        /*
         * Set the parameters for keys/inheritance etc. All of these are
         * uninteresting for views...
         */
        (*createStmt).relation = relation;
        (*createStmt).tableElts = attrList;
        (*createStmt).inhRelations = NIL;
        (*createStmt).constraints = NIL;
        (*createStmt).options = options;
        (*createStmt).oncommit = ONCOMMIT_NOOP;
        (*createStmt).tablespacename = null_mut();
        (*createStmt).if_not_exists = false;

        /*
         * Create the relation (this will error out if there's an existing
         * view, so we don't need more code to complain if "replace" is
         * false).
         */
        address = DefineRelation(
            createStmt,
            RELKIND_VIEW as c_char,
            InvalidOid,
            null_mut(),
            null_mut(),
        );
        Assert!(address.objectId != InvalidOid);

        /* Make the new view relation visible */
        CommandCounterIncrement();

        /* Store the query for the view */
        StoreViewQuery(address.objectId, viewParse, replace);

        address
    }
}

/*
 * Verify that the columns associated with proposed new view definition match
 * the columns of the old view.  This is similar to equalRowTypes(), with code
 * added to generate specific complaints.  Also, we allow the new view to have
 * more columns than the old.
 */
unsafe fn checkViewColumns(newdesc: TupleDesc, olddesc: TupleDesc) {
    pg_func!(checkViewColumns);

    let mut i: c_int;

    if (*newdesc).natts < (*olddesc).natts {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_TABLE_DEFINITION),
            errmsg!("cannot drop columns from view")
        );
    }

    i = 0;
    while i < (*olddesc).natts {
        let newattr: Form_pg_attribute = TupleDescAttr(newdesc, i);
        let oldattr: Form_pg_attribute = TupleDescAttr(olddesc, i);

        /* XXX msg not right, but we don't support DROP COL on view anyway */
        if (*newattr).attisdropped != (*oldattr).attisdropped {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_TABLE_DEFINITION),
                errmsg!("cannot drop columns from view")
            );
        }

        if strcmp(
            NameStr(&raw const (*newattr).attname),
            NameStr(&raw const (*oldattr).attname),
        ) != 0
        {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_TABLE_DEFINITION),
                errmsg!(
                    "cannot change name of view column \"%s\" to \"%s\"",
                    NameStr(&raw const (*oldattr).attname),
                    NameStr(&raw const (*newattr).attname)
                ),
                errhint!(
                    "Use ALTER VIEW ... RENAME COLUMN ... to change name of view column instead."
                )
            );
        }

        /*
         * We cannot allow type, typmod, or collation to change, since these
         * properties may be embedded in Vars of other views/rules referencing
         * this one.  Other column attributes can be ignored.
         */
        if (*newattr).atttypid != (*oldattr).atttypid
            || (*newattr).atttypmod != (*oldattr).atttypmod
        {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_TABLE_DEFINITION),
                errmsg!(
                    "cannot change data type of view column \"%s\" from %s to %s",
                    NameStr(&raw const (*oldattr).attname),
                    format_type_with_typemod((*oldattr).atttypid, (*oldattr).atttypmod),
                    format_type_with_typemod((*newattr).atttypid, (*newattr).atttypmod)
                )
            );
        }

        /*
         * At this point, attcollations should be both valid or both invalid,
         * so applying get_collation_name unconditionally should be fine.
         */
        if (*newattr).attcollation != (*oldattr).attcollation {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_TABLE_DEFINITION),
                errmsg!(
                    "cannot change collation of view column \"%s\" from \"%s\" to \"%s\"",
                    NameStr(&raw const (*oldattr).attname),
                    get_collation_name((*oldattr).attcollation),
                    get_collation_name((*newattr).attcollation)
                )
            );
        }
        i += 1;
    }

    /*
     * We ignore the constraint fields.  The new view desc can't have any
     * constraints, and the only ones that could be on the old view are
     * defaults, which we are happy to leave in place.
     */
}

unsafe fn DefineViewRules(viewOid: Oid, viewParse: *mut Query, replace: bool) {
    /*
     * Set up the ON SELECT rule.  Since the query has already been through
     * parse analysis, we use DefineQueryRewrite() directly.
     */
    DefineQueryRewrite(
        pstrdup(ViewSelectRuleName.as_ptr()),
        viewOid,
        null_mut(),
        CMD_SELECT,
        true,
        replace,
        list_make1(viewParse),
    );

    /*
     * Someday: automatic ON INSERT, etc
     */
}

/*
 * DefineView
 *		Execute a CREATE VIEW command.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DefineView(
    stmt: *mut ViewStmt,
    queryString: *const c_char,
    stmt_location: c_int,
    stmt_len: c_int,
) -> ObjectAddress {
    pg_func!(DefineView);

    let rawstmt: *mut RawStmt;
    let viewParse: *mut Query;
    let view: *mut RangeVar;
    let mut cell: *mut ListCell;
    let mut check_option: bool;
    let address: ObjectAddress;
    /* uninitialized in the C; filled in by query_uses_temp_object */
    let mut temp_object: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };

    /*
     * Run parse analysis to convert the raw parse tree to a Query.  Note this
     * also acquires sufficient locks on the source table(s).
     */
    rawstmt = makeNode::<RawStmt>(T_RawStmt);
    (*rawstmt).stmt = (*stmt).query;
    (*rawstmt).stmt_location = stmt_location as ParseLoc;
    (*rawstmt).stmt_len = stmt_len as ParseLoc;

    viewParse = parse_analyze_fixedparams(rawstmt, queryString, null_mut(), 0, null_mut());

    /*
     * The grammar should ensure that the result is a single SELECT Query.
     * However, it doesn't forbid SELECT INTO, so we have to check for that.
     */
    if !IsA(viewParse, T_Query) {
        elog!(ERROR, "unexpected parse analysis result");
    }
    if !(*viewParse).utilityStmt.is_null() && IsA((*viewParse).utilityStmt, T_CreateTableAsStmt) {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("views must not contain SELECT INTO")
        );
    }
    if (*viewParse).commandType != CMD_SELECT {
        elog!(ERROR, "unexpected parse analysis result");
    }

    /*
     * Check for unsupported cases.  These tests are redundant with ones in
     * DefineQueryRewrite(), but that function will complain about a bogus ON
     * SELECT rule, and we'd rather the message complain about a view.
     */
    if (*viewParse).hasModifyingCTE {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("views must not contain data-modifying statements in WITH")
        );
    }

    /*
     * If the user specified the WITH CHECK OPTION, add it to the list of
     * reloptions.
     */
    if (*stmt).withCheckOption == LOCAL_CHECK_OPTION {
        (*stmt).options = lappend(
            (*stmt).options,
            makeDefElem(
                c"check_option".as_ptr() as *mut c_char,
                makeString(c"local".as_ptr() as *mut c_char) as *mut Node,
                -1,
            )
            .cast(),
        );
    } else if (*stmt).withCheckOption == CASCADED_CHECK_OPTION {
        (*stmt).options = lappend(
            (*stmt).options,
            makeDefElem(
                c"check_option".as_ptr() as *mut c_char,
                makeString(c"cascaded".as_ptr() as *mut c_char) as *mut Node,
                -1,
            )
            .cast(),
        );
    }

    /*
     * Check that the view is auto-updatable if WITH CHECK OPTION was
     * specified.
     */
    check_option = false;

    foreach!(cell, (*stmt).options, {
        let defel: *mut DefElem = *lfirst(cell) as *mut DefElem;

        if strcmp((*defel).defname, c"check_option".as_ptr()) == 0 {
            check_option = true;
        }
    });

    /*
     * If the check option is specified, look to see if the view is actually
     * auto-updatable or not.
     */
    if check_option {
        let view_updatable_error: *const c_char = view_query_is_auto_updatable(viewParse, true);

        if !view_updatable_error.is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!("WITH CHECK OPTION is supported only on automatically updatable views"),
                /* _(view_updatable_error) is gettext(), its expansion */
                errhint!("%s", gettext(view_updatable_error))
            );
        }
    }

    /*
     * If a list of column names was given, run through and insert these into
     * the actual query tree. - thomas 2000-03-08
     */
    if (*stmt).aliases != NIL {
        let mut alist_item: *mut ListCell = list_head((*stmt).aliases);
        let mut targetList: *mut ListCell;

        foreach!(targetList, (*viewParse).targetList, {
            let te: *mut TargetEntry = lfirst_node::<TargetEntry>(T_TargetEntry, targetList);

            /* junk columns don't get aliases */
            if (*te).resjunk {
                continue;
            }
            (*te).resname = pstrdup(strVal(*lfirst(alist_item)));
            alist_item = lnext((*stmt).aliases, alist_item);
            if alist_item.is_null() {
                break; /* done assigning aliases */
            }
        });

        if !alist_item.is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_SYNTAX_ERROR),
                errmsg!("CREATE VIEW specifies more column names than columns")
            );
        }
    }

    /* Unlogged views are not sensible. */
    if (*(*stmt).view).relpersistence == RELPERSISTENCE_UNLOGGED as c_char {
        ereport!(
            ERROR,
            errcode(ERRCODE_SYNTAX_ERROR),
            errmsg!("views cannot be unlogged because they do not have storage")
        );
    }

    /*
     * If the user didn't explicitly ask for a temporary view, check whether
     * we need one implicitly.  We allow TEMP to be inserted automatically as
     * long as the CREATE command is consistent with that --- no explicit
     * schema name.
     */
    view = copyObject((*stmt).view); /* don't corrupt original command */
    if (*view).relpersistence == RELPERSISTENCE_PERMANENT as c_char
        && query_uses_temp_object(viewParse, &raw mut temp_object)
    {
        (*view).relpersistence = RELPERSISTENCE_TEMP as c_char;
        ereport!(
            NOTICE,
            errmsg!("view \"%s\" will be a temporary view", (*view).relname),
            errdetail!(
                "It depends on temporary %s.",
                getObjectDescription(&raw const temp_object, false)
            )
        );
    }

    /*
     * Create the view relation
     *
     * NOTE: if it already exists and replace is false, the xact will be
     * aborted.
     */
    address = DefineVirtualRelation(
        view,
        (*viewParse).targetList,
        (*stmt).replace,
        (*stmt).options,
        viewParse,
    );

    address
}

/*
 * Use the rules system to store the query for the view.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn StoreViewQuery(viewOid: Oid, viewParse: *mut Query, replace: bool) {
    /*
     * Now create the rules associated with the view.
     */
    DefineViewRules(viewOid, viewParse, replace);
}
