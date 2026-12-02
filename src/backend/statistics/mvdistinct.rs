/*-------------------------------------------------------------------------
*
* mvdistinct.rs
*	  POSTGRES multivariate ndistinct coefficients
*
* Estimating number of groups in a combination of columns (e.g. for GROUP BY)
* is tricky, and the estimation error is often significant.

* The multivariate ndistinct coefficients address this by storing ndistinct
* estimates for combinations of the user-specified columns.  So for example
* given a statistics object on three columns (a,b,c), this module estimates
* and stores n-distinct for (a,b), (a,c), (b,c) and (a,b,c).  The per-column
* estimates are already available in pg_statistic.
*
*
* Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
* Portions Copyright (c) 1994, Regents of the University of California
*
* IDENTIFICATION
*	  src/backend/statistics/mvdistinct.rs
*
* Ported from mvdistinct.c.
*
*-------------------------------------------------------------------------
*/

use core::ffi::{c_char, c_int, c_uint, c_void};
use core::mem::{MaybeUninit, offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{floor, memcpy};
use pg_sys::*;

pg_check_decl!(statext_ndistinct_build(_, _));
pg_check_decl!(statext_ndistinct_load(_, _));
pg_check_decl!(statext_ndistinct_serialize(_));
pg_check_decl!(statext_ndistinct_deserialize(_));
pg_check_decl!(statext_ndistinct_free(_));
pg_check_decl!(statext_ndistinct_validate(_, _, _, _));

/* size of the struct header fields (magic, type, nitems) */
/// `#define SizeOfHeader (3 * sizeof(uint32))`
const SizeOfHeader: Size = 3 * size_of::<uint32>();

/* size of a serialized ndistinct item (coefficient, natts, atts) */
/// ```c
/// #define SizeOfItem(natts) \
///     (sizeof(double) + sizeof(int) + (natts) * sizeof(AttrNumber))
/// ```
///
/// Every use passes an int.
#[inline(always)]
fn SizeOfItem(natts: c_int) -> Size {
    size_of::<f64>()
        .wrapping_add(size_of::<c_int>())
        .wrapping_add((natts as Size).wrapping_mul(size_of::<AttrNumber>()))
}

/* minimal size of a ndistinct item (with two attributes) */
/// `#define MinSizeOfItem SizeOfItem(2)`
#[inline(always)]
fn MinSizeOfItem() -> Size {
    SizeOfItem(2)
}

/* minimal size of mvndistinct, when all items are minimal */
/// ```c
/// #define MinSizeOfItems(nitems)    \
///     (SizeOfHeader + (nitems) * MinSizeOfItem)
/// ```
///
/// The one use passes a uint32.
#[inline(always)]
fn MinSizeOfItems(nitems: uint32) -> Size {
    SizeOfHeader.wrapping_add((nitems as Size).wrapping_mul(MinSizeOfItem()))
}

/* Combination generator API */

/* internal state for generator of k-combinations of n elements */
#[repr(C)]
struct CombinationGenerator {
    k: c_int,                 /* size of the combination */
    n: c_int,                 /* total number of elements */
    current: c_int,           /* index of the next combination to return */
    ncombinations: c_int,     /* number of combinations (size of array) */
    combinations: *mut c_int, /* array of pre-built combinations */
}

/* sizeof and offsetof as the C compiler gives them (oracle headers) */
const _: () = {
    assert!(size_of::<CombinationGenerator>() == 24);
    assert!(offset_of!(CombinationGenerator, k) == 0);
    assert!(offset_of!(CombinationGenerator, n) == 4);
    assert!(offset_of!(CombinationGenerator, current) == 8);
    assert!(offset_of!(CombinationGenerator, ncombinations) == 12);
    assert!(offset_of!(CombinationGenerator, combinations) == 16);
};

/*
 * statext_ndistinct_build
 *		Compute ndistinct coefficient for the combination of attributes.
 *
 * This computes the ndistinct estimate using the same estimator used
 * in analyze.c and then computes the coefficient.
 *
 * To handle expressions easily, we treat them as system attributes with
 * negative attnums, and offset everything by number of expressions to
 * allow using Bitmapsets.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn statext_ndistinct_build(
    totalrows: f64,
    data: *mut StatsBuildData,
) -> *mut MVNDistinct {
    let result: *mut MVNDistinct;
    let mut k: c_int;
    let mut itemcnt: c_int;
    let numattrs: c_int = (*data).nattnums;
    let numcombs: c_int = num_combinations(numattrs);
    let cxt: MemoryContext;

    result = palloc(
        offset_of!(MVNDistinct, items)
            .wrapping_add((numcombs as Size).wrapping_mul(size_of::<MVNDistinctItem>())),
    ) as *mut MVNDistinct;
    (*result).magic = STATS_NDISTINCT_MAGIC as uint32;
    (*result).type_ = STATS_NDISTINCT_TYPE_BASIC as uint32;
    (*result).nitems = numcombs as uint32;

    cxt = AllocSetContextCreate(
        CurrentMemoryContext,
        c"ndistinct_for_combination cxt",
        /* ALLOCSET_DEFAULT_SIZES */
        ALLOCSET_DEFAULT_MINSIZE as Size,
        ALLOCSET_DEFAULT_INITSIZE as Size,
        ALLOCSET_DEFAULT_MAXSIZE as Size,
    );

    itemcnt = 0;
    k = 2;
    while k <= numattrs {
        let mut combination: *mut c_int;
        let generator: *mut CombinationGenerator;

        /* generate combinations of K out of N elements */
        generator = generator_init(numattrs, k);

        loop {
            combination = generator_next(generator);
            if combination.is_null() {
                break;
            }
            let item: *mut MVNDistinctItem = (&raw mut (*result).items)
                .cast::<MVNDistinctItem>()
                .offset(itemcnt as isize);
            let mut j: c_int;
            let oldcxt: MemoryContext;

            (*item).attributes = palloc_array::<AttrNumber>(k as Size);
            (*item).nattributes = k;

            /* translate the indexes to attnums */
            j = 0;
            while j < k {
                *(*item).attributes.offset(j as isize) = *(*data)
                    .attnums
                    .offset(*combination.offset(j as isize) as isize);

                Assert!(AttributeNumberIsValid(
                    *(*item).attributes.offset(j as isize)
                ));
                j += 1;
            }

            /* release memory used by ndistinct calculation */
            oldcxt = MemoryContextSwitchTo(cxt);
            (*item).ndistinct = ndistinct_for_combination(totalrows, data, k, combination);
            MemoryContextSwitchTo(oldcxt);
            MemoryContextReset(cxt);

            itemcnt += 1;
            Assert!(itemcnt as uint32 <= (*result).nitems);
        }

        generator_free(generator);
        k += 1;
    }

    MemoryContextDelete(cxt);

    /* must consume exactly the whole output array */
    Assert!(itemcnt as uint32 == (*result).nitems);

    result
}

