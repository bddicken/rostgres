/*-------------------------------------------------------------------------
 *
 * geo_ops.rs
 *	  2D geometric operations
 *
 * This module implements the geometric functions and operators.  The
 * geometric types are (from simple to more complicated):
 *
 * - point
 * - line
 * - line segment
 * - box
 * - circle
 * - polygon
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/utils/adt/geo_ops.rs
 *
 * Ported from geo_ops.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uchar, c_uint};
use core::mem::{MaybeUninit, offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{
    INT_MAX, M_PI, cos, fabs, hypot, isinf, isnan, isspace, sin, sqrt, strchr, strrchr,
};
use pg_sys::*;

pg_check_decl!(box_in(_));
pg_check_decl!(box_out(_));
pg_check_decl!(box_recv(_));
pg_check_decl!(box_send(_));
pg_check_decl!(box_same(_));
pg_check_decl!(box_overlap(_));
pg_check_decl!(box_left(_));
pg_check_decl!(box_overleft(_));
pg_check_decl!(box_right(_));
pg_check_decl!(box_overright(_));
pg_check_decl!(box_below(_));
pg_check_decl!(box_overbelow(_));
pg_check_decl!(box_above(_));
pg_check_decl!(box_overabove(_));
pg_check_decl!(box_contained(_));
pg_check_decl!(box_contain(_));
pg_check_decl!(box_below_eq(_));
pg_check_decl!(box_above_eq(_));
pg_check_decl!(box_lt(_));
pg_check_decl!(box_gt(_));
pg_check_decl!(box_eq(_));
pg_check_decl!(box_le(_));
pg_check_decl!(box_ge(_));
pg_check_decl!(box_area(_));
pg_check_decl!(box_width(_));
pg_check_decl!(box_height(_));
pg_check_decl!(box_distance(_));
pg_check_decl!(box_center(_));
pg_check_decl!(box_intersect(_));
pg_check_decl!(box_diagonal(_));
pg_check_decl!(line_in(_));
pg_check_decl!(line_out(_));
pg_check_decl!(line_recv(_));
pg_check_decl!(line_send(_));
pg_check_decl!(line_construct_pp(_));
pg_check_decl!(line_intersect(_));
pg_check_decl!(line_parallel(_));
pg_check_decl!(line_perp(_));
pg_check_decl!(line_vertical(_));
pg_check_decl!(line_horizontal(_));
pg_check_decl!(line_eq(_));
pg_check_decl!(line_distance(_));
pg_check_decl!(line_interpt(_));
pg_check_decl!(path_area(_));
pg_check_decl!(path_in(_));
pg_check_decl!(path_out(_));
pg_check_decl!(path_recv(_));
pg_check_decl!(path_send(_));
pg_check_decl!(path_n_lt(_));
pg_check_decl!(path_n_gt(_));
pg_check_decl!(path_n_eq(_));
pg_check_decl!(path_n_le(_));
pg_check_decl!(path_n_ge(_));
pg_check_decl!(path_isclosed(_));
pg_check_decl!(path_isopen(_));
pg_check_decl!(path_npoints(_));
pg_check_decl!(path_close(_));
pg_check_decl!(path_open(_));
pg_check_decl!(path_inter(_));
pg_check_decl!(path_distance(_));
pg_check_decl!(path_length(_));
pg_check_decl!(point_in(_));
pg_check_decl!(point_out(_));
pg_check_decl!(point_recv(_));
pg_check_decl!(point_send(_));
pg_check_decl!(point_left(_));
pg_check_decl!(point_right(_));
pg_check_decl!(point_above(_));
pg_check_decl!(point_below(_));
pg_check_decl!(point_vert(_));
pg_check_decl!(point_horiz(_));
pg_check_decl!(point_eq(_));
pg_check_decl!(point_ne(_));
pg_check_decl!(point_distance(_));
pg_check_decl!(point_slope(_));
pg_check_decl!(lseg_in(_));
pg_check_decl!(lseg_out(_));
pg_check_decl!(lseg_recv(_));
pg_check_decl!(lseg_send(_));
pg_check_decl!(lseg_construct(_));
pg_check_decl!(lseg_length(_));
pg_check_decl!(lseg_intersect(_));
pg_check_decl!(lseg_parallel(_));
pg_check_decl!(lseg_perp(_));
pg_check_decl!(lseg_vertical(_));
pg_check_decl!(lseg_horizontal(_));
pg_check_decl!(lseg_eq(_));
pg_check_decl!(lseg_ne(_));
pg_check_decl!(lseg_lt(_));
pg_check_decl!(lseg_le(_));
pg_check_decl!(lseg_gt(_));
pg_check_decl!(lseg_ge(_));
pg_check_decl!(lseg_distance(_));
pg_check_decl!(lseg_center(_));
pg_check_decl!(lseg_interpt(_));
pg_check_decl!(dist_pl(_));
pg_check_decl!(dist_lp(_));
pg_check_decl!(dist_ps(_));
pg_check_decl!(dist_sp(_));
pg_check_decl!(dist_ppath(_));
pg_check_decl!(dist_pathp(_));
pg_check_decl!(dist_pb(_));
pg_check_decl!(dist_bp(_));
pg_check_decl!(dist_sl(_));
pg_check_decl!(dist_ls(_));
pg_check_decl!(dist_sb(_));
pg_check_decl!(dist_bs(_));
pg_check_decl!(dist_cpoly(_));
pg_check_decl!(dist_polyc(_));
pg_check_decl!(dist_ppoly(_));
pg_check_decl!(dist_polyp(_));
pg_check_decl!(close_pl(_));
pg_check_decl!(close_ps(_));
pg_check_decl!(close_lseg(_));
pg_check_decl!(close_pb(_));
pg_check_decl!(close_ls(_));
pg_check_decl!(close_sb(_));
pg_check_decl!(on_pl(_));
pg_check_decl!(on_ps(_));
pg_check_decl!(on_pb(_));
pg_check_decl!(box_contain_pt(_));
pg_check_decl!(on_ppath(_));
pg_check_decl!(on_sl(_));
pg_check_decl!(on_sb(_));
pg_check_decl!(inter_sl(_));
pg_check_decl!(inter_sb(_));
pg_check_decl!(inter_lb(_));
pg_check_decl!(poly_in(_));
pg_check_decl!(poly_out(_));
pg_check_decl!(poly_recv(_));
pg_check_decl!(poly_send(_));
pg_check_decl!(poly_left(_));
pg_check_decl!(poly_overleft(_));
pg_check_decl!(poly_right(_));
pg_check_decl!(poly_overright(_));
pg_check_decl!(poly_below(_));
pg_check_decl!(poly_overbelow(_));
pg_check_decl!(poly_above(_));
pg_check_decl!(poly_overabove(_));
pg_check_decl!(poly_same(_));
pg_check_decl!(poly_overlap(_));
pg_check_decl!(poly_contain(_));
pg_check_decl!(poly_contained(_));
pg_check_decl!(poly_contain_pt(_));
pg_check_decl!(pt_contained_poly(_));
pg_check_decl!(poly_distance(_));
pg_check_decl!(construct_point(_));
pg_check_decl!(point_add(_));
pg_check_decl!(point_sub(_));
pg_check_decl!(point_mul(_));
pg_check_decl!(point_div(_));
pg_check_decl!(points_box(_));
pg_check_decl!(box_add(_));
pg_check_decl!(box_sub(_));
pg_check_decl!(box_mul(_));
pg_check_decl!(box_div(_));
pg_check_decl!(point_box(_));
pg_check_decl!(boxes_bound_box(_));
pg_check_decl!(path_add(_));
pg_check_decl!(path_add_pt(_));
pg_check_decl!(path_sub_pt(_));
pg_check_decl!(path_mul_pt(_));
pg_check_decl!(path_div_pt(_));
pg_check_decl!(path_poly(_));
pg_check_decl!(poly_npoints(_));
pg_check_decl!(poly_center(_));
pg_check_decl!(poly_box(_));
pg_check_decl!(box_poly(_));
pg_check_decl!(poly_path(_));
pg_check_decl!(circle_in(_));
pg_check_decl!(circle_out(_));
pg_check_decl!(circle_recv(_));
pg_check_decl!(circle_send(_));
pg_check_decl!(circle_same(_));
pg_check_decl!(circle_overlap(_));
pg_check_decl!(circle_overleft(_));
pg_check_decl!(circle_left(_));
pg_check_decl!(circle_right(_));
pg_check_decl!(circle_overright(_));
pg_check_decl!(circle_contained(_));
pg_check_decl!(circle_contain(_));
pg_check_decl!(circle_below(_));
pg_check_decl!(circle_above(_));
pg_check_decl!(circle_overbelow(_));
pg_check_decl!(circle_overabove(_));
pg_check_decl!(circle_eq(_));
pg_check_decl!(circle_ne(_));
pg_check_decl!(circle_lt(_));
pg_check_decl!(circle_gt(_));
pg_check_decl!(circle_le(_));
pg_check_decl!(circle_ge(_));
pg_check_decl!(circle_add_pt(_));
pg_check_decl!(circle_sub_pt(_));
pg_check_decl!(circle_mul_pt(_));
pg_check_decl!(circle_div_pt(_));
pg_check_decl!(circle_area(_));
pg_check_decl!(circle_diameter(_));
pg_check_decl!(circle_radius(_));
pg_check_decl!(circle_distance(_));
pg_check_decl!(circle_contain_pt(_));
pg_check_decl!(pt_contained_circle(_));
pg_check_decl!(dist_pc(_));
pg_check_decl!(dist_cpoint(_));
pg_check_decl!(circle_center(_));
pg_check_decl!(cr_circle(_));
pg_check_decl!(circle_box(_));
pg_check_decl!(box_circle(_));
pg_check_decl!(circle_poly(_));
pg_check_decl!(circle_to_poly(_));
pg_check_decl!(poly_circle(_));

/*
 * * Type constructors have this form:
 *   void type_construct(Type *result, ...);
 *
 * * Operators commonly have signatures such as
 *   void type1_operator_type2(Type *result, Type1 *obj1, Type2 *obj2);
 *
 * Common operators are:
 * * Intersection point:
 *   bool type1_interpt_type2(Point *result, Type1 *obj1, Type2 *obj2);
 *		Return whether the two objects intersect. If *result is not NULL,
 *		it is set to the intersection point.
 *
 * * Containment:
 *   bool type1_contain_type2(Type1 *obj1, Type2 *obj2);
 *		Return whether obj1 contains obj2.
 *   bool type1_contain_type2(Type1 *contains_obj, Type1 *contained_obj);
 *		Return whether obj1 contains obj2 (used when types are the same)
 *
 * * Distance of closest point in or on obj1 to obj2:
 *   float8 type1_closept_type2(Point *result, Type1 *obj1, Type2 *obj2);
 *		Returns the shortest distance between two objects.  If *result is not
 *		NULL, it is set to the closest point in or on obj1 to obj2.
 *
 * These functions may be used to implement multiple SQL-level operators.  For
 * example, determining whether two lines are parallel is done by checking
 * whether they don't intersect.
 */

/*
 * Internal routines
 */

/*
 * enum path_delim.  A C enum whose values are all nonnegative: its type is
 * unsigned int, as the compilers Postgres supports choose.
 */
type path_delim = c_uint;
const PATH_NONE: path_delim = 0;
const PATH_OPEN: path_delim = 1;
const PATH_CLOSED: path_delim = 2;

/*
 * The C declares the file's static functions here, before their
 * definitions: the routines for points, lines, line segments, boxes,
 * circles and polygons, and the routines for encoding and decoding.
 * Rust needs no forward declarations.
 */

/*
 * Delimiters for input and output strings.
 * LDELIM, RDELIM, and DELIM are left, right, and separator delimiters, respectively.
 * LDELIM_EP, RDELIM_EP are left and right delimiters for paths with endpoints.
 */

/* Character constants: in C, '(' and the rest have type int. */
const LDELIM: c_int = b'(' as c_int;
const RDELIM: c_int = b')' as c_int;
const DELIM: c_int = b',' as c_int;
const LDELIM_EP: c_int = b'[' as c_int;
const RDELIM_EP: c_int = b']' as c_int;
const LDELIM_C: c_int = b'<' as c_int;
const RDELIM_C: c_int = b'>' as c_int;
const LDELIM_L: c_int = b'{' as c_int;
const RDELIM_L: c_int = b'}' as c_int;

/*
 * Geometric data types are composed of points.
 * This code tries to support a common format throughout the data types,
 *	to allow for more predictable usage and data type conversion.
 * The fundamental unit is the point. Other units are line segments,
 *	open paths, boxes, closed paths, and polygons (which should be considered
 *	non-intersecting closed paths).
 *
 * Data representation is as follows:
 *	point:				(x,y)
 *	line segment:		[(x1,y1),(x2,y2)]
 *	box:				(x1,y1),(x2,y2)
 *	open path:			[(x1,y1),...,(xn,yn)]
 *	closed path:		((x1,y1),...,(xn,yn))
 *	polygon:			((x1,y1),...,(xn,yn))
 *
 * For boxes, the points are opposite corners with the first point at the top right.
 * For closed paths and polygons, the points should be reordered to allow
 *	fast and correct equality comparisons.
 *
 * XXX perhaps points in complex shapes should be reordered internally
 *	to allow faster internal operations, but should keep track of input order
 *	and restore that order for text output - tgl 97/01/16
 */

unsafe fn single_decode(
    num: *mut c_char,
    x: *mut float8,
    endptr_p: *mut *mut c_char,
    type_name: *const c_char,
    orig_string: *const c_char,
    escontext: *mut Node,
) -> bool {
    *x = float8in_internal(num, endptr_p, type_name, orig_string, escontext);
    !SOFT_ERROR_OCCURRED(escontext)
} /* single_decode() */

unsafe fn single_encode(x: float8, str: StringInfo) {
    let xstr: *mut c_char = float8out_internal(x);

    appendStringInfoString(str, xstr);
    pfree(xstr.cast());
} /* single_encode() */

unsafe fn pair_decode(
    mut str: *mut c_char,
    x: *mut float8,
    y: *mut float8,
    endptr_p: *mut *mut c_char,
    type_name: *const c_char,
    orig_string: *const c_char,
    escontext: *mut Node,
) -> bool {
    pg_func!(pair_decode);
    let has_delim: bool;

    /*
     * The C jumps forward to the label "fail" from three places.  The block
     * below runs from the top of the function to the label; leaving it with
     * "break" is the goto.
     */
    'fail: {
        while isspace(*str as c_uchar as c_int) != 0 {
            str = str.offset(1);
        }
        has_delim = *str as c_int == LDELIM;
        if has_delim {
            str = str.offset(1);
        }

        if !single_decode(str, x, &raw mut str, type_name, orig_string, escontext) {
            return false;
        }

        /* *str++ != DELIM */
        str = str.offset(1);
        if *str.offset(-1) as c_int != DELIM {
            break 'fail;
        }

        if !single_decode(str, y, &raw mut str, type_name, orig_string, escontext) {
            return false;
        }

        if has_delim {
            /* *str++ != RDELIM */
            str = str.offset(1);
            if *str.offset(-1) as c_int != RDELIM {
                break 'fail;
            }
            while isspace(*str as c_uchar as c_int) != 0 {
                str = str.offset(1);
            }
        }

        /* report stopping point if wanted, else complain if not end of string */
        if !endptr_p.is_null() {
            *endptr_p = str;
        } else if *str as c_int != b'\0' as c_int {
            break 'fail;
        }
        return true;
    }

    /* fail: */
    ereturn!(
        escontext,
        false,
        errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
        errmsg!(
            "invalid input syntax for type %s: \"%s\"",
            type_name,
            orig_string
        )
    );
}

unsafe fn pair_encode(x: float8, y: float8, str: StringInfo) {
    let xstr: *mut c_char = float8out_internal(x);
    let ystr: *mut c_char = float8out_internal(y);

    appendStringInfo!(str, "%s,%s", xstr, ystr);
    pfree(xstr.cast());
    pfree(ystr.cast());
}

/* The C has two branches with the same body; kept. */
#[allow(clippy::too_many_arguments, clippy::if_same_then_else)]
unsafe fn path_decode(
    mut str: *mut c_char,
    opentype: bool,
    npts: c_int,
    mut p: *mut Point,
    isopen: *mut bool,
    endptr_p: *mut *mut c_char,
    type_name: *const c_char,
    orig_string: *const c_char,
    escontext: *mut Node,
) -> bool {
    pg_func!(path_decode);
    let mut depth: c_int = 0;
    let mut cp: *mut c_char;
    let mut i: c_int;

    /* The C's "goto fail", as in pair_decode(). */
    'fail: {
        while isspace(*str as c_uchar as c_int) != 0 {
            str = str.offset(1);
        }
        *isopen = *str as c_int == LDELIM_EP;
        if *isopen {
            /* no open delimiter allowed? */
            if !opentype {
                break 'fail;
            }
            depth += 1;
            str = str.offset(1);
        } else if *str as c_int == LDELIM {
            cp = str.offset(1);
            while isspace(*cp as c_uchar as c_int) != 0 {
                cp = cp.offset(1);
            }
            if *cp as c_int == LDELIM {
                depth += 1;
                str = cp;
            } else if strrchr(str, LDELIM) == str {
                depth += 1;
                str = cp;
            }
        }

        i = 0;
        while i < npts {
            if !pair_decode(
                str,
                &raw mut (*p).x,
                &raw mut (*p).y,
                &raw mut str,
                type_name,
                orig_string,
                escontext,
            ) {
                return false;
            }
            if *str as c_int == DELIM {
                str = str.offset(1);
            }
            p = p.offset(1);
            i += 1;
        }

        while depth > 0 {
            if *str as c_int == RDELIM || (*str as c_int == RDELIM_EP && *isopen && depth == 1) {
                depth -= 1;
                str = str.offset(1);
                while isspace(*str as c_uchar as c_int) != 0 {
                    str = str.offset(1);
                }
            } else {
                break 'fail;
            }
        }

        /* report stopping point if wanted, else complain if not end of string */
        if !endptr_p.is_null() {
            *endptr_p = str;
        } else if *str as c_int != b'\0' as c_int {
            break 'fail;
        }
        return true;
    }

    /* fail: */
    ereturn!(
        escontext,
        false,
        errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
        errmsg!(
            "invalid input syntax for type %s: \"%s\"",
            type_name,
            orig_string
        )
    );
} /* path_decode() */

unsafe fn path_encode(path_delim: path_delim, npts: c_int, mut pt: *mut Point) -> *mut c_char {
    let mut str = MaybeUninit::<StringInfoData>::uninit();
    let mut i: c_int;

    initStringInfo(str.as_mut_ptr());

    match path_delim {
        PATH_CLOSED => {
            appendStringInfoChar(str.as_mut_ptr(), LDELIM as c_char);
        }
        PATH_OPEN => {
            appendStringInfoChar(str.as_mut_ptr(), LDELIM_EP as c_char);
        }
        PATH_NONE => {}
        _ => {}
    }

    i = 0;
    while i < npts {
        if i > 0 {
            appendStringInfoChar(str.as_mut_ptr(), DELIM as c_char);
        }
        appendStringInfoChar(str.as_mut_ptr(), LDELIM as c_char);
        pair_encode((*pt).x, (*pt).y, str.as_mut_ptr());
        appendStringInfoChar(str.as_mut_ptr(), RDELIM as c_char);
        pt = pt.offset(1);
        i += 1;
    }

    match path_delim {
        PATH_CLOSED => {
            appendStringInfoChar(str.as_mut_ptr(), RDELIM as c_char);
        }
        PATH_OPEN => {
            appendStringInfoChar(str.as_mut_ptr(), RDELIM_EP as c_char);
        }
        PATH_NONE => {}
        _ => {}
    }

    (*str.as_ptr()).data
} /* path_encode() */

/*-------------------------------------------------------------
 * pair_count - count the number of points
 * allow the following notation:
 * '((1,2),(3,4))'
 * '(1,3,2,4)'
 * require an odd number of delim characters in the string
 *-------------------------------------------------------------*/
unsafe fn pair_count(mut s: *mut c_char, delim: c_char) -> c_int {
    let mut ndelim: c_int = 0;

    while {
        s = strchr(s, delim as c_int);
        !s.is_null()
    } {
        ndelim = ndelim.wrapping_add(1);
        s = s.offset(1);
    }
    if ndelim % 2 != 0 {
        ndelim.wrapping_add(1) / 2
    } else {
        -1
    }
}

/***********************************************************************
 **
 **		Routines for two-dimensional boxes.
 **
 ***********************************************************************/

/*----------------------------------------------------------
 * Formatting and conversion routines.
 *---------------------------------------------------------*/

/*
 * box_in	-		convert a string to internal form.
 *
 *		External format: (two corners of box)
 *				"(f8, f8), (f8, f8)"
 *				also supports the older style "(f8, f8, f8, f8)"
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn box_in(fcinfo: FunctionCallInfo) -> Datum {
    let str: *mut c_char = PG_GETARG_CSTRING(fcinfo, 0);
    let escontext: *mut Node = (*fcinfo).context;
    let box_: *mut BOX = palloc_object::<BOX>();
    let mut isopen: bool = false;
    let x: float8;
    let y: float8;

    if !path_decode(
        str,
        false,
        2,
        &raw mut (*box_).high,
        &raw mut isopen,
        null_mut(),
        c"box".as_ptr(),
        str,
        escontext,
    ) {
        PG_RETURN_NULL!(fcinfo);
    }

    /* reorder corners if necessary... */
    if float8_lt((*box_).high.x, (*box_).low.x) {
        x = (*box_).high.x;
        (*box_).high.x = (*box_).low.x;
        (*box_).low.x = x;
    }
    if float8_lt((*box_).high.y, (*box_).low.y) {
        y = (*box_).high.y;
        (*box_).high.y = (*box_).low.y;
        (*box_).low.y = y;
    }

    BoxPGetDatum(box_)
}

/*
 * box_out -		convert a box to external form.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn box_out(fcinfo: FunctionCallInfo) -> Datum {
    let box_: *mut BOX = PG_GETARG_BOX_P(fcinfo, 0);

    CStringGetDatum(path_encode(PATH_NONE, 2, &raw mut (*box_).high))
}

/*
 *		box_recv			- converts external binary format to box
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn box_recv(fcinfo: FunctionCallInfo) -> Datum {
    let buf: StringInfo = PG_GETARG_POINTER(fcinfo, 0) as StringInfo;
    let box_: *mut BOX;
    let x: float8;
    let y: float8;

    box_ = palloc_object::<BOX>();

    (*box_).high.x = pq_getmsgfloat8(buf);
    (*box_).high.y = pq_getmsgfloat8(buf);
    (*box_).low.x = pq_getmsgfloat8(buf);
    (*box_).low.y = pq_getmsgfloat8(buf);

    /* reorder corners if necessary... */
    if float8_lt((*box_).high.x, (*box_).low.x) {
        x = (*box_).high.x;
        (*box_).high.x = (*box_).low.x;
        (*box_).low.x = x;
    }
    if float8_lt((*box_).high.y, (*box_).low.y) {
        y = (*box_).high.y;
        (*box_).high.y = (*box_).low.y;
        (*box_).low.y = y;
    }

    BoxPGetDatum(box_)
}

/*
 *		box_send			- converts box to binary format
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn box_send(fcinfo: FunctionCallInfo) -> Datum {
    let box_: *mut BOX = PG_GETARG_BOX_P(fcinfo, 0);
    let mut buf = MaybeUninit::<StringInfoData>::uninit();

    pq_begintypsend(buf.as_mut_ptr());
    pq_sendfloat8(buf.as_mut_ptr(), (*box_).high.x);
    pq_sendfloat8(buf.as_mut_ptr(), (*box_).high.y);
    pq_sendfloat8(buf.as_mut_ptr(), (*box_).low.x);
    pq_sendfloat8(buf.as_mut_ptr(), (*box_).low.y);
    PointerGetDatum(pq_endtypsend(buf.as_mut_ptr()))
}

/*
 * box_construct	-		fill in a new box.
 */
unsafe fn box_construct(result: *mut BOX, pt1: *mut Point, pt2: *mut Point) {
    if float8_gt((*pt1).x, (*pt2).x) {
        (*result).high.x = (*pt1).x;
        (*result).low.x = (*pt2).x;
    } else {
        (*result).high.x = (*pt2).x;
        (*result).low.x = (*pt1).x;
    }
    if float8_gt((*pt1).y, (*pt2).y) {
        (*result).high.y = (*pt1).y;
        (*result).low.y = (*pt2).y;
    } else {
        (*result).high.y = (*pt2).y;
        (*result).low.y = (*pt1).y;
    }
}

/*----------------------------------------------------------
 *	Relational operators for BOXes.
 *		<, >, <=, >=, and == are based on box area.
 *---------------------------------------------------------*/

