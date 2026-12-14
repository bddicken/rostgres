/*-------------------------------------------------------------------------
 *
 * copy.rs
 *		Implements the COPY utility command
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/commands/copy.rs
 *
 * Ported from copy.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::ptr::null_mut;

use pg_sys::libc::{strchr, strcmp, strlen, strncmp};
use pg_sys::*;

pg_check_decl!(DoCopy(_, _, _, _, _));
pg_check_decl!(ProcessCopyOptions(_, _, _, _));
pg_check_decl!(CopyGetAttnums(_, _, _));

/*
 *	 DoCopy executes the SQL COPY statement
 *
 * Either unload or reload contents of table <relation>, depending on <from>.
 * (<from> = true means we are inserting into the table.)  In the "TO" case
 * we also support copying the output of an arbitrary SELECT, INSERT, UPDATE
 * or DELETE query.
 *
 * If <pipe> is false, transfer is between the table and the file named
 * <filename>.  Otherwise, transfer is between the table and our regular
 * input/output stream. The latter could be either stdin/stdout or a
 * socket, depending on whether we're running under Postmaster control.
 *
 * Do not allow a Postgres user without the 'pg_read_server_files' or
 * 'pg_write_server_files' role to read from or write to a file.
 *
 * Do not allow the copy if user doesn't have proper permission to access
 * the table or the specifically requested columns.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DoCopy(
    pstate: *mut ParseState,
    stmt: *const CopyStmt,
    stmt_location: c_int,
    stmt_len: c_int,
    processed: *mut uint64,
) {
    pg_func!(DoCopy);

    let is_from: bool = (*stmt).is_from;
    let pipe: bool = (*stmt).filename.is_null();
    let mut rel: Relation;
    let relid: Oid;
    let mut query: *mut RawStmt = null_mut();
    let mut whereClause: *mut Node = null_mut();

    /*
     * Disallow COPY to/from file or program except to users with the
     * appropriate role.
     */
    if !pipe {
        if (*stmt).is_program {
            if !has_privs_of_role(GetUserId(), ROLE_PG_EXECUTE_SERVER_PROGRAM as Oid) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
                    errmsg!("permission denied to COPY to or from an external program"),
                    errdetail!(
                        "Only roles with privileges of the \"%s\" role may COPY to or from an external program.",
                        c"pg_execute_server_program".as_ptr()
                    ),
                    errhint!(
                        "Anyone can COPY to stdout or from stdin. psql's \\copy command also works for anyone."
                    )
                );
            }
        } else {
            if is_from && !has_privs_of_role(GetUserId(), ROLE_PG_READ_SERVER_FILES as Oid) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
                    errmsg!("permission denied to COPY from a file"),
                    errdetail!(
                        "Only roles with privileges of the \"%s\" role may COPY from a file.",
                        c"pg_read_server_files".as_ptr()
                    ),
                    errhint!(
                        "Anyone can COPY to stdout or from stdin. psql's \\copy command also works for anyone."
                    )
                );
            }

            if !is_from && !has_privs_of_role(GetUserId(), ROLE_PG_WRITE_SERVER_FILES as Oid) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
                    errmsg!("permission denied to COPY to a file"),
                    errdetail!(
                        "Only roles with privileges of the \"%s\" role may COPY to a file.",
                        c"pg_write_server_files".as_ptr()
                    ),
                    errhint!(
                        "Anyone can COPY to stdout or from stdin. psql's \\copy command also works for anyone."
                    )
                );
            }
        }
    }

    if !(*stmt).relation.is_null() {
        let lockmode: LOCKMODE = if is_from {
            RowExclusiveLock as LOCKMODE
        } else {
            AccessShareLock as LOCKMODE
        };
        let nsitem: *mut ParseNamespaceItem;
        let perminfo: *mut RTEPermissionInfo;
        let tupDesc: TupleDesc;
        let attnums: *mut List;
        let mut cur: *mut ListCell;

        Assert!((*stmt).query.is_null());

        /* Open and lock the relation, using the appropriate lock type. */
        rel = table_openrv((*stmt).relation, lockmode);

        relid = RelationGetRelid(rel);

        nsitem = addRangeTableEntryForRelation(pstate, rel, lockmode, null_mut(), false, false);

        perminfo = (*nsitem).p_perminfo;
        (*perminfo).requiredPerms = if is_from {
            ACL_INSERT as AclMode
        } else {
            ACL_SELECT as AclMode
        };

        if !(*stmt).whereClause.is_null() {
            let mut expr_attrs: *mut Bitmapset = null_mut();
            let mut i: c_int;

            /* Add nsitem to query namespace */
            addNSItemToQuery(pstate, nsitem, false, true, true);

            /* Transform the raw expression tree */
            whereClause = transformExpr(pstate, (*stmt).whereClause, EXPR_KIND_COPY_WHERE);

            /* Make sure it yields a boolean result */
            whereClause = coerce_to_boolean(pstate, whereClause, c"WHERE".as_ptr());

            /* We have to fix its collations too */
            assign_expr_collations(pstate, whereClause);

            /*
             * Identify all columns used in the WHERE clause's expression.  If
             * there's a whole-row reference, replace it with a range of all
             * the user columns (caution: that'll include dropped columns).
             */
            pull_varattnos(whereClause, 1, &raw mut expr_attrs);
            if bms_is_member(0 - FirstLowInvalidHeapAttributeNumber, expr_attrs) {
                /* natts <= MaxHeapAttributeNumber: no overflow */
                expr_attrs = bms_add_range(
                    expr_attrs,
                    1 - FirstLowInvalidHeapAttributeNumber,
                    RelationGetNumberOfAttributes(rel) as c_int
                        - FirstLowInvalidHeapAttributeNumber,
                );
                expr_attrs = bms_del_member(expr_attrs, 0 - FirstLowInvalidHeapAttributeNumber);
            }

            /* Now we can scan each column needed in the WHERE clause */
            i = -1;
            loop {
                i = bms_next_member(expr_attrs, i);
                if i < 0 {
                    break;
                }
                /* i >= 0, and the constant is negative: no overflow */
                let attno: AttrNumber = (i + FirstLowInvalidHeapAttributeNumber) as AttrNumber;
                let att: Form_pg_attribute;

                Assert!(attno != 0); /* removed above */

                /*
                 * Prohibit system columns in the WHERE clause.  They won't
                 * have been filled yet when the filtering happens.  (We could
                 * allow tableoid, but right now it isn't really useful: it
                 * will read as the target table's OID.  Any conceivable use
                 * for such a WHERE clause would probably wish it to read as
                 * the target partition's OID, which is not known yet.
                 * Disallow it to keep flexibility to change that sometime.)
                 */
                if attno < 0 {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_INVALID_COLUMN_REFERENCE),
                        errmsg!("system columns are not supported in COPY FROM WHERE conditions"),
                        errdetail!(
                            "Column \"%s\" is a system column.",
                            get_attname(RelationGetRelid(rel), attno, false)
                        )
                    );
                }

                /*
                 * Prohibit generated columns in the WHERE clause.  Stored
                 * generated columns are not yet computed when the filtering
                 * happens.  Virtual generated columns could probably work (we
                 * would need to expand them somewhere around here), but for
                 * now we keep them consistent with the stored variant.
                 */
                /* attno - 1: attno > 0 here */
                att = TupleDescAttr(RelationGetDescr(rel), attno as c_int - 1);
                if (*att).attgenerated != 0 && !(*att).attisdropped {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_INVALID_COLUMN_REFERENCE),
                        errmsg!(
                            "generated columns are not supported in COPY FROM WHERE conditions"
                        ),
                        errdetail!(
                            "Column \"%s\" is a generated column.",
                            get_attname(RelationGetRelid(rel), attno, false)
                        )
                    );
                }
            }

            /* Reduce WHERE clause to standard list-of-AND-terms form */
            whereClause = eval_const_expressions(null_mut(), whereClause);

            whereClause = canonicalize_qual(whereClause as *mut Expr, false) as *mut Node;
            whereClause = make_ands_implicit(whereClause as *mut Expr) as *mut Node;
            fix_opfuncids(whereClause);
        }

        tupDesc = RelationGetDescr(rel);
        attnums = CopyGetAttnums(tupDesc, rel, (*stmt).attlist);
        foreach!(cur, attnums, {
            let attno: c_int;
            let bms: *mut *mut Bitmapset;

            /* an attribute number <= MaxHeapAttributeNumber: no overflow */
            attno = *lfirst_int(cur) - FirstLowInvalidHeapAttributeNumber;
            bms = if is_from {
                &raw mut (*perminfo).insertedCols
            } else {
                &raw mut (*perminfo).selectedCols
            };

            *bms = bms_add_member(*bms, attno);
        });
        ExecCheckPermissions((*pstate).p_rtable, list_make1(perminfo), true);

        /*
         * Permission check for row security policies.
         *
         * check_enable_rls will ereport(ERROR) if the user has requested
         * something invalid and will otherwise indicate if we should enable
         * RLS (returns RLS_ENABLED) or not for this COPY statement.
         *
         * If the relation has a row security policy and we are to apply it
         * then perform a "query" copy and allow the normal query processing
         * to handle the policies.
         *
         * If RLS is not enabled for this, then just fall through to the
         * normal non-filtering relation handling.
         */
        if check_enable_rls(relid, InvalidOid, false) == RLS_ENABLED as c_int {
            let select: *mut SelectStmt;
            let mut cr: *mut ColumnRef;
            let mut target: *mut ResTarget;
            let from: *mut RangeVar;
            let mut targetList: *mut List = NIL;

            if is_from {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                    errmsg!("COPY FROM not supported with row-level security"),
                    errhint!("Use INSERT statements instead.")
                );
            }

            /*
             * Build target list
             *
             * If no columns are specified in the attribute list of the COPY
             * command, then the target list is 'all' columns. Therefore, '*'
             * should be used as the target list for the resulting SELECT
             * statement.
             *
             * In the case that columns are specified in the attribute list,
             * create a ColumnRef and ResTarget for each column and add them
             * to the target list for the resulting SELECT statement.
             */
            if (*stmt).attlist.is_null() {
                cr = makeNode::<ColumnRef>(T_ColumnRef);
                (*cr).fields = list_make1(makeNode::<A_Star>(T_A_Star));
                (*cr).location = -1;

                target = makeNode::<ResTarget>(T_ResTarget);
                (*target).name = null_mut();
                (*target).indirection = NIL;
                (*target).val = cr as *mut Node;
                (*target).location = -1;

                targetList = list_make1(target);
            } else {
                let mut lc: *mut ListCell;

                foreach!(lc, (*stmt).attlist, {
                    /*
                     * Build the ColumnRef for each column.  The ColumnRef
                     * 'fields' property is a String node that corresponds to
                     * the column name respectively.
                     */
                    cr = makeNode::<ColumnRef>(T_ColumnRef);
                    (*cr).fields = list_make1(*lfirst(lc));
                    (*cr).location = -1;

                    /* Build the ResTarget and add the ColumnRef to it. */
                    target = makeNode::<ResTarget>(T_ResTarget);
                    (*target).name = null_mut();
                    (*target).indirection = NIL;
                    (*target).val = cr as *mut Node;
                    (*target).location = -1;

                    /* Add each column to the SELECT statement's target list */
                    targetList = lappend(targetList, target as *mut c_void);
                });
            }

            /*
             * Build RangeVar for from clause, fully qualified based on the
             * relation which we have opened and locked.  Use "ONLY" so that
             * COPY retrieves rows from only the target table not any
             * inheritance children, the same as when RLS doesn't apply.
             *
             * However, when copying data from a partitioned table, we don't
             * use "ONLY", since we need to retrieve rows from its descendant
             * tables too.
             */
            from = makeRangeVar(
                get_namespace_name(RelationGetNamespace(rel)),
                pstrdup(RelationGetRelationName(rel)),
                -1,
            );
            (*from).inh = (*(*rel).rd_rel).relkind == RELKIND_PARTITIONED_TABLE as c_char;

            /* Build query */
            select = makeNode::<SelectStmt>(T_SelectStmt);
            (*select).targetList = targetList;
            (*select).fromClause = list_make1(from);

            query = makeNode::<RawStmt>(T_RawStmt);
            (*query).stmt = select as *mut Node;
            (*query).stmt_location = stmt_location as ParseLoc;
            (*query).stmt_len = stmt_len as ParseLoc;

            /*
             * Close the relation for now, but keep the lock on it to prevent
             * changes between now and when we start the query-based COPY.
             *
             * We'll reopen it later as part of the query-based COPY.
             */
            table_close(rel, NoLock as LOCKMODE);
            rel = null_mut();
        }
    } else {
        Assert!(!(*stmt).query.is_null());

        query = makeNode::<RawStmt>(T_RawStmt);
        (*query).stmt = (*stmt).query;
        (*query).stmt_location = stmt_location as ParseLoc;
        (*query).stmt_len = stmt_len as ParseLoc;

        relid = InvalidOid;
        rel = null_mut();
    }

    if is_from {
        let cstate: CopyFromState;

        Assert!(!rel.is_null());

        /* check read-only transaction and parallel mode */
        if XactReadOnly && !(*rel).rd_islocaltemp {
            PreventCommandIfReadOnly(c"COPY FROM".as_ptr());
        }

        cstate = BeginCopyFrom(
            pstate,
            rel,
            whereClause,
            (*stmt).filename,
            (*stmt).is_program,
            None,
            (*stmt).attlist,
            (*stmt).options,
        );
        *processed = CopyFrom(cstate); /* copy from file to database */
        EndCopyFrom(cstate);
    } else {
        let cstate: CopyToState;

        cstate = BeginCopyTo(
            pstate,
            rel,
            query,
            relid,
            (*stmt).filename,
            (*stmt).is_program,
            None,
            (*stmt).attlist,
            (*stmt).options,
        );
        *processed = DoCopyTo(cstate); /* copy from database to file */
        EndCopyTo(cstate);
    }

    if !rel.is_null() {
        table_close(rel, NoLock as LOCKMODE);
    }
}

