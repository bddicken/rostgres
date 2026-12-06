/*-------------------------------------------------------------------------
 *
 * pgtz.rs
 *	  Timezone Library Integration Functions
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/timezone/pgtz.rs
 *
 * Ported from pgtz.c.
 *
 * Port notes.
 *
 * struct pg_tz and struct state are defined in src/timezone/pgtz.h, which
 * pg_sys binds apart from wrapper.h, into the module pg_sys::pgtz (see
 * src/pg_sys/tz_wrapper.h).  pgtime.h, in the main bindings, leaves pg_tz
 * opaque, and so the exported functions are written with pg_sys::pg_tz in
 * their signatures, as pg_check_decl! requires, and convert the pointer at
 * the return (RULES.md, section 4); every other `pg_tz` in this file is
 * pgtz.h's.  struct pg_tzenum, which pgtime.h also leaves opaque, is defined
 * here as the C defines it, and converted the same way on entry.
 *
 * The #ifndef SYSTEMTZDIR of pg_TZDIR() is the cfg of the same name, one
 * of the CONFIG_CFGS: a build configured with -Dsystem_tzdata defines it in
 * pg_config.h, as a string, which bindgen gives as a CStr constant.
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_long, c_uchar, c_void};
use core::mem::{MaybeUninit, offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{memcpy, strchr, strcmp, strcpy, strlen};
use pg_sys::pgtz::{pg_tz, state};
use pg_sys::*;

pg_check_decl!(pg_open_tzfile(_, _));
pg_check_decl!(pg_tzset(_));
pg_check_decl!(pg_tzset_offset(_));
pg_check_decl!(pg_timezone_initialize());
pg_check_decl!(pg_tzenumerate_start());
pg_check_decl!(pg_tzenumerate_end(_));
pg_check_decl!(pg_tzenumerate_next(_));

/* Current session timezone (controlled by TimeZone GUC) */
#[unsafe(no_mangle)]
pub static mut session_timezone: *mut pg_sys::pg_tz = null_mut();

/* Current log timezone (controlled by log_timezone GUC) */
#[unsafe(no_mangle)]
pub static mut log_timezone: *mut pg_sys::pg_tz = null_mut();

/* the variables have the type pgtime.h declares for them */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut *mut pg_sys::pg_tz; 2] =
            [&raw mut pg_sys::session_timezone, &raw mut session_timezone];
        let _: [*mut *mut pg_sys::pg_tz; 2] =
            [&raw mut pg_sys::log_timezone, &raw mut log_timezone];
    }
};

/*
 * Return full pathname of timezone data directory
 */
unsafe fn pg_TZDIR() -> *const c_char {
    #[cfg(not(SYSTEMTZDIR))]
    {
        /* normal case: timezone stuff is under our share dir */
        static mut done_tzdir: bool = false;
        static mut tzdir: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];

        if done_tzdir {
            return (&raw const tzdir).cast::<c_char>();
        }

        get_share_path(
            (&raw const my_exec_path).cast::<c_char>(),
            (&raw mut tzdir).cast::<c_char>(),
        );
        /* strlen(tzdir) < MAXPGPATH: the buffer is MAXPGPATH long and terminated */
        strlcpy(
            (&raw mut tzdir)
                .cast::<c_char>()
                .add(strlen((&raw const tzdir).cast::<c_char>())),
            c"/timezone".as_ptr(),
            (MAXPGPATH as usize - strlen((&raw const tzdir).cast::<c_char>())) as _,
        );

        done_tzdir = true;
        return (&raw const tzdir).cast::<c_char>();
    }
    #[cfg(SYSTEMTZDIR)]
    {
        /* we're configured to use system's timezone database */
        return SYSTEMTZDIR.as_ptr();
    }
}

