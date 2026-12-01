/*-------------------------------------------------------------------------
 *
 * geo_spgist.rs
 *	  SP-GiST implementation of 4-dimensional quad tree over boxes
 *
 * This module provides SP-GiST implementation for boxes using quad tree
 * analogy in 4-dimensional space.  SP-GiST doesn't allow indexing of
 * overlapping objects.  We are making 2D objects never-overlapping in
 * 4D space.  This technique has some benefits compared to traditional
 * R-Tree which is implemented as GiST.  The performance tests reveal
 * that this technique especially beneficial with too much overlapping
 * objects, so called "spaghetti data".
 *
 * Unlike the original quad tree, we are splitting the tree into 16
 * quadrants in 4D space.  It is easier to imagine it as splitting space
 * two times into 4:
 *
 *				|	   |
 *				|	   |
 *				| -----+-----
 *				|	   |
 *				|	   |
 * -------------+-------------
 *				|
 *				|
 *				|
 *				|
 *				|
 *
 * We are using box datatype as the prefix, but we are treating them
 * as points in 4-dimensional space, because 2D boxes are not enough
 * to represent the quadrant boundaries in 4D space.  They however are
 * sufficient to point out the additional boundaries of the next
 * quadrant.
 *
 * We are using traversal values provided by SP-GiST to calculate and
 * to store the bounds of the quadrants, while traversing into the tree.
 * Traversal value has all the boundaries in the 4D space, and is capable
 * of transferring the required boundaries to the following traversal
 * values.  In conclusion, three things are necessary to calculate the
 * next traversal value:
 *
 *	(1) the traversal value of the parent
 *	(2) the quadrant of the current node
 *	(3) the prefix of the current node
 *
 * If we visualize them on our simplified drawing (see the drawing above);
 * transferred boundaries of (1) would be the outer axis, relevant part
 * of (2) would be the up right part of the other axis, and (3) would be
 * the inner axis.
 *
 * For example, consider the case of overlapping.  When recursion
 * descends deeper and deeper down the tree, all quadrants in
 * the current node will be checked for overlapping.  The boundaries
 * will be re-calculated for all quadrants.  Overlap check answers
 * the question: can any box from this quadrant overlap with the given
 * box?  If yes, then this quadrant will be walked.  If no, then this
 * quadrant will be skipped.
 *
 * This method provides restrictions for minimum and maximum values of
 * every dimension of every corner of the box on every level of the tree
 * except the root.  For the root node, we are setting the boundaries
 * that we don't yet have as infinity.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *			src/backend/utils/adt/geo_spgist.rs
 *
 * Ported from geo_spgist.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_double, c_int, c_void};
use core::mem::size_of;
use core::ptr::null_mut;

use pg_sys::libc::{hypot, memcpy};
use pg_sys::*;

pg_check_decl!(spg_box_quad_config(_));
pg_check_decl!(spg_box_quad_choose(_));
pg_check_decl!(spg_box_quad_picksplit(_));
pg_check_decl!(spg_box_quad_inner_consistent(_));
pg_check_decl!(spg_box_quad_leaf_consistent(_));
pg_check_decl!(spg_bbox_quad_config(_));
pg_check_decl!(spg_poly_quad_compress(_));

/*
 * Comparator for qsort
 *
 * We don't need to use the floating point macros in here, because this
 * is only going to be used in a place to effect the performance
 * of the index, not the correctness.
 */
/* Called from qsort: hence the C ABI. */
unsafe extern "C" fn compareDoubles(a: *const c_void, b: *const c_void) -> c_int {
    let x: float8 = *(a as *const float8);
    let y: float8 = *(b as *const float8);

    if x == y {
        return 0;
    }
    if x > y { 1 } else { -1 }
}

#[repr(C)]
struct Range {
    low: float8,
    high: float8,
}

#[repr(C)]
struct RangeBox {
    left: Range,
    right: Range,
}

#[repr(C)]
struct RectBox {
    range_box_x: RangeBox,
    range_box_y: RangeBox,
}

