/*-------------------------------------------------------------------------
 *
 * mcv.rs
 *	  POSTGRES multivariate MCV lists
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/statistics/mcv.rs
 *
 * Ported from mcv.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::{MaybeUninit, offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{memcpy, memset, strlen};
use pg_sys::*;

pg_check_decl!(statext_mcv_build(_, _, _));
pg_check_decl!(statext_mcv_load(_, _));
pg_check_decl!(statext_mcv_serialize(_, _));
pg_check_decl!(statext_mcv_deserialize(_));
pg_check_decl!(pg_stats_ext_mcvlist_items(_));
pg_check_decl!(pg_mcv_list_in(_));
pg_check_decl!(pg_mcv_list_out(_));
pg_check_decl!(pg_mcv_list_recv(_));
pg_check_decl!(pg_mcv_list_send(_));
pg_check_decl!(mcv_combine_selectivities(_, _, _, _));
pg_check_decl!(mcv_clauselist_selectivity(_, _, _, _, _, _, _, _, _));
pg_check_decl!(mcv_clause_selectivity_or(_, _, _, _, _, _, _, _, _));
pg_check_decl!(statext_mcv_free(_));
pg_check_decl!(statext_mcv_import(_, _, _, _, _, _, _, _, _, _));

/*
 * Computes size of a serialized MCV item, depending on the number of
 * dimensions (columns) the statistic is defined on. The datum values are
 * stored in a separate array (deduplicated, to minimize the size), and
 * so the serialized items only store uint16 indexes into that array.
 *
 * Each serialized item stores (in this order):
 *
 * - indexes to values	  (ndim * sizeof(uint16))
 * - null flags			  (ndim * sizeof(bool))
 * - frequency			  (sizeof(double))
 * - base_frequency		  (sizeof(double))
 *
 * There is no alignment padding within an MCV item.
 * So in total each MCV item requires this many bytes:
 *
 *	 ndim * (sizeof(uint16) + sizeof(bool)) + 2 * sizeof(double)
 */
/*
 * #define ITEM_SIZE(ndims)	\
 *	((ndims) * (sizeof(uint16) + sizeof(bool)) + 2 * sizeof(double))
 *
 * Every use passes an int, converted to size_t for the product.
 */
#[inline(always)]
fn ITEM_SIZE(ndims: c_int) -> Size {
    (ndims as Size)
        .wrapping_mul(size_of::<uint16>() + size_of::<bool>())
        .wrapping_add(2 * size_of::<f64>())
}

/*
 * Used to compute size of serialized MCV list representation.
 */
/*
 * #define MinSizeOfMCVList		\
 *	(VARHDRSZ + sizeof(uint32) * 3 + sizeof(AttrNumber))
 *
 * VARHDRSZ is an int32, converted to size_t for the sum.
 */
const MinSizeOfMCVList: Size = VARHDRSZ as Size + size_of::<uint32>() * 3 + size_of::<AttrNumber>();

/*
 * Size of the serialized MCV list, excluding the space needed for
 * deduplicated per-dimension values. The macro is meant to be used
 * when it's not yet safe to access the serialized info about amount
 * of data for each column.
 */
/*
 * #define SizeOfMCVList(ndims,nitems)	\
 *	((MinSizeOfMCVList + sizeof(Oid) * (ndims)) + \
 *	 ((ndims) * sizeof(DimensionInfo)) + \
 *	 ((nitems) * ITEM_SIZE(ndims)))
 *
 * Both arguments are ints at the one use, converted to size_t.
 */
#[inline(always)]
fn SizeOfMCVList(ndims: c_int, nitems: c_int) -> Size {
    (MinSizeOfMCVList.wrapping_add(size_of::<Oid>().wrapping_mul(ndims as Size)))
        .wrapping_add((ndims as Size).wrapping_mul(size_of::<DimensionInfo>()))
        .wrapping_add((nitems as Size).wrapping_mul(ITEM_SIZE(ndims)))
}

/*
 * Compute new value for bitmap item, considering whether it's used for
 * clauses connected by AND/OR.
 */
/*
 * #define RESULT_MERGE(value, is_or, match) \
 *	((is_or) ? ((value) || (match)) : ((value) && (match)))
 *
 * No use has side effects in its arguments, so a function evaluating all
 * three is the same.
 */
#[inline(always)]
fn RESULT_MERGE(value: bool, is_or: bool, match_: bool) -> bool {
    if is_or {
        value || match_
    } else {
        value && match_
    }
}

/*
 * When processing a list of clauses, the bitmap item may get set to a value
 * such that additional clauses can't change it. For example, when processing
 * a list of clauses connected to AND, as soon as the item gets set to 'false'
 * then it'll remain like that. Similarly clauses connected by OR and 'true'.
 *
 * Returns true when the value in the bitmap can't change no matter how the
 * remaining clauses are evaluated.
 */
/* #define RESULT_IS_FINAL(value, is_or)	((is_or) ? (value) : (!(value))) */
#[inline(always)]
fn RESULT_IS_FINAL(value: bool, is_or: bool) -> bool {
    if is_or { value } else { !value }
}

/* &mcvlist->items[i] */
#[inline(always)]
unsafe fn mcv_items(mcvlist: *mut MCVList, i: isize) -> *mut MCVItem {
    (&raw mut (*mcvlist).items).cast::<MCVItem>().offset(i)
}

/* &mcvlist->types[i] */
#[inline(always)]
unsafe fn mcv_types(mcvlist: *mut MCVList, i: isize) -> *mut Oid {
    (&raw mut (*mcvlist).types).cast::<Oid>().offset(i)
}

/* &mss->ssup[i] */
#[inline(always)]
unsafe fn mss_ssup(mss: MultiSortSupport, i: isize) -> SortSupport {
    (&raw mut (*mss).ssup).cast::<SortSupportData>().offset(i)
}

/*
 * get_mincount_for_mcv_list
 * 		Determine the minimum number of times a value needs to appear in
 * 		the sample for it to be included in the MCV list.
 *
 * We want to keep only values that appear sufficiently often in the
 * sample that it is reasonable to extrapolate their sample frequencies to
 * the entire table.  We do this by placing an upper bound on the relative
 * standard error of the sample frequency, so that any estimates the
 * planner generates from the MCV statistics can be expected to be
 * reasonably accurate.
 *
 * Since we are sampling without replacement, the sample frequency of a
 * particular value is described by a hypergeometric distribution.  A
 * common rule of thumb when estimating errors in this situation is to
 * require at least 10 instances of the value in the sample, in which case
 * the distribution can be approximated by a normal distribution, and
 * standard error analysis techniques can be applied.  Given a sample size
 * of n, a population size of N, and a sample frequency of p=cnt/n, the
 * standard error of the proportion p is given by
 *		SE = sqrt(p*(1-p)/n) * sqrt((N-n)/(N-1))
 * where the second term is the finite population correction.  To get
 * reasonably accurate planner estimates, we impose an upper bound on the
 * relative standard error of 20% -- i.e., SE/p < 0.2.  This 20% relative
 * error bound is fairly arbitrary, but has been found empirically to work
 * well.  Rearranging this formula gives a lower bound on the number of
 * instances of the value seen:
 *		cnt > n*(N-n) / (N-n+0.04*n*(N-1))
 * This bound is at most 25, and approaches 0 as n approaches 0 or N. The
 * case where n approaches 0 cannot happen in practice, since the sample
 * size is at least 300.  The case where n approaches N corresponds to
 * sampling the whole table, in which case it is reasonable to keep
 * the whole MCV list (have no lower bound), so it makes sense to apply
 * this formula for all inputs, even though the above derivation is
 * technically only valid when the right hand side is at least around 10.
 *
 * An alternative way to look at this formula is as follows -- assume that
 * the number of instances of the value seen scales up to the entire
 * table, so that the population count is K=N*cnt/n. Then the distribution
 * in the sample is a hypergeometric distribution parameterised by N, n
 * and K, and the bound above is mathematically equivalent to demanding
 * that the standard deviation of that distribution is less than 20% of
 * its mean.  Thus the relative errors in any planner estimates produced
 * from the MCV statistics are likely to be not too large.
 */
unsafe fn get_mincount_for_mcv_list(samplerows: c_int, totalrows: f64) -> f64 {
    let n: f64 = samplerows as f64;
    let N: f64 = totalrows;
    let numer: f64;
    let denom: f64;

    numer = n * (N - n);
    denom = N - n + 0.04 * n * (N - 1.0);

    /* Guard against division by zero (possible if n = N = 1) */
    if denom == 0.0 {
        return 0.0;
    }

    numer / denom
}

/*
 * Builds MCV list from the set of sampled rows.
 *
 * The algorithm is quite simple:
 *
 *	   (1) sort the data (default collation, '<' for the data type)
 *
 *	   (2) count distinct groups, decide how many to keep
 *
 *	   (3) build the MCV list using the threshold determined in (2)
 *
 *	   (4) remove rows represented by the MCV from the sample
 *
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn statext_mcv_build(
    data: *mut StatsBuildData,
    totalrows: f64,
    stattarget: c_int,
) -> *mut MCVList {
    let mut i: c_int;
    let numattrs: c_int;
    let numrows: c_int;
    let mut ngroups: c_int = 0; /* uninitialized in the C */
    let mut nitems: c_int = 0; /* uninitialized in the C */
    let mincount: f64;
    let items: *mut SortItem;
    let groups: *mut SortItem;
    let mut mcvlist: *mut MCVList = null_mut();
    let mss: MultiSortSupport;

    /* comparator for all the columns */
    mss = build_mss(data);

    /* sort the rows */
    items = build_sorted_items(
        data,
        &raw mut nitems,
        mss,
        (*data).nattnums,
        (*data).attnums,
    );

    if items.is_null() {
        return null_mut();
    }

    /* for convenience */
    numattrs = (*data).nattnums;
    numrows = (*data).numrows;

    /* transform the sorted rows into groups (sorted by frequency) */
    groups = build_distinct_groups(nitems, items, mss, &raw mut ngroups);

    /*
     * The maximum number of MCV items to store, based on the statistics
     * target we computed for the statistics object (from the target set for
     * the object itself, attributes and the system default). In any case, we
     * can't keep more groups than we have available.
     */
    nitems = stattarget;
    if nitems > ngroups {
        nitems = ngroups;
    }

    /*
     * Decide how many items to keep in the MCV list. We can't use the same
     * algorithm as per-column MCV lists, because that only considers the
     * actual group frequency - but we're primarily interested in how the
     * actual frequency differs from the base frequency (product of simple
     * per-column frequencies, as if the columns were independent).
     *
     * Using the same algorithm might exclude items that are close to the
     * "average" frequency of the sample. But that does not say whether the
     * observed frequency is close to the base frequency or not. We also need
     * to consider unexpectedly uncommon items (again, compared to the base
     * frequency), and the single-column algorithm does not have to.
     *
     * We simply decide how many items to keep by computing the minimum count
     * using get_mincount_for_mcv_list() and then keep all items that seem to
     * be more common than that.
     */
    mincount = get_mincount_for_mcv_list(numrows, totalrows);

    /*
     * Walk the groups until we find the first group with a count below the
     * mincount threshold (the index of that group is the number of groups we
     * want to keep).
     */
    i = 0;
    while i < nitems {
        if ((*groups.offset(i as isize)).count as f64) < mincount {
            nitems = i;
            break;
        }
        i += 1;
    }

    /*
     * At this point, we know the number of items for the MCV list. There
     * might be none (for uniform distribution with many groups), and in that
     * case, there will be no MCV list. Otherwise, construct the MCV list.
     */
    if nitems > 0 {
        let mut j: c_int;
        /* uninitialized in the C; count is never set */
        let mut key: SortItem = SortItem {
            values: null_mut(),
            isnull: null_mut(),
            count: 0,
        };
        let tmp: MultiSortSupport;

        /* frequencies for values in each attribute */
        let freqs: *mut *mut SortItem;
        let nfreqs: *mut c_int;

        /* used to search values */
        tmp = palloc(offset_of!(MultiSortSupportData, ssup) + size_of::<SortSupportData>())
            as MultiSortSupport;

        /* compute frequencies for values in each column */
        nfreqs = palloc0_array::<c_int>(numattrs as Size);
        freqs = build_column_frequencies(groups, ngroups, mss, nfreqs);

        /*
         * Allocate the MCV list structure, set the global parameters.
         */
        mcvlist = palloc0(offset_of!(MCVList, items) + size_of::<MCVItem>() * nitems as Size)
            as *mut MCVList;

        (*mcvlist).magic = STATS_MCV_MAGIC as uint32;
        (*mcvlist).type_ = STATS_MCV_TYPE_BASIC as uint32;
        (*mcvlist).ndimensions = numattrs as AttrNumber;
        (*mcvlist).nitems = nitems as uint32;

        /* store info about data type OIDs */
        i = 0;
        while i < numattrs {
            *mcv_types(mcvlist, i as isize) = (**(*data).stats.offset(i as isize)).attrtypid;
            i += 1;
        }

        /* Copy the first chunk of groups into the result. */
        i = 0;
        while i < nitems {
            /* just point to the proper place in the list */
            let item: *mut MCVItem = mcv_items(mcvlist, i as isize);

            (*item).values = palloc_array::<Datum>(numattrs as Size);
            (*item).isnull = palloc_array::<bool>(numattrs as Size);

            /* copy values for the group */
            memcpy(
                (*item).values as *mut c_void,
                (*groups.offset(i as isize)).values as *const c_void,
                size_of::<Datum>() * numattrs as Size,
            );
            memcpy(
                (*item).isnull as *mut c_void,
                (*groups.offset(i as isize)).isnull as *const c_void,
                size_of::<bool>() * numattrs as Size,
            );

            /* groups should be sorted by frequency in descending order */
            Assert!(
                (i == 0)
                    || ((*groups.offset((i - 1) as isize)).count
                        >= (*groups.offset(i as isize)).count)
            );

            /* group frequency */
            (*item).frequency = (*groups.offset(i as isize)).count as f64 / numrows as f64;

            /* base frequency, if the attributes were independent */
            (*item).base_frequency = 1.0;
            j = 0;
            while j < numattrs {
                let freq: *mut SortItem;

                /* single dimension */
                (*tmp).ndims = 1;
                *mss_ssup(tmp, 0) = *mss_ssup(mss, j as isize);

                /* fill search key */
                key.values = (*groups.offset(i as isize)).values.offset(j as isize);
                key.isnull = (*groups.offset(i as isize)).isnull.offset(j as isize);

                freq = bsearch_arg(
                    &raw const key as *const c_void,
                    *freqs.offset(j as isize) as *const c_void,
                    *nfreqs.offset(j as isize) as usize,
                    size_of::<SortItem>(),
                    Some(multi_sort_compare),
                    tmp as *mut c_void,
                ) as *mut SortItem;

                (*item).base_frequency *= ((*freq).count as f64) / numrows as f64;
                j += 1;
            }
            i += 1;
        }

        pfree(nfreqs as *mut c_void);
        pfree(freqs as *mut c_void);
    }

    pfree(items as *mut c_void);
    pfree(groups as *mut c_void);

    mcvlist
}

