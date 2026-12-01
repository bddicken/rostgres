/*-------------------------------------------------------------------------
 *
 * jsonpath_exec.rs
 *	 Routines for SQL/JSON path execution.
 *
 * Jsonpath is executed in the global context stored in JsonPathExecContext,
 * which is passed to almost every function involved into execution.  Entry
 * point for jsonpath execution is executeJsonPath() function, which
 * initializes execution context including initial JsonPathItem and JsonbValue,
 * flags, stack for calculation of @ in filters.
 *
 * The result of jsonpath query execution is enum JsonPathExecResult and
 * if succeeded sequence of JsonbValue, written to JsonValueList *found, which
 * is passed through the jsonpath items.  When found == NULL, we're inside
 * exists-query and we're interested only in whether result is empty.  In this
 * case execution is stopped once first result item is found, and the only
 * execution result is JsonPathExecResult.  The values of JsonPathExecResult
 * are following:
 * - jperOk			-- result sequence is not empty
 * - jperNotFound	-- result sequence is empty
 * - jperError		-- error occurred during execution
 *
 * Jsonpath is executed recursively (see executeItem()) starting form the
 * first path item (which in turn might be, for instance, an arithmetic
 * expression evaluated separately).  On each step single JsonbValue obtained
 * from previous path item is processed.  The result of processing is a
 * sequence of JsonbValue (probably empty), which is passed to the next path
 * item one by one.  When there is no next path item, then JsonbValue is added
 * to the 'found' list.  When found == NULL, then execution functions just
 * return jperOk (see executeNextItem()).
 *
 * Many of jsonpath operations require automatic unwrapping of arrays in lax
 * mode.  So, if input value is array, then corresponding operation is
 * processed not on array itself, but on all of its members one by one.
 * executeItemOptUnwrapTarget() function have 'unwrap' argument, which indicates
 * whether unwrapping of array is needed.  When unwrap == true, each of array
 * members is passed to executeItemOptUnwrapTarget() again but with unwrap == false
 * in order to avoid subsequent array unwrapping.
 *
 * All boolean expressions (predicates) are evaluated by executeBoolItem()
 * function, which returns tri-state JsonPathBool.  When error is occurred
 * during predicate execution, it returns jpbUnknown.  According to standard
 * predicates can be only inside filters.  But we support their usage as
 * jsonpath expression.  This helps us to implement @@ operator.  In this case
 * resulting JsonPathBool is transformed into jsonb bool or null.
 *
 * Arithmetic and boolean expression are evaluated recursively from expression
 * tree top down to the leaves.  Therefore, for binary arithmetic expressions
 * we calculate operands first.  Then we check that results are numeric
 * singleton lists, calculate the result and pass it to the next path item.
 *
 * Copyright (c) 2019-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	src/backend/utils/adt/jsonpath_exec.rs
 *
 * Ported from jsonpath_exec.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{CStr, c_char, c_double, c_int, c_uint, c_void};
use core::mem::zeroed;
use core::ptr::null_mut;

use pg_sys::libc::{isinf, isnan, memcmp, memset, strlen, strncmp};
use pg_sys::*;

pg_check_decl!(jsonb_path_exists(_));
pg_check_decl!(jsonb_path_exists_tz(_));
pg_check_decl!(jsonb_path_exists_opr(_));
pg_check_decl!(jsonb_path_match(_));
pg_check_decl!(jsonb_path_match_tz(_));
pg_check_decl!(jsonb_path_match_opr(_));
pg_check_decl!(jsonb_path_query(_));
pg_check_decl!(jsonb_path_query_tz(_));
pg_check_decl!(jsonb_path_query_array(_));
pg_check_decl!(jsonb_path_query_array_tz(_));
pg_check_decl!(jsonb_path_query_first(_));
pg_check_decl!(jsonb_path_query_first_tz(_));
pg_check_decl!(JsonPathExists(_, _, _, _));
pg_check_decl!(JsonPathQuery(_, _, _, _, _, _, _));
pg_check_decl!(JsonPathValue(_, _, _, _, _, _));

/*
 * Represents "base object" and its "id" for .keyvalue() evaluation.
 */
#[repr(C)]
#[derive(Clone, Copy)]
struct JsonBaseObjectInfo {
    jbc: *mut JsonbContainer,
    id: c_int,
}

/* Callbacks for executeJsonPath() */
type JsonPathGetVarCallback = Option<
    unsafe extern "C" fn(
        vars: *mut c_void,
        varName: *mut c_char,
        varNameLen: c_int,
        baseObject: *mut JsonbValue,
        baseObjectId: *mut c_int,
    ) -> *mut JsonbValue,
>;
type JsonPathCountVarsCallback = Option<unsafe extern "C" fn(vars: *mut c_void) -> c_int>;

/*
 * Context of jsonpath execution.
 */
#[repr(C)]
struct JsonPathExecContext {
    vars: *mut c_void, /* variables to substitute into jsonpath */
    getVar: JsonPathGetVarCallback, /* callback to extract a given variable
                        * from 'vars' */
    root: *mut JsonbValue,    /* for $ evaluation */
    current: *mut JsonbValue, /* for @ evaluation */
    baseObject: JsonBaseObjectInfo, /* "base object" for .keyvalue()
                               * evaluation */
    lastGeneratedObjectId: c_int, /* "id" counter for .keyvalue()
                                   * evaluation */
    innermostArraySize: c_int, /* for LAST array index evaluation */
    laxMode: bool,             /* true for "lax" mode, false for "strict"
                                * mode */
    ignoreStructuralErrors: bool, /* with "true" structural errors such
                                   * as absence of required json item or
                                   * unexpected json item type are
                                   * ignored */
    throwErrors: bool, /* with "false" all suppressible errors are
                        * suppressed */
    useTz: bool,
}

/* Context for LIKE_REGEX execution. */
#[repr(C)]
struct JsonLikeRegexContext {
    regex: *mut text,
    cflags: c_int,
}

/*
 * Result of jsonpath predicate evaluation
 *
 * A C enum whose values are all nonnegative: its type is unsigned int, as
 * the compilers Postgres supports choose.
 */
type JsonPathBool = c_uint;
const jpbFalse: JsonPathBool = 0;
const jpbTrue: JsonPathBool = 1;
const jpbUnknown: JsonPathBool = 2;

/*
 * Result of jsonpath expression evaluation
 *
 * Unsigned int, as JsonPathBool.
 */
type JsonPathExecResult = c_uint;
const jperOk: JsonPathExecResult = 0;
const jperNotFound: JsonPathExecResult = 1;
const jperError: JsonPathExecResult = 2;

/* #define jperIsError(jper) ((jper) == jperError) */
#[inline(always)]
fn jperIsError(jper: JsonPathExecResult) -> bool {
    jper == jperError
}

/*
 * List (or really array) of JsonbValues.  This is the output representation
 * of jsonpath evaluation.
 *
 * The initial or "base" chunk of a list is typically a local variable in
 * a calling function.  If we need more entries than will fit in the base
 * chunk, we palloc more chunks.  For notational simplicity, those are also
 * treated as being of type JsonValueList, although they will have items[]
 * arrays that are larger than BASE_JVL_ITEMS.
 *
 * Callers *must* initialize the base chunk with JsonValueListInit().
 * Typically they should free any extra chunks when done, using
 * JsonValueListClear(), although some top-level functions skip that
 * on the assumption that the caller's context will be reset soon.
 *
 * Note that most types of JsonbValue include pointers to external data, which
 * will not be managed by the JsonValueList functions.  We expect that such
 * data is part of the input to the jsonpath operation, and the caller will
 * see to it that it holds still for the duration of the operation.
 *
 * Most lists are short, though some can be quite long.  So we set
 * BASE_JVL_ITEMS small to conserve stack space, but grow the extra
 * chunks aggressively.
 */
const BASE_JVL_ITEMS: c_int = 2; /* number of items a base chunk holds */
const MIN_EXTRA_JVL_ITEMS: c_int = 16; /* min number of items an extra chunk holds */

/*
 * An extra chunk is allocated with a longer items[] than the base chunk's
 * BASE_JVL_ITEMS: address items[i] through a pointer to the array's first
 * element, (&raw mut (*jvl).items).cast::<JsonbValue>(), never by indexing
 * the Rust array.
 */
#[repr(C)]
struct JsonValueList {
    nitems: c_int,            /* number of items stored in this chunk */
    maxitems: c_int,          /* allocated length of items[] */
    next: *mut JsonValueList, /* => next chunk, if any */
    last: *mut JsonValueList, /* => last chunk (only valid in base chunk) */
    items: [JsonbValue; BASE_JVL_ITEMS as usize],
}

/* State data for iterating through a JsonValueList */
#[repr(C)]
struct JsonValueListIterator {
    chunk: *mut JsonValueList, /* current chunk of list */
    nextitem: c_int,           /* index of next value to return in chunk */
}

/* Structures for JSON_TABLE execution  */

/*
 * Struct holding the result of jsonpath evaluation, to be used as source row
 * for JsonTableGetValue() which in turn computes the values of individual
 * JSON_TABLE columns.
 */
#[repr(C)]
#[derive(Clone, Copy)]
struct JsonTablePlanRowSource {
    value: Datum,
    isnull: bool,
}

/*
 * State of evaluation of row pattern derived by applying jsonpath given in
 * a JsonTablePlan to an input document given in the parent TableFunc.
 */
#[repr(C)]
struct JsonTablePlanState {
    /* Original plan */
    plan: *mut JsonTablePlan,

    /* The following fields are only valid for JsonTablePathScan plans */

    /* jsonpath to evaluate against the input doc to get the row pattern */
    path: *mut JsonPath,

    /*
     * Memory context to use when evaluating the row pattern from the jsonpath
     */
    mcxt: MemoryContext,

    /* PASSING arguments passed to jsonpath executor */
    args: *mut List,

    /* List and iterator of jsonpath result values */
    found: JsonValueList,
    iter: JsonValueListIterator,

    /* Currently selected row for JsonTableGetValue() to use */
    current: JsonTablePlanRowSource,

    /* Counter for ORDINAL columns */
    ordinal: c_int,

    /* Nested plan, if any */
    nested: *mut JsonTablePlanState,

    /* Left sibling, if any */
    left: *mut JsonTablePlanState,

    /* Right sibling, if any */
    right: *mut JsonTablePlanState,

    /* Parent plan, if this is a nested plan */
    parent: *mut JsonTablePlanState,
}

/* Random number to identify JsonTableExecContext for sanity checking */
const JSON_TABLE_EXEC_CONTEXT_MAGIC: c_int = 418352867;

#[repr(C)]
struct JsonTableExecContext {
    magic: c_int,

    /* State of the plan providing a row evaluated from "root" jsonpath */
    rootplanstate: *mut JsonTablePlanState,

    /*
     * Per-column JsonTablePlanStates for all columns including the nested
     * ones.
     */
    colplanstates: *mut *mut JsonTablePlanState,
}

/*
 * Layouts of the structs above, measured from the C (jsonpath_exec.c
 * compiled against this tree's headers, on 64-bit arm64 macOS; x86-64 Linux
 * lays them out the same).
 */
#[cfg(target_pointer_width = "64")]
const _: () = {
    use core::mem::{offset_of, size_of};

    assert!(size_of::<JsonbValue>() == 32);
    assert!(size_of::<JsonPathItem>() == 40);

    assert!(size_of::<JsonBaseObjectInfo>() == 16);
    assert!(offset_of!(JsonBaseObjectInfo, jbc) == 0);
    assert!(offset_of!(JsonBaseObjectInfo, id) == 8);

    assert!(size_of::<JsonPathExecContext>() == 64);
    assert!(offset_of!(JsonPathExecContext, vars) == 0);
    assert!(offset_of!(JsonPathExecContext, getVar) == 8);
    assert!(offset_of!(JsonPathExecContext, root) == 16);
    assert!(offset_of!(JsonPathExecContext, current) == 24);
    assert!(offset_of!(JsonPathExecContext, baseObject) == 32);
    assert!(offset_of!(JsonPathExecContext, lastGeneratedObjectId) == 48);
    assert!(offset_of!(JsonPathExecContext, innermostArraySize) == 52);
    assert!(offset_of!(JsonPathExecContext, laxMode) == 56);
    assert!(offset_of!(JsonPathExecContext, ignoreStructuralErrors) == 57);
    assert!(offset_of!(JsonPathExecContext, throwErrors) == 58);
    assert!(offset_of!(JsonPathExecContext, useTz) == 59);

    assert!(size_of::<JsonLikeRegexContext>() == 16);
    assert!(offset_of!(JsonLikeRegexContext, regex) == 0);
    assert!(offset_of!(JsonLikeRegexContext, cflags) == 8);

    assert!(size_of::<JsonValueList>() == 88);
    assert!(offset_of!(JsonValueList, nitems) == 0);
    assert!(offset_of!(JsonValueList, maxitems) == 4);
    assert!(offset_of!(JsonValueList, next) == 8);
    assert!(offset_of!(JsonValueList, last) == 16);
    assert!(offset_of!(JsonValueList, items) == 24);

    assert!(size_of::<JsonValueListIterator>() == 16);
    assert!(offset_of!(JsonValueListIterator, chunk) == 0);
    assert!(offset_of!(JsonValueListIterator, nextitem) == 8);

    assert!(size_of::<JsonTablePlanRowSource>() == 16);
    assert!(offset_of!(JsonTablePlanRowSource, value) == 0);
    assert!(offset_of!(JsonTablePlanRowSource, isnull) == 8);

    assert!(size_of::<JsonTablePlanState>() == 192);
    assert!(offset_of!(JsonTablePlanState, plan) == 0);
    assert!(offset_of!(JsonTablePlanState, path) == 8);
    assert!(offset_of!(JsonTablePlanState, mcxt) == 16);
    assert!(offset_of!(JsonTablePlanState, args) == 24);
    assert!(offset_of!(JsonTablePlanState, found) == 32);
    assert!(offset_of!(JsonTablePlanState, iter) == 120);
    assert!(offset_of!(JsonTablePlanState, current) == 136);
    assert!(offset_of!(JsonTablePlanState, ordinal) == 152);
    assert!(offset_of!(JsonTablePlanState, nested) == 160);
    assert!(offset_of!(JsonTablePlanState, left) == 168);
    assert!(offset_of!(JsonTablePlanState, right) == 176);
    assert!(offset_of!(JsonTablePlanState, parent) == 184);

    assert!(size_of::<JsonTableExecContext>() == 24);
    assert!(offset_of!(JsonTableExecContext, magic) == 0);
    assert!(offset_of!(JsonTableExecContext, rootplanstate) == 8);
    assert!(offset_of!(JsonTableExecContext, colplanstates) == 16);
};

/* strict/lax flags is decomposed into four [un]wrap/error flags */

/* #define jspStrictAbsenceOfErrors(cxt) (!(cxt)->laxMode) */
#[inline(always)]
unsafe fn jspStrictAbsenceOfErrors(cxt: *const JsonPathExecContext) -> bool {
    !(*cxt).laxMode
}

/* #define jspAutoUnwrap(cxt) ((cxt)->laxMode) */
#[inline(always)]
unsafe fn jspAutoUnwrap(cxt: *const JsonPathExecContext) -> bool {
    (*cxt).laxMode
}

/* #define jspAutoWrap(cxt) ((cxt)->laxMode) */
#[inline(always)]
unsafe fn jspAutoWrap(cxt: *const JsonPathExecContext) -> bool {
    (*cxt).laxMode
}

/* #define jspIgnoreStructuralErrors(cxt) ((cxt)->ignoreStructuralErrors) */
#[inline(always)]
unsafe fn jspIgnoreStructuralErrors(cxt: *const JsonPathExecContext) -> bool {
    (*cxt).ignoreStructuralErrors
}

/* #define jspThrowErrors(cxt) ((cxt)->throwErrors) */
#[inline(always)]
unsafe fn jspThrowErrors(cxt: *const JsonPathExecContext) -> bool {
    (*cxt).throwErrors
}

/*
 * Convenience macro: return or throw error depending on context
 *
 * #define RETURN_ERROR(throw_error) \
 * do { \
 *     if (jspThrowErrors(cxt)) \
 *         throw_error; \
 *     else \
 *         return jperError; \
 * } while (0)
 *
 * It changes control flow, so it is a macro here too.  The C macro reads
 * the enclosing function's "cxt"; this one is given it.  throw_error is
 * evaluated only when errors are thrown, and the return leaves the
 * function that uses the macro.
 */
macro_rules! RETURN_ERROR {
    ($cxt:expr, $throw_error:expr) => {
        if jspThrowErrors($cxt) {
            $throw_error;
        } else {
            return jperError;
        }
    };
}

type JsonPathPredicateCallback = Option<
    unsafe extern "C" fn(
        jsp: *mut JsonPathItem,
        larg: *mut JsonbValue,
        rarg: *mut JsonbValue,
        param: *mut c_void,
    ) -> JsonPathBool,
>;
type BinaryArithmFunc =
    Option<unsafe extern "C" fn(num1: Numeric, num2: Numeric, escontext: *mut Node) -> Numeric>;

/*
 * The C declares every static function of the file here, before the
 * definitions.  Rust needs no forward declarations.
 */

#[unsafe(no_mangle)]
pub static JsonbTableRoutine: TableFuncRoutine = TableFuncRoutine {
    InitOpaque: Some(JsonTableInitOpaque),
    SetDocument: Some(JsonTableSetDocument),
    SetNamespace: None,
    SetRowFilter: None,
    SetColumnFilter: None,
    FetchRow: Some(JsonTableFetchRow),
    GetValue: Some(JsonTableGetValue),
    DestroyOpaque: Some(JsonTableDestroyOpaque),
};

/*
 * jsonpath.h declares `extern PGDLLIMPORT const TableFuncRoutine
 * JsonbTableRoutine;`.  The export must have the type bindgen gives that
 * declaration.
 */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*const TableFuncRoutine; 2] = [
            &raw const pg_sys::JsonbTableRoutine,
            &raw const JsonbTableRoutine,
        ];
    }
};

/****************** User interface to JsonPath executor ********************/

/*
 * jsonb_path_exists
 *		Returns true if jsonpath returns at least one item for the specified
 *		jsonb value.  This function and jsonb_path_match() are used to
 *		implement @? and @@ operators, which in turn are intended to have an
 *		index support.  Thus, it's desirable to make it easier to achieve
 *		consistency between index scan results and sequential scan results.
 *		So, we throw as few errors as possible.  Regarding this function,
 *		such behavior also matches behavior of JSON_EXISTS() clause of
 *		SQL/JSON.  Regarding jsonb_path_match(), this function doesn't have
 *		an analogy in SQL/JSON, so we define its behavior on our own.
 */
