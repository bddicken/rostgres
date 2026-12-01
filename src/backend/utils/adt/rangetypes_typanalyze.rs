/*-------------------------------------------------------------------------
 *
 * rangetypes_typanalyze.rs
 *	  Functions for gathering statistics from range columns
 *
 * For a range type column, histograms of lower and upper bounds, and
 * the fraction of NULL and empty ranges are collected.
 *
 * Both histograms have the same length, and they are combined into a
 * single array of ranges. This has the same shape as the histogram that
 * std_typanalyze would collect, but the values are different. Each range
 * in the array is a valid range, even though the lower and upper bounds
 * come from different tuples. In theory, the standard scalar selectivity
 * functions could be used with the combined histogram.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/utils/adt/rangetypes_typanalyze.rs
 *
 * Ported from rangetypes_typanalyze.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::{MaybeUninit, size_of};
use core::ptr::null_mut;

use pg_sys::*;

pg_check_decl!(range_typanalyze(_));
pg_check_decl!(multirange_typanalyze(_));

/*
 * range_typanalyze -- typanalyze function for range columns
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn range_typanalyze(fcinfo: FunctionCallInfo) -> Datum {
    let stats: *mut VacAttrStats = PG_GETARG_POINTER(fcinfo, 0) as *mut VacAttrStats;
    let typcache: *mut TypeCacheEntry;

    /* Get information about range type; note column might be a domain */
    typcache = range_get_typcache(fcinfo, getBaseType((*stats).attrtypid));

    if (*stats).attstattarget < 0 {
        (*stats).attstattarget = default_statistics_target;
    }

    (*stats).compute_stats = Some(compute_range_stats);
    (*stats).extra_data = typcache as *mut c_void;
    /* same as in std_typanalyze */
    (*stats).minrows = 300i32.wrapping_mul((*stats).attstattarget);

    BoolGetDatum(true)
}

/*
 * multirange_typanalyze -- typanalyze function for multirange columns
 *
 * We do the same analysis as for ranges, but on the smallest range that
 * completely includes the multirange.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn multirange_typanalyze(fcinfo: FunctionCallInfo) -> Datum {
    let stats: *mut VacAttrStats = PG_GETARG_POINTER(fcinfo, 0) as *mut VacAttrStats;
    let typcache: *mut TypeCacheEntry;

    /* Get information about multirange type; note column might be a domain */
    typcache = multirange_get_typcache(fcinfo, getBaseType((*stats).attrtypid));

    if (*stats).attstattarget < 0 {
        (*stats).attstattarget = default_statistics_target;
    }

    (*stats).compute_stats = Some(compute_range_stats);
    (*stats).extra_data = typcache as *mut c_void;
    /* same as in std_typanalyze */
    (*stats).minrows = 300i32.wrapping_mul((*stats).attstattarget);

    BoolGetDatum(true)
}

/*
 * Comparison function for sorting float8s, used for range lengths.
 *
 * Static in the C, but passed to qsort_interruptible() as a C function
 * pointer, so it has the C ABI.  Likewise range_bound_qsort_cmp and
 * compute_range_stats.
 */
#[allow(unused_variables)]
unsafe extern "C" fn float8_qsort_cmp(
    a1: *const c_void,
    a2: *const c_void,
    arg: *mut c_void,
) -> c_int {
    let f1: *const float8 = a1 as *const float8;
    let f2: *const float8 = a2 as *const float8;

    if *f1 < *f2 {
        -1
    } else if *f1 == *f2 {
        0
    } else {
        1
    }
}

/*
 * Comparison function for sorting RangeBounds.
 */
unsafe extern "C" fn range_bound_qsort_cmp(
    a1: *const c_void,
    a2: *const c_void,
    arg: *mut c_void,
) -> c_int {
    let b1: *const RangeBound = a1 as *const RangeBound;
    let b2: *const RangeBound = a2 as *const RangeBound;
    let typcache: *mut TypeCacheEntry = arg as *mut TypeCacheEntry;

    range_cmp_bounds(typcache, b1, b2)
}

/*
 * compute_range_stats() -- compute statistics for a range column
 */
