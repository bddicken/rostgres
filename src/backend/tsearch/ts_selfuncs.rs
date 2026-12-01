/*-------------------------------------------------------------------------
 *
 * ts_selfuncs.rs
 *	  Selectivity estimation functions for text search operators.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 *
 *
 * IDENTIFICATION
 *	  src/backend/tsearch/ts_selfuncs.rs
 *
 * Ported from ts_selfuncs.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::{MaybeUninit, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{bsearch, strncmp};
use pg_sys::*;

pg_check_decl!(tsmatchsel(_));
pg_check_decl!(tsmatchjoinsel(_));

/*
 * The default text search selectivity is chosen to be small enough to
 * encourage indexscans for typical table densities.  See selfuncs.h and
 * DEFAULT_EQ_SEL for details.
 */
const DEFAULT_TS_MATCH_SEL: f64 = 0.005;

/* lookup table type for binary searching through MCELEMs */
#[repr(C)]
struct TextFreq {
    element: *mut text,
    frequency: float4,
}

/* type of keys for bsearch'ing through an array of TextFreqs */
#[repr(C)]
struct LexemeKey {
    lexeme: *mut c_char,
    length: c_int,
}

/*
 * #define tsquery_opr_selec_no_stats(query) \
 *	tsquery_opr_selec(GETQUERY(query), GETOPERAND(query), NULL, 0, 0)
 */
unsafe fn tsquery_opr_selec_no_stats(query: TSQuery) -> Selectivity {
    /* the int 0 is converted to the float4 parameter */
    tsquery_opr_selec(GETQUERY(query), GETOPERAND(query), null_mut(), 0, 0.0)
}

/*
 *	tsmatchsel -- Selectivity of "@@"
 *
 * restriction selectivity function for tsvector @@ tsquery and
 * tsquery @@ tsvector
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tsmatchsel(fcinfo: FunctionCallInfo) -> Datum {
    let root: *mut PlannerInfo = PG_GETARG_POINTER(fcinfo, 0) as *mut PlannerInfo;

    /* #ifdef NOT_USED: Oid operator = PG_GETARG_OID(1); */
    let args: *mut List = PG_GETARG_POINTER(fcinfo, 2) as *mut List;
    let varRelid: c_int = PG_GETARG_INT32(fcinfo, 3);
    /* filled in by get_restriction_variable */
    let mut vardata = MaybeUninit::<VariableStatData>::uninit();
    let mut other: *mut Node = null_mut();
    let mut varonleft: bool = false;
    let mut selec: Selectivity;

    /*
     * If expression is not variable = something or something = variable, then
     * punt and return a default estimate.
     */
    if !get_restriction_variable(
        root,
        args,
        varRelid,
        vardata.as_mut_ptr(),
        &raw mut other,
        &raw mut varonleft,
    ) {
        return Float8GetDatum(DEFAULT_TS_MATCH_SEL);
    }

    /*
     * Can't do anything useful if the something is not a constant, either.
     */
    if !IsA(other, T_Const) {
        ReleaseVariableStats(vardata.as_mut_ptr());
        return Float8GetDatum(DEFAULT_TS_MATCH_SEL);
    }

    /*
     * The "@@" operator is strict, so we can cope with NULL right away
     */
    if (*(other as *mut Const)).constisnull {
        ReleaseVariableStats(vardata.as_mut_ptr());
        return Float8GetDatum(0.0);
    }

    /*
     * OK, there's a Var and a Const we're dealing with here.  We need the
     * Const to be a TSQuery, else we can't do anything useful.  We have to
     * check this because the Var might be the TSQuery not the TSVector.
     *
     * Also check that the Var really is a TSVector, in case this estimator is
     * mistakenly attached to some other operator.
     */
    if (*(other as *mut Const)).consttype == TSQUERYOID as Oid
        && (*vardata.as_ptr()).vartype == TSVECTOROID as Oid
    {
        /* tsvector @@ tsquery or the other way around */
        selec = tsquerysel(vardata.as_mut_ptr(), (*(other as *mut Const)).constvalue);
    } else {
        /* If we can't see the query structure, must punt */
        selec = DEFAULT_TS_MATCH_SEL;
    }

    ReleaseVariableStats(vardata.as_mut_ptr());

    CLAMP_PROBABILITY(&raw mut selec);

    Float8GetDatum(selec as float8)
}