/*
 * Calculate the quadrant
 *
 * The quadrant is 8 bit unsigned integer with 4 least bits in use.
 * This function accepts BOXes as input.  They are not casted to
 * RangeBoxes, yet.  All 4 bits are set by comparing a corner of the box.
 * This makes 16 quadrants in total.
 */
unsafe fn getQuadrant(centroid: *mut BOX, inBox: *mut BOX) -> uint8 {
    let mut quadrant: uint8 = 0;

    if (*inBox).low.x > (*centroid).low.x {
        quadrant |= 0x8;
    }

    if (*inBox).high.x > (*centroid).high.x {
        quadrant |= 0x4;
    }

    if (*inBox).low.y > (*centroid).low.y {
        quadrant |= 0x2;
    }

    if (*inBox).high.y > (*centroid).high.y {
        quadrant |= 0x1;
    }

    quadrant
}

/*
 * Get RangeBox using BOX
 *
 * We are turning the BOX to our structures to emphasize their function
 * of representing points in 4D space.  It also is more convenient to
 * access the values with this structure.
 */
unsafe fn getRangeBox(box_: *mut BOX) -> *mut RangeBox {
    let range_box: *mut RangeBox = palloc_object::<RangeBox>();

    (*range_box).left.low = (*box_).low.x;
    (*range_box).left.high = (*box_).high.x;

    (*range_box).right.low = (*box_).low.y;
    (*range_box).right.high = (*box_).high.y;

    range_box
}

/*
 * Initialize the traversal value
 *
 * In the beginning, we don't have any restrictions.  We have to
 * initialize the struct to cover the whole 4D space.
 */
unsafe fn initRectBox() -> *mut RectBox {
    let rect_box: *mut RectBox = palloc_object::<RectBox>();
    let infinity: float8 = get_float8_infinity();

    (*rect_box).range_box_x.left.low = -infinity;
    (*rect_box).range_box_x.left.high = infinity;

    (*rect_box).range_box_x.right.low = -infinity;
    (*rect_box).range_box_x.right.high = infinity;

    (*rect_box).range_box_y.left.low = -infinity;
    (*rect_box).range_box_y.left.high = infinity;

    (*rect_box).range_box_y.right.low = -infinity;
    (*rect_box).range_box_y.right.high = infinity;

    rect_box
}

/*
 * Calculate the next traversal value
 *
 * All centroids are bounded by RectBox, but SP-GiST only keeps
 * boxes.  When we are traversing the tree, we must calculate RectBox,
 * using centroid and quadrant.
 */
unsafe fn nextRectBox(
    rect_box: *mut RectBox,
    centroid: *mut RangeBox,
    quadrant: uint8,
) -> *mut RectBox {
    let next_rect_box: *mut RectBox = palloc_object::<RectBox>();

    memcpy(
        next_rect_box as *mut c_void,
        rect_box as *const c_void,
        size_of::<RectBox>(),
    );

    /* quadrant is promoted to int for each & */
    if (quadrant as c_int & 0x8) != 0 {
        (*next_rect_box).range_box_x.left.low = (*centroid).left.low;
    } else {
        (*next_rect_box).range_box_x.left.high = (*centroid).left.low;
    }

    if (quadrant as c_int & 0x4) != 0 {
        (*next_rect_box).range_box_x.right.low = (*centroid).left.high;
    } else {
        (*next_rect_box).range_box_x.right.high = (*centroid).left.high;
    }

    if (quadrant as c_int & 0x2) != 0 {
        (*next_rect_box).range_box_y.left.low = (*centroid).right.low;
    } else {
        (*next_rect_box).range_box_y.left.high = (*centroid).right.low;
    }

    if (quadrant as c_int & 0x1) != 0 {
        (*next_rect_box).range_box_y.right.low = (*centroid).right.high;
    } else {
        (*next_rect_box).range_box_y.right.high = (*centroid).right.high;
    }

    next_rect_box
}

/* Can any range from range_box overlap with this argument? */
unsafe fn overlap2D(range_box: *mut RangeBox, query: *mut Range) -> bool {
    FPge((*range_box).right.high, (*query).low) && FPle((*range_box).left.low, (*query).high)
}

