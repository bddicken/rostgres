/*-------------------------------------------------------------------------
 *
 * rangetypes_spgist.rs
 *	  implementation of quad tree over ranges mapped to 2d-points for SP-GiST.
 *
 * Quad tree is a data structure similar to a binary tree, but is adapted to
 * 2d data. Each inner node of a quad tree contains a point (centroid) which
 * divides the 2d-space into 4 quadrants. Each quadrant is associated with a
 * child node.
 *
 * Ranges are mapped to 2d-points so that the lower bound is one dimension,
 * and the upper bound is another. By convention, we visualize the lower bound
 * to be the horizontal axis, and upper bound the vertical axis.
 *
 * One quirk with this mapping is the handling of empty ranges. An empty range
 * doesn't have lower and upper bounds, so it cannot be mapped to 2d space in
 * a straightforward way. To cope with that, the root node can have a 5th
 * quadrant, which is reserved for empty ranges. Furthermore, there can be
 * inner nodes in the tree with no centroid. They contain only two child nodes,
 * one for empty ranges and another for non-empty ones. Such a node can appear
 * as the root node, or in the tree under the 5th child of the root node (in
 * which case it will only contain empty nodes).
 *
 * The SP-GiST picksplit function uses medians along both axes as the centroid.
 * This implementation only uses the comparison function of the range element
 * datatype, therefore it works for any range type.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *			src/backend/utils/adt/rangetypes_spgist.rs
 *
 * Ported from rangetypes_spgist.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_int, c_void};
use core::mem::{MaybeUninit, size_of};
use core::ptr::{null, null_mut};

use pg_sys::*;

pg_check_decl!(spg_range_quad_config(_));
pg_check_decl!(spg_range_quad_choose(_));
pg_check_decl!(spg_range_quad_picksplit(_));
pg_check_decl!(spg_range_quad_inner_consistent(_));
pg_check_decl!(spg_range_quad_leaf_consistent(_));

/*
 * SP-GiST 'config' interface function.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn spg_range_quad_config(fcinfo: FunctionCallInfo) -> Datum {
    #[cfg(NOT_USED)]
    let cfgin: *mut spgConfigIn = PG_GETARG_POINTER(fcinfo, 0) as *mut spgConfigIn;
    let cfg: *mut spgConfigOut = PG_GETARG_POINTER(fcinfo, 1) as *mut spgConfigOut;

    /* the int constants are converted to Oid by the assignments */
    (*cfg).prefixType = ANYRANGEOID as Oid;
    (*cfg).labelType = VOIDOID as Oid; /* we don't need node labels */
    (*cfg).canReturnData = true;
    (*cfg).longValuesOK = false;
    /* PG_RETURN_VOID() */
    0 as Datum
}

/*----------
 * Determine which quadrant a 2d-mapped range falls into, relative to the
 * centroid.
 *
 * Quadrants are numbered like this:
 *
 *	 4	|  1
 *	----+----
 *	 3	|  2
 *
 * Where the lower bound of range is the horizontal axis and upper bound the
 * vertical axis.
 *
 * Ranges on one of the axes are taken to lie in the quadrant with higher value
 * along perpendicular axis. That is, a value on the horizontal axis is taken
 * to belong to quadrant 1 or 4, and a value on the vertical axis is taken to
 * belong to quadrant 1 or 2. A range equal to centroid is taken to lie in
 * quadrant 1.
 *
 * Empty ranges are taken to lie in the special quadrant 5.
 *----------
 */
unsafe fn getQuadrant(
    typcache: *mut TypeCacheEntry,
    centroid: *const RangeType,
    tst: *const RangeType,
) -> int16 {
    /* the bounds are filled in by range_deserialize */
    let mut centroidLower = MaybeUninit::<RangeBound>::uninit();
    let mut centroidUpper = MaybeUninit::<RangeBound>::uninit();
    let mut centroidEmpty: bool = false;
    let mut lower = MaybeUninit::<RangeBound>::uninit();
    let mut upper = MaybeUninit::<RangeBound>::uninit();
    let mut empty: bool = false;

    range_deserialize(
        typcache,
        centroid,
        centroidLower.as_mut_ptr(),
        centroidUpper.as_mut_ptr(),
        &raw mut centroidEmpty,
    );
    range_deserialize(
        typcache,
        tst,
        lower.as_mut_ptr(),
        upper.as_mut_ptr(),
        &raw mut empty,
    );

    if empty {
        return 5;
    }

    if range_cmp_bounds(typcache, lower.as_ptr(), centroidLower.as_ptr()) >= 0 {
        if range_cmp_bounds(typcache, upper.as_ptr(), centroidUpper.as_ptr()) >= 0 {
            1
        } else {
            2
        }
    } else if range_cmp_bounds(typcache, upper.as_ptr(), centroidUpper.as_ptr()) >= 0 {
        4
    } else {
        3
    }
}