/*
 * build_mss
 *		Build a MultiSortSupport for the given StatsBuildData.
 */
unsafe fn build_mss(data: *mut StatsBuildData) -> MultiSortSupport {
    pg_func!(build_mss);
    let mut i: c_int;
    let numattrs: c_int = (*data).nattnums;

    /* Sort by multiple columns (using array of SortSupport) */
    let mss: MultiSortSupport = multi_sort_init(numattrs);

    /* prepare the sort functions for all the attributes */
    i = 0;
    while i < numattrs {
        let colstat: *mut VacAttrStats = *(*data).stats.offset(i as isize);
        let type_: *mut TypeCacheEntry;

        type_ = lookup_type_cache((*colstat).attrtypid, TYPECACHE_LT_OPR);
        if (*type_).lt_opr == InvalidOid {
            /* shouldn't happen */
            elog!(
                ERROR,
                "cache lookup failed for ordering operator for type %u",
                (*colstat).attrtypid
            );
        }

        multi_sort_add_dimension(mss, i, (*type_).lt_opr, (*colstat).attrcollid);
        i += 1;
    }

    mss
}

/*
 * count_distinct_groups
 *		Count distinct combinations of SortItems in the array.
 *
 * The array is assumed to be sorted according to the MultiSortSupport.
 */
unsafe fn count_distinct_groups(
    numrows: c_int,
    items: *mut SortItem,
    mss: MultiSortSupport,
) -> c_int {
    let mut i: c_int;
    let mut ndistinct: c_int;

    ndistinct = 1;
    i = 1;
    while i < numrows {
        /* make sure the array really is sorted */
        Assert!(
            multi_sort_compare(
                items.offset(i as isize) as *const c_void,
                items.offset((i - 1) as isize) as *const c_void,
                mss as *mut c_void
            ) >= 0
        );

        if multi_sort_compare(
            items.offset(i as isize) as *const c_void,
            items.offset((i - 1) as isize) as *const c_void,
            mss as *mut c_void,
        ) != 0
        {
            ndistinct += 1;
        }
        i += 1;
    }

    ndistinct
}

/*
 * compare_sort_item_count
 *		Comparator for sorting items by count (frequencies) in descending
 *		order.
 *
 * Static in the C, but passed to qsort_interruptible() as a C function
 * pointer, so it has the C ABI.  Likewise sort_item_compare.
 */
#[allow(unused_variables)]
unsafe extern "C" fn compare_sort_item_count(
    a: *const c_void,
    b: *const c_void,
    arg: *mut c_void,
) -> c_int {
    let ia: *const SortItem = a as *const SortItem;
    let ib: *const SortItem = b as *const SortItem;

    if (*ia).count == (*ib).count {
        return 0;
    } else if (*ia).count > (*ib).count {
        return -1;
    }

    1
}

/*
 * build_distinct_groups
 *		Build an array of SortItems for distinct groups and counts matching
 *		items.
 *
 * The 'items' array is assumed to be sorted.
 */
unsafe fn build_distinct_groups(
    numrows: c_int,
    items: *mut SortItem,
    mss: MultiSortSupport,
    ndistinct: *mut c_int,
) -> *mut SortItem {
    let mut i: c_int;
    let mut j: c_int;
    let ngroups: c_int = count_distinct_groups(numrows, items, mss);

    let groups: *mut SortItem =
        palloc((ngroups as Size).wrapping_mul(size_of::<SortItem>())) as *mut SortItem;

    j = 0;
    *groups.offset(0) = *items.offset(0);
    (*groups.offset(0)).count = 1;

    i = 1;
    while i < numrows {
        /* Assume sorted in ascending order. */
        Assert!(
            multi_sort_compare(
                items.offset(i as isize) as *const c_void,
                items.offset((i - 1) as isize) as *const c_void,
                mss as *mut c_void
            ) >= 0
        );

        /* New distinct group detected. */
        if multi_sort_compare(
            items.offset(i as isize) as *const c_void,
            items.offset((i - 1) as isize) as *const c_void,
            mss as *mut c_void,
        ) != 0
        {
            j += 1;
            *groups.offset(j as isize) = *items.offset(i as isize);
            (*groups.offset(j as isize)).count = 0;
        }

        (*groups.offset(j as isize)).count += 1;
        i += 1;
    }

    /* ensure we filled the expected number of distinct groups */
    Assert!(j + 1 == ngroups);

    /* Sort the distinct groups by frequency (in descending order). */
    qsort_interruptible(
        groups as *mut c_void,
        ngroups as usize,
        size_of::<SortItem>(),
        Some(compare_sort_item_count),
        null_mut(),
    );

    *ndistinct = ngroups;
    groups
}

/* compare sort items (single dimension) */
unsafe extern "C" fn sort_item_compare(
    a: *const c_void,
    b: *const c_void,
    arg: *mut c_void,
) -> c_int {
    let ssup: SortSupport = arg as SortSupport;
    let ia: *const SortItem = a as *const SortItem;
    let ib: *const SortItem = b as *const SortItem;

    ApplySortComparator(
        *(*ia).values.offset(0),
        *(*ia).isnull.offset(0),
        *(*ib).values.offset(0),
        *(*ib).isnull.offset(0),
        ssup,
    )
}

/*
 * build_column_frequencies
 *		Compute frequencies of values in each column.
 *
 * This returns an array of SortItems for each attribute the MCV is built
 * on, with a frequency (number of occurrences) for each value. This is
 * then used to compute "base" frequency of MCV items.
 *
 * All the memory is allocated in a single chunk, so that a single pfree
 * is enough to release it. We do not allocate space for values/isnull
 * arrays in the SortItems, because we can simply point into the input
 * groups directly.
 */
unsafe fn build_column_frequencies(
    groups: *mut SortItem,
    ngroups: c_int,
    mss: MultiSortSupport,
    ncounts: *mut c_int,
) -> *mut *mut SortItem {
    let mut i: c_int;
    let mut dim: c_int;
    let result: *mut *mut SortItem;
    let mut ptr: *mut c_char;

    Assert!(!groups.is_null());
    Assert!(!ncounts.is_null());

    /* allocate arrays for all columns as a single chunk */
    ptr = palloc(
        MAXALIGN(size_of::<*mut SortItem>().wrapping_mul((*mss).ndims as Size)).wrapping_add(
            ((*mss).ndims as Size).wrapping_mul(MAXALIGN(
                size_of::<SortItem>().wrapping_mul(ngroups as Size),
            )),
        ),
    ) as *mut c_char;

    /* initial array of pointers */
    result = ptr as *mut *mut SortItem;
    ptr = ptr.add(MAXALIGN(
        size_of::<*mut SortItem>().wrapping_mul((*mss).ndims as Size),
    ));

    dim = 0;
    while dim < (*mss).ndims {
        let ssup: SortSupport = mss_ssup(mss, dim as isize);

        /* array of values for a single column */
        *result.offset(dim as isize) = ptr as *mut SortItem;
        ptr = ptr.add(MAXALIGN(
            size_of::<SortItem>().wrapping_mul(ngroups as Size),
        ));

        /* extract data for the dimension */
        i = 0;
        while i < ngroups {
            let r: *mut SortItem = (*result.offset(dim as isize)).offset(i as isize);

            /* point into the input groups */
            (*r).values = (*groups.offset(i as isize)).values.offset(dim as isize);
            (*r).isnull = (*groups.offset(i as isize)).isnull.offset(dim as isize);
            (*r).count = (*groups.offset(i as isize)).count;
            i += 1;
        }

        /* sort the values, deduplicate */
        qsort_interruptible(
            *result.offset(dim as isize) as *mut c_void,
            ngroups as usize,
            size_of::<SortItem>(),
            Some(sort_item_compare),
            ssup as *mut c_void,
        );

        /*
         * Identify distinct values, compute frequency (there might be
         * multiple MCV items containing this value, so we need to sum counts
         * from all of them.
         */
        *ncounts.offset(dim as isize) = 1;
        i = 1;
        while i < ngroups {
            let rd: *mut SortItem = *result.offset(dim as isize);

            if sort_item_compare(
                rd.offset((i - 1) as isize) as *const c_void,
                rd.offset(i as isize) as *const c_void,
                ssup as *mut c_void,
            ) == 0
            {
                (*rd.offset((*ncounts.offset(dim as isize) - 1) as isize)).count +=
                    (*rd.offset(i as isize)).count;
                i += 1;
                continue;
            }

            *rd.offset(*ncounts.offset(dim as isize) as isize) = *rd.offset(i as isize);

            *ncounts.offset(dim as isize) += 1;
            i += 1;
        }
        dim += 1;
    }

    result
}

