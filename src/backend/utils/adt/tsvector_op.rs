/*-------------------------------------------------------------------------
 *
 * tsvector_op.rs
 *	  operations over tsvector
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 *
 *
 * IDENTIFICATION
 *	  src/backend/utils/adt/tsvector_op.rs
 *
 * Ported from tsvector_op.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uchar, c_uint, c_void};
use core::mem::{offset_of, size_of, zeroed};
use core::ptr::null_mut;

use pg_sys::libc::{INT_MAX, memcmp, memcpy, memmove, memset};
use pg_sys::*;

pg_check_decl!(tsvector_lt(_));
pg_check_decl!(tsvector_le(_));
pg_check_decl!(tsvector_eq(_));
pg_check_decl!(tsvector_ge(_));
pg_check_decl!(tsvector_gt(_));
pg_check_decl!(tsvector_ne(_));
pg_check_decl!(tsvector_cmp(_));
pg_check_decl!(tsvector_strip(_));
pg_check_decl!(tsvector_length(_));
pg_check_decl!(tsvector_setweight(_));
pg_check_decl!(tsvector_setweight_by_filter(_));
pg_check_decl!(tsvector_delete_str(_));
pg_check_decl!(tsvector_delete_arr(_));
pg_check_decl!(tsvector_unnest(_));
pg_check_decl!(tsvector_to_array(_));
pg_check_decl!(array_to_tsvector(_));
pg_check_decl!(tsvector_filter(_));
pg_check_decl!(tsvector_concat(_));
pg_check_decl!(tsCompareString(_, _, _, _, _));
pg_check_decl!(TS_execute(_, _, _, _));
pg_check_decl!(TS_execute_ternary(_, _, _, _));
pg_check_decl!(TS_execute_locations(_, _, _, _));
pg_check_decl!(tsquery_requires_match(_));
pg_check_decl!(ts_match_qv(_));
pg_check_decl!(ts_match_vq(_));
pg_check_decl!(ts_match_tt(_));
pg_check_decl!(ts_match_tq(_));
pg_check_decl!(ts_stat1(_));
pg_check_decl!(ts_stat2(_));
pg_check_decl!(tsvector_update_trigger_byid(_));
pg_check_decl!(tsvector_update_trigger_bycolumn(_));

/*
 * WordEntry is a struct of three bit-fields of a uint32 (haspos:1, len:11,
 * pos:20).  They are read and written through bindgen's accessors
 * (WordEntry::len_raw and set_len_raw, and so on), which take a pointer to
 * the struct.  Each field is narrower than an int, so where the C reads one
 * it is promoted to int: the port writes "as c_int" there.  Assigning to one
 * keeps the low bits of the value, as the setters do.
 */

#[repr(C)]
#[allow(clippy::upper_case_acronyms)] /* the C's name */
struct CHKVAL {
    arrb: *mut WordEntry,
    arre: *mut WordEntry,
    values: *mut c_char,
    operand: *mut c_char,
}

#[repr(C)]
struct StatEntry {
    ndoc: uint32, /* zero indicates that we were already here
                   * while walking through the tree */
    nentry: uint32,
    left: *mut StatEntry,
    right: *mut StatEntry,
    lenlexeme: uint32,
    lexeme: [c_char; 0],
}

/// `#define STATENTRYHDRSZ (offsetof(StatEntry, lexeme))`
///
/// A size_t, as offsetof is.
const STATENTRYHDRSZ: usize = offset_of!(StatEntry, lexeme);

#[repr(C)]
struct TSVectorStat {
    weight: int32,

    maxdepth: uint32,

    stack: *mut *mut StatEntry,
    stackpos: uint32,

    root: *mut StatEntry,
}

/*
 * The C forward-declares the static functions TS_execute_recurse,
 * TS_execute_locations_recurse, tsvector_bsearch and
 * tsvector_update_trigger here.  Rust needs no forward declarations.
 */

/*
 * Order: haspos, len, word, for all positions (pos, weight)
 */
unsafe fn silly_cmp_tsvector(a: *const TSVectorData, b: *const TSVectorData) -> c_int {
    if VARSIZE(a) < VARSIZE(b) {
        return -1;
    } else if VARSIZE(a) > VARSIZE(b) {
        return 1;
    } else if (*a).size < (*b).size {
        return -1;
    } else if (*a).size > (*b).size {
        return 1;
    } else {
        let mut aptr: *const WordEntry = ARRPTR(a);
        let mut bptr: *const WordEntry = ARRPTR(b);
        let mut i: c_int;
        let mut res: c_int;

        i = 0;
        while i < (*a).size {
            /* the bit-fields are promoted to int */
            if WordEntry::haspos_raw(aptr) as c_int != WordEntry::haspos_raw(bptr) as c_int {
                return if WordEntry::haspos_raw(aptr) as c_int
                    > WordEntry::haspos_raw(bptr) as c_int
                {
                    -1
                } else {
                    1
                };
            }
            /*
             * "else if ((res = tsCompareString(...)) != 0)": the branch above
             * returns, so the assignment is reached exactly when the C
             * evaluates it.  The int32 result is assigned to the int res.
             */
            res = tsCompareString(
                STRPTR(a).offset(WordEntry::pos_raw(aptr) as c_int as isize),
                WordEntry::len_raw(aptr) as c_int,
                STRPTR(b).offset(WordEntry::pos_raw(bptr) as c_int as isize),
                WordEntry::len_raw(bptr) as c_int,
                false,
            );
            if res != 0 {
                return res;
            } else if WordEntry::haspos_raw(aptr) != 0 {
                let mut ap: *mut WordEntryPos = POSDATAPTR(a, aptr);
                let mut bp: *mut WordEntryPos = POSDATAPTR(b, bptr);
                let mut j: c_int;

                if POSDATALEN(a, aptr) != POSDATALEN(b, bptr) {
                    return if POSDATALEN(a, aptr) > POSDATALEN(b, bptr) {
                        -1
                    } else {
                        1
                    };
                }

                j = 0;
                while j < POSDATALEN(a, aptr) {
                    if WEP_GETPOS(*ap) != WEP_GETPOS(*bp) {
                        return if WEP_GETPOS(*ap) > WEP_GETPOS(*bp) {
                            -1
                        } else {
                            1
                        };
                    } else if WEP_GETWEIGHT(*ap) != WEP_GETWEIGHT(*bp) {
                        return if WEP_GETWEIGHT(*ap) > WEP_GETWEIGHT(*bp) {
                            -1
                        } else {
                            1
                        };
                    }
                    ap = ap.add(1);
                    bp = bp.add(1);
                    j += 1;
                }
            }

            aptr = aptr.add(1);
            bptr = bptr.add(1);
            i += 1;
        }
    }

    0
}

/*
 * The C macro pastes "tsvector_" to its first argument to name the
 * function; the invocations spell the pasted name out (RULES.md, section
 * 4).  "action" is the operator applied to res and 0, and "ret" names the
 * PG_RETURN_ macro, written here as the matching XxxGetDatum.  For cmp the
 * action is "+", so the result is res + 0, an int.
 *
 * The C macro ends in "extern int no_such_variable" (keep compiler quiet -
 * no extra ;), which swallows the semicolon after an invocation.  A Rust
 * macro invocation takes that semicolon itself.
 */
macro_rules! TSVECTORCMPFUNC {
    ($name:ident, $action:tt, $ret:ident) => {
        #[unsafe(no_mangle)]
        #[allow(clippy::identity_op)]
        pub unsafe extern "C" fn $name(fcinfo: FunctionCallInfo) -> Datum {
            let a: TSVector = PG_GETARG_TSVECTOR(fcinfo, 0);
            let b: TSVector = PG_GETARG_TSVECTOR(fcinfo, 1);
            let res: c_int = silly_cmp_tsvector(a, b);
            PG_FREE_IF_COPY(fcinfo, a, 0);
            PG_FREE_IF_COPY(fcinfo, b, 1);
            $ret(res $action 0)
        }
    };
}

TSVECTORCMPFUNC!(tsvector_lt, <, BoolGetDatum);
TSVECTORCMPFUNC!(tsvector_le, <=, BoolGetDatum);
TSVECTORCMPFUNC!(tsvector_eq, ==, BoolGetDatum);
TSVECTORCMPFUNC!(tsvector_ge, >=, BoolGetDatum);
TSVECTORCMPFUNC!(tsvector_gt, >, BoolGetDatum);
TSVECTORCMPFUNC!(tsvector_ne, !=, BoolGetDatum);
TSVECTORCMPFUNC!(tsvector_cmp, +, Int32GetDatum);

#[unsafe(no_mangle)]
pub unsafe extern "C" fn tsvector_strip(fcinfo: FunctionCallInfo) -> Datum {
    let in_: TSVector = PG_GETARG_TSVECTOR(fcinfo, 0);
    let out: TSVector;
    let mut i: c_int;
    let mut len: c_int = 0;
    let arrin: *mut WordEntry = ARRPTR(in_);
    let arrout: *mut WordEntry;
    let mut cur: *mut c_char;

    /* Output can't be bigger than input, so no need for overflow checks */
    i = 0;
    while i < (*in_).size {
        len = len.wrapping_add(WordEntry::len_raw(arrin.offset(i as isize)) as c_int);
        i += 1;
    }

    /* the ints are converted to size_t, and the size_t result back to int */
    len = CALCDATASIZE((*in_).size as usize, len as usize) as c_int;
    /* the int is converted to Size by the call */
    out = palloc0(len as Size) as TSVector;
    SET_VARSIZE(out, len as Size);
    (*out).size = (*in_).size;
    arrout = ARRPTR(out);
    cur = STRPTR(out);
    i = 0;
    while i < (*in_).size {
        let arrin_i: *mut WordEntry = arrin.offset(i as isize);
        let arrout_i: *mut WordEntry = arrout.offset(i as isize);

        /* the int length is converted to size_t by the call */
        memcpy(
            cur as *mut c_void,
            STRPTR(in_).offset(WordEntry::pos_raw(arrin_i) as c_int as isize) as *const c_void,
            WordEntry::len_raw(arrin_i) as c_int as usize,
        );
        WordEntry::set_haspos_raw(arrout_i, 0);
        WordEntry::set_len_raw(arrout_i, WordEntry::len_raw(arrin_i));
        /* the ptrdiff_t is converted to the bit-field's width */
        WordEntry::set_pos_raw(arrout_i, cur.offset_from(STRPTR(out)) as uint32);
        cur = cur.offset(WordEntry::len_raw(arrout_i) as c_int as isize);
        i += 1;
    }

    PG_FREE_IF_COPY(fcinfo, in_, 0);
    PointerGetDatum(out)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn tsvector_length(fcinfo: FunctionCallInfo) -> Datum {
    let in_: TSVector = PG_GETARG_TSVECTOR(fcinfo, 0);
    let ret: int32 = (*in_).size;

    PG_FREE_IF_COPY(fcinfo, in_, 0);
    Int32GetDatum(ret)
}

unsafe fn parse_weight(cw: c_char) -> c_int {
    pg_func!(parse_weight);
    let w: c_int;

    /* each case compares the char with an ASCII character constant */
    match cw as c_uchar {
        b'A' | b'a' => {
            w = 3;
        }
        b'B' | b'b' => {
            w = 2;
        }
        b'C' | b'c' => {
            w = 1;
        }
        b'D' | b'd' => {
            w = 0;
        }
        _ => {
            /* Avoid printing non-ASCII bytes, else we have encoding issues */
            /* the char is promoted to int for both comparisons */
            if cw as c_int >= b' ' as c_int && (cw as c_int) < 0x7f {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    /* the char is promoted to int */
                    errmsg!("unrecognized weight: \"%c\"", cw as c_int)
                );
            } else {
                /* use \ooo format, like charout() */
                /*
                 * The unsigned char is promoted to a non-negative int, which
                 * %o reads as an unsigned int with the same value.
                 */
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!("unrecognized weight: \"\\%03o\"", cw as c_uchar as c_uint)
                );
            }
        }
    }
    w
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn tsvector_setweight(fcinfo: FunctionCallInfo) -> Datum {
    let in_: TSVector = PG_GETARG_TSVECTOR(fcinfo, 0);
    let cw: c_char = PG_GETARG_CHAR(fcinfo, 1);
    let out: TSVector;
    let mut i: c_int;
    let mut j: c_int;
    let mut entry: *mut WordEntry;
    let mut p: *mut WordEntryPos;
    let w: c_int = parse_weight(cw);

    out = palloc(VARSIZE(in_)) as TSVector;
    memcpy(out as *mut c_void, in_ as *const c_void, VARSIZE(in_));
    entry = ARRPTR(out);
    i = (*out).size;
    /* while (i--): i is not read after the loop */
    while i != 0 {
        i -= 1;
        j = POSDATALEN(out, entry);
        if j != 0 {
            p = POSDATAPTR(out, entry);
            /* while (j--): j is not read after the loop */
            while j != 0 {
                j -= 1;
                WEP_SETWEIGHT(p, w);
                p = p.add(1);
            }
        }
        entry = entry.add(1);
    }

    PG_FREE_IF_COPY(fcinfo, in_, 0);
    PointerGetDatum(out)
}

/*
 * setweight(tsin tsvector, char_weight "char", lexemes "text"[])
 *
 * Assign weight w to elements of tsin that are listed in lexemes.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tsvector_setweight_by_filter(fcinfo: FunctionCallInfo) -> Datum {
    let tsin: TSVector = PG_GETARG_TSVECTOR(fcinfo, 0);
    let char_weight: c_char = PG_GETARG_CHAR(fcinfo, 1);
    let lexemes: *mut ArrayType = PG_GETARG_ARRAYTYPE_P(fcinfo, 2);

    let tsout: TSVector;
    let mut i: c_int;
    let mut j: c_int;
    let mut nlexemes: c_int = 0;
    let weight: c_int;
    let entry: *mut WordEntry;
    let mut dlexemes: *mut Datum = null_mut();
    let mut nulls: *mut bool = null_mut();

    weight = parse_weight(char_weight);

    tsout = palloc(VARSIZE(tsin)) as TSVector;
    memcpy(tsout as *mut c_void, tsin as *const c_void, VARSIZE(tsin));
    entry = ARRPTR(tsout);

    /* TEXTOID is converted to Oid by the call */
    deconstruct_array_builtin(
        lexemes,
        TEXTOID as Oid,
        &raw mut dlexemes,
        &raw mut nulls,
        &raw mut nlexemes,
    );

    /*
     * Assuming that lexemes array is significantly shorter than tsvector we
     * can iterate through lexemes performing binary search of each lexeme
     * from lexemes in tsvector.
     */
    i = 0;
    while i < nlexemes {
        let lex: *mut c_char;
        let lex_len: c_int;
        let lex_pos: c_int;

        /* Ignore null array elements, they surely don't match */
        if *nulls.offset(i as isize) {
            i += 1;
            continue;
        }

        lex = VARDATA(DatumGetPointer(*dlexemes.offset(i as isize)));
        /* Size - int is computed in size_t and converted to int */
        lex_len = VARSIZE(DatumGetPointer(*dlexemes.offset(i as isize)))
            .wrapping_sub(VARHDRSZ as usize) as c_int;
        lex_pos = tsvector_bsearch(tsout, lex, lex_len);

        /*
         * "if (lex_pos >= 0 && (j = POSDATALEN(...)) != 0)": the assignment
         * is made only when lex_pos >= 0, as the && evaluates it.
         */
        if lex_pos >= 0 {
            j = POSDATALEN(tsout, entry.offset(lex_pos as isize));
            if j != 0 {
                let mut p: *mut WordEntryPos = POSDATAPTR(tsout, entry.offset(lex_pos as isize));

                /* while (j--): j is not read after the loop */
                while j != 0 {
                    j -= 1;
                    WEP_SETWEIGHT(p, weight);
                    p = p.add(1);
                }
            }
        }
        i += 1;
    }

    PG_FREE_IF_COPY(fcinfo, tsin, 0);
    PG_FREE_IF_COPY(fcinfo, lexemes, 2);

    PointerGetDatum(tsout)
}

