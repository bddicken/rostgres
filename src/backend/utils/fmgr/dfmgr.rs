/*-------------------------------------------------------------------------
 *
 * dfmgr.rs
 *	  Dynamic function manager code.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/utils/fmgr/dfmgr.rs
 *
 * Ported from dfmgr.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_void};
use core::mem::{MaybeUninit, offset_of, size_of, transmute};
use core::ptr::null_mut;

use pg_sys::libc::{memcmp, strcmp, strcpy, strlen, strncmp};
use pg_sys::*;

pg_check_decl!(load_external_function(_, _, _, _));
pg_check_decl!(load_file(_, _));
pg_check_decl!(lookup_external_function(_, _));
pg_check_decl!(get_first_loaded_module());
pg_check_decl!(get_next_loaded_module(_));
pg_check_decl!(get_loaded_module_details(_, _, _, _));
pg_check_decl!(substitute_path_macro(_, _, _));
pg_check_decl!(find_in_path(_, _, _, _, _));
pg_check_decl!(find_rendezvous_variable(_));
pg_check_decl!(EstimateLibraryStateSpace());
pg_check_decl!(SerializeLibraryState(_, _));
pg_check_decl!(RestoreLibraryState(_));

/* signature for PostgreSQL-specific library init function */
#[allow(non_camel_case_types)]
type PG_init_t = Option<unsafe extern "C" fn()>;

/* hashtable entry for rendezvous variables */
#[repr(C)]
struct rendezvousHashEntry {
    varName: [c_char; NAMEDATALEN as usize], /* hash key (must be first) */
    varValue: *mut c_void,
}

/*
 * List of dynamically loaded files (kept in malloc'd memory).
 *
 * Note: "typedef struct DynamicFileList DynamicFileList" appears in fmgr.h.
 *
 * fmgr.h declares the struct without defining it, so the bindings have it as
 * an opaque type; this definition shadows that one in this file, and the
 * exported functions convert the pointer on the way in and out.
 */
#[repr(C)]
struct DynamicFileList {
    next: *mut DynamicFileList, /* List link */
    device: dev_t,              /* Device file is on */
    #[cfg(not(windows))]
    /* ensures we never again depend on this under win32 */
    inode: ino_t, /* Inode number of file */
    handle: *mut c_void,        /* a handle for pg_dl* functions */
    magic: *const Pg_magic_struct, /* Location of module's magic block */
    filename: [c_char; 0],      /* Full pathname of file */
}

static mut file_list: *mut DynamicFileList = null_mut();
static mut file_tail: *mut DynamicFileList = null_mut();

/* stat() call under Win32 returns an st_ino field, but it has no meaning */
#[cfg(not(windows))]
#[inline(always)]
unsafe fn SAME_INODE(A: *const stat, B: *const DynamicFileList) -> bool {
    (*A).st_ino == (*B).inode && (*A).st_dev == (*B).device
}
#[cfg(windows)]
#[inline(always)]
unsafe fn SAME_INODE(_A: *const stat, _B: *const DynamicFileList) -> bool {
    false
}

#[unsafe(no_mangle)]
pub static mut Dynamic_library_path: *mut c_char = null_mut();

/* Dynamic_library_path has the type fmgr.h declares for it */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut *mut c_char; 2] = [
            &raw mut pg_sys::Dynamic_library_path,
            &raw mut Dynamic_library_path,
        ];
    }
};

/* ABI values that module needs to match to be accepted */
static magic_data: Pg_abi_values = PG_MODULE_ABI_DATA;

/* pkglib_path is "extern char pkglib_path[]": the array, as a char * */
#[inline(always)]
unsafe fn pkglib_path_ptr() -> *const c_char {
    (&raw const pkglib_path).cast::<c_char>()
}

