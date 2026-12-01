/*-------------------------------------------------------------------------
 *
 * multirangetypes.rs
 *	  I/O functions, operators, and support functions for multirange types.
 *
 * The stored (serialized) format of a multirange value is:
 *
 *	12 bytes: MultirangeType struct including varlena header, multirange
 *			  type's OID and the number of ranges in the multirange.
 *	4 * (rangesCount - 1) bytes: 32-bit items pointing to the each range
 *								 in the multirange starting from
 *								 the second one.
 *	1 * rangesCount bytes : 8-bit flags for each range in the multirange
 *	The rest of the multirange are range bound values pointed by multirange
 *	items.
 *
 *	Majority of items contain lengths of corresponding range bound values.
 *	Thanks to that items are typically low numbers.  This makes multiranges
 *	compression-friendly.  Every MULTIRANGE_ITEM_OFFSET_STRIDE item contains
 *	an offset of the corresponding range bound values.  That allows fast lookups
 *	for a particular range index.  Offsets are counted starting from the end of
 *	flags aligned to the bound type.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/utils/adt/multirangetypes.rs
 *
 * Ported from multirangetypes.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uchar, c_uint, c_void};
use core::mem::{MaybeUninit, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{isspace, memcpy, strlen};
use pg_sys::*;

pg_check_decl!(multirange_in(_));
pg_check_decl!(multirange_out(_));
pg_check_decl!(multirange_recv(_));
pg_check_decl!(multirange_send(_));
pg_check_decl!(multirange_get_typcache(_, _));
pg_check_decl!(make_multirange(_, _, _, _));
pg_check_decl!(multirange_get_range(_, _, _));
pg_check_decl!(multirange_get_bounds(_, _, _, _, _));
pg_check_decl!(multirange_get_union_range(_, _));
pg_check_decl!(multirange_deserialize(_, _, _, _));
pg_check_decl!(make_empty_multirange(_, _));
pg_check_decl!(multirange_constructor2(_));
pg_check_decl!(multirange_constructor1(_));
pg_check_decl!(multirange_constructor0(_));
pg_check_decl!(multirange_union(_));
pg_check_decl!(multirange_minus(_));
pg_check_decl!(multirange_minus_internal(_, _, _, _, _, _));
pg_check_decl!(multirange_minus_multi(_));
pg_check_decl!(multirange_intersect(_));
pg_check_decl!(multirange_intersect_internal(_, _, _, _, _, _));
pg_check_decl!(range_agg_transfn(_));
pg_check_decl!(range_agg_finalfn(_));
pg_check_decl!(multirange_agg_transfn(_));
pg_check_decl!(multirange_intersect_agg_transfn(_));
pg_check_decl!(multirange_lower(_));
pg_check_decl!(multirange_upper(_));
pg_check_decl!(multirange_empty(_));
pg_check_decl!(multirange_lower_inc(_));
pg_check_decl!(multirange_upper_inc(_));
pg_check_decl!(multirange_lower_inf(_));
pg_check_decl!(multirange_upper_inf(_));
pg_check_decl!(multirange_contains_elem(_));
pg_check_decl!(elem_contained_by_multirange(_));
pg_check_decl!(multirange_contains_elem_internal(_, _, _));
pg_check_decl!(multirange_contains_range(_));
pg_check_decl!(range_contains_multirange(_));
pg_check_decl!(range_contained_by_multirange(_));
pg_check_decl!(multirange_contained_by_range(_));
pg_check_decl!(multirange_contains_range_internal(_, _, _));
pg_check_decl!(range_contains_multirange_internal(_, _, _));
pg_check_decl!(multirange_eq_internal(_, _, _));
pg_check_decl!(multirange_eq(_));
pg_check_decl!(multirange_ne_internal(_, _, _));
pg_check_decl!(multirange_ne(_));
pg_check_decl!(range_overlaps_multirange(_));
pg_check_decl!(multirange_overlaps_range(_));
pg_check_decl!(multirange_overlaps_multirange(_));
pg_check_decl!(range_overlaps_multirange_internal(_, _, _));
pg_check_decl!(multirange_overlaps_multirange_internal(_, _, _));
pg_check_decl!(range_overleft_multirange_internal(_, _, _));
pg_check_decl!(range_overleft_multirange(_));
pg_check_decl!(multirange_overleft_range(_));
pg_check_decl!(multirange_overleft_multirange(_));
pg_check_decl!(range_overright_multirange_internal(_, _, _));
pg_check_decl!(range_overright_multirange(_));
pg_check_decl!(multirange_overright_range(_));
pg_check_decl!(multirange_overright_multirange(_));
pg_check_decl!(multirange_contains_multirange(_));
pg_check_decl!(multirange_contained_by_multirange(_));
pg_check_decl!(multirange_contains_multirange_internal(_, _, _));
pg_check_decl!(range_before_multirange(_));
pg_check_decl!(multirange_before_range(_));
pg_check_decl!(multirange_before_multirange(_));
pg_check_decl!(range_after_multirange(_));
pg_check_decl!(multirange_after_range(_));
pg_check_decl!(multirange_after_multirange(_));
pg_check_decl!(range_before_multirange_internal(_, _, _));
pg_check_decl!(multirange_before_multirange_internal(_, _, _));
pg_check_decl!(range_after_multirange_internal(_, _, _));
pg_check_decl!(range_adjacent_multirange_internal(_, _, _));
pg_check_decl!(range_adjacent_multirange(_));
pg_check_decl!(multirange_adjacent_range(_));
pg_check_decl!(multirange_adjacent_multirange(_));
pg_check_decl!(multirange_cmp(_));
pg_check_decl!(multirange_lt(_));
pg_check_decl!(multirange_le(_));
pg_check_decl!(multirange_ge(_));
pg_check_decl!(multirange_gt(_));
pg_check_decl!(range_merge_from_multirange(_));
pg_check_decl!(multirange_unnest(_));
pg_check_decl!(hash_multirange(_));
pg_check_decl!(hash_multirange_extended(_));

/* fn_extra cache entry for one of the range I/O functions */
#[repr(C)]
struct MultirangeIOData {
    typcache: *mut TypeCacheEntry, /* multirange type's typcache entry */
    typioproc: FmgrInfo,           /* range type's I/O proc */
    typioparam: Oid,               /* range type's I/O parameter */
}

/*
 * A C enum whose values are all nonnegative: its type is unsigned int, as
 * the compilers Postgres supports choose.
 */
type MultirangeParseState = c_uint;
const MULTIRANGE_BEFORE_RANGE: MultirangeParseState = 0;
const MULTIRANGE_IN_RANGE: MultirangeParseState = 1;
const MULTIRANGE_IN_RANGE_ESCAPED: MultirangeParseState = 2;
const MULTIRANGE_IN_RANGE_QUOTED: MultirangeParseState = 3;
const MULTIRANGE_IN_RANGE_QUOTED_ESCAPED: MultirangeParseState = 4;
const MULTIRANGE_AFTER_RANGE: MultirangeParseState = 5;
const MULTIRANGE_FINISHED: MultirangeParseState = 6;

/*
 * Macros for accessing past MultirangeType parts of multirange: items, flags
 * and boundaries.
 *
 * rangeCount is a uint32, so "rangeCount - 1" wraps for an empty multirange
 * and is then converted to size_t; the pointers computed from it are never
 * dereferenced in that case, and are formed with wrapping_add.
 */
#[inline(always)]
unsafe fn MultirangeGetItemsPtr(mr: *const MultirangeType) -> *mut uint32 {
    (mr as *mut c_char).wrapping_add(size_of::<MultirangeType>()) as *mut uint32
}

#[inline(always)]
unsafe fn MultirangeGetFlagsPtr(mr: *const MultirangeType) -> *mut uint8 {
    (mr as *mut c_char).wrapping_add(
        size_of::<MultirangeType>().wrapping_add(
            ((*mr).rangeCount.wrapping_sub(1) as Size).wrapping_mul(size_of::<uint32>()),
        ),
    ) as *mut uint8
}

#[inline(always)]
unsafe fn MultirangeGetBoundariesPtr(mr: *const MultirangeType, align: c_char) -> *mut c_char {
    (mr as *mut c_char).wrapping_add(att_align_nominal(
        size_of::<MultirangeType>()
            .wrapping_add(
                ((*mr).rangeCount.wrapping_sub(1) as Size).wrapping_mul(size_of::<uint32>()),
            )
            .wrapping_add(((*mr).rangeCount as Size).wrapping_mul(size_of::<uint8>())),
        align,
    ))
}

/* 0x80000000 is an unsigned int in C */
const MULTIRANGE_ITEM_OFF_BIT: c_uint = 0x80000000;
#[inline(always)]
fn MULTIRANGE_ITEM_GET_OFFLEN(item: uint32) -> uint32 {
    item & 0x7FFFFFFF
}
#[inline(always)]
fn MULTIRANGE_ITEM_HAS_OFF(item: uint32) -> uint32 {
    item & MULTIRANGE_ITEM_OFF_BIT
}
const MULTIRANGE_ITEM_OFFSET_STRIDE: c_int = 4;

/*
 * The comparison functions are static functions of this file, so the
 * pointer has the Rust ABI.
 */
type multirange_bsearch_comparison = unsafe fn(
    typcache: *mut TypeCacheEntry,
    lower: *mut RangeBound,
    upper: *mut RangeBound,
    key: *mut c_void,
    match_: *mut bool,
) -> c_int;

/*
 * The C forward-declares get_multirange_io_data and multirange_canonicalize
 * here; Rust needs no forward declarations.
 */

/*
 *----------------------------------------------------------
 * I/O FUNCTIONS
 *----------------------------------------------------------
 */

/*
 * Converts string to multirange.
 *
 * We expect curly brackets to bound the list, with zero or more ranges
 * separated by commas.  We accept whitespace anywhere: before/after our
 * brackets and around the commas.  Ranges can be the empty literal or some
 * stuff inside parens/brackets.  Mostly we delegate parsing the individual
 * range contents to range_in, but we have to detect quoting and
 * backslash-escaping which can happen for range bounds.  Backslashes can
 * escape something inside or outside a quoted string, and a quoted string
 * can escape quote marks with either backslashes or double double-quotes.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn multirange_in(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(multirange_in);
    let input_str: *mut c_char = PG_GETARG_CSTRING(fcinfo, 0);
    let mltrngtypoid: Oid = PG_GETARG_OID(fcinfo, 1);
    let typmod: Oid = PG_GETARG_INT32(fcinfo, 2) as Oid;
    let escontext: *mut Node = (*fcinfo).context;
    let rangetyp: *mut TypeCacheEntry;
    let mut ranges_seen: int32 = 0;
    let mut range_count: int32 = 0;
    let mut range_capacity: int32 = 8;
    let mut range: *mut RangeType;
    let mut ranges: *mut *mut RangeType = palloc_array::<*mut RangeType>(range_capacity as Size);
    let cache: *mut MultirangeIOData;
    let ret: *mut MultirangeType;
    let mut parse_state: MultirangeParseState;
    let mut ptr: *const c_char = input_str;
    let mut range_str_begin: *const c_char = core::ptr::null();
    let mut range_str_len: int32;
    let mut range_str: *mut c_char;
    let mut range_datum: Datum = 0;

    cache = get_multirange_io_data(fcinfo, mltrngtypoid, IOFunc_input);
    rangetyp = (*(*cache).typcache).rngtype;

    /* consume whitespace */
    while *ptr != 0 && isspace(*ptr as c_uchar as c_int) != 0 {
        ptr = ptr.add(1);
    }

    if *ptr == b'{' as c_char {
        ptr = ptr.add(1);
    } else {
        ereturn!(
            escontext,
            0 as Datum,
            errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
            errmsg!("malformed multirange literal: \"%s\"", input_str),
            errdetail!("Missing left brace.")
        );
    }

    /* consume ranges */
    parse_state = MULTIRANGE_BEFORE_RANGE;
    while parse_state != MULTIRANGE_FINISHED {
        let ch: c_char = *ptr;

        if ch == 0 {
            ereturn!(
                escontext,
                0 as Datum,
                errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                errmsg!("malformed multirange literal: \"%s\"", input_str),
                errdetail!("Unexpected end of input.")
            );
        }

        /* skip whitespace */
        if isspace(ch as c_uchar as c_int) != 0 {
            ptr = ptr.add(1);
            continue;
        }

        match parse_state {
            MULTIRANGE_BEFORE_RANGE => {
                if ch == b'[' as c_char || ch == b'(' as c_char {
                    range_str_begin = ptr;
                    parse_state = MULTIRANGE_IN_RANGE;
                } else if ch == b'}' as c_char && ranges_seen == 0 {
                    parse_state = MULTIRANGE_FINISHED;
                } else if pg_strncasecmp(
                    ptr,
                    RANGE_EMPTY_LITERAL.as_ptr(),
                    strlen(RANGE_EMPTY_LITERAL.as_ptr()),
                ) == 0
                {
                    ranges_seen = ranges_seen.wrapping_add(1);
                    /* nothing to do with an empty range */
                    ptr = ptr.add(strlen(RANGE_EMPTY_LITERAL.as_ptr()) - 1);
                    parse_state = MULTIRANGE_AFTER_RANGE;
                } else {
                    ereturn!(
                        escontext,
                        0 as Datum,
                        errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                        errmsg!("malformed multirange literal: \"%s\"", input_str),
                        errdetail!("Expected range start.")
                    );
                }
            }
            MULTIRANGE_IN_RANGE => {
                if ch == b']' as c_char || ch == b')' as c_char {
                    range_str_len = (ptr.offset_from(range_str_begin) + 1) as int32;
                    range_str = pnstrdup(range_str_begin, range_str_len as Size);
                    if range_capacity == range_count {
                        range_capacity = range_capacity.wrapping_mul(2);
                        ranges = repalloc(
                            ranges as *mut c_void,
                            (range_capacity as Size).wrapping_mul(size_of::<*mut RangeType>()),
                        ) as *mut *mut RangeType;
                    }
                    ranges_seen = ranges_seen.wrapping_add(1);
                    if !InputFunctionCallSafe(
                        &raw mut (*cache).typioproc,
                        range_str,
                        (*cache).typioparam,
                        typmod as int32,
                        escontext,
                        &raw mut range_datum,
                    ) {
                        PG_RETURN_NULL!(fcinfo);
                    }
                    range = DatumGetRangeTypeP(range_datum);
                    if !RangeIsEmpty(range) {
                        *ranges.offset(range_count as isize) = range;
                        range_count += 1;
                    }
                    parse_state = MULTIRANGE_AFTER_RANGE;
                } else {
                    if ch == b'"' as c_char {
                        parse_state = MULTIRANGE_IN_RANGE_QUOTED;
                    } else if ch == b'\\' as c_char {
                        parse_state = MULTIRANGE_IN_RANGE_ESCAPED;
                    }

                    /*
                     * We will include this character into range_str once we
                     * find the end of the range value.
                     */
                }
            }
            MULTIRANGE_IN_RANGE_ESCAPED => {
                /*
                 * We will include this character into range_str once we find
                 * the end of the range value.
                 */
                parse_state = MULTIRANGE_IN_RANGE;
            }
            MULTIRANGE_IN_RANGE_QUOTED => {
                if ch == b'"' as c_char {
                    if *ptr.add(1) == b'"' as c_char {
                        /* two quote marks means an escaped quote mark */
                        ptr = ptr.add(1);
                    } else {
                        parse_state = MULTIRANGE_IN_RANGE;
                    }
                } else if ch == b'\\' as c_char {
                    parse_state = MULTIRANGE_IN_RANGE_QUOTED_ESCAPED;
                }

                /*
                 * We will include this character into range_str once we find
                 * the end of the range value.
                 */
            }
            MULTIRANGE_AFTER_RANGE => {
                if ch == b',' as c_char {
                    parse_state = MULTIRANGE_BEFORE_RANGE;
                } else if ch == b'}' as c_char {
                    parse_state = MULTIRANGE_FINISHED;
                } else {
                    ereturn!(
                        escontext,
                        0 as Datum,
                        errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                        errmsg!("malformed multirange literal: \"%s\"", input_str),
                        errdetail!("Expected comma or end of multirange.")
                    );
                }
            }
            MULTIRANGE_IN_RANGE_QUOTED_ESCAPED => {
                /*
                 * We will include this character into range_str once we find
                 * the end of the range value.
                 */
                parse_state = MULTIRANGE_IN_RANGE_QUOTED;
            }
            _ => {
                /* The C passes the unsigned enum to %d. */
                elog!(ERROR, "unknown parse state: %d", parse_state as c_int);
            }
        }
        ptr = ptr.add(1);
    }

    /* consume whitespace */
    while *ptr != 0 && isspace(*ptr as c_uchar as c_int) != 0 {
        ptr = ptr.add(1);
    }

    if *ptr != 0 {
        ereturn!(
            escontext,
            0 as Datum,
            errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
            errmsg!("malformed multirange literal: \"%s\"", input_str),
            errdetail!("Junk after closing right brace.")
        );
    }

    ret = make_multirange(mltrngtypoid, rangetyp, range_count, ranges);
    MultirangeTypePGetDatum(ret)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn multirange_out(fcinfo: FunctionCallInfo) -> Datum {
    let multirange: *mut MultirangeType = PG_GETARG_MULTIRANGE_P(fcinfo, 0);
    let mltrngtypoid: Oid = MultirangeTypeGetOid(multirange);
    let cache: *mut MultirangeIOData;
    let mut buf = MaybeUninit::<StringInfoData>::uninit();
    let buf: StringInfo = buf.as_mut_ptr();
    let mut range: *mut RangeType;
    let mut rangeStr: *mut c_char;
    let mut range_count: int32 = 0;
    let mut i: int32;
    let mut ranges: *mut *mut RangeType = null_mut();

    cache = get_multirange_io_data(fcinfo, mltrngtypoid, IOFunc_output);

    initStringInfo(buf);

    appendStringInfoChar(buf, b'{' as c_char);

    multirange_deserialize(
        (*(*cache).typcache).rngtype,
        multirange,
        &raw mut range_count,
        &raw mut ranges,
    );
    i = 0;
    while i < range_count {
        if i > 0 {
            appendStringInfoChar(buf, b',' as c_char);
        }
        range = *ranges.offset(i as isize);
        rangeStr = OutputFunctionCall(&raw mut (*cache).typioproc, RangeTypePGetDatum(range));
        appendStringInfoString(buf, rangeStr);
        i += 1;
    }

    appendStringInfoChar(buf, b'}' as c_char);

    CStringGetDatum((*buf).data)
}

