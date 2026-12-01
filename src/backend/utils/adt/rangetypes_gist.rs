/*-------------------------------------------------------------------------
 *
 * rangetypes_gist.rs
 *	  GiST support for range types.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/utils/adt/rangetypes_gist.rs
 *
 * Ported from rangetypes_gist.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_float, c_int, c_uint, c_void};
use core::mem::{MaybeUninit, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{abs, memcpy, memset};
use pg_sys::*;

pg_check_decl!(range_gist_consistent(_));
pg_check_decl!(multirange_gist_compress(_));
pg_check_decl!(multirange_gist_consistent(_));
pg_check_decl!(range_gist_union(_));
pg_check_decl!(range_gist_penalty(_));
pg_check_decl!(range_gist_picksplit(_));
pg_check_decl!(range_gist_same(_));

/*
 * Range class properties used to segregate different classes of ranges in
 * GiST.  Each unique combination of properties is a class.  CLS_EMPTY cannot
 * be combined with anything else.
 */
const CLS_NORMAL: c_int = 0; /* Ordinary finite range (no bits set) */
const CLS_LOWER_INF: c_int = 1; /* Lower bound is infinity */
const CLS_UPPER_INF: c_int = 2; /* Upper bound is infinity */
const CLS_CONTAIN_EMPTY: c_int = 4; /* Contains underlying empty ranges */
const CLS_EMPTY: c_int = 8; /* Special class for empty ranges */

/*
 * # of classes; includes all combinations of properties. CLS_EMPTY doesn't
 * combine with anything else, so it's only 2^3 + 1.
 */
const CLS_COUNT: c_int = 9;

/*
 * Minimum accepted ratio of split for items of the same class.  If the items
 * are of different classes, we will separate along those lines regardless of
 * the ratio.
 */
/* #define LIMIT_RATIO  0.3 -- a double */
const LIMIT_RATIO: f64 = 0.3;

/* Constants for fixed penalty values */
/* (all three are doubles) */
const INFINITE_BOUND_PENALTY: f64 = 2.0;
const CONTAIN_EMPTY_PENALTY: f64 = 1.0;
const DEFAULT_SUBTYPE_DIFF_PENALTY: f64 = 1.0;

/*
 * Per-item data for range_gist_single_sorting_split.
 */
#[repr(C)]
struct SingleBoundSortItem {
    index: c_int,
    bound: RangeBound,
}

/* place on left or right side of split? */
/*
 * typedef enum { ... } SplitLR;
 *
 * The enumerators are written as constants of the enum's type, which is
 * unsigned int (no enumerator is negative), as bindgen writes C enums.
 */
type SplitLR = c_uint;
const SPLIT_LEFT: SplitLR = 0; /* makes initialization to SPLIT_LEFT easier */
const SPLIT_RIGHT: SplitLR = 1;

/*
 * Context for range_gist_consider_split.
 */
#[repr(C)]
struct ConsiderSplitContext {
    typcache: *mut TypeCacheEntry, /* typcache for range type */
    has_subtype_diff: bool,        /* does it have subtype_diff? */
    entries_count: c_int,          /* total number of entries being split */

    /* Information about currently selected split follows */
    first: bool, /* true if no split was selected yet */

    left_upper: *mut RangeBound,  /* upper bound of left interval */
    right_lower: *mut RangeBound, /* lower bound of right interval */

    ratio: float4,      /* split ratio */
    overlap: float4,    /* overlap between left and right predicate */
    common_left: c_int, /* # common entries destined for each side */
    #[allow(dead_code)] /* written, never read */ common_right: c_int,
}

/*
 * Bounds extracted from a non-empty range, for use in
 * range_gist_double_sorting_split.
 */
#[repr(C)]
struct NonEmptyRange {
    lower: RangeBound,
    upper: RangeBound,
}

/*
 * Represents information about an entry that can be placed in either group
 * without affecting overlap over selected axis ("common entry").
 */
#[repr(C)]
struct CommonEntry {
    /* Index of entry in the initial array */
    index: c_int,
    /* Delta between closeness of range to each of the two groups */
    delta: f64,
}

/* Helper macros to place an entry in the left or right group during split */
/* Note direct access to variables v, typcache, left_range, right_range */
/*
 * #define PLACE_LEFT(range, off)					\
 *	do {										\
 *		if (v->spl_nleft > 0)					\
 *			left_range = range_super_union(typcache, left_range, range); \
 *		else									\
 *			left_range = (range);				\
 *		v->spl_left[v->spl_nleft++] = (off);	\
 *	} while(0)
 *
 * #define PLACE_RIGHT(range, off)					\
 *	do {										\
 *		if (v->spl_nright > 0)					\
 *			right_range = range_super_union(typcache, right_range, range); \
 *		else									\
 *			right_range = (range);				\
 *		v->spl_right[v->spl_nright++] = (off);	\
 *	} while(0)
 *
 * Both assign to the caller's locals, so they are written out at each use,
 * under a comment naming the macro.
 */

/* Copy a RangeType datum (hardwires typbyval and typlen for ranges...) */
/*
 * #define rangeCopy(r) \
 *	((RangeType *) DatumGetPointer(datumCopy(PointerGetDatum(r), \
 *											 false, -1)))
 */
#[inline(always)]
unsafe fn rangeCopy(r: *mut RangeType) -> *mut RangeType {
    DatumGetPointer(datumCopy(PointerGetDatum(r), false, -1)) as *mut RangeType
}

/* GiST query consistency check */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn range_gist_consistent(fcinfo: FunctionCallInfo) -> Datum {
    let entry: *mut GISTENTRY = PG_GETARG_POINTER(fcinfo, 0) as *mut GISTENTRY;
    let query: Datum = PG_GETARG_DATUM(fcinfo, 1);
    let strategy: StrategyNumber = PG_GETARG_UINT16(fcinfo, 2) as StrategyNumber;
    let result: bool;
    let subtype: Oid = PG_GETARG_OID(fcinfo, 3);
    let recheck: *mut bool = PG_GETARG_POINTER(fcinfo, 4) as *mut bool;
    let key: *mut RangeType = DatumGetRangeTypeP((*entry).key);
    let typcache: *mut TypeCacheEntry;

    /* All operators served by this function are exact */
    *recheck = false;

    typcache = range_get_typcache(fcinfo, RangeTypeGetOid(key));

    /*
     * Perform consistent checking using function corresponding to key type
     * (leaf or internal) and query subtype (range, multirange, or element).
     * Note that invalid subtype means that query type matches key type
     * (range).
     */
    /* the int OID constants are converted to Oid for the comparisons */
    if GIST_LEAF(entry) != 0 {
        if !OidIsValid(subtype) || subtype == ANYRANGEOID as Oid {
            result = range_gist_consistent_leaf_range(
                typcache,
                strategy,
                key,
                DatumGetRangeTypeP(query),
            );
        } else if subtype == ANYMULTIRANGEOID as Oid {
            result = range_gist_consistent_leaf_multirange(
                typcache,
                strategy,
                key,
                DatumGetMultirangeTypeP(query),
            );
        } else {
            result = range_gist_consistent_leaf_element(typcache, strategy, key, query);
        }
    } else {
        if !OidIsValid(subtype) || subtype == ANYRANGEOID as Oid {
            result =
                range_gist_consistent_int_range(typcache, strategy, key, DatumGetRangeTypeP(query));
        } else if subtype == ANYMULTIRANGEOID as Oid {
            result = range_gist_consistent_int_multirange(
                typcache,
                strategy,
                key,
                DatumGetMultirangeTypeP(query),
            );
        } else {
            result = range_gist_consistent_int_element(typcache, strategy, key, query);
        }
    }
    BoolGetDatum(result)
}