/*
 * #define compareEntry(pa, a, pb, b) \
 *	tsCompareString((pa) + (a)->pos, (a)->len,	\
 *					(pb) + (b)->pos, (b)->len,	\
 *					false)
 *
 * The bit-fields are promoted to int; the result is tsCompareString's
 * int32.
 */
unsafe fn compareEntry(
    pa: *mut c_char,
    a: *const WordEntry,
    pb: *mut c_char,
    b: *const WordEntry,
) -> int32 {
    tsCompareString(
        pa.offset(WordEntry::pos_raw(a) as c_int as isize),
        WordEntry::len_raw(a) as c_int,
        pb.offset(WordEntry::pos_raw(b) as c_int as isize),
        WordEntry::len_raw(b) as c_int,
        false,
    )
}

/*
 * Add positions from src to dest after offsetting them by maxpos.
 * Return the number added (might be less than expected due to overflow)
 */
unsafe fn add_pos(
    src: TSVector,
    srcptr: *mut WordEntry,
    dest: TSVector,
    destptr: *mut WordEntry,
    maxpos: int32,
) -> int32 {
    let clen: *mut uint16 = &raw mut (*_POSVECPTR(dest, destptr)).npos;
    let mut i: c_int;
    /* the int is converted to uint16 */
    let slen: uint16 = POSDATALEN(src, srcptr) as uint16;
    let startlen: uint16;
    let spos: *mut WordEntryPos = POSDATAPTR(src, srcptr);
    let dpos: *mut WordEntryPos = POSDATAPTR(dest, destptr);

    if WordEntry::haspos_raw(destptr) == 0 {
        *clen = 0;
    }

    startlen = *clen;
    /*
     * for (i = 0; i < slen && *clen < MAXNUMPOS &&
     *      (*clen == 0 || WEP_GETPOS(dpos[*clen - 1]) != MAXENTRYPOS - 1);
     *      i++)
     *
     * The uint16 values are promoted to int in each comparison and in
     * *clen - 1.
     */
    i = 0;
    while i < slen as c_int
        && (*clen as c_int) < MAXNUMPOS
        && (*clen as c_int == 0
            || WEP_GETPOS(*dpos.offset((*clen as c_int - 1) as isize)) != MAXENTRYPOS - 1)
    {
        WEP_SETWEIGHT(
            dpos.offset(*clen as c_int as isize),
            WEP_GETWEIGHT(*spos.offset(i as isize)),
        );
        /* the int sum of the position and the int32 maxpos */
        WEP_SETPOS(
            dpos.offset(*clen as c_int as isize),
            LIMITPOS(WEP_GETPOS(*spos.offset(i as isize)).wrapping_add(maxpos)),
        );
        *clen = (*clen).wrapping_add(1);
        i += 1;
    }

    if *clen != startlen {
        WordEntry::set_haspos_raw(destptr, 1);
    }
    /* both uint16 are promoted to int; the int is the int32 result */
    *clen as c_int - startlen as c_int
}

/*
 * Perform binary search of given lexeme in TSVector.
 * Returns lexeme position in TSVector's entry array or -1 if lexeme wasn't
 * found.
 */
unsafe fn tsvector_bsearch(
    tsv: *const TSVectorData,
    lexeme: *mut c_char,
    lexeme_len: c_int,
) -> c_int {
    let arrin: *const WordEntry = ARRPTR(tsv);
    let mut StopLow: c_int = 0;
    let mut StopHigh: c_int = (*tsv).size;
    let mut StopMiddle: c_int;
    let mut cmp: c_int;

    while StopLow < StopHigh {
        StopMiddle = (StopLow + StopHigh) / 2;

        /* the bit-fields are promoted to int; the int32 result is an int */
        cmp = tsCompareString(
            lexeme,
            lexeme_len,
            STRPTR(tsv)
                .offset(WordEntry::pos_raw(arrin.offset(StopMiddle as isize)) as c_int as isize),
            WordEntry::len_raw(arrin.offset(StopMiddle as isize)) as c_int,
            false,
        );

        if cmp < 0 {
            StopHigh = StopMiddle;
        } else if cmp > 0 {
            StopLow = StopMiddle + 1;
        } else {
            /* found it */
            return StopMiddle;
        }
    }

    -1
}

/*
 * qsort comparator functions
 *
 * Static in the C, but passed to qsort and qunique as C function pointers,
 * so they have the C ABI.
 */

unsafe extern "C" fn compare_int(va: *const c_void, vb: *const c_void) -> c_int {
    let a: c_int = *(va as *const c_int);
    let b: c_int = *(vb as *const c_int);

    pg_cmp_s32(a, b)
}

unsafe extern "C" fn compare_text_lexemes(va: *const c_void, vb: *const c_void) -> c_int {
    let a: Datum = *(va as *const Datum);
    let b: Datum = *(vb as *const Datum);
    let alex: *mut c_char = VARDATA_ANY(DatumGetPointer(a));
    /* the Size is converted to int */
    let alex_len: c_int = VARSIZE_ANY_EXHDR(DatumGetPointer(a)) as c_int;
    let blex: *mut c_char = VARDATA_ANY(DatumGetPointer(b));
    let blex_len: c_int = VARSIZE_ANY_EXHDR(DatumGetPointer(b)) as c_int;

    tsCompareString(alex, alex_len, blex, blex_len, false)
}

/*
 * Internal routine to delete lexemes from TSVector by array of offsets.
 *
 * int *indices_to_delete -- array of lexeme offsets to delete (modified here!)
 * int indices_count -- size of that array
 *
 * Returns new TSVector without given lexemes along with their positions
 * and weights.
 */
unsafe fn tsvector_delete_by_indices(
    tsv: TSVector,
    indices_to_delete: *mut c_int,
    mut indices_count: c_int,
) -> TSVector {
    pg_func!(tsvector_delete_by_indices);
    let tsout: TSVector;
    let arrin: *mut WordEntry = ARRPTR(tsv);
    let arrout: *mut WordEntry;
    let data: *mut c_char = STRPTR(tsv);
    let dataout: *mut c_char;
    let mut i: c_int; /* index in arrin */
    let mut j: c_int; /* index in arrout */
    let mut k: c_int; /* index in indices_to_delete */
    let mut curoff: c_int; /* index in dataout area */

    /*
     * Sort the filter array to simplify membership checks below.  Also, get
     * rid of any duplicate entries, so that we can assume that indices_count
     * is exactly equal to the number of lexemes that will be removed.
     */
    if indices_count > 1 {
        /* the int count is converted to size_t by the call */
        qsort(
            indices_to_delete,
            indices_count as usize,
            size_of::<c_int>(),
            compare_int,
        );
        /* the size_t result is converted to int */
        indices_count = qunique(
            indices_to_delete,
            indices_count as usize,
            size_of::<c_int>(),
            compare_int,
        ) as c_int;
    }

    /*
     * Here we overestimate tsout size, since we don't know how much space is
     * used by the deleted lexeme(s).  We will set exact size below.
     *
     * Counterintuitively, the output could be larger than the input: we emit
     * lexeme data in an order possibly different from what is in the input,
     * and hence it could require different/more padding before position data.
     * As in tsvector_concat(), allow for one pad byte per output entry.
     *
     * Since the MAXSTRPOS limit constrains the input to be considerably less
     * than MaxAllocSize, we don't need to worry about integer overflow here,
     * nor in the data-copying steps below.  We do need to enforce that the
     * result meets the MAXSTRPOS limit, but we check that once at the end.
     */
    /* Size + int32 - int: the ints are converted to size_t */
    tsout = palloc0(
        VARSIZE(tsv)
            .wrapping_add((*tsv).size as usize)
            .wrapping_sub(indices_count as usize),
    ) as TSVector;

    /* This count must be correct because STRPTR(tsout) relies on it. */
    (*tsout).size = (*tsv).size.wrapping_sub(indices_count);

    /*
     * Copy tsv to tsout, skipping lexemes listed in indices_to_delete.
     */
    arrout = ARRPTR(tsout);
    dataout = STRPTR(tsout);
    curoff = 0;
    k = 0;
    j = k;
    i = j;
    while i < (*tsv).size {
        let arrin_i: *mut WordEntry = arrin.offset(i as isize);

        /*
         * If current i is present in indices_to_delete, skip this lexeme.
         * Since indices_to_delete is already sorted, we only need to check
         * the current (k'th) entry.
         */
        if k < indices_count && i == *indices_to_delete.offset(k as isize) {
            k += 1;
            i += 1;
            continue;
        }

        let arrout_j: *mut WordEntry = arrout.offset(j as isize);

        /* Copy lexeme and its positions and weights */
        memcpy(
            dataout.offset(curoff as isize) as *mut c_void,
            data.offset(WordEntry::pos_raw(arrin_i) as c_int as isize) as *const c_void,
            WordEntry::len_raw(arrin_i) as c_int as usize,
        );
        WordEntry::set_haspos_raw(arrout_j, WordEntry::haspos_raw(arrin_i));
        WordEntry::set_len_raw(arrout_j, WordEntry::len_raw(arrin_i));
        /* the int is converted to the bit-field's width */
        WordEntry::set_pos_raw(arrout_j, curoff as uint32);
        curoff = curoff.wrapping_add(WordEntry::len_raw(arrin_i) as c_int);
        if WordEntry::haspos_raw(arrin_i) != 0 {
            /* int * size_t + size_t is computed in size_t, then converted */
            let len: c_int = (POSDATALEN(tsv, arrin_i) as usize)
                .wrapping_mul(size_of::<WordEntryPos>())
                .wrapping_add(size_of::<uint16>()) as c_int;

            /* the int is converted to uintptr_t and the result back */
            curoff = SHORTALIGN(curoff as usize) as c_int;
            /* the int sum of the bit-fields is converted to uintptr_t */
            memcpy(
                dataout.offset(curoff as isize) as *mut c_void,
                STRPTR(tsv).add(SHORTALIGN(
                    ((WordEntry::pos_raw(arrin_i) as c_int)
                        + (WordEntry::len_raw(arrin_i) as c_int)) as usize,
                )) as *const c_void,
                len as usize,
            );
            curoff = curoff.wrapping_add(len);
        }

        j += 1;
        i += 1;
    }

    /*
     * k should now be exactly equal to indices_count. If it isn't then the
     * caller provided us with indices outside of [0, tsv->size) range and
     * estimation of tsout's size is wrong.
     */
    Assert!(k == indices_count);

    /*
     * Instead of checking each offset individually, we check for overflow of
     * pos fields once at the end.
     */
    if curoff > MAXSTRPOS {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
            errmsg!(
                "string is too long for tsvector (%zu bytes, max %zu bytes)",
                curoff as usize,
                MAXSTRPOS as usize
            )
        );
    }

    /* the ints are converted to size_t */
    SET_VARSIZE(tsout, CALCDATASIZE((*tsout).size as usize, curoff as usize));
    tsout
}

/*
 * Delete given lexeme from tsvector.
 * Implementation of user-level ts_delete(tsvector, text).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tsvector_delete_str(fcinfo: FunctionCallInfo) -> Datum {
    let tsin: TSVector = PG_GETARG_TSVECTOR(fcinfo, 0);
    let tsout: TSVector;
    let tlexeme: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let lexeme: *mut c_char = VARDATA_ANY(tlexeme);
    /* the Size is converted to int */
    let lexeme_len: c_int = VARSIZE_ANY_EXHDR(tlexeme) as c_int;
    let mut skip_index: c_int;

    skip_index = tsvector_bsearch(tsin, lexeme, lexeme_len);
    if skip_index == -1 {
        return PointerGetDatum(tsin);
    }

    tsout = tsvector_delete_by_indices(tsin, &raw mut skip_index, 1);

    PG_FREE_IF_COPY(fcinfo, tsin, 0);
    PG_FREE_IF_COPY(fcinfo, tlexeme, 1);
    PointerGetDatum(tsout)
}

/*
 * Delete given array of lexemes from tsvector.
 * Implementation of user-level ts_delete(tsvector, text[]).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tsvector_delete_arr(fcinfo: FunctionCallInfo) -> Datum {
    let tsin: TSVector = PG_GETARG_TSVECTOR(fcinfo, 0);
    let tsout: TSVector;
    let lexemes: *mut ArrayType = PG_GETARG_ARRAYTYPE_P(fcinfo, 1);
    let mut i: c_int;
    let mut nlex: c_int = 0;
    let mut skip_count: c_int;
    let skip_indices: *mut c_int;
    let mut dlexemes: *mut Datum = null_mut();
    let mut nulls: *mut bool = null_mut();

    /* TEXTOID is converted to Oid by the call */
    deconstruct_array_builtin(
        lexemes,
        TEXTOID as Oid,
        &raw mut dlexemes,
        &raw mut nulls,
        &raw mut nlex,
    );

    /*
     * In typical use case array of lexemes to delete is relatively small. So
     * here we optimize things for that scenario: iterate through lexarr
     * performing binary search of each lexeme from lexarr in tsvector.
     */
    /* int * size_t is computed in size_t */
    skip_indices = palloc0((nlex as usize).wrapping_mul(size_of::<c_int>())) as *mut c_int;
    skip_count = 0;
    i = skip_count;
    while i < nlex {
        let lex: *mut c_char;
        let lex_len: c_int;
        let lex_pos: c_int;

        /* Ignore null array elements, they surely don't match */
        if *nulls.offset(i as isize) {
            i += 1;
            continue;
        }

        lex = VARDATA(DatumGetPointer(*dlexemes.offset(i as isize)));
        /* Size - int is computed in size_t and converted to int */
        lex_len = VARSIZE(DatumGetPointer(*dlexemes.offset(i as isize)))
            .wrapping_sub(VARHDRSZ as usize) as c_int;
        lex_pos = tsvector_bsearch(tsin, lex, lex_len);

        if lex_pos >= 0 {
            *skip_indices.offset(skip_count as isize) = lex_pos;
            skip_count += 1;
        }
        i += 1;
    }

    tsout = tsvector_delete_by_indices(tsin, skip_indices, skip_count);

    pfree(skip_indices as *mut c_void);
    PG_FREE_IF_COPY(fcinfo, tsin, 0);
    PG_FREE_IF_COPY(fcinfo, lexemes, 1);

    PointerGetDatum(tsout)
}

