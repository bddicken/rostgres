/*-------------------------------------------------------------------------
 *
 * arraysubs.rs
 *	  Subscripting support functions for arrays.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/utils/adt/arraysubs.rs
 *
 * Ported from arraysubs.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::size_of;
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(array_subscript_handler(_));
pg_check_decl!(raw_array_subscript_handler(_));
pg_check_decl!(array_subscript_handler_support(_));

/* SubscriptingRefState.workspace for array subscripting execution */
#[repr(C)]
struct ArraySubWorkspace {
    /* Values determined during expression compilation */
    refelemtype: Oid,     /* OID of the array element type */
    refattrlength: int16, /* typlen of array type */
    refelemlength: int16, /* typlen of the array element type */
    refelembyval: bool,   /* is the element type pass-by-value? */
    refelemalign: c_char, /* typalign of the element type */

    /*
     * Subscript values converted to integers.  Note that these arrays must be
     * of length MAXDIM even when dealing with fewer subscripts, because
     * array_get/set_slice may scribble on the extra entries.
     */
    upperindex: [c_int; MAXDIM as usize],
    lowerindex: [c_int; MAXDIM as usize],
}

/*
 * workspace->upperindex and workspace->lowerindex as the C uses them: the
 * array decays to a pointer to its first element, which is indexed or passed
 * on as an int *.
 */
unsafe fn upperindex(workspace: *mut ArraySubWorkspace) -> *mut c_int {
    (&raw mut (*workspace).upperindex).cast::<c_int>()
}

unsafe fn lowerindex(workspace: *mut ArraySubWorkspace) -> *mut c_int {
    (&raw mut (*workspace).lowerindex).cast::<c_int>()
}

/*
 * Finish parse analysis of a SubscriptingRef expression for an array.
 *
 * Transform the subscript expressions, coerce them to integers,
 * and determine the result type of the SubscriptingRef node.
 *
 * Static in the C, but stored in a SubscriptRoutines (SubscriptTransform), a
 * C function pointer, so it has the C ABI.
 */