unsafe fn jsonb_path_exists_internal(fcinfo: FunctionCallInfo, tz: bool) -> Datum {
    let jb: *mut Jsonb = PG_GETARG_JSONB_P(fcinfo, 0);
    let jp: *mut JsonPath = PG_GETARG_JSONPATH_P(fcinfo, 1);
    let res: JsonPathExecResult;
    let mut vars: *mut Jsonb = null_mut();
    let mut silent: bool = true;

    if PG_NARGS(fcinfo) == 4 {
        vars = PG_GETARG_JSONB_P(fcinfo, 2);
        silent = PG_GETARG_BOOL(fcinfo, 3);
    }

    res = executeJsonPath(
        jp,
        vars as *mut c_void,
        Some(getJsonPathVariableFromJsonb),
        Some(countVariablesFromJsonb),
        jb,
        !silent,
        null_mut(),
        tz,
    );

    PG_FREE_IF_COPY(fcinfo, jb, 0);
    PG_FREE_IF_COPY(fcinfo, jp, 1);

    if jperIsError(res) {
        PG_RETURN_NULL!(fcinfo);
    }

    BoolGetDatum(res == jperOk)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonb_path_exists(fcinfo: FunctionCallInfo) -> Datum {
    jsonb_path_exists_internal(fcinfo, false)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonb_path_exists_tz(fcinfo: FunctionCallInfo) -> Datum {
    jsonb_path_exists_internal(fcinfo, true)
}

/*
 * jsonb_path_exists_opr
 *		Implementation of operator "jsonb @? jsonpath" (2-argument version of
 *		jsonb_path_exists()).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonb_path_exists_opr(fcinfo: FunctionCallInfo) -> Datum {
    /* just call the other one -- it can handle both cases */
    jsonb_path_exists_internal(fcinfo, false)
}

/*
 * jsonb_path_match
 *		Returns jsonpath predicate result item for the specified jsonb value.
 *		See jsonb_path_exists() comment for details regarding error handling.
 */
unsafe fn jsonb_path_match_internal(fcinfo: FunctionCallInfo, tz: bool) -> Datum {
    pg_func!(jsonb_path_match_internal);
    let jb: *mut Jsonb = PG_GETARG_JSONB_P(fcinfo, 0);
    let jp: *mut JsonPath = PG_GETARG_JSONPATH_P(fcinfo, 1);
    let mut vars: *mut Jsonb = null_mut();
    let mut silent: bool = true;
    let mut found: JsonValueList = zeroed(); /* uninitialized in the C */

    if PG_NARGS(fcinfo) == 4 {
        vars = PG_GETARG_JSONB_P(fcinfo, 2);
        silent = PG_GETARG_BOOL(fcinfo, 3);
    }

    JsonValueListInit(&raw mut found);

    let _ = executeJsonPath(
        jp,
        vars as *mut c_void,
        Some(getJsonPathVariableFromJsonb),
        Some(countVariablesFromJsonb),
        jb,
        !silent,
        &raw mut found,
        tz,
    );

    PG_FREE_IF_COPY(fcinfo, jb, 0);
    PG_FREE_IF_COPY(fcinfo, jp, 1);

    if JsonValueListIsSingleton(&raw const found) {
        let jbv: *mut JsonbValue = JsonValueListHead(&raw mut found);

        if (*jbv).type_ == jbvBool {
            return BoolGetDatum((*jbv).val.boolean);
        }

        if (*jbv).type_ == jbvNull {
            PG_RETURN_NULL!(fcinfo);
        }
    }

    if !silent {
        ereport!(
            ERROR,
            errcode(ERRCODE_SINGLETON_SQL_JSON_ITEM_REQUIRED),
            errmsg!("single boolean result is expected")
        );
    }

    PG_RETURN_NULL!(fcinfo);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonb_path_match(fcinfo: FunctionCallInfo) -> Datum {
    jsonb_path_match_internal(fcinfo, false)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonb_path_match_tz(fcinfo: FunctionCallInfo) -> Datum {
    jsonb_path_match_internal(fcinfo, true)
}

/*
 * jsonb_path_match_opr
 *		Implementation of operator "jsonb @@ jsonpath" (2-argument version of
 *		jsonb_path_match()).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonb_path_match_opr(fcinfo: FunctionCallInfo) -> Datum {
    /* just call the other one -- it can handle both cases */
    jsonb_path_match_internal(fcinfo, false)
}

/*
 * jsonb_path_query
 *		Executes jsonpath for given jsonb document and returns result as
 *		rowset.
 */
unsafe fn jsonb_path_query_internal(fcinfo: FunctionCallInfo, tz: bool) -> Datum {
    let mut funcctx: *mut FuncCallContext;
    let mut iter: *mut JsonValueListIterator;
    let v: *mut JsonbValue;

    if SRF_IS_FIRSTCALL(fcinfo) {
        let jp: *mut JsonPath;
        let jb: *mut Jsonb;
        let vars: *mut Jsonb;
        let silent: bool;
        let oldcontext: MemoryContext;
        let found: *mut JsonValueList;

        funcctx = SRF_FIRSTCALL_INIT(fcinfo);
        oldcontext = MemoryContextSwitchTo((*funcctx).multi_call_memory_ctx);

        jb = PG_GETARG_JSONB_P_COPY(fcinfo, 0);
        jp = PG_GETARG_JSONPATH_P_COPY(fcinfo, 1);
        vars = PG_GETARG_JSONB_P_COPY(fcinfo, 2);
        silent = PG_GETARG_BOOL(fcinfo, 3);

        found = palloc_object::<JsonValueList>();
        JsonValueListInit(found);

        let _ = executeJsonPath(
            jp,
            vars as *mut c_void,
            Some(getJsonPathVariableFromJsonb),
            Some(countVariablesFromJsonb),
            jb,
            !silent,
            found,
            tz,
        );

        iter = palloc_object::<JsonValueListIterator>();
        JsonValueListInitIterator(found, iter);

        (*funcctx).user_fctx = iter as *mut c_void;

        MemoryContextSwitchTo(oldcontext);
    }

    funcctx = SRF_PERCALL_SETUP(fcinfo);
    iter = (*funcctx).user_fctx as *mut JsonValueListIterator;

    v = JsonValueListNext(iter);

    if v.is_null() {
        SRF_RETURN_DONE!(fcinfo, funcctx);
    }

    SRF_RETURN_NEXT!(fcinfo, funcctx, JsonbPGetDatum(JsonbValueToJsonb(v)));
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonb_path_query(fcinfo: FunctionCallInfo) -> Datum {
    jsonb_path_query_internal(fcinfo, false)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonb_path_query_tz(fcinfo: FunctionCallInfo) -> Datum {
    jsonb_path_query_internal(fcinfo, true)
}

/*
 * jsonb_path_query_array
 *		Executes jsonpath for given jsonb document and returns result as
 *		jsonb array.
 */
unsafe fn jsonb_path_query_array_internal(fcinfo: FunctionCallInfo, tz: bool) -> Datum {
    let jb: *mut Jsonb = PG_GETARG_JSONB_P(fcinfo, 0);
    let jp: *mut JsonPath = PG_GETARG_JSONPATH_P(fcinfo, 1);
    let vars: *mut Jsonb = PG_GETARG_JSONB_P(fcinfo, 2);
    let silent: bool = PG_GETARG_BOOL(fcinfo, 3);
    let mut found: JsonValueList = zeroed(); /* uninitialized in the C */

    JsonValueListInit(&raw mut found);

    let _ = executeJsonPath(
        jp,
        vars as *mut c_void,
        Some(getJsonPathVariableFromJsonb),
        Some(countVariablesFromJsonb),
        jb,
        !silent,
        &raw mut found,
        tz,
    );

    JsonbPGetDatum(JsonbValueToJsonb(wrapItemsInArray(&raw mut found)))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonb_path_query_array(fcinfo: FunctionCallInfo) -> Datum {
    jsonb_path_query_array_internal(fcinfo, false)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonb_path_query_array_tz(fcinfo: FunctionCallInfo) -> Datum {
    jsonb_path_query_array_internal(fcinfo, true)
}

/*
 * jsonb_path_query_first
 *		Executes jsonpath for given jsonb document and returns first result
 *		item.  If there are no items, NULL returned.
 */
unsafe fn jsonb_path_query_first_internal(fcinfo: FunctionCallInfo, tz: bool) -> Datum {
    let jb: *mut Jsonb = PG_GETARG_JSONB_P(fcinfo, 0);
    let jp: *mut JsonPath = PG_GETARG_JSONPATH_P(fcinfo, 1);
    let vars: *mut Jsonb = PG_GETARG_JSONB_P(fcinfo, 2);
    let silent: bool = PG_GETARG_BOOL(fcinfo, 3);
    let mut found: JsonValueList = zeroed(); /* uninitialized in the C */

    JsonValueListInit(&raw mut found);

    let _ = executeJsonPath(
        jp,
        vars as *mut c_void,
        Some(getJsonPathVariableFromJsonb),
        Some(countVariablesFromJsonb),
        jb,
        !silent,
        &raw mut found,
        tz,
    );

    if !JsonValueListIsEmpty(&raw const found) {
        JsonbPGetDatum(JsonbValueToJsonb(JsonValueListHead(&raw mut found)))
    } else {
        PG_RETURN_NULL!(fcinfo);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonb_path_query_first(fcinfo: FunctionCallInfo) -> Datum {
    jsonb_path_query_first_internal(fcinfo, false)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonb_path_query_first_tz(fcinfo: FunctionCallInfo) -> Datum {
    jsonb_path_query_first_internal(fcinfo, true)
}

/********************Execute functions for JsonPath**************************/

/*
 * Interface to jsonpath executor
 *
 * 'path' - jsonpath to be executed
 * 'vars' - variables to be substituted to jsonpath
 * 'getVar' - callback used by getJsonPathVariable() to extract variables from
 *		'vars'
 * 'countVars' - callback to count the number of jsonpath variables in 'vars'
 * 'json' - target document for jsonpath evaluation
 * 'throwErrors' - whether we should throw suppressible errors
 * 'result' - list to store result items into
 *
 * Returns an error if a recoverable error happens during processing, or NULL
 * on no error.
 *
 * Note, jsonb and jsonpath values should be available and untoasted during
 * work because JsonPathItem, JsonbValue and result item could have pointers
 * into input values.  If caller needs to just check if document matches
 * jsonpath, then it doesn't provide a result arg.  In this case executor
 * works till first positive result and does not check the rest if possible.
 * In other case it tries to find all the satisfied result items.
 */
#[allow(clippy::too_many_arguments)] /* the C's signature */
unsafe fn executeJsonPath(
    path: *mut JsonPath,
    vars: *mut c_void,
    getVar: JsonPathGetVarCallback,
    countVars: JsonPathCountVarsCallback,
    json: *mut Jsonb,
    throwErrors: bool,
    result: *mut JsonValueList,
    useTz: bool,
) -> JsonPathExecResult {
    let mut cxt: JsonPathExecContext = zeroed(); /* uninitialized in the C */
    let res: JsonPathExecResult;
    let mut jsp: JsonPathItem = zeroed(); /* uninitialized in the C */
    let mut jbv: JsonbValue = zeroed(); /* uninitialized in the C */

    jspInit(&raw mut jsp, path);

    if !JsonbExtractScalar(&raw mut (*json).root, &raw mut jbv) {
        JsonbInitBinary(&raw mut jbv, json);
    }

    cxt.vars = vars;
    cxt.getVar = getVar;
    cxt.laxMode = ((*path).header & JSONPATH_LAX) != 0;
    cxt.ignoreStructuralErrors = cxt.laxMode;
    cxt.root = &raw mut jbv;
    cxt.current = &raw mut jbv;
    cxt.baseObject.jbc = null_mut();
    cxt.baseObject.id = 0;
    /* 1 + number of base objects in vars */
    cxt.lastGeneratedObjectId = (1 as c_int).wrapping_add(countVars.unwrap_unchecked()(vars));
    cxt.innermostArraySize = -1;
    cxt.throwErrors = throwErrors;
    cxt.useTz = useTz;

    if jspStrictAbsenceOfErrors(&raw const cxt) && result.is_null() {
        /*
         * In strict mode we must get a complete list of values to check that
         * there are no errors at all.
         */
        let mut vals: JsonValueList = zeroed(); /* uninitialized in the C */
        let isempty: bool;

        JsonValueListInit(&raw mut vals);

        res = executeItem(&raw mut cxt, &raw mut jsp, &raw mut jbv, &raw mut vals);

        isempty = JsonValueListIsEmpty(&raw const vals);
        JsonValueListClear(&raw mut vals);

        if jperIsError(res) {
            return res;
        }

        return if isempty { jperNotFound } else { jperOk };
    }

    res = executeItem(&raw mut cxt, &raw mut jsp, &raw mut jbv, result);

    Assert!(!throwErrors || !jperIsError(res));

    res
}

/*
 * Execute jsonpath with automatic unwrapping of current item in lax mode.
 */
unsafe fn executeItem(
    cxt: *mut JsonPathExecContext,
    jsp: *mut JsonPathItem,
    jb: *mut JsonbValue,
    found: *mut JsonValueList,
) -> JsonPathExecResult {
    executeItemOptUnwrapTarget(cxt, jsp, jb, found, jspAutoUnwrap(cxt))
}

/*
 * Main jsonpath executor function: walks on jsonpath structure, finds
 * relevant parts of jsonb and evaluates expressions over them.
 * When 'unwrap' is true current SQL/JSON item is unwrapped if it is an array.
 *
 * A "break" out of the C's switch from inside a case is a break out of the
 * case's labelled block, 'case; the code after the switch is the final
 * "return res".
 */
#[allow(clippy::needless_bool_assign)] /* the C's if (ival == 0) bval = false; else bval = true; */
unsafe fn executeItemOptUnwrapTarget(
    cxt: *mut JsonPathExecContext,
    jsp: *mut JsonPathItem,
    mut jb: *mut JsonbValue,
    found: *mut JsonValueList,
    unwrap: bool,
) -> JsonPathExecResult {
    pg_func!(executeItemOptUnwrapTarget);
    let mut elem: JsonPathItem = zeroed(); /* uninitialized in the C */
    let mut res: JsonPathExecResult = jperNotFound;
    let baseObject: JsonBaseObjectInfo;

    check_stack_depth();
    CHECK_FOR_INTERRUPTS();

    match (*jsp).type_ {
        jpiNull | jpiBool | jpiNumeric | jpiString | jpiVariable => 'case: {
            let mut v: JsonbValue = zeroed(); /* uninitialized in the C */
            let hasNext: bool = jspGetNext(jsp, &raw mut elem);

            if !hasNext && found.is_null() && (*jsp).type_ != jpiVariable {
                /*
                 * Skip evaluation, but not for variables.  We must
                 * trigger an error for the missing variable.
                 */
                res = jperOk;
                break 'case;
            }

            baseObject = (*cxt).baseObject;
            getJsonPathItem(cxt, jsp, &raw mut v);

            res = executeNextItem(cxt, jsp, &raw mut elem, &raw mut v, found);
            (*cxt).baseObject = baseObject;
        }

        /* all boolean item types: */
        jpiAnd | jpiOr | jpiNot | jpiIsUnknown | jpiEqual | jpiNotEqual | jpiLess | jpiGreater
        | jpiLessOrEqual | jpiGreaterOrEqual | jpiExists | jpiStartsWith | jpiLikeRegex => {
            let st: JsonPathBool = executeBoolItem(cxt, jsp, jb, true);

            res = appendBoolResult(cxt, jsp, found, st);
        }

        jpiAdd => {
            return executeBinaryArithmExpr(cxt, jsp, jb, Some(numeric_add_safe), found);
        }

        jpiSub => {
            return executeBinaryArithmExpr(cxt, jsp, jb, Some(numeric_sub_safe), found);
        }

        jpiMul => {
            return executeBinaryArithmExpr(cxt, jsp, jb, Some(numeric_mul_safe), found);
        }

        jpiDiv => {
            return executeBinaryArithmExpr(cxt, jsp, jb, Some(numeric_div_safe), found);
        }

        jpiMod => {
            return executeBinaryArithmExpr(cxt, jsp, jb, Some(numeric_mod_safe), found);
        }

        jpiPlus => {
            return executeUnaryArithmExpr(cxt, jsp, jb, None, found);
        }

        jpiMinus => {
            return executeUnaryArithmExpr(cxt, jsp, jb, Some(numeric_uminus), found);
        }

        jpiAnyArray => {
            if JsonbType(jb) == jbvArray as c_int {
                let hasNext: bool = jspGetNext(jsp, &raw mut elem);

                res = executeItemUnwrapTargetArray(
                    cxt,
                    if hasNext { &raw mut elem } else { null_mut() },
                    jb,
                    found,
                    jspAutoUnwrap(cxt),
                );
            } else if jspAutoWrap(cxt) {
                res = executeNextItem(cxt, jsp, null_mut(), jb, found);
            } else if !jspIgnoreStructuralErrors(cxt) {
                RETURN_ERROR!(
                    cxt,
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_SQL_JSON_ARRAY_NOT_FOUND),
                        errmsg!("jsonpath wildcard array accessor can only be applied to an array")
                    )
                );
            }
        }

        jpiAnyKey => {
            if JsonbType(jb) == jbvObject as c_int {
                let hasNext: bool = jspGetNext(jsp, &raw mut elem);

                if (*jb).type_ != jbvBinary {
                    elog!(ERROR, "invalid jsonb object type: %d", (*jb).type_ as c_int);
                }

                return executeAnyItem(
                    cxt,
                    if hasNext { &raw mut elem } else { null_mut() },
                    (*jb).val.binary.data,
                    found,
                    1,
                    1,
                    1,
                    false,
                    jspAutoUnwrap(cxt),
                );
            } else if unwrap && JsonbType(jb) == jbvArray as c_int {
                return executeItemUnwrapTargetArray(cxt, jsp, jb, found, false);
            } else if !jspIgnoreStructuralErrors(cxt) {
                Assert!(!found.is_null());
                RETURN_ERROR!(
                    cxt,
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_SQL_JSON_OBJECT_NOT_FOUND),
                        errmsg!(
                            "jsonpath wildcard member accessor can only be applied to an object"
                        )
                    )
                );
            }
        }

        jpiIndexArray => {
            if JsonbType(jb) == jbvArray as c_int || jspAutoWrap(cxt) {
                let innermostArraySize: c_int = (*cxt).innermostArraySize;
                let mut i: c_int;
                let mut size: c_int = JsonbArraySize(jb);
                let singleton: bool = size < 0;
                let hasNext: bool = jspGetNext(jsp, &raw mut elem);

                if singleton {
                    size = 1;
                }

                (*cxt).innermostArraySize = size; /* for LAST evaluation */

                i = 0;
                while i < (*jsp).content.array.nelems {
                    let mut from: JsonPathItem = zeroed(); /* uninitialized in the C */
                    let mut to: JsonPathItem = zeroed(); /* uninitialized in the C */
                    let mut index: int32;
                    let mut index_from: int32 = 0; /* uninitialized in the C */
                    let mut index_to: int32 = 0; /* uninitialized in the C */
                    let range: bool = jspGetArraySubscript(jsp, &raw mut from, &raw mut to, i);

                    res = getArrayIndex(cxt, &raw mut from, jb, &raw mut index_from);

                    if jperIsError(res) {
                        break;
                    }

                    if range {
                        res = getArrayIndex(cxt, &raw mut to, jb, &raw mut index_to);

                        if jperIsError(res) {
                            break;
                        }
                    } else {
                        index_to = index_from;
                    }

                    if !jspIgnoreStructuralErrors(cxt)
                        && (index_from < 0 || index_from > index_to || index_to >= size)
                    {
                        RETURN_ERROR!(
                            cxt,
                            ereport!(
                                ERROR,
                                errcode(ERRCODE_INVALID_SQL_JSON_SUBSCRIPT),
                                errmsg!("jsonpath array subscript is out of bounds")
                            )
                        );
                    }

                    if index_from < 0 {
                        index_from = 0;
                    }

                    if index_to >= size {
                        index_to = size - 1;
                    }

                    res = jperNotFound;

                    /* index <= index_to < size, so index++ cannot overflow */
                    index = index_from;
                    while index <= index_to {
                        let v: *mut JsonbValue;

                        if singleton {
                            v = jb;
                        } else {
                            v = getIthJsonbValueFromContainer(
                                (*jb).val.binary.data,
                                index as uint32,
                            );

                            if v.is_null() {
                                index += 1;
                                continue;
                            }
                        }

                        if !hasNext && found.is_null() {
                            return jperOk;
                        }

                        res = executeNextItem(cxt, jsp, &raw mut elem, v, found);

                        if jperIsError(res) {
                            break;
                        }

                        if res == jperOk && found.is_null() {
                            break;
                        }
                        index += 1;
                    }

                    if jperIsError(res) {
                        break;
                    }

                    if res == jperOk && found.is_null() {
                        break;
                    }
                    i += 1;
                }

                (*cxt).innermostArraySize = innermostArraySize;
            } else if !jspIgnoreStructuralErrors(cxt) {
                RETURN_ERROR!(
                    cxt,
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_SQL_JSON_ARRAY_NOT_FOUND),
                        errmsg!("jsonpath array accessor can only be applied to an array")
                    )
                );
            }
        }

        jpiAny => 'case: {
            let hasNext: bool = jspGetNext(jsp, &raw mut elem);

            /* first try without any intermediate steps */
            if (*jsp).content.anybounds.first == 0 {
                let savedIgnoreStructuralErrors: bool;

                savedIgnoreStructuralErrors = (*cxt).ignoreStructuralErrors;
                (*cxt).ignoreStructuralErrors = true;
                res = executeNextItem(cxt, jsp, &raw mut elem, jb, found);
                (*cxt).ignoreStructuralErrors = savedIgnoreStructuralErrors;

                if res == jperOk && found.is_null() {
                    break 'case;
                }
            }

            if (*jb).type_ == jbvBinary {
                res = executeAnyItem(
                    cxt,
                    if hasNext { &raw mut elem } else { null_mut() },
                    (*jb).val.binary.data,
                    found,
                    1,
                    (*jsp).content.anybounds.first,
                    (*jsp).content.anybounds.last,
                    true,
                    jspAutoUnwrap(cxt),
                );
            }
        }

        jpiKey => {
            if JsonbType(jb) == jbvObject as c_int {
                let v: *mut JsonbValue;
                let mut key: JsonbValue = zeroed(); /* uninitialized in the C */

                key.type_ = jbvString;
                key.val.string.val = jspGetString(jsp, &raw mut key.val.string.len);

                v = findJsonbValueFromContainer(
                    (*jb).val.binary.data,
                    JB_FOBJECT as uint32,
                    &raw mut key,
                );

                if !v.is_null() {
                    res = executeNextItem(cxt, jsp, null_mut(), v, found);
                    pfree(v as *mut c_void);
                } else if !jspIgnoreStructuralErrors(cxt) {
                    Assert!(!found.is_null());

                    if !jspThrowErrors(cxt) {
                        return jperError;
                    }

                    ereport!(
                        ERROR,
                        errcode(ERRCODE_SQL_JSON_MEMBER_NOT_FOUND),
                        errmsg!(
                            "JSON object does not contain key \"%s\"",
                            pnstrdup(key.val.string.val, key.val.string.len as Size)
                        )
                    );
                }
            } else if unwrap && JsonbType(jb) == jbvArray as c_int {
                return executeItemUnwrapTargetArray(cxt, jsp, jb, found, false);
            } else if !jspIgnoreStructuralErrors(cxt) {
                Assert!(!found.is_null());
                RETURN_ERROR!(
                    cxt,
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_SQL_JSON_MEMBER_NOT_FOUND),
                        errmsg!("jsonpath member accessor can only be applied to an object")
                    )
                );
            }
        }

        jpiCurrent => {
            res = executeNextItem(cxt, jsp, null_mut(), (*cxt).current, found);
        }

        jpiRoot => {
            jb = (*cxt).root;
            baseObject = setBaseObject(cxt, jb, 0);
            res = executeNextItem(cxt, jsp, null_mut(), jb, found);
            (*cxt).baseObject = baseObject;
        }

        jpiFilter => {
            let st: JsonPathBool;

            if unwrap && JsonbType(jb) == jbvArray as c_int {
                return executeItemUnwrapTargetArray(cxt, jsp, jb, found, false);
            }

            jspGetArg(jsp, &raw mut elem);
            st = executeNestedBoolItem(cxt, &raw mut elem, jb);
            if st != jpbTrue {
                res = jperNotFound;
            } else {
                res = executeNextItem(cxt, jsp, null_mut(), jb, found);
            }
        }

        jpiType => {
            let mut jbv: JsonbValue = zeroed(); /* uninitialized in the C */

            jbv.type_ = jbvString;
            jbv.val.string.val = pstrdup(JsonbTypeName(jb));
            jbv.val.string.len = strlen(jbv.val.string.val) as c_int;

            res = executeNextItem(cxt, jsp, null_mut(), &raw mut jbv, found);
        }

        jpiSize => 'case: {
            let mut size: c_int = JsonbArraySize(jb);
            let mut jbv: JsonbValue = zeroed(); /* uninitialized in the C */

            if size < 0 {
                if !jspAutoWrap(cxt) {
                    if !jspIgnoreStructuralErrors(cxt) {
                        RETURN_ERROR!(
                            cxt,
                            ereport!(
                                ERROR,
                                errcode(ERRCODE_SQL_JSON_ARRAY_NOT_FOUND),
                                errmsg!(
                                    "jsonpath item method .%s() can only be applied to an array",
                                    jspOperationName((*jsp).type_)
                                )
                            )
                        );
                    }
                    break 'case;
                }

                size = 1;
            }

            jbv.type_ = jbvNumeric;
            jbv.val.numeric = int64_to_numeric(size as int64);

            res = executeNextItem(cxt, jsp, null_mut(), &raw mut jbv, found);
        }

        jpiAbs => {
            return executeNumericItemMethod(cxt, jsp, jb, unwrap, Some(numeric_abs), found);
        }

        jpiFloor => {
            return executeNumericItemMethod(cxt, jsp, jb, unwrap, Some(numeric_floor), found);
        }

        jpiCeiling => {
            return executeNumericItemMethod(cxt, jsp, jb, unwrap, Some(numeric_ceil), found);
        }

        jpiDouble => {
            let mut jbv: JsonbValue = zeroed(); /* uninitialized in the C */

            if unwrap && JsonbType(jb) == jbvArray as c_int {
                return executeItemUnwrapTargetArray(cxt, jsp, jb, found, false);
            }

            if (*jb).type_ == jbvNumeric {
                let tmp: *mut c_char = DatumGetCString(DirectFunctionCall1(
                    numeric_out,
                    NumericGetDatum((*jb).val.numeric),
                ));
                let val: c_double;
                /* {T_ErrorSaveContext}: the other members are zero-initialized */
                let mut escontext: ErrorSaveContext = ErrorSaveContext {
                    type_: T_ErrorSaveContext,
                    error_occurred: false,
                    details_wanted: false,
                    error_data: null_mut(),
                };

                val = float8in_internal(
                    tmp,
                    null_mut(),
                    c"double precision".as_ptr(),
                    tmp,
                    &raw mut escontext as *mut Node,
                );

                if escontext.error_occurred {
                    RETURN_ERROR!(
                        cxt,
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_NON_NUMERIC_SQL_JSON_ITEM),
                            errmsg!(
                                "argument \"%s\" of jsonpath item method .%s() is invalid for type %s",
                                tmp,
                                jspOperationName((*jsp).type_),
                                c"double precision"
                            )
                        )
                    );
                }
                if isinf(val) != 0 || isnan(val) != 0 {
                    RETURN_ERROR!(
                        cxt,
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_NON_NUMERIC_SQL_JSON_ITEM),
                            errmsg!(
                                "NaN or Infinity is not allowed for jsonpath item method .%s()",
                                jspOperationName((*jsp).type_)
                            )
                        )
                    );
                }
                res = jperOk;
            } else if (*jb).type_ == jbvString {
                /* cast string as double */
                let val: c_double;
                let tmp: *mut c_char = pnstrdup((*jb).val.string.val, (*jb).val.string.len as Size);
                /* {T_ErrorSaveContext}: the other members are zero-initialized */
                let mut escontext: ErrorSaveContext = ErrorSaveContext {
                    type_: T_ErrorSaveContext,
                    error_occurred: false,
                    details_wanted: false,
                    error_data: null_mut(),
                };

                val = float8in_internal(
                    tmp,
                    null_mut(),
                    c"double precision".as_ptr(),
                    tmp,
                    &raw mut escontext as *mut Node,
                );

                if escontext.error_occurred {
                    RETURN_ERROR!(
                        cxt,
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_NON_NUMERIC_SQL_JSON_ITEM),
                            errmsg!(
                                "argument \"%s\" of jsonpath item method .%s() is invalid for type %s",
                                tmp,
                                jspOperationName((*jsp).type_),
                                c"double precision"
                            )
                        )
                    );
                }
                if isinf(val) != 0 || isnan(val) != 0 {
                    RETURN_ERROR!(
                        cxt,
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_NON_NUMERIC_SQL_JSON_ITEM),
                            errmsg!(
                                "NaN or Infinity is not allowed for jsonpath item method .%s()",
                                jspOperationName((*jsp).type_)
                            )
                        )
                    );
                }

                jb = &raw mut jbv;
                (*jb).type_ = jbvNumeric;
                (*jb).val.numeric =
                    DatumGetNumeric(DirectFunctionCall1(float8_numeric, Float8GetDatum(val)));
                res = jperOk;
            }

            if res == jperNotFound {
                RETURN_ERROR!(
                    cxt,
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_NON_NUMERIC_SQL_JSON_ITEM),
                        errmsg!(
                            "jsonpath item method .%s() can only be applied to a string or numeric value",
                            jspOperationName((*jsp).type_)
                        )
                    )
                );
            }

            res = executeNextItem(cxt, jsp, null_mut(), jb, found);
        }

        jpiDatetime | jpiDate | jpiTime | jpiTimeTz | jpiTimestamp | jpiTimestampTz => {
            if unwrap && JsonbType(jb) == jbvArray as c_int {
                return executeItemUnwrapTargetArray(cxt, jsp, jb, found, false);
            }

            return executeDateTimeMethod(cxt, jsp, jb, found);
        }

        jpiKeyValue => {
            if unwrap && JsonbType(jb) == jbvArray as c_int {
                return executeItemUnwrapTargetArray(cxt, jsp, jb, found, false);
            }

            return executeKeyValueMethod(cxt, jsp, jb, found);
        }

        jpiLast => 'case: {
            let mut jbv: JsonbValue = zeroed(); /* uninitialized in the C */
            let last: c_int;
            let hasNext: bool = jspGetNext(jsp, &raw mut elem);

            if (*cxt).innermostArraySize < 0 {
                elog!(ERROR, "evaluating jsonpath LAST outside of array subscript");
            }

            if !hasNext && found.is_null() {
                res = jperOk;
                break 'case;
            }

            last = (*cxt).innermostArraySize - 1;

            jbv.type_ = jbvNumeric;
            jbv.val.numeric = int64_to_numeric(last as int64);

            res = executeNextItem(cxt, jsp, &raw mut elem, &raw mut jbv, found);
        }

        jpiBigint => {
            let mut jbv: JsonbValue = zeroed(); /* uninitialized in the C */
            let mut datum: Datum = 0; /* uninitialized in the C */

            if unwrap && JsonbType(jb) == jbvArray as c_int {
                return executeItemUnwrapTargetArray(cxt, jsp, jb, found, false);
            }

            if (*jb).type_ == jbvNumeric {
                /* {T_ErrorSaveContext}: the other members are zero-initialized */
                let mut escontext: ErrorSaveContext = ErrorSaveContext {
                    type_: T_ErrorSaveContext,
                    error_occurred: false,
                    details_wanted: false,
                    error_data: null_mut(),
                };
                let val: int64;

                val = numeric_int8_safe((*jb).val.numeric, &raw mut escontext as *mut Node);
                if escontext.error_occurred {
                    RETURN_ERROR!(
                        cxt,
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_NON_NUMERIC_SQL_JSON_ITEM),
                            errmsg!(
                                "argument \"%s\" of jsonpath item method .%s() is invalid for type %s",
                                DatumGetCString(DirectFunctionCall1(
                                    numeric_out,
                                    NumericGetDatum((*jb).val.numeric)
                                )),
                                jspOperationName((*jsp).type_),
                                c"bigint"
                            )
                        )
                    );
                }

                datum = Int64GetDatum(val);
                res = jperOk;
            } else if (*jb).type_ == jbvString {
                /* cast string as bigint */
                let tmp: *mut c_char = pnstrdup((*jb).val.string.val, (*jb).val.string.len as Size);
                /* {T_ErrorSaveContext}: the other members are zero-initialized */
                let mut escontext: ErrorSaveContext = ErrorSaveContext {
                    type_: T_ErrorSaveContext,
                    error_occurred: false,
                    details_wanted: false,
                    error_data: null_mut(),
                };
                let noerr: bool;

                noerr = DirectInputFunctionCallSafe(
                    Some(int8in),
                    tmp,
                    InvalidOid,
                    -1,
                    &raw mut escontext as *mut Node,
                    &raw mut datum,
                );

                if !noerr || escontext.error_occurred {
                    RETURN_ERROR!(
                        cxt,
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_NON_NUMERIC_SQL_JSON_ITEM),
                            errmsg!(
                                "argument \"%s\" of jsonpath item method .%s() is invalid for type %s",
                                tmp,
                                jspOperationName((*jsp).type_),
                                c"bigint"
                            )
                        )
                    );
                }
                res = jperOk;
            }

            if res == jperNotFound {
                RETURN_ERROR!(
                    cxt,
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_NON_NUMERIC_SQL_JSON_ITEM),
                        errmsg!(
                            "jsonpath item method .%s() can only be applied to a string or numeric value",
                            jspOperationName((*jsp).type_)
                        )
                    )
                );
            }

            jbv.type_ = jbvNumeric;
            jbv.val.numeric = DatumGetNumeric(DirectFunctionCall1(int8_numeric, datum));

            res = executeNextItem(cxt, jsp, null_mut(), &raw mut jbv, found);
        }

        jpiBoolean => {
            let mut jbv: JsonbValue = zeroed(); /* uninitialized in the C */
            let mut bval: bool = false; /* uninitialized in the C */

            if unwrap && JsonbType(jb) == jbvArray as c_int {
                return executeItemUnwrapTargetArray(cxt, jsp, jb, found, false);
            }

            if (*jb).type_ == jbvBool {
                bval = (*jb).val.boolean;

                res = jperOk;
            } else if (*jb).type_ == jbvNumeric {
                let ival: c_int;
                let mut datum: Datum = 0; /* uninitialized in the C */
                let noerr: bool;
                let tmp: *mut c_char = DatumGetCString(DirectFunctionCall1(
                    numeric_out,
                    NumericGetDatum((*jb).val.numeric),
                ));
                /* {T_ErrorSaveContext}: the other members are zero-initialized */
                let mut escontext: ErrorSaveContext = ErrorSaveContext {
                    type_: T_ErrorSaveContext,
                    error_occurred: false,
                    details_wanted: false,
                    error_data: null_mut(),
                };

                noerr = DirectInputFunctionCallSafe(
                    Some(int4in),
                    tmp,
                    InvalidOid,
                    -1,
                    &raw mut escontext as *mut Node,
                    &raw mut datum,
                );

                if !noerr || escontext.error_occurred {
                    RETURN_ERROR!(
                        cxt,
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_NON_NUMERIC_SQL_JSON_ITEM),
                            errmsg!(
                                "argument \"%s\" of jsonpath item method .%s() is invalid for type %s",
                                tmp,
                                jspOperationName((*jsp).type_),
                                c"boolean"
                            )
                        )
                    );
                }

                ival = DatumGetInt32(datum);
                if ival == 0 {
                    bval = false;
                } else {
                    bval = true;
                }

                res = jperOk;
            } else if (*jb).type_ == jbvString {
                /* cast string as boolean */
                let tmp: *mut c_char = pnstrdup((*jb).val.string.val, (*jb).val.string.len as Size);

                if !parse_bool(tmp, &raw mut bval) {
                    RETURN_ERROR!(
                        cxt,
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_NON_NUMERIC_SQL_JSON_ITEM),
                            errmsg!(
                                "argument \"%s\" of jsonpath item method .%s() is invalid for type %s",
                                tmp,
                                jspOperationName((*jsp).type_),
                                c"boolean"
                            )
                        )
                    );
                }

                res = jperOk;
            }

            if res == jperNotFound {
                RETURN_ERROR!(
                    cxt,
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_NON_NUMERIC_SQL_JSON_ITEM),
                        errmsg!(
                            "jsonpath item method .%s() can only be applied to a boolean, string, or numeric value",
                            jspOperationName((*jsp).type_)
                        )
                    )
                );
            }

            jbv.type_ = jbvBool;
            jbv.val.boolean = bval;

            res = executeNextItem(cxt, jsp, null_mut(), &raw mut jbv, found);
        }

        jpiDecimal | jpiNumber => {
            let mut jbv: JsonbValue = zeroed(); /* uninitialized in the C */
            let mut num: Numeric = null_mut(); /* uninitialized in the C */
            let mut numstr: *mut c_char = null_mut();

            if unwrap && JsonbType(jb) == jbvArray as c_int {
                return executeItemUnwrapTargetArray(cxt, jsp, jb, found, false);
            }

            if (*jb).type_ == jbvNumeric {
                num = (*jb).val.numeric;
                if numeric_is_nan(num) || numeric_is_inf(num) {
                    RETURN_ERROR!(
                        cxt,
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_NON_NUMERIC_SQL_JSON_ITEM),
                            errmsg!(
                                "NaN or Infinity is not allowed for jsonpath item method .%s()",
                                jspOperationName((*jsp).type_)
                            )
                        )
                    );
                }

                if (*jsp).type_ == jpiDecimal {
                    numstr =
                        DatumGetCString(DirectFunctionCall1(numeric_out, NumericGetDatum(num)));
                }
                res = jperOk;
            } else if (*jb).type_ == jbvString {
                /* cast string as number */
                let mut datum: Datum = 0; /* uninitialized in the C */
                let noerr: bool;
                /* {T_ErrorSaveContext}: the other members are zero-initialized */
                let mut escontext: ErrorSaveContext = ErrorSaveContext {
                    type_: T_ErrorSaveContext,
                    error_occurred: false,
                    details_wanted: false,
                    error_data: null_mut(),
                };

                numstr = pnstrdup((*jb).val.string.val, (*jb).val.string.len as Size);

                noerr = DirectInputFunctionCallSafe(
                    Some(numeric_in),
                    numstr,
                    InvalidOid,
                    -1,
                    &raw mut escontext as *mut Node,
                    &raw mut datum,
                );

                if !noerr || escontext.error_occurred {
                    RETURN_ERROR!(
                        cxt,
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_NON_NUMERIC_SQL_JSON_ITEM),
                            errmsg!(
                                "argument \"%s\" of jsonpath item method .%s() is invalid for type %s",
                                numstr,
                                jspOperationName((*jsp).type_),
                                c"numeric"
                            )
                        )
                    );
                }

                num = DatumGetNumeric(datum);
                if numeric_is_nan(num) || numeric_is_inf(num) {
                    RETURN_ERROR!(
                        cxt,
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_NON_NUMERIC_SQL_JSON_ITEM),
                            errmsg!(
                                "NaN or Infinity is not allowed for jsonpath item method .%s()",
                                jspOperationName((*jsp).type_)
                            )
                        )
                    );
                }

                res = jperOk;
            }

            if res == jperNotFound {
                RETURN_ERROR!(
                    cxt,
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_NON_NUMERIC_SQL_JSON_ITEM),
                        errmsg!(
                            "jsonpath item method .%s() can only be applied to a string or numeric value",
                            jspOperationName((*jsp).type_)
                        )
                    )
                );
            }

            /*
             * If we have arguments, then they must be the precision and
             * optional scale used in .decimal().  Convert them to the
             * typmod equivalent and then truncate the numeric value per
             * this typmod details.
             */
            if (*jsp).type_ == jpiDecimal && (*jsp).content.args.left != 0 {
                let mut numdatum: Datum = 0; /* uninitialized in the C */
                let dtypmod: int32;
                let precision: int32;
                let mut scale: int32 = 0;
                let noerr: bool;
                /* {T_ErrorSaveContext}: the other members are zero-initialized */
                let mut escontext: ErrorSaveContext = ErrorSaveContext {
                    type_: T_ErrorSaveContext,
                    error_occurred: false,
                    details_wanted: false,
                    error_data: null_mut(),
                };

                jspGetLeftArg(jsp, &raw mut elem);
                if elem.type_ != jpiNumeric {
                    elog!(ERROR, "invalid jsonpath item type for .decimal() precision");
                }

                precision = numeric_int4_safe(
                    jspGetNumeric(&raw mut elem),
                    &raw mut escontext as *mut Node,
                );
                if escontext.error_occurred {
                    RETURN_ERROR!(
                        cxt,
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_NON_NUMERIC_SQL_JSON_ITEM),
                            errmsg!(
                                "precision of jsonpath item method .%s() is out of range for type integer",
                                jspOperationName((*jsp).type_)
                            )
                        )
                    );
                }

                if (*jsp).content.args.right != 0 {
                    jspGetRightArg(jsp, &raw mut elem);
                    if elem.type_ != jpiNumeric {
                        elog!(ERROR, "invalid jsonpath item type for .decimal() scale");
                    }

                    scale = numeric_int4_safe(
                        jspGetNumeric(&raw mut elem),
                        &raw mut escontext as *mut Node,
                    );
                    if escontext.error_occurred {
                        RETURN_ERROR!(
                            cxt,
                            ereport!(
                                ERROR,
                                errcode(ERRCODE_NON_NUMERIC_SQL_JSON_ITEM),
                                errmsg!(
                                    "scale of jsonpath item method .%s() is out of range for type integer",
                                    jspOperationName((*jsp).type_)
                                )
                            )
                        );
                    }
                }

                /* Pack the precision and scale into a numeric typmod */
                dtypmod = make_numeric_typmod_safe(
                    precision,
                    scale,
                    if jspThrowErrors(cxt) {
                        null_mut()
                    } else {
                        &raw mut escontext as *mut Node
                    },
                );
                if escontext.error_occurred {
                    return jperError;
                }

                /* Convert numstr to Numeric with typmod */
                Assert!(!numstr.is_null());
                noerr = DirectInputFunctionCallSafe(
                    Some(numeric_in),
                    numstr,
                    InvalidOid,
                    dtypmod,
                    &raw mut escontext as *mut Node,
                    &raw mut numdatum,
                );

                if !noerr || escontext.error_occurred {
                    RETURN_ERROR!(
                        cxt,
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_NON_NUMERIC_SQL_JSON_ITEM),
                            errmsg!(
                                "argument \"%s\" of jsonpath item method .%s() is invalid for type %s",
                                numstr,
                                jspOperationName((*jsp).type_),
                                c"numeric"
                            )
                        )
                    );
                }

                num = DatumGetNumeric(numdatum);
            }

            jbv.type_ = jbvNumeric;
            jbv.val.numeric = num;

            res = executeNextItem(cxt, jsp, null_mut(), &raw mut jbv, found);
        }

        jpiInteger => {
            let mut jbv: JsonbValue = zeroed(); /* uninitialized in the C */
            let mut datum: Datum = 0; /* uninitialized in the C */

            if unwrap && JsonbType(jb) == jbvArray as c_int {
                return executeItemUnwrapTargetArray(cxt, jsp, jb, found, false);
            }

            if (*jb).type_ == jbvNumeric {
                let val: int32;
                /* {T_ErrorSaveContext}: the other members are zero-initialized */
                let mut escontext: ErrorSaveContext = ErrorSaveContext {
                    type_: T_ErrorSaveContext,
                    error_occurred: false,
                    details_wanted: false,
                    error_data: null_mut(),
                };

                val = numeric_int4_safe((*jb).val.numeric, &raw mut escontext as *mut Node);
                if escontext.error_occurred {
                    RETURN_ERROR!(
                        cxt,
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_NON_NUMERIC_SQL_JSON_ITEM),
                            errmsg!(
                                "argument \"%s\" of jsonpath item method .%s() is invalid for type %s",
                                DatumGetCString(DirectFunctionCall1(
                                    numeric_out,
                                    NumericGetDatum((*jb).val.numeric)
                                )),
                                jspOperationName((*jsp).type_),
                                c"integer"
                            )
                        )
                    );
                }

                datum = Int32GetDatum(val);
                res = jperOk;
            } else if (*jb).type_ == jbvString {
                /* cast string as integer */
                let tmp: *mut c_char = pnstrdup((*jb).val.string.val, (*jb).val.string.len as Size);
                /* {T_ErrorSaveContext}: the other members are zero-initialized */
                let mut escontext: ErrorSaveContext = ErrorSaveContext {
                    type_: T_ErrorSaveContext,
                    error_occurred: false,
                    details_wanted: false,
                    error_data: null_mut(),
                };
                let noerr: bool;

                noerr = DirectInputFunctionCallSafe(
                    Some(int4in),
                    tmp,
                    InvalidOid,
                    -1,
                    &raw mut escontext as *mut Node,
                    &raw mut datum,
                );

                if !noerr || escontext.error_occurred {
                    RETURN_ERROR!(
                        cxt,
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_NON_NUMERIC_SQL_JSON_ITEM),
                            errmsg!(
                                "argument \"%s\" of jsonpath item method .%s() is invalid for type %s",
                                tmp,
                                jspOperationName((*jsp).type_),
                                c"integer"
                            )
                        )
                    );
                }
                res = jperOk;
            }

            if res == jperNotFound {
                RETURN_ERROR!(
                    cxt,
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_NON_NUMERIC_SQL_JSON_ITEM),
                        errmsg!(
                            "jsonpath item method .%s() can only be applied to a string or numeric value",
                            jspOperationName((*jsp).type_)
                        )
                    )
                );
            }

            jbv.type_ = jbvNumeric;
            jbv.val.numeric = DatumGetNumeric(DirectFunctionCall1(int4_numeric, datum));

            res = executeNextItem(cxt, jsp, null_mut(), &raw mut jbv, found);
        }

        jpiStringFunc => {
            let mut jbv: JsonbValue = zeroed(); /* uninitialized in the C */
            let mut tmp: *mut c_char = null_mut();

            if unwrap && JsonbType(jb) == jbvArray as c_int {
                return executeItemUnwrapTargetArray(cxt, jsp, jb, found, false);
            }

            /*
             * The C switches on the int JsonbType() returns, against the
             * enum's (nonnegative) constants; converted to the enum's
             * unsigned type it selects the same cases.
             */
            match JsonbType(jb) as jbvType {
                jbvString => {
                    /*
                     * Value is not necessarily null-terminated, so we do
                     * pnstrdup() here.
                     */
                    tmp = pnstrdup((*jb).val.string.val, (*jb).val.string.len as Size);
                }
                jbvNumeric => {
                    tmp = DatumGetCString(DirectFunctionCall1(
                        numeric_out,
                        NumericGetDatum((*jb).val.numeric),
                    ));
                }
                jbvBool => {
                    tmp = if (*jb).val.boolean {
                        c"true".as_ptr() as *mut c_char
                    } else {
                        c"false".as_ptr() as *mut c_char
                    };
                }
                jbvDatetime => {
                    let mut buf: [c_char; MAXDATELEN as usize + 1] = [0; MAXDATELEN as usize + 1]; /* uninitialized in the C */

                    JsonEncodeDateTime(
                        buf.as_mut_ptr(),
                        (*jb).val.datetime.value,
                        (*jb).val.datetime.typid,
                        &raw const (*jb).val.datetime.tz,
                    );
                    tmp = pstrdup(buf.as_ptr());
                }
                jbvNull | jbvArray | jbvObject | jbvBinary => {
                    RETURN_ERROR!(
                        cxt,
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_NON_NUMERIC_SQL_JSON_ITEM),
                            errmsg!(
                                "jsonpath item method .%s() can only be applied to a boolean, string, numeric, or datetime value",
                                jspOperationName((*jsp).type_)
                            )
                        )
                    );
                }
                _ => {}
            }

            Assert!(!tmp.is_null()); /* We must have set tmp above */
            jbv.val.string.val = tmp;
            jbv.val.string.len = strlen(jbv.val.string.val) as c_int;
            jbv.type_ = jbvString;

            res = executeNextItem(cxt, jsp, null_mut(), &raw mut jbv, found);
        }

        jpiStrReplace | jpiStrLower | jpiStrUpper | jpiStrLtrim | jpiStrRtrim | jpiStrBtrim
        | jpiStrInitcap | jpiStrSplitPart => {
            if unwrap && JsonbType(jb) == jbvArray as c_int {
                return executeItemUnwrapTargetArray(cxt, jsp, jb, found, false);
            }

            return executeStringInternalMethod(cxt, jsp, jb, found);
        }

        _ => {
            elog!(
                ERROR,
                "unrecognized jsonpath item type: %d",
                (*jsp).type_ as c_int
            );
        }
    }

    res
}