/*
 * statext_mcv_load
 *		Load the MCV list for the indicated pg_statistic_ext_data tuple.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn statext_mcv_load(mvoid: Oid, inh: bool) -> *mut MCVList {
    pg_func!(statext_mcv_load);
    let result: *mut MCVList;
    let mut isnull: bool = false;
    let mcvlist: Datum;
    let htup: HeapTuple = SearchSysCache2(
        STATEXTDATASTXOID,
        ObjectIdGetDatum(mvoid),
        BoolGetDatum(inh),
    );

    if !HeapTupleIsValid(htup) {
        elog!(ERROR, "cache lookup failed for statistics object %u", mvoid);
    }

    mcvlist = SysCacheGetAttr(
        STATEXTDATASTXOID,
        htup,
        Anum_pg_statistic_ext_data_stxdmcv as AttrNumber,
        &raw mut isnull,
    );

    if isnull {
        elog!(
            ERROR,
            "requested statistics kind \"%c\" is not yet built for statistics object %u",
            STATS_EXT_MCV as c_int,
            mvoid
        );
    }

    result = statext_mcv_deserialize(DatumGetByteaP(mcvlist));

    ReleaseSysCache(htup);

    result
}

/*
 * statext_mcv_serialize
 *		Serialize MCV list into a pg_mcv_list value.
 *
 * The MCV items may include values of various data types, and it's reasonable
 * to expect redundancy (values for a given attribute, repeated for multiple
 * MCV list items). So we deduplicate the values into arrays, and then replace
 * the values by indexes into those arrays.
 *
 * The overall structure of the serialized representation looks like this:
 *
 * +---------------+----------------+---------------------+-------+
 * | header fields | dimension info | deduplicated values | items |
 * +---------------+----------------+---------------------+-------+
 *
 * Where dimension info stores information about the type of the K-th
 * attribute (e.g. typlen, typbyval and length of deduplicated values).
 * Deduplicated values store deduplicated values for each attribute.  And
 * items store the actual MCV list items, with values replaced by indexes into
 * the arrays.
 *
 * When serializing the items, we use uint16 indexes. The number of MCV items
 * is limited by the statistics target (which is capped to 10k at the moment).
 * We might increase this to 65k and still fit into uint16, so there's a bit of
 * slack. Furthermore, this limit is on the number of distinct values per column,
 * and we usually have few of those (and various combinations of them for the
 * those MCV list). So uint16 seems fine for now.
 *
 * We don't really expect the serialization to save as much space as for
 * histograms, as we are not doing any bucket splits (which is the source
 * of high redundancy in histograms).
 *
 * TODO: Consider packing boolean flags (NULL) for each item into a single char
 * (or a longer type) instead of using an array of bool items.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn statext_mcv_serialize(
    mcvlist: *mut MCVList,
    stats: *mut *mut VacAttrStats,
) -> *mut bytea {
    let mut i: c_int;
    let mut dim: c_int;
    let ndims: c_int = (*mcvlist).ndimensions as c_int;

    let ssup: SortSupport;
    let info: *mut DimensionInfo;

    let mut total_length: Size;

    /* serialized items (indexes into arrays, etc.) */
    let raw: *mut bytea;
    let mut ptr: *mut c_char;
    let endptr: *mut c_char;

    /* values per dimension (and number of non-NULL values) */
    let values: *mut *mut Datum = palloc0_array::<*mut Datum>(ndims as Size);
    let counts: *mut c_int = palloc0_array::<c_int>(ndims as Size);

    /*
     * We'll include some rudimentary information about the attribute types
     * (length, by-val flag), so that we don't have to look them up while
     * deserializing the MCV list (we already have the type OID in the
     * header).  This is safe because when changing the type of the attribute
     * the statistics gets dropped automatically.  We need to store the info
     * about the arrays of deduplicated values anyway.
     */
    info = palloc0_array::<DimensionInfo>(ndims as Size);

    /* sort support data for all attributes included in the MCV list */
    ssup = palloc0_array::<SortSupportData>(ndims as Size);

    /* collect and deduplicate values for each dimension (attribute) */
    dim = 0;
    while dim < ndims {
        let mut ndistinct: c_int;
        let typentry: *mut TypeCacheEntry;
        let d: isize = dim as isize;
        let stat: *mut VacAttrStats = *stats.offset(d);
        let inf: *mut DimensionInfo = info.offset(d);

        /*
         * Lookup the LT operator (can't get it from stats extra_data, as we
         * don't know how to interpret that - scalar vs. array etc.).
         */
        typentry = lookup_type_cache((*stat).attrtypid, TYPECACHE_LT_OPR);

        /* copy important info about the data type (length, by-value) */
        (*inf).typlen = (*(*stat).attrtype).typlen as c_int;
        (*inf).typbyval = (*(*stat).attrtype).typbyval;

        /* allocate space for values in the attribute and collect them */
        *values.offset(d) = palloc0_array::<Datum>((*mcvlist).nitems as Size);

        i = 0;
        while (i as uint32) < (*mcvlist).nitems {
            /* skip NULL values - we don't need to deduplicate those */
            if *(*mcv_items(mcvlist, i as isize)).isnull.offset(d) {
                i += 1;
                continue;
            }

            /* append the value at the end */
            *(*values.offset(d)).offset(*counts.offset(d) as isize) =
                *(*mcv_items(mcvlist, i as isize)).values.offset(d);
            *counts.offset(d) += 1;
            i += 1;
        }

        /* if there are just NULL values in this dimension, we're done */
        if *counts.offset(d) == 0 {
            dim += 1;
            continue;
        }

        /* sort and deduplicate the data */
        (*ssup.offset(d)).ssup_cxt = CurrentMemoryContext;
        (*ssup.offset(d)).ssup_collation = (*stat).attrcollid;
        (*ssup.offset(d)).ssup_nulls_first = false;

        PrepareSortSupportFromOrderingOp((*typentry).lt_opr, ssup.offset(d));

        qsort_interruptible(
            *values.offset(d) as *mut c_void,
            *counts.offset(d) as usize,
            size_of::<Datum>(),
            Some(compare_scalars_simple),
            ssup.offset(d) as *mut c_void,
        );

        /*
         * Walk through the array and eliminate duplicate values, but keep the
         * ordering (so that we can do a binary search later). We know there's
         * at least one item as (counts[dim] != 0), so we can skip the first
         * element.
         */
        ndistinct = 1; /* number of distinct values */
        i = 1;
        while i < *counts.offset(d) {
            let vd: *mut Datum = *values.offset(d);

            /* expect sorted array */
            Assert!(
                compare_datums_simple(
                    *vd.offset((i - 1) as isize),
                    *vd.offset(i as isize),
                    ssup.offset(d)
                ) <= 0
            );

            /* if the value is the same as the previous one, we can skip it */
            if compare_datums_simple(
                *vd.offset((i - 1) as isize),
                *vd.offset(i as isize),
                ssup.offset(d),
            ) == 0
            {
                i += 1;
                continue;
            }

            *vd.offset(ndistinct as isize) = *vd.offset(i as isize);
            ndistinct += 1;
            i += 1;
        }

        /* we must not exceed PG_UINT16_MAX, as we use uint16 indexes */
        Assert!(ndistinct <= PG_UINT16_MAX);

        /*
         * Store additional info about the attribute - number of deduplicated
         * values, and also size of the serialized data. For fixed-length data
         * types this is trivial to compute, for varwidth types we need to
         * actually walk the array and sum the sizes.
         */
        (*inf).nvalues = ndistinct;

        if (*inf).typbyval {
            /* by-value data types */
            (*inf).nbytes = (*inf).nvalues.wrapping_mul((*inf).typlen);

            /*
             * We copy the data into the MCV item during deserialization, so
             * we don't need to allocate any extra space.
             */
            (*inf).nbytes_aligned = 0;
        } else if (*inf).typlen > 0 {
            /* fixed-length by-ref */
            /*
             * We don't care about alignment in the serialized data, so we
             * pack the data as much as possible. But we also track how much
             * data will be needed after deserialization, and in that case we
             * need to account for alignment of each item.
             *
             * Note: As the items are fixed-length, we could easily compute
             * this during deserialization, but we do it here anyway.
             */
            (*inf).nbytes = (*inf).nvalues.wrapping_mul((*inf).typlen);
            /* int times uintptr_t, the product truncated to int */
            (*inf).nbytes_aligned =
                ((*inf).nvalues as Size).wrapping_mul(MAXALIGN((*inf).typlen as Size)) as c_int;
        } else if (*inf).typlen == -1 {
            /* varlena */
            (*inf).nbytes = 0;
            (*inf).nbytes_aligned = 0;
            i = 0;
            while i < (*inf).nvalues {
                let len: Size;
                let vi: *mut Datum = (*values.offset(d)).offset(i as isize);

                /*
                 * For varlena values, we detoast the values and store the
                 * length and data separately. We don't bother with alignment
                 * here, which means that during deserialization we need to
                 * copy the fields and only access the copies.
                 */
                *vi = PointerGetDatum(PG_DETOAST_DATUM(*vi));

                /* serialized length (uint32 length + data) */
                len = VARSIZE_ANY_EXHDR(DatumGetPointer(*vi));
                /* int += size_t: computed in size_t, truncated to int */
                (*inf).nbytes = ((*inf).nbytes as Size).wrapping_add(size_of::<uint32>()) as c_int; /* length */
                (*inf).nbytes = ((*inf).nbytes as Size).wrapping_add(len) as c_int; /* value (no header) */

                /*
                 * During deserialization we'll build regular varlena values
                 * with full headers, and we need to align them properly.
                 */
                (*inf).nbytes_aligned = ((*inf).nbytes_aligned as Size)
                    .wrapping_add(MAXALIGN((VARHDRSZ as Size).wrapping_add(len)))
                    as c_int;
                i += 1;
            }
        } else if (*inf).typlen == -2 {
            /* cstring */
            (*inf).nbytes = 0;
            (*inf).nbytes_aligned = 0;
            i = 0;
            while i < (*inf).nvalues {
                let len: Size;

                /*
                 * cstring is handled similar to varlena - first we store the
                 * length as uint32 and then the data. We don't care about
                 * alignment, which means that during deserialization we need
                 * to copy the fields and only access the copies.
                 */

                /* c-strings include terminator, so +1 byte */
                len = strlen(DatumGetCString(*(*values.offset(d)).offset(i as isize)))
                    .wrapping_add(1);
                (*inf).nbytes = ((*inf).nbytes as Size).wrapping_add(size_of::<uint32>()) as c_int; /* length */
                (*inf).nbytes = ((*inf).nbytes as Size).wrapping_add(len) as c_int; /* value */

                /* space needed for properly aligned deserialized copies */
                (*inf).nbytes_aligned =
                    ((*inf).nbytes_aligned as Size).wrapping_add(MAXALIGN(len)) as c_int;
                i += 1;
            }
        }

        /* we know (count>0) so there must be some data */
        Assert!((*inf).nbytes > 0);
        dim += 1;
    }

    /*
     * Now we can finally compute how much space we'll actually need for the
     * whole serialized MCV list (varlena header, MCV header, dimension info
     * for each attribute, deduplicated values and items).
     */
    total_length = (3 * size_of::<uint32>()) /* magic + type + nitems */
        + size_of::<AttrNumber>() /* ndimensions */
        + ((ndims as Size) * size_of::<Oid>()); /* attribute types */

    /* dimension info */
    total_length += (ndims as Size) * size_of::<DimensionInfo>();

    /* add space for the arrays of deduplicated values */
    i = 0;
    while i < ndims {
        total_length = total_length.wrapping_add((*info.offset(i as isize)).nbytes as Size);
        i += 1;
    }

    /*
     * And finally account for the items (those are fixed-length, thanks to
     * replacing values with uint16 indexes into the deduplicated arrays).
     */
    /* dim is ndims here, the value the loop above left in it */
    total_length =
        total_length.wrapping_add(((*mcvlist).nitems as Size).wrapping_mul(ITEM_SIZE(dim)));

    /*
     * Allocate space for the whole serialized MCV list (we'll skip bytes, so
     * we set them to zero to make the result more compressible).
     */
    raw = palloc0((VARHDRSZ as Size).wrapping_add(total_length)) as *mut bytea;
    SET_VARSIZE(raw, (VARHDRSZ as Size).wrapping_add(total_length));

    ptr = VARDATA(raw);
    endptr = ptr.wrapping_add(total_length);

    /* copy the MCV list header fields, one by one */
    memcpy(
        ptr as *mut c_void,
        &raw const (*mcvlist).magic as *const c_void,
        size_of::<uint32>(),
    );
    ptr = ptr.add(size_of::<uint32>());

    memcpy(
        ptr as *mut c_void,
        &raw const (*mcvlist).type_ as *const c_void,
        size_of::<uint32>(),
    );
    ptr = ptr.add(size_of::<uint32>());

    memcpy(
        ptr as *mut c_void,
        &raw const (*mcvlist).nitems as *const c_void,
        size_of::<uint32>(),
    );
    ptr = ptr.add(size_of::<uint32>());

    memcpy(
        ptr as *mut c_void,
        &raw const (*mcvlist).ndimensions as *const c_void,
        size_of::<AttrNumber>(),
    );
    ptr = ptr.add(size_of::<AttrNumber>());

    memcpy(
        ptr as *mut c_void,
        &raw const (*mcvlist).types as *const c_void,
        size_of::<Oid>() * ndims as Size,
    );
    ptr = ptr.add(size_of::<Oid>() * ndims as Size);

    /* store information about the attributes (data amounts, ...) */
    memcpy(
        ptr as *mut c_void,
        info as *const c_void,
        size_of::<DimensionInfo>() * ndims as Size,
    );
    ptr = ptr.add(size_of::<DimensionInfo>() * ndims as Size);

    /* Copy the deduplicated values for all attributes to the output. */
    dim = 0;
    while dim < ndims {
        /* remember the starting point for Asserts later */
        let start: *mut c_char = ptr;
        let inf: *mut DimensionInfo = info.offset(dim as isize);

        i = 0;
        while i < (*inf).nvalues {
            let value: Datum = *(*values.offset(dim as isize)).offset(i as isize);

            if (*inf).typbyval {
                /* passed by value */
                let mut tmp: Datum = 0; /* uninitialized in the C */

                /*
                 * For byval types, we need to copy just the significant bytes
                 * - we can't use memcpy directly, as that assumes
                 * little-endian behavior.  store_att_byval does almost what
                 * we need, but it requires a properly aligned buffer - the
                 * output buffer does not guarantee that. So we simply use a
                 * local Datum variable (which guarantees proper alignment),
                 * and then copy the value from it.
                 */
                store_att_byval(&raw mut tmp, value, (*inf).typlen);

                memcpy(
                    ptr as *mut c_void,
                    &raw const tmp as *const c_void,
                    (*inf).typlen as usize,
                );
                ptr = ptr.offset((*inf).typlen as isize);
            } else if (*inf).typlen > 0 {
                /* passed by reference */
                /* no special alignment needed, treated as char array */
                memcpy(
                    ptr as *mut c_void,
                    DatumGetPointer(value) as *const c_void,
                    (*inf).typlen as usize,
                );
                ptr = ptr.offset((*inf).typlen as isize);
            } else if (*inf).typlen == -1 {
                /* varlena */
                let len: uint32 = VARSIZE_ANY_EXHDR(DatumGetPointer(value)) as uint32;

                /* copy the length */
                memcpy(
                    ptr as *mut c_void,
                    &raw const len as *const c_void,
                    size_of::<uint32>(),
                );
                ptr = ptr.add(size_of::<uint32>());

                /* data from the varlena value (without the header) */
                memcpy(
                    ptr as *mut c_void,
                    VARDATA_ANY(DatumGetPointer(value)) as *const c_void,
                    len as usize,
                );
                ptr = ptr.add(len as usize);
            } else if (*inf).typlen == -2 {
                /* cstring */
                let len: uint32 = (strlen(DatumGetCString(value)) as uint32).wrapping_add(1);

                /* copy the length */
                memcpy(
                    ptr as *mut c_void,
                    &raw const len as *const c_void,
                    size_of::<uint32>(),
                );
                ptr = ptr.add(size_of::<uint32>());

                /* value */
                memcpy(
                    ptr as *mut c_void,
                    DatumGetCString(value) as *const c_void,
                    len as usize,
                );
                ptr = ptr.add(len as usize);
            }

            /* no underflows or overflows */
            Assert!((ptr > start) && (ptr.offset_from(start) <= (*inf).nbytes as isize));
            i += 1;
        }

        /* we should get exactly nbytes of data for this dimension */
        Assert!(ptr.offset_from(start) == (*inf).nbytes as isize);
        dim += 1;
    }

    /* Serialize the items, with uint16 indexes instead of the values. */
    i = 0;
    while (i as uint32) < (*mcvlist).nitems {
        let mcvitem: *mut MCVItem = mcv_items(mcvlist, i as isize);

        /* don't write beyond the allocated space */
        /* dim is ndims here, as in the C */
        Assert!(ptr <= endptr.wrapping_sub(ITEM_SIZE(dim)));

        /* copy NULL and frequency flags into the serialized MCV */
        memcpy(
            ptr as *mut c_void,
            (*mcvitem).isnull as *const c_void,
            size_of::<bool>() * ndims as Size,
        );
        ptr = ptr.add(size_of::<bool>() * ndims as Size);

        memcpy(
            ptr as *mut c_void,
            &raw const (*mcvitem).frequency as *const c_void,
            size_of::<f64>(),
        );
        ptr = ptr.add(size_of::<f64>());

        memcpy(
            ptr as *mut c_void,
            &raw const (*mcvitem).base_frequency as *const c_void,
            size_of::<f64>(),
        );
        ptr = ptr.add(size_of::<f64>());

        /* store the indexes last */
        dim = 0;
        while dim < ndims {
            let mut index: uint16 = 0;
            let value: *mut Datum;

            /* do the lookup only for non-NULL values */
            if !*(*mcvitem).isnull.offset(dim as isize) {
                value = bsearch_arg(
                    (*mcvitem).values.offset(dim as isize) as *const c_void,
                    *values.offset(dim as isize) as *const c_void,
                    (*info.offset(dim as isize)).nvalues as usize,
                    size_of::<Datum>(),
                    Some(compare_scalars_simple),
                    ssup.offset(dim as isize) as *mut c_void,
                ) as *mut Datum;

                Assert!(!value.is_null()); /* serialization or deduplication
                 * error */

                /* compute index within the deduplicated array */
                index = value.offset_from(*values.offset(dim as isize)) as uint16;

                /* check the index is within expected bounds */
                Assert!((index as c_int) < (*info.offset(dim as isize)).nvalues);
            }

            /* copy the index into the serialized MCV */
            memcpy(
                ptr as *mut c_void,
                &raw const index as *const c_void,
                size_of::<uint16>(),
            );
            ptr = ptr.add(size_of::<uint16>());
            dim += 1;
        }

        /* make sure we don't overflow the allocated value */
        Assert!(ptr <= endptr);
        i += 1;
    }

    /* at this point we expect to match the total_length exactly */
    Assert!(ptr == endptr);

    pfree(values as *mut c_void);
    pfree(counts as *mut c_void);

    raw
}