/* Can any rectangle from rect_box overlap with this argument? */
unsafe fn overlap4D(rect_box: *mut RectBox, query: *mut RangeBox) -> bool {
    overlap2D(&raw mut (*rect_box).range_box_x, &raw mut (*query).left)
        && overlap2D(&raw mut (*rect_box).range_box_y, &raw mut (*query).right)
}

/* Can any range from range_box contain this argument? */
unsafe fn contain2D(range_box: *mut RangeBox, query: *mut Range) -> bool {
    FPge((*range_box).right.high, (*query).high) && FPle((*range_box).left.low, (*query).low)
}

/* Can any rectangle from rect_box contain this argument? */
unsafe fn contain4D(rect_box: *mut RectBox, query: *mut RangeBox) -> bool {
    contain2D(&raw mut (*rect_box).range_box_x, &raw mut (*query).left)
        && contain2D(&raw mut (*rect_box).range_box_y, &raw mut (*query).right)
}

/* Can any range from range_box be contained by this argument? */
unsafe fn contained2D(range_box: *mut RangeBox, query: *mut Range) -> bool {
    FPle((*range_box).left.low, (*query).high)
        && FPge((*range_box).left.high, (*query).low)
        && FPle((*range_box).right.low, (*query).high)
        && FPge((*range_box).right.high, (*query).low)
}

/* Can any rectangle from rect_box be contained by this argument? */
unsafe fn contained4D(rect_box: *mut RectBox, query: *mut RangeBox) -> bool {
    contained2D(&raw mut (*rect_box).range_box_x, &raw mut (*query).left)
        && contained2D(&raw mut (*rect_box).range_box_y, &raw mut (*query).right)
}

/* Can any range from range_box to be lower than this argument? */
unsafe fn lower2D(range_box: *mut RangeBox, query: *mut Range) -> bool {
    FPlt((*range_box).left.low, (*query).low) && FPlt((*range_box).right.low, (*query).low)
}

/* Can any range from range_box not extend to the right side of the query? */
unsafe fn overLower2D(range_box: *mut RangeBox, query: *mut Range) -> bool {
    FPle((*range_box).left.low, (*query).high) && FPle((*range_box).right.low, (*query).high)
}

/* Can any range from range_box to be higher than this argument? */
unsafe fn higher2D(range_box: *mut RangeBox, query: *mut Range) -> bool {
    FPgt((*range_box).left.high, (*query).high) && FPgt((*range_box).right.high, (*query).high)
}

/* Can any range from range_box not extend to the left side of the query? */
unsafe fn overHigher2D(range_box: *mut RangeBox, query: *mut Range) -> bool {
    FPge((*range_box).left.high, (*query).low) && FPge((*range_box).right.high, (*query).low)
}

/* Can any rectangle from rect_box be left of this argument? */
unsafe fn left4D(rect_box: *mut RectBox, query: *mut RangeBox) -> bool {
    lower2D(&raw mut (*rect_box).range_box_x, &raw mut (*query).left)
}

/* Can any rectangle from rect_box does not extend the right of this argument? */
unsafe fn overLeft4D(rect_box: *mut RectBox, query: *mut RangeBox) -> bool {
    overLower2D(&raw mut (*rect_box).range_box_x, &raw mut (*query).left)
}

/* Can any rectangle from rect_box be right of this argument? */
unsafe fn right4D(rect_box: *mut RectBox, query: *mut RangeBox) -> bool {
    higher2D(&raw mut (*rect_box).range_box_x, &raw mut (*query).left)
}

/* Can any rectangle from rect_box does not extend the left of this argument? */
unsafe fn overRight4D(rect_box: *mut RectBox, query: *mut RangeBox) -> bool {
    overHigher2D(&raw mut (*rect_box).range_box_x, &raw mut (*query).left)
}

/* Can any rectangle from rect_box be below of this argument? */
unsafe fn below4D(rect_box: *mut RectBox, query: *mut RangeBox) -> bool {
    lower2D(&raw mut (*rect_box).range_box_y, &raw mut (*query).right)
}

/* Can any rectangle from rect_box does not extend above this argument? */
unsafe fn overBelow4D(rect_box: *mut RectBox, query: *mut RangeBox) -> bool {
    overLower2D(&raw mut (*rect_box).range_box_y, &raw mut (*query).right)
}