/*
 * GiST compress method for multiranges: multirange is approximated as union
 * range with no gaps.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn multirange_gist_compress(fcinfo: FunctionCallInfo) -> Datum {
    let entry: *mut GISTENTRY = PG_GETARG_POINTER(fcinfo, 0) as *mut GISTENTRY;

    if (*entry).leafkey {
        let mr: *mut MultirangeType = DatumGetMultirangeTypeP((*entry).key);
        let r: *mut RangeType;
        let typcache: *mut TypeCacheEntry;
        let retval: *mut GISTENTRY = palloc_object::<GISTENTRY>();

        typcache = multirange_get_typcache(fcinfo, MultirangeTypeGetOid(mr));
        r = multirange_get_union_range((*typcache).rngtype, mr);

        gistentryinit(
            retval,
            RangeTypePGetDatum(r),
            (*entry).rel,
            (*entry).page,
            (*entry).offset,
            false,
        );

        return PointerGetDatum(retval);
    }

    PointerGetDatum(entry)
}

/* GiST query consistency check for multiranges */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn multirange_gist_consistent(fcinfo: FunctionCallInfo) -> Datum {
    let entry: *mut GISTENTRY = PG_GETARG_POINTER(fcinfo, 0) as *mut GISTENTRY;
    let query: Datum = PG_GETARG_DATUM(fcinfo, 1);
    let strategy: StrategyNumber = PG_GETARG_UINT16(fcinfo, 2) as StrategyNumber;
    let result: bool;
    let subtype: Oid = PG_GETARG_OID(fcinfo, 3);
    let recheck: *mut bool = PG_GETARG_POINTER(fcinfo, 4) as *mut bool;
    let key: *mut RangeType = DatumGetRangeTypeP((*entry).key);
    let typcache: *mut TypeCacheEntry;

    /*
     * All operators served by this function are inexact because multirange is
     * approximated by union range with no gaps.
     */
    *recheck = true;

    typcache = range_get_typcache(fcinfo, RangeTypeGetOid(key));

    /*
     * Perform consistent checking using function corresponding to key type
     * (leaf or internal) and query subtype (range, multirange, or element).
     * Note that invalid subtype means that query type matches key type
     * (multirange).
     */
    /* the int OID constants are converted to Oid for the comparisons */
    if GIST_LEAF(entry) != 0 {
        if !OidIsValid(subtype) || subtype == ANYMULTIRANGEOID as Oid {
            result = range_gist_consistent_leaf_multirange(
                typcache,
                strategy,
                key,
                DatumGetMultirangeTypeP(query),
            );
        } else if subtype == ANYRANGEOID as Oid {
            result = range_gist_consistent_leaf_range(
                typcache,
                strategy,
                key,
                DatumGetRangeTypeP(query),
            );
        } else {
            result = range_gist_consistent_leaf_element(typcache, strategy, key, query);
        }
    } else {
        if !OidIsValid(subtype) || subtype == ANYMULTIRANGEOID as Oid {
            result = range_gist_consistent_int_multirange(
                typcache,
                strategy,
                key,
                DatumGetMultirangeTypeP(query),
            );
        } else if subtype == ANYRANGEOID as Oid {
            result =
                range_gist_consistent_int_range(typcache, strategy, key, DatumGetRangeTypeP(query));
        } else {
            result = range_gist_consistent_int_element(typcache, strategy, key, query);
        }
    }
    BoolGetDatum(result)
}

/* form union range */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn range_gist_union(fcinfo: FunctionCallInfo) -> Datum {
    let entryvec: *mut GistEntryVector = PG_GETARG_POINTER(fcinfo, 0) as *mut GistEntryVector;
    let ent: *mut GISTENTRY = (&raw mut (*entryvec).vector).cast::<GISTENTRY>();
    let mut result_range: *mut RangeType;
    let typcache: *mut TypeCacheEntry;
    let mut i: c_int;

    result_range = DatumGetRangeTypeP((*ent.offset(0)).key);

    typcache = range_get_typcache(fcinfo, RangeTypeGetOid(result_range));

    i = 1;
    while i < (*entryvec).n {
        result_range = range_super_union(
            typcache,
            result_range,
            DatumGetRangeTypeP((*ent.offset(i as isize)).key),
        );
        i += 1;
    }

    RangeTypePGetDatum(result_range)
}

/*
 * We store ranges as ranges in GiST indexes, so we do not need
 * compress, decompress, or fetch functions.  Note this implies a limit
 * on the size of range values that can be indexed.
 */

/*
 * GiST page split penalty function.
 *
 * The penalty function has the following goals (in order from most to least
 * important):
 * - Keep normal ranges separate
 * - Avoid broadening the class of the original predicate
 * - Avoid broadening (as determined by subtype_diff) the original predicate
 * - Favor adding ranges to narrower original predicates
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn range_gist_penalty(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(range_gist_penalty);
    let origentry: *mut GISTENTRY = PG_GETARG_POINTER(fcinfo, 0) as *mut GISTENTRY;
    let newentry: *mut GISTENTRY = PG_GETARG_POINTER(fcinfo, 1) as *mut GISTENTRY;
    let penalty: *mut c_float = PG_GETARG_POINTER(fcinfo, 2) as *mut c_float;
    let orig: *mut RangeType = DatumGetRangeTypeP((*origentry).key);
    let new: *mut RangeType = DatumGetRangeTypeP((*newentry).key);
    let typcache: *mut TypeCacheEntry;
    let has_subtype_diff: bool;
    /* the bounds and flags are filled in by range_deserialize */
    let mut orig_lower = MaybeUninit::<RangeBound>::uninit();
    let mut new_lower = MaybeUninit::<RangeBound>::uninit();
    let mut orig_upper = MaybeUninit::<RangeBound>::uninit();
    let mut new_upper = MaybeUninit::<RangeBound>::uninit();
    let mut orig_empty: bool = false;
    let mut new_empty: bool = false;

    if RangeTypeGetOid(orig) != RangeTypeGetOid(new) {
        elog!(ERROR, "range types do not match");
    }

    typcache = range_get_typcache(fcinfo, RangeTypeGetOid(orig));

    has_subtype_diff = OidIsValid((*typcache).rng_subdiff_finfo.fn_oid);

    range_deserialize(
        typcache,
        orig,
        orig_lower.as_mut_ptr(),
        orig_upper.as_mut_ptr(),
        &raw mut orig_empty,
    );
    range_deserialize(
        typcache,
        new,
        new_lower.as_mut_ptr(),
        new_upper.as_mut_ptr(),
        &raw mut new_empty,
    );

    let orig_lower: *mut RangeBound = orig_lower.as_mut_ptr();
    let new_lower: *mut RangeBound = new_lower.as_mut_ptr();
    let orig_upper: *mut RangeBound = orig_upper.as_mut_ptr();
    let new_upper: *mut RangeBound = new_upper.as_mut_ptr();

    /*
     * Distinct branches for handling distinct classes of ranges.  Note that
     * penalty values only need to be commensurate within the same class of
     * new range.
     */
    /*
     * The int factors below are converted to double for the products, and
     * the double constants and expressions are converted to float by the
     * assignments to *penalty.
     */
    if new_empty {
        /* Handle insertion of empty range */
        if orig_empty {
            /*
             * The best case is to insert it to empty original range.
             * Insertion here means no broadening of original range. Also
             * original range is the most narrow.
             */
            *penalty = 0.0f64 as c_float;
        } else if RangeIsOrContainsEmpty(orig) {
            /*
             * The second case is to insert empty range into range which
             * contains at least one underlying empty range.  There is still
             * no broadening of original range, but original range is not as
             * narrow as possible.
             */
            *penalty = CONTAIN_EMPTY_PENALTY as c_float;
        } else if (*orig_lower).infinite && (*orig_upper).infinite {
            /*
             * Original range requires broadening.  (-inf; +inf) is most far
             * from normal range in this case.
             */
            *penalty = (2_f64 * CONTAIN_EMPTY_PENALTY) as c_float;
        } else if (*orig_lower).infinite || (*orig_upper).infinite {
            /*
             * (-inf, x) or (x, +inf) original ranges are closer to normal
             * ranges, so it's worse to mix it with empty ranges.
             */
            *penalty = (3_f64 * CONTAIN_EMPTY_PENALTY) as c_float;
        } else {
            /*
             * The least preferred case is broadening of normal range.
             */
            *penalty = (4_f64 * CONTAIN_EMPTY_PENALTY) as c_float;
        }
    } else if (*new_lower).infinite && (*new_upper).infinite {
        /* Handle insertion of (-inf, +inf) range */
        if (*orig_lower).infinite && (*orig_upper).infinite {
            /*
             * Best case is inserting to (-inf, +inf) original range.
             */
            *penalty = 0.0f64 as c_float;
        } else if (*orig_lower).infinite || (*orig_upper).infinite {
            /*
             * When original range is (-inf, x) or (x, +inf) it requires
             * broadening of original range (extension of one bound to
             * infinity).
             */
            *penalty = INFINITE_BOUND_PENALTY as c_float;
        } else {
            /*
             * Insertion to normal original range is least preferred.
             */
            *penalty = (2_f64 * INFINITE_BOUND_PENALTY) as c_float;
        }

        if RangeIsOrContainsEmpty(orig) {
            /*
             * Original range is narrower when it doesn't contain empty
             * ranges. Add additional penalty otherwise.
             */
            /* *penalty += CONTAIN_EMPTY_PENALTY; computed in double */
            *penalty = (*penalty as f64 + CONTAIN_EMPTY_PENALTY) as c_float;
        }
    } else if (*new_lower).infinite {
        /* Handle insertion of (-inf, x) range */
        if !orig_empty && (*orig_lower).infinite {
            if (*orig_upper).infinite {
                /*
                 * (-inf, +inf) range won't be extended by insertion of (-inf,
                 * x) range. It's a less desirable case than insertion to
                 * (-inf, y) original range without extension, because in that
                 * case original range is narrower. But we can't express that
                 * in single float value.
                 */
                *penalty = 0.0f64 as c_float;
            } else {
                if range_cmp_bounds(typcache, new_upper, orig_upper) > 0 {
                    /*
                     * Get extension of original range using subtype_diff. Use
                     * constant if subtype_diff unavailable.
                     */
                    if has_subtype_diff {
                        *penalty = call_subtype_diff(typcache, (*new_upper).val, (*orig_upper).val)
                            as c_float;
                    } else {
                        *penalty = DEFAULT_SUBTYPE_DIFF_PENALTY as c_float;
                    }
                } else {
                    /* No extension of original range */
                    *penalty = 0.0f64 as c_float;
                }
            }
        } else {
            /*
             * If lower bound of original range is not -inf, then extension of
             * it is infinity.
             */
            *penalty = get_float4_infinity();
        }
    } else if (*new_upper).infinite {
        /* Handle insertion of (x, +inf) range */
        if !orig_empty && (*orig_upper).infinite {
            if (*orig_lower).infinite {
                /*
                 * (-inf, +inf) range won't be extended by insertion of (x,
                 * +inf) range. It's a less desirable case than insertion to
                 * (y, +inf) original range without extension, because in that
                 * case original range is narrower. But we can't express that
                 * in single float value.
                 */
                *penalty = 0.0f64 as c_float;
            } else {
                if range_cmp_bounds(typcache, new_lower, orig_lower) < 0 {
                    /*
                     * Get extension of original range using subtype_diff. Use
                     * constant if subtype_diff unavailable.
                     */
                    if has_subtype_diff {
                        *penalty = call_subtype_diff(typcache, (*orig_lower).val, (*new_lower).val)
                            as c_float;
                    } else {
                        *penalty = DEFAULT_SUBTYPE_DIFF_PENALTY as c_float;
                    }
                } else {
                    /* No extension of original range */
                    *penalty = 0.0f64 as c_float;
                }
            }
        } else {
            /*
             * If upper bound of original range is not +inf, then extension of
             * it is infinity.
             */
            *penalty = get_float4_infinity();
        }
    } else {
        /* Handle insertion of normal (non-empty, non-infinite) range */
        if orig_empty || (*orig_lower).infinite || (*orig_upper).infinite {
            /*
             * Avoid mixing normal ranges with infinite and empty ranges.
             */
            *penalty = get_float4_infinity();
        } else {
            /*
             * Calculate extension of original range by calling subtype_diff.
             * Use constant if subtype_diff unavailable.
             */
            let mut diff: float8 = 0.0;

            if range_cmp_bounds(typcache, new_lower, orig_lower) < 0 {
                if has_subtype_diff {
                    diff += call_subtype_diff(typcache, (*orig_lower).val, (*new_lower).val);
                } else {
                    diff += DEFAULT_SUBTYPE_DIFF_PENALTY;
                }
            }
            if range_cmp_bounds(typcache, new_upper, orig_upper) > 0 {
                if has_subtype_diff {
                    diff += call_subtype_diff(typcache, (*new_upper).val, (*orig_upper).val);
                } else {
                    diff += DEFAULT_SUBTYPE_DIFF_PENALTY;
                }
            }
            *penalty = diff as c_float;
        }
    }

    PointerGetDatum(penalty)
}

