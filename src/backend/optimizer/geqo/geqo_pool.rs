/*------------------------------------------------------------------------
 *
 * geqo_pool.rs
 *	  Genetic Algorithm (GA) pool stuff
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * src/backend/optimizer/geqo/geqo_pool.rs
 *
 * Ported from geqo_pool.c.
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

use core::ffi::{c_int, c_void};
use core::mem::size_of;

use pg_sys::*;

pg_check_decl!(alloc_pool(_, _, _));
pg_check_decl!(free_pool(_, _));
pg_check_decl!(random_init_pool(_, _));
pg_check_decl!(sort_pool(_, _));
pg_check_decl!(alloc_chromo(_, _));
pg_check_decl!(free_chromo(_, _));
pg_check_decl!(spread_chromo(_, _, _));

/*
 * alloc_pool
 *		allocates memory for GA pool
 */
#[allow(unused_variables)] /* root, as in the C */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn alloc_pool(
    root: *mut PlannerInfo,
    pool_size: c_int,
    string_length: c_int,
) -> *mut Pool {
    let new_pool: *mut Pool;
    let chromo: *mut Chromosome;
    let mut i: c_int;

    /* pool */
    new_pool = palloc_object::<Pool>();
    (*new_pool).size = pool_size;
    (*new_pool).string_length = string_length;

    /* all chromosome */
    (*new_pool).data = palloc_array::<Chromosome>(pool_size as Size);

    /* all gene */
    chromo = (*new_pool).data; /* vector of all chromos */
    i = 0;
    while i < pool_size {
        (*chromo.offset(i as isize)).string = palloc_array::<Gene>((string_length + 1) as Size);
        i += 1;
    }

    new_pool
}

/*
 * free_pool
 *		deallocates memory for GA pool
 */
#[allow(unused_variables)] /* root, as in the C */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn free_pool(root: *mut PlannerInfo, pool: *mut Pool) {
    let chromo: *mut Chromosome;
    let mut i: c_int;

    /* all gene */
    chromo = (*pool).data; /* vector of all chromos */
    i = 0;
    while i < (*pool).size {
        pfree((*chromo.offset(i as isize)).string as *mut c_void);
        i += 1;
    }

    /* all chromosome */
    pfree((*pool).data as *mut c_void);

    /* pool */
    pfree(pool as *mut c_void);
}

/*
 * random_init_pool
 *		initialize genetic pool
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn random_init_pool(root: *mut PlannerInfo, pool: *mut Pool) {
    pg_func!(random_init_pool);
    let chromo: *mut Chromosome = (*pool).data;
    let mut i: c_int;
    let mut bad: c_int = 0;

    /*
     * We immediately discard any invalid individuals (those for which
     * geqo_eval returns an invalid fitness), thereby not wasting pool space
     * on them.
     *
     * If we fail to make any valid individuals after 10000 tries, give up;
     * this probably means something is broken, and we shouldn't just let
     * ourselves get stuck in an infinite loop.
     */
    i = 0;
    while i < (*pool).size {
        init_tour(
            root,
            (*chromo.offset(i as isize)).string,
            (*pool).string_length,
        );
        (*(*pool).data.offset(i as isize)).worth = geqo_eval(
            root,
            (*chromo.offset(i as isize)).string,
            (*pool).string_length,
        );
        if fitness_is_valid((*(*pool).data.offset(i as isize)).worth) {
            i += 1;
        } else {
            bad += 1;
            if i == 0 && bad >= 10000 {
                elog!(ERROR, "geqo failed to make a valid plan");
            }
        }
    }

    #[cfg(GEQO_DEBUG)]
    {
        if bad > 0 {
            elog!(
                DEBUG1,
                "%d invalid tours found while selecting %d pool entries",
                bad,
                (*pool).size
            );
        }
    }
}

/*
 * sort_pool
 *	 sorts input pool according to worth, from smallest to largest
 *
 *	 maybe you have to change compare() for different ordering ...
 */
#[allow(unused_variables)] /* root, as in the C */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sort_pool(root: *mut PlannerInfo, pool: *mut Pool) {
    qsort(
        (*pool).data,
        (*pool).size as usize,
        size_of::<Chromosome>(),
        compare,
    );
}

