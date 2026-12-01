/*-------------------------------------------------------------------------
 *
 * regexp.rs
 *	  Postgres' interface to the regular expression package.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/utils/adt/regexp.rs
 *
 *		Alistair Crooks added the code for the regex caching
 *		agc - cached the regular expressions used - there's a good chance
 *		that we'll get a hit, so this saves a compile step for every
 *		attempted match. I haven't actually measured the speed improvement,
 *		but it `looks' a lot quicker visually when watching regression
 *		test output.
 *
 *		agc - incorporated Keith Bostic's Berkeley regex code into
 *		the tree for all ports. To distinguish this regex code from any that
 *		is existent on a platform, I've prepended the string "pg_" to
 *		the functions regcomp, regerror, regexec and regfree.
 *		Fixed a bug that was originally a typo by me, where `i' was used
 *		instead of `oldest' when compiling regular expressions - benign
 *		results mostly, although occasionally it bit you...
 *
 * Ported from regexp.c.
 *
 * Port notes.
 *
 * The regex engine itself (src/backend/regex) is still C and is called
 * through pg_sys.  The C's forward declarations of the static functions
 * have no counterpart.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int};
use core::mem::size_of;
use core::ptr::null_mut;

use pg_sys::libc::{memcmp, memcpy, memmove, strlen};
use pg_sys::*;

pg_check_decl!(RE_compile_and_cache(_, _, _));
pg_check_decl!(RE_compile_and_execute(_, _, _, _, _, _, _));
pg_check_decl!(nameregexeq(_));
pg_check_decl!(nameregexne(_));
pg_check_decl!(textregexeq(_));
pg_check_decl!(textregexne(_));
pg_check_decl!(nameicregexeq(_));
pg_check_decl!(nameicregexne(_));
pg_check_decl!(texticregexeq(_));
pg_check_decl!(texticregexne(_));
pg_check_decl!(textregexsubstr(_));
pg_check_decl!(textregexreplace_noopt(_));
pg_check_decl!(textregexreplace(_));
pg_check_decl!(textregexreplace_extended(_));
pg_check_decl!(textregexreplace_extended_no_n(_));
pg_check_decl!(textregexreplace_extended_no_flags(_));
pg_check_decl!(similar_to_escape_2(_));
pg_check_decl!(similar_to_escape_1(_));
pg_check_decl!(similar_escape(_));
pg_check_decl!(regexp_count(_));
pg_check_decl!(regexp_count_no_start(_));
pg_check_decl!(regexp_count_no_flags(_));
pg_check_decl!(regexp_instr(_));
pg_check_decl!(regexp_instr_no_start(_));
pg_check_decl!(regexp_instr_no_n(_));
pg_check_decl!(regexp_instr_no_endoption(_));
pg_check_decl!(regexp_instr_no_flags(_));
pg_check_decl!(regexp_instr_no_subexpr(_));
pg_check_decl!(regexp_like(_));
pg_check_decl!(regexp_like_no_flags(_));
pg_check_decl!(regexp_match(_));
pg_check_decl!(regexp_match_no_flags(_));
pg_check_decl!(regexp_matches(_));
pg_check_decl!(regexp_matches_no_flags(_));
pg_check_decl!(regexp_split_to_table(_));
pg_check_decl!(regexp_split_to_table_no_flags(_));
pg_check_decl!(regexp_split_to_array(_));
pg_check_decl!(regexp_split_to_array_no_flags(_));
pg_check_decl!(regexp_substr(_));
pg_check_decl!(regexp_substr_no_start(_));
pg_check_decl!(regexp_substr_no_n(_));
pg_check_decl!(regexp_substr_no_flags(_));
pg_check_decl!(regexp_substr_no_subexpr(_));
pg_check_decl!(regexp_fixed_prefix(_, _, _, _));

/*
 * #define PG_GETARG_TEXT_PP_IF_EXISTS(_n) \
 *	(PG_NARGS() > (_n) ? PG_GETARG_TEXT_PP(_n) : NULL)
 *
 * PG_NARGS() is a short, promoted to int for the comparison.
 */
#[inline(always)]
unsafe fn PG_GETARG_TEXT_PP_IF_EXISTS(fcinfo: FunctionCallInfo, _n: c_int) -> *mut text {
    if PG_NARGS(fcinfo) as c_int > _n {
        PG_GETARG_TEXT_PP(fcinfo, _n as usize)
    } else {
        null_mut()
    }
}

/* all the options of interest for regex functions */
#[repr(C)]
struct pg_re_flags {
    cflags: c_int, /* compile flags for Spencer's regex code */
    glob: bool,    /* do it globally (for each occurrence) */
}

/* cross-call state for regexp_match and regexp_split functions */
#[repr(C)]
struct regexp_matches_ctx {
    orig_str: *mut text, /* data string in original TEXT form */
    nmatches: c_int,     /* number of places where pattern matched */
    npatterns: c_int,    /* number of capturing subpatterns */
    /* We store start char index and end+1 char index for each match */
    /* so the number of entries in match_locs is nmatches * npatterns * 2 */
    match_locs: *mut c_int, /* 0-based character indexes */
    next_match: c_int,      /* 0-based index of next match to process */
    /* workspace for build_regexp_match_result() */
    elems: *mut Datum,       /* has npatterns elements */
    nulls: *mut bool,        /* has npatterns elements */
    wide_str: *mut pg_wchar, /* wide-char version of original string */
    conv_buf: *mut c_char,   /* conversion buffer, if needed */
    conv_bufsiz: c_int,      /* size thereof */
}

/*
 * We cache precompiled regular expressions using a "self organizing list"
 * structure, in which recently-used items tend to be near the front.
 * Whenever we use an entry, it's moved up to the front of the list.
 * Over time, an item's average position corresponds to its frequency of use.
 *
 * When we first create an entry, it's inserted at the front of
 * the array, dropping the entry at the end of the array if necessary to
 * make room.  (This might seem to be weighting the new entry too heavily,
 * but if we insert new entries further back, we'll be unable to adjust to
 * a sudden shift in the query mix where we are presented with MAX_CACHED_RES
 * never-before-seen items used circularly.  We ought to be able to handle
 * that case, so we have to insert at the front.)
 *
 * Knuth mentions a variant strategy in which a used item is moved up just
 * one place in the list.  Although he says this uses fewer comparisons on
 * average, it seems not to adapt very well to the situation where you have
 * both some reusable patterns and a steady stream of non-reusable patterns.
 * A reusable pattern that isn't used at least as often as non-reusable
 * patterns are seen will "fail to keep up" and will drop off the end of the
 * cache.  With move-to-front, a reusable pattern is guaranteed to stay in
 * the cache as long as it's used at least once in every MAX_CACHED_RES uses.
 */

/* this is the maximum number of cached regular expressions */
/*
 * #ifndef MAX_CACHED_RES
 * #define MAX_CACHED_RES	32
 * #endif
 *
 * No build defines MAX_CACHED_RES, so the default is the only value.
 */
const MAX_CACHED_RES: c_int = 32;

/* A parent memory context for regular expressions. */
static mut RegexpCacheMemoryContext: MemoryContext = null_mut();

/* this structure describes one cached regular expression */
#[repr(C)]
#[derive(Copy, Clone)]
struct cached_re_str {
    cre_context: MemoryContext, /* memory context for this regexp */
    cre_pat: *mut c_char,       /* original RE (not null terminated!) */
    cre_pat_len: c_int,         /* length of original RE, in bytes */
    cre_flags: c_int,           /* compile flags: extended,icase etc */
    cre_collation: Oid,         /* collation to use */
    cre_re: regex_t,            /* the compiled regular expression */
}

static mut num_res: c_int = 0; /* # of cached re's */
/* cached re's; zero-initialized, as a C static is */
static mut re_array: [cached_re_str; MAX_CACHED_RES as usize] = unsafe { core::mem::zeroed() };