/*
 * statext_ndistinct_load
 *		Load the ndistinct value for the indicated pg_statistic_ext tuple
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn statext_ndistinct_load(mvoid: Oid, inh: bool) -> *mut MVNDistinct {
    pg_func!(statext_ndistinct_load);
    let result: *mut MVNDistinct;
    let mut isnull: bool = false;
    let ndist: Datum;
    let htup: HeapTuple;

    htup = SearchSysCache2(
        STATEXTDATASTXOID,
        ObjectIdGetDatum(mvoid),
        BoolGetDatum(inh),
    );
    if !HeapTupleIsValid(htup) {
        elog!(ERROR, "cache lookup failed for statistics object %u", mvoid);
    }

    ndist = SysCacheGetAttr(
        STATEXTDATASTXOID,
        htup,
        Anum_pg_statistic_ext_data_stxdndistinct as AttrNumber,
        &raw mut isnull,
    );
    if isnull {
        elog!(
            ERROR,
            "requested statistics kind \"%c\" is not yet built for statistics object %u",
            STATS_EXT_NDISTINCT as c_int,
            mvoid
        );
    }

    result = statext_ndistinct_deserialize(DatumGetByteaPP(ndist));

    ReleaseSysCache(htup);

    result
}

/*
 * statext_ndistinct_serialize
 *		serialize ndistinct to the on-disk bytea format
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn statext_ndistinct_serialize(ndistinct: *mut MVNDistinct) -> *mut bytea {
    let mut i: c_int;
    let output: *mut bytea;
    let mut tmp: *mut c_char;
    let mut len: Size;

    Assert!((*ndistinct).magic == STATS_NDISTINCT_MAGIC as uint32);
    Assert!((*ndistinct).type_ == STATS_NDISTINCT_TYPE_BASIC as uint32);

    /*
     * Base size is size of scalar fields in the struct, plus one base struct
     * for each item, including number of items for each.
     */
    len = (VARHDRSZ as Size).wrapping_add(SizeOfHeader);

    /* and also include space for the actual attribute numbers */
    i = 0;
    while (i as uint32) < (*ndistinct).nitems {
        let nmembers: c_int;

        nmembers = (*(&raw const (*ndistinct).items)
            .cast::<MVNDistinctItem>()
            .offset(i as isize))
        .nattributes;
        Assert!(nmembers >= 2);

        len = len.wrapping_add(SizeOfItem(nmembers));
        i += 1;
    }

    output = palloc(len) as *mut bytea;
    SET_VARSIZE(output, len);

    tmp = VARDATA(output);

    /* Store the base struct values (magic, type, nitems) */
    memcpy(
        tmp as *mut c_void,
        &raw const (*ndistinct).magic as *const c_void,
        size_of::<uint32>(),
    );
    tmp = tmp.add(size_of::<uint32>());
    memcpy(
        tmp as *mut c_void,
        &raw const (*ndistinct).type_ as *const c_void,
        size_of::<uint32>(),
    );
    tmp = tmp.add(size_of::<uint32>());
    memcpy(
        tmp as *mut c_void,
        &raw const (*ndistinct).nitems as *const c_void,
        size_of::<uint32>(),
    );
    tmp = tmp.add(size_of::<uint32>());

    /*
     * store number of attributes and attribute numbers for each entry
     */
    i = 0;
    while (i as uint32) < (*ndistinct).nitems {
        let item: MVNDistinctItem = *(&raw const (*ndistinct).items)
            .cast::<MVNDistinctItem>()
            .offset(i as isize);
        let nmembers: c_int = item.nattributes;

        memcpy(
            tmp as *mut c_void,
            &raw const item.ndistinct as *const c_void,
            size_of::<f64>(),
        );
        tmp = tmp.add(size_of::<f64>());
        memcpy(
            tmp as *mut c_void,
            &raw const nmembers as *const c_void,
            size_of::<c_int>(),
        );
        tmp = tmp.add(size_of::<c_int>());

        memcpy(
            tmp as *mut c_void,
            item.attributes as *const c_void,
            size_of::<AttrNumber>().wrapping_mul(nmembers as Size),
        );
        tmp = tmp.wrapping_add((nmembers as Size).wrapping_mul(size_of::<AttrNumber>()));

        /* protect against overflows */
        Assert!(tmp <= (output as *mut c_char).wrapping_add(len));
        i += 1;
    }

    /* check we used exactly the expected space */
    Assert!(tmp == (output as *mut c_char).wrapping_add(len));

    output
}

