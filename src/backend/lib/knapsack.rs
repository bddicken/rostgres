/*-------------------------------------------------------------------------
 *
 * knapsack.rs
 *	  Knapsack problem solver
 *
 * Given input vectors of integral item weights (must be >= 0) and values
 * (double >= 0), compute the set of items which produces the greatest total
 * value without exceeding a specified total weight; each item is included at
 * most once (this is the 0/1 knapsack problem).  Weight 0 items will always be
 * included.
 *
 * The performance of this algorithm is pseudo-polynomial, O(nW) where W is the
 * weight limit.  To use with non-integral weights or approximate solutions,
 * the caller should pre-scale the input weights to a suitable range.  This
 * allows approximate solutions in polynomial time (the general case of the
 * exact problem is NP-hard).
 *
 * Copyright (c) 2017-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/backend/lib/knapsack.rs
 *
 * Ported from knapsack.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::c_int;
use core::mem::size_of;

use pg_sys::*;

pg_check_decl!(DiscreteKnapsack(_, _, _, _));

/*
 * DiscreteKnapsack
 *
 * The item_values input is optional; if omitted, all the items are assumed to
 * have value 1.
 *
 * Returns a Bitmapset of the 0..(n-1) indexes of the items chosen for
 * inclusion in the solution.
 *
 * This uses the usual dynamic-programming algorithm, adapted to reuse the
 * memory on each pass (by working from larger weights to smaller).  At the
 * start of pass number i, the values[w] array contains the largest value
 * computed with total weight <= w, using only items with indices < i; and
 * sets[w] contains the bitmap of items actually used for that value.  (The
 * bitmapsets are all pre-initialized with an unused high bit so that memory
 * allocation is done only once.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DiscreteKnapsack(
    max_weight: c_int,
    num_items: c_int,
    item_weights: *mut c_int,
    item_values: *mut f64,
) -> *mut Bitmapset {
    let local_ctx: MemoryContext = AllocSetContextCreate(
        CurrentMemoryContext,
        c"Knapsack",
        /* ALLOCSET_SMALL_SIZES */
        ALLOCSET_SMALL_MINSIZE as Size,
        ALLOCSET_SMALL_INITSIZE as Size,
        ALLOCSET_SMALL_MAXSIZE as Size,
    );
    let oldctx: MemoryContext = MemoryContextSwitchTo(local_ctx);
    let values: *mut f64;
    let sets: *mut *mut Bitmapset;
    let result: *mut Bitmapset;
    let mut i: c_int;
    let mut j: c_int;

    Assert!(max_weight >= 0);
    Assert!(num_items > 0 && !item_weights.is_null());

    values = palloc(((1 as c_int).wrapping_add(max_weight) as Size).wrapping_mul(size_of::<f64>()))
        .cast();
    sets = palloc(
        ((1 as c_int).wrapping_add(max_weight) as Size).wrapping_mul(size_of::<*mut Bitmapset>()),
    )
    .cast();

    i = 0;
    while i <= max_weight {
        *values.offset(i as isize) = 0.0;
        *sets.offset(i as isize) = bms_make_singleton(num_items);
        i += 1;
    }

    i = 0;
    while i < num_items {
        let iw: c_int = *item_weights.offset(i as isize);
        let iv: f64 = if !item_values.is_null() {
            *item_values.offset(i as isize)
        } else {
            1.0
        };

        j = max_weight;
        while j >= iw {
            let ow: c_int = j.wrapping_sub(iw);

            if *values.offset(j as isize) <= *values.offset(ow as isize) + iv {
                /* copy sets[ow] to sets[j] without realloc */
                if j != ow {
                    *sets.offset(j as isize) =
                        bms_replace_members(*sets.offset(j as isize), *sets.offset(ow as isize));
                }

                *sets.offset(j as isize) = bms_add_member(*sets.offset(j as isize), i);

                *values.offset(j as isize) = *values.offset(ow as isize) + iv;
            }
            j -= 1;
        }
        i += 1;
    }

    MemoryContextSwitchTo(oldctx);

    result = bms_del_member(bms_copy(*sets.offset(max_weight as isize)), num_items);

    MemoryContextDelete(local_ctx);

    result
}