/*
 * RE_compile_and_cache - compile a RE, caching if possible
 *
 * Returns regex_t *
 *
 *	text_re --- the pattern, expressed as a TEXT object
 *	cflags --- compile options for the pattern
 *	collation --- collation to use for LC_CTYPE-dependent behavior
 *
 * Pattern is given in the database encoding.  We internally convert to
 * an array of pg_wchar, which is what Spencer's regex package wants.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RE_compile_and_cache(
    text_re: *mut text,
    cflags: c_int,
    collation: Oid,
) -> *mut regex_t {
    pg_func!(RE_compile_and_cache);
    let text_re_len: c_int = VARSIZE_ANY_EXHDR(text_re) as c_int;
    let text_re_val: *mut c_char = VARDATA_ANY(text_re);
    let pattern: *mut pg_wchar;
    let pattern_len: c_int;
    let mut i: c_int;
    let regcomp_result: c_int;
    /* no initializer in the C; every field is assigned before it is read */
    let mut re_temp: cached_re_str = core::mem::zeroed();
    let mut errMsg: [c_char; 100] = [0; 100];
    let oldcontext: MemoryContext;
    let re_array_p: *mut cached_re_str = (&raw mut re_array).cast::<cached_re_str>();

    /*
     * Look for a match among previously compiled REs.  Since the data
     * structure is self-organizing with most-used entries at the front, our
     * search strategy can just be to scan from the front.
     */
    i = 0;
    while i < num_res {
        let re_i: *mut cached_re_str = re_array_p.add(i as usize);

        if (*re_i).cre_pat_len == text_re_len
            && (*re_i).cre_flags == cflags
            && (*re_i).cre_collation == collation
            && memcmp(
                (*re_i).cre_pat.cast(),
                text_re_val.cast(),
                text_re_len as usize,
            ) == 0
        {
            /*
             * Found a match; move it to front if not there already.
             */
            if i > 0 {
                re_temp = *re_i;
                memmove(
                    re_array_p.add(1).cast(),
                    re_array_p.cast(),
                    (i as usize).wrapping_mul(size_of::<cached_re_str>()),
                );
                *re_array_p = re_temp;
            }

            return &raw mut (*re_array_p).cre_re;
        }
        i += 1;
    }

    /* Set up the cache memory on first go through. */
    if unlikely(RegexpCacheMemoryContext.is_null()) {
        RegexpCacheMemoryContext = AllocSetContextCreate(
            TopMemoryContext,
            c"RegexpCacheMemoryContext",
            /* ALLOCSET_SMALL_SIZES */
            ALLOCSET_SMALL_MINSIZE as Size,
            ALLOCSET_SMALL_INITSIZE as Size,
            ALLOCSET_SMALL_MAXSIZE as Size,
        );
    }

    /*
     * Couldn't find it, so try to compile the new RE.  To avoid leaking
     * resources on failure, we build into the re_temp local.
     */

    /* Convert pattern string to wide characters */
    pattern = palloc_array::<pg_wchar>(text_re_len.wrapping_add(1) as Size);
    pattern_len = pg_mb2wchar_with_len(text_re_val, pattern, text_re_len);

    /*
     * Make a memory context for this compiled regexp.  This is initially a
     * child of the current memory context, so it will be cleaned up
     * automatically if compilation is interrupted and throws an ERROR. We'll
     * re-parent it under the longer lived cache context if we make it to the
     * bottom of this function.
     */
    re_temp.cre_context = AllocSetContextCreate(
        CurrentMemoryContext,
        c"RegexpMemoryContext",
        /* ALLOCSET_SMALL_SIZES */
        ALLOCSET_SMALL_MINSIZE as Size,
        ALLOCSET_SMALL_INITSIZE as Size,
        ALLOCSET_SMALL_MAXSIZE as Size,
    );
    oldcontext = MemoryContextSwitchTo(re_temp.cre_context);

    regcomp_result = pg_regcomp(
        &raw mut re_temp.cre_re,
        pattern,
        pattern_len as usize,
        cflags,
        collation,
    );

    pfree(pattern.cast());

    if regcomp_result != REG_OKAY {
        /* re didn't compile (no need for pg_regfree, if so) */
        pg_regerror(
            regcomp_result,
            &raw const re_temp.cre_re,
            errMsg.as_mut_ptr(),
            size_of::<[c_char; 100]>(),
        );
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_REGULAR_EXPRESSION),
            errmsg!("invalid regular expression: %s", errMsg.as_ptr())
        );
    }

    /* Copy the pattern into the per-regexp memory context. */
    re_temp.cre_pat = palloc(text_re_len.wrapping_add(1) as Size).cast();
    memcpy(
        re_temp.cre_pat.cast(),
        text_re_val.cast(),
        text_re_len as usize,
    );

    /*
     * NUL-terminate it only for the benefit of the identifier used for the
     * memory context, visible in the pg_backend_memory_contexts view.
     */
    *re_temp.cre_pat.offset(text_re_len as isize) = 0;
    MemoryContextSetIdentifier(re_temp.cre_context, re_temp.cre_pat);

    re_temp.cre_pat_len = text_re_len;
    re_temp.cre_flags = cflags;
    re_temp.cre_collation = collation;

    /*
     * Okay, we have a valid new item in re_temp; insert it into the storage
     * array.  Discard last entry if needed.
     */
    if num_res >= MAX_CACHED_RES {
        num_res -= 1;
        Assert!(num_res < MAX_CACHED_RES);
        /* Delete the memory context holding the regexp and pattern. */
        MemoryContextDelete((*re_array_p.add(num_res as usize)).cre_context);
    }

    /* Re-parent the memory context to our long-lived cache context. */
    MemoryContextSetParent(re_temp.cre_context, RegexpCacheMemoryContext);

    if num_res > 0 {
        memmove(
            re_array_p.add(1).cast(),
            re_array_p.cast(),
            (num_res as usize).wrapping_mul(size_of::<cached_re_str>()),
        );
    }

    *re_array_p = re_temp;
    num_res += 1;

    MemoryContextSwitchTo(oldcontext);

    &raw mut (*re_array_p).cre_re
}

/*
 * RE_wchar_execute - execute a RE on pg_wchar data
 *
 * Returns true on match, false on no match
 *
 *	re --- the compiled pattern as returned by RE_compile_and_cache
 *	data --- the data to match against (need not be null-terminated)
 *	data_len --- the length of the data string
 *	start_search -- the offset in the data to start searching
 *	nmatch, pmatch	--- optional return area for match details
 *
 * Data is given as array of pg_wchar which is what Spencer's regex package
 * wants.
 */
unsafe fn RE_wchar_execute(
    re: *mut regex_t,
    data: *mut pg_wchar,
    data_len: c_int,
    start_search: c_int,
    nmatch: c_int,
    pmatch: *mut regmatch_t,
) -> bool {
    pg_func!(RE_wchar_execute);
    let regexec_result: c_int;
    let mut errMsg: [c_char; 100] = [0; 100];

    /* Perform RE match and return result */
    regexec_result = pg_regexec(
        re,
        data,
        data_len as usize,
        start_search as usize,
        null_mut(), /* no details */
        nmatch as usize,
        pmatch,
        0,
    );

    if regexec_result != REG_OKAY && regexec_result != REG_NOMATCH {
        /* re failed??? */
        pg_regerror(
            regexec_result,
            re,
            errMsg.as_mut_ptr(),
            size_of::<[c_char; 100]>(),
        );
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_REGULAR_EXPRESSION),
            errmsg!("regular expression failed: %s", errMsg.as_ptr())
        );
    }

    regexec_result == REG_OKAY
}

/*
 * RE_execute - execute a RE
 *
 * Returns true on match, false on no match
 *
 *	re --- the compiled pattern as returned by RE_compile_and_cache
 *	dat --- the data to match against (need not be null-terminated)
 *	dat_len --- the length of the data string
 *	nmatch, pmatch	--- optional return area for match details
 *
 * Data is given in the database encoding.  We internally
 * convert to array of pg_wchar which is what Spencer's regex package wants.
 */
unsafe fn RE_execute(
    re: *mut regex_t,
    dat: *mut c_char,
    dat_len: c_int,
    nmatch: c_int,
    pmatch: *mut regmatch_t,
) -> bool {
    let data: *mut pg_wchar;
    let data_len: c_int;
    let match_: bool;

    /* Convert data string to wide characters */
    data = palloc_array::<pg_wchar>(dat_len.wrapping_add(1) as Size);
    data_len = pg_mb2wchar_with_len(dat, data, dat_len);

    /* Perform RE match and return result */
    match_ = RE_wchar_execute(re, data, data_len, 0, nmatch, pmatch);

    pfree(data.cast());
    match_
}

/*
 * RE_compile_and_execute - compile and execute a RE
 *
 * Returns true on match, false on no match
 *
 *	text_re --- the pattern, expressed as a TEXT object
 *	dat --- the data to match against (need not be null-terminated)
 *	dat_len --- the length of the data string
 *	cflags --- compile options for the pattern
 *	collation --- collation to use for LC_CTYPE-dependent behavior
 *	nmatch, pmatch	--- optional return area for match details
 *
 * Both pattern and data are given in the database encoding.  We internally
 * convert to array of pg_wchar which is what Spencer's regex package wants.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RE_compile_and_execute(
    text_re: *mut text,
    dat: *mut c_char,
    dat_len: c_int,
    mut cflags: c_int,
    collation: Oid,
    nmatch: c_int,
    pmatch: *mut regmatch_t,
) -> bool {
    let re: *mut regex_t;

    /* Use REG_NOSUB if caller does not want sub-match details */
    if nmatch < 2 {
        cflags |= REG_NOSUB;
    }

    /* Compile RE */
    re = RE_compile_and_cache(text_re, cflags, collation);

    RE_execute(re, dat, dat_len, nmatch, pmatch)
}

/*
 * parse_re_flags - parse the options argument of regexp_match and friends
 *
 *	flags --- output argument, filled with desired options
 *	opts --- TEXT object, or NULL for defaults
 *
 * This accepts all the options allowed by any of the callers; callers that
 * don't want some have to reject them after the fact.
 */
