/*-------------------------------------------------------------------------
 *
 * gistproc.rs
 *	  Support procedures for GiSTs over 2-D objects (boxes, polygons, circles,
 *	  points).
 *
 * This gives R-tree behavior, with Guttman's poly-time split algorithm.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	src/backend/access/gist/gistproc.rs
 *
 * Ported from gistproc.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::{offset_of, size_of};

use pg_sys::libc::{ceil, fabs, isnan, memcpy};
use pg_sys::*;

pg_check_decl!(gist_box_consistent(_));
pg_check_decl!(gist_box_union(_));
pg_check_decl!(gist_box_penalty(_));
pg_check_decl!(gist_box_picksplit(_));
pg_check_decl!(gist_box_same(_));
pg_check_decl!(gist_poly_compress(_));
pg_check_decl!(gist_poly_consistent(_));
pg_check_decl!(gist_circle_compress(_));
pg_check_decl!(gist_circle_consistent(_));
pg_check_decl!(gist_point_compress(_));
pg_check_decl!(gist_point_fetch(_));
pg_check_decl!(gist_point_consistent(_));
pg_check_decl!(gist_point_distance(_));
pg_check_decl!(gist_box_distance(_));
pg_check_decl!(gist_circle_distance(_));
pg_check_decl!(gist_poly_distance(_));
pg_check_decl!(gist_point_sortsupport(_));

/* static bool gist_box_leaf_consistent(BOX *key, BOX *query, StrategyNumber strategy); */
/* static bool rtree_internal_consistent(BOX *key, BOX *query, StrategyNumber strategy); */

/* static uint64 point_zorder_internal(float4 x, float4 y); */
/* static uint64 part_bits32_by2(uint32 x); */
/* static uint32 ieee_float32_to_uint32(float f); */
/* static int	gist_bbox_zorder_cmp(Datum a, Datum b, SortSupport ssup); */
/* static Datum gist_bbox_zorder_abbrev_convert(Datum original, SortSupport ssup); */
/* static bool gist_bbox_zorder_abbrev_abort(int memtupcount, SortSupport ssup); */

/* Minimum accepted ratio of split */
/* #define LIMIT_RATIO 0.3 (a double) */
const LIMIT_RATIO: c_double = 0.3;

/**************************************************
 * Box ops
 **************************************************/

/*
 * Calculates union of two boxes, a and b. The result is stored in *n.
 */
unsafe fn rt_box_union(n: *mut BOX, a: *const BOX, b: *const BOX) {
    (*n).high.x = float8_max((*a).high.x, (*b).high.x);
    (*n).high.y = float8_max((*a).high.y, (*b).high.y);
    (*n).low.x = float8_min((*a).low.x, (*b).low.x);
    (*n).low.y = float8_min((*a).low.y, (*b).low.y);
}

/*
 * Size of a BOX for penalty-calculation purposes.
 * The result can be +Infinity, but not NaN.
 */
unsafe fn size_box(box_: *const BOX) -> float8 {
    /*
     * Check for zero-width cases.  Note that we define the size of a zero-
     * by-infinity box as zero.  It's important to special-case this somehow,
     * as naively multiplying infinity by zero will produce NaN.
     *
     * The less-than cases should not happen, but if they do, say "zero".
     */
    if float8_le((*box_).high.x, (*box_).low.x) || float8_le((*box_).high.y, (*box_).low.y) {
        return 0.0;
    }

    /*
     * We treat NaN as larger than +Infinity, so any distance involving a NaN
     * and a non-NaN is infinite.  Note the previous check eliminated the
     * possibility that the low fields are NaNs.
     */
    if isnan((*box_).high.x) != 0 || isnan((*box_).high.y) != 0 {
        return get_float8_infinity();
    }
    float8_mul(
        float8_mi((*box_).high.x, (*box_).low.x),
        float8_mi((*box_).high.y, (*box_).low.y),
    )
}

/*
 * Return amount by which the union of the two boxes is larger than
 * the original BOX's area.  The result can be +Infinity, but not NaN.
 */
unsafe fn box_penalty(original: *const BOX, new: *const BOX) -> float8 {
    let mut unionbox: BOX = core::mem::zeroed(); /* uninitialized in the C */

    rt_box_union(&raw mut unionbox, original, new);
    float8_mi(size_box(&raw const unionbox), size_box(original))
}

/*
 * The GiST Consistent method for boxes
 *
 * Should return false if for all data items x below entry,
 * the predicate x op query must be false, where op is the oper
 * corresponding to strategy in the pg_amop table.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gist_box_consistent(fcinfo: FunctionCallInfo) -> Datum {
    let entry: *mut GISTENTRY = PG_GETARG_POINTER(fcinfo, 0) as *mut GISTENTRY;
    let query: *mut BOX = PG_GETARG_BOX_P(fcinfo, 1);
    let strategy: StrategyNumber = PG_GETARG_UINT16(fcinfo, 2) as StrategyNumber;
    /* #ifdef NOT_USED: Oid subtype = PG_GETARG_OID(3); */
    let recheck: *mut bool = PG_GETARG_POINTER(fcinfo, 4) as *mut bool;

    /* All cases served by this function are exact */
    *recheck = false;

    if DatumGetBoxP((*entry).key).is_null() || query.is_null() {
        return BoolGetDatum(false);
    }

    /*
     * if entry is not leaf, use rtree_internal_consistent, else use
     * gist_box_leaf_consistent
     */
    if GIST_LEAF(entry) != 0 {
        BoolGetDatum(gist_box_leaf_consistent(
            DatumGetBoxP((*entry).key),
            query,
            strategy,
        ))
    } else {
        BoolGetDatum(rtree_internal_consistent(
            DatumGetBoxP((*entry).key),
            query,
            strategy,
        ))
    }
}

/*
 * Increase BOX b to include addon.
 */
unsafe fn adjustBox(b: *mut BOX, addon: *const BOX) {
    if float8_lt((*b).high.x, (*addon).high.x) {
        (*b).high.x = (*addon).high.x;
    }
    if float8_gt((*b).low.x, (*addon).low.x) {
        (*b).low.x = (*addon).low.x;
    }
    if float8_lt((*b).high.y, (*addon).high.y) {
        (*b).high.y = (*addon).high.y;
    }
    if float8_gt((*b).low.y, (*addon).low.y) {
        (*b).low.y = (*addon).low.y;
    }
}

/* &entryvec->vector[i], through the flexible array member */
#[inline(always)]
unsafe fn vector_at(entryvec: *mut GistEntryVector, i: c_int) -> *mut GISTENTRY {
    (*entryvec).vector.as_mut_ptr().offset(i as isize)
}

/*
 * The GiST Union method for boxes
 *
 * returns the minimal bounding box that encloses all the entries in entryvec
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gist_box_union(fcinfo: FunctionCallInfo) -> Datum {
    let entryvec: *mut GistEntryVector = PG_GETARG_POINTER(fcinfo, 0) as *mut GistEntryVector;
    let sizep: *mut c_int = PG_GETARG_POINTER(fcinfo, 1) as *mut c_int;
    let numranges: c_int;
    let mut i: c_int;
    let mut cur: *mut BOX;
    let pageunion: *mut BOX;

    numranges = (*entryvec).n;
    pageunion = palloc_object::<BOX>();
    cur = DatumGetBoxP((*vector_at(entryvec, 0)).key);
    memcpy(
        pageunion as *mut c_void,
        cur as *const c_void,
        size_of::<BOX>(),
    );

    i = 1;
    while i < numranges {
        cur = DatumGetBoxP((*vector_at(entryvec, i)).key);
        adjustBox(pageunion, cur);
        i += 1;
    }
    *sizep = size_of::<BOX>() as c_int;

    PointerGetDatum(pageunion)
}

/*
 * We store boxes as boxes in GiST indexes, so we do not need
 * compress, decompress, or fetch functions.
 */

/*
 * The GiST Penalty method for boxes (also used for points)
 *
 * As in the R-tree paper, we use change in area as our penalty metric
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gist_box_penalty(fcinfo: FunctionCallInfo) -> Datum {
    let origentry: *mut GISTENTRY = PG_GETARG_POINTER(fcinfo, 0) as *mut GISTENTRY;
    let newentry: *mut GISTENTRY = PG_GETARG_POINTER(fcinfo, 1) as *mut GISTENTRY;
    let result: *mut c_float = PG_GETARG_POINTER(fcinfo, 2) as *mut c_float;
    let origbox: *mut BOX = DatumGetBoxP((*origentry).key);
    let newbox: *mut BOX = DatumGetBoxP((*newentry).key);

    /* (float) of a double: rounds to nearest, as the C conversion does */
    *result = box_penalty(origbox, newbox) as c_float;
    PointerGetDatum(result)
}

