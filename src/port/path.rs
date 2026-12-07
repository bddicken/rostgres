/*-------------------------------------------------------------------------
 *
 * path.rs
 *	  portable path handling routines
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/port/path.rs
 *
 * Ported from path.c.  The C file stays in the tree for the frontend
 * programs that compile it (port/DECISIONS.md, 3); the server links
 * this port.
 *
 * Port notes.
 *
 * The installation directories of pg_config_paths.h (PGBINDIR, PGSHAREDIR
 * and the rest), a header Meson generates into the build directory, reach
 * Rust through the bindings (src/pg_sys/wrapper.h includes it).  The WIN32
 * code (skip_drive(), debackslash_path(), pg_sjis_mblen() and the arms
 * inside the functions) is under cfg(windows), the Cygwin arm of
 * get_progname() under cfg(any(__CYGWIN__, windows)); neither has ever been
 * compiled.  Lengths that the C converts between size_t and int are
 * converted at the same places, with the C's wraparound.
 *
 *-------------------------------------------------------------------------
 */

// FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).

use core::ffi::{c_char, c_int, c_void};

use pg_sys::libc::{abort, errno, memmove, stderr, strcmp, strlen, strncmp};
use pg_sys::*;

pg_check_decl!(has_drive_prefix(_));
pg_check_decl!(first_dir_separator(_));
pg_check_decl!(first_path_var_separator(_));
pg_check_decl!(last_dir_separator(_));
pg_check_decl!(make_native_path(_));
pg_check_decl!(cleanup_path(_));
pg_check_decl!(join_path_components(_, _, _));
pg_check_decl!(canonicalize_path(_));
pg_check_decl!(canonicalize_path_enc(_, _));
pg_check_decl!(path_contains_parent_reference(_));
pg_check_decl!(path_is_relative_and_below_cwd(_));
pg_check_decl!(path_is_safe_for_extraction(_));
pg_check_decl!(path_is_prefix_of_path(_, _));
pg_check_decl!(get_progname(_));
pg_check_decl!(make_absolute_path(_));
pg_check_decl!(get_share_path(_, _));
pg_check_decl!(get_etc_path(_, _));
pg_check_decl!(get_include_path(_, _));
pg_check_decl!(get_pkginclude_path(_, _));
pg_check_decl!(get_includeserver_path(_, _));
pg_check_decl!(get_lib_path(_, _));
pg_check_decl!(get_pkglib_path(_, _));
pg_check_decl!(get_locale_path(_, _));
pg_check_decl!(get_doc_path(_, _));
pg_check_decl!(get_html_path(_, _));
pg_check_decl!(get_man_path(_, _));
pg_check_decl!(get_home_path(_));
pg_check_decl!(get_parent_directory(_));

/* #ifndef WIN32: #define IS_PATH_VAR_SEP(ch) ((ch) == ':') */
#[cfg(not(windows))]
#[inline(always)]
fn IS_PATH_VAR_SEP(ch: c_char) -> bool {
    ch == b':' as c_char
}
/* #else: #define IS_PATH_VAR_SEP(ch) ((ch) == ';') */
#[cfg(windows)]
#[inline(always)]
fn IS_PATH_VAR_SEP(ch: c_char) -> bool {
    ch == b';' as c_char
}

/*
 * skip_drive
 *
 * On Windows, a path may begin with "C:" or "//network/".  Advance over
 * this and point to the effective start of the path.
 */
#[cfg(windows)]
unsafe fn skip_drive(mut path: *const c_char) -> *mut c_char {
    if IS_DIR_SEP(*path.offset(0)) != 0 && IS_DIR_SEP(*path.offset(1)) != 0 {
        path = path.add(2);
        while *path != 0 && IS_DIR_SEP(*path) == 0 {
            path = path.add(1);
        }
    } else if pg_sys::libc::isalpha(*path.offset(0) as u8 as c_int) != 0
        && *path.offset(1) == b':' as c_char
    {
        path = path.add(2);
    }
    path as *mut c_char
}

/* #else: #define skip_drive(path) (path) */
#[cfg(not(windows))]
#[inline(always)]
fn skip_drive<T>(path: T) -> T {
    path
}

/*
 *	has_drive_prefix
 *
 * Return true if the given pathname has a drive prefix.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn has_drive_prefix(path: *const c_char) -> bool {
    #[cfg(windows)]
    {
        skip_drive(path) as *const c_char != path
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        false
    }
}

/*
 *	first_dir_separator
 *
 * Find the location of the first directory separator, return
 * NULL if not found.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn first_dir_separator(filename: *const c_char) -> *mut c_char {
    let mut p: *const c_char;

    p = skip_drive(filename);
    while *p != 0 {
        if IS_DIR_SEP(*p) != 0 {
            return p as *mut c_char; /* unconstify(char *, p) */
        }
        p = p.add(1);
    }
    core::ptr::null_mut()
}

