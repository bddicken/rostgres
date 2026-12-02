/*-------------------------------------------------------------------------
 *
 * parse_param.rs
 *	  handle parameters in parser
 *
 * This code covers two cases that are used within the core backend:
 *		* a fixed list of parameters with known types
 *		* an expandable list of parameters whose types can optionally
 *		  be determined from context
 * In both cases, only explicit $n references (ParamRef nodes) are supported.
 *
 * Note that other approaches to parameters are possible using the parser
 * hooks defined in ParseState.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/parser/parse_param.rs
 *
 * Ported from parse_param.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_int, c_void};
use core::mem::{offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(setup_parse_fixed_parameters(_, _, _));
pg_check_decl!(setup_parse_variable_parameters(_, _, _));
pg_check_decl!(check_variable_parameters(_, _));
pg_check_decl!(query_contains_extern_params(_));

#[repr(C)]
struct FixedParamState {
    paramTypes: *const Oid, /* array of parameter type OIDs */
    numParams: c_int,       /* number of array entries */
}

/* sizeof and offsetof in the C (64-bit) */
const _: () = assert!(size_of::<FixedParamState>() == 16);
const _: () = assert!(offset_of!(FixedParamState, paramTypes) == 0);
const _: () = assert!(offset_of!(FixedParamState, numParams) == 8);

/*
 * In the varparams case, the caller-supplied OID array (if any) can be
 * re-palloc'd larger at need.  A zero array entry means that parameter number
 * hasn't been seen, while UNKNOWNOID means the parameter has been used but
 * its type is not yet known.
 */
#[repr(C)]
struct VarParamState {
    paramTypes: *mut *mut Oid, /* array of parameter type OIDs */
    numParams: *mut c_int,     /* number of array entries */
}

/* sizeof and offsetof in the C (64-bit) */
const _: () = assert!(size_of::<VarParamState>() == 16);
const _: () = assert!(offset_of!(VarParamState, paramTypes) == 0);
const _: () = assert!(offset_of!(VarParamState, numParams) == 8);

/* (the C's prototypes of the static functions: not needed in Rust) */

/*
 * Set up to process a query containing references to fixed parameters.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn setup_parse_fixed_parameters(
    pstate: *mut ParseState,
    paramTypes: *const Oid,
    numParams: c_int,
) {
    let parstate: *mut FixedParamState = palloc_object::<FixedParamState>();

    (*parstate).paramTypes = paramTypes;
    (*parstate).numParams = numParams;
    (*pstate).p_ref_hook_state = parstate as *mut c_void;
    (*pstate).p_paramref_hook = Some(fixed_paramref_hook);
    /* no need to use p_coerce_param_hook */
}

/*
 * Set up to process a query containing references to variable parameters.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn setup_parse_variable_parameters(
    pstate: *mut ParseState,
    paramTypes: *mut *mut Oid,
    numParams: *mut c_int,
) {
    let parstate: *mut VarParamState = palloc_object::<VarParamState>();

    (*parstate).paramTypes = paramTypes;
    (*parstate).numParams = numParams;
    (*pstate).p_ref_hook_state = parstate as *mut c_void;
    (*pstate).p_paramref_hook = Some(variable_paramref_hook);
    (*pstate).p_coerce_param_hook = Some(variable_coerce_param_hook);
}

/*
 * Transform a ParamRef using fixed parameter types.
 */
/* extern "C": the parser calls it through p_paramref_hook */
unsafe extern "C" fn fixed_paramref_hook(
    pstate: *mut ParseState,
    pref: *mut ParamRef,
) -> *mut Node {
    pg_func!(fixed_paramref_hook);
    let parstate: *mut FixedParamState = (*pstate).p_ref_hook_state as *mut FixedParamState;
    let paramno: c_int = (*pref).number;
    let param: *mut Param;

    /* Check parameter number is valid */
    if paramno <= 0
        || paramno > (*parstate).numParams
        || !OidIsValid(*(*parstate).paramTypes.offset((paramno - 1) as isize))
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_PARAMETER),
            errmsg!("there is no parameter $%d", paramno),
            parser_errposition(pstate, (*pref).location)
        );
    }

    param = makeNode::<Param>(T_Param);
    (*param).paramkind = PARAM_EXTERN;
    (*param).paramid = paramno;
    (*param).paramtype = *(*parstate).paramTypes.offset((paramno - 1) as isize);
    (*param).paramtypmod = -1;
    (*param).paramcollid = get_typcollation((*param).paramtype);
    (*param).location = (*pref).location;

    param as *mut Node
}

