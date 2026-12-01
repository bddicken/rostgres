/*-------------------------------------------------------------------------
 *
 * like_support.rs
 *	  Planner support functions for LIKE, regex, and related operators.
 *
 * These routines handle special optimization of operators that can be
 * used with index scans even though they are not known to the executor's
 * indexscan machinery.  The key idea is that these operators allow us
 * to derive approximate indexscan qual clauses, such that any tuples
 * that pass the operator clause itself must also satisfy the simpler
 * indexscan condition(s).  Then we can use the indexscan machinery
 * to avoid scanning as much of the table as we'd otherwise have to,
 * while applying the original operator as a qpqual condition to ensure
 * we deliver only the tuples we want.  (In essence, we're using a regular
 * index as if it were a lossy index.)
 *
 * An example of what we're doing is
 *			textfield LIKE 'abc%def'
 * from which we can generate the indexscanable conditions
 *			textfield >= 'abc' AND textfield < 'abd'
 * which allow efficient scanning of an index on textfield.
 * (In reality, character set and collation issues make the transformation
 * from LIKE to indexscan limits rather harder than one might think ...
 * but that's the basic idea.)
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/utils/adt/like_support.rs
 *
 * Ported from like_support.c.
 *
 * Port notes.
 *
 * The C's forward declarations of the static functions have no counterpart.
 * The two enums local to the file are unsigned int types with constants, as
 * the C compiler lays them out, so that pattern_fixed_prefix() keeps its
 * default case.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uchar, c_uint};
use core::mem::{MaybeUninit, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{memcpy, pow, strlen};
use pg_sys::*;

pg_check_decl!(textlike_support(_));
pg_check_decl!(texticlike_support(_));
pg_check_decl!(textregexeq_support(_));
pg_check_decl!(texticregexeq_support(_));
pg_check_decl!(text_starts_with_support(_));
pg_check_decl!(regexeqsel(_));
pg_check_decl!(icregexeqsel(_));
pg_check_decl!(likesel(_));
pg_check_decl!(prefixsel(_));
pg_check_decl!(iclikesel(_));
pg_check_decl!(regexnesel(_));
pg_check_decl!(icregexnesel(_));
pg_check_decl!(nlikesel(_));
pg_check_decl!(icnlikesel(_));
pg_check_decl!(regexeqjoinsel(_));
pg_check_decl!(icregexeqjoinsel(_));
pg_check_decl!(likejoinsel(_));
pg_check_decl!(prefixjoinsel(_));
pg_check_decl!(iclikejoinsel(_));
pg_check_decl!(regexnejoinsel(_));
pg_check_decl!(icregexnejoinsel(_));
pg_check_decl!(nlikejoinsel(_));
pg_check_decl!(icnlikejoinsel(_));

type Pattern_Type = c_uint;
const Pattern_Type_Like: Pattern_Type = 0;
const Pattern_Type_Like_IC: Pattern_Type = 1;
const Pattern_Type_Regex: Pattern_Type = 2;
const Pattern_Type_Regex_IC: Pattern_Type = 3;
const Pattern_Type_Prefix: Pattern_Type = 4;

type Pattern_Prefix_Status = c_uint;
const Pattern_Prefix_None: Pattern_Prefix_Status = 0;
const Pattern_Prefix_Partial: Pattern_Prefix_Status = 1;
const Pattern_Prefix_Exact: Pattern_Prefix_Status = 2;

/* non-collatable comparisons, eg for bytea, are always deterministic */
/// ```c
/// #define NONDETERMINISTIC(coll) \
///     (OidIsValid(coll) && !get_collation_isdeterministic(coll))
/// ```
#[allow(non_snake_case)]
unsafe fn NONDETERMINISTIC(coll: Oid) -> bool {
    OidIsValid(coll) && !get_collation_isdeterministic(coll)
}

/*
 * Planner support functions for LIKE, regex, and related operators
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn textlike_support(fcinfo: FunctionCallInfo) -> Datum {
    let rawreq: *mut Node = PG_GETARG_POINTER(fcinfo, 0) as *mut Node;

    PointerGetDatum(like_regex_support(rawreq, Pattern_Type_Like))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn texticlike_support(fcinfo: FunctionCallInfo) -> Datum {
    let rawreq: *mut Node = PG_GETARG_POINTER(fcinfo, 0) as *mut Node;

    PointerGetDatum(like_regex_support(rawreq, Pattern_Type_Like_IC))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn textregexeq_support(fcinfo: FunctionCallInfo) -> Datum {
    let rawreq: *mut Node = PG_GETARG_POINTER(fcinfo, 0) as *mut Node;

    PointerGetDatum(like_regex_support(rawreq, Pattern_Type_Regex))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn texticregexeq_support(fcinfo: FunctionCallInfo) -> Datum {
    let rawreq: *mut Node = PG_GETARG_POINTER(fcinfo, 0) as *mut Node;

    PointerGetDatum(like_regex_support(rawreq, Pattern_Type_Regex_IC))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn text_starts_with_support(fcinfo: FunctionCallInfo) -> Datum {
    let rawreq: *mut Node = PG_GETARG_POINTER(fcinfo, 0) as *mut Node;

    PointerGetDatum(like_regex_support(rawreq, Pattern_Type_Prefix))
}

/* Common code for the above */
unsafe fn like_regex_support(rawreq: *mut Node, ptype: Pattern_Type) -> *mut Node {
    let mut ret: *mut Node = null_mut();

    if IsA(rawreq, T_SupportRequestSelectivity) {
        /*
         * Make a selectivity estimate for a function call, just as we'd do if
         * the call was via the corresponding operator.
         */
        let req: *mut SupportRequestSelectivity = rawreq as *mut SupportRequestSelectivity;
        let s1: Selectivity;

        if (*req).is_join {
            /*
             * For the moment we just punt.  If patternjoinsel is ever
             * improved to do better, this should be made to call it.
             */
            s1 = DEFAULT_MATCH_SEL;
        } else {
            /* Share code with operator restriction selectivity functions */
            s1 = patternsel_common(
                (*req).root,
                InvalidOid,
                (*req).funcid,
                (*req).args,
                (*req).varRelid,
                (*req).inputcollid,
                ptype,
                false,
            );
        }
        (*req).selectivity = s1;
        ret = req as *mut Node;
    } else if IsA(rawreq, T_SupportRequestIndexCondition) {
        /* Try to convert operator/function call to index conditions */
        let req: *mut SupportRequestIndexCondition = rawreq as *mut SupportRequestIndexCondition;

        /*
         * Currently we have no "reverse" match operators with the pattern on
         * the left, so we only need consider cases with the indexkey on the
         * left.
         */
        if (*req).indexarg != 0 {
            return null_mut();
        }

        if is_opclause((*req).node) {
            let clause: *mut OpExpr = (*req).node as *mut OpExpr;

            Assert!(list_length((*clause).args) == 2);
            ret = match_pattern_prefix(
                *linitial((*clause).args) as *mut Node,
                *lsecond((*clause).args) as *mut Node,
                ptype,
                (*clause).inputcollid,
                (*req).opfamily,
                (*req).indexcollation,
            ) as *mut Node;
        } else if is_funcclause((*req).node) {
            /* be paranoid */
            let clause: *mut FuncExpr = (*req).node as *mut FuncExpr;

            Assert!(list_length((*clause).args) == 2);
            ret = match_pattern_prefix(
                *linitial((*clause).args) as *mut Node,
                *lsecond((*clause).args) as *mut Node,
                ptype,
                (*clause).inputcollid,
                (*req).opfamily,
                (*req).indexcollation,
            ) as *mut Node;
        }
    }

    ret
}

/*
 * match_pattern_prefix
 *	  Try to generate an indexqual for a LIKE or regex operator.
 */