/*
 *	first_path_var_separator
 *
 * Find the location of the first path separator (i.e. ':' on
 * Unix, ';' on Windows), return NULL if not found.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn first_path_var_separator(pathlist: *const c_char) -> *mut c_char {
    let mut p: *const c_char;

    /* skip_drive is not needed */
    p = pathlist;
    while *p != 0 {
        if IS_PATH_VAR_SEP(*p) {
            return p as *mut c_char; /* unconstify(char *, p) */
        }
        p = p.add(1);
    }
    core::ptr::null_mut()
}

/*
 *	last_dir_separator
 *
 * Find the location of the last directory separator, return
 * NULL if not found.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn last_dir_separator(filename: *const c_char) -> *mut c_char {
    let mut p: *const c_char;
    let mut ret: *const c_char = core::ptr::null();

    p = skip_drive(filename);
    while *p != 0 {
        if IS_DIR_SEP(*p) != 0 {
            ret = p;
        }
        p = p.add(1);
    }
    ret as *mut c_char /* unconstify(char *, ret) */
}

/*
 * Convert '\' to '/' within the given path, assuming the path
 * is in the specified encoding.
 */
#[cfg(windows)]
unsafe fn debackslash_path(path: *mut c_char, encoding: c_int) {
    let mut p: *mut c_char;

    /*
     * Of the supported encodings, only Shift-JIS has multibyte characters
     * that can include a byte equal to '\' (0x5C).  So rather than implement
     * a fully encoding-aware conversion, we special-case SJIS.  (Invoking the
     * general encoding-aware logic in wchar.c is impractical here for
     * assorted reasons.)
     */
    if encoding == PG_SJIS as c_int {
        p = path;
        while *p != 0 {
            if *p == b'\\' as c_char {
                *p = b'/' as c_char;
            }
            p = p.offset(pg_sjis_mblen(p as *const u8) as isize);
        }
    } else {
        p = path;
        while *p != 0 {
            if *p == b'\\' as c_char {
                *p = b'/' as c_char;
            }
            p = p.add(1);
        }
    }
}

/*
 * SJIS character length
 *
 * This must match the behavior of
 *		pg_encoding_mblen_bounded(PG_SJIS, s)
 * In particular, unlike the version of pg_sjis_mblen in src/common/wchar.c,
 * do not allow caller to accidentally step past end-of-string.
 */
#[cfg(windows)]
unsafe fn pg_sjis_mblen(s: *const u8) -> c_int {
    let len: c_int;

    if *s >= 0xa1 && *s <= 0xdf {
        len = 1; /* 1 byte kana? */
    } else if IS_HIGHBIT_SET(*s as c_char) != 0 && *s.offset(1) != b'\0' {
        len = 2; /* kanji? */
    } else {
        len = 1; /* should be ASCII */
    }
    len
}

/*
 *	make_native_path - on WIN32, change '/' to '\' in the path
 *
 *	This reverses the '\'-to-'/' transformation of debackslash_path.
 *	We need not worry about encodings here, since '/' does not appear
 *	as a byte of a multibyte character in any supported encoding.
 *
 *	This is required because WIN32 COPY is an internal CMD.EXE
 *	command and doesn't process forward slashes in the same way
 *	as external commands.  Quoting the first argument to COPY
 *	does not convert forward to backward slashes, but COPY does
 *	properly process quoted forward slashes in the second argument.
 *
 *	COPY works with quoted forward slashes in the first argument
 *	only if the current directory is the same as the directory
 *	of the first argument.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn make_native_path(filename: *mut c_char) {
    #[cfg(windows)]
    {
        let mut p: *mut c_char;

        p = filename;
        while *p != 0 {
            if *p == b'/' as c_char {
                *p = b'\\' as c_char;
            }
            p = p.add(1);
        }
    }
    #[cfg(not(windows))]
    let _ = filename;
}

/*
 * This function cleans up the paths for use with either cmd.exe or Msys
 * on Windows. We need them to use filenames without spaces, for which a
 * short filename is the safest equivalent, eg:
 *		C:/Progra~1/
 *
 * Presently, this is only used on paths that we can assume are in a
 * server-safe encoding, so there's no need for an encoding-aware variant.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cleanup_path(path: *mut c_char) {
    #[cfg(windows)]
    {
        /*
         * GetShortPathName() will fail if the path does not exist, or short names
         * are disabled on this file system.  In both cases, we just return the
         * original path.  This is particularly useful for --sysconfdir, which
         * might not exist.
         */
        GetShortPathName(path, path, (MAXPGPATH - 1) as _);

        /* Replace '\' with '/' */
        /* All server-safe encodings are alike here, so just use PG_SQL_ASCII */
        debackslash_path(path, PG_SQL_ASCII as c_int);
    }
    #[cfg(not(windows))]
    let _ = path;
}