unsafe fn parse_re_flags(flags: *mut pg_re_flags, opts: *mut text) {
    pg_func!(parse_re_flags);
    /* regex flavor is always folded into the compile flags */
    (*flags).cflags = REG_ADVANCED;
    (*flags).glob = false;

    if !opts.is_null() {
        let opt_p: *mut c_char = VARDATA_ANY(opts);
        let opt_len: c_int = VARSIZE_ANY_EXHDR(opts) as c_int;
        let mut i: c_int;

        i = 0;
        while i < opt_len {
            match *opt_p.offset(i as isize) as u8 {
                b'g' => {
                    (*flags).glob = true;
                }
                b'b' => {
                    /* BREs (but why???) */
                    (*flags).cflags &= !(REG_ADVANCED | REG_EXTENDED | REG_QUOTE);
                }
                b'c' => {
                    /* case sensitive */
                    (*flags).cflags &= !REG_ICASE;
                }
                b'e' => {
                    /* plain EREs */
                    (*flags).cflags |= REG_EXTENDED;
                    (*flags).cflags &= !(REG_ADVANCED | REG_QUOTE);
                }
                b'i' => {
                    /* case insensitive */
                    (*flags).cflags |= REG_ICASE;
                }
                /* 'm': Perloid synonym for n */
                /* 'n': \n affects ^ $ . [^ */
                b'm' | b'n' => {
                    (*flags).cflags |= REG_NEWLINE;
                }
                b'p' => {
                    /* ~Perl, \n affects . [^ */
                    (*flags).cflags |= REG_NLSTOP;
                    (*flags).cflags &= !REG_NLANCH;
                }
                b'q' => {
                    /* literal string */
                    (*flags).cflags |= REG_QUOTE;
                    (*flags).cflags &= !(REG_ADVANCED | REG_EXTENDED);
                }
                b's' => {
                    /* single line, \n ordinary */
                    (*flags).cflags &= !REG_NEWLINE;
                }
                b't' => {
                    /* tight syntax */
                    (*flags).cflags &= !REG_EXPANDED;
                }
                b'w' => {
                    /* weird, \n affects ^ $ only */
                    (*flags).cflags &= !REG_NLSTOP;
                    (*flags).cflags |= REG_NLANCH;
                }
                b'x' => {
                    /* expanded syntax */
                    (*flags).cflags |= REG_EXPANDED;
                }
                _ => {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                        errmsg!(
                            "invalid regular expression option: \"%.*s\"",
                            pg_mblen_range(
                                opt_p.offset(i as isize),
                                opt_p.offset(opt_len as isize)
                            ),
                            opt_p.offset(i as isize)
                        )
                    );
                }
            }
            i += 1;
        }
    }
}

/*
 *	interface routines called by the function manager
 */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nameregexeq(fcinfo: FunctionCallInfo) -> Datum {
    let n: Name = PG_GETARG_NAME(fcinfo, 0);
    let p: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);

    BoolGetDatum(RE_compile_and_execute(
        p,
        NameStr(n),
        strlen(NameStr(n)) as c_int,
        REG_ADVANCED,
        PG_GET_COLLATION(fcinfo),
        0,
        null_mut(),
    ))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nameregexne(fcinfo: FunctionCallInfo) -> Datum {
    let n: Name = PG_GETARG_NAME(fcinfo, 0);
    let p: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);

    BoolGetDatum(!RE_compile_and_execute(
        p,
        NameStr(n),
        strlen(NameStr(n)) as c_int,
        REG_ADVANCED,
        PG_GET_COLLATION(fcinfo),
        0,
        null_mut(),
    ))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn textregexeq(fcinfo: FunctionCallInfo) -> Datum {
    let s: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let p: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);

    BoolGetDatum(RE_compile_and_execute(
        p,
        VARDATA_ANY(s),
        VARSIZE_ANY_EXHDR(s) as c_int,
        REG_ADVANCED,
        PG_GET_COLLATION(fcinfo),
        0,
        null_mut(),
    ))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn textregexne(fcinfo: FunctionCallInfo) -> Datum {
    let s: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let p: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);

    BoolGetDatum(!RE_compile_and_execute(
        p,
        VARDATA_ANY(s),
        VARSIZE_ANY_EXHDR(s) as c_int,
        REG_ADVANCED,
        PG_GET_COLLATION(fcinfo),
        0,
        null_mut(),
    ))
}

/*
 *	routines that use the regexp stuff, but ignore the case.
 *	for this, we use the REG_ICASE flag to pg_regcomp
 */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nameicregexeq(fcinfo: FunctionCallInfo) -> Datum {
    let n: Name = PG_GETARG_NAME(fcinfo, 0);
    let p: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);

    BoolGetDatum(RE_compile_and_execute(
        p,
        NameStr(n),
        strlen(NameStr(n)) as c_int,
        REG_ADVANCED | REG_ICASE,
        PG_GET_COLLATION(fcinfo),
        0,
        null_mut(),
    ))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nameicregexne(fcinfo: FunctionCallInfo) -> Datum {
    let n: Name = PG_GETARG_NAME(fcinfo, 0);
    let p: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);

    BoolGetDatum(!RE_compile_and_execute(
        p,
        NameStr(n),
        strlen(NameStr(n)) as c_int,
        REG_ADVANCED | REG_ICASE,
        PG_GET_COLLATION(fcinfo),
        0,
        null_mut(),
    ))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn texticregexeq(fcinfo: FunctionCallInfo) -> Datum {
    let s: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let p: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);

    BoolGetDatum(RE_compile_and_execute(
        p,
        VARDATA_ANY(s),
        VARSIZE_ANY_EXHDR(s) as c_int,
        REG_ADVANCED | REG_ICASE,
        PG_GET_COLLATION(fcinfo),
        0,
        null_mut(),
    ))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn texticregexne(fcinfo: FunctionCallInfo) -> Datum {
    let s: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let p: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);

    BoolGetDatum(!RE_compile_and_execute(
        p,
        VARDATA_ANY(s),
        VARSIZE_ANY_EXHDR(s) as c_int,
        REG_ADVANCED | REG_ICASE,
        PG_GET_COLLATION(fcinfo),
        0,
        null_mut(),
    ))
}

/*
 * textregexsubstr()
 *		Return a substring matched by a regular expression.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn textregexsubstr(fcinfo: FunctionCallInfo) -> Datum {
    let s: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let p: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let re: *mut regex_t;
    let mut pmatch: [regmatch_t; 2] = [regmatch_t { rm_so: 0, rm_eo: 0 }; 2];
    let so: c_int;
    let eo: c_int;

    /* Compile RE */
    re = RE_compile_and_cache(p, REG_ADVANCED, PG_GET_COLLATION(fcinfo));

    /*
     * We pass two regmatch_t structs to get info about the overall match and
     * the match for the first parenthesized subexpression (if any). If there
     * is a parenthesized subexpression, we return what it matched; else
     * return what the whole regexp matched.
     */
    if !RE_execute(
        re,
        VARDATA_ANY(s),
        VARSIZE_ANY_EXHDR(s) as c_int,
        2,
        pmatch.as_mut_ptr(),
    ) {
        PG_RETURN_NULL!(fcinfo); /* definitely no match */
    }

    if (*re).re_nsub > 0 {
        /* has parenthesized subexpressions, use the first one */
        so = pmatch[1].rm_so as c_int;
        eo = pmatch[1].rm_eo as c_int;
    } else {
        /* no parenthesized subexpression, use whole match */
        so = pmatch[0].rm_so as c_int;
        eo = pmatch[0].rm_eo as c_int;
    }

    /*
     * It is possible to have a match to the whole pattern but no match for a
     * subexpression; for example 'foo(bar)?' is considered to match 'foo' but
     * there is no subexpression match.  So this extra test for match failure
     * is not redundant.
     */
    if so < 0 || eo < 0 {
        PG_RETURN_NULL!(fcinfo);
    }

    DirectFunctionCall3(
        text_substr,
        PointerGetDatum(s),
        Int32GetDatum(so.wrapping_add(1)),
        Int32GetDatum(eo.wrapping_sub(so)),
    )
}

/*
 * textregexreplace_noopt()
 *		Return a string matched by a regular expression, with replacement.
 *
 * This version doesn't have an option argument: we default to case
 * sensitive match, replace the first instance only.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn textregexreplace_noopt(fcinfo: FunctionCallInfo) -> Datum {
    let s: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let p: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let r: *mut text = PG_GETARG_TEXT_PP(fcinfo, 2);

    PointerGetDatum(replace_text_regexp(
        s,
        p,
        r,
        REG_ADVANCED,
        PG_GET_COLLATION(fcinfo),
        0,
        1,
    ))
}

/*
 * textregexreplace()
 *		Return a string matched by a regular expression, with replacement.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn textregexreplace(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(textregexreplace);
    let s: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let p: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let r: *mut text = PG_GETARG_TEXT_PP(fcinfo, 2);
    let opt: *mut text = PG_GETARG_TEXT_PP(fcinfo, 3);
    let mut flags: pg_re_flags = pg_re_flags {
        cflags: 0,
        glob: false,
    };

    /*
     * regexp_replace() with four arguments will be preferentially resolved as
     * this form when the fourth argument is of type UNKNOWN.  However, the
     * user might have intended to call textregexreplace_extended_no_n.  If we
     * see flags that look like an integer, emit the same error that
     * parse_re_flags would, but add a HINT about how to fix it.
     */
    if VARSIZE_ANY_EXHDR(opt) > 0 {
        let opt_p: *mut c_char = VARDATA_ANY(opt);
        let end_p: *const c_char = opt_p.add(VARSIZE_ANY_EXHDR(opt));

        if *opt_p >= b'0' as c_char && *opt_p <= b'9' as c_char {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!(
                    "invalid regular expression option: \"%.*s\"",
                    pg_mblen_range(opt_p, end_p),
                    opt_p
                ),
                errhint!(
                    "If you meant to use regexp_replace() with a start parameter, cast the fourth argument to integer explicitly."
                )
            );
        }
    }

    parse_re_flags(&raw mut flags, opt);

    PointerGetDatum(replace_text_regexp(
        s,
        p,
        r,
        flags.cflags,
        PG_GET_COLLATION(fcinfo),
        0,
        if flags.glob { 0 } else { 1 },
    ))
}