/*
 * Trivial split: half of entries will be placed on one page
 * and another half - to another
 */
unsafe fn fallbackSplit(entryvec: *mut GistEntryVector, v: *mut GIST_SPLITVEC) {
    let mut i: OffsetNumber;
    let maxoff: OffsetNumber;
    let mut unionL: *mut BOX = core::ptr::null_mut();
    let mut unionR: *mut BOX = core::ptr::null_mut();
    let nbytes: c_int;

    /* int stored in an OffsetNumber */
    maxoff = (*entryvec).n.wrapping_sub(1) as OffsetNumber;

    /* (maxoff + 2) is an int, multiplied in size_t and stored in an int */
    nbytes = ((maxoff as c_int + 2) as Size).wrapping_mul(size_of::<OffsetNumber>()) as c_int;
    (*v).spl_left = palloc(nbytes as Size) as *mut OffsetNumber;
    (*v).spl_right = palloc(nbytes as Size) as *mut OffsetNumber;
    (*v).spl_nright = 0;
    (*v).spl_nleft = (*v).spl_nright;

    i = FirstOffsetNumber;
    while i <= maxoff {
        let cur: *mut BOX = DatumGetBoxP((*vector_at(entryvec, i as c_int)).key);

        if i as c_int <= (maxoff as c_int - FirstOffsetNumber as c_int + 1) / 2 {
            *(*v).spl_left.offset((*v).spl_nleft as isize) = i;
            if unionL.is_null() {
                unionL = palloc_object::<BOX>();
                *unionL = *cur;
            } else {
                adjustBox(unionL, cur);
            }

            /* at most maxoff */
            (*v).spl_nleft += 1;
        } else {
            *(*v).spl_right.offset((*v).spl_nright as isize) = i;
            if unionR.is_null() {
                unionR = palloc_object::<BOX>();
                *unionR = *cur;
            } else {
                adjustBox(unionR, cur);
            }

            /* at most maxoff */
            (*v).spl_nright += 1;
        }
        i = OffsetNumberNext(i);
    }

    (*v).spl_ldatum = BoxPGetDatum(unionL);
    (*v).spl_rdatum = BoxPGetDatum(unionR);
}

/*
 * Represents information about an entry that can be placed to either group
 * without affecting overlap over selected axis ("common entry").
 */
#[repr(C)]
#[derive(Clone, Copy)]
struct CommonEntry {
    /* Index of entry in the initial array */
    index: c_int,
    /* Delta between penalties of entry insertion into different groups */
    delta: float8,
}

/*
 * Context for g_box_consider_split. Contains information about currently
 * selected split and some general information.
 */
#[repr(C)]
#[derive(Clone, Copy)]
struct ConsiderSplitContext {
    entriesCount: c_int, /* total number of entries being split */
    boundingBox: BOX,    /* minimum bounding box across all entries */

    /* Information about currently selected split follows */
    first: bool, /* true if no split was selected yet */

    leftUpper: float8,  /* upper bound of left interval */
    rightLower: float8, /* lower bound of right interval */

    ratio: float4,
    overlap: float4,
    dim: c_int, /* axis of this split */
    range: float8, /* width of general MBR projection to the
                 * selected axis */
}

/*
 * Interval represents projection of box to axis.
 */
#[repr(C)]
#[derive(Clone, Copy)]
struct SplitInterval {
    lower: float8,
    upper: float8,
}

/* Layouts of the C's structs (sizeof and offsetof from the oracle's compiler, 64-bit) */
const _: () = assert!(size_of::<CommonEntry>() == 16);
const _: () = assert!(offset_of!(CommonEntry, index) == 0);
const _: () = assert!(offset_of!(CommonEntry, delta) == 8);
const _: () = assert!(size_of::<ConsiderSplitContext>() == 88);
const _: () = assert!(offset_of!(ConsiderSplitContext, entriesCount) == 0);
const _: () = assert!(offset_of!(ConsiderSplitContext, boundingBox) == 8);
const _: () = assert!(offset_of!(ConsiderSplitContext, first) == 40);
const _: () = assert!(offset_of!(ConsiderSplitContext, leftUpper) == 48);
const _: () = assert!(offset_of!(ConsiderSplitContext, rightLower) == 56);
const _: () = assert!(offset_of!(ConsiderSplitContext, ratio) == 64);
const _: () = assert!(offset_of!(ConsiderSplitContext, overlap) == 68);
const _: () = assert!(offset_of!(ConsiderSplitContext, dim) == 72);
const _: () = assert!(offset_of!(ConsiderSplitContext, range) == 80);
const _: () = assert!(size_of::<SplitInterval>() == 16);
const _: () = assert!(offset_of!(SplitInterval, lower) == 0);
const _: () = assert!(offset_of!(SplitInterval, upper) == 8);

/*
 * Interval comparison function by lower bound of the interval;
 */
unsafe extern "C" fn interval_cmp_lower(i1: *const c_void, i2: *const c_void) -> c_int {
    let lower1: float8 = (*(i1 as *const SplitInterval)).lower;
    let lower2: float8 = (*(i2 as *const SplitInterval)).lower;

    float8_cmp_internal(lower1, lower2)
}

/*
 * Interval comparison function by upper bound of the interval;
 */
unsafe extern "C" fn interval_cmp_upper(i1: *const c_void, i2: *const c_void) -> c_int {
    let upper1: float8 = (*(i1 as *const SplitInterval)).upper;
    let upper2: float8 = (*(i2 as *const SplitInterval)).upper;

    float8_cmp_internal(upper1, upper2)
}

/*
 * Replace negative (or NaN) value with zero.
 */
#[inline]
fn non_negative(val: c_float) -> c_float {
    if val >= 0.0f32 { val } else { 0.0f32 }
}

/*
 * Consider replacement of currently selected split with the better one.
 */
#[inline]
unsafe fn g_box_consider_split(
    context: *mut ConsiderSplitContext,
    dimNum: c_int,
    rightLower: float8,
    minLeftCount: c_int,
    leftUpper: float8,
    maxLeftCount: c_int,
) {
    let leftCount: c_int;
    let rightCount: c_int;
    let ratio: float4;
    let overlap: float4;
    let range: float8;

    /*
     * Calculate entries distribution ratio assuming most uniform distribution
     * of common entries.
     */
    /* entriesCount is the number of entries, at most a page's worth: no overflow */
    if minLeftCount >= ((*context).entriesCount + 1) / 2 {
        leftCount = minLeftCount;
    } else {
        if maxLeftCount <= (*context).entriesCount / 2 {
            leftCount = maxLeftCount;
        } else {
            leftCount = (*context).entriesCount / 2;
        }
    }
    rightCount = (*context).entriesCount - leftCount;

    /*
     * Ratio of split - quotient between size of lesser group and total
     * entries count.
     */
    /* Min(leftCount, rightCount) and entriesCount are ints, converted to float4 */
    ratio = float4_div(
        (if leftCount < rightCount {
            leftCount
        } else {
            rightCount
        }) as float4,
        (*context).entriesCount as float4,
    );

    /* float4 compared with a double: the float is converted to double */
    if ratio as c_double > LIMIT_RATIO {
        let mut selectthis: bool = false;

        /*
         * The ratio is acceptable, so compare current split with previously
         * selected one. Between splits of one dimension we search for minimal
         * overlap (allowing negative values) and minimal ration (between same
         * overlaps. We switch dimension if find less overlap (non-negative)
         * or less range with same overlap.
         */
        if dimNum == 0 {
            range = float8_mi((*context).boundingBox.high.x, (*context).boundingBox.low.x);
        } else {
            range = float8_mi((*context).boundingBox.high.y, (*context).boundingBox.low.y);
        }

        /* a float8 stored in a float4: rounds to nearest, as the C conversion does */
        overlap = float8_div(float8_mi(leftUpper, rightLower), range) as float4;

        /* If there is no previous selection, select this */
        if (*context).first {
            selectthis = true;
        } else if (*context).dim == dimNum {
            /*
             * Within the same dimension, choose the new split if it has a
             * smaller overlap, or same overlap but better ratio.
             */
            if overlap < (*context).overlap
                || (overlap == (*context).overlap && ratio > (*context).ratio)
            {
                selectthis = true;
            }
        } else {
            /*
             * Across dimensions, choose the new split if it has a smaller
             * *non-negative* overlap, or same *non-negative* overlap but
             * bigger range. This condition differs from the one described in
             * the article. On the datasets where leaf MBRs don't overlap
             * themselves, non-overlapping splits (i.e. splits which have zero
             * *non-negative* overlap) are frequently possible. In this case
             * splits tends to be along one dimension, because most distant
             * non-overlapping splits (i.e. having lowest negative overlap)
             * appears to be in the same dimension as in the previous split.
             * Therefore MBRs appear to be very prolonged along another
             * dimension, which leads to bad search performance. Using range
             * as the second split criteria makes MBRs more quadratic. Using
             * *non-negative* overlap instead of overlap as the first split
             * criteria gives to range criteria a chance to matter, because
             * non-overlapping splits are equivalent in this criteria.
             */
            if non_negative(overlap) < non_negative((*context).overlap)
                || (range > (*context).range
                    && non_negative(overlap) <= non_negative((*context).overlap))
            {
                selectthis = true;
            }
        }

        if selectthis {
            /* save information about selected split */
            (*context).first = false;
            (*context).ratio = ratio;
            (*context).range = range;
            (*context).overlap = overlap;
            (*context).rightLower = rightLower;
            (*context).leftUpper = leftUpper;
            (*context).dim = dimNum;
        }
    }
}