/*
 * The GiST PickSplit method for ranges
 *
 * Primarily, we try to segregate ranges of different classes.  If splitting
 * ranges of the same class, use the appropriate split method for that class.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn range_gist_picksplit(fcinfo: FunctionCallInfo) -> Datum {
    let entryvec: *mut GistEntryVector = PG_GETARG_POINTER(fcinfo, 0) as *mut GistEntryVector;
    let v: *mut GIST_SPLITVEC = PG_GETARG_POINTER(fcinfo, 1) as *mut GIST_SPLITVEC;
    /* entryvec->vector, written ent[...] below */
    let ent: *mut GISTENTRY = (&raw mut (*entryvec).vector).cast::<GISTENTRY>();
    let typcache: *mut TypeCacheEntry;
    let mut i: OffsetNumber;
    let pred_left: *mut RangeType;
    let nbytes: c_int;
    let maxoff: OffsetNumber;
    /* zeroed by the memset below */
    let mut count_in_classes: [c_int; CLS_COUNT as usize] = [0; CLS_COUNT as usize];
    let mut j: c_int;
    let mut non_empty_classes_count: c_int = 0;
    let mut biggest_class: c_int = -1;
    let mut biggest_class_count: c_int = 0;
    let total_count: c_int;

    /* use first item to look up range type's info */
    pred_left = DatumGetRangeTypeP((*ent.offset(FirstOffsetNumber as isize)).key);
    typcache = range_get_typcache(fcinfo, RangeTypeGetOid(pred_left));

    /* the int is converted to OffsetNumber by the assignment */
    maxoff = ((*entryvec).n - 1) as OffsetNumber;
    /*
     * maxoff is promoted to int, converted to size_t for the product, and the
     * product is converted back to int by the assignment.
     */
    nbytes = ((maxoff as c_int + 1) as usize).wrapping_mul(size_of::<OffsetNumber>()) as c_int;
    /* the int is converted to Size, palloc's parameter */
    (*v).spl_left = palloc(nbytes as Size) as *mut OffsetNumber;
    (*v).spl_right = palloc(nbytes as Size) as *mut OffsetNumber;

    /*
     * Get count distribution of range classes.
     */
    memset(
        count_in_classes.as_mut_ptr() as *mut c_void,
        0,
        size_of::<[c_int; CLS_COUNT as usize]>(),
    );
    i = FirstOffsetNumber;
    while i <= maxoff {
        let range: *mut RangeType = DatumGetRangeTypeP((*ent.offset(i as isize)).key);

        /* the class is between 0 and CLS_EMPTY by construction */
        count_in_classes[get_gist_range_class(range) as usize] += 1;
        i = OffsetNumberNext(i);
    }

    /*
     * Count non-empty classes and find biggest class.
     */
    /* maxoff is promoted to int by the assignment */
    total_count = maxoff as c_int;
    j = 0;
    while j < CLS_COUNT {
        if count_in_classes[j as usize] > 0 {
            if count_in_classes[j as usize] > biggest_class_count {
                biggest_class_count = count_in_classes[j as usize];
                biggest_class = j;
            }
            non_empty_classes_count += 1;
        }
        j += 1;
    }

    Assert!(non_empty_classes_count > 0);

    if non_empty_classes_count == 1 {
        /* One non-empty class, so split inside class */
        if (biggest_class & !CLS_CONTAIN_EMPTY) == CLS_NORMAL {
            /* double sorting split for normal ranges */
            range_gist_double_sorting_split(typcache, entryvec, v);
        } else if (biggest_class & !CLS_CONTAIN_EMPTY) == CLS_LOWER_INF {
            /* upper bound sorting split for (-inf, x) ranges */
            range_gist_single_sorting_split(typcache, entryvec, v, true);
        } else if (biggest_class & !CLS_CONTAIN_EMPTY) == CLS_UPPER_INF {
            /* lower bound sorting split for (x, +inf) ranges */
            range_gist_single_sorting_split(typcache, entryvec, v, false);
        } else {
            /* trivial split for all (-inf, +inf) or all empty ranges */
            range_gist_fallback_split(typcache, entryvec, v);
        }
    } else {
        /*
         * Class based split.
         *
         * To which side of the split should each class go?  Initialize them
         * all to go to the left side.
         */
        /* zeroed by the memset below */
        let mut classes_groups: [SplitLR; CLS_COUNT as usize] = [0; CLS_COUNT as usize];

        memset(
            classes_groups.as_mut_ptr() as *mut c_void,
            0,
            size_of::<[SplitLR; CLS_COUNT as usize]>(),
        );

        if count_in_classes[CLS_NORMAL as usize] > 0 {
            /* separate normal ranges if any */
            classes_groups[CLS_NORMAL as usize] = SPLIT_RIGHT;
        } else {
            /*----------
             * Try to split classes in one of two ways:
             *	1) containing infinities - not containing infinities
             *	2) containing empty - not containing empty
             *
             * Select the way which balances the ranges between left and right
             * the best. If split in these ways is not possible, there are at
             * most 3 classes, so just separate biggest class.
             *----------
             */
            let infCount: c_int;
            let nonInfCount: c_int;
            let emptyCount: c_int;
            let nonEmptyCount: c_int;

            nonInfCount = count_in_classes[CLS_NORMAL as usize]
                + count_in_classes[CLS_CONTAIN_EMPTY as usize]
                + count_in_classes[CLS_EMPTY as usize];
            infCount = total_count - nonInfCount;

            nonEmptyCount = count_in_classes[CLS_NORMAL as usize]
                + count_in_classes[CLS_LOWER_INF as usize]
                + count_in_classes[CLS_UPPER_INF as usize]
                + count_in_classes[(CLS_LOWER_INF | CLS_UPPER_INF) as usize];
            emptyCount = total_count - nonEmptyCount;

            if infCount > 0
                && nonInfCount > 0
                && (abs(infCount - nonInfCount) <= abs(emptyCount - nonEmptyCount))
            {
                classes_groups[CLS_NORMAL as usize] = SPLIT_RIGHT;
                classes_groups[CLS_CONTAIN_EMPTY as usize] = SPLIT_RIGHT;
                classes_groups[CLS_EMPTY as usize] = SPLIT_RIGHT;
            } else if emptyCount > 0 && nonEmptyCount > 0 {
                classes_groups[CLS_NORMAL as usize] = SPLIT_RIGHT;
                classes_groups[CLS_LOWER_INF as usize] = SPLIT_RIGHT;
                classes_groups[CLS_UPPER_INF as usize] = SPLIT_RIGHT;
                classes_groups[(CLS_LOWER_INF | CLS_UPPER_INF) as usize] = SPLIT_RIGHT;
            } else {
                /*
                 * Either total_count == emptyCount or total_count ==
                 * infCount.
                 */
                /* biggest_class is a class number here, there being two classes or more */
                classes_groups[biggest_class as usize] = SPLIT_RIGHT;
            }
        }

        range_gist_class_split(typcache, entryvec, v, classes_groups.as_mut_ptr());
    }

    PointerGetDatum(v)
}