/*
 * Given a timezone name, open() the timezone data file.  Return the
 * file descriptor if successful, -1 if not.
 *
 * The input name is searched for case-insensitively (we assume that the
 * timezone database does not contain case-equivalent names).
 *
 * If "canonname" is not NULL, then on success the canonical spelling of the
 * given name is stored there (the buffer must be > TZ_STRLEN_MAX bytes!).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_open_tzfile(name: *const c_char, canonname: *mut c_char) -> c_int {
    let mut fname: *const c_char;
    let mut fullname: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
    let mut fullnamelen: c_int;
    let orignamelen: c_int;

    /* Initialize fullname with base name of tzdata directory */
    strlcpy(
        fullname.as_mut_ptr(),
        pg_TZDIR(),
        size_of::<[c_char; MAXPGPATH as usize]>() as _,
    );
    fullnamelen = strlen(fullname.as_ptr()) as c_int;
    orignamelen = fullnamelen;

    /*
     * size_t arithmetic: fullnamelen is below MAXPGPATH, and strlen() of a
     * string in memory cannot come near SIZE_MAX
     */
    if (fullnamelen + 1) as usize + strlen(name) >= MAXPGPATH as usize {
        return -1; /* not gonna fit */
    }

    /*
     * If the caller doesn't need the canonical spelling, first just try to
     * open the name as-is.  This can be expected to succeed if the given name
     * is already case-correct, or if the filesystem is case-insensitive; and
     * we don't need to distinguish those situations if we aren't tasked with
     * reporting the canonical spelling.
     */
    if canonname.is_null() {
        let result: c_int;

        *fullname.as_mut_ptr().add(fullnamelen as usize) = b'/' as c_char;
        /* test above ensured this will fit: */
        strcpy(fullname.as_mut_ptr().add(fullnamelen as usize + 1), name);
        result = open(fullname.as_ptr(), O_RDONLY | PG_BINARY, 0 as c_int);
        if result >= 0 {
            return result;
        }
        /* If that didn't work, fall through to do it the hard way */
        *fullname.as_mut_ptr().add(fullnamelen as usize) = 0;
    }

    /*
     * Loop to split the given name into directory levels; for each level,
     * search using scan_directory_ci().
     *
     * fullnamelen stays below MAXPGPATH - 1 on every pass: it grows by one
     * slash and one component of name per pass, and the test above bounds
     * the whole of name.
     */
    fname = name;
    loop {
        let slashptr: *const c_char;
        let fnamelen: c_int;

        slashptr = strchr(fname, b'/' as c_int);
        if !slashptr.is_null() {
            fnamelen = slashptr.offset_from(fname) as c_int;
        } else {
            fnamelen = strlen(fname) as c_int;
        }
        if !scan_directory_ci(
            fullname.as_ptr(),
            fname,
            fnamelen,
            fullname.as_mut_ptr().add((fullnamelen + 1) as usize),
            MAXPGPATH - fullnamelen - 1,
        ) {
            return -1;
        }
        *fullname.as_mut_ptr().add(fullnamelen as usize) = b'/' as c_char;
        fullnamelen += 1;
        fullnamelen += strlen(fullname.as_ptr().add(fullnamelen as usize)) as c_int;
        if !slashptr.is_null() {
            fname = slashptr.add(1);
        } else {
            break;
        }
    }

    if !canonname.is_null() {
        strlcpy(
            canonname,
            fullname.as_ptr().add((orignamelen + 1) as usize),
            (TZ_STRLEN_MAX + 1) as usize as _,
        );
    }

    open(fullname.as_ptr(), O_RDONLY | PG_BINARY, 0 as c_int)
}

/*
 * Scan specified directory for a case-insensitive match to fname
 * (of length fnamelen --- fname may not be null terminated!).  If found,
 * copy the actual filename into canonname and return true.
 */
