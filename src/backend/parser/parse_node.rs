/*-------------------------------------------------------------------------
 *
 * parse_node.rs
 *	  various routines that make nodes for querytrees
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/parser/parse_node.rs
 *
 * Ported from parse_node.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_int, c_void};
use core::mem::{MaybeUninit, size_of};
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(make_parsestate(_));
pg_check_decl!(free_parsestate(_));
pg_check_decl!(parser_errposition(_, _));
pg_check_decl!(setup_parser_errposition_callback(_, _, _));
pg_check_decl!(cancel_parser_errposition_callback(_));
pg_check_decl!(transformContainerType(_, _));
pg_check_decl!(transformContainerSubscripts(_, _, _, _, _, _));
pg_check_decl!(make_const(_, _));

/* (the C's prototype of pcb_error_callback: not needed in Rust) */

/*
 * make_parsestate
 *		Allocate and initialize a new ParseState.
 *
 * Caller should eventually release the ParseState via free_parsestate().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn make_parsestate(parentParseState: *mut ParseState) -> *mut ParseState {
    let pstate: *mut ParseState;

    pstate = palloc0_object::<ParseState>();

    (*pstate).parentParseState = parentParseState;

    /* Fill in fields that don't start at null/false/zero */
    (*pstate).p_next_resno = 1;
    (*pstate).p_resolve_unknowns = true;

    if !parentParseState.is_null() {
        (*pstate).p_sourcetext = (*parentParseState).p_sourcetext;
        /* all hooks are copied from parent */
        (*pstate).p_pre_columnref_hook = (*parentParseState).p_pre_columnref_hook;
        (*pstate).p_post_columnref_hook = (*parentParseState).p_post_columnref_hook;
        (*pstate).p_paramref_hook = (*parentParseState).p_paramref_hook;
        (*pstate).p_coerce_param_hook = (*parentParseState).p_coerce_param_hook;
        (*pstate).p_ref_hook_state = (*parentParseState).p_ref_hook_state;
        /* query environment stays in context for the whole parse analysis */
        (*pstate).p_queryEnv = (*parentParseState).p_queryEnv;
    }

    pstate
}

/*
 * free_parsestate
 *		Release a ParseState and any subsidiary resources.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn free_parsestate(pstate: *mut ParseState) {
    pg_func!(free_parsestate);
    /*
     * Check that we did not produce too many resnos; at the very least we
     * cannot allow more than 2^16, since that would exceed the range of a
     * AttrNumber. It seems safest to use MaxTupleAttributeNumber.
     */
    if (*pstate).p_next_resno.wrapping_sub(1) > MaxTupleAttributeNumber as c_int {
        ereport!(
            ERROR,
            errcode(ERRCODE_TOO_MANY_COLUMNS),
            errmsg!(
                "target lists can have at most %d entries",
                MaxTupleAttributeNumber as c_int
            )
        );
    }

    if !(*pstate).p_target_relation.is_null() {
        table_close((*pstate).p_target_relation, NoLock as LOCKMODE);
    }

    pfree(pstate as *mut c_void);
}

/*
 * parser_errposition
 *		Report a parse-analysis-time cursor position, if possible.
 *
 * This is expected to be used within an ereport() call.  The return value
 * is a dummy (always 0, in fact).
 *
 * The locations stored in raw parsetrees are byte offsets into the source
 * string.  We have to convert them to 1-based character indexes for reporting
 * to clients.  (We do things this way to avoid unnecessary overhead in the
 * normal non-error case: computing character indexes would be much more
 * expensive than storing token offsets.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn parser_errposition(pstate: *mut ParseState, location: c_int) -> c_int {
    let pos: c_int;

    /* No-op if location was not provided */
    if location < 0 {
        return 0;
    }
    /* Can't do anything if source text is not available */
    if pstate.is_null() || (*pstate).p_sourcetext.is_null() {
        return 0;
    }
    /* Convert offset to character number */
    pos = pg_mbstrlen_with_len((*pstate).p_sourcetext, location).wrapping_add(1);
    /* And pass it to the ereport mechanism */
    errposition(pos)
}