/*
 * box_same		-		are two boxes identical?
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn box_same(fcinfo: FunctionCallInfo) -> Datum {
    let box1: *mut BOX = PG_GETARG_BOX_P(fcinfo, 0);
    let box2: *mut BOX = PG_GETARG_BOX_P(fcinfo, 1);

    BoolGetDatum(
        point_eq_point(&raw mut (*box1).high, &raw mut (*box2).high)
            && point_eq_point(&raw mut (*box1).low, &raw mut (*box2).low),
    )
}

/*
 * box_overlap		-		does box1 overlap box2?
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn box_overlap(fcinfo: FunctionCallInfo) -> Datum {
    let box1: *mut BOX = PG_GETARG_BOX_P(fcinfo, 0);
    let box2: *mut BOX = PG_GETARG_BOX_P(fcinfo, 1);

    BoolGetDatum(box_ov(box1, box2))
}

unsafe fn box_ov(box1: *mut BOX, box2: *mut BOX) -> bool {
    FPle((*box1).low.x, (*box2).high.x)
        && FPle((*box2).low.x, (*box1).high.x)
        && FPle((*box1).low.y, (*box2).high.y)
        && FPle((*box2).low.y, (*box1).high.y)
}

/*
 * box_left		-		is box1 strictly left of box2?
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn box_left(fcinfo: FunctionCallInfo) -> Datum {
    let box1: *mut BOX = PG_GETARG_BOX_P(fcinfo, 0);
    let box2: *mut BOX = PG_GETARG_BOX_P(fcinfo, 1);

    BoolGetDatum(FPlt((*box1).high.x, (*box2).low.x))
}

/*
 * box_overleft	-		is the right edge of box1 at or left of
 *								the right edge of box2?
 *
 *		This is "less than or equal" for the end of a time range,
 *		when time ranges are stored as rectangles.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn box_overleft(fcinfo: FunctionCallInfo) -> Datum {
    let box1: *mut BOX = PG_GETARG_BOX_P(fcinfo, 0);
    let box2: *mut BOX = PG_GETARG_BOX_P(fcinfo, 1);

    BoolGetDatum(FPle((*box1).high.x, (*box2).high.x))
}

/*
 * box_right		-		is box1 strictly right of box2?
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn box_right(fcinfo: FunctionCallInfo) -> Datum {
    let box1: *mut BOX = PG_GETARG_BOX_P(fcinfo, 0);
    let box2: *mut BOX = PG_GETARG_BOX_P(fcinfo, 1);

    BoolGetDatum(FPgt((*box1).low.x, (*box2).high.x))
}

/*
 * box_overright	-		is the left edge of box1 at or right of
 *								the left edge of box2?
 *
 *		This is "greater than or equal" for time ranges, when time ranges
 *		are stored as rectangles.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn box_overright(fcinfo: FunctionCallInfo) -> Datum {
    let box1: *mut BOX = PG_GETARG_BOX_P(fcinfo, 0);
    let box2: *mut BOX = PG_GETARG_BOX_P(fcinfo, 1);

    BoolGetDatum(FPge((*box1).low.x, (*box2).low.x))
}

/*
 * box_below		-		is box1 strictly below box2?
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn box_below(fcinfo: FunctionCallInfo) -> Datum {
    let box1: *mut BOX = PG_GETARG_BOX_P(fcinfo, 0);
    let box2: *mut BOX = PG_GETARG_BOX_P(fcinfo, 1);

    BoolGetDatum(FPlt((*box1).high.y, (*box2).low.y))
}

/*
 * box_overbelow	-		is the upper edge of box1 at or below
 *								the upper edge of box2?
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn box_overbelow(fcinfo: FunctionCallInfo) -> Datum {
    let box1: *mut BOX = PG_GETARG_BOX_P(fcinfo, 0);
    let box2: *mut BOX = PG_GETARG_BOX_P(fcinfo, 1);

    BoolGetDatum(FPle((*box1).high.y, (*box2).high.y))
}

/*
 * box_above		-		is box1 strictly above box2?
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn box_above(fcinfo: FunctionCallInfo) -> Datum {
    let box1: *mut BOX = PG_GETARG_BOX_P(fcinfo, 0);
    let box2: *mut BOX = PG_GETARG_BOX_P(fcinfo, 1);

    BoolGetDatum(FPgt((*box1).low.y, (*box2).high.y))
}

/*
 * box_overabove	-		is the lower edge of box1 at or above
 *								the lower edge of box2?
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn box_overabove(fcinfo: FunctionCallInfo) -> Datum {
    let box1: *mut BOX = PG_GETARG_BOX_P(fcinfo, 0);
    let box2: *mut BOX = PG_GETARG_BOX_P(fcinfo, 1);

    BoolGetDatum(FPge((*box1).low.y, (*box2).low.y))
}

/*
 * box_contained	-		is box1 contained by box2?
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn box_contained(fcinfo: FunctionCallInfo) -> Datum {
    let box1: *mut BOX = PG_GETARG_BOX_P(fcinfo, 0);
    let box2: *mut BOX = PG_GETARG_BOX_P(fcinfo, 1);

    BoolGetDatum(box_contain_box(box2, box1))
}

/*
 * box_contain		-		does box1 contain box2?
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn box_contain(fcinfo: FunctionCallInfo) -> Datum {
    let box1: *mut BOX = PG_GETARG_BOX_P(fcinfo, 0);
    let box2: *mut BOX = PG_GETARG_BOX_P(fcinfo, 1);

    BoolGetDatum(box_contain_box(box1, box2))
}

/*
 * Check whether the second box is in the first box or on its border
 */
unsafe fn box_contain_box(contains_box: *mut BOX, contained_box: *mut BOX) -> bool {
    FPge((*contains_box).high.x, (*contained_box).high.x)
        && FPle((*contains_box).low.x, (*contained_box).low.x)
        && FPge((*contains_box).high.y, (*contained_box).high.y)
        && FPle((*contains_box).low.y, (*contained_box).low.y)
}

/*
 * box_positionop	-
 *				is box1 entirely {above,below} box2?
 *
 * box_below_eq and box_above_eq are obsolete versions that (probably
 * erroneously) accept the equal-boundaries case.  Since these are not
 * in sync with the box_left and box_right code, they are deprecated and
 * not supported in the PG 8.1 rtree operator class extension.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn box_below_eq(fcinfo: FunctionCallInfo) -> Datum {
    let box1: *mut BOX = PG_GETARG_BOX_P(fcinfo, 0);
    let box2: *mut BOX = PG_GETARG_BOX_P(fcinfo, 1);

    BoolGetDatum(FPle((*box1).high.y, (*box2).low.y))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn box_above_eq(fcinfo: FunctionCallInfo) -> Datum {
    let box1: *mut BOX = PG_GETARG_BOX_P(fcinfo, 0);
    let box2: *mut BOX = PG_GETARG_BOX_P(fcinfo, 1);

    BoolGetDatum(FPge((*box1).low.y, (*box2).high.y))
}

/*
 * box_relop		-		is area(box1) relop area(box2), within
 *								our accuracy constraint?
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn box_lt(fcinfo: FunctionCallInfo) -> Datum {
    let box1: *mut BOX = PG_GETARG_BOX_P(fcinfo, 0);
    let box2: *mut BOX = PG_GETARG_BOX_P(fcinfo, 1);

    BoolGetDatum(FPlt(box_ar(box1), box_ar(box2)))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn box_gt(fcinfo: FunctionCallInfo) -> Datum {
    let box1: *mut BOX = PG_GETARG_BOX_P(fcinfo, 0);
    let box2: *mut BOX = PG_GETARG_BOX_P(fcinfo, 1);

    BoolGetDatum(FPgt(box_ar(box1), box_ar(box2)))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn box_eq(fcinfo: FunctionCallInfo) -> Datum {
    let box1: *mut BOX = PG_GETARG_BOX_P(fcinfo, 0);
    let box2: *mut BOX = PG_GETARG_BOX_P(fcinfo, 1);

    BoolGetDatum(FPeq(box_ar(box1), box_ar(box2)))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn box_le(fcinfo: FunctionCallInfo) -> Datum {
    let box1: *mut BOX = PG_GETARG_BOX_P(fcinfo, 0);
    let box2: *mut BOX = PG_GETARG_BOX_P(fcinfo, 1);

    BoolGetDatum(FPle(box_ar(box1), box_ar(box2)))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn box_ge(fcinfo: FunctionCallInfo) -> Datum {
    let box1: *mut BOX = PG_GETARG_BOX_P(fcinfo, 0);
    let box2: *mut BOX = PG_GETARG_BOX_P(fcinfo, 1);

    BoolGetDatum(FPge(box_ar(box1), box_ar(box2)))
}

/*----------------------------------------------------------
 *	"Arithmetic" operators on boxes.
 *---------------------------------------------------------*/

/*
 * box_area		-		returns the area of the box.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn box_area(fcinfo: FunctionCallInfo) -> Datum {
    let box_: *mut BOX = PG_GETARG_BOX_P(fcinfo, 0);

    Float8GetDatum(box_ar(box_))
}

/*
 * box_width		-		returns the width of the box
 *								  (horizontal magnitude).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn box_width(fcinfo: FunctionCallInfo) -> Datum {
    let box_: *mut BOX = PG_GETARG_BOX_P(fcinfo, 0);

    Float8GetDatum(box_wd(box_))
}

/*
 * box_height		-		returns the height of the box
 *								  (vertical magnitude).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn box_height(fcinfo: FunctionCallInfo) -> Datum {
    let box_: *mut BOX = PG_GETARG_BOX_P(fcinfo, 0);

    Float8GetDatum(box_ht(box_))
}

/*
 * box_distance	-		returns the distance between the
 *								  center points of two boxes.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn box_distance(fcinfo: FunctionCallInfo) -> Datum {
    let box1: *mut BOX = PG_GETARG_BOX_P(fcinfo, 0);
    let box2: *mut BOX = PG_GETARG_BOX_P(fcinfo, 1);
    let mut a = MaybeUninit::<Point>::uninit();
    let mut b = MaybeUninit::<Point>::uninit();

    box_cn(a.as_mut_ptr(), box1, null_mut());
    box_cn(b.as_mut_ptr(), box2, null_mut());

    Float8GetDatum(point_dt(a.as_mut_ptr(), b.as_mut_ptr(), null_mut()))
}

/*
 * box_center		-		returns the center point of the box.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn box_center(fcinfo: FunctionCallInfo) -> Datum {
    let box_: *mut BOX = PG_GETARG_BOX_P(fcinfo, 0);
    let result: *mut Point = palloc_object::<Point>();

    box_cn(result, box_, (*fcinfo).context);
    if SOFT_ERROR_OCCURRED((*fcinfo).context) {
        PG_RETURN_NULL!(fcinfo);
    }

    PointPGetDatum(result)
}

/*
 * box_ar	-		returns the area of the box.
 */
unsafe fn box_ar(box_: *mut BOX) -> float8 {
    float8_mul(box_wd(box_), box_ht(box_))
}

/*
 * box_cn	-		stores the centerpoint of the box into *center.
 */
unsafe fn box_cn(center: *mut Point, box_: *mut BOX, escontext: *mut Node) {
    let x: float8;
    let y: float8;

    x = float8_pl_safe((*box_).high.x, (*box_).low.x, escontext);
    if SOFT_ERROR_OCCURRED(escontext) {
        return;
    }

    (*center).x = float8_div_safe(x, 2.0, escontext);
    if SOFT_ERROR_OCCURRED(escontext) {
        return;
    }

    y = float8_pl_safe((*box_).high.y, (*box_).low.y, escontext);
    if SOFT_ERROR_OCCURRED(escontext) {
        return;
    }

    (*center).y = float8_div_safe(y, 2.0, escontext);
    #[allow(clippy::needless_return)]
    if SOFT_ERROR_OCCURRED(escontext) {
        return;
    }
}

/*
 * box_wd	-		returns the width (length) of the box
 *								  (horizontal magnitude).
 */
unsafe fn box_wd(box_: *mut BOX) -> float8 {
    float8_mi((*box_).high.x, (*box_).low.x)
}

/*
 * box_ht	-		returns the height of the box
 *								  (vertical magnitude).
 */
unsafe fn box_ht(box_: *mut BOX) -> float8 {
    float8_mi((*box_).high.y, (*box_).low.y)
}

/*----------------------------------------------------------
 *	Funky operations.
 *---------------------------------------------------------*/

/*
 * box_intersect	-
 *				returns the overlapping portion of two boxes,
 *				  or NULL if they do not intersect.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn box_intersect(fcinfo: FunctionCallInfo) -> Datum {
    let box1: *mut BOX = PG_GETARG_BOX_P(fcinfo, 0);
    let box2: *mut BOX = PG_GETARG_BOX_P(fcinfo, 1);
    let result: *mut BOX;

    if !box_ov(box1, box2) {
        PG_RETURN_NULL!(fcinfo);
    }

    result = palloc_object::<BOX>();

    (*result).high.x = float8_min((*box1).high.x, (*box2).high.x);
    (*result).low.x = float8_max((*box1).low.x, (*box2).low.x);
    (*result).high.y = float8_min((*box1).high.y, (*box2).high.y);
    (*result).low.y = float8_max((*box1).low.y, (*box2).low.y);

    BoxPGetDatum(result)
}

/*
 * box_diagonal	-
 *				returns a line segment which happens to be the
 *				  positive-slope diagonal of "box".
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn box_diagonal(fcinfo: FunctionCallInfo) -> Datum {
    let box_: *mut BOX = PG_GETARG_BOX_P(fcinfo, 0);
    let result: *mut LSEG = palloc_object::<LSEG>();

    statlseg_construct(result, &raw mut (*box_).high, &raw mut (*box_).low);

    LsegPGetDatum(result)
}

/***********************************************************************
 **
 **		Routines for 2D lines.
 **
 ***********************************************************************/