unsafe fn match_pattern_prefix(
    leftop: *mut Node,
    rightop: *mut Node,
    ptype: Pattern_Type,
    expr_coll: Oid,
    opfamily: Oid,
    indexcollation: Oid,
) -> *mut List {
    let mut result: *mut List;
    let patt: *mut Const;
    /* set by pattern_fixed_prefix */
    let mut prefix: *mut Const = null_mut();
    let pstatus: Pattern_Prefix_Status;
    let ldatatype: Oid;
    let rdatatype: Oid;
    let eqopr: Oid;
    let ltopr: Oid;
    let geopr: Oid;
    let mut preopr: Oid = InvalidOid;
    let collation_aware: bool;
    let mut expr: *mut Expr;
    /* filled in by fmgr_info */
    let mut ltproc = MaybeUninit::<FmgrInfo>::uninit();
    let greaterstr: *mut Const;

    /*
     * Can't do anything with a non-constant or NULL pattern argument.
     *
     * Note that since we restrict ourselves to cases with a hard constant on
     * the RHS, it's a-fortiori a pseudoconstant, and we don't need to worry
     * about verifying that.
     */
    if !IsA(rightop, T_Const) || (*(rightop as *mut Const)).constisnull {
        return NIL;
    }
    patt = rightop as *mut Const;

    /*
     * Try to extract a fixed prefix from the pattern.
     */
    pstatus = pattern_fixed_prefix(patt, ptype, expr_coll, &raw mut prefix, null_mut());

    /* fail if no fixed prefix */
    if pstatus == Pattern_Prefix_None {
        return NIL;
    }

    /*
     * Identify the operators we want to use, based on the type of the
     * left-hand argument.  Usually these are just the type's regular
     * comparison operators, but if we are considering one of the semi-legacy
     * "pattern" opclasses, use the "pattern" operators instead.  Those are
     * not collation-sensitive but always use C collation, as we want.  The
     * selected operators also determine the needed type of the prefix
     * constant.
     */
    ldatatype = exprType(leftop);
    /* switch (ldatatype): each case label is an int constant converted to Oid */
    match ldatatype {
        t if t == TEXTOID as Oid => {
            if opfamily == TEXT_PATTERN_BTREE_FAM_OID as Oid {
                eqopr = TextEqualOperator as Oid;
                ltopr = TextPatternLessOperator as Oid;
                geopr = TextPatternGreaterEqualOperator as Oid;
                collation_aware = false;
            } else if opfamily == TEXT_SPGIST_FAM_OID as Oid {
                eqopr = TextEqualOperator as Oid;
                ltopr = TextPatternLessOperator as Oid;
                geopr = TextPatternGreaterEqualOperator as Oid;
                /* This opfamily has direct support for prefixing */
                preopr = TextPrefixOperator as Oid;
                collation_aware = false;
            } else {
                eqopr = TextEqualOperator as Oid;
                ltopr = TextLessOperator as Oid;
                geopr = TextGreaterEqualOperator as Oid;
                collation_aware = true;
            }
            rdatatype = TEXTOID as Oid;
        }
        t if t == NAMEOID as Oid => {
            /*
             * Note that here, we need the RHS type to be text, so that the
             * comparison value isn't improperly truncated to NAMEDATALEN.
             */
            eqopr = NameEqualTextOperator as Oid;
            ltopr = NameLessTextOperator as Oid;
            geopr = NameGreaterEqualTextOperator as Oid;
            collation_aware = true;
            rdatatype = TEXTOID as Oid;
        }
        t if t == BPCHAROID as Oid => {
            if opfamily == BPCHAR_PATTERN_BTREE_FAM_OID as Oid {
                eqopr = BpcharEqualOperator as Oid;
                ltopr = BpcharPatternLessOperator as Oid;
                geopr = BpcharPatternGreaterEqualOperator as Oid;
                collation_aware = false;
            } else {
                eqopr = BpcharEqualOperator as Oid;
                ltopr = BpcharLessOperator as Oid;
                geopr = BpcharGreaterEqualOperator as Oid;
                collation_aware = true;
            }
            rdatatype = BPCHAROID as Oid;
        }
        t if t == BYTEAOID as Oid => {
            eqopr = ByteaEqualOperator as Oid;
            ltopr = ByteaLessOperator as Oid;
            geopr = ByteaGreaterEqualOperator as Oid;
            collation_aware = false;
            rdatatype = BYTEAOID as Oid;
        }
        _ => {
            /* Can't get here unless we're attached to the wrong operator */
            return NIL;
        }
    }

    /*
     * If necessary, coerce the prefix constant to the right type.  The given
     * prefix constant is either text or bytea type, therefore the only case
     * where we need to do anything is when converting text to bpchar.  Those
     * two types are binary-compatible, so relabeling the Const node is
     * sufficient.
     */
    if (*prefix).consttype != rdatatype {
        Assert!((*prefix).consttype == TEXTOID as Oid && rdatatype == BPCHAROID as Oid);
        (*prefix).consttype = rdatatype;
    }

    /*
     * If we found an exact-match pattern, generate an "=" indexqual.
     *
     * Here and below, check to see whether the desired operator is actually
     * supported by the index opclass, and fail quietly if not.  This allows
     * us to not be concerned with specific opclasses (except for the legacy
     * "pattern" cases); any index that correctly implements the operators
     * will work.
     *
     * This case will work for LIKE/regex expressions with nondeterministic
     * collation, so long as the index's collation is the same.  If the
     * expression's collation is deterministic, we can even use an index whose
     * collation differs from the expression's.  All deterministic collations
     * agree on equality (it's bitwise), while we assume that an index with
     * nondeterministic collation will return a superset of the bitwise-equal
     * entries.  Since the "=" indexqual is marked as lossy by default, we'll
     * apply the LIKE/regex operator as a recheck, and that will filter out
     * any non-matching entries.
     */
    if pstatus == Pattern_Prefix_Exact {
        if !op_in_opfamily(eqopr, opfamily) {
            return NIL;
        }
        if indexcollation != expr_coll && NONDETERMINISTIC(expr_coll) {
            return NIL;
        }
        expr = make_opclause(
            eqopr,
            BOOLOID as Oid,
            false,
            leftop as *mut Expr,
            prefix as *mut Expr,
            InvalidOid,
            indexcollation,
        );
        result = list_make1(expr);
        return result;
    }

    /*
     * Anything other than Pattern_Prefix_Exact is not supported if the
     * expression collation is nondeterministic.  The optimized equality or
     * prefix tests use bytewise comparisons, which is not consistent with
     * nondeterministic collations.
     */
    if NONDETERMINISTIC(expr_coll) {
        return NIL;
    }

    /*
     * Otherwise, we have a nonempty required prefix of the values.  Some
     * opclasses support prefix checks directly, otherwise we'll try to
     * generate a range constraint.
     */
    if OidIsValid(preopr) && op_in_opfamily(preopr, opfamily) {
        expr = make_opclause(
            preopr,
            BOOLOID as Oid,
            false,
            leftop as *mut Expr,
            prefix as *mut Expr,
            InvalidOid,
            indexcollation,
        );
        result = list_make1(expr);
        return result;
    }

    /*
     * Since we need a range constraint, it's only going to work reliably if
     * the index is collation-insensitive or has "C" collation.  Note that
     * here we are looking at the index's collation, not the expression's
     * collation -- this test is *not* dependent on the LIKE/regex operator's
     * collation.
     */
    if collation_aware && !(*pg_newlocale_from_collation(indexcollation)).collate_is_c {
        return NIL;
    }

    /*
     * We can always say "x >= prefix".
     */
    if !op_in_opfamily(geopr, opfamily) {
        return NIL;
    }
    expr = make_opclause(
        geopr,
        BOOLOID as Oid,
        false,
        leftop as *mut Expr,
        prefix as *mut Expr,
        InvalidOid,
        indexcollation,
    );
    result = list_make1(expr);

    /*-------
     * If we can create a string larger than the prefix, we can say
     * "x < greaterstr".  NB: we rely on make_greater_string() to generate
     * a guaranteed-greater string, not just a probably-greater string.
     * In general this is only guaranteed in C locale, so we'd better be
     * using a C-locale index collation.
     *-------
     */
    if !op_in_opfamily(ltopr, opfamily) {
        return result;
    }
    fmgr_info(get_opcode(ltopr), ltproc.as_mut_ptr());
    greaterstr = make_greater_string(prefix, ltproc.as_mut_ptr(), indexcollation);
    if !greaterstr.is_null() {
        expr = make_opclause(
            ltopr,
            BOOLOID as Oid,
            false,
            leftop as *mut Expr,
            greaterstr as *mut Expr,
            InvalidOid,
            indexcollation,
        );
        result = lappend(result, expr as *mut _);
    }

    result
}

