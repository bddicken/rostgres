/*------------------------------------------------------------------------
 *
 * geqo_erx.rs
 *	 edge recombination crossover [ER]
 *
 * src/backend/optimizer/geqo/geqo_erx.rs
 *
 * Ported from geqo_erx.c.
 *
 * Port notes.
 *
 * The whole C file is under #if defined(ERX); optimizer/geqo.h #defines ERX
 * unconditionally, so the port compiles all of it.
 *
 * Edge.edge_list is a fixed-size array of the bindings; it is indexed
 * through raw pointers (edge_list_at, edge_list_of), as port/RULES.md,
 * section 7, asks for an index the function does not bound itself.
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

/* the edge recombination algorithm is adopted from Genitor : */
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

use core::ffi::{c_float, c_int, c_void};

use pg_sys::libc::abs;
use pg_sys::*;

pg_check_decl!(alloc_edge_table(_, _));
pg_check_decl!(free_edge_table(_, _));
pg_check_decl!(gimme_edge_table(_, _, _, _, _));
pg_check_decl!(gimme_tour(_, _, _, _));

/* &edge_table[index] */
#[inline(always)]
unsafe fn edge_at(edge_table: *mut Edge, index: c_int) -> *mut Edge {
    edge_table.offset(index as isize)
}

/* &edge->edge_list[i], for an Edge in the edge table */
#[inline(always)]
unsafe fn edge_list_at(edge: *mut Edge, i: c_int) -> *mut Gene {
    (&raw mut (*edge).edge_list)
        .cast::<Gene>()
        .offset(i as isize)
}

/* edge.edge_list[i], for an Edge passed by value */
#[inline(always)]
unsafe fn edge_list_of(edge: *const Edge, i: c_int) -> Gene {
    *(&raw const (*edge).edge_list)
        .cast::<Gene>()
        .offset(i as isize)
}

/*
 * alloc_edge_table
 *
 *	 allocate memory for edge table
 *
 */
#[allow(unused_variables)] /* root, as in the C */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn alloc_edge_table(root: *mut PlannerInfo, num_gene: c_int) -> *mut Edge {
    let edge_table: *mut Edge;

    /*
     * palloc one extra location so that nodes numbered 1..n can be indexed
     * directly; 0 will not be used
     */

    edge_table = palloc_array::<Edge>((num_gene + 1) as Size);

    edge_table
}

/*
 * free_edge_table
 *
 *	  deallocate memory of edge table
 *
 */
#[allow(unused_variables)] /* root, as in the C */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn free_edge_table(root: *mut PlannerInfo, edge_table: *mut Edge) {
    pfree(edge_table as *mut c_void);
}

/*
 * gimme_edge_table
 *
 *	 fills a data structure which represents the set of explicit
 *	 edges between points in the (2) input genes
 *
 *	 assumes circular tours and bidirectional edges
 *
 *	 gimme_edge() will set "shared" edges to negative values
 *
 *	 returns average number edges/city in range 2.0 - 4.0
 *	 where 2.0=homogeneous; 4.0=diverse
 *
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gimme_edge_table(
    root: *mut PlannerInfo,
    tour1: *mut Gene,
    tour2: *mut Gene,
    num_gene: c_int,
    edge_table: *mut Edge,
) -> c_float {
    let mut i: c_int;
    let mut index1: c_int;
    let mut index2: c_int;
    let mut edge_total: c_int; /* total number of unique edges in two genes */

    /* at first clear the edge table's old data */
    i = 1;
    while i <= num_gene {
        (*edge_at(edge_table, i)).total_edges = 0;
        (*edge_at(edge_table, i)).unused_edges = 0;
        i += 1;
    }

    /* fill edge table with new data */

    edge_total = 0;

    index1 = 0;
    while index1 < num_gene {
        /*
         * presume the tour is circular, i.e. 1->2, 2->3, 3->1 this operation
         * maps n back to 1
         */

        /* num_gene > 0 here, since index1 < num_gene */
        index2 = (index1 + 1) % num_gene;

        /*
         * edges are bidirectional, i.e. 1->2 is same as 2->1 call gimme_edge
         * twice per edge
         */

        edge_total += gimme_edge(
            root,
            *tour1.offset(index1 as isize),
            *tour1.offset(index2 as isize),
            edge_table,
        );
        gimme_edge(
            root,
            *tour1.offset(index2 as isize),
            *tour1.offset(index1 as isize),
            edge_table,
        );

        edge_total += gimme_edge(
            root,
            *tour2.offset(index1 as isize),
            *tour2.offset(index2 as isize),
            edge_table,
        );
        gimme_edge(
            root,
            *tour2.offset(index2 as isize),
            *tour2.offset(index1 as isize),
            edge_table,
        );
        index1 += 1;
    }

    /* return average number of edges per index */
    (edge_total * 2) as c_float / num_gene as c_float
}