/* Can any rectangle from rect_box be above of this argument? */
unsafe fn above4D(rect_box: *mut RectBox, query: *mut RangeBox) -> bool {
    higher2D(&raw mut (*rect_box).range_box_y, &raw mut (*query).right)
}

/* Can any rectangle from rect_box does not extend below of this argument? */
unsafe fn overAbove4D(rect_box: *mut RectBox, query: *mut RangeBox) -> bool {
    overHigher2D(&raw mut (*rect_box).range_box_y, &raw mut (*query).right)
}

/* Lower bound for the distance between point and rect_box */
unsafe fn pointToRectBoxDistance(point: *mut Point, rect_box: *mut RectBox) -> c_double {
    let dx: c_double;
    let dy: c_double;

    if (*point).x < (*rect_box).range_box_x.left.low {
        dx = (*rect_box).range_box_x.left.low - (*point).x;
    } else if (*point).x > (*rect_box).range_box_x.right.high {
        dx = (*point).x - (*rect_box).range_box_x.right.high;
    } else {
        dx = 0 as c_double;
    }

    if (*point).y < (*rect_box).range_box_y.left.low {
        dy = (*rect_box).range_box_y.left.low - (*point).y;
    } else if (*point).y > (*rect_box).range_box_y.right.high {
        dy = (*point).y - (*rect_box).range_box_y.right.high;
    } else {
        dy = 0 as c_double;
    }

    hypot(dx, dy)
}

/*
 * SP-GiST config function
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn spg_box_quad_config(fcinfo: FunctionCallInfo) -> Datum {
    let cfg: *mut spgConfigOut = PG_GETARG_POINTER(fcinfo, 1) as *mut spgConfigOut;

    /* the int constants are converted to Oid by the assignments */
    (*cfg).prefixType = BOXOID as Oid;
    (*cfg).labelType = VOIDOID as Oid; /* We don't need node labels. */
    (*cfg).canReturnData = true;
    (*cfg).longValuesOK = false;

    /* PG_RETURN_VOID() */
    0 as Datum
}

/*
 * SP-GiST choose function
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn spg_box_quad_choose(fcinfo: FunctionCallInfo) -> Datum {
    let in_: *mut spgChooseIn = PG_GETARG_POINTER(fcinfo, 0) as *mut spgChooseIn;
    let out: *mut spgChooseOut = PG_GETARG_POINTER(fcinfo, 1) as *mut spgChooseOut;
    let centroid: *mut BOX = DatumGetBoxP((*in_).prefixDatum);
    let box_: *mut BOX = DatumGetBoxP((*in_).leafDatum);

    (*out).resultType = spgMatchNode;
    (*out).result.matchNode.restDatum = BoxPGetDatum(box_);

    /* nodeN will be set by core, when allTheSame. */
    if !(*in_).allTheSame {
        /* the uint8 quadrant is converted to int by the assignment */
        (*out).result.matchNode.nodeN = getQuadrant(centroid, box_) as c_int;
    }

    /* PG_RETURN_VOID() */
    0 as Datum
}