/*
 * join_path_components - join two path components, inserting a slash
 *
 * We omit the slash if either given component is empty.
 *
 * ret_path is the output area (must be of size MAXPGPATH)
 *
 * ret_path can be the same as head, but not the same as tail.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn join_path_components(
    ret_path: *mut c_char,
    head: *const c_char,
    tail: *const c_char,
) {
    if !core::ptr::eq(ret_path, head) {
        strlcpy(ret_path, head, MAXPGPATH as _);
    }

    /*
     * We used to try to simplify some cases involving "." and "..", but now
     * we just leave that to be done by canonicalize_path() later.
     */

    if *tail != 0 {
        /* only separate with slash if head wasn't empty */
        snprintf!(
            ret_path.add(strlen(ret_path)),
            (MAXPGPATH as usize).wrapping_sub(strlen(ret_path)),
            "%s%s",
            if *skip_drive(head) != b'\0' as c_char {
                c"/".as_ptr()
            } else {
                c"".as_ptr()
            },
            tail
        );
    }
}

/* State-machine states for canonicalize_path */
#[derive(Clone, Copy)]
#[allow(clippy::enum_variant_names)]
enum canonicalize_state {
    ABSOLUTE_PATH_INIT, /* Just past the leading '/' (and Windows
                         * drive name if any) of an absolute path */
    ABSOLUTE_WITH_N_DEPTH, /* We collected 'pathdepth' directories in an
                            * absolute path */
    RELATIVE_PATH_INIT, /* At start of a relative path */
    RELATIVE_WITH_N_DEPTH, /* We collected 'pathdepth' directories in a
                         * relative path */
    RELATIVE_WITH_PARENT_REF, /* Relative path containing only double-dots */
}
use canonicalize_state::*;