/*
 * compare
 *	 qsort comparison function for sort_pool
 */
unsafe extern "C" fn compare(arg1: *const c_void, arg2: *const c_void) -> c_int {
    let chromo1: *const Chromosome = arg1 as *const Chromosome;
    let chromo2: *const Chromosome = arg2 as *const Chromosome;

    fitness_compare((*chromo1).worth, (*chromo2).worth)
}

/*
 * alloc_chromo
 *	  allocates a chromosome and string space
 */
#[allow(unused_variables)] /* root, as in the C */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn alloc_chromo(
    root: *mut PlannerInfo,
    string_length: c_int,
) -> *mut Chromosome {
    let chromo: *mut Chromosome;

    chromo = palloc_object::<Chromosome>();
    (*chromo).string = palloc_array::<Gene>((string_length + 1) as Size);

    chromo
}

/*
 * free_chromo
 *	  deallocates a chromosome and string space
 */
#[allow(unused_variables)] /* root, as in the C */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn free_chromo(root: *mut PlannerInfo, chromo: *mut Chromosome) {
    pfree((*chromo).string as *mut c_void);
    pfree(chromo as *mut c_void);
}

/*
 * spread_chromo
 *	 inserts a new chromosome into the pool, displacing worst gene in pool
 *	 assumes best->worst = smallest->largest
 */
#[allow(clippy::if_same_then_else)] /* two of the C's cases set index = bot */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn spread_chromo(
    root: *mut PlannerInfo,
    chromo: *mut Chromosome,
    pool: *mut Pool,
) {
    let mut top: c_int;
    let mut mid: c_int;
    let mut bot: c_int;
    let mut i: c_int;
    let mut index: c_int;
    /* uninitialized in the C */
    let mut swap_chromo: Chromosome = core::mem::zeroed();
    /* uninitialized in the C */
    let mut tmp_chromo: Chromosome = core::mem::zeroed();

    /* new chromo is so bad we can't use it */
    if fitness_compare(
        (*chromo).worth,
        (*(*pool).data.offset(((*pool).size - 1) as isize)).worth,
    ) > 0
    {
        return;
    }

    /* do a binary search to find the index of the new chromo */

    top = 0;
    mid = (*pool).size / 2;
    bot = (*pool).size - 1;
    index = -1;

    while index == -1 {
        /* these 4 cases find a new location */

        if fitness_compare((*chromo).worth, (*(*pool).data.offset(top as isize)).worth) <= 0 {
            index = top;
        } else if fitness_compare((*chromo).worth, (*(*pool).data.offset(mid as isize)).worth) == 0
        {
            index = mid;
        } else if fitness_compare((*chromo).worth, (*(*pool).data.offset(bot as isize)).worth) == 0
        {
            index = bot;
        } else if bot - top <= 1 {
            index = bot;
        }
        /*
         * these 2 cases move the search indices since a new location has not
         * yet been found.
         */
        else if fitness_compare((*chromo).worth, (*(*pool).data.offset(mid as isize)).worth) < 0 {
            bot = mid;
            mid = top + ((bot - top) / 2);
        } else {
            /* chromo is worse than pool->data[mid] */
            top = mid;
            mid = top + ((bot - top) / 2);
        }
    } /* ... while */

    /* now we have index for chromo */

    /*
     * move every gene from index on down one position to make room for chromo
     */

    /*
     * copy new gene into pool storage; always replace worst gene in pool
     */

    geqo_copy(
        root,
        (*pool).data.offset(((*pool).size - 1) as isize),
        chromo,
        (*pool).string_length,
    );

    swap_chromo.string = (*(*pool).data.offset(((*pool).size - 1) as isize)).string;
    swap_chromo.worth = (*(*pool).data.offset(((*pool).size - 1) as isize)).worth;

    i = index;
    while i < (*pool).size {
        tmp_chromo.string = (*(*pool).data.offset(i as isize)).string;
        tmp_chromo.worth = (*(*pool).data.offset(i as isize)).worth;

        (*(*pool).data.offset(i as isize)).string = swap_chromo.string;
        (*(*pool).data.offset(i as isize)).worth = swap_chromo.worth;

        swap_chromo.string = tmp_chromo.string;
        swap_chromo.worth = tmp_chromo.worth;
        i += 1;
    }
}
