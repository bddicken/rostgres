/*-------------------------------------------------------------------------
 *
 * spgproc.rs
 *	  Common supporting procedures for SP-GiST opclasses.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *			src/backend/access/spgist/spgproc.rs
 *
 * Ported from spgproc.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_double, c_int};

use pg_sys::libc::{hypot, isnan};
use pg_sys::*;

pg_check_decl!(spg_key_orderbys_distances(_, _, _, _));
pg_check_decl!(box_copy(_));

/*
 * #define point_point_distance(p1,p2) \
 *	DatumGetFloat8(DirectFunctionCall2(point_distance, \
 *									   PointPGetDatum(p1), PointPGetDatum(p2)))
 */
unsafe fn point_point_distance(p1: *mut Point, p2: *mut Point) -> c_double {
    DatumGetFloat8(DirectFunctionCall2(
        point_distance,
        PointPGetDatum(p1),
        PointPGetDatum(p2),
    ))
}

/* Point-box distance in the assumption that box is aligned by axis */
unsafe fn point_box_distance(point: *mut Point, box_: *mut BOX) -> c_double {
    let dx: c_double;
    let dy: c_double;

    if isnan((*point).x) != 0
        || isnan((*box_).low.x) != 0
        || isnan((*point).y) != 0
        || isnan((*box_).low.y) != 0
    {
        return get_float8_nan();
    }

    if (*point).x < (*box_).low.x {
        dx = (*box_).low.x - (*point).x;
    } else if (*point).x > (*box_).high.x {
        dx = (*point).x - (*box_).high.x;
    } else {
        dx = 0.0;
    }

    if (*point).y < (*box_).low.y {
        dy = (*box_).low.y - (*point).y;
    } else if (*point).y > (*box_).high.y {
        dy = (*point).y - (*box_).high.y;
    } else {
        dy = 0.0;
    }

    hypot(dx, dy)
}

/*
 * Returns distances from given key to array of ordering scan keys.  Leaf key
 * is expected to be point, non-leaf key is expected to be box.  Scan key
 * arguments are expected to be points.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn spg_key_orderbys_distances(
    key: Datum,
    isLeaf: bool,
    mut orderbys: ScanKey,
    norderbys: c_int,
) -> *mut c_double {
    let mut sk_num: c_int;
    let distances: *mut c_double = palloc_array::<c_double>(norderbys as Size);
    let mut distance: *mut c_double = distances;

    sk_num = 0;
    while sk_num < norderbys {
        let point: *mut Point = DatumGetPointP((*orderbys).sk_argument);

        *distance = if isLeaf {
            point_point_distance(point, DatumGetPointP(key))
        } else {
            point_box_distance(point, DatumGetBoxP(key))
        };

        sk_num += 1;
        orderbys = orderbys.wrapping_add(1);
        distance = distance.wrapping_add(1);
    }

    distances
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn box_copy(orig: *mut BOX) -> *mut BOX {
    let result: *mut BOX = palloc_object::<BOX>();

    *result = *orig;
    result
}