/* equality comparator for GiST */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn range_gist_same(fcinfo: FunctionCallInfo) -> Datum {
    let r1: *mut RangeType = PG_GETARG_RANGE_P(fcinfo, 0);
    let r2: *mut RangeType = PG_GETARG_RANGE_P(fcinfo, 1);
    let result: *mut bool = PG_GETARG_POINTER(fcinfo, 2) as *mut bool;

    /*
     * range_eq will ignore the RANGE_CONTAIN_EMPTY flag, so we have to check
     * that for ourselves.  More generally, if the entries have been properly
     * normalized, then unequal flags bytes must mean unequal ranges ... so
     * let's just test all the flag bits at once.
     */
    if range_get_flags(r1) != range_get_flags(r2) {
        *result = false;
    } else {
        let typcache: *mut TypeCacheEntry;

        typcache = range_get_typcache(fcinfo, RangeTypeGetOid(r1));

        *result = range_eq_internal(typcache, r1, r2);
    }

    PointerGetDatum(result)
}

/*
 *----------------------------------------------------------
 * STATIC FUNCTIONS
 *----------------------------------------------------------
 */

/*
 * Return the smallest range that contains r1 and r2
 *
 * This differs from regular range_union in two critical ways:
 * 1. It won't throw an error for non-adjacent r1 and r2, but just absorb
 * the intervening values into the result range.
 * 2. We track whether any empty range has been union'd into the result,
 * so that contained_by searches can be indexed.  Note that this means
 * that *all* unions formed within the GiST index must go through here.
 */
unsafe fn range_super_union(
    typcache: *mut TypeCacheEntry,
    mut r1: *mut RangeType,
    mut r2: *mut RangeType,
) -> *mut RangeType {
    let result: *mut RangeType;
    /* the bounds and flags are filled in by range_deserialize */
    let mut lower1 = MaybeUninit::<RangeBound>::uninit();
    let mut lower2 = MaybeUninit::<RangeBound>::uninit();
    let mut upper1 = MaybeUninit::<RangeBound>::uninit();
    let mut upper2 = MaybeUninit::<RangeBound>::uninit();
    let mut empty1: bool = false;
    let mut empty2: bool = false;
    let flags1: c_char;
    let flags2: c_char;
    let result_lower: *mut RangeBound;
    let result_upper: *mut RangeBound;

    range_deserialize(
        typcache,
        r1,
        lower1.as_mut_ptr(),
        upper1.as_mut_ptr(),
        &raw mut empty1,
    );
    range_deserialize(
        typcache,
        r2,
        lower2.as_mut_ptr(),
        upper2.as_mut_ptr(),
        &raw mut empty2,
    );
    flags1 = range_get_flags(r1);
    flags2 = range_get_flags(r2);

    /* the char flags are promoted to int for the & */
    if empty1 {
        /* We can return r2 as-is if it already is or contains empty */
        if (flags2 as c_int & (RANGE_EMPTY | RANGE_CONTAIN_EMPTY)) != 0 {
            return r2;
        }
        /* Else we'd better copy it (modify-in-place isn't safe) */
        r2 = rangeCopy(r2);
        range_set_contain_empty(r2);
        return r2;
    }
    if empty2 {
        /* We can return r1 as-is if it already is or contains empty */
        if (flags1 as c_int & (RANGE_EMPTY | RANGE_CONTAIN_EMPTY)) != 0 {
            return r1;
        }
        /* Else we'd better copy it (modify-in-place isn't safe) */
        r1 = rangeCopy(r1);
        range_set_contain_empty(r1);
        return r1;
    }

    if range_cmp_bounds(typcache, lower1.as_ptr(), lower2.as_ptr()) <= 0 {
        result_lower = lower1.as_mut_ptr();
    } else {
        result_lower = lower2.as_mut_ptr();
    }

    if range_cmp_bounds(typcache, upper1.as_ptr(), upper2.as_ptr()) >= 0 {
        result_upper = upper1.as_mut_ptr();
    } else {
        result_upper = upper2.as_mut_ptr();
    }

    /* optimization to avoid constructing a new range */
    if result_lower == lower1.as_mut_ptr()
        && result_upper == upper1.as_mut_ptr()
        && ((flags1 as c_int & RANGE_CONTAIN_EMPTY) != 0
            || (flags2 as c_int & RANGE_CONTAIN_EMPTY) == 0)
    {
        return r1;
    }
    if result_lower == lower2.as_mut_ptr()
        && result_upper == upper2.as_mut_ptr()
        && ((flags2 as c_int & RANGE_CONTAIN_EMPTY) != 0
            || (flags1 as c_int & RANGE_CONTAIN_EMPTY) == 0)
    {
        return r2;
    }

    result = make_range(typcache, result_lower, result_upper, false, null_mut());

    if (flags1 as c_int & RANGE_CONTAIN_EMPTY) != 0 || (flags2 as c_int & RANGE_CONTAIN_EMPTY) != 0
    {
        range_set_contain_empty(result);
    }

    result
}

unsafe fn multirange_union_range_equal(
    typcache: *mut TypeCacheEntry,
    r: *const RangeType,
    mr: *const MultirangeType,
) -> bool {
    /* the bounds and flag are filled in by range_deserialize and multirange_get_bounds */
    let mut lower1 = MaybeUninit::<RangeBound>::uninit();
    let mut upper1 = MaybeUninit::<RangeBound>::uninit();
    let mut lower2 = MaybeUninit::<RangeBound>::uninit();
    let mut upper2 = MaybeUninit::<RangeBound>::uninit();
    let mut tmp = MaybeUninit::<RangeBound>::uninit();
    let mut empty: bool = false;

    if RangeIsEmpty(r) || MultirangeIsEmpty(mr) {
        return RangeIsEmpty(r) && MultirangeIsEmpty(mr);
    }

    range_deserialize(
        typcache,
        r,
        lower1.as_mut_ptr(),
        upper1.as_mut_ptr(),
        &raw mut empty,
    );
    Assert!(!empty);
    multirange_get_bounds(typcache, mr, 0, lower2.as_mut_ptr(), tmp.as_mut_ptr());
    /* rangeCount is a uint32; the multirange is not empty here */
    multirange_get_bounds(
        typcache,
        mr,
        (*mr).rangeCount - 1,
        tmp.as_mut_ptr(),
        upper2.as_mut_ptr(),
    );

    range_cmp_bounds(typcache, lower1.as_ptr(), lower2.as_ptr()) == 0
        && range_cmp_bounds(typcache, upper1.as_ptr(), upper2.as_ptr()) == 0
}

/*
 * GiST consistent test on an index internal page with range query
 */
unsafe fn range_gist_consistent_int_range(
    typcache: *mut TypeCacheEntry,
    strategy: StrategyNumber,
    key: *const RangeType,
    query: *const RangeType,
) -> bool {
    pg_func!(range_gist_consistent_int_range);
    /* strategy is promoted to int for the switch */
    match strategy as c_int {
        RANGESTRAT_BEFORE => {
            if RangeIsEmpty(key) || RangeIsEmpty(query) {
                return false;
            }
            !range_overright_internal(typcache, key, query)
        }
        RANGESTRAT_OVERLEFT => {
            if RangeIsEmpty(key) || RangeIsEmpty(query) {
                return false;
            }
            !range_after_internal(typcache, key, query)
        }
        RANGESTRAT_OVERLAPS => range_overlaps_internal(typcache, key, query),
        RANGESTRAT_OVERRIGHT => {
            if RangeIsEmpty(key) || RangeIsEmpty(query) {
                return false;
            }
            !range_before_internal(typcache, key, query)
        }
        RANGESTRAT_AFTER => {
            if RangeIsEmpty(key) || RangeIsEmpty(query) {
                return false;
            }
            !range_overleft_internal(typcache, key, query)
        }
        RANGESTRAT_ADJACENT => {
            if RangeIsEmpty(key) || RangeIsEmpty(query) {
                return false;
            }
            if range_adjacent_internal(typcache, key, query) {
                return true;
            }
            range_overlaps_internal(typcache, key, query)
        }
        RANGESTRAT_CONTAINS => range_contains_internal(typcache, key, query),
        RANGESTRAT_CONTAINED_BY => {
            /*
             * Empty ranges are contained by anything, so if key is or
             * contains any empty ranges, we must descend into it.  Otherwise,
             * descend only if key overlaps the query.
             */
            if RangeIsOrContainsEmpty(key) {
                return true;
            }
            range_overlaps_internal(typcache, key, query)
        }
        RANGESTRAT_EQ => {
            /*
             * If query is empty, descend only if the key is or contains any
             * empty ranges.  Otherwise, descend if key contains query.
             */
            if RangeIsEmpty(query) {
                return RangeIsOrContainsEmpty(key);
            }
            range_contains_internal(typcache, key, query)
        }
        _ => {
            elog!(ERROR, "unrecognized range strategy: %d", strategy as c_int);
            /* return false;		-- keep compiler quiet */
        }
    }
}