/*
 * Choose SP-GiST function: choose path for addition of new range.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn spg_range_quad_choose(fcinfo: FunctionCallInfo) -> Datum {
    let in_: *mut spgChooseIn = PG_GETARG_POINTER(fcinfo, 0) as *mut spgChooseIn;
    let out: *mut spgChooseOut = PG_GETARG_POINTER(fcinfo, 1) as *mut spgChooseOut;
    let inRange: *mut RangeType = DatumGetRangeTypeP((*in_).datum);
    let centroid: *mut RangeType;
    let quadrant: int16;
    let typcache: *mut TypeCacheEntry;

    if (*in_).allTheSame {
        (*out).resultType = spgMatchNode;
        /* nodeN will be set by core */
        (*out).result.matchNode.levelAdd = 0;
        (*out).result.matchNode.restDatum = RangeTypePGetDatum(inRange);
        /* PG_RETURN_VOID() */
        return 0 as Datum;
    }

    typcache = range_get_typcache(fcinfo, RangeTypeGetOid(inRange));

    /*
     * A node with no centroid divides ranges purely on whether they're empty
     * or not. All empty ranges go to child node 0, all non-empty ranges go to
     * node 1.
     */
    if !(*in_).hasPrefix {
        (*out).resultType = spgMatchNode;
        if RangeIsEmpty(inRange) {
            (*out).result.matchNode.nodeN = 0;
        } else {
            (*out).result.matchNode.nodeN = 1;
        }
        (*out).result.matchNode.levelAdd = 1;
        (*out).result.matchNode.restDatum = RangeTypePGetDatum(inRange);
        /* PG_RETURN_VOID() */
        return 0 as Datum;
    }

    centroid = DatumGetRangeTypeP((*in_).prefixDatum);
    quadrant = getQuadrant(typcache, centroid, inRange);

    /* quadrant is promoted to int for the comparison */
    Assert!(quadrant as c_int <= (*in_).nNodes);

    /* Select node matching to quadrant number */
    (*out).resultType = spgMatchNode;
    /* quadrant is promoted to int for the subtraction */
    (*out).result.matchNode.nodeN = quadrant as c_int - 1;
    (*out).result.matchNode.levelAdd = 1;
    (*out).result.matchNode.restDatum = RangeTypePGetDatum(inRange);

    /* PG_RETURN_VOID() */
    0 as Datum
}

/*
 * Bound comparison for sorting.
 *
 * Static in the C, but passed to qsort_arg() as a C function pointer, so it
 * has the C ABI.
 */
unsafe extern "C" fn bound_cmp(a: *const c_void, b: *const c_void, arg: *mut c_void) -> c_int {
    let ba: *const RangeBound = a as *const RangeBound;
    let bb: *const RangeBound = b as *const RangeBound;
    let typcache: *mut TypeCacheEntry = arg as *mut TypeCacheEntry;

    range_cmp_bounds(typcache, ba, bb)
}