/*
 * Load the specified dynamic-link library file, and look for a function
 * named funcname in it.
 *
 * If the function is not found, we raise an error if signalNotFound is true,
 * else return NULL.  Note that errors in loading the library
 * will provoke ereport() regardless of signalNotFound.
 *
 * If filehandle is not NULL, then *filehandle will be set to a handle
 * identifying the library file.  The filehandle can be used with
 * lookup_external_function to lookup additional functions in the same file
 * at less cost than repeating load_external_function.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn load_external_function(
    mut filename: *const c_char,
    funcname: *const c_char,
    signalNotFound: bool,
    filehandle: *mut *mut c_void,
) -> *mut c_void {
    pg_func!(load_external_function);
    let fullname: *mut c_char;
    let lib_handle: *mut c_void;
    let retval: *mut c_void;

    /*
     * For extensions with hardcoded '$libdir/' library names, we strip the
     * prefix to allow the library search path to be used. This is done only
     * for simple names (e.g., "$libdir/foo"), not for nested paths (e.g.,
     * "$libdir/foo/bar").
     *
     * For nested paths, 'expand_dynamic_library_name' directly expands the
     * '$libdir' macro, so we leave them untouched.
     */
    if strncmp(filename, c"$libdir/".as_ptr(), 8) == 0 {
        if first_dir_separator(filename.add(8)).is_null() {
            filename = filename.add(8);
        }
    }

    /* Expand the possibly-abbreviated filename to an exact path name */
    fullname = expand_dynamic_library_name(filename);

    /* Load the shared library, unless we already did */
    lib_handle = internal_load_library(fullname);

    /* Return handle if caller wants it */
    if !filehandle.is_null() {
        *filehandle = lib_handle;
    }

    /* Look up the function within the library. */
    retval = dlsym(lib_handle, funcname);

    if retval.is_null() && signalNotFound {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_FUNCTION),
            errmsg!(
                "could not find function \"%s\" in file \"%s\"",
                funcname,
                fullname
            )
        );
    }

    pfree(fullname.cast());
    retval
}

/*
 * This function loads a shlib file without looking up any particular
 * function in it.  If the same shlib has previously been loaded,
 * we do not load it again.
 *
 * When 'restricted' is true, only libraries in the presumed-secure
 * directory $libdir/plugins may be referenced.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn load_file(filename: *const c_char, restricted: bool) {
    let fullname: *mut c_char;

    /* Apply security restriction if requested */
    if restricted {
        check_restricted_library_name(filename);
    }

    /* Expand the possibly-abbreviated filename to an exact path name */
    fullname = expand_dynamic_library_name(filename);

    /* Load the shared library, unless we already did */
    let _ = internal_load_library(fullname);

    pfree(fullname.cast());
}

/*
 * Lookup a function whose library file is already loaded.
 * Return NULL if not found.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn lookup_external_function(
    filehandle: *mut c_void,
    funcname: *const c_char,
) -> *mut c_void {
    dlsym(filehandle, funcname)
}

/*
 * Load the specified dynamic-link library file, unless it already is
 * loaded.  Return the pg_dl* handle for the file.
 *
 * Note: libname is expected to be an exact name for the library file.
 *
 * NB: There is presently no way to unload a dynamically loaded file.  We might
 * add one someday if we can convince ourselves we have safe protocols for un-
 * hooking from hook function pointers, releasing custom GUC variables, and
 * perhaps other things that are definitely unsafe currently.
 */