/*
 * canonicalize_path()
 *
 *	Clean up path by:
 *		o  make Win32 path use Unix slashes
 *		o  remove trailing quote on Win32
 *		o  remove trailing slash
 *		o  remove duplicate (adjacent) separators
 *		o  remove '.' (unless path reduces to only '.')
 *		o  process '..' ourselves, removing it if possible
 *	Modifies path in-place.
 *
 * This comes in two variants: encoding-aware and not.  The non-aware version
 * is only safe to use on strings that are in a server-safe encoding.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn canonicalize_path(path: *mut c_char) {
    /* All server-safe encodings are alike here, so just use PG_SQL_ASCII */
    canonicalize_path_enc(path, PG_SQL_ASCII as c_int);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn canonicalize_path_enc(path: *mut c_char, encoding: c_int) {
    let mut p: *mut c_char;
    let mut to_p: *mut c_char;
    let spath: *mut c_char;
    let mut parsed: *mut c_char;
    let mut unparse: *mut c_char;
    let mut was_sep: bool = false;
    let mut state: canonicalize_state;
    let mut pathdepth: c_int = 0; /* counts collected regular directory names */

    #[cfg(windows)]
    {
        /*
         * The Windows command processor will accept suitably quoted paths with
         * forward slashes, but barfs badly with mixed forward and back slashes.
         * Hence, start by converting all back slashes to forward slashes.
         */
        debackslash_path(path, encoding);

        /*
         * In Win32, if you do: prog.exe "a b" "\c\d\" the system will pass \c\d"
         * as argv[2], so trim off trailing quote.
         */
        p = path.add(strlen(path));
        if p > path && *p.sub(1) == b'"' as c_char {
            *p.sub(1) = b'/' as c_char;
        }
    }
    #[cfg(not(windows))]
    let _ = encoding;

    /*
     * Removing the trailing slash on a path means we never get ugly double
     * trailing slashes. Also, Win32 can't stat() a directory with a trailing
     * slash. Don't remove a leading slash, though.
     */
    trim_trailing_separator(path);

    /*
     * Remove duplicate adjacent separators
     */
    p = path;
    #[cfg(windows)]
    {
        /* Don't remove leading double-slash on Win32 */
        if *p != 0 {
            p = p.add(1);
        }
    }
    to_p = p;
    while *p != 0 {
        /* Handle many adjacent slashes, like "/a///b" */
        while *p == b'/' as c_char && was_sep {
            p = p.add(1);
        }
        if to_p != p {
            *to_p = *p;
        }
        was_sep = *p == b'/' as c_char;
        p = p.add(1);
        to_p = to_p.add(1);
    }
    *to_p = b'\0' as c_char;

    /*
     * Remove any uses of "." and process ".." ourselves
     *
     * Note that "/../.." should reduce to just "/", while "../.." has to be
     * kept as-is.  Also note that we want a Windows drive spec to be visible
     * to trim_directory(), but it's not part of the logic that's looking at
     * the name components; hence distinction between path and spath.
     *
     * This loop overwrites the path in-place.  This is safe since we'll never
     * make the path longer.  "unparse" points to where we are reading the
     * path, "parse" to where we are writing.
     */
    spath = skip_drive(path);
    if *spath == b'\0' as c_char {
        return; /* empty path is returned as-is */
    }

    if *spath == b'/' as c_char {
        state = ABSOLUTE_PATH_INIT;
        /* Skip the leading slash for absolute path */
        unparse = spath.add(1);
        parsed = unparse;
    } else {
        state = RELATIVE_PATH_INIT;
        unparse = spath;
        parsed = unparse;
    }

    while *unparse != b'\0' as c_char {
        let mut unparse_next: *mut c_char;
        let is_double_dot: bool;

        /* Split off this dir name, and set unparse_next to the next one */
        unparse_next = unparse;
        while *unparse_next != 0 && *unparse_next != b'/' as c_char {
            unparse_next = unparse_next.add(1);
        }
        if *unparse_next != b'\0' as c_char {
            *unparse_next = b'\0' as c_char;
            unparse_next = unparse_next.add(1);
        }

        /* Identify type of this dir name */
        if strcmp(unparse, c".".as_ptr()) == 0 {
            /* We can ignore "." components in all cases */
            unparse = unparse_next;
            continue;
        }

        if strcmp(unparse, c"..".as_ptr()) == 0 {
            is_double_dot = true;
        } else {
            /* adjacent separators were eliminated above */
            Assert!(*unparse != b'\0' as c_char);
            is_double_dot = false;
        }

        match state {
            ABSOLUTE_PATH_INIT => {
                /* We can ignore ".." immediately after / */
                if !is_double_dot {
                    /* Append first dir name (we already have leading slash) */
                    parsed = append_subdir_to_path(parsed, unparse);
                    state = ABSOLUTE_WITH_N_DEPTH;
                    pathdepth += 1;
                }
            }
            ABSOLUTE_WITH_N_DEPTH => {
                if is_double_dot {
                    /* Remove last parsed dir */
                    /* (trim_directory won't remove the leading slash) */
                    *parsed = b'\0' as c_char;
                    parsed = trim_directory(path);
                    pathdepth -= 1;
                    if pathdepth == 0 {
                        state = ABSOLUTE_PATH_INIT;
                    }
                } else {
                    /* Append normal dir */
                    *parsed = b'/' as c_char;
                    parsed = parsed.add(1);
                    parsed = append_subdir_to_path(parsed, unparse);
                    pathdepth += 1;
                }
            }
            RELATIVE_PATH_INIT => {
                if is_double_dot {
                    /* Append irreducible double-dot (..) */
                    parsed = append_subdir_to_path(parsed, unparse);
                    state = RELATIVE_WITH_PARENT_REF;
                } else {
                    /* Append normal dir */
                    parsed = append_subdir_to_path(parsed, unparse);
                    state = RELATIVE_WITH_N_DEPTH;
                    pathdepth += 1;
                }
            }
            RELATIVE_WITH_N_DEPTH => {
                if is_double_dot {
                    /* Remove last parsed dir */
                    *parsed = b'\0' as c_char;
                    parsed = trim_directory(path);
                    pathdepth -= 1;
                    if pathdepth == 0 {
                        /*
                         * If the output path is now empty, we're back to the
                         * INIT state.  However, we could have processed a
                         * path like "../dir/.." and now be down to "..", in
                         * which case enter the correct state for that.
                         */
                        if parsed == spath {
                            state = RELATIVE_PATH_INIT;
                        } else {
                            state = RELATIVE_WITH_PARENT_REF;
                        }
                    }
                } else {
                    /* Append normal dir */
                    *parsed = b'/' as c_char;
                    parsed = parsed.add(1);
                    parsed = append_subdir_to_path(parsed, unparse);
                    pathdepth += 1;
                }
            }
            RELATIVE_WITH_PARENT_REF => {
                if is_double_dot {
                    /* Append next irreducible double-dot (..) */
                    *parsed = b'/' as c_char;
                    parsed = parsed.add(1);
                    parsed = append_subdir_to_path(parsed, unparse);
                } else {
                    /* Append normal dir */
                    *parsed = b'/' as c_char;
                    parsed = parsed.add(1);
                    parsed = append_subdir_to_path(parsed, unparse);

                    /*
                     * We can now start counting normal dirs.  But if later
                     * double-dots make us remove this dir again, we'd better
                     * revert to RELATIVE_WITH_PARENT_REF not INIT state.
                     */
                    state = RELATIVE_WITH_N_DEPTH;
                    pathdepth = 1;
                }
            }
        }

        unparse = unparse_next;
    }

    /*
     * If our output path is empty at this point, insert ".".  We don't want
     * to do this any earlier because it'd result in an extra dot in corner
     * cases such as "../dir/..".  Since we rejected the wholly-empty-path
     * case above, there is certainly room.
     */
    if parsed == spath {
        *parsed = b'.' as c_char;
        parsed = parsed.add(1);
    }

    /* And finally, ensure the output path is nul-terminated. */
    *parsed = b'\0' as c_char;
}

/*
 * Detect whether a path contains any parent-directory references ("..")
 *
 * The input *must* have been put through canonicalize_path previously.
 */