/*
 * Expand tsvector as table with following columns:
 *	   lexeme: lexeme text
 *	   positions: integer array of lexeme positions
 *	   weights: char array of weights corresponding to positions
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tsvector_unnest(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(tsvector_unnest);
    let mut funcctx: *mut FuncCallContext;
    let tsin: TSVector;

    if SRF_IS_FIRSTCALL(fcinfo) {
        let oldcontext: MemoryContext;
        let mut tupdesc: TupleDesc;

        funcctx = SRF_FIRSTCALL_INIT(fcinfo);
        oldcontext = MemoryContextSwitchTo((*funcctx).multi_call_memory_ctx);

        /* each type OID is converted to Oid, the parameter's type */
        tupdesc = CreateTemplateTupleDesc(3);
        TupleDescInitEntry(
            tupdesc,
            1 as AttrNumber,
            c"lexeme".as_ptr(),
            TEXTOID as Oid,
            -1,
            0,
        );
        TupleDescInitEntry(
            tupdesc,
            2 as AttrNumber,
            c"positions".as_ptr(),
            INT2ARRAYOID as Oid,
            -1,
            0,
        );
        TupleDescInitEntry(
            tupdesc,
            3 as AttrNumber,
            c"weights".as_ptr(),
            TEXTARRAYOID as Oid,
            -1,
            0,
        );
        if get_call_result_type(fcinfo, null_mut(), &raw mut tupdesc) != TYPEFUNC_COMPOSITE {
            elog!(ERROR, "return type must be a row type");
        }
        TupleDescFinalize(tupdesc);
        (*funcctx).tuple_desc = tupdesc;

        (*funcctx).user_fctx = PG_GETARG_TSVECTOR_COPY(fcinfo, 0) as *mut c_void;

        MemoryContextSwitchTo(oldcontext);
    }

    funcctx = SRF_PERCALL_SETUP(fcinfo);
    tsin = (*funcctx).user_fctx as TSVector;

    /* the int32 is converted to uint64 for the comparison */
    if (*funcctx).call_cntr < (*tsin).size as uint64 {
        let arrin: *mut WordEntry = ARRPTR(tsin);
        let data: *mut c_char = STRPTR(tsin);
        let tuple: HeapTuple;
        let mut j: c_int;
        /* the uint64 is converted to int */
        let i: c_int = (*funcctx).call_cntr as c_int;
        let mut nulls: [bool; 3] = [false, false, false];
        /* uninitialized in the C; elements 1 and 2 are set or null */
        let mut values: [Datum; 3] = [0; 3];
        let arrin_i: *mut WordEntry = arrin.offset(i as isize);

        values[0] = PointerGetDatum(cstring_to_text_with_len(
            data.offset(WordEntry::pos_raw(arrin_i) as c_int as isize),
            WordEntry::len_raw(arrin_i) as c_int,
        ));

        if WordEntry::haspos_raw(arrin_i) != 0 {
            let posv: *mut WordEntryPosVector;
            let positions: *mut Datum;
            let weights: *mut Datum;
            let mut weight: c_char;

            /*
             * Internally tsvector stores position and weight in the same
             * uint16 (2 bits for weight, 14 for position). Here we extract
             * that in two separate arrays.
             */
            posv = _POSVECPTR(tsin, arrin_i);
            let posv_pos: *mut WordEntryPos = (&raw mut (*posv).pos).cast::<WordEntryPos>();
            /* the uint16 is promoted to int, then converted to size_t */
            positions = palloc(((*posv).npos as c_int as usize).wrapping_mul(size_of::<Datum>()))
                as *mut Datum;
            weights = palloc(((*posv).npos as c_int as usize).wrapping_mul(size_of::<Datum>()))
                as *mut Datum;
            j = 0;
            while j < (*posv).npos as c_int {
                /* the int is converted to int16 by the call */
                *positions.offset(j as isize) =
                    Int16GetDatum(WEP_GETPOS(*posv_pos.offset(j as isize)) as int16);
                /* 'D' is an int; the int difference is converted to char */
                weight = (b'D' as c_int - WEP_GETWEIGHT(*posv_pos.offset(j as isize))) as c_char;
                *weights.offset(j as isize) =
                    PointerGetDatum(cstring_to_text_with_len(&raw const weight, 1));
                j += 1;
            }

            /* the uint16 count is promoted to int; INT2OID to Oid */
            values[1] = PointerGetDatum(construct_array_builtin(
                positions,
                (*posv).npos as c_int,
                INT2OID as Oid,
            ));
            values[2] = PointerGetDatum(construct_array_builtin(
                weights,
                (*posv).npos as c_int,
                TEXTOID as Oid,
            ));
        } else {
            nulls[2] = true;
            nulls[1] = nulls[2];
        }

        tuple = heap_form_tuple((*funcctx).tuple_desc, values.as_ptr(), nulls.as_ptr());
        SRF_RETURN_NEXT!(fcinfo, funcctx, HeapTupleGetDatum(tuple));
    } else {
        SRF_RETURN_DONE!(fcinfo, funcctx);
    }
}

/*
 * Convert tsvector to array of lexemes.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tsvector_to_array(fcinfo: FunctionCallInfo) -> Datum {
    let tsin: TSVector = PG_GETARG_TSVECTOR(fcinfo, 0);
    let arrin: *mut WordEntry = ARRPTR(tsin);
    let elements: *mut Datum;
    let mut i: c_int;
    let array: *mut ArrayType;

    /* the int32 count is converted to Size */
    elements = palloc_array::<Datum>((*tsin).size as Size);

    i = 0;
    while i < (*tsin).size {
        let arrin_i: *mut WordEntry = arrin.offset(i as isize);

        *elements.offset(i as isize) = PointerGetDatum(cstring_to_text_with_len(
            STRPTR(tsin).offset(WordEntry::pos_raw(arrin_i) as c_int as isize),
            WordEntry::len_raw(arrin_i) as c_int,
        ));
        i += 1;
    }

    /* TEXTOID is converted to Oid by the call */
    array = construct_array_builtin(elements, (*tsin).size, TEXTOID as Oid);

    pfree(elements as *mut c_void);
    PG_FREE_IF_COPY(fcinfo, tsin, 0);
    PointerGetDatum(array)
}

/*
 * Build tsvector from array of lexemes.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn array_to_tsvector(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(array_to_tsvector);
    let v: *mut ArrayType = PG_GETARG_ARRAYTYPE_P(fcinfo, 0);
    let tsout: TSVector;
    let mut dlexemes: *mut Datum = null_mut();
    let arrout: *mut WordEntry;
    let mut nulls: *mut bool = null_mut();
    let mut nitems: c_int = 0;
    let mut i: c_int;
    let tslen: c_int;
    let mut datalen: c_int = 0;
    let mut cur: *mut c_char;

    /* TEXTOID is converted to Oid by the call */
    deconstruct_array_builtin(
        v,
        TEXTOID as Oid,
        &raw mut dlexemes,
        &raw mut nulls,
        &raw mut nitems,
    );

    /*
     * Reject nulls and zero-length or over-length strings (maybe we should
     * just ignore them, instead?)
     */
    i = 0;
    while i < nitems {
        let toklen: c_int;

        if *nulls.offset(i as isize) {
            ereport!(
                ERROR,
                errcode(ERRCODE_NULL_VALUE_NOT_ALLOWED),
                errmsg!("lexeme array may not contain nulls")
            );
        }

        /* Size - int is computed in size_t and converted to int */
        toklen = VARSIZE(DatumGetPointer(*dlexemes.offset(i as isize)))
            .wrapping_sub(VARHDRSZ as usize) as c_int;
        if toklen == 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_ZERO_LENGTH_CHARACTER_STRING),
                errmsg!("lexeme array may not contain empty strings")
            );
        }
        if toklen > MAXSTRLEN {
            ereport!(
                ERROR,
                errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
                errmsg!(
                    "word is too long (%d bytes, max %d bytes)",
                    toklen,
                    MAXSTRLEN
                )
            );
        }
        i += 1;
    }

    /* Sort and de-dup, because this is required for a valid tsvector. */
    if nitems > 1 {
        /* the int count is converted to size_t by the call */
        qsort(
            dlexemes,
            nitems as usize,
            size_of::<Datum>(),
            compare_text_lexemes,
        );
        /* the size_t result is converted to int */
        nitems = qunique(
            dlexemes,
            nitems as usize,
            size_of::<Datum>(),
            compare_text_lexemes,
        ) as c_int;
    }

    /* Calculate space needed for surviving lexemes. */
    i = 0;
    while i < nitems {
        /* int += Size - int is computed in size_t and converted back */
        datalen = (datalen as usize).wrapping_add(
            VARSIZE(DatumGetPointer(*dlexemes.offset(i as isize))).wrapping_sub(VARHDRSZ as usize),
        ) as c_int;
        i += 1;
    }
    if datalen > MAXSTRPOS {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
            errmsg!(
                "string is too long for tsvector (%zu bytes, max %zu bytes)",
                datalen as usize,
                MAXSTRPOS as usize
            )
        );
    }
    /* the ints are converted to size_t, and the size_t result back to int */
    tslen = CALCDATASIZE(nitems as usize, datalen as usize) as c_int;

    /* Allocate and fill tsvector. */
    /* the int is converted to Size by the call */
    tsout = palloc0(tslen as Size) as TSVector;
    SET_VARSIZE(tsout, tslen as Size);
    (*tsout).size = nitems;

    arrout = ARRPTR(tsout);
    cur = STRPTR(tsout);
    i = 0;
    while i < nitems {
        let lex: *mut c_char = VARDATA(DatumGetPointer(*dlexemes.offset(i as isize)));
        /* Size - int is computed in size_t and converted to int */
        let lex_len: c_int = VARSIZE(DatumGetPointer(*dlexemes.offset(i as isize)))
            .wrapping_sub(VARHDRSZ as usize) as c_int;
        let arrout_i: *mut WordEntry = arrout.offset(i as isize);

        /* the int length is converted to size_t by the call */
        memcpy(cur as *mut c_void, lex as *const c_void, lex_len as usize);
        WordEntry::set_haspos_raw(arrout_i, 0);
        /* each value is converted to the bit-field's width on assignment */
        WordEntry::set_len_raw(arrout_i, lex_len as uint32);
        WordEntry::set_pos_raw(arrout_i, cur.offset_from(STRPTR(tsout)) as uint32);
        cur = cur.offset(lex_len as isize);
        i += 1;
    }

    PG_FREE_IF_COPY(fcinfo, v, 0);
    PointerGetDatum(tsout)
}