/*
 * Picksplit SP-GiST function: split ranges into nodes. Select "centroid"
 * range and distribute ranges according to quadrants.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn spg_range_quad_picksplit(fcinfo: FunctionCallInfo) -> Datum {
    let in_: *mut spgPickSplitIn = PG_GETARG_POINTER(fcinfo, 0) as *mut spgPickSplitIn;
    let out: *mut spgPickSplitOut = PG_GETARG_POINTER(fcinfo, 1) as *mut spgPickSplitOut;
    let mut i: c_int;
    let mut j: c_int;
    let nonEmptyCount: c_int;
    let centroid: *mut RangeType;
    /* set by range_deserialize */
    let mut empty: bool = false;
    let typcache: *mut TypeCacheEntry;

    /* Use the median values of lower and upper bounds as the centroid range */
    let lowerBounds: *mut RangeBound;
    let upperBounds: *mut RangeBound;

    typcache = range_get_typcache(
        fcinfo,
        RangeTypeGetOid(DatumGetRangeTypeP(*(*in_).datums.offset(0))),
    );

    /* Allocate memory for bounds */
    /* the int count is converted to Size */
    lowerBounds = palloc_array::<RangeBound>((*in_).nTuples as Size);
    upperBounds = palloc_array::<RangeBound>((*in_).nTuples as Size);
    j = 0;

    /* Deserialize bounds of ranges, count non-empty ranges */
    i = 0;
    while i < (*in_).nTuples {
        range_deserialize(
            typcache,
            DatumGetRangeTypeP(*(*in_).datums.offset(i as isize)),
            lowerBounds.offset(j as isize),
            upperBounds.offset(j as isize),
            &raw mut empty,
        );
        if !empty {
            j += 1;
        }
        i += 1;
    }
    nonEmptyCount = j;

    /*
     * All the ranges are empty. The best we can do is to construct an inner
     * node with no centroid, and put all ranges into node 0. If non-empty
     * ranges are added later, they will be routed to node 1.
     */
    if nonEmptyCount == 0 {
        (*out).nNodes = 2;
        (*out).hasPrefix = false;
        /* Prefix is empty */
        (*out).prefixDatum = PointerGetDatum(null::<c_void>());
        (*out).nodeLabels = null_mut();

        /* the int count is converted to Size */
        (*out).mapTuplesToNodes = palloc_array::<c_int>((*in_).nTuples as Size);
        (*out).leafTupleDatums = palloc_array::<Datum>((*in_).nTuples as Size);

        /* Place all ranges into node 0 */
        i = 0;
        while i < (*in_).nTuples {
            let range: *mut RangeType = DatumGetRangeTypeP(*(*in_).datums.offset(i as isize));

            *(*out).leafTupleDatums.offset(i as isize) = RangeTypePGetDatum(range);
            *(*out).mapTuplesToNodes.offset(i as isize) = 0;
            i += 1;
        }
        /* PG_RETURN_VOID() */
        return 0 as Datum;
    }

    /* Sort range bounds in order to find medians */
    /* the int count is converted to size_t */
    qsort_arg(
        lowerBounds as *mut c_void,
        nonEmptyCount as usize,
        size_of::<RangeBound>(),
        Some(bound_cmp),
        typcache as *mut c_void,
    );
    qsort_arg(
        upperBounds as *mut c_void,
        nonEmptyCount as usize,
        size_of::<RangeBound>(),
        Some(bound_cmp),
        typcache as *mut c_void,
    );

    /* Construct "centroid" range from medians of lower and upper bounds */
    centroid = range_serialize(
        typcache,
        lowerBounds.offset((nonEmptyCount / 2) as isize),
        upperBounds.offset((nonEmptyCount / 2) as isize),
        false,
        null_mut(),
    );
    (*out).hasPrefix = true;
    (*out).prefixDatum = RangeTypePGetDatum(centroid);

    /* Create node for empty ranges only if it is a root node */
    (*out).nNodes = if (*in_).level == 0 { 5 } else { 4 };
    (*out).nodeLabels = null_mut(); /* we don't need node labels */

    /* the int count is converted to Size */
    (*out).mapTuplesToNodes = palloc_array::<c_int>((*in_).nTuples as Size);
    (*out).leafTupleDatums = palloc_array::<Datum>((*in_).nTuples as Size);

    /*
     * Assign ranges to corresponding nodes according to quadrants relative to
     * "centroid" range.
     */
    i = 0;
    while i < (*in_).nTuples {
        let range: *mut RangeType = DatumGetRangeTypeP(*(*in_).datums.offset(i as isize));
        let quadrant: int16 = getQuadrant(typcache, centroid, range);

        *(*out).leafTupleDatums.offset(i as isize) = RangeTypePGetDatum(range);
        /* quadrant is promoted to int for the subtraction */
        *(*out).mapTuplesToNodes.offset(i as isize) = quadrant as c_int - 1;
        i += 1;
    }

    /* PG_RETURN_VOID() */
    0 as Datum
}