#[unsafe(no_mangle)]
#[allow(clippy::needless_bool)] /* the C's if and return */
pub unsafe extern "C" fn path_contains_parent_reference(mut path: *const c_char) -> bool {
    /*
     * Once canonicalized, an absolute path cannot contain any ".." at all,
     * while a relative path could contain ".."(s) only at the start.  So it
     * is sufficient to check the start of the path, after skipping any
     * Windows drive/network specifier.
     */
    path = skip_drive(path); /* C: shouldn't affect our conclusion */

    if *path.offset(0) == b'.' as c_char
        && *path.offset(1) == b'.' as c_char
        && (*path.offset(2) == b'\0' as c_char || *path.offset(2) == b'/' as c_char)
    {
        return true;
    }

    false
}

/*
 * Detect whether a path is only in or below the current working directory.
 *
 * The input *must* have been put through canonicalize_path previously.
 *
 * An absolute path that matches the current working directory should
 * return false (we only want relative to the cwd).
 */
#[unsafe(no_mangle)]
#[allow(clippy::if_same_then_else)] /* the C's if/else chain */
pub unsafe extern "C" fn path_is_relative_and_below_cwd(path: *const c_char) -> bool {
    /* each arm of the C's if/else chain returns */
    if is_absolute_path(path) != 0 {
        return false;
    }
    /* don't allow anything above the cwd */
    else if path_contains_parent_reference(path) {
        return false;
    }
    #[cfg(windows)]
    {
        /*
         * On Win32, a drive letter _not_ followed by a slash, e.g. 'E:abc', is
         * relative to the cwd on that drive, or the drive's root directory if
         * that drive has no cwd.  Because the path itself cannot tell us which is
         * the case, we have to assume the worst, i.e. that it is not below the
         * cwd.  We could use GetFullPathName() to find the full path but that
         * could change if the current directory for the drive changes underneath
         * us, so we just disallow it.
         */
        if pg_sys::libc::isalpha(*path.offset(0) as u8 as c_int) != 0
            && *path.offset(1) == b':' as c_char
            && IS_DIR_SEP(*path.offset(2)) == 0
        {
            return false;
        }
    }
    true
}

/*
 * Detect whether a path is safe for use during archive extraction.
 *
 * This applies canonicalize_path(), then it checks that the path does
 * not contain any parent directory references.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn path_is_safe_for_extraction(path: *const c_char) -> bool {
    let mut buf: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize]; /* uninitialized in the C */

    strlcpy(
        buf.as_mut_ptr(),
        path,
        size_of::<[c_char; MAXPGPATH as usize]>() as _,
    );
    canonicalize_path(buf.as_mut_ptr());

    path_is_relative_and_below_cwd(buf.as_ptr())
}

/*
 * Detect whether path1 is a prefix of path2 (including equality).
 *
 * This is pretty trivial, but it seems better to export a function than
 * to export IS_DIR_SEP.
 */
#[unsafe(no_mangle)]
#[allow(clippy::needless_bool)] /* the C's if and return */
pub unsafe extern "C" fn path_is_prefix_of_path(
    path1: *const c_char,
    path2: *const c_char,
) -> bool {
    let path1_len: c_int = strlen(path1) as c_int;

    if strncmp(path1, path2, path1_len as usize) == 0
        && (IS_DIR_SEP(*path2.offset(path1_len as isize)) != 0
            || *path2.offset(path1_len as isize) == b'\0' as c_char)
    {
        return true;
    }
    false
}

/*
 * Extracts the actual name of the program as called -
 * stripped of .exe suffix if any
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_progname(argv0: *const c_char) -> *const c_char {
    let mut nodir_name: *const c_char;
    let progname_: *mut c_char; /* "progname" in the C: a let binding cannot shadow the static */

    nodir_name = last_dir_separator(argv0);
    if !nodir_name.is_null() {
        nodir_name = nodir_name.add(1);
    } else {
        nodir_name = skip_drive(argv0);
    }

    /*
     * Make a copy in case argv[0] is modified by ps_status. Leaks memory, but
     * called only once.
     */
    progname_ = strdup(nodir_name);
    if progname_.is_null() {
        /* fprintf is port.h's pg_fprintf */
        fprintf!(stderr, "%s: out of memory\n", nodir_name);
        abort(); /* This could exit the postmaster */
    }

    #[cfg(any(__CYGWIN__, windows))]
    {
        /* strip ".exe" suffix, regardless of case */
        if strlen(progname_) > size_of_val(EXE.to_bytes_with_nul()) - 1
            && pg_strcasecmp(
                progname_
                    .add(strlen(progname_))
                    .sub(size_of_val(EXE.to_bytes_with_nul()) - 1),
                EXE.as_ptr(),
            ) == 0
        {
            *progname_.add(strlen(progname_) - (size_of_val(EXE.to_bytes_with_nul()) - 1)) =
                b'\0' as c_char;
        }
    }

    progname_
}

/*
 * dir_strcmp: strcmp except any two DIR_SEP characters are considered equal,
 * and we honor filesystem case insensitivity if known
 */
