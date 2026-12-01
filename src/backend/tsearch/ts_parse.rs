/*-------------------------------------------------------------------------
 *
 * ts_parse.rs
 *		main parse functions for tsearch
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 *
 *
 * IDENTIFICATION
 *	  src/backend/tsearch/ts_parse.rs
 *
 * Ported from ts_parse.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::size_of;
use core::ptr::null_mut;

use pg_sys::libc::{memcpy, memset, strlen};
use pg_sys::*;

pg_check_decl!(parsetext(_, _, _, _));
pg_check_decl!(hlparsetext(_, _, _, _, _));
pg_check_decl!(generateHeadline(_));

/*
 * `#define IGNORE_LONGLEXEME 1`: defined in this file, so the C compiles only
 * the `#ifdef IGNORE_LONGLEXEME` branches.  The port tests this constant, and
 * the `#else` branches are compiled but never taken.
 */
const IGNORE_LONGLEXEME: bool = true;

/*
 * Lexize subsystem
 */

#[repr(C)]
struct ParsedLex {
    type_: c_int,
    lemm: *mut c_char,
    lenlemm: c_int,
    next: *mut ParsedLex,
}

#[repr(C)]
struct ListParsedLex {
    head: *mut ParsedLex,
    tail: *mut ParsedLex,
}

#[repr(C)]
struct LexizeData {
    cfg: *mut TSConfigCacheEntry,
    curDictId: Oid,
    posDict: c_int,
    dictState: DictSubState,
    curSub: *mut ParsedLex,
    towork: ListParsedLex, /* current list to work */
    waste: ListParsedLex,  /* list of lexemes that already lexized */

    /*
     * fields to store last variant to lexize (basically, thesaurus or similar
     * to, which wants several lexemes
     */
    lastRes: *mut ParsedLex,
    tmpRes: *mut TSLexeme,
}

unsafe fn LexizeInit(ld: *mut LexizeData, cfg: *mut TSConfigCacheEntry) {
    (*ld).cfg = cfg;
    (*ld).curDictId = InvalidOid;
    (*ld).posDict = 0;
    (*ld).curSub = null_mut();
    (*ld).towork.tail = (*ld).curSub;
    (*ld).towork.head = (*ld).towork.tail;
    (*ld).waste.tail = null_mut();
    (*ld).waste.head = (*ld).waste.tail;
    (*ld).lastRes = null_mut();
    (*ld).tmpRes = null_mut();
}

unsafe fn LPLAddTail(list: *mut ListParsedLex, newpl: *mut ParsedLex) {
    if !(*list).tail.is_null() {
        (*(*list).tail).next = newpl;
        (*list).tail = newpl;
    } else {
        (*list).tail = newpl;
        (*list).head = (*list).tail;
    }
    (*newpl).next = null_mut();
}

unsafe fn LPLRemoveHead(list: *mut ListParsedLex) -> *mut ParsedLex {
    let res: *mut ParsedLex = (*list).head;

    if !(*list).head.is_null() {
        (*list).head = (*(*list).head).next;
    }

    if (*list).head.is_null() {
        (*list).tail = null_mut();
    }

    res
}

unsafe fn LexizeAddLemm(ld: *mut LexizeData, type_: c_int, lemm: *mut c_char, lenlemm: c_int) {
    let newpl: *mut ParsedLex = palloc_object::<ParsedLex>();

    (*newpl).type_ = type_;
    (*newpl).lemm = lemm;
    (*newpl).lenlemm = lenlemm;
    LPLAddTail(&raw mut (*ld).towork, newpl);
    (*ld).curSub = (*ld).towork.tail;
}

unsafe fn RemoveHead(ld: *mut LexizeData) {
    LPLAddTail(&raw mut (*ld).waste, LPLRemoveHead(&raw mut (*ld).towork));

    (*ld).posDict = 0;
}