/*
 * Unwrap current array item and execute jsonpath for each of its elements.
 */
unsafe fn executeItemUnwrapTargetArray(
    cxt: *mut JsonPathExecContext,
    jsp: *mut JsonPathItem,
    jb: *mut JsonbValue,
    found: *mut JsonValueList,
    unwrapElements: bool,
) -> JsonPathExecResult {
    pg_func!(executeItemUnwrapTargetArray);

    if (*jb).type_ != jbvBinary {
        Assert!((*jb).type_ != jbvArray);
        elog!(
            ERROR,
            "invalid jsonb array value type: %d",
            (*jb).type_ as c_int
        );
    }

    executeAnyItem(
        cxt,
        jsp,
        (*jb).val.binary.data,
        found,
        1,
        1,
        1,
        false,
        unwrapElements,
    )
}

/*
 * Execute next jsonpath item if exists.  Otherwise put "v" to the "found"
 * list if provided.
 */
unsafe fn executeNextItem(
    cxt: *mut JsonPathExecContext,
    cur: *mut JsonPathItem,
    mut next: *mut JsonPathItem,
    v: *mut JsonbValue,
    found: *mut JsonValueList,
) -> JsonPathExecResult {
    let mut elem: JsonPathItem = zeroed(); /* uninitialized in the C */
    let hasNext: bool;

    if cur.is_null() {
        hasNext = !next.is_null();
    } else if !next.is_null() {
        hasNext = jspHasNext(cur);
    } else {
        next = &raw mut elem;
        hasNext = jspGetNext(cur, next);
    }

    if hasNext {
        return executeItem(cxt, next, v, found);
    }

    if !found.is_null() {
        JsonValueListAppend(found, v);
    }

    jperOk
}