/*
 * SP-GiST pick-split function
 *
 * It splits a list of boxes into quadrants by choosing a central 4D
 * point as the median of the coordinates of the boxes.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn spg_box_quad_picksplit(fcinfo: FunctionCallInfo) -> Datum {
    let in_: *mut spgPickSplitIn = PG_GETARG_POINTER(fcinfo, 0) as *mut spgPickSplitIn;
    let out: *mut spgPickSplitOut = PG_GETARG_POINTER(fcinfo, 1) as *mut spgPickSplitOut;
    let centroid: *mut BOX;
    let median: c_int;
    let mut i: c_int;
    /* the int count is converted to size_t by each palloc_array */
    let lowXs: *mut float8 = palloc_array::<float8>((*in_).nTuples as Size);
    let highXs: *mut float8 = palloc_array::<float8>((*in_).nTuples as Size);
    let lowYs: *mut float8 = palloc_array::<float8>((*in_).nTuples as Size);
    let highYs: *mut float8 = palloc_array::<float8>((*in_).nTuples as Size);

    /* Calculate median of all 4D coordinates */
    i = 0;
    while i < (*in_).nTuples {
        let box_: *mut BOX = DatumGetBoxP(*(*in_).datums.offset(i as isize));

        *lowXs.offset(i as isize) = (*box_).low.x;
        *highXs.offset(i as isize) = (*box_).high.x;
        *lowYs.offset(i as isize) = (*box_).low.y;
        *highYs.offset(i as isize) = (*box_).high.y;
        i += 1;
    }

    /* the int count is converted to size_t for each call */
    qsort(
        lowXs,
        (*in_).nTuples as usize,
        size_of::<float8>(),
        compareDoubles,
    );
    qsort(
        highXs,
        (*in_).nTuples as usize,
        size_of::<float8>(),
        compareDoubles,
    );
    qsort(
        lowYs,
        (*in_).nTuples as usize,
        size_of::<float8>(),
        compareDoubles,
    );
    qsort(
        highYs,
        (*in_).nTuples as usize,
        size_of::<float8>(),
        compareDoubles,
    );

    median = (*in_).nTuples / 2;

    centroid = palloc_object::<BOX>();

    (*centroid).low.x = *lowXs.offset(median as isize);
    (*centroid).high.x = *highXs.offset(median as isize);
    (*centroid).low.y = *lowYs.offset(median as isize);
    (*centroid).high.y = *highYs.offset(median as isize);

    /* Fill the output */
    (*out).hasPrefix = true;
    (*out).prefixDatum = BoxPGetDatum(centroid);

    (*out).nNodes = 16;
    (*out).nodeLabels = null_mut(); /* We don't need node labels. */

    /* the int count is converted to size_t */
    (*out).mapTuplesToNodes = palloc_array::<c_int>((*in_).nTuples as Size);
    (*out).leafTupleDatums = palloc_array::<Datum>((*in_).nTuples as Size);

    /*
     * Assign ranges to corresponding nodes according to quadrants relative to
     * the "centroid" range
     */
    i = 0;
    while i < (*in_).nTuples {
        let box_: *mut BOX = DatumGetBoxP(*(*in_).datums.offset(i as isize));
        let quadrant: uint8 = getQuadrant(centroid, box_);

        *(*out).leafTupleDatums.offset(i as isize) = BoxPGetDatum(box_);
        /* the uint8 quadrant is converted to int by the assignment */
        *(*out).mapTuplesToNodes.offset(i as isize) = quadrant as c_int;
        i += 1;
    }

    /* PG_RETURN_VOID() */
    0 as Datum
}

/*
 * Check if result of consistent method based on bounding box is exact.
 */
fn is_bounding_box_test_exact(strategy: StrategyNumber) -> bool {
    /*
     * strategy is promoted to int for the switch, whose cases return true
     * and whose default returns false.
     */
    matches!(
        strategy as c_int,
        RTLeftStrategyNumber
            | RTOverLeftStrategyNumber
            | RTOverRightStrategyNumber
            | RTRightStrategyNumber
            | RTOverBelowStrategyNumber
            | RTBelowStrategyNumber
            | RTAboveStrategyNumber
            | RTOverAboveStrategyNumber
    )
}

/*
 * Get bounding box for ScanKey.
 */
unsafe fn spg_box_quad_get_scankey_bbox(sk: ScanKey, recheck: *mut bool) -> *mut BOX {
    pg_func!(spg_box_quad_get_scankey_bbox);

    /* the int constants are converted to Oid for the comparisons */
    match (*sk).sk_subtype {
        t if t == BOXOID as Oid => DatumGetBoxP((*sk).sk_argument),

        t if t == POLYGONOID as Oid => {
            if !recheck.is_null() && !is_bounding_box_test_exact((*sk).sk_strategy) {
                *recheck = true;
            }
            &raw mut (*DatumGetPolygonP((*sk).sk_argument)).boundbox
        }

        _ => {
            /* the Oid is passed to %d as the C passes it, an unsigned int */
            elog!(
                ERROR,
                "unrecognized scankey subtype: %d",
                (*sk).sk_subtype as c_int
            );
            /* return NULL; (unreachable after elog(ERROR)) */
        }
    }
}