unsafe fn setCorrLex(ld: *mut LexizeData, correspondLexem: *mut *mut ParsedLex) {
    if !correspondLexem.is_null() {
        *correspondLexem = (*ld).waste.head;
    } else {
        let mut tmp: *mut ParsedLex;
        let mut ptr: *mut ParsedLex = (*ld).waste.head;

        while !ptr.is_null() {
            tmp = (*ptr).next;
            pfree(ptr as *mut c_void);
            ptr = tmp;
        }
    }
    (*ld).waste.tail = null_mut();
    (*ld).waste.head = (*ld).waste.tail;
}

unsafe fn moveToWaste(ld: *mut LexizeData, stop: *mut ParsedLex) {
    let mut go: bool = true;

    while !(*ld).towork.head.is_null() && go {
        if (*ld).towork.head == stop {
            (*ld).curSub = (*stop).next;
            go = false;
        }
        RemoveHead(ld);
    }
}

unsafe fn setNewTmpRes(ld: *mut LexizeData, lex: *mut ParsedLex, res: *mut TSLexeme) {
    if !(*ld).tmpRes.is_null() {
        let mut ptr: *mut TSLexeme;

        ptr = (*ld).tmpRes;
        while !(*ptr).lexeme.is_null() {
            pfree((*ptr).lexeme as *mut c_void);
            ptr = ptr.add(1);
        }
        pfree((*ld).tmpRes as *mut c_void);
    }
    (*ld).tmpRes = res;
    (*ld).lastRes = lex;
}