/*
 * SP-GiST consistent function for inner nodes: check which nodes are
 * consistent with given set of queries.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn spg_range_quad_inner_consistent(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(spg_range_quad_inner_consistent);
    let in_: *mut spgInnerConsistentIn = PG_GETARG_POINTER(fcinfo, 0) as *mut spgInnerConsistentIn;
    let out: *mut spgInnerConsistentOut =
        PG_GETARG_POINTER(fcinfo, 1) as *mut spgInnerConsistentOut;
    let mut which: c_int;
    let mut i: c_int;
    let oldCtx: MemoryContext;

    /*
     * For adjacent search we need also previous centroid (if any) to improve
     * the precision of the consistent check. In this case needPrevious flag
     * is set and centroid is passed into traversalValue.
     */
    let mut needPrevious: bool = false;

    if (*in_).allTheSame {
        /* Report that all nodes should be visited */
        (*out).nNodes = (*in_).nNodes;
        /* the int count is converted to Size */
        (*out).nodeNumbers = palloc_array::<c_int>((*in_).nNodes as Size);
        i = 0;
        while i < (*in_).nNodes {
            *(*out).nodeNumbers.offset(i as isize) = i;
            i += 1;
        }
        /* PG_RETURN_VOID() */
        return 0 as Datum;
    }

    if !(*in_).hasPrefix {
        /*
         * No centroid on this inner node. Such a node has two child nodes,
         * the first for empty ranges, and the second for non-empty ones.
         */
        Assert!((*in_).nNodes == 2);

        /*
         * Nth bit of which variable means that (N - 1)th node should be
         * visited. Initially all bits are set. Bits of nodes which should be
         * skipped will be unset.
         */
        which = (1 << 1) | (1 << 2);
        i = 0;
        while i < (*in_).nkeys {
            let strategy: StrategyNumber = (*(*in_).scankeys.offset(i as isize)).sk_strategy;
            let empty: bool;

            /*
             * The only strategy when second argument of operator is not range
             * is RANGESTRAT_CONTAINS_ELEM.
             */
            /* strategy is promoted to int for the comparison and the switch */
            if strategy as c_int != RANGESTRAT_CONTAINS_ELEM {
                empty = RangeIsEmpty(DatumGetRangeTypeP(
                    (*(*in_).scankeys.offset(i as isize)).sk_argument,
                ));
            } else {
                empty = false;
            }

            match strategy as c_int {
                RANGESTRAT_BEFORE | RANGESTRAT_OVERLEFT | RANGESTRAT_OVERLAPS
                | RANGESTRAT_OVERRIGHT | RANGESTRAT_AFTER | RANGESTRAT_ADJACENT => {
                    /* These strategies return false if any argument is empty */
                    if empty {
                        which = 0;
                    } else {
                        which &= 1 << 2;
                    }
                }

                RANGESTRAT_CONTAINS => {
                    /*
                     * All ranges contain an empty range. Only non-empty
                     * ranges can contain a non-empty range.
                     */
                    if !empty {
                        which &= 1 << 2;
                    }
                }

                RANGESTRAT_CONTAINED_BY => {
                    /*
                     * Only an empty range is contained by an empty range.
                     * Both empty and non-empty ranges can be contained by a
                     * non-empty range.
                     */
                    if empty {
                        which &= 1 << 1;
                    }
                }

                RANGESTRAT_CONTAINS_ELEM => {
                    which &= 1 << 2;
                }

                RANGESTRAT_EQ => {
                    if empty {
                        which &= 1 << 1;
                    } else {
                        which &= 1 << 2;
                    }
                }

                _ => {
                    elog!(ERROR, "unrecognized range strategy: %d", strategy as c_int);
                }
            }
            if which == 0 {
                break; /* no need to consider remaining conditions */
            }
            i += 1;
        }
    } else {
        /* the bounds are filled in by range_deserialize */
        let mut centroidLower = MaybeUninit::<RangeBound>::uninit();
        let mut centroidUpper = MaybeUninit::<RangeBound>::uninit();
        let mut centroidEmpty: bool = false;
        let typcache: *mut TypeCacheEntry;
        let centroid: *mut RangeType;

        /* This node has a centroid. Fetch it. */
        centroid = DatumGetRangeTypeP((*in_).prefixDatum);
        typcache = range_get_typcache(fcinfo, RangeTypeGetOid(centroid));
        range_deserialize(
            typcache,
            centroid,
            centroidLower.as_mut_ptr(),
            centroidUpper.as_mut_ptr(),
            &raw mut centroidEmpty,
        );

        Assert!((*in_).nNodes == 4 || (*in_).nNodes == 5);

        /*
         * Nth bit of which variable means that (N - 1)th node (Nth quadrant)
         * should be visited. Initially all bits are set. Bits of nodes which
         * can be skipped will be unset.
         */
        which = (1 << 1) | (1 << 2) | (1 << 3) | (1 << 4) | (1 << 5);

        i = 0;
        while i < (*in_).nkeys {
            let mut strategy: StrategyNumber;
            /* filled in field by field, or by range_deserialize */
            let mut lower = MaybeUninit::<RangeBound>::uninit();
            let mut upper = MaybeUninit::<RangeBound>::uninit();
            let mut empty: bool = false;
            let mut range: *mut RangeType = null_mut();

            let mut prevCentroid: *mut RangeType = null_mut();
            /* filled in by range_deserialize */
            let mut prevLower = MaybeUninit::<RangeBound>::uninit();
            let mut prevUpper = MaybeUninit::<RangeBound>::uninit();
            let mut prevEmpty: bool = false;

            /* Restrictions on range bounds according to scan strategy */
            let mut minLower: *mut RangeBound = null_mut();
            let mut maxLower: *mut RangeBound = null_mut();
            let mut minUpper: *mut RangeBound = null_mut();
            let mut maxUpper: *mut RangeBound = null_mut();

            /* Are the restrictions on range bounds inclusive? */
            let mut inclusive: bool = true;
            let mut strictEmpty: bool = true;
            let mut cmp: c_int;
            let which1: c_int;
            let which2: c_int;

            strategy = (*(*in_).scankeys.offset(i as isize)).sk_strategy;

            /*
             * RANGESTRAT_CONTAINS_ELEM is just like RANGESTRAT_CONTAINS, but
             * the argument is a single element. Expand the single element to
             * a range containing only the element, and treat it like
             * RANGESTRAT_CONTAINS.
             */
            /* strategy is promoted to int for the comparison */
            if strategy as c_int == RANGESTRAT_CONTAINS_ELEM {
                (*lower.as_mut_ptr()).inclusive = true;
                (*lower.as_mut_ptr()).infinite = false;
                (*lower.as_mut_ptr()).lower = true;
                (*lower.as_mut_ptr()).val = (*(*in_).scankeys.offset(i as isize)).sk_argument;

                (*upper.as_mut_ptr()).inclusive = true;
                (*upper.as_mut_ptr()).infinite = false;
                (*upper.as_mut_ptr()).lower = false;
                (*upper.as_mut_ptr()).val = (*(*in_).scankeys.offset(i as isize)).sk_argument;

                empty = false;

                /* the int constant is converted to StrategyNumber */
                strategy = RANGESTRAT_CONTAINS as StrategyNumber;
            } else {
                range = DatumGetRangeTypeP((*(*in_).scankeys.offset(i as isize)).sk_argument);
                range_deserialize(
                    typcache,
                    range,
                    lower.as_mut_ptr(),
                    upper.as_mut_ptr(),
                    &raw mut empty,
                );
            }

            /*
             * Most strategies are handled by forming a bounding box from the
             * search key, defined by a minLower, maxLower, minUpper,
             * maxUpper. Some modify 'which' directly, to specify exactly
             * which quadrants need to be visited.
             *
             * For most strategies, nothing matches an empty search key, and
             * an empty range never matches a non-empty key. If a strategy
             * does not behave like that wrt. empty ranges, set strictEmpty to
             * false.
             */
            /* strategy is promoted to int for the switch */
            match strategy as c_int {
                RANGESTRAT_BEFORE => {
                    /*
                     * Range A is before range B if upper bound of A is lower
                     * than lower bound of B.
                     */
                    maxUpper = lower.as_mut_ptr();
                    inclusive = false;
                }

                RANGESTRAT_OVERLEFT => {
                    /*
                     * Range A is overleft to range B if upper bound of A is
                     * less than or equal to upper bound of B.
                     */
                    maxUpper = upper.as_mut_ptr();
                }

                RANGESTRAT_OVERLAPS => {
                    /*
                     * Non-empty ranges overlap, if lower bound of each range
                     * is lower or equal to upper bound of the other range.
                     */
                    maxLower = upper.as_mut_ptr();
                    minUpper = lower.as_mut_ptr();
                }

                RANGESTRAT_OVERRIGHT => {
                    /*
                     * Range A is overright to range B if lower bound of A is
                     * greater than or equal to lower bound of B.
                     */
                    minLower = lower.as_mut_ptr();
                }

                RANGESTRAT_AFTER => {
                    /*
                     * Range A is after range B if lower bound of A is greater
                     * than upper bound of B.
                     */
                    minLower = upper.as_mut_ptr();
                    inclusive = false;
                }

                RANGESTRAT_ADJACENT => 'adjacent: {
                    if empty {
                        break 'adjacent; /* Skip to strictEmpty check. */
                    }

                    /*
                     * Previously selected quadrant could exclude possibility
                     * for lower or upper bounds to be adjacent. Deserialize
                     * previous centroid range if present for checking this.
                     */
                    if !(*in_).traversalValue.is_null() {
                        prevCentroid = (*in_).traversalValue as *mut RangeType;
                        range_deserialize(
                            typcache,
                            prevCentroid,
                            prevLower.as_mut_ptr(),
                            prevUpper.as_mut_ptr(),
                            &raw mut prevEmpty,
                        );
                    }

                    /*
                     * For a range's upper bound to be adjacent to the
                     * argument's lower bound, it will be found along the line
                     * adjacent to (and just below) Y=lower. Therefore, if the
                     * argument's lower bound is less than the centroid's
                     * upper bound, the line falls in quadrants 2 and 3; if
                     * greater, the line falls in quadrants 1 and 4. (see
                     * adjacent_cmp_bounds for description of edge cases).
                     */
                    cmp = adjacent_inner_consistent(
                        typcache,
                        lower.as_ptr(),
                        centroidUpper.as_ptr(),
                        if !prevCentroid.is_null() {
                            prevUpper.as_ptr()
                        } else {
                            null()
                        },
                    );
                    if cmp > 0 {
                        which1 = (1 << 1) | (1 << 4);
                    } else if cmp < 0 {
                        which1 = (1 << 2) | (1 << 3);
                    } else {
                        which1 = 0;
                    }

                    /*
                     * Also search for ranges's adjacent to argument's upper
                     * bound. They will be found along the line adjacent to
                     * (and just right of) X=upper, which falls in quadrants 3
                     * and 4, or 1 and 2.
                     */
                    cmp = adjacent_inner_consistent(
                        typcache,
                        upper.as_ptr(),
                        centroidLower.as_ptr(),
                        if !prevCentroid.is_null() {
                            prevLower.as_ptr()
                        } else {
                            null()
                        },
                    );
                    if cmp > 0 {
                        which2 = (1 << 1) | (1 << 2);
                    } else if cmp < 0 {
                        which2 = (1 << 3) | (1 << 4);
                    } else {
                        which2 = 0;
                    }

                    /* We must chase down ranges adjacent to either bound. */
                    which &= which1 | which2;

                    needPrevious = true;
                }

                RANGESTRAT_CONTAINS => {
                    /*
                     * Non-empty range A contains non-empty range B if lower
                     * bound of A is lower or equal to lower bound of range B
                     * and upper bound of range A is greater than or equal to
                     * upper bound of range A.
                     *
                     * All non-empty ranges contain an empty range.
                     */
                    strictEmpty = false;
                    if !empty {
                        which &= (1 << 1) | (1 << 2) | (1 << 3) | (1 << 4);
                        maxLower = lower.as_mut_ptr();
                        minUpper = upper.as_mut_ptr();
                    }
                }

                RANGESTRAT_CONTAINED_BY => {
                    /* The opposite of contains. */
                    strictEmpty = false;
                    if empty {
                        /* An empty range is only contained by an empty range */
                        which &= 1 << 5;
                    } else {
                        minLower = lower.as_mut_ptr();
                        maxUpper = upper.as_mut_ptr();
                    }
                }

                RANGESTRAT_EQ => {
                    /*
                     * Equal range can be only in the same quadrant where
                     * argument would be placed to.
                     */
                    strictEmpty = false;
                    /* the int16 quadrant is promoted to int for the shift */
                    which &= 1 << getQuadrant(typcache, centroid, range) as c_int;
                }

                _ => {
                    elog!(ERROR, "unrecognized range strategy: %d", strategy as c_int);
                }
            }

            if strictEmpty {
                if empty {
                    /* Scan key is empty, no branches are satisfying */
                    which = 0;
                    break;
                } else {
                    /* Shouldn't visit tree branch with empty ranges */
                    which &= (1 << 1) | (1 << 2) | (1 << 3) | (1 << 4);
                }
            }

            /*
             * Using the bounding box, see which quadrants we have to descend
             * into.
             */
            if !minLower.is_null() {
                /*
                 * If the centroid's lower bound is less than or equal to the
                 * minimum lower bound, anything in the 3rd and 4th quadrants
                 * will have an even smaller lower bound, and thus can't
                 * match.
                 */
                if range_cmp_bounds(typcache, centroidLower.as_ptr(), minLower) <= 0 {
                    which &= (1 << 1) | (1 << 2) | (1 << 5);
                }
            }
            if !maxLower.is_null() {
                /*
                 * If the centroid's lower bound is greater than the maximum
                 * lower bound, anything in the 1st and 2nd quadrants will
                 * also have a greater than or equal lower bound, and thus
                 * can't match. If the centroid's lower bound is equal to the
                 * maximum lower bound, we can still exclude the 1st and 2nd
                 * quadrants if we're looking for a value strictly greater
                 * than the maximum.
                 */

                cmp = range_cmp_bounds(typcache, centroidLower.as_ptr(), maxLower);
                if cmp > 0 || (!inclusive && cmp == 0) {
                    which &= (1 << 3) | (1 << 4) | (1 << 5);
                }
            }
            if !minUpper.is_null() {
                /*
                 * If the centroid's upper bound is less than or equal to the
                 * minimum upper bound, anything in the 2nd and 3rd quadrants
                 * will have an even smaller upper bound, and thus can't
                 * match.
                 */
                if range_cmp_bounds(typcache, centroidUpper.as_ptr(), minUpper) <= 0 {
                    which &= (1 << 1) | (1 << 4) | (1 << 5);
                }
            }
            if !maxUpper.is_null() {
                /*
                 * If the centroid's upper bound is greater than the maximum
                 * upper bound, anything in the 1st and 4th quadrants will
                 * also have a greater than or equal upper bound, and thus
                 * can't match. If the centroid's upper bound is equal to the
                 * maximum upper bound, we can still exclude the 1st and 4th
                 * quadrants if we're looking for a value strictly greater
                 * than the maximum.
                 */

                cmp = range_cmp_bounds(typcache, centroidUpper.as_ptr(), maxUpper);
                if cmp > 0 || (!inclusive && cmp == 0) {
                    which &= (1 << 2) | (1 << 3) | (1 << 5);
                }
            }

            if which == 0 {
                break; /* no need to consider remaining conditions */
            }
            i += 1;
        }
    }

    /* We must descend into the quadrant(s) identified by 'which' */
    /* the int count is converted to Size */
    (*out).nodeNumbers = palloc_array::<c_int>((*in_).nNodes as Size);
    if needPrevious {
        (*out).traversalValues = palloc_array::<*mut c_void>((*in_).nNodes as Size);
    }
    (*out).nNodes = 0;

    /*
     * Elements of traversalValues should be allocated in
     * traversalMemoryContext
     */
    oldCtx = MemoryContextSwitchTo((*in_).traversalMemoryContext);

    i = 1;
    while i <= (*in_).nNodes {
        /* i is at most 5: nNodes is 2, 4 or 5 here */
        if (which & (1 << i)) != 0 {
            /* Save previous prefix if needed */
            if needPrevious {
                let previousCentroid: Datum;

                /*
                 * We know, that in->prefixDatum in this place is varlena,
                 * because it's range
                 */
                previousCentroid = datumCopy((*in_).prefixDatum, false, -1);
                *(*out).traversalValues.offset((*out).nNodes as isize) =
                    DatumGetPointer(previousCentroid);
            }
            *(*out).nodeNumbers.offset((*out).nNodes as isize) = i - 1;
            (*out).nNodes += 1;
        }
        i += 1;
    }

    MemoryContextSwitchTo(oldCtx);

    /* PG_RETURN_VOID() */
    0 as Datum
}