/*
 * Binary representation: First an int32-sized count of ranges, followed by
 * ranges in their native binary representation.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn multirange_recv(fcinfo: FunctionCallInfo) -> Datum {
    let buf: StringInfo = PG_GETARG_POINTER(fcinfo, 0) as StringInfo;
    let mltrngtypoid: Oid = PG_GETARG_OID(fcinfo, 1);
    let typmod: int32 = PG_GETARG_INT32(fcinfo, 2);
    let cache: *mut MultirangeIOData;
    let range_count: int32;
    let ranges: *mut *mut RangeType;
    let ret: *mut MultirangeType;
    let mut tmpbuf = MaybeUninit::<StringInfoData>::uninit();
    let tmpbuf: StringInfo = tmpbuf.as_mut_ptr();

    cache = get_multirange_io_data(fcinfo, mltrngtypoid, IOFunc_receive);

    range_count = pq_getmsgint(buf, 4) as int32;
    /* palloc_array will enforce a more-or-less-sane range_count value */
    ranges = palloc_array::<*mut RangeType>(range_count as Size);

    initStringInfo(tmpbuf);
    let mut i: c_int = 0;
    while i < range_count {
        let range_len: uint32 = pq_getmsgint(buf, 4);
        let range_data: *const c_char = pq_getmsgbytes(buf, range_len as c_int);

        resetStringInfo(tmpbuf);
        appendBinaryStringInfo(tmpbuf, range_data as *const c_void, range_len as c_int);

        *ranges.offset(i as isize) = DatumGetRangeTypeP(ReceiveFunctionCall(
            &raw mut (*cache).typioproc,
            tmpbuf,
            (*cache).typioparam,
            typmod,
        ));
        i += 1;
    }
    pfree((*tmpbuf).data as *mut c_void);

    pq_getmsgend(buf);

    ret = make_multirange(
        mltrngtypoid,
        (*(*cache).typcache).rngtype,
        range_count,
        ranges,
    );
    MultirangeTypePGetDatum(ret)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn multirange_send(fcinfo: FunctionCallInfo) -> Datum {
    let multirange: *mut MultirangeType = PG_GETARG_MULTIRANGE_P(fcinfo, 0);
    let mltrngtypoid: Oid = MultirangeTypeGetOid(multirange);
    let mut buf = MaybeUninit::<StringInfoData>::uninit();
    let buf: StringInfo = buf.as_mut_ptr();
    let mut ranges: *mut *mut RangeType = null_mut();
    let mut range_count: int32 = 0;
    let cache: *mut MultirangeIOData;

    initStringInfo(buf);
    cache = get_multirange_io_data(fcinfo, mltrngtypoid, IOFunc_send);

    /* construct output */
    pq_begintypsend(buf);

    pq_sendint32(buf, (*multirange).rangeCount);

    multirange_deserialize(
        (*(*cache).typcache).rngtype,
        multirange,
        &raw mut range_count,
        &raw mut ranges,
    );
    let mut i: c_int = 0;
    while i < range_count {
        let range: Datum;
        let outputbytes: *mut bytea;

        range = RangeTypePGetDatum(*ranges.offset(i as isize));
        outputbytes = SendFunctionCall(&raw mut (*cache).typioproc, range);

        /*
         * In C, VARSIZE() is a Size and the difference is cut to uint32 by
         * pq_sendint32(); cutting first gives the same low 32 bits.
         */
        pq_sendint32(
            buf,
            (VARSIZE(outputbytes) as uint32).wrapping_sub(VARHDRSZ as uint32),
        );
        pq_sendbytes(
            buf,
            VARDATA(outputbytes) as *const c_void,
            (VARSIZE(outputbytes) as uint32).wrapping_sub(VARHDRSZ as uint32) as c_int,
        );
        i += 1;
    }

    PointerGetDatum(pq_endtypsend(buf))
}

/*
 * get_multirange_io_data: get cached information needed for multirange type I/O
 *
 * The multirange I/O functions need a bit more cached info than other multirange
 * functions, so they store a MultirangeIOData struct in fn_extra, not just a
 * pointer to a type cache entry.
 */
unsafe fn get_multirange_io_data(
    fcinfo: FunctionCallInfo,
    mltrngtypid: Oid,
    func: IOFuncSelector,
) -> *mut MultirangeIOData {
    pg_func!(get_multirange_io_data);
    let mut cache: *mut MultirangeIOData = (*(*fcinfo).flinfo).fn_extra as *mut MultirangeIOData;

    if cache.is_null() || (*(*cache).typcache).type_id != mltrngtypid {
        let mut typiofunc: Oid = 0;
        let mut typlen: int16 = 0;
        let mut typbyval: bool = false;
        let mut typalign: c_char = 0;
        let mut typdelim: c_char = 0;

        cache = MemoryContextAlloc((*(*fcinfo).flinfo).fn_mcxt, size_of::<MultirangeIOData>())
            as *mut MultirangeIOData;
        (*cache).typcache = lookup_type_cache(mltrngtypid, TYPECACHE_MULTIRANGE_INFO);
        if (*(*cache).typcache).rngtype.is_null() {
            elog!(ERROR, "type %u is not a multirange type", mltrngtypid);
        }

        /* get_type_io_data does more than we need, but is convenient */
        get_type_io_data(
            (*(*(*cache).typcache).rngtype).type_id,
            func,
            &raw mut typlen,
            &raw mut typbyval,
            &raw mut typalign,
            &raw mut typdelim,
            &raw mut (*cache).typioparam,
            &raw mut typiofunc,
        );

        if !OidIsValid(typiofunc) {
            /* this could only happen for receive or send */
            if func == IOFunc_receive {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_UNDEFINED_FUNCTION),
                    errmsg!(
                        "no binary input function available for type %s",
                        format_type_be((*(*(*cache).typcache).rngtype).type_id)
                    )
                );
            } else {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_UNDEFINED_FUNCTION),
                    errmsg!(
                        "no binary output function available for type %s",
                        format_type_be((*(*(*cache).typcache).rngtype).type_id)
                    )
                );
            }
        }
        fmgr_info_cxt(
            typiofunc,
            &raw mut (*cache).typioproc,
            (*(*fcinfo).flinfo).fn_mcxt,
        );

        (*(*fcinfo).flinfo).fn_extra = cache as *mut c_void;
    }

    cache
}

/*
 * Converts a list of arbitrary ranges into a list that is sorted and merged.
 * Changes the contents of `ranges`.
 *
 * Returns the number of slots actually used, which may be less than
 * input_range_count but never more.
 *
 * We assume that no input ranges are null, but empties are okay.
 */
unsafe fn multirange_canonicalize(
    rangetyp: *mut TypeCacheEntry,
    input_range_count: int32,
    ranges: *mut *mut RangeType,
) -> int32 {
    let mut lastRange: *mut RangeType = null_mut();
    let mut currentRange: *mut RangeType;
    let mut i: int32;
    let mut output_range_count: int32 = 0;

    /* Sort the ranges so we can find the ones that overlap/meet. */
    if !ranges.is_null() {
        qsort_arg(
            ranges as *mut c_void,
            input_range_count as usize,
            size_of::<*mut RangeType>(),
            Some(range_compare),
            rangetyp as *mut c_void,
        );
    }

    /* Now merge where possible: */
    i = 0;
    while i < input_range_count {
        currentRange = *ranges.offset(i as isize);
        if RangeIsEmpty(currentRange) {
            i += 1;
            continue;
        }

        if lastRange.is_null() {
            lastRange = currentRange;
            *ranges.offset(output_range_count as isize) = lastRange;
            output_range_count += 1;
            i += 1;
            continue;
        }

        /*
         * range_adjacent_internal gives true if *either* A meets B or B meets
         * A, which is not quite want we want, but we rely on the sorting
         * above to rule out B meets A ever happening.
         */
        if range_adjacent_internal(rangetyp, lastRange, currentRange) {
            /* The two ranges touch (without overlap), so merge them: */
            lastRange = range_union_internal(rangetyp, lastRange, currentRange, false);
            *ranges.offset((output_range_count - 1) as isize) = lastRange;
        } else if range_before_internal(rangetyp, lastRange, currentRange) {
            /* There's a gap, so make a new entry: */
            *ranges.offset(output_range_count as isize) = currentRange;
            lastRange = currentRange;
            output_range_count += 1;
        } else {
            /* They must overlap, so merge them: */
            lastRange = range_union_internal(rangetyp, lastRange, currentRange, true);
            *ranges.offset((output_range_count - 1) as isize) = lastRange;
        }
        i += 1;
    }

    output_range_count
}

/*
 *----------------------------------------------------------
 * SUPPORT FUNCTIONS
 *
 *	 These functions aren't in pg_proc, but are useful for
 *	 defining new generic multirange functions in C.
 *----------------------------------------------------------
 */

/*
 * multirange_get_typcache: get cached information about a multirange type
 *
 * This is for use by multirange-related functions that follow the convention
 * of using the fn_extra field as a pointer to the type cache entry for
 * the multirange type.  Functions that need to cache more information than
 * that must fend for themselves.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn multirange_get_typcache(
    fcinfo: FunctionCallInfo,
    mltrngtypid: Oid,
) -> *mut TypeCacheEntry {
    pg_func!(multirange_get_typcache);
    let mut typcache: *mut TypeCacheEntry = (*(*fcinfo).flinfo).fn_extra as *mut TypeCacheEntry;

    if typcache.is_null() || (*typcache).type_id != mltrngtypid {
        typcache = lookup_type_cache(mltrngtypid, TYPECACHE_MULTIRANGE_INFO);
        if (*typcache).rngtype.is_null() {
            elog!(ERROR, "type %u is not a multirange type", mltrngtypid);
        }
        (*(*fcinfo).flinfo).fn_extra = typcache as *mut c_void;
    }

    typcache
}

/*
 * Estimate size occupied by serialized multirange.
 */
unsafe fn multirange_size_estimate(
    rangetyp: *mut TypeCacheEntry,
    range_count: int32,
    ranges: *mut *mut RangeType,
) -> Size {
    pg_func!(multirange_size_estimate);
    let elemalign: c_char = (*(*rangetyp).rngelemtype).typalign;
    let elemalignby: uint8 = typalign_to_alignby(elemalign);
    let mut size: Size;
    let mut i: int32;

    /*
     * Count space for MultirangeType struct, items and flags.
     */
    size = att_nominal_alignby(
        size_of::<MultirangeType>()
            .wrapping_add(
                (Max(range_count.wrapping_sub(1), 0) as Size).wrapping_mul(size_of::<uint32>()),
            )
            .wrapping_add((range_count as Size).wrapping_mul(size_of::<uint8>())),
        elemalignby as usize,
    );

    /* Count space for range bounds */
    i = 0;
    while i < range_count {
        size = size.wrapping_add(att_nominal_alignby(
            VARSIZE(*ranges.offset(i as isize))
                .wrapping_sub(size_of::<RangeType>())
                .wrapping_sub(size_of::<c_char>()),
            elemalignby as usize,
        ));

        if !AllocSizeIsValid(size) {
            ereport!(
                ERROR,
                errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
                errmsg!("multirange is too big")
            );
        }
        i += 1;
    }

    size
}

/*
 * Write multirange data into pre-allocated space.
 */
unsafe fn write_multirange_data(
    multirange: *mut MultirangeType,
    rangetyp: *mut TypeCacheEntry,
    range_count: int32,
    ranges: *mut *mut RangeType,
) {
    let items: *mut uint32;
    let mut prev_offset: uint32 = 0;
    let flags: *mut uint8;
    let mut i: int32;
    let begin: *const c_char;
    let mut ptr: *mut c_char;
    let elemalign: c_char = (*(*rangetyp).rngelemtype).typalign;
    let elemalignby: uint8 = typalign_to_alignby(elemalign);

    items = MultirangeGetItemsPtr(multirange);
    flags = MultirangeGetFlagsPtr(multirange);
    ptr = MultirangeGetBoundariesPtr(multirange, elemalign);
    begin = ptr;
    i = 0;
    while i < range_count {
        let len: uint32;

        if i > 0 {
            /*
             * Every range, except the first one, has an item.  Every
             * MULTIRANGE_ITEM_OFFSET_STRIDE item contains an offset, others
             * contain lengths.
             */
            *items.offset((i - 1) as isize) = ptr.offset_from(begin) as uint32;
            if (i % MULTIRANGE_ITEM_OFFSET_STRIDE) != 0 {
                *items.offset((i - 1) as isize) =
                    (*items.offset((i - 1) as isize)).wrapping_sub(prev_offset);
            } else {
                *items.offset((i - 1) as isize) |= MULTIRANGE_ITEM_OFF_BIT;
            }
            prev_offset = ptr.offset_from(begin) as uint32;
        }
        /* a char pointer, so the count of sizeof(char) is one element */
        #[allow(clippy::size_of_in_element_count)]
        {
            *flags.offset(i as isize) = *(*ranges.offset(i as isize) as *mut c_char)
                .add(VARSIZE(*ranges.offset(i as isize)))
                .sub(size_of::<c_char>()) as uint8;
        }
        len = VARSIZE(*ranges.offset(i as isize))
            .wrapping_sub(size_of::<RangeType>())
            .wrapping_sub(size_of::<c_char>()) as uint32;
        memcpy(
            ptr as *mut c_void,
            (*ranges.offset(i as isize)).add(1) as *const c_void,
            len as usize,
        );
        ptr = ptr.add(att_nominal_alignby(len as usize, elemalignby as usize));
        i += 1;
    }
}

/*
 * This serializes the multirange from a list of non-null ranges.  It also
 * sorts the ranges and merges any that touch.  The ranges should already be
 * detoasted, and there should be no NULLs.  This should be used by most
 * callers.
 *
 * Note that we may change the `ranges` parameter (the pointers, but not
 * any already-existing RangeType contents).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn make_multirange(
    mltrngtypoid: Oid,
    rangetyp: *mut TypeCacheEntry,
    mut range_count: int32,
    ranges: *mut *mut RangeType,
) -> *mut MultirangeType {
    let multirange: *mut MultirangeType;
    let size: Size;

    /* Sort and merge input ranges. */
    range_count = multirange_canonicalize(rangetyp, range_count, ranges);

    /* Note: zero-fill is required here, just as in heap tuples */
    size = multirange_size_estimate(rangetyp, range_count, ranges);
    multirange = palloc0(size) as *mut MultirangeType;
    SET_VARSIZE(multirange, size);

    /* Now fill in the datum */
    (*multirange).multirangetypid = mltrngtypoid;
    (*multirange).rangeCount = range_count as uint32;

    write_multirange_data(multirange, rangetyp, range_count, ranges);

    multirange
}

