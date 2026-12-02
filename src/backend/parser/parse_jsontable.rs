/*-------------------------------------------------------------------------
 *
 * parse_jsontable.rs
 *	  parsing of JSON_TABLE
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/parser/parse_jsontable.rs
 *
 * Ported from parse_jsontable.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::{MaybeUninit, offset_of, size_of, size_of_val};
use core::ptr::null_mut;

use pg_sys::libc::strcmp;
use pg_sys::*;

pg_check_decl!(transformJsonTable(_, _));

/* Context for transformJsonTableColumns() */
#[repr(C)]
struct JsonTableParseContext {
    pstate: *mut ParseState,
    jt: *mut JsonTable,
    tf: *mut TableFunc,
    pathNames: *mut List, /* list of all path and columns names */
    pathNameId: c_int,    /* path name id counter */
}

/* sizeof and offsetof in the C (64-bit) */
const _: () = assert!(size_of::<JsonTableParseContext>() == 40);
const _: () = assert!(offset_of!(JsonTableParseContext, pstate) == 0);
const _: () = assert!(offset_of!(JsonTableParseContext, jt) == 8);
const _: () = assert!(offset_of!(JsonTableParseContext, tf) == 16);
const _: () = assert!(offset_of!(JsonTableParseContext, pathNames) == 24);
const _: () = assert!(offset_of!(JsonTableParseContext, pathNameId) == 32);

/* (the C's prototypes of the static functions: not needed in Rust) */

/*
 * transformJsonTable -
 *			Transform a raw JsonTable into TableFunc
 *
 * Mainly, this transforms the JSON_TABLE() document-generating expression
 * (jt->context_item) and the column-generating expressions (jt->columns) to
 * populate TableFunc.docexpr and TableFunc.colvalexprs, respectively. Also,
 * the PASSING values (jt->passing) are transformed and added into
 * TableFunc.passingvalexprs.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn transformJsonTable(
    pstate: *mut ParseState,
    jt: *mut JsonTable,
) -> *mut ParseNamespaceItem {
    pg_func!(transformJsonTable);
    let tf: *mut TableFunc;
    let jfe: *mut JsonFuncExpr;
    let je: *mut JsonExpr;
    let rootPathSpec: *mut JsonTablePathSpec = (*jt).pathspec;
    let is_lateral: bool;
    /* JsonTableParseContext cxt = {pstate}; the rest is zeroed */
    let mut cxt: JsonTableParseContext = JsonTableParseContext {
        pstate,
        jt: null_mut(),
        tf: null_mut(),
        pathNames: null_mut(),
        pathNameId: 0,
    };

    Assert!(
        IsA((*rootPathSpec).string, T_A_Const)
            && (*castNode::<A_Const, Node>(T_A_Const, (*rootPathSpec).string))
                .val
                .node
                .type_
                == T_String
    );

    if !(*jt).on_error.is_null()
        && (*(*jt).on_error).btype != JSON_BEHAVIOR_ERROR
        && (*(*jt).on_error).btype != JSON_BEHAVIOR_EMPTY
        && (*(*jt).on_error).btype != JSON_BEHAVIOR_EMPTY_ARRAY
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_SYNTAX_ERROR),
            errmsg!("invalid %s behavior", c"ON ERROR".as_ptr()),
            errdetail!(
                "Only EMPTY [ ARRAY ] or ERROR is allowed in the top-level ON ERROR clause."
            ),
            parser_errposition(pstate, (*(*jt).on_error).location)
        );
    }

    cxt.pathNameId = 0;
    if (*rootPathSpec).name.is_null() {
        (*rootPathSpec).name = generateJsonTablePathName(&raw mut cxt);
    }
    cxt.pathNames = list_make1((*rootPathSpec).name);
    CheckDuplicateColumnOrPathNames(&raw mut cxt, (*jt).columns);

    /*
     * We make lateral_only names of this level visible, whether or not the
     * RangeTableFunc is explicitly marked LATERAL.  This is needed for SQL
     * spec compliance and seems useful on convenience grounds for all
     * functions in FROM.
     *
     * (LATERAL can't nest within a single pstate level, so we don't need
     * save/restore logic here.)
     */
    Assert!(!(*pstate).p_lateral_active);
    (*pstate).p_lateral_active = true;

    tf = makeNode::<TableFunc>(T_TableFunc);
    (*tf).functype = TFT_JSON_TABLE;

    /*
     * Transform JsonFuncExpr representing the top JSON_TABLE context_item and
     * pathspec into a dummy JSON_TABLE_OP JsonExpr.
     *
     * The raw PASSING arguments are transformed here and again for each
     * column that has a path (see transformJsonTableColumn()).  Since
     * transformExpr() modifies some raw nodes in place, such as replacing a
     * SubLink's subselect with its Query, each transformation must be given
     * its own copy, so that jt->passing stays untouched.
     */
    jfe = makeNode::<JsonFuncExpr>(T_JsonFuncExpr);
    (*jfe).op = JSON_TABLE_OP;
    (*jfe).context_item = (*jt).context_item;
    (*jfe).pathspec = (*rootPathSpec).string;
    (*jfe).passing = copyObject((*jt).passing);
    (*jfe).on_empty = null_mut();
    (*jfe).on_error = (*jt).on_error;
    (*jfe).location = (*jt).location;
    (*tf).docexpr = transformExpr(pstate, jfe as *mut Node, EXPR_KIND_FROM_FUNCTION);

    /*
     * Assign collations now, because assign_query_collations() doesn't look
     * into the range table.  This must happen before the PASSING arguments
     * are copied into tf->passingvalexprs below, so that the copies carry the
     * collations too.
     */
    assign_expr_collations(pstate, (*tf).docexpr);

    /*
     * Create a JsonTablePlan that will generate row pattern that becomes
     * source data for JSON path expressions in jt->columns.  This also adds
     * the columns' transformed JsonExpr nodes into tf->colvalexprs.
     */
    cxt.jt = jt;
    cxt.tf = tf;
    (*tf).plan = transformJsonTableColumns(&raw mut cxt, (*jt).columns, (*jt).passing, rootPathSpec)
        as *mut Node;

    /*
     * Copy the transformed PASSING arguments into the TableFunc node, because
     * they are evaluated separately from the JsonExpr that we just put in
     * TableFunc.docexpr.  JsonExpr.passing_values is still kept around for
     * get_json_table().
     */
    je = (*tf).docexpr as *mut JsonExpr;
    (*tf).passingvalexprs = copyObject((*je).passing_values);

    (*tf).ordinalitycol = -1; /* undefine ordinality column number */
    (*tf).location = (*jt).location;

    (*pstate).p_lateral_active = false;

    /*
     * Mark the RTE as LATERAL if the user said LATERAL explicitly, or if
     * there are any lateral cross-references in it.
     */
    is_lateral = (*jt).lateral || contain_vars_of_level(tf as *mut Node, 0);

    addRangeTableEntryForTableFunc(pstate, tf, (*jt).alias, is_lateral, true)
}

