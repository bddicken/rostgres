/*-------------------------------------------------------------------------
 *
 * like_match.rs
 *	  LIKE pattern matching internal code.
 *
 * This file is included by like.c four times, to provide matching code for
 * (1) single-byte encodings, (2) UTF8, (3) other multi-byte encodings,
 * and (4) case insensitive matches in single-byte encodings.
 * (UTF8 is a special case because we can use a much more efficient version
 * of NextChar than can be used for general multi-byte encodings.)
 *
 * Before the inclusion, we need to define the following macros:
 *
 * NextChar
 * MatchText - to name of function wanted
 * do_like_escape - name of function if wanted - needs CHAREQ and CopyAdvChar
 * MATCH_LOWER - define for case (4) to specify case folding for 1-byte chars
 *
 * Copyright (c) 1996-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	src/backend/utils/adt/like_match.rs
 *
 * Ported from like_match.c.
 *
 * Port notes.
 *
 * like.c #includes like_match.c four times, each time after #defining the
 * macros listed above (and NextByte, which it defines once for all four).
 * Here the body of like_match.c is the macro like_match!, and like.rs
 * invokes it four times, in the C's order.  The C's #defines become named
 * parameters of the invocation:
 *
 *	MatchText, do_like_escape	the names of the functions generated
 *	NextByte, NextChar, CHAREQ,	the names of macro_rules! macros that like.rs
 *	CopyAdvChar					defines before each invocation, with the
 *								bodies like.c gives them there
 *	MATCH_LOWER					true where like.c #defines it, else false
 *
 * do_like_escape, CHAREQ and CopyAdvChar are given together or not at all,
 * as "#ifdef do_like_escape" requires.  The trailing #undefs of like_match.c
 * have no counterpart: like.rs redefines the macros it passes, and a later
 * macro_rules! definition shadows an earlier one from that point on.
 *
 * As in C, the expansion relies on what the including file has in scope:
 * the pg_sys items, c_char and c_int, and like.c's LIKE_TRUE, LIKE_FALSE and
 * LIKE_ABORT.  The functions generated are private to like.rs, as the C
 * functions are static.
 *
 * NextByte and NextChar are applied both to int lengths and, in the
 * nondeterministic branch of MatchText, to size_t ones (p1len, t1len); the
 * macros are written so that each computes in the type of the length it is
 * given, as the C macros do.
 *
 *-------------------------------------------------------------------------
 */

/*
 *	Originally written by Rich $alz, mirror!rs, Wed Nov 26 19:03:17 EST 1986.
 *	Rich $alz is now <rsalz@bbn.com>.
 *	Special thanks to Lars Mathiesen <thorinn@diku.dk> for the
 *	LIKE_ABORT code.
 *
 *	This code was shamelessly stolen from the "pql" code by myself and
 *	slightly modified :)
 *
 *	All references to the word "star" were replaced by "percent"
 *	All references to the word "wild" were replaced by "like"
 *
 *	All the nice shell RE matching stuff was replaced by just "_" and "%"
 *
 *	As I don't have a copy of the SQL standard handy I wasn't sure whether
 *	to leave in the '\' escape character handling.
 *
 *	Keith Parks. <keith@mtcc.demon.co.uk>
 *
 *	SQL lets you specify the escape character by saying
 *	LIKE <pattern> ESCAPE <escape character>. We are a small operation
 *	so we force you to use '\'. - ay 7/95
 *
 *	Now we have the like_escape() function that converts patterns with
 *	any specified escape character (or none at all) to the internal
 *	default escape character, which is still '\'. - tgl 9/2000
 *
 * The code is rewritten to avoid requiring null-terminated strings,
 * which in turn allows us to leave out some memcpy() operations.
 * This code should be faster and take less memory, but no promises...
 * - thomas 2000-08-06
 */