unsafe fn scan_directory_ci(
    dirname: *const c_char,
    fname: *const c_char,
    fnamelen: c_int,
    canonname: *mut c_char,
    canonnamelen: c_int,
) -> bool {
    let mut found: bool = false;
    let dirdesc: *mut DIR;
    let mut direntry: *mut dirent;

    dirdesc = AllocateDir(dirname);

    loop {
        direntry = ReadDirExtended(dirdesc, dirname, LOG);
        if direntry.is_null() {
            break;
        }

        /*
         * Ignore . and .., plus any other "hidden" files.  This is a security
         * measure to prevent access to files outside the timezone directory.
         */
        if (*direntry).d_name[0] == b'.' as c_char {
            continue;
        }

        if strlen((*direntry).d_name.as_ptr()) == fnamelen as usize
            && pg_strncasecmp((*direntry).d_name.as_ptr(), fname, fnamelen as usize) == 0
        {
            /* Found our match */
            strlcpy(
                canonname,
                (*direntry).d_name.as_ptr(),
                canonnamelen as usize as _,
            );
            found = true;
            break;
        }
    }

    FreeDir(dirdesc);

    found
}

/*
 * We keep loaded timezones in a hashtable so we don't have to
 * load and parse the TZ definition file every time one is selected.
 * Because we want timezone names to be found case-insensitively,
 * the hash key is the uppercased name of the zone.
 */
#[repr(C)]
struct pg_tz_cache {
    /* tznameupper contains the all-upper-case name of the timezone */
    tznameupper: [c_char; (TZ_STRLEN_MAX + 1) as usize],
    tz: pg_tz,
}

/*
 * layout of the C's struct (64-bit), from a C program built against pgtz.h:
 * on macOS arm64 sizeof(pg_tz_cache) 23952, offsetof tz 256, sizeof(pg_tz)
 * 23696, sizeof(struct state) 23440.  struct state's own layout differs by
 * platform (its int_fast32_t is int on macOS, long in glibc) and is checked
 * by bindgen's assertions; what is checked here is relative to it.
 */
const _: () = assert!(
    size_of::<pg_tz_cache>() == 256 + size_of::<pg_tz>()
        && offset_of!(pg_tz_cache, tz) == 256
        && size_of::<pg_tz>() == 256 + size_of::<state>()
        && offset_of!(pg_tz, state) == 256
);

static mut timezone_cache: *mut HTAB = null_mut();

#[allow(clippy::needless_bool)] /* the C ends with if (!timezone_cache) return false; return true; */
unsafe fn init_timezone_hashtable() -> bool {
    let mut hash_ctl: HASHCTL = core::mem::zeroed(); /* uninitialized in the C */

    hash_ctl.keysize = (TZ_STRLEN_MAX + 1) as Size;
    hash_ctl.entrysize = size_of::<pg_tz_cache>();

    timezone_cache = hash_create(
        c"Timezones".as_ptr(),
        4,
        &raw mut hash_ctl,
        HASH_ELEM | HASH_STRINGS,
    );
    if timezone_cache.is_null() {
        return false;
    }

    true
}