unsafe fn line_decode(
    mut s: *mut c_char,
    str: *const c_char,
    line: *mut LINE,
    escontext: *mut Node,
) -> bool {
    pg_func!(line_decode);

    /* The C's "goto fail", as in pair_decode(). */
    'fail: {
        /* s was already advanced over leading '{' */
        if !single_decode(
            s,
            &raw mut (*line).A,
            &raw mut s,
            c"line".as_ptr(),
            str,
            escontext,
        ) {
            return false;
        }
        /* *s++ != DELIM */
        s = s.offset(1);
        if *s.offset(-1) as c_int != DELIM {
            break 'fail;
        }
        if !single_decode(
            s,
            &raw mut (*line).B,
            &raw mut s,
            c"line".as_ptr(),
            str,
            escontext,
        ) {
            return false;
        }
        /* *s++ != DELIM */
        s = s.offset(1);
        if *s.offset(-1) as c_int != DELIM {
            break 'fail;
        }
        if !single_decode(
            s,
            &raw mut (*line).C,
            &raw mut s,
            c"line".as_ptr(),
            str,
            escontext,
        ) {
            return false;
        }
        /* *s++ != RDELIM_L */
        s = s.offset(1);
        if *s.offset(-1) as c_int != RDELIM_L {
            break 'fail;
        }
        while isspace(*s as c_uchar as c_int) != 0 {
            s = s.offset(1);
        }
        if *s as c_int != b'\0' as c_int {
            break 'fail;
        }
        return true;
    }

    /* fail: */
    ereturn!(
        escontext,
        false,
        errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
        errmsg!("invalid input syntax for type %s: \"%s\"", c"line", str)
    );
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn line_in(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(line_in);
    let str: *mut c_char = PG_GETARG_CSTRING(fcinfo, 0);
    let escontext: *mut Node = (*fcinfo).context;
    let line: *mut LINE = palloc_object::<LINE>();
    let mut lseg = MaybeUninit::<LSEG>::uninit();
    let mut isopen: bool = false;
    let mut s: *mut c_char;

    s = str;
    while isspace(*s as c_uchar as c_int) != 0 {
        s = s.offset(1);
    }
    if *s as c_int == LDELIM_L {
        if !line_decode(s.offset(1), str, line, escontext) {
            PG_RETURN_NULL!(fcinfo);
        }
        if FPzero((*line).A) && FPzero((*line).B) {
            ereturn!(
                escontext,
                0 as Datum,
                errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                errmsg!("invalid line specification: A and B cannot both be zero")
            );
        }
    } else {
        if !path_decode(
            s,
            true,
            2,
            &raw mut (*lseg.as_mut_ptr()).p[0],
            &raw mut isopen,
            null_mut(),
            c"line".as_ptr(),
            str,
            escontext,
        ) {
            PG_RETURN_NULL!(fcinfo);
        }
        if point_eq_point(
            &raw mut (*lseg.as_mut_ptr()).p[0],
            &raw mut (*lseg.as_mut_ptr()).p[1],
        ) {
            ereturn!(
                escontext,
                0 as Datum,
                errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                errmsg!("invalid line specification: must be two distinct points")
            );
        }

        /*
         * XXX lseg_sl() and line_construct() can throw overflow/underflow
         * errors.  Eventually we should allow those to be soft, but the
         * notational pain seems to outweigh the value for now.
         */
        line_construct(
            line,
            &raw mut (*lseg.as_mut_ptr()).p[0],
            lseg_sl(lseg.as_mut_ptr()),
        );
    }

    LinePGetDatum(line)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn line_out(fcinfo: FunctionCallInfo) -> Datum {
    let line: *mut LINE = PG_GETARG_LINE_P(fcinfo, 0);
    let astr: *mut c_char = float8out_internal((*line).A);
    let bstr: *mut c_char = float8out_internal((*line).B);
    let cstr: *mut c_char = float8out_internal((*line).C);

    CStringGetDatum(psprintf!(
        "%c%s%c%s%c%s%c",
        LDELIM_L,
        astr,
        DELIM,
        bstr,
        DELIM,
        cstr,
        RDELIM_L
    ))
}

/*
 *		line_recv			- converts external binary format to line
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn line_recv(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(line_recv);
    let buf: StringInfo = PG_GETARG_POINTER(fcinfo, 0) as StringInfo;
    let line: *mut LINE;

    line = palloc_object::<LINE>();

    (*line).A = pq_getmsgfloat8(buf);
    (*line).B = pq_getmsgfloat8(buf);
    (*line).C = pq_getmsgfloat8(buf);

    if FPzero((*line).A) && FPzero((*line).B) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_BINARY_REPRESENTATION),
            errmsg!("invalid line specification: A and B cannot both be zero")
        );
    }

    LinePGetDatum(line)
}

/*
 *		line_send			- converts line to binary format
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn line_send(fcinfo: FunctionCallInfo) -> Datum {
    let line: *mut LINE = PG_GETARG_LINE_P(fcinfo, 0);
    let mut buf = MaybeUninit::<StringInfoData>::uninit();

    pq_begintypsend(buf.as_mut_ptr());
    pq_sendfloat8(buf.as_mut_ptr(), (*line).A);
    pq_sendfloat8(buf.as_mut_ptr(), (*line).B);
    pq_sendfloat8(buf.as_mut_ptr(), (*line).C);
    PointerGetDatum(pq_endtypsend(buf.as_mut_ptr()))
}

/*----------------------------------------------------------
 *	Conversion routines from one line formula to internal.
 *		Internal form:	Ax+By+C=0
 *---------------------------------------------------------*/

/*
 * Fill already-allocated LINE struct from the point and the slope
 */
unsafe fn line_construct(result: *mut LINE, pt: *mut Point, m: float8) {
    if isinf(m) != 0 {
        /* vertical - use "x = C" */
        (*result).A = -1.0;
        (*result).B = 0.0;
        (*result).C = (*pt).x;
    } else if m == 0.0 {
        /* horizontal - use "y = C" */
        (*result).A = 0.0;
        (*result).B = -1.0;
        (*result).C = (*pt).y;
    } else {
        /* use "mx - y + yinter = 0" */
        (*result).A = m;
        (*result).B = -1.0;
        (*result).C = float8_mi((*pt).y, float8_mul(m, (*pt).x));
        /* on some platforms, the preceding expression tends to produce -0 */
        if (*result).C == 0.0 {
            (*result).C = 0.0;
        }
    }
}

/*
 * line_construct_pp()
 * two points
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn line_construct_pp(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(line_construct_pp);
    let pt1: *mut Point = PG_GETARG_POINT_P(fcinfo, 0);
    let pt2: *mut Point = PG_GETARG_POINT_P(fcinfo, 1);
    let result: *mut LINE = palloc_object::<LINE>();

    if point_eq_point(pt1, pt2) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("invalid line specification: must be two distinct points")
        );
    }

    line_construct(result, pt1, point_sl(pt1, pt2));

    LinePGetDatum(result)
}

/*----------------------------------------------------------
 *	Relative position routines.
 *---------------------------------------------------------*/

#[unsafe(no_mangle)]
pub unsafe extern "C" fn line_intersect(fcinfo: FunctionCallInfo) -> Datum {
    let l1: *mut LINE = PG_GETARG_LINE_P(fcinfo, 0);
    let l2: *mut LINE = PG_GETARG_LINE_P(fcinfo, 1);

    BoolGetDatum(line_interpt_line(null_mut(), l1, l2))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn line_parallel(fcinfo: FunctionCallInfo) -> Datum {
    let l1: *mut LINE = PG_GETARG_LINE_P(fcinfo, 0);
    let l2: *mut LINE = PG_GETARG_LINE_P(fcinfo, 1);

    BoolGetDatum(!line_interpt_line(null_mut(), l1, l2))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn line_perp(fcinfo: FunctionCallInfo) -> Datum {
    let l1: *mut LINE = PG_GETARG_LINE_P(fcinfo, 0);
    let l2: *mut LINE = PG_GETARG_LINE_P(fcinfo, 1);

    if FPzero((*l1).A) {
        return BoolGetDatum(FPzero((*l2).B));
    }
    if FPzero((*l2).A) {
        return BoolGetDatum(FPzero((*l1).B));
    }
    if FPzero((*l1).B) {
        return BoolGetDatum(FPzero((*l2).A));
    }
    if FPzero((*l2).B) {
        return BoolGetDatum(FPzero((*l1).A));
    }

    BoolGetDatum(FPeq(
        float8_div(float8_mul((*l1).A, (*l2).A), float8_mul((*l1).B, (*l2).B)),
        -1.0,
    ))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn line_vertical(fcinfo: FunctionCallInfo) -> Datum {
    let line: *mut LINE = PG_GETARG_LINE_P(fcinfo, 0);

    BoolGetDatum(FPzero((*line).B))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn line_horizontal(fcinfo: FunctionCallInfo) -> Datum {
    let line: *mut LINE = PG_GETARG_LINE_P(fcinfo, 0);

    BoolGetDatum(FPzero((*line).A))
}

/*
 * Check whether the two lines are the same
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn line_eq(fcinfo: FunctionCallInfo) -> Datum {
    let l1: *mut LINE = PG_GETARG_LINE_P(fcinfo, 0);
    let l2: *mut LINE = PG_GETARG_LINE_P(fcinfo, 1);
    let ratio: float8;

    /* If any NaNs are involved, insist on exact equality */
    if unlikely(
        isnan((*l1).A) != 0
            || isnan((*l1).B) != 0
            || isnan((*l1).C) != 0
            || isnan((*l2).A) != 0
            || isnan((*l2).B) != 0
            || isnan((*l2).C) != 0,
    ) {
        return BoolGetDatum(
            float8_eq((*l1).A, (*l2).A)
                && float8_eq((*l1).B, (*l2).B)
                && float8_eq((*l1).C, (*l2).C),
        );
    }

    /* Otherwise, lines whose parameters are proportional are the same */
    if !FPzero((*l2).A) {
        ratio = float8_div((*l1).A, (*l2).A);
    } else if !FPzero((*l2).B) {
        ratio = float8_div((*l1).B, (*l2).B);
    } else if !FPzero((*l2).C) {
        ratio = float8_div((*l1).C, (*l2).C);
    } else {
        ratio = 1.0;
    }

    BoolGetDatum(
        FPeq((*l1).A, float8_mul(ratio, (*l2).A))
            && FPeq((*l1).B, float8_mul(ratio, (*l2).B))
            && FPeq((*l1).C, float8_mul(ratio, (*l2).C)),
    )
}

/*----------------------------------------------------------
 *	Line arithmetic routines.
 *---------------------------------------------------------*/

/*
 * Return slope of the line
 */
unsafe fn line_sl(line: *mut LINE) -> float8 {
    if FPzero((*line).A) {
        return 0.0;
    }
    if FPzero((*line).B) {
        return get_float8_infinity();
    }
    float8_div((*line).A, -(*line).B)
}

/*
 * Return inverse slope of the line
 */
unsafe fn line_invsl(line: *mut LINE) -> float8 {
    if FPzero((*line).A) {
        return get_float8_infinity();
    }
    if FPzero((*line).B) {
        return 0.0;
    }
    float8_div((*line).B, (*line).A)
}

/*
 * line_distance()
 * Distance between two lines.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn line_distance(fcinfo: FunctionCallInfo) -> Datum {
    let l1: *mut LINE = PG_GETARG_LINE_P(fcinfo, 0);
    let l2: *mut LINE = PG_GETARG_LINE_P(fcinfo, 1);
    let ratio: float8;

    if line_interpt_line(null_mut(), l1, l2) {
        /* intersecting? */
        return Float8GetDatum(0.0);
    }

    if !FPzero((*l1).A) && isnan((*l1).A) == 0 && !FPzero((*l2).A) && isnan((*l2).A) == 0 {
        ratio = float8_div((*l1).A, (*l2).A);
    } else if !FPzero((*l1).B) && isnan((*l1).B) == 0 && !FPzero((*l2).B) && isnan((*l2).B) == 0 {
        ratio = float8_div((*l1).B, (*l2).B);
    } else {
        ratio = 1.0;
    }

    Float8GetDatum(float8_div(
        fabs(float8_mi((*l1).C, float8_mul(ratio, (*l2).C))),
        hypot((*l1).A, (*l1).B),
    ))
}

/*
 * line_interpt()
 * Point where two lines l1, l2 intersect (if any)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn line_interpt(fcinfo: FunctionCallInfo) -> Datum {
    let l1: *mut LINE = PG_GETARG_LINE_P(fcinfo, 0);
    let l2: *mut LINE = PG_GETARG_LINE_P(fcinfo, 1);
    let result: *mut Point;

    result = palloc_object::<Point>();

    if !line_interpt_line(result, l1, l2) {
        PG_RETURN_NULL!(fcinfo);
    }
    PointPGetDatum(result)
}

/*
 * Internal version of line_interpt
 *
 * Return whether two lines intersect. If *result is not NULL, it is set to
 * the intersection point.
 *
 * NOTE: If the lines are identical then we will find they are parallel
 * and report "no intersection".  This is a little weird, but since
 * there's no *unique* intersection, maybe it's appropriate behavior.
 *
 * If the lines have NaN constants, we will return true, and the intersection
 * point would have NaN coordinates.  We shouldn't return false in this case
 * because that would mean the lines are parallel.
 */
unsafe fn line_interpt_line(result: *mut Point, l1: *mut LINE, l2: *mut LINE) -> bool {
    let mut x: float8;
    let mut y: float8;

    if !FPzero((*l1).B) {
        if FPeq((*l2).A, float8_mul((*l1).A, float8_div((*l2).B, (*l1).B))) {
            return false;
        }

        x = float8_div(
            float8_mi(float8_mul((*l1).B, (*l2).C), float8_mul((*l2).B, (*l1).C)),
            float8_mi(float8_mul((*l1).A, (*l2).B), float8_mul((*l2).A, (*l1).B)),
        );
        y = float8_div(-float8_pl(float8_mul((*l1).A, x), (*l1).C), (*l1).B);
    } else if !FPzero((*l2).B) {
        if FPeq((*l1).A, float8_mul((*l2).A, float8_div((*l1).B, (*l2).B))) {
            return false;
        }

        x = float8_div(
            float8_mi(float8_mul((*l2).B, (*l1).C), float8_mul((*l1).B, (*l2).C)),
            float8_mi(float8_mul((*l2).A, (*l1).B), float8_mul((*l1).A, (*l2).B)),
        );
        y = float8_div(-float8_pl(float8_mul((*l2).A, x), (*l2).C), (*l2).B);
    } else {
        return false;
    }

    /* On some platforms, the preceding expressions tend to produce -0. */
    if x == 0.0 {
        x = 0.0;
    }
    if y == 0.0 {
        y = 0.0;
    }

    if !result.is_null() {
        point_construct(result, x, y);
    }

    true
}

/***********************************************************************
 **
 **		Routines for 2D paths (sequences of line segments, also
 **				called `polylines').
 **
 **				This is not a general package for geometric paths,
 **				which of course include polygons; the emphasis here
 **				is on (for example) usefulness in wire layout.
 **
 ***********************************************************************/

/*----------------------------------------------------------
 *	String to path / path to string conversion.
 *		External format:
 *				"((xcoord, ycoord),... )"
 *				"[(xcoord, ycoord),... ]"
 *				"(xcoord, ycoord),... "
 *				"[xcoord, ycoord,... ]"
 *		Also support older format:
 *				"(closed, npts, xcoord, ycoord,... )"
 *---------------------------------------------------------*/

/*
 * path->p is a flexible array member: element i is
 * (&raw mut (*path).p).cast::<Point>().offset(i as isize).
 */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn path_area(fcinfo: FunctionCallInfo) -> Datum {
    let path: *mut PATH = PG_GETARG_PATH_P(fcinfo, 0);
    let mut area: float8 = 0.0;
    let mut i: c_int;
    let mut j: c_int;

    if (*path).closed == 0 {
        PG_RETURN_NULL!(fcinfo);
    }

    i = 0;
    while i < (*path).npts {
        j = (i + 1) % (*path).npts;
        area = float8_pl(
            area,
            float8_mul(
                (*(&raw mut (*path).p).cast::<Point>().offset(i as isize)).x,
                (*(&raw mut (*path).p).cast::<Point>().offset(j as isize)).y,
            ),
        );
        area = float8_mi(
            area,
            float8_mul(
                (*(&raw mut (*path).p).cast::<Point>().offset(i as isize)).y,
                (*(&raw mut (*path).p).cast::<Point>().offset(j as isize)).x,
            ),
        );
        i += 1;
    }

    Float8GetDatum(float8_div(fabs(area), 2.0))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn path_in(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(path_in);
    let str: *mut c_char = PG_GETARG_CSTRING(fcinfo, 0);
    let escontext: *mut Node = (*fcinfo).context;
    let path: *mut PATH;
    let mut isopen: bool = false;
    let mut s: *mut c_char;
    let npts: c_int;
    let size: c_int;
    let base_size: c_int;
    let mut depth: c_int = 0;

    npts = pair_count(str, b',' as c_char);
    if npts <= 0 {
        ereturn!(
            escontext,
            0 as Datum,
            errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
            errmsg!("invalid input syntax for type %s: \"%s\"", c"path", str)
        );
    }

    s = str;
    while isspace(*s as c_uchar as c_int) != 0 {
        s = s.offset(1);
    }

    /* skip single leading paren */
    if (*s as c_int == LDELIM) && (strrchr(s, LDELIM) == s) {
        s = s.offset(1);
        depth += 1;
    }

    /*
     * sizeof(path->p[0]) is sizeof(Point); the product is computed in
     * size_t and truncated to int on assignment, the sum likewise.
     */
    base_size = size_of::<Point>().wrapping_mul(npts as usize) as c_int;
    size = offset_of!(PATH, p).wrapping_add(base_size as usize) as c_int;

    /* Check for integer overflow */
    if (base_size / npts) as usize != size_of::<Point>() || size <= base_size {
        ereturn!(
            escontext,
            0 as Datum,
            errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
            errmsg!("too many points requested")
        );
    }

    path = palloc(size as Size) as *mut PATH;

    SET_VARSIZE(path, size as Size);
    (*path).npts = npts;

    if !path_decode(
        s,
        true,
        npts,
        (&raw mut (*path).p).cast::<Point>(),
        &raw mut isopen,
        &raw mut s,
        c"path".as_ptr(),
        str,
        escontext,
    ) {
        PG_RETURN_NULL!(fcinfo);
    }

    if depth >= 1 {
        /* *s++ != RDELIM */
        s = s.offset(1);
        if *s.offset(-1) as c_int != RDELIM {
            ereturn!(
                escontext,
                0 as Datum,
                errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                errmsg!("invalid input syntax for type %s: \"%s\"", c"path", str)
            );
        }
        while isspace(*s as c_uchar as c_int) != 0 {
            s = s.offset(1);
        }
    }
    if *s as c_int != b'\0' as c_int {
        ereturn!(
            escontext,
            0 as Datum,
            errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
            errmsg!("invalid input syntax for type %s: \"%s\"", c"path", str)
        );
    }

    (*path).closed = (!isopen) as int32;
    /* prevent instability in unused pad bytes */
    (*path).dummy = 0;

    PathPGetDatum(path)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn path_out(fcinfo: FunctionCallInfo) -> Datum {
    let path: *mut PATH = PG_GETARG_PATH_P(fcinfo, 0);

    CStringGetDatum(path_encode(
        if (*path).closed != 0 {
            PATH_CLOSED
        } else {
            PATH_OPEN
        },
        (*path).npts,
        (&raw mut (*path).p).cast::<Point>(),
    ))
}

/*
 *		path_recv			- converts external binary format to path
 *
 * External representation is closed flag (a boolean byte), int32 number
 * of points, and the points.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn path_recv(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(path_recv);
    let buf: StringInfo = PG_GETARG_POINTER(fcinfo, 0) as StringInfo;
    let path: *mut PATH;
    let closed: c_int;
    let npts: int32;
    let mut i: int32;
    let size: c_int;

    closed = pq_getmsgbyte(buf);
    npts = pq_getmsgint(buf, size_of::<int32>() as c_int) as int32;
    if npts <= 0 || npts >= ((INT_MAX as usize - offset_of!(PATH, p)) / size_of::<Point>()) as int32
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_BINARY_REPRESENTATION),
            errmsg!("invalid number of points in external \"path\" value")
        );
    }

    /* computed in size_t, truncated to int: npts is in range here */
    size =
        offset_of!(PATH, p).wrapping_add(size_of::<Point>().wrapping_mul(npts as usize)) as c_int;
    path = palloc(size as Size) as *mut PATH;

    SET_VARSIZE(path, size as Size);
    (*path).npts = npts;
    (*path).closed = if closed != 0 { 1 } else { 0 };
    /* prevent instability in unused pad bytes */
    (*path).dummy = 0;

    i = 0;
    while i < npts {
        (*(&raw mut (*path).p).cast::<Point>().offset(i as isize)).x = pq_getmsgfloat8(buf);
        (*(&raw mut (*path).p).cast::<Point>().offset(i as isize)).y = pq_getmsgfloat8(buf);
        i += 1;
    }

    PathPGetDatum(path)
}

/*
 *		path_send			- converts path to binary format
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn path_send(fcinfo: FunctionCallInfo) -> Datum {
    let path: *mut PATH = PG_GETARG_PATH_P(fcinfo, 0);
    let mut buf = MaybeUninit::<StringInfoData>::uninit();
    let mut i: int32;

    pq_begintypsend(buf.as_mut_ptr());
    pq_sendbyte(buf.as_mut_ptr(), if (*path).closed != 0 { 1 } else { 0 });
    pq_sendint32(buf.as_mut_ptr(), (*path).npts as uint32);
    i = 0;
    while i < (*path).npts {
        pq_sendfloat8(
            buf.as_mut_ptr(),
            (*(&raw mut (*path).p).cast::<Point>().offset(i as isize)).x,
        );
        pq_sendfloat8(
            buf.as_mut_ptr(),
            (*(&raw mut (*path).p).cast::<Point>().offset(i as isize)).y,
        );
        i += 1;
    }
    PointerGetDatum(pq_endtypsend(buf.as_mut_ptr()))
}

/*----------------------------------------------------------
 *	Relational operators.
 *		These are based on the path cardinality,
 *		as stupid as that sounds.
 *
 *		Better relops and access methods coming soon.
 *---------------------------------------------------------*/

#[unsafe(no_mangle)]
pub unsafe extern "C" fn path_n_lt(fcinfo: FunctionCallInfo) -> Datum {
    let p1: *mut PATH = PG_GETARG_PATH_P(fcinfo, 0);
    let p2: *mut PATH = PG_GETARG_PATH_P(fcinfo, 1);

    BoolGetDatum((*p1).npts < (*p2).npts)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn path_n_gt(fcinfo: FunctionCallInfo) -> Datum {
    let p1: *mut PATH = PG_GETARG_PATH_P(fcinfo, 0);
    let p2: *mut PATH = PG_GETARG_PATH_P(fcinfo, 1);

    BoolGetDatum((*p1).npts > (*p2).npts)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn path_n_eq(fcinfo: FunctionCallInfo) -> Datum {
    let p1: *mut PATH = PG_GETARG_PATH_P(fcinfo, 0);
    let p2: *mut PATH = PG_GETARG_PATH_P(fcinfo, 1);

    BoolGetDatum((*p1).npts == (*p2).npts)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn path_n_le(fcinfo: FunctionCallInfo) -> Datum {
    let p1: *mut PATH = PG_GETARG_PATH_P(fcinfo, 0);
    let p2: *mut PATH = PG_GETARG_PATH_P(fcinfo, 1);

    BoolGetDatum((*p1).npts <= (*p2).npts)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn path_n_ge(fcinfo: FunctionCallInfo) -> Datum {
    let p1: *mut PATH = PG_GETARG_PATH_P(fcinfo, 0);
    let p2: *mut PATH = PG_GETARG_PATH_P(fcinfo, 1);

    BoolGetDatum((*p1).npts >= (*p2).npts)
}

/*----------------------------------------------------------
 * Conversion operators.
 *---------------------------------------------------------*/

#[unsafe(no_mangle)]
pub unsafe extern "C" fn path_isclosed(fcinfo: FunctionCallInfo) -> Datum {
    let path: *mut PATH = PG_GETARG_PATH_P(fcinfo, 0);

    /* PG_RETURN_BOOL(path->closed): BoolGetDatum((bool) closed) */
    BoolGetDatum((*path).closed != 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn path_isopen(fcinfo: FunctionCallInfo) -> Datum {
    let path: *mut PATH = PG_GETARG_PATH_P(fcinfo, 0);

    BoolGetDatum((*path).closed == 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn path_npoints(fcinfo: FunctionCallInfo) -> Datum {
    let path: *mut PATH = PG_GETARG_PATH_P(fcinfo, 0);

    Int32GetDatum((*path).npts)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn path_close(fcinfo: FunctionCallInfo) -> Datum {
    let path: *mut PATH = PG_GETARG_PATH_P_COPY(fcinfo, 0);

    (*path).closed = true as int32;

    PathPGetDatum(path)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn path_open(fcinfo: FunctionCallInfo) -> Datum {
    let path: *mut PATH = PG_GETARG_PATH_P_COPY(fcinfo, 0);

    (*path).closed = false as int32;

    PathPGetDatum(path)
}

/*
 * path_inter -
 *		Does p1 intersect p2 at any point?
 *		Use bounding boxes for a quick (O(n)) check, then do a
 *		O(n^2) iterative edge check.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn path_inter(fcinfo: FunctionCallInfo) -> Datum {
    let p1: *mut PATH = PG_GETARG_PATH_P(fcinfo, 0);
    let p2: *mut PATH = PG_GETARG_PATH_P(fcinfo, 1);
    let mut b1: BOX = BOX {
        high: Point { x: 0.0, y: 0.0 },
        low: Point { x: 0.0, y: 0.0 },
    };
    let mut b2: BOX = BOX {
        high: Point { x: 0.0, y: 0.0 },
        low: Point { x: 0.0, y: 0.0 },
    };
    let mut i: c_int;
    let mut j: c_int;
    let mut seg1 = MaybeUninit::<LSEG>::uninit();
    let mut seg2 = MaybeUninit::<LSEG>::uninit();
    /* Not in the C: pp1[i] is p1->p[i], pp2[j] is p2->p[j]. */
    let pp1: *mut Point = (&raw mut (*p1).p).cast::<Point>();
    let pp2: *mut Point = (&raw mut (*p2).p).cast::<Point>();

    Assert!((*p1).npts > 0 && (*p2).npts > 0);

    /* b1.high.x = b1.low.x = p1->p[0].x; and likewise */
    b1.low.x = (*pp1.offset(0)).x;
    b1.high.x = b1.low.x;
    b1.low.y = (*pp1.offset(0)).y;
    b1.high.y = b1.low.y;
    i = 1;
    while i < (*p1).npts {
        b1.high.x = float8_max((*pp1.offset(i as isize)).x, b1.high.x);
        b1.high.y = float8_max((*pp1.offset(i as isize)).y, b1.high.y);
        b1.low.x = float8_min((*pp1.offset(i as isize)).x, b1.low.x);
        b1.low.y = float8_min((*pp1.offset(i as isize)).y, b1.low.y);
        i += 1;
    }
    b2.low.x = (*pp2.offset(0)).x;
    b2.high.x = b2.low.x;
    b2.low.y = (*pp2.offset(0)).y;
    b2.high.y = b2.low.y;
    i = 1;
    while i < (*p2).npts {
        b2.high.x = float8_max((*pp2.offset(i as isize)).x, b2.high.x);
        b2.high.y = float8_max((*pp2.offset(i as isize)).y, b2.high.y);
        b2.low.x = float8_min((*pp2.offset(i as isize)).x, b2.low.x);
        b2.low.y = float8_min((*pp2.offset(i as isize)).y, b2.low.y);
        i += 1;
    }
    if !box_ov(&raw mut b1, &raw mut b2) {
        return BoolGetDatum(false);
    }

    /* pairwise check lseg intersections */
    i = 0;
    while i < (*p1).npts {
        let iprev: c_int;

        if i > 0 {
            iprev = i - 1;
        } else {
            if (*p1).closed == 0 {
                i += 1;
                continue;
            }
            iprev = (*p1).npts - 1; /* include the closure segment */
        }

        j = 0;
        while j < (*p2).npts {
            let jprev: c_int;

            if j > 0 {
                jprev = j - 1;
            } else {
                if (*p2).closed == 0 {
                    j += 1;
                    continue;
                }
                jprev = (*p2).npts - 1; /* include the closure segment */
            }

            statlseg_construct(
                seg1.as_mut_ptr(),
                pp1.offset(iprev as isize),
                pp1.offset(i as isize),
            );
            statlseg_construct(
                seg2.as_mut_ptr(),
                pp2.offset(jprev as isize),
                pp2.offset(j as isize),
            );
            if lseg_interpt_lseg(null_mut(), seg1.as_mut_ptr(), seg2.as_mut_ptr()) {
                return BoolGetDatum(true);
            }
            j += 1;
        }
        i += 1;
    }

    /* if we dropped through, no two segs intersected */
    BoolGetDatum(false)
}

/*
 * path_distance()
 * This essentially does a cartesian product of the lsegs in the
 *	two paths, and finds the min distance between any two lsegs
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn path_distance(fcinfo: FunctionCallInfo) -> Datum {
    let p1: *mut PATH = PG_GETARG_PATH_P(fcinfo, 0);
    let p2: *mut PATH = PG_GETARG_PATH_P(fcinfo, 1);
    let mut min: float8 = 0.0; /* initialize to keep compiler quiet */
    let mut have_min: bool = false;
    let mut tmp: float8;
    let mut i: c_int;
    let mut j: c_int;
    let mut seg1 = MaybeUninit::<LSEG>::uninit();
    let mut seg2 = MaybeUninit::<LSEG>::uninit();
    /* Not in the C: pp1[i] is p1->p[i], pp2[j] is p2->p[j]. */
    let pp1: *mut Point = (&raw mut (*p1).p).cast::<Point>();
    let pp2: *mut Point = (&raw mut (*p2).p).cast::<Point>();

    i = 0;
    while i < (*p1).npts {
        let iprev: c_int;

        if i > 0 {
            iprev = i - 1;
        } else {
            if (*p1).closed == 0 {
                i += 1;
                continue;
            }
            iprev = (*p1).npts - 1; /* include the closure segment */
        }

        j = 0;
        while j < (*p2).npts {
            let jprev: c_int;

            if j > 0 {
                jprev = j - 1;
            } else {
                if (*p2).closed == 0 {
                    j += 1;
                    continue;
                }
                jprev = (*p2).npts - 1; /* include the closure segment */
            }

            statlseg_construct(
                seg1.as_mut_ptr(),
                pp1.offset(iprev as isize),
                pp1.offset(i as isize),
            );
            statlseg_construct(
                seg2.as_mut_ptr(),
                pp2.offset(jprev as isize),
                pp2.offset(j as isize),
            );

            tmp = lseg_closept_lseg(null_mut(), seg1.as_mut_ptr(), seg2.as_mut_ptr());
            if !have_min || float8_lt(tmp, min) {
                min = tmp;
                have_min = true;
            }
            j += 1;
        }
        i += 1;
    }

    if !have_min {
        PG_RETURN_NULL!(fcinfo);
    }

    Float8GetDatum(min)
}

/*----------------------------------------------------------
 *	"Arithmetic" operations.
 *---------------------------------------------------------*/

#[unsafe(no_mangle)]
pub unsafe extern "C" fn path_length(fcinfo: FunctionCallInfo) -> Datum {
    let path: *mut PATH = PG_GETARG_PATH_P(fcinfo, 0);
    let mut result: float8 = 0.0;
    let mut i: c_int;
    /* Not in the C: pp[i] is path->p[i]. */
    let pp: *mut Point = (&raw mut (*path).p).cast::<Point>();

    i = 0;
    while i < (*path).npts {
        let iprev: c_int;

        if i > 0 {
            iprev = i - 1;
        } else {
            if (*path).closed == 0 {
                i += 1;
                continue;
            }
            iprev = (*path).npts - 1; /* include the closure segment */
        }

        result = float8_pl(
            result,
            point_dt(pp.offset(iprev as isize), pp.offset(i as isize), null_mut()),
        );
        i += 1;
    }

    Float8GetDatum(result)
}

/***********************************************************************
 **
 **		Routines for 2D points.
 **
 ***********************************************************************/

/*----------------------------------------------------------
 *	String to point, point to string conversion.
 *		External format:
 *				"(x,y)"
 *				"x,y"
 *---------------------------------------------------------*/

#[unsafe(no_mangle)]
pub unsafe extern "C" fn point_in(fcinfo: FunctionCallInfo) -> Datum {
    let str: *mut c_char = PG_GETARG_CSTRING(fcinfo, 0);
    let point: *mut Point = palloc_object::<Point>();

    /* Ignore failure from pair_decode, since our return value won't matter */
    pair_decode(
        str,
        &raw mut (*point).x,
        &raw mut (*point).y,
        null_mut(),
        c"point".as_ptr(),
        str,
        (*fcinfo).context,
    );
    PointPGetDatum(point)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn point_out(fcinfo: FunctionCallInfo) -> Datum {
    let pt: *mut Point = PG_GETARG_POINT_P(fcinfo, 0);

    CStringGetDatum(path_encode(PATH_NONE, 1, pt))
}

/*
 *		point_recv			- converts external binary format to point
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn point_recv(fcinfo: FunctionCallInfo) -> Datum {
    let buf: StringInfo = PG_GETARG_POINTER(fcinfo, 0) as StringInfo;
    let point: *mut Point;

    point = palloc_object::<Point>();
    (*point).x = pq_getmsgfloat8(buf);
    (*point).y = pq_getmsgfloat8(buf);
    PointPGetDatum(point)
}

/*
 *		point_send			- converts point to binary format
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn point_send(fcinfo: FunctionCallInfo) -> Datum {
    let pt: *mut Point = PG_GETARG_POINT_P(fcinfo, 0);
    let mut buf = MaybeUninit::<StringInfoData>::uninit();

    pq_begintypsend(buf.as_mut_ptr());
    pq_sendfloat8(buf.as_mut_ptr(), (*pt).x);
    pq_sendfloat8(buf.as_mut_ptr(), (*pt).y);
    PointerGetDatum(pq_endtypsend(buf.as_mut_ptr()))
}

/*
 * Initialize a point
 */
unsafe fn point_construct(result: *mut Point, x: float8, y: float8) {
    (*result).x = x;
    (*result).y = y;
}

/*----------------------------------------------------------
 *	Relational operators for Points.
 *		Since we do have a sense of coordinates being
 *		"equal" to a given accuracy (point_vert, point_horiz),
 *		the other ops must preserve that sense.  This means
 *		that results may, strictly speaking, be a lie (unless
 *		EPSILON = 0.0).
 *---------------------------------------------------------*/

#[unsafe(no_mangle)]
pub unsafe extern "C" fn point_left(fcinfo: FunctionCallInfo) -> Datum {
    let pt1: *mut Point = PG_GETARG_POINT_P(fcinfo, 0);
    let pt2: *mut Point = PG_GETARG_POINT_P(fcinfo, 1);

    BoolGetDatum(FPlt((*pt1).x, (*pt2).x))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn point_right(fcinfo: FunctionCallInfo) -> Datum {
    let pt1: *mut Point = PG_GETARG_POINT_P(fcinfo, 0);
    let pt2: *mut Point = PG_GETARG_POINT_P(fcinfo, 1);

    BoolGetDatum(FPgt((*pt1).x, (*pt2).x))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn point_above(fcinfo: FunctionCallInfo) -> Datum {
    let pt1: *mut Point = PG_GETARG_POINT_P(fcinfo, 0);
    let pt2: *mut Point = PG_GETARG_POINT_P(fcinfo, 1);

    BoolGetDatum(FPgt((*pt1).y, (*pt2).y))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn point_below(fcinfo: FunctionCallInfo) -> Datum {
    let pt1: *mut Point = PG_GETARG_POINT_P(fcinfo, 0);
    let pt2: *mut Point = PG_GETARG_POINT_P(fcinfo, 1);

    BoolGetDatum(FPlt((*pt1).y, (*pt2).y))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn point_vert(fcinfo: FunctionCallInfo) -> Datum {
    let pt1: *mut Point = PG_GETARG_POINT_P(fcinfo, 0);
    let pt2: *mut Point = PG_GETARG_POINT_P(fcinfo, 1);

    BoolGetDatum(FPeq((*pt1).x, (*pt2).x))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn point_horiz(fcinfo: FunctionCallInfo) -> Datum {
    let pt1: *mut Point = PG_GETARG_POINT_P(fcinfo, 0);
    let pt2: *mut Point = PG_GETARG_POINT_P(fcinfo, 1);

    BoolGetDatum(FPeq((*pt1).y, (*pt2).y))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn point_eq(fcinfo: FunctionCallInfo) -> Datum {
    let pt1: *mut Point = PG_GETARG_POINT_P(fcinfo, 0);
    let pt2: *mut Point = PG_GETARG_POINT_P(fcinfo, 1);

    BoolGetDatum(point_eq_point(pt1, pt2))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn point_ne(fcinfo: FunctionCallInfo) -> Datum {
    let pt1: *mut Point = PG_GETARG_POINT_P(fcinfo, 0);
    let pt2: *mut Point = PG_GETARG_POINT_P(fcinfo, 1);

    BoolGetDatum(!point_eq_point(pt1, pt2))
}

/*
 * Check whether the two points are the same
 */
unsafe fn point_eq_point(pt1: *mut Point, pt2: *mut Point) -> bool {
    /* If any NaNs are involved, insist on exact equality */
    if unlikely(
        isnan((*pt1).x) != 0
            || isnan((*pt1).y) != 0
            || isnan((*pt2).x) != 0
            || isnan((*pt2).y) != 0,
    ) {
        return float8_eq((*pt1).x, (*pt2).x) && float8_eq((*pt1).y, (*pt2).y);
    }

    FPeq((*pt1).x, (*pt2).x) && FPeq((*pt1).y, (*pt2).y)
}

/*----------------------------------------------------------
 *	"Arithmetic" operators on points.
 *---------------------------------------------------------*/

#[unsafe(no_mangle)]
pub unsafe extern "C" fn point_distance(fcinfo: FunctionCallInfo) -> Datum {
    let pt1: *mut Point = PG_GETARG_POINT_P(fcinfo, 0);
    let pt2: *mut Point = PG_GETARG_POINT_P(fcinfo, 1);

    Float8GetDatum(point_dt(pt1, pt2, null_mut()))
}

unsafe fn point_dt(pt1: *mut Point, pt2: *mut Point, escontext: *mut Node) -> float8 {
    let x: float8;
    let y: float8;

    x = float8_mi_safe((*pt1).x, (*pt2).x, escontext);
    if unlikely(SOFT_ERROR_OCCURRED(escontext)) {
        return 0.0;
    }

    y = float8_mi_safe((*pt1).y, (*pt2).y, escontext);
    if unlikely(SOFT_ERROR_OCCURRED(escontext)) {
        return 0.0;
    }

    hypot(x, y)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn point_slope(fcinfo: FunctionCallInfo) -> Datum {
    let pt1: *mut Point = PG_GETARG_POINT_P(fcinfo, 0);
    let pt2: *mut Point = PG_GETARG_POINT_P(fcinfo, 1);

    Float8GetDatum(point_sl(pt1, pt2))
}

/*
 * Return slope of two points
 *
 * Note that this function returns Inf when the points are the same.
 */
unsafe fn point_sl(pt1: *mut Point, pt2: *mut Point) -> float8 {
    if FPeq((*pt1).x, (*pt2).x) {
        return get_float8_infinity();
    }
    if FPeq((*pt1).y, (*pt2).y) {
        return 0.0;
    }
    float8_div(float8_mi((*pt1).y, (*pt2).y), float8_mi((*pt1).x, (*pt2).x))
}

/*
 * Return inverse slope of two points
 *
 * Note that this function returns 0.0 when the points are the same.
 */
unsafe fn point_invsl(pt1: *mut Point, pt2: *mut Point) -> float8 {
    if FPeq((*pt1).x, (*pt2).x) {
        return 0.0;
    }
    if FPeq((*pt1).y, (*pt2).y) {
        return get_float8_infinity();
    }
    float8_div(float8_mi((*pt1).x, (*pt2).x), float8_mi((*pt2).y, (*pt1).y))
}

/***********************************************************************
 **
 **		Routines for 2D line segments.
 **
 ***********************************************************************/

/*----------------------------------------------------------
 *	String to lseg, lseg to string conversion.
 *		External forms: "[(x1, y1), (x2, y2)]"
 *						"(x1, y1), (x2, y2)"
 *						"x1, y1, x2, y2"
 *		closed form ok	"((x1, y1), (x2, y2))"
 *		(old form)		"(x1, y1, x2, y2)"
 *---------------------------------------------------------*/

#[unsafe(no_mangle)]
pub unsafe extern "C" fn lseg_in(fcinfo: FunctionCallInfo) -> Datum {
    let str: *mut c_char = PG_GETARG_CSTRING(fcinfo, 0);
    let escontext: *mut Node = (*fcinfo).context;
    let lseg: *mut LSEG = palloc_object::<LSEG>();
    let mut isopen: bool = false;

    if !path_decode(
        str,
        true,
        2,
        &raw mut (*lseg).p[0],
        &raw mut isopen,
        null_mut(),
        c"lseg".as_ptr(),
        str,
        escontext,
    ) {
        PG_RETURN_NULL!(fcinfo);
    }

    LsegPGetDatum(lseg)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn lseg_out(fcinfo: FunctionCallInfo) -> Datum {
    let ls: *mut LSEG = PG_GETARG_LSEG_P(fcinfo, 0);

    CStringGetDatum(path_encode(PATH_OPEN, 2, &raw mut (*ls).p[0]))
}

/*
 *		lseg_recv			- converts external binary format to lseg
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn lseg_recv(fcinfo: FunctionCallInfo) -> Datum {
    let buf: StringInfo = PG_GETARG_POINTER(fcinfo, 0) as StringInfo;
    let lseg: *mut LSEG;

    lseg = palloc_object::<LSEG>();

    (*lseg).p[0].x = pq_getmsgfloat8(buf);
    (*lseg).p[0].y = pq_getmsgfloat8(buf);
    (*lseg).p[1].x = pq_getmsgfloat8(buf);
    (*lseg).p[1].y = pq_getmsgfloat8(buf);

    LsegPGetDatum(lseg)
}

/*
 *		lseg_send			- converts lseg to binary format
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn lseg_send(fcinfo: FunctionCallInfo) -> Datum {
    let ls: *mut LSEG = PG_GETARG_LSEG_P(fcinfo, 0);
    let mut buf = MaybeUninit::<StringInfoData>::uninit();

    pq_begintypsend(buf.as_mut_ptr());
    pq_sendfloat8(buf.as_mut_ptr(), (*ls).p[0].x);
    pq_sendfloat8(buf.as_mut_ptr(), (*ls).p[0].y);
    pq_sendfloat8(buf.as_mut_ptr(), (*ls).p[1].x);
    pq_sendfloat8(buf.as_mut_ptr(), (*ls).p[1].y);
    PointerGetDatum(pq_endtypsend(buf.as_mut_ptr()))
}

/*
 * lseg_construct -
 *		form a LSEG from two Points.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn lseg_construct(fcinfo: FunctionCallInfo) -> Datum {
    let pt1: *mut Point = PG_GETARG_POINT_P(fcinfo, 0);
    let pt2: *mut Point = PG_GETARG_POINT_P(fcinfo, 1);
    let result: *mut LSEG = palloc_object::<LSEG>();

    statlseg_construct(result, pt1, pt2);

    LsegPGetDatum(result)
}

/* like lseg_construct, but assume space already allocated */
unsafe fn statlseg_construct(lseg: *mut LSEG, pt1: *mut Point, pt2: *mut Point) {
    (*lseg).p[0].x = (*pt1).x;
    (*lseg).p[0].y = (*pt1).y;
    (*lseg).p[1].x = (*pt2).x;
    (*lseg).p[1].y = (*pt2).y;
}

/*
 * Return slope of the line segment
 */
unsafe fn lseg_sl(lseg: *mut LSEG) -> float8 {
    point_sl(&raw mut (*lseg).p[0], &raw mut (*lseg).p[1])
}

/*
 * Return inverse slope of the line segment
 */
unsafe fn lseg_invsl(lseg: *mut LSEG) -> float8 {
    point_invsl(&raw mut (*lseg).p[0], &raw mut (*lseg).p[1])
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn lseg_length(fcinfo: FunctionCallInfo) -> Datum {
    let lseg: *mut LSEG = PG_GETARG_LSEG_P(fcinfo, 0);

    Float8GetDatum(point_dt(
        &raw mut (*lseg).p[0],
        &raw mut (*lseg).p[1],
        null_mut(),
    ))
}

/*----------------------------------------------------------
 *	Relative position routines.
 *---------------------------------------------------------*/

/*
 *  find intersection of the two lines, and see if it falls on
 *  both segments.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn lseg_intersect(fcinfo: FunctionCallInfo) -> Datum {
    let l1: *mut LSEG = PG_GETARG_LSEG_P(fcinfo, 0);
    let l2: *mut LSEG = PG_GETARG_LSEG_P(fcinfo, 1);

    BoolGetDatum(lseg_interpt_lseg(null_mut(), l1, l2))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn lseg_parallel(fcinfo: FunctionCallInfo) -> Datum {
    let l1: *mut LSEG = PG_GETARG_LSEG_P(fcinfo, 0);
    let l2: *mut LSEG = PG_GETARG_LSEG_P(fcinfo, 1);

    BoolGetDatum(FPeq(lseg_sl(l1), lseg_sl(l2)))
}

/*
 * Determine if two line segments are perpendicular.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn lseg_perp(fcinfo: FunctionCallInfo) -> Datum {
    let l1: *mut LSEG = PG_GETARG_LSEG_P(fcinfo, 0);
    let l2: *mut LSEG = PG_GETARG_LSEG_P(fcinfo, 1);

    BoolGetDatum(FPeq(lseg_sl(l1), lseg_invsl(l2)))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn lseg_vertical(fcinfo: FunctionCallInfo) -> Datum {
    let lseg: *mut LSEG = PG_GETARG_LSEG_P(fcinfo, 0);

    BoolGetDatum(FPeq((*lseg).p[0].x, (*lseg).p[1].x))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn lseg_horizontal(fcinfo: FunctionCallInfo) -> Datum {
    let lseg: *mut LSEG = PG_GETARG_LSEG_P(fcinfo, 0);

    BoolGetDatum(FPeq((*lseg).p[0].y, (*lseg).p[1].y))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn lseg_eq(fcinfo: FunctionCallInfo) -> Datum {
    let l1: *mut LSEG = PG_GETARG_LSEG_P(fcinfo, 0);
    let l2: *mut LSEG = PG_GETARG_LSEG_P(fcinfo, 1);

    BoolGetDatum(
        point_eq_point(&raw mut (*l1).p[0], &raw mut (*l2).p[0])
            && point_eq_point(&raw mut (*l1).p[1], &raw mut (*l2).p[1]),
    )
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn lseg_ne(fcinfo: FunctionCallInfo) -> Datum {
    let l1: *mut LSEG = PG_GETARG_LSEG_P(fcinfo, 0);
    let l2: *mut LSEG = PG_GETARG_LSEG_P(fcinfo, 1);

    BoolGetDatum(
        !point_eq_point(&raw mut (*l1).p[0], &raw mut (*l2).p[0])
            || !point_eq_point(&raw mut (*l1).p[1], &raw mut (*l2).p[1]),
    )
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn lseg_lt(fcinfo: FunctionCallInfo) -> Datum {
    let l1: *mut LSEG = PG_GETARG_LSEG_P(fcinfo, 0);
    let l2: *mut LSEG = PG_GETARG_LSEG_P(fcinfo, 1);

    BoolGetDatum(FPlt(
        point_dt(&raw mut (*l1).p[0], &raw mut (*l1).p[1], null_mut()),
        point_dt(&raw mut (*l2).p[0], &raw mut (*l2).p[1], null_mut()),
    ))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn lseg_le(fcinfo: FunctionCallInfo) -> Datum {
    let l1: *mut LSEG = PG_GETARG_LSEG_P(fcinfo, 0);
    let l2: *mut LSEG = PG_GETARG_LSEG_P(fcinfo, 1);

    BoolGetDatum(FPle(
        point_dt(&raw mut (*l1).p[0], &raw mut (*l1).p[1], null_mut()),
        point_dt(&raw mut (*l2).p[0], &raw mut (*l2).p[1], null_mut()),
    ))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn lseg_gt(fcinfo: FunctionCallInfo) -> Datum {
    let l1: *mut LSEG = PG_GETARG_LSEG_P(fcinfo, 0);
    let l2: *mut LSEG = PG_GETARG_LSEG_P(fcinfo, 1);

    BoolGetDatum(FPgt(
        point_dt(&raw mut (*l1).p[0], &raw mut (*l1).p[1], null_mut()),
        point_dt(&raw mut (*l2).p[0], &raw mut (*l2).p[1], null_mut()),
    ))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn lseg_ge(fcinfo: FunctionCallInfo) -> Datum {
    let l1: *mut LSEG = PG_GETARG_LSEG_P(fcinfo, 0);
    let l2: *mut LSEG = PG_GETARG_LSEG_P(fcinfo, 1);

    BoolGetDatum(FPge(
        point_dt(&raw mut (*l1).p[0], &raw mut (*l1).p[1], null_mut()),
        point_dt(&raw mut (*l2).p[0], &raw mut (*l2).p[1], null_mut()),
    ))
}

/*----------------------------------------------------------
 *	Line arithmetic routines.
 *---------------------------------------------------------*/

/*
 * lseg_distance -
 *		If two segments don't intersect, then the closest
 *		point will be from one of the endpoints to the other
 *		segment.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn lseg_distance(fcinfo: FunctionCallInfo) -> Datum {
    let l1: *mut LSEG = PG_GETARG_LSEG_P(fcinfo, 0);
    let l2: *mut LSEG = PG_GETARG_LSEG_P(fcinfo, 1);

    Float8GetDatum(lseg_closept_lseg(null_mut(), l1, l2))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn lseg_center(fcinfo: FunctionCallInfo) -> Datum {
    let lseg: *mut LSEG = PG_GETARG_LSEG_P(fcinfo, 0);
    let result: *mut Point;
    let x: float8;
    let y: float8;

    result = palloc_object::<Point>();

    /* The C's "goto fail": leaving the block with "break" is the goto. */
    'fail: {
        x = float8_pl_safe((*lseg).p[0].x, (*lseg).p[1].x, (*fcinfo).context);
        if SOFT_ERROR_OCCURRED((*fcinfo).context) {
            break 'fail;
        }

        (*result).x = float8_div_safe(x, 2.0, (*fcinfo).context);
        if SOFT_ERROR_OCCURRED((*fcinfo).context) {
            break 'fail;
        }

        y = float8_pl_safe((*lseg).p[0].y, (*lseg).p[1].y, (*fcinfo).context);
        if SOFT_ERROR_OCCURRED((*fcinfo).context) {
            break 'fail;
        }

        (*result).y = float8_div_safe(y, 2.0, (*fcinfo).context);
        if SOFT_ERROR_OCCURRED((*fcinfo).context) {
            break 'fail;
        }

        return PointPGetDatum(result);
    }

    /* fail: */
    PG_RETURN_NULL!(fcinfo);
}

/*
 * Return whether the two segments intersect. If *result is not NULL,
 * it is set to the intersection point.
 *
 * This function is almost perfectly symmetric, even though it doesn't look
 * like it.  See lseg_interpt_line() for the other half of it.
 */
unsafe fn lseg_interpt_lseg(result: *mut Point, l1: *mut LSEG, l2: *mut LSEG) -> bool {
    let mut interpt = MaybeUninit::<Point>::uninit();
    let mut tmp = MaybeUninit::<LINE>::uninit();

    line_construct(tmp.as_mut_ptr(), &raw mut (*l2).p[0], lseg_sl(l2));
    if !lseg_interpt_line(interpt.as_mut_ptr(), l1, tmp.as_mut_ptr()) {
        return false;
    }

    /*
     * If the line intersection point isn't within l2, there is no valid
     * segment intersection point at all.
     */
    if !lseg_contain_point(l2, interpt.as_mut_ptr()) {
        return false;
    }

    if !result.is_null() {
        *result = *interpt.as_ptr();
    }

    true
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn lseg_interpt(fcinfo: FunctionCallInfo) -> Datum {
    let l1: *mut LSEG = PG_GETARG_LSEG_P(fcinfo, 0);
    let l2: *mut LSEG = PG_GETARG_LSEG_P(fcinfo, 1);
    let result: *mut Point;

    result = palloc_object::<Point>();

    if !lseg_interpt_lseg(result, l1, l2) {
        PG_RETURN_NULL!(fcinfo);
    }
    PointPGetDatum(result)
}

/***********************************************************************
 **
 **		Routines for position comparisons of differently-typed
 **				2D objects.
 **
 ***********************************************************************/

/*---------------------------------------------------------------------
 *		dist_
 *				Minimum distance from one object to another.
 *-------------------------------------------------------------------*/

/*
 * Distance from a point to a line
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dist_pl(fcinfo: FunctionCallInfo) -> Datum {
    let pt: *mut Point = PG_GETARG_POINT_P(fcinfo, 0);
    let line: *mut LINE = PG_GETARG_LINE_P(fcinfo, 1);

    Float8GetDatum(line_closept_point(null_mut(), line, pt))
}

/*
 * Distance from a line to a point
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dist_lp(fcinfo: FunctionCallInfo) -> Datum {
    let line: *mut LINE = PG_GETARG_LINE_P(fcinfo, 0);
    let pt: *mut Point = PG_GETARG_POINT_P(fcinfo, 1);

    Float8GetDatum(line_closept_point(null_mut(), line, pt))
}

/*
 * Distance from a point to a lseg
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dist_ps(fcinfo: FunctionCallInfo) -> Datum {
    let pt: *mut Point = PG_GETARG_POINT_P(fcinfo, 0);
    let lseg: *mut LSEG = PG_GETARG_LSEG_P(fcinfo, 1);

    Float8GetDatum(lseg_closept_point(null_mut(), lseg, pt))
}

/*
 * Distance from a lseg to a point
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dist_sp(fcinfo: FunctionCallInfo) -> Datum {
    let lseg: *mut LSEG = PG_GETARG_LSEG_P(fcinfo, 0);
    let pt: *mut Point = PG_GETARG_POINT_P(fcinfo, 1);

    Float8GetDatum(lseg_closept_point(null_mut(), lseg, pt))
}

unsafe fn dist_ppath_internal(pt: *mut Point, path: *mut PATH) -> float8 {
    let mut result: float8 = 0.0; /* keep compiler quiet */
    let mut have_min: bool = false;
    let mut tmp: float8;
    let mut i: c_int;
    let mut lseg = MaybeUninit::<LSEG>::uninit();
    /* Not in the C: pp[i] is path->p[i]. */
    let pp: *mut Point = (&raw mut (*path).p).cast::<Point>();

    Assert!((*path).npts > 0);

    /*
     * The distance from a point to a path is the smallest distance from the
     * point to any of its constituent segments.
     */
    i = 0;
    while i < (*path).npts {
        let iprev: c_int;

        if i > 0 {
            iprev = i - 1;
        } else {
            if (*path).closed == 0 {
                i += 1;
                continue;
            }
            iprev = (*path).npts - 1; /* Include the closure segment */
        }

        statlseg_construct(
            lseg.as_mut_ptr(),
            pp.offset(iprev as isize),
            pp.offset(i as isize),
        );
        tmp = lseg_closept_point(null_mut(), lseg.as_mut_ptr(), pt);
        if !have_min || float8_lt(tmp, result) {
            result = tmp;
            have_min = true;
        }
        i += 1;
    }

    result
}

/*
 * Distance from a point to a path
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dist_ppath(fcinfo: FunctionCallInfo) -> Datum {
    let pt: *mut Point = PG_GETARG_POINT_P(fcinfo, 0);
    let path: *mut PATH = PG_GETARG_PATH_P(fcinfo, 1);

    Float8GetDatum(dist_ppath_internal(pt, path))
}

/*
 * Distance from a path to a point
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dist_pathp(fcinfo: FunctionCallInfo) -> Datum {
    let path: *mut PATH = PG_GETARG_PATH_P(fcinfo, 0);
    let pt: *mut Point = PG_GETARG_POINT_P(fcinfo, 1);

    Float8GetDatum(dist_ppath_internal(pt, path))
}

/*
 * Distance from a point to a box
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dist_pb(fcinfo: FunctionCallInfo) -> Datum {
    let pt: *mut Point = PG_GETARG_POINT_P(fcinfo, 0);
    let box_: *mut BOX = PG_GETARG_BOX_P(fcinfo, 1);

    Float8GetDatum(box_closept_point(null_mut(), box_, pt))
}

/*
 * Distance from a box to a point
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dist_bp(fcinfo: FunctionCallInfo) -> Datum {
    let box_: *mut BOX = PG_GETARG_BOX_P(fcinfo, 0);
    let pt: *mut Point = PG_GETARG_POINT_P(fcinfo, 1);

    Float8GetDatum(box_closept_point(null_mut(), box_, pt))
}

/*
 * Distance from a lseg to a line
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dist_sl(fcinfo: FunctionCallInfo) -> Datum {
    let lseg: *mut LSEG = PG_GETARG_LSEG_P(fcinfo, 0);
    let line: *mut LINE = PG_GETARG_LINE_P(fcinfo, 1);

    Float8GetDatum(lseg_closept_line(null_mut(), lseg, line))
}

/*
 * Distance from a line to a lseg
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dist_ls(fcinfo: FunctionCallInfo) -> Datum {
    let line: *mut LINE = PG_GETARG_LINE_P(fcinfo, 0);
    let lseg: *mut LSEG = PG_GETARG_LSEG_P(fcinfo, 1);

    Float8GetDatum(lseg_closept_line(null_mut(), lseg, line))
}

/*
 * Distance from a lseg to a box
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dist_sb(fcinfo: FunctionCallInfo) -> Datum {
    let lseg: *mut LSEG = PG_GETARG_LSEG_P(fcinfo, 0);
    let box_: *mut BOX = PG_GETARG_BOX_P(fcinfo, 1);

    Float8GetDatum(box_closept_lseg(null_mut(), box_, lseg))
}

/*
 * Distance from a box to a lseg
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dist_bs(fcinfo: FunctionCallInfo) -> Datum {
    let box_: *mut BOX = PG_GETARG_BOX_P(fcinfo, 0);
    let lseg: *mut LSEG = PG_GETARG_LSEG_P(fcinfo, 1);

    Float8GetDatum(box_closept_lseg(null_mut(), box_, lseg))
}

unsafe fn dist_cpoly_internal(circle: *mut CIRCLE, poly: *mut POLYGON) -> float8 {
    let mut result: float8;

    /* calculate distance to center, and subtract radius */
    result = float8_mi(
        dist_ppoly_internal(&raw mut (*circle).center, poly),
        (*circle).radius,
    );
    if result < 0.0 {
        result = 0.0;
    }

    result
}

/*
 * Distance from a circle to a polygon
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dist_cpoly(fcinfo: FunctionCallInfo) -> Datum {
    let circle: *mut CIRCLE = PG_GETARG_CIRCLE_P(fcinfo, 0);
    let poly: *mut POLYGON = PG_GETARG_POLYGON_P(fcinfo, 1);

    Float8GetDatum(dist_cpoly_internal(circle, poly))
}

/*
 * Distance from a polygon to a circle
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dist_polyc(fcinfo: FunctionCallInfo) -> Datum {
    let poly: *mut POLYGON = PG_GETARG_POLYGON_P(fcinfo, 0);
    let circle: *mut CIRCLE = PG_GETARG_CIRCLE_P(fcinfo, 1);

    Float8GetDatum(dist_cpoly_internal(circle, poly))
}

/*
 * Distance from a point to a polygon
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dist_ppoly(fcinfo: FunctionCallInfo) -> Datum {
    let point: *mut Point = PG_GETARG_POINT_P(fcinfo, 0);
    let poly: *mut POLYGON = PG_GETARG_POLYGON_P(fcinfo, 1);

    Float8GetDatum(dist_ppoly_internal(point, poly))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn dist_polyp(fcinfo: FunctionCallInfo) -> Datum {
    let poly: *mut POLYGON = PG_GETARG_POLYGON_P(fcinfo, 0);
    let point: *mut Point = PG_GETARG_POINT_P(fcinfo, 1);

    Float8GetDatum(dist_ppoly_internal(point, poly))
}

/*
 * poly->p is a flexible array member: element i is
 * (&raw mut (*poly).p).cast::<Point>().offset(i as isize).
 */
unsafe fn dist_ppoly_internal(pt: *mut Point, poly: *mut POLYGON) -> float8 {
    let mut result: float8;
    let mut d: float8;
    let mut i: c_int;
    let mut seg = MaybeUninit::<LSEG>::uninit();
    /* Not in the C: pp[i] is poly->p[i]. */
    let pp: *mut Point = (&raw mut (*poly).p).cast::<Point>();

    if point_inside(pt, (*poly).npts, pp) != 0 {
        return 0.0;
    }

    /* initialize distance with segment between first and last points */
    (*seg.as_mut_ptr()).p[0].x = (*pp.offset(0)).x;
    (*seg.as_mut_ptr()).p[0].y = (*pp.offset(0)).y;
    (*seg.as_mut_ptr()).p[1].x = (*pp.offset((*poly).npts.wrapping_sub(1) as isize)).x;
    (*seg.as_mut_ptr()).p[1].y = (*pp.offset((*poly).npts.wrapping_sub(1) as isize)).y;
    result = lseg_closept_point(null_mut(), seg.as_mut_ptr(), pt);

    /* check distances for other segments */
    i = 0;
    while i < (*poly).npts.wrapping_sub(1) {
        (*seg.as_mut_ptr()).p[0].x = (*pp.offset(i as isize)).x;
        (*seg.as_mut_ptr()).p[0].y = (*pp.offset(i as isize)).y;
        (*seg.as_mut_ptr()).p[1].x = (*pp.offset((i + 1) as isize)).x;
        (*seg.as_mut_ptr()).p[1].y = (*pp.offset((i + 1) as isize)).y;
        d = lseg_closept_point(null_mut(), seg.as_mut_ptr(), pt);
        if float8_lt(d, result) {
            result = d;
        }
        i += 1;
    }

    result
}

/*---------------------------------------------------------------------
 *		interpt_
 *				Intersection point of objects.
 *				We choose to ignore the "point" of intersection between
 *				  lines and boxes, since there are typically two.
 *-------------------------------------------------------------------*/

/*
 * Return whether the line segment intersect with the line. If *result is not
 * NULL, it is set to the intersection point.
 */
unsafe fn lseg_interpt_line(result: *mut Point, lseg: *mut LSEG, line: *mut LINE) -> bool {
    let mut interpt = MaybeUninit::<Point>::uninit();
    let mut tmp = MaybeUninit::<LINE>::uninit();

    /*
     * First, we promote the line segment to a line, because we know how to
     * find the intersection point of two lines.  If they don't have an
     * intersection point, we are done.
     */
    line_construct(tmp.as_mut_ptr(), &raw mut (*lseg).p[0], lseg_sl(lseg));
    if !line_interpt_line(interpt.as_mut_ptr(), tmp.as_mut_ptr(), line) {
        return false;
    }

    /*
     * Then, we check whether the intersection point is actually on the line
     * segment.
     */
    if !lseg_contain_point(lseg, interpt.as_mut_ptr()) {
        return false;
    }
    if !result.is_null() {
        /*
         * If there is an intersection, then check explicitly for matching
         * endpoints since there may be rounding effects with annoying LSB
         * residue.
         */
        if point_eq_point(&raw mut (*lseg).p[0], interpt.as_mut_ptr()) {
            *result = (*lseg).p[0];
        } else if point_eq_point(&raw mut (*lseg).p[1], interpt.as_mut_ptr()) {
            *result = (*lseg).p[1];
        } else {
            *result = *interpt.as_ptr();
        }
    }

    true
}

/*---------------------------------------------------------------------
 *		close_
 *				Point of closest proximity between objects.
 *-------------------------------------------------------------------*/

/*
 * If *result is not NULL, it is set to the intersection point of a
 * perpendicular of the line through the point.  Returns the distance
 * of those two points.
 */
unsafe fn line_closept_point(result: *mut Point, line: *mut LINE, point: *mut Point) -> float8 {
    let mut closept = MaybeUninit::<Point>::uninit();
    let mut tmp = MaybeUninit::<LINE>::uninit();

    /*
     * We drop a perpendicular to find the intersection point.  Ordinarily we
     * should always find it, but that can fail in the presence of NaN
     * coordinates, and perhaps even from simple roundoff issues.
     */
    line_construct(tmp.as_mut_ptr(), point, line_invsl(line));
    if !line_interpt_line(closept.as_mut_ptr(), tmp.as_mut_ptr(), line) {
        if !result.is_null() {
            *result = *point;
        }

        return get_float8_nan();
    }

    if !result.is_null() {
        *result = *closept.as_ptr();
    }

    point_dt(closept.as_mut_ptr(), point, null_mut())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn close_pl(fcinfo: FunctionCallInfo) -> Datum {
    let pt: *mut Point = PG_GETARG_POINT_P(fcinfo, 0);
    let line: *mut LINE = PG_GETARG_LINE_P(fcinfo, 1);
    let result: *mut Point;

    result = palloc_object::<Point>();

    if isnan(line_closept_point(result, line, pt)) != 0 {
        PG_RETURN_NULL!(fcinfo);
    }

    PointPGetDatum(result)
}

/*
 * Closest point on line segment to specified point.
 *
 * If *result is not NULL, set it to the closest point on the line segment
 * to the point.  Returns the distance of the two points.
 */
unsafe fn lseg_closept_point(result: *mut Point, lseg: *mut LSEG, pt: *mut Point) -> float8 {
    let mut closept = MaybeUninit::<Point>::uninit();
    let mut tmp = MaybeUninit::<LINE>::uninit();

    /*
     * To find the closest point, we draw a perpendicular line from the point
     * to the line segment.
     */
    line_construct(
        tmp.as_mut_ptr(),
        pt,
        point_invsl(&raw mut (*lseg).p[0], &raw mut (*lseg).p[1]),
    );
    lseg_closept_line(closept.as_mut_ptr(), lseg, tmp.as_mut_ptr());

    if !result.is_null() {
        *result = *closept.as_ptr();
    }

    point_dt(closept.as_mut_ptr(), pt, null_mut())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn close_ps(fcinfo: FunctionCallInfo) -> Datum {
    let pt: *mut Point = PG_GETARG_POINT_P(fcinfo, 0);
    let lseg: *mut LSEG = PG_GETARG_LSEG_P(fcinfo, 1);
    let result: *mut Point;

    result = palloc_object::<Point>();

    if isnan(lseg_closept_point(result, lseg, pt)) != 0 {
        PG_RETURN_NULL!(fcinfo);
    }

    PointPGetDatum(result)
}

/*
 * Closest point on line segment to line segment
 */
unsafe fn lseg_closept_lseg(result: *mut Point, on_lseg: *mut LSEG, to_lseg: *mut LSEG) -> float8 {
    let mut point = MaybeUninit::<Point>::uninit();
    let mut dist: float8;
    let mut d: float8;

    /* First, we handle the case when the line segments are intersecting. */
    if lseg_interpt_lseg(result, on_lseg, to_lseg) {
        return 0.0;
    }

    /*
     * Then, we find the closest points from the endpoints of the second line
     * segment, and keep the closest one.
     */
    dist = lseg_closept_point(result, on_lseg, &raw mut (*to_lseg).p[0]);
    d = lseg_closept_point(point.as_mut_ptr(), on_lseg, &raw mut (*to_lseg).p[1]);
    if float8_lt(d, dist) {
        dist = d;
        if !result.is_null() {
            *result = *point.as_ptr();
        }
    }

    /* The closest point can still be one of the endpoints, so we test them. */
    d = lseg_closept_point(null_mut(), to_lseg, &raw mut (*on_lseg).p[0]);
    if float8_lt(d, dist) {
        dist = d;
        if !result.is_null() {
            *result = (*on_lseg).p[0];
        }
    }
    d = lseg_closept_point(null_mut(), to_lseg, &raw mut (*on_lseg).p[1]);
    if float8_lt(d, dist) {
        dist = d;
        if !result.is_null() {
            *result = (*on_lseg).p[1];
        }
    }

    dist
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn close_lseg(fcinfo: FunctionCallInfo) -> Datum {
    let l1: *mut LSEG = PG_GETARG_LSEG_P(fcinfo, 0);
    let l2: *mut LSEG = PG_GETARG_LSEG_P(fcinfo, 1);
    let result: *mut Point;

    if lseg_sl(l1) == lseg_sl(l2) {
        PG_RETURN_NULL!(fcinfo);
    }

    result = palloc_object::<Point>();

    if isnan(lseg_closept_lseg(result, l2, l1)) != 0 {
        PG_RETURN_NULL!(fcinfo);
    }

    PointPGetDatum(result)
}

/*
 * Closest point on or in box to specified point.
 *
 * If *result is not NULL, set it to the closest point on the box to the
 * given point, and return the distance of the two points.
 */
unsafe fn box_closept_point(result: *mut Point, box_: *mut BOX, pt: *mut Point) -> float8 {
    let mut dist: float8;
    let mut d: float8;
    let mut point: Point = Point { x: 0.0, y: 0.0 };
    let mut closept = MaybeUninit::<Point>::uninit();
    let mut lseg = MaybeUninit::<LSEG>::uninit();

    if box_contain_point(box_, pt) {
        if !result.is_null() {
            *result = *pt;
        }

        return 0.0;
    }

    /* pairwise check lseg distances */
    point.x = (*box_).low.x;
    point.y = (*box_).high.y;
    statlseg_construct(lseg.as_mut_ptr(), &raw mut (*box_).low, &raw mut point);
    dist = lseg_closept_point(result, lseg.as_mut_ptr(), pt);

    statlseg_construct(lseg.as_mut_ptr(), &raw mut (*box_).high, &raw mut point);
    d = lseg_closept_point(closept.as_mut_ptr(), lseg.as_mut_ptr(), pt);
    if float8_lt(d, dist) {
        dist = d;
        if !result.is_null() {
            *result = *closept.as_ptr();
        }
    }

    point.x = (*box_).high.x;
    point.y = (*box_).low.y;
    statlseg_construct(lseg.as_mut_ptr(), &raw mut (*box_).low, &raw mut point);
    d = lseg_closept_point(closept.as_mut_ptr(), lseg.as_mut_ptr(), pt);
    if float8_lt(d, dist) {
        dist = d;
        if !result.is_null() {
            *result = *closept.as_ptr();
        }
    }

    statlseg_construct(lseg.as_mut_ptr(), &raw mut (*box_).high, &raw mut point);
    d = lseg_closept_point(closept.as_mut_ptr(), lseg.as_mut_ptr(), pt);
    if float8_lt(d, dist) {
        dist = d;
        if !result.is_null() {
            *result = *closept.as_ptr();
        }
    }

    dist
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn close_pb(fcinfo: FunctionCallInfo) -> Datum {
    let pt: *mut Point = PG_GETARG_POINT_P(fcinfo, 0);
    let box_: *mut BOX = PG_GETARG_BOX_P(fcinfo, 1);
    let result: *mut Point;

    result = palloc_object::<Point>();

    if isnan(box_closept_point(result, box_, pt)) != 0 {
        PG_RETURN_NULL!(fcinfo);
    }

    PointPGetDatum(result)
}

/*
 * Closest point on line segment to line.
 *
 * Return the distance between the line and the closest point of the line
 * segment to the line.  If *result is not NULL, set it to that point.
 *
 * NOTE: When the lines are parallel, endpoints of one of the line segment
 * are FPeq(), in presence of NaN or Infinite coordinates, or perhaps =
 * even because of simple roundoff issues, there may not be a single closest
 * point.  We are likely to set the result to the second endpoint in these
 * cases.
 */
unsafe fn lseg_closept_line(result: *mut Point, lseg: *mut LSEG, line: *mut LINE) -> float8 {
    let dist1: float8;
    let dist2: float8;

    if lseg_interpt_line(result, lseg, line) {
        return 0.0;
    }

    dist1 = line_closept_point(null_mut(), line, &raw mut (*lseg).p[0]);
    dist2 = line_closept_point(null_mut(), line, &raw mut (*lseg).p[1]);

    if dist1 < dist2 {
        if !result.is_null() {
            *result = (*lseg).p[0];
        }

        dist1
    } else {
        if !result.is_null() {
            *result = (*lseg).p[1];
        }

        dist2
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn close_ls(fcinfo: FunctionCallInfo) -> Datum {
    let line: *mut LINE = PG_GETARG_LINE_P(fcinfo, 0);
    let lseg: *mut LSEG = PG_GETARG_LSEG_P(fcinfo, 1);
    let result: *mut Point;

    if lseg_sl(lseg) == line_sl(line) {
        PG_RETURN_NULL!(fcinfo);
    }

    result = palloc_object::<Point>();

    if isnan(lseg_closept_line(result, lseg, line)) != 0 {
        PG_RETURN_NULL!(fcinfo);
    }

    PointPGetDatum(result)
}

/*
 * Closest point on or in box to line segment.
 *
 * Returns the distance between the closest point on or in the box to
 * the line segment.  If *result is not NULL, it is set to that point.
 */
unsafe fn box_closept_lseg(result: *mut Point, box_: *mut BOX, lseg: *mut LSEG) -> float8 {
    let mut dist: float8;
    let mut d: float8;
    let mut point: Point = Point { x: 0.0, y: 0.0 };
    let mut closept = MaybeUninit::<Point>::uninit();
    let mut bseg = MaybeUninit::<LSEG>::uninit();

    if box_interpt_lseg(result, box_, lseg) {
        return 0.0;
    }

    /* pairwise check lseg distances */
    point.x = (*box_).low.x;
    point.y = (*box_).high.y;
    statlseg_construct(bseg.as_mut_ptr(), &raw mut (*box_).low, &raw mut point);
    dist = lseg_closept_lseg(result, bseg.as_mut_ptr(), lseg);

    statlseg_construct(bseg.as_mut_ptr(), &raw mut (*box_).high, &raw mut point);
    d = lseg_closept_lseg(closept.as_mut_ptr(), bseg.as_mut_ptr(), lseg);
    if float8_lt(d, dist) {
        dist = d;
        if !result.is_null() {
            *result = *closept.as_ptr();
        }
    }

    point.x = (*box_).high.x;
    point.y = (*box_).low.y;
    statlseg_construct(bseg.as_mut_ptr(), &raw mut (*box_).low, &raw mut point);
    d = lseg_closept_lseg(closept.as_mut_ptr(), bseg.as_mut_ptr(), lseg);
    if float8_lt(d, dist) {
        dist = d;
        if !result.is_null() {
            *result = *closept.as_ptr();
        }
    }

    statlseg_construct(bseg.as_mut_ptr(), &raw mut (*box_).high, &raw mut point);
    d = lseg_closept_lseg(closept.as_mut_ptr(), bseg.as_mut_ptr(), lseg);
    if float8_lt(d, dist) {
        dist = d;
        if !result.is_null() {
            *result = *closept.as_ptr();
        }
    }

    dist
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn close_sb(fcinfo: FunctionCallInfo) -> Datum {
    let lseg: *mut LSEG = PG_GETARG_LSEG_P(fcinfo, 0);
    let box_: *mut BOX = PG_GETARG_BOX_P(fcinfo, 1);
    let result: *mut Point;

    result = palloc_object::<Point>();

    if isnan(box_closept_lseg(result, box_, lseg)) != 0 {
        PG_RETURN_NULL!(fcinfo);
    }

    PointPGetDatum(result)
}

/*---------------------------------------------------------------------
 *		on_
 *				Whether one object lies completely within another.
 *-------------------------------------------------------------------*/

/*
 *		Does the point satisfy the equation?
 */
unsafe fn line_contain_point(line: *mut LINE, point: *mut Point) -> bool {
    FPzero(float8_pl(
        float8_pl(
            float8_mul((*line).A, (*point).x),
            float8_mul((*line).B, (*point).y),
        ),
        (*line).C,
    ))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn on_pl(fcinfo: FunctionCallInfo) -> Datum {
    let pt: *mut Point = PG_GETARG_POINT_P(fcinfo, 0);
    let line: *mut LINE = PG_GETARG_LINE_P(fcinfo, 1);

    BoolGetDatum(line_contain_point(line, pt))
}

/*
 *		Determine colinearity by detecting a triangle inequality.
 * This algorithm seems to behave nicely even with lsb residues - tgl 1997-07-09
 */
unsafe fn lseg_contain_point(lseg: *mut LSEG, pt: *mut Point) -> bool {
    FPeq(
        point_dt(pt, &raw mut (*lseg).p[0], null_mut())
            + point_dt(pt, &raw mut (*lseg).p[1], null_mut()),
        point_dt(&raw mut (*lseg).p[0], &raw mut (*lseg).p[1], null_mut()),
    )
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn on_ps(fcinfo: FunctionCallInfo) -> Datum {
    let pt: *mut Point = PG_GETARG_POINT_P(fcinfo, 0);
    let lseg: *mut LSEG = PG_GETARG_LSEG_P(fcinfo, 1);

    BoolGetDatum(lseg_contain_point(lseg, pt))
}

/*
 * Check whether the point is in the box or on its border
 */
unsafe fn box_contain_point(box_: *mut BOX, point: *mut Point) -> bool {
    (*box_).high.x >= (*point).x
        && (*box_).low.x <= (*point).x
        && (*box_).high.y >= (*point).y
        && (*box_).low.y <= (*point).y
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn on_pb(fcinfo: FunctionCallInfo) -> Datum {
    let pt: *mut Point = PG_GETARG_POINT_P(fcinfo, 0);
    let box_: *mut BOX = PG_GETARG_BOX_P(fcinfo, 1);

    BoolGetDatum(box_contain_point(box_, pt))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn box_contain_pt(fcinfo: FunctionCallInfo) -> Datum {
    let box_: *mut BOX = PG_GETARG_BOX_P(fcinfo, 0);
    let pt: *mut Point = PG_GETARG_POINT_P(fcinfo, 1);

    BoolGetDatum(box_contain_point(box_, pt))
}

/*
 * on_ppath -
 *		Whether a point lies within (on) a polyline.
 *		If open, we have to (groan) check each segment.
 * (uses same algorithm as for point intersecting segment - tgl 1997-07-09)
 *		If closed, we use the old O(n) ray method for point-in-polygon.
 *				The ray is horizontal, from pt out to the right.
 *				Each segment that crosses the ray counts as an
 *				intersection; note that an endpoint or edge may touch
 *				but not cross.
 *				(we can do p-in-p in lg(n), but it takes preprocessing)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn on_ppath(fcinfo: FunctionCallInfo) -> Datum {
    let pt: *mut Point = PG_GETARG_POINT_P(fcinfo, 0);
    let path: *mut PATH = PG_GETARG_PATH_P(fcinfo, 1);
    let mut i: c_int;
    let n: c_int;
    let mut a: float8;
    let mut b: float8;
    /* Not in the C: pp[i] is path->p[i]. */
    let pp: *mut Point = (&raw mut (*path).p).cast::<Point>();

    /*-- OPEN --*/
    if (*path).closed == 0 {
        n = (*path).npts.wrapping_sub(1);
        a = point_dt(pt, pp.offset(0), null_mut());
        i = 0;
        while i < n {
            b = point_dt(pt, pp.offset((i + 1) as isize), null_mut());
            if FPeq(
                float8_pl(a, b),
                point_dt(
                    pp.offset(i as isize),
                    pp.offset((i + 1) as isize),
                    null_mut(),
                ),
            ) {
                return BoolGetDatum(true);
            }
            a = b;
            i += 1;
        }
        return BoolGetDatum(false);
    }

    /*-- CLOSED --*/
    BoolGetDatum(point_inside(pt, (*path).npts, pp) != 0)
}

/*
 * Check whether the line segment is on the line or close enough
 *
 * It is, if both of its points are on the line or close enough.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn on_sl(fcinfo: FunctionCallInfo) -> Datum {
    let lseg: *mut LSEG = PG_GETARG_LSEG_P(fcinfo, 0);
    let line: *mut LINE = PG_GETARG_LINE_P(fcinfo, 1);

    BoolGetDatum(
        line_contain_point(line, &raw mut (*lseg).p[0])
            && line_contain_point(line, &raw mut (*lseg).p[1]),
    )
}

/*
 * Check whether the line segment is in the box or on its border
 *
 * It is, if both of its points are in the box or on its border.
 */
unsafe fn box_contain_lseg(box_: *mut BOX, lseg: *mut LSEG) -> bool {
    box_contain_point(box_, &raw mut (*lseg).p[0]) && box_contain_point(box_, &raw mut (*lseg).p[1])
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn on_sb(fcinfo: FunctionCallInfo) -> Datum {
    let lseg: *mut LSEG = PG_GETARG_LSEG_P(fcinfo, 0);
    let box_: *mut BOX = PG_GETARG_BOX_P(fcinfo, 1);

    BoolGetDatum(box_contain_lseg(box_, lseg))
}

/*---------------------------------------------------------------------
 *		inter_
 *				Whether one object intersects another.
 *-------------------------------------------------------------------*/

#[unsafe(no_mangle)]
pub unsafe extern "C" fn inter_sl(fcinfo: FunctionCallInfo) -> Datum {
    let lseg: *mut LSEG = PG_GETARG_LSEG_P(fcinfo, 0);
    let line: *mut LINE = PG_GETARG_LINE_P(fcinfo, 1);

    BoolGetDatum(lseg_interpt_line(null_mut(), lseg, line))
}

/*
 * Do line segment and box intersect?
 *
 * Segment completely inside box counts as intersection.
 * If you want only segments crossing box boundaries,
 *	try converting box to path first.
 *
 * This function also sets the *result to the closest point on the line
 * segment to the center of the box when they overlap and the result is
 * not NULL.  It is somewhat arbitrary, but maybe the best we can do as
 * there are typically two points they intersect.
 *
 * Optimize for non-intersection by checking for box intersection first.
 * - thomas 1998-01-30
 */
unsafe fn box_interpt_lseg(result: *mut Point, box_: *mut BOX, lseg: *mut LSEG) -> bool {
    let mut lbox: BOX = BOX {
        high: Point { x: 0.0, y: 0.0 },
        low: Point { x: 0.0, y: 0.0 },
    };
    let mut bseg = MaybeUninit::<LSEG>::uninit();
    let mut point: Point = Point { x: 0.0, y: 0.0 };

    lbox.low.x = float8_min((*lseg).p[0].x, (*lseg).p[1].x);
    lbox.low.y = float8_min((*lseg).p[0].y, (*lseg).p[1].y);
    lbox.high.x = float8_max((*lseg).p[0].x, (*lseg).p[1].x);
    lbox.high.y = float8_max((*lseg).p[0].y, (*lseg).p[1].y);

    /* nothing close to overlap? then not going to intersect */
    if !box_ov(&raw mut lbox, box_) {
        return false;
    }

    if !result.is_null() {
        box_cn(&raw mut point, box_, null_mut());
        lseg_closept_point(result, lseg, &raw mut point);
    }

    /* an endpoint of segment is inside box? then clearly intersects */
    if box_contain_point(box_, &raw mut (*lseg).p[0])
        || box_contain_point(box_, &raw mut (*lseg).p[1])
    {
        return true;
    }

    /* pairwise check lseg intersections */
    point.x = (*box_).low.x;
    point.y = (*box_).high.y;
    statlseg_construct(bseg.as_mut_ptr(), &raw mut (*box_).low, &raw mut point);
    if lseg_interpt_lseg(null_mut(), bseg.as_mut_ptr(), lseg) {
        return true;
    }

    statlseg_construct(bseg.as_mut_ptr(), &raw mut (*box_).high, &raw mut point);
    if lseg_interpt_lseg(null_mut(), bseg.as_mut_ptr(), lseg) {
        return true;
    }

    point.x = (*box_).high.x;
    point.y = (*box_).low.y;
    statlseg_construct(bseg.as_mut_ptr(), &raw mut (*box_).low, &raw mut point);
    if lseg_interpt_lseg(null_mut(), bseg.as_mut_ptr(), lseg) {
        return true;
    }

    statlseg_construct(bseg.as_mut_ptr(), &raw mut (*box_).high, &raw mut point);
    if lseg_interpt_lseg(null_mut(), bseg.as_mut_ptr(), lseg) {
        return true;
    }

    /* if we dropped through, no two segs intersected */
    false
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn inter_sb(fcinfo: FunctionCallInfo) -> Datum {
    let lseg: *mut LSEG = PG_GETARG_LSEG_P(fcinfo, 0);
    let box_: *mut BOX = PG_GETARG_BOX_P(fcinfo, 1);

    BoolGetDatum(box_interpt_lseg(null_mut(), box_, lseg))
}

/*
 * inter_lb()
 * Do line and box intersect?
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn inter_lb(fcinfo: FunctionCallInfo) -> Datum {
    let line: *mut LINE = PG_GETARG_LINE_P(fcinfo, 0);
    let box_: *mut BOX = PG_GETARG_BOX_P(fcinfo, 1);
    let mut bseg = MaybeUninit::<LSEG>::uninit();
    let mut p1: Point = Point { x: 0.0, y: 0.0 };
    let mut p2: Point = Point { x: 0.0, y: 0.0 };

    /* pairwise check lseg intersections */
    p1.x = (*box_).low.x;
    p1.y = (*box_).low.y;
    p2.x = (*box_).low.x;
    p2.y = (*box_).high.y;
    statlseg_construct(bseg.as_mut_ptr(), &raw mut p1, &raw mut p2);
    if lseg_interpt_line(null_mut(), bseg.as_mut_ptr(), line) {
        return BoolGetDatum(true);
    }
    p1.x = (*box_).high.x;
    p1.y = (*box_).high.y;
    statlseg_construct(bseg.as_mut_ptr(), &raw mut p1, &raw mut p2);
    if lseg_interpt_line(null_mut(), bseg.as_mut_ptr(), line) {
        return BoolGetDatum(true);
    }
    p2.x = (*box_).high.x;
    p2.y = (*box_).low.y;
    statlseg_construct(bseg.as_mut_ptr(), &raw mut p1, &raw mut p2);
    if lseg_interpt_line(null_mut(), bseg.as_mut_ptr(), line) {
        return BoolGetDatum(true);
    }
    p1.x = (*box_).low.x;
    p1.y = (*box_).low.y;
    statlseg_construct(bseg.as_mut_ptr(), &raw mut p1, &raw mut p2);
    if lseg_interpt_line(null_mut(), bseg.as_mut_ptr(), line) {
        return BoolGetDatum(true);
    }

    /* if we dropped through, no intersection */
    BoolGetDatum(false)
}

/*------------------------------------------------------------------
 * The following routines define a data type and operator class for
 * POLYGONS .... Part of which (the polygon's bounding box) is built on
 * top of the BOX data type.
 *
 * make_bound_box - create the bounding box for the input polygon
 *------------------------------------------------------------------*/

/*---------------------------------------------------------------------
 * Make the smallest bounding box for the given polygon.
 *---------------------------------------------------------------------*/
unsafe fn make_bound_box(poly: *mut POLYGON) {
    let mut i: c_int;
    let mut x1: float8;
    let mut y1: float8;
    let mut x2: float8;
    let mut y2: float8;
    /* Not in the C: pp[i] is poly->p[i]. */
    let pp: *mut Point = (&raw mut (*poly).p).cast::<Point>();

    Assert!((*poly).npts > 0);

    /* x1 = x2 = poly->p[0].x; */
    x2 = (*pp.offset(0)).x;
    x1 = x2;
    /* y2 = y1 = poly->p[0].y; */
    y1 = (*pp.offset(0)).y;
    y2 = y1;
    i = 1;
    while i < (*poly).npts {
        if float8_lt((*pp.offset(i as isize)).x, x1) {
            x1 = (*pp.offset(i as isize)).x;
        }
        if float8_gt((*pp.offset(i as isize)).x, x2) {
            x2 = (*pp.offset(i as isize)).x;
        }
        if float8_lt((*pp.offset(i as isize)).y, y1) {
            y1 = (*pp.offset(i as isize)).y;
        }
        if float8_gt((*pp.offset(i as isize)).y, y2) {
            y2 = (*pp.offset(i as isize)).y;
        }
        i += 1;
    }

    (*poly).boundbox.low.x = x1;
    (*poly).boundbox.high.x = x2;
    (*poly).boundbox.low.y = y1;
    (*poly).boundbox.high.y = y2;
}

/*------------------------------------------------------------------
 * poly_in - read in the polygon from a string specification
 *
 *		External format:
 *				"((x0,y0),...,(xn,yn))"
 *				"x0,y0,...,xn,yn"
 *				also supports the older style "(x1,...,xn,y1,...yn)"
 *------------------------------------------------------------------*/
#[unsafe(no_mangle)]
pub unsafe extern "C" fn poly_in(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(poly_in);
    let str: *mut c_char = PG_GETARG_CSTRING(fcinfo, 0);
    let escontext: *mut Node = (*fcinfo).context;
    let poly: *mut POLYGON;
    let npts: c_int;
    let size: c_int;
    let base_size: c_int;
    let mut isopen: bool = false;

    npts = pair_count(str, b',' as c_char);
    if npts <= 0 {
        ereturn!(
            escontext,
            0 as Datum,
            errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
            errmsg!("invalid input syntax for type %s: \"%s\"", c"polygon", str)
        );
    }

    /*
     * sizeof(poly->p[0]) is sizeof(Point); the product is computed in
     * size_t and truncated to int on assignment, the sum likewise.
     */
    base_size = size_of::<Point>().wrapping_mul(npts as usize) as c_int;
    size = offset_of!(POLYGON, p).wrapping_add(base_size as usize) as c_int;

    /* Check for integer overflow */
    if (base_size / npts) as usize != size_of::<Point>() || size <= base_size {
        ereturn!(
            escontext,
            0 as Datum,
            errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
            errmsg!("too many points requested")
        );
    }

    poly = palloc0(size as Size) as *mut POLYGON; /* zero any holes */

    SET_VARSIZE(poly, size as Size);
    (*poly).npts = npts;

    if !path_decode(
        str,
        false,
        npts,
        (&raw mut (*poly).p).cast::<Point>(),
        &raw mut isopen,
        null_mut(),
        c"polygon".as_ptr(),
        str,
        escontext,
    ) {
        PG_RETURN_NULL!(fcinfo);
    }

    make_bound_box(poly);

    PolygonPGetDatum(poly)
}

/*---------------------------------------------------------------
 * poly_out - convert internal POLYGON representation to the
 *			  character string format "((f8,f8),...,(f8,f8))"
 *---------------------------------------------------------------*/
#[unsafe(no_mangle)]
pub unsafe extern "C" fn poly_out(fcinfo: FunctionCallInfo) -> Datum {
    let poly: *mut POLYGON = PG_GETARG_POLYGON_P(fcinfo, 0);

    CStringGetDatum(path_encode(
        PATH_CLOSED,
        (*poly).npts,
        (&raw mut (*poly).p).cast::<Point>(),
    ))
}

/*
 *		poly_recv			- converts external binary format to polygon
 *
 * External representation is int32 number of points, and the points.
 * We recompute the bounding box on read, instead of trusting it to
 * be valid.  (Checking it would take just as long, so may as well
 * omit it from external representation.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn poly_recv(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(poly_recv);
    let buf: StringInfo = PG_GETARG_POINTER(fcinfo, 0) as StringInfo;
    let poly: *mut POLYGON;
    let npts: int32;
    let mut i: int32;
    let size: c_int;

    npts = pq_getmsgint(buf, size_of::<int32>() as c_int) as int32;
    if npts <= 0
        || npts >= ((INT_MAX as usize - offset_of!(POLYGON, p)) / size_of::<Point>()) as int32
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_BINARY_REPRESENTATION),
            errmsg!("invalid number of points in external \"polygon\" value")
        );
    }

    /* computed in size_t, truncated to int: npts is in range here */
    size = offset_of!(POLYGON, p).wrapping_add(size_of::<Point>().wrapping_mul(npts as usize))
        as c_int;
    poly = palloc0(size as Size) as *mut POLYGON; /* zero any holes */

    SET_VARSIZE(poly, size as Size);
    (*poly).npts = npts;

    i = 0;
    while i < npts {
        (*(&raw mut (*poly).p).cast::<Point>().offset(i as isize)).x = pq_getmsgfloat8(buf);
        (*(&raw mut (*poly).p).cast::<Point>().offset(i as isize)).y = pq_getmsgfloat8(buf);
        i += 1;
    }

    make_bound_box(poly);

    PolygonPGetDatum(poly)
}

/*
 *		poly_send			- converts polygon to binary format
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn poly_send(fcinfo: FunctionCallInfo) -> Datum {
    let poly: *mut POLYGON = PG_GETARG_POLYGON_P(fcinfo, 0);
    let mut buf = MaybeUninit::<StringInfoData>::uninit();
    let mut i: int32;

    pq_begintypsend(buf.as_mut_ptr());
    pq_sendint32(buf.as_mut_ptr(), (*poly).npts as uint32);
    i = 0;
    while i < (*poly).npts {
        pq_sendfloat8(
            buf.as_mut_ptr(),
            (*(&raw mut (*poly).p).cast::<Point>().offset(i as isize)).x,
        );
        pq_sendfloat8(
            buf.as_mut_ptr(),
            (*(&raw mut (*poly).p).cast::<Point>().offset(i as isize)).y,
        );
        i += 1;
    }
    PointerGetDatum(pq_endtypsend(buf.as_mut_ptr()))
}

/*-------------------------------------------------------
 * Is polygon A strictly left of polygon B? i.e. is
 * the right most point of A left of the left most point
 * of B?
 *-------------------------------------------------------*/
#[unsafe(no_mangle)]
pub unsafe extern "C" fn poly_left(fcinfo: FunctionCallInfo) -> Datum {
    let polya: *mut POLYGON = PG_GETARG_POLYGON_P(fcinfo, 0);
    let polyb: *mut POLYGON = PG_GETARG_POLYGON_P(fcinfo, 1);
    let result: bool;

    result = (*polya).boundbox.high.x < (*polyb).boundbox.low.x;

    /*
     * Avoid leaking memory for toasted inputs ... needed for rtree indexes
     */
    PG_FREE_IF_COPY(fcinfo, polya, 0);
    PG_FREE_IF_COPY(fcinfo, polyb, 1);

    BoolGetDatum(result)
}

/*-------------------------------------------------------
 * Is polygon A overlapping or left of polygon B? i.e. is
 * the right most point of A at or left of the right most point
 * of B?
 *-------------------------------------------------------*/
#[unsafe(no_mangle)]
pub unsafe extern "C" fn poly_overleft(fcinfo: FunctionCallInfo) -> Datum {
    let polya: *mut POLYGON = PG_GETARG_POLYGON_P(fcinfo, 0);
    let polyb: *mut POLYGON = PG_GETARG_POLYGON_P(fcinfo, 1);
    let result: bool;

    result = (*polya).boundbox.high.x <= (*polyb).boundbox.high.x;

    /*
     * Avoid leaking memory for toasted inputs ... needed for rtree indexes
     */
    PG_FREE_IF_COPY(fcinfo, polya, 0);
    PG_FREE_IF_COPY(fcinfo, polyb, 1);

    BoolGetDatum(result)
}

/*-------------------------------------------------------
 * Is polygon A strictly right of polygon B? i.e. is
 * the left most point of A right of the right most point
 * of B?
 *-------------------------------------------------------*/
#[unsafe(no_mangle)]
pub unsafe extern "C" fn poly_right(fcinfo: FunctionCallInfo) -> Datum {
    let polya: *mut POLYGON = PG_GETARG_POLYGON_P(fcinfo, 0);
    let polyb: *mut POLYGON = PG_GETARG_POLYGON_P(fcinfo, 1);
    let result: bool;

    result = (*polya).boundbox.low.x > (*polyb).boundbox.high.x;

    /*
     * Avoid leaking memory for toasted inputs ... needed for rtree indexes
     */
    PG_FREE_IF_COPY(fcinfo, polya, 0);
    PG_FREE_IF_COPY(fcinfo, polyb, 1);

    BoolGetDatum(result)
}

/*-------------------------------------------------------
 * Is polygon A overlapping or right of polygon B? i.e. is
 * the left most point of A at or right of the left most point
 * of B?
 *-------------------------------------------------------*/
#[unsafe(no_mangle)]
pub unsafe extern "C" fn poly_overright(fcinfo: FunctionCallInfo) -> Datum {
    let polya: *mut POLYGON = PG_GETARG_POLYGON_P(fcinfo, 0);
    let polyb: *mut POLYGON = PG_GETARG_POLYGON_P(fcinfo, 1);
    let result: bool;

    result = (*polya).boundbox.low.x >= (*polyb).boundbox.low.x;

    /*
     * Avoid leaking memory for toasted inputs ... needed for rtree indexes
     */
    PG_FREE_IF_COPY(fcinfo, polya, 0);
    PG_FREE_IF_COPY(fcinfo, polyb, 1);

    BoolGetDatum(result)
}

/*-------------------------------------------------------
 * Is polygon A strictly below polygon B? i.e. is
 * the upper most point of A below the lower most point
 * of B?
 *-------------------------------------------------------*/
#[unsafe(no_mangle)]
pub unsafe extern "C" fn poly_below(fcinfo: FunctionCallInfo) -> Datum {
    let polya: *mut POLYGON = PG_GETARG_POLYGON_P(fcinfo, 0);
    let polyb: *mut POLYGON = PG_GETARG_POLYGON_P(fcinfo, 1);
    let result: bool;

    result = (*polya).boundbox.high.y < (*polyb).boundbox.low.y;

    /*
     * Avoid leaking memory for toasted inputs ... needed for rtree indexes
     */
    PG_FREE_IF_COPY(fcinfo, polya, 0);
    PG_FREE_IF_COPY(fcinfo, polyb, 1);

    BoolGetDatum(result)
}

/*-------------------------------------------------------
 * Is polygon A overlapping or below polygon B? i.e. is
 * the upper most point of A at or below the upper most point
 * of B?
 *-------------------------------------------------------*/
#[unsafe(no_mangle)]
pub unsafe extern "C" fn poly_overbelow(fcinfo: FunctionCallInfo) -> Datum {
    let polya: *mut POLYGON = PG_GETARG_POLYGON_P(fcinfo, 0);
    let polyb: *mut POLYGON = PG_GETARG_POLYGON_P(fcinfo, 1);
    let result: bool;

    result = (*polya).boundbox.high.y <= (*polyb).boundbox.high.y;

    /*
     * Avoid leaking memory for toasted inputs ... needed for rtree indexes
     */
    PG_FREE_IF_COPY(fcinfo, polya, 0);
    PG_FREE_IF_COPY(fcinfo, polyb, 1);

    BoolGetDatum(result)
}

/*-------------------------------------------------------
 * Is polygon A strictly above polygon B? i.e. is
 * the lower most point of A above the upper most point
 * of B?
 *-------------------------------------------------------*/
#[unsafe(no_mangle)]
pub unsafe extern "C" fn poly_above(fcinfo: FunctionCallInfo) -> Datum {
    let polya: *mut POLYGON = PG_GETARG_POLYGON_P(fcinfo, 0);
    let polyb: *mut POLYGON = PG_GETARG_POLYGON_P(fcinfo, 1);
    let result: bool;

    result = (*polya).boundbox.low.y > (*polyb).boundbox.high.y;

    /*
     * Avoid leaking memory for toasted inputs ... needed for rtree indexes
     */
    PG_FREE_IF_COPY(fcinfo, polya, 0);
    PG_FREE_IF_COPY(fcinfo, polyb, 1);

    BoolGetDatum(result)
}

/*-------------------------------------------------------
 * Is polygon A overlapping or above polygon B? i.e. is
 * the lower most point of A at or above the lower most point
 * of B?
 *-------------------------------------------------------*/
#[unsafe(no_mangle)]
pub unsafe extern "C" fn poly_overabove(fcinfo: FunctionCallInfo) -> Datum {
    let polya: *mut POLYGON = PG_GETARG_POLYGON_P(fcinfo, 0);
    let polyb: *mut POLYGON = PG_GETARG_POLYGON_P(fcinfo, 1);
    let result: bool;

    result = (*polya).boundbox.low.y >= (*polyb).boundbox.low.y;

    /*
     * Avoid leaking memory for toasted inputs ... needed for rtree indexes
     */
    PG_FREE_IF_COPY(fcinfo, polya, 0);
    PG_FREE_IF_COPY(fcinfo, polyb, 1);

    BoolGetDatum(result)
}

/*-------------------------------------------------------
 * Is polygon A the same as polygon B? i.e. are all the
 * points the same?
 * Check all points for matches in both forward and reverse
 *	direction since polygons are non-directional and are
 *	closed shapes.
 *-------------------------------------------------------*/
#[unsafe(no_mangle)]
pub unsafe extern "C" fn poly_same(fcinfo: FunctionCallInfo) -> Datum {
    let polya: *mut POLYGON = PG_GETARG_POLYGON_P(fcinfo, 0);
    let polyb: *mut POLYGON = PG_GETARG_POLYGON_P(fcinfo, 1);
    let result: bool;

    if (*polya).npts != (*polyb).npts {
        result = false;
    } else {
        result = plist_same(
            (*polya).npts,
            (&raw mut (*polya).p).cast::<Point>(),
            (&raw mut (*polyb).p).cast::<Point>(),
        );
    }

    /*
     * Avoid leaking memory for toasted inputs ... needed for rtree indexes
     */
    PG_FREE_IF_COPY(fcinfo, polya, 0);
    PG_FREE_IF_COPY(fcinfo, polyb, 1);

    BoolGetDatum(result)
}

/*-----------------------------------------------------------------
 * Determine if polygon A overlaps polygon B
 *-----------------------------------------------------------------*/
unsafe fn poly_overlap_internal(polya: *mut POLYGON, polyb: *mut POLYGON) -> bool {
    let mut result: bool;
    /* Not in the C: ppa[i] is polya->p[i], ppb[i] is polyb->p[i]. */
    let ppa: *mut Point = (&raw mut (*polya).p).cast::<Point>();
    let ppb: *mut Point = (&raw mut (*polyb).p).cast::<Point>();

    Assert!((*polya).npts > 0 && (*polyb).npts > 0);

    /* Quick check by bounding box */
    result = box_ov(&raw mut (*polya).boundbox, &raw mut (*polyb).boundbox);

    /*
     * Brute-force algorithm - try to find intersected edges, if so then
     * polygons are overlapped else check is one polygon inside other or not
     * by testing single point of them.
     */
    if result {
        let mut ia: c_int;
        let mut ib: c_int;
        /* No initializer in the C; every field is assigned before use. */
        let mut sa: LSEG = LSEG {
            p: [Point { x: 0.0, y: 0.0 }; 2],
        };
        let mut sb: LSEG = LSEG {
            p: [Point { x: 0.0, y: 0.0 }; 2],
        };

        /* Init first of polya's edge with last point */
        sa.p[0] = *ppa.offset(((*polya).npts - 1) as isize);
        result = false;

        ia = 0;
        while ia < (*polya).npts && !result {
            /* Second point of polya's edge is a current one */
            sa.p[1] = *ppa.offset(ia as isize);

            /* Init first of polyb's edge with last point */
            sb.p[0] = *ppb.offset(((*polyb).npts - 1) as isize);

            ib = 0;
            while ib < (*polyb).npts && !result {
                sb.p[1] = *ppb.offset(ib as isize);
                result = lseg_interpt_lseg(null_mut(), &raw mut sa, &raw mut sb);
                sb.p[0] = sb.p[1];
                ib += 1;
            }

            /*
             * move current endpoint to the first point of next edge
             */
            sa.p[0] = sa.p[1];
            ia += 1;
        }

        if !result {
            result = point_inside(ppa, (*polyb).npts, ppb) != 0
                || point_inside(ppb, (*polya).npts, ppa) != 0;
        }
    }

    result
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn poly_overlap(fcinfo: FunctionCallInfo) -> Datum {
    let polya: *mut POLYGON = PG_GETARG_POLYGON_P(fcinfo, 0);
    let polyb: *mut POLYGON = PG_GETARG_POLYGON_P(fcinfo, 1);
    let result: bool;

    result = poly_overlap_internal(polya, polyb);

    /*
     * Avoid leaking memory for toasted inputs ... needed for rtree indexes
     */
    PG_FREE_IF_COPY(fcinfo, polya, 0);
    PG_FREE_IF_COPY(fcinfo, polyb, 1);

    BoolGetDatum(result)
}

/*
 * Tests special kind of segment for in/out of polygon.
 * Special kind means:
 *	- point a should be on segment s
 *	- segment (a,b) should not be contained by s
 * Returns true if:
 *	- segment (a,b) is collinear to s and (a,b) is in polygon
 *	- segment (a,b) s not collinear to s. Note: that doesn't
 *	  mean that segment is in polygon!
 */

unsafe fn touched_lseg_inside_poly(
    a: *mut Point,
    b: *mut Point,
    s: *mut LSEG,
    poly: *mut POLYGON,
    start: c_int,
) -> bool {
    /* point a is on s, b is not */
    /* No initializer in the C; both points are assigned below. */
    let mut t: LSEG = LSEG {
        p: [Point { x: 0.0, y: 0.0 }; 2],
    };
    /* Not in the C: s->p is sp0, s->p + 1 is sp1. */
    let sp0: *mut Point = &raw mut (*s).p[0];
    let sp1: *mut Point = sp0.offset(1);

    t.p[0] = *a;
    t.p[1] = *b;

    if point_eq_point(a, sp0) {
        if lseg_contain_point(&raw mut t, sp1) {
            return lseg_inside_poly(b, sp1, poly, start);
        }
    } else if point_eq_point(a, sp1) {
        if lseg_contain_point(&raw mut t, sp0) {
            return lseg_inside_poly(b, sp0, poly, start);
        }
    } else if lseg_contain_point(&raw mut t, sp0) {
        return lseg_inside_poly(b, sp0, poly, start);
    } else if lseg_contain_point(&raw mut t, sp1) {
        return lseg_inside_poly(b, sp1, poly, start);
    }

    true /* may be not true, but that will check later */
}

/*
 * Returns true if segment (a,b) is in polygon, option
 * start is used for optimization - function checks
 * polygon's edges starting from start
 */
unsafe fn lseg_inside_poly(a: *mut Point, b: *mut Point, poly: *mut POLYGON, start: c_int) -> bool {
    /* No initializer in the C; every field is assigned before use. */
    let mut s: LSEG = LSEG {
        p: [Point { x: 0.0, y: 0.0 }; 2],
    };
    let mut t: LSEG = LSEG {
        p: [Point { x: 0.0, y: 0.0 }; 2],
    };
    let mut i: c_int;
    let mut res: bool = true;
    let mut intersection: bool = false;
    /* Not in the C: pp[i] is poly->p[i].  t.p is &t.p[0], t.p + 1 is &t.p[1]. */
    let pp: *mut Point = (&raw mut (*poly).p).cast::<Point>();

    /* since this function recurses, it could be driven to stack overflow */
    check_stack_depth();

    t.p[0] = *a;
    t.p[1] = *b;
    s.p[0] = *pp.offset(
        (if start == 0 {
            (*poly).npts - 1
        } else {
            start - 1
        }) as isize,
    );

    i = start;
    while i < (*poly).npts && res {
        /* filled in by lseg_interpt_lseg() before it is read */
        let mut interpt = MaybeUninit::<Point>::uninit();

        CHECK_FOR_INTERRUPTS();

        s.p[1] = *pp.offset(i as isize);

        if lseg_contain_point(&raw mut s, &raw mut t.p[0]) {
            if lseg_contain_point(&raw mut s, &raw mut t.p[1]) {
                return true; /* t is contained by s */
            }

            /* Y-cross */
            res =
                touched_lseg_inside_poly(&raw mut t.p[0], &raw mut t.p[1], &raw mut s, poly, i + 1);
        } else if lseg_contain_point(&raw mut s, &raw mut t.p[1]) {
            /* Y-cross */
            res =
                touched_lseg_inside_poly(&raw mut t.p[1], &raw mut t.p[0], &raw mut s, poly, i + 1);
        } else if lseg_interpt_lseg(interpt.as_mut_ptr(), &raw mut t, &raw mut s) {
            /*
             * segments are X-crossing, go to check each subsegment
             */

            intersection = true;
            res = lseg_inside_poly(&raw mut t.p[0], interpt.as_mut_ptr(), poly, i + 1);
            if res {
                res = lseg_inside_poly(&raw mut t.p[1], interpt.as_mut_ptr(), poly, i + 1);
            }
        }

        s.p[0] = s.p[1];
        i += 1;
    }

    if res && !intersection {
        /* No initializer in the C; both fields are assigned below. */
        let mut p: Point = Point { x: 0.0, y: 0.0 };

        /*
         * if X-intersection wasn't found, then check central point of tested
         * segment. In opposite case we already check all subsegments
         */
        p.x = float8_div(float8_pl(t.p[0].x, t.p[1].x), 2.0);
        p.y = float8_div(float8_pl(t.p[0].y, t.p[1].y), 2.0);

        res = point_inside(&raw mut p, (*poly).npts, pp) != 0;
    }

    res
}

/*
 * Check whether the first polygon contains the second
 */
unsafe fn poly_contain_poly(contains_poly: *mut POLYGON, contained_poly: *mut POLYGON) -> bool {
    let mut i: c_int;
    /* No initializer in the C; every field is assigned before use. */
    let mut s: LSEG = LSEG {
        p: [Point { x: 0.0, y: 0.0 }; 2],
    };
    /* Not in the C: cp[i] is contained_poly->p[i].  s.p is &s.p[0], s.p + 1 &s.p[1]. */
    let cp: *mut Point = (&raw mut (*contained_poly).p).cast::<Point>();

    Assert!((*contains_poly).npts > 0 && (*contained_poly).npts > 0);

    /*
     * Quick check to see if contained's bounding box is contained in
     * contains' bb.
     */
    if !box_contain_box(
        &raw mut (*contains_poly).boundbox,
        &raw mut (*contained_poly).boundbox,
    ) {
        return false;
    }

    s.p[0] = *cp.offset(((*contained_poly).npts - 1) as isize);

    i = 0;
    while i < (*contained_poly).npts {
        s.p[1] = *cp.offset(i as isize);
        if !lseg_inside_poly(&raw mut s.p[0], &raw mut s.p[1], contains_poly, 0) {
            return false;
        }
        s.p[0] = s.p[1];
        i += 1;
    }

    true
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn poly_contain(fcinfo: FunctionCallInfo) -> Datum {
    let polya: *mut POLYGON = PG_GETARG_POLYGON_P(fcinfo, 0);
    let polyb: *mut POLYGON = PG_GETARG_POLYGON_P(fcinfo, 1);
    let result: bool;

    result = poly_contain_poly(polya, polyb);

    /*
     * Avoid leaking memory for toasted inputs ... needed for rtree indexes
     */
    PG_FREE_IF_COPY(fcinfo, polya, 0);
    PG_FREE_IF_COPY(fcinfo, polyb, 1);

    BoolGetDatum(result)
}

/*-----------------------------------------------------------------
 * Determine if polygon A is contained by polygon B
 *-----------------------------------------------------------------*/
#[unsafe(no_mangle)]
pub unsafe extern "C" fn poly_contained(fcinfo: FunctionCallInfo) -> Datum {
    let polya: *mut POLYGON = PG_GETARG_POLYGON_P(fcinfo, 0);
    let polyb: *mut POLYGON = PG_GETARG_POLYGON_P(fcinfo, 1);
    let result: bool;

    /* Just switch the arguments and pass it off to poly_contain */
    result = poly_contain_poly(polyb, polya);

    /*
     * Avoid leaking memory for toasted inputs ... needed for rtree indexes
     */
    PG_FREE_IF_COPY(fcinfo, polya, 0);
    PG_FREE_IF_COPY(fcinfo, polyb, 1);

    BoolGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn poly_contain_pt(fcinfo: FunctionCallInfo) -> Datum {
    let poly: *mut POLYGON = PG_GETARG_POLYGON_P(fcinfo, 0);
    let p: *mut Point = PG_GETARG_POINT_P(fcinfo, 1);

    BoolGetDatum(point_inside(p, (*poly).npts, (&raw mut (*poly).p).cast::<Point>()) != 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pt_contained_poly(fcinfo: FunctionCallInfo) -> Datum {
    let p: *mut Point = PG_GETARG_POINT_P(fcinfo, 0);
    let poly: *mut POLYGON = PG_GETARG_POLYGON_P(fcinfo, 1);

    BoolGetDatum(point_inside(p, (*poly).npts, (&raw mut (*poly).p).cast::<Point>()) != 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn poly_distance(fcinfo: FunctionCallInfo) -> Datum {
    let polya: *mut POLYGON = PG_GETARG_POLYGON_P(fcinfo, 0);
    let polyb: *mut POLYGON = PG_GETARG_POLYGON_P(fcinfo, 1);
    let mut min: float8 = 0.0; /* initialize to keep compiler quiet */
    let mut have_min: bool = false;
    let mut tmp: float8;
    let mut i: c_int;
    let mut j: c_int;
    let mut seg1 = MaybeUninit::<LSEG>::uninit();
    let mut seg2 = MaybeUninit::<LSEG>::uninit();
    /* Not in the C: ppa[i] is polya->p[i], ppb[j] is polyb->p[j]. */
    let ppa: *mut Point = (&raw mut (*polya).p).cast::<Point>();
    let ppb: *mut Point = (&raw mut (*polyb).p).cast::<Point>();

    /*
     * Distance is zero if polygons overlap.  We must check this because the
     * path distance will not give the right answer if one poly is entirely
     * within the other.
     */
    if poly_overlap_internal(polya, polyb) {
        return Float8GetDatum(0.0);
    }

    /*
     * When they don't overlap, the distance calculation is identical to that
     * for closed paths (i.e., we needn't care about the fact that polygons
     * include their contained areas).  See path_distance().
     */
    i = 0;
    while i < (*polya).npts {
        let iprev: c_int;

        if i > 0 {
            iprev = i - 1;
        } else {
            iprev = (*polya).npts - 1;
        }

        j = 0;
        while j < (*polyb).npts {
            let jprev: c_int;

            if j > 0 {
                jprev = j - 1;
            } else {
                jprev = (*polyb).npts - 1;
            }

            statlseg_construct(
                seg1.as_mut_ptr(),
                ppa.offset(iprev as isize),
                ppa.offset(i as isize),
            );
            statlseg_construct(
                seg2.as_mut_ptr(),
                ppb.offset(jprev as isize),
                ppb.offset(j as isize),
            );

            tmp = lseg_closept_lseg(null_mut(), seg1.as_mut_ptr(), seg2.as_mut_ptr());
            if !have_min || float8_lt(tmp, min) {
                min = tmp;
                have_min = true;
            }
            j += 1;
        }
        i += 1;
    }

    if !have_min {
        PG_RETURN_NULL!(fcinfo);
    }

    Float8GetDatum(min)
}

/***********************************************************************
 **
 **		Routines for 2D points.
 **
 ***********************************************************************/

#[unsafe(no_mangle)]
pub unsafe extern "C" fn construct_point(fcinfo: FunctionCallInfo) -> Datum {
    let x: float8 = PG_GETARG_FLOAT8(fcinfo, 0);
    let y: float8 = PG_GETARG_FLOAT8(fcinfo, 1);
    let result: *mut Point;

    result = palloc_object::<Point>();

    point_construct(result, x, y);

    PointPGetDatum(result)
}

unsafe fn point_add_point(
    result: *mut Point,
    pt1: *mut Point,
    pt2: *mut Point,
    escontext: *mut Node,
) {
    let x: float8;
    let y: float8;

    x = float8_pl_safe((*pt1).x, (*pt2).x, escontext);
    if SOFT_ERROR_OCCURRED(escontext) {
        return;
    }

    y = float8_pl_safe((*pt1).y, (*pt2).y, escontext);
    if SOFT_ERROR_OCCURRED(escontext) {
        return;
    }

    point_construct(result, x, y);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn point_add(fcinfo: FunctionCallInfo) -> Datum {
    let p1: *mut Point = PG_GETARG_POINT_P(fcinfo, 0);
    let p2: *mut Point = PG_GETARG_POINT_P(fcinfo, 1);
    let result: *mut Point;

    result = palloc_object::<Point>();

    point_add_point(result, p1, p2, null_mut());

    PointPGetDatum(result)
}

unsafe fn point_sub_point(result: *mut Point, pt1: *mut Point, pt2: *mut Point) {
    point_construct(
        result,
        float8_mi((*pt1).x, (*pt2).x),
        float8_mi((*pt1).y, (*pt2).y),
    );
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn point_sub(fcinfo: FunctionCallInfo) -> Datum {
    let p1: *mut Point = PG_GETARG_POINT_P(fcinfo, 0);
    let p2: *mut Point = PG_GETARG_POINT_P(fcinfo, 1);
    let result: *mut Point;

    result = palloc_object::<Point>();

    point_sub_point(result, p1, p2);

    PointPGetDatum(result)
}

unsafe fn point_mul_point(result: *mut Point, pt1: *mut Point, pt2: *mut Point) {
    point_construct(
        result,
        float8_mi(
            float8_mul((*pt1).x, (*pt2).x),
            float8_mul((*pt1).y, (*pt2).y),
        ),
        float8_pl(
            float8_mul((*pt1).x, (*pt2).y),
            float8_mul((*pt1).y, (*pt2).x),
        ),
    );
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn point_mul(fcinfo: FunctionCallInfo) -> Datum {
    let p1: *mut Point = PG_GETARG_POINT_P(fcinfo, 0);
    let p2: *mut Point = PG_GETARG_POINT_P(fcinfo, 1);
    let result: *mut Point;

    result = palloc_object::<Point>();

    point_mul_point(result, p1, p2);

    PointPGetDatum(result)
}

unsafe fn point_div_point(result: *mut Point, pt1: *mut Point, pt2: *mut Point) {
    let div: float8;

    div = float8_pl(
        float8_mul((*pt2).x, (*pt2).x),
        float8_mul((*pt2).y, (*pt2).y),
    );

    point_construct(
        result,
        float8_div(
            float8_pl(
                float8_mul((*pt1).x, (*pt2).x),
                float8_mul((*pt1).y, (*pt2).y),
            ),
            div,
        ),
        float8_div(
            float8_mi(
                float8_mul((*pt1).y, (*pt2).x),
                float8_mul((*pt1).x, (*pt2).y),
            ),
            div,
        ),
    );
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn point_div(fcinfo: FunctionCallInfo) -> Datum {
    let p1: *mut Point = PG_GETARG_POINT_P(fcinfo, 0);
    let p2: *mut Point = PG_GETARG_POINT_P(fcinfo, 1);
    let result: *mut Point;

    result = palloc_object::<Point>();

    point_div_point(result, p1, p2);

    PointPGetDatum(result)
}

/***********************************************************************
 **
 **		Routines for 2D boxes.
 **
 ***********************************************************************/

#[unsafe(no_mangle)]
pub unsafe extern "C" fn points_box(fcinfo: FunctionCallInfo) -> Datum {
    let p1: *mut Point = PG_GETARG_POINT_P(fcinfo, 0);
    let p2: *mut Point = PG_GETARG_POINT_P(fcinfo, 1);
    let result: *mut BOX;

    result = palloc_object::<BOX>();

    box_construct(result, p1, p2);

    BoxPGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn box_add(fcinfo: FunctionCallInfo) -> Datum {
    let box_: *mut BOX = PG_GETARG_BOX_P(fcinfo, 0);
    let p: *mut Point = PG_GETARG_POINT_P(fcinfo, 1);
    let result: *mut BOX;

    result = palloc_object::<BOX>();

    point_add_point(
        &raw mut (*result).high,
        &raw mut (*box_).high,
        p,
        null_mut(),
    );
    point_add_point(&raw mut (*result).low, &raw mut (*box_).low, p, null_mut());

    BoxPGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn box_sub(fcinfo: FunctionCallInfo) -> Datum {
    let box_: *mut BOX = PG_GETARG_BOX_P(fcinfo, 0);
    let p: *mut Point = PG_GETARG_POINT_P(fcinfo, 1);
    let result: *mut BOX;

    result = palloc_object::<BOX>();

    point_sub_point(&raw mut (*result).high, &raw mut (*box_).high, p);
    point_sub_point(&raw mut (*result).low, &raw mut (*box_).low, p);

    BoxPGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn box_mul(fcinfo: FunctionCallInfo) -> Datum {
    let box_: *mut BOX = PG_GETARG_BOX_P(fcinfo, 0);
    let p: *mut Point = PG_GETARG_POINT_P(fcinfo, 1);
    let result: *mut BOX;
    let mut high = MaybeUninit::<Point>::uninit();
    let mut low = MaybeUninit::<Point>::uninit();

    result = palloc_object::<BOX>();

    point_mul_point(high.as_mut_ptr(), &raw mut (*box_).high, p);
    point_mul_point(low.as_mut_ptr(), &raw mut (*box_).low, p);

    box_construct(result, high.as_mut_ptr(), low.as_mut_ptr());

    BoxPGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn box_div(fcinfo: FunctionCallInfo) -> Datum {
    let box_: *mut BOX = PG_GETARG_BOX_P(fcinfo, 0);
    let p: *mut Point = PG_GETARG_POINT_P(fcinfo, 1);
    let result: *mut BOX;
    let mut high = MaybeUninit::<Point>::uninit();
    let mut low = MaybeUninit::<Point>::uninit();

    result = palloc_object::<BOX>();

    point_div_point(high.as_mut_ptr(), &raw mut (*box_).high, p);
    point_div_point(low.as_mut_ptr(), &raw mut (*box_).low, p);

    box_construct(result, high.as_mut_ptr(), low.as_mut_ptr());

    BoxPGetDatum(result)
}

/*
 * Convert point to empty box
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn point_box(fcinfo: FunctionCallInfo) -> Datum {
    let pt: *mut Point = PG_GETARG_POINT_P(fcinfo, 0);
    let box_: *mut BOX;

    box_ = palloc_object::<BOX>();

    (*box_).high.x = (*pt).x;
    (*box_).low.x = (*pt).x;
    (*box_).high.y = (*pt).y;
    (*box_).low.y = (*pt).y;

    BoxPGetDatum(box_)
}

/*
 * Smallest bounding box that includes both of the given boxes
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn boxes_bound_box(fcinfo: FunctionCallInfo) -> Datum {
    let box1: *mut BOX = PG_GETARG_BOX_P(fcinfo, 0);
    let box2: *mut BOX = PG_GETARG_BOX_P(fcinfo, 1);
    let container: *mut BOX;

    container = palloc_object::<BOX>();

    (*container).high.x = float8_max((*box1).high.x, (*box2).high.x);
    (*container).low.x = float8_min((*box1).low.x, (*box2).low.x);
    (*container).high.y = float8_max((*box1).high.y, (*box2).high.y);
    (*container).low.y = float8_min((*box1).low.y, (*box2).low.y);

    BoxPGetDatum(container)
}

/***********************************************************************
 **
 **		Routines for 2D paths.
 **
 ***********************************************************************/

/*
 * path_add()
 * Concatenate two paths (only if they are both open).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn path_add(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(path_add);
    let p1: *mut PATH = PG_GETARG_PATH_P(fcinfo, 0);
    let p2: *mut PATH = PG_GETARG_PATH_P(fcinfo, 1);
    let result: *mut PATH;
    let size: c_int;
    let base_size: c_int;
    let mut i: c_int;
    /* Not in the C: pp1[i] is p1->p[i], pp2[i] p2->p[i], rp[i] result->p[i]. */
    let pp1: *mut Point = (&raw mut (*p1).p).cast::<Point>();
    let pp2: *mut Point = (&raw mut (*p2).p).cast::<Point>();
    let rp: *mut Point;

    if (*p1).closed != 0 || (*p2).closed != 0 {
        PG_RETURN_NULL!(fcinfo);
    }

    /*
     * The int sum is converted to size_t for the product, which is
     * truncated to int on assignment; the size likewise.
     */
    base_size =
        size_of::<Point>().wrapping_mul((*p1).npts.wrapping_add((*p2).npts) as usize) as c_int;
    size = offset_of!(PATH, p).wrapping_add(base_size as usize) as c_int;

    /*
     * Check for integer overflow.  base_size / sizeof is computed in size_t,
     * and the int sum is converted to size_t for the comparison.
     */
    if (base_size as usize) / size_of::<Point>() != (*p1).npts.wrapping_add((*p2).npts) as usize
        || size <= base_size
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
            errmsg!("too many points requested")
        );
    }

    result = palloc(size as Size) as *mut PATH;
    rp = (&raw mut (*result).p).cast::<Point>();

    SET_VARSIZE(result, size as Size);
    (*result).npts = (*p1).npts.wrapping_add((*p2).npts);
    (*result).closed = (*p1).closed;
    /* prevent instability in unused pad bytes */
    (*result).dummy = 0;

    i = 0;
    while i < (*p1).npts {
        (*rp.offset(i as isize)).x = (*pp1.offset(i as isize)).x;
        (*rp.offset(i as isize)).y = (*pp1.offset(i as isize)).y;
        i += 1;
    }
    i = 0;
    while i < (*p2).npts {
        (*rp.offset((i + (*p1).npts) as isize)).x = (*pp2.offset(i as isize)).x;
        (*rp.offset((i + (*p1).npts) as isize)).y = (*pp2.offset(i as isize)).y;
        i += 1;
    }

    PathPGetDatum(result)
}

/*
 * path_add_pt()
 * Translation operators.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn path_add_pt(fcinfo: FunctionCallInfo) -> Datum {
    let path: *mut PATH = PG_GETARG_PATH_P_COPY(fcinfo, 0);
    let point: *mut Point = PG_GETARG_POINT_P(fcinfo, 1);
    let mut i: c_int;
    /* Not in the C: pp[i] is path->p[i]. */
    let pp: *mut Point = (&raw mut (*path).p).cast::<Point>();

    i = 0;
    while i < (*path).npts {
        point_add_point(
            pp.offset(i as isize),
            pp.offset(i as isize),
            point,
            null_mut(),
        );
        i += 1;
    }

    PathPGetDatum(path)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn path_sub_pt(fcinfo: FunctionCallInfo) -> Datum {
    let path: *mut PATH = PG_GETARG_PATH_P_COPY(fcinfo, 0);
    let point: *mut Point = PG_GETARG_POINT_P(fcinfo, 1);
    let mut i: c_int;
    /* Not in the C: pp[i] is path->p[i]. */
    let pp: *mut Point = (&raw mut (*path).p).cast::<Point>();

    i = 0;
    while i < (*path).npts {
        point_sub_point(pp.offset(i as isize), pp.offset(i as isize), point);
        i += 1;
    }

    PathPGetDatum(path)
}

/*
 * path_mul_pt()
 * Rotation and scaling operators.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn path_mul_pt(fcinfo: FunctionCallInfo) -> Datum {
    let path: *mut PATH = PG_GETARG_PATH_P_COPY(fcinfo, 0);
    let point: *mut Point = PG_GETARG_POINT_P(fcinfo, 1);
    let mut i: c_int;
    /* Not in the C: pp[i] is path->p[i]. */
    let pp: *mut Point = (&raw mut (*path).p).cast::<Point>();

    i = 0;
    while i < (*path).npts {
        point_mul_point(pp.offset(i as isize), pp.offset(i as isize), point);
        i += 1;
    }

    PathPGetDatum(path)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn path_div_pt(fcinfo: FunctionCallInfo) -> Datum {
    let path: *mut PATH = PG_GETARG_PATH_P_COPY(fcinfo, 0);
    let point: *mut Point = PG_GETARG_POINT_P(fcinfo, 1);
    let mut i: c_int;
    /* Not in the C: pp[i] is path->p[i]. */
    let pp: *mut Point = (&raw mut (*path).p).cast::<Point>();

    i = 0;
    while i < (*path).npts {
        point_div_point(pp.offset(i as isize), pp.offset(i as isize), point);
        i += 1;
    }

    PathPGetDatum(path)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn path_poly(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(path_poly);
    let path: *mut PATH = PG_GETARG_PATH_P(fcinfo, 0);
    let poly: *mut POLYGON;
    let size: c_int;
    let mut i: c_int;
    /* Not in the C: pathp[i] is path->p[i], polyp[i] is poly->p[i]. */
    let pathp: *mut Point = (&raw mut (*path).p).cast::<Point>();
    let polyp: *mut Point;

    /* This is not very consistent --- other similar cases return NULL ... */
    if (*path).closed == 0 {
        ereturn!(
            (*fcinfo).context,
            0 as Datum,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("open path cannot be converted to polygon")
        );
    }

    /*
     * Never overflows: the old size fit in MaxAllocSize, and the new size is
     * just a small constant larger.
     */
    /* computed in size_t, truncated to int */
    size = offset_of!(POLYGON, p)
        .wrapping_add(size_of::<Point>().wrapping_mul((*path).npts as usize)) as c_int;
    poly = palloc(size as Size) as *mut POLYGON;
    polyp = (&raw mut (*poly).p).cast::<Point>();

    SET_VARSIZE(poly, size as Size);
    (*poly).npts = (*path).npts;

    i = 0;
    while i < (*path).npts {
        (*polyp.offset(i as isize)).x = (*pathp.offset(i as isize)).x;
        (*polyp.offset(i as isize)).y = (*pathp.offset(i as isize)).y;
        i += 1;
    }

    make_bound_box(poly);

    PolygonPGetDatum(poly)
}

/***********************************************************************
 **
 **		Routines for 2D polygons.
 **
 ***********************************************************************/

#[unsafe(no_mangle)]
pub unsafe extern "C" fn poly_npoints(fcinfo: FunctionCallInfo) -> Datum {
    let poly: *mut POLYGON = PG_GETARG_POLYGON_P(fcinfo, 0);

    Int32GetDatum((*poly).npts)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn poly_center(fcinfo: FunctionCallInfo) -> Datum {
    let poly: *mut POLYGON = PG_GETARG_POLYGON_P(fcinfo, 0);
    let result: *mut Point;
    let mut circle = MaybeUninit::<CIRCLE>::uninit();

    result = palloc_object::<Point>();

    poly_to_circle(circle.as_mut_ptr(), poly, (*fcinfo).context);
    if SOFT_ERROR_OCCURRED((*fcinfo).context) {
        PG_RETURN_NULL!(fcinfo);
    }

    *result = (*circle.as_ptr()).center;

    PointPGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn poly_box(fcinfo: FunctionCallInfo) -> Datum {
    let poly: *mut POLYGON = PG_GETARG_POLYGON_P(fcinfo, 0);
    let box_: *mut BOX;

    box_ = palloc_object::<BOX>();
    *box_ = (*poly).boundbox;

    BoxPGetDatum(box_)
}

/*
 * box_poly()
 * Convert a box to a polygon.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn box_poly(fcinfo: FunctionCallInfo) -> Datum {
    let box_: *mut BOX = PG_GETARG_BOX_P(fcinfo, 0);
    let poly: *mut POLYGON;
    let size: c_int;
    /* Not in the C: pp[i] is poly->p[i]. */
    let pp: *mut Point;

    /* map four corners of the box to a polygon */
    /* computed in size_t, truncated to int */
    size = offset_of!(POLYGON, p).wrapping_add(size_of::<Point>().wrapping_mul(4)) as c_int;
    poly = palloc(size as Size) as *mut POLYGON;
    pp = (&raw mut (*poly).p).cast::<Point>();

    SET_VARSIZE(poly, size as Size);
    (*poly).npts = 4;

    (*pp.offset(0)).x = (*box_).low.x;
    (*pp.offset(0)).y = (*box_).low.y;
    (*pp.offset(1)).x = (*box_).low.x;
    (*pp.offset(1)).y = (*box_).high.y;
    (*pp.offset(2)).x = (*box_).high.x;
    (*pp.offset(2)).y = (*box_).high.y;
    (*pp.offset(3)).x = (*box_).high.x;
    (*pp.offset(3)).y = (*box_).low.y;

    box_construct(
        &raw mut (*poly).boundbox,
        &raw mut (*box_).high,
        &raw mut (*box_).low,
    );

    PolygonPGetDatum(poly)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn poly_path(fcinfo: FunctionCallInfo) -> Datum {
    let poly: *mut POLYGON = PG_GETARG_POLYGON_P(fcinfo, 0);
    let path: *mut PATH;
    let size: c_int;
    let mut i: c_int;
    /* Not in the C: polyp[i] is poly->p[i], pathp[i] is path->p[i]. */
    let polyp: *mut Point = (&raw mut (*poly).p).cast::<Point>();
    let pathp: *mut Point;

    /*
     * Never overflows: the old size fit in MaxAllocSize, and the new size is
     * smaller by a small constant.
     */
    /* computed in size_t, truncated to int */
    size = offset_of!(PATH, p).wrapping_add(size_of::<Point>().wrapping_mul((*poly).npts as usize))
        as c_int;
    path = palloc(size as Size) as *mut PATH;
    pathp = (&raw mut (*path).p).cast::<Point>();

    SET_VARSIZE(path, size as Size);
    (*path).npts = (*poly).npts;
    (*path).closed = true as int32;
    /* prevent instability in unused pad bytes */
    (*path).dummy = 0;

    i = 0;
    while i < (*poly).npts {
        (*pathp.offset(i as isize)).x = (*polyp.offset(i as isize)).x;
        (*pathp.offset(i as isize)).y = (*polyp.offset(i as isize)).y;
        i += 1;
    }

    PathPGetDatum(path)
}

/***********************************************************************
 **
 **		Routines for circles.
 **
 ***********************************************************************/

/*----------------------------------------------------------
 * Formatting and conversion routines.
 *---------------------------------------------------------*/

/*
 * circle_in		-		convert a string to internal form.
 *
 *		External format: (center and radius of circle)
 *				"<(f8,f8),f8>"
 *				also supports quick entry style "f8,f8,f8"
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn circle_in(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(circle_in);
    let str: *mut c_char = PG_GETARG_CSTRING(fcinfo, 0);
    let escontext: *mut Node = (*fcinfo).context;
    let circle: *mut CIRCLE = palloc_object::<CIRCLE>();
    let mut s: *mut c_char;
    let mut cp: *mut c_char;
    let mut depth: c_int = 0;

    s = str;
    while isspace(*s as c_uchar as c_int) != 0 {
        s = s.offset(1);
    }
    if *s as c_int == LDELIM_C {
        /* depth++, s++; */
        depth += 1;
        s = s.offset(1);
    } else if *s as c_int == LDELIM {
        /* If there are two left parens, consume the first one */
        cp = s.offset(1);
        while isspace(*cp as c_uchar as c_int) != 0 {
            cp = cp.offset(1);
        }
        if *cp as c_int == LDELIM {
            /* depth++, s = cp; */
            depth += 1;
            s = cp;
        }
    }

    /* pair_decode will consume parens around the pair, if any */
    if !pair_decode(
        s,
        &raw mut (*circle).center.x,
        &raw mut (*circle).center.y,
        &raw mut s,
        c"circle".as_ptr(),
        str,
        escontext,
    ) {
        PG_RETURN_NULL!(fcinfo);
    }

    if *s as c_int == DELIM {
        s = s.offset(1);
    }

    if !single_decode(
        s,
        &raw mut (*circle).radius,
        &raw mut s,
        c"circle".as_ptr(),
        str,
        escontext,
    ) {
        PG_RETURN_NULL!(fcinfo);
    }

    /* We have to accept NaN. */
    if (*circle).radius < 0.0 {
        ereturn!(
            escontext,
            0 as Datum,
            errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
            errmsg!("invalid input syntax for type %s: \"%s\"", c"circle", str)
        );
    }

    while depth > 0 {
        if (*s as c_int == RDELIM) || ((*s as c_int == RDELIM_C) && (depth == 1)) {
            depth -= 1;
            s = s.offset(1);
            while isspace(*s as c_uchar as c_int) != 0 {
                s = s.offset(1);
            }
        } else {
            ereturn!(
                escontext,
                0 as Datum,
                errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                errmsg!("invalid input syntax for type %s: \"%s\"", c"circle", str)
            );
        }
    }

    if *s as c_int != b'\0' as c_int {
        ereturn!(
            escontext,
            0 as Datum,
            errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
            errmsg!("invalid input syntax for type %s: \"%s\"", c"circle", str)
        );
    }

    CirclePGetDatum(circle)
}

/*
 * circle_out		-		convert a circle to external form.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn circle_out(fcinfo: FunctionCallInfo) -> Datum {
    let circle: *mut CIRCLE = PG_GETARG_CIRCLE_P(fcinfo, 0);
    let mut str = MaybeUninit::<StringInfoData>::uninit();

    initStringInfo(str.as_mut_ptr());

    appendStringInfoChar(str.as_mut_ptr(), LDELIM_C as c_char);
    appendStringInfoChar(str.as_mut_ptr(), LDELIM as c_char);
    pair_encode((*circle).center.x, (*circle).center.y, str.as_mut_ptr());
    appendStringInfoChar(str.as_mut_ptr(), RDELIM as c_char);
    appendStringInfoChar(str.as_mut_ptr(), DELIM as c_char);
    single_encode((*circle).radius, str.as_mut_ptr());
    appendStringInfoChar(str.as_mut_ptr(), RDELIM_C as c_char);

    CStringGetDatum((*str.as_ptr()).data)
}

/*
 *		circle_recv			- converts external binary format to circle
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn circle_recv(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(circle_recv);
    let buf: StringInfo = PG_GETARG_POINTER(fcinfo, 0) as StringInfo;
    let circle: *mut CIRCLE;

    circle = palloc_object::<CIRCLE>();

    (*circle).center.x = pq_getmsgfloat8(buf);
    (*circle).center.y = pq_getmsgfloat8(buf);
    (*circle).radius = pq_getmsgfloat8(buf);

    /* We have to accept NaN. */
    if (*circle).radius < 0.0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_BINARY_REPRESENTATION),
            errmsg!("invalid radius in external \"circle\" value")
        );
    }

    CirclePGetDatum(circle)
}

/*
 *		circle_send			- converts circle to binary format
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn circle_send(fcinfo: FunctionCallInfo) -> Datum {
    let circle: *mut CIRCLE = PG_GETARG_CIRCLE_P(fcinfo, 0);
    let mut buf = MaybeUninit::<StringInfoData>::uninit();

    pq_begintypsend(buf.as_mut_ptr());
    pq_sendfloat8(buf.as_mut_ptr(), (*circle).center.x);
    pq_sendfloat8(buf.as_mut_ptr(), (*circle).center.y);
    pq_sendfloat8(buf.as_mut_ptr(), (*circle).radius);
    PointerGetDatum(pq_endtypsend(buf.as_mut_ptr()))
}

/*----------------------------------------------------------
 *	Relational operators for CIRCLEs.
 *		<, >, <=, >=, and == are based on circle area.
 *---------------------------------------------------------*/

/*
 * circles identical?
 *
 * We consider NaNs values to be equal to each other to let those circles
 * to be found.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn circle_same(fcinfo: FunctionCallInfo) -> Datum {
    let circle1: *mut CIRCLE = PG_GETARG_CIRCLE_P(fcinfo, 0);
    let circle2: *mut CIRCLE = PG_GETARG_CIRCLE_P(fcinfo, 1);

    BoolGetDatum(
        ((isnan((*circle1).radius) != 0 && isnan((*circle2).radius) != 0)
            || FPeq((*circle1).radius, (*circle2).radius))
            && point_eq_point(&raw mut (*circle1).center, &raw mut (*circle2).center),
    )
}

/*
 * circle_overlap	-		does circle1 overlap circle2?
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn circle_overlap(fcinfo: FunctionCallInfo) -> Datum {
    let circle1: *mut CIRCLE = PG_GETARG_CIRCLE_P(fcinfo, 0);
    let circle2: *mut CIRCLE = PG_GETARG_CIRCLE_P(fcinfo, 1);

    BoolGetDatum(FPle(
        point_dt(
            &raw mut (*circle1).center,
            &raw mut (*circle2).center,
            null_mut(),
        ),
        float8_pl((*circle1).radius, (*circle2).radius),
    ))
}

/*
 * circle_overleft -		is the right edge of circle1 at or left of
 *								the right edge of circle2?
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn circle_overleft(fcinfo: FunctionCallInfo) -> Datum {
    let circle1: *mut CIRCLE = PG_GETARG_CIRCLE_P(fcinfo, 0);
    let circle2: *mut CIRCLE = PG_GETARG_CIRCLE_P(fcinfo, 1);

    BoolGetDatum(FPle(
        float8_pl((*circle1).center.x, (*circle1).radius),
        float8_pl((*circle2).center.x, (*circle2).radius),
    ))
}

/*
 * circle_left		-		is circle1 strictly left of circle2?
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn circle_left(fcinfo: FunctionCallInfo) -> Datum {
    let circle1: *mut CIRCLE = PG_GETARG_CIRCLE_P(fcinfo, 0);
    let circle2: *mut CIRCLE = PG_GETARG_CIRCLE_P(fcinfo, 1);

    BoolGetDatum(FPlt(
        float8_pl((*circle1).center.x, (*circle1).radius),
        float8_mi((*circle2).center.x, (*circle2).radius),
    ))
}

/*
 * circle_right	-		is circle1 strictly right of circle2?
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn circle_right(fcinfo: FunctionCallInfo) -> Datum {
    let circle1: *mut CIRCLE = PG_GETARG_CIRCLE_P(fcinfo, 0);
    let circle2: *mut CIRCLE = PG_GETARG_CIRCLE_P(fcinfo, 1);

    BoolGetDatum(FPgt(
        float8_mi((*circle1).center.x, (*circle1).radius),
        float8_pl((*circle2).center.x, (*circle2).radius),
    ))
}

/*
 * circle_overright	-	is the left edge of circle1 at or right of
 *								the left edge of circle2?
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn circle_overright(fcinfo: FunctionCallInfo) -> Datum {
    let circle1: *mut CIRCLE = PG_GETARG_CIRCLE_P(fcinfo, 0);
    let circle2: *mut CIRCLE = PG_GETARG_CIRCLE_P(fcinfo, 1);

    BoolGetDatum(FPge(
        float8_mi((*circle1).center.x, (*circle1).radius),
        float8_mi((*circle2).center.x, (*circle2).radius),
    ))
}

/*
 * circle_contained		-		is circle1 contained by circle2?
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn circle_contained(fcinfo: FunctionCallInfo) -> Datum {
    let circle1: *mut CIRCLE = PG_GETARG_CIRCLE_P(fcinfo, 0);
    let circle2: *mut CIRCLE = PG_GETARG_CIRCLE_P(fcinfo, 1);

    BoolGetDatum(FPle(
        point_dt(
            &raw mut (*circle1).center,
            &raw mut (*circle2).center,
            null_mut(),
        ),
        float8_mi((*circle2).radius, (*circle1).radius),
    ))
}

/*
 * circle_contain	-		does circle1 contain circle2?
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn circle_contain(fcinfo: FunctionCallInfo) -> Datum {
    let circle1: *mut CIRCLE = PG_GETARG_CIRCLE_P(fcinfo, 0);
    let circle2: *mut CIRCLE = PG_GETARG_CIRCLE_P(fcinfo, 1);

    BoolGetDatum(FPle(
        point_dt(
            &raw mut (*circle1).center,
            &raw mut (*circle2).center,
            null_mut(),
        ),
        float8_mi((*circle1).radius, (*circle2).radius),
    ))
}

/*
 * circle_below		-		is circle1 strictly below circle2?
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn circle_below(fcinfo: FunctionCallInfo) -> Datum {
    let circle1: *mut CIRCLE = PG_GETARG_CIRCLE_P(fcinfo, 0);
    let circle2: *mut CIRCLE = PG_GETARG_CIRCLE_P(fcinfo, 1);

    BoolGetDatum(FPlt(
        float8_pl((*circle1).center.y, (*circle1).radius),
        float8_mi((*circle2).center.y, (*circle2).radius),
    ))
}

/*
 * circle_above	-		is circle1 strictly above circle2?
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn circle_above(fcinfo: FunctionCallInfo) -> Datum {
    let circle1: *mut CIRCLE = PG_GETARG_CIRCLE_P(fcinfo, 0);
    let circle2: *mut CIRCLE = PG_GETARG_CIRCLE_P(fcinfo, 1);

    BoolGetDatum(FPgt(
        float8_mi((*circle1).center.y, (*circle1).radius),
        float8_pl((*circle2).center.y, (*circle2).radius),
    ))
}

/*
 * circle_overbelow -		is the upper edge of circle1 at or below
 *								the upper edge of circle2?
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn circle_overbelow(fcinfo: FunctionCallInfo) -> Datum {
    let circle1: *mut CIRCLE = PG_GETARG_CIRCLE_P(fcinfo, 0);
    let circle2: *mut CIRCLE = PG_GETARG_CIRCLE_P(fcinfo, 1);

    BoolGetDatum(FPle(
        float8_pl((*circle1).center.y, (*circle1).radius),
        float8_pl((*circle2).center.y, (*circle2).radius),
    ))
}

/*
 * circle_overabove	-	is the lower edge of circle1 at or above
 *								the lower edge of circle2?
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn circle_overabove(fcinfo: FunctionCallInfo) -> Datum {
    let circle1: *mut CIRCLE = PG_GETARG_CIRCLE_P(fcinfo, 0);
    let circle2: *mut CIRCLE = PG_GETARG_CIRCLE_P(fcinfo, 1);

    BoolGetDatum(FPge(
        float8_mi((*circle1).center.y, (*circle1).radius),
        float8_mi((*circle2).center.y, (*circle2).radius),
    ))
}

/*
 * circle_relop	-		is area(circle1) relop area(circle2), within
 *								our accuracy constraint?
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn circle_eq(fcinfo: FunctionCallInfo) -> Datum {
    let circle1: *mut CIRCLE = PG_GETARG_CIRCLE_P(fcinfo, 0);
    let circle2: *mut CIRCLE = PG_GETARG_CIRCLE_P(fcinfo, 1);

    BoolGetDatum(FPeq(circle_ar(circle1), circle_ar(circle2)))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn circle_ne(fcinfo: FunctionCallInfo) -> Datum {
    let circle1: *mut CIRCLE = PG_GETARG_CIRCLE_P(fcinfo, 0);
    let circle2: *mut CIRCLE = PG_GETARG_CIRCLE_P(fcinfo, 1);

    BoolGetDatum(FPne(circle_ar(circle1), circle_ar(circle2)))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn circle_lt(fcinfo: FunctionCallInfo) -> Datum {
    let circle1: *mut CIRCLE = PG_GETARG_CIRCLE_P(fcinfo, 0);
    let circle2: *mut CIRCLE = PG_GETARG_CIRCLE_P(fcinfo, 1);

    BoolGetDatum(FPlt(circle_ar(circle1), circle_ar(circle2)))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn circle_gt(fcinfo: FunctionCallInfo) -> Datum {
    let circle1: *mut CIRCLE = PG_GETARG_CIRCLE_P(fcinfo, 0);
    let circle2: *mut CIRCLE = PG_GETARG_CIRCLE_P(fcinfo, 1);

    BoolGetDatum(FPgt(circle_ar(circle1), circle_ar(circle2)))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn circle_le(fcinfo: FunctionCallInfo) -> Datum {
    let circle1: *mut CIRCLE = PG_GETARG_CIRCLE_P(fcinfo, 0);
    let circle2: *mut CIRCLE = PG_GETARG_CIRCLE_P(fcinfo, 1);

    BoolGetDatum(FPle(circle_ar(circle1), circle_ar(circle2)))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn circle_ge(fcinfo: FunctionCallInfo) -> Datum {
    let circle1: *mut CIRCLE = PG_GETARG_CIRCLE_P(fcinfo, 0);
    let circle2: *mut CIRCLE = PG_GETARG_CIRCLE_P(fcinfo, 1);

    BoolGetDatum(FPge(circle_ar(circle1), circle_ar(circle2)))
}

/*----------------------------------------------------------
 *	"Arithmetic" operators on circles.
 *---------------------------------------------------------*/

/*
 * circle_add_pt()
 * Translation operator.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn circle_add_pt(fcinfo: FunctionCallInfo) -> Datum {
    let circle: *mut CIRCLE = PG_GETARG_CIRCLE_P(fcinfo, 0);
    let point: *mut Point = PG_GETARG_POINT_P(fcinfo, 1);
    let result: *mut CIRCLE;

    result = palloc_object::<CIRCLE>();

    point_add_point(
        &raw mut (*result).center,
        &raw mut (*circle).center,
        point,
        null_mut(),
    );
    (*result).radius = (*circle).radius;

    CirclePGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn circle_sub_pt(fcinfo: FunctionCallInfo) -> Datum {
    let circle: *mut CIRCLE = PG_GETARG_CIRCLE_P(fcinfo, 0);
    let point: *mut Point = PG_GETARG_POINT_P(fcinfo, 1);
    let result: *mut CIRCLE;

    result = palloc_object::<CIRCLE>();

    point_sub_point(&raw mut (*result).center, &raw mut (*circle).center, point);
    (*result).radius = (*circle).radius;

    CirclePGetDatum(result)
}

/*
 * circle_mul_pt()
 * Rotation and scaling operators.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn circle_mul_pt(fcinfo: FunctionCallInfo) -> Datum {
    let circle: *mut CIRCLE = PG_GETARG_CIRCLE_P(fcinfo, 0);
    let point: *mut Point = PG_GETARG_POINT_P(fcinfo, 1);
    let result: *mut CIRCLE;

    result = palloc_object::<CIRCLE>();

    point_mul_point(&raw mut (*result).center, &raw mut (*circle).center, point);
    (*result).radius = float8_mul((*circle).radius, hypot((*point).x, (*point).y));

    CirclePGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn circle_div_pt(fcinfo: FunctionCallInfo) -> Datum {
    let circle: *mut CIRCLE = PG_GETARG_CIRCLE_P(fcinfo, 0);
    let point: *mut Point = PG_GETARG_POINT_P(fcinfo, 1);
    let result: *mut CIRCLE;

    result = palloc_object::<CIRCLE>();

    point_div_point(&raw mut (*result).center, &raw mut (*circle).center, point);
    (*result).radius = float8_div((*circle).radius, hypot((*point).x, (*point).y));

    CirclePGetDatum(result)
}

/*
 * circle_area		-		returns the area of the circle.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn circle_area(fcinfo: FunctionCallInfo) -> Datum {
    let circle: *mut CIRCLE = PG_GETARG_CIRCLE_P(fcinfo, 0);

    Float8GetDatum(circle_ar(circle))
}

/*
 * circle_diameter -		returns the diameter of the circle.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn circle_diameter(fcinfo: FunctionCallInfo) -> Datum {
    let circle: *mut CIRCLE = PG_GETARG_CIRCLE_P(fcinfo, 0);

    Float8GetDatum(float8_mul((*circle).radius, 2.0))
}

/*
 * circle_radius	-		returns the radius of the circle.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn circle_radius(fcinfo: FunctionCallInfo) -> Datum {
    let circle: *mut CIRCLE = PG_GETARG_CIRCLE_P(fcinfo, 0);

    Float8GetDatum((*circle).radius)
}

/*
 * circle_distance -		returns the distance between
 *								  two circles.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn circle_distance(fcinfo: FunctionCallInfo) -> Datum {
    let circle1: *mut CIRCLE = PG_GETARG_CIRCLE_P(fcinfo, 0);
    let circle2: *mut CIRCLE = PG_GETARG_CIRCLE_P(fcinfo, 1);
    let mut result: float8;

    result = float8_mi(
        point_dt(
            &raw mut (*circle1).center,
            &raw mut (*circle2).center,
            null_mut(),
        ),
        float8_pl((*circle1).radius, (*circle2).radius),
    );
    if result < 0.0 {
        result = 0.0;
    }

    Float8GetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn circle_contain_pt(fcinfo: FunctionCallInfo) -> Datum {
    let circle: *mut CIRCLE = PG_GETARG_CIRCLE_P(fcinfo, 0);
    let point: *mut Point = PG_GETARG_POINT_P(fcinfo, 1);
    let d: float8;

    d = point_dt(&raw mut (*circle).center, point, null_mut());
    BoolGetDatum(d <= (*circle).radius)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pt_contained_circle(fcinfo: FunctionCallInfo) -> Datum {
    let point: *mut Point = PG_GETARG_POINT_P(fcinfo, 0);
    let circle: *mut CIRCLE = PG_GETARG_CIRCLE_P(fcinfo, 1);
    let d: float8;

    d = point_dt(&raw mut (*circle).center, point, null_mut());
    BoolGetDatum(d <= (*circle).radius)
}

/*
 * dist_pc -		returns the distance between
 *						  a point and a circle.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dist_pc(fcinfo: FunctionCallInfo) -> Datum {
    let point: *mut Point = PG_GETARG_POINT_P(fcinfo, 0);
    let circle: *mut CIRCLE = PG_GETARG_CIRCLE_P(fcinfo, 1);
    let mut result: float8;

    result = float8_mi(
        point_dt(point, &raw mut (*circle).center, null_mut()),
        (*circle).radius,
    );
    if result < 0.0 {
        result = 0.0;
    }

    Float8GetDatum(result)
}

/*
 * Distance from a circle to a point
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dist_cpoint(fcinfo: FunctionCallInfo) -> Datum {
    let circle: *mut CIRCLE = PG_GETARG_CIRCLE_P(fcinfo, 0);
    let point: *mut Point = PG_GETARG_POINT_P(fcinfo, 1);
    let mut result: float8;

    result = float8_mi(
        point_dt(point, &raw mut (*circle).center, null_mut()),
        (*circle).radius,
    );
    if result < 0.0 {
        result = 0.0;
    }

    Float8GetDatum(result)
}

/*
 * circle_center	-		returns the center point of the circle.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn circle_center(fcinfo: FunctionCallInfo) -> Datum {
    let circle: *mut CIRCLE = PG_GETARG_CIRCLE_P(fcinfo, 0);
    let result: *mut Point;

    result = palloc_object::<Point>();
    (*result).x = (*circle).center.x;
    (*result).y = (*circle).center.y;

    PointPGetDatum(result)
}

/*
 * circle_ar		-		returns the area of the circle.
 */
unsafe fn circle_ar(circle: *mut CIRCLE) -> float8 {
    float8_mul(float8_mul((*circle).radius, (*circle).radius), M_PI)
}

/*----------------------------------------------------------
 *	Conversion operators.
 *---------------------------------------------------------*/

#[unsafe(no_mangle)]
pub unsafe extern "C" fn cr_circle(fcinfo: FunctionCallInfo) -> Datum {
    let center: *mut Point = PG_GETARG_POINT_P(fcinfo, 0);
    let radius: float8 = PG_GETARG_FLOAT8(fcinfo, 1);
    let result: *mut CIRCLE;

    result = palloc_object::<CIRCLE>();

    (*result).center.x = (*center).x;
    (*result).center.y = (*center).y;
    (*result).radius = radius;

    CirclePGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn circle_box(fcinfo: FunctionCallInfo) -> Datum {
    let circle: *mut CIRCLE = PG_GETARG_CIRCLE_P(fcinfo, 0);
    let box_: *mut BOX;
    let delta: float8;

    box_ = palloc_object::<BOX>();

    /* The C's "goto fail": leaving the block with "break" is the goto. */
    'fail: {
        delta = float8_div_safe((*circle).radius, sqrt(2.0), (*fcinfo).context);
        if SOFT_ERROR_OCCURRED((*fcinfo).context) {
            break 'fail;
        }

        (*box_).high.x = float8_pl_safe((*circle).center.x, delta, (*fcinfo).context);
        if SOFT_ERROR_OCCURRED((*fcinfo).context) {
            break 'fail;
        }

        (*box_).low.x = float8_mi_safe((*circle).center.x, delta, (*fcinfo).context);
        if SOFT_ERROR_OCCURRED((*fcinfo).context) {
            break 'fail;
        }

        (*box_).high.y = float8_pl_safe((*circle).center.y, delta, (*fcinfo).context);
        if SOFT_ERROR_OCCURRED((*fcinfo).context) {
            break 'fail;
        }

        (*box_).low.y = float8_mi_safe((*circle).center.y, delta, (*fcinfo).context);
        if SOFT_ERROR_OCCURRED((*fcinfo).context) {
            break 'fail;
        }

        return BoxPGetDatum(box_);
    }

    /* fail: */
    PG_RETURN_NULL!(fcinfo);
}

/*
 * box_circle()
 * Convert a box to a circle.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn box_circle(fcinfo: FunctionCallInfo) -> Datum {
    let box_: *mut BOX = PG_GETARG_BOX_P(fcinfo, 0);
    let circle: *mut CIRCLE;
    let x: float8;
    let y: float8;

    circle = palloc_object::<CIRCLE>();

    /* The C's "goto fail", as in circle_box(). */
    'fail: {
        x = float8_pl_safe((*box_).high.x, (*box_).low.x, (*fcinfo).context);
        if SOFT_ERROR_OCCURRED((*fcinfo).context) {
            break 'fail;
        }

        (*circle).center.x = float8_div_safe(x, 2.0, (*fcinfo).context);
        if SOFT_ERROR_OCCURRED((*fcinfo).context) {
            break 'fail;
        }

        y = float8_pl_safe((*box_).high.y, (*box_).low.y, (*fcinfo).context);
        if SOFT_ERROR_OCCURRED((*fcinfo).context) {
            break 'fail;
        }

        (*circle).center.y = float8_div_safe(y, 2.0, (*fcinfo).context);
        if SOFT_ERROR_OCCURRED((*fcinfo).context) {
            break 'fail;
        }

        (*circle).radius = point_dt(
            &raw mut (*circle).center,
            &raw mut (*box_).high,
            (*fcinfo).context,
        );

        if SOFT_ERROR_OCCURRED((*fcinfo).context) {
            break 'fail;
        }

        return CirclePGetDatum(circle);
    }

    /* fail: */
    PG_RETURN_NULL!(fcinfo);
}

unsafe fn circle_poly_internal(
    npts: int32,
    circle: *const CIRCLE,
    fcinfo: FunctionCallInfo,
) -> *mut POLYGON {
    pg_func!(circle_poly_internal);
    let poly: *mut POLYGON;
    let base_size: c_int;
    let size: c_int;
    let mut i: c_int;
    let mut angle: float8;
    let anglestep: float8;
    /* Not in the C: pp[i] is poly->p[i]. */
    let pp: *mut Point;

    if FPzero((*circle).radius) {
        ereturn!(
            (*fcinfo).context,
            null_mut(),
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("cannot convert circle with radius zero to polygon")
        );
    }

    if npts < 2 {
        ereturn!(
            (*fcinfo).context,
            null_mut(),
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("must request at least 2 points")
        );
    }

    /*
     * sizeof(poly->p[0]) is sizeof(Point); the product is computed in
     * size_t and truncated to int on assignment, the sum likewise.
     */
    base_size = size_of::<Point>().wrapping_mul(npts as usize) as c_int;
    size = offset_of!(POLYGON, p).wrapping_add(base_size as usize) as c_int;

    /* Check for integer overflow */
    if (base_size / npts) as usize != size_of::<Point>() || size <= base_size {
        ereturn!(
            (*fcinfo).context,
            null_mut(),
            errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
            errmsg!("too many points requested")
        );
    }

    poly = palloc0(size as Size) as *mut POLYGON; /* zero any holes */
    pp = (&raw mut (*poly).p).cast::<Point>();
    SET_VARSIZE(poly, size as Size);
    (*poly).npts = npts;

    anglestep = float8_div(2.0 * M_PI, npts as float8);

    i = 0;
    while i < npts {
        let mut temp: float8;

        angle = float8_mul_safe(anglestep, i as float8, (*fcinfo).context);
        if SOFT_ERROR_OCCURRED((*fcinfo).context) {
            return null_mut();
        }

        temp = float8_mul_safe((*circle).radius, cos(angle), (*fcinfo).context);
        if SOFT_ERROR_OCCURRED((*fcinfo).context) {
            return null_mut();
        }

        (*pp.offset(i as isize)).x = float8_mi_safe((*circle).center.x, temp, (*fcinfo).context);
        if SOFT_ERROR_OCCURRED((*fcinfo).context) {
            return null_mut();
        }

        temp = float8_mul_safe((*circle).radius, sin(angle), (*fcinfo).context);
        if SOFT_ERROR_OCCURRED((*fcinfo).context) {
            return null_mut();
        }

        (*pp.offset(i as isize)).y = float8_pl_safe((*circle).center.y, temp, (*fcinfo).context);
        if SOFT_ERROR_OCCURRED((*fcinfo).context) {
            return null_mut();
        }
        i += 1;
    }

    make_bound_box(poly);

    poly
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn circle_poly(fcinfo: FunctionCallInfo) -> Datum {
    let npts: int32 = PG_GETARG_INT32(fcinfo, 0);
    let circle: *mut CIRCLE = PG_GETARG_CIRCLE_P(fcinfo, 1);

    PolygonPGetDatum(circle_poly_internal(npts, circle, fcinfo))
}

/* convert circle to 12-vertex polygon */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn circle_to_poly(fcinfo: FunctionCallInfo) -> Datum {
    let npts: int32 = 12;
    let circle: *mut CIRCLE = PG_GETARG_CIRCLE_P(fcinfo, 0);

    PolygonPGetDatum(circle_poly_internal(npts, circle, fcinfo))
}

/*
 * Convert polygon to circle
 *
 * The result must be preallocated.
 *
 * XXX This algorithm should use weighted means of line segments
 *	rather than straight average values of points - tgl 97/01/21.
 */
unsafe fn poly_to_circle(result: *mut CIRCLE, poly: *mut POLYGON, escontext: *mut Node) {
    let mut i: c_int;
    let mut x: float8;
    /* Not in the C: pp[i] is poly->p[i]. */
    let pp: *mut Point = (&raw mut (*poly).p).cast::<Point>();

    Assert!((*poly).npts > 0);

    /* = 0, an int converted to double */
    (*result).center.x = 0.0;
    (*result).center.y = 0.0;
    (*result).radius = 0.0;

    i = 0;
    while i < (*poly).npts {
        point_add_point(
            &raw mut (*result).center,
            &raw mut (*result).center,
            pp.offset(i as isize),
            escontext,
        );
        if SOFT_ERROR_OCCURRED(escontext) {
            return;
        }
        i += 1;
    }

    (*result).center.x = float8_div_safe((*result).center.x, (*poly).npts as float8, escontext);
    if SOFT_ERROR_OCCURRED(escontext) {
        return;
    }

    (*result).center.y = float8_div_safe((*result).center.y, (*poly).npts as float8, escontext);
    if SOFT_ERROR_OCCURRED(escontext) {
        return;
    }

    i = 0;
    while i < (*poly).npts {
        x = point_dt(pp.offset(i as isize), &raw mut (*result).center, escontext);
        if SOFT_ERROR_OCCURRED(escontext) {
            return;
        }

        (*result).radius = float8_pl_safe((*result).radius, x, escontext);
        if SOFT_ERROR_OCCURRED(escontext) {
            return;
        }
        i += 1;
    }

    (*result).radius = float8_div_safe((*result).radius, (*poly).npts as float8, escontext);
    #[allow(clippy::needless_return)]
    if SOFT_ERROR_OCCURRED(escontext) {
        return;
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn poly_circle(fcinfo: FunctionCallInfo) -> Datum {
    let poly: *mut POLYGON = PG_GETARG_POLYGON_P(fcinfo, 0);
    let result: *mut CIRCLE;

    result = palloc_object::<CIRCLE>();

    poly_to_circle(result, poly, (*fcinfo).context);
    if SOFT_ERROR_OCCURRED((*fcinfo).context) {
        PG_RETURN_NULL!(fcinfo);
    }

    CirclePGetDatum(result)
}

/***********************************************************************
 **
 **		Private routines for multiple types.
 **
 ***********************************************************************/

/*
 *	Test to see if the point is inside the polygon, returns 1/0, or 2 if
 *	the point is on the polygon.
 *	Code adapted but not copied from integer-based routines in WN: A
 *	Server for the HTTP
 *	version 1.15.1, file wn/image.c
 *	http://hopf.math.northwestern.edu/index.html
 *	Description of algorithm:  http://www.linuxjournal.com/article/2197
 *							   http://www.linuxjournal.com/article/2029
 */

/* #define POINT_ON_POLYGON INT_MAX */
const POINT_ON_POLYGON: c_int = INT_MAX;

unsafe fn point_inside(p: *mut Point, npts: c_int, plist: *mut Point) -> c_int {
    let x0: float8;
    let y0: float8;
    let mut prev_x: float8;
    let mut prev_y: float8;
    /* "int i = 0;" in the C: the loop assigns it before any read. */
    let mut i: c_int;
    let mut x: float8;
    let mut y: float8;
    let mut cross: c_int;
    let mut total_cross: c_int = 0;

    Assert!(npts > 0);

    /* compute first polygon point relative to single point */
    x0 = float8_mi((*plist.offset(0)).x, (*p).x);
    y0 = float8_mi((*plist.offset(0)).y, (*p).y);

    prev_x = x0;
    prev_y = y0;
    /* loop over polygon points and aggregate total_cross */
    i = 1;
    while i < npts {
        /* compute next polygon point relative to single point */
        x = float8_mi((*plist.offset(i as isize)).x, (*p).x);
        y = float8_mi((*plist.offset(i as isize)).y, (*p).y);

        /* compute previous to current point crossing */
        cross = lseg_crossing(x, y, prev_x, prev_y);
        if cross == POINT_ON_POLYGON {
            return 2;
        }
        total_cross = total_cross.wrapping_add(cross);

        prev_x = x;
        prev_y = y;
        i += 1;
    }

    /* now do the first point */
    cross = lseg_crossing(x0, y0, prev_x, prev_y);
    if cross == POINT_ON_POLYGON {
        return 2;
    }
    total_cross = total_cross.wrapping_add(cross);

    if total_cross != 0 {
        return 1;
    }
    0
}

/*
 * lseg_crossing()
 * Returns +/-2 if line segment crosses the positive X-axis in a +/- direction.
 * Returns +/-1 if one point is on the positive X-axis.
 * Returns 0 if both points are on the positive X-axis, or there is no crossing.
 * Returns POINT_ON_POLYGON if the segment contains (0,0).
 * Wow, that is one confusing API, but it is used above, and when summed,
 * can tell is if a point is in a polygon.
 */

unsafe fn lseg_crossing(x: float8, y: float8, prev_x: float8, prev_y: float8) -> c_int {
    let z: float8;
    let y_sign: c_int;

    if FPzero(y) {
        /* y == 0, on X axis */
        if FPzero(x) {
            /* (x,y) is (0,0)? */
            POINT_ON_POLYGON
        } else if FPgt(x, 0.0) {
            /* x > 0 */
            if FPzero(prev_y) {
                /* y and prev_y are zero */
                /* prev_x > 0? */
                return if FPgt(prev_x, 0.0) {
                    0
                } else {
                    POINT_ON_POLYGON
                };
            }
            if FPlt(prev_y, 0.0) { 1 } else { -1 }
        } else {
            /* x < 0, x not on positive X axis */
            if FPzero(prev_y) {
                /* prev_x < 0? */
                return if FPlt(prev_x, 0.0) {
                    0
                } else {
                    POINT_ON_POLYGON
                };
            }
            0
        }
    } else {
        /* y != 0 */
        /* compute y crossing direction from previous point */
        y_sign = if FPgt(y, 0.0) { 1 } else { -1 };

        if FPzero(prev_y) {
            /* previous point was on X axis, so new point is either off or on */
            if FPlt(prev_x, 0.0) { 0 } else { y_sign }
        } else if (y_sign < 0 && FPlt(prev_y, 0.0)) || (y_sign > 0 && FPgt(prev_y, 0.0)) {
            /* both above or below X axis */
            0 /* same sign */
        } else {
            /* y and prev_y cross X-axis */
            if FPge(x, 0.0) && FPgt(prev_x, 0.0) {
                /* both non-negative so cross positive X-axis */
                return 2 * y_sign;
            }
            if FPlt(x, 0.0) && FPle(prev_x, 0.0) {
                /* both non-positive so do not cross positive X-axis */
                return 0;
            }

            /* x and y cross axes, see URL above point_inside() */
            z = float8_mi(
                float8_mul(float8_mi(x, prev_x), y),
                float8_mul(float8_mi(y, prev_y), x),
            );
            if FPzero(z) {
                return POINT_ON_POLYGON;
            }
            if (y_sign < 0 && FPlt(z, 0.0)) || (y_sign > 0 && FPgt(z, 0.0)) {
                return 0;
            }
            2 * y_sign
        }
    }
}

unsafe fn plist_same(npts: c_int, p1: *mut Point, p2: *mut Point) -> bool {
    let mut i: c_int;
    let mut ii: c_int;
    let mut j: c_int;

    /* find match for first point */
    i = 0;
    while i < npts {
        if point_eq_point(p2.offset(i as isize), p1.offset(0)) {
            /* match found? then look forward through remaining points */
            ii = 1;
            j = i + 1;
            while ii < npts {
                if j >= npts {
                    j = 0;
                }
                if !point_eq_point(p2.offset(j as isize), p1.offset(ii as isize)) {
                    break;
                }
                ii += 1;
                j += 1;
            }
            if ii == npts {
                return true;
            }

            /* match not found forwards? then look backwards */
            ii = 1;
            j = i - 1;
            while ii < npts {
                if j < 0 {
                    j = npts - 1;
                }
                if !point_eq_point(p2.offset(j as isize), p1.offset(ii as isize)) {
                    break;
                }
                ii += 1;
                j -= 1;
            }
            if ii == npts {
                return true;
            }
        }
        i += 1;
    }

    false
}
