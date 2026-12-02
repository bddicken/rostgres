/*------------------------------------------------------------------------
 *
 * geqo_recombination.rs
 *	 misc recombination procedures
 *
 * src/backend/optimizer/geqo/geqo_recombination.rs
 *
 * Ported from geqo_recombination.c.
 *
 * Port notes.
 *
 * alloc_city_table and free_city_table are compiled in the C only when one
 * of the recombination mechanisms CX, PX, OX1 or OX2 is #define'd in
 * optimizer/geqo.h, which defines ERX instead; the C object has neither.
 * They are kept below as a comment (port/RULES.md, section 8).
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

/* -- parts of this are adapted from D. Whitley's Genitor algorithm -- */

use core::ffi::c_int;

use pg_sys::*;

pg_check_decl!(init_tour(_, _, _));

/*
 * init_tour
 *
 *	 Randomly generates a legal "traveling salesman" tour
 *	 (i.e. where each point is visited only once.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn init_tour(root: *mut PlannerInfo, tour: *mut Gene, num_gene: c_int) {
    let mut i: c_int;
    let mut j: c_int;

    /*
     * We must fill the tour[] array with a random permutation of the numbers
     * 1 .. num_gene.  We can do that in one pass using the "inside-out"
     * variant of the Fisher-Yates shuffle algorithm.  Notionally, we append
     * each new value to the array and then swap it with a randomly-chosen
     * array element (possibly including itself, else we fail to generate
     * permutations with the last city last).  The swap step can be optimized
     * by combining it with the insertion.
     */
    if num_gene > 0 {
        *tour.offset(0) = 1 as Gene;
    }

    i = 1;
    while i < num_gene {
        j = geqo_randint(root, i, 0);
        /* i != j check avoids fetching uninitialized array element */
        if i != j {
            *tour.offset(i as isize) = *tour.offset(j as isize);
        }
        *tour.offset(j as isize) = (i + 1) as Gene;
        i += 1;
    }
}

/* city table is used in these recombination methods: */
/* #if defined(CX) || defined(PX) || defined(OX1) || defined(OX2) */

/*
 * alloc_city_table
 *
 *	 allocate memory for city table
 */
/*
 * City *
 * alloc_city_table(PlannerInfo *root, int num_gene)
 * {
 *	City	   *city_table;
 *
 *	/*
 *	 * palloc one extra location so that nodes numbered 1..n can be indexed
 *	 * directly; 0 will not be used
 *	 */
 *	city_table = palloc_array(City, num_gene + 1);
 *
 *	return city_table;
 * }
 */

/*
 * free_city_table
 *
 *	  deallocate memory of city table
 */
/*
 * void
 * free_city_table(PlannerInfo *root, City * city_table)
 * {
 *	pfree(city_table);
 * }
 */

/* #endif							/* CX || PX || OX1 || OX2 */ */