/*
 * GiST consistent test on an index internal page with multirange query
 */
unsafe fn range_gist_consistent_int_multirange(
    typcache: *mut TypeCacheEntry,
    strategy: StrategyNumber,
    key: *const RangeType,
    query: *const MultirangeType,
) -> bool {
    pg_func!(range_gist_consistent_int_multirange);
    /* strategy is promoted to int for the switch */
    match strategy as c_int {
        RANGESTRAT_BEFORE => {
            if RangeIsEmpty(key) || MultirangeIsEmpty(query) {
                return false;
            }
            !range_overright_multirange_internal(typcache, key, query)
        }
        RANGESTRAT_OVERLEFT => {
            if RangeIsEmpty(key) || MultirangeIsEmpty(query) {
                return false;
            }
            !range_after_multirange_internal(typcache, key, query)
        }
        RANGESTRAT_OVERLAPS => range_overlaps_multirange_internal(typcache, key, query),
        RANGESTRAT_OVERRIGHT => {
            if RangeIsEmpty(key) || MultirangeIsEmpty(query) {
                return false;
            }
            !range_before_multirange_internal(typcache, key, query)
        }
        RANGESTRAT_AFTER => {
            if RangeIsEmpty(key) || MultirangeIsEmpty(query) {
                return false;
            }
            !range_overleft_multirange_internal(typcache, key, query)
        }
        RANGESTRAT_ADJACENT => {
            if RangeIsEmpty(key) || MultirangeIsEmpty(query) {
                return false;
            }
            if range_adjacent_multirange_internal(typcache, key, query) {
                return true;
            }
            range_overlaps_multirange_internal(typcache, key, query)
        }
        RANGESTRAT_CONTAINS => range_contains_multirange_internal(typcache, key, query),
        RANGESTRAT_CONTAINED_BY => {
            /*
             * Empty ranges are contained by anything, so if key is or
             * contains any empty ranges, we must descend into it.  Otherwise,
             * descend only if key overlaps the query.
             */
            if RangeIsOrContainsEmpty(key) {
                return true;
            }
            range_overlaps_multirange_internal(typcache, key, query)
        }
        RANGESTRAT_EQ => {
            /*
             * If query is empty, descend only if the key is or contains any
             * empty ranges.  Otherwise, descend if key contains query.
             */
            if MultirangeIsEmpty(query) {
                return RangeIsOrContainsEmpty(key);
            }
            range_contains_multirange_internal(typcache, key, query)
        }
        _ => {
            elog!(ERROR, "unrecognized range strategy: %d", strategy as c_int);
            /* return false;		-- keep compiler quiet */
        }
    }
}

/*
 * GiST consistent test on an index internal page with element query
 */
unsafe fn range_gist_consistent_int_element(
    typcache: *mut TypeCacheEntry,
    strategy: StrategyNumber,
    key: *const RangeType,
    query: Datum,
) -> bool {
    pg_func!(range_gist_consistent_int_element);
    /* strategy is promoted to int for the switch */
    match strategy as c_int {
        RANGESTRAT_CONTAINS_ELEM => range_contains_elem_internal(typcache, key, query),
        _ => {
            elog!(ERROR, "unrecognized range strategy: %d", strategy as c_int);
            /* return false;		-- keep compiler quiet */
        }
    }
}

/*
 * GiST consistent test on an index leaf page with range query
 */
unsafe fn range_gist_consistent_leaf_range(
    typcache: *mut TypeCacheEntry,
    strategy: StrategyNumber,
    key: *const RangeType,
    query: *const RangeType,
) -> bool {
    pg_func!(range_gist_consistent_leaf_range);
    /* strategy is promoted to int for the switch */
    match strategy as c_int {
        RANGESTRAT_BEFORE => range_before_internal(typcache, key, query),
        RANGESTRAT_OVERLEFT => range_overleft_internal(typcache, key, query),
        RANGESTRAT_OVERLAPS => range_overlaps_internal(typcache, key, query),
        RANGESTRAT_OVERRIGHT => range_overright_internal(typcache, key, query),
        RANGESTRAT_AFTER => range_after_internal(typcache, key, query),
        RANGESTRAT_ADJACENT => range_adjacent_internal(typcache, key, query),
        RANGESTRAT_CONTAINS => range_contains_internal(typcache, key, query),
        RANGESTRAT_CONTAINED_BY => range_contained_by_internal(typcache, key, query),
        RANGESTRAT_EQ => range_eq_internal(typcache, key, query),
        _ => {
            elog!(ERROR, "unrecognized range strategy: %d", strategy as c_int);
            /* return false;		-- keep compiler quiet */
        }
    }
}

/*
 * GiST consistent test on an index leaf page with multirange query
 */
unsafe fn range_gist_consistent_leaf_multirange(
    typcache: *mut TypeCacheEntry,
    strategy: StrategyNumber,
    key: *const RangeType,
    query: *const MultirangeType,
) -> bool {
    pg_func!(range_gist_consistent_leaf_multirange);
    /* strategy is promoted to int for the switch */
    match strategy as c_int {
        RANGESTRAT_BEFORE => range_before_multirange_internal(typcache, key, query),
        RANGESTRAT_OVERLEFT => range_overleft_multirange_internal(typcache, key, query),
        RANGESTRAT_OVERLAPS => range_overlaps_multirange_internal(typcache, key, query),
        RANGESTRAT_OVERRIGHT => range_overright_multirange_internal(typcache, key, query),
        RANGESTRAT_AFTER => range_after_multirange_internal(typcache, key, query),
        RANGESTRAT_ADJACENT => range_adjacent_multirange_internal(typcache, key, query),
        RANGESTRAT_CONTAINS => range_contains_multirange_internal(typcache, key, query),
        RANGESTRAT_CONTAINED_BY => multirange_contains_range_internal(typcache, query, key),
        RANGESTRAT_EQ => multirange_union_range_equal(typcache, key, query),
        _ => {
            elog!(ERROR, "unrecognized range strategy: %d", strategy as c_int);
            /* return false;		-- keep compiler quiet */
        }
    }
}

/*
 * GiST consistent test on an index leaf page with element query
 */
unsafe fn range_gist_consistent_leaf_element(
    typcache: *mut TypeCacheEntry,
    strategy: StrategyNumber,
    key: *const RangeType,
    query: Datum,
) -> bool {
    pg_func!(range_gist_consistent_leaf_element);
    /* strategy is promoted to int for the switch */
    match strategy as c_int {
        RANGESTRAT_CONTAINS_ELEM => range_contains_elem_internal(typcache, key, query),
        _ => {
            elog!(ERROR, "unrecognized range strategy: %d", strategy as c_int);
            /* return false;		-- keep compiler quiet */
        }
    }
}

/*
 * Trivial split: half of entries will be placed on one page
 * and the other half on the other page.
 */
unsafe fn range_gist_fallback_split(
    typcache: *mut TypeCacheEntry,
    entryvec: *mut GistEntryVector,
    v: *mut GIST_SPLITVEC,
) {
    /* entryvec->vector, written ent[...] below */
    let ent: *mut GISTENTRY = (&raw mut (*entryvec).vector).cast::<GISTENTRY>();
    let mut left_range: *mut RangeType = null_mut();
    let mut right_range: *mut RangeType = null_mut();
    let mut i: OffsetNumber;
    let maxoff: OffsetNumber;
    let split_idx: OffsetNumber;

    /* the int is converted to OffsetNumber by the assignment */
    maxoff = ((*entryvec).n - 1) as OffsetNumber;
    /* Split entries before this to left page, after to right: */
    /* computed in int, converted to OffsetNumber by the assignment */
    split_idx = ((maxoff as c_int - FirstOffsetNumber as c_int) / 2 + FirstOffsetNumber as c_int)
        as OffsetNumber;

    (*v).spl_nleft = 0;
    (*v).spl_nright = 0;
    i = FirstOffsetNumber;
    while i <= maxoff {
        let range: *mut RangeType = DatumGetRangeTypeP((*ent.offset(i as isize)).key);

        if i < split_idx {
            /* PLACE_LEFT(range, i); */
            if (*v).spl_nleft > 0 {
                left_range = range_super_union(typcache, left_range, range);
            } else {
                left_range = range;
            }
            *(*v).spl_left.offset((*v).spl_nleft as isize) = i;
            (*v).spl_nleft += 1;
        } else {
            /* PLACE_RIGHT(range, i); */
            if (*v).spl_nright > 0 {
                right_range = range_super_union(typcache, right_range, range);
            } else {
                right_range = range;
            }
            *(*v).spl_right.offset((*v).spl_nright as isize) = i;
            (*v).spl_nright += 1;
        }
        i += 1;
    }

    (*v).spl_ldatum = RangeTypePGetDatum(left_range);
    (*v).spl_rdatum = RangeTypePGetDatum(right_range);
}