/*
 * Compare common entries by their deltas.
 */
unsafe extern "C" fn common_entry_cmp(i1: *const c_void, i2: *const c_void) -> c_int {
    let delta1: float8 = (*(i1 as *const CommonEntry)).delta;
    let delta2: float8 = (*(i2 as *const CommonEntry)).delta;

    float8_cmp_internal(delta1, delta2)
}

/* Helper macros to place an entry in the left or right group */
/*
 * #define PLACE_LEFT(box, off)                    \
 *     do {                                        \
 *         if (v->spl_nleft > 0)                   \
 *             adjustBox(leftBox, box);            \
 *         else                                    \
 *             *leftBox = *(box);                  \
 *         v->spl_left[v->spl_nleft++] = off;      \
 *     } while(0)
 *
 * v and leftBox are the locals of gist_box_picksplit the macro names.
 * spl_nleft is at most the number of entries.
 */
#[inline(always)]
unsafe fn PLACE_LEFT(v: *mut GIST_SPLITVEC, leftBox: *mut BOX, box_: *mut BOX, off: c_int) {
    if (*v).spl_nleft > 0 {
        adjustBox(leftBox, box_);
    } else {
        *leftBox = *box_;
    }
    /* int stored in an OffsetNumber, as the C's assignment does */
    *(*v).spl_left.offset((*v).spl_nleft as isize) = off as OffsetNumber;
    (*v).spl_nleft += 1;
}

/*
 * #define PLACE_RIGHT(box, off)                   \
 *     do {                                        \
 *         if (v->spl_nright > 0)                  \
 *             adjustBox(rightBox, box);           \
 *         else                                    \
 *             *rightBox = *(box);                 \
 *         v->spl_right[v->spl_nright++] = off;    \
 *     } while(0)
 */
#[inline(always)]
unsafe fn PLACE_RIGHT(v: *mut GIST_SPLITVEC, rightBox: *mut BOX, box_: *mut BOX, off: c_int) {
    if (*v).spl_nright > 0 {
        adjustBox(rightBox, box_);
    } else {
        *rightBox = *box_;
    }
    *(*v).spl_right.offset((*v).spl_nright as isize) = off as OffsetNumber;
    (*v).spl_nright += 1;
}