/*
 * statext_ndistinct_deserialize
 *		Read an on-disk bytea format MVNDistinct to in-memory format
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn statext_ndistinct_deserialize(data: *mut bytea) -> *mut MVNDistinct {
    pg_func!(statext_ndistinct_deserialize);
    let mut i: c_int;
    let minimum_size: Size;
    /* filled in field by field below */
    let mut ndist = MaybeUninit::<MVNDistinct>::uninit();
    let ndistinct: *mut MVNDistinct;
    let mut tmp: *mut c_char;

    if data.is_null() {
        return null_mut();
    }

    /* we expect at least the basic fields of MVNDistinct struct */
    if VARSIZE_ANY_EXHDR(data) < SizeOfHeader {
        elog!(
            ERROR,
            "invalid MVNDistinct size %zu (expected at least %zu)",
            VARSIZE_ANY_EXHDR(data),
            SizeOfHeader
        );
    }

    /* initialize pointer to the data part (skip the varlena header) */
    tmp = VARDATA_ANY(data);

    /* read the header fields and perform basic sanity checks */
    memcpy(
        &raw mut (*ndist.as_mut_ptr()).magic as *mut c_void,
        tmp as *const c_void,
        size_of::<uint32>(),
    );
    tmp = tmp.add(size_of::<uint32>());
    memcpy(
        &raw mut (*ndist.as_mut_ptr()).type_ as *mut c_void,
        tmp as *const c_void,
        size_of::<uint32>(),
    );
    tmp = tmp.add(size_of::<uint32>());
    memcpy(
        &raw mut (*ndist.as_mut_ptr()).nitems as *mut c_void,
        tmp as *const c_void,
        size_of::<uint32>(),
    );
    tmp = tmp.add(size_of::<uint32>());

    if (*ndist.as_ptr()).magic != STATS_NDISTINCT_MAGIC as uint32 {
        elog!(
            ERROR,
            "invalid ndistinct magic %08x (expected %08x)",
            (*ndist.as_ptr()).magic,
            STATS_NDISTINCT_MAGIC as c_uint
        );
    }
    if (*ndist.as_ptr()).type_ != STATS_NDISTINCT_TYPE_BASIC as uint32 {
        elog!(
            ERROR,
            "invalid ndistinct type %d (expected %d)",
            (*ndist.as_ptr()).type_ as c_int,
            STATS_NDISTINCT_TYPE_BASIC
        );
    }
    if (*ndist.as_ptr()).nitems == 0 {
        elog!(ERROR, "invalid zero-length item array in MVNDistinct");
    }

    /* what minimum bytea size do we expect for those parameters */
    minimum_size = MinSizeOfItems((*ndist.as_ptr()).nitems);
    if VARSIZE_ANY_EXHDR(data) < minimum_size {
        elog!(
            ERROR,
            "invalid MVNDistinct size %zu (expected at least %zu)",
            VARSIZE_ANY_EXHDR(data),
            minimum_size
        );
    }

    /*
     * Allocate space for the ndistinct items (no space for each item's
     * attnos: those live in bitmapsets allocated separately)
     */
    ndistinct = palloc0(MAXALIGN(offset_of!(MVNDistinct, items)).wrapping_add(
        ((*ndist.as_ptr()).nitems as Size).wrapping_mul(size_of::<MVNDistinctItem>()),
    )) as *mut MVNDistinct;
    (*ndistinct).magic = (*ndist.as_ptr()).magic;
    (*ndistinct).type_ = (*ndist.as_ptr()).type_;
    (*ndistinct).nitems = (*ndist.as_ptr()).nitems;

    i = 0;
    while (i as uint32) < (*ndistinct).nitems {
        let item: *mut MVNDistinctItem = (&raw mut (*ndistinct).items)
            .cast::<MVNDistinctItem>()
            .offset(i as isize);

        /* ndistinct value */
        memcpy(
            &raw mut (*item).ndistinct as *mut c_void,
            tmp as *const c_void,
            size_of::<f64>(),
        );
        tmp = tmp.add(size_of::<f64>());

        /* number of attributes */
        memcpy(
            &raw mut (*item).nattributes as *mut c_void,
            tmp as *const c_void,
            size_of::<c_int>(),
        );
        tmp = tmp.add(size_of::<c_int>());
        Assert!(((*item).nattributes >= 2) && ((*item).nattributes <= STATS_MAX_DIMENSIONS));

        (*item).attributes =
            palloc(((*item).nattributes as Size).wrapping_mul(size_of::<AttrNumber>()))
                as *mut AttrNumber;

        memcpy(
            (*item).attributes as *mut c_void,
            tmp as *const c_void,
            size_of::<AttrNumber>().wrapping_mul((*item).nattributes as Size),
        );
        tmp = tmp.wrapping_add(size_of::<AttrNumber>().wrapping_mul((*item).nattributes as Size));

        /* still within the bytea */
        Assert!(tmp <= (data as *mut c_char).wrapping_add(VARSIZE_ANY(data)));
        i += 1;
    }

    /* we should have consumed the whole bytea exactly */
    Assert!(tmp == (data as *mut c_char).wrapping_add(VARSIZE_ANY(data)));

    ndistinct
}

