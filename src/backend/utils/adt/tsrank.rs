/*-------------------------------------------------------------------------
 *
 * tsrank.rs
 *		rank tsvector by tsquery
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 *
 *
 * IDENTIFICATION
 *	  src/backend/utils/adt/tsrank.rs
 *
 * Ported from tsrank.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_float, c_int, c_void};
use core::mem::size_of;
use core::ptr::null_mut;

use pg_sys::libc::{INT_MAX, abs, exp, log, sqrt};
use pg_sys::*;

pg_check_decl!(ts_rank_wttf(_));
pg_check_decl!(ts_rank_wtt(_));
pg_check_decl!(ts_rank_ttf(_));
pg_check_decl!(ts_rank_tt(_));
pg_check_decl!(ts_rankcd_wttf(_));
pg_check_decl!(ts_rankcd_wtt(_));
pg_check_decl!(ts_rankcd_ttf(_));
pg_check_decl!(ts_rankcd_tt(_));

/*
 * Floating point: the C's float is c_float (f32) and its double f64.  Each
 * implicit conversion between them, and from int, is written as an "as"
 * where the C applies it, and every expression keeps the C's order and the
 * type the C computes it in.  A float compound assignment whose right-hand
 * side is a double (res /= <double>) is computed in double and converted
 * back to float, and is written out that way.
 */

/* #define NUM_WEIGHTS 4 */
const NUM_WEIGHTS: c_int = 4;
static default_weights: [c_float; NUM_WEIGHTS as usize] = [0.1f32, 0.2f32, 0.4f32, 1.0f32];

/*
 * #define wpos(wep)	( w[ WEP_GETWEIGHT(wep) ] )
 *
 * The macro reads the weights array named w in the calling function; the
 * function takes it explicitly.
 */
#[inline(always)]
unsafe fn wpos(w: *const c_float, wep: WordEntryPos) -> c_float {
    *w.offset(WEP_GETWEIGHT(wep) as isize)
}

const RANK_NO_NORM: c_int = 0x00;
const RANK_NORM_LOGLENGTH: c_int = 0x01;
const RANK_NORM_LENGTH: c_int = 0x02;
const RANK_NORM_EXTDIST: c_int = 0x04;
const RANK_NORM_UNIQ: c_int = 0x08;
const RANK_NORM_LOGUNIQ: c_int = 0x10;
const RANK_NORM_RDIVRPLUS1: c_int = 0x20;
const DEF_NORM_METHOD: c_int = RANK_NO_NORM;

/* calc_rank_or and calc_rank_and are declared ahead in the C; Rust needs no forward declarations. */

/*
 * Returns a weight of a word collocation
 */
unsafe fn word_distance(w: int32) -> float4 {
    if w > 100 {
        return 1e-30f32;
    }

    /*
     * ((float4) w) / 1.5 is computed in double; so is the rest, and the
     * result is converted to the float4 return type.
     */
    (1.0 / (1.005 + 0.05 * exp((w as float4) as f64 / 1.5 - 2.0))) as float4
}

unsafe fn cnt_length(t: TSVector) -> c_int {
    let mut ptr: *mut WordEntry = ARRPTR(t);
    let end: *mut WordEntry = STRPTR(t) as *mut WordEntry;
    let mut len: c_int = 0;

    while ptr < end {
        let clen: c_int = POSDATALEN(t, ptr);

        if clen == 0 {
            len = len.wrapping_add(1);
        } else {
            len = len.wrapping_add(clen);
        }

        ptr = ptr.add(1);
    }

    len
}

/*
 * #define WordECompareQueryItem(e,q,p,i,m) \
 *	tsCompareString((q) + (i)->distance, (i)->length,	\
 *					(e) + (p)->pos, (p)->len, (m))
 *
 * The bit-fields are narrower than int, so each is promoted to int.
 */
#[inline(always)]
unsafe fn WordECompareQueryItem(
    e: *mut c_char,
    q: *mut c_char,
    p: *const WordEntry,
    i: *const QueryOperand,
    m: bool,
) -> int32 {
    tsCompareString(
        q.offset(QueryOperand::distance_raw(i) as c_int as isize),
        QueryOperand::length_raw(i) as c_int,
        e.offset(WordEntry::pos_raw(p) as c_int as isize),
        WordEntry::len_raw(p) as c_int,
        m,
    )
}

/*
 * Returns a pointer to a WordEntry's array corresponding to 'item' from
 * tsvector 't'. 'q' is the TSQuery containing 'item'.
 * Returns NULL if not found.
 */
unsafe fn find_wordentry(
    t: TSVector,
    q: TSQuery,
    item: *mut QueryOperand,
    nitem: *mut int32,
) -> *mut WordEntry {
    let mut StopLow: *mut WordEntry = ARRPTR(t);
    let mut StopHigh: *mut WordEntry = STRPTR(t) as *mut WordEntry;
    let mut StopMiddle: *mut WordEntry = StopHigh;
    let mut difference: c_int;

    *nitem = 0;

    /* Loop invariant: StopLow <= item < StopHigh */
    while StopLow < StopHigh {
        StopMiddle = StopLow.offset(StopHigh.offset_from(StopLow) / 2);
        difference = WordECompareQueryItem(STRPTR(t), GETOPERAND(q), StopMiddle, item, false);
        if difference == 0 {
            StopHigh = StopMiddle;
            *nitem = 1;
            break;
        } else if difference > 0 {
            StopLow = StopMiddle.add(1);
        } else {
            StopHigh = StopMiddle;
        }
    }

    if (*item).prefix {
        if StopLow >= StopHigh {
            StopMiddle = StopHigh;
        }

        *nitem = 0;

        while StopMiddle < STRPTR(t) as *mut WordEntry
            && WordECompareQueryItem(STRPTR(t), GETOPERAND(q), StopMiddle, item, true) == 0
        {
            *nitem += 1;
            StopMiddle = StopMiddle.add(1);
        }
    }

    if *nitem > 0 { StopHigh } else { null_mut() }
}