unsafe fn internal_load_library(libname: *const c_char) -> *mut c_void {
    pg_func!(internal_load_library);
    let mut file_scanner: *mut DynamicFileList;
    let magic_func: PGModuleMagicFunction;
    let load_error: *mut c_char;
    let mut stat_buf: MaybeUninit<stat> = MaybeUninit::uninit();
    let PG_init: PG_init_t;

    /*
     * Scan the list of loaded FILES to see if the file has been loaded.
     */
    file_scanner = file_list;
    while !file_scanner.is_null()
        && strcmp(
            libname,
            (&raw const (*file_scanner).filename).cast::<c_char>(),
        ) != 0
    {
        file_scanner = (*file_scanner).next;
    }

    if file_scanner.is_null() {
        /*
         * Check for same files - different paths (ie, symlink or link)
         */
        if stat(libname, stat_buf.as_mut_ptr()) == -1 {
            ereport!(
                ERROR,
                errcode_for_file_access(),
                errmsg!("could not access file \"%s\": %m", libname)
            );
        }

        file_scanner = file_list;
        while !file_scanner.is_null() && !SAME_INODE(stat_buf.as_ptr(), file_scanner) {
            file_scanner = (*file_scanner).next;
        }
    }

    if file_scanner.is_null() {
        /*
         * File not loaded yet.
         */
        file_scanner = malloc(
            offset_of!(DynamicFileList, filename)
                .wrapping_add(strlen(libname))
                .wrapping_add(1) as _,
        )
        .cast::<DynamicFileList>();
        if file_scanner.is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_OUT_OF_MEMORY),
                errmsg!("out of memory")
            );
        }

        MemSet(file_scanner, 0, offset_of!(DynamicFileList, filename));
        strcpy(
            (&raw mut (*file_scanner).filename).cast::<c_char>(),
            libname,
        );
        (*file_scanner).device = (*stat_buf.as_ptr()).st_dev;
        #[cfg(not(windows))]
        {
            (*file_scanner).inode = (*stat_buf.as_ptr()).st_ino;
        }
        (*file_scanner).next = null_mut();

        (*file_scanner).handle = dlopen(
            (&raw const (*file_scanner).filename).cast::<c_char>(),
            RTLD_NOW | RTLD_GLOBAL,
        );
        if (*file_scanner).handle.is_null() {
            load_error = dlerror();
            free(file_scanner.cast());
            /* errcode_for_file_access might not be appropriate here? */
            ereport!(
                ERROR,
                errcode_for_file_access(),
                errmsg!("could not load library \"%s\": %s", libname, load_error)
            );
        }

        /* Check the magic function to determine compatibility */
        magic_func = transmute::<*mut c_void, PGModuleMagicFunction>(dlsym(
            (*file_scanner).handle,
            PG_MAGIC_FUNCTION_NAME_STRING.as_ptr(),
        ));
        if magic_func.is_some() {
            let magic_data_ptr: *const Pg_magic_struct = magic_func.unwrap_unchecked()();

            /* Check ABI compatibility fields */
            if (*magic_data_ptr).len as usize != size_of::<Pg_magic_struct>()
                || memcmp(
                    (&raw const (*magic_data_ptr).abi_fields).cast(),
                    (&raw const magic_data).cast(),
                    size_of::<Pg_abi_values>(),
                ) != 0
            {
                /* copy data block before unlinking library */
                let module_magic_data: Pg_magic_struct = *magic_data_ptr;

                /* try to close library */
                dlclose((*file_scanner).handle);
                free(file_scanner.cast());

                /* issue suitable complaint */
                incompatible_module_error(libname, &raw const module_magic_data.abi_fields);
            }

            /* Remember the magic block's location for future use */
            (*file_scanner).magic = magic_data_ptr;
        } else {
            /* try to close library */
            dlclose((*file_scanner).handle);
            free(file_scanner.cast());
            /* complain */
            ereport!(
                ERROR,
                errmsg!("incompatible library \"%s\": missing magic block", libname),
                errhint!("Extension libraries are required to use the PG_MODULE_MAGIC macro.")
            );
        }

        /*
         * If the library has a _PG_init() function, call it.
         */
        PG_init = transmute::<*mut c_void, PG_init_t>(dlsym(
            (*file_scanner).handle,
            c"_PG_init".as_ptr(),
        ));
        if PG_init.is_some() {
            PG_init.unwrap_unchecked()();
        }

        /* OK to link it into list */
        if file_list.is_null() {
            file_list = file_scanner;
        } else {
            (*file_tail).next = file_scanner;
        }
        file_tail = file_scanner;
    }

    (*file_scanner).handle
}

/*
 * Report a suitable error for an incompatible magic block.
 */