/*
 * statext_mcv_deserialize
 *		Reads serialized MCV list into MCVList structure.
 *
 * All the memory needed by the MCV list is allocated as a single chunk, so
 * it's possible to simply pfree() it at once.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn statext_mcv_deserialize(data: *mut bytea) -> *mut MCVList {
    pg_func!(statext_mcv_deserialize);
    let mut dim: c_int;
    let mut i: c_int;
    let mut expected_size: Size;
    let mut mcvlist: *mut MCVList;
    let raw: *mut c_char;
    let mut ptr: *mut c_char;
    let endptr: *mut c_char;

    let ndims: c_int;
    let nitems: c_int;
    #[allow(unused_assignments)] /* the C initializes it, then assigns it */
    let mut info: *mut DimensionInfo = null_mut();

    /* local allocation buffer (used only for deserialization) */
    #[allow(unused_assignments)] /* the C initializes it, then assigns it */
    let mut map: *mut *mut Datum = null_mut();

    /* MCV list */
    let mut mcvlen: Size;

    /* buffer used for the result */
    let mut datalen: Size;
    let mut dataptr: *mut c_char;
    let mut valuesptr: *mut c_char;
    let mut isnullptr: *mut c_char;

    if data.is_null() {
        return null_mut();
    }

    /*
     * We can't possibly deserialize a MCV list if there's not even a complete
     * header. We need an explicit formula here, because we serialize the
     * header fields one by one, so we need to ignore struct alignment.
     */
    if VARSIZE_ANY(data) < MinSizeOfMCVList {
        elog!(
            ERROR,
            "invalid MCV size %zu (expected at least %zu)",
            VARSIZE_ANY(data),
            MinSizeOfMCVList
        );
    }

    /* read the MCV list header */
    mcvlist = palloc0(offset_of!(MCVList, items)) as *mut MCVList;

    /* pointer to the data part (skip the varlena header) */
    raw = data as *mut c_char;
    ptr = VARDATA_ANY(raw);
    endptr = raw.wrapping_add(VARSIZE_ANY(data));

    /* get the header and perform further sanity checks */
    memcpy(
        &raw mut (*mcvlist).magic as *mut c_void,
        ptr as *const c_void,
        size_of::<uint32>(),
    );
    ptr = ptr.add(size_of::<uint32>());

    memcpy(
        &raw mut (*mcvlist).type_ as *mut c_void,
        ptr as *const c_void,
        size_of::<uint32>(),
    );
    ptr = ptr.add(size_of::<uint32>());

    memcpy(
        &raw mut (*mcvlist).nitems as *mut c_void,
        ptr as *const c_void,
        size_of::<uint32>(),
    );
    ptr = ptr.add(size_of::<uint32>());

    memcpy(
        &raw mut (*mcvlist).ndimensions as *mut c_void,
        ptr as *const c_void,
        size_of::<AttrNumber>(),
    );
    ptr = ptr.add(size_of::<AttrNumber>());

    /* STATS_MCV_MAGIC (0xE1A651C2) is an unsigned int in C */
    if (*mcvlist).magic != STATS_MCV_MAGIC as uint32 {
        elog!(
            ERROR,
            "invalid MCV magic %u (expected %u)",
            (*mcvlist).magic,
            STATS_MCV_MAGIC as uint32
        );
    }

    /* STATS_MCV_TYPE_BASIC is an int; the C passes it for %u */
    if (*mcvlist).type_ != STATS_MCV_TYPE_BASIC as uint32 {
        elog!(
            ERROR,
            "invalid MCV type %u (expected %u)",
            (*mcvlist).type_,
            STATS_MCV_TYPE_BASIC as uint32
        );
    }

    if (*mcvlist).ndimensions == 0 {
        elog!(ERROR, "invalid zero-length dimension array in MCVList");
    } else if ((*mcvlist).ndimensions as c_int > STATS_MAX_DIMENSIONS)
        || ((*mcvlist).ndimensions < 0)
    {
        elog!(
            ERROR,
            "invalid length (%d) dimension array in MCVList",
            (*mcvlist).ndimensions as c_int
        );
    }

    if (*mcvlist).nitems == 0 {
        elog!(ERROR, "invalid zero-length item array in MCVList");
    } else if (*mcvlist).nitems > STATS_MCVLIST_MAX_ITEMS as uint32 {
        elog!(
            ERROR,
            "invalid length (%u) item array in MCVList",
            (*mcvlist).nitems
        );
    }

    nitems = (*mcvlist).nitems as c_int;
    ndims = (*mcvlist).ndimensions as c_int;

    /*
     * Check amount of data including DimensionInfo for all dimensions and
     * also the serialized items (including uint16 indexes). Also, walk
     * through the dimension information and add it to the sum.
     */
    expected_size = SizeOfMCVList(ndims, nitems);

    /*
     * Check that we have at least the dimension and info records, along with
     * the items. We don't know the size of the serialized values yet. We need
     * to do this check first, before accessing the dimension info.
     */
    if VARSIZE_ANY(data) < expected_size {
        elog!(
            ERROR,
            "invalid MCV size %zu (expected %zu)",
            VARSIZE_ANY(data),
            expected_size
        );
    }

    /* Now copy the array of type Oids. */
    memcpy(
        &raw mut (*mcvlist).types as *mut c_void,
        ptr as *const c_void,
        size_of::<Oid>() * ndims as Size,
    );
    ptr = ptr.add(size_of::<Oid>() * ndims as Size);

    /* Now it's safe to access the dimension info. */
    info = palloc((ndims as Size) * size_of::<DimensionInfo>()) as *mut DimensionInfo;

    memcpy(
        info as *mut c_void,
        ptr as *const c_void,
        (ndims as Size) * size_of::<DimensionInfo>(),
    );
    ptr = ptr.add((ndims as Size) * size_of::<DimensionInfo>());

    /* account for the value arrays */
    dim = 0;
    while dim < ndims {
        /*
         * XXX I wonder if we can/should rely on asserts here. Maybe those
         * checks should be done every time?
         */
        Assert!((*info.offset(dim as isize)).nvalues >= 0);
        Assert!((*info.offset(dim as isize)).nbytes >= 0);

        /* int converted to size_t, sign-extended */
        expected_size = expected_size.wrapping_add((*info.offset(dim as isize)).nbytes as Size);
        dim += 1;
    }

    /*
     * Now we know the total expected MCV size, including all the pieces
     * (header, dimension info. items and deduplicated data). So do the final
     * check on size.
     */
    if VARSIZE_ANY(data) != expected_size {
        elog!(
            ERROR,
            "invalid MCV size %zu (expected %zu)",
            VARSIZE_ANY(data),
            expected_size
        );
    }

    /*
     * We need an array of Datum values for each dimension, so that we can
     * easily translate the uint16 indexes later. We also need a top-level
     * array of pointers to those per-dimension arrays.
     *
     * While allocating the arrays for dimensions, compute how much space we
     * need for a copy of the by-ref data, as we can't simply point to the
     * original values (it might go away).
     */
    datalen = 0; /* space for by-ref data */
    map = palloc_array::<*mut Datum>(ndims as Size);

    dim = 0;
    while dim < ndims {
        *map.offset(dim as isize) =
            palloc_array::<Datum>((*info.offset(dim as isize)).nvalues as Size);

        /* space needed for a copy of data for by-ref types */
        datalen = datalen.wrapping_add((*info.offset(dim as isize)).nbytes_aligned as Size);
        dim += 1;
    }

    /*
     * Now resize the MCV list so that the allocation includes all the data.
     *
     * Allocate space for a copy of the data, as we can't simply reference the
     * serialized data - it's not aligned properly, and it may disappear while
     * we're still using the MCV list, e.g. due to catcache release.
     *
     * We do care about alignment here, because we will allocate all the
     * pieces at once, but then use pointers to different parts.
     */
    mcvlen = MAXALIGN(offset_of!(MCVList, items) + (size_of::<MCVItem>() * nitems as Size));

    /* arrays of values and isnull flags for all MCV items */
    mcvlen += (nitems as Size) * MAXALIGN(size_of::<Datum>() * ndims as Size);
    mcvlen += (nitems as Size) * MAXALIGN(size_of::<bool>() * ndims as Size);

    /* we don't quite need to align this, but it makes some asserts easier */
    mcvlen = mcvlen.wrapping_add(MAXALIGN(datalen));

    /* now resize the deserialized MCV list, and compute pointers to parts */
    mcvlist = repalloc(mcvlist as *mut c_void, mcvlen) as *mut MCVList;

    /* pointer to the beginning of values/isnull arrays */
    valuesptr = (mcvlist as *mut c_char).add(MAXALIGN(
        offset_of!(MCVList, items) + (size_of::<MCVItem>() * nitems as Size),
    ));

    isnullptr = valuesptr.add((nitems as Size) * MAXALIGN(size_of::<Datum>() * ndims as Size));

    dataptr = isnullptr.add((nitems as Size) * MAXALIGN(size_of::<bool>() * ndims as Size));

    /*
     * Build mapping (index => value) for translating the serialized data into
     * the in-memory representation.
     */
    dim = 0;
    while dim < ndims {
        /* remember start position in the input array */
        let start: *mut c_char = ptr;
        let inf: *mut DimensionInfo = info.offset(dim as isize);
        let mapd: *mut Datum = *map.offset(dim as isize);

        if (*inf).typbyval {
            /* for by-val types we simply copy data into the mapping */
            i = 0;
            while i < (*inf).nvalues {
                let mut v: Datum = 0;

                memcpy(
                    &raw mut v as *mut c_void,
                    ptr as *const c_void,
                    (*inf).typlen as usize,
                );
                ptr = ptr.offset((*inf).typlen as isize);

                *mapd.offset(i as isize) = fetch_att(&raw const v, true, (*inf).typlen);

                /* no under/overflow of input array */
                Assert!(ptr <= start.wrapping_offset((*inf).nbytes as isize));
                i += 1;
            }
        } else {
            /* for by-ref types we need to also make a copy of the data */

            /* passed by reference, but fixed length (name, tid, ...) */
            if (*inf).typlen > 0 {
                i = 0;
                while i < (*inf).nvalues {
                    memcpy(
                        dataptr as *mut c_void,
                        ptr as *const c_void,
                        (*inf).typlen as usize,
                    );
                    ptr = ptr.offset((*inf).typlen as isize);

                    /* just point into the array */
                    *mapd.offset(i as isize) = PointerGetDatum(dataptr);
                    dataptr = dataptr.add(MAXALIGN((*inf).typlen as Size));
                    i += 1;
                }
            } else if (*inf).typlen == -1 {
                /* varlena */
                i = 0;
                while i < (*inf).nvalues {
                    let mut len: uint32 = 0; /* uninitialized in the C */

                    /* read the uint32 length */
                    memcpy(
                        &raw mut len as *mut c_void,
                        ptr as *const c_void,
                        size_of::<uint32>(),
                    );
                    ptr = ptr.add(size_of::<uint32>());

                    /* the length is data-only */
                    /* uint32 + int32 computed in uint32 */
                    SET_VARSIZE(dataptr, len.wrapping_add(VARHDRSZ as uint32) as Size);
                    memcpy(
                        VARDATA(dataptr) as *mut c_void,
                        ptr as *const c_void,
                        len as usize,
                    );
                    ptr = ptr.add(len as usize);

                    /* just point into the array */
                    *mapd.offset(i as isize) = PointerGetDatum(dataptr);

                    /* skip to place of the next deserialized value */
                    dataptr = dataptr.add(MAXALIGN(len.wrapping_add(VARHDRSZ as uint32) as Size));
                    i += 1;
                }
            } else if (*inf).typlen == -2 {
                /* cstring */
                i = 0;
                while i < (*inf).nvalues {
                    let mut len: uint32 = 0; /* uninitialized in the C */

                    memcpy(
                        &raw mut len as *mut c_void,
                        ptr as *const c_void,
                        size_of::<uint32>(),
                    );
                    ptr = ptr.add(size_of::<uint32>());

                    memcpy(dataptr as *mut c_void, ptr as *const c_void, len as usize);
                    ptr = ptr.add(len as usize);

                    /* just point into the array */
                    *mapd.offset(i as isize) = PointerGetDatum(dataptr);
                    dataptr = dataptr.add(MAXALIGN(len as Size));
                    i += 1;
                }
            }

            /* no under/overflow of input array */
            Assert!(ptr <= start.wrapping_offset((*inf).nbytes as isize));

            /* no overflow of the output mcv value */
            Assert!(dataptr <= (mcvlist as *mut c_char).wrapping_add(mcvlen));
        }

        /* check we consumed input data for this dimension exactly */
        Assert!(ptr == start.wrapping_offset((*inf).nbytes as isize));
        dim += 1;
    }

    /* we should have also filled the MCV list exactly */
    Assert!(dataptr == (mcvlist as *mut c_char).wrapping_add(mcvlen));

    /* deserialize the MCV items and translate the indexes to Datums */
    i = 0;
    while i < nitems {
        let item: *mut MCVItem = mcv_items(mcvlist, i as isize);

        (*item).values = valuesptr as *mut Datum;
        valuesptr = valuesptr.add(MAXALIGN(size_of::<Datum>() * ndims as Size));

        (*item).isnull = isnullptr as *mut bool;
        isnullptr = isnullptr.add(MAXALIGN(size_of::<bool>() * ndims as Size));

        memcpy(
            (*item).isnull as *mut c_void,
            ptr as *const c_void,
            size_of::<bool>() * ndims as Size,
        );
        ptr = ptr.add(size_of::<bool>() * ndims as Size);

        memcpy(
            &raw mut (*item).frequency as *mut c_void,
            ptr as *const c_void,
            size_of::<f64>(),
        );
        ptr = ptr.add(size_of::<f64>());

        memcpy(
            &raw mut (*item).base_frequency as *mut c_void,
            ptr as *const c_void,
            size_of::<f64>(),
        );
        ptr = ptr.add(size_of::<f64>());

        /* finally translate the indexes (for non-NULL only) */
        dim = 0;
        while dim < ndims {
            let mut index: uint16 = 0; /* uninitialized in the C */

            memcpy(
                &raw mut index as *mut c_void,
                ptr as *const c_void,
                size_of::<uint16>(),
            );
            ptr = ptr.add(size_of::<uint16>());

            if *(*item).isnull.offset(dim as isize) {
                dim += 1;
                continue;
            }

            *(*item).values.offset(dim as isize) =
                *(*map.offset(dim as isize)).offset(index as isize);
            dim += 1;
        }

        /* check we're not overflowing the input */
        Assert!(ptr <= endptr);
        i += 1;
    }

    /* check that we processed all the data */
    Assert!(ptr == endptr);

    /* release the buffers used for mapping */
    dim = 0;
    while dim < ndims {
        pfree(*map.offset(dim as isize) as *mut c_void);
        dim += 1;
    }

    pfree(map as *mut c_void);

    mcvlist
}