/*
 * --------------------------------------------------------------------------
 * Double sorting split algorithm. This is used for both boxes and points.
 *
 * The algorithm finds split of boxes by considering splits along each axis.
 * Each entry is first projected as an interval on the X-axis, and different
 * ways to split the intervals into two groups are considered, trying to
 * minimize the overlap of the groups. Then the same is repeated for the
 * Y-axis, and the overall best split is chosen. The quality of a split is
 * determined by overlap along that axis and some other criteria (see
 * g_box_consider_split).
 *
 * After that, all the entries are divided into three groups:
 *
 * 1) Entries which should be placed to the left group
 * 2) Entries which should be placed to the right group
 * 3) "Common entries" which can be placed to any of groups without affecting
 *	  of overlap along selected axis.
 *
 * The common entries are distributed by minimizing penalty.
 *
 * For details see:
 * "A new double sorting-based node splitting algorithm for R-tree", A. Korotkov
 * http://syrcose.ispras.ru/2011/files/SYRCoSE2011_Proceedings.pdf#page=36
 * --------------------------------------------------------------------------
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gist_box_picksplit(fcinfo: FunctionCallInfo) -> Datum {
    let entryvec: *mut GistEntryVector = PG_GETARG_POINTER(fcinfo, 0) as *mut GistEntryVector;
    let v: *mut GIST_SPLITVEC = PG_GETARG_POINTER(fcinfo, 1) as *mut GIST_SPLITVEC;
    let mut i: OffsetNumber;
    let maxoff: OffsetNumber;
    let mut context: ConsiderSplitContext = core::mem::zeroed(); /* memset to 0 below */
    let mut box_: *mut BOX;
    let leftBox: *mut BOX;
    let rightBox: *mut BOX;
    let mut dim: c_int;
    let mut commonEntriesCount: c_int;
    let intervalsLower: *mut SplitInterval;
    let intervalsUpper: *mut SplitInterval;
    let commonEntries: *mut CommonEntry;
    let nentries: c_int;

    /* memset(&context, 0, sizeof(ConsiderSplitContext)): zeroed above */

    /* int stored in an OffsetNumber */
    maxoff = (*entryvec).n.wrapping_sub(1) as OffsetNumber;
    context.entriesCount = maxoff as c_int - FirstOffsetNumber as c_int + 1;
    nentries = context.entriesCount;

    /* Allocate arrays for intervals along axes */
    /* int * size_t: nentries is converted to size_t */
    intervalsLower =
        palloc((nentries as Size).wrapping_mul(size_of::<SplitInterval>())) as *mut SplitInterval;
    intervalsUpper =
        palloc((nentries as Size).wrapping_mul(size_of::<SplitInterval>())) as *mut SplitInterval;

    /*
     * Calculate the overall minimum bounding box over all the entries.
     */
    i = FirstOffsetNumber;
    while i <= maxoff {
        box_ = DatumGetBoxP((*vector_at(entryvec, i as c_int)).key);
        if i == FirstOffsetNumber {
            context.boundingBox = *box_;
        } else {
            adjustBox(&raw mut context.boundingBox, box_);
        }
        i = OffsetNumberNext(i);
    }

    /*
     * Iterate over axes for optimal split searching.
     */
    context.first = true; /* nothing selected yet */
    dim = 0;
    while dim < 2 {
        let mut leftUpper: float8;
        let mut rightLower: float8;
        let mut i1: c_int;
        let mut i2: c_int;

        /* Project each entry as an interval on the selected axis. */
        i = FirstOffsetNumber;
        while i <= maxoff {
            let iv: *mut SplitInterval =
                intervalsLower.offset((i as c_int - FirstOffsetNumber as c_int) as isize);

            box_ = DatumGetBoxP((*vector_at(entryvec, i as c_int)).key);
            if dim == 0 {
                (*iv).lower = (*box_).low.x;
                (*iv).upper = (*box_).high.x;
            } else {
                (*iv).lower = (*box_).low.y;
                (*iv).upper = (*box_).high.y;
            }
            i = OffsetNumberNext(i);
        }

        /*
         * Make two arrays of intervals: one sorted by lower bound and another
         * sorted by upper bound.
         */
        memcpy(
            intervalsUpper as *mut c_void,
            intervalsLower as *const c_void,
            size_of::<SplitInterval>().wrapping_mul(nentries as Size),
        );
        qsort(
            intervalsLower,
            nentries as Size,
            size_of::<SplitInterval>(),
            interval_cmp_lower,
        );
        qsort(
            intervalsUpper,
            nentries as Size,
            size_of::<SplitInterval>(),
            interval_cmp_upper,
        );

        /*----
         * The goal is to form a left and right interval, so that every entry
         * interval is contained by either left or right interval (or both).
         *
         * For example, with the intervals (0,1), (1,3), (2,3), (2,4):
         *
         * 0 1 2 3 4
         * +-+
         *	 +---+
         *	   +-+
         *	   +---+
         *
         * The left and right intervals are of the form (0,a) and (b,4).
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
         */

        /*
         * Iterate over lower bound of right group, finding smallest possible
         * upper bound of left group.
         */
        /* i1 and i2 stay in [0, nentries] (and in [-1, nentries - 1] below) */
        i1 = 0;
        i2 = 0;
        rightLower = (*intervalsLower.offset(i1 as isize)).lower;
        leftUpper = (*intervalsUpper.offset(i2 as isize)).lower;
        loop {
            /*
             * Find next lower bound of right group.
             */
            while i1 < nentries
                && float8_eq(rightLower, (*intervalsLower.offset(i1 as isize)).lower)
            {
                if float8_lt(leftUpper, (*intervalsLower.offset(i1 as isize)).upper) {
                    leftUpper = (*intervalsLower.offset(i1 as isize)).upper;
                }
                i1 += 1;
            }
            if i1 >= nentries {
                break;
            }
            rightLower = (*intervalsLower.offset(i1 as isize)).lower;

            /*
             * Find count of intervals which anyway should be placed to the
             * left group.
             */
            while i2 < nentries && float8_le((*intervalsUpper.offset(i2 as isize)).upper, leftUpper)
            {
                i2 += 1;
            }

            /*
             * Consider found split.
             */
            g_box_consider_split(&raw mut context, dim, rightLower, i1, leftUpper, i2);
        }

        /*
         * Iterate over upper bound of left group finding greatest possible
         * lower bound of right group.
         */
        i1 = nentries - 1;
        i2 = nentries - 1;
        rightLower = (*intervalsLower.offset(i1 as isize)).upper;
        leftUpper = (*intervalsUpper.offset(i2 as isize)).upper;
        loop {
            /*
             * Find next upper bound of left group.
             */
            while i2 >= 0 && float8_eq(leftUpper, (*intervalsUpper.offset(i2 as isize)).upper) {
                if float8_gt(rightLower, (*intervalsUpper.offset(i2 as isize)).lower) {
                    rightLower = (*intervalsUpper.offset(i2 as isize)).lower;
                }
                i2 -= 1;
            }
            if i2 < 0 {
                break;
            }
            leftUpper = (*intervalsUpper.offset(i2 as isize)).upper;

            /*
             * Find count of intervals which anyway should be placed to the
             * right group.
             */
            while i1 >= 0 && float8_ge((*intervalsLower.offset(i1 as isize)).lower, rightLower) {
                i1 -= 1;
            }

            /*
             * Consider found split.
             */
            g_box_consider_split(&raw mut context, dim, rightLower, i1 + 1, leftUpper, i2 + 1);
        }
        dim += 1;
    }

    /*
     * If we failed to find any acceptable splits, use trivial split.
     */
    if context.first {
        fallbackSplit(entryvec, v);
        return PointerGetDatum(v);
    }

    /*
     * Ok, we have now selected the split across one axis.
     *
     * While considering the splits, we already determined that there will be
     * enough entries in both groups to reach the desired ratio, but we did
     * not memorize which entries go to which group. So determine that now.
     */

    /* Allocate vectors for results */
    (*v).spl_left =
        palloc((nentries as Size).wrapping_mul(size_of::<OffsetNumber>())) as *mut OffsetNumber;
    (*v).spl_right =
        palloc((nentries as Size).wrapping_mul(size_of::<OffsetNumber>())) as *mut OffsetNumber;
    (*v).spl_nleft = 0;
    (*v).spl_nright = 0;

    /* Allocate bounding boxes of left and right groups */
    leftBox = palloc0_object::<BOX>();
    rightBox = palloc0_object::<BOX>();

    /*
     * Allocate an array for "common entries" - entries which can be placed to
     * either group without affecting overlap along selected axis.
     */
    commonEntriesCount = 0;
    commonEntries =
        palloc((nentries as Size).wrapping_mul(size_of::<CommonEntry>())) as *mut CommonEntry;

    /* Helper macros to place an entry in the left or right group: PLACE_LEFT, PLACE_RIGHT above */

    /*
     * Distribute entries which can be distributed unambiguously, and collect
     * common entries.
     */
    i = FirstOffsetNumber;
    while i <= maxoff {
        let lower: float8;
        let upper: float8;

        /*
         * Get upper and lower bounds along selected axis.
         */
        box_ = DatumGetBoxP((*vector_at(entryvec, i as c_int)).key);
        if context.dim == 0 {
            lower = (*box_).low.x;
            upper = (*box_).high.x;
        } else {
            lower = (*box_).low.y;
            upper = (*box_).high.y;
        }

        if float8_le(upper, context.leftUpper) {
            /* Fits to the left group */
            if float8_ge(lower, context.rightLower) {
                /* Fits also to the right group, so "common entry" */
                /* commonEntriesCount < nentries */
                (*commonEntries.offset(commonEntriesCount as isize)).index = i as c_int;
                commonEntriesCount += 1;
            } else {
                /* Doesn't fit to the right group, so join to the left group */
                PLACE_LEFT(v, leftBox, box_, i as c_int);
            }
        } else {
            /*
             * Each entry should fit on either left or right group. Since this
             * entry didn't fit on the left group, it better fit in the right
             * group.
             */
            Assert!(float8_ge(lower, context.rightLower));

            /* Doesn't fit to the left group, so join to the right group */
            PLACE_RIGHT(v, rightBox, box_, i as c_int);
        }
        i = OffsetNumberNext(i);
    }

    /*
     * Distribute "common entries", if any.
     */
    if commonEntriesCount > 0 {
        /*
         * Calculate minimum number of entries that must be placed in both
         * groups, to reach LIMIT_RATIO.
         */
        /* double * int; ceil() of a value in [0, nentries] is in range for the int */
        let m: c_int = ceil(LIMIT_RATIO * nentries as c_double) as c_int;

        /*
         * Calculate delta between penalties of join "common entries" to
         * different groups.
         */
        /* i is the C's OffsetNumber, compared with the int count (promoted) */
        i = 0;
        while (i as c_int) < commonEntriesCount {
            let ce: *mut CommonEntry = commonEntries.offset(i as isize);

            box_ = DatumGetBoxP((*vector_at(entryvec, (*ce).index)).key);
            (*ce).delta = fabs(float8_mi(
                box_penalty(leftBox, box_),
                box_penalty(rightBox, box_),
            ));
            i = i.wrapping_add(1);
        }

        /*
         * Sort "common entries" by calculated deltas in order to distribute
         * the most ambiguous entries first.
         */
        qsort(
            commonEntries,
            commonEntriesCount as Size,
            size_of::<CommonEntry>(),
            common_entry_cmp,
        );

        /*
         * Distribute "common entries" between groups.
         */
        i = 0;
        while (i as c_int) < commonEntriesCount {
            let ce: *mut CommonEntry = commonEntries.offset(i as isize);

            box_ = DatumGetBoxP((*vector_at(entryvec, (*ce).index)).key);

            /*
             * Check if we have to place this entry in either group to achieve
             * LIMIT_RATIO.
             */
            /* counts of at most nentries: no overflow in int */
            if (*v).spl_nleft + (commonEntriesCount - i as c_int) <= m {
                PLACE_LEFT(v, leftBox, box_, (*ce).index);
            } else if (*v).spl_nright + (commonEntriesCount - i as c_int) <= m {
                PLACE_RIGHT(v, rightBox, box_, (*ce).index);
            } else {
                /* Otherwise select the group by minimal penalty */
                if box_penalty(leftBox, box_) < box_penalty(rightBox, box_) {
                    PLACE_LEFT(v, leftBox, box_, (*ce).index);
                } else {
                    PLACE_RIGHT(v, rightBox, box_, (*ce).index);
                }
            }
            i = i.wrapping_add(1);
        }
    }

    (*v).spl_ldatum = PointerGetDatum(leftBox);
    (*v).spl_rdatum = PointerGetDatum(rightBox);
    PointerGetDatum(v)
}