/*
 * adjacent_cmp_bounds
 *
 * Given an argument and centroid bound, this function determines if any
 * bounds that are adjacent to the argument are smaller than, or greater than
 * or equal to centroid. For brevity, we call the arg < centroid "left", and
 * arg >= centroid case "right". This corresponds to how the quadrants are
 * arranged, if you imagine that "left" is equivalent to "down" and "right"
 * is equivalent to "up".
 *
 * For the "left" case, returns -1, and for the "right" case, returns 1.
 */
unsafe fn adjacent_cmp_bounds(
    typcache: *mut TypeCacheEntry,
    arg: *const RangeBound,
    centroid: *const RangeBound,
) -> c_int {
    let cmp: c_int;

    Assert!((*arg).lower != (*centroid).lower);

    cmp = range_cmp_bounds(typcache, arg, centroid);

    if (*centroid).lower {
        /*------
         * The argument is an upper bound, we are searching for adjacent lower
         * bounds. A matching adjacent lower bound must be *larger* than the
         * argument, but only just.
         *
         * The following table illustrates the desired result with a fixed
         * argument bound, and different centroids. The CMP column shows
         * the value of 'cmp' variable, and ADJ shows whether the argument
         * and centroid are adjacent, per bounds_adjacent(). (N) means we
         * don't need to check for that case, because it's implied by CMP.
         * With the argument range [..., 500), the adjacent range we're
         * searching for is [500, ...):
         *
         *	ARGUMENT   CENTROID		CMP   ADJ
         *	[..., 500) [498, ...)	 >	  (N)	[500, ...) is to the right
         *	[..., 500) [499, ...)	 =	  (N)	[500, ...) is to the right
         *	[..., 500) [500, ...)	 <	   Y	[500, ...) is to the right
         *	[..., 500) [501, ...)	 <	   N	[500, ...) is to the left
         *
         * So, we must search left when the argument is smaller than, and not
         * adjacent, to the centroid. Otherwise search right.
         *------
         */
        if cmp < 0 && !bounds_adjacent(typcache, *arg, *centroid) {
            -1
        } else {
            1
        }
    } else {
        /*------
         * The argument is a lower bound, we are searching for adjacent upper
         * bounds. A matching adjacent upper bound must be *smaller* than the
         * argument, but only just.
         *
         *	ARGUMENT   CENTROID		CMP   ADJ
         *	[500, ...) [..., 499)	 >	  (N)	[..., 500) is to the right
         *	[500, ...) [..., 500)	 >	  (Y)	[..., 500) is to the right
         *	[500, ...) [..., 501)	 =	  (N)	[..., 500) is to the left
         *	[500, ...) [..., 502)	 <	  (N)	[..., 500) is to the left
         *
         * We must search left when the argument is smaller than or equal to
         * the centroid. Otherwise search right. We don't need to check
         * whether the argument is adjacent with the centroid, because it
         * doesn't matter.
         *------
         */
        if cmp <= 0 { -1 } else { 1 }
    }
}