/*
 * Free allocations of a MVNDistinct.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn statext_ndistinct_free(ndistinct: *mut MVNDistinct) {
    let mut i: c_int = 0;
    while (i as uint32) < (*ndistinct).nitems {
        pfree(
            (*(&raw mut (*ndistinct).items)
                .cast::<MVNDistinctItem>()
                .offset(i as isize))
            .attributes as *mut c_void,
        );
        i += 1;
    }
    pfree(ndistinct as *mut c_void);
}

/*
 * Validate a set of MVNDistincts against the extended statistics object
 * definition.
 *
 * Every MVNDistinctItem must be checked to ensure that the attnums in the
 * attributes list correspond to attnums/expressions defined by the extended
 * statistics object.
 *
 * Positive attnums are attributes which must be found in the stxkeys,
 * while negative attnums correspond to an expression number, no attribute
 * number can be below (0 - numexprs).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn statext_ndistinct_validate(
    ndistinct: *const MVNDistinct,
    stxkeys: *const int2vector,
    numexprs: c_int,
    elevel: c_int,
) -> bool {
    pg_func!(statext_ndistinct_validate);
    let attnum_expr_lowbound: c_int = 0 - numexprs;

    /* Scan through each MVNDistinct entry */
    let mut i: c_int = 0;
    while (i as uint32) < (*ndistinct).nitems {
        let item: MVNDistinctItem = *(&raw const (*ndistinct).items)
            .cast::<MVNDistinctItem>()
            .offset(i as isize);

        /*
         * Cross-check each attribute in a MVNDistinct entry with the extended
         * stats object definition.
         */
        let mut j: c_int = 0;
        while j < item.nattributes {
            let attnum: AttrNumber = *item.attributes.offset(j as isize);
            let mut ok: bool = false;

            if attnum > 0 {
                /* attribute number in stxkeys */
                let mut k: c_int = 0;
                while k < (*stxkeys).dim1 {
                    if attnum
                        == *(&raw const (*stxkeys).values)
                            .cast::<int16>()
                            .offset(k as isize)
                    {
                        ok = true;
                        break;
                    }
                    k += 1;
                }
            } else if (attnum < 0) && (attnum as c_int >= attnum_expr_lowbound) {
                /* attribute number for an expression */
                ok = true;
            }

            if !ok {
                ereport!(
                    elevel,
                    errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                    errmsg!(
                        "could not validate \"%s\" object: invalid attribute number %d found",
                        c"pg_ndistinct".as_ptr(),
                        attnum as c_int
                    )
                );
                return false;
            }
            j += 1;
        }
        i += 1;
    }

    true
}

