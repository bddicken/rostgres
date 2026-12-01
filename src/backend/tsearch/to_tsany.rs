/*-------------------------------------------------------------------------
 *
 * to_tsany.rs
 *		to_ts* function definitions
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 *
 *
 * IDENTIFICATION
 *	  src/backend/tsearch/to_tsany.rs
 *
 * Ported from to_tsany.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::size_of;
use core::ptr::null_mut;

use pg_sys::libc::{memcpy, strncmp};
use pg_sys::*;

pg_check_decl!(get_current_ts_config(_));
pg_check_decl!(make_tsvector(_));
pg_check_decl!(to_tsvector_byid(_));
pg_check_decl!(to_tsvector(_));
pg_check_decl!(jsonb_string_to_tsvector_byid(_));
pg_check_decl!(jsonb_string_to_tsvector(_));
pg_check_decl!(jsonb_to_tsvector_byid(_));
pg_check_decl!(jsonb_to_tsvector(_));
pg_check_decl!(json_string_to_tsvector_byid(_));
pg_check_decl!(json_string_to_tsvector(_));
pg_check_decl!(json_to_tsvector_byid(_));
pg_check_decl!(json_to_tsvector(_));
pg_check_decl!(to_tsquery_byid(_));
pg_check_decl!(to_tsquery(_));
pg_check_decl!(plainto_tsquery_byid(_));
pg_check_decl!(plainto_tsquery(_));
pg_check_decl!(phraseto_tsquery_byid(_));
pg_check_decl!(phraseto_tsquery(_));
pg_check_decl!(websearch_to_tsquery_byid(_));
pg_check_decl!(websearch_to_tsquery(_));

/*
 * Opaque data structure, which is passed by parse_tsquery() to pushval_morph().
 */
#[repr(C)]
struct MorphOpaque {
    cfg_id: Oid,

    /*
     * Single tsquery morph could be parsed into multiple words.  When these
     * words reside in adjacent positions, they are connected using this
     * operator.  Usually, that is OP_PHRASE, which requires word positions of
     * a complex morph to exactly match the tsvector.
     */
    qoperator: c_int,
}

