/*-------------------------------------------------------------------------
 *
 * jsonbsubs.rs
 *	  Subscripting support functions for jsonb.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/utils/adt/jsonbsubs.rs
 *
 * Ported from jsonbsubs.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int};
use core::mem::{MaybeUninit, size_of};
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(jsonb_subscript_handler(_));

/* SubscriptingRefState.workspace for jsonb subscripting execution */
#[repr(C)]
struct JsonbSubWorkspace {
    expectArray: bool, /* jsonb root is expected to be an array */
    indexOid: *mut Oid, /* OID of coerced subscript expression, could
                        * be only integer or text */
    index: *mut Datum, /* Subscript values in Datum format */
}

/*
 * Finish parse analysis of a SubscriptingRef expression for a jsonb.
 *
 * Transform the subscript expressions, coerce them to text,
 * and determine the result type of the SubscriptingRef node.
 *
 * Static in the C, but stored in a SubscriptRoutines (SubscriptTransform), a
 * C function pointer, so it has the C ABI.
 */
#[allow(unused_variables)]
unsafe extern "C" fn jsonb_subscript_transform(
    sbsref: *mut SubscriptingRef,
    indirection: *mut List,
    pstate: *mut ParseState,
    isSlice: bool,
    isAssignment: bool,
) {
    pg_func!(jsonb_subscript_transform);
    let mut upperIndexpr: *mut List = NIL;
    let mut idx: *mut ListCell;

    /*
     * Transform and convert the subscript expressions. Jsonb subscripting
     * does not support slices, look only at the upper index.
     */
    foreach!(idx, indirection, {
        let ai: *mut A_Indices = lfirst_node::<A_Indices>(T_A_Indices, idx);
        let mut subExpr: *mut Node = null_mut();

        if isSlice {
            let expr: *mut Node = if !(*ai).uidx.is_null() {
                (*ai).uidx
            } else {
                (*ai).lidx
            };

            ereport!(
                ERROR,
                errcode(ERRCODE_DATATYPE_MISMATCH),
                errmsg!("jsonb subscript does not support slices"),
                parser_errposition(pstate, exprLocation(expr))
            );
        }

        if !(*ai).uidx.is_null() {
            let mut subExprType: Oid = InvalidOid;
            let mut targetType: Oid = UNKNOWNOID as Oid;

            subExpr = transformExpr(pstate, (*ai).uidx, (*pstate).p_expr_kind);
            subExprType = exprType(subExpr);

            if subExprType != UNKNOWNOID as Oid {
                let targets: [Oid; 2] = [INT4OID as Oid, TEXTOID as Oid];

                /*
                 * Jsonb can handle multiple subscript types, but cases when a
                 * subscript could be coerced to multiple target types must be
                 * avoided, similar to overloaded functions. It could be
                 * possibly extend with jsonpath in the future.
                 */
                let mut i: c_int = 0;
                while i < 2 {
                    if can_coerce_type(
                        1,
                        &raw const subExprType,
                        targets.as_ptr().offset(i as isize),
                        COERCION_IMPLICIT,
                    ) {
                        /*
                         * One type has already succeeded, it means there are
                         * two coercion targets possible, failure.
                         */
                        if targetType != UNKNOWNOID as Oid {
                            ereport!(
                                ERROR,
                                errcode(ERRCODE_DATATYPE_MISMATCH),
                                errmsg!(
                                    "subscript type %s is not supported",
                                    format_type_be(subExprType)
                                ),
                                errhint!(
                                    "jsonb subscript must be coercible to only one type, integer or text."
                                ),
                                parser_errposition(pstate, exprLocation(subExpr))
                            );
                        }

                        targetType = *targets.as_ptr().offset(i as isize);
                    }
                    i += 1;
                }

                /*
                 * No suitable types were found, failure.
                 */
                if targetType == UNKNOWNOID as Oid {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_DATATYPE_MISMATCH),
                        errmsg!(
                            "subscript type %s is not supported",
                            format_type_be(subExprType)
                        ),
                        errhint!("jsonb subscript must be coercible to either integer or text."),
                        parser_errposition(pstate, exprLocation(subExpr))
                    );
                }
            } else {
                targetType = TEXTOID as Oid;
            }

            /*
             * We known from can_coerce_type that coercion will succeed, so
             * coerce_type could be used. Note the implicit coercion context,
             * which is required to handle subscripts of different types,
             * similar to overloaded functions.
             */
            subExpr = coerce_type(
                pstate,
                subExpr,
                subExprType,
                targetType,
                -1,
                COERCION_IMPLICIT,
                COERCE_IMPLICIT_CAST,
                -1,
            );
            if subExpr.is_null() {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_DATATYPE_MISMATCH),
                    errmsg!("jsonb subscript must have text type"),
                    parser_errposition(pstate, exprLocation(subExpr))
                );
            }
        } else {
            /*
             * Slice with omitted upper bound. Should not happen as we already
             * errored out on slice earlier, but handle this just in case.
             */
            Assert!(isSlice && (*ai).is_slice);
            ereport!(
                ERROR,
                errcode(ERRCODE_DATATYPE_MISMATCH),
                errmsg!("jsonb subscript does not support slices"),
                parser_errposition(pstate, exprLocation((*ai).uidx))
            );
        }

        upperIndexpr = lappend(upperIndexpr, subExpr as *mut _);
    });

    /* store the transformed lists into the SubscriptingRef node */
    (*sbsref).refupperindexpr = upperIndexpr;
    (*sbsref).reflowerindexpr = NIL;

    /* Determine the result type of the subscripting operation; always jsonb */
    (*sbsref).refrestype = JSONBOID as Oid;
    (*sbsref).reftypmod = -1;
}