/*
 * ndistinct_for_combination
 *		Estimates number of distinct values in a combination of columns.
 *
 * This uses the same ndistinct estimator as compute_scalar_stats() in
 * ANALYZE, i.e.,
 *		n*d / (n - f1 + f1*n/N)
 *
 * except that instead of values in a single column we are dealing with
 * combination of multiple columns.
 */
unsafe fn ndistinct_for_combination(
    totalrows: f64,
    data: *mut StatsBuildData,
    k: c_int,
    combination: *mut c_int,
) -> f64 {
    pg_func!(ndistinct_for_combination);
    let mut i: c_int;
    let mut j: c_int;
    let mut f1: c_int;
    let mut cnt: c_int;
    let mut d: c_int;
    let isnull: *mut bool;
    let values: *mut Datum;
    let items: *mut SortItem;
    let mss: MultiSortSupport;
    let numrows: c_int = (*data).numrows;

    mss = multi_sort_init(k);

    /*
     * In order to determine the number of distinct elements, create separate
     * values[]/isnull[] arrays with all the data we have, then sort them
     * using the specified column combination as dimensions.  We could try to
     * sort in place, but it'd probably be more complex and bug-prone.
     */
    items = palloc_array::<SortItem>(numrows as Size);
    values = palloc0_array::<Datum>(numrows.wrapping_mul(k) as Size);
    isnull = palloc0_array::<bool>(numrows.wrapping_mul(k) as Size);

    i = 0;
    while i < numrows {
        (*items.offset(i as isize)).values = values.offset((i * k) as isize);
        (*items.offset(i as isize)).isnull = isnull.offset((i * k) as isize);
        i += 1;
    }

    /*
     * For each dimension, set up sort-support and fill in the values from the
     * sample data.
     *
     * We use the column data types' default sort operators and collations;
     * perhaps at some point it'd be worth using column-specific collations?
     */
    i = 0;
    while i < k {
        let typid: Oid;
        let type_: *mut TypeCacheEntry;
        #[allow(unused_assignments)]
        let mut collid: Oid = InvalidOid;
        let colstat: *mut VacAttrStats = *(*data)
            .stats
            .offset(*combination.offset(i as isize) as isize);

        typid = (*colstat).attrtypid;
        collid = (*colstat).attrcollid;

        type_ = lookup_type_cache(typid, TYPECACHE_LT_OPR as c_int);
        if (*type_).lt_opr == InvalidOid {
            /* shouldn't happen */
            elog!(
                ERROR,
                "cache lookup failed for ordering operator for type %u",
                typid
            );
        }

        /* prepare the sort function for this dimension */
        multi_sort_add_dimension(mss, i, (*type_).lt_opr, collid);

        /* accumulate all the data for this dimension into the arrays */
        j = 0;
        while j < numrows {
            *(*items.offset(j as isize)).values.offset(i as isize) = *(*(*data)
                .values
                .offset(*combination.offset(i as isize) as isize))
            .offset(j as isize);
            *(*items.offset(j as isize)).isnull.offset(i as isize) = *(*(*data)
                .nulls
                .offset(*combination.offset(i as isize) as isize))
            .offset(j as isize);
            j += 1;
        }
        i += 1;
    }

    /* We can sort the array now ... */
    qsort_interruptible(
        items as *mut c_void,
        numrows as usize,
        size_of::<SortItem>(),
        Some(multi_sort_compare),
        mss as *mut c_void,
    );

    /* ... and count the number of distinct combinations */

    f1 = 0;
    cnt = 1;
    d = 1;
    i = 1;
    while i < numrows {
        if multi_sort_compare(
            items.offset(i as isize) as *const c_void,
            items.offset((i - 1) as isize) as *const c_void,
            mss as *mut c_void,
        ) != 0
        {
            if cnt == 1 {
                f1 += 1;
            }

            d += 1;
            cnt = 0;
        }

        cnt += 1;
        i += 1;
    }

    if cnt == 1 {
        f1 += 1;
    }

    estimate_ndistinct(totalrows, numrows, d, f1)
}

