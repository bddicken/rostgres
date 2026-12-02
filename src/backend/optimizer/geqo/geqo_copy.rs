/*------------------------------------------------------------------------
 *
 * geqo_copy.rs
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * src/backend/optimizer/geqo/geqo_copy.rs
 *
 * Ported from geqo_copy.c.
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

use core::ffi::c_int;

use pg_sys::*;

pg_check_decl!(geqo_copy(_, _, _, _));

/*
 * geqo_copy
 *
 *	 copies one gene to another
 *
 */
#[allow(unused_variables)] /* root, as in the C */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn geqo_copy(
    root: *mut PlannerInfo,
    chromo1: *mut Chromosome,
    chromo2: *mut Chromosome,
    string_length: c_int,
) {
    let mut i: c_int;

    i = 0;
    while i < string_length {
        *(*chromo1).string.offset(i as isize) = *(*chromo2).string.offset(i as isize);
        i += 1;
    }

    (*chromo1).worth = (*chromo2).worth;
}
