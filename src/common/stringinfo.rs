/*-------------------------------------------------------------------------
 *
 * stringinfo.rs
 *
 * StringInfo provides an extensible string data type (currently limited to a
 * length of 1GB).  It can be used to buffer either ordinary C strings
 * (null-terminated text) or arbitrary binary data.  All storage is allocated
 * with palloc() (falling back to malloc in frontend code).
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *	  src/common/stringinfo.rs
 *
 * Ported from stringinfo.c.  The C file stays in the tree for the frontend
 * programs that compile it (port/DECISIONS.md, 3); the server links
 * this port.
 *
 *-------------------------------------------------------------------------
 */

// FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).

use core::ffi::{VaList, c_char, c_int, c_void};
use core::mem::ManuallyDrop;

use pg_sys::libc::{errno, memcpy, memset, strlen};
use pg_sys::*;

pg_check_decl!(makeStringInfo());
pg_check_decl!(makeStringInfoExt(_));
pg_check_decl!(initStringInfo(_));
pg_check_decl!(initStringInfoExt(_, _));
pg_check_decl!(resetStringInfo(_));
pg_check_decl!(appendStringInfo(_, _, ...));
pg_check_decl!(appendStringInfoString(_, _));
pg_check_decl!(appendStringInfoChar(_, _));
pg_check_decl!(appendStringInfoSpaces(_, _));
pg_check_decl!(appendBinaryStringInfo(_, _, _));
pg_check_decl!(appendBinaryStringInfoNT(_, _, _));
pg_check_decl!(enlargeStringInfo(_, _));
pg_check_decl!(destroyStringInfo(_));
/*
 * pg_check_decl!(appendStringInfoVA(_, _, _)), written out: the macro's
 * inferred pointer type cannot hold the lifetime of VaList<'_>, so the type
 * is spelled, for every lifetime, and both functions must coerce to it (as
 * for vwrite_stderr in utils/error/elog.rs).
 */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [for<'a> unsafe extern "C" fn(StringInfo, *const c_char, VaList<'a>) -> c_int; 2] =
            [pg_sys::appendStringInfoVA, appendStringInfoVA];
    }
};

/*
 * initStringInfoInternal
 *
 * Initialize a StringInfoData struct (with previously undefined contents)
 * to describe an empty string.
 * The initial memory allocation size is specified by 'initsize'.
 * The valid range for 'initsize' is 1 to MaxAllocSize.
 */
#[inline]
unsafe fn initStringInfoInternal(str: StringInfo, initsize: c_int) {
    Assert!(initsize >= 1 && initsize as Size <= MaxAllocSize);

    (*str).data = palloc(initsize as Size) as *mut c_char;
    (*str).maxlen = initsize;
    resetStringInfo(str);
}

/*
 * makeStringInfoInternal(int initsize)
 *
 * Create an empty 'StringInfoData' & return a pointer to it.
 * The initial memory allocation size is specified by 'initsize'.
 * The valid range for 'initsize' is 1 to MaxAllocSize.
 */
#[inline]
unsafe fn makeStringInfoInternal(initsize: c_int) -> StringInfo {
    let res: StringInfo = palloc_object::<StringInfoData>();

    initStringInfoInternal(res, initsize);
    res
}

/*
 * makeStringInfo
 *
 * Create an empty 'StringInfoData' & return a pointer to it.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn makeStringInfo() -> StringInfo {
    makeStringInfoInternal(STRINGINFO_DEFAULT_SIZE as c_int)
}

/*
 * makeStringInfoExt(int initsize)
 *
 * Create an empty 'StringInfoData' & return a pointer to it.
 * The initial memory allocation size is specified by 'initsize'.
 * The valid range for 'initsize' is 1 to MaxAllocSize.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn makeStringInfoExt(initsize: c_int) -> StringInfo {
    makeStringInfoInternal(initsize)
}

/*
 * initStringInfo
 *
 * Initialize a StringInfoData struct (with previously undefined contents)
 * to describe an empty string.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn initStringInfo(str: StringInfo) {
    initStringInfoInternal(str, STRINGINFO_DEFAULT_SIZE as c_int);
}

/*
 * initStringInfoExt
 *
 * Initialize a StringInfoData struct (with previously undefined contents)
 * to describe an empty string.
 * The initial memory allocation size is specified by 'initsize'.
 * The valid range for 'initsize' is 1 to MaxAllocSize.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn initStringInfoExt(str: StringInfo, initsize: c_int) {
    initStringInfoInternal(str, initsize);
}

/*
 * resetStringInfo
 *
 * Reset the StringInfo: the data buffer remains valid, but its
 * previous content, if any, is cleared.
 *
 * Read-only StringInfos as initialized by initReadOnlyStringInfo cannot be
 * reset.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn resetStringInfo(str: StringInfo) {
    /* don't allow resets of read-only StringInfos */
    Assert!((*str).maxlen != 0);

    *(*str).data.offset(0) = b'\0' as c_char;
    (*str).len = 0;
    (*str).cursor = 0;
}