macro_rules! like_match {
    (
        MatchText: $MatchText:ident,
        NextByte: $NextByte:ident,
        NextChar: $NextChar:ident,
        SkipToByte: $SkipToByte:ident,
        SkipToPair: $SkipToPair:ident,
        MATCH_LOWER: $MATCH_LOWER:literal,
        $(
            do_like_escape: $do_like_escape:ident,
            CHAREQ: $CHAREQ:ident,
            CopyAdvChar: $CopyAdvChar:ident,
        )?
    ) => {
        /*--------------------
         *	Match text and pattern, return LIKE_TRUE, LIKE_FALSE, or LIKE_ABORT.
         *
         *	LIKE_TRUE: they match
         *	LIKE_FALSE: they don't match
         *	LIKE_ABORT: not only don't they match, but the text is too short.
         *
         * If LIKE_ABORT is returned, then no suffix of the text can match the
         * pattern either, so an upper-level % scan can stop scanning now.
         *--------------------
         */
        unsafe fn $MatchText(
            mut t: *const c_char,
            mut tlen: c_int,
            mut p: *const c_char,
            mut plen: c_int,
            locale: pg_locale_t,
        ) -> c_int {
            pg_func!($MatchText);

            /*
             * MATCH_LOWER is defined for ILIKE in the C locale as an optimization. Other
             * locales must casefold the inputs before matching.
             */
            /*
             * #ifdef MATCH_LOWER
             * cast to char to match data types in caller
             * #define GETCHAR(t) ((char) pg_ascii_tolower(t))
             * #else
             * #define GETCHAR(t) (t)
             * #endif
             */
            #[inline(always)]
            fn GETCHAR(t: c_char) -> c_char {
                if $MATCH_LOWER {
                    pg_ascii_tolower(t as c_uchar) as c_char
                } else {
                    t
                }
            }

            let nondeterministic: bool = !locale.is_null() && !(*locale).deterministic;

            /* Fast path for match-everything pattern */
            if plen == 1 && *p == b'%' as c_char {
                return LIKE_TRUE;
            }

            /* Since this function recurses, it could be driven to stack overflow */
            check_stack_depth();

            /*
             * In this loop, we advance by char when matching wildcards (and thus on
             * recursive entry to this function we are properly char-synced). On other
             * occasions it is safe to advance by byte, as the text and pattern will
             * be in lockstep. This allows us to perform all comparisons between the
             * text and pattern on a byte by byte basis, even for multi-byte
             * encodings.  (But that doesn't work in a nondeterministic locale, so the
             * nondeterministic case below has to advance the text by chars.)
             */
            while tlen > 0 && plen > 0 {
                /*
                 * At the top of this loop, we are not positioned immediately after an
                 * escape, so we may take wildcards at face value.
                 */
                if *p == b'%' as c_char {
                    let firstpat: c_char;

                    /*
                     * % processing is essentially a search for a text position at
                     * which the remainder of the text matches the remainder of the
                     * pattern, using a recursive call to check each potential match.
                     *
                     * If there are wildcards immediately following the %, we can skip
                     * over them first, using the idea that any sequence of N _'s and
                     * one or more %'s is equivalent to N _'s and one % (ie, it will
                     * match any sequence of at least N text characters).  In this way
                     * we will always run the recursive search loop using a pattern
                     * fragment that begins with a literal character-to-match, thereby
                     * not recursing more than we have to.
                     */
                    $NextByte!(p, plen);

                    while plen > 0 {
                        if *p == b'%' as c_char {
                            $NextByte!(p, plen);
                        } else if *p == b'_' as c_char {
                            /* If not enough text left to match the pattern, ABORT */
                            if tlen <= 0 {
                                return LIKE_ABORT;
                            }
                            $NextChar!(t, tlen);
                            $NextByte!(p, plen);
                        } else {
                            break; /* Reached a non-wildcard pattern char */
                        }
                    }

                    /*
                     * If we're at end of pattern, match: we have a trailing % which
                     * matches any remaining text string.
                     */
                    if plen <= 0 {
                        return LIKE_TRUE;
                    }

                    /*
                     * Otherwise, scan for a text position at which we can match the
                     * rest of the pattern.  The first remaining pattern char is known
                     * to be a regular or escaped literal character, so we can compare
                     * the first pattern byte to each text byte to avoid recursing
                     * more than we have to.  This fact also guarantees that we don't
                     * have to consider a match to the zero-length substring at the
                     * end of the text.  But with a nondeterministic locale, we can't
                     * rely on the first byte of a match being equal, so we have to
                     * recurse in any case.
                     */
                    if *p == b'\\' as c_char {
                        if plen < 2 {
                            ereport!(
                                ERROR,
                                errcode(ERRCODE_INVALID_ESCAPE_SEQUENCE),
                                errmsg!("LIKE pattern must not end with escape character")
                            );
                        }
                        firstpat = GETCHAR(*p.add(1));
                    } else {
                        firstpat = GETCHAR(*p);
                    }

                    /* PERF: for the literal check below; not in 19.0 */
                    let mut recursed: bool = false;
                    let mut litlen: c_int = 0;

                    if !nondeterministic {
                        while litlen < plen {
                            let b: c_char = *p.offset(litlen as isize);

                            if b == b'%' as c_char || b == b'_' as c_char || b == b'\\' as c_char {
                                break;
                            }
                            litlen += 1;
                        }
                    }

                    while tlen > 0 {
                        /*
                         * PERF: 19.0 has no such step: it tests every
                         * character position, advancing with NextChar.  In
                         * a deterministic locale a position whose byte is
                         * not firstpat is merely stepped over, so
                         * SkipToByte (like.rs) may advance t, as a sequence
                         * of NextChar would, to the first position that
                         * sequence would reach whose byte is firstpat, or to
                         * the end of the text.  It may also leave t where
                         * it is.  Either way the same positions are tested
                         * as in 19.0, in the same order.
                         *
                         * Once the literal check below is in force
                         * (recursed) and the literal run is at least two
                         * bytes long, it rejects at once, as LIKE_FALSE, a
                         * position whose byte is firstpat but whose next
                         * byte, if there is one, is not the run's second
                         * byte.  SkipToPair (like.rs) may also step over
                         * those positions.
                         */
                        if !nondeterministic {
                            if recursed && litlen >= 2 {
                                $SkipToPair!(t, tlen, firstpat, *p.add(1));
                            } else {
                                $SkipToByte!(t, tlen, firstpat);
                            }
                            if tlen <= 0 {
                                break;
                            }
                        }
                        if GETCHAR(*t) == firstpat || nondeterministic {
                            /*
                             * PERF: 19.0 always recurses here.  The pattern
                             * at p starts with litlen bytes that are neither
                             * %, _ nor \ (litlen >= 1 unless it starts with
                             * an escape; 0 when nondeterministic).  The
                             * recursive call would compare them byte by byte
                             * with the text (in lockstep, NextByte, as
                             * GETCHAR folds them) after its
                             * check_stack_depth(): it returns LIKE_FALSE at
                             * the first byte that differs, and LIKE_ABORT if
                             * the text ends first with no difference (the
                             * pattern left then starts with a literal, not
                             * %).  Those outcomes are decided here without
                             * the call; only when the whole run matches is
                             * the call still made.
                             *
                             * What remains of the skipped calls is their
                             * check_stack_depth(), which may raise an error.
                             * Every call from this loop runs it at the same
                             * stack depth, so it fails in all of them or in
                             * none.  Hence one call that does nothing else
                             * -- an empty text against a pattern that starts
                             * with a literal returns LIKE_ABORT right after
                             * check_stack_depth() -- made before the first
                             * call would have been made, keeps errors as
                             * they are in 19.0 (recursed records that a
                             * call has been made).
                             */
                            if litlen > 0 {
                                let k: c_int = if tlen < litlen { tlen } else { litlen };
                                let mut i: c_int = 1; /* byte 0 is firstpat */

                                while i < k
                                    && GETCHAR(*t.offset(i as isize))
                                        == GETCHAR(*p.offset(i as isize))
                                {
                                    i += 1;
                                }
                                if i < k || tlen < litlen {
                                    if !recursed {
                                        let _ = $MatchText(t, 0, p, plen, locale);

                                        recursed = true;
                                    }
                                    if i < k {
                                        $NextChar!(t, tlen);
                                        continue;
                                    }
                                    return LIKE_ABORT;
                                }
                            }

                            let matched: c_int = $MatchText(t, tlen, p, plen, locale);

                            recursed = true;
                            if matched != LIKE_FALSE {
                                return matched; /* TRUE or ABORT */
                            }
                        }

                        $NextChar!(t, tlen);
                    }

                    /*
                     * End of text with no match, so no point in trying later places
                     * to start matching this pattern.
                     */
                    return LIKE_ABORT;
                } else if *p == b'_' as c_char {
                    /* _ matches any single character, and we know there is one */
                    $NextChar!(t, tlen);
                    $NextByte!(p, plen);
                    continue;
                } else if nondeterministic {
                    /*
                     * For nondeterministic locales, we find the next substring of the
                     * pattern that does not contain wildcards and try to find a
                     * matching substring in the text.  Crucially, we cannot do this
                     * character by character, as in the normal case, but must do it
                     * substring by substring, partitioned by the wildcard characters.
                     * (This is per SQL standard.)
                     */
                    let mut p1: *const c_char;
                    let mut p1len: usize;
                    let mut t1: *const c_char;
                    let mut t1len: usize;
                    let mut found_escape: bool;
                    let subpat: *const c_char;
                    let subpatlen: usize;
                    let mut buf: *mut c_char = ::core::ptr::null_mut();

                    /*
                     * Determine length of substring of pattern without wildcards.  p
                     * is the start of the subpattern, p1 will advance to one past its
                     * last byte.  Also track if we found an escape character.
                     */
                    p1 = p;
                    p1len = plen as usize;
                    found_escape = false;
                    while p1len > 0 {
                        if *p1 == b'\\' as c_char {
                            found_escape = true;
                            $NextByte!(p1, p1len);
                            if p1len == 0 {
                                ereport!(
                                    ERROR,
                                    errcode(ERRCODE_INVALID_ESCAPE_SEQUENCE),
                                    errmsg!("LIKE pattern must not end with escape character")
                                );
                            }
                        } else if *p1 == b'_' as c_char || *p1 == b'%' as c_char {
                            break;
                        }
                        /* Advance over regular or escaped character */
                        $NextByte!(p1, p1len);
                    }

                    /*
                     * If we found an escape character, then make a de-escaped copy of
                     * the subpattern that we can use to match literally.  Otherwise
                     * we can use the subpattern in-place.  (buf holds the de-escaped
                     * copy; be sure to pfree it before returning.)
                     */
                    if found_escape {
                        let mut b: *mut c_char;

                        /* p1 - p is a ptrdiff_t, converted to size_t for palloc */
                        buf = palloc(p1.offset_from(p) as Size) as *mut c_char;
                        b = buf;
                        /* for (const char *c = p; c < p1; c++) */
                        let mut c: *const c_char = p;
                        while c < p1 {
                            if *c == b'\\' as c_char {
                                c = c.add(1); /* we already checked this isn't the end */
                            }
                            *b = *c;
                            b = b.add(1);
                            c = c.add(1);
                        }

                        subpat = buf;
                        subpatlen = b.offset_from(buf) as usize;
                    } else {
                        subpat = p;
                        subpatlen = p1.offset_from(p) as usize;
                    }

                    /*
                     * Shortcut: If this is the end of the pattern, then the rest of
                     * the text has to match the rest of the pattern.
                     */
                    if p1len == 0 {
                        let cmp: c_int;

                        cmp = pg_strncoll(subpat, subpatlen, t, tlen as usize, locale);

                        if !buf.is_null() {
                            pfree(buf as *mut c_void);
                        }
                        if cmp == 0 {
                            return LIKE_TRUE;
                        } else {
                            return LIKE_FALSE;
                        }
                    }

                    /*
                     * Consider each successively-longer substring of the remaining
                     * text and try to match it against the subpattern.  t is the
                     * start of the substring, t1 is one past its last byte.  We start
                     * with a zero-length substring.
                     */
                    t1 = t;
                    t1len = tlen as usize;
                    loop {
                        let cmp: c_int;

                        /* This could be slow, so allow interrupts */
                        CHECK_FOR_INTERRUPTS();

                        cmp = pg_strncoll(subpat, subpatlen, t, t1.offset_from(t) as usize, locale);

                        /*
                         * If we found a match, we have to test if the rest of pattern
                         * can match against the rest of the text.  If not, we have to
                         * continue and try the next longer substring.  (This is
                         * similar to the recursion for the '%' wildcard above.)
                         *
                         * Note that we can't just wind forward p and t and continue
                         * with the main loop.  This would fail for example with
                         *
                         * U&'\0061\0308bc' LIKE U&'\00E4_c' COLLATE ignore_accents
                         *
                         * You'd find that t=\0061 matches p=\00E4, but then the rest
                         * won't match; but t=\0061\0308 also matches p=\00E4, and
                         * then the rest will match.
                         */
                        if cmp == 0 {
                            /* the size_t lengths are converted to int, as in the C call */
                            let matched: c_int =
                                $MatchText(t1, t1len as c_int, p1, p1len as c_int, locale);

                            if matched == LIKE_TRUE {
                                if !buf.is_null() {
                                    pfree(buf as *mut c_void);
                                }
                                return matched;
                            }
                        }

                        /*
                         * Didn't match.  If we used up the whole text, then the match
                         * fails.  Otherwise, try again with a longer substring.
                         */
                        if t1len == 0 {
                            if !buf.is_null() {
                                pfree(buf as *mut c_void);
                            }
                            return LIKE_FALSE;
                        } else {
                            $NextChar!(t1, t1len);
                        }
                    } /* end loop over substrings starting at t */
                }
                /* the rest of this loop considers only deterministic cases */
                else if *p == b'\\' as c_char {
                    /* Next pattern byte must match literally, whatever it is */
                    $NextByte!(p, plen);
                    /* ... and there had better be one, per SQL standard */
                    if plen <= 0 {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_INVALID_ESCAPE_SEQUENCE),
                            errmsg!("LIKE pattern must not end with escape character")
                        );
                    }
                    if GETCHAR(*p) != GETCHAR(*t) {
                        return LIKE_FALSE;
                    }
                } else if GETCHAR(*p) != GETCHAR(*t) {
                    /* non-wildcard pattern char fails to match text char */
                    return LIKE_FALSE;
                }

                /*
                 * Pattern and text match, so advance.
                 *
                 * It is safe to use NextByte instead of NextChar here, even for
                 * multi-byte character sets, because we are not following immediately
                 * after a wildcard character. If we are in the middle of a multibyte
                 * character, we must already have matched at least one byte of the
                 * character from both text and pattern; so we cannot get out-of-sync
                 * on character boundaries.  And we know that no backend-legal
                 * encoding allows ASCII characters such as '%' to appear as non-first
                 * bytes of characters, so we won't mistakenly detect a new wildcard.
                 */
                $NextByte!(t, tlen);
                $NextByte!(p, plen);
            }

            if tlen > 0 {
                return LIKE_FALSE; /* end of pattern, but not of text */
            }

            /*
             * End of text, but perhaps not of pattern.  Match iff the remaining
             * pattern can match a zero-length string, ie, it's zero or more %'s.
             */
            while plen > 0 && *p == b'%' as c_char {
                $NextByte!(p, plen);
            }
            if plen <= 0 {
                return LIKE_TRUE;
            }

            /*
             * End of text with no match, so no point in trying later places to start
             * matching this pattern.
             */
            return LIKE_ABORT;
        } /* MatchText() */

        /*
         * like_escape() --- given a pattern and an ESCAPE string,
         * convert the pattern to use Postgres' standard backslash escape convention.
         */
        /* #ifdef do_like_escape */
        $(
            /*
             * The C assigns e and elen values that are never read: e is
             * advanced by NextChar only to test elen, and the single-byte
             * CHAREQ ignores the lengths it is given.
             */
            #[allow(unused_assignments)]
            unsafe fn $do_like_escape(pat: *mut text, esc: *mut text) -> *mut text {
                pg_func!($do_like_escape);
                let result: *mut text;
                let mut p: *mut c_char;
                let mut e: *mut c_char;
                let mut r: *mut c_char;
                let mut plen: c_int;
                let mut elen: c_int;
                let mut afterescape: bool;

                p = VARDATA_ANY(pat);
                plen = VARSIZE_ANY_EXHDR(pat) as c_int;
                e = VARDATA_ANY(esc);
                elen = VARSIZE_ANY_EXHDR(esc) as c_int;

                /*
                 * Worst-case pattern growth is 2x --- unlikely, but it's hardly worth
                 * trying to calculate the size more accurately than that.
                 */
                /* computed in int, then converted to size_t for palloc */
                result = palloc(plen.wrapping_mul(2).wrapping_add(VARHDRSZ) as Size) as *mut text;
                r = VARDATA(result);

                if elen == 0 {
                    /*
                     * No escape character is wanted.  Double any backslashes in the
                     * pattern to make them act like ordinary characters.
                     */
                    while plen > 0 {
                        if *p == b'\\' as c_char {
                            *r = b'\\' as c_char;
                            r = r.add(1);
                        }
                        $CopyAdvChar!(r, p, plen);
                    }
                } else {
                    /*
                     * The specified escape must be only a single character.
                     */
                    $NextChar!(e, elen);
                    if elen != 0 {
                        ereport!(
                            ERROR,
                            errcode(ERRCODE_INVALID_ESCAPE_SEQUENCE),
                            errmsg!("invalid escape string"),
                            errhint!("Escape string must be empty or one character.")
                        );
                    }

                    e = VARDATA_ANY(esc);
                    elen = VARSIZE_ANY_EXHDR(esc) as c_int;

                    /*
                     * If specified escape is '\', just copy the pattern as-is.
                     */
                    if *e == b'\\' as c_char {
                        memcpy(result as *mut c_void, pat as *const c_void, VARSIZE_ANY(pat));
                        return result;
                    }

                    /*
                     * Otherwise, convert occurrences of the specified escape character to
                     * '\', and double occurrences of '\' --- unless they immediately
                     * follow an escape character!
                     */
                    afterescape = false;
                    while plen > 0 {
                        if $CHAREQ!(p, plen, e, elen) != 0 && !afterescape {
                            *r = b'\\' as c_char;
                            r = r.add(1);
                            $NextChar!(p, plen);
                            afterescape = true;
                        } else if *p == b'\\' as c_char {
                            *r = b'\\' as c_char;
                            r = r.add(1);
                            if !afterescape {
                                *r = b'\\' as c_char;
                                r = r.add(1);
                            }
                            $NextChar!(p, plen);
                            afterescape = false;
                        } else {
                            $CopyAdvChar!(r, p, plen);
                            afterescape = false;
                        }
                    }
                }

                /* r - (char *) result is a ptrdiff_t, converted to Size */
                SET_VARSIZE(result, r.offset_from(result as *mut c_char) as Size);

                return result;
            }
        )?
        /* #endif do_like_escape */
    };
}

pub(crate) use like_match;