#[allow(unused_variables)]
unsafe extern "C" fn array_subscript_transform(
    sbsref: *mut SubscriptingRef,
    indirection: *mut List,
    pstate: *mut ParseState,
    isSlice: bool,
    isAssignment: bool,
) {
    pg_func!(array_subscript_transform);
    let mut upperIndexpr: *mut List = NIL;
    let mut lowerIndexpr: *mut List = NIL;
    let mut idx: *mut ListCell;

    /*
     * Transform the subscript expressions, and separate upper and lower
     * bounds into two lists.
     *
     * If we have a container slice expression, we convert any non-slice
     * indirection items to slices by treating the single subscript as the
     * upper bound and supplying an assumed lower bound of 1.
     */
    foreach!(idx, indirection, {
        let ai: *mut A_Indices = lfirst_node::<A_Indices>(T_A_Indices, idx);
        let mut subexpr: *mut Node;

        if isSlice {
            if !(*ai).lidx.is_null() {
                subexpr = transformExpr(pstate, (*ai).lidx, (*pstate).p_expr_kind);
                /* If it's not int4 already, try to coerce */
                subexpr = coerce_to_target_type(
                    pstate,
                    subexpr,
                    exprType(subexpr),
                    INT4OID as Oid,
                    -1,
                    COERCION_ASSIGNMENT,
                    COERCE_IMPLICIT_CAST,
                    -1,
                );
                if subexpr.is_null() {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_DATATYPE_MISMATCH),
                        errmsg!("array subscript must have type integer"),
                        parser_errposition(pstate, exprLocation((*ai).lidx))
                    );
                }
            } else if !(*ai).is_slice {
                /* Make a constant 1 */
                subexpr = makeConst(
                    INT4OID as Oid,
                    -1,
                    InvalidOid,
                    size_of::<int32>() as c_int,
                    Int32GetDatum(1),
                    false,
                    true,
                ) as *mut Node; /* pass by value */
            } else {
                /* Slice with omitted lower bound, put NULL into the list */
                subexpr = null_mut();
            }
            lowerIndexpr = lappend(lowerIndexpr, subexpr as *mut c_void);
        } else {
            Assert!((*ai).lidx.is_null() && !(*ai).is_slice);
        }

        if !(*ai).uidx.is_null() {
            subexpr = transformExpr(pstate, (*ai).uidx, (*pstate).p_expr_kind);
            /* If it's not int4 already, try to coerce */
            subexpr = coerce_to_target_type(
                pstate,
                subexpr,
                exprType(subexpr),
                INT4OID as Oid,
                -1,
                COERCION_ASSIGNMENT,
                COERCE_IMPLICIT_CAST,
                -1,
            );
            if subexpr.is_null() {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_DATATYPE_MISMATCH),
                    errmsg!("array subscript must have type integer"),
                    parser_errposition(pstate, exprLocation((*ai).uidx))
                );
            }
        } else {
            /* Slice with omitted upper bound, put NULL into the list */
            Assert!(isSlice && (*ai).is_slice);
            subexpr = null_mut();
        }
        upperIndexpr = lappend(upperIndexpr, subexpr as *mut c_void);
    });

    /* ... and store the transformed lists into the SubscriptingRef node */
    (*sbsref).refupperindexpr = upperIndexpr;
    (*sbsref).reflowerindexpr = lowerIndexpr;

    /* Verify subscript list lengths are within implementation limit */
    if list_length(upperIndexpr) > MAXDIM {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
            errmsg!(
                "number of array dimensions (%d) exceeds the maximum allowed (%d)",
                list_length(upperIndexpr),
                MAXDIM
            )
        );
    }
    /* We need not check lowerIndexpr separately */

    /*
     * Determine the result type of the subscripting operation.  It's the same
     * as the array type if we're slicing, else it's the element type.  In
     * either case, the typmod is the same as the array's, so we need not
     * change reftypmod.
     */
    if isSlice {
        (*sbsref).refrestype = (*sbsref).refcontainertype;
    } else {
        (*sbsref).refrestype = (*sbsref).refelemtype;
    }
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
 * We convert all the subscripts to plain integers and save them in the
 * sbsrefstate->workspace arrays.
 *
 * Static in the C, but stored in a SubscriptExecSteps
 * (ExecEvalBoolSubroutine), so it has the C ABI.
 */
#[allow(unused_variables)]
unsafe extern "C" fn array_subscript_check_subscripts(
    state: *mut ExprState,
    op: *mut ExprEvalStep,
    econtext: *mut ExprContext,
) -> bool {
    pg_func!(array_subscript_check_subscripts);
    let sbsrefstate: *mut SubscriptingRefState = (*op).d.sbsref_subscript.state;
    let workspace: *mut ArraySubWorkspace = (*sbsrefstate).workspace as *mut ArraySubWorkspace;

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
                        errmsg!("array subscript in assignment must not be null")
                    );
                }
                *(*op).resnull = true;
                return false;
            }
            *upperindex(workspace).offset(i as isize) =
                DatumGetInt32(*(*sbsrefstate).upperindex.offset(i as isize));
        }
        i += 1;
    }

    /* Likewise for lower subscripts */
    let mut i: c_int = 0;
    while i < (*sbsrefstate).numlower {
        if *(*sbsrefstate).lowerprovided.offset(i as isize) {
            /* If any index expr yields NULL, result is NULL or error */
            if *(*sbsrefstate).lowerindexnull.offset(i as isize) {
                if (*sbsrefstate).isassignment {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_NULL_VALUE_NOT_ALLOWED),
                        errmsg!("array subscript in assignment must not be null")
                    );
                }
                *(*op).resnull = true;
                return false;
            }
            *lowerindex(workspace).offset(i as isize) =
                DatumGetInt32(*(*sbsrefstate).lowerindex.offset(i as isize));
        }
        i += 1;
    }

    true
}