/*
 * Get offset of bounds values of the i'th range in the multirange.
 */
unsafe fn multirange_get_bounds_offset(multirange: *const MultirangeType, mut i: int32) -> uint32 {
    let items: *mut uint32 = MultirangeGetItemsPtr(multirange);
    let mut offset: uint32 = 0;

    /*
     * Summarize lengths till we meet an offset.
     */
    while i > 0 {
        offset = offset.wrapping_add(MULTIRANGE_ITEM_GET_OFFLEN(*items.offset((i - 1) as isize)));
        if MULTIRANGE_ITEM_HAS_OFF(*items.offset((i - 1) as isize)) != 0 {
            break;
        }
        i -= 1;
    }
    offset
}

/*
 * Fetch the i'th range from the multirange.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn multirange_get_range(
    rangetyp: *mut TypeCacheEntry,
    multirange: *const MultirangeType,
    i: c_int,
) -> *mut RangeType {
    let offset: uint32;
    let flags: uint8;
    let begin: *const c_char;
    let mut ptr: *mut c_char;
    let typlen: int16 = (*(*rangetyp).rngelemtype).typlen;
    let typalign: c_char = (*(*rangetyp).rngelemtype).typalign;
    let len: uint32;
    let range: *mut RangeType;

    Assert!((i as uint32) < (*multirange).rangeCount);

    offset = multirange_get_bounds_offset(multirange, i);
    flags = *MultirangeGetFlagsPtr(multirange).offset(i as isize);
    ptr = MultirangeGetBoundariesPtr(multirange, typalign).add(offset as usize);
    begin = ptr;

    /*
     * Calculate the size of bound values.  In principle, we could get offset
     * of the next range bound values and calculate accordingly.  But range
     * bound values are aligned, so we have to walk the values to get the
     * exact size.
     *
     * The C passes the char pointer as the macros' cur_offset; its address
     * is computed with here and put back with with_addr.
     */
    if RANGE_HAS_LBOUND(flags as c_int) {
        ptr = ptr.with_addr(att_addlength_pointer(ptr.addr(), typlen as c_int, ptr));
    }
    if RANGE_HAS_UBOUND(flags as c_int) {
        ptr = ptr.with_addr(att_align_pointer(
            ptr.addr(),
            typalign,
            typlen as c_int,
            ptr,
        ));
        ptr = ptr.with_addr(att_addlength_pointer(ptr.addr(), typlen as c_int, ptr));
    }
    len = (ptr.offset_from(begin) as usize)
        .wrapping_add(size_of::<RangeType>())
        .wrapping_add(size_of::<uint8>()) as uint32;

    range = palloc0(len as Size) as *mut RangeType;
    SET_VARSIZE(range, len as Size);
    (*range).rangetypid = (*rangetyp).type_id;

    memcpy(
        range.add(1) as *mut c_void,
        begin as *const c_void,
        ptr.offset_from(begin) as usize,
    );
    *(range.add(1) as *mut uint8).offset(ptr.offset_from(begin)) = flags;

    range
}

/*
 * Fetch bounds from the i'th range of the multirange.  This is the shortcut for
 * doing the same thing as multirange_get_range() + range_deserialize(), but
 * performing fewer operations.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn multirange_get_bounds(
    rangetyp: *mut TypeCacheEntry,
    multirange: *const MultirangeType,
    i: uint32,
    lower: *mut RangeBound,
    upper: *mut RangeBound,
) {
    let offset: uint32;
    let flags: uint8;
    let mut ptr: *const c_char;
    let typlen: int16 = (*(*rangetyp).rngelemtype).typlen;
    let typalign: c_char = (*(*rangetyp).rngelemtype).typalign;
    let typbyval: bool = (*(*rangetyp).rngelemtype).typbyval;
    let lbound: Datum;
    let ubound: Datum;

    Assert!(i < (*multirange).rangeCount);

    offset = multirange_get_bounds_offset(multirange, i as int32);
    flags = *MultirangeGetFlagsPtr(multirange).offset(i as isize);
    ptr = MultirangeGetBoundariesPtr(multirange, typalign).add(offset as usize);

    /* multirange can't contain empty ranges */
    Assert!((flags as c_int & RANGE_EMPTY) == 0);

    /* fetch lower bound, if any */
    if RANGE_HAS_LBOUND(flags as c_int) {
        /* att_align_pointer cannot be necessary here */
        lbound = fetch_att(ptr, typbyval, typlen as c_int);
        ptr = ptr.with_addr(att_addlength_pointer(ptr.addr(), typlen as c_int, ptr));
    } else {
        lbound = 0 as Datum;
    }

    /* fetch upper bound, if any */
    if RANGE_HAS_UBOUND(flags as c_int) {
        ptr = ptr.with_addr(att_align_pointer(
            ptr.addr(),
            typalign,
            typlen as c_int,
            ptr,
        ));
        ubound = fetch_att(ptr, typbyval, typlen as c_int);
        /* no need for att_addlength_pointer */
    } else {
        ubound = 0 as Datum;
    }

    /* emit results */
    (*lower).val = lbound;
    (*lower).infinite = (flags as c_int & RANGE_LB_INF) != 0;
    (*lower).inclusive = (flags as c_int & RANGE_LB_INC) != 0;
    (*lower).lower = true;

    (*upper).val = ubound;
    (*upper).infinite = (flags as c_int & RANGE_UB_INF) != 0;
    (*upper).inclusive = (flags as c_int & RANGE_UB_INC) != 0;
    (*upper).lower = false;
}

/*
 * Construct union range from the multirange.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn multirange_get_union_range(
    rangetyp: *mut TypeCacheEntry,
    mr: *const MultirangeType,
) -> *mut RangeType {
    let mut lower = MaybeUninit::<RangeBound>::uninit();
    let mut upper = MaybeUninit::<RangeBound>::uninit();
    let mut tmp = MaybeUninit::<RangeBound>::uninit();

    if MultirangeIsEmpty(mr) {
        return make_empty_range(rangetyp);
    }

    multirange_get_bounds(rangetyp, mr, 0, lower.as_mut_ptr(), tmp.as_mut_ptr());
    multirange_get_bounds(
        rangetyp,
        mr,
        (*mr).rangeCount - 1,
        tmp.as_mut_ptr(),
        upper.as_mut_ptr(),
    );

    make_range(
        rangetyp,
        lower.as_mut_ptr(),
        upper.as_mut_ptr(),
        false,
        null_mut(),
    )
}

/*
 * multirange_deserialize: deconstruct a multirange value
 *
 * NB: the given multirange object must be fully detoasted; it cannot have a
 * short varlena header.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn multirange_deserialize(
    rangetyp: *mut TypeCacheEntry,
    multirange: *const MultirangeType,
    range_count: *mut int32,
    ranges: *mut *mut *mut RangeType,
) {
    *range_count = (*multirange).rangeCount as int32;

    /* Convert each ShortRangeType into a RangeType */
    if *range_count > 0 {
        let mut i: c_int;

        *ranges = palloc_array::<*mut RangeType>(*range_count as Size);
        i = 0;
        while i < *range_count {
            *(*ranges).offset(i as isize) = multirange_get_range(rangetyp, multirange, i);
            i += 1;
        }
    } else {
        *ranges = null_mut();
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn make_empty_multirange(
    mltrngtypoid: Oid,
    rangetyp: *mut TypeCacheEntry,
) -> *mut MultirangeType {
    make_multirange(mltrngtypoid, rangetyp, 0, null_mut())
}

/*
 * Similar to range_overlaps_internal(), but takes range bounds instead of
 * ranges as arguments.
 */
unsafe fn range_bounds_overlaps(
    typcache: *mut TypeCacheEntry,
    lower1: *mut RangeBound,
    upper1: *mut RangeBound,
    lower2: *mut RangeBound,
    upper2: *mut RangeBound,
) -> bool {
    if range_cmp_bounds(typcache, lower1, lower2) >= 0
        && range_cmp_bounds(typcache, lower1, upper2) <= 0
    {
        return true;
    }

    if range_cmp_bounds(typcache, lower2, lower1) >= 0
        && range_cmp_bounds(typcache, lower2, upper1) <= 0
    {
        return true;
    }

    false
}

/*
 * Similar to range_contains_internal(), but takes range bounds instead of
 * ranges as arguments.
 */
#[allow(clippy::needless_bool)] /* the C ends with if (...) return true; return false; */
unsafe fn range_bounds_contains(
    typcache: *mut TypeCacheEntry,
    lower1: *mut RangeBound,
    upper1: *mut RangeBound,
    lower2: *mut RangeBound,
    upper2: *mut RangeBound,
) -> bool {
    if range_cmp_bounds(typcache, lower1, lower2) <= 0
        && range_cmp_bounds(typcache, upper1, upper2) >= 0
    {
        return true;
    }

    false
}

/*
 * Check if the given key matches any range in multirange using binary search.
 * If the required range isn't found, that counts as a mismatch.  When the
 * required range is found, the comparison function can still report this as
 * either match or mismatch.  For instance, if we search for containment, we can
 * found a range, which is overlapping but not containing the key range, and
 * that would count as a mismatch.
 */
unsafe fn multirange_bsearch_match(
    typcache: *mut TypeCacheEntry,
    mr: *const MultirangeType,
    key: *mut c_void,
    cmp_func: multirange_bsearch_comparison,
) -> bool {
    let mut l: uint32;
    let mut u: uint32;
    let mut idx: uint32;
    let mut comparison: c_int;
    let mut match_: bool = false;

    l = 0;
    u = (*mr).rangeCount;
    while l < u {
        let mut lower = MaybeUninit::<RangeBound>::uninit();
        let mut upper = MaybeUninit::<RangeBound>::uninit();

        idx = l.wrapping_add(u) / 2;
        multirange_get_bounds(typcache, mr, idx, lower.as_mut_ptr(), upper.as_mut_ptr());
        comparison = cmp_func(
            typcache,
            lower.as_mut_ptr(),
            upper.as_mut_ptr(),
            key,
            &raw mut match_,
        );

        if comparison < 0 {
            u = idx;
        } else if comparison > 0 {
            l = idx + 1;
        } else {
            return match_;
        }
    }

    false
}

/*
 *----------------------------------------------------------
 * GENERIC FUNCTIONS
 *----------------------------------------------------------
 */

/*
 * Construct multirange value from zero or more ranges.  Since this is a
 * variadic function we get passed an array.  The array must contain ranges
 * that match our return value, and there must be no NULLs.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn multirange_constructor2(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(multirange_constructor2);
    let mltrngtypid: Oid = get_fn_expr_rettype((*fcinfo).flinfo);
    let rngtypid: Oid;
    let typcache: *mut TypeCacheEntry;
    let rangetyp: *mut TypeCacheEntry;
    let rangeArray: *mut ArrayType;
    let mut range_count: c_int = 0;
    let mut elements: *mut Datum = null_mut();
    let mut nulls: *mut bool = null_mut();
    let ranges: *mut *mut RangeType;
    let dims: c_int;
    let mut i: c_int;

    typcache = multirange_get_typcache(fcinfo, mltrngtypid);
    rangetyp = (*typcache).rngtype;

    /*
     * A no-arg invocation should call multirange_constructor0 instead, but
     * returning an empty range is what that does.
     */

    if PG_NARGS(fcinfo) == 0 {
        return MultirangeTypePGetDatum(make_multirange(mltrngtypid, rangetyp, 0, null_mut()));
    }

    /*
     * This check should be guaranteed by our signature, but let's do it just
     * in case.
     */

    if PG_ARGISNULL(fcinfo, 0) {
        elog!(ERROR, "multirange values cannot contain null members");
    }

    rangeArray = PG_GETARG_ARRAYTYPE_P(fcinfo, 0);

    dims = ARR_NDIM(rangeArray);
    if dims > 1 {
        ereport!(
            ERROR,
            errcode(ERRCODE_CARDINALITY_VIOLATION),
            errmsg!("multiranges cannot be constructed from multidimensional arrays")
        );
    }

    rngtypid = ARR_ELEMTYPE(rangeArray);
    if rngtypid != (*rangetyp).type_id {
        elog!(ERROR, "type %u does not match constructor type", rngtypid);
    }

    /*
     * Be careful: we can still be called with zero ranges, like this:
     * `int4multirange(variadic '{}'::int4range[])
     */
    if dims == 0 {
        range_count = 0;
        ranges = null_mut();
    } else {
        deconstruct_array(
            rangeArray,
            rngtypid,
            (*rangetyp).typlen as c_int,
            (*rangetyp).typbyval,
            (*rangetyp).typalign,
            &raw mut elements,
            &raw mut nulls,
            &raw mut range_count,
        );

        ranges = palloc0((range_count as Size).wrapping_mul(size_of::<*mut RangeType>()))
            as *mut *mut RangeType;
        i = 0;
        while i < range_count {
            if *nulls.offset(i as isize) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_NULL_VALUE_NOT_ALLOWED),
                    errmsg!("multirange values cannot contain null members")
                );
            }

            /* make_multirange will do its own copy */
            *ranges.offset(i as isize) = DatumGetRangeTypeP(*elements.offset(i as isize));
            i += 1;
        }
    }

    MultirangeTypePGetDatum(make_multirange(mltrngtypid, rangetyp, range_count, ranges))
}

/*
 * Construct multirange value from a single range.  It'd be nice if we could
 * just use multirange_constructor2 for this case, but we need a non-variadic
 * single-arg function to let us define a CAST from a range to its multirange.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn multirange_constructor1(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(multirange_constructor1);
    let mltrngtypid: Oid = get_fn_expr_rettype((*fcinfo).flinfo);
    let rngtypid: Oid;
    let typcache: *mut TypeCacheEntry;
    let rangetyp: *mut TypeCacheEntry;
    let mut range: *mut RangeType;

    typcache = multirange_get_typcache(fcinfo, mltrngtypid);
    rangetyp = (*typcache).rngtype;

    /*
     * This check should be guaranteed by our signature, but let's do it just
     * in case.
     */

    if PG_ARGISNULL(fcinfo, 0) {
        elog!(ERROR, "multirange values cannot contain null members");
    }

    range = PG_GETARG_RANGE_P(fcinfo, 0);

    /* Make sure the range type matches. */
    rngtypid = RangeTypeGetOid(range);
    if rngtypid != (*rangetyp).type_id {
        elog!(ERROR, "type %u does not match constructor type", rngtypid);
    }

    MultirangeTypePGetDatum(make_multirange(mltrngtypid, rangetyp, 1, &raw mut range))
}

/*
 * Constructor just like multirange_constructor1, but opr_sanity gets angry
 * if the same internal function handles multiple functions with different arg
 * counts.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn multirange_constructor0(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(multirange_constructor0);
    let mltrngtypid: Oid;
    let typcache: *mut TypeCacheEntry;
    let rangetyp: *mut TypeCacheEntry;

    /* This should always be called without arguments */
    if PG_NARGS(fcinfo) != 0 {
        elog!(
            ERROR,
            "niladic multirange constructor must not receive arguments"
        );
    }

    mltrngtypid = get_fn_expr_rettype((*fcinfo).flinfo);
    typcache = multirange_get_typcache(fcinfo, mltrngtypid);
    rangetyp = (*typcache).rngtype;

    MultirangeTypePGetDatum(make_multirange(mltrngtypid, rangetyp, 0, null_mut()))
}

/* multirange, multirange -> multirange type functions */