/*
 * gimme_edge
 *
 *	  registers edge from city1 to city2 in input edge table
 *
 *	  no assumptions about directionality are made;
 *	  therefore it is up to the calling routine to
 *	  call gimme_edge twice to make a bi-directional edge
 *	  between city1 and city2;
 *	  uni-directional edges are possible as well (just call gimme_edge
 *	  once with the direction from city1 to city2)
 *
 *	  returns 1 if edge was not already registered and was just added;
 *			  0 if edge was already registered and edge_table is unchanged
 */
#[allow(unused_variables)] /* root, as in the C */
unsafe fn gimme_edge(
    root: *mut PlannerInfo,
    gene1: Gene,
    gene2: Gene,
    edge_table: *mut Edge,
) -> c_int {
    let mut i: c_int;
    let edges: c_int;
    let city1: c_int = gene1 as c_int;
    let city2: c_int = gene2 as c_int;

    /* check whether edge city1->city2 already exists */
    edges = (*edge_at(edge_table, city1)).total_edges;

    i = 0;
    while i < edges {
        if abs(*edge_list_at(edge_at(edge_table, city1), i)) as Gene == city2 {
            /* mark shared edges as negative */
            *edge_list_at(edge_at(edge_table, city1), i) = 0 - city2;

            return 0;
        }
        i += 1;
    }

    /* add city1->city2; */
    *edge_list_at(edge_at(edge_table, city1), edges) = city2;

    /* increment the number of edges from city1 */
    (*edge_at(edge_table, city1)).total_edges += 1;
    (*edge_at(edge_table, city1)).unused_edges += 1;

    1
}

/*
 * gimme_tour
 *
 *	  creates a new tour using edges from the edge table.
 *	  priority is given to "shared" edges (i.e. edges which
 *	  all parent genes possess and are marked as negative
 *	  in the edge table.)
 *
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gimme_tour(
    root: *mut PlannerInfo,
    edge_table: *mut Edge,
    new_gene: *mut Gene,
    num_gene: c_int,
) -> c_int {
    let mut i: c_int;
    let mut edge_failures: c_int = 0;

    /* choose int between 1 and num_gene */
    *new_gene.offset(0) = geqo_randint(root, num_gene, 1) as Gene;

    i = 1;
    while i < num_gene {
        /*
         * as each point is entered into the tour, remove it from the edge
         * table
         */

        remove_gene(
            root,
            *new_gene.offset((i - 1) as isize),
            *edge_at(edge_table, *new_gene.offset((i - 1) as isize) as c_int),
            edge_table,
        );

        /* find destination for the newly entered point */

        if (*edge_at(edge_table, *new_gene.offset((i - 1) as isize))).unused_edges > 0 {
            *new_gene.offset(i as isize) = gimme_gene(
                root,
                *edge_at(edge_table, *new_gene.offset((i - 1) as isize) as c_int),
                edge_table,
            );
        } else {
            /* cope with fault */
            edge_failures += 1;

            *new_gene.offset(i as isize) =
                edge_failure(root, new_gene, i - 1, edge_table, num_gene);
        }

        /* mark this node as incorporated */
        (*edge_at(edge_table, *new_gene.offset((i - 1) as isize) as c_int)).unused_edges = -1;
        i += 1;
    } /* for (i=1; i<num_gene; i++) */

    edge_failures
}

/*
 * remove_gene
 *
 *	 removes input gene from edge_table.
 *	 input edge is used
 *	 to identify deletion locations within edge table.
 *
 */
#[allow(unused_variables)] /* root, as in the C */
unsafe fn remove_gene(root: *mut PlannerInfo, gene: Gene, edge: Edge, edge_table: *mut Edge) {
    let mut i: c_int;
    let mut j: c_int;
    let mut possess_edge: c_int;
    let mut genes_remaining: c_int;

    /*
     * do for every gene known to have an edge to input gene (i.e. in
     * edge_list for input edge)
     */

    i = 0;
    while i < edge.unused_edges {
        possess_edge = abs(edge_list_of(&raw const edge, i));
        genes_remaining = (*edge_at(edge_table, possess_edge)).unused_edges;

        /* find the input gene in all edge_lists and delete it */
        j = 0;
        while j < genes_remaining {
            if abs(*edge_list_at(edge_at(edge_table, possess_edge), j)) as Gene == gene {
                (*edge_at(edge_table, possess_edge)).unused_edges -= 1;

                *edge_list_at(edge_at(edge_table, possess_edge), j) =
                    *edge_list_at(edge_at(edge_table, possess_edge), genes_remaining - 1);

                break;
            }
            j += 1;
        }
        i += 1;
    }
}

/*
 * gimme_gene
 *
 *	  priority is given to "shared" edges
 *	  (i.e. edges which both genes possess)
 *
 */