/*
 * setup_parser_errposition_callback
 *		Arrange for non-parser errors to report an error position
 *
 * Sometimes the parser calls functions that aren't part of the parser
 * subsystem and can't reasonably be passed a ParseState; yet we would
 * like any errors thrown in those functions to be tagged with a parse
 * error location.  Use this function to set up an error context stack
 * entry that will accomplish that.  Usage pattern:
 *
 *		declare a local variable "ParseCallbackState pcbstate"
 *		...
 *		setup_parser_errposition_callback(&pcbstate, pstate, location);
 *		call function that might throw error;
 *		cancel_parser_errposition_callback(&pcbstate);
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn setup_parser_errposition_callback(
    pcbstate: *mut ParseCallbackState,
    pstate: *mut ParseState,
    location: c_int,
) {
    /* Setup error traceback support for ereport() */
    (*pcbstate).pstate = pstate;
    (*pcbstate).location = location;
    (*pcbstate).errcallback.callback = Some(pcb_error_callback);
    (*pcbstate).errcallback.arg = pcbstate as *mut c_void;
    (*pcbstate).errcallback.previous = error_context_stack;
    error_context_stack = &raw mut (*pcbstate).errcallback;
}

/*
 * Cancel a previously-set-up errposition callback.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cancel_parser_errposition_callback(pcbstate: *mut ParseCallbackState) {
    /* Pop the error context stack */
    error_context_stack = (*pcbstate).errcallback.previous;
}

/*
 * Error context callback for inserting parser error location.
 *
 * Note that this will be called for *any* error occurring while the
 * callback is installed.  We avoid inserting an irrelevant error location
 * if the error is a query cancel --- are there any other important cases?
 */
/* extern "C": elog.c calls it through the error context stack */
unsafe extern "C" fn pcb_error_callback(arg: *mut c_void) {
    let pcbstate: *mut ParseCallbackState = arg as *mut ParseCallbackState;

    if geterrcode() != ERRCODE_QUERY_CANCELED {
        let _ = parser_errposition((*pcbstate).pstate, (*pcbstate).location);
    }
}

/*
 * transformContainerType()
 *		Identify the actual container type for a subscripting operation.
 *
 * containerType/containerTypmod are modified if necessary to identify
 * the actual container type and typmod.  This mainly involves smashing
 * any domain to its base type, but there are some special considerations.
 * Note that caller still needs to check if the result type is a container.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn transformContainerType(
    containerType: *mut Oid,
    containerTypmod: *mut int32,
) {
    /*
     * If the input is a domain, smash to base type, and extract the actual
     * typmod to be applied to the base type. Subscripting a domain is an
     * operation that necessarily works on the base container type, not the
     * domain itself. (Note that we provide no method whereby the creator of a
     * domain over a container type could hide its ability to be subscripted.)
     */
    *containerType = getBaseTypeAndTypmod(*containerType, containerTypmod);

    /*
     * We treat int2vector and oidvector as though they were domains over
     * int2[] and oid[].  This is needed because array slicing could create an
     * array that doesn't satisfy the dimensionality constraints of the
     * xxxvector type; so we want the result of a slice operation to be
     * considered to be of the more general type.
     */
    if *containerType == INT2VECTOROID as Oid {
        *containerType = INT2ARRAYOID as Oid;
    } else if *containerType == OIDVECTOROID as Oid {
        *containerType = OIDARRAYOID as Oid;
    }
}