/*
 * During execution, process the subscripts in a SubscriptingRef expression.
 *
 * The subscript expressions are already evaluated in Datum form in the
 * SubscriptingRefState's arrays.  Check and convert them as necessary.
 *
 * If any subscript is NULL, we throw error in assignment cases, or in fetch
 * cases set result to NULL and return false (instructing caller to skip the
 * rest of the SubscriptingRef sequence).
 *
 * Static in the C, but stored in a SubscriptExecSteps
 * (ExecEvalBoolSubroutine), so it has the C ABI.
 */
#[allow(unused_variables)]
unsafe extern "C" fn jsonb_subscript_check_subscripts(
    state: *mut ExprState,
    op: *mut ExprEvalStep,
    econtext: *mut ExprContext,
) -> bool {
    pg_func!(jsonb_subscript_check_subscripts);
    let sbsrefstate: *mut SubscriptingRefState = (*op).d.sbsref_subscript.state;
    let workspace: *mut JsonbSubWorkspace = (*sbsrefstate).workspace as *mut JsonbSubWorkspace;

    /*
     * In case if the first subscript is an integer, the source jsonb is
     * expected to be an array. This information is not used directly, all
     * such cases are handled within corresponding jsonb assign functions. But
     * if the source jsonb is NULL the expected type will be used to construct
     * an empty source.
     */
    if (*sbsrefstate).numupper > 0
        && *(*sbsrefstate).upperprovided.offset(0)
        && !*(*sbsrefstate).upperindexnull.offset(0)
        && *(*workspace).indexOid.offset(0) == INT4OID as Oid
    {
        (*workspace).expectArray = true;
    }

    /* Process upper subscripts */
    let mut i: c_int = 0;
    while i < (*sbsrefstate).numupper {
        if *(*sbsrefstate).upperprovided.offset(i as isize) {
            /* If any index expr yields NULL, result is NULL or error */
            if *(*sbsrefstate).upperindexnull.offset(i as isize) {
                if (*sbsrefstate).isassignment {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_NULL_VALUE_NOT_ALLOWED),
                        errmsg!("jsonb subscript in assignment must not be null")
                    );
                }
                *(*op).resnull = true;
                return false;
            }

            /*
             * For jsonb fetch and assign functions we need to provide path in
             * text format. Convert if it's not already text.
             */
            if *(*workspace).indexOid.offset(i as isize) == INT4OID as Oid {
                let datum: Datum = *(*sbsrefstate).upperindex.offset(i as isize);
                let cs: *mut c_char = DatumGetCString(DirectFunctionCall1(int4out, datum));

                *(*workspace).index.offset(i as isize) = CStringGetTextDatum(cs);
            } else {
                *(*workspace).index.offset(i as isize) =
                    *(*sbsrefstate).upperindex.offset(i as isize);
            }
        }
        i += 1;
    }

    true
}