/*
 * Check if a column / path name is duplicated in the given shared list of
 * names.
 */
unsafe fn CheckDuplicateColumnOrPathNames(cxt: *mut JsonTableParseContext, columns: *mut List) {
    pg_func!(CheckDuplicateColumnOrPathNames);
    let mut lc1: *mut ListCell;

    foreach!(lc1, columns, {
        let jtc: *mut JsonTableColumn =
            castNode::<JsonTableColumn, c_void>(T_JsonTableColumn, *lfirst(lc1));

        if (*jtc).coltype == JTC_NESTED {
            if !(*(*jtc).pathspec).name.is_null() {
                if LookupPathOrColumnName(cxt, (*(*jtc).pathspec).name) {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_DUPLICATE_ALIAS),
                        errmsg!(
                            "duplicate JSON_TABLE column or path name: %s",
                            (*(*jtc).pathspec).name
                        ),
                        parser_errposition((*cxt).pstate, (*(*jtc).pathspec).name_location)
                    );
                }
                (*cxt).pathNames = lappend((*cxt).pathNames, (*(*jtc).pathspec).name as *mut _);
            }

            CheckDuplicateColumnOrPathNames(cxt, (*jtc).columns);
        } else {
            if LookupPathOrColumnName(cxt, (*jtc).name) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_DUPLICATE_ALIAS),
                    errmsg!("duplicate JSON_TABLE column or path name: %s", (*jtc).name),
                    parser_errposition((*cxt).pstate, (*jtc).location)
                );
            }
            (*cxt).pathNames = lappend((*cxt).pathNames, (*jtc).name as *mut _);
        }
    });
}

/*
 * Lookup a column/path name in the given name list, returning true if already
 * there.
 */