/*
 * textregexreplace_extended()
 *		Return a string matched by a regular expression, with replacement.
 *		Extends textregexreplace by allowing a start position and the
 *		choice of the occurrence to replace (0 means all occurrences).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn textregexreplace_extended(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(textregexreplace_extended);
    let s: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let p: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let r: *mut text = PG_GETARG_TEXT_PP(fcinfo, 2);
    let mut start: c_int = 1;
    let mut n: c_int = 1;
    let flags: *mut text = PG_GETARG_TEXT_PP_IF_EXISTS(fcinfo, 5);
    let mut re_flags: pg_re_flags = pg_re_flags {
        cflags: 0,
        glob: false,
    };

    /* Collect optional parameters */
    if PG_NARGS(fcinfo) as c_int > 3 {
        start = PG_GETARG_INT32(fcinfo, 3);
        if start <= 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!(
                    "invalid value for parameter \"%s\": %d",
                    c"start".as_ptr(),
                    start
                )
            );
        }
    }
    if PG_NARGS(fcinfo) as c_int > 4 {
        n = PG_GETARG_INT32(fcinfo, 4);
        if n < 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("invalid value for parameter \"%s\": %d", c"n".as_ptr(), n)
            );
        }
    }

    /* Determine options */
    parse_re_flags(&raw mut re_flags, flags);

    /* If N was not specified, deduce it from the 'g' flag */
    if PG_NARGS(fcinfo) as c_int <= 4 {
        n = if re_flags.glob { 0 } else { 1 };
    }

    /* Do the replacement(s) */
    PointerGetDatum(replace_text_regexp(
        s,
        p,
        r,
        re_flags.cflags,
        PG_GET_COLLATION(fcinfo),
        start - 1,
        n,
    ))
}

/* This is separate to keep the opr_sanity regression test from complaining */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn textregexreplace_extended_no_n(fcinfo: FunctionCallInfo) -> Datum {
    textregexreplace_extended(fcinfo)
}

/* This is separate to keep the opr_sanity regression test from complaining */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn textregexreplace_extended_no_flags(fcinfo: FunctionCallInfo) -> Datum {
    textregexreplace_extended(fcinfo)
}

/*
 * similar_to_escape(), similar_escape()
 *
 * Convert a SQL "SIMILAR TO" regexp pattern to POSIX style, so it can be
 * used by our regexp engine.
 *
 * similar_escape_internal() is the common workhorse for three SQL-exposed
 * functions.  esc_text can be passed as NULL to select the default escape
 * (which is '\'), or as an empty string to select no escape character.
 */
unsafe fn similar_escape_internal(pat_text: *mut text, esc_text: *mut text) -> *mut text {
    pg_func!(similar_escape_internal);
    let result: *mut text;
    let mut p: *mut c_char;
    let mut e: *mut c_char;
    let mut r: *mut c_char;
    let mut plen: c_int;
    let elen: c_int;
    let pend: *const c_char;
    let mut afterescape: bool = false;
    let mut nquotes: c_int = 0;
    let mut bracket_depth: c_int = 0; /* square bracket nesting level */
    let mut charclass_pos: c_int = 0; /* position inside a character class */

    p = VARDATA_ANY(pat_text);
    plen = VARSIZE_ANY_EXHDR(pat_text) as c_int;
    pend = p.offset(plen as isize);
    if esc_text.is_null() {
        /* No ESCAPE clause provided; default to backslash as escape */
        e = c"\\".as_ptr().cast_mut();
        elen = 1;
    } else {
        e = VARDATA_ANY(esc_text);
        elen = VARSIZE_ANY_EXHDR(esc_text) as c_int;
        if elen == 0 {
            e = null_mut(); /* no escape character */
        } else if elen > 1 {
            let escape_mblen: c_int = pg_mbstrlen_with_len(e, elen);

            if escape_mblen > 1 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_ESCAPE_SEQUENCE),
                    errmsg!("invalid escape string"),
                    errhint!("Escape string must be empty or one character.")
                );
            }
        }
    }

    /*----------
     * We surround the transformed input string with
     *			^(?: ... )$
     * which requires some explanation.  We need "^" and "$" to force
     * the pattern to match the entire input string as per the SQL spec.
     * The "(?:" and ")" are a non-capturing set of parens; we have to have
     * parens in case the string contains "|", else the "^" and "$" will
     * be bound into the first and last alternatives which is not what we
     * want, and the parens must be non capturing because we don't want them
     * to count when selecting output for SUBSTRING.
     *
     * When the pattern is divided into three parts by escape-double-quotes,
     * what we emit is
     *			^(?:part1){1,1}?(part2){1,1}(?:part3)$
     * which requires even more explanation.  The "{1,1}?" on part1 makes it
     * non-greedy so that it will match the smallest possible amount of text
     * not the largest, as required by SQL.  The plain parens around part2
     * are capturing parens so that that part is what controls the result of
     * SUBSTRING.  The "{1,1}" forces part2 to be greedy, so that it matches
     * the largest possible amount of text; hence part3 must match the
     * smallest amount of text, as required by SQL.  We don't need an explicit
     * greediness marker on part3.  Note that this also confines the effects
     * of any "|" characters to the respective part, which is what we want.
     *
     * The SQL spec says that SUBSTRING's pattern must contain exactly two
     * escape-double-quotes, but we only complain if there's more than two.
     * With none, we act as though part1 and part3 are empty; with one, we
     * act as though part3 is empty.  Both behaviors fall out of omitting
     * the relevant part separators in the above expansion.  If the result
     * of this function is used in a plain regexp match (SIMILAR TO), the
     * escape-double-quotes have no effect on the match behavior.
     *
     * While we don't fully validate character classes (bracket expressions),
     * we do need to parse them well enough to know where they end.
     * "charclass_pos" tracks where we are in a character class.
     * Its value is uninteresting when bracket_depth is 0.
     * But when bracket_depth > 0, it will be
     *   1: right after the opening '[' (a following '^' will negate
     *      the class, while ']' is a literal character)
     *   2: right after a '^' after the opening '[' (']' is still a literal
     *      character)
     *   3 or more: further inside the character class (']' ends the class)
     *----------
     */

    /*
     * We need room for the prefix/postfix and part separators, plus as many
     * as 3 output bytes per input byte; since the input is at most 1GB this
     * can't overflow size_t.
     */
    /* VARHDRSZ + 23 is an int; the sum with the size_t is a size_t */
    result = palloc(((VARHDRSZ + 23) as Size).wrapping_add(3usize.wrapping_mul(plen as Size)))
        .cast::<text>();
    r = VARDATA(result);

    /* *r++ = '^'; *r++ = '('; *r++ = '?'; *r++ = ':'; */
    *r = b'^' as c_char;
    r = r.add(1);
    *r = b'(' as c_char;
    r = r.add(1);
    *r = b'?' as c_char;
    r = r.add(1);
    *r = b':' as c_char;
    r = r.add(1);

    while plen > 0 {
        let pchar: c_char = *p;

        /*
         * If both the escape character and the current character from the
         * pattern are multi-byte, we need to take the slow path.
         *
         * But if one of them is single-byte, we can process the pattern one
         * byte at a time, ignoring multi-byte characters.  (This works
         * because all server-encodings have the property that a valid
         * multi-byte character representation cannot contain the
         * representation of a valid single-byte character.)
         */

        if elen > 1 {
            let mblen: c_int = pg_mblen_range(p, pend);

            if mblen > 1 {
                /* slow, multi-byte path */
                if afterescape {
                    *r = b'\\' as c_char;
                    r = r.add(1);
                    memcpy(r.cast(), p.cast(), mblen as usize);
                    r = r.offset(mblen as isize);
                    afterescape = false;
                } else if !e.is_null()
                    && elen == mblen
                    && memcmp(e.cast(), p.cast(), mblen as usize) == 0
                {
                    /* SQL escape character; do not send to output */
                    afterescape = true;
                } else {
                    /*
                     * We know it's a multi-byte character, so we don't need
                     * to do all the comparisons to single-byte characters
                     * that we do below.
                     */
                    memcpy(r.cast(), p.cast(), mblen as usize);
                    r = r.offset(mblen as isize);
                }

                p = p.offset(mblen as isize);
                plen -= mblen;

                continue;
            }
        }

        /* fast path */
        if afterescape {
            /* escape-double-quote? */
            if pchar == b'"' as c_char && bracket_depth < 1 {
                /* emit appropriate part separator, per notes above */
                if nquotes == 0 {
                    /* *r++ = ')'; *r++ = '{'; ... *r++ = '?'; *r++ = '('; */
                    for c in *b"){1,1}?(" {
                        *r = c as c_char;
                        r = r.add(1);
                    }
                } else if nquotes == 1 {
                    /* *r++ = ')'; *r++ = '{'; ... *r++ = '?'; *r++ = ':'; */
                    for c in *b"){1,1}(?:" {
                        *r = c as c_char;
                        r = r.add(1);
                    }
                } else {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_INVALID_USE_OF_ESCAPE_CHARACTER),
                        errmsg!(
                            "SQL regular expression may not contain more than two escape-double-quote separators"
                        )
                    );
                }
                nquotes += 1;
            } else {
                /*
                 * We allow any character at all to be escaped; notably, this
                 * allows access to POSIX character-class escapes such as
                 * "\d".  The SQL spec is considerably more restrictive.
                 */
                *r = b'\\' as c_char;
                r = r.add(1);
                *r = pchar;
                r = r.add(1);

                /*
                 * If we encounter an escaped character in a character class,
                 * we are no longer at the beginning.
                 */
                charclass_pos = 3;
            }
            afterescape = false;
        } else if !e.is_null() && pchar == *e {
            /* SQL escape character; do not send to output */
            afterescape = true;
        } else if bracket_depth > 0 {
            /* inside a character class */
            if pchar == b'\\' as c_char {
                /*
                 * If we're here, backslash is not the SQL escape character,
                 * so treat it as a literal class element, which requires
                 * doubling it.  (This matches our behavior for backslashes
                 * outside character classes.)
                 */
                *r = b'\\' as c_char;
                r = r.add(1);
            }
            *r = pchar;
            r = r.add(1);

            /* parse the character class well enough to identify ending ']' */
            if pchar == b']' as c_char && charclass_pos > 2 {
                /* found the real end of a bracket pair */
                bracket_depth -= 1;
                /* don't reset charclass_pos, this may be an inner bracket */
            } else if pchar == b'[' as c_char {
                /* start of a nested bracket pair */
                bracket_depth += 1;

                /*
                 * We are no longer at the beginning of a character class.
                 * (The nested bracket pair is a collating element, not a
                 * character class in its own right.)
                 */
                charclass_pos = 3;
            } else if pchar == b'^' as c_char {
                /*
                 * A caret right after the opening bracket negates the
                 * character class.  In that case, the following will
                 * increment charclass_pos from 1 to 2, so that a following
                 * ']' is still a literal character and does not end the
                 * character class.  If we are further inside a character
                 * class, charclass_pos might get incremented past 3, which is
                 * fine.
                 */
                charclass_pos = charclass_pos.wrapping_add(1);
            } else {
                /*
                 * Anything else (including a backslash or leading ']') is an
                 * element of the character class, so we are no longer at the
                 * beginning of the class.
                 */
                charclass_pos = 3;
            }
        } else if pchar == b'[' as c_char {
            /* start of a character class */
            *r = pchar;
            r = r.add(1);
            bracket_depth = 1;
            charclass_pos = 1;
        } else if pchar == b'%' as c_char {
            *r = b'.' as c_char;
            r = r.add(1);
            *r = b'*' as c_char;
            r = r.add(1);
        } else if pchar == b'_' as c_char {
            *r = b'.' as c_char;
            r = r.add(1);
        } else if pchar == b'(' as c_char {
            /* convert to non-capturing parenthesis */
            *r = b'(' as c_char;
            r = r.add(1);
            *r = b'?' as c_char;
            r = r.add(1);
            *r = b':' as c_char;
            r = r.add(1);
        } else if pchar == b'\\' as c_char
            || pchar == b'.' as c_char
            || pchar == b'^' as c_char
            || pchar == b'$' as c_char
        {
            *r = b'\\' as c_char;
            r = r.add(1);
            *r = pchar;
            r = r.add(1);
        } else {
            *r = pchar;
            r = r.add(1);
        }
        /* p++, plen--; */
        p = p.add(1);
        plen -= 1;
    }

    *r = b')' as c_char;
    r = r.add(1);
    *r = b'$' as c_char;
    r = r.add(1);

    /* ptrdiff_t, converted to Size by the call */
    SET_VARSIZE(result, r.offset_from(result.cast::<c_char>()) as Size);

    result
}