/*
 *	tsmatchjoinsel -- join selectivity of "@@"
 *
 * join selectivity function for tsvector @@ tsquery and tsquery @@ tsvector
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn tsmatchjoinsel(fcinfo: FunctionCallInfo) -> Datum {
    /* for the moment we just punt */
    Float8GetDatum(DEFAULT_TS_MATCH_SEL)
}

/*
 * @@ selectivity for tsvector var vs tsquery constant
 */
unsafe fn tsquerysel(vardata: *mut VariableStatData, constval: Datum) -> Selectivity {
    let mut selec: Selectivity;
    let query: TSQuery;

    /* The caller made sure the const is a TSQuery, so get it now */
    query = DatumGetTSQuery(constval);

    /* Empty query matches nothing */
    if (*query).size == 0 {
        return 0.0 as Selectivity;
    }

    if HeapTupleIsValid((*vardata).statsTuple) {
        let stats: Form_pg_statistic;
        /* filled in by get_attstatsslot() */
        let mut sslot = MaybeUninit::<AttStatsSlot>::uninit();

        stats = GETSTRUCT((*vardata).statsTuple) as Form_pg_statistic;

        /* MCELEM will be an array of TEXT elements for a tsvector column */
        if get_attstatsslot(
            sslot.as_mut_ptr(),
            (*vardata).statsTuple,
            STATISTIC_KIND_MCELEM,
            InvalidOid,
            ATTSTATSSLOT_VALUES | ATTSTATSSLOT_NUMBERS,
        ) {
            /*
             * There is a most-common-elements slot for the tsvector Var, so
             * use that.
             */
            selec = mcelem_tsquery_selec(
                query,
                (*sslot.as_ptr()).values,
                (*sslot.as_ptr()).nvalues,
                (*sslot.as_ptr()).numbers,
                (*sslot.as_ptr()).nnumbers,
            );
            free_attstatsslot(sslot.as_mut_ptr());
        } else {
            /* No most-common-elements info, so do without */
            selec = tsquery_opr_selec_no_stats(query);
        }

        /*
         * MCE stats count only non-null rows, so adjust for null rows.
         */
        /* the float4 is converted to double */
        selec *= 1.0 - (*stats).stanullfrac as f64;
    } else {
        /* No stats at all, so do without */
        selec = tsquery_opr_selec_no_stats(query);
        /* we assume no nulls here, so no stanullfrac correction */
    }

    selec
}

/*
 * Extract data from the pg_statistic arrays into useful format.
 */
unsafe fn mcelem_tsquery_selec(
    query: TSQuery,
    mcelem: *const Datum,
    nmcelem: c_int,
    numbers: *const float4,
    nnumbers: c_int,
) -> Selectivity {
    let minfreq: float4;
    let lookup: *mut TextFreq;
    let selec: Selectivity;
    let mut i: c_int;

    /*
     * There should be two more Numbers than Values, because the last two
     * cells are taken for minimal and maximal frequency.  Punt if not.
     *
     * (Note: the MCELEM statistics slot definition allows for a third extra
     * number containing the frequency of nulls, but we're not expecting that
     * to appear for a tsvector column.)
     */
    if nnumbers != nmcelem.wrapping_add(2) {
        return tsquery_opr_selec_no_stats(query);
    }

    /*
     * Transpose the data into a single array so we can use bsearch().
     */
    /* nmcelem is converted to Size by palloc_array() */
    lookup = palloc_array::<TextFreq>(nmcelem as Size);
    i = 0;
    while i < nmcelem {
        /*
         * The text Datums came from an array, so it cannot be compressed or
         * stored out-of-line -- it's safe to use VARSIZE_ANY*.
         */
        Assert!(
            !VARATT_IS_COMPRESSED(DatumGetPointer(*mcelem.offset(i as isize)))
                && !VARATT_IS_EXTERNAL(DatumGetPointer(*mcelem.offset(i as isize)))
        );
        (*lookup.offset(i as isize)).element =
            DatumGetPointer(*mcelem.offset(i as isize)) as *mut text;
        (*lookup.offset(i as isize)).frequency = *numbers.offset(i as isize);
        i += 1;
    }

    /*
     * Grab the lowest MCE frequency. compute_tsvector_stats() stored it for
     * us in the one before the last cell of the Numbers array.
     */
    minfreq = *numbers.offset((nnumbers - 2) as isize);

    selec = tsquery_opr_selec(GETQUERY(query), GETOPERAND(query), lookup, nmcelem, minfreq);

    pfree(lookup as *mut c_void);

    selec
}