unsafe fn LookupPathOrColumnName(cxt: *mut JsonTableParseContext, name: *mut c_char) -> bool {
    let mut lc: *mut ListCell;

    foreach!(lc, (*cxt).pathNames, {
        if strcmp(name, *lfirst(lc) as *const c_char) == 0 {
            return true;
        }
    });

    false
}

/* Generate a new unique JSON_TABLE path name. */
unsafe fn generateJsonTablePathName(cxt: *mut JsonTableParseContext) -> *mut c_char {
    /* uninitialized in the C; snprintf fills it */
    let mut namebuf: [c_char; 32] = [0; 32];
    let mut name: *mut c_char = namebuf.as_mut_ptr();

    snprintf!(
        namebuf.as_mut_ptr(),
        size_of_val(&namebuf),
        "json_table_path_%d",
        {
            /* cxt->pathNameId++ */
            let id: c_int = (*cxt).pathNameId;
            (*cxt).pathNameId = id.wrapping_add(1);
            id
        }
    );

    name = pstrdup(name);
    (*cxt).pathNames = lappend((*cxt).pathNames, name as *mut _);

    name
}

/*
 * Create a JsonTablePlan that will supply the source row for 'columns'
 * using 'pathspec' and append the columns' transformed JsonExpr nodes and
 * their type/collation information to cxt->tf.
 */
unsafe fn transformJsonTableColumns(
    cxt: *mut JsonTableParseContext,
    columns: *mut List,
    passingArgs: *mut List,
    pathspec: *mut JsonTablePathSpec,
) -> *mut JsonTablePlan {
    pg_func!(transformJsonTableColumns);
    let pstate: *mut ParseState = (*cxt).pstate;
    let jt: *mut JsonTable = (*cxt).jt;
    let tf: *mut TableFunc = (*cxt).tf;
    let mut col: *mut ListCell;
    let mut ordinality_found: bool = false;
    let errorOnError: bool =
        !(*jt).on_error.is_null() && (*(*jt).on_error).btype == JSON_BEHAVIOR_ERROR;
    let contextItemTypid: Oid = exprType((*tf).docexpr);
    let mut colMin: c_int;
    let colMax: c_int;
    let childplan: *mut JsonTablePlan;

    /* Start of column range */
    colMin = list_length((*tf).colvalexprs);

    foreach!(col, columns, {
        let rawc: *mut JsonTableColumn =
            castNode::<JsonTableColumn, c_void>(T_JsonTableColumn, *lfirst(col));
        /* uninitialized in the C; typenameTypeIdAndMod() fills them */
        let mut typid: Oid = 0;
        let mut typmod: int32 = 0;
        let mut typcoll: Oid = InvalidOid;
        let colexpr: *mut Node;

        if (*rawc).coltype != JTC_NESTED {
            Assert!(!(*rawc).name.is_null());
            (*tf).colnames = lappend((*tf).colnames, makeString(pstrdup((*rawc).name)) as *mut _);
        }

        /*
         * Determine the type and typmod for the new column. FOR ORDINALITY
         * columns are INTEGER by standard; the others are user-specified.
         */
        match (*rawc).coltype {
            JTC_FOR_ORDINALITY => {
                if ordinality_found {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_SYNTAX_ERROR),
                        errmsg!("only one FOR ORDINALITY column is allowed"),
                        parser_errposition(pstate, (*rawc).location)
                    );
                }
                ordinality_found = true;
                colexpr = null_mut();
                typid = INT4OID as Oid;
                typmod = -1;
            }

            /*
             * JTC_REGULAR falls through to JTC_FORMATTED and JTC_EXISTS: one
             * arm, with the JTC_REGULAR code under a test of the label the
             * match took (made before that code changes rawc->coltype).
             */
            coltype @ (JTC_REGULAR | JTC_FORMATTED | JTC_EXISTS) => {
                if coltype == JTC_REGULAR {
                    typenameTypeIdAndMod(pstate, (*rawc).typeName, &raw mut typid, &raw mut typmod);

                    /*
                     * Use JTC_FORMATTED so as to use JSON_QUERY for this column
                     * if the specified type is one that's better handled using
                     * JSON_QUERY() or if non-default WRAPPER or QUOTES behavior
                     * is specified.
                     */
                    if isCompositeType(typid)
                        || (*rawc).quotes != JS_QUOTES_UNSPEC
                        || (*rawc).wrapper != JSW_UNSPEC
                    {
                        (*rawc).coltype = JTC_FORMATTED;
                    }

                    /* pg_fallthrough; */
                }
                {
                    let jfe: *mut JsonFuncExpr;
                    let param: *mut CaseTestExpr = makeNode::<CaseTestExpr>(T_CaseTestExpr);

                    (*param).collation = InvalidOid;
                    (*param).typeId = contextItemTypid;
                    (*param).typeMod = -1;

                    jfe = transformJsonTableColumn(rawc, param as *mut Node, passingArgs);

                    colexpr = transformExpr(pstate, jfe as *mut Node, EXPR_KIND_FROM_FUNCTION);
                    assign_expr_collations(pstate, colexpr);

                    typid = exprType(colexpr);
                    typmod = exprTypmod(colexpr);
                    typcoll = exprCollation(colexpr);
                }
            }

            JTC_NESTED => {
                continue;
            }

            _ => {
                elog!(
                    ERROR,
                    "unknown JSON_TABLE column type: %d",
                    (*rawc).coltype as c_int
                );
            }
        }

        (*tf).coltypes = lappend_oid((*tf).coltypes, typid);
        (*tf).coltypmods = lappend_int((*tf).coltypmods, typmod);
        (*tf).colcollations = lappend_oid((*tf).colcollations, typcoll);
        (*tf).colvalexprs = lappend((*tf).colvalexprs, colexpr as *mut _);
    });

    /* End of column range. */
    if list_length((*tf).colvalexprs) == colMin {
        /* No columns in this Scan beside the nested ones. */
        colMin = -1;
        colMax = colMin;
    } else {
        colMax = list_length((*tf).colvalexprs) - 1;
    }

    /* Recursively transform nested columns */
    childplan = transformJsonTableNestedColumns(cxt, passingArgs, columns);

    /* Create a "parent" scan responsible for all columns handled above. */
    makeJsonTablePathScan(pathspec, errorOnError, colMin, colMax, childplan)
}