/*
 * Extract the CopyFormatOptions.header_line value from a DefElem.
 *
 * Parses the HEADER option for COPY, which can be a boolean, an integer greater
 * than or equal to zero (number of lines to skip), or the special value
 * "match".
 */
unsafe fn defGetCopyHeaderOption(def: *mut DefElem, is_from: bool) -> c_int {
    pg_func!(defGetCopyHeaderOption);

    #[allow(unused_assignments)] /* the C initializes it, then assigns it */ let mut ival: c_int =
        COPY_HEADER_FALSE;

    /*
     * If no parameter value given, assume "true" is meant.
     */
    if (*def).arg.is_null() {
        return COPY_HEADER_TRUE;
    }

    /*
     * Allow an integer value greater than or equal to zero (integers
     * specified as strings are also accepted, mainly for file_fdw foreign
     * table options), "true", "false", "on", "off", or "match".
     */
    match nodeTag((*def).arg) {
        T_Integer => {
            ival = intVal((*def).arg);
        }
        _ => {
            let sval: *mut c_char = defGetString(def);

            /*
             * The set of strings accepted here should match up with the
             * grammar's opt_boolean_or_string production.
             */
            if pg_strcasecmp(sval, c"true".as_ptr()) == 0 {
                return COPY_HEADER_TRUE;
            }
            if pg_strcasecmp(sval, c"false".as_ptr()) == 0 {
                return COPY_HEADER_FALSE;
            }
            if pg_strcasecmp(sval, c"on".as_ptr()) == 0 {
                return COPY_HEADER_TRUE;
            }
            if pg_strcasecmp(sval, c"off".as_ptr()) == 0 {
                return COPY_HEADER_FALSE;
            }
            if pg_strcasecmp(sval, c"match".as_ptr()) == 0 {
                if !is_from {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                        errmsg!("cannot use \"%s\" with HEADER in COPY TO", sval)
                    );
                }
                return COPY_HEADER_MATCH;
            } else {
                let mut escontext: ErrorSaveContext = ErrorSaveContext {
                    type_: T_ErrorSaveContext,
                    error_occurred: false,
                    details_wanted: false,
                    error_data: null_mut(),
                };

                /* Check if the header is a valid integer */
                ival = pg_strtoint32_safe(sval, &raw mut escontext as *mut Node);
                if escontext.error_occurred {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_SYNTAX_ERROR),
                        /*- translator: first %s is the name of a COPY option, e.g. ON_ERROR,
                        second %s is the special value "match" for that option */
                        errmsg!(
                            "%s requires a Boolean value, an integer value greater than or equal to zero, or the string \"%s\"",
                            (*def).defname,
                            c"match".as_ptr()
                        )
                    );
                }
            }
        }
    }

    if ival < 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!(
                "a negative integer value cannot be specified for %s",
                (*def).defname
            )
        );
    }

    if !is_from && ival > 1 {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("cannot use multi-line header in COPY TO")
        );
    }

    ival
}