/*----------
 * adjacent_inner_consistent
 *
 * Like adjacent_cmp_bounds, but also takes into account the previous
 * level's centroid. We might've traversed left (or right) at the previous
 * node, in search for ranges adjacent to the other bound, even though we
 * already ruled out the possibility for any matches in that direction for
 * this bound. By comparing the argument with the previous centroid, and
 * the previous centroid with the current centroid, we can determine which
 * direction we should've moved in at previous level, and which direction we
 * actually moved.
 *
 * If there can be any matches to the left, returns -1. If to the right,
 * returns 1. If there can be no matches below this centroid, because we
 * already ruled them out at the previous level, returns 0.
 *
 * XXX: Comparing just the previous and current level isn't foolproof; we
 * might still search some branches unnecessarily. For example, imagine that
 * we are searching for value 15, and we traverse the following centroids
 * (only considering one bound for the moment):
 *
 * Level 1: 20
 * Level 2: 50
 * Level 3: 25
 *
 * At this point, previous centroid is 50, current centroid is 25, and the
 * target value is to the left. But because we already moved right from
 * centroid 20 to 50 in the first level, there cannot be any values < 20 in
 * the current branch. But we don't know that just by looking at the previous
 * and current centroid, so we traverse left, unnecessarily. The reason we are
 * down this branch is that we're searching for matches with the *other*
 * bound. If we kept track of which bound we are searching for explicitly,
 * instead of deducing that from the previous and current centroid, we could
 * avoid some unnecessary work.
 *----------
 */