/* The Duj1 estimator (already used in analyze.c). */
unsafe fn estimate_ndistinct(totalrows: f64, numrows: c_int, d: c_int, f1: c_int) -> f64 {
    let numer: f64;
    let denom: f64;
    let mut ndistinct: f64;

    numer = numrows as f64 * d as f64;

    denom = (numrows - f1) as f64 + f1 as f64 * numrows as f64 / totalrows;

    ndistinct = numer / denom;

    /* Clamp to sane range in case of roundoff error */
    if ndistinct < d as f64 {
        ndistinct = d as f64;
    }

    if ndistinct > totalrows {
        ndistinct = totalrows;
    }

    floor(ndistinct + 0.5)
}

/*
 * n_choose_k
 *		computes binomial coefficients using an algorithm that is both
 *		efficient and prevents overflows
 */
unsafe fn n_choose_k(mut n: c_int, mut k: c_int) -> c_int {
    let mut d: c_int;
    let mut r: c_int;

    Assert!((k > 0) && (n >= k));

    /* use symmetry of the binomial coefficients */
    k = Min(k, n - k);

    r = 1;
    d = 1;
    while d <= k {
        /* r *= n--; */
        r = r.wrapping_mul(n);
        n -= 1;
        r /= d;
        d += 1;
    }

    r
}