/*
 * patternsel_common - generic code for pattern-match restriction selectivity.
 *
 * To support using this from either the operator or function paths, caller
 * may pass either operator OID or underlying function OID; we look up the
 * latter from the former if needed.  (We could just have patternsel() call
 * get_opcode(), but the work would be wasted if we don't have a need to
 * compare a fixed prefix to the pg_statistic data.)
 *
 * Note that oprid and/or opfuncid should be for the positive-match operator
 * even when negate is true.
 */
#[allow(clippy::too_many_arguments)]
unsafe fn patternsel_common(
    root: *mut PlannerInfo,
    oprid: Oid,
    mut opfuncid: Oid,
    args: *mut List,
    varRelid: c_int,
    collation: Oid,
    ptype: Pattern_Type,
    negate: bool,
) -> f64 {
    /* filled in by get_restriction_variable */
    let mut vardata = MaybeUninit::<VariableStatData>::uninit();
    let mut other: *mut Node = null_mut();
    let mut varonleft: bool = false;
    let constval: Datum;
    let consttype: Oid;
    let vartype: Oid;
    let rdatatype: Oid;
    let eqopr: Oid;
    let ltopr: Oid;
    let geopr: Oid;
    let pstatus: Pattern_Prefix_Status;
    let patt: *mut Const;
    let mut prefix: *mut Const = null_mut();
    let mut rest_selec: Selectivity = 0 as Selectivity;
    let mut nullfrac: f64 = 0.0;
    let mut result: f64;

    /*
     * Initialize result to the appropriate default estimate depending on
     * whether it's a match or not-match operator.
     */
    if negate {
        result = 1.0 - DEFAULT_MATCH_SEL;
    } else {
        result = DEFAULT_MATCH_SEL;
    }

    /*
     * If expression is not variable op constant, then punt and return the
     * default estimate.
     */
    if !get_restriction_variable(
        root,
        args,
        varRelid,
        vardata.as_mut_ptr(),
        &raw mut other,
        &raw mut varonleft,
    ) {
        return result;
    }
    if !varonleft || !IsA(other, T_Const) {
        ReleaseVariableStats(vardata.as_mut_ptr());
        return result;
    }

    /*
     * If the constant is NULL, assume operator is strict and return zero, ie,
     * operator will never return TRUE.  (It's zero even for a negator op.)
     */
    if (*(other as *mut Const)).constisnull {
        ReleaseVariableStats(vardata.as_mut_ptr());
        return 0.0;
    }
    constval = (*(other as *mut Const)).constvalue;
    consttype = (*(other as *mut Const)).consttype;

    /*
     * The right-hand const is type text or bytea for all supported operators.
     * We do not expect to see binary-compatible types here, since
     * const-folding should have relabeled the const to exactly match the
     * operator's declared type.
     */
    if consttype != TEXTOID as Oid && consttype != BYTEAOID as Oid {
        ReleaseVariableStats(vardata.as_mut_ptr());
        return result;
    }

    /*
     * Similarly, the exposed type of the left-hand side should be one of
     * those we know.  (Do not look at vardata.atttype, which might be
     * something binary-compatible but different.)	We can use it to identify
     * the comparison operators and the required type of the comparison
     * constant, much as in match_pattern_prefix().
     */
    vartype = (*vardata.as_ptr()).vartype;

    /* switch (vartype): each case label is an int constant converted to Oid */
    match vartype {
        t if t == TEXTOID as Oid => {
            eqopr = TextEqualOperator as Oid;
            ltopr = TextLessOperator as Oid;
            geopr = TextGreaterEqualOperator as Oid;
            rdatatype = TEXTOID as Oid;
        }
        t if t == NAMEOID as Oid => {
            /*
             * Note that here, we need the RHS type to be text, so that the
             * comparison value isn't improperly truncated to NAMEDATALEN.
             */
            eqopr = NameEqualTextOperator as Oid;
            ltopr = NameLessTextOperator as Oid;
            geopr = NameGreaterEqualTextOperator as Oid;
            rdatatype = TEXTOID as Oid;
        }
        t if t == BPCHAROID as Oid => {
            eqopr = BpcharEqualOperator as Oid;
            ltopr = BpcharLessOperator as Oid;
            geopr = BpcharGreaterEqualOperator as Oid;
            rdatatype = BPCHAROID as Oid;
        }
        t if t == BYTEAOID as Oid => {
            eqopr = ByteaEqualOperator as Oid;
            ltopr = ByteaLessOperator as Oid;
            geopr = ByteaGreaterEqualOperator as Oid;
            rdatatype = BYTEAOID as Oid;
        }
        _ => {
            /* Can't get here unless we're attached to the wrong operator */
            ReleaseVariableStats(vardata.as_mut_ptr());
            return result;
        }
    }

    /*
     * Grab the nullfrac for use below.
     */
    if HeapTupleIsValid((*vardata.as_ptr()).statsTuple) {
        let stats: Form_pg_statistic;

        stats = GETSTRUCT((*vardata.as_ptr()).statsTuple) as Form_pg_statistic;
        /* the float4 is converted to double by the assignment */
        nullfrac = (*stats).stanullfrac as f64;
    }

    /*
     * Pull out any fixed prefix implied by the pattern, and estimate the
     * fractional selectivity of the remainder of the pattern.  Unlike many
     * other selectivity estimators, we use the pattern operator's actual
     * collation for this step.  This is not because we expect the collation
     * to make a big difference in the selectivity estimate (it seldom would),
     * but because we want to be sure we cache compiled regexps under the
     * right cache key, so that they can be re-used at runtime.
     */
    patt = other as *mut Const;
    pstatus = pattern_fixed_prefix(patt, ptype, collation, &raw mut prefix, &raw mut rest_selec);

    /*
     * If necessary, coerce the prefix constant to the right type.  The only
     * case where we need to do anything is when converting text to bpchar.
     * Those two types are binary-compatible, so relabeling the Const node is
     * sufficient.
     */
    if !prefix.is_null() && (*prefix).consttype != rdatatype {
        Assert!((*prefix).consttype == TEXTOID as Oid && rdatatype == BPCHAROID as Oid);
        (*prefix).consttype = rdatatype;
    }

    if pstatus == Pattern_Prefix_Exact {
        /*
         * Pattern specifies an exact match, so estimate as for '='
         */
        result = var_eq_const(
            vardata.as_mut_ptr(),
            eqopr,
            collation,
            (*prefix).constvalue,
            false,
            true,
            false,
        );
    } else {
        /*
         * Not exact-match pattern.  If we have a sufficiently large
         * histogram, estimate selectivity for the histogram part of the
         * population by counting matches in the histogram.  If not, estimate
         * selectivity of the fixed prefix and remainder of pattern
         * separately, then combine the two to get an estimate of the
         * selectivity for the part of the column population represented by
         * the histogram.  (For small histograms, we combine these
         * approaches.)
         *
         * We then add up data for any most-common-values values; these are
         * not in the histogram population, and we can get exact answers for
         * them by applying the pattern operator, so there's no reason to
         * approximate.  (If the MCVs cover a significant part of the total
         * population, this gives us a big leg up in accuracy.)
         */
        let mut selec: Selectivity;
        /* set by histogram_selectivity */
        let mut hist_size: c_int = 0;
        /* filled in by fmgr_info */
        let mut opproc = MaybeUninit::<FmgrInfo>::uninit();
        let mcv_selec: f64;
        /* set by mcv_selectivity */
        let mut sumcommon: f64 = 0.0;

        /* Try to use the histogram entries to get selectivity */
        if !OidIsValid(opfuncid) {
            opfuncid = get_opcode(oprid);
        }
        fmgr_info(opfuncid, opproc.as_mut_ptr());

        selec = histogram_selectivity(
            vardata.as_mut_ptr(),
            opproc.as_mut_ptr(),
            collation,
            constval,
            true,
            10,
            1,
            &raw mut hist_size,
        );

        /* If not at least 100 entries, use the heuristic method */
        if hist_size < 100 {
            let heursel: Selectivity;
            let prefixsel: Selectivity;

            if pstatus == Pattern_Prefix_Partial {
                prefixsel = prefix_selectivity(
                    root,
                    vardata.as_mut_ptr(),
                    eqopr,
                    ltopr,
                    geopr,
                    collation,
                    prefix,
                );
            } else {
                prefixsel = 1.0;
            }
            heursel = prefixsel * rest_selec;

            if selec < 0 as f64 {
                /* fewer than 10 histogram entries? */
                selec = heursel;
            } else {
                /*
                 * For histogram sizes from 10 to 100, we combine the
                 * histogram and heuristic selectivities, putting increasingly
                 * more trust in the histogram for larger sizes.
                 */
                let hist_weight: f64 = hist_size as f64 / 100.0;

                selec = selec * hist_weight + heursel * (1.0 - hist_weight);
            }
        }

        /* In any case, don't believe extremely small or large estimates. */
        #[allow(clippy::manual_clamp)]
        if selec < 0.0001 {
            selec = 0.0001;
        } else if selec > 0.9999 {
            selec = 0.9999;
        }

        /*
         * If we have most-common-values info, add up the fractions of the MCV
         * entries that satisfy MCV OP PATTERN.  These fractions contribute
         * directly to the result selectivity.  Also add up the total fraction
         * represented by MCV entries.
         */
        mcv_selec = mcv_selectivity(
            vardata.as_mut_ptr(),
            opproc.as_mut_ptr(),
            collation,
            constval,
            true,
            &raw mut sumcommon,
        );

        /*
         * Now merge the results from the MCV and histogram calculations,
         * realizing that the histogram covers only the non-null values that
         * are not listed in MCV.
         */
        selec *= 1.0 - nullfrac - sumcommon;
        selec += mcv_selec;
        result = selec;
    }

    /* now adjust if we wanted not-match rather than match */
    if negate {
        result = 1.0 - result - nullfrac;
    }

    /* result should be in range, but make sure... */
    CLAMP_PROBABILITY(&raw mut result);

    if !prefix.is_null() {
        pfree(DatumGetPointer((*prefix).constvalue) as *mut _);
        pfree(prefix as *mut _);
    }

    ReleaseVariableStats(vardata.as_mut_ptr());

    result
}