/* multirange union */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn multirange_union(fcinfo: FunctionCallInfo) -> Datum {
    let mr1: *mut MultirangeType = PG_GETARG_MULTIRANGE_P(fcinfo, 0);
    let mr2: *mut MultirangeType = PG_GETARG_MULTIRANGE_P(fcinfo, 1);
    let typcache: *mut TypeCacheEntry;
    let mut range_count1: int32 = 0;
    let mut range_count2: int32 = 0;
    let range_count3: int32;
    let mut ranges1: *mut *mut RangeType = null_mut();
    let mut ranges2: *mut *mut RangeType = null_mut();
    let ranges3: *mut *mut RangeType;

    if MultirangeIsEmpty(mr1) {
        return MultirangeTypePGetDatum(mr2);
    }
    if MultirangeIsEmpty(mr2) {
        return MultirangeTypePGetDatum(mr1);
    }

    typcache = multirange_get_typcache(fcinfo, MultirangeTypeGetOid(mr1));

    multirange_deserialize(
        (*typcache).rngtype,
        mr1,
        &raw mut range_count1,
        &raw mut ranges1,
    );
    multirange_deserialize(
        (*typcache).rngtype,
        mr2,
        &raw mut range_count2,
        &raw mut ranges2,
    );

    range_count3 = range_count1.wrapping_add(range_count2);
    ranges3 = palloc0((range_count3 as Size).wrapping_mul(size_of::<*mut RangeType>()))
        as *mut *mut RangeType;
    memcpy(
        ranges3 as *mut c_void,
        ranges1 as *const c_void,
        (range_count1 as Size).wrapping_mul(size_of::<*mut RangeType>()),
    );
    memcpy(
        ranges3.offset(range_count1 as isize) as *mut c_void,
        ranges2 as *const c_void,
        (range_count2 as Size).wrapping_mul(size_of::<*mut RangeType>()),
    );
    MultirangeTypePGetDatum(make_multirange(
        (*typcache).type_id,
        (*typcache).rngtype,
        range_count3,
        ranges3,
    ))
}

/* multirange minus */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn multirange_minus(fcinfo: FunctionCallInfo) -> Datum {
    let mr1: *mut MultirangeType = PG_GETARG_MULTIRANGE_P(fcinfo, 0);
    let mr2: *mut MultirangeType = PG_GETARG_MULTIRANGE_P(fcinfo, 1);
    let mltrngtypoid: Oid = MultirangeTypeGetOid(mr1);
    let typcache: *mut TypeCacheEntry;
    let rangetyp: *mut TypeCacheEntry;
    let mut range_count1: int32 = 0;
    let mut range_count2: int32 = 0;
    let mut ranges1: *mut *mut RangeType = null_mut();
    let mut ranges2: *mut *mut RangeType = null_mut();

    typcache = multirange_get_typcache(fcinfo, mltrngtypoid);
    rangetyp = (*typcache).rngtype;

    if MultirangeIsEmpty(mr1) || MultirangeIsEmpty(mr2) {
        return MultirangeTypePGetDatum(mr1);
    }

    multirange_deserialize(
        (*typcache).rngtype,
        mr1,
        &raw mut range_count1,
        &raw mut ranges1,
    );
    multirange_deserialize(
        (*typcache).rngtype,
        mr2,
        &raw mut range_count2,
        &raw mut ranges2,
    );

    MultirangeTypePGetDatum(multirange_minus_internal(
        mltrngtypoid,
        rangetyp,
        range_count1,
        ranges1,
        range_count2,
        ranges2,
    ))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn multirange_minus_internal(
    mltrngtypoid: Oid,
    rangetyp: *mut TypeCacheEntry,
    range_count1: int32,
    ranges1: *mut *mut RangeType,
    range_count2: int32,
    ranges2: *mut *mut RangeType,
) -> *mut MultirangeType {
    let mut r1: *mut RangeType;
    let mut r2: *mut RangeType;
    let ranges3: *mut *mut RangeType;
    let mut range_count3: int32;
    let mut i1: int32;
    let mut i2: int32;

    /*
     * Worst case: every range in ranges1 makes a different cut to some range
     * in ranges2.
     */
    ranges3 = palloc0(
        (range_count1.wrapping_add(range_count2) as Size).wrapping_mul(size_of::<*mut RangeType>()),
    ) as *mut *mut RangeType;
    range_count3 = 0;

    /*
     * For each range in mr1, keep subtracting until it's gone or the ranges
     * in mr2 have passed it. After a subtraction we assign what's left back
     * to r1. The parallel progress through mr1 and mr2 is similar to
     * multirange_overlaps_multirange_internal.
     */
    r2 = *ranges2;
    i1 = 0;
    i2 = 0;
    while i1 < range_count1 {
        r1 = *ranges1.offset(i1 as isize);

        /* Discard r2s while r2 << r1 */
        while !r2.is_null() && range_before_internal(rangetyp, r2, r1) {
            i2 += 1;
            r2 = if i2 >= range_count2 {
                null_mut()
            } else {
                *ranges2.offset(i2 as isize)
            };
        }

        while !r2.is_null() {
            if range_split_internal(
                rangetyp,
                r1,
                r2,
                ranges3.offset(range_count3 as isize),
                &raw mut r1,
            ) {
                /*
                 * If r2 takes a bite out of the middle of r1, we need two
                 * outputs
                 */
                range_count3 += 1;
                i2 += 1;
                r2 = if i2 >= range_count2 {
                    null_mut()
                } else {
                    *ranges2.offset(i2 as isize)
                };
            } else if range_overlaps_internal(rangetyp, r1, r2) {
                /*
                 * If r2 overlaps r1, replace r1 with r1 - r2.
                 */
                r1 = range_minus_internal(rangetyp, r1, r2);

                /*
                 * If r2 goes past r1, then we need to stay with it, in case
                 * it hits future r1s. Otherwise we need to keep r1, in case
                 * future r2s hit it. Since we already subtracted, there's no
                 * point in using the overright/overleft calls.
                 */
                if RangeIsEmpty(r1) || range_before_internal(rangetyp, r1, r2) {
                    break;
                } else {
                    i2 += 1;
                    r2 = if i2 >= range_count2 {
                        null_mut()
                    } else {
                        *ranges2.offset(i2 as isize)
                    };
                }
            } else {
                /*
                 * This and all future r2s are past r1, so keep them. Also
                 * assign whatever is left of r1 to the result.
                 */
                break;
            }
        }

        /*
         * Nothing else can remove anything from r1, so keep it. Even if r1 is
         * empty here, make_multirange will remove it.
         */
        *ranges3.offset(range_count3 as isize) = r1;
        range_count3 += 1;
        i1 += 1;
    }

    make_multirange(mltrngtypoid, rangetyp, range_count3, ranges3)
}

/*
 * multirange_minus_multi - like multirange_minus but returning the result as a
 * SRF, with no rows if the result would be empty.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn multirange_minus_multi(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(multirange_minus_multi);
    let mut funcctx: *mut FuncCallContext;
    let oldcontext: MemoryContext;

    if !SRF_IS_FIRSTCALL(fcinfo) {
        /* We never have more than one result */
        funcctx = SRF_PERCALL_SETUP(fcinfo);
        SRF_RETURN_DONE!(fcinfo, funcctx);
    } else {
        let mr1: *mut MultirangeType;
        let mr2: *mut MultirangeType;
        let mltrngtypoid: Oid;
        let typcache: *mut TypeCacheEntry;
        let rangetyp: *mut TypeCacheEntry;
        let mut range_count1: int32 = 0;
        let mut range_count2: int32 = 0;
        let mut ranges1: *mut *mut RangeType = null_mut();
        let mut ranges2: *mut *mut RangeType = null_mut();
        let mr: *mut MultirangeType;

        funcctx = SRF_FIRSTCALL_INIT(fcinfo);

        /*
         * switch to memory context appropriate for multiple function calls
         */
        oldcontext = MemoryContextSwitchTo((*funcctx).multi_call_memory_ctx);

        /* get args, detoasting into multi-call memory context */
        mr1 = PG_GETARG_MULTIRANGE_P(fcinfo, 0);
        mr2 = PG_GETARG_MULTIRANGE_P(fcinfo, 1);

        mltrngtypoid = MultirangeTypeGetOid(mr1);
        typcache = lookup_type_cache(mltrngtypoid, TYPECACHE_MULTIRANGE_INFO);
        if (*typcache).rngtype.is_null() {
            elog!(ERROR, "type %u is not a multirange type", mltrngtypoid);
        }
        rangetyp = (*typcache).rngtype;

        if MultirangeIsEmpty(mr1) || MultirangeIsEmpty(mr2) {
            mr = mr1;
        } else {
            multirange_deserialize(rangetyp, mr1, &raw mut range_count1, &raw mut ranges1);
            multirange_deserialize(rangetyp, mr2, &raw mut range_count2, &raw mut ranges2);

            mr = multirange_minus_internal(
                mltrngtypoid,
                rangetyp,
                range_count1,
                ranges1,
                range_count2,
                ranges2,
            );
        }

        MemoryContextSwitchTo(oldcontext);

        funcctx = SRF_PERCALL_SETUP(fcinfo);
        if MultirangeIsEmpty(mr) {
            SRF_RETURN_DONE!(fcinfo, funcctx);
        } else {
            SRF_RETURN_NEXT!(fcinfo, funcctx, MultirangeTypePGetDatum(mr));
        }
    }
}

/* multirange intersection */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn multirange_intersect(fcinfo: FunctionCallInfo) -> Datum {
    let mr1: *mut MultirangeType = PG_GETARG_MULTIRANGE_P(fcinfo, 0);
    let mr2: *mut MultirangeType = PG_GETARG_MULTIRANGE_P(fcinfo, 1);
    let mltrngtypoid: Oid = MultirangeTypeGetOid(mr1);
    let typcache: *mut TypeCacheEntry;
    let rangetyp: *mut TypeCacheEntry;
    let mut range_count1: int32 = 0;
    let mut range_count2: int32 = 0;
    let mut ranges1: *mut *mut RangeType = null_mut();
    let mut ranges2: *mut *mut RangeType = null_mut();

    typcache = multirange_get_typcache(fcinfo, mltrngtypoid);
    rangetyp = (*typcache).rngtype;

    if MultirangeIsEmpty(mr1) || MultirangeIsEmpty(mr2) {
        return MultirangeTypePGetDatum(make_empty_multirange(mltrngtypoid, rangetyp));
    }

    multirange_deserialize(rangetyp, mr1, &raw mut range_count1, &raw mut ranges1);
    multirange_deserialize(rangetyp, mr2, &raw mut range_count2, &raw mut ranges2);

    MultirangeTypePGetDatum(multirange_intersect_internal(
        mltrngtypoid,
        rangetyp,
        range_count1,
        ranges1,
        range_count2,
        ranges2,
    ))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn multirange_intersect_internal(
    mltrngtypoid: Oid,
    rangetyp: *mut TypeCacheEntry,
    range_count1: int32,
    ranges1: *mut *mut RangeType,
    range_count2: int32,
    ranges2: *mut *mut RangeType,
) -> *mut MultirangeType {
    let mut r1: *mut RangeType;
    let mut r2: *mut RangeType;
    let ranges3: *mut *mut RangeType;
    let mut range_count3: int32;
    let mut i1: int32;
    let mut i2: int32;

    if range_count1 == 0 || range_count2 == 0 {
        return make_multirange(mltrngtypoid, rangetyp, 0, null_mut());
    }

    /*-----------------------------------------------
     * Worst case is a stitching pattern like this:
     *
     * mr1: --- --- --- ---
     * mr2:   --- --- ---
     * mr3:   - - - - - -
     *
     * That seems to be range_count1 + range_count2 - 1,
     * but one extra won't hurt.
     *-----------------------------------------------
     */
    ranges3 = palloc0(
        (range_count1.wrapping_add(range_count2) as Size).wrapping_mul(size_of::<*mut RangeType>()),
    ) as *mut *mut RangeType;
    range_count3 = 0;

    /*
     * For each range in mr1, keep intersecting until the ranges in mr2 have
     * passed it. The parallel progress through mr1 and mr2 is similar to
     * multirange_minus_multirange_internal, but we don't have to assign back
     * to r1.
     */
    r2 = *ranges2;
    i1 = 0;
    i2 = 0;
    while i1 < range_count1 {
        r1 = *ranges1.offset(i1 as isize);

        /* Discard r2s while r2 << r1 */
        while !r2.is_null() && range_before_internal(rangetyp, r2, r1) {
            i2 += 1;
            r2 = if i2 >= range_count2 {
                null_mut()
            } else {
                *ranges2.offset(i2 as isize)
            };
        }

        while !r2.is_null() {
            if range_overlaps_internal(rangetyp, r1, r2) {
                /* Keep the overlapping part */
                *ranges3.offset(range_count3 as isize) = range_intersect_internal(rangetyp, r1, r2);
                range_count3 += 1;

                /* If we "used up" all of r2, go to the next one... */
                if range_overleft_internal(rangetyp, r2, r1) {
                    i2 += 1;
                    r2 = if i2 >= range_count2 {
                        null_mut()
                    } else {
                        *ranges2.offset(i2 as isize)
                    };
                }
                /* ...otherwise go to the next r1 */
                else {
                    break;
                }
            } else {
                /* We're past r1, so move to the next one */
                break;
            }
        }

        /* If we're out of r2s, there can be no more intersections */
        if r2.is_null() {
            break;
        }
        i1 += 1;
    }

    make_multirange(mltrngtypoid, rangetyp, range_count3, ranges3)
}

/*
 * range_agg_transfn: combine adjacent/overlapping ranges.
 *
 * All we do here is gather the input ranges into an array
 * so that the finalfn can sort and combine them.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn range_agg_transfn(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(range_agg_transfn);
    let mut aggContext: MemoryContext = null_mut();
    let rngtypoid: Oid;
    let state: *mut ArrayBuildState;

    if AggCheckCallContext(fcinfo, &raw mut aggContext) == 0 {
        elog!(ERROR, "range_agg_transfn called in non-aggregate context");
    }

    rngtypoid = get_fn_expr_argtype((*fcinfo).flinfo, 1);
    if !type_is_range(rngtypoid) {
        elog!(ERROR, "range_agg must be called with a range");
    }

    if PG_ARGISNULL(fcinfo, 0) {
        state = initArrayResult(rngtypoid, aggContext, false);
    } else {
        state = PG_GETARG_POINTER(fcinfo, 0) as *mut ArrayBuildState;
    }

    /* skip NULLs */
    if !PG_ARGISNULL(fcinfo, 1) {
        accumArrayResult(
            state,
            PG_GETARG_DATUM(fcinfo, 1),
            false,
            rngtypoid,
            aggContext,
        );
    }

    PointerGetDatum(state)
}

/*
 * range_agg_finalfn: use our internal array to merge touching ranges.
 *
 * Shared by range_agg_finalfn(anyrange) and
 * multirange_agg_finalfn(anymultirange).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn range_agg_finalfn(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(range_agg_finalfn);
    let mut aggContext: MemoryContext = null_mut();
    let mltrngtypoid: Oid;
    let typcache: *mut TypeCacheEntry;
    let state: *mut ArrayBuildState;
    let range_count: int32;
    let ranges: *mut *mut RangeType;
    let mut i: c_int;

    if AggCheckCallContext(fcinfo, &raw mut aggContext) == 0 {
        elog!(ERROR, "range_agg_finalfn called in non-aggregate context");
    }

    state = if PG_ARGISNULL(fcinfo, 0) {
        null_mut()
    } else {
        PG_GETARG_POINTER(fcinfo, 0) as *mut ArrayBuildState
    };
    if state.is_null() {
        /* This shouldn't be possible, but just in case.... */
        PG_RETURN_NULL!(fcinfo);
    }

    /* Also return NULL if we had zero inputs, like other aggregates */
    range_count = (*state).nelems;
    if range_count == 0 {
        PG_RETURN_NULL!(fcinfo);
    }

    mltrngtypoid = get_fn_expr_rettype((*fcinfo).flinfo);
    typcache = multirange_get_typcache(fcinfo, mltrngtypoid);

    ranges = palloc0((range_count as Size).wrapping_mul(size_of::<*mut RangeType>()))
        as *mut *mut RangeType;
    i = 0;
    while i < range_count {
        *ranges.offset(i as isize) = DatumGetRangeTypeP(*(*state).dvalues.offset(i as isize));
        i += 1;
    }

    MultirangeTypePGetDatum(make_multirange(
        mltrngtypoid,
        (*typcache).rngtype,
        range_count,
        ranges,
    ))
}