/*
 * sort QueryOperands by (length, word)
 *
 * Static in the C, but passed to qsort_arg as a C function pointer, so it
 * has the C ABI.
 */
unsafe extern "C" fn compareQueryOperand(
    a: *const c_void,
    b: *const c_void,
    arg: *mut c_void,
) -> c_int {
    let operand: *mut c_char = arg as *mut c_char;
    let qa: *mut QueryOperand = *(a as *const *mut QueryOperand);
    let qb: *mut QueryOperand = *(b as *const *mut QueryOperand);

    /* the bit-fields are promoted to int; the int32 result is an int */
    tsCompareString(
        operand.offset(QueryOperand::distance_raw(qa) as c_int as isize),
        QueryOperand::length_raw(qa) as c_int,
        operand.offset(QueryOperand::distance_raw(qb) as c_int as isize),
        QueryOperand::length_raw(qb) as c_int,
        false,
    )
}

/*
 * Returns a sorted, de-duplicated array of QueryOperands in a query.
 * The returned QueryOperands are pointers to the original QueryOperands
 * in the query.
 *
 * Length of the returned array is stored in *size
 */
unsafe fn SortAndUniqItems(q: TSQuery, size: *mut c_int) -> *mut *mut QueryOperand {
    let operand: *mut c_char = GETOPERAND(q);
    let mut item: *mut QueryItem = GETQUERY(q);
    let res: *mut *mut QueryOperand;
    let mut ptr: *mut *mut QueryOperand;
    let mut prevptr: *mut *mut QueryOperand;

    /* ptr = res = palloc_array(QueryOperand *, *size); the int is converted to Size */
    res = palloc_array::<*mut QueryOperand>(*size as Size);
    ptr = res;

    /* Collect all operands from the tree to res */
    /*
     * while ((*size)--): the C leaves *size at -1 after the loop, this at 0;
     * *size is assigned before it is read again.
     */
    while *size != 0 {
        *size = (*size).wrapping_sub(1);
        if (*item).type_ as c_int == QI_VAL {
            *ptr = item as *mut QueryOperand;
            ptr = ptr.add(1);
        }
        item = item.add(1);
    }

    /* the ptrdiff_t is converted to int */
    *size = ptr.offset_from(res) as c_int;
    if *size < 2 {
        return res;
    }

    /* the int count is converted to size_t by the call */
    qsort_arg(
        res as *mut c_void,
        *size as usize,
        size_of::<*mut QueryOperand>(),
        Some(compareQueryOperand),
        operand as *mut c_void,
    );

    ptr = res.add(1);
    prevptr = res;

    /* remove duplicates */
    /* the int is converted to ptrdiff_t for the comparison */
    while ptr.offset_from(res) < *size as isize {
        if compareQueryOperand(
            ptr as *const c_void,
            prevptr as *const c_void,
            operand as *mut c_void,
        ) != 0
        {
            prevptr = prevptr.add(1);
            *prevptr = *ptr;
        }
        ptr = ptr.add(1);
    }

    /* the ptrdiff_t is converted to int */
    *size = prevptr.add(1).offset_from(res) as c_int;
    res
}

unsafe fn calc_rank_and(w: *const c_float, t: TSVector, q: TSQuery) -> c_float {
    let pos: *mut *mut WordEntryPosVector;
    /* uninitialized in the C; both fields are set below */
    let mut posnull: WordEntryPosVector1 = WordEntryPosVector1 {
        npos: 0,
        pos: [0; 1],
    };
    let POSNULL: *mut WordEntryPosVector;
    let mut i: c_int;
    let mut k: c_int;
    let mut l: c_int;
    let mut p: c_int;
    let mut entry: *mut WordEntry;
    let mut firstentry: *mut WordEntry;
    let mut post: *mut WordEntryPos;
    let mut ct: *mut WordEntryPos;
    let mut dimt: int32;
    let mut lenct: int32;
    let mut dist: int32;
    /* uninitialized in the C; find_wordentry() sets it */
    let mut nitem: int32 = 0;
    let mut res: c_float = -1.0;
    let item: *mut *mut QueryOperand;
    let mut size: c_int = (*q).size;

    item = SortAndUniqItems(q, &raw mut size);
    if size < 2 {
        pfree(item as *mut c_void);
        return calc_rank_or(w, t, q);
    }
    /* the int32 size is converted to Size by the call */
    pos = palloc0_array::<*mut WordEntryPosVector>((*q).size as Size);

    /* A dummy WordEntryPos array to use when haspos is false */
    posnull.npos = 1;
    posnull.pos[0] = 0;
    WEP_SETPOS(&raw mut posnull.pos[0], MAXENTRYPOS - 1);
    POSNULL = (&raw mut posnull) as *mut WordEntryPosVector;

    /* for (i = 0; i < size; i++) */
    i = 0;
    while i < size {
        entry = find_wordentry(t, q, *item.offset(i as isize), &raw mut nitem);
        firstentry = entry;
        if entry.is_null() {
            i += 1;
            continue;
        }

        /* the int32 is converted to ptrdiff_t for the comparison */
        while entry.offset_from(firstentry) < nitem as isize {
            if WordEntry::haspos_raw(entry) != 0 {
                *pos.offset(i as isize) = _POSVECPTR(t, entry);
            } else {
                *pos.offset(i as isize) = POSNULL;
            }

            /* the uint16 npos is converted to int32 */
            dimt = (**pos.offset(i as isize)).npos as int32;
            post = (&raw mut (**pos.offset(i as isize)).pos).cast::<WordEntryPos>();
            k = 0;
            while k < i {
                if (*pos.offset(k as isize)).is_null() {
                    k += 1;
                    continue;
                }
                lenct = (**pos.offset(k as isize)).npos as int32;
                ct = (&raw mut (**pos.offset(k as isize)).pos).cast::<WordEntryPos>();
                l = 0;
                while l < dimt {
                    p = 0;
                    while p < lenct {
                        dist = abs(WEP_GETPOS(*post.offset(l as isize))
                            - WEP_GETPOS(*ct.offset(p as isize)));
                        if dist != 0
                            || (dist == 0
                                && (*pos.offset(i as isize) == POSNULL
                                    || *pos.offset(k as isize) == POSNULL))
                        {
                            let curw: c_float;

                            if dist == 0 {
                                dist = MAXENTRYPOS;
                            }
                            /*
                             * The product of the three floats is computed in
                             * float, converted to double for sqrt(), and the
                             * result converted back to float.
                             */
                            curw = sqrt(
                                (wpos(w, *post.offset(l as isize))
                                    * wpos(w, *ct.offset(p as isize))
                                    * word_distance(dist)) as f64,
                            ) as c_float;
                            /*
                             * The conditional has type double (its third
                             * operand is a double), so curw is converted to
                             * double and the result back to float.
                             */
                            res = (if res < 0.0 {
                                curw as f64
                            } else {
                                1.0 - (1.0 - res as f64) * (1.0 - curw as f64)
                            }) as c_float;
                        }
                        p += 1;
                    }
                    l += 1;
                }
                k += 1;
            }

            entry = entry.add(1);
        }
        i += 1;
    }
    pfree(pos as *mut c_void);
    pfree(item as *mut c_void);
    res
}