/*
 * num_combinations
 *		number of combinations, excluding single-value combinations
 */
fn num_combinations(n: c_int) -> c_int {
    (1 << n) - (n + 1)
}

/*
 * generator_init
 *		initialize the generator of combinations
 *
 * The generator produces combinations of K elements in the interval (0..N).
 * We prebuild all the combinations in this method, which is simpler than
 * generating them on the fly.
 */
unsafe fn generator_init(n: c_int, k: c_int) -> *mut CombinationGenerator {
    let state: *mut CombinationGenerator;

    Assert!((n >= k) && (k > 0));

    /* allocate the generator state as a single chunk of memory */
    state = palloc_object::<CombinationGenerator>();

    (*state).ncombinations = n_choose_k(n, k);

    /* pre-allocate space for all combinations */
    (*state).combinations = palloc_array::<c_int>(k.wrapping_mul((*state).ncombinations) as Size);

    (*state).current = 0;
    (*state).k = k;
    (*state).n = n;

    /* now actually pre-generate all the combinations of K elements */
    generate_combinations(state);

    /* make sure we got the expected number of combinations */
    Assert!((*state).current == (*state).ncombinations);

    /* reset the number, so we start with the first one */
    (*state).current = 0;

    state
}

/*
 * generator_next
 *		returns the next combination from the prebuilt list
 *
 * Returns a combination of K array indexes (0 .. N), as specified to
 * generator_init), or NULL when there are no more combination.
 */
unsafe fn generator_next(state: *mut CombinationGenerator) -> *mut c_int {
    if (*state).current == (*state).ncombinations {
        return null_mut();
    }

    /* &state->combinations[state->k * state->current++] */
    let current: c_int = (*state).current;
    (*state).current += 1;
    (*state)
        .combinations
        .offset(((*state).k * current) as isize)
}

/*
 * generator_free
 *		free the internal state of the generator
 *
 * Releases the generator internal state (pre-built combinations).
 */
unsafe fn generator_free(state: *mut CombinationGenerator) {
    pfree((*state).combinations as *mut c_void);
    pfree(state as *mut c_void);
}

/*
 * generate_combinations_recurse
 *		given a prefix, generate all possible combinations
 *
 * Given a prefix (first few elements of the combination), generate following
 * elements recursively. We generate the combinations in lexicographic order,
 * which eliminates permutations of the same combination.
 */
unsafe fn generate_combinations_recurse(
    state: *mut CombinationGenerator,
    index: c_int,
    start: c_int,
    current: *mut c_int,
) {
    /* If we haven't filled all the elements, simply recurse. */
    if index < (*state).k {
        let mut i: c_int;

        /*
         * The values have to be in ascending order, so make sure we start
         * with the value passed by parameter.
         */

        i = start;
        while i < (*state).n {
            *current.offset(index as isize) = i;
            generate_combinations_recurse(state, index + 1, i + 1, current);
            i += 1;
        }
    } else {
        /* we got a valid combination, add it to the array */
        memcpy(
            (*state)
                .combinations
                .offset(((*state).k * (*state).current) as isize) as *mut c_void,
            current as *const c_void,
            ((*state).k as Size).wrapping_mul(size_of::<c_int>()),
        );
        (*state).current += 1;
    }
}

/*
 * generate_combinations
 *		generate all k-combinations of N elements
 */
unsafe fn generate_combinations(state: *mut CombinationGenerator) {
    let current: *mut c_int = palloc0_array::<c_int>((*state).k as Size);

    generate_combinations_recurse(state, 0, 0, current);

    pfree(current as *mut c_void);
}