/*
 * Equality method
 *
 * This is used for boxes, points, circles, and polygons, all of which store
 * boxes as GiST index entries.
 *
 * Returns true only when boxes are exactly the same.  We can't use fuzzy
 * comparisons here without breaking index consistency; therefore, this isn't
 * equivalent to box_same().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gist_box_same(fcinfo: FunctionCallInfo) -> Datum {
    let b1: *mut BOX = PG_GETARG_BOX_P(fcinfo, 0);
    let b2: *mut BOX = PG_GETARG_BOX_P(fcinfo, 1);
    let result: *mut bool = PG_GETARG_POINTER(fcinfo, 2) as *mut bool;

    if !b1.is_null() && !b2.is_null() {
        *result = float8_eq((*b1).low.x, (*b2).low.x)
            && float8_eq((*b1).low.y, (*b2).low.y)
            && float8_eq((*b1).high.x, (*b2).high.x)
            && float8_eq((*b1).high.y, (*b2).high.y);
    } else {
        *result = b1.is_null() && b2.is_null();
    }
    PointerGetDatum(result)
}

/*
 * Leaf-level consistency for boxes: just apply the query operator
 */
unsafe fn gist_box_leaf_consistent(
    key: *mut BOX,
    query: *mut BOX,
    strategy: StrategyNumber,
) -> bool {
    pg_func!(gist_box_leaf_consistent);
    let retval: bool;

    /* switch on a uint16, promoted to int */
    match strategy as c_int {
        RTLeftStrategyNumber => {
            retval = DatumGetBool(DirectFunctionCall2(
                box_left,
                PointerGetDatum(key),
                PointerGetDatum(query),
            ));
        }
        RTOverLeftStrategyNumber => {
            retval = DatumGetBool(DirectFunctionCall2(
                box_overleft,
                PointerGetDatum(key),
                PointerGetDatum(query),
            ));
        }
        RTOverlapStrategyNumber => {
            retval = DatumGetBool(DirectFunctionCall2(
                box_overlap,
                PointerGetDatum(key),
                PointerGetDatum(query),
            ));
        }
        RTOverRightStrategyNumber => {
            retval = DatumGetBool(DirectFunctionCall2(
                box_overright,
                PointerGetDatum(key),
                PointerGetDatum(query),
            ));
        }
        RTRightStrategyNumber => {
            retval = DatumGetBool(DirectFunctionCall2(
                box_right,
                PointerGetDatum(key),
                PointerGetDatum(query),
            ));
        }
        RTSameStrategyNumber => {
            retval = DatumGetBool(DirectFunctionCall2(
                box_same,
                PointerGetDatum(key),
                PointerGetDatum(query),
            ));
        }
        RTContainsStrategyNumber => {
            retval = DatumGetBool(DirectFunctionCall2(
                box_contain,
                PointerGetDatum(key),
                PointerGetDatum(query),
            ));
        }
        RTContainedByStrategyNumber => {
            retval = DatumGetBool(DirectFunctionCall2(
                box_contained,
                PointerGetDatum(key),
                PointerGetDatum(query),
            ));
        }
        RTOverBelowStrategyNumber => {
            retval = DatumGetBool(DirectFunctionCall2(
                box_overbelow,
                PointerGetDatum(key),
                PointerGetDatum(query),
            ));
        }
        RTBelowStrategyNumber => {
            retval = DatumGetBool(DirectFunctionCall2(
                box_below,
                PointerGetDatum(key),
                PointerGetDatum(query),
            ));
        }
        RTAboveStrategyNumber => {
            retval = DatumGetBool(DirectFunctionCall2(
                box_above,
                PointerGetDatum(key),
                PointerGetDatum(query),
            ));
        }
        RTOverAboveStrategyNumber => {
            retval = DatumGetBool(DirectFunctionCall2(
                box_overabove,
                PointerGetDatum(key),
                PointerGetDatum(query),
            ));
        }
        _ => {
            elog!(ERROR, "unrecognized strategy number: %d", strategy as c_int);
            /* retval = false; keep compiler quiet: unreachable after elog(ERROR) */
        }
    }
    retval
}

/*****************************************
 * Common rtree functions (for boxes, polygons, and circles)
 *****************************************/

/*
 * Internal-page consistency for all these types
 *
 * We can use the same function since all types use bounding boxes as the
 * internal-page representation.
 */
unsafe fn rtree_internal_consistent(
    key: *mut BOX,
    query: *mut BOX,
    strategy: StrategyNumber,
) -> bool {
    pg_func!(rtree_internal_consistent);
    let retval: bool;

    /* switch on a uint16, promoted to int */
    match strategy as c_int {
        RTLeftStrategyNumber => {
            retval = !DatumGetBool(DirectFunctionCall2(
                box_overright,
                PointerGetDatum(key),
                PointerGetDatum(query),
            ));
        }
        RTOverLeftStrategyNumber => {
            retval = !DatumGetBool(DirectFunctionCall2(
                box_right,
                PointerGetDatum(key),
                PointerGetDatum(query),
            ));
        }
        RTOverlapStrategyNumber => {
            retval = DatumGetBool(DirectFunctionCall2(
                box_overlap,
                PointerGetDatum(key),
                PointerGetDatum(query),
            ));
        }
        RTOverRightStrategyNumber => {
            retval = !DatumGetBool(DirectFunctionCall2(
                box_left,
                PointerGetDatum(key),
                PointerGetDatum(query),
            ));
        }
        RTRightStrategyNumber => {
            retval = !DatumGetBool(DirectFunctionCall2(
                box_overleft,
                PointerGetDatum(key),
                PointerGetDatum(query),
            ));
        }
        RTSameStrategyNumber | RTContainsStrategyNumber => {
            retval = DatumGetBool(DirectFunctionCall2(
                box_contain,
                PointerGetDatum(key),
                PointerGetDatum(query),
            ));
        }
        RTContainedByStrategyNumber => {
            retval = DatumGetBool(DirectFunctionCall2(
                box_overlap,
                PointerGetDatum(key),
                PointerGetDatum(query),
            ));
        }
        RTOverBelowStrategyNumber => {
            retval = !DatumGetBool(DirectFunctionCall2(
                box_above,
                PointerGetDatum(key),
                PointerGetDatum(query),
            ));
        }
        RTBelowStrategyNumber => {
            retval = !DatumGetBool(DirectFunctionCall2(
                box_overabove,
                PointerGetDatum(key),
                PointerGetDatum(query),
            ));
        }
        RTAboveStrategyNumber => {
            retval = !DatumGetBool(DirectFunctionCall2(
                box_overbelow,
                PointerGetDatum(key),
                PointerGetDatum(query),
            ));
        }
        RTOverAboveStrategyNumber => {
            retval = !DatumGetBool(DirectFunctionCall2(
                box_below,
                PointerGetDatum(key),
                PointerGetDatum(query),
            ));
        }
        _ => {
            elog!(ERROR, "unrecognized strategy number: %d", strategy as c_int);
            /* retval = false; keep compiler quiet: unreachable after elog(ERROR) */
        }
    }
    retval
}

/**************************************************
 * Polygon ops
 **************************************************/

/*
 * GiST compress for polygons: represent a polygon by its bounding box
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gist_poly_compress(fcinfo: FunctionCallInfo) -> Datum {
    let entry: *mut GISTENTRY = PG_GETARG_POINTER(fcinfo, 0) as *mut GISTENTRY;
    let retval: *mut GISTENTRY;

    if (*entry).leafkey {
        let in_: *mut POLYGON = DatumGetPolygonP((*entry).key);
        let r: *mut BOX;

        r = palloc_object::<BOX>();
        memcpy(
            r as *mut c_void,
            (&raw const (*in_).boundbox).cast::<c_void>(),
            size_of::<BOX>(),
        );

        retval = palloc_object::<GISTENTRY>();
        gistentryinit(
            retval,
            PointerGetDatum(r),
            (*entry).rel,
            (*entry).page,
            (*entry).offset,
            false,
        );
    } else {
        retval = entry;
    }
    PointerGetDatum(retval)
}

/*
 * The GiST Consistent method for polygons
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gist_poly_consistent(fcinfo: FunctionCallInfo) -> Datum {
    let entry: *mut GISTENTRY = PG_GETARG_POINTER(fcinfo, 0) as *mut GISTENTRY;
    let query: *mut POLYGON = PG_GETARG_POLYGON_P(fcinfo, 1);
    let strategy: StrategyNumber = PG_GETARG_UINT16(fcinfo, 2) as StrategyNumber;
    /* #ifdef NOT_USED: Oid subtype = PG_GETARG_OID(3); */
    let recheck: *mut bool = PG_GETARG_POINTER(fcinfo, 4) as *mut bool;
    let result: bool;

    /* All cases served by this function are inexact */
    *recheck = true;

    if DatumGetBoxP((*entry).key).is_null() || query.is_null() {
        return BoolGetDatum(false);
    }

    /*
     * Since the operators require recheck anyway, we can just use
     * rtree_internal_consistent even at leaf nodes.  (This works in part
     * because the index entries are bounding boxes not polygons.)
     */
    result = rtree_internal_consistent(
        DatumGetBoxP((*entry).key),
        &raw mut (*query).boundbox,
        strategy,
    );

    /* Avoid memory leak if supplied poly is toasted */
    PG_FREE_IF_COPY(fcinfo, query, 1);

    BoolGetDatum(result)
}

