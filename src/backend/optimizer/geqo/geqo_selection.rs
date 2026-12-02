/*-------------------------------------------------------------------------
 *
 * geqo_selection.rs
 *	  linear selection scheme for the genetic query optimizer
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * src/backend/optimizer/geqo/geqo_selection.rs
 *
 * Ported from geqo_selection.c.
 *
 *-------------------------------------------------------------------------
 */

/*
 * contributed by:
 * =*=*=*=*=*=*=*=*=*=*=*=*=*=*=*=*=*=*=*=*=*=*=*=*=*=*=*=*=*=*=*=*=*=*=
 * *  Martin Utesch				 * Institute of Automatic Control	   *
 * =							 = University of Mining and Technology =
 * *  utesch@aut.tu-freiberg.de  * Freiberg, Germany				   *
 * =*=*=*=*=*=*=*=*=*=*=*=*=*=*=*=*=*=*=*=*=*=*=*=*=*=*=*=*=*=*=*=*=*=*=
 */

/* this is adopted from D. Whitley's Genitor algorithm */

/*************************************************************/
/*															 */
/*	Copyright (c) 1990										 */
/*	Darrell L. Whitley										 */
/*	Computer Science Department								 */
/*	Colorado State University								 */
/*															 */
/*	Permission is hereby granted to copy all or any part of  */
/*	this program for free distribution.   The author's name  */
/*	and this copyright notice must be included in any copy.  */
/*															 */
/*************************************************************/

use core::ffi::{c_double, c_int};

use pg_sys::libc::sqrt;
use pg_sys::*;

pg_check_decl!(geqo_selection(_, _, _, _, _));

/*
 * geqo_selection
 *	 according to bias described by input parameters,
 *	 first and second genes are selected from the pool
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn geqo_selection(
    root: *mut PlannerInfo,
    momma: *mut Chromosome,
    daddy: *mut Chromosome,
    pool: *mut Pool,
    bias: c_double,
) {
    let first: c_int;
    let mut second: c_int;

    first = linear_rand(root, (*pool).size, bias);
    second = linear_rand(root, (*pool).size, bias);

    /*
     * Ensure we have selected different genes, except if pool size is only
     * one, when we can't.
     */
    if (*pool).size > 1 {
        while first == second {
            second = linear_rand(root, (*pool).size, bias);
        }
    }

    geqo_copy(
        root,
        momma,
        (*pool).data.offset(first as isize),
        (*pool).string_length,
    );
    geqo_copy(
        root,
        daddy,
        (*pool).data.offset(second as isize),
        (*pool).string_length,
    );
}

/*
 * linear_rand
 *	  generates random integer between 0 and input max number
 *	  using input linear bias
 *
 *	  bias is y-intercept of linear distribution
 *
 *	  probability distribution function is: f(x) = bias - 2(bias - 1)x
 *			 bias = (prob of first rule) / (prob of middle rule)
 */
unsafe fn linear_rand(root: *mut PlannerInfo, pool_size: c_int, bias: c_double) -> c_int {
    let mut index: c_double; /* index between 0 and pool_size */
    let max: c_double = pool_size as c_double;

    /*
     * geqo_rand() is not supposed to return 1.0, but if it does then we will
     * get exactly max from this equation, whereas we need 0 <= index < max.
     * Also it seems possible that roundoff error might deliver values
     * slightly outside the range; in particular avoid passing a value
     * slightly less than 0 to sqrt().  If we get a bad value just try again.
     */
    loop {
        let mut sqrtval: c_double;

        sqrtval = (bias * bias) - 4.0 * (bias - 1.0) * geqo_rand(root);
        if sqrtval > 0.0 {
            sqrtval = sqrt(sqrtval);
        }
        index = max * (bias - sqrtval) / 2.0 / (bias - 1.0);
        if !(index < 0.0 || index >= max) {
            break;
        }
    }

    /* 0 <= index < max, an int, by the loop above */
    index as c_int
}