unsafe fn dir_strcmp(mut s1: *const c_char, mut s2: *const c_char) -> c_int {
    while *s1 != 0 && *s2 != 0 {
        #[cfg(not(windows))]
        let differ: bool = *s1 != *s2;
        /* On windows, paths are case-insensitive */
        #[cfg(windows)]
        let differ: bool = pg_tolower(*s1 as u8) != pg_tolower(*s2 as u8);
        if differ && !(IS_DIR_SEP(*s1) != 0 && IS_DIR_SEP(*s2) != 0) {
            return *s1 as c_int - *s2 as c_int;
        }
        s1 = s1.add(1);
        s2 = s2.add(1);
    }
    if *s1 != 0 {
        return 1; /* s1 longer */
    }
    if *s2 != 0 {
        return -1; /* s2 longer */
    }
    0
}

/*
 * make_relative_path - make a path relative to the actual binary location
 *
 * This function exists to support relocation of installation trees.
 *
 *	ret_path is the output area (must be of size MAXPGPATH)
 *	target_path is the compiled-in path to the directory we want to find
 *	bin_path is the compiled-in path to the directory of executables
 *	my_exec_path is the actual location of my executable
 *
 * We determine the common prefix of target_path and bin_path, then compare
 * the remainder of bin_path to the last directory component(s) of
 * my_exec_path.  If they match, build the result as the part of my_exec_path
 * preceding the match, joined to the remainder of target_path.  If no match,
 * return target_path as-is.
 *
 * For example:
 *		target_path  = '/usr/local/share/postgresql'
 *		bin_path	 = '/usr/local/bin'
 *		my_exec_path = '/opt/pgsql/bin/postgres'
 * Given these inputs, the common prefix is '/usr/local/', the tail of
 * bin_path is 'bin' which does match the last directory component of
 * my_exec_path, so we would return '/opt/pgsql/share/postgresql'
 */
unsafe fn make_relative_path(
    ret_path: *mut c_char,
    target_path: *const c_char,
    bin_path: *const c_char,
    my_exec_path_: *const c_char, /* "my_exec_path" in the C: a parameter cannot shadow the static */
) {
    let mut prefix_len: c_int;
    let tail_start: c_int;
    let tail_len: c_int;
    let mut i: c_int;

    'no_match: {
        /*
         * Determine the common prefix --- note we require it to end on a
         * directory separator, consider eg '/usr/lib' and '/usr/libexec'.
         */
        prefix_len = 0;
        i = 0;
        while *target_path.offset(i as isize) != 0 && *bin_path.offset(i as isize) != 0 {
            if IS_DIR_SEP(*target_path.offset(i as isize)) != 0
                && IS_DIR_SEP(*bin_path.offset(i as isize)) != 0
            {
                prefix_len = i + 1;
            } else if *target_path.offset(i as isize) != *bin_path.offset(i as isize) {
                break;
            }
            i += 1;
        }
        if prefix_len == 0 {
            break 'no_match; /* no common prefix? */
        }
        /* size_t - int, computed in size_t and stored in an int */
        tail_len = strlen(bin_path).wrapping_sub(prefix_len as usize) as c_int;

        /*
         * Set up my_exec_path without the actual executable name, and
         * canonicalize to simplify comparison to bin_path.
         */
        strlcpy(ret_path, my_exec_path_, MAXPGPATH as _);
        trim_directory(ret_path); /* remove my executable name */
        canonicalize_path(ret_path);

        /*
         * Tail match?
         */
        tail_start = (strlen(ret_path) as c_int).wrapping_sub(tail_len);
        if tail_start > 0
            && IS_DIR_SEP(*ret_path.offset((tail_start - 1) as isize)) != 0
            && dir_strcmp(
                ret_path.offset(tail_start as isize),
                bin_path.offset(prefix_len as isize),
            ) == 0
        {
            *ret_path.offset(tail_start as isize) = b'\0' as c_char;
            trim_trailing_separator(ret_path);
            join_path_components(ret_path, ret_path, target_path.offset(prefix_len as isize));
            canonicalize_path(ret_path);
            return;
        }
    }

    /* no_match: */
    strlcpy(ret_path, target_path, MAXPGPATH as _);
    canonicalize_path(ret_path);
}