/**************************************************
 * Circle ops
 **************************************************/

/*
 * GiST compress for circles: represent a circle by its bounding box
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gist_circle_compress(fcinfo: FunctionCallInfo) -> Datum {
    let entry: *mut GISTENTRY = PG_GETARG_POINTER(fcinfo, 0) as *mut GISTENTRY;
    let retval: *mut GISTENTRY;

    if (*entry).leafkey {
        let in_: *mut CIRCLE = DatumGetCircleP((*entry).key);
        let r: *mut BOX;

        r = palloc_object::<BOX>();
        (*r).high.x = float8_pl((*in_).center.x, (*in_).radius);
        (*r).low.x = float8_mi((*in_).center.x, (*in_).radius);
        (*r).high.y = float8_pl((*in_).center.y, (*in_).radius);
        (*r).low.y = float8_mi((*in_).center.y, (*in_).radius);

        retval = palloc_object::<GISTENTRY>();
        gistentryinit(
            retval,
            PointerGetDatum(r),
            (*entry).rel,
            (*entry).page,
            (*entry).offset,
            false,
        );
    } else {
        retval = entry;
    }
    PointerGetDatum(retval)
}

/*
 * The GiST Consistent method for circles
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gist_circle_consistent(fcinfo: FunctionCallInfo) -> Datum {
    let entry: *mut GISTENTRY = PG_GETARG_POINTER(fcinfo, 0) as *mut GISTENTRY;
    let query: *mut CIRCLE = PG_GETARG_CIRCLE_P(fcinfo, 1);
    let strategy: StrategyNumber = PG_GETARG_UINT16(fcinfo, 2) as StrategyNumber;
    /* #ifdef NOT_USED: Oid subtype = PG_GETARG_OID(3); */
    let recheck: *mut bool = PG_GETARG_POINTER(fcinfo, 4) as *mut bool;
    let mut bbox: BOX = core::mem::zeroed(); /* uninitialized in the C */
    let result: bool;

    /* All cases served by this function are inexact */
    *recheck = true;

    if DatumGetBoxP((*entry).key).is_null() || query.is_null() {
        return BoolGetDatum(false);
    }

    /*
     * Since the operators require recheck anyway, we can just use
     * rtree_internal_consistent even at leaf nodes.  (This works in part
     * because the index entries are bounding boxes not circles.)
     */
    bbox.high.x = float8_pl((*query).center.x, (*query).radius);
    bbox.low.x = float8_mi((*query).center.x, (*query).radius);
    bbox.high.y = float8_pl((*query).center.y, (*query).radius);
    bbox.low.y = float8_mi((*query).center.y, (*query).radius);

    result = rtree_internal_consistent(DatumGetBoxP((*entry).key), &raw mut bbox, strategy);

    BoolGetDatum(result)
}

/**************************************************
 * Point ops
 **************************************************/

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gist_point_compress(fcinfo: FunctionCallInfo) -> Datum {
    let entry: *mut GISTENTRY = PG_GETARG_POINTER(fcinfo, 0) as *mut GISTENTRY;

    if (*entry).leafkey {
        /* Point, actually */
        let box_: *mut BOX = palloc_object::<BOX>();
        let point: *mut Point = DatumGetPointP((*entry).key);
        let retval: *mut GISTENTRY = palloc_object::<GISTENTRY>();

        (*box_).low = *point;
        (*box_).high = (*box_).low;

        gistentryinit(
            retval,
            BoxPGetDatum(box_),
            (*entry).rel,
            (*entry).page,
            (*entry).offset,
            false,
        );

        return PointerGetDatum(retval);
    }

    PointerGetDatum(entry)
}

/*
 * GiST Fetch method for point
 *
 * Get point coordinates from its bounding box coordinates and form new
 * gistentry.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gist_point_fetch(fcinfo: FunctionCallInfo) -> Datum {
    let entry: *mut GISTENTRY = PG_GETARG_POINTER(fcinfo, 0) as *mut GISTENTRY;
    let in_: *mut BOX = DatumGetBoxP((*entry).key);
    let r: *mut Point;
    let retval: *mut GISTENTRY;

    retval = palloc_object::<GISTENTRY>();

    r = palloc_object::<Point>();
    (*r).x = (*in_).high.x;
    (*r).y = (*in_).high.y;
    gistentryinit(
        retval,
        PointerGetDatum(r),
        (*entry).rel,
        (*entry).page,
        (*entry).offset,
        false,
    );

    PointerGetDatum(retval)
}

/*
 * #define point_point_distance(p1,p2) \
 *     DatumGetFloat8(DirectFunctionCall2(point_distance, \
 *                                        PointPGetDatum(p1), PointPGetDatum(p2)))
 */
#[inline(always)]
unsafe fn point_point_distance(p1: *const Point, p2: *const Point) -> float8 {
    DatumGetFloat8(DirectFunctionCall2(
        point_distance,
        PointPGetDatum(p1),
        PointPGetDatum(p2),
    ))
}

unsafe fn computeDistance(isLeaf: bool, box_: *mut BOX, point: *mut Point) -> float8 {
    pg_func!(computeDistance);
    let mut result: float8; /* = 0.0 in the C: every branch below assigns it or raises */

    if isLeaf {
        /* simple point to point distance */
        result = point_point_distance(point, &raw const (*box_).low);
    } else if (*point).x <= (*box_).high.x
        && (*point).x >= (*box_).low.x
        && (*point).y <= (*box_).high.y
        && (*point).y >= (*box_).low.y
    {
        /* point inside the box */
        result = 0.0;
    } else if (*point).x <= (*box_).high.x && (*point).x >= (*box_).low.x {
        /* point is over or below box */
        Assert!((*box_).low.y <= (*box_).high.y);
        if (*point).y > (*box_).high.y {
            result = float8_mi((*point).y, (*box_).high.y);
        } else if (*point).y < (*box_).low.y {
            result = float8_mi((*box_).low.y, (*point).y);
        } else {
            elog!(ERROR, "inconsistent point values");
        }
    } else if (*point).y <= (*box_).high.y && (*point).y >= (*box_).low.y {
        /* point is to left or right of box */
        Assert!((*box_).low.x <= (*box_).high.x);
        if (*point).x > (*box_).high.x {
            result = float8_mi((*point).x, (*box_).high.x);
        } else if (*point).x < (*box_).low.x {
            result = float8_mi((*box_).low.x, (*point).x);
        } else {
            elog!(ERROR, "inconsistent point values");
        }
    } else {
        /* closest point will be a vertex */
        let mut p: Point = core::mem::zeroed(); /* uninitialized in the C */
        let mut subresult: float8;

        result = point_point_distance(point, &raw const (*box_).low);

        subresult = point_point_distance(point, &raw const (*box_).high);
        if result > subresult {
            result = subresult;
        }

        p.x = (*box_).low.x;
        p.y = (*box_).high.y;
        subresult = point_point_distance(point, &raw const p);
        if result > subresult {
            result = subresult;
        }

        p.x = (*box_).high.x;
        p.y = (*box_).low.y;
        subresult = point_point_distance(point, &raw const p);
        if result > subresult {
            result = subresult;
        }
    }

    result
}