/*
 * Evaluate SubscriptingRef fetch for an array element.
 *
 * Source container is in step's result variable (it's known not NULL, since
 * we set fetch_strict to true), and indexes have already been evaluated into
 * workspace array.
 *
 * Static in the C, but stored in a SubscriptExecSteps (ExecEvalSubroutine),
 * so it has the C ABI.
 */
#[allow(unused_variables)]
unsafe extern "C" fn array_subscript_fetch(
    state: *mut ExprState,
    op: *mut ExprEvalStep,
    econtext: *mut ExprContext,
) {
    let sbsrefstate: *mut SubscriptingRefState = (*op).d.sbsref.state;
    let workspace: *mut ArraySubWorkspace = (*sbsrefstate).workspace as *mut ArraySubWorkspace;

    /* Should not get here if source array (or any subscript) is null */
    Assert!(!(*(*op).resnull));

    *(*op).resvalue = array_get_element(
        *(*op).resvalue,
        (*sbsrefstate).numupper,
        upperindex(workspace),
        (*workspace).refattrlength as c_int,
        (*workspace).refelemlength as c_int,
        (*workspace).refelembyval,
        (*workspace).refelemalign,
        (*op).resnull,
    );
}

/*
 * Evaluate SubscriptingRef fetch for an array slice.
 *
 * Source container is in step's result variable (it's known not NULL, since
 * we set fetch_strict to true), and indexes have already been evaluated into
 * workspace array.
 *
 * Static in the C, but stored in a SubscriptExecSteps (ExecEvalSubroutine),
 * so it has the C ABI.
 */
#[allow(unused_variables)]
unsafe extern "C" fn array_subscript_fetch_slice(
    state: *mut ExprState,
    op: *mut ExprEvalStep,
    econtext: *mut ExprContext,
) {
    let sbsrefstate: *mut SubscriptingRefState = (*op).d.sbsref.state;
    let workspace: *mut ArraySubWorkspace = (*sbsrefstate).workspace as *mut ArraySubWorkspace;

    /* Should not get here if source array (or any subscript) is null */
    Assert!(!(*(*op).resnull));

    *(*op).resvalue = array_get_slice(
        *(*op).resvalue,
        (*sbsrefstate).numupper,
        upperindex(workspace),
        lowerindex(workspace),
        (*sbsrefstate).upperprovided,
        (*sbsrefstate).lowerprovided,
        (*workspace).refattrlength as c_int,
        (*workspace).refelemlength as c_int,
        (*workspace).refelembyval,
        (*workspace).refelemalign,
    );
    /* The slice is never NULL, so no need to change *op->resnull */
}

/*
 * Evaluate SubscriptingRef assignment for an array element assignment.
 *
 * Input container (possibly null) is in result area, replacement value is in
 * SubscriptingRefState's replacevalue/replacenull.
 *
 * Static in the C, but stored in a SubscriptExecSteps (ExecEvalSubroutine),
 * so it has the C ABI.
 */
#[allow(unused_variables)]
unsafe extern "C" fn array_subscript_assign(
    state: *mut ExprState,
    op: *mut ExprEvalStep,
    econtext: *mut ExprContext,
) {
    let sbsrefstate: *mut SubscriptingRefState = (*op).d.sbsref.state;
    let workspace: *mut ArraySubWorkspace = (*sbsrefstate).workspace as *mut ArraySubWorkspace;
    let mut arraySource: Datum = *(*op).resvalue;

    /*
     * For an assignment to a fixed-length array type, both the original array
     * and the value to be assigned into it must be non-NULL, else we punt and
     * return the original array.
     */
    if (*workspace).refattrlength > 0 {
        if *(*op).resnull || (*sbsrefstate).replacenull {
            return;
        }
    }

    /*
     * For assignment to varlena arrays, we handle a NULL original array by
     * substituting an empty (zero-dimensional) array; insertion of the new
     * element will result in a singleton array value.  It does not matter
     * whether the new element is NULL.
     */
    if *(*op).resnull {
        arraySource = PointerGetDatum(construct_empty_array((*workspace).refelemtype));
        *(*op).resnull = false;
    }

    *(*op).resvalue = array_set_element(
        arraySource,
        (*sbsrefstate).numupper,
        upperindex(workspace),
        (*sbsrefstate).replacevalue,
        (*sbsrefstate).replacenull,
        (*workspace).refattrlength as c_int,
        (*workspace).refelemlength as c_int,
        (*workspace).refelembyval,
        (*workspace).refelemalign,
    );
    /* The result is never NULL, so no need to change *op->resnull */
}