unsafe fn LexizeExec(ld: *mut LexizeData, correspondLexem: *mut *mut ParsedLex) -> *mut TSLexeme {
    let mut i: c_int;
    let mut map: *mut ListDictionary;
    let mut dict: *mut TSDictionaryCacheEntry;
    let mut res: *mut TSLexeme;

    if (*ld).curDictId == InvalidOid {
        /*
         * usual mode: dictionary wants only one word, but we should keep in
         * mind that we should go through all stack
         */

        while !(*ld).towork.head.is_null() {
            let curVal: *mut ParsedLex = (*ld).towork.head;
            let mut curValLemm: *mut c_char = (*curVal).lemm;
            let mut curValLenLemm: c_int = (*curVal).lenlemm;

            /*
             * Computed before the test below, as in the C; the pointer is
             * dereferenced only when the type is in range.
             */
            map = (*(*ld).cfg).map.wrapping_offset((*curVal).type_ as isize);

            if (*curVal).type_ == 0 || (*curVal).type_ >= (*(*ld).cfg).lenmap || (*map).len == 0 {
                /* skip this type of lexeme */
                RemoveHead(ld);
                continue;
            }

            i = (*ld).posDict;
            while i < (*map).len {
                dict = lookup_ts_dictionary_cache(*(*map).dictIds.offset(i as isize));

                (*ld).dictState.getnext = false;
                (*ld).dictState.isend = (*ld).dictState.getnext;
                (*ld).dictState.private_state = null_mut();
                res = DatumGetPointer(FunctionCall4(
                    &raw mut (*dict).lexize,
                    PointerGetDatum((*dict).dictData),
                    PointerGetDatum(curValLemm),
                    Int32GetDatum(curValLenLemm),
                    PointerGetDatum(&raw mut (*ld).dictState),
                )) as *mut TSLexeme;

                if (*ld).dictState.getnext {
                    /*
                     * dictionary wants next word, so setup and store current
                     * position and go to multiword mode
                     */

                    (*ld).curDictId = *(*map).dictIds.offset(i as isize);
                    (*ld).posDict = i + 1;
                    (*ld).curSub = (*curVal).next;
                    if !res.is_null() {
                        setNewTmpRes(ld, curVal, res);
                    }
                    return LexizeExec(ld, correspondLexem);
                }

                if res.is_null() {
                    /* dictionary doesn't know this lexeme */
                    i += 1;
                    continue;
                }

                /* the uint16 flags are promoted to int */
                if ((*res).flags as c_int & TSL_FILTER) != 0 {
                    curValLemm = (*res).lexeme;
                    /* the size_t is converted to int */
                    curValLenLemm = strlen((*res).lexeme) as c_int;
                    i += 1;
                    continue;
                }

                RemoveHead(ld);
                setCorrLex(ld, correspondLexem);
                return res;
            }

            RemoveHead(ld);
        }
    } else {
        /* curDictId is valid */
        dict = lookup_ts_dictionary_cache((*ld).curDictId);

        /*
         * Dictionary ld->curDictId asks us about following words
         */

        while !(*ld).curSub.is_null() {
            let curVal: *mut ParsedLex = (*ld).curSub;

            /*
             * Computed before the tests below, as in the C; the pointer is
             * dereferenced only when the type is in range.
             */
            map = (*(*ld).cfg).map.wrapping_offset((*curVal).type_ as isize);

            if (*curVal).type_ != 0 {
                let mut dictExists: bool = false;

                if (*curVal).type_ >= (*(*ld).cfg).lenmap || (*map).len == 0 {
                    /* skip this type of lexeme */
                    (*ld).curSub = (*curVal).next;
                    continue;
                }

                /*
                 * We should be sure that current type of lexeme is recognized
                 * by our dictionary: we just check is it exist in list of
                 * dictionaries ?
                 */
                i = 0;
                while i < (*map).len && !dictExists {
                    if (*ld).curDictId == *(*map).dictIds.offset(i as isize) {
                        dictExists = true;
                    }
                    i += 1;
                }

                if !dictExists {
                    /*
                     * Dictionary can't work with current type of lexeme,
                     * return to basic mode and redo all stored lexemes
                     */
                    (*ld).curDictId = InvalidOid;
                    return LexizeExec(ld, correspondLexem);
                }
            }

            (*ld).dictState.isend = (*curVal).type_ == 0;
            (*ld).dictState.getnext = false;

            res = DatumGetPointer(FunctionCall4(
                &raw mut (*dict).lexize,
                PointerGetDatum((*dict).dictData),
                PointerGetDatum((*curVal).lemm),
                Int32GetDatum((*curVal).lenlemm),
                PointerGetDatum(&raw mut (*ld).dictState),
            )) as *mut TSLexeme;

            if (*ld).dictState.getnext {
                /* Dictionary wants one more */
                (*ld).curSub = (*curVal).next;
                if !res.is_null() {
                    setNewTmpRes(ld, curVal, res);
                }
                continue;
            }

            if !res.is_null() || !(*ld).tmpRes.is_null() {
                /*
                 * Dictionary normalizes lexemes, so we remove from stack all
                 * used lexemes, return to basic mode and redo end of stack
                 * (if it exists)
                 */
                if !res.is_null() {
                    moveToWaste(ld, (*ld).curSub);
                } else {
                    res = (*ld).tmpRes;
                    moveToWaste(ld, (*ld).lastRes);
                }

                /* reset to initial state */
                (*ld).curDictId = InvalidOid;
                (*ld).posDict = 0;
                (*ld).lastRes = null_mut();
                (*ld).tmpRes = null_mut();
                setCorrLex(ld, correspondLexem);
                return res;
            }

            /*
             * Dict don't want next lexem and didn't recognize anything, redo
             * from ld->towork.head
             */
            (*ld).curDictId = InvalidOid;
            return LexizeExec(ld, correspondLexem);
        }
    }

    setCorrLex(ld, correspondLexem);
    null_mut()
}