/*
 * Extract a CopyOnErrorChoice value from a DefElem.
 */
unsafe fn defGetCopyOnErrorChoice(
    def: *mut DefElem,
    pstate: *mut ParseState,
    is_from: bool,
) -> CopyOnErrorChoice {
    pg_func!(defGetCopyOnErrorChoice);

    let sval: *mut c_char = defGetString(def);

    if !is_from {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            /*- translator: first %s is the name of a COPY option, e.g. ON_ERROR,
            second %s is a COPY with direction, e.g. COPY TO */
            errmsg!(
                "COPY %s cannot be used with %s",
                c"ON_ERROR".as_ptr(),
                c"COPY TO".as_ptr()
            ),
            parser_errposition(pstate, (*def).location)
        );
    }

    if pg_strcasecmp(sval, c"stop".as_ptr()) == 0 {
        return COPY_ON_ERROR_STOP;
    }
    if pg_strcasecmp(sval, c"ignore".as_ptr()) == 0 {
        return COPY_ON_ERROR_IGNORE;
    }
    if pg_strcasecmp(sval, c"set_null".as_ptr()) == 0 {
        return COPY_ON_ERROR_SET_NULL;
    }

    ereport!(
        ERROR,
        errcode(ERRCODE_INVALID_PARAMETER_VALUE),
        /*- translator: first %s is the name of a COPY option, e.g. ON_ERROR */
        errmsg!("COPY %s \"%s\" not recognized", c"ON_ERROR".as_ptr(), sval),
        parser_errposition(pstate, (*def).location)
    );
    /* return COPY_ON_ERROR_STOP;  keep compiler quiet: unreachable */
}

/*
 * Extract REJECT_LIMIT value from a DefElem.
 *
 * REJECT_LIMIT can be specified in two ways: as an int64 for the COPY command
 * option or as a single-quoted string for the foreign table option using
 * file_fdw. Therefore this function needs to handle both formats.
 */
unsafe fn defGetCopyRejectLimitOption(def: *mut DefElem) -> int64 {
    pg_func!(defGetCopyRejectLimitOption);

    let reject_limit: int64;

    if (*def).arg.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_SYNTAX_ERROR),
            errmsg!("%s requires a numeric value", (*def).defname)
        );
    } else if IsA((*def).arg, T_String) {
        reject_limit = pg_strtoint64(strVal((*def).arg));
    } else {
        reject_limit = defGetInt64(def);
    }

    if reject_limit <= 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            /* "%" PRId64 */
            errmsg!(
                "REJECT_LIMIT (%lld) must be greater than zero",
                reject_limit
            )
        );
    }

    reject_limit
}

/*
 * Extract a CopyLogVerbosityChoice value from a DefElem.
 */