/*
 * SRF with details about buckets of a histogram:
 *
 * - item ID (0...nitems)
 * - values (string array)
 * - nulls only (boolean array)
 * - frequency (double precision)
 * - base_frequency (double precision)
 *
 * The input is the OID of the statistics, and there are no rows returned if
 * the statistics contains no histogram.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_stats_ext_mcvlist_items(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_stats_ext_mcvlist_items);
    let mut funcctx: *mut FuncCallContext;

    /* stuff done only on the first call of the function */
    if SRF_IS_FIRSTCALL(fcinfo) {
        let oldcontext: MemoryContext;
        let mcvlist: *mut MCVList;
        let mut tupdesc: TupleDesc = null_mut(); /* uninitialized in the C */

        /* create a function context for cross-call persistence */
        funcctx = SRF_FIRSTCALL_INIT(fcinfo);

        /* switch to memory context appropriate for multiple function calls */
        oldcontext = MemoryContextSwitchTo((*funcctx).multi_call_memory_ctx);

        mcvlist = statext_mcv_deserialize(PG_GETARG_BYTEA_P(fcinfo, 0));

        (*funcctx).user_fctx = mcvlist as *mut c_void;

        /* total number of tuples to be returned */
        (*funcctx).max_calls = 0;
        if !(*funcctx).user_fctx.is_null() {
            (*funcctx).max_calls = (*mcvlist).nitems as uint64;
        }

        /* Build a tuple descriptor for our result type */
        if get_call_result_type(fcinfo, null_mut(), &raw mut tupdesc) != TYPEFUNC_COMPOSITE {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!(
                    "function returning record called in context that cannot accept type record"
                )
            );
        }
        tupdesc = BlessTupleDesc(tupdesc);

        /*
         * generate attribute metadata needed later to produce tuples from raw
         * C strings
         */
        (*funcctx).attinmeta = TupleDescGetAttInMetadata(tupdesc);

        MemoryContextSwitchTo(oldcontext);
    }

    /* stuff done on every call of the function */
    funcctx = SRF_PERCALL_SETUP(fcinfo);

    if (*funcctx).call_cntr < (*funcctx).max_calls {
        /* do when there is more
         * left to send */
        let mut values: [Datum; 5] = [0; 5]; /* uninitialized in the C */
        let mut nulls: [bool; 5] = [false; 5]; /* uninitialized in the C */
        let tuple: HeapTuple;
        let result: Datum;
        let mut astate_values: *mut ArrayBuildState = null_mut();
        let mut astate_nulls: *mut ArrayBuildState = null_mut();

        let mut i: c_int;
        let mcvlist: *mut MCVList;
        let item: *mut MCVItem;

        mcvlist = (*funcctx).user_fctx as *mut MCVList;

        Assert!((*funcctx).call_cntr < (*mcvlist).nitems as uint64);

        item = mcv_items(mcvlist, (*funcctx).call_cntr as isize);

        i = 0;
        while i < (*mcvlist).ndimensions as c_int {
            astate_nulls = accumArrayResult(
                astate_nulls,
                BoolGetDatum(*(*item).isnull.offset(i as isize)),
                false,
                BOOLOID as Oid,
                CurrentMemoryContext,
            );

            if !*(*item).isnull.offset(i as isize) {
                let mut isvarlena: bool = false;
                let mut outfunc: Oid = InvalidOid;
                let mut fmgrinfo: MaybeUninit<FmgrInfo> = MaybeUninit::uninit();
                let val: Datum;
                let txt: *mut text;

                /* lookup output func for the type */
                getTypeOutputInfo(
                    *mcv_types(mcvlist, i as isize),
                    &raw mut outfunc,
                    &raw mut isvarlena,
                );
                fmgr_info(outfunc, fmgrinfo.as_mut_ptr());

                val = FunctionCall1(fmgrinfo.as_mut_ptr(), *(*item).values.offset(i as isize));
                txt = cstring_to_text(DatumGetPointer(val) as *const c_char);

                astate_values = accumArrayResult(
                    astate_values,
                    PointerGetDatum(txt),
                    false,
                    TEXTOID as Oid,
                    CurrentMemoryContext,
                );
            } else {
                astate_values = accumArrayResult(
                    astate_values,
                    0 as Datum,
                    true,
                    TEXTOID as Oid,
                    CurrentMemoryContext,
                );
            }
            i += 1;
        }

        values[0] = Int32GetDatum((*funcctx).call_cntr as int32);
        values[1] = makeArrayResult(astate_values, CurrentMemoryContext);
        values[2] = makeArrayResult(astate_nulls, CurrentMemoryContext);
        values[3] = Float8GetDatum((*item).frequency);
        values[4] = Float8GetDatum((*item).base_frequency);

        /* no NULLs in the tuple */
        memset(nulls.as_mut_ptr() as *mut c_void, 0, size_of::<[bool; 5]>());

        /* build a tuple */
        tuple = heap_form_tuple(
            (*(*funcctx).attinmeta).tupdesc,
            values.as_ptr(),
            nulls.as_ptr(),
        );

        /* make the tuple into a datum */
        result = HeapTupleGetDatum(tuple);

        SRF_RETURN_NEXT!(fcinfo, funcctx, result);
    } else {
        /* do when there is no more left */
        SRF_RETURN_DONE!(fcinfo, funcctx);
    }
}