#[repr(C)]
struct TSVectorBuildState {
    prs: *mut ParsedText,
    cfgId: Oid,
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_current_ts_config(_fcinfo: FunctionCallInfo) -> Datum {
    ObjectIdGetDatum(getTSCurrentConfig(true))
}

/*
 * to_tsvector
 */
/*
 * Static in the C, but passed to qsort() as a C function pointer, so it has
 * the C ABI.
 */
unsafe extern "C" fn compareWORD(a: *const c_void, b: *const c_void) -> c_int {
    let mut res: c_int;
    let a: *const ParsedWord = a as *const ParsedWord;
    let b: *const ParsedWord = b as *const ParsedWord;

    /* the uint16 lengths are promoted to int; the int32 result is an int */
    res = tsCompareString(
        (*a).word,
        (*a).len as c_int,
        (*b).word,
        (*b).len as c_int,
        false,
    );

    if res == 0 {
        if (*a).pos.pos == (*b).pos.pos {
            return 0;
        }

        res = if (*a).pos.pos > (*b).pos.pos { 1 } else { -1 };
    }

    res
}

unsafe fn uniqueWORD(a: *mut ParsedWord, l: int32) -> c_int {
    let mut ptr: *mut ParsedWord;
    let mut res: *mut ParsedWord;
    let mut tmppos: c_int;

    if l == 1 {
        /* the uint16 is promoted to int */
        tmppos = LIMITPOS((*a).pos.pos as c_int);
        (*a).alen = 2;
        (*a).pos.apos = palloc_array::<uint16>((*a).alen as Size);
        *(*a).pos.apos.add(0) = 1;
        /* the int is converted to uint16 */
        *(*a).pos.apos.add(1) = tmppos as uint16;
        return l;
    }

    res = a;
    ptr = a.add(1);

    /*
     * Sort words with its positions
     */
    /* the int32 count is converted to size_t by the call */
    qsort(a, l as usize, size_of::<ParsedWord>(), compareWORD);

    /*
     * Initialize first word and its first position
     */
    tmppos = LIMITPOS((*a).pos.pos as c_int);
    (*a).alen = 2;
    (*a).pos.apos = palloc_array::<uint16>((*a).alen as Size);
    *(*a).pos.apos.add(0) = 1;
    *(*a).pos.apos.add(1) = tmppos as uint16;

    /*
     * Summarize position information for each word
     */
    /* the int32 is converted to ptrdiff_t for the comparison */
    while ptr.offset_from(a) < l as isize {
        /* the uint16 length is converted to size_t by the call */
        if !((*ptr).len == (*res).len
            && strncmp((*ptr).word, (*res).word, (*res).len as usize) == 0)
        {
            /*
             * Got a new word, so put it in result
             */
            res = res.add(1);
            (*res).len = (*ptr).len;
            (*res).word = (*ptr).word;
            tmppos = LIMITPOS((*ptr).pos.pos as c_int);
            (*res).alen = 2;
            (*res).pos.apos = palloc_array::<uint16>((*res).alen as Size);
            *(*res).pos.apos.add(0) = 1;
            *(*res).pos.apos.add(1) = tmppos as uint16;
        } else {
            /*
             * The word already exists, so adjust position information. But
             * before we should check size of position's array, max allowed
             * value for position and uniqueness of position
             */
            pfree((*ptr).word as *mut c_void);
            /* the uint16 values are promoted to int */
            let apos: *mut uint16 = (*res).pos.apos;
            if (*apos.add(0) as c_int) < MAXNUMPOS - 1
                && *apos.add(*apos.add(0) as usize) as c_int != MAXENTRYPOS - 1
                && *apos.add(*apos.add(0) as usize) as c_int != LIMITPOS((*ptr).pos.pos as c_int)
            {
                if *(*res).pos.apos.add(0) as c_int + 1 >= (*res).alen as c_int {
                    /* computed in int, stored back into the uint16 */
                    (*res).alen = ((*res).alen as c_int * 2) as uint16;
                    (*res).pos.apos = repalloc_array((*res).pos.apos, (*res).alen as Size);
                }
                let apos: *mut uint16 = (*res).pos.apos;
                if *apos.add(0) == 0
                    || *apos.add(*apos.add(0) as usize) as c_int
                        != LIMITPOS((*ptr).pos.pos as c_int)
                {
                    *apos.add(*apos.add(0) as usize + 1) =
                        LIMITPOS((*ptr).pos.pos as c_int) as uint16;
                    *apos.add(0) += 1;
                }
            }
        }
        ptr = ptr.add(1);
    }

    /* the ptrdiff_t is converted to int */
    res.add(1).offset_from(a) as c_int
}

/*
 * make value of tsvector, given parsed text
 *
 * Note: frees prs->words and subsidiary data.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn make_tsvector(prs: *mut ParsedText) -> TSVector {
    pg_func!(make_tsvector);
    let mut i: c_int;
    let mut j: c_int;
    let mut lenstr: usize = 0;
    let totallen: usize;
    let in_: TSVector;
    let mut ptr: *mut WordEntry;
    let str: *mut c_char;
    let mut stroff: c_int;

    /* Merge duplicate words */
    if (*prs).curwords > 0 {
        (*prs).curwords = uniqueWORD((*prs).words, (*prs).curwords);
    }

    /*
     * Determine space needed.  Since what we are calculating is equivalent to
     * the size of a portion of the input data structure, lenstr surely can't
     * overflow size_t.
     */
    i = 0;
    while i < (*prs).curwords {
        let w: *mut ParsedWord = (*prs).words.offset(i as isize);
        /* the uint16 is converted to int */
        let toklen: c_int = (*w).len as c_int;

        /* Double-check that caller passed only lexemes of valid lengths */
        if toklen <= 0 || toklen > MAXSTRLEN {
            ereport!(
                ERROR,
                errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
                errmsg!(
                    "lexeme is too long for tsvector (%zu bytes, max %zu bytes)",
                    toklen as usize,
                    MAXSTRLEN as usize
                )
            );
        }
        /* the int is converted to size_t */
        lenstr = lenstr.wrapping_add(toklen as usize);
        if (*w).alen != 0 {
            lenstr = SHORTALIGN(lenstr);
            /* the uint16 is promoted to int, then converted to size_t */
            lenstr = lenstr.wrapping_add(size_of::<uint16>().wrapping_add(
                (*(*w).pos.apos.add(0) as c_int as usize).wrapping_mul(size_of::<WordEntryPos>()),
            ));
        }
        i += 1;
    }