unsafe fn calc_rank_or(w: *const c_float, t: TSVector, q: TSQuery) -> c_float {
    let mut entry: *mut WordEntry;
    let mut firstentry: *mut WordEntry;
    /* uninitialized in the C; both fields are set below */
    let mut posnull: WordEntryPosVector1 = WordEntryPosVector1 {
        npos: 0,
        pos: [0; 1],
    };
    let mut post: *mut WordEntryPos;
    let mut dimt: int32;
    let mut j: int32;
    let mut i: int32;
    /* uninitialized in the C; find_wordentry() sets it */
    let mut nitem: int32 = 0;
    let mut res: c_float = 0.0;
    let item: *mut *mut QueryOperand;
    let mut size: c_int = (*q).size;

    /* A dummy WordEntryPos array to use when haspos is false */
    posnull.npos = 1;
    posnull.pos[0] = 0;

    item = SortAndUniqItems(q, &raw mut size);

    /* for (i = 0; i < size; i++) */
    i = 0;
    while i < size {
        let mut resj: c_float;
        let mut wjm: c_float;
        let mut jm: int32;

        entry = find_wordentry(t, q, *item.offset(i as isize), &raw mut nitem);
        firstentry = entry;
        if entry.is_null() {
            i += 1;
            continue;
        }

        /* the int32 is converted to ptrdiff_t for the comparison */
        while entry.offset_from(firstentry) < nitem as isize {
            /* Identify the weight data to use */
            if WordEntry::haspos_raw(entry) != 0 {
                dimt = POSDATALEN(t, entry);
                post = POSDATAPTR(t, entry);
            } else {
                /* the uint16 npos is converted to int32 */
                dimt = posnull.npos as int32;
                post = posnull.pos.as_mut_ptr();
            }

            /*
             * Compute the score for this term, then add it to "res".
             *
             * The ideal score for a term is the weighted harmonic sum:
             *
             * resj = sum(wi / i^2, i = 1..noccurrences)
             *
             * where wi is the weight of the i-th occurrence and weights are
             * sorted in descending order so that the highest-weight
             * occurrence gets the smallest divisor (i=1) and thus contributes
             * the most.
             *
             * This result should be divided by pi^2/6 ~= 1.64493406685, which
             * is the limit of sum(1/i^2, i=1..inf). This normalizes the score
             * to the [0, 1] range.
             *
             * As an approximation for efficiency, we skip doing a sort and
             * instead just promote the single highest-weight occurrence to
             * position i=1. This is done by taking the raw (unsorted) sum
             * resj, subtracting the maximum weight's actual contribution
             * wjm/(jm+1)^2, and adding back its corrected contribution
             * wjm/1^2 = wjm.
             *
             * The remaining occurrences are left in their original order.
             */

            /* calculate harmonic sum without re-ordering */
            resj = 0.0;
            wjm = -1.0;
            jm = 0;
            j = 0;
            while j < dimt {
                /*
                 * resj = resj + ...: the int square is converted to float for
                 * the division; all of it is float.
                 */
                resj += wpos(w, *post.offset(j as isize)) / (j + 1).wrapping_mul(j + 1) as c_float;
                if wpos(w, *post.offset(j as isize)) > wjm {
                    wjm = wpos(w, *post.offset(j as isize));
                    jm = j;
                }
                j += 1;
            }

            /* apply correction as explained above, then add to res */
            /*
             * The parenthesized sum is computed in float; dividing it by the
             * double constant converts it to double, res is converted to
             * double for the addition, and the sum is converted back to float.
             */
            res = (res as f64
                + (resj - wjm / (jm + 1).wrapping_mul(jm + 1) as c_float + wjm) as f64
                    / 1.64493406685) as c_float;

            entry = entry.add(1);
        }
        i += 1;
    }
    if size > 0 {
        /* res = res / size; the int is converted to float */
        res /= size as c_float;
    }
    pfree(item as *mut c_void);
    res
}