/*
 * ts_filter(): keep only lexemes with given weights in tsvector.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tsvector_filter(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(tsvector_filter);
    let tsin: TSVector = PG_GETARG_TSVECTOR(fcinfo, 0);
    let tsout: TSVector;
    let weights: *mut ArrayType = PG_GETARG_ARRAYTYPE_P(fcinfo, 1);
    let arrin: *mut WordEntry = ARRPTR(tsin);
    let arrout: *mut WordEntry;
    let datain: *mut c_char = STRPTR(tsin);
    let dataout: *mut c_char;
    let mut dweights: *mut Datum = null_mut();
    let mut nulls: *mut bool = null_mut();
    let mut nweights: c_int = 0;
    let mut i: c_int;
    let mut j: c_int;
    let mut cur_pos: c_int = 0;
    let mut mask: c_char = 0;

    /* CHAROID is converted to Oid by the call */
    deconstruct_array_builtin(
        weights,
        CHAROID as Oid,
        &raw mut dweights,
        &raw mut nulls,
        &raw mut nweights,
    );

    i = 0;
    while i < nweights {
        let char_weight: c_char;

        if *nulls.offset(i as isize) {
            ereport!(
                ERROR,
                errcode(ERRCODE_NULL_VALUE_NOT_ALLOWED),
                errmsg!("weight array may not contain nulls")
            );
        }

        char_weight = DatumGetChar(*dweights.offset(i as isize));
        /* char |= int is computed in int and converted back to char */
        mask = (mask as c_int | (1 << parse_weight(char_weight))) as c_char;
        i += 1;
    }

    /*
     * The output tsvector might be smaller than the input, but it can't be
     * bigger, so VARSIZE(tsin) is surely enough space.  Also, we don't need
     * to worry about overflows below.
     */
    tsout = palloc0(VARSIZE(tsin)) as TSVector;
    (*tsout).size = (*tsin).size;
    arrout = ARRPTR(tsout);
    /* worst-case location of output's lexemes; we may need to adjust below */
    dataout = STRPTR(tsout);

    j = 0;
    i = j;
    while i < (*tsin).size {
        let posvin: *mut WordEntryPosVector;
        let posvout: *mut WordEntryPosVector;
        let mut npos: c_int = 0;
        let mut k: c_int;
        let arrin_i: *mut WordEntry = arrin.offset(i as isize);

        if WordEntry::haspos_raw(arrin_i) == 0 {
            i += 1;
            continue;
        }

        posvin = _POSVECPTR(tsin, arrin_i);
        /* the int sum is converted to uintptr_t */
        posvout = dataout.add(SHORTALIGN(
            cur_pos.wrapping_add(WordEntry::len_raw(arrin_i) as c_int) as usize,
        )) as *mut WordEntryPosVector;
        let posvin_pos: *mut WordEntryPos = (&raw mut (*posvin).pos).cast::<WordEntryPos>();
        let posvout_pos: *mut WordEntryPos = (&raw mut (*posvout).pos).cast::<WordEntryPos>();

        k = 0;
        /* the uint16 npos is promoted to int */
        while k < (*posvin).npos as c_int {
            /* the char mask is promoted to int */
            if mask as c_int & (1 << WEP_GETWEIGHT(*posvin_pos.offset(k as isize))) != 0 {
                *posvout_pos.offset(npos as isize) = *posvin_pos.offset(k as isize);
                npos += 1;
            }
            k += 1;
        }

        /* if no satisfactory positions found, skip lexeme */
        if npos == 0 {
            i += 1;
            continue;
        }

        let arrout_j: *mut WordEntry = arrout.offset(j as isize);
        /* true is 1 */
        WordEntry::set_haspos_raw(arrout_j, 1);
        WordEntry::set_len_raw(arrout_j, WordEntry::len_raw(arrin_i));
        /* the int is converted to the bit-field's width */
        WordEntry::set_pos_raw(arrout_j, cur_pos as uint32);

        memcpy(
            dataout.offset(cur_pos as isize) as *mut c_void,
            datain.offset(WordEntry::pos_raw(arrin_i) as c_int as isize) as *const c_void,
            WordEntry::len_raw(arrin_i) as c_int as usize,
        );
        /* the int is converted to uint16 */
        (*posvout).npos = npos as uint16;
        /* int += uintptr_t is computed in uintptr_t and converted back */
        cur_pos = (cur_pos as usize)
            .wrapping_add(SHORTALIGN(WordEntry::len_raw(arrin_i) as c_int as usize))
            as c_int;
        /* int += int * size_t + size_t is computed in size_t, converted back */
        cur_pos = (cur_pos as usize).wrapping_add(
            (POSDATALEN(tsout, arrout_j) as usize)
                .wrapping_mul(size_of::<WordEntryPos>())
                .wrapping_add(size_of::<uint16>()),
        ) as c_int;
        j += 1;
        i += 1;
    }

    (*tsout).size = j;
    if dataout != STRPTR(tsout) {
        /* the int length is converted to size_t by the call */
        memmove(
            STRPTR(tsout) as *mut c_void,
            dataout as *const c_void,
            cur_pos as usize,
        );
    }

    /* the ints are converted to size_t */
    SET_VARSIZE(
        tsout,
        CALCDATASIZE((*tsout).size as usize, cur_pos as usize),
    );

    PG_FREE_IF_COPY(fcinfo, tsin, 0);
    PointerGetDatum(tsout)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn tsvector_concat(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(tsvector_concat);
    let in1: TSVector = PG_GETARG_TSVECTOR(fcinfo, 0);
    let in2: TSVector = PG_GETARG_TSVECTOR(fcinfo, 1);
    let out: TSVector;
    let mut ptr: *mut WordEntry;
    let mut ptr1: *mut WordEntry;
    let mut ptr2: *mut WordEntry;
    let mut p: *mut WordEntryPos;
    let mut maxpos: c_int = 0;
    let mut i: c_int;
    let mut j: c_int;
    let mut i1: c_int;
    let mut i2: c_int;
    let mut dataoff: c_int;
    let mut output_bytes: c_int;
    let output_size: c_int;
    let data: *mut c_char;
    let data1: *mut c_char;
    let data2: *mut c_char;

    /* Get max position in in1; we'll need this to offset in2's positions */
    ptr = ARRPTR(in1);
    i = (*in1).size;
    /* while (i--): i is not read after the loop */
    while i != 0 {
        i -= 1;
        j = POSDATALEN(in1, ptr);
        if j != 0 {
            p = POSDATAPTR(in1, ptr);
            /* while (j--): j is not read after the loop */
            while j != 0 {
                j -= 1;
                if WEP_GETPOS(*p) > maxpos {
                    maxpos = WEP_GETPOS(*p);
                }
                p = p.add(1);
            }
        }
        ptr = ptr.add(1);
    }

    ptr1 = ARRPTR(in1);
    ptr2 = ARRPTR(in2);
    data1 = STRPTR(in1);
    data2 = STRPTR(in2);
    i1 = (*in1).size;
    i2 = (*in2).size;

    /*
     * Conservative estimate of space needed.  We might need all the data in
     * both inputs, and conceivably add a pad byte before position data for
     * each item where there was none before.
     *
     * Note: since the MAXSTRPOS limit constrains each input tsvector to be
     * considerably less than MaxAllocSize, we don't need to worry about
     * integer overflow here, nor in the data-copying steps below.  We do need
     * to enforce that the result meets the MAXSTRPOS limit, but we check that
     * once at the end.
     */
    /* Size + Size + int + int is computed in size_t and converted to int */
    output_bytes = VARSIZE(in1)
        .wrapping_add(VARSIZE(in2))
        .wrapping_add(i1 as usize)
        .wrapping_add(i2 as usize) as c_int;

    /* the int is converted to Size by the calls */
    out = palloc0(output_bytes as Size) as TSVector;
    SET_VARSIZE(out, output_bytes as Size);

    /*
     * We must make out->size valid so that STRPTR(out) is sensible.  We'll
     * collapse out any unused space at the end.
     */
    (*out).size = (*in1).size.wrapping_add((*in2).size);

    ptr = ARRPTR(out);
    data = STRPTR(out);
    dataoff = 0;
    while i1 != 0 && i2 != 0 {
        let cmp: c_int = compareEntry(data1, ptr1, data2, ptr2);

        if cmp < 0 {
            /* in1 first */
            WordEntry::set_haspos_raw(ptr, WordEntry::haspos_raw(ptr1));
            WordEntry::set_len_raw(ptr, WordEntry::len_raw(ptr1));
            memcpy(
                data.offset(dataoff as isize) as *mut c_void,
                data1.offset(WordEntry::pos_raw(ptr1) as c_int as isize) as *const c_void,
                WordEntry::len_raw(ptr1) as c_int as usize,
            );
            /* the int is converted to the bit-field's width */
            WordEntry::set_pos_raw(ptr, dataoff as uint32);
            dataoff = dataoff.wrapping_add(WordEntry::len_raw(ptr1) as c_int);
            if WordEntry::haspos_raw(ptr) != 0 {
                /* the int is converted to uintptr_t and the result back */
                dataoff = SHORTALIGN(dataoff as usize) as c_int;
                /* int * size_t + size_t is computed in size_t */
                memcpy(
                    data.offset(dataoff as isize) as *mut c_void,
                    _POSVECPTR(in1, ptr1) as *const c_void,
                    (POSDATALEN(in1, ptr1) as usize)
                        .wrapping_mul(size_of::<WordEntryPos>())
                        .wrapping_add(size_of::<uint16>()),
                );
                /* int += size_t is computed in size_t and converted back */
                dataoff = (dataoff as usize).wrapping_add(
                    (POSDATALEN(in1, ptr1) as usize)
                        .wrapping_mul(size_of::<WordEntryPos>())
                        .wrapping_add(size_of::<uint16>()),
                ) as c_int;
            }

            ptr = ptr.add(1);
            ptr1 = ptr1.add(1);
            i1 -= 1;
        } else if cmp > 0 {
            /* in2 first */
            WordEntry::set_haspos_raw(ptr, WordEntry::haspos_raw(ptr2));
            WordEntry::set_len_raw(ptr, WordEntry::len_raw(ptr2));
            memcpy(
                data.offset(dataoff as isize) as *mut c_void,
                data2.offset(WordEntry::pos_raw(ptr2) as c_int as isize) as *const c_void,
                WordEntry::len_raw(ptr2) as c_int as usize,
            );
            WordEntry::set_pos_raw(ptr, dataoff as uint32);
            dataoff = dataoff.wrapping_add(WordEntry::len_raw(ptr2) as c_int);
            if WordEntry::haspos_raw(ptr) != 0 {
                let addlen: c_int = add_pos(in2, ptr2, out, ptr, maxpos);

                if addlen == 0 {
                    WordEntry::set_haspos_raw(ptr, 0);
                } else {
                    dataoff = SHORTALIGN(dataoff as usize) as c_int;
                    /* int += int * size_t + size_t, in size_t, converted back */
                    dataoff = (dataoff as usize).wrapping_add(
                        (addlen as usize)
                            .wrapping_mul(size_of::<WordEntryPos>())
                            .wrapping_add(size_of::<uint16>()),
                    ) as c_int;
                }
            }

            ptr = ptr.add(1);
            ptr2 = ptr2.add(1);
            i2 -= 1;
        } else {
            /* the bit-fields are promoted to int; the int | int is stored */
            WordEntry::set_haspos_raw(
                ptr,
                (WordEntry::haspos_raw(ptr1) as c_int | WordEntry::haspos_raw(ptr2) as c_int)
                    as uint32,
            );
            WordEntry::set_len_raw(ptr, WordEntry::len_raw(ptr1));
            memcpy(
                data.offset(dataoff as isize) as *mut c_void,
                data1.offset(WordEntry::pos_raw(ptr1) as c_int as isize) as *const c_void,
                WordEntry::len_raw(ptr1) as c_int as usize,
            );
            WordEntry::set_pos_raw(ptr, dataoff as uint32);
            dataoff = dataoff.wrapping_add(WordEntry::len_raw(ptr1) as c_int);
            if WordEntry::haspos_raw(ptr) != 0 {
                if WordEntry::haspos_raw(ptr1) != 0 {
                    dataoff = SHORTALIGN(dataoff as usize) as c_int;
                    memcpy(
                        data.offset(dataoff as isize) as *mut c_void,
                        _POSVECPTR(in1, ptr1) as *const c_void,
                        (POSDATALEN(in1, ptr1) as usize)
                            .wrapping_mul(size_of::<WordEntryPos>())
                            .wrapping_add(size_of::<uint16>()),
                    );
                    dataoff = (dataoff as usize).wrapping_add(
                        (POSDATALEN(in1, ptr1) as usize)
                            .wrapping_mul(size_of::<WordEntryPos>())
                            .wrapping_add(size_of::<uint16>()),
                    ) as c_int;
                    if WordEntry::haspos_raw(ptr2) != 0 {
                        /* int += int32 * size_t, in size_t, converted back */
                        dataoff = (dataoff as usize).wrapping_add(
                            (add_pos(in2, ptr2, out, ptr, maxpos) as usize)
                                .wrapping_mul(size_of::<WordEntryPos>()),
                        ) as c_int;
                    }
                } else {
                    /* must have ptr2->haspos */
                    let addlen: c_int = add_pos(in2, ptr2, out, ptr, maxpos);

                    if addlen == 0 {
                        WordEntry::set_haspos_raw(ptr, 0);
                    } else {
                        dataoff = SHORTALIGN(dataoff as usize) as c_int;
                        dataoff = (dataoff as usize).wrapping_add(
                            (addlen as usize)
                                .wrapping_mul(size_of::<WordEntryPos>())
                                .wrapping_add(size_of::<uint16>()),
                        ) as c_int;
                    }
                }
            }

            ptr = ptr.add(1);
            ptr1 = ptr1.add(1);
            ptr2 = ptr2.add(1);
            i1 -= 1;
            i2 -= 1;
        }
    }

    while i1 != 0 {
        WordEntry::set_haspos_raw(ptr, WordEntry::haspos_raw(ptr1));
        WordEntry::set_len_raw(ptr, WordEntry::len_raw(ptr1));
        memcpy(
            data.offset(dataoff as isize) as *mut c_void,
            data1.offset(WordEntry::pos_raw(ptr1) as c_int as isize) as *const c_void,
            WordEntry::len_raw(ptr1) as c_int as usize,
        );
        WordEntry::set_pos_raw(ptr, dataoff as uint32);
        dataoff = dataoff.wrapping_add(WordEntry::len_raw(ptr1) as c_int);
        if WordEntry::haspos_raw(ptr) != 0 {
            dataoff = SHORTALIGN(dataoff as usize) as c_int;
            memcpy(
                data.offset(dataoff as isize) as *mut c_void,
                _POSVECPTR(in1, ptr1) as *const c_void,
                (POSDATALEN(in1, ptr1) as usize)
                    .wrapping_mul(size_of::<WordEntryPos>())
                    .wrapping_add(size_of::<uint16>()),
            );
            dataoff = (dataoff as usize).wrapping_add(
                (POSDATALEN(in1, ptr1) as usize)
                    .wrapping_mul(size_of::<WordEntryPos>())
                    .wrapping_add(size_of::<uint16>()),
            ) as c_int;
        }

        ptr = ptr.add(1);
        ptr1 = ptr1.add(1);
        i1 -= 1;
    }

    while i2 != 0 {
        WordEntry::set_haspos_raw(ptr, WordEntry::haspos_raw(ptr2));
        WordEntry::set_len_raw(ptr, WordEntry::len_raw(ptr2));
        memcpy(
            data.offset(dataoff as isize) as *mut c_void,
            data2.offset(WordEntry::pos_raw(ptr2) as c_int as isize) as *const c_void,
            WordEntry::len_raw(ptr2) as c_int as usize,
        );
        WordEntry::set_pos_raw(ptr, dataoff as uint32);
        dataoff = dataoff.wrapping_add(WordEntry::len_raw(ptr2) as c_int);
        if WordEntry::haspos_raw(ptr) != 0 {
            let addlen: c_int = add_pos(in2, ptr2, out, ptr, maxpos);

            if addlen == 0 {
                WordEntry::set_haspos_raw(ptr, 0);
            } else {
                dataoff = SHORTALIGN(dataoff as usize) as c_int;
                dataoff = (dataoff as usize).wrapping_add(
                    (addlen as usize)
                        .wrapping_mul(size_of::<WordEntryPos>())
                        .wrapping_add(size_of::<uint16>()),
                ) as c_int;
            }
        }

        ptr = ptr.add(1);
        ptr2 = ptr2.add(1);
        i2 -= 1;
    }

    /*
     * Instead of checking each offset individually, we check for overflow of
     * pos fields once at the end.
     */
    if dataoff > MAXSTRPOS {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
            errmsg!(
                "string is too long for tsvector (%zu bytes, max %zu bytes)",
                dataoff as usize,
                MAXSTRPOS as usize
            )
        );
    }

    /*
     * Adjust sizes (asserting that we didn't overrun the original estimates)
     * and collapse out any unused array entries.
     */
    /* the ptrdiff_t is converted to int */
    output_size = ptr.offset_from(ARRPTR(out)) as c_int;
    Assert!(output_size <= (*out).size);
    (*out).size = output_size;
    if data != STRPTR(out) {
        /* the int length is converted to size_t by the call */
        memmove(
            STRPTR(out) as *mut c_void,
            data as *const c_void,
            dataoff as usize,
        );
    }
    /* the ints are converted to size_t, and the size_t result back to int */
    output_bytes = CALCDATASIZE((*out).size as usize, dataoff as usize) as c_int;
    /* the int is converted to size_t for the comparison */
    Assert!(output_bytes as usize <= VARSIZE(out));
    SET_VARSIZE(out, output_bytes as Size);

    PG_FREE_IF_COPY(fcinfo, in1, 0);
    PG_FREE_IF_COPY(fcinfo, in2, 1);
    PointerGetDatum(out)
}

/*
 * Compare two strings by tsvector rules.
 *
 * if prefix = true then it returns zero value iff b has prefix a
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tsCompareString(
    a: *mut c_char,
    lena: c_int,
    b: *mut c_char,
    lenb: c_int,
    prefix: bool,
) -> int32 {
    let mut cmp: c_int;

    if lena == 0 {
        if prefix {
            cmp = 0; /* empty string is prefix of anything */
        } else {
            cmp = if lenb > 0 { -1 } else { 0 };
        }
    } else if lenb == 0 {
        cmp = if lena > 0 { 1 } else { 0 };
    } else {
        /* the unsigned int is converted to size_t by the call */
        cmp = memcmp(
            a as *const c_void,
            b as *const c_void,
            Min(lena as c_uint, lenb as c_uint) as usize,
        );

        if prefix {
            if cmp == 0 && lena > lenb {
                cmp = 1; /* a is longer, so not a prefix of b */
            }
        } else if cmp == 0 && lena != lenb {
            cmp = if lena < lenb { -1 } else { 1 };
        }
    }

    cmp
}

/*
 * Check weight info or/and fill 'data' with the required positions
 */
unsafe fn checkclass_str(
    chkval: *mut CHKVAL,
    entry: *mut WordEntry,
    val: *mut QueryOperand,
    data: *mut ExecPhraseData,
) -> TSTernaryValue {
    let mut result: TSTernaryValue = TS_NO;

    Assert!(data.is_null() || (*data).npos == 0);

    if WordEntry::haspos_raw(entry) != 0 {
        let posvec: *mut WordEntryPosVector;

        /*
         * We can't use the _POSVECPTR macro here because the pointer to the
         * tsvector's lexeme storage is already contained in chkval->values.
         */
        /* the int sum of the bit-fields is converted to uintptr_t */
        posvec = (*chkval).values.add(SHORTALIGN(
            ((WordEntry::pos_raw(entry) as c_int) + (WordEntry::len_raw(entry) as c_int)) as usize,
        )) as *mut WordEntryPosVector;
        /* posvec->pos, the flexible array member, decays to a pointer */
        let posvec_pos: *mut WordEntryPos = (&raw mut (*posvec).pos).cast::<WordEntryPos>();

        if (*val).weight != 0 && !data.is_null() {
            let mut posvec_iter: *mut WordEntryPos = posvec_pos;
            let mut dptr: *mut WordEntryPos;

            /*
             * Filter position information by weights
             */
            /* the uint16 count is converted to Size by the call */
            (*data).pos = palloc_array::<WordEntryPos>((*posvec).npos as Size);
            dptr = (*data).pos;
            (*data).allocated = true;

            /* Is there a position with a matching weight? */
            /* the uint16 count is promoted to int and added to the pointer */
            while posvec_iter < posvec_pos.offset((*posvec).npos as c_int as isize) {
                /* If true, append this position to the data->pos */
                /* the uint8 weight is promoted to int */
                if ((*val).weight as c_int & (1 << WEP_GETWEIGHT(*posvec_iter))) != 0 {
                    /* the int is converted to uint16 */
                    *dptr = WEP_GETPOS(*posvec_iter) as WordEntryPos;
                    dptr = dptr.add(1);
                }

                posvec_iter = posvec_iter.add(1);
            }

            /* the ptrdiff_t is converted to int */
            (*data).npos = dptr.offset_from((*data).pos) as c_int;

            if (*data).npos > 0 {
                result = TS_YES;
            } else {
                pfree((*data).pos as *mut c_void);
                (*data).pos = null_mut();
                (*data).allocated = false;
            }
        } else if (*val).weight != 0 {
            let mut posvec_iter: *mut WordEntryPos = posvec_pos;

            /* Is there a position with a matching weight? */
            while posvec_iter < posvec_pos.offset((*posvec).npos as c_int as isize) {
                if ((*val).weight as c_int & (1 << WEP_GETWEIGHT(*posvec_iter))) != 0 {
                    result = TS_YES;
                    break; /* no need to go further */
                }

                posvec_iter = posvec_iter.add(1);
            }
        } else if !data.is_null() {
            /* the uint16 is converted to int */
            (*data).npos = (*posvec).npos as c_int;
            (*data).pos = posvec_pos;
            (*data).allocated = false;
            result = TS_YES;
        } else {
            /* simplest case: no weight check, positions not needed */
            result = TS_YES;
        }
    } else {
        /*
         * Position info is lacking, so if the caller requires it, we can only
         * say that maybe there is a match.
         *
         * Notice, however, that we *don't* check val->weight here.
         * Historically, stripped tsvectors are considered to match queries
         * whether or not the query has a weight restriction; that's a little
         * dubious but we'll preserve the behavior.
         */
        if !data.is_null() {
            result = TS_MAYBE;
        } else {
            result = TS_YES;
        }
    }

    result
}