unsafe fn incompatible_module_error(
    libname: *const c_char,
    module_magic_data: *const Pg_abi_values,
) -> ! {
    pg_func!(incompatible_module_error);
    let mut details: MaybeUninit<StringInfoData> = MaybeUninit::uninit();

    /*
     * If the version doesn't match, just report that, because the rest of the
     * block might not even have the fields we expect.
     */
    if magic_data.version != (*module_magic_data).version {
        let mut library_version: [c_char; 32] = [0; 32];

        if (*module_magic_data).version >= 1000 {
            snprintf!(
                library_version.as_mut_ptr(),
                size_of::<[c_char; 32]>(),
                "%d",
                (*module_magic_data).version / 100
            );
        } else {
            snprintf!(
                library_version.as_mut_ptr(),
                size_of::<[c_char; 32]>(),
                "%d.%d",
                (*module_magic_data).version / 100,
                (*module_magic_data).version % 100
            );
        }
        ereport!(
            ERROR,
            errmsg!("incompatible library \"%s\": version mismatch", libname),
            errdetail!(
                "Server is version %d, library is version %s.",
                magic_data.version / 100,
                library_version.as_ptr()
            )
        );
    }

    /*
     * Similarly, if the ABI extra field doesn't match, error out.  Other
     * fields below might also mismatch, but that isn't useful information if
     * you're using the wrong product altogether.
     */
    if strcmp(
        (&raw const (*module_magic_data).abi_extra).cast::<c_char>(),
        (&raw const magic_data.abi_extra).cast::<c_char>(),
    ) != 0
    {
        ereport!(
            ERROR,
            errmsg!("incompatible library \"%s\": ABI mismatch", libname),
            errdetail!(
                "Server has ABI \"%s\", library has \"%s\".",
                (&raw const magic_data.abi_extra).cast::<c_char>(),
                (&raw const (*module_magic_data).abi_extra).cast::<c_char>()
            )
        );
    }

    /*
     * Otherwise, spell out which fields don't agree.
     *
     * XXX this code has to be adjusted any time the set of fields in a magic
     * block change!
     */
    initStringInfo(details.as_mut_ptr());

    /*
     * The format of each appendStringInfo() below is translated, _() (written
     * gettext(), see c.rs), so it is not a literal the format checker can
     * see.  Each call is the plain variadic function, its arguments checked
     * by hand against its format: "%s = %d, library has %d" takes a char *
     * and two ints, "%s = %s, library has %s" three char *.
     */
    if (*module_magic_data).funcmaxargs != magic_data.funcmaxargs {
        if (*details.as_ptr()).len != 0 {
            appendStringInfoChar(details.as_mut_ptr(), b'\n' as c_char);
        }
        appendStringInfo(
            details.as_mut_ptr(),
            /* translator: %s is a variable name and %d its values */
            gettext(SERVER_HAS_INT.as_ptr()),
            c"FUNC_MAX_ARGS".as_ptr(),
            magic_data.funcmaxargs,
            (*module_magic_data).funcmaxargs,
        );
    }
    if (*module_magic_data).indexmaxkeys != magic_data.indexmaxkeys {
        if (*details.as_ptr()).len != 0 {
            appendStringInfoChar(details.as_mut_ptr(), b'\n' as c_char);
        }
        appendStringInfo(
            details.as_mut_ptr(),
            /* translator: %s is a variable name and %d its values */
            gettext(SERVER_HAS_INT.as_ptr()),
            c"INDEX_MAX_KEYS".as_ptr(),
            magic_data.indexmaxkeys,
            (*module_magic_data).indexmaxkeys,
        );
    }
    if (*module_magic_data).namedatalen != magic_data.namedatalen {
        if (*details.as_ptr()).len != 0 {
            appendStringInfoChar(details.as_mut_ptr(), b'\n' as c_char);
        }
        appendStringInfo(
            details.as_mut_ptr(),
            /* translator: %s is a variable name and %d its values */
            gettext(SERVER_HAS_INT.as_ptr()),
            c"NAMEDATALEN".as_ptr(),
            magic_data.namedatalen,
            (*module_magic_data).namedatalen,
        );
    }
    if (*module_magic_data).float8byval != magic_data.float8byval {
        if (*details.as_ptr()).len != 0 {
            appendStringInfoChar(details.as_mut_ptr(), b'\n' as c_char);
        }
        appendStringInfo(
            details.as_mut_ptr(),
            /* translator: %s is a variable name and %d its values */
            gettext(SERVER_HAS_STR.as_ptr()),
            c"FLOAT8PASSBYVAL".as_ptr(),
            if magic_data.float8byval != 0 {
                c"true".as_ptr()
            } else {
                c"false".as_ptr()
            },
            if (*module_magic_data).float8byval != 0 {
                c"true".as_ptr()
            } else {
                c"false".as_ptr()
            },
        );
    }

    if (*details.as_ptr()).len == 0 {
        appendStringInfoString(
            details.as_mut_ptr(),
            gettext(c"Magic block has unexpected length or padding difference.".as_ptr()),
        );
    }

    ereport!(
        ERROR,
        errmsg!("incompatible library \"%s\": magic block mismatch", libname),
        errdetail_internal!("%s", (*details.as_ptr()).data)
    );
}