/*
 * Split based on classes of ranges.
 *
 * See get_gist_range_class for class definitions.
 * classes_groups is an array of length CLS_COUNT indicating the side of the
 * split to which each class should go.
 */
unsafe fn range_gist_class_split(
    typcache: *mut TypeCacheEntry,
    entryvec: *mut GistEntryVector,
    v: *mut GIST_SPLITVEC,
    classes_groups: *mut SplitLR,
) {
    /* entryvec->vector, written ent[...] below */
    let ent: *mut GISTENTRY = (&raw mut (*entryvec).vector).cast::<GISTENTRY>();
    let mut left_range: *mut RangeType = null_mut();
    let mut right_range: *mut RangeType = null_mut();
    let mut i: OffsetNumber;
    let maxoff: OffsetNumber;

    /* the int is converted to OffsetNumber by the assignment */
    maxoff = ((*entryvec).n - 1) as OffsetNumber;

    (*v).spl_nleft = 0;
    (*v).spl_nright = 0;
    i = FirstOffsetNumber;
    while i <= maxoff {
        let range: *mut RangeType = DatumGetRangeTypeP((*ent.offset(i as isize)).key);
        let class: c_int;

        /* Get class of range */
        class = get_gist_range_class(range);

        /* Place range to appropriate page */
        if *classes_groups.offset(class as isize) == SPLIT_LEFT {
            /* PLACE_LEFT(range, i); */
            if (*v).spl_nleft > 0 {
                left_range = range_super_union(typcache, left_range, range);
            } else {
                left_range = range;
            }
            *(*v).spl_left.offset((*v).spl_nleft as isize) = i;
            (*v).spl_nleft += 1;
        } else {
            Assert!(*classes_groups.offset(class as isize) == SPLIT_RIGHT);
            /* PLACE_RIGHT(range, i); */
            if (*v).spl_nright > 0 {
                right_range = range_super_union(typcache, right_range, range);
            } else {
                right_range = range;
            }
            *(*v).spl_right.offset((*v).spl_nright as isize) = i;
            (*v).spl_nright += 1;
        }
        i = OffsetNumberNext(i);
    }

    (*v).spl_ldatum = RangeTypePGetDatum(left_range);
    (*v).spl_rdatum = RangeTypePGetDatum(right_range);
}

/*
 * Sorting based split. First half of entries according to the sort will be
 * placed to one page, and second half of entries will be placed to other
 * page. use_upper_bound parameter indicates whether to use upper or lower
 * bound for sorting.
 */
unsafe fn range_gist_single_sorting_split(
    typcache: *mut TypeCacheEntry,
    entryvec: *mut GistEntryVector,
    v: *mut GIST_SPLITVEC,
    use_upper_bound: bool,
) {
    /* entryvec->vector, written ent[...] below */
    let ent: *mut GISTENTRY = (&raw mut (*entryvec).vector).cast::<GISTENTRY>();
    let sortItems: *mut SingleBoundSortItem;
    let mut left_range: *mut RangeType = null_mut();
    let mut right_range: *mut RangeType = null_mut();
    let mut i: OffsetNumber;
    let maxoff: OffsetNumber;
    let split_idx: OffsetNumber;

    /* the int is converted to OffsetNumber by the assignment */
    maxoff = ((*entryvec).n - 1) as OffsetNumber;

    /* maxoff is converted to Size by palloc_mul() */
    sortItems = palloc_array::<SingleBoundSortItem>(maxoff as Size);

    /*
     * Prepare auxiliary array and sort the values.
     */
    i = FirstOffsetNumber;
    while i <= maxoff {
        let range: *mut RangeType = DatumGetRangeTypeP((*ent.offset(i as isize)).key);
        /* filled in by range_deserialize */
        let mut bound2 = MaybeUninit::<RangeBound>::uninit();
        let mut empty: bool = false;

        /* i is promoted to int for the subtraction and the assignment */
        (*sortItems.offset((i as c_int - 1) as isize)).index = i as c_int;
        /* Put appropriate bound into array */
        if use_upper_bound {
            range_deserialize(
                typcache,
                range,
                bound2.as_mut_ptr(),
                &raw mut (*sortItems.offset((i as c_int - 1) as isize)).bound,
                &raw mut empty,
            );
        } else {
            range_deserialize(
                typcache,
                range,
                &raw mut (*sortItems.offset((i as c_int - 1) as isize)).bound,
                bound2.as_mut_ptr(),
                &raw mut empty,
            );
        }
        Assert!(!empty);
        i = OffsetNumberNext(i);
    }

    /* maxoff is converted to size_t */
    qsort_arg(
        sortItems as *mut c_void,
        maxoff as usize,
        size_of::<SingleBoundSortItem>(),
        Some(single_bound_cmp),
        typcache as *mut c_void,
    );

    /* computed in int, converted to OffsetNumber by the assignment */
    split_idx = (maxoff as c_int / 2) as OffsetNumber;

    (*v).spl_nleft = 0;
    (*v).spl_nright = 0;

    i = 0;
    while i < maxoff {
        let idx: c_int = (*sortItems.offset(i as isize)).index;
        let range: *mut RangeType = DatumGetRangeTypeP((*ent.offset(idx as isize)).key);

        /* the int idx is converted to OffsetNumber by the assignments */
        if i < split_idx {
            /* PLACE_LEFT(range, idx); */
            if (*v).spl_nleft > 0 {
                left_range = range_super_union(typcache, left_range, range);
            } else {
                left_range = range;
            }
            *(*v).spl_left.offset((*v).spl_nleft as isize) = idx as OffsetNumber;
            (*v).spl_nleft += 1;
        } else {
            /* PLACE_RIGHT(range, idx); */
            if (*v).spl_nright > 0 {
                right_range = range_super_union(typcache, right_range, range);
            } else {
                right_range = range;
            }
            *(*v).spl_right.offset((*v).spl_nright as isize) = idx as OffsetNumber;
            (*v).spl_nright += 1;
        }
        i += 1;
    }

    (*v).spl_ldatum = RangeTypePGetDatum(left_range);
    (*v).spl_rdatum = RangeTypePGetDatum(right_range);
}

/*
 * Double sorting split algorithm.
 *
 * The algorithm considers dividing ranges into two groups. The first (left)
 * group contains general left bound. The second (right) group contains
 * general right bound. The challenge is to find upper bound of left group
 * and lower bound of right group so that overlap of groups is minimal and
 * ratio of distribution is acceptable. Algorithm finds for each lower bound of
 * right group minimal upper bound of left group, and for each upper bound of
 * left group maximal lower bound of right group. For each found pair
 * range_gist_consider_split considers replacement of currently selected
 * split with the new one.
 *
 * After that, all the entries are divided into three groups:
 * 1) Entries which should be placed to the left group
 * 2) Entries which should be placed to the right group
 * 3) "Common entries" which can be placed to either group without affecting
 *	  amount of overlap.
 *
 * The common ranges are distributed by difference of distance from lower
 * bound of common range to lower bound of right group and distance from upper
 * bound of common range to upper bound of left group.
 *
 * For details see:
 * "A new double sorting-based node splitting algorithm for R-tree",
 * A. Korotkov
 * http://syrcose.ispras.ru/2011/files/SYRCoSE2011_Proceedings.pdf#page=36
 */