/*
 * multirange_agg_transfn: combine adjacent/overlapping multiranges.
 *
 * All we do here is gather the input multiranges' ranges into an array so
 * that the finalfn can sort and combine them.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn multirange_agg_transfn(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(multirange_agg_transfn);
    let mut aggContext: MemoryContext = null_mut();
    let mltrngtypoid: Oid;
    let typcache: *mut TypeCacheEntry;
    let rngtypcache: *mut TypeCacheEntry;
    let state: *mut ArrayBuildState;

    if AggCheckCallContext(fcinfo, &raw mut aggContext) == 0 {
        elog!(
            ERROR,
            "multirange_agg_transfn called in non-aggregate context"
        );
    }

    mltrngtypoid = get_fn_expr_argtype((*fcinfo).flinfo, 1);
    if !type_is_multirange(mltrngtypoid) {
        elog!(ERROR, "range_agg must be called with a multirange");
    }

    typcache = multirange_get_typcache(fcinfo, mltrngtypoid);
    rngtypcache = (*typcache).rngtype;

    if PG_ARGISNULL(fcinfo, 0) {
        state = initArrayResult((*rngtypcache).type_id, aggContext, false);
    } else {
        state = PG_GETARG_POINTER(fcinfo, 0) as *mut ArrayBuildState;
    }

    /* skip NULLs */
    if !PG_ARGISNULL(fcinfo, 1) {
        let current: *mut MultirangeType;
        let mut range_count: int32 = 0;
        let mut ranges: *mut *mut RangeType = null_mut();

        current = PG_GETARG_MULTIRANGE_P(fcinfo, 1);
        multirange_deserialize(rngtypcache, current, &raw mut range_count, &raw mut ranges);
        if range_count == 0 {
            /*
             * Add an empty range so we get an empty result (not a null
             * result).
             */
            accumArrayResult(
                state,
                RangeTypePGetDatum(make_empty_range(rngtypcache)),
                false,
                (*rngtypcache).type_id,
                aggContext,
            );
        } else {
            let mut i: int32 = 0;
            while i < range_count {
                accumArrayResult(
                    state,
                    RangeTypePGetDatum(*ranges.offset(i as isize)),
                    false,
                    (*rngtypcache).type_id,
                    aggContext,
                );
                i += 1;
            }
        }
    }

    PointerGetDatum(state)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn multirange_intersect_agg_transfn(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(multirange_intersect_agg_transfn);
    let mut aggContext: MemoryContext = null_mut();
    let mltrngtypoid: Oid;
    let typcache: *mut TypeCacheEntry;
    let mut result: *mut MultirangeType;
    let current: *mut MultirangeType;
    let mut range_count1: int32 = 0;
    let mut range_count2: int32 = 0;
    let mut ranges1: *mut *mut RangeType = null_mut();
    let mut ranges2: *mut *mut RangeType = null_mut();

    if AggCheckCallContext(fcinfo, &raw mut aggContext) == 0 {
        elog!(
            ERROR,
            "multirange_intersect_agg_transfn called in non-aggregate context"
        );
    }

    mltrngtypoid = get_fn_expr_argtype((*fcinfo).flinfo, 1);
    if !type_is_multirange(mltrngtypoid) {
        elog!(
            ERROR,
            "range_intersect_agg must be called with a multirange"
        );
    }

    typcache = multirange_get_typcache(fcinfo, mltrngtypoid);

    /* strictness ensures these are non-null */
    result = PG_GETARG_MULTIRANGE_P(fcinfo, 0);
    current = PG_GETARG_MULTIRANGE_P(fcinfo, 1);

    multirange_deserialize(
        (*typcache).rngtype,
        result,
        &raw mut range_count1,
        &raw mut ranges1,
    );
    multirange_deserialize(
        (*typcache).rngtype,
        current,
        &raw mut range_count2,
        &raw mut ranges2,
    );

    result = multirange_intersect_internal(
        mltrngtypoid,
        (*typcache).rngtype,
        range_count1,
        ranges1,
        range_count2,
        ranges2,
    );
    MultirangeTypePGetDatum(result)
}

/* multirange -> element type functions */

/* extract lower bound value */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn multirange_lower(fcinfo: FunctionCallInfo) -> Datum {
    let mr: *mut MultirangeType = PG_GETARG_MULTIRANGE_P(fcinfo, 0);
    let typcache: *mut TypeCacheEntry;
    let mut lower = MaybeUninit::<RangeBound>::uninit();
    let mut upper = MaybeUninit::<RangeBound>::uninit();
    let lower: *mut RangeBound = lower.as_mut_ptr();
    let upper: *mut RangeBound = upper.as_mut_ptr();

    if MultirangeIsEmpty(mr) {
        PG_RETURN_NULL!(fcinfo);
    }

    typcache = multirange_get_typcache(fcinfo, MultirangeTypeGetOid(mr));

    multirange_get_bounds((*typcache).rngtype, mr, 0, lower, upper);

    if !(*lower).infinite {
        (*lower).val
    } else {
        PG_RETURN_NULL!(fcinfo);
    }
}

/* extract upper bound value */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn multirange_upper(fcinfo: FunctionCallInfo) -> Datum {
    let mr: *mut MultirangeType = PG_GETARG_MULTIRANGE_P(fcinfo, 0);
    let typcache: *mut TypeCacheEntry;
    let mut lower = MaybeUninit::<RangeBound>::uninit();
    let mut upper = MaybeUninit::<RangeBound>::uninit();
    let lower: *mut RangeBound = lower.as_mut_ptr();
    let upper: *mut RangeBound = upper.as_mut_ptr();

    if MultirangeIsEmpty(mr) {
        PG_RETURN_NULL!(fcinfo);
    }

    typcache = multirange_get_typcache(fcinfo, MultirangeTypeGetOid(mr));

    multirange_get_bounds((*typcache).rngtype, mr, (*mr).rangeCount - 1, lower, upper);

    if !(*upper).infinite {
        (*upper).val
    } else {
        PG_RETURN_NULL!(fcinfo);
    }
}

/* multirange -> bool functions */

/* is multirange empty? */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn multirange_empty(fcinfo: FunctionCallInfo) -> Datum {
    let mr: *mut MultirangeType = PG_GETARG_MULTIRANGE_P(fcinfo, 0);

    BoolGetDatum(MultirangeIsEmpty(mr))
}

/* is lower bound inclusive? */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn multirange_lower_inc(fcinfo: FunctionCallInfo) -> Datum {
    let mr: *mut MultirangeType = PG_GETARG_MULTIRANGE_P(fcinfo, 0);
    let typcache: *mut TypeCacheEntry;
    let mut lower = MaybeUninit::<RangeBound>::uninit();
    let mut upper = MaybeUninit::<RangeBound>::uninit();
    let lower: *mut RangeBound = lower.as_mut_ptr();
    let upper: *mut RangeBound = upper.as_mut_ptr();

    if MultirangeIsEmpty(mr) {
        return BoolGetDatum(false);
    }

    typcache = multirange_get_typcache(fcinfo, MultirangeTypeGetOid(mr));
    multirange_get_bounds((*typcache).rngtype, mr, 0, lower, upper);

    BoolGetDatum((*lower).inclusive)
}

/* is upper bound inclusive? */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn multirange_upper_inc(fcinfo: FunctionCallInfo) -> Datum {
    let mr: *mut MultirangeType = PG_GETARG_MULTIRANGE_P(fcinfo, 0);
    let typcache: *mut TypeCacheEntry;
    let mut lower = MaybeUninit::<RangeBound>::uninit();
    let mut upper = MaybeUninit::<RangeBound>::uninit();
    let lower: *mut RangeBound = lower.as_mut_ptr();
    let upper: *mut RangeBound = upper.as_mut_ptr();

    if MultirangeIsEmpty(mr) {
        return BoolGetDatum(false);
    }

    typcache = multirange_get_typcache(fcinfo, MultirangeTypeGetOid(mr));
    multirange_get_bounds((*typcache).rngtype, mr, (*mr).rangeCount - 1, lower, upper);

    BoolGetDatum((*upper).inclusive)
}

/* is lower bound infinite? */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn multirange_lower_inf(fcinfo: FunctionCallInfo) -> Datum {
    let mr: *mut MultirangeType = PG_GETARG_MULTIRANGE_P(fcinfo, 0);
    let typcache: *mut TypeCacheEntry;
    let mut lower = MaybeUninit::<RangeBound>::uninit();
    let mut upper = MaybeUninit::<RangeBound>::uninit();
    let lower: *mut RangeBound = lower.as_mut_ptr();
    let upper: *mut RangeBound = upper.as_mut_ptr();

    if MultirangeIsEmpty(mr) {
        return BoolGetDatum(false);
    }

    typcache = multirange_get_typcache(fcinfo, MultirangeTypeGetOid(mr));
    multirange_get_bounds((*typcache).rngtype, mr, 0, lower, upper);

    BoolGetDatum((*lower).infinite)
}

/* is upper bound infinite? */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn multirange_upper_inf(fcinfo: FunctionCallInfo) -> Datum {
    let mr: *mut MultirangeType = PG_GETARG_MULTIRANGE_P(fcinfo, 0);
    let typcache: *mut TypeCacheEntry;
    let mut lower = MaybeUninit::<RangeBound>::uninit();
    let mut upper = MaybeUninit::<RangeBound>::uninit();
    let lower: *mut RangeBound = lower.as_mut_ptr();
    let upper: *mut RangeBound = upper.as_mut_ptr();

    if MultirangeIsEmpty(mr) {
        return BoolGetDatum(false);
    }

    typcache = multirange_get_typcache(fcinfo, MultirangeTypeGetOid(mr));
    multirange_get_bounds((*typcache).rngtype, mr, (*mr).rangeCount - 1, lower, upper);

    BoolGetDatum((*upper).infinite)
}

/* multirange, element -> bool functions */

/* contains? */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn multirange_contains_elem(fcinfo: FunctionCallInfo) -> Datum {
    let mr: *mut MultirangeType = PG_GETARG_MULTIRANGE_P(fcinfo, 0);
    let val: Datum = PG_GETARG_DATUM(fcinfo, 1);
    let typcache: *mut TypeCacheEntry;

    typcache = multirange_get_typcache(fcinfo, MultirangeTypeGetOid(mr));

    BoolGetDatum(multirange_contains_elem_internal(
        (*typcache).rngtype,
        mr,
        val,
    ))
}

/* contained by? */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn elem_contained_by_multirange(fcinfo: FunctionCallInfo) -> Datum {
    let val: Datum = PG_GETARG_DATUM(fcinfo, 0);
    let mr: *mut MultirangeType = PG_GETARG_MULTIRANGE_P(fcinfo, 1);
    let typcache: *mut TypeCacheEntry;

    typcache = multirange_get_typcache(fcinfo, MultirangeTypeGetOid(mr));

    BoolGetDatum(multirange_contains_elem_internal(
        (*typcache).rngtype,
        mr,
        val,
    ))
}

/*
 * Comparison function for checking if any range of multirange contains given
 * key element using binary search.
 */
unsafe fn multirange_elem_bsearch_comparison(
    typcache: *mut TypeCacheEntry,
    lower: *mut RangeBound,
    upper: *mut RangeBound,
    key: *mut c_void,
    match_: *mut bool,
) -> c_int {
    let val: Datum = *(key as *mut Datum);
    let mut cmp: c_int;

    if !(*lower).infinite {
        cmp = DatumGetInt32(FunctionCall2Coll(
            &raw mut (*typcache).rng_cmp_proc_finfo,
            (*typcache).rng_collation,
            (*lower).val,
            val,
        ));
        if cmp > 0 || (cmp == 0 && !(*lower).inclusive) {
            return -1;
        }
    }

    if !(*upper).infinite {
        cmp = DatumGetInt32(FunctionCall2Coll(
            &raw mut (*typcache).rng_cmp_proc_finfo,
            (*typcache).rng_collation,
            (*upper).val,
            val,
        ));
        if cmp < 0 || (cmp == 0 && !(*upper).inclusive) {
            return 1;
        }
    }

    *match_ = true;
    0
}

/*
 * Test whether multirange mr contains a specific element value.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn multirange_contains_elem_internal(
    rangetyp: *mut TypeCacheEntry,
    mr: *const MultirangeType,
    mut val: Datum,
) -> bool {
    if MultirangeIsEmpty(mr) {
        return false;
    }

    multirange_bsearch_match(
        rangetyp,
        mr,
        &raw mut val as *mut c_void,
        multirange_elem_bsearch_comparison,
    )
}

/* multirange, range -> bool functions */

/* contains? */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn multirange_contains_range(fcinfo: FunctionCallInfo) -> Datum {
    let mr: *mut MultirangeType = PG_GETARG_MULTIRANGE_P(fcinfo, 0);
    let r: *mut RangeType = PG_GETARG_RANGE_P(fcinfo, 1);
    let typcache: *mut TypeCacheEntry;

    typcache = multirange_get_typcache(fcinfo, MultirangeTypeGetOid(mr));

    BoolGetDatum(multirange_contains_range_internal(
        (*typcache).rngtype,
        mr,
        r,
    ))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn range_contains_multirange(fcinfo: FunctionCallInfo) -> Datum {
    let r: *mut RangeType = PG_GETARG_RANGE_P(fcinfo, 0);
    let mr: *mut MultirangeType = PG_GETARG_MULTIRANGE_P(fcinfo, 1);
    let typcache: *mut TypeCacheEntry;

    typcache = multirange_get_typcache(fcinfo, MultirangeTypeGetOid(mr));

    BoolGetDatum(range_contains_multirange_internal(
        (*typcache).rngtype,
        r,
        mr,
    ))
}

/* contained by? */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn range_contained_by_multirange(fcinfo: FunctionCallInfo) -> Datum {
    let r: *mut RangeType = PG_GETARG_RANGE_P(fcinfo, 0);
    let mr: *mut MultirangeType = PG_GETARG_MULTIRANGE_P(fcinfo, 1);
    let typcache: *mut TypeCacheEntry;

    typcache = multirange_get_typcache(fcinfo, MultirangeTypeGetOid(mr));

    BoolGetDatum(multirange_contains_range_internal(
        (*typcache).rngtype,
        mr,
        r,
    ))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn multirange_contained_by_range(fcinfo: FunctionCallInfo) -> Datum {
    let mr: *mut MultirangeType = PG_GETARG_MULTIRANGE_P(fcinfo, 0);
    let r: *mut RangeType = PG_GETARG_RANGE_P(fcinfo, 1);
    let typcache: *mut TypeCacheEntry;

    typcache = multirange_get_typcache(fcinfo, MultirangeTypeGetOid(mr));

    BoolGetDatum(range_contains_multirange_internal(
        (*typcache).rngtype,
        r,
        mr,
    ))
}

/*
 * Comparison function for checking if any range of multirange contains given
 * key range using binary search.
 */
unsafe fn multirange_range_contains_bsearch_comparison(
    typcache: *mut TypeCacheEntry,
    lower: *mut RangeBound,
    upper: *mut RangeBound,
    key: *mut c_void,
    match_: *mut bool,
) -> c_int {
    let keyLower: *mut RangeBound = key as *mut RangeBound;
    let keyUpper: *mut RangeBound = (key as *mut RangeBound).add(1);

    /* Check if key range is strictly in the left or in the right */
    if range_cmp_bounds(typcache, keyUpper, lower) < 0 {
        return -1;
    }
    if range_cmp_bounds(typcache, keyLower, upper) > 0 {
        return 1;
    }

    /*
     * At this point we found overlapping range.  But we have to check if it
     * really contains the key range.  Anyway, we have to stop our search
     * here, because multirange contains only non-overlapping ranges.
     */
    *match_ = range_bounds_contains(typcache, lower, upper, keyLower, keyUpper);

    0
}

/*
 * Test whether multirange mr contains a specific range r.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn multirange_contains_range_internal(
    rangetyp: *mut TypeCacheEntry,
    mr: *const MultirangeType,
    r: *const RangeType,
) -> bool {
    let mut bounds = MaybeUninit::<[RangeBound; 2]>::uninit();
    let bounds: *mut RangeBound = bounds.as_mut_ptr() as *mut RangeBound;
    let mut empty: bool = false;

    /*
     * Every multirange contains an infinite number of empty ranges, even an
     * empty one.
     */
    if RangeIsEmpty(r) {
        return true;
    }

    if MultirangeIsEmpty(mr) {
        return false;
    }

    range_deserialize(rangetyp, r, bounds, bounds.add(1), &raw mut empty);
    Assert!(!empty);

    multirange_bsearch_match(
        rangetyp,
        mr,
        bounds as *mut c_void,
        multirange_range_contains_bsearch_comparison,
    )
}

/*
 * Test whether range r contains a multirange mr.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn range_contains_multirange_internal(
    rangetyp: *mut TypeCacheEntry,
    r: *const RangeType,
    mr: *const MultirangeType,
) -> bool {
    let mut lower1 = MaybeUninit::<RangeBound>::uninit();
    let mut upper1 = MaybeUninit::<RangeBound>::uninit();
    let mut lower2 = MaybeUninit::<RangeBound>::uninit();
    let mut upper2 = MaybeUninit::<RangeBound>::uninit();
    let mut tmp = MaybeUninit::<RangeBound>::uninit();
    let lower1: *mut RangeBound = lower1.as_mut_ptr();
    let upper1: *mut RangeBound = upper1.as_mut_ptr();
    let lower2: *mut RangeBound = lower2.as_mut_ptr();
    let upper2: *mut RangeBound = upper2.as_mut_ptr();
    let tmp: *mut RangeBound = tmp.as_mut_ptr();
    let mut empty: bool = false;

    /*
     * Every range contains an infinite number of empty multiranges, even an
     * empty one.
     */
    if MultirangeIsEmpty(mr) {
        return true;
    }

    if RangeIsEmpty(r) {
        return false;
    }

    /* Range contains multirange iff it contains its union range. */
    range_deserialize(rangetyp, r, lower1, upper1, &raw mut empty);
    Assert!(!empty);
    multirange_get_bounds(rangetyp, mr, 0, lower2, tmp);
    multirange_get_bounds(rangetyp, mr, (*mr).rangeCount - 1, tmp, upper2);

    range_bounds_contains(rangetyp, lower1, upper1, lower2, upper2)
}