/*
 * Fix impedance mismatch between SQL-callable functions and patternsel_common
 */
unsafe fn patternsel(fcinfo: FunctionCallInfo, ptype: Pattern_Type, negate: bool) -> f64 {
    pg_func!(patternsel);
    let root: *mut PlannerInfo = PG_GETARG_POINTER(fcinfo, 0) as *mut PlannerInfo;
    let mut operator: Oid = PG_GETARG_OID(fcinfo, 1);
    let args: *mut List = PG_GETARG_POINTER(fcinfo, 2) as *mut List;
    let varRelid: c_int = PG_GETARG_INT32(fcinfo, 3);
    let collation: Oid = PG_GET_COLLATION(fcinfo);

    /*
     * If this is for a NOT LIKE or similar operator, get the corresponding
     * positive-match operator and work with that.
     */
    if negate {
        operator = get_negator(operator);
        if !OidIsValid(operator) {
            elog!(ERROR, "patternsel called for operator without a negator");
        }
    }

    patternsel_common(
        root, operator, InvalidOid, args, varRelid, collation, ptype, negate,
    )
}

/*
 *		regexeqsel		- Selectivity of regular-expression pattern match.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn regexeqsel(fcinfo: FunctionCallInfo) -> Datum {
    Float8GetDatum(patternsel(fcinfo, Pattern_Type_Regex, false))
}

/*
 *		icregexeqsel	- Selectivity of case-insensitive regex match.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn icregexeqsel(fcinfo: FunctionCallInfo) -> Datum {
    Float8GetDatum(patternsel(fcinfo, Pattern_Type_Regex_IC, false))
}

/*
 *		likesel			- Selectivity of LIKE pattern match.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn likesel(fcinfo: FunctionCallInfo) -> Datum {
    Float8GetDatum(patternsel(fcinfo, Pattern_Type_Like, false))
}

/*
 *		prefixsel			- selectivity of prefix operator
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn prefixsel(fcinfo: FunctionCallInfo) -> Datum {
    Float8GetDatum(patternsel(fcinfo, Pattern_Type_Prefix, false))
}

/*
 *
 *		iclikesel			- Selectivity of ILIKE pattern match.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn iclikesel(fcinfo: FunctionCallInfo) -> Datum {
    Float8GetDatum(patternsel(fcinfo, Pattern_Type_Like_IC, false))
}

/*
 *		regexnesel		- Selectivity of regular-expression pattern non-match.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn regexnesel(fcinfo: FunctionCallInfo) -> Datum {
    Float8GetDatum(patternsel(fcinfo, Pattern_Type_Regex, true))
}

/*
 *		icregexnesel	- Selectivity of case-insensitive regex non-match.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn icregexnesel(fcinfo: FunctionCallInfo) -> Datum {
    Float8GetDatum(patternsel(fcinfo, Pattern_Type_Regex_IC, true))
}

/*
 *		nlikesel		- Selectivity of LIKE pattern non-match.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nlikesel(fcinfo: FunctionCallInfo) -> Datum {
    Float8GetDatum(patternsel(fcinfo, Pattern_Type_Like, true))
}

/*
 *		icnlikesel		- Selectivity of ILIKE pattern non-match.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn icnlikesel(fcinfo: FunctionCallInfo) -> Datum {
    Float8GetDatum(patternsel(fcinfo, Pattern_Type_Like_IC, true))
}

/*
 * patternjoinsel		- Generic code for pattern-match join selectivity.
 */
#[allow(unused_variables)]
unsafe fn patternjoinsel(fcinfo: FunctionCallInfo, ptype: Pattern_Type, negate: bool) -> f64 {
    /* For the moment we just punt. */
    if negate {
        1.0 - DEFAULT_MATCH_SEL
    } else {
        DEFAULT_MATCH_SEL
    }
}

/*
 *		regexeqjoinsel	- Join selectivity of regular-expression pattern match.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn regexeqjoinsel(fcinfo: FunctionCallInfo) -> Datum {
    Float8GetDatum(patternjoinsel(fcinfo, Pattern_Type_Regex, false))
}

/*
 *		icregexeqjoinsel	- Join selectivity of case-insensitive regex match.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn icregexeqjoinsel(fcinfo: FunctionCallInfo) -> Datum {
    Float8GetDatum(patternjoinsel(fcinfo, Pattern_Type_Regex_IC, false))
}

/*
 *		likejoinsel			- Join selectivity of LIKE pattern match.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn likejoinsel(fcinfo: FunctionCallInfo) -> Datum {
    Float8GetDatum(patternjoinsel(fcinfo, Pattern_Type_Like, false))
}

/*
 *		prefixjoinsel			- Join selectivity of prefix operator
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn prefixjoinsel(fcinfo: FunctionCallInfo) -> Datum {
    Float8GetDatum(patternjoinsel(fcinfo, Pattern_Type_Prefix, false))
}

/*
 *		iclikejoinsel			- Join selectivity of ILIKE pattern match.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn iclikejoinsel(fcinfo: FunctionCallInfo) -> Datum {
    Float8GetDatum(patternjoinsel(fcinfo, Pattern_Type_Like_IC, false))
}

/*
 *		regexnejoinsel	- Join selectivity of regex non-match.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn regexnejoinsel(fcinfo: FunctionCallInfo) -> Datum {
    Float8GetDatum(patternjoinsel(fcinfo, Pattern_Type_Regex, true))
}

/*
 *		icregexnejoinsel	- Join selectivity of case-insensitive regex non-match.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn icregexnejoinsel(fcinfo: FunctionCallInfo) -> Datum {
    Float8GetDatum(patternjoinsel(fcinfo, Pattern_Type_Regex_IC, true))
}

/*
 *		nlikejoinsel		- Join selectivity of LIKE pattern non-match.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nlikejoinsel(fcinfo: FunctionCallInfo) -> Datum {
    Float8GetDatum(patternjoinsel(fcinfo, Pattern_Type_Like, true))
}

/*
 *		icnlikejoinsel		- Join selectivity of ILIKE pattern non-match.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn icnlikejoinsel(fcinfo: FunctionCallInfo) -> Datum {
    Float8GetDatum(patternjoinsel(fcinfo, Pattern_Type_Like_IC, true))
}

/*-------------------------------------------------------------------------
 *
 * Pattern analysis functions
 *
 * These routines support analysis of LIKE and regular-expression patterns
 * by the planner/optimizer.  It's important that they agree with the
 * regular-expression code in backend/regex/ and the LIKE code in
 * backend/utils/adt/like.c.  Also, the computation of the fixed prefix
 * must be conservative: if we report a string longer than the true fixed
 * prefix, the query may produce actually wrong answers, rather than just
 * getting a bad selectivity estimate!
 *
 *-------------------------------------------------------------------------
 */