/*
 * TS_execute callback for matching a tsquery operand to plain tsvector data
 */
/*
 * Static in the C, but called through a TSExecuteCallback, a C function
 * pointer, so it has the C ABI.
 */
unsafe extern "C" fn checkcondition_str(
    checkval: *mut c_void,
    val: *mut QueryOperand,
    data: *mut ExecPhraseData,
) -> TSTernaryValue {
    let chkval: *mut CHKVAL = checkval as *mut CHKVAL;
    let mut StopLow: *mut WordEntry = (*chkval).arrb;
    let mut StopHigh: *mut WordEntry = (*chkval).arre;
    let mut StopMiddle: *mut WordEntry = StopHigh;
    let mut res: TSTernaryValue = TS_NO;

    /* Loop invariant: StopLow <= val < StopHigh */
    while StopLow < StopHigh {
        let difference: c_int;

        /* the ptrdiff_t is divided by the int 2 in ptrdiff_t */
        StopMiddle = StopLow.offset(StopHigh.offset_from(StopLow) / 2);
        /* the bit-fields are promoted to int; the int32 result is an int */
        difference = tsCompareString(
            (*chkval)
                .operand
                .offset(QueryOperand::distance_raw(val) as c_int as isize),
            QueryOperand::length_raw(val) as c_int,
            (*chkval)
                .values
                .offset(WordEntry::pos_raw(StopMiddle) as c_int as isize),
            WordEntry::len_raw(StopMiddle) as c_int,
            false,
        );

        if difference == 0 {
            /* Check weight info & fill 'data' with positions */
            res = checkclass_str(chkval, StopMiddle, val, data);
            break;
        } else if difference > 0 {
            StopLow = StopMiddle.add(1);
        } else {
            StopHigh = StopMiddle;
        }
    }

    /*
     * If it's a prefix search, we should also consider lexemes that the
     * search term is a prefix of (which will necessarily immediately follow
     * the place we found in the above loop).  But we can skip them if there
     * was a definite match on the exact term AND the caller doesn't need
     * position info.
     */
    if (*val).prefix && (res != TS_YES || !data.is_null()) {
        let mut allpos: *mut WordEntryPos = null_mut();
        let mut npos: c_int = 0;
        let mut totalpos: c_int = 0;

        /* adjust start position for corner case */
        if StopLow >= StopHigh {
            StopMiddle = StopHigh;
        }

        /* we don't try to re-use any data from the initial match */
        if !data.is_null() {
            if (*data).allocated {
                pfree((*data).pos as *mut c_void);
            }
            (*data).pos = null_mut();
            (*data).allocated = false;
            (*data).npos = 0;
        }
        res = TS_NO;

        while (res != TS_YES || !data.is_null())
            && StopMiddle < (*chkval).arre
            && tsCompareString(
                (*chkval)
                    .operand
                    .offset(QueryOperand::distance_raw(val) as c_int as isize),
                QueryOperand::length_raw(val) as c_int,
                (*chkval)
                    .values
                    .offset(WordEntry::pos_raw(StopMiddle) as c_int as isize),
                WordEntry::len_raw(StopMiddle) as c_int,
                true,
            ) == 0
        {
            let subres: TSTernaryValue;

            subres = checkclass_str(chkval, StopMiddle, val, data);

            if subres != TS_NO {
                if !data.is_null() {
                    /*
                     * We need to join position information
                     */
                    if subres == TS_MAYBE {
                        /*
                         * No position info for this match, so we must report
                         * MAYBE overall.
                         */
                        res = TS_MAYBE;
                        /* forget any previous positions */
                        npos = 0;
                        /* don't leak storage */
                        if !allpos.is_null() {
                            pfree(allpos as *mut c_void);
                        }
                        break;
                    }

                    while npos.wrapping_add((*data).npos) > totalpos {
                        if totalpos == 0 {
                            totalpos = 256;
                            /* the int count is converted to Size by the call */
                            allpos = palloc_array::<WordEntryPos>(totalpos as Size);
                        } else {
                            totalpos = totalpos.wrapping_mul(2);
                            allpos = repalloc_array(allpos, totalpos as Size);
                        }
                    }

                    /* size_t * int: the int is converted to size_t */
                    memcpy(
                        allpos.offset(npos as isize) as *mut c_void,
                        (*data).pos as *const c_void,
                        size_of::<WordEntryPos>().wrapping_mul((*data).npos as usize),
                    );
                    npos = npos.wrapping_add((*data).npos);

                    /* don't leak storage from individual matches */
                    if (*data).allocated {
                        pfree((*data).pos as *mut c_void);
                    }
                    (*data).pos = null_mut();
                    (*data).allocated = false;
                    /* it's important to reset data->npos before next loop */
                    (*data).npos = 0;
                } else {
                    /* Don't need positions, just handle YES/MAYBE */
                    if subres == TS_YES || res == TS_NO {
                        res = subres;
                    }
                }
            }

            StopMiddle = StopMiddle.add(1);
        }

        if !data.is_null() && npos > 0 {
            /* Sort and make unique array of found positions */
            (*data).pos = allpos;
            /* the int counts are converted to size_t by the calls */
            qsort(
                (*data).pos,
                npos as usize,
                size_of::<WordEntryPos>(),
                compareWordEntryPos,
            );
            /* the size_t result is converted to int */
            (*data).npos = qunique(
                (*data).pos,
                npos as usize,
                size_of::<WordEntryPos>(),
                compareWordEntryPos,
            ) as c_int;
            (*data).allocated = true;
            res = TS_YES;
        }
    }

    res
}

/*
 * Compute output position list for a tsquery operator in phrase mode.
 *
 * Merge the position lists in Ldata and Rdata as specified by "emit",
 * returning the result list into *data.  The input position lists must be
 * sorted and unique, and the output will be as well.
 *
 * data: pointer to initially-all-zeroes output struct, or NULL
 * Ldata, Rdata: input position lists
 * emit: bitmask of TSPO_XXX flags
 * Loffset: offset to be added to Ldata positions before comparing/outputting
 * Roffset: offset to be added to Rdata positions before comparing/outputting
 * max_npos: maximum possible required size of output position array
 *
 * Loffset and Roffset should not be negative, else we risk trying to output
 * negative positions, which won't fit into WordEntryPos.
 *
 * The result is boolean (TS_YES or TS_NO), but for the caller's convenience
 * we return it as TSTernaryValue.
 *
 * Returns TS_YES if any positions were emitted to *data; or if data is NULL,
 * returns TS_YES if any positions would have been emitted.
 */
const TSPO_L_ONLY: c_int = 0x01; /* emit positions appearing only in L */
const TSPO_R_ONLY: c_int = 0x02; /* emit positions appearing only in R */
const TSPO_BOTH: c_int = 0x04; /* emit positions appearing in both L&R */

unsafe fn TS_phrase_output(
    data: *mut ExecPhraseData,
    Ldata: *mut ExecPhraseData,
    Rdata: *mut ExecPhraseData,
    emit: c_int,
    Loffset: c_int,
    Roffset: c_int,
    max_npos: c_int,
) -> TSTernaryValue {
    let mut Lindex: c_int;
    let mut Rindex: c_int;

    /* Loop until both inputs are exhausted */
    Rindex = 0;
    Lindex = Rindex;
    while Lindex < (*Ldata).npos || Rindex < (*Rdata).npos {
        let Lpos: c_int;
        let Rpos: c_int;
        let mut output_pos: c_int = 0;

        /*
         * Fetch current values to compare.  WEP_GETPOS() is needed because
         * ExecPhraseData->data can point to a tsvector's WordEntryPosVector.
         */
        if Lindex < (*Ldata).npos {
            Lpos = WEP_GETPOS(*(*Ldata).pos.offset(Lindex as isize)).wrapping_add(Loffset);
        } else {
            /* L array exhausted, so we're done if R_ONLY isn't set */
            if (emit & TSPO_R_ONLY) == 0 {
                break;
            }
            Lpos = INT_MAX;
        }
        if Rindex < (*Rdata).npos {
            Rpos = WEP_GETPOS(*(*Rdata).pos.offset(Rindex as isize)).wrapping_add(Roffset);
        } else {
            /* R array exhausted, so we're done if L_ONLY isn't set */
            if (emit & TSPO_L_ONLY) == 0 {
                break;
            }
            Rpos = INT_MAX;
        }

        /* Merge-join the two input lists */
        if Lpos < Rpos {
            /* Lpos is not matched in Rdata, should we output it? */
            if (emit & TSPO_L_ONLY) != 0 {
                output_pos = Lpos;
            }
            Lindex += 1;
        } else if Lpos == Rpos {
            /* Lpos and Rpos match ... should we output it? */
            if (emit & TSPO_BOTH) != 0 {
                output_pos = Rpos;
            }
            Lindex += 1;
            Rindex += 1;
        } else {
            /* Lpos > Rpos */
            /* Rpos is not matched in Ldata, should we output it? */
            if (emit & TSPO_R_ONLY) != 0 {
                output_pos = Rpos;
            }
            Rindex += 1;
        }

        if output_pos > 0 {
            if !data.is_null() {
                /* Store position, first allocating output array if needed */
                if (*data).pos.is_null() {
                    /* int * size_t: the int is converted to size_t */
                    (*data).pos =
                        palloc((max_npos as usize).wrapping_mul(size_of::<WordEntryPos>()))
                            as *mut WordEntryPos;
                    (*data).allocated = true;
                }
                /* data->pos[data->npos++] = output_pos; the int is stored as uint16 */
                *(*data).pos.offset((*data).npos as isize) = output_pos as WordEntryPos;
                (*data).npos += 1;
            } else {
                /*
                 * Exact positions not needed, so return TS_YES as soon as we
                 * know there is at least one.
                 */
                return TS_YES;
            }
        }
    }

    if !data.is_null() && (*data).npos > 0 {
        /* Let's assert we didn't overrun the array */
        Assert!((*data).npos <= max_npos);
        return TS_YES;
    }
    TS_NO
}

/*
 * Execute tsquery at or below an OP_PHRASE operator.
 *
 * This handles tsquery execution at recursion levels where we need to care
 * about match locations.
 *
 * In addition to the same arguments used for TS_execute, the caller may pass
 * a preinitialized-to-zeroes ExecPhraseData struct, to be filled with lexeme
 * match position info on success.  data == NULL if no position data need be
 * returned.
 * Note: the function assumes data != NULL for operators other than OP_PHRASE.
 * This is OK because an outside call always starts from an OP_PHRASE node,
 * and all internal recursion cases pass data != NULL.
 *
 * The detailed semantics of the match data, given that the function returned
 * TS_YES (successful match), are:
 *
 * npos > 0, negate = false:
 *	 query is matched at specified position(s) (and only those positions)
 * npos > 0, negate = true:
 *	 query is matched at all positions *except* specified position(s)
 * npos = 0, negate = true:
 *	 query is matched at all positions
 * npos = 0, negate = false:
 *	 disallowed (this should result in TS_NO or TS_MAYBE, as appropriate)
 *
 * Successful matches also return a "width" value which is the match width in
 * lexemes, less one.  Hence, "width" is zero for simple one-lexeme matches,
 * and is the sum of the phrase operator distances for phrase matches.  Note
 * that when width > 0, the listed positions represent the ends of matches not
 * the starts.  (This unintuitive rule is needed to avoid possibly generating
 * negative positions, which wouldn't fit into the WordEntryPos arrays.)
 *
 * If the TSExecuteCallback function reports that an operand is present
 * but fails to provide position(s) for it, we will return TS_MAYBE when
 * it is possible but not certain that the query is matched.
 *
 * When the function returns TS_NO or TS_MAYBE, it must return npos = 0,
 * negate = false (which is the state initialized by the caller); but the
 * "width" output in such cases is undefined.
 */
