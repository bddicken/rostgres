/*-------------------------------------------------------------------------
 *
 * spgkdtreeproc.rs
 *	  implementation of k-d tree over points for SP-GiST
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *			src/backend/access/spgist/spgkdtreeproc.rs
 *
 * Ported from spgkdtreeproc.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_double, c_int, c_void};
use core::mem::{offset_of, size_of, zeroed};
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(spg_kd_config(_));
pg_check_decl!(spg_kd_choose(_));
pg_check_decl!(spg_kd_picksplit(_));
pg_check_decl!(spg_kd_inner_consistent(_));

#[unsafe(no_mangle)]
pub unsafe extern "C" fn spg_kd_config(fcinfo: FunctionCallInfo) -> Datum {
    /*
     * #ifdef NOT_USED
     *	spgConfigIn *cfgin = (spgConfigIn *) PG_GETARG_POINTER(0);
     * #endif
     */
    let cfg: *mut spgConfigOut = PG_GETARG_POINTER(fcinfo, 1) as *mut spgConfigOut;

    (*cfg).prefixType = FLOAT8OID as Oid;
    (*cfg).labelType = VOIDOID as Oid; /* we don't need node labels */
    (*cfg).canReturnData = true;
    (*cfg).longValuesOK = false;
    /* PG_RETURN_VOID() */
    0 as Datum
}