/*
 * Transform a ParamRef using variable parameter types.
 *
 * The only difference here is we must enlarge the parameter type array
 * as needed.
 */
/* extern "C": the parser calls it through p_paramref_hook */
unsafe extern "C" fn variable_paramref_hook(
    pstate: *mut ParseState,
    pref: *mut ParamRef,
) -> *mut Node {
    pg_func!(variable_paramref_hook);
    let parstate: *mut VarParamState = (*pstate).p_ref_hook_state as *mut VarParamState;
    let paramno: c_int = (*pref).number;
    let pptype: *mut Oid;
    let param: *mut Param;

    /* Check parameter number is in range */
    if paramno <= 0 || paramno as Size > MaxAllocSize / size_of::<Oid>() {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_PARAMETER),
            errmsg!("there is no parameter $%d", paramno),
            parser_errposition(pstate, (*pref).location)
        );
    }
    if paramno > *(*parstate).numParams {
        /* Need to enlarge param array */
        if !(*(*parstate).paramTypes).is_null() {
            *(*parstate).paramTypes = repalloc0_array::<Oid>(
                *(*parstate).paramTypes,
                *(*parstate).numParams as Size,
                paramno as Size,
            );
        } else {
            *(*parstate).paramTypes = palloc0_array::<Oid>(paramno as Size);
        }
        *(*parstate).numParams = paramno;
    }

    /* Locate param's slot in array */
    pptype = (*(*parstate).paramTypes).offset((paramno - 1) as isize);

    /* If not seen before, initialize to UNKNOWN type */
    if *pptype == InvalidOid {
        *pptype = UNKNOWNOID as Oid;
    }

    /*
     * If the argument is of type void and it's procedure call, interpret it
     * as unknown.  This allows the JDBC driver to not have to distinguish
     * function and procedure calls.  See also another component of this hack
     * in ParseFuncOrColumn().
     */
    if *pptype == VOIDOID as Oid && (*pstate).p_expr_kind == EXPR_KIND_CALL_ARGUMENT {
        *pptype = UNKNOWNOID as Oid;
    }

    param = makeNode::<Param>(T_Param);
    (*param).paramkind = PARAM_EXTERN;
    (*param).paramid = paramno;
    (*param).paramtype = *pptype;
    (*param).paramtypmod = -1;
    (*param).paramcollid = get_typcollation((*param).paramtype);
    (*param).location = (*pref).location;

    param as *mut Node
}

/*
 * Coerce a Param to a query-requested datatype, in the varparams case.
 */
/* extern "C": the parser calls it through p_coerce_param_hook */
#[allow(unused_variables)] /* targetTypeMod, as in the C */
unsafe extern "C" fn variable_coerce_param_hook(
    pstate: *mut ParseState,
    param: *mut Param,
    targetTypeId: Oid,
    targetTypeMod: int32,
    location: c_int,
) -> *mut Node {
    pg_func!(variable_coerce_param_hook);
    if (*param).paramkind == PARAM_EXTERN && (*param).paramtype == UNKNOWNOID as Oid {
        /*
         * Input is a Param of previously undetermined type, and we want to
         * update our knowledge of the Param's type.
         */
        let parstate: *mut VarParamState = (*pstate).p_ref_hook_state as *mut VarParamState;
        let paramTypes: *mut Oid = *(*parstate).paramTypes;
        let paramno: c_int = (*param).paramid;

        if paramno <= 0 /* shouldn't happen, but... */
            || paramno > *(*parstate).numParams
        {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_PARAMETER),
                errmsg!("there is no parameter $%d", paramno),
                parser_errposition(pstate, (*param).location)
            );
        }

        if *paramTypes.offset((paramno - 1) as isize) == UNKNOWNOID as Oid {
            /* We've successfully resolved the type */
            *paramTypes.offset((paramno - 1) as isize) = targetTypeId;
        } else if *paramTypes.offset((paramno - 1) as isize) == targetTypeId {
            /* We previously resolved the type, and it matches */
        } else {
            /* Oops */
            ereport!(
                ERROR,
                errcode(ERRCODE_AMBIGUOUS_PARAMETER),
                errmsg!("inconsistent types deduced for parameter $%d", paramno),
                errdetail!(
                    "%s versus %s",
                    format_type_be(*paramTypes.offset((paramno - 1) as isize)),
                    format_type_be(targetTypeId)
                ),
                parser_errposition(pstate, (*param).location)
            );
        }

        (*param).paramtype = targetTypeId;

        /*
         * Note: it is tempting here to set the Param's paramtypmod to
         * targetTypeMod, but that is probably unwise because we have no
         * infrastructure that enforces that the value delivered for a Param
         * will match any particular typmod.  Leaving it -1 ensures that a
         * run-time length check/coercion will occur if needed.
         */
        (*param).paramtypmod = -1;

        /*
         * This module always sets a Param's collation to be the default for
         * its datatype.  If that's not what you want, you should be using the
         * more general parser substitution hooks.
         */
        (*param).paramcollid = get_typcollation((*param).paramtype);

        /* Use the leftmost of the param's and coercion's locations */
        if location >= 0 && ((*param).location < 0 || location < (*param).location) {
            (*param).location = location;
        }

        return param as *mut Node;
    }

    /* Else signal to proceed with normal coercion */
    null_mut()
}