/*
 * pg_mcv_list_in		- input routine for type pg_mcv_list.
 *
 * pg_mcv_list is real enough to be a table column, but it has no operations
 * of its own, and disallows input too
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn pg_mcv_list_in(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_mcv_list_in);
    /*
     * pg_mcv_list stores the data in binary form and parsing text input is
     * not needed, so disallow this.
     */
    ereport!(
        ERROR,
        errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
        errmsg!("cannot accept a value of type %s", c"pg_mcv_list".as_ptr())
    );

    /* PG_RETURN_VOID(); keep compiler quiet */
}

/*
 * pg_mcv_list_out		- output routine for type pg_mcv_list.
 *
 * MCV lists are serialized into a bytea value, so we simply call byteaout()
 * to serialize the value into text. But it'd be nice to serialize that into
 * a meaningful representation (e.g. for inspection by people).
 *
 * XXX This should probably return something meaningful, similar to what
 * pg_dependencies_out does. Not sure how to deal with the deduplicated
 * values, though - do we want to expand that or not?
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_mcv_list_out(fcinfo: FunctionCallInfo) -> Datum {
    byteaout(fcinfo)
}

/*
 * pg_mcv_list_recv		- binary input routine for type pg_mcv_list.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn pg_mcv_list_recv(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_mcv_list_recv);
    ereport!(
        ERROR,
        errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
        errmsg!("cannot accept a value of type %s", c"pg_mcv_list".as_ptr())
    );

    /* PG_RETURN_VOID(); keep compiler quiet */
}

/*
 * pg_mcv_list_send		- binary output routine for type pg_mcv_list.
 *
 * MCV lists are serialized in a bytea value (although the type is named
 * differently), so let's just send that.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_mcv_list_send(fcinfo: FunctionCallInfo) -> Datum {
    byteasend(fcinfo)
}

/*
 * match the attribute/expression to a dimension of the statistic
 *
 * Returns the zero-based index of the matching statistics dimension.
 * Optionally determines the collation.
 */
unsafe fn mcv_match_expression(
    expr: *mut Node,
    keys: *mut Bitmapset,
    exprs: *mut List,
    collid: *mut Oid,
) -> c_int {
    pg_func!(mcv_match_expression);
    let mut idx: c_int;

    if IsA(expr, T_Var) {
        /* simple Var, so just lookup using varattno */
        let var: *mut Var = expr as *mut Var;

        if !collid.is_null() {
            *collid = (*var).varcollid;
        }

        idx = bms_member_index(keys, (*var).varattno as c_int);

        if idx < 0 {
            elog!(ERROR, "variable not found in statistics object");
        }
    } else {
        /* expression - lookup in stats expressions */
        let mut lc: *mut ListCell;

        if !collid.is_null() {
            *collid = exprCollation(expr);
        }

        /* expressions are stored after the simple columns */
        idx = bms_num_members(keys);
        foreach!(lc, exprs, {
            let stat_expr: *mut Node = *lfirst(lc) as *mut Node;

            if equal(expr as *const c_void, stat_expr as *const c_void) {
                break;
            }

            idx += 1;
        });

        if lc.is_null() {
            elog!(ERROR, "expression not found in statistics object");
        }
    }

    idx
}

/*
 * mcv_get_match_bitmap
 *	Evaluate clauses using the MCV list, and update the match bitmap.
 *
 * A match bitmap keeps match/mismatch status for each MCV item, and we
 * update it based on additional clauses. We also use it to skip items
 * that can't possibly match (e.g. item marked as "mismatch" can't change
 * to "match" when evaluating AND clause list).
 *
 * The function also returns a flag indicating whether there was an
 * equality condition for all attributes, the minimum frequency in the MCV
 * list, and a total MCV frequency (sum of frequencies for all items).
 *
 * XXX Currently the match bitmap uses a bool for each MCV item, which is
 * somewhat wasteful as we could do with just a single bit, thus reducing
 * the size to ~1/8. It would also allow us to combine bitmaps simply using
 * & and |, which should be faster than min/max. The bitmaps are fairly
 * small, though (thanks to the cap on the MCV list size).
 */