/*
 * Evaluate SubscriptingRef fetch for a jsonb element.
 *
 * Source container is in step's result variable (it's known not NULL, since
 * we set fetch_strict to true).
 *
 * Static in the C, but stored in a SubscriptExecSteps (ExecEvalSubroutine),
 * so it has the C ABI.
 */
#[allow(unused_variables)]
unsafe extern "C" fn jsonb_subscript_fetch(
    state: *mut ExprState,
    op: *mut ExprEvalStep,
    econtext: *mut ExprContext,
) {
    let sbsrefstate: *mut SubscriptingRefState = (*op).d.sbsref.state;
    let workspace: *mut JsonbSubWorkspace = (*sbsrefstate).workspace as *mut JsonbSubWorkspace;
    let jsonbSource: *mut Jsonb;

    /* Should not get here if source jsonb (or any subscript) is null */
    Assert!(!(*(*op).resnull));

    jsonbSource = DatumGetJsonbP(*(*op).resvalue);
    *(*op).resvalue = jsonb_get_element(
        jsonbSource,
        (*workspace).index,
        (*sbsrefstate).numupper,
        (*op).resnull,
        false,
    );
}

/*
 * Evaluate SubscriptingRef assignment for a jsonb element assignment.
 *
 * Input container (possibly null) is in result area, replacement value is in
 * SubscriptingRefState's replacevalue/replacenull.
 *
 * Static in the C, but stored in a SubscriptExecSteps (ExecEvalSubroutine),
 * so it has the C ABI.
 */
#[allow(unused_variables)]
unsafe extern "C" fn jsonb_subscript_assign(
    state: *mut ExprState,
    op: *mut ExprEvalStep,
    econtext: *mut ExprContext,
) {
    let sbsrefstate: *mut SubscriptingRefState = (*op).d.sbsref.state;
    let workspace: *mut JsonbSubWorkspace = (*sbsrefstate).workspace as *mut JsonbSubWorkspace;
    let jsonbSource: *mut Jsonb;
    let mut replacevalue = MaybeUninit::<JsonbValue>::uninit();

    if (*sbsrefstate).replacenull {
        (*replacevalue.as_mut_ptr()).type_ = jbvNull;
    } else {
        JsonbToJsonbValue(
            DatumGetJsonbP((*sbsrefstate).replacevalue),
            replacevalue.as_mut_ptr(),
        );
    }

    /*
     * In case if the input container is null, set up an empty jsonb and
     * proceed with the assignment.
     */
    if *(*op).resnull {
        let mut newSource = MaybeUninit::<JsonbValue>::uninit();

        /*
         * To avoid any surprising results, set up an empty jsonb array in
         * case of an array is expected (i.e. the first subscript is integer),
         * otherwise jsonb object.
         */
        if (*workspace).expectArray {
            (*newSource.as_mut_ptr()).type_ = jbvArray;
            (*newSource.as_mut_ptr()).val.array.nElems = 0;
            (*newSource.as_mut_ptr()).val.array.rawScalar = false;
        } else {
            (*newSource.as_mut_ptr()).type_ = jbvObject;
            (*newSource.as_mut_ptr()).val.object.nPairs = 0;
        }

        jsonbSource = JsonbValueToJsonb(newSource.as_mut_ptr());
        *(*op).resnull = false;
    } else {
        jsonbSource = DatumGetJsonbP(*(*op).resvalue);
    }

    *(*op).resvalue = jsonb_set_element(
        jsonbSource,
        (*workspace).index,
        (*sbsrefstate).numupper,
        replacevalue.as_mut_ptr(),
    );
    /* The result is never NULL, so no need to change *op->resnull */
}

/*
 * Compute old jsonb element value for a SubscriptingRef assignment
 * expression.  Will only be called if the new-value subexpression
 * contains SubscriptingRef or FieldStore.  This is the same as the
 * regular fetch case, except that we have to handle a null jsonb,
 * and the value should be stored into the SubscriptingRefState's
 * prevvalue/prevnull fields.
 *
 * Static in the C, but stored in a SubscriptExecSteps (ExecEvalSubroutine),
 * so it has the C ABI.
 */