unsafe fn defGetCopyLogVerbosityChoice(
    def: *mut DefElem,
    pstate: *mut ParseState,
) -> CopyLogVerbosityChoice {
    pg_func!(defGetCopyLogVerbosityChoice);

    let sval: *mut c_char;

    /*
     * Allow "silent", "default", or "verbose" values.
     */
    sval = defGetString(def);
    if pg_strcasecmp(sval, c"silent".as_ptr()) == 0 {
        return COPY_LOG_VERBOSITY_SILENT;
    }
    if pg_strcasecmp(sval, c"default".as_ptr()) == 0 {
        return COPY_LOG_VERBOSITY_DEFAULT;
    }
    if pg_strcasecmp(sval, c"verbose".as_ptr()) == 0 {
        return COPY_LOG_VERBOSITY_VERBOSE;
    }

    ereport!(
        ERROR,
        errcode(ERRCODE_INVALID_PARAMETER_VALUE),
        /*- translator: first %s is the name of a COPY option, e.g. ON_ERROR */
        errmsg!(
            "COPY %s \"%s\" not recognized",
            c"LOG_VERBOSITY".as_ptr(),
            sval
        ),
        parser_errposition(pstate, (*def).location)
    );
    /* return COPY_LOG_VERBOSITY_DEFAULT;  keep compiler quiet: unreachable */
}