unsafe fn getSide(coord: c_double, isX: bool, tst: *mut Point) -> c_int {
    let tstcoord: c_double = if isX { (*tst).x } else { (*tst).y };

    if coord == tstcoord {
        0
    } else if coord > tstcoord {
        1
    } else {
        -1
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn spg_kd_choose(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(spg_kd_choose);
    let in_: *mut spgChooseIn = PG_GETARG_POINTER(fcinfo, 0) as *mut spgChooseIn;
    let out: *mut spgChooseOut = PG_GETARG_POINTER(fcinfo, 1) as *mut spgChooseOut;
    let inPoint: *mut Point = DatumGetPointP((*in_).datum);
    let coord: c_double;

    if (*in_).allTheSame {
        elog!(ERROR, "allTheSame should not occur for k-d trees");
    }

    Assert!((*in_).hasPrefix);
    coord = DatumGetFloat8((*in_).prefixDatum);

    Assert!((*in_).nNodes == 2);

    (*out).resultType = spgMatchNode;
    /* in->level % 2, an int, is converted to bool by the call */
    (*out).result.matchNode.nodeN = if getSide(coord, (*in_).level % 2 != 0, inPoint) > 0 {
        0
    } else {
        1
    };
    (*out).result.matchNode.levelAdd = 1;
    (*out).result.matchNode.restDatum = PointPGetDatum(inPoint);

    /* PG_RETURN_VOID() */
    0 as Datum
}

#[repr(C)]
struct SortedPoint {
    p: *mut Point,
    i: c_int,
}

/* sizeof and offsetof from the C (64-bit) */
const _: () = assert!(size_of::<SortedPoint>() == 16);
const _: () = assert!(offset_of!(SortedPoint, p) == 0);
const _: () = assert!(offset_of!(SortedPoint, i) == 8);

unsafe extern "C" fn x_cmp(a: *const c_void, b: *const c_void) -> c_int {
    let pa: *const SortedPoint = a as *const SortedPoint;
    let pb: *const SortedPoint = b as *const SortedPoint;

    if (*(*pa).p).x == (*(*pb).p).x {
        return 0;
    }
    if (*(*pa).p).x > (*(*pb).p).x { 1 } else { -1 }
}

unsafe extern "C" fn y_cmp(a: *const c_void, b: *const c_void) -> c_int {
    let pa: *const SortedPoint = a as *const SortedPoint;
    let pb: *const SortedPoint = b as *const SortedPoint;

    if (*(*pa).p).y == (*(*pb).p).y {
        return 0;
    }
    if (*(*pa).p).y > (*(*pb).p).y { 1 } else { -1 }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn spg_kd_picksplit(fcinfo: FunctionCallInfo) -> Datum {
    let in_: *mut spgPickSplitIn = PG_GETARG_POINTER(fcinfo, 0) as *mut spgPickSplitIn;
    let out: *mut spgPickSplitOut = PG_GETARG_POINTER(fcinfo, 1) as *mut spgPickSplitOut;
    let mut i: c_int;
    let middle: c_int;
    let sorted: *mut SortedPoint;
    let coord: c_double;

    sorted = palloc_array::<SortedPoint>((*in_).nTuples as Size);
    i = 0;
    while i < (*in_).nTuples {
        (*sorted.offset(i as isize)).p = DatumGetPointP(*(*in_).datums.offset(i as isize));
        (*sorted.offset(i as isize)).i = i;
        i += 1;
    }

    qsort(
        sorted,
        (*in_).nTuples as Size,
        size_of::<SortedPoint>(),
        if (*in_).level % 2 != 0 { x_cmp } else { y_cmp },
    );
    middle = (*in_).nTuples >> 1;
    coord = if (*in_).level % 2 != 0 {
        (*(*sorted.offset(middle as isize)).p).x
    } else {
        (*(*sorted.offset(middle as isize)).p).y
    };

    (*out).hasPrefix = true;
    (*out).prefixDatum = Float8GetDatum(coord);

    (*out).nNodes = 2;
    (*out).nodeLabels = null_mut(); /* we don't need node labels */

    (*out).mapTuplesToNodes = palloc_array::<c_int>((*in_).nTuples as Size);
    (*out).leafTupleDatums = palloc_array::<Datum>((*in_).nTuples as Size);

    /*
     * Note: points that have coordinates exactly equal to coord may get
     * classified into either node, depending on where they happen to fall in
     * the sorted list.  This is okay as long as the inner_consistent function
     * descends into both sides for such cases.  This is better than the
     * alternative of trying to have an exact boundary, because it keeps the
     * tree balanced even when we have many instances of the same point value.
     * So we should never trigger the allTheSame logic.
     */
    i = 0;
    while i < (*in_).nTuples {
        let p: *mut Point = (*sorted.offset(i as isize)).p;
        let n: c_int = (*sorted.offset(i as isize)).i;

        *(*out).mapTuplesToNodes.offset(n as isize) = if i < middle { 0 } else { 1 };
        *(*out).leafTupleDatums.offset(n as isize) = PointPGetDatum(p);
        i += 1;
    }

    /* PG_RETURN_VOID() */
    0 as Datum
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn spg_kd_inner_consistent(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(spg_kd_inner_consistent);
    let in_: *mut spgInnerConsistentIn = PG_GETARG_POINTER(fcinfo, 0) as *mut spgInnerConsistentIn;
    let out: *mut spgInnerConsistentOut =
        PG_GETARG_POINTER(fcinfo, 1) as *mut spgInnerConsistentOut;
    let coord: c_double;
    let mut which: c_int;
    let mut i: c_int;
    let mut bboxes: [BOX; 2] = zeroed(); /* uninitialized in the C */

    Assert!((*in_).hasPrefix);
    coord = DatumGetFloat8((*in_).prefixDatum);

    if (*in_).allTheSame {
        elog!(ERROR, "allTheSame should not occur for k-d trees");
    }

    Assert!((*in_).nNodes == 2);

    /* "which" is a bitmask of children that satisfy all constraints */
    which = (1 << 1) | (1 << 2);

    i = 0;
    while i < (*in_).nkeys {
        let query: *mut Point = DatumGetPointP((*(*in_).scankeys.offset(i as isize)).sk_argument);
        let boxQuery: *mut BOX;

        match (*(*in_).scankeys.offset(i as isize)).sk_strategy as c_int {
            RTLeftStrategyNumber => {
                if ((*in_).level % 2) != 0 && FPlt((*query).x, coord) {
                    which &= 1 << 1;
                }
            }
            RTRightStrategyNumber => {
                if ((*in_).level % 2) != 0 && FPgt((*query).x, coord) {
                    which &= 1 << 2;
                }
            }
            RTSameStrategyNumber => {
                if ((*in_).level % 2) != 0 {
                    if FPlt((*query).x, coord) {
                        which &= 1 << 1;
                    } else if FPgt((*query).x, coord) {
                        which &= 1 << 2;
                    }
                } else if FPlt((*query).y, coord) {
                    which &= 1 << 1;
                } else if FPgt((*query).y, coord) {
                    which &= 1 << 2;
                }
            }
            RTBelowStrategyNumber | RTOldBelowStrategyNumber => {
                if ((*in_).level % 2) == 0 && FPlt((*query).y, coord) {
                    which &= 1 << 1;
                }
            }
            RTAboveStrategyNumber | RTOldAboveStrategyNumber => {
                if ((*in_).level % 2) == 0 && FPgt((*query).y, coord) {
                    which &= 1 << 2;
                }
            }
            RTContainedByStrategyNumber => {
                /*
                 * For this operator, the query is a box not a point.  We
                 * cheat to the extent of assuming that DatumGetPointP won't
                 * do anything that would be bad for a pointer-to-box.
                 */
                boxQuery = DatumGetBoxP((*(*in_).scankeys.offset(i as isize)).sk_argument);

                if ((*in_).level % 2) != 0 {
                    if FPlt((*boxQuery).high.x, coord) {
                        which &= 1 << 1;
                    } else if FPgt((*boxQuery).low.x, coord) {
                        which &= 1 << 2;
                    }
                } else if FPlt((*boxQuery).high.y, coord) {
                    which &= 1 << 1;
                } else if FPgt((*boxQuery).low.y, coord) {
                    which &= 1 << 2;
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

    /* We must descend into the children identified by which */
    (*out).nNodes = 0;

    /* Fast-path for no matching children */
    if which == 0 {
        /* PG_RETURN_VOID() */
        return 0 as Datum;
    }

    (*out).nodeNumbers = palloc_array::<c_int>(2);

    /*
     * When ordering scan keys are specified, we've to calculate distance for
     * them.  In order to do that, we need calculate bounding boxes for both
     * children nodes.  Calculation of those bounding boxes on non-zero level
     * require knowledge of bounding box of upper node.  So, we save bounding
     * boxes to traversalValues.
     */
    if (*in_).norderbys > 0 {
        let mut infArea: BOX = zeroed(); /* uninitialized in the C */
        let area: *mut BOX;

        (*out).distances = palloc_array::<*mut c_double>((*in_).nNodes as Size);
        (*out).traversalValues = palloc_array::<*mut c_void>((*in_).nNodes as Size);

        if (*in_).level == 0 {
            let inf: float8 = get_float8_infinity();

            infArea.high.x = inf;
            infArea.high.y = inf;
            infArea.low.x = -inf;
            infArea.low.y = -inf;
            area = &raw mut infArea;
        } else {
            area = (*in_).traversalValue as *mut BOX;
            Assert!(!area.is_null());
        }

        bboxes[0].low = (*area).low;
        bboxes[1].high = (*area).high;

        if (*in_).level % 2 != 0 {
            /* split box by x */
            /* bboxes[0].high.x = bboxes[1].low.x = coord; */
            bboxes[1].low.x = coord;
            bboxes[0].high.x = bboxes[1].low.x;
            bboxes[0].high.y = (*area).high.y;
            bboxes[1].low.y = (*area).low.y;
        } else {
            /* split box by y */
            /* bboxes[0].high.y = bboxes[1].low.y = coord; */
            bboxes[1].low.y = coord;
            bboxes[0].high.y = bboxes[1].low.y;
            bboxes[0].high.x = (*area).high.x;
            bboxes[1].low.x = (*area).low.x;
        }
    }

    i = 1;
    while i <= 2 {
        if (which & (1 << i)) != 0 {
            *(*out).nodeNumbers.offset((*out).nNodes as isize) = i - 1;

            if (*in_).norderbys > 0 {
                let oldCtx: MemoryContext = MemoryContextSwitchTo((*in_).traversalMemoryContext);
                /* bboxes[i - 1]: i is 1 or 2 */
                let box_: *mut BOX = box_copy(bboxes.as_mut_ptr().offset((i - 1) as isize));

                MemoryContextSwitchTo(oldCtx);

                *(*out).traversalValues.offset((*out).nNodes as isize) = box_ as *mut c_void;

                *(*out).distances.offset((*out).nNodes as isize) = spg_key_orderbys_distances(
                    BoxPGetDatum(box_),
                    false,
                    (*in_).orderbys,
                    (*in_).norderbys,
                );
            }

            (*out).nNodes += 1;
        }
        i += 1;
    }

    /* Set up level increments, too */
    (*out).levelAdds = palloc_array::<c_int>(2);
    *(*out).levelAdds.offset(0) = 1;
    *(*out).levelAdds.offset(1) = 1;

    /* PG_RETURN_VOID() */
    0 as Datum
}

/*
 * spg_kd_leaf_consistent() is the same as spg_quad_leaf_consistent(),
 * since we support the same operators and the same leaf data type.
 * So we just borrow that function.
 */
