/*-------------------------------------------------------------------------
 *
 * spgquadtreeproc.rs
 *	  implementation of quad tree over points for SP-GiST
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *			src/backend/access/spgist/spgquadtreeproc.rs
 *
 * Ported from spgquadtreeproc.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_double, c_int, c_void};
use core::mem::zeroed;
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(spg_quad_config(_));
pg_check_decl!(spg_quad_choose(_));
pg_check_decl!(spg_quad_picksplit(_));
pg_check_decl!(spg_quad_inner_consistent(_));
pg_check_decl!(spg_quad_leaf_consistent(_));

#[unsafe(no_mangle)]
pub unsafe extern "C" fn spg_quad_config(fcinfo: FunctionCallInfo) -> Datum {
    /*
     * #ifdef NOT_USED
     *	spgConfigIn *cfgin = (spgConfigIn *) PG_GETARG_POINTER(0);
     * #endif
     */
    let cfg: *mut spgConfigOut = PG_GETARG_POINTER(fcinfo, 1) as *mut spgConfigOut;

    (*cfg).prefixType = POINTOID as Oid;
    (*cfg).labelType = VOIDOID as Oid; /* we don't need node labels */
    (*cfg).canReturnData = true;
    (*cfg).longValuesOK = false;
    /* PG_RETURN_VOID() */
    0 as Datum
}

/*
 * #define SPTEST(f, x, y) \
 *	DatumGetBool(DirectFunctionCall2(f, PointPGetDatum(x), PointPGetDatum(y)))
 */
unsafe fn SPTEST(
    f: unsafe extern "C" fn(FunctionCallInfo) -> Datum,
    x: *mut Point,
    y: *mut Point,
) -> bool {
    DatumGetBool(DirectFunctionCall2(f, PointPGetDatum(x), PointPGetDatum(y)))
}

/*
 * Compare one coordinate of a point against that of the centroid
 */
unsafe fn getAxisSide(tst: float8, centroid: float8) -> c_int {
    pg_func!(getAxisSide);
    /*
     * Test FPeq first so that points on a centroid axis get the same result
     * as getQuadrant.
     */
    if FPeq(tst, centroid) {
        return 0;
    }
    if FPgt(tst, centroid) {
        return 1;
    }
    if FPlt(tst, centroid) {
        return -1;
    }
    /* fall back to exact comparison */
    if tst > centroid {
        return 1;
    }
    if tst < centroid {
        return -1;
    }

    elog!(ERROR, "getQuadrant: impossible case");
    /* return 0; elog(ERROR) does not return */
}

/*
 * Determine which quadrant a point falls into, relative to the centroid.
 *
 * Quadrants are identified like this:
 *
 *	 4	|  1
 *	----+-----
 *	 3	|  2
 *
 * Points on one of the axes are taken to lie in the lowest-numbered
 * adjacent quadrant.
 */
unsafe fn getQuadrant(centroid: *mut Point, tst: *mut Point) -> int16 {
    let xside: c_int;
    let yside: c_int;

    if (SPTEST(point_above, tst, centroid) || SPTEST(point_horiz, tst, centroid))
        && (SPTEST(point_right, tst, centroid) || SPTEST(point_vert, tst, centroid))
    {
        return 1;
    }

    if SPTEST(point_below, tst, centroid)
        && (SPTEST(point_right, tst, centroid) || SPTEST(point_vert, tst, centroid))
    {
        return 2;
    }

    if (SPTEST(point_below, tst, centroid) || SPTEST(point_horiz, tst, centroid))
        && SPTEST(point_left, tst, centroid)
    {
        return 3;
    }

    if SPTEST(point_above, tst, centroid) && SPTEST(point_left, tst, centroid) {
        return 4;
    }

    /*
     * The fuzzy tests above can all fail on one axis, because FPeq() rounds a
     * difference while FPlt() and FPgt() round a sum.  Compare exactly only
     * on that axis.  On the other axis, keep the result of the fuzzy tests,
     * because searches route by that result too.
     */
    xside = getAxisSide((*tst).x, (*centroid).x);
    yside = getAxisSide((*tst).y, (*centroid).y);

    if xside >= 0 {
        return if yside >= 0 { 1 } else { 2 };
    }
    if yside <= 0 { 3 } else { 4 }
}