/*
 * SP-GiST inner consistent function
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn spg_box_quad_inner_consistent(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(spg_box_quad_inner_consistent);
    let in_: *mut spgInnerConsistentIn = PG_GETARG_POINTER(fcinfo, 0) as *mut spgInnerConsistentIn;
    let out: *mut spgInnerConsistentOut =
        PG_GETARG_POINTER(fcinfo, 1) as *mut spgInnerConsistentOut;
    let mut i: c_int;
    let old_ctx: MemoryContext;
    let rect_box: *mut RectBox;
    let mut quadrant: uint8;
    let centroid: *mut RangeBox;
    let queries: *mut *mut RangeBox;

    /*
     * We are saving the traversal value or initialize it an unbounded one, if
     * we have just begun to walk the tree.
     */
    if !(*in_).traversalValue.is_null() {
        rect_box = (*in_).traversalValue as *mut RectBox;
    } else {
        rect_box = initRectBox();
    }

    if (*in_).allTheSame {
        /* Report that all nodes should be visited */
        (*out).nNodes = (*in_).nNodes;
        /* the int count is converted to size_t */
        (*out).nodeNumbers = palloc_array::<c_int>((*in_).nNodes as Size);
        i = 0;
        while i < (*in_).nNodes {
            *(*out).nodeNumbers.offset(i as isize) = i;
            i += 1;
        }

        if (*in_).norderbys > 0 && (*in_).nNodes > 0 {
            /* the int count is converted to size_t */
            let distances: *mut c_double = palloc_array::<c_double>((*in_).norderbys as Size);
            let mut j: c_int;

            j = 0;
            while j < (*in_).norderbys {
                let pt: *mut Point =
                    DatumGetPointP((*(*in_).orderbys.offset(j as isize)).sk_argument);

                *distances.offset(j as isize) = pointToRectBoxDistance(pt, rect_box);
                j += 1;
            }

            /* the int count is converted to size_t */
            (*out).distances = palloc_array::<*mut c_double>((*in_).nNodes as Size);
            *(*out).distances.offset(0) = distances;

            i = 1;
            while i < (*in_).nNodes {
                /* the int count is converted to size_t */
                *(*out).distances.offset(i as isize) =
                    palloc_array::<c_double>((*in_).norderbys as Size);
                /* sizeof(double) * in->norderbys is computed in size_t */
                memcpy(
                    *(*out).distances.offset(i as isize) as *mut c_void,
                    distances as *const c_void,
                    size_of::<c_double>().wrapping_mul((*in_).norderbys as usize),
                );
                i += 1;
            }
        }

        /* PG_RETURN_VOID() */
        return 0 as Datum;
    }

    /*
     * We are casting the prefix and queries to RangeBoxes for ease of the
     * following operations.
     */
    centroid = getRangeBox(DatumGetBoxP((*in_).prefixDatum));
    /* the int count is converted to size_t */
    queries = palloc_array::<*mut RangeBox>((*in_).nkeys as Size);
    i = 0;
    while i < (*in_).nkeys {
        let box_: *mut BOX =
            spg_box_quad_get_scankey_bbox((*in_).scankeys.offset(i as isize), null_mut());

        *queries.offset(i as isize) = getRangeBox(box_);
        i += 1;
    }

    /* Allocate enough memory for nodes */
    (*out).nNodes = 0;
    /* the int counts are converted to size_t */
    (*out).nodeNumbers = palloc_array::<c_int>((*in_).nNodes as Size);
    (*out).traversalValues = palloc_array::<*mut c_void>((*in_).nNodes as Size);
    if (*in_).norderbys > 0 {
        (*out).distances = palloc_array::<*mut c_double>((*in_).nNodes as Size);
    }

    /*
     * We switch memory context, because we want to allocate memory for new
     * traversal values (next_rect_box) and pass these pieces of memory to
     * further call of this function.
     */
    old_ctx = MemoryContextSwitchTo((*in_).traversalMemoryContext);

    /*
     * quadrant is promoted to int for the comparison; the increment wraps
     * at 256 as the uint8 does in C.
     */
    quadrant = 0;
    while (quadrant as c_int) < (*in_).nNodes {
        let next_rect_box: *mut RectBox = nextRectBox(rect_box, centroid, quadrant);
        let mut flag: bool = true;

        i = 0;
        while i < (*in_).nkeys {
            let strategy: StrategyNumber = (*(*in_).scankeys.offset(i as isize)).sk_strategy;

            /* strategy is promoted to int for the switch */
            match strategy as c_int {
                RTOverlapStrategyNumber => {
                    flag = overlap4D(next_rect_box, *queries.offset(i as isize));
                }

                RTContainsStrategyNumber => {
                    flag = contain4D(next_rect_box, *queries.offset(i as isize));
                }

                RTSameStrategyNumber | RTContainedByStrategyNumber => {
                    flag = contained4D(next_rect_box, *queries.offset(i as isize));
                }

                RTLeftStrategyNumber => {
                    flag = left4D(next_rect_box, *queries.offset(i as isize));
                }

                RTOverLeftStrategyNumber => {
                    flag = overLeft4D(next_rect_box, *queries.offset(i as isize));
                }

                RTRightStrategyNumber => {
                    flag = right4D(next_rect_box, *queries.offset(i as isize));
                }

                RTOverRightStrategyNumber => {
                    flag = overRight4D(next_rect_box, *queries.offset(i as isize));
                }

                RTAboveStrategyNumber => {
                    flag = above4D(next_rect_box, *queries.offset(i as isize));
                }

                RTOverAboveStrategyNumber => {
                    flag = overAbove4D(next_rect_box, *queries.offset(i as isize));
                }

                RTBelowStrategyNumber => {
                    flag = below4D(next_rect_box, *queries.offset(i as isize));
                }

                RTOverBelowStrategyNumber => {
                    flag = overBelow4D(next_rect_box, *queries.offset(i as isize));
                }

                _ => {
                    /* strategy is promoted to int for %d */
                    elog!(ERROR, "unrecognized strategy: %d", strategy as c_int);
                }
            }

            /* If any check is failed, we have found our answer. */
            if !flag {
                break;
            }
            i += 1;
        }

        if flag {
            *(*out).traversalValues.offset((*out).nNodes as isize) = next_rect_box as *mut c_void;
            /* the uint8 quadrant is converted to int by the assignment */
            *(*out).nodeNumbers.offset((*out).nNodes as isize) = quadrant as c_int;

            if (*in_).norderbys > 0 {
                /* the int count is converted to size_t */
                let distances: *mut c_double = palloc_array::<c_double>((*in_).norderbys as Size);
                let mut j: c_int;

                *(*out).distances.offset((*out).nNodes as isize) = distances;

                j = 0;
                while j < (*in_).norderbys {
                    let pt: *mut Point =
                        DatumGetPointP((*(*in_).orderbys.offset(j as isize)).sk_argument);

                    *distances.offset(j as isize) = pointToRectBoxDistance(pt, next_rect_box);
                    j += 1;
                }
            }

            (*out).nNodes += 1;
        } else {
            /*
             * If this node is not selected, we don't need to keep the next
             * traversal value in the memory context.
             */
            pfree(next_rect_box as *mut c_void);
        }
        quadrant = quadrant.wrapping_add(1);
    }

    /* Switch back */
    MemoryContextSwitchTo(old_ctx);

    /* PG_RETURN_VOID() */
    0 as Datum
}