/*
 * Evaluate SubscriptingRef assignment for an array slice assignment.
 *
 * Input container (possibly null) is in result area, replacement value is in
 * SubscriptingRefState's replacevalue/replacenull.
 *
 * Static in the C, but stored in a SubscriptExecSteps (ExecEvalSubroutine),
 * so it has the C ABI.
 */
#[allow(unused_variables)]
unsafe extern "C" fn array_subscript_assign_slice(
    state: *mut ExprState,
    op: *mut ExprEvalStep,
    econtext: *mut ExprContext,
) {
    let sbsrefstate: *mut SubscriptingRefState = (*op).d.sbsref.state;
    let workspace: *mut ArraySubWorkspace = (*sbsrefstate).workspace as *mut ArraySubWorkspace;
    let mut arraySource: Datum = *(*op).resvalue;

    /*
     * For an assignment to a fixed-length array type, both the original array
     * and the value to be assigned into it must be non-NULL, else we punt and
     * return the original array.
     */
    if (*workspace).refattrlength > 0 {
        if *(*op).resnull || (*sbsrefstate).replacenull {
            return;
        }
    }

    /*
     * For assignment to varlena arrays, we handle a NULL original array by
     * substituting an empty (zero-dimensional) array; insertion of the new
     * element will result in a singleton array value.  It does not matter
     * whether the new element is NULL.
     */
    if *(*op).resnull {
        arraySource = PointerGetDatum(construct_empty_array((*workspace).refelemtype));
        *(*op).resnull = false;
    }

    *(*op).resvalue = array_set_slice(
        arraySource,
        (*sbsrefstate).numupper,
        upperindex(workspace),
        lowerindex(workspace),
        (*sbsrefstate).upperprovided,
        (*sbsrefstate).lowerprovided,
        (*sbsrefstate).replacevalue,
        (*sbsrefstate).replacenull,
        (*workspace).refattrlength as c_int,
        (*workspace).refelemlength as c_int,
        (*workspace).refelembyval,
        (*workspace).refelemalign,
    );
    /* The result is never NULL, so no need to change *op->resnull */
}

/*
 * Compute old array element value for a SubscriptingRef assignment
 * expression.  Will only be called if the new-value subexpression
 * contains SubscriptingRef or FieldStore.  This is the same as the
 * regular fetch case, except that we have to handle a null array,
 * and the value should be stored into the SubscriptingRefState's
 * prevvalue/prevnull fields.
 *
 * Static in the C, but stored in a SubscriptExecSteps (ExecEvalSubroutine),
 * so it has the C ABI.
 */
#[allow(unused_variables)]
unsafe extern "C" fn array_subscript_fetch_old(
    state: *mut ExprState,
    op: *mut ExprEvalStep,
    econtext: *mut ExprContext,
) {
    let sbsrefstate: *mut SubscriptingRefState = (*op).d.sbsref.state;
    let workspace: *mut ArraySubWorkspace = (*sbsrefstate).workspace as *mut ArraySubWorkspace;

    if *(*op).resnull {
        /* whole array is null, so any element is too */
        (*sbsrefstate).prevvalue = 0 as Datum;
        (*sbsrefstate).prevnull = true;
    } else {
        (*sbsrefstate).prevvalue = array_get_element(
            *(*op).resvalue,
            (*sbsrefstate).numupper,
            upperindex(workspace),
            (*workspace).refattrlength as c_int,
            (*workspace).refelemlength as c_int,
            (*workspace).refelembyval,
            (*workspace).refelemalign,
            &raw mut (*sbsrefstate).prevnull,
        );
    }
}

