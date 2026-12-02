/*-------------------------------------------------------------------------
 *
 * tzparser.rs
 *	  Functions for parsing timezone offset files
 *
 * Note: this code is invoked from the check_hook for the GUC variable
 * timezone_abbreviations.  Therefore, it should report problems using
 * GUC_check_errmsg() and related functions, and try to avoid throwing
 * elog(ERROR).  This is not completely bulletproof at present --- in
 * particular out-of-memory will throw an error.  Could probably fix with
 * PG_TRY if necessary.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/utils/misc/tzparser.rs
 *
 * Ported from tzparser.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uchar};
use core::mem::{MaybeUninit, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{
    ENOENT, errno, isalpha, isdigit, isspace, memcpy, memmove, strcmp, strlen, strtol,
};
use pg_sys::*;

pg_check_decl!(load_tzoffsets(_));

/* #define WHITESPACE " \t\n\r" */
const WHITESPACE: *const c_char = c" \t\n\r".as_ptr();

/*
 * static bool validateTzEntry(tzEntry *tzentry);
 * static bool splitTzLine(const char *filename, int lineno,
 *                         char *line, tzEntry *tzentry);
 * static int  addToArray(tzEntry **base, int *arraysize, int n,
 *                        tzEntry *entry, bool override);
 * static int  ParseTzFile(const char *filename, int depth,
 *                         tzEntry **base, int *arraysize, int n);
 *
 * Forward declarations, which Rust does not need.
 */

/*
 * Apply additional validation checks to a tzEntry
 *
 * Returns true if OK, else false
 */
unsafe fn validateTzEntry(tzentry: *mut tzEntry) -> bool {
    let mut p: *mut c_uchar;

    /*
     * Check restrictions imposed by datetktbl storage format (see datetime.c)
     */
    if strlen((*tzentry).abbrev) > TOKMAXLEN as usize {
        GUC_check_errmsg!(
            "time zone abbreviation \"%s\" is too long (maximum %d characters) in time zone file \"%s\", line %d",
            (*tzentry).abbrev,
            TOKMAXLEN,
            (*tzentry).filename,
            (*tzentry).lineno
        );
        return false;
    }

    /*
     * Sanity-check the offset: shouldn't exceed 14 hours
     */
    if (*tzentry).offset > 14 * SECS_PER_HOUR || (*tzentry).offset < -14 * SECS_PER_HOUR {
        GUC_check_errmsg!(
            "time zone offset %d is out of range in time zone file \"%s\", line %d",
            (*tzentry).offset,
            (*tzentry).filename,
            (*tzentry).lineno
        );
        return false;
    }

    /*
     * Convert abbrev to lowercase (must match datetime.c's conversion)
     */
    p = (*tzentry).abbrev as *mut c_uchar;
    while *p != 0 {
        *p = pg_tolower(*p);
        p = p.add(1);
    }

    true
}

/*
 * Attempt to parse the line as a timezone abbrev spec
 *
 * Valid formats are:
 *	name  zone
 *	name  offset  dst
 *
 * Returns true if OK, else false; data is stored in *tzentry
 */