/*
 * appendStringInfo
 *
 * Format text data under the control of fmt (an sprintf-style format string)
 * and append it to whatever is already in str.  More space is allocated
 * to str if necessary.  This is sort of like a combination of sprintf and
 * strcat.
 */
/*
 * The C's va_start() and va_end() bracket each formatting attempt, so every
 * pass reads the arguments from the first.  Here the variadic parameter is
 * kept unread in a ManuallyDrop (an error leaves this frame by longjmp), and
 * each pass hands appendStringInfoVA() a clone of it: va_copy of a list
 * nothing has advanced, which is where the C's va_start puts its list, and
 * which the callee consumes (port/RULES.md, section 3).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn appendStringInfo(str: StringInfo, fmt: *const c_char, args: ...) {
    let args: ManuallyDrop<VaList> = ManuallyDrop::new(args);
    let save_errno: c_int = *errno();

    loop {
        let needed: c_int;

        /* Try to format the data. */
        *errno() = save_errno;
        /* va_start(args, fmt); needed = appendStringInfoVA(str, fmt, args); va_end(args); */
        needed = appendStringInfoVA(str, fmt, (*args).clone());

        if needed == 0 {
            break; /* success */
        }

        /* Increase the buffer size and try again. */
        enlargeStringInfo(str, needed);
    }
}

/*
 * appendStringInfoVA
 *
 * Attempt to format text data under the control of fmt (an sprintf-style
 * format string) and append it to whatever is already in str.  If successful
 * return zero; if not (because there's not enough space), return an estimate
 * of the space needed, without modifying str.  Typically the caller should
 * pass the return value to enlargeStringInfo() before trying again; see
 * appendStringInfo for standard usage pattern.
 *
 * Caution: callers must be sure to preserve their entry-time errno
 * when looping, in case the fmt contains "%m".
 *
 * XXX This API is ugly, but there seems no alternative given the C spec's
 * restrictions on what can portably be done with va_list arguments: you have
 * to redo va_start before you can rescan the argument list, and we can't do
 * that from here.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn appendStringInfoVA(
    str: StringInfo,
    fmt: *const c_char,
    args: VaList<'_>,
) -> c_int {
    let avail: c_int;
    let nprinted: usize;

    Assert!(!str.is_null());

    /*
     * If there's hardly any space, don't bother trying, just fail to make the
     * caller enlarge the buffer first.  We have to guess at how much to
     * enlarge, since we're skipping the formatting work.
     */
    avail = (*str).maxlen.wrapping_sub((*str).len);
    if avail < 16 {
        return 32;
    }

    nprinted = pvsnprintf(
        (*str).data.offset((*str).len as isize),
        avail as usize,
        fmt,
        args,
    );

    if nprinted < avail as usize {
        /* Success.  Note nprinted does not include trailing null. */
        (*str).len = (*str).len.wrapping_add(nprinted as c_int);
        return 0;
    }

    /* Restore the trailing null so that str is unmodified. */
    *(*str).data.offset((*str).len as isize) = b'\0' as c_char;

    /*
     * Return pvsnprintf's estimate of the space needed.  (Although this is
     * given as a size_t, we know it will fit in int because it's not more
     * than MaxAllocSize.)
     */
    nprinted as c_int
}

/*
 * appendStringInfoString
 *
 * Append a null-terminated string to str.
 * Like appendStringInfo(str, "%s", s) but faster.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn appendStringInfoString(str: StringInfo, s: *const c_char) {
    appendBinaryStringInfo(str, s as *const c_void, strlen(s) as c_int);
}

/*
 * appendStringInfoChar
 *
 * Append a single byte to str.
 * Like appendStringInfo(str, "%c", ch) but much faster.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn appendStringInfoChar(str: StringInfo, ch: c_char) {
    /* Make more room if needed */
    if (*str).len.wrapping_add(1) >= (*str).maxlen {
        enlargeStringInfo(str, 1);
    }

    /* OK, append the character */
    *(*str).data.offset((*str).len as isize) = ch;
    (*str).len = (*str).len.wrapping_add(1);
    *(*str).data.offset((*str).len as isize) = b'\0' as c_char;
}

/*
 * appendStringInfoSpaces
 *
 * Append the specified number of spaces to a buffer.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn appendStringInfoSpaces(str: StringInfo, count: c_int) {
    if count > 0 {
        /* Make more room if needed */
        enlargeStringInfo(str, count);

        /* OK, append the spaces */
        memset(
            (*str).data.offset((*str).len as isize) as *mut c_void,
            b' ' as c_int,
            count as usize,
        );
        (*str).len = (*str).len.wrapping_add(count);
        *(*str).data.offset((*str).len as isize) = b'\0' as c_char;
    }
}