/*
 * Extract the fixed prefix, if any, for a pattern.
 *
 * *prefix is set to a palloc'd prefix string (in the form of a Const node),
 *	or to NULL if no fixed prefix exists for the pattern.
 * If rest_selec is not NULL, *rest_selec is set to an estimate of the
 *	selectivity of the remainder of the pattern (without any fixed prefix).
 * The prefix Const has the same type (TEXT or BYTEA) as the input pattern.
 *
 * The return value distinguishes no fixed prefix, a partial prefix,
 * or an exact-match-only pattern.
 */

unsafe fn like_fixed_prefix(
    patt_const: *mut Const,
    prefix_const: *mut *mut Const,
    rest_selec: *mut Selectivity,
) -> Pattern_Prefix_Status {
    let match_: *mut c_char;
    let patt: *mut c_char;
    let pattlen: c_int;
    let typeid: Oid = (*patt_const).consttype;
    let mut pos: c_int;
    let mut match_pos: c_int;

    /* the right-hand const is type text or bytea */
    Assert!(typeid == BYTEAOID as Oid || typeid == TEXTOID as Oid);

    if typeid != BYTEAOID as Oid {
        patt = TextDatumGetCString((*patt_const).constvalue);
        pattlen = strlen(patt) as c_int;
    } else {
        let bstr: *mut bytea = DatumGetByteaPP((*patt_const).constvalue);

        pattlen = VARSIZE_ANY_EXHDR(bstr) as c_int;
        patt = palloc(pattlen as Size) as *mut c_char;
        memcpy(
            patt as *mut _,
            VARDATA_ANY(bstr) as *const _,
            pattlen as usize,
        );
        Assert!(bstr as Pointer == DatumGetPointer((*patt_const).constvalue));
    }

    match_ = palloc(pattlen.wrapping_add(1) as Size) as *mut c_char;
    match_pos = 0;
    pos = 0;
    while pos < pattlen {
        /* % and _ are wildcard characters in LIKE */
        if *patt.offset(pos as isize) == b'%' as c_char
            || *patt.offset(pos as isize) == b'_' as c_char
        {
            break;
        }

        /* Backslash escapes the next character */
        if *patt.offset(pos as isize) == b'\\' as c_char {
            pos += 1;
            if pos >= pattlen {
                break;
            }
        }

        *match_.offset(match_pos as isize) = *patt.offset(pos as isize);
        match_pos += 1;
        pos += 1;
    }

    *match_.offset(match_pos as isize) = b'\0' as c_char;

    if typeid != BYTEAOID as Oid {
        *prefix_const = string_to_const(match_, typeid);
    } else {
        *prefix_const = string_to_bytea_const(match_, match_pos as usize);
    }

    if !rest_selec.is_null() {
        *rest_selec = like_selectivity(patt.offset(pos as isize), pattlen - pos, false);
    }

    pfree(patt as *mut _);
    pfree(match_ as *mut _);

    /* in LIKE, an empty pattern is an exact match! */
    if pos == pattlen {
        return Pattern_Prefix_Exact; /* reached end of pattern, so exact */
    }

    if match_pos > 0 {
        return Pattern_Prefix_Partial;
    }

    Pattern_Prefix_None
}

/*
 * Case-insensitive variant of like_fixed_prefix().  Multibyte and
 * locale-aware for detecting cased characters.
 */
unsafe fn like_fixed_prefix_ci(
    patt_const: *mut Const,
    collation: Oid,
    prefix_const: *mut *mut Const,
    rest_selec: *mut Selectivity,
) -> Pattern_Prefix_Status {
    pg_func!(like_fixed_prefix_ci);
    let val: *mut text = DatumGetTextPP((*patt_const).constvalue);
    let typeid: Oid = (*patt_const).consttype;
    let nbytes: c_int = VARSIZE_ANY_EXHDR(val) as c_int;
    let mut wpos: c_int;
    let wpatt: *mut pg_wchar;
    let wpattlen: c_int;
    let wmatch: *mut pg_wchar;
    let mut wmatch_pos: c_int = 0;
    let match_: *mut c_char;
    let match_mblen: c_int;
    #[allow(unused_assignments)] /* the C's initializer of locale is never read */
    let mut locale: pg_locale_t = null_mut();

    /* the right-hand const is type text or bytea */
    Assert!(typeid == BYTEAOID as Oid || typeid == TEXTOID as Oid);

    if typeid == BYTEAOID as Oid {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("case insensitive matching not supported on type bytea")
        );
    }

    if !OidIsValid(collation) {
        /*
         * This typically means that the parser could not resolve a conflict
         * of implicit collations, so report it that way.
         */
        ereport!(
            ERROR,
            errcode(ERRCODE_INDETERMINATE_COLLATION),
            errmsg!("could not determine which collation to use for ILIKE"),
            errhint!("Use the COLLATE clause to set the collation explicitly.")
        );
    }

    locale = pg_newlocale_from_collation(collation);

    wpatt = palloc((nbytes.wrapping_add(1) as Size).wrapping_mul(size_of::<pg_wchar>()))
        as *mut pg_wchar;
    wpattlen = pg_mb2wchar_with_len(VARDATA_ANY(val), wpatt, nbytes);

    wmatch = palloc((nbytes.wrapping_add(1) as Size).wrapping_mul(size_of::<pg_wchar>()))
        as *mut pg_wchar;
    wpos = 0;
    while wpos < wpattlen {
        /* % and _ are wildcard characters in LIKE */
        if *wpatt.offset(wpos as isize) == b'%' as pg_wchar
            || *wpatt.offset(wpos as isize) == b'_' as pg_wchar
        {
            break;
        }

        /* Backslash escapes the next character */
        if *wpatt.offset(wpos as isize) == b'\\' as pg_wchar {
            wpos += 1;
            if wpos >= wpattlen {
                break;
            }
        }

        /*
         * For ILIKE, stop if it's a case-varying character (it's sort of a
         * wildcard).
         */
        if pg_iswcased(*wpatt.offset(wpos as isize), locale) {
            break;
        }

        *wmatch.offset(wmatch_pos as isize) = *wpatt.offset(wpos as isize);
        wmatch_pos += 1;
        wpos += 1;
    }

    *wmatch.offset(wmatch_pos as isize) = b'\0' as pg_wchar;

    match_ = palloc(
        pg_database_encoding_max_length()
            .wrapping_mul(wmatch_pos)
            .wrapping_add(1) as Size,
    ) as *mut c_char;
    match_mblen = pg_wchar2mb_with_len(wmatch, match_, wmatch_pos);
    *match_.offset(match_mblen as isize) = b'\0' as c_char;
    pfree(wmatch as *mut _);

    *prefix_const = string_to_const(match_, TEXTOID as Oid);
    pfree(match_ as *mut _);

    if !rest_selec.is_null() {
        let wrestlen: c_int = wpattlen - wpos;
        let rest: *mut c_char;
        let rest_mblen: c_int;

        rest = palloc(
            pg_database_encoding_max_length()
                .wrapping_mul(wrestlen)
                .wrapping_add(1) as Size,
        ) as *mut c_char;
        rest_mblen = pg_wchar2mb_with_len(wpatt.offset(wpos as isize), rest, wrestlen);

        *rest_selec = like_selectivity(rest, rest_mblen, true);
        pfree(rest as *mut _);
    }

    pfree(wpatt as *mut _);

    /* in LIKE, an empty pattern is an exact match! */
    if wpos == wpattlen {
        return Pattern_Prefix_Exact; /* reached end of pattern, so exact */
    }

    if wmatch_pos > 0 {
        return Pattern_Prefix_Partial;
    }

    Pattern_Prefix_None
}