unsafe fn gimme_gene(root: *mut PlannerInfo, edge: Edge, edge_table: *mut Edge) -> Gene {
    pg_func!(gimme_gene);
    let mut i: c_int;
    let mut friend: Gene;
    let mut minimum_edges: c_int;
    let mut minimum_count: c_int = -1;
    let rand_decision: c_int;

    /*
     * no point has edges to more than 4 other points thus, this contrived
     * minimum will be replaced
     */

    minimum_edges = 5;

    /* consider candidate destination points in edge list */

    i = 0;
    while i < edge.unused_edges {
        friend = edge_list_of(&raw const edge, i) as Gene;

        /*
         * give priority to shared edges that are negative; so return 'em
         */

        /*
         * negative values are caught here so we need not worry about
         * converting to absolute values
         */
        if friend < 0 {
            return abs(friend) as Gene;
        }

        /*
         * give priority to candidates with fewest remaining unused edges;
         * find out what the minimum number of unused edges is
         * (minimum_edges); if there is more than one candidate with the
         * minimum number of unused edges keep count of this number
         * (minimum_count);
         */

        /*
         * The test for minimum_count can probably be removed at some point
         * but comments should probably indicate exactly why it is guaranteed
         * that the test will always succeed the first time around.  If it can
         * fail then the code is in error
         */

        if (*edge_at(edge_table, friend as c_int)).unused_edges < minimum_edges {
            minimum_edges = (*edge_at(edge_table, friend as c_int)).unused_edges;
            minimum_count = 1;
        } else if minimum_count == -1 {
            elog!(ERROR, "minimum_count not set");
        } else if (*edge_at(edge_table, friend as c_int)).unused_edges == minimum_edges {
            minimum_count += 1;
        }
        i += 1;
    } /* for (i=0; i<edge.unused_edges; i++) */

    /* random decision of the possible candidates to use */
    rand_decision = geqo_randint(root, minimum_count - 1, 0);

    i = 0;
    while i < edge.unused_edges {
        friend = edge_list_of(&raw const edge, i) as Gene;

        /* return the chosen candidate point */
        if (*edge_at(edge_table, friend as c_int)).unused_edges == minimum_edges {
            minimum_count -= 1;

            if minimum_count == rand_decision {
                return friend;
            }
        }
        i += 1;
    }

    /* ... should never be reached */
    elog!(
        ERROR,
        "neither shared nor minimum number nor random edge found"
    );
    /* return 0; to keep the compiler quiet: unreachable, elog!(ERROR) is of type ! */
}

/*
 * edge_failure
 *
 *	  routine for handling edge failure
 *
 */
unsafe fn edge_failure(
    root: *mut PlannerInfo,
    gene: *mut Gene,
    index: c_int,
    edge_table: *mut Edge,
    num_gene: c_int,
) -> Gene {
    pg_func!(edge_failure);
    let mut i: c_int;
    let fail_gene: Gene = *gene.offset(index as isize);
    let mut remaining_edges: c_int = 0;
    let mut four_count: c_int = 0;
    let rand_decision: c_int;

    /*
     * how many edges remain? how many gene with four total (initial) edges
     * remain?
     */

    i = 1;
    while i <= num_gene {
        if ((*edge_at(edge_table, i)).unused_edges != -1) && (i != fail_gene as c_int) {
            remaining_edges += 1;

            if (*edge_at(edge_table, i)).total_edges == 4 {
                four_count += 1;
            }
        }
        i += 1;
    }

    /*
     * random decision of the gene with remaining edges and whose total_edges
     * == 4
     */

    if four_count != 0 {
        rand_decision = geqo_randint(root, four_count - 1, 0);

        i = 1;
        while i <= num_gene {
            if i as Gene != fail_gene
                && (*edge_at(edge_table, i)).unused_edges != -1
                && (*edge_at(edge_table, i)).total_edges == 4
            {
                four_count -= 1;

                if rand_decision == four_count {
                    return i as Gene;
                }
            }
            i += 1;
        }

        elog!(
            LOG,
            "no edge found via random decision and total_edges == 4"
        );
    } else if remaining_edges != 0 {
        /* random decision of the gene with remaining edges */
        rand_decision = geqo_randint(root, remaining_edges - 1, 0);

        i = 1;
        while i <= num_gene {
            if i as Gene != fail_gene && (*edge_at(edge_table, i)).unused_edges != -1 {
                remaining_edges -= 1;

                if rand_decision == remaining_edges {
                    return i;
                }
            }
            i += 1;
        }

        elog!(
            LOG,
            "no edge found via random decision with remaining edges"
        );
    }
    /*
     * edge table seems to be empty; this happens sometimes on the last point
     * due to the fact that the first point is removed from the table even
     * though only one of its edges has been determined
     */
    else {
        /* occurs only at the last point in the tour;
         * simply look for the point which is not yet
         * used */

        i = 1;
        while i <= num_gene {
            if (*edge_at(edge_table, i)).unused_edges >= 0 {
                return i as Gene;
            }
            i += 1;
        }

        elog!(LOG, "no edge found via looking for the last unused point");
    }

    /* ... should never be reached */
    elog!(ERROR, "no edge found");
    /* return 0; to keep the compiler quiet: unreachable, elog!(ERROR) is of type ! */
}