/*
 * Same as executeItem(), but when "unwrap == true" automatically unwraps
 * each array item from the resulting sequence in lax mode.
 */
unsafe fn executeItemOptUnwrapResult(
    cxt: *mut JsonPathExecContext,
    jsp: *mut JsonPathItem,
    jb: *mut JsonbValue,
    unwrap: bool,
    found: *mut JsonValueList,
) -> JsonPathExecResult {
    if unwrap && jspAutoUnwrap(cxt) {
        let mut seq: JsonValueList = zeroed(); /* uninitialized in the C */
        let mut it: JsonValueListIterator = zeroed(); /* uninitialized in the C */
        let res: JsonPathExecResult;
        let mut item: *mut JsonbValue;

        JsonValueListInit(&raw mut seq);

        res = executeItem(cxt, jsp, jb, &raw mut seq);

        if jperIsError(res) {
            JsonValueListClear(&raw mut seq);
            return res;
        }

        JsonValueListInitIterator(&raw mut seq, &raw mut it);
        loop {
            item = JsonValueListNext(&raw mut it);
            if item.is_null() {
                break;
            }

            Assert!((*item).type_ != jbvArray);

            if JsonbType(item) == jbvArray as c_int {
                let _ = executeItemUnwrapTargetArray(cxt, null_mut(), item, found, false);
            } else {
                JsonValueListAppend(found, item);
            }
        }

        JsonValueListClear(&raw mut seq);

        return jperOk;
    }

    executeItem(cxt, jsp, jb, found)
}

/*
 * Same as executeItemOptUnwrapResult(), but with error suppression.
 */
unsafe fn executeItemOptUnwrapResultNoThrow(
    cxt: *mut JsonPathExecContext,
    jsp: *mut JsonPathItem,
    jb: *mut JsonbValue,
    unwrap: bool,
    found: *mut JsonValueList,
) -> JsonPathExecResult {
    let res: JsonPathExecResult;
    let throwErrors: bool = (*cxt).throwErrors;

    (*cxt).throwErrors = false;
    res = executeItemOptUnwrapResult(cxt, jsp, jb, unwrap, found);
    (*cxt).throwErrors = throwErrors;

    res
}

/* Execute boolean-valued jsonpath expression. */
unsafe fn executeBoolItem(
    cxt: *mut JsonPathExecContext,
    jsp: *mut JsonPathItem,
    jb: *mut JsonbValue,
    canHaveNext: bool,
) -> JsonPathBool {
    pg_func!(executeBoolItem);
    let mut larg: JsonPathItem = zeroed(); /* uninitialized in the C */
    let mut rarg: JsonPathItem = zeroed(); /* uninitialized in the C */
    let res: JsonPathBool;
    let res2: JsonPathBool;

    /* since this function recurses, it could be driven to stack overflow */
    check_stack_depth();

    if !canHaveNext && jspHasNext(jsp) {
        elog!(ERROR, "boolean jsonpath item cannot have next item");
    }

    match (*jsp).type_ {
        jpiAnd => {
            jspGetLeftArg(jsp, &raw mut larg);
            res = executeBoolItem(cxt, &raw mut larg, jb, false);

            if res == jpbFalse {
                return jpbFalse;
            }

            /*
             * SQL/JSON says that we should check second arg in case of
             * jperError
             */

            jspGetRightArg(jsp, &raw mut rarg);
            res2 = executeBoolItem(cxt, &raw mut rarg, jb, false);

            if res2 == jpbTrue { res } else { res2 }
        }

        jpiOr => {
            jspGetLeftArg(jsp, &raw mut larg);
            res = executeBoolItem(cxt, &raw mut larg, jb, false);

            if res == jpbTrue {
                return jpbTrue;
            }

            jspGetRightArg(jsp, &raw mut rarg);
            res2 = executeBoolItem(cxt, &raw mut rarg, jb, false);

            if res2 == jpbFalse { res } else { res2 }
        }

        jpiNot => {
            jspGetArg(jsp, &raw mut larg);

            res = executeBoolItem(cxt, &raw mut larg, jb, false);

            if res == jpbUnknown {
                return jpbUnknown;
            }

            if res == jpbTrue { jpbFalse } else { jpbTrue }
        }

        jpiIsUnknown => {
            jspGetArg(jsp, &raw mut larg);
            res = executeBoolItem(cxt, &raw mut larg, jb, false);
            if res == jpbUnknown { jpbTrue } else { jpbFalse }
        }

        jpiEqual | jpiNotEqual | jpiLess | jpiGreater | jpiLessOrEqual | jpiGreaterOrEqual => {
            jspGetLeftArg(jsp, &raw mut larg);
            jspGetRightArg(jsp, &raw mut rarg);
            executePredicate(
                cxt,
                jsp,
                &raw mut larg,
                &raw mut rarg,
                jb,
                true,
                Some(executeComparison),
                cxt as *mut c_void,
            )
        }

        jpiStartsWith => {
            /* 'whole STARTS WITH initial' */
            jspGetLeftArg(jsp, &raw mut larg); /* 'whole' */
            jspGetRightArg(jsp, &raw mut rarg); /* 'initial' */
            executePredicate(
                cxt,
                jsp,
                &raw mut larg,
                &raw mut rarg,
                jb,
                false,
                Some(executeStartsWith),
                null_mut(),
            )
        }

        jpiLikeRegex => {
            /* 'expr LIKE_REGEX pattern FLAGS flags' */
            /*
             * 'expr' is a sequence-returning expression.  'pattern' is a
             * regex string literal.  SQL/JSON standard requires XQuery
             * regexes, but we use Postgres regexes here.  'flags' is a
             * string literal converted to integer flags at compile-time.
             */
            /* {0}: every member zero */
            let mut lrcxt: JsonLikeRegexContext = JsonLikeRegexContext {
                regex: null_mut(),
                cflags: 0,
            };

            jspInitByBuffer(&raw mut larg, (*jsp).base, (*jsp).content.like_regex.expr);

            executePredicate(
                cxt,
                jsp,
                &raw mut larg,
                null_mut(),
                jb,
                false,
                Some(executeLikeRegex),
                &raw mut lrcxt as *mut c_void,
            )
        }

        jpiExists => {
            jspGetArg(jsp, &raw mut larg);

            if jspStrictAbsenceOfErrors(cxt) {
                /*
                 * In strict mode we must get a complete list of values to
                 * check that there are no errors at all.
                 */
                let mut vals: JsonValueList = zeroed(); /* uninitialized in the C */
                let res: JsonPathExecResult;
                let isempty: bool;

                JsonValueListInit(&raw mut vals);

                res =
                    executeItemOptUnwrapResultNoThrow(cxt, &raw mut larg, jb, false, &raw mut vals);

                isempty = JsonValueListIsEmpty(&raw const vals);
                JsonValueListClear(&raw mut vals);

                if jperIsError(res) {
                    return jpbUnknown;
                }

                if isempty { jpbFalse } else { jpbTrue }
            } else {
                let res: JsonPathExecResult =
                    executeItemOptUnwrapResultNoThrow(cxt, &raw mut larg, jb, false, null_mut());

                if jperIsError(res) {
                    return jpbUnknown;
                }

                if res == jperOk { jpbTrue } else { jpbFalse }
            }
        }

        _ => {
            /* the C's "return jpbUnknown;" after this is unreachable */
            elog!(
                ERROR,
                "invalid boolean jsonpath item type: %d",
                (*jsp).type_ as c_int
            );
        }
    }
}

/*
 * Execute nested (filters etc.) boolean expression pushing current SQL/JSON
 * item onto the stack.
 */
unsafe fn executeNestedBoolItem(
    cxt: *mut JsonPathExecContext,
    jsp: *mut JsonPathItem,
    jb: *mut JsonbValue,
) -> JsonPathBool {
    let prev: *mut JsonbValue;
    let res: JsonPathBool;

    prev = (*cxt).current;
    (*cxt).current = jb;
    res = executeBoolItem(cxt, jsp, jb, false);
    (*cxt).current = prev;

    res
}

/*
 * Implementation of several jsonpath nodes:
 *  - jpiAny (.** accessor),
 *  - jpiAnyKey (.* accessor),
 *  - jpiAnyArray ([*] accessor)
 */
#[allow(clippy::too_many_arguments)] /* the C's signature */
unsafe fn executeAnyItem(
    cxt: *mut JsonPathExecContext,
    jsp: *mut JsonPathItem,
    jbc: *mut JsonbContainer,
    found: *mut JsonValueList,
    level: uint32,
    first: uint32,
    last: uint32,
    ignoreStructuralErrors: bool,
    unwrapNext: bool,
) -> JsonPathExecResult {
    let mut res: JsonPathExecResult = jperNotFound;
    let mut it: *mut JsonbIterator;
    let mut r: int32;
    let mut v: JsonbValue = zeroed(); /* uninitialized in the C */

    check_stack_depth();

    if level > last {
        return res;
    }

    it = JsonbIteratorInit(jbc);

    /*
     * Recursively iterate over jsonb objects/arrays
     */
    loop {
        r = JsonbIteratorNext(&raw mut it, &raw mut v, true) as int32;
        if r == WJB_DONE as int32 {
            break;
        }

        if r == WJB_KEY as int32 {
            r = JsonbIteratorNext(&raw mut it, &raw mut v, true) as int32;
            Assert!(r == WJB_VALUE as int32);
        }

        if r == WJB_VALUE as int32 || r == WJB_ELEM as int32 {
            if level >= first
                || (first == PG_UINT32_MAX && last == PG_UINT32_MAX && v.type_ != jbvBinary)
            /* leaves only requested */
            {
                /* check expression */
                if !jsp.is_null() {
                    if ignoreStructuralErrors {
                        let savedIgnoreStructuralErrors: bool;

                        savedIgnoreStructuralErrors = (*cxt).ignoreStructuralErrors;
                        (*cxt).ignoreStructuralErrors = true;
                        res = executeItemOptUnwrapTarget(cxt, jsp, &raw mut v, found, unwrapNext);
                        (*cxt).ignoreStructuralErrors = savedIgnoreStructuralErrors;
                    } else {
                        res = executeItemOptUnwrapTarget(cxt, jsp, &raw mut v, found, unwrapNext);
                    }

                    if jperIsError(res) {
                        break;
                    }

                    if res == jperOk && found.is_null() {
                        break;
                    }
                } else if !found.is_null() {
                    JsonValueListAppend(found, &raw mut v);
                } else {
                    return jperOk;
                }
            }

            if level < last && v.type_ == jbvBinary {
                /* level < last <= PG_UINT32_MAX, so level + 1 cannot overflow */
                res = executeAnyItem(
                    cxt,
                    jsp,
                    v.val.binary.data,
                    found,
                    level + 1,
                    first,
                    last,
                    ignoreStructuralErrors,
                    unwrapNext,
                );

                if jperIsError(res) {
                    break;
                }

                if res == jperOk && found.is_null() {
                    break;
                }
            }
        }
    }

    res
}

/*
 * Execute unary or binary predicate.
 *
 * Predicates have existence semantics, because their operands are item
 * sequences.  Pairs of items from the left and right operand's sequences are
 * checked.  TRUE returned only if any pair satisfying the condition is found.
 * In strict mode, even if the desired pair has already been found, all pairs
 * still need to be examined to check the absence of errors.  If any error
 * occurs, UNKNOWN (analogous to SQL NULL) is returned.
 *
 * The C's "goto exit" is a break out of the labelled block 'exit.
 */
#[allow(clippy::too_many_arguments)] /* the C's signature */
unsafe fn executePredicate(
    cxt: *mut JsonPathExecContext,
    pred: *mut JsonPathItem,
    larg: *mut JsonPathItem,
    rarg: *mut JsonPathItem,
    jb: *mut JsonbValue,
    unwrapRightArg: bool,
    exec: JsonPathPredicateCallback,
    param: *mut c_void,
) -> JsonPathBool {
    let mut res: JsonPathExecResult;
    let mut lseqit: JsonValueListIterator = zeroed(); /* uninitialized in the C */
    let mut lseq: JsonValueList = zeroed(); /* uninitialized in the C */
    let mut rseq: JsonValueList = zeroed(); /* uninitialized in the C */
    let mut lval: *mut JsonbValue;
    let mut error: bool = false;
    let mut found: bool = false;

    JsonValueListInit(&raw mut lseq);
    JsonValueListInit(&raw mut rseq);

    'exit: {
        /* Left argument is always auto-unwrapped. */
        res = executeItemOptUnwrapResultNoThrow(cxt, larg, jb, true, &raw mut lseq);
        if jperIsError(res) {
            error = true;
            break 'exit;
        }

        if !rarg.is_null() {
            /* Right argument is conditionally auto-unwrapped. */
            res = executeItemOptUnwrapResultNoThrow(cxt, rarg, jb, unwrapRightArg, &raw mut rseq);
            if jperIsError(res) {
                error = true;
                break 'exit;
            }
        }

        JsonValueListInitIterator(&raw mut lseq, &raw mut lseqit);
        loop {
            lval = JsonValueListNext(&raw mut lseqit);
            if lval.is_null() {
                break;
            }

            let mut rseqit: JsonValueListIterator = zeroed(); /* uninitialized in the C */
            let mut rval: *mut JsonbValue;
            let mut first: bool = true;

            JsonValueListInitIterator(&raw mut rseq, &raw mut rseqit);
            if !rarg.is_null() {
                rval = JsonValueListNext(&raw mut rseqit);
            } else {
                rval = null_mut();
            }

            /* Loop over right arg sequence or do single pass otherwise */
            while if !rarg.is_null() {
                !rval.is_null()
            } else {
                first
            } {
                let res: JsonPathBool = exec.unwrap_unchecked()(pred, lval, rval, param);

                if res == jpbUnknown {
                    error = true;
                    if jspStrictAbsenceOfErrors(cxt) {
                        found = false; /* return unknown, not success */
                        break 'exit;
                    }
                } else if res == jpbTrue {
                    found = true;
                    if !jspStrictAbsenceOfErrors(cxt) {
                        break 'exit;
                    }
                }

                first = false;
                if !rarg.is_null() {
                    rval = JsonValueListNext(&raw mut rseqit);
                }
            }
        }
    }

    /* exit: */
    JsonValueListClear(&raw mut lseq);
    JsonValueListClear(&raw mut rseq);

    if found {
        /* possible only in strict mode */
        return jpbTrue;
    }

    if error {
        /* possible only in lax mode */
        return jpbUnknown;
    }

    jpbFalse
}

/*
 * Execute binary arithmetic expression on singleton numeric operands.
 * Array operands are automatically unwrapped in lax mode.
 */
unsafe fn executeBinaryArithmExpr(
    cxt: *mut JsonPathExecContext,
    jsp: *mut JsonPathItem,
    jb: *mut JsonbValue,
    func: BinaryArithmFunc,
    found: *mut JsonValueList,
) -> JsonPathExecResult {
    pg_func!(executeBinaryArithmExpr);
    let mut jper: JsonPathExecResult;
    let mut elem: JsonPathItem = zeroed(); /* uninitialized in the C */
    let mut lseq: JsonValueList = zeroed(); /* uninitialized in the C */
    let mut rseq: JsonValueList = zeroed(); /* uninitialized in the C */
    let lval: *mut JsonbValue;
    let rval: *mut JsonbValue;
    let mut resval: JsonbValue = zeroed(); /* uninitialized in the C */
    let res: Numeric;

    JsonValueListInit(&raw mut lseq);
    JsonValueListInit(&raw mut rseq);

    jspGetLeftArg(jsp, &raw mut elem);

    /*
     * XXX: By standard only operands of multiplicative expressions are
     * unwrapped.  We extend it to other binary arithmetic expressions too.
     */
    jper = executeItemOptUnwrapResult(cxt, &raw mut elem, jb, true, &raw mut lseq);
    if jperIsError(jper) {
        JsonValueListClear(&raw mut lseq);
        JsonValueListClear(&raw mut rseq);
        return jper;
    }

    jspGetRightArg(jsp, &raw mut elem);

    jper = executeItemOptUnwrapResult(cxt, &raw mut elem, jb, true, &raw mut rseq);
    if jperIsError(jper) {
        JsonValueListClear(&raw mut lseq);
        JsonValueListClear(&raw mut rseq);
        return jper;
    }

    /* the C assigns lval inside the condition, after the || */
    if !JsonValueListIsSingleton(&raw const lseq) || {
        lval = getScalar(JsonValueListHead(&raw mut lseq), jbvNumeric);
        lval.is_null()
    } {
        JsonValueListClear(&raw mut lseq);
        JsonValueListClear(&raw mut rseq);
        RETURN_ERROR!(
            cxt,
            ereport!(
                ERROR,
                errcode(ERRCODE_SINGLETON_SQL_JSON_ITEM_REQUIRED),
                errmsg!(
                    "left operand of jsonpath operator %s is not a single numeric value",
                    jspOperationName((*jsp).type_)
                )
            )
        );
    }

    /* the C assigns rval inside the condition, after the || */
    if !JsonValueListIsSingleton(&raw const rseq) || {
        rval = getScalar(JsonValueListHead(&raw mut rseq), jbvNumeric);
        rval.is_null()
    } {
        JsonValueListClear(&raw mut lseq);
        JsonValueListClear(&raw mut rseq);
        RETURN_ERROR!(
            cxt,
            ereport!(
                ERROR,
                errcode(ERRCODE_SINGLETON_SQL_JSON_ITEM_REQUIRED),
                errmsg!(
                    "right operand of jsonpath operator %s is not a single numeric value",
                    jspOperationName((*jsp).type_)
                )
            )
        );
    }

    if jspThrowErrors(cxt) {
        res = func.unwrap_unchecked()((*lval).val.numeric, (*rval).val.numeric, null_mut());
    } else {
        /* {T_ErrorSaveContext}: the other members are zero-initialized */
        let mut escontext: ErrorSaveContext = ErrorSaveContext {
            type_: T_ErrorSaveContext,
            error_occurred: false,
            details_wanted: false,
            error_data: null_mut(),
        };

        res = func.unwrap_unchecked()(
            (*lval).val.numeric,
            (*rval).val.numeric,
            &raw mut escontext as *mut Node,
        );

        if escontext.error_occurred {
            JsonValueListClear(&raw mut lseq);
            JsonValueListClear(&raw mut rseq);
            return jperError;
        }
    }

    JsonValueListClear(&raw mut lseq);
    JsonValueListClear(&raw mut rseq);

    if !jspGetNext(jsp, &raw mut elem) && found.is_null() {
        return jperOk;
    }

    resval.type_ = jbvNumeric;
    resval.val.numeric = res;

    executeNextItem(cxt, jsp, &raw mut elem, &raw mut resval, found)
}

/*
 * Execute unary arithmetic expression for each numeric item in its operand's
 * sequence.  Array operand is automatically unwrapped in lax mode.
 *
 * The C's "goto exit" is a break out of the labelled block 'exit.
 */
unsafe fn executeUnaryArithmExpr(
    cxt: *mut JsonPathExecContext,
    jsp: *mut JsonPathItem,
    jb: *mut JsonbValue,
    func: PGFunction,
    found: *mut JsonValueList,
) -> JsonPathExecResult {
    pg_func!(executeUnaryArithmExpr);
    let mut jper: JsonPathExecResult;
    let mut jper2: JsonPathExecResult;
    let mut elem: JsonPathItem = zeroed(); /* uninitialized in the C */
    let mut seq: JsonValueList = zeroed(); /* uninitialized in the C */
    let mut it: JsonValueListIterator = zeroed(); /* uninitialized in the C */
    let mut val: *mut JsonbValue;
    let hasNext: bool;

    JsonValueListInit(&raw mut seq);

    jspGetArg(jsp, &raw mut elem);
    jper = executeItemOptUnwrapResult(cxt, &raw mut elem, jb, true, &raw mut seq);

    'exit: {
        if jperIsError(jper) {
            break 'exit;
        }

        jper = jperNotFound;

        hasNext = jspGetNext(jsp, &raw mut elem);

        JsonValueListInitIterator(&raw mut seq, &raw mut it);
        loop {
            val = JsonValueListNext(&raw mut it);
            if val.is_null() {
                break;
            }

            val = getScalar(val, jbvNumeric);
            if !val.is_null() {
                if found.is_null() && !hasNext {
                    jper = jperOk;
                    break 'exit;
                }
            } else {
                if found.is_null() && !hasNext {
                    continue; /* skip non-numerics processing */
                }

                JsonValueListClear(&raw mut seq);
                RETURN_ERROR!(
                    cxt,
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_SQL_JSON_NUMBER_NOT_FOUND),
                        errmsg!(
                            "operand of unary jsonpath operator %s is not a numeric value",
                            jspOperationName((*jsp).type_)
                        )
                    )
                );
            }

            if func.is_some() {
                (*val).val.numeric = DatumGetNumeric(DirectFunctionCall1(
                    func.unwrap_unchecked(),
                    NumericGetDatum((*val).val.numeric),
                ));
            }

            jper2 = executeNextItem(cxt, jsp, &raw mut elem, val, found);

            if jperIsError(jper2) {
                jper = jper2;
                break 'exit;
            }

            if jper2 == jperOk {
                jper = jperOk;
                if found.is_null() {
                    break 'exit;
                }
            }
        }
    }

    /* exit: */
    JsonValueListClear(&raw mut seq);

    jper
}

/*
 * STARTS_WITH predicate callback.
 *
 * Check if the 'whole' string starts from 'initial' string.
 *
 * Called through JsonPathPredicateCallback, so it has the C ABI.
 */
#[allow(unused_variables)] /* jsp and param are unused, as in the C */
unsafe extern "C" fn executeStartsWith(
    jsp: *mut JsonPathItem,
    mut whole: *mut JsonbValue,
    mut initial: *mut JsonbValue,
    param: *mut c_void,
) -> JsonPathBool {
    whole = getScalar(whole, jbvString);
    if whole.is_null() {
        return jpbUnknown; /* error */
    }

    initial = getScalar(initial, jbvString);
    if initial.is_null() {
        return jpbUnknown; /* error */
    }

    if (*whole).val.string.len >= (*initial).val.string.len
        && memcmp(
            (*whole).val.string.val as *const c_void,
            (*initial).val.string.val as *const c_void,
            (*initial).val.string.len as usize,
        ) == 0
    {
        return jpbTrue;
    }

    jpbFalse
}