/*
 * similar_to_escape(pattern, escape)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn similar_to_escape_2(fcinfo: FunctionCallInfo) -> Datum {
    let pat_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let esc_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let result: *mut text;

    result = similar_escape_internal(pat_text, esc_text);

    PointerGetDatum(result)
}

/*
 * similar_to_escape(pattern)
 * Inserts a default escape character.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn similar_to_escape_1(fcinfo: FunctionCallInfo) -> Datum {
    let pat_text: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let result: *mut text;

    result = similar_escape_internal(pat_text, null_mut());

    PointerGetDatum(result)
}

/*
 * similar_escape(pattern, escape)
 *
 * Legacy function for compatibility with views stored using the
 * pre-v13 expansion of SIMILAR TO.  Unlike the above functions, this
 * is non-strict, which leads to not-per-spec handling of "ESCAPE NULL".
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn similar_escape(fcinfo: FunctionCallInfo) -> Datum {
    let pat_text: *mut text;
    let esc_text: *mut text;
    let result: *mut text;

    /* This function is not strict, so must test explicitly */
    if PG_ARGISNULL(fcinfo, 0) {
        PG_RETURN_NULL!(fcinfo);
    }
    pat_text = PG_GETARG_TEXT_PP(fcinfo, 0);

    if PG_ARGISNULL(fcinfo, 1) {
        esc_text = null_mut(); /* use default escape character */
    } else {
        esc_text = PG_GETARG_TEXT_PP(fcinfo, 1);
    }

    result = similar_escape_internal(pat_text, esc_text);

    PointerGetDatum(result)
}

/*
 * regexp_count()
 *		Return the number of matches of a pattern within a string.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn regexp_count(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(regexp_count);
    let str: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let pattern: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let mut start: c_int = 1;
    let flags: *mut text = PG_GETARG_TEXT_PP_IF_EXISTS(fcinfo, 3);
    let mut re_flags: pg_re_flags = pg_re_flags {
        cflags: 0,
        glob: false,
    };
    let matchctx: *mut regexp_matches_ctx;

    /* Collect optional parameters */
    if PG_NARGS(fcinfo) as c_int > 2 {
        start = PG_GETARG_INT32(fcinfo, 2);
        if start <= 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!(
                    "invalid value for parameter \"%s\": %d",
                    c"start".as_ptr(),
                    start
                )
            );
        }
    }

    /* Determine options */
    parse_re_flags(&raw mut re_flags, flags);
    /* User mustn't specify 'g' */
    if re_flags.glob {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            /* translator: %s is a SQL function name */
            errmsg!(
                "%s does not support the \"global\" option",
                c"regexp_count()".as_ptr()
            )
        );
    }
    /* But we find all the matches anyway */
    re_flags.glob = true;

    /* Do the matching */
    matchctx = setup_regexp_matches(
        str,
        pattern,
        &raw mut re_flags,
        start - 1,
        PG_GET_COLLATION(fcinfo),
        false, /* can ignore subexprs */
        false,
        false,
    );

    Int32GetDatum((*matchctx).nmatches)
}

/* This is separate to keep the opr_sanity regression test from complaining */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn regexp_count_no_start(fcinfo: FunctionCallInfo) -> Datum {
    regexp_count(fcinfo)
}

/* This is separate to keep the opr_sanity regression test from complaining */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn regexp_count_no_flags(fcinfo: FunctionCallInfo) -> Datum {
    regexp_count(fcinfo)
}

/*
 * regexp_instr()
 *		Return the match's position within the string
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn regexp_instr(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(regexp_instr);
    let str: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let pattern: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let mut start: c_int = 1;
    let mut n: c_int = 1;
    let mut endoption: c_int = 0;
    let flags: *mut text = PG_GETARG_TEXT_PP_IF_EXISTS(fcinfo, 5);
    let mut subexpr: c_int = 0;
    let mut pos: c_int;
    let mut re_flags: pg_re_flags = pg_re_flags {
        cflags: 0,
        glob: false,
    };
    let matchctx: *mut regexp_matches_ctx;

    /* Collect optional parameters */
    if PG_NARGS(fcinfo) as c_int > 2 {
        start = PG_GETARG_INT32(fcinfo, 2);
        if start <= 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!(
                    "invalid value for parameter \"%s\": %d",
                    c"start".as_ptr(),
                    start
                )
            );
        }
    }
    if PG_NARGS(fcinfo) as c_int > 3 {
        n = PG_GETARG_INT32(fcinfo, 3);
        if n <= 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("invalid value for parameter \"%s\": %d", c"n".as_ptr(), n)
            );
        }
    }
    if PG_NARGS(fcinfo) as c_int > 4 {
        endoption = PG_GETARG_INT32(fcinfo, 4);
        if endoption != 0 && endoption != 1 {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!(
                    "invalid value for parameter \"%s\": %d",
                    c"endoption".as_ptr(),
                    endoption
                )
            );
        }
    }
    if PG_NARGS(fcinfo) as c_int > 6 {
        subexpr = PG_GETARG_INT32(fcinfo, 6);
        if subexpr < 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!(
                    "invalid value for parameter \"%s\": %d",
                    c"subexpr".as_ptr(),
                    subexpr
                )
            );
        }
    }

    /* Determine options */
    parse_re_flags(&raw mut re_flags, flags);
    /* User mustn't specify 'g' */
    if re_flags.glob {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            /* translator: %s is a SQL function name */
            errmsg!(
                "%s does not support the \"global\" option",
                c"regexp_instr()".as_ptr()
            )
        );
    }
    /* But we find all the matches anyway */
    re_flags.glob = true;

    /* Do the matching */
    matchctx = setup_regexp_matches(
        str,
        pattern,
        &raw mut re_flags,
        start - 1,
        PG_GET_COLLATION(fcinfo),
        subexpr > 0, /* need submatches? */
        false,
        false,
    );

    /* When n exceeds matches return 0 (includes case of no matches) */
    if n > (*matchctx).nmatches {
        return Int32GetDatum(0);
    }

    /* When subexpr exceeds number of subexpressions return 0 */
    if subexpr > (*matchctx).npatterns {
        return Int32GetDatum(0);
    }

    /* Select the appropriate match position to return */
    pos = (n - 1).wrapping_mul((*matchctx).npatterns);
    if subexpr > 0 {
        pos = pos.wrapping_add(subexpr - 1);
    }
    pos = pos.wrapping_mul(2);
    if endoption == 1 {
        pos = pos.wrapping_add(1);
    }

    if *(*matchctx).match_locs.offset(pos as isize) >= 0 {
        Int32GetDatum((*(*matchctx).match_locs.offset(pos as isize)).wrapping_add(1))
    } else {
        Int32GetDatum(0) /* position not identifiable */
    }
}

/* This is separate to keep the opr_sanity regression test from complaining */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn regexp_instr_no_start(fcinfo: FunctionCallInfo) -> Datum {
    regexp_instr(fcinfo)
}

/* This is separate to keep the opr_sanity regression test from complaining */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn regexp_instr_no_n(fcinfo: FunctionCallInfo) -> Datum {
    regexp_instr(fcinfo)
}

/* This is separate to keep the opr_sanity regression test from complaining */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn regexp_instr_no_endoption(fcinfo: FunctionCallInfo) -> Datum {
    regexp_instr(fcinfo)
}