/*
 * Compute old array slice value for a SubscriptingRef assignment
 * expression.  Will only be called if the new-value subexpression
 * contains SubscriptingRef or FieldStore.  This is the same as the
 * regular fetch case, except that we have to handle a null array,
 * and the value should be stored into the SubscriptingRefState's
 * prevvalue/prevnull fields.
 *
 * Note: this is presently dead code, because the new value for a
 * slice would have to be an array, so it couldn't directly contain a
 * FieldStore; nor could it contain a SubscriptingRef assignment, since
 * we consider adjacent subscripts to index one multidimensional array
 * not nested array types.  Future generalizations might make this
 * reachable, however.
 *
 * Static in the C, but stored in a SubscriptExecSteps (ExecEvalSubroutine),
 * so it has the C ABI.
 */
#[allow(unused_variables)]
unsafe extern "C" fn array_subscript_fetch_old_slice(
    state: *mut ExprState,
    op: *mut ExprEvalStep,
    econtext: *mut ExprContext,
) {
    let sbsrefstate: *mut SubscriptingRefState = (*op).d.sbsref.state;
    let workspace: *mut ArraySubWorkspace = (*sbsrefstate).workspace as *mut ArraySubWorkspace;

    if *(*op).resnull {
        /* whole array is null, so any slice is too */
        (*sbsrefstate).prevvalue = 0 as Datum;
        (*sbsrefstate).prevnull = true;
    } else {
        (*sbsrefstate).prevvalue = array_get_slice(
            *(*op).resvalue,
            (*sbsrefstate).numupper,
            upperindex(workspace),
            lowerindex(workspace),
            (*sbsrefstate).upperprovided,
            (*sbsrefstate).lowerprovided,
            (*workspace).refattrlength as c_int,
            (*workspace).refelemlength as c_int,
            (*workspace).refelembyval,
            (*workspace).refelemalign,
        );
        /* slices of non-null arrays are never null */
        (*sbsrefstate).prevnull = false;
    }
}

/*
 * Set up execution state for an array subscript operation.
 *
 * Static in the C, but stored in a SubscriptRoutines (SubscriptExecSetup), so
 * it has the C ABI.
 */
unsafe extern "C" fn array_exec_setup(
    sbsref: *const SubscriptingRef,
    sbsrefstate: *mut SubscriptingRefState,
    methods: *mut SubscriptExecSteps,
) {
    pg_func!(array_exec_setup);
    let is_slice: bool = (*sbsrefstate).numlower != 0;
    let workspace: *mut ArraySubWorkspace;

    /*
     * Enforce the implementation limit on number of array subscripts.  This
     * check isn't entirely redundant with checking at parse time; conceivably
     * the expression was stored by a backend with a different MAXDIM value.
     */
    if (*sbsrefstate).numupper > MAXDIM {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
            errmsg!(
                "number of array dimensions (%d) exceeds the maximum allowed (%d)",
                (*sbsrefstate).numupper,
                MAXDIM
            )
        );
    }

    /* Should be impossible if parser is sane, but check anyway: */
    if (*sbsrefstate).numlower != 0 && (*sbsrefstate).numupper != (*sbsrefstate).numlower {
        elog!(ERROR, "upper and lower index lists are not same length");
    }

    /*
     * Allocate type-specific workspace.
     */
    workspace = palloc_object::<ArraySubWorkspace>();
    (*sbsrefstate).workspace = workspace as *mut c_void;

    /*
     * Collect datatype details we'll need at execution.
     */
    (*workspace).refelemtype = (*sbsref).refelemtype;
    (*workspace).refattrlength = get_typlen((*sbsref).refcontainertype);
    get_typlenbyvalalign(
        (*sbsref).refelemtype,
        &raw mut (*workspace).refelemlength,
        &raw mut (*workspace).refelembyval,
        &raw mut (*workspace).refelemalign,
    );

    /*
     * Pass back pointers to appropriate step execution functions.
     */
    (*methods).sbs_check_subscripts = Some(array_subscript_check_subscripts);
    if is_slice {
        (*methods).sbs_fetch = Some(array_subscript_fetch_slice);
        (*methods).sbs_assign = Some(array_subscript_assign_slice);
        (*methods).sbs_fetch_old = Some(array_subscript_fetch_old_slice);
    } else {
        (*methods).sbs_fetch = Some(array_subscript_fetch);
        (*methods).sbs_assign = Some(array_subscript_assign);
        (*methods).sbs_fetch_old = Some(array_subscript_fetch_old);
    }
}