/*
 * LIKE_REGEX predicate callback.
 *
 * Check if the string matches regex pattern.
 *
 * Called through JsonPathPredicateCallback, so it has the C ABI.
 */
#[allow(unused_variables)] /* rarg is unused, as in the C */
unsafe extern "C" fn executeLikeRegex(
    jsp: *mut JsonPathItem,
    mut str: *mut JsonbValue,
    rarg: *mut JsonbValue,
    param: *mut c_void,
) -> JsonPathBool {
    let cxt: *mut JsonLikeRegexContext = param as *mut JsonLikeRegexContext;

    str = getScalar(str, jbvString);
    if str.is_null() {
        return jpbUnknown;
    }

    /* Cache regex text and converted flags. */
    if (*cxt).regex.is_null() {
        (*cxt).regex = cstring_to_text_with_len(
            (*jsp).content.like_regex.pattern,
            (*jsp).content.like_regex.patternlen,
        );
        let _ = jspConvertRegexFlags(
            (*jsp).content.like_regex.flags,
            &raw mut (*cxt).cflags,
            null_mut(),
        );
    }

    if RE_compile_and_execute(
        (*cxt).regex,
        (*str).val.string.val,
        (*str).val.string.len,
        (*cxt).cflags,
        DEFAULT_COLLATION_OID as Oid,
        0,
        null_mut(),
    ) {
        return jpbTrue;
    }

    jpbFalse
}

/*
 * Execute numeric item methods (.abs(), .floor(), .ceil()) using the specified
 * user function 'func'.
 */
unsafe fn executeNumericItemMethod(
    cxt: *mut JsonPathExecContext,
    jsp: *mut JsonPathItem,
    mut jb: *mut JsonbValue,
    unwrap: bool,
    func: PGFunction,
    found: *mut JsonValueList,
) -> JsonPathExecResult {
    pg_func!(executeNumericItemMethod);
    let mut next: JsonPathItem = zeroed(); /* uninitialized in the C */
    let datum: Datum;
    let mut jbv: JsonbValue = zeroed(); /* uninitialized in the C */

    if unwrap && JsonbType(jb) == jbvArray as c_int {
        return executeItemUnwrapTargetArray(cxt, jsp, jb, found, false);
    }

    jb = getScalar(jb, jbvNumeric);
    if jb.is_null() {
        RETURN_ERROR!(
            cxt,
            ereport!(
                ERROR,
                errcode(ERRCODE_NON_NUMERIC_SQL_JSON_ITEM),
                errmsg!(
                    "jsonpath item method .%s() can only be applied to a numeric value",
                    jspOperationName((*jsp).type_)
                )
            )
        );
    }

    datum = DirectFunctionCall1(func.unwrap_unchecked(), NumericGetDatum((*jb).val.numeric));

    if !jspGetNext(jsp, &raw mut next) && found.is_null() {
        return jperOk;
    }

    jbv.type_ = jbvNumeric;
    jbv.val.numeric = DatumGetNumeric(datum);

    executeNextItem(cxt, jsp, &raw mut next, &raw mut jbv, found)
}

/*
 * Implementation of the .datetime() and related methods.
 *
 * Converts a string into a date/time value. The actual type is determined at
 * run time.
 * If an argument is provided, this argument is used as a template string.
 * Otherwise, the first fitting ISO format is selected.
 *
 * .date(), .time(), .time_tz(), .timestamp(), .timestamp_tz() methods don't
 * have a format, so ISO format is used.  However, except for .date(), they all
 * take an optional time precision.
 *
 * The C's switch (typid) over the Oid constants is a match with guards: the
 * constants are bare ints in the bindings, and the C converts them to Oid.
 */
unsafe fn executeDateTimeMethod(
    cxt: *mut JsonPathExecContext,
    jsp: *mut JsonPathItem,
    mut jb: *mut JsonbValue,
    found: *mut JsonValueList,
) -> JsonPathExecResult {
    pg_func!(executeDateTimeMethod);
    let mut jbv: JsonbValue = zeroed(); /* uninitialized in the C */
    let mut value: Datum = 0; /* uninitialized in the C */
    let datetime: *mut text;
    let collid: Oid;
    let mut typid: Oid = 0; /* uninitialized in the C */
    let mut typmod: int32 = -1;
    let mut tz: c_int = 0;
    let hasNext: bool;
    let mut res: JsonPathExecResult = jperNotFound;
    let mut elem: JsonPathItem = zeroed(); /* uninitialized in the C */
    let mut time_precision: int32 = -1;

    jb = getScalar(jb, jbvString);
    if jb.is_null() {
        RETURN_ERROR!(
            cxt,
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_ARGUMENT_FOR_SQL_JSON_DATETIME_FUNCTION),
                errmsg!(
                    "jsonpath item method .%s() can only be applied to a string",
                    jspOperationName((*jsp).type_)
                )
            )
        );
    }

    datetime = cstring_to_text_with_len((*jb).val.string.val, (*jb).val.string.len);

    /*
     * At some point we might wish to have callers supply the collation to
     * use, but right now it's unclear that they'd be able to do better than
     * DEFAULT_COLLATION_OID anyway.
     */
    collid = DEFAULT_COLLATION_OID as Oid;

    /*
     * .datetime(template) has an argument, the rest of the methods don't have
     * an argument.  So we handle that separately.
     */
    if (*jsp).type_ == jpiDatetime && (*jsp).content.arg != 0 {
        let template: *mut text;
        let template_str: *mut c_char;
        let mut template_len: c_int = 0; /* uninitialized in the C */
        /* {T_ErrorSaveContext}: the other members are zero-initialized */
        let mut escontext: ErrorSaveContext = ErrorSaveContext {
            type_: T_ErrorSaveContext,
            error_occurred: false,
            details_wanted: false,
            error_data: null_mut(),
        };

        jspGetArg(jsp, &raw mut elem);

        if elem.type_ != jpiString {
            elog!(ERROR, "invalid jsonpath item type for .datetime() argument");
        }

        template_str = jspGetString(&raw mut elem, &raw mut template_len);

        template = cstring_to_text_with_len(template_str, template_len);

        value = parse_datetime(
            datetime,
            template,
            collid,
            true,
            &raw mut typid,
            &raw mut typmod,
            &raw mut tz,
            if jspThrowErrors(cxt) {
                null_mut()
            } else {
                &raw mut escontext as *mut Node
            },
        );

        if escontext.error_occurred {
            res = jperError;
        } else {
            res = jperOk;
        }
    } else {
        /*
         * According to SQL/JSON standard enumerate ISO formats for: date,
         * timetz, time, timestamptz, timestamp.
         *
         * We also support ISO 8601 format (with "T") for timestamps, because
         * to_json[b]() functions use this format.
         */
        static fmt_str: [&CStr; 13] = [
            c"yyyy-mm-dd",      /* date */
            c"HH24:MI:SS.USTZ", /* timetz */
            c"HH24:MI:SSTZ",
            c"HH24:MI:SS.US", /* time without tz */
            c"HH24:MI:SS",
            c"yyyy-mm-dd HH24:MI:SS.USTZ", /* timestamptz */
            c"yyyy-mm-dd HH24:MI:SSTZ",
            c"yyyy-mm-dd\"T\"HH24:MI:SS.USTZ",
            c"yyyy-mm-dd\"T\"HH24:MI:SSTZ",
            c"yyyy-mm-dd HH24:MI:SS.US", /* timestamp without tz */
            c"yyyy-mm-dd HH24:MI:SS",
            c"yyyy-mm-dd\"T\"HH24:MI:SS.US",
            c"yyyy-mm-dd\"T\"HH24:MI:SS",
        ];

        /* cache for format texts */
        static mut fmt_txt: [*mut text; 13] = [null_mut(); 13]; /* [lengthof(fmt_str)] = {0} */
        let mut i: c_int;

        /*
         * Check for optional precision for methods other than .datetime() and
         * .date()
         */
        if (*jsp).type_ != jpiDatetime && (*jsp).type_ != jpiDate && (*jsp).content.arg != 0 {
            /* {T_ErrorSaveContext}: the other members are zero-initialized */
            let mut escontext: ErrorSaveContext = ErrorSaveContext {
                type_: T_ErrorSaveContext,
                error_occurred: false,
                details_wanted: false,
                error_data: null_mut(),
            };

            jspGetArg(jsp, &raw mut elem);

            if elem.type_ != jpiNumeric {
                elog!(
                    ERROR,
                    "invalid jsonpath item type for %s argument",
                    jspOperationName((*jsp).type_)
                );
            }

            time_precision = numeric_int4_safe(
                jspGetNumeric(&raw mut elem),
                &raw mut escontext as *mut Node,
            );
            if escontext.error_occurred {
                RETURN_ERROR!(
                    cxt,
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_INVALID_ARGUMENT_FOR_SQL_JSON_DATETIME_FUNCTION),
                        errmsg!(
                            "time precision of jsonpath item method .%s() is out of range for type integer",
                            jspOperationName((*jsp).type_)
                        )
                    )
                );
            }
        }

        /* loop until datetime format fits */
        i = 0;
        while (i as usize) < fmt_str.len() {
            /* {T_ErrorSaveContext}: the other members are zero-initialized */
            let mut escontext: ErrorSaveContext = ErrorSaveContext {
                type_: T_ErrorSaveContext,
                error_occurred: false,
                details_wanted: false,
                error_data: null_mut(),
            };

            if fmt_txt[i as usize].is_null() {
                let oldcxt: MemoryContext = MemoryContextSwitchTo(TopMemoryContext);

                fmt_txt[i as usize] = cstring_to_text(fmt_str[i as usize].as_ptr());
                MemoryContextSwitchTo(oldcxt);
            }

            value = parse_datetime(
                datetime,
                fmt_txt[i as usize],
                collid,
                true,
                &raw mut typid,
                &raw mut typmod,
                &raw mut tz,
                &raw mut escontext as *mut Node,
            );

            if !escontext.error_occurred {
                res = jperOk;
                break;
            }
            i += 1;
        }

        if res == jperNotFound {
            if (*jsp).type_ == jpiDatetime {
                RETURN_ERROR!(
                    cxt,
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_INVALID_ARGUMENT_FOR_SQL_JSON_DATETIME_FUNCTION),
                        errmsg!(
                            "%s format is not recognized: \"%s\"",
                            c"datetime",
                            text_to_cstring(datetime)
                        ),
                        errhint!(
                            "Use a datetime template argument to specify the input data format."
                        )
                    )
                );
            } else {
                RETURN_ERROR!(
                    cxt,
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_INVALID_ARGUMENT_FOR_SQL_JSON_DATETIME_FUNCTION),
                        errmsg!(
                            "%s format is not recognized: \"%s\"",
                            jspOperationName((*jsp).type_),
                            text_to_cstring(datetime)
                        )
                    )
                );
            }
        }
    }

    /*
     * parse_datetime() processes the entire input string per the template or
     * ISO format and returns the Datum in best fitted datetime type.  So, if
     * this call is for a specific datatype, then we do the conversion here.
     * Throw an error for incompatible types.
     */
    match (*jsp).type_ {
        jpiDatetime => {} /* Nothing to do for DATETIME */
        jpiDate => {
            /* Convert result type to date */
            match typid {
                t if t == DATEOID as Oid => {} /* Nothing to do for DATE */
                t if t == TIMEOID as Oid || t == TIMETZOID as Oid => {
                    RETURN_ERROR!(
                        cxt,
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_INVALID_ARGUMENT_FOR_SQL_JSON_DATETIME_FUNCTION),
                            errmsg!(
                                "%s format is not recognized: \"%s\"",
                                c"date",
                                text_to_cstring(datetime)
                            )
                        )
                    );
                }
                t if t == TIMESTAMPOID as Oid => {
                    value = DirectFunctionCall1(timestamp_date, value);
                }
                t if t == TIMESTAMPTZOID as Oid => {
                    checkTimezoneIsUsedForCast(
                        (*cxt).useTz,
                        c"timestamptz".as_ptr(),
                        c"date".as_ptr(),
                    );
                    value = DirectFunctionCall1(timestamptz_date, value);
                }
                _ => {
                    elog!(ERROR, "type with oid %u not supported", typid);
                }
            }

            typid = DATEOID as Oid;
        }
        jpiTime => {
            /* Convert result type to time without time zone */
            match typid {
                t if t == DATEOID as Oid => {
                    RETURN_ERROR!(
                        cxt,
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_INVALID_ARGUMENT_FOR_SQL_JSON_DATETIME_FUNCTION),
                            errmsg!(
                                "%s format is not recognized: \"%s\"",
                                c"time",
                                text_to_cstring(datetime)
                            )
                        )
                    );
                }
                t if t == TIMEOID as Oid => {} /* Nothing to do for TIME */
                t if t == TIMETZOID as Oid => {
                    checkTimezoneIsUsedForCast((*cxt).useTz, c"timetz".as_ptr(), c"time".as_ptr());
                    value = DirectFunctionCall1(timetz_time, value);
                }
                t if t == TIMESTAMPOID as Oid => {
                    value = DirectFunctionCall1(timestamp_time, value);
                }
                t if t == TIMESTAMPTZOID as Oid => {
                    checkTimezoneIsUsedForCast(
                        (*cxt).useTz,
                        c"timestamptz".as_ptr(),
                        c"time".as_ptr(),
                    );
                    value = DirectFunctionCall1(timestamptz_time, value);
                }
                _ => {
                    elog!(ERROR, "type with oid %u not supported", typid);
                }
            }

            /* Force the user-given time precision, if any */
            if time_precision != -1 {
                let mut result: TimeADT;

                /* Get a warning when precision is reduced */
                time_precision = anytime_typmod_check(false, time_precision);
                result = DatumGetTimeADT(value);
                AdjustTimeForTypmod(&raw mut result, time_precision);
                value = TimeADTGetDatum(result);

                /* Update the typmod value with the user-given precision */
                typmod = time_precision;
            }

            typid = TIMEOID as Oid;
        }
        jpiTimeTz => {
            /* Convert result type to time with time zone */
            match typid {
                t if t == DATEOID as Oid || t == TIMESTAMPOID as Oid => {
                    RETURN_ERROR!(
                        cxt,
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_INVALID_ARGUMENT_FOR_SQL_JSON_DATETIME_FUNCTION),
                            errmsg!(
                                "%s format is not recognized: \"%s\"",
                                c"time_tz",
                                text_to_cstring(datetime)
                            )
                        )
                    );
                }
                t if t == TIMEOID as Oid => {
                    checkTimezoneIsUsedForCast((*cxt).useTz, c"time".as_ptr(), c"timetz".as_ptr());
                    value = DirectFunctionCall1(time_timetz, value);
                }
                t if t == TIMETZOID as Oid => {} /* Nothing to do for TIMETZ */
                t if t == TIMESTAMPTZOID as Oid => {
                    value = DirectFunctionCall1(timestamptz_timetz, value);
                }
                _ => {
                    elog!(ERROR, "type with oid %u not supported", typid);
                }
            }

            /* Force the user-given time precision, if any */
            if time_precision != -1 {
                let result: *mut TimeTzADT;

                /* Get a warning when precision is reduced */
                time_precision = anytime_typmod_check(true, time_precision);
                result = DatumGetTimeTzADTP(value);
                AdjustTimeForTypmod(&raw mut (*result).time, time_precision);
                value = TimeTzADTPGetDatum(result);

                /* Update the typmod value with the user-given precision */
                typmod = time_precision;
            }

            typid = TIMETZOID as Oid;
        }
        jpiTimestamp => {
            /* Convert result type to timestamp without time zone */
            match typid {
                t if t == DATEOID as Oid => {
                    value = DirectFunctionCall1(date_timestamp, value);
                }
                t if t == TIMEOID as Oid || t == TIMETZOID as Oid => {
                    RETURN_ERROR!(
                        cxt,
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_INVALID_ARGUMENT_FOR_SQL_JSON_DATETIME_FUNCTION),
                            errmsg!(
                                "%s format is not recognized: \"%s\"",
                                c"timestamp",
                                text_to_cstring(datetime)
                            )
                        )
                    );
                }
                t if t == TIMESTAMPOID as Oid => {} /* Nothing to do for TIMESTAMP */
                t if t == TIMESTAMPTZOID as Oid => {
                    checkTimezoneIsUsedForCast(
                        (*cxt).useTz,
                        c"timestamptz".as_ptr(),
                        c"timestamp".as_ptr(),
                    );
                    value = DirectFunctionCall1(timestamptz_timestamp, value);
                }
                _ => {
                    elog!(ERROR, "type with oid %u not supported", typid);
                }
            }

            /* Force the user-given time precision, if any */
            if time_precision != -1 {
                let mut result: Timestamp;
                /* {T_ErrorSaveContext}: the other members are zero-initialized */
                let mut escontext: ErrorSaveContext = ErrorSaveContext {
                    type_: T_ErrorSaveContext,
                    error_occurred: false,
                    details_wanted: false,
                    error_data: null_mut(),
                };

                /* Get a warning when precision is reduced */
                time_precision = anytimestamp_typmod_check(false, time_precision);
                result = DatumGetTimestamp(value);
                AdjustTimestampForTypmod(
                    &raw mut result,
                    time_precision,
                    &raw mut escontext as *mut Node,
                );
                if escontext.error_occurred {
                    /* should not happen */
                    RETURN_ERROR!(
                        cxt,
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_INVALID_ARGUMENT_FOR_SQL_JSON_DATETIME_FUNCTION),
                            errmsg!(
                                "time precision of jsonpath item method .%s() is invalid",
                                jspOperationName((*jsp).type_)
                            )
                        )
                    );
                }
                value = TimestampGetDatum(result);

                /* Update the typmod value with the user-given precision */
                typmod = time_precision;
            }

            typid = TIMESTAMPOID as Oid;
        }
        jpiTimestampTz => {
            let mut tm: pg_tm = zeroed(); /* uninitialized in the C */
            let mut fsec: fsec_t = 0; /* uninitialized in the C */

            /* Convert result type to timestamp with time zone */
            match typid {
                t if t == DATEOID as Oid => {
                    checkTimezoneIsUsedForCast(
                        (*cxt).useTz,
                        c"date".as_ptr(),
                        c"timestamptz".as_ptr(),
                    );

                    /*
                     * Get the timezone value explicitly since JsonbValue
                     * keeps that separate.
                     */
                    j2date(
                        DatumGetDateADT(value).wrapping_add(POSTGRES_EPOCH_JDATE),
                        &raw mut tm.tm_year,
                        &raw mut tm.tm_mon,
                        &raw mut tm.tm_mday,
                    );
                    tm.tm_hour = 0;
                    tm.tm_min = 0;
                    tm.tm_sec = 0;
                    tz = DetermineTimeZoneOffset(&raw mut tm, session_timezone);

                    value = DirectFunctionCall1(date_timestamptz, value);
                }
                t if t == TIMEOID as Oid || t == TIMETZOID as Oid => {
                    RETURN_ERROR!(
                        cxt,
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_INVALID_ARGUMENT_FOR_SQL_JSON_DATETIME_FUNCTION),
                            errmsg!(
                                "%s format is not recognized: \"%s\"",
                                c"timestamp_tz",
                                text_to_cstring(datetime)
                            )
                        )
                    );
                }
                t if t == TIMESTAMPOID as Oid => {
                    checkTimezoneIsUsedForCast(
                        (*cxt).useTz,
                        c"timestamp".as_ptr(),
                        c"timestamptz".as_ptr(),
                    );

                    /*
                     * Get the timezone value explicitly since JsonbValue
                     * keeps that separate.
                     */
                    if timestamp2tm(
                        DatumGetTimestamp(value),
                        null_mut(),
                        &raw mut tm,
                        &raw mut fsec,
                        null_mut(),
                        null_mut(),
                    ) == 0
                    {
                        tz = DetermineTimeZoneOffset(&raw mut tm, session_timezone);
                    }

                    value = DirectFunctionCall1(timestamp_timestamptz, value);
                }
                t if t == TIMESTAMPTZOID as Oid => {} /* Nothing to do for TIMESTAMPTZ */
                _ => {
                    elog!(ERROR, "type with oid %u not supported", typid);
                }
            }

            /* Force the user-given time precision, if any */
            if time_precision != -1 {
                let mut result: Timestamp;
                /* {T_ErrorSaveContext}: the other members are zero-initialized */
                let mut escontext: ErrorSaveContext = ErrorSaveContext {
                    type_: T_ErrorSaveContext,
                    error_occurred: false,
                    details_wanted: false,
                    error_data: null_mut(),
                };

                /* Get a warning when precision is reduced */
                time_precision = anytimestamp_typmod_check(true, time_precision);
                result = DatumGetTimestampTz(value);
                AdjustTimestampForTypmod(
                    &raw mut result,
                    time_precision,
                    &raw mut escontext as *mut Node,
                );
                if escontext.error_occurred {
                    /* should not happen */
                    RETURN_ERROR!(
                        cxt,
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_INVALID_ARGUMENT_FOR_SQL_JSON_DATETIME_FUNCTION),
                            errmsg!(
                                "time precision of jsonpath item method .%s() is invalid",
                                jspOperationName((*jsp).type_)
                            )
                        )
                    );
                }
                value = TimestampTzGetDatum(result);

                /* Update the typmod value with the user-given precision */
                typmod = time_precision;
            }

            typid = TIMESTAMPTZOID as Oid;
        }
        _ => {
            elog!(
                ERROR,
                "unrecognized jsonpath item type: %d",
                (*jsp).type_ as c_int
            );
        }
    }

    pfree(datetime as *mut c_void);

    if jperIsError(res) {
        return res;
    }

    hasNext = jspGetNext(jsp, &raw mut elem);

    if !hasNext && found.is_null() {
        return res;
    }

    jbv.type_ = jbvDatetime;
    jbv.val.datetime.value = value;
    jbv.val.datetime.typid = typid;
    jbv.val.datetime.typmod = typmod;
    jbv.val.datetime.tz = tz;

    executeNextItem(cxt, jsp, &raw mut elem, &raw mut jbv, found)
}

/*
 * Implementation of .upper(), .lower() et al. string methods,
 * that forward their actual implementation to internal functions.
 */
