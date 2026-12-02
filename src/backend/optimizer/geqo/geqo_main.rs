/*------------------------------------------------------------------------
 *
 * geqo_main.rs
 *	  solution to the query optimization problem
 *	  by means of a Genetic Algorithm (GA)
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * src/backend/optimizer/geqo/geqo_main.rs
 *
 * Ported from geqo_main.c.
 *
 * Port notes.
 *
 * The recombination mechanism is chosen by a #define in optimizer/geqo.h,
 * which defines ERX; the code for ERX is ported as plain code.  The
 * branches for PMX, CX, PX, OX1 and OX2 are kept as comments: enabling any
 * of them means editing geqo.h, which no build does and the Rust side cannot
 * see, and the functions they call (pmx, cx, px, ox1, ox2, geqo_mutation in
 * the geqo_*.c files) are not compiled in the C either.  The code under
 * GEQO_DEBUG (which geqo.h leaves commented out) is under
 * #[cfg(GEQO_DEBUG)] (RULES.md section 8).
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

use core::ffi::{c_double, c_int, c_void};
use core::ptr::null_mut;

use pg_sys::libc::{ceil, pow};
use pg_sys::*;

pg_check_decl!(geqo(_, _, _));

/*
 * optimizer/geqo_misc.h declares the print functions only under GEQO_DEBUG,
 * so the bindings do not have them.
 */
#[cfg(GEQO_DEBUG)]
unsafe extern "C" {
    fn print_pool(fp: *mut FILE, pool: *mut Pool, start: c_int, stop: c_int);
    fn print_gen(fp: *mut FILE, pool: *mut Pool, generation: c_int);
}

/*
 * Configuration options
 */
#[unsafe(no_mangle)]
pub static mut Geqo_effort: c_int = 0;
#[unsafe(no_mangle)]
pub static mut Geqo_pool_size: c_int = 0;
#[unsafe(no_mangle)]
pub static mut Geqo_generations: c_int = 0;
#[unsafe(no_mangle)]
pub static mut Geqo_selection_bias: c_double = 0.0;
#[unsafe(no_mangle)]
pub static mut Geqo_seed: c_double = 0.0;

/* GEQO is treated as an in-core planner extension */
#[unsafe(no_mangle)]
pub static mut Geqo_planner_extension_id: c_int = -1;

/* the variables have the types optimizer/geqo.h declares for them */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut c_int; 2] = [&raw mut pg_sys::Geqo_effort, &raw mut Geqo_effort];
        let _: [*mut c_int; 2] = [&raw mut pg_sys::Geqo_pool_size, &raw mut Geqo_pool_size];
        let _: [*mut c_int; 2] = [&raw mut pg_sys::Geqo_generations, &raw mut Geqo_generations];
        let _: [*mut c_double; 2] = [
            &raw mut pg_sys::Geqo_selection_bias,
            &raw mut Geqo_selection_bias,
        ];
        let _: [*mut c_double; 2] = [&raw mut pg_sys::Geqo_seed, &raw mut Geqo_seed];
        let _: [*mut c_int; 2] = [
            &raw mut pg_sys::Geqo_planner_extension_id,
            &raw mut Geqo_planner_extension_id,
        ];
    }
};

/* complain if no recombination mechanism is #define'd */
/*
 * #if !defined(ERX) && \
 *	!defined(PMX) && \
 *	!defined(CX)  && \
 *	!defined(PX)  && \
 *	!defined(OX1) && \
 *	!defined(OX2)
 * #error "must choose one GEQO recombination mechanism in geqo.h"
 * #endif
 */