/*
 * Parse string and lexize words.
 *
 * prs will be filled in.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn parsetext(
    cfgId: Oid,
    prs: *mut ParsedText,
    buf: *mut c_char,
    buflen: int32,
) {
    pg_func!(parsetext);
    let mut type_: c_int;
    let mut lenlemm: c_int = 0; /* silence compiler warning */
    let mut lemm: *mut c_char = null_mut();
    /* uninitialized in the C; LexizeInit() fills in all but dictState */
    let mut ldata: LexizeData = core::mem::zeroed();
    let mut norms: *mut TSLexeme;
    let cfg: *mut TSConfigCacheEntry;
    let prsobj: *mut TSParserCacheEntry;
    let prsdata: *mut c_void;

    cfg = lookup_ts_config_cache(cfgId);
    prsobj = lookup_ts_parser_cache((*cfg).prsId);

    prsdata = DatumGetPointer(FunctionCall2(
        &raw mut (*prsobj).prsstart,
        PointerGetDatum(buf),
        Int32GetDatum(buflen),
    ));

    LexizeInit(&raw mut ldata, cfg);

    loop {
        type_ = DatumGetInt32(FunctionCall3(
            &raw mut (*prsobj).prstoken,
            PointerGetDatum(prsdata),
            PointerGetDatum(&raw mut lemm),
            PointerGetDatum(&raw mut lenlemm),
        ));

        if type_ > 0 && lenlemm > MAXSTRLEN {
            if IGNORE_LONGLEXEME {
                ereport!(
                    NOTICE,
                    errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
                    errmsg!("word is too long to be indexed"),
                    errdetail!("Words longer than %d characters are ignored.", MAXSTRLEN)
                );
                /*
                 * The C's continue jumps to the do-while test, type > 0,
                 * which holds here.
                 */
                continue;
            } else {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
                    errmsg!("word is too long to be indexed"),
                    errdetail!("Words longer than %d characters are ignored.", MAXSTRLEN)
                );
            }
        }

        LexizeAddLemm(&raw mut ldata, type_, lemm, lenlemm);

        loop {
            norms = LexizeExec(&raw mut ldata, null_mut());
            if norms.is_null() {
                break;
            }

            (*prs).pos = (*prs).pos.wrapping_add(1); /* set pos */

            let mut ptr: *mut TSLexeme = norms;
            while !(*ptr).lexeme.is_null() {
                let lexeme_len: usize = strlen((*ptr).lexeme);

                /* MAXSTRLEN is converted to size_t */
                if lexeme_len > MAXSTRLEN as usize {
                    if IGNORE_LONGLEXEME {
                        ereport!(
                            NOTICE,
                            errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
                            errmsg!("word is too long to be indexed"),
                            errdetail!("Words longer than %d characters are ignored.", MAXSTRLEN)
                        );
                        ptr = ptr.add(1);
                        continue;
                    } else {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
                            errmsg!("word is too long to be indexed"),
                            errdetail!("Words longer than %d characters are ignored.", MAXSTRLEN)
                        );
                    }
                }

                if (*prs).curwords == (*prs).lenwords {
                    (*prs).lenwords = (*prs).lenwords.wrapping_mul(2);
                    /* the int32 is converted to size_t for the product */
                    (*prs).words = repalloc(
                        (*prs).words as *mut c_void,
                        ((*prs).lenwords as usize).wrapping_mul(size_of::<ParsedWord>()),
                    ) as *mut ParsedWord;
                }

                if ((*ptr).flags as c_int & TSL_ADDPOS) != 0 {
                    (*prs).pos = (*prs).pos.wrapping_add(1);
                }
                let w: *mut ParsedWord = (*prs).words.offset((*prs).curwords as isize);
                /* each value is converted to the uint16 field */
                (*w).len = lexeme_len as uint16;
                (*w).word = (*ptr).lexeme;
                (*w).nvariant = (*ptr).nvariant;
                (*w).flags = ((*ptr).flags as c_int & TSL_PREFIX) as uint16;
                (*w).alen = 0;
                (*w).pos.pos = LIMITPOS((*prs).pos) as uint16;
                (*prs).curwords += 1;
                ptr = ptr.add(1);
            }
            pfree(norms as *mut c_void);
        }

        if !(type_ > 0) {
            break;
        }
    }

    FunctionCall1(&raw mut (*prsobj).prsend, PointerGetDatum(prsdata));
}