unsafe fn executeStringInternalMethod(
    cxt: *mut JsonPathExecContext,
    jsp: *mut JsonPathItem,
    mut jb: *mut JsonbValue,
    found: *mut JsonValueList,
) -> JsonPathExecResult {
    pg_func!(executeStringInternalMethod);
    let mut jbv: JsonbValue = zeroed(); /* uninitialized in the C */
    let hasNext: bool;
    let mut res: JsonPathExecResult = jperNotFound;
    let mut elem: JsonPathItem = zeroed(); /* uninitialized in the C */
    let str: Datum; /* Datum representation for the current string
     * value. The first argument to internal
     * functions */
    #[allow(unused_assignments)] /* the C's initializer; every case assigns or raises */
    let mut resStr: *mut c_char = null_mut();

    Assert!(
        (*jsp).type_ == jpiStrReplace
            || (*jsp).type_ == jpiStrLower
            || (*jsp).type_ == jpiStrUpper
            || (*jsp).type_ == jpiStrLtrim
            || (*jsp).type_ == jpiStrRtrim
            || (*jsp).type_ == jpiStrBtrim
            || (*jsp).type_ == jpiStrInitcap
            || (*jsp).type_ == jpiStrSplitPart
    );

    jb = getScalar(jb, jbvString);
    if jb.is_null() {
        RETURN_ERROR!(
            cxt,
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!(
                    "jsonpath item method .%s() can only be applied to a string",
                    jspOperationName((*jsp).type_)
                )
            )
        );
    }

    str = PointerGetDatum(cstring_to_text_with_len(
        (*jb).val.string.val,
        (*jb).val.string.len,
    ));

    /* Dispatch to the appropriate internal string function */
    match (*jsp).type_ {
        jpiStrReplace => {
            let from_str: *mut c_char;
            let to_str: *mut c_char;

            jspGetLeftArg(jsp, &raw mut elem);
            if elem.type_ != jpiString {
                elog!(ERROR, "invalid jsonpath item type for .replace() from");
            }

            from_str = jspGetString(&raw mut elem, null_mut());

            jspGetRightArg(jsp, &raw mut elem);
            if elem.type_ != jpiString {
                elog!(ERROR, "invalid jsonpath item type for .replace() to");
            }

            to_str = jspGetString(&raw mut elem, null_mut());

            resStr = TextDatumGetCString(DirectFunctionCall3Coll(
                Some(replace_text),
                DEFAULT_COLLATION_OID as Oid,
                str,
                CStringGetTextDatum(from_str),
                CStringGetTextDatum(to_str),
            ));
        }
        jpiStrLower => {
            resStr = TextDatumGetCString(DirectFunctionCall1Coll(
                Some(lower),
                DEFAULT_COLLATION_OID as Oid,
                str,
            ));
        }
        jpiStrUpper => {
            resStr = TextDatumGetCString(DirectFunctionCall1Coll(
                Some(upper),
                DEFAULT_COLLATION_OID as Oid,
                str,
            ));
        }
        jpiStrLtrim | jpiStrRtrim | jpiStrBtrim => {
            let mut func1: PGFunction = None;
            let mut func2: PGFunction = None;

            match (*jsp).type_ {
                jpiStrLtrim => {
                    func1 = Some(ltrim1);
                    func2 = Some(ltrim);
                }
                jpiStrRtrim => {
                    func1 = Some(rtrim1);
                    func2 = Some(rtrim);
                }
                jpiStrBtrim => {
                    func1 = Some(btrim1);
                    func2 = Some(btrim);
                }
                _ => {}
            }

            if (*jsp).content.arg != 0 {
                let characters_str: *mut c_char;

                jspGetArg(jsp, &raw mut elem);
                if elem.type_ != jpiString {
                    elog!(
                        ERROR,
                        "invalid jsonpath item type for .%s() argument",
                        jspOperationName((*jsp).type_)
                    );
                }

                characters_str = jspGetString(&raw mut elem, null_mut());
                resStr = TextDatumGetCString(DirectFunctionCall2Coll(
                    func2,
                    DEFAULT_COLLATION_OID as Oid,
                    str,
                    CStringGetTextDatum(characters_str),
                ));
            } else {
                resStr = TextDatumGetCString(DirectFunctionCall1Coll(
                    func1,
                    DEFAULT_COLLATION_OID as Oid,
                    str,
                ));
            }
        }

        jpiStrInitcap => {
            resStr = TextDatumGetCString(DirectFunctionCall1Coll(
                Some(initcap),
                DEFAULT_COLLATION_OID as Oid,
                str,
            ));
        }
        jpiStrSplitPart => {
            let from_str: *mut c_char;
            let n: int32;
            /* {T_ErrorSaveContext}: the other members are zero-initialized */
            let mut escontext: ErrorSaveContext = ErrorSaveContext {
                type_: T_ErrorSaveContext,
                error_occurred: false,
                details_wanted: false,
                error_data: null_mut(),
            };

            jspGetLeftArg(jsp, &raw mut elem);
            if elem.type_ != jpiString {
                elog!(ERROR, "invalid jsonpath item type for .split_part()");
            }

            from_str = jspGetString(&raw mut elem, null_mut());

            jspGetRightArg(jsp, &raw mut elem);
            if elem.type_ != jpiNumeric {
                elog!(ERROR, "invalid jsonpath item type for .split_part()");
            }

            n = numeric_int4_safe(
                jspGetNumeric(&raw mut elem),
                &raw mut escontext as *mut Node,
            );
            if escontext.error_occurred {
                RETURN_ERROR!(
                    cxt,
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                        errmsg!(
                            "field position of jsonpath item method .%s() is out of range for type integer",
                            jspOperationName((*jsp).type_)
                        )
                    )
                );
            }

            if n == 0 {
                RETURN_ERROR!(
                    cxt,
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                        errmsg!(
                            "field position of jsonpath item method .%s() must not be zero",
                            jspOperationName((*jsp).type_)
                        )
                    )
                );
            }

            resStr = TextDatumGetCString(DirectFunctionCall3Coll(
                Some(split_part),
                DEFAULT_COLLATION_OID as Oid,
                str,
                CStringGetTextDatum(from_str),
                Int32GetDatum(n),
            ));
        }
        _ => {
            elog!(
                ERROR,
                "unsupported jsonpath item type: %d",
                (*jsp).type_ as c_int
            );
        }
    }

    if !resStr.is_null() {
        res = jperOk;
    }

    hasNext = jspGetNext(jsp, &raw mut elem);

    if !hasNext && found.is_null() {
        return res;
    }

    jbv.type_ = jbvString;
    jbv.val.string.val = resStr;
    jbv.val.string.len = strlen(resStr) as c_int;

    executeNextItem(cxt, jsp, &raw mut elem, &raw mut jbv, found)
}

/*
 * Implementation of .keyvalue() method.
 *
 * .keyvalue() method returns a sequence of object's key-value pairs in the
 * following format: '{ "key": key, "value": value, "id": id }'.
 *
 * "id" field is an object identifier which is constructed from the two parts:
 * base object id and its binary offset in base object's jsonb:
 * id = 10000000000 * base_object_id + obj_offset_in_base_object
 *
 * 10000000000 (10^10) -- is a first round decimal number greater than 2^32
 * (maximal offset in jsonb).  Decimal multiplier is used here to improve the
 * readability of identifiers.
 *
 * Base object is usually a root object of the path: context item '$' or path
 * variable '$var', literals can't produce objects for now.  But if the path
 * contains generated objects (.keyvalue() itself, for example), then they
 * become base object for the subsequent .keyvalue().
 *
 * Id of '$' is 0. Id of '$var' is its ordinal (positive) number in the list
 * of variables (see getJsonPathVariable()).  Ids for generated objects
 * are assigned using global counter JsonPathExecContext.lastGeneratedObjectId.
 */
unsafe fn executeKeyValueMethod(
    cxt: *mut JsonPathExecContext,
    jsp: *mut JsonPathItem,
    jb: *mut JsonbValue,
    found: *mut JsonValueList,
) -> JsonPathExecResult {
    pg_func!(executeKeyValueMethod);
    let mut res: JsonPathExecResult = jperNotFound;
    let mut next: JsonPathItem = zeroed(); /* uninitialized in the C */
    let jbc: *mut JsonbContainer;
    let mut key: JsonbValue = zeroed(); /* uninitialized in the C */
    let mut val: JsonbValue = zeroed(); /* uninitialized in the C */
    let mut idval: JsonbValue = zeroed(); /* uninitialized in the C */
    let mut keystr: JsonbValue = zeroed(); /* uninitialized in the C */
    let mut valstr: JsonbValue = zeroed(); /* uninitialized in the C */
    let mut idstr: JsonbValue = zeroed(); /* uninitialized in the C */
    let mut it: *mut JsonbIterator;
    let mut tok: JsonbIteratorToken;
    let mut id: int64;
    let hasNext: bool;

    if JsonbType(jb) != jbvObject as c_int || (*jb).type_ != jbvBinary {
        RETURN_ERROR!(
            cxt,
            ereport!(
                ERROR,
                errcode(ERRCODE_SQL_JSON_OBJECT_NOT_FOUND),
                errmsg!(
                    "jsonpath item method .%s() can only be applied to an object",
                    jspOperationName((*jsp).type_)
                )
            )
        );
    }

    jbc = (*jb).val.binary.data;

    if JsonContainerSize(jbc) == 0 {
        return jperNotFound; /* no key-value pairs */
    }

    hasNext = jspGetNext(jsp, &raw mut next);

    keystr.type_ = jbvString;
    keystr.val.string.val = c"key".as_ptr() as *mut c_char;
    keystr.val.string.len = 3;

    valstr.type_ = jbvString;
    valstr.val.string.val = c"value".as_ptr() as *mut c_char;
    valstr.val.string.len = 5;

    idstr.type_ = jbvString;
    idstr.val.string.val = c"id".as_ptr() as *mut c_char;
    idstr.val.string.len = 2;

    /*
     * construct object id from its base object and offset inside that
     *
     * The C subtracts the two char pointers; the difference of their
     * addresses is that, without assuming they point into one object.
     */
    id = if (*jb).type_ != jbvBinary {
        0
    } else {
        (jbc as *mut c_char as isize).wrapping_sub((*cxt).baseObject.jbc as *mut c_char as isize)
            as int64
    };
    id = id.wrapping_add(((*cxt).baseObject.id as int64).wrapping_mul(10000000000_i64)); /* INT64CONST(10000000000) */

    idval.type_ = jbvNumeric;
    idval.val.numeric = int64_to_numeric(id);

    it = JsonbIteratorInit(jbc);

    loop {
        tok = JsonbIteratorNext(&raw mut it, &raw mut key, true);
        if tok == WJB_DONE {
            break;
        }

        let baseObject: JsonBaseObjectInfo;
        let mut obj: JsonbValue = zeroed(); /* uninitialized in the C */
        let mut ps: JsonbInState = zeroed(); /* uninitialized in the C */
        let jsonb: *mut Jsonb;

        if tok != WJB_KEY {
            continue;
        }

        res = jperOk;

        if !hasNext && found.is_null() {
            break;
        }

        tok = JsonbIteratorNext(&raw mut it, &raw mut val, true);
        Assert!(tok == WJB_VALUE);

        memset(&raw mut ps as *mut c_void, 0, size_of::<JsonbInState>());

        pushJsonbValue(&raw mut ps, WJB_BEGIN_OBJECT, null_mut());

        pushJsonbValue(&raw mut ps, WJB_KEY, &raw mut keystr);
        pushJsonbValue(&raw mut ps, WJB_VALUE, &raw mut key);

        pushJsonbValue(&raw mut ps, WJB_KEY, &raw mut valstr);
        pushJsonbValue(&raw mut ps, WJB_VALUE, &raw mut val);

        pushJsonbValue(&raw mut ps, WJB_KEY, &raw mut idstr);
        pushJsonbValue(&raw mut ps, WJB_VALUE, &raw mut idval);

        pushJsonbValue(&raw mut ps, WJB_END_OBJECT, null_mut());

        jsonb = JsonbValueToJsonb(ps.result);

        JsonbInitBinary(&raw mut obj, jsonb);

        /* cxt->lastGeneratedObjectId++ */
        let lastGeneratedObjectId: c_int = (*cxt).lastGeneratedObjectId;
        (*cxt).lastGeneratedObjectId = lastGeneratedObjectId.wrapping_add(1);
        baseObject = setBaseObject(cxt, &raw mut obj, lastGeneratedObjectId);

        res = executeNextItem(cxt, jsp, &raw mut next, &raw mut obj, found);

        (*cxt).baseObject = baseObject;

        if jperIsError(res) {
            return res;
        }

        if res == jperOk && found.is_null() {
            break;
        }
    }

    res
}

/*
 * Convert boolean execution status 'res' to a boolean JSON item and execute
 * next jsonpath.
 */
unsafe fn appendBoolResult(
    cxt: *mut JsonPathExecContext,
    jsp: *mut JsonPathItem,
    found: *mut JsonValueList,
    res: JsonPathBool,
) -> JsonPathExecResult {
    let mut next: JsonPathItem = zeroed(); /* uninitialized in the C */
    let mut jbv: JsonbValue = zeroed(); /* uninitialized in the C */

    if !jspGetNext(jsp, &raw mut next) && found.is_null() {
        return jperOk; /* found singleton boolean value */
    }

    if res == jpbUnknown {
        jbv.type_ = jbvNull;
    } else {
        jbv.type_ = jbvBool;
        jbv.val.boolean = res == jpbTrue;
    }

    executeNextItem(cxt, jsp, &raw mut next, &raw mut jbv, found)
}

/*
 * Convert jsonpath's scalar or variable node to actual jsonb value.
 *
 * If node is a variable then its id returned, otherwise 0 returned.
 */
unsafe fn getJsonPathItem(
    cxt: *mut JsonPathExecContext,
    item: *mut JsonPathItem,
    value: *mut JsonbValue,
) {
    pg_func!(getJsonPathItem);

    match (*item).type_ {
        jpiNull => {
            (*value).type_ = jbvNull;
        }
        jpiBool => {
            (*value).type_ = jbvBool;
            (*value).val.boolean = jspGetBool(item);
        }
        jpiNumeric => {
            (*value).type_ = jbvNumeric;
            (*value).val.numeric = jspGetNumeric(item);
        }
        jpiString => {
            (*value).type_ = jbvString;
            (*value).val.string.val = jspGetString(item, &raw mut (*value).val.string.len);
        }
        jpiVariable => {
            getJsonPathVariable(cxt, item, value);
        }
        _ => {
            elog!(ERROR, "unexpected jsonpath item type");
        }
    }
}

/*
 * Returns the computed value of a JSON path variable with given name.
 *
 * Called through JsonPathGetVarCallback, so it has the C ABI.
 */
unsafe extern "C" fn GetJsonPathVar(
    cxt: *mut c_void,
    varName: *mut c_char,
    varNameLen: c_int,
    baseObject: *mut JsonbValue,
    baseObjectId: *mut c_int,
) -> *mut JsonbValue {
    let mut var: *mut JsonPathVariable = null_mut();
    let vars: *mut List = cxt as *mut List;
    let mut lc: *mut ListCell;
    let result: *mut JsonbValue;
    let mut id: c_int = 1;

    foreach!(lc, vars, {
        let curvar: *mut JsonPathVariable = *lfirst(lc) as *mut JsonPathVariable;

        if (*curvar).namelen == varNameLen
            && strncmp((*curvar).name, varName, varNameLen as usize) == 0
        {
            var = curvar;
            break;
        }

        id += 1;
    });

    if var.is_null() {
        *baseObjectId = -1;
        return null_mut();
    }

    result = palloc_object::<JsonbValue>();
    if (*var).isnull {
        *baseObjectId = 0;
        (*result).type_ = jbvNull;
    } else {
        JsonItemFromDatum((*var).value, (*var).typid, (*var).typmod, result);
    }

    *baseObject = *result;
    *baseObjectId = id;

    result
}

/* Called through JsonPathCountVarsCallback, so it has the C ABI. */
unsafe extern "C" fn CountJsonPathVars(cxt: *mut c_void) -> c_int {
    let vars: *mut List = cxt as *mut List;

    list_length(vars)
}

/*
 * Initialize JsonbValue to pass to jsonpath executor from given
 * datum value of the specified type.
 */
unsafe fn JsonItemFromDatum(val: Datum, typid: Oid, typmod: int32, res: *mut JsonbValue) {
    pg_func!(JsonItemFromDatum);

    match typid {
        t if t == BOOLOID as Oid => {
            (*res).type_ = jbvBool;
            (*res).val.boolean = DatumGetBool(val);
        }
        t if t == NUMERICOID as Oid => {
            JsonbValueInitNumericDatum(res, val);
        }
        t if t == INT2OID as Oid => {
            JsonbValueInitNumericDatum(res, DirectFunctionCall1(int2_numeric, val));
        }
        t if t == INT4OID as Oid => {
            JsonbValueInitNumericDatum(res, DirectFunctionCall1(int4_numeric, val));
        }
        t if t == INT8OID as Oid => {
            JsonbValueInitNumericDatum(res, DirectFunctionCall1(int8_numeric, val));
        }
        t if t == FLOAT4OID as Oid => {
            JsonbValueInitNumericDatum(res, DirectFunctionCall1(float4_numeric, val));
        }
        t if t == FLOAT8OID as Oid => {
            JsonbValueInitNumericDatum(res, DirectFunctionCall1(float8_numeric, val));
        }
        t if t == TEXTOID as Oid || t == VARCHAROID as Oid || t == BPCHAROID as Oid => {
            /*
             * Note that bpchar values keep their padding, as in
             * to_jsonb()
             */
            let txt: *mut text = DatumGetTextPP(val);

            (*res).type_ = jbvString;
            (*res).val.string.val = VARDATA_ANY(txt);
            (*res).val.string.len = VARSIZE_ANY_EXHDR(txt) as c_int;
        }
        t if t == NAMEOID as Oid => {
            let str: *mut c_char = NameStr(DatumGetName(val));

            (*res).type_ = jbvString;
            (*res).val.string.val = str;
            (*res).val.string.len = strlen(str) as c_int;
        }
        t if t == DATEOID as Oid
            || t == TIMEOID as Oid
            || t == TIMETZOID as Oid
            || t == TIMESTAMPOID as Oid
            || t == TIMESTAMPTZOID as Oid =>
        {
            (*res).type_ = jbvDatetime;
            (*res).val.datetime.value = val;
            (*res).val.datetime.typid = typid;
            (*res).val.datetime.typmod = typmod;
            (*res).val.datetime.tz = 0;
        }
        t if t == JSONBOID as Oid => {
            let jbv: *mut JsonbValue = res;
            let jb: *mut Jsonb = DatumGetJsonbP(val);

            if JsonContainerIsScalar(&raw const (*jb).root) {
                let result: bool; /* PG_USED_FOR_ASSERTS_ONLY */

                result = JsonbExtractScalar(&raw mut (*jb).root, jbv);
                Assert!(result);
                let _ = result;
            } else {
                JsonbInitBinary(jbv, jb);
            }
        }
        t if t == JSONOID as Oid => {
            let txt: *mut text = DatumGetTextP(val);
            let str: *mut c_char = text_to_cstring(txt);
            let jb: *mut Jsonb;

            jb = DatumGetJsonbP(DirectFunctionCall1(jsonb_in, CStringGetDatum(str)));
            pfree(str as *mut c_void);

            JsonItemFromDatum(JsonbPGetDatum(jb), JSONBOID as Oid, -1, res);
        }
        _ => {
            let mut typcategory: c_char = 0; /* uninitialized in the C */
            let mut typispreferred: bool = false; /* uninitialized in the C */

            /*
             * transformJsonValueExpr() passes values of any type of the
             * string category as they are, so handle those not covered
             * above (such as extension types) using their output
             * function, as to_jsonb() does.
             */
            get_type_category_preferred(typid, &raw mut typcategory, &raw mut typispreferred);
            if typcategory == TYPCATEGORY_STRING as c_char {
                let mut typoutput: Oid = 0; /* uninitialized in the C */
                let mut typisvarlena: bool = false; /* uninitialized in the C */
                let str: *mut c_char;

                getTypeOutputInfo(typid, &raw mut typoutput, &raw mut typisvarlena);
                str = OidOutputFunctionCall(typoutput, val);

                (*res).type_ = jbvString;
                (*res).val.string.val = str;
                (*res).val.string.len = strlen(str) as c_int;
                return;
            }

            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!(
                    "could not convert value of type %s to jsonpath",
                    format_type_be(typid)
                )
            );
        }
    }
}

/* Initialize numeric value from the given datum */
unsafe fn JsonbValueInitNumericDatum(jbv: *mut JsonbValue, num: Datum) {
    (*jbv).type_ = jbvNumeric;
    (*jbv).val.numeric = DatumGetNumeric(num);
}

/*
 * Get the value of variable passed to jsonpath executor
 */
unsafe fn getJsonPathVariable(
    cxt: *mut JsonPathExecContext,
    variable: *mut JsonPathItem,
    value: *mut JsonbValue,
) {
    pg_func!(getJsonPathVariable);
    let varName: *mut c_char;
    let mut varNameLength: c_int = 0; /* uninitialized in the C */
    let mut baseObject: JsonbValue = zeroed(); /* uninitialized in the C */
    let mut baseObjectId: c_int = 0; /* uninitialized in the C */
    let v: *mut JsonbValue;

    Assert!((*variable).type_ == jpiVariable);
    varName = jspGetString(variable, &raw mut varNameLength);

    if (*cxt).vars.is_null() || {
        v = (*cxt).getVar.unwrap_unchecked()(
            (*cxt).vars,
            varName,
            varNameLength,
            &raw mut baseObject,
            &raw mut baseObjectId,
        );
        v.is_null()
    } {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!(
                "could not find jsonpath variable \"%s\"",
                pnstrdup(varName, varNameLength as Size)
            )
        );
    }

    if baseObjectId > 0 {
        *value = *v;
        setBaseObject(cxt, &raw mut baseObject, baseObjectId);
    }
}

/*
 * Definition of JsonPathGetVarCallback for when JsonPathExecContext.vars
 * is specified as a jsonb value.
 *
 * Called through JsonPathGetVarCallback, so it has the C ABI.
 */
unsafe extern "C" fn getJsonPathVariableFromJsonb(
    varsJsonb: *mut c_void,
    varName: *mut c_char,
    varNameLength: c_int,
    baseObject: *mut JsonbValue,
    baseObjectId: *mut c_int,
) -> *mut JsonbValue {
    let vars: *mut Jsonb = varsJsonb as *mut Jsonb;
    let mut tmp: JsonbValue = zeroed(); /* uninitialized in the C */
    let result: *mut JsonbValue;

    tmp.type_ = jbvString;
    tmp.val.string.val = varName;
    tmp.val.string.len = varNameLength;

    result = findJsonbValueFromContainer(&raw mut (*vars).root, JB_FOBJECT as uint32, &raw mut tmp);

    if result.is_null() {
        *baseObjectId = -1;
        return null_mut();
    }

    *baseObjectId = 1;
    JsonbInitBinary(baseObject, vars);

    result
}

/*
 * Definition of JsonPathCountVarsCallback for when JsonPathExecContext.vars
 * is specified as a jsonb value.
 *
 * Called through JsonPathCountVarsCallback, so it has the C ABI.
 */