/*
 * Process the statement option list for COPY.
 *
 * Scan the options list (a list of DefElem) and transpose the information
 * into *opts_out, applying appropriate error checking.
 *
 * If 'opts_out' is not NULL, it is assumed to be filled with zeroes initially.
 *
 * This is exported so that external users of the COPY API can sanity-check
 * a list of options.  In that usage, 'opts_out' can be passed as NULL and
 * the collected data is just leaked until CurrentMemoryContext is reset.
 *
 * Note that additional checking, such as whether column names listed in FORCE
 * QUOTE actually exist, has to be applied later.  This just checks for
 * self-consistency of the options list.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ProcessCopyOptions(
    pstate: *mut ParseState,
    mut opts_out: *mut CopyFormatOptions,
    is_from: bool,
    options: *mut List,
) {
    pg_func!(ProcessCopyOptions);

    let mut format_specified: bool = false;
    let mut freeze_specified: bool = false;
    let mut header_specified: bool = false;
    let mut on_error_specified: bool = false;
    let mut log_verbosity_specified: bool = false;
    let mut reject_limit_specified: bool = false;
    let mut force_array_specified: bool = false;
    let mut option: *mut ListCell;

    /* Support external use for option sanity checking */
    if opts_out.is_null() {
        opts_out = palloc0_object::<CopyFormatOptions>();
    }

    (*opts_out).file_encoding = -1;
    /* default format */
    (*opts_out).format = COPY_FORMAT_TEXT;

    /* Extract options from the statement node tree */
    foreach!(option, options, {
        let defel: *mut DefElem = lfirst_node::<DefElem>(T_DefElem, option);

        if strcmp((*defel).defname, c"format".as_ptr()) == 0 {
            let fmt: *mut c_char = defGetString(defel);

            if format_specified {
                errorConflictingDefElem(defel, pstate);
            }
            format_specified = true;
            if strcmp(fmt, c"text".as_ptr()) == 0 {
                (*opts_out).format = COPY_FORMAT_TEXT;
            } else if strcmp(fmt, c"csv".as_ptr()) == 0 {
                (*opts_out).format = COPY_FORMAT_CSV;
            } else if strcmp(fmt, c"binary".as_ptr()) == 0 {
                (*opts_out).format = COPY_FORMAT_BINARY;
            } else if strcmp(fmt, c"json".as_ptr()) == 0 {
                (*opts_out).format = COPY_FORMAT_JSON;
            } else {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!("COPY format \"%s\" not recognized", fmt),
                    parser_errposition(pstate, (*defel).location)
                );
            }
        } else if strcmp((*defel).defname, c"freeze".as_ptr()) == 0 {
            if freeze_specified {
                errorConflictingDefElem(defel, pstate);
            }
            freeze_specified = true;
            (*opts_out).freeze = defGetBoolean(defel);
        } else if strcmp((*defel).defname, c"delimiter".as_ptr()) == 0 {
            if !(*opts_out).delim.is_null() {
                errorConflictingDefElem(defel, pstate);
            }
            (*opts_out).delim = defGetString(defel);
        } else if strcmp((*defel).defname, c"null".as_ptr()) == 0 {
            if !(*opts_out).null_print.is_null() {
                errorConflictingDefElem(defel, pstate);
            }
            (*opts_out).null_print = defGetString(defel);
        } else if strcmp((*defel).defname, c"default".as_ptr()) == 0 {
            if !(*opts_out).default_print.is_null() {
                errorConflictingDefElem(defel, pstate);
            }
            (*opts_out).default_print = defGetString(defel);
        } else if strcmp((*defel).defname, c"header".as_ptr()) == 0 {
            if header_specified {
                errorConflictingDefElem(defel, pstate);
            }
            header_specified = true;
            (*opts_out).header_line = defGetCopyHeaderOption(defel, is_from);
        } else if strcmp((*defel).defname, c"quote".as_ptr()) == 0 {
            if !(*opts_out).quote.is_null() {
                errorConflictingDefElem(defel, pstate);
            }
            (*opts_out).quote = defGetString(defel);
        } else if strcmp((*defel).defname, c"escape".as_ptr()) == 0 {
            if !(*opts_out).escape.is_null() {
                errorConflictingDefElem(defel, pstate);
            }
            (*opts_out).escape = defGetString(defel);
        } else if strcmp((*defel).defname, c"force_quote".as_ptr()) == 0 {
            if !(*opts_out).force_quote.is_null() || (*opts_out).force_quote_all {
                errorConflictingDefElem(defel, pstate);
            }
            if !(*defel).arg.is_null() && IsA((*defel).arg, T_A_Star) {
                (*opts_out).force_quote_all = true;
            } else if !(*defel).arg.is_null() && IsA((*defel).arg, T_List) {
                (*opts_out).force_quote = castNode::<List, Node>(T_List, (*defel).arg);
            } else {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!(
                        "argument to option \"%s\" must be a list of column names",
                        (*defel).defname
                    ),
                    parser_errposition(pstate, (*defel).location)
                );
            }
        } else if strcmp((*defel).defname, c"force_not_null".as_ptr()) == 0 {
            if !(*opts_out).force_notnull.is_null() || (*opts_out).force_notnull_all {
                errorConflictingDefElem(defel, pstate);
            }
            if !(*defel).arg.is_null() && IsA((*defel).arg, T_A_Star) {
                (*opts_out).force_notnull_all = true;
            } else if !(*defel).arg.is_null() && IsA((*defel).arg, T_List) {
                (*opts_out).force_notnull = castNode::<List, Node>(T_List, (*defel).arg);
            } else {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!(
                        "argument to option \"%s\" must be a list of column names",
                        (*defel).defname
                    ),
                    parser_errposition(pstate, (*defel).location)
                );
            }
        } else if strcmp((*defel).defname, c"force_null".as_ptr()) == 0 {
            if !(*opts_out).force_null.is_null() || (*opts_out).force_null_all {
                errorConflictingDefElem(defel, pstate);
            }
            if !(*defel).arg.is_null() && IsA((*defel).arg, T_A_Star) {
                (*opts_out).force_null_all = true;
            } else if !(*defel).arg.is_null() && IsA((*defel).arg, T_List) {
                (*opts_out).force_null = castNode::<List, Node>(T_List, (*defel).arg);
            } else {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!(
                        "argument to option \"%s\" must be a list of column names",
                        (*defel).defname
                    ),
                    parser_errposition(pstate, (*defel).location)
                );
            }
        } else if strcmp((*defel).defname, c"convert_selectively".as_ptr()) == 0 {
            /*
             * Undocumented, not-accessible-from-SQL option: convert only the
             * named columns to binary form, storing the rest as NULLs. It's
             * allowed for the column list to be NIL.
             */
            if (*opts_out).convert_selectively {
                errorConflictingDefElem(defel, pstate);
            }
            (*opts_out).convert_selectively = true;
            if (*defel).arg.is_null() || IsA((*defel).arg, T_List) {
                (*opts_out).convert_select = castNode::<List, Node>(T_List, (*defel).arg);
            } else {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!(
                        "argument to option \"%s\" must be a list of column names",
                        (*defel).defname
                    ),
                    parser_errposition(pstate, (*defel).location)
                );
            }
        } else if strcmp((*defel).defname, c"encoding".as_ptr()) == 0 {
            if (*opts_out).file_encoding >= 0 {
                errorConflictingDefElem(defel, pstate);
            }
            (*opts_out).file_encoding = pg_char_to_encoding(defGetString(defel));
            if (*opts_out).file_encoding < 0 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!(
                        "argument to option \"%s\" must be a valid encoding name",
                        (*defel).defname
                    ),
                    parser_errposition(pstate, (*defel).location)
                );
            }
        } else if strcmp((*defel).defname, c"force_array".as_ptr()) == 0 {
            if force_array_specified {
                errorConflictingDefElem(defel, pstate);
            }
            force_array_specified = true;
            (*opts_out).force_array = defGetBoolean(defel);
        } else if strcmp((*defel).defname, c"on_error".as_ptr()) == 0 {
            if on_error_specified {
                errorConflictingDefElem(defel, pstate);
            }
            on_error_specified = true;
            (*opts_out).on_error = defGetCopyOnErrorChoice(defel, pstate, is_from);
        } else if strcmp((*defel).defname, c"log_verbosity".as_ptr()) == 0 {
            if log_verbosity_specified {
                errorConflictingDefElem(defel, pstate);
            }
            log_verbosity_specified = true;
            (*opts_out).log_verbosity = defGetCopyLogVerbosityChoice(defel, pstate);
        } else if strcmp((*defel).defname, c"reject_limit".as_ptr()) == 0 {
            if reject_limit_specified {
                errorConflictingDefElem(defel, pstate);
            }
            reject_limit_specified = true;
            (*opts_out).reject_limit = defGetCopyRejectLimitOption(defel);
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_SYNTAX_ERROR),
                errmsg!("option \"%s\" not recognized", (*defel).defname),
                parser_errposition(pstate, (*defel).location)
            );
        }
    });

    /*
     * Check for incompatible options (must do these three before inserting
     * defaults)
     */
    if !(*opts_out).delim.is_null()
        && ((*opts_out).format == COPY_FORMAT_BINARY || (*opts_out).format == COPY_FORMAT_JSON)
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_SYNTAX_ERROR),
            if (*opts_out).format == COPY_FORMAT_BINARY {
                errmsg!("cannot specify %s in BINARY mode", c"DELIMITER".as_ptr())
            } else {
                errmsg!("cannot specify %s in JSON mode", c"DELIMITER".as_ptr())
            }
        );
    }

    if !(*opts_out).null_print.is_null()
        && ((*opts_out).format == COPY_FORMAT_BINARY || (*opts_out).format == COPY_FORMAT_JSON)
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_SYNTAX_ERROR),
            if (*opts_out).format == COPY_FORMAT_BINARY {
                errmsg!("cannot specify %s in BINARY mode", c"NULL".as_ptr())
            } else {
                errmsg!("cannot specify %s in JSON mode", c"NULL".as_ptr())
            }
        );
    }

    if !(*opts_out).default_print.is_null()
        && ((*opts_out).format == COPY_FORMAT_BINARY || (*opts_out).format == COPY_FORMAT_JSON)
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_SYNTAX_ERROR),
            if (*opts_out).format == COPY_FORMAT_BINARY {
                errmsg!("cannot specify %s in BINARY mode", c"DEFAULT".as_ptr())
            } else {
                errmsg!("cannot specify %s in JSON mode", c"DEFAULT".as_ptr())
            }
        );
    }

    /* Set defaults for omitted options */
    if (*opts_out).delim.is_null() {
        (*opts_out).delim = if (*opts_out).format == COPY_FORMAT_CSV {
            c",".as_ptr() as *mut c_char
        } else {
            c"\t".as_ptr() as *mut c_char
        };
    }

    if (*opts_out).null_print.is_null() {
        (*opts_out).null_print = if (*opts_out).format == COPY_FORMAT_CSV {
            c"".as_ptr() as *mut c_char
        } else {
            c"\\N".as_ptr() as *mut c_char
        };
    }
    (*opts_out).null_print_len = strlen((*opts_out).null_print) as c_int;

    if (*opts_out).format == COPY_FORMAT_CSV {
        if (*opts_out).quote.is_null() {
            (*opts_out).quote = c"\"".as_ptr() as *mut c_char;
        }
        if (*opts_out).escape.is_null() {
            (*opts_out).escape = (*opts_out).quote;
        }
    }

    /* Only single-byte delimiter strings are supported. */
    if strlen((*opts_out).delim) != 1 {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("COPY delimiter must be a single one-byte character")
        );
    }

    /* Disallow end-of-line characters */
    if !strchr((*opts_out).delim, b'\r' as c_int).is_null()
        || !strchr((*opts_out).delim, b'\n' as c_int).is_null()
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("COPY delimiter cannot be newline or carriage return")
        );
    }

    if !strchr((*opts_out).null_print, b'\r' as c_int).is_null()
        || !strchr((*opts_out).null_print, b'\n' as c_int).is_null()
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("COPY null representation cannot use newline or carriage return")
        );
    }

    if !(*opts_out).default_print.is_null() {
        (*opts_out).default_print_len = strlen((*opts_out).default_print) as c_int;

        if !strchr((*opts_out).default_print, b'\r' as c_int).is_null()
            || !strchr((*opts_out).default_print, b'\n' as c_int).is_null()
        {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("COPY default representation cannot use newline or carriage return")
            );
        }
    }

    /*
     * Disallow unsafe delimiter characters in non-CSV mode.  We can't allow
     * backslash because it would be ambiguous.  We can't allow the other
     * cases because data characters matching the delimiter must be
     * backslashed, and certain backslash combinations are interpreted
     * non-literally by COPY IN.  Disallowing all lower case ASCII letters is
     * more than strictly necessary, but seems best for consistency and
     * future-proofing.  Likewise we disallow all digits though only octal
     * digits are actually dangerous.
     */
    if (*opts_out).format != COPY_FORMAT_CSV
        && !strchr(
            c"\\.abcdefghijklmnopqrstuvwxyz0123456789".as_ptr(),
            *(*opts_out).delim as c_int,
        )
        .is_null()
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("COPY delimiter cannot be \"%s\"", (*opts_out).delim)
        );
    }

    /* Check header */
    if (*opts_out).header_line != COPY_HEADER_FALSE
        && ((*opts_out).format == COPY_FORMAT_BINARY || (*opts_out).format == COPY_FORMAT_JSON)
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            /*- translator: %s is the name of a COPY option, e.g. ON_ERROR */
            if (*opts_out).format == COPY_FORMAT_BINARY {
                errmsg!("cannot specify %s in BINARY mode", c"HEADER".as_ptr())
            } else {
                errmsg!("cannot specify %s in JSON mode", c"HEADER".as_ptr())
            }
        );
    }

    /* Check quote */
    if (*opts_out).format != COPY_FORMAT_CSV && !(*opts_out).quote.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            /*- translator: %s is the name of a COPY option, e.g. ON_ERROR */
            errmsg!("COPY %s requires CSV mode", c"QUOTE".as_ptr())
        );
    }

    if (*opts_out).format == COPY_FORMAT_CSV && strlen((*opts_out).quote) != 1 {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("COPY quote must be a single one-byte character")
        );
    }

    if (*opts_out).format == COPY_FORMAT_CSV && *(*opts_out).delim == *(*opts_out).quote {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("COPY delimiter and quote must be different")
        );
    }

    /* Check escape */
    if (*opts_out).format != COPY_FORMAT_CSV && !(*opts_out).escape.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            /*- translator: %s is the name of a COPY option, e.g. ON_ERROR */
            errmsg!("COPY %s requires CSV mode", c"ESCAPE".as_ptr())
        );
    }

    if (*opts_out).format == COPY_FORMAT_CSV && strlen((*opts_out).escape) != 1 {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("COPY escape must be a single one-byte character")
        );
    }

    /* Check force_quote */
    if (*opts_out).format != COPY_FORMAT_CSV
        && (!(*opts_out).force_quote.is_null() || (*opts_out).force_quote_all)
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            /*- translator: %s is the name of a COPY option, e.g. ON_ERROR */
            errmsg!("COPY %s requires CSV mode", c"FORCE_QUOTE".as_ptr())
        );
    }
    if (!(*opts_out).force_quote.is_null() || (*opts_out).force_quote_all) && is_from {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            /*- translator: first %s is the name of a COPY option, e.g. ON_ERROR,
            second %s is a COPY with direction, e.g. COPY TO */
            errmsg!(
                "COPY %s cannot be used with %s",
                c"FORCE_QUOTE".as_ptr(),
                c"COPY FROM".as_ptr()
            )
        );
    }

    /* Check force_notnull */
    if (*opts_out).format != COPY_FORMAT_CSV
        && ((*opts_out).force_notnull != NIL || (*opts_out).force_notnull_all)
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            /*- translator: %s is the name of a COPY option, e.g. ON_ERROR */
            errmsg!("COPY %s requires CSV mode", c"FORCE_NOT_NULL".as_ptr())
        );
    }
    if ((*opts_out).force_notnull != NIL || (*opts_out).force_notnull_all) && !is_from {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            /*- translator: first %s is the name of a COPY option, e.g. ON_ERROR,
            second %s is a COPY with direction, e.g. COPY TO */
            errmsg!(
                "COPY %s cannot be used with %s",
                c"FORCE_NOT_NULL".as_ptr(),
                c"COPY TO".as_ptr()
            )
        );
    }

    /* Check force_null */
    if (*opts_out).format != COPY_FORMAT_CSV
        && ((*opts_out).force_null != NIL || (*opts_out).force_null_all)
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            /*- translator: %s is the name of a COPY option, e.g. ON_ERROR */
            errmsg!("COPY %s requires CSV mode", c"FORCE_NULL".as_ptr())
        );
    }

    if ((*opts_out).force_null != NIL || (*opts_out).force_null_all) && !is_from {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            /*- translator: first %s is the name of a COPY option, e.g. ON_ERROR,
            second %s is a COPY with direction, e.g. COPY TO */
            errmsg!(
                "COPY %s cannot be used with %s",
                c"FORCE_NULL".as_ptr(),
                c"COPY TO".as_ptr()
            )
        );
    }

    /* Don't allow the delimiter to appear in the null string. */
    if !strchr((*opts_out).null_print, *(*opts_out).delim as c_int).is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            /*- translator: %s is the name of a COPY option, e.g. NULL */
            errmsg!(
                "COPY delimiter character must not appear in the %s specification",
                c"NULL".as_ptr()
            )
        );
    }

    /* Don't allow the CSV quote char to appear in the null string. */
    if (*opts_out).format == COPY_FORMAT_CSV
        && !strchr((*opts_out).null_print, *(*opts_out).quote as c_int).is_null()
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            /*- translator: %s is the name of a COPY option, e.g. NULL */
            errmsg!(
                "CSV quote character must not appear in the %s specification",
                c"NULL".as_ptr()
            )
        );
    }

    /* Check freeze */
    if (*opts_out).freeze && !is_from {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            /*- translator: first %s is the name of a COPY option, e.g. ON_ERROR,
            second %s is a COPY with direction, e.g. COPY TO */
            errmsg!(
                "COPY %s cannot be used with %s",
                c"FREEZE".as_ptr(),
                c"COPY TO".as_ptr()
            )
        );
    }

    /* Check json format */
    if (*opts_out).format == COPY_FORMAT_JSON && is_from {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!(
                "COPY %s is not supported for %s",
                c"FORMAT JSON".as_ptr(),
                c"COPY FROM".as_ptr()
            )
        );
    }

    if (*opts_out).format != COPY_FORMAT_JSON && (*opts_out).force_array {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!(
                "COPY %s can only be used with JSON mode",
                c"FORCE_ARRAY".as_ptr()
            )
        );
    }

    if !(*opts_out).default_print.is_null() {
        if !is_from {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                /*- translator: first %s is the name of a COPY option, e.g. ON_ERROR,
                second %s is a COPY with direction, e.g. COPY TO */
                errmsg!(
                    "COPY %s cannot be used with %s",
                    c"DEFAULT".as_ptr(),
                    c"COPY TO".as_ptr()
                )
            );
        }

        /* Don't allow the delimiter to appear in the default string. */
        if !strchr((*opts_out).default_print, *(*opts_out).delim as c_int).is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                /*- translator: %s is the name of a COPY option, e.g. NULL */
                errmsg!(
                    "COPY delimiter character must not appear in the %s specification",
                    c"DEFAULT".as_ptr()
                )
            );
        }

        /* Don't allow the CSV quote char to appear in the default string. */
        if (*opts_out).format == COPY_FORMAT_CSV
            && !strchr((*opts_out).default_print, *(*opts_out).quote as c_int).is_null()
        {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                /*- translator: %s is the name of a COPY option, e.g. NULL */
                errmsg!(
                    "CSV quote character must not appear in the %s specification",
                    c"DEFAULT".as_ptr()
                )
            );
        }

        /* Don't allow the NULL and DEFAULT string to be the same */
        if (*opts_out).null_print_len == (*opts_out).default_print_len
            && strncmp(
                (*opts_out).null_print,
                (*opts_out).default_print,
                (*opts_out).null_print_len as usize,
            ) == 0
        {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!("NULL specification and DEFAULT specification cannot be the same")
            );
        }
    }
    /* Check on_error */
    if (*opts_out).format == COPY_FORMAT_BINARY && (*opts_out).on_error != COPY_ON_ERROR_STOP {
        ereport!(
            ERROR,
            errcode(ERRCODE_SYNTAX_ERROR),
            errmsg!("only ON_ERROR STOP is allowed in BINARY mode")
        );
    }

    if (*opts_out).reject_limit != 0 && (*opts_out).on_error != COPY_ON_ERROR_IGNORE {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            /*- translator: first and second %s are the names of COPY option, e.g.
             * ON_ERROR, third is the value of the COPY option, e.g. IGNORE */
            errmsg!(
                "COPY %s requires %s to be set to %s",
                c"REJECT_LIMIT".as_ptr(),
                c"ON_ERROR".as_ptr(),
                c"IGNORE".as_ptr()
            )
        );
    }
}