/* Returns bounding box of a given quadrant inside given bounding box */
unsafe fn getQuadrantArea(bbox: *mut BOX, centroid: *mut Point, quadrant: c_int) -> *mut BOX {
    let result: *mut BOX = palloc_object::<BOX>();

    match quadrant {
        1 => {
            (*result).high = (*bbox).high;
            (*result).low = *centroid;
        }
        2 => {
            (*result).high.x = (*bbox).high.x;
            (*result).high.y = (*centroid).y;
            (*result).low.x = (*centroid).x;
            (*result).low.y = (*bbox).low.y;
        }
        3 => {
            (*result).high = *centroid;
            (*result).low = (*bbox).low;
        }
        4 => {
            (*result).high.x = (*centroid).x;
            (*result).high.y = (*bbox).high.y;
            (*result).low.x = (*bbox).low.x;
            (*result).low.y = (*centroid).y;
        }
        _ => {}
    }

    result
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn spg_quad_choose(fcinfo: FunctionCallInfo) -> Datum {
    let in_: *mut spgChooseIn = PG_GETARG_POINTER(fcinfo, 0) as *mut spgChooseIn;
    let out: *mut spgChooseOut = PG_GETARG_POINTER(fcinfo, 1) as *mut spgChooseOut;
    let inPoint: *mut Point = DatumGetPointP((*in_).datum);
    let centroid: *mut Point;

    if (*in_).allTheSame {
        (*out).resultType = spgMatchNode;
        /* nodeN will be set by core */
        (*out).result.matchNode.levelAdd = 0;
        (*out).result.matchNode.restDatum = PointPGetDatum(inPoint);
        /* PG_RETURN_VOID() */
        return 0 as Datum;
    }

    Assert!((*in_).hasPrefix);
    centroid = DatumGetPointP((*in_).prefixDatum);

    Assert!((*in_).nNodes == 4);

    (*out).resultType = spgMatchNode;
    (*out).result.matchNode.nodeN = getQuadrant(centroid, inPoint) as c_int - 1;
    (*out).result.matchNode.levelAdd = 0;
    (*out).result.matchNode.restDatum = PointPGetDatum(inPoint);

    /* PG_RETURN_VOID() */
    0 as Datum
}

#[cfg(USE_MEDIAN)]
unsafe extern "C" fn x_cmp(a: *const c_void, b: *const c_void, _arg: *mut c_void) -> c_int {
    let pa: *mut Point = *(a as *const *mut Point);
    let pb: *mut Point = *(b as *const *mut Point);

    if (*pa).x == (*pb).x {
        return 0;
    }
    if (*pa).x > (*pb).x { 1 } else { -1 }
}

#[cfg(USE_MEDIAN)]
unsafe extern "C" fn y_cmp(a: *const c_void, b: *const c_void, _arg: *mut c_void) -> c_int {
    let pa: *mut Point = *(a as *const *mut Point);
    let pb: *mut Point = *(b as *const *mut Point);

    if (*pa).y == (*pb).y {
        return 0;
    }
    if (*pa).y > (*pb).y { 1 } else { -1 }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn spg_quad_picksplit(fcinfo: FunctionCallInfo) -> Datum {
    let in_: *mut spgPickSplitIn = PG_GETARG_POINTER(fcinfo, 0) as *mut spgPickSplitIn;
    let out: *mut spgPickSplitOut = PG_GETARG_POINTER(fcinfo, 1) as *mut spgPickSplitOut;
    let mut i: c_int;
    let centroid: *mut Point;

    #[cfg(USE_MEDIAN)]
    {
        /* Use the median values of x and y as the centroid point */
        let sorted: *mut *mut Point;

        sorted = palloc_array::<*mut Point>((*in_).nTuples as Size);
        i = 0;
        while i < (*in_).nTuples {
            *sorted.offset(i as isize) = DatumGetPointP(*(*in_).datums.offset(i as isize));
            i += 1;
        }

        centroid = palloc_object::<Point>();

        /*
         * qsort(sorted, in->nTuples, sizeof(*sorted), x_cmp): the C passes a
         * comparator of three parameters where qsort() takes one of two, so
         * the third is never read.  The cast is the C's implicit one.
         */
        qsort(
            sorted,
            (*in_).nTuples as Size,
            core::mem::size_of::<*mut Point>(),
            core::mem::transmute::<
                unsafe extern "C" fn(*const c_void, *const c_void, *mut c_void) -> c_int,
                unsafe extern "C" fn(*const c_void, *const c_void) -> c_int,
            >(x_cmp),
        );
        (*centroid).x = (**sorted.offset(((*in_).nTuples >> 1) as isize)).x;
        qsort(
            sorted,
            (*in_).nTuples as Size,
            core::mem::size_of::<*mut Point>(),
            core::mem::transmute::<
                unsafe extern "C" fn(*const c_void, *const c_void, *mut c_void) -> c_int,
                unsafe extern "C" fn(*const c_void, *const c_void) -> c_int,
            >(y_cmp),
        );
        (*centroid).y = (**sorted.offset(((*in_).nTuples >> 1) as isize)).y;
    }
    #[cfg(not(USE_MEDIAN))]
    {
        /* Use the average values of x and y as the centroid point */
        centroid = palloc0_object::<Point>();

        i = 0;
        while i < (*in_).nTuples {
            (*centroid).x += (*DatumGetPointP(*(*in_).datums.offset(i as isize))).x;
            (*centroid).y += (*DatumGetPointP(*(*in_).datums.offset(i as isize))).y;
            i += 1;
        }

        (*centroid).x /= (*in_).nTuples as c_double;
        (*centroid).y /= (*in_).nTuples as c_double;
    }

    (*out).hasPrefix = true;
    (*out).prefixDatum = PointPGetDatum(centroid);

    (*out).nNodes = 4;
    (*out).nodeLabels = null_mut(); /* we don't need node labels */

    (*out).mapTuplesToNodes = palloc_array::<c_int>((*in_).nTuples as Size);
    (*out).leafTupleDatums = palloc_array::<Datum>((*in_).nTuples as Size);

    i = 0;
    while i < (*in_).nTuples {
        let p: *mut Point = DatumGetPointP(*(*in_).datums.offset(i as isize));
        let quadrant: c_int = getQuadrant(centroid, p) as c_int - 1;

        *(*out).leafTupleDatums.offset(i as isize) = PointPGetDatum(p);
        *(*out).mapTuplesToNodes.offset(i as isize) = quadrant;
        i += 1;
    }

    /* PG_RETURN_VOID() */
    0 as Datum
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn spg_quad_inner_consistent(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(spg_quad_inner_consistent);
    let in_: *mut spgInnerConsistentIn = PG_GETARG_POINTER(fcinfo, 0) as *mut spgInnerConsistentIn;
    let out: *mut spgInnerConsistentOut =
        PG_GETARG_POINTER(fcinfo, 1) as *mut spgInnerConsistentOut;
    let centroid: *mut Point;
    let mut infbbox: BOX = zeroed(); /* uninitialized in the C */
    let mut bbox: *mut BOX = null_mut();
    let mut which: c_int;
    let mut i: c_int;

    Assert!((*in_).hasPrefix);
    centroid = DatumGetPointP((*in_).prefixDatum);

    /*
     * When ordering scan keys are specified, we've to calculate distance for
     * them.  In order to do that, we need calculate bounding boxes for all
     * children nodes.  Calculation of those bounding boxes on non-zero level
     * require knowledge of bounding box of upper node.  So, we save bounding
     * boxes to traversalValues.
     */
    if (*in_).norderbys > 0 {
        (*out).distances = palloc_array::<*mut c_double>((*in_).nNodes as Size);
        (*out).traversalValues = palloc_array::<*mut c_void>((*in_).nNodes as Size);

        if (*in_).level == 0 {
            let inf: c_double = get_float8_infinity();

            infbbox.high.x = inf;
            infbbox.high.y = inf;
            infbbox.low.x = -inf;
            infbbox.low.y = -inf;
            bbox = &raw mut infbbox;
        } else {
            bbox = (*in_).traversalValue as *mut BOX;
            Assert!(!bbox.is_null());
        }
    }

    if (*in_).allTheSame {
        /* Report that all nodes should be visited */
        (*out).nNodes = (*in_).nNodes;
        (*out).nodeNumbers = palloc_array::<c_int>((*in_).nNodes as Size);
        i = 0;
        while i < (*in_).nNodes {
            *(*out).nodeNumbers.offset(i as isize) = i;

            if (*in_).norderbys > 0 {
                let oldCtx: MemoryContext = MemoryContextSwitchTo((*in_).traversalMemoryContext);

                /* Use parent quadrant box as traversalValue */
                let quadrant: *mut BOX = box_copy(bbox);

                MemoryContextSwitchTo(oldCtx);

                *(*out).traversalValues.offset(i as isize) = quadrant as *mut c_void;
                *(*out).distances.offset(i as isize) = spg_key_orderbys_distances(
                    BoxPGetDatum(quadrant),
                    false,
                    (*in_).orderbys,
                    (*in_).norderbys,
                );
            }
            i += 1;
        }
        /* PG_RETURN_VOID() */
        return 0 as Datum;
    }

    Assert!((*in_).nNodes == 4);

    /* "which" is a bitmask of quadrants that satisfy all constraints */
    which = (1 << 1) | (1 << 2) | (1 << 3) | (1 << 4);

    i = 0;
    while i < (*in_).nkeys {
        let query: *mut Point = DatumGetPointP((*(*in_).scankeys.offset(i as isize)).sk_argument);
        let boxQuery: *mut BOX;

        match (*(*in_).scankeys.offset(i as isize)).sk_strategy as c_int {
            RTLeftStrategyNumber => {
                if SPTEST(point_right, centroid, query) {
                    which &= (1 << 3) | (1 << 4);
                }
            }
            RTRightStrategyNumber => {
                if SPTEST(point_left, centroid, query) {
                    which &= (1 << 1) | (1 << 2);
                }
            }
            RTSameStrategyNumber => {
                /* getQuadrant() gives 1 to 4 */
                which &= 1 << getQuadrant(centroid, query) as c_int;
            }
            RTBelowStrategyNumber | RTOldBelowStrategyNumber => {
                if SPTEST(point_above, centroid, query) {
                    which &= (1 << 2) | (1 << 3);
                }
            }
            RTAboveStrategyNumber | RTOldAboveStrategyNumber => {
                if SPTEST(point_below, centroid, query) {
                    which &= (1 << 1) | (1 << 4);
                }
            }
            RTContainedByStrategyNumber => {
                /*
                 * For this operator, the query is a box not a point.  We
                 * cheat to the extent of assuming that DatumGetPointP won't
                 * do anything that would be bad for a pointer-to-box.
                 */
                boxQuery = DatumGetBoxP((*(*in_).scankeys.offset(i as isize)).sk_argument);

                if DatumGetBool(DirectFunctionCall2(
                    box_contain_pt,
                    PointerGetDatum(boxQuery),
                    PointerGetDatum(centroid),
                )) {
                    /* centroid is in box, so all quadrants are OK */
                } else {
                    /* identify quadrant(s) containing all corners of box */
                    let mut p: Point;
                    let mut r: c_int = 0;

                    p = (*boxQuery).low;
                    r |= 1 << getQuadrant(centroid, &raw mut p) as c_int;
                    p.y = (*boxQuery).high.y;
                    r |= 1 << getQuadrant(centroid, &raw mut p) as c_int;
                    p = (*boxQuery).high;
                    r |= 1 << getQuadrant(centroid, &raw mut p) as c_int;
                    p.y = (*boxQuery).low.y;
                    r |= 1 << getQuadrant(centroid, &raw mut p) as c_int;

                    which &= r;
                }
            }
            _ => {
                elog!(
                    ERROR,
                    "unrecognized strategy number: %d",
                    (*(*in_).scankeys.offset(i as isize)).sk_strategy as c_int
                );
            }
        }

        if which == 0 {
            break; /* no need to consider remaining conditions */
        }
        i += 1;
    }

    (*out).levelAdds = palloc_array::<c_int>(4);
    i = 0;
    while i < 4 {
        *(*out).levelAdds.offset(i as isize) = 1;
        i += 1;
    }

    /* We must descend into the quadrant(s) identified by which */
    (*out).nodeNumbers = palloc_array::<c_int>(4);
    (*out).nNodes = 0;

    i = 1;
    while i <= 4 {
        if (which & (1 << i)) != 0 {
            *(*out).nodeNumbers.offset((*out).nNodes as isize) = i - 1;

            if (*in_).norderbys > 0 {
                let oldCtx: MemoryContext = MemoryContextSwitchTo((*in_).traversalMemoryContext);
                let quadrant: *mut BOX = getQuadrantArea(bbox, centroid, i);

                MemoryContextSwitchTo(oldCtx);

                *(*out).traversalValues.offset((*out).nNodes as isize) = quadrant as *mut c_void;

                *(*out).distances.offset((*out).nNodes as isize) = spg_key_orderbys_distances(
                    BoxPGetDatum(quadrant),
                    false,
                    (*in_).orderbys,
                    (*in_).norderbys,
                );
            }

            (*out).nNodes += 1;
        }
        i += 1;
    }

    /* PG_RETURN_VOID() */
    0 as Datum
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn spg_quad_leaf_consistent(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(spg_quad_leaf_consistent);
    let in_: *mut spgLeafConsistentIn = PG_GETARG_POINTER(fcinfo, 0) as *mut spgLeafConsistentIn;
    let out: *mut spgLeafConsistentOut = PG_GETARG_POINTER(fcinfo, 1) as *mut spgLeafConsistentOut;
    let datum: *mut Point = DatumGetPointP((*in_).leafDatum);
    let mut res: bool;
    let mut i: c_int;

    /* all tests are exact */
    (*out).recheck = false;

    /* leafDatum is what it is... */
    (*out).leafValue = (*in_).leafDatum;

    /* Perform the required comparison(s) */
    res = true;
    i = 0;
    while i < (*in_).nkeys {
        let query: *mut Point = DatumGetPointP((*(*in_).scankeys.offset(i as isize)).sk_argument);

        match (*(*in_).scankeys.offset(i as isize)).sk_strategy as c_int {
            RTLeftStrategyNumber => {
                res = SPTEST(point_left, datum, query);
            }
            RTRightStrategyNumber => {
                res = SPTEST(point_right, datum, query);
            }
            RTSameStrategyNumber => {
                res = SPTEST(point_eq, datum, query);
            }
            RTBelowStrategyNumber | RTOldBelowStrategyNumber => {
                res = SPTEST(point_below, datum, query);
            }
            RTAboveStrategyNumber | RTOldAboveStrategyNumber => {
                res = SPTEST(point_above, datum, query);
            }
            RTContainedByStrategyNumber => {
                /*
                 * For this operator, the query is a box not a point.  We
                 * cheat to the extent of assuming that DatumGetPointP won't
                 * do anything that would be bad for a pointer-to-box.
                 */
                res = SPTEST(box_contain_pt, query, datum);
            }
            _ => {
                elog!(
                    ERROR,
                    "unrecognized strategy number: %d",
                    (*(*in_).scankeys.offset(i as isize)).sk_strategy as c_int
                );
            }
        }

        if !res {
            break;
        }
        i += 1;
    }

    if res && (*in_).norderbys > 0 {
        /* ok, it passes -> let's compute the distances */
        (*out).distances =
            spg_key_orderbys_distances((*in_).leafDatum, true, (*in_).orderbys, (*in_).norderbys);
    }

    BoolGetDatum(res)
}