/*
 * transformContainerSubscripts()
 *		Transform container (array, etc) subscripting.  This is used for both
 *		container fetch and container assignment.
 *
 * In a container fetch, we are given a source container value and we produce
 * an expression that represents the result of extracting a single container
 * element or a container slice.
 *
 * Container assignments are treated basically the same as container fetches
 * here.  The caller will modify the result node to insert the source value
 * that is to be assigned to the element or slice that a fetch would have
 * retrieved.  The execution result will be a new container value with
 * the source value inserted into the right part of the container.
 *
 * For both cases, if the source is of a domain-over-container type, the
 * result is the same as if it had been of the container type; essentially,
 * we must fold a domain to its base type before applying subscripting.
 * (Note that int2vector and oidvector are treated as domains here.)
 *
 * pstate			Parse state
 * containerBase	Already-transformed expression for the container as a whole
 * containerType	OID of container's datatype (should match type of
 *					containerBase, or be the base type of containerBase's
 *					domain type)
 * containerTypMod	typmod for the container
 * indirection		Untransformed list of subscripts (must not be NIL)
 * isAssignment		True if this will become a container assignment.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn transformContainerSubscripts(
    pstate: *mut ParseState,
    containerBase: *mut Node,
    mut containerType: Oid,
    mut containerTypMod: int32,
    indirection: *mut List,
    isAssignment: bool,
) -> *mut SubscriptingRef {
    pg_func!(transformContainerSubscripts);
    let sbsref: *mut SubscriptingRef;
    let sbsroutines: *const SubscriptRoutines;
    let mut elementType: Oid = 0;
    let mut isSlice: bool = false;
    let mut idx: *mut ListCell;

    /*
     * Determine the actual container type, smashing any domain.  In the
     * assignment case the caller already did this, since it also needs to
     * know the actual container type.
     */
    if !isAssignment {
        transformContainerType(&raw mut containerType, &raw mut containerTypMod);
    }

    /*
     * Verify that the container type is subscriptable, and get its support
     * functions and typelem.
     */
    sbsroutines = getSubscriptingRoutines(containerType, &raw mut elementType);
    if sbsroutines.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATATYPE_MISMATCH),
            errmsg!(
                "cannot subscript type %s because it does not support subscripting",
                format_type_be(containerType)
            ),
            parser_errposition(pstate, exprLocation(containerBase))
        );
    }

    /*
     * Detect whether any of the indirection items are slice specifiers.
     *
     * A list containing only simple subscripts refers to a single container
     * element.  If any of the items are slice specifiers (lower:upper), then
     * the subscript expression means a container slice operation.
     */
    foreach!(idx, indirection, {
        let ai: *mut A_Indices = lfirst_node::<A_Indices>(T_A_Indices, idx);

        if (*ai).is_slice {
            isSlice = true;
            break;
        }
    });

    /*
     * Ready to build the SubscriptingRef node.
     */
    sbsref = makeNode::<SubscriptingRef>(T_SubscriptingRef);

    (*sbsref).refcontainertype = containerType;
    (*sbsref).refelemtype = elementType;
    /* refrestype is to be set by container-specific logic */
    (*sbsref).reftypmod = containerTypMod;
    /* refcollid will be set by parse_collate.c */
    /* refupperindexpr, reflowerindexpr are to be set by container logic */
    (*sbsref).refexpr = containerBase as *mut Expr;
    (*sbsref).refassgnexpr = null_mut(); /* caller will fill if it's an assignment */

    /*
     * Call the container-type-specific logic to transform the subscripts and
     * determine the subscripting result type.
     */
    (*sbsroutines).transform.unwrap_unchecked()(sbsref, indirection, pstate, isSlice, isAssignment);

    /*
     * Verify we got a valid type (this defends, for example, against someone
     * using array_subscript_handler as typsubscript without setting typelem).
     */
    if !OidIsValid((*sbsref).refrestype) {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATATYPE_MISMATCH),
            errmsg!(
                "cannot subscript type %s because it does not support subscripting",
                format_type_be(containerType)
            )
        );
    }

    sbsref
}