#[allow(clippy::only_used_in_recursion)] /* root, as in the C */
unsafe fn mcv_get_match_bitmap(
    root: *mut PlannerInfo,
    clauses: *mut List,
    keys: *mut Bitmapset,
    exprs: *mut List,
    mcvlist: *mut MCVList,
    is_or: bool,
) -> *mut bool {
    pg_func!(mcv_get_match_bitmap);
    let mut l: *mut ListCell;
    let matches: *mut bool;

    /* The bitmap may be partially built. */
    Assert!(!clauses.is_null());
    Assert!(!mcvlist.is_null());
    Assert!((*mcvlist).nitems > 0);
    Assert!((*mcvlist).nitems <= STATS_MCVLIST_MAX_ITEMS as uint32);

    matches = palloc_array::<bool>((*mcvlist).nitems as Size);
    memset(
        matches as *mut c_void,
        (!is_or) as c_int,
        size_of::<bool>() * (*mcvlist).nitems as Size,
    );

    /*
     * Loop through the list of clauses, and for each of them evaluate all the
     * MCV items not yet eliminated by the preceding clauses.
     */
    foreach!(l, clauses, {
        let mut clause: *mut Node = *lfirst(l) as *mut Node;

        /* if it's a RestrictInfo, then extract the clause */
        if IsA(clause, T_RestrictInfo) {
            clause = (*(clause as *mut RestrictInfo)).clause as *mut Node;
        }

        /*
         * Handle the various types of clauses - OpClause, NullTest and
         * AND/OR/NOT
         */
        if is_opclause(clause) {
            let expr: *mut OpExpr = clause as *mut OpExpr;
            let mut opproc: MaybeUninit<FmgrInfo> = MaybeUninit::uninit();

            /* valid only after examine_opclause_args returns true */
            let mut clause_expr: *mut Node = null_mut();
            let mut cst: *mut Const = null_mut();
            let mut expronleft: bool = false;
            let idx: c_int;
            let mut collid: Oid = InvalidOid; /* uninitialized in the C */

            fmgr_info(get_opcode((*expr).opno), opproc.as_mut_ptr());

            /* extract the var/expr and const from the expression */
            if !examine_opclause_args(
                (*expr).args,
                &raw mut clause_expr,
                &raw mut cst,
                &raw mut expronleft,
            ) {
                elog!(ERROR, "incompatible clause");
            }

            /* match the attribute/expression to a dimension of the statistic */
            idx = mcv_match_expression(clause_expr, keys, exprs, &raw mut collid);

            /*
             * Walk through the MCV items and evaluate the current clause. We
             * can skip items that were already ruled out, and terminate if
             * there are no remaining MCV items that might possibly match.
             */
            let mut i: c_int = 0;
            while (i as uint32) < (*mcvlist).nitems {
                let mut match_: bool = true;
                let item: *mut MCVItem = mcv_items(mcvlist, i as isize);

                Assert!(idx >= 0);

                /*
                 * When the MCV item or the Const value is NULL we can treat
                 * this as a mismatch. We must not call the operator because
                 * of strictness.
                 */
                if *(*item).isnull.offset(idx as isize) || (*cst).constisnull {
                    *matches.offset(i as isize) =
                        RESULT_MERGE(*matches.offset(i as isize), is_or, false);
                    i += 1;
                    continue;
                }

                /*
                 * Skip MCV items that can't change result in the bitmap. Once
                 * the value gets false for AND-lists, or true for OR-lists,
                 * we don't need to look at more clauses.
                 */
                if RESULT_IS_FINAL(*matches.offset(i as isize), is_or) {
                    i += 1;
                    continue;
                }

                /*
                 * First check whether the constant is below the lower
                 * boundary (in that case we can skip the bucket, because
                 * there's no overlap).
                 *
                 * We don't store collations used to build the statistics, but
                 * we can use the collation for the attribute itself, as
                 * stored in varcollid. We do reset the statistics after a
                 * type change (including collation change), so this is OK.
                 * For expressions, we use the collation extracted from the
                 * expression itself.
                 */
                if expronleft {
                    match_ = DatumGetBool(FunctionCall2Coll(
                        opproc.as_mut_ptr(),
                        collid,
                        *(*item).values.offset(idx as isize),
                        (*cst).constvalue,
                    ));
                } else {
                    match_ = DatumGetBool(FunctionCall2Coll(
                        opproc.as_mut_ptr(),
                        collid,
                        (*cst).constvalue,
                        *(*item).values.offset(idx as isize),
                    ));
                }

                /* update the match bitmap with the result */
                *matches.offset(i as isize) =
                    RESULT_MERGE(*matches.offset(i as isize), is_or, match_);
                i += 1;
            }
        } else if IsA(clause, T_ScalarArrayOpExpr) {
            let expr: *mut ScalarArrayOpExpr = clause as *mut ScalarArrayOpExpr;
            let mut opproc: MaybeUninit<FmgrInfo> = MaybeUninit::uninit();

            /* valid only after examine_opclause_args returns true */
            let mut clause_expr: *mut Node = null_mut();
            let mut cst: *mut Const = null_mut();
            let mut expronleft: bool = false;
            let mut collid: Oid = InvalidOid; /* uninitialized in the C */
            let idx: c_int;

            /* array evaluation */
            let arrayval: *mut ArrayType;
            let mut elmlen: int16 = 0; /* uninitialized in the C */
            let mut elmbyval: bool = false; /* uninitialized in the C */
            let mut elmalign: c_char = 0; /* uninitialized in the C */
            let mut num_elems: c_int = 0; /* uninitialized in the C */
            let mut elem_values: *mut Datum = null_mut(); /* uninitialized in the C */
            let mut elem_nulls: *mut bool = null_mut(); /* uninitialized in the C */

            fmgr_info(get_opcode((*expr).opno), opproc.as_mut_ptr());

            /* extract the var/expr and const from the expression */
            if !examine_opclause_args(
                (*expr).args,
                &raw mut clause_expr,
                &raw mut cst,
                &raw mut expronleft,
            ) {
                elog!(ERROR, "incompatible clause");
            }

            /* We expect Var on left */
            if !expronleft {
                elog!(ERROR, "incompatible clause");
            }

            /*
             * Deconstruct the array constant, unless it's NULL (we'll cover
             * that case below)
             */
            if !(*cst).constisnull {
                arrayval = DatumGetArrayTypeP((*cst).constvalue);
                get_typlenbyvalalign(
                    ARR_ELEMTYPE(arrayval),
                    &raw mut elmlen,
                    &raw mut elmbyval,
                    &raw mut elmalign,
                );
                deconstruct_array(
                    arrayval,
                    ARR_ELEMTYPE(arrayval),
                    elmlen as c_int,
                    elmbyval,
                    elmalign,
                    &raw mut elem_values,
                    &raw mut elem_nulls,
                    &raw mut num_elems,
                );
            }

            /* match the attribute/expression to a dimension of the statistic */
            idx = mcv_match_expression(clause_expr, keys, exprs, &raw mut collid);

            /*
             * Walk through the MCV items and evaluate the current clause. We
             * can skip items that were already ruled out, and terminate if
             * there are no remaining MCV items that might possibly match.
             */
            let mut i: c_int = 0;
            while (i as uint32) < (*mcvlist).nitems {
                let mut j: c_int;
                let mut match_: bool = !(*expr).useOr;
                let item: *mut MCVItem = mcv_items(mcvlist, i as isize);

                /*
                 * When the MCV item or the Const value is NULL we can treat
                 * this as a mismatch. We must not call the operator because
                 * of strictness.
                 */
                if *(*item).isnull.offset(idx as isize) || (*cst).constisnull {
                    *matches.offset(i as isize) =
                        RESULT_MERGE(*matches.offset(i as isize), is_or, false);
                    i += 1;
                    continue;
                }

                /*
                 * Skip MCV items that can't change result in the bitmap. Once
                 * the value gets false for AND-lists, or true for OR-lists,
                 * we don't need to look at more clauses.
                 */
                if RESULT_IS_FINAL(*matches.offset(i as isize), is_or) {
                    i += 1;
                    continue;
                }

                j = 0;
                while j < num_elems {
                    let elem_value: Datum = *elem_values.offset(j as isize);
                    let elem_isnull: bool = *elem_nulls.offset(j as isize);
                    let elem_match: bool;

                    /* NULL values always evaluate as not matching. */
                    if elem_isnull {
                        match_ = RESULT_MERGE(match_, (*expr).useOr, false);
                        j += 1;
                        continue;
                    }

                    /*
                     * Stop evaluating the array elements once we reach a
                     * matching value that can't change - ALL() is the same as
                     * AND-list, ANY() is the same as OR-list.
                     */
                    if RESULT_IS_FINAL(match_, (*expr).useOr) {
                        break;
                    }

                    elem_match = DatumGetBool(FunctionCall2Coll(
                        opproc.as_mut_ptr(),
                        collid,
                        *(*item).values.offset(idx as isize),
                        elem_value,
                    ));

                    match_ = RESULT_MERGE(match_, (*expr).useOr, elem_match);
                    j += 1;
                }

                /* update the match bitmap with the result */
                *matches.offset(i as isize) =
                    RESULT_MERGE(*matches.offset(i as isize), is_or, match_);
                i += 1;
            }
        } else if IsA(clause, T_NullTest) {
            let expr: *mut NullTest = clause as *mut NullTest;
            let clause_expr: *mut Node = (*expr).arg as *mut Node;

            /* match the attribute/expression to a dimension of the statistic */
            let idx: c_int = mcv_match_expression(clause_expr, keys, exprs, null_mut());

            /*
             * Walk through the MCV items and evaluate the current clause. We
             * can skip items that were already ruled out, and terminate if
             * there are no remaining MCV items that might possibly match.
             */
            let mut i: c_int = 0;
            while (i as uint32) < (*mcvlist).nitems {
                let mut match_: bool = false; /* assume mismatch */
                let item: *mut MCVItem = mcv_items(mcvlist, i as isize);

                /* if the clause mismatches the MCV item, update the bitmap */
                match (*expr).nulltesttype {
                    IS_NULL => {
                        match_ = if *(*item).isnull.offset(idx as isize) {
                            true
                        } else {
                            match_
                        };
                    }

                    IS_NOT_NULL => {
                        match_ = if !*(*item).isnull.offset(idx as isize) {
                            true
                        } else {
                            match_
                        };
                    }
                    _ => {}
                }

                /* now, update the match bitmap, depending on OR/AND type */
                *matches.offset(i as isize) =
                    RESULT_MERGE(*matches.offset(i as isize), is_or, match_);
                i += 1;
            }
        } else if is_orclause(clause) || is_andclause(clause) {
            /* AND/OR clause, with all subclauses being compatible */

            let mut i: c_int;
            let bool_clause: *mut BoolExpr = clause as *mut BoolExpr;
            let bool_clauses: *mut List = (*bool_clause).args;

            /* match/mismatch bitmap for each MCV item */
            #[allow(unused_assignments)] /* the C initializes it, then assigns it */
            let mut bool_matches: *mut bool = null_mut();

            Assert!(!bool_clauses.is_null());
            Assert!(list_length(bool_clauses) >= 2);

            /* build the match bitmap for the OR-clauses */
            bool_matches = mcv_get_match_bitmap(
                root,
                bool_clauses,
                keys,
                exprs,
                mcvlist,
                is_orclause(clause),
            );

            /*
             * Merge the bitmap produced by mcv_get_match_bitmap into the
             * current one. We need to consider if we're evaluating AND or OR
             * condition when merging the results.
             */
            i = 0;
            while (i as uint32) < (*mcvlist).nitems {
                *matches.offset(i as isize) = RESULT_MERGE(
                    *matches.offset(i as isize),
                    is_or,
                    *bool_matches.offset(i as isize),
                );
                i += 1;
            }

            pfree(bool_matches as *mut c_void);
        } else if is_notclause(clause) {
            /* NOT clause, with all subclauses compatible */

            let mut i: c_int;
            let not_clause: *mut BoolExpr = clause as *mut BoolExpr;
            let not_args: *mut List = (*not_clause).args;

            /* match/mismatch bitmap for each MCV item */
            #[allow(unused_assignments)] /* the C initializes it, then assigns it */
            let mut not_matches: *mut bool = null_mut();

            Assert!(!not_args.is_null());
            Assert!(list_length(not_args) == 1);

            /* build the match bitmap for the NOT-clause */
            not_matches = mcv_get_match_bitmap(root, not_args, keys, exprs, mcvlist, false);

            /*
             * Merge the bitmap produced by mcv_get_match_bitmap into the
             * current one. We're handling a NOT clause, so invert the result
             * before merging it into the global bitmap.
             */
            i = 0;
            while (i as uint32) < (*mcvlist).nitems {
                *matches.offset(i as isize) = RESULT_MERGE(
                    *matches.offset(i as isize),
                    is_or,
                    !*not_matches.offset(i as isize),
                );
                i += 1;
            }

            pfree(not_matches as *mut c_void);
        } else if IsA(clause, T_Var) {
            /* Var (has to be a boolean Var, possibly from below NOT) */

            let var: *mut Var = clause as *mut Var;

            /* match the attribute to a dimension of the statistic */
            let idx: c_int = bms_member_index(keys, (*var).varattno as c_int);

            Assert!((*var).vartype == BOOLOID as Oid);

            /*
             * Walk through the MCV items and evaluate the current clause. We
             * can skip items that were already ruled out, and terminate if
             * there are no remaining MCV items that might possibly match.
             */
            let mut i: c_int = 0;
            while (i as uint32) < (*mcvlist).nitems {
                let item: *mut MCVItem = mcv_items(mcvlist, i as isize);
                let mut match_: bool = false;

                /* if the item is NULL, it's a mismatch */
                if !*(*item).isnull.offset(idx as isize)
                    && DatumGetBool(*(*item).values.offset(idx as isize))
                {
                    match_ = true;
                }

                /* update the result bitmap */
                *matches.offset(i as isize) =
                    RESULT_MERGE(*matches.offset(i as isize), is_or, match_);
                i += 1;
            }
        } else {
            /* Otherwise, it must be a bare boolean-returning expression */
            let idx: c_int;

            /* match the expression to a dimension of the statistic */
            idx = mcv_match_expression(clause, keys, exprs, null_mut());

            /*
             * Walk through the MCV items and evaluate the current clause. We
             * can skip items that were already ruled out, and terminate if
             * there are no remaining MCV items that might possibly match.
             */
            let mut i: c_int = 0;
            while (i as uint32) < (*mcvlist).nitems {
                let match_: bool;
                let item: *mut MCVItem = mcv_items(mcvlist, i as isize);

                /* "match" just means it's bool TRUE */
                match_ = !*(*item).isnull.offset(idx as isize)
                    && DatumGetBool(*(*item).values.offset(idx as isize));

                /* now, update the match bitmap, depending on OR/AND type */
                *matches.offset(i as isize) =
                    RESULT_MERGE(*matches.offset(i as isize), is_or, match_);
                i += 1;
            }
        }
    });

    matches
}

/*
 * mcv_combine_selectivities
 * 		Combine per-column and multi-column MCV selectivity estimates.
 *
 * simple_sel is a "simple" selectivity estimate (produced without using any
 * extended statistics, essentially assuming independence of columns/clauses).
 *
 * mcv_sel and mcv_basesel are sums of the frequencies and base frequencies of
 * all matching MCV items.  The difference (mcv_sel - mcv_basesel) is then
 * essentially interpreted as a correction to be added to simple_sel, as
 * described below.
 *
 * mcv_totalsel is the sum of the frequencies of all MCV items (not just the
 * matching ones).  This is used as an upper bound on the portion of the
 * selectivity estimates not covered by the MCV statistics.
 *
 * Note: While simple and base selectivities are defined in a quite similar
 * way, the values are computed differently and are not therefore equal. The
 * simple selectivity is computed as a product of per-clause estimates, while
 * the base selectivity is computed by adding up base frequencies of matching
 * items of the multi-column MCV list. So the values may differ for two main
 * reasons - (a) the MCV list may not cover 100% of the data and (b) some of
 * the MCV items did not match the estimated clauses.
 *
 * As both (a) and (b) reduce the base selectivity value, it generally holds
 * that (simple_sel >= mcv_basesel). If the MCV list covers all the data, the
 * values may be equal.
 *
 * So, other_sel = (simple_sel - mcv_basesel) is an estimate for the part not
 * covered by the MCV list, and (mcv_sel - mcv_basesel) may be seen as a
 * correction for the part covered by the MCV list. Those two statements are
 * actually equivalent.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mcv_combine_selectivities(
    simple_sel: Selectivity,
    mcv_sel: Selectivity,
    mcv_basesel: Selectivity,
    mcv_totalsel: Selectivity,
) -> Selectivity {
    let mut other_sel: Selectivity;
    let mut sel: Selectivity;

    /* estimated selectivity of values not covered by MCV matches */
    other_sel = simple_sel - mcv_basesel;
    CLAMP_PROBABILITY(&raw mut other_sel);

    /* this non-MCV selectivity cannot exceed 1 - mcv_totalsel */
    if other_sel > 1.0 - mcv_totalsel {
        other_sel = 1.0 - mcv_totalsel;
    }

    /* overall selectivity is the sum of the MCV and non-MCV parts */
    sel = mcv_sel + other_sel;
    CLAMP_PROBABILITY(&raw mut sel);

    sel
}