unsafe fn calc_rank(w: *const c_float, t: TSVector, q: TSQuery, method: int32) -> c_float {
    let item: *mut QueryItem = GETQUERY(q);
    let mut res: c_float;
    let len: c_int;

    /* float res = 0.0; the value is never read */
    if (*t).size == 0 || (*q).size == 0 {
        return 0.0;
    }

    /* XXX: What about NOT? */
    /* type and oper are int8s, promoted to int */
    res = if (*item).type_ as c_int == QI_OPR
        && ((*item).qoperator.oper as c_int == OP_AND
            || (*item).qoperator.oper as c_int == OP_PHRASE)
    {
        calc_rank_and(w, t, q)
    } else {
        calc_rank_or(w, t, q)
    };

    if res < 0.0 {
        res = 1e-20f32;
    }

    /* res /= <double>: computed in double, converted back to float */
    if (method & RANK_NORM_LOGLENGTH) != 0 && (*t).size > 0 {
        res = (res as f64 / (log(cnt_length(t).wrapping_add(1) as f64) / log(2.0))) as c_float;
    }

    if (method & RANK_NORM_LENGTH) != 0 {
        len = cnt_length(t);
        if len > 0 {
            res /= len as c_float;
        }
    }

    /* RANK_NORM_EXTDIST not applicable */

    if (method & RANK_NORM_UNIQ) != 0 && (*t).size > 0 {
        res /= (*t).size as c_float;
    }

    /* res /= <double>: computed in double, converted back to float */
    if (method & RANK_NORM_LOGUNIQ) != 0 && (*t).size > 0 {
        res = (res as f64 / (log((*t).size.wrapping_add(1) as f64) / log(2.0))) as c_float;
    }

    /* res + 1: the int is converted to float */
    if (method & RANK_NORM_RDIVRPLUS1) != 0 {
        res /= res + 1.0;
    }

    res
}

/*
 * Extract weights from an array. The weights are stored in *ws, which must
 * have space for NUM_WEIGHTS elements.
 */