/* This is separate to keep the opr_sanity regression test from complaining */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn regexp_instr_no_flags(fcinfo: FunctionCallInfo) -> Datum {
    regexp_instr(fcinfo)
}

/* This is separate to keep the opr_sanity regression test from complaining */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn regexp_instr_no_subexpr(fcinfo: FunctionCallInfo) -> Datum {
    regexp_instr(fcinfo)
}

/*
 * regexp_like()
 *		Test for a pattern match within a string.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn regexp_like(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(regexp_like);
    let str: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let pattern: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let flags: *mut text = PG_GETARG_TEXT_PP_IF_EXISTS(fcinfo, 2);
    let mut re_flags: pg_re_flags = pg_re_flags {
        cflags: 0,
        glob: false,
    };

    /* Determine options */
    parse_re_flags(&raw mut re_flags, flags);
    /* User mustn't specify 'g' */
    if re_flags.glob {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            /* translator: %s is a SQL function name */
            errmsg!(
                "%s does not support the \"global\" option",
                c"regexp_like()".as_ptr()
            )
        );
    }

    /* Otherwise it's like textregexeq/texticregexeq */
    BoolGetDatum(RE_compile_and_execute(
        pattern,
        VARDATA_ANY(str),
        VARSIZE_ANY_EXHDR(str) as c_int,
        re_flags.cflags,
        PG_GET_COLLATION(fcinfo),
        0,
        null_mut(),
    ))
}

/* This is separate to keep the opr_sanity regression test from complaining */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn regexp_like_no_flags(fcinfo: FunctionCallInfo) -> Datum {
    regexp_like(fcinfo)
}

/*
 * regexp_match()
 *		Return the first substring(s) matching a pattern within a string.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn regexp_match(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(regexp_match);
    let orig_str: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let pattern: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let flags: *mut text = PG_GETARG_TEXT_PP_IF_EXISTS(fcinfo, 2);
    let mut re_flags: pg_re_flags = pg_re_flags {
        cflags: 0,
        glob: false,
    };
    let matchctx: *mut regexp_matches_ctx;

    /* Determine options */
    parse_re_flags(&raw mut re_flags, flags);
    /* User mustn't specify 'g' */
    if re_flags.glob {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            /* translator: %s is a SQL function name */
            errmsg!(
                "%s does not support the \"global\" option",
                c"regexp_match()".as_ptr()
            ),
            errhint!("Use the regexp_matches function instead.")
        );
    }

    matchctx = setup_regexp_matches(
        orig_str,
        pattern,
        &raw mut re_flags,
        0,
        PG_GET_COLLATION(fcinfo),
        true,
        false,
        false,
    );

    if (*matchctx).nmatches == 0 {
        PG_RETURN_NULL!(fcinfo);
    }

    Assert!((*matchctx).nmatches == 1);

    /* Create workspace that build_regexp_match_result needs */
    (*matchctx).elems = palloc_array::<Datum>((*matchctx).npatterns as Size);
    (*matchctx).nulls = palloc_array::<bool>((*matchctx).npatterns as Size);

    PointerGetDatum(build_regexp_match_result(matchctx))
}

/* This is separate to keep the opr_sanity regression test from complaining */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn regexp_match_no_flags(fcinfo: FunctionCallInfo) -> Datum {
    regexp_match(fcinfo)
}

/*
 * regexp_matches()
 *		Return a table of all matches of a pattern within a string.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn regexp_matches(fcinfo: FunctionCallInfo) -> Datum {
    let mut funcctx: *mut FuncCallContext;
    let mut matchctx: *mut regexp_matches_ctx;

    if SRF_IS_FIRSTCALL(fcinfo) {
        let pattern: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
        let flags: *mut text = PG_GETARG_TEXT_PP_IF_EXISTS(fcinfo, 2);
        let mut re_flags: pg_re_flags = pg_re_flags {
            cflags: 0,
            glob: false,
        };
        let oldcontext: MemoryContext;

        funcctx = SRF_FIRSTCALL_INIT(fcinfo);
        oldcontext = MemoryContextSwitchTo((*funcctx).multi_call_memory_ctx);

        /* Determine options */
        parse_re_flags(&raw mut re_flags, flags);

        /* be sure to copy the input string into the multi-call ctx */
        matchctx = setup_regexp_matches(
            PG_GETARG_TEXT_P_COPY(fcinfo, 0),
            pattern,
            &raw mut re_flags,
            0,
            PG_GET_COLLATION(fcinfo),
            true,
            false,
            false,
        );

        /* Pre-create workspace that build_regexp_match_result needs */
        (*matchctx).elems = palloc_array::<Datum>((*matchctx).npatterns as Size);
        (*matchctx).nulls = palloc_array::<bool>((*matchctx).npatterns as Size);

        MemoryContextSwitchTo(oldcontext);
        (*funcctx).user_fctx = matchctx.cast();
    }

    funcctx = SRF_PERCALL_SETUP(fcinfo);
    matchctx = (*funcctx).user_fctx as *mut regexp_matches_ctx;

    if (*matchctx).next_match < (*matchctx).nmatches {
        let result_ary: *mut ArrayType;

        result_ary = build_regexp_match_result(matchctx);
        (*matchctx).next_match += 1;
        SRF_RETURN_NEXT!(fcinfo, funcctx, PointerGetDatum(result_ary));
    }

    SRF_RETURN_DONE!(fcinfo, funcctx);
}

/* This is separate to keep the opr_sanity regression test from complaining */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn regexp_matches_no_flags(fcinfo: FunctionCallInfo) -> Datum {
    regexp_matches(fcinfo)
}

/*
 * setup_regexp_matches --- do the initial matching for regexp_match,
 *		regexp_split, and related functions
 *
 * To avoid having to re-find the compiled pattern on each call, we do
 * all the matching in one swoop.  The returned regexp_matches_ctx contains
 * the locations of all the substrings matching the pattern.
 *
 * start_search: the character (not byte) offset in orig_str at which to
 * begin the search.  Returned positions are relative to orig_str anyway.
 * use_subpatterns: collect data about matches to parenthesized subexpressions.
 * ignore_degenerate: ignore zero-length matches.
 * fetching_unmatched: caller wants to fetch unmatched substrings.
 *
 * We don't currently assume that fetching_unmatched is exclusive of fetching
 * the matched text too; if it's set, the conversion buffer is large enough to
 * fetch any single matched or unmatched string, but not any larger
 * substring.  (In practice, when splitting the matches are usually small
 * anyway, and it didn't seem worth complicating the code further.)
 */