/*
 * Load a timezone from file or from cache.
 * Does not verify that the timezone is acceptable!
 *
 * "GMT" is always interpreted as the tzparse() definition, without attempting
 * to load a definition from the filesystem.  This has a number of benefits:
 * 1. It's guaranteed to succeed, so we don't have the failure mode wherein
 * the bootstrap default timezone setting doesn't work (as could happen if
 * the OS attempts to supply a leap-second-aware version of "GMT").
 * 2. Because we aren't accessing the filesystem, we can safely initialize
 * the "GMT" zone definition before my_exec_path is known.
 * 3. It's quick enough that we don't waste much time when the bootstrap
 * default timezone setting is later overridden from postgresql.conf.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_tzset(mut tzname: *const c_char) -> *mut pg_sys::pg_tz {
    pg_func!(pg_tzset);
    let mut tzp: *mut pg_tz_cache;
    let mut tzstate: MaybeUninit<state> = MaybeUninit::uninit();
    let mut uppername: [c_char; (TZ_STRLEN_MAX + 1) as usize] = [0; (TZ_STRLEN_MAX + 1) as usize];
    let mut canonname: [c_char; (TZ_STRLEN_MAX + 1) as usize] = [0; (TZ_STRLEN_MAX + 1) as usize];
    let mut p: *mut c_char;

    if strlen(tzname) > TZ_STRLEN_MAX as usize {
        return null_mut(); /* not going to fit */
    }

    if timezone_cache.is_null() {
        if !init_timezone_hashtable() {
            return null_mut();
        }
    }

    /*
     * Upcase the given name to perform a case-insensitive hashtable search.
     * (We could alternatively downcase it, but we prefer upcase so that we
     * can get consistently upcased results from tzparse() in case the name is
     * a POSIX-style timezone spec.)
     */
    p = uppername.as_mut_ptr();
    while *tzname != 0 {
        *p = pg_toupper(*tzname as c_uchar) as c_char;
        p = p.add(1);
        tzname = tzname.add(1);
    }
    *p = 0;

    tzp = hash_search(
        timezone_cache,
        uppername.as_ptr() as *const c_void,
        HASH_FIND,
        null_mut(),
    ) as *mut pg_tz_cache;
    if !tzp.is_null() {
        /* Timezone found in cache, nothing more to do */
        return (&raw mut (*tzp).tz) as *mut pg_sys::pg_tz;
    }

    /*
     * "GMT" is always sent to tzparse(), as per discussion above.
     */
    if strcmp(uppername.as_ptr(), c"GMT".as_ptr()) == 0 {
        if !tzparse(uppername.as_ptr(), tzstate.as_mut_ptr(), true) {
            /* This really, really should not happen ... */
            elog!(ERROR, "could not initialize GMT time zone");
        }
        /* Use uppercase name as canonical */
        strcpy(canonname.as_mut_ptr(), uppername.as_ptr());
    } else if tzload(
        uppername.as_ptr(),
        canonname.as_mut_ptr(),
        tzstate.as_mut_ptr(),
        true,
    ) != 0
    {
        if uppername[0] == b':' as c_char
            || !tzparse(uppername.as_ptr(), tzstate.as_mut_ptr(), false)
        {
            /* Unknown timezone. Fail our call instead of loading GMT! */
            return null_mut();
        }
        /* For POSIX timezone specs, use uppercase name as canonical */
        strcpy(canonname.as_mut_ptr(), uppername.as_ptr());
    }

    /* Save timezone in the cache */
    tzp = hash_search(
        timezone_cache,
        uppername.as_ptr() as *const c_void,
        HASH_ENTER,
        null_mut(),
    ) as *mut pg_tz_cache;

    /* hash_search already copied uppername into the hash key */
    strcpy((*tzp).tz.TZname.as_mut_ptr(), canonname.as_ptr());
    memcpy(
        (&raw mut (*tzp).tz.state) as *mut c_void,
        tzstate.as_ptr() as *const c_void,
        size_of::<state>(),
    );

    (&raw mut (*tzp).tz) as *mut pg_sys::pg_tz
}