/* multirange, multirange -> bool functions */

/* equality (internal version) */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn multirange_eq_internal(
    rangetyp: *mut TypeCacheEntry,
    mr1: *const MultirangeType,
    mr2: *const MultirangeType,
) -> bool {
    pg_func!(multirange_eq_internal);
    let range_count_1: int32;
    let range_count_2: int32;
    let mut i: int32;
    let mut lower1 = MaybeUninit::<RangeBound>::uninit();
    let mut upper1 = MaybeUninit::<RangeBound>::uninit();
    let mut lower2 = MaybeUninit::<RangeBound>::uninit();
    let mut upper2 = MaybeUninit::<RangeBound>::uninit();
    let lower1: *mut RangeBound = lower1.as_mut_ptr();
    let upper1: *mut RangeBound = upper1.as_mut_ptr();
    let lower2: *mut RangeBound = lower2.as_mut_ptr();
    let upper2: *mut RangeBound = upper2.as_mut_ptr();

    /* Different types should be prevented by ANYMULTIRANGE matching rules */
    if MultirangeTypeGetOid(mr1) != MultirangeTypeGetOid(mr2) {
        elog!(ERROR, "multirange types do not match");
    }

    range_count_1 = (*mr1).rangeCount as int32;
    range_count_2 = (*mr2).rangeCount as int32;

    if range_count_1 != range_count_2 {
        return false;
    }

    i = 0;
    while i < range_count_1 {
        multirange_get_bounds(rangetyp, mr1, i as uint32, lower1, upper1);
        multirange_get_bounds(rangetyp, mr2, i as uint32, lower2, upper2);

        if range_cmp_bounds(rangetyp, lower1, lower2) != 0
            || range_cmp_bounds(rangetyp, upper1, upper2) != 0
        {
            return false;
        }
        i += 1;
    }

    true
}

/* equality */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn multirange_eq(fcinfo: FunctionCallInfo) -> Datum {
    let mr1: *mut MultirangeType = PG_GETARG_MULTIRANGE_P(fcinfo, 0);
    let mr2: *mut MultirangeType = PG_GETARG_MULTIRANGE_P(fcinfo, 1);
    let typcache: *mut TypeCacheEntry;

    typcache = multirange_get_typcache(fcinfo, MultirangeTypeGetOid(mr1));

    BoolGetDatum(multirange_eq_internal((*typcache).rngtype, mr1, mr2))
}

/* inequality (internal version) */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn multirange_ne_internal(
    rangetyp: *mut TypeCacheEntry,
    mr1: *const MultirangeType,
    mr2: *const MultirangeType,
) -> bool {
    !multirange_eq_internal(rangetyp, mr1, mr2)
}

/* inequality */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn multirange_ne(fcinfo: FunctionCallInfo) -> Datum {
    let mr1: *mut MultirangeType = PG_GETARG_MULTIRANGE_P(fcinfo, 0);
    let mr2: *mut MultirangeType = PG_GETARG_MULTIRANGE_P(fcinfo, 1);
    let typcache: *mut TypeCacheEntry;

    typcache = multirange_get_typcache(fcinfo, MultirangeTypeGetOid(mr1));

    BoolGetDatum(multirange_ne_internal((*typcache).rngtype, mr1, mr2))
}