unsafe fn TS_phrase_execute(
    curitem: *mut QueryItem,
    arg: *mut c_void,
    flags: uint32,
    chkcond: TSExecuteCallback,
    data: *mut ExecPhraseData,
) -> TSTernaryValue {
    pg_func!(TS_phrase_execute);
    /* uninitialized in the C; each is memset to zeroes before use */
    let mut Ldata: ExecPhraseData = zeroed();
    let mut Rdata: ExecPhraseData = zeroed();
    let lmatch: TSTernaryValue;
    let rmatch: TSTernaryValue;
    let Loffset: c_int;
    let Roffset: c_int;
    let maxwidth: c_int;

    /* since this function recurses, it could be driven to stack overflow */
    check_stack_depth();

    /* ... and let's check for query cancel while we're at it */
    CHECK_FOR_INTERRUPTS();

    /* the int8 type is promoted to int */
    if (*curitem).type_ as c_int == QI_VAL {
        return chkcond.unwrap_unchecked()(arg, curitem as *mut QueryOperand, data);
    }

    /* the int8 operator is promoted to int */
    match (*curitem).qoperator.oper as c_int {
        OP_NOT => {
            /*
             * We need not touch data->width, since a NOT operation does not
             * change the match width.
             */
            /* the int flag is converted to uint32 */
            if (flags & TS_EXEC_SKIP_NOT as uint32) != 0 {
                /* with SKIP_NOT, report NOT as "match everywhere" */
                Assert!((*data).npos == 0 && !(*data).negate);
                (*data).negate = true;
                return TS_YES;
            }
            /* The C switch has no default: any other value breaks out. */
            match TS_phrase_execute(curitem.add(1), arg, flags, chkcond, data) {
                TS_NO => {
                    /* change "match nowhere" to "match everywhere" */
                    Assert!((*data).npos == 0 && !(*data).negate);
                    (*data).negate = true;
                    return TS_YES;
                }
                TS_YES => {
                    if (*data).npos > 0 {
                        /* we have some positions, invert negate flag */
                        (*data).negate = !(*data).negate;
                        return TS_YES;
                    } else if (*data).negate {
                        /* change "match everywhere" to "match nowhere" */
                        (*data).negate = false;
                        return TS_NO;
                    }
                    /* Should not get here if result was TS_YES */
                    Assert!(false);
                }
                TS_MAYBE => {
                    /* match positions are, and remain, uncertain */
                    return TS_MAYBE;
                }
                _ => {}
            }
        }

        OP_PHRASE | OP_AND => {
            memset(
                (&raw mut Ldata) as *mut c_void,
                0,
                size_of::<ExecPhraseData>(),
            );
            memset(
                (&raw mut Rdata) as *mut c_void,
                0,
                size_of::<ExecPhraseData>(),
            );

            /* the uint32 left is added to the pointer */
            lmatch = TS_phrase_execute(
                curitem.add((*curitem).qoperator.left as usize),
                arg,
                flags,
                chkcond,
                &raw mut Ldata,
            );
            if lmatch == TS_NO {
                return TS_NO;
            }

            rmatch = TS_phrase_execute(curitem.add(1), arg, flags, chkcond, &raw mut Rdata);
            if rmatch == TS_NO {
                return TS_NO;
            }

            /*
             * If either operand has no position information, then we can't
             * return reliable position data, only a MAYBE result.
             */
            if lmatch == TS_MAYBE || rmatch == TS_MAYBE {
                return TS_MAYBE;
            }

            if (*curitem).qoperator.oper as c_int == OP_PHRASE {
                /*
                 * Compute Loffset and Roffset suitable for phrase match, and
                 * compute overall width of whole phrase match.
                 */
                /* the int16 distance is promoted to int */
                Loffset = ((*curitem).qoperator.distance as c_int).wrapping_add(Rdata.width);
                Roffset = 0;
                if !data.is_null() {
                    (*data).width = ((*curitem).qoperator.distance as c_int)
                        .wrapping_add(Ldata.width)
                        .wrapping_add(Rdata.width);
                }
            } else {
                /*
                 * For OP_AND, set output width and alignment like OP_OR (see
                 * comment below)
                 */
                maxwidth = Max(Ldata.width, Rdata.width);
                Loffset = maxwidth.wrapping_sub(Ldata.width);
                Roffset = maxwidth.wrapping_sub(Rdata.width);
                if !data.is_null() {
                    (*data).width = maxwidth;
                }
            }

            if Ldata.negate && Rdata.negate {
                /* !L & !R: treat as !(L | R) */
                let _ = TS_phrase_output(
                    data,
                    &raw mut Ldata,
                    &raw mut Rdata,
                    TSPO_BOTH | TSPO_L_ONLY | TSPO_R_ONLY,
                    Loffset,
                    Roffset,
                    Ldata.npos.wrapping_add(Rdata.npos),
                );
                if !data.is_null() {
                    (*data).negate = true;
                }
                return TS_YES;
            } else if Ldata.negate {
                /* !L & R */
                return TS_phrase_output(
                    data,
                    &raw mut Ldata,
                    &raw mut Rdata,
                    TSPO_R_ONLY,
                    Loffset,
                    Roffset,
                    Rdata.npos,
                );
            } else if Rdata.negate {
                /* L & !R */
                return TS_phrase_output(
                    data,
                    &raw mut Ldata,
                    &raw mut Rdata,
                    TSPO_L_ONLY,
                    Loffset,
                    Roffset,
                    Ldata.npos,
                );
            } else {
                /* straight AND */
                return TS_phrase_output(
                    data,
                    &raw mut Ldata,
                    &raw mut Rdata,
                    TSPO_BOTH,
                    Loffset,
                    Roffset,
                    Min(Ldata.npos, Rdata.npos),
                );
            }
        }

        OP_OR => {
            memset(
                (&raw mut Ldata) as *mut c_void,
                0,
                size_of::<ExecPhraseData>(),
            );
            memset(
                (&raw mut Rdata) as *mut c_void,
                0,
                size_of::<ExecPhraseData>(),
            );

            lmatch = TS_phrase_execute(
                curitem.add((*curitem).qoperator.left as usize),
                arg,
                flags,
                chkcond,
                &raw mut Ldata,
            );
            rmatch = TS_phrase_execute(curitem.add(1), arg, flags, chkcond, &raw mut Rdata);

            if lmatch == TS_NO && rmatch == TS_NO {
                return TS_NO;
            }

            /*
             * If either operand has no position information, then we can't
             * return reliable position data, only a MAYBE result.
             */
            if lmatch == TS_MAYBE || rmatch == TS_MAYBE {
                return TS_MAYBE;
            }

            /*
             * Cope with undefined output width from failed submatch.  (This
             * takes less code than trying to ensure that all failure returns
             * set data->width to zero.)
             */
            if lmatch == TS_NO {
                Ldata.width = 0;
            }
            if rmatch == TS_NO {
                Rdata.width = 0;
            }

            /*
             * For OP_AND and OP_OR, report the width of the wider of the two
             * inputs, and align the narrower input's positions to the right
             * end of that width.  This rule deals at least somewhat
             * reasonably with cases like "x <-> (y | z <-> q)".
             */
            maxwidth = Max(Ldata.width, Rdata.width);
            Loffset = maxwidth.wrapping_sub(Ldata.width);
            Roffset = maxwidth.wrapping_sub(Rdata.width);
            (*data).width = maxwidth;

            if Ldata.negate && Rdata.negate {
                /* !L | !R: treat as !(L & R) */
                let _ = TS_phrase_output(
                    data,
                    &raw mut Ldata,
                    &raw mut Rdata,
                    TSPO_BOTH,
                    Loffset,
                    Roffset,
                    Min(Ldata.npos, Rdata.npos),
                );
                (*data).negate = true;
                return TS_YES;
            } else if Ldata.negate {
                /* !L | R: treat as !(L & !R) */
                let _ = TS_phrase_output(
                    data,
                    &raw mut Ldata,
                    &raw mut Rdata,
                    TSPO_L_ONLY,
                    Loffset,
                    Roffset,
                    Ldata.npos,
                );
                (*data).negate = true;
                return TS_YES;
            } else if Rdata.negate {
                /* L | !R: treat as !(!L & R) */
                let _ = TS_phrase_output(
                    data,
                    &raw mut Ldata,
                    &raw mut Rdata,
                    TSPO_R_ONLY,
                    Loffset,
                    Roffset,
                    Rdata.npos,
                );
                (*data).negate = true;
                return TS_YES;
            } else {
                /* straight OR */
                return TS_phrase_output(
                    data,
                    &raw mut Ldata,
                    &raw mut Rdata,
                    TSPO_BOTH | TSPO_L_ONLY | TSPO_R_ONLY,
                    Loffset,
                    Roffset,
                    Ldata.npos.wrapping_add(Rdata.npos),
                );
            }
        }

        _ => {
            /* the int8 operator is promoted to int */
            elog!(
                ERROR,
                "unrecognized operator: %d",
                (*curitem).qoperator.oper as c_int
            );
        }
    }

    /* not reachable, but keep compiler quiet */
    TS_NO
}

/*
 * Evaluate tsquery boolean expression.
 *
 * curitem: current tsquery item (initially, the first one)
 * arg: opaque value to pass through to callback function
 * flags: bitmask of flag bits shown in ts_utils.h
 * chkcond: callback function to check whether a primitive value is present
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn TS_execute(
    curitem: *mut QueryItem,
    arg: *mut c_void,
    flags: uint32,
    chkcond: TSExecuteCallback,
) -> bool {
    /*
     * If we get TS_MAYBE from the recursion, return true.  We could only see
     * that result if the caller passed TS_EXEC_PHRASE_NO_POS, so there's no
     * need to check again.
     */
    TS_execute_recurse(curitem, arg, flags, chkcond) != TS_NO
}

/*
 * Evaluate tsquery boolean expression.
 *
 * This is the same as TS_execute except that TS_MAYBE is returned as-is.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn TS_execute_ternary(
    curitem: *mut QueryItem,
    arg: *mut c_void,
    flags: uint32,
    chkcond: TSExecuteCallback,
) -> TSTernaryValue {
    TS_execute_recurse(curitem, arg, flags, chkcond)
}

/*
 * TS_execute recursion for operators above any phrase operator.  Here we do
 * not need to worry about lexeme positions.  As soon as we hit an OP_PHRASE
 * operator, we pass it off to TS_phrase_execute which does worry.
 */
unsafe fn TS_execute_recurse(
    curitem: *mut QueryItem,
    arg: *mut c_void,
    flags: uint32,
    chkcond: TSExecuteCallback,
) -> TSTernaryValue {
    pg_func!(TS_execute_recurse);
    let lmatch: TSTernaryValue;

    /* since this function recurses, it could be driven to stack overflow */
    check_stack_depth();

    /* ... and let's check for query cancel while we're at it */
    CHECK_FOR_INTERRUPTS();

    if (*curitem).type_ as c_int == QI_VAL {
        return chkcond.unwrap_unchecked()(
            arg,
            curitem as *mut QueryOperand,
            null_mut(), /* don't need position info */
        );
    }

    /* Each inner C switch has no default: any other value breaks out. */
    match (*curitem).qoperator.oper as c_int {
        OP_NOT => {
            if (flags & TS_EXEC_SKIP_NOT as uint32) != 0 {
                return TS_YES;
            }
            match TS_execute_recurse(curitem.add(1), arg, flags, chkcond) {
                TS_NO => return TS_YES,
                TS_YES => return TS_NO,
                TS_MAYBE => return TS_MAYBE,
                _ => {}
            }
        }

        OP_AND => {
            lmatch = TS_execute_recurse(
                curitem.add((*curitem).qoperator.left as usize),
                arg,
                flags,
                chkcond,
            );
            if lmatch == TS_NO {
                return TS_NO;
            }
            match TS_execute_recurse(curitem.add(1), arg, flags, chkcond) {
                TS_NO => return TS_NO,
                TS_YES => return lmatch,
                TS_MAYBE => return TS_MAYBE,
                _ => {}
            }
        }

        OP_OR => {
            lmatch = TS_execute_recurse(
                curitem.add((*curitem).qoperator.left as usize),
                arg,
                flags,
                chkcond,
            );
            if lmatch == TS_YES {
                return TS_YES;
            }
            match TS_execute_recurse(curitem.add(1), arg, flags, chkcond) {
                TS_NO => return lmatch,
                TS_YES => return TS_YES,
                TS_MAYBE => return TS_MAYBE,
                _ => {}
            }
        }

        OP_PHRASE => {
            /*
             * If we get a MAYBE result, and the caller doesn't want that,
             * convert it to NO.  It would be more consistent, perhaps, to
             * return the result of TS_phrase_execute() verbatim and then
             * convert MAYBE results at the top of the recursion.  But
             * converting at the topmost phrase operator gives results that
             * are bug-compatible with the old implementation, so do it like
             * this for now.
             */
            match TS_phrase_execute(curitem, arg, flags, chkcond, null_mut()) {
                TS_NO => return TS_NO,
                TS_YES => return TS_YES,
                TS_MAYBE => {
                    return if (flags & TS_EXEC_PHRASE_NO_POS as uint32) != 0 {
                        TS_MAYBE
                    } else {
                        TS_NO
                    };
                }
                _ => {}
            }
        }

        _ => {
            elog!(
                ERROR,
                "unrecognized operator: %d",
                (*curitem).qoperator.oper as c_int
            );
        }
    }

    /* not reachable, but keep compiler quiet */
    TS_NO
}

/*
 * Evaluate tsquery and report locations of matching terms.
 *
 * This is like TS_execute except that it returns match locations not just
 * success/failure status.  The callback function is required to provide
 * position data (we report failure if it doesn't).
 *
 * On successful match, the result is a List of ExecPhraseData structs, one
 * for each AND'ed term or phrase operator in the query.  Each struct includes
 * a sorted array of lexeme positions matching that term.  (Recall that for
 * phrase operators, the match includes width+1 lexemes, and the recorded
 * position is that of the rightmost lexeme.)
 *
 * OR subexpressions are handled by union'ing their match locations into a
 * single List element, which is valid since any of those locations contains
 * a match.  However, when some of the OR'ed terms are phrase operators, we
 * report the maximum width of any of the OR'ed terms, making such cases
 * slightly imprecise in the conservative direction.  (For example, if the
 * tsquery is "(A <-> B) | C", an occurrence of C in the data would be
 * reported as though it includes the lexeme to the left of C.)
 *
 * Locations of NOT subexpressions are not reported.  (Obviously, there can
 * be no successful NOT matches at top level, or the match would have failed.
 * So this amounts to ignoring NOTs underneath ORs.)
 *
 * The result is NIL if no match, or if position data was not returned.
 *
 * Arguments are the same as for TS_execute, although flags is currently
 * vestigial since none of the defined bits are sensible here.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn TS_execute_locations(
    curitem: *mut QueryItem,
    arg: *mut c_void,
    flags: uint32,
    chkcond: TSExecuteCallback,
) -> *mut List {
    /* uninitialized in the C; set by the callee before it is read */
    let mut result: *mut List = NIL;

    /* No flags supported, as yet */
    Assert!(flags == TS_EXEC_EMPTY as uint32);
    if TS_execute_locations_recurse(curitem, arg, chkcond, &raw mut result) {
        return result;
    }
    NIL
}

/*
 * TS_execute_locations recursion for operators above any phrase operator.
 * OP_PHRASE subexpressions can be passed off to TS_phrase_execute.
 */
unsafe fn TS_execute_locations_recurse(
    curitem: *mut QueryItem,
    arg: *mut c_void,
    chkcond: TSExecuteCallback,
    locations: *mut *mut List,
) -> bool {
    pg_func!(TS_execute_locations_recurse);
    let lmatch: bool;
    let rmatch: bool;
    /* uninitialized in the C; set by the callee before they are read */
    let mut llocations: *mut List = NIL;
    let mut rlocations: *mut List = NIL;
    let mut data: *mut ExecPhraseData;

    /* since this function recurses, it could be driven to stack overflow */
    check_stack_depth();

    /* ... and let's check for query cancel while we're at it */
    CHECK_FOR_INTERRUPTS();

    /* Default locations result is empty */
    *locations = NIL;

    if (*curitem).type_ as c_int == QI_VAL {
        data = palloc0_object::<ExecPhraseData>();
        if chkcond.unwrap_unchecked()(arg, curitem as *mut QueryOperand, data) == TS_YES {
            *locations = list_make1(data);
            return true;
        }
        pfree(data as *mut c_void);
        return false;
    }

    match (*curitem).qoperator.oper as c_int {
        OP_NOT => {
            if !TS_execute_locations_recurse(curitem.add(1), arg, chkcond, &raw mut llocations) {
                return true; /* we don't pass back any locations */
            }
            false
        }

        OP_AND => {
            if !TS_execute_locations_recurse(
                curitem.add((*curitem).qoperator.left as usize),
                arg,
                chkcond,
                &raw mut llocations,
            ) {
                return false;
            }
            if !TS_execute_locations_recurse(curitem.add(1), arg, chkcond, &raw mut rlocations) {
                return false;
            }
            *locations = list_concat(llocations, rlocations);
            true
        }

        OP_OR => {
            lmatch = TS_execute_locations_recurse(
                curitem.add((*curitem).qoperator.left as usize),
                arg,
                chkcond,
                &raw mut llocations,
            );
            rmatch =
                TS_execute_locations_recurse(curitem.add(1), arg, chkcond, &raw mut rlocations);
            if lmatch || rmatch {
                /*
                 * We generate an AND'able location struct from each
                 * combination of sub-matches, following the disjunctive law
                 * (A & B) | (C & D) = (A | C) & (A | D) & (B | C) & (B | D).
                 *
                 * However, if either input didn't produce locations (i.e., it
                 * failed or was a NOT), we must just return the other list.
                 */
                if llocations == NIL {
                    *locations = rlocations;
                } else if rlocations == NIL {
                    *locations = llocations;
                } else {
                    let mut ll: *mut ListCell;

                    foreach!(ll, llocations, {
                        let ldata: *mut ExecPhraseData = *lfirst(ll) as *mut ExecPhraseData;
                        let mut lr: *mut ListCell;

                        foreach!(lr, rlocations, {
                            let rdata: *mut ExecPhraseData = *lfirst(lr) as *mut ExecPhraseData;

                            data = palloc0_object::<ExecPhraseData>();
                            let _ = TS_phrase_output(
                                data,
                                ldata,
                                rdata,
                                TSPO_BOTH | TSPO_L_ONLY | TSPO_R_ONLY,
                                0,
                                0,
                                (*ldata).npos.wrapping_add((*rdata).npos),
                            );
                            /* Report the larger width, as explained above. */
                            (*data).width = Max((*ldata).width, (*rdata).width);
                            *locations = lappend(*locations, data as *mut c_void);
                        });
                    });
                }

                return true;
            }
            false
        }

        OP_PHRASE => {
            /* We can hand this off to TS_phrase_execute */
            data = palloc0_object::<ExecPhraseData>();
            if TS_phrase_execute(curitem, arg, TS_EXEC_EMPTY as uint32, chkcond, data) == TS_YES {
                if !(*data).negate {
                    *locations = list_make1(data);
                }
                return true;
            }
            pfree(data as *mut c_void);
            false
        }

        _ => {
            elog!(
                ERROR,
                "unrecognized operator: %d",
                (*curitem).qoperator.oper as c_int
            );
        }
    }

    /*
     * The C ends with "not reachable, but keep compiler quiet: return
     * false"; every arm above returns, so Rust has no statement to put here.
     */
}