/*
 * Headline framework
 */

/* Add a word to prs->words[] */
unsafe fn hladdword(prs: *mut HeadlineParsedText, buf: *mut c_char, buflen: c_int, type_: c_int) {
    let w: *mut HeadlineWordEntry;

    if (*prs).curwords >= (*prs).lenwords {
        (*prs).lenwords = (*prs).lenwords.wrapping_mul(2);
        /* the int32 is converted to size_t for the product */
        (*prs).words = repalloc(
            (*prs).words as *mut c_void,
            ((*prs).lenwords as usize).wrapping_mul(size_of::<HeadlineWordEntry>()),
        ) as *mut HeadlineWordEntry;
    }
    w = (*prs).words.offset((*prs).curwords as isize);
    memset(w as *mut c_void, 0, size_of::<HeadlineWordEntry>());
    /* (uint8) type, then converted to the 8-bit field */
    HeadlineWordEntry::set_type_raw(w, type_ as uint8 as uint32);
    /* the int is converted to the 16-bit field, keeping the low bits */
    HeadlineWordEntry::set_len_raw(w, buflen as uint32);
    /* the int is converted to Size by the calls */
    (*w).word = palloc(buflen as Size) as *mut c_char;
    memcpy(
        (*w).word as *mut c_void,
        buf as *const c_void,
        buflen as usize,
    );
    (*prs).curwords += 1;
}

/*
 * Add pos and matching-query-item data to the just-added word.
 * Here, buf/buflen represent a processed lexeme, not raw token text.
 *
 * If the query contains more than one matching item, we replicate
 * the last-added word so that each item can be pointed to.  The
 * duplicate entries are marked with repeated = 1.
 */
unsafe fn hlfinditem(
    prs: *mut HeadlineParsedText,
    query: TSQuery,
    pos: int32,
    buf: *mut c_char,
    buflen: c_int,
) {
    let mut i: c_int;
    let mut item: *mut QueryItem = GETQUERY(query);
    let word: *mut HeadlineWordEntry;

    while (*prs).curwords.wrapping_add((*query).size) >= (*prs).lenwords {
        (*prs).lenwords = (*prs).lenwords.wrapping_mul(2);
        /* the int32 is converted to size_t for the product */
        (*prs).words = repalloc(
            (*prs).words as *mut c_void,
            ((*prs).lenwords as usize).wrapping_mul(size_of::<HeadlineWordEntry>()),
        ) as *mut HeadlineWordEntry;
    }

    word = (*prs).words.offset(((*prs).curwords - 1) as isize);
    /* the int is converted to the uint16 field */
    (*word).pos = LIMITPOS(pos) as WordEntryPos;
    i = 0;
    while i < (*query).size {
        /* the bit-fields are promoted to int */
        if (*item).type_ as c_int == QI_VAL
            && tsCompareString(
                GETOPERAND(query).offset(
                    QueryOperand::distance_raw(&raw const (*item).qoperand) as c_int as isize
                ),
                QueryOperand::length_raw(&raw const (*item).qoperand) as c_int,
                buf,
                buflen,
                (*item).qoperand.prefix,
            ) == 0
        {
            if !(*word).item.is_null() {
                let dup: *mut HeadlineWordEntry = (*prs).words.offset((*prs).curwords as isize);

                memcpy(
                    dup as *mut c_void,
                    word as *const c_void,
                    size_of::<HeadlineWordEntry>(),
                );
                (*dup).item = &raw mut (*item).qoperand;
                HeadlineWordEntry::set_repeated_raw(dup, 1);
                (*prs).curwords += 1;
            } else {
                (*word).item = &raw mut (*item).qoperand;
            }
        }
        item = item.add(1);
        i += 1;
    }
}