/* overlaps? */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn range_overlaps_multirange(fcinfo: FunctionCallInfo) -> Datum {
    let r: *mut RangeType = PG_GETARG_RANGE_P(fcinfo, 0);
    let mr: *mut MultirangeType = PG_GETARG_MULTIRANGE_P(fcinfo, 1);
    let typcache: *mut TypeCacheEntry;

    typcache = multirange_get_typcache(fcinfo, MultirangeTypeGetOid(mr));

    BoolGetDatum(range_overlaps_multirange_internal(
        (*typcache).rngtype,
        r,
        mr,
    ))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn multirange_overlaps_range(fcinfo: FunctionCallInfo) -> Datum {
    let mr: *mut MultirangeType = PG_GETARG_MULTIRANGE_P(fcinfo, 0);
    let r: *mut RangeType = PG_GETARG_RANGE_P(fcinfo, 1);
    let typcache: *mut TypeCacheEntry;

    typcache = multirange_get_typcache(fcinfo, MultirangeTypeGetOid(mr));

    BoolGetDatum(range_overlaps_multirange_internal(
        (*typcache).rngtype,
        r,
        mr,
    ))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn multirange_overlaps_multirange(fcinfo: FunctionCallInfo) -> Datum {
    let mr1: *mut MultirangeType = PG_GETARG_MULTIRANGE_P(fcinfo, 0);
    let mr2: *mut MultirangeType = PG_GETARG_MULTIRANGE_P(fcinfo, 1);
    let typcache: *mut TypeCacheEntry;

    typcache = multirange_get_typcache(fcinfo, MultirangeTypeGetOid(mr1));

    BoolGetDatum(multirange_overlaps_multirange_internal(
        (*typcache).rngtype,
        mr1,
        mr2,
    ))
}

/*
 * Comparison function for checking if any range of multirange overlaps given
 * key range using binary search.
 */
unsafe fn multirange_range_overlaps_bsearch_comparison(
    typcache: *mut TypeCacheEntry,
    lower: *mut RangeBound,
    upper: *mut RangeBound,
    key: *mut c_void,
    match_: *mut bool,
) -> c_int {
    let keyLower: *mut RangeBound = key as *mut RangeBound;
    let keyUpper: *mut RangeBound = (key as *mut RangeBound).add(1);

    if range_cmp_bounds(typcache, keyUpper, lower) < 0 {
        return -1;
    }
    if range_cmp_bounds(typcache, keyLower, upper) > 0 {
        return 1;
    }

    *match_ = true;
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn range_overlaps_multirange_internal(
    rangetyp: *mut TypeCacheEntry,
    r: *const RangeType,
    mr: *const MultirangeType,
) -> bool {
    let mut bounds = MaybeUninit::<[RangeBound; 2]>::uninit();
    let bounds: *mut RangeBound = bounds.as_mut_ptr() as *mut RangeBound;
    let mut empty: bool = false;

    /*
     * Empties never overlap, even with empties. (This seems strange since
     * they *do* contain each other, but we want to follow how ranges work.)
     */
    if RangeIsEmpty(r) || MultirangeIsEmpty(mr) {
        return false;
    }

    range_deserialize(rangetyp, r, bounds, bounds.add(1), &raw mut empty);
    Assert!(!empty);

    multirange_bsearch_match(
        rangetyp,
        mr,
        bounds as *mut c_void,
        multirange_range_overlaps_bsearch_comparison,
    )
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn multirange_overlaps_multirange_internal(
    rangetyp: *mut TypeCacheEntry,
    mr1: *const MultirangeType,
    mr2: *const MultirangeType,
) -> bool {
    let range_count1: int32;
    let range_count2: int32;
    let mut i1: int32;
    let mut i2: int32;
    let mut lower1 = MaybeUninit::<RangeBound>::uninit();
    let mut upper1 = MaybeUninit::<RangeBound>::uninit();
    let mut lower2 = MaybeUninit::<RangeBound>::uninit();
    let mut upper2 = MaybeUninit::<RangeBound>::uninit();
    let lower1: *mut RangeBound = lower1.as_mut_ptr();
    let upper1: *mut RangeBound = upper1.as_mut_ptr();
    let lower2: *mut RangeBound = lower2.as_mut_ptr();
    let upper2: *mut RangeBound = upper2.as_mut_ptr();

    /*
     * Empties never overlap, even with empties. (This seems strange since
     * they *do* contain each other, but we want to follow how ranges work.)
     */
    if MultirangeIsEmpty(mr1) || MultirangeIsEmpty(mr2) {
        return false;
    }

    range_count1 = (*mr1).rangeCount as int32;
    range_count2 = (*mr2).rangeCount as int32;

    /*
     * Every range in mr1 gets a chance to overlap with the ranges in mr2, but
     * we can use their ordering to avoid O(n^2). This is similar to
     * range_overlaps_multirange where r1 : r2 :: mrr : r, but there if we
     * don't find an overlap with r we're done, and here if we don't find an
     * overlap with r2 we try the next r2.
     */
    i1 = 0;
    multirange_get_bounds(rangetyp, mr1, i1 as uint32, lower1, upper1);
    i1 = 0;
    i2 = 0;
    while i2 < range_count2 {
        multirange_get_bounds(rangetyp, mr2, i2 as uint32, lower2, upper2);

        /* Discard r1s while r1 << r2 */
        while range_cmp_bounds(rangetyp, upper1, lower2) < 0 {
            i1 += 1;
            if i1 >= range_count1 {
                return false;
            }
            multirange_get_bounds(rangetyp, mr1, i1 as uint32, lower1, upper1);
        }

        /*
         * If r1 && r2, we're done, otherwise we failed to find an overlap for
         * r2, so go to the next one.
         */
        if range_bounds_overlaps(rangetyp, lower1, upper1, lower2, upper2) {
            return true;
        }
        i2 += 1;
    }

    /* We looked through all of mr2 without finding an overlap */
    false
}

/* does not extend to right of? */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn range_overleft_multirange_internal(
    rangetyp: *mut TypeCacheEntry,
    r: *const RangeType,
    mr: *const MultirangeType,
) -> bool {
    let mut lower1 = MaybeUninit::<RangeBound>::uninit();
    let mut upper1 = MaybeUninit::<RangeBound>::uninit();
    let mut lower2 = MaybeUninit::<RangeBound>::uninit();
    let mut upper2 = MaybeUninit::<RangeBound>::uninit();
    let lower1: *mut RangeBound = lower1.as_mut_ptr();
    let upper1: *mut RangeBound = upper1.as_mut_ptr();
    let lower2: *mut RangeBound = lower2.as_mut_ptr();
    let upper2: *mut RangeBound = upper2.as_mut_ptr();
    let mut empty: bool = false;

    if RangeIsEmpty(r) || MultirangeIsEmpty(mr) {
        return false;
    }

    range_deserialize(rangetyp, r, lower1, upper1, &raw mut empty);
    Assert!(!empty);
    multirange_get_bounds(rangetyp, mr, (*mr).rangeCount - 1, lower2, upper2);

    range_cmp_bounds(rangetyp, upper1, upper2) <= 0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn range_overleft_multirange(fcinfo: FunctionCallInfo) -> Datum {
    let r: *mut RangeType = PG_GETARG_RANGE_P(fcinfo, 0);
    let mr: *mut MultirangeType = PG_GETARG_MULTIRANGE_P(fcinfo, 1);
    let typcache: *mut TypeCacheEntry;

    typcache = multirange_get_typcache(fcinfo, MultirangeTypeGetOid(mr));

    BoolGetDatum(range_overleft_multirange_internal(
        (*typcache).rngtype,
        r,
        mr,
    ))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn multirange_overleft_range(fcinfo: FunctionCallInfo) -> Datum {
    let mr: *mut MultirangeType = PG_GETARG_MULTIRANGE_P(fcinfo, 0);
    let r: *mut RangeType = PG_GETARG_RANGE_P(fcinfo, 1);
    let typcache: *mut TypeCacheEntry;
    let mut lower1 = MaybeUninit::<RangeBound>::uninit();
    let mut upper1 = MaybeUninit::<RangeBound>::uninit();
    let mut lower2 = MaybeUninit::<RangeBound>::uninit();
    let mut upper2 = MaybeUninit::<RangeBound>::uninit();
    let lower1: *mut RangeBound = lower1.as_mut_ptr();
    let upper1: *mut RangeBound = upper1.as_mut_ptr();
    let lower2: *mut RangeBound = lower2.as_mut_ptr();
    let upper2: *mut RangeBound = upper2.as_mut_ptr();
    let mut empty: bool = false;

    if MultirangeIsEmpty(mr) || RangeIsEmpty(r) {
        return BoolGetDatum(false);
    }

    typcache = multirange_get_typcache(fcinfo, MultirangeTypeGetOid(mr));

    multirange_get_bounds(
        (*typcache).rngtype,
        mr,
        (*mr).rangeCount - 1,
        lower1,
        upper1,
    );
    range_deserialize((*typcache).rngtype, r, lower2, upper2, &raw mut empty);
    Assert!(!empty);

    BoolGetDatum(range_cmp_bounds((*typcache).rngtype, upper1, upper2) <= 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn multirange_overleft_multirange(fcinfo: FunctionCallInfo) -> Datum {
    let mr1: *mut MultirangeType = PG_GETARG_MULTIRANGE_P(fcinfo, 0);
    let mr2: *mut MultirangeType = PG_GETARG_MULTIRANGE_P(fcinfo, 1);
    let typcache: *mut TypeCacheEntry;
    let mut lower1 = MaybeUninit::<RangeBound>::uninit();
    let mut upper1 = MaybeUninit::<RangeBound>::uninit();
    let mut lower2 = MaybeUninit::<RangeBound>::uninit();
    let mut upper2 = MaybeUninit::<RangeBound>::uninit();
    let lower1: *mut RangeBound = lower1.as_mut_ptr();
    let upper1: *mut RangeBound = upper1.as_mut_ptr();
    let lower2: *mut RangeBound = lower2.as_mut_ptr();
    let upper2: *mut RangeBound = upper2.as_mut_ptr();

    if MultirangeIsEmpty(mr1) || MultirangeIsEmpty(mr2) {
        return BoolGetDatum(false);
    }

    typcache = multirange_get_typcache(fcinfo, MultirangeTypeGetOid(mr1));

    multirange_get_bounds(
        (*typcache).rngtype,
        mr1,
        (*mr1).rangeCount - 1,
        lower1,
        upper1,
    );
    multirange_get_bounds(
        (*typcache).rngtype,
        mr2,
        (*mr2).rangeCount - 1,
        lower2,
        upper2,
    );

    BoolGetDatum(range_cmp_bounds((*typcache).rngtype, upper1, upper2) <= 0)
}

/* does not extend to left of? */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn range_overright_multirange_internal(
    rangetyp: *mut TypeCacheEntry,
    r: *const RangeType,
    mr: *const MultirangeType,
) -> bool {
    let mut lower1 = MaybeUninit::<RangeBound>::uninit();
    let mut upper1 = MaybeUninit::<RangeBound>::uninit();
    let mut lower2 = MaybeUninit::<RangeBound>::uninit();
    let mut upper2 = MaybeUninit::<RangeBound>::uninit();
    let lower1: *mut RangeBound = lower1.as_mut_ptr();
    let upper1: *mut RangeBound = upper1.as_mut_ptr();
    let lower2: *mut RangeBound = lower2.as_mut_ptr();
    let upper2: *mut RangeBound = upper2.as_mut_ptr();
    let mut empty: bool = false;

    if RangeIsEmpty(r) || MultirangeIsEmpty(mr) {
        return false;
    }

    range_deserialize(rangetyp, r, lower1, upper1, &raw mut empty);
    Assert!(!empty);
    multirange_get_bounds(rangetyp, mr, 0, lower2, upper2);

    range_cmp_bounds(rangetyp, lower1, lower2) >= 0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn range_overright_multirange(fcinfo: FunctionCallInfo) -> Datum {
    let r: *mut RangeType = PG_GETARG_RANGE_P(fcinfo, 0);
    let mr: *mut MultirangeType = PG_GETARG_MULTIRANGE_P(fcinfo, 1);
    let typcache: *mut TypeCacheEntry;

    typcache = multirange_get_typcache(fcinfo, MultirangeTypeGetOid(mr));

    BoolGetDatum(range_overright_multirange_internal(
        (*typcache).rngtype,
        r,
        mr,
    ))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn multirange_overright_range(fcinfo: FunctionCallInfo) -> Datum {
    let mr: *mut MultirangeType = PG_GETARG_MULTIRANGE_P(fcinfo, 0);
    let r: *mut RangeType = PG_GETARG_RANGE_P(fcinfo, 1);
    let typcache: *mut TypeCacheEntry;
    let mut lower1 = MaybeUninit::<RangeBound>::uninit();
    let mut upper1 = MaybeUninit::<RangeBound>::uninit();
    let mut lower2 = MaybeUninit::<RangeBound>::uninit();
    let mut upper2 = MaybeUninit::<RangeBound>::uninit();
    let lower1: *mut RangeBound = lower1.as_mut_ptr();
    let upper1: *mut RangeBound = upper1.as_mut_ptr();
    let lower2: *mut RangeBound = lower2.as_mut_ptr();
    let upper2: *mut RangeBound = upper2.as_mut_ptr();
    let mut empty: bool = false;

    if MultirangeIsEmpty(mr) || RangeIsEmpty(r) {
        return BoolGetDatum(false);
    }

    typcache = multirange_get_typcache(fcinfo, MultirangeTypeGetOid(mr));

    multirange_get_bounds((*typcache).rngtype, mr, 0, lower1, upper1);
    range_deserialize((*typcache).rngtype, r, lower2, upper2, &raw mut empty);
    Assert!(!empty);

    BoolGetDatum(range_cmp_bounds((*typcache).rngtype, lower1, lower2) >= 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn multirange_overright_multirange(fcinfo: FunctionCallInfo) -> Datum {
    let mr1: *mut MultirangeType = PG_GETARG_MULTIRANGE_P(fcinfo, 0);
    let mr2: *mut MultirangeType = PG_GETARG_MULTIRANGE_P(fcinfo, 1);
    let typcache: *mut TypeCacheEntry;
    let mut lower1 = MaybeUninit::<RangeBound>::uninit();
    let mut upper1 = MaybeUninit::<RangeBound>::uninit();
    let mut lower2 = MaybeUninit::<RangeBound>::uninit();
    let mut upper2 = MaybeUninit::<RangeBound>::uninit();
    let lower1: *mut RangeBound = lower1.as_mut_ptr();
    let upper1: *mut RangeBound = upper1.as_mut_ptr();
    let lower2: *mut RangeBound = lower2.as_mut_ptr();
    let upper2: *mut RangeBound = upper2.as_mut_ptr();

    if MultirangeIsEmpty(mr1) || MultirangeIsEmpty(mr2) {
        return BoolGetDatum(false);
    }

    typcache = multirange_get_typcache(fcinfo, MultirangeTypeGetOid(mr1));

    multirange_get_bounds((*typcache).rngtype, mr1, 0, lower1, upper1);
    multirange_get_bounds((*typcache).rngtype, mr2, 0, lower2, upper2);

    BoolGetDatum(range_cmp_bounds((*typcache).rngtype, lower1, lower2) >= 0)
}

/* contains? */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn multirange_contains_multirange(fcinfo: FunctionCallInfo) -> Datum {
    let mr1: *mut MultirangeType = PG_GETARG_MULTIRANGE_P(fcinfo, 0);
    let mr2: *mut MultirangeType = PG_GETARG_MULTIRANGE_P(fcinfo, 1);
    let typcache: *mut TypeCacheEntry;

    typcache = multirange_get_typcache(fcinfo, MultirangeTypeGetOid(mr1));

    BoolGetDatum(multirange_contains_multirange_internal(
        (*typcache).rngtype,
        mr1,
        mr2,
    ))
}

/* contained by? */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn multirange_contained_by_multirange(fcinfo: FunctionCallInfo) -> Datum {
    let mr1: *mut MultirangeType = PG_GETARG_MULTIRANGE_P(fcinfo, 0);
    let mr2: *mut MultirangeType = PG_GETARG_MULTIRANGE_P(fcinfo, 1);
    let typcache: *mut TypeCacheEntry;

    typcache = multirange_get_typcache(fcinfo, MultirangeTypeGetOid(mr1));

    BoolGetDatum(multirange_contains_multirange_internal(
        (*typcache).rngtype,
        mr2,
        mr1,
    ))
}

/*
 * Test whether multirange mr1 contains every range from another multirange mr2.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn multirange_contains_multirange_internal(
    rangetyp: *mut TypeCacheEntry,
    mr1: *const MultirangeType,
    mr2: *const MultirangeType,
) -> bool {
    let range_count1: int32 = (*mr1).rangeCount as int32;
    let range_count2: int32 = (*mr2).rangeCount as int32;
    let mut i1: c_int;
    let mut i2: c_int;
    let mut lower1 = MaybeUninit::<RangeBound>::uninit();
    let mut upper1 = MaybeUninit::<RangeBound>::uninit();
    let mut lower2 = MaybeUninit::<RangeBound>::uninit();
    let mut upper2 = MaybeUninit::<RangeBound>::uninit();
    let lower1: *mut RangeBound = lower1.as_mut_ptr();
    let upper1: *mut RangeBound = upper1.as_mut_ptr();
    let lower2: *mut RangeBound = lower2.as_mut_ptr();
    let upper2: *mut RangeBound = upper2.as_mut_ptr();

    /*
     * We follow the same logic for empties as ranges: - an empty multirange
     * contains an empty range/multirange. - an empty multirange can't contain
     * any other range/multirange. - an empty multirange is contained by any
     * other range/multirange.
     */

    if range_count2 == 0 {
        return true;
    }
    if range_count1 == 0 {
        return false;
    }

    /*
     * Every range in mr2 must be contained by some range in mr1. To avoid
     * O(n^2) we walk through both ranges in tandem.
     */
    i1 = 0;
    multirange_get_bounds(rangetyp, mr1, i1 as uint32, lower1, upper1);
    i2 = 0;
    while i2 < range_count2 {
        multirange_get_bounds(rangetyp, mr2, i2 as uint32, lower2, upper2);

        /* Discard r1s while r1 << r2 */
        while range_cmp_bounds(rangetyp, upper1, lower2) < 0 {
            i1 += 1;
            if i1 >= range_count1 {
                return false;
            }
            multirange_get_bounds(rangetyp, mr1, i1 as uint32, lower1, upper1);
        }

        /*
         * If r1 @> r2, go to the next r2, otherwise return false (since every
         * r1[n] and r1[n+1] must have a gap). Note this will give weird
         * answers if you don't canonicalize, e.g. with a custom
         * int2multirange {[1,1], [2,2]} there is a "gap". But that is
         * consistent with other range operators, e.g. '[1,1]'::int2range -|-
         * '[2,2]'::int2range is false.
         */
        if !range_bounds_contains(rangetyp, lower1, upper1, lower2, upper2) {
            return false;
        }
        i2 += 1;
    }

    /* All ranges in mr2 are satisfied */
    true
}

/* strictly left of? */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn range_before_multirange(fcinfo: FunctionCallInfo) -> Datum {
    let r: *mut RangeType = PG_GETARG_RANGE_P(fcinfo, 0);
    let mr: *mut MultirangeType = PG_GETARG_MULTIRANGE_P(fcinfo, 1);
    let typcache: *mut TypeCacheEntry;

    typcache = multirange_get_typcache(fcinfo, MultirangeTypeGetOid(mr));

    BoolGetDatum(range_before_multirange_internal((*typcache).rngtype, r, mr))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn multirange_before_range(fcinfo: FunctionCallInfo) -> Datum {
    let mr: *mut MultirangeType = PG_GETARG_MULTIRANGE_P(fcinfo, 0);
    let r: *mut RangeType = PG_GETARG_RANGE_P(fcinfo, 1);
    let typcache: *mut TypeCacheEntry;

    typcache = multirange_get_typcache(fcinfo, MultirangeTypeGetOid(mr));

    BoolGetDatum(range_after_multirange_internal((*typcache).rngtype, r, mr))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn multirange_before_multirange(fcinfo: FunctionCallInfo) -> Datum {
    let mr1: *mut MultirangeType = PG_GETARG_MULTIRANGE_P(fcinfo, 0);
    let mr2: *mut MultirangeType = PG_GETARG_MULTIRANGE_P(fcinfo, 1);
    let typcache: *mut TypeCacheEntry;

    typcache = multirange_get_typcache(fcinfo, MultirangeTypeGetOid(mr1));

    BoolGetDatum(multirange_before_multirange_internal(
        (*typcache).rngtype,
        mr1,
        mr2,
    ))
}

/* strictly right of? */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn range_after_multirange(fcinfo: FunctionCallInfo) -> Datum {
    let r: *mut RangeType = PG_GETARG_RANGE_P(fcinfo, 0);
    let mr: *mut MultirangeType = PG_GETARG_MULTIRANGE_P(fcinfo, 1);
    let typcache: *mut TypeCacheEntry;

    typcache = multirange_get_typcache(fcinfo, MultirangeTypeGetOid(mr));

    BoolGetDatum(range_after_multirange_internal((*typcache).rngtype, r, mr))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn multirange_after_range(fcinfo: FunctionCallInfo) -> Datum {
    let mr: *mut MultirangeType = PG_GETARG_MULTIRANGE_P(fcinfo, 0);
    let r: *mut RangeType = PG_GETARG_RANGE_P(fcinfo, 1);
    let typcache: *mut TypeCacheEntry;

    typcache = multirange_get_typcache(fcinfo, MultirangeTypeGetOid(mr));

    BoolGetDatum(range_before_multirange_internal((*typcache).rngtype, r, mr))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn multirange_after_multirange(fcinfo: FunctionCallInfo) -> Datum {
    let mr1: *mut MultirangeType = PG_GETARG_MULTIRANGE_P(fcinfo, 0);
    let mr2: *mut MultirangeType = PG_GETARG_MULTIRANGE_P(fcinfo, 1);
    let typcache: *mut TypeCacheEntry;

    typcache = multirange_get_typcache(fcinfo, MultirangeTypeGetOid(mr1));

    BoolGetDatum(multirange_before_multirange_internal(
        (*typcache).rngtype,
        mr2,
        mr1,
    ))
}

/* strictly left of? (internal version) */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn range_before_multirange_internal(
    rangetyp: *mut TypeCacheEntry,
    r: *const RangeType,
    mr: *const MultirangeType,
) -> bool {
    let mut lower1 = MaybeUninit::<RangeBound>::uninit();
    let mut upper1 = MaybeUninit::<RangeBound>::uninit();
    let mut lower2 = MaybeUninit::<RangeBound>::uninit();
    let mut upper2 = MaybeUninit::<RangeBound>::uninit();
    let lower1: *mut RangeBound = lower1.as_mut_ptr();
    let upper1: *mut RangeBound = upper1.as_mut_ptr();
    let lower2: *mut RangeBound = lower2.as_mut_ptr();
    let upper2: *mut RangeBound = upper2.as_mut_ptr();
    let mut empty: bool = false;

    if RangeIsEmpty(r) || MultirangeIsEmpty(mr) {
        return false;
    }

    range_deserialize(rangetyp, r, lower1, upper1, &raw mut empty);
    Assert!(!empty);

    multirange_get_bounds(rangetyp, mr, 0, lower2, upper2);

    range_cmp_bounds(rangetyp, upper1, lower2) < 0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn multirange_before_multirange_internal(
    rangetyp: *mut TypeCacheEntry,
    mr1: *const MultirangeType,
    mr2: *const MultirangeType,
) -> bool {
    let mut lower1 = MaybeUninit::<RangeBound>::uninit();
    let mut upper1 = MaybeUninit::<RangeBound>::uninit();
    let mut lower2 = MaybeUninit::<RangeBound>::uninit();
    let mut upper2 = MaybeUninit::<RangeBound>::uninit();
    let lower1: *mut RangeBound = lower1.as_mut_ptr();
    let upper1: *mut RangeBound = upper1.as_mut_ptr();
    let lower2: *mut RangeBound = lower2.as_mut_ptr();
    let upper2: *mut RangeBound = upper2.as_mut_ptr();

    if MultirangeIsEmpty(mr1) || MultirangeIsEmpty(mr2) {
        return false;
    }

    multirange_get_bounds(rangetyp, mr1, (*mr1).rangeCount - 1, lower1, upper1);
    multirange_get_bounds(rangetyp, mr2, 0, lower2, upper2);

    range_cmp_bounds(rangetyp, upper1, lower2) < 0
}

/* strictly right of? (internal version) */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn range_after_multirange_internal(
    rangetyp: *mut TypeCacheEntry,
    r: *const RangeType,
    mr: *const MultirangeType,
) -> bool {
    let mut lower1 = MaybeUninit::<RangeBound>::uninit();
    let mut upper1 = MaybeUninit::<RangeBound>::uninit();
    let mut lower2 = MaybeUninit::<RangeBound>::uninit();
    let mut upper2 = MaybeUninit::<RangeBound>::uninit();
    let lower1: *mut RangeBound = lower1.as_mut_ptr();
    let upper1: *mut RangeBound = upper1.as_mut_ptr();
    let lower2: *mut RangeBound = lower2.as_mut_ptr();
    let upper2: *mut RangeBound = upper2.as_mut_ptr();
    let mut empty: bool = false;
    let range_count: int32;

    if RangeIsEmpty(r) || MultirangeIsEmpty(mr) {
        return false;
    }

    range_deserialize(rangetyp, r, lower1, upper1, &raw mut empty);
    Assert!(!empty);

    range_count = (*mr).rangeCount as int32;
    multirange_get_bounds(rangetyp, mr, (range_count - 1) as uint32, lower2, upper2);

    range_cmp_bounds(rangetyp, lower1, upper2) > 0
}

#[unsafe(no_mangle)]
#[allow(clippy::needless_bool)] /* the C ends with if (...) return true; return false; */
pub unsafe extern "C" fn range_adjacent_multirange_internal(
    rangetyp: *mut TypeCacheEntry,
    r: *const RangeType,
    mr: *const MultirangeType,
) -> bool {
    let mut lower1 = MaybeUninit::<RangeBound>::uninit();
    let mut upper1 = MaybeUninit::<RangeBound>::uninit();
    let mut lower2 = MaybeUninit::<RangeBound>::uninit();
    let mut upper2 = MaybeUninit::<RangeBound>::uninit();
    let lower1: *mut RangeBound = lower1.as_mut_ptr();
    let upper1: *mut RangeBound = upper1.as_mut_ptr();
    let lower2: *mut RangeBound = lower2.as_mut_ptr();
    let upper2: *mut RangeBound = upper2.as_mut_ptr();
    let mut empty: bool = false;
    let range_count: int32;

    if RangeIsEmpty(r) || MultirangeIsEmpty(mr) {
        return false;
    }

    range_deserialize(rangetyp, r, lower1, upper1, &raw mut empty);
    Assert!(!empty);

    range_count = (*mr).rangeCount as int32;
    multirange_get_bounds(rangetyp, mr, 0, lower2, upper2);

    /* bounds_adjacent takes its RangeBound arguments by value */
    if bounds_adjacent(rangetyp, *upper1, *lower2) {
        return true;
    }

    if range_count > 1 {
        multirange_get_bounds(rangetyp, mr, (range_count - 1) as uint32, lower2, upper2);
    }

    if bounds_adjacent(rangetyp, *upper2, *lower1) {
        return true;
    }

    false
}

/* adjacent to? */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn range_adjacent_multirange(fcinfo: FunctionCallInfo) -> Datum {
    let r: *mut RangeType = PG_GETARG_RANGE_P(fcinfo, 0);
    let mr: *mut MultirangeType = PG_GETARG_MULTIRANGE_P(fcinfo, 1);
    let typcache: *mut TypeCacheEntry;

    typcache = multirange_get_typcache(fcinfo, MultirangeTypeGetOid(mr));

    BoolGetDatum(range_adjacent_multirange_internal(
        (*typcache).rngtype,
        r,
        mr,
    ))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn multirange_adjacent_range(fcinfo: FunctionCallInfo) -> Datum {
    let mr: *mut MultirangeType = PG_GETARG_MULTIRANGE_P(fcinfo, 0);
    let r: *mut RangeType = PG_GETARG_RANGE_P(fcinfo, 1);
    let typcache: *mut TypeCacheEntry;

    if RangeIsEmpty(r) || MultirangeIsEmpty(mr) {
        return BoolGetDatum(false);
    }

    typcache = multirange_get_typcache(fcinfo, MultirangeTypeGetOid(mr));

    BoolGetDatum(range_adjacent_multirange_internal(
        (*typcache).rngtype,
        r,
        mr,
    ))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn multirange_adjacent_multirange(fcinfo: FunctionCallInfo) -> Datum {
    let mr1: *mut MultirangeType = PG_GETARG_MULTIRANGE_P(fcinfo, 0);
    let mr2: *mut MultirangeType = PG_GETARG_MULTIRANGE_P(fcinfo, 1);
    let typcache: *mut TypeCacheEntry;
    let range_count1: int32;
    let range_count2: int32;
    let mut lower1 = MaybeUninit::<RangeBound>::uninit();
    let mut upper1 = MaybeUninit::<RangeBound>::uninit();
    let mut lower2 = MaybeUninit::<RangeBound>::uninit();
    let mut upper2 = MaybeUninit::<RangeBound>::uninit();
    let lower1: *mut RangeBound = lower1.as_mut_ptr();
    let upper1: *mut RangeBound = upper1.as_mut_ptr();
    let lower2: *mut RangeBound = lower2.as_mut_ptr();
    let upper2: *mut RangeBound = upper2.as_mut_ptr();

    if MultirangeIsEmpty(mr1) || MultirangeIsEmpty(mr2) {
        return BoolGetDatum(false);
    }

    typcache = multirange_get_typcache(fcinfo, MultirangeTypeGetOid(mr1));

    range_count1 = (*mr1).rangeCount as int32;
    range_count2 = (*mr2).rangeCount as int32;
    multirange_get_bounds(
        (*typcache).rngtype,
        mr1,
        (range_count1 - 1) as uint32,
        lower1,
        upper1,
    );
    multirange_get_bounds((*typcache).rngtype, mr2, 0, lower2, upper2);
    /* bounds_adjacent takes its RangeBound arguments by value */
    if bounds_adjacent((*typcache).rngtype, *upper1, *lower2) {
        return BoolGetDatum(true);
    }

    if range_count1 > 1 {
        multirange_get_bounds((*typcache).rngtype, mr1, 0, lower1, upper1);
    }
    if range_count2 > 1 {
        multirange_get_bounds(
            (*typcache).rngtype,
            mr2,
            (range_count2 - 1) as uint32,
            lower2,
            upper2,
        );
    }
    if bounds_adjacent((*typcache).rngtype, *upper2, *lower1) {
        return BoolGetDatum(true);
    }
    BoolGetDatum(false)
}

/* Btree support */

/* btree comparator */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn multirange_cmp(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(multirange_cmp);
    let mr1: *mut MultirangeType = PG_GETARG_MULTIRANGE_P(fcinfo, 0);
    let mr2: *mut MultirangeType = PG_GETARG_MULTIRANGE_P(fcinfo, 1);
    let range_count_1: int32;
    let range_count_2: int32;
    let range_count_max: int32;
    let mut i: int32;
    let typcache: *mut TypeCacheEntry;
    let mut cmp: c_int = 0; /* If both are empty we'll use this. */

    /* Different types should be prevented by ANYMULTIRANGE matching rules */
    if MultirangeTypeGetOid(mr1) != MultirangeTypeGetOid(mr2) {
        elog!(ERROR, "multirange types do not match");
    }

    typcache = multirange_get_typcache(fcinfo, MultirangeTypeGetOid(mr1));

    range_count_1 = (*mr1).rangeCount as int32;
    range_count_2 = (*mr2).rangeCount as int32;

    /* Loop over source data */
    range_count_max = Max(range_count_1, range_count_2);
    i = 0;
    while i < range_count_max {
        let mut lower1 = MaybeUninit::<RangeBound>::uninit();
        let mut upper1 = MaybeUninit::<RangeBound>::uninit();
        let mut lower2 = MaybeUninit::<RangeBound>::uninit();
        let mut upper2 = MaybeUninit::<RangeBound>::uninit();
        let lower1: *mut RangeBound = lower1.as_mut_ptr();
        let upper1: *mut RangeBound = upper1.as_mut_ptr();
        let lower2: *mut RangeBound = lower2.as_mut_ptr();
        let upper2: *mut RangeBound = upper2.as_mut_ptr();

        /*
         * If one multirange is shorter, it's as if it had empty ranges at the
         * end to extend its length. An empty range compares earlier than any
         * other range, so the shorter multirange comes before the longer.
         * This is the same behavior as in other types, e.g. in strings 'aaa'
         * < 'aaaaaa'.
         */
        if i >= range_count_1 {
            cmp = -1;
            break;
        }
        if i >= range_count_2 {
            cmp = 1;
            break;
        }

        multirange_get_bounds((*typcache).rngtype, mr1, i as uint32, lower1, upper1);
        multirange_get_bounds((*typcache).rngtype, mr2, i as uint32, lower2, upper2);

        cmp = range_cmp_bounds((*typcache).rngtype, lower1, lower2);
        if cmp == 0 {
            cmp = range_cmp_bounds((*typcache).rngtype, upper1, upper2);
        }
        if cmp != 0 {
            break;
        }
        i += 1;
    }

    PG_FREE_IF_COPY(fcinfo, mr1, 0);
    PG_FREE_IF_COPY(fcinfo, mr2, 1);

    Int32GetDatum(cmp)
}

/* inequality operators using the multirange_cmp function */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn multirange_lt(fcinfo: FunctionCallInfo) -> Datum {
    let cmp: c_int = DatumGetInt32(multirange_cmp(fcinfo));

    BoolGetDatum(cmp < 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn multirange_le(fcinfo: FunctionCallInfo) -> Datum {
    let cmp: c_int = DatumGetInt32(multirange_cmp(fcinfo));

    BoolGetDatum(cmp <= 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn multirange_ge(fcinfo: FunctionCallInfo) -> Datum {
    let cmp: c_int = DatumGetInt32(multirange_cmp(fcinfo));

    BoolGetDatum(cmp >= 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn multirange_gt(fcinfo: FunctionCallInfo) -> Datum {
    let cmp: c_int = DatumGetInt32(multirange_cmp(fcinfo));

    BoolGetDatum(cmp > 0)
}

/* multirange -> range functions */

/* Find the smallest range that includes everything in the multirange */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn range_merge_from_multirange(fcinfo: FunctionCallInfo) -> Datum {
    let mr: *mut MultirangeType = PG_GETARG_MULTIRANGE_P(fcinfo, 0);
    let mltrngtypoid: Oid = MultirangeTypeGetOid(mr);
    let typcache: *mut TypeCacheEntry;
    let result: *mut RangeType;

    typcache = multirange_get_typcache(fcinfo, mltrngtypoid);

    if MultirangeIsEmpty(mr) {
        result = make_empty_range((*typcache).rngtype);
    } else if (*mr).rangeCount == 1 {
        result = multirange_get_range((*typcache).rngtype, mr, 0);
    } else {
        let mut firstLower = MaybeUninit::<RangeBound>::uninit();
        let mut firstUpper = MaybeUninit::<RangeBound>::uninit();
        let mut lastLower = MaybeUninit::<RangeBound>::uninit();
        let mut lastUpper = MaybeUninit::<RangeBound>::uninit();
        let firstLower: *mut RangeBound = firstLower.as_mut_ptr();
        let firstUpper: *mut RangeBound = firstUpper.as_mut_ptr();
        let lastLower: *mut RangeBound = lastLower.as_mut_ptr();
        let lastUpper: *mut RangeBound = lastUpper.as_mut_ptr();

        multirange_get_bounds((*typcache).rngtype, mr, 0, firstLower, firstUpper);
        multirange_get_bounds(
            (*typcache).rngtype,
            mr,
            (*mr).rangeCount - 1,
            lastLower,
            lastUpper,
        );

        result = make_range(
            (*typcache).rngtype,
            firstLower,
            lastUpper,
            false,
            null_mut(),
        );
    }

    RangeTypePGetDatum(result)
}

/* Turn multirange into a set of ranges */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn multirange_unnest(fcinfo: FunctionCallInfo) -> Datum {
    #[repr(C)]
    struct multirange_unnest_fctx {
        mr: *mut MultirangeType,
        typcache: *mut TypeCacheEntry,
        index: c_int,
    }

    let mut funcctx: *mut FuncCallContext;
    let mut fctx: *mut multirange_unnest_fctx;
    let oldcontext: MemoryContext;

    /* stuff done only on the first call of the function */
    if SRF_IS_FIRSTCALL(fcinfo) {
        let mr: *mut MultirangeType;

        /* create a function context for cross-call persistence */
        funcctx = SRF_FIRSTCALL_INIT(fcinfo);

        /*
         * switch to memory context appropriate for multiple function calls
         */
        oldcontext = MemoryContextSwitchTo((*funcctx).multi_call_memory_ctx);

        /*
         * Get the multirange value and detoast if needed.  We can't do this
         * earlier because if we have to detoast, we want the detoasted copy
         * to be in multi_call_memory_ctx, so it will go away when we're done
         * and not before.  (If no detoast happens, we assume the originally
         * passed multirange will stick around till then.)
         */
        mr = PG_GETARG_MULTIRANGE_P(fcinfo, 0);

        /* allocate memory for user context */
        fctx = palloc_object::<multirange_unnest_fctx>();

        /* initialize state */
        (*fctx).mr = mr;
        (*fctx).index = 0;
        (*fctx).typcache = lookup_type_cache(MultirangeTypeGetOid(mr), TYPECACHE_MULTIRANGE_INFO);

        (*funcctx).user_fctx = fctx as *mut c_void;
        MemoryContextSwitchTo(oldcontext);
    }

    /* stuff done on every call of the function */
    funcctx = SRF_PERCALL_SETUP(fcinfo);
    fctx = (*funcctx).user_fctx as *mut multirange_unnest_fctx;

    /* index is an int, compared with the uint32 rangeCount in uint32 */
    if ((*fctx).index as uint32) < (*(*fctx).mr).rangeCount {
        let range: *mut RangeType;

        range = multirange_get_range((*(*fctx).typcache).rngtype, (*fctx).mr, (*fctx).index);
        (*fctx).index += 1;

        SRF_RETURN_NEXT!(fcinfo, funcctx, RangeTypePGetDatum(range));
    } else {
        /* do when there is no more left */
        SRF_RETURN_DONE!(fcinfo, funcctx);
    }
}

/* Hash support */

/* hash a multirange value */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hash_multirange(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(hash_multirange);
    let mr: *mut MultirangeType = PG_GETARG_MULTIRANGE_P(fcinfo, 0);
    let mut result: uint32 = 1;
    let typcache: *mut TypeCacheEntry;
    let mut scache: *mut TypeCacheEntry;
    let range_count: int32;
    let mut i: int32;

    typcache = multirange_get_typcache(fcinfo, MultirangeTypeGetOid(mr));
    scache = (*(*typcache).rngtype).rngelemtype;
    if !OidIsValid((*scache).hash_proc_finfo.fn_oid) {
        scache = lookup_type_cache((*scache).type_id, TYPECACHE_HASH_PROC_FINFO);
        if !OidIsValid((*scache).hash_proc_finfo.fn_oid) {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_FUNCTION),
                errmsg!(
                    "could not identify a hash function for type %s",
                    format_type_be((*scache).type_id)
                )
            );
        }
    }

    range_count = (*mr).rangeCount as int32;
    i = 0;
    while i < range_count {
        let mut lower = MaybeUninit::<RangeBound>::uninit();
        let mut upper = MaybeUninit::<RangeBound>::uninit();
        let lower: *mut RangeBound = lower.as_mut_ptr();
        let upper: *mut RangeBound = upper.as_mut_ptr();
        let flags: uint8 = *MultirangeGetFlagsPtr(mr).offset(i as isize);
        let lower_hash: uint32;
        let upper_hash: uint32;
        let mut range_hash: uint32;

        multirange_get_bounds((*typcache).rngtype, mr, i as uint32, lower, upper);

        if RANGE_HAS_LBOUND(flags as c_int) {
            lower_hash = DatumGetUInt32(FunctionCall1Coll(
                &raw mut (*scache).hash_proc_finfo,
                (*(*typcache).rngtype).rng_collation,
                (*lower).val,
            ));
        } else {
            lower_hash = 0;
        }

        if RANGE_HAS_UBOUND(flags as c_int) {
            upper_hash = DatumGetUInt32(FunctionCall1Coll(
                &raw mut (*scache).hash_proc_finfo,
                (*(*typcache).rngtype).rng_collation,
                (*upper).val,
            ));
        } else {
            upper_hash = 0;
        }

        /* Merge hashes of flags and bounds */
        range_hash = hash_bytes_uint32(flags as uint32);
        range_hash ^= lower_hash;
        range_hash = pg_rotate_left32(range_hash, 1);
        range_hash ^= upper_hash;

        /*
         * Use the same approach as hash_array to combine the individual
         * elements' hash values:
         */
        result = (result << 5).wrapping_sub(result).wrapping_add(range_hash);
        i += 1;
    }

    PG_FREE_IF_COPY(fcinfo, mr, 0);

    UInt32GetDatum(result)
}

/*
 * Returns 64-bit value by hashing a value to a 64-bit value, with a seed.
 * Otherwise, similar to hash_multirange.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hash_multirange_extended(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(hash_multirange_extended);
    let mr: *mut MultirangeType = PG_GETARG_MULTIRANGE_P(fcinfo, 0);
    let seed: Datum = PG_GETARG_DATUM(fcinfo, 1);
    let mut result: uint64 = 1;
    let typcache: *mut TypeCacheEntry;
    let mut scache: *mut TypeCacheEntry;
    let range_count: int32;
    let mut i: int32;

    typcache = multirange_get_typcache(fcinfo, MultirangeTypeGetOid(mr));
    scache = (*(*typcache).rngtype).rngelemtype;
    if !OidIsValid((*scache).hash_extended_proc_finfo.fn_oid) {
        scache = lookup_type_cache((*scache).type_id, TYPECACHE_HASH_EXTENDED_PROC_FINFO);
        if !OidIsValid((*scache).hash_extended_proc_finfo.fn_oid) {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_FUNCTION),
                errmsg!(
                    "could not identify a hash function for type %s",
                    format_type_be((*scache).type_id)
                )
            );
        }
    }

    range_count = (*mr).rangeCount as int32;
    i = 0;
    while i < range_count {
        let mut lower = MaybeUninit::<RangeBound>::uninit();
        let mut upper = MaybeUninit::<RangeBound>::uninit();
        let lower: *mut RangeBound = lower.as_mut_ptr();
        let upper: *mut RangeBound = upper.as_mut_ptr();
        let flags: uint8 = *MultirangeGetFlagsPtr(mr).offset(i as isize);
        let lower_hash: uint64;
        let upper_hash: uint64;
        let mut range_hash: uint64;

        multirange_get_bounds((*typcache).rngtype, mr, i as uint32, lower, upper);

        if RANGE_HAS_LBOUND(flags as c_int) {
            lower_hash = DatumGetUInt64(FunctionCall2Coll(
                &raw mut (*scache).hash_extended_proc_finfo,
                (*(*typcache).rngtype).rng_collation,
                (*lower).val,
                seed,
            ));
        } else {
            lower_hash = 0;
        }

        if RANGE_HAS_UBOUND(flags as c_int) {
            upper_hash = DatumGetUInt64(FunctionCall2Coll(
                &raw mut (*scache).hash_extended_proc_finfo,
                (*(*typcache).rngtype).rng_collation,
                (*upper).val,
                seed,
            ));
        } else {
            upper_hash = 0;
        }

        /* Merge hashes of flags and bounds */
        range_hash = DatumGetUInt64(hash_uint32_extended(
            flags as uint32,
            DatumGetInt64(seed) as uint64,
        ));
        range_hash ^= lower_hash;
        range_hash = ROTATE_HIGH_AND_LOW_32BITS(range_hash);
        range_hash ^= upper_hash;

        /*
         * Use the same approach as hash_array to combine the individual
         * elements' hash values:
         */
        result = (result << 5).wrapping_sub(result).wrapping_add(range_hash);
        i += 1;
    }

    PG_FREE_IF_COPY(fcinfo, mr, 0);

    UInt64GetDatum(result)
}