unsafe fn regex_fixed_prefix(
    patt_const: *mut Const,
    case_insensitive: bool,
    collation: Oid,
    prefix_const: *mut *mut Const,
    rest_selec: *mut Selectivity,
) -> Pattern_Prefix_Status {
    pg_func!(regex_fixed_prefix);
    let typeid: Oid = (*patt_const).consttype;
    let prefix: *mut c_char;
    /* set by regexp_fixed_prefix */
    let mut exact: bool = false;

    /*
     * Should be unnecessary, there are no bytea regex operators defined. As
     * such, it should be noted that the rest of this function has *not* been
     * made safe for binary (possibly NULL containing) strings.
     */
    if typeid == BYTEAOID as Oid {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("regular-expression matching not supported on type bytea")
        );
    }

    /* Use the regexp machinery to extract the prefix, if any */
    prefix = regexp_fixed_prefix(
        DatumGetTextPP((*patt_const).constvalue),
        case_insensitive,
        collation,
        &raw mut exact,
    );

    if prefix.is_null() {
        *prefix_const = null_mut();

        if !rest_selec.is_null() {
            let patt: *mut c_char = TextDatumGetCString((*patt_const).constvalue);

            *rest_selec = regex_selectivity(patt, strlen(patt) as c_int, case_insensitive, 0);
            pfree(patt as *mut _);
        }

        return Pattern_Prefix_None;
    }

    *prefix_const = string_to_const(prefix, typeid);

    if !rest_selec.is_null() {
        if exact {
            /* Exact match, so there's no additional selectivity */
            *rest_selec = 1.0;
        } else {
            let patt: *mut c_char = TextDatumGetCString((*patt_const).constvalue);

            *rest_selec = regex_selectivity(
                patt,
                strlen(patt) as c_int,
                case_insensitive,
                strlen(prefix) as c_int,
            );
            pfree(patt as *mut _);
        }
    }

    pfree(prefix as *mut _);

    if exact {
        Pattern_Prefix_Exact /* pattern specifies exact match */
    } else {
        Pattern_Prefix_Partial
    }
}

unsafe fn pattern_fixed_prefix(
    patt: *mut Const,
    ptype: Pattern_Type,
    collation: Oid,
    prefix: *mut *mut Const,
    rest_selec: *mut Selectivity,
) -> Pattern_Prefix_Status {
    pg_func!(pattern_fixed_prefix);
    let result: Pattern_Prefix_Status;

    match ptype {
        Pattern_Type_Like => {
            result = like_fixed_prefix(patt, prefix, rest_selec);
        }
        Pattern_Type_Like_IC => {
            result = like_fixed_prefix_ci(patt, collation, prefix, rest_selec);
        }
        Pattern_Type_Regex => {
            result = regex_fixed_prefix(patt, false, collation, prefix, rest_selec);
        }
        Pattern_Type_Regex_IC => {
            result = regex_fixed_prefix(patt, true, collation, prefix, rest_selec);
        }
        Pattern_Type_Prefix => {
            /* Prefix type work is trivial.  */
            result = Pattern_Prefix_Partial;
            *prefix = makeConst(
                (*patt).consttype,
                (*patt).consttypmod,
                (*patt).constcollid,
                (*patt).constlen,
                datumCopy((*patt).constvalue, (*patt).constbyval, (*patt).constlen),
                (*patt).constisnull,
                (*patt).constbyval,
            );
            if !rest_selec.is_null() {
                *rest_selec = 1.0; /* all */
            }
        }
        _ => {
            elog!(ERROR, "unrecognized ptype: %d", ptype as c_int);
            /* result = Pattern_Prefix_None;	-- keep compiler quiet */
        }
    }
    result
}

/*
 * Estimate the selectivity of a fixed prefix for a pattern match.
 *
 * A fixed prefix "foo" is estimated as the selectivity of the expression
 * "variable >= 'foo' AND variable < 'fop'".
 *
 * The selectivity estimate is with respect to the portion of the column
 * population represented by the histogram --- the caller must fold this
 * together with info about MCVs and NULLs.
 *
 * We use the given comparison operators and collation to do the estimation.
 * The given variable and Const must be of the associated datatype(s).
 *
 * XXX Note: we make use of the upper bound to estimate operator selectivity
 * even if the locale is such that we cannot rely on the upper-bound string.
 * The selectivity only needs to be approximately right anyway, so it seems
 * more useful to use the upper-bound code than not.
 */
unsafe fn prefix_selectivity(
    root: *mut PlannerInfo,
    vardata: *mut VariableStatData,
    eqopr: Oid,
    ltopr: Oid,
    geopr: Oid,
    collation: Oid,
    prefixcon: *mut Const,
) -> Selectivity {
    let mut prefixsel: Selectivity;
    /* filled in by fmgr_info */
    let mut opproc = MaybeUninit::<FmgrInfo>::uninit();
    let greaterstrcon: *mut Const;
    let eq_sel: Selectivity;

    /* Estimate the selectivity of "x >= prefix" */
    fmgr_info(get_opcode(geopr), opproc.as_mut_ptr());

    prefixsel = ineq_histogram_selectivity(
        root,
        vardata,
        geopr,
        opproc.as_mut_ptr(),
        true,
        true,
        collation,
        (*prefixcon).constvalue,
        (*prefixcon).consttype,
    );

    if prefixsel < 0.0 {
        /* No histogram is present ... return a suitable default estimate */
        return DEFAULT_MATCH_SEL;
    }

    /*
     * If we can create a string larger than the prefix, say "x < greaterstr".
     */
    fmgr_info(get_opcode(ltopr), opproc.as_mut_ptr());
    greaterstrcon = make_greater_string(prefixcon, opproc.as_mut_ptr(), collation);
    if !greaterstrcon.is_null() {
        let topsel: Selectivity;

        topsel = ineq_histogram_selectivity(
            root,
            vardata,
            ltopr,
            opproc.as_mut_ptr(),
            false,
            false,
            collation,
            (*greaterstrcon).constvalue,
            (*greaterstrcon).consttype,
        );

        /* ineq_histogram_selectivity worked before, it shouldn't fail now */
        Assert!(topsel >= 0.0);

        /*
         * Merge the two selectivities in the same way as for a range query
         * (see clauselist_selectivity()).  Note that we don't need to worry
         * about double-exclusion of nulls, since ineq_histogram_selectivity
         * doesn't count those anyway.
         */
        prefixsel = topsel + prefixsel - 1.0;
    }

    /*
     * If the prefix is long then the two bounding values might be too close
     * together for the histogram to distinguish them usefully, resulting in a
     * zero estimate (plus or minus roundoff error). To avoid returning a
     * ridiculously small estimate, compute the estimated selectivity for
     * "variable = 'foo'", and clamp to that. (Obviously, the resultant
     * estimate should be at least that.)
     *
     * We apply this even if we couldn't make a greater string.  That case
     * suggests that the prefix is near the maximum possible, and thus
     * probably off the end of the histogram, and thus we probably got a very
     * small estimate from the >= condition; so we still need to clamp.
     */
    eq_sel = var_eq_const(
        vardata,
        eqopr,
        collation,
        (*prefixcon).constvalue,
        false,
        true,
        false,
    );

    prefixsel = Max(prefixsel, eq_sel);

    prefixsel
}

/*
 * Estimate the selectivity of a pattern of the specified type.
 * Note that any fixed prefix of the pattern will have been removed already,
 * so actually we may be looking at just a fragment of the pattern.
 *
 * For now, we use a very simplistic approach: fixed characters reduce the
 * selectivity a good deal, character ranges reduce it a little,
 * wildcards (such as % for LIKE or .* for regex) increase it.
 */

/// `#define FIXED_CHAR_SEL 0.20 /* about 1/5 */`
const FIXED_CHAR_SEL: f64 = 0.20; /* about 1/5 */
/// `#define CHAR_RANGE_SEL 0.25`
const CHAR_RANGE_SEL: f64 = 0.25;
/// `#define ANY_CHAR_SEL 0.9`
const ANY_CHAR_SEL: f64 = 0.9; /* not 1, since it won't match end-of-string */
/// `#define FULL_WILDCARD_SEL 5.0`
const FULL_WILDCARD_SEL: f64 = 5.0;
/// `#define PARTIAL_WILDCARD_SEL 2.0`
const PARTIAL_WILDCARD_SEL: f64 = 2.0;