unsafe fn splitTzLine(
    filename: *const c_char,
    lineno: c_int,
    line: *mut c_char,
    tzentry: *mut tzEntry,
) -> bool {
    let mut brkl: *mut c_char = null_mut();
    let abbrev: *mut c_char;
    let offset: *mut c_char;
    let mut offset_endptr: *mut c_char = null_mut();
    let remain: *mut c_char;
    let is_dst: *mut c_char;

    (*tzentry).lineno = lineno;
    (*tzentry).filename = filename;

    abbrev = strtok_r(line, WHITESPACE, &raw mut brkl);
    if abbrev.is_null() {
        GUC_check_errmsg!(
            "missing time zone abbreviation in time zone file \"%s\", line %d",
            filename,
            lineno
        );
        return false;
    }
    (*tzentry).abbrev = pstrdup(abbrev);

    offset = strtok_r(null_mut(), WHITESPACE, &raw mut brkl);
    if offset.is_null() {
        GUC_check_errmsg!(
            "missing time zone offset in time zone file \"%s\", line %d",
            filename,
            lineno
        );
        return false;
    }

    /* We assume zone names don't begin with a digit or sign */
    if isdigit(*offset as c_uchar as c_int) != 0
        || *offset == b'+' as c_char
        || *offset == b'-' as c_char
    {
        (*tzentry).zone = null_mut();
        (*tzentry).offset = strtol(offset, &raw mut offset_endptr, 10) as c_int;
        if offset_endptr == offset || *offset_endptr != b'\0' as c_char {
            GUC_check_errmsg!(
                "invalid number for time zone offset in time zone file \"%s\", line %d",
                filename,
                lineno
            );
            return false;
        }

        is_dst = strtok_r(null_mut(), WHITESPACE, &raw mut brkl);
        if !is_dst.is_null() && pg_strcasecmp(is_dst, c"D".as_ptr()) == 0 {
            (*tzentry).is_dst = true;
            remain = strtok_r(null_mut(), WHITESPACE, &raw mut brkl);
        } else {
            /* there was no 'D' dst specifier */
            (*tzentry).is_dst = false;
            remain = is_dst;
        }
    } else {
        /*
         * Assume entry is a zone name.  We do not try to validate it by
         * looking up the zone, because that would force loading of a lot of
         * zones that probably will never be used in the current session.
         */
        (*tzentry).zone = pstrdup(offset);
        #[allow(clippy::erasing_op)]
        {
            (*tzentry).offset = 0 * SECS_PER_HOUR;
        }
        (*tzentry).is_dst = false;
        remain = strtok_r(null_mut(), WHITESPACE, &raw mut brkl);
    }

    if remain.is_null() {
        /* no more non-whitespace chars */
        return true;
    }

    if *remain.offset(0) != b'#' as c_char {
        /* must be a comment */
        GUC_check_errmsg!(
            "invalid syntax in time zone file \"%s\", line %d",
            filename,
            lineno
        );
        return false;
    }
    true
}

/*
 * Insert entry into sorted array
 *
 * *base: base address of array (changeable if must enlarge array)
 * *arraysize: allocated length of array (changeable if must enlarge array)
 * n: current number of valid elements in array
 * entry: new data to insert
 * override: true if OK to override
 *
 * Returns the new array length (new value for n), or -1 if error
 */
unsafe fn addToArray(
    base: *mut *mut tzEntry,
    arraysize: *mut c_int,
    n: c_int,
    entry: *mut tzEntry,
    override_: bool,
) -> c_int {
    let mut arrayptr: *mut tzEntry;
    let mut low: c_int;
    let mut high: c_int;

    /*
     * Search the array for a duplicate; as a useful side effect, the array is
     * maintained in sorted order.  We use strcmp() to ensure we match the
     * sort order datetime.c expects.
     */
    arrayptr = *base;
    low = 0;
    high = n - 1;
    while low <= high {
        let mid: c_int = (low + high) >> 1;
        let midptr: *mut tzEntry = arrayptr.offset(mid as isize);
        let cmp: c_int;

        cmp = strcmp((*entry).abbrev, (*midptr).abbrev);
        if cmp < 0 {
            high = mid - 1;
        } else if cmp > 0 {
            low = mid + 1;
        } else {
            /*
             * Found a duplicate entry; complain unless it's the same.
             */
            if ((*midptr).zone.is_null()
                && (*entry).zone.is_null()
                && (*midptr).offset == (*entry).offset
                && (*midptr).is_dst == (*entry).is_dst)
                || (!(*midptr).zone.is_null()
                    && !(*entry).zone.is_null()
                    && strcmp((*midptr).zone, (*entry).zone) == 0)
            {
                /* return unchanged array */
                return n;
            }
            if override_ {
                /* same abbrev but something is different, override */
                (*midptr).zone = (*entry).zone;
                (*midptr).offset = (*entry).offset;
                (*midptr).is_dst = (*entry).is_dst;
                return n;
            }
            /* same abbrev but something is different, complain */
            GUC_check_errmsg!(
                "time zone abbreviation \"%s\" is multiply defined",
                (*entry).abbrev
            );
            GUC_check_errdetail!(
                "Entry in time zone file \"%s\", line %d, conflicts with entry in file \"%s\", line %d.",
                (*midptr).filename,
                (*midptr).lineno,
                (*entry).filename,
                (*entry).lineno
            );
            return -1;
        }
    }

    /*
     * No match, insert at position "low".
     */
    if n >= *arraysize {
        *arraysize = (*arraysize).wrapping_mul(2);
        *base = repalloc(
            (*base).cast(),
            (*arraysize as usize).wrapping_mul(size_of::<tzEntry>()),
        )
        .cast::<tzEntry>();
    }

    arrayptr = (*base).offset(low as isize);

    memmove(
        arrayptr.add(1).cast(),
        arrayptr.cast(),
        ((n - low) as usize).wrapping_mul(size_of::<tzEntry>()),
    );

    memcpy(arrayptr.cast(), entry.cast(), size_of::<tzEntry>());

    n + 1
}