/*
 * make_const
 *
 *	Convert an A_Const node (as returned by the grammar) to a Const node
 *	of the "natural" type for the constant.  Note that this routine is
 *	only used when there is no explicit cast for the constant, so we
 *	have to guess what type is wanted.
 *
 *	For string literals we produce a constant of type UNKNOWN ---- whose
 *	representation is the same as cstring, but it indicates to later type
 *	resolution that we're not sure yet what type it should be considered.
 *	Explicit "NULL" constants are also typed as UNKNOWN.
 *
 *	For integers and floats we produce int4, int8, or numeric depending
 *	on the value of the number.  XXX We should produce int2 as well,
 *	but additional cleanup is needed before we can do that; there are
 *	too many examples that fail if we try.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn make_const(pstate: *mut ParseState, aconst: *mut A_Const) -> *mut Const {
    pg_func!(make_const);
    let con: *mut Const;
    let val: Datum;
    let typeid: Oid;
    let typelen: c_int;
    let typebyval: bool;
    let mut pcbstate = MaybeUninit::<ParseCallbackState>::uninit();

    if (*aconst).isnull {
        /* return a null const */
        con = makeConst(
            UNKNOWNOID as Oid,
            -1,
            InvalidOid,
            -2,
            0 as Datum,
            true,
            false,
        );
        (*con).location = (*aconst).location;
        return con;
    }

    match nodeTag(&raw const (*aconst).val) {
        T_Integer => {
            val = Int32GetDatum(intVal(&raw const (*aconst).val));

            typeid = INT4OID as Oid;
            typelen = size_of::<int32>() as c_int;
            typebyval = true;
        }

        T_Float => {
            /* could be an oversize integer as well as a float ... */

            /* ErrorSaveContext escontext = {T_ErrorSaveContext}; the rest is zeroed */
            let mut escontext: ErrorSaveContext = ErrorSaveContext {
                type_: T_ErrorSaveContext,
                error_occurred: false,
                details_wanted: false,
                error_data: null_mut(),
            };
            let val64: int64;

            val64 = pg_strtoint64_safe((*aconst).val.fval.fval, &raw mut escontext as *mut Node);
            if !escontext.error_occurred {
                /*
                 * It might actually fit in int32. Probably only INT_MIN
                 * can occur, but we'll code the test generally just to be
                 * sure.
                 */
                let val32: int32 = val64 as int32;

                if val64 == val32 as int64 {
                    val = Int32GetDatum(val32);

                    typeid = INT4OID as Oid;
                    typelen = size_of::<int32>() as c_int;
                    typebyval = true;
                } else {
                    val = Int64GetDatum(val64);

                    typeid = INT8OID as Oid;
                    typelen = size_of::<int64>() as c_int;
                    typebyval = true;
                }
            } else {
                /* arrange to report location if numeric_in() fails */
                setup_parser_errposition_callback(
                    pcbstate.as_mut_ptr(),
                    pstate,
                    (*aconst).location,
                );
                val = DirectFunctionCall3(
                    numeric_in,
                    CStringGetDatum((*aconst).val.fval.fval),
                    ObjectIdGetDatum(InvalidOid),
                    Int32GetDatum(-1),
                );
                cancel_parser_errposition_callback(pcbstate.as_mut_ptr());

                typeid = NUMERICOID as Oid;
                typelen = -1; /* variable len */
                typebyval = false;
            }
        }

        T_Boolean => {
            val = BoolGetDatum(boolVal(&raw const (*aconst).val));

            typeid = BOOLOID as Oid;
            typelen = 1;
            typebyval = true;
        }

        T_String => {
            /*
             * We assume here that UNKNOWN's internal representation is the
             * same as CSTRING
             */
            val = CStringGetDatum(strVal(&raw const (*aconst).val));

            typeid = UNKNOWNOID as Oid; /* will be coerced later */
            typelen = -2; /* cstring-style varwidth type */
            typebyval = false;
        }

        T_BitString => {
            /* arrange to report location if bit_in() fails */
            setup_parser_errposition_callback(pcbstate.as_mut_ptr(), pstate, (*aconst).location);
            val = DirectFunctionCall3(
                bit_in,
                CStringGetDatum((*aconst).val.bsval.bsval),
                ObjectIdGetDatum(InvalidOid),
                Int32GetDatum(-1),
            );
            cancel_parser_errposition_callback(pcbstate.as_mut_ptr());
            typeid = BITOID as Oid;
            typelen = -1;
            typebyval = false;
        }

        _ => {
            elog!(
                ERROR,
                "unrecognized node type: %d",
                nodeTag(&raw const (*aconst).val) as c_int
            );
            /* return NULL;  keep compiler quiet */
        }
    }

    con = makeConst(
        typeid, -1,         /* typmod -1 is OK for all cases */
        InvalidOid, /* all cases are uncollatable types */
        typelen, val, false, typebyval,
    );
    (*con).location = (*aconst).location;

    con
}