/*
 * CopyGetAttnums - build an integer list of attnums to be copied
 *
 * The input attnamelist is either the user-specified column list,
 * or NIL if there was none (in which case we want all the non-dropped
 * columns).
 *
 * We don't include generated columns in the generated full list and we don't
 * allow them to be specified explicitly.  They don't make sense for COPY
 * FROM, but we could possibly allow them for COPY TO.  But this way it's at
 * least ensured that whatever we copy out can be copied back in.
 *
 * rel can be NULL ... it's only used for error reports.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CopyGetAttnums(
    tupDesc: TupleDesc,
    rel: Relation,
    attnamelist: *mut List,
) -> *mut List {
    pg_func!(CopyGetAttnums);

    let mut attnums: *mut List = NIL;

    if attnamelist == NIL {
        /* Generate default column list */
        let attr_count: c_int = (*tupDesc).natts;
        let mut i: c_int;

        i = 0;
        while i < attr_count {
            let attr: *mut CompactAttribute = TupleDescCompactAttr(tupDesc, i);

            if CompactAttribute::attisdropped_raw(attr) || CompactAttribute::attgenerated_raw(attr)
            {
                i += 1;
                continue;
            }
            attnums = lappend_int(attnums, i + 1);
            i += 1;
        }
    } else {
        /* Validate the user-supplied list and extract attnums */
        let mut l: *mut ListCell;

        foreach!(l, attnamelist, {
            let name: *mut c_char = strVal(*lfirst(l));
            let mut attnum: c_int;
            let mut i: c_int;

            /* Lookup column name */
            attnum = InvalidAttrNumber;
            i = 0;
            while i < (*tupDesc).natts {
                let att: Form_pg_attribute = TupleDescAttr(tupDesc, i);

                if (*att).attisdropped {
                    i += 1;
                    continue;
                }
                if namestrcmp(&raw mut (*att).attname, name) == 0 {
                    if (*att).attgenerated != 0 {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_INVALID_COLUMN_REFERENCE),
                            errmsg!("column \"%s\" is a generated column", name),
                            errdetail!("Generated columns cannot be used in COPY.")
                        );
                    }
                    attnum = (*att).attnum as c_int;
                    break;
                }
                i += 1;
            }
            if attnum == InvalidAttrNumber {
                if !rel.is_null() {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_UNDEFINED_COLUMN),
                        errmsg!(
                            "column \"%s\" of relation \"%s\" does not exist",
                            name,
                            RelationGetRelationName(rel)
                        )
                    );
                } else {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_UNDEFINED_COLUMN),
                        errmsg!("column \"%s\" does not exist", name)
                    );
                }
            }
            /* Check for duplicates */
            if list_member_int(attnums, attnum) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_DUPLICATE_COLUMN),
                    errmsg!("column \"%s\" specified more than once", name)
                );
            }
            attnums = lappend_int(attnums, attnum);
        });
    }

    attnums
}