unsafe fn range_gist_double_sorting_split(
    typcache: *mut TypeCacheEntry,
    entryvec: *mut GistEntryVector,
    v: *mut GIST_SPLITVEC,
) {
    /* entryvec->vector, written ent[...] below */
    let ent: *mut GISTENTRY = (&raw mut (*entryvec).vector).cast::<GISTENTRY>();
    /* zeroed by the memset below */
    let mut context = MaybeUninit::<ConsiderSplitContext>::uninit();
    let mut i: OffsetNumber;
    let maxoff: OffsetNumber;
    let mut left_range: *mut RangeType = null_mut();
    let mut right_range: *mut RangeType = null_mut();
    let mut common_entries_count: c_int;
    let by_lower: *mut NonEmptyRange;
    let by_upper: *mut NonEmptyRange;
    let common_entries: *mut CommonEntry;
    let nentries: c_int;
    let mut i1: c_int;
    let mut i2: c_int;
    let mut right_lower: *mut RangeBound;
    let mut left_upper: *mut RangeBound;

    memset(
        context.as_mut_ptr() as *mut c_void,
        0,
        size_of::<ConsiderSplitContext>(),
    );
    let context: *mut ConsiderSplitContext = context.as_mut_ptr();
    (*context).typcache = typcache;
    (*context).has_subtype_diff = OidIsValid((*typcache).rng_subdiff_finfo.fn_oid);

    /* the int is converted to OffsetNumber by the assignment */
    maxoff = ((*entryvec).n - 1) as OffsetNumber;
    /* computed in int */
    (*context).entries_count = maxoff as c_int - FirstOffsetNumber as c_int + 1;
    nentries = (*context).entries_count;
    (*context).first = true;

    /* Allocate arrays for sorted range bounds */
    /* nentries is converted to Size by palloc_mul() */
    by_lower = palloc_array::<NonEmptyRange>(nentries as Size);
    by_upper = palloc_array::<NonEmptyRange>(nentries as Size);

    /* Fill arrays of bounds */
    i = FirstOffsetNumber;
    while i <= maxoff {
        let range: *mut RangeType = DatumGetRangeTypeP((*ent.offset(i as isize)).key);
        /* filled in by range_deserialize */
        let mut empty: bool = false;

        /* i is promoted to int for the subtraction */
        range_deserialize(
            typcache,
            range,
            &raw mut (*by_lower.offset((i as c_int - FirstOffsetNumber as c_int) as isize)).lower,
            &raw mut (*by_lower.offset((i as c_int - FirstOffsetNumber as c_int) as isize)).upper,
            &raw mut empty,
        );
        Assert!(!empty);
        i = OffsetNumberNext(i);
    }

    /*
     * Make two arrays of range bounds: one sorted by lower bound and another
     * sorted by upper bound.
     */
    /* nentries is converted to size_t for the product and for qsort_arg() */
    memcpy(
        by_upper as *mut c_void,
        by_lower as *const c_void,
        (nentries as usize).wrapping_mul(size_of::<NonEmptyRange>()),
    );
    qsort_arg(
        by_lower as *mut c_void,
        nentries as usize,
        size_of::<NonEmptyRange>(),
        Some(interval_cmp_lower),
        typcache as *mut c_void,
    );
    qsort_arg(
        by_upper as *mut c_void,
        nentries as usize,
        size_of::<NonEmptyRange>(),
        Some(interval_cmp_upper),
        typcache as *mut c_void,
    );

    /*----------
     * The goal is to form a left and right range, so that every entry
     * range is contained by either left or right interval (or both).
     *
     * For example, with the ranges (0,1), (1,3), (2,3), (2,4):
     *
     * 0 1 2 3 4
     * +-+
     *	 +---+
     *	   +-+
     *	   +---+
     *
     * The left and right ranges are of the form (0,a) and (b,4).
     * We first consider splits where b is the lower bound of an entry.
     * We iterate through all entries, and for each b, calculate the
     * smallest possible a. Then we consider splits where a is the
     * upper bound of an entry, and for each a, calculate the greatest
     * possible b.
     *
     * In the above example, the first loop would consider splits:
     * b=0: (0,1)-(0,4)
     * b=1: (0,1)-(1,4)
     * b=2: (0,3)-(2,4)
     *
     * And the second loop:
     * a=1: (0,1)-(1,4)
     * a=3: (0,3)-(2,4)
     * a=4: (0,4)-(2,4)
     *----------
     */

    /*
     * Iterate over lower bound of right group, finding smallest possible
     * upper bound of left group.
     */
    i1 = 0;
    i2 = 0;
    right_lower = &raw mut (*by_lower.offset(i1 as isize)).lower;
    left_upper = &raw mut (*by_upper.offset(i2 as isize)).lower;
    loop {
        /*
         * Find next lower bound of right group.
         */
        while i1 < nentries
            && range_cmp_bounds(
                typcache,
                right_lower,
                &raw const (*by_lower.offset(i1 as isize)).lower,
            ) == 0
        {
            if range_cmp_bounds(
                typcache,
                &raw const (*by_lower.offset(i1 as isize)).upper,
                left_upper,
            ) > 0
            {
                left_upper = &raw mut (*by_lower.offset(i1 as isize)).upper;
            }
            i1 += 1;
        }
        if i1 >= nentries {
            break;
        }
        right_lower = &raw mut (*by_lower.offset(i1 as isize)).lower;

        /*
         * Find count of ranges which anyway should be placed to the left
         * group.
         */
        while i2 < nentries
            && range_cmp_bounds(
                typcache,
                &raw const (*by_upper.offset(i2 as isize)).upper,
                left_upper,
            ) <= 0
        {
            i2 += 1;
        }

        /*
         * Consider found split to see if it's better than what we had.
         */
        range_gist_consider_split(context, right_lower, i1, left_upper, i2);
    }

    /*
     * Iterate over upper bound of left group finding greatest possible lower
     * bound of right group.
     */
    i1 = nentries - 1;
    i2 = nentries - 1;
    right_lower = &raw mut (*by_lower.offset(i1 as isize)).upper;
    left_upper = &raw mut (*by_upper.offset(i2 as isize)).upper;
    loop {
        /*
         * Find next upper bound of left group.
         */
        while i2 >= 0
            && range_cmp_bounds(
                typcache,
                left_upper,
                &raw const (*by_upper.offset(i2 as isize)).upper,
            ) == 0
        {
            if range_cmp_bounds(
                typcache,
                &raw const (*by_upper.offset(i2 as isize)).lower,
                right_lower,
            ) < 0
            {
                right_lower = &raw mut (*by_upper.offset(i2 as isize)).lower;
            }
            i2 -= 1;
        }
        if i2 < 0 {
            break;
        }
        left_upper = &raw mut (*by_upper.offset(i2 as isize)).upper;

        /*
         * Find count of intervals which anyway should be placed to the right
         * group.
         */
        while i1 >= 0
            && range_cmp_bounds(
                typcache,
                &raw const (*by_lower.offset(i1 as isize)).lower,
                right_lower,
            ) >= 0
        {
            i1 -= 1;
        }

        /*
         * Consider found split to see if it's better than what we had.
         */
        range_gist_consider_split(context, right_lower, i1 + 1, left_upper, i2 + 1);
    }

    /*
     * If we failed to find any acceptable splits, use trivial split.
     */
    if (*context).first {
        range_gist_fallback_split(typcache, entryvec, v);
        return;
    }

    /*
     * Ok, we have now selected bounds of the groups. Now we have to
     * distribute entries themselves. At first we distribute entries which can
     * be placed unambiguously and collect "common entries" to array.
     */

    /* Allocate vectors for results */
    /* nentries is converted to Size by palloc_mul() */
    (*v).spl_left = palloc_array::<OffsetNumber>(nentries as Size);
    (*v).spl_right = palloc_array::<OffsetNumber>(nentries as Size);
    (*v).spl_nleft = 0;
    (*v).spl_nright = 0;

    /*
     * Allocate an array for "common entries" - entries which can be placed to
     * either group without affecting overlap along selected axis.
     */
    common_entries_count = 0;
    common_entries = palloc_array::<CommonEntry>(nentries as Size);

    /*
     * Distribute entries which can be distributed unambiguously, and collect
     * common entries.
     */
    i = FirstOffsetNumber;
    while i <= maxoff {
        let range: *mut RangeType;
        /* filled in by range_deserialize */
        let mut lower = MaybeUninit::<RangeBound>::uninit();
        let mut upper = MaybeUninit::<RangeBound>::uninit();
        let mut empty: bool = false;

        /*
         * Get upper and lower bounds along selected axis.
         */
        range = DatumGetRangeTypeP((*ent.offset(i as isize)).key);

        range_deserialize(
            typcache,
            range,
            lower.as_mut_ptr(),
            upper.as_mut_ptr(),
            &raw mut empty,
        );

        if range_cmp_bounds(typcache, upper.as_ptr(), (*context).left_upper) <= 0 {
            /* Fits in the left group */
            if range_cmp_bounds(typcache, lower.as_ptr(), (*context).right_lower) >= 0 {
                /* Fits also in the right group, so "common entry" */
                /* i is promoted to int by the assignment */
                (*common_entries.offset(common_entries_count as isize)).index = i as c_int;
                if (*context).has_subtype_diff {
                    /*
                     * delta = (lower - context.right_lower) -
                     * (context.left_upper - upper)
                     */
                    (*common_entries.offset(common_entries_count as isize)).delta =
                        call_subtype_diff(
                            typcache,
                            (*lower.as_ptr()).val,
                            (*(*context).right_lower).val,
                        ) - call_subtype_diff(
                            typcache,
                            (*(*context).left_upper).val,
                            (*upper.as_ptr()).val,
                        );
                } else {
                    /* Without subtype_diff, take all deltas as zero */
                    /* the int 0 is converted to double by the assignment */
                    (*common_entries.offset(common_entries_count as isize)).delta = 0_f64;
                }
                common_entries_count += 1;
            } else {
                /* Doesn't fit to the right group, so join to the left group */
                /* PLACE_LEFT(range, i); */
                if (*v).spl_nleft > 0 {
                    left_range = range_super_union(typcache, left_range, range);
                } else {
                    left_range = range;
                }
                *(*v).spl_left.offset((*v).spl_nleft as isize) = i;
                (*v).spl_nleft += 1;
            }
        } else {
            /*
             * Each entry should fit on either left or right group. Since this
             * entry didn't fit in the left group, it better fit in the right
             * group.
             */
            Assert!(range_cmp_bounds(typcache, lower.as_ptr(), (*context).right_lower) >= 0);
            /* PLACE_RIGHT(range, i); */
            if (*v).spl_nright > 0 {
                right_range = range_super_union(typcache, right_range, range);
            } else {
                right_range = range;
            }
            *(*v).spl_right.offset((*v).spl_nright as isize) = i;
            (*v).spl_nright += 1;
        }
        i = OffsetNumberNext(i);
    }

    /*
     * Distribute "common entries", if any.
     */
    if common_entries_count > 0 {
        /*
         * Sort "common entries" by calculated deltas in order to distribute
         * the most ambiguous entries first.
         */
        /* common_entries_count is converted to size_t */
        qsort(
            common_entries,
            common_entries_count as usize,
            size_of::<CommonEntry>(),
            common_entry_cmp,
        );

        /*
         * Distribute "common entries" between groups according to sorting.
         */
        /* i is promoted to int for the comparisons */
        i = 0;
        while (i as c_int) < common_entries_count {
            let range: *mut RangeType;
            let idx: c_int = (*common_entries.offset(i as isize)).index;

            range = DatumGetRangeTypeP((*ent.offset(idx as isize)).key);

            /*
             * Check if we have to place this entry in either group to achieve
             * LIMIT_RATIO.
             */
            /* the int idx is converted to OffsetNumber by the assignments */
            if (i as c_int) < (*context).common_left {
                /* PLACE_LEFT(range, idx); */
                if (*v).spl_nleft > 0 {
                    left_range = range_super_union(typcache, left_range, range);
                } else {
                    left_range = range;
                }
                *(*v).spl_left.offset((*v).spl_nleft as isize) = idx as OffsetNumber;
                (*v).spl_nleft += 1;
            } else {
                /* PLACE_RIGHT(range, idx); */
                if (*v).spl_nright > 0 {
                    right_range = range_super_union(typcache, right_range, range);
                } else {
                    right_range = range;
                }
                *(*v).spl_right.offset((*v).spl_nright as isize) = idx as OffsetNumber;
                (*v).spl_nright += 1;
            }
            i += 1;
        }
    }

    (*v).spl_ldatum = PointerGetDatum(left_range);
    (*v).spl_rdatum = PointerGetDatum(right_range);
}