    /* MAXSTRPOS is converted to size_t */
    if lenstr > MAXSTRPOS as usize {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
            errmsg!(
                "string is too long for tsvector (%zu bytes, max %zu bytes)",
                lenstr,
                MAXSTRPOS as usize
            )
        );
    }

    /* the int32 count is converted to size_t */
    totallen = CALCDATASIZE((*prs).curwords as usize, lenstr);
    in_ = palloc0(totallen) as TSVector;
    SET_VARSIZE(in_, totallen);
    (*in_).size = (*prs).curwords;

    ptr = ARRPTR(in_);
    str = STRPTR(in_);
    stroff = 0;
    i = 0;
    while i < (*prs).curwords {
        let w: *mut ParsedWord = (*prs).words.offset(i as isize);

        /* the uint16 and the int are converted to the bit-fields */
        WordEntry::set_len_raw(ptr, (*w).len as uint32);
        WordEntry::set_pos_raw(ptr, stroff as uint32);
        memcpy(
            str.offset(stroff as isize) as *mut c_void,
            (*w).word as *const c_void,
            (*w).len as usize,
        );
        stroff = stroff.wrapping_add((*w).len as c_int);
        pfree((*w).word as *mut c_void);
        if (*w).alen != 0 {
            let k: c_int = *(*w).pos.apos.add(0) as c_int;
            let wptr: *mut WordEntryPos;

            if k > 0xFFFF {
                elog!(ERROR, "positions array too long");
            }

            WordEntry::set_haspos_raw(ptr, 1);
            /* the int is converted to uintptr_t and the result back */
            stroff = SHORTALIGN(stroff as usize) as c_int;
            *(str.offset(stroff as isize) as *mut uint16) = k as uint16;
            wptr = POSDATAPTR(in_, ptr);
            j = 0;
            while j < k {
                WEP_SETWEIGHT(wptr.offset(j as isize), 0);
                /* the uint16 is promoted to int */
                WEP_SETPOS(
                    wptr.offset(j as isize),
                    *(*w).pos.apos.offset((j + 1) as isize) as c_int,
                );
                j += 1;
            }
            /* int += size_t is computed in size_t and converted back */
            stroff = (stroff as usize).wrapping_add(
                size_of::<uint16>()
                    .wrapping_add((k as usize).wrapping_mul(size_of::<WordEntryPos>())),
            ) as c_int;
            pfree((*w).pos.apos as *mut c_void);
        } else {
            WordEntry::set_haspos_raw(ptr, 0);
        }
        ptr = ptr.add(1);
        i += 1;
    }

    if !(*prs).words.is_null() {
        pfree((*prs).words as *mut c_void);
    }

    in_
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn to_tsvector_byid(fcinfo: FunctionCallInfo) -> Datum {
    let cfgId: Oid = PG_GETARG_OID(fcinfo, 0);
    let in_: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    /* uninitialized in the C; every field is assigned below */
    let mut prs: ParsedText = core::mem::zeroed();
    let out: TSVector;

    /* the size_t quotient is converted to int32 */
    prs.lenwords = (VARSIZE_ANY_EXHDR(in_) / 6) as int32; /* just estimation of word's
     * number */
    if prs.lenwords < 2 {
        prs.lenwords = 2;
    } else if prs.lenwords as usize > MaxAllocSize / size_of::<ParsedWord>() {
        /* the int32 is converted to size_t for the comparison, and back */
        prs.lenwords = (MaxAllocSize / size_of::<ParsedWord>()) as int32;
    }
    prs.curwords = 0;
    prs.pos = 0;
    prs.words = palloc_array::<ParsedWord>(prs.lenwords as Size);

    /* the size_t length is converted to int32 by the call */
    parsetext(
        cfgId,
        &raw mut prs,
        VARDATA_ANY(in_),
        VARSIZE_ANY_EXHDR(in_) as int32,
    );

    PG_FREE_IF_COPY(fcinfo, in_, 1);

    out = make_tsvector(&raw mut prs);

    TSVectorGetDatum(out)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn to_tsvector(fcinfo: FunctionCallInfo) -> Datum {
    let in_: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let cfgId: Oid;

    cfgId = getTSCurrentConfig(true);
    DirectFunctionCall2(
        to_tsvector_byid,
        ObjectIdGetDatum(cfgId),
        PointerGetDatum(in_),
    )
}

/*
 * Worker function for jsonb(_string)_to_tsvector(_byid)
 */
unsafe fn jsonb_to_tsvector_worker(cfgId: Oid, jb: *mut Jsonb, flags: uint32) -> TSVector {
    /* uninitialized in the C; both fields are assigned below */
    let mut state: TSVectorBuildState = core::mem::zeroed();
    /* uninitialized in the C; lenwords and pos are set by add_to_tsvector() */
    let mut prs: ParsedText = core::mem::zeroed();

    prs.words = null_mut();
    prs.curwords = 0;
    state.prs = &raw mut prs;
    state.cfgId = cfgId;

    iterate_jsonb_values(
        jb,
        flags,
        &raw mut state as *mut c_void,
        Some(add_to_tsvector),
    );

    make_tsvector(&raw mut prs)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonb_string_to_tsvector_byid(fcinfo: FunctionCallInfo) -> Datum {
    let cfgId: Oid = PG_GETARG_OID(fcinfo, 0);
    let jb: *mut Jsonb = PG_GETARG_JSONB_P(fcinfo, 1);
    let result: TSVector;

    /* the enum constant is converted to uint32 by the call */
    result = jsonb_to_tsvector_worker(cfgId, jb, jtiString as uint32);
    PG_FREE_IF_COPY(fcinfo, jb, 1);

    TSVectorGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonb_string_to_tsvector(fcinfo: FunctionCallInfo) -> Datum {
    let jb: *mut Jsonb = PG_GETARG_JSONB_P(fcinfo, 0);
    let cfgId: Oid;
    let result: TSVector;

    cfgId = getTSCurrentConfig(true);
    result = jsonb_to_tsvector_worker(cfgId, jb, jtiString as uint32);
    PG_FREE_IF_COPY(fcinfo, jb, 0);

    TSVectorGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonb_to_tsvector_byid(fcinfo: FunctionCallInfo) -> Datum {
    let cfgId: Oid = PG_GETARG_OID(fcinfo, 0);
    let jb: *mut Jsonb = PG_GETARG_JSONB_P(fcinfo, 1);
    let jbFlags: *mut Jsonb = PG_GETARG_JSONB_P(fcinfo, 2);
    let result: TSVector;
    let flags: uint32 = parse_jsonb_index_flags(jbFlags);

    result = jsonb_to_tsvector_worker(cfgId, jb, flags);
    PG_FREE_IF_COPY(fcinfo, jb, 1);
    PG_FREE_IF_COPY(fcinfo, jbFlags, 2);

    TSVectorGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn jsonb_to_tsvector(fcinfo: FunctionCallInfo) -> Datum {
    let jb: *mut Jsonb = PG_GETARG_JSONB_P(fcinfo, 0);
    let jbFlags: *mut Jsonb = PG_GETARG_JSONB_P(fcinfo, 1);
    let cfgId: Oid;
    let result: TSVector;
    let flags: uint32 = parse_jsonb_index_flags(jbFlags);

    cfgId = getTSCurrentConfig(true);
    result = jsonb_to_tsvector_worker(cfgId, jb, flags);
    PG_FREE_IF_COPY(fcinfo, jb, 0);
    PG_FREE_IF_COPY(fcinfo, jbFlags, 1);

    TSVectorGetDatum(result)
}

/*
 * Worker function for json(_string)_to_tsvector(_byid)
 */
unsafe fn json_to_tsvector_worker(cfgId: Oid, json: *mut text, flags: uint32) -> TSVector {
    /* uninitialized in the C; both fields are assigned below */
    let mut state: TSVectorBuildState = core::mem::zeroed();
    /* uninitialized in the C; lenwords and pos are set by add_to_tsvector() */
    let mut prs: ParsedText = core::mem::zeroed();

    prs.words = null_mut();
    prs.curwords = 0;
    state.prs = &raw mut prs;
    state.cfgId = cfgId;

    iterate_json_values(
        json,
        flags,
        &raw mut state as *mut c_void,
        Some(add_to_tsvector),
    );

    make_tsvector(&raw mut prs)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn json_string_to_tsvector_byid(fcinfo: FunctionCallInfo) -> Datum {
    let cfgId: Oid = PG_GETARG_OID(fcinfo, 0);
    let json: *mut text = PG_GETARG_TEXT_P(fcinfo, 1);
    let result: TSVector;

    result = json_to_tsvector_worker(cfgId, json, jtiString as uint32);
    PG_FREE_IF_COPY(fcinfo, json, 1);

    TSVectorGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn json_string_to_tsvector(fcinfo: FunctionCallInfo) -> Datum {
    let json: *mut text = PG_GETARG_TEXT_P(fcinfo, 0);
    let cfgId: Oid;
    let result: TSVector;

    cfgId = getTSCurrentConfig(true);
    result = json_to_tsvector_worker(cfgId, json, jtiString as uint32);
    PG_FREE_IF_COPY(fcinfo, json, 0);

    TSVectorGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn json_to_tsvector_byid(fcinfo: FunctionCallInfo) -> Datum {
    let cfgId: Oid = PG_GETARG_OID(fcinfo, 0);
    let json: *mut text = PG_GETARG_TEXT_P(fcinfo, 1);
    let jbFlags: *mut Jsonb = PG_GETARG_JSONB_P(fcinfo, 2);
    let result: TSVector;
    let flags: uint32 = parse_jsonb_index_flags(jbFlags);

    result = json_to_tsvector_worker(cfgId, json, flags);
    PG_FREE_IF_COPY(fcinfo, json, 1);
    PG_FREE_IF_COPY(fcinfo, jbFlags, 2);

    TSVectorGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn json_to_tsvector(fcinfo: FunctionCallInfo) -> Datum {
    let json: *mut text = PG_GETARG_TEXT_P(fcinfo, 0);
    let jbFlags: *mut Jsonb = PG_GETARG_JSONB_P(fcinfo, 1);
    let cfgId: Oid;
    let result: TSVector;
    let flags: uint32 = parse_jsonb_index_flags(jbFlags);

    cfgId = getTSCurrentConfig(true);
    result = json_to_tsvector_worker(cfgId, json, flags);
    PG_FREE_IF_COPY(fcinfo, json, 0);
    PG_FREE_IF_COPY(fcinfo, jbFlags, 1);

    TSVectorGetDatum(result)
}

/*
 * Parse lexemes in an element of a json(b) value, add to TSVectorBuildState.
 */
/*
 * Static in the C, but passed to iterate_json(b)_values() as a
 * JsonIterateStringValuesAction, a C function pointer, so it has the C ABI.
 */
unsafe extern "C" fn add_to_tsvector(
    _state: *mut c_void,
    elem_value: *mut c_char,
    elem_len: c_int,
) {
    let state: *mut TSVectorBuildState = _state as *mut TSVectorBuildState;
    let prs: *mut ParsedText = (*state).prs;
    let prevwords: int32;

    if (*prs).words.is_null() {
        /*
         * First time through: initialize words array to a reasonable size.
         * (parsetext() will realloc it bigger as needed.)
         */
        (*prs).lenwords = 16;
        (*prs).words = palloc_array::<ParsedWord>((*prs).lenwords as Size);
        (*prs).curwords = 0;
        (*prs).pos = 0;
    }

    prevwords = (*prs).curwords;

    parsetext((*state).cfgId, prs, elem_value, elem_len);

    /*
     * If we extracted any words from this JSON element, advance pos to create
     * an artificial break between elements.  This is because we don't want
     * phrase searches to think that the last word in this element is adjacent
     * to the first word in the next one.
     */
    if (*prs).curwords > prevwords {
        (*prs).pos = (*prs).pos.wrapping_add(1);
    }
}

/*
 * to_tsquery
 */

/*
 * This function is used for morph parsing.
 *
 * The value is passed to parsetext which will call the right dictionary to
 * lexize the word. If it turns out to be a stopword, we push a QI_VALSTOP
 * to the stack.
 *
 * All words belonging to the same variant are pushed as an ANDed list,
 * and different variants are ORed together.
 */
/*
 * Static in the C, but passed to parse_tsquery() as a PushFunction, a C
 * function pointer, so it has the C ABI.
 */
unsafe extern "C" fn pushval_morph(
    opaque: *mut c_void,
    state: pg_sys::TSQueryParserState,
    strval: *mut c_char,
    lenval: c_int,
    weight: int16,
    prefix: bool,
) {
    let mut count: int32 = 0;
    /* uninitialized in the C; every field is assigned below */
    let mut prs: ParsedText = core::mem::zeroed();
    let mut variant: uint32;
    let mut pos: uint32 = 0;
    let mut cntvar: uint32;
    let mut cntpos: uint32 = 0;
    let mut cnt: uint32;
    let data: *mut MorphOpaque = opaque as *mut MorphOpaque;

    prs.lenwords = 4;
    prs.curwords = 0;
    prs.pos = 0;
    prs.words = palloc_array::<ParsedWord>(prs.lenwords as Size);

    parsetext((*data).cfg_id, &raw mut prs, strval, lenval);

    if prs.curwords > 0 {
        while count < prs.curwords {
            /*
             * Were any stop words removed? If so, fill empty positions with
             * placeholders linked by an appropriate operator.
             */
            /* the uint16 position is converted to uint32 for the comparison */
            if pos > 0
                && pos.wrapping_add(1) < (*prs.words.offset(count as isize)).pos.pos as uint32
            {
                while pos.wrapping_add(1) < (*prs.words.offset(count as isize)).pos.pos as uint32 {
                    /* put placeholders for each missing stop word */
                    pushStop(state);
                    if cntpos != 0 {
                        /* the int is converted to int8 by the call */
                        pushOperator(state, (*data).qoperator as int8, 1);
                    }
                    cntpos = cntpos.wrapping_add(1);
                    pos = pos.wrapping_add(1);
                }
            }

            /* save current word's position */
            pos = (*prs.words.offset(count as isize)).pos.pos as uint32;

            /* Go through all variants obtained from this token */
            cntvar = 0;
            while count < prs.curwords
                && pos == (*prs.words.offset(count as isize)).pos.pos as uint32
            {
                variant = (*prs.words.offset(count as isize)).nvariant as uint32;

                /* Push all words belonging to the same variant */
                cnt = 0;
                while count < prs.curwords
                    && pos == (*prs.words.offset(count as isize)).pos.pos as uint32
                    && variant == (*prs.words.offset(count as isize)).nvariant as uint32
                {
                    let w: *mut ParsedWord = prs.words.offset(count as isize);

                    /* the uint16 length is converted to int by the call */
                    pushValue(
                        state,
                        (*w).word,
                        (*w).len as c_int,
                        weight,
                        ((*w).flags as c_int & TSL_PREFIX) != 0 || prefix,
                    );
                    pfree((*w).word as *mut c_void);
                    if cnt != 0 {
                        pushOperator(state, OP_AND as int8, 0);
                    }
                    cnt = cnt.wrapping_add(1);
                    count += 1;
                }

                if cntvar != 0 {
                    pushOperator(state, OP_OR as int8, 0);
                }
                cntvar = cntvar.wrapping_add(1);
            }

            if cntpos != 0 {
                /* distance may be useful */
                pushOperator(state, (*data).qoperator as int8, 1);
            }

            cntpos = cntpos.wrapping_add(1);
        }

        pfree(prs.words as *mut c_void);
    } else {
        pushStop(state);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn to_tsquery_byid(fcinfo: FunctionCallInfo) -> Datum {
    let in_: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let query: TSQuery;
    /* uninitialized in the C; both fields are assigned below */
    let mut data: MorphOpaque = MorphOpaque {
        cfg_id: 0,
        qoperator: 0,
    };

    data.cfg_id = PG_GETARG_OID(fcinfo, 0);

    /*
     * Passing OP_PHRASE as a qoperator makes tsquery require matching of word
     * positions of a complex morph exactly match the tsvector.  Also, when
     * the complex morphs are connected with OP_PHRASE operator, we connect
     * all their words into the OP_PHRASE sequence.
     */
    data.qoperator = OP_PHRASE;

    query = parse_tsquery(
        text_to_cstring(in_),
        Some(pushval_morph),
        &raw mut data as *mut c_void,
        0,
        null_mut(),
    );

    TSQueryGetDatum(query)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn to_tsquery(fcinfo: FunctionCallInfo) -> Datum {
    let in_: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let cfgId: Oid;

    cfgId = getTSCurrentConfig(true);
    DirectFunctionCall2(
        to_tsquery_byid,
        ObjectIdGetDatum(cfgId),
        PointerGetDatum(in_),
    )
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn plainto_tsquery_byid(fcinfo: FunctionCallInfo) -> Datum {
    let in_: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let query: TSQuery;
    /* uninitialized in the C; both fields are assigned below */
    let mut data: MorphOpaque = MorphOpaque {
        cfg_id: 0,
        qoperator: 0,
    };

    data.cfg_id = PG_GETARG_OID(fcinfo, 0);

    /*
     * parse_tsquery() with P_TSQ_PLAIN flag takes the whole input text as a
     * single morph.  Passing OP_PHRASE as a qoperator makes tsquery require
     * matching of all words independently on their positions.
     */
    data.qoperator = OP_AND;

    query = parse_tsquery(
        text_to_cstring(in_),
        Some(pushval_morph),
        &raw mut data as *mut c_void,
        P_TSQ_PLAIN,
        null_mut(),
    );

    PointerGetDatum(query)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn plainto_tsquery(fcinfo: FunctionCallInfo) -> Datum {
    let in_: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let cfgId: Oid;

    cfgId = getTSCurrentConfig(true);
    DirectFunctionCall2(
        plainto_tsquery_byid,
        ObjectIdGetDatum(cfgId),
        PointerGetDatum(in_),
    )
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn phraseto_tsquery_byid(fcinfo: FunctionCallInfo) -> Datum {
    let in_: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let query: TSQuery;
    /* uninitialized in the C; both fields are assigned below */
    let mut data: MorphOpaque = MorphOpaque {
        cfg_id: 0,
        qoperator: 0,
    };

    data.cfg_id = PG_GETARG_OID(fcinfo, 0);

    /*
     * parse_tsquery() with P_TSQ_PLAIN flag takes the whole input text as a
     * single morph.  Passing OP_PHRASE as a qoperator makes tsquery require
     * matching of word positions.
     */
    data.qoperator = OP_PHRASE;

    query = parse_tsquery(
        text_to_cstring(in_),
        Some(pushval_morph),
        &raw mut data as *mut c_void,
        P_TSQ_PLAIN,
        null_mut(),
    );

    TSQueryGetDatum(query)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn phraseto_tsquery(fcinfo: FunctionCallInfo) -> Datum {
    let in_: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let cfgId: Oid;

    cfgId = getTSCurrentConfig(true);
    DirectFunctionCall2(
        phraseto_tsquery_byid,
        ObjectIdGetDatum(cfgId),
        PointerGetDatum(in_),
    )
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn websearch_to_tsquery_byid(fcinfo: FunctionCallInfo) -> Datum {
    let in_: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    /* uninitialized in the C; both fields are assigned below */
    let mut data: MorphOpaque = MorphOpaque {
        cfg_id: 0,
        qoperator: 0,
    };
    #[allow(unused_assignments)]
    let mut query: TSQuery = null_mut();

    data.cfg_id = PG_GETARG_OID(fcinfo, 0);

    /*
     * Passing OP_PHRASE as a qoperator makes tsquery require matching of word
     * positions of a complex morph exactly match the tsvector.  Also, when
     * the complex morphs are given in quotes, we connect all their words into
     * the OP_PHRASE sequence.
     */
    data.qoperator = OP_PHRASE;

    query = parse_tsquery(
        text_to_cstring(in_),
        Some(pushval_morph),
        &raw mut data as *mut c_void,
        P_TSQ_WEB,
        null_mut(),
    );

    TSQueryGetDatum(query)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn websearch_to_tsquery(fcinfo: FunctionCallInfo) -> Datum {
    let in_: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let cfgId: Oid;

    cfgId = getTSCurrentConfig(true);
    DirectFunctionCall2(
        websearch_to_tsquery_byid,
        ObjectIdGetDatum(cfgId),
        PointerGetDatum(in_),
    )
}