/*
 * Detect whether a tsquery boolean expression requires any positive matches
 * to values shown in the tsquery.
 *
 * This is needed to know whether a GIN index search requires full index scan.
 * For example, 'x & !y' requires a match of x, so it's sufficient to scan
 * entries for x; but 'x | !y' could match rows containing neither x nor y.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tsquery_requires_match(curitem: *mut QueryItem) -> bool {
    pg_func!(tsquery_requires_match);
    /* since this function recurses, it could be driven to stack overflow */
    check_stack_depth();

    if (*curitem).type_ as c_int == QI_VAL {
        return true;
    }

    match (*curitem).qoperator.oper as c_int {
        OP_NOT => {
            /*
             * Assume there are no required matches underneath a NOT.  For
             * some cases with nested NOTs, we could prove there's a required
             * match, but it seems unlikely to be worth the trouble.
             */
            false
        }

        /*
         * OP_PHRASE: Treat OP_PHRASE as OP_AND here (it falls through to
         * OP_AND in the C)
         */
        OP_PHRASE | OP_AND => {
            /* If either side requires a match, we're good */
            if tsquery_requires_match(curitem.add((*curitem).qoperator.left as usize)) {
                true
            } else {
                tsquery_requires_match(curitem.add(1))
            }
        }

        OP_OR => {
            /* Both sides must require a match */
            if tsquery_requires_match(curitem.add((*curitem).qoperator.left as usize)) {
                tsquery_requires_match(curitem.add(1))
            } else {
                false
            }
        }

        _ => {
            elog!(
                ERROR,
                "unrecognized operator: %d",
                (*curitem).qoperator.oper as c_int
            );
        }
    }

    /*
     * The C ends with "not reachable, but keep compiler quiet: return
     * false"; every arm above returns.
     */
}

/*
 * boolean operations
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ts_match_qv(fcinfo: FunctionCallInfo) -> Datum {
    DirectFunctionCall2(
        ts_match_vq,
        PG_GETARG_DATUM(fcinfo, 1),
        PG_GETARG_DATUM(fcinfo, 0),
    )
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ts_match_vq(fcinfo: FunctionCallInfo) -> Datum {
    let val: TSVector = PG_GETARG_TSVECTOR(fcinfo, 0);
    let query: TSQuery = PG_GETARG_TSQUERY(fcinfo, 1);
    /* uninitialized in the C; every field is assigned before use */
    let mut chkval: CHKVAL = zeroed();
    let result: bool;

    /* empty query matches nothing */
    if (*query).size == 0 {
        PG_FREE_IF_COPY(fcinfo, val, 0);
        PG_FREE_IF_COPY(fcinfo, query, 1);
        return BoolGetDatum(false);
    }

    chkval.arrb = ARRPTR(val);
    chkval.arre = chkval.arrb.offset((*val).size as isize);
    chkval.values = STRPTR(val);
    chkval.operand = GETOPERAND(query);
    /* TS_EXEC_EMPTY is converted to the uint32 parameter */
    result = TS_execute(
        GETQUERY(query),
        (&raw mut chkval) as *mut c_void,
        TS_EXEC_EMPTY as uint32,
        Some(checkcondition_str),
    );

    PG_FREE_IF_COPY(fcinfo, val, 0);
    PG_FREE_IF_COPY(fcinfo, query, 1);
    BoolGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ts_match_tt(fcinfo: FunctionCallInfo) -> Datum {
    let vector: TSVector;
    let query: TSQuery;
    let res: bool;

    vector = DatumGetTSVector(DirectFunctionCall1(to_tsvector, PG_GETARG_DATUM(fcinfo, 0)));
    query = DatumGetTSQuery(DirectFunctionCall1(
        plainto_tsquery,
        PG_GETARG_DATUM(fcinfo, 1),
    ));

    res = DatumGetBool(DirectFunctionCall2(
        ts_match_vq,
        TSVectorGetDatum(vector),
        TSQueryGetDatum(query),
    ));

    pfree(vector as *mut c_void);
    pfree(query as *mut c_void);

    BoolGetDatum(res)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ts_match_tq(fcinfo: FunctionCallInfo) -> Datum {
    let vector: TSVector;
    let query: TSQuery = PG_GETARG_TSQUERY(fcinfo, 1);
    let res: bool;

    vector = DatumGetTSVector(DirectFunctionCall1(to_tsvector, PG_GETARG_DATUM(fcinfo, 0)));

    res = DatumGetBool(DirectFunctionCall2(
        ts_match_vq,
        TSVectorGetDatum(vector),
        TSQueryGetDatum(query),
    ));

    pfree(vector as *mut c_void);
    PG_FREE_IF_COPY(fcinfo, query, 1);

    BoolGetDatum(res)
}

/*
 * ts_stat statistic function support
 */

/*
 * Returns the number of positions in value 'wptr' within tsvector 'txt',
 * that have a weight equal to one of the weights in 'weight' bitmask.
 */
unsafe fn check_weight(txt: TSVector, wptr: *mut WordEntry, weight: int8) -> c_int {
    let mut len: c_int = POSDATALEN(txt, wptr);
    let mut num: c_int = 0;
    let mut ptr: *mut WordEntryPos = POSDATAPTR(txt, wptr);

    /* while (len--): len is not read after the loop */
    while len != 0 {
        len -= 1;
        /* the int8 weight is promoted to int */
        if (weight as c_int & (1 << WEP_GETWEIGHT(*ptr))) != 0 {
            num += 1;
        }
        ptr = ptr.add(1);
    }
    num
}

/*
 * #define compareStatWord(a,e,t)							\
 *	tsCompareString((a)->lexeme, (a)->lenlexeme,		\
 *					STRPTR(t) + (e)->pos, (e)->len,		\
 *					false)
 *
 * The uint32 lenlexeme is converted to int by the call; the bit-fields are
 * promoted to int.  The result is tsCompareString's int32.
 */
unsafe fn compareStatWord(a: *mut StatEntry, e: *mut WordEntry, t: TSVector) -> int32 {
    tsCompareString(
        (&raw mut (*a).lexeme).cast::<c_char>(),
        (*a).lenlexeme as c_int,
        STRPTR(t).offset(WordEntry::pos_raw(e) as c_int as isize),
        WordEntry::len_raw(e) as c_int,
        false,
    )
}

unsafe fn insertStatEntry(
    persistentContext: MemoryContext,
    stat: *mut TSVectorStat,
    txt: TSVector,
    off: uint32,
) {
    /* the uint32 offset is added to the pointer */
    let we: *mut WordEntry = ARRPTR(txt).add(off as usize);
    let mut node: *mut StatEntry = (*stat).root;
    let mut pnode: *mut StatEntry = null_mut();
    let n: c_int;
    let mut res: c_int = 0;
    let mut depth: uint32 = 1;

    if (*stat).weight == 0 {
        n = if WordEntry::haspos_raw(we) != 0 {
            POSDATALEN(txt, we)
        } else {
            1
        };
    } else {
        /* the int32 weight is converted to int8 by the call */
        n = if WordEntry::haspos_raw(we) != 0 {
            check_weight(txt, we, (*stat).weight as int8)
        } else {
            0
        };
    }

    if n == 0 {
        return; /* nothing to insert */
    }

    while !node.is_null() {
        res = compareStatWord(node, we, txt);

        if res == 0 {
            break;
        } else {
            pnode = node;
            node = if res < 0 { (*node).left } else { (*node).right };
        }
        depth = depth.wrapping_add(1);
    }

    if depth > (*stat).maxdepth {
        (*stat).maxdepth = depth;
    }

    if node.is_null() {
        /* size_t + int: the promoted bit-field is converted to size_t */
        node = MemoryContextAlloc(
            persistentContext,
            STATENTRYHDRSZ.wrapping_add(WordEntry::len_raw(we) as c_int as usize),
        ) as *mut StatEntry;
        (*node).right = null_mut();
        (*node).left = (*node).right;
        (*node).ndoc = 1;
        /* the int is converted to uint32 */
        (*node).nentry = n as uint32;
        /* the promoted bit-field is converted to uint32 */
        (*node).lenlexeme = WordEntry::len_raw(we) as c_int as uint32;
        /* the uint32 length is converted to size_t by the call */
        memcpy(
            (&raw mut (*node).lexeme) as *mut c_void,
            STRPTR(txt).offset(WordEntry::pos_raw(we) as c_int as isize) as *const c_void,
            (*node).lenlexeme as usize,
        );

        if pnode.is_null() {
            (*stat).root = node;
        } else if res < 0 {
            (*pnode).left = node;
        } else {
            (*pnode).right = node;
        }
    } else {
        (*node).ndoc = (*node).ndoc.wrapping_add(1);
        /* uint32 += int is computed in uint32 */
        (*node).nentry = (*node).nentry.wrapping_add(n as uint32);
    }
}

unsafe fn chooseNextStatEntry(
    persistentContext: MemoryContext,
    stat: *mut TSVectorStat,
    txt: TSVector,
    low: uint32,
    high: uint32,
    offset: uint32,
) {
    let mut pos: uint32;
    let middle: uint32 = low.wrapping_add(high) >> 1;

    pos = low.wrapping_add(middle) >> 1;
    /* the int32 size is converted to uint32 for the comparison */
    if low != middle && pos >= offset && pos.wrapping_sub(offset) < (*txt).size as uint32 {
        insertStatEntry(persistentContext, stat, txt, pos.wrapping_sub(offset));
    }
    /* uint32 + uint32 + int is computed in uint32 */
    pos = high.wrapping_add(middle).wrapping_add(1) >> 1;
    if middle.wrapping_add(1) != high
        && pos >= offset
        && pos.wrapping_sub(offset) < (*txt).size as uint32
    {
        insertStatEntry(persistentContext, stat, txt, pos.wrapping_sub(offset));
    }

    if low != middle {
        chooseNextStatEntry(persistentContext, stat, txt, low, middle, offset);
    }
    if high != middle.wrapping_add(1) {
        chooseNextStatEntry(
            persistentContext,
            stat,
            txt,
            middle.wrapping_add(1),
            high,
            offset,
        );
    }
}

/*
 * This is written like a custom aggregate function, because the
 * original plan was to do just that. Unfortunately, an aggregate function
 * can't return a set, so that plan was abandoned. If that limitation is
 * lifted in the future, ts_stat could be a real aggregate function so that
 * you could use it like this:
 *
 *	 SELECT ts_stat(vector_column) FROM vector_table;
 *
 *	where vector_column is a tsvector-type column in vector_table.
 */

unsafe fn ts_accum(
    persistentContext: MemoryContext,
    mut stat: *mut TSVectorStat,
    data: Datum,
) -> *mut TSVectorStat {
    let txt: TSVector = DatumGetTSVector(data);
    let mut i: uint32;
    let mut nbit: uint32 = 0;
    let offset: uint32;

    if stat.is_null() {
        /* Init in first */
        stat = MemoryContextAllocZero(persistentContext, size_of::<TSVectorStat>())
            as *mut TSVectorStat;
        (*stat).maxdepth = 1;
    }

    /* simple check of correctness */
    if txt.is_null() || (*txt).size == 0 {
        if !txt.is_null() && txt != DatumGetPointer(data) as TSVector {
            pfree(txt as *mut c_void);
        }
        return stat;
    }

    /* the int32 difference is converted to uint32 */
    i = ((*txt).size - 1) as uint32;
    /* for (; i > 0; i >>= 1) nbit++; */
    while i > 0 {
        nbit += 1;
        i >>= 1;
    }

    /* the int shift is converted to uint32 */
    nbit = (1 << nbit) as uint32;
    /* uint32 - int32 is computed in uint32 */
    offset = nbit.wrapping_sub((*txt).size as uint32) / 2;

    insertStatEntry(
        persistentContext,
        stat,
        txt,
        (nbit >> 1).wrapping_sub(offset),
    );
    chooseNextStatEntry(persistentContext, stat, txt, 0, nbit, offset);

    stat
}

unsafe fn ts_setup_firstcall(
    fcinfo: FunctionCallInfo,
    funcctx: *mut FuncCallContext,
    stat: *mut TSVectorStat,
) {
    pg_func!(ts_setup_firstcall);
    /* uninitialized in the C; filled in by get_call_result_type() */
    let mut tupdesc: TupleDesc = null_mut();
    let oldcontext: MemoryContext;
    let mut node: *mut StatEntry;

    (*funcctx).user_fctx = stat as *mut c_void;

    oldcontext = MemoryContextSwitchTo((*funcctx).multi_call_memory_ctx);

    /* uint32 + int is computed in uint32, then converted to Size */
    (*stat).stack = palloc0_array::<*mut StatEntry>((*stat).maxdepth.wrapping_add(1) as Size);
    (*stat).stackpos = 0;

    node = (*stat).root;
    /* find leftmost value */
    if node.is_null() {
        *(*stat).stack.add((*stat).stackpos as usize) = null_mut();
    } else {
        loop {
            *(*stat).stack.add((*stat).stackpos as usize) = node;
            if !(*node).left.is_null() {
                (*stat).stackpos += 1;
                node = (*node).left;
            } else {
                break;
            }
        }
    }
    Assert!((*stat).stackpos <= (*stat).maxdepth);

    if get_call_result_type(fcinfo, null_mut(), &raw mut tupdesc) != TYPEFUNC_COMPOSITE {
        elog!(ERROR, "return type must be a row type");
    }
    (*funcctx).tuple_desc = tupdesc;
    (*funcctx).attinmeta = TupleDescGetAttInMetadata(tupdesc);

    MemoryContextSwitchTo(oldcontext);
}

unsafe fn walkStatEntryTree(stat: *mut TSVectorStat) -> *mut StatEntry {
    let mut node: *mut StatEntry = *(*stat).stack.add((*stat).stackpos as usize);

    if node.is_null() {
        return null_mut();
    }

    if (*node).ndoc != 0 {
        /* return entry itself: we already was at left sublink */
        return node;
    } else if !(*node).right.is_null()
        && (*node).right != *(*stat).stack.add(((*stat).stackpos + 1) as usize)
    {
        /* go on right sublink */
        (*stat).stackpos += 1;
        node = (*node).right;

        /* find most-left value */
        loop {
            *(*stat).stack.add((*stat).stackpos as usize) = node;
            if !(*node).left.is_null() {
                (*stat).stackpos += 1;
                node = (*node).left;
            } else {
                break;
            }
        }
        Assert!((*stat).stackpos <= (*stat).maxdepth);
    } else {
        /* we already return all left subtree, itself and  right subtree */
        if (*stat).stackpos == 0 {
            return null_mut();
        }

        (*stat).stackpos -= 1;
        return walkStatEntryTree(stat);
    }

    node
}

unsafe fn ts_process_call(funcctx: *mut FuncCallContext) -> Datum {
    let st: *mut TSVectorStat;
    let entry: *mut StatEntry;

    st = (*funcctx).user_fctx as *mut TSVectorStat;

    entry = walkStatEntryTree(st);

    if !entry.is_null() {
        let result: Datum;
        /* uninitialized in the C; every element is set before use */
        let mut values: [*mut c_char; 3] = [null_mut(); 3];
        let mut ndoc: [c_char; 16] = [0; 16];
        let mut nentry: [c_char; 16] = [0; 16];
        let tuple: HeapTuple;

        /* uint32 + int is computed in uint32, then converted to Size */
        values[0] = palloc((*entry).lenlexeme.wrapping_add(1) as Size) as *mut c_char;
        memcpy(
            values[0] as *mut c_void,
            (&raw mut (*entry).lexeme) as *const c_void,
            (*entry).lenlexeme as usize,
        );
        *values[0].add((*entry).lenlexeme as usize) = 0;
        /* the uint32 is passed to %d, which reads it as an int */
        sprintf!(
            (&raw mut ndoc).cast::<c_char>(),
            "%d",
            (*entry).ndoc as c_int
        );
        values[1] = (&raw mut ndoc).cast::<c_char>();
        sprintf!(
            (&raw mut nentry).cast::<c_char>(),
            "%d",
            (*entry).nentry as c_int
        );
        values[2] = (&raw mut nentry).cast::<c_char>();

        tuple = BuildTupleFromCStrings(
            (*funcctx).attinmeta,
            (&raw mut values).cast::<*mut c_char>(),
        );
        result = HeapTupleGetDatum(tuple);

        pfree(values[0] as *mut c_void);

        /* mark entry as already visited */
        (*entry).ndoc = 0;

        return result;
    }

    0 as Datum
}

unsafe fn ts_stat_sql(
    persistentContext: MemoryContext,
    txt: *mut text,
    ws: *mut text,
) -> *mut TSVectorStat {
    pg_func!(ts_stat_sql);
    let query: *mut c_char = text_to_cstring(txt);
    let mut stat: *mut TSVectorStat;
    /* uninitialized in the C; set by each SPI_getbinval() before it is read */
    let mut isnull: bool = false;
    let portal: Portal;
    let plan: SPIPlanPtr;

    /* "if ((plan = SPI_prepare(...)) == NULL)" */
    plan = SPI_prepare(query, 0, null_mut());
    if plan.is_null() {
        /* internal error */
        elog!(ERROR, "SPI_prepare(\"%s\") failed", query);
    }

    portal = SPI_cursor_open(null_mut(), plan, null_mut(), null_mut(), true);
    if portal.is_null() {
        /* internal error */
        elog!(ERROR, "SPI_cursor_open(\"%s\") failed", query);
    }

    SPI_cursor_fetch(portal, true, 100);

    /* TSVECTOROID is converted to Oid by the call */
    if SPI_tuptable.is_null()
        || (*(*SPI_tuptable).tupdesc).natts != 1
        || !IsBinaryCoercible(
            SPI_gettypeid((*SPI_tuptable).tupdesc, 1),
            TSVECTOROID as Oid,
        )
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("ts_stat query must return one tsvector column")
        );
    }

    stat =
        MemoryContextAllocZero(persistentContext, size_of::<TSVectorStat>()) as *mut TSVectorStat;
    (*stat).maxdepth = 1;

    if !ws.is_null() {
        let mut buf: *mut c_char;
        let end: *const c_char;

        buf = VARDATA_ANY(ws);
        end = buf.add(VARSIZE_ANY_EXHDR(ws));
        while (buf as *const c_char) < end {
            let len: c_int = pg_mblen_range(buf, end);

            if len == 1 {
                /*
                 * The char is promoted to int and compared with ASCII
                 * character constants, so comparing its byte is the same.
                 */
                match *buf as c_uchar {
                    b'A' | b'a' => {
                        (*stat).weight |= 1 << 3;
                    }
                    b'B' | b'b' => {
                        (*stat).weight |= 1 << 2;
                    }
                    b'C' | b'c' => {
                        (*stat).weight |= 1 << 1;
                    }
                    b'D' | b'd' => {
                        (*stat).weight |= 1;
                    }
                    _ => {
                        (*stat).weight |= 0;
                    }
                }
            }
            buf = buf.offset(len as isize);
        }
    }

    while SPI_processed > 0 {
        let mut i: uint64;

        i = 0;
        while i < SPI_processed {
            let data: Datum = SPI_getbinval(
                *(*SPI_tuptable).vals.add(i as usize),
                (*SPI_tuptable).tupdesc,
                1,
                &raw mut isnull,
            );

            if !isnull {
                stat = ts_accum(persistentContext, stat, data);
            }
            i += 1;
        }

        SPI_freetuptable(SPI_tuptable);
        SPI_cursor_fetch(portal, true, 100);
    }

    SPI_freetuptable(SPI_tuptable);
    SPI_cursor_close(portal);
    SPI_freeplan(plan);
    pfree(query as *mut c_void);

    stat
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ts_stat1(fcinfo: FunctionCallInfo) -> Datum {
    let mut funcctx: *mut FuncCallContext;
    let result: Datum;

    if SRF_IS_FIRSTCALL(fcinfo) {
        let stat: *mut TSVectorStat;
        let txt: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);

        funcctx = SRF_FIRSTCALL_INIT(fcinfo);
        SPI_connect();
        stat = ts_stat_sql((*funcctx).multi_call_memory_ctx, txt, null_mut());
        PG_FREE_IF_COPY(fcinfo, txt, 0);
        ts_setup_firstcall(fcinfo, funcctx, stat);
        SPI_finish();
    }

    funcctx = SRF_PERCALL_SETUP(fcinfo);
    /* "if ((result = ts_process_call(funcctx)) != (Datum) 0)" */
    result = ts_process_call(funcctx);
    if result != 0 as Datum {
        SRF_RETURN_NEXT!(fcinfo, funcctx, result);
    }
    SRF_RETURN_DONE!(fcinfo, funcctx);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn ts_stat2(fcinfo: FunctionCallInfo) -> Datum {
    let mut funcctx: *mut FuncCallContext;
    let result: Datum;

    if SRF_IS_FIRSTCALL(fcinfo) {
        let stat: *mut TSVectorStat;
        let txt: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
        let ws: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);

        funcctx = SRF_FIRSTCALL_INIT(fcinfo);
        SPI_connect();
        stat = ts_stat_sql((*funcctx).multi_call_memory_ctx, txt, ws);
        PG_FREE_IF_COPY(fcinfo, txt, 0);
        PG_FREE_IF_COPY(fcinfo, ws, 1);
        ts_setup_firstcall(fcinfo, funcctx, stat);
        SPI_finish();
    }

    funcctx = SRF_PERCALL_SETUP(fcinfo);
    result = ts_process_call(funcctx);
    if result != 0 as Datum {
        SRF_RETURN_NEXT!(fcinfo, funcctx, result);
    }
    SRF_RETURN_DONE!(fcinfo, funcctx);
}