/*
 * geqo
 *	  solution of the query optimization problem
 *	  similar to a constrained Traveling Salesman Problem (TSP)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn geqo(
    root: *mut PlannerInfo,
    number_of_rels: c_int,
    initial_rels: *mut List,
) -> *mut RelOptInfo {
    pg_func!(geqo);
    /* uninitialized in the C */
    let mut private: GeqoPrivateData = core::mem::zeroed();
    let mut generation: c_int;
    let momma: *mut Chromosome;
    let daddy: *mut Chromosome;
    let mut kid: *mut Chromosome;
    let pool: *mut Pool;
    let pool_size: c_int;
    let number_generations: c_int;

    #[cfg(GEQO_DEBUG)]
    let status_interval: c_int;
    let best_tour: *mut Gene;
    let best_rel: *mut RelOptInfo;

    /* #if defined(ERX) */
    let edge_table: *mut Edge; /* list of edges */
    let mut edge_failures: c_int = 0;
    /* #endif */
    /*
     * #if defined(CX) || defined(PX) || defined(OX1) || defined(OX2)
     *	City	   *city_table;		/* list of cities */
     * #endif
     * #if defined(CX)
     *	int			cycle_diffs = 0;
     *	int			mutations = 0;
     * #endif
     */

    if Geqo_planner_extension_id < 0 {
        Geqo_planner_extension_id = GetPlannerExtensionId(c"geqo".as_ptr());
    }

    /* set up private information */
    SetPlannerInfoExtensionState(
        root,
        Geqo_planner_extension_id,
        &raw mut private as *mut c_void,
    );
    /*
     * private.initial_rels = initial_rels, written through a pointer: what
     * reads it is the callees, through the pointer stored just above
     */
    #[allow(clippy::deref_addrof)]
    {
        (*(&raw mut private)).initial_rels = initial_rels;
    }

    /* inform core planner that we may replan */
    (*root).assumeReplanning = true;

    /* initialize private number generator */
    geqo_set_seed(root, Geqo_seed);

    /* set GA parameters */
    pool_size = gimme_pool_size(number_of_rels);
    number_generations = gimme_number_generations(pool_size);
    #[cfg(GEQO_DEBUG)]
    {
        status_interval = 10;
    }

    /* allocate genetic pool memory */
    pool = alloc_pool(root, pool_size, number_of_rels);

    /* random initialization of the pool */
    random_init_pool(root, pool);

    /* sort the pool according to cheapest path as fitness */
    sort_pool(root, pool); /* we have to do it only one time, since all
     * kids replace the worst individuals in
     * future (-> geqo_pool.c:spread_chromo ) */

    #[cfg(GEQO_DEBUG)]
    {
        elog!(
            DEBUG1,
            "GEQO selected %d pool entries, best %.2f<%d>, worst %.2f<%d>",
            pool_size,
            (*(*pool).data.offset(0)).worth.cost,
            (*(*pool).data.offset(0)).worth.disabled_nodes,
            (*(*pool).data.offset((pool_size - 1) as isize)).worth.cost,
            (*(*pool).data.offset((pool_size - 1) as isize))
                .worth
                .disabled_nodes
        );
    }

    /* allocate chromosome momma and daddy memory */
    momma = alloc_chromo(root, (*pool).string_length);
    daddy = alloc_chromo(root, (*pool).string_length);

    /* #if defined (ERX) */
    #[cfg(GEQO_DEBUG)]
    {
        elog!(DEBUG2, "using edge recombination crossover [ERX]");
    }
    /* allocate edge table memory */
    edge_table = alloc_edge_table(root, (*pool).string_length);
    /*
     * #elif defined(PMX)
     * #ifdef GEQO_DEBUG
     *	elog(DEBUG2, "using partially matched crossover [PMX]");
     * #endif
     * /* allocate chromosome kid memory */
     *	kid = alloc_chromo(root, pool->string_length);
     * #elif defined(CX)
     * #ifdef GEQO_DEBUG
     *	elog(DEBUG2, "using cycle crossover [CX]");
     * #endif
     * /* allocate city table memory */
     *	kid = alloc_chromo(root, pool->string_length);
     *	city_table = alloc_city_table(root, pool->string_length);
     * #elif defined(PX)
     * #ifdef GEQO_DEBUG
     *	elog(DEBUG2, "using position crossover [PX]");
     * #endif
     * /* allocate city table memory */
     *	kid = alloc_chromo(root, pool->string_length);
     *	city_table = alloc_city_table(root, pool->string_length);
     * #elif defined(OX1)
     * #ifdef GEQO_DEBUG
     *	elog(DEBUG2, "using order crossover [OX1]");
     * #endif
     * /* allocate city table memory */
     *	kid = alloc_chromo(root, pool->string_length);
     *	city_table = alloc_city_table(root, pool->string_length);
     * #elif defined(OX2)
     * #ifdef GEQO_DEBUG
     *	elog(DEBUG2, "using order crossover [OX2]");
     * #endif
     * /* allocate city table memory */
     *	kid = alloc_chromo(root, pool->string_length);
     *	city_table = alloc_city_table(root, pool->string_length);
     * #endif
     */

    /* my pain main part: */
    /* iterative optimization */

    generation = 0;
    while generation < number_generations {
        /* SELECTION: using linear bias function */
        geqo_selection(root, momma, daddy, pool, Geqo_selection_bias);

        /* #if defined (ERX) */
        /* EDGE RECOMBINATION CROSSOVER */
        gimme_edge_table(
            root,
            (*momma).string,
            (*daddy).string,
            (*pool).string_length,
            edge_table,
        );

        kid = momma;

        /* are there any edge failures ? */
        edge_failures += gimme_tour(root, edge_table, (*kid).string, (*pool).string_length);
        /*
         * #elif defined(PMX)
         *		/* PARTIALLY MATCHED CROSSOVER */
         *		pmx(root, momma->string, daddy->string, kid->string, pool->string_length);
         * #elif defined(CX)
         *		/* CYCLE CROSSOVER */
         *		cycle_diffs = cx(root, momma->string, daddy->string, kid->string, pool->string_length, city_table);
         *		/* mutate the child */
         *		if (cycle_diffs == 0)
         *		{
         *			mutations++;
         *			geqo_mutation(root, kid->string, pool->string_length);
         *		}
         * #elif defined(PX)
         *		/* POSITION CROSSOVER */
         *		px(root, momma->string, daddy->string, kid->string, pool->string_length, city_table);
         * #elif defined(OX1)
         *		/* ORDER CROSSOVER */
         *		ox1(root, momma->string, daddy->string, kid->string, pool->string_length, city_table);
         * #elif defined(OX2)
         *		/* ORDER CROSSOVER */
         *		ox2(root, momma->string, daddy->string, kid->string, pool->string_length, city_table);
         * #endif
         */

        /* EVALUATE FITNESS */
        (*kid).worth = geqo_eval(root, (*kid).string, (*pool).string_length);

        /* push the kid into the wilderness of life according to its worth */
        spread_chromo(root, kid, pool);

        #[cfg(GEQO_DEBUG)]
        {
            if status_interval != 0 && (generation % status_interval) == 0 {
                print_gen(pg_sys::libc::stdout, pool, generation);
            }
        }
        generation += 1;
    }

    /* #if defined(ERX) */
    #[cfg(GEQO_DEBUG)]
    {
        if edge_failures != 0 {
            elog!(
                LOG,
                "[GEQO] failures: %d, average: %d",
                edge_failures,
                number_generations / edge_failures
            );
        } else {
            elog!(LOG, "[GEQO] no edge failures detected");
        }
    }
    #[cfg(not(GEQO_DEBUG))]
    {
        /* suppress variable-set-but-not-used warnings from some compilers */
        let _ = edge_failures;
    }
    /* #endif */

    /*
     * #if defined(CX) && defined(GEQO_DEBUG)
     *	if (mutations != 0)
     *		elog(LOG, "[GEQO] mutations: %d, generations: %d",
     *			 mutations, number_generations);
     *	else
     *		elog(LOG, "[GEQO] no mutations processed");
     * #endif
     */

    #[cfg(GEQO_DEBUG)]
    {
        print_pool(pg_sys::libc::stdout, pool, 0, pool_size - 1);
    }

    #[cfg(GEQO_DEBUG)]
    {
        elog!(
            DEBUG1,
            "GEQO best is %.2f<%d> after %d generations",
            (*(*pool).data.offset(0)).worth.cost,
            (*(*pool).data.offset(0)).worth.disabled_nodes,
            number_generations
        );
    }

    /*
     * got the cheapest query tree processed by geqo; first element of the
     * population indicates the best query tree
     */
    best_tour = (*(*pool).data.offset(0)).string;

    best_rel = gimme_tree(root, best_tour, (*pool).string_length);

    if best_rel.is_null() {
        elog!(ERROR, "geqo failed to make a valid plan");
    }

    /* DBG: show the query plan */
    /*
     * #ifdef NOT_USED
     *	print_plan(best_plan, root);
     * #endif
     */

    /* ... free memory stuff */
    free_chromo(root, momma);
    free_chromo(root, daddy);

    /* #if defined (ERX) */
    free_edge_table(root, edge_table);
    /*
     * #elif defined(PMX)
     *	free_chromo(root, kid);
     * #elif defined(CX)
     *	free_chromo(root, kid);
     *	free_city_table(root, city_table);
     * #elif defined(PX)
     *	free_chromo(root, kid);
     *	free_city_table(root, city_table);
     * #elif defined(OX1)
     *	free_chromo(root, kid);
     *	free_city_table(root, city_table);
     * #elif defined(OX2)
     *	free_chromo(root, kid);
     *	free_city_table(root, city_table);
     * #endif
     */

    free_pool(root, pool);

    /* ... clear root pointer to our private storage */
    SetPlannerInfoExtensionState(root, Geqo_planner_extension_id, null_mut());

    best_rel
}