#[allow(unused_variables)]
unsafe fn like_selectivity(
    patt: *const c_char,
    pattlen: c_int,
    case_insensitive: bool,
) -> Selectivity {
    let mut sel: Selectivity = 1.0;
    let mut pos: c_int;

    /* Skip any leading wildcard; it's already factored into initial sel */
    pos = 0;
    while pos < pattlen {
        if *patt.offset(pos as isize) != b'%' as c_char
            && *patt.offset(pos as isize) != b'_' as c_char
        {
            break;
        }
        pos += 1;
    }

    while pos < pattlen {
        /* % and _ are wildcard characters in LIKE */
        if *patt.offset(pos as isize) == b'%' as c_char {
            sel *= FULL_WILDCARD_SEL;
        } else if *patt.offset(pos as isize) == b'_' as c_char {
            sel *= ANY_CHAR_SEL;
        } else if *patt.offset(pos as isize) == b'\\' as c_char {
            /* Backslash quotes the next character */
            pos += 1;
            if pos >= pattlen {
                break;
            }
            sel *= FIXED_CHAR_SEL;
        } else {
            sel *= FIXED_CHAR_SEL;
        }
        pos += 1;
    }
    /* Could get sel > 1 if multiple wildcards */
    if sel > 1.0 {
        sel = 1.0;
    }
    sel
}

#[allow(clippy::only_used_in_recursion)] /* case_insensitive is unused in the C too */
unsafe fn regex_selectivity_sub(
    patt: *const c_char,
    pattlen: c_int,
    case_insensitive: bool,
) -> Selectivity {
    let mut sel: Selectivity = 1.0;
    let mut paren_depth: c_int = 0;
    let mut paren_pos: c_int = 0; /* dummy init to keep compiler quiet */
    let mut pos: c_int;

    /* since this function recurses, it could be driven to stack overflow */
    check_stack_depth();

    pos = 0;
    while pos < pattlen {
        if *patt.offset(pos as isize) == b'(' as c_char {
            if paren_depth == 0 {
                paren_pos = pos; /* remember start of parenthesized item */
            }
            paren_depth += 1;
        } else if *patt.offset(pos as isize) == b')' as c_char && paren_depth > 0 {
            paren_depth -= 1;
            if paren_depth == 0 {
                sel *= regex_selectivity_sub(
                    patt.offset((paren_pos + 1) as isize),
                    pos - (paren_pos + 1),
                    case_insensitive,
                );
            }
        } else if *patt.offset(pos as isize) == b'|' as c_char && paren_depth == 0 {
            /*
             * If unquoted | is present at paren level 0 in pattern, we have
             * multiple alternatives; sum their probabilities.
             */
            sel += regex_selectivity_sub(
                patt.offset((pos + 1) as isize),
                pattlen - (pos + 1),
                case_insensitive,
            );
            break; /* rest of pattern is now processed */
        } else if *patt.offset(pos as isize) == b'[' as c_char {
            let mut negclass: bool = false;

            pos += 1;
            if *patt.offset(pos as isize) == b'^' as c_char {
                negclass = true;
                pos += 1;
            }
            if *patt.offset(pos as isize) == b']' as c_char {
                /* ']' at start of class is not special */
                pos += 1;
            }
            while pos < pattlen && *patt.offset(pos as isize) != b']' as c_char {
                pos += 1;
            }
            if paren_depth == 0 {
                sel *= if negclass {
                    1.0 - CHAR_RANGE_SEL
                } else {
                    CHAR_RANGE_SEL
                };
            }
        } else if *patt.offset(pos as isize) == b'.' as c_char {
            if paren_depth == 0 {
                sel *= ANY_CHAR_SEL;
            }
        } else if *patt.offset(pos as isize) == b'*' as c_char
            || *patt.offset(pos as isize) == b'?' as c_char
            || *patt.offset(pos as isize) == b'+' as c_char
        {
            /* Ought to be smarter about quantifiers... */
            if paren_depth == 0 {
                sel *= PARTIAL_WILDCARD_SEL;
            }
        } else if *patt.offset(pos as isize) == b'{' as c_char {
            while pos < pattlen && *patt.offset(pos as isize) != b'}' as c_char {
                pos += 1;
            }
            if paren_depth == 0 {
                sel *= PARTIAL_WILDCARD_SEL;
            }
        } else if *patt.offset(pos as isize) == b'\\' as c_char {
            /* backslash quotes the next character */
            pos += 1;
            if pos >= pattlen {
                break;
            }
            if paren_depth == 0 {
                sel *= FIXED_CHAR_SEL;
            }
        } else {
            if paren_depth == 0 {
                sel *= FIXED_CHAR_SEL;
            }
        }
        pos += 1;
    }
    /* Could get sel > 1 if multiple wildcards */
    if sel > 1.0 {
        sel = 1.0;
    }
    sel
}

unsafe fn regex_selectivity(
    patt: *const c_char,
    pattlen: c_int,
    case_insensitive: bool,
    fixed_prefix_len: c_int,
) -> Selectivity {
    let mut sel: Selectivity;

    /* If patt doesn't end with $, consider it to have a trailing wildcard */
    if pattlen > 0
        && *patt.offset((pattlen - 1) as isize) == b'$' as c_char
        && (pattlen == 1 || *patt.offset((pattlen - 2) as isize) != b'\\' as c_char)
    {
        /* has trailing $ */
        sel = regex_selectivity_sub(patt, pattlen - 1, case_insensitive);
    } else {
        /* no trailing $ */
        sel = regex_selectivity_sub(patt, pattlen, case_insensitive);
        sel *= FULL_WILDCARD_SEL;
    }

    /*
     * If there's a fixed prefix, discount its selectivity.  We have to be
     * careful here since a very long prefix could result in pow's result
     * underflowing to zero (in which case "sel" probably has as well).
     */
    if fixed_prefix_len > 0 {
        let prefixsel: f64 = pow(FIXED_CHAR_SEL, fixed_prefix_len as f64);

        if prefixsel > 0.0 {
            sel /= prefixsel;
        }
    }

    /* Make sure result stays in range */
    CLAMP_PROBABILITY(&raw mut sel);
    sel
}

/*
 * For bytea, the increment function need only increment the current byte
 * (there are no multibyte characters to worry about).
 *
 * It is stored in a mbcharacter_incrementer, a C function pointer, so it
 * has the C ABI.
 */
#[allow(unused_variables)]
unsafe extern "C" fn byte_increment(ptr: *mut c_uchar, len: c_int) -> bool {
    #[allow(clippy::absurd_extreme_comparisons)] /* the C's test */
    if *ptr >= 255 {
        return false;
    }
    *ptr += 1;
    true
}

/*
 * Try to generate a string greater than the given string or any
 * string it is a prefix of.  If successful, return a palloc'd string
 * in the form of a Const node; else return NULL.
 *
 * The caller must provide the appropriate "less than" comparison function
 * for testing the strings, along with the collation to use.
 *
 * The key requirement here is that given a prefix string, say "foo",
 * we must be able to generate another string "fop" that is greater than
 * all strings "foobar" starting with "foo".  We can test that we have
 * generated a string greater than the prefix string, but in non-C collations
 * that is not a bulletproof guarantee that an extension of the string might
 * not sort after it; an example is that "foo " is less than "foo!", but it
 * is not clear that a "dictionary" sort ordering will consider "foo!" less
 * than "foo bar".  CAUTION: Therefore, this function should be used only for
 * estimation purposes when working in a non-C collation.
 *
 * To try to catch most cases where an extended string might otherwise sort
 * before the result value, we determine which of the strings "Z", "z", "y",
 * and "9" is seen as largest by the collation, and append that to the given
 * prefix before trying to find a string that compares as larger.
 *
 * To search for a greater string, we repeatedly "increment" the rightmost
 * character, using an encoding-specific character incrementer function.
 * When it's no longer possible to increment the last character, we truncate
 * off that character and start incrementing the next-to-rightmost.
 * For example, if "z" were the last character in the sort order, then we
 * could produce "foo" as a string greater than "fonz".
 *
 * This could be rather slow in the worst case, but in most cases we
 * won't have to try more than one or two strings before succeeding.
 *
 * Note that it's important for the character incrementer not to be too anal
 * about producing every possible character code, since in some cases the only
 * way to get a larger string is to increment a previous character position.
 * So we don't want to spend too much time trying every possible character
 * code at the last position.  A good rule of thumb is to be sure that we
 * don't try more than 256*K values for a K-byte character (and definitely
 * not 256^K, which is what an exhaustive search would approach).
 */