unsafe extern "C" fn countVariablesFromJsonb(varsJsonb: *mut c_void) -> c_int {
    pg_func!(countVariablesFromJsonb);
    let vars: *mut Jsonb = varsJsonb as *mut Jsonb;

    if !vars.is_null() && !JsonContainerIsObject(&raw const (*vars).root) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("\"vars\" argument is not an object"),
            errdetail!(
                "Jsonpath parameters should be encoded as key-value pairs of \"vars\" object."
            )
        );
    }

    /* count of base objects */
    if !vars.is_null() { 1 } else { 0 }
}

/**************** Support functions for JsonPath execution *****************/

/*
 * Returns the size of an array item, or -1 if item is not an array.
 */
unsafe fn JsonbArraySize(jb: *mut JsonbValue) -> c_int {
    Assert!((*jb).type_ != jbvArray);

    if (*jb).type_ == jbvBinary {
        let jbc: *mut JsonbContainer = (*jb).val.binary.data;

        if JsonContainerIsArray(jbc) && !JsonContainerIsScalar(jbc) {
            return JsonContainerSize(jbc) as c_int;
        }
    }

    -1
}

/*
 * Comparison predicate callback.
 *
 * Called through JsonPathPredicateCallback, so it has the C ABI.
 */
unsafe extern "C" fn executeComparison(
    cmp: *mut JsonPathItem,
    lv: *mut JsonbValue,
    rv: *mut JsonbValue,
    p: *mut c_void,
) -> JsonPathBool {
    let cxt: *mut JsonPathExecContext = p as *mut JsonPathExecContext;

    compareItems((*cmp).type_ as int32, lv, rv, (*cxt).useTz)
}

/*
 * Perform per-byte comparison of two strings.
 */
unsafe fn binaryCompareStrings(
    s1: *const c_char,
    len1: c_int,
    s2: *const c_char,
    len2: c_int,
) -> c_int {
    let cmp: c_int;

    cmp = memcmp(
        s1 as *const c_void,
        s2 as *const c_void,
        Min(len1, len2) as usize,
    );

    if cmp != 0 {
        return cmp;
    }

    if len1 == len2 {
        return 0;
    }

    if len1 < len2 { -1 } else { 1 }
}

/*
 * Compare two strings in the current server encoding using Unicode codepoint
 * collation.
 */
unsafe fn compareStrings(
    mbstr1: *const c_char,
    mblen1: c_int,
    mbstr2: *const c_char,
    mblen2: c_int,
) -> c_int {
    if GetDatabaseEncoding() == PG_SQL_ASCII as c_int || GetDatabaseEncoding() == PG_UTF8 as c_int {
        /*
         * It's known property of UTF-8 strings that their per-byte comparison
         * result matches codepoints comparison result.  ASCII can be
         * considered as special case of UTF-8.
         */
        binaryCompareStrings(mbstr1, mblen1, mbstr2, mblen2)
    } else {
        let utf8str1: *mut c_char;
        let utf8str2: *mut c_char;
        let cmp: c_int;
        let utf8len1: c_int;
        let utf8len2: c_int;

        /*
         * We have to convert other encodings to UTF-8 first, then compare.
         * Input strings may be not null-terminated and pg_server_to_any() may
         * return them "as is".  So, use strlen() only if there is real
         * conversion.
         */
        utf8str1 = pg_server_to_any(mbstr1, mblen1, PG_UTF8 as c_int);
        utf8str2 = pg_server_to_any(mbstr2, mblen2, PG_UTF8 as c_int);
        /* the conditional expression has type size_t, assigned to an int */
        utf8len1 = (if core::ptr::eq(mbstr1, utf8str1) {
            mblen1 as usize
        } else {
            strlen(utf8str1)
        }) as c_int;
        utf8len2 = (if core::ptr::eq(mbstr2, utf8str2) {
            mblen2 as usize
        } else {
            strlen(utf8str2)
        }) as c_int;

        cmp = binaryCompareStrings(utf8str1, utf8len1, utf8str2, utf8len2);

        /*
         * If pg_server_to_any() did no real conversion, then we actually
         * compared original strings.  So, we already done.
         */
        if core::ptr::eq(mbstr1, utf8str1) && core::ptr::eq(mbstr2, utf8str2) {
            return cmp;
        }

        /* Free memory if needed */
        if !core::ptr::eq(mbstr1, utf8str1) {
            pfree(utf8str1 as *mut c_void);
        }
        if !core::ptr::eq(mbstr2, utf8str2) {
            pfree(utf8str2 as *mut c_void);
        }

        /*
         * When all Unicode codepoints are equal, return result of binary
         * comparison.  In some edge cases, same characters may have different
         * representations in encoding.  Then our behavior could diverge from
         * standard.  However, that allow us to do simple binary comparison
         * for "==" operator, which is performance critical in typical cases.
         * In future to implement strict standard conformance, we can do
         * normalization of input JSON strings.
         */
        if cmp == 0 {
            binaryCompareStrings(mbstr1, mblen1, mbstr2, mblen2)
        } else {
            cmp
        }
    }
}

/*
 * Compare two SQL/JSON items using comparison operation 'op'.
 */
unsafe fn compareItems(
    op: int32,
    jb1: *mut JsonbValue,
    jb2: *mut JsonbValue,
    useTz: bool,
) -> JsonPathBool {
    pg_func!(compareItems);
    let cmp: c_int;
    let res: bool;

    if (*jb1).type_ != (*jb2).type_ {
        if (*jb1).type_ == jbvNull || (*jb2).type_ == jbvNull {
            /*
             * Equality and order comparison of nulls to non-nulls returns
             * always false, but inequality comparison returns true.
             */
            return if op as c_uint == jpiNotEqual {
                jpbTrue
            } else {
                jpbFalse
            };
        }

        /* Non-null items of different types are not comparable. */
        return jpbUnknown;
    }

    match (*jb1).type_ {
        jbvNull => {
            cmp = 0;
        }
        jbvBool => {
            cmp = if (*jb1).val.boolean == (*jb2).val.boolean {
                0
            } else if (*jb1).val.boolean {
                1
            } else {
                -1
            };
        }
        jbvNumeric => {
            cmp = compareNumeric((*jb1).val.numeric, (*jb2).val.numeric);
        }
        jbvString => {
            if op as c_uint == jpiEqual {
                return if (*jb1).val.string.len != (*jb2).val.string.len
                    || memcmp(
                        (*jb1).val.string.val as *const c_void,
                        (*jb2).val.string.val as *const c_void,
                        (*jb1).val.string.len as usize,
                    ) != 0
                {
                    jpbFalse
                } else {
                    jpbTrue
                };
            }

            cmp = compareStrings(
                (*jb1).val.string.val,
                (*jb1).val.string.len,
                (*jb2).val.string.val,
                (*jb2).val.string.len,
            );
        }
        jbvDatetime => {
            let mut cast_error: bool = false; /* uninitialized in the C */

            cmp = compareDatetime(
                (*jb1).val.datetime.value,
                (*jb1).val.datetime.typid,
                (*jb2).val.datetime.value,
                (*jb2).val.datetime.typid,
                useTz,
                &raw mut cast_error,
            );

            if cast_error {
                return jpbUnknown;
            }
        }

        jbvBinary | jbvArray | jbvObject => {
            return jpbUnknown; /* non-scalars are not comparable */
        }

        _ => {
            elog!(ERROR, "invalid jsonb value type %d", (*jb1).type_ as c_int);
        }
    }

    /*
     * switch (op): the case labels are JsonPathItemType constants, compared
     * with the int32 op; no negative op can match one, as in the C.
     */
    match op as c_uint {
        jpiEqual => {
            res = cmp == 0;
        }
        jpiNotEqual => {
            res = cmp != 0;
        }
        jpiLess => {
            res = cmp < 0;
        }
        jpiGreater => {
            res = cmp > 0;
        }
        jpiLessOrEqual => {
            res = cmp <= 0;
        }
        jpiGreaterOrEqual => {
            res = cmp >= 0;
        }
        _ => {
            elog!(ERROR, "unrecognized jsonpath operation: %d", op);
            /* the C's "return jpbUnknown;" after this is unreachable */
        }
    }

    if res { jpbTrue } else { jpbFalse }
}

/* Compare two numerics */
unsafe fn compareNumeric(a: Numeric, b: Numeric) -> c_int {
    DatumGetInt32(DirectFunctionCall2(
        numeric_cmp,
        NumericGetDatum(a),
        NumericGetDatum(b),
    ))
}

unsafe fn copyJsonbValue(src: *mut JsonbValue) -> *mut JsonbValue {
    let dst: *mut JsonbValue = palloc_object::<JsonbValue>();

    *dst = *src;

    dst
}

/*
 * Execute array subscript expression and convert resulting numeric item to
 * the integer type with truncation.
 */
unsafe fn getArrayIndex(
    cxt: *mut JsonPathExecContext,
    jsp: *mut JsonPathItem,
    jb: *mut JsonbValue,
    index: *mut int32,
) -> JsonPathExecResult {
    pg_func!(getArrayIndex);
    let jbv: *mut JsonbValue;
    let mut found: JsonValueList = zeroed(); /* uninitialized in the C */
    let res: JsonPathExecResult;
    let numeric_index: Datum;
    /* {T_ErrorSaveContext}: the other members are zero-initialized */
    let mut escontext: ErrorSaveContext = ErrorSaveContext {
        type_: T_ErrorSaveContext,
        error_occurred: false,
        details_wanted: false,
        error_data: null_mut(),
    };

    JsonValueListInit(&raw mut found);

    res = executeItem(cxt, jsp, jb, &raw mut found);

    if jperIsError(res) {
        JsonValueListClear(&raw mut found);
        return res;
    }

    if !JsonValueListIsSingleton(&raw const found) || {
        jbv = getScalar(JsonValueListHead(&raw mut found), jbvNumeric);
        jbv.is_null()
    } {
        JsonValueListClear(&raw mut found);
        RETURN_ERROR!(
            cxt,
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_SQL_JSON_SUBSCRIPT),
                errmsg!("jsonpath array subscript is not a single numeric value")
            )
        );
    }

    numeric_index = DirectFunctionCall2(
        numeric_trunc,
        NumericGetDatum((*jbv).val.numeric),
        Int32GetDatum(0),
    );

    *index = numeric_int4_safe(
        DatumGetNumeric(numeric_index),
        &raw mut escontext as *mut Node,
    );

    JsonValueListClear(&raw mut found);

    if escontext.error_occurred {
        RETURN_ERROR!(
            cxt,
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_SQL_JSON_SUBSCRIPT),
                errmsg!("jsonpath array subscript is out of integer range")
            )
        );
    }

    jperOk
}

/* Save base object and its id needed for the execution of .keyvalue(). */
unsafe fn setBaseObject(
    cxt: *mut JsonPathExecContext,
    jbv: *mut JsonbValue,
    id: int32,
) -> JsonBaseObjectInfo {
    let baseObject: JsonBaseObjectInfo = (*cxt).baseObject;

    (*cxt).baseObject.jbc = if (*jbv).type_ != jbvBinary {
        null_mut()
    } else {
        (*jbv).val.binary.data
    };
    (*cxt).baseObject.id = id;

    baseObject
}

/*
 * JsonValueList support functions
 */

unsafe fn JsonValueListInit(jvl: *mut JsonValueList) {
    (*jvl).nitems = 0;
    (*jvl).maxitems = BASE_JVL_ITEMS;
    (*jvl).next = null_mut();
    (*jvl).last = jvl;
}

unsafe fn JsonValueListClear(jvl: *mut JsonValueList) {
    let mut nxt: *mut JsonValueList;

    /* Release any extra chunks */
    let mut chunk: *mut JsonValueList = (*jvl).next;
    while !chunk.is_null() {
        nxt = (*chunk).next;
        pfree(chunk as *mut c_void);
        chunk = nxt;
    }
    /* ... and reset to empty */
    (*jvl).nitems = 0;
    Assert!((*jvl).maxitems == BASE_JVL_ITEMS);
    (*jvl).next = null_mut();
    (*jvl).last = jvl;
}

unsafe fn JsonValueListAppend(jvl: *mut JsonValueList, jbv: *const JsonbValue) {
    let last: *mut JsonValueList = (*jvl).last;

    if (*last).nitems < (*last).maxitems {
        /* there's still room in the last existing chunk */
        *(&raw mut (*last).items)
            .cast::<JsonbValue>()
            .offset((*last).nitems as isize) = *jbv;
        (*last).nitems += 1;
    } else {
        /* need a new last chunk */
        let nxt: *mut JsonValueList;
        let mut nxtsize: c_int;

        nxtsize = (*last).maxitems.wrapping_mul(2); /* double the size with each chunk */
        nxtsize = Max(nxtsize, MIN_EXTRA_JVL_ITEMS); /* but at least this */
        /* offsetof() + int * sizeof(): computed in size_t */
        nxt = palloc(
            core::mem::offset_of!(JsonValueList, items)
                .wrapping_add((nxtsize as usize).wrapping_mul(size_of::<JsonbValue>())),
        ) as *mut JsonValueList;
        (*nxt).nitems = 1;
        (*nxt).maxitems = nxtsize;
        (*nxt).next = null_mut();
        *(&raw mut (*nxt).items).cast::<JsonbValue>() = *jbv;
        (*last).next = nxt;
        (*jvl).last = nxt;
    }
}

unsafe fn JsonValueListIsEmpty(jvl: *const JsonValueList) -> bool {
    /* We need not examine extra chunks for this */
    (*jvl).nitems == 0
}

/* #if BASE_JVL_ITEMS > 1: the constant is 2, so the first branch */
const _: () = assert!(BASE_JVL_ITEMS > 1);

unsafe fn JsonValueListIsSingleton(jvl: *const JsonValueList) -> bool {
    /* We need not examine extra chunks in this case */
    (*jvl).nitems == 1
}

unsafe fn JsonValueListHasMultipleItems(jvl: *const JsonValueList) -> bool {
    /* We need not examine extra chunks in this case */
    (*jvl).nitems > 1
}

unsafe fn JsonValueListHead(jvl: *mut JsonValueList) -> *mut JsonbValue {
    Assert!((*jvl).nitems > 0);
    (&raw mut (*jvl).items).cast::<JsonbValue>()
}

/*
 * JsonValueListIterator functions
 */

unsafe fn JsonValueListInitIterator(jvl: *mut JsonValueList, it: *mut JsonValueListIterator) {
    (*it).chunk = jvl;
    (*it).nextitem = 0;
}

/*
 * Get the next item from the sequence advancing iterator.
 * Returns NULL if no more items.
 */
unsafe fn JsonValueListNext(it: *mut JsonValueListIterator) -> *mut JsonbValue {
    if (*it).chunk.is_null() {
        return null_mut();
    }
    if (*it).nextitem >= (*(*it).chunk).nitems {
        (*it).chunk = (*(*it).chunk).next;
        if (*it).chunk.is_null() {
            return null_mut();
        }
        (*it).nextitem = 0;
        Assert!((*(*it).chunk).nitems > 0);
    }
    /* &it->chunk->items[it->nextitem++] */
    let nextitem: c_int = (*it).nextitem;
    (*it).nextitem += 1;
    (&raw mut (*(*it).chunk).items)
        .cast::<JsonbValue>()
        .offset(nextitem as isize)
}

/*
 * Initialize a binary JsonbValue with the given jsonb container.
 */
unsafe fn JsonbInitBinary(jbv: *mut JsonbValue, jb: *mut Jsonb) -> *mut JsonbValue {
    (*jbv).type_ = jbvBinary;
    (*jbv).val.binary.data = &raw mut (*jb).root;
    (*jbv).val.binary.len = VARSIZE_ANY_EXHDR(jb) as c_int;

    jbv
}

/*
 * Returns jbv* type of JsonbValue. Note, it never returns jbvBinary as is.
 */
unsafe fn JsonbType(jb: *mut JsonbValue) -> c_int {
    pg_func!(JsonbType);
    let mut type_: c_int = (*jb).type_ as c_int;

    if (*jb).type_ == jbvBinary {
        let jbc: *mut JsonbContainer = (*jb).val.binary.data;

        /* Scalars should be always extracted during jsonpath execution. */
        Assert!(!JsonContainerIsScalar(jbc));

        if JsonContainerIsObject(jbc) {
            type_ = jbvObject as c_int;
        } else if JsonContainerIsArray(jbc) {
            type_ = jbvArray as c_int;
        } else {
            elog!(ERROR, "invalid jsonb container type: 0x%08x", (*jbc).header);
        }
    }

    type_
}

/* Get scalar of given type or NULL on type mismatch */
unsafe fn getScalar(scalar: *mut JsonbValue, type_: jbvType) -> *mut JsonbValue {
    /* Scalars should be always extracted during jsonpath execution. */
    Assert!((*scalar).type_ != jbvBinary || !JsonContainerIsScalar((*scalar).val.binary.data));

    if (*scalar).type_ == type_ {
        scalar
    } else {
        null_mut()
    }
}

/* Construct a JSON array from the item list */
unsafe fn wrapItemsInArray(items: *mut JsonValueList) -> *mut JsonbValue {
    let mut ps: JsonbInState = zeroed(); /* {0} */
    let mut it: JsonValueListIterator = zeroed(); /* uninitialized in the C */
    let mut jbv: *mut JsonbValue;

    pushJsonbValue(&raw mut ps, WJB_BEGIN_ARRAY, null_mut());

    JsonValueListInitIterator(items, &raw mut it);
    loop {
        jbv = JsonValueListNext(&raw mut it);
        if jbv.is_null() {
            break;
        }
        pushJsonbValue(&raw mut ps, WJB_ELEM, jbv);
    }

    pushJsonbValue(&raw mut ps, WJB_END_ARRAY, null_mut());

    ps.result
}

/* Check if the timezone required for casting from type1 to type2 is used */
unsafe fn checkTimezoneIsUsedForCast(useTz: bool, type1: *const c_char, type2: *const c_char) {
    pg_func!(checkTimezoneIsUsedForCast);

    if !useTz {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!(
                "cannot convert value from %s to %s without time zone usage",
                type1,
                type2
            ),
            errhint!("Use *_tz() function for time zone support.")
        );
    }
}

/* Convert time datum to timetz datum */
unsafe fn castTimeToTimeTz(time: Datum, useTz: bool) -> Datum {
    checkTimezoneIsUsedForCast(useTz, c"time".as_ptr(), c"timetz".as_ptr());

    DirectFunctionCall1(time_timetz, time)
}

/*
 * Compare date to timestamp.
 * Note that this doesn't involve any timezone considerations.
 */
#[allow(unused_variables)] /* useTz, as in the C */
unsafe fn cmpDateToTimestamp(date1: DateADT, ts2: Timestamp, useTz: bool) -> c_int {
    date_cmp_timestamp_internal(date1, ts2)
}

/*
 * Compare date to timestamptz.
 */
unsafe fn cmpDateToTimestampTz(date1: DateADT, tstz2: TimestampTz, useTz: bool) -> c_int {
    checkTimezoneIsUsedForCast(useTz, c"date".as_ptr(), c"timestamptz".as_ptr());

    date_cmp_timestamptz_internal(date1, tstz2)
}

/*
 * Compare timestamp to timestamptz.
 */
unsafe fn cmpTimestampToTimestampTz(ts1: Timestamp, tstz2: TimestampTz, useTz: bool) -> c_int {
    checkTimezoneIsUsedForCast(useTz, c"timestamp".as_ptr(), c"timestamptz".as_ptr());

    timestamp_cmp_timestamptz_internal(ts1, tstz2)
}

/*
 * Cross-type comparison of two datetime SQL/JSON items.  If items are
 * uncomparable *cast_error flag is set, otherwise *cast_error is unset.
 * If the cast requires timezone and it is not used, then explicit error is thrown.
 */
unsafe fn compareDatetime(
    mut val1: Datum,
    typid1: Oid,
    mut val2: Datum,
    typid2: Oid,
    useTz: bool,
    cast_error: *mut bool,
) -> c_int {
    pg_func!(compareDatetime);
    let cmpfunc: PGFunction;

    *cast_error = false;

    match typid1 {
        t if t == DATEOID as Oid => match typid2 {
            t if t == DATEOID as Oid => {
                cmpfunc = Some(date_cmp);
            }

            t if t == TIMESTAMPOID as Oid => {
                return cmpDateToTimestamp(DatumGetDateADT(val1), DatumGetTimestamp(val2), useTz);
            }

            t if t == TIMESTAMPTZOID as Oid => {
                return cmpDateToTimestampTz(
                    DatumGetDateADT(val1),
                    DatumGetTimestampTz(val2),
                    useTz,
                );
            }

            t if t == TIMEOID as Oid || t == TIMETZOID as Oid => {
                *cast_error = true; /* uncomparable types */
                return 0;
            }

            _ => {
                elog!(ERROR, "unrecognized SQL/JSON datetime type oid: %u", typid2);
            }
        },

        t if t == TIMEOID as Oid => match typid2 {
            t if t == TIMEOID as Oid => {
                cmpfunc = Some(time_cmp);
            }

            t if t == TIMETZOID as Oid => {
                val1 = castTimeToTimeTz(val1, useTz);
                cmpfunc = Some(timetz_cmp);
            }

            t if t == DATEOID as Oid || t == TIMESTAMPOID as Oid || t == TIMESTAMPTZOID as Oid => {
                *cast_error = true; /* uncomparable types */
                return 0;
            }

            _ => {
                elog!(ERROR, "unrecognized SQL/JSON datetime type oid: %u", typid2);
            }
        },

        t if t == TIMETZOID as Oid => match typid2 {
            t if t == TIMEOID as Oid => {
                val2 = castTimeToTimeTz(val2, useTz);
                cmpfunc = Some(timetz_cmp);
            }

            t if t == TIMETZOID as Oid => {
                cmpfunc = Some(timetz_cmp);
            }

            t if t == DATEOID as Oid || t == TIMESTAMPOID as Oid || t == TIMESTAMPTZOID as Oid => {
                *cast_error = true; /* uncomparable types */
                return 0;
            }

            _ => {
                elog!(ERROR, "unrecognized SQL/JSON datetime type oid: %u", typid2);
            }
        },

        t if t == TIMESTAMPOID as Oid => match typid2 {
            t if t == DATEOID as Oid => {
                return cmpDateToTimestamp(DatumGetDateADT(val2), DatumGetTimestamp(val1), useTz)
                    .wrapping_neg();
            }

            t if t == TIMESTAMPOID as Oid => {
                cmpfunc = Some(timestamp_cmp);
            }

            t if t == TIMESTAMPTZOID as Oid => {
                return cmpTimestampToTimestampTz(
                    DatumGetTimestamp(val1),
                    DatumGetTimestampTz(val2),
                    useTz,
                );
            }

            t if t == TIMEOID as Oid || t == TIMETZOID as Oid => {
                *cast_error = true; /* uncomparable types */
                return 0;
            }

            _ => {
                elog!(ERROR, "unrecognized SQL/JSON datetime type oid: %u", typid2);
            }
        },

        t if t == TIMESTAMPTZOID as Oid => match typid2 {
            t if t == DATEOID as Oid => {
                return cmpDateToTimestampTz(
                    DatumGetDateADT(val2),
                    DatumGetTimestampTz(val1),
                    useTz,
                )
                .wrapping_neg();
            }

            t if t == TIMESTAMPOID as Oid => {
                return cmpTimestampToTimestampTz(
                    DatumGetTimestamp(val2),
                    DatumGetTimestampTz(val1),
                    useTz,
                )
                .wrapping_neg();
            }

            t if t == TIMESTAMPTZOID as Oid => {
                cmpfunc = Some(timestamp_cmp);
            }

            t if t == TIMEOID as Oid || t == TIMETZOID as Oid => {
                *cast_error = true; /* uncomparable types */
                return 0;
            }

            _ => {
                elog!(ERROR, "unrecognized SQL/JSON datetime type oid: %u", typid2);
            }
        },

        _ => {
            elog!(ERROR, "unrecognized SQL/JSON datetime type oid: %u", typid1);
        }
    }

    if *cast_error {
        return 0; /* cast error */
    }

    /* DirectFunctionCall2(cmpfunc, val1, val2), cmpfunc a PGFunction */
    DatumGetInt32(DirectFunctionCall2Coll(cmpfunc, InvalidOid, val1, val2))
}