/*
 * Consider replacement of currently selected split with a better one
 * during range_gist_double_sorting_split.
 */
unsafe fn range_gist_consider_split(
    context: *mut ConsiderSplitContext,
    right_lower: *mut RangeBound,
    min_left_count: c_int,
    left_upper: *mut RangeBound,
    max_left_count: c_int,
) {
    let left_count: c_int;
    let right_count: c_int;
    let ratio: float4;
    let overlap: float4;

    /*
     * Calculate entries distribution ratio assuming most uniform distribution
     * of common entries.
     */
    if min_left_count >= ((*context).entries_count + 1) / 2 {
        left_count = min_left_count;
    } else if max_left_count <= (*context).entries_count / 2 {
        left_count = max_left_count;
    } else {
        left_count = (*context).entries_count / 2;
    }
    right_count = (*context).entries_count - left_count;

    /*
     * Ratio of split: quotient between size of smaller group and total
     * entries count.  This is necessarily 0.5 or less; if it's less than
     * LIMIT_RATIO then we will never accept the new split.
     */
    /* Min(left_count, right_count): both are ints */
    ratio = (if left_count < right_count {
        left_count
    } else {
        right_count
    }) as float4
        / ((*context).entries_count as float4);

    /* ratio is promoted to double for the comparison */
    if ratio as f64 > LIMIT_RATIO {
        let mut selectthis: bool = false;

        /*
         * The ratio is acceptable, so compare current split with previously
         * selected one. We search for minimal overlap (allowing negative
         * values) and minimal ratio secondarily.  If subtype_diff is
         * available, it's used for overlap measure.  Without subtype_diff we
         * use number of "common entries" as an overlap measure.
         */
        if (*context).has_subtype_diff {
            /* the double is converted to float4 by the assignment */
            overlap = call_subtype_diff((*context).typcache, (*left_upper).val, (*right_lower).val)
                as float4;
        } else {
            /* the int is converted to float4 by the assignment */
            overlap = (max_left_count - min_left_count) as float4;
        }

        /* If there is no previous selection, select this split */
        if (*context).first {
            selectthis = true;
        } else {
            /*
             * Choose the new split if it has a smaller overlap, or same
             * overlap but better ratio.
             */
            if overlap < (*context).overlap
                || (overlap == (*context).overlap && ratio > (*context).ratio)
            {
                selectthis = true;
            }
        }

        if selectthis {
            /* save information about selected split */
            (*context).first = false;
            (*context).ratio = ratio;
            (*context).overlap = overlap;
            (*context).right_lower = right_lower;
            (*context).left_upper = left_upper;
            (*context).common_left = max_left_count - left_count;
            (*context).common_right = left_count - min_left_count;
        }
    }
}

/*
 * Find class number for range.
 *
 * The class number is a valid combination of the properties of the
 * range.  Note: the highest possible number is 8, because CLS_EMPTY
 * can't be combined with anything else.
 */
unsafe fn get_gist_range_class(range: *mut RangeType) -> c_int {
    let mut classNumber: c_int;
    let flags: c_char;

    flags = range_get_flags(range);
    /* the char flags are promoted to int for the & */
    if (flags as c_int & RANGE_EMPTY) != 0 {
        classNumber = CLS_EMPTY;
    } else {
        classNumber = 0;
        if (flags as c_int & RANGE_LB_INF) != 0 {
            classNumber |= CLS_LOWER_INF;
        }
        if (flags as c_int & RANGE_UB_INF) != 0 {
            classNumber |= CLS_UPPER_INF;
        }
        if (flags as c_int & RANGE_CONTAIN_EMPTY) != 0 {
            classNumber |= CLS_CONTAIN_EMPTY;
        }
    }
    classNumber
}

/*
 * Comparison function for range_gist_single_sorting_split.
 *
 * Static in the C, but passed to qsort_arg() as a C function pointer, so it
 * has the C ABI.
 */
unsafe extern "C" fn single_bound_cmp(
    a: *const c_void,
    b: *const c_void,
    arg: *mut c_void,
) -> c_int {
    let i1: *const SingleBoundSortItem = a as *const SingleBoundSortItem;
    let i2: *const SingleBoundSortItem = b as *const SingleBoundSortItem;
    let typcache: *mut TypeCacheEntry = arg as *mut TypeCacheEntry;

    range_cmp_bounds(typcache, &raw const (*i1).bound, &raw const (*i2).bound)
}

/*
 * Compare NonEmptyRanges by lower bound.
 *
 * Static in the C, but passed to qsort_arg() as a C function pointer, so it
 * has the C ABI.
 */
unsafe extern "C" fn interval_cmp_lower(
    a: *const c_void,
    b: *const c_void,
    arg: *mut c_void,
) -> c_int {
    let i1: *const NonEmptyRange = a as *const NonEmptyRange;
    let i2: *const NonEmptyRange = b as *const NonEmptyRange;
    let typcache: *mut TypeCacheEntry = arg as *mut TypeCacheEntry;

    range_cmp_bounds(typcache, &raw const (*i1).lower, &raw const (*i2).lower)
}

/*
 * Compare NonEmptyRanges by upper bound.
 *
 * Static in the C, but passed to qsort_arg() as a C function pointer, so it
 * has the C ABI.
 */
unsafe extern "C" fn interval_cmp_upper(
    a: *const c_void,
    b: *const c_void,
    arg: *mut c_void,
) -> c_int {
    let i1: *const NonEmptyRange = a as *const NonEmptyRange;
    let i2: *const NonEmptyRange = b as *const NonEmptyRange;
    let typcache: *mut TypeCacheEntry = arg as *mut TypeCacheEntry;

    range_cmp_bounds(typcache, &raw const (*i1).upper, &raw const (*i2).upper)
}

/*
 * Compare CommonEntrys by their deltas.
 *
 * Static in the C, but passed to qsort() as a C function pointer, so it has
 * the C ABI.
 */
unsafe extern "C" fn common_entry_cmp(i1: *const c_void, i2: *const c_void) -> c_int {
    let delta1: f64 = (*(i1 as *const CommonEntry)).delta;
    let delta2: f64 = (*(i2 as *const CommonEntry)).delta;

    if delta1 < delta2 {
        -1
    } else if delta1 > delta2 {
        1
    } else {
        0
    }
}

/*
 * Convenience function to invoke type-specific subtype_diff function.
 * Caller must have already checked that there is one for the range type.
 */
unsafe fn call_subtype_diff(typcache: *mut TypeCacheEntry, val1: Datum, val2: Datum) -> float8 {
    let value: float8;

    value = DatumGetFloat8(FunctionCall2Coll(
        &raw mut (*typcache).rng_subdiff_finfo,
        (*typcache).rng_collation,
        val1,
        val2,
    ));
    /* Cope with buggy subtype_diff function by returning zero */
    if value >= 0.0 {
        return value;
    }
    0.0
}