#[allow(unused_variables)]
unsafe extern "C" fn jsonb_subscript_fetch_old(
    state: *mut ExprState,
    op: *mut ExprEvalStep,
    econtext: *mut ExprContext,
) {
    let sbsrefstate: *mut SubscriptingRefState = (*op).d.sbsref.state;

    if *(*op).resnull {
        /* whole jsonb is null, so any element is too */
        (*sbsrefstate).prevvalue = 0 as Datum;
        (*sbsrefstate).prevnull = true;
    } else {
        let jsonbSource: *mut Jsonb = DatumGetJsonbP(*(*op).resvalue);

        (*sbsrefstate).prevvalue = jsonb_get_element(
            jsonbSource,
            (*sbsrefstate).upperindex,
            (*sbsrefstate).numupper,
            &raw mut (*sbsrefstate).prevnull,
            false,
        );
    }
}

/*
 * Set up execution state for a jsonb subscript operation. Opposite to the
 * arrays subscription, there is no limit for number of subscripts as jsonb
 * type itself doesn't have nesting limits.
 *
 * Static in the C, but stored in a SubscriptRoutines (SubscriptExecSetup), so
 * it has the C ABI.
 */
unsafe extern "C" fn jsonb_exec_setup(
    sbsref: *const SubscriptingRef,
    sbsrefstate: *mut SubscriptingRefState,
    methods: *mut SubscriptExecSteps,
) {
    let workspace: *mut JsonbSubWorkspace;
    let mut lc: *mut ListCell;
    let nupper: c_int = (*(*sbsref).refupperindexpr).length;
    let mut ptr: *mut c_char;

    /* Allocate type-specific workspace with space for per-subscript data */
    /* nupper is an int, converted to size_t for the multiplication */
    workspace = palloc0(
        MAXALIGN(size_of::<JsonbSubWorkspace>())
            .wrapping_add((nupper as usize).wrapping_mul(size_of::<Datum>() + size_of::<Oid>())),
    ) as *mut JsonbSubWorkspace;
    (*workspace).expectArray = false;
    ptr = (workspace as *mut c_char).add(MAXALIGN(size_of::<JsonbSubWorkspace>()));

    /*
     * This coding assumes sizeof(Datum) >= sizeof(Oid), else we might
     * misalign the indexOid pointer
     */
    (*workspace).index = ptr as *mut Datum;
    ptr = ptr.add((nupper as usize).wrapping_mul(size_of::<Datum>()));
    (*workspace).indexOid = ptr as *mut Oid;

    (*sbsrefstate).workspace = workspace as *mut _;

    /* Collect subscript data types necessary at execution time */
    foreach!(lc, (*sbsref).refupperindexpr, lc__state, {
        let expr: *mut Node = *lfirst(lc) as *mut Node;
        let i: c_int = foreach_current_index!(lc__state);

        *(*workspace).indexOid.offset(i as isize) = exprType(expr);
    });

    /*
     * Pass back pointers to appropriate step execution functions.
     */
    (*methods).sbs_check_subscripts = Some(jsonb_subscript_check_subscripts);
    (*methods).sbs_fetch = Some(jsonb_subscript_fetch);
    (*methods).sbs_assign = Some(jsonb_subscript_assign);
    (*methods).sbs_fetch_old = Some(jsonb_subscript_fetch_old);
}

/*
 * jsonb_subscript_handler
 *		Subscripting handler for jsonb.
 *
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn jsonb_subscript_handler(fcinfo: FunctionCallInfo) -> Datum {
    static sbsroutines: SubscriptRoutines = SubscriptRoutines {
        transform: Some(jsonb_subscript_transform),
        exec_setup: Some(jsonb_exec_setup),
        fetch_strict: true,     /* fetch returns NULL for NULL inputs */
        fetch_leakproof: true,  /* fetch returns NULL for bad subscript */
        store_leakproof: false, /* ... but assignment throws error */
    };

    PointerGetDatum(&raw const sbsroutines)
}