/*
 * Parse a single timezone abbrev file --- can recurse to handle @INCLUDE
 *
 * filename: user-specified file name (does not include path)
 * depth: current recursion depth
 * *base: array for results (changeable if must enlarge array)
 * *arraysize: allocated length of array (changeable if must enlarge array)
 * n: current number of valid elements in array
 *
 * Returns the new array length (new value for n), or -1 if error
 */
unsafe fn ParseTzFile(
    filename: *const c_char,
    depth: c_int,
    base: *mut *mut tzEntry,
    arraysize: *mut c_int,
    mut n: c_int,
) -> c_int {
    let mut share_path: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
    let mut file_path: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
    let tzFile: *mut FILE;
    let mut tzbuf: [c_char; 1024] = [0; 1024];
    let mut line: *mut c_char;
    let mut tzentry: MaybeUninit<tzEntry> = MaybeUninit::uninit();
    let mut lineno: c_int = 0;
    let mut override_: bool = false;
    let mut p: *const c_char;

    /*
     * We enforce that the filename is all alpha characters.  This may be
     * overly restrictive, but we don't want to allow access to anything
     * outside the timezonesets directory, so for instance '/' *must* be
     * rejected.
     */
    p = filename;
    while *p != 0 {
        if isalpha(*p as c_uchar as c_int) == 0 {
            /* at level 0, just use guc.c's regular "invalid value" message */
            if depth > 0 {
                GUC_check_errmsg!("invalid time zone file name \"%s\"", filename);
            }
            return -1;
        }
        p = p.add(1);
    }

    /*
     * The maximal recursion depth is a pretty arbitrary setting. It is hard
     * to imagine that someone needs more than 3 levels so stick with this
     * conservative setting until someone complains.
     */
    if depth > 3 {
        GUC_check_errmsg!(
            "time zone file recursion limit exceeded in file \"%s\"",
            filename
        );
        return -1;
    }

    get_share_path(
        (&raw const my_exec_path).cast::<c_char>(),
        share_path.as_mut_ptr(),
    );
    snprintf!(
        file_path.as_mut_ptr(),
        size_of::<[c_char; MAXPGPATH as usize]>(),
        "%s/timezonesets/%s",
        share_path.as_ptr(),
        filename
    );
    tzFile = AllocateFile(file_path.as_ptr(), c"r".as_ptr());
    if tzFile.is_null() {
        /*
         * Check to see if the problem is not the filename but the directory.
         * This is worth troubling over because if the installation share/
         * directory is missing or unreadable, this is likely to be the first
         * place we notice a problem during postmaster startup.
         */
        let save_errno: c_int = *errno();
        let tzdir: *mut DIR;

        snprintf!(
            file_path.as_mut_ptr(),
            size_of::<[c_char; MAXPGPATH as usize]>(),
            "%s/timezonesets",
            share_path.as_ptr()
        );
        tzdir = AllocateDir(file_path.as_ptr());
        if tzdir.is_null() {
            GUC_check_errmsg!("could not open directory \"%s\": %m", file_path.as_ptr());
            GUC_check_errhint!(
                "This may indicate an incomplete PostgreSQL installation, or that the file \"%s\" has been moved away from its proper location.",
                (&raw const my_exec_path).cast::<c_char>()
            );
            return -1;
        }
        FreeDir(tzdir);
        *errno() = save_errno;

        /*
         * otherwise, if file doesn't exist and it's level 0, guc.c's
         * complaint is enough
         */
        if *errno() != ENOENT || depth > 0 {
            GUC_check_errmsg!("could not read time zone file \"%s\": %m", filename);
        }

        return -1;
    }

    while feof(tzFile) == 0 {
        lineno += 1;
        if fgets(
            tzbuf.as_mut_ptr(),
            size_of::<[c_char; 1024]>() as c_int,
            tzFile,
        )
        .is_null()
        {
            if ferror(tzFile) != 0 {
                GUC_check_errmsg!("could not read time zone file \"%s\": %m", filename);
                n = -1;
                break;
            }
            /* else we're at EOF after all */
            break;
        }
        if strlen(tzbuf.as_ptr()) == size_of::<[c_char; 1024]>() - 1 {
            /* the line is too long for tzbuf */
            GUC_check_errmsg!(
                "line is too long in time zone file \"%s\", line %d",
                filename,
                lineno
            );
            n = -1;
            break;
        }

        /* skip over whitespace */
        line = tzbuf.as_mut_ptr();
        while *line != 0 && isspace(*line as c_uchar as c_int) != 0 {
            line = line.add(1);
        }

        if *line == b'\0' as c_char {
            /* empty line */
            continue;
        }
        if *line == b'#' as c_char {
            /* comment line */
            continue;
        }

        if pg_strncasecmp(line, c"@INCLUDE".as_ptr(), strlen(c"@INCLUDE".as_ptr())) == 0 {
            /* pstrdup so we can use filename in result data structure */
            let mut includeFile: *mut c_char = pstrdup(line.add(strlen(c"@INCLUDE".as_ptr())));
            let mut brki: *mut c_char = null_mut();

            includeFile = strtok_r(includeFile, WHITESPACE, &raw mut brki);
            if includeFile.is_null() || *includeFile == 0 {
                GUC_check_errmsg!(
                    "@INCLUDE without file name in time zone file \"%s\", line %d",
                    filename,
                    lineno
                );
                n = -1;
                break;
            }
            n = ParseTzFile(includeFile, depth + 1, base, arraysize, n);
            if n < 0 {
                break;
            }
            continue;
        }

        if pg_strncasecmp(line, c"@OVERRIDE".as_ptr(), strlen(c"@OVERRIDE".as_ptr())) == 0 {
            override_ = true;
            continue;
        }

        if !splitTzLine(filename, lineno, line, tzentry.as_mut_ptr()) {
            n = -1;
            break;
        }
        if !validateTzEntry(tzentry.as_mut_ptr()) {
            n = -1;
            break;
        }
        n = addToArray(base, arraysize, n, tzentry.as_mut_ptr(), override_);
        if n < 0 {
            break;
        }
    }

    FreeFile(tzFile);

    n
}

