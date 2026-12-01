/*-------------------------------------------------------------------------
 *
 * tsvector.rs
 *	  I/O functions for tsvector
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 *
 *
 * IDENTIFICATION
 *	  src/backend/utils/adt/tsvector.rs
 *
 * Ported from tsvector.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_void};
use core::mem::{MaybeUninit, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{memcpy, strlen, strncmp};
use pg_sys::*;

pg_check_decl!(compareWordEntryPos(_, _));
pg_check_decl!(tsvectorin(_));
pg_check_decl!(tsvectorout(_));
pg_check_decl!(tsvectorsend(_));
pg_check_decl!(tsvectorrecv(_));

#[repr(C)]
struct WordEntryIN {
    entry: WordEntry, /* must be first, see compareentry */
    pos: *mut WordEntryPos,
    poslen: c_int, /* number of elements in pos */
}

/*
 * WordEntry is a struct of three bit-fields of a uint32 (haspos:1, len:11,
 * pos:20).  They are read and written through bindgen's accessors
 * (WordEntry::len_raw and set_len_raw, and so on), which take a pointer to
 * the struct.  Each field is narrower than an int, so where the C reads one
 * it is promoted to int: the port writes "as c_int" there.  Assigning to one
 * keeps the low bits of the value, as the setters do.
 */

/* Compare two WordEntryPos values for qsort */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn compareWordEntryPos(a: *const c_void, b: *const c_void) -> c_int {
    let apos: c_int = WEP_GETPOS(*(a as *const WordEntryPos));
    let bpos: c_int = WEP_GETPOS(*(b as *const WordEntryPos));

    pg_cmp_s32(apos, bpos)
}

/*
 * Removes duplicate pos entries. If there's two entries with same pos but
 * different weight, the higher weight is retained, so we can't use
 * qunique here.
 *
 * Returns new length.
 */
unsafe fn uniquePos(a: *mut WordEntryPos, l: c_int) -> c_int {
    let mut ptr: *mut WordEntryPos;
    let mut res: *mut WordEntryPos;

    if l <= 1 {
        return l;
    }

    /* the int count is converted to size_t by the call */
    qsort(
        a,
        l as usize,
        size_of::<WordEntryPos>(),
        compareWordEntryPos,
    );

    res = a;
    ptr = a.add(1);
    /* the ptrdiff_t difference is compared with l converted to it */
    while ptr.offset_from(a) < l as isize {
        if WEP_GETPOS(*ptr) != WEP_GETPOS(*res) {
            res = res.add(1);
            *res = *ptr;
            if res.offset_from(a) >= (MAXNUMPOS - 1) as isize || WEP_GETPOS(*res) == MAXENTRYPOS - 1
            {
                break;
            }
        } else if WEP_GETWEIGHT(*ptr) > WEP_GETWEIGHT(*res) {
            WEP_SETWEIGHT(res, WEP_GETWEIGHT(*ptr));
        }
        ptr = ptr.add(1);
    }

    /* the ptrdiff_t is converted to int */
    (res.add(1).offset_from(a)) as c_int
}

/*
 * Compare two WordEntry structs for qsort_arg.  This can also be used on
 * WordEntryIN structs, since those have WordEntry as their first field.
 *
 * Static in the C, but passed to qsort_arg as a C function pointer, so it
 * has the C ABI.
 */
unsafe extern "C" fn compareentry(va: *const c_void, vb: *const c_void, arg: *mut c_void) -> c_int {
    let a: *const WordEntry = va as *const WordEntry;
    let b: *const WordEntry = vb as *const WordEntry;
    let BufferStr: *mut c_char = arg as *mut c_char;

    /* the bit-fields are promoted to int; the int32 result is an int */
    tsCompareString(
        BufferStr.offset(WordEntry::pos_raw(a) as c_int as isize),
        WordEntry::len_raw(a) as c_int,
        BufferStr.offset(WordEntry::pos_raw(b) as c_int as isize),
        WordEntry::len_raw(b) as c_int,
        false,
    )
}