/* The two translated formats of incompatible_module_error(). */
const SERVER_HAS_INT: &core::ffi::CStr = c"Server has %s = %d, library has %d.";
const SERVER_HAS_STR: &core::ffi::CStr = c"Server has %s = %s, library has %s.";

/* They take what the calls above pass, as the format checker sees it. */
const _: () = {
    let p = printf::parse("Server has %s = %d, library has %d.");
    assert!(p.n == 3 && p.kinds[0] == printf::STR);
    assert!(p.kinds[1] == printf::INT && p.kinds[2] == printf::INT);
    let p = printf::parse("Server has %s = %s, library has %s.");
    assert!(p.n == 3 && p.kinds[0] == printf::STR);
    assert!(p.kinds[1] == printf::STR && p.kinds[2] == printf::STR);
    assert!(SERVER_HAS_INT.count_bytes() == "Server has %s = %d, library has %d.".len());
    assert!(SERVER_HAS_STR.count_bytes() == "Server has %s = %s, library has %s.".len());
};

/*
 * Iterator functions to allow callers to scan the list of loaded modules.
 *
 * Note: currently, there is no special provision for dealing with changes
 * in the list while a scan is happening.  Current callers don't need it.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_first_loaded_module() -> *mut pg_sys::DynamicFileList {
    file_list.cast()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_next_loaded_module(
    dfptr: *mut pg_sys::DynamicFileList,
) -> *mut pg_sys::DynamicFileList {
    let dfptr: *mut DynamicFileList = dfptr.cast();

    (*dfptr).next.cast()
}

/*
 * Return some details about the specified module.
 *
 * Note that module_name and module_version could be returned as NULL.
 *
 * We could dispense with this function by exposing struct DynamicFileList
 * globally, but this way seems preferable.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_loaded_module_details(
    dfptr: *mut pg_sys::DynamicFileList,
    library_path: *mut *const c_char,
    module_name: *mut *const c_char,
    module_version: *mut *const c_char,
) {
    let dfptr: *mut DynamicFileList = dfptr.cast();

    *library_path = (&raw const (*dfptr).filename).cast::<c_char>();
    *module_name = (*(*dfptr).magic).name;
    *module_version = (*(*dfptr).magic).version;
}

/*
 * If name contains a slash, check if the file exists, if so return
 * the name.  Else (no slash) try to expand using search path (see
 * find_in_path below); if that works, return the fully
 * expanded file name.  If the previous failed, append DLSUFFIX and
 * try again.  If all fails, just return the original name.
 *
 * The result will always be freshly palloc'd.
 */