/*
 * load_tzoffsets --- read and parse the specified timezone offset file
 *
 * On success, return a filled-in TimeZoneAbbrevTable, which must have been
 * guc_malloc'd not palloc'd.  On failure, return NULL, using GUC_check_errmsg
 * and friends to give details of the problem.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn load_tzoffsets(filename: *const c_char) -> *mut TimeZoneAbbrevTable {
    let mut result: *mut TimeZoneAbbrevTable = null_mut();
    let tmpContext: MemoryContext;
    let oldContext: MemoryContext;
    let mut array: *mut tzEntry;
    let mut arraysize: c_int;
    let n: c_int;

    /*
     * Create a temp memory context to work in.  This makes it easy to clean
     * up afterwards.
     */
    tmpContext = AllocSetContextCreate(
        CurrentMemoryContext,
        c"TZParserMemory",
        /* ALLOCSET_SMALL_SIZES */
        ALLOCSET_SMALL_MINSIZE as Size,
        ALLOCSET_SMALL_INITSIZE as Size,
        ALLOCSET_SMALL_MAXSIZE as Size,
    );
    oldContext = MemoryContextSwitchTo(tmpContext);

    /* Initialize array at a reasonable size */
    arraysize = 128;
    array = palloc_array::<tzEntry>(arraysize as Size);

    /* Parse the file(s) */
    n = ParseTzFile(filename, 0, &raw mut array, &raw mut arraysize, 0);

    /* If no errors so far, let datetime.c allocate memory & convert format */
    if n >= 0 {
        result = ConvertTimeZoneAbbrevs(array, n);
        if result.is_null() {
            GUC_check_errmsg!("out of memory");
        }
    }

    /* Clean up */
    MemoryContextSwitchTo(oldContext);
    MemoryContextDelete(tmpContext);

    result
}
