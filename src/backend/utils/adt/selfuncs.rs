/*-------------------------------------------------------------------------
 *
 * selfuncs.rs
 *	  Selectivity functions and index cost estimation functions for
 *	  standard operators and index access methods.
 *
 *	  Selectivity routines are registered in the pg_operator catalog
 *	  in the "oprrest" and "oprjoin" attributes.
 *
 *	  Index cost functions are located via the index AM's API struct,
 *	  which is obtained from the handler function registered in pg_am.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/utils/adt/selfuncs.rs
 *
 * Ported from selfuncs.c.
 *
 *-------------------------------------------------------------------------
 */

/*----------
 * Operator selectivity estimation functions are called to estimate the
 * selectivity of WHERE clauses whose top-level operator is their operator.
 * We divide the problem into two cases:
 *		Restriction clause estimation: the clause involves vars of just
 *			one relation.
 *		Join clause estimation: the clause involves vars of multiple rels.
 * Join selectivity estimation is far more difficult and usually less accurate
 * than restriction estimation.
 *
 * When dealing with the inner scan of a nestloop join, we consider the
 * join's joinclauses as restriction clauses for the inner relation, and
 * treat vars of the outer relation as parameters (a/k/a constants of unknown
 * values).  So, restriction estimators need to be able to accept an argument
 * telling which relation is to be treated as the variable.
 *
 * The call convention for a restriction estimator (oprrest function) is
 *
 *		Selectivity oprrest (PlannerInfo *root,
 *							 Oid operator,
 *							 List *args,
 *							 int varRelid);
 *
 * root: general information about the query (rtable and RelOptInfo lists
 * are particularly important for the estimator).
 * operator: OID of the specific operator in question.
 * args: argument list from the operator clause.
 * varRelid: if not zero, the relid (rtable index) of the relation to
 * be treated as the variable relation.  May be zero if the args list
 * is known to contain vars of only one relation.
 *
 * This is represented at the SQL level (in pg_proc) as
 *
 *		float8 oprrest (internal, oid, internal, int4);
 *
 * The result is a selectivity, that is, a fraction (0 to 1) of the rows
 * of the relation that are expected to produce a TRUE result for the
 * given operator.
 *
 * The call convention for a join estimator (oprjoin function) is similar
 * except that varRelid is not needed, and instead join information is
 * supplied:
 *
 *		Selectivity oprjoin (PlannerInfo *root,
 *							 Oid operator,
 *							 List *args,
 *							 JoinType jointype,
 *							 SpecialJoinInfo *sjinfo);
 *
 *		float8 oprjoin (internal, oid, internal, int2, internal);
 *
 * (Before Postgres 8.4, join estimators had only the first four of these
 * parameters.  That signature is still allowed, but deprecated.)  The
 * relationship between jointype and sjinfo is explained in the comments for
 * clause_selectivity() --- the short version is that jointype is usually
 * best ignored in favor of examining sjinfo.
 *
 * Join selectivity for regular inner and outer joins is defined as the
 * fraction (0 to 1) of the cross product of the relations that is expected
 * to produce a TRUE result for the given operator.  For both semi and anti
 * joins, however, the selectivity is defined as the fraction of the left-hand
 * side relation's rows that are expected to have a match (ie, at least one
 * row with a TRUE result) in the right-hand side.
 *
 * For both oprrest and oprjoin functions, the operator's input collation OID
 * (if any) is passed using the standard fmgr mechanism, so that the estimator
 * function can fetch it with PG_GET_COLLATION().  Note, however, that all
 * statistics in pg_statistic are currently built using the relevant column's
 * collation.
 *----------
 */

use core::ffi::{CStr, c_char, c_int, c_short, c_uchar, c_void};
use core::mem::MaybeUninit;
use core::ptr::null_mut;

use pg_sys::cconv::double_to_int_as_c;
use pg_sys::libc::{ceil, fabs, floor, isnan, log, memset, pow, rint, strcmp, strlen};
use pg_sys::*;

pg_check_decl!(eqsel(_));
pg_check_decl!(var_eq_const(_, _, _, _, _, _, _));
pg_check_decl!(var_eq_non_const(_, _, _, _, _, _));
pg_check_decl!(neqsel(_));
pg_check_decl!(mcv_selectivity(_, _, _, _, _, _));
pg_check_decl!(histogram_selectivity(_, _, _, _, _, _, _, _));
pg_check_decl!(generic_restriction_selectivity(_, _, _, _, _, _));
pg_check_decl!(ineq_histogram_selectivity(_, _, _, _, _, _, _, _, _));
pg_check_decl!(scalarltsel(_));
pg_check_decl!(scalarlesel(_));
pg_check_decl!(scalargtsel(_));
pg_check_decl!(scalargesel(_));
pg_check_decl!(boolvarsel(_, _, _));
pg_check_decl!(booltestsel(_, _, _, _, _, _));
pg_check_decl!(nulltestsel(_, _, _, _, _, _));
pg_check_decl!(scalararraysel(_, _, _, _, _, _));
pg_check_decl!(estimate_array_length(_, _));
pg_check_decl!(rowcomparesel(_, _, _, _, _));
pg_check_decl!(eqjoinsel(_));
pg_check_decl!(neqjoinsel(_));
pg_check_decl!(scalarltjoinsel(_));
pg_check_decl!(scalarlejoinsel(_));
pg_check_decl!(scalargtjoinsel(_));
pg_check_decl!(scalargejoinsel(_));
pg_check_decl!(mergejoinscansel(_, _, _, _, _, _, _, _, _));
pg_check_decl!(matchingsel(_));
pg_check_decl!(matchingjoinsel(_));
pg_check_decl!(estimate_num_groups(_, _, _, _, _));
pg_check_decl!(estimate_multivariate_bucketsize(_, _, _, _));
pg_check_decl!(estimate_hash_bucket_stats(_, _, _, _, _));
pg_check_decl!(estimate_hashagg_tablesize(_, _, _, _));
pg_check_decl!(get_restriction_variable(_, _, _, _, _, _));
pg_check_decl!(get_join_variables(_, _, _, _, _, _));
pg_check_decl!(examine_variable(_, _, _, _));
pg_check_decl!(all_rows_selectable(_, _, _));
pg_check_decl!(statistic_proc_security_check(_, _));
pg_check_decl!(get_variable_numdistinct(_, _));
pg_check_decl!(get_quals_from_indexclauses(_));
pg_check_decl!(index_other_operands_eval_cost(_, _));
pg_check_decl!(genericcostestimate(_, _, _, _));
pg_check_decl!(add_predicate_to_index_quals(_, _));
pg_check_decl!(btcostestimate(_, _, _, _, _, _, _, _));
pg_check_decl!(hashcostestimate(_, _, _, _, _, _, _, _));
pg_check_decl!(gistcostestimate(_, _, _, _, _, _, _, _));
pg_check_decl!(spgcostestimate(_, _, _, _, _, _, _, _));
pg_check_decl!(gincostestimate(_, _, _, _, _, _, _, _));
pg_check_decl!(brincostestimate(_, _, _, _, _, _, _, _));

/* `#define DEFAULT_PAGE_CPU_MULTIPLIER 50.0` */
const DEFAULT_PAGE_CPU_MULTIPLIER: f64 = 50.0;

/*
 * In production builds, switch to hash-based MCV matching when the lists are
 * large enough to amortize hash setup cost.  (This threshold is compared to
 * the sum of the lengths of the two MCV lists.  This is simplistic but seems
 * to work well enough.)  In debug builds, we use a smaller threshold so that
 * the regression tests cover both paths well.
 */
#[cfg(not(USE_ASSERT_CHECKING))]
const EQJOINSEL_MCV_HASH_THRESHOLD: c_int = 200;
#[cfg(USE_ASSERT_CHECKING)]
const EQJOINSEL_MCV_HASH_THRESHOLD: c_int = 20;

/* Entries in the simplehash hash table used by eqjoinsel_find_matches */
#[repr(C)]
struct MCVHashEntry {
    value: Datum,   /* the value represented by this entry */
    index: c_int,   /* its index in the relevant AttStatsSlot */
    hash: uint32,   /* hash code for the Datum */
    status: c_char, /* status code used by simplehash.h */
}

/* private_data for the simplehash hash table */
#[repr(C)]
struct MCVHashContext {
    equal_fcinfo: FunctionCallInfo, /* the equality join operator */
    hash_fcinfo: FunctionCallInfo,  /* the hash function to use */
    op_is_reversed: bool,           /* equality compares hash type to probe type */
    insert_mode: bool,              /* doing inserts or lookups? */
    hash_typbyval: bool,            /* typbyval of hashed data type */
    hash_typlen: int16,             /* typlen of hashed data type */
}

/* forward reference */
/*
 * typedef struct MCVHashTable_hash MCVHashTable_hash;
 *
 * In Rust the type is complete where it is declared: it is the template's
 * table type for the instantiation below.
 */
type MCVHashTable_hash = SH_TYPE<MCVHashTable>;

/* Hooks for plugins to get control when we ask for stats */
#[unsafe(no_mangle)]
pub static mut get_relation_stats_hook: get_relation_stats_hook_type = None;
#[unsafe(no_mangle)]
pub static mut get_index_stats_hook: get_index_stats_hook_type = None;

/* the hook variables have the types utils/selfuncs.h declares for them */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut get_relation_stats_hook_type; 2] = [
            &raw mut pg_sys::get_relation_stats_hook,
            &raw mut get_relation_stats_hook,
        ];
        let _: [*mut get_index_stats_hook_type; 2] = [
            &raw mut pg_sys::get_index_stats_hook,
            &raw mut get_index_stats_hook,
        ];
    }
};

/*
 * The C's forward declarations of its static functions (eqsel_internal
 * through btcost_correlation) have no counterpart here.
 */

/* Define support routines for MCV hash tables */
/*
 * #define SH_PREFIX				MCVHashTable
 * #define SH_ELEMENT_TYPE			MCVHashEntry
 * #define SH_KEY_TYPE				Datum
 * #define SH_KEY					value
 * #define SH_HASH_KEY(tab,key)	hash_mcv(tab, key)
 * #define SH_EQUAL(tab,key0,key1)	mcvs_equal(tab, key0, key1)
 * #define SH_SCOPE				static inline
 * #define SH_STORE_HASH
 * #define SH_GET_HASH(tab,ent)	(ent)->hash
 * #define SH_DEFINE
 * #define SH_DECLARE
 * #include "lib/simplehash.h"
 *
 * The template's Rust form is in pg_sys (include/lib/simplehash.rs).
 */
struct MCVHashTable;

impl SimpleHash for MCVHashTable {
    type SH_ELEMENT_TYPE = MCVHashEntry;
    type SH_KEY_TYPE = Datum;

    const SH_STORE_HASH: bool = true;

    const SH_COMPUTE_SIZE_NAME: &'static CStr = c"MCVHashTable_compute_size";
    const SH_INSERT_HASH_INTERNAL_NAME: &'static CStr = c"MCVHashTable_insert_hash_internal";

    unsafe fn SH_KEY(a: *mut MCVHashEntry) -> *mut Datum {
        &raw mut (*a).value
    }

    unsafe fn SH_STATUS_MEMBER(a: *mut MCVHashEntry) -> *mut c_char {
        &raw mut (*a).status
    }

    unsafe fn SH_HASH_KEY(tab: *mut MCVHashTable_hash, key: Datum) -> uint32 {
        hash_mcv(tab, key)
    }

    unsafe fn SH_EQUAL(tab: *mut MCVHashTable_hash, key0: Datum, key1: Datum) -> bool {
        mcvs_equal(tab, key0, key1)
    }

    #[allow(unused_variables)]
    unsafe fn SH_GET_HASH(tab: *mut MCVHashTable_hash, ent: *mut MCVHashEntry) -> *mut uint32 {
        &raw mut (*ent).hash
    }
}

/* the functions of the template that this file calls, by their C names */
unsafe fn MCVHashTable_create(
    ctx: MemoryContext,
    nelements: uint32,
    private_data: *mut c_void,
) -> *mut MCVHashTable_hash {
    SH_CREATE(ctx, nelements, private_data)
}

unsafe fn MCVHashTable_destroy(tb: *mut MCVHashTable_hash) {
    SH_DESTROY(tb)
}

unsafe fn MCVHashTable_insert(
    tb: *mut MCVHashTable_hash,
    key: Datum,
    found: *mut bool,
) -> *mut MCVHashEntry {
    SH_INSERT(tb, key, found)
}

unsafe fn MCVHashTable_lookup(tb: *mut MCVHashTable_hash, key: Datum) -> *mut MCVHashEntry {
    SH_LOOKUP(tb, key)
}

/* Address of fcinfo->args[n]. */
#[inline(always)]
unsafe fn fcinfo_arg(fcinfo: FunctionCallInfo, n: usize) -> *mut NullableDatum {
    (&raw mut (*fcinfo).args).cast::<NullableDatum>().add(n)
}

/*
 *		eqsel			- Selectivity of "=" for any data types.
 *
 * Note: this routine is also used to estimate selectivity for some
 * operators that are not "=" but have comparable selectivity behavior,
 * such as "~=" (geometric approximate-match).  Even for "=", we must
 * keep in mind that the left and right datatypes may differ.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn eqsel(fcinfo: FunctionCallInfo) -> Datum {
    Float8GetDatum(eqsel_internal(fcinfo, false) as float8)
}

/*
 * Common code for eqsel() and neqsel()
 */
unsafe fn eqsel_internal(fcinfo: FunctionCallInfo, negate: bool) -> f64 {
    let root: *mut PlannerInfo = PG_GETARG_POINTER(fcinfo, 0) as *mut PlannerInfo;
    let mut operator: Oid = PG_GETARG_OID(fcinfo, 1);
    let args: *mut List = PG_GETARG_POINTER(fcinfo, 2) as *mut List;
    let varRelid: c_int = PG_GETARG_INT32(fcinfo, 3);
    let collation: Oid = PG_GET_COLLATION(fcinfo);
    /* filled in by get_restriction_variable */
    let mut vardata = MaybeUninit::<VariableStatData>::uninit();
    let mut other: *mut Node = null_mut();
    let mut varonleft: bool = false;
    let selec: f64;

    /*
     * When asked about <>, we do the estimation using the corresponding =
     * operator, then convert to <> via "1.0 - eq_selectivity - nullfrac".
     */
    if negate {
        operator = get_negator(operator);
        if !OidIsValid(operator) {
            /* Use default selectivity (should we raise an error instead?) */
            return 1.0 - DEFAULT_EQ_SEL;
        }
    }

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
        return if negate {
            1.0 - DEFAULT_EQ_SEL
        } else {
            DEFAULT_EQ_SEL
        };
    }

    /*
     * We can do a lot better if the something is a constant.  (Note: the
     * Const might result from estimation rather than being a simple constant
     * in the query.)
     */
    if IsA(other, T_Const) {
        selec = var_eq_const(
            vardata.as_mut_ptr(),
            operator,
            collation,
            (*(other as *mut Const)).constvalue,
            (*(other as *mut Const)).constisnull,
            varonleft,
            negate,
        );
    } else {
        selec = var_eq_non_const(
            vardata.as_mut_ptr(),
            operator,
            collation,
            other,
            varonleft,
            negate,
        );
    }

    ReleaseVariableStats(vardata.as_mut_ptr());

    selec
}

/*
 * var_eq_const --- eqsel for var = const case
 *
 * This is exported so that some other estimation functions can use it.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn var_eq_const(
    vardata: *mut VariableStatData,
    oproid: Oid,
    collation: Oid,
    constval: Datum,
    constisnull: bool,
    varonleft: bool,
    negate: bool,
) -> f64 {
    let mut selec: f64;
    let mut nullfrac: f64 = 0.0;
    /* set by get_variable_numdistinct */
    let mut isdefault: bool = false;
    let opfuncoid: Oid;

    /*
     * If the constant is NULL, assume operator is strict and return zero, ie,
     * operator will never return TRUE.  (It's zero even for a negator op.)
     */
    if constisnull {
        return 0.0;
    }

    /*
     * Grab the nullfrac for use below.  Note we allow use of nullfrac
     * regardless of security check.
     */
    if HeapTupleIsValid((*vardata).statsTuple) {
        let stats: Form_pg_statistic;

        stats = GETSTRUCT((*vardata).statsTuple) as Form_pg_statistic;
        /* the float4 is converted to double by the assignment */
        nullfrac = (*stats).stanullfrac as f64;
    }

    /*
     * If we matched the var to a unique index, DISTINCT or GROUP-BY clause,
     * assume there is exactly one match regardless of anything else.  (This
     * is slightly bogus, since the index or clause's equality operator might
     * be different from ours, but it's much more likely to be right than
     * ignoring the information.)
     */
    if (*vardata).isunique && !(*vardata).rel.is_null() && (*(*vardata).rel).tuples >= 1.0 {
        selec = 1.0 / (*(*vardata).rel).tuples;
    } else if HeapTupleIsValid((*vardata).statsTuple)
        && statistic_proc_security_check(vardata, {
            opfuncoid = get_opcode(oproid);
            opfuncoid
        })
    {
        /* filled in by get_attstatsslot */
        let mut sslot = MaybeUninit::<AttStatsSlot>::uninit();
        let mut match_: bool = false;
        let mut i: c_int;

        /*
         * Is the constant "=" to any of the column's most common values?
         * (Although the given operator may not really be "=", we will assume
         * that seeing whether it returns TRUE is an appropriate test.  If you
         * don't like this, maybe you shouldn't be using eqsel for your
         * operator...)
         */
        if get_attstatsslot(
            sslot.as_mut_ptr(),
            (*vardata).statsTuple,
            STATISTIC_KIND_MCV,
            InvalidOid,
            ATTSTATSSLOT_VALUES | ATTSTATSSLOT_NUMBERS,
        ) {
            LOCAL_FCINFO!(fcinfo, 2);
            /* filled in by fmgr_info */
            let mut eqproc = MaybeUninit::<FmgrInfo>::uninit();

            fmgr_info(opfuncoid, eqproc.as_mut_ptr());

            /*
             * Save a few cycles by setting up the fcinfo struct just once.
             * Using FunctionCallInvoke directly also avoids failure if the
             * eqproc returns NULL, though really equality functions should
             * never do that.
             */
            InitFunctionCallInfoData(
                fcinfo,
                eqproc.as_mut_ptr(),
                2 as c_short,
                collation,
                null_mut(),
                null_mut(),
            );
            (*fcinfo_arg(fcinfo, 0)).isnull = false;
            (*fcinfo_arg(fcinfo, 1)).isnull = false;
            /* be careful to apply operator right way 'round */
            if varonleft {
                (*fcinfo_arg(fcinfo, 1)).value = constval;
            } else {
                (*fcinfo_arg(fcinfo, 0)).value = constval;
            }

            i = 0;
            while i < (*sslot.as_ptr()).nvalues {
                let fresult: Datum;

                if varonleft {
                    (*fcinfo_arg(fcinfo, 0)).value = *(*sslot.as_ptr()).values.offset(i as isize);
                } else {
                    (*fcinfo_arg(fcinfo, 1)).value = *(*sslot.as_ptr()).values.offset(i as isize);
                }
                (*fcinfo).isnull = false;
                fresult = FunctionCallInvoke(fcinfo);
                if !(*fcinfo).isnull && DatumGetBool(fresult) {
                    match_ = true;
                    break;
                }
                i += 1;
            }
        } else {
            /* no most-common-value info available */
            i = 0; /* keep compiler quiet */
        }

        if match_ {
            /*
             * Constant is "=" to this common value.  We know selectivity
             * exactly (or as exactly as ANALYZE could calculate it, anyway).
             */
            selec = *(*sslot.as_ptr()).numbers.offset(i as isize) as f64;
        } else {
            /*
             * Comparison is against a constant that is neither NULL nor any
             * of the common values.  Its selectivity cannot be more than
             * this:
             */
            let mut sumcommon: f64 = 0.0;
            let otherdistinct: f64;

            i = 0;
            while i < (*sslot.as_ptr()).nnumbers {
                sumcommon += *(*sslot.as_ptr()).numbers.offset(i as isize) as f64;
                i += 1;
            }
            selec = 1.0 - sumcommon - nullfrac;
            CLAMP_PROBABILITY(&raw mut selec);

            /*
             * and in fact it's probably a good deal less. We approximate that
             * all the not-common values share this remaining fraction
             * equally, so we divide by the number of other distinct values.
             */
            otherdistinct = get_variable_numdistinct(vardata, &raw mut isdefault)
                - (*sslot.as_ptr()).nnumbers as f64;
            if otherdistinct > 1.0 {
                selec /= otherdistinct;
            }

            /*
             * Another cross-check: selectivity shouldn't be estimated as more
             * than the least common "most common value".
             */
            if (*sslot.as_ptr()).nnumbers > 0
                && selec
                    > *(*sslot.as_ptr())
                        .numbers
                        .offset(((*sslot.as_ptr()).nnumbers - 1) as isize)
                        as f64
            {
                selec = *(*sslot.as_ptr())
                    .numbers
                    .offset(((*sslot.as_ptr()).nnumbers - 1) as isize)
                    as f64;
            }
        }

        free_attstatsslot(sslot.as_mut_ptr());
    } else {
        /*
         * No ANALYZE stats available, so make a guess using estimated number
         * of distinct values and assuming they are equally common. (The guess
         * is unlikely to be very good, but we do know a few special cases.)
         */
        selec = 1.0 / get_variable_numdistinct(vardata, &raw mut isdefault);
    }

    /* now adjust if we wanted <> rather than = */
    if negate {
        selec = 1.0 - selec - nullfrac;
    }

    /* result should be in range, but make sure... */
    CLAMP_PROBABILITY(&raw mut selec);

    selec
}

/*
 * var_eq_non_const --- eqsel for var = something-other-than-const case
 *
 * This is exported so that some other estimation functions can use it.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)] /* oproid, collation, other and varonleft, as in the C */
pub unsafe extern "C" fn var_eq_non_const(
    vardata: *mut VariableStatData,
    oproid: Oid,
    collation: Oid,
    other: *mut Node,
    varonleft: bool,
    negate: bool,
) -> f64 {
    let mut selec: f64;
    let mut nullfrac: f64 = 0.0;
    /* set by get_variable_numdistinct */
    let mut isdefault: bool = false;

    /*
     * Grab the nullfrac for use below.
     */
    if HeapTupleIsValid((*vardata).statsTuple) {
        let stats: Form_pg_statistic;

        stats = GETSTRUCT((*vardata).statsTuple) as Form_pg_statistic;
        /* the float4 is converted to double by the assignment */
        nullfrac = (*stats).stanullfrac as f64;
    }

    /*
     * If we matched the var to a unique index, DISTINCT or GROUP-BY clause,
     * assume there is exactly one match regardless of anything else.  (This
     * is slightly bogus, since the index or clause's equality operator might
     * be different from ours, but it's much more likely to be right than
     * ignoring the information.)
     */
    if (*vardata).isunique && !(*vardata).rel.is_null() && (*(*vardata).rel).tuples >= 1.0 {
        selec = 1.0 / (*(*vardata).rel).tuples;
    } else if HeapTupleIsValid((*vardata).statsTuple) {
        let ndistinct: f64;
        /* filled in by get_attstatsslot */
        let mut sslot = MaybeUninit::<AttStatsSlot>::uninit();

        /*
         * Search is for a value that we do not know a priori, but we will
         * assume it is not NULL.  Estimate the selectivity as non-null
         * fraction divided by number of distinct values, so that we get a
         * result averaged over all possible values whether common or
         * uncommon.  (Essentially, we are assuming that the not-yet-known
         * comparison value is equally likely to be any of the possible
         * values, regardless of their frequency in the table.  Is that a good
         * idea?)
         */
        selec = 1.0 - nullfrac;
        ndistinct = get_variable_numdistinct(vardata, &raw mut isdefault);
        if ndistinct > 1.0 {
            selec /= ndistinct;
        }

        /*
         * Cross-check: selectivity should never be estimated as more than the
         * most common value's.
         */
        if get_attstatsslot(
            sslot.as_mut_ptr(),
            (*vardata).statsTuple,
            STATISTIC_KIND_MCV,
            InvalidOid,
            ATTSTATSSLOT_NUMBERS,
        ) {
            if (*sslot.as_ptr()).nnumbers > 0 && selec > *(*sslot.as_ptr()).numbers.offset(0) as f64
            {
                selec = *(*sslot.as_ptr()).numbers.offset(0) as f64;
            }
            free_attstatsslot(sslot.as_mut_ptr());
        }
    } else {
        /*
         * No ANALYZE stats available, so make a guess using estimated number
         * of distinct values and assuming they are equally common. (The guess
         * is unlikely to be very good, but we do know a few special cases.)
         */
        selec = 1.0 / get_variable_numdistinct(vardata, &raw mut isdefault);
    }

    /* now adjust if we wanted <> rather than = */
    if negate {
        selec = 1.0 - selec - nullfrac;
    }

    /* result should be in range, but make sure... */
    CLAMP_PROBABILITY(&raw mut selec);

    selec
}

/*
 *		neqsel			- Selectivity of "!=" for any data types.
 *
 * This routine is also used for some operators that are not "!="
 * but have comparable selectivity behavior.  See above comments
 * for eqsel().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn neqsel(fcinfo: FunctionCallInfo) -> Datum {
    Float8GetDatum(eqsel_internal(fcinfo, true) as float8)
}

/*
 *	scalarineqsel		- Selectivity of "<", "<=", ">", ">=" for scalars.
 *
 * This is the guts of scalarltsel/scalarlesel/scalargtsel/scalargesel.
 * The isgt and iseq flags distinguish which of the four cases apply.
 *
 * The caller has commuted the clause, if necessary, so that we can treat
 * the variable as being on the left.  The caller must also make sure that
 * the other side of the clause is a non-null Const, and dissect that into
 * a value and datatype.  (This definition simplifies some callers that
 * want to estimate against a computed value instead of a Const node.)
 *
 * This routine works for any datatype (or pair of datatypes) known to
 * convert_to_scalar().  If it is applied to some other datatype,
 * it will return an approximate estimate based on assuming that the constant
 * value falls in the middle of the bin identified by binary search.
 */
#[allow(clippy::too_many_arguments)]
unsafe fn scalarineqsel(
    root: *mut PlannerInfo,
    operator: Oid,
    isgt: bool,
    iseq: bool,
    collation: Oid,
    vardata: *mut VariableStatData,
    constval: Datum,
    consttype: Oid,
) -> f64 {
    let stats: Form_pg_statistic;
    /* filled in by fmgr_info */
    let mut opproc = MaybeUninit::<FmgrInfo>::uninit();
    let mcv_selec: f64;
    let hist_selec: f64;
    /* set by mcv_selectivity */
    let mut sumcommon: f64 = 0.0;
    let mut selec: f64;

    if !HeapTupleIsValid((*vardata).statsTuple) {
        /*
         * No stats are available.  Typically this means we have to fall back
         * on the default estimate; but if the variable is CTID then we can
         * make an estimate based on comparing the constant to the table size.
         */
        if !(*vardata).var.is_null()
            && IsA((*vardata).var, T_Var)
            && (*((*vardata).var as *mut Var)).varattno as c_int == SelfItemPointerAttributeNumber
            && consttype == TIDOID as Oid
        {
            let itemptr: ItemPointer;
            let mut block: f64;
            let mut density: f64;

            /*
             * If the relation's empty, we're going to include all of it.
             * (This is mostly to avoid divide-by-zero below.)
             */
            if (*(*vardata).rel).pages == 0 {
                return 1.0;
            }

            itemptr = DatumGetPointer(constval) as ItemPointer;
            block = ItemPointerGetBlockNumberNoCheck(itemptr) as f64;

            /*
             * Determine the average number of tuples per page (density).
             *
             * Since the last page will, on average, be only half full, we can
             * estimate it to have half as many tuples as earlier pages.  So
             * give it half the weight of a regular page.
             */
            density = (*(*vardata).rel).tuples / ((*(*vardata).rel).pages as f64 - 0.5);

            /* If target is the last page, use half the density. */
            if block >= (*(*vardata).rel).pages.wrapping_sub(1) as f64 {
                density *= 0.5;
            }

            /*
             * Using the average tuples per page, calculate how far into the
             * page the itemptr is likely to be and adjust block accordingly,
             * by adding that fraction of a whole block (but never more than a
             * whole block, no matter how high the itemptr's offset is).  Here
             * we are ignoring the possibility of dead-tuple line pointers,
             * which is fairly bogus, but we lack the info to do better.
             */
            if density > 0.0 {
                let offset: OffsetNumber = ItemPointerGetOffsetNumberNoCheck(itemptr);

                /* the uint16 offset is promoted to int, then converted to double */
                block += Min(offset as c_int as f64 / density, 1.0);
            }

            /*
             * Convert relative block number to selectivity.  Again, the last
             * page has only half weight.
             */
            selec = block / ((*(*vardata).rel).pages as f64 - 0.5);

            /*
             * The calculation so far gave us a selectivity for the "<=" case.
             * We'll have one fewer tuple for "<" and one additional tuple for
             * ">=", the latter of which we'll reverse the selectivity for
             * below, so we can simply subtract one tuple for both cases.  The
             * cases that need this adjustment can be identified by iseq being
             * equal to isgt.
             */
            if iseq == isgt && (*(*vardata).rel).tuples >= 1.0 {
                selec -= 1.0 / (*(*vardata).rel).tuples;
            }

            /* Finally, reverse the selectivity for the ">", ">=" cases. */
            if isgt {
                selec = 1.0 - selec;
            }

            CLAMP_PROBABILITY(&raw mut selec);
            return selec;
        }

        /* no stats available, so default result */
        return DEFAULT_INEQ_SEL;
    }
    stats = GETSTRUCT((*vardata).statsTuple) as Form_pg_statistic;

    fmgr_info(get_opcode(operator), opproc.as_mut_ptr());

    /*
     * If we have most-common-values info, add up the fractions of the MCV
     * entries that satisfy MCV OP CONST.  These fractions contribute directly
     * to the result selectivity.  Also add up the total fraction represented
     * by MCV entries.
     */
    mcv_selec = mcv_selectivity(
        vardata,
        opproc.as_mut_ptr(),
        collation,
        constval,
        true,
        &raw mut sumcommon,
    );

    /*
     * If there is a histogram, determine which bin the constant falls in, and
     * compute the resulting contribution to selectivity.
     */
    hist_selec = ineq_histogram_selectivity(
        root,
        vardata,
        operator,
        opproc.as_mut_ptr(),
        isgt,
        iseq,
        collation,
        constval,
        consttype,
    );

    /*
     * Now merge the results from the MCV and histogram calculations,
     * realizing that the histogram covers only the non-null values that are
     * not listed in MCV.
     */
    selec = 1.0 - (*stats).stanullfrac as f64 - sumcommon;

    if hist_selec >= 0.0 {
        selec *= hist_selec;
    } else {
        /*
         * If no histogram but there are values not accounted for by MCV,
         * arbitrarily assume half of them will match.
         */
        selec *= 0.5;
    }

    selec += mcv_selec;

    /* result should be in range, but make sure... */
    CLAMP_PROBABILITY(&raw mut selec);

    selec
}

/*
 *	mcv_selectivity			- Examine the MCV list for selectivity estimates
 *
 * Determine the fraction of the variable's MCV population that satisfies
 * the predicate (VAR OP CONST), or (CONST OP VAR) if !varonleft.  Also
 * compute the fraction of the total column population represented by the MCV
 * list.  This code will work for any boolean-returning predicate operator.
 *
 * The function result is the MCV selectivity, and the fraction of the
 * total population is returned into *sumcommonp.  Zeroes are returned
 * if there is no MCV list.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mcv_selectivity(
    vardata: *mut VariableStatData,
    opproc: *mut FmgrInfo,
    collation: Oid,
    constval: Datum,
    varonleft: bool,
    sumcommonp: *mut f64,
) -> f64 {
    let mut mcv_selec: f64;
    let mut sumcommon: f64;
    /* filled in by get_attstatsslot */
    let mut sslot = MaybeUninit::<AttStatsSlot>::uninit();
    let mut i: c_int;

    mcv_selec = 0.0;
    sumcommon = 0.0;

    if HeapTupleIsValid((*vardata).statsTuple)
        && statistic_proc_security_check(vardata, (*opproc).fn_oid)
        && get_attstatsslot(
            sslot.as_mut_ptr(),
            (*vardata).statsTuple,
            STATISTIC_KIND_MCV,
            InvalidOid,
            ATTSTATSSLOT_VALUES | ATTSTATSSLOT_NUMBERS,
        )
    {
        LOCAL_FCINFO!(fcinfo, 2);

        /*
         * We invoke the opproc "by hand" so that we won't fail on NULL
         * results.  Such cases won't arise for normal comparison functions,
         * but generic_restriction_selectivity could perhaps be used with
         * operators that can return NULL.  A small side benefit is to not
         * need to re-initialize the fcinfo struct from scratch each time.
         */
        InitFunctionCallInfoData(
            fcinfo,
            opproc,
            2 as c_short,
            collation,
            null_mut(),
            null_mut(),
        );
        (*fcinfo_arg(fcinfo, 0)).isnull = false;
        (*fcinfo_arg(fcinfo, 1)).isnull = false;
        /* be careful to apply operator right way 'round */
        if varonleft {
            (*fcinfo_arg(fcinfo, 1)).value = constval;
        } else {
            (*fcinfo_arg(fcinfo, 0)).value = constval;
        }

        i = 0;
        while i < (*sslot.as_ptr()).nvalues {
            let fresult: Datum;

            if varonleft {
                (*fcinfo_arg(fcinfo, 0)).value = *(*sslot.as_ptr()).values.offset(i as isize);
            } else {
                (*fcinfo_arg(fcinfo, 1)).value = *(*sslot.as_ptr()).values.offset(i as isize);
            }
            (*fcinfo).isnull = false;
            fresult = FunctionCallInvoke(fcinfo);
            if !(*fcinfo).isnull && DatumGetBool(fresult) {
                mcv_selec += *(*sslot.as_ptr()).numbers.offset(i as isize) as f64;
            }
            sumcommon += *(*sslot.as_ptr()).numbers.offset(i as isize) as f64;
            i += 1;
        }
        free_attstatsslot(sslot.as_mut_ptr());
    }

    *sumcommonp = sumcommon;
    mcv_selec
}

/*
 *	histogram_selectivity	- Examine the histogram for selectivity estimates
 *
 * Determine the fraction of the variable's histogram entries that satisfy
 * the predicate (VAR OP CONST), or (CONST OP VAR) if !varonleft.
 *
 * This code will work for any boolean-returning predicate operator, whether
 * or not it has anything to do with the histogram sort operator.  We are
 * essentially using the histogram just as a representative sample.  However,
 * small histograms are unlikely to be all that representative, so the caller
 * should be prepared to fall back on some other estimation approach when the
 * histogram is missing or very small.  It may also be prudent to combine this
 * approach with another one when the histogram is small.
 *
 * If the actual histogram size is not at least min_hist_size, we won't bother
 * to do the calculation at all.  Also, if the n_skip parameter is > 0, we
 * ignore the first and last n_skip histogram elements, on the grounds that
 * they are outliers and hence not very representative.  Typical values for
 * these parameters are 10 and 1.
 *
 * The function result is the selectivity, or -1 if there is no histogram
 * or it's smaller than min_hist_size.
 *
 * The output parameter *hist_size receives the actual histogram size,
 * or zero if no histogram.  Callers may use this number to decide how
 * much faith to put in the function result.
 *
 * Note that the result disregards both the most-common-values (if any) and
 * null entries.  The caller is expected to combine this result with
 * statistics for those portions of the column population.  It may also be
 * prudent to clamp the result range, ie, disbelieve exact 0 or 1 outputs.
 */
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn histogram_selectivity(
    vardata: *mut VariableStatData,
    opproc: *mut FmgrInfo,
    collation: Oid,
    constval: Datum,
    varonleft: bool,
    min_hist_size: c_int,
    n_skip: c_int,
    hist_size: *mut c_int,
) -> f64 {
    let result: f64;
    /* filled in by get_attstatsslot */
    let mut sslot = MaybeUninit::<AttStatsSlot>::uninit();

    /* check sanity of parameters */
    Assert!(n_skip >= 0);
    Assert!(min_hist_size > 2 * n_skip);

    if HeapTupleIsValid((*vardata).statsTuple)
        && statistic_proc_security_check(vardata, (*opproc).fn_oid)
        && get_attstatsslot(
            sslot.as_mut_ptr(),
            (*vardata).statsTuple,
            STATISTIC_KIND_HISTOGRAM,
            InvalidOid,
            ATTSTATSSLOT_VALUES,
        )
    {
        *hist_size = (*sslot.as_ptr()).nvalues;
        if (*sslot.as_ptr()).nvalues >= min_hist_size {
            LOCAL_FCINFO!(fcinfo, 2);
            let mut nmatch: c_int = 0;
            let mut i: c_int;

            /*
             * We invoke the opproc "by hand" so that we won't fail on NULL
             * results.  Such cases won't arise for normal comparison
             * functions, but generic_restriction_selectivity could perhaps be
             * used with operators that can return NULL.  A small side benefit
             * is to not need to re-initialize the fcinfo struct from scratch
             * each time.
             */
            InitFunctionCallInfoData(
                fcinfo,
                opproc,
                2 as c_short,
                collation,
                null_mut(),
                null_mut(),
            );
            (*fcinfo_arg(fcinfo, 0)).isnull = false;
            (*fcinfo_arg(fcinfo, 1)).isnull = false;
            /* be careful to apply operator right way 'round */
            if varonleft {
                (*fcinfo_arg(fcinfo, 1)).value = constval;
            } else {
                (*fcinfo_arg(fcinfo, 0)).value = constval;
            }

            i = n_skip;
            while i < (*sslot.as_ptr()).nvalues - n_skip {
                let fresult: Datum;

                if varonleft {
                    (*fcinfo_arg(fcinfo, 0)).value = *(*sslot.as_ptr()).values.offset(i as isize);
                } else {
                    (*fcinfo_arg(fcinfo, 1)).value = *(*sslot.as_ptr()).values.offset(i as isize);
                }
                (*fcinfo).isnull = false;
                fresult = FunctionCallInvoke(fcinfo);
                if !(*fcinfo).isnull && DatumGetBool(fresult) {
                    nmatch += 1;
                }
                i += 1;
            }
            result = (nmatch as f64) / (((*sslot.as_ptr()).nvalues - 2 * n_skip) as f64);
        } else {
            result = -1.0;
        }
        free_attstatsslot(sslot.as_mut_ptr());
    } else {
        *hist_size = 0;
        result = -1.0;
    }

    result
}

/*
 *	generic_restriction_selectivity		- Selectivity for almost anything
 *
 * This function estimates selectivity for operators that we don't have any
 * special knowledge about, but are on data types that we collect standard
 * MCV and/or histogram statistics for.  (Additional assumptions are that
 * the operator is strict and immutable, or at least stable.)
 *
 * If we have "VAR OP CONST" or "CONST OP VAR", selectivity is estimated by
 * applying the operator to each element of the column's MCV and/or histogram
 * stats, and merging the results using the assumption that the histogram is
 * a reasonable random sample of the column's non-MCV population.  Note that
 * if the operator's semantics are related to the histogram ordering, this
 * might not be such a great assumption; other functions such as
 * scalarineqsel() are probably a better match in such cases.
 *
 * Otherwise, fall back to the default selectivity provided by the caller.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn generic_restriction_selectivity(
    root: *mut PlannerInfo,
    oproid: Oid,
    collation: Oid,
    args: *mut List,
    varRelid: c_int,
    default_selectivity: f64,
) -> f64 {
    let mut selec: f64;
    /* filled in by get_restriction_variable */
    let mut vardata = MaybeUninit::<VariableStatData>::uninit();
    let mut other: *mut Node = null_mut();
    let mut varonleft: bool = false;

    /*
     * If expression is not variable OP something or something OP variable,
     * then punt and return the default estimate.
     */
    if !get_restriction_variable(
        root,
        args,
        varRelid,
        vardata.as_mut_ptr(),
        &raw mut other,
        &raw mut varonleft,
    ) {
        return default_selectivity;
    }

    /*
     * If the something is a NULL constant, assume operator is strict and
     * return zero, ie, operator will never return TRUE.
     */
    if IsA(other, T_Const) && (*(other as *mut Const)).constisnull {
        ReleaseVariableStats(vardata.as_mut_ptr());
        return 0.0;
    }

    if IsA(other, T_Const) {
        /* Variable is being compared to a known non-null constant */
        let constval: Datum = (*(other as *mut Const)).constvalue;
        /* filled in by fmgr_info */
        let mut opproc = MaybeUninit::<FmgrInfo>::uninit();
        /* set by mcv_selectivity */
        let mut mcvsum: f64 = 0.0;
        let mcvsel: f64;
        let nullfrac: f64;
        /* set by histogram_selectivity */
        let mut hist_size: c_int = 0;

        fmgr_info(get_opcode(oproid), opproc.as_mut_ptr());

        /*
         * Calculate the selectivity for the column's most common values.
         */
        mcvsel = mcv_selectivity(
            vardata.as_mut_ptr(),
            opproc.as_mut_ptr(),
            collation,
            constval,
            varonleft,
            &raw mut mcvsum,
        );

        /*
         * If the histogram is large enough, see what fraction of it matches
         * the query, and assume that's representative of the non-MCV
         * population.  Otherwise use the default selectivity for the non-MCV
         * population.
         */
        selec = histogram_selectivity(
            vardata.as_mut_ptr(),
            opproc.as_mut_ptr(),
            collation,
            constval,
            varonleft,
            10,
            1,
            &raw mut hist_size,
        );
        if selec < 0.0 {
            /* Nope, fall back on default */
            selec = default_selectivity;
        } else if hist_size < 100 {
            /*
             * For histogram sizes from 10 to 100, we combine the histogram
             * and default selectivities, putting increasingly more trust in
             * the histogram for larger sizes.
             */
            let hist_weight: f64 = hist_size as f64 / 100.0;

            selec = selec * hist_weight + default_selectivity * (1.0 - hist_weight);
        }

        /* In any case, don't believe extremely small or large estimates. */
        #[allow(clippy::manual_clamp)]
        if selec < 0.0001 {
            selec = 0.0001;
        } else if selec > 0.9999 {
            selec = 0.9999;
        }

        /* Don't forget to account for nulls. */
        if HeapTupleIsValid((*vardata.as_ptr()).statsTuple) {
            /* the float4 is converted to double by the assignment */
            nullfrac = (*(GETSTRUCT((*vardata.as_ptr()).statsTuple) as Form_pg_statistic))
                .stanullfrac as f64;
        } else {
            nullfrac = 0.0;
        }

        /*
         * Now merge the results from the MCV and histogram calculations,
         * realizing that the histogram covers only the non-null values that
         * are not listed in MCV.
         */
        selec *= 1.0 - nullfrac - mcvsum;
        selec += mcvsel;
    } else {
        /* Comparison value is not constant, so we can't do anything */
        selec = default_selectivity;
    }

    ReleaseVariableStats(vardata.as_mut_ptr());

    /* result should be in range, but make sure... */
    CLAMP_PROBABILITY(&raw mut selec);

    selec
}

/*
 *	ineq_histogram_selectivity	- Examine the histogram for scalarineqsel
 *
 * Determine the fraction of the variable's histogram population that
 * satisfies the inequality condition, ie, VAR < (or <=, >, >=) CONST.
 * The isgt and iseq flags distinguish which of the four cases apply.
 *
 * While opproc could be looked up from the operator OID, common callers
 * also need to call it separately, so we make the caller pass both.
 *
 * Returns -1 if there is no histogram (valid results will always be >= 0).
 *
 * Note that the result disregards both the most-common-values (if any) and
 * null entries.  The caller is expected to combine this result with
 * statistics for those portions of the column population.
 *
 * This is exported so that some other estimation functions can use it.
 */
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn ineq_histogram_selectivity(
    root: *mut PlannerInfo,
    vardata: *mut VariableStatData,
    opoid: Oid,
    opproc: *mut FmgrInfo,
    isgt: bool,
    iseq: bool,
    collation: Oid,
    constval: Datum,
    consttype: Oid,
) -> f64 {
    let mut hist_selec: f64;
    /* filled in by get_attstatsslot */
    let mut sslot = MaybeUninit::<AttStatsSlot>::uninit();

    hist_selec = -1.0;

    /*
     * Someday, ANALYZE might store more than one histogram per rel/att,
     * corresponding to more than one possible sort ordering defined for the
     * column type.  Right now, we know there is only one, so just grab it and
     * see if it matches the query.
     *
     * Note that we can't use opoid as search argument; the staop appearing in
     * pg_statistic will be for the relevant '<' operator, but what we have
     * might be some other inequality operator such as '>='.  (Even if opoid
     * is a '<' operator, it could be cross-type.)  Hence we must use
     * comparison_ops_are_compatible() to see if the operators match.
     */
    if HeapTupleIsValid((*vardata).statsTuple)
        && statistic_proc_security_check(vardata, (*opproc).fn_oid)
        && get_attstatsslot(
            sslot.as_mut_ptr(),
            (*vardata).statsTuple,
            STATISTIC_KIND_HISTOGRAM,
            InvalidOid,
            ATTSTATSSLOT_VALUES,
        )
    {
        let sslot: *mut AttStatsSlot = sslot.as_mut_ptr();

        if (*sslot).nvalues > 1
            && (*sslot).stacoll == collation
            && comparison_ops_are_compatible((*sslot).staop, opoid)
        {
            /*
             * Use binary search to find the desired location, namely the
             * right end of the histogram bin containing the comparison value,
             * which is the leftmost entry for which the comparison operator
             * succeeds (if isgt) or fails (if !isgt).
             *
             * In this loop, we pay no attention to whether the operator iseq
             * or not; that detail will be mopped up below.  (We cannot tell,
             * anyway, whether the operator thinks the values are equal.)
             *
             * If the binary search accesses the first or last histogram
             * entry, we try to replace that endpoint with the true column min
             * or max as found by get_actual_variable_range().  This
             * ameliorates misestimates when the min or max is moving as a
             * result of changes since the last ANALYZE.  Note that this could
             * result in effectively including MCVs into the histogram that
             * weren't there before, but we don't try to correct for that.
             */
            let mut histfrac: f64;
            let mut lobound: c_int = 0; /* first possible slot to search */
            let mut hibound: c_int = (*sslot).nvalues; /* last+1 slot to search */
            let mut have_end: bool = false;

            /*
             * If there are only two histogram entries, we'll want up-to-date
             * values for both.  (If there are more than two, we need at most
             * one of them to be updated, so we deal with that within the
             * loop.)
             */
            if (*sslot).nvalues == 2 {
                have_end = get_actual_variable_range(
                    root,
                    vardata,
                    (*sslot).staop,
                    collation,
                    (*sslot).values.offset(0),
                    (*sslot).values.offset(1),
                );
            }

            while lobound < hibound {
                let probe: c_int = (lobound + hibound) / 2;
                let mut ltcmp: bool;

                /*
                 * If we find ourselves about to compare to the first or last
                 * histogram entry, first try to replace it with the actual
                 * current min or max (unless we already did so above).
                 */
                if probe == 0 && (*sslot).nvalues > 2 {
                    have_end = get_actual_variable_range(
                        root,
                        vardata,
                        (*sslot).staop,
                        collation,
                        (*sslot).values.offset(0),
                        null_mut(),
                    );
                } else if probe == (*sslot).nvalues - 1 && (*sslot).nvalues > 2 {
                    have_end = get_actual_variable_range(
                        root,
                        vardata,
                        (*sslot).staop,
                        collation,
                        null_mut(),
                        (*sslot).values.offset(probe as isize),
                    );
                }

                ltcmp = DatumGetBool(FunctionCall2Coll(
                    opproc,
                    collation,
                    *(*sslot).values.offset(probe as isize),
                    constval,
                ));
                if isgt {
                    ltcmp = !ltcmp;
                }
                if ltcmp {
                    lobound = probe + 1;
                } else {
                    hibound = probe;
                }
            }

            if lobound <= 0 {
                /*
                 * Constant is below lower histogram boundary.  More
                 * precisely, we have found that no entry in the histogram
                 * satisfies the inequality clause (if !isgt) or they all do
                 * (if isgt).  We estimate that that's true of the entire
                 * table, so set histfrac to 0.0 (which we'll flip to 1.0
                 * below, if isgt).
                 */
                histfrac = 0.0;
            } else if lobound >= (*sslot).nvalues {
                /*
                 * Inverse case: constant is above upper histogram boundary.
                 */
                histfrac = 1.0;
            } else {
                /* We have values[i-1] <= constant <= values[i]. */
                let i: c_int = lobound;
                let mut eq_selec: f64 = 0.0;
                /* set by convert_to_scalar */
                let mut val: f64 = 0.0;
                let mut high: f64 = 0.0;
                let mut low: f64 = 0.0;
                let mut binfrac: f64;

                /*
                 * In the cases where we'll need it below, obtain an estimate
                 * of the selectivity of "x = constval".  We use a calculation
                 * similar to what var_eq_const() does for a non-MCV constant,
                 * ie, estimate that all distinct non-MCV values occur equally
                 * often.  But multiplication by "1.0 - sumcommon - nullfrac"
                 * will be done by our caller, so we shouldn't do that here.
                 * Therefore we can't try to clamp the estimate by reference
                 * to the least common MCV; the result would be too small.
                 *
                 * Note: since this is effectively assuming that constval
                 * isn't an MCV, it's logically dubious if constval in fact is
                 * one.  But we have to apply *some* correction for equality,
                 * and anyway we cannot tell if constval is an MCV, since we
                 * don't have a suitable equality operator at hand.
                 */
                if i == 1 || isgt == iseq {
                    let mut otherdistinct: f64;
                    /* set by get_variable_numdistinct */
                    let mut isdefault: bool = false;
                    /* filled in by get_attstatsslot */
                    let mut mcvslot = MaybeUninit::<AttStatsSlot>::uninit();

                    /* Get estimated number of distinct values */
                    otherdistinct = get_variable_numdistinct(vardata, &raw mut isdefault);

                    /* Subtract off the number of known MCVs */
                    if get_attstatsslot(
                        mcvslot.as_mut_ptr(),
                        (*vardata).statsTuple,
                        STATISTIC_KIND_MCV,
                        InvalidOid,
                        ATTSTATSSLOT_NUMBERS,
                    ) {
                        otherdistinct -= (*mcvslot.as_ptr()).nnumbers as f64;
                        free_attstatsslot(mcvslot.as_mut_ptr());
                    }

                    /* If result doesn't seem sane, leave eq_selec at 0 */
                    if otherdistinct > 1.0 {
                        eq_selec = 1.0 / otherdistinct;
                    }
                }

                /*
                 * Convert the constant and the two nearest bin boundary
                 * values to a uniform comparison scale, and do a linear
                 * interpolation within this bin.
                 */
                if convert_to_scalar(
                    constval,
                    consttype,
                    collation,
                    &raw mut val,
                    *(*sslot).values.offset((i - 1) as isize),
                    *(*sslot).values.offset(i as isize),
                    (*vardata).vartype,
                    &raw mut low,
                    &raw mut high,
                ) {
                    if high <= low {
                        /* cope if bin boundaries appear identical */
                        binfrac = 0.5;
                    } else if val <= low {
                        binfrac = 0.0;
                    } else if val >= high {
                        binfrac = 1.0;
                    } else {
                        binfrac = (val - low) / (high - low);

                        /*
                         * Watch out for the possibility that we got a NaN or
                         * Infinity from the division.  This can happen
                         * despite the previous checks, if for example "low"
                         * is -Infinity.
                         */
                        if isnan(binfrac) != 0 || binfrac < 0.0 || binfrac > 1.0 {
                            binfrac = 0.5;
                        }
                    }
                } else {
                    /*
                     * Ideally we'd produce an error here, on the grounds that
                     * the given operator shouldn't have scalarXXsel
                     * registered as its selectivity func unless we can deal
                     * with its operand types.  But currently, all manner of
                     * stuff is invoking scalarXXsel, so give a default
                     * estimate until that can be fixed.
                     */
                    binfrac = 0.5;
                }

                /*
                 * Now, compute the overall selectivity across the values
                 * represented by the histogram.  We have i-1 full bins and
                 * binfrac partial bin below the constant.
                 */
                histfrac = (i - 1) as f64 + binfrac;
                histfrac /= ((*sslot).nvalues - 1) as f64;

                /*
                 * At this point, histfrac is an estimate of the fraction of
                 * the population represented by the histogram that satisfies
                 * "x <= constval".  Somewhat remarkably, this statement is
                 * true regardless of which operator we were doing the probes
                 * with, so long as convert_to_scalar() delivers reasonable
                 * results.  If the probe constant is equal to some histogram
                 * entry, we would have considered the bin to the left of that
                 * entry if probing with "<" or ">=", or the bin to the right
                 * if probing with "<=" or ">"; but binfrac would have come
                 * out as 1.0 in the first case and 0.0 in the second, leading
                 * to the same histfrac in either case.  For probe constants
                 * between histogram entries, we find the same bin and get the
                 * same estimate with any operator.
                 *
                 * The fact that the estimate corresponds to "x <= constval"
                 * and not "x < constval" is because of the way that ANALYZE
                 * constructs the histogram: each entry is, effectively, the
                 * rightmost value in its sample bucket.  So selectivity
                 * values that are exact multiples of 1/(histogram_size-1)
                 * should be understood as estimates including a histogram
                 * entry plus everything to its left.
                 *
                 * However, that breaks down for the first histogram entry,
                 * which necessarily is the leftmost value in its sample
                 * bucket.  That means the first histogram bin is slightly
                 * narrower than the rest, by an amount equal to eq_selec.
                 * Another way to say that is that we want "x <= leftmost" to
                 * be estimated as eq_selec not zero.  So, if we're dealing
                 * with the first bin (i==1), rescale to make that true while
                 * adjusting the rest of that bin linearly.
                 */
                if i == 1 {
                    histfrac += eq_selec * (1.0 - binfrac);
                }

                /*
                 * "x <= constval" is good if we want an estimate for "<=" or
                 * ">", but if we are estimating for "<" or ">=", we now need
                 * to decrease the estimate by eq_selec.
                 */
                if isgt == iseq {
                    histfrac -= eq_selec;
                }
            }

            /*
             * Now the estimate is finished for "<" and "<=" cases.  If we are
             * estimating for ">" or ">=", flip it.
             */
            hist_selec = if isgt { 1.0 - histfrac } else { histfrac };

            /*
             * The histogram boundaries are only approximate to begin with,
             * and may well be out of date anyway.  Therefore, don't believe
             * extremely small or large selectivity estimates --- unless we
             * got actual current endpoint values from the table, in which
             * case just do the usual sanity clamp.  Somewhat arbitrarily, we
             * set the cutoff for other cases at a hundredth of the histogram
             * resolution.
             */
            if have_end {
                CLAMP_PROBABILITY(&raw mut hist_selec);
            } else {
                let cutoff: f64 = 0.01 / ((*sslot).nvalues - 1) as f64;

                #[allow(clippy::manual_clamp)]
                if hist_selec < cutoff {
                    hist_selec = cutoff;
                } else if hist_selec > 1.0 - cutoff {
                    hist_selec = 1.0 - cutoff;
                }
            }
        } else if (*sslot).nvalues > 1 {
            /*
             * If we get here, we have a histogram but it's not sorted the way
             * we want.  Do a brute-force search to see how many of the
             * entries satisfy the comparison condition, and take that
             * fraction as our estimate.  (This is identical to the inner loop
             * of histogram_selectivity; maybe share code?)
             */
            LOCAL_FCINFO!(fcinfo, 2);
            let mut nmatch: c_int = 0;

            InitFunctionCallInfoData(
                fcinfo,
                opproc,
                2 as c_short,
                collation,
                null_mut(),
                null_mut(),
            );
            (*fcinfo_arg(fcinfo, 0)).isnull = false;
            (*fcinfo_arg(fcinfo, 1)).isnull = false;
            (*fcinfo_arg(fcinfo, 1)).value = constval;
            let mut i: c_int = 0;
            while i < (*sslot).nvalues {
                let fresult: Datum;

                (*fcinfo_arg(fcinfo, 0)).value = *(*sslot).values.offset(i as isize);
                (*fcinfo).isnull = false;
                fresult = FunctionCallInvoke(fcinfo);
                if !(*fcinfo).isnull && DatumGetBool(fresult) {
                    nmatch += 1;
                }
                i += 1;
            }
            hist_selec = (nmatch as f64) / ((*sslot).nvalues as f64);

            /*
             * As above, clamp to a hundredth of the histogram resolution.
             * This case is surely even less trustworthy than the normal one,
             * so we shouldn't believe exact 0 or 1 selectivity.  (Maybe the
             * clamp should be more restrictive in this case?)
             */
            {
                let cutoff: f64 = 0.01 / ((*sslot).nvalues - 1) as f64;

                #[allow(clippy::manual_clamp)]
                if hist_selec < cutoff {
                    hist_selec = cutoff;
                } else if hist_selec > 1.0 - cutoff {
                    hist_selec = 1.0 - cutoff;
                }
            }
        }

        free_attstatsslot(sslot);
    }

    hist_selec
}

/*
 * Common wrapper function for the selectivity estimators that simply
 * invoke scalarineqsel().
 */
unsafe fn scalarineqsel_wrapper(fcinfo: FunctionCallInfo, mut isgt: bool, iseq: bool) -> Datum {
    let root: *mut PlannerInfo = PG_GETARG_POINTER(fcinfo, 0) as *mut PlannerInfo;
    let mut operator: Oid = PG_GETARG_OID(fcinfo, 1);
    let args: *mut List = PG_GETARG_POINTER(fcinfo, 2) as *mut List;
    let varRelid: c_int = PG_GETARG_INT32(fcinfo, 3);
    let collation: Oid = PG_GET_COLLATION(fcinfo);
    /* filled in by get_restriction_variable */
    let mut vardata = MaybeUninit::<VariableStatData>::uninit();
    let mut other: *mut Node = null_mut();
    let mut varonleft: bool = false;
    let constval: Datum;
    let consttype: Oid;
    let selec: f64;

    /*
     * If expression is not variable op something or something op variable,
     * then punt and return a default estimate.
     */
    if !get_restriction_variable(
        root,
        args,
        varRelid,
        vardata.as_mut_ptr(),
        &raw mut other,
        &raw mut varonleft,
    ) {
        return Float8GetDatum(DEFAULT_INEQ_SEL);
    }

    /*
     * Can't do anything useful if the something is not a constant, either.
     */
    if !IsA(other, T_Const) {
        ReleaseVariableStats(vardata.as_mut_ptr());
        return Float8GetDatum(DEFAULT_INEQ_SEL);
    }

    /*
     * If the constant is NULL, assume operator is strict and return zero, ie,
     * operator will never return TRUE.
     */
    if (*(other as *mut Const)).constisnull {
        ReleaseVariableStats(vardata.as_mut_ptr());
        return Float8GetDatum(0.0);
    }
    constval = (*(other as *mut Const)).constvalue;
    consttype = (*(other as *mut Const)).consttype;

    /*
     * Force the var to be on the left to simplify logic in scalarineqsel.
     */
    if !varonleft {
        operator = get_commutator(operator);
        if operator == 0 {
            /* Use default selectivity (should we raise an error instead?) */
            ReleaseVariableStats(vardata.as_mut_ptr());
            return Float8GetDatum(DEFAULT_INEQ_SEL);
        }
        isgt = !isgt;
    }

    /* The rest of the work is done by scalarineqsel(). */
    selec = scalarineqsel(
        root,
        operator,
        isgt,
        iseq,
        collation,
        vardata.as_mut_ptr(),
        constval,
        consttype,
    );

    ReleaseVariableStats(vardata.as_mut_ptr());

    Float8GetDatum(selec as float8)
}

/*
 *		scalarltsel		- Selectivity of "<" for scalars.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn scalarltsel(fcinfo: FunctionCallInfo) -> Datum {
    scalarineqsel_wrapper(fcinfo, false, false)
}

/*
 *		scalarlesel		- Selectivity of "<=" for scalars.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn scalarlesel(fcinfo: FunctionCallInfo) -> Datum {
    scalarineqsel_wrapper(fcinfo, false, true)
}

/*
 *		scalargtsel		- Selectivity of ">" for scalars.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn scalargtsel(fcinfo: FunctionCallInfo) -> Datum {
    scalarineqsel_wrapper(fcinfo, true, false)
}

/*
 *		scalargesel		- Selectivity of ">=" for scalars.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn scalargesel(fcinfo: FunctionCallInfo) -> Datum {
    scalarineqsel_wrapper(fcinfo, true, true)
}

/*
 *		boolvarsel		- Selectivity of Boolean variable.
 *
 * This can actually be called on any boolean-valued expression.  If it
 * involves only Vars of the specified relation, and if there are statistics
 * about the Var or expression (the latter is possible if it's indexed) then
 * we'll produce a real estimate; otherwise it's just a default.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn boolvarsel(
    root: *mut PlannerInfo,
    arg: *mut Node,
    varRelid: c_int,
) -> Selectivity {
    /* filled in by examine_variable */
    let mut vardata = MaybeUninit::<VariableStatData>::uninit();
    let selec: f64;

    examine_variable(root, arg, varRelid, vardata.as_mut_ptr());
    if HeapTupleIsValid((*vardata.as_ptr()).statsTuple) {
        /*
         * A boolean variable V is equivalent to the clause V = 't', so we
         * compute the selectivity as if that is what we have.
         */
        selec = var_eq_const(
            vardata.as_mut_ptr(),
            BooleanEqualOperator as Oid,
            InvalidOid,
            BoolGetDatum(true),
            false,
            true,
            false,
        );
    } else if is_funcclause(arg) {
        /*
         * If we have no stats and it's a function call, estimate 0.3333333.
         * This seems a pretty unprincipled choice, but Postgres has been
         * using that estimate for function calls since 1992.  The hoariness
         * of this behavior suggests that we should not be in too much hurry
         * to use another value.
         */
        selec = 0.3333333;
    } else {
        /* Otherwise, the default estimate is 0.5 */
        selec = 0.5;
    }
    ReleaseVariableStats(vardata.as_mut_ptr());
    selec
}

/*
 *		booltestsel		- Selectivity of BooleanTest Node.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn booltestsel(
    root: *mut PlannerInfo,
    booltesttype: BoolTestType,
    arg: *mut Node,
    varRelid: c_int,
    jointype: JoinType,
    sjinfo: *mut SpecialJoinInfo,
) -> Selectivity {
    pg_func!(booltestsel);
    /* filled in by examine_variable */
    let mut vardata = MaybeUninit::<VariableStatData>::uninit();
    let mut selec: f64;

    examine_variable(root, arg, varRelid, vardata.as_mut_ptr());

    if HeapTupleIsValid((*vardata.as_ptr()).statsTuple) {
        let stats: Form_pg_statistic;
        let freq_null: f64;
        /* filled in by get_attstatsslot */
        let mut sslot = MaybeUninit::<AttStatsSlot>::uninit();

        stats = GETSTRUCT((*vardata.as_ptr()).statsTuple) as Form_pg_statistic;
        /* the float4 is converted to double by the assignment */
        freq_null = (*stats).stanullfrac as f64;

        if get_attstatsslot(
            sslot.as_mut_ptr(),
            (*vardata.as_ptr()).statsTuple,
            STATISTIC_KIND_MCV,
            InvalidOid,
            ATTSTATSSLOT_VALUES | ATTSTATSSLOT_NUMBERS,
        ) && (*sslot.as_ptr()).nnumbers > 0
        {
            let freq_true: f64;
            let freq_false: f64;

            /*
             * Get first MCV frequency and derive frequency for true.
             */
            if DatumGetBool(*(*sslot.as_ptr()).values.offset(0)) {
                freq_true = *(*sslot.as_ptr()).numbers.offset(0) as f64;
            } else {
                freq_true = 1.0 - *(*sslot.as_ptr()).numbers.offset(0) as f64 - freq_null;
            }

            /*
             * Next derive frequency for false. Then use these as appropriate
             * to derive frequency for each case.
             */
            freq_false = 1.0 - freq_true - freq_null;

            match booltesttype {
                IS_UNKNOWN => {
                    /* select only NULL values */
                    selec = freq_null;
                }
                IS_NOT_UNKNOWN => {
                    /* select non-NULL values */
                    selec = 1.0 - freq_null;
                }
                IS_TRUE => {
                    /* select only TRUE values */
                    selec = freq_true;
                }
                IS_NOT_TRUE => {
                    /* select non-TRUE values */
                    selec = 1.0 - freq_true;
                }
                IS_FALSE => {
                    /* select only FALSE values */
                    selec = freq_false;
                }
                IS_NOT_FALSE => {
                    /* select non-FALSE values */
                    selec = 1.0 - freq_false;
                }
                _ => {
                    elog!(
                        ERROR,
                        "unrecognized booltesttype: %d",
                        booltesttype as c_int
                    );
                    /* selec = 0.0; -- keep compiler quiet: elog(ERROR) does not return */
                }
            }

            free_attstatsslot(sslot.as_mut_ptr());
        } else {
            /*
             * No most-common-value info available. Still have null fraction
             * information, so use it for IS [NOT] UNKNOWN. Otherwise adjust
             * for null fraction and assume a 50-50 split of TRUE and FALSE.
             */
            match booltesttype {
                IS_UNKNOWN => {
                    /* select only NULL values */
                    selec = freq_null;
                }
                IS_NOT_UNKNOWN => {
                    /* select non-NULL values */
                    selec = 1.0 - freq_null;
                }
                IS_TRUE | IS_FALSE => {
                    /* Assume we select half of the non-NULL values */
                    selec = (1.0 - freq_null) / 2.0;
                }
                IS_NOT_TRUE | IS_NOT_FALSE => {
                    /* Assume we select NULLs plus half of the non-NULLs */
                    /* equiv. to freq_null + (1.0 - freq_null) / 2.0 */
                    selec = (freq_null + 1.0) / 2.0;
                }
                _ => {
                    elog!(
                        ERROR,
                        "unrecognized booltesttype: %d",
                        booltesttype as c_int
                    );
                    /* selec = 0.0; -- keep compiler quiet: elog(ERROR) does not return */
                }
            }
        }
    } else {
        /*
         * If we can't get variable statistics for the argument, perhaps
         * clause_selectivity can do something with it.  We ignore the
         * possibility of a NULL value when using clause_selectivity, and just
         * assume the value is either TRUE or FALSE.
         */
        match booltesttype {
            IS_UNKNOWN => {
                selec = DEFAULT_UNK_SEL;
            }
            IS_NOT_UNKNOWN => {
                selec = DEFAULT_NOT_UNK_SEL;
            }
            IS_TRUE | IS_NOT_FALSE => {
                /* (double) of a Selectivity, which is already a double */
                selec = clause_selectivity(root, arg, varRelid, jointype, sjinfo);
            }
            IS_FALSE | IS_NOT_TRUE => {
                /* (double) of a Selectivity, which is already a double */
                selec = 1.0 - clause_selectivity(root, arg, varRelid, jointype, sjinfo);
            }
            _ => {
                elog!(
                    ERROR,
                    "unrecognized booltesttype: %d",
                    booltesttype as c_int
                );
                /* selec = 0.0; -- keep compiler quiet: elog(ERROR) does not return */
            }
        }
    }

    ReleaseVariableStats(vardata.as_mut_ptr());

    /* result should be in range, but make sure... */
    CLAMP_PROBABILITY(&raw mut selec);

    selec as Selectivity
}

/*
 *		nulltestsel		- Selectivity of NullTest Node.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)] /* jointype and sjinfo, as in the C */
pub unsafe extern "C" fn nulltestsel(
    root: *mut PlannerInfo,
    nulltesttype: NullTestType,
    arg: *mut Node,
    varRelid: c_int,
    jointype: JoinType,
    sjinfo: *mut SpecialJoinInfo,
) -> Selectivity {
    pg_func!(nulltestsel);
    /* filled in by examine_variable */
    let mut vardata = MaybeUninit::<VariableStatData>::uninit();
    let mut selec: f64;

    examine_variable(root, arg, varRelid, vardata.as_mut_ptr());

    if HeapTupleIsValid((*vardata.as_ptr()).statsTuple) {
        let stats: Form_pg_statistic;
        let freq_null: f64;

        stats = GETSTRUCT((*vardata.as_ptr()).statsTuple) as Form_pg_statistic;
        /* the float4 is converted to double by the assignment */
        freq_null = (*stats).stanullfrac as f64;

        match nulltesttype {
            IS_NULL => {
                /*
                 * Use freq_null directly.
                 */
                selec = freq_null;
            }
            IS_NOT_NULL => {
                /*
                 * Select not unknown (not null) values. Calculate from
                 * freq_null.
                 */
                selec = 1.0 - freq_null;
            }
            _ => {
                elog!(
                    ERROR,
                    "unrecognized nulltesttype: %d",
                    nulltesttype as c_int
                );
                /* return (Selectivity) 0; -- keep compiler quiet: elog(ERROR) does not return */
            }
        }
    } else if !(*vardata.as_ptr()).var.is_null()
        && IsA((*vardata.as_ptr()).var, T_Var)
        && (*((*vardata.as_ptr()).var as *mut Var)).varattno < 0
    {
        /*
         * There are no stats for system columns, but we know they are never
         * NULL.
         */
        selec = if nulltesttype == IS_NULL { 0.0 } else { 1.0 };
    } else {
        /*
         * No ANALYZE stats available, so make a guess
         */
        match nulltesttype {
            IS_NULL => {
                selec = DEFAULT_UNK_SEL;
            }
            IS_NOT_NULL => {
                selec = DEFAULT_NOT_UNK_SEL;
            }
            _ => {
                elog!(
                    ERROR,
                    "unrecognized nulltesttype: %d",
                    nulltesttype as c_int
                );
                /* return (Selectivity) 0; -- keep compiler quiet: elog(ERROR) does not return */
            }
        }
    }

    ReleaseVariableStats(vardata.as_mut_ptr());

    /* result should be in range, but make sure... */
    CLAMP_PROBABILITY(&raw mut selec);

    selec as Selectivity
}

/*
 * strip_array_coercion - strip binary-compatible relabeling from an array expr
 *
 * For array values, the parser normally generates ArrayCoerceExpr conversions,
 * but it seems possible that RelabelType might show up.  Also, the planner
 * is not currently tense about collapsing stacked ArrayCoerceExpr nodes,
 * so we need to be ready to deal with more than one level.
 */
unsafe fn strip_array_coercion(mut node: *mut Node) -> *mut Node {
    loop {
        if !node.is_null() && IsA(node, T_ArrayCoerceExpr) {
            let acoerce: *mut ArrayCoerceExpr = node as *mut ArrayCoerceExpr;

            /*
             * If the per-element expression is just a RelabelType on top of
             * CaseTestExpr, then we know it's a binary-compatible relabeling.
             */
            if IsA((*acoerce).elemexpr, T_RelabelType)
                && IsA(
                    (*((*acoerce).elemexpr as *mut RelabelType)).arg,
                    T_CaseTestExpr,
                )
            {
                node = (*acoerce).arg as *mut Node;
            } else {
                break;
            }
        } else if !node.is_null() && IsA(node, T_RelabelType) {
            /* We don't really expect this case, but may as well cope */
            node = (*(node as *mut RelabelType)).arg as *mut Node;
        } else {
            break;
        }
    }
    node
}

/*
 *		scalararraysel		- Selectivity of ScalarArrayOpExpr Node.
 */
#[unsafe(no_mangle)]
#[allow(clippy::assign_op_pattern)] /* s1 = s1 * s2, as the C writes it */
pub unsafe extern "C" fn scalararraysel(
    root: *mut PlannerInfo,
    clause: *mut ScalarArrayOpExpr,
    is_join_clause: bool,
    varRelid: c_int,
    jointype: JoinType,
    sjinfo: *mut SpecialJoinInfo,
) -> Selectivity {
    let operator: Oid = (*clause).opno;
    let useOr: bool = (*clause).useOr;
    let mut isEquality: bool = false;
    let mut isInequality: bool = false;
    let mut leftop: *mut Node;
    let mut rightop: *mut Node;
    let nominal_element_type: Oid;
    let nominal_element_collation: Oid;
    let typentry: *mut TypeCacheEntry;
    let oprsel: RegProcedure;
    /* filled in by fmgr_info */
    let mut oprselproc = MaybeUninit::<FmgrInfo>::uninit();
    let mut s1: Selectivity;
    let mut s1disjoint: Selectivity;

    /* First, deconstruct the expression */
    Assert!(list_length((*clause).args) == 2);
    leftop = *linitial((*clause).args) as *mut Node;
    rightop = *lsecond((*clause).args) as *mut Node;

    /* aggressively reduce both sides to constants */
    leftop = estimate_expression_value(root, leftop);
    rightop = estimate_expression_value(root, rightop);

    /* get nominal (after relabeling) element type of rightop */
    nominal_element_type = get_base_element_type(exprType(rightop));
    if !OidIsValid(nominal_element_type) {
        return 0.5 as Selectivity; /* probably shouldn't happen */
    }
    /* get nominal collation, too, for generating constants */
    nominal_element_collation = exprCollation(rightop);

    /* look through any binary-compatible relabeling of rightop */
    rightop = strip_array_coercion(rightop);

    /*
     * Detect whether the operator is the default equality or inequality
     * operator of the array element type.
     */
    typentry = lookup_type_cache(nominal_element_type, TYPECACHE_EQ_OPR);
    if OidIsValid((*typentry).eq_opr) {
        if operator == (*typentry).eq_opr {
            isEquality = true;
        } else if get_negator(operator) == (*typentry).eq_opr {
            isInequality = true;
        }
    }

    /*
     * If it is equality or inequality, we might be able to estimate this as a
     * form of array containment; for instance "const = ANY(column)" can be
     * treated as "ARRAY[const] <@ column".  scalararraysel_containment tries
     * that, and returns the selectivity estimate if successful, or -1 if not.
     */
    if (isEquality || isInequality) && !is_join_clause {
        s1 = scalararraysel_containment(
            root,
            leftop,
            rightop,
            nominal_element_type,
            isEquality,
            useOr,
            varRelid,
        );
        if s1 >= 0.0 {
            return s1;
        }
    }

    /*
     * Look up the underlying operator's selectivity estimator. Punt if it
     * hasn't got one.
     */
    if is_join_clause {
        oprsel = get_oprjoin(operator);
    } else {
        oprsel = get_oprrest(operator);
    }
    if oprsel == 0 {
        return 0.5 as Selectivity;
    }
    fmgr_info(oprsel, oprselproc.as_mut_ptr());

    /*
     * In the array-containment check above, we must only believe that an
     * operator is equality or inequality if it is the default btree equality
     * operator (or its negator) for the element type, since those are the
     * operators that array containment will use.  But in what follows, we can
     * be a little laxer, and also believe that any operators using eqsel() or
     * neqsel() as selectivity estimator act like equality or inequality.
     */
    if oprsel == F_EQSEL as RegProcedure || oprsel == F_EQJOINSEL as RegProcedure {
        isEquality = true;
    } else if oprsel == F_NEQSEL as RegProcedure || oprsel == F_NEQJOINSEL as RegProcedure {
        isInequality = true;
    }

    /*
     * We consider three cases:
     *
     * 1. rightop is an Array constant: deconstruct the array, apply the
     * operator's selectivity function for each array element, and merge the
     * results in the same way that clausesel.c does for AND/OR combinations.
     *
     * 2. rightop is an ARRAY[] construct: apply the operator's selectivity
     * function for each element of the ARRAY[] construct, and merge.
     *
     * 3. otherwise, make a guess ...
     */
    if !rightop.is_null() && IsA(rightop, T_Const) {
        let arraydatum: Datum = (*(rightop as *mut Const)).constvalue;
        let arrayisnull: bool = (*(rightop as *mut Const)).constisnull;
        let arrayval: *mut ArrayType;
        /* set by get_typlenbyvalalign */
        let mut elmlen: int16 = 0;
        let mut elmbyval: bool = false;
        let mut elmalign: c_char = 0;
        /* set by deconstruct_array */
        let mut num_elems: c_int = 0;
        let mut elem_values: *mut Datum = null_mut();
        let mut elem_nulls: *mut bool = null_mut();
        let mut i: c_int;

        if arrayisnull {
            /* qual can't succeed if null array */
            return 0.0 as Selectivity;
        }
        arrayval = DatumGetArrayTypeP(arraydatum);

        /*
         * When the array contains a NULL constant, same as var_eq_const, we
         * assume the operator is strict and nothing will match, thus return
         * 0.0.
         */
        if !useOr && array_contains_nulls(arrayval) {
            return 0.0 as Selectivity;
        }

        get_typlenbyvalalign(
            ARR_ELEMTYPE(arrayval),
            &raw mut elmlen,
            &raw mut elmbyval,
            &raw mut elmalign,
        );
        deconstruct_array(
            arrayval,
            ARR_ELEMTYPE(arrayval),
            elmlen as c_int,
            elmbyval,
            elmalign,
            &raw mut elem_values,
            &raw mut elem_nulls,
            &raw mut num_elems,
        );

        /*
         * For generic operators, we assume the probability of success is
         * independent for each array element.  But for "= ANY" or "<> ALL",
         * if the array elements are distinct (which'd typically be the case)
         * then the probabilities are disjoint, and we should just sum them.
         *
         * If we were being really tense we would try to confirm that the
         * elements are all distinct, but that would be expensive and it
         * doesn't seem to be worth the cycles; it would amount to penalizing
         * well-written queries in favor of poorly-written ones.  However, we
         * do protect ourselves a little bit by checking whether the
         * disjointness assumption leads to an impossible (out of range)
         * probability; if so, we fall back to the normal calculation.
         */
        s1disjoint = if useOr { 0.0 } else { 1.0 };
        s1 = s1disjoint;

        i = 0;
        while i < num_elems {
            let args: *mut List;
            let s2: Selectivity;

            args = list_make2(
                leftop,
                makeConst(
                    nominal_element_type,
                    -1,
                    nominal_element_collation,
                    elmlen as c_int,
                    *elem_values.offset(i as isize),
                    *elem_nulls.offset(i as isize),
                    elmbyval,
                ),
            );
            if is_join_clause {
                s2 = DatumGetFloat8(FunctionCall5Coll(
                    oprselproc.as_mut_ptr(),
                    (*clause).inputcollid,
                    PointerGetDatum(root),
                    ObjectIdGetDatum(operator),
                    PointerGetDatum(args),
                    Int16GetDatum(jointype as int16),
                    PointerGetDatum(sjinfo),
                ));
            } else {
                s2 = DatumGetFloat8(FunctionCall4Coll(
                    oprselproc.as_mut_ptr(),
                    (*clause).inputcollid,
                    PointerGetDatum(root),
                    ObjectIdGetDatum(operator),
                    PointerGetDatum(args),
                    Int32GetDatum(varRelid),
                ));
            }

            if useOr {
                s1 = s1 + s2 - s1 * s2;
                if isEquality {
                    s1disjoint += s2;
                }
            } else {
                s1 = s1 * s2;
                if isInequality {
                    s1disjoint += s2 - 1.0;
                }
            }
            i += 1;
        }

        /* accept disjoint-probability estimate if in range */
        if (if useOr { isEquality } else { isInequality }) && s1disjoint >= 0.0 && s1disjoint <= 1.0
        {
            s1 = s1disjoint;
        }
    } else if !rightop.is_null()
        && IsA(rightop, T_ArrayExpr)
        && !(*(rightop as *mut ArrayExpr)).multidims
    {
        let arrayexpr: *mut ArrayExpr = rightop as *mut ArrayExpr;
        /* set by get_typlenbyval */
        let mut elmlen: int16 = 0;
        let mut elmbyval: bool = false;
        let mut l: *mut ListCell;

        get_typlenbyval(
            (*arrayexpr).element_typeid,
            &raw mut elmlen,
            &raw mut elmbyval,
        );

        /*
         * We use the assumption of disjoint probabilities here too, although
         * the odds of equal array elements are rather higher if the elements
         * are not all constants (which they won't be, else constant folding
         * would have reduced the ArrayExpr to a Const).  In this path it's
         * critical to have the sanity check on the s1disjoint estimate.
         */
        s1disjoint = if useOr { 0.0 } else { 1.0 };
        s1 = s1disjoint;

        foreach!(l, (*arrayexpr).elements, {
            let elem: *mut Node = *lfirst(l) as *mut Node;
            let args: *mut List;
            let s2: Selectivity;

            /*
             * When the array contains a NULL constant, same as var_eq_const,
             * we assume the operator is strict and nothing will match, thus
             * return 0.0.
             */
            if !useOr && IsA(elem, T_Const) && (*(elem as *mut Const)).constisnull {
                return 0.0 as Selectivity;
            }

            /*
             * Theoretically, if elem isn't of nominal_element_type we should
             * insert a RelabelType, but it seems unlikely that any operator
             * estimation function would really care ...
             */
            args = list_make2(leftop, elem);
            if is_join_clause {
                s2 = DatumGetFloat8(FunctionCall5Coll(
                    oprselproc.as_mut_ptr(),
                    (*clause).inputcollid,
                    PointerGetDatum(root),
                    ObjectIdGetDatum(operator),
                    PointerGetDatum(args),
                    Int16GetDatum(jointype as int16),
                    PointerGetDatum(sjinfo),
                ));
            } else {
                s2 = DatumGetFloat8(FunctionCall4Coll(
                    oprselproc.as_mut_ptr(),
                    (*clause).inputcollid,
                    PointerGetDatum(root),
                    ObjectIdGetDatum(operator),
                    PointerGetDatum(args),
                    Int32GetDatum(varRelid),
                ));
            }

            if useOr {
                s1 = s1 + s2 - s1 * s2;
                if isEquality {
                    s1disjoint += s2;
                }
            } else {
                s1 = s1 * s2;
                if isInequality {
                    s1disjoint += s2 - 1.0;
                }
            }
        });

        /* accept disjoint-probability estimate if in range */
        if (if useOr { isEquality } else { isInequality }) && s1disjoint >= 0.0 && s1disjoint <= 1.0
        {
            s1 = s1disjoint;
        }
    } else {
        let dummyexpr: *mut CaseTestExpr;
        let args: *mut List;
        let s2: Selectivity;
        let mut i: c_int;

        /*
         * We need a dummy rightop to pass to the operator selectivity
         * routine.  It can be pretty much anything that doesn't look like a
         * constant; CaseTestExpr is a convenient choice.
         */
        dummyexpr = makeNode::<CaseTestExpr>(T_CaseTestExpr);
        (*dummyexpr).typeId = nominal_element_type;
        (*dummyexpr).typeMod = -1;
        (*dummyexpr).collation = (*clause).inputcollid;
        args = list_make2(leftop, dummyexpr);
        if is_join_clause {
            s2 = DatumGetFloat8(FunctionCall5Coll(
                oprselproc.as_mut_ptr(),
                (*clause).inputcollid,
                PointerGetDatum(root),
                ObjectIdGetDatum(operator),
                PointerGetDatum(args),
                Int16GetDatum(jointype as int16),
                PointerGetDatum(sjinfo),
            ));
        } else {
            s2 = DatumGetFloat8(FunctionCall4Coll(
                oprselproc.as_mut_ptr(),
                (*clause).inputcollid,
                PointerGetDatum(root),
                ObjectIdGetDatum(operator),
                PointerGetDatum(args),
                Int32GetDatum(varRelid),
            ));
        }
        s1 = if useOr { 0.0 } else { 1.0 };

        /*
         * Arbitrarily assume 10 elements in the eventual array value (see
         * also estimate_array_length).  We don't risk an assumption of
         * disjoint probabilities here.
         */
        i = 0;
        while i < 10 {
            if useOr {
                s1 = s1 + s2 - s1 * s2;
            } else {
                s1 = s1 * s2;
            }
            i += 1;
        }
    }

    /* result should be in range, but make sure... */
    CLAMP_PROBABILITY(&raw mut s1);

    s1
}

/*
 * Estimate number of elements in the array yielded by an expression.
 *
 * Note: the result is integral, but we use "double" to avoid overflow
 * concerns.  Most callers will use it in double-type expressions anyway.
 *
 * Note: in some code paths root can be passed as NULL, resulting in
 * slightly worse estimates.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn estimate_array_length(
    root: *mut PlannerInfo,
    mut arrayexpr: *mut Node,
) -> f64 {
    /* look through any binary-compatible relabeling of arrayexpr */
    arrayexpr = strip_array_coercion(arrayexpr);

    if !arrayexpr.is_null() && IsA(arrayexpr, T_Const) {
        let arraydatum: Datum = (*(arrayexpr as *mut Const)).constvalue;
        let arrayisnull: bool = (*(arrayexpr as *mut Const)).constisnull;
        let arrayval: *mut ArrayType;

        if arrayisnull {
            return 0.0;
        }
        arrayval = DatumGetArrayTypeP(arraydatum);
        return ArrayGetNItems(ARR_NDIM(arrayval), ARR_DIMS(arrayval)) as f64;
    } else if !arrayexpr.is_null()
        && IsA(arrayexpr, T_ArrayExpr)
        && !(*(arrayexpr as *mut ArrayExpr)).multidims
    {
        return list_length((*(arrayexpr as *mut ArrayExpr)).elements) as f64;
    } else if !arrayexpr.is_null() && !root.is_null() {
        /* See if we can find any statistics about it */
        /* filled in by examine_variable */
        let mut vardata = MaybeUninit::<VariableStatData>::uninit();
        /* filled in by get_attstatsslot */
        let mut sslot = MaybeUninit::<AttStatsSlot>::uninit();
        let mut nelem: f64 = 0.0;

        /*
         * Skip calling examine_variable for Var with varno 0, which has no
         * valid relation entry and would error in find_base_rel.  Such a Var
         * can appear when a nested set operation's output type doesn't match
         * the parent's expected type, because recurse_set_operations builds a
         * projection target list using generate_setop_tlist with varno 0, and
         * if the required type coercion involves an ArrayCoerceExpr, we can
         * be called on that Var.
         */
        if IsA(arrayexpr, T_Var) && (*(arrayexpr as *mut Var)).varno == 0 {
            return 10.0; /* default guess, should match scalararraysel */
        }

        examine_variable(root, arrayexpr, 0, vardata.as_mut_ptr());
        if HeapTupleIsValid((*vardata.as_ptr()).statsTuple) {
            /*
             * Found stats, so use the average element count, which is stored
             * in the last stanumbers element of the DECHIST statistics.
             * Actually that is the average count of *distinct* elements;
             * perhaps we should scale it up somewhat?
             */
            if get_attstatsslot(
                sslot.as_mut_ptr(),
                (*vardata.as_ptr()).statsTuple,
                STATISTIC_KIND_DECHIST,
                InvalidOid,
                ATTSTATSSLOT_NUMBERS,
            ) {
                if (*sslot.as_ptr()).nnumbers > 0 {
                    /* the float4 is converted to double by argument passing */
                    nelem = clamp_row_est(
                        *(*sslot.as_ptr())
                            .numbers
                            .offset(((*sslot.as_ptr()).nnumbers - 1) as isize)
                            as f64,
                    );
                }
                free_attstatsslot(sslot.as_mut_ptr());
            }
        }
        ReleaseVariableStats(vardata.as_mut_ptr());

        if nelem > 0.0 {
            return nelem;
        }
    }

    /* Else use a default guess --- this should match scalararraysel */
    10.0
}

/*
 *		rowcomparesel		- Selectivity of RowCompareExpr Node.
 *
 * We estimate RowCompare selectivity by considering just the first (high
 * order) columns, which makes it equivalent to an ordinary OpExpr.  While
 * this estimate could be refined by considering additional columns, it
 * seems unlikely that we could do a lot better without multi-column
 * statistics.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rowcomparesel(
    root: *mut PlannerInfo,
    clause: *mut RowCompareExpr,
    varRelid: c_int,
    jointype: JoinType,
    sjinfo: *mut SpecialJoinInfo,
) -> Selectivity {
    let s1: Selectivity;
    let opno: Oid = linitial_oid((*clause).opnos);
    let inputcollid: Oid = linitial_oid((*clause).inputcollids);
    let opargs: *mut List;
    let is_join_clause: bool;

    /* Build equivalent arg list for single operator */
    opargs = list_make2(*linitial((*clause).largs), *linitial((*clause).rargs));

    /*
     * Decide if it's a join clause.  This should match clausesel.c's
     * treat_as_join_clause(), except that we intentionally consider only the
     * leading columns and not the rest of the clause.
     */
    if varRelid != 0 {
        /*
         * Caller is forcing restriction mode (eg, because we are examining an
         * inner indexscan qual).
         */
        is_join_clause = false;
    } else if sjinfo.is_null() {
        /*
         * It must be a restriction clause, since it's being evaluated at a
         * scan node.
         */
        is_join_clause = false;
    } else {
        /*
         * Otherwise, it's a join if there's more than one base relation used.
         */
        is_join_clause = NumRelids(root, opargs as *mut Node) > 1;
    }

    if is_join_clause {
        /* Estimate selectivity for a join clause. */
        s1 = join_selectivity(root, opno, opargs, inputcollid, jointype, sjinfo);
    } else {
        /* Estimate selectivity for a restriction clause. */
        s1 = restriction_selectivity(root, opno, opargs, inputcollid, varRelid);
    }

    s1
}

/*
 *		eqjoinsel		- Join selectivity of "="
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn eqjoinsel(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(eqjoinsel);
    let root: *mut PlannerInfo = PG_GETARG_POINTER(fcinfo, 0) as *mut PlannerInfo;
    let operator: Oid = PG_GETARG_OID(fcinfo, 1);
    let args: *mut List = PG_GETARG_POINTER(fcinfo, 2) as *mut List;

    /*
     * #ifdef NOT_USED
     * JoinType	jointype = (JoinType) PG_GETARG_INT16(3);
     * #endif
     */
    let sjinfo: *mut SpecialJoinInfo = PG_GETARG_POINTER(fcinfo, 4) as *mut SpecialJoinInfo;
    let collation: Oid = PG_GET_COLLATION(fcinfo);
    let mut selec: f64;
    let selec_inner: f64;
    /* filled in by get_join_variables */
    let mut vardata1 = MaybeUninit::<VariableStatData>::uninit();
    let mut vardata2 = MaybeUninit::<VariableStatData>::uninit();
    let nd1: f64;
    let nd2: f64;
    /* set by get_variable_numdistinct */
    let mut isdefault1: bool = false;
    let mut isdefault2: bool = false;
    let opfuncoid: Oid;
    /* filled in by fmgr_info, or zeroed */
    let mut eqproc = MaybeUninit::<FmgrInfo>::uninit();
    let mut hashLeft: Oid = InvalidOid;
    let mut hashRight: Oid = InvalidOid;
    /* zeroed below */
    let mut sslot1 = MaybeUninit::<AttStatsSlot>::uninit();
    let mut sslot2 = MaybeUninit::<AttStatsSlot>::uninit();
    let mut stats1: Form_pg_statistic = null_mut();
    let mut stats2: Form_pg_statistic = null_mut();
    let mut have_mcvs1: bool = false;
    let mut have_mcvs2: bool = false;
    let mut hasmatch1: *mut bool = null_mut();
    let mut hasmatch2: *mut bool = null_mut();
    let mut nmatches: c_int = 0;
    let get_mcv_stats: bool;
    /* set by get_join_variables */
    let mut join_is_reversed: bool = false;
    let inner_rel: *mut RelOptInfo;

    get_join_variables(
        root,
        args,
        sjinfo,
        vardata1.as_mut_ptr(),
        vardata2.as_mut_ptr(),
        &raw mut join_is_reversed,
    );

    nd1 = get_variable_numdistinct(vardata1.as_mut_ptr(), &raw mut isdefault1);
    nd2 = get_variable_numdistinct(vardata2.as_mut_ptr(), &raw mut isdefault2);

    opfuncoid = get_opcode(operator);

    memset(
        sslot1.as_mut_ptr() as *mut c_void,
        0,
        size_of::<AttStatsSlot>(),
    );
    memset(
        sslot2.as_mut_ptr() as *mut c_void,
        0,
        size_of::<AttStatsSlot>(),
    );

    /*
     * There is no use in fetching one side's MCVs if we lack MCVs for the
     * other side, so do a quick check to verify that both stats exist.
     */
    get_mcv_stats = HeapTupleIsValid((*vardata1.as_ptr()).statsTuple)
        && HeapTupleIsValid((*vardata2.as_ptr()).statsTuple)
        && get_attstatsslot(
            sslot1.as_mut_ptr(),
            (*vardata1.as_ptr()).statsTuple,
            STATISTIC_KIND_MCV,
            InvalidOid,
            0,
        )
        && get_attstatsslot(
            sslot2.as_mut_ptr(),
            (*vardata2.as_ptr()).statsTuple,
            STATISTIC_KIND_MCV,
            InvalidOid,
            0,
        );

    if HeapTupleIsValid((*vardata1.as_ptr()).statsTuple) {
        /* note we allow use of nullfrac regardless of security check */
        stats1 = GETSTRUCT((*vardata1.as_ptr()).statsTuple) as Form_pg_statistic;
        if get_mcv_stats && statistic_proc_security_check(vardata1.as_mut_ptr(), opfuncoid) {
            have_mcvs1 = get_attstatsslot(
                sslot1.as_mut_ptr(),
                (*vardata1.as_ptr()).statsTuple,
                STATISTIC_KIND_MCV,
                InvalidOid,
                ATTSTATSSLOT_VALUES | ATTSTATSSLOT_NUMBERS,
            );
        }
    }

    if HeapTupleIsValid((*vardata2.as_ptr()).statsTuple) {
        /* note we allow use of nullfrac regardless of security check */
        stats2 = GETSTRUCT((*vardata2.as_ptr()).statsTuple) as Form_pg_statistic;
        if get_mcv_stats && statistic_proc_security_check(vardata2.as_mut_ptr(), opfuncoid) {
            have_mcvs2 = get_attstatsslot(
                sslot2.as_mut_ptr(),
                (*vardata2.as_ptr()).statsTuple,
                STATISTIC_KIND_MCV,
                InvalidOid,
                ATTSTATSSLOT_VALUES | ATTSTATSSLOT_NUMBERS,
            );
        }
    }

    /* Prepare info usable by both eqjoinsel_inner and eqjoinsel_semi */
    if have_mcvs1 && have_mcvs2 {
        fmgr_info(opfuncoid, eqproc.as_mut_ptr());
        /* the int count is converted to size_t for the multiplication */
        hasmatch1 = palloc0(((*sslot1.as_ptr()).nvalues as Size).wrapping_mul(size_of::<bool>()))
            as *mut bool;
        hasmatch2 = palloc0(((*sslot2.as_ptr()).nvalues as Size).wrapping_mul(size_of::<bool>()))
            as *mut bool;

        /*
         * If the MCV lists are long enough to justify hashing, try to look up
         * hash functions for the join operator.
         */
        if ((*sslot1.as_ptr()).nvalues + (*sslot2.as_ptr()).nvalues) >= EQJOINSEL_MCV_HASH_THRESHOLD
        {
            /* (void) */
            get_op_hash_functions_ext(
                operator,
                exprType(*linitial(args) as *mut Node),
                &raw mut hashLeft,
                &raw mut hashRight,
            );
        }
    } else {
        /* silence uninit-var warnings */
        memset(eqproc.as_mut_ptr() as *mut c_void, 0, size_of::<FmgrInfo>());
    }

    /* We need to compute the inner-join selectivity in all cases */
    selec_inner = eqjoinsel_inner(
        eqproc.as_mut_ptr(),
        collation,
        hashLeft,
        hashRight,
        vardata1.as_mut_ptr(),
        vardata2.as_mut_ptr(),
        nd1,
        nd2,
        isdefault1,
        isdefault2,
        sslot1.as_mut_ptr(),
        sslot2.as_mut_ptr(),
        stats1,
        stats2,
        have_mcvs1,
        have_mcvs2,
        hasmatch1,
        hasmatch2,
        &raw mut nmatches,
    );

    match (*sjinfo).jointype {
        JOIN_INNER | JOIN_LEFT | JOIN_FULL => {
            selec = selec_inner;
        }
        JOIN_SEMI | JOIN_ANTI => {
            /*
             * Look up the join's inner relation.  min_righthand is sufficient
             * information because neither SEMI nor ANTI joins permit any
             * reassociation into or out of their RHS, so the righthand will
             * always be exactly that set of rels.
             */
            inner_rel = find_join_input_rel(root, (*sjinfo).min_righthand);

            if !join_is_reversed {
                selec = eqjoinsel_semi(
                    eqproc.as_mut_ptr(),
                    collation,
                    hashLeft,
                    hashRight,
                    false,
                    vardata1.as_mut_ptr(),
                    vardata2.as_mut_ptr(),
                    nd1,
                    nd2,
                    isdefault1,
                    isdefault2,
                    sslot1.as_mut_ptr(),
                    sslot2.as_mut_ptr(),
                    stats1,
                    stats2,
                    have_mcvs1,
                    have_mcvs2,
                    hasmatch1,
                    hasmatch2,
                    &raw mut nmatches,
                    inner_rel,
                );
            } else {
                selec = eqjoinsel_semi(
                    eqproc.as_mut_ptr(),
                    collation,
                    hashLeft,
                    hashRight,
                    true,
                    vardata2.as_mut_ptr(),
                    vardata1.as_mut_ptr(),
                    nd2,
                    nd1,
                    isdefault2,
                    isdefault1,
                    sslot2.as_mut_ptr(),
                    sslot1.as_mut_ptr(),
                    stats2,
                    stats1,
                    have_mcvs2,
                    have_mcvs1,
                    hasmatch2,
                    hasmatch1,
                    &raw mut nmatches,
                    inner_rel,
                );
            }

            /*
             * We should never estimate the output of a semijoin to be more
             * rows than we estimate for an inner join with the same input
             * rels and join condition; it's obviously impossible for that to
             * happen.  The former estimate is N1 * Ssemi while the latter is
             * N1 * N2 * Sinner, so we may clamp Ssemi <= N2 * Sinner.  Doing
             * this is worthwhile because of the shakier estimation rules we
             * use in eqjoinsel_semi, particularly in cases where it has to
             * punt entirely.
             */
            selec = Min(selec, (*inner_rel).rows * selec_inner);
        }
        _ => {
            /* other values not expected here */
            elog!(
                ERROR,
                "unrecognized join type: %d",
                (*sjinfo).jointype as c_int
            );
            /* selec = 0;			keep compiler quiet */
        }
    }

    free_attstatsslot(sslot1.as_mut_ptr());
    free_attstatsslot(sslot2.as_mut_ptr());

    ReleaseVariableStats(vardata1.as_mut_ptr());
    ReleaseVariableStats(vardata2.as_mut_ptr());

    if !hasmatch1.is_null() {
        pfree(hasmatch1 as *mut c_void);
    }
    if !hasmatch2.is_null() {
        pfree(hasmatch2 as *mut c_void);
    }

    CLAMP_PROBABILITY(&raw mut selec);

    Float8GetDatum(selec as float8)
}

/*
 * eqjoinsel_inner --- eqjoinsel for normal inner join
 *
 * In addition to computing the selectivity estimate, this will fill
 * hasmatch1[], hasmatch2[], and *p_nmatches (if have_mcvs1 && have_mcvs2).
 * We may be able to re-use that data in eqjoinsel_semi.
 *
 * We also use this for LEFT/FULL outer joins; it's not presently clear
 * that it's worth trying to distinguish them here.
 */
#[allow(clippy::too_many_arguments)]
#[allow(unused_variables)] /* vardata1, vardata2, isdefault1, isdefault2, as in the C */
unsafe fn eqjoinsel_inner(
    eqproc: *mut FmgrInfo,
    collation: Oid,
    hashLeft: Oid,
    hashRight: Oid,
    vardata1: *mut VariableStatData,
    vardata2: *mut VariableStatData,
    nd1: f64,
    nd2: f64,
    isdefault1: bool,
    isdefault2: bool,
    sslot1: *mut AttStatsSlot,
    sslot2: *mut AttStatsSlot,
    stats1: Form_pg_statistic,
    stats2: Form_pg_statistic,
    have_mcvs1: bool,
    have_mcvs2: bool,
    hasmatch1: *mut bool,
    hasmatch2: *mut bool,
    p_nmatches: *mut c_int,
) -> f64 {
    let mut selec: f64;

    if have_mcvs1 && have_mcvs2 {
        /*
         * We have most-common-value lists for both relations.  Run through
         * the lists to see which MCVs actually join to each other with the
         * given operator.  This allows us to determine the exact join
         * selectivity for the portion of the relations represented by the MCV
         * lists.  We still have to estimate for the remaining population, but
         * in a skewed distribution this gives us a big leg up in accuracy.
         * For motivation see the analysis in Y. Ioannidis and S.
         * Christodoulakis, "On the propagation of errors in the size of join
         * results", Technical Report 1018, Computer Science Dept., University
         * of Wisconsin, Madison, March 1991 (available from ftp.cs.wisc.edu).
         */
        /* the float4s are converted to double by the initializations */
        let nullfrac1: f64 = (*stats1).stanullfrac as f64;
        let nullfrac2: f64 = (*stats2).stanullfrac as f64;
        /* set by eqjoinsel_find_matches */
        let mut matchprodfreq: f64 = 0.0;
        let mut matchfreq1: f64;
        let mut matchfreq2: f64;
        let mut unmatchfreq1: f64;
        let mut unmatchfreq2: f64;
        let mut otherfreq1: f64;
        let mut otherfreq2: f64;
        let mut totalsel1: f64;
        let mut totalsel2: f64;
        let mut i: c_int;
        let nmatches: c_int;

        /* Fill the match arrays */
        eqjoinsel_find_matches(
            eqproc,
            collation,
            hashLeft,
            hashRight,
            false,
            sslot1,
            sslot2,
            (*sslot1).nvalues,
            (*sslot2).nvalues,
            hasmatch1,
            hasmatch2,
            p_nmatches,
            &raw mut matchprodfreq,
        );
        nmatches = *p_nmatches;
        CLAMP_PROBABILITY(&raw mut matchprodfreq);

        /* Sum up frequencies of matched and unmatched MCVs */
        unmatchfreq1 = 0.0;
        matchfreq1 = unmatchfreq1;
        i = 0;
        while i < (*sslot1).nvalues {
            if *hasmatch1.offset(i as isize) {
                matchfreq1 += *(*sslot1).numbers.offset(i as isize) as f64;
            } else {
                unmatchfreq1 += *(*sslot1).numbers.offset(i as isize) as f64;
            }
            i += 1;
        }
        CLAMP_PROBABILITY(&raw mut matchfreq1);
        CLAMP_PROBABILITY(&raw mut unmatchfreq1);
        unmatchfreq2 = 0.0;
        matchfreq2 = unmatchfreq2;
        i = 0;
        while i < (*sslot2).nvalues {
            if *hasmatch2.offset(i as isize) {
                matchfreq2 += *(*sslot2).numbers.offset(i as isize) as f64;
            } else {
                unmatchfreq2 += *(*sslot2).numbers.offset(i as isize) as f64;
            }
            i += 1;
        }
        CLAMP_PROBABILITY(&raw mut matchfreq2);
        CLAMP_PROBABILITY(&raw mut unmatchfreq2);

        /*
         * Compute total frequency of non-null values that are not in the MCV
         * lists.
         */
        otherfreq1 = 1.0 - nullfrac1 - matchfreq1 - unmatchfreq1;
        otherfreq2 = 1.0 - nullfrac2 - matchfreq2 - unmatchfreq2;
        CLAMP_PROBABILITY(&raw mut otherfreq1);
        CLAMP_PROBABILITY(&raw mut otherfreq2);

        /*
         * We can estimate the total selectivity from the point of view of
         * relation 1 as: the known selectivity for matched MCVs, plus
         * unmatched MCVs that are assumed to match against random members of
         * relation 2's non-MCV population, plus non-MCV values that are
         * assumed to match against random members of relation 2's unmatched
         * MCVs plus non-MCV values.
         */
        totalsel1 = matchprodfreq;
        if nd2 > (*sslot2).nvalues as f64 {
            totalsel1 += unmatchfreq1 * otherfreq2 / (nd2 - (*sslot2).nvalues as f64);
        }
        if nd2 > nmatches as f64 {
            totalsel1 += otherfreq1 * (otherfreq2 + unmatchfreq2) / (nd2 - nmatches as f64);
        }
        /* Same estimate from the point of view of relation 2. */
        totalsel2 = matchprodfreq;
        if nd1 > (*sslot1).nvalues as f64 {
            totalsel2 += unmatchfreq2 * otherfreq1 / (nd1 - (*sslot1).nvalues as f64);
        }
        if nd1 > nmatches as f64 {
            totalsel2 += otherfreq2 * (otherfreq1 + unmatchfreq1) / (nd1 - nmatches as f64);
        }

        /*
         * Use the smaller of the two estimates.  This can be justified in
         * essentially the same terms as given below for the no-stats case: to
         * a first approximation, we are estimating from the point of view of
         * the relation with smaller nd.
         */
        selec = if totalsel1 < totalsel2 {
            totalsel1
        } else {
            totalsel2
        };
    } else {
        /*
         * We do not have MCV lists for both sides.  Estimate the join
         * selectivity as MIN(1/nd1,1/nd2)*(1-nullfrac1)*(1-nullfrac2). This
         * is plausible if we assume that the join operator is strict and the
         * non-null values are about equally distributed: a given non-null
         * tuple of rel1 will join to either zero or N2*(1-nullfrac2)/nd2 rows
         * of rel2, so total join rows are at most
         * N1*(1-nullfrac1)*N2*(1-nullfrac2)/nd2 giving a join selectivity of
         * not more than (1-nullfrac1)*(1-nullfrac2)/nd2. By the same logic it
         * is not more than (1-nullfrac1)*(1-nullfrac2)/nd1, so the expression
         * with MIN() is an upper bound.  Using the MIN() means we estimate
         * from the point of view of the relation with smaller nd (since the
         * larger nd is determining the MIN).  It is reasonable to assume that
         * most tuples in this rel will have join partners, so the bound is
         * probably reasonably tight and should be taken as-is.
         *
         * XXX Can we be smarter if we have an MCV list for just one side? It
         * seems that if we assume equal distribution for the other side, we
         * end up with the same answer anyway.
         */
        /* the conditional's float4 operand is converted to double */
        let nullfrac1: f64 = if !stats1.is_null() {
            (*stats1).stanullfrac as f64
        } else {
            0.0
        };
        let nullfrac2: f64 = if !stats2.is_null() {
            (*stats2).stanullfrac as f64
        } else {
            0.0
        };

        selec = (1.0 - nullfrac1) * (1.0 - nullfrac2);
        if nd1 > nd2 {
            selec /= nd1;
        } else {
            selec /= nd2;
        }
    }

    selec
}

/*
 * eqjoinsel_semi --- eqjoinsel for semi join
 *
 * (Also used for anti join, which we are supposed to estimate the same way.)
 * Caller has ensured that vardata1 is the LHS variable; however, eqproc
 * is for the original join operator, which might now need to have the inputs
 * swapped in order to apply correctly.  Also, if have_mcvs1 && have_mcvs2
 * then hasmatch1[], hasmatch2[], and *p_nmatches were filled by
 * eqjoinsel_inner.
 */
#[allow(clippy::too_many_arguments)]
#[allow(unused_variables)] /* vardata1 and stats2, as in the C */
unsafe fn eqjoinsel_semi(
    eqproc: *mut FmgrInfo,
    collation: Oid,
    hashLeft: Oid,
    hashRight: Oid,
    op_is_reversed: bool,
    vardata1: *mut VariableStatData,
    vardata2: *mut VariableStatData,
    mut nd1: f64,
    mut nd2: f64,
    isdefault1: bool,
    mut isdefault2: bool,
    sslot1: *mut AttStatsSlot,
    sslot2: *mut AttStatsSlot,
    stats1: Form_pg_statistic,
    stats2: Form_pg_statistic,
    have_mcvs1: bool,
    have_mcvs2: bool,
    hasmatch1: *mut bool,
    hasmatch2: *mut bool,
    p_nmatches: *mut c_int,
    inner_rel: *mut RelOptInfo,
) -> f64 {
    let selec: f64;

    /*
     * We clamp nd2 to be not more than what we estimate the inner relation's
     * size to be.  This is intuitively somewhat reasonable since obviously
     * there can't be more than that many distinct values coming from the
     * inner rel.  The reason for the asymmetry (ie, that we don't clamp nd1
     * likewise) is that this is the only pathway by which restriction clauses
     * applied to the inner rel will affect the join result size estimate,
     * since set_joinrel_size_estimates will multiply SEMI/ANTI selectivity by
     * only the outer rel's size.  If we clamped nd1 we'd be double-counting
     * the selectivity of outer-rel restrictions.
     *
     * We can apply this clamping both with respect to the base relation from
     * which the join variable comes (if there is just one), and to the
     * immediate inner input relation of the current join.
     *
     * If we clamp, we can treat nd2 as being a non-default estimate; it's not
     * great, maybe, but it didn't come out of nowhere either.  This is most
     * helpful when the inner relation is empty and consequently has no stats.
     */
    if !(*vardata2).rel.is_null() && nd2 >= (*(*vardata2).rel).rows {
        nd2 = (*(*vardata2).rel).rows;
        isdefault2 = false;
    }
    if nd2 >= (*inner_rel).rows {
        nd2 = (*inner_rel).rows;
        isdefault2 = false;
    }

    if have_mcvs1 && have_mcvs2 {
        /*
         * We have most-common-value lists for both relations.  Run through
         * the lists to see which MCVs actually join to each other with the
         * given operator.  This allows us to determine the exact join
         * selectivity for the portion of the relations represented by the MCV
         * lists.  We still have to estimate for the remaining population, but
         * in a skewed distribution this gives us a big leg up in accuracy.
         */
        /* the float4 is converted to double by the initialization */
        let nullfrac1: f64 = (*stats1).stanullfrac as f64;
        /* set by eqjoinsel_find_matches, if it is called */
        let mut matchprodfreq: f64 = 0.0;
        let mut matchfreq1: f64;
        let uncertainfrac: f64;
        let mut uncertain: f64;
        let mut i: c_int;
        let nmatches: c_int;
        let clamped_nvalues2: c_int;

        /*
         * The clamping above could have resulted in nd2 being less than
         * sslot2->nvalues; in which case, we assume that precisely the nd2
         * most common values in the relation will appear in the join input,
         * and so compare to only the first nd2 members of the MCV list.  Of
         * course this is frequently wrong, but it's the best bet we can make.
         */
        /*
         * Min() of an int and a double is a double, converted to int by the
         * assignment.  It is in range unless nd2 is NaN (Min() then yields
         * nd2); the conversion is the compiled C's in that case too.
         */
        clamped_nvalues2 = double_to_int_as_c(Min((*sslot2).nvalues as f64, nd2));

        /*
         * If we did not set clamped_nvalues2 to less than sslot2->nvalues,
         * then the hasmatch1[] and hasmatch2[] match flags computed by
         * eqjoinsel_inner are still perfectly applicable, so we need not
         * re-do the matching work.  Note that it does not matter if
         * op_is_reversed: we'd get the same answers.
         *
         * If we did clamp, then a different set of sslot2 values is to be
         * compared, so we have to re-do the matching.
         */
        if clamped_nvalues2 != (*sslot2).nvalues {
            /* Must re-zero the arrays */
            memset(
                hasmatch1 as *mut c_void,
                0,
                ((*sslot1).nvalues as Size).wrapping_mul(size_of::<bool>()),
            );
            memset(
                hasmatch2 as *mut c_void,
                0,
                (clamped_nvalues2 as Size).wrapping_mul(size_of::<bool>()),
            );
            /* Re-fill the match arrays */
            eqjoinsel_find_matches(
                eqproc,
                collation,
                hashLeft,
                hashRight,
                op_is_reversed,
                sslot1,
                sslot2,
                (*sslot1).nvalues,
                clamped_nvalues2,
                hasmatch1,
                hasmatch2,
                p_nmatches,
                &raw mut matchprodfreq,
            );
        }
        nmatches = *p_nmatches;

        /* Sum up frequencies of matched MCVs */
        matchfreq1 = 0.0;
        i = 0;
        while i < (*sslot1).nvalues {
            if *hasmatch1.offset(i as isize) {
                matchfreq1 += *(*sslot1).numbers.offset(i as isize) as f64;
            }
            i += 1;
        }
        CLAMP_PROBABILITY(&raw mut matchfreq1);

        /*
         * Now we need to estimate the fraction of relation 1 that has at
         * least one join partner.  We know for certain that the matched MCVs
         * do, so that gives us a lower bound, but we're really in the dark
         * about everything else.  Our crude approach is: if nd1 <= nd2 then
         * assume all non-null rel1 rows have join partners, else assume for
         * the uncertain rows that a fraction nd2/nd1 have join partners. We
         * can discount the known-matched MCVs from the distinct-values counts
         * before doing the division.
         *
         * Crude as the above is, it's completely useless if we don't have
         * reliable ndistinct values for both sides.  Hence, if either nd1 or
         * nd2 is default, punt and assume half of the uncertain rows have
         * join partners.
         */
        if !isdefault1 && !isdefault2 {
            nd1 -= nmatches as f64;
            nd2 -= nmatches as f64;
            if nd1 <= nd2 || nd2 < 0.0 {
                uncertainfrac = 1.0;
            } else {
                uncertainfrac = nd2 / nd1;
            }
        } else {
            uncertainfrac = 0.5;
        }
        uncertain = 1.0 - matchfreq1 - nullfrac1;
        CLAMP_PROBABILITY(&raw mut uncertain);
        selec = matchfreq1 + uncertainfrac * uncertain;
    } else {
        /*
         * Without MCV lists for both sides, we can only use the heuristic
         * about nd1 vs nd2.
         */
        /* the conditional's float4 operand is converted to double */
        let nullfrac1: f64 = if !stats1.is_null() {
            (*stats1).stanullfrac as f64
        } else {
            0.0
        };

        if !isdefault1 && !isdefault2 {
            if nd1 <= nd2 || nd2 < 0.0 {
                selec = 1.0 - nullfrac1;
            } else {
                selec = (nd2 / nd1) * (1.0 - nullfrac1);
            }
        } else {
            selec = 0.5 * (1.0 - nullfrac1);
        }
    }

    selec
}

/*
 * Identify matching MCVs for eqjoinsel_inner or eqjoinsel_semi.
 *
 * Inputs:
 *	eqproc: FmgrInfo for equality function to use (might be reversed)
 *	collation: OID of collation to use
 *	hashLeft, hashRight: OIDs of hash functions associated with equality op,
 *		or InvalidOid if we're not to use hashing
 *	op_is_reversed: indicates that eqproc compares right type to left type
 *	sslot1, sslot2: MCV values for the lefthand and righthand inputs
 *	nvalues1, nvalues2: number of values to be considered (can be less than
 *		sslotN->nvalues, but not more)
 * Outputs:
 *	hasmatch1[], hasmatch2[]: pre-zeroed arrays of lengths nvalues1, nvalues2;
 *		entries are set to true if that MCV has a match on the other side
 *	*p_nmatches: receives number of MCV pairs that match
 *	*p_matchprodfreq: receives sum(sslot1->numbers[i] * sslot2->numbers[j])
 *		for matching MCVs
 *
 * Note that hashLeft is for the eqproc's left-hand input type, hashRight
 * for its right, regardless of op_is_reversed.
 *
 * Note we assume that each MCV will match at most one member of the other
 * MCV list.  If the operator isn't really equality, there could be multiple
 * matches --- but we don't look for them, both for speed and because the
 * math wouldn't add up...
 */
#[allow(clippy::too_many_arguments)]
unsafe fn eqjoinsel_find_matches(
    eqproc: *mut FmgrInfo,
    collation: Oid,
    hashLeft: Oid,
    hashRight: Oid,
    mut op_is_reversed: bool,
    sslot1: *mut AttStatsSlot,
    sslot2: *mut AttStatsSlot,
    nvalues1: c_int,
    nvalues2: c_int,
    hasmatch1: *mut bool,
    hasmatch2: *mut bool,
    p_nmatches: *mut c_int,
    p_matchprodfreq: *mut f64,
) {
    LOCAL_FCINFO!(fcinfo, 2);
    let mut matchprodfreq: f64 = 0.0;
    let mut nmatches: c_int = 0;

    /*
     * Save a few cycles by setting up the fcinfo struct just once.  Using
     * FunctionCallInvoke directly also avoids failure if the eqproc returns
     * NULL, though really equality functions should never do that.
     */
    InitFunctionCallInfoData(
        fcinfo,
        eqproc,
        2 as c_short,
        collation,
        null_mut(),
        null_mut(),
    );
    (*fcinfo_arg(fcinfo, 0)).isnull = false;
    (*fcinfo_arg(fcinfo, 1)).isnull = false;

    if OidIsValid(hashLeft) && OidIsValid(hashRight) {
        /* Use a hash table to speed up the matching */
        LOCAL_FCINFO!(hash_fcinfo, 1);
        /* filled in by fmgr_info */
        let mut hash_proc = MaybeUninit::<FmgrInfo>::uninit();
        /* filled in field by field below */
        let mut hashContext = MaybeUninit::<MCVHashContext>::uninit();
        let hashTable: *mut MCVHashTable_hash;
        let statsProbe: *mut AttStatsSlot;
        let statsHash: *mut AttStatsSlot;
        let hasMatchProbe: *mut bool;
        let hasMatchHash: *mut bool;
        let nvaluesProbe: c_int;
        let nvaluesHash: c_int;

        /* Make sure we build the hash table on the smaller array. */
        if (*sslot1).nvalues >= (*sslot2).nvalues {
            statsProbe = sslot1;
            statsHash = sslot2;
            hasMatchProbe = hasmatch1;
            hasMatchHash = hasmatch2;
            nvaluesProbe = nvalues1;
            nvaluesHash = nvalues2;
        } else {
            /* We'll have to reverse the direction of use of the operator. */
            op_is_reversed = !op_is_reversed;
            statsProbe = sslot2;
            statsHash = sslot1;
            hasMatchProbe = hasmatch2;
            hasMatchHash = hasmatch1;
            nvaluesProbe = nvalues2;
            nvaluesHash = nvalues1;
        }

        /*
         * Build the hash table on the smaller array, using the appropriate
         * hash function for its data type.
         */
        fmgr_info(
            if op_is_reversed { hashLeft } else { hashRight },
            hash_proc.as_mut_ptr(),
        );
        InitFunctionCallInfoData(
            hash_fcinfo,
            hash_proc.as_mut_ptr(),
            1 as c_short,
            collation,
            null_mut(),
            null_mut(),
        );
        (*fcinfo_arg(hash_fcinfo, 0)).isnull = false;

        (*hashContext.as_mut_ptr()).equal_fcinfo = fcinfo;
        (*hashContext.as_mut_ptr()).hash_fcinfo = hash_fcinfo;
        (*hashContext.as_mut_ptr()).op_is_reversed = op_is_reversed;
        (*hashContext.as_mut_ptr()).insert_mode = true;
        get_typlenbyval(
            (*statsHash).valuetype,
            &raw mut (*hashContext.as_mut_ptr()).hash_typlen,
            &raw mut (*hashContext.as_mut_ptr()).hash_typbyval,
        );

        /* the int count is converted to uint32 by argument passing */
        hashTable = MCVHashTable_create(
            CurrentMemoryContext,
            nvaluesHash as uint32,
            hashContext.as_mut_ptr() as *mut c_void,
        );

        let mut i: c_int = 0;
        while i < nvaluesHash {
            let mut found: bool = false;
            let entry: *mut MCVHashEntry = MCVHashTable_insert(
                hashTable,
                *(*statsHash).values.offset(i as isize),
                &raw mut found,
            );

            /*
             * MCVHashTable_insert will only report "found" if the new value
             * is equal to some previous one per datum_image_eq().  That
             * probably shouldn't happen, since we're not expecting duplicates
             * in the MCV list.  If we do find a dup, just ignore it, leaving
             * the hash entry's index pointing at the first occurrence.  That
             * matches the behavior that the non-hashed code path would have.
             */
            if likely(!found) {
                (*entry).index = i;
            }
            i += 1;
        }

        /*
         * Prepare to probe the hash table.  If the probe values are of a
         * different data type, then we need to change hash functions.  (This
         * code relies on the assumption that since we defined SH_STORE_HASH,
         * simplehash.h will never need to compute hash values for existing
         * hash table entries.)
         */
        (*hashContext.as_mut_ptr()).insert_mode = false;
        if hashLeft != hashRight {
            fmgr_info(
                if op_is_reversed { hashRight } else { hashLeft },
                hash_proc.as_mut_ptr(),
            );
            /* Resetting hash_fcinfo is probably unnecessary, but be safe */
            InitFunctionCallInfoData(
                hash_fcinfo,
                hash_proc.as_mut_ptr(),
                1 as c_short,
                collation,
                null_mut(),
                null_mut(),
            );
            (*fcinfo_arg(hash_fcinfo, 0)).isnull = false;
        }

        /* Look up each probe value in turn. */
        let mut i: c_int = 0;
        while i < nvaluesProbe {
            let entry: *mut MCVHashEntry =
                MCVHashTable_lookup(hashTable, *(*statsProbe).values.offset(i as isize));

            /* As in the other code path, skip already-matched hash entries */
            if !entry.is_null() && !*hasMatchHash.offset((*entry).index as isize) {
                *hasMatchProbe.offset(i as isize) = true;
                *hasMatchHash.offset((*entry).index as isize) = *hasMatchProbe.offset(i as isize);
                nmatches += 1;
                /* float4 times float4 is a float4, converted to double for the sum */
                matchprodfreq += (*(*statsHash).numbers.offset((*entry).index as isize)
                    * *(*statsProbe).numbers.offset(i as isize))
                    as f64;
            }
            i += 1;
        }

        MCVHashTable_destroy(hashTable);
    } else {
        /* We're not to use hashing, so do it the O(N^2) way */
        let index1: c_int;
        let index2: c_int;

        /* Set up to supply the values in the order the operator expects */
        if op_is_reversed {
            index1 = 1;
            index2 = 0;
        } else {
            index1 = 0;
            index2 = 1;
        }

        let mut i: c_int = 0;
        while i < nvalues1 {
            (*fcinfo_arg(fcinfo, index1 as usize)).value = *(*sslot1).values.offset(i as isize);

            let mut j: c_int = 0;
            while j < nvalues2 {
                let fresult: Datum;

                if *hasmatch2.offset(j as isize) {
                    j += 1;
                    continue;
                }
                (*fcinfo_arg(fcinfo, index2 as usize)).value = *(*sslot2).values.offset(j as isize);
                (*fcinfo).isnull = false;
                fresult = FunctionCallInvoke(fcinfo);
                if !(*fcinfo).isnull && DatumGetBool(fresult) {
                    *hasmatch2.offset(j as isize) = true;
                    *hasmatch1.offset(i as isize) = *hasmatch2.offset(j as isize);
                    /* float4 times float4 is a float4, converted to double for the sum */
                    matchprodfreq += (*(*sslot1).numbers.offset(i as isize)
                        * *(*sslot2).numbers.offset(j as isize))
                        as f64;
                    nmatches += 1;
                    break;
                }
                j += 1;
            }
            i += 1;
        }
    }

    *p_nmatches = nmatches;
    *p_matchprodfreq = matchprodfreq;
}

/*
 * Support functions for the hash tables used by eqjoinsel_find_matches
 */
unsafe fn hash_mcv(tab: *mut MCVHashTable_hash, key: Datum) -> uint32 {
    let context: *mut MCVHashContext = (*tab).private_data as *mut MCVHashContext;
    let fcinfo: FunctionCallInfo = (*context).hash_fcinfo;
    let fresult: Datum;

    (*fcinfo_arg(fcinfo, 0)).value = key;
    (*fcinfo).isnull = false;
    fresult = FunctionCallInvoke(fcinfo);
    Assert!(!(*fcinfo).isnull);
    DatumGetUInt32(fresult)
}

unsafe fn mcvs_equal(tab: *mut MCVHashTable_hash, key0: Datum, key1: Datum) -> bool {
    let context: *mut MCVHashContext = (*tab).private_data as *mut MCVHashContext;

    if (*context).insert_mode {
        /*
         * During the insertion step, any comparisons will be between two
         * Datums of the hash table's data type, so if the given operator is
         * cross-type it will be the wrong thing to use.  Fortunately, we can
         * use datum_image_eq instead.  The MCV values should all be distinct
         * anyway, so it's mostly pro-forma to compare them at all.
         */
        /* the int16 typlen is converted to int by argument passing */
        datum_image_eq(
            key0,
            key1,
            (*context).hash_typbyval,
            (*context).hash_typlen as c_int,
        )
    } else {
        let fcinfo: FunctionCallInfo = (*context).equal_fcinfo;
        let fresult: Datum;

        /*
         * Apply the operator the correct way around.  Although simplehash.h
         * doesn't document this explicitly, during lookups key0 is from the
         * hash table while key1 is the probe value, so we should compare them
         * in that order only if op_is_reversed.
         */
        if (*context).op_is_reversed {
            (*fcinfo_arg(fcinfo, 0)).value = key0;
            (*fcinfo_arg(fcinfo, 1)).value = key1;
        } else {
            (*fcinfo_arg(fcinfo, 0)).value = key1;
            (*fcinfo_arg(fcinfo, 1)).value = key0;
        }
        (*fcinfo).isnull = false;
        fresult = FunctionCallInvoke(fcinfo);
        !(*fcinfo).isnull && DatumGetBool(fresult)
    }
}

/*
 *		neqjoinsel		- Join selectivity of "!="
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn neqjoinsel(fcinfo: FunctionCallInfo) -> Datum {
    let root: *mut PlannerInfo = PG_GETARG_POINTER(fcinfo, 0) as *mut PlannerInfo;
    let operator: Oid = PG_GETARG_OID(fcinfo, 1);
    let args: *mut List = PG_GETARG_POINTER(fcinfo, 2) as *mut List;
    let jointype: JoinType = PG_GETARG_INT16(fcinfo, 3) as JoinType;
    let sjinfo: *mut SpecialJoinInfo = PG_GETARG_POINTER(fcinfo, 4) as *mut SpecialJoinInfo;
    let collation: Oid = PG_GET_COLLATION(fcinfo);
    let mut result: float8;

    if jointype == JOIN_SEMI || jointype == JOIN_ANTI {
        /*
         * For semi-joins, if there is more than one distinct value in the RHS
         * relation then every non-null LHS row must find a row to join since
         * it can only be equal to one of them.  We'll assume that there is
         * always more than one distinct RHS value for the sake of stability,
         * though in theory we could have special cases for empty RHS
         * (selectivity = 0) and single-distinct-value RHS (selectivity =
         * fraction of LHS that has the same value as the single RHS value).
         *
         * For anti-joins, if we use the same assumption that there is more
         * than one distinct key in the RHS relation, then every non-null LHS
         * row must be suppressed by the anti-join.
         *
         * So either way, the selectivity estimate should be 1 - nullfrac.
         */
        /* filled in by get_join_variables */
        let mut leftvar = MaybeUninit::<VariableStatData>::uninit();
        let mut rightvar = MaybeUninit::<VariableStatData>::uninit();
        let mut reversed: bool = false;
        let statsTuple: HeapTuple;
        let nullfrac: f64;

        get_join_variables(
            root,
            args,
            sjinfo,
            leftvar.as_mut_ptr(),
            rightvar.as_mut_ptr(),
            &raw mut reversed,
        );
        statsTuple = if reversed {
            (*rightvar.as_ptr()).statsTuple
        } else {
            (*leftvar.as_ptr()).statsTuple
        };
        if HeapTupleIsValid(statsTuple) {
            /* the float4 is converted to double by the assignment */
            nullfrac = (*(GETSTRUCT(statsTuple) as Form_pg_statistic)).stanullfrac as f64;
        } else {
            nullfrac = 0.0;
        }
        ReleaseVariableStats(leftvar.as_mut_ptr());
        ReleaseVariableStats(rightvar.as_mut_ptr());

        result = 1.0 - nullfrac;
    } else {
        /*
         * We want 1 - eqjoinsel() where the equality operator is the one
         * associated with this != operator, that is, its negator.
         */
        let eqop: Oid = get_negator(operator);

        if eqop != 0 {
            result = DatumGetFloat8(DirectFunctionCall5Coll(
                Some(eqjoinsel),
                collation,
                PointerGetDatum(root),
                ObjectIdGetDatum(eqop),
                PointerGetDatum(args),
                Int16GetDatum(jointype as int16),
                PointerGetDatum(sjinfo),
            ));
        } else {
            /* Use default selectivity (should we raise an error instead?) */
            result = DEFAULT_EQ_SEL;
        }
        result = 1.0 - result;
    }

    Float8GetDatum(result)
}

/*
 *		scalarltjoinsel - Join selectivity of "<" for scalars
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn scalarltjoinsel(fcinfo: FunctionCallInfo) -> Datum {
    Float8GetDatum(DEFAULT_INEQ_SEL)
}

/*
 *		scalarlejoinsel - Join selectivity of "<=" for scalars
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn scalarlejoinsel(fcinfo: FunctionCallInfo) -> Datum {
    Float8GetDatum(DEFAULT_INEQ_SEL)
}

/*
 *		scalargtjoinsel - Join selectivity of ">" for scalars
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn scalargtjoinsel(fcinfo: FunctionCallInfo) -> Datum {
    Float8GetDatum(DEFAULT_INEQ_SEL)
}

/*
 *		scalargejoinsel - Join selectivity of ">=" for scalars
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn scalargejoinsel(fcinfo: FunctionCallInfo) -> Datum {
    Float8GetDatum(DEFAULT_INEQ_SEL)
}

/*
 * mergejoinscansel			- Scan selectivity of merge join.
 *
 * A merge join will stop as soon as it exhausts either input stream.
 * Therefore, if we can estimate the ranges of both input variables,
 * we can estimate how much of the input will actually be read.  This
 * can have a considerable impact on the cost when using indexscans.
 *
 * Also, we can estimate how much of each input has to be read before the
 * first join pair is found, which will affect the join's startup time.
 *
 * clause should be a clause already known to be mergejoinable.  opfamily,
 * cmptype, and nulls_first specify the sort ordering being used.
 *
 * The outputs are:
 *		*leftstart is set to the fraction of the left-hand variable expected
 *		 to be scanned before the first join pair is found (0 to 1).
 *		*leftend is set to the fraction of the left-hand variable expected
 *		 to be scanned before the join terminates (0 to 1).
 *		*rightstart, *rightend similarly for the right-hand variable.
 */
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn mergejoinscansel(
    root: *mut PlannerInfo,
    clause: *mut Node,
    opfamily: Oid,
    cmptype: CompareType,
    nulls_first: bool,
    leftstart: *mut Selectivity,
    leftend: *mut Selectivity,
    rightstart: *mut Selectivity,
    rightend: *mut Selectivity,
) {
    let left: *mut Node;
    let right: *mut Node;
    /* filled in by examine_variable */
    let mut leftvar = MaybeUninit::<VariableStatData>::uninit();
    let mut rightvar = MaybeUninit::<VariableStatData>::uninit();
    let opmethod: Oid;
    /* set by get_op_opfamily_properties */
    let mut op_strategy: c_int = 0;
    let mut op_lefttype: Oid = InvalidOid;
    let mut op_righttype: Oid = InvalidOid;
    let opno: Oid;
    let collation: Oid;
    let lsortop: Oid;
    let rsortop: Oid;
    let lstatop: Oid;
    let rstatop: Oid;
    let ltop: Oid;
    let leop: Oid;
    let revltop: Oid;
    let revleop: Oid;
    let ltstrat: StrategyNumber;
    let lestrat: StrategyNumber;
    let gtstrat: StrategyNumber;
    let gestrat: StrategyNumber;
    let isgt: bool;
    /* set by get_variable_range */
    let mut leftmin: Datum = 0;
    let mut leftmax: Datum = 0;
    let mut rightmin: Datum = 0;
    let mut rightmax: Datum = 0;
    let mut selec: f64;

    /* Set default results if we can't figure anything out. */
    /* XXX should default "start" fraction be a bit more than 0? */
    *rightstart = 0.0;
    *leftstart = *rightstart;
    *rightend = 1.0;
    *leftend = *rightend;

    /* Deconstruct the merge clause */
    if !is_opclause(clause) {
        return; /* shouldn't happen */
    }
    opno = (*(clause as *mut OpExpr)).opno;
    collation = (*(clause as *mut OpExpr)).inputcollid;
    left = get_leftop(clause as *mut Expr);
    right = get_rightop(clause as *mut Expr);
    if right.is_null() {
        return; /* shouldn't happen */
    }

    /* Look for stats for the inputs */
    examine_variable(root, left, 0, leftvar.as_mut_ptr());
    examine_variable(root, right, 0, rightvar.as_mut_ptr());

    /* every goto fail is a break 'fail */
    'fail: {
        opmethod = get_opfamily_method(opfamily);

        /* Extract the operator's declared left/right datatypes */
        get_op_opfamily_properties(
            opno,
            opfamily,
            false,
            &raw mut op_strategy,
            &raw mut op_lefttype,
            &raw mut op_righttype,
        );
        /* the int strategy is converted to StrategyNumber by argument passing */
        Assert!(
            IndexAmTranslateStrategy(op_strategy as StrategyNumber, opmethod, opfamily, true)
                == COMPARE_EQ
        );

        /*
         * Look up the various operators we need.  If we don't find them all, it
         * probably means the opfamily is broken, but we just fail silently.
         *
         * Note: we expect that pg_statistic histograms will be sorted by the '<'
         * operator, regardless of which sort direction we are considering.
         */
        /* the StrategyNumbers are converted to int16 by argument passing */
        match cmptype {
            COMPARE_LT => {
                isgt = false;
                ltstrat = IndexAmTranslateCompareType(COMPARE_LT, opmethod, opfamily, true);
                lestrat = IndexAmTranslateCompareType(COMPARE_LE, opmethod, opfamily, true);
                if op_lefttype == op_righttype {
                    /* easy case */
                    ltop =
                        get_opfamily_member(opfamily, op_lefttype, op_righttype, ltstrat as int16);
                    leop =
                        get_opfamily_member(opfamily, op_lefttype, op_righttype, lestrat as int16);
                    lsortop = ltop;
                    rsortop = ltop;
                    lstatop = lsortop;
                    rstatop = rsortop;
                    revltop = ltop;
                    revleop = leop;
                } else {
                    ltop =
                        get_opfamily_member(opfamily, op_lefttype, op_righttype, ltstrat as int16);
                    leop =
                        get_opfamily_member(opfamily, op_lefttype, op_righttype, lestrat as int16);
                    lsortop =
                        get_opfamily_member(opfamily, op_lefttype, op_lefttype, ltstrat as int16);
                    rsortop =
                        get_opfamily_member(opfamily, op_righttype, op_righttype, ltstrat as int16);
                    lstatop = lsortop;
                    rstatop = rsortop;
                    revltop =
                        get_opfamily_member(opfamily, op_righttype, op_lefttype, ltstrat as int16);
                    revleop =
                        get_opfamily_member(opfamily, op_righttype, op_lefttype, lestrat as int16);
                }
            }
            COMPARE_GT => {
                /* descending-order case */
                isgt = true;
                ltstrat = IndexAmTranslateCompareType(COMPARE_LT, opmethod, opfamily, true);
                gtstrat = IndexAmTranslateCompareType(COMPARE_GT, opmethod, opfamily, true);
                gestrat = IndexAmTranslateCompareType(COMPARE_GE, opmethod, opfamily, true);
                if op_lefttype == op_righttype {
                    /* easy case */
                    ltop =
                        get_opfamily_member(opfamily, op_lefttype, op_righttype, gtstrat as int16);
                    leop =
                        get_opfamily_member(opfamily, op_lefttype, op_righttype, gestrat as int16);
                    lsortop = ltop;
                    rsortop = ltop;
                    lstatop =
                        get_opfamily_member(opfamily, op_lefttype, op_lefttype, ltstrat as int16);
                    rstatop = lstatop;
                    revltop = ltop;
                    revleop = leop;
                } else {
                    ltop =
                        get_opfamily_member(opfamily, op_lefttype, op_righttype, gtstrat as int16);
                    leop =
                        get_opfamily_member(opfamily, op_lefttype, op_righttype, gestrat as int16);
                    lsortop =
                        get_opfamily_member(opfamily, op_lefttype, op_lefttype, gtstrat as int16);
                    rsortop =
                        get_opfamily_member(opfamily, op_righttype, op_righttype, gtstrat as int16);
                    lstatop =
                        get_opfamily_member(opfamily, op_lefttype, op_lefttype, ltstrat as int16);
                    rstatop =
                        get_opfamily_member(opfamily, op_righttype, op_righttype, ltstrat as int16);
                    revltop =
                        get_opfamily_member(opfamily, op_righttype, op_lefttype, gtstrat as int16);
                    revleop =
                        get_opfamily_member(opfamily, op_righttype, op_lefttype, gestrat as int16);
                }
            }
            _ => {
                break 'fail; /* shouldn't get here */
            }
        }

        if !OidIsValid(lsortop)
            || !OidIsValid(rsortop)
            || !OidIsValid(lstatop)
            || !OidIsValid(rstatop)
            || !OidIsValid(ltop)
            || !OidIsValid(leop)
            || !OidIsValid(revltop)
            || !OidIsValid(revleop)
        {
            break 'fail; /* insufficient info in catalogs */
        }

        /* Try to get ranges of both inputs */
        if !isgt {
            if !get_variable_range(
                root,
                leftvar.as_mut_ptr(),
                lstatop,
                collation,
                &raw mut leftmin,
                &raw mut leftmax,
            ) {
                break 'fail; /* no range available from stats */
            }
            if !get_variable_range(
                root,
                rightvar.as_mut_ptr(),
                rstatop,
                collation,
                &raw mut rightmin,
                &raw mut rightmax,
            ) {
                break 'fail; /* no range available from stats */
            }
        } else {
            /* need to swap the max and min */
            if !get_variable_range(
                root,
                leftvar.as_mut_ptr(),
                lstatop,
                collation,
                &raw mut leftmax,
                &raw mut leftmin,
            ) {
                break 'fail; /* no range available from stats */
            }
            if !get_variable_range(
                root,
                rightvar.as_mut_ptr(),
                rstatop,
                collation,
                &raw mut rightmax,
                &raw mut rightmin,
            ) {
                break 'fail; /* no range available from stats */
            }
        }

        /*
         * Now, the fraction of the left variable that will be scanned is the
         * fraction that's <= the right-side maximum value.  But only believe
         * non-default estimates, else stick with our 1.0.
         */
        selec = scalarineqsel(
            root,
            leop,
            isgt,
            true,
            collation,
            leftvar.as_mut_ptr(),
            rightmax,
            op_righttype,
        );
        if selec != DEFAULT_INEQ_SEL {
            *leftend = selec;
        }

        /* And similarly for the right variable. */
        selec = scalarineqsel(
            root,
            revleop,
            isgt,
            true,
            collation,
            rightvar.as_mut_ptr(),
            leftmax,
            op_lefttype,
        );
        if selec != DEFAULT_INEQ_SEL {
            *rightend = selec;
        }

        /*
         * Only one of the two "end" fractions can really be less than 1.0;
         * believe the smaller estimate and reset the other one to exactly 1.0. If
         * we get exactly equal estimates (as can easily happen with self-joins),
         * believe neither.
         */
        if *leftend > *rightend {
            *leftend = 1.0;
        } else if *leftend < *rightend {
            *rightend = 1.0;
        } else {
            *rightend = 1.0;
            *leftend = *rightend;
        }

        /*
         * Also, the fraction of the left variable that will be scanned before the
         * first join pair is found is the fraction that's < the right-side
         * minimum value.  But only believe non-default estimates, else stick with
         * our own default.
         */
        selec = scalarineqsel(
            root,
            ltop,
            isgt,
            false,
            collation,
            leftvar.as_mut_ptr(),
            rightmin,
            op_righttype,
        );
        if selec != DEFAULT_INEQ_SEL {
            *leftstart = selec;
        }

        /* And similarly for the right variable. */
        selec = scalarineqsel(
            root,
            revltop,
            isgt,
            false,
            collation,
            rightvar.as_mut_ptr(),
            leftmin,
            op_lefttype,
        );
        if selec != DEFAULT_INEQ_SEL {
            *rightstart = selec;
        }

        /*
         * Only one of the two "start" fractions can really be more than zero;
         * believe the larger estimate and reset the other one to exactly 0.0. If
         * we get exactly equal estimates (as can easily happen with self-joins),
         * believe neither.
         */
        if *leftstart < *rightstart {
            *leftstart = 0.0;
        } else if *leftstart > *rightstart {
            *rightstart = 0.0;
        } else {
            *rightstart = 0.0;
            *leftstart = *rightstart;
        }

        /*
         * If the sort order is nulls-first, we're going to have to skip over any
         * nulls too.  These would not have been counted by scalarineqsel, and we
         * can safely add in this fraction regardless of whether we believe
         * scalarineqsel's results or not.  But be sure to clamp the sum to 1.0!
         */
        if nulls_first {
            let mut stats: Form_pg_statistic;

            /* each float4 is converted to double for the addition */
            if HeapTupleIsValid((*leftvar.as_ptr()).statsTuple) {
                stats = GETSTRUCT((*leftvar.as_ptr()).statsTuple) as Form_pg_statistic;
                *leftstart += (*stats).stanullfrac as f64;
                CLAMP_PROBABILITY(leftstart);
                *leftend += (*stats).stanullfrac as f64;
                CLAMP_PROBABILITY(leftend);
            }
            if HeapTupleIsValid((*rightvar.as_ptr()).statsTuple) {
                stats = GETSTRUCT((*rightvar.as_ptr()).statsTuple) as Form_pg_statistic;
                *rightstart += (*stats).stanullfrac as f64;
                CLAMP_PROBABILITY(rightstart);
                *rightend += (*stats).stanullfrac as f64;
                CLAMP_PROBABILITY(rightend);
            }
        }

        /* Disbelieve start >= end, just in case that can happen */
        if *leftstart >= *leftend {
            *leftstart = 0.0;
            *leftend = 1.0;
        }
        if *rightstart >= *rightend {
            *rightstart = 0.0;
            *rightend = 1.0;
        }
    }

    /* fail: */
    ReleaseVariableStats(leftvar.as_mut_ptr());
    ReleaseVariableStats(rightvar.as_mut_ptr());
}

/*
 *	matchingsel -- generic matching-operator selectivity support
 *
 * Use these for any operators that (a) are on data types for which we collect
 * standard statistics, and (b) have behavior for which the default estimate
 * (twice DEFAULT_EQ_SEL) is sane.  Typically that is good for match-like
 * operators.
 */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn matchingsel(fcinfo: FunctionCallInfo) -> Datum {
    let root: *mut PlannerInfo = PG_GETARG_POINTER(fcinfo, 0) as *mut PlannerInfo;
    let operator: Oid = PG_GETARG_OID(fcinfo, 1);
    let args: *mut List = PG_GETARG_POINTER(fcinfo, 2) as *mut List;
    let varRelid: c_int = PG_GETARG_INT32(fcinfo, 3);
    let collation: Oid = PG_GET_COLLATION(fcinfo);
    let selec: f64;

    /* Use generic restriction selectivity logic. */
    selec = generic_restriction_selectivity(
        root,
        operator,
        collation,
        args,
        varRelid,
        DEFAULT_MATCHING_SEL,
    );

    Float8GetDatum(selec as float8)
}

#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn matchingjoinsel(fcinfo: FunctionCallInfo) -> Datum {
    /* Just punt, for the moment. */
    Float8GetDatum(DEFAULT_MATCHING_SEL)
}

/*
 * Helper routine for estimate_num_groups: add an item to a list of
 * GroupVarInfos, but only if it's not known equal to any of the existing
 * entries.
 */
#[repr(C)]
struct GroupVarInfo {
    var: *mut Node,       /* might be an expression, not just a Var */
    rel: *mut RelOptInfo, /* relation it belongs to */
    ndistinct: f64,       /* # distinct values */
    isdefault: bool,      /* true if DEFAULT_NUM_DISTINCT was used */
}

unsafe fn add_unique_group_var(
    root: *mut PlannerInfo,
    mut varinfos: *mut List,
    mut var: *mut Node,
    vardata: *mut VariableStatData,
) -> *mut List {
    let mut varinfo: *mut GroupVarInfo;
    let ndistinct: f64;
    /* set by get_variable_numdistinct */
    let mut isdefault: bool = false;
    let mut lc: *mut ListCell;

    ndistinct = get_variable_numdistinct(vardata, &raw mut isdefault);

    /*
     * The nullingrels bits within the var could cause the same var to be
     * counted multiple times if it's marked with different nullingrels.  They
     * could also prevent us from matching the var to the expressions in
     * extended statistics (see estimate_multivariate_ndistinct).  So strip
     * them out first.
     */
    var = remove_nulling_relids(var, (*root).outer_join_rels, null_mut());

    foreach!(lc, varinfos, lc__state, {
        varinfo = *lfirst(lc) as *mut GroupVarInfo;

        /* Drop exact duplicates */
        if equal(var as *const c_void, (*varinfo).var as *const c_void) {
            return varinfos;
        }

        /*
         * Drop known-equal vars, but only if they belong to different
         * relations (see comments for estimate_num_groups).  We aren't too
         * fussy about the semantics of "equal" here.
         */
        if (*vardata).rel != (*varinfo).rel
            && exprs_known_equal(root, var, (*varinfo).var, InvalidOid)
        {
            if (*varinfo).ndistinct <= ndistinct {
                /* Keep older item, forget new one */
                return varinfos;
            } else {
                /* Delete the older item */
                varinfos = foreach_delete_current!(varinfos, lc__state);
            }
        }
    });

    varinfo = palloc_object::<GroupVarInfo>();

    (*varinfo).var = var;
    (*varinfo).rel = (*vardata).rel;
    (*varinfo).ndistinct = ndistinct;
    (*varinfo).isdefault = isdefault;
    varinfos = lappend(varinfos, varinfo as *mut c_void);
    varinfos
}

/*
 * estimate_num_groups		- Estimate number of groups in a grouped query
 *
 * Given a query having a GROUP BY clause, estimate how many groups there
 * will be --- ie, the number of distinct combinations of the GROUP BY
 * expressions.
 *
 * This routine is also used to estimate the number of rows emitted by
 * a DISTINCT filtering step; that is an isomorphic problem.  (Note:
 * actually, we only use it for DISTINCT when there's no grouping or
 * aggregation ahead of the DISTINCT.)
 *
 * Inputs:
 *	root - the query
 *	groupExprs - list of expressions being grouped by
 *	input_rows - number of rows estimated to arrive at the group/unique
 *		filter step
 *	pgset - NULL, or a List** pointing to a grouping set to filter the
 *		groupExprs against
 *
 * Outputs:
 *	estinfo - When passed as non-NULL, the function will set bits in the
 *		"flags" field in order to provide callers with additional information
 *		about the estimation.  Currently, we only set the SELFLAG_USED_DEFAULT
 *		bit if we used any default values in the estimation.
 *
 * Given the lack of any cross-correlation statistics in the system, it's
 * impossible to do anything really trustworthy with GROUP BY conditions
 * involving multiple Vars.  We should however avoid assuming the worst
 * case (all possible cross-product terms actually appear as groups) since
 * very often the grouped-by Vars are highly correlated.  Our current approach
 * is as follows:
 *	1.  Expressions yielding boolean are assumed to contribute two groups,
 *		independently of their content, and are ignored in the subsequent
 *		steps.  This is mainly because tests like "col IS NULL" break the
 *		heuristic used in step 2 especially badly.
 *	2.  Reduce the given expressions to a list of unique Vars used.  For
 *		example, GROUP BY a, a + b is treated the same as GROUP BY a, b.
 *		It is clearly correct not to count the same Var more than once.
 *		It is also reasonable to treat f(x) the same as x: f() cannot
 *		increase the number of distinct values (unless it is volatile,
 *		which we consider unlikely for grouping), but it probably won't
 *		reduce the number of distinct values much either.
 *		As a special case, if a GROUP BY expression can be matched to an
 *		expressional index for which we have statistics, then we treat the
 *		whole expression as though it were just a Var.
 *	3.  If the list contains Vars of different relations that are known equal
 *		due to equivalence classes, then drop all but one of the Vars from each
 *		known-equal set, keeping the one with smallest estimated # of values
 *		(since the extra values of the others can't appear in joined rows).
 *		Note the reason we only consider Vars of different relations is that
 *		if we considered ones of the same rel, we'd be double-counting the
 *		restriction selectivity of the equality in the next step.
 *	4.  For Vars within a single source rel, we multiply together the numbers
 *		of values, clamp to the number of rows in the rel (divided by 10 if
 *		more than one Var), and then multiply by a factor based on the
 *		selectivity of the restriction clauses for that rel.  When there's
 *		more than one Var, the initial product is probably too high (it's the
 *		worst case) but clamping to a fraction of the rel's rows seems to be a
 *		helpful heuristic for not letting the estimate get out of hand.  (The
 *		factor of 10 is derived from pre-Postgres-7.4 practice.)  The factor
 *		we multiply by to adjust for the restriction selectivity assumes that
 *		the restriction clauses are independent of the grouping, which may not
 *		be a valid assumption, but it's hard to do better.
 *	5.  If there are Vars from multiple rels, we repeat step 4 for each such
 *		rel, and multiply the results together.
 * Note that rels not containing grouped Vars are ignored completely, as are
 * join clauses.  Such rels cannot increase the number of groups, and we
 * assume such clauses do not reduce the number either (somewhat bogus,
 * but we don't have the info to do better).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn estimate_num_groups(
    root: *mut PlannerInfo,
    groupExprs: *mut List,
    mut input_rows: f64,
    pgset: *mut *mut List,
    estinfo: *mut EstimationInfo,
) -> f64 {
    let mut varinfos: *mut List = NIL;
    let mut srf_multiplier: f64 = 1.0;
    let mut numdistinct: f64;
    let mut l: *mut ListCell;
    let mut i: c_int;

    /* Zero the estinfo output parameter, if non-NULL */
    if !estinfo.is_null() {
        memset(estinfo as *mut c_void, 0, size_of::<EstimationInfo>());
    }

    /*
     * We don't ever want to return an estimate of zero groups, as that tends
     * to lead to division-by-zero and other unpleasantness.  The input_rows
     * estimate is usually already at least 1, but clamp it just in case it
     * isn't.
     */
    input_rows = clamp_row_est(input_rows);

    /*
     * If no grouping columns, there's exactly one group.  (This can't happen
     * for normal cases with GROUP BY or DISTINCT, but it is possible for
     * corner cases with set operations.)
     */
    if groupExprs == NIL || (!pgset.is_null() && *pgset == NIL) {
        return 1.0;
    }

    /*
     * Count groups derived from boolean grouping expressions.  For other
     * expressions, find the unique Vars used, treating an expression as a Var
     * if we can find stats for it.  For each one, record the statistical
     * estimate of number of distinct values (total in its table, without
     * regard for filtering).
     */
    numdistinct = 1.0;

    i = 0;
    foreach!(l, groupExprs, {
        let groupexpr: *mut Node = *lfirst(l) as *mut Node;
        let this_srf_multiplier: f64;
        /* filled in by examine_variable */
        let mut vardata = MaybeUninit::<VariableStatData>::uninit();
        let varshere: *mut List;
        let mut l2: *mut ListCell;

        /* is expression in this grouping set? */
        /* i++ is evaluated only when pgset is not NULL */
        if !pgset.is_null()
            && !list_member_int(*pgset, {
                let t = i;
                i += 1;
                t
            })
        {
            continue;
        }

        /*
         * Set-returning functions in grouping columns are a bit problematic.
         * The code below will effectively ignore their SRF nature and come up
         * with a numdistinct estimate as though they were scalar functions.
         * We compensate by scaling up the end result by the largest SRF
         * rowcount estimate.  (This will be an overestimate if the SRF
         * produces multiple copies of any output value, but it seems best to
         * assume the SRF's outputs are distinct.  In any case, it's probably
         * pointless to worry too much about this without much better
         * estimates for SRF output rowcounts than we have today.)
         */
        this_srf_multiplier = expression_returns_set_rows(root, groupexpr);
        if srf_multiplier < this_srf_multiplier {
            srf_multiplier = this_srf_multiplier;
        }

        /* Short-circuit for expressions returning boolean */
        if exprType(groupexpr) == BOOLOID as Oid {
            numdistinct *= 2.0;
            continue;
        }

        /*
         * If examine_variable is able to deduce anything about the GROUP BY
         * expression, treat it as a single variable even if it's really more
         * complicated.
         *
         * XXX This has the consequence that if there's a statistics object on
         * the expression, we don't split it into individual Vars. This
         * affects our selection of statistics in
         * estimate_multivariate_ndistinct, because it's probably better to
         * use more accurate estimate for each expression and treat them as
         * independent, than to combine estimates for the extracted variables
         * when we don't know how that relates to the expressions.
         */
        examine_variable(root, groupexpr, 0, vardata.as_mut_ptr());
        if HeapTupleIsValid((*vardata.as_ptr()).statsTuple) || (*vardata.as_ptr()).isunique {
            varinfos = add_unique_group_var(root, varinfos, groupexpr, vardata.as_mut_ptr());
            ReleaseVariableStats(vardata.as_mut_ptr());
            continue;
        }
        ReleaseVariableStats(vardata.as_mut_ptr());

        /*
         * Else pull out the component Vars.  Handle PlaceHolderVars by
         * recursing into their arguments (effectively assuming that the
         * PlaceHolderVar doesn't change the number of groups, which boils
         * down to ignoring the possible addition of nulls to the result set).
         */
        varshere = pull_var_clause(
            groupexpr,
            PVC_RECURSE_AGGREGATES | PVC_RECURSE_WINDOWFUNCS | PVC_RECURSE_PLACEHOLDERS,
        );

        /*
         * If we find any variable-free GROUP BY item, then either it is a
         * constant (and we can ignore it) or it contains a volatile function;
         * in the latter case we punt and assume that each input row will
         * yield a distinct group.
         */
        if varshere == NIL {
            if contain_volatile_functions(groupexpr) {
                return input_rows;
            }
            continue;
        }

        /*
         * Else add variables to varinfos list
         */
        foreach!(l2, varshere, {
            let var: *mut Node = *lfirst(l2) as *mut Node;

            examine_variable(root, var, 0, vardata.as_mut_ptr());
            varinfos = add_unique_group_var(root, varinfos, var, vardata.as_mut_ptr());
            ReleaseVariableStats(vardata.as_mut_ptr());
        });
    });

    /*
     * If now no Vars, we must have an all-constant or all-boolean GROUP BY
     * list.
     */
    if varinfos == NIL {
        /* Apply SRF multiplier as we would do in the long path */
        numdistinct *= srf_multiplier;
        /* Round off */
        numdistinct = ceil(numdistinct);
        /* Guard against out-of-range answers */
        if numdistinct > input_rows {
            numdistinct = input_rows;
        }
        if numdistinct < 1.0 {
            numdistinct = 1.0;
        }
        return numdistinct;
    }

    /*
     * Group Vars by relation and estimate total numdistinct.
     *
     * For each iteration of the outer loop, we process the frontmost Var in
     * varinfos, plus all other Vars in the same relation.  We remove these
     * Vars from the newvarinfos list for the next iteration. This is the
     * easiest way to group Vars of same rel together.
     */
    loop {
        let varinfo1: *mut GroupVarInfo = *linitial(varinfos) as *mut GroupVarInfo;
        let rel: *mut RelOptInfo = (*varinfo1).rel;
        /* the int constant is converted to double by the initialization */
        let mut reldistinct: f64 = 1.0;
        let mut relmaxndistinct: f64 = reldistinct;
        let mut relvarcount: c_int = 0;
        let mut newvarinfos: *mut List = NIL;
        let mut relvarinfos: *mut List = NIL;

        /*
         * Split the list of varinfos in two - one for the current rel, one
         * for remaining Vars on other rels.
         */
        relvarinfos = lappend(relvarinfos, varinfo1 as *mut c_void);
        for_each_from!(l, varinfos, 1, {
            let varinfo2: *mut GroupVarInfo = *lfirst(l) as *mut GroupVarInfo;

            if (*varinfo2).rel == (*varinfo1).rel {
                /* varinfos on current rel */
                relvarinfos = lappend(relvarinfos, varinfo2 as *mut c_void);
            } else {
                /* not time to process varinfo2 yet */
                newvarinfos = lappend(newvarinfos, varinfo2 as *mut c_void);
            }
        });

        /*
         * Get the numdistinct estimate for the Vars of this rel.  We
         * iteratively search for multivariate n-distinct with maximum number
         * of vars; assuming that each var group is independent of the others,
         * we multiply them together.  Any remaining relvarinfos after no more
         * multivariate matches are found are assumed independent too, so
         * their individual ndistinct estimates are multiplied also.
         *
         * While iterating, count how many separate numdistinct values we
         * apply.  We apply a fudge factor below, but only if we multiplied
         * more than one such values.
         */
        while !relvarinfos.is_null() {
            /* set by estimate_multivariate_ndistinct */
            let mut mvndistinct: f64 = 0.0;

            if estimate_multivariate_ndistinct(
                root,
                rel,
                &raw mut relvarinfos,
                &raw mut mvndistinct,
            ) {
                reldistinct *= mvndistinct;
                if relmaxndistinct < mvndistinct {
                    relmaxndistinct = mvndistinct;
                }
                relvarcount += 1;
            } else {
                foreach!(l, relvarinfos, {
                    let varinfo2: *mut GroupVarInfo = *lfirst(l) as *mut GroupVarInfo;

                    reldistinct *= (*varinfo2).ndistinct;
                    if relmaxndistinct < (*varinfo2).ndistinct {
                        relmaxndistinct = (*varinfo2).ndistinct;
                    }
                    relvarcount += 1;

                    /*
                     * When varinfo2's isdefault is set then we'd better set
                     * the SELFLAG_USED_DEFAULT bit in the EstimationInfo.
                     */
                    if !estinfo.is_null() && (*varinfo2).isdefault {
                        /* the int constant is converted to uint32 */
                        (*estinfo).flags |= SELFLAG_USED_DEFAULT as uint32;
                    }
                });

                /* we're done with this relation */
                relvarinfos = NIL;
            }
        }

        /*
         * Sanity check --- don't divide by zero if empty relation.
         */
        Assert!(IS_SIMPLE_REL(rel));
        if (*rel).tuples > 0.0 {
            /*
             * Clamp to size of rel, or size of rel / 10 if multiple Vars. The
             * fudge factor is because the Vars are probably correlated but we
             * don't know by how much.  We should never clamp to less than the
             * largest ndistinct value for any of the Vars, though, since
             * there will surely be at least that many groups.
             */
            let mut clamp: f64 = (*rel).tuples;

            if relvarcount > 1 {
                clamp *= 0.1;
                if clamp < relmaxndistinct {
                    clamp = relmaxndistinct;
                    /* for sanity in case some ndistinct is too large: */
                    if clamp > (*rel).tuples {
                        clamp = (*rel).tuples;
                    }
                }
            }
            if reldistinct > clamp {
                reldistinct = clamp;
            }

            /*
             * Update the estimate based on the restriction selectivity,
             * guarding against division by zero when reldistinct is zero.
             * Also skip this if we know that we are returning all rows.
             */
            if reldistinct > 0.0 && (*rel).rows < (*rel).tuples {
                /*
                 * Given a table containing N rows with n distinct values in a
                 * uniform distribution, if we select p rows at random then
                 * the expected number of distinct values selected is
                 *
                 * n * (1 - product((N-N/n-i)/(N-i), i=0..p-1))
                 *
                 * = n * (1 - (N-N/n)! / (N-N/n-p)! * (N-p)! / N!)
                 *
                 * See "Approximating block accesses in database
                 * organizations", S. B. Yao, Communications of the ACM,
                 * Volume 20 Issue 4, April 1977 Pages 260-261.
                 *
                 * Alternatively, re-arranging the terms from the factorials,
                 * this may be written as
                 *
                 * n * (1 - product((N-p-i)/(N-i), i=0..N/n-1))
                 *
                 * This form of the formula is more efficient to compute in
                 * the common case where p is larger than N/n.  Additionally,
                 * as pointed out by Dell'Era, if i << N for all terms in the
                 * product, it can be approximated by
                 *
                 * n * (1 - ((N-p)/N)^(N/n))
                 *
                 * See "Expected distinct values when selecting from a bag
                 * without replacement", Alberto Dell'Era,
                 * http://www.adellera.it/investigations/distinct_balls/.
                 *
                 * The condition i << N is equivalent to n >> 1, so this is a
                 * good approximation when the number of distinct values in
                 * the table is large.  It turns out that this formula also
                 * works well even when n is small.
                 */
                /* the int 1 is converted to double for the subtraction */
                reldistinct *= 1.0
                    - pow(
                        ((*rel).tuples - (*rel).rows) / (*rel).tuples,
                        (*rel).tuples / reldistinct,
                    );
            }
            reldistinct = clamp_row_est(reldistinct);

            /*
             * Update estimate of total distinct groups.
             */
            numdistinct *= reldistinct;
        }

        varinfos = newvarinfos;
        if varinfos == NIL {
            break;
        }
    }

    /* Now we can account for the effects of any SRFs */
    numdistinct *= srf_multiplier;

    /* Round off */
    numdistinct = ceil(numdistinct);

    /* Guard against out-of-range answers */
    if numdistinct > input_rows {
        numdistinct = input_rows;
    }
    if numdistinct < 1.0 {
        numdistinct = 1.0;
    }

    numdistinct
}

/*
 * Try to estimate the bucket size of the hash join inner side when the join
 * condition contains two or more clauses by employing extended statistics.
 *
 * The main idea of this approach is that the distinct value generated by
 * multivariate estimation on two or more columns would provide less bucket size
 * than estimation on one separate column.
 *
 * IMPORTANT: It is crucial to synchronize the approach of combining different
 * estimations with the caller's method.
 *
 * Return a list of clauses that didn't fetch any extended statistics.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)] /* inner, as in the C */
pub unsafe extern "C" fn estimate_multivariate_bucketsize(
    root: *mut PlannerInfo,
    inner: *mut RelOptInfo,
    hashclauses: *mut List,
    innerbucketsize: *mut Selectivity,
) -> *mut List {
    let mut clauses: *mut List;
    let mut otherclauses: *mut List;
    let mut ndistinct: f64;

    if list_length(hashclauses) <= 1 {
        /*
         * Nothing to do for a single clause.  Could we employ univariate
         * extended stat here?
         */
        return hashclauses;
    }

    /* "clauses" is the list of hashclauses we've not dealt with yet */
    clauses = list_copy(hashclauses);
    /* "otherclauses" holds clauses we are going to return to caller */
    otherclauses = NIL;
    /* current estimate of ndistinct */
    ndistinct = 1.0;
    while clauses != NIL {
        let mut lc: *mut ListCell;
        let mut relid: c_int = -1;
        let mut varinfos: *mut List = NIL;
        let mut origin_rinfos: *mut List = NIL;
        /* set by estimate_multivariate_ndistinct */
        let mut mvndistinct: f64 = 0.0;
        let origin_varinfos: *mut List;
        let mut group_relid: c_int = -1;
        let mut group_rel: *mut RelOptInfo = null_mut();
        let mut lc1: *mut ListCell;
        let mut lc2: *mut ListCell;

        /*
         * Find clauses, referencing the same single base relation and try to
         * estimate such a group with extended statistics.  Create varinfo for
         * an approved clause, push it to otherclauses, if it can't be
         * estimated here or ignore to process at the next iteration.
         */
        foreach!(lc, clauses, lc__state, {
            let rinfo: *mut RestrictInfo = lfirst_node::<RestrictInfo>(T_RestrictInfo, lc);
            let mut expr: *mut Node;
            let relids: Relids;
            let mut varinfo: *mut GroupVarInfo;

            /*
             * Find the inner side of the join, which we need to estimate the
             * number of buckets.  Use outer_is_left because the
             * clause_sides_match_join routine has called on hash clauses.
             */
            relids = if (*rinfo).outer_is_left {
                (*rinfo).right_relids
            } else {
                (*rinfo).left_relids
            };
            expr = if (*rinfo).outer_is_left {
                get_rightop((*rinfo).clause)
            } else {
                get_leftop((*rinfo).clause)
            };

            if bms_get_singleton_member(relids, &raw mut relid)
                && (**(*root).simple_rel_array.offset(relid as isize)).statlist != NIL
            {
                let mut is_duplicate: bool = false;

                /*
                 * This inner-side expression references only one relation.
                 * Extended statistics on this clause can exist.
                 */
                if group_relid < 0 {
                    let rte: *mut RangeTblEntry = *(*root).simple_rte_array.offset(relid as isize);

                    if rte.is_null()
                        || ((*rte).relkind != RELKIND_RELATION as c_char
                            && (*rte).relkind != RELKIND_MATVIEW as c_char
                            && (*rte).relkind != RELKIND_FOREIGN_TABLE as c_char
                            && (*rte).relkind != RELKIND_PARTITIONED_TABLE as c_char)
                    {
                        /* Extended statistics can't exist in principle */
                        otherclauses = lappend(otherclauses, rinfo as *mut c_void);
                        clauses = foreach_delete_current!(clauses, lc__state);
                        continue;
                    }

                    group_relid = relid;
                    group_rel = *(*root).simple_rel_array.offset(relid as isize);
                } else if group_relid != relid {
                    /*
                     * Being in the group forming state we don't need other
                     * clauses.
                     */
                    continue;
                }

                /*
                 * We're going to add the new clause to the varinfos list.  We
                 * might re-use add_unique_group_var(), but we don't do so for
                 * two reasons.
                 *
                 * 1) We must keep the origin_rinfos list ordered exactly the
                 * same way as varinfos.
                 *
                 * 2) add_unique_group_var() is designed for
                 * estimate_num_groups(), where a larger number of groups is
                 * worse.   While estimating the number of hash buckets, we
                 * have the opposite: a lesser number of groups is worse.
                 * Therefore, we don't have to remove "known equal" vars: the
                 * removed var may valuably contribute to the multivariate
                 * statistics to grow the number of groups.
                 */

                /*
                 * Clear nullingrels to correctly match hash keys.  See
                 * add_unique_group_var()'s comment for details.
                 */
                expr = remove_nulling_relids(expr, (*root).outer_join_rels, null_mut());

                /*
                 * Detect and exclude exact duplicates from the list of hash
                 * keys (like add_unique_group_var does).
                 */
                foreach!(lc1, varinfos, {
                    varinfo = *lfirst(lc1) as *mut GroupVarInfo;

                    if !equal(expr as *const c_void, (*varinfo).var as *const c_void) {
                        continue;
                    }

                    is_duplicate = true;
                    break;
                });

                if is_duplicate {
                    /*
                     * Skip exact duplicates. Adding them to the otherclauses
                     * list also doesn't make sense.
                     */
                    continue;
                }

                /*
                 * Initialize GroupVarInfo.  We only use it to call
                 * estimate_multivariate_ndistinct(), which doesn't care about
                 * ndistinct and isdefault fields.  Thus, skip these fields.
                 */
                varinfo = palloc0_object::<GroupVarInfo>();
                (*varinfo).var = expr;
                (*varinfo).rel = *(*root).simple_rel_array.offset(relid as isize);
                varinfos = lappend(varinfos, varinfo as *mut c_void);

                /*
                 * Remember the link to RestrictInfo for the case the clause
                 * is failed to be estimated.
                 */
                origin_rinfos = lappend(origin_rinfos, rinfo as *mut c_void);
            } else {
                /* This clause can't be estimated with extended statistics */
                otherclauses = lappend(otherclauses, rinfo as *mut c_void);
            }

            clauses = foreach_delete_current!(clauses, lc__state);
        });

        if list_length(varinfos) < 2 {
            /*
             * Multivariate statistics doesn't apply to single columns except
             * for expressions, but it has not been implemented yet.
             */
            otherclauses = list_concat(otherclauses, origin_rinfos);
            list_free_deep(varinfos);
            list_free(origin_rinfos);
            continue;
        }

        Assert!(!group_rel.is_null());

        /* Employ the extended statistics. */
        origin_varinfos = varinfos;
        loop {
            let estimated: bool = estimate_multivariate_ndistinct(
                root,
                group_rel,
                &raw mut varinfos,
                &raw mut mvndistinct,
            );

            if !estimated {
                break;
            }

            /*
             * We've got an estimation.  Use ndistinct value in a consistent
             * way - according to the caller's logic (see
             * final_cost_hashjoin).
             */
            if ndistinct < mvndistinct {
                ndistinct = mvndistinct;
            }
            Assert!(ndistinct >= 1.0);
        }

        Assert!(list_length(origin_varinfos) == list_length(origin_rinfos));

        /* Collect unmatched clauses as otherclauses. */
        forboth!(lc1, origin_varinfos, lc2, origin_rinfos, {
            let vinfo: *mut GroupVarInfo = *lfirst(lc1) as *mut GroupVarInfo;

            if !list_member_ptr(varinfos, vinfo as *const c_void) {
                /* Already estimated */
                continue;
            }

            /* Can't be estimated here - push to the returning list */
            otherclauses = lappend(otherclauses, *lfirst(lc2));
        });
    }

    *innerbucketsize = 1.0 / ndistinct;
    otherclauses
}

/*
 * Estimate hash bucket statistics when the specified expression is used
 * as a hash key for the given number of buckets.
 *
 * This attempts to determine two values:
 *
 * 1. The frequency of the most common value of the expression (returns
 * zero into *mcv_freq if we can't get that).  This will be frequency
 * relative to the entire underlying table.
 *
 * 2. The "bucketsize fraction", ie, average number of entries in a bucket
 * divided by total number of tuples to be hashed.
 *
 * XXX This is really pretty bogus since we're effectively assuming that the
 * distribution of hash keys will be the same after applying restriction
 * clauses as it was in the underlying relation.  However, we are not nearly
 * smart enough to figure out how the restrict clauses might change the
 * distribution, so this will have to do for now.
 *
 * We are passed the number of buckets the executor will use for the given
 * input relation.  If the data were perfectly distributed, with the same
 * number of tuples going into each available bucket, then the bucketsize
 * fraction would be 1/nbuckets.  But this happy state of affairs will occur
 * only if (a) there are at least nbuckets distinct data values, and (b)
 * we have a not-too-skewed data distribution.  Otherwise the buckets will
 * be nonuniformly occupied.  If the other relation in the join has a key
 * distribution similar to this one's, then the most-loaded buckets are
 * exactly those that will be probed most often.  Therefore, the "average"
 * bucket size for costing purposes should really be taken as something close
 * to the "worst case" bucket size.  We try to estimate this by adjusting the
 * fraction if there are too few distinct data values, and then clamping to
 * at least the bucket size implied by the most common value's frequency.
 *
 * If no statistics are available, use a default estimate of 0.1.  This will
 * discourage use of a hash rather strongly if the inner relation is large,
 * which is what we want.  We do not want to hash unless we know that the
 * inner rel is well-dispersed (or the alternatives seem much worse).
 *
 * The caller should also check that the mcv_freq is not so large that the
 * most common value would by itself require an impractically large bucket.
 * In a hash join, the executor can split buckets if they get too big, but
 * obviously that doesn't help for a bucket that contains many duplicates of
 * the same value.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn estimate_hash_bucket_stats(
    root: *mut PlannerInfo,
    hashkey: *mut Node,
    nbuckets: f64,
    mcv_freq: *mut Selectivity,
    bucketsize_frac: *mut Selectivity,
) {
    /* filled in by examine_variable */
    let mut vardata = MaybeUninit::<VariableStatData>::uninit();
    let mut estfract: f64;
    let mut ndistinct: f64;
    /* set by get_variable_numdistinct */
    let mut isdefault: bool = false;
    /* filled in by get_attstatsslot */
    let mut sslot = MaybeUninit::<AttStatsSlot>::uninit();

    examine_variable(root, hashkey, 0, vardata.as_mut_ptr());

    /* Initialize *mcv_freq to "unknown" */
    *mcv_freq = 0.0;

    /* Look up the frequency of the most common value, if available */
    if HeapTupleIsValid((*vardata.as_ptr()).statsTuple) {
        if get_attstatsslot(
            sslot.as_mut_ptr(),
            (*vardata.as_ptr()).statsTuple,
            STATISTIC_KIND_MCV,
            InvalidOid,
            ATTSTATSSLOT_NUMBERS,
        ) {
            /*
             * The first MCV stat is for the most common value.
             */
            if (*sslot.as_ptr()).nnumbers > 0 {
                /* the float4 is converted to double by the assignment */
                *mcv_freq = *(*sslot.as_ptr()).numbers.offset(0) as f64;
            }
            free_attstatsslot(sslot.as_mut_ptr());
        } else if get_attstatsslot(
            sslot.as_mut_ptr(),
            (*vardata.as_ptr()).statsTuple,
            STATISTIC_KIND_HISTOGRAM,
            InvalidOid,
            0,
        ) {
            /*
             * If there are no recorded MCVs, but we do have a histogram, then
             * assume that ANALYZE determined that the column is unique.
             */
            if !(*vardata.as_ptr()).rel.is_null() && (*(*vardata.as_ptr()).rel).tuples > 0.0 {
                *mcv_freq = 1.0 / (*(*vardata.as_ptr()).rel).tuples;
            }
        }
    }

    /* Get number of distinct values */
    ndistinct = get_variable_numdistinct(vardata.as_mut_ptr(), &raw mut isdefault);

    /*
     * If ndistinct isn't real, punt.  We normally return 0.1, but if the
     * mcv_freq is known to be even higher than that, use it instead.
     */
    if isdefault {
        *bucketsize_frac = Max(0.1, *mcv_freq) as Selectivity;
        ReleaseVariableStats(vardata.as_mut_ptr());
        return;
    }

    /*
     * Adjust ndistinct to account for restriction clauses.  Observe we are
     * assuming that the data distribution is affected uniformly by the
     * restriction clauses!
     *
     * XXX Possibly better way, but much more expensive: multiply by
     * selectivity of rel's restriction clauses that mention the target Var.
     */
    if !(*vardata.as_ptr()).rel.is_null() && (*(*vardata.as_ptr()).rel).tuples > 0.0 {
        ndistinct *= (*(*vardata.as_ptr()).rel).rows / (*(*vardata.as_ptr()).rel).tuples;
        ndistinct = clamp_row_est(ndistinct);
    }

    /*
     * Initial estimate of bucketsize fraction is 1/nbuckets as long as the
     * number of buckets is less than the expected number of distinct values;
     * otherwise it is 1/ndistinct.
     */
    if ndistinct > nbuckets {
        estfract = 1.0 / nbuckets;
    } else {
        estfract = 1.0 / ndistinct;
    }

    /*
     * Clamp the bucketsize fraction to be not less than the MCV frequency,
     * since whichever bucket the MCV values end up in will have at least that
     * size.  This has no effect if *mcv_freq is still zero.
     */
    estfract = Max(estfract, *mcv_freq);

    *bucketsize_frac = estfract as Selectivity;

    ReleaseVariableStats(vardata.as_mut_ptr());
}

/*
 * estimate_hashagg_tablesize
 *	  estimate the number of bytes that a hash aggregate hashtable will
 *	  require based on the agg_costs, path width and number of groups.
 *
 * We return the result as "double" to forestall any possible overflow
 * problem in the multiplication by dNumGroups.
 *
 * XXX this may be over-estimating the size now that hashagg knows to omit
 * unneeded columns from the hashtable.  Also for mixed-mode grouping sets,
 * grouping columns not in the hashed set are counted here even though hashagg
 * won't store them.  Is this a problem?
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn estimate_hashagg_tablesize(
    root: *mut PlannerInfo,
    path: *mut Path,
    agg_costs: *const AggClauseCosts,
    dNumGroups: f64,
) -> f64 {
    let hashentrysize: Size;

    /* the int32 width is converted to Size by argument passing */
    hashentrysize = hash_agg_entry_size(
        list_length((*root).aggtransinfos),
        (*(*path).pathtarget).width as Size,
        (*agg_costs).transitionSpace,
    );

    /*
     * Note that this disregards the effect of fill-factor and growth policy
     * of the hash table.  That's probably ok, given that the default
     * fill-factor is relatively high.  It'd be hard to meaningfully factor in
     * "double-in-size" growth policies here.
     */
    /* the Size is converted to double for the multiplication */
    hashentrysize as f64 * dNumGroups
}

/*-------------------------------------------------------------------------
 *
 * Support routines
 *
 *-------------------------------------------------------------------------
 */

/*
 * Find the best matching ndistinct extended statistics for the given list of
 * GroupVarInfos.
 *
 * Callers must ensure that the given GroupVarInfos all belong to 'rel' and
 * the GroupVarInfos list does not contain any duplicate Vars or expressions.
 *
 * When statistics are found that match > 1 of the given GroupVarInfo, the
 * *ndistinct parameter is set according to the ndistinct estimate and a new
 * list is built with the matching GroupVarInfos removed, which is output via
 * the *varinfos parameter before returning true.  When no matching stats are
 * found, false is returned and the *varinfos and *ndistinct parameters are
 * left untouched.
 */
unsafe fn estimate_multivariate_ndistinct(
    root: *mut PlannerInfo,
    rel: *mut RelOptInfo,
    varinfos: *mut *mut List,
    ndistinct: *mut f64,
) -> bool {
    pg_func!(estimate_multivariate_ndistinct);
    let mut lc: *mut ListCell;
    let mut nmatches_vars: c_int;
    let mut nmatches_exprs: c_int;
    let mut statOid: Oid = InvalidOid;
    let stats: *mut MVNDistinct;
    let mut matched_info: *mut StatisticExtInfo = null_mut();
    let rte: *mut RangeTblEntry = planner_rt_fetch((*rel).relid, root);

    /* bail out immediately if the table has no extended statistics */
    if (*rel).statlist.is_null() {
        return false;
    }

    /* look for the ndistinct statistics object matching the most vars */
    nmatches_vars = 0; /* we require at least two matches */
    nmatches_exprs = 0;
    foreach!(lc, (*rel).statlist, {
        let mut lc2: *mut ListCell;
        let info: *mut StatisticExtInfo = *lfirst(lc) as *mut StatisticExtInfo;
        let mut nshared_vars: c_int = 0;
        let mut nshared_exprs: c_int = 0;

        /* skip statistics of other kinds */
        if (*info).kind != STATS_EXT_NDISTINCT as c_char {
            continue;
        }

        /* skip statistics with mismatching stxdinherit value */
        if (*info).inherit != (*rte).inh {
            continue;
        }

        /*
         * Determine how many expressions (and variables in non-matched
         * expressions) match. We'll then use these numbers to pick the
         * statistics object that best matches the clauses.
         */
        foreach!(lc2, *varinfos, {
            let mut lc3: *mut ListCell;
            let varinfo: *mut GroupVarInfo = *lfirst(lc2) as *mut GroupVarInfo;
            let attnum: AttrNumber;

            Assert!((*varinfo).rel == rel);

            /* simple Var, search in statistics keys directly */
            if IsA((*varinfo).var, T_Var) {
                attnum = (*((*varinfo).var as *mut Var)).varattno;

                /*
                 * Ignore system attributes - we don't support statistics on
                 * them, so can't match them (and it'd fail as the values are
                 * negative).
                 */
                if !AttrNumberIsForUserDefinedAttr(attnum) {
                    continue;
                }

                /* the AttrNumber is converted to int by argument passing */
                if bms_is_member(attnum as c_int, (*info).keys) {
                    nshared_vars += 1;
                }

                continue;
            }

            /* expression - see if it's in the statistics object */
            foreach!(lc3, (*info).exprs, {
                let expr: *mut Node = *lfirst(lc3) as *mut Node;

                if equal((*varinfo).var as *const c_void, expr as *const c_void) {
                    nshared_exprs += 1;
                    break;
                }
            });
        });

        /*
         * The ndistinct extended statistics contain estimates for a minimum
         * of pairs of columns which the statistics are defined on and
         * certainly not single columns.  Here we skip unless we managed to
         * match to at least two columns.
         */
        if nshared_vars + nshared_exprs < 2 {
            continue;
        }

        /*
         * Check if these statistics are a better match than the previous best
         * match and if so, take note of the StatisticExtInfo.
         *
         * The statslist is sorted by statOid, so the StatisticExtInfo we
         * select as the best match is deterministic even when multiple sets
         * of statistics match equally as well.
         */
        if (nshared_exprs > nmatches_exprs)
            || ((nshared_exprs == nmatches_exprs) && (nshared_vars > nmatches_vars))
        {
            statOid = (*info).statOid;
            nmatches_vars = nshared_vars;
            nmatches_exprs = nshared_exprs;
            matched_info = info;
        }
    });

    /* No match? */
    if statOid == InvalidOid {
        return false;
    }

    Assert!(nmatches_vars + nmatches_exprs > 1);

    stats = statext_ndistinct_load(statOid, (*rte).inh);

    /*
     * If we have a match, search it for the specific item that matches (there
     * must be one), and construct the output values.
     */
    if !stats.is_null() {
        let mut i: c_int;
        let mut newlist: *mut List = NIL;
        let mut item: *mut MVNDistinctItem = null_mut();
        let mut lc2: *mut ListCell;
        let mut matched: *mut Bitmapset = null_mut();
        let attnum_offset: AttrNumber;

        /*
         * How much we need to offset the attnums? If there are no
         * expressions, no offset is needed. Otherwise offset enough to move
         * the lowest one (which is equal to number of expressions) to 1.
         */
        if !(*matched_info).exprs.is_null() {
            /* the int is converted to AttrNumber by the assignment */
            attnum_offset = (list_length((*matched_info).exprs) + 1) as AttrNumber;
        } else {
            attnum_offset = 0;
        }

        /* see what actually matched */
        foreach!(lc2, *varinfos, {
            let mut lc3: *mut ListCell;
            let mut idx: c_int;
            let mut found: bool = false;

            let varinfo: *mut GroupVarInfo = *lfirst(lc2) as *mut GroupVarInfo;

            /*
             * Process a simple Var expression, by matching it to keys
             * directly. If there's a matching expression, we'll try matching
             * it later.
             */
            if IsA((*varinfo).var, T_Var) {
                let mut attnum: AttrNumber = (*((*varinfo).var as *mut Var)).varattno;

                /*
                 * Ignore expressions on system attributes. Can't rely on the
                 * bms check for negative values.
                 */
                if !AttrNumberIsForUserDefinedAttr(attnum) {
                    continue;
                }

                /* Is the variable covered by the statistics object? */
                if !bms_is_member(attnum as c_int, (*matched_info).keys) {
                    continue;
                }

                /* computed in int, converted to AttrNumber by the assignment */
                attnum = (attnum as c_int + attnum_offset as c_int) as AttrNumber;

                /* ensure sufficient offset */
                Assert!(AttrNumberIsForUserDefinedAttr(attnum));

                matched = bms_add_member(matched, attnum as c_int);

                found = true;
            }

            /*
             * XXX Maybe we should allow searching the expressions even if we
             * found an attribute matching the expression? That would handle
             * trivial expressions like "(a)" but it seems fairly useless.
             */
            if found {
                continue;
            }

            /* expression - see if it's in the statistics object */
            idx = 0;
            foreach!(lc3, (*matched_info).exprs, {
                let expr: *mut Node = *lfirst(lc3) as *mut Node;

                if equal((*varinfo).var as *const c_void, expr as *const c_void) {
                    /* the int is converted to AttrNumber by the initialization */
                    let mut attnum: AttrNumber = (-(idx + 1)) as AttrNumber;

                    /* computed in int, converted to AttrNumber by the assignment */
                    attnum = (attnum as c_int + attnum_offset as c_int) as AttrNumber;

                    /* ensure sufficient offset */
                    Assert!(AttrNumberIsForUserDefinedAttr(attnum));

                    matched = bms_add_member(matched, attnum as c_int);

                    /* there should be just one matching expression */
                    break;
                }

                idx += 1;
            });
        });

        /* Find the specific item that exactly matches the combination */
        i = 0;
        /* the int index is converted to uint32 for the comparison with nitems */
        while (i as uint32) < (*stats).nitems {
            let mut j: c_int;
            let tmpitem: *mut MVNDistinctItem = (&raw mut (*stats).items)
                .cast::<MVNDistinctItem>()
                .offset(i as isize);

            if (*tmpitem).nattributes != bms_num_members(matched) {
                i += 1;
                continue;
            }

            /* assume it's the right item */
            item = tmpitem;

            /* check that all item attributes/expressions fit the match */
            j = 0;
            while j < (*tmpitem).nattributes {
                let mut attnum: AttrNumber = *(*tmpitem).attributes.offset(j as isize);

                /*
                 * Thanks to how we constructed the matched bitmap above, we
                 * can just offset all attnums the same way.
                 */
                /* computed in int, converted to AttrNumber by the assignment */
                attnum = (attnum as c_int + attnum_offset as c_int) as AttrNumber;

                if !bms_is_member(attnum as c_int, matched) {
                    /* nah, it's not this item */
                    item = null_mut();
                    break;
                }
                j += 1;
            }

            /*
             * If the item has all the matched attributes, we know it's the
             * right one - there can't be a better one. matching more.
             */
            if !item.is_null() {
                break;
            }
            i += 1;
        }

        /*
         * Make sure we found an item. There has to be one, because ndistinct
         * statistics includes all combinations of attributes.
         */
        if item.is_null() {
            elog!(ERROR, "corrupt MVNDistinct entry");
        }

        /* Form the output varinfo list, keeping only unmatched ones */
        foreach!(lc, *varinfos, {
            let varinfo: *mut GroupVarInfo = *lfirst(lc) as *mut GroupVarInfo;
            let mut lc3: *mut ListCell;
            let mut found: bool = false;

            /*
             * Let's look at plain variables first, because it's the most
             * common case and the check is quite cheap. We can simply get the
             * attnum and check (with an offset) matched bitmap.
             */
            if IsA((*varinfo).var, T_Var) {
                let mut attnum: AttrNumber = (*((*varinfo).var as *mut Var)).varattno;

                /*
                 * If it's a system attribute, we're done. We don't support
                 * extended statistics on system attributes, so it's clearly
                 * not matched. Just keep the expression and continue.
                 */
                if !AttrNumberIsForUserDefinedAttr(attnum) {
                    newlist = lappend(newlist, varinfo as *mut c_void);
                    continue;
                }

                /* apply the same offset as above */
                /* computed in int, converted to AttrNumber by the assignment */
                attnum = (attnum as c_int + attnum_offset as c_int) as AttrNumber;

                /* if it's not matched, keep the varinfo */
                if !bms_is_member(attnum as c_int, matched) {
                    newlist = lappend(newlist, varinfo as *mut c_void);
                }

                /* The rest of the loop deals with complex expressions. */
                continue;
            }

            /*
             * Process complex expressions, not just simple Vars.
             *
             * First, we search for an exact match of an expression. If we
             * find one, we can just discard the whole GroupVarInfo, with all
             * the variables we extracted from it.
             *
             * Otherwise we inspect the individual vars, and try matching it
             * to variables in the item.
             */
            foreach!(lc3, (*matched_info).exprs, {
                let expr: *mut Node = *lfirst(lc3) as *mut Node;

                if equal((*varinfo).var as *const c_void, expr as *const c_void) {
                    found = true;
                    break;
                }
            });

            /* found exact match, skip */
            if found {
                continue;
            }

            newlist = lappend(newlist, varinfo as *mut c_void);
        });

        *varinfos = newlist;
        *ndistinct = (*item).ndistinct;
        return true;
    }

    false
}

/*
 * convert_to_scalar
 *	  Convert non-NULL values of the indicated types to the comparison
 *	  scale needed by scalarineqsel().
 *	  Returns "true" if successful.
 *
 * XXX this routine is a hack: ideally we should look up the conversion
 * subroutines in pg_type.
 *
 * All numeric datatypes are simply converted to their equivalent
 * "double" values.  (NUMERIC values that are outside the range of "double"
 * are clamped to +/- HUGE_VAL.)
 *
 * String datatypes are converted by convert_string_to_scalar(),
 * which is explained below.  The reason why this routine deals with
 * three values at a time, not just one, is that we need it for strings.
 *
 * The bytea datatype is just enough different from strings that it has
 * to be treated separately.
 *
 * The several datatypes representing absolute times are all converted
 * to Timestamp, which is actually an int64, and then we promote that to
 * a double.  Note this will give correct results even for the "special"
 * values of Timestamp, since those are chosen to compare correctly;
 * see timestamp_cmp.
 *
 * The several datatypes representing relative times (intervals) are all
 * converted to measurements expressed in seconds.
 */
#[allow(clippy::too_many_arguments)]
unsafe fn convert_to_scalar(
    value: Datum,
    valuetypid: Oid,
    collid: Oid,
    scaledvalue: *mut f64,
    lobound: Datum,
    hibound: Datum,
    boundstypid: Oid,
    scaledlobound: *mut f64,
    scaledhibound: *mut f64,
) -> bool {
    let mut failure: bool = false;

    /*
     * Both the valuetypid and the boundstypid should exactly match the
     * declared input type(s) of the operator we are invoked for.  However,
     * extensions might try to use scalarineqsel as estimator for operators
     * with input type(s) we don't handle here; in such cases, we want to
     * return false, not fail.  In any case, we mustn't assume that valuetypid
     * and boundstypid are identical.
     *
     * XXX The histogram we are interpolating between points of could belong
     * to a column that's only binary-compatible with the declared type. In
     * essence we are assuming that the semantics of binary-compatible types
     * are enough alike that we can use a histogram generated with one type's
     * operators to estimate selectivity for the other's.  This is outright
     * wrong in some cases --- in particular signed versus unsigned
     * interpretation could trip us up.  But it's useful enough in the
     * majority of cases that we do it anyway.  Should think about more
     * rigorous ways to do it.
     */
    match valuetypid {
        /*
         * Built-in numeric types
         */
        t if t == BOOLOID as Oid
            || t == INT2OID as Oid
            || t == INT4OID as Oid
            || t == INT8OID as Oid
            || t == FLOAT4OID as Oid
            || t == FLOAT8OID as Oid
            || t == NUMERICOID as Oid
            || t == OIDOID as Oid
            || t == REGPROCOID as Oid
            || t == REGPROCEDUREOID as Oid
            || t == REGOPEROID as Oid
            || t == REGOPERATOROID as Oid
            || t == REGCLASSOID as Oid
            || t == REGTYPEOID as Oid
            || t == REGCOLLATIONOID as Oid
            || t == REGCONFIGOID as Oid
            || t == REGDICTIONARYOID as Oid
            || t == REGROLEOID as Oid
            || t == REGNAMESPACEOID as Oid
            || t == REGDATABASEOID as Oid =>
        {
            *scaledvalue = convert_numeric_to_scalar(value, valuetypid, &raw mut failure);
            *scaledlobound = convert_numeric_to_scalar(lobound, boundstypid, &raw mut failure);
            *scaledhibound = convert_numeric_to_scalar(hibound, boundstypid, &raw mut failure);
            return !failure;
        }

        /*
         * Built-in string types
         */
        t if t == CHAROID as Oid
            || t == BPCHAROID as Oid
            || t == VARCHAROID as Oid
            || t == TEXTOID as Oid
            || t == NAMEOID as Oid =>
        {
            let valstr: *mut c_char =
                convert_string_datum(value, valuetypid, collid, &raw mut failure);
            let lostr: *mut c_char =
                convert_string_datum(lobound, boundstypid, collid, &raw mut failure);
            let histr: *mut c_char =
                convert_string_datum(hibound, boundstypid, collid, &raw mut failure);

            /*
             * Bail out if any of the values is not of string type.  We
             * might leak converted strings for the other value(s), but
             * that's not worth troubling over.
             */
            if failure {
                return false;
            }

            convert_string_to_scalar(
                valstr,
                scaledvalue,
                lostr,
                scaledlobound,
                histr,
                scaledhibound,
            );
            pfree(valstr as *mut c_void);
            pfree(lostr as *mut c_void);
            pfree(histr as *mut c_void);
            return true;
        }

        /*
         * Built-in bytea type
         */
        t if t == BYTEAOID as Oid => {
            /* We only support bytea vs bytea comparison */
            if boundstypid != BYTEAOID as Oid {
                return false;
            }
            convert_bytea_to_scalar(
                value,
                scaledvalue,
                lobound,
                scaledlobound,
                hibound,
                scaledhibound,
            );
            return true;
        }

        /*
         * Built-in time types
         */
        t if t == TIMESTAMPOID as Oid
            || t == TIMESTAMPTZOID as Oid
            || t == DATEOID as Oid
            || t == INTERVALOID as Oid
            || t == TIMEOID as Oid
            || t == TIMETZOID as Oid =>
        {
            *scaledvalue = convert_timevalue_to_scalar(value, valuetypid, &raw mut failure);
            *scaledlobound = convert_timevalue_to_scalar(lobound, boundstypid, &raw mut failure);
            *scaledhibound = convert_timevalue_to_scalar(hibound, boundstypid, &raw mut failure);
            return !failure;
        }

        /*
         * Built-in network types
         */
        t if t == INETOID as Oid
            || t == CIDROID as Oid
            || t == MACADDROID as Oid
            || t == MACADDR8OID as Oid =>
        {
            *scaledvalue = convert_network_to_scalar(value, valuetypid, &raw mut failure);
            *scaledlobound = convert_network_to_scalar(lobound, boundstypid, &raw mut failure);
            *scaledhibound = convert_network_to_scalar(hibound, boundstypid, &raw mut failure);
            return !failure;
        }
        _ => {}
    }
    /* Don't know how to convert */
    /* the int 0 is converted to double by each assignment */
    *scaledhibound = 0 as f64;
    *scaledlobound = *scaledhibound;
    *scaledvalue = *scaledlobound;
    false
}

/*
 * Do convert_to_scalar()'s work for any numeric data type.
 *
 * On failure (e.g., unsupported typid), set *failure to true;
 * otherwise, that variable is not changed.
 */
unsafe fn convert_numeric_to_scalar(value: Datum, typid: Oid, failure: *mut bool) -> f64 {
    match typid {
        t if t == BOOLOID as Oid => return DatumGetBool(value) as c_int as f64,
        t if t == INT2OID as Oid => return DatumGetInt16(value) as f64,
        t if t == INT4OID as Oid => return DatumGetInt32(value) as f64,
        t if t == INT8OID as Oid => return DatumGetInt64(value) as f64,
        t if t == FLOAT4OID as Oid => return DatumGetFloat4(value) as f64,
        t if t == FLOAT8OID as Oid => return DatumGetFloat8(value),
        t if t == NUMERICOID as Oid => {
            /* Note: out-of-range values will be clamped to +-HUGE_VAL */
            return DatumGetFloat8(DirectFunctionCall1(numeric_float8_no_overflow, value));
        }
        t if t == OIDOID as Oid
            || t == REGPROCOID as Oid
            || t == REGPROCEDUREOID as Oid
            || t == REGOPEROID as Oid
            || t == REGOPERATOROID as Oid
            || t == REGCLASSOID as Oid
            || t == REGTYPEOID as Oid
            || t == REGCOLLATIONOID as Oid
            || t == REGCONFIGOID as Oid
            || t == REGDICTIONARYOID as Oid
            || t == REGROLEOID as Oid
            || t == REGNAMESPACEOID as Oid
            || t == REGDATABASEOID as Oid =>
        {
            /* we can treat OIDs as integers... */
            return DatumGetObjectId(value) as f64;
        }
        _ => {}
    }

    *failure = true;
    /* the int 0 is converted to the double return type */
    0 as f64
}

/*
 * Do convert_to_scalar()'s work for any character-string data type.
 *
 * String datatypes are converted to a scale that ranges from 0 to 1,
 * where we visualize the bytes of the string as fractional digits.
 *
 * We do not want the base to be 256, however, since that tends to
 * generate inflated selectivity estimates; few databases will have
 * occurrences of all 256 possible byte values at each position.
 * Instead, use the smallest and largest byte values seen in the bounds
 * as the estimated range for each byte, after some fudging to deal with
 * the fact that we probably aren't going to see the full range that way.
 *
 * An additional refinement is that we discard any common prefix of the
 * three strings before computing the scaled values.  This allows us to
 * "zoom in" when we encounter a narrow data range.  An example is a phone
 * number database where all the values begin with the same area code.
 * (Actually, the bounds will be adjacent histogram-bin-boundary values,
 * so this is more likely to happen than you might think.)
 */
unsafe fn convert_string_to_scalar(
    mut value: *mut c_char,
    scaledvalue: *mut f64,
    mut lobound: *mut c_char,
    scaledlobound: *mut f64,
    mut hibound: *mut c_char,
    scaledhibound: *mut f64,
) {
    let mut rangelo: c_int;
    let mut rangehi: c_int;
    let mut sptr: *mut c_char;

    rangehi = *hibound as c_uchar as c_int;
    rangelo = rangehi;
    sptr = lobound;
    while *sptr != 0 {
        if rangelo > *sptr as c_uchar as c_int {
            rangelo = *sptr as c_uchar as c_int;
        }
        if rangehi < *sptr as c_uchar as c_int {
            rangehi = *sptr as c_uchar as c_int;
        }
        sptr = sptr.add(1);
    }
    sptr = hibound;
    while *sptr != 0 {
        if rangelo > *sptr as c_uchar as c_int {
            rangelo = *sptr as c_uchar as c_int;
        }
        if rangehi < *sptr as c_uchar as c_int {
            rangehi = *sptr as c_uchar as c_int;
        }
        sptr = sptr.add(1);
    }
    /* If range includes any upper-case ASCII chars, make it include all */
    if rangelo <= b'Z' as c_int && rangehi >= b'A' as c_int {
        if rangelo > b'A' as c_int {
            rangelo = b'A' as c_int;
        }
        if rangehi < b'Z' as c_int {
            rangehi = b'Z' as c_int;
        }
    }
    /* Ditto lower-case */
    if rangelo <= b'z' as c_int && rangehi >= b'a' as c_int {
        if rangelo > b'a' as c_int {
            rangelo = b'a' as c_int;
        }
        if rangehi < b'z' as c_int {
            rangehi = b'z' as c_int;
        }
    }
    /* Ditto digits */
    if rangelo <= b'9' as c_int && rangehi >= b'0' as c_int {
        if rangelo > b'0' as c_int {
            rangelo = b'0' as c_int;
        }
        if rangehi < b'9' as c_int {
            rangehi = b'9' as c_int;
        }
    }

    /*
     * If range includes less than 10 chars, assume we have not got enough
     * data, and make it include regular ASCII set.
     */
    if rangehi - rangelo < 9 {
        rangelo = b' ' as c_int;
        rangehi = 127;
    }

    /*
     * Now strip any common prefix of the three strings.
     */
    while *lobound != 0 {
        if *lobound != *hibound || *lobound != *value {
            break;
        }
        lobound = lobound.add(1);
        hibound = hibound.add(1);
        value = value.add(1);
    }

    /*
     * Now we can do the conversions.
     */
    *scaledvalue = convert_one_string_to_scalar(value, rangelo, rangehi);
    *scaledlobound = convert_one_string_to_scalar(lobound, rangelo, rangehi);
    *scaledhibound = convert_one_string_to_scalar(hibound, rangelo, rangehi);
}

unsafe fn convert_one_string_to_scalar(
    mut value: *mut c_char,
    rangelo: c_int,
    rangehi: c_int,
) -> f64 {
    /* the size_t is converted to int by the initialization */
    let mut slen: c_int = strlen(value) as c_int;
    let mut num: f64;
    let mut denom: f64;
    let base: f64;

    if slen <= 0 {
        return 0.0; /* empty string has scalar value 0 */
    }

    /*
     * There seems little point in considering more than a dozen bytes from
     * the string.  Since base is at least 10, that will give us nominal
     * resolution of at least 12 decimal digits, which is surely far more
     * precision than this estimation technique has got anyway (especially in
     * non-C locales).  Also, even with the maximum possible base of 256, this
     * ensures denom cannot grow larger than 256^13 = 2.03e31, which will not
     * overflow on any known machine.
     */
    if slen > 12 {
        slen = 12;
    }

    /* Convert initial characters to fraction */
    /* computed in int, converted to double by the assignment */
    base = (rangehi - rangelo + 1) as f64;
    num = 0.0;
    denom = base;
    /* while (slen-- > 0); slen is not read after the loop */
    while slen > 0 {
        slen -= 1;
        let mut ch: c_int = *value as c_uchar as c_int;
        value = value.add(1);

        if ch < rangelo {
            ch = rangelo - 1;
        } else if ch > rangehi {
            ch = rangehi + 1;
        }
        num += ((ch - rangelo) as f64) / denom;
        denom *= base;
    }

    num
}

/*
 * Convert a string-type Datum into a palloc'd, null-terminated string.
 *
 * On failure (e.g., unsupported typid), set *failure to true;
 * otherwise, that variable is not changed.  (We'll return NULL on failure.)
 *
 * When using a non-C locale, we must pass the string through pg_strxfrm()
 * before continuing, so as to generate correct locale-specific results.
 */
unsafe fn convert_string_datum(
    value: Datum,
    typid: Oid,
    collid: Oid,
    failure: *mut bool,
) -> *mut c_char {
    let mut val: *mut c_char;
    let mylocale: pg_locale_t;

    match typid {
        t if t == CHAROID as Oid => {
            val = palloc(2) as *mut c_char;
            *val.add(0) = DatumGetChar(value);
            *val.add(1) = 0;
        }
        t if t == BPCHAROID as Oid || t == VARCHAROID as Oid || t == TEXTOID as Oid => {
            val = TextDatumGetCString(value);
        }
        t if t == NAMEOID as Oid => {
            let nm: *mut NameData = DatumGetPointer(value) as *mut NameData;

            val = pstrdup(NameStr(nm));
        }
        _ => {
            *failure = true;
            return null_mut();
        }
    }

    /*
     * If we don't have a collation, act as though it's "C".  This would
     * normally happen only for the "char" type, but perhaps there are other
     * cases.
     */
    if !OidIsValid(collid) {
        return val;
    }

    mylocale = pg_newlocale_from_collation(collid);

    if !(*mylocale).collate_is_c {
        let xfrmstr: *mut c_char;
        let xfrmlen: usize;
        let xfrmlen2: usize; /* PG_USED_FOR_ASSERTS_ONLY */

        /*
         * XXX: We could guess at a suitable output buffer size and only call
         * pg_strxfrm() twice if our guess is too small.
         *
         * XXX: strxfrm doesn't support UTF-8 encoding on Win32, it can return
         * bogus data or set an error. This is not really a problem unless it
         * crashes since it will only give an estimation error and nothing
         * fatal.
         *
         * XXX: we do not check pg_strxfrm_enabled(). On some platforms and in
         * some cases, libc strxfrm() may return the wrong results, but that
         * will only lead to an estimation error.
         */
        xfrmlen = pg_strxfrm(null_mut(), val, 0, mylocale);
        #[cfg(windows)]
        {
            /*
             * On Windows, strxfrm returns INT_MAX when an error occurs. Instead
             * of trying to allocate this much memory (and fail), just return the
             * original string unmodified as if we were in the C locale.
             */
            /* INT_MAX is converted to size_t for the comparison */
            if xfrmlen == c_int::MAX as usize {
                return val;
            }
        }
        xfrmstr = palloc(xfrmlen.wrapping_add(1)) as *mut c_char;
        xfrmlen2 = pg_strxfrm(xfrmstr, val, xfrmlen.wrapping_add(1), mylocale);

        /*
         * Some systems (e.g., glibc) can return a smaller value from the
         * second call than the first; thus the Assert must be <= not ==.
         */
        Assert!(xfrmlen2 <= xfrmlen);
        pfree(val as *mut c_void);
        val = xfrmstr;
    }

    val
}

/*
 * Do convert_to_scalar()'s work for any bytea data type.
 *
 * Very similar to convert_string_to_scalar except we can't assume
 * null-termination and therefore pass explicit lengths around.
 *
 * Also, assumptions about likely "normal" ranges of characters have been
 * removed - a data range of 0..255 is always used, for now.  (Perhaps
 * someday we will add information about actual byte data range to
 * pg_statistic.)
 */
unsafe fn convert_bytea_to_scalar(
    value: Datum,
    scaledvalue: *mut f64,
    lobound: Datum,
    scaledlobound: *mut f64,
    hibound: Datum,
    scaledhibound: *mut f64,
) {
    let valuep: *mut bytea = DatumGetByteaPP(value);
    let loboundp: *mut bytea = DatumGetByteaPP(lobound);
    let hiboundp: *mut bytea = DatumGetByteaPP(hibound);
    let rangelo: c_int;
    let rangehi: c_int;
    /* each size_t is converted to int by the initialization */
    let mut valuelen: c_int = VARSIZE_ANY_EXHDR(valuep) as c_int;
    let mut loboundlen: c_int = VARSIZE_ANY_EXHDR(loboundp) as c_int;
    let mut hiboundlen: c_int = VARSIZE_ANY_EXHDR(hiboundp) as c_int;
    let mut i: c_int;
    let minlen: c_int;
    let mut valstr: *mut c_uchar = VARDATA_ANY(valuep) as *mut c_uchar;
    let mut lostr: *mut c_uchar = VARDATA_ANY(loboundp) as *mut c_uchar;
    let mut histr: *mut c_uchar = VARDATA_ANY(hiboundp) as *mut c_uchar;

    /*
     * Assume bytea data is uniformly distributed across all byte values.
     */
    rangelo = 0;
    rangehi = 255;

    /*
     * Now strip any common prefix of the three strings.
     */
    minlen = Min(Min(valuelen, loboundlen), hiboundlen);
    i = 0;
    while i < minlen {
        if *lostr != *histr || *lostr != *valstr {
            break;
        }
        lostr = lostr.add(1);
        histr = histr.add(1);
        valstr = valstr.add(1);
        loboundlen -= 1;
        hiboundlen -= 1;
        valuelen -= 1;
        i += 1;
    }

    /*
     * Now we can do the conversions.
     */
    *scaledvalue = convert_one_bytea_to_scalar(valstr, valuelen, rangelo, rangehi);
    *scaledlobound = convert_one_bytea_to_scalar(lostr, loboundlen, rangelo, rangehi);
    *scaledhibound = convert_one_bytea_to_scalar(histr, hiboundlen, rangelo, rangehi);
}

unsafe fn convert_one_bytea_to_scalar(
    mut value: *mut c_uchar,
    mut valuelen: c_int,
    rangelo: c_int,
    rangehi: c_int,
) -> f64 {
    let mut num: f64;
    let mut denom: f64;
    let base: f64;

    if valuelen <= 0 {
        return 0.0; /* empty string has scalar value 0 */
    }

    /*
     * Since base is 256, need not consider more than about 10 chars (even
     * this many seems like overkill)
     */
    if valuelen > 10 {
        valuelen = 10;
    }

    /* Convert initial characters to fraction */
    /* computed in int, converted to double by the assignment */
    base = (rangehi - rangelo + 1) as f64;
    num = 0.0;
    denom = base;
    /* while (valuelen-- > 0); valuelen is not read after the loop */
    while valuelen > 0 {
        valuelen -= 1;
        let mut ch: c_int = *value as c_int;
        value = value.add(1);

        if ch < rangelo {
            ch = rangelo - 1;
        } else if ch > rangehi {
            ch = rangehi + 1;
        }
        num += ((ch - rangelo) as f64) / denom;
        denom *= base;
    }

    num
}

/*
 * Do convert_to_scalar()'s work for any timevalue data type.
 *
 * On failure (e.g., unsupported typid), set *failure to true;
 * otherwise, that variable is not changed.
 */
unsafe fn convert_timevalue_to_scalar(value: Datum, typid: Oid, failure: *mut bool) -> f64 {
    match typid {
        t if t == TIMESTAMPOID as Oid => return DatumGetTimestamp(value) as f64,
        t if t == TIMESTAMPTZOID as Oid => return DatumGetTimestampTz(value) as f64,
        t if t == DATEOID as Oid => return date2timestamp_no_overflow(DatumGetDateADT(value)),
        t if t == INTERVALOID as Oid => {
            let interval: *mut Interval = DatumGetIntervalP(value);

            /*
             * Convert the month part of Interval to days using assumed
             * average month length of 365.25/12.0 days.  Not too
             * accurate, but plenty good enough for our purposes.
             *
             * This also works for infinite intervals, which just have all
             * fields set to INT_MIN/INT_MAX, and so will produce a result
             * smaller/larger than any finite interval.
             */
            return (*interval).time as f64
                + (*interval).day as f64 * USECS_PER_DAY as f64
                + (*interval).month as f64
                    * ((DAYS_PER_YEAR / MONTHS_PER_YEAR as f64) * USECS_PER_DAY as f64);
        }
        t if t == TIMEOID as Oid => return DatumGetTimeADT(value) as f64,
        t if t == TIMETZOID as Oid => {
            let timetz: *mut TimeTzADT = DatumGetTimeTzADTP(value);

            /* use GMT-equivalent time */
            return (*timetz).time as f64 + ((*timetz).zone as f64 * 1000000.0);
        }
        _ => {}
    }

    *failure = true;
    /* the int 0 is converted to the double return type */
    0 as f64
}

/*
 * get_restriction_variable
 *		Examine the args of a restriction clause to see if it's of the
 *		form (variable op pseudoconstant) or (pseudoconstant op variable),
 *		where "variable" could be either a Var or an expression in vars of a
 *		single relation.  If so, extract information about the variable,
 *		and also indicate which side it was on and the other argument.
 *
 * Inputs:
 *	root: the planner info
 *	args: clause argument list
 *	varRelid: see specs for restriction selectivity functions
 *
 * Outputs: (these are valid only if true is returned)
 *	*vardata: gets information about variable (see examine_variable)
 *	*other: gets other clause argument, aggressively reduced to a constant
 *	*varonleft: set true if variable is on the left, false if on the right
 *
 * Returns true if a variable is identified, otherwise false.
 *
 * Note: if there are Vars on both sides of the clause, we must fail, because
 * callers are expecting that the other side will act like a pseudoconstant.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_restriction_variable(
    root: *mut PlannerInfo,
    args: *mut List,
    varRelid: c_int,
    vardata: *mut VariableStatData,
    other: *mut *mut Node,
    varonleft: *mut bool,
) -> bool {
    let left: *mut Node;
    let right: *mut Node;
    /* filled in by examine_variable */
    let mut rdata = MaybeUninit::<VariableStatData>::uninit();

    /* Fail if not a binary opclause (probably shouldn't happen) */
    if list_length(args) != 2 {
        return false;
    }

    left = *linitial(args) as *mut Node;
    right = *lsecond(args) as *mut Node;

    /*
     * Examine both sides.  Note that when varRelid is nonzero, Vars of other
     * relations will be treated as pseudoconstants.
     */
    examine_variable(root, left, varRelid, vardata);
    examine_variable(root, right, varRelid, rdata.as_mut_ptr());

    /*
     * If one side is a variable and the other not, we win.
     */
    if !(*vardata).rel.is_null() && (*rdata.as_ptr()).rel.is_null() {
        *varonleft = true;
        *other = estimate_expression_value(root, (*rdata.as_ptr()).var);
        /* Assume we need no ReleaseVariableStats(rdata) here */
        return true;
    }

    if (*vardata).rel.is_null() && !(*rdata.as_ptr()).rel.is_null() {
        *varonleft = false;
        *other = estimate_expression_value(root, (*vardata).var);
        /* Assume we need no ReleaseVariableStats(*vardata) here */
        *vardata = *rdata.as_ptr();
        return true;
    }

    /* Oops, clause has wrong structure (probably var op var) */
    ReleaseVariableStats(vardata);
    ReleaseVariableStats(rdata.as_mut_ptr());

    false
}

/*
 * get_join_variables
 *		Apply examine_variable() to each side of a join clause.
 *		Also, attempt to identify whether the join clause has the same
 *		or reversed sense compared to the SpecialJoinInfo.
 *
 * We consider the join clause "normal" if it is "lhs_var OP rhs_var",
 * or "reversed" if it is "rhs_var OP lhs_var".  In complicated cases
 * where we can't tell for sure, we default to assuming it's normal.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_join_variables(
    root: *mut PlannerInfo,
    args: *mut List,
    sjinfo: *mut SpecialJoinInfo,
    vardata1: *mut VariableStatData,
    vardata2: *mut VariableStatData,
    join_is_reversed: *mut bool,
) {
    pg_func!(get_join_variables);
    let left: *mut Node;
    let right: *mut Node;

    if list_length(args) != 2 {
        elog!(ERROR, "join operator should take two arguments");
    }

    left = *linitial(args) as *mut Node;
    right = *lsecond(args) as *mut Node;

    examine_variable(root, left, 0, vardata1);
    examine_variable(root, right, 0, vardata2);

    if !(*vardata1).rel.is_null()
        && bms_is_subset((*(*vardata1).rel).relids, (*sjinfo).syn_righthand)
    {
        *join_is_reversed = true; /* var1 is on RHS */
    } else if !(*vardata2).rel.is_null()
        && bms_is_subset((*(*vardata2).rel).relids, (*sjinfo).syn_lefthand)
    {
        *join_is_reversed = true; /* var2 is on LHS */
    } else {
        *join_is_reversed = false;
    }
}

/* statext_expressions_load copies the tuple, so just pfree it. */
/* extern "C": its address is stored in VariableStatData.freefunc */
unsafe extern "C" fn ReleaseDummy(tuple: HeapTuple) {
    pfree(tuple as *mut c_void);
}

/*
 * examine_variable
 *		Try to look up statistical data about an expression.
 *		Fill in a VariableStatData struct to describe the expression.
 *
 * Inputs:
 *	root: the planner info
 *	node: the expression tree to examine
 *	varRelid: see specs for restriction selectivity functions
 *
 * Outputs: *vardata is filled as follows:
 *	var: the input expression (with any phvs or binary relabeling stripped,
 *		if it is or contains a variable; but otherwise unchanged)
 *	rel: RelOptInfo for relation containing variable; NULL if expression
 *		contains no Vars (NOTE this could point to a RelOptInfo of a
 *		subquery, not one in the current query).
 *	statsTuple: the pg_statistic entry for the variable, if one exists;
 *		otherwise NULL.
 *	freefunc: pointer to a function to release statsTuple with.
 *	vartype: exposed type of the expression; this should always match
 *		the declared input type of the operator we are estimating for.
 *	atttype, atttypmod: actual type/typmod of the "var" expression.  This is
 *		commonly the same as the exposed type of the variable argument,
 *		but can be different in binary-compatible-type cases.
 *	isunique: true if we were able to match the var to a unique index, a
 *		single-column DISTINCT or GROUP-BY clause, implying its values are
 *		unique for this query.  (Caution: this should be trusted for
 *		statistical purposes only, since we do not check indimmediate nor
 *		verify that the exact same definition of equality applies.)
 *	acl_ok: true if current user has permission to read all table rows from
 *		the column(s) underlying the pg_statistic entry.  This is consulted by
 *		statistic_proc_security_check().
 *
 * Caller is responsible for doing ReleaseVariableStats() before exiting.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn examine_variable(
    root: *mut PlannerInfo,
    mut node: *mut Node,
    varRelid: c_int,
    vardata: *mut VariableStatData,
) {
    pg_func!(examine_variable);
    let mut basenode: *mut Node;
    let varnos: Relids;
    let basevarnos: Relids;
    let mut onerel: *mut RelOptInfo;

    /* Make sure we don't return dangling pointers in vardata */
    /* MemSet(vardata, 0, sizeof(VariableStatData)) */
    memset(vardata as *mut c_void, 0, size_of::<VariableStatData>());

    /* Save the exposed type of the expression */
    (*vardata).vartype = exprType(node);

    /*
     * PlaceHolderVars are transparent for the purpose of statistics lookup;
     * they do not alter the value distribution of the underlying expression.
     * However, they can obscure the structure, preventing us from recognizing
     * matches to base columns, index expressions, or extended statistics.  So
     * strip them out first.
     */
    basenode = strip_all_phvs_deep(root, node);

    /*
     * Look inside any binary-compatible relabeling.  We need to handle nested
     * RelabelType nodes here, because the prior stripping of PlaceHolderVars
     * may have brought separate RelabelTypes into adjacency.
     */
    while IsA(basenode, T_RelabelType) {
        basenode = (*(basenode as *mut RelabelType)).arg as *mut Node;
    }

    /* Fast path for a simple Var */
    if IsA(basenode, T_Var) && (varRelid == 0 || varRelid == (*(basenode as *mut Var)).varno) {
        let var: *mut Var = basenode as *mut Var;

        /* Set up result fields other than the stats tuple */
        (*vardata).var = basenode; /* return Var without phvs or relabeling */
        (*vardata).rel = find_base_rel(root, (*var).varno);
        (*vardata).atttype = (*var).vartype;
        (*vardata).atttypmod = (*var).vartypmod;
        (*vardata).isunique = has_unique_index((*vardata).rel, (*var).varattno);

        /* Try to locate some stats */
        examine_simple_variable(root, var, vardata);

        return;
    }

    /*
     * Okay, it's a more complicated expression.  Determine variable
     * membership.  Note that when varRelid isn't zero, only vars of that
     * relation are considered "real" vars.
     */
    varnos = pull_varnos(root, basenode);
    basevarnos = bms_difference(varnos, (*root).outer_join_rels);

    onerel = null_mut();

    if bms_is_empty(basevarnos) {
        /* No Vars at all ... must be pseudo-constant clause */
    } else {
        let mut relid: c_int = 0;

        /* Check if the expression is in vars of a single base relation */
        if bms_get_singleton_member(basevarnos, &raw mut relid) {
            if varRelid == 0 || varRelid == relid {
                onerel = find_base_rel(root, relid);
                (*vardata).rel = onerel;
                node = basenode; /* strip any phvs or relabeling */
            }
            /* else treat it as a constant */
        } else {
            /* varnos has multiple relids */
            if varRelid == 0 {
                /* treat it as a variable of a join relation */
                (*vardata).rel = find_join_rel(root, varnos);
                node = basenode; /* strip any phvs or relabeling */
            } else if bms_is_member(varRelid, varnos) {
                /* ignore the vars belonging to other relations */
                (*vardata).rel = find_base_rel(root, varRelid);
                node = basenode; /* strip any phvs or relabeling */
                /* note: no point in expressional-index search here */
            }
            /* else treat it as a constant */
        }
    }

    bms_free(basevarnos);

    (*vardata).var = node;
    (*vardata).atttype = exprType(node);
    (*vardata).atttypmod = exprTypmod(node);

    if !onerel.is_null() {
        /*
         * We have an expression in vars of a single relation.  Try to match
         * it to expressional index columns, in hopes of finding some
         * statistics.
         *
         * Note that we consider all index columns including INCLUDE columns,
         * since there could be stats for such columns.  But the test for
         * uniqueness needs to be warier.
         *
         * XXX it's conceivable that there are multiple matches with different
         * index opfamilies; if so, we need to pick one that matches the
         * operator we are estimating for.  FIXME later.
         */
        let mut ilist: *mut ListCell;
        let mut slist: *mut ListCell;

        /*
         * The nullingrels bits within the expression could prevent us from
         * matching it to expressional index columns or to the expressions in
         * extended statistics.  So strip them out first.
         */
        if bms_overlap(varnos, (*root).outer_join_rels) {
            node = remove_nulling_relids(node, (*root).outer_join_rels, null_mut());
        }

        foreach!(ilist, (*onerel).indexlist, {
            let index: *mut IndexOptInfo = *lfirst(ilist) as *mut IndexOptInfo;
            let mut indexpr_item: *mut ListCell;
            let mut pos: c_int;

            indexpr_item = list_head((*index).indexprs);
            if indexpr_item.is_null() {
                continue; /* no expressions here... */
            }

            pos = 0;
            while pos < (*index).ncolumns {
                if *(*index).indexkeys.offset(pos as isize) == 0 {
                    let mut indexkey: *mut Node;

                    if indexpr_item.is_null() {
                        elog!(ERROR, "too few entries in indexprs list");
                    }
                    indexkey = *lfirst(indexpr_item) as *mut Node;
                    if !indexkey.is_null() && IsA(indexkey, T_RelabelType) {
                        indexkey = (*(indexkey as *mut RelabelType)).arg as *mut Node;
                    }
                    if equal(node as *const c_void, indexkey as *const c_void) {
                        /*
                         * Found a match ... is it a unique index? Tests here
                         * should match has_unique_index().
                         */
                        if (*index).unique
                            && (*index).nkeycolumns == 1
                            && pos == 0
                            && ((*index).indpred.is_null() || (*index).predOK)
                        {
                            (*vardata).isunique = true;
                        }

                        /*
                         * Has it got stats?  We only consider stats for
                         * non-partial indexes, since partial indexes probably
                         * don't reflect whole-relation statistics; the above
                         * check for uniqueness is the only info we take from
                         * a partial index.
                         *
                         * An index stats hook, however, must make its own
                         * decisions about what to do with partial indexes.
                         */
                        if let Some(hook) = get_index_stats_hook
                            /* pos + 1 is converted to AttrNumber by the argument */
                            && hook(
                                root,
                                (*index).indexoid,
                                (pos + 1) as AttrNumber,
                                vardata,
                            )
                        {
                            /*
                             * The hook took control of acquiring a stats
                             * tuple.  If it did supply a tuple, it'd better
                             * have supplied a freefunc.
                             */
                            if HeapTupleIsValid((*vardata).statsTuple)
                                && (*vardata).freefunc.is_none()
                            {
                                elog!(ERROR, "no function provided to release variable stats with");
                            }
                        } else if (*index).indpred.is_null() {
                            (*vardata).statsTuple = SearchSysCache3(
                                STATRELATTINH,
                                ObjectIdGetDatum((*index).indexoid),
                                /* pos + 1 is converted to int16 by the argument */
                                Int16GetDatum((pos + 1) as int16),
                                BoolGetDatum(false),
                            );
                            (*vardata).freefunc = Some(ReleaseSysCache);

                            if HeapTupleIsValid((*vardata).statsTuple) {
                                /*
                                 * Test if user has permission to access all
                                 * rows from the index's table.
                                 *
                                 * For simplicity, we insist on the whole
                                 * table being selectable, rather than trying
                                 * to identify which column(s) the index
                                 * depends on.
                                 *
                                 * Note that for an inheritance child,
                                 * permissions are checked on the inheritance
                                 * root parent, and whole-table select
                                 * privilege on the parent doesn't quite
                                 * guarantee that the user could read all
                                 * columns of the child.  But in practice it's
                                 * unlikely that any interesting security
                                 * violation could result from allowing access
                                 * to the expression index's stats, so we
                                 * allow it anyway.  See similar code in
                                 * examine_simple_variable() for additional
                                 * comments.
                                 */
                                (*vardata).acl_ok =
                                    all_rows_selectable(root, (*(*index).rel).relid, null_mut());
                            } else {
                                /* suppress leakproofness checks later */
                                (*vardata).acl_ok = true;
                            }
                        }
                        if !(*vardata).statsTuple.is_null() {
                            break;
                        }
                    }
                    indexpr_item = lnext((*index).indexprs, indexpr_item);
                }
                pos += 1;
            }
            if !(*vardata).statsTuple.is_null() {
                break;
            }
        });

        /*
         * Search extended statistics for one with a matching expression.
         * There might be multiple ones, so just grab the first one. In the
         * future, we might consider the statistics target (and pick the most
         * accurate statistics) and maybe some other parameters.
         */
        foreach!(slist, (*onerel).statlist, {
            let info: *mut StatisticExtInfo = *lfirst(slist) as *mut StatisticExtInfo;
            let rte: *mut RangeTblEntry = planner_rt_fetch((*onerel).relid, root);
            let mut expr_item: *mut ListCell;
            let mut pos: c_int;

            /*
             * Stop once we've found statistics for the expression (either
             * from extended stats, or for an index in the preceding loop).
             */
            if !(*vardata).statsTuple.is_null() {
                break;
            }

            /* skip stats without per-expression stats */
            /* the char is promoted to int for the comparison */
            if (*info).kind as c_int != STATS_EXT_EXPRESSIONS as c_int {
                continue;
            }

            /* skip stats with mismatching stxdinherit value */
            if (*info).inherit != (*rte).inh {
                continue;
            }

            pos = 0;
            foreach!(expr_item, (*info).exprs, {
                let mut expr: *mut Node = *lfirst(expr_item) as *mut Node;

                Assert!(!expr.is_null());

                /* strip RelabelType before comparing it */
                if !expr.is_null() && IsA(expr, T_RelabelType) {
                    expr = (*(expr as *mut RelabelType)).arg as *mut Node;
                }

                /* found a match, see if we can extract pg_statistic row */
                if equal(node as *const c_void, expr as *const c_void) {
                    /*
                     * XXX Not sure if we should cache the tuple somewhere.
                     * Now we just create a new copy every time.
                     */
                    (*vardata).statsTuple =
                        statext_expressions_load((*info).statOid, (*rte).inh, pos);

                    /* Nothing to release if no data found */
                    if !(*vardata).statsTuple.is_null() {
                        (*vardata).freefunc = Some(ReleaseDummy);
                    }

                    /*
                     * Test if user has permission to access all rows from the
                     * table.
                     *
                     * For simplicity, we insist on the whole table being
                     * selectable, rather than trying to identify which
                     * column(s) the statistics object depends on.
                     *
                     * Note that for an inheritance child, permissions are
                     * checked on the inheritance root parent, and whole-table
                     * select privilege on the parent doesn't quite guarantee
                     * that the user could read all columns of the child.  But
                     * in practice it's unlikely that any interesting security
                     * violation could result from allowing access to the
                     * expression stats, so we allow it anyway.  See similar
                     * code in examine_simple_variable() for additional
                     * comments.
                     */
                    (*vardata).acl_ok = all_rows_selectable(root, (*onerel).relid, null_mut());

                    break;
                }

                pos += 1;
            });
        });
    }

    bms_free(varnos);
}

/*
 * strip_all_phvs_deep
 *		Deeply strip all PlaceHolderVars in an expression.
 *
 * As a performance optimization, we first use a lightweight walker to check
 * for the presence of any PlaceHolderVars.  The expensive mutator is invoked
 * only if a PlaceHolderVar is found, avoiding unnecessary memory allocation
 * and tree copying in the common case where no PlaceHolderVars are present.
 */
unsafe fn strip_all_phvs_deep(root: *mut PlannerInfo, node: *mut Node) -> *mut Node {
    /* If there are no PHVs anywhere, we needn't work hard */
    if (*(*root).glob).lastPHId == 0 {
        return node;
    }

    if !contain_placeholder_walker(node, null_mut()) {
        return node;
    }
    strip_all_phvs_mutator(node, null_mut())
}

/*
 * contain_placeholder_walker
 *		Lightweight walker to check if an expression contains any
 *		PlaceHolderVars
 */
/* extern "C": expression_tree_walker calls it through a function pointer */
unsafe extern "C" fn contain_placeholder_walker(node: *mut Node, context: *mut c_void) -> bool {
    if node.is_null() {
        return false;
    }
    if IsA(node, T_PlaceHolderVar) {
        return true;
    }

    expression_tree_walker(node, contain_placeholder_walker, context)
}

/*
 * strip_all_phvs_mutator
 *		Mutator to deeply strip all PlaceHolderVars
 */
/* extern "C": expression_tree_mutator calls it through a function pointer */
unsafe extern "C" fn strip_all_phvs_mutator(node: *mut Node, context: *mut c_void) -> *mut Node {
    if node.is_null() {
        return null_mut();
    }
    if IsA(node, T_PlaceHolderVar) {
        /* Strip it and recurse into its contained expression */
        let phv: *mut PlaceHolderVar = node as *mut PlaceHolderVar;

        return strip_all_phvs_mutator((*phv).phexpr as *mut Node, context);
    }

    expression_tree_mutator(node, strip_all_phvs_mutator, context)
}

/*
 * examine_simple_variable
 *		Handle a simple Var for examine_variable
 *
 * This is split out as a subroutine so that we can recurse to deal with
 * Vars referencing subqueries (either sub-SELECT-in-FROM or CTE style).
 *
 * We already filled in all the fields of *vardata except for the stats tuple.
 */
unsafe fn examine_simple_variable(
    root: *mut PlannerInfo,
    mut var: *mut Var,
    vardata: *mut VariableStatData,
) {
    pg_func!(examine_simple_variable);
    let rte: *mut RangeTblEntry = *(*root).simple_rte_array.offset((*var).varno as isize);

    Assert!(IsA(rte, T_RangeTblEntry));

    if let Some(hook) = get_relation_stats_hook
        && hook(root, rte, (*var).varattno, vardata)
    {
        /*
         * The hook took control of acquiring a stats tuple.  If it did supply
         * a tuple, it'd better have supplied a freefunc.
         */
        if HeapTupleIsValid((*vardata).statsTuple) && (*vardata).freefunc.is_none() {
            elog!(ERROR, "no function provided to release variable stats with");
        }
    } else if (*rte).rtekind == RTE_RELATION {
        /*
         * Plain table or parent of an inheritance appendrel, so look up the
         * column in pg_statistic
         */
        (*vardata).statsTuple = SearchSysCache3(
            STATRELATTINH,
            ObjectIdGetDatum((*rte).relid),
            Int16GetDatum((*var).varattno),
            BoolGetDatum((*rte).inh),
        );
        (*vardata).freefunc = Some(ReleaseSysCache);

        if HeapTupleIsValid((*vardata).statsTuple) {
            /*
             * Test if user has permission to read all rows from this column.
             *
             * This requires that the user has the appropriate SELECT
             * privileges and that there are no securityQuals from security
             * barrier views or RLS policies.  If that's not the case, then we
             * only permit leakproof functions to be passed pg_statistic data
             * in vardata, otherwise the functions might reveal data that the
             * user doesn't have permission to see --- see
             * statistic_proc_security_check().
             */
            (*vardata).acl_ok = all_rows_selectable(
                root,
                /* the int varno is converted to Index by the argument */
                (*var).varno as Index,
                bms_make_singleton((*var).varattno as c_int - FirstLowInvalidHeapAttributeNumber),
            );
        } else {
            /* suppress any possible leakproofness checks later */
            (*vardata).acl_ok = true;
        }
    } else if ((*rte).rtekind == RTE_SUBQUERY && !(*rte).inh)
        || ((*rte).rtekind == RTE_CTE && !(*rte).self_reference)
    {
        /*
         * Plain subquery (not one that was converted to an appendrel) or
         * non-recursive CTE.  In either case, we can try to find out what the
         * Var refers to within the subquery.  We skip this for appendrel and
         * recursive-CTE cases because any column stats we did find would
         * likely not be very relevant.
         */
        let subroot: *mut PlannerInfo;
        let subquery: *mut Query;
        let subtlist: *mut List;
        let ste: *mut TargetEntry;

        /*
         * Punt if it's a whole-row var rather than a plain column reference.
         */
        if (*var).varattno as c_int == InvalidAttrNumber {
            return;
        }

        /*
         * Otherwise, find the subquery's planner subroot.
         */
        if (*rte).rtekind == RTE_SUBQUERY {
            let rel: *mut RelOptInfo;

            /*
             * Fetch RelOptInfo for subquery.  Note that we don't change the
             * rel returned in vardata, since caller expects it to be a rel of
             * the caller's query level.  Because we might already be
             * recursing, we can't use that rel pointer either, but have to
             * look up the Var's rel afresh.
             */
            rel = find_base_rel(root, (*var).varno);

            subroot = (*rel).subroot;
        } else {
            /* CTE case is more difficult */
            let mut cteroot: *mut PlannerInfo;
            let mut levelsup: Index;
            let mut ndx: c_int;
            let plan_id: c_int;
            let mut lc: *mut ListCell;

            /*
             * Find the referenced CTE, and locate the subroot previously made
             * for it.
             */
            levelsup = (*rte).ctelevelsup;
            cteroot = root;
            /* while (levelsup-- > 0); levelsup is not read after the loop */
            while levelsup > 0 {
                levelsup -= 1;
                cteroot = (*cteroot).parent_root;
                if cteroot.is_null() {
                    /* shouldn't happen */
                    elog!(ERROR, "bad levelsup for CTE \"%s\"", (*rte).ctename);
                }
            }

            /*
             * Note: cte_plan_ids can be shorter than cteList, if we are still
             * working on planning the CTEs (ie, this is a side-reference from
             * another CTE).  So we mustn't use forboth here.
             */
            ndx = 0;
            foreach!(lc, (*(*cteroot).parse).cteList, {
                let cte: *mut CommonTableExpr = *lfirst(lc) as *mut CommonTableExpr;

                if strcmp((*cte).ctename, (*rte).ctename) == 0 {
                    break;
                }
                ndx += 1;
            });
            if lc.is_null() {
                /* shouldn't happen */
                elog!(ERROR, "could not find CTE \"%s\"", (*rte).ctename);
            }
            if ndx >= list_length((*cteroot).cte_plan_ids) {
                elog!(ERROR, "could not find plan for CTE \"%s\"", (*rte).ctename);
            }
            plan_id = list_nth_int((*cteroot).cte_plan_ids, ndx);
            if plan_id <= 0 {
                elog!(ERROR, "no plan was made for CTE \"%s\"", (*rte).ctename);
            }
            subroot = list_nth((*(*root).glob).subroots, plan_id - 1) as *mut PlannerInfo;
        }

        /* If the subquery hasn't been planned yet, we have to punt */
        if subroot.is_null() {
            return;
        }
        Assert!(IsA(subroot, T_PlannerInfo));

        /*
         * We must use the subquery parsetree as mangled by the planner, not
         * the raw version from the RTE, because we need a Var that will refer
         * to the subroot's live RelOptInfos.  For instance, if any subquery
         * pullup happened during planning, Vars in the targetlist might have
         * gotten replaced, and we need to see the replacement expressions.
         */
        subquery = (*subroot).parse;
        Assert!(IsA(subquery, T_Query));

        /*
         * Punt if subquery uses set operations or grouping sets, as these
         * will mash underlying columns' stats beyond recognition.  (Set ops
         * are particularly nasty; if we forged ahead, we would return stats
         * relevant to only the leftmost subselect...)	DISTINCT is also
         * problematic, but we check that later because there is a possibility
         * of learning something even with it.
         */
        if !(*subquery).setOperations.is_null() || !(*subquery).groupingSets.is_null() {
            return;
        }

        /* Get the subquery output expression referenced by the upper Var */
        if !(*subquery).returningList.is_null() {
            subtlist = (*subquery).returningList;
        } else {
            subtlist = (*subquery).targetList;
        }
        ste = get_tle_by_resno(subtlist, (*var).varattno);
        if ste.is_null() || (*ste).resjunk {
            elog!(
                ERROR,
                "subquery %s does not have attribute %d",
                (*(*rte).eref).aliasname,
                (*var).varattno as c_int
            );
        }
        var = (*ste).expr as *mut Var;

        /*
         * If subquery uses DISTINCT, we can't make use of any stats for the
         * variable ... but, if it's the only DISTINCT column, we are entitled
         * to consider it unique.  We do the test this way so that it works
         * for cases involving DISTINCT ON.
         */
        if !(*subquery).distinctClause.is_null() {
            if list_length((*subquery).distinctClause) == 1
                && targetIsInSortList(ste, InvalidOid, (*subquery).distinctClause)
            {
                (*vardata).isunique = true;
            }
            /* cannot go further */
            return;
        }

        /* The same idea as with DISTINCT clause works for a GROUP-BY too */
        if !(*subquery).groupClause.is_null() {
            if list_length((*subquery).groupClause) == 1
                && targetIsInSortList(ste, InvalidOid, (*subquery).groupClause)
            {
                (*vardata).isunique = true;
            }
            /* cannot go further */
            return;
        }

        /*
         * If the sub-query originated from a view with the security_barrier
         * attribute, we must not look at the variable's statistics, though it
         * seems all right to notice the existence of a DISTINCT clause. So
         * stop here.
         *
         * This is probably a harsher restriction than necessary; it's
         * certainly OK for the selectivity estimator (which is a C function,
         * and therefore omnipotent anyway) to look at the statistics.  But
         * many selectivity estimators will happily *invoke the operator
         * function* to try to work out a good estimate - and that's not OK.
         * So for now, don't dig down for stats.
         */
        if (*rte).security_barrier {
            return;
        }

        /* Can only handle a simple Var of subquery's query level */
        if !var.is_null() && IsA(var, T_Var) && (*var).varlevelsup == 0 {
            /*
             * OK, recurse into the subquery.  Note that the original setting
             * of vardata->isunique (which will surely be false) is left
             * unchanged in this situation.  That's what we want, since even
             * if the underlying column is unique, the subquery may have
             * joined to other tables in a way that creates duplicates.
             */
            examine_simple_variable(subroot, var, vardata);
        }
    } else {
        /*
         * Otherwise, the Var comes from a FUNCTION or VALUES RTE.  (We won't
         * see RTE_JOIN here because join alias Vars have already been
         * flattened.)	There's not much we can do with function outputs, but
         * maybe someday try to be smarter about VALUES.
         */
    }
}

/*
 * all_rows_selectable
 *		Test whether the user has permission to select all rows from a given
 *		relation.
 *
 * Inputs:
 *	root: the planner info
 *	varno: the index of the relation (assumed to be an RTE_RELATION)
 *	varattnos: the attributes for which permission is required, or NULL if
 *		whole-table access is required
 *
 * Returns true if the user has the required select permissions, and there are
 * no securityQuals from security barrier views or RLS policies.
 *
 * Note that if the relation is an inheritance child relation, securityQuals
 * and access permissions are checked against the inheritance root parent (the
 * relation actually mentioned in the query) --- see the comments in
 * expand_single_inheritance_child() for an explanation of why it has to be
 * done this way.
 *
 * If varattnos is non-NULL, its attribute numbers should be offset by
 * FirstLowInvalidHeapAttributeNumber so that system attributes can be
 * checked.  If varattnos is NULL, only table-level SELECT privileges are
 * checked, not any column-level privileges.
 *
 * Note: if the relation is accessed via a view, this function actually tests
 * whether the view owner has permission to select from the relation.  To
 * ensure that the current user has permission, it is also necessary to check
 * that the current user has permission to select from the view, which we do
 * at planner-startup --- see subquery_planner().
 *
 * This is exported so that other estimation functions can use it.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn all_rows_selectable(
    root: *mut PlannerInfo,
    mut varno: Index,
    mut varattnos: *mut Bitmapset,
) -> bool {
    /* the Index varno is converted to int by the argument */
    let rel: *mut RelOptInfo = find_base_rel_noerr(root, varno as c_int);
    let mut rte: *mut RangeTblEntry = planner_rt_fetch(varno, root);
    let mut userid: Oid;
    let mut varattno: c_int;

    Assert!((*rte).rtekind == RTE_RELATION);

    /*
     * Determine the user ID to use for privilege checks (either the current
     * user or the view owner, if we're accessing the table via a view).
     *
     * Normally the relation will have an associated RelOptInfo from which we
     * can find the userid, but it might not if it's a RETURNING Var for an
     * INSERT target relation.  In that case use the RTEPermissionInfo
     * associated with the RTE.
     *
     * If we navigate up to a parent relation, we keep using the same userid,
     * since it's the same in all relations of a given inheritance tree.
     */
    if !rel.is_null() {
        userid = (*rel).userid;
    } else {
        let perminfo: *mut RTEPermissionInfo;

        perminfo = getRTEPermissionInfo((*(*root).parse).rteperminfos, rte);
        userid = (*perminfo).checkAsUser;
    }
    if !OidIsValid(userid) {
        userid = GetUserId();
    }

    /*
     * Permissions and securityQuals must be checked on the table actually
     * mentioned in the query, so if this is an inheritance child, navigate up
     * to the inheritance root parent.  If the user can read the whole table
     * or the required columns there, then they can read from the child table
     * too.  For per-column checks, we must find out which of the root
     * parent's attributes the child relation's attributes correspond to.
     */
    if !(*root).append_rel_array.is_null() {
        let mut appinfo: *mut AppendRelInfo;

        appinfo = *(*root).append_rel_array.add(varno as usize);

        /*
         * Partitions are mapped to their immediate parent, not the root
         * parent, so must be ready to walk up multiple AppendRelInfos.  But
         * stop if we hit a parent that is not RTE_RELATION --- that's a
         * flattened UNION ALL subquery, not an inheritance parent.
         */
        while !appinfo.is_null()
            && (*planner_rt_fetch((*appinfo).parent_relid, root)).rtekind == RTE_RELATION
        {
            let mut parent_varattnos: *mut Bitmapset = null_mut();

            /*
             * For each child attribute, find the corresponding parent
             * attribute.  In rare cases, the attribute may be local to the
             * child table, in which case, we've got to live with having no
             * access to this column.
             */
            varattno = -1;
            loop {
                varattno = bms_next_member(varattnos, varattno);
                if varattno < 0 {
                    break;
                }
                let mut attno: AttrNumber;
                let mut parent_attno: AttrNumber;

                /* computed in int, converted to AttrNumber by the assignment */
                attno = (varattno + FirstLowInvalidHeapAttributeNumber) as AttrNumber;

                if attno as c_int == InvalidAttrNumber {
                    /*
                     * Whole-row reference, so must map each column of the
                     * child to the parent table.
                     */
                    attno = 1;
                    while attno as c_int <= (*appinfo).num_child_cols {
                        parent_attno = *(*appinfo)
                            .parent_colnos
                            .offset((attno as c_int - 1) as isize);
                        if parent_attno == 0 {
                            return false; /* attr is local to child */
                        }
                        parent_varattnos = bms_add_member(
                            parent_varattnos,
                            parent_attno as c_int - FirstLowInvalidHeapAttributeNumber,
                        );
                        attno += 1;
                    }
                } else {
                    if attno < 0 {
                        /* System attnos are the same in all tables */
                        parent_attno = attno;
                    } else {
                        if attno as c_int > (*appinfo).num_child_cols {
                            return false; /* safety check */
                        }
                        parent_attno = *(*appinfo)
                            .parent_colnos
                            .offset((attno as c_int - 1) as isize);
                        if parent_attno == 0 {
                            return false; /* attr is local to child */
                        }
                    }
                    parent_varattnos = bms_add_member(
                        parent_varattnos,
                        parent_attno as c_int - FirstLowInvalidHeapAttributeNumber,
                    );
                }
            }

            /* If the parent is itself a child, continue up */
            varno = (*appinfo).parent_relid;
            varattnos = parent_varattnos;
            appinfo = *(*root).append_rel_array.add(varno as usize);
        }

        /* Perform the access check on this parent rel */
        rte = planner_rt_fetch(varno, root);
        Assert!((*rte).rtekind == RTE_RELATION);
    }

    /*
     * For all rows to be accessible, there must be no securityQuals from
     * security barrier views or RLS policies.
     */
    if !(*rte).securityQuals.is_null() {
        return false;
    }

    /*
     * Test for table-level SELECT privilege.
     *
     * If varattnos is non-NULL, this is sufficient to give access to all
     * requested attributes, even for a child table, since we have verified
     * that all required child columns have matching parent columns.
     *
     * If varattnos is NULL (whole-table access requested), this doesn't
     * necessarily guarantee that the user can read all columns of a child
     * table, but we allow it anyway (see comments in examine_variable()) and
     * don't bother checking any column privileges.
     */
    if pg_class_aclcheck((*rte).relid, userid, ACL_SELECT as AclMode) == ACLCHECK_OK {
        return true;
    }

    if varattnos.is_null() {
        return false; /* whole-table access requested */
    }

    /*
     * Don't have table-level SELECT privilege, so check per-column
     * privileges.
     */
    varattno = -1;
    loop {
        varattno = bms_next_member(varattnos, varattno);
        if varattno < 0 {
            break;
        }
        /* computed in int, converted to AttrNumber by the initialization */
        let attno: AttrNumber = (varattno + FirstLowInvalidHeapAttributeNumber) as AttrNumber;

        if attno as c_int == InvalidAttrNumber {
            /* Whole-row reference, so must have access to all columns */
            if pg_attribute_aclcheck_all((*rte).relid, userid, ACL_SELECT as AclMode, ACLMASK_ALL)
                != ACLCHECK_OK
            {
                return false;
            }
        } else if pg_attribute_aclcheck((*rte).relid, attno, userid, ACL_SELECT as AclMode)
            != ACLCHECK_OK
        {
            return false;
        }
    }

    /* If we reach here, have all required column privileges */
    true
}

/*
 * examine_indexcol_variable
 *		Try to look up statistical data about an index column/expression.
 *		Fill in a VariableStatData struct to describe the column.
 *
 * Inputs:
 *	root: the planner info
 *	index: the index whose column we're interested in
 *	indexcol: 0-based index column number (subscripts index->indexkeys[])
 *
 * Outputs: *vardata is filled as follows:
 *	var: the input expression (with any binary relabeling stripped, if
 *		it is or contains a variable; but otherwise the type is preserved)
 *	rel: RelOptInfo for table relation containing variable.
 *	statsTuple: the pg_statistic entry for the variable, if one exists;
 *		otherwise NULL.
 *	freefunc: pointer to a function to release statsTuple with.
 *
 * Caller is responsible for doing ReleaseVariableStats() before exiting.
 */
unsafe fn examine_indexcol_variable(
    root: *mut PlannerInfo,
    index: *mut IndexOptInfo,
    indexcol: c_int,
    vardata: *mut VariableStatData,
) {
    pg_func!(examine_indexcol_variable);
    let colnum: AttrNumber;
    let relid: Oid;

    if *(*index).indexkeys.offset(indexcol as isize) != 0 {
        /* Simple variable --- look to stats for the underlying table */
        let rte: *mut RangeTblEntry = planner_rt_fetch((*(*index).rel).relid, root);

        Assert!((*rte).rtekind == RTE_RELATION);
        relid = (*rte).relid;
        Assert!(relid != InvalidOid);
        /* the int is converted to AttrNumber by the assignment */
        colnum = *(*index).indexkeys.offset(indexcol as isize) as AttrNumber;
        (*vardata).rel = (*index).rel;

        if let Some(hook) = get_relation_stats_hook
            && hook(root, rte, colnum, vardata)
        {
            /*
             * The hook took control of acquiring a stats tuple.  If it did
             * supply a tuple, it'd better have supplied a freefunc.
             */
            if HeapTupleIsValid((*vardata).statsTuple) && (*vardata).freefunc.is_none() {
                elog!(ERROR, "no function provided to release variable stats with");
            }
        } else {
            (*vardata).statsTuple = SearchSysCache3(
                STATRELATTINH,
                ObjectIdGetDatum(relid),
                Int16GetDatum(colnum),
                BoolGetDatum((*rte).inh),
            );
            (*vardata).freefunc = Some(ReleaseSysCache);
        }
    } else {
        /* Expression --- maybe there are stats for the index itself */
        relid = (*index).indexoid;
        /* computed in int, converted to AttrNumber by the assignment */
        colnum = (indexcol + 1) as AttrNumber;

        if let Some(hook) = get_index_stats_hook
            && hook(root, relid, colnum, vardata)
        {
            /*
             * The hook took control of acquiring a stats tuple.  If it did
             * supply a tuple, it'd better have supplied a freefunc.
             */
            if HeapTupleIsValid((*vardata).statsTuple) && (*vardata).freefunc.is_none() {
                elog!(ERROR, "no function provided to release variable stats with");
            }
        } else {
            (*vardata).statsTuple = SearchSysCache3(
                STATRELATTINH,
                ObjectIdGetDatum(relid),
                Int16GetDatum(colnum),
                BoolGetDatum(false),
            );
            (*vardata).freefunc = Some(ReleaseSysCache);
        }
    }
}

/*
 * Check whether it is permitted to call func_oid passing some of the
 * pg_statistic data in vardata.  We allow this if either of the following
 * conditions is met: (1) the user has SELECT privileges on the table or
 * column underlying the pg_statistic data and there are no securityQuals from
 * security barrier views or RLS policies, or (2) the function is marked
 * leakproof.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn statistic_proc_security_check(
    vardata: *mut VariableStatData,
    func_oid: Oid,
) -> bool {
    pg_func!(statistic_proc_security_check);
    if (*vardata).acl_ok {
        return true; /* have SELECT privs and no securityQuals */
    }

    if !OidIsValid(func_oid) {
        return false;
    }

    if get_func_leakproof(func_oid) {
        return true;
    }

    ereport!(
        DEBUG2,
        errmsg_internal!(
            "not using statistics because function \"%s\" is not leakproof",
            get_func_name(func_oid)
        )
    );
    false
}

/*
 * get_variable_numdistinct
 *	  Estimate the number of distinct values of a variable.
 *
 * vardata: results of examine_variable
 * *isdefault: set to true if the result is a default rather than based on
 * anything meaningful.
 *
 * NB: be careful to produce a positive integral result, since callers may
 * compare the result to exact integer counts, or might divide by it.
 */
#[unsafe(no_mangle)]
#[allow(clippy::neg_multiply)] /* -1.0 * (1.0 - stanullfrac), as the C writes it */
pub unsafe extern "C" fn get_variable_numdistinct(
    vardata: *mut VariableStatData,
    isdefault: *mut bool,
) -> f64 {
    let mut stadistinct: f64;
    let mut stanullfrac: f64 = 0.0;
    let ntuples: f64;

    *isdefault = false;

    /*
     * Determine the stadistinct value to use.  There are cases where we can
     * get an estimate even without a pg_statistic entry, or can get a better
     * value than is in pg_statistic.  Grab stanullfrac too if we can find it
     * (otherwise, assume no nulls, for lack of any better idea).
     */
    if HeapTupleIsValid((*vardata).statsTuple) {
        /* Use the pg_statistic entry */
        let stats: Form_pg_statistic;

        stats = GETSTRUCT((*vardata).statsTuple) as Form_pg_statistic;
        /* float4 fields, promoted to double by the assignments */
        stadistinct = (*stats).stadistinct as f64;
        stanullfrac = (*stats).stanullfrac as f64;
    } else if (*vardata).vartype == BOOLOID as Oid {
        /*
         * Special-case boolean columns: presumably, two distinct values.
         *
         * Are there any other datatypes we should wire in special estimates
         * for?
         */
        stadistinct = 2.0;
    } else if !(*vardata).rel.is_null() && (*(*vardata).rel).rtekind == RTE_VALUES {
        /*
         * If the Var represents a column of a VALUES RTE, assume it's unique.
         * This could of course be very wrong, but it should tend to be true
         * in well-written queries.  We could consider examining the VALUES'
         * contents to get some real statistics; but that only works if the
         * entries are all constants, and it would be pretty expensive anyway.
         */
        stadistinct = -1.0; /* unique (and all non null) */
    } else {
        /*
         * We don't keep statistics for system columns, but in some cases we
         * can infer distinctness anyway.
         */
        if !(*vardata).var.is_null() && IsA((*vardata).var, T_Var) {
            /* the AttrNumber is promoted to int for the switch */
            match (*((*vardata).var as *mut Var)).varattno as c_int {
                SelfItemPointerAttributeNumber => {
                    stadistinct = -1.0; /* unique (and all non null) */
                }
                TableOidAttributeNumber => {
                    stadistinct = 1.0; /* only 1 value */
                }
                _ => {
                    stadistinct = 0.0; /* means "unknown" */
                }
            }
        } else {
            stadistinct = 0.0; /* means "unknown" */
        }

        /*
         * XXX consider using estimate_num_groups on expressions?
         */
    }

    /*
     * If there is a unique index, DISTINCT or GROUP-BY clause for the
     * variable, assume it is unique no matter what pg_statistic says; the
     * statistics could be out of date, or we might have found a partial
     * unique index that proves the var is unique for this query.  However,
     * we'd better still believe the null-fraction statistic.
     */
    if (*vardata).isunique {
        stadistinct = -1.0 * (1.0 - stanullfrac);
    }

    /*
     * If we had an absolute estimate, use that.
     */
    if stadistinct > 0.0 {
        return clamp_row_est(stadistinct);
    }

    /*
     * Otherwise we need to get the relation size; punt if not available.
     */
    if (*vardata).rel.is_null() {
        *isdefault = true;
        /* the int is converted to the double return type */
        return DEFAULT_NUM_DISTINCT as f64;
    }
    ntuples = (*(*vardata).rel).tuples;
    if ntuples <= 0.0 {
        *isdefault = true;
        /* the int is converted to the double return type */
        return DEFAULT_NUM_DISTINCT as f64;
    }

    /*
     * If we had a relative estimate, use that.
     */
    if stadistinct < 0.0 {
        return clamp_row_est(-stadistinct * ntuples);
    }

    /*
     * With no data, estimate ndistinct = ntuples if the table is small, else
     * use default.  We use DEFAULT_NUM_DISTINCT as the cutoff for "small" so
     * that the behavior isn't discontinuous.
     */
    /* the int is converted to double for the comparison */
    if ntuples < DEFAULT_NUM_DISTINCT as f64 {
        return clamp_row_est(ntuples);
    }

    *isdefault = true;
    /* the int is converted to the double return type */
    DEFAULT_NUM_DISTINCT as f64
}

/*
 * get_variable_range
 *		Estimate the minimum and maximum value of the specified variable.
 *		If successful, store values in *min and *max, and return true.
 *		If no data available, return false.
 *
 * sortop is the "<" comparison operator to use.  This should generally
 * be "<" not ">", as only the former is likely to be found in pg_statistic.
 * The collation must be specified too.
 */
#[allow(unused_variables)] /* root and the #ifdef NOT_USED block */
unsafe fn get_variable_range(
    root: *mut PlannerInfo,
    vardata: *mut VariableStatData,
    sortop: Oid,
    collation: Oid,
    min: *mut Datum,
    max: *mut Datum,
) -> bool {
    let mut tmin: Datum = 0;
    let mut tmax: Datum = 0;
    let mut have_data: bool = false;
    let mut typLen: int16 = 0;
    let mut typByVal: bool = false;
    let opfuncoid: Oid;
    /* only fn_oid is set before fmgr_info fills the rest */
    let mut opproc = MaybeUninit::<FmgrInfo>::uninit();
    /* filled in by get_attstatsslot */
    let mut sslot = MaybeUninit::<AttStatsSlot>::uninit();

    /*
     * XXX It's very tempting to try to use the actual column min and max, if
     * we can get them relatively-cheaply with an index probe.  However, since
     * this function is called many times during join planning, that could
     * have unpleasant effects on planning speed.  Need more investigation
     * before enabling this.
     */
    /*
     * #ifdef NOT_USED
     *	if (get_actual_variable_range(root, vardata, sortop, collation, min, max))
     *		return true;
     * #endif
     *
     * NOT_USED is never defined; the block is kept as this comment.
     */

    if !HeapTupleIsValid((*vardata).statsTuple) {
        /* no stats available, so default result */
        return false;
    }

    /*
     * If we can't apply the sortop to the stats data, just fail.  In
     * principle, if there's a histogram and no MCVs, we could return the
     * histogram endpoints without ever applying the sortop ... but it's
     * probably not worth trying, because whatever the caller wants to do with
     * the endpoints would likely fail the security check too.
     */
    opfuncoid = get_opcode(sortop);
    if !statistic_proc_security_check(vardata, opfuncoid) {
        return false;
    }

    (*opproc.as_mut_ptr()).fn_oid = InvalidOid; /* mark this as not looked up yet */

    get_typlenbyval((*vardata).atttype, &raw mut typLen, &raw mut typByVal);

    /*
     * If there is a histogram with the ordering we want, grab the first and
     * last values.
     */
    if get_attstatsslot(
        sslot.as_mut_ptr(),
        (*vardata).statsTuple,
        STATISTIC_KIND_HISTOGRAM,
        sortop,
        ATTSTATSSLOT_VALUES,
    ) {
        if (*sslot.as_ptr()).stacoll == collation && (*sslot.as_ptr()).nvalues > 0 {
            tmin = datumCopy(
                *(*sslot.as_ptr()).values.offset(0),
                typByVal,
                typLen as c_int,
            );
            tmax = datumCopy(
                *(*sslot.as_ptr())
                    .values
                    .offset(((*sslot.as_ptr()).nvalues - 1) as isize),
                typByVal,
                typLen as c_int,
            );
            have_data = true;
        }
        free_attstatsslot(sslot.as_mut_ptr());
    }

    /*
     * Otherwise, if there is a histogram with some other ordering, scan it
     * and get the min and max values according to the ordering we want.  This
     * of course may not find values that are really extremal according to our
     * ordering, but it beats ignoring available data.
     */
    if !have_data
        && get_attstatsslot(
            sslot.as_mut_ptr(),
            (*vardata).statsTuple,
            STATISTIC_KIND_HISTOGRAM,
            InvalidOid,
            ATTSTATSSLOT_VALUES,
        )
    {
        get_stats_slot_range(
            sslot.as_mut_ptr(),
            opfuncoid,
            opproc.as_mut_ptr(),
            collation,
            typLen,
            typByVal,
            &raw mut tmin,
            &raw mut tmax,
            &raw mut have_data,
        );
        free_attstatsslot(sslot.as_mut_ptr());
    }

    /*
     * If we have most-common-values info, look for extreme MCVs.  This is
     * needed even if we also have a histogram, since the histogram excludes
     * the MCVs.  However, if we *only* have MCVs and no histogram, we should
     * be pretty wary of deciding that that is a full representation of the
     * data.  Proceed only if the MCVs represent the whole table (to within
     * roundoff error).
     */
    if get_attstatsslot(
        sslot.as_mut_ptr(),
        (*vardata).statsTuple,
        STATISTIC_KIND_MCV,
        InvalidOid,
        if have_data {
            ATTSTATSSLOT_VALUES
        } else {
            ATTSTATSSLOT_VALUES | ATTSTATSSLOT_NUMBERS
        },
    ) {
        let mut use_mcvs: bool = have_data;

        if !have_data {
            let mut sumcommon: f64 = 0.0;
            let nullfrac: f64;
            let mut i: c_int;

            i = 0;
            while i < (*sslot.as_ptr()).nnumbers {
                /* the float4 is promoted to double for the addition */
                sumcommon += *(*sslot.as_ptr()).numbers.offset(i as isize) as f64;
                i += 1;
            }
            /* the float4 is promoted to double by the assignment */
            nullfrac =
                (*(GETSTRUCT((*vardata).statsTuple) as Form_pg_statistic)).stanullfrac as f64;
            if sumcommon + nullfrac > 0.99999 {
                use_mcvs = true;
            }
        }

        if use_mcvs {
            get_stats_slot_range(
                sslot.as_mut_ptr(),
                opfuncoid,
                opproc.as_mut_ptr(),
                collation,
                typLen,
                typByVal,
                &raw mut tmin,
                &raw mut tmax,
                &raw mut have_data,
            );
        }
        free_attstatsslot(sslot.as_mut_ptr());
    }

    *min = tmin;
    *max = tmax;
    have_data
}

/*
 * get_stats_slot_range: scan sslot for min/max values
 *
 * Subroutine for get_variable_range: update min/max/have_data according
 * to what we find in the statistics array.
 */
#[allow(clippy::too_many_arguments)]
unsafe fn get_stats_slot_range(
    sslot: *mut AttStatsSlot,
    opfuncoid: Oid,
    opproc: *mut FmgrInfo,
    collation: Oid,
    typLen: int16,
    typByVal: bool,
    min: *mut Datum,
    max: *mut Datum,
    p_have_data: *mut bool,
) {
    let mut tmin: Datum = *min;
    let mut tmax: Datum = *max;
    let mut have_data: bool = *p_have_data;
    let mut found_tmin: bool = false;
    let mut found_tmax: bool = false;

    /* Look up the comparison function, if we didn't already do so */
    if (*opproc).fn_oid != opfuncoid {
        fmgr_info(opfuncoid, opproc);
    }

    /* Scan all the slot's values */
    let mut i: c_int = 0;
    while i < (*sslot).nvalues {
        if !have_data {
            tmax = *(*sslot).values.offset(i as isize);
            tmin = tmax;
            found_tmax = true;
            found_tmin = found_tmax;
            have_data = true;
            *p_have_data = have_data;
            i += 1;
            continue;
        }
        if DatumGetBool(FunctionCall2Coll(
            opproc,
            collation,
            *(*sslot).values.offset(i as isize),
            tmin,
        )) {
            tmin = *(*sslot).values.offset(i as isize);
            found_tmin = true;
        }
        if DatumGetBool(FunctionCall2Coll(
            opproc,
            collation,
            tmax,
            *(*sslot).values.offset(i as isize),
        )) {
            tmax = *(*sslot).values.offset(i as isize);
            found_tmax = true;
        }
        i += 1;
    }

    /*
     * Copy the slot's values, if we found new extreme values.
     */
    if found_tmin {
        *min = datumCopy(tmin, typByVal, typLen as c_int);
    }
    if found_tmax {
        *max = datumCopy(tmax, typByVal, typLen as c_int);
    }
}

/*
 * get_actual_variable_range
 *		Attempt to identify the current *actual* minimum and/or maximum
 *		of the specified variable, by looking for a suitable btree index
 *		and fetching its low and/or high values.
 *		If successful, store values in *min and *max, and return true.
 *		(Either pointer can be NULL if that endpoint isn't needed.)
 *		If unsuccessful, return false.
 *
 * sortop is the "<" comparison operator to use.
 * collation is the required collation.
 */
unsafe fn get_actual_variable_range(
    root: *mut PlannerInfo,
    vardata: *mut VariableStatData,
    sortop: Oid,
    collation: Oid,
    min: *mut Datum,
    max: *mut Datum,
) -> bool {
    let mut have_data: bool = false;
    let rel: *mut RelOptInfo = (*vardata).rel;
    let rte: *mut RangeTblEntry;
    let mut lc: *mut ListCell;

    /* No hope if no relation or it doesn't have indexes */
    if rel.is_null() || (*rel).indexlist.is_null() {
        return false;
    }
    /* If it has indexes it must be a plain relation */
    rte = *(*root).simple_rte_array.add((*rel).relid as usize);
    Assert!((*rte).rtekind == RTE_RELATION);

    /* ignore partitioned tables.  Any indexes here are not real indexes */
    if (*rte).relkind == RELKIND_PARTITIONED_TABLE as c_char {
        return false;
    }

    /* Search through the indexes to see if any match our problem */
    foreach!(lc, (*rel).indexlist, {
        let index: *mut IndexOptInfo = *lfirst(lc) as *mut IndexOptInfo;
        let indexscandir: ScanDirection;
        let strategy: StrategyNumber;

        /* Ignore non-ordering indexes */
        if (*index).sortopfamily.is_null() {
            continue;
        }

        /*
         * Ignore partial indexes --- we only want stats that cover the entire
         * relation.
         */
        if !(*index).indpred.is_null() {
            continue;
        }

        /*
         * The index list might include hypothetical indexes inserted by a
         * get_relation_info hook --- don't try to access them.
         */
        if (*index).hypothetical {
            continue;
        }

        /*
         * get_actual_variable_endpoint uses the index-only-scan machinery, so
         * ignore indexes that can't use it on their first column.
         */
        if !*(*index).canreturn.offset(0) {
            continue;
        }

        /*
         * The first index column must match the desired variable, sortop, and
         * collation --- but we can use a descending-order index.
         */
        if collation != *(*index).indexcollations.offset(0) {
            continue; /* test first 'cause it's cheapest */
        }
        if !match_index_to_operand((*vardata).var, 0, index) {
            continue;
        }
        /* the int is converted to StrategyNumber by the assignment */
        strategy =
            get_op_opfamily_strategy(sortop, *(*index).sortopfamily.offset(0)) as StrategyNumber;
        match IndexAmTranslateStrategy(
            strategy,
            (*index).relam,
            *(*index).sortopfamily.offset(0),
            true,
        ) {
            COMPARE_LT => {
                if *(*index).reverse_sort.offset(0) {
                    indexscandir = BackwardScanDirection;
                } else {
                    indexscandir = ForwardScanDirection;
                }
            }
            COMPARE_GT => {
                if *(*index).reverse_sort.offset(0) {
                    indexscandir = ForwardScanDirection;
                } else {
                    indexscandir = BackwardScanDirection;
                }
            }
            _ => {
                /* index doesn't match the sortop */
                continue;
            }
        }

        /*
         * Found a suitable index to extract data from.  Set up some data that
         * can be used by both invocations of get_actual_variable_endpoint.
         */
        {
            let tmpcontext: MemoryContext;
            let oldcontext: MemoryContext;
            let heapRel: Relation;
            let indexRel: Relation;
            let slot: *mut TupleTableSlot;
            let mut typLen: int16 = 0;
            let mut typByVal: bool = false;
            /* filled in by ScanKeyEntryInitialize */
            let mut scankeys = MaybeUninit::<[ScanKeyData; 1]>::uninit();

            /* Make sure any cruft gets recycled when we're done */
            tmpcontext = AllocSetContextCreate(
                CurrentMemoryContext,
                c"get_actual_variable_range workspace",
                /* ALLOCSET_DEFAULT_SIZES */
                ALLOCSET_DEFAULT_MINSIZE as Size,
                ALLOCSET_DEFAULT_INITSIZE as Size,
                ALLOCSET_DEFAULT_MAXSIZE as Size,
            );
            oldcontext = MemoryContextSwitchTo(tmpcontext);

            /*
             * Open the table and index so we can read from them.  We should
             * already have some type of lock on each.
             */
            heapRel = table_open((*rte).relid, NoLock as LOCKMODE);
            indexRel = index_open((*index).indexoid, NoLock as LOCKMODE);

            /* build some stuff needed for indexscan execution */
            slot = table_slot_create(heapRel, null_mut());
            get_typlenbyval((*vardata).atttype, &raw mut typLen, &raw mut typByVal);

            /* set up an IS NOT NULL scan key so that we ignore nulls */
            ScanKeyEntryInitialize(
                scankeys.as_mut_ptr().cast::<ScanKeyData>(),
                SK_ISNULL | SK_SEARCHNOTNULL,
                1,               /* index col to scan */
                InvalidStrategy, /* no strategy */
                InvalidOid,      /* no strategy subtype */
                InvalidOid,      /* no collation */
                InvalidOid,      /* no reg proc for this */
                0 as Datum,      /* constant */
            );

            /* If min is requested ... */
            if !min.is_null() {
                have_data = get_actual_variable_endpoint(
                    heapRel,
                    indexRel,
                    indexscandir,
                    scankeys.as_mut_ptr().cast::<ScanKeyData>(),
                    typLen,
                    typByVal,
                    slot,
                    oldcontext,
                    min,
                );
            } else {
                /* If min not requested, still want to fetch max */
                have_data = true;
            }

            /* If max is requested, and we didn't already fail ... */
            if !max.is_null() && have_data {
                /* scan in the opposite direction; all else is the same */
                have_data = get_actual_variable_endpoint(
                    heapRel,
                    indexRel,
                    -indexscandir,
                    scankeys.as_mut_ptr().cast::<ScanKeyData>(),
                    typLen,
                    typByVal,
                    slot,
                    oldcontext,
                    max,
                );
            }

            /* Clean everything up */
            ExecDropSingleTupleTableSlot(slot);

            index_close(indexRel, NoLock as LOCKMODE);
            table_close(heapRel, NoLock as LOCKMODE);

            MemoryContextSwitchTo(oldcontext);
            MemoryContextDelete(tmpcontext);

            /* And we're done */
            break;
        }
    });

    have_data
}

/*
 * Get one endpoint datum (min or max depending on indexscandir) from the
 * specified index.  Return true if successful, false if not.
 * On success, endpoint value is stored to *endpointDatum (and copied into
 * outercontext).
 *
 * scankeys is a 1-element scankey array set up to reject nulls.
 * typLen/typByVal describe the datatype of the index's first column.
 * tableslot is a slot suitable to hold table tuples, in case we need
 * to probe the heap.
 * (We could compute these values locally, but that would mean computing them
 * twice when get_actual_variable_range needs both the min and the max.)
 *
 * Failure occurs either when the index is empty, or we decide that it's
 * taking too long to find a suitable tuple.
 */
#[allow(clippy::too_many_arguments)]
unsafe fn get_actual_variable_endpoint(
    heapRel: Relation,
    indexRel: Relation,
    indexscandir: ScanDirection,
    scankeys: ScanKey,
    typLen: int16,
    typByVal: bool,
    tableslot: *mut TupleTableSlot,
    outercontext: MemoryContext,
    endpointDatum: *mut Datum,
) -> bool {
    pg_func!(get_actual_variable_endpoint);
    let mut have_data: bool = false;
    /* only the two fields InitNonVacuumableSnapshot sets are written */
    let mut SnapshotNonVacuumable = MaybeUninit::<SnapshotData>::uninit();
    let index_scan: IndexScanDesc;
    let mut vmbuffer: Buffer = InvalidBuffer;
    let mut last_heap_block: BlockNumber = InvalidBlockNumber;
    let mut n_visited_heap_pages: c_int = 0;
    let mut tid: ItemPointer;
    let mut values: [Datum; INDEX_MAX_KEYS as usize] = [0; INDEX_MAX_KEYS as usize];
    let mut isnull: [bool; INDEX_MAX_KEYS as usize] = [false; INDEX_MAX_KEYS as usize];
    let oldcontext: MemoryContext;

    /*
     * We use the index-only-scan machinery for this.  With mostly-static
     * tables that's a win because it avoids a heap visit.  It's also a win
     * for dynamic data, but the reason is less obvious; read on for details.
     *
     * In principle, we should scan the index with our current active
     * snapshot, which is the best approximation we've got to what the query
     * will see when executed.  But that won't be exact if a new snap is taken
     * before running the query, and it can be very expensive if a lot of
     * recently-dead or uncommitted rows exist at the beginning or end of the
     * index (because we'll laboriously fetch each one and reject it).
     * Instead, we use SnapshotNonVacuumable.  That will accept recently-dead
     * and uncommitted rows as well as normal visible rows.  On the other
     * hand, it will reject known-dead rows, and thus not give a bogus answer
     * when the extreme value has been deleted (unless the deletion was quite
     * recent); that case motivates not using SnapshotAny here.
     *
     * A crucial point here is that SnapshotNonVacuumable, with
     * GlobalVisTestFor(heapRel) as horizon, yields the inverse of the
     * condition that the indexscan will use to decide that index entries are
     * killable (see heap_hot_search_buffer()).  Therefore, if the snapshot
     * rejects a tuple (or more precisely, all tuples of a HOT chain) and we
     * have to continue scanning past it, we know that the indexscan will mark
     * that index entry killed.  That means that the next
     * get_actual_variable_endpoint() call will not have to re-consider that
     * index entry.  In this way we avoid repetitive work when this function
     * is used a lot during planning.
     *
     * But using SnapshotNonVacuumable creates a hazard of its own.  In a
     * recently-created index, some index entries may point at "broken" HOT
     * chains in which not all the tuple versions contain data matching the
     * index entry.  The live tuple version(s) certainly do match the index,
     * but SnapshotNonVacuumable can accept recently-dead tuple versions that
     * don't match.  Hence, if we took data from the selected heap tuple, we
     * might get a bogus answer that's not close to the index extremal value,
     * or could even be NULL.  We avoid this hazard because we take the data
     * from the index entry not the heap.
     *
     * Despite all this care, there are situations where we might find many
     * non-visible tuples near the end of the index.  We don't want to expend
     * a huge amount of time here, so we give up once we've read too many heap
     * pages.  When we fail for that reason, the caller will end up using
     * whatever extremal value is recorded in pg_statistic.
     */
    InitNonVacuumableSnapshot(
        SnapshotNonVacuumable.as_mut_ptr(),
        GlobalVisTestFor(heapRel),
    );

    index_scan = index_beginscan(
        heapRel,
        indexRel,
        SnapshotNonVacuumable.as_mut_ptr(),
        null_mut(),
        1,
        0,
        SO_NONE as uint32,
    );
    /* Set it up for index-only scan */
    (*index_scan).xs_want_itup = true;
    index_rescan(index_scan, scankeys, 1, null_mut(), 0);

    /* Fetch first/next tuple in specified direction */
    loop {
        tid = index_getnext_tid(index_scan, indexscandir);
        if tid.is_null() {
            break;
        }
        let block: BlockNumber = ItemPointerGetBlockNumber(tid);

        if !VM_ALL_VISIBLE(heapRel, block, &raw mut vmbuffer) {
            /* Rats, we have to visit the heap to check visibility */
            if !index_fetch_heap(index_scan, tableslot) {
                /*
                 * No visible tuple for this index entry, so we need to
                 * advance to the next entry.  Before doing so, count heap
                 * page fetches and give up if we've done too many.
                 *
                 * We don't charge a page fetch if this is the same heap page
                 * as the previous tuple.  This is on the conservative side,
                 * since other recently-accessed pages are probably still in
                 * buffers too; but it's good enough for this heuristic.
                 */
                /* `#define VISITED_PAGES_LIMIT 100` */
                const VISITED_PAGES_LIMIT: c_int = 100;

                if block != last_heap_block {
                    last_heap_block = block;
                    n_visited_heap_pages += 1;
                    if n_visited_heap_pages > VISITED_PAGES_LIMIT {
                        break;
                    }
                }

                continue; /* no visible tuple, try next index entry */
            }

            /* We don't actually need the heap tuple for anything */
            ExecClearTuple(tableslot);

            /*
             * We don't care whether there's more than one visible tuple in
             * the HOT chain; if any are visible, that's good enough.
             */
        }

        /*
         * We expect that the index will return data in IndexTuple not
         * HeapTuple format.
         */
        if (*index_scan).xs_itup.is_null() {
            elog!(ERROR, "no data returned for index-only scan");
        }

        /*
         * We do not yet support recheck here.
         */
        if (*index_scan).xs_recheck {
            break;
        }

        /* OK to deconstruct the index tuple */
        index_deform_tuple(
            (*index_scan).xs_itup,
            (*index_scan).xs_itupdesc,
            values.as_mut_ptr(),
            isnull.as_mut_ptr(),
        );

        /* Shouldn't have got a null, but be careful */
        if isnull[0] {
            elog!(
                ERROR,
                "found unexpected null value in index \"%s\"",
                RelationGetRelationName(indexRel)
            );
        }

        /* Copy the index column value out to caller's context */
        oldcontext = MemoryContextSwitchTo(outercontext);
        *endpointDatum = datumCopy(values[0], typByVal, typLen as c_int);
        MemoryContextSwitchTo(oldcontext);
        have_data = true;
        break;
    }

    if vmbuffer != InvalidBuffer {
        ReleaseBuffer(vmbuffer);
    }
    index_endscan(index_scan);

    have_data
}

/*
 * find_join_input_rel
 *		Look up the input relation for a join.
 *
 * We assume that the input relation's RelOptInfo must have been constructed
 * already.
 */
unsafe fn find_join_input_rel(root: *mut PlannerInfo, relids: Relids) -> *mut RelOptInfo {
    pg_func!(find_join_input_rel);
    let mut rel: *mut RelOptInfo = null_mut();

    if !bms_is_empty(relids) {
        /* filled in by bms_get_singleton_member */
        let mut relid: c_int = 0;

        if bms_get_singleton_member(relids, &raw mut relid) {
            rel = find_base_rel(root, relid);
        } else {
            rel = find_join_rel(root, relids);
        }
    }

    if rel.is_null() {
        elog!(ERROR, "could not find RelOptInfo for given relids");
    }

    rel
}

/*-------------------------------------------------------------------------
 *
 * Index cost estimation functions
 *
 *-------------------------------------------------------------------------
 */

/*
 * Extract the actual indexquals (as RestrictInfos) from an IndexClause list
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_quals_from_indexclauses(indexclauses: *mut List) -> *mut List {
    let mut result: *mut List = NIL;
    let mut lc: *mut ListCell;

    foreach!(lc, indexclauses, {
        let iclause: *mut IndexClause = lfirst_node::<IndexClause>(T_IndexClause, lc);
        let mut lc2: *mut ListCell;

        foreach!(lc2, (*iclause).indexquals, {
            let rinfo: *mut RestrictInfo = lfirst_node::<RestrictInfo>(T_RestrictInfo, lc2);

            result = lappend(result, rinfo as *mut c_void);
        });
    });
    result
}

/*
 * Compute the total evaluation cost of the comparison operands in a list
 * of index qual expressions.  Since we know these will be evaluated just
 * once per scan, there's no need to distinguish startup from per-row cost.
 *
 * This can be used either on the result of get_quals_from_indexclauses(),
 * or directly on an indexorderbys list.  In both cases, we expect that the
 * index key expression is on the left side of binary clauses.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn index_other_operands_eval_cost(
    root: *mut PlannerInfo,
    indexquals: *mut List,
) -> Cost {
    pg_func!(index_other_operands_eval_cost);
    /* the int 0 is converted to Cost by the initialization */
    let mut qual_arg_cost: Cost = 0.0;
    let mut lc: *mut ListCell;

    foreach!(lc, indexquals, {
        let mut clause: *mut Expr = *lfirst(lc) as *mut Expr;
        let other_operand: *mut Node;
        /* filled in by cost_qual_eval_node */
        let mut index_qual_cost = MaybeUninit::<QualCost>::uninit();

        /*
         * Index quals will have RestrictInfos, indexorderbys won't.  Look
         * through RestrictInfo if present.
         */
        if IsA(clause, T_RestrictInfo) {
            clause = (*(clause as *mut RestrictInfo)).clause;
        }

        if IsA(clause, T_OpExpr) {
            let op: *mut OpExpr = clause as *mut OpExpr;

            other_operand = *lsecond((*op).args) as *mut Node;
        } else if IsA(clause, T_RowCompareExpr) {
            let rc: *mut RowCompareExpr = clause as *mut RowCompareExpr;

            other_operand = (*rc).rargs as *mut Node;
        } else if IsA(clause, T_ScalarArrayOpExpr) {
            let saop: *mut ScalarArrayOpExpr = clause as *mut ScalarArrayOpExpr;

            other_operand = *lsecond((*saop).args) as *mut Node;
        } else if IsA(clause, T_NullTest) {
            other_operand = null_mut();
        } else {
            elog!(
                ERROR,
                "unsupported indexqual type: %d",
                nodeTag(clause) as c_int
            );
            /* other_operand = NULL; -- keep compiler quiet: elog(ERROR) does not return */
        }

        cost_qual_eval_node(index_qual_cost.as_mut_ptr(), other_operand, root);
        qual_arg_cost +=
            (*index_qual_cost.as_ptr()).startup + (*index_qual_cost.as_ptr()).per_tuple;
    });
    qual_arg_cost
}

/*
 * Compute generic index access cost estimates.
 *
 * See struct GenericCosts in selfuncs.h for more info.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn genericcostestimate(
    root: *mut PlannerInfo,
    path: *mut IndexPath,
    loop_count: f64,
    costs: *mut GenericCosts,
) {
    let index: *mut IndexOptInfo = (*path).indexinfo;
    let indexQuals: *mut List = get_quals_from_indexclauses((*path).indexclauses);
    let indexOrderBys: *mut List = (*path).indexorderbys;
    let indexStartupCost: Cost;
    let mut indexTotalCost: Cost;
    let indexSelectivity: Selectivity;
    let indexCorrelation: f64;
    let numIndexPages: f64;
    let mut numIndexTuples: f64;
    /* filled in by get_tablespace_page_costs */
    let mut spc_random_page_cost: f64 = 0.0;
    let mut num_sa_scans: f64;
    let num_outer_scans: f64;
    let num_scans: f64;
    let qual_op_cost: f64;
    let qual_arg_cost: f64;
    let selectivityQuals: *mut List;
    let mut l: *mut ListCell;

    /*
     * If the index is partial, AND the index predicate with the explicitly
     * given indexquals to produce a more accurate idea of the index
     * selectivity.
     */
    selectivityQuals = add_predicate_to_index_quals(index, indexQuals);

    /*
     * If caller didn't give us an estimate for ScalarArrayOpExpr index scans,
     * just assume that the number of index descents is the number of distinct
     * combinations of array elements from all of the scan's SAOP clauses.
     */
    num_sa_scans = (*costs).num_sa_scans;
    /* the int 1 is converted to double, here and in the assignment */
    if num_sa_scans < 1.0 {
        num_sa_scans = 1.0;
        foreach!(l, indexQuals, {
            let rinfo: *mut RestrictInfo = *lfirst(l) as *mut RestrictInfo;

            if IsA((*rinfo).clause, T_ScalarArrayOpExpr) {
                let saop: *mut ScalarArrayOpExpr = (*rinfo).clause as *mut ScalarArrayOpExpr;
                let alength: f64 = estimate_array_length(root, *lsecond((*saop).args) as *mut Node);

                if alength > 1.0 {
                    num_sa_scans *= alength;
                }
            }
        });
    }

    /* Estimate the fraction of main-table tuples that will be visited */
    /* the Index relid is converted to int by argument passing */
    indexSelectivity = clauselist_selectivity(
        root,
        selectivityQuals,
        (*(*index).rel).relid as c_int,
        JOIN_INNER,
        null_mut(),
    );

    /*
     * If caller didn't give us an estimate, estimate the number of index
     * tuples that will be visited.  We do it in this rather peculiar-looking
     * way in order to get the right answer for partial indexes.
     */
    numIndexTuples = (*costs).numIndexTuples;
    if numIndexTuples <= 0.0 {
        numIndexTuples = indexSelectivity * (*(*index).rel).tuples;

        /*
         * The above calculation counts all the tuples visited across all
         * scans induced by ScalarArrayOpExpr nodes.  We want to consider the
         * average per-indexscan number, so adjust.  This is a handy place to
         * round to integer, too.  (If caller supplied tuple estimate, it's
         * responsible for handling these considerations.)
         */
        numIndexTuples = rint(numIndexTuples / num_sa_scans);
    }

    /*
     * We can bound the number of tuples by the index size in any case. Also,
     * always estimate at least one tuple is touched, even when
     * indexSelectivity estimate is tiny.
     */
    if numIndexTuples > (*index).tuples {
        numIndexTuples = (*index).tuples;
    }
    if numIndexTuples < 1.0 {
        numIndexTuples = 1.0;
    }

    /*
     * Estimate the number of index pages that will be retrieved.
     *
     * We use the simplistic method of taking a pro-rata fraction of the total
     * number of index leaf pages.  We disregard any overhead such as index
     * metapages or upper tree levels.
     *
     * In practice access to upper index levels is often nearly free because
     * those tend to stay in cache under load; moreover, the cost involved is
     * highly dependent on index type.  We therefore ignore such costs here
     * and leave it to the caller to add a suitable charge if needed.
     */
    /* the int 1 is converted to double */
    if (*index).pages > (*costs).numNonLeafPages && (*index).tuples > 1.0 {
        /* the BlockNumber difference is converted to double by the multiplication */
        numIndexPages = ceil(
            numIndexTuples * ((*index).pages - (*costs).numNonLeafPages) as f64 / (*index).tuples,
        );
    } else {
        numIndexPages = 1.0;
    }

    /* fetch estimated page cost for tablespace containing index */
    get_tablespace_page_costs(
        (*index).reltablespace,
        &raw mut spc_random_page_cost,
        null_mut(),
    );

    /*
     * Now compute the disk access costs.
     *
     * The above calculations are all per-index-scan.  However, if we are in a
     * nestloop inner scan, we can expect the scan to be repeated (with
     * different search keys) for each row of the outer relation.  Likewise,
     * ScalarArrayOpExpr quals result in multiple index scans.  This creates
     * the potential for cache effects to reduce the number of disk page
     * fetches needed.  We want to estimate the average per-scan I/O cost in
     * the presence of caching.
     *
     * We use the Mackert-Lohman formula (see costsize.c for details) to
     * estimate the total number of page fetches that occur.  While this
     * wasn't what it was designed for, it seems a reasonable model anyway.
     * Note that we are counting pages not tuples anymore, so we take N = T =
     * index size, as if there were one "tuple" per page.
     */
    num_outer_scans = loop_count;
    num_scans = num_sa_scans * num_outer_scans;

    /* the int 1 is converted to double */
    if num_scans > 1.0 {
        let mut pages_fetched: f64;

        /* total page fetches ignoring cache effects */
        pages_fetched = numIndexPages * num_scans;

        /* use Mackert and Lohman formula to adjust for cache effects */
        pages_fetched =
            index_pages_fetched(pages_fetched, (*index).pages, (*index).pages as f64, root);

        /*
         * Now compute the total disk access cost, and then report a pro-rated
         * share for each outer scan.  (Don't pro-rate for ScalarArrayOpExpr,
         * since that's internal to the indexscan.)
         */
        indexTotalCost = (pages_fetched * spc_random_page_cost) / num_outer_scans;
    } else {
        /*
         * For a single index scan, we just charge spc_random_page_cost per
         * page touched.
         */
        indexTotalCost = numIndexPages * spc_random_page_cost;
    }

    /*
     * CPU cost: any complex expressions in the indexquals will need to be
     * evaluated once at the start of the scan to reduce them to runtime keys
     * to pass to the index AM (see nodeIndexscan.c).  We model the per-tuple
     * CPU costs as cpu_index_tuple_cost plus one cpu_operator_cost per
     * indexqual operator.  Because we have numIndexTuples as a per-scan
     * number, we have to multiply by num_sa_scans to get the correct result
     * for ScalarArrayOpExpr cases.  Similarly add in costs for any index
     * ORDER BY expressions.
     *
     * Note: this neglects the possible costs of rechecking lossy operators.
     * Detecting that that might be needed seems more expensive than it's
     * worth, though, considering all the other inaccuracies here ...
     */
    qual_arg_cost = index_other_operands_eval_cost(root, indexQuals)
        + index_other_operands_eval_cost(root, indexOrderBys);
    /* the int sum is converted to double by the multiplication */
    qual_op_cost =
        cpu_operator_cost * (list_length(indexQuals) + list_length(indexOrderBys)) as f64;

    indexStartupCost = qual_arg_cost;
    indexTotalCost += qual_arg_cost;
    indexTotalCost += numIndexTuples * num_sa_scans * (cpu_index_tuple_cost + qual_op_cost);

    /*
     * Generic assumption about index correlation: there isn't any.
     */
    indexCorrelation = 0.0;

    /*
     * Return everything to caller.
     */
    (*costs).indexStartupCost = indexStartupCost;
    (*costs).indexTotalCost = indexTotalCost;
    (*costs).indexSelectivity = indexSelectivity;
    (*costs).indexCorrelation = indexCorrelation;
    (*costs).numIndexPages = numIndexPages;
    (*costs).numIndexTuples = numIndexTuples;
    (*costs).spc_random_page_cost = spc_random_page_cost;
    (*costs).num_sa_scans = num_sa_scans;
}

/*
 * If the index is partial, add its predicate to the given qual list.
 *
 * ANDing the index predicate with the explicitly given indexquals produces
 * a more accurate idea of the index's selectivity.  However, we need to be
 * careful not to insert redundant clauses, because clauselist_selectivity()
 * is easily fooled into computing a too-low selectivity estimate.  Our
 * approach is to add only the predicate clause(s) that cannot be proven to
 * be implied by the given indexquals.  This successfully handles cases such
 * as a qual "x = 42" used with a partial index "WHERE x >= 40 AND x < 50".
 * There are many other cases where we won't detect redundancy, leading to a
 * too-low selectivity estimate, which will bias the system in favor of using
 * partial indexes where possible.  That is not necessarily bad though.
 *
 * Note that indexQuals contains RestrictInfo nodes while the indpred
 * does not, so the output list will be mixed.  This is OK for both
 * predicate_implied_by() and clauselist_selectivity(), but might be
 * problematic if the result were passed to other things.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn add_predicate_to_index_quals(
    index: *mut IndexOptInfo,
    indexQuals: *mut List,
) -> *mut List {
    let mut predExtraQuals: *mut List = NIL;
    let mut lc: *mut ListCell;

    if (*index).indpred == NIL {
        return indexQuals;
    }

    foreach!(lc, (*index).indpred, {
        let predQual: *mut Node = *lfirst(lc) as *mut Node;
        let oneQual: *mut List = list_make1(predQual);

        if !predicate_implied_by(oneQual, indexQuals, false) {
            predExtraQuals = list_concat(predExtraQuals, oneQual);
        }
    });
    list_concat(predExtraQuals, indexQuals)
}

/*
 * Estimate correlation of btree index's first column.
 *
 * If we can get an estimate of the first column's ordering correlation C
 * from pg_statistic, estimate the index correlation as C for a single-column
 * index, or C * 0.75 for multiple columns.  The idea here is that multiple
 * columns dilute the importance of the first column's ordering, but don't
 * negate it entirely.
 *
 * We already filled in the stats tuple for *vardata when called.
 */
unsafe fn btcost_correlation(index: *mut IndexOptInfo, vardata: *mut VariableStatData) -> f64 {
    let sortop: Oid;
    /* filled in by get_attstatsslot */
    let mut sslot = MaybeUninit::<AttStatsSlot>::uninit();
    /* the int 0 is converted to double by the initialization */
    let mut indexCorrelation: f64 = 0.0;

    Assert!(HeapTupleIsValid((*vardata).statsTuple));

    /* the StrategyNumber is converted to int16 by argument passing */
    sortop = get_opfamily_member(
        *(*index).opfamily.offset(0),
        *(*index).opcintype.offset(0),
        *(*index).opcintype.offset(0),
        BTLessStrategyNumber as int16,
    );
    if OidIsValid(sortop)
        && get_attstatsslot(
            sslot.as_mut_ptr(),
            (*vardata).statsTuple,
            STATISTIC_KIND_CORRELATION,
            sortop,
            ATTSTATSSLOT_NUMBERS,
        )
    {
        let mut varCorrelation: f64;

        Assert!((*sslot.as_ptr()).nnumbers == 1);
        /* the float4 is converted to double by the assignment */
        varCorrelation = *(*sslot.as_ptr()).numbers.offset(0) as f64;

        if *(*index).reverse_sort.offset(0) {
            varCorrelation = -varCorrelation;
        }

        if (*index).nkeycolumns > 1 {
            indexCorrelation = varCorrelation * 0.75;
        } else {
            indexCorrelation = varCorrelation;
        }

        free_attstatsslot(sslot.as_mut_ptr());
    }

    indexCorrelation
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn btcostestimate(
    root: *mut PlannerInfo,
    path: *mut IndexPath,
    loop_count: f64,
    indexStartupCost: *mut Cost,
    indexTotalCost: *mut Cost,
    indexSelectivity: *mut Selectivity,
    indexCorrelation: *mut f64,
    indexPages: *mut f64,
) {
    pg_func!(btcostestimate);
    let index: *mut IndexOptInfo = (*path).indexinfo;
    /* = {0} */
    let mut costs: GenericCosts = core::mem::zeroed();
    /* = {0} */
    let mut vardata: VariableStatData = core::mem::zeroed();
    let mut numIndexTuples: f64;
    let mut descentCost: Cost;
    let mut indexBoundQuals: *mut List;
    let mut indexSkipQuals: *mut List;
    let mut indexcol: c_int;
    let mut eqQualHere: bool;
    let mut found_row_compare: bool;
    let mut found_array: bool;
    let mut found_is_null_op: bool;
    let mut have_correlation: bool = false;
    let mut num_sa_scans: f64;
    let mut correlation: f64 = 0.0;
    let mut lc: *mut ListCell;

    /*
     * For a btree scan, only leading '=' quals plus inequality quals for the
     * immediately next attribute contribute to index selectivity (these are
     * the "boundary quals" that determine the starting and stopping points of
     * the index scan).  Additional quals can suppress visits to the heap, so
     * it's OK to count them in indexSelectivity, but they should not count
     * for estimating numIndexTuples.  So we must examine the given indexquals
     * to find out which ones count as boundary quals.  We rely on the
     * knowledge that they are given in index column order.  Note that nbtree
     * preprocessing can add skip arrays that act as leading '=' quals in the
     * absence of ordinary input '=' quals, so in practice _most_ input quals
     * are able to act as index bound quals (which we take into account here).
     *
     * For a RowCompareExpr, we consider only the first column, just as
     * rowcomparesel() does.
     *
     * If there's a SAOP or skip array in the quals, we'll actually perform up
     * to N index descents (not just one), but the underlying array key's
     * operator can be considered to act the same as it normally does.
     */
    indexBoundQuals = NIL;
    indexSkipQuals = NIL;
    indexcol = 0;
    eqQualHere = false;
    found_row_compare = false;
    found_array = false;
    found_is_null_op = false;
    /* the int 1 is converted to double by the assignment */
    num_sa_scans = 1.0;
    foreach!(lc, (*path).indexclauses, {
        let iclause: *mut IndexClause = lfirst_node::<IndexClause>(T_IndexClause, lc);
        let mut lc2: *mut ListCell;

        /* the AttrNumber is promoted to int */
        if indexcol < (*iclause).indexcol as c_int {
            let num_sa_scans_prev_cols: f64 = num_sa_scans;

            /*
             * Beginning of a new column's quals.
             *
             * Skip scans use skip arrays, which are ScalarArrayOp style
             * arrays that generate their elements procedurally and on demand.
             * Given a multi-column index on "(a, b)", and an SQL WHERE clause
             * "WHERE b = 42", a skip scan will effectively use an indexqual
             * "WHERE a = ANY('{every col a value}') AND b = 42".  (Obviously,
             * the array on "a" must also return "IS NULL" matches, since our
             * WHERE clause used no strict operator on "a").
             *
             * Here we consider how nbtree will backfill skip arrays for any
             * index columns that lacked an '=' qual.  This maintains our
             * num_sa_scans estimate, and determines if this new column (the
             * "iclause->indexcol" column, not the prior "indexcol" column)
             * can have its RestrictInfos/quals added to indexBoundQuals.
             *
             * We'll need to handle columns that have inequality quals, where
             * the skip array generates values from a range constrained by the
             * quals (not every possible value).  We've been maintaining
             * indexSkipQuals to help with this; it will now contain all of
             * the prior column's quals (that is, indexcol's quals) when they
             * might be used for this.
             */
            if found_row_compare {
                /*
                 * Skip arrays can't be added after a RowCompare input qual
                 * due to limitations in nbtree
                 */
                break;
            }
            if eqQualHere {
                /*
                 * Don't need to add a skip array for an indexcol that already
                 * has an '=' qual/equality constraint
                 */
                indexcol += 1;
                indexSkipQuals = NIL;
            }
            eqQualHere = false;

            while indexcol < (*iclause).indexcol as c_int {
                let mut ndistinct: f64;
                let mut isdefault: bool = true;

                found_array = true;

                /*
                 * A skipped attribute's ndistinct forms the basis of our
                 * estimate of the total number of "array elements" used by
                 * its skip array at runtime.  Look that up first.
                 */
                examine_indexcol_variable(root, index, indexcol, &raw mut vardata);
                ndistinct = get_variable_numdistinct(&raw mut vardata, &raw mut isdefault);

                if indexcol == 0 {
                    /*
                     * Get an estimate of the leading column's correlation in
                     * passing (avoids rereading variable stats below)
                     */
                    if HeapTupleIsValid(vardata.statsTuple) {
                        correlation = btcost_correlation(index, &raw mut vardata);
                    }
                    have_correlation = true;
                }

                ReleaseVariableStats(&raw mut vardata);

                /*
                 * If ndistinct is a default estimate, conservatively assume
                 * that no skipping will happen at runtime
                 */
                if isdefault {
                    num_sa_scans = num_sa_scans_prev_cols;
                    break; /* done building indexBoundQuals */
                }

                /*
                 * Apply indexcol's indexSkipQuals selectivity to ndistinct
                 */
                if indexSkipQuals != NIL {
                    let partialSkipQuals: *mut List;
                    let ndistinctfrac: Selectivity;

                    /*
                     * If the index is partial, AND the index predicate with
                     * the index-bound quals to produce a more accurate idea
                     * of the number of distinct values for prior indexcol
                     */
                    partialSkipQuals = add_predicate_to_index_quals(index, indexSkipQuals);

                    /* the Index relid is converted to int by argument passing */
                    ndistinctfrac = clauselist_selectivity(
                        root,
                        partialSkipQuals,
                        (*(*index).rel).relid as c_int,
                        JOIN_INNER,
                        null_mut(),
                    );

                    /*
                     * If ndistinctfrac is selective (on its own), the scan is
                     * unlikely to benefit from repositioning itself using
                     * later quals.  Do not allow iclause->indexcol's quals to
                     * be added to indexBoundQuals (it would increase descent
                     * costs, without lowering numIndexTuples costs by much).
                     */
                    if ndistinctfrac < DEFAULT_RANGE_INEQ_SEL {
                        num_sa_scans = num_sa_scans_prev_cols;
                        break; /* done building indexBoundQuals */
                    }

                    /* Adjust ndistinct downward */
                    ndistinct = rint(ndistinct * ndistinctfrac);
                    /* Max() of a double and an int: the int 1 is converted to double */
                    ndistinct = Max(ndistinct, 1.0);
                }

                /*
                 * When there's no inequality quals, account for the need to
                 * find an initial value by counting -inf/+inf as a value.
                 *
                 * We don't charge anything extra for possible next/prior key
                 * index probes, which are sometimes used to find the next
                 * valid skip array element (ahead of using the located
                 * element value to relocate the scan to the next position
                 * that might contain matching tuples).  It seems hard to do
                 * better here.  Use of the skip support infrastructure often
                 * avoids most next/prior key probes.  But even when it can't,
                 * there's a decent chance that most individual next/prior key
                 * probes will locate a leaf page whose key space overlaps all
                 * of the scan's keys (even the lower-order keys) -- which
                 * also avoids the need for a separate, extra index descent.
                 * Note also that these probes are much cheaper than non-probe
                 * primitive index scans: they're reliably very selective.
                 */
                if indexSkipQuals == NIL {
                    ndistinct += 1.0;
                }

                /*
                 * Update num_sa_scans estimate by multiplying by ndistinct.
                 *
                 * We make the pessimistic assumption that there is no
                 * naturally occurring cross-column correlation.  This is
                 * often wrong, but it seems best to err on the side of not
                 * expecting skipping to be helpful...
                 */
                num_sa_scans *= ndistinct;

                /*
                 * ...but back out of adding this latest group of 1 or more
                 * skip arrays when num_sa_scans exceeds the total number of
                 * index pages (revert to num_sa_scans from before indexcol).
                 * This causes a sharp discontinuity in cost (as a function of
                 * the indexcol's ndistinct), but that is representative of
                 * actual runtime costs.
                 *
                 * Note that skipping is helpful when each primitive index
                 * scan only manages to skip over 1 or 2 irrelevant leaf pages
                 * on average.  Skip arrays bring savings in CPU costs due to
                 * the scan not needing to evaluate indexquals against every
                 * tuple, which can greatly exceed any savings in I/O costs.
                 * This test is a test of whether num_sa_scans implies that
                 * we're past the point where the ability to skip ceases to
                 * lower the scan's costs (even qual evaluation CPU costs).
                 */
                /* the BlockNumber is converted to double */
                if ((*index).pages as f64) < num_sa_scans {
                    num_sa_scans = num_sa_scans_prev_cols;
                    break; /* done building indexBoundQuals */
                }

                indexcol += 1;
                indexSkipQuals = NIL;
            }

            /*
             * Finished considering the need to add skip arrays to bridge an
             * initial eqQualHere gap between the old and new index columns
             * (or there was no initial eqQualHere gap in the first place).
             *
             * If an initial gap could not be bridged, then new column's quals
             * (i.e. iclause->indexcol's quals) won't go into indexBoundQuals,
             * and so won't affect our final numIndexTuples estimate.
             */
            if indexcol != (*iclause).indexcol as c_int {
                break; /* done building indexBoundQuals */
            }
        }

        Assert!(indexcol == (*iclause).indexcol as c_int);

        /* Examine each indexqual associated with this index clause */
        foreach!(lc2, (*iclause).indexquals, {
            let rinfo: *mut RestrictInfo = lfirst_node::<RestrictInfo>(T_RestrictInfo, lc2);
            let clause: *mut Expr = (*rinfo).clause;
            let mut clause_op: Oid = InvalidOid;
            let op_strategy: c_int;

            if IsA(clause, T_OpExpr) {
                let op: *mut OpExpr = clause as *mut OpExpr;

                clause_op = (*op).opno;
            } else if IsA(clause, T_RowCompareExpr) {
                let rc: *mut RowCompareExpr = clause as *mut RowCompareExpr;

                clause_op = linitial_oid((*rc).opnos);
                found_row_compare = true;
            } else if IsA(clause, T_ScalarArrayOpExpr) {
                let saop: *mut ScalarArrayOpExpr = clause as *mut ScalarArrayOpExpr;
                let other_operand: *mut Node = *lsecond((*saop).args) as *mut Node;
                let alength: f64 = estimate_array_length(root, other_operand);

                clause_op = (*saop).opno;
                found_array = true;
                /* estimate SA descents by indexBoundQuals only */
                if alength > 1.0 {
                    num_sa_scans *= alength;
                }
            } else if IsA(clause, T_NullTest) {
                let nt: *mut NullTest = clause as *mut NullTest;

                if (*nt).nulltesttype == IS_NULL {
                    found_is_null_op = true;
                    /* IS NULL is like = for selectivity/skip scan purposes */
                    eqQualHere = true;
                }
            } else {
                elog!(
                    ERROR,
                    "unsupported indexqual type: %d",
                    nodeTag(clause) as c_int
                );
            }

            /* check for equality operator */
            if OidIsValid(clause_op) {
                op_strategy = get_op_opfamily_strategy(
                    clause_op,
                    *(*index).opfamily.offset(indexcol as isize),
                );
                Assert!(op_strategy != 0); /* not a member of opfamily?? */
                if op_strategy == BTEqualStrategyNumber as c_int {
                    eqQualHere = true;
                }
            }

            indexBoundQuals = lappend(indexBoundQuals, rinfo as *mut c_void);

            /*
             * We apply inequality selectivities to estimate index descent
             * costs with scans that use skip arrays.  Save this indexcol's
             * RestrictInfos if it looks like they'll be needed for that.
             */
            if !eqQualHere && !found_row_compare && indexcol < (*index).nkeycolumns - 1 {
                indexSkipQuals = lappend(indexSkipQuals, rinfo as *mut c_void);
            }
        });
    });

    /*
     * If index is unique and we found an '=' clause for each column, we can
     * just assume numIndexTuples = 1 and skip the expensive
     * clauselist_selectivity calculations.  However, an array or NullTest
     * always invalidates that theory (even when eqQualHere has been set).
     */
    if (*index).unique
        && indexcol == (*index).nkeycolumns - 1
        && eqQualHere
        && !found_array
        && !found_is_null_op
    {
        numIndexTuples = 1.0;
    } else {
        let selectivityQuals: *mut List;
        let btreeSelectivity: Selectivity;

        /*
         * If the index is partial, AND the index predicate with the
         * index-bound quals to produce a more accurate idea of the number of
         * rows covered by the bound conditions.
         */
        selectivityQuals = add_predicate_to_index_quals(index, indexBoundQuals);

        /* the Index relid is converted to int by argument passing */
        btreeSelectivity = clauselist_selectivity(
            root,
            selectivityQuals,
            (*(*index).rel).relid as c_int,
            JOIN_INNER,
            null_mut(),
        );
        numIndexTuples = btreeSelectivity * (*(*index).rel).tuples;

        /*
         * btree automatically combines individual array element primitive
         * index scans whenever the tuples covered by the next set of array
         * keys are close to tuples covered by the current set.  That puts a
         * natural ceiling on the worst case number of descents -- there
         * cannot possibly be more than one descent per leaf page scanned.
         *
         * Clamp the number of descents to at most 1/3 the number of index
         * pages.  This avoids implausibly high estimates with low selectivity
         * paths, where scans usually require only one or two descents.  This
         * is most likely to help when there are several SAOP clauses, where
         * naively accepting the total number of distinct combinations of
         * array elements as the number of descents would frequently lead to
         * wild overestimates.
         *
         * We somewhat arbitrarily don't just make the cutoff the total number
         * of leaf pages (we make it 1/3 the total number of pages instead) to
         * give the btree code credit for its ability to continue on the leaf
         * level with low selectivity scans.
         *
         * Note: num_sa_scans includes both ScalarArrayOp array elements and
         * skip array elements whose qual affects our numIndexTuples estimate.
         */
        /* the BlockNumber is converted to double by the multiplication */
        num_sa_scans = Min(num_sa_scans, ceil((*index).pages as f64 * 0.3333333));
        /* Max() of a double and an int: the int 1 is converted to double */
        num_sa_scans = Max(num_sa_scans, 1.0);

        /*
         * As in genericcostestimate(), we have to adjust for any array quals
         * included in indexBoundQuals, and then round to integer.
         *
         * It is tempting to make genericcostestimate behave as if array
         * clauses work in almost the same way as scalar operators during
         * btree scans, making the top-level scan look like a continuous scan
         * (as opposed to num_sa_scans-many primitive index scans).  After
         * all, btree scans mostly work like that at runtime.  However, such a
         * scheme would badly bias genericcostestimate's simplistic approach
         * to calculating numIndexPages through prorating.
         *
         * Stick with the approach taken by non-native SAOP scans for now.
         * genericcostestimate will use the Mackert-Lohman formula to
         * compensate for repeat page fetches, even though that definitely
         * won't happen during btree scans (not for leaf pages, at least).
         * We're usually very pessimistic about the number of primitive index
         * scans that will be required, but it's not clear how to do better.
         */
        numIndexTuples = rint(numIndexTuples / num_sa_scans);
    }

    /*
     * Now do generic index cost estimation.
     *
     * While we expended effort to make realistic estimates of numIndexTuples
     * and num_sa_scans, we are content to count only the btree metapage as
     * non-leaf.  btree fanout is typically high enough that upper pages are
     * few relative to leaf pages, so accounting for them would move the
     * estimates at most a percent or two.  Given the uncertainty in just how
     * many upper pages exist in a particular index, we'll skip trying to
     * handle that.
     */
    costs.numIndexTuples = numIndexTuples;
    costs.num_sa_scans = num_sa_scans;
    costs.numNonLeafPages = 1;

    genericcostestimate(root, path, loop_count, &raw mut costs);

    /*
     * Add a CPU-cost component to represent the costs of initial btree
     * descent.  We don't charge any I/O cost for touching upper btree levels,
     * since they tend to stay in cache, but we still have to do about log2(N)
     * comparisons to descend a btree of N leaf tuples.  We charge one
     * cpu_operator_cost per comparison.
     *
     * If there are SAOP or skip array keys, charge this once per estimated
     * index descent.  The ones after the first one are not startup cost so
     * far as the overall plan goes, so just add them to "total" cost.
     */
    /* the int 1 is converted to double */
    if (*index).tuples > 1.0 {
        /* avoid computing log(0) */
        descentCost = ceil(log((*index).tuples) / log(2.0)) * cpu_operator_cost;
        costs.indexStartupCost += descentCost;
        costs.indexTotalCost += costs.num_sa_scans * descentCost;
    }

    /*
     * Even though we're not charging I/O cost for touching upper btree pages,
     * it's still reasonable to charge some CPU cost per page descended
     * through.  Moreover, if we had no such charge at all, bloated indexes
     * would appear to have the same search cost as unbloated ones, at least
     * in cases where only a single leaf page is expected to be visited.  This
     * cost is somewhat arbitrarily set at 50x cpu_operator_cost per page
     * touched.  The number of such pages is btree tree height plus one (ie,
     * we charge for the leaf page too).  As above, charge once per estimated
     * SAOP/skip array descent.
     */
    /* the int sum is converted to double by the multiplication */
    descentCost = (*index).tree_height.wrapping_add(1) as f64
        * DEFAULT_PAGE_CPU_MULTIPLIER
        * cpu_operator_cost;
    costs.indexStartupCost += descentCost;
    costs.indexTotalCost += costs.num_sa_scans * descentCost;

    if !have_correlation {
        examine_indexcol_variable(root, index, 0, &raw mut vardata);
        if HeapTupleIsValid(vardata.statsTuple) {
            costs.indexCorrelation = btcost_correlation(index, &raw mut vardata);
        }
        ReleaseVariableStats(&raw mut vardata);
    } else {
        /* btcost_correlation already called earlier on */
        costs.indexCorrelation = correlation;
    }

    *indexStartupCost = costs.indexStartupCost;
    *indexTotalCost = costs.indexTotalCost;
    *indexSelectivity = costs.indexSelectivity;
    *indexCorrelation = costs.indexCorrelation;
    *indexPages = costs.numIndexPages;
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn hashcostestimate(
    root: *mut PlannerInfo,
    path: *mut IndexPath,
    loop_count: f64,
    indexStartupCost: *mut Cost,
    indexTotalCost: *mut Cost,
    indexSelectivity: *mut Selectivity,
    indexCorrelation: *mut f64,
    indexPages: *mut f64,
) {
    /* = {0} */
    let mut costs: GenericCosts = core::mem::zeroed();

    /* As in btcostestimate, count only the metapage as non-leaf */
    costs.numNonLeafPages = 1;

    genericcostestimate(root, path, loop_count, &raw mut costs);

    /*
     * A hash index has no descent costs as such, since the index AM can go
     * directly to the target bucket after computing the hash value.  There
     * are a couple of other hash-specific costs that we could conceivably add
     * here, though:
     *
     * Ideally we'd charge spc_random_page_cost for each page in the target
     * bucket, not just the numIndexPages pages that genericcostestimate
     * thought we'd visit.  However in most cases we don't know which bucket
     * that will be.  There's no point in considering the average bucket size
     * because the hash AM makes sure that's always one page.
     *
     * Likewise, we could consider charging some CPU for each index tuple in
     * the bucket, if we knew how many there were.  But the per-tuple cost is
     * just a hash value comparison, not a general datatype-dependent
     * comparison, so any such charge ought to be quite a bit less than
     * cpu_operator_cost; which makes it probably not worth worrying about.
     *
     * A bigger issue is that chance hash-value collisions will result in
     * wasted probes into the heap.  We don't currently attempt to model this
     * cost on the grounds that it's rare, but maybe it's not rare enough.
     * (Any fix for this ought to consider the generic lossy-operator problem,
     * though; it's not entirely hash-specific.)
     */

    *indexStartupCost = costs.indexStartupCost;
    *indexTotalCost = costs.indexTotalCost;
    *indexSelectivity = costs.indexSelectivity;
    *indexCorrelation = costs.indexCorrelation;
    *indexPages = costs.numIndexPages;
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gistcostestimate(
    root: *mut PlannerInfo,
    path: *mut IndexPath,
    loop_count: f64,
    indexStartupCost: *mut Cost,
    indexTotalCost: *mut Cost,
    indexSelectivity: *mut Selectivity,
    indexCorrelation: *mut f64,
    indexPages: *mut f64,
) {
    let index: *mut IndexOptInfo = (*path).indexinfo;
    /* = {0} */
    let mut costs: GenericCosts = core::mem::zeroed();
    let mut descentCost: Cost;

    /* GiST has no metapage, so we treat all pages as leaf pages */

    genericcostestimate(root, path, loop_count, &raw mut costs);

    /*
     * We model index descent costs similarly to those for btree, but to do
     * that we first need an idea of the tree height.  We somewhat arbitrarily
     * assume that the fanout is 100, meaning the tree height is at most
     * log100(index->pages).
     *
     * Although this computation isn't really expensive enough to require
     * caching, we might as well use index->tree_height to cache it.
     */
    if (*index).tree_height < 0 {
        /* unknown? */
        if (*index).pages > 1 {
            /* avoid computing log(0) */
            /*
             * The BlockNumber is converted to double by argument passing.
             * The quotient is between 0 and log100(2^32 - 1) < 5, so the
             * conversion to int is in range.
             */
            (*index).tree_height = (log((*index).pages as f64) / log(100.0)) as c_int;
        } else {
            (*index).tree_height = 0;
        }
    }

    /*
     * Add a CPU-cost component to represent the costs of initial descent. We
     * just use log(N) here not log2(N) since the branching factor isn't
     * necessarily two anyway.  As for btree, charge once per SA scan.
     */
    /* the int 1 is converted to double */
    if (*index).tuples > 1.0 {
        /* avoid computing log(0) */
        descentCost = ceil(log((*index).tuples)) * cpu_operator_cost;
        costs.indexStartupCost += descentCost;
        costs.indexTotalCost += costs.num_sa_scans * descentCost;
    }

    /*
     * Likewise add a per-page charge, calculated the same as for btrees.
     */
    /* the int sum is converted to double by the multiplication */
    descentCost = (*index).tree_height.wrapping_add(1) as f64
        * DEFAULT_PAGE_CPU_MULTIPLIER
        * cpu_operator_cost;
    costs.indexStartupCost += descentCost;
    costs.indexTotalCost += costs.num_sa_scans * descentCost;

    *indexStartupCost = costs.indexStartupCost;
    *indexTotalCost = costs.indexTotalCost;
    *indexSelectivity = costs.indexSelectivity;
    *indexCorrelation = costs.indexCorrelation;
    *indexPages = costs.numIndexPages;
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn spgcostestimate(
    root: *mut PlannerInfo,
    path: *mut IndexPath,
    loop_count: f64,
    indexStartupCost: *mut Cost,
    indexTotalCost: *mut Cost,
    indexSelectivity: *mut Selectivity,
    indexCorrelation: *mut f64,
    indexPages: *mut f64,
) {
    let index: *mut IndexOptInfo = (*path).indexinfo;
    /* = {0} */
    let mut costs: GenericCosts = core::mem::zeroed();
    let mut descentCost: Cost;

    /* As in btcostestimate, count only the metapage as non-leaf */
    costs.numNonLeafPages = 1;

    genericcostestimate(root, path, loop_count, &raw mut costs);

    /*
     * We model index descent costs similarly to those for btree, but to do
     * that we first need an idea of the tree height.  We somewhat arbitrarily
     * assume that the fanout is 100, meaning the tree height is at most
     * log100(index->pages).
     *
     * Although this computation isn't really expensive enough to require
     * caching, we might as well use index->tree_height to cache it.
     */
    if (*index).tree_height < 0 {
        /* unknown? */
        if (*index).pages > 1 {
            /* avoid computing log(0) */
            /*
             * The BlockNumber is converted to double by argument passing.
             * The quotient is between 0 and log100(2^32 - 1) < 5, so the
             * conversion to int is in range.
             */
            (*index).tree_height = (log((*index).pages as f64) / log(100.0)) as c_int;
        } else {
            (*index).tree_height = 0;
        }
    }

    /*
     * Add a CPU-cost component to represent the costs of initial descent. We
     * just use log(N) here not log2(N) since the branching factor isn't
     * necessarily two anyway.  As for btree, charge once per SA scan.
     */
    /* the int 1 is converted to double */
    if (*index).tuples > 1.0 {
        /* avoid computing log(0) */
        descentCost = ceil(log((*index).tuples)) * cpu_operator_cost;
        costs.indexStartupCost += descentCost;
        costs.indexTotalCost += costs.num_sa_scans * descentCost;
    }

    /*
     * Likewise add a per-page charge, calculated the same as for btrees.
     */
    /* the int sum is converted to double by the multiplication */
    descentCost = (*index).tree_height.wrapping_add(1) as f64
        * DEFAULT_PAGE_CPU_MULTIPLIER
        * cpu_operator_cost;
    costs.indexStartupCost += descentCost;
    costs.indexTotalCost += costs.num_sa_scans * descentCost;

    *indexStartupCost = costs.indexStartupCost;
    *indexTotalCost = costs.indexTotalCost;
    *indexSelectivity = costs.indexSelectivity;
    *indexCorrelation = costs.indexCorrelation;
    *indexPages = costs.numIndexPages;
}

/*
 * Support routines for gincostestimate
 */

#[repr(C)]
struct GinQualCounts {
    attHasFullScan: [bool; INDEX_MAX_KEYS as usize],
    attHasNormalScan: [bool; INDEX_MAX_KEYS as usize],
    partialEntries: f64,
    exactEntries: f64,
    searchEntries: f64,
    arrayScans: f64,
}

/* Address of counts->attHasFullScan[indexcol] */
#[inline(always)]
unsafe fn attHasFullScan(counts: *mut GinQualCounts, indexcol: c_int) -> *mut bool {
    (&raw mut (*counts).attHasFullScan)
        .cast::<bool>()
        .offset(indexcol as isize)
}

/* Address of counts->attHasNormalScan[indexcol] */
#[inline(always)]
unsafe fn attHasNormalScan(counts: *mut GinQualCounts, indexcol: c_int) -> *mut bool {
    (&raw mut (*counts).attHasNormalScan)
        .cast::<bool>()
        .offset(indexcol as isize)
}

/*
 * Estimate the number of index terms that need to be searched for while
 * testing the given GIN query, and increment the counts in *counts
 * appropriately.  If the query is unsatisfiable, return false.
 */
unsafe fn gincost_pattern(
    index: *mut IndexOptInfo,
    indexcol: c_int,
    clause_op: Oid,
    query: Datum,
    counts: *mut GinQualCounts,
) -> bool {
    pg_func!(gincost_pattern);
    /* filled in by fmgr_info */
    let mut flinfo = MaybeUninit::<FmgrInfo>::uninit();
    let extractProcOid: Oid;
    let collation: Oid;
    /* filled in by get_op_opfamily_properties */
    let mut strategy_op: c_int = 0;
    /* filled in by get_op_opfamily_properties */
    let mut lefttype: Oid = InvalidOid;
    let mut righttype: Oid = InvalidOid;
    let mut nentries: int32 = 0;
    let mut partial_matches: *mut bool = null_mut();
    let mut extra_data: *mut Pointer = null_mut();
    let mut nullFlags: *mut bool = null_mut();
    let mut searchMode: int32 = GIN_SEARCH_MODE_DEFAULT as int32;
    let mut i: int32;

    Assert!(indexcol < (*index).nkeycolumns);

    /*
     * Get the operator's strategy number and declared input data types within
     * the index opfamily.  (We don't need the latter, but we use
     * get_op_opfamily_properties because it will throw error if it fails to
     * find a matching pg_amop entry.)
     */
    get_op_opfamily_properties(
        clause_op,
        *(*index).opfamily.offset(indexcol as isize),
        false,
        &raw mut strategy_op,
        &raw mut lefttype,
        &raw mut righttype,
    );

    /*
     * GIN always uses the "default" support functions, which are those with
     * lefttype == righttype == the opclass' opcintype (see
     * IndexSupportInitialize in relcache.c).
     */
    /* the int is converted to int16 by argument passing */
    extractProcOid = get_opfamily_proc(
        *(*index).opfamily.offset(indexcol as isize),
        *(*index).opcintype.offset(indexcol as isize),
        *(*index).opcintype.offset(indexcol as isize),
        GIN_EXTRACTQUERY_PROC as int16,
    );

    if !OidIsValid(extractProcOid) {
        /* should not happen; throw same error as index_getprocinfo */
        elog!(
            ERROR,
            "missing support function %d for attribute %d of index \"%s\"",
            GIN_EXTRACTQUERY_PROC as c_int,
            indexcol + 1,
            get_rel_name((*index).indexoid)
        );
    }

    /*
     * Choose collation to pass to extractProc (should match initGinState).
     */
    if OidIsValid(*(*index).indexcollations.offset(indexcol as isize)) {
        collation = *(*index).indexcollations.offset(indexcol as isize);
    } else {
        collation = DEFAULT_COLLATION_OID as Oid;
    }

    fmgr_info(extractProcOid, flinfo.as_mut_ptr());

    set_fn_opclass_options(
        flinfo.as_mut_ptr(),
        *(*index).opclassoptions.offset(indexcol as isize),
    );

    /* the int strategy is converted to uint16 by argument passing */
    FunctionCall7Coll(
        flinfo.as_mut_ptr(),
        collation,
        query,
        PointerGetDatum(&raw mut nentries),
        UInt16GetDatum(strategy_op as uint16),
        PointerGetDatum(&raw mut partial_matches),
        PointerGetDatum(&raw mut extra_data),
        PointerGetDatum(&raw mut nullFlags),
        PointerGetDatum(&raw mut searchMode),
    );

    if nentries <= 0 && searchMode == GIN_SEARCH_MODE_DEFAULT as int32 {
        /* No match is possible */
        return false;
    }

    i = 0;
    while i < nentries {
        /*
         * For partial match we haven't any information to estimate number of
         * matched entries in index, so, we just estimate it as 100
         */
        if !partial_matches.is_null() && *partial_matches.offset(i as isize) {
            /* the int 100 is converted to double */
            (*counts).partialEntries += 100.0;
        } else {
            (*counts).exactEntries += 1.0;
        }

        (*counts).searchEntries += 1.0;
        i += 1;
    }

    if searchMode == GIN_SEARCH_MODE_DEFAULT as int32 {
        *attHasNormalScan(counts, indexcol) = true;
    } else if searchMode == GIN_SEARCH_MODE_INCLUDE_EMPTY as int32 {
        /* Treat "include empty" like an exact-match item */
        *attHasNormalScan(counts, indexcol) = true;
        (*counts).exactEntries += 1.0;
        (*counts).searchEntries += 1.0;
    } else {
        /* It's GIN_SEARCH_MODE_ALL */
        *attHasFullScan(counts, indexcol) = true;
    }

    true
}

/*
 * Estimate the number of index terms that need to be searched for while
 * testing the given GIN index clause, and increment the counts in *counts
 * appropriately.  If the query is unsatisfiable, return false.
 */
unsafe fn gincost_opexpr(
    root: *mut PlannerInfo,
    index: *mut IndexOptInfo,
    indexcol: c_int,
    clause: *mut OpExpr,
    counts: *mut GinQualCounts,
) -> bool {
    let clause_op: Oid = (*clause).opno;
    let mut operand: *mut Node = *lsecond((*clause).args) as *mut Node;

    /* aggressively reduce to a constant, and look through relabeling */
    operand = estimate_expression_value(root, operand);

    if IsA(operand, T_RelabelType) {
        operand = (*(operand as *mut RelabelType)).arg as *mut Node;
    }

    /*
     * It's impossible to call extractQuery method for unknown operand. So
     * unless operand is a Const we can't do much; just assume there will be
     * one ordinary search entry from the operand at runtime.
     */
    if !IsA(operand, T_Const) {
        (*counts).exactEntries += 1.0;
        (*counts).searchEntries += 1.0;
        return true;
    }

    /* If Const is null, there can be no matches */
    if (*(operand as *mut Const)).constisnull {
        return false;
    }

    /* Otherwise, apply extractQuery and get the actual term counts */
    gincost_pattern(
        index,
        indexcol,
        clause_op,
        (*(operand as *mut Const)).constvalue,
        counts,
    )
}

/*
 * Estimate the number of index terms that need to be searched for while
 * testing the given GIN index clause, and increment the counts in *counts
 * appropriately.  If the query is unsatisfiable, return false.
 *
 * A ScalarArrayOpExpr will give rise to N separate indexscans at runtime,
 * each of which involves one value from the RHS array, plus all the
 * non-array quals (if any).  To model this, we average the counts across
 * the RHS elements, and add the averages to the counts in *counts (which
 * correspond to per-indexscan costs).  We also multiply counts->arrayScans
 * by N, causing gincostestimate to scale up its estimates accordingly.
 */
unsafe fn gincost_scalararrayopexpr(
    root: *mut PlannerInfo,
    index: *mut IndexOptInfo,
    indexcol: c_int,
    clause: *mut ScalarArrayOpExpr,
    numIndexEntries: f64,
    counts: *mut GinQualCounts,
) -> bool {
    let clause_op: Oid = (*clause).opno;
    let mut rightop: *mut Node = *lsecond((*clause).args) as *mut Node;
    let arrayval: *mut ArrayType;
    /* filled in by get_typlenbyvalalign */
    let mut elmlen: int16 = 0;
    let mut elmbyval: bool = false;
    let mut elmalign: c_char = 0;
    /* filled in by deconstruct_array */
    let mut numElems: c_int = 0;
    let mut elemValues: *mut Datum = null_mut();
    let mut elemNulls: *mut bool = null_mut();
    /* zeroed by the memset below */
    let mut arraycounts = MaybeUninit::<GinQualCounts>::uninit();
    let mut numPossible: c_int = 0;
    let mut i: c_int;

    Assert!((*clause).useOr);

    /* aggressively reduce to a constant, and look through relabeling */
    rightop = estimate_expression_value(root, rightop);

    if IsA(rightop, T_RelabelType) {
        rightop = (*(rightop as *mut RelabelType)).arg as *mut Node;
    }

    /*
     * It's impossible to call extractQuery method for unknown operand. So
     * unless operand is a Const we can't do much; just assume there will be
     * one ordinary search entry from each array entry at runtime, and fall
     * back on a probably-bad estimate of the number of array entries.
     */
    if !IsA(rightop, T_Const) {
        (*counts).exactEntries += 1.0;
        (*counts).searchEntries += 1.0;
        (*counts).arrayScans *= estimate_array_length(root, rightop);
        return true;
    }

    /* If Const is null, there can be no matches */
    if (*(rightop as *mut Const)).constisnull {
        return false;
    }

    /* Otherwise, extract the array elements and iterate over them */
    arrayval = DatumGetArrayTypeP((*(rightop as *mut Const)).constvalue);
    get_typlenbyvalalign(
        ARR_ELEMTYPE(arrayval),
        &raw mut elmlen,
        &raw mut elmbyval,
        &raw mut elmalign,
    );
    /* the int16 elmlen is converted to int by argument passing */
    deconstruct_array(
        arrayval,
        ARR_ELEMTYPE(arrayval),
        elmlen as c_int,
        elmbyval,
        elmalign,
        &raw mut elemValues,
        &raw mut elemNulls,
        &raw mut numElems,
    );

    memset(
        arraycounts.as_mut_ptr().cast::<c_void>(),
        0,
        size_of::<GinQualCounts>(),
    );

    i = 0;
    while i < numElems {
        /* zeroed by the memset below */
        let mut elemcounts = MaybeUninit::<GinQualCounts>::uninit();

        /* NULL can't match anything, so ignore, as the executor will */
        if *elemNulls.offset(i as isize) {
            i += 1;
            continue;
        }

        /* Otherwise, apply extractQuery and get the actual term counts */
        memset(
            elemcounts.as_mut_ptr().cast::<c_void>(),
            0,
            size_of::<GinQualCounts>(),
        );

        if gincost_pattern(
            index,
            indexcol,
            clause_op,
            *elemValues.offset(i as isize),
            elemcounts.as_mut_ptr(),
        ) {
            /* We ignore array elements that are unsatisfiable patterns */
            numPossible += 1;

            if *attHasFullScan(elemcounts.as_mut_ptr(), indexcol)
                && !*attHasNormalScan(elemcounts.as_mut_ptr(), indexcol)
            {
                /*
                 * Full index scan will be required.  We treat this as if
                 * every key in the index had been listed in the query; is
                 * that reasonable?
                 */
                (*elemcounts.as_mut_ptr()).partialEntries = 0.0;
                (*elemcounts.as_mut_ptr()).exactEntries = numIndexEntries;
                (*elemcounts.as_mut_ptr()).searchEntries = numIndexEntries;
            }
            (*arraycounts.as_mut_ptr()).partialEntries += (*elemcounts.as_ptr()).partialEntries;
            (*arraycounts.as_mut_ptr()).exactEntries += (*elemcounts.as_ptr()).exactEntries;
            (*arraycounts.as_mut_ptr()).searchEntries += (*elemcounts.as_ptr()).searchEntries;
        }
        i += 1;
    }

    if numPossible == 0 {
        /* No satisfiable patterns in the array */
        return false;
    }

    /*
     * Now add the averages to the global counts.  This will give us an
     * estimate of the average number of terms searched for in each indexscan,
     * including contributions from both array and non-array quals.
     */
    /* the int numPossible is converted to double, here and below */
    (*counts).partialEntries += (*arraycounts.as_ptr()).partialEntries / numPossible as f64;
    (*counts).exactEntries += (*arraycounts.as_ptr()).exactEntries / numPossible as f64;
    (*counts).searchEntries += (*arraycounts.as_ptr()).searchEntries / numPossible as f64;

    (*counts).arrayScans *= numPossible as f64;

    true
}

/*
 * GIN has search behavior completely different from other index types
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gincostestimate(
    root: *mut PlannerInfo,
    path: *mut IndexPath,
    loop_count: f64,
    indexStartupCost: *mut Cost,
    indexTotalCost: *mut Cost,
    indexSelectivity: *mut Selectivity,
    indexCorrelation: *mut f64,
    indexPages: *mut f64,
) {
    pg_func!(gincostestimate);
    let index: *mut IndexOptInfo = (*path).indexinfo;
    let indexQuals: *mut List = get_quals_from_indexclauses((*path).indexclauses);
    let selectivityQuals: *mut List;
    /* the BlockNumber is converted to double by the initialization */
    let mut numPages: f64 = (*index).pages as f64;
    let numTuples: f64 = (*index).tuples;
    let mut numEntryPages: f64;
    let mut numDataPages: f64;
    let numPendingPages: f64;
    let mut numEntries: f64;
    /* zeroed by the memset below */
    let mut counts = MaybeUninit::<GinQualCounts>::uninit();
    let mut matchPossible: bool;
    let mut fullIndexScan: bool;
    let mut partialScale: f64;
    let mut entryPagesFetched: f64;
    let mut dataPagesFetched: f64;
    let dataPagesFetchedBySel: f64;
    let qual_op_cost: f64;
    let qual_arg_cost: f64;
    /* filled in by get_tablespace_page_costs */
    let mut spc_random_page_cost: f64 = 0.0;
    let outer_scans: f64;
    let descentCost: Cost;
    let indexRel: Relation;
    /* filled in by ginGetStats, or zeroed */
    let mut ginStats = MaybeUninit::<GinStatsData>::uninit();
    let mut lc: *mut ListCell;
    let mut i: c_int;

    /*
     * Obtain statistical information from the meta page, if possible.  Else
     * set ginStats to zeroes, and we'll cope below.
     */
    if !(*index).hypothetical {
        /* Lock should have already been obtained in plancat.c */
        indexRel = index_open((*index).indexoid, NoLock as LOCKMODE);
        ginGetStats(indexRel, ginStats.as_mut_ptr());
        index_close(indexRel, NoLock as LOCKMODE);
    } else {
        memset(
            ginStats.as_mut_ptr().cast::<c_void>(),
            0,
            size_of::<GinStatsData>(),
        );
    }

    /*
     * Assuming we got valid (nonzero) stats at all, nPendingPages can be
     * trusted, but the other fields are data as of the last VACUUM.  We can
     * scale them up to account for growth since then, but that method only
     * goes so far; in the worst case, the stats might be for a completely
     * empty index, and scaling them will produce pretty bogus numbers.
     * Somewhat arbitrarily, set the cutoff for doing scaling at 4X growth; if
     * it's grown more than that, fall back to estimating things only from the
     * assumed-accurate index size.  But we'll trust nPendingPages in any case
     * so long as it's not clearly insane, ie, more than the index size.
     */
    /* the BlockNumbers are converted to double, here and below */
    if ((*ginStats.as_ptr()).nPendingPages as f64) < numPages {
        numPendingPages = (*ginStats.as_ptr()).nPendingPages as f64;
    } else {
        numPendingPages = 0.0;
    }

    /* the int 0 and 4 are converted to double, or to BlockNumber and int64 */
    if numPages > 0.0
        && (*ginStats.as_ptr()).nTotalPages as f64 <= numPages
        && (*ginStats.as_ptr()).nTotalPages as f64 > numPages / 4.0
        && (*ginStats.as_ptr()).nEntryPages > 0
        && (*ginStats.as_ptr()).nEntries > 0
    {
        /*
         * OK, the stats seem close enough to sane to be trusted.  But we
         * still need to scale them by the ratio numPages / nTotalPages to
         * account for growth since the last VACUUM.
         */
        let scale: f64 = numPages / (*ginStats.as_ptr()).nTotalPages as f64;

        /* the int64 nEntries is converted to double too */
        numEntryPages = ceil((*ginStats.as_ptr()).nEntryPages as f64 * scale);
        numDataPages = ceil((*ginStats.as_ptr()).nDataPages as f64 * scale);
        numEntries = ceil((*ginStats.as_ptr()).nEntries as f64 * scale);
        /* ensure we didn't round up too much */
        numEntryPages = Min(numEntryPages, numPages - numPendingPages);
        numDataPages = Min(numDataPages, numPages - numPendingPages - numEntryPages);
    } else {
        /*
         * We might get here because it's a hypothetical index, or an index
         * created pre-9.1 and never vacuumed since upgrading (in which case
         * its stats would read as zeroes), or just because it's grown too
         * much since the last VACUUM for us to put our faith in scaling.
         *
         * Invent some plausible internal statistics based on the index page
         * count (and clamp that to at least 10 pages, just in case).  We
         * estimate that 90% of the index is entry pages, and the rest is data
         * pages.  Estimate 100 entries per entry page; this is rather bogus
         * since it'll depend on the size of the keys, but it's more robust
         * than trying to predict the number of entries per heap tuple.
         */
        /* Max() of a double and an int: the int 10 is converted to double */
        numPages = Max(numPages, 10.0);
        numEntryPages = floor((numPages - numPendingPages) * 0.90);
        numDataPages = numPages - numPendingPages - numEntryPages;
        /* the int 100 is converted to double */
        numEntries = floor(numEntryPages * 100.0);
    }

    /* In an empty index, numEntries could be zero.  Avoid divide-by-zero */
    if numEntries < 1.0 {
        numEntries = 1.0;
    }

    /*
     * If the index is partial, AND the index predicate with the index-bound
     * quals to produce a more accurate idea of the number of rows covered by
     * the bound conditions.
     */
    selectivityQuals = add_predicate_to_index_quals(index, indexQuals);

    /* Estimate the fraction of main-table tuples that will be visited */
    /* the Index relid is converted to int by argument passing */
    *indexSelectivity = clauselist_selectivity(
        root,
        selectivityQuals,
        (*(*index).rel).relid as c_int,
        JOIN_INNER,
        null_mut(),
    );

    /* fetch estimated page cost for tablespace containing index */
    get_tablespace_page_costs(
        (*index).reltablespace,
        &raw mut spc_random_page_cost,
        null_mut(),
    );

    /*
     * Generic assumption about index correlation: there isn't any.
     */
    *indexCorrelation = 0.0;

    /*
     * Examine quals to estimate number of search entries & partial matches
     */
    memset(
        counts.as_mut_ptr().cast::<c_void>(),
        0,
        size_of::<GinQualCounts>(),
    );
    /* the int 1 is converted to double */
    (*counts.as_mut_ptr()).arrayScans = 1.0;
    matchPossible = true;

    foreach!(lc, (*path).indexclauses, {
        let iclause: *mut IndexClause = lfirst_node::<IndexClause>(T_IndexClause, lc);
        let mut lc2: *mut ListCell;

        foreach!(lc2, (*iclause).indexquals, {
            let rinfo: *mut RestrictInfo = lfirst_node::<RestrictInfo>(T_RestrictInfo, lc2);
            let clause: *mut Expr = (*rinfo).clause;

            /* the AttrNumber indexcol is converted to int by argument passing */
            if IsA(clause, T_OpExpr) {
                matchPossible = gincost_opexpr(
                    root,
                    index,
                    (*iclause).indexcol as c_int,
                    clause as *mut OpExpr,
                    counts.as_mut_ptr(),
                );
                if !matchPossible {
                    break;
                }
            } else if IsA(clause, T_ScalarArrayOpExpr) {
                matchPossible = gincost_scalararrayopexpr(
                    root,
                    index,
                    (*iclause).indexcol as c_int,
                    clause as *mut ScalarArrayOpExpr,
                    numEntries,
                    counts.as_mut_ptr(),
                );
                if !matchPossible {
                    break;
                }
            } else {
                /* shouldn't be anything else for a GIN index */
                elog!(
                    ERROR,
                    "unsupported GIN indexqual type: %d",
                    nodeTag(clause) as c_int
                );
            }
        });
    });

    /* Fall out if there were any provably-unsatisfiable quals */
    if !matchPossible {
        *indexStartupCost = 0.0;
        *indexTotalCost = 0.0;
        *indexSelectivity = 0.0;
        return;
    }

    /*
     * If attribute has a full scan and at the same time doesn't have normal
     * scan, then we'll have to scan all non-null entries of that attribute.
     * Currently, we don't have per-attribute statistics for GIN.  Thus, we
     * must assume the whole GIN index has to be scanned in this case.
     */
    fullIndexScan = false;
    i = 0;
    while i < (*index).nkeycolumns {
        if *attHasFullScan(counts.as_mut_ptr(), i) && !*attHasNormalScan(counts.as_mut_ptr(), i) {
            fullIndexScan = true;
            break;
        }
        i += 1;
    }

    if fullIndexScan || indexQuals == NIL {
        /*
         * Full index scan will be required.  We treat this as if every key in
         * the index had been listed in the query; is that reasonable?
         */
        (*counts.as_mut_ptr()).partialEntries = 0.0;
        (*counts.as_mut_ptr()).exactEntries = numEntries;
        (*counts.as_mut_ptr()).searchEntries = numEntries;
    }

    /* Will we have more than one iteration of a nestloop scan? */
    outer_scans = loop_count;

    /*
     * Compute cost to begin scan, first of all, pay attention to pending
     * list.
     */
    entryPagesFetched = numPendingPages;

    /*
     * Estimate number of entry pages read.  We need to do
     * counts.searchEntries searches.  Use a power function as it should be,
     * but tuples on leaf pages usually is much greater. Here we include all
     * searches in entry tree, including search of first entry in partial
     * match algorithm
     */
    entryPagesFetched += ceil((*counts.as_ptr()).searchEntries * rint(pow(numEntryPages, 0.15)));

    /*
     * Add an estimate of entry pages read by partial match algorithm. It's a
     * scan over leaf pages in entry tree.  We haven't any useful stats here,
     * so estimate it as proportion.  Because counts.partialEntries is really
     * pretty bogus (see code above), it's possible that it is more than
     * numEntries; clamp the proportion to ensure sanity.
     */
    partialScale = (*counts.as_ptr()).partialEntries / numEntries;
    partialScale = Min(partialScale, 1.0);

    entryPagesFetched += ceil(numEntryPages * partialScale);

    /*
     * Partial match algorithm reads all data pages before doing actual scan,
     * so it's a startup cost.  Again, we haven't any useful stats here, so
     * estimate it as proportion.
     */
    dataPagesFetched = ceil(numDataPages * partialScale);

    *indexStartupCost = 0.0;
    *indexTotalCost = 0.0;

    /*
     * Add a CPU-cost component to represent the costs of initial entry btree
     * descent.  We don't charge any I/O cost for touching upper btree levels,
     * since they tend to stay in cache, but we still have to do about log2(N)
     * comparisons to descend a btree of N leaf tuples.  We charge one
     * cpu_operator_cost per comparison.
     *
     * If there are ScalarArrayOpExprs, charge this once per SA scan.  The
     * ones after the first one are not startup cost so far as the overall
     * plan is concerned, so add them only to "total" cost.
     */
    /* the int 1 is converted to double */
    if numEntries > 1.0 {
        /* avoid computing log(0) */
        descentCost = ceil(log(numEntries) / log(2.0)) * cpu_operator_cost;
        *indexStartupCost += descentCost * (*counts.as_ptr()).searchEntries;
        *indexTotalCost +=
            (*counts.as_ptr()).arrayScans * descentCost * (*counts.as_ptr()).searchEntries;
    }

    /*
     * Add a cpu cost per entry-page fetched. This is not amortized over a
     * loop.
     */
    *indexStartupCost += entryPagesFetched * DEFAULT_PAGE_CPU_MULTIPLIER * cpu_operator_cost;
    *indexTotalCost += entryPagesFetched
        * (*counts.as_ptr()).arrayScans
        * DEFAULT_PAGE_CPU_MULTIPLIER
        * cpu_operator_cost;

    /*
     * Add a cpu cost per data-page fetched. This is also not amortized over a
     * loop. Since those are the data pages from the partial match algorithm,
     * charge them as startup cost.
     */
    *indexStartupCost += DEFAULT_PAGE_CPU_MULTIPLIER * cpu_operator_cost * dataPagesFetched;

    /*
     * Since we add the startup cost to the total cost later on, remove the
     * initial arrayscan from the total.
     */
    /* the int 1 is converted to double */
    *indexTotalCost += dataPagesFetched
        * ((*counts.as_ptr()).arrayScans - 1.0)
        * DEFAULT_PAGE_CPU_MULTIPLIER
        * cpu_operator_cost;

    /*
     * Calculate cache effects if more than one scan due to nestloops or array
     * quals.  The result is pro-rated per nestloop scan, but the array qual
     * factor shouldn't be pro-rated (compare genericcostestimate).
     */
    /* the int 1 is converted to double */
    if outer_scans > 1.0 || (*counts.as_ptr()).arrayScans > 1.0 {
        entryPagesFetched *= outer_scans * (*counts.as_ptr()).arrayScans;
        /*
         * numEntryPages and numDataPages are integral and between 0 and the
         * index's page count (a BlockNumber), so (BlockNumber) is in range.
         */
        entryPagesFetched = index_pages_fetched(
            entryPagesFetched,
            numEntryPages as BlockNumber,
            numEntryPages,
            root,
        );
        entryPagesFetched /= outer_scans;
        dataPagesFetched *= outer_scans * (*counts.as_ptr()).arrayScans;
        dataPagesFetched = index_pages_fetched(
            dataPagesFetched,
            numDataPages as BlockNumber,
            numDataPages,
            root,
        );
        dataPagesFetched /= outer_scans;
    }

    /*
     * Here we use random page cost because logically-close pages could be far
     * apart on disk.
     */
    *indexStartupCost += (entryPagesFetched + dataPagesFetched) * spc_random_page_cost;

    /*
     * Now compute the number of data pages fetched during the scan.
     *
     * We assume every entry to have the same number of items, and that there
     * is no overlap between them. (XXX: tsvector and array opclasses collect
     * statistics on the frequency of individual keys; it would be nice to use
     * those here.)
     */
    dataPagesFetched = ceil(numDataPages * (*counts.as_ptr()).exactEntries / numEntries);

    /*
     * If there is a lot of overlap among the entries, in particular if one of
     * the entries is very frequent, the above calculation can grossly
     * under-estimate.  As a simple cross-check, calculate a lower bound based
     * on the overall selectivity of the quals.  At a minimum, we must read
     * one item pointer for each matching entry.
     *
     * The width of each item pointer varies, based on the level of
     * compression.  We don't have statistics on that, but an average of
     * around 3 bytes per item is fairly typical.
     */
    /* BLCKSZ / 3 is computed in int and converted to double */
    dataPagesFetchedBySel = ceil(*indexSelectivity * (numTuples / (BLCKSZ as c_int / 3) as f64));
    if dataPagesFetchedBySel > dataPagesFetched {
        dataPagesFetched = dataPagesFetchedBySel;
    }

    /* Add one page cpu-cost to the startup cost */
    *indexStartupCost +=
        DEFAULT_PAGE_CPU_MULTIPLIER * cpu_operator_cost * (*counts.as_ptr()).searchEntries;

    /*
     * Add once again a CPU-cost for those data pages, before amortizing for
     * cache.
     */
    *indexTotalCost += dataPagesFetched
        * (*counts.as_ptr()).arrayScans
        * DEFAULT_PAGE_CPU_MULTIPLIER
        * cpu_operator_cost;

    /* Account for cache effects, the same as above */
    /* the int 1 is converted to double */
    if outer_scans > 1.0 || (*counts.as_ptr()).arrayScans > 1.0 {
        dataPagesFetched *= outer_scans * (*counts.as_ptr()).arrayScans;
        /* (BlockNumber) numDataPages is in range, as above */
        dataPagesFetched = index_pages_fetched(
            dataPagesFetched,
            numDataPages as BlockNumber,
            numDataPages,
            root,
        );
        dataPagesFetched /= outer_scans;
    }

    /* And apply random_page_cost as the cost per page */
    *indexTotalCost += *indexStartupCost + dataPagesFetched * spc_random_page_cost;

    /*
     * Add on index qual eval costs, much as in genericcostestimate. We charge
     * cpu but we can disregard indexorderbys, since GIN doesn't support
     * those.
     */
    qual_arg_cost = index_other_operands_eval_cost(root, indexQuals);
    /* the int is converted to double by the multiplication */
    qual_op_cost = cpu_operator_cost * list_length(indexQuals) as f64;

    *indexStartupCost += qual_arg_cost;
    *indexTotalCost += qual_arg_cost;

    /*
     * Add a cpu cost per search entry, corresponding to the actual visited
     * entries.
     */
    *indexTotalCost +=
        ((*counts.as_ptr()).searchEntries * (*counts.as_ptr()).arrayScans) * (qual_op_cost);
    /* Now add a cpu cost per tuple in the posting lists / trees */
    *indexTotalCost += (numTuples * *indexSelectivity) * (cpu_index_tuple_cost);
    *indexPages = dataPagesFetched;
}

/*
 * BRIN has search behavior completely different from other index types
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn brincostestimate(
    root: *mut PlannerInfo,
    path: *mut IndexPath,
    loop_count: f64,
    indexStartupCost: *mut Cost,
    indexTotalCost: *mut Cost,
    indexSelectivity: *mut Selectivity,
    indexCorrelation: *mut f64,
    indexPages: *mut f64,
) {
    pg_func!(brincostestimate);
    let index: *mut IndexOptInfo = (*path).indexinfo;
    let indexQuals: *mut List = get_quals_from_indexclauses((*path).indexclauses);
    /* the BlockNumber is converted to double by the initialization */
    let numPages: f64 = (*index).pages as f64;
    let baserel: *mut RelOptInfo = (*index).rel;
    let rte: *mut RangeTblEntry = planner_rt_fetch((*baserel).relid, root);
    /* filled in by get_tablespace_page_costs */
    let mut spc_seq_page_cost: Cost = 0.0;
    let mut spc_random_page_cost: Cost = 0.0;
    let qual_arg_cost: f64;
    let qualSelectivity: f64;
    /* filled in by brinGetStats, or below */
    let mut statsData = MaybeUninit::<BrinStatsData>::uninit();
    let indexRanges: f64;
    let minimalRanges: f64;
    let estimatedRanges: f64;
    let mut selec: f64;
    let indexRel: Relation;
    let mut l: *mut ListCell;
    /* its statsTuple and freefunc are set below, by a hook or directly */
    let mut vardata = MaybeUninit::<VariableStatData>::uninit();

    Assert!((*rte).rtekind == RTE_RELATION);

    /* fetch estimated page cost for the tablespace containing the index */
    get_tablespace_page_costs(
        (*index).reltablespace,
        &raw mut spc_random_page_cost,
        &raw mut spc_seq_page_cost,
    );

    /*
     * Obtain some data from the index itself, if possible.  Otherwise invent
     * some plausible internal statistics based on the relation page count.
     */
    if !(*index).hypothetical {
        /*
         * A lock should have already been obtained on the index in plancat.c.
         */
        indexRel = index_open((*index).indexoid, NoLock as LOCKMODE);
        brinGetStats(indexRel, statsData.as_mut_ptr());
        index_close(indexRel, NoLock as LOCKMODE);

        /* work out the actual number of ranges in the index */
        /* the BlockNumber pagesPerRange is converted to double by the division */
        indexRanges = Max(
            ceil((*baserel).pages as f64 / (*statsData.as_ptr()).pagesPerRange as f64),
            1.0,
        );
    } else {
        /*
         * Assume default number of pages per range, and estimate the number
         * of ranges based on that.
         */
        /* the int is converted to double by the division */
        indexRanges = Max(
            ceil((*baserel).pages as f64 / BRIN_DEFAULT_PAGES_PER_RANGE as f64),
            1.0,
        );

        /* the int is converted to BlockNumber by the assignment */
        (*statsData.as_mut_ptr()).pagesPerRange = BRIN_DEFAULT_PAGES_PER_RANGE as BlockNumber;
        /*
         * The size_t REVMAP_PAGE_MAXITEMS and the int 1 are converted to
         * double; the double result, positive and below 2^32, is converted to
         * BlockNumber by the assignment.
         */
        (*statsData.as_mut_ptr()).revmapNumPages =
            ((indexRanges / REVMAP_PAGE_MAXITEMS as f64) + 1.0) as BlockNumber;
    }

    /*
     * Compute index correlation
     *
     * Because we can use all index quals equally when scanning, we can use
     * the largest correlation (in absolute value) among columns used by the
     * query.  Start at zero, the worst possible case.  If we cannot find any
     * correlation statistics, we will keep it as 0.
     */
    /* the int 0 is converted to double */
    *indexCorrelation = 0.0;

    foreach!(l, (*path).indexclauses, {
        let iclause: *mut IndexClause = lfirst_node::<IndexClause>(T_IndexClause, l);
        /* the int is converted to AttrNumber by the initialization */
        let mut attnum: AttrNumber =
            *(*index).indexkeys.offset((*iclause).indexcol as isize) as AttrNumber;

        /* attempt to lookup stats in relation for this index column */
        if attnum != 0 {
            /* Simple variable -- look to stats for the underlying table */
            if let Some(hook) = get_relation_stats_hook
                && hook(root, rte, attnum, vardata.as_mut_ptr())
            {
                /*
                 * The hook took control of acquiring a stats tuple.  If it
                 * did supply a tuple, it'd better have supplied a freefunc.
                 */
                if HeapTupleIsValid((*vardata.as_ptr()).statsTuple)
                    && (*vardata.as_ptr()).freefunc.is_none()
                {
                    elog!(ERROR, "no function provided to release variable stats with");
                }
            } else {
                (*vardata.as_mut_ptr()).statsTuple = SearchSysCache3(
                    STATRELATTINH,
                    ObjectIdGetDatum((*rte).relid),
                    Int16GetDatum(attnum),
                    BoolGetDatum(false),
                );
                (*vardata.as_mut_ptr()).freefunc = Some(ReleaseSysCache);
            }
        } else {
            /*
             * Looks like we've found an expression column in the index. Let's
             * see if there's any stats for it.
             */

            /* get the attnum from the 0-based index. */
            /* computed in int, converted to AttrNumber by the assignment */
            attnum = ((*iclause).indexcol as c_int + 1) as AttrNumber;

            if let Some(hook) = get_index_stats_hook
                && hook(root, (*index).indexoid, attnum, vardata.as_mut_ptr())
            {
                /*
                 * The hook took control of acquiring a stats tuple.  If it
                 * did supply a tuple, it'd better have supplied a freefunc.
                 */
                if HeapTupleIsValid((*vardata.as_ptr()).statsTuple)
                    && (*vardata.as_ptr()).freefunc.is_none()
                {
                    elog!(ERROR, "no function provided to release variable stats with");
                }
            } else {
                (*vardata.as_mut_ptr()).statsTuple = SearchSysCache3(
                    STATRELATTINH,
                    ObjectIdGetDatum((*index).indexoid),
                    Int16GetDatum(attnum),
                    BoolGetDatum(false),
                );
                (*vardata.as_mut_ptr()).freefunc = Some(ReleaseSysCache);
            }
        }

        if HeapTupleIsValid((*vardata.as_ptr()).statsTuple) {
            /* filled in by get_attstatsslot */
            let mut sslot = MaybeUninit::<AttStatsSlot>::uninit();

            if get_attstatsslot(
                sslot.as_mut_ptr(),
                (*vardata.as_ptr()).statsTuple,
                STATISTIC_KIND_CORRELATION,
                InvalidOid,
                ATTSTATSSLOT_NUMBERS,
            ) {
                let mut varCorrelation: f64 = 0.0;

                if (*sslot.as_ptr()).nnumbers > 0 {
                    /* the float4 is converted to double by argument passing */
                    varCorrelation = fabs(*(*sslot.as_ptr()).numbers.offset(0) as f64);
                }

                if varCorrelation > *indexCorrelation {
                    *indexCorrelation = varCorrelation;
                }

                free_attstatsslot(sslot.as_mut_ptr());
            }
        }

        ReleaseVariableStats(vardata.as_mut_ptr());
    });

    /* the Index relid is converted to int by argument passing */
    qualSelectivity = clauselist_selectivity(
        root,
        indexQuals,
        (*baserel).relid as c_int,
        JOIN_INNER,
        null_mut(),
    );

    /*
     * Now calculate the minimum possible ranges we could match with if all of
     * the rows were in the perfect order in the table's heap.
     */
    minimalRanges = ceil(indexRanges * qualSelectivity);

    /*
     * Now estimate the number of ranges that we'll touch by using the
     * indexCorrelation from the stats. Careful not to divide by zero (note
     * we're using the absolute value of the correlation).
     */
    if *indexCorrelation < 1.0e-10 {
        estimatedRanges = indexRanges;
    } else {
        estimatedRanges = Min(minimalRanges / *indexCorrelation, indexRanges);
    }

    /* we expect to visit this portion of the table */
    selec = estimatedRanges / indexRanges;

    CLAMP_PROBABILITY(&raw mut selec);

    *indexSelectivity = selec;

    /*
     * Compute the index qual costs, much as in genericcostestimate, to add to
     * the index costs.  We can disregard indexorderbys, since BRIN doesn't
     * support those.
     */
    qual_arg_cost = index_other_operands_eval_cost(root, indexQuals);

    /*
     * Compute the startup cost as the cost to read the whole revmap
     * sequentially, including the cost to execute the index quals.
     */
    /* the BlockNumbers are converted to double, here and below */
    *indexStartupCost =
        spc_seq_page_cost * (*statsData.as_ptr()).revmapNumPages as f64 * loop_count;
    *indexStartupCost += qual_arg_cost;

    /*
     * To read a BRIN index there might be a bit of back and forth over
     * regular pages, as revmap might point to them out of sequential order;
     * calculate the total cost as reading the whole index in random order.
     */
    *indexTotalCost = *indexStartupCost
        + spc_random_page_cost
            * (numPages - (*statsData.as_ptr()).revmapNumPages as f64)
            * loop_count;

    /*
     * Charge a small amount per range tuple which we expect to match to. This
     * is meant to reflect the costs of manipulating the bitmap. The BRIN scan
     * will set a bit for each page in the range when we find a matching
     * range, so we must multiply the charge by the number of pages in the
     * range.
     */
    *indexTotalCost +=
        0.1 * cpu_operator_cost * estimatedRanges * (*statsData.as_ptr()).pagesPerRange as f64;

    /* the BlockNumber is converted to double by the assignment */
    *indexPages = (*index).pages as f64;
}