/*
 * make_absolute_path
 *
 * If the given pathname isn't already absolute, make it so, interpreting
 * it relative to the current working directory.
 *
 * Also canonicalizes the path.  The result is always a malloc'd copy.
 *
 * In backend, failure cases result in ereport(ERROR); in frontend,
 * we write a complaint on stderr and return NULL.
 *
 * Note: interpretation of relative-path arguments during postmaster startup
 * should happen before doing ChangeToDataDir(), else the user will probably
 * not like the results.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn make_absolute_path(path: *const c_char) -> *mut c_char {
    pg_func!(make_absolute_path);
    let new: *mut c_char;

    /* Returning null for null input is convenient for some callers */
    if path.is_null() {
        return core::ptr::null_mut();
    }

    if is_absolute_path(path) == 0 {
        let mut buf: *mut c_char;
        let mut buflen: usize;

        buflen = MAXPGPATH as usize;
        loop {
            buf = malloc(buflen as _) as *mut c_char;
            if buf.is_null() {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_OUT_OF_MEMORY),
                    errmsg!("out of memory")
                );
                // FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).
            }

            if !getcwd(buf, buflen).is_null() {
                break;
            } else if *errno() == ERANGE {
                free(buf as *mut c_void);
                buflen = buflen.wrapping_mul(2);
                continue;
            } else {
                let save_errno: c_int = *errno();

                free(buf as *mut c_void);
                *errno() = save_errno;
                elog!(ERROR, "could not get current working directory: %m");
                // FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).
            }
        }

        new = malloc((strlen(buf) + strlen(path) + 2) as _) as *mut c_char;
        if new.is_null() {
            free(buf as *mut c_void);
            ereport!(
                ERROR,
                errcode(ERRCODE_OUT_OF_MEMORY),
                errmsg!("out of memory")
            );
            // FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).
        }
        /* sprintf is port.h's pg_sprintf */
        sprintf!(new, "%s/%s", buf, path);
        free(buf as *mut c_void);
    } else {
        new = strdup(path);
        if new.is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_OUT_OF_MEMORY),
                errmsg!("out of memory")
            );
            // FRONTEND: not ported; the C file is kept for frontend programs (port/DECISIONS.md, 3).
        }
    }

    /* Make sure punctuation is canonical, too */
    canonicalize_path(new);

    new
}

/*
 *	get_share_path
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_share_path(
    my_exec_path_: *const c_char, /* "my_exec_path" in the C: a parameter cannot shadow the static */
    ret_path: *mut c_char,
) {
    make_relative_path(
        ret_path,
        PGSHAREDIR.as_ptr(),
        PGBINDIR.as_ptr(),
        my_exec_path_,
    );
}

/*
 *	get_etc_path
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_etc_path(
    my_exec_path_: *const c_char, /* "my_exec_path" in the C: a parameter cannot shadow the static */
    ret_path: *mut c_char,
) {
    make_relative_path(
        ret_path,
        SYSCONFDIR.as_ptr(),
        PGBINDIR.as_ptr(),
        my_exec_path_,
    );
}

/*
 *	get_include_path
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_include_path(
    my_exec_path_: *const c_char, /* "my_exec_path" in the C: a parameter cannot shadow the static */
    ret_path: *mut c_char,
) {
    make_relative_path(
        ret_path,
        INCLUDEDIR.as_ptr(),
        PGBINDIR.as_ptr(),
        my_exec_path_,
    );
}

/*
 *	get_pkginclude_path
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_pkginclude_path(
    my_exec_path_: *const c_char, /* "my_exec_path" in the C: a parameter cannot shadow the static */
    ret_path: *mut c_char,
) {
    make_relative_path(
        ret_path,
        PKGINCLUDEDIR.as_ptr(),
        PGBINDIR.as_ptr(),
        my_exec_path_,
    );
}

/*
 *	get_includeserver_path
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_includeserver_path(
    my_exec_path_: *const c_char, /* "my_exec_path" in the C: a parameter cannot shadow the static */
    ret_path: *mut c_char,
) {
    make_relative_path(
        ret_path,
        INCLUDEDIRSERVER.as_ptr(),
        PGBINDIR.as_ptr(),
        my_exec_path_,
    );
}

/*
 *	get_lib_path
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_lib_path(
    my_exec_path_: *const c_char, /* "my_exec_path" in the C: a parameter cannot shadow the static */
    ret_path: *mut c_char,
) {
    make_relative_path(ret_path, LIBDIR.as_ptr(), PGBINDIR.as_ptr(), my_exec_path_);
}

/*
 *	get_pkglib_path
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_pkglib_path(
    my_exec_path_: *const c_char, /* "my_exec_path" in the C: a parameter cannot shadow the static */
    ret_path: *mut c_char,
) {
    make_relative_path(
        ret_path,
        PKGLIBDIR.as_ptr(),
        PGBINDIR.as_ptr(),
        my_exec_path_,
    );
}

/*
 *	get_locale_path
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_locale_path(
    my_exec_path_: *const c_char, /* "my_exec_path" in the C: a parameter cannot shadow the static */
    ret_path: *mut c_char,
) {
    make_relative_path(
        ret_path,
        LOCALEDIR.as_ptr(),
        PGBINDIR.as_ptr(),
        my_exec_path_,
    );
}

/*
 *	get_doc_path
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_doc_path(
    my_exec_path_: *const c_char, /* "my_exec_path" in the C: a parameter cannot shadow the static */
    ret_path: *mut c_char,
) {
    make_relative_path(ret_path, DOCDIR.as_ptr(), PGBINDIR.as_ptr(), my_exec_path_);
}

/*
 *	get_html_path
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_html_path(
    my_exec_path_: *const c_char, /* "my_exec_path" in the C: a parameter cannot shadow the static */
    ret_path: *mut c_char,
) {
    make_relative_path(ret_path, HTMLDIR.as_ptr(), PGBINDIR.as_ptr(), my_exec_path_);
}