/*
 * Check if the type is "composite" for the purpose of checking whether to use
 * JSON_VALUE() or JSON_QUERY() for a given JsonTableColumn.
 */
unsafe fn isCompositeType(typid: Oid) -> bool {
    let typtype: c_char = get_typtype(typid);

    typid == JSONOID as Oid
        || typid == JSONBOID as Oid
        || typid == RECORDOID as Oid
        || type_is_array(typid)
        || typtype == TYPTYPE_COMPOSITE as c_char
        /* domain over one of the above? */
        || (typtype == TYPTYPE_DOMAIN as c_char && isCompositeType(getBaseType(typid)))
}

/*
 * Transform JSON_TABLE column definition into a JsonFuncExpr
 * This turns:
 *   - regular column into JSON_VALUE()
 *   - FORMAT JSON column into JSON_QUERY()
 *   - EXISTS column into JSON_EXISTS()
 */
unsafe fn transformJsonTableColumn(
    jtc: *mut JsonTableColumn,
    contextItemExpr: *mut Node,
    passingArgs: *mut List,
) -> *mut JsonFuncExpr {
    let pathspec: *mut Node;
    let jfexpr: *mut JsonFuncExpr = makeNode::<JsonFuncExpr>(T_JsonFuncExpr);

    if (*jtc).coltype == JTC_REGULAR {
        (*jfexpr).op = JSON_VALUE_OP;
    } else if (*jtc).coltype == JTC_EXISTS {
        (*jfexpr).op = JSON_EXISTS_OP;
    } else {
        (*jfexpr).op = JSON_QUERY_OP;
    }

    /* Pass the column name so any runtime JsonExpr errors can print it. */
    Assert!(!(*jtc).name.is_null());
    (*jfexpr).column_name = pstrdup((*jtc).name);

    (*jfexpr).context_item = makeJsonValueExpr(
        contextItemExpr as *mut Expr,
        null_mut(),
        makeJsonFormat(JS_FORMAT_DEFAULT, JS_ENC_DEFAULT, -1),
    );
    if !(*jtc).pathspec.is_null() {
        pathspec = (*(*jtc).pathspec).string;
    } else {
        /* Construct default path as '$."column_name"' */
        let mut path = MaybeUninit::<StringInfoData>::uninit();

        initStringInfo(path.as_mut_ptr());

        appendStringInfoString(path.as_mut_ptr(), c"$.".as_ptr());
        escape_json(path.as_mut_ptr(), (*jtc).name);

        pathspec = makeStringConst((*path.as_ptr()).data, -1);
    }
    (*jfexpr).pathspec = pathspec;
    /* Each column gets its own copy; see transformJsonTable(). */
    (*jfexpr).passing = copyObject(passingArgs);
    (*jfexpr).output = makeNode::<JsonOutput>(T_JsonOutput);
    (*(*jfexpr).output).typeName = (*jtc).typeName;
    (*(*jfexpr).output).returning = makeNode::<JsonReturning>(T_JsonReturning);
    (*(*(*jfexpr).output).returning).format = (*jtc).format;
    (*jfexpr).on_empty = (*jtc).on_empty;
    (*jfexpr).on_error = (*jtc).on_error;
    (*jfexpr).quotes = (*jtc).quotes;
    (*jfexpr).wrapper = (*jtc).wrapper;
    (*jfexpr).location = (*jtc).location;

    jfexpr
}