unsafe fn expand_dynamic_library_name(name: *const c_char) -> *mut c_char {
    let have_slash: bool;
    let new: *mut c_char;
    let mut full: *mut c_char;

    Assert!(!name.is_null());

    have_slash = !first_dir_separator(name).is_null();

    if !have_slash {
        full = find_in_path(
            name,
            Dynamic_library_path,
            c"dynamic_library_path".as_ptr(),
            c"$libdir".as_ptr(),
            pkglib_path_ptr(),
        );
        if !full.is_null() {
            return full;
        }
    } else {
        full = substitute_path_macro(name, c"$libdir".as_ptr(), pkglib_path_ptr());
        if pg_file_exists(full) {
            return full;
        }
        pfree(full.cast());
    }

    new = psprintf!("%s%s", name, DLSUFFIX.as_ptr());

    if !have_slash {
        full = find_in_path(
            new,
            Dynamic_library_path,
            c"dynamic_library_path".as_ptr(),
            c"$libdir".as_ptr(),
            pkglib_path_ptr(),
        );
        pfree(new.cast());
        if !full.is_null() {
            return full;
        }
    } else {
        full = substitute_path_macro(new, c"$libdir".as_ptr(), pkglib_path_ptr());
        pfree(new.cast());
        if pg_file_exists(full) {
            return full;
        }
        pfree(full.cast());
    }

    /*
     * If we can't find the file, just return the string as-is. The ensuing
     * load attempt will fail and report a suitable message.
     */
    pstrdup(name)
}

/*
 * Check a restricted library name.  It must begin with "$libdir/plugins/"
 * and there must not be any directory separators after that (this is
 * sufficient to prevent ".." style attacks).
 */
unsafe fn check_restricted_library_name(name: *const c_char) {
    pg_func!(check_restricted_library_name);
    if strncmp(name, c"$libdir/plugins/".as_ptr(), 16) != 0
        || !first_dir_separator(name.add(16)).is_null()
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
            errmsg!("access to library \"%s\" is not allowed", name)
        );
    }
}

/*
 * Substitute for any macros appearing in the given string.
 * Result is always freshly palloc'd.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn substitute_path_macro(
    str: *const c_char,
    macro_: *const c_char,
    value: *const c_char,
) -> *mut c_char {
    pg_func!(substitute_path_macro);
    let mut sep_ptr: *const c_char;

    Assert!(!str.is_null());
    Assert!(*macro_.offset(0) == b'$' as c_char);

    /* Currently, we only recognize $macro at the start of the string */
    if *str.offset(0) != b'$' as c_char {
        return pstrdup(str);
    }

    sep_ptr = first_dir_separator(str);
    if sep_ptr.is_null() {
        sep_ptr = str.add(strlen(str));
    }

    if strlen(macro_) != sep_ptr.offset_from(str) as usize
        || strncmp(str, macro_, strlen(macro_)) != 0
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_NAME),
            errmsg!("invalid macro name in path: %s", str)
        );
    }

    psprintf!("%s%s", value, sep_ptr)
}

/*
 * Search for a file called 'basename' in the colon-separated search
 * path given.  If the file is found, the full file name
 * is returned in freshly palloc'd memory.  If the file is not found,
 * return NULL.
 *
 * path_param is the name of the parameter that path came from, for error
 * messages.
 *
 * macro and macro_val allow substituting a macro; see
 * substitute_path_macro().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn find_in_path(
    basename: *const c_char,
    path: *const c_char,
    path_param: *const c_char,
    macro_: *const c_char,
    macro_val: *const c_char,
) -> *mut c_char {
    pg_func!(find_in_path);
    let mut p: *const c_char;
    let baselen: usize;

    Assert!(!basename.is_null());
    Assert!(first_dir_separator(basename).is_null());
    Assert!(!path.is_null());
    Assert!(!path_param.is_null());

    p = path;

    /*
     * If the path variable is empty, don't do a path search.
     */
    if strlen(p) == 0 {
        return null_mut();
    }

    baselen = strlen(basename);

    loop {
        let len: usize;
        let mut piece: *mut c_char;
        let mangled: *mut c_char;
        let full: *mut c_char;

        piece = first_path_var_separator(p);
        if piece.cast_const() == p {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_NAME),
                errmsg!("zero-length component in parameter \"%s\"", path_param)
            );
        }

        if piece.is_null() {
            len = strlen(p);
        } else {
            len = piece.cast_const().offset_from(p) as usize;
        }

        piece = palloc(len.wrapping_add(1)).cast::<c_char>();
        strlcpy(piece, p, len.wrapping_add(1) as _);

        mangled = substitute_path_macro(piece, macro_, macro_val);
        pfree(piece.cast());

        canonicalize_path(mangled);

        /* only absolute paths */
        if is_absolute_path(mangled) == 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_NAME),
                errmsg!(
                    "component in parameter \"%s\" is not an absolute path",
                    path_param
                )
            );
        }

        full = palloc(
            strlen(mangled)
                .wrapping_add(1)
                .wrapping_add(baselen)
                .wrapping_add(1),
        )
        .cast::<c_char>();
        sprintf!(full, "%s/%s", mangled, basename);
        pfree(mangled.cast());

        elog!(DEBUG3, "%s: trying \"%s\"", __PG_FUNC__, full);

        if pg_file_exists(full) {
            return full;
        }

        pfree(full.cast());

        if *p.add(len) == b'\0' as c_char {
            break;
        } else {
            p = p.add(len + 1);
        }
    }

    null_mut()
}