/*
 * Check for consistent assignment of variable parameters after completion
 * of parsing with parse_variable_parameters.
 *
 * Note: this code intentionally does not check that all parameter positions
 * were used, nor that all got non-UNKNOWN types assigned.  Caller of parser
 * should enforce that if it's important.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn check_variable_parameters(pstate: *mut ParseState, query: *mut Query) {
    let parstate: *mut VarParamState = (*pstate).p_ref_hook_state as *mut VarParamState;

    /* If numParams is zero then no Params were generated, so no work */
    if *(*parstate).numParams > 0 {
        let _ = query_tree_walker(query, check_parameter_resolution_walker, pstate, 0);
    }
}

/*
 * Traverse a fully-analyzed tree to verify that parameter symbols
 * match their types.  We need this because some Params might still
 * be UNKNOWN, if there wasn't anything to force their coercion,
 * and yet other instances seen later might have gotten coerced.
 */
/* extern "C": the tree walkers call it through a function pointer */
unsafe extern "C" fn check_parameter_resolution_walker(
    node: *mut Node,
    pstate: *mut ParseState,
) -> bool {
    pg_func!(check_parameter_resolution_walker);
    if node.is_null() {
        return false;
    }
    if IsA(node, T_Param) {
        let param: *mut Param = node as *mut Param;

        if (*param).paramkind == PARAM_EXTERN {
            let parstate: *mut VarParamState = (*pstate).p_ref_hook_state as *mut VarParamState;
            let paramno: c_int = (*param).paramid;

            if paramno <= 0 /* shouldn't happen, but... */
                || paramno > *(*parstate).numParams
            {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_UNDEFINED_PARAMETER),
                    errmsg!("there is no parameter $%d", paramno),
                    parser_errposition(pstate, (*param).location)
                );
            }

            if (*param).paramtype != *(*(*parstate).paramTypes).offset((paramno - 1) as isize) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_AMBIGUOUS_PARAMETER),
                    errmsg!("could not determine data type of parameter $%d", paramno),
                    parser_errposition(pstate, (*param).location)
                );
            }
        }
        return false;
    }
    if IsA(node, T_Query) {
        /* Recurse into RTE subquery or not-yet-planned sublink subquery */
        return query_tree_walker(
            node as *mut Query,
            check_parameter_resolution_walker,
            pstate,
            0,
        );
    }
    expression_tree_walker(node, check_parameter_resolution_walker, pstate)
}

/*
 * Check to see if a fully-parsed query tree contains any PARAM_EXTERN Params.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn query_contains_extern_params(query: *mut Query) -> bool {
    query_tree_walker(
        query,
        query_contains_extern_params_walker,
        null_mut::<c_void>(),
        0,
    )
}

/* extern "C": the tree walkers call it through a function pointer */
unsafe extern "C" fn query_contains_extern_params_walker(
    node: *mut Node,
    context: *mut c_void,
) -> bool {
    if node.is_null() {
        return false;
    }
    if IsA(node, T_Param) {
        let param: *mut Param = node as *mut Param;

        if (*param).paramkind == PARAM_EXTERN {
            return true;
        }
        return false;
    }
    if IsA(node, T_Query) {
        /* Recurse into RTE subquery or not-yet-planned sublink subquery */
        return query_tree_walker(
            node as *mut Query,
            query_contains_extern_params_walker,
            context,
            0,
        );
    }
    expression_tree_walker(node, query_contains_extern_params_walker, context)
}