/*
 * appendBinaryStringInfo
 *
 * Append arbitrary binary data to a StringInfo, allocating more space
 * if necessary. Ensures that a trailing null byte is present.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn appendBinaryStringInfo(
    str: StringInfo,
    data: *const c_void,
    datalen: c_int,
) {
    Assert!(!str.is_null());

    /* Make more room if needed */
    enlargeStringInfo(str, datalen);

    /* OK, append the data */
    memcpy(
        (*str).data.offset((*str).len as isize) as *mut c_void,
        data,
        datalen as usize,
    );
    (*str).len = (*str).len.wrapping_add(datalen);

    /*
     * Keep a trailing null in place, even though it's probably useless for
     * binary data.  (Some callers are dealing with text but call this because
     * their input isn't null-terminated.)
     */
    *(*str).data.offset((*str).len as isize) = b'\0' as c_char;
}

/*
 * appendBinaryStringInfoNT
 *
 * Append arbitrary binary data to a StringInfo, allocating more space
 * if necessary. Does not ensure a trailing null-byte exists.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn appendBinaryStringInfoNT(
    str: StringInfo,
    data: *const c_void,
    datalen: c_int,
) {
    Assert!(!str.is_null());

    /* Make more room if needed */
    enlargeStringInfo(str, datalen);

    /* OK, append the data */
    memcpy(
        (*str).data.offset((*str).len as isize) as *mut c_void,
        data,
        datalen as usize,
    );
    (*str).len = (*str).len.wrapping_add(datalen);
}

/*
 * enlargeStringInfo
 *
 * Make sure there is enough space for 'needed' more bytes
 * ('needed' does not include the terminating null).
 *
 * External callers usually need not concern themselves with this, since
 * all stringinfo.c routines do it automatically.  However, if a caller
 * knows that a StringInfo will eventually become X bytes large, it
 * can save some palloc overhead by enlarging the buffer before starting
 * to store data in it.
 *
 * NB: In the backend, because we use repalloc() to enlarge the buffer, the
 * string buffer will remain allocated in the same memory context that was
 * current when initStringInfo was called, even if another context is now
 * current.  This is the desired and indeed critical behavior!
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn enlargeStringInfo(str: StringInfo, mut needed: c_int) {
    pg_func!(enlargeStringInfo);
    let mut newlen: c_int;

    /* validate this is not a read-only StringInfo */
    Assert!((*str).maxlen != 0);

    /*
     * Guard against out-of-range "needed" values.  Without this, we can get
     * an overflow or infinite loop in the following.
     */
    if needed < 0
    /* should not happen */
    {
        elog!(ERROR, "invalid string enlargement request size: %d", needed);
        // FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).
    }
    if (needed as Size) >= MaxAllocSize.wrapping_sub((*str).len as Size) {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
            errmsg!(
                "string buffer exceeds maximum allowed length (%zu bytes)",
                MaxAllocSize
            ),
            errdetail!(
                "Cannot enlarge string buffer containing %d bytes by %d more bytes.",
                (*str).len,
                needed
            )
        );
        // FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).
    }

    needed = needed.wrapping_add((*str).len.wrapping_add(1)); /* total space required now */

    /* Because of the above test, we now have needed <= MaxAllocSize */

    if needed <= (*str).maxlen {
        return; /* got enough space already */
    }

    /*
     * We don't want to allocate just a little more space with each append;
     * for efficiency, double the buffer size each time it overflows.
     * Actually, we might need to more than double it if 'needed' is big...
     */
    newlen = 2_i32.wrapping_mul((*str).maxlen);
    while needed > newlen {
        newlen = 2_i32.wrapping_mul(newlen);
    }

    /*
     * Clamp to MaxAllocSize in case we went past it.  Note we are assuming
     * here that MaxAllocSize <= INT_MAX/2, else the above loop could
     * overflow.  We will still have newlen >= needed.
     */
    if newlen > MaxAllocSize as c_int {
        newlen = MaxAllocSize as c_int;
    }

    (*str).data = repalloc((*str).data as *mut c_void, newlen as Size) as *mut c_char;

    (*str).maxlen = newlen;
}

/*
 * destroyStringInfo
 *
 * Frees a StringInfo and its buffer (opposite of makeStringInfo()).
 * This must only be called on palloc'd StringInfos.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn destroyStringInfo(str: StringInfo) {
    /* don't allow destroys of read-only StringInfos */
    Assert!((*str).maxlen != 0);

    pfree((*str).data as *mut c_void);
    pfree(str as *mut c_void);
}