/*
 * Find (or create) a rendezvous variable that one dynamically
 * loaded library can use to meet up with another.
 *
 * On the first call of this function for a particular varName,
 * a "rendezvous variable" is created with the given name.
 * The value of the variable is a void pointer (initially set to NULL).
 * Subsequent calls with the same varName just return the address of
 * the existing variable.  Once created, a rendezvous variable lasts
 * for the life of the process.
 *
 * Dynamically loaded libraries can use rendezvous variables
 * to find each other and share information: they just need to agree
 * on the variable name and the data it will point to.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn find_rendezvous_variable(varName: *const c_char) -> *mut *mut c_void {
    static mut rendezvousHash: *mut HTAB = null_mut();

    let hentry: *mut rendezvousHashEntry;
    let mut found: bool = false;

    /* Create a hashtable if we haven't already done so in this process */
    if rendezvousHash.is_null() {
        let mut ctl: MaybeUninit<HASHCTL> = MaybeUninit::uninit();

        (*ctl.as_mut_ptr()).keysize = NAMEDATALEN as Size;
        (*ctl.as_mut_ptr()).entrysize = size_of::<rendezvousHashEntry>();
        rendezvousHash = hash_create(
            c"Rendezvous variable hash".as_ptr(),
            16,
            ctl.as_ptr(),
            HASH_ELEM | HASH_STRINGS,
        );
    }

    /* Find or create the hashtable entry for this varName */
    hentry = hash_search(rendezvousHash, varName.cast(), HASH_ENTER, &raw mut found)
        .cast::<rendezvousHashEntry>();

    /* Initialize to NULL if first time */
    if !found {
        (*hentry).varValue = null_mut();
    }

    &raw mut (*hentry).varValue
}

/*
 * Estimate the amount of space needed to serialize the list of libraries
 * we have loaded.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn EstimateLibraryStateSpace() -> Size {
    let mut file_scanner: *mut DynamicFileList;
    let mut size: Size = 1;

    file_scanner = file_list;
    while !file_scanner.is_null() {
        size = add_size(
            size,
            strlen((&raw const (*file_scanner).filename).cast::<c_char>()).wrapping_add(1),
        );
        file_scanner = (*file_scanner).next;
    }

    size
}

/*
 * Serialize the list of libraries we have loaded to a chunk of memory.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SerializeLibraryState(mut maxsize: Size, mut start_address: *mut c_char) {
    let mut file_scanner: *mut DynamicFileList;

    file_scanner = file_list;
    while !file_scanner.is_null() {
        let len: Size;

        len = (strlcpy(
            start_address,
            (&raw const (*file_scanner).filename).cast::<c_char>(),
            maxsize as _,
        ) as Size)
            .wrapping_add(1);
        Assert!(len < maxsize);
        maxsize = maxsize.wrapping_sub(len);
        start_address = start_address.wrapping_add(len);
        file_scanner = (*file_scanner).next;
    }
    *start_address.offset(0) = b'\0' as c_char;
}

/*
 * Load every library the serializing backend had loaded.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RestoreLibraryState(mut start_address: *mut c_char) {
    while *start_address != b'\0' as c_char {
        internal_load_library(start_address);
        start_address = start_address.add(strlen(start_address) + 1);
    }
}