/*
 * PERF: helpers for scanning COPY data many bytes at a time.  19.0's
 * copyto.c and copyfromparse.c look at one byte at a time for the few
 * characters that need attention (control characters, the delimiter, a
 * backslash, the quote).  copy_scan_special() finds the first byte of
 * [p, end) that is in a given set, reading only bytes inside that range,
 * and returns end when there is none.  Its callers then do exactly what the
 * C's loop does at that byte; the bytes skipped are the ones the C's loop
 * steps over without doing anything.  The result is the same pointer a
 * byte-by-byte search gives, on every platform: 16 bytes at a time with
 * SSE2 or NEON (each lane compared exactly), 8 bytes at a time otherwise
 * (word arithmetic whose lowest flagged byte is always a true match: a
 * borrow only moves upward from a matching byte), then byte by byte.
 */

/* The set of bytes copy_scan_special() looks for: every byte below lt (when
 * the LT parameter is true; lt is then 1 to 0x80), and the bytes in c. */
#[derive(Clone, Copy)]
pub(crate) struct CopyScanSet {
    pub(crate) lt: u8,
    pub(crate) c: [u8; 4],
}

const SWAR_LO: u64 = 0x0101_0101_0101_0101;
const SWAR_HI: u64 = 0x8080_8080_8080_8080;

/* Flag (high bit of each byte) the bytes of x in the set; the lowest flag is
 * the first matching byte of x read little-endian, and is exact. */