#[allow(unused_variables)]
#[allow(unused_assignments)] /* the C's last slot_idx++ is never read */
#[allow(clippy::neg_multiply)] /* the C's -1.0 * x */
unsafe extern "C" fn compute_range_stats(
    stats: *mut VacAttrStats,
    fetchfunc: AnalyzeAttrFetchFunc,
    samplerows: c_int,
    totalrows: f64,
) {
    let mut typcache: *mut TypeCacheEntry = (*stats).extra_data as *mut TypeCacheEntry;
    let mut mltrng_typcache: *mut TypeCacheEntry = null_mut();
    let has_subdiff: bool;
    let mut null_cnt: c_int = 0;
    let mut non_null_cnt: c_int = 0;
    let mut non_empty_cnt: c_int = 0;
    let mut empty_cnt: c_int = 0;
    let mut range_no: c_int;
    let mut slot_idx: c_int;
    let num_bins: c_int = (*stats).attstattarget;
    let mut num_hist: c_int;
    let lengths: *mut float8;
    let lowers: *mut RangeBound;
    let uppers: *mut RangeBound;
    let mut total_width: f64 = 0.0;

    if (*typcache).typtype as c_int == TYPTYPE_MULTIRANGE as c_int {
        mltrng_typcache = typcache;
        typcache = (*typcache).rngtype;
    } else {
        Assert!((*typcache).typtype as c_int == TYPTYPE_RANGE as c_int);
    }
    has_subdiff = OidIsValid((*typcache).rng_subdiff_finfo.fn_oid);

    /* Allocate memory to hold range bounds and lengths of the sample ranges. */
    /* samplerows is an int, converted to the Size palloc_array() takes */
    lowers = palloc_array::<RangeBound>(samplerows as Size);
    uppers = palloc_array::<RangeBound>(samplerows as Size);
    lengths = palloc_array::<float8>(samplerows as Size);

    /* Loop over the sample ranges. */
    range_no = 0;
    while range_no < samplerows {
        let value: Datum;
        /* isnull is set by fetchfunc, empty on every path that reads it */
        let mut isnull: bool = false;
        let mut empty: bool = false;
        let multirange: *mut MultirangeType;
        let range: *mut RangeType;
        /* lower and upper are filled in by callees */
        let mut lower = MaybeUninit::<RangeBound>::uninit();
        let mut upper = MaybeUninit::<RangeBound>::uninit();
        let length: float8;

        vacuum_delay_point(true);

        value = fetchfunc.unwrap_unchecked()(stats, range_no, &raw mut isnull);
        if isnull {
            /* range is null, just count that */
            null_cnt += 1;
            range_no += 1;
            continue;
        }

        /*
         * XXX: should we ignore wide values, like std_typanalyze does, to
         * avoid bloating the statistics table?
         */
        /* the Size is converted to double for the += */
        total_width += VARSIZE_ANY(DatumGetPointer(value)) as f64;

        /* Get range and deserialize it for further analysis. */
        if !mltrng_typcache.is_null() {
            /* Treat multiranges like a big range without gaps. */
            multirange = DatumGetMultirangeTypeP(value);
            if !MultirangeIsEmpty(multirange) {
                let mut tmp = MaybeUninit::<RangeBound>::uninit();

                multirange_get_bounds(
                    typcache,
                    multirange,
                    0,
                    lower.as_mut_ptr(),
                    tmp.as_mut_ptr(),
                );
                /* rangeCount is a uint32; the subtraction is unsigned */
                multirange_get_bounds(
                    typcache,
                    multirange,
                    (*multirange).rangeCount.wrapping_sub(1),
                    tmp.as_mut_ptr(),
                    upper.as_mut_ptr(),
                );
                empty = false;
            } else {
                empty = true;
            }
        } else {
            range = DatumGetRangeTypeP(value);
            range_deserialize(
                typcache,
                range,
                lower.as_mut_ptr(),
                upper.as_mut_ptr(),
                &raw mut empty,
            );
        }

        if !empty {
            /* Remember bounds and length for further usage in histograms */
            *lowers.offset(non_empty_cnt as isize) = lower.assume_init();
            *uppers.offset(non_empty_cnt as isize) = upper.assume_init();

            if (*lower.as_ptr()).infinite || (*upper.as_ptr()).infinite {
                /* Length of any kind of an infinite range is infinite */
                length = get_float8_infinity();
            } else if has_subdiff {
                /*
                 * For an ordinary range, use subdiff function between upper
                 * and lower bound values.
                 */
                length = DatumGetFloat8(FunctionCall2Coll(
                    &raw mut (*typcache).rng_subdiff_finfo,
                    (*typcache).rng_collation,
                    (*upper.as_ptr()).val,
                    (*lower.as_ptr()).val,
                ));
            } else {
                /* Use default value of 1.0 if no subdiff is available. */
                length = 1.0;
            }
            *lengths.offset(non_empty_cnt as isize) = length;

            non_empty_cnt += 1;
        } else {
            empty_cnt += 1;
        }

        non_null_cnt += 1;
        range_no += 1;
    }

    slot_idx = 0;

    /* We can only compute real stats if we found some non-null values. */
    if non_null_cnt > 0 {
        let bound_hist_values: *mut Datum;
        let length_hist_values: *mut Datum;
        let mut pos: c_int;
        let mut posfrac: c_int;
        let mut delta: c_int;
        let mut deltafrac: c_int;
        let mut i: c_int;
        let old_cxt: MemoryContext;
        let emptyfrac: *mut float4;

        /*
         * slot_idx is 0 or 1 below, within STATISTIC_NUM_SLOTS, so the
         * array subscripts cannot go out of bounds.
         */

        (*stats).stats_valid = true;
        /* Do the simple null-frac and width stats */
        /* each double result is converted to the float4 or int32 field */
        (*stats).stanullfrac = (null_cnt as f64 / samplerows as f64) as float4;
        (*stats).stawidth = (total_width / non_null_cnt as f64) as int32;

        /* Estimate that non-null values are unique */
        (*stats).stadistinct = (-1.0 * (1.0 - (*stats).stanullfrac as f64)) as float4;

        /* Must copy the target values into anl_context */
        old_cxt = MemoryContextSwitchTo((*stats).anl_context);

        /*
         * Generate a bounds histogram slot entry if there are at least two
         * values.
         */
        if non_empty_cnt >= 2 {
            /* Sort bound values */
            /* the int count is converted to size_t */
            qsort_interruptible(
                lowers as *mut c_void,
                non_empty_cnt as usize,
                size_of::<RangeBound>(),
                Some(range_bound_qsort_cmp),
                typcache as *mut c_void,
            );
            qsort_interruptible(
                uppers as *mut c_void,
                non_empty_cnt as usize,
                size_of::<RangeBound>(),
                Some(range_bound_qsort_cmp),
                typcache as *mut c_void,
            );

            num_hist = non_empty_cnt;
            if num_hist > num_bins {
                num_hist = num_bins + 1;
            }

            /* int * size_t is computed in size_t */
            bound_hist_values =
                palloc((num_hist as usize).wrapping_mul(size_of::<Datum>())) as *mut Datum;

            /*
             * The object of this loop is to construct ranges from first and
             * last entries in lowers[] and uppers[] along with evenly-spaced
             * values in between. So the i'th value is a range of lowers[(i *
             * (nvals - 1)) / (num_hist - 1)] and uppers[(i * (nvals - 1)) /
             * (num_hist - 1)]. But computing that subscript directly risks
             * integer overflow when the stats target is more than a couple
             * thousand.  Instead we add (nvals - 1) / (num_hist - 1) to pos
             * at each step, tracking the integral and fractional parts of the
             * sum separately.
             */
            delta = (non_empty_cnt - 1) / (num_hist - 1);
            deltafrac = (non_empty_cnt - 1) % (num_hist - 1);
            /* pos = posfrac = 0; */
            posfrac = 0;
            pos = posfrac;

            i = 0;
            while i < num_hist {
                *bound_hist_values.offset(i as isize) = PointerGetDatum(range_serialize(
                    typcache,
                    lowers.offset(pos as isize),
                    uppers.offset(pos as isize),
                    false,
                    null_mut(),
                ));
                pos += delta;
                posfrac += deltafrac;
                if posfrac >= (num_hist - 1) {
                    /* fractional part exceeds 1, carry to integer part */
                    pos += 1;
                    posfrac -= num_hist - 1;
                }
                i += 1;
            }

            (*stats).stakind[slot_idx as usize] = STATISTIC_KIND_BOUNDS_HISTOGRAM as int16;
            (*stats).stavalues[slot_idx as usize] = bound_hist_values;
            (*stats).numvalues[slot_idx as usize] = num_hist;

            /* Store ranges even if we're analyzing a multirange column */
            (*stats).statypid[slot_idx as usize] = (*typcache).type_id;
            (*stats).statyplen[slot_idx as usize] = (*typcache).typlen;
            (*stats).statypbyval[slot_idx as usize] = (*typcache).typbyval;
            (*stats).statypalign[slot_idx as usize] = (*typcache).typalign;

            slot_idx += 1;
        }

        /*
         * Generate a length histogram slot entry if there are at least two
         * values.
         */
        if non_empty_cnt >= 2 {
            /*
             * Ascending sort of range lengths for further filling of
             * histogram
             */
            qsort_interruptible(
                lengths as *mut c_void,
                non_empty_cnt as usize,
                size_of::<float8>(),
                Some(float8_qsort_cmp),
                null_mut(),
            );

            num_hist = non_empty_cnt;
            if num_hist > num_bins {
                num_hist = num_bins + 1;
            }

            /* int * size_t is computed in size_t */
            length_hist_values =
                palloc((num_hist as usize).wrapping_mul(size_of::<Datum>())) as *mut Datum;

            /*
             * The object of this loop is to copy the first and last lengths[]
             * entries along with evenly-spaced values in between. So the i'th
             * value is lengths[(i * (nvals - 1)) / (num_hist - 1)]. But
             * computing that subscript directly risks integer overflow when
             * the stats target is more than a couple thousand.  Instead we
             * add (nvals - 1) / (num_hist - 1) to pos at each step, tracking
             * the integral and fractional parts of the sum separately.
             */
            delta = (non_empty_cnt - 1) / (num_hist - 1);
            deltafrac = (non_empty_cnt - 1) % (num_hist - 1);
            /* pos = posfrac = 0; */
            posfrac = 0;
            pos = posfrac;

            i = 0;
            while i < num_hist {
                *length_hist_values.offset(i as isize) =
                    Float8GetDatum(*lengths.offset(pos as isize));
                pos += delta;
                posfrac += deltafrac;
                if posfrac >= (num_hist - 1) {
                    /* fractional part exceeds 1, carry to integer part */
                    pos += 1;
                    posfrac -= num_hist - 1;
                }
                i += 1;
            }
        } else {
            /*
             * Even when we don't create the histogram, store an empty array
             * to mean "no histogram". We can't just leave stavalues NULL,
             * because get_attstatsslot() errors if you ask for stavalues, and
             * it's NULL. We'll still store the empty fraction in stanumbers.
             */
            length_hist_values = palloc(0) as *mut Datum;
            num_hist = 0;
        }
        (*stats).staop[slot_idx as usize] = Float8LessOperator as Oid;
        (*stats).stacoll[slot_idx as usize] = InvalidOid;
        (*stats).stavalues[slot_idx as usize] = length_hist_values;
        (*stats).numvalues[slot_idx as usize] = num_hist;
        (*stats).statypid[slot_idx as usize] = FLOAT8OID as Oid;
        (*stats).statyplen[slot_idx as usize] = size_of::<float8>() as int16;
        (*stats).statypbyval[slot_idx as usize] = true;
        (*stats).statypalign[slot_idx as usize] = TYPALIGN_DOUBLE as c_char;

        /* Store the fraction of empty ranges */
        emptyfrac = palloc_object::<float4>();
        /* the double quotient is converted to float4 */
        *emptyfrac = ((empty_cnt as f64) / (non_null_cnt as f64)) as float4;
        (*stats).stanumbers[slot_idx as usize] = emptyfrac;
        (*stats).numnumbers[slot_idx as usize] = 1;

        (*stats).stakind[slot_idx as usize] = STATISTIC_KIND_RANGE_LENGTH_HISTOGRAM as int16;
        slot_idx += 1;

        MemoryContextSwitchTo(old_cxt);
    } else if null_cnt > 0 {
        /* We found only nulls; assume the column is entirely null */
        (*stats).stats_valid = true;
        (*stats).stanullfrac = 1.0;
        (*stats).stawidth = 0; /* "unknown" */
        (*stats).stadistinct = 0.0; /* "unknown" */
    }

    /*
     * We don't need to bother cleaning up any of our temporary palloc's. The
     * hashtable should also go away, as it used a child memory context.
     */
}