/*
 * SP-GiST inner consistent function
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn spg_box_quad_leaf_consistent(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(spg_box_quad_leaf_consistent);
    let in_: *mut spgLeafConsistentIn = PG_GETARG_POINTER(fcinfo, 0) as *mut spgLeafConsistentIn;
    let out: *mut spgLeafConsistentOut = PG_GETARG_POINTER(fcinfo, 1) as *mut spgLeafConsistentOut;
    let leaf: Datum = (*in_).leafDatum;
    let mut flag: bool = true;
    let mut i: c_int;

    /* All tests are exact. */
    (*out).recheck = false;

    /*
     * Don't return leafValue unless told to; this is used for both box and
     * polygon opclasses, and in the latter case the leaf datum is not even of
     * the right type to return.
     */
    if (*in_).returnData {
        (*out).leafValue = leaf;
    }

    /* Perform the required comparison(s) */
    i = 0;
    while i < (*in_).nkeys {
        let strategy: StrategyNumber = (*(*in_).scankeys.offset(i as isize)).sk_strategy;
        let box_: *mut BOX = spg_box_quad_get_scankey_bbox(
            (*in_).scankeys.offset(i as isize),
            &raw mut (*out).recheck,
        );
        let query: Datum = BoxPGetDatum(box_);

        /* strategy is promoted to int for the switch */
        match strategy as c_int {
            RTOverlapStrategyNumber => {
                flag = DatumGetBool(DirectFunctionCall2(box_overlap, leaf, query));
            }

            RTContainsStrategyNumber => {
                flag = DatumGetBool(DirectFunctionCall2(box_contain, leaf, query));
            }

            RTContainedByStrategyNumber => {
                flag = DatumGetBool(DirectFunctionCall2(box_contained, leaf, query));
            }

            RTSameStrategyNumber => {
                flag = DatumGetBool(DirectFunctionCall2(box_same, leaf, query));
            }

            RTLeftStrategyNumber => {
                flag = DatumGetBool(DirectFunctionCall2(box_left, leaf, query));
            }

            RTOverLeftStrategyNumber => {
                flag = DatumGetBool(DirectFunctionCall2(box_overleft, leaf, query));
            }

            RTRightStrategyNumber => {
                flag = DatumGetBool(DirectFunctionCall2(box_right, leaf, query));
            }

            RTOverRightStrategyNumber => {
                flag = DatumGetBool(DirectFunctionCall2(box_overright, leaf, query));
            }

            RTAboveStrategyNumber => {
                flag = DatumGetBool(DirectFunctionCall2(box_above, leaf, query));
            }

            RTOverAboveStrategyNumber => {
                flag = DatumGetBool(DirectFunctionCall2(box_overabove, leaf, query));
            }

            RTBelowStrategyNumber => {
                flag = DatumGetBool(DirectFunctionCall2(box_below, leaf, query));
            }

            RTOverBelowStrategyNumber => {
                flag = DatumGetBool(DirectFunctionCall2(box_overbelow, leaf, query));
            }

            _ => {
                /* strategy is promoted to int for %d */
                elog!(ERROR, "unrecognized strategy: %d", strategy as c_int);
            }
        }

        /* If any check is failed, we have found our answer. */
        if !flag {
            break;
        }
        i += 1;
    }

    if flag && (*in_).norderbys > 0 {
        let distfnoid: Oid = (*(*in_).orderbys.offset(0)).sk_func.fn_oid;

        (*out).distances =
            spg_key_orderbys_distances(leaf, false, (*in_).orderbys, (*in_).norderbys);

        /* Recheck is necessary when computing distance to polygon */
        /* the int constant is converted to Oid for the comparison */
        (*out).recheckDistances = distfnoid == F_DIST_POLYP as Oid;
    }

    BoolGetDatum(flag)
}

/*
 * SP-GiST config function for 2-D types that are lossy represented by their
 * bounding boxes
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn spg_bbox_quad_config(fcinfo: FunctionCallInfo) -> Datum {
    let cfg: *mut spgConfigOut = PG_GETARG_POINTER(fcinfo, 1) as *mut spgConfigOut;

    /* the int constants are converted to Oid by the assignments */
    (*cfg).prefixType = BOXOID as Oid; /* A type represented by its bounding box */
    (*cfg).labelType = VOIDOID as Oid; /* We don't need node labels. */
    (*cfg).leafType = BOXOID as Oid;
    (*cfg).canReturnData = false;
    (*cfg).longValuesOK = false;

    /* PG_RETURN_VOID() */
    0 as Datum
}

/*
 * SP-GiST compress function for polygons
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn spg_poly_quad_compress(fcinfo: FunctionCallInfo) -> Datum {
    let polygon: *mut POLYGON = PG_GETARG_POLYGON_P(fcinfo, 0);
    let box_: *mut BOX;

    box_ = palloc_object::<BOX>();
    *box_ = (*polygon).boundbox;

    /* PG_RETURN_BOX_P(box) */
    BoxPGetDatum(box_)
}