/*
 * Sort an array of WordEntryIN, remove duplicates.
 * *outbuflen receives the amount of space needed for strings and positions.
 */
unsafe fn uniqueentry(
    a: *mut WordEntryIN,
    l: c_int,
    buf: *mut c_char,
    outbuflen: *mut c_int,
) -> c_int {
    let mut buflen: c_int;
    let mut ptr: *mut WordEntryIN;
    let mut res: *mut WordEntryIN;

    Assert!(l >= 1);

    if l > 1 {
        /* the int count is converted to size_t by the call */
        qsort_arg(
            a as *mut c_void,
            l as usize,
            size_of::<WordEntryIN>(),
            Some(compareentry),
            buf as *mut c_void,
        );
    }

    buflen = 0;
    res = a;
    ptr = a.add(1);
    /* the ptrdiff_t difference is compared with l converted to it */
    while ptr.offset_from(a) < l as isize {
        let ptr_entry: *mut WordEntry = &raw mut (*ptr).entry;
        let res_entry: *mut WordEntry = &raw mut (*res).entry;

        /* the len passed to strncmp is converted from int to size_t */
        if !(WordEntry::len_raw(ptr_entry) as c_int == WordEntry::len_raw(res_entry) as c_int
            && strncmp(
                buf.offset(WordEntry::pos_raw(ptr_entry) as c_int as isize),
                buf.offset(WordEntry::pos_raw(res_entry) as c_int as isize),
                WordEntry::len_raw(res_entry) as c_int as usize,
            ) == 0)
        {
            /* done accumulating data into *res, count space needed */
            buflen = buflen.wrapping_add(WordEntry::len_raw(res_entry) as c_int);
            if WordEntry::haspos_raw(res_entry) != 0 {
                (*res).poslen = uniquePos((*res).pos, (*res).poslen);
                /* the int is converted to uintptr_t and the result back */
                buflen = SHORTALIGN(buflen as usize) as c_int;
                /* int += size_t is computed in size_t and converted back */
                buflen = (buflen as usize).wrapping_add(
                    ((*res).poslen as usize)
                        .wrapping_mul(size_of::<WordEntryPos>())
                        .wrapping_add(size_of::<uint16>()),
                ) as c_int;
            }
            res = res.add(1);
            if res != ptr {
                memcpy(
                    res as *mut c_void,
                    ptr as *const c_void,
                    size_of::<WordEntryIN>(),
                );
            }
        } else if WordEntry::haspos_raw(ptr_entry) != 0 {
            if WordEntry::haspos_raw(res_entry) != 0 {
                /* append ptr's positions to res's positions */
                let newlen: c_int = (*ptr).poslen.wrapping_add((*res).poslen);

                /* int * size_t is computed in size_t */
                (*res).pos = repalloc(
                    (*res).pos as *mut c_void,
                    (newlen as usize).wrapping_mul(size_of::<WordEntryPos>()),
                ) as *mut WordEntryPos;
                memcpy(
                    (*res).pos.offset((*res).poslen as isize) as *mut c_void,
                    (*ptr).pos as *const c_void,
                    ((*ptr).poslen as usize).wrapping_mul(size_of::<WordEntryPos>()),
                );
                (*res).poslen = newlen;
                pfree((*ptr).pos as *mut c_void);
            } else {
                /* just give ptr's positions to pos */
                WordEntry::set_haspos_raw(res_entry, 1);
                (*res).pos = (*ptr).pos;
                (*res).poslen = (*ptr).poslen;
            }
        }
        ptr = ptr.add(1);
    }

    /* count space needed for last item */
    let res_entry: *mut WordEntry = &raw mut (*res).entry;
    buflen = buflen.wrapping_add(WordEntry::len_raw(res_entry) as c_int);
    if WordEntry::haspos_raw(res_entry) != 0 {
        (*res).poslen = uniquePos((*res).pos, (*res).poslen);
        /* as above */
        buflen = SHORTALIGN(buflen as usize) as c_int;
        buflen = (buflen as usize).wrapping_add(
            ((*res).poslen as usize)
                .wrapping_mul(size_of::<WordEntryPos>())
                .wrapping_add(size_of::<uint16>()),
        ) as c_int;
    }

    *outbuflen = buflen;
    /* the ptrdiff_t is converted to int */
    (res.add(1).offset_from(a)) as c_int
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn tsvectorin(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(tsvectorin);
    let buf: *mut c_char = PG_GETARG_CSTRING(fcinfo, 0);
    let escontext: *mut Node = (*fcinfo).context;
    let state: TSVectorParseState;
    let mut arr: *mut WordEntryIN;
    let totallen: c_int;
    let mut arrlen: c_int; /* allocated size of arr */
    let inarr: *mut WordEntry;
    let mut len: c_int = 0;
    let in_: TSVector;
    let mut i: c_int;
    /* set by gettoken_tsvector() whenever it returns true */
    let mut token: *mut c_char = null_mut();
    let mut toklen: c_int = 0;
    let mut pos: *mut WordEntryPos = null_mut();
    let mut poslen: c_int = 0;
    let strbuf: *mut c_char;
    let mut stroff: c_int;

    /*
     * Tokens are appended to tmpbuf, cur is a pointer to the end of used
     * space in tmpbuf.
     */
    let mut tmpbuf: *mut c_char;
    let mut cur: *mut c_char;
    let mut buflen: c_int = 256; /* allocated size of tmpbuf */

    state = init_tsvector_parser(buf, 0, escontext);

    arrlen = 64;
    /* the int count is converted to Size by the call */
    arr = palloc_array::<WordEntryIN>(arrlen as Size);
    /* cur = tmpbuf = palloc_array(char, buflen); */
    tmpbuf = palloc_array::<c_char>(buflen as Size);
    cur = tmpbuf;

    while gettoken_tsvector(
        state,
        &raw mut token,
        &raw mut toklen,
        &raw mut pos,
        &raw mut poslen,
        null_mut(),
    ) {
        if toklen > MAXSTRLEN {
            ereturn!(
                escontext,
                0 as Datum,
                errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
                errmsg!(
                    "word is too long (%d bytes, max %d bytes)",
                    toklen,
                    MAXSTRLEN
                )
            );
        }

        /* the int is converted to ptrdiff_t for the comparison */
        if cur.offset_from(tmpbuf) > MAXSTRPOS as isize {
            ereturn!(
                escontext,
                0 as Datum,
                errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
                errmsg!(
                    "string is too long for tsvector (%zu bytes, max %zu bytes)",
                    cur.offset_from(tmpbuf) as usize,
                    MAXSTRPOS as usize
                )
            );
        }

        /*
         * Enlarge buffers if needed
         */
        if len >= arrlen {
            arrlen = arrlen.wrapping_mul(2);
            /* size_t * int is computed in size_t */
            arr = repalloc(
                arr as *mut c_void,
                size_of::<WordEntryIN>().wrapping_mul(arrlen as usize),
            ) as *mut WordEntryIN;
        }
        /* ptrdiff_t + int, compared with buflen converted to ptrdiff_t */
        while cur.offset_from(tmpbuf).wrapping_add(toklen as isize) >= buflen as isize {
            /* the ptrdiff_t is converted to int */
            let dist: c_int = cur.offset_from(tmpbuf) as c_int;

            buflen = buflen.wrapping_mul(2);
            /* the int is converted to Size by the call */
            tmpbuf = repalloc(tmpbuf as *mut c_void, buflen as Size) as *mut c_char;
            cur = tmpbuf.offset(dist as isize);
        }
        /* each value is converted to the bit-field's width on assignment */
        WordEntry::set_len_raw(&raw mut (*arr.offset(len as isize)).entry, toklen as uint32);
        WordEntry::set_pos_raw(
            &raw mut (*arr.offset(len as isize)).entry,
            cur.offset_from(tmpbuf) as uint32,
        );
        memcpy(cur as *mut c_void, token as *const c_void, toklen as usize);
        cur = cur.offset(toklen as isize);

        if poslen != 0 {
            WordEntry::set_haspos_raw(&raw mut (*arr.offset(len as isize)).entry, 1);
            (*arr.offset(len as isize)).pos = pos;
            (*arr.offset(len as isize)).poslen = poslen;
        } else {
            WordEntry::set_haspos_raw(&raw mut (*arr.offset(len as isize)).entry, 0);
            (*arr.offset(len as isize)).pos = null_mut();
            (*arr.offset(len as isize)).poslen = 0;
        }
        len += 1;
    }

    close_tsvector_parser(state);

    /* Did gettoken_tsvector fail? */
    if SOFT_ERROR_OCCURRED(escontext) {
        PG_RETURN_NULL!(fcinfo);
    }

    if len > 0 {
        len = uniqueentry(arr, len, tmpbuf, &raw mut buflen);
    } else {
        buflen = 0;
    }

    if buflen > MAXSTRPOS {
        ereturn!(
            escontext,
            0 as Datum,
            errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
            errmsg!(
                "string is too long for tsvector (%zu bytes, max %zu bytes)",
                buflen as usize,
                MAXSTRPOS as usize
            )
        );
    }

    /* the ints are converted to size_t, and the size_t result back to int */
    totallen = CALCDATASIZE(len as usize, buflen as usize) as c_int;
    /* the int is converted to Size by the call */
    in_ = palloc0(totallen as Size) as TSVector;
    SET_VARSIZE(in_, totallen as Size);
    (*in_).size = len;
    inarr = ARRPTR(in_);
    strbuf = STRPTR(in_);
    stroff = 0;
    i = 0;
    while i < len {
        let arr_i: *mut WordEntryIN = arr.offset(i as isize);
        let entry: *mut WordEntry = &raw mut (*arr_i).entry;

        memcpy(
            strbuf.offset(stroff as isize) as *mut c_void,
            tmpbuf.offset(WordEntry::pos_raw(entry) as c_int as isize) as *const c_void,
            WordEntry::len_raw(entry) as c_int as usize,
        );
        WordEntry::set_pos_raw(entry, stroff as uint32);
        stroff = stroff.wrapping_add(WordEntry::len_raw(entry) as c_int);
        if WordEntry::haspos_raw(entry) != 0 {
            /* This should be unreachable because of MAXNUMPOS restrictions */
            if (*arr_i).poslen > 0xFFFF {
                elog!(ERROR, "positions array too long");
            }

            /* Copy number of positions */
            /* the int is converted to uintptr_t and the result back */
            stroff = SHORTALIGN(stroff as usize) as c_int;
            *(strbuf.offset(stroff as isize) as *mut uint16) = (*arr_i).poslen as uint16;
            /* int += size_t is computed in size_t and converted back */
            stroff = (stroff as usize).wrapping_add(size_of::<uint16>()) as c_int;

            /* Copy positions */
            memcpy(
                strbuf.offset(stroff as isize) as *mut c_void,
                (*arr_i).pos as *const c_void,
                ((*arr_i).poslen as usize).wrapping_mul(size_of::<WordEntryPos>()),
            );
            /* as above */
            stroff = (stroff as usize)
                .wrapping_add(((*arr_i).poslen as usize).wrapping_mul(size_of::<WordEntryPos>()))
                as c_int;

            pfree((*arr_i).pos as *mut c_void);
        }
        *inarr.offset(i as isize) = (*arr_i).entry;
        i += 1;
    }

    Assert!(
        strbuf
            .offset(stroff as isize)
            .offset_from(in_ as *const c_char)
            == totallen as isize
    );

    TSVectorGetDatum(in_)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn tsvectorout(fcinfo: FunctionCallInfo) -> Datum {
    let out: TSVector = PG_GETARG_TSVECTOR(fcinfo, 0);
    let outbuf: *mut c_char;
    let mut i: int32;
    let mut pp: int32;
    let mut lenbuf: usize;
    let mut ptr: *mut WordEntry = ARRPTR(out);
    let mut curin: *mut c_char;
    let mut curout: *mut c_char;
    let mut curend: *const c_char;

    /*
     * lenbuf = out->size * 2 + out->size - 1 + 2: computed in int32 and
     * converted to size_t.  Each "lenbuf +=" below converts its int operand
     * to size_t.
     */
    lenbuf = (*out)
        .size
        .wrapping_mul(2) /* '' */
        .wrapping_add((*out).size)
        .wrapping_sub(1) /* space */
        .wrapping_add(2) /* \0 */ as usize;
    i = 0;
    while i < (*out).size {
        let ptr_i: *mut WordEntry = ptr.offset(i as isize);

        lenbuf = lenbuf.wrapping_add(
            ((WordEntry::len_raw(ptr_i) as c_int).wrapping_mul(2)) /* allow for escapes */ as usize,
        );
        if WordEntry::haspos_raw(ptr_i) != 0 {
            lenbuf = lenbuf.wrapping_add(
                (1 /* : */ + 7 /* int2 + , + weight */ * POSDATALEN(out, ptr_i)) as usize,
            );
        }
        i += 1;
    }

    /* curout = outbuf = (char *) palloc(lenbuf); */
    outbuf = palloc(lenbuf) as *mut c_char;
    curout = outbuf;
    i = 0;
    while i < (*out).size {
        curin = STRPTR(out).offset(WordEntry::pos_raw(ptr) as c_int as isize);
        curend = curin.offset(WordEntry::len_raw(ptr) as c_int as isize);
        if i != 0 {
            *curout = b' ' as c_char;
            curout = curout.add(1);
        }
        *curout = b'\'' as c_char;
        curout = curout.add(1);
        while curin.cast_const() < curend {
            let mut len: c_int = pg_mblen_range(curin, curend);

            if t_iseq(curin, b'\'') {
                *curout = b'\'' as c_char;
                curout = curout.add(1);
            } else if t_iseq(curin, b'\\') {
                *curout = b'\\' as c_char;
                curout = curout.add(1);
            }

            /* while (len--): len is not read after the loop */
            while len != 0 {
                len -= 1;
                *curout = *curin;
                curout = curout.add(1);
                curin = curin.add(1);
            }
        }

        *curout = b'\'' as c_char;
        curout = curout.add(1);
        pp = POSDATALEN(out, ptr);
        if pp != 0 {
            let mut wptr: *mut WordEntryPos;

            *curout = b':' as c_char;
            curout = curout.add(1);
            wptr = POSDATAPTR(out, ptr);
            while pp != 0 {
                curout = curout.offset(sprintf!(curout, "%d", WEP_GETPOS(*wptr)) as isize);
                match WEP_GETWEIGHT(*wptr) {
                    3 => {
                        *curout = b'A' as c_char;
                        curout = curout.add(1);
                    }
                    2 => {
                        *curout = b'B' as c_char;
                        curout = curout.add(1);
                    }
                    1 => {
                        *curout = b'C' as c_char;
                        curout = curout.add(1);
                    }
                    /* case 0: falls into default */
                    _ => {}
                }

                if pp > 1 {
                    *curout = b',' as c_char;
                    curout = curout.add(1);
                }
                pp -= 1;
                wptr = wptr.add(1);
            }
        }
        ptr = ptr.add(1);
        i += 1;
    }

    *curout = b'\0' as c_char;
    PG_FREE_IF_COPY(fcinfo, out, 0);
    CStringGetDatum(outbuf)
}

/*
 * Binary Input / Output functions. The binary format is as follows:
 *
 * uint32	number of lexemes
 *
 * for each lexeme:
 *		lexeme text in client encoding, null-terminated
 *		uint16	number of positions
 *		for each position:
 *			uint16 WordEntryPos
 */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn tsvectorsend(fcinfo: FunctionCallInfo) -> Datum {
    let vec: TSVector = PG_GETARG_TSVECTOR(fcinfo, 0);
    let mut buf = MaybeUninit::<StringInfoData>::uninit();
    let mut i: c_int;
    let mut j: c_int;
    let mut weptr: *mut WordEntry = ARRPTR(vec);

    pq_begintypsend(buf.as_mut_ptr());

    /* the int32 is converted to uint32 by the call */
    pq_sendint32(buf.as_mut_ptr(), (*vec).size as uint32);
    i = 0;
    while i < (*vec).size {
        let npos: uint16;

        /*
         * the strings in the TSVector array are not null-terminated, so we
         * have to send the null-terminator separately
         */
        pq_sendtext(
            buf.as_mut_ptr(),
            STRPTR(vec).offset(WordEntry::pos_raw(weptr) as c_int as isize),
            WordEntry::len_raw(weptr) as c_int,
        );
        pq_sendbyte(buf.as_mut_ptr(), b'\0');

        /* the int is converted to uint16 */
        npos = POSDATALEN(vec, weptr) as uint16;
        pq_sendint16(buf.as_mut_ptr(), npos);

        if npos > 0 {
            let wepptr: *mut WordEntryPos = POSDATAPTR(vec, weptr);

            j = 0;
            /* npos is promoted to int for the comparison */
            while j < npos as c_int {
                pq_sendint16(buf.as_mut_ptr(), *wepptr.offset(j as isize));
                j += 1;
            }
        }
        weptr = weptr.add(1);
        i += 1;
    }

    /* PG_RETURN_BYTEA_P() */
    PointerGetDatum(pq_endtypsend(buf.as_mut_ptr()))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn tsvectorrecv(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(tsvectorrecv);
    let buf: StringInfo = PG_GETARG_POINTER(fcinfo, 0) as StringInfo;
    let mut vec: TSVector;
    let mut i: c_int;
    let nentries: int32;
    let mut datalen: c_int; /* number of bytes used in the variable size
     * area after fixed size TSVector header and
     * WordEntries */
    let hdrlen: Size;
    let mut len: Size; /* allocated size of vec */
    let mut needSort: bool = false;

    /* sizeof is converted to int by the call; the unsigned result to int32 */
    nentries = pq_getmsgint(buf, size_of::<int32>() as c_int) as int32;

    /* We disallow empty lexemes, so more than MAXSTRPOS of them can't fit */
    if nentries < 0 || nentries > MAXSTRPOS {
        elog!(ERROR, "invalid size of tsvector");
    }

    /* size_t * int32 is computed in size_t */
    hdrlen = DATAHDRSIZE.wrapping_add(size_of::<WordEntry>().wrapping_mul(nentries as usize));

    len = hdrlen.wrapping_mul(2); /* times two to make some room for lexemes */
    vec = palloc0(len) as TSVector;
    (*vec).size = nentries;

    datalen = 0;
    i = 0;
    while i < nentries {
        let lexeme: *const c_char;
        let npos: uint16;
        let lex_len: usize;

        lexeme = pq_getmsgstring(buf);
        /* sizeof is converted to int by the call */
        npos = pq_getmsgint(buf, size_of::<uint16>() as c_int) as uint16;

        /* sanity checks */

        lex_len = strlen(lexeme);
        if lex_len == 0 {
            elog!(ERROR, "invalid tsvector: empty lexeme");
        }
        /* the int is converted to size_t for the comparison */
        if lex_len > MAXSTRLEN as usize {
            elog!(ERROR, "invalid tsvector: lexeme too long");
        }

        if datalen > MAXSTRPOS {
            elog!(
                ERROR,
                "invalid tsvector: maximum total lexeme length exceeded"
            );
        }

        /* npos is promoted to int */
        if npos as c_int > MAXNUMPOS {
            elog!(ERROR, "unexpected number of tsvector positions");
        }

        /*
         * Looks valid. Fill the WordEntry struct, and copy lexeme.
         *
         * But make sure the buffer is large enough first.
         */
        /*
         * All in size_t: datalen is converted to it, and npos is promoted
         * to int and then converted.
         */
        while hdrlen
            .wrapping_add(SHORTALIGN((datalen as usize).wrapping_add(lex_len)))
            .wrapping_add(size_of::<uint16>())
            .wrapping_add((npos as c_int as usize).wrapping_mul(size_of::<WordEntryPos>()))
            >= len
        {
            len = len.wrapping_mul(2);
            vec = repalloc(vec as *mut c_void, len) as TSVector;
        }

        let entry_i: *mut WordEntry = ARRPTR(vec).offset(i as isize);
        WordEntry::set_haspos_raw(entry_i, if npos > 0 { 1 } else { 0 });
        /* each value is converted to the bit-field's width on assignment */
        WordEntry::set_len_raw(entry_i, lex_len as uint32);
        WordEntry::set_pos_raw(entry_i, datalen as uint32);

        memcpy(
            STRPTR(vec).offset(datalen as isize) as *mut c_void,
            lexeme as *const c_void,
            lex_len,
        );

        /* int += size_t is computed in size_t and converted back */
        datalen = (datalen as usize).wrapping_add(lex_len) as c_int;

        if i > 0
            && compareentry(
                ARRPTR(vec).offset(i as isize) as *const c_void,
                ARRPTR(vec).offset((i - 1) as isize) as *const c_void,
                STRPTR(vec) as *mut c_void,
            ) <= 0
        {
            needSort = true;
        }

        /* Receive positions */
        if npos > 0 {
            let mut j: uint16;
            let wepptr: *mut WordEntryPos;

            /*
             * Pad to 2-byte alignment if necessary. Though we used palloc0
             * for the initial allocation, subsequent repalloc'd memory areas
             * are not initialized to zero.
             */
            /* datalen is converted to uintptr_t for the comparison */
            if datalen as usize != SHORTALIGN(datalen as usize) {
                *STRPTR(vec).offset(datalen as isize) = b'\0' as c_char;
                datalen = SHORTALIGN(datalen as usize) as c_int;
            }

            memcpy(
                STRPTR(vec).offset(datalen as isize) as *mut c_void,
                (&raw const npos).cast::<c_void>(),
                size_of::<uint16>(),
            );

            wepptr = POSDATAPTR(vec, ARRPTR(vec).offset(i as isize));
            j = 0;
            while j < npos {
                /* sizeof is converted to int by the call */
                *wepptr.offset(j as isize) =
                    pq_getmsgint(buf, size_of::<WordEntryPos>() as c_int) as WordEntryPos;
                if j > 0
                    && WEP_GETPOS(*wepptr.offset(j as isize))
                        <= WEP_GETPOS(*wepptr.offset((j - 1) as isize))
                {
                    elog!(ERROR, "position information is misordered");
                }
                j += 1;
            }

            /* as for the loop condition above, in size_t, and back to int */
            datalen = (datalen as usize).wrapping_add(
                size_of::<uint16>()
                    .wrapping_add((npos as c_int as usize).wrapping_mul(size_of::<WordEntryPos>())),
            ) as c_int;
        }
        i += 1;
    }

    /*
     * Enforce that datalen is still within MAXSTRPOS, ie the last lexeme
     * didn't go past that.  We could allow that, since no "pos" field
     * overflowed, but tsvectorrecv shouldn't accept values that other
     * tsvector-constructing routines wouldn't.
     */
    if datalen > MAXSTRPOS {
        elog!(
            ERROR,
            "invalid tsvector: maximum total lexeme length exceeded"
        );
    }

    /* size_t + int is computed in size_t */
    SET_VARSIZE(vec, hdrlen.wrapping_add(datalen as usize));

    if needSort {
        /* the int32 count is converted to size_t by the call */
        qsort_arg(
            ARRPTR(vec) as *mut c_void,
            (*vec).size as usize,
            size_of::<WordEntry>(),
            Some(compareentry),
            STRPTR(vec) as *mut c_void,
        );
    }

    TSVectorGetDatum(vec)
}