/*
 * array_subscript_handler
 *		Subscripting handler for standard varlena arrays.
 *
 * This should be used only for "true" array types, which have array headers
 * as understood by the varlena array routines, and are referenced by the
 * element type's pg_type.typarray field.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn array_subscript_handler(fcinfo: FunctionCallInfo) -> Datum {
    static sbsroutines: SubscriptRoutines = SubscriptRoutines {
        transform: Some(array_subscript_transform),
        exec_setup: Some(array_exec_setup),
        fetch_strict: true,     /* fetch returns NULL for NULL inputs */
        fetch_leakproof: true,  /* fetch returns NULL for bad subscript */
        store_leakproof: false, /* ... but assignment throws error */
    };

    PointerGetDatum(&raw const sbsroutines)
}

/*
 * raw_array_subscript_handler
 *		Subscripting handler for "raw" arrays.
 *
 * A "raw" array just contains N independent instances of the element type.
 * Currently we require both the element type and the array type to be fixed
 * length, but it wouldn't be too hard to relax that for the array type.
 *
 * As of now, all the support code is shared with standard varlena arrays.
 * We may split those into separate code paths, but probably that would yield
 * only marginal speedups.  The main point of having a separate handler is
 * so that pg_type.typsubscript clearly indicates the type's semantics.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn raw_array_subscript_handler(fcinfo: FunctionCallInfo) -> Datum {
    static sbsroutines: SubscriptRoutines = SubscriptRoutines {
        transform: Some(array_subscript_transform),
        exec_setup: Some(array_exec_setup),
        fetch_strict: true,     /* fetch returns NULL for NULL inputs */
        fetch_leakproof: true,  /* fetch returns NULL for bad subscript */
        store_leakproof: false, /* ... but assignment throws error */
    };

    PointerGetDatum(&raw const sbsroutines)
}

/*
 * array_subscript_handler_support()
 *
 * Planner support function for array_subscript_handler()
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn array_subscript_handler_support(fcinfo: FunctionCallInfo) -> Datum {
    let rawreq: *mut Node = PG_GETARG_POINTER(fcinfo, 0) as *mut Node;
    let mut ret: *mut Node = null_mut();

    if IsA(rawreq, T_SupportRequestModifyInPlace) {
        /*
         * We can optimize in-place subscripted assignment if the refexpr is
         * the array being assigned to.  We don't need to worry about array
         * references within the refassgnexpr or the subscripts; however, if
         * there's no refassgnexpr then it's a fetch which there's no need to
         * optimize.
         */
        let req: *mut SupportRequestModifyInPlace = rawreq as *mut SupportRequestModifyInPlace;
        let refexpr: *mut Param = *linitial((*req).args) as *mut Param;

        if !refexpr.is_null()
            && IsA(refexpr, T_Param)
            && (*refexpr).paramkind == PARAM_EXTERN
            && (*refexpr).paramid == (*req).paramid
            && !(*lsecond((*req).args)).is_null()
        {
            ret = refexpr as *mut Node;
        }
    }

    PointerGetDatum(ret)
}