#[allow(clippy::too_many_arguments)]
unsafe fn setup_regexp_matches(
    orig_str: *mut text,
    pattern: *mut text,
    re_flags: *mut pg_re_flags,
    mut start_search: c_int,
    collation: Oid,
    mut use_subpatterns: bool,
    ignore_degenerate: bool,
    fetching_unmatched: bool,
) -> *mut regexp_matches_ctx {
    pg_func!(setup_regexp_matches);
    let matchctx: *mut regexp_matches_ctx = palloc0_object::<regexp_matches_ctx>();
    let eml: c_int = pg_database_encoding_max_length();
    let orig_len: c_int;
    let wide_str: *mut pg_wchar;
    let wide_len: c_int;
    let mut cflags: c_int;
    let cpattern: *mut regex_t;
    let pmatch: *mut regmatch_t;
    let pmatch_len: c_int;
    let mut array_len: c_int;
    let mut array_idx: c_int;
    let mut prev_match_end: c_int;
    let mut prev_valid_match_end: c_int;
    let mut maxlen: c_int = 0; /* largest fetch length in characters */

    /* save original string --- we'll extract result substrings from it */
    (*matchctx).orig_str = orig_str;

    /* convert string to pg_wchar form for matching */
    orig_len = VARSIZE_ANY_EXHDR(orig_str) as c_int;
    wide_str = palloc_array::<pg_wchar>(orig_len.wrapping_add(1) as Size);
    wide_len = pg_mb2wchar_with_len(VARDATA_ANY(orig_str), wide_str, orig_len);

    /* set up the compiled pattern */
    cflags = (*re_flags).cflags;
    if !use_subpatterns {
        cflags |= REG_NOSUB;
    }
    cpattern = RE_compile_and_cache(pattern, cflags, collation);

    /* do we want to remember subpatterns? */
    if use_subpatterns && (*cpattern).re_nsub > 0 {
        (*matchctx).npatterns = (*cpattern).re_nsub as c_int;
        pmatch_len = (*cpattern).re_nsub.wrapping_add(1) as c_int;
    } else {
        use_subpatterns = false;
        (*matchctx).npatterns = 1;
        pmatch_len = 1;
    }

    /* temporary output space for RE package */
    pmatch = palloc_array::<regmatch_t>(pmatch_len as Size);

    /*
     * the real output space (grown dynamically if needed)
     *
     * use values 2^n-1, not 2^n, so that we hit the limit at 2^28-1 rather
     * than at 2^27
     */
    array_len = if (*re_flags).glob { 255 } else { 31 };
    (*matchctx).match_locs = palloc_array::<c_int>(array_len as Size);
    array_idx = 0;

    /* search for the pattern, perhaps repeatedly */
    prev_match_end = 0;
    prev_valid_match_end = 0;
    while RE_wchar_execute(
        cpattern,
        wide_str,
        wide_len,
        start_search,
        pmatch_len,
        pmatch,
    ) {
        /*
         * If requested, ignore degenerate matches, which are zero-length
         * matches occurring at the start or end of a string or just after a
         * previous match.
         */
        /* rm_so and rm_eo are longs: the comparisons are done in long */
        if !ignore_degenerate
            || ((*pmatch).rm_so < wide_len as regoff_t
                && (*pmatch).rm_eo > prev_match_end as regoff_t)
        {
            /* enlarge output space if needed */
            while array_idx
                .wrapping_add((*matchctx).npatterns.wrapping_mul(2))
                .wrapping_add(1)
                > array_len
            {
                array_len = array_len.wrapping_add(array_len + 1); /* 2^n-1 => 2^(n+1)-1 */
                /* int compared with size_t: computed in size_t */
                if array_len as Size > MaxAllocSize / size_of::<c_int>() {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
                        errmsg!("too many regular expression matches")
                    );
                }
                (*matchctx).match_locs = repalloc(
                    (*matchctx).match_locs.cast(),
                    size_of::<c_int>().wrapping_mul(array_len as Size),
                )
                .cast::<c_int>();
            }

            /* save this match's locations */
            if use_subpatterns {
                let mut i: c_int;

                i = 1;
                while i <= (*matchctx).npatterns {
                    let so: c_int = (*pmatch.offset(i as isize)).rm_so as c_int;
                    let eo: c_int = (*pmatch.offset(i as isize)).rm_eo as c_int;

                    /* match_locs[array_idx++] = so; match_locs[array_idx++] = eo; */
                    *(*matchctx).match_locs.offset(array_idx as isize) = so;
                    array_idx += 1;
                    *(*matchctx).match_locs.offset(array_idx as isize) = eo;
                    array_idx += 1;
                    if so >= 0 && eo >= 0 && eo.wrapping_sub(so) > maxlen {
                        maxlen = eo.wrapping_sub(so);
                    }
                    i += 1;
                }
            } else {
                let so: c_int = (*pmatch).rm_so as c_int;
                let eo: c_int = (*pmatch).rm_eo as c_int;

                *(*matchctx).match_locs.offset(array_idx as isize) = so;
                array_idx += 1;
                *(*matchctx).match_locs.offset(array_idx as isize) = eo;
                array_idx += 1;
                if so >= 0 && eo >= 0 && eo.wrapping_sub(so) > maxlen {
                    maxlen = eo.wrapping_sub(so);
                }
            }
            (*matchctx).nmatches += 1;

            /*
             * check length of unmatched portion between end of previous valid
             * (nondegenerate, or degenerate but not ignored) match and start
             * of current one
             */
            /* computed in long, as rm_so is a long; maxlen gets the truncation */
            if fetching_unmatched
                && (*pmatch).rm_so >= 0
                && (*pmatch)
                    .rm_so
                    .wrapping_sub(prev_valid_match_end as regoff_t)
                    > maxlen as regoff_t
            {
                maxlen = (*pmatch)
                    .rm_so
                    .wrapping_sub(prev_valid_match_end as regoff_t)
                    as c_int;
            }
            prev_valid_match_end = (*pmatch).rm_eo as c_int;
        }
        prev_match_end = (*pmatch).rm_eo as c_int;

        /* if not glob, stop after one match */
        if !(*re_flags).glob {
            break;
        }

        /*
         * Advance search position.  Normally we start the next search at the
         * end of the previous match; but if the match was of zero length, we
         * have to advance by one character, or we'd just find the same match
         * again.
         */
        start_search = prev_match_end;
        if (*pmatch).rm_so == (*pmatch).rm_eo {
            start_search += 1;
        }
        if start_search > wide_len {
            break;
        }
    }

    /*
     * check length of unmatched portion between end of last match and end of
     * input string
     */
    if fetching_unmatched && wide_len.wrapping_sub(prev_valid_match_end) > maxlen {
        maxlen = wide_len.wrapping_sub(prev_valid_match_end);
    }

    /*
     * Keep a note of the end position of the string for the benefit of
     * splitting code.
     */
    *(*matchctx).match_locs.offset(array_idx as isize) = wide_len;

    if eml > 1 {
        let conv_bufsiz: c_int;

        /*
         * Make the conversion buffer large enough for any substring of
         * interest. We can't use the original string's byte length as a
         * tighter bound, because that assumes the input is validly encoded;
         * but pg_mb2wchar_with_len() can accept strings that are invalid in
         * the database encoding, and converting such a character back to
         * multibyte form can take more bytes than it did in the input.
         *
         * This can't overflow, nor exceed what palloc will accept: maxlen is
         * at most wide_len, which is at most orig_len, and we have already
         * successfully allocated (orig_len + 1) * sizeof(pg_wchar) bytes for
         * wide_str. That relies on eml being no more than sizeof(pg_wchar),
         * which is true of all supported encodings.
         */
        Assert!(eml as usize <= size_of::<pg_wchar>());
        conv_bufsiz = maxlen.wrapping_mul(eml).wrapping_add(1);

        (*matchctx).conv_buf = palloc(conv_bufsiz as Size).cast();
        (*matchctx).conv_bufsiz = conv_bufsiz;
        (*matchctx).wide_str = wide_str;
    } else {
        /* No need to keep the wide string if we're in a single-byte charset. */
        pfree(wide_str.cast());
        (*matchctx).wide_str = null_mut();
        (*matchctx).conv_buf = null_mut();
        (*matchctx).conv_bufsiz = 0;
    }

    /* Clean up temp storage */
    pfree(pmatch.cast());

    matchctx
}

/*
 * build_regexp_match_result - build output array for current match
 */
unsafe fn build_regexp_match_result(matchctx: *mut regexp_matches_ctx) -> *mut ArrayType {
    let buf: *mut c_char = (*matchctx).conv_buf;
    let elems: *mut Datum = (*matchctx).elems;
    let nulls: *mut bool = (*matchctx).nulls;
    let mut dims: [c_int; 1] = [0; 1];
    let mut lbs: [c_int; 1] = [0; 1];
    let mut loc: c_int;
    let mut i: c_int;

    /* Extract matching substrings from the original string */
    loc = (*matchctx)
        .next_match
        .wrapping_mul((*matchctx).npatterns)
        .wrapping_mul(2);
    i = 0;
    while i < (*matchctx).npatterns {
        /* so = match_locs[loc++]; eo = match_locs[loc++]; */
        let so: c_int = *(*matchctx).match_locs.offset(loc as isize);
        loc += 1;
        let eo: c_int = *(*matchctx).match_locs.offset(loc as isize);
        loc += 1;

        if so < 0 || eo < 0 {
            *elems.offset(i as isize) = 0 as Datum;
            *nulls.offset(i as isize) = true;
        } else if !buf.is_null() {
            let len: c_int = pg_wchar2mb_with_len(
                (*matchctx).wide_str.offset(so as isize),
                buf,
                eo.wrapping_sub(so),
            );

            Assert!(len < (*matchctx).conv_bufsiz);
            *elems.offset(i as isize) = PointerGetDatum(cstring_to_text_with_len(buf, len));
            *nulls.offset(i as isize) = false;
        } else {
            *elems.offset(i as isize) = DirectFunctionCall3(
                text_substr,
                PointerGetDatum((*matchctx).orig_str),
                Int32GetDatum(so.wrapping_add(1)),
                Int32GetDatum(eo.wrapping_sub(so)),
            );
            *nulls.offset(i as isize) = false;
        }
        i += 1;
    }

    /* And form an array */
    dims[0] = (*matchctx).npatterns;
    lbs[0] = 1;
    /* XXX: this hardcodes assumptions about the text type */
    construct_md_array(
        elems,
        nulls,
        1,
        dims.as_mut_ptr(),
        lbs.as_mut_ptr(),
        TEXTOID as Oid,
        -1,
        false,
        TYPALIGN_INT as c_char,
    )
}

/*
 * regexp_split_to_table()
 *		Split the string at matches of the pattern, returning the
 *		split-out substrings as a table.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn regexp_split_to_table(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(regexp_split_to_table);
    let mut funcctx: *mut FuncCallContext;
    let mut splitctx: *mut regexp_matches_ctx;

    if SRF_IS_FIRSTCALL(fcinfo) {
        let pattern: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
        let flags: *mut text = PG_GETARG_TEXT_PP_IF_EXISTS(fcinfo, 2);
        let mut re_flags: pg_re_flags = pg_re_flags {
            cflags: 0,
            glob: false,
        };
        let oldcontext: MemoryContext;

        funcctx = SRF_FIRSTCALL_INIT(fcinfo);
        oldcontext = MemoryContextSwitchTo((*funcctx).multi_call_memory_ctx);

        /* Determine options */
        parse_re_flags(&raw mut re_flags, flags);
        /* User mustn't specify 'g' */
        if re_flags.glob {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                /* translator: %s is a SQL function name */
                errmsg!(
                    "%s does not support the \"global\" option",
                    c"regexp_split_to_table()".as_ptr()
                )
            );
        }
        /* But we find all the matches anyway */
        re_flags.glob = true;

        /* be sure to copy the input string into the multi-call ctx */
        splitctx = setup_regexp_matches(
            PG_GETARG_TEXT_P_COPY(fcinfo, 0),
            pattern,
            &raw mut re_flags,
            0,
            PG_GET_COLLATION(fcinfo),
            false,
            true,
            true,
        );

        MemoryContextSwitchTo(oldcontext);
        (*funcctx).user_fctx = splitctx.cast();
    }

    funcctx = SRF_PERCALL_SETUP(fcinfo);
    splitctx = (*funcctx).user_fctx as *mut regexp_matches_ctx;

    if (*splitctx).next_match <= (*splitctx).nmatches {
        let result: Datum = build_regexp_split_result(splitctx);

        (*splitctx).next_match += 1;
        SRF_RETURN_NEXT!(fcinfo, funcctx, result);
    }

    SRF_RETURN_DONE!(fcinfo, funcctx);
}

