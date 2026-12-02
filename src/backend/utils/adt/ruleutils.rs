/*-------------------------------------------------------------------------
 *
 * ruleutils.rs
 *	  Functions to convert stored expressions/querytrees back to
 *	  source text
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/utils/adt/ruleutils.rs
 *
 * Ported from ruleutils.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{CStr, c_char, c_int, c_uchar, c_void};
use core::mem::{MaybeUninit, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{isdigit, memcpy, memset, strchr, strcmp, strcspn, strlen, strrchr, strstr};
use pg_sys::*;

pg_check_decl!(pg_get_ruledef(_));
pg_check_decl!(pg_get_ruledef_ext(_));
pg_check_decl!(pg_get_viewdef(_));
pg_check_decl!(pg_get_viewdef_ext(_));
pg_check_decl!(pg_get_viewdef_wrap(_));
pg_check_decl!(pg_get_viewdef_name(_));
pg_check_decl!(pg_get_viewdef_name_ext(_));
pg_check_decl!(pg_get_triggerdef(_));
pg_check_decl!(pg_get_triggerdef_ext(_));
pg_check_decl!(pg_get_indexdef(_));
pg_check_decl!(pg_get_indexdef_ext(_));
pg_check_decl!(pg_get_indexdef_string(_));
pg_check_decl!(pg_get_indexdef_columns(_, _));
pg_check_decl!(pg_get_indexdef_columns_extended(_, _));
pg_check_decl!(pg_get_querydef(_, _));
pg_check_decl!(pg_get_statisticsobjdef(_));
pg_check_decl!(pg_get_statisticsobjdef_string(_));
pg_check_decl!(pg_get_statisticsobjdef_columns(_));
pg_check_decl!(pg_get_statisticsobjdef_expressions(_));
pg_check_decl!(pg_get_partkeydef(_));
pg_check_decl!(pg_get_partkeydef_columns(_, _));
pg_check_decl!(pg_get_partition_constraintdef(_));
pg_check_decl!(pg_get_partconstrdef_string(_, _));
pg_check_decl!(pg_get_constraintdef(_));
pg_check_decl!(pg_get_constraintdef_ext(_));
pg_check_decl!(pg_get_constraintdef_command(_));
pg_check_decl!(pg_get_expr(_));
pg_check_decl!(pg_get_expr_ext(_));
pg_check_decl!(pg_get_userbyid(_));
pg_check_decl!(pg_get_serial_sequence(_));
pg_check_decl!(pg_get_functiondef(_));
pg_check_decl!(pg_get_function_arguments(_));
pg_check_decl!(pg_get_function_identity_arguments(_));
pg_check_decl!(pg_get_function_result(_));
pg_check_decl!(pg_get_function_arg_default(_));
pg_check_decl!(pg_get_function_sqlbody(_));
pg_check_decl!(deparse_expression(_, _, _, _));
pg_check_decl!(deparse_context_for(_, _));
pg_check_decl!(deparse_context_for_plan_tree(_, _));
pg_check_decl!(set_deparse_context_plan(_, _, _));
pg_check_decl!(select_rtable_names_for_explain(_, _));
pg_check_decl!(get_window_frame_options_for_explain(_, _, _, _, _));
pg_check_decl!(generate_opclass_name(_));
pg_check_decl!(quote_identifier(_));
pg_check_decl!(quote_qualified_identifier(_, _));
pg_check_decl!(generate_operator_clause(_, _, _, _, _, _));
pg_check_decl!(generate_collation_name(_));
pg_check_decl!(get_range_partbound_string(_));

/* ----------
 * Pretty formatting constants
 * ----------
 */

/* Indent counts */
const PRETTYINDENT_STD: c_int = 8;
const PRETTYINDENT_JOIN: c_int = 4;
const PRETTYINDENT_VAR: c_int = 4;

const PRETTYINDENT_LIMIT: c_int = 40; /* wrap limit */

/* Pretty flags */
const PRETTYFLAG_PAREN: c_int = 0x0001;
const PRETTYFLAG_INDENT: c_int = 0x0002;
const PRETTYFLAG_SCHEMA: c_int = 0x0004;

/* Standard conversion of a "bool pretty" option to detailed flags */
fn GET_PRETTY_FLAGS(pretty: bool) -> c_int {
    if pretty {
        PRETTYFLAG_PAREN | PRETTYFLAG_INDENT | PRETTYFLAG_SCHEMA
    } else {
        PRETTYFLAG_INDENT
    }
}

/* Default line length for pretty-print wrapping: 0 means wrap always */
const WRAP_COLUMN_DEFAULT: c_int = 0;

/* macros to test if pretty action needed */
/*
 * Each returns the masked int, as the C macro does; the caller writes the
 * `!= 0` that C leaves implicit.
 */
unsafe fn PRETTY_PAREN(context: *const deparse_context) -> c_int {
    (*context).prettyFlags & PRETTYFLAG_PAREN
}
unsafe fn PRETTY_INDENT(context: *const deparse_context) -> c_int {
    (*context).prettyFlags & PRETTYFLAG_INDENT
}
#[allow(dead_code)] /* the C defines PRETTY_SCHEMA and never uses it */
unsafe fn PRETTY_SCHEMA(context: *const deparse_context) -> c_int {
    (*context).prettyFlags & PRETTYFLAG_SCHEMA
}

/* ----------
 * Local data types
 * ----------
 */

/*
 * The three structs below are #[repr(C)] with the C's field order, so that
 * a pointer to one can be handed to the C of a part not yet ported (the
 * side-by-side tests do that).
 */

/* Context info needed for invoking a recursive querytree display routine */
#[repr(C)]
struct deparse_context {
    buf: StringInfo,         /* output buffer to append to */
    namespaces: *mut List,   /* List of deparse_namespace nodes */
    resultDesc: TupleDesc,   /* if top level of a view, the view's tupdesc */
    targetList: *mut List,   /* Current query level's SELECT targetlist */
    windowClause: *mut List, /* Current query level's WINDOW clause */
    prettyFlags: c_int,      /* enabling of pretty-print functions */
    wrapColumn: c_int,       /* max line length, or -1 for no limit */
    indentLevel: c_int,      /* current indent level for pretty-print */
    varprefix: bool,         /* true to print prefixes on Vars */
    colNamesVisible: bool,   /* do we care about output column names? */
    inGroupBy: bool,         /* deparsing GROUP BY clause? */
    varInOrderBy: bool,      /* deparsing simple Var in ORDER BY? */
    appendparents: *mut Bitmapset, /* if not null, map child Vars of these relids
                              * back to the parent rel */
}

/*
 * Each level of query context around a subtree needs a level of Var namespace.
 * A Var having varlevelsup=N refers to the N'th item (counting from 0) in
 * the current context's namespaces list.
 *
 * rtable is the list of actual RTEs from the Query or PlannedStmt.
 * rtable_names holds the alias name to be used for each RTE (either a C
 * string, or NULL for nameless RTEs such as unnamed joins).
 * rtable_columns holds the column alias names to be used for each RTE.
 *
 * subplans is a list of Plan trees for SubPlans and CTEs (it's only used
 * in the PlannedStmt case).
 * ctes is a list of CommonTableExpr nodes (only used in the Query case).
 * appendrels, if not null (it's only used in the PlannedStmt case), is an
 * array of AppendRelInfo nodes, indexed by child relid.  We use that to map
 * child-table Vars to their inheritance parents.
 *
 * In some cases we need to make names of merged JOIN USING columns unique
 * across the whole query, not only per-RTE.  If so, unique_using is true
 * and using_names is a list of C strings representing names already assigned
 * to USING columns.
 *
 * When deparsing plan trees, there is always just a single item in the
 * deparse_namespace list (since a plan tree never contains Vars with
 * varlevelsup > 0).  We store the Plan node that is the immediate
 * parent of the expression to be deparsed, as well as a list of that
 * Plan's ancestors.  In addition, we store its outer and inner subplan nodes,
 * as well as their targetlists, and the index tlist if the current plan node
 * might contain INDEX_VAR Vars.  (These fields could be derived on-the-fly
 * from the current Plan node, but it seems notationally clearer to set them
 * up as separate fields.)
 */
#[repr(C)]
struct deparse_namespace {
    rtable: *mut List,                   /* List of RangeTblEntry nodes */
    rtable_names: *mut List,             /* Parallel list of names for RTEs */
    rtable_columns: *mut List,           /* Parallel list of deparse_columns structs */
    subplans: *mut List,                 /* List of Plan trees for SubPlans */
    ctes: *mut List,                     /* List of CommonTableExpr nodes */
    appendrels: *mut *mut AppendRelInfo, /* Array of AppendRelInfo nodes, or NULL */
    ret_old_alias: *mut c_char,          /* alias for OLD in RETURNING list */
    ret_new_alias: *mut c_char,          /* alias for NEW in RETURNING list */
    /* Workspace for column alias assignment: */
    unique_using: bool,     /* Are we making USING names globally unique */
    using_names: *mut List, /* List of assigned names for USING columns */
    /* Remaining fields are used only when deparsing a Plan tree: */
    plan: *mut Plan,        /* immediate parent of current expression */
    ancestors: *mut List,   /* ancestors of plan */
    outer_plan: *mut Plan,  /* outer subnode, or NULL if none */
    inner_plan: *mut Plan,  /* inner subnode, or NULL if none */
    outer_tlist: *mut List, /* referent for OUTER_VAR Vars */
    inner_tlist: *mut List, /* referent for INNER_VAR Vars */
    index_tlist: *mut List, /* referent for INDEX_VAR Vars */
    /* Special namespace representing a function signature: */
    funcname: *mut c_char,
    numargs: c_int,             /* number of input arguments */
    argnames: *mut *mut c_char, /* names of input args (NULL if unnamed) */
}

/*
 * Per-relation data about column alias names.
 *
 * Selecting aliases is unreasonably complicated because of the need to dump
 * rules/views whose underlying tables may have had columns added, deleted, or
 * renamed since the query was parsed.  We must nonetheless print the rule/view
 * in a form that can be reloaded and will produce the same results as before.
 *
 * For each RTE used in the query, we must assign column aliases that are
 * unique within that RTE.  SQL does not require this of the original query,
 * but due to factors such as *-expansion we need to be able to uniquely
 * reference every column in a decompiled query.  As long as we qualify all
 * column references, per-RTE uniqueness is sufficient for that.
 *
 * However, we can't ensure per-column name uniqueness for unnamed join RTEs,
 * since they just inherit column names from their input RTEs, and we can't
 * rename the columns at the join level.  Most of the time this isn't an issue
 * because we don't need to reference the join's output columns as such; we
 * can reference the input columns instead.  That approach can fail for merged
 * JOIN USING columns, however, so when we have one of those in an unnamed
 * join, we have to make that column's alias globally unique across the whole
 * query to ensure it can be referenced unambiguously.
 *
 * Another problem is that a JOIN USING clause requires the columns to be
 * merged to have the same aliases in both input RTEs, and that no other
 * columns in those RTEs or their children conflict with the USING names.
 * To handle that, we do USING-column alias assignment in a recursive
 * traversal of the query's jointree.  When descending through a JOIN with
 * USING, we preassign the USING column names to the child columns, overriding
 * other rules for column alias assignment.  We also mark each RTE with a list
 * of all USING column names selected for joins containing that RTE, so that
 * when we assign other columns' aliases later, we can avoid conflicts.
 *
 * Another problem is that if a JOIN's input tables have had columns added or
 * deleted since the query was parsed, we must generate a column alias list
 * for the join that matches the current set of input columns --- otherwise, a
 * change in the number of columns in the left input would throw off matching
 * of aliases to columns of the right input.  Thus, positions in the printable
 * column alias list are not necessarily one-for-one with varattnos of the
 * JOIN, so we need a separate new_colnames[] array for printing purposes.
 *
 * Finally, when dealing with wide tables we risk O(N^2) costs in assigning
 * non-duplicate column names.  We ameliorate that by using a hash table that
 * holds all the strings appearing in colnames, new_colnames, and parentUsing.
 */
#[repr(C)]
struct deparse_columns {
    /*
     * colnames is an array containing column aliases to use for columns that
     * existed when the query was parsed.  Dropped columns have NULL entries.
     * This array can be directly indexed by varattno to get a Var's name.
     *
     * Non-NULL entries are guaranteed unique within the RTE, *except* when
     * this is for an unnamed JOIN RTE.  In that case we merely copy up names
     * from the two input RTEs.
     *
     * During the recursive descent in set_using_names(), forcible assignment
     * of a child RTE's column name is represented by pre-setting that element
     * of the child's colnames array.  So at that stage, NULL entries in this
     * array just mean that no name has been preassigned, not necessarily that
     * the column is dropped.
     */
    num_cols: c_int,            /* length of colnames[] array */
    colnames: *mut *mut c_char, /* array of C strings and NULLs */

    /*
     * new_colnames is an array containing column aliases to use for columns
     * that would exist if the query was re-parsed against the current
     * definitions of its base tables.  This is what to print as the column
     * alias list for the RTE.  This array does not include dropped columns,
     * but it will include columns added since original parsing.  Indexes in
     * it therefore have little to do with current varattno values.  As above,
     * entries are unique unless this is for an unnamed JOIN RTE.  (In such an
     * RTE, we never actually print this array, but we must compute it anyway
     * for possible use in computing column names of upper joins.) The
     * parallel array is_new_col marks which of these columns are new since
     * original parsing.  Entries with is_new_col false must match the
     * non-NULL colnames entries one-for-one.
     */
    num_new_cols: c_int,            /* length of new_colnames[] array */
    new_colnames: *mut *mut c_char, /* array of C strings */
    is_new_col: *mut bool,          /* array of bool flags */

    /* This flag tells whether we should actually print a column alias list */
    printaliases: bool,

    /* This list has all names used as USING names in joins above this RTE */
    parentUsing: *mut List, /* names assigned to parent merged columns */

    /*
     * If this struct is for a JOIN RTE, we fill these fields during the
     * set_using_names() pass to describe its relationship to its child RTEs.
     *
     * leftattnos and rightattnos are arrays with one entry per existing
     * output column of the join (hence, indexable by join varattno).  For a
     * simple reference to a column of the left child, leftattnos[i] is the
     * child RTE's attno and rightattnos[i] is zero; and conversely for a
     * column of the right child.  But for merged columns produced by JOIN
     * USING/NATURAL JOIN, both leftattnos[i] and rightattnos[i] are nonzero.
     * Note that a simple reference might be to a child RTE column that's been
     * dropped; but that's OK since the column could not be used in the query.
     *
     * If it's a JOIN USING, usingNames holds the alias names selected for the
     * merged columns (these might be different from the original USING list,
     * if we had to modify names to achieve uniqueness).
     */
    leftrti: c_int,          /* rangetable index of left child */
    rightrti: c_int,         /* rangetable index of right child */
    leftattnos: *mut c_int,  /* left-child varattnos of join cols, or 0 */
    rightattnos: *mut c_int, /* right-child varattnos of join cols, or 0 */
    usingNames: *mut List,   /* names assigned to merged columns */

    /*
     * Hash table holding copies of all the strings appearing in this struct's
     * colnames, new_colnames, and parentUsing.  We use a hash table only for
     * sufficiently wide relations, and only during the colname-assignment
     * functions set_relation_column_names and set_join_column_names;
     * otherwise, names_hash is NULL.
     */
    names_hash: *mut HTAB, /* entries are just strings */
}

/* This macro is analogous to rt_fetch(), but for deparse_columns structs */
unsafe fn deparse_columns_fetch(
    rangetable_index: c_int,
    dpns: *mut deparse_namespace,
) -> *mut deparse_columns {
    list_nth((*dpns).rtable_columns, rangetable_index - 1) as *mut deparse_columns
}

/*
 * Entry in set_rtable_names' hash table
 */
#[repr(C)]
struct NameHashEntry {
    name: [c_char; NAMEDATALEN as usize], /* Hash key --- must be first */
    counter: c_int,                       /* Largest addition used so far for name */
}

/* Callback signature for resolve_special_varno() */
/*
 * The callbacks are this file's own functions, never NULL, so the type is a
 * plain Rust function pointer.
 */
type rsv_callback =
    unsafe fn(node: *mut Node, context: *mut deparse_context, callback_arg: *mut c_void);

/* ----------
 * Global data
 * ----------
 */
static mut plan_getrulebyoid: SPIPlanPtr = null_mut();
static query_getrulebyoid: &CStr = c"SELECT * FROM pg_catalog.pg_rewrite WHERE oid = $1";
static mut plan_getviewrule: SPIPlanPtr = null_mut();
static query_getviewrule: &CStr =
    c"SELECT * FROM pg_catalog.pg_rewrite WHERE ev_class = $1 AND rulename = $2";

/* GUC parameters */
#[unsafe(no_mangle)]
pub static mut quote_all_identifiers: bool = false;

/* quote_all_identifiers has the type utils/builtins.h declares for it */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut bool; 2] = [
            &raw mut pg_sys::quote_all_identifiers,
            &raw mut quote_all_identifiers,
        ];
    }
};

/* ----------
 * Local functions
 *
 * Most of these functions used to use fixed-size buffers to build their
 * results.  Now, they take an (already initialized) StringInfo object
 * as a parameter, and append their text output to its contents.
 * ----------
 */
/*
 * (The C's forward declarations of its static functions stand here; Rust
 * needs none.)
 */

unsafe fn only_marker(rte: *mut RangeTblEntry) -> *const c_char {
    if (*rte).inh {
        c"".as_ptr()
    } else {
        c"ONLY ".as_ptr()
    }
}

/* ----------
 * pg_get_ruledef		- Do it all and return a text
 *				  that could be used as a statement
 *				  to recreate the rule
 * ----------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_get_ruledef(fcinfo: FunctionCallInfo) -> Datum {
    let ruleoid: Oid = PG_GETARG_OID(fcinfo, 0);
    let prettyFlags: c_int;
    let res: *mut c_char;

    prettyFlags = PRETTYFLAG_INDENT;

    res = pg_get_ruledef_worker(ruleoid, prettyFlags);

    if res.is_null() {
        PG_RETURN_NULL!(fcinfo);
    }

    return PointerGetDatum(string_to_text(res));
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_get_ruledef_ext(fcinfo: FunctionCallInfo) -> Datum {
    let ruleoid: Oid = PG_GETARG_OID(fcinfo, 0);
    let pretty: bool = PG_GETARG_BOOL(fcinfo, 1);
    let prettyFlags: c_int;
    let res: *mut c_char;

    prettyFlags = GET_PRETTY_FLAGS(pretty);

    res = pg_get_ruledef_worker(ruleoid, prettyFlags);

    if res.is_null() {
        PG_RETURN_NULL!(fcinfo);
    }

    return PointerGetDatum(string_to_text(res));
}

unsafe fn pg_get_ruledef_worker(ruleoid: Oid, prettyFlags: c_int) -> *mut c_char {
    pg_func!(pg_get_ruledef_worker);
    let mut args: [Datum; 1] = [0; 1];
    let mut nulls: [c_char; 1] = [0; 1];
    let spirc: c_int;
    let ruletup: HeapTuple;
    let rulettc: TupleDesc;
    let mut buf = MaybeUninit::<StringInfoData>::uninit();

    /*
     * Do this first so that string is alloc'd in outer context not SPI's.
     */
    initStringInfo(buf.as_mut_ptr());

    /*
     * Connect to SPI manager
     */
    SPI_connect();

    /*
     * On the first call prepare the plan to lookup pg_rewrite. We read
     * pg_rewrite over the SPI manager instead of using the syscache to be
     * checked for read access on pg_rewrite.
     */
    if plan_getrulebyoid.is_null() {
        let mut argtypes: [Oid; 1] = [0; 1];
        let plan: SPIPlanPtr;

        argtypes[0] = OIDOID as Oid;
        plan = SPI_prepare(query_getrulebyoid.as_ptr(), 1, argtypes.as_mut_ptr());
        if plan.is_null() {
            elog!(
                ERROR,
                "SPI_prepare failed for \"%s\"",
                query_getrulebyoid.as_ptr()
            );
        }
        SPI_keepplan(plan);
        plan_getrulebyoid = plan;
    }

    /*
     * Get the pg_rewrite tuple for this rule
     */
    args[0] = ObjectIdGetDatum(ruleoid);
    nulls[0] = b' ' as c_char;
    spirc = SPI_execute_plan(plan_getrulebyoid, args.as_ptr(), nulls.as_ptr(), true, 0);
    if spirc != SPI_OK_SELECT {
        elog!(ERROR, "failed to get pg_rewrite tuple for rule %u", ruleoid);
    }
    if SPI_processed != 1 {
        /*
         * There is no tuple data available here, just keep the output buffer
         * empty.
         */
    } else {
        /*
         * Get the rule's definition and put it into executor's memory
         */
        ruletup = *(*SPI_tuptable).vals.offset(0);
        rulettc = (*SPI_tuptable).tupdesc;
        make_ruledef(buf.as_mut_ptr(), ruletup, rulettc, prettyFlags);
    }

    /*
     * Disconnect from SPI manager
     */
    if SPI_finish() != SPI_OK_FINISH {
        elog!(ERROR, "SPI_finish failed");
    }

    if (*buf.as_ptr()).len == 0 {
        return null_mut();
    }

    return (*buf.as_ptr()).data;
}

/* ----------
 * pg_get_viewdef		- Mainly the same thing, but we
 *				  only return the SELECT part of a view
 * ----------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_get_viewdef(fcinfo: FunctionCallInfo) -> Datum {
    /* By OID */
    let viewoid: Oid = PG_GETARG_OID(fcinfo, 0);
    let prettyFlags: c_int;
    let res: *mut c_char;

    prettyFlags = PRETTYFLAG_INDENT;

    res = pg_get_viewdef_worker(viewoid, prettyFlags, WRAP_COLUMN_DEFAULT);

    if res.is_null() {
        PG_RETURN_NULL!(fcinfo);
    }

    return PointerGetDatum(string_to_text(res));
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_get_viewdef_ext(fcinfo: FunctionCallInfo) -> Datum {
    /* By OID */
    let viewoid: Oid = PG_GETARG_OID(fcinfo, 0);
    let pretty: bool = PG_GETARG_BOOL(fcinfo, 1);
    let prettyFlags: c_int;
    let res: *mut c_char;

    prettyFlags = GET_PRETTY_FLAGS(pretty);

    res = pg_get_viewdef_worker(viewoid, prettyFlags, WRAP_COLUMN_DEFAULT);

    if res.is_null() {
        PG_RETURN_NULL!(fcinfo);
    }

    return PointerGetDatum(string_to_text(res));
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_get_viewdef_wrap(fcinfo: FunctionCallInfo) -> Datum {
    /* By OID */
    let viewoid: Oid = PG_GETARG_OID(fcinfo, 0);
    let wrap: c_int = PG_GETARG_INT32(fcinfo, 1);
    let prettyFlags: c_int;
    let res: *mut c_char;

    /* calling this implies we want pretty printing */
    prettyFlags = GET_PRETTY_FLAGS(true);

    res = pg_get_viewdef_worker(viewoid, prettyFlags, wrap);

    if res.is_null() {
        PG_RETURN_NULL!(fcinfo);
    }

    return PointerGetDatum(string_to_text(res));
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_get_viewdef_name(fcinfo: FunctionCallInfo) -> Datum {
    /* By qualified name */
    let viewname: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let prettyFlags: c_int;
    let viewrel: *mut RangeVar;
    let viewoid: Oid;
    let res: *mut c_char;

    prettyFlags = PRETTYFLAG_INDENT;

    /* Look up view name.  Can't lock it - we might not have privileges. */
    viewrel = makeRangeVarFromNameList(textToQualifiedNameList(viewname));
    viewoid = RangeVarGetRelid(viewrel, NoLock, false);

    res = pg_get_viewdef_worker(viewoid, prettyFlags, WRAP_COLUMN_DEFAULT);

    if res.is_null() {
        PG_RETURN_NULL!(fcinfo);
    }

    return PointerGetDatum(string_to_text(res));
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_get_viewdef_name_ext(fcinfo: FunctionCallInfo) -> Datum {
    /* By qualified name */
    let viewname: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let pretty: bool = PG_GETARG_BOOL(fcinfo, 1);
    let prettyFlags: c_int;
    let viewrel: *mut RangeVar;
    let viewoid: Oid;
    let res: *mut c_char;

    prettyFlags = GET_PRETTY_FLAGS(pretty);

    /* Look up view name.  Can't lock it - we might not have privileges. */
    viewrel = makeRangeVarFromNameList(textToQualifiedNameList(viewname));
    viewoid = RangeVarGetRelid(viewrel, NoLock, false);

    res = pg_get_viewdef_worker(viewoid, prettyFlags, WRAP_COLUMN_DEFAULT);

    if res.is_null() {
        PG_RETURN_NULL!(fcinfo);
    }

    return PointerGetDatum(string_to_text(res));
}

/*
 * Common code for by-OID and by-name variants of pg_get_viewdef
 */
unsafe fn pg_get_viewdef_worker(
    viewoid: Oid,
    prettyFlags: c_int,
    wrapColumn: c_int,
) -> *mut c_char {
    pg_func!(pg_get_viewdef_worker);
    let mut args: [Datum; 2] = [0; 2];
    let mut nulls: [c_char; 2] = [0; 2];
    let spirc: c_int;
    let ruletup: HeapTuple;
    let rulettc: TupleDesc;
    let mut buf = MaybeUninit::<StringInfoData>::uninit();

    /*
     * Do this first so that string is alloc'd in outer context not SPI's.
     */
    initStringInfo(buf.as_mut_ptr());

    /*
     * Connect to SPI manager
     */
    SPI_connect();

    /*
     * On the first call prepare the plan to lookup pg_rewrite. We read
     * pg_rewrite over the SPI manager instead of using the syscache to be
     * checked for read access on pg_rewrite.
     */
    if plan_getviewrule.is_null() {
        let mut argtypes: [Oid; 2] = [0; 2];
        let plan: SPIPlanPtr;

        argtypes[0] = OIDOID as Oid;
        argtypes[1] = NAMEOID as Oid;
        plan = SPI_prepare(query_getviewrule.as_ptr(), 2, argtypes.as_mut_ptr());
        if plan.is_null() {
            elog!(
                ERROR,
                "SPI_prepare failed for \"%s\"",
                query_getviewrule.as_ptr()
            );
        }
        SPI_keepplan(plan);
        plan_getviewrule = plan;
    }

    /*
     * Get the pg_rewrite tuple for the view's SELECT rule
     */
    args[0] = ObjectIdGetDatum(viewoid);
    args[1] = DirectFunctionCall1(namein, CStringGetDatum(ViewSelectRuleName.as_ptr()));
    nulls[0] = b' ' as c_char;
    nulls[1] = b' ' as c_char;
    spirc = SPI_execute_plan(plan_getviewrule, args.as_ptr(), nulls.as_ptr(), true, 0);
    if spirc != SPI_OK_SELECT {
        elog!(ERROR, "failed to get pg_rewrite tuple for view %u", viewoid);
    }
    if SPI_processed != 1 {
        /*
         * There is no tuple data available here, just keep the output buffer
         * empty.
         */
    } else {
        /*
         * Get the rule's definition and put it into executor's memory
         */
        ruletup = *(*SPI_tuptable).vals.offset(0);
        rulettc = (*SPI_tuptable).tupdesc;
        make_viewdef(buf.as_mut_ptr(), ruletup, rulettc, prettyFlags, wrapColumn);
    }

    /*
     * Disconnect from SPI manager
     */
    if SPI_finish() != SPI_OK_FINISH {
        elog!(ERROR, "SPI_finish failed");
    }

    if (*buf.as_ptr()).len == 0 {
        return null_mut();
    }

    return (*buf.as_ptr()).data;
}

/* ----------
 * pg_get_triggerdef		- Get the definition of a trigger
 * ----------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_get_triggerdef(fcinfo: FunctionCallInfo) -> Datum {
    let trigid: Oid = PG_GETARG_OID(fcinfo, 0);
    let res: *mut c_char;

    res = pg_get_triggerdef_worker(trigid, false);

    if res.is_null() {
        PG_RETURN_NULL!(fcinfo);
    }

    return PointerGetDatum(string_to_text(res));
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_get_triggerdef_ext(fcinfo: FunctionCallInfo) -> Datum {
    let trigid: Oid = PG_GETARG_OID(fcinfo, 0);
    let pretty: bool = PG_GETARG_BOOL(fcinfo, 1);
    let res: *mut c_char;

    res = pg_get_triggerdef_worker(trigid, pretty);

    if res.is_null() {
        PG_RETURN_NULL!(fcinfo);
    }

    return PointerGetDatum(string_to_text(res));
}

unsafe fn pg_get_triggerdef_worker(trigid: Oid, pretty: bool) -> *mut c_char {
    pg_func!(pg_get_triggerdef_worker);
    let ht_trig: HeapTuple;
    let trigrec: Form_pg_trigger;
    let mut buf = MaybeUninit::<StringInfoData>::uninit();
    let tgrel: Relation;
    let mut skey = MaybeUninit::<[ScanKeyData; 1]>::uninit();
    let tgscan: SysScanDesc;
    let mut findx: c_int = 0;
    let tgname: *mut c_char;
    let tgoldtable: *mut c_char;
    let tgnewtable: *mut c_char;
    let mut value: Datum;
    let mut isnull: bool = false;

    /*
     * Fetch the pg_trigger tuple by the Oid of the trigger
     */
    tgrel = table_open(TriggerRelationId as Oid, AccessShareLock);

    ScanKeyInit(
        skey.as_mut_ptr().cast::<ScanKeyData>(),
        Anum_pg_trigger_oid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(trigid),
    );

    tgscan = systable_beginscan(
        tgrel,
        TriggerOidIndexId as Oid,
        true,
        null_mut(),
        1,
        skey.as_mut_ptr().cast::<ScanKeyData>(),
    );

    ht_trig = systable_getnext(tgscan);

    if !HeapTupleIsValid(ht_trig) {
        systable_endscan(tgscan);
        table_close(tgrel, AccessShareLock);
        return null_mut();
    }

    trigrec = GETSTRUCT(ht_trig) as Form_pg_trigger;

    /*
     * Start the trigger definition. Note that the trigger's name should never
     * be schema-qualified, but the trigger rel's name may be.
     */
    initStringInfo(buf.as_mut_ptr());

    tgname = NameStr(&raw const (*trigrec).tgname);
    appendStringInfo!(
        buf.as_mut_ptr(),
        "CREATE %sTRIGGER %s ",
        if OidIsValid((*trigrec).tgconstraint) {
            c"CONSTRAINT ".as_ptr()
        } else {
            c"".as_ptr()
        },
        quote_identifier(tgname)
    );

    if TRIGGER_FOR_BEFORE((*trigrec).tgtype as c_int) {
        appendStringInfoString(buf.as_mut_ptr(), c"BEFORE".as_ptr());
    } else if TRIGGER_FOR_AFTER((*trigrec).tgtype as c_int) {
        appendStringInfoString(buf.as_mut_ptr(), c"AFTER".as_ptr());
    } else if TRIGGER_FOR_INSTEAD((*trigrec).tgtype as c_int) {
        appendStringInfoString(buf.as_mut_ptr(), c"INSTEAD OF".as_ptr());
    } else {
        elog!(
            ERROR,
            "unexpected tgtype value: %d",
            (*trigrec).tgtype as c_int
        );
    }

    if TRIGGER_FOR_INSERT((*trigrec).tgtype as c_int) != 0 {
        appendStringInfoString(buf.as_mut_ptr(), c" INSERT".as_ptr());
        findx += 1;
    }
    if TRIGGER_FOR_DELETE((*trigrec).tgtype as c_int) != 0 {
        if findx > 0 {
            appendStringInfoString(buf.as_mut_ptr(), c" OR DELETE".as_ptr());
        } else {
            appendStringInfoString(buf.as_mut_ptr(), c" DELETE".as_ptr());
        }
        findx += 1;
    }
    if TRIGGER_FOR_UPDATE((*trigrec).tgtype as c_int) != 0 {
        if findx > 0 {
            appendStringInfoString(buf.as_mut_ptr(), c" OR UPDATE".as_ptr());
        } else {
            appendStringInfoString(buf.as_mut_ptr(), c" UPDATE".as_ptr());
        }
        findx += 1;
        /* tgattr is first var-width field, so OK to access directly */
        if (*trigrec).tgattr.dim1 > 0 {
            let mut i: c_int;

            appendStringInfoString(buf.as_mut_ptr(), c" OF ".as_ptr());
            i = 0;
            while i < (*trigrec).tgattr.dim1 {
                let attname: *mut c_char;

                if i > 0 {
                    appendStringInfoString(buf.as_mut_ptr(), c", ".as_ptr());
                }
                attname = get_attname(
                    (*trigrec).tgrelid,
                    *(&raw const (*trigrec).tgattr.values)
                        .cast::<int16>()
                        .offset(i as isize),
                    false,
                );
                appendStringInfoString(buf.as_mut_ptr(), quote_identifier(attname));
                i += 1;
            }
        }
    }
    if TRIGGER_FOR_TRUNCATE((*trigrec).tgtype as c_int) != 0 {
        if findx > 0 {
            appendStringInfoString(buf.as_mut_ptr(), c" OR TRUNCATE".as_ptr());
        } else {
            appendStringInfoString(buf.as_mut_ptr(), c" TRUNCATE".as_ptr());
        }
        #[allow(unused_assignments)] /* the C's increment, never read after */
        {
            findx += 1;
        }
    }

    /*
     * In non-pretty mode, always schema-qualify the target table name for
     * safety.  In pretty mode, schema-qualify only if not visible.
     */
    appendStringInfo!(
        buf.as_mut_ptr(),
        " ON %s ",
        if pretty {
            generate_relation_name((*trigrec).tgrelid, NIL)
        } else {
            generate_qualified_relation_name((*trigrec).tgrelid)
        }
    );

    if OidIsValid((*trigrec).tgconstraint) {
        if OidIsValid((*trigrec).tgconstrrelid) {
            appendStringInfo!(
                buf.as_mut_ptr(),
                "FROM %s ",
                generate_relation_name((*trigrec).tgconstrrelid, NIL)
            );
        }
        if !(*trigrec).tgdeferrable {
            appendStringInfoString(buf.as_mut_ptr(), c"NOT ".as_ptr());
        }
        appendStringInfoString(buf.as_mut_ptr(), c"DEFERRABLE INITIALLY ".as_ptr());
        if (*trigrec).tginitdeferred {
            appendStringInfoString(buf.as_mut_ptr(), c"DEFERRED ".as_ptr());
        } else {
            appendStringInfoString(buf.as_mut_ptr(), c"IMMEDIATE ".as_ptr());
        }
    }

    value = fastgetattr(
        ht_trig,
        Anum_pg_trigger_tgoldtable,
        (*tgrel).rd_att,
        &raw mut isnull,
    );
    if !isnull {
        tgoldtable = NameStr(DatumGetName(value));
    } else {
        tgoldtable = null_mut();
    }
    value = fastgetattr(
        ht_trig,
        Anum_pg_trigger_tgnewtable,
        (*tgrel).rd_att,
        &raw mut isnull,
    );
    if !isnull {
        tgnewtable = NameStr(DatumGetName(value));
    } else {
        tgnewtable = null_mut();
    }
    if !tgoldtable.is_null() || !tgnewtable.is_null() {
        appendStringInfoString(buf.as_mut_ptr(), c"REFERENCING ".as_ptr());
        if !tgoldtable.is_null() {
            appendStringInfo!(
                buf.as_mut_ptr(),
                "OLD TABLE AS %s ",
                quote_identifier(tgoldtable)
            );
        }
        if !tgnewtable.is_null() {
            appendStringInfo!(
                buf.as_mut_ptr(),
                "NEW TABLE AS %s ",
                quote_identifier(tgnewtable)
            );
        }
    }

    if TRIGGER_FOR_ROW((*trigrec).tgtype as c_int) != 0 {
        appendStringInfoString(buf.as_mut_ptr(), c"FOR EACH ROW ".as_ptr());
    } else {
        appendStringInfoString(buf.as_mut_ptr(), c"FOR EACH STATEMENT ".as_ptr());
    }

    /* If the trigger has a WHEN qualification, add that */
    value = fastgetattr(
        ht_trig,
        Anum_pg_trigger_tgqual,
        (*tgrel).rd_att,
        &raw mut isnull,
    );
    if !isnull {
        let qual: *mut Node;
        let relkind: c_char;
        let mut context = MaybeUninit::<deparse_context>::uninit();
        let mut dpns = MaybeUninit::<deparse_namespace>::uninit();
        let oldrte: *mut RangeTblEntry;
        let newrte: *mut RangeTblEntry;

        appendStringInfoString(buf.as_mut_ptr(), c"WHEN (".as_ptr());

        qual = stringToNode(TextDatumGetCString(value)) as *mut Node;

        relkind = get_rel_relkind((*trigrec).tgrelid);

        /* Build minimal OLD and NEW RTEs for the rel */
        oldrte = makeNode::<RangeTblEntry>(T_RangeTblEntry);
        (*oldrte).rtekind = RTE_RELATION;
        (*oldrte).relid = (*trigrec).tgrelid;
        (*oldrte).relkind = relkind;
        (*oldrte).rellockmode = AccessShareLock;
        (*oldrte).alias = makeAlias(c"old".as_ptr(), NIL);
        (*oldrte).eref = (*oldrte).alias;
        (*oldrte).lateral = false;
        (*oldrte).inh = false;
        (*oldrte).inFromCl = true;

        newrte = makeNode::<RangeTblEntry>(T_RangeTblEntry);
        (*newrte).rtekind = RTE_RELATION;
        (*newrte).relid = (*trigrec).tgrelid;
        (*newrte).relkind = relkind;
        (*newrte).rellockmode = AccessShareLock;
        (*newrte).alias = makeAlias(c"new".as_ptr(), NIL);
        (*newrte).eref = (*newrte).alias;
        (*newrte).lateral = false;
        (*newrte).inh = false;
        (*newrte).inFromCl = true;

        /* Build two-element rtable */
        memset(
            dpns.as_mut_ptr() as *mut c_void,
            0,
            size_of::<deparse_namespace>(),
        );
        (*dpns.as_mut_ptr()).rtable = list_make2(oldrte, newrte);
        (*dpns.as_mut_ptr()).subplans = NIL;
        (*dpns.as_mut_ptr()).ctes = NIL;
        (*dpns.as_mut_ptr()).appendrels = null_mut();
        set_rtable_names(dpns.as_mut_ptr(), NIL, null_mut());
        set_simple_column_names(dpns.as_mut_ptr());

        /* Set up context with one-deep namespace stack */
        (*context.as_mut_ptr()).buf = buf.as_mut_ptr();
        (*context.as_mut_ptr()).namespaces = list_make1(dpns.as_mut_ptr());
        (*context.as_mut_ptr()).resultDesc = null_mut();
        (*context.as_mut_ptr()).targetList = NIL;
        (*context.as_mut_ptr()).windowClause = NIL;
        (*context.as_mut_ptr()).varprefix = true;
        (*context.as_mut_ptr()).prettyFlags = GET_PRETTY_FLAGS(pretty);
        (*context.as_mut_ptr()).wrapColumn = WRAP_COLUMN_DEFAULT;
        (*context.as_mut_ptr()).indentLevel = PRETTYINDENT_STD;
        (*context.as_mut_ptr()).colNamesVisible = true;
        (*context.as_mut_ptr()).inGroupBy = false;
        (*context.as_mut_ptr()).varInOrderBy = false;
        (*context.as_mut_ptr()).appendparents = null_mut();

        get_rule_expr(qual, context.as_mut_ptr(), false);

        appendStringInfoString(buf.as_mut_ptr(), c") ".as_ptr());
    }

    appendStringInfo!(
        buf.as_mut_ptr(),
        "EXECUTE FUNCTION %s(",
        generate_function_name(
            (*trigrec).tgfoid,
            0,
            NIL,
            null_mut(),
            false,
            null_mut(),
            false
        )
    );

    if (*trigrec).tgnargs > 0 {
        let mut p: *mut c_char;
        let mut i: c_int;

        value = fastgetattr(
            ht_trig,
            Anum_pg_trigger_tgargs,
            (*tgrel).rd_att,
            &raw mut isnull,
        );
        if isnull {
            elog!(ERROR, "tgargs is null for trigger %u", trigid);
        }
        p = VARDATA_ANY(DatumGetByteaPP(value));
        i = 0;
        while i < (*trigrec).tgnargs as c_int {
            if i > 0 {
                appendStringInfoString(buf.as_mut_ptr(), c", ".as_ptr());
            }
            simple_quote_literal(buf.as_mut_ptr(), p);
            /* advance p to next string embedded in tgargs */
            while *p != 0 {
                p = p.offset(1);
            }
            p = p.offset(1);
            i += 1;
        }
    }

    /* We deliberately do not put semi-colon at end */
    appendStringInfoChar(buf.as_mut_ptr(), b')' as c_char);

    /* Clean up */
    systable_endscan(tgscan);

    table_close(tgrel, AccessShareLock);

    return (*buf.as_ptr()).data;
}

/* ----------
 * pg_get_indexdef			- Get the definition of an index
 *
 * In the extended version, there is a colno argument as well as pretty bool.
 *	if colno == 0, we want a complete index definition.
 *	if colno > 0, we only want the Nth index key's variable or expression.
 *
 * Note that the SQL-function versions of this omit any info about the
 * index tablespace; this is intentional because pg_dump wants it that way.
 * However pg_get_indexdef_string() includes the index tablespace.
 * ----------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_get_indexdef(fcinfo: FunctionCallInfo) -> Datum {
    let indexrelid: Oid = PG_GETARG_OID(fcinfo, 0);
    let prettyFlags: c_int;
    let res: *mut c_char;

    prettyFlags = PRETTYFLAG_INDENT;

    res = pg_get_indexdef_worker(
        indexrelid,
        0,
        core::ptr::null(),
        false,
        false,
        false,
        false,
        prettyFlags,
        true,
    );

    if res.is_null() {
        PG_RETURN_NULL!(fcinfo);
    }

    return PointerGetDatum(string_to_text(res));
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_get_indexdef_ext(fcinfo: FunctionCallInfo) -> Datum {
    let indexrelid: Oid = PG_GETARG_OID(fcinfo, 0);
    let colno: int32 = PG_GETARG_INT32(fcinfo, 1);
    let pretty: bool = PG_GETARG_BOOL(fcinfo, 2);
    let prettyFlags: c_int;
    let res: *mut c_char;

    prettyFlags = GET_PRETTY_FLAGS(pretty);

    res = pg_get_indexdef_worker(
        indexrelid,
        colno,
        core::ptr::null(),
        colno != 0,
        false,
        false,
        false,
        prettyFlags,
        true,
    );

    if res.is_null() {
        PG_RETURN_NULL!(fcinfo);
    }

    return PointerGetDatum(string_to_text(res));
}

/*
 * Internal version for use by ALTER TABLE.
 * Includes a tablespace clause in the result.
 * Returns a palloc'd C string; no pretty-printing.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_get_indexdef_string(indexrelid: Oid) -> *mut c_char {
    return pg_get_indexdef_worker(
        indexrelid,
        0,
        core::ptr::null(),
        false,
        false,
        true,
        true,
        0,
        false,
    );
}

/* Internal version that just reports the key-column definitions */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_get_indexdef_columns(indexrelid: Oid, pretty: bool) -> *mut c_char {
    let prettyFlags: c_int;

    prettyFlags = GET_PRETTY_FLAGS(pretty);

    return pg_get_indexdef_worker(
        indexrelid,
        0,
        core::ptr::null(),
        true,
        true,
        false,
        false,
        prettyFlags,
        false,
    );
}

/* Internal version, extensible with flags to control its behavior */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_get_indexdef_columns_extended(
    indexrelid: Oid,
    flags: uint16,
) -> *mut c_char {
    let pretty: bool = (flags as c_int & RULE_INDEXDEF_PRETTY) != 0;
    let keys_only: bool = (flags as c_int & RULE_INDEXDEF_KEYS_ONLY) != 0;
    let prettyFlags: c_int;

    prettyFlags = GET_PRETTY_FLAGS(pretty);

    return pg_get_indexdef_worker(
        indexrelid,
        0,
        core::ptr::null(),
        true,
        keys_only,
        false,
        false,
        prettyFlags,
        false,
    );
}

/*
 * Internal workhorse to decompile an index definition.
 *
 * This is now used for exclusion constraints as well: if excludeOps is not
 * NULL then it points to an array of exclusion operator OIDs.
 */
#[allow(clippy::too_many_arguments)] /* the C's signature */
unsafe fn pg_get_indexdef_worker(
    indexrelid: Oid,
    colno: c_int,
    excludeOps: *const Oid,
    attrsOnly: bool,
    keysOnly: bool,
    showTblSpc: bool,
    inherits: bool,
    prettyFlags: c_int,
    missing_ok: bool,
) -> *mut c_char {
    pg_func!(pg_get_indexdef_worker);
    /* might want a separate isConstraint parameter later */
    let isConstraint: bool = !excludeOps.is_null();
    let ht_idx: HeapTuple;
    let ht_idxrel: HeapTuple;
    let ht_am: HeapTuple;
    let idxrec: Form_pg_index;
    let idxrelrec: Form_pg_class;
    let amrec: Form_pg_am;
    let amroutine: *const IndexAmRoutine;
    let indexprs: *mut List;
    let mut indexpr_item: *mut ListCell;
    let context: *mut List;
    let indrelid: Oid;
    let mut keyno: c_int;
    let indcollDatum: Datum;
    let indclassDatum: Datum;
    let indoptionDatum: Datum;
    let indcollation: *mut oidvector;
    let indclass: *mut oidvector;
    let indoption: *mut int2vector;
    let mut buf = MaybeUninit::<StringInfoData>::uninit();
    let mut str: *mut c_char;
    let mut sep: *const c_char;

    /*
     * Fetch the pg_index tuple by the Oid of the index
     */
    ht_idx = SearchSysCache1(INDEXRELID, ObjectIdGetDatum(indexrelid));
    if !HeapTupleIsValid(ht_idx) {
        if missing_ok {
            return null_mut();
        }
        elog!(ERROR, "cache lookup failed for index %u", indexrelid);
    }
    idxrec = GETSTRUCT(ht_idx) as Form_pg_index;

    indrelid = (*idxrec).indrelid;
    Assert!(indexrelid == (*idxrec).indexrelid);

    /* Must get indcollation, indclass, and indoption the hard way */
    indcollDatum =
        SysCacheGetAttrNotNull(INDEXRELID, ht_idx, Anum_pg_index_indcollation as AttrNumber);
    indcollation = DatumGetPointer(indcollDatum) as *mut oidvector;

    indclassDatum =
        SysCacheGetAttrNotNull(INDEXRELID, ht_idx, Anum_pg_index_indclass as AttrNumber);
    indclass = DatumGetPointer(indclassDatum) as *mut oidvector;

    indoptionDatum =
        SysCacheGetAttrNotNull(INDEXRELID, ht_idx, Anum_pg_index_indoption as AttrNumber);
    indoption = DatumGetPointer(indoptionDatum) as *mut int2vector;

    /*
     * Fetch the pg_class tuple of the index relation
     */
    ht_idxrel = SearchSysCache1(RELOID, ObjectIdGetDatum(indexrelid));
    if !HeapTupleIsValid(ht_idxrel) {
        elog!(ERROR, "cache lookup failed for relation %u", indexrelid);
    }
    idxrelrec = GETSTRUCT(ht_idxrel) as Form_pg_class;

    /*
     * Fetch the pg_am tuple of the index' access method
     */
    ht_am = SearchSysCache1(AMOID, ObjectIdGetDatum((*idxrelrec).relam));
    if !HeapTupleIsValid(ht_am) {
        elog!(
            ERROR,
            "cache lookup failed for access method %u",
            (*idxrelrec).relam
        );
    }
    amrec = GETSTRUCT(ht_am) as Form_pg_am;

    /* Fetch the index AM's API struct */
    amroutine = GetIndexAmRoutine((*amrec).amhandler);

    /*
     * Get the index expressions, if any.  (NOTE: we do not use the relcache
     * versions of the expressions and predicate, because we want to display
     * non-const-folded expressions.)
     */
    if !heap_attisnull(ht_idx, Anum_pg_index_indexprs, null_mut()) {
        let exprsDatum: Datum;
        let exprsString: *mut c_char;

        exprsDatum =
            SysCacheGetAttrNotNull(INDEXRELID, ht_idx, Anum_pg_index_indexprs as AttrNumber);
        exprsString = TextDatumGetCString(exprsDatum);
        indexprs = stringToNode(exprsString) as *mut List;
        pfree(exprsString as *mut c_void);
    } else {
        indexprs = NIL;
    }

    indexpr_item = list_head(indexprs);

    context = deparse_context_for(get_relation_name(indrelid), indrelid);

    /*
     * Start the index definition.  Note that the index's name should never be
     * schema-qualified, but the indexed rel's name may be.
     */
    initStringInfo(buf.as_mut_ptr());

    if !attrsOnly {
        if !isConstraint {
            appendStringInfo!(
                buf.as_mut_ptr(),
                "CREATE %sINDEX %s ON %s%s USING %s (",
                if (*idxrec).indisunique {
                    c"UNIQUE ".as_ptr()
                } else {
                    c"".as_ptr()
                },
                quote_identifier(NameStr(&raw const (*idxrelrec).relname)),
                if (*idxrelrec).relkind == RELKIND_PARTITIONED_INDEX as c_char && !inherits {
                    c"ONLY ".as_ptr()
                } else {
                    c"".as_ptr()
                },
                if (prettyFlags & PRETTYFLAG_SCHEMA) != 0 {
                    generate_relation_name(indrelid, NIL)
                } else {
                    generate_qualified_relation_name(indrelid)
                },
                quote_identifier(NameStr(&raw const (*amrec).amname))
            );
        } else {
            /* currently, must be EXCLUDE constraint */
            appendStringInfo!(
                buf.as_mut_ptr(),
                "EXCLUDE USING %s (",
                quote_identifier(NameStr(&raw const (*amrec).amname))
            );
        }
    }

    /*
     * Report the indexed attributes
     */
    sep = c"".as_ptr();
    keyno = 0;
    while keyno < (*idxrec).indnatts as c_int {
        let attnum: AttrNumber = *(&raw const (*idxrec).indkey.values)
            .cast::<int16>()
            .offset(keyno as isize);
        let mut keycoltype: Oid = InvalidOid;
        let mut keycolcollation: Oid = InvalidOid;

        /*
         * Ignore non-key attributes if told to.
         */
        if keysOnly && keyno >= (*idxrec).indnkeyatts as c_int {
            break;
        }

        /* Otherwise, print INCLUDE to divide key and non-key attrs. */
        if colno == 0 && keyno == (*idxrec).indnkeyatts as c_int {
            appendStringInfoString(buf.as_mut_ptr(), c") INCLUDE (".as_ptr());
            sep = c"".as_ptr();
        }

        if colno == 0 {
            appendStringInfoString(buf.as_mut_ptr(), sep);
        }
        sep = c", ".as_ptr();

        if attnum != 0 {
            /* Simple index column */
            let attname: *mut c_char;
            let mut keycoltypmod: int32 = 0;

            attname = get_attname(indrelid, attnum, false);
            if colno == 0 || colno == keyno + 1 {
                appendStringInfoString(buf.as_mut_ptr(), quote_identifier(attname));
            }
            get_atttypetypmodcoll(
                indrelid,
                attnum,
                &raw mut keycoltype,
                &raw mut keycoltypmod,
                &raw mut keycolcollation,
            );
        } else {
            /* expressional index */
            let indexkey: *mut Node;

            if indexpr_item.is_null() {
                elog!(ERROR, "too few entries in indexprs list");
            }
            indexkey = *lfirst(indexpr_item) as *mut Node;
            indexpr_item = lnext(indexprs, indexpr_item);
            /* Deparse */
            str = deparse_expression_pretty(indexkey, context, false, false, prettyFlags, 0);
            if colno == 0 || colno == keyno + 1 {
                /* Need parens if it's not a bare function call */
                if looks_like_function(indexkey) {
                    appendStringInfoString(buf.as_mut_ptr(), str);
                } else {
                    appendStringInfo!(buf.as_mut_ptr(), "(%s)", str);
                }
            }
            keycoltype = exprType(indexkey);
            keycolcollation = exprCollation(indexkey);
        }

        /* Print additional decoration for (selected) key columns */
        if !attrsOnly
            && keyno < (*idxrec).indnkeyatts as c_int
            && (colno == 0 || colno == keyno + 1)
        {
            let opt: int16 = *(&raw const (*indoption).values)
                .cast::<int16>()
                .offset(keyno as isize);
            let indcoll: Oid = *(&raw const (*indcollation).values)
                .cast::<Oid>()
                .offset(keyno as isize);
            let attoptions: Datum = get_attoptions(indexrelid, (keyno + 1) as int16);
            let has_options: bool = attoptions != 0 as Datum;

            /* Add collation, if not default for column */
            if OidIsValid(indcoll) && indcoll != keycolcollation {
                appendStringInfo!(
                    buf.as_mut_ptr(),
                    " COLLATE %s",
                    generate_collation_name(indcoll)
                );
            }

            /* Add the operator class name, if not default */
            get_opclass_name(
                *(&raw const (*indclass).values)
                    .cast::<Oid>()
                    .offset(keyno as isize),
                if has_options { InvalidOid } else { keycoltype },
                buf.as_mut_ptr(),
            );

            if has_options {
                appendStringInfoString(buf.as_mut_ptr(), c" (".as_ptr());
                get_reloptions(buf.as_mut_ptr(), attoptions);
                appendStringInfoChar(buf.as_mut_ptr(), b')' as c_char);
            }

            /* Add options if relevant */
            if (*amroutine).amcanorder {
                /* if it supports sort ordering, report DESC and NULLS opts */
                if (opt as c_int & INDOPTION_DESC) != 0 {
                    appendStringInfoString(buf.as_mut_ptr(), c" DESC".as_ptr());
                    /* NULLS FIRST is the default in this case */
                    if (opt as c_int & INDOPTION_NULLS_FIRST) == 0 {
                        appendStringInfoString(buf.as_mut_ptr(), c" NULLS LAST".as_ptr());
                    }
                } else {
                    if (opt as c_int & INDOPTION_NULLS_FIRST) != 0 {
                        appendStringInfoString(buf.as_mut_ptr(), c" NULLS FIRST".as_ptr());
                    }
                }
            }

            /* Add the exclusion operator if relevant */
            if !excludeOps.is_null() {
                appendStringInfo!(
                    buf.as_mut_ptr(),
                    " WITH %s",
                    generate_operator_name(
                        *excludeOps.offset(keyno as isize),
                        keycoltype,
                        keycoltype
                    )
                );
            }
        }
        keyno += 1;
    }

    if !attrsOnly {
        appendStringInfoChar(buf.as_mut_ptr(), b')' as c_char);

        if (*idxrec).indnullsnotdistinct {
            appendStringInfoString(buf.as_mut_ptr(), c" NULLS NOT DISTINCT".as_ptr());
        }

        /*
         * If it has options, append "WITH (options)"
         */
        str = flatten_reloptions(indexrelid);
        if !str.is_null() {
            appendStringInfo!(buf.as_mut_ptr(), " WITH (%s)", str);
            pfree(str as *mut c_void);
        }

        /*
         * Print tablespace, but only if requested
         */
        if showTblSpc {
            let tblspc: Oid;

            tblspc = get_rel_tablespace(indexrelid);
            if OidIsValid(tblspc) {
                if isConstraint {
                    appendStringInfoString(buf.as_mut_ptr(), c" USING INDEX".as_ptr());
                }
                appendStringInfo!(
                    buf.as_mut_ptr(),
                    " TABLESPACE %s",
                    quote_identifier(get_tablespace_name(tblspc))
                );
            }
        }

        /*
         * If it's a partial index, decompile and append the predicate
         */
        if !heap_attisnull(ht_idx, Anum_pg_index_indpred, null_mut()) {
            let node: *mut Node;
            let predDatum: Datum;
            let predString: *mut c_char;

            /* Convert text string to node tree */
            predDatum =
                SysCacheGetAttrNotNull(INDEXRELID, ht_idx, Anum_pg_index_indpred as AttrNumber);
            predString = TextDatumGetCString(predDatum);
            node = stringToNode(predString) as *mut Node;
            pfree(predString as *mut c_void);

            /* Deparse */
            str = deparse_expression_pretty(node, context, false, false, prettyFlags, 0);
            if isConstraint {
                appendStringInfo!(buf.as_mut_ptr(), " WHERE (%s)", str);
            } else {
                appendStringInfo!(buf.as_mut_ptr(), " WHERE %s", str);
            }
        }
    }

    /* Clean up */
    ReleaseSysCache(ht_idx);
    ReleaseSysCache(ht_idxrel);
    ReleaseSysCache(ht_am);

    return (*buf.as_ptr()).data;
}

/* ----------
 * pg_get_querydef
 *
 * Public entry point to deparse one query parsetree.
 * The pretty flags are determined by GET_PRETTY_FLAGS(pretty).
 *
 * The result is a palloc'd C string.
 * ----------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_get_querydef(query: *mut Query, pretty: bool) -> *mut c_char {
    let mut buf = MaybeUninit::<StringInfoData>::uninit();
    let prettyFlags: c_int;

    prettyFlags = GET_PRETTY_FLAGS(pretty);

    initStringInfo(buf.as_mut_ptr());

    get_query_def(
        query,
        buf.as_mut_ptr(),
        NIL,
        null_mut(),
        true,
        prettyFlags,
        WRAP_COLUMN_DEFAULT,
        0,
    );

    return (*buf.as_ptr()).data;
}

/*
 * pg_get_statisticsobjdef
 *		Get the definition of an extended statistics object
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_get_statisticsobjdef(fcinfo: FunctionCallInfo) -> Datum {
    let statextid: Oid = PG_GETARG_OID(fcinfo, 0);
    let res: *mut c_char;

    res = pg_get_statisticsobj_worker(statextid, false, true);

    if res.is_null() {
        PG_RETURN_NULL!(fcinfo);
    }

    return PointerGetDatum(string_to_text(res));
}

/*
 * Internal version for use by ALTER TABLE.
 * Returns a palloc'd C string; no pretty-printing.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_get_statisticsobjdef_string(statextid: Oid) -> *mut c_char {
    return pg_get_statisticsobj_worker(statextid, false, false);
}

/*
 * pg_get_statisticsobjdef_columns
 *		Get columns and expressions for an extended statistics object
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_get_statisticsobjdef_columns(fcinfo: FunctionCallInfo) -> Datum {
    let statextid: Oid = PG_GETARG_OID(fcinfo, 0);
    let res: *mut c_char;

    res = pg_get_statisticsobj_worker(statextid, true, true);

    if res.is_null() {
        PG_RETURN_NULL!(fcinfo);
    }

    return PointerGetDatum(string_to_text(res));
}

/*
 * Internal workhorse to decompile an extended statistics object.
 */
unsafe fn pg_get_statisticsobj_worker(
    statextid: Oid,
    columns_only: bool,
    missing_ok: bool,
) -> *mut c_char {
    pg_func!(pg_get_statisticsobj_worker);
    let statextrec: Form_pg_statistic_ext;
    let statexttup: HeapTuple;
    let mut buf = MaybeUninit::<StringInfoData>::uninit();
    let mut colno: c_int;
    let nsp: *mut c_char;
    let arr: *mut ArrayType;
    let enabled: *mut c_char;
    let datum: Datum;
    let mut ndistinct_enabled: bool;
    let mut dependencies_enabled: bool;
    let mut mcv_enabled: bool;
    let mut i: c_int;
    let context: *mut List;
    let mut lc: *mut ListCell;
    #[allow(unused_assignments)] /* the C's initializer, overwritten below */
    let mut exprs: *mut List = NIL;
    let has_exprs: bool;
    let ncolumns: c_int;

    statexttup = SearchSysCache1(STATEXTOID, ObjectIdGetDatum(statextid));

    if !HeapTupleIsValid(statexttup) {
        if missing_ok {
            return null_mut();
        }
        elog!(
            ERROR,
            "cache lookup failed for statistics object %u",
            statextid
        );
    }

    /* has the statistics expressions? */
    has_exprs = !heap_attisnull(statexttup, Anum_pg_statistic_ext_stxexprs, null_mut());

    statextrec = GETSTRUCT(statexttup) as Form_pg_statistic_ext;

    /*
     * Get the statistics expressions, if any.  (NOTE: we do not use the
     * relcache versions of the expressions, because we want to display
     * non-const-folded expressions.)
     */
    if has_exprs {
        let exprsDatum: Datum;
        let exprsString: *mut c_char;

        exprsDatum = SysCacheGetAttrNotNull(
            STATEXTOID,
            statexttup,
            Anum_pg_statistic_ext_stxexprs as AttrNumber,
        );
        exprsString = TextDatumGetCString(exprsDatum);
        exprs = stringToNode(exprsString) as *mut List;
        pfree(exprsString as *mut c_void);
    } else {
        exprs = NIL;
    }

    /* count the number of columns (attributes and expressions) */
    ncolumns = (*statextrec).stxkeys.dim1 + list_length(exprs);

    initStringInfo(buf.as_mut_ptr());

    if !columns_only {
        nsp = get_namespace_name_or_temp((*statextrec).stxnamespace);
        appendStringInfo!(
            buf.as_mut_ptr(),
            "CREATE STATISTICS %s",
            quote_qualified_identifier(nsp, NameStr(&raw const (*statextrec).stxname))
        );

        /*
         * Decode the stxkind column so that we know which stats types to
         * print.
         */
        datum = SysCacheGetAttrNotNull(
            STATEXTOID,
            statexttup,
            Anum_pg_statistic_ext_stxkind as AttrNumber,
        );
        arr = DatumGetArrayTypeP(datum);
        if ARR_NDIM(arr) != 1 || ARR_HASNULL(arr) || ARR_ELEMTYPE(arr) != CHAROID as Oid {
            elog!(ERROR, "stxkind is not a 1-D char array");
        }
        enabled = ARR_DATA_PTR(arr);

        ndistinct_enabled = false;
        dependencies_enabled = false;
        mcv_enabled = false;

        i = 0;
        while i < *ARR_DIMS(arr).offset(0) {
            if *enabled.offset(i as isize) == STATS_EXT_NDISTINCT as c_char {
                ndistinct_enabled = true;
            } else if *enabled.offset(i as isize) == STATS_EXT_DEPENDENCIES as c_char {
                dependencies_enabled = true;
            } else if *enabled.offset(i as isize) == STATS_EXT_MCV as c_char {
                mcv_enabled = true;
            }

            /* ignore STATS_EXT_EXPRESSIONS (it's built automatically) */
            i += 1;
        }

        /*
         * If any option is disabled, then we'll need to append the types
         * clause to show which options are enabled.  We omit the types clause
         * on purpose when all options are enabled, so a pg_dump/pg_restore
         * will create all statistics types on a newer postgres version, if
         * the statistics had all options enabled on the original version.
         *
         * But if the statistics is defined on just a single column, it has to
         * be an expression statistics. In that case we don't need to specify
         * kinds.
         */
        if (!ndistinct_enabled || !dependencies_enabled || !mcv_enabled) && (ncolumns > 1) {
            let mut gotone: bool = false;

            appendStringInfoString(buf.as_mut_ptr(), c" (".as_ptr());

            if ndistinct_enabled {
                appendStringInfoString(buf.as_mut_ptr(), c"ndistinct".as_ptr());
                gotone = true;
            }

            if dependencies_enabled {
                appendStringInfo!(
                    buf.as_mut_ptr(),
                    "%sdependencies",
                    if gotone { c", ".as_ptr() } else { c"".as_ptr() }
                );
                gotone = true;
            }

            if mcv_enabled {
                appendStringInfo!(
                    buf.as_mut_ptr(),
                    "%smcv",
                    if gotone { c", ".as_ptr() } else { c"".as_ptr() }
                );
            }

            appendStringInfoChar(buf.as_mut_ptr(), b')' as c_char);
        }

        appendStringInfoString(buf.as_mut_ptr(), c" ON ".as_ptr());
    }

    /* decode simple column references */
    colno = 0;
    while colno < (*statextrec).stxkeys.dim1 {
        let attnum: AttrNumber = *(&raw const (*statextrec).stxkeys.values)
            .cast::<int16>()
            .offset(colno as isize);
        let attname: *mut c_char;

        if colno > 0 {
            appendStringInfoString(buf.as_mut_ptr(), c", ".as_ptr());
        }

        attname = get_attname((*statextrec).stxrelid, attnum, false);

        appendStringInfoString(buf.as_mut_ptr(), quote_identifier(attname));
        colno += 1;
    }

    context = deparse_context_for(
        get_relation_name((*statextrec).stxrelid),
        (*statextrec).stxrelid,
    );

    foreach!(lc, exprs, {
        let expr: *mut Node = *lfirst(lc) as *mut Node;
        let str: *mut c_char;
        let prettyFlags: c_int = PRETTYFLAG_PAREN;

        str = deparse_expression_pretty(expr, context, false, false, prettyFlags, 0);

        if colno > 0 {
            appendStringInfoString(buf.as_mut_ptr(), c", ".as_ptr());
        }

        /* Need parens if it's not a bare function call */
        if looks_like_function(expr) {
            appendStringInfoString(buf.as_mut_ptr(), str);
        } else {
            appendStringInfo!(buf.as_mut_ptr(), "(%s)", str);
        }

        colno += 1;
    });

    if !columns_only {
        appendStringInfo!(
            buf.as_mut_ptr(),
            " FROM %s",
            generate_relation_name((*statextrec).stxrelid, NIL)
        );
    }

    ReleaseSysCache(statexttup);

    return (*buf.as_ptr()).data;
}

/*
 * Generate text array of expressions for statistics object.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_get_statisticsobjdef_expressions(fcinfo: FunctionCallInfo) -> Datum {
    let statextid: Oid = PG_GETARG_OID(fcinfo, 0);
    let statextrec: Form_pg_statistic_ext;
    let statexttup: HeapTuple;
    let datum: Datum;
    let context: *mut List;
    let mut lc: *mut ListCell;
    #[allow(unused_assignments)] /* the C's initializer, overwritten below */
    let mut exprs: *mut List = NIL;
    let has_exprs: bool;
    let tmp: *mut c_char;
    let mut astate: *mut ArrayBuildState = null_mut();

    statexttup = SearchSysCache1(STATEXTOID, ObjectIdGetDatum(statextid));

    if !HeapTupleIsValid(statexttup) {
        PG_RETURN_NULL!(fcinfo);
    }

    /* Does the stats object have expressions? */
    has_exprs = !heap_attisnull(statexttup, Anum_pg_statistic_ext_stxexprs, null_mut());

    /* no expressions? we're done */
    if !has_exprs {
        ReleaseSysCache(statexttup);
        PG_RETURN_NULL!(fcinfo);
    }

    statextrec = GETSTRUCT(statexttup) as Form_pg_statistic_ext;

    /*
     * Get the statistics expressions, and deparse them into text values.
     */
    datum = SysCacheGetAttrNotNull(
        STATEXTOID,
        statexttup,
        Anum_pg_statistic_ext_stxexprs as AttrNumber,
    );
    tmp = TextDatumGetCString(datum);
    exprs = stringToNode(tmp) as *mut List;
    pfree(tmp as *mut c_void);

    context = deparse_context_for(
        get_relation_name((*statextrec).stxrelid),
        (*statextrec).stxrelid,
    );

    foreach!(lc, exprs, {
        let expr: *mut Node = *lfirst(lc) as *mut Node;
        let str: *mut c_char;
        let prettyFlags: c_int = PRETTYFLAG_INDENT;

        str = deparse_expression_pretty(expr, context, false, false, prettyFlags, 0);

        astate = accumArrayResult(
            astate,
            PointerGetDatum(cstring_to_text(str)),
            false,
            TEXTOID as Oid,
            CurrentMemoryContext,
        );
    });

    ReleaseSysCache(statexttup);

    return makeArrayResult(astate, CurrentMemoryContext);
}

/*
 * pg_get_partkeydef
 *
 * Returns the partition key specification, ie, the following:
 *
 * { RANGE | LIST | HASH } (column opt_collation opt_opclass [, ...])
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_get_partkeydef(fcinfo: FunctionCallInfo) -> Datum {
    let relid: Oid = PG_GETARG_OID(fcinfo, 0);
    let res: *mut c_char;

    res = pg_get_partkeydef_worker(relid, PRETTYFLAG_INDENT, false, true);

    if res.is_null() {
        PG_RETURN_NULL!(fcinfo);
    }

    return PointerGetDatum(string_to_text(res));
}

/* Internal version that just reports the column definitions */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_get_partkeydef_columns(relid: Oid, pretty: bool) -> *mut c_char {
    let prettyFlags: c_int;

    prettyFlags = GET_PRETTY_FLAGS(pretty);

    return pg_get_partkeydef_worker(relid, prettyFlags, true, false);
}

/*
 * Internal workhorse to decompile a partition key definition.
 */
unsafe fn pg_get_partkeydef_worker(
    relid: Oid,
    prettyFlags: c_int,
    attrsOnly: bool,
    missing_ok: bool,
) -> *mut c_char {
    pg_func!(pg_get_partkeydef_worker);
    let form: Form_pg_partitioned_table;
    let tuple: HeapTuple;
    let partclass: *mut oidvector;
    let partcollation: *mut oidvector;
    let partexprs: *mut List;
    let mut partexpr_item: *mut ListCell;
    let context: *mut List;
    let mut datum: Datum;
    let mut buf = MaybeUninit::<StringInfoData>::uninit();
    let mut keyno: c_int;
    let mut str: *mut c_char;
    let mut sep: *const c_char;

    tuple = SearchSysCache1(PARTRELID, ObjectIdGetDatum(relid));
    if !HeapTupleIsValid(tuple) {
        if missing_ok {
            return null_mut();
        }
        elog!(ERROR, "cache lookup failed for partition key of %u", relid);
    }

    form = GETSTRUCT(tuple) as Form_pg_partitioned_table;

    Assert!((*form).partrelid == relid);

    /* Must get partclass and partcollation the hard way */
    datum = SysCacheGetAttrNotNull(
        PARTRELID,
        tuple,
        Anum_pg_partitioned_table_partclass as AttrNumber,
    );
    partclass = DatumGetPointer(datum) as *mut oidvector;

    datum = SysCacheGetAttrNotNull(
        PARTRELID,
        tuple,
        Anum_pg_partitioned_table_partcollation as AttrNumber,
    );
    partcollation = DatumGetPointer(datum) as *mut oidvector;

    /*
     * Get the expressions, if any.  (NOTE: we do not use the relcache
     * versions of the expressions, because we want to display
     * non-const-folded expressions.)
     */
    if !heap_attisnull(tuple, Anum_pg_partitioned_table_partexprs, null_mut()) {
        let exprsDatum: Datum;
        let exprsString: *mut c_char;

        exprsDatum = SysCacheGetAttrNotNull(
            PARTRELID,
            tuple,
            Anum_pg_partitioned_table_partexprs as AttrNumber,
        );
        exprsString = TextDatumGetCString(exprsDatum);
        partexprs = stringToNode(exprsString) as *mut List;

        if !IsA(partexprs, T_List) {
            elog!(
                ERROR,
                "unexpected node type found in partexprs: %d",
                nodeTag(partexprs) as c_int
            );
        }

        pfree(exprsString as *mut c_void);
    } else {
        partexprs = NIL;
    }

    partexpr_item = list_head(partexprs);
    context = deparse_context_for(get_relation_name(relid), relid);

    initStringInfo(buf.as_mut_ptr());

    match (*form).partstrat as c_int {
        s if s == PARTITION_STRATEGY_HASH as c_int => {
            if !attrsOnly {
                appendStringInfoString(buf.as_mut_ptr(), c"HASH".as_ptr());
            }
        }
        s if s == PARTITION_STRATEGY_LIST as c_int => {
            if !attrsOnly {
                appendStringInfoString(buf.as_mut_ptr(), c"LIST".as_ptr());
            }
        }
        s if s == PARTITION_STRATEGY_RANGE as c_int => {
            if !attrsOnly {
                appendStringInfoString(buf.as_mut_ptr(), c"RANGE".as_ptr());
            }
        }
        _ => {
            elog!(
                ERROR,
                "unexpected partition strategy: %d",
                (*form).partstrat as c_int
            );
        }
    }

    if !attrsOnly {
        appendStringInfoString(buf.as_mut_ptr(), c" (".as_ptr());
    }
    sep = c"".as_ptr();
    keyno = 0;
    while keyno < (*form).partnatts as c_int {
        let attnum: AttrNumber = *(&raw const (*form).partattrs.values)
            .cast::<int16>()
            .offset(keyno as isize);
        let mut keycoltype: Oid = InvalidOid;
        let mut keycolcollation: Oid = InvalidOid;
        let partcoll: Oid;

        appendStringInfoString(buf.as_mut_ptr(), sep);
        sep = c", ".as_ptr();
        if attnum != 0 {
            /* Simple attribute reference */
            let attname: *mut c_char;
            let mut keycoltypmod: int32 = 0;

            attname = get_attname(relid, attnum, false);
            appendStringInfoString(buf.as_mut_ptr(), quote_identifier(attname));
            get_atttypetypmodcoll(
                relid,
                attnum,
                &raw mut keycoltype,
                &raw mut keycoltypmod,
                &raw mut keycolcollation,
            );
        } else {
            /* Expression */
            let partkey: *mut Node;

            if partexpr_item.is_null() {
                elog!(ERROR, "too few entries in partexprs list");
            }
            partkey = *lfirst(partexpr_item) as *mut Node;
            partexpr_item = lnext(partexprs, partexpr_item);

            /* Deparse */
            str = deparse_expression_pretty(partkey, context, false, false, prettyFlags, 0);
            /* Need parens if it's not a bare function call */
            if looks_like_function(partkey) {
                appendStringInfoString(buf.as_mut_ptr(), str);
            } else {
                appendStringInfo!(buf.as_mut_ptr(), "(%s)", str);
            }

            keycoltype = exprType(partkey);
            keycolcollation = exprCollation(partkey);
        }

        /* Add collation, if not default for column */
        partcoll = *(&raw const (*partcollation).values)
            .cast::<Oid>()
            .offset(keyno as isize);
        if !attrsOnly && OidIsValid(partcoll) && partcoll != keycolcollation {
            appendStringInfo!(
                buf.as_mut_ptr(),
                " COLLATE %s",
                generate_collation_name(partcoll)
            );
        }

        /* Add the operator class name, if not default */
        if !attrsOnly {
            get_opclass_name(
                *(&raw const (*partclass).values)
                    .cast::<Oid>()
                    .offset(keyno as isize),
                keycoltype,
                buf.as_mut_ptr(),
            );
        }
        keyno += 1;
    }

    if !attrsOnly {
        appendStringInfoChar(buf.as_mut_ptr(), b')' as c_char);
    }

    /* Clean up */
    ReleaseSysCache(tuple);

    return (*buf.as_ptr()).data;
}

/*
 * pg_get_partition_constraintdef
 *
 * Returns partition constraint expression as a string for the input relation
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_get_partition_constraintdef(fcinfo: FunctionCallInfo) -> Datum {
    let relationId: Oid = PG_GETARG_OID(fcinfo, 0);
    let constr_expr: *mut Expr;
    let prettyFlags: c_int;
    let context: *mut List;
    let consrc: *mut c_char;

    constr_expr = get_partition_qual_relid(relationId);

    /* Quick exit if no partition constraint */
    if constr_expr.is_null() {
        PG_RETURN_NULL!(fcinfo);
    }

    /*
     * Deparse and return the constraint expression.
     */
    prettyFlags = PRETTYFLAG_INDENT;
    context = deparse_context_for(get_relation_name(relationId), relationId);
    consrc = deparse_expression_pretty(
        constr_expr as *mut Node,
        context,
        false,
        false,
        prettyFlags,
        0,
    );

    return PointerGetDatum(string_to_text(consrc));
}

/*
 * pg_get_partconstrdef_string
 *
 * Returns the partition constraint as a C-string for the input relation, with
 * the given alias.  No pretty-printing.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_get_partconstrdef_string(
    partitionId: Oid,
    aliasname: *mut c_char,
) -> *mut c_char {
    let constr_expr: *mut Expr;
    let context: *mut List;

    constr_expr = get_partition_qual_relid(partitionId);
    context = deparse_context_for(aliasname, partitionId);

    return deparse_expression(constr_expr as *mut Node, context, true, false);
}

/*
 * pg_get_constraintdef
 *
 * Returns the definition for the constraint, ie, everything that needs to
 * appear after "ALTER TABLE ... ADD CONSTRAINT <constraintname>".
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_get_constraintdef(fcinfo: FunctionCallInfo) -> Datum {
    let constraintId: Oid = PG_GETARG_OID(fcinfo, 0);
    let prettyFlags: c_int;
    let res: *mut c_char;

    prettyFlags = PRETTYFLAG_INDENT;

    res = pg_get_constraintdef_worker(constraintId, false, prettyFlags, true);

    if res.is_null() {
        PG_RETURN_NULL!(fcinfo);
    }

    return PointerGetDatum(string_to_text(res));
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_get_constraintdef_ext(fcinfo: FunctionCallInfo) -> Datum {
    let constraintId: Oid = PG_GETARG_OID(fcinfo, 0);
    let pretty: bool = PG_GETARG_BOOL(fcinfo, 1);
    let prettyFlags: c_int;
    let res: *mut c_char;

    prettyFlags = GET_PRETTY_FLAGS(pretty);

    res = pg_get_constraintdef_worker(constraintId, false, prettyFlags, true);

    if res.is_null() {
        PG_RETURN_NULL!(fcinfo);
    }

    return PointerGetDatum(string_to_text(res));
}

/*
 * Internal version that returns a full ALTER TABLE ... ADD CONSTRAINT command
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_get_constraintdef_command(constraintId: Oid) -> *mut c_char {
    return pg_get_constraintdef_worker(constraintId, true, 0, false);
}

/*
 * As of 9.4, we now use an MVCC snapshot for this.
 */
unsafe fn pg_get_constraintdef_worker(
    constraintId: Oid,
    fullCommand: bool,
    prettyFlags: c_int,
    missing_ok: bool,
) -> *mut c_char {
    pg_func!(pg_get_constraintdef_worker);
    let tup: HeapTuple;
    let conForm: Form_pg_constraint;
    let mut buf = MaybeUninit::<StringInfoData>::uninit();
    let scandesc: SysScanDesc;
    let mut scankey = MaybeUninit::<[ScanKeyData; 1]>::uninit();
    let snapshot: Snapshot = RegisterSnapshot(GetTransactionSnapshot());
    let relation: Relation = table_open(ConstraintRelationId as Oid, AccessShareLock);

    ScanKeyInit(
        scankey.as_mut_ptr().cast::<ScanKeyData>(),
        Anum_pg_constraint_oid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(constraintId),
    );

    scandesc = systable_beginscan(
        relation,
        ConstraintOidIndexId as Oid,
        true,
        snapshot,
        1,
        scankey.as_mut_ptr().cast::<ScanKeyData>(),
    );

    /*
     * We later use the tuple with SysCacheGetAttr() as if we had obtained it
     * via SearchSysCache, which works fine.
     */
    tup = systable_getnext(scandesc);

    UnregisterSnapshot(snapshot);

    if !HeapTupleIsValid(tup) {
        if missing_ok {
            systable_endscan(scandesc);
            table_close(relation, AccessShareLock);
            return null_mut();
        }
        elog!(
            ERROR,
            "could not find tuple for constraint %u",
            constraintId
        );
    }

    conForm = GETSTRUCT(tup) as Form_pg_constraint;

    initStringInfo(buf.as_mut_ptr());

    if fullCommand {
        if OidIsValid((*conForm).conrelid) {
            /*
             * Currently, callers want ALTER TABLE (without ONLY) for CHECK
             * constraints, and other types of constraints don't inherit
             * anyway so it doesn't matter whether we say ONLY or not. Someday
             * we might need to let callers specify whether to put ONLY in the
             * command.
             */
            appendStringInfo!(
                buf.as_mut_ptr(),
                "ALTER TABLE %s ADD CONSTRAINT %s ",
                generate_qualified_relation_name((*conForm).conrelid),
                quote_identifier(NameStr(&raw const (*conForm).conname))
            );
        } else {
            /* Must be a domain constraint */
            Assert!(OidIsValid((*conForm).contypid));
            appendStringInfo!(
                buf.as_mut_ptr(),
                "ALTER DOMAIN %s ADD CONSTRAINT %s ",
                generate_qualified_type_name((*conForm).contypid),
                quote_identifier(NameStr(&raw const (*conForm).conname))
            );
        }
    }

    match (*conForm).contype {
        c if c == CONSTRAINT_FOREIGN as c_char => {
            let mut val: Datum;
            let mut isnull: bool = false;
            let mut string: *const c_char;

            /* Start off the constraint definition */
            appendStringInfoString(buf.as_mut_ptr(), c"FOREIGN KEY (".as_ptr());

            /* Fetch and build referencing-column list */
            val = SysCacheGetAttrNotNull(CONSTROID, tup, Anum_pg_constraint_conkey as AttrNumber);

            /* If it is a temporal foreign key then it uses PERIOD. */
            decompile_column_index_array(
                val,
                (*conForm).conrelid,
                (*conForm).conperiod,
                buf.as_mut_ptr(),
            );

            /* add foreign relation name */
            appendStringInfo!(
                buf.as_mut_ptr(),
                ") REFERENCES %s(",
                generate_relation_name((*conForm).confrelid, NIL)
            );

            /* Fetch and build referenced-column list */
            val = SysCacheGetAttrNotNull(CONSTROID, tup, Anum_pg_constraint_confkey as AttrNumber);

            decompile_column_index_array(
                val,
                (*conForm).confrelid,
                (*conForm).conperiod,
                buf.as_mut_ptr(),
            );

            appendStringInfoChar(buf.as_mut_ptr(), b')' as c_char);

            /* Add match type */
            match (*conForm).confmatchtype {
                m if m == FKCONSTR_MATCH_FULL as c_char => {
                    string = c" MATCH FULL".as_ptr();
                }
                m if m == FKCONSTR_MATCH_PARTIAL as c_char => {
                    string = c" MATCH PARTIAL".as_ptr();
                }
                m if m == FKCONSTR_MATCH_SIMPLE as c_char => {
                    string = c"".as_ptr();
                }
                _ => {
                    elog!(
                        ERROR,
                        "unrecognized confmatchtype: %d",
                        (*conForm).confmatchtype as c_int
                    );
                    /* (the C's "keep compiler quiet" assignment is unreachable) */
                }
            }
            appendStringInfoString(buf.as_mut_ptr(), string);

            /* Add ON UPDATE and ON DELETE clauses, if needed */
            match (*conForm).confupdtype {
                a if a == FKCONSTR_ACTION_NOACTION as c_char => {
                    string = core::ptr::null(); /* suppress default */
                }
                a if a == FKCONSTR_ACTION_RESTRICT as c_char => {
                    string = c"RESTRICT".as_ptr();
                }
                a if a == FKCONSTR_ACTION_CASCADE as c_char => {
                    string = c"CASCADE".as_ptr();
                }
                a if a == FKCONSTR_ACTION_SETNULL as c_char => {
                    string = c"SET NULL".as_ptr();
                }
                a if a == FKCONSTR_ACTION_SETDEFAULT as c_char => {
                    string = c"SET DEFAULT".as_ptr();
                }
                _ => {
                    elog!(
                        ERROR,
                        "unrecognized confupdtype: %d",
                        (*conForm).confupdtype as c_int
                    );
                    /* (the C's "keep compiler quiet" assignment is unreachable) */
                }
            }
            if !string.is_null() {
                appendStringInfo!(buf.as_mut_ptr(), " ON UPDATE %s", string);
            }

            match (*conForm).confdeltype {
                a if a == FKCONSTR_ACTION_NOACTION as c_char => {
                    string = core::ptr::null(); /* suppress default */
                }
                a if a == FKCONSTR_ACTION_RESTRICT as c_char => {
                    string = c"RESTRICT".as_ptr();
                }
                a if a == FKCONSTR_ACTION_CASCADE as c_char => {
                    string = c"CASCADE".as_ptr();
                }
                a if a == FKCONSTR_ACTION_SETNULL as c_char => {
                    string = c"SET NULL".as_ptr();
                }
                a if a == FKCONSTR_ACTION_SETDEFAULT as c_char => {
                    string = c"SET DEFAULT".as_ptr();
                }
                _ => {
                    elog!(
                        ERROR,
                        "unrecognized confdeltype: %d",
                        (*conForm).confdeltype as c_int
                    );
                    /* (the C's "keep compiler quiet" assignment is unreachable) */
                }
            }
            if !string.is_null() {
                appendStringInfo!(buf.as_mut_ptr(), " ON DELETE %s", string);
            }

            /*
             * Add columns specified to SET NULL or SET DEFAULT if
             * provided.
             */
            val = SysCacheGetAttr(
                CONSTROID,
                tup,
                Anum_pg_constraint_confdelsetcols as AttrNumber,
                &raw mut isnull,
            );
            if !isnull {
                appendStringInfoString(buf.as_mut_ptr(), c" (".as_ptr());
                decompile_column_index_array(val, (*conForm).conrelid, false, buf.as_mut_ptr());
                appendStringInfoChar(buf.as_mut_ptr(), b')' as c_char);
            }
        }
        /* CONSTRAINT_PRIMARY and CONSTRAINT_UNIQUE share a case in the C */
        c if c == CONSTRAINT_PRIMARY as c_char || c == CONSTRAINT_UNIQUE as c_char => {
            let mut val: Datum;
            let indexId: Oid;
            let keyatts: c_int;
            let indtup: HeapTuple;

            /* Start off the constraint definition */
            if (*conForm).contype == CONSTRAINT_PRIMARY as c_char {
                appendStringInfoString(buf.as_mut_ptr(), c"PRIMARY KEY ".as_ptr());
            } else {
                appendStringInfoString(buf.as_mut_ptr(), c"UNIQUE ".as_ptr());
            }

            indexId = (*conForm).conindid;

            indtup = SearchSysCache1(INDEXRELID, ObjectIdGetDatum(indexId));
            if !HeapTupleIsValid(indtup) {
                elog!(ERROR, "cache lookup failed for index %u", indexId);
            }
            if (*conForm).contype == CONSTRAINT_UNIQUE as c_char
                && (*(GETSTRUCT(indtup) as Form_pg_index)).indnullsnotdistinct
            {
                appendStringInfoString(buf.as_mut_ptr(), c"NULLS NOT DISTINCT ".as_ptr());
            }

            appendStringInfoChar(buf.as_mut_ptr(), b'(' as c_char);

            /* Fetch and build target column list */
            val = SysCacheGetAttrNotNull(CONSTROID, tup, Anum_pg_constraint_conkey as AttrNumber);

            keyatts =
                decompile_column_index_array(val, (*conForm).conrelid, false, buf.as_mut_ptr());
            if (*conForm).conperiod {
                appendStringInfoString(buf.as_mut_ptr(), c" WITHOUT OVERLAPS".as_ptr());
            }

            appendStringInfoChar(buf.as_mut_ptr(), b')' as c_char);

            /* Build including column list (from pg_index.indkeys) */
            val = SysCacheGetAttrNotNull(INDEXRELID, indtup, Anum_pg_index_indnatts as AttrNumber);
            if DatumGetInt32(val) > keyatts {
                let cols: Datum;
                let mut keys: *mut Datum = null_mut();
                let mut nKeys: c_int = 0;
                let mut j: c_int;

                appendStringInfoString(buf.as_mut_ptr(), c" INCLUDE (".as_ptr());

                cols =
                    SysCacheGetAttrNotNull(INDEXRELID, indtup, Anum_pg_index_indkey as AttrNumber);

                deconstruct_array_builtin(
                    DatumGetArrayTypeP(cols),
                    INT2OID as Oid,
                    &raw mut keys,
                    null_mut(),
                    &raw mut nKeys,
                );

                j = keyatts;
                while j < nKeys {
                    let colName: *mut c_char;

                    colName = get_attname(
                        (*conForm).conrelid,
                        DatumGetInt16(*keys.offset(j as isize)),
                        false,
                    );
                    if j > keyatts {
                        appendStringInfoString(buf.as_mut_ptr(), c", ".as_ptr());
                    }
                    appendStringInfoString(buf.as_mut_ptr(), quote_identifier(colName));
                    j += 1;
                }

                appendStringInfoChar(buf.as_mut_ptr(), b')' as c_char);
            }
            ReleaseSysCache(indtup);

            /* XXX why do we only print these bits if fullCommand? */
            if fullCommand && OidIsValid(indexId) {
                let options: *mut c_char = flatten_reloptions(indexId);
                let tblspc: Oid;

                if !options.is_null() {
                    appendStringInfo!(buf.as_mut_ptr(), " WITH (%s)", options);
                    pfree(options as *mut c_void);
                }

                /*
                 * Print the tablespace, unless it's the database default.
                 * This is to help ALTER TABLE usage of this facility,
                 * which needs this behavior to recreate exact catalog
                 * state.
                 */
                tblspc = get_rel_tablespace(indexId);
                if OidIsValid(tblspc) {
                    appendStringInfo!(
                        buf.as_mut_ptr(),
                        " USING INDEX TABLESPACE %s",
                        quote_identifier(get_tablespace_name(tblspc))
                    );
                }
            }
        }
        c if c == CONSTRAINT_CHECK as c_char => {
            let val: Datum;
            let conbin: *mut c_char;
            let consrc: *mut c_char;
            let expr: *mut Node;
            let context: *mut List;

            /* Fetch constraint expression in parsetree form */
            val = SysCacheGetAttrNotNull(CONSTROID, tup, Anum_pg_constraint_conbin as AttrNumber);

            conbin = TextDatumGetCString(val);
            expr = stringToNode(conbin) as *mut Node;

            /* Set up deparsing context for Var nodes in constraint */
            if (*conForm).conrelid != InvalidOid {
                /* relation constraint */
                context = deparse_context_for(
                    get_relation_name((*conForm).conrelid),
                    (*conForm).conrelid,
                );
            } else {
                /* domain constraint --- can't have Vars */
                context = NIL;
            }

            consrc = deparse_expression_pretty(expr, context, false, false, prettyFlags, 0);

            /*
             * Now emit the constraint definition, adding NO INHERIT if
             * necessary.
             *
             * There are cases where the constraint expression will be
             * fully parenthesized and we don't need the outer parens ...
             * but there are other cases where we do need 'em.  Be
             * conservative for now.
             *
             * Note that simply checking for leading '(' and trailing ')'
             * would NOT be good enough, consider "(x > 0) AND (y > 0)".
             */
            appendStringInfo!(
                buf.as_mut_ptr(),
                "CHECK (%s)%s",
                consrc,
                if (*conForm).connoinherit {
                    c" NO INHERIT".as_ptr()
                } else {
                    c"".as_ptr()
                }
            );
        }
        c if c == CONSTRAINT_NOTNULL as c_char => {
            if (*conForm).conrelid != 0 {
                let attnum: AttrNumber;

                attnum = extractNotNullColumn(tup);

                appendStringInfo!(
                    buf.as_mut_ptr(),
                    "NOT NULL %s",
                    quote_identifier(get_attname((*conForm).conrelid, attnum, false))
                );
                if (*(GETSTRUCT(tup) as Form_pg_constraint)).connoinherit {
                    appendStringInfoString(buf.as_mut_ptr(), c" NO INHERIT".as_ptr());
                }
            } else if (*conForm).contypid != 0 {
                /* conkey is null for domain not-null constraints */
                appendStringInfoString(buf.as_mut_ptr(), c"NOT NULL".as_ptr());
            }
        }

        c if c == CONSTRAINT_TRIGGER as c_char => {
            /*
             * There isn't an ALTER TABLE syntax for creating a user-defined
             * constraint trigger, but it seems better to print something than
             * throw an error; if we throw error then this function couldn't
             * safely be applied to all rows of pg_constraint.
             */
            appendStringInfoString(buf.as_mut_ptr(), c"TRIGGER".as_ptr());
        }
        c if c == CONSTRAINT_EXCLUSION as c_char => {
            let indexOid: Oid = (*conForm).conindid;
            let val: Datum;
            let mut elems: *mut Datum = null_mut();
            let mut nElems: c_int = 0;
            let mut i: c_int;
            let operators: *mut Oid;

            /* Extract operator OIDs from the pg_constraint tuple */
            val =
                SysCacheGetAttrNotNull(CONSTROID, tup, Anum_pg_constraint_conexclop as AttrNumber);

            deconstruct_array_builtin(
                DatumGetArrayTypeP(val),
                OIDOID as Oid,
                &raw mut elems,
                null_mut(),
                &raw mut nElems,
            );

            /* int * size_t is computed in size_t */
            operators = palloc((nElems as Size).wrapping_mul(size_of::<Oid>())) as *mut Oid;
            i = 0;
            while i < nElems {
                *operators.offset(i as isize) = DatumGetObjectId(*elems.offset(i as isize));
                i += 1;
            }

            /* pg_get_indexdef_worker does the rest */
            /* suppress tablespace because pg_dump wants it that way */
            appendStringInfoString(
                buf.as_mut_ptr(),
                pg_get_indexdef_worker(
                    indexOid,
                    0,
                    operators,
                    false,
                    false,
                    false,
                    false,
                    prettyFlags,
                    false,
                ),
            );
        }
        _ => {
            elog!(
                ERROR,
                "invalid constraint type \"%c\"",
                (*conForm).contype as c_int
            );
        }
    }

    if (*conForm).condeferrable {
        appendStringInfoString(buf.as_mut_ptr(), c" DEFERRABLE".as_ptr());
    }
    if (*conForm).condeferred {
        appendStringInfoString(buf.as_mut_ptr(), c" INITIALLY DEFERRED".as_ptr());
    }

    /* Validated status is irrelevant when the constraint is NOT ENFORCED. */
    if !(*conForm).conenforced {
        appendStringInfoString(buf.as_mut_ptr(), c" NOT ENFORCED".as_ptr());
    } else if !(*conForm).convalidated {
        appendStringInfoString(buf.as_mut_ptr(), c" NOT VALID".as_ptr());
    }

    /* Cleanup */
    systable_endscan(scandesc);
    table_close(relation, AccessShareLock);

    return (*buf.as_ptr()).data;
}

/*
 * Convert an int16[] Datum into a comma-separated list of column names
 * for the indicated relation; append the list to buf.  Returns the number
 * of keys.
 */
unsafe fn decompile_column_index_array(
    column_index_array: Datum,
    relId: Oid,
    withPeriod: bool,
    buf: StringInfo,
) -> c_int {
    let mut keys: *mut Datum = null_mut();
    let mut nKeys: c_int = 0;
    let mut j: c_int;

    /* Extract data from array of int16 */
    deconstruct_array_builtin(
        DatumGetArrayTypeP(column_index_array),
        INT2OID as Oid,
        &raw mut keys,
        null_mut(),
        &raw mut nKeys,
    );

    j = 0;
    while j < nKeys {
        let colName: *mut c_char;

        colName = get_attname(relId, DatumGetInt16(*keys.offset(j as isize)), false);

        if j == 0 {
            appendStringInfoString(buf, quote_identifier(colName));
        } else {
            appendStringInfo!(
                buf,
                ", %s%s",
                if withPeriod && j == nKeys - 1 {
                    c"PERIOD ".as_ptr()
                } else {
                    c"".as_ptr()
                },
                quote_identifier(colName)
            );
        }
        j += 1;
    }

    return nKeys;
}

/* ----------
 * pg_get_expr			- Decompile an expression tree
 *
 * Input: an expression tree in nodeToString form, and a relation OID
 *
 * Output: reverse-listed expression
 *
 * Currently, the expression can only refer to a single relation, namely
 * the one specified by the second parameter.  This is sufficient for
 * partial indexes, column default expressions, etc.  We also support
 * Var-free expressions, for which the OID can be InvalidOid.
 *
 * If the OID is nonzero but not actually valid, don't throw an error,
 * just return NULL.  This is a bit questionable, but it's what we've
 * done historically, and it can help avoid unwanted failures when
 * examining catalog entries for just-deleted relations.
 *
 * We expect this function to work, or throw a reasonably clean error,
 * for any node tree that can appear in a catalog pg_node_tree column.
 * Query trees, such as those appearing in pg_rewrite.ev_action, are
 * not supported.  Nor are expressions in more than one relation, which
 * can appear in places like pg_rewrite.ev_qual.
 * ----------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_get_expr(fcinfo: FunctionCallInfo) -> Datum {
    let expr: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let relid: Oid = PG_GETARG_OID(fcinfo, 1);
    let result: *mut text;
    let prettyFlags: c_int;

    prettyFlags = PRETTYFLAG_INDENT;

    result = pg_get_expr_worker(expr, relid, prettyFlags);
    if !result.is_null() {
        return PointerGetDatum(result);
    } else {
        PG_RETURN_NULL!(fcinfo);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_get_expr_ext(fcinfo: FunctionCallInfo) -> Datum {
    let expr: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let relid: Oid = PG_GETARG_OID(fcinfo, 1);
    let pretty: bool = PG_GETARG_BOOL(fcinfo, 2);
    let result: *mut text;
    let prettyFlags: c_int;

    prettyFlags = GET_PRETTY_FLAGS(pretty);

    result = pg_get_expr_worker(expr, relid, prettyFlags);
    if !result.is_null() {
        return PointerGetDatum(result);
    } else {
        PG_RETURN_NULL!(fcinfo);
    }
}

unsafe fn pg_get_expr_worker(expr: *mut text, relid: Oid, prettyFlags: c_int) -> *mut text {
    pg_func!(pg_get_expr_worker);
    let node: *mut Node;
    let mut tst: *mut Node;
    let relids: Relids;
    let context: *mut List;
    let exprstr: *mut c_char;
    let mut rel: Relation = null_mut();
    let str: *mut c_char;

    /* Convert input pg_node_tree (really TEXT) object to C string */
    exprstr = text_to_cstring(expr);

    /* Convert expression to node tree */
    node = stringToNode(exprstr) as *mut Node;

    pfree(exprstr as *mut c_void);

    /*
     * Throw error if the input is a querytree rather than an expression tree.
     * While we could support queries here, there seems no very good reason
     * to.  In most such catalog columns, we'll see a List of Query nodes, or
     * even nested Lists, so drill down to a non-List node before checking.
     */
    tst = node;
    while !tst.is_null() && IsA(tst, T_List) {
        tst = *linitial(tst as *mut List) as *mut Node;
    }
    if !tst.is_null() && IsA(tst, T_Query) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("input is a query, not an expression")
        );
    }

    /*
     * Throw error if the expression contains Vars we won't be able to
     * deparse.
     */
    relids = pull_varnos(null_mut(), node);
    if OidIsValid(relid) {
        if !bms_is_subset(relids, bms_make_singleton(1)) {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("expression contains variables of more than one relation")
            );
        }
    } else {
        if !bms_is_empty(relids) {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("expression contains variables")
            );
        }
    }

    /*
     * Prepare deparse context if needed.  If we are deparsing with a relid,
     * we need to transiently open and lock the rel, to make sure it won't go
     * away underneath us.  (set_relation_column_names would lock it anyway,
     * so this isn't really introducing any new behavior.)
     */
    if OidIsValid(relid) {
        rel = try_relation_open(relid, AccessShareLock);
        if rel.is_null() {
            return null_mut();
        }
        context = deparse_context_for(RelationGetRelationName(rel), relid);
    } else {
        context = NIL;
    }

    /* Deparse */
    str = deparse_expression_pretty(node, context, false, false, prettyFlags, 0);

    if !rel.is_null() {
        relation_close(rel, AccessShareLock);
    }

    return string_to_text(str);
}

/* ----------
 * pg_get_userbyid		- Get a user name by roleid and
 *				  fallback to 'unknown (OID=n)'
 * ----------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_get_userbyid(fcinfo: FunctionCallInfo) -> Datum {
    let roleid: Oid = PG_GETARG_OID(fcinfo, 0);
    let result: Name;
    let roletup: HeapTuple;
    let role_rec: Form_pg_authid;

    /*
     * Allocate space for the result
     */
    result = palloc(NAMEDATALEN as Size) as Name;
    memset(NameStr(result) as *mut c_void, 0, NAMEDATALEN as usize);

    /*
     * Get the pg_authid entry and print the result
     */
    roletup = SearchSysCache1(AUTHOID, ObjectIdGetDatum(roleid));
    if HeapTupleIsValid(roletup) {
        role_rec = GETSTRUCT(roletup) as Form_pg_authid;
        *result = (*role_rec).rolname;
        ReleaseSysCache(roletup);
    } else {
        sprintf!(NameStr(result), "unknown (OID=%u)", roleid);
    }

    /* PG_RETURN_NAME() */
    return NameGetDatum(result);
}

/*
 * pg_get_serial_sequence
 *		Get the name of the sequence used by an identity or serial column,
 *		formatted suitably for passing to setval, nextval or currval.
 *		First parameter is not treated as double-quoted, second parameter
 *		is --- see documentation for reason.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_get_serial_sequence(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_get_serial_sequence);
    let tablename: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let columnname: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let tablerv: *mut RangeVar;
    let tableOid: Oid;
    let column: *mut c_char;
    let attnum: AttrNumber;
    let mut sequenceId: Oid = InvalidOid;
    let depRel: Relation;
    let mut key = MaybeUninit::<[ScanKeyData; 3]>::uninit();
    let scan: SysScanDesc;
    let mut tup: HeapTuple;

    /* Look up table name.  Can't lock it - we might not have privileges. */
    tablerv = makeRangeVarFromNameList(textToQualifiedNameList(tablename));
    tableOid = RangeVarGetRelid(tablerv, NoLock, false);

    /* Get the number of the column */
    column = text_to_cstring(columnname);

    attnum = get_attnum(tableOid, column);
    if attnum as c_int == InvalidAttrNumber {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_COLUMN),
            errmsg!(
                "column \"%s\" of relation \"%s\" does not exist",
                column,
                (*tablerv).relname
            )
        );
    }

    /* Search the dependency table for the dependent sequence */
    depRel = table_open(DependRelationId as Oid, AccessShareLock);

    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(0),
        Anum_pg_depend_refclassid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(RelationRelationId as Oid),
    );
    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(1),
        Anum_pg_depend_refobjid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(tableOid),
    );
    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(2),
        Anum_pg_depend_refobjsubid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_INT4EQ as RegProcedure,
        Int32GetDatum(attnum as int32),
    );

    scan = systable_beginscan(
        depRel,
        DependReferenceIndexId as Oid,
        true,
        null_mut(),
        3,
        key.as_mut_ptr().cast::<ScanKeyData>(),
    );

    loop {
        tup = systable_getnext(scan);
        if !HeapTupleIsValid(tup) {
            break;
        }
        let deprec: Form_pg_depend = GETSTRUCT(tup) as Form_pg_depend;

        /*
         * Look for an auto dependency (serial column) or internal dependency
         * (identity column) of a sequence on a column.  (We need the relkind
         * test because indexes can also have auto dependencies on columns.)
         */
        if (*deprec).classid == RelationRelationId as Oid
            && (*deprec).objsubid == 0
            && ((*deprec).deptype as c_int == DEPENDENCY_AUTO as c_int
                || (*deprec).deptype as c_int == DEPENDENCY_INTERNAL as c_int)
            && get_rel_relkind((*deprec).objid) as c_int == RELKIND_SEQUENCE as c_int
        {
            sequenceId = (*deprec).objid;
            break;
        }
    }

    systable_endscan(scan);
    table_close(depRel, AccessShareLock);

    if OidIsValid(sequenceId) {
        let result: *mut c_char;

        result = generate_qualified_relation_name(sequenceId);

        return PointerGetDatum(string_to_text(result));
    }

    PG_RETURN_NULL!(fcinfo);
}

/*
 * pg_get_functiondef
 *		Returns the complete "CREATE OR REPLACE FUNCTION ..." statement for
 *		the specified function.
 *
 * Note: if you change the output format of this function, be careful not
 * to break psql's rules (in \ef and \sf) for identifying the start of the
 * function body.  To wit: the function body starts on a line that begins with
 * "AS ", "BEGIN ", or "RETURN ", and no preceding line will look like that.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_get_functiondef(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_get_functiondef);
    let funcid: Oid = PG_GETARG_OID(fcinfo, 0);
    let mut buf = MaybeUninit::<StringInfoData>::uninit();
    let mut dq = MaybeUninit::<StringInfoData>::uninit();
    let proctup: HeapTuple;
    let proc_: Form_pg_proc;
    let isfunction: bool;
    let mut tmp: Datum;
    let mut isnull: bool = false;
    let prosrc: *const c_char;
    let name: *const c_char;
    let nsp: *const c_char;
    let procost: float4;
    let oldlen: c_int;

    initStringInfo(buf.as_mut_ptr());

    /* Look up the function */
    proctup = SearchSysCache1(PROCOID, ObjectIdGetDatum(funcid));
    if !HeapTupleIsValid(proctup) {
        PG_RETURN_NULL!(fcinfo);
    }

    proc_ = GETSTRUCT(proctup) as Form_pg_proc;
    name = NameStr(&raw const (*proc_).proname);

    if (*proc_).prokind == PROKIND_AGGREGATE as c_char {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!("\"%s\" is an aggregate function", name)
        );
    }

    isfunction = (*proc_).prokind != PROKIND_PROCEDURE as c_char;

    /*
     * We always qualify the function name, to ensure the right function gets
     * replaced.
     */
    nsp = get_namespace_name_or_temp((*proc_).pronamespace);
    appendStringInfo!(
        buf.as_mut_ptr(),
        "CREATE OR REPLACE %s %s(",
        if isfunction {
            c"FUNCTION".as_ptr()
        } else {
            c"PROCEDURE".as_ptr()
        },
        quote_qualified_identifier(nsp, name)
    );
    let _ = print_function_arguments(buf.as_mut_ptr(), proctup, false, true);
    appendStringInfoString(buf.as_mut_ptr(), c")\n".as_ptr());
    if isfunction {
        appendStringInfoString(buf.as_mut_ptr(), c" RETURNS ".as_ptr());
        print_function_rettype(buf.as_mut_ptr(), proctup);
        appendStringInfoChar(buf.as_mut_ptr(), b'\n' as c_char);
    }

    print_function_trftypes(buf.as_mut_ptr(), proctup);

    appendStringInfo!(
        buf.as_mut_ptr(),
        " LANGUAGE %s\n",
        quote_identifier(get_language_name((*proc_).prolang, false))
    );

    /* Emit some miscellaneous options on one line */
    oldlen = (*buf.as_ptr()).len;

    if (*proc_).prokind == PROKIND_WINDOW as c_char {
        appendStringInfoString(buf.as_mut_ptr(), c" WINDOW".as_ptr());
    }
    match (*proc_).provolatile {
        v if v == PROVOLATILE_IMMUTABLE as c_char => {
            appendStringInfoString(buf.as_mut_ptr(), c" IMMUTABLE".as_ptr());
        }
        v if v == PROVOLATILE_STABLE as c_char => {
            appendStringInfoString(buf.as_mut_ptr(), c" STABLE".as_ptr());
        }
        v if v == PROVOLATILE_VOLATILE as c_char => {}
        _ => {}
    }

    match (*proc_).proparallel {
        p if p == PROPARALLEL_SAFE as c_char => {
            appendStringInfoString(buf.as_mut_ptr(), c" PARALLEL SAFE".as_ptr());
        }
        p if p == PROPARALLEL_RESTRICTED as c_char => {
            appendStringInfoString(buf.as_mut_ptr(), c" PARALLEL RESTRICTED".as_ptr());
        }
        p if p == PROPARALLEL_UNSAFE as c_char => {}
        _ => {}
    }

    if (*proc_).proisstrict {
        appendStringInfoString(buf.as_mut_ptr(), c" STRICT".as_ptr());
    }
    if (*proc_).prosecdef {
        appendStringInfoString(buf.as_mut_ptr(), c" SECURITY DEFINER".as_ptr());
    }
    if (*proc_).proleakproof {
        appendStringInfoString(buf.as_mut_ptr(), c" LEAKPROOF".as_ptr());
    }

    /* This code for the default cost and rows should match functioncmds.c */
    if (*proc_).prolang == INTERNALlanguageId as Oid || (*proc_).prolang == ClanguageId as Oid {
        procost = 1.0;
    } else {
        procost = 100.0;
    }
    if (*proc_).procost != procost {
        appendStringInfo!(buf.as_mut_ptr(), " COST %g", (*proc_).procost as f64);
    }

    if (*proc_).prorows > 0.0 && (*proc_).prorows != 1000.0 {
        appendStringInfo!(buf.as_mut_ptr(), " ROWS %g", (*proc_).prorows as f64);
    }

    if (*proc_).prosupport != 0 {
        let mut argtypes: [Oid; 1] = [0; 1];

        /*
         * We should qualify the support function's name if it wouldn't be
         * resolved by lookup in the current search path.
         */
        argtypes[0] = INTERNALOID as Oid;
        appendStringInfo!(
            buf.as_mut_ptr(),
            " SUPPORT %s",
            generate_function_name(
                (*proc_).prosupport,
                1,
                NIL,
                argtypes.as_mut_ptr(),
                false,
                null_mut(),
                false
            )
        );
    }

    if oldlen != (*buf.as_ptr()).len {
        appendStringInfoChar(buf.as_mut_ptr(), b'\n' as c_char);
    }

    /* Emit any proconfig options, one per line */
    tmp = SysCacheGetAttr(
        PROCOID,
        proctup,
        Anum_pg_proc_proconfig as AttrNumber,
        &raw mut isnull,
    );
    if !isnull {
        let a: *mut ArrayType = DatumGetArrayTypeP(tmp);
        let mut i: c_int;

        Assert!(ARR_ELEMTYPE(a) == TEXTOID as Oid);
        Assert!(ARR_NDIM(a) == 1);
        Assert!(*ARR_LBOUND(a).offset(0) == 1);

        i = 1;
        while i <= *ARR_DIMS(a).offset(0) {
            let d: Datum;

            d = array_ref(
                a,
                1,
                &raw mut i,
                -1,                     /* varlenarray */
                -1,                     /* TEXT's typlen */
                false,                  /* TEXT's typbyval */
                TYPALIGN_INT as c_char, /* TEXT's typalign */
                &raw mut isnull,
            );
            if !isnull {
                let configitem: *mut c_char = TextDatumGetCString(d);
                let mut pos: *mut c_char;

                pos = strchr(configitem, b'=' as c_int);
                if pos.is_null() {
                    i += 1;
                    continue;
                }
                *pos = 0;
                pos = pos.offset(1);

                appendStringInfo!(
                    buf.as_mut_ptr(),
                    " SET %s TO ",
                    quote_identifier(configitem)
                );

                /*
                 * Variables that are marked GUC_LIST_QUOTE were already fully
                 * quoted by flatten_set_variable_args() before they were put
                 * into the proconfig array.  However, because the quoting
                 * rules used there aren't exactly like SQL's, we have to
                 * break the list value apart and then quote the elements as
                 * string literals.  (The elements may be double-quoted as-is,
                 * but we can't just feed them to the SQL parser; it would do
                 * the wrong thing with elements that are zero-length or
                 * longer than NAMEDATALEN.)  Also, we need a special case for
                 * empty lists.
                 *
                 * Variables that are not so marked should just be emitted as
                 * simple string literals.  If the variable is not known to
                 * guc.c, we'll do that; this makes it unsafe to use
                 * GUC_LIST_QUOTE for extension variables.
                 */
                if (GetConfigOptionFlags(configitem, true) & GUC_LIST_QUOTE) != 0 {
                    let mut namelist: *mut List = NIL;
                    let mut lc: *mut ListCell;

                    /* Parse string into list of identifiers */
                    if !SplitGUCList(pos, b',' as c_char, &raw mut namelist) {
                        /* this shouldn't fail really */
                        elog!(ERROR, "invalid list syntax in proconfig item");
                    }
                    /* Special case: represent an empty list as NULL */
                    if namelist == NIL {
                        appendStringInfoString(buf.as_mut_ptr(), c"NULL".as_ptr());
                    }
                    foreach!(lc, namelist, {
                        let curname: *mut c_char = *lfirst(lc) as *mut c_char;

                        simple_quote_literal(buf.as_mut_ptr(), curname);
                        if !lnext(namelist, lc).is_null() {
                            appendStringInfoString(buf.as_mut_ptr(), c", ".as_ptr());
                        }
                    });
                } else {
                    simple_quote_literal(buf.as_mut_ptr(), pos);
                }
                appendStringInfoChar(buf.as_mut_ptr(), b'\n' as c_char);
            }
            i += 1;
        }
    }

    /* And finally the function definition ... */
    let _ = SysCacheGetAttr(
        PROCOID,
        proctup,
        Anum_pg_proc_prosqlbody as AttrNumber,
        &raw mut isnull,
    );
    if (*proc_).prolang == SQLlanguageId as Oid && !isnull {
        print_function_sqlbody(buf.as_mut_ptr(), proctup);
    } else {
        appendStringInfoString(buf.as_mut_ptr(), c"AS ".as_ptr());

        tmp = SysCacheGetAttr(
            PROCOID,
            proctup,
            Anum_pg_proc_probin as AttrNumber,
            &raw mut isnull,
        );
        if !isnull {
            simple_quote_literal(buf.as_mut_ptr(), TextDatumGetCString(tmp));
            appendStringInfoString(buf.as_mut_ptr(), c", ".as_ptr()); /* assume prosrc isn't null */
        }

        tmp = SysCacheGetAttrNotNull(PROCOID, proctup, Anum_pg_proc_prosrc as AttrNumber);
        prosrc = TextDatumGetCString(tmp);

        /*
         * We always use dollar quoting.  Figure out a suitable delimiter.
         *
         * Since the user is likely to be editing the function body string, we
         * shouldn't use a short delimiter that he might easily create a
         * conflict with.  Hence prefer "$function$"/"$procedure$", but extend
         * if needed.
         */
        initStringInfo(dq.as_mut_ptr());
        appendStringInfoChar(dq.as_mut_ptr(), b'$' as c_char);
        appendStringInfoString(
            dq.as_mut_ptr(),
            if isfunction {
                c"function".as_ptr()
            } else {
                c"procedure".as_ptr()
            },
        );
        while !strstr(prosrc, (*dq.as_ptr()).data).is_null() {
            appendStringInfoChar(dq.as_mut_ptr(), b'x' as c_char);
        }
        appendStringInfoChar(dq.as_mut_ptr(), b'$' as c_char);

        appendBinaryStringInfo(
            buf.as_mut_ptr(),
            (*dq.as_ptr()).data as *const c_void,
            (*dq.as_ptr()).len,
        );
        appendStringInfoString(buf.as_mut_ptr(), prosrc);
        appendBinaryStringInfo(
            buf.as_mut_ptr(),
            (*dq.as_ptr()).data as *const c_void,
            (*dq.as_ptr()).len,
        );
    }

    appendStringInfoChar(buf.as_mut_ptr(), b'\n' as c_char);

    ReleaseSysCache(proctup);

    return PointerGetDatum(string_to_text((*buf.as_ptr()).data));
}

/*
 * pg_get_function_arguments
 *		Get a nicely-formatted list of arguments for a function.
 *		This is everything that would go between the parentheses in
 *		CREATE FUNCTION.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_get_function_arguments(fcinfo: FunctionCallInfo) -> Datum {
    let funcid: Oid = PG_GETARG_OID(fcinfo, 0);
    let mut buf = MaybeUninit::<StringInfoData>::uninit();
    let proctup: HeapTuple;

    proctup = SearchSysCache1(PROCOID, ObjectIdGetDatum(funcid));
    if !HeapTupleIsValid(proctup) {
        PG_RETURN_NULL!(fcinfo);
    }

    initStringInfo(buf.as_mut_ptr());

    let _ = print_function_arguments(buf.as_mut_ptr(), proctup, false, true);

    ReleaseSysCache(proctup);

    return PointerGetDatum(string_to_text((*buf.as_ptr()).data));
}

/*
 * pg_get_function_identity_arguments
 *		Get a formatted list of arguments for a function.
 *		This is everything that would go between the parentheses in
 *		ALTER FUNCTION, etc.  In particular, don't print defaults.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_get_function_identity_arguments(fcinfo: FunctionCallInfo) -> Datum {
    let funcid: Oid = PG_GETARG_OID(fcinfo, 0);
    let mut buf = MaybeUninit::<StringInfoData>::uninit();
    let proctup: HeapTuple;

    proctup = SearchSysCache1(PROCOID, ObjectIdGetDatum(funcid));
    if !HeapTupleIsValid(proctup) {
        PG_RETURN_NULL!(fcinfo);
    }

    initStringInfo(buf.as_mut_ptr());

    let _ = print_function_arguments(buf.as_mut_ptr(), proctup, false, false);

    ReleaseSysCache(proctup);

    return PointerGetDatum(string_to_text((*buf.as_ptr()).data));
}

/*
 * pg_get_function_result
 *		Get a nicely-formatted version of the result type of a function.
 *		This is what would appear after RETURNS in CREATE FUNCTION.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_get_function_result(fcinfo: FunctionCallInfo) -> Datum {
    let funcid: Oid = PG_GETARG_OID(fcinfo, 0);
    let mut buf = MaybeUninit::<StringInfoData>::uninit();
    let proctup: HeapTuple;

    proctup = SearchSysCache1(PROCOID, ObjectIdGetDatum(funcid));
    if !HeapTupleIsValid(proctup) {
        PG_RETURN_NULL!(fcinfo);
    }

    if (*(GETSTRUCT(proctup) as Form_pg_proc)).prokind == PROKIND_PROCEDURE as c_char {
        ReleaseSysCache(proctup);
        PG_RETURN_NULL!(fcinfo);
    }

    initStringInfo(buf.as_mut_ptr());

    print_function_rettype(buf.as_mut_ptr(), proctup);

    ReleaseSysCache(proctup);

    return PointerGetDatum(string_to_text((*buf.as_ptr()).data));
}

/*
 * Guts of pg_get_function_result: append the function's return type
 * to the specified buffer.
 */
unsafe fn print_function_rettype(buf: StringInfo, proctup: HeapTuple) {
    let proc_: Form_pg_proc = GETSTRUCT(proctup) as Form_pg_proc;
    let mut ntabargs: c_int = 0;
    let mut rbuf = MaybeUninit::<StringInfoData>::uninit();

    initStringInfo(rbuf.as_mut_ptr());

    if (*proc_).proretset {
        /* It might be a table function; try to print the arguments */
        appendStringInfoString(rbuf.as_mut_ptr(), c"TABLE(".as_ptr());
        ntabargs = print_function_arguments(rbuf.as_mut_ptr(), proctup, true, false);
        if ntabargs > 0 {
            appendStringInfoChar(rbuf.as_mut_ptr(), b')' as c_char);
        } else {
            resetStringInfo(rbuf.as_mut_ptr());
        }
    }

    if ntabargs == 0 {
        /* Not a table function, so do the normal thing */
        if (*proc_).proretset {
            appendStringInfoString(rbuf.as_mut_ptr(), c"SETOF ".as_ptr());
        }
        appendStringInfoString(rbuf.as_mut_ptr(), format_type_be((*proc_).prorettype));
    }

    appendBinaryStringInfo(
        buf,
        (*rbuf.as_ptr()).data as *const c_void,
        (*rbuf.as_ptr()).len,
    );
}

/*
 * Common code for pg_get_function_arguments and pg_get_function_result:
 * append the desired subset of arguments to buf.  We print only TABLE
 * arguments when print_table_args is true, and all the others when it's false.
 * We print argument defaults only if print_defaults is true.
 * Function return value is the number of arguments printed.
 */
unsafe fn print_function_arguments(
    buf: StringInfo,
    proctup: HeapTuple,
    print_table_args: bool,
    mut print_defaults: bool,
) -> c_int {
    pg_func!(print_function_arguments);
    let proc_: Form_pg_proc = GETSTRUCT(proctup) as Form_pg_proc;
    let numargs: c_int;
    let mut argtypes: *mut Oid = null_mut();
    let mut argnames: *mut *mut c_char = null_mut();
    let mut argmodes: *mut c_char = null_mut();
    let mut insertorderbyat: c_int = -1;
    let mut argsprinted: c_int;
    let mut inputargno: c_int;
    let mut nlackdefaults: c_int;
    let mut argdefaults: *mut List = NIL;
    let mut nextargdefault: *mut ListCell = null_mut();
    let mut i: c_int;

    numargs = get_func_arg_info(
        proctup,
        &raw mut argtypes,
        &raw mut argnames,
        &raw mut argmodes,
    );

    nlackdefaults = numargs;
    if print_defaults && (*proc_).pronargdefaults > 0 {
        let proargdefaults: Datum;
        let mut isnull: bool = false;

        proargdefaults = SysCacheGetAttr(
            PROCOID,
            proctup,
            Anum_pg_proc_proargdefaults as AttrNumber,
            &raw mut isnull,
        );
        if !isnull {
            let str: *mut c_char;

            str = TextDatumGetCString(proargdefaults);
            argdefaults = castNode::<List, c_void>(T_List, stringToNode(str));
            pfree(str as *mut c_void);
            nextargdefault = list_head(argdefaults);
            /* nlackdefaults counts only *input* arguments lacking defaults */
            nlackdefaults = (*proc_).pronargs as c_int - list_length(argdefaults);
        }
    }

    /* Check for special treatment of ordered-set aggregates */
    if (*proc_).prokind == PROKIND_AGGREGATE as c_char {
        let aggtup: HeapTuple;
        let agg: Form_pg_aggregate;

        aggtup = SearchSysCache1(AGGFNOID, ObjectIdGetDatum((*proc_).oid));
        if !HeapTupleIsValid(aggtup) {
            elog!(ERROR, "cache lookup failed for aggregate %u", (*proc_).oid);
        }
        agg = GETSTRUCT(aggtup) as Form_pg_aggregate;
        if AGGKIND_IS_ORDERED_SET((*agg).aggkind) {
            insertorderbyat = (*agg).aggnumdirectargs as c_int;
        }
        ReleaseSysCache(aggtup);
    }

    argsprinted = 0;
    inputargno = 0;
    i = 0;
    while i < numargs {
        let argtype: Oid = *argtypes.offset(i as isize);
        let argname: *mut c_char = if !argnames.is_null() {
            *argnames.offset(i as isize)
        } else {
            null_mut()
        };
        let argmode: c_char = if !argmodes.is_null() {
            *argmodes.offset(i as isize)
        } else {
            PROARGMODE_IN as c_char
        };
        let modename: *const c_char;
        let isinput: bool;

        match argmode {
            m if m == PROARGMODE_IN as c_char => {
                /*
                 * For procedures, explicitly mark all argument modes, so as
                 * to avoid ambiguity with the SQL syntax for DROP PROCEDURE.
                 */
                if (*proc_).prokind == PROKIND_PROCEDURE as c_char {
                    modename = c"IN ".as_ptr();
                } else {
                    modename = c"".as_ptr();
                }
                isinput = true;
            }
            m if m == PROARGMODE_INOUT as c_char => {
                modename = c"INOUT ".as_ptr();
                isinput = true;
            }
            m if m == PROARGMODE_OUT as c_char => {
                modename = c"OUT ".as_ptr();
                isinput = false;
            }
            m if m == PROARGMODE_VARIADIC as c_char => {
                modename = c"VARIADIC ".as_ptr();
                isinput = true;
            }
            m if m == PROARGMODE_TABLE as c_char => {
                modename = c"".as_ptr();
                isinput = false;
            }
            _ => {
                elog!(ERROR, "invalid parameter mode '%c'", argmode as c_int);
                /* (the C's "keep compiler quiet" assignments are unreachable) */
            }
        }
        if isinput {
            inputargno += 1; /* this is a 1-based counter */
        }

        if print_table_args != (argmode == PROARGMODE_TABLE as c_char) {
            i += 1;
            continue;
        }

        if argsprinted == insertorderbyat {
            if argsprinted != 0 {
                appendStringInfoChar(buf, b' ' as c_char);
            }
            appendStringInfoString(buf, c"ORDER BY ".as_ptr());
        } else if argsprinted != 0 {
            appendStringInfoString(buf, c", ".as_ptr());
        }

        appendStringInfoString(buf, modename);
        if !argname.is_null() && *argname.offset(0) != 0 {
            appendStringInfo!(buf, "%s ", quote_identifier(argname));
        }
        appendStringInfoString(buf, format_type_be(argtype));
        if print_defaults && isinput && inputargno > nlackdefaults {
            let expr: *mut Node;

            Assert!(!nextargdefault.is_null());
            expr = *lfirst(nextargdefault) as *mut Node;
            nextargdefault = lnext(argdefaults, nextargdefault);

            appendStringInfo!(
                buf,
                " DEFAULT %s",
                deparse_expression(expr, NIL, false, false)
            );
        }
        argsprinted += 1;

        /* nasty hack: print the last arg twice for variadic ordered-set agg */
        if argsprinted == insertorderbyat && i == numargs - 1 {
            i -= 1;
            /* aggs shouldn't have defaults anyway, but just to be sure ... */
            print_defaults = false;
        }
        i += 1;
    }

    return argsprinted;
}

unsafe fn is_input_argument(nth: c_int, argmodes: *const c_char) -> bool {
    return argmodes.is_null()
        || *argmodes.offset(nth as isize) == PROARGMODE_IN as c_char
        || *argmodes.offset(nth as isize) == PROARGMODE_INOUT as c_char
        || *argmodes.offset(nth as isize) == PROARGMODE_VARIADIC as c_char;
}

/*
 * Append used transformed types to specified buffer
 */
unsafe fn print_function_trftypes(buf: StringInfo, proctup: HeapTuple) {
    let mut trftypes: *mut Oid = null_mut();
    let ntypes: c_int;

    ntypes = get_func_trftypes(proctup, &raw mut trftypes);
    if ntypes > 0 {
        let mut i: c_int;

        appendStringInfoString(buf, c" TRANSFORM ".as_ptr());
        i = 0;
        while i < ntypes {
            if i != 0 {
                appendStringInfoString(buf, c", ".as_ptr());
            }
            appendStringInfo!(
                buf,
                "FOR TYPE %s",
                format_type_be(*trftypes.offset(i as isize))
            );
            i += 1;
        }
        appendStringInfoChar(buf, b'\n' as c_char);
    }
}

/*
 * Get textual representation of a function argument's default value.  The
 * second argument of this function is the argument number among all arguments
 * (i.e. proallargtypes, *not* proargtypes), starting with 1, because that's
 * how information_schema.sql uses it.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_get_function_arg_default(fcinfo: FunctionCallInfo) -> Datum {
    let funcid: Oid = PG_GETARG_OID(fcinfo, 0);
    let nth_arg: int32 = PG_GETARG_INT32(fcinfo, 1);
    let proctup: HeapTuple;
    let proc_: Form_pg_proc;
    let numargs: c_int;
    let mut argtypes: *mut Oid = null_mut();
    let mut argnames: *mut *mut c_char = null_mut();
    let mut argmodes: *mut c_char = null_mut();
    let mut i: c_int;
    let argdefaults: *mut List;
    let node: *mut Node;
    let mut str: *mut c_char;
    let mut nth_inputarg: c_int;
    let proargdefaults: Datum;
    let mut isnull: bool = false;
    let nth_default: c_int;

    proctup = SearchSysCache1(PROCOID, ObjectIdGetDatum(funcid));
    if !HeapTupleIsValid(proctup) {
        PG_RETURN_NULL!(fcinfo);
    }

    numargs = get_func_arg_info(
        proctup,
        &raw mut argtypes,
        &raw mut argnames,
        &raw mut argmodes,
    );
    if nth_arg < 1 || nth_arg > numargs || !is_input_argument(nth_arg - 1, argmodes) {
        ReleaseSysCache(proctup);
        PG_RETURN_NULL!(fcinfo);
    }

    nth_inputarg = 0;
    i = 0;
    while i < nth_arg {
        if is_input_argument(i, argmodes) {
            nth_inputarg += 1;
        }
        i += 1;
    }

    proargdefaults = SysCacheGetAttr(
        PROCOID,
        proctup,
        Anum_pg_proc_proargdefaults as AttrNumber,
        &raw mut isnull,
    );
    if isnull {
        ReleaseSysCache(proctup);
        PG_RETURN_NULL!(fcinfo);
    }

    str = TextDatumGetCString(proargdefaults);
    argdefaults = castNode::<List, c_void>(T_List, stringToNode(str));
    pfree(str as *mut c_void);

    proc_ = GETSTRUCT(proctup) as Form_pg_proc;

    /*
     * Calculate index into proargdefaults: proargdefaults corresponds to the
     * last N input arguments, where N = pronargdefaults.
     */
    nth_default =
        nth_inputarg - 1 - ((*proc_).pronargs as c_int - (*proc_).pronargdefaults as c_int);

    if nth_default < 0 || nth_default >= list_length(argdefaults) {
        ReleaseSysCache(proctup);
        PG_RETURN_NULL!(fcinfo);
    }
    node = list_nth(argdefaults, nth_default) as *mut Node;
    str = deparse_expression(node, NIL, false, false);

    ReleaseSysCache(proctup);

    return PointerGetDatum(string_to_text(str));
}

unsafe fn print_function_sqlbody(buf: StringInfo, proctup: HeapTuple) {
    let mut proargnames: Datum;
    let mut proargmodes: Datum;
    let mut isNull: bool = false;
    let mut dpns = MaybeUninit::<deparse_namespace>::uninit();
    let tmp: Datum;
    let n: *mut Node;

    /* deparse_namespace dpns = {0}; */
    memset(
        dpns.as_mut_ptr() as *mut c_void,
        0,
        size_of::<deparse_namespace>(),
    );

    (*dpns.as_mut_ptr()).funcname = pstrdup(NameStr(
        &raw const (*(GETSTRUCT(proctup) as Form_pg_proc)).proname,
    ));

    proargnames = SysCacheGetAttr(
        PROCOID,
        proctup,
        Anum_pg_proc_proargnames as AttrNumber,
        &raw mut isNull,
    );
    if isNull {
        proargnames = PointerGetDatum(null_mut::<c_void>()); /* just to be sure */
    }

    proargmodes = SysCacheGetAttr(
        PROCOID,
        proctup,
        Anum_pg_proc_proargmodes as AttrNumber,
        &raw mut isNull,
    );
    if isNull {
        proargmodes = PointerGetDatum(null_mut::<c_void>()); /* just to be sure */
    }

    (*dpns.as_mut_ptr()).numargs = get_func_input_arg_names(
        proargnames,
        proargmodes,
        &raw mut (*dpns.as_mut_ptr()).argnames,
    );

    tmp = SysCacheGetAttrNotNull(PROCOID, proctup, Anum_pg_proc_prosqlbody as AttrNumber);
    n = stringToNode(TextDatumGetCString(tmp)) as *mut Node;

    if IsA(n, T_List) {
        let stmts: *mut List;
        let mut lc: *mut ListCell;

        stmts = *linitial(castNode::<List, Node>(T_List, n)) as *mut List;

        appendStringInfoString(buf, c"BEGIN ATOMIC\n".as_ptr());

        foreach!(lc, stmts, {
            let query: *mut Query = lfirst_node::<Query>(T_Query, lc);

            /* It seems advisable to get at least AccessShareLock on rels */
            AcquireRewriteLocks(query, false, false);
            get_query_def(
                query,
                buf,
                list_make1(dpns.as_mut_ptr()),
                null_mut(),
                false,
                PRETTYFLAG_INDENT,
                WRAP_COLUMN_DEFAULT,
                1,
            );
            appendStringInfoChar(buf, b';' as c_char);
            appendStringInfoChar(buf, b'\n' as c_char);
        });

        appendStringInfoString(buf, c"END".as_ptr());
    } else {
        let query: *mut Query = castNode::<Query, Node>(T_Query, n);

        /* It seems advisable to get at least AccessShareLock on rels */
        AcquireRewriteLocks(query, false, false);
        get_query_def(
            query,
            buf,
            list_make1(dpns.as_mut_ptr()),
            null_mut(),
            false,
            0,
            WRAP_COLUMN_DEFAULT,
            0,
        );
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_get_function_sqlbody(fcinfo: FunctionCallInfo) -> Datum {
    let funcid: Oid = PG_GETARG_OID(fcinfo, 0);
    let mut buf = MaybeUninit::<StringInfoData>::uninit();
    let proctup: HeapTuple;
    let mut isnull: bool = false;

    initStringInfo(buf.as_mut_ptr());

    /* Look up the function */
    proctup = SearchSysCache1(PROCOID, ObjectIdGetDatum(funcid));
    if !HeapTupleIsValid(proctup) {
        PG_RETURN_NULL!(fcinfo);
    }

    let _ = SysCacheGetAttr(
        PROCOID,
        proctup,
        Anum_pg_proc_prosqlbody as AttrNumber,
        &raw mut isnull,
    );
    if isnull {
        ReleaseSysCache(proctup);
        PG_RETURN_NULL!(fcinfo);
    }

    print_function_sqlbody(buf.as_mut_ptr(), proctup);

    ReleaseSysCache(proctup);

    return PointerGetDatum(cstring_to_text_with_len(
        (*buf.as_ptr()).data,
        (*buf.as_ptr()).len,
    ));
}

/*
 * deparse_expression			- General utility for deparsing expressions
 *
 * calls deparse_expression_pretty with all prettyPrinting disabled
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn deparse_expression(
    expr: *mut Node,
    dpcontext: *mut List,
    forceprefix: bool,
    showimplicit: bool,
) -> *mut c_char {
    return deparse_expression_pretty(expr, dpcontext, forceprefix, showimplicit, 0, 0);
}

/* ----------
 * deparse_expression_pretty	- General utility for deparsing expressions
 *
 * expr is the node tree to be deparsed.  It must be a transformed expression
 * tree (ie, not the raw output of gram.y).
 *
 * dpcontext is a list of deparse_namespace nodes representing the context
 * for interpreting Vars in the node tree.  It can be NIL if no Vars are
 * expected.
 *
 * forceprefix is true to force all Vars to be prefixed with their table names.
 *
 * showimplicit is true to force all implicit casts to be shown explicitly.
 *
 * Tries to pretty up the output according to prettyFlags and startIndent.
 *
 * The result is a palloc'd string.
 * ----------
 */
unsafe fn deparse_expression_pretty(
    expr: *mut Node,
    dpcontext: *mut List,
    forceprefix: bool,
    showimplicit: bool,
    prettyFlags: c_int,
    startIndent: c_int,
) -> *mut c_char {
    let mut buf = MaybeUninit::<StringInfoData>::uninit();
    let mut context = MaybeUninit::<deparse_context>::uninit();

    initStringInfo(buf.as_mut_ptr());
    (*context.as_mut_ptr()).buf = buf.as_mut_ptr();
    (*context.as_mut_ptr()).namespaces = dpcontext;
    (*context.as_mut_ptr()).resultDesc = null_mut();
    (*context.as_mut_ptr()).targetList = NIL;
    (*context.as_mut_ptr()).windowClause = NIL;
    (*context.as_mut_ptr()).varprefix = forceprefix;
    (*context.as_mut_ptr()).prettyFlags = prettyFlags;
    (*context.as_mut_ptr()).wrapColumn = WRAP_COLUMN_DEFAULT;
    (*context.as_mut_ptr()).indentLevel = startIndent;
    (*context.as_mut_ptr()).colNamesVisible = true;
    (*context.as_mut_ptr()).inGroupBy = false;
    (*context.as_mut_ptr()).varInOrderBy = false;
    (*context.as_mut_ptr()).appendparents = null_mut();

    get_rule_expr(expr, context.as_mut_ptr(), showimplicit);

    return (*buf.as_ptr()).data;
}

/* ----------
 * deparse_context_for			- Build deparse context for a single relation
 *
 * Given the reference name (alias) and OID of a relation, build deparsing
 * context for an expression referencing only that relation (as varno 1,
 * varlevelsup 0).  This is sufficient for many uses of deparse_expression.
 * ----------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn deparse_context_for(aliasname: *const c_char, relid: Oid) -> *mut List {
    let dpns: *mut deparse_namespace;
    let rte: *mut RangeTblEntry;

    dpns = palloc0_object::<deparse_namespace>();

    /* Build a minimal RTE for the rel */
    rte = makeNode::<RangeTblEntry>(T_RangeTblEntry);
    (*rte).rtekind = RTE_RELATION;
    (*rte).relid = relid;
    (*rte).relkind = RELKIND_RELATION as c_char; /* no need for exactness here */
    (*rte).rellockmode = AccessShareLock;
    (*rte).alias = makeAlias(aliasname, NIL);
    (*rte).eref = (*rte).alias;
    (*rte).lateral = false;
    (*rte).inh = false;
    (*rte).inFromCl = true;

    /* Build one-element rtable */
    (*dpns).rtable = list_make1(rte);
    (*dpns).subplans = NIL;
    (*dpns).ctes = NIL;
    (*dpns).appendrels = null_mut();
    set_rtable_names(dpns, NIL, null_mut());
    set_simple_column_names(dpns);

    /* Return a one-deep namespace stack */
    return list_make1(dpns);
}

/*
 * deparse_context_for_plan_tree - Build deparse context for a Plan tree
 *
 * When deparsing an expression in a Plan tree, we use the plan's rangetable
 * to resolve names of simple Vars.  The initialization of column names for
 * this is rather expensive if the rangetable is large, and it'll be the same
 * for every expression in the Plan tree; so we do it just once and re-use
 * the result of this function for each expression.  (Note that the result
 * is not usable until set_deparse_context_plan() is applied to it.)
 *
 * In addition to the PlannedStmt, pass the per-RTE alias names
 * assigned by a previous call to select_rtable_names_for_explain.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn deparse_context_for_plan_tree(
    pstmt: *mut PlannedStmt,
    rtable_names: *mut List,
) -> *mut List {
    let dpns: *mut deparse_namespace;

    dpns = palloc0_object::<deparse_namespace>();

    /* Initialize fields that stay the same across the whole plan tree */
    (*dpns).rtable = (*pstmt).rtable;
    (*dpns).rtable_names = rtable_names;
    (*dpns).subplans = (*pstmt).subplans;
    (*dpns).ctes = NIL;
    if !(*pstmt).appendRelations.is_null() {
        /* Set up the array, indexed by child relid */
        let ntables: c_int = list_length((*dpns).rtable);
        let mut lc: *mut ListCell;

        /* (ntables + 1) is an int, multiplied in size_t */
        (*dpns).appendrels =
            palloc0(((ntables + 1) as Size).wrapping_mul(size_of::<*mut AppendRelInfo>()))
                as *mut *mut AppendRelInfo;
        foreach!(lc, (*pstmt).appendRelations, {
            let appinfo: *mut AppendRelInfo = lfirst_node::<AppendRelInfo>(T_AppendRelInfo, lc);
            let crelid: Index = (*appinfo).child_relid;

            Assert!(crelid > 0 && crelid <= ntables as Index);
            Assert!((*(*dpns).appendrels.offset(crelid as isize)).is_null());
            *(*dpns).appendrels.offset(crelid as isize) = appinfo;
        });
    } else {
        (*dpns).appendrels = null_mut(); /* don't need it */
    }

    /*
     * Set up column name aliases, ignoring any join RTEs; they don't matter
     * because plan trees don't contain any join alias Vars.
     */
    set_simple_column_names(dpns);

    /* Return a one-deep namespace stack */
    return list_make1(dpns);
}

/*
 * set_deparse_context_plan - Specify Plan node containing expression
 *
 * When deparsing an expression in a Plan tree, we might have to resolve
 * OUTER_VAR, INNER_VAR, or INDEX_VAR references.  To do this, the caller must
 * provide the parent Plan node.  Then OUTER_VAR and INNER_VAR references
 * can be resolved by drilling down into the left and right child plans.
 * Similarly, INDEX_VAR references can be resolved by reference to the
 * indextlist given in a parent IndexOnlyScan node, or to the scan tlist in
 * ForeignScan and CustomScan nodes.  (Note that we don't currently support
 * deparsing of indexquals in regular IndexScan or BitmapIndexScan nodes;
 * for those, we can only deparse the indexqualorig fields, which won't
 * contain INDEX_VAR Vars.)
 *
 * The ancestors list is a list of the Plan's parent Plan and SubPlan nodes,
 * the most-closely-nested first.  This is needed to resolve PARAM_EXEC
 * Params.  Note we assume that all the Plan nodes share the same rtable.
 *
 * For a ModifyTable plan, we might also need to resolve references to OLD/NEW
 * variables in the RETURNING list, so we copy the alias names of the OLD and
 * NEW rows from the ModifyTable plan node.
 *
 * Once this function has been called, deparse_expression() can be called on
 * subsidiary expression(s) of the specified Plan node.  To deparse
 * expressions of a different Plan node in the same Plan tree, re-call this
 * function to identify the new parent Plan node.
 *
 * The result is the same List passed in; this is a notational convenience.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn set_deparse_context_plan(
    dpcontext: *mut List,
    plan: *mut Plan,
    ancestors: *mut List,
) -> *mut List {
    let dpns: *mut deparse_namespace;

    /* Should always have one-entry namespace list for Plan deparsing */
    Assert!(list_length(dpcontext) == 1);
    dpns = *linitial(dpcontext) as *mut deparse_namespace;

    /* Set our attention on the specific plan node passed in */
    (*dpns).ancestors = ancestors;
    set_deparse_plan(dpns, plan);

    return dpcontext;
}

/*
 * select_rtable_names_for_explain	- Select RTE aliases for EXPLAIN
 *
 * Determine the relation aliases we'll use during an EXPLAIN operation.
 * This is just a frontend to set_rtable_names.  We have to expose the aliases
 * to EXPLAIN because EXPLAIN needs to know the right alias names to print.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn select_rtable_names_for_explain(
    rtable: *mut List,
    rels_used: *mut Bitmapset,
) -> *mut List {
    let mut dpns = MaybeUninit::<deparse_namespace>::uninit();

    memset(
        dpns.as_mut_ptr() as *mut c_void,
        0,
        size_of::<deparse_namespace>(),
    );
    (*dpns.as_mut_ptr()).rtable = rtable;
    (*dpns.as_mut_ptr()).subplans = NIL;
    (*dpns.as_mut_ptr()).ctes = NIL;
    (*dpns.as_mut_ptr()).appendrels = null_mut();
    set_rtable_names(dpns.as_mut_ptr(), NIL, rels_used);
    /* We needn't bother computing column aliases yet */

    return (*dpns.as_ptr()).rtable_names;
}

/*
 * set_rtable_names: select RTE aliases to be used in printing a query
 *
 * We fill in dpns->rtable_names with a list of names that is one-for-one with
 * the already-filled dpns->rtable list.  Each RTE name is unique among those
 * in the new namespace plus any ancestor namespaces listed in
 * parent_namespaces.
 *
 * If rels_used isn't NULL, only RTE indexes listed in it are given aliases.
 *
 * Note that this function is only concerned with relation names, not column
 * names.
 */
unsafe fn set_rtable_names(
    dpns: *mut deparse_namespace,
    parent_namespaces: *mut List,
    rels_used: *mut Bitmapset,
) {
    let mut hash_ctl = MaybeUninit::<HASHCTL>::uninit();
    let names_hash: *mut HTAB;
    let mut hentry: *mut NameHashEntry;
    let mut found: bool = false;
    let mut rtindex: c_int;
    let mut lc: *mut ListCell;

    (*dpns).rtable_names = NIL;
    /* nothing more to do if empty rtable */
    if (*dpns).rtable == NIL {
        return;
    }

    /*
     * We use a hash table to hold known names, so that this process is O(N)
     * not O(N^2) for N names.
     */
    (*hash_ctl.as_mut_ptr()).keysize = NAMEDATALEN as Size;
    (*hash_ctl.as_mut_ptr()).entrysize = size_of::<NameHashEntry>();
    (*hash_ctl.as_mut_ptr()).hcxt = CurrentMemoryContext;
    names_hash = hash_create(
        c"set_rtable_names names".as_ptr(),
        list_length((*dpns).rtable) as int64,
        hash_ctl.as_ptr(),
        HASH_ELEM | HASH_STRINGS | HASH_CONTEXT,
    );

    /* Preload the hash table with names appearing in parent_namespaces */
    foreach!(lc, parent_namespaces, {
        let olddpns: *mut deparse_namespace = *lfirst(lc) as *mut deparse_namespace;
        let mut lc2: *mut ListCell;

        foreach!(lc2, (*olddpns).rtable_names, {
            let oldname: *mut c_char = *lfirst(lc2) as *mut c_char;

            if oldname.is_null() {
                continue;
            }
            hentry = hash_search(
                names_hash,
                oldname as *const c_void,
                HASH_ENTER,
                &raw mut found,
            ) as *mut NameHashEntry;
            /* we do not complain about duplicate names in parent namespaces */
            (*hentry).counter = 0;
        });
    });

    /* Now we can scan the rtable */
    rtindex = 1;
    foreach!(lc, (*dpns).rtable, {
        let rte: *mut RangeTblEntry = *lfirst(lc) as *mut RangeTblEntry;
        let mut refname: *mut c_char;

        /* Just in case this takes an unreasonable amount of time ... */
        CHECK_FOR_INTERRUPTS();

        if !rels_used.is_null() && !bms_is_member(rtindex, rels_used) {
            /* Ignore unreferenced RTE */
            refname = null_mut();
        } else if !(*rte).alias.is_null() {
            /* If RTE has a user-defined alias, prefer that */
            refname = (*(*rte).alias).aliasname;
        } else if (*rte).rtekind == RTE_RELATION {
            /* Use the current actual name of the relation */
            refname = get_rel_name((*rte).relid);
        } else if (*rte).rtekind == RTE_JOIN {
            /* Unnamed join has no refname */
            refname = null_mut();
        } else {
            /* Otherwise use whatever the parser assigned */
            refname = (*(*rte).eref).aliasname;
        }

        /*
         * If the selected name isn't unique, append digits to make it so, and
         * make a new hash entry for it once we've got a unique name.  For a
         * very long input name, we might have to truncate to stay within
         * NAMEDATALEN.
         */
        if !refname.is_null() {
            hentry = hash_search(
                names_hash,
                refname as *const c_void,
                HASH_ENTER,
                &raw mut found,
            ) as *mut NameHashEntry;
            if found {
                /* Name already in use, must choose a new one */
                let mut refnamelen: c_int = strlen(refname) as c_int;
                let modname: *mut c_char = palloc((refnamelen + 16) as Size) as *mut c_char;
                let mut hentry2: *mut NameHashEntry;

                loop {
                    (*hentry).counter += 1;
                    loop {
                        memcpy(
                            modname as *mut c_void,
                            refname as *const c_void,
                            refnamelen as usize,
                        );
                        sprintf!(
                            modname.offset(refnamelen as isize),
                            "_%d",
                            (*hentry).counter
                        );
                        if strlen(modname) < NAMEDATALEN as usize {
                            break;
                        }
                        /* drop chars from refname to keep all the digits */
                        refnamelen = pg_mbcliplen(refname, refnamelen, refnamelen - 1);
                    }
                    hentry2 = hash_search(
                        names_hash,
                        modname as *const c_void,
                        HASH_ENTER,
                        &raw mut found,
                    ) as *mut NameHashEntry;
                    if !found {
                        break;
                    }
                }
                (*hentry2).counter = 0; /* init new hash entry */
                refname = modname;
            } else {
                /* Name not previously used, need only initialize hentry */
                (*hentry).counter = 0;
            }
        }

        (*dpns).rtable_names = lappend((*dpns).rtable_names, refname as *mut c_void);
        rtindex += 1;
    });

    hash_destroy(names_hash);
}

/*
 * set_deparse_for_query: set up deparse_namespace for deparsing a Query tree
 *
 * For convenience, this is defined to initialize the deparse_namespace struct
 * from scratch.
 */
unsafe fn set_deparse_for_query(
    dpns: *mut deparse_namespace,
    query: *mut Query,
    parent_namespaces: *mut List,
) {
    let mut lc: *mut ListCell;
    let mut lc2: *mut ListCell;

    /* Initialize *dpns and fill rtable/ctes links */
    memset(dpns as *mut c_void, 0, size_of::<deparse_namespace>());
    (*dpns).rtable = (*query).rtable;
    (*dpns).subplans = NIL;
    (*dpns).ctes = (*query).cteList;
    (*dpns).appendrels = null_mut();
    (*dpns).ret_old_alias = (*query).returningOldAlias;
    (*dpns).ret_new_alias = (*query).returningNewAlias;

    /* Assign a unique relation alias to each RTE */
    set_rtable_names(dpns, parent_namespaces, null_mut());

    /* Initialize dpns->rtable_columns to contain zeroed structs */
    (*dpns).rtable_columns = NIL;
    while list_length((*dpns).rtable_columns) < list_length((*dpns).rtable) {
        (*dpns).rtable_columns = lappend(
            (*dpns).rtable_columns,
            palloc0(size_of::<deparse_columns>()),
        );
    }

    /* If it's a utility query, it won't have a jointree */
    if !(*query).jointree.is_null() {
        /* Detect whether global uniqueness of USING names is needed */
        (*dpns).unique_using = has_dangerous_join_using(dpns, (*query).jointree as *mut Node);

        /*
         * Select names for columns merged by USING, via a recursive pass over
         * the query jointree.
         */
        set_using_names(dpns, (*query).jointree as *mut Node, NIL);
    }

    /*
     * Now assign remaining column aliases for each RTE.  We do this in a
     * linear scan of the rtable, so as to process RTEs whether or not they
     * are in the jointree (we mustn't miss NEW.*, INSERT target relations,
     * etc).  JOIN RTEs must be processed after their children, but this is
     * okay because they appear later in the rtable list than their children
     * (cf Asserts in identify_join_columns()).
     */
    forboth!(lc, (*dpns).rtable, lc2, (*dpns).rtable_columns, {
        let rte: *mut RangeTblEntry = *lfirst(lc) as *mut RangeTblEntry;
        let colinfo: *mut deparse_columns = *lfirst(lc2) as *mut deparse_columns;

        if (*rte).rtekind == RTE_JOIN {
            set_join_column_names(dpns, rte, colinfo);
        } else {
            set_relation_column_names(dpns, rte, colinfo);
        }
    });
}

/*
 * set_simple_column_names: fill in column aliases for non-query situations
 *
 * This handles EXPLAIN and cases where we only have relation RTEs.  Without
 * a join tree, we can't do anything smart about join RTEs, but we don't
 * need to, because EXPLAIN should never see join alias Vars anyway.
 * If we find a join RTE we'll just skip it, leaving its deparse_columns
 * struct all-zero.  If somehow we try to deparse a join alias Var, we'll
 * error out cleanly because the struct's num_cols will be zero.
 */
unsafe fn set_simple_column_names(dpns: *mut deparse_namespace) {
    let mut lc: *mut ListCell;
    let mut lc2: *mut ListCell;

    /* Initialize dpns->rtable_columns to contain zeroed structs */
    (*dpns).rtable_columns = NIL;
    while list_length((*dpns).rtable_columns) < list_length((*dpns).rtable) {
        (*dpns).rtable_columns = lappend(
            (*dpns).rtable_columns,
            palloc0(size_of::<deparse_columns>()),
        );
    }

    /* Assign unique column aliases within each non-join RTE */
    forboth!(lc, (*dpns).rtable, lc2, (*dpns).rtable_columns, {
        let rte: *mut RangeTblEntry = *lfirst(lc) as *mut RangeTblEntry;
        let colinfo: *mut deparse_columns = *lfirst(lc2) as *mut deparse_columns;

        if (*rte).rtekind != RTE_JOIN {
            set_relation_column_names(dpns, rte, colinfo);
        }
    });
}

/*
 * has_dangerous_join_using: search jointree for unnamed JOIN USING
 *
 * Merged columns of a JOIN USING may act differently from either of the input
 * columns, either because they are merged with COALESCE (in a FULL JOIN) or
 * because an implicit coercion of the underlying input column is required.
 * In such a case the column must be referenced as a column of the JOIN not as
 * a column of either input.  And this is problematic if the join is unnamed
 * (alias-less): we cannot qualify the column's name with an RTE name, since
 * there is none.  (Forcibly assigning an alias to the join is not a solution,
 * since that will prevent legal references to tables below the join.)
 * To ensure that every column in the query is unambiguously referenceable,
 * we must assign such merged columns names that are globally unique across
 * the whole query, aliasing other columns out of the way as necessary.
 *
 * Because the ensuing re-aliasing is fairly damaging to the readability of
 * the query, we don't do this unless we have to.  So, we must pre-scan
 * the join tree to see if we have to, before starting set_using_names().
 */
unsafe fn has_dangerous_join_using(dpns: *mut deparse_namespace, jtnode: *mut Node) -> bool {
    pg_func!(has_dangerous_join_using);
    if IsA(jtnode, T_RangeTblRef) {
        /* nothing to do here */
    } else if IsA(jtnode, T_FromExpr) {
        let f: *mut FromExpr = jtnode as *mut FromExpr;
        let mut lc: *mut ListCell;

        foreach!(lc, (*f).fromlist, {
            if has_dangerous_join_using(dpns, *lfirst(lc) as *mut Node) {
                return true;
            }
        });
    } else if IsA(jtnode, T_JoinExpr) {
        let j: *mut JoinExpr = jtnode as *mut JoinExpr;

        /* Is it an unnamed JOIN with USING? */
        if (*j).alias.is_null() && !(*j).usingClause.is_null() {
            /*
             * Yes, so check each join alias var to see if any of them are not
             * simple references to underlying columns.  If so, we have a
             * dangerous situation and must pick unique aliases.
             */
            let jrte: *mut RangeTblEntry = rt_fetch((*j).rtindex, (*dpns).rtable);

            /* We need only examine the merged columns */
            let mut i: c_int = 0;
            while i < (*jrte).joinmergedcols {
                let aliasvar: *mut Node = list_nth((*jrte).joinaliasvars, i) as *mut Node;

                if !IsA(aliasvar, T_Var) {
                    return true;
                }
                i += 1;
            }
        }

        /* Nope, but inspect children */
        if has_dangerous_join_using(dpns, (*j).larg) {
            return true;
        }
        if has_dangerous_join_using(dpns, (*j).rarg) {
            return true;
        }
    } else {
        elog!(
            ERROR,
            "unrecognized node type: %d",
            nodeTag(jtnode) as c_int
        );
    }
    return false;
}

/*
 * set_using_names: select column aliases to be used for merged USING columns
 *
 * We do this during a recursive descent of the query jointree.
 * dpns->unique_using must already be set to determine the global strategy.
 *
 * Column alias info is saved in the dpns->rtable_columns list, which is
 * assumed to be filled with pre-zeroed deparse_columns structs.
 *
 * parentUsing is a list of all USING aliases assigned in parent joins of
 * the current jointree node.  (The passed-in list must not be modified.)
 *
 * Note that we do not use per-deparse_columns hash tables in this function.
 * The number of names that need to be assigned should be small enough that
 * we don't need to trouble with that.
 */
unsafe fn set_using_names(
    dpns: *mut deparse_namespace,
    jtnode: *mut Node,
    mut parentUsing: *mut List,
) {
    pg_func!(set_using_names);
    if IsA(jtnode, T_RangeTblRef) {
        /* nothing to do now */
    } else if IsA(jtnode, T_FromExpr) {
        let f: *mut FromExpr = jtnode as *mut FromExpr;
        let mut lc: *mut ListCell;

        foreach!(lc, (*f).fromlist, {
            set_using_names(dpns, *lfirst(lc) as *mut Node, parentUsing);
        });
    } else if IsA(jtnode, T_JoinExpr) {
        let j: *mut JoinExpr = jtnode as *mut JoinExpr;
        let rte: *mut RangeTblEntry = rt_fetch((*j).rtindex, (*dpns).rtable);
        let colinfo: *mut deparse_columns = deparse_columns_fetch((*j).rtindex, dpns);
        let leftattnos: *mut c_int;
        let rightattnos: *mut c_int;
        let leftcolinfo: *mut deparse_columns;
        let rightcolinfo: *mut deparse_columns;
        let mut i: c_int;
        let mut lc: *mut ListCell;

        /* Get info about the shape of the join */
        identify_join_columns(j, rte, colinfo);
        leftattnos = (*colinfo).leftattnos;
        rightattnos = (*colinfo).rightattnos;

        /* Look up the not-yet-filled-in child deparse_columns structs */
        leftcolinfo = deparse_columns_fetch((*colinfo).leftrti, dpns);
        rightcolinfo = deparse_columns_fetch((*colinfo).rightrti, dpns);

        /*
         * If this join is unnamed, then we cannot substitute new aliases at
         * this level, so any name requirements pushed down to here must be
         * pushed down again to the children.
         */
        if (*rte).alias.is_null() {
            i = 0;
            while i < (*colinfo).num_cols {
                let colname: *mut c_char = *(*colinfo).colnames.offset(i as isize);

                if colname.is_null() {
                    i += 1;
                    continue;
                }

                /* Push down to left column, unless it's a system column */
                if *leftattnos.offset(i as isize) > 0 {
                    expand_colnames_array_to(leftcolinfo, *leftattnos.offset(i as isize));
                    *(*leftcolinfo)
                        .colnames
                        .offset((*leftattnos.offset(i as isize) - 1) as isize) = colname;
                }

                /* Same on the righthand side */
                if *rightattnos.offset(i as isize) > 0 {
                    expand_colnames_array_to(rightcolinfo, *rightattnos.offset(i as isize));
                    *(*rightcolinfo)
                        .colnames
                        .offset((*rightattnos.offset(i as isize) - 1) as isize) = colname;
                }
                i += 1;
            }
        }

        /*
         * If there's a USING clause, select the USING column names and push
         * those names down to the children.  We have two strategies:
         *
         * If dpns->unique_using is true, we force all USING names to be
         * unique across the whole query level.  In principle we'd only need
         * the names of dangerous USING columns to be globally unique, but to
         * safely assign all USING names in a single pass, we have to enforce
         * the same uniqueness rule for all of them.  However, if a USING
         * column's name has been pushed down from the parent, we should use
         * it as-is rather than making a uniqueness adjustment.  This is
         * necessary when we're at an unnamed join, and it creates no risk of
         * ambiguity.  Also, if there's a user-written output alias for a
         * merged column, we prefer to use that rather than the input name;
         * this simplifies the logic and seems likely to lead to less aliasing
         * overall.
         *
         * If dpns->unique_using is false, we only need USING names to be
         * unique within their own join RTE.  We still need to honor
         * pushed-down names, though.
         *
         * Though significantly different in results, these two strategies are
         * implemented by the same code, with only the difference of whether
         * to put assigned names into dpns->using_names.
         */
        if !(*j).usingClause.is_null() {
            /* Copy the input parentUsing list so we don't modify it */
            parentUsing = list_copy(parentUsing);

            /* USING names must correspond to the first join output columns */
            expand_colnames_array_to(colinfo, list_length((*j).usingClause));
            i = 0;
            foreach!(lc, (*j).usingClause, {
                let mut colname: *mut c_char = strVal(*lfirst(lc));

                /* Assert it's a merged column */
                Assert!(
                    *leftattnos.offset(i as isize) != 0 && *rightattnos.offset(i as isize) != 0
                );

                /* Adopt passed-down name if any, else select unique name */
                if !(*(*colinfo).colnames.offset(i as isize)).is_null() {
                    colname = *(*colinfo).colnames.offset(i as isize);
                } else {
                    /* Prefer user-written output alias if any */
                    if !(*rte).alias.is_null() && i < list_length((*(*rte).alias).colnames) {
                        colname = strVal(list_nth((*(*rte).alias).colnames, i));
                    }
                    /* Make it appropriately unique */
                    colname = make_colname_unique(colname, dpns, colinfo);
                    if (*dpns).unique_using {
                        (*dpns).using_names = lappend((*dpns).using_names, colname as *mut c_void);
                    }
                    /* Save it as output column name, too */
                    *(*colinfo).colnames.offset(i as isize) = colname;
                }

                /* Remember selected names for use later */
                (*colinfo).usingNames = lappend((*colinfo).usingNames, colname as *mut c_void);
                parentUsing = lappend(parentUsing, colname as *mut c_void);

                /* Push down to left column, unless it's a system column */
                if *leftattnos.offset(i as isize) > 0 {
                    expand_colnames_array_to(leftcolinfo, *leftattnos.offset(i as isize));
                    *(*leftcolinfo)
                        .colnames
                        .offset((*leftattnos.offset(i as isize) - 1) as isize) = colname;
                }

                /* Same on the righthand side */
                if *rightattnos.offset(i as isize) > 0 {
                    expand_colnames_array_to(rightcolinfo, *rightattnos.offset(i as isize));
                    *(*rightcolinfo)
                        .colnames
                        .offset((*rightattnos.offset(i as isize) - 1) as isize) = colname;
                }

                i += 1;
            });
        }

        /* Mark child deparse_columns structs with correct parentUsing info */
        (*leftcolinfo).parentUsing = parentUsing;
        (*rightcolinfo).parentUsing = parentUsing;

        /* Now recursively assign USING column names in children */
        set_using_names(dpns, (*j).larg, parentUsing);
        set_using_names(dpns, (*j).rarg, parentUsing);
    } else {
        elog!(
            ERROR,
            "unrecognized node type: %d",
            nodeTag(jtnode) as c_int
        );
    }
}

/*
 * set_relation_column_names: select column aliases for a non-join RTE
 *
 * Column alias info is saved in *colinfo, which is assumed to be pre-zeroed.
 * If any colnames entries are already filled in, those override local
 * choices.
 */
unsafe fn set_relation_column_names(
    dpns: *mut deparse_namespace,
    rte: *mut RangeTblEntry,
    colinfo: *mut deparse_columns,
) {
    let ncolumns: c_int;
    let real_colnames: *mut *mut c_char;
    let mut changed_any: bool;
    let noldcolumns: c_int;
    let mut i: c_int;
    let mut j: c_int;

    /*
     * Construct an array of the current "real" column names of the RTE.
     * real_colnames[] will be indexed by physical column number, with NULL
     * entries for dropped columns.
     */
    if (*rte).rtekind == RTE_RELATION {
        /* Relation --- look to the system catalogs for up-to-date info */
        let rel: Relation;
        let tupdesc: TupleDesc;

        rel = relation_open((*rte).relid, AccessShareLock);
        tupdesc = RelationGetDescr(rel);

        ncolumns = (*tupdesc).natts;
        /* int * size_t is computed in size_t */
        real_colnames =
            palloc((ncolumns as Size).wrapping_mul(size_of::<*mut c_char>())) as *mut *mut c_char;

        i = 0;
        while i < ncolumns {
            let attr: Form_pg_attribute = TupleDescAttr(tupdesc, i);

            if (*attr).attisdropped {
                *real_colnames.offset(i as isize) = null_mut();
            } else {
                *real_colnames.offset(i as isize) = pstrdup(NameStr(&raw const (*attr).attname));
            }
            i += 1;
        }
        relation_close(rel, AccessShareLock);
    } else {
        /* Otherwise get the column names from eref or expandRTE() */
        let mut colnames: *mut List = NIL;
        let mut lc: *mut ListCell;

        /*
         * Functions returning composites have the annoying property that some
         * of the composite type's columns might have been dropped since the
         * query was parsed.  If possible, use expandRTE() to handle that
         * case, since it has the tedious logic needed to find out about
         * dropped columns.  However, if we're explaining a plan, then we
         * don't have rte->functions because the planner thinks that won't be
         * needed later, and that breaks expandRTE().  So in that case we have
         * to rely on rte->eref, which may lead us to report a dropped
         * column's old name; that seems close enough for EXPLAIN's purposes.
         *
         * For non-RELATION, non-FUNCTION RTEs, we can just look at rte->eref,
         * which should be sufficiently up-to-date: no other RTE types can
         * have columns get dropped from under them after parsing.
         */
        if (*rte).rtekind == RTE_FUNCTION && (*rte).functions != NIL {
            /* Since we're not creating Vars, rtindex etc. don't matter */
            expandRTE(
                rte,
                1,
                0,
                VAR_RETURNING_DEFAULT,
                -1,
                true, /* include dropped */
                &raw mut colnames,
                null_mut(),
            );
        } else {
            colnames = (*(*rte).eref).colnames;
        }

        ncolumns = list_length(colnames);
        /* int * size_t is computed in size_t */
        real_colnames =
            palloc((ncolumns as Size).wrapping_mul(size_of::<*mut c_char>())) as *mut *mut c_char;

        i = 0;
        foreach!(lc, colnames, {
            /*
             * If the column name we find here is an empty string, then it's a
             * dropped column, so change to NULL.
             */
            let mut cname: *mut c_char = strVal(*lfirst(lc));

            if *cname.offset(0) == 0 {
                cname = null_mut();
            }
            *real_colnames.offset(i as isize) = cname;
            i += 1;
        });
    }

    /*
     * Ensure colinfo->colnames has a slot for each column.  (It could be long
     * enough already, if we pushed down a name for the last column.)  Note:
     * it's possible that there are now more columns than there were when the
     * query was parsed, ie colnames could be longer than rte->eref->colnames.
     * We must assign unique aliases to the new columns too, else there could
     * be unresolved conflicts when the view/rule is reloaded.
     */
    expand_colnames_array_to(colinfo, ncolumns);
    Assert!((*colinfo).num_cols == ncolumns);

    /*
     * Make sufficiently large new_colnames and is_new_col arrays, too.
     *
     * Note: because we leave colinfo->num_new_cols zero until after the loop,
     * colname_is_unique will not consult that array, which is fine because it
     * would only be duplicate effort.
     */
    /* int * size_t is computed in size_t */
    (*colinfo).new_colnames =
        palloc((ncolumns as Size).wrapping_mul(size_of::<*mut c_char>())) as *mut *mut c_char;
    (*colinfo).is_new_col = palloc((ncolumns as Size).wrapping_mul(size_of::<bool>())) as *mut bool;

    /* If the RTE is wide enough, use a hash table to avoid O(N^2) costs */
    build_colinfo_names_hash(colinfo);

    /*
     * Scan the columns, select a unique alias for each one, and store it in
     * colinfo->colnames and colinfo->new_colnames.  The former array has NULL
     * entries for dropped columns, the latter omits them.  Also mark
     * new_colnames entries as to whether they are new since parse time; this
     * is the case for entries beyond the length of rte->eref->colnames.
     */
    noldcolumns = list_length((*(*rte).eref).colnames);
    changed_any = false;
    j = 0;
    i = 0;
    while i < ncolumns {
        let real_colname: *mut c_char = *real_colnames.offset(i as isize);
        let mut colname: *mut c_char = *(*colinfo).colnames.offset(i as isize);

        /* Skip dropped columns */
        if real_colname.is_null() {
            Assert!(colname.is_null()); /* colnames[i] is already NULL */
            i += 1;
            continue;
        }

        /* If alias already assigned, that's what to use */
        if colname.is_null() {
            /* If user wrote an alias, prefer that over real column name */
            if !(*rte).alias.is_null() && i < list_length((*(*rte).alias).colnames) {
                colname = strVal(list_nth((*(*rte).alias).colnames, i));
            } else {
                colname = real_colname;
            }

            /* Unique-ify and insert into colinfo */
            colname = make_colname_unique(colname, dpns, colinfo);

            *(*colinfo).colnames.offset(i as isize) = colname;
            add_to_names_hash(colinfo, colname);
        }

        /* Put names of non-dropped columns in new_colnames[] too */
        *(*colinfo).new_colnames.offset(j as isize) = colname;
        /* And mark them as new or not */
        *(*colinfo).is_new_col.offset(j as isize) = i >= noldcolumns;
        j += 1;

        /* Remember if any assigned aliases differ from "real" name */
        if !changed_any && strcmp(colname, real_colname) != 0 {
            changed_any = true;
        }
        i += 1;
    }

    /* We're now done needing the colinfo's names_hash */
    destroy_colinfo_names_hash(colinfo);

    /*
     * Set correct length for new_colnames[] array.  (Note: if columns have
     * been added, colinfo->num_cols includes them, which is not really quite
     * right but is harmless, since any new columns must be at the end where
     * they won't affect varattnos of pre-existing columns.)
     */
    (*colinfo).num_new_cols = j;

    /*
     * For a relation RTE, we need only print the alias column names if any
     * are different from the underlying "real" names.  For a function RTE,
     * always emit a complete column alias list; this is to protect against
     * possible instability of the default column names (eg, from altering
     * parameter names).  For tablefunc RTEs, we never print aliases, because
     * the column names are part of the clause itself.  For other RTE types,
     * print if we changed anything OR if there were user-written column
     * aliases (since the latter would be part of the underlying "reality").
     */
    if (*rte).rtekind == RTE_RELATION {
        (*colinfo).printaliases = changed_any;
    } else if (*rte).rtekind == RTE_FUNCTION {
        (*colinfo).printaliases = true;
    } else if (*rte).rtekind == RTE_TABLEFUNC {
        (*colinfo).printaliases = false;
    } else if !(*rte).alias.is_null() && (*(*rte).alias).colnames != NIL {
        (*colinfo).printaliases = true;
    } else {
        (*colinfo).printaliases = changed_any;
    }
}

/*
 * set_join_column_names: select column aliases for a join RTE
 *
 * Column alias info is saved in *colinfo, which is assumed to be pre-zeroed.
 * If any colnames entries are already filled in, those override local
 * choices.  Also, names for USING columns were already chosen by
 * set_using_names().  We further expect that column alias selection has been
 * completed for both input RTEs.
 */
unsafe fn set_join_column_names(
    dpns: *mut deparse_namespace,
    rte: *mut RangeTblEntry,
    colinfo: *mut deparse_columns,
) {
    let leftcolinfo: *mut deparse_columns;
    let rightcolinfo: *mut deparse_columns;
    let mut changed_any: bool;
    let noldcolumns: c_int;
    let nnewcolumns: c_int;
    let mut leftmerged: *mut Bitmapset = null_mut();
    let mut rightmerged: *mut Bitmapset = null_mut();
    let mut i: c_int;
    let mut j: c_int;
    let mut ic: c_int;
    let mut jc: c_int;

    /* Look up the previously-filled-in child deparse_columns structs */
    leftcolinfo = deparse_columns_fetch((*colinfo).leftrti, dpns);
    rightcolinfo = deparse_columns_fetch((*colinfo).rightrti, dpns);

    /*
     * Ensure colinfo->colnames has a slot for each column.  (It could be long
     * enough already, if we pushed down a name for the last column.)  Note:
     * it's possible that one or both inputs now have more columns than there
     * were when the query was parsed, but we'll deal with that below.  We
     * only need entries in colnames for pre-existing columns.
     */
    noldcolumns = list_length((*(*rte).eref).colnames);
    expand_colnames_array_to(colinfo, noldcolumns);
    Assert!((*colinfo).num_cols == noldcolumns);

    /* If the RTE is wide enough, use a hash table to avoid O(N^2) costs */
    build_colinfo_names_hash(colinfo);

    /*
     * Scan the join output columns, select an alias for each one, and store
     * it in colinfo->colnames.  If there are USING columns, set_using_names()
     * already selected their names, so we can start the loop at the first
     * non-merged column.
     */
    changed_any = false;
    i = list_length((*colinfo).usingNames);
    while i < noldcolumns {
        let mut colname: *mut c_char = *(*colinfo).colnames.offset(i as isize);
        let real_colname: *mut c_char;

        /* Join column must refer to at least one input column */
        Assert!(
            *(*colinfo).leftattnos.offset(i as isize) != 0
                || *(*colinfo).rightattnos.offset(i as isize) != 0
        );

        /* Get the child column name */
        if *(*colinfo).leftattnos.offset(i as isize) > 0 {
            real_colname = *(*leftcolinfo)
                .colnames
                .offset((*(*colinfo).leftattnos.offset(i as isize) - 1) as isize);
        } else if *(*colinfo).rightattnos.offset(i as isize) > 0 {
            real_colname = *(*rightcolinfo)
                .colnames
                .offset((*(*colinfo).rightattnos.offset(i as isize) - 1) as isize);
        } else {
            /* We're joining system columns --- use eref name */
            real_colname = strVal(list_nth((*(*rte).eref).colnames, i));
        }

        /* If child col has been dropped, no need to assign a join colname */
        if real_colname.is_null() {
            *(*colinfo).colnames.offset(i as isize) = null_mut();
            i += 1;
            continue;
        }

        /* In an unnamed join, just report child column names as-is */
        if (*rte).alias.is_null() {
            *(*colinfo).colnames.offset(i as isize) = real_colname;
            add_to_names_hash(colinfo, real_colname);
            i += 1;
            continue;
        }

        /* If alias already assigned, that's what to use */
        if colname.is_null() {
            /* If user wrote an alias, prefer that over real column name */
            if !(*rte).alias.is_null() && i < list_length((*(*rte).alias).colnames) {
                colname = strVal(list_nth((*(*rte).alias).colnames, i));
            } else {
                colname = real_colname;
            }

            /* Unique-ify and insert into colinfo */
            colname = make_colname_unique(colname, dpns, colinfo);

            *(*colinfo).colnames.offset(i as isize) = colname;
            add_to_names_hash(colinfo, colname);
        }

        /* Remember if any assigned aliases differ from "real" name */
        if !changed_any && strcmp(colname, real_colname) != 0 {
            changed_any = true;
        }
        i += 1;
    }

    /*
     * Calculate number of columns the join would have if it were re-parsed
     * now, and create storage for the new_colnames and is_new_col arrays.
     *
     * Note: colname_is_unique will be consulting new_colnames[] during the
     * loops below, so its not-yet-filled entries must be zeroes.
     */
    nnewcolumns = (*leftcolinfo).num_new_cols + (*rightcolinfo).num_new_cols
        - list_length((*colinfo).usingNames);
    (*colinfo).num_new_cols = nnewcolumns;
    /* int * size_t is computed in size_t */
    (*colinfo).new_colnames =
        palloc0((nnewcolumns as Size).wrapping_mul(size_of::<*mut c_char>())) as *mut *mut c_char;
    (*colinfo).is_new_col =
        palloc0((nnewcolumns as Size).wrapping_mul(size_of::<bool>())) as *mut bool;

    /*
     * Generating the new_colnames array is a bit tricky since any new columns
     * added since parse time must be inserted in the right places.  This code
     * must match the parser, which will order a join's columns as merged
     * columns first (in USING-clause order), then non-merged columns from the
     * left input (in attnum order), then non-merged columns from the right
     * input (ditto).  If one of the inputs is itself a join, its columns will
     * be ordered according to the same rule, which means newly-added columns
     * might not be at the end.  We can figure out what's what by consulting
     * the leftattnos and rightattnos arrays plus the input is_new_col arrays.
     *
     * In these loops, i indexes leftattnos/rightattnos (so it's join varattno
     * less one), j indexes new_colnames/is_new_col, and ic/jc have similar
     * meanings for the current child RTE.
     */

    /* Handle merged columns; they are first and can't be new */
    j = 0;
    i = j;
    while i < noldcolumns
        && *(*colinfo).leftattnos.offset(i as isize) != 0
        && *(*colinfo).rightattnos.offset(i as isize) != 0
    {
        /* column name is already determined and known unique */
        *(*colinfo).new_colnames.offset(j as isize) = *(*colinfo).colnames.offset(i as isize);
        *(*colinfo).is_new_col.offset(j as isize) = false;

        /* build bitmapsets of child attnums of merged columns */
        if *(*colinfo).leftattnos.offset(i as isize) > 0 {
            leftmerged = bms_add_member(leftmerged, *(*colinfo).leftattnos.offset(i as isize));
        }
        if *(*colinfo).rightattnos.offset(i as isize) > 0 {
            rightmerged = bms_add_member(rightmerged, *(*colinfo).rightattnos.offset(i as isize));
        }

        i += 1;
        j += 1;
    }

    /* Handle non-merged left-child columns */
    ic = 0;
    jc = 0;
    while jc < (*leftcolinfo).num_new_cols {
        let child_colname: *mut c_char = *(*leftcolinfo).new_colnames.offset(jc as isize);

        if !*(*leftcolinfo).is_new_col.offset(jc as isize) {
            /* Advance ic to next non-dropped old column of left child */
            while ic < (*leftcolinfo).num_cols
                && (*(*leftcolinfo).colnames.offset(ic as isize)).is_null()
            {
                ic += 1;
            }
            Assert!(ic < (*leftcolinfo).num_cols);
            ic += 1;
            /* If it is a merged column, we already processed it */
            if bms_is_member(ic, leftmerged) {
                jc += 1;
                continue;
            }
            /* Else, advance i to the corresponding existing join column */
            while i < (*colinfo).num_cols && (*(*colinfo).colnames.offset(i as isize)).is_null() {
                i += 1;
            }
            Assert!(i < (*colinfo).num_cols);
            Assert!(ic == *(*colinfo).leftattnos.offset(i as isize));
            /* Use the already-assigned name of this column */
            *(*colinfo).new_colnames.offset(j as isize) = *(*colinfo).colnames.offset(i as isize);
            i += 1;
        } else {
            /*
             * Unique-ify the new child column name and assign, unless we're
             * in an unnamed join, in which case just copy
             */
            if !(*rte).alias.is_null() {
                *(*colinfo).new_colnames.offset(j as isize) =
                    make_colname_unique(child_colname, dpns, colinfo);
                if !changed_any
                    && strcmp(*(*colinfo).new_colnames.offset(j as isize), child_colname) != 0
                {
                    changed_any = true;
                }
            } else {
                *(*colinfo).new_colnames.offset(j as isize) = child_colname;
            }
            add_to_names_hash(colinfo, *(*colinfo).new_colnames.offset(j as isize));
        }

        *(*colinfo).is_new_col.offset(j as isize) = *(*leftcolinfo).is_new_col.offset(jc as isize);
        j += 1;
        jc += 1;
    }

    /* Handle non-merged right-child columns in exactly the same way */
    ic = 0;
    jc = 0;
    while jc < (*rightcolinfo).num_new_cols {
        let child_colname: *mut c_char = *(*rightcolinfo).new_colnames.offset(jc as isize);

        if !*(*rightcolinfo).is_new_col.offset(jc as isize) {
            /* Advance ic to next non-dropped old column of right child */
            while ic < (*rightcolinfo).num_cols
                && (*(*rightcolinfo).colnames.offset(ic as isize)).is_null()
            {
                ic += 1;
            }
            Assert!(ic < (*rightcolinfo).num_cols);
            ic += 1;
            /* If it is a merged column, we already processed it */
            if bms_is_member(ic, rightmerged) {
                jc += 1;
                continue;
            }
            /* Else, advance i to the corresponding existing join column */
            while i < (*colinfo).num_cols && (*(*colinfo).colnames.offset(i as isize)).is_null() {
                i += 1;
            }
            Assert!(i < (*colinfo).num_cols);
            Assert!(ic == *(*colinfo).rightattnos.offset(i as isize));
            /* Use the already-assigned name of this column */
            *(*colinfo).new_colnames.offset(j as isize) = *(*colinfo).colnames.offset(i as isize);
            i += 1;
        } else {
            /*
             * Unique-ify the new child column name and assign, unless we're
             * in an unnamed join, in which case just copy
             */
            if !(*rte).alias.is_null() {
                *(*colinfo).new_colnames.offset(j as isize) =
                    make_colname_unique(child_colname, dpns, colinfo);
                if !changed_any
                    && strcmp(*(*colinfo).new_colnames.offset(j as isize), child_colname) != 0
                {
                    changed_any = true;
                }
            } else {
                *(*colinfo).new_colnames.offset(j as isize) = child_colname;
            }
            add_to_names_hash(colinfo, *(*colinfo).new_colnames.offset(j as isize));
        }

        *(*colinfo).is_new_col.offset(j as isize) = *(*rightcolinfo).is_new_col.offset(jc as isize);
        j += 1;
        jc += 1;
    }

    /* Assert we processed the right number of columns */
    if ASSERT_CHECKING {
        while i < (*colinfo).num_cols && (*(*colinfo).colnames.offset(i as isize)).is_null() {
            i += 1;
        }
        Assert!(i == (*colinfo).num_cols);
        Assert!(j == nnewcolumns);
    }

    /* We're now done needing the colinfo's names_hash */
    destroy_colinfo_names_hash(colinfo);

    /*
     * For a named join, print column aliases if we changed any from the child
     * names.  Unnamed joins cannot print aliases.
     */
    if !(*rte).alias.is_null() {
        (*colinfo).printaliases = changed_any;
    } else {
        (*colinfo).printaliases = false;
    }
}

/*
 * colname_is_unique: is colname distinct from already-chosen column names?
 *
 * dpns is query-wide info, colinfo is for the column's RTE
 */
unsafe fn colname_is_unique(
    colname: *const c_char,
    dpns: *mut deparse_namespace,
    colinfo: *mut deparse_columns,
) -> bool {
    let mut i: c_int;
    let mut lc: *mut ListCell;

    /*
     * If we have a hash table, consult that instead of linearly scanning the
     * colinfo's strings.
     */
    if !(*colinfo).names_hash.is_null() {
        if !hash_search(
            (*colinfo).names_hash,
            colname as *const c_void,
            HASH_FIND,
            null_mut(),
        )
        .is_null()
        {
            return false;
        }
    } else {
        /* Check against already-assigned column aliases within RTE */
        i = 0;
        while i < (*colinfo).num_cols {
            let oldname: *mut c_char = *(*colinfo).colnames.offset(i as isize);

            if !oldname.is_null() && strcmp(oldname, colname) == 0 {
                return false;
            }
            i += 1;
        }

        /*
         * If we're building a new_colnames array, check that too (this will
         * be partially but not completely redundant with the previous checks)
         */
        i = 0;
        while i < (*colinfo).num_new_cols {
            let oldname: *mut c_char = *(*colinfo).new_colnames.offset(i as isize);

            if !oldname.is_null() && strcmp(oldname, colname) == 0 {
                return false;
            }
            i += 1;
        }

        /*
         * Also check against names already assigned for parent-join USING
         * cols
         */
        foreach!(lc, (*colinfo).parentUsing, {
            let oldname: *mut c_char = *lfirst(lc) as *mut c_char;

            if strcmp(oldname, colname) == 0 {
                return false;
            }
        });
    }

    /*
     * Also check against USING-column names that must be globally unique.
     * These are not hashed, but there should be few of them.
     */
    foreach!(lc, (*dpns).using_names, {
        let oldname: *mut c_char = *lfirst(lc) as *mut c_char;

        if strcmp(oldname, colname) == 0 {
            return false;
        }
    });

    return true;
}

/*
 * make_colname_unique: modify colname if necessary to make it unique
 *
 * dpns is query-wide info, colinfo is for the column's RTE
 */
unsafe fn make_colname_unique(
    mut colname: *mut c_char,
    dpns: *mut deparse_namespace,
    colinfo: *mut deparse_columns,
) -> *mut c_char {
    /*
     * If the selected name isn't unique, append digits to make it so.  For a
     * very long input name, we might have to truncate to stay within
     * NAMEDATALEN.
     */
    if !colname_is_unique(colname, dpns, colinfo) {
        let mut colnamelen: c_int = strlen(colname) as c_int;
        let modname: *mut c_char = palloc((colnamelen + 16) as Size) as *mut c_char;
        let mut i: c_int = 0;

        loop {
            i += 1;
            loop {
                memcpy(
                    modname as *mut c_void,
                    colname as *const c_void,
                    colnamelen as usize,
                );
                sprintf!(modname.offset(colnamelen as isize), "_%d", i);
                if strlen(modname) < NAMEDATALEN as usize {
                    break;
                }
                /* drop chars from colname to keep all the digits */
                colnamelen = pg_mbcliplen(colname, colnamelen, colnamelen - 1);
            }
            if colname_is_unique(modname, dpns, colinfo) {
                break;
            }
        }
        colname = modname;
    }
    return colname;
}

/*
 * expand_colnames_array_to: make colinfo->colnames at least n items long
 *
 * Any added array entries are initialized to zero.
 */
unsafe fn expand_colnames_array_to(colinfo: *mut deparse_columns, n: c_int) {
    if n > (*colinfo).num_cols {
        if (*colinfo).colnames.is_null() {
            (*colinfo).colnames = palloc0_array::<*mut c_char>(n as Size);
        } else {
            (*colinfo).colnames = repalloc0_array::<*mut c_char>(
                (*colinfo).colnames,
                (*colinfo).num_cols as Size,
                n as Size,
            );
        }
        (*colinfo).num_cols = n;
    }
}

/*
 * build_colinfo_names_hash: optionally construct a hash table for colinfo
 */
unsafe fn build_colinfo_names_hash(colinfo: *mut deparse_columns) {
    let mut hash_ctl = MaybeUninit::<HASHCTL>::uninit();
    let mut i: c_int;
    let mut lc: *mut ListCell;

    /*
     * Use a hash table only for RTEs with at least 32 columns.  (The cutoff
     * is somewhat arbitrary, but let's choose it so that this code does get
     * exercised in the regression tests.)
     */
    if (*colinfo).num_cols < 32 {
        return;
    }

    /*
     * Set up the hash table.  The entries are just strings with no other
     * payload.
     */
    (*hash_ctl.as_mut_ptr()).keysize = NAMEDATALEN as Size;
    (*hash_ctl.as_mut_ptr()).entrysize = NAMEDATALEN as Size;
    (*hash_ctl.as_mut_ptr()).hcxt = CurrentMemoryContext;
    (*colinfo).names_hash = hash_create(
        c"deparse_columns names".as_ptr(),
        ((*colinfo).num_cols + (*colinfo).num_new_cols) as int64,
        hash_ctl.as_ptr(),
        HASH_ELEM | HASH_STRINGS | HASH_CONTEXT,
    );

    /*
     * Preload the hash table with any names already present (these would have
     * come from set_using_names).
     */
    i = 0;
    while i < (*colinfo).num_cols {
        let oldname: *mut c_char = *(*colinfo).colnames.offset(i as isize);

        if !oldname.is_null() {
            add_to_names_hash(colinfo, oldname);
        }
        i += 1;
    }

    i = 0;
    while i < (*colinfo).num_new_cols {
        let oldname: *mut c_char = *(*colinfo).new_colnames.offset(i as isize);

        if !oldname.is_null() {
            add_to_names_hash(colinfo, oldname);
        }
        i += 1;
    }

    foreach!(lc, (*colinfo).parentUsing, {
        let oldname: *mut c_char = *lfirst(lc) as *mut c_char;

        add_to_names_hash(colinfo, oldname);
    });
}

/*
 * add_to_names_hash: add a string to the names_hash, if we're using one
 */
unsafe fn add_to_names_hash(colinfo: *mut deparse_columns, name: *const c_char) {
    if !(*colinfo).names_hash.is_null() {
        let _ = hash_search(
            (*colinfo).names_hash,
            name as *const c_void,
            HASH_ENTER,
            null_mut(),
        );
    }
}

/*
 * destroy_colinfo_names_hash: destroy hash table when done with it
 */
unsafe fn destroy_colinfo_names_hash(colinfo: *mut deparse_columns) {
    if !(*colinfo).names_hash.is_null() {
        hash_destroy((*colinfo).names_hash);
        (*colinfo).names_hash = null_mut();
    }
}

/*
 * identify_join_columns: figure out where columns of a join come from
 *
 * Fills the join-specific fields of the colinfo struct, except for
 * usingNames which is filled later.
 */
unsafe fn identify_join_columns(
    j: *mut JoinExpr,
    jrte: *mut RangeTblEntry,
    colinfo: *mut deparse_columns,
) {
    pg_func!(identify_join_columns);
    let numjoincols: c_int;
    let mut jcolno: c_int;
    let mut rcolno: c_int;
    let mut lc: *mut ListCell;

    /* Extract left/right child RT indexes */
    if IsA((*j).larg, T_RangeTblRef) {
        (*colinfo).leftrti = (*((*j).larg as *mut RangeTblRef)).rtindex;
    } else if IsA((*j).larg, T_JoinExpr) {
        (*colinfo).leftrti = (*((*j).larg as *mut JoinExpr)).rtindex;
    } else {
        elog!(
            ERROR,
            "unrecognized node type in jointree: %d",
            nodeTag((*j).larg) as c_int
        );
    }
    if IsA((*j).rarg, T_RangeTblRef) {
        (*colinfo).rightrti = (*((*j).rarg as *mut RangeTblRef)).rtindex;
    } else if IsA((*j).rarg, T_JoinExpr) {
        (*colinfo).rightrti = (*((*j).rarg as *mut JoinExpr)).rtindex;
    } else {
        elog!(
            ERROR,
            "unrecognized node type in jointree: %d",
            nodeTag((*j).rarg) as c_int
        );
    }

    /* Assert children will be processed earlier than join in second pass */
    Assert!((*colinfo).leftrti < (*j).rtindex);
    Assert!((*colinfo).rightrti < (*j).rtindex);

    /* Initialize result arrays with zeroes */
    numjoincols = list_length((*jrte).joinaliasvars);
    Assert!(numjoincols == list_length((*(*jrte).eref).colnames));
    /* int * size_t is computed in size_t */
    (*colinfo).leftattnos =
        palloc0((numjoincols as Size).wrapping_mul(size_of::<c_int>())) as *mut c_int;
    (*colinfo).rightattnos =
        palloc0((numjoincols as Size).wrapping_mul(size_of::<c_int>())) as *mut c_int;

    /*
     * Deconstruct RTE's joinleftcols/joinrightcols into desired format.
     * Recall that the column(s) merged due to USING are the first column(s)
     * of the join output.  We need not do anything special while scanning
     * joinleftcols, but while scanning joinrightcols we must distinguish
     * merged from unmerged columns.
     */
    jcolno = 0;
    foreach!(lc, (*jrte).joinleftcols, {
        let leftattno: c_int = *lfirst_int(lc);

        *(*colinfo).leftattnos.offset(jcolno as isize) = leftattno;
        jcolno += 1;
    });
    rcolno = 0;
    foreach!(lc, (*jrte).joinrightcols, {
        let rightattno: c_int = *lfirst_int(lc);

        if rcolno < (*jrte).joinmergedcols {
            /* merged column? */
            *(*colinfo).rightattnos.offset(rcolno as isize) = rightattno;
        } else {
            *(*colinfo).rightattnos.offset(jcolno as isize) = rightattno;
            jcolno += 1;
        }
        rcolno += 1;
    });
    Assert!(jcolno == numjoincols);
}

/*
 * get_rtable_name: convenience function to get a previously assigned RTE alias
 *
 * The RTE must belong to the topmost namespace level in "context".
 */
unsafe fn get_rtable_name(rtindex: c_int, context: *mut deparse_context) -> *mut c_char {
    let dpns: *mut deparse_namespace = *linitial((*context).namespaces) as *mut deparse_namespace;

    Assert!(rtindex > 0 && rtindex <= list_length((*dpns).rtable_names));
    return list_nth((*dpns).rtable_names, rtindex - 1) as *mut c_char;
}

/*
 * set_deparse_plan: set up deparse_namespace to parse subexpressions
 * of a given Plan node
 *
 * This sets the plan, outer_plan, inner_plan, outer_tlist, inner_tlist,
 * index_tlist, ret_old_alias, and ret_new_alias fields as appropriate.
 * Caller must already have adjusted the ancestors list if necessary.
 * Note that the rtable, subplans, and ctes fields do not need to change
 * when shifting attention to different plan nodes in a single plan tree.
 */
unsafe fn set_deparse_plan(dpns: *mut deparse_namespace, plan: *mut Plan) {
    (*dpns).plan = plan;

    /*
     * We special-case Append and MergeAppend to pretend that the first child
     * plan is the OUTER referent; we have to interpret OUTER Vars in their
     * tlists according to one of the children, and the first one is the most
     * natural choice.
     */
    if IsA(plan, T_Append) {
        (*dpns).outer_plan = *linitial((*(plan as *mut Append)).appendplans) as *mut Plan;
    } else if IsA(plan, T_MergeAppend) {
        (*dpns).outer_plan = *linitial((*(plan as *mut MergeAppend)).mergeplans) as *mut Plan;
    } else {
        (*dpns).outer_plan = outerPlan(plan);
    }

    if !(*dpns).outer_plan.is_null() {
        (*dpns).outer_tlist = (*(*dpns).outer_plan).targetlist;
    } else {
        (*dpns).outer_tlist = NIL;
    }

    /*
     * For a SubqueryScan, pretend the subplan is INNER referent.  (We don't
     * use OUTER because that could someday conflict with the normal meaning.)
     * Likewise, for a CteScan, pretend the subquery's plan is INNER referent.
     * For a WorkTableScan, locate the parent RecursiveUnion plan node and use
     * that as INNER referent.
     *
     * For MERGE, pretend the ModifyTable's source plan (its outer plan) is
     * INNER referent.  This is the join from the target relation to the data
     * source, and all INNER_VAR Vars in other parts of the query refer to its
     * targetlist.
     *
     * For ON CONFLICT DO SELECT/UPDATE we just need the inner tlist to point
     * to the excluded expression's tlist. (Similar to the SubqueryScan we
     * don't want to reuse OUTER, it's used for RETURNING in some modify table
     * cases, although not INSERT .. CONFLICT).
     */
    if IsA(plan, T_SubqueryScan) {
        (*dpns).inner_plan = (*(plan as *mut SubqueryScan)).subplan;
    } else if IsA(plan, T_CteScan) {
        (*dpns).inner_plan =
            list_nth((*dpns).subplans, (*(plan as *mut CteScan)).ctePlanId - 1) as *mut Plan;
    } else if IsA(plan, T_WorkTableScan) {
        (*dpns).inner_plan = find_recursive_union(dpns, plan as *mut WorkTableScan);
    } else if IsA(plan, T_ModifyTable) {
        if (*(plan as *mut ModifyTable)).operation == CMD_MERGE {
            (*dpns).inner_plan = outerPlan(plan);
        } else {
            (*dpns).inner_plan = plan;
        }
    } else {
        (*dpns).inner_plan = innerPlan(plan);
    }

    if IsA(plan, T_ModifyTable) && (*(plan as *mut ModifyTable)).operation == CMD_INSERT {
        (*dpns).inner_tlist = (*(plan as *mut ModifyTable)).exclRelTlist;
    } else if !(*dpns).inner_plan.is_null() {
        (*dpns).inner_tlist = (*(*dpns).inner_plan).targetlist;
    } else {
        (*dpns).inner_tlist = NIL;
    }

    /* Set up referent for INDEX_VAR Vars, if needed */
    if IsA(plan, T_IndexOnlyScan) {
        (*dpns).index_tlist = (*(plan as *mut IndexOnlyScan)).indextlist;
    } else if IsA(plan, T_ForeignScan) {
        (*dpns).index_tlist = (*(plan as *mut ForeignScan)).fdw_scan_tlist;
    } else if IsA(plan, T_CustomScan) {
        (*dpns).index_tlist = (*(plan as *mut CustomScan)).custom_scan_tlist;
    } else {
        (*dpns).index_tlist = NIL;
    }

    /* Set up table aliases for OLD and NEW in RETURNING */
    if IsA(plan, T_ModifyTable) {
        (*dpns).ret_old_alias = (*(plan as *mut ModifyTable)).returningOldAlias;
        (*dpns).ret_new_alias = (*(plan as *mut ModifyTable)).returningNewAlias;
    } else {
        (*dpns).ret_new_alias = null_mut();
        (*dpns).ret_old_alias = (*dpns).ret_new_alias;
    }
}

/*
 * Locate the ancestor plan node that is the RecursiveUnion generating
 * the WorkTableScan's work table.  We can match on wtParam, since that
 * should be unique within the plan tree.
 */
unsafe fn find_recursive_union(
    dpns: *mut deparse_namespace,
    wtscan: *mut WorkTableScan,
) -> *mut Plan {
    pg_func!(find_recursive_union);
    let mut lc: *mut ListCell;

    foreach!(lc, (*dpns).ancestors, {
        let ancestor: *mut Plan = *lfirst(lc) as *mut Plan;

        if IsA(ancestor, T_RecursiveUnion)
            && (*(ancestor as *mut RecursiveUnion)).wtParam == (*wtscan).wtParam
        {
            return ancestor;
        }
    });
    elog!(
        ERROR,
        "could not find RecursiveUnion for WorkTableScan with wtParam %d",
        (*wtscan).wtParam
    );
    /* (the C's "return NULL" is unreachable) */
}

/*
 * push_child_plan: temporarily transfer deparsing attention to a child plan
 *
 * When expanding an OUTER_VAR or INNER_VAR reference, we must adjust the
 * deparse context in case the referenced expression itself uses
 * OUTER_VAR/INNER_VAR.  We modify the top stack entry in-place to avoid
 * affecting levelsup issues (although in a Plan tree there really shouldn't
 * be any).
 *
 * Caller must provide a local deparse_namespace variable to save the
 * previous state for pop_child_plan.
 */
unsafe fn push_child_plan(
    dpns: *mut deparse_namespace,
    plan: *mut Plan,
    save_dpns: *mut deparse_namespace,
) {
    /* Save state for restoration later */
    /* (the C's struct assignment: a bitwise copy) */
    *save_dpns = core::ptr::read(dpns);

    /* Link current plan node into ancestors list */
    (*dpns).ancestors = lcons((*dpns).plan as *mut c_void, (*dpns).ancestors);

    /* Set attention on selected child */
    set_deparse_plan(dpns, plan);
}

/*
 * pop_child_plan: undo the effects of push_child_plan
 */
unsafe fn pop_child_plan(dpns: *mut deparse_namespace, save_dpns: *mut deparse_namespace) {
    let ancestors: *mut List;

    /* Get rid of ancestors list cell added by push_child_plan */
    ancestors = list_delete_first((*dpns).ancestors);

    /* Restore fields changed by push_child_plan */
    *dpns = core::ptr::read(save_dpns);

    /* Make sure dpns->ancestors is right (may be unnecessary) */
    (*dpns).ancestors = ancestors;
}

/*
 * push_ancestor_plan: temporarily transfer deparsing attention to an
 * ancestor plan
 *
 * When expanding a Param reference, we must adjust the deparse context
 * to match the plan node that contains the expression being printed;
 * otherwise we'd fail if that expression itself contains a Param or
 * OUTER_VAR/INNER_VAR/INDEX_VAR variable.
 *
 * The target ancestor is conveniently identified by the ListCell holding it
 * in dpns->ancestors.
 *
 * Caller must provide a local deparse_namespace variable to save the
 * previous state for pop_ancestor_plan.
 */
unsafe fn push_ancestor_plan(
    dpns: *mut deparse_namespace,
    ancestor_cell: *mut ListCell,
    save_dpns: *mut deparse_namespace,
) {
    let plan: *mut Plan = *lfirst(ancestor_cell) as *mut Plan;

    /* Save state for restoration later */
    /* (the C's struct assignment: a bitwise copy) */
    *save_dpns = core::ptr::read(dpns);

    /* Build a new ancestor list with just this node's ancestors */
    (*dpns).ancestors = list_copy_tail(
        (*dpns).ancestors,
        list_cell_number((*dpns).ancestors, ancestor_cell) + 1,
    );

    /* Set attention on selected ancestor */
    set_deparse_plan(dpns, plan);
}

/*
 * pop_ancestor_plan: undo the effects of push_ancestor_plan
 */
unsafe fn pop_ancestor_plan(dpns: *mut deparse_namespace, save_dpns: *mut deparse_namespace) {
    /* Free the ancestor list made in push_ancestor_plan */
    list_free((*dpns).ancestors);

    /* Restore fields changed by push_ancestor_plan */
    *dpns = core::ptr::read(save_dpns);
}

/* ----------
 * make_ruledef			- reconstruct the CREATE RULE command
 *				  for a given pg_rewrite tuple
 * ----------
 */
unsafe fn make_ruledef(
    buf: StringInfo,
    ruletup: HeapTuple,
    rulettc: TupleDesc,
    prettyFlags: c_int,
) {
    pg_func!(make_ruledef);
    let rulename: *mut c_char;
    let ev_type: c_char;
    let ev_class: Oid;
    let is_instead: bool;
    let ev_qual: *mut c_char;
    let ev_action: *mut c_char;
    let actions: *mut List;
    let ev_relation: Relation;
    let mut viewResultDesc: TupleDesc = null_mut();
    let mut fno: c_int;
    let mut dat: Datum;
    let mut isnull: bool = false;

    /*
     * Get the attribute values from the rules tuple
     */
    fno = SPI_fnumber(rulettc, c"rulename".as_ptr());
    dat = SPI_getbinval(ruletup, rulettc, fno, &raw mut isnull);
    Assert!(!isnull);
    rulename = NameStr(DatumGetName(dat));

    fno = SPI_fnumber(rulettc, c"ev_type".as_ptr());
    dat = SPI_getbinval(ruletup, rulettc, fno, &raw mut isnull);
    Assert!(!isnull);
    ev_type = DatumGetChar(dat);

    fno = SPI_fnumber(rulettc, c"ev_class".as_ptr());
    dat = SPI_getbinval(ruletup, rulettc, fno, &raw mut isnull);
    Assert!(!isnull);
    ev_class = DatumGetObjectId(dat);

    fno = SPI_fnumber(rulettc, c"is_instead".as_ptr());
    dat = SPI_getbinval(ruletup, rulettc, fno, &raw mut isnull);
    Assert!(!isnull);
    is_instead = DatumGetBool(dat);

    fno = SPI_fnumber(rulettc, c"ev_qual".as_ptr());
    ev_qual = SPI_getvalue(ruletup, rulettc, fno);
    Assert!(!ev_qual.is_null());

    fno = SPI_fnumber(rulettc, c"ev_action".as_ptr());
    ev_action = SPI_getvalue(ruletup, rulettc, fno);
    Assert!(!ev_action.is_null());
    actions = stringToNode(ev_action) as *mut List;
    if actions == NIL {
        elog!(ERROR, "invalid empty ev_action list");
    }

    ev_relation = table_open(ev_class, AccessShareLock);

    /*
     * Build the rules definition text
     */
    appendStringInfo!(buf, "CREATE RULE %s AS", quote_identifier(rulename));

    if (prettyFlags & PRETTYFLAG_INDENT) != 0 {
        appendStringInfoString(buf, c"\n    ON ".as_ptr());
    } else {
        appendStringInfoString(buf, c" ON ".as_ptr());
    }

    /* The event the rule is fired for */
    match ev_type as u8 {
        b'1' => {
            appendStringInfoString(buf, c"SELECT".as_ptr());
            viewResultDesc = RelationGetDescr(ev_relation);
        }

        b'2' => {
            appendStringInfoString(buf, c"UPDATE".as_ptr());
        }

        b'3' => {
            appendStringInfoString(buf, c"INSERT".as_ptr());
        }

        b'4' => {
            appendStringInfoString(buf, c"DELETE".as_ptr());
        }

        _ => {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!(
                    "rule \"%s\" has unsupported event type %d",
                    rulename,
                    ev_type as c_int
                )
            );
        }
    }

    /* The relation the rule is fired on */
    appendStringInfo!(
        buf,
        " TO %s",
        if (prettyFlags & PRETTYFLAG_SCHEMA) != 0 {
            generate_relation_name(ev_class, NIL)
        } else {
            generate_qualified_relation_name(ev_class)
        }
    );

    /* If the rule has an event qualification, add it */
    if strcmp(ev_qual, c"<>".as_ptr()) != 0 {
        let qual: *mut Node;
        let mut query: *mut Query;
        let mut context = MaybeUninit::<deparse_context>::uninit();
        let mut dpns = MaybeUninit::<deparse_namespace>::uninit();

        if (prettyFlags & PRETTYFLAG_INDENT) != 0 {
            appendStringInfoString(buf, c"\n  ".as_ptr());
        }
        appendStringInfoString(buf, c" WHERE ".as_ptr());

        qual = stringToNode(ev_qual) as *mut Node;

        /*
         * We need to make a context for recognizing any Vars in the qual
         * (which can only be references to OLD and NEW).  Use the rtable of
         * the first query in the action list for this purpose.
         */
        query = *linitial(actions) as *mut Query;

        /*
         * If the action is INSERT...SELECT, OLD/NEW have been pushed down
         * into the SELECT, and that's what we need to look at. (Ugly kluge
         * ... try to fix this when we redesign querytrees.)
         */
        query = getInsertSelectQuery(query, null_mut());

        /* Must acquire locks right away; see notes in get_query_def() */
        AcquireRewriteLocks(query, false, false);

        (*context.as_mut_ptr()).buf = buf;
        (*context.as_mut_ptr()).namespaces = list_make1(dpns.as_mut_ptr());
        (*context.as_mut_ptr()).resultDesc = null_mut();
        (*context.as_mut_ptr()).targetList = NIL;
        (*context.as_mut_ptr()).windowClause = NIL;
        (*context.as_mut_ptr()).varprefix = list_length((*query).rtable) != 1;
        (*context.as_mut_ptr()).prettyFlags = prettyFlags;
        (*context.as_mut_ptr()).wrapColumn = WRAP_COLUMN_DEFAULT;
        (*context.as_mut_ptr()).indentLevel = PRETTYINDENT_STD;
        (*context.as_mut_ptr()).colNamesVisible = true;
        (*context.as_mut_ptr()).inGroupBy = false;
        (*context.as_mut_ptr()).varInOrderBy = false;
        (*context.as_mut_ptr()).appendparents = null_mut();

        set_deparse_for_query(dpns.as_mut_ptr(), query, NIL);

        get_rule_expr(qual, context.as_mut_ptr(), false);
    }

    appendStringInfoString(buf, c" DO ".as_ptr());

    /* The INSTEAD keyword (if so) */
    if is_instead {
        appendStringInfoString(buf, c"INSTEAD ".as_ptr());
    }

    /* Finally the rules actions */
    if list_length(actions) > 1 {
        let mut action: *mut ListCell;
        let mut query: *mut Query;

        appendStringInfoChar(buf, b'(' as c_char);
        foreach!(action, actions, {
            query = *lfirst(action) as *mut Query;
            get_query_def(
                query,
                buf,
                NIL,
                viewResultDesc,
                true,
                prettyFlags,
                WRAP_COLUMN_DEFAULT,
                0,
            );
            if prettyFlags != 0 {
                appendStringInfoString(buf, c";\n".as_ptr());
            } else {
                appendStringInfoString(buf, c"; ".as_ptr());
            }
        });
        appendStringInfoString(buf, c");".as_ptr());
    } else {
        let query: *mut Query;

        query = *linitial(actions) as *mut Query;
        get_query_def(
            query,
            buf,
            NIL,
            viewResultDesc,
            true,
            prettyFlags,
            WRAP_COLUMN_DEFAULT,
            0,
        );
        appendStringInfoChar(buf, b';' as c_char);
    }

    table_close(ev_relation, AccessShareLock);
}

/* ----------
 * make_viewdef			- reconstruct the SELECT part of a
 *				  view rewrite rule
 * ----------
 */
unsafe fn make_viewdef(
    buf: StringInfo,
    ruletup: HeapTuple,
    rulettc: TupleDesc,
    prettyFlags: c_int,
    wrapColumn: c_int,
) {
    let query: *mut Query;
    let ev_type: c_char;
    let ev_class: Oid;
    let is_instead: bool;
    let ev_qual: *mut c_char;
    let ev_action: *mut c_char;
    let actions: *mut List;
    let ev_relation: Relation;
    let mut fno: c_int;
    let mut dat: Datum;
    let mut isnull: bool = false;

    /*
     * Get the attribute values from the rules tuple
     */
    fno = SPI_fnumber(rulettc, c"ev_type".as_ptr());
    dat = SPI_getbinval(ruletup, rulettc, fno, &raw mut isnull);
    Assert!(!isnull);
    ev_type = DatumGetChar(dat);

    fno = SPI_fnumber(rulettc, c"ev_class".as_ptr());
    dat = SPI_getbinval(ruletup, rulettc, fno, &raw mut isnull);
    Assert!(!isnull);
    ev_class = DatumGetObjectId(dat);

    fno = SPI_fnumber(rulettc, c"is_instead".as_ptr());
    dat = SPI_getbinval(ruletup, rulettc, fno, &raw mut isnull);
    Assert!(!isnull);
    is_instead = DatumGetBool(dat);

    fno = SPI_fnumber(rulettc, c"ev_qual".as_ptr());
    ev_qual = SPI_getvalue(ruletup, rulettc, fno);
    Assert!(!ev_qual.is_null());

    fno = SPI_fnumber(rulettc, c"ev_action".as_ptr());
    ev_action = SPI_getvalue(ruletup, rulettc, fno);
    Assert!(!ev_action.is_null());
    actions = stringToNode(ev_action) as *mut List;

    if list_length(actions) != 1 {
        /* keep output buffer empty and leave */
        return;
    }

    query = *linitial(actions) as *mut Query;

    if ev_type != b'1' as c_char
        || !is_instead
        || strcmp(ev_qual, c"<>".as_ptr()) != 0
        || (*query).commandType != CMD_SELECT
    {
        /* keep output buffer empty and leave */
        return;
    }

    ev_relation = table_open(ev_class, AccessShareLock);

    get_query_def(
        query,
        buf,
        NIL,
        RelationGetDescr(ev_relation),
        true,
        prettyFlags,
        wrapColumn,
        0,
    );
    appendStringInfoChar(buf, b';' as c_char);

    table_close(ev_relation, AccessShareLock);
}

/* ----------
 * get_query_def			- Parse back one query parsetree
 *
 * query: parsetree to be displayed
 * buf: output text is appended to buf
 * parentnamespace: list (initially empty) of outer-level deparse_namespace's
 * resultDesc: if not NULL, the output tuple descriptor for the view
 *		represented by a SELECT query.  We use the column names from it
 *		to label SELECT output columns, in preference to names in the query
 * colNamesVisible: true if the surrounding context cares about the output
 *		column names at all (as, for example, an EXISTS() context does not);
 *		when false, we can suppress dummy column labels such as "?column?"
 * prettyFlags: bitmask of PRETTYFLAG_XXX options
 * wrapColumn: maximum line length, or -1 to disable wrapping
 * startIndent: initial indentation amount
 * ----------
 */
#[allow(clippy::too_many_arguments)]
unsafe fn get_query_def(
    query: *mut Query,
    buf: StringInfo,
    parentnamespace: *mut List,
    resultDesc: TupleDesc,
    colNamesVisible: bool,
    prettyFlags: c_int,
    wrapColumn: c_int,
    startIndent: c_int,
) {
    pg_func!(get_query_def);
    let mut context = MaybeUninit::<deparse_context>::uninit();
    let mut dpns = MaybeUninit::<deparse_namespace>::uninit();
    let rtable_size: c_int;

    /* Guard against excessively long or deeply-nested queries */
    CHECK_FOR_INTERRUPTS();
    check_stack_depth();

    rtable_size = if (*query).hasGroupRTE {
        list_length((*query).rtable) - 1
    } else {
        list_length((*query).rtable)
    };

    /*
     * Replace any Vars in the query's targetlist and havingQual that
     * reference GROUP outputs with the underlying grouping expressions.
     *
     * We can safely pass NULL for the root here.  Preserving varnullingrels
     * makes no difference to the deparsed source text.
     */
    if (*query).hasGroupRTE {
        (*query).targetList =
            flatten_group_exprs(null_mut(), query, (*query).targetList as *mut Node) as *mut List;
        (*query).havingQual = flatten_group_exprs(null_mut(), query, (*query).havingQual);
    }

    /*
     * Before we begin to examine the query, acquire locks on referenced
     * relations, and fix up deleted columns in JOIN RTEs.  This ensures
     * consistent results.  Note we assume it's OK to scribble on the passed
     * querytree!
     *
     * We are only deparsing the query (we are not about to execute it), so we
     * only need AccessShareLock on the relations it mentions.
     */
    AcquireRewriteLocks(query, false, false);

    (*context.as_mut_ptr()).buf = buf;
    (*context.as_mut_ptr()).namespaces =
        lcons(dpns.as_mut_ptr() as *mut c_void, list_copy(parentnamespace));
    (*context.as_mut_ptr()).resultDesc = null_mut();
    (*context.as_mut_ptr()).targetList = NIL;
    (*context.as_mut_ptr()).windowClause = NIL;
    (*context.as_mut_ptr()).varprefix = parentnamespace != NIL || rtable_size != 1;
    (*context.as_mut_ptr()).prettyFlags = prettyFlags;
    (*context.as_mut_ptr()).wrapColumn = wrapColumn;
    (*context.as_mut_ptr()).indentLevel = startIndent;
    (*context.as_mut_ptr()).colNamesVisible = colNamesVisible;
    (*context.as_mut_ptr()).inGroupBy = false;
    (*context.as_mut_ptr()).varInOrderBy = false;
    (*context.as_mut_ptr()).appendparents = null_mut();

    set_deparse_for_query(dpns.as_mut_ptr(), query, parentnamespace);

    match (*query).commandType {
        CMD_SELECT => {
            /* We set context.resultDesc only if it's a SELECT */
            (*context.as_mut_ptr()).resultDesc = resultDesc;
            get_select_query_def(query, context.as_mut_ptr());
        }

        CMD_UPDATE => {
            get_update_query_def(query, context.as_mut_ptr());
        }

        CMD_INSERT => {
            get_insert_query_def(query, context.as_mut_ptr());
        }

        CMD_DELETE => {
            get_delete_query_def(query, context.as_mut_ptr());
        }

        CMD_MERGE => {
            get_merge_query_def(query, context.as_mut_ptr());
        }

        CMD_NOTHING => {
            appendStringInfoString(buf, c"NOTHING".as_ptr());
        }

        CMD_UTILITY => {
            get_utility_query_def(query, context.as_mut_ptr());
        }

        _ => {
            elog!(
                ERROR,
                "unrecognized query command type: %d",
                (*query).commandType as c_int
            );
        }
    }
}

/* ----------
 * get_values_def			- Parse back a VALUES list
 * ----------
 */
unsafe fn get_values_def(values_lists: *mut List, context: *mut deparse_context) {
    let buf: StringInfo = (*context).buf;
    let mut first_list: bool = true;
    let mut vtl: *mut ListCell;

    appendStringInfoString(buf, c"VALUES ".as_ptr());

    foreach!(vtl, values_lists, {
        let sublist: *mut List = *lfirst(vtl) as *mut List;
        let mut first_col: bool = true;
        let mut lc: *mut ListCell;

        if first_list {
            first_list = false;
        } else {
            appendStringInfoString(buf, c", ".as_ptr());
        }

        appendStringInfoChar(buf, b'(' as c_char);
        foreach!(lc, sublist, {
            let col: *mut Node = *lfirst(lc) as *mut Node;

            if first_col {
                first_col = false;
            } else {
                appendStringInfoChar(buf, b',' as c_char);
            }

            /*
             * Print the value.  Whole-row Vars need special treatment.
             */
            get_rule_expr_toplevel(col, context, false);
        });
        appendStringInfoChar(buf, b')' as c_char);
    });
}

/* ----------
 * get_with_clause			- Parse back a WITH clause
 * ----------
 */
unsafe fn get_with_clause(query: *mut Query, context: *mut deparse_context) {
    let buf: StringInfo = (*context).buf;
    let mut sep: *const c_char;
    let mut l: *mut ListCell;

    if (*query).cteList == NIL {
        return;
    }

    if PRETTY_INDENT(context) != 0 {
        (*context).indentLevel += PRETTYINDENT_STD;
        appendStringInfoChar(buf, b' ' as c_char);
    }

    if (*query).hasRecursive {
        sep = c"WITH RECURSIVE ".as_ptr();
    } else {
        sep = c"WITH ".as_ptr();
    }
    foreach!(l, (*query).cteList, {
        let cte: *mut CommonTableExpr = *lfirst(l) as *mut CommonTableExpr;

        appendStringInfoString(buf, sep);
        appendStringInfoString(buf, quote_identifier((*cte).ctename));
        if !(*cte).aliascolnames.is_null() {
            let mut first: bool = true;
            let mut col: *mut ListCell;

            appendStringInfoChar(buf, b'(' as c_char);
            foreach!(col, (*cte).aliascolnames, {
                if first {
                    first = false;
                } else {
                    appendStringInfoString(buf, c", ".as_ptr());
                }
                appendStringInfoString(buf, quote_identifier(strVal(*lfirst(col))));
            });
            appendStringInfoChar(buf, b')' as c_char);
        }
        appendStringInfoString(buf, c" AS ".as_ptr());
        match (*cte).ctematerialized {
            CTEMaterializeDefault => {}
            CTEMaterializeAlways => {
                appendStringInfoString(buf, c"MATERIALIZED ".as_ptr());
            }
            CTEMaterializeNever => {
                appendStringInfoString(buf, c"NOT MATERIALIZED ".as_ptr());
            }
            _ => {}
        }
        appendStringInfoChar(buf, b'(' as c_char);
        if PRETTY_INDENT(context) != 0 {
            appendContextKeyword(context, c"".as_ptr(), 0, 0, 0);
        }
        get_query_def(
            (*cte).ctequery as *mut Query,
            buf,
            (*context).namespaces,
            null_mut(),
            true,
            (*context).prettyFlags,
            (*context).wrapColumn,
            (*context).indentLevel,
        );
        if PRETTY_INDENT(context) != 0 {
            appendContextKeyword(context, c"".as_ptr(), 0, 0, 0);
        }
        appendStringInfoChar(buf, b')' as c_char);

        if !(*cte).search_clause.is_null() {
            let mut first: bool = true;
            let mut lc: *mut ListCell;

            appendStringInfo!(
                buf,
                " SEARCH %s FIRST BY ",
                if (*(*cte).search_clause).search_breadth_first {
                    c"BREADTH".as_ptr()
                } else {
                    c"DEPTH".as_ptr()
                }
            );

            foreach!(lc, (*(*cte).search_clause).search_col_list, {
                if first {
                    first = false;
                } else {
                    appendStringInfoString(buf, c", ".as_ptr());
                }
                appendStringInfoString(buf, quote_identifier(strVal(*lfirst(lc))));
            });

            appendStringInfo!(
                buf,
                " SET %s",
                quote_identifier((*(*cte).search_clause).search_seq_column)
            );
        }

        if !(*cte).cycle_clause.is_null() {
            let mut first: bool = true;
            let mut lc: *mut ListCell;

            appendStringInfoString(buf, c" CYCLE ".as_ptr());

            foreach!(lc, (*(*cte).cycle_clause).cycle_col_list, {
                if first {
                    first = false;
                } else {
                    appendStringInfoString(buf, c", ".as_ptr());
                }
                appendStringInfoString(buf, quote_identifier(strVal(*lfirst(lc))));
            });

            appendStringInfo!(
                buf,
                " SET %s",
                quote_identifier((*(*cte).cycle_clause).cycle_mark_column)
            );

            {
                let cmv: *mut Const =
                    castNode::<Const, Node>(T_Const, (*(*cte).cycle_clause).cycle_mark_value);
                let cmd: *mut Const =
                    castNode::<Const, Node>(T_Const, (*(*cte).cycle_clause).cycle_mark_default);

                if !((*cmv).consttype == BOOLOID as Oid
                    && !(*cmv).constisnull
                    && DatumGetBool((*cmv).constvalue) == true
                    && (*cmd).consttype == BOOLOID as Oid
                    && !(*cmd).constisnull
                    && DatumGetBool((*cmd).constvalue) == false)
                {
                    appendStringInfoString(buf, c" TO ".as_ptr());
                    get_rule_expr((*(*cte).cycle_clause).cycle_mark_value, context, false);
                    appendStringInfoString(buf, c" DEFAULT ".as_ptr());
                    get_rule_expr((*(*cte).cycle_clause).cycle_mark_default, context, false);
                }
            }

            appendStringInfo!(
                buf,
                " USING %s",
                quote_identifier((*(*cte).cycle_clause).cycle_path_column)
            );
        }

        sep = c", ".as_ptr();
    });

    if PRETTY_INDENT(context) != 0 {
        (*context).indentLevel -= PRETTYINDENT_STD;
        appendContextKeyword(context, c"".as_ptr(), 0, 0, 0);
    } else {
        appendStringInfoChar(buf, b' ' as c_char);
    }
}

/* ----------
 * get_select_query_def			- Parse back a SELECT parsetree
 * ----------
 */
unsafe fn get_select_query_def(query: *mut Query, context: *mut deparse_context) {
    let buf: StringInfo = (*context).buf;
    let force_colno: bool;
    let mut l: *mut ListCell;

    /* Insert the WITH clause if given */
    get_with_clause(query, context);

    /* Subroutines may need to consult the SELECT targetlist and windowClause */
    (*context).targetList = (*query).targetList;
    (*context).windowClause = (*query).windowClause;

    /*
     * If the Query node has a setOperations tree, then it's the top level of
     * a UNION/INTERSECT/EXCEPT query; only the WITH, ORDER BY and LIMIT
     * fields are interesting in the top query itself.
     */
    if !(*query).setOperations.is_null() {
        get_setop_query((*query).setOperations, query, context);
        /* ORDER BY clauses must be simple in this case */
        force_colno = true;
    } else {
        get_basic_select_query(query, context);
        force_colno = false;
    }

    /* Add the ORDER BY clause if given */
    if (*query).sortClause != NIL {
        appendContextKeyword(
            context,
            c" ORDER BY ".as_ptr(),
            -PRETTYINDENT_STD,
            PRETTYINDENT_STD,
            1,
        );
        get_rule_orderby(
            (*query).sortClause,
            (*query).targetList,
            force_colno,
            context,
        );
    }

    /*
     * Add the LIMIT/OFFSET clauses if given. If non-default options, use the
     * standard spelling of LIMIT.
     */
    if !(*query).limitOffset.is_null() {
        appendContextKeyword(
            context,
            c" OFFSET ".as_ptr(),
            -PRETTYINDENT_STD,
            PRETTYINDENT_STD,
            0,
        );
        get_rule_expr((*query).limitOffset, context, false);
    }
    if !(*query).limitCount.is_null() {
        if (*query).limitOption == LIMIT_OPTION_WITH_TIES {
            /*
             * The limitCount arg is a c_expr, so it needs parens. Simple
             * literals and function expressions would not need parens, but
             * unfortunately it's hard to tell if the expression will be
             * printed as a simple literal like 123 or as a typecast
             * expression, like '-123'::int4. The grammar accepts the former
             * without quoting, but not the latter.
             */
            appendContextKeyword(
                context,
                c" FETCH FIRST ".as_ptr(),
                -PRETTYINDENT_STD,
                PRETTYINDENT_STD,
                0,
            );
            appendStringInfoChar(buf, b'(' as c_char);
            get_rule_expr((*query).limitCount, context, false);
            appendStringInfoChar(buf, b')' as c_char);
            appendStringInfoString(buf, c" ROWS WITH TIES".as_ptr());
        } else {
            appendContextKeyword(
                context,
                c" LIMIT ".as_ptr(),
                -PRETTYINDENT_STD,
                PRETTYINDENT_STD,
                0,
            );
            if IsA((*query).limitCount, T_Const)
                && (*((*query).limitCount as *mut Const)).constisnull
            {
                appendStringInfoString(buf, c"ALL".as_ptr());
            } else {
                get_rule_expr((*query).limitCount, context, false);
            }
        }
    }

    /* Add FOR [KEY] UPDATE/SHARE clauses if present */
    if (*query).hasForUpdate {
        foreach!(l, (*query).rowMarks, {
            let rc: *mut RowMarkClause = *lfirst(l) as *mut RowMarkClause;

            /* don't print implicit clauses */
            if (*rc).pushedDown {
                continue;
            }

            appendContextKeyword(
                context,
                get_lock_clause_strength((*rc).strength),
                -PRETTYINDENT_STD,
                PRETTYINDENT_STD,
                0,
            );

            appendStringInfo!(
                buf,
                " OF %s",
                quote_identifier(get_rtable_name((*rc).rti as c_int, context))
            );
            if (*rc).waitPolicy == LockWaitError {
                appendStringInfoString(buf, c" NOWAIT".as_ptr());
            } else if (*rc).waitPolicy == LockWaitSkip {
                appendStringInfoString(buf, c" SKIP LOCKED".as_ptr());
            }
        });
    }
}

unsafe fn get_lock_clause_strength(strength: LockClauseStrength) -> *mut c_char {
    pg_func!(get_lock_clause_strength);
    match strength {
        LCS_NONE => {
            /* we intentionally throw an error for LCS_NONE */
            elog!(
                ERROR,
                "unrecognized LockClauseStrength %d",
                strength as c_int
            );
        }
        LCS_FORKEYSHARE => return c" FOR KEY SHARE".as_ptr().cast_mut(),
        LCS_FORSHARE => return c" FOR SHARE".as_ptr().cast_mut(),
        LCS_FORNOKEYUPDATE => return c" FOR NO KEY UPDATE".as_ptr().cast_mut(),
        LCS_FORUPDATE => return c" FOR UPDATE".as_ptr().cast_mut(),
        _ => {}
    }
    return null_mut(); /* keep compiler quiet */
}

/*
 * Detect whether query looks like SELECT ... FROM VALUES(),
 * with no need to rename the output columns of the VALUES RTE.
 * If so, return the VALUES RTE.  Otherwise return NULL.
 */
unsafe fn get_simple_values_rte(query: *mut Query, resultDesc: TupleDesc) -> *mut RangeTblEntry {
    let mut result: *mut RangeTblEntry = null_mut();
    let mut lc: *mut ListCell;

    /*
     * We want to detect a match even if the Query also contains OLD or NEW
     * rule RTEs.  So the idea is to scan the rtable and see if there is only
     * one inFromCl RTE that is a VALUES RTE.
     */
    foreach!(lc, (*query).rtable, {
        let rte: *mut RangeTblEntry = *lfirst(lc) as *mut RangeTblEntry;

        if (*rte).rtekind == RTE_VALUES && (*rte).inFromCl {
            if !result.is_null() {
                return null_mut(); /* multiple VALUES (probably not possible) */
            }
            result = rte;
        } else if (*rte).rtekind == RTE_RELATION && !(*rte).inFromCl {
            continue; /* ignore rule entries */
        } else {
            return null_mut(); /* something else -> not simple VALUES */
        }
    });

    /*
     * We don't need to check the targetlist in any great detail, because
     * parser/analyze.c will never generate a "bare" VALUES RTE --- they only
     * appear inside auto-generated sub-queries with very restricted
     * structure.  However, DefineView might have modified the tlist by
     * injecting new column aliases, or we might have some other column
     * aliases forced by a resultDesc.  We can only simplify if the RTE's
     * column names match the names that get_target_list() would select.
     */
    if !result.is_null() {
        let mut lcn: *mut ListCell;
        let mut colno: c_int;

        if list_length((*query).targetList) != list_length((*(*result).eref).colnames) {
            return null_mut(); /* this probably cannot happen */
        }
        colno = 0;
        forboth!(lc, (*query).targetList, lcn, (*(*result).eref).colnames, {
            let tle: *mut TargetEntry = *lfirst(lc) as *mut TargetEntry;
            let cname: *mut c_char = strVal(*lfirst(lcn));
            let colname: *mut c_char;

            if (*tle).resjunk {
                return null_mut(); /* this probably cannot happen */
            }

            /* compute name that get_target_list would use for column */
            colno += 1;
            if !resultDesc.is_null() && colno <= (*resultDesc).natts {
                colname = NameStr(&raw const (*TupleDescAttr(resultDesc, colno - 1)).attname);
            } else {
                colname = (*tle).resname;
            }

            /* does it match the VALUES RTE? */
            if colname.is_null() || strcmp(colname, cname) != 0 {
                return null_mut(); /* column name has been changed */
            }
        });
    }

    return result;
}

unsafe fn get_basic_select_query(query: *mut Query, context: *mut deparse_context) {
    let buf: StringInfo = (*context).buf;
    let values_rte: *mut RangeTblEntry;
    let mut sep: *const c_char;
    let mut l: *mut ListCell;

    if PRETTY_INDENT(context) != 0 {
        (*context).indentLevel += PRETTYINDENT_STD;
        appendStringInfoChar(buf, b' ' as c_char);
    }

    /*
     * If the query looks like SELECT * FROM (VALUES ...), then print just the
     * VALUES part.  This reverses what transformValuesClause() did at parse
     * time.
     */
    values_rte = get_simple_values_rte(query, (*context).resultDesc);
    if !values_rte.is_null() {
        get_values_def((*values_rte).values_lists, context);
        return;
    }

    /*
     * Build up the query string - first we say SELECT
     */
    if (*query).isReturn {
        appendStringInfoString(buf, c"RETURN".as_ptr());
    } else {
        appendStringInfoString(buf, c"SELECT".as_ptr());
    }

    /* Add the DISTINCT clause if given */
    if (*query).distinctClause != NIL {
        if (*query).hasDistinctOn {
            appendStringInfoString(buf, c" DISTINCT ON (".as_ptr());
            sep = c"".as_ptr();
            foreach!(l, (*query).distinctClause, {
                let srt: *mut SortGroupClause = *lfirst(l) as *mut SortGroupClause;

                appendStringInfoString(buf, sep);
                get_rule_sortgroupclause(
                    (*srt).tleSortGroupRef,
                    (*query).targetList,
                    false,
                    context,
                );
                sep = c", ".as_ptr();
            });
            appendStringInfoChar(buf, b')' as c_char);
        } else {
            appendStringInfoString(buf, c" DISTINCT".as_ptr());
        }
    }

    /* Then we tell what to select (the targetlist) */
    get_target_list((*query).targetList, context);

    /* Add the FROM clause if needed */
    get_from_clause(query, c" FROM ".as_ptr(), context);

    /* Add the WHERE clause if given */
    if !(*(*query).jointree).quals.is_null() {
        appendContextKeyword(
            context,
            c" WHERE ".as_ptr(),
            -PRETTYINDENT_STD,
            PRETTYINDENT_STD,
            1,
        );
        get_rule_expr((*(*query).jointree).quals, context, false);
    }

    /* Add the GROUP BY clause if given */
    if !(*query).groupClause.is_null() || !(*query).groupingSets.is_null() {
        let save_ingroupby: bool;

        appendContextKeyword(
            context,
            c" GROUP BY ".as_ptr(),
            -PRETTYINDENT_STD,
            PRETTYINDENT_STD,
            1,
        );
        if (*query).groupDistinct {
            appendStringInfoString(buf, c"DISTINCT ".as_ptr());
        }

        save_ingroupby = (*context).inGroupBy;
        (*context).inGroupBy = true;

        if (*query).groupingSets == NIL {
            sep = c"".as_ptr();
            foreach!(l, (*query).groupClause, {
                let grp: *mut SortGroupClause = *lfirst(l) as *mut SortGroupClause;

                appendStringInfoString(buf, sep);
                get_rule_sortgroupclause(
                    (*grp).tleSortGroupRef,
                    (*query).targetList,
                    false,
                    context,
                );
                sep = c", ".as_ptr();
            });
        } else {
            sep = c"".as_ptr();
            foreach!(l, (*query).groupingSets, {
                let grp: *mut GroupingSet = *lfirst(l) as *mut GroupingSet;

                appendStringInfoString(buf, sep);
                get_rule_groupingset(grp, (*query).targetList, true, context);
                sep = c", ".as_ptr();
            });
        }

        (*context).inGroupBy = save_ingroupby;
    }

    /* Add the HAVING clause if given */
    if !(*query).havingQual.is_null() {
        appendContextKeyword(
            context,
            c" HAVING ".as_ptr(),
            -PRETTYINDENT_STD,
            PRETTYINDENT_STD,
            0,
        );
        get_rule_expr((*query).havingQual, context, false);
    }

    /* Add the WINDOW clause if needed */
    if (*query).windowClause != NIL {
        get_rule_windowclause(query, context);
    }
}

/* ----------
 * get_target_list			- Parse back a SELECT target list
 *
 * This is also used for RETURNING lists in INSERT/UPDATE/DELETE/MERGE.
 * ----------
 */
unsafe fn get_target_list(targetList: *mut List, context: *mut deparse_context) {
    let buf: StringInfo = (*context).buf;
    let mut targetbuf = MaybeUninit::<StringInfoData>::uninit();
    let mut last_was_multiline: bool = false;
    let mut sep: *mut c_char;
    let mut colno: c_int;
    let mut l: *mut ListCell;

    /* we use targetbuf to hold each TLE's text temporarily */
    initStringInfo(targetbuf.as_mut_ptr());

    sep = c" ".as_ptr().cast_mut();
    colno = 0;
    foreach!(l, targetList, {
        let tle: *mut TargetEntry = *lfirst(l) as *mut TargetEntry;
        let colname: *mut c_char;
        let attname: *mut c_char;

        if (*tle).resjunk {
            continue; /* ignore junk entries */
        }

        appendStringInfoString(buf, sep);
        sep = c", ".as_ptr().cast_mut();
        colno += 1;

        /*
         * Put the new field text into targetbuf so we can decide after we've
         * got it whether or not it needs to go on a new line.
         */
        resetStringInfo(targetbuf.as_mut_ptr());
        (*context).buf = targetbuf.as_mut_ptr();

        /*
         * We special-case Var nodes rather than using get_rule_expr. This is
         * needed because get_rule_expr will display a whole-row Var as
         * "foo.*", which is the preferred notation in most contexts, but at
         * the top level of a SELECT list it's not right (the parser will
         * expand that notation into multiple columns, yielding behavior
         * different from a whole-row Var).  We need to call get_variable
         * directly so that we can tell it to do the right thing, and so that
         * we can get the attribute name which is the default AS label.
         */
        if !(*tle).expr.is_null() && IsA((*tle).expr, T_Var) {
            attname = get_variable((*tle).expr as *mut Var, 0, true, context);
        } else {
            get_rule_expr((*tle).expr as *mut Node, context, true);

            /*
             * When colNamesVisible is true, we should always show the
             * assigned column name explicitly.  Otherwise, show it only if
             * it's not FigureColname's fallback.
             */
            attname = if (*context).colNamesVisible {
                null_mut()
            } else {
                c"?column?".as_ptr().cast_mut()
            };
        }

        /*
         * Figure out what the result column should be called.  In the context
         * of a view, use the view's tuple descriptor (so as to pick up the
         * effects of any column RENAME that's been done on the view).
         * Otherwise, just use what we can find in the TLE.
         */
        if !(*context).resultDesc.is_null() && colno <= (*(*context).resultDesc).natts {
            colname =
                NameStr(&raw const (*TupleDescAttr((*context).resultDesc, colno - 1)).attname);
        } else {
            colname = (*tle).resname;
        }

        /* Show AS unless the column's name is correct as-is */
        if !colname.is_null() {
            /* resname could be NULL */
            if attname.is_null() || strcmp(attname, colname) != 0 {
                appendStringInfo!(targetbuf.as_mut_ptr(), " AS %s", quote_identifier(colname));
            }
        }

        /* Restore context's output buffer */
        (*context).buf = buf;

        /* Consider line-wrapping if enabled */
        if PRETTY_INDENT(context) != 0 && (*context).wrapColumn >= 0 {
            let leading_nl_pos: c_int;

            /* Does the new field start with a new line? */
            if (*targetbuf.as_ptr()).len > 0
                && *(*targetbuf.as_ptr()).data.offset(0) == b'\n' as c_char
            {
                leading_nl_pos = 0;
            } else {
                leading_nl_pos = -1;
            }

            /* If so, we shouldn't add anything */
            if leading_nl_pos >= 0 {
                /* instead, remove any trailing spaces currently in buf */
                removeStringInfoSpaces(buf);
            } else {
                let mut trailing_nl: *mut c_char;

                /* Locate the start of the current line in the output buffer */
                trailing_nl = strrchr((*buf).data, b'\n' as c_int);
                if trailing_nl.is_null() {
                    trailing_nl = (*buf).data;
                } else {
                    trailing_nl = trailing_nl.offset(1);
                }

                /*
                 * Add a newline, plus some indentation, if the new field is
                 * not the first and either the new field would cause an
                 * overflow or the last field used more than one line.
                 */
                /* computed in size_t; wrapColumn >= 0 here */
                if colno > 1
                    && ((strlen(trailing_nl).wrapping_add((*targetbuf.as_ptr()).len as usize)
                        > (*context).wrapColumn as usize)
                        || last_was_multiline)
                {
                    appendContextKeyword(
                        context,
                        c"".as_ptr(),
                        -PRETTYINDENT_STD,
                        PRETTYINDENT_STD,
                        PRETTYINDENT_VAR,
                    );
                }
            }

            /* Remember this field's multiline status for next iteration */
            last_was_multiline = !strchr(
                (*targetbuf.as_ptr())
                    .data
                    .offset((leading_nl_pos + 1) as isize),
                b'\n' as c_int,
            )
            .is_null();
        }

        /* Add the new field */
        appendBinaryStringInfo(
            buf,
            (*targetbuf.as_ptr()).data as *const c_void,
            (*targetbuf.as_ptr()).len,
        );
    });

    /* clean up */
    pfree((*targetbuf.as_ptr()).data as *mut c_void);
}

unsafe fn get_returning_clause(query: *mut Query, context: *mut deparse_context) {
    let buf: StringInfo = (*context).buf;

    if !(*query).returningList.is_null() {
        let mut have_with: bool = false;

        appendContextKeyword(
            context,
            c" RETURNING".as_ptr(),
            -PRETTYINDENT_STD,
            PRETTYINDENT_STD,
            1,
        );

        /* Add WITH (OLD/NEW) options, if they're not the defaults */
        if !(*query).returningOldAlias.is_null()
            && strcmp((*query).returningOldAlias, c"old".as_ptr()) != 0
        {
            appendStringInfo!(
                buf,
                " WITH (OLD AS %s",
                quote_identifier((*query).returningOldAlias)
            );
            have_with = true;
        }
        if !(*query).returningNewAlias.is_null()
            && strcmp((*query).returningNewAlias, c"new".as_ptr()) != 0
        {
            if have_with {
                appendStringInfo!(
                    buf,
                    ", NEW AS %s",
                    quote_identifier((*query).returningNewAlias)
                );
            } else {
                appendStringInfo!(
                    buf,
                    " WITH (NEW AS %s",
                    quote_identifier((*query).returningNewAlias)
                );
                have_with = true;
            }
        }
        if have_with {
            appendStringInfoChar(buf, b')' as c_char);
        }

        /* Add the returning expressions themselves */
        get_target_list((*query).returningList, context);
    }
}

#[allow(clippy::needless_bool_assign)] /* the C's if (...) need_paren = false; else need_paren = true; */
unsafe fn get_setop_query(setOp: *mut Node, query: *mut Query, context: *mut deparse_context) {
    pg_func!(get_setop_query);
    let buf: StringInfo = (*context).buf;
    let mut need_paren: bool;

    /* Guard against excessively long or deeply-nested queries */
    CHECK_FOR_INTERRUPTS();
    check_stack_depth();

    if IsA(setOp, T_RangeTblRef) {
        let rtr: *mut RangeTblRef = setOp as *mut RangeTblRef;
        let rte: *mut RangeTblEntry = rt_fetch((*rtr).rtindex, (*query).rtable);
        let subquery: *mut Query = (*rte).subquery;

        Assert!(!subquery.is_null());

        /*
         * We need parens if WITH, ORDER BY, FOR UPDATE, or LIMIT; see gram.y.
         * Also add parens if the leaf query contains its own set operations.
         * (That shouldn't happen unless one of the other clauses is also
         * present, see transformSetOperationTree; but let's be safe.)
         */
        need_paren = !(*subquery).cteList.is_null()
            || !(*subquery).sortClause.is_null()
            || !(*subquery).rowMarks.is_null()
            || !(*subquery).limitOffset.is_null()
            || !(*subquery).limitCount.is_null()
            || !(*subquery).setOperations.is_null();
        if need_paren {
            appendStringInfoChar(buf, b'(' as c_char);
        }
        get_query_def(
            subquery,
            buf,
            (*context).namespaces,
            (*context).resultDesc,
            (*context).colNamesVisible,
            (*context).prettyFlags,
            (*context).wrapColumn,
            (*context).indentLevel,
        );
        if need_paren {
            appendStringInfoChar(buf, b')' as c_char);
        }
    } else if IsA(setOp, T_SetOperationStmt) {
        let op: *mut SetOperationStmt = setOp as *mut SetOperationStmt;
        let mut subindent: c_int;
        let save_colnamesvisible: bool;

        /*
         * We force parens when nesting two SetOperationStmts, except when the
         * lefthand input is another setop of the same kind.  Syntactically,
         * we could omit parens in rather more cases, but it seems best to use
         * parens to flag cases where the setop operator changes.  If we use
         * parens, we also increase the indentation level for the child query.
         *
         * There are some cases in which parens are needed around a leaf query
         * too, but those are more easily handled at the next level down (see
         * code above).
         */
        if IsA((*op).larg, T_SetOperationStmt) {
            let lop: *mut SetOperationStmt = (*op).larg as *mut SetOperationStmt;

            if (*op).op == (*lop).op && (*op).all == (*lop).all {
                need_paren = false;
            } else {
                need_paren = true;
            }
        } else {
            need_paren = false;
        }

        if need_paren {
            appendStringInfoChar(buf, b'(' as c_char);
            subindent = PRETTYINDENT_STD;
            appendContextKeyword(context, c"".as_ptr(), subindent, 0, 0);
        } else {
            subindent = 0;
        }

        get_setop_query((*op).larg, query, context);

        if need_paren {
            appendContextKeyword(context, c") ".as_ptr(), -subindent, 0, 0);
        } else if PRETTY_INDENT(context) != 0 {
            appendContextKeyword(context, c"".as_ptr(), -subindent, 0, 0);
        } else {
            appendStringInfoChar(buf, b' ' as c_char);
        }

        match (*op).op {
            SETOP_UNION => {
                appendStringInfoString(buf, c"UNION ".as_ptr());
            }
            SETOP_INTERSECT => {
                appendStringInfoString(buf, c"INTERSECT ".as_ptr());
            }
            SETOP_EXCEPT => {
                appendStringInfoString(buf, c"EXCEPT ".as_ptr());
            }
            _ => {
                elog!(ERROR, "unrecognized set op: %d", (*op).op as c_int);
            }
        }
        if (*op).all {
            appendStringInfoString(buf, c"ALL ".as_ptr());
        }

        /* Always parenthesize if RHS is another setop */
        need_paren = IsA((*op).rarg, T_SetOperationStmt);

        /*
         * The indentation code here is deliberately a bit different from that
         * for the lefthand input, because we want the line breaks in
         * different places.
         */
        if need_paren {
            appendStringInfoChar(buf, b'(' as c_char);
            subindent = PRETTYINDENT_STD;
        } else {
            subindent = 0;
        }
        appendContextKeyword(context, c"".as_ptr(), subindent, 0, 0);

        /*
         * The output column names of the RHS sub-select don't matter.
         */
        save_colnamesvisible = (*context).colNamesVisible;
        (*context).colNamesVisible = false;

        get_setop_query((*op).rarg, query, context);

        (*context).colNamesVisible = save_colnamesvisible;

        if PRETTY_INDENT(context) != 0 {
            (*context).indentLevel -= subindent;
        }
        if need_paren {
            appendContextKeyword(context, c")".as_ptr(), 0, 0, 0);
        }
    } else {
        elog!(ERROR, "unrecognized node type: %d", nodeTag(setOp) as c_int);
    }
}

/*
 * Display a sort/group clause.
 *
 * Also returns the expression tree, so caller need not find it again.
 */
unsafe fn get_rule_sortgroupclause(
    ref_: Index,
    tlist: *mut List,
    force_colno: bool,
    context: *mut deparse_context,
) -> *mut Node {
    let buf: StringInfo = (*context).buf;
    let tle: *mut TargetEntry;
    let expr: *mut Node;

    tle = get_sortgroupref_tle(ref_, tlist);
    expr = (*tle).expr as *mut Node;

    /*
     * Use column-number form if requested by caller.  Otherwise, if
     * expression is a constant, force it to be dumped with an explicit cast
     * as decoration --- this is because a simple integer constant is
     * ambiguous (and will be misinterpreted by findTargetlistEntrySQL92()) if
     * we dump it without any decoration.  Similarly, if it's just a Var,
     * there is risk of misinterpretation if the column name is reassigned in
     * the SELECT list, so we may need to force table qualification.  And, if
     * it's anything more complex than a simple Var, then force extra parens
     * around it, to ensure it can't be misinterpreted as a cube() or rollup()
     * construct.
     */
    if force_colno {
        Assert!(!(*tle).resjunk);
        appendStringInfo!(buf, "%d", (*tle).resno as c_int);
    } else if expr.is_null() {
        /* do nothing, probably can't happen */
    } else if IsA(expr, T_Const) {
        get_const_expr(expr as *mut Const, context, 1);
    } else if IsA(expr, T_Var) {
        /* Tell get_variable to check for name conflict */
        let save_varinorderby: bool = (*context).varInOrderBy;

        (*context).varInOrderBy = true;
        let _ = get_variable(expr as *mut Var, 0, false, context);
        (*context).varInOrderBy = save_varinorderby;
    } else {
        /*
         * We must force parens for function-like expressions even if
         * PRETTY_PAREN is off, since those are the ones in danger of
         * misparsing. For other expressions we need to force them only if
         * PRETTY_PAREN is on, since otherwise the expression will output them
         * itself. (We can't skip the parens.)
         */
        let need_paren: bool = PRETTY_PAREN(context) != 0
            || IsA(expr, T_FuncExpr)
            || IsA(expr, T_Aggref)
            || IsA(expr, T_WindowFunc)
            || IsA(expr, T_JsonConstructorExpr);

        if need_paren {
            appendStringInfoChar((*context).buf, b'(' as c_char);
        }
        get_rule_expr(expr, context, true);
        if need_paren {
            appendStringInfoChar((*context).buf, b')' as c_char);
        }
    }

    return expr;
}

/*
 * Display a GroupingSet
 */
unsafe fn get_rule_groupingset(
    gset: *mut GroupingSet,
    targetlist: *mut List,
    omit_parens: bool,
    context: *mut deparse_context,
) {
    let mut l: *mut ListCell;
    let buf: StringInfo = (*context).buf;
    let mut omit_child_parens: bool = true;
    let mut sep: *mut c_char = c"".as_ptr().cast_mut();

    match (*gset).kind {
        GROUPING_SET_EMPTY => {
            appendStringInfoString(buf, c"()".as_ptr());
            return;
        }

        GROUPING_SET_SIMPLE => {
            {
                if !omit_parens || list_length((*gset).content) != 1 {
                    appendStringInfoChar(buf, b'(' as c_char);
                }

                foreach!(l, (*gset).content, {
                    let ref_: Index = *lfirst_int(l) as Index;

                    appendStringInfoString(buf, sep);
                    get_rule_sortgroupclause(ref_, targetlist, false, context);
                    sep = c", ".as_ptr().cast_mut();
                });

                if !omit_parens || list_length((*gset).content) != 1 {
                    appendStringInfoChar(buf, b')' as c_char);
                }
            }
            return;
        }

        GROUPING_SET_ROLLUP => {
            appendStringInfoString(buf, c"ROLLUP(".as_ptr());
        }
        GROUPING_SET_CUBE => {
            appendStringInfoString(buf, c"CUBE(".as_ptr());
        }
        GROUPING_SET_SETS => {
            appendStringInfoString(buf, c"GROUPING SETS (".as_ptr());
            omit_child_parens = false;
        }
        _ => {}
    }

    foreach!(l, (*gset).content, {
        appendStringInfoString(buf, sep);
        get_rule_groupingset(
            *lfirst(l) as *mut GroupingSet,
            targetlist,
            omit_child_parens,
            context,
        );
        sep = c", ".as_ptr().cast_mut();
    });

    appendStringInfoChar(buf, b')' as c_char);
}

/*
 * Display an ORDER BY list.
 */
unsafe fn get_rule_orderby(
    orderList: *mut List,
    targetList: *mut List,
    force_colno: bool,
    context: *mut deparse_context,
) {
    let buf: StringInfo = (*context).buf;
    let mut sep: *const c_char;
    let mut l: *mut ListCell;

    sep = c"".as_ptr();
    foreach!(l, orderList, {
        let srt: *mut SortGroupClause = *lfirst(l) as *mut SortGroupClause;
        let sortexpr: *mut Node;
        let sortcoltype: Oid;
        let typentry: *mut TypeCacheEntry;

        appendStringInfoString(buf, sep);
        sortexpr =
            get_rule_sortgroupclause((*srt).tleSortGroupRef, targetList, force_colno, context);
        sortcoltype = exprType(sortexpr);
        /* See whether operator is default < or > for datatype */
        typentry = lookup_type_cache(sortcoltype, TYPECACHE_LT_OPR | TYPECACHE_GT_OPR);
        if (*srt).sortop == (*typentry).lt_opr {
            /* ASC is default, so emit nothing for it */
            if (*srt).nulls_first {
                appendStringInfoString(buf, c" NULLS FIRST".as_ptr());
            }
        } else if (*srt).sortop == (*typentry).gt_opr {
            appendStringInfoString(buf, c" DESC".as_ptr());
            /* DESC defaults to NULLS FIRST */
            if !(*srt).nulls_first {
                appendStringInfoString(buf, c" NULLS LAST".as_ptr());
            }
        } else {
            appendStringInfo!(
                buf,
                " USING %s",
                generate_operator_name((*srt).sortop, sortcoltype, sortcoltype)
            );
            /* be specific to eliminate ambiguity */
            if (*srt).nulls_first {
                appendStringInfoString(buf, c" NULLS FIRST".as_ptr());
            } else {
                appendStringInfoString(buf, c" NULLS LAST".as_ptr());
            }
        }
        sep = c", ".as_ptr();
    });
}

/*
 * Display a WINDOW clause.
 *
 * Note that the windowClause list might contain only anonymous window
 * specifications, in which case we should print nothing here.
 */
unsafe fn get_rule_windowclause(query: *mut Query, context: *mut deparse_context) {
    let buf: StringInfo = (*context).buf;
    let mut sep: *const c_char;
    let mut l: *mut ListCell;

    sep = core::ptr::null();
    foreach!(l, (*query).windowClause, {
        let wc: *mut WindowClause = *lfirst(l) as *mut WindowClause;

        if (*wc).name.is_null() {
            continue; /* ignore anonymous windows */
        }

        if sep.is_null() {
            appendContextKeyword(
                context,
                c" WINDOW ".as_ptr(),
                -PRETTYINDENT_STD,
                PRETTYINDENT_STD,
                1,
            );
        } else {
            appendStringInfoString(buf, sep);
        }

        appendStringInfo!(buf, "%s AS ", quote_identifier((*wc).name));

        get_rule_windowspec(wc, (*query).targetList, context);

        sep = c", ".as_ptr();
    });
}

/*
 * Display a window definition
 */
unsafe fn get_rule_windowspec(
    wc: *mut WindowClause,
    targetList: *mut List,
    context: *mut deparse_context,
) {
    let buf: StringInfo = (*context).buf;
    let mut needspace: bool = false;
    let mut sep: *const c_char;
    let mut l: *mut ListCell;

    appendStringInfoChar(buf, b'(' as c_char);
    if !(*wc).refname.is_null() {
        appendStringInfoString(buf, quote_identifier((*wc).refname));
        needspace = true;
    }
    /* partition clauses are always inherited, so only print if no refname */
    if !(*wc).partitionClause.is_null() && (*wc).refname.is_null() {
        if needspace {
            appendStringInfoChar(buf, b' ' as c_char);
        }
        appendStringInfoString(buf, c"PARTITION BY ".as_ptr());
        sep = c"".as_ptr();
        foreach!(l, (*wc).partitionClause, {
            let grp: *mut SortGroupClause = *lfirst(l) as *mut SortGroupClause;

            appendStringInfoString(buf, sep);
            get_rule_sortgroupclause((*grp).tleSortGroupRef, targetList, false, context);
            sep = c", ".as_ptr();
        });
        needspace = true;
    }
    /* print ordering clause only if not inherited */
    if !(*wc).orderClause.is_null() && !(*wc).copiedOrder {
        if needspace {
            appendStringInfoChar(buf, b' ' as c_char);
        }
        appendStringInfoString(buf, c"ORDER BY ".as_ptr());
        get_rule_orderby((*wc).orderClause, targetList, false, context);
        needspace = true;
    }
    /* framing clause is never inherited, so print unless it's default */
    if ((*wc).frameOptions & FRAMEOPTION_NONDEFAULT) != 0 {
        if needspace {
            appendStringInfoChar(buf, b' ' as c_char);
        }
        get_window_frame_options(
            (*wc).frameOptions,
            (*wc).startOffset,
            (*wc).endOffset,
            context,
        );
    }
    appendStringInfoChar(buf, b')' as c_char);
}

/*
 * Append the description of a window's framing options to context->buf
 */
unsafe fn get_window_frame_options(
    frameOptions: c_int,
    startOffset: *mut Node,
    endOffset: *mut Node,
    context: *mut deparse_context,
) {
    let buf: StringInfo = (*context).buf;

    if (frameOptions & FRAMEOPTION_NONDEFAULT) != 0 {
        if (frameOptions & FRAMEOPTION_RANGE) != 0 {
            appendStringInfoString(buf, c"RANGE ".as_ptr());
        } else if (frameOptions & FRAMEOPTION_ROWS) != 0 {
            appendStringInfoString(buf, c"ROWS ".as_ptr());
        } else if (frameOptions & FRAMEOPTION_GROUPS) != 0 {
            appendStringInfoString(buf, c"GROUPS ".as_ptr());
        } else {
            Assert!(false);
        }
        if (frameOptions & FRAMEOPTION_BETWEEN) != 0 {
            appendStringInfoString(buf, c"BETWEEN ".as_ptr());
        }
        if (frameOptions & FRAMEOPTION_START_UNBOUNDED_PRECEDING) != 0 {
            appendStringInfoString(buf, c"UNBOUNDED PRECEDING ".as_ptr());
        } else if (frameOptions & FRAMEOPTION_START_CURRENT_ROW) != 0 {
            appendStringInfoString(buf, c"CURRENT ROW ".as_ptr());
        } else if (frameOptions & FRAMEOPTION_START_OFFSET) != 0 {
            get_rule_expr(startOffset, context, false);
            if (frameOptions & FRAMEOPTION_START_OFFSET_PRECEDING) != 0 {
                appendStringInfoString(buf, c" PRECEDING ".as_ptr());
            } else if (frameOptions & FRAMEOPTION_START_OFFSET_FOLLOWING) != 0 {
                appendStringInfoString(buf, c" FOLLOWING ".as_ptr());
            } else {
                Assert!(false);
            }
        } else {
            Assert!(false);
        }
        if (frameOptions & FRAMEOPTION_BETWEEN) != 0 {
            appendStringInfoString(buf, c"AND ".as_ptr());
            if (frameOptions & FRAMEOPTION_END_UNBOUNDED_FOLLOWING) != 0 {
                appendStringInfoString(buf, c"UNBOUNDED FOLLOWING ".as_ptr());
            } else if (frameOptions & FRAMEOPTION_END_CURRENT_ROW) != 0 {
                appendStringInfoString(buf, c"CURRENT ROW ".as_ptr());
            } else if (frameOptions & FRAMEOPTION_END_OFFSET) != 0 {
                get_rule_expr(endOffset, context, false);
                if (frameOptions & FRAMEOPTION_END_OFFSET_PRECEDING) != 0 {
                    appendStringInfoString(buf, c" PRECEDING ".as_ptr());
                } else if (frameOptions & FRAMEOPTION_END_OFFSET_FOLLOWING) != 0 {
                    appendStringInfoString(buf, c" FOLLOWING ".as_ptr());
                } else {
                    Assert!(false);
                }
            } else {
                Assert!(false);
            }
        }
        if (frameOptions & FRAMEOPTION_EXCLUDE_CURRENT_ROW) != 0 {
            appendStringInfoString(buf, c"EXCLUDE CURRENT ROW ".as_ptr());
        } else if (frameOptions & FRAMEOPTION_EXCLUDE_GROUP) != 0 {
            appendStringInfoString(buf, c"EXCLUDE GROUP ".as_ptr());
        } else if (frameOptions & FRAMEOPTION_EXCLUDE_TIES) != 0 {
            appendStringInfoString(buf, c"EXCLUDE TIES ".as_ptr());
        }
        /* we will now have a trailing space; remove it */
        (*buf).len -= 1;
        *(*buf).data.offset((*buf).len as isize) = b'\0' as c_char;
    }
}

/*
 * Return the description of a window's framing options as a palloc'd string
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_window_frame_options_for_explain(
    frameOptions: c_int,
    startOffset: *mut Node,
    endOffset: *mut Node,
    dpcontext: *mut List,
    forceprefix: bool,
) -> *mut c_char {
    let mut buf = MaybeUninit::<StringInfoData>::uninit();
    let mut context = MaybeUninit::<deparse_context>::uninit();

    initStringInfo(buf.as_mut_ptr());
    (*context.as_mut_ptr()).buf = buf.as_mut_ptr();
    (*context.as_mut_ptr()).namespaces = dpcontext;
    (*context.as_mut_ptr()).resultDesc = null_mut();
    (*context.as_mut_ptr()).targetList = NIL;
    (*context.as_mut_ptr()).windowClause = NIL;
    (*context.as_mut_ptr()).varprefix = forceprefix;
    (*context.as_mut_ptr()).prettyFlags = 0;
    (*context.as_mut_ptr()).wrapColumn = WRAP_COLUMN_DEFAULT;
    (*context.as_mut_ptr()).indentLevel = 0;
    (*context.as_mut_ptr()).colNamesVisible = true;
    (*context.as_mut_ptr()).inGroupBy = false;
    (*context.as_mut_ptr()).varInOrderBy = false;
    (*context.as_mut_ptr()).appendparents = null_mut();

    get_window_frame_options(frameOptions, startOffset, endOffset, context.as_mut_ptr());

    return (*buf.as_ptr()).data;
}

/* ----------
 * get_insert_query_def			- Parse back an INSERT parsetree
 * ----------
 */
unsafe fn get_insert_query_def(query: *mut Query, context: *mut deparse_context) {
    pg_func!(get_insert_query_def);
    let buf: StringInfo = (*context).buf;
    let mut select_rte: *mut RangeTblEntry = null_mut();
    let mut values_rte: *mut RangeTblEntry = null_mut();
    let mut rte: *mut RangeTblEntry;
    let mut sep: *mut c_char;
    let mut l: *mut ListCell;
    let mut strippedexprs: *mut List;

    /* Insert the WITH clause if given */
    get_with_clause(query, context);

    /*
     * If it's an INSERT ... SELECT or multi-row VALUES, there will be a
     * single RTE for the SELECT or VALUES.  Plain VALUES has neither.
     */
    foreach!(l, (*query).rtable, {
        rte = *lfirst(l) as *mut RangeTblEntry;

        if (*rte).rtekind == RTE_SUBQUERY {
            if !select_rte.is_null() {
                elog!(ERROR, "too many subquery RTEs in INSERT");
            }
            select_rte = rte;
        }

        if (*rte).rtekind == RTE_VALUES {
            if !values_rte.is_null() {
                elog!(ERROR, "too many values RTEs in INSERT");
            }
            values_rte = rte;
        }
    });
    if !select_rte.is_null() && !values_rte.is_null() {
        elog!(ERROR, "both subquery and values RTEs in INSERT");
    }

    /*
     * Start the query with INSERT INTO relname
     */
    rte = rt_fetch((*query).resultRelation, (*query).rtable);
    Assert!((*rte).rtekind == RTE_RELATION);

    if PRETTY_INDENT(context) != 0 {
        (*context).indentLevel += PRETTYINDENT_STD;
        appendStringInfoChar(buf, b' ' as c_char);
    }
    appendStringInfo!(
        buf,
        "INSERT INTO %s",
        generate_relation_name((*rte).relid, NIL)
    );

    /* Print the relation alias, if needed; INSERT requires explicit AS */
    get_rte_alias(rte, (*query).resultRelation, true, context);

    /* always want a space here */
    appendStringInfoChar(buf, b' ' as c_char);

    /*
     * Add the insert-column-names list.  Any indirection decoration needed on
     * the column names can be inferred from the top targetlist.
     */
    strippedexprs = NIL;
    sep = c"".as_ptr().cast_mut();
    if !(*query).targetList.is_null() {
        appendStringInfoChar(buf, b'(' as c_char);
    }
    foreach!(l, (*query).targetList, {
        let tle: *mut TargetEntry = *lfirst(l) as *mut TargetEntry;

        if (*tle).resjunk {
            continue; /* ignore junk entries */
        }

        appendStringInfoString(buf, sep);
        sep = c", ".as_ptr().cast_mut();

        /*
         * Put out name of target column; look in the catalogs, not at
         * tle->resname, since resname will fail to track RENAME.
         */
        appendStringInfoString(
            buf,
            quote_identifier(get_attname((*rte).relid, (*tle).resno, false)),
        );

        /*
         * Print any indirection needed (subfields or subscripts), and strip
         * off the top-level nodes representing the indirection assignments.
         * Add the stripped expressions to strippedexprs.  (If it's a
         * single-VALUES statement, the stripped expressions are the VALUES to
         * print below.  Otherwise they're just Vars and not really
         * interesting.)
         */
        strippedexprs = lappend(
            strippedexprs,
            processIndirection((*tle).expr as *mut Node, context) as *mut c_void,
        );
    });
    if !(*query).targetList.is_null() {
        appendStringInfoString(buf, c") ".as_ptr());
    }

    if (*query).override_ != 0 {
        if (*query).override_ == OVERRIDING_SYSTEM_VALUE {
            appendStringInfoString(buf, c"OVERRIDING SYSTEM VALUE ".as_ptr());
        } else if (*query).override_ == OVERRIDING_USER_VALUE {
            appendStringInfoString(buf, c"OVERRIDING USER VALUE ".as_ptr());
        }
    }

    if !select_rte.is_null() {
        /* Add the SELECT */
        get_query_def(
            (*select_rte).subquery,
            buf,
            (*context).namespaces,
            null_mut(),
            false,
            (*context).prettyFlags,
            (*context).wrapColumn,
            (*context).indentLevel,
        );
    } else if !values_rte.is_null() {
        /* Add the multi-VALUES expression lists */
        get_values_def((*values_rte).values_lists, context);
    } else if !strippedexprs.is_null() {
        /* Add the single-VALUES expression list */
        appendContextKeyword(
            context,
            c"VALUES (".as_ptr(),
            -PRETTYINDENT_STD,
            PRETTYINDENT_STD,
            2,
        );
        get_rule_list_toplevel(strippedexprs, context, false);
        appendStringInfoChar(buf, b')' as c_char);
    } else {
        /* No expressions, so it must be DEFAULT VALUES */
        appendStringInfoString(buf, c"DEFAULT VALUES".as_ptr());
    }

    /* Add ON CONFLICT if present */
    if !(*query).onConflict.is_null() {
        let confl: *mut OnConflictExpr = (*query).onConflict;

        appendStringInfoString(buf, c" ON CONFLICT".as_ptr());

        if !(*confl).arbiterElems.is_null() {
            /* Add the single-VALUES expression list */
            appendStringInfoChar(buf, b'(' as c_char);
            get_rule_expr((*confl).arbiterElems as *mut Node, context, false);
            appendStringInfoChar(buf, b')' as c_char);

            /* Add a WHERE clause (for partial indexes) if given */
            if !(*confl).arbiterWhere.is_null() {
                let save_varprefix: bool;

                /*
                 * Force non-prefixing of Vars, since parser assumes that they
                 * belong to target relation.  WHERE clause does not use
                 * InferenceElem, so this is separately required.
                 */
                save_varprefix = (*context).varprefix;
                (*context).varprefix = false;

                appendContextKeyword(
                    context,
                    c" WHERE ".as_ptr(),
                    -PRETTYINDENT_STD,
                    PRETTYINDENT_STD,
                    1,
                );
                get_rule_expr((*confl).arbiterWhere, context, false);

                (*context).varprefix = save_varprefix;
            }
        } else if OidIsValid((*confl).constraint) {
            let constraint: *mut c_char = get_constraint_name((*confl).constraint);

            if constraint.is_null() {
                elog!(
                    ERROR,
                    "cache lookup failed for constraint %u",
                    (*confl).constraint
                );
            }
            appendStringInfo!(buf, " ON CONSTRAINT %s", quote_identifier(constraint));
        }

        if (*confl).action == ONCONFLICT_NOTHING {
            appendStringInfoString(buf, c" DO NOTHING".as_ptr());
        } else if (*confl).action == ONCONFLICT_UPDATE {
            appendStringInfoString(buf, c" DO UPDATE SET ".as_ptr());
            /* Deparse targetlist */
            get_update_query_targetlist_def(query, (*confl).onConflictSet, context, rte);

            /* Add a WHERE clause if given */
            if !(*confl).onConflictWhere.is_null() {
                appendContextKeyword(
                    context,
                    c" WHERE ".as_ptr(),
                    -PRETTYINDENT_STD,
                    PRETTYINDENT_STD,
                    1,
                );
                get_rule_expr((*confl).onConflictWhere, context, false);
            }
        } else {
            Assert!((*confl).action == ONCONFLICT_SELECT);
            appendStringInfoString(buf, c" DO SELECT".as_ptr());

            /* Add FOR [KEY] UPDATE/SHARE clause if present */
            if (*confl).lockStrength != LCS_NONE {
                appendStringInfoString(buf, get_lock_clause_strength((*confl).lockStrength));
            }

            /* Add a WHERE clause if given */
            if !(*confl).onConflictWhere.is_null() {
                appendContextKeyword(
                    context,
                    c" WHERE ".as_ptr(),
                    -PRETTYINDENT_STD,
                    PRETTYINDENT_STD,
                    1,
                );
                get_rule_expr((*confl).onConflictWhere, context, false);
            }
        }
    }

    /* Add RETURNING if present */
    if !(*query).returningList.is_null() {
        get_returning_clause(query, context);
    }
}

/* ----------
 * get_update_query_def			- Parse back an UPDATE parsetree
 * ----------
 */
unsafe fn get_update_query_def(query: *mut Query, context: *mut deparse_context) {
    let buf: StringInfo = (*context).buf;
    let rte: *mut RangeTblEntry;

    /* Insert the WITH clause if given */
    get_with_clause(query, context);

    /*
     * Start the query with UPDATE relname SET
     */
    rte = rt_fetch((*query).resultRelation, (*query).rtable);
    Assert!((*rte).rtekind == RTE_RELATION);
    if PRETTY_INDENT(context) != 0 {
        appendStringInfoChar(buf, b' ' as c_char);
        (*context).indentLevel += PRETTYINDENT_STD;
    }
    appendStringInfo!(
        buf,
        "UPDATE %s%s",
        only_marker(rte),
        generate_relation_name((*rte).relid, NIL)
    );

    /*
     * Print the relation alias, if needed.  Always write AS, since a bare
     * alias named "set" would be read as the SET keyword.
     */
    get_rte_alias(rte, (*query).resultRelation, true, context);

    appendStringInfoString(buf, c" SET ".as_ptr());

    /* Deparse targetlist */
    get_update_query_targetlist_def(query, (*query).targetList, context, rte);

    /* Add the FROM clause if needed */
    get_from_clause(query, c" FROM ".as_ptr(), context);

    /* Add a WHERE clause if given */
    if !(*(*query).jointree).quals.is_null() {
        appendContextKeyword(
            context,
            c" WHERE ".as_ptr(),
            -PRETTYINDENT_STD,
            PRETTYINDENT_STD,
            1,
        );
        get_rule_expr((*(*query).jointree).quals, context, false);
    }

    /* Add RETURNING if present */
    if !(*query).returningList.is_null() {
        get_returning_clause(query, context);
    }
}

/* ----------
 * get_update_query_targetlist_def			- Parse back an UPDATE targetlist
 * ----------
 */
unsafe fn get_update_query_targetlist_def(
    query: *mut Query,
    targetList: *mut List,
    context: *mut deparse_context,
    rte: *mut RangeTblEntry,
) {
    let buf: StringInfo = (*context).buf;
    let mut l: *mut ListCell;
    let mut next_ma_cell: *mut ListCell;
    let mut remaining_ma_columns: c_int;
    let mut sep: *const c_char;
    let mut cur_ma_sublink: *mut SubLink;
    let mut ma_sublinks: *mut List;

    /*
     * Prepare to deal with MULTIEXPR assignments: collect the source SubLinks
     * into a list.  We expect them to appear, in ID order, in resjunk tlist
     * entries.
     */
    ma_sublinks = NIL;
    if (*query).hasSubLinks {
        /* else there can't be any */
        foreach!(l, targetList, {
            let tle: *mut TargetEntry = *lfirst(l) as *mut TargetEntry;

            if (*tle).resjunk && IsA((*tle).expr, T_SubLink) {
                let sl: *mut SubLink = (*tle).expr as *mut SubLink;

                if (*sl).subLinkType == MULTIEXPR_SUBLINK {
                    ma_sublinks = lappend(ma_sublinks, sl as *mut c_void);
                    Assert!((*sl).subLinkId == list_length(ma_sublinks));
                }
            }
        });
    }
    next_ma_cell = list_head(ma_sublinks);
    cur_ma_sublink = null_mut();
    remaining_ma_columns = 0;

    /* Add the comma separated list of 'attname = value' */
    sep = c"".as_ptr();
    foreach!(l, targetList, {
        let tle: *mut TargetEntry = *lfirst(l) as *mut TargetEntry;
        let mut expr: *mut Node;

        if (*tle).resjunk {
            continue; /* ignore junk entries */
        }

        /* Emit separator (OK whether we're in multiassignment or not) */
        appendStringInfoString(buf, sep);
        sep = c", ".as_ptr();

        /*
         * Check to see if we're starting a multiassignment group: if so,
         * output a left paren.
         */
        if !next_ma_cell.is_null() && cur_ma_sublink.is_null() {
            /*
             * We must dig down into the expr to see if it's a PARAM_MULTIEXPR
             * Param.  That could be buried under FieldStores and
             * SubscriptingRefs and CoerceToDomains (cf processIndirection()),
             * and underneath those there could be an implicit type coercion.
             * Because we would ignore implicit type coercions anyway, we
             * don't need to be as careful as processIndirection() is about
             * descending past implicit CoerceToDomains.
             */
            expr = (*tle).expr as *mut Node;
            while !expr.is_null() {
                if IsA(expr, T_FieldStore) {
                    let fstore: *mut FieldStore = expr as *mut FieldStore;

                    expr = *linitial((*fstore).newvals) as *mut Node;
                } else if IsA(expr, T_SubscriptingRef) {
                    let sbsref: *mut SubscriptingRef = expr as *mut SubscriptingRef;

                    if (*sbsref).refassgnexpr.is_null() {
                        break;
                    }

                    expr = (*sbsref).refassgnexpr as *mut Node;
                } else if IsA(expr, T_CoerceToDomain) {
                    let cdomain: *mut CoerceToDomain = expr as *mut CoerceToDomain;

                    if (*cdomain).coercionformat != COERCE_IMPLICIT_CAST {
                        break;
                    }
                    expr = (*cdomain).arg as *mut Node;
                } else {
                    break;
                }
            }
            expr = strip_implicit_coercions(expr);

            if !expr.is_null()
                && IsA(expr, T_Param)
                && (*(expr as *mut Param)).paramkind == PARAM_MULTIEXPR
            {
                cur_ma_sublink = *lfirst(next_ma_cell) as *mut SubLink;
                next_ma_cell = lnext(ma_sublinks, next_ma_cell);
                remaining_ma_columns = count_nonjunk_tlist_entries(
                    (*((*cur_ma_sublink).subselect as *mut Query)).targetList,
                );
                Assert!(
                    (*(expr as *mut Param)).paramid == (((*cur_ma_sublink).subLinkId << 16) | 1)
                );
                appendStringInfoChar(buf, b'(' as c_char);
            }
        }

        /*
         * Put out name of target column; look in the catalogs, not at
         * tle->resname, since resname will fail to track RENAME.
         */
        appendStringInfoString(
            buf,
            quote_identifier(get_attname((*rte).relid, (*tle).resno, false)),
        );

        /*
         * Print any indirection needed (subfields or subscripts), and strip
         * off the top-level nodes representing the indirection assignments.
         */
        expr = processIndirection((*tle).expr as *mut Node, context);

        /*
         * If we're in a multiassignment, skip printing anything more, unless
         * this is the last column; in which case, what we print should be the
         * sublink, not the Param.
         */
        if !cur_ma_sublink.is_null() {
            remaining_ma_columns -= 1;
            if remaining_ma_columns > 0 {
                continue; /* not the last column of multiassignment */
            }
            appendStringInfoChar(buf, b')' as c_char);
            expr = cur_ma_sublink as *mut Node;
            cur_ma_sublink = null_mut();
        }

        appendStringInfoString(buf, c" = ".as_ptr());

        get_rule_expr(expr, context, false);
    });
}

/* ----------
 * get_delete_query_def			- Parse back a DELETE parsetree
 * ----------
 */
unsafe fn get_delete_query_def(query: *mut Query, context: *mut deparse_context) {
    let buf: StringInfo = (*context).buf;
    let rte: *mut RangeTblEntry;

    /* Insert the WITH clause if given */
    get_with_clause(query, context);

    /*
     * Start the query with DELETE FROM relname
     */
    rte = rt_fetch((*query).resultRelation, (*query).rtable);
    Assert!((*rte).rtekind == RTE_RELATION);
    if PRETTY_INDENT(context) != 0 {
        appendStringInfoChar(buf, b' ' as c_char);
        (*context).indentLevel += PRETTYINDENT_STD;
    }
    appendStringInfo!(
        buf,
        "DELETE FROM %s%s",
        only_marker(rte),
        generate_relation_name((*rte).relid, NIL)
    );

    /*
     * Print the relation alias, if needed.  Always write AS, since a bare
     * alias named "set" would be read as the SET keyword.
     */
    get_rte_alias(rte, (*query).resultRelation, true, context);

    /* Add the USING clause if given */
    get_from_clause(query, c" USING ".as_ptr(), context);

    /* Add a WHERE clause if given */
    if !(*(*query).jointree).quals.is_null() {
        appendContextKeyword(
            context,
            c" WHERE ".as_ptr(),
            -PRETTYINDENT_STD,
            PRETTYINDENT_STD,
            1,
        );
        get_rule_expr((*(*query).jointree).quals, context, false);
    }

    /* Add RETURNING if present */
    if !(*query).returningList.is_null() {
        get_returning_clause(query, context);
    }
}

/* ----------
 * get_merge_query_def				- Parse back a MERGE parsetree
 * ----------
 */
unsafe fn get_merge_query_def(query: *mut Query, context: *mut deparse_context) {
    pg_func!(get_merge_query_def);
    let buf: StringInfo = (*context).buf;
    let rte: *mut RangeTblEntry;
    let mut lc: *mut ListCell;
    let mut haveNotMatchedBySource: bool;

    /* Insert the WITH clause if given */
    get_with_clause(query, context);

    /*
     * Start the query with MERGE INTO relname
     */
    rte = rt_fetch((*query).resultRelation, (*query).rtable);
    Assert!((*rte).rtekind == RTE_RELATION);
    if PRETTY_INDENT(context) != 0 {
        appendStringInfoChar(buf, b' ' as c_char);
        (*context).indentLevel += PRETTYINDENT_STD;
    }
    appendStringInfo!(
        buf,
        "MERGE INTO %s%s",
        only_marker(rte),
        generate_relation_name((*rte).relid, NIL)
    );

    /*
     * Print the relation alias, if needed.  Always write AS, since a bare
     * alias named "set" would be read as the SET keyword.
     */
    get_rte_alias(rte, (*query).resultRelation, true, context);

    /* Print the source relation and join clause */
    get_from_clause(query, c" USING ".as_ptr(), context);
    appendContextKeyword(
        context,
        c" ON ".as_ptr(),
        -PRETTYINDENT_STD,
        PRETTYINDENT_STD,
        2,
    );
    get_rule_expr((*query).mergeJoinCondition, context, false);

    /*
     * Test for any NOT MATCHED BY SOURCE actions.  If there are none, then
     * any NOT MATCHED BY TARGET actions are output as "WHEN NOT MATCHED", per
     * SQL standard.  Otherwise, we have a non-SQL-standard query, so output
     * "BY SOURCE" / "BY TARGET" qualifiers for all NOT MATCHED actions, to be
     * more explicit.
     */
    haveNotMatchedBySource = false;
    foreach!(lc, (*query).mergeActionList, {
        let action: *mut MergeAction = lfirst_node::<MergeAction>(T_MergeAction, lc);

        if (*action).matchKind == MERGE_WHEN_NOT_MATCHED_BY_SOURCE {
            haveNotMatchedBySource = true;
            break;
        }
    });

    /* Print each merge action */
    foreach!(lc, (*query).mergeActionList, {
        let action: *mut MergeAction = lfirst_node::<MergeAction>(T_MergeAction, lc);

        appendContextKeyword(
            context,
            c" WHEN ".as_ptr(),
            -PRETTYINDENT_STD,
            PRETTYINDENT_STD,
            2,
        );
        match (*action).matchKind {
            MERGE_WHEN_MATCHED => {
                appendStringInfoString(buf, c"MATCHED".as_ptr());
            }
            MERGE_WHEN_NOT_MATCHED_BY_SOURCE => {
                appendStringInfoString(buf, c"NOT MATCHED BY SOURCE".as_ptr());
            }
            MERGE_WHEN_NOT_MATCHED_BY_TARGET => {
                if haveNotMatchedBySource {
                    appendStringInfoString(buf, c"NOT MATCHED BY TARGET".as_ptr());
                } else {
                    appendStringInfoString(buf, c"NOT MATCHED".as_ptr());
                }
            }
            _ => {
                elog!(
                    ERROR,
                    "unrecognized matchKind: %d",
                    (*action).matchKind as c_int
                );
            }
        }

        if !(*action).qual.is_null() {
            appendContextKeyword(
                context,
                c" AND ".as_ptr(),
                -PRETTYINDENT_STD,
                PRETTYINDENT_STD,
                3,
            );
            get_rule_expr((*action).qual, context, false);
        }
        appendContextKeyword(
            context,
            c" THEN ".as_ptr(),
            -PRETTYINDENT_STD,
            PRETTYINDENT_STD,
            3,
        );

        if (*action).commandType == CMD_INSERT {
            /* This generally matches get_insert_query_def() */
            let mut strippedexprs: *mut List = NIL;
            let mut sep: *const c_char = c"".as_ptr();
            let mut lc2: *mut ListCell;

            appendStringInfoString(buf, c"INSERT".as_ptr());

            if !(*action).targetList.is_null() {
                appendStringInfoString(buf, c" (".as_ptr());
            }
            foreach!(lc2, (*action).targetList, {
                let tle: *mut TargetEntry = *lfirst(lc2) as *mut TargetEntry;

                Assert!(!(*tle).resjunk);

                appendStringInfoString(buf, sep);
                sep = c", ".as_ptr();

                appendStringInfoString(
                    buf,
                    quote_identifier(get_attname((*rte).relid, (*tle).resno, false)),
                );
                strippedexprs = lappend(
                    strippedexprs,
                    processIndirection((*tle).expr as *mut Node, context) as *mut c_void,
                );
            });
            if !(*action).targetList.is_null() {
                appendStringInfoChar(buf, b')' as c_char);
            }

            if (*action).override_ != 0 {
                if (*action).override_ == OVERRIDING_SYSTEM_VALUE {
                    appendStringInfoString(buf, c" OVERRIDING SYSTEM VALUE".as_ptr());
                } else if (*action).override_ == OVERRIDING_USER_VALUE {
                    appendStringInfoString(buf, c" OVERRIDING USER VALUE".as_ptr());
                }
            }

            if !strippedexprs.is_null() {
                appendContextKeyword(
                    context,
                    c" VALUES (".as_ptr(),
                    -PRETTYINDENT_STD,
                    PRETTYINDENT_STD,
                    4,
                );
                get_rule_list_toplevel(strippedexprs, context, false);
                appendStringInfoChar(buf, b')' as c_char);
            } else {
                appendStringInfoString(buf, c" DEFAULT VALUES".as_ptr());
            }
        } else if (*action).commandType == CMD_UPDATE {
            appendStringInfoString(buf, c"UPDATE SET ".as_ptr());
            get_update_query_targetlist_def(query, (*action).targetList, context, rte);
        } else if (*action).commandType == CMD_DELETE {
            appendStringInfoString(buf, c"DELETE".as_ptr());
        } else if (*action).commandType == CMD_NOTHING {
            appendStringInfoString(buf, c"DO NOTHING".as_ptr());
        }
    });

    /* Add RETURNING if present */
    if !(*query).returningList.is_null() {
        get_returning_clause(query, context);
    }
}

/* ----------
 * get_utility_query_def			- Parse back a UTILITY parsetree
 * ----------
 */
unsafe fn get_utility_query_def(query: *mut Query, context: *mut deparse_context) {
    pg_func!(get_utility_query_def);
    let buf: StringInfo = (*context).buf;

    if !(*query).utilityStmt.is_null() && IsA((*query).utilityStmt, T_NotifyStmt) {
        let stmt: *mut NotifyStmt = (*query).utilityStmt as *mut NotifyStmt;

        appendContextKeyword(context, c"".as_ptr(), 0, PRETTYINDENT_STD, 1);
        appendStringInfo!(buf, "NOTIFY %s", quote_identifier((*stmt).conditionname));
        if !(*stmt).payload.is_null() {
            appendStringInfoString(buf, c", ".as_ptr());
            simple_quote_literal(buf, (*stmt).payload);
        }
    } else {
        /* Currently only NOTIFY utility commands can appear in rules */
        elog!(ERROR, "unexpected utility statement type");
    }
}

/*
 * Display a Var appropriately.
 *
 * In some cases (currently only when recursing into an unnamed join)
 * the Var's varlevelsup has to be interpreted with respect to a context
 * above the current one; levelsup indicates the offset.
 *
 * If istoplevel is true, the Var is at the top level of a SELECT's
 * targetlist, which means we need special treatment of whole-row Vars.
 * Instead of the normal "tab.*", we'll print "tab.*::typename", which is a
 * dirty hack to prevent "tab.*" from being expanded into multiple columns.
 * (The parser will strip the useless coercion, so no inefficiency is added in
 * dump and reload.)  We used to print just "tab" in such cases, but that is
 * ambiguous and will yield the wrong result if "tab" is also a plain column
 * name in the query.
 *
 * Returns the attname of the Var, or NULL if the Var has no attname (because
 * it is a whole-row Var or a subplan output reference).
 */
unsafe fn get_variable(
    var: *mut Var,
    levelsup: c_int,
    istoplevel: bool,
    context: *mut deparse_context,
) -> *mut c_char {
    pg_func!(get_variable);
    let buf: StringInfo = (*context).buf;
    let rte: *mut RangeTblEntry;
    let attnum: AttrNumber;
    let netlevelsup: c_int;
    let dpns: *mut deparse_namespace;
    let mut varno: c_int;
    let mut varattno: AttrNumber;
    let colinfo: *mut deparse_columns;
    let refname: *mut c_char;
    let mut attname: *mut c_char;
    let mut need_prefix: bool;

    /* Find appropriate nesting depth */
    /* (Index + int is computed in unsigned int, then assigned to an int) */
    netlevelsup = (*var).varlevelsup.wrapping_add(levelsup as Index) as c_int;
    if netlevelsup >= list_length((*context).namespaces) {
        elog!(
            ERROR,
            "bogus varlevelsup: %d offset %d",
            (*var).varlevelsup as c_int,
            levelsup
        );
    }
    dpns = list_nth((*context).namespaces, netlevelsup) as *mut deparse_namespace;

    /*
     * If we have a syntactic referent for the Var, and we're working from a
     * parse tree, prefer to use the syntactic referent.  Otherwise, fall back
     * on the semantic referent.  (Forcing use of the semantic referent when
     * printing plan trees is a design choice that's perhaps more motivated by
     * backwards compatibility than anything else.  But it does have the
     * advantage of making plans more explicit.)
     */
    if (*var).varnosyn > 0 && (*dpns).plan.is_null() {
        varno = (*var).varnosyn as c_int;
        varattno = (*var).varattnosyn;
    } else {
        varno = (*var).varno;
        varattno = (*var).varattno;
    }

    /*
     * Try to find the relevant RTE in this rtable.  In a plan tree, it's
     * likely that varno is OUTER_VAR or INNER_VAR, in which case we must dig
     * down into the subplans, or INDEX_VAR, which is resolved similarly. Also
     * find the aliases previously assigned for this RTE.
     */
    if varno >= 1 && varno <= list_length((*dpns).rtable) {
        /*
         * We might have been asked to map child Vars to some parent relation.
         */
        if !(*context).appendparents.is_null() && !(*dpns).appendrels.is_null() {
            let mut pvarno: c_int = varno;
            let mut pvarattno: AttrNumber = varattno;
            let mut appinfo: *mut AppendRelInfo = *(*dpns).appendrels.offset(pvarno as isize);
            let mut found: bool = false;

            /* Only map up to inheritance parents, not UNION ALL appendrels */
            /*
             * (rt_fetch of an Index: the C subtracts in unsigned int and
             * passes the result as an int; the int twin gives the same bits)
             */
            while !appinfo.is_null()
                && (*rt_fetch((*appinfo).parent_relid as c_int, (*dpns).rtable)).rtekind
                    == RTE_RELATION
            {
                found = false;
                if pvarattno > 0 {
                    /* system columns stay as-is */
                    if pvarattno as c_int > (*appinfo).num_child_cols {
                        break; /* safety check */
                    }
                    pvarattno = *(*appinfo)
                        .parent_colnos
                        .offset((pvarattno as c_int - 1) as isize);
                    if pvarattno == 0 {
                        break; /* Var is local to child */
                    }
                }

                pvarno = (*appinfo).parent_relid as c_int;
                found = true;

                /* If the parent is itself a child, continue up. */
                Assert!(pvarno > 0 && pvarno <= list_length((*dpns).rtable));
                appinfo = *(*dpns).appendrels.offset(pvarno as isize);
            }

            /*
             * If we found an ancestral rel, and that rel is included in
             * appendparents, print that column not the original one.
             */
            if found && bms_is_member(pvarno, (*context).appendparents) {
                varno = pvarno;
                varattno = pvarattno;
            }
        }

        rte = rt_fetch(varno, (*dpns).rtable);

        /* might be returning old/new column value */
        if (*var).varreturningtype == VAR_RETURNING_OLD {
            refname = (*dpns).ret_old_alias;
        } else if (*var).varreturningtype == VAR_RETURNING_NEW {
            refname = (*dpns).ret_new_alias;
        } else {
            refname = list_nth((*dpns).rtable_names, varno - 1) as *mut c_char;
        }

        colinfo = deparse_columns_fetch(varno, dpns);
        attnum = varattno;
    } else {
        resolve_special_varno(var as *mut Node, context, get_special_variable, null_mut());
        return null_mut();
    }

    /*
     * The planner will sometimes emit Vars referencing resjunk elements of a
     * subquery's target list (this is currently only possible if it chooses
     * to generate a "physical tlist" for a SubqueryScan or CteScan node).
     * Although we prefer to print subquery-referencing Vars using the
     * subquery's alias, that's not possible for resjunk items since they have
     * no alias.  So in that case, drill down to the subplan and print the
     * contents of the referenced tlist item.  This works because in a plan
     * tree, such Vars can only occur in a SubqueryScan or CteScan node, and
     * we'll have set dpns->inner_plan to reference the child plan node.
     */
    if ((*rte).rtekind == RTE_SUBQUERY || (*rte).rtekind == RTE_CTE)
        && attnum as c_int > list_length((*(*rte).eref).colnames)
        && !(*dpns).inner_plan.is_null()
    {
        let tle: *mut TargetEntry;
        let mut save_dpns = MaybeUninit::<deparse_namespace>::uninit();

        tle = get_tle_by_resno((*dpns).inner_tlist, attnum);
        if tle.is_null() {
            elog!(
                ERROR,
                "invalid attnum %d for relation \"%s\"",
                attnum as c_int,
                (*(*rte).eref).aliasname
            );
        }

        Assert!(netlevelsup == 0);
        push_child_plan(dpns, (*dpns).inner_plan, save_dpns.as_mut_ptr());

        /*
         * Force parentheses because our caller probably assumed a Var is a
         * simple expression.
         */
        if !IsA((*tle).expr, T_Var) {
            appendStringInfoChar(buf, b'(' as c_char);
        }
        get_rule_expr((*tle).expr as *mut Node, context, true);
        if !IsA((*tle).expr, T_Var) {
            appendStringInfoChar(buf, b')' as c_char);
        }

        pop_child_plan(dpns, save_dpns.as_mut_ptr());
        return null_mut();
    }

    /*
     * If it's an unnamed join, look at the expansion of the alias variable.
     * If it's a simple reference to one of the input vars, then recursively
     * print the name of that var instead.  When it's not a simple reference,
     * we have to just print the unqualified join column name.  (This can only
     * happen with "dangerous" merged columns in a JOIN USING; we took pains
     * previously to make the unqualified column name unique in such cases.)
     *
     * This wouldn't work in decompiling plan trees, because we don't store
     * joinaliasvars lists after planning; but a plan tree should never
     * contain a join alias variable.
     */
    if (*rte).rtekind == RTE_JOIN && (*rte).alias.is_null() {
        if (*rte).joinaliasvars == NIL {
            elog!(ERROR, "cannot decompile join alias var in plan tree");
        }
        if attnum > 0 {
            let aliasvar: *mut Var;

            aliasvar = list_nth((*rte).joinaliasvars, attnum as c_int - 1) as *mut Var;
            /* we intentionally don't strip implicit coercions here */
            if !aliasvar.is_null() && IsA(aliasvar, T_Var) {
                /* (Index + int is computed in unsigned int, passed as an int) */
                return get_variable(
                    aliasvar,
                    (*var).varlevelsup.wrapping_add(levelsup as Index) as c_int,
                    istoplevel,
                    context,
                );
            }
        }

        /*
         * Unnamed join has no refname.  (Note: since it's unnamed, there is
         * no way the user could have referenced it to create a whole-row Var
         * for it.  So we don't have to cover that case below.)
         */
        Assert!(refname.is_null());
    }

    if attnum as c_int == InvalidAttrNumber {
        attname = null_mut();
    } else if attnum > 0 {
        /* Get column name to use from the colinfo struct */
        if attnum as c_int > (*colinfo).num_cols {
            elog!(
                ERROR,
                "invalid attnum %d for relation \"%s\"",
                attnum as c_int,
                (*(*rte).eref).aliasname
            );
        }
        attname = *(*colinfo).colnames.offset((attnum as c_int - 1) as isize);

        /*
         * If we find a Var referencing a dropped column, it seems better to
         * print something (anything) than to fail.  In general this should
         * not happen, but it used to be possible for some cases involving
         * functions returning named composite types, and perhaps there are
         * still bugs out there.
         */
        if attname.is_null() {
            attname = c"?dropped?column?".as_ptr().cast_mut();
        }
    } else {
        /* System column - name is fixed, get it from the catalog */
        attname = get_rte_attribute_name(rte, attnum);
    }

    need_prefix = (*context).varprefix
        || attname.is_null()
        || (*var).varreturningtype != VAR_RETURNING_DEFAULT;

    /*
     * If we're considering a plain Var in an ORDER BY (but not GROUP BY)
     * clause, we may need to add a table-name prefix to prevent
     * findTargetlistEntrySQL92 from misinterpreting the name as an
     * output-column name.  To avoid cluttering the output with unnecessary
     * prefixes, do so only if there is a name match to a SELECT tlist item
     * that is different from the Var.
     */
    if (*context).varInOrderBy && !(*context).inGroupBy && !need_prefix {
        let mut colno: c_int = 0;

        foreach_node!(
            TargetEntry,
            T_TargetEntry,
            tle,
            tle__state,
            (*context).targetList,
            {
                let colname: *mut c_char;

                if (*tle).resjunk {
                    continue; /* ignore junk entries */
                }
                colno += 1;

                /* This must match colname-choosing logic in get_target_list() */
                if !(*context).resultDesc.is_null() && colno <= (*(*context).resultDesc).natts {
                    colname = NameStr(
                        &raw const (*TupleDescAttr((*context).resultDesc, colno - 1)).attname,
                    );
                } else {
                    colname = (*tle).resname;
                }

                if !colname.is_null()
                    && strcmp(colname, attname) == 0
                    && !equal(var as *const c_void, (*tle).expr as *const c_void)
                {
                    need_prefix = true;
                    break;
                }
            }
        );
    }

    if !refname.is_null() && need_prefix {
        appendStringInfoString(buf, quote_identifier(refname));
        appendStringInfoChar(buf, b'.' as c_char);
    }
    if !attname.is_null() {
        appendStringInfoString(buf, quote_identifier(attname));
    } else {
        appendStringInfoChar(buf, b'*' as c_char);
        if istoplevel {
            appendStringInfo!(
                buf,
                "::%s",
                format_type_with_typemod((*var).vartype, (*var).vartypmod)
            );
        }
    }

    return attname;
}

/*
 * Deparse a Var which references OUTER_VAR, INNER_VAR, or INDEX_VAR.  This
 * routine is actually a callback for resolve_special_varno, which handles
 * finding the correct TargetEntry.  We get the expression contained in that
 * TargetEntry and just need to deparse it, a job we can throw back on
 * get_rule_expr.
 */
#[allow(unused_variables)] /* callback_arg: the C does not use it either */
unsafe fn get_special_variable(
    node: *mut Node,
    context: *mut deparse_context,
    callback_arg: *mut c_void,
) {
    let buf: StringInfo = (*context).buf;

    /*
     * For a non-Var referent, force parentheses because our caller probably
     * assumed a Var is a simple expression.
     */
    if !IsA(node, T_Var) {
        appendStringInfoChar(buf, b'(' as c_char);
    }
    get_rule_expr(node, context, true);
    if !IsA(node, T_Var) {
        appendStringInfoChar(buf, b')' as c_char);
    }
}

/*
 * Chase through plan references to special varnos (OUTER_VAR, INNER_VAR,
 * INDEX_VAR) until we find a real Var or some kind of non-Var node; then,
 * invoke the callback provided.
 */
unsafe fn resolve_special_varno(
    node: *mut Node,
    context: *mut deparse_context,
    callback: rsv_callback,
    callback_arg: *mut c_void,
) {
    pg_func!(resolve_special_varno);
    let var: *mut Var;
    let dpns: *mut deparse_namespace;

    /* This function is recursive, so let's be paranoid. */
    check_stack_depth();

    /* If it's not a Var, invoke the callback. */
    if !IsA(node, T_Var) {
        callback(node, context, callback_arg);
        return;
    }

    /* Find appropriate nesting depth */
    var = node as *mut Var;
    dpns = list_nth((*context).namespaces, (*var).varlevelsup as c_int) as *mut deparse_namespace;

    /*
     * If varno is special, recurse.  (Don't worry about varnosyn; if we're
     * here, we already decided not to use that.)
     */
    if (*var).varno == OUTER_VAR && !(*dpns).outer_tlist.is_null() {
        let tle: *mut TargetEntry;
        let mut save_dpns = MaybeUninit::<deparse_namespace>::uninit();
        let save_appendparents: *mut Bitmapset;

        tle = get_tle_by_resno((*dpns).outer_tlist, (*var).varattno);
        if tle.is_null() {
            elog!(
                ERROR,
                "bogus varattno for OUTER_VAR var: %d",
                (*var).varattno as c_int
            );
        }

        /*
         * If we're descending to the first child of an Append or MergeAppend,
         * update appendparents.  This will affect deparsing of all Vars
         * appearing within the eventually-resolved subexpression.
         */
        save_appendparents = (*context).appendparents;

        if IsA((*dpns).plan, T_Append) {
            (*context).appendparents = bms_union(
                (*context).appendparents,
                (*((*dpns).plan as *mut Append)).apprelids,
            );
        } else if IsA((*dpns).plan, T_MergeAppend) {
            (*context).appendparents = bms_union(
                (*context).appendparents,
                (*((*dpns).plan as *mut MergeAppend)).apprelids,
            );
        }

        push_child_plan(dpns, (*dpns).outer_plan, save_dpns.as_mut_ptr());
        resolve_special_varno((*tle).expr as *mut Node, context, callback, callback_arg);
        pop_child_plan(dpns, save_dpns.as_mut_ptr());
        (*context).appendparents = save_appendparents;
        return;
    } else if (*var).varno == INNER_VAR && !(*dpns).inner_tlist.is_null() {
        let tle: *mut TargetEntry;
        let mut save_dpns = MaybeUninit::<deparse_namespace>::uninit();

        tle = get_tle_by_resno((*dpns).inner_tlist, (*var).varattno);
        if tle.is_null() {
            elog!(
                ERROR,
                "bogus varattno for INNER_VAR var: %d",
                (*var).varattno as c_int
            );
        }

        push_child_plan(dpns, (*dpns).inner_plan, save_dpns.as_mut_ptr());
        resolve_special_varno((*tle).expr as *mut Node, context, callback, callback_arg);
        pop_child_plan(dpns, save_dpns.as_mut_ptr());
        return;
    } else if (*var).varno == INDEX_VAR && !(*dpns).index_tlist.is_null() {
        let tle: *mut TargetEntry;

        tle = get_tle_by_resno((*dpns).index_tlist, (*var).varattno);
        if tle.is_null() {
            elog!(
                ERROR,
                "bogus varattno for INDEX_VAR var: %d",
                (*var).varattno as c_int
            );
        }

        resolve_special_varno((*tle).expr as *mut Node, context, callback, callback_arg);
        return;
    } else if (*var).varno < 1 || (*var).varno > list_length((*dpns).rtable) {
        elog!(ERROR, "bogus varno: %d", (*var).varno);
    }

    /* Not special.  Just invoke the callback. */
    callback(node, context, callback_arg);
}

/*
 * Get the name of a field of an expression of composite type.  The
 * expression is usually a Var, but we handle other cases too.
 *
 * levelsup is an extra offset to interpret the Var's varlevelsup correctly.
 *
 * This is fairly straightforward when the expression has a named composite
 * type; we need only look up the type in the catalogs.  However, the type
 * could also be RECORD.  Since no actual table or view column is allowed to
 * have type RECORD, a Var of type RECORD must refer to a JOIN or FUNCTION RTE
 * or to a subquery output.  We drill down to find the ultimate defining
 * expression and attempt to infer the field name from it.  We ereport if we
 * can't determine the name.
 *
 * Similarly, a PARAM of type RECORD has to refer to some expression of
 * a determinable composite type.
 */
unsafe fn get_name_for_var_field(
    var: *mut Var,
    fieldno: c_int,
    levelsup: c_int,
    context: *mut deparse_context,
) -> *const c_char {
    pg_func!(get_name_for_var_field);
    let rte: *mut RangeTblEntry;
    let attnum: AttrNumber;
    let netlevelsup: c_int;
    let mut dpns: *mut deparse_namespace = null_mut();
    let varno: c_int;
    let varattno: AttrNumber;
    let tupleDesc: TupleDesc;
    let mut expr: *mut Node;

    /*
     * If it's a RowExpr that was expanded from a whole-row Var, use the
     * column names attached to it.  (We could let get_expr_result_tupdesc()
     * handle this, but it's much cheaper to just pull out the name we need.)
     */
    if IsA(var, T_RowExpr) {
        let r: *mut RowExpr = var as *mut RowExpr;

        if fieldno > 0 && fieldno <= list_length((*r).colnames) {
            return strVal(list_nth((*r).colnames, fieldno - 1));
        }
    }

    /*
     * If it's a Param of type RECORD, try to find what the Param refers to.
     */
    if IsA(var, T_Param) {
        let param: *mut Param = var as *mut Param;
        let mut ancestor_cell: *mut ListCell = null_mut();

        expr = find_param_referent(param, context, &raw mut dpns, &raw mut ancestor_cell);
        if !expr.is_null() {
            /* Found a match, so recurse to decipher the field name */
            let mut save_dpns = MaybeUninit::<deparse_namespace>::uninit();
            let result: *const c_char;

            push_ancestor_plan(dpns, ancestor_cell, save_dpns.as_mut_ptr());
            result = get_name_for_var_field(expr as *mut Var, fieldno, 0, context);
            pop_ancestor_plan(dpns, save_dpns.as_mut_ptr());
            return result;
        }
    }

    /*
     * If it's a Var of type RECORD, we have to find what the Var refers to;
     * if not, we can use get_expr_result_tupdesc().
     */
    if !IsA(var, T_Var) || (*var).vartype != RECORDOID as Oid {
        tupleDesc = get_expr_result_tupdesc(var as *mut Node, false);
        /* Got the tupdesc, so we can extract the field name */
        Assert!(fieldno >= 1 && fieldno <= (*tupleDesc).natts);
        return NameStr(&raw const (*TupleDescAttr(tupleDesc, fieldno - 1)).attname);
    }

    /* Find appropriate nesting depth */
    /* (Index + int is computed in unsigned int, then assigned to an int) */
    netlevelsup = (*var).varlevelsup.wrapping_add(levelsup as Index) as c_int;
    if netlevelsup >= list_length((*context).namespaces) {
        elog!(
            ERROR,
            "bogus varlevelsup: %d offset %d",
            (*var).varlevelsup as c_int,
            levelsup
        );
    }
    dpns = list_nth((*context).namespaces, netlevelsup) as *mut deparse_namespace;

    /*
     * If we have a syntactic referent for the Var, and we're working from a
     * parse tree, prefer to use the syntactic referent.  Otherwise, fall back
     * on the semantic referent.  (See comments in get_variable().)
     */
    if (*var).varnosyn > 0 && (*dpns).plan.is_null() {
        varno = (*var).varnosyn as c_int;
        varattno = (*var).varattnosyn;
    } else {
        varno = (*var).varno;
        varattno = (*var).varattno;
    }

    /*
     * Try to find the relevant RTE in this rtable.  In a plan tree, it's
     * likely that varno is OUTER_VAR or INNER_VAR, in which case we must dig
     * down into the subplans, or INDEX_VAR, which is resolved similarly.
     *
     * Note: unlike get_variable and resolve_special_varno, we need not worry
     * about inheritance mapping: a child Var should have the same datatype as
     * its parent, and here we're really only interested in the Var's type.
     */
    if varno >= 1 && varno <= list_length((*dpns).rtable) {
        rte = rt_fetch(varno, (*dpns).rtable);
        attnum = varattno;
    } else if varno == OUTER_VAR && !(*dpns).outer_tlist.is_null() {
        let tle: *mut TargetEntry;
        let mut save_dpns = MaybeUninit::<deparse_namespace>::uninit();
        let result: *const c_char;

        tle = get_tle_by_resno((*dpns).outer_tlist, varattno);
        if tle.is_null() {
            elog!(
                ERROR,
                "bogus varattno for OUTER_VAR var: %d",
                varattno as c_int
            );
        }

        Assert!(netlevelsup == 0);
        push_child_plan(dpns, (*dpns).outer_plan, save_dpns.as_mut_ptr());

        result = get_name_for_var_field((*tle).expr as *mut Var, fieldno, levelsup, context);

        pop_child_plan(dpns, save_dpns.as_mut_ptr());
        return result;
    } else if varno == INNER_VAR && !(*dpns).inner_tlist.is_null() {
        let tle: *mut TargetEntry;
        let mut save_dpns = MaybeUninit::<deparse_namespace>::uninit();
        let result: *const c_char;

        tle = get_tle_by_resno((*dpns).inner_tlist, varattno);
        if tle.is_null() {
            elog!(
                ERROR,
                "bogus varattno for INNER_VAR var: %d",
                varattno as c_int
            );
        }

        Assert!(netlevelsup == 0);
        push_child_plan(dpns, (*dpns).inner_plan, save_dpns.as_mut_ptr());

        result = get_name_for_var_field((*tle).expr as *mut Var, fieldno, levelsup, context);

        pop_child_plan(dpns, save_dpns.as_mut_ptr());
        return result;
    } else if varno == INDEX_VAR && !(*dpns).index_tlist.is_null() {
        let tle: *mut TargetEntry;
        let result: *const c_char;

        tle = get_tle_by_resno((*dpns).index_tlist, varattno);
        if tle.is_null() {
            elog!(
                ERROR,
                "bogus varattno for INDEX_VAR var: %d",
                varattno as c_int
            );
        }

        Assert!(netlevelsup == 0);

        result = get_name_for_var_field((*tle).expr as *mut Var, fieldno, levelsup, context);

        return result;
    } else {
        elog!(ERROR, "bogus varno: %d", varno);
        /* (the C's "return NULL;  keep compiler quiet" is unreachable) */
    }

    if attnum as c_int == InvalidAttrNumber {
        /* Var is whole-row reference to RTE, so select the right field */
        return get_rte_attribute_name(rte, fieldno as AttrNumber);
    }

    /*
     * This part has essentially the same logic as the parser's
     * expandRecordVariable() function, but we are dealing with a different
     * representation of the input context, and we only need one field name
     * not a TupleDesc.  Also, we need special cases for finding subquery and
     * CTE subplans when deparsing Plan trees.
     */
    expr = var as *mut Node; /* default if we can't drill down */

    match (*rte).rtekind {
        RTE_RELATION | RTE_VALUES | RTE_NAMEDTUPLESTORE | RTE_RESULT => {
            /*
             * This case should not occur: a column of a table, values list,
             * or ENR shouldn't have type RECORD.  Fall through and fail (most
             * likely) at the bottom.
             */
        }
        RTE_SUBQUERY => {
            /* Subselect-in-FROM: examine sub-select's output expr */
            if !(*rte).subquery.is_null() {
                let ste: *mut TargetEntry = get_tle_by_resno((*(*rte).subquery).targetList, attnum);

                if ste.is_null() || (*ste).resjunk {
                    elog!(
                        ERROR,
                        "subquery %s does not have attribute %d",
                        (*(*rte).eref).aliasname,
                        attnum as c_int
                    );
                }
                expr = (*ste).expr as *mut Node;
                if IsA(expr, T_Var) {
                    /*
                     * Recurse into the sub-select to see what its Var
                     * refers to. We have to build an additional level of
                     * namespace to keep in step with varlevelsup in the
                     * subselect; furthermore, the subquery RTE might be
                     * from an outer query level, in which case the
                     * namespace for the subselect must have that outer
                     * level as parent namespace.
                     */
                    let save_nslist: *mut List = (*context).namespaces;
                    let parent_namespaces: *mut List;
                    let mut mydpns = MaybeUninit::<deparse_namespace>::uninit();
                    let result: *const c_char;

                    parent_namespaces = list_copy_tail((*context).namespaces, netlevelsup);

                    set_deparse_for_query(mydpns.as_mut_ptr(), (*rte).subquery, parent_namespaces);

                    (*context).namespaces =
                        lcons(mydpns.as_mut_ptr() as *mut c_void, parent_namespaces);

                    result = get_name_for_var_field(expr as *mut Var, fieldno, 0, context);

                    (*context).namespaces = save_nslist;

                    return result;
                }
                /* else fall through to inspect the expression */
            } else {
                /*
                 * We're deparsing a Plan tree so we don't have complete
                 * RTE entries (in particular, rte->subquery is NULL). But
                 * the only place we'd normally see a Var directly
                 * referencing a SUBQUERY RTE is in a SubqueryScan plan
                 * node, and we can look into the child plan's tlist
                 * instead.  An exception occurs if the subquery was
                 * proven empty and optimized away: then we'd find such a
                 * Var in a childless Result node, and there's nothing in
                 * the plan tree that would let us figure out what it had
                 * originally referenced.  In that case, fall back on
                 * printing "fN", analogously to the default column names
                 * for RowExprs.
                 */
                let tle: *mut TargetEntry;
                let mut save_dpns = MaybeUninit::<deparse_namespace>::uninit();
                let result: *const c_char;

                if (*dpns).inner_plan.is_null() {
                    let dummy_name: *mut c_char = palloc(32) as *mut c_char;

                    Assert!(!(*dpns).plan.is_null() && IsA((*dpns).plan, T_Result));
                    snprintf!(dummy_name, 32, "f%d", fieldno);
                    return dummy_name;
                }
                Assert!(!(*dpns).plan.is_null() && IsA((*dpns).plan, T_SubqueryScan));

                tle = get_tle_by_resno((*dpns).inner_tlist, attnum);
                if tle.is_null() {
                    elog!(
                        ERROR,
                        "bogus varattno for subquery var: %d",
                        attnum as c_int
                    );
                }
                Assert!(netlevelsup == 0);
                push_child_plan(dpns, (*dpns).inner_plan, save_dpns.as_mut_ptr());

                result =
                    get_name_for_var_field((*tle).expr as *mut Var, fieldno, levelsup, context);

                pop_child_plan(dpns, save_dpns.as_mut_ptr());
                return result;
            }
        }
        RTE_JOIN => {
            /* Join RTE --- recursively inspect the alias variable */
            if (*rte).joinaliasvars == NIL {
                elog!(ERROR, "cannot decompile join alias var in plan tree");
            }
            Assert!(attnum > 0 && attnum as c_int <= list_length((*rte).joinaliasvars));
            expr = list_nth((*rte).joinaliasvars, attnum as c_int - 1) as *mut Node;
            Assert!(!expr.is_null());
            /* we intentionally don't strip implicit coercions here */
            if IsA(expr, T_Var) {
                /* (Index + int is computed in unsigned int, passed as an int) */
                return get_name_for_var_field(
                    expr as *mut Var,
                    fieldno,
                    (*var).varlevelsup.wrapping_add(levelsup as Index) as c_int,
                    context,
                );
            }
            /* else fall through to inspect the expression */
        }
        RTE_FUNCTION | RTE_TABLEFUNC => {
            /*
             * We couldn't get here unless a function is declared with one of
             * its result columns as RECORD, which is not allowed.
             */
        }
        RTE_CTE => {
            /* CTE reference: examine subquery's output expr */
            let mut cte: *mut CommonTableExpr = null_mut();
            let ctelevelsup: Index;
            let mut lc: *mut ListCell;

            /*
             * Try to find the referenced CTE using the namespace stack.
             */
            /* (Index + int is computed in unsigned int) */
            ctelevelsup = (*rte).ctelevelsup.wrapping_add(netlevelsup as Index);
            /* (int converted to unsigned int for the comparison) */
            if ctelevelsup >= list_length((*context).namespaces) as Index {
                lc = null_mut();
            } else {
                let ctedpns: *mut deparse_namespace;

                ctedpns =
                    list_nth((*context).namespaces, ctelevelsup as c_int) as *mut deparse_namespace;
                foreach!(lc, (*ctedpns).ctes, {
                    cte = *lfirst(lc) as *mut CommonTableExpr;
                    if strcmp((*cte).ctename, (*rte).ctename) == 0 {
                        break;
                    }
                });
            }
            if !lc.is_null() {
                let ctequery: *mut Query = (*cte).ctequery as *mut Query;
                let ste: *mut TargetEntry = get_tle_by_resno(GetCTETargetList(cte), attnum);

                if ste.is_null() || (*ste).resjunk {
                    elog!(
                        ERROR,
                        "CTE %s does not have attribute %d",
                        (*(*rte).eref).aliasname,
                        attnum as c_int
                    );
                }
                expr = (*ste).expr as *mut Node;
                if IsA(expr, T_Var) {
                    /*
                     * Recurse into the CTE to see what its Var refers to.
                     * We have to build an additional level of namespace
                     * to keep in step with varlevelsup in the CTE;
                     * furthermore it could be an outer CTE (compare
                     * SUBQUERY case above).
                     */
                    let save_nslist: *mut List = (*context).namespaces;
                    let parent_namespaces: *mut List;
                    let mut mydpns = MaybeUninit::<deparse_namespace>::uninit();
                    let result: *const c_char;

                    parent_namespaces = list_copy_tail((*context).namespaces, ctelevelsup as c_int);

                    set_deparse_for_query(mydpns.as_mut_ptr(), ctequery, parent_namespaces);

                    (*context).namespaces =
                        lcons(mydpns.as_mut_ptr() as *mut c_void, parent_namespaces);

                    result = get_name_for_var_field(expr as *mut Var, fieldno, 0, context);

                    (*context).namespaces = save_nslist;

                    return result;
                }
                /* else fall through to inspect the expression */
            } else {
                /*
                 * We're deparsing a Plan tree so we don't have a CTE
                 * list.  But the only places we'd normally see a Var
                 * directly referencing a CTE RTE are in CteScan or
                 * WorkTableScan plan nodes.  For those cases,
                 * set_deparse_plan arranged for dpns->inner_plan to be
                 * the plan node that emits the CTE or RecursiveUnion
                 * result, and we can look at its tlist instead.  As
                 * above, this can fail if the CTE has been proven empty,
                 * in which case fall back to "fN".
                 */
                let tle: *mut TargetEntry;
                let mut save_dpns = MaybeUninit::<deparse_namespace>::uninit();
                let result: *const c_char;

                if (*dpns).inner_plan.is_null() {
                    let dummy_name: *mut c_char = palloc(32) as *mut c_char;

                    Assert!(!(*dpns).plan.is_null() && IsA((*dpns).plan, T_Result));
                    snprintf!(dummy_name, 32, "f%d", fieldno);
                    return dummy_name;
                }
                Assert!(
                    !(*dpns).plan.is_null()
                        && (IsA((*dpns).plan, T_CteScan) || IsA((*dpns).plan, T_WorkTableScan))
                );

                tle = get_tle_by_resno((*dpns).inner_tlist, attnum);
                if tle.is_null() {
                    elog!(
                        ERROR,
                        "bogus varattno for subquery var: %d",
                        attnum as c_int
                    );
                }
                Assert!(netlevelsup == 0);
                push_child_plan(dpns, (*dpns).inner_plan, save_dpns.as_mut_ptr());

                result =
                    get_name_for_var_field((*tle).expr as *mut Var, fieldno, levelsup, context);

                pop_child_plan(dpns, save_dpns.as_mut_ptr());
                return result;
            }
        }
        RTE_GROUP => {
            /*
             * We couldn't get here: any Vars that reference the RTE_GROUP RTE
             * should have been replaced with the underlying grouping
             * expressions.
             */
        }
        _ => { /* (the C's switch has no default) */ }
    }

    /*
     * We now have an expression we can't expand any more, so see if
     * get_expr_result_tupdesc() can do anything with it.
     */
    tupleDesc = get_expr_result_tupdesc(expr, false);
    /* Got the tupdesc, so we can extract the field name */
    Assert!(fieldno >= 1 && fieldno <= (*tupleDesc).natts);
    return NameStr(&raw const (*TupleDescAttr(tupleDesc, fieldno - 1)).attname);
}

/*
 * Try to find the referenced expression for a PARAM_EXEC Param that might
 * reference a parameter supplied by an upper NestLoop or SubPlan plan node.
 *
 * If successful, return the expression and set *dpns_p and *ancestor_cell_p
 * appropriately for calling push_ancestor_plan().  If no referent can be
 * found, return NULL.
 */
unsafe fn find_param_referent(
    param: *mut Param,
    context: *mut deparse_context,
    dpns_p: *mut *mut deparse_namespace,
    ancestor_cell_p: *mut *mut ListCell,
) -> *mut Node {
    pg_func!(find_param_referent);
    /* Initialize output parameters to prevent compiler warnings */
    *dpns_p = null_mut();
    *ancestor_cell_p = null_mut();

    /*
     * If it's a PARAM_EXEC parameter, look for a matching NestLoopParam or
     * SubPlan argument.  This will necessarily be in some ancestor of the
     * current expression's Plan node.
     */
    if (*param).paramkind == PARAM_EXEC {
        let dpns: *mut deparse_namespace;
        let mut child_plan: *mut Plan;
        let mut lc: *mut ListCell;

        dpns = *linitial((*context).namespaces) as *mut deparse_namespace;
        child_plan = (*dpns).plan;

        foreach!(lc, (*dpns).ancestors, {
            let ancestor: *mut Node = *lfirst(lc) as *mut Node;
            let mut lc2: *mut ListCell;

            /*
             * NestLoops transmit params to their inner child only.
             */
            if IsA(ancestor, T_NestLoop) && child_plan == innerPlan(ancestor) {
                let nl: *mut NestLoop = ancestor as *mut NestLoop;

                foreach!(lc2, (*nl).nestParams, {
                    let nlp: *mut NestLoopParam = *lfirst(lc2) as *mut NestLoopParam;

                    if (*nlp).paramno == (*param).paramid {
                        /* Found a match, so return it */
                        *dpns_p = dpns;
                        *ancestor_cell_p = lc;
                        return (*nlp).paramval as *mut Node;
                    }
                });
            }

            /*
             * If ancestor is a SubPlan, check the arguments it provides.
             */
            if IsA(ancestor, T_SubPlan) {
                let subplan: *mut SubPlan = ancestor as *mut SubPlan;
                let mut lc3: *mut ListCell;
                let mut lc4: *mut ListCell;

                forboth!(lc3, (*subplan).parParam, lc4, (*subplan).args, {
                    let paramid: c_int = *lfirst_int(lc3);
                    let arg: *mut Node = *lfirst(lc4) as *mut Node;

                    if paramid == (*param).paramid {
                        /*
                         * Found a match, so return it.  But, since Vars in
                         * the arg are to be evaluated in the surrounding
                         * context, we have to point to the next ancestor item
                         * that is *not* a SubPlan.
                         */
                        let mut rest: *mut ListCell;

                        for_each_cell!(rest, (*dpns).ancestors, lnext((*dpns).ancestors, lc), {
                            let ancestor2: *mut Node = *lfirst(rest) as *mut Node;

                            if !IsA(ancestor2, T_SubPlan) {
                                *dpns_p = dpns;
                                *ancestor_cell_p = rest;
                                return arg;
                            }
                        });
                        elog!(ERROR, "SubPlan cannot be outermost ancestor");
                    }
                });

                /* SubPlan isn't a kind of Plan, so skip the rest */
                continue;
            }

            /*
             * We need not consider the ancestor's initPlan list, since
             * initplans never have any parParams.
             */

            /* No luck, crawl up to next ancestor */
            child_plan = ancestor as *mut Plan;
        });
    }

    /* No referent found */
    return null_mut();
}

/*
 * Try to find a subplan/initplan that emits the value for a PARAM_EXEC Param.
 *
 * If successful, return the generating subplan/initplan and set *column_p
 * to the subplan's 0-based output column number.
 * Otherwise, return NULL.
 */
unsafe fn find_param_generator(
    param: *mut Param,
    context: *mut deparse_context,
    column_p: *mut c_int,
) -> *mut SubPlan {
    /* Initialize output parameter to prevent compiler warnings */
    *column_p = 0;

    /*
     * If it's a PARAM_EXEC parameter, search the current plan node as well as
     * ancestor nodes looking for a subplan or initplan that emits the value
     * for the Param.  It could appear in the setParams of an initplan or
     * MULTIEXPR_SUBLINK subplan, or in the paramIds of an ancestral SubPlan.
     */
    if (*param).paramkind == PARAM_EXEC {
        let mut result: *mut SubPlan;
        let dpns: *mut deparse_namespace;
        let mut lc: *mut ListCell;

        dpns = *linitial((*context).namespaces) as *mut deparse_namespace;

        /* First check the innermost plan node's initplans */
        result = find_param_generator_initplan(param, (*dpns).plan, column_p);
        if !result.is_null() {
            return result;
        }

        /*
         * The plan's targetlist might contain MULTIEXPR_SUBLINK SubPlans,
         * which can be referenced by Params elsewhere in the targetlist.
         * (Such Params should always be in the same targetlist, so there's no
         * need to do this work at upper plan nodes.)
         */
        foreach_node!(
            TargetEntry,
            T_TargetEntry,
            tle,
            tle__state,
            (*(*dpns).plan).targetlist,
            {
                if !(*tle).expr.is_null() && IsA((*tle).expr, T_SubPlan) {
                    let subplan: *mut SubPlan = (*tle).expr as *mut SubPlan;

                    if (*subplan).subLinkType == MULTIEXPR_SUBLINK {
                        foreach_int!(paramid, paramid__state, (*subplan).setParam, {
                            if paramid == (*param).paramid {
                                /* Found a match, so return it. */
                                *column_p = foreach_current_index!(paramid__state);
                                return subplan;
                            }
                        });
                    }
                }
            }
        );

        /* No luck, so check the ancestor nodes */
        foreach!(lc, (*dpns).ancestors, {
            let ancestor: *mut Node = *lfirst(lc) as *mut Node;

            /*
             * If ancestor is a SubPlan, check the paramIds it provides.
             */
            if IsA(ancestor, T_SubPlan) {
                let subplan: *mut SubPlan = ancestor as *mut SubPlan;

                foreach_int!(paramid, paramid__state, (*subplan).paramIds, {
                    if paramid == (*param).paramid {
                        /* Found a match, so return it. */
                        *column_p = foreach_current_index!(paramid__state);
                        return subplan;
                    }
                });

                /* SubPlan isn't a kind of Plan, so skip the rest */
                continue;
            }

            /*
             * Otherwise, it's some kind of Plan node, so check its initplans.
             */
            result = find_param_generator_initplan(param, ancestor as *mut Plan, column_p);
            if !result.is_null() {
                return result;
            }

            /* No luck, crawl up to next ancestor */
        });
    }

    /* No generator found */
    return null_mut();
}

/*
 * Subroutine for find_param_generator: search one Plan node's initplans
 */
unsafe fn find_param_generator_initplan(
    param: *mut Param,
    plan: *mut Plan,
    column_p: *mut c_int,
) -> *mut SubPlan {
    foreach_node!(
        SubPlan,
        T_SubPlan,
        subplan,
        subplan__state,
        (*plan).initPlan,
        {
            foreach_int!(paramid, paramid__state, (*subplan).setParam, {
                if paramid == (*param).paramid {
                    /* Found a match, so return it. */
                    *column_p = foreach_current_index!(paramid__state);
                    return subplan;
                }
            });
        }
    );
    return null_mut();
}

/*
 * Display a Param appropriately.
 */
unsafe fn get_parameter(param: *mut Param, context: *mut deparse_context) {
    let expr: *mut Node;
    let mut dpns: *mut deparse_namespace = null_mut();
    let mut ancestor_cell: *mut ListCell = null_mut();
    let subplan: *mut SubPlan;
    let mut column: c_int = 0;

    /*
     * If it's a PARAM_EXEC parameter, try to locate the expression from which
     * the parameter was computed.  This stanza handles only cases in which
     * the Param represents an input to the subplan we are currently in.
     */
    expr = find_param_referent(param, context, &raw mut dpns, &raw mut ancestor_cell);
    if !expr.is_null() {
        /* Found a match, so print it */
        let mut save_dpns = MaybeUninit::<deparse_namespace>::uninit();
        let save_varprefix: bool;
        let need_paren: bool;

        /* Switch attention to the ancestor plan node */
        push_ancestor_plan(dpns, ancestor_cell, save_dpns.as_mut_ptr());

        /*
         * Force prefixing of Vars, since they won't belong to the relation
         * being scanned in the original plan node.
         */
        save_varprefix = (*context).varprefix;
        (*context).varprefix = true;

        /*
         * A Param's expansion is typically a Var, Aggref, GroupingFunc, or
         * upper-level Param, which wouldn't need extra parentheses.
         * Otherwise, insert parens to ensure the expression looks atomic.
         */
        need_paren = !(IsA(expr, T_Var)
            || IsA(expr, T_Aggref)
            || IsA(expr, T_GroupingFunc)
            || IsA(expr, T_Param));
        if need_paren {
            appendStringInfoChar((*context).buf, b'(' as c_char);
        }

        get_rule_expr(expr, context, false);

        if need_paren {
            appendStringInfoChar((*context).buf, b')' as c_char);
        }

        (*context).varprefix = save_varprefix;

        pop_ancestor_plan(dpns, save_dpns.as_mut_ptr());

        return;
    }

    /*
     * Alternatively, maybe it's a subplan output, which we print as a
     * reference to the subplan.  (We could drill down into the subplan and
     * print the relevant targetlist expression, but that has been deemed too
     * confusing since it would violate normal SQL scope rules.  Also, we're
     * relying on this reference to show that the testexpr containing the
     * Param has anything to do with that subplan at all.)
     */
    subplan = find_param_generator(param, context, &raw mut column);
    if !subplan.is_null() {
        let nameprefix: *const c_char;

        if (*subplan).isInitPlan {
            nameprefix = c"InitPlan ".as_ptr();
        } else {
            nameprefix = c"SubPlan ".as_ptr();
        }

        appendStringInfo!(
            (*context).buf,
            "(%s%s%s).col%d",
            if (*subplan).useHashTable {
                c"hashed ".as_ptr()
            } else {
                c"".as_ptr()
            },
            nameprefix,
            (*subplan).plan_name,
            column + 1
        );

        return;
    }

    /*
     * If it's an external parameter, see if the outermost namespace provides
     * function argument names.
     */
    if (*param).paramkind == PARAM_EXTERN && (*context).namespaces != NIL {
        dpns = *llast((*context).namespaces) as *mut deparse_namespace;
        if !(*dpns).argnames.is_null()
            && (*param).paramid > 0
            && (*param).paramid <= (*dpns).numargs
        {
            let argname: *mut c_char = *(*dpns).argnames.offset(((*param).paramid - 1) as isize);

            if !argname.is_null() {
                let mut should_qualify: bool = false;
                let mut lc: *mut ListCell;

                /*
                 * Qualify the parameter name if there are any other deparse
                 * namespaces with range tables.  This avoids qualifying in
                 * trivial cases like "RETURN a + b", but makes it safe in all
                 * other cases.
                 */
                foreach!(lc, (*context).namespaces, {
                    let depns: *mut deparse_namespace = *lfirst(lc) as *mut deparse_namespace;

                    if (*depns).rtable_names != NIL {
                        should_qualify = true;
                        break;
                    }
                });
                if should_qualify {
                    appendStringInfoString((*context).buf, quote_identifier((*dpns).funcname));
                    appendStringInfoChar((*context).buf, b'.' as c_char);
                }

                appendStringInfoString((*context).buf, quote_identifier(argname));
                return;
            }
        }
    }

    /*
     * Not PARAM_EXEC, or couldn't find referent: just print $N.
     *
     * It's a bug if we get here for anything except PARAM_EXTERN Params, but
     * in production builds printing $N seems more useful than failing.
     */
    Assert!((*param).paramkind == PARAM_EXTERN);

    appendStringInfo!((*context).buf, "$%d", (*param).paramid);
}

/*
 * get_simple_binary_op_name
 *
 * helper function for isSimpleNode
 * will return single char binary operator name, or NULL if it's not
 */
unsafe fn get_simple_binary_op_name(expr: *mut OpExpr) -> *const c_char {
    let args: *mut List = (*expr).args;

    if list_length(args) == 2 {
        /* binary operator */
        let arg1: *mut Node = *linitial(args) as *mut Node;
        let arg2: *mut Node = *lsecond(args) as *mut Node;
        let op: *const c_char;

        op = generate_operator_name((*expr).opno, exprType(arg1), exprType(arg2));
        if strlen(op) == 1 {
            return op;
        }
    }
    return core::ptr::null();
}

/*
 * isSimpleNode - check if given node is simple (doesn't need parenthesizing)
 *
 *	true   : simple in the context of parent node's type
 *	false  : not simple
 */
unsafe fn isSimpleNode(node: *mut Node, parentNode: *mut Node, prettyFlags: c_int) -> bool {
    if node.is_null() {
        return false;
    }

    match nodeTag(node) {
        T_Var | T_Const | T_Param | T_CoerceToDomainValue | T_SetToDefault | T_CurrentOfExpr => {
            /* single words: always simple */
            return true;
        }

        T_SubscriptingRef
        | T_ArrayExpr
        | T_RowExpr
        | T_CoalesceExpr
        | T_MinMaxExpr
        | T_SQLValueFunction
        | T_NextValueExpr
        | T_NullIfExpr
        | T_Aggref
        | T_GroupingFunc
        | T_WindowFunc
        | T_MergeSupportFunc
        | T_FuncExpr
        | T_JsonConstructorExpr
        | T_JsonExpr => {
            /* function-like: name(..) or name[..] */
            return true;
        }

        /* CASE keywords act as parentheses */
        T_CaseExpr => {
            return true;
        }

        T_FieldSelect => {
            /*
             * appears simple since . has top precedence, unless parent is
             * T_FieldSelect itself!
             */
            return !IsA(parentNode, T_FieldSelect);
        }

        T_FieldStore => {
            /*
             * treat like FieldSelect (probably doesn't matter)
             */
            return !IsA(parentNode, T_FieldStore);
        }

        T_CoerceToDomain => {
            /* maybe simple, check args */
            return isSimpleNode(
                (*(node as *mut CoerceToDomain)).arg as *mut Node,
                node,
                prettyFlags,
            );
        }
        T_RelabelType => {
            return isSimpleNode(
                (*(node as *mut RelabelType)).arg as *mut Node,
                node,
                prettyFlags,
            );
        }
        T_CoerceViaIO => {
            return isSimpleNode(
                (*(node as *mut CoerceViaIO)).arg as *mut Node,
                node,
                prettyFlags,
            );
        }
        T_ArrayCoerceExpr => {
            return isSimpleNode(
                (*(node as *mut ArrayCoerceExpr)).arg as *mut Node,
                node,
                prettyFlags,
            );
        }
        T_ConvertRowtypeExpr => {
            return isSimpleNode(
                (*(node as *mut ConvertRowtypeExpr)).arg as *mut Node,
                node,
                prettyFlags,
            );
        }
        T_ReturningExpr => {
            return isSimpleNode(
                (*(node as *mut ReturningExpr)).retexpr as *mut Node,
                node,
                prettyFlags,
            );
        }

        /*
         * (The C's case T_OpExpr falls through to case T_XmlExpr, which falls
         * through to case T_SubLink and the cases after it: one or-pattern,
         * with each fallen-into case's own code run only for the labels that
         * reach it.)
         */
        T_OpExpr | T_XmlExpr | T_SubLink | T_NullTest | T_BooleanTest | T_DistinctExpr
        | T_JsonIsPredicate => {
            /* case T_OpExpr: */
            if nodeTag(node) == T_OpExpr {
                /* depends on parent node type; needs further checking */
                if (prettyFlags & PRETTYFLAG_PAREN) != 0 && IsA(parentNode, T_OpExpr) {
                    let op: *const c_char;
                    let parentOp: *const c_char;
                    let is_lopriop: bool;
                    let is_hipriop: bool;
                    let is_lopriparent: bool;
                    let is_hipriparent: bool;

                    op = get_simple_binary_op_name(node as *mut OpExpr);
                    if op.is_null() {
                        return false;
                    }

                    /* We know only the basic operators + - and * / % */
                    is_lopriop = !strchr(c"+-".as_ptr(), *op as c_int).is_null();
                    is_hipriop = !strchr(c"*/%".as_ptr(), *op as c_int).is_null();
                    if !(is_lopriop || is_hipriop) {
                        return false;
                    }

                    parentOp = get_simple_binary_op_name(parentNode as *mut OpExpr);
                    if parentOp.is_null() {
                        return false;
                    }

                    is_lopriparent = !strchr(c"+-".as_ptr(), *parentOp as c_int).is_null();
                    is_hipriparent = !strchr(c"*/%".as_ptr(), *parentOp as c_int).is_null();
                    if !(is_lopriparent || is_hipriparent) {
                        return false;
                    }

                    if is_hipriop && is_lopriparent {
                        return true; /* op binds tighter than parent */
                    }

                    if is_lopriop && is_hipriparent {
                        return false;
                    }

                    /*
                     * Operators are same priority --- can skip parens only if
                     * we have (a - b) - c, not a - (b - c).
                     */
                    if node == *linitial((*(parentNode as *mut OpExpr)).args) as *mut Node {
                        return true;
                    }

                    return false;
                }
                /* else do the same stuff as for T_SubLink et al. */
            }
            /* pg_fallthrough */

            /* case T_XmlExpr: */
            if nodeTag(node) == T_OpExpr || nodeTag(node) == T_XmlExpr {
                /*
                 * Function-like (name(..)), except "x IS DOCUMENT", which is a
                 * postfix test like IS NULL.  (The IsA check is needed because
                 * T_OpExpr falls through to here.)
                 */
                if IsA(node, T_XmlExpr) && (*(node as *mut XmlExpr)).op != IS_DOCUMENT {
                    return true;
                }
            }
            /* pg_fallthrough */

            /* case T_SubLink, T_NullTest, T_BooleanTest, T_DistinctExpr, T_JsonIsPredicate: */
            match nodeTag(parentNode) {
                T_FuncExpr => {
                    /* special handling for casts and COERCE_SQL_SYNTAX */
                    let type_: CoercionForm = (*(parentNode as *mut FuncExpr)).funcformat;

                    if type_ == COERCE_EXPLICIT_CAST
                        || type_ == COERCE_IMPLICIT_CAST
                        || type_ == COERCE_SQL_SYNTAX
                    {
                        return false;
                    }
                    return true; /* own parentheses */
                }
                T_BoolExpr           /* lower precedence */
                | T_SubscriptingRef  /* other separators */
                | T_ArrayExpr        /* other separators */
                | T_RowExpr          /* other separators */
                | T_CoalesceExpr     /* own parentheses */
                | T_MinMaxExpr       /* own parentheses */
                | T_NullIfExpr       /* other separators */
                | T_Aggref           /* own parentheses */
                | T_GroupingFunc     /* own parentheses */
                | T_WindowFunc       /* own parentheses */
                | T_CaseExpr         /* other separators */ => {
                    return true;
                }
                T_XmlExpr => {
                    /* own parentheses, except IS DOCUMENT */
                    return (*(parentNode as *mut XmlExpr)).op != IS_DOCUMENT;
                }
                _ => {
                    return false;
                }
            }
        }

        T_BoolExpr => match nodeTag(parentNode) {
            T_BoolExpr => {
                if (prettyFlags & PRETTYFLAG_PAREN) != 0 {
                    let type_: BoolExprType;
                    let parentType: BoolExprType;

                    type_ = (*(node as *mut BoolExpr)).boolop;
                    parentType = (*(parentNode as *mut BoolExpr)).boolop;
                    match type_ {
                        NOT_EXPR | AND_EXPR => {
                            if parentType == AND_EXPR || parentType == OR_EXPR {
                                return true;
                            }
                        }
                        OR_EXPR => {
                            if parentType == OR_EXPR {
                                return true;
                            }
                        }
                        _ => {
                            /* (the C's switch has no default) */
                        }
                    }
                }
                return false;
            }
            T_FuncExpr => {
                /* special handling for casts and COERCE_SQL_SYNTAX */
                let type_: CoercionForm = (*(parentNode as *mut FuncExpr)).funcformat;

                if type_ == COERCE_EXPLICIT_CAST
                    || type_ == COERCE_IMPLICIT_CAST
                    || type_ == COERCE_SQL_SYNTAX
                {
                    return false;
                }
                return true; /* own parentheses */
            }
            T_SubscriptingRef  /* other separators */
            | T_ArrayExpr      /* other separators */
            | T_RowExpr        /* other separators */
            | T_CoalesceExpr   /* own parentheses */
            | T_MinMaxExpr     /* own parentheses */
            | T_NullIfExpr     /* other separators */
            | T_Aggref         /* own parentheses */
            | T_GroupingFunc   /* own parentheses */
            | T_WindowFunc     /* own parentheses */
            | T_CaseExpr       /* other separators */
            | T_JsonExpr       /* own parentheses */ => {
                return true;
            }
            T_XmlExpr => {
                /* own parentheses, except IS DOCUMENT */
                return (*(parentNode as *mut XmlExpr)).op != IS_DOCUMENT;
            }
            _ => {
                return false;
            }
        },

        T_JsonValueExpr => {
            /* maybe simple, check args */
            return isSimpleNode(
                (*(node as *mut JsonValueExpr)).raw_expr as *mut Node,
                node,
                prettyFlags,
            );
        }

        _ => {}
    }
    /* those we don't know: in dubio complexo */
    return false;
}

/*
 * appendContextKeyword - append a keyword to buffer
 *
 * If prettyPrint is enabled, perform a line break, and adjust indentation.
 * Otherwise, just append the keyword.
 */
unsafe fn appendContextKeyword(
    context: *mut deparse_context,
    str: *const c_char,
    indentBefore: c_int,
    indentAfter: c_int,
    indentPlus: c_int,
) {
    let buf: StringInfo = (*context).buf;

    if PRETTY_INDENT(context) != 0 {
        let mut indentAmount: c_int;

        (*context).indentLevel += indentBefore;

        /* remove any trailing spaces currently in the buffer ... */
        removeStringInfoSpaces(buf);
        /* ... then add a newline and some spaces */
        appendStringInfoChar(buf, b'\n' as c_char);

        if (*context).indentLevel < PRETTYINDENT_LIMIT {
            indentAmount = Max((*context).indentLevel, 0) + indentPlus;
        } else {
            /*
             * If we're indented more than PRETTYINDENT_LIMIT characters, try
             * to conserve horizontal space by reducing the per-level
             * indentation.  For best results the scale factor here should
             * divide all the indent amounts that get added to indentLevel
             * (PRETTYINDENT_STD, etc).  It's important that the indentation
             * not grow unboundedly, else deeply-nested trees use O(N^2)
             * whitespace; so we also wrap modulo PRETTYINDENT_LIMIT.
             */
            indentAmount = PRETTYINDENT_LIMIT
                + ((*context).indentLevel - PRETTYINDENT_LIMIT) / (PRETTYINDENT_STD / 2);
            indentAmount %= PRETTYINDENT_LIMIT;
            /* scale/wrap logic affects indentLevel, but not indentPlus */
            indentAmount += indentPlus;
        }
        appendStringInfoSpaces(buf, indentAmount);

        appendStringInfoString(buf, str);

        (*context).indentLevel += indentAfter;
        if (*context).indentLevel < 0 {
            (*context).indentLevel = 0;
        }
    } else {
        appendStringInfoString(buf, str);
    }
}

/*
 * removeStringInfoSpaces - delete trailing spaces from a buffer.
 *
 * Possibly this should move to stringinfo.c at some point.
 */
unsafe fn removeStringInfoSpaces(str: StringInfo) {
    while (*str).len > 0 && *(*str).data.offset(((*str).len - 1) as isize) == b' ' as c_char {
        (*str).len -= 1;
        *(*str).data.offset((*str).len as isize) = b'\0' as c_char;
    }
}

/*
 * get_rule_expr_paren	- deparse expr using get_rule_expr,
 * embracing the string with parentheses if necessary for prettyPrint.
 *
 * Never embrace if prettyFlags=0, because it's done in the calling node.
 *
 * Any node that does *not* embrace its argument node by sql syntax (with
 * parentheses, non-operator keywords like CASE/WHEN/ON, or comma etc) should
 * use get_rule_expr_paren instead of get_rule_expr so parentheses can be
 * added.
 */
unsafe fn get_rule_expr_paren(
    node: *mut Node,
    context: *mut deparse_context,
    showimplicit: bool,
    parentNode: *mut Node,
) {
    let need_paren: bool;

    need_paren =
        PRETTY_PAREN(context) != 0 && !isSimpleNode(node, parentNode, (*context).prettyFlags);

    if need_paren {
        appendStringInfoChar((*context).buf, b'(' as c_char);
    }

    get_rule_expr(node, context, showimplicit);

    if need_paren {
        appendStringInfoChar((*context).buf, b')' as c_char);
    }
}

unsafe fn get_json_behavior(
    behavior: *mut JsonBehavior,
    context: *mut deparse_context,
    on: *const c_char,
) {
    pg_func!(get_json_behavior);
    /*
     * The order of array elements must correspond to the order of
     * JsonBehaviorType members.
     */
    let behavior_names: [*const c_char; 9] = [
        c" NULL".as_ptr(),
        c" ERROR".as_ptr(),
        c" EMPTY".as_ptr(),
        c" TRUE".as_ptr(),
        c" FALSE".as_ptr(),
        c" UNKNOWN".as_ptr(),
        c" EMPTY ARRAY".as_ptr(),
        c" EMPTY OBJECT".as_ptr(),
        c" DEFAULT ".as_ptr(),
    ];

    /* (the enum compared with lengthof's size_t is converted to size_t) */
    if ((*behavior).btype as c_int) < 0 || (*behavior).btype as usize >= behavior_names.len() {
        elog!(
            ERROR,
            "invalid json behavior type: %d",
            (*behavior).btype as c_int
        );
    }

    /* (in range: checked just above) */
    appendStringInfoString((*context).buf, behavior_names[(*behavior).btype as usize]);

    if (*behavior).btype == JSON_BEHAVIOR_DEFAULT {
        get_rule_expr((*behavior).expr, context, false);
    }

    appendStringInfo!((*context).buf, " ON %s", on);
}

/*
 * get_json_expr_options
 *
 * Parse back common options for JSON_QUERY, JSON_VALUE, JSON_EXISTS and
 * JSON_TABLE columns.
 */
unsafe fn get_json_expr_options(
    jsexpr: *mut JsonExpr,
    context: *mut deparse_context,
    default_behavior: JsonBehaviorType,
) {
    if (*jsexpr).op == JSON_QUERY_OP {
        if (*jsexpr).wrapper == JSW_CONDITIONAL {
            appendStringInfoString((*context).buf, c" WITH CONDITIONAL WRAPPER".as_ptr());
        } else if (*jsexpr).wrapper == JSW_UNCONDITIONAL {
            appendStringInfoString((*context).buf, c" WITH UNCONDITIONAL WRAPPER".as_ptr());
        }
        /* The default */
        else if (*jsexpr).wrapper == JSW_NONE || (*jsexpr).wrapper == JSW_UNSPEC {
            appendStringInfoString((*context).buf, c" WITHOUT WRAPPER".as_ptr());
        }

        if (*jsexpr).omit_quotes {
            appendStringInfoString((*context).buf, c" OMIT QUOTES".as_ptr());
        }
        /* The default */
        else {
            appendStringInfoString((*context).buf, c" KEEP QUOTES".as_ptr());
        }
    }

    if !(*jsexpr).on_empty.is_null() && (*(*jsexpr).on_empty).btype != default_behavior {
        get_json_behavior((*jsexpr).on_empty, context, c"EMPTY".as_ptr());
    }

    if !(*jsexpr).on_error.is_null() && (*(*jsexpr).on_error).btype != default_behavior {
        get_json_behavior((*jsexpr).on_error, context, c"ERROR".as_ptr());
    }
}

/* ----------
 * get_rule_expr			- Parse back an expression
 *
 * Note: showimplicit determines whether we display any implicit cast that
 * is present at the top of the expression tree.  It is a passed argument,
 * not a field of the context struct, because we change the value as we
 * recurse down into the expression.  In general we suppress implicit casts
 * when the result type is known with certainty (eg, the arguments of an
 * OR must be boolean).  We display implicit casts for arguments of functions
 * and operators, since this is needed to be certain that the same function
 * or operator will be chosen when the expression is re-parsed.
 * ----------
 */
unsafe fn get_rule_expr(node: *mut Node, context: *mut deparse_context, showimplicit: bool) {
    pg_func!(get_rule_expr);
    let buf: StringInfo = (*context).buf;

    if node.is_null() {
        return;
    }

    /* Guard against excessively long or deeply-nested queries */
    CHECK_FOR_INTERRUPTS();
    check_stack_depth();

    /*
     * Each level of get_rule_expr must emit an indivisible term
     * (parenthesized if necessary) to ensure result is reparsed into the same
     * expression tree.  The only exception is that when the input is a List,
     * we emit the component items comma-separated with no surrounding
     * decoration; this is convenient for most callers.
     */
    /*
     * (A C "break" out of the middle of a case is a break out of that arm's
     * labelled block 'case.)
     */
    match nodeTag(node) {
        T_Var => {
            let _ = get_variable(node as *mut Var, 0, false, context);
        }

        T_Const => {
            get_const_expr(node as *mut Const, context, 0);
        }

        T_Param => {
            get_parameter(node as *mut Param, context);
        }

        T_Aggref => {
            get_agg_expr(node as *mut Aggref, context, node as *mut Aggref);
        }

        T_GroupingFunc => {
            let gexpr: *mut GroupingFunc = node as *mut GroupingFunc;

            appendStringInfoString(buf, c"GROUPING(".as_ptr());
            get_rule_expr((*gexpr).args as *mut Node, context, true);
            appendStringInfoChar(buf, b')' as c_char);
        }

        T_WindowFunc => {
            get_windowfunc_expr(node as *mut WindowFunc, context);
        }

        T_MergeSupportFunc => {
            appendStringInfoString(buf, c"MERGE_ACTION()".as_ptr());
        }

        T_SubscriptingRef => 'case: {
            let sbsref: *mut SubscriptingRef = node as *mut SubscriptingRef;
            let need_parens: bool;

            /*
             * If the argument is a CaseTestExpr, we must be inside a
             * FieldStore, ie, we are assigning to an element of an array
             * within a composite column.  Since we already punted on
             * displaying the FieldStore's target information, just punt
             * here too, and display only the assignment source
             * expression.
             */
            if IsA((*sbsref).refexpr, T_CaseTestExpr) {
                Assert!(!(*sbsref).refassgnexpr.is_null());
                get_rule_expr((*sbsref).refassgnexpr as *mut Node, context, showimplicit);
                break 'case;
            }

            /*
             * Parenthesize the argument unless it's a simple Var or a
             * FieldSelect.  (In particular, if it's another
             * SubscriptingRef, we *must* parenthesize to avoid
             * confusion.)
             */
            need_parens = !IsA((*sbsref).refexpr, T_Var) && !IsA((*sbsref).refexpr, T_FieldSelect);
            if need_parens {
                appendStringInfoChar(buf, b'(' as c_char);
            }
            get_rule_expr((*sbsref).refexpr as *mut Node, context, showimplicit);
            if need_parens {
                appendStringInfoChar(buf, b')' as c_char);
            }

            /*
             * If there's a refassgnexpr, we want to print the node in the
             * format "container[subscripts] := refassgnexpr".  This is
             * not legal SQL, so decompilation of INSERT or UPDATE
             * statements should always use processIndirection as part of
             * the statement-level syntax.  We should only see this when
             * EXPLAIN tries to print the targetlist of a plan resulting
             * from such a statement.
             */
            if !(*sbsref).refassgnexpr.is_null() {
                let refassgnexpr: *mut Node;

                /*
                 * Use processIndirection to print this node's subscripts
                 * as well as any additional field selections or
                 * subscripting in immediate descendants.  It returns the
                 * RHS expr that is actually being "assigned".
                 */
                refassgnexpr = processIndirection(node, context);
                appendStringInfoString(buf, c" := ".as_ptr());
                get_rule_expr(refassgnexpr, context, showimplicit);
            } else {
                /* Just an ordinary container fetch, so print subscripts */
                printSubscripts(sbsref, context);
            }
        }

        T_FuncExpr => {
            get_func_expr(node as *mut FuncExpr, context, showimplicit);
        }

        T_NamedArgExpr => {
            let na: *mut NamedArgExpr = node as *mut NamedArgExpr;

            appendStringInfo!(buf, "%s => ", quote_identifier((*na).name));
            get_rule_expr((*na).arg as *mut Node, context, showimplicit);
        }

        T_OpExpr => {
            get_oper_expr(node as *mut OpExpr, context);
        }

        T_DistinctExpr => {
            let expr: *mut DistinctExpr = node as *mut DistinctExpr;
            let args: *mut List = (*expr).args;
            let arg1: *mut Node = *linitial(args) as *mut Node;
            let arg2: *mut Node = *lsecond(args) as *mut Node;

            if PRETTY_PAREN(context) == 0 {
                appendStringInfoChar(buf, b'(' as c_char);
            }
            get_rule_expr_paren(arg1, context, true, node);
            appendStringInfoString(buf, c" IS DISTINCT FROM ".as_ptr());
            get_rule_expr_paren(arg2, context, true, node);
            if PRETTY_PAREN(context) == 0 {
                appendStringInfoChar(buf, b')' as c_char);
            }
        }

        T_NullIfExpr => {
            let nullifexpr: *mut NullIfExpr = node as *mut NullIfExpr;

            appendStringInfoString(buf, c"NULLIF(".as_ptr());
            get_rule_expr((*nullifexpr).args as *mut Node, context, true);
            appendStringInfoChar(buf, b')' as c_char);
        }

        T_ScalarArrayOpExpr => {
            let expr: *mut ScalarArrayOpExpr = node as *mut ScalarArrayOpExpr;
            let args: *mut List = (*expr).args;
            let arg1: *mut Node = *linitial(args) as *mut Node;
            let arg2: *mut Node = *lsecond(args) as *mut Node;

            if PRETTY_PAREN(context) == 0 {
                appendStringInfoChar(buf, b'(' as c_char);
            }
            get_rule_expr_paren(arg1, context, true, node);
            appendStringInfo!(
                buf,
                " %s %s (",
                generate_operator_name(
                    (*expr).opno,
                    exprType(arg1),
                    get_base_element_type(exprType(arg2))
                ),
                if (*expr).useOr {
                    c"ANY".as_ptr()
                } else {
                    c"ALL".as_ptr()
                }
            );
            get_rule_expr_paren(arg2, context, true, node);

            /*
             * There's inherent ambiguity in "x op ANY/ALL (y)" when y is
             * a bare sub-SELECT.  Since we're here, the sub-SELECT must
             * be meant as a scalar sub-SELECT yielding an array value to
             * be used in ScalarArrayOpExpr; but the grammar will
             * preferentially interpret such a construct as an ANY/ALL
             * SubLink.  To prevent misparsing the output that way, insert
             * a dummy coercion (which will be stripped by parse analysis,
             * so no inefficiency is added in dump and reload).  This is
             * indeed most likely what the user wrote to get the construct
             * accepted in the first place.
             */
            if IsA(arg2, T_SubLink) && (*(arg2 as *mut SubLink)).subLinkType == EXPR_SUBLINK {
                appendStringInfo!(
                    buf,
                    "::%s",
                    format_type_with_typemod(exprType(arg2), exprTypmod(arg2))
                );
            }
            appendStringInfoChar(buf, b')' as c_char);
            if PRETTY_PAREN(context) == 0 {
                appendStringInfoChar(buf, b')' as c_char);
            }
        }

        T_BoolExpr => {
            let expr: *mut BoolExpr = node as *mut BoolExpr;
            let first_arg: *mut Node = *linitial((*expr).args) as *mut Node;
            let mut arg: *mut ListCell;

            match (*expr).boolop {
                AND_EXPR => {
                    if PRETTY_PAREN(context) == 0 {
                        appendStringInfoChar(buf, b'(' as c_char);
                    }
                    get_rule_expr_paren(first_arg, context, false, node);
                    for_each_from!(arg, (*expr).args, 1, {
                        appendStringInfoString(buf, c" AND ".as_ptr());
                        get_rule_expr_paren(*lfirst(arg) as *mut Node, context, false, node);
                    });
                    if PRETTY_PAREN(context) == 0 {
                        appendStringInfoChar(buf, b')' as c_char);
                    }
                }

                OR_EXPR => {
                    if PRETTY_PAREN(context) == 0 {
                        appendStringInfoChar(buf, b'(' as c_char);
                    }
                    get_rule_expr_paren(first_arg, context, false, node);
                    for_each_from!(arg, (*expr).args, 1, {
                        appendStringInfoString(buf, c" OR ".as_ptr());
                        get_rule_expr_paren(*lfirst(arg) as *mut Node, context, false, node);
                    });
                    if PRETTY_PAREN(context) == 0 {
                        appendStringInfoChar(buf, b')' as c_char);
                    }
                }

                NOT_EXPR => {
                    if PRETTY_PAREN(context) == 0 {
                        appendStringInfoChar(buf, b'(' as c_char);
                    }
                    appendStringInfoString(buf, c"NOT ".as_ptr());
                    get_rule_expr_paren(first_arg, context, false, node);
                    if PRETTY_PAREN(context) == 0 {
                        appendStringInfoChar(buf, b')' as c_char);
                    }
                }

                _ => {
                    elog!(ERROR, "unrecognized boolop: %d", (*expr).boolop as c_int);
                }
            }
        }

        T_SubLink => {
            get_sublink_expr(node as *mut SubLink, context);
        }

        T_SubPlan => {
            let subplan: *mut SubPlan = node as *mut SubPlan;

            /*
             * We cannot see an already-planned subplan in rule deparsing,
             * only while EXPLAINing a query plan.  We don't try to
             * reconstruct the original SQL, just reference the subplan
             * that appears elsewhere in EXPLAIN's result.  It does seem
             * useful to show the subLinkType and testexpr (if any), and
             * we also note whether the subplan will be hashed.
             */
            match (*subplan).subLinkType {
                EXISTS_SUBLINK => {
                    appendStringInfoString(buf, c"EXISTS(".as_ptr());
                    Assert!((*subplan).testexpr.is_null());
                }
                ALL_SUBLINK => {
                    appendStringInfoString(buf, c"(ALL ".as_ptr());
                    Assert!(!(*subplan).testexpr.is_null());
                }
                ANY_SUBLINK => {
                    appendStringInfoString(buf, c"(ANY ".as_ptr());
                    Assert!(!(*subplan).testexpr.is_null());
                }
                ROWCOMPARE_SUBLINK => {
                    /* Parenthesizing the testexpr seems sufficient */
                    appendStringInfoChar(buf, b'(' as c_char);
                    Assert!(!(*subplan).testexpr.is_null());
                }
                EXPR_SUBLINK => {
                    /* No need to decorate these subplan references */
                    appendStringInfoChar(buf, b'(' as c_char);
                    Assert!((*subplan).testexpr.is_null());
                }
                MULTIEXPR_SUBLINK => {
                    /* MULTIEXPR isn't executed in the normal way */
                    appendStringInfoString(buf, c"(rescan ".as_ptr());
                    Assert!((*subplan).testexpr.is_null());
                }
                ARRAY_SUBLINK => {
                    appendStringInfoString(buf, c"ARRAY(".as_ptr());
                    Assert!((*subplan).testexpr.is_null());
                }
                CTE_SUBLINK => {
                    /* This case is unreachable within expressions */
                    appendStringInfoString(buf, c"CTE(".as_ptr());
                    Assert!((*subplan).testexpr.is_null());
                }
                _ => { /* (the C's switch has no default) */ }
            }

            if !(*subplan).testexpr.is_null() {
                let dpns: *mut deparse_namespace;

                /*
                 * Push SubPlan into ancestors list while deparsing
                 * testexpr, so that we can handle PARAM_EXEC references
                 * to the SubPlan's paramIds.  (This makes it look like
                 * the SubPlan is an "ancestor" of the current plan node,
                 * which is a little weird, but it does no harm.)  In this
                 * path, we don't need to mention the SubPlan explicitly,
                 * because the referencing Params will show its existence.
                 */
                dpns = *linitial((*context).namespaces) as *mut deparse_namespace;
                (*dpns).ancestors = lcons(subplan as *mut c_void, (*dpns).ancestors);

                get_rule_expr((*subplan).testexpr, context, showimplicit);
                appendStringInfoChar(buf, b')' as c_char);

                (*dpns).ancestors = list_delete_first((*dpns).ancestors);
            } else {
                let nameprefix: *const c_char;

                /* No referencing Params, so show the SubPlan's name */
                if (*subplan).isInitPlan {
                    nameprefix = c"InitPlan ".as_ptr();
                } else {
                    nameprefix = c"SubPlan ".as_ptr();
                }
                if (*subplan).useHashTable {
                    appendStringInfo!(buf, "hashed %s%s)", nameprefix, (*subplan).plan_name);
                } else {
                    appendStringInfo!(buf, "%s%s)", nameprefix, (*subplan).plan_name);
                }
            }
        }

        T_AlternativeSubPlan => {
            let asplan: *mut AlternativeSubPlan = node as *mut AlternativeSubPlan;
            let mut lc: *mut ListCell;

            /*
             * This case cannot be reached in normal usage, since no
             * AlternativeSubPlan can appear either in parsetrees or
             * finished plan trees.  We keep it just in case somebody
             * wants to use this code to print planner data structures.
             */
            appendStringInfoString(buf, c"(alternatives: ".as_ptr());
            foreach!(lc, (*asplan).subplans, {
                let splan: *mut SubPlan = lfirst_node::<SubPlan>(T_SubPlan, lc);
                let nameprefix: *const c_char;

                if (*splan).isInitPlan {
                    nameprefix = c"InitPlan ".as_ptr();
                } else {
                    nameprefix = c"SubPlan ".as_ptr();
                }
                if (*splan).useHashTable {
                    appendStringInfo!(buf, "hashed %s%s", nameprefix, (*splan).plan_name);
                } else {
                    appendStringInfo!(buf, "%s%s", nameprefix, (*splan).plan_name);
                }
                if !lnext((*asplan).subplans, lc).is_null() {
                    appendStringInfoString(buf, c" or ".as_ptr());
                }
            });
            appendStringInfoChar(buf, b')' as c_char);
        }

        T_FieldSelect => {
            let fselect: *mut FieldSelect = node as *mut FieldSelect;
            let arg: *mut Node = (*fselect).arg as *mut Node;
            let fno: c_int = (*fselect).fieldnum as c_int;
            let fieldname: *const c_char;
            let need_parens: bool;

            /*
             * Parenthesize the argument unless it's a SubscriptingRef or
             * another FieldSelect.  Note in particular that it would be
             * WRONG to not parenthesize a Var argument; simplicity is not
             * the issue here, having the right number of names is.
             */
            need_parens = !IsA(arg, T_SubscriptingRef) && !IsA(arg, T_FieldSelect);
            if need_parens {
                appendStringInfoChar(buf, b'(' as c_char);
            }
            get_rule_expr(arg, context, true);
            if need_parens {
                appendStringInfoChar(buf, b')' as c_char);
            }

            /*
             * Get and print the field name.
             */
            fieldname = get_name_for_var_field(arg as *mut Var, fno, 0, context);
            appendStringInfo!(buf, ".%s", quote_identifier(fieldname));
        }

        T_FieldStore => {
            let fstore: *mut FieldStore = node as *mut FieldStore;
            let need_parens: bool;

            /*
             * There is no good way to represent a FieldStore as real SQL,
             * so decompilation of INSERT or UPDATE statements should
             * always use processIndirection as part of the
             * statement-level syntax.  We should only get here when
             * EXPLAIN tries to print the targetlist of a plan resulting
             * from such a statement.  The plan case is even harder than
             * ordinary rules would be, because the planner tries to
             * collapse multiple assignments to the same field or subfield
             * into one FieldStore; so we can see a list of target fields
             * not just one, and the arguments could be FieldStores
             * themselves.  We don't bother to try to print the target
             * field names; we just print the source arguments, with a
             * ROW() around them if there's more than one.  This isn't
             * terribly complete, but it's probably good enough for
             * EXPLAIN's purposes; especially since anything more would be
             * either hopelessly confusing or an even poorer
             * representation of what the plan is actually doing.
             */
            need_parens = list_length((*fstore).newvals) != 1;
            if need_parens {
                appendStringInfoString(buf, c"ROW(".as_ptr());
            }
            get_rule_expr((*fstore).newvals as *mut Node, context, showimplicit);
            if need_parens {
                appendStringInfoChar(buf, b')' as c_char);
            }
        }

        T_RelabelType => {
            let relabel: *mut RelabelType = node as *mut RelabelType;
            let arg: *mut Node = (*relabel).arg as *mut Node;

            if (*relabel).relabelformat == COERCE_IMPLICIT_CAST && !showimplicit {
                /* don't show the implicit cast */
                get_rule_expr_paren(arg, context, false, node);
            } else {
                get_coercion_expr(
                    arg,
                    context,
                    (*relabel).resulttype,
                    (*relabel).resulttypmod,
                    node,
                );
            }
        }

        T_CoerceViaIO => {
            let iocoerce: *mut CoerceViaIO = node as *mut CoerceViaIO;
            let arg: *mut Node = (*iocoerce).arg as *mut Node;

            if (*iocoerce).coerceformat == COERCE_IMPLICIT_CAST && !showimplicit {
                /* don't show the implicit cast */
                get_rule_expr_paren(arg, context, false, node);
            } else {
                get_coercion_expr(arg, context, (*iocoerce).resulttype, -1, node);
            }
        }

        T_ArrayCoerceExpr => {
            let acoerce: *mut ArrayCoerceExpr = node as *mut ArrayCoerceExpr;
            let arg: *mut Node = (*acoerce).arg as *mut Node;

            if (*acoerce).coerceformat == COERCE_IMPLICIT_CAST && !showimplicit {
                /* don't show the implicit cast */
                get_rule_expr_paren(arg, context, false, node);
            } else {
                get_coercion_expr(
                    arg,
                    context,
                    (*acoerce).resulttype,
                    (*acoerce).resulttypmod,
                    node,
                );
            }
        }

        T_ConvertRowtypeExpr => {
            let convert: *mut ConvertRowtypeExpr = node as *mut ConvertRowtypeExpr;
            let arg: *mut Node = (*convert).arg as *mut Node;

            if (*convert).convertformat == COERCE_IMPLICIT_CAST && !showimplicit {
                /* don't show the implicit cast */
                get_rule_expr_paren(arg, context, false, node);
            } else {
                get_coercion_expr(arg, context, (*convert).resulttype, -1, node);
            }
        }

        T_CollateExpr => {
            let collate: *mut CollateExpr = node as *mut CollateExpr;
            let arg: *mut Node = (*collate).arg as *mut Node;

            if PRETTY_PAREN(context) == 0 {
                appendStringInfoChar(buf, b'(' as c_char);
            }
            get_rule_expr_paren(arg, context, showimplicit, node);
            appendStringInfo!(
                buf,
                " COLLATE %s",
                generate_collation_name((*collate).collOid)
            );
            if PRETTY_PAREN(context) == 0 {
                appendStringInfoChar(buf, b')' as c_char);
            }
        }

        T_CaseExpr => {
            let caseexpr: *mut CaseExpr = node as *mut CaseExpr;
            let mut temp: *mut ListCell;

            appendContextKeyword(context, c"CASE".as_ptr(), 0, PRETTYINDENT_VAR, 0);
            if !(*caseexpr).arg.is_null() {
                appendStringInfoChar(buf, b' ' as c_char);
                get_rule_expr((*caseexpr).arg as *mut Node, context, true);
            }
            foreach!(temp, (*caseexpr).args, {
                let when: *mut CaseWhen = *lfirst(temp) as *mut CaseWhen;
                let mut w: *mut Node = (*when).expr as *mut Node;

                if !(*caseexpr).arg.is_null() {
                    /*
                     * The parser should have produced WHEN clauses of the
                     * form "CaseTestExpr = RHS", possibly with an
                     * implicit coercion inserted above the CaseTestExpr.
                     * For accurate decompilation of rules it's essential
                     * that we show just the RHS.  However in an
                     * expression that's been through the optimizer, the
                     * WHEN clause could be almost anything (since the
                     * equality operator could have been expanded into an
                     * inline function).  If we don't recognize the form
                     * of the WHEN clause, just punt and display it as-is.
                     */
                    if IsA(w, T_OpExpr) {
                        let args: *mut List = (*(w as *mut OpExpr)).args;

                        if list_length(args) == 2
                            && IsA(
                                strip_implicit_coercions(*linitial(args) as *mut Node),
                                T_CaseTestExpr,
                            )
                        {
                            w = *lsecond(args) as *mut Node;
                        }
                    }
                }

                if PRETTY_INDENT(context) == 0 {
                    appendStringInfoChar(buf, b' ' as c_char);
                }
                appendContextKeyword(context, c"WHEN ".as_ptr(), 0, 0, 0);
                get_rule_expr(w, context, false);
                appendStringInfoString(buf, c" THEN ".as_ptr());
                get_rule_expr((*when).result as *mut Node, context, true);
            });
            if PRETTY_INDENT(context) == 0 {
                appendStringInfoChar(buf, b' ' as c_char);
            }
            appendContextKeyword(context, c"ELSE ".as_ptr(), 0, 0, 0);
            get_rule_expr((*caseexpr).defresult as *mut Node, context, true);
            if PRETTY_INDENT(context) == 0 {
                appendStringInfoChar(buf, b' ' as c_char);
            }
            appendContextKeyword(context, c"END".as_ptr(), -PRETTYINDENT_VAR, 0, 0);
        }

        T_CaseTestExpr => {
            /*
             * Normally we should never get here, since for expressions
             * that can contain this node type we attempt to avoid
             * recursing to it.  But in an optimized expression we might
             * be unable to avoid that (see comments for CaseExpr).  If we
             * do see one, print it as CASE_TEST_EXPR.
             */
            appendStringInfoString(buf, c"CASE_TEST_EXPR".as_ptr());
        }

        T_ArrayExpr => {
            let arrayexpr: *mut ArrayExpr = node as *mut ArrayExpr;

            appendStringInfoString(buf, c"ARRAY[".as_ptr());
            get_rule_expr((*arrayexpr).elements as *mut Node, context, true);
            appendStringInfoChar(buf, b']' as c_char);

            /*
             * If the array isn't empty, we assume its elements are
             * coerced to the desired type.  If it's empty, though, we
             * need an explicit coercion to the array type.
             */
            if (*arrayexpr).elements == NIL {
                appendStringInfo!(
                    buf,
                    "::%s",
                    format_type_with_typemod((*arrayexpr).array_typeid, -1)
                );
            }
        }

        T_RowExpr => {
            let rowexpr: *mut RowExpr = node as *mut RowExpr;
            let mut tupdesc: TupleDesc = null_mut();
            let mut arg: *mut ListCell;
            let mut i: c_int;
            let mut sep: *const c_char;

            /*
             * If it's a named type and not RECORD, we may have to skip
             * dropped columns and/or claim there are NULLs for added
             * columns.
             */
            if (*rowexpr).row_typeid != RECORDOID as Oid {
                tupdesc = lookup_rowtype_tupdesc((*rowexpr).row_typeid, -1);
                Assert!(list_length((*rowexpr).args) <= (*tupdesc).natts);
            }

            /*
             * SQL99 allows "ROW" to be omitted when there is more than
             * one column, but for simplicity we always print it.
             */
            appendStringInfoString(buf, c"ROW(".as_ptr());
            sep = c"".as_ptr();
            i = 0;
            foreach!(arg, (*rowexpr).args, {
                let e: *mut Node = *lfirst(arg) as *mut Node;

                if tupdesc.is_null()
                    || !CompactAttribute::attisdropped_raw(TupleDescCompactAttr(tupdesc, i))
                {
                    appendStringInfoString(buf, sep);
                    /* Whole-row Vars need special treatment here */
                    get_rule_expr_toplevel(e, context, true);
                    sep = c", ".as_ptr();
                }
                i += 1;
            });
            if !tupdesc.is_null() {
                while i < (*tupdesc).natts {
                    if !CompactAttribute::attisdropped_raw(TupleDescCompactAttr(tupdesc, i)) {
                        appendStringInfoString(buf, sep);
                        appendStringInfoString(buf, c"NULL".as_ptr());
                        sep = c", ".as_ptr();
                    }
                    i += 1;
                }

                ReleaseTupleDesc(tupdesc);
            }
            appendStringInfoChar(buf, b')' as c_char);
            if (*rowexpr).row_format == COERCE_EXPLICIT_CAST {
                appendStringInfo!(
                    buf,
                    "::%s",
                    format_type_with_typemod((*rowexpr).row_typeid, -1)
                );
            }
        }

        T_RowCompareExpr => {
            let rcexpr: *mut RowCompareExpr = node as *mut RowCompareExpr;

            /*
             * SQL99 allows "ROW" to be omitted when there is more than
             * one column, but for simplicity we always print it.  Within
             * a ROW expression, whole-row Vars need special treatment, so
             * use get_rule_list_toplevel.
             */
            appendStringInfoString(buf, c"(ROW(".as_ptr());
            get_rule_list_toplevel((*rcexpr).largs, context, true);

            /*
             * We assume that the name of the first-column operator will
             * do for all the rest too.  This is definitely open to
             * failure, eg if some but not all operators were renamed
             * since the construct was parsed, but there seems no way to
             * be perfect.
             */
            appendStringInfo!(
                buf,
                ") %s ROW(",
                generate_operator_name(
                    linitial_oid((*rcexpr).opnos),
                    exprType(*linitial((*rcexpr).largs) as *mut Node),
                    exprType(*linitial((*rcexpr).rargs) as *mut Node)
                )
            );
            get_rule_list_toplevel((*rcexpr).rargs, context, true);
            appendStringInfoString(buf, c"))".as_ptr());
        }

        T_CoalesceExpr => {
            let coalesceexpr: *mut CoalesceExpr = node as *mut CoalesceExpr;

            appendStringInfoString(buf, c"COALESCE(".as_ptr());
            get_rule_expr((*coalesceexpr).args as *mut Node, context, true);
            appendStringInfoChar(buf, b')' as c_char);
        }

        T_MinMaxExpr => {
            let minmaxexpr: *mut MinMaxExpr = node as *mut MinMaxExpr;

            match (*minmaxexpr).op {
                IS_GREATEST => {
                    appendStringInfoString(buf, c"GREATEST(".as_ptr());
                }
                IS_LEAST => {
                    appendStringInfoString(buf, c"LEAST(".as_ptr());
                }
                _ => { /* (the C's switch has no default) */ }
            }
            get_rule_expr((*minmaxexpr).args as *mut Node, context, true);
            appendStringInfoChar(buf, b')' as c_char);
        }

        T_SQLValueFunction => {
            let svf: *mut SQLValueFunction = node as *mut SQLValueFunction;

            /*
             * Note: this code knows that typmod for time, timestamp, and
             * timestamptz just prints as integer.
             */
            match (*svf).op {
                SVFOP_CURRENT_DATE => {
                    appendStringInfoString(buf, c"CURRENT_DATE".as_ptr());
                }
                SVFOP_CURRENT_TIME => {
                    appendStringInfoString(buf, c"CURRENT_TIME".as_ptr());
                }
                SVFOP_CURRENT_TIME_N => {
                    appendStringInfo!(buf, "CURRENT_TIME(%d)", (*svf).typmod);
                }
                SVFOP_CURRENT_TIMESTAMP => {
                    appendStringInfoString(buf, c"CURRENT_TIMESTAMP".as_ptr());
                }
                SVFOP_CURRENT_TIMESTAMP_N => {
                    appendStringInfo!(buf, "CURRENT_TIMESTAMP(%d)", (*svf).typmod);
                }
                SVFOP_LOCALTIME => {
                    appendStringInfoString(buf, c"LOCALTIME".as_ptr());
                }
                SVFOP_LOCALTIME_N => {
                    appendStringInfo!(buf, "LOCALTIME(%d)", (*svf).typmod);
                }
                SVFOP_LOCALTIMESTAMP => {
                    appendStringInfoString(buf, c"LOCALTIMESTAMP".as_ptr());
                }
                SVFOP_LOCALTIMESTAMP_N => {
                    appendStringInfo!(buf, "LOCALTIMESTAMP(%d)", (*svf).typmod);
                }
                SVFOP_CURRENT_ROLE => {
                    appendStringInfoString(buf, c"CURRENT_ROLE".as_ptr());
                }
                SVFOP_CURRENT_USER => {
                    appendStringInfoString(buf, c"CURRENT_USER".as_ptr());
                }
                SVFOP_USER => {
                    appendStringInfoString(buf, c"USER".as_ptr());
                }
                SVFOP_SESSION_USER => {
                    appendStringInfoString(buf, c"SESSION_USER".as_ptr());
                }
                SVFOP_CURRENT_CATALOG => {
                    appendStringInfoString(buf, c"CURRENT_CATALOG".as_ptr());
                }
                SVFOP_CURRENT_SCHEMA => {
                    appendStringInfoString(buf, c"CURRENT_SCHEMA".as_ptr());
                }
                _ => { /* (the C's switch has no default) */ }
            }
        }

        T_XmlExpr => {
            let xexpr: *mut XmlExpr = node as *mut XmlExpr;
            let mut needcomma: bool = false;
            let mut arg: *mut ListCell;
            let mut narg: *mut ListCell;
            let mut con: *mut Const;

            match (*xexpr).op {
                IS_XMLCONCAT => {
                    appendStringInfoString(buf, c"XMLCONCAT(".as_ptr());
                }
                IS_XMLELEMENT => {
                    appendStringInfoString(buf, c"XMLELEMENT(".as_ptr());
                }
                IS_XMLFOREST => {
                    appendStringInfoString(buf, c"XMLFOREST(".as_ptr());
                }
                IS_XMLPARSE => {
                    appendStringInfoString(buf, c"XMLPARSE(".as_ptr());
                }
                IS_XMLPI => {
                    appendStringInfoString(buf, c"XMLPI(".as_ptr());
                }
                IS_XMLROOT => {
                    appendStringInfoString(buf, c"XMLROOT(".as_ptr());
                }
                IS_XMLSERIALIZE => {
                    appendStringInfoString(buf, c"XMLSERIALIZE(".as_ptr());
                }
                IS_DOCUMENT => {
                    /* postfix test, like IS NULL: not self-delimiting */
                    if PRETTY_PAREN(context) == 0 {
                        appendStringInfoChar(buf, b'(' as c_char);
                    }
                }
                _ => { /* (the C's switch has no default) */ }
            }
            if (*xexpr).op == IS_XMLPARSE || (*xexpr).op == IS_XMLSERIALIZE {
                if (*xexpr).xmloption == XMLOPTION_DOCUMENT {
                    appendStringInfoString(buf, c"DOCUMENT ".as_ptr());
                } else {
                    appendStringInfoString(buf, c"CONTENT ".as_ptr());
                }
            }
            if !(*xexpr).name.is_null() {
                appendStringInfo!(
                    buf,
                    "NAME %s",
                    quote_identifier(map_xml_name_to_sql_identifier((*xexpr).name))
                );
                needcomma = true;
            }
            if !(*xexpr).named_args.is_null() {
                if (*xexpr).op != IS_XMLFOREST {
                    if needcomma {
                        appendStringInfoString(buf, c", ".as_ptr());
                    }
                    appendStringInfoString(buf, c"XMLATTRIBUTES(".as_ptr());
                    needcomma = false;
                }
                forboth!(arg, (*xexpr).named_args, narg, (*xexpr).arg_names, {
                    let e: *mut Node = *lfirst(arg) as *mut Node;
                    let argname: *mut c_char = strVal(*lfirst(narg));

                    if needcomma {
                        appendStringInfoString(buf, c", ".as_ptr());
                    }
                    get_rule_expr(e, context, true);
                    appendStringInfo!(
                        buf,
                        " AS %s",
                        quote_identifier(map_xml_name_to_sql_identifier(argname))
                    );
                    needcomma = true;
                });
                if (*xexpr).op != IS_XMLFOREST {
                    appendStringInfoChar(buf, b')' as c_char);
                }
            }
            if !(*xexpr).args.is_null() {
                if needcomma {
                    appendStringInfoString(buf, c", ".as_ptr());
                }
                match (*xexpr).op {
                    IS_XMLCONCAT | IS_XMLELEMENT | IS_XMLFOREST | IS_XMLPI | IS_XMLSERIALIZE => {
                        /* no extra decoration needed */
                        get_rule_expr((*xexpr).args as *mut Node, context, true);
                    }
                    IS_XMLPARSE => {
                        Assert!(list_length((*xexpr).args) == 2);

                        get_rule_expr(*linitial((*xexpr).args) as *mut Node, context, true);

                        con = lsecond_node::<Const>(T_Const, (*xexpr).args);
                        Assert!(!(*con).constisnull);
                        if DatumGetBool((*con).constvalue) {
                            appendStringInfoString(buf, c" PRESERVE WHITESPACE".as_ptr());
                        } else {
                            appendStringInfoString(buf, c" STRIP WHITESPACE".as_ptr());
                        }
                    }
                    IS_XMLROOT => {
                        Assert!(list_length((*xexpr).args) == 3);

                        get_rule_expr(*linitial((*xexpr).args) as *mut Node, context, true);

                        appendStringInfoString(buf, c", VERSION ".as_ptr());
                        con = *lsecond((*xexpr).args) as *mut Const;
                        if IsA(con, T_Const) && (*con).constisnull {
                            appendStringInfoString(buf, c"NO VALUE".as_ptr());
                        } else {
                            get_rule_expr(con as *mut Node, context, false);
                        }

                        con = lthird_node::<Const>(T_Const, (*xexpr).args);
                        if (*con).constisnull {
                            /* suppress STANDALONE NO VALUE */
                        } else {
                            match DatumGetInt32((*con).constvalue) {
                                v if v == XML_STANDALONE_YES as c_int => {
                                    appendStringInfoString(buf, c", STANDALONE YES".as_ptr());
                                }
                                v if v == XML_STANDALONE_NO as c_int => {
                                    appendStringInfoString(buf, c", STANDALONE NO".as_ptr());
                                }
                                v if v == XML_STANDALONE_NO_VALUE as c_int => {
                                    appendStringInfoString(buf, c", STANDALONE NO VALUE".as_ptr());
                                }
                                _ => {}
                            }
                        }
                    }
                    IS_DOCUMENT => {
                        Assert!(list_length((*xexpr).args) == 1);
                        get_rule_expr_paren(
                            *linitial((*xexpr).args) as *mut Node,
                            context,
                            false,
                            node,
                        );
                    }
                    _ => { /* (the C's switch has no default) */ }
                }
            }
            if (*xexpr).op == IS_XMLSERIALIZE {
                appendStringInfo!(
                    buf,
                    " AS %s",
                    format_type_with_typemod((*xexpr).type_, (*xexpr).typmod)
                );
                if (*xexpr).indent {
                    appendStringInfoString(buf, c" INDENT".as_ptr());
                } else {
                    appendStringInfoString(buf, c" NO INDENT".as_ptr());
                }
            }

            if (*xexpr).op == IS_DOCUMENT {
                appendStringInfoString(buf, c" IS DOCUMENT".as_ptr());
                if PRETTY_PAREN(context) == 0 {
                    appendStringInfoChar(buf, b')' as c_char);
                }
            } else {
                appendStringInfoChar(buf, b')' as c_char);
            }
        }

        T_NullTest => {
            let ntest: *mut NullTest = node as *mut NullTest;

            if PRETTY_PAREN(context) == 0 {
                appendStringInfoChar(buf, b'(' as c_char);
            }
            get_rule_expr_paren((*ntest).arg as *mut Node, context, true, node);

            /*
             * For scalar inputs, we prefer to print as IS [NOT] NULL,
             * which is shorter and traditional.  If it's a rowtype input
             * but we're applying a scalar test, must print IS [NOT]
             * DISTINCT FROM NULL to be semantically correct.
             */
            if (*ntest).argisrow || !type_is_rowtype(exprType((*ntest).arg as *mut Node)) {
                match (*ntest).nulltesttype {
                    IS_NULL => {
                        appendStringInfoString(buf, c" IS NULL".as_ptr());
                    }
                    IS_NOT_NULL => {
                        appendStringInfoString(buf, c" IS NOT NULL".as_ptr());
                    }
                    _ => {
                        elog!(
                            ERROR,
                            "unrecognized nulltesttype: %d",
                            (*ntest).nulltesttype as c_int
                        );
                    }
                }
            } else {
                match (*ntest).nulltesttype {
                    IS_NULL => {
                        appendStringInfoString(buf, c" IS NOT DISTINCT FROM NULL".as_ptr());
                    }
                    IS_NOT_NULL => {
                        appendStringInfoString(buf, c" IS DISTINCT FROM NULL".as_ptr());
                    }
                    _ => {
                        elog!(
                            ERROR,
                            "unrecognized nulltesttype: %d",
                            (*ntest).nulltesttype as c_int
                        );
                    }
                }
            }
            if PRETTY_PAREN(context) == 0 {
                appendStringInfoChar(buf, b')' as c_char);
            }
        }

        T_BooleanTest => {
            let btest: *mut BooleanTest = node as *mut BooleanTest;

            if PRETTY_PAREN(context) == 0 {
                appendStringInfoChar(buf, b'(' as c_char);
            }
            get_rule_expr_paren((*btest).arg as *mut Node, context, false, node);
            match (*btest).booltesttype {
                IS_TRUE => {
                    appendStringInfoString(buf, c" IS TRUE".as_ptr());
                }
                IS_NOT_TRUE => {
                    appendStringInfoString(buf, c" IS NOT TRUE".as_ptr());
                }
                IS_FALSE => {
                    appendStringInfoString(buf, c" IS FALSE".as_ptr());
                }
                IS_NOT_FALSE => {
                    appendStringInfoString(buf, c" IS NOT FALSE".as_ptr());
                }
                IS_UNKNOWN => {
                    appendStringInfoString(buf, c" IS UNKNOWN".as_ptr());
                }
                IS_NOT_UNKNOWN => {
                    appendStringInfoString(buf, c" IS NOT UNKNOWN".as_ptr());
                }
                _ => {
                    elog!(
                        ERROR,
                        "unrecognized booltesttype: %d",
                        (*btest).booltesttype as c_int
                    );
                }
            }
            if PRETTY_PAREN(context) == 0 {
                appendStringInfoChar(buf, b')' as c_char);
            }
        }

        T_CoerceToDomain => {
            let ctest: *mut CoerceToDomain = node as *mut CoerceToDomain;
            let arg: *mut Node = (*ctest).arg as *mut Node;

            if (*ctest).coercionformat == COERCE_IMPLICIT_CAST && !showimplicit {
                /* don't show the implicit cast */
                get_rule_expr(arg, context, false);
            } else {
                get_coercion_expr(
                    arg,
                    context,
                    (*ctest).resulttype,
                    (*ctest).resulttypmod,
                    node,
                );
            }
        }

        T_CoerceToDomainValue => {
            appendStringInfoString(buf, c"VALUE".as_ptr());
        }

        T_SetToDefault => {
            appendStringInfoString(buf, c"DEFAULT".as_ptr());
        }

        T_CurrentOfExpr => {
            let cexpr: *mut CurrentOfExpr = node as *mut CurrentOfExpr;

            if !(*cexpr).cursor_name.is_null() {
                appendStringInfo!(buf, "CURRENT OF %s", quote_identifier((*cexpr).cursor_name));
            } else {
                appendStringInfo!(buf, "CURRENT OF $%d", (*cexpr).cursor_param);
            }
        }

        T_NextValueExpr => {
            let nvexpr: *mut NextValueExpr = node as *mut NextValueExpr;

            /*
             * This isn't exactly nextval(), but that seems close enough
             * for EXPLAIN's purposes.
             */
            appendStringInfoString(buf, c"nextval(".as_ptr());
            simple_quote_literal(buf, generate_relation_name((*nvexpr).seqid, NIL));
            appendStringInfoChar(buf, b')' as c_char);
        }

        T_InferenceElem => {
            let iexpr: *mut InferenceElem = node as *mut InferenceElem;
            let save_varprefix: bool;
            let mut need_parens: bool;

            /*
             * InferenceElem can only refer to target relation, so a
             * prefix is not useful, and indeed would cause parse errors.
             */
            save_varprefix = (*context).varprefix;
            (*context).varprefix = false;

            /*
             * Parenthesize the element unless it's a simple Var or a bare
             * function call.  Follows pg_get_indexdef_worker().
             */
            need_parens = !IsA((*iexpr).expr, T_Var);
            if IsA((*iexpr).expr, T_FuncExpr)
                && (*((*iexpr).expr as *mut FuncExpr)).funcformat == COERCE_EXPLICIT_CALL
            {
                need_parens = false;
            }

            if need_parens {
                appendStringInfoChar(buf, b'(' as c_char);
            }
            get_rule_expr((*iexpr).expr, context, false);
            if need_parens {
                appendStringInfoChar(buf, b')' as c_char);
            }

            (*context).varprefix = save_varprefix;

            if (*iexpr).infercollid != 0 {
                appendStringInfo!(
                    buf,
                    " COLLATE %s",
                    generate_collation_name((*iexpr).infercollid)
                );
            }

            /* Add the operator class name, if not default */
            if (*iexpr).inferopclass != 0 {
                let inferopclass: Oid = (*iexpr).inferopclass;
                let inferopcinputtype: Oid = get_opclass_input_type((*iexpr).inferopclass);

                get_opclass_name(inferopclass, inferopcinputtype, buf);
            }
        }

        T_ReturningExpr => {
            let retExpr: *mut ReturningExpr = node as *mut ReturningExpr;

            /*
             * We cannot see a ReturningExpr in rule deparsing, only while
             * EXPLAINing a query plan (ReturningExpr nodes are only ever
             * adding during query rewriting). Just display the expression
             * returned (an expanded view column).
             */
            get_rule_expr((*retExpr).retexpr as *mut Node, context, showimplicit);
        }

        T_PartitionBoundSpec => 'case: {
            let spec: *mut PartitionBoundSpec = node as *mut PartitionBoundSpec;
            let mut cell: *mut ListCell;
            let mut sep: *const c_char;

            if (*spec).is_default {
                appendStringInfoString(buf, c"DEFAULT".as_ptr());
                break 'case;
            }

            match (*spec).strategy as c_int {
                s if s == PARTITION_STRATEGY_HASH as c_int => {
                    Assert!((*spec).modulus > 0 && (*spec).remainder >= 0);
                    Assert!((*spec).modulus > (*spec).remainder);

                    appendStringInfoString(buf, c"FOR VALUES".as_ptr());
                    appendStringInfo!(
                        buf,
                        " WITH (modulus %d, remainder %d)",
                        (*spec).modulus,
                        (*spec).remainder
                    );
                }

                s if s == PARTITION_STRATEGY_LIST as c_int => {
                    Assert!((*spec).listdatums != NIL);

                    appendStringInfoString(buf, c"FOR VALUES IN (".as_ptr());
                    sep = c"".as_ptr();
                    foreach!(cell, (*spec).listdatums, {
                        let val: *mut Const = lfirst_node::<Const>(T_Const, cell);

                        appendStringInfoString(buf, sep);
                        get_const_expr(val, context, -1);
                        sep = c", ".as_ptr();
                    });

                    appendStringInfoChar(buf, b')' as c_char);
                }

                s if s == PARTITION_STRATEGY_RANGE as c_int => {
                    Assert!(
                        (*spec).lowerdatums != NIL
                            && (*spec).upperdatums != NIL
                            && list_length((*spec).lowerdatums) == list_length((*spec).upperdatums)
                    );

                    appendStringInfo!(
                        buf,
                        "FOR VALUES FROM %s TO %s",
                        get_range_partbound_string((*spec).lowerdatums),
                        get_range_partbound_string((*spec).upperdatums)
                    );
                }

                _ => {
                    elog!(
                        ERROR,
                        "unrecognized partition strategy: %d",
                        (*spec).strategy as c_int
                    );
                }
            }
        }

        T_JsonValueExpr => {
            let jve: *mut JsonValueExpr = node as *mut JsonValueExpr;

            get_rule_expr((*jve).raw_expr as *mut Node, context, false);
            get_json_format((*jve).format, (*context).buf);
        }

        T_JsonConstructorExpr => {
            get_json_constructor(node as *mut JsonConstructorExpr, context, false);
        }

        T_JsonIsPredicate => {
            let pred: *mut JsonIsPredicate = node as *mut JsonIsPredicate;

            if PRETTY_PAREN(context) == 0 {
                appendStringInfoChar((*context).buf, b'(' as c_char);
            }

            get_rule_expr_paren((*pred).expr, context, true, node);

            appendStringInfoString((*context).buf, c" IS JSON".as_ptr());

            /* TODO: handle FORMAT clause */

            match (*pred).item_type {
                JS_TYPE_SCALAR => {
                    appendStringInfoString((*context).buf, c" SCALAR".as_ptr());
                }
                JS_TYPE_ARRAY => {
                    appendStringInfoString((*context).buf, c" ARRAY".as_ptr());
                }
                JS_TYPE_OBJECT => {
                    appendStringInfoString((*context).buf, c" OBJECT".as_ptr());
                }
                _ => {}
            }

            if (*pred).unique_keys {
                appendStringInfoString((*context).buf, c" WITH UNIQUE KEYS".as_ptr());
            }

            if PRETTY_PAREN(context) == 0 {
                appendStringInfoChar((*context).buf, b')' as c_char);
            }
        }

        T_JsonExpr => {
            let jexpr: *mut JsonExpr = node as *mut JsonExpr;

            match (*jexpr).op {
                JSON_EXISTS_OP => {
                    appendStringInfoString(buf, c"JSON_EXISTS(".as_ptr());
                }
                JSON_QUERY_OP => {
                    appendStringInfoString(buf, c"JSON_QUERY(".as_ptr());
                }
                JSON_VALUE_OP => {
                    appendStringInfoString(buf, c"JSON_VALUE(".as_ptr());
                }
                _ => {
                    elog!(ERROR, "unrecognized JsonExpr op: %d", (*jexpr).op as c_int);
                }
            }

            get_rule_expr((*jexpr).formatted_expr, context, showimplicit);

            appendStringInfoString(buf, c", ".as_ptr());

            get_json_path_spec((*jexpr).path_spec, context, showimplicit);

            if !(*jexpr).passing_values.is_null() {
                let mut lc1: *mut ListCell;
                let mut lc2: *mut ListCell;
                let mut needcomma: bool = false;

                appendStringInfoString(buf, c" PASSING ".as_ptr());

                forboth!(lc1, (*jexpr).passing_names, lc2, (*jexpr).passing_values, {
                    if needcomma {
                        appendStringInfoString(buf, c", ".as_ptr());
                    }
                    needcomma = true;

                    get_rule_expr(*lfirst(lc2) as *mut Node, context, showimplicit);
                    appendStringInfo!(
                        buf,
                        " AS %s",
                        quote_identifier((*lfirst_node::<String>(T_String, lc1)).sval)
                    );
                });
            }

            if (*jexpr).op != JSON_EXISTS_OP || (*(*jexpr).returning).typid != BOOLOID as Oid {
                get_json_returning(
                    (*jexpr).returning,
                    (*context).buf,
                    (*jexpr).op == JSON_QUERY_OP,
                );
            }

            get_json_expr_options(
                jexpr,
                context,
                if (*jexpr).op != JSON_EXISTS_OP {
                    JSON_BEHAVIOR_NULL
                } else {
                    JSON_BEHAVIOR_FALSE
                },
            );

            appendStringInfoChar(buf, b')' as c_char);
        }

        T_List => {
            let mut sep: *const c_char;
            let mut l: *mut ListCell;

            sep = c"".as_ptr();
            foreach!(l, node as *mut List, {
                appendStringInfoString(buf, sep);
                get_rule_expr(*lfirst(l) as *mut Node, context, showimplicit);
                sep = c", ".as_ptr();
            });
        }

        T_TableFunc => {
            get_tablefunc(node as *mut TableFunc, context, showimplicit);
        }

        _ => {
            elog!(ERROR, "unrecognized node type: %d", nodeTag(node) as c_int);
        }
    }
}

/*
 * get_rule_expr_toplevel		- Parse back a toplevel expression
 *
 * Same as get_rule_expr(), except that if the expr is just a Var, we pass
 * istoplevel = true not false to get_variable().  This causes whole-row Vars
 * to get printed with decoration that will prevent expansion of "*".
 * We need to use this in contexts such as ROW() and VALUES(), where the
 * parser would expand "foo.*" appearing at top level.  (In principle we'd
 * use this in get_target_list() too, but that has additional worries about
 * whether to print AS, so it needs to invoke get_variable() directly anyway.)
 */
unsafe fn get_rule_expr_toplevel(
    node: *mut Node,
    context: *mut deparse_context,
    showimplicit: bool,
) {
    if !node.is_null() && IsA(node, T_Var) {
        let _ = get_variable(node as *mut Var, 0, true, context);
    } else {
        get_rule_expr(node, context, showimplicit);
    }
}

/*
 * get_rule_list_toplevel		- Parse back a list of toplevel expressions
 *
 * Apply get_rule_expr_toplevel() to each element of a List.
 *
 * This adds commas between the expressions, but caller is responsible
 * for printing surrounding decoration.
 */
unsafe fn get_rule_list_toplevel(
    lst: *mut List,
    context: *mut deparse_context,
    showimplicit: bool,
) {
    let mut sep: *const c_char;
    let mut lc: *mut ListCell;

    sep = c"".as_ptr();
    foreach!(lc, lst, {
        let e: *mut Node = *lfirst(lc) as *mut Node;

        appendStringInfoString((*context).buf, sep);
        get_rule_expr_toplevel(e, context, showimplicit);
        sep = c", ".as_ptr();
    });
}

/*
 * get_rule_expr_funccall		- Parse back a function-call expression
 *
 * Same as get_rule_expr(), except that we guarantee that the output will
 * look like a function call, or like one of the things the grammar treats as
 * equivalent to a function call (see the func_expr_windowless production).
 * This is needed in places where the grammar uses func_expr_windowless and
 * you can't substitute a parenthesized a_expr.  If what we have isn't going
 * to look like a function call, wrap it in a dummy CAST() expression, which
 * will satisfy the grammar --- and, indeed, is likely what the user wrote to
 * produce such a thing.
 */
unsafe fn get_rule_expr_funccall(
    node: *mut Node,
    context: *mut deparse_context,
    showimplicit: bool,
) {
    if looks_like_function(node) {
        get_rule_expr(node, context, showimplicit);
    } else {
        let buf: StringInfo = (*context).buf;

        appendStringInfoString(buf, c"CAST(".as_ptr());
        /* no point in showing any top-level implicit cast */
        get_rule_expr(node, context, false);
        appendStringInfo!(
            buf,
            " AS %s)",
            format_type_with_typemod(exprType(node), exprTypmod(node))
        );
    }
}

/*
 * Helper function to identify node types that satisfy func_expr_windowless.
 * If in doubt, "false" is always a safe answer.
 */
unsafe fn looks_like_function(node: *mut Node) -> bool {
    if node.is_null() {
        return false; /* probably shouldn't happen */
    }
    match nodeTag(node) {
        T_FuncExpr => {
            /* OK if it will print as a normal function call */
            if (*(node as *mut FuncExpr)).funcformat == COERCE_EXPLICIT_CALL {
                return true;
            }
            /* SQL_SYNTAX needs case-by-case analysis; all else is unsafe */
            if (*(node as *mut FuncExpr)).funcformat != COERCE_SQL_SYNTAX {
                return false;
            }

            /*
             * Most SQL-syntax functions are accepted by func_expr_windowless,
             * but get_func_sql_syntax() prints AT TIME ZONE, AT LOCAL,
             * OVERLAPS and IS xxx NORMALIZED in forms that aren't accepted.
             * All of the associated functions must be listed here.
             */
            /*
             * (The F_ case labels are int constants, all positive; comparing
             * the Oid in int matches exactly what the C's unsigned switch
             * matches.)
             */
            match (*(node as *mut FuncExpr)).funcid as c_int {
                /* AT TIME ZONE: */
                F_TIMEZONE_INTERVAL_TIMESTAMP
                | F_TIMEZONE_INTERVAL_TIMESTAMPTZ
                | F_TIMEZONE_INTERVAL_TIMETZ
                | F_TIMEZONE_TEXT_TIMESTAMP
                | F_TIMEZONE_TEXT_TIMESTAMPTZ
                | F_TIMEZONE_TEXT_TIMETZ
                /* AT LOCAL: */
                | F_TIMEZONE_TIMESTAMP
                | F_TIMEZONE_TIMESTAMPTZ
                | F_TIMEZONE_TIMETZ
                /* OVERLAPS: */
                | F_OVERLAPS_TIMESTAMPTZ_INTERVAL_TIMESTAMPTZ_INTERVAL
                | F_OVERLAPS_TIMESTAMPTZ_INTERVAL_TIMESTAMPTZ_TIMESTAMPTZ
                | F_OVERLAPS_TIMESTAMPTZ_TIMESTAMPTZ_TIMESTAMPTZ_INTERVAL
                | F_OVERLAPS_TIMESTAMPTZ_TIMESTAMPTZ_TIMESTAMPTZ_TIMESTAMPTZ
                | F_OVERLAPS_TIMESTAMP_INTERVAL_TIMESTAMP_INTERVAL
                | F_OVERLAPS_TIMESTAMP_INTERVAL_TIMESTAMP_TIMESTAMP
                | F_OVERLAPS_TIMESTAMP_TIMESTAMP_TIMESTAMP_INTERVAL
                | F_OVERLAPS_TIMESTAMP_TIMESTAMP_TIMESTAMP_TIMESTAMP
                | F_OVERLAPS_TIMETZ_TIMETZ_TIMETZ_TIMETZ
                | F_OVERLAPS_TIME_INTERVAL_TIME_INTERVAL
                | F_OVERLAPS_TIME_INTERVAL_TIME_TIME
                | F_OVERLAPS_TIME_TIME_TIME_INTERVAL
                | F_OVERLAPS_TIME_TIME_TIME_TIME
                /* IS xxx NORMALIZED: */
                | F_IS_NORMALIZED => {
                    return false;
                }
                _ => {}
            }
            return true;
        }
        T_NullIfExpr | T_CoalesceExpr | T_MinMaxExpr | T_SQLValueFunction | T_JsonExpr => {
            /* these are all accepted by func_expr_common_subexpr */
            return true;
        }
        T_XmlExpr => {
            /* all but IS DOCUMENT, which is a postfix test */
            return (*(node as *mut XmlExpr)).op != IS_DOCUMENT;
        }
        _ => {}
    }
    return false;
}

/*
 * get_oper_expr			- Parse back an OpExpr node
 */
unsafe fn get_oper_expr(expr: *mut OpExpr, context: *mut deparse_context) {
    let buf: StringInfo = (*context).buf;
    let opno: Oid = (*expr).opno;
    let args: *mut List = (*expr).args;

    if PRETTY_PAREN(context) == 0 {
        appendStringInfoChar(buf, b'(' as c_char);
    }
    if list_length(args) == 2 {
        /* binary operator */
        let arg1: *mut Node = *linitial(args) as *mut Node;
        let arg2: *mut Node = *lsecond(args) as *mut Node;

        get_rule_expr_paren(arg1, context, true, expr as *mut Node);
        appendStringInfo!(
            buf,
            " %s ",
            generate_operator_name(opno, exprType(arg1), exprType(arg2))
        );
        get_rule_expr_paren(arg2, context, true, expr as *mut Node);
    } else {
        /* prefix operator */
        let arg: *mut Node = *linitial(args) as *mut Node;

        appendStringInfo!(
            buf,
            "%s ",
            generate_operator_name(opno, InvalidOid, exprType(arg))
        );
        get_rule_expr_paren(arg, context, true, expr as *mut Node);
    }
    if PRETTY_PAREN(context) == 0 {
        appendStringInfoChar(buf, b')' as c_char);
    }
}

/*
 * get_func_expr			- Parse back a FuncExpr node
 */
unsafe fn get_func_expr(expr: *mut FuncExpr, context: *mut deparse_context, showimplicit: bool) {
    pg_func!(get_func_expr);
    let buf: StringInfo = (*context).buf;
    let funcoid: Oid = (*expr).funcid;
    let mut argtypes: [Oid; FUNC_MAX_ARGS as usize] = [0; FUNC_MAX_ARGS as usize];
    let mut nargs: c_int;
    let mut argnames: *mut List;
    let mut use_variadic: bool = false;
    let mut l: *mut ListCell;

    /*
     * If the function call came from an implicit coercion, then just show the
     * first argument --- unless caller wants to see implicit coercions.
     */
    if (*expr).funcformat == COERCE_IMPLICIT_CAST && !showimplicit {
        get_rule_expr_paren(
            *linitial((*expr).args) as *mut Node,
            context,
            false,
            expr as *mut Node,
        );
        return;
    }

    /*
     * If the function call came from a cast, then show the first argument
     * plus an explicit cast operation.
     */
    if (*expr).funcformat == COERCE_EXPLICIT_CAST || (*expr).funcformat == COERCE_IMPLICIT_CAST {
        let arg: *mut Node = *linitial((*expr).args) as *mut Node;
        let rettype: Oid = (*expr).funcresulttype;
        let mut coercedTypmod: int32 = 0;

        /* Get the typmod if this is a length-coercion function */
        let _ = exprIsLengthCoercion(expr as *mut Node, &raw mut coercedTypmod);

        get_coercion_expr(arg, context, rettype, coercedTypmod, expr as *mut Node);

        return;
    }

    /*
     * If the function was called using one of the SQL spec's random special
     * syntaxes, try to reproduce that.  If we don't recognize the function,
     * fall through.
     */
    if (*expr).funcformat == COERCE_SQL_SYNTAX {
        if get_func_sql_syntax(expr, context) {
            return;
        }
    }

    /*
     * Normal function: display as proname(args).  First we need to extract
     * the argument datatypes.
     */
    if list_length((*expr).args) > FUNC_MAX_ARGS {
        ereport!(
            ERROR,
            errcode(ERRCODE_TOO_MANY_ARGUMENTS),
            errmsg!("too many arguments")
        );
    }
    nargs = 0;
    argnames = NIL;
    foreach!(l, (*expr).args, {
        let arg: *mut Node = *lfirst(l) as *mut Node;

        if IsA(arg, T_NamedArgExpr) {
            argnames = lappend(argnames, (*(arg as *mut NamedArgExpr)).name as *mut c_void);
        }
        /* (nargs < FUNC_MAX_ARGS: the list's length was checked above) */
        argtypes[nargs as usize] = exprType(arg);
        nargs += 1;
    });

    appendStringInfo!(
        buf,
        "%s(",
        generate_function_name(
            funcoid,
            nargs,
            argnames,
            argtypes.as_mut_ptr(),
            (*expr).funcvariadic,
            &raw mut use_variadic,
            (*context).inGroupBy
        )
    );
    nargs = 0;
    foreach!(l, (*expr).args, {
        /* (nargs++ > 0) */
        nargs += 1;
        if nargs - 1 > 0 {
            appendStringInfoString(buf, c", ".as_ptr());
        }
        if use_variadic && lnext((*expr).args, l).is_null() {
            appendStringInfoString(buf, c"VARIADIC ".as_ptr());
        }
        get_rule_expr(*lfirst(l) as *mut Node, context, true);
    });
    appendStringInfoChar(buf, b')' as c_char);
}

/*
 * get_agg_expr			- Parse back an Aggref node
 */
unsafe fn get_agg_expr(
    aggref: *mut Aggref,
    context: *mut deparse_context,
    original_aggref: *mut Aggref,
) {
    get_agg_expr_helper(
        aggref,
        context,
        original_aggref,
        core::ptr::null(),
        core::ptr::null(),
        false,
    );
}

/*
 * get_agg_expr_helper		- subroutine for get_agg_expr and
 *							get_json_agg_constructor
 */
unsafe fn get_agg_expr_helper(
    aggref: *mut Aggref,
    context: *mut deparse_context,
    original_aggref: *mut Aggref,
    mut funcname: *const c_char,
    options: *const c_char,
    is_json_objectagg: bool,
) {
    let buf: StringInfo = (*context).buf;
    let mut argtypes: [Oid; FUNC_MAX_ARGS as usize] = [0; FUNC_MAX_ARGS as usize];
    let nargs: c_int;
    let mut use_variadic: bool = false;

    /*
     * For a combining aggregate, we look up and deparse the corresponding
     * partial aggregate instead.  This is necessary because our input
     * argument list has been replaced; the new argument list always has just
     * one element, which will point to a partial Aggref that supplies us with
     * transition states to combine.
     */
    if DO_AGGSPLIT_COMBINE((*aggref).aggsplit) {
        let tle: *mut TargetEntry;

        Assert!(list_length((*aggref).args) == 1);
        tle = linitial_node::<TargetEntry>(T_TargetEntry, (*aggref).args);
        resolve_special_varno(
            (*tle).expr as *mut Node,
            context,
            get_agg_combine_expr,
            original_aggref as *mut c_void,
        );
        return;
    }

    /*
     * Mark as PARTIAL, if appropriate.  We look to the original aggref so as
     * to avoid printing this when recursing from the code just above.
     */
    if DO_AGGSPLIT_SKIPFINAL((*original_aggref).aggsplit) {
        appendStringInfoString(buf, c"PARTIAL ".as_ptr());
    }

    /* Extract the argument types as seen by the parser */
    nargs = get_aggregate_argtypes(aggref, argtypes.as_mut_ptr());

    if funcname.is_null() {
        funcname = generate_function_name(
            (*aggref).aggfnoid,
            nargs,
            NIL,
            argtypes.as_mut_ptr(),
            (*aggref).aggvariadic,
            &raw mut use_variadic,
            (*context).inGroupBy,
        );
    }

    /* Print the aggregate name, schema-qualified if needed */
    appendStringInfo!(
        buf,
        "%s(%s",
        funcname,
        if (*aggref).aggdistinct != NIL {
            c"DISTINCT ".as_ptr()
        } else {
            c"".as_ptr()
        }
    );

    if AGGKIND_IS_ORDERED_SET((*aggref).aggkind) {
        /*
         * Ordered-set aggregates do not use "*" syntax.  Also, we needn't
         * worry about inserting VARIADIC.  So we can just dump the direct
         * args as-is.
         */
        Assert!(!(*aggref).aggvariadic);
        get_rule_expr((*aggref).aggdirectargs as *mut Node, context, true);
        Assert!((*aggref).aggorder != NIL);
        appendStringInfoString(buf, c") WITHIN GROUP (ORDER BY ".as_ptr());
        get_rule_orderby((*aggref).aggorder, (*aggref).args, false, context);
    } else {
        /* aggstar can be set only in zero-argument aggregates */
        if (*aggref).aggstar {
            appendStringInfoChar(buf, b'*' as c_char);
        } else {
            let mut l: *mut ListCell;
            let mut i: c_int;

            i = 0;
            foreach!(l, (*aggref).args, {
                let tle: *mut TargetEntry = *lfirst(l) as *mut TargetEntry;
                let arg: *mut Node = (*tle).expr as *mut Node;

                Assert!(!IsA(arg, T_NamedArgExpr));
                if (*tle).resjunk {
                    continue;
                }
                /* (i++ > 0) */
                i += 1;
                if i - 1 > 0 {
                    if is_json_objectagg {
                        /*
                         * the ABSENT ON NULL and WITH UNIQUE args are printed
                         * separately, so ignore them here
                         */
                        if i > 2 {
                            break;
                        }

                        appendStringInfoString(buf, c" : ".as_ptr());
                    } else {
                        appendStringInfoString(buf, c", ".as_ptr());
                    }
                }
                if use_variadic && i == nargs {
                    appendStringInfoString(buf, c"VARIADIC ".as_ptr());
                }
                get_rule_expr(arg, context, true);
            });
        }

        if (*aggref).aggorder != NIL {
            appendStringInfoString(buf, c" ORDER BY ".as_ptr());
            get_rule_orderby((*aggref).aggorder, (*aggref).args, false, context);
        }
    }

    if !options.is_null() {
        appendStringInfoString(buf, options);
    }

    if !(*aggref).aggfilter.is_null() {
        appendStringInfoString(buf, c") FILTER (WHERE ".as_ptr());
        get_rule_expr((*aggref).aggfilter as *mut Node, context, false);
    }

    appendStringInfoChar(buf, b')' as c_char);
}

/*
 * This is a helper function for get_agg_expr().  It's used when we deparse
 * a combining Aggref; resolve_special_varno locates the corresponding partial
 * Aggref and then calls this.
 */
unsafe fn get_agg_combine_expr(
    node: *mut Node,
    context: *mut deparse_context,
    callback_arg: *mut c_void,
) {
    pg_func!(get_agg_combine_expr);
    let aggref: *mut Aggref;
    let original_aggref: *mut Aggref = callback_arg as *mut Aggref;

    if !IsA(node, T_Aggref) {
        elog!(ERROR, "combining Aggref does not point to an Aggref");
    }

    aggref = node as *mut Aggref;
    get_agg_expr(aggref, context, original_aggref);
}

/*
 * get_windowfunc_expr	- Parse back a WindowFunc node
 */
unsafe fn get_windowfunc_expr(wfunc: *mut WindowFunc, context: *mut deparse_context) {
    get_windowfunc_expr_helper(wfunc, context, core::ptr::null(), core::ptr::null(), false);
}

/*
 * get_windowfunc_expr_helper	- subroutine for get_windowfunc_expr and
 *								get_json_agg_constructor
 */
unsafe fn get_windowfunc_expr_helper(
    wfunc: *mut WindowFunc,
    context: *mut deparse_context,
    mut funcname: *const c_char,
    options: *const c_char,
    is_json_objectagg: bool,
) {
    pg_func!(get_windowfunc_expr_helper);
    let buf: StringInfo = (*context).buf;
    let mut argtypes: [Oid; FUNC_MAX_ARGS as usize] = [0; FUNC_MAX_ARGS as usize];
    let mut nargs: c_int;
    let mut argnames: *mut List;
    let mut l: *mut ListCell;

    if list_length((*wfunc).args) > FUNC_MAX_ARGS {
        ereport!(
            ERROR,
            errcode(ERRCODE_TOO_MANY_ARGUMENTS),
            errmsg!("too many arguments")
        );
    }
    nargs = 0;
    argnames = NIL;
    foreach!(l, (*wfunc).args, {
        let arg: *mut Node = *lfirst(l) as *mut Node;

        if IsA(arg, T_NamedArgExpr) {
            argnames = lappend(argnames, (*(arg as *mut NamedArgExpr)).name as *mut c_void);
        }
        /* (nargs < FUNC_MAX_ARGS: the list's length was checked above) */
        argtypes[nargs as usize] = exprType(arg);
        nargs += 1;
    });

    if funcname.is_null() {
        funcname = generate_function_name(
            (*wfunc).winfnoid,
            nargs,
            argnames,
            argtypes.as_mut_ptr(),
            false,
            null_mut(),
            (*context).inGroupBy,
        );
    }

    appendStringInfo!(buf, "%s(", funcname);

    /* winstar can be set only in zero-argument aggregates */
    if (*wfunc).winstar {
        appendStringInfoChar(buf, b'*' as c_char);
    } else {
        if is_json_objectagg {
            get_rule_expr(*linitial((*wfunc).args) as *mut Node, context, false);
            appendStringInfoString(buf, c" : ".as_ptr());
            get_rule_expr(*lsecond((*wfunc).args) as *mut Node, context, false);
        } else {
            get_rule_expr((*wfunc).args as *mut Node, context, true);
        }
    }

    if !options.is_null() {
        appendStringInfoString(buf, options);
    }

    if !(*wfunc).aggfilter.is_null() {
        appendStringInfoString(buf, c") FILTER (WHERE ".as_ptr());
        get_rule_expr((*wfunc).aggfilter as *mut Node, context, false);
    }

    appendStringInfoString(buf, c") ".as_ptr());

    if (*wfunc).ignore_nulls == PARSER_IGNORE_NULLS {
        appendStringInfoString(buf, c"IGNORE NULLS ".as_ptr());
    }

    appendStringInfoString(buf, c"OVER ".as_ptr());

    if (*context).windowClause != NIL {
        /* Query-decompilation case: search the windowClause list */
        foreach!(l, (*context).windowClause, {
            let wc: *mut WindowClause = *lfirst(l) as *mut WindowClause;

            if (*wc).winref == (*wfunc).winref {
                if !(*wc).name.is_null() {
                    appendStringInfoString(buf, quote_identifier((*wc).name));
                } else {
                    get_rule_windowspec(wc, (*context).targetList, context);
                }
                break;
            }
        });
        if l.is_null() {
            elog!(
                ERROR,
                "could not find window clause for winref %u",
                (*wfunc).winref
            );
        }
    } else {
        /*
         * In EXPLAIN, search the namespace stack for a matching WindowAgg
         * node (probably it's always the first entry), and print winname.
         */
        foreach!(l, (*context).namespaces, {
            let dpns: *mut deparse_namespace = *lfirst(l) as *mut deparse_namespace;

            if !(*dpns).plan.is_null() && IsA((*dpns).plan, T_WindowAgg) {
                let wagg: *mut WindowAgg = (*dpns).plan as *mut WindowAgg;

                if (*wagg).winref == (*wfunc).winref {
                    appendStringInfoString(buf, quote_identifier((*wagg).winname));
                    break;
                }
            }
        });
        if l.is_null() {
            elog!(
                ERROR,
                "could not find window clause for winref %u",
                (*wfunc).winref
            );
        }
    }
}

/*
 * get_func_sql_syntax		- Parse back a SQL-syntax function call
 *
 * Returns true if we successfully deparsed, false if we did not
 * recognize the function.
 *
 * Most of these print as constructs that func_expr_windowless accepts.
 * But AT TIME ZONE, AT LOCAL, OVERLAPS and IS xxx NORMALIZED print as a
 * parenthesized a_expr instead, so a function added to them, or another
 * one printed that way, must also be listed in looks_like_function().
 */
unsafe fn get_func_sql_syntax(expr: *mut FuncExpr, context: *mut deparse_context) -> bool {
    let buf: StringInfo = (*context).buf;
    let funcoid: Oid = (*expr).funcid;

    /*
     * (The F_ case labels are int constants, all positive; comparing the Oid
     * in int matches exactly what the C's unsigned switch matches.)
     */
    match funcoid as c_int {
        F_TIMEZONE_INTERVAL_TIMESTAMP
        | F_TIMEZONE_INTERVAL_TIMESTAMPTZ
        | F_TIMEZONE_INTERVAL_TIMETZ
        | F_TIMEZONE_TEXT_TIMESTAMP
        | F_TIMEZONE_TEXT_TIMESTAMPTZ
        | F_TIMEZONE_TEXT_TIMETZ => {
            /* AT TIME ZONE ... note reversed argument order */
            appendStringInfoChar(buf, b'(' as c_char);
            get_rule_expr_paren(
                *lsecond((*expr).args) as *mut Node,
                context,
                false,
                expr as *mut Node,
            );
            appendStringInfoString(buf, c" AT TIME ZONE ".as_ptr());
            get_rule_expr_paren(
                *linitial((*expr).args) as *mut Node,
                context,
                false,
                expr as *mut Node,
            );
            appendStringInfoChar(buf, b')' as c_char);
            return true;
        }

        F_TIMEZONE_TIMESTAMP | F_TIMEZONE_TIMESTAMPTZ | F_TIMEZONE_TIMETZ => {
            /* AT LOCAL */
            appendStringInfoChar(buf, b'(' as c_char);
            get_rule_expr_paren(
                *linitial((*expr).args) as *mut Node,
                context,
                false,
                expr as *mut Node,
            );
            appendStringInfoString(buf, c" AT LOCAL)".as_ptr());
            return true;
        }

        F_OVERLAPS_TIMESTAMPTZ_INTERVAL_TIMESTAMPTZ_INTERVAL
        | F_OVERLAPS_TIMESTAMPTZ_INTERVAL_TIMESTAMPTZ_TIMESTAMPTZ
        | F_OVERLAPS_TIMESTAMPTZ_TIMESTAMPTZ_TIMESTAMPTZ_INTERVAL
        | F_OVERLAPS_TIMESTAMPTZ_TIMESTAMPTZ_TIMESTAMPTZ_TIMESTAMPTZ
        | F_OVERLAPS_TIMESTAMP_INTERVAL_TIMESTAMP_INTERVAL
        | F_OVERLAPS_TIMESTAMP_INTERVAL_TIMESTAMP_TIMESTAMP
        | F_OVERLAPS_TIMESTAMP_TIMESTAMP_TIMESTAMP_INTERVAL
        | F_OVERLAPS_TIMESTAMP_TIMESTAMP_TIMESTAMP_TIMESTAMP
        | F_OVERLAPS_TIMETZ_TIMETZ_TIMETZ_TIMETZ
        | F_OVERLAPS_TIME_INTERVAL_TIME_INTERVAL
        | F_OVERLAPS_TIME_INTERVAL_TIME_TIME
        | F_OVERLAPS_TIME_TIME_TIME_INTERVAL
        | F_OVERLAPS_TIME_TIME_TIME_TIME => {
            /* (x1, x2) OVERLAPS (y1, y2) */
            appendStringInfoString(buf, c"((".as_ptr());
            get_rule_expr(*linitial((*expr).args) as *mut Node, context, false);
            appendStringInfoString(buf, c", ".as_ptr());
            get_rule_expr(*lsecond((*expr).args) as *mut Node, context, false);
            appendStringInfoString(buf, c") OVERLAPS (".as_ptr());
            get_rule_expr(*lthird((*expr).args) as *mut Node, context, false);
            appendStringInfoString(buf, c", ".as_ptr());
            get_rule_expr(*lfourth((*expr).args) as *mut Node, context, false);
            appendStringInfoString(buf, c"))".as_ptr());
            return true;
        }

        F_EXTRACT_TEXT_DATE
        | F_EXTRACT_TEXT_TIME
        | F_EXTRACT_TEXT_TIMETZ
        | F_EXTRACT_TEXT_TIMESTAMP
        | F_EXTRACT_TEXT_TIMESTAMPTZ
        | F_EXTRACT_TEXT_INTERVAL => {
            /* EXTRACT (x FROM y) */
            appendStringInfoString(buf, c"EXTRACT(".as_ptr());
            {
                let con: *mut Const = *linitial((*expr).args) as *mut Const;

                Assert!(
                    IsA(con, T_Const) && (*con).consttype == TEXTOID as Oid && !(*con).constisnull
                );
                appendStringInfoString(
                    buf,
                    quote_identifier(TextDatumGetCString((*con).constvalue)),
                );
            }
            appendStringInfoString(buf, c" FROM ".as_ptr());
            get_rule_expr(*lsecond((*expr).args) as *mut Node, context, false);
            appendStringInfoChar(buf, b')' as c_char);
            return true;
        }

        F_IS_NORMALIZED => {
            /* IS xxx NORMALIZED */
            appendStringInfoChar(buf, b'(' as c_char);
            get_rule_expr_paren(
                *linitial((*expr).args) as *mut Node,
                context,
                false,
                expr as *mut Node,
            );
            appendStringInfoString(buf, c" IS".as_ptr());
            if list_length((*expr).args) == 2 {
                let con: *mut Const = *lsecond((*expr).args) as *mut Const;

                Assert!(
                    IsA(con, T_Const) && (*con).consttype == TEXTOID as Oid && !(*con).constisnull
                );
                /* NB: safe because no allowed words need quoted/escaped */
                appendStringInfo!(buf, " %s", TextDatumGetCString((*con).constvalue));
            }
            appendStringInfoString(buf, c" NORMALIZED)".as_ptr());
            return true;
        }

        F_PG_COLLATION_FOR => {
            /* COLLATION FOR */
            appendStringInfoString(buf, c"COLLATION FOR (".as_ptr());
            get_rule_expr(*linitial((*expr).args) as *mut Node, context, false);
            appendStringInfoChar(buf, b')' as c_char);
            return true;
        }

        F_NORMALIZE => {
            /* NORMALIZE() */
            appendStringInfoString(buf, c"NORMALIZE(".as_ptr());
            get_rule_expr(*linitial((*expr).args) as *mut Node, context, false);
            if list_length((*expr).args) == 2 {
                let con: *mut Const = *lsecond((*expr).args) as *mut Const;

                Assert!(
                    IsA(con, T_Const) && (*con).consttype == TEXTOID as Oid && !(*con).constisnull
                );
                appendStringInfo!(buf, ", %s", TextDatumGetCString((*con).constvalue));
            }
            appendStringInfoChar(buf, b')' as c_char);
            return true;
        }

        F_OVERLAY_BIT_BIT_INT4
        | F_OVERLAY_BIT_BIT_INT4_INT4
        | F_OVERLAY_BYTEA_BYTEA_INT4
        | F_OVERLAY_BYTEA_BYTEA_INT4_INT4
        | F_OVERLAY_TEXT_TEXT_INT4
        | F_OVERLAY_TEXT_TEXT_INT4_INT4 => {
            /* OVERLAY() */
            appendStringInfoString(buf, c"OVERLAY(".as_ptr());
            get_rule_expr(*linitial((*expr).args) as *mut Node, context, false);
            appendStringInfoString(buf, c" PLACING ".as_ptr());
            get_rule_expr(*lsecond((*expr).args) as *mut Node, context, false);
            appendStringInfoString(buf, c" FROM ".as_ptr());
            get_rule_expr(*lthird((*expr).args) as *mut Node, context, false);
            if list_length((*expr).args) == 4 {
                appendStringInfoString(buf, c" FOR ".as_ptr());
                get_rule_expr(*lfourth((*expr).args) as *mut Node, context, false);
            }
            appendStringInfoChar(buf, b')' as c_char);
            return true;
        }

        F_POSITION_BIT_BIT | F_POSITION_BYTEA_BYTEA | F_POSITION_TEXT_TEXT => {
            /* POSITION() ... extra parens since args are b_expr not a_expr */
            appendStringInfoString(buf, c"POSITION((".as_ptr());
            get_rule_expr(*lsecond((*expr).args) as *mut Node, context, false);
            appendStringInfoString(buf, c") IN (".as_ptr());
            get_rule_expr(*linitial((*expr).args) as *mut Node, context, false);
            appendStringInfoString(buf, c"))".as_ptr());
            return true;
        }

        F_SUBSTRING_BIT_INT4
        | F_SUBSTRING_BIT_INT4_INT4
        | F_SUBSTRING_BYTEA_INT4
        | F_SUBSTRING_BYTEA_INT4_INT4
        | F_SUBSTRING_TEXT_INT4
        | F_SUBSTRING_TEXT_INT4_INT4 => {
            /* SUBSTRING FROM/FOR (i.e., integer-position variants) */
            appendStringInfoString(buf, c"SUBSTRING(".as_ptr());
            get_rule_expr(*linitial((*expr).args) as *mut Node, context, false);
            appendStringInfoString(buf, c" FROM ".as_ptr());
            get_rule_expr(*lsecond((*expr).args) as *mut Node, context, false);
            if list_length((*expr).args) == 3 {
                appendStringInfoString(buf, c" FOR ".as_ptr());
                get_rule_expr(*lthird((*expr).args) as *mut Node, context, false);
            }
            appendStringInfoChar(buf, b')' as c_char);
            return true;
        }

        F_SUBSTRING_TEXT_TEXT_TEXT => {
            /* SUBSTRING SIMILAR/ESCAPE */
            appendStringInfoString(buf, c"SUBSTRING(".as_ptr());
            get_rule_expr(*linitial((*expr).args) as *mut Node, context, false);
            appendStringInfoString(buf, c" SIMILAR ".as_ptr());
            get_rule_expr(*lsecond((*expr).args) as *mut Node, context, false);
            appendStringInfoString(buf, c" ESCAPE ".as_ptr());
            get_rule_expr(*lthird((*expr).args) as *mut Node, context, false);
            appendStringInfoChar(buf, b')' as c_char);
            return true;
        }

        F_BTRIM_BYTEA_BYTEA | F_BTRIM_TEXT | F_BTRIM_TEXT_TEXT => {
            /* TRIM() */
            appendStringInfoString(buf, c"TRIM(BOTH".as_ptr());
            if list_length((*expr).args) == 2 {
                appendStringInfoChar(buf, b' ' as c_char);
                get_rule_expr(*lsecond((*expr).args) as *mut Node, context, false);
            }
            appendStringInfoString(buf, c" FROM ".as_ptr());
            get_rule_expr(*linitial((*expr).args) as *mut Node, context, false);
            appendStringInfoChar(buf, b')' as c_char);
            return true;
        }

        F_LTRIM_BYTEA_BYTEA | F_LTRIM_TEXT | F_LTRIM_TEXT_TEXT => {
            /* TRIM() */
            appendStringInfoString(buf, c"TRIM(LEADING".as_ptr());
            if list_length((*expr).args) == 2 {
                appendStringInfoChar(buf, b' ' as c_char);
                get_rule_expr(*lsecond((*expr).args) as *mut Node, context, false);
            }
            appendStringInfoString(buf, c" FROM ".as_ptr());
            get_rule_expr(*linitial((*expr).args) as *mut Node, context, false);
            appendStringInfoChar(buf, b')' as c_char);
            return true;
        }

        F_RTRIM_BYTEA_BYTEA | F_RTRIM_TEXT | F_RTRIM_TEXT_TEXT => {
            /* TRIM() */
            appendStringInfoString(buf, c"TRIM(TRAILING".as_ptr());
            if list_length((*expr).args) == 2 {
                appendStringInfoChar(buf, b' ' as c_char);
                get_rule_expr(*lsecond((*expr).args) as *mut Node, context, false);
            }
            appendStringInfoString(buf, c" FROM ".as_ptr());
            get_rule_expr(*linitial((*expr).args) as *mut Node, context, false);
            appendStringInfoChar(buf, b')' as c_char);
            return true;
        }

        F_SYSTEM_USER => {
            appendStringInfoString(buf, c"SYSTEM_USER".as_ptr());
            return true;
        }

        F_XMLEXISTS => {
            /* XMLEXISTS ... extra parens because args are c_expr */
            appendStringInfoString(buf, c"XMLEXISTS((".as_ptr());
            get_rule_expr(*linitial((*expr).args) as *mut Node, context, false);
            appendStringInfoString(buf, c") PASSING (".as_ptr());
            get_rule_expr(*lsecond((*expr).args) as *mut Node, context, false);
            appendStringInfoString(buf, c"))".as_ptr());
            return true;
        }

        _ => { /* (the C's switch has no default) */ }
    }
    return false;
}

/* ----------
 * get_coercion_expr
 *
 *	Make a string representation of a value coerced to a specific type
 * ----------
 */
unsafe fn get_coercion_expr(
    arg: *mut Node,
    context: *mut deparse_context,
    resulttype: Oid,
    resulttypmod: int32,
    parentNode: *mut Node,
) {
    let buf: StringInfo = (*context).buf;

    /*
     * Since parse_coerce.c doesn't immediately collapse application of
     * length-coercion functions to constants, what we'll typically see in
     * such cases is a Const with typmod -1 and a length-coercion function
     * right above it.  Avoid generating redundant output. However, beware of
     * suppressing casts when the user actually wrote something like
     * 'foo'::text::char(3).
     *
     * Note: it might seem that we are missing the possibility of needing to
     * print a COLLATE clause for such a Const.  However, a Const could only
     * have nondefault collation in a post-constant-folding tree, in which the
     * length coercion would have been folded too.  See also the special
     * handling of CollateExpr in coerce_to_target_type(): any collation
     * marking will be above the coercion node, not below it.
     */
    if !arg.is_null()
        && IsA(arg, T_Const)
        && (*(arg as *mut Const)).consttype == resulttype
        && (*(arg as *mut Const)).consttypmod == -1
    {
        /* Show the constant without normal ::typename decoration */
        get_const_expr(arg as *mut Const, context, -1);
    } else {
        if PRETTY_PAREN(context) == 0 {
            appendStringInfoChar(buf, b'(' as c_char);
        }
        get_rule_expr_paren(arg, context, false, parentNode);
        if PRETTY_PAREN(context) == 0 {
            appendStringInfoChar(buf, b')' as c_char);
        }
    }

    /*
     * Never emit resulttype(arg) functional notation. A pg_proc entry could
     * take precedence, and a resulttype in pg_temp would require schema
     * qualification that format_type_with_typemod() would usually omit. We've
     * standardized on arg::resulttype, but CAST(arg AS resulttype) notation
     * would work fine.
     */
    appendStringInfo!(
        buf,
        "::%s",
        format_type_with_typemod(resulttype, resulttypmod)
    );
}

/* ----------
 * get_const_expr
 *
 *	Make a string representation of a Const
 *
 * showtype can be -1 to never show "::typename" decoration, or +1 to always
 * show it, or 0 to show it only if the constant wouldn't be assumed to be
 * the right type by default.
 *
 * If the Const's collation isn't default for its type, show that too.
 * We mustn't do this when showtype is -1 (since that means the caller will
 * print "::typename", and we can't put a COLLATE clause in between).  It's
 * caller's responsibility that collation isn't missed in such cases.
 * ----------
 */
unsafe fn get_const_expr(constval: *mut Const, context: *mut deparse_context, showtype: c_int) {
    let buf: StringInfo = (*context).buf;
    let mut typoutput: Oid = InvalidOid;
    let mut typIsVarlena: bool = false;
    let extval: *mut c_char;
    let mut needlabel: bool = false;

    if (*constval).constisnull {
        /*
         * Always label the type of a NULL constant to prevent misdecisions
         * about type when reparsing.
         */
        appendStringInfoString(buf, c"NULL".as_ptr());
        if showtype >= 0 {
            appendStringInfo!(
                buf,
                "::%s",
                format_type_with_typemod((*constval).consttype, (*constval).consttypmod)
            );
            get_const_collation(constval, context);
        }
        return;
    }

    getTypeOutputInfo(
        (*constval).consttype,
        &raw mut typoutput,
        &raw mut typIsVarlena,
    );

    extval = OidOutputFunctionCall(typoutput, (*constval).constvalue);

    match (*constval).consttype {
        t if t == INT4OID as Oid => {
            /*
             * INT4 can be printed without any decoration, unless it is
             * negative; in that case print it as '-nnn'::integer to ensure
             * that the output will re-parse as a constant, not as a constant
             * plus operator.  In most cases we could get away with printing
             * (-nnn) instead, because of the way that gram.y handles negative
             * literals; but that doesn't work for INT_MIN, and it doesn't
             * seem that much prettier anyway.
             */
            if *extval.offset(0) != b'-' as c_char {
                appendStringInfoString(buf, extval);
            } else {
                appendStringInfo!(buf, "'%s'", extval);
                needlabel = true; /* we must attach a cast */
            }
        }

        t if t == NUMERICOID as Oid => {
            /*
             * NUMERIC can be printed without quotes if it looks like a float
             * constant (not an integer, and not Infinity or NaN) and doesn't
             * have a leading sign (for the same reason as for INT4).
             */
            if isdigit(*extval.offset(0) as c_uchar as c_int) != 0
                && strcspn(extval, c"eE.".as_ptr()) != strlen(extval)
            {
                appendStringInfoString(buf, extval);
            } else {
                appendStringInfo!(buf, "'%s'", extval);
                needlabel = true; /* we must attach a cast */
            }
        }

        t if t == BOOLOID as Oid => {
            if strcmp(extval, c"t".as_ptr()) == 0 {
                appendStringInfoString(buf, c"true".as_ptr());
            } else {
                appendStringInfoString(buf, c"false".as_ptr());
            }
        }

        _ => {
            simple_quote_literal(buf, extval);
        }
    }

    pfree(extval as *mut c_void);

    if showtype < 0 {
        return;
    }

    /*
     * For showtype == 0, append ::typename unless the constant will be
     * implicitly typed as the right type when it is read in.
     *
     * XXX this code has to be kept in sync with the behavior of the parser,
     * especially make_const.
     */
    match (*constval).consttype {
        /* (case BOOLOID: case UNKNOWNOID: falls through: one arm) */
        t if t == BOOLOID as Oid || t == UNKNOWNOID as Oid => {
            /* These types can be left unlabeled */
            needlabel = false;
        }
        t if t == INT4OID as Oid => { /* We determined above whether a label is needed */ }
        t if t == NUMERICOID as Oid => {
            /*
             * Float-looking constants will be typed as numeric, which we
             * checked above; but if there's a nondefault typmod we need to
             * show it.
             */
            needlabel |= (*constval).consttypmod >= 0;
        }
        _ => {
            needlabel = true;
        }
    }
    if needlabel || showtype > 0 {
        appendStringInfo!(
            buf,
            "::%s",
            format_type_with_typemod((*constval).consttype, (*constval).consttypmod)
        );
    }

    get_const_collation(constval, context);
}

/*
 * helper for get_const_expr: append COLLATE if needed
 */
unsafe fn get_const_collation(constval: *mut Const, context: *mut deparse_context) {
    let buf: StringInfo = (*context).buf;

    if OidIsValid((*constval).constcollid) {
        let typcollation: Oid = get_typcollation((*constval).consttype);

        if (*constval).constcollid != typcollation {
            appendStringInfo!(
                buf,
                " COLLATE %s",
                generate_collation_name((*constval).constcollid)
            );
        }
    }
}

/*
 * get_json_path_spec		- Parse back a JSON path specification
 */
unsafe fn get_json_path_spec(
    path_spec: *mut Node,
    context: *mut deparse_context,
    showimplicit: bool,
) {
    if IsA(path_spec, T_Const) {
        get_const_expr(path_spec as *mut Const, context, -1);
    } else {
        get_rule_expr(path_spec, context, showimplicit);
    }
}

/*
 * get_json_format			- Parse back a JsonFormat node
 */
unsafe fn get_json_format(format: *mut JsonFormat, buf: StringInfo) {
    if (*format).format_type == JS_FORMAT_DEFAULT {
        return;
    }

    appendStringInfoString(
        buf,
        if (*format).format_type == JS_FORMAT_JSONB {
            c" FORMAT JSONB".as_ptr()
        } else {
            c" FORMAT JSON".as_ptr()
        },
    );

    if (*format).encoding != JS_ENC_DEFAULT {
        let encoding: *const c_char;

        encoding = if (*format).encoding == JS_ENC_UTF16 {
            c"UTF16".as_ptr()
        } else if (*format).encoding == JS_ENC_UTF32 {
            c"UTF32".as_ptr()
        } else {
            c"UTF8".as_ptr()
        };

        appendStringInfo!(buf, " ENCODING %s", encoding);
    }
}

/*
 * get_json_returning		- Parse back a JsonReturning structure
 */
unsafe fn get_json_returning(
    returning: *mut JsonReturning,
    buf: StringInfo,
    json_format_by_default: bool,
) {
    if !OidIsValid((*returning).typid) {
        return;
    }

    appendStringInfo!(
        buf,
        " RETURNING %s",
        format_type_with_typemod((*returning).typid, (*returning).typmod)
    );

    if !json_format_by_default
        || (*(*returning).format).format_type
            != (if (*returning).typid == JSONBOID as Oid {
                JS_FORMAT_JSONB
            } else {
                JS_FORMAT_JSON
            })
    {
        get_json_format((*returning).format, buf);
    }
}

/*
 * get_json_constructor		- Parse back a JsonConstructorExpr node
 */
#[allow(unused_variables)] /* showimplicit: the C does not use it either */
unsafe fn get_json_constructor(
    ctor: *mut JsonConstructorExpr,
    context: *mut deparse_context,
    showimplicit: bool,
) {
    pg_func!(get_json_constructor);
    let buf: StringInfo = (*context).buf;
    let funcname: *const c_char;
    let is_json_object: bool;
    let mut curridx: c_int;
    let mut lc: *mut ListCell;

    if (*ctor).type_ == JSCTOR_JSON_OBJECTAGG {
        get_json_agg_constructor(ctor, context, c"JSON_OBJECTAGG".as_ptr(), true);
        return;
    } else if (*ctor).type_ == JSCTOR_JSON_ARRAYAGG {
        get_json_agg_constructor(ctor, context, c"JSON_ARRAYAGG".as_ptr(), false);
        return;
    } else if (*ctor).type_ == JSCTOR_JSON_ARRAY_QUERY {
        let query: *mut Query = castNode::<Query, _>(T_Query, (*ctor).orig_query);

        appendStringInfo!(buf, "JSON_ARRAY(");

        get_query_def(
            query,
            buf,
            (*context).namespaces,
            null_mut(),
            false,
            (*context).prettyFlags,
            (*context).wrapColumn,
            (*context).indentLevel,
        );

        get_json_format((*ctor).format, buf);
        get_json_constructor_options(ctor, buf);
        appendStringInfoChar(buf, b')' as c_char);

        return;
    }

    funcname = match (*ctor).type_ {
        JSCTOR_JSON_OBJECT => c"JSON_OBJECT".as_ptr(),
        JSCTOR_JSON_ARRAY => c"JSON_ARRAY".as_ptr(),
        JSCTOR_JSON_PARSE => c"JSON".as_ptr(),
        JSCTOR_JSON_SCALAR => c"JSON_SCALAR".as_ptr(),
        JSCTOR_JSON_SERIALIZE => c"JSON_SERIALIZE".as_ptr(),
        _ => {
            elog!(
                ERROR,
                "invalid JsonConstructorType %d",
                (*ctor).type_ as c_int
            );
        }
    };

    appendStringInfo!(buf, "%s(", funcname);

    is_json_object = (*ctor).type_ == JSCTOR_JSON_OBJECT;
    foreach!(lc, (*ctor).args, lc__state, {
        curridx = foreach_current_index!(lc__state);
        if curridx > 0 {
            let sep: *const c_char;

            sep = if is_json_object && (curridx % 2) != 0 {
                c" : ".as_ptr()
            } else {
                c", ".as_ptr()
            };
            appendStringInfoString(buf, sep);
        }

        get_rule_expr(*lfirst(lc) as *mut Node, context, true);
    });

    get_json_constructor_options(ctor, buf);
    appendStringInfoChar(buf, b')' as c_char);
}

/*
 * Append options, if any, to the JSON constructor being deparsed
 */
unsafe fn get_json_constructor_options(ctor: *mut JsonConstructorExpr, buf: StringInfo) {
    if (*ctor).absent_on_null {
        if (*ctor).type_ == JSCTOR_JSON_OBJECT || (*ctor).type_ == JSCTOR_JSON_OBJECTAGG {
            appendStringInfoString(buf, c" ABSENT ON NULL".as_ptr());
        }
    } else if (*ctor).type_ == JSCTOR_JSON_ARRAY || (*ctor).type_ == JSCTOR_JSON_ARRAYAGG {
        appendStringInfoString(buf, c" NULL ON NULL".as_ptr());
    }

    if (*ctor).unique {
        appendStringInfoString(buf, c" WITH UNIQUE KEYS".as_ptr());
    }

    /*
     * Append RETURNING clause if needed; JSON() and JSON_SCALAR() don't
     * support one.
     */
    if (*ctor).type_ != JSCTOR_JSON_PARSE && (*ctor).type_ != JSCTOR_JSON_SCALAR {
        get_json_returning((*ctor).returning, buf, true);
    }
}

/*
 * get_json_agg_constructor - Parse back an aggregate JsonConstructorExpr node
 */
unsafe fn get_json_agg_constructor(
    ctor: *mut JsonConstructorExpr,
    context: *mut deparse_context,
    funcname: *const c_char,
    is_json_objectagg: bool,
) {
    pg_func!(get_json_agg_constructor);
    let mut options = MaybeUninit::<StringInfoData>::uninit();

    initStringInfo(options.as_mut_ptr());
    get_json_constructor_options(ctor, options.as_mut_ptr());

    if IsA((*ctor).func, T_Aggref) {
        get_agg_expr_helper(
            (*ctor).func as *mut Aggref,
            context,
            (*ctor).func as *mut Aggref,
            funcname,
            (*options.as_ptr()).data,
            is_json_objectagg,
        );
    } else if IsA((*ctor).func, T_WindowFunc) {
        get_windowfunc_expr_helper(
            (*ctor).func as *mut WindowFunc,
            context,
            funcname,
            (*options.as_ptr()).data,
            is_json_objectagg,
        );
    } else if IsA((*ctor).func, T_Var) {
        /*
         * If the aggregate is computed by a lower plan node, setrefs.c will
         * have replaced the Aggref or WindowFunc with a Var referencing that
         * node's output.  Chase the Var back to it so we can still print the
         * original JSON aggregate syntax.  This only happens in EXPLAIN.
         */
        resolve_special_varno(
            (*ctor).func as *mut Node,
            context,
            get_json_agg_constructor_expr,
            ctor as *mut c_void,
        );
    } else {
        elog!(
            ERROR,
            "invalid JsonConstructorExpr underlying node type: %d",
            nodeTag((*ctor).func) as c_int
        );
    }
}

/*
 * Deparse a JsonConstructorExpr whose aggregate is computed by a lower plan
 * node; resolve_special_varno has located the underlying Aggref/WindowFunc.
 */
unsafe fn get_json_agg_constructor_expr(
    node: *mut Node,
    context: *mut deparse_context,
    callback_arg: *mut c_void,
) {
    pg_func!(get_json_agg_constructor_expr);
    let mut ctor: JsonConstructorExpr;

    if !IsA(node, T_Aggref) && !IsA(node, T_WindowFunc) {
        elog!(
            ERROR,
            "JSON aggregate constructor does not point to an Aggref or WindowFunc"
        );
    }

    /* Flat copy suffices; we only replace func. */
    ctor = *(callback_arg as *mut JsonConstructorExpr);
    ctor.func = node as *mut Expr;
    get_json_constructor(&raw mut ctor, context, false);
}

/*
 * simple_quote_literal - Format a string as a SQL literal, append to buf
 */
unsafe fn simple_quote_literal(buf: StringInfo, val: *const c_char) {
    let mut valptr: *const c_char;

    /*
     * We always form the string literal according to standard SQL rules.
     */
    appendStringInfoChar(buf, b'\'' as c_char);
    valptr = val;
    while *valptr != 0 {
        let ch: c_char = *valptr;

        if SQL_STR_DOUBLE(ch, false) {
            appendStringInfoChar(buf, ch);
        }
        appendStringInfoChar(buf, ch);
        valptr = valptr.add(1);
    }
    appendStringInfoChar(buf, b'\'' as c_char);
}

/* ----------
 * get_sublink_expr			- Parse back a sublink
 * ----------
 */
unsafe fn get_sublink_expr(sublink: *mut SubLink, context: *mut deparse_context) {
    pg_func!(get_sublink_expr);
    let buf: StringInfo = (*context).buf;
    let query: *mut Query = (*sublink).subselect as *mut Query;
    let mut opname: *mut c_char = null_mut();
    let mut need_paren: bool;

    if (*sublink).subLinkType == ARRAY_SUBLINK {
        appendStringInfoString(buf, c"ARRAY(".as_ptr());
    } else {
        appendStringInfoChar(buf, b'(' as c_char);
    }

    /*
     * Note that we print the name of only the first operator, when there are
     * multiple combining operators.  This is an approximation that could go
     * wrong in various scenarios (operators in different schemas, renamed
     * operators, etc) but there is not a whole lot we can do about it, since
     * the syntax allows only one operator to be shown.
     */
    if !(*sublink).testexpr.is_null() {
        if IsA((*sublink).testexpr, T_OpExpr) {
            /* single combining operator */
            let opexpr: *mut OpExpr = (*sublink).testexpr as *mut OpExpr;

            /* Use get_rule_expr_paren to add parens if needed */
            get_rule_expr_paren(
                *linitial((*opexpr).args) as *mut Node,
                context,
                true,
                sublink as *mut Node,
            );
            opname = generate_operator_name(
                (*opexpr).opno,
                exprType(*linitial((*opexpr).args) as *const Node),
                exprType(*lsecond((*opexpr).args) as *const Node),
            );
        } else if IsA((*sublink).testexpr, T_BoolExpr) {
            /* multiple combining operators, = or <> cases */
            let mut sep: *const c_char;
            let mut l: *mut ListCell;

            appendStringInfoChar(buf, b'(' as c_char);
            sep = c"".as_ptr();
            foreach!(l, (*((*sublink).testexpr as *mut BoolExpr)).args, {
                let opexpr: *mut OpExpr = lfirst_node::<OpExpr>(T_OpExpr, l);

                appendStringInfoString(buf, sep);
                get_rule_expr(*linitial((*opexpr).args) as *mut Node, context, true);
                if opname.is_null() {
                    opname = generate_operator_name(
                        (*opexpr).opno,
                        exprType(*linitial((*opexpr).args) as *const Node),
                        exprType(*lsecond((*opexpr).args) as *const Node),
                    );
                }
                sep = c", ".as_ptr();
            });
            appendStringInfoChar(buf, b')' as c_char);
        } else if IsA((*sublink).testexpr, T_RowCompareExpr) {
            /* multiple combining operators, < <= > >= cases */
            let rcexpr: *mut RowCompareExpr = (*sublink).testexpr as *mut RowCompareExpr;

            appendStringInfoChar(buf, b'(' as c_char);
            get_rule_expr((*rcexpr).largs as *mut Node, context, true);
            opname = generate_operator_name(
                linitial_oid((*rcexpr).opnos),
                exprType(*linitial((*rcexpr).largs) as *const Node),
                exprType(*linitial((*rcexpr).rargs) as *const Node),
            );
            appendStringInfoChar(buf, b')' as c_char);
        } else {
            elog!(
                ERROR,
                "unrecognized testexpr type: %d",
                nodeTag((*sublink).testexpr) as c_int
            );
        }
    }

    need_paren = true;

    match (*sublink).subLinkType {
        EXISTS_SUBLINK => {
            appendStringInfoString(buf, c"EXISTS ".as_ptr());
        }

        ANY_SUBLINK => {
            if strcmp(opname, c"=".as_ptr()) == 0 {
                /* Represent = ANY as IN */
                appendStringInfoString(buf, c" IN ".as_ptr());
            } else {
                appendStringInfo!(buf, " %s ANY ", opname);
            }
        }

        ALL_SUBLINK => {
            appendStringInfo!(buf, " %s ALL ", opname);
        }

        ROWCOMPARE_SUBLINK => {
            appendStringInfo!(buf, " %s ", opname);
        }

        EXPR_SUBLINK | MULTIEXPR_SUBLINK | ARRAY_SUBLINK => {
            need_paren = false;
        }

        /* (case CTE_SUBLINK, which shouldn't occur in a SubLink, and default) */
        _ => {
            elog!(
                ERROR,
                "unrecognized sublink type: %d",
                (*sublink).subLinkType as c_int
            );
        }
    }

    if need_paren {
        appendStringInfoChar(buf, b'(' as c_char);
    }

    get_query_def(
        query,
        buf,
        (*context).namespaces,
        null_mut(),
        false,
        (*context).prettyFlags,
        (*context).wrapColumn,
        (*context).indentLevel,
    );

    if need_paren {
        appendStringInfoString(buf, c"))".as_ptr());
    } else {
        appendStringInfoChar(buf, b')' as c_char);
    }
}

/* ----------
 * get_xmltable			- Parse back a XMLTABLE function
 * ----------
 */
unsafe fn get_xmltable(tf: *mut TableFunc, context: *mut deparse_context, showimplicit: bool) {
    let buf: StringInfo = (*context).buf;

    appendStringInfoString(buf, c"XMLTABLE(".as_ptr());

    if (*tf).ns_uris != NIL {
        let mut lc1: *mut ListCell;
        let mut lc2: *mut ListCell;
        let mut first: bool = true;

        appendStringInfoString(buf, c"XMLNAMESPACES (".as_ptr());
        forboth!(lc1, (*tf).ns_uris, lc2, (*tf).ns_names, {
            let expr: *mut Node = *lfirst(lc1) as *mut Node;
            let ns_node: *mut String = lfirst_node::<String>(T_String, lc2);

            if !first {
                appendStringInfoString(buf, c", ".as_ptr());
            } else {
                first = false;
            }

            if !ns_node.is_null() {
                get_rule_expr(expr, context, showimplicit);
                appendStringInfo!(buf, " AS %s", quote_identifier(strVal(ns_node)));
            } else {
                appendStringInfoString(buf, c"DEFAULT ".as_ptr());
                get_rule_expr(expr, context, showimplicit);
            }
        });
        appendStringInfoString(buf, c"), ".as_ptr());
    }

    appendStringInfoChar(buf, b'(' as c_char);
    get_rule_expr((*tf).rowexpr, context, showimplicit);
    appendStringInfoString(buf, c") PASSING (".as_ptr());
    get_rule_expr((*tf).docexpr, context, showimplicit);
    appendStringInfoChar(buf, b')' as c_char);

    if (*tf).colexprs != NIL {
        let mut l1: *mut ListCell;
        let mut l2: *mut ListCell;
        let mut l3: *mut ListCell;
        let mut l4: *mut ListCell;
        let mut l5: *mut ListCell;
        let mut colnum: c_int = 0;

        appendStringInfoString(buf, c" COLUMNS ".as_ptr());
        forfive!(
            l1,
            (*tf).colnames,
            l2,
            (*tf).coltypes,
            l3,
            (*tf).coltypmods,
            l4,
            (*tf).colexprs,
            l5,
            (*tf).coldefexprs,
            {
                let colname: *mut c_char = strVal(*lfirst(l1));
                let typid: Oid = lfirst_oid(l2);
                let typmod: int32 = *lfirst_int(l3);
                let colexpr: *mut Node = *lfirst(l4) as *mut Node;
                let coldefexpr: *mut Node = *lfirst(l5) as *mut Node;
                let ordinality: bool = (*tf).ordinalitycol == colnum;
                let notnull: bool = bms_is_member(colnum, (*tf).notnulls);

                if colnum > 0 {
                    appendStringInfoString(buf, c", ".as_ptr());
                }
                colnum += 1;

                appendStringInfo!(
                    buf,
                    "%s %s",
                    quote_identifier(colname),
                    if ordinality {
                        c"FOR ORDINALITY".as_ptr()
                    } else {
                        format_type_with_typemod(typid, typmod) as *const c_char
                    }
                );
                if ordinality {
                    continue;
                }

                if !coldefexpr.is_null() {
                    appendStringInfoString(buf, c" DEFAULT (".as_ptr());
                    get_rule_expr(coldefexpr, context, showimplicit);
                    appendStringInfoChar(buf, b')' as c_char);
                }
                if !colexpr.is_null() {
                    appendStringInfoString(buf, c" PATH (".as_ptr());
                    get_rule_expr(colexpr, context, showimplicit);
                    appendStringInfoChar(buf, b')' as c_char);
                }
                if notnull {
                    appendStringInfoString(buf, c" NOT NULL".as_ptr());
                }
            }
        );
    }

    appendStringInfoChar(buf, b')' as c_char);
}

/*
 * get_json_table_nested_columns - Parse back nested JSON_TABLE columns
 */
unsafe fn get_json_table_nested_columns(
    tf: *mut TableFunc,
    plan: *mut JsonTablePlan,
    context: *mut deparse_context,
    showimplicit: bool,
    needcomma: bool,
) {
    if IsA(plan, T_JsonTablePathScan) {
        let scan: *mut JsonTablePathScan =
            castNode::<JsonTablePathScan, _>(T_JsonTablePathScan, plan);

        if needcomma {
            appendStringInfoChar((*context).buf, b',' as c_char);
        }

        appendStringInfoChar((*context).buf, b' ' as c_char);
        appendContextKeyword(context, c"NESTED PATH ".as_ptr(), 0, 0, 0);
        get_const_expr((*(*scan).path).value, context, -1);
        appendStringInfo!(
            (*context).buf,
            " AS %s",
            quote_identifier((*(*scan).path).name)
        );
        get_json_table_columns(tf, scan, context, showimplicit);
    } else if IsA(plan, T_JsonTableSiblingJoin) {
        let join: *mut JsonTableSiblingJoin = plan as *mut JsonTableSiblingJoin;

        get_json_table_nested_columns(tf, (*join).lplan, context, showimplicit, needcomma);
        get_json_table_nested_columns(tf, (*join).rplan, context, showimplicit, true);
    }
}

/*
 * get_json_table_columns - Parse back JSON_TABLE columns
 */
unsafe fn get_json_table_columns(
    tf: *mut TableFunc,
    scan: *mut JsonTablePathScan,
    context: *mut deparse_context,
    showimplicit: bool,
) {
    let buf: StringInfo = (*context).buf;
    let mut lc_colname: *mut ListCell;
    let mut lc_coltype: *mut ListCell;
    let mut lc_coltypmod: *mut ListCell;
    let mut lc_colvalexpr: *mut ListCell;
    let mut colnum: c_int = 0;

    appendStringInfoChar(buf, b' ' as c_char);
    appendContextKeyword(context, c"COLUMNS (".as_ptr(), 0, 0, 0);

    if PRETTY_INDENT(context) != 0 {
        (*context).indentLevel += PRETTYINDENT_VAR;
    }

    forfour!(
        lc_colname,
        (*tf).colnames,
        lc_coltype,
        (*tf).coltypes,
        lc_coltypmod,
        (*tf).coltypmods,
        lc_colvalexpr,
        (*tf).colvalexprs,
        {
            let colname: *mut c_char = strVal(*lfirst(lc_colname));
            let colexpr: *mut JsonExpr;
            let typid: Oid;
            let typmod: int32;
            let ordinality: bool;
            let default_behavior: JsonBehaviorType;

            typid = lfirst_oid(lc_coltype);
            typmod = *lfirst_int(lc_coltypmod);
            colexpr = castNode::<JsonExpr, _>(T_JsonExpr, *lfirst(lc_colvalexpr));

            /* Skip columns that don't belong to this scan. */
            if (*scan).colMin < 0 || colnum < (*scan).colMin {
                colnum += 1;
                continue;
            }
            if colnum > (*scan).colMax {
                break;
            }

            if colnum > (*scan).colMin {
                appendStringInfoString(buf, c", ".as_ptr());
            }

            colnum += 1;

            ordinality = colexpr.is_null();

            appendContextKeyword(context, c"".as_ptr(), 0, 0, 0);

            appendStringInfo!(
                buf,
                "%s %s",
                quote_identifier(colname),
                if ordinality {
                    c"FOR ORDINALITY".as_ptr()
                } else {
                    format_type_with_typemod(typid, typmod) as *const c_char
                }
            );
            if ordinality {
                continue;
            }

            /*
             * Set default_behavior to guide get_json_expr_options() on whether to
             * emit the ON ERROR / EMPTY clauses.
             */
            if (*colexpr).op == JSON_EXISTS_OP {
                appendStringInfoString(buf, c" EXISTS".as_ptr());
                default_behavior = JSON_BEHAVIOR_FALSE;
            } else {
                if (*colexpr).op == JSON_QUERY_OP {
                    let mut typcategory: c_char = 0;
                    let mut typispreferred: bool = false;

                    get_type_category_preferred(
                        typid,
                        &raw mut typcategory,
                        &raw mut typispreferred,
                    );

                    /* (the char and the char constant are both promoted to int) */
                    if typcategory as c_int == TYPCATEGORY_STRING as c_int {
                        appendStringInfoString(
                            buf,
                            if (*(*colexpr).format).format_type == JS_FORMAT_JSONB {
                                c" FORMAT JSONB".as_ptr()
                            } else {
                                c" FORMAT JSON".as_ptr()
                            },
                        );
                    }
                }

                default_behavior = JSON_BEHAVIOR_NULL;
            }

            appendStringInfoString(buf, c" PATH ".as_ptr());

            get_json_path_spec((*colexpr).path_spec, context, showimplicit);

            get_json_expr_options(colexpr, context, default_behavior);
        }
    );

    if !(*scan).child.is_null() {
        get_json_table_nested_columns(
            tf,
            (*scan).child,
            context,
            showimplicit,
            (*scan).colMin >= 0,
        );
    }

    if PRETTY_INDENT(context) != 0 {
        (*context).indentLevel -= PRETTYINDENT_VAR;
    }

    appendContextKeyword(context, c")".as_ptr(), 0, 0, 0);
}

/* ----------
 * get_json_table			- Parse back a JSON_TABLE function
 * ----------
 */
unsafe fn get_json_table(tf: *mut TableFunc, context: *mut deparse_context, showimplicit: bool) {
    let buf: StringInfo = (*context).buf;
    let jexpr: *mut JsonExpr = castNode::<JsonExpr, _>(T_JsonExpr, (*tf).docexpr);
    let root: *mut JsonTablePathScan =
        castNode::<JsonTablePathScan, _>(T_JsonTablePathScan, (*tf).plan);

    appendStringInfoString(buf, c"JSON_TABLE(".as_ptr());

    if PRETTY_INDENT(context) != 0 {
        (*context).indentLevel += PRETTYINDENT_VAR;
    }

    appendContextKeyword(context, c"".as_ptr(), 0, 0, 0);

    get_rule_expr((*jexpr).formatted_expr, context, showimplicit);

    appendStringInfoString(buf, c", ".as_ptr());

    get_const_expr((*(*root).path).value, context, -1);

    appendStringInfo!(buf, " AS %s", quote_identifier((*(*root).path).name));

    if (*jexpr).passing_values != NIL {
        let mut lc1: *mut ListCell;
        let mut lc2: *mut ListCell;
        let mut needcomma: bool = false;

        appendStringInfoChar(buf, b' ' as c_char);
        appendContextKeyword(context, c"PASSING ".as_ptr(), 0, 0, 0);

        if PRETTY_INDENT(context) != 0 {
            (*context).indentLevel += PRETTYINDENT_VAR;
        }

        forboth!(lc1, (*jexpr).passing_names, lc2, (*jexpr).passing_values, {
            if needcomma {
                appendStringInfoString(buf, c", ".as_ptr());
            }
            needcomma = true;

            appendContextKeyword(context, c"".as_ptr(), 0, 0, 0);

            get_rule_expr(*lfirst(lc2) as *mut Node, context, false);
            appendStringInfo!(
                buf,
                " AS %s",
                quote_identifier((*lfirst_node::<String>(T_String, lc1)).sval)
            );
        });

        if PRETTY_INDENT(context) != 0 {
            (*context).indentLevel -= PRETTYINDENT_VAR;
        }
    }

    get_json_table_columns(
        tf,
        castNode::<JsonTablePathScan, _>(T_JsonTablePathScan, (*tf).plan),
        context,
        showimplicit,
    );

    if (*(*jexpr).on_error).btype != JSON_BEHAVIOR_EMPTY_ARRAY {
        get_json_behavior((*jexpr).on_error, context, c"ERROR".as_ptr());
    }

    if PRETTY_INDENT(context) != 0 {
        (*context).indentLevel -= PRETTYINDENT_VAR;
    }

    appendContextKeyword(context, c")".as_ptr(), 0, 0, 0);
}

/* ----------
 * get_tablefunc			- Parse back a table function
 * ----------
 */
unsafe fn get_tablefunc(tf: *mut TableFunc, context: *mut deparse_context, showimplicit: bool) {
    /* XMLTABLE and JSON_TABLE are the only existing implementations.  */

    if (*tf).functype == TFT_XMLTABLE {
        get_xmltable(tf, context, showimplicit);
    } else if (*tf).functype == TFT_JSON_TABLE {
        get_json_table(tf, context, showimplicit);
    }
}

/* ----------
 * get_from_clause			- Parse back a FROM clause
 *
 * "prefix" is the keyword that denotes the start of the list of FROM
 * elements. It is FROM when used to parse back SELECT and UPDATE, but
 * is USING when parsing back DELETE.
 * ----------
 */
unsafe fn get_from_clause(query: *mut Query, prefix: *const c_char, context: *mut deparse_context) {
    let buf: StringInfo = (*context).buf;
    let mut first: bool = true;
    let mut l: *mut ListCell;

    /*
     * We use the query's jointree as a guide to what to print.  However, we
     * must ignore auto-added RTEs that are marked not inFromCl. (These can
     * only appear at the top level of the jointree, so it's sufficient to
     * check here.)  This check also ensures we ignore the rule pseudo-RTEs
     * for NEW and OLD.
     */
    foreach!(l, (*(*query).jointree).fromlist, {
        let jtnode: *mut Node = *lfirst(l) as *mut Node;

        if IsA(jtnode, T_RangeTblRef) {
            let varno: c_int = (*(jtnode as *mut RangeTblRef)).rtindex;
            let rte: *mut RangeTblEntry = rt_fetch(varno, (*query).rtable);

            if !(*rte).inFromCl {
                continue;
            }
        }

        if first {
            appendContextKeyword(context, prefix, -PRETTYINDENT_STD, PRETTYINDENT_STD, 2);
            first = false;

            get_from_clause_item(jtnode, query, context);
        } else {
            let mut itembuf = MaybeUninit::<StringInfoData>::uninit();

            appendStringInfoString(buf, c", ".as_ptr());

            /*
             * Put the new FROM item's text into itembuf so we can decide
             * after we've got it whether or not it needs to go on a new line.
             */
            initStringInfo(itembuf.as_mut_ptr());
            (*context).buf = itembuf.as_mut_ptr();

            get_from_clause_item(jtnode, query, context);

            /* Restore context's output buffer */
            (*context).buf = buf;

            /* Consider line-wrapping if enabled */
            if PRETTY_INDENT(context) != 0 && (*context).wrapColumn >= 0 {
                /* Does the new item start with a new line? */
                if (*itembuf.as_ptr()).len > 0
                    && *(*itembuf.as_ptr()).data.offset(0) == b'\n' as c_char
                {
                    /* If so, we shouldn't add anything */
                    /* instead, remove any trailing spaces currently in buf */
                    removeStringInfoSpaces(buf);
                } else {
                    let mut trailing_nl: *mut c_char;

                    /* Locate the start of the current line in the buffer */
                    trailing_nl = strrchr((*buf).data, b'\n' as c_int);
                    if trailing_nl.is_null() {
                        trailing_nl = (*buf).data;
                    } else {
                        trailing_nl = trailing_nl.add(1);
                    }

                    /*
                     * Add a newline, plus some indentation, if the new item
                     * would cause an overflow.
                     */
                    /* (size_t + int, compared with int: all in size_t) */
                    if strlen(trailing_nl).wrapping_add((*itembuf.as_ptr()).len as usize)
                        > (*context).wrapColumn as usize
                    {
                        appendContextKeyword(
                            context,
                            c"".as_ptr(),
                            -PRETTYINDENT_STD,
                            PRETTYINDENT_STD,
                            PRETTYINDENT_VAR,
                        );
                    }
                }
            }

            /* Add the new item */
            appendBinaryStringInfo(
                buf,
                (*itembuf.as_ptr()).data as *const c_void,
                (*itembuf.as_ptr()).len,
            );

            /* clean up */
            pfree((*itembuf.as_ptr()).data as *mut c_void);
        }
    });
}

unsafe fn get_from_clause_item(
    jtnode: *mut Node,
    query: *mut Query,
    context: *mut deparse_context,
) {
    pg_func!(get_from_clause_item);
    let buf: StringInfo = (*context).buf;
    let dpns: *mut deparse_namespace = *linitial((*context).namespaces) as *mut deparse_namespace;

    if IsA(jtnode, T_RangeTblRef) {
        let varno: c_int = (*(jtnode as *mut RangeTblRef)).rtindex;
        let rte: *mut RangeTblEntry = rt_fetch(varno, (*query).rtable);
        let colinfo: *mut deparse_columns = deparse_columns_fetch(varno, dpns);
        let mut rtfunc1: *mut RangeTblFunction = null_mut();

        if (*rte).lateral {
            appendStringInfoString(buf, c"LATERAL ".as_ptr());
        }

        /* Print the FROM item proper */
        match (*rte).rtekind {
            RTE_RELATION => {
                /* Normal relation RTE */
                appendStringInfo!(
                    buf,
                    "%s%s",
                    only_marker(rte),
                    generate_relation_name((*rte).relid, (*context).namespaces)
                );
            }
            RTE_SUBQUERY => {
                /* Subquery RTE */
                appendStringInfoChar(buf, b'(' as c_char);
                get_query_def(
                    (*rte).subquery,
                    buf,
                    (*context).namespaces,
                    null_mut(),
                    true,
                    (*context).prettyFlags,
                    (*context).wrapColumn,
                    (*context).indentLevel,
                );
                appendStringInfoChar(buf, b')' as c_char);
            }
            RTE_FUNCTION => {
                /* Function RTE */
                rtfunc1 = *linitial((*rte).functions) as *mut RangeTblFunction;

                /*
                 * Omit ROWS FROM() syntax for just one function, unless it
                 * has both a coldeflist and WITH ORDINALITY. If it has both,
                 * we must use ROWS FROM() syntax to avoid ambiguity about
                 * whether the coldeflist includes the ordinality column.
                 */
                if list_length((*rte).functions) == 1
                    && ((*rtfunc1).funccolnames == NIL || !(*rte).funcordinality)
                {
                    get_rule_expr_funccall((*rtfunc1).funcexpr, context, true);
                    /* we'll print the coldeflist below, if it has one */
                } else {
                    let mut all_unnest: bool;
                    let mut lc: *mut ListCell;

                    /*
                     * If all the function calls in the list are to unnest,
                     * and none need a coldeflist, then collapse the list back
                     * down to UNNEST(args).  (If we had more than one
                     * built-in unnest function, this would get more
                     * difficult.)
                     *
                     * XXX This is pretty ugly, since it makes not-terribly-
                     * future-proof assumptions about what the parser would do
                     * with the output; but the alternative is to emit our
                     * nonstandard ROWS FROM() notation for what might have
                     * been a perfectly spec-compliant multi-argument
                     * UNNEST().
                     */
                    all_unnest = true;
                    foreach!(lc, (*rte).functions, {
                        let rtfunc: *mut RangeTblFunction = *lfirst(lc) as *mut RangeTblFunction;

                        if !IsA((*rtfunc).funcexpr, T_FuncExpr)
                            || (*((*rtfunc).funcexpr as *mut FuncExpr)).funcid
                                != F_UNNEST_ANYARRAY as Oid
                            || (*rtfunc).funccolnames != NIL
                        {
                            all_unnest = false;
                            break;
                        }
                    });

                    if all_unnest {
                        let mut allargs: *mut List = NIL;

                        foreach!(lc, (*rte).functions, {
                            let rtfunc: *mut RangeTblFunction =
                                *lfirst(lc) as *mut RangeTblFunction;
                            let args: *mut List = (*((*rtfunc).funcexpr as *mut FuncExpr)).args;

                            allargs = list_concat(allargs, args);
                        });

                        appendStringInfoString(buf, c"UNNEST(".as_ptr());
                        get_rule_expr(allargs as *mut Node, context, true);
                        appendStringInfoChar(buf, b')' as c_char);
                    } else {
                        let mut funcno: c_int = 0;

                        appendStringInfoString(buf, c"ROWS FROM(".as_ptr());
                        foreach!(lc, (*rte).functions, {
                            let rtfunc: *mut RangeTblFunction =
                                *lfirst(lc) as *mut RangeTblFunction;

                            if funcno > 0 {
                                appendStringInfoString(buf, c", ".as_ptr());
                            }
                            get_rule_expr_funccall((*rtfunc).funcexpr, context, true);
                            if (*rtfunc).funccolnames != NIL {
                                /* Reconstruct the column definition list */
                                appendStringInfoString(buf, c" AS ".as_ptr());
                                get_from_clause_coldeflist(rtfunc, null_mut(), context);
                            }
                            funcno += 1;
                        });
                        appendStringInfoChar(buf, b')' as c_char);
                    }
                    /* prevent printing duplicate coldeflist below */
                    rtfunc1 = null_mut();
                }
                if (*rte).funcordinality {
                    appendStringInfoString(buf, c" WITH ORDINALITY".as_ptr());
                }
            }
            RTE_TABLEFUNC => {
                get_tablefunc((*rte).tablefunc, context, true);
            }
            RTE_VALUES => {
                /* Values list RTE */
                appendStringInfoChar(buf, b'(' as c_char);
                get_values_def((*rte).values_lists, context);
                appendStringInfoChar(buf, b')' as c_char);
            }
            RTE_CTE => {
                appendStringInfoString(buf, quote_identifier((*rte).ctename));
            }
            _ => {
                elog!(ERROR, "unrecognized RTE kind: %d", (*rte).rtekind as c_int);
            }
        }

        /* Print the relation alias, if needed */
        get_rte_alias(rte, varno, false, context);

        /* Print the column definitions or aliases, if needed */
        if !rtfunc1.is_null() && (*rtfunc1).funccolnames != NIL {
            /* Reconstruct the columndef list, which is also the aliases */
            get_from_clause_coldeflist(rtfunc1, colinfo, context);
        } else {
            /* Else print column aliases as needed */
            get_column_alias_list(colinfo, context);
        }

        /* Tablesample clause must go after any alias */
        if (*rte).rtekind == RTE_RELATION && !(*rte).tablesample.is_null() {
            get_tablesample_def((*rte).tablesample, context);
        }
    } else if IsA(jtnode, T_JoinExpr) {
        let j: *mut JoinExpr = jtnode as *mut JoinExpr;
        let colinfo: *mut deparse_columns = deparse_columns_fetch((*j).rtindex, dpns);
        let need_paren_on_right: bool;

        need_paren_on_right = PRETTY_PAREN(context) != 0
            && !IsA((*j).rarg, T_RangeTblRef)
            && !(IsA((*j).rarg, T_JoinExpr) && !(*((*j).rarg as *mut JoinExpr)).alias.is_null());

        if PRETTY_PAREN(context) == 0 || !(*j).alias.is_null() {
            appendStringInfoChar(buf, b'(' as c_char);
        }

        get_from_clause_item((*j).larg, query, context);

        match (*j).jointype {
            JOIN_INNER => {
                if !(*j).quals.is_null() {
                    appendContextKeyword(
                        context,
                        c" JOIN ".as_ptr(),
                        -PRETTYINDENT_STD,
                        PRETTYINDENT_STD,
                        PRETTYINDENT_JOIN,
                    );
                } else {
                    appendContextKeyword(
                        context,
                        c" CROSS JOIN ".as_ptr(),
                        -PRETTYINDENT_STD,
                        PRETTYINDENT_STD,
                        PRETTYINDENT_JOIN,
                    );
                }
            }
            JOIN_LEFT => {
                appendContextKeyword(
                    context,
                    c" LEFT JOIN ".as_ptr(),
                    -PRETTYINDENT_STD,
                    PRETTYINDENT_STD,
                    PRETTYINDENT_JOIN,
                );
            }
            JOIN_FULL => {
                appendContextKeyword(
                    context,
                    c" FULL JOIN ".as_ptr(),
                    -PRETTYINDENT_STD,
                    PRETTYINDENT_STD,
                    PRETTYINDENT_JOIN,
                );
            }
            JOIN_RIGHT => {
                appendContextKeyword(
                    context,
                    c" RIGHT JOIN ".as_ptr(),
                    -PRETTYINDENT_STD,
                    PRETTYINDENT_STD,
                    PRETTYINDENT_JOIN,
                );
            }
            _ => {
                elog!(ERROR, "unrecognized join type: %d", (*j).jointype as c_int);
            }
        }

        if need_paren_on_right {
            appendStringInfoChar(buf, b'(' as c_char);
        }
        get_from_clause_item((*j).rarg, query, context);
        if need_paren_on_right {
            appendStringInfoChar(buf, b')' as c_char);
        }

        if (*j).usingClause != NIL {
            let mut lc: *mut ListCell;
            let mut first: bool = true;

            appendStringInfoString(buf, c" USING (".as_ptr());
            /* Use the assigned names, not what's in usingClause */
            foreach!(lc, (*colinfo).usingNames, {
                let colname: *mut c_char = *lfirst(lc) as *mut c_char;

                if first {
                    first = false;
                } else {
                    appendStringInfoString(buf, c", ".as_ptr());
                }
                appendStringInfoString(buf, quote_identifier(colname));
            });
            appendStringInfoChar(buf, b')' as c_char);

            if !(*j).join_using_alias.is_null() {
                appendStringInfo!(
                    buf,
                    " AS %s",
                    quote_identifier((*(*j).join_using_alias).aliasname)
                );
            }
        } else if !(*j).quals.is_null() {
            appendStringInfoString(buf, c" ON ".as_ptr());
            if PRETTY_PAREN(context) == 0 {
                appendStringInfoChar(buf, b'(' as c_char);
            }
            get_rule_expr((*j).quals, context, false);
            if PRETTY_PAREN(context) == 0 {
                appendStringInfoChar(buf, b')' as c_char);
            }
        } else if (*j).jointype != JOIN_INNER {
            /* If we didn't say CROSS JOIN above, we must provide an ON */
            appendStringInfoString(buf, c" ON TRUE".as_ptr());
        }

        if PRETTY_PAREN(context) == 0 || !(*j).alias.is_null() {
            appendStringInfoChar(buf, b')' as c_char);
        }

        /* Yes, it's correct to put alias after the right paren ... */
        if !(*j).alias.is_null() {
            /*
             * Note that it's correct to emit an alias clause if and only if
             * there was one originally.  Otherwise we'd be converting a named
             * join to unnamed or vice versa, which creates semantic
             * subtleties we don't want.  However, we might print a different
             * alias name than was there originally.
             */
            appendStringInfo!(
                buf,
                " %s",
                quote_identifier(get_rtable_name((*j).rtindex, context))
            );
            get_column_alias_list(colinfo, context);
        }
    } else {
        elog!(
            ERROR,
            "unrecognized node type: %d",
            nodeTag(jtnode) as c_int
        );
    }
}

/*
 * get_rte_alias - print the relation's alias, if needed
 *
 * If printed, the alias is preceded by a space, or by " AS " if use_as is true.
 */
unsafe fn get_rte_alias(
    rte: *mut RangeTblEntry,
    varno: c_int,
    use_as: bool,
    context: *mut deparse_context,
) {
    let dpns: *mut deparse_namespace = *linitial((*context).namespaces) as *mut deparse_namespace;
    let refname: *mut c_char = get_rtable_name(varno, context);
    let colinfo: *mut deparse_columns = deparse_columns_fetch(varno, dpns);
    let mut printalias: bool = false;

    if !(*rte).alias.is_null() {
        /* Always print alias if user provided one */
        printalias = true;
    } else if (*colinfo).printaliases {
        /* Always print alias if we need to print column aliases */
        printalias = true;
    } else if (*rte).rtekind == RTE_RELATION {
        /*
         * No need to print alias if it's same as relation name (this would
         * normally be the case, but not if set_rtable_names had to resolve a
         * conflict).
         */
        if strcmp(refname, get_relation_name((*rte).relid)) != 0 {
            printalias = true;
        }
    } else if (*rte).rtekind == RTE_FUNCTION {
        /*
         * For a function RTE, always print alias.  This covers possible
         * renaming of the function and/or instability of the FigureColname
         * rules for things that aren't simple functions.  Note we'd need to
         * force it anyway for the columndef list case.
         */
        printalias = true;
    } else if (*rte).rtekind == RTE_SUBQUERY || (*rte).rtekind == RTE_VALUES {
        /*
         * For a subquery, always print alias.  This makes the output
         * SQL-spec-compliant, even though we allow such aliases to be omitted
         * on input.
         */
        printalias = true;
    } else if (*rte).rtekind == RTE_CTE {
        /*
         * No need to print alias if it's same as CTE name (this would
         * normally be the case, but not if set_rtable_names had to resolve a
         * conflict).
         */
        if strcmp(refname, (*rte).ctename) != 0 {
            printalias = true;
        }
    }

    if printalias {
        appendStringInfo!(
            (*context).buf,
            "%s%s",
            if use_as {
                c" AS ".as_ptr()
            } else {
                c" ".as_ptr()
            },
            quote_identifier(refname)
        );
    }
}

/*
 * get_column_alias_list - print column alias list for an RTE
 *
 * Caller must already have printed the relation's alias name.
 */
unsafe fn get_column_alias_list(colinfo: *mut deparse_columns, context: *mut deparse_context) {
    let buf: StringInfo = (*context).buf;
    let mut i: c_int;
    let mut first: bool = true;

    /* Don't print aliases if not needed */
    if !(*colinfo).printaliases {
        return;
    }

    i = 0;
    while i < (*colinfo).num_new_cols {
        let colname: *mut c_char = *(*colinfo).new_colnames.offset(i as isize);

        if first {
            appendStringInfoChar(buf, b'(' as c_char);
            first = false;
        } else {
            appendStringInfoString(buf, c", ".as_ptr());
        }
        appendStringInfoString(buf, quote_identifier(colname));
        i += 1;
    }
    if !first {
        appendStringInfoChar(buf, b')' as c_char);
    }
}

/*
 * get_from_clause_coldeflist - reproduce FROM clause coldeflist
 *
 * When printing a top-level coldeflist (which is syntactically also the
 * relation's column alias list), use column names from colinfo.  But when
 * printing a coldeflist embedded inside ROWS FROM(), we prefer to use the
 * original coldeflist's names, which are available in rtfunc->funccolnames.
 * Pass NULL for colinfo to select the latter behavior.
 *
 * The coldeflist is appended immediately (no space) to buf.  Caller is
 * responsible for ensuring that an alias or AS is present before it.
 */
unsafe fn get_from_clause_coldeflist(
    rtfunc: *mut RangeTblFunction,
    colinfo: *mut deparse_columns,
    context: *mut deparse_context,
) {
    let buf: StringInfo = (*context).buf;
    let mut l1: *mut ListCell;
    let mut l2: *mut ListCell;
    let mut l3: *mut ListCell;
    let mut l4: *mut ListCell;
    let mut i: c_int;

    appendStringInfoChar(buf, b'(' as c_char);

    i = 0;
    forfour!(
        l1,
        (*rtfunc).funccoltypes,
        l2,
        (*rtfunc).funccoltypmods,
        l3,
        (*rtfunc).funccolcollations,
        l4,
        (*rtfunc).funccolnames,
        {
            let atttypid: Oid = lfirst_oid(l1);
            let atttypmod: int32 = *lfirst_int(l2);
            let attcollation: Oid = lfirst_oid(l3);
            let attname: *mut c_char;

            if !colinfo.is_null() {
                attname = *(*colinfo).colnames.offset(i as isize);
            } else {
                attname = strVal(*lfirst(l4));
            }

            Assert!(!attname.is_null()); /* shouldn't be any dropped columns here */

            if i > 0 {
                appendStringInfoString(buf, c", ".as_ptr());
            }
            appendStringInfo!(
                buf,
                "%s %s",
                quote_identifier(attname),
                format_type_with_typemod(atttypid, atttypmod)
            );
            if OidIsValid(attcollation) && attcollation != get_typcollation(atttypid) {
                appendStringInfo!(buf, " COLLATE %s", generate_collation_name(attcollation));
            }

            i += 1;
        }
    );

    appendStringInfoChar(buf, b')' as c_char);
}

/*
 * get_tablesample_def			- print a TableSampleClause
 */
unsafe fn get_tablesample_def(tablesample: *mut TableSampleClause, context: *mut deparse_context) {
    let buf: StringInfo = (*context).buf;
    let mut argtypes: [Oid; 1] = [InvalidOid; 1];
    let mut nargs: c_int;
    let mut l: *mut ListCell;

    /*
     * We should qualify the handler's function name if it wouldn't be
     * resolved by lookup in the current search path.
     */
    argtypes[0] = INTERNALOID as Oid;
    appendStringInfo!(
        buf,
        " TABLESAMPLE %s (",
        generate_function_name(
            (*tablesample).tsmhandler,
            1,
            NIL,
            argtypes.as_mut_ptr(),
            false,
            null_mut(),
            false
        )
    );

    nargs = 0;
    foreach!(l, (*tablesample).args, {
        /* (nargs++ > 0) */
        nargs += 1;
        if nargs - 1 > 0 {
            appendStringInfoString(buf, c", ".as_ptr());
        }
        get_rule_expr(*lfirst(l) as *mut Node, context, false);
    });
    appendStringInfoChar(buf, b')' as c_char);

    if !(*tablesample).repeatable.is_null() {
        appendStringInfoString(buf, c" REPEATABLE (".as_ptr());
        get_rule_expr((*tablesample).repeatable as *mut Node, context, false);
        appendStringInfoChar(buf, b')' as c_char);
    }
}

/*
 * get_opclass_name			- fetch name of an index operator class
 *
 * The opclass name is appended (after a space) to buf.
 *
 * Output is suppressed if the opclass is the default for the given
 * actual_datatype.  (If you don't want this behavior, just pass
 * InvalidOid for actual_datatype.)
 */
unsafe fn get_opclass_name(opclass: Oid, actual_datatype: Oid, buf: StringInfo) {
    pg_func!(get_opclass_name);
    let ht_opc: HeapTuple;
    let opcrec: Form_pg_opclass;
    let opcname: *mut c_char;
    let nspname: *mut c_char;

    ht_opc = SearchSysCache1(CLAOID, ObjectIdGetDatum(opclass));
    if !HeapTupleIsValid(ht_opc) {
        elog!(ERROR, "cache lookup failed for opclass %u", opclass);
    }
    opcrec = GETSTRUCT(ht_opc) as Form_pg_opclass;

    if !OidIsValid(actual_datatype)
        || GetDefaultOpClass(actual_datatype, (*opcrec).opcmethod) != opclass
    {
        /* Okay, we need the opclass name.  Do we need to qualify it? */
        opcname = NameStr(&raw const (*opcrec).opcname);
        if OpclassIsVisible(opclass) {
            appendStringInfo!(buf, " %s", quote_identifier(opcname));
        } else {
            nspname = get_namespace_name_or_temp((*opcrec).opcnamespace);
            appendStringInfo!(
                buf,
                " %s.%s",
                quote_identifier(nspname),
                quote_identifier(opcname)
            );
        }
    }
    ReleaseSysCache(ht_opc);
}

/*
 * generate_opclass_name
 *		Compute the name to display for an opclass specified by OID
 *
 * The result includes all necessary quoting and schema-prefixing.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn generate_opclass_name(opclass: Oid) -> *mut c_char {
    let mut buf = MaybeUninit::<StringInfoData>::uninit();

    initStringInfo(buf.as_mut_ptr());
    get_opclass_name(opclass, InvalidOid, buf.as_mut_ptr());

    (*buf.as_ptr()).data.add(1) /* get_opclass_name() prepends space */
}

/*
 * processIndirection - take care of array and subfield assignment
 *
 * We strip any top-level FieldStore or assignment SubscriptingRef nodes that
 * appear in the input, printing them as decoration for the base column
 * name (which we assume the caller just printed).  We might also need to
 * strip CoerceToDomain nodes, but only ones that appear above assignment
 * nodes.
 *
 * Returns the subexpression that's to be assigned.
 */
unsafe fn processIndirection(mut node: *mut Node, context: *mut deparse_context) -> *mut Node {
    pg_func!(processIndirection);
    let buf: StringInfo = (*context).buf;
    let mut cdomain: *mut CoerceToDomain = null_mut();

    loop {
        if node.is_null() {
            break;
        }
        if IsA(node, T_FieldStore) {
            let fstore: *mut FieldStore = node as *mut FieldStore;
            let typrelid: Oid;
            let fieldname: *mut c_char;

            /* lookup tuple type */
            typrelid = get_typ_typrelid((*fstore).resulttype);
            if !OidIsValid(typrelid) {
                elog!(
                    ERROR,
                    "argument type %s of FieldStore is not a tuple type",
                    format_type_be((*fstore).resulttype)
                );
            }

            /*
             * Print the field name.  There should only be one target field in
             * stored rules.  There could be more than that in executable
             * target lists, but this function cannot be used for that case.
             */
            Assert!(list_length((*fstore).fieldnums) == 1);
            /* (the int is converted to AttrNumber, get_attname's parameter) */
            fieldname = get_attname(
                typrelid,
                *linitial_int((*fstore).fieldnums) as AttrNumber,
                false,
            );
            appendStringInfo!(buf, ".%s", quote_identifier(fieldname));

            /*
             * We ignore arg since it should be an uninteresting reference to
             * the target column or subcolumn.
             */
            node = *linitial((*fstore).newvals) as *mut Node;
        } else if IsA(node, T_SubscriptingRef) {
            let sbsref: *mut SubscriptingRef = node as *mut SubscriptingRef;

            if (*sbsref).refassgnexpr.is_null() {
                break;
            }

            printSubscripts(sbsref, context);

            /*
             * We ignore refexpr since it should be an uninteresting reference
             * to the target column or subcolumn.
             */
            node = (*sbsref).refassgnexpr as *mut Node;
        } else if IsA(node, T_CoerceToDomain) {
            cdomain = node as *mut CoerceToDomain;
            /* If it's an explicit domain coercion, we're done */
            if (*cdomain).coercionformat != COERCE_IMPLICIT_CAST {
                break;
            }
            /* Tentatively descend past the CoerceToDomain */
            node = (*cdomain).arg as *mut Node;
        } else {
            break;
        }
    }

    /*
     * If we descended past a CoerceToDomain whose argument turned out not to
     * be a FieldStore or array assignment, back up to the CoerceToDomain.
     * (This is not enough to be fully correct if there are nested implicit
     * CoerceToDomains, but such cases shouldn't ever occur.)
     */
    if !cdomain.is_null() && node == (*cdomain).arg as *mut Node {
        node = cdomain as *mut Node;
    }

    node
}

unsafe fn printSubscripts(sbsref: *mut SubscriptingRef, context: *mut deparse_context) {
    let buf: StringInfo = (*context).buf;
    let mut lowlist_item: *mut ListCell;
    let mut uplist_item: *mut ListCell;

    lowlist_item = list_head((*sbsref).reflowerindexpr); /* could be NULL */
    foreach!(uplist_item, (*sbsref).refupperindexpr, {
        appendStringInfoChar(buf, b'[' as c_char);
        if !lowlist_item.is_null() {
            /* If subexpression is NULL, get_rule_expr prints nothing */
            get_rule_expr(*lfirst(lowlist_item) as *mut Node, context, false);
            appendStringInfoChar(buf, b':' as c_char);
            lowlist_item = lnext((*sbsref).reflowerindexpr, lowlist_item);
        }
        /* If subexpression is NULL, get_rule_expr prints nothing */
        get_rule_expr(*lfirst(uplist_item) as *mut Node, context, false);
        appendStringInfoChar(buf, b']' as c_char);
    });
}

/*
 * quote_identifier			- Quote an identifier only if needed
 *
 * When quotes are needed, we palloc the required space; slightly
 * space-wasteful but well worth it for notational simplicity.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quote_identifier(ident: *const c_char) -> *const c_char {
    /*
     * Can avoid quoting if ident starts with a lowercase letter or underscore
     * and contains only lowercase letters, digits, and underscores, *and* is
     * not any SQL keyword.  Otherwise, supply quotes.
     */
    let mut nquotes: c_int = 0;
    let mut safe: bool;
    let mut ptr: *const c_char;
    let result: *mut c_char;
    let mut optr: *mut c_char;

    /*
     * would like to use <ctype.h> macros here, but they might yield unwanted
     * locale-specific results...
     */
    safe = (*ident.offset(0) >= b'a' as c_char && *ident.offset(0) <= b'z' as c_char)
        || *ident.offset(0) == b'_' as c_char;

    ptr = ident;
    while *ptr != 0 {
        let ch: c_char = *ptr;

        if (ch >= b'a' as c_char && ch <= b'z' as c_char)
            || (ch >= b'0' as c_char && ch <= b'9' as c_char)
            || (ch == b'_' as c_char)
        {
            /* okay */
        } else {
            safe = false;
            if ch == b'"' as c_char {
                nquotes += 1;
            }
        }
        ptr = ptr.add(1);
    }

    if quote_all_identifiers {
        safe = false;
    }

    if safe {
        /*
         * Check for keyword.  We quote keywords except for unreserved ones.
         * (In some cases we could avoid quoting a col_name or type_func_name
         * keyword, but it seems much harder than it's worth to tell that.)
         *
         * Note: ScanKeywordLookup() does case-insensitive comparison, but
         * that's fine, since we already know we have all-lower-case.
         */
        let kwnum: c_int = ScanKeywordLookup(ident, &raw const ScanKeywords);

        /* (the uint8 element is promoted to int; kwnum >= 0 keeps it in range) */
        if kwnum >= 0
            && *(&raw const ScanKeywordCategories)
                .cast::<uint8>()
                .add(kwnum as usize) as c_int
                != UNRESERVED_KEYWORD
        {
            safe = false;
        }
    }

    if safe {
        return ident; /* no change needed */
    }

    /* (size_t + int: computed in size_t) */
    result = palloc(
        strlen(ident)
            .wrapping_add(nquotes as usize)
            .wrapping_add(2)
            .wrapping_add(1),
    ) as *mut c_char;

    optr = result;
    *optr = b'"' as c_char;
    optr = optr.add(1);
    ptr = ident;
    while *ptr != 0 {
        let ch: c_char = *ptr;

        if ch == b'"' as c_char {
            *optr = b'"' as c_char;
            optr = optr.add(1);
        }
        *optr = ch;
        optr = optr.add(1);
        ptr = ptr.add(1);
    }
    *optr = b'"' as c_char;
    optr = optr.add(1);
    *optr = b'\0' as c_char;

    result
}

/*
 * quote_qualified_identifier	- Quote a possibly-qualified identifier
 *
 * Return a name of the form qualifier.ident, or just ident if qualifier
 * is NULL, quoting each component if necessary.  The result is palloc'd.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quote_qualified_identifier(
    qualifier: *const c_char,
    ident: *const c_char,
) -> *mut c_char {
    let mut buf = MaybeUninit::<StringInfoData>::uninit();

    initStringInfo(buf.as_mut_ptr());
    if !qualifier.is_null() {
        appendStringInfo!(buf.as_mut_ptr(), "%s.", quote_identifier(qualifier));
    }
    appendStringInfoString(buf.as_mut_ptr(), quote_identifier(ident));
    (*buf.as_ptr()).data
}

/*
 * get_relation_name
 *		Get the unqualified name of a relation specified by OID
 *
 * This differs from the underlying get_rel_name() function in that it will
 * throw error instead of silently returning NULL if the OID is bad.
 */
unsafe fn get_relation_name(relid: Oid) -> *mut c_char {
    pg_func!(get_relation_name);
    let relname: *mut c_char = get_rel_name(relid);

    if relname.is_null() {
        elog!(ERROR, "cache lookup failed for relation %u", relid);
    }
    relname
}

/*
 * generate_relation_name
 *		Compute the name to display for a relation specified by OID
 *
 * The result includes all necessary quoting and schema-prefixing.
 *
 * If namespaces isn't NIL, it must be a list of deparse_namespace nodes.
 * We will forcibly qualify the relation name if it equals any CTE name
 * visible in the namespace list.
 */
unsafe fn generate_relation_name(relid: Oid, namespaces: *mut List) -> *mut c_char {
    pg_func!(generate_relation_name);
    let tp: HeapTuple;
    let reltup: Form_pg_class;
    let mut need_qual: bool;
    let mut nslist: *mut ListCell;
    let relname: *mut c_char;
    let nspname: *mut c_char;
    let result: *mut c_char;

    tp = SearchSysCache1(RELOID, ObjectIdGetDatum(relid));
    if !HeapTupleIsValid(tp) {
        elog!(ERROR, "cache lookup failed for relation %u", relid);
    }
    reltup = GETSTRUCT(tp) as Form_pg_class;
    relname = NameStr(&raw const (*reltup).relname);

    /* Check for conflicting CTE name */
    need_qual = false;
    foreach!(nslist, namespaces, {
        let dpns: *mut deparse_namespace = *lfirst(nslist) as *mut deparse_namespace;
        let mut ctlist: *mut ListCell;

        foreach!(ctlist, (*dpns).ctes, {
            let cte: *mut CommonTableExpr = *lfirst(ctlist) as *mut CommonTableExpr;

            if strcmp((*cte).ctename, relname) == 0 {
                need_qual = true;
                break;
            }
        });
        if need_qual {
            break;
        }
    });

    /* Otherwise, qualify the name if not visible in search path */
    if !need_qual {
        need_qual = !RelationIsVisible(relid);
    }

    if need_qual {
        nspname = get_namespace_name_or_temp((*reltup).relnamespace);
    } else {
        nspname = null_mut();
    }

    result = quote_qualified_identifier(nspname, relname);

    ReleaseSysCache(tp);

    result
}

/*
 * generate_qualified_relation_name
 *		Compute the name to display for a relation specified by OID
 *
 * As above, but unconditionally schema-qualify the name.
 */
unsafe fn generate_qualified_relation_name(relid: Oid) -> *mut c_char {
    pg_func!(generate_qualified_relation_name);
    let tp: HeapTuple;
    let reltup: Form_pg_class;
    let result: *mut c_char;

    tp = SearchSysCache1(RELOID, ObjectIdGetDatum(relid));
    if !HeapTupleIsValid(tp) {
        elog!(ERROR, "cache lookup failed for relation %u", relid);
    }
    reltup = GETSTRUCT(tp) as Form_pg_class;

    result = get_qualified_objname(
        (*reltup).relnamespace,
        NameStr(&raw const (*reltup).relname),
    );
    ReleaseSysCache(tp);

    result
}

/*
 * generate_function_name
 *		Compute the name to display for a function specified by OID,
 *		given that it is being called with the specified actual arg names and
 *		types.  (Those matter because of ambiguous-function resolution rules.)
 *
 * If we're dealing with a potentially variadic function (in practice, this
 * means a FuncExpr or Aggref, not some other way of calling a function), then
 * has_variadic must specify whether variadic arguments have been merged,
 * and *use_variadic_p will be set to indicate whether to print VARIADIC in
 * the output.  For non-FuncExpr cases, has_variadic should be false and
 * use_variadic_p can be NULL.
 *
 * inGroupBy must be true if we're deparsing a GROUP BY clause.
 *
 * The result includes all necessary quoting and schema-prefixing.
 */
unsafe fn generate_function_name(
    funcid: Oid,
    nargs: c_int,
    argnames: *mut List,
    argtypes: *mut Oid,
    has_variadic: bool,
    use_variadic_p: *mut bool,
    inGroupBy: bool,
) -> *mut c_char {
    pg_func!(generate_function_name);
    let result: *mut c_char;
    let proctup: HeapTuple;
    let procform: Form_pg_proc;
    let proname: *mut c_char;
    let use_variadic: bool;
    let nspname: *mut c_char;
    let p_result: FuncDetailCode;
    let mut fgc_flags: c_int = 0;
    let mut p_funcid: Oid = InvalidOid;
    let mut p_rettype: Oid = InvalidOid;
    let mut p_retset: bool = false;
    let mut p_nvargs: c_int = 0;
    let mut p_vatype: Oid = InvalidOid;
    let mut p_true_typeids: *mut Oid = null_mut();
    let mut force_qualify: bool = false;

    proctup = SearchSysCache1(PROCOID, ObjectIdGetDatum(funcid));
    if !HeapTupleIsValid(proctup) {
        elog!(ERROR, "cache lookup failed for function %u", funcid);
    }
    procform = GETSTRUCT(proctup) as Form_pg_proc;
    proname = NameStr(&raw const (*procform).proname);

    /*
     * Due to parser hacks to avoid needing to reserve CUBE, we need to force
     * qualification of some function names within GROUP BY.
     */
    if inGroupBy {
        if strcmp(proname, c"cube".as_ptr()) == 0 || strcmp(proname, c"rollup".as_ptr()) == 0 {
            force_qualify = true;
        }
    }

    /*
     * Determine whether VARIADIC should be printed.  We must do this first
     * since it affects the lookup rules in func_get_detail().
     *
     * We always print VARIADIC if the function has a merged variadic-array
     * argument.  Note that this is always the case for functions taking a
     * VARIADIC argument type other than VARIADIC ANY.  If we omitted VARIADIC
     * and printed the array elements as separate arguments, the call could
     * match a newer non-VARIADIC function.
     */
    if !use_variadic_p.is_null() {
        /* Parser should not have set funcvariadic unless fn is variadic */
        Assert!(!has_variadic || OidIsValid((*procform).provariadic));
        use_variadic = has_variadic;
        *use_variadic_p = use_variadic;
    } else {
        Assert!(!has_variadic);
        use_variadic = false;
    }

    /*
     * The idea here is to schema-qualify only if the parser would fail to
     * resolve the correct function given the unqualified func name with the
     * specified argtypes and VARIADIC flag.  But if we already decided to
     * force qualification, then we can skip the lookup and pretend we didn't
     * find it.
     */
    if !force_qualify {
        p_result = func_get_detail(
            list_make1(makeString(proname)),
            NIL,
            argnames,
            nargs,
            argtypes,
            !use_variadic,
            true,
            false,
            &raw mut fgc_flags,
            &raw mut p_funcid,
            &raw mut p_rettype,
            &raw mut p_retset,
            &raw mut p_nvargs,
            &raw mut p_vatype,
            &raw mut p_true_typeids,
            null_mut(),
        );
    } else {
        p_result = FUNCDETAIL_NOTFOUND;
        p_funcid = InvalidOid;
    }

    if (p_result == FUNCDETAIL_NORMAL
        || p_result == FUNCDETAIL_AGGREGATE
        || p_result == FUNCDETAIL_WINDOWFUNC)
        && p_funcid == funcid
    {
        nspname = null_mut();
    } else {
        nspname = get_namespace_name_or_temp((*procform).pronamespace);
    }

    result = quote_qualified_identifier(nspname, proname);

    ReleaseSysCache(proctup);

    result
}

/*
 * generate_operator_name
 *		Compute the name to display for an operator specified by OID,
 *		given that it is being called with the specified actual arg types.
 *		(Arg types matter because of ambiguous-operator resolution rules.
 *		Pass InvalidOid for unused arg of a unary operator.)
 *
 * The result includes all necessary quoting and schema-prefixing,
 * plus the OPERATOR() decoration needed to use a qualified operator name
 * in an expression.
 */
unsafe fn generate_operator_name(operid: Oid, arg1: Oid, arg2: Oid) -> *mut c_char {
    pg_func!(generate_operator_name);
    let mut buf = MaybeUninit::<StringInfoData>::uninit();
    let opertup: HeapTuple;
    let operform: Form_pg_operator;
    let oprname: *mut c_char;
    let nspname: *mut c_char;
    let p_result: Operator;

    initStringInfo(buf.as_mut_ptr());

    opertup = SearchSysCache1(OPEROID, ObjectIdGetDatum(operid));
    if !HeapTupleIsValid(opertup) {
        elog!(ERROR, "cache lookup failed for operator %u", operid);
    }
    operform = GETSTRUCT(opertup) as Form_pg_operator;
    oprname = NameStr(&raw const (*operform).oprname);

    /*
     * The idea here is to schema-qualify only if the parser would fail to
     * resolve the correct operator given the unqualified op name with the
     * specified argtypes.
     */
    p_result = match (*operform).oprkind {
        k if k == b'b' as c_char => oper(
            null_mut(),
            list_make1(makeString(oprname)),
            arg1,
            arg2,
            true,
            -1,
        ),
        k if k == b'l' as c_char => {
            left_oper(null_mut(), list_make1(makeString(oprname)), arg2, true, -1)
        }
        _ => {
            elog!(
                ERROR,
                "unrecognized oprkind: %d",
                (*operform).oprkind as c_int
            );
            /* (the C's "keep compiler quiet" assignment is unreachable) */
        }
    };

    if !p_result.is_null() && oprid(p_result) == operid {
        nspname = null_mut();
    } else {
        nspname = get_namespace_name_or_temp((*operform).oprnamespace);
        appendStringInfo!(buf.as_mut_ptr(), "OPERATOR(%s.", quote_identifier(nspname));
    }

    appendStringInfoString(buf.as_mut_ptr(), oprname);

    if !nspname.is_null() {
        appendStringInfoChar(buf.as_mut_ptr(), b')' as c_char);
    }

    if !p_result.is_null() {
        ReleaseSysCache(p_result);
    }

    ReleaseSysCache(opertup);

    (*buf.as_ptr()).data
}

/*
 * generate_operator_clause --- generate a binary-operator WHERE clause
 *
 * This is used for internally-generated-and-executed SQL queries, where
 * precision is essential and readability is secondary.  The basic
 * requirement is to append "leftop op rightop" to buf, where leftop and
 * rightop are given as strings and are assumed to yield types leftoptype
 * and rightoptype; the operator is identified by OID.  The complexity
 * comes from needing to be sure that the parser will select the desired
 * operator when the query is parsed.  We always name the operator using
 * OPERATOR(schema.op) syntax, so as to avoid search-path uncertainties.
 * We have to emit casts too, if either input isn't already the input type
 * of the operator; else we are at the mercy of the parser's heuristics for
 * ambiguous-operator resolution.  The caller must ensure that leftop and
 * rightop are suitable arguments for a cast operation; it's best to insert
 * parentheses if they aren't just variables or parameters.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn generate_operator_clause(
    buf: StringInfo,
    leftop: *const c_char,
    leftoptype: Oid,
    opoid: Oid,
    rightop: *const c_char,
    rightoptype: Oid,
) {
    pg_func!(generate_operator_clause);
    let opertup: HeapTuple;
    let operform: Form_pg_operator;
    let oprname: *mut c_char;
    let nspname: *mut c_char;

    opertup = SearchSysCache1(OPEROID, ObjectIdGetDatum(opoid));
    if !HeapTupleIsValid(opertup) {
        elog!(ERROR, "cache lookup failed for operator %u", opoid);
    }
    operform = GETSTRUCT(opertup) as Form_pg_operator;
    Assert!((*operform).oprkind == b'b' as c_char);
    oprname = NameStr(&raw const (*operform).oprname);

    nspname = get_namespace_name((*operform).oprnamespace);

    appendStringInfoString(buf, leftop);
    if leftoptype != (*operform).oprleft {
        add_cast_to(buf, (*operform).oprleft);
    }
    appendStringInfo!(buf, " OPERATOR(%s.", quote_identifier(nspname));
    appendStringInfoString(buf, oprname);
    appendStringInfo!(buf, ") %s", rightop);
    if rightoptype != (*operform).oprright {
        add_cast_to(buf, (*operform).oprright);
    }

    ReleaseSysCache(opertup);
}

/*
 * Add a cast specification to buf.  We spell out the type name the hard way,
 * intentionally not using format_type_be().  This is to avoid corner cases
 * for CHARACTER, BIT, and perhaps other types, where specifying the type
 * using SQL-standard syntax results in undesirable data truncation.  By
 * doing it this way we can be certain that the cast will have default (-1)
 * target typmod.
 */
unsafe fn add_cast_to(buf: StringInfo, typid: Oid) {
    pg_func!(add_cast_to);
    let typetup: HeapTuple;
    let typform: Form_pg_type;
    let typname: *mut c_char;
    let nspname: *mut c_char;

    typetup = SearchSysCache1(TYPEOID, ObjectIdGetDatum(typid));
    if !HeapTupleIsValid(typetup) {
        elog!(ERROR, "cache lookup failed for type %u", typid);
    }
    typform = GETSTRUCT(typetup) as Form_pg_type;

    typname = NameStr(&raw const (*typform).typname);
    nspname = get_namespace_name_or_temp((*typform).typnamespace);

    appendStringInfo!(
        buf,
        "::%s.%s",
        quote_identifier(nspname),
        quote_identifier(typname)
    );

    ReleaseSysCache(typetup);
}

/*
 * generate_qualified_type_name
 *		Compute the name to display for a type specified by OID
 *
 * This is different from format_type_be() in that we unconditionally
 * schema-qualify the name.  That also means no special syntax for
 * SQL-standard type names ... although in current usage, this should
 * only get used for domains, so such cases wouldn't occur anyway.
 */
unsafe fn generate_qualified_type_name(typid: Oid) -> *mut c_char {
    pg_func!(generate_qualified_type_name);
    let tp: HeapTuple;
    let typtup: Form_pg_type;
    let typname: *mut c_char;
    let nspname: *mut c_char;
    let result: *mut c_char;

    tp = SearchSysCache1(TYPEOID, ObjectIdGetDatum(typid));
    if !HeapTupleIsValid(tp) {
        elog!(ERROR, "cache lookup failed for type %u", typid);
    }
    typtup = GETSTRUCT(tp) as Form_pg_type;
    typname = NameStr(&raw const (*typtup).typname);

    nspname = get_namespace_name_or_temp((*typtup).typnamespace);
    if nspname.is_null() {
        elog!(
            ERROR,
            "cache lookup failed for namespace %u",
            (*typtup).typnamespace
        );
    }

    result = quote_qualified_identifier(nspname, typname);

    ReleaseSysCache(tp);

    result
}

/*
 * generate_collation_name
 *		Compute the name to display for a collation specified by OID
 *
 * The result includes all necessary quoting and schema-prefixing.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn generate_collation_name(collid: Oid) -> *mut c_char {
    pg_func!(generate_collation_name);
    let tp: HeapTuple;
    let colltup: Form_pg_collation;
    let collname: *mut c_char;
    let nspname: *mut c_char;
    let result: *mut c_char;

    tp = SearchSysCache1(COLLOID, ObjectIdGetDatum(collid));
    if !HeapTupleIsValid(tp) {
        elog!(ERROR, "cache lookup failed for collation %u", collid);
    }
    colltup = GETSTRUCT(tp) as Form_pg_collation;
    collname = NameStr(&raw const (*colltup).collname);

    if !CollationIsVisible(collid) {
        nspname = get_namespace_name_or_temp((*colltup).collnamespace);
    } else {
        nspname = null_mut();
    }

    result = quote_qualified_identifier(nspname, collname);

    ReleaseSysCache(tp);

    result
}

/*
 * Given a C string, produce a TEXT datum.
 *
 * We assume that the input was palloc'd and may be freed.
 */
unsafe fn string_to_text(str: *mut c_char) -> *mut text {
    let result: *mut text;

    result = cstring_to_text(str);
    pfree(str as *mut c_void);
    result
}

/*
 * Generate a C string representing a relation options from text[] datum.
 */
unsafe fn get_reloptions(buf: StringInfo, reloptions: Datum) {
    let mut options: *mut Datum = null_mut();
    let mut noptions: c_int = 0;
    let mut i: c_int;

    deconstruct_array_builtin(
        DatumGetArrayTypeP(reloptions),
        TEXTOID as Oid,
        &raw mut options,
        null_mut(),
        &raw mut noptions,
    );

    i = 0;
    while i < noptions {
        let option: *mut c_char = TextDatumGetCString(*options.offset(i as isize));
        let name: *mut c_char;
        let separator: *mut c_char;
        let value: *mut c_char;

        /*
         * Each array element should have the form name=value.  If the "=" is
         * missing for some reason, treat it like an empty value.
         */
        name = option;
        separator = strchr(option, b'=' as c_int);
        if !separator.is_null() {
            *separator = b'\0' as c_char;
            value = separator.add(1);
        } else {
            value = c"".as_ptr() as *mut c_char;
        }

        if i > 0 {
            appendStringInfoString(buf, c", ".as_ptr());
        }
        appendStringInfo!(buf, "%s=", quote_identifier(name));

        /*
         * In general we need to quote the value; but to avoid unnecessary
         * clutter, do not quote if it is an identifier that would not need
         * quoting.  (We could also allow numbers, but that is a bit trickier
         * than it looks --- for example, are leading zeroes significant?  We
         * don't want to assume very much here about what custom reloptions
         * might mean.)
         */
        if core::ptr::eq(quote_identifier(value), value) {
            appendStringInfoString(buf, value);
        } else {
            simple_quote_literal(buf, value);
        }

        pfree(option as *mut c_void);
        i += 1;
    }
}

/*
 * Generate a C string representing a relation's reloptions, or NULL if none.
 */
unsafe fn flatten_reloptions(relid: Oid) -> *mut c_char {
    pg_func!(flatten_reloptions);
    let mut result: *mut c_char = null_mut();
    let tuple: HeapTuple;
    let reloptions: Datum;
    let mut isnull: bool = false;

    tuple = SearchSysCache1(RELOID, ObjectIdGetDatum(relid));
    if !HeapTupleIsValid(tuple) {
        elog!(ERROR, "cache lookup failed for relation %u", relid);
    }

    reloptions = SysCacheGetAttr(
        RELOID,
        tuple,
        Anum_pg_class_reloptions as AttrNumber,
        &raw mut isnull,
    );
    if !isnull {
        let mut buf = MaybeUninit::<StringInfoData>::uninit();

        initStringInfo(buf.as_mut_ptr());
        get_reloptions(buf.as_mut_ptr(), reloptions);

        result = (*buf.as_ptr()).data;
    }

    ReleaseSysCache(tuple);

    result
}

/*
 * get_range_partbound_string
 *		A C string representation of one range partition bound
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_range_partbound_string(bound_datums: *mut List) -> *mut c_char {
    let mut context = MaybeUninit::<deparse_context>::uninit();
    let mut buf = MaybeUninit::<StringInfoData>::uninit();
    let mut cell: *mut ListCell;
    let mut sep: *const c_char;

    initStringInfo(buf.as_mut_ptr());
    memset(
        context.as_mut_ptr() as *mut c_void,
        0,
        size_of::<deparse_context>(),
    );
    (*context.as_mut_ptr()).buf = buf.as_mut_ptr();

    appendStringInfoChar(buf.as_mut_ptr(), b'(' as c_char);
    sep = c"".as_ptr();
    foreach!(cell, bound_datums, {
        let datum: *mut PartitionRangeDatum =
            lfirst_node::<PartitionRangeDatum>(T_PartitionRangeDatum, cell);

        appendStringInfoString(buf.as_mut_ptr(), sep);
        if (*datum).kind == PARTITION_RANGE_DATUM_MINVALUE {
            appendStringInfoString(buf.as_mut_ptr(), c"MINVALUE".as_ptr());
        } else if (*datum).kind == PARTITION_RANGE_DATUM_MAXVALUE {
            appendStringInfoString(buf.as_mut_ptr(), c"MAXVALUE".as_ptr());
        } else {
            let val: *mut Const = castNode::<Const, _>(T_Const, (*datum).value);

            get_const_expr(val, context.as_mut_ptr(), -1);
        }
        sep = c", ".as_ptr();
    });
    appendStringInfoChar(buf.as_mut_ptr(), b')' as c_char);

    (*buf.as_ptr()).data
}