/*
 * Executor-callable JSON_EXISTS implementation
 *
 * Returns NULL instead of throwing errors if 'error' is not NULL, setting
 * *error to true.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn JsonPathExists(
    jb: Datum,
    jp: *mut JsonPath,
    error: *mut bool,
    vars: *mut List,
) -> bool {
    let res: JsonPathExecResult;

    res = executeJsonPath(
        jp,
        vars as *mut c_void,
        Some(GetJsonPathVar),
        Some(CountJsonPathVars),
        DatumGetJsonbP(jb),
        error.is_null(),
        null_mut(),
        true,
    );

    Assert!(!error.is_null() || !jperIsError(res));

    if !error.is_null() && jperIsError(res) {
        *error = true;
    }

    res == jperOk
}

/*
 * Executor-callable JSON_QUERY implementation
 *
 * Returns NULL instead of throwing errors if 'error' is not NULL, setting
 * *error to true.  *empty is set to true if no match is found.
 */
#[allow(clippy::if_same_then_else)] /* the C's if/else chain */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn JsonPathQuery(
    jb: Datum,
    jp: *mut JsonPath,
    wrapper: JsonWrapper,
    empty: *mut bool,
    error: *mut bool,
    vars: *mut List,
    column_name: *const c_char,
) -> Datum {
    pg_func!(JsonPathQuery);
    let wrap: bool;
    let mut found: JsonValueList = zeroed(); /* uninitialized in the C */
    let res: JsonPathExecResult;

    JsonValueListInit(&raw mut found);

    res = executeJsonPath(
        jp,
        vars as *mut c_void,
        Some(GetJsonPathVar),
        Some(CountJsonPathVars),
        DatumGetJsonbP(jb),
        error.is_null(),
        &raw mut found,
        true,
    );
    Assert!(!error.is_null() || !jperIsError(res));
    if !error.is_null() && jperIsError(res) {
        *error = true;
        *empty = false;
        return 0 as Datum;
    }

    /*
     * Determine whether to wrap the result in a JSON array or not.
     *
     * If the returned JsonValueList is empty, no wrapping is necessary.
     *
     * If the wrapper mode is JSW_NONE or JSW_UNSPEC, wrapping is explicitly
     * disabled. This enforces a WITHOUT WRAPPER clause, which is also the
     * default when no WRAPPER clause is specified.
     *
     * If the mode is JSW_UNCONDITIONAL, wrapping is enforced regardless of
     * the number of SQL/JSON items, enforcing a WITH WRAPPER or WITH
     * UNCONDITIONAL WRAPPER clause.
     *
     * For JSW_CONDITIONAL, wrapping occurs only if there is more than one
     * SQL/JSON item in the list, enforcing a WITH CONDITIONAL WRAPPER clause.
     */
    if JsonValueListIsEmpty(&raw const found) {
        wrap = false;
    } else if wrapper == JSW_NONE || wrapper == JSW_UNSPEC {
        wrap = false;
    } else if wrapper == JSW_UNCONDITIONAL {
        wrap = true;
    } else if wrapper == JSW_CONDITIONAL {
        wrap = JsonValueListHasMultipleItems(&raw const found);
    } else {
        elog!(ERROR, "unrecognized json wrapper %d", wrapper as c_int);
        /* the C's "wrap = false;" after this is unreachable */
    }

    if wrap {
        return JsonbPGetDatum(JsonbValueToJsonb(wrapItemsInArray(&raw mut found)));
    }

    /* No wrapping means at most one item is expected. */
    if JsonValueListHasMultipleItems(&raw const found) {
        if !error.is_null() {
            *error = true;
            return 0 as Datum;
        }

        if !column_name.is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_MORE_THAN_ONE_SQL_JSON_ITEM),
                errmsg!(
                    "JSON path expression for column \"%s\" must return single item when no wrapper is requested",
                    column_name
                ),
                errhint!("Use the WITH WRAPPER clause to wrap SQL/JSON items into an array.")
            );
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_MORE_THAN_ONE_SQL_JSON_ITEM),
                errmsg!(
                    "JSON path expression in JSON_QUERY must return single item when no wrapper is requested"
                ),
                errhint!("Use the WITH WRAPPER clause to wrap SQL/JSON items into an array.")
            );
        }
    }

    if !JsonValueListIsEmpty(&raw const found) {
        return JsonbPGetDatum(JsonbValueToJsonb(JsonValueListHead(&raw mut found)));
    }

    *empty = true;
    PointerGetDatum(null_mut::<c_void>())
}

/*
 * Executor-callable JSON_VALUE implementation
 *
 * Returns NULL instead of throwing errors if 'error' is not NULL, setting
 * *error to true.  *empty is set to true if no match is found.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn JsonPathValue(
    jb: Datum,
    jp: *mut JsonPath,
    empty: *mut bool,
    error: *mut bool,
    vars: *mut List,
    column_name: *const c_char,
) -> *mut JsonbValue {
    pg_func!(JsonPathValue);
    let res: *mut JsonbValue;
    let mut found: JsonValueList = zeroed(); /* uninitialized in the C */
    let jper: JsonPathExecResult; /* PG_USED_FOR_ASSERTS_ONLY */

    JsonValueListInit(&raw mut found);

    jper = executeJsonPath(
        jp,
        vars as *mut c_void,
        Some(GetJsonPathVar),
        Some(CountJsonPathVars),
        DatumGetJsonbP(jb),
        error.is_null(),
        &raw mut found,
        true,
    );

    Assert!(!error.is_null() || !jperIsError(jper));

    if !error.is_null() && jperIsError(jper) {
        *error = true;
        *empty = false;
        return null_mut();
    }

    *empty = JsonValueListIsEmpty(&raw const found);

    if *empty {
        return null_mut();
    }

    /* JSON_VALUE expects to get only singletons. */
    if JsonValueListHasMultipleItems(&raw const found) {
        if !error.is_null() {
            *error = true;
            return null_mut();
        }

        if !column_name.is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_MORE_THAN_ONE_SQL_JSON_ITEM),
                errmsg!(
                    "JSON path expression for column \"%s\" must return single scalar item",
                    column_name
                )
            );
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_MORE_THAN_ONE_SQL_JSON_ITEM),
                errmsg!("JSON path expression in JSON_VALUE must return single scalar item")
            );
        }
    }

    res = copyJsonbValue(JsonValueListHead(&raw mut found));
    if (*res).type_ == jbvBinary && JsonContainerIsScalar((*res).val.binary.data) {
        JsonbExtractScalar((*res).val.binary.data, res);
    }

    /* JSON_VALUE expects to get only scalars. */
    if !IsAJsonbScalar(res) {
        if !error.is_null() {
            *error = true;
            return null_mut();
        }

        if !column_name.is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_SQL_JSON_SCALAR_REQUIRED),
                errmsg!(
                    "JSON path expression for column \"%s\" must return single scalar item",
                    column_name
                )
            );
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_SQL_JSON_SCALAR_REQUIRED),
                errmsg!("JSON path expression in JSON_VALUE must return single scalar item")
            );
        }
    }

    if (*res).type_ == jbvNull {
        return null_mut();
    }

    res
}

/************************ JSON_TABLE functions ***************************/

/*
 * Sanity-checks and returns the opaque JsonTableExecContext from the
 * given executor state struct.
 */
#[inline]
unsafe fn GetJsonTableExecContext(
    state: *mut TableFuncScanState,
    fname: *const c_char,
) -> *mut JsonTableExecContext {
    pg_func!(GetJsonTableExecContext);
    let result: *mut JsonTableExecContext;

    if !IsA(state, T_TableFuncScanState) {
        elog!(ERROR, "%s called with invalid TableFuncScanState", fname);
    }
    result = (*state).opaque as *mut JsonTableExecContext;
    if (*result).magic != JSON_TABLE_EXEC_CONTEXT_MAGIC {
        elog!(ERROR, "%s called with invalid TableFuncScanState", fname);
    }

    result
}

/*
 * JsonTableInitOpaque
 *		Fill in TableFuncScanState->opaque for processing JSON_TABLE
 *
 * This initializes the PASSING arguments and the JsonTablePlanState for
 * JsonTablePlan given in TableFunc.
 *
 * JsonbTableRoutine's members are called through its pointers: the C ABI.
 */
#[allow(unused_variables)] /* natts, as in the C */
unsafe extern "C" fn JsonTableInitOpaque(state: *mut TableFuncScanState, natts: c_int) {
    let cxt: *mut JsonTableExecContext;
    let ps: *mut PlanState = &raw mut (*state).ss.ps;
    let tfs: *mut TableFuncScan = castNode(T_TableFuncScan, (*ps).plan);
    let tf: *mut TableFunc = (*tfs).tablefunc;
    let rootplan: *mut JsonTablePlan = (*tf).plan as *mut JsonTablePlan;
    let je: *mut JsonExpr = castNode(T_JsonExpr, (*tf).docexpr);
    let mut args: *mut List = NIL;

    cxt = palloc0_object::<JsonTableExecContext>();
    (*cxt).magic = JSON_TABLE_EXEC_CONTEXT_MAGIC;

    /*
     * Evaluate JSON_TABLE() PASSING arguments to be passed to the jsonpath
     * executor via JsonPathVariables.
     */
    if !(*state).passingvalexprs.is_null() {
        let mut exprlc: *mut ListCell;
        let mut namelc: *mut ListCell;

        Assert!(list_length((*state).passingvalexprs) == list_length((*je).passing_names));
        forboth!(
            exprlc,
            (*state).passingvalexprs,
            namelc,
            (*je).passing_names,
            {
                let state: *mut ExprState = lfirst_node(T_ExprState, exprlc);
                let name: *mut String = lfirst_node(T_String, namelc);
                let var: *mut JsonPathVariable = palloc_object::<JsonPathVariable>();

                (*var).name = pstrdup((*name).sval);
                (*var).namelen = strlen((*var).name) as c_int;
                (*var).typid = exprType((*state).expr as *const Node);
                (*var).typmod = exprTypmod((*state).expr as *const Node);

                /*
                 * Evaluate the expression and save the value to be returned by
                 * GetJsonPathVar().
                 */
                (*var).value = ExecEvalExpr(state, (*ps).ps_ExprContext, &raw mut (*var).isnull);

                args = lappend(args, var as *mut c_void);
            }
        );
    }

    (*cxt).colplanstates =
        palloc_array::<*mut JsonTablePlanState>(list_length((*tf).colvalexprs) as Size);

    /*
     * Initialize plan for the root path and, recursively, also any child
     * plans that compute the NESTED paths.
     */
    (*cxt).rootplanstate = JsonTableInitPlan(cxt, rootplan, null_mut(), args, CurrentMemoryContext);

    (*state).opaque = cxt as *mut c_void;
}

/*
 * JsonTableDestroyOpaque
 *		Resets state->opaque
 */
unsafe extern "C" fn JsonTableDestroyOpaque(state: *mut TableFuncScanState) {
    let cxt: *mut JsonTableExecContext =
        GetJsonTableExecContext(state, c"JsonTableDestroyOpaque".as_ptr());

    /* not valid anymore */
    (*cxt).magic = 0;

    (*state).opaque = null_mut();
}

/*
 * JsonTableInitPlan
 *		Initialize information for evaluating jsonpath in the given
 *		JsonTablePlan and, recursively, in any child plans
 */
unsafe fn JsonTableInitPlan(
    cxt: *mut JsonTableExecContext,
    plan: *mut JsonTablePlan,
    parentstate: *mut JsonTablePlanState,
    args: *mut List,
    mcxt: MemoryContext,
) -> *mut JsonTablePlanState {
    let planstate: *mut JsonTablePlanState = palloc0_object::<JsonTablePlanState>();

    (*planstate).plan = plan;
    (*planstate).parent = parentstate;
    JsonValueListInit(&raw mut (*planstate).found);

    if IsA(plan, T_JsonTablePathScan) {
        let scan: *mut JsonTablePathScan = plan as *mut JsonTablePathScan;
        let mut i: c_int;

        (*planstate).path = DatumGetJsonPathP((*(*(*scan).path).value).constvalue);
        (*planstate).args = args;
        (*planstate).mcxt = AllocSetContextCreate(
            mcxt,
            c"JsonTableExecContext",
            /* ALLOCSET_DEFAULT_SIZES */
            ALLOCSET_DEFAULT_MINSIZE as Size,
            ALLOCSET_DEFAULT_INITSIZE as Size,
            ALLOCSET_DEFAULT_MAXSIZE as Size,
        );

        /* No row pattern evaluated yet. */
        (*planstate).current.value = PointerGetDatum(null_mut::<c_void>());
        (*planstate).current.isnull = true;

        i = (*scan).colMin;
        while i >= 0 && i <= (*scan).colMax {
            *(*cxt).colplanstates.offset(i as isize) = planstate;
            i += 1;
        }

        (*planstate).nested = if !(*scan).child.is_null() {
            JsonTableInitPlan(cxt, (*scan).child, planstate, args, mcxt)
        } else {
            null_mut()
        };
    } else if IsA(plan, T_JsonTableSiblingJoin) {
        let join: *mut JsonTableSiblingJoin = plan as *mut JsonTableSiblingJoin;

        (*planstate).left = JsonTableInitPlan(cxt, (*join).lplan, parentstate, args, mcxt);
        (*planstate).right = JsonTableInitPlan(cxt, (*join).rplan, parentstate, args, mcxt);
    }

    planstate
}

/*
 * JsonTableSetDocument
 *		Install the input document and evaluate the row pattern
 */
unsafe extern "C" fn JsonTableSetDocument(state: *mut TableFuncScanState, value: Datum) {
    let cxt: *mut JsonTableExecContext =
        GetJsonTableExecContext(state, c"JsonTableSetDocument".as_ptr());

    JsonTableResetRowPattern((*cxt).rootplanstate, value);
}

/*
 * Evaluate a JsonTablePlan's jsonpath to get a new row pattern from
 * the given context item
 */
unsafe fn JsonTableResetRowPattern(planstate: *mut JsonTablePlanState, item: Datum) {
    let scan: *mut JsonTablePathScan = castNode(T_JsonTablePathScan, (*planstate).plan);
    let oldcxt: MemoryContext;
    let res: JsonPathExecResult;
    let js: *mut Jsonb = DatumGetJsonbP(item);

    JsonValueListClear(&raw mut (*planstate).found);

    MemoryContextResetOnly((*planstate).mcxt);

    oldcxt = MemoryContextSwitchTo((*planstate).mcxt);

    res = executeJsonPath(
        (*planstate).path,
        (*planstate).args as *mut c_void,
        Some(GetJsonPathVar),
        Some(CountJsonPathVars),
        js,
        (*scan).errorOnError,
        &raw mut (*planstate).found,
        true,
    );

    MemoryContextSwitchTo(oldcxt);

    if jperIsError(res) {
        Assert!(!(*scan).errorOnError);
        JsonValueListClear(&raw mut (*planstate).found);
    }

    /* Reset plan iterator to the beginning of the item list */
    JsonValueListInitIterator(&raw mut (*planstate).found, &raw mut (*planstate).iter);
    (*planstate).current.value = PointerGetDatum(null_mut::<c_void>());
    (*planstate).current.isnull = true;
    (*planstate).ordinal = 0;
}

/*
 * Fetch next row from a JsonTablePlan.
 *
 * Returns false if the plan has run out of rows, true otherwise.
 */
unsafe fn JsonTablePlanNextRow(planstate: *mut JsonTablePlanState) -> bool {
    pg_func!(JsonTablePlanNextRow);

    if IsA((*planstate).plan, T_JsonTablePathScan) {
        JsonTablePlanScanNextRow(planstate)
    } else if IsA((*planstate).plan, T_JsonTableSiblingJoin) {
        JsonTablePlanJoinNextRow(planstate)
    } else {
        elog!(
            ERROR,
            "invalid JsonTablePlan %d",
            (*(*planstate).plan).type_ as c_int
        );
        /*
         * The C's "Assert(false); return false;" (to appease the compiler)
         * after this is unreachable.
         */
    }
}

/*
 * Fetch next row from a JsonTablePlan's path evaluation result and from
 * any child nested path(s).
 *
 * Returns true if any of the paths (this or the nested) has more rows to
 * return.
 *
 * By fetching the nested path(s)'s rows based on the parent row at each
 * level, this essentially joins the rows of different levels.  If a nested
 * path at a given level has no matching rows, the columns of that level will
 * compute to NULL, making it an OUTER join.
 */
unsafe fn JsonTablePlanScanNextRow(planstate: *mut JsonTablePlanState) -> bool {
    let jbv: *mut JsonbValue;
    let oldcxt: MemoryContext;

    /*
     * If planstate already has an active row and there is a nested plan,
     * check if it has an active row to join with the former.
     */
    if !(*planstate).current.isnull {
        if !(*planstate).nested.is_null() && JsonTablePlanNextRow((*planstate).nested) {
            return true;
        }
    }

    /* Fetch new row from the list of found values to set as active. */
    jbv = JsonValueListNext(&raw mut (*planstate).iter);

    /* End of list? */
    if jbv.is_null() {
        (*planstate).current.value = PointerGetDatum(null_mut::<c_void>());
        (*planstate).current.isnull = true;
        return false;
    }

    /*
     * Set current row item for subsequent JsonTableGetValue() calls for
     * evaluating individual columns.
     */
    oldcxt = MemoryContextSwitchTo((*planstate).mcxt);
    (*planstate).current.value = JsonbPGetDatum(JsonbValueToJsonb(jbv));
    (*planstate).current.isnull = false;
    MemoryContextSwitchTo(oldcxt);

    /* Next row! */
    (*planstate).ordinal = (*planstate).ordinal.wrapping_add(1);

    /* Process nested plan(s), if any. */
    if !(*planstate).nested.is_null() {
        /* Re-evaluate the nested path using the above parent row. */
        JsonTableResetNestedPlan((*planstate).nested);

        /*
         * Now fetch the nested plan's current row to be joined against the
         * parent row.  Any further nested plans' paths will be re-evaluated
         * recursively, level at a time, after setting each nested plan's
         * current row.
         */
        let _ = JsonTablePlanNextRow((*planstate).nested);
    }

    /* There are more rows. */
    true
}

/*
 * Re-evaluate the row pattern of a nested plan using the new parent row
 * pattern.
 */
unsafe fn JsonTableResetNestedPlan(planstate: *mut JsonTablePlanState) {
    /* This better be a child plan. */
    Assert!(!(*planstate).parent.is_null());
    if IsA((*planstate).plan, T_JsonTablePathScan) {
        let parent: *mut JsonTablePlanState = (*planstate).parent;

        if !(*parent).current.isnull {
            JsonTableResetRowPattern(planstate, (*parent).current.value);
        }

        /*
         * If this plan itself has a child nested plan, it will be reset when
         * the caller calls JsonTablePlanNextRow() on this plan.
         */
    } else if IsA((*planstate).plan, T_JsonTableSiblingJoin) {
        JsonTableResetNestedPlan((*planstate).left);
        JsonTableResetNestedPlan((*planstate).right);
    }
}

/*
 * Fetch the next row from a JsonTableSiblingJoin.
 *
 * This is essentially a UNION between the rows from left and right siblings.
 */
unsafe fn JsonTablePlanJoinNextRow(planstate: *mut JsonTablePlanState) -> bool {
    /* Fetch row from left sibling. */
    if !JsonTablePlanNextRow((*planstate).left) {
        /*
         * Left sibling ran out of rows, so start fetching from the right
         * sibling.
         */
        if !JsonTablePlanNextRow((*planstate).right) {
            /* Right sibling ran out of rows too, so there are no more rows. */
            return false;
        }
    }

    true
}

/*
 * JsonTableFetchRow
 *		Prepare the next "current" row for upcoming GetValue calls.
 *
 * Returns false if no more rows can be returned.
 */
unsafe extern "C" fn JsonTableFetchRow(state: *mut TableFuncScanState) -> bool {
    let cxt: *mut JsonTableExecContext =
        GetJsonTableExecContext(state, c"JsonTableFetchRow".as_ptr());

    JsonTablePlanNextRow((*cxt).rootplanstate)
}

/*
 * JsonTableGetValue
 *		Return the value for column number 'colnum' for the current row.
 *
 * This leaks memory, so be sure to reset often the context in which it's
 * called.
 */
#[allow(unused_variables)] /* typid and typmod, as in the C */
unsafe extern "C" fn JsonTableGetValue(
    state: *mut TableFuncScanState,
    colnum: c_int,
    typid: Oid,
    typmod: int32,
    isnull: *mut bool,
) -> Datum {
    let cxt: *mut JsonTableExecContext =
        GetJsonTableExecContext(state, c"JsonTableGetValue".as_ptr());
    let econtext: *mut ExprContext = (*state).ss.ps.ps_ExprContext;
    let estate: *mut ExprState = list_nth((*state).colvalexprs, colnum) as *mut ExprState;
    let planstate: *mut JsonTablePlanState = *(*cxt).colplanstates.offset(colnum as isize);
    let current: *mut JsonTablePlanRowSource = &raw mut (*planstate).current;
    let result: Datum;

    /* Row pattern value is NULL */
    if (*current).isnull {
        result = 0 as Datum;
        *isnull = true;
    }
    /* Evaluate JsonExpr. */
    else if !estate.is_null() {
        let saved_caseValue: Datum = (*econtext).caseValue_datum;
        let saved_caseIsNull: bool = (*econtext).caseValue_isNull;

        /* Pass the row pattern value via CaseTestExpr. */
        (*econtext).caseValue_datum = (*current).value;
        (*econtext).caseValue_isNull = false;

        result = ExecEvalExpr(estate, econtext, isnull);

        (*econtext).caseValue_datum = saved_caseValue;
        (*econtext).caseValue_isNull = saved_caseIsNull;
    }
    /* ORDINAL column */
    else {
        result = Int32GetDatum((*planstate).ordinal);
        *isnull = false;
    }

    result
}