unsafe fn make_greater_string(
    str_const: *const Const,
    ltproc: *mut FmgrInfo,
    collation: Oid,
) -> *mut Const {
    let datatype: Oid = (*str_const).consttype;
    let workstr: *mut c_char;
    let mut len: c_int;
    let cmpstr: Datum;
    let mut cmptxt: *mut c_char = null_mut();
    let charinc: mbcharacter_incrementer;

    /*
     * Get a modifiable copy of the prefix string in C-string format, and set
     * up the string we will compare to as a Datum.  In C locale this can just
     * be the given prefix string, otherwise we need to add a suffix.  Type
     * BYTEA sorts bytewise so it never needs a suffix either.
     */
    if datatype == BYTEAOID as Oid {
        let bstr: *mut bytea = DatumGetByteaPP((*str_const).constvalue);

        len = VARSIZE_ANY_EXHDR(bstr) as c_int;
        workstr = palloc(len as Size) as *mut c_char;
        memcpy(
            workstr as *mut _,
            VARDATA_ANY(bstr) as *const _,
            len as usize,
        );
        Assert!(bstr as Pointer == DatumGetPointer((*str_const).constvalue));
        cmpstr = (*str_const).constvalue;
    } else {
        if datatype == NAMEOID as Oid {
            workstr = DatumGetCString(DirectFunctionCall1(nameout, (*str_const).constvalue));
        } else {
            workstr = TextDatumGetCString((*str_const).constvalue);
        }
        len = strlen(workstr) as c_int;
        if len == 0 || (*pg_newlocale_from_collation(collation)).collate_is_c {
            cmpstr = (*str_const).constvalue;
        } else {
            /* If first time through, determine the suffix to use */
            static mut suffixchar: c_char = 0;
            static mut suffixcollation: Oid = 0;

            if suffixchar == 0 || suffixcollation != collation {
                let mut best: *const c_char;

                best = c"Z".as_ptr();
                if varstr_cmp(best, 1, c"z".as_ptr(), 1, collation) < 0 {
                    best = c"z".as_ptr();
                }
                if varstr_cmp(best, 1, c"y".as_ptr(), 1, collation) < 0 {
                    best = c"y".as_ptr();
                }
                if varstr_cmp(best, 1, c"9".as_ptr(), 1, collation) < 0 {
                    best = c"9".as_ptr();
                }
                suffixchar = *best;
                suffixcollation = collation;
            }

            /* And build the string to compare to */
            if datatype == NAMEOID as Oid {
                cmptxt = palloc(len.wrapping_add(2) as Size) as *mut c_char;
                memcpy(cmptxt as *mut _, workstr as *const _, len as usize);
                *cmptxt.offset(len as isize) = suffixchar;
                *cmptxt.offset((len + 1) as isize) = b'\0' as c_char;
                cmpstr = PointerGetDatum(cmptxt);
            } else {
                cmptxt = palloc(VARHDRSZ.wrapping_add(len).wrapping_add(1) as Size) as *mut c_char;
                SET_VARSIZE(cmptxt, VARHDRSZ.wrapping_add(len).wrapping_add(1) as Size);
                memcpy(VARDATA(cmptxt) as *mut _, workstr as *const _, len as usize);
                *VARDATA(cmptxt).offset(len as isize) = suffixchar;
                cmpstr = PointerGetDatum(cmptxt);
            }
        }
    }

    /* Select appropriate character-incrementer function */
    if datatype == BYTEAOID as Oid {
        charinc = Some(byte_increment);
    } else {
        charinc = pg_database_encoding_character_incrementer();
    }

    /* And search ... */
    while len > 0 {
        let charlen: c_int;
        let lastchar: *mut c_uchar;

        /* Identify the last character --- for bytea, just the last byte */
        if datatype == BYTEAOID as Oid {
            charlen = 1;
        } else {
            charlen = len - pg_mbcliplen(workstr, len, len - 1);
        }
        lastchar = workstr.offset(len as isize).offset(-(charlen as isize)) as *mut c_uchar;

        /*
         * Try to generate a larger string by incrementing the last character
         * (for BYTEA, we treat each byte as a character).
         *
         * Note: the incrementer function is expected to return true if it's
         * generated a valid-per-the-encoding new character, otherwise false.
         * The contents of the character on false return are unspecified.
         */
        while charinc.unwrap_unchecked()(lastchar, charlen) {
            let workstr_const: *mut Const;

            if datatype == BYTEAOID as Oid {
                workstr_const = string_to_bytea_const(workstr, len as usize);
            } else {
                workstr_const = string_to_const(workstr, datatype);
            }

            if DatumGetBool(FunctionCall2Coll(
                ltproc,
                collation,
                cmpstr,
                (*workstr_const).constvalue,
            )) {
                /* Successfully made a string larger than cmpstr */
                if !cmptxt.is_null() {
                    pfree(cmptxt as *mut _);
                }
                pfree(workstr as *mut _);
                return workstr_const;
            }

            /* No good, release unusable value and try again */
            pfree(DatumGetPointer((*workstr_const).constvalue) as *mut _);
            pfree(workstr_const as *mut _);
        }

        /*
         * No luck here, so truncate off the last character and try to
         * increment the next one.
         */
        len -= charlen;
        *workstr.offset(len as isize) = b'\0' as c_char;
    }

    /* Failed... */
    if !cmptxt.is_null() {
        pfree(cmptxt as *mut _);
    }
    pfree(workstr as *mut _);

    null_mut()
}

/*
 * Generate a Datum of the appropriate type from a C string.
 * Note that all of the supported types are pass-by-ref, so the
 * returned value should be pfree'd if no longer needed.
 */
unsafe fn string_to_datum(str: *const c_char, datatype: Oid) -> Datum {
    Assert!(!str.is_null());

    /*
     * We cheat a little by assuming that CStringGetTextDatum() will do for
     * bpchar and varchar constants too...
     */
    if datatype == NAMEOID as Oid {
        DirectFunctionCall1(namein, CStringGetDatum(str))
    } else if datatype == BYTEAOID as Oid {
        DirectFunctionCall1(byteain, CStringGetDatum(str))
    } else {
        CStringGetTextDatum(str)
    }
}

/*
 * Generate a Const node of the appropriate type from a C string.
 */
unsafe fn string_to_const(str: *const c_char, datatype: Oid) -> *mut Const {
    pg_func!(string_to_const);
    let conval: Datum = string_to_datum(str, datatype);
    let collation: Oid;
    let constlen: c_int;

    /*
     * We only need to support a few datatypes here, so hard-wire properties
     * instead of incurring the expense of catalog lookups.
     */
    /* switch (datatype): each case label is an int constant converted to Oid */
    match datatype {
        t if t == TEXTOID as Oid || t == VARCHAROID as Oid || t == BPCHAROID as Oid => {
            collation = DEFAULT_COLLATION_OID as Oid;
            constlen = -1;
        }

        t if t == NAMEOID as Oid => {
            collation = C_COLLATION_OID as Oid;
            constlen = NAMEDATALEN as c_int;
        }

        t if t == BYTEAOID as Oid => {
            collation = InvalidOid;
            constlen = -1;
        }

        _ => {
            elog!(
                ERROR,
                "unexpected datatype in string_to_const: %u",
                datatype
            );
            /* return NULL; -- not reached */
        }
    }

    makeConst(datatype, -1, collation, constlen, conval, false, false)
}

/*
 * Generate a Const node of bytea type from a binary C string and a length.
 */
unsafe fn string_to_bytea_const(str: *const c_char, str_len: usize) -> *mut Const {
    let bstr: *mut bytea = palloc((VARHDRSZ as Size).wrapping_add(str_len)) as *mut bytea;
    let conval: Datum;

    memcpy(VARDATA(bstr) as *mut _, str as *const _, str_len);
    SET_VARSIZE(bstr, (VARHDRSZ as Size).wrapping_add(str_len));
    conval = PointerGetDatum(bstr);

    makeConst(BYTEAOID as Oid, -1, InvalidOid, -1, conval, false, false)
}