#[inline(always)]
fn copy_scan_swar<const LT: bool>(x: u64, set: &CopyScanSet) -> u64 {
    let mut m: u64 = 0;
    if LT {
        m = x.wrapping_sub(SWAR_LO.wrapping_mul(set.lt as u64)) & !x & SWAR_HI;
    }
    for &ck in &set.c {
        let y: u64 = x ^ SWAR_LO.wrapping_mul(ck as u64);
        m |= y.wrapping_sub(SWAR_LO) & !y & SWAR_HI;
    }
    m
}

#[inline(always)]
pub(crate) fn copy_scan_byte<const LT: bool>(b: u8, set: &CopyScanSet) -> bool {
    (LT && b < set.lt) || b == set.c[0] || b == set.c[1] || b == set.c[2] || b == set.c[3]
}

#[inline(always)]
pub(crate) unsafe fn copy_scan_special<const LT: bool>(
    mut p: *const u8,
    end: *const u8,
    set: &CopyScanSet,
) -> *const u8 {
    let base: *const u8 = p;

    #[cfg(any(
        target_arch = "x86_64",
        all(target_arch = "aarch64", target_feature = "neon")
    ))]
    if end.offset_from(p) >= size_of::<Vector8>() as isize {
        const VL: usize = size_of::<Vector8>();
        let vlt: Vector8 = vector8_broadcast(set.lt.wrapping_sub(1));
        let v0: Vector8 = vector8_broadcast(set.c[0]);
        let v1: Vector8 = vector8_broadcast(set.c[1]);
        let v2: Vector8 = vector8_broadcast(set.c[2]);
        let v3: Vector8 = vector8_broadcast(set.c[3]);
        let vmatch = |q: *const u8| -> Vector8 {
            let mut chunk: Vector8 = core::mem::zeroed();
            vector8_load(&raw mut chunk, q);
            let mut m: Vector8 = vector8_or(
                vector8_or(vector8_eq(chunk, v0), vector8_eq(chunk, v1)),
                vector8_or(vector8_eq(chunk, v2), vector8_eq(chunk, v3)),
            );
            if LT {
                m = vector8_or(m, vector8_eq(vector8_min(chunk, vlt), chunk));
            }
            m
        };
        loop {
            let m: Vector8 = vmatch(p);
            if vector8_is_highbit_set(m) {
                return p.add(vector8_highbit_mask(m).trailing_zeros() as usize);
            }
            p = p.add(VL);
            if (end.offset_from(p) as usize) < VL {
                break;
            }
        }
        if p == end {
            return end;
        }
        /* the last VL bytes, overlapping bytes already known not to match */
        let q: *const u8 = end.sub(VL);
        let m: Vector8 = vmatch(q);
        if vector8_is_highbit_set(m) {
            return q.add(vector8_highbit_mask(m).trailing_zeros() as usize);
        }
        return end;
    }

    while end.offset_from(p) >= 8 {
        let m: u64 = copy_scan_swar::<LT>(u64::from_le((p as *const u64).read_unaligned()), set);
        if m != 0 {
            return p.add((m.trailing_zeros() / 8) as usize);
        }
        p = p.add(8);
    }
    if p == end {
        return end;
    }
    if end.offset_from(base) >= 8 {
        /* the last 8 bytes, overlapping bytes already known not to match */
        let q: *const u8 = end.sub(8);
        let m: u64 = copy_scan_swar::<LT>(u64::from_le((q as *const u64).read_unaligned()), set);
        if m != 0 {
            return q.add((m.trailing_zeros() / 8) as usize);
        }
        return end;
    }
    if end.offset_from(p) >= 4 {
        /* 4 to 7 bytes in all: the same with two overlapping 4-byte words */
        let m: u64 =
            copy_scan_swar::<LT>(u32::from_le((p as *const u32).read_unaligned()) as u64, set)
                & 0x8080_8080;
        if m != 0 {
            return p.add((m.trailing_zeros() / 8) as usize);
        }
        let q: *const u8 = end.sub(4);
        let m: u64 =
            copy_scan_swar::<LT>(u32::from_le((q as *const u32).read_unaligned()) as u64, set)
                & 0x8080_8080;
        if m != 0 {
            return q.add((m.trailing_zeros() / 8) as usize);
        }
        return end;
    }
    while p < end {
        if copy_scan_byte::<LT>(*p, set) {
            return p;
        }
        p = p.add(1);
    }
    end
}

/* PERF: memcpy of n bytes, without a call for the short runs that COPY
 * moves most of the time.  Same bytes as memcpy; the ranges must not
 * overlap. */
#[inline(always)]
pub(crate) unsafe fn copy_small_memcpy(dst: *mut u8, src: *const u8, n: usize) {
    if n > 32 {
        core::ptr::copy_nonoverlapping(src, dst, n);
    } else if n >= 16 {
        let a: u128 = (src as *const u128).read_unaligned();
        let b: u128 = (src.add(n - 16) as *const u128).read_unaligned();
        (dst as *mut u128).write_unaligned(a);
        (dst.add(n - 16) as *mut u128).write_unaligned(b);
    } else if n >= 8 {
        let a: u64 = (src as *const u64).read_unaligned();
        let b: u64 = (src.add(n - 8) as *const u64).read_unaligned();
        (dst as *mut u64).write_unaligned(a);
        (dst.add(n - 8) as *mut u64).write_unaligned(b);
    } else if n >= 4 {
        let a: u32 = (src as *const u32).read_unaligned();
        let b: u32 = (src.add(n - 4) as *const u32).read_unaligned();
        (dst as *mut u32).write_unaligned(a);
        (dst.add(n - 4) as *mut u32).write_unaligned(b);
    } else {
        let mut i: usize = 0;
        while i < n {
            *dst.add(i) = *src.add(i);
            i += 1;
        }
    }
}

/* PERF: appendBinaryStringInfo() with the common case (the data fits)
 * inline.  appendBinaryStringInfo() calls enlargeStringInfo(), which returns
 * at once when len + datalen + 1 <= maxlen, copies and terminates; this does
 * the same, and leaves every other case to appendBinaryStringInfo(). */
#[inline(always)]
pub(crate) unsafe fn copy_append_binary(str: StringInfo, data: *const c_char, datalen: c_int) {
    if datalen >= 0 && ((*str).maxlen - (*str).len - 1) >= datalen {
        let dst: *mut u8 = (*str).data.add((*str).len as usize) as *mut u8;
        copy_small_memcpy(dst, data as *const u8, datalen as usize);
        (*str).len += datalen;
        *(*str).data.add((*str).len as usize) = 0;
    } else {
        appendBinaryStringInfo(str, data as *const c_void, datalen);
    }
}