/* This is separate to keep the opr_sanity regression test from complaining */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn regexp_split_to_table_no_flags(fcinfo: FunctionCallInfo) -> Datum {
    regexp_split_to_table(fcinfo)
}

/*
 * regexp_split_to_array()
 *		Split the string at matches of the pattern, returning the
 *		split-out substrings as an array.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn regexp_split_to_array(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(regexp_split_to_array);
    let mut astate: *mut ArrayBuildState = null_mut();
    let mut re_flags: pg_re_flags = pg_re_flags {
        cflags: 0,
        glob: false,
    };
    let splitctx: *mut regexp_matches_ctx;

    /* Determine options */
    parse_re_flags(&raw mut re_flags, PG_GETARG_TEXT_PP_IF_EXISTS(fcinfo, 2));
    /* User mustn't specify 'g' */
    if re_flags.glob {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            /* translator: %s is a SQL function name */
            errmsg!(
                "%s does not support the \"global\" option",
                c"regexp_split_to_array()".as_ptr()
            )
        );
    }
    /* But we find all the matches anyway */
    re_flags.glob = true;

    splitctx = setup_regexp_matches(
        PG_GETARG_TEXT_PP(fcinfo, 0),
        PG_GETARG_TEXT_PP(fcinfo, 1),
        &raw mut re_flags,
        0,
        PG_GET_COLLATION(fcinfo),
        false,
        true,
        true,
    );

    while (*splitctx).next_match <= (*splitctx).nmatches {
        astate = accumArrayResult(
            astate,
            build_regexp_split_result(splitctx),
            false,
            TEXTOID as Oid,
            CurrentMemoryContext,
        );
        (*splitctx).next_match += 1;
    }

    makeArrayResult(astate, CurrentMemoryContext)
}

/* This is separate to keep the opr_sanity regression test from complaining */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn regexp_split_to_array_no_flags(fcinfo: FunctionCallInfo) -> Datum {
    regexp_split_to_array(fcinfo)
}

/*
 * build_regexp_split_result - build output string for current match
 *
 * We return the string between the current match and the previous one,
 * or the string after the last match when next_match == nmatches.
 */
unsafe fn build_regexp_split_result(splitctx: *mut regexp_matches_ctx) -> Datum {
    pg_func!(build_regexp_split_result);
    let buf: *mut c_char = (*splitctx).conv_buf;
    let startpos: c_int;
    let endpos: c_int;

    if (*splitctx).next_match > 0 {
        startpos = *(*splitctx)
            .match_locs
            .offset(((*splitctx).next_match * 2 - 1) as isize);
    } else {
        startpos = 0;
    }
    if startpos < 0 {
        elog!(ERROR, "invalid match ending position");
    }

    endpos = *(*splitctx)
        .match_locs
        .offset(((*splitctx).next_match * 2) as isize);
    if endpos < startpos {
        elog!(ERROR, "invalid match starting position");
    }

    if !buf.is_null() {
        let len: c_int;

        len = pg_wchar2mb_with_len(
            (*splitctx).wide_str.offset(startpos as isize),
            buf,
            endpos.wrapping_sub(startpos),
        );
        Assert!(len < (*splitctx).conv_bufsiz);
        PointerGetDatum(cstring_to_text_with_len(buf, len))
    } else {
        DirectFunctionCall3(
            text_substr,
            PointerGetDatum((*splitctx).orig_str),
            Int32GetDatum(startpos.wrapping_add(1)),
            Int32GetDatum(endpos.wrapping_sub(startpos)),
        )
    }
}

/*
 * regexp_substr()
 *		Return the substring that matches a regular expression pattern
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn regexp_substr(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(regexp_substr);
    let str: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let pattern: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let mut start: c_int = 1;
    let mut n: c_int = 1;
    let flags: *mut text = PG_GETARG_TEXT_PP_IF_EXISTS(fcinfo, 4);
    let mut subexpr: c_int = 0;
    let so: c_int;
    let eo: c_int;
    let mut pos: c_int;
    let mut re_flags: pg_re_flags = pg_re_flags {
        cflags: 0,
        glob: false,
    };
    let matchctx: *mut regexp_matches_ctx;

    /* Collect optional parameters */
    if PG_NARGS(fcinfo) as c_int > 2 {
        start = PG_GETARG_INT32(fcinfo, 2);
        if start <= 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!(
                    "invalid value for parameter \"%s\": %d",
                    c"start".as_ptr(),
                    start
                )
            );
        }
    }
    if PG_NARGS(fcinfo) as c_int > 3 {
        n = PG_GETARG_INT32(fcinfo, 3);
        if n <= 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("invalid value for parameter \"%s\": %d", c"n".as_ptr(), n)
            );
        }
    }
    if PG_NARGS(fcinfo) as c_int > 5 {
        subexpr = PG_GETARG_INT32(fcinfo, 5);
        if subexpr < 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!(
                    "invalid value for parameter \"%s\": %d",
                    c"subexpr".as_ptr(),
                    subexpr
                )
            );
        }
    }

    /* Determine options */
    parse_re_flags(&raw mut re_flags, flags);
    /* User mustn't specify 'g' */
    if re_flags.glob {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            /* translator: %s is a SQL function name */
            errmsg!(
                "%s does not support the \"global\" option",
                c"regexp_substr()".as_ptr()
            )
        );
    }
    /* But we find all the matches anyway */
    re_flags.glob = true;

    /* Do the matching */
    matchctx = setup_regexp_matches(
        str,
        pattern,
        &raw mut re_flags,
        start - 1,
        PG_GET_COLLATION(fcinfo),
        subexpr > 0, /* need submatches? */
        false,
        false,
    );

    /* When n exceeds matches return NULL (includes case of no matches) */
    if n > (*matchctx).nmatches {
        PG_RETURN_NULL!(fcinfo);
    }

    /* When subexpr exceeds number of subexpressions return NULL */
    if subexpr > (*matchctx).npatterns {
        PG_RETURN_NULL!(fcinfo);
    }

    /* Select the appropriate match position to return */
    pos = (n - 1).wrapping_mul((*matchctx).npatterns);
    if subexpr > 0 {
        pos = pos.wrapping_add(subexpr - 1);
    }
    pos = pos.wrapping_mul(2);
    so = *(*matchctx).match_locs.offset(pos as isize);
    eo = *(*matchctx).match_locs.offset(pos.wrapping_add(1) as isize);

    if so < 0 || eo < 0 {
        PG_RETURN_NULL!(fcinfo); /* unidentifiable location */
    }

    DirectFunctionCall3(
        text_substr,
        PointerGetDatum((*matchctx).orig_str),
        Int32GetDatum(so.wrapping_add(1)),
        Int32GetDatum(eo.wrapping_sub(so)),
    )
}

/* This is separate to keep the opr_sanity regression test from complaining */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn regexp_substr_no_start(fcinfo: FunctionCallInfo) -> Datum {
    regexp_substr(fcinfo)
}

/* This is separate to keep the opr_sanity regression test from complaining */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn regexp_substr_no_n(fcinfo: FunctionCallInfo) -> Datum {
    regexp_substr(fcinfo)
}

/* This is separate to keep the opr_sanity regression test from complaining */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn regexp_substr_no_flags(fcinfo: FunctionCallInfo) -> Datum {
    regexp_substr(fcinfo)
}

/* This is separate to keep the opr_sanity regression test from complaining */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn regexp_substr_no_subexpr(fcinfo: FunctionCallInfo) -> Datum {
    regexp_substr(fcinfo)
}

/*
 * regexp_fixed_prefix - extract fixed prefix, if any, for a regexp
 *
 * The result is NULL if there is no fixed prefix, else a palloc'd string.
 * If it is an exact match, not just a prefix, *exact is returned as true.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn regexp_fixed_prefix(
    text_re: *mut text,
    case_insensitive: bool,
    collation: Oid,
    exact: *mut bool,
) -> *mut c_char {
    pg_func!(regexp_fixed_prefix);
    let result: *mut c_char;
    let re: *mut regex_t;
    let mut cflags: c_int;
    let re_result: c_int;
    let mut str: *mut pg_wchar = null_mut();
    let mut slen: usize = 0;
    let maxlen: usize;
    let mut errMsg: [c_char; 100] = [0; 100];

    *exact = false; /* default result */

    /* Compile RE */
    cflags = REG_ADVANCED;
    if case_insensitive {
        cflags |= REG_ICASE;
    }

    re = RE_compile_and_cache(text_re, cflags | REG_NOSUB, collation);

    /* Examine it to see if there's a fixed prefix */
    re_result = pg_regprefix(re, &raw mut str, &raw mut slen);

    match re_result {
        REG_NOMATCH => {
            return null_mut();
        }

        REG_PREFIX => { /* continue with wchar conversion */ }

        REG_EXACT => {
            *exact = true;
            /* continue with wchar conversion */
        }

        _ => {
            /* re failed??? */
            pg_regerror(
                re_result,
                re,
                errMsg.as_mut_ptr(),
                size_of::<[c_char; 100]>(),
            );
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_REGULAR_EXPRESSION),
                errmsg!("regular expression failed: %s", errMsg.as_ptr())
            );
        }
    }

    /* Convert pg_wchar result back to database encoding */
    /* int * size_t is computed in size_t */
    maxlen = (pg_database_encoding_max_length() as usize)
        .wrapping_mul(slen)
        .wrapping_add(1);
    result = palloc(maxlen).cast();
    /* slen is converted to int for the call, and the int result to size_t */
    slen = pg_wchar2mb_with_len(str, result, slen as c_int) as usize;
    Assert!(slen < maxlen);

    pfree(str.cast());

    result
}
