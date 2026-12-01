/*-------------------------------------------------------------------------
 *
 * bipartite_match.rs
 *	  Hopcroft-Karp maximum cardinality algorithm for bipartite graphs
 *
 * This implementation is based on pseudocode found at:
 *
 * https://en.wikipedia.org/w/index.php?title=Hopcroft%E2%80%93Karp_algorithm&oldid=593898016
 *
 * Copyright (c) 2015-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/backend/lib/bipartite_match.rs
 *
 * Ported from bipartite_match.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_int, c_short};
use core::mem::size_of;

use pg_sys::libc::SHRT_MAX;
use pg_sys::*;

pg_check_decl!(BipartiteMatch(_, _, _));
pg_check_decl!(BipartiteMatchFree(_));

/*
 * The distances computed in hk_breadth_search can easily be seen to never
 * exceed u_size.  Since we restrict u_size to be less than SHRT_MAX, we
 * can therefore use SHRT_MAX as the "infinity" distance needed as a marker.
 */
const HK_INFINITY: c_int = SHRT_MAX;

/*
 * Given the size of U and V, where each is indexed 1..size, and an adjacency
 * list, perform the matching and return the resulting state.
 */
#[unsafe(no_mangle)]
#[allow(clippy::manual_range_contains)] /* the size check is kept as the C has it */
pub unsafe extern "C" fn BipartiteMatch(
    u_size: c_int,
    v_size: c_int,
    adjacency: *mut *mut c_short,
) -> *mut BipartiteMatchState {
    pg_func!(BipartiteMatch);
    let state: *mut BipartiteMatchState = palloc_object::<BipartiteMatchState>();

    if u_size < 0 || u_size >= SHRT_MAX || v_size < 0 || v_size >= SHRT_MAX {
        elog!(ERROR, "invalid set size for BipartiteMatch");
    }

    (*state).u_size = u_size;
    (*state).v_size = v_size;
    (*state).adjacency = adjacency;
    (*state).matching = 0;
    (*state).pair_uv = palloc0((u_size + 1) as Size * size_of::<c_short>()) as *mut c_short;
    (*state).pair_vu = palloc0((v_size + 1) as Size * size_of::<c_short>()) as *mut c_short;
    (*state).distance = palloc((u_size + 1) as Size * size_of::<c_short>()) as *mut c_short;
    (*state).queue = palloc((u_size + 2) as Size * size_of::<c_short>()) as *mut c_short;

    while hk_breadth_search(state) {
        let mut u: c_int;

        u = 1;
        while u <= u_size {
            if *(*state).pair_uv.offset(u as isize) == 0 {
                if hk_depth_search(state, u) {
                    (*state).matching += 1;
                }
            }
            u += 1;
        }

        CHECK_FOR_INTERRUPTS(); /* just in case */
    }

    state
}

/*
 * Free a state returned by BipartiteMatch, except for the original adjacency
 * list, which is owned by the caller. This only frees memory, so it's optional.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn BipartiteMatchFree(state: *mut BipartiteMatchState) {
    /* adjacency matrix is treated as owned by the caller */
    pfree((*state).pair_uv.cast());
    pfree((*state).pair_vu.cast());
    pfree((*state).distance.cast());
    pfree((*state).queue.cast());
    pfree(state.cast());
}

/*
 * Perform the breadth-first search step of H-K matching.
 * Returns true if successful.
 */
unsafe fn hk_breadth_search(state: *mut BipartiteMatchState) -> bool {
    let usize: c_int = (*state).u_size;
    let queue: *mut c_short = (*state).queue;
    let distance: *mut c_short = (*state).distance;
    let mut qhead: c_int = 0; /* we never enqueue any node more than once */
    let mut qtail: c_int = 0; /* so don't have to worry about wrapping */
    let mut u: c_int;

    *distance.offset(0) = HK_INFINITY as c_short;

    u = 1;
    while u <= usize {
        if *(*state).pair_uv.offset(u as isize) == 0 {
            *distance.offset(u as isize) = 0;
            *queue.offset(qhead as isize) = u as c_short;
            qhead += 1;
        } else {
            *distance.offset(u as isize) = HK_INFINITY as c_short;
        }
        u += 1;
    }

    while qtail < qhead {
        u = *queue.offset(qtail as isize) as c_int;
        qtail += 1;

        if (*distance.offset(u as isize) as c_int) < (*distance.offset(0) as c_int) {
            let u_adj: *mut c_short = *(*state).adjacency.offset(u as isize);
            let mut i: c_int = if !u_adj.is_null() {
                *u_adj.offset(0) as c_int
            } else {
                0
            };

            while i > 0 {
                let u_next: c_int =
                    *(*state).pair_vu.offset(*u_adj.offset(i as isize) as isize) as c_int;

                if *distance.offset(u_next as isize) as c_int == HK_INFINITY {
                    *distance.offset(u_next as isize) =
                        (1 + *distance.offset(u as isize) as c_int) as c_short;
                    Assert!(qhead < usize + 2);
                    *queue.offset(qhead as isize) = u_next as c_short;
                    qhead += 1;
                }
                i -= 1;
            }
        }
    }

    *distance.offset(0) as c_int != HK_INFINITY
}

/*
 * Perform the depth-first search step of H-K matching.
 * Returns true if successful.
 */
unsafe fn hk_depth_search(state: *mut BipartiteMatchState, u: c_int) -> bool {
    let distance: *mut c_short = (*state).distance;
    let pair_uv: *mut c_short = (*state).pair_uv;
    let pair_vu: *mut c_short = (*state).pair_vu;
    let u_adj: *mut c_short = *(*state).adjacency.offset(u as isize);
    let mut i: c_int = if !u_adj.is_null() {
        *u_adj.offset(0) as c_int
    } else {
        0
    };
    let nextdist: c_short;

    if u == 0 {
        return true;
    }
    if *distance.offset(u as isize) as c_int == HK_INFINITY {
        return false;
    }
    nextdist = (*distance.offset(u as isize) as c_int + 1) as c_short;

    check_stack_depth();

    while i > 0 {
        let v: c_int = *u_adj.offset(i as isize) as c_int;

        if *distance.offset(*pair_vu.offset(v as isize) as isize) as c_int == nextdist as c_int {
            if hk_depth_search(state, *pair_vu.offset(v as isize) as c_int) {
                *pair_vu.offset(v as isize) = u as c_short;
                *pair_uv.offset(u as isize) = v as c_short;
                return true;
            }
        }
        i -= 1;
    }

    *distance.offset(u as isize) = HK_INFINITY as c_short;
    false
}