/*
 * Return either configured pool size or a good default
 *
 * The default is based on query size (no. of relations) = 2^(QS+1),
 * but constrained to a range based on the effort value.
 */
unsafe fn gimme_pool_size(nr_rel: c_int) -> c_int {
    let size: c_double;
    let minsize: c_int;
    let maxsize: c_int;

    /* Legal pool size *must* be at least 2, so ignore attempt to select 1 */
    if Geqo_pool_size >= 2 {
        return Geqo_pool_size;
    }

    size = pow(2.0, nr_rel as c_double + 1.0);

    maxsize = 50 * Geqo_effort; /* 50 to 500 individuals */
    if size > maxsize as c_double {
        return maxsize;
    }

    minsize = 10 * Geqo_effort; /* 10 to 100 individuals */
    if size < minsize as c_double {
        return minsize;
    }

    /* minsize <= size <= maxsize here, so the conversion is in range */
    ceil(size) as c_int
}

/*
 * Return either configured number of generations or a good default
 *
 * The default is the same as the pool size, which allows us to be
 * sure that less-fit individuals get pushed out of the breeding
 * population before the run finishes.
 */
unsafe fn gimme_number_generations(pool_size: c_int) -> c_int {
    if Geqo_generations > 0 {
        return Geqo_generations;
    }

    pool_size
}