unsafe fn addHLParsedLex(
    prs: *mut HeadlineParsedText,
    query: TSQuery,
    mut lexs: *mut ParsedLex,
    norms: *mut TSLexeme,
) {
    let mut tmplexs: *mut ParsedLex;
    let mut ptr: *mut TSLexeme;
    let mut savedpos: int32;

    while !lexs.is_null() {
        if (*lexs).type_ > 0 {
            hladdword(prs, (*lexs).lemm, (*lexs).lenlemm, (*lexs).type_);
        }

        ptr = norms;
        savedpos = (*prs).vectorpos;
        while !ptr.is_null() && !(*ptr).lexeme.is_null() {
            if ((*ptr).flags as c_int & TSL_ADDPOS) != 0 {
                savedpos = savedpos.wrapping_add(1);
            }
            /* the size_t is converted to int */
            hlfinditem(
                prs,
                query,
                savedpos,
                (*ptr).lexeme,
                strlen((*ptr).lexeme) as c_int,
            );
            ptr = ptr.add(1);
        }

        tmplexs = (*lexs).next;
        pfree(lexs as *mut c_void);
        lexs = tmplexs;
    }

    if !norms.is_null() {
        ptr = norms;
        while !(*ptr).lexeme.is_null() {
            if ((*ptr).flags as c_int & TSL_ADDPOS) != 0 {
                (*prs).vectorpos = (*prs).vectorpos.wrapping_add(1);
            }
            pfree((*ptr).lexeme as *mut c_void);
            ptr = ptr.add(1);
        }
        pfree(norms as *mut c_void);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn hlparsetext(
    cfgId: Oid,
    prs: *mut HeadlineParsedText,
    query: TSQuery,
    buf: *mut c_char,
    buflen: int32,
) {
    pg_func!(hlparsetext);
    let mut type_: c_int;
    let mut lenlemm: c_int = 0; /* silence compiler warning */
    let mut lemm: *mut c_char = null_mut();
    /* uninitialized in the C; LexizeInit() fills in all but dictState */
    let mut ldata: LexizeData = core::mem::zeroed();
    let mut norms: *mut TSLexeme;
    /* uninitialized in the C; LexizeExec() always sets it */
    let mut lexs: *mut ParsedLex = null_mut();
    let cfg: *mut TSConfigCacheEntry;
    let prsobj: *mut TSParserCacheEntry;
    let prsdata: *mut c_void;

    cfg = lookup_ts_config_cache(cfgId);
    prsobj = lookup_ts_parser_cache((*cfg).prsId);

    prsdata = DatumGetPointer(FunctionCall2(
        &raw mut (*prsobj).prsstart,
        PointerGetDatum(buf),
        Int32GetDatum(buflen),
    ));

    LexizeInit(&raw mut ldata, cfg);

    loop {
        type_ = DatumGetInt32(FunctionCall3(
            &raw mut (*prsobj).prstoken,
            PointerGetDatum(prsdata),
            PointerGetDatum(&raw mut lemm),
            PointerGetDatum(&raw mut lenlemm),
        ));

        if type_ > 0 && lenlemm > MAXSTRLEN {
            if IGNORE_LONGLEXEME {
                ereport!(
                    NOTICE,
                    errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
                    errmsg!("word is too long to be indexed"),
                    errdetail!("Words longer than %d characters are ignored.", MAXSTRLEN)
                );
                /*
                 * The C's continue jumps to the do-while test, type > 0,
                 * which holds here.
                 */
                continue;
            } else {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
                    errmsg!("word is too long to be indexed"),
                    errdetail!("Words longer than %d characters are ignored.", MAXSTRLEN)
                );
            }
        }

        LexizeAddLemm(&raw mut ldata, type_, lemm, lenlemm);

        loop {
            norms = LexizeExec(&raw mut ldata, &raw mut lexs);
            if !norms.is_null() {
                (*prs).vectorpos = (*prs).vectorpos.wrapping_add(1);
                addHLParsedLex(prs, query, lexs, norms);
            } else {
                addHLParsedLex(prs, query, lexs, null_mut());
            }
            if norms.is_null() {
                break;
            }
        }

        if !(type_ > 0) {
            break;
        }
    }

    FunctionCall1(&raw mut (*prsobj).prsend, PointerGetDatum(prsdata));
}

/*
 * Generate the headline, as a text object, from HeadlineParsedText.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn generateHeadline(prs: *mut HeadlineParsedText) -> *mut text {
    let mut out: *mut text;
    let mut ptr: *mut c_char;
    let mut len: c_int = 128;
    let mut numfragments: c_int = 0;
    let mut infrag: int16 = 0;

    let mut wrd: *mut HeadlineWordEntry = (*prs).words;

    /* the int is converted to Size by the call */
    out = palloc(len as Size) as *mut text;
    ptr = (out as *mut c_char).offset(VARHDRSZ as isize);

    /* the ptrdiff_t is compared with the int32 converted to it */
    while wrd.offset_from((*prs).words) < (*prs).curwords as isize {
        /*
         * The bit-field and the int16 lengths are promoted to int and summed
         * in int; that sum is converted to ptrdiff_t for the last addition,
         * and len to ptrdiff_t for the comparison.
         */
        while ((HeadlineWordEntry::len_raw(wrd) as c_int)
            .wrapping_add((*prs).stopsellen as c_int)
            .wrapping_add((*prs).startsellen as c_int)
            .wrapping_add((*prs).fragdelimlen as c_int) as isize)
            .wrapping_add(ptr.offset_from(out as *mut c_char))
            >= len as isize
        {
            /* the ptrdiff_t is converted to int */
            let dist: c_int = ptr.offset_from(out as *mut c_char) as c_int;

            len = len.wrapping_mul(2);
            out = repalloc(out as *mut c_void, len as Size) as *mut text;
            ptr = (out as *mut c_char).offset(dist as isize);
        }

        if HeadlineWordEntry::in__raw(wrd) != 0 && HeadlineWordEntry::repeated_raw(wrd) == 0 {
            if infrag == 0 {
                /* start of a new fragment */
                infrag = 1;
                numfragments += 1;
                /* add a fragment delimiter if this is after the first one */
                if numfragments > 1 {
                    /* the int16 is converted to size_t by the call */
                    memcpy(
                        ptr as *mut c_void,
                        (*prs).fragdelim as *const c_void,
                        (*prs).fragdelimlen as usize,
                    );
                    ptr = ptr.offset((*prs).fragdelimlen as isize);
                }
            }
            if HeadlineWordEntry::replace_raw(wrd) != 0 {
                *ptr = b' ' as c_char;
                ptr = ptr.add(1);
            } else if HeadlineWordEntry::skip_raw(wrd) == 0 {
                if HeadlineWordEntry::selected_raw(wrd) != 0 {
                    memcpy(
                        ptr as *mut c_void,
                        (*prs).startsel as *const c_void,
                        (*prs).startsellen as usize,
                    );
                    ptr = ptr.offset((*prs).startsellen as isize);
                }
                memcpy(
                    ptr as *mut c_void,
                    (*wrd).word as *const c_void,
                    HeadlineWordEntry::len_raw(wrd) as usize,
                );
                ptr = ptr.offset(HeadlineWordEntry::len_raw(wrd) as c_int as isize);
                if HeadlineWordEntry::selected_raw(wrd) != 0 {
                    memcpy(
                        ptr as *mut c_void,
                        (*prs).stopsel as *const c_void,
                        (*prs).stopsellen as usize,
                    );
                    ptr = ptr.offset((*prs).stopsellen as isize);
                }
            }
        } else if HeadlineWordEntry::repeated_raw(wrd) == 0 {
            if infrag != 0 {
                infrag = 0;
            }
            pfree((*wrd).word as *mut c_void);
        }

        wrd = wrd.add(1);
    }

    /* the ptrdiff_t is converted to the Size the twin takes */
    SET_VARSIZE(out, ptr.offset_from(out as *mut c_char) as Size);
    out
}