/*
 * mcv_clauselist_selectivity
 *		Use MCV statistics to estimate the selectivity of an implicitly-ANDed
 *		list of clauses.
 *
 * This determines which MCV items match every clause in the list and returns
 * the sum of the frequencies of those items.
 *
 * In addition, it returns the sum of the base frequencies of each of those
 * items (that is the sum of the selectivities that each item would have if
 * the columns were independent of one another), and the total selectivity of
 * all the MCV items (not just the matching ones).  These are expected to be
 * used together with a "simple" selectivity estimate (one based only on
 * per-column statistics) to produce an overall selectivity estimate that
 * makes use of both per-column and multi-column statistics --- see
 * mcv_combine_selectivities().
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn mcv_clauselist_selectivity(
    root: *mut PlannerInfo,
    stat: *mut StatisticExtInfo,
    clauses: *mut List,
    varRelid: c_int,
    jointype: JoinType,
    sjinfo: *mut SpecialJoinInfo,
    rel: *mut RelOptInfo,
    basesel: *mut Selectivity,
    totalsel: *mut Selectivity,
) -> Selectivity {
    let mut i: c_int;
    let mcv: *mut MCVList;
    let mut s: Selectivity = 0.0;
    let rte: *mut RangeTblEntry = *(*root).simple_rte_array.offset((*rel).relid as isize);

    /* match/mismatch bitmap for each MCV item */
    #[allow(unused_assignments)] /* the C initializes it, then assigns it */
    let mut matches: *mut bool = null_mut();

    /* load the MCV list stored in the statistics object */
    mcv = statext_mcv_load((*stat).statOid, (*rte).inh);

    /* build a match bitmap for the clauses */
    matches = mcv_get_match_bitmap(root, clauses, (*stat).keys, (*stat).exprs, mcv, false);

    /* sum frequencies for all the matching MCV items */
    *basesel = 0.0;
    *totalsel = 0.0;
    i = 0;
    while (i as uint32) < (*mcv).nitems {
        *totalsel += (*mcv_items(mcv, i as isize)).frequency;

        if *matches.offset(i as isize) {
            *basesel += (*mcv_items(mcv, i as isize)).base_frequency;
            s += (*mcv_items(mcv, i as isize)).frequency;
        }
        i += 1;
    }

    s
}

/*
 * mcv_clause_selectivity_or
 *		Use MCV statistics to estimate the selectivity of a clause that
 *		appears in an ORed list of clauses.
 *
 * As with mcv_clauselist_selectivity() this determines which MCV items match
 * the clause and returns both the sum of the frequencies and the sum of the
 * base frequencies of those items, as well as the sum of the frequencies of
 * all MCV items (not just the matching ones) so that this information can be
 * used by mcv_combine_selectivities() to produce a selectivity estimate that
 * makes use of both per-column and multi-column statistics.
 *
 * Additionally, we return information to help compute the overall selectivity
 * of the ORed list of clauses assumed to contain this clause.  This function
 * is intended to be called for each clause in the ORed list of clauses,
 * allowing the overall selectivity to be computed using the following
 * algorithm:
 *
 * Suppose P[n] = P(C[1] OR C[2] OR ... OR C[n]) is the combined selectivity
 * of the first n clauses in the list.  Then the combined selectivity taking
 * into account the next clause C[n+1] can be written as
 *
 *		P[n+1] = P[n] + P(C[n+1]) - P((C[1] OR ... OR C[n]) AND C[n+1])
 *
 * The final term above represents the overlap between the clauses examined so
 * far and the (n+1)'th clause.  To estimate its selectivity, we track the
 * match bitmap for the ORed list of clauses examined so far and examine its
 * intersection with the match bitmap for the (n+1)'th clause.
 *
 * We then also return the sums of the MCV item frequencies and base
 * frequencies for the match bitmap intersection corresponding to the overlap
 * term above, so that they can be combined with a simple selectivity estimate
 * for that term.
 *
 * The parameter "or_matches" is an in/out parameter tracking the match bitmap
 * for the clauses examined so far.  The caller is expected to set it to NULL
 * the first time it calls this function.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mcv_clause_selectivity_or(
    root: *mut PlannerInfo,
    stat: *mut StatisticExtInfo,
    mcv: *mut MCVList,
    clause: *mut Node,
    or_matches: *mut *mut bool,
    basesel: *mut Selectivity,
    overlap_mcvsel: *mut Selectivity,
    overlap_basesel: *mut Selectivity,
    totalsel: *mut Selectivity,
) -> Selectivity {
    let mut s: Selectivity = 0.0;
    let new_matches: *mut bool;
    let mut i: c_int;

    /* build the OR-matches bitmap, if not built already */
    if (*or_matches).is_null() {
        *or_matches = palloc0_array::<bool>((*mcv).nitems as Size);
    }

    /* build the match bitmap for the new clause */
    new_matches = mcv_get_match_bitmap(
        root,
        list_make1(clause),
        (*stat).keys,
        (*stat).exprs,
        mcv,
        false,
    );

    /*
     * Sum the frequencies for all the MCV items matching this clause and also
     * those matching the overlap between this clause and any of the preceding
     * clauses as described above.
     */
    *basesel = 0.0;
    *overlap_mcvsel = 0.0;
    *overlap_basesel = 0.0;
    *totalsel = 0.0;
    i = 0;
    while (i as uint32) < (*mcv).nitems {
        *totalsel += (*mcv_items(mcv, i as isize)).frequency;

        if *new_matches.offset(i as isize) {
            s += (*mcv_items(mcv, i as isize)).frequency;
            *basesel += (*mcv_items(mcv, i as isize)).base_frequency;

            if *(*or_matches).offset(i as isize) {
                *overlap_mcvsel += (*mcv_items(mcv, i as isize)).frequency;
                *overlap_basesel += (*mcv_items(mcv, i as isize)).base_frequency;
            }
        }

        /* update the OR-matches bitmap for the next clause */
        *(*or_matches).offset(i as isize) =
            *(*or_matches).offset(i as isize) || *new_matches.offset(i as isize);
        i += 1;
    }

    pfree(new_matches as *mut c_void);

    s
}

/*
 * Free allocations of a MCVList.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn statext_mcv_free(mcvlist: *mut MCVList) {
    let mut i: c_int = 0;
    while (i as uint32) < (*mcvlist).nitems {
        let item: *mut MCVItem = mcv_items(mcvlist, i as isize);

        pfree((*item).values as *mut c_void);
        pfree((*item).isnull as *mut c_void);
        i += 1;
    }
    pfree(mcvlist as *mut c_void);
}

/*
 * Create the MCV composite datum, which is a serialization of an array of
 * MCVItems.
 *
 * The inputs consist of four separate arrays of equal length "numitems"
 * (mcv_elems, mcv_nulls, freqs and base_freqs) that form the basics of
 * what is stored in the catalogs.  These form an array of composite
 * records defined by the three atttypX arrays of equal length "numattrs".
 *
 * If any data element fails to convert to the input type specified for that
 * attribute, then function will return a NULL Datum if elevel < ERROR.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn statext_mcv_import(
    elevel: c_int,
    numattrs: c_int,
    atttypids: *mut Oid,
    atttypmods: *mut int32,
    atttypcolls: *mut Oid,
    nitems: c_int,
    mcv_elems: *mut Datum,
    mcv_nulls: *mut bool,
    freqs: *mut float8,
    base_freqs: *mut float8,
) -> Datum {
    pg_func!(statext_mcv_import);
    let mcvlist: *mut MCVList;
    let bytes: *mut bytea;
    let vastats: *mut *mut VacAttrStats;

    /*
     * Allocate the MCV list structure, set the global parameters.
     */
    mcvlist = palloc0(
        offset_of!(MCVList, items).wrapping_add(size_of::<MCVItem>().wrapping_mul(nitems as Size)),
    ) as *mut MCVList;

    (*mcvlist).magic = STATS_MCV_MAGIC as uint32;
    (*mcvlist).type_ = STATS_MCV_TYPE_BASIC as uint32;
    (*mcvlist).ndimensions = numattrs as AttrNumber;
    (*mcvlist).nitems = nitems as uint32;

    'error: {
        /* Set the values for the 1-D arrays and allocate space for the 2-D arrays */
        let mut i: c_int = 0;
        while i < nitems {
            let item: *mut MCVItem = mcv_items(mcvlist, i as isize);

            (*item).frequency = *freqs.offset(i as isize);
            (*item).base_frequency = *base_freqs.offset(i as isize);
            (*item).values = palloc0_array::<Datum>(numattrs as Size);
            (*item).isnull = palloc0_array::<bool>(numattrs as Size);
            i += 1;
        }

        /*
         * Walk through each dimension, determine the input function for that
         * type, and then attempt to convert all values in that column via that
         * function.  We approach this column-wise because it is simpler to deal
         * with one input function at time, and possibly more cache-friendly.
         */
        let mut j: c_int = 0;
        while j < numattrs {
            let mut finfo: MaybeUninit<FmgrInfo> = MaybeUninit::uninit();
            let mut ioparam: Oid = InvalidOid; /* uninitialized in the C */
            let mut infunc: Oid = InvalidOid; /* uninitialized in the C */
            let mut index: c_int = j;

            getTypeInputInfo(
                *atttypids.offset(j as isize),
                &raw mut infunc,
                &raw mut ioparam,
            );
            fmgr_info(infunc, finfo.as_mut_ptr());

            /* store info about data type OIDs */
            *mcv_types(mcvlist, j as isize) = *atttypids.offset(j as isize);

            let mut i: c_int = 0;
            while i < nitems {
                let item: *mut MCVItem = mcv_items(mcvlist, i as isize);

                if *mcv_nulls.offset(index as isize) {
                    /* NULL value detected, hence no input to process */
                    *(*item).values.offset(j as isize) = 0 as Datum;
                    *(*item).isnull.offset(j as isize) = true;
                } else {
                    let s: *mut c_char = TextDatumGetCString(*mcv_elems.offset(index as isize));
                    let mut escontext: ErrorSaveContext = ErrorSaveContext {
                        type_: T_ErrorSaveContext,
                        error_occurred: false,
                        details_wanted: false,
                        error_data: null_mut(),
                    };

                    if !InputFunctionCallSafe(
                        finfo.as_mut_ptr(),
                        s,
                        ioparam,
                        *atttypmods.offset(j as isize),
                        &raw mut escontext as *mut Node,
                        (*item).values.offset(j as isize),
                    ) {
                        ereport!(
                            elevel,
                            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                            errmsg!("could not parse MCV element \"%s\": incorrect value", s)
                        );
                        pfree(s as *mut c_void);
                        break 'error;
                    }

                    pfree(s as *mut c_void);
                }

                index = index.wrapping_add(numattrs);
                i += 1;
            }
            j += 1;
        }

        /*
         * The function statext_mcv_serialize() requires an array of pointers to
         * VacAttrStats records, but only a few fields within those records have
         * to be filled out.
         */
        vastats = palloc0_array::<*mut VacAttrStats>(numattrs as Size);

        let mut i: c_int = 0;
        while i < numattrs {
            let typid: Oid = *atttypids.offset(i as isize);
            let typtuple: HeapTuple;

            typtuple = SearchSysCacheCopy1(TYPEOID, ObjectIdGetDatum(typid));

            if !HeapTupleIsValid(typtuple) {
                elog!(ERROR, "cache lookup failed for type %u", typid);
            }

            *vastats.offset(i as isize) = palloc0_object::<VacAttrStats>();

            (**vastats.offset(i as isize)).attrtype = GETSTRUCT(typtuple) as Form_pg_type;
            (**vastats.offset(i as isize)).attrtypid = typid;
            (**vastats.offset(i as isize)).attrcollid = *atttypcolls.offset(i as isize);
            i += 1;
        }

        bytes = statext_mcv_serialize(mcvlist, vastats);

        let mut i: c_int = 0;
        while i < numattrs {
            pfree(*vastats.offset(i as isize) as *mut c_void);
            i += 1;
        }
        pfree(vastats as *mut c_void);

        pfree(mcv_elems as *mut c_void);
        pfree(mcv_nulls as *mut c_void);

        if bytes.is_null() {
            ereport!(
                elevel,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("could not import MCV list")
            );
            break 'error;
        }

        return PointerGetDatum(bytes);
    }

    /* error: */
    statext_mcv_free(mcvlist);
    0 as Datum
}