/*
 * Triggers for automatic update of a tsvector column from text column(s)
 *
 * Trigger arguments are either
 *		name of tsvector col, name of tsconfig to use, name(s) of text col(s)
 *		name of tsvector col, name of regconfig col, name(s) of text col(s)
 * ie, tsconfig can either be specified by name, or indirectly as the
 * contents of a regconfig field in the row.  If the name is used, it must
 * be explicitly schema-qualified.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tsvector_update_trigger_byid(fcinfo: FunctionCallInfo) -> Datum {
    tsvector_update_trigger(fcinfo, false)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn tsvector_update_trigger_bycolumn(fcinfo: FunctionCallInfo) -> Datum {
    tsvector_update_trigger(fcinfo, true)
}

unsafe fn tsvector_update_trigger(fcinfo: FunctionCallInfo, config_column: bool) -> Datum {
    pg_func!(tsvector_update_trigger);
    let trigdata: *mut TriggerData;
    let trigger: *mut Trigger;
    let rel: Relation;
    let mut rettuple: HeapTuple;
    let tsvector_attr_num: c_int;
    let mut i: c_int;
    /* uninitialized in the C; every field is assigned before use */
    let mut prs: ParsedText = zeroed();
    let mut datum: Datum;
    /* uninitialized in the C; set by each SPI_getbinval() before it is read */
    let mut isnull: bool = false;
    let mut txt: *mut text;
    let cfgId: Oid;
    let mut update_needed: bool;

    /*
     * The C initializes rettuple to NULL; every path below assigns it or
     * raises an error before it is read, so the port declares it without.
     */

    /* Check call context */
    if !CALLED_AS_TRIGGER(fcinfo) {
        /* internal error */
        elog!(
            ERROR,
            "tsvector_update_trigger: not fired by trigger manager"
        );
    }

    trigdata = (*fcinfo).context as *mut TriggerData;
    if TRIGGER_FIRED_FOR_ROW((*trigdata).tg_event) == 0 {
        elog!(ERROR, "tsvector_update_trigger: must be fired for row");
    }
    if !TRIGGER_FIRED_BEFORE((*trigdata).tg_event) {
        elog!(ERROR, "tsvector_update_trigger: must be fired BEFORE event");
    }

    if TRIGGER_FIRED_BY_INSERT((*trigdata).tg_event) {
        rettuple = (*trigdata).tg_trigtuple;
        update_needed = true;
    } else if TRIGGER_FIRED_BY_UPDATE((*trigdata).tg_event) {
        rettuple = (*trigdata).tg_newtuple;
        update_needed = false; /* computed below */
    } else {
        elog!(
            ERROR,
            "tsvector_update_trigger: must be fired for INSERT or UPDATE"
        );
    }

    trigger = (*trigdata).tg_trigger;
    rel = (*trigdata).tg_relation;

    /* the int16 is promoted to int */
    if ((*trigger).tgnargs as c_int) < 3 {
        elog!(
            ERROR,
            "tsvector_update_trigger: arguments must be tsvector_field, ts_config, text_field1, ...)"
        );
    }

    /* Find the target tsvector column */
    tsvector_attr_num = SPI_fnumber((*rel).rd_att, *(*trigger).tgargs.add(0));
    if tsvector_attr_num == SPI_ERROR_NOATTRIBUTE {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_COLUMN),
            errmsg!(
                "tsvector column \"%s\" does not exist",
                *(*trigger).tgargs.add(0)
            )
        );
    }
    /* This will effectively reject system columns, so no separate test: */
    /* TSVECTOROID is converted to Oid by the call */
    if !IsBinaryCoercible(
        SPI_gettypeid((*rel).rd_att, tsvector_attr_num),
        TSVECTOROID as Oid,
    ) {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATATYPE_MISMATCH),
            errmsg!(
                "column \"%s\" is not of tsvector type",
                *(*trigger).tgargs.add(0)
            )
        );
    }

    /* Find the configuration to use */
    if config_column {
        let config_attr_num: c_int;

        config_attr_num = SPI_fnumber((*rel).rd_att, *(*trigger).tgargs.add(1));
        if config_attr_num == SPI_ERROR_NOATTRIBUTE {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_COLUMN),
                errmsg!(
                    "configuration column \"%s\" does not exist",
                    *(*trigger).tgargs.add(1)
                )
            );
        }
        if !IsBinaryCoercible(
            SPI_gettypeid((*rel).rd_att, config_attr_num),
            REGCONFIGOID as Oid,
        ) {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATATYPE_MISMATCH),
                errmsg!(
                    "column \"%s\" is not of regconfig type",
                    *(*trigger).tgargs.add(1)
                )
            );
        }

        datum = SPI_getbinval(rettuple, (*rel).rd_att, config_attr_num, &raw mut isnull);
        if isnull {
            ereport!(
                ERROR,
                errcode(ERRCODE_NULL_VALUE_NOT_ALLOWED),
                errmsg!(
                    "configuration column \"%s\" must not be null",
                    *(*trigger).tgargs.add(1)
                )
            );
        }
        cfgId = DatumGetObjectId(datum);
    } else {
        let names: *mut List;

        names = stringToQualifiedNameList(*(*trigger).tgargs.add(1), null_mut());
        /* require a schema so that results are not search path dependent */
        if list_length(names) < 2 {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!(
                    "text search configuration name \"%s\" must be schema-qualified",
                    *(*trigger).tgargs.add(1)
                )
            );
        }
        cfgId = get_ts_config_oid(names, false);
    }

    /* initialize parse state */
    prs.lenwords = 32;
    prs.curwords = 0;
    prs.pos = 0;
    /* the int32 count is converted to Size by the call */
    prs.words = palloc_array::<ParsedWord>(prs.lenwords as Size);

    /* find all words in indexable column(s) */
    i = 2;
    while i < (*trigger).tgnargs as c_int {
        let numattr: c_int;

        numattr = SPI_fnumber((*rel).rd_att, *(*trigger).tgargs.offset(i as isize));
        if numattr == SPI_ERROR_NOATTRIBUTE {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_COLUMN),
                errmsg!(
                    "column \"%s\" does not exist",
                    *(*trigger).tgargs.offset(i as isize)
                )
            );
        }
        /* TEXTOID is converted to Oid by the call */
        if !IsBinaryCoercible(SPI_gettypeid((*rel).rd_att, numattr), TEXTOID as Oid) {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATATYPE_MISMATCH),
                errmsg!(
                    "column \"%s\" is not of a character type",
                    *(*trigger).tgargs.offset(i as isize)
                )
            );
        }

        if bms_is_member(
            numattr - FirstLowInvalidHeapAttributeNumber,
            (*trigdata).tg_updatedcols,
        ) {
            update_needed = true;
        }

        datum = SPI_getbinval(rettuple, (*rel).rd_att, numattr, &raw mut isnull);
        if isnull {
            i += 1;
            continue;
        }

        txt = DatumGetTextPP(datum);

        /* the Size length is converted to int32 by the call */
        parsetext(
            cfgId,
            &raw mut prs,
            VARDATA_ANY(txt),
            VARSIZE_ANY_EXHDR(txt) as int32,
        );

        if txt != DatumGetPointer(datum) as *mut text {
            pfree(txt as *mut c_void);
        }
        i += 1;
    }

    if update_needed {
        /* make tsvector value */
        datum = TSVectorGetDatum(make_tsvector(&raw mut prs));
        isnull = false;

        /* and insert it into tuple */
        rettuple = heap_modify_tuple_by_cols(
            rettuple,
            (*rel).rd_att,
            1,
            &raw const tsvector_attr_num,
            &raw const datum,
            &raw const isnull,
        );

        pfree(DatumGetPointer(datum));
    }

    PointerGetDatum(rettuple)
}