/*
 * Load a fixed-GMT-offset timezone.
 * This is used for SQL-spec SET TIME ZONE INTERVAL 'foo' cases.
 * It's otherwise equivalent to pg_tzset().
 *
 * The GMT offset is specified in seconds, positive values meaning west of
 * Greenwich (ie, POSIX not ISO sign convention).  However, we use ISO
 * sign convention in the displayable abbreviation for the zone.
 *
 * Caution: this can fail (return NULL) if the specified offset is outside
 * the range allowed by the zic library.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_tzset_offset(gmtoffset: c_long) -> *mut pg_sys::pg_tz {
    /* -LONG_MIN wraps, as the C's long arithmetic does under -fwrapv */
    let mut absoffset: c_long = if gmtoffset < 0 {
        gmtoffset.wrapping_neg()
    } else {
        gmtoffset
    };
    let mut offsetstr: [c_char; 64] = [0; 64];
    let mut tzname: [c_char; 128] = [0; 128];

    /* long division and remainder by positive constants cannot overflow */
    snprintf!(
        offsetstr.as_mut_ptr(),
        size_of::<[c_char; 64]>(),
        "%02ld",
        absoffset / SECS_PER_HOUR as c_long
    );
    absoffset %= SECS_PER_HOUR as c_long;
    if absoffset != 0 {
        /* strlen(offsetstr) < sizeof(offsetstr): snprintf terminates within it */
        snprintf!(
            offsetstr.as_mut_ptr().add(strlen(offsetstr.as_ptr())),
            size_of::<[c_char; 64]>() - strlen(offsetstr.as_ptr()),
            ":%02ld",
            absoffset / SECS_PER_MINUTE as c_long
        );
        absoffset %= SECS_PER_MINUTE as c_long;
        if absoffset != 0 {
            snprintf!(
                offsetstr.as_mut_ptr().add(strlen(offsetstr.as_ptr())),
                size_of::<[c_char; 64]>() - strlen(offsetstr.as_ptr()),
                ":%02ld",
                absoffset
            );
        }
    }
    if gmtoffset > 0 {
        snprintf!(
            tzname.as_mut_ptr(),
            size_of::<[c_char; 128]>(),
            "<-%s>+%s",
            offsetstr.as_ptr(),
            offsetstr.as_ptr()
        );
    } else {
        snprintf!(
            tzname.as_mut_ptr(),
            size_of::<[c_char; 128]>(),
            "<+%s>-%s",
            offsetstr.as_ptr(),
            offsetstr.as_ptr()
        );
    }

    pg_tzset(tzname.as_ptr())
}

/*
 * Initialize timezone library
 *
 * This is called before GUC variable initialization begins.  Its purpose
 * is to ensure that log_timezone has a valid value before any logging GUC
 * variables could become set to values that require elog.c to provide
 * timestamps (e.g., log_line_prefix).  We may as well initialize
 * session_timezone to something valid, too.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_timezone_initialize() {
    /*
     * We may not yet know where PGSHAREDIR is (in particular this is true in
     * an EXEC_BACKEND subprocess).  So use "GMT", which pg_tzset forces to be
     * interpreted without reference to the filesystem.  This corresponds to
     * the bootstrap default for these variables in guc_parameters.dat,
     * although in principle it could be different.
     */
    session_timezone = pg_tzset(c"GMT".as_ptr());
    log_timezone = session_timezone;
}

/*
 * Functions to enumerate available timezones
 *
 * Note that pg_tzenumerate_next() will return a pointer into the pg_tzenum
 * structure, so the data is only valid up to the next call.
 *
 * All data is allocated using palloc in the current context.
 */
const MAX_TZDIR_DEPTH: c_int = 10;

#[repr(C)]
struct pg_tzenum {
    baselen: c_int,
    depth: c_int,
    dirdesc: [*mut DIR; MAX_TZDIR_DEPTH as usize],
    dirname: [*mut c_char; MAX_TZDIR_DEPTH as usize],
    tz: pg_tz,
}

/*
 * layout of the C's struct (64-bit), from a C program built against pgtz.h
 * (on macOS arm64 sizeof 23864); the size relative to pg_tz, as above
 */
const _: () = assert!(
    size_of::<pg_tzenum>() == 168 + size_of::<pg_tz>()
        && offset_of!(pg_tzenum, depth) == 4
        && offset_of!(pg_tzenum, dirdesc) == 8
        && offset_of!(pg_tzenum, dirname) == 88
        && offset_of!(pg_tzenum, tz) == 168
);