unsafe fn getWeights(win: *mut ArrayType, ws: *mut c_float) {
    pg_func!(getWeights);
    let mut i: c_int;
    let arrdata: *mut float4;

    Assert!(!win.is_null());

    if ARR_NDIM(win) != 1 {
        ereport!(
            ERROR,
            errcode(ERRCODE_ARRAY_SUBSCRIPT_ERROR),
            errmsg!("array of weight must be one-dimensional")
        );
    }

    if ArrayGetNItems(ARR_NDIM(win), ARR_DIMS(win)) < NUM_WEIGHTS {
        ereport!(
            ERROR,
            errcode(ERRCODE_ARRAY_SUBSCRIPT_ERROR),
            errmsg!("array of weight is too short")
        );
    }

    if array_contains_nulls(win) {
        ereport!(
            ERROR,
            errcode(ERRCODE_NULL_VALUE_NOT_ALLOWED),
            errmsg!("array of weight must not contain nulls")
        );
    }

    arrdata = ARR_DATA_PTR(win) as *mut float4;
    i = 0;
    while i < NUM_WEIGHTS {
        /* the int 0 is converted to float for the comparison */
        *ws.offset(i as isize) = if *arrdata.offset(i as isize) >= 0.0 {
            *arrdata.offset(i as isize)
        } else {
            *default_weights.as_ptr().offset(i as isize)
        };
        /* the float is converted to double for the comparison */
        if *ws.offset(i as isize) as f64 > 1.0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("weight out of range")
            );
        }
        i += 1;
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ts_rank_wttf(fcinfo: FunctionCallInfo) -> Datum {
    let win: *mut ArrayType = PG_DETOAST_DATUM(PG_GETARG_DATUM(fcinfo, 0)) as *mut ArrayType;
    let txt: TSVector = PG_GETARG_TSVECTOR(fcinfo, 1);
    let query: TSQuery = PG_GETARG_TSQUERY(fcinfo, 2);
    let method: c_int = PG_GETARG_INT32(fcinfo, 3);
    /* uninitialized in the C; getWeights() fills it */
    let mut weights: [c_float; NUM_WEIGHTS as usize] = [0.0; NUM_WEIGHTS as usize];
    let res: c_float;

    getWeights(win, weights.as_mut_ptr());
    res = calc_rank(weights.as_ptr(), txt, query, method);

    PG_FREE_IF_COPY(fcinfo, win, 0);
    PG_FREE_IF_COPY(fcinfo, txt, 1);
    PG_FREE_IF_COPY(fcinfo, query, 2);
    Float4GetDatum(res)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ts_rank_wtt(fcinfo: FunctionCallInfo) -> Datum {
    let win: *mut ArrayType = PG_DETOAST_DATUM(PG_GETARG_DATUM(fcinfo, 0)) as *mut ArrayType;
    let txt: TSVector = PG_GETARG_TSVECTOR(fcinfo, 1);
    let query: TSQuery = PG_GETARG_TSQUERY(fcinfo, 2);
    /* uninitialized in the C; getWeights() fills it */
    let mut weights: [c_float; NUM_WEIGHTS as usize] = [0.0; NUM_WEIGHTS as usize];
    let res: c_float;

    getWeights(win, weights.as_mut_ptr());
    res = calc_rank(weights.as_ptr(), txt, query, DEF_NORM_METHOD);

    PG_FREE_IF_COPY(fcinfo, win, 0);
    PG_FREE_IF_COPY(fcinfo, txt, 1);
    PG_FREE_IF_COPY(fcinfo, query, 2);
    Float4GetDatum(res)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ts_rank_ttf(fcinfo: FunctionCallInfo) -> Datum {
    let txt: TSVector = PG_GETARG_TSVECTOR(fcinfo, 0);
    let query: TSQuery = PG_GETARG_TSQUERY(fcinfo, 1);
    let method: c_int = PG_GETARG_INT32(fcinfo, 2);
    let res: c_float;

    res = calc_rank(default_weights.as_ptr(), txt, query, method);

    PG_FREE_IF_COPY(fcinfo, txt, 0);
    PG_FREE_IF_COPY(fcinfo, query, 1);
    Float4GetDatum(res)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ts_rank_tt(fcinfo: FunctionCallInfo) -> Datum {
    let txt: TSVector = PG_GETARG_TSVECTOR(fcinfo, 0);
    let query: TSQuery = PG_GETARG_TSQUERY(fcinfo, 1);
    let res: c_float;

    res = calc_rank(default_weights.as_ptr(), txt, query, DEF_NORM_METHOD);

    PG_FREE_IF_COPY(fcinfo, txt, 0);
    PG_FREE_IF_COPY(fcinfo, query, 1);
    Float4GetDatum(res)
}

/*
 * typedef struct
 * {
 *     union
 *     {
 *         struct { QueryItem **items; int16 nitem; } query;
 *         struct { QueryItem *item; WordEntry *entry; } map;
 *     } data;
 *     WordEntryPos pos;
 * } DocRepresentation;
 *
 * The anonymous inner types are given names here.
 */
#[repr(C)]
#[derive(Copy, Clone)]
struct DocRepresentationQuery {
    /* compiled doc representation */
    items: *mut *mut QueryItem,
    nitem: int16,
}

#[repr(C)]
#[derive(Copy, Clone)]
struct DocRepresentationMap {
    /* struct is used for preparing doc
     * representation */
    item: *mut QueryItem,
    entry: *mut WordEntry,
}

#[repr(C)]
#[derive(Copy, Clone)]
union DocRepresentationData {
    query: DocRepresentationQuery,
    map: DocRepresentationMap,
}

#[repr(C)]
#[derive(Copy, Clone)]
struct DocRepresentation {
    data: DocRepresentationData,
    pos: WordEntryPos,
}

/* Static in the C, but passed to qsort() as a C function pointer, so it has the C ABI. */
unsafe extern "C" fn compareDocR(va: *const c_void, vb: *const c_void) -> c_int {
    let a: *const DocRepresentation = va as *const DocRepresentation;
    let b: *const DocRepresentation = vb as *const DocRepresentation;

    if WEP_GETPOS((*a).pos) == WEP_GETPOS((*b).pos) {
        if WEP_GETWEIGHT((*a).pos) == WEP_GETWEIGHT((*b).pos) {
            if (*a).data.map.entry == (*b).data.map.entry {
                return 0;
            }

            return if (*a).data.map.entry > (*b).data.map.entry {
                1
            } else {
                -1
            };
        }

        return if WEP_GETWEIGHT((*a).pos) > WEP_GETWEIGHT((*b).pos) {
            1
        } else {
            -1
        };
    }

    if WEP_GETPOS((*a).pos) > WEP_GETPOS((*b).pos) {
        1
    } else {
        -1
    }
}

/* #define MAXQROPOS	MAXENTRYPOS */
const MAXQROPOS: c_int = MAXENTRYPOS;

#[repr(C)]
struct QueryRepresentationOperand {
    operandexists: bool,
    reverseinsert: bool, /* indicates insert order, true means
                          * descending order */
    npos: uint32,
    pos: [WordEntryPos; MAXQROPOS as usize],
}

#[repr(C)]
struct QueryRepresentation {
    query: TSQuery,
    operandData: *mut QueryRepresentationOperand,
}

/*
 * #define QR_GET_OPERAND_DATA(q, v) \
 *	( (q)->operandData + (((QueryItem*)(v)) - GETQUERY((q)->query)) )
 *
 * v is cast to QueryItem *; the twin is generic over its pointee, as the
 * cast is.
 */
#[inline(always)]
unsafe fn QR_GET_OPERAND_DATA<T>(
    q: *mut QueryRepresentation,
    v: *mut T,
) -> *mut QueryRepresentationOperand {
    (*q).operandData
        .offset((v as *mut QueryItem).offset_from(GETQUERY((*q).query)))
}

/*
 * TS_execute callback for matching a tsquery operand to QueryRepresentation
 *
 * Static in the C, but passed to TS_execute() as a C function pointer, so it
 * has the C ABI.
 */
unsafe extern "C" fn checkcondition_QueryOperand(
    checkval: *mut c_void,
    val: *mut QueryOperand,
    data: *mut ExecPhraseData,
) -> TSTernaryValue {
    let qr: *mut QueryRepresentation = checkval as *mut QueryRepresentation;
    let opData: *mut QueryRepresentationOperand = QR_GET_OPERAND_DATA(qr, val);

    if !(*opData).operandexists {
        return TS_NO;
    }

    if !data.is_null() {
        /* the uint32 is converted to int */
        (*data).npos = (*opData).npos as c_int;
        (*data).pos = (&raw mut (*opData).pos).cast::<WordEntryPos>();
        if (*opData).reverseinsert {
            /* MAXQROPOS - npos is computed in uint32, then added to the pointer */
            (*data).pos = (*data)
                .pos
                .wrapping_add((MAXQROPOS as uint32).wrapping_sub((*opData).npos) as usize);
        }
    }

    TS_YES
}

#[repr(C)]
struct CoverExt {
    pos: c_int,
    p: c_int,
    q: c_int,
    begin: *mut DocRepresentation,
    end: *mut DocRepresentation,
}

unsafe fn resetQueryRepresentation(qr: *mut QueryRepresentation, reverseinsert: bool) {
    let mut i: c_int;

    i = 0;
    while i < (*(*qr).query).size {
        (*(*qr).operandData.offset(i as isize)).operandexists = false;
        (*(*qr).operandData.offset(i as isize)).reverseinsert = reverseinsert;
        (*(*qr).operandData.offset(i as isize)).npos = 0;
        i += 1;
    }
}

unsafe fn fillQueryRepresentationData(qr: *mut QueryRepresentation, entry: *mut DocRepresentation) {
    let mut i: c_int;
    let mut lastPos: c_int;
    let mut opData: *mut QueryRepresentationOperand;

    /* the int16 nitem is promoted to int */
    i = 0;
    while i < (*entry).data.query.nitem as c_int {
        if (**(*entry).data.query.items.offset(i as isize)).type_ as c_int != QI_VAL {
            i += 1;
            continue;
        }

        opData = QR_GET_OPERAND_DATA(qr, *(*entry).data.query.items.offset(i as isize));

        (*opData).operandexists = true;

        if (*opData).npos == 0 {
            lastPos = if (*opData).reverseinsert {
                MAXQROPOS - 1
            } else {
                0
            };
            *(&raw mut (*opData).pos)
                .cast::<WordEntryPos>()
                .offset(lastPos as isize) = (*entry).pos;
            (*opData).npos = (*opData).npos.wrapping_add(1);
            i += 1;
            continue;
        }

        /*
         * Both arms of the conditional are uint32 (an int less a uint32, a
         * uint32 less an int); the result is converted to the int lastPos.
         */
        lastPos = (if (*opData).reverseinsert {
            (MAXQROPOS as uint32).wrapping_sub((*opData).npos)
        } else {
            (*opData).npos.wrapping_sub(1)
        }) as c_int;

        if WEP_GETPOS(
            *(&raw mut (*opData).pos)
                .cast::<WordEntryPos>()
                .offset(lastPos as isize),
        ) != WEP_GETPOS((*entry).pos)
        {
            /* as above: computed in uint32, converted to int */
            lastPos = (if (*opData).reverseinsert {
                ((MAXQROPOS - 1) as uint32).wrapping_sub((*opData).npos)
            } else {
                (*opData).npos
            }) as c_int;

            *(&raw mut (*opData).pos)
                .cast::<WordEntryPos>()
                .offset(lastPos as isize) = (*entry).pos;
            (*opData).npos = (*opData).npos.wrapping_add(1);
        }
        i += 1;
    }
}

/*
 * The C ends with a tail call to itself, which the C compiler turns into a
 * jump; the port keeps the recursion as the C writes it.  It is guarded by
 * check_stack_depth() in both.
 */
unsafe fn Cover(
    doc: *mut DocRepresentation,
    len: c_int,
    qr: *mut QueryRepresentation,
    ext: *mut CoverExt,
) -> bool {
    let mut ptr: *mut DocRepresentation;
    let mut lastpos: c_int = (*ext).pos;
    let mut found: bool = false;

    /*
     * since this function recurses, it could be driven to stack overflow.
     * (though any decent compiler will optimize away the tail-recursion.
     */
    check_stack_depth();

    resetQueryRepresentation(qr, false);

    (*ext).p = INT_MAX;
    (*ext).q = 0;
    ptr = doc.offset((*ext).pos as isize);

    /* find upper bound of cover from current position, move up */
    /* the int len is converted to ptrdiff_t for the comparison */
    while ptr.offset_from(doc) < len as isize {
        fillQueryRepresentationData(qr, ptr);

        /* the int flag is converted to uint32, the parameter's type */
        if TS_execute(
            GETQUERY((*qr).query),
            qr as *mut c_void,
            TS_EXEC_EMPTY as uint32,
            Some(checkcondition_QueryOperand),
        ) {
            if WEP_GETPOS((*ptr).pos) > (*ext).q {
                (*ext).q = WEP_GETPOS((*ptr).pos);
                (*ext).end = ptr;
                /* the ptrdiff_t is converted to int */
                lastpos = ptr.offset_from(doc) as c_int;
                found = true;
            }
            break;
        }
        ptr = ptr.add(1);
    }

    if !found {
        return false;
    }

    resetQueryRepresentation(qr, true);

    ptr = doc.offset(lastpos as isize);

    /* find lower bound of cover from found upper bound, move down */
    /*
     * ptr can step to one element before doc, as in the C; it is only
     * compared after that, so it is moved with wrapping_sub.
     */
    while ptr >= doc.offset((*ext).pos as isize) {
        /*
         * we scan doc from right to left, so pos info in reverse order!
         */
        fillQueryRepresentationData(qr, ptr);

        if TS_execute(
            GETQUERY((*qr).query),
            qr as *mut c_void,
            TS_EXEC_EMPTY as uint32,
            Some(checkcondition_QueryOperand),
        ) {
            if WEP_GETPOS((*ptr).pos) < (*ext).p {
                (*ext).begin = ptr;
                (*ext).p = WEP_GETPOS((*ptr).pos);
            }
            break;
        }
        ptr = ptr.wrapping_sub(1);
    }

    if (*ext).p <= (*ext).q {
        /*
         * set position for next try to next lexeme after beginning of found
         * cover
         */
        /*
         * ext->p was reset to INT_MAX above, so it is at most ext->q only
         * if the loop stopped at an element of doc: ptr is within it here.
         * The ptrdiff_t + 1 is converted to int.
         */
        (*ext).pos = (ptr.offset_from(doc) + 1) as c_int;
        return true;
    }

    (*ext).pos = (*ext).pos.wrapping_add(1);
    Cover(doc, len, qr, ext)
}

unsafe fn get_docrep(
    txt: TSVector,
    qr: *mut QueryRepresentation,
    doclen: *mut c_int,
) -> *mut DocRepresentation {
    let item: *mut QueryItem = GETQUERY((*qr).query);
    let mut entry: *mut WordEntry;
    let mut firstentry: *mut WordEntry;
    let mut post: *mut WordEntryPos;
    let mut dimt: int32; /* number of 'post' items */
    let mut j: int32;
    let mut i: int32;
    /* uninitialized in the C; find_wordentry() sets it */
    let mut nitem: int32 = 0;
    let mut len: c_int = (*(*qr).query).size.wrapping_mul(4);
    let mut cur: c_int = 0;
    let mut doc: *mut DocRepresentation;

    /* the int count is converted to Size by the call */
    doc = palloc_array::<DocRepresentation>(len as Size);

    /*
     * Iterate through query to make DocRepresentation for words and it's
     * entries satisfied by query
     */
    i = 0;
    while i < (*(*qr).query).size {
        let curoperand: *mut QueryOperand;

        if (*item.offset(i as isize)).type_ as c_int != QI_VAL {
            i += 1;
            continue;
        }

        curoperand = &raw mut (*item.offset(i as isize)).qoperand;

        entry = find_wordentry(txt, (*qr).query, curoperand, &raw mut nitem);
        firstentry = entry;
        if entry.is_null() {
            i += 1;
            continue;
        }

        /* iterations over entries in tsvector */
        /* the int32 is converted to ptrdiff_t for the comparison */
        while entry.offset_from(firstentry) < nitem as isize {
            if WordEntry::haspos_raw(entry) != 0 {
                dimt = POSDATALEN(txt, entry);
                post = POSDATAPTR(txt, entry);
            } else {
                /* ignore words without positions */
                entry = entry.add(1);
                continue;
            }

            while cur.wrapping_add(dimt) >= len {
                len = len.wrapping_mul(2);
                /* sizeof * int: the int is converted to size_t */
                doc = repalloc(
                    doc as *mut c_void,
                    size_of::<DocRepresentation>().wrapping_mul(len as usize),
                ) as *mut DocRepresentation;
            }

            /* iterations over entry's positions */
            j = 0;
            while j < dimt {
                /* the uint8 weight is promoted to int */
                if (*curoperand).weight == 0
                    || ((*curoperand).weight as c_int
                        & (1 << WEP_GETWEIGHT(*post.offset(j as isize))))
                        != 0
                {
                    (*doc.offset(cur as isize)).pos = *post.offset(j as isize);
                    (*doc.offset(cur as isize)).data.map.entry = entry;
                    (*doc.offset(cur as isize)).data.map.item = curoperand as *mut QueryItem;
                    cur += 1;
                }
                j += 1;
            }

            entry = entry.add(1);
        }
        i += 1;
    }

    if cur > 0 {
        let mut rptr: *mut DocRepresentation = doc.add(1);
        let mut wptr: *mut DocRepresentation = doc;
        /* uninitialized in the C; every field read is set first */
        let mut storage: DocRepresentation = DocRepresentation {
            data: DocRepresentationData {
                map: DocRepresentationMap {
                    item: null_mut(),
                    entry: null_mut(),
                },
            },
            pos: 0,
        };

        /*
         * Sort representation in ascending order by pos and entry
         */
        /* the int count is converted to size_t by the call */
        qsort(
            doc,
            cur as usize,
            size_of::<DocRepresentation>(),
            compareDocR,
        );

        /*
         * Join QueryItem per WordEntry and its position
         */
        storage.pos = (*doc).pos;
        storage.data.query.items = palloc_array::<*mut QueryItem>((*(*qr).query).size as Size);
        *storage.data.query.items.add(0) = (*doc).data.map.item;
        storage.data.query.nitem = 1;

        /* the int cur is converted to ptrdiff_t for the comparison */
        while rptr.offset_from(doc) < cur as isize {
            if (*rptr).pos == (*rptr.sub(1)).pos
                && (*rptr).data.map.entry == (*rptr.sub(1)).data.map.entry
            {
                /*
                 * A valid tsvector never lists the same position twice for a
                 * lexeme, so a group can't have more than one item per query
                 * operand.  But with corrupt data we might see too many
                 * entries; if so, drop entries rather than overrunning
                 * items[].
                 */
                /* the int16 nitem is promoted to int */
                if (storage.data.query.nitem as c_int) < (*(*qr).query).size {
                    *storage
                        .data
                        .query
                        .items
                        .offset(storage.data.query.nitem as isize) = (*rptr).data.map.item;
                    storage.data.query.nitem = storage.data.query.nitem.wrapping_add(1);
                }
            } else {
                *wptr = storage;
                wptr = wptr.add(1);
                storage.pos = (*rptr).pos;
                storage.data.query.items =
                    palloc_array::<*mut QueryItem>((*(*qr).query).size as Size);
                *storage.data.query.items.add(0) = (*rptr).data.map.item;
                storage.data.query.nitem = 1;
            }

            rptr = rptr.add(1);
        }

        *wptr = storage;
        wptr = wptr.add(1);

        /* the ptrdiff_t is converted to int */
        *doclen = wptr.offset_from(doc) as c_int;
        return doc;
    }

    pfree(doc as *mut c_void);
    null_mut()
}

unsafe fn calc_rank_cd(
    arrdata: *const float4,
    txt: TSVector,
    query: TSQuery,
    method: c_int,
) -> float4 {
    pg_func!(calc_rank_cd);
    let doc: *mut DocRepresentation;
    let len: c_int;
    let mut i: c_int;
    let mut doclen: c_int = 0;
    /* uninitialized in the C; MemSet() zeroes it below */
    let mut ext: CoverExt = CoverExt {
        pos: 0,
        p: 0,
        q: 0,
        begin: null_mut(),
        end: null_mut(),
    };
    let mut Wdoc: f64 = 0.0;
    /* uninitialized in the C; every element is set below */
    let mut invws: [f64; NUM_WEIGHTS as usize] = [0.0; NUM_WEIGHTS as usize];
    let mut SumDist: f64 = 0.0;
    let mut PrevExtPos: f64 = 0.0;
    let mut NExtent: c_int = 0;
    /* uninitialized in the C; both fields are set below */
    let mut qr: QueryRepresentation = QueryRepresentation {
        query: null_mut(),
        operandData: null_mut(),
    };

    i = 0;
    while i < NUM_WEIGHTS {
        /*
         * The float4 or float is converted to double.  The int 0 is
         * converted to float for the comparison.
         */
        *invws.as_mut_ptr().offset(i as isize) = (if *arrdata.offset(i as isize) >= 0.0 {
            *arrdata.offset(i as isize)
        } else {
            *default_weights.as_ptr().offset(i as isize)
        }) as f64;
        if *invws.as_ptr().offset(i as isize) > 1.0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("weight out of range")
            );
        }
        *invws.as_mut_ptr().offset(i as isize) = 1.0 / *invws.as_ptr().offset(i as isize);
        i += 1;
    }

    qr.query = query;
    /* the int32 size is converted to Size by the call */
    qr.operandData = palloc0_array::<QueryRepresentationOperand>((*query).size as Size);

    doc = get_docrep(txt, &raw mut qr, &raw mut doclen);
    if doc.is_null() {
        pfree(qr.operandData as *mut c_void);
        return 0.0;
    }

    MemSet(&raw mut ext, 0, size_of::<CoverExt>());
    while Cover(doc, doclen, &raw mut qr, &raw mut ext) {
        let Cpos: f64;
        let mut InvSum: f64 = 0.0;
        let CurExtPos: f64;
        let mut nNoise: c_int;
        let mut ptr: *mut DocRepresentation = ext.begin;

        /* double Cpos = 0.0; the value is never read */

        while ptr <= ext.end {
            /* WEP_GETWEIGHT() is 0 to 3: a uint16 shifted right by 14 */
            InvSum += *invws.as_ptr().offset(WEP_GETWEIGHT((*ptr).pos) as isize);
            ptr = ptr.add(1);
        }

        /* the ptrdiff_t + 1 is converted to double */
        Cpos = (ext.end.offset_from(ext.begin) + 1) as f64 / InvSum;

        /*
         * if doc are big enough then ext.q may be equal to ext.p due to limit
         * of positional information. In this case we approximate number of
         * noise word as half cover's length
         */
        /* int - ptrdiff_t is computed in ptrdiff_t, then converted to int */
        nNoise = ((ext.q.wrapping_sub(ext.p)) as isize - ext.end.offset_from(ext.begin)) as c_int;
        if nNoise < 0 {
            nNoise = (ext.end.offset_from(ext.begin) / 2) as c_int;
        }
        Wdoc += Cpos / (1i32.wrapping_add(nNoise)) as f64;

        CurExtPos = (ext.q.wrapping_add(ext.p)) as f64 / 2.0;
        if NExtent > 0 && CurExtPos > PrevExtPos
        /* prevent division by
         * zero in a case of
         * multiple lexize */
        {
            SumDist += 1.0 / (CurExtPos - PrevExtPos);
        }

        PrevExtPos = CurExtPos;
        NExtent += 1;
    }

    if (method & RANK_NORM_LOGLENGTH) != 0 && (*txt).size > 0 {
        Wdoc /= log(cnt_length(txt).wrapping_add(1) as f64);
    }

    if (method & RANK_NORM_LENGTH) != 0 {
        len = cnt_length(txt);
        if len > 0 {
            Wdoc /= len as f64;
        }
    }

    if (method & RANK_NORM_EXTDIST) != 0 && NExtent > 0 && SumDist > 0.0 {
        Wdoc /= NExtent as f64 / SumDist;
    }

    if (method & RANK_NORM_UNIQ) != 0 && (*txt).size > 0 {
        Wdoc /= (*txt).size as f64;
    }

    if (method & RANK_NORM_LOGUNIQ) != 0 && (*txt).size > 0 {
        Wdoc /= log((*txt).size.wrapping_add(1) as f64) / log(2.0);
    }

    /* Wdoc + 1: the int is converted to double */
    if (method & RANK_NORM_RDIVRPLUS1) != 0 {
        Wdoc /= Wdoc + 1.0;
    }

    pfree(doc as *mut c_void);

    pfree(qr.operandData as *mut c_void);

    Wdoc as float4
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ts_rankcd_wttf(fcinfo: FunctionCallInfo) -> Datum {
    let win: *mut ArrayType = PG_DETOAST_DATUM(PG_GETARG_DATUM(fcinfo, 0)) as *mut ArrayType;
    let txt: TSVector = PG_GETARG_TSVECTOR(fcinfo, 1);
    let query: TSQuery = PG_GETARG_TSQUERY(fcinfo, 2);
    let method: c_int = PG_GETARG_INT32(fcinfo, 3);
    /* uninitialized in the C; getWeights() fills it */
    let mut weights: [c_float; NUM_WEIGHTS as usize] = [0.0; NUM_WEIGHTS as usize];
    let res: c_float;

    getWeights(win, weights.as_mut_ptr());
    res = calc_rank_cd(weights.as_ptr(), txt, query, method);

    PG_FREE_IF_COPY(fcinfo, win, 0);
    PG_FREE_IF_COPY(fcinfo, txt, 1);
    PG_FREE_IF_COPY(fcinfo, query, 2);
    Float4GetDatum(res)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ts_rankcd_wtt(fcinfo: FunctionCallInfo) -> Datum {
    let win: *mut ArrayType = PG_DETOAST_DATUM(PG_GETARG_DATUM(fcinfo, 0)) as *mut ArrayType;
    let txt: TSVector = PG_GETARG_TSVECTOR(fcinfo, 1);
    let query: TSQuery = PG_GETARG_TSQUERY(fcinfo, 2);
    /* uninitialized in the C; getWeights() fills it */
    let mut weights: [c_float; NUM_WEIGHTS as usize] = [0.0; NUM_WEIGHTS as usize];
    let res: c_float;

    getWeights(win, weights.as_mut_ptr());
    res = calc_rank_cd(weights.as_ptr(), txt, query, DEF_NORM_METHOD);

    PG_FREE_IF_COPY(fcinfo, win, 0);
    PG_FREE_IF_COPY(fcinfo, txt, 1);
    PG_FREE_IF_COPY(fcinfo, query, 2);
    Float4GetDatum(res)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ts_rankcd_ttf(fcinfo: FunctionCallInfo) -> Datum {
    let txt: TSVector = PG_GETARG_TSVECTOR(fcinfo, 0);
    let query: TSQuery = PG_GETARG_TSQUERY(fcinfo, 1);
    let method: c_int = PG_GETARG_INT32(fcinfo, 2);
    let res: c_float;

    res = calc_rank_cd(default_weights.as_ptr(), txt, query, method);

    PG_FREE_IF_COPY(fcinfo, txt, 0);
    PG_FREE_IF_COPY(fcinfo, query, 1);
    Float4GetDatum(res)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ts_rankcd_tt(fcinfo: FunctionCallInfo) -> Datum {
    let txt: TSVector = PG_GETARG_TSVECTOR(fcinfo, 0);
    let query: TSQuery = PG_GETARG_TSQUERY(fcinfo, 1);
    let res: c_float;

    res = calc_rank_cd(default_weights.as_ptr(), txt, query, DEF_NORM_METHOD);

    PG_FREE_IF_COPY(fcinfo, txt, 0);
    PG_FREE_IF_COPY(fcinfo, query, 1);
    Float4GetDatum(res)
}