/*
 * Traverse the tsquery in preorder, calculating selectivity as:
 *
 *	 selec(left_oper) * selec(right_oper) in AND & PHRASE nodes,
 *
 *	 selec(left_oper) + selec(right_oper) -
 *		selec(left_oper) * selec(right_oper) in OR nodes,
 *
 *	 1 - select(oper) in NOT nodes
 *
 *	 histogram-based estimation in prefix VAL nodes
 *
 *	 freq[val] in exact VAL nodes, if the value is in MCELEM
 *	 min(freq[MCELEM]) / 2 in VAL nodes, if it is not
 *
 * The MCELEM array is already sorted (see ts_typanalyze.c), so we can use
 * binary search for determining freq[MCELEM].
 *
 * If we don't have stats for the tsvector, we still use this logic,
 * except we use default estimates for VAL nodes.  This case is signaled
 * by lookup == NULL.
 */
unsafe fn tsquery_opr_selec(
    item: *mut QueryItem,
    operand: *mut c_char,
    lookup: *mut TextFreq,
    length: c_int,
    minfreq: float4,
) -> Selectivity {
    pg_func!(tsquery_opr_selec);
    let mut selec: Selectivity;

    /* since this function recurses, it could be driven to stack overflow */
    check_stack_depth();

    /* the int8 is promoted to int for the comparison */
    if (*item).type_ as c_int == QI_VAL {
        let oper: *mut QueryOperand = item as *mut QueryOperand;
        /* uninitialized in the C */
        let mut key: LexemeKey = LexemeKey {
            lexeme: null_mut(),
            length: 0,
        };

        /*
         * Prepare the key for bsearch().
         */
        /* the bit-fields are promoted to int */
        key.lexeme = operand.offset(QueryOperand::distance_raw(oper) as c_int as isize);
        key.length = QueryOperand::length_raw(oper) as c_int;

        if (*oper).prefix {
            /* Prefix match, ie the query item is lexeme:* */
            let mut matched: Selectivity;
            let mut allmces: Selectivity;
            let mut i: c_int;
            let mut n_matched: c_int;

            /*
             * Our strategy is to scan through the MCELEM list and combine the
             * frequencies of the ones that match the prefix.  We then
             * extrapolate the fraction of matching MCELEMs to the remaining
             * rows, assuming that the MCELEMs are representative of the whole
             * lexeme population in this respect.  (Compare
             * histogram_selectivity().)  Note that these are most common
             * elements not most common values, so they're not mutually
             * exclusive.  We treat occurrences as independent events.
             *
             * This is only a good plan if we have a pretty fair number of
             * MCELEMs available; we set the threshold at 100.  If no stats or
             * insufficient stats, arbitrarily use DEFAULT_TS_MATCH_SEL*4.
             */
            if lookup.is_null() || length < 100 {
                return (DEFAULT_TS_MATCH_SEL * 4.0) as Selectivity;
            }

            allmces = 0.0;
            matched = allmces;
            n_matched = 0;
            i = 0;
            while i < length {
                let t: *mut TextFreq = lookup.offset(i as isize);
                /* the Size is converted to int by the initialization */
                let tlen: c_int = VARSIZE_ANY_EXHDR((*t).element) as c_int;

                /* key.length is converted to size_t for strncmp() */
                if tlen >= key.length
                    && strncmp(key.lexeme, VARDATA_ANY((*t).element), key.length as usize) == 0
                {
                    /* the float4 frequency is converted to double */
                    matched += (*t).frequency as f64 - matched * (*t).frequency as f64;
                    n_matched += 1;
                }
                allmces += (*t).frequency as f64 - allmces * (*t).frequency as f64;
                i += 1;
            }

            /* Clamp to ensure sanity in the face of roundoff error */
            CLAMP_PROBABILITY(&raw mut matched);
            CLAMP_PROBABILITY(&raw mut allmces);

            selec = matched + (1.0 - allmces) * (n_matched as f64 / length as f64);

            /*
             * In any case, never believe that a prefix match has selectivity
             * less than we would assign for a non-MCELEM lexeme.  This
             * preserves the property that "word:*" should be estimated to
             * match at least as many rows as "word" would be.
             */
            /* minfreq / 2 is a float division; Min() brings it to double */
            selec = Max(Min(DEFAULT_TS_MATCH_SEL, (minfreq / 2.0) as f64), selec);
        } else {
            /* Regular exact lexeme match */
            let searchres: *mut TextFreq;

            /* If no stats for the variable, use DEFAULT_TS_MATCH_SEL */
            if lookup.is_null() {
                return DEFAULT_TS_MATCH_SEL as Selectivity;
            }

            /* the int count is converted to size_t */
            searchres = bsearch(
                (&raw const key) as *const c_void,
                lookup as *const c_void,
                length as usize,
                size_of::<TextFreq>(),
                Some(compare_lexeme_textfreq),
            ) as *mut TextFreq;

            if !searchres.is_null() {
                /*
                 * The element is in MCELEM.  Return precise selectivity (or
                 * at least as precise as ANALYZE could find out).
                 */
                selec = (*searchres).frequency as f64;
            } else {
                /*
                 * The element is not in MCELEM.  Estimate its frequency as
                 * half that of the least-frequent MCE.  (We know it cannot be
                 * more than minfreq, and it could be a great deal less.  Half
                 * seems like a good compromise.)  For probably-historical
                 * reasons, clamp to not more than DEFAULT_TS_MATCH_SEL.
                 */
                selec = Min(DEFAULT_TS_MATCH_SEL, (minfreq / 2.0) as f64);
            }
        }
    } else {
        /* Current TSQuery node is an operator */
        let s1: Selectivity;
        let s2: Selectivity;

        /* the int8 is promoted to int */
        match (*item).qoperator.oper as c_int {
            OP_NOT => {
                selec = 1.0 - tsquery_opr_selec(item.add(1), operand, lookup, length, minfreq);
            }

            OP_PHRASE | OP_AND => {
                s1 = tsquery_opr_selec(item.add(1), operand, lookup, length, minfreq);
                s2 = tsquery_opr_selec(
                    item.offset((*item).qoperator.left as isize),
                    operand,
                    lookup,
                    length,
                    minfreq,
                );
                selec = s1 * s2;
            }

            OP_OR => {
                s1 = tsquery_opr_selec(item.add(1), operand, lookup, length, minfreq);
                s2 = tsquery_opr_selec(
                    item.offset((*item).qoperator.left as isize),
                    operand,
                    lookup,
                    length,
                    minfreq,
                );
                selec = s1 + s2 - s1 * s2;
            }

            _ => {
                elog!(
                    ERROR,
                    "unrecognized operator: %d",
                    (*item).qoperator.oper as c_int
                );
            }
        }
    }

    /* Clamp intermediate results to stay sane despite roundoff error */
    CLAMP_PROBABILITY(&raw mut selec);

    selec
}

/*
 * bsearch() comparator for a lexeme (non-NULL terminated string with length)
 * and a TextFreq. Use length, then byte-for-byte comparison, because that's
 * how ANALYZE code sorted data before storing it in a statistic tuple.
 * See ts_typanalyze.c for details.
 *
 * Static in the C, but passed to bsearch() as a C function pointer, so it has
 * the C ABI.
 */
unsafe extern "C" fn compare_lexeme_textfreq(e1: *const c_void, e2: *const c_void) -> c_int {
    let key: *const LexemeKey = e1 as *const LexemeKey;
    let t: *const TextFreq = e2 as *const TextFreq;
    let len1: c_int;
    let len2: c_int;

    len1 = (*key).length;
    /* the Size is converted to int by the assignment */
    len2 = VARSIZE_ANY_EXHDR((*t).element) as c_int;

    /* Compare lengths first, possibly avoiding a strncmp call */
    if len1 > len2 {
        return 1;
    } else if len1 < len2 {
        return -1;
    }

    /* Fall back on byte-for-byte comparison */
    /* len1 is converted to size_t */
    strncmp((*key).lexeme, VARDATA_ANY((*t).element), len1 as usize)
}