/*
 *	get_man_path
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_man_path(
    my_exec_path_: *const c_char, /* "my_exec_path" in the C: a parameter cannot shadow the static */
    ret_path: *mut c_char,
) {
    make_relative_path(ret_path, MANDIR.as_ptr(), PGBINDIR.as_ptr(), my_exec_path_);
}

/*
 *	get_home_path
 *
 * On Unix, this actually returns the user's home directory.  On Windows
 * it returns the PostgreSQL-specific application data folder.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_home_path(ret_path: *mut c_char) -> bool {
    #[cfg(not(windows))]
    {
        /*
         * We first consult $HOME.  If that's unset, try to get the info from
         * <pwd.h>.
         */
        let home: *const c_char;

        home = getenv(c"HOME".as_ptr());
        if !home.is_null() && *home.offset(0) != 0 {
            strlcpy(ret_path, home, MAXPGPATH as _);
            true
        } else {
            let mut pwbuf: core::mem::MaybeUninit<passwd> = core::mem::MaybeUninit::uninit();
            let mut pw: *mut passwd = core::ptr::null_mut(); /* uninitialized in the C */
            let mut buf: [c_char; 1024] = [0; 1024]; /* uninitialized in the C */
            let rc: c_int;

            rc = getpwuid_r(
                geteuid(),
                pwbuf.as_mut_ptr(),
                buf.as_mut_ptr(),
                size_of::<[c_char; 1024]>(),
                &raw mut pw,
            );
            if rc != 0 || pw.is_null() {
                return false;
            }
            strlcpy(ret_path, (*pw).pw_dir, MAXPGPATH as _);
            true
        }
    }
    #[cfg(windows)]
    {
        let tmppath: *mut c_char;

        /*
         * Note: We use getenv() here because the more modern SHGetFolderPath()
         * would force the backend to link with shell32.lib, which eats valuable
         * desktop heap.  XXX This function is used only in psql, which already
         * brings in shell32 via libpq.  Moving this function to its own file
         * would keep it out of the backend, freeing it from this concern.
         */
        tmppath = getenv(c"APPDATA".as_ptr());
        if tmppath.is_null() {
            return false;
        }
        snprintf!(ret_path, MAXPGPATH as usize, "%s/postgresql", tmppath);
        true
    }
}

/*
 * get_parent_directory
 *
 * Modify the given string in-place to name the parent directory of the
 * named file.
 *
 * If the input is just a file name with no directory part, the result is
 * an empty string, not ".".  This is appropriate when the next step is
 * join_path_components(), but might need special handling otherwise.
 *
 * Caution: this will not produce desirable results if the string ends
 * with "..".  For most callers this is not a problem since the string
 * is already known to name a regular file.  If in doubt, apply
 * canonicalize_path() first.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_parent_directory(path: *mut c_char) {
    trim_directory(path);
}

/*
 *	trim_directory
 *
 *	Trim trailing directory from path, that is, remove any trailing slashes,
 *	the last pathname component, and the slash just ahead of it --- but never
 *	remove a leading slash.
 *
 * For the convenience of canonicalize_path, the path's new end location
 * is returned.
 */
unsafe fn trim_directory(mut path: *mut c_char) -> *mut c_char {
    let mut p: *mut c_char;

    path = skip_drive(path);

    if *path.offset(0) == b'\0' as c_char {
        return path;
    }

    /* back up over trailing slash(es) */
    p = path.add(strlen(path)).sub(1);
    while IS_DIR_SEP(*p) != 0 && p > path {
        p = p.sub(1);
    }
    /* back up over directory name */
    while IS_DIR_SEP(*p) == 0 && p > path {
        p = p.sub(1);
    }
    /* if multiple slashes before directory name, remove 'em all */
    while p > path && IS_DIR_SEP(*p.sub(1)) != 0 {
        p = p.sub(1);
    }
    /* don't erase a leading slash */
    if p == path && IS_DIR_SEP(*p) != 0 {
        p = p.add(1);
    }
    *p = b'\0' as c_char;
    p
}

/*
 *	trim_trailing_separator
 *
 * trim off trailing slashes, but not a leading slash
 */
unsafe fn trim_trailing_separator(mut path: *mut c_char) {
    let mut p: *mut c_char;

    path = skip_drive(path);
    p = path.add(strlen(path));
    if p > path {
        p = p.sub(1);
        while p > path && IS_DIR_SEP(*p) != 0 {
            *p = b'\0' as c_char;
            p = p.sub(1);
        }
    }
}

/*
 *	append_subdir_to_path
 *
 * Append the currently-considered subdirectory name to the output
 * path in canonicalize_path.  Return the new end location of the
 * output path.
 *
 * Since canonicalize_path updates the path in-place, we must use
 * memmove not memcpy, and we don't yet terminate the path with '\0'.
 */
unsafe fn append_subdir_to_path(path: *mut c_char, subdir: *mut c_char) -> *mut c_char {
    let len: usize = strlen(subdir);

    /* No need to copy data if path and subdir are the same. */
    if path != subdir {
        memmove(path as *mut c_void, subdir as *const c_void, len);
    }

    path.add(len)
}