unsafe fn gist_point_consistent_internal(
    strategy: StrategyNumber,
    isLeaf: bool,
    key: *mut BOX,
    query: *mut Point,
) -> bool {
    pg_func!(gist_point_consistent_internal);
    let result: bool;

    /* switch on a uint16, promoted to int */
    match strategy as c_int {
        RTLeftStrategyNumber => {
            result = FPlt((*key).low.x, (*query).x);
        }
        RTRightStrategyNumber => {
            result = FPgt((*key).high.x, (*query).x);
        }
        RTAboveStrategyNumber => {
            result = FPgt((*key).high.y, (*query).y);
        }
        RTBelowStrategyNumber => {
            result = FPlt((*key).low.y, (*query).y);
        }
        RTSameStrategyNumber => {
            if isLeaf {
                /* key.high must equal key.low, so we can disregard it */
                result = FPeq((*key).low.x, (*query).x) && FPeq((*key).low.y, (*query).y);
            } else {
                result = FPle((*query).x, (*key).high.x)
                    && FPge((*query).x, (*key).low.x)
                    && FPle((*query).y, (*key).high.y)
                    && FPge((*query).y, (*key).low.y);
            }
        }
        _ => {
            elog!(ERROR, "unrecognized strategy number: %d", strategy as c_int);
            /* result = false; keep compiler quiet: unreachable after elog(ERROR) */
        }
    }

    result
}