/*
 * Recursively transform nested columns and create child plan(s) that will be
 * used to evaluate their row patterns.
 */
unsafe fn transformJsonTableNestedColumns(
    cxt: *mut JsonTableParseContext,
    passingArgs: *mut List,
    columns: *mut List,
) -> *mut JsonTablePlan {
    let mut plan: *mut JsonTablePlan = null_mut();
    let mut lc: *mut ListCell;

    /*
     * If there are multiple NESTED COLUMNS clauses in 'columns', their
     * respective plans will be combined using a "sibling join" plan, which
     * effectively does a UNION of the sets of rows coming from each nested
     * plan.
     */
    foreach!(lc, columns, {
        let jtc: *mut JsonTableColumn =
            castNode::<JsonTableColumn, c_void>(T_JsonTableColumn, *lfirst(lc));
        let nested: *mut JsonTablePlan;

        if (*jtc).coltype != JTC_NESTED {
            continue;
        }

        if (*(*jtc).pathspec).name.is_null() {
            (*(*jtc).pathspec).name = generateJsonTablePathName(cxt);
        }

        nested = transformJsonTableColumns(cxt, (*jtc).columns, passingArgs, (*jtc).pathspec);

        if !plan.is_null() {
            plan = makeJsonTableSiblingJoin(plan, nested);
        } else {
            plan = nested;
        }
    });

    plan
}

/*
 * Create a JsonTablePlan for given path and ON ERROR behavior.
 *
 * colMin and colMin give the range of columns computed by this scan in the
 * global flat list of column expressions that will be passed to the
 * JSON_TABLE's TableFunc.  Both are -1 when all of columns are nested and
 * thus computed by 'childplan'.
 */
unsafe fn makeJsonTablePathScan(
    pathspec: *mut JsonTablePathSpec,
    errorOnError: bool,
    colMin: c_int,
    colMax: c_int,
    childplan: *mut JsonTablePlan,
) -> *mut JsonTablePlan {
    let scan: *mut JsonTablePathScan = makeNode::<JsonTablePathScan>(T_JsonTablePathScan);
    let pathstring: *mut c_char;
    let value: *mut Const;

    Assert!(IsA((*pathspec).string, T_A_Const));
    pathstring = (*castNode::<A_Const, Node>(T_A_Const, (*pathspec).string))
        .val
        .sval
        .sval;
    value = makeConst(
        JSONPATHOID as Oid,
        -1,
        InvalidOid,
        -1,
        DirectFunctionCall1(jsonpath_in, CStringGetDatum(pathstring)),
        false,
        false,
    );

    (*scan).plan.type_ = T_JsonTablePathScan;
    (*scan).path = makeJsonTablePath(value, (*pathspec).name);
    (*scan).errorOnError = errorOnError;

    (*scan).child = childplan;

    (*scan).colMin = colMin;
    (*scan).colMax = colMax;

    scan as *mut JsonTablePlan
}

/*
 * Create a JsonTablePlan that will perform a join of the rows coming from
 * 'lplan' and 'rplan'.
 *
 * The default way of "joining" the rows is to perform a UNION between the
 * sets of rows from 'lplan' and 'rplan'.
 */
unsafe fn makeJsonTableSiblingJoin(
    lplan: *mut JsonTablePlan,
    rplan: *mut JsonTablePlan,
) -> *mut JsonTablePlan {
    let join: *mut JsonTableSiblingJoin = makeNode::<JsonTableSiblingJoin>(T_JsonTableSiblingJoin);

    (*join).plan.type_ = T_JsonTableSiblingJoin;
    (*join).lplan = lplan;
    (*join).rplan = rplan;

    join as *mut JsonTablePlan
}