/* typedef pg_tzenum is declared in pgtime.h */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_tzenumerate_start() -> *mut pg_sys::pg_tzenum {
    pg_func!(pg_tzenumerate_start);
    let ret: *mut pg_tzenum = palloc0_object::<pg_tzenum>();
    let startdir: *mut c_char = pstrdup(pg_TZDIR());

    /* below MAXPGPATH: pg_TZDIR()'s buffer is MAXPGPATH long */
    (*ret).baselen = (strlen(startdir) + 1) as c_int;
    (*ret).depth = 0;
    (*ret).dirname[0] = startdir;
    (*ret).dirdesc[0] = AllocateDir(startdir);
    if (*ret).dirdesc[0].is_null() {
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!("could not open directory \"%s\": %m", startdir)
        );
    }
    ret as *mut pg_sys::pg_tzenum
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_tzenumerate_end(dir: *mut pg_sys::pg_tzenum) {
    let dir: *mut pg_tzenum = dir as *mut pg_tzenum;

    /* depth is 0 .. MAX_TZDIR_DEPTH - 1 inside the loop */
    while (*dir).depth >= 0 {
        FreeDir((*dir).dirdesc[(*dir).depth as usize]);
        pfree((*dir).dirname[(*dir).depth as usize] as *mut c_void);
        (*dir).depth -= 1;
    }
    pfree(dir as *mut c_void);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_tzenumerate_next(dir: *mut pg_sys::pg_tzenum) -> *mut pg_sys::pg_tz {
    pg_func!(pg_tzenumerate_next);
    let dir: *mut pg_tzenum = dir as *mut pg_tzenum;

    /*
     * depth is 0 .. MAX_TZDIR_DEPTH - 1 inside the loop: the descent below
     * raises an error before it would pass that
     */
    while (*dir).depth >= 0 {
        let direntry: *mut dirent;
        let mut fullname: [c_char; MAXPGPATH as usize * 2] = [0; MAXPGPATH as usize * 2];

        direntry = ReadDir(
            (*dir).dirdesc[(*dir).depth as usize],
            (*dir).dirname[(*dir).depth as usize],
        );

        if direntry.is_null() {
            /* End of this directory */
            FreeDir((*dir).dirdesc[(*dir).depth as usize]);
            pfree((*dir).dirname[(*dir).depth as usize] as *mut c_void);
            (*dir).depth -= 1;
            continue;
        }

        if (*direntry).d_name[0] == b'.' as c_char {
            continue;
        }

        snprintf!(
            fullname.as_mut_ptr(),
            size_of::<[c_char; MAXPGPATH as usize * 2]>(),
            "%s/%s",
            (*dir).dirname[(*dir).depth as usize],
            (*direntry).d_name.as_ptr()
        );

        if get_dirent_type(fullname.as_ptr(), direntry, true, ERROR) == PGFILETYPE_DIR {
            /* Step into the subdirectory */
            if (*dir).depth >= MAX_TZDIR_DEPTH - 1 {
                ereport!(ERROR, errmsg_internal!("timezone directory stack overflow"));
            }
            (*dir).depth += 1;
            (*dir).dirname[(*dir).depth as usize] = pstrdup(fullname.as_ptr());
            (*dir).dirdesc[(*dir).depth as usize] = AllocateDir(fullname.as_ptr());
            if (*dir).dirdesc[(*dir).depth as usize].is_null() {
                ereport!(
                    ERROR,
                    errcode_for_file_access(),
                    errmsg!("could not open directory \"%s\": %m", fullname.as_ptr())
                );
            }

            /* Start over reading in the new directory */
            continue;
        }

        /*
         * Load this timezone using tzload() not pg_tzset(), so we don't fill
         * the cache.  Also, don't ask for the canonical spelling: we already
         * know it, and pg_open_tzfile's way of finding it out is pretty
         * inefficient.
         */
        if tzload(
            fullname.as_ptr().offset((*dir).baselen as isize),
            null_mut(),
            &raw mut (*dir).tz.state,
            true,
        ) != 0
        {
            /* Zone could not be loaded, ignore it */
            continue;
        }

        if !pg_tz_acceptable((&raw mut (*dir).tz) as *mut pg_sys::pg_tz) {
            /* Ignore leap-second zones */
            continue;
        }

        /* OK, return the canonical zone name spelling. */
        strlcpy(
            (*dir).tz.TZname.as_mut_ptr(),
            fullname.as_ptr().offset((*dir).baselen as isize),
            size_of::<[c_char; (TZ_STRLEN_MAX + 1) as usize]>() as _,
        );

        /* Timezone loaded OK. */
        return (&raw mut (*dir).tz) as *mut pg_sys::pg_tz;
    }

    /* Nothing more found */
    null_mut()
}