/* #define GeoStrategyNumberOffset		20 */
const GeoStrategyNumberOffset: c_int = 20;
/* #define PointStrategyNumberGroup	0 */
const PointStrategyNumberGroup: c_int = 0;
/* #define BoxStrategyNumberGroup		1 */
const BoxStrategyNumberGroup: c_int = 1;
/* #define PolygonStrategyNumberGroup	2 */
const PolygonStrategyNumberGroup: c_int = 2;
/* #define CircleStrategyNumberGroup	3 */
const CircleStrategyNumberGroup: c_int = 3;

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gist_point_consistent(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(gist_point_consistent);
    let entry: *mut GISTENTRY = PG_GETARG_POINTER(fcinfo, 0) as *mut GISTENTRY;
    let mut strategy: StrategyNumber = PG_GETARG_UINT16(fcinfo, 2) as StrategyNumber;
    let recheck: *mut bool = PG_GETARG_POINTER(fcinfo, 4) as *mut bool;
    let mut result: bool;
    let strategyGroup: StrategyNumber;

    /*
     * We have to remap these strategy numbers to get this klugy
     * classification logic to work.
     */
    if strategy as c_int == RTOldBelowStrategyNumber {
        strategy = RTBelowStrategyNumber as StrategyNumber;
    } else if strategy as c_int == RTOldAboveStrategyNumber {
        strategy = RTAboveStrategyNumber as StrategyNumber;
    }

    /* int division of the promoted uint16, stored in a StrategyNumber */
    strategyGroup = (strategy as c_int / GeoStrategyNumberOffset) as StrategyNumber;
    /* switch on a uint16, promoted to int */
    match strategyGroup as c_int {
        PointStrategyNumberGroup => {
            result = gist_point_consistent_internal(
                (strategy as c_int % GeoStrategyNumberOffset) as StrategyNumber,
                GIST_LEAF(entry) != 0,
                DatumGetBoxP((*entry).key),
                PG_GETARG_POINT_P(fcinfo, 1),
            );
            *recheck = false;
        }
        BoxStrategyNumberGroup => {
            /*
             * The only operator in this group is point <@ box (on_pb), so
             * we needn't examine strategy again.
             *
             * For historical reasons, on_pb uses exact rather than fuzzy
             * comparisons.  We could use box_overlap when at an internal
             * page, but that would lead to possibly visiting child pages
             * uselessly, because box_overlap uses fuzzy comparisons.
             * Instead we write a non-fuzzy overlap test.  The same code
             * will also serve for leaf-page tests, since leaf keys have
             * high == low.
             */
            let query: *mut BOX;
            let key: *mut BOX;

            query = PG_GETARG_BOX_P(fcinfo, 1);
            key = DatumGetBoxP((*entry).key);

            result = (*key).high.x >= (*query).low.x
                && (*key).low.x <= (*query).high.x
                && (*key).high.y >= (*query).low.y
                && (*key).low.y <= (*query).high.y;
            *recheck = false;
        }
        PolygonStrategyNumberGroup => {
            let query: *mut POLYGON = PG_GETARG_POLYGON_P(fcinfo, 1);

            result = DatumGetBool(DirectFunctionCall5(
                gist_poly_consistent,
                PointerGetDatum(entry),
                PolygonPGetDatum(query),
                Int16GetDatum(RTOverlapStrategyNumber as int16),
                0 as Datum,
                PointerGetDatum(recheck),
            ));

            if GIST_LEAF(entry) != 0 && result {
                /*
                 * We are on leaf page and quick check shows overlapping
                 * of polygon's bounding box and point
                 */
                let box_: *mut BOX = DatumGetBoxP((*entry).key);

                Assert!((*box_).high.x == (*box_).low.x && (*box_).high.y == (*box_).low.y);
                result = DatumGetBool(DirectFunctionCall2(
                    poly_contain_pt,
                    PolygonPGetDatum(query),
                    PointPGetDatum(&raw const (*box_).high),
                ));
                *recheck = false;
            }
        }
        CircleStrategyNumberGroup => {
            let query: *mut CIRCLE = PG_GETARG_CIRCLE_P(fcinfo, 1);

            result = DatumGetBool(DirectFunctionCall5(
                gist_circle_consistent,
                PointerGetDatum(entry),
                CirclePGetDatum(query),
                Int16GetDatum(RTOverlapStrategyNumber as int16),
                0 as Datum,
                PointerGetDatum(recheck),
            ));

            if GIST_LEAF(entry) != 0 && result {
                /*
                 * We are on leaf page and quick check shows overlapping
                 * of polygon's bounding box and point
                 */
                let box_: *mut BOX = DatumGetBoxP((*entry).key);

                Assert!((*box_).high.x == (*box_).low.x && (*box_).high.y == (*box_).low.y);
                result = DatumGetBool(DirectFunctionCall2(
                    circle_contain_pt,
                    CirclePGetDatum(query),
                    PointPGetDatum(&raw const (*box_).high),
                ));
                *recheck = false;
            }
        }
        _ => {
            elog!(ERROR, "unrecognized strategy number: %d", strategy as c_int);
            /* result = false; keep compiler quiet: unreachable after elog(ERROR) */
        }
    }

    BoolGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gist_point_distance(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(gist_point_distance);
    let entry: *mut GISTENTRY = PG_GETARG_POINTER(fcinfo, 0) as *mut GISTENTRY;
    let strategy: StrategyNumber = PG_GETARG_UINT16(fcinfo, 2) as StrategyNumber;
    let distance: float8;
    let strategyGroup: StrategyNumber =
        (strategy as c_int / GeoStrategyNumberOffset) as StrategyNumber;

    match strategyGroup as c_int {
        PointStrategyNumberGroup => {
            distance = computeDistance(
                GIST_LEAF(entry) != 0,
                DatumGetBoxP((*entry).key),
                PG_GETARG_POINT_P(fcinfo, 1),
            );
        }
        _ => {
            elog!(ERROR, "unrecognized strategy number: %d", strategy as c_int);
            /* distance = 0.0; keep compiler quiet: unreachable after elog(ERROR) */
        }
    }

    Float8GetDatum(distance)
}

unsafe fn gist_bbox_distance(
    entry: *mut GISTENTRY,
    query: Datum,
    strategy: StrategyNumber,
) -> float8 {
    pg_func!(gist_bbox_distance);
    let distance: float8;
    let strategyGroup: StrategyNumber =
        (strategy as c_int / GeoStrategyNumberOffset) as StrategyNumber;

    match strategyGroup as c_int {
        PointStrategyNumberGroup => {
            distance = computeDistance(false, DatumGetBoxP((*entry).key), DatumGetPointP(query));
        }
        _ => {
            elog!(ERROR, "unrecognized strategy number: %d", strategy as c_int);
            /* distance = 0.0; keep compiler quiet: unreachable after elog(ERROR) */
        }
    }

    distance
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gist_box_distance(fcinfo: FunctionCallInfo) -> Datum {
    let entry: *mut GISTENTRY = PG_GETARG_POINTER(fcinfo, 0) as *mut GISTENTRY;
    let query: Datum = PG_GETARG_DATUM(fcinfo, 1);
    let strategy: StrategyNumber = PG_GETARG_UINT16(fcinfo, 2) as StrategyNumber;
    /* #ifdef NOT_USED: Oid subtype = PG_GETARG_OID(3); bool *recheck = (bool *) PG_GETARG_POINTER(4); */
    let distance: float8;

    distance = gist_bbox_distance(entry, query, strategy);

    Float8GetDatum(distance)
}

/*
 * The inexact GiST distance methods for geometric types that store bounding
 * boxes.
 *
 * Compute lossy distance from point to index entries.  The result is inexact
 * because index entries are bounding boxes, not the exact shapes of the
 * indexed geometric types.  We use distance from point to MBR of index entry.
 * This is a lower bound estimate of distance from point to indexed geometric
 * type.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gist_circle_distance(fcinfo: FunctionCallInfo) -> Datum {
    let entry: *mut GISTENTRY = PG_GETARG_POINTER(fcinfo, 0) as *mut GISTENTRY;
    let query: Datum = PG_GETARG_DATUM(fcinfo, 1);
    let strategy: StrategyNumber = PG_GETARG_UINT16(fcinfo, 2) as StrategyNumber;
    /* #ifdef NOT_USED: Oid subtype = PG_GETARG_OID(3); */
    let recheck: *mut bool = PG_GETARG_POINTER(fcinfo, 4) as *mut bool;
    let distance: float8;

    distance = gist_bbox_distance(entry, query, strategy);
    *recheck = true;

    Float8GetDatum(distance)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gist_poly_distance(fcinfo: FunctionCallInfo) -> Datum {
    let entry: *mut GISTENTRY = PG_GETARG_POINTER(fcinfo, 0) as *mut GISTENTRY;
    let query: Datum = PG_GETARG_DATUM(fcinfo, 1);
    let strategy: StrategyNumber = PG_GETARG_UINT16(fcinfo, 2) as StrategyNumber;
    /* #ifdef NOT_USED: Oid subtype = PG_GETARG_OID(3); */
    let recheck: *mut bool = PG_GETARG_POINTER(fcinfo, 4) as *mut bool;
    let distance: float8;

    distance = gist_bbox_distance(entry, query, strategy);
    *recheck = true;

    Float8GetDatum(distance)
}

/*
 * Z-order routines for fast index build
 */

/*
 * Compute Z-value of a point
 *
 * Z-order (also known as Morton Code) maps a two-dimensional point to a
 * single integer, in a way that preserves locality. Points that are close in
 * the two-dimensional space are mapped to integer that are not far from each
 * other. We do that by interleaving the bits in the X and Y components.
 *
 * Morton Code is normally defined only for integers, but the X and Y values
 * of a point are floating point. We expect floats to be in IEEE format.
 */
unsafe fn point_zorder_internal(x: float4, y: float4) -> uint64 {
    let ix: uint32 = ieee_float32_to_uint32(x);
    let iy: uint32 = ieee_float32_to_uint32(y);

    /* Interleave the bits */
    part_bits32_by2(ix) | (part_bits32_by2(iy) << 1)
}

/* Interleave 32 bits with zeroes */
fn part_bits32_by2(x: uint32) -> uint64 {
    let mut n: uint64 = x as uint64;

    n = (n | (n << 16)) & 0x0000FFFF0000FFFF_u64;
    n = (n | (n << 8)) & 0x00FF00FF00FF00FF_u64;
    n = (n | (n << 4)) & 0x0F0F0F0F0F0F0F0F_u64;
    n = (n | (n << 2)) & 0x3333333333333333_u64;
    n = (n | (n << 1)) & 0x5555555555555555_u64;

    n
}

/*
 * Convert a 32-bit IEEE float to uint32 in a way that preserves the ordering
 */
unsafe fn ieee_float32_to_uint32(f: c_float) -> uint32 {
    /*----
     *
     * IEEE 754 floating point format
     * ------------------------------
     *
     * IEEE 754 floating point numbers have this format:
     *
     *   exponent (8 bits)
     *   |
     * s eeeeeeee mmmmmmmmmmmmmmmmmmmmmmm
     * |          |
     * sign       mantissa (23 bits)
     *
     * Infinity has all bits in the exponent set and the mantissa is all
     * zeros. Negative infinity is the same but with the sign bit set.
     *
     * NaNs are represented with all bits in the exponent set, and the least
     * significant bit in the mantissa also set. The rest of the mantissa bits
     * can be used to distinguish different kinds of NaNs.
     *
     * The IEEE format has the nice property that when you take the bit
     * representation and interpret it as an integer, the order is preserved,
     * except for the sign. That holds for the +-Infinity values too.
     *
     * Mapping to uint32
     * -----------------
     *
     * In order to have a smooth transition from negative to positive numbers,
     * we map floats to unsigned integers like this:
     *
     * x < 0 to range 0-7FFFFFFF
     * x = 0 to value 8000000 (both positive and negative zero)
     * x > 0 to range 8000001-FFFFFFFF
     *
     * We don't care to distinguish different kind of NaNs, so they are all
     * mapped to the same arbitrary value, FFFFFFFF. Because of the IEEE bit
     * representation of NaNs, there aren't any non-NaN values that would be
     * mapped to FFFFFFFF. In fact, there is a range of unused values on both
     * ends of the uint32 space.
     */
    /* isnan() of a float tests the value widened to double, which is NaN exactly when the float is */
    if isnan(f as c_double) != 0 {
        0xFFFFFFFF
    } else {
        /* union { float f; uint32 i; } u; u.f = f; */
        let mut u_i: uint32 = f.to_bits();

        /* Check the sign bit */
        if (u_i & 0x80000000) != 0 {
            /*
             * Map the negative value to range 0-7FFFFFFF. This flips the sign
             * bit to 0 in the same instruction.
             */
            Assert!(f <= 0.0); /* can be -0 */
            u_i ^= 0xFFFFFFFF;
        } else {
            /* Map the positive value (or 0) to range 80000000-FFFFFFFF */
            u_i |= 0x80000000;
        }

        u_i
    }
}

/*
 * Compare the Z-order of points
 */
#[allow(unused_variables)] /* ssup, as in the C */
unsafe extern "C" fn gist_bbox_zorder_cmp(a: Datum, b: Datum, ssup: SortSupport) -> c_int {
    let p1: *mut Point = &raw mut (*DatumGetBoxP(a)).low;
    let p2: *mut Point = &raw mut (*DatumGetBoxP(b)).low;
    let z1: uint64;
    let z2: uint64;

    /*
     * Do a quick check for equality first. It's not clear if this is worth it
     * in general, but certainly is when used as tie-breaker with abbreviated
     * keys,
     */
    if (*p1).x == (*p2).x && (*p1).y == (*p2).y {
        return 0;
    }

    /* float8 arguments converted to float4 parameters: round to nearest, as the C does */
    z1 = point_zorder_internal((*p1).x as float4, (*p1).y as float4);
    z2 = point_zorder_internal((*p2).x as float4, (*p2).y as float4);
    if z1 > z2 {
        1
    } else if z1 < z2 {
        -1
    } else {
        0
    }
}

/*
 * Abbreviated version of Z-order comparison
 *
 * The abbreviated format is a Z-order value computed from the two 32-bit
 * floats.  Now that sizeof(Datum) is always 8, the 64-bit Z-order value
 * always fits fully in the abbreviated Datum.
 */
#[allow(unused_variables)] /* ssup, as in the C */
unsafe extern "C" fn gist_bbox_zorder_abbrev_convert(original: Datum, ssup: SortSupport) -> Datum {
    let p: *mut Point = &raw mut (*DatumGetBoxP(original)).low;
    let z: uint64;

    z = point_zorder_internal((*p).x as float4, (*p).y as float4);

    UInt64GetDatum(z)
}

/*
 * We never consider aborting the abbreviation.
 *
 * On 64-bit systems, the abbreviation is not lossy so it is always
 * worthwhile. (Perhaps it's not on 32-bit systems, but we don't bother
 * with logic to decide.)
 */
#[allow(unused_variables)] /* memtupcount and ssup, as in the C */
unsafe extern "C" fn gist_bbox_zorder_abbrev_abort(memtupcount: c_int, ssup: SortSupport) -> bool {
    false
}

/*
 * Sort support routine for fast GiST index build by sorting.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gist_point_sortsupport(fcinfo: FunctionCallInfo) -> Datum {
    let ssup: SortSupport = PG_GETARG_POINTER(fcinfo, 0) as SortSupport;

    if (*ssup).abbreviate {
        (*ssup).comparator = Some(ssup_datum_unsigned_cmp);
        (*ssup).abbrev_converter = Some(gist_bbox_zorder_abbrev_convert);
        (*ssup).abbrev_abort = Some(gist_bbox_zorder_abbrev_abort);
        (*ssup).abbrev_full_comparator = Some(gist_bbox_zorder_cmp);
    } else {
        (*ssup).comparator = Some(gist_bbox_zorder_cmp);
    }
    0 as Datum /* PG_RETURN_VOID() */
}