unsafe fn adjacent_inner_consistent(
    typcache: *mut TypeCacheEntry,
    arg: *const RangeBound,
    centroid: *const RangeBound,
    prev: *const RangeBound,
) -> c_int {
    if !prev.is_null() {
        let prevcmp: c_int;
        let cmp: c_int;

        /*
         * Which direction were we supposed to traverse at previous level,
         * left or right?
         */
        prevcmp = adjacent_cmp_bounds(typcache, arg, prev);

        /* and which direction did we actually go? */
        cmp = range_cmp_bounds(typcache, centroid, prev);

        /* if the two don't agree, there's nothing to see here */
        if (prevcmp < 0 && cmp >= 0) || (prevcmp > 0 && cmp < 0) {
            return 0;
        }
    }

    adjacent_cmp_bounds(typcache, arg, centroid)
}

/*
 * SP-GiST consistent function for leaf nodes: check leaf value against query
 * using corresponding function.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn spg_range_quad_leaf_consistent(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(spg_range_quad_leaf_consistent);
    let in_: *mut spgLeafConsistentIn = PG_GETARG_POINTER(fcinfo, 0) as *mut spgLeafConsistentIn;
    let out: *mut spgLeafConsistentOut = PG_GETARG_POINTER(fcinfo, 1) as *mut spgLeafConsistentOut;
    let leafRange: *mut RangeType = DatumGetRangeTypeP((*in_).leafDatum);
    let typcache: *mut TypeCacheEntry;
    let mut res: bool;
    let mut i: c_int;

    /* all tests are exact */
    (*out).recheck = false;

    /* leafDatum is what it is... */
    (*out).leafValue = (*in_).leafDatum;

    typcache = range_get_typcache(fcinfo, RangeTypeGetOid(leafRange));

    /* Perform the required comparison(s) */
    res = true;
    i = 0;
    while i < (*in_).nkeys {
        let keyDatum: Datum = (*(*in_).scankeys.offset(i as isize)).sk_argument;

        /* Call the function corresponding to the scan strategy */
        /* the strategy is promoted to int for the switch */
        match (*(*in_).scankeys.offset(i as isize)).sk_strategy as c_int {
            RANGESTRAT_BEFORE => {
                res = range_before_internal(typcache, leafRange, DatumGetRangeTypeP(keyDatum));
            }
            RANGESTRAT_OVERLEFT => {
                res = range_overleft_internal(typcache, leafRange, DatumGetRangeTypeP(keyDatum));
            }
            RANGESTRAT_OVERLAPS => {
                res = range_overlaps_internal(typcache, leafRange, DatumGetRangeTypeP(keyDatum));
            }
            RANGESTRAT_OVERRIGHT => {
                res = range_overright_internal(typcache, leafRange, DatumGetRangeTypeP(keyDatum));
            }
            RANGESTRAT_AFTER => {
                res = range_after_internal(typcache, leafRange, DatumGetRangeTypeP(keyDatum));
            }
            RANGESTRAT_ADJACENT => {
                res = range_adjacent_internal(typcache, leafRange, DatumGetRangeTypeP(keyDatum));
            }
            RANGESTRAT_CONTAINS => {
                res = range_contains_internal(typcache, leafRange, DatumGetRangeTypeP(keyDatum));
            }
            RANGESTRAT_CONTAINED_BY => {
                res =
                    range_contained_by_internal(typcache, leafRange, DatumGetRangeTypeP(keyDatum));
            }
            RANGESTRAT_CONTAINS_ELEM => {
                res = range_contains_elem_internal(typcache, leafRange, keyDatum);
            }
            RANGESTRAT_EQ => {
                res = range_eq_internal(typcache, leafRange, DatumGetRangeTypeP(keyDatum));
            }
            _ => {
                elog!(
                    ERROR,
                    "unrecognized range strategy: %d",
                    (*(*in_).scankeys.offset(i as isize)).sk_strategy as c_int
                );
            }
        }

        /*
         * If leaf datum doesn't match to a query key, no need to check
         * subsequent keys.
         */
        if !res {
            break;
        }
        i += 1;
    }

    BoolGetDatum(res)
}
