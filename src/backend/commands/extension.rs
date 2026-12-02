/*-------------------------------------------------------------------------
 *
 * extension.rs
 *	  Commands to manipulate extensions
 *
 * Extensions in PostgreSQL allow management of collections of SQL objects.
 *
 * All we need internally to manage an extension is an OID so that the
 * dependent objects can be associated with it.  An extension is created by
 * populating the pg_extension catalog from a "control" file.
 * The extension control file is parsed with the same parser we use for
 * postgresql.conf.  An extension also has an installation script file,
 * containing SQL commands to create the extension's objects.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/commands/extension.rs
 *
 * Ported from extension.c.
 *
 *-------------------------------------------------------------------------
 */
#![allow(non_snake_case)]

use core::ffi::{CStr, c_char, c_int, c_void};
use core::mem::{MaybeUninit, offset_of, size_of};
use core::ptr::{null, null_mut};

use pg_sys::libc::{
    ENOENT, INT_MAX, errno, memcpy, memset, strcmp, strlen, strncmp, strpbrk, strrchr, strstr,
};
use pg_sys::*;

pg_check_decl!(CreateExtension(_, _));
pg_check_decl!(RemoveExtensionById(_));
pg_check_decl!(InsertExtensionTuple(_, _, _, _, _, _, _, _));
pg_check_decl!(ExecAlterExtensionStmt(_, _));
pg_check_decl!(ExecAlterExtensionContentsStmt(_, _));
pg_check_decl!(get_extension_oid(_, _));
pg_check_decl!(get_extension_name(_));
pg_check_decl!(get_extension_schema(_));
pg_check_decl!(extension_file_exists(_));
pg_check_decl!(get_function_sibling_type(_, _));
pg_check_decl!(AlterExtensionNamespace(_, _, _));
pg_check_decl!(pg_available_extensions(_));
pg_check_decl!(pg_available_extension_versions(_));
pg_check_decl!(pg_extension_update_paths(_));
pg_check_decl!(pg_extension_config_dump(_));
pg_check_decl!(pg_get_loaded_modules(_));

/* GUC */
/* (uninitialized in the C: a common symbol, so zero) */
#[unsafe(no_mangle)]
pub static mut Extension_control_path: *mut c_char = null_mut();

/* Globally visible state variables */
#[unsafe(no_mangle)]
pub static mut creating_extension: bool = false;
#[unsafe(no_mangle)]
pub static mut CurrentExtensionObject: Oid = InvalidOid;

/* Each exported variable has the type its header declares for it */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut *mut c_char; 2] = [
            &raw mut pg_sys::Extension_control_path,
            &raw mut Extension_control_path,
        ];
        let _: [*mut bool; 2] = [
            &raw mut pg_sys::creating_extension,
            &raw mut creating_extension,
        ];
        let _: [*mut Oid; 2] = [
            &raw mut pg_sys::CurrentExtensionObject,
            &raw mut CurrentExtensionObject,
        ];
    }
};

/*
 * Internal data structure to hold the results of parsing a control file
 */
#[repr(C)]
#[derive(Clone, Copy)]
struct ExtensionControlFile {
    name: *mut c_char, /* name of the extension */
    basedir: *mut c_char, /* base directory where control and script
                        * files are located */
    control_dir: *mut c_char, /* directory where control file was found */
    directory: *mut c_char,   /* directory for script files */
    default_version: *mut c_char, /* default install target version, if any */
    module_pathname: *mut c_char, /* string to substitute for
                               * MODULE_PATHNAME */
    comment: *mut c_char, /* comment, if any */
    schema: *mut c_char,  /* target schema (allowed if !relocatable) */
    relocatable: bool,    /* is ALTER EXTENSION SET SCHEMA supported? */
    superuser: bool,      /* must be superuser to install? */
    trusted: bool,        /* allow becoming superuser on the fly? */
    encoding: c_int,      /* encoding of the script file, or -1 */
    requires: *mut List,  /* names of prerequisite extensions */
    no_relocate: *mut List, /* names of prerequisite extensions that
                           * should not be relocated */
}

/*
 * Internal data structure for update path information
 */
#[repr(C)]
struct ExtensionVersionInfo {
    name: *mut c_char,    /* name of the starting version */
    reachable: *mut List, /* List of ExtensionVersionInfo's */
    installable: bool,    /* does this version have an install script? */
    /* working state for Dijkstra's algorithm: */
    distance_known: bool,                /* is distance from start known yet? */
    distance: c_int,                     /* current worst-case distance estimate */
    previous: *mut ExtensionVersionInfo, /* current best predecessor */
}

/*
 * Information for script_error_callback()
 */
#[repr(C)]
struct script_error_callback_arg {
    sql: *const c_char,      /* entire script file contents */
    filename: *const c_char, /* script file pathname */
    stmt_location: ParseLoc, /* current stmt start loc, or -1 if unknown */
    stmt_len: ParseLoc,      /* length in bytes; 0 means "rest of string" */
}

/*
 * A location based on the extension_control_path GUC.
 *
 * The macro field stores the name of a macro (for example “$system”) that
 * the extension_control_path processing supports, and which can be replaced
 * by a system value stored in loc.
 *
 * For non-system paths the macro field is NULL.
 *
 * (The field `macro` is `macro_` here: `macro` is a reserved word in Rust.)
 */
#[repr(C)]
struct ExtensionLocation {
    macro_: *mut c_char,
    loc: *mut c_char,
}

/*
 * Cache structure for get_function_sibling_type (and maybe later,
 * allied lookup functions).
 */
#[repr(C)]
struct ExtensionSiblingCache {
    next: *mut ExtensionSiblingCache, /* list link */
    /* lookup key: requesting function's OID and type name */
    reqfuncoid: Oid,
    typname: *const c_char,
    valid: bool,     /* is entry currently valid? */
    exthash: uint32, /* cache hash of owning extension's OID */
    typeoid: Oid,    /* OID associated with typname */
}

/* Layouts as the C compiler gives them (sizeof/offsetof against the 19.0 headers). */
const _: () = assert!(size_of::<ExtensionControlFile>() == 88);
const _: () = assert!(offset_of!(ExtensionControlFile, name) == 0);
const _: () = assert!(offset_of!(ExtensionControlFile, basedir) == 8);
const _: () = assert!(offset_of!(ExtensionControlFile, control_dir) == 16);
const _: () = assert!(offset_of!(ExtensionControlFile, directory) == 24);
const _: () = assert!(offset_of!(ExtensionControlFile, default_version) == 32);
const _: () = assert!(offset_of!(ExtensionControlFile, module_pathname) == 40);
const _: () = assert!(offset_of!(ExtensionControlFile, comment) == 48);
const _: () = assert!(offset_of!(ExtensionControlFile, schema) == 56);
const _: () = assert!(offset_of!(ExtensionControlFile, relocatable) == 64);
const _: () = assert!(offset_of!(ExtensionControlFile, superuser) == 65);
const _: () = assert!(offset_of!(ExtensionControlFile, trusted) == 66);
const _: () = assert!(offset_of!(ExtensionControlFile, encoding) == 68);
const _: () = assert!(offset_of!(ExtensionControlFile, requires) == 72);
const _: () = assert!(offset_of!(ExtensionControlFile, no_relocate) == 80);
const _: () = assert!(size_of::<ExtensionVersionInfo>() == 32);
const _: () = assert!(offset_of!(ExtensionVersionInfo, name) == 0);
const _: () = assert!(offset_of!(ExtensionVersionInfo, reachable) == 8);
const _: () = assert!(offset_of!(ExtensionVersionInfo, installable) == 16);
const _: () = assert!(offset_of!(ExtensionVersionInfo, distance_known) == 17);
const _: () = assert!(offset_of!(ExtensionVersionInfo, distance) == 20);
const _: () = assert!(offset_of!(ExtensionVersionInfo, previous) == 24);
const _: () = assert!(size_of::<script_error_callback_arg>() == 24);
const _: () = assert!(offset_of!(script_error_callback_arg, sql) == 0);
const _: () = assert!(offset_of!(script_error_callback_arg, filename) == 8);
const _: () = assert!(offset_of!(script_error_callback_arg, stmt_location) == 16);
const _: () = assert!(offset_of!(script_error_callback_arg, stmt_len) == 20);
const _: () = assert!(size_of::<ExtensionLocation>() == 16);
const _: () = assert!(offset_of!(ExtensionLocation, macro_) == 0);
const _: () = assert!(offset_of!(ExtensionLocation, loc) == 8);
const _: () = assert!(size_of::<ExtensionSiblingCache>() == 40);
const _: () = assert!(offset_of!(ExtensionSiblingCache, next) == 0);
const _: () = assert!(offset_of!(ExtensionSiblingCache, reqfuncoid) == 8);
const _: () = assert!(offset_of!(ExtensionSiblingCache, typname) == 16);
const _: () = assert!(offset_of!(ExtensionSiblingCache, valid) == 24);
const _: () = assert!(offset_of!(ExtensionSiblingCache, exthash) == 28);
const _: () = assert!(offset_of!(ExtensionSiblingCache, typeoid) == 32);

/* Head of linked list of ExtensionSiblingCache structs */
static mut ext_sibling_list: *mut ExtensionSiblingCache = null_mut();

/* Local functions */
/* (the C's forward declarations; find_in_paths is declared extern in the
 * C file, not in a header) */

/*
 *  Return the extension location. If the current user doesn't have sufficient
 *  privilege, don't show the location.
 */
unsafe fn get_extension_location(loc: *mut ExtensionLocation) -> *mut c_char {
    /* We only want to show extension paths for superusers. */
    if superuser() {
        /* Return the macro value if present to avoid showing system paths. */
        if !(*loc).macro_.is_null() {
            (*loc).macro_
        } else {
            (*loc).loc
        }
    } else {
        /* Similar to pg_stat_activity for unprivileged users */
        c"<insufficient privilege>".as_ptr().cast_mut()
    }
}

/*
 * get_extension_oid - given an extension name, look up the OID
 *
 * If missing_ok is false, throw an error if extension name not found.  If
 * true, just return InvalidOid.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_extension_oid(extname: *const c_char, missing_ok: bool) -> Oid {
    pg_func!(get_extension_oid);
    let result: Oid;

    result = GetSysCacheOid1(
        EXTENSIONNAME,
        Anum_pg_extension_oid as AttrNumber,
        CStringGetDatum(extname),
    );

    if !OidIsValid(result) && !missing_ok {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!("extension \"%s\" does not exist", extname)
        );
    }

    result
}

/*
 * get_extension_name - given an extension OID, look up the name
 *
 * Returns a palloc'd string, or NULL if no such extension.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_extension_name(ext_oid: Oid) -> *mut c_char {
    let result: *mut c_char;
    let tuple: HeapTuple;

    tuple = SearchSysCache1(EXTENSIONOID, ObjectIdGetDatum(ext_oid));

    if !HeapTupleIsValid(tuple) {
        return null_mut();
    }

    result = pstrdup(NameStr(
        &raw const (*(GETSTRUCT(tuple) as Form_pg_extension)).extname,
    ));
    ReleaseSysCache(tuple);

    result
}

/*
 * get_extension_schema - given an extension OID, fetch its extnamespace
 *
 * Returns InvalidOid if no such extension.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_extension_schema(ext_oid: Oid) -> Oid {
    let result: Oid;
    let tuple: HeapTuple;

    tuple = SearchSysCache1(EXTENSIONOID, ObjectIdGetDatum(ext_oid));

    if !HeapTupleIsValid(tuple) {
        return InvalidOid;
    }

    result = (*(GETSTRUCT(tuple) as Form_pg_extension)).extnamespace;
    ReleaseSysCache(tuple);

    result
}

/*
 * get_function_sibling_type - find a type belonging to same extension as func
 *
 * Returns the type's OID, or InvalidOid if not found.
 *
 * This is useful in extensions, which won't have fixed object OIDs.
 * We work from the calling function's own OID, which it can get from its
 * FunctionCallInfo parameter, and look up the owning extension and thence
 * a type belonging to the same extension.
 *
 * Notice that the type is specified by name only, without a schema.
 * That's because this will typically be used by relocatable extensions
 * which can't make a-priori assumptions about which schema their objects
 * are in.  As long as the extension only defines one type of this name,
 * the answer is unique anyway.
 *
 * We might later add the ability to look up functions, operators, etc.
 *
 * This code is simply a frontend for some pg_depend lookups.  Those lookups
 * are fairly expensive, so we provide a simple cache facility.  We assume
 * that the passed typname is actually a C constant, or at least permanently
 * allocated, so that we need not copy that string.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_function_sibling_type(funcoid: Oid, typname: *const c_char) -> Oid {
    let mut cache_entry: *mut ExtensionSiblingCache;
    let extoid: Oid;
    let typeoid: Oid;

    /*
     * See if we have the answer cached.  Someday there may be enough callers
     * to justify a hash table, but for now, a simple linked list is fine.
     */
    cache_entry = ext_sibling_list;
    while !cache_entry.is_null() {
        if funcoid == (*cache_entry).reqfuncoid && strcmp(typname, (*cache_entry).typname) == 0 {
            break;
        }
        cache_entry = (*cache_entry).next;
    }
    if !cache_entry.is_null() && (*cache_entry).valid {
        return (*cache_entry).typeoid;
    }

    /*
     * Nope, so do the expensive lookups.  We do not expect failures, so we do
     * not cache negative results.
     */
    extoid = getExtensionOfObject(ProcedureRelationId as Oid, funcoid);
    if !OidIsValid(extoid) {
        return InvalidOid;
    }
    typeoid = getExtensionType(extoid, typname);
    if !OidIsValid(typeoid) {
        return InvalidOid;
    }

    /*
     * Build, or revalidate, cache entry.
     */
    if cache_entry.is_null() {
        /* Register invalidation hook if this is first entry */
        if ext_sibling_list.is_null() {
            CacheRegisterSyscacheCallback(EXTENSIONOID, Some(ext_sibling_callback), 0 as Datum);
        }

        /* Momentarily zero the space to ensure valid flag is false */
        cache_entry = MemoryContextAllocZero(CacheMemoryContext, size_of::<ExtensionSiblingCache>())
            as *mut ExtensionSiblingCache;
        (*cache_entry).next = ext_sibling_list;
        ext_sibling_list = cache_entry;
    }

    (*cache_entry).reqfuncoid = funcoid;
    (*cache_entry).typname = typname;
    (*cache_entry).exthash = GetSysCacheHashValue1(EXTENSIONOID, ObjectIdGetDatum(extoid));
    (*cache_entry).typeoid = typeoid;
    /* Mark it valid only once it's fully populated */
    (*cache_entry).valid = true;

    typeoid
}

/*
 * ext_sibling_callback
 *		Syscache inval callback function for EXTENSIONOID cache
 *
 * It seems sufficient to invalidate ExtensionSiblingCache entries when
 * the owning extension's pg_extension entry is modified or deleted.
 * Neither a requesting function's OID, nor the OID of the object it's
 * looking for, could change without an extension update or drop/recreate.
 */
#[allow(unused_variables)]
unsafe extern "C" fn ext_sibling_callback(
    arg: Datum,
    cacheid: SysCacheIdentifier,
    hashvalue: uint32,
) {
    let mut cache_entry: *mut ExtensionSiblingCache;

    cache_entry = ext_sibling_list;
    while !cache_entry.is_null() {
        if hashvalue == 0 || (*cache_entry).exthash == hashvalue {
            (*cache_entry).valid = false;
        }
        cache_entry = (*cache_entry).next;
    }
}

/*
 * Utility functions to check validity of extension and version names
 */
unsafe fn check_valid_extension_name(extensionname: *const c_char) {
    pg_func!(check_valid_extension_name);
    /* strlen()'s size_t is converted to int */
    let namelen: c_int = strlen(extensionname) as c_int;

    /*
     * Disallow empty names (the parser rejects empty identifiers anyway, but
     * let's check).
     */
    if namelen == 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("invalid extension name: \"%s\"", extensionname),
            errdetail!("Extension names must not be empty.")
        );
    }

    /*
     * No double dashes, since that would make script filenames ambiguous.
     */
    if !strstr(extensionname, c"--".as_ptr()).is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("invalid extension name: \"%s\"", extensionname),
            errdetail!("Extension names must not contain \"--\".")
        );
    }

    /*
     * No leading or trailing dash either.  (We could probably allow this, but
     * it would require much care in filename parsing and would make filenames
     * visually if not formally ambiguous.  Since there's no real-world use
     * case, let's just forbid it.)
     */
    if *extensionname == b'-' as c_char
        || *extensionname.offset(namelen.wrapping_sub(1) as isize) == b'-' as c_char
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("invalid extension name: \"%s\"", extensionname),
            errdetail!("Extension names must not begin or end with \"-\".")
        );
    }

    /*
     * No directory separators either (this is sufficient to prevent ".."
     * style attacks).
     */
    if !first_dir_separator(extensionname).is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("invalid extension name: \"%s\"", extensionname),
            errdetail!("Extension names must not contain directory separator characters.")
        );
    }
}

unsafe fn check_valid_version_name(versionname: *const c_char) {
    pg_func!(check_valid_version_name);
    /* strlen()'s size_t is converted to int */
    let namelen: c_int = strlen(versionname) as c_int;

    /*
     * Disallow empty names (we could possibly allow this, but there seems
     * little point).
     */
    if namelen == 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("invalid extension version name: \"%s\"", versionname),
            errdetail!("Version names must not be empty.")
        );
    }

    /*
     * No double dashes, since that would make script filenames ambiguous.
     */
    if !strstr(versionname, c"--".as_ptr()).is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("invalid extension version name: \"%s\"", versionname),
            errdetail!("Version names must not contain \"--\".")
        );
    }

    /*
     * No leading or trailing dash either.
     */
    if *versionname == b'-' as c_char
        || *versionname.offset(namelen.wrapping_sub(1) as isize) == b'-' as c_char
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("invalid extension version name: \"%s\"", versionname),
            errdetail!("Version names must not begin or end with \"-\".")
        );
    }

    /*
     * No directory separators either (this is sufficient to prevent ".."
     * style attacks).
     */
    if !first_dir_separator(versionname).is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("invalid extension version name: \"%s\"", versionname),
            errdetail!("Version names must not contain directory separator characters.")
        );
    }
}

/*
 * Utility functions to handle extension-related path names
 */
unsafe fn is_extension_control_filename(filename: *const c_char) -> bool {
    let extension: *const c_char = strrchr(filename, b'.' as c_int);

    !extension.is_null() && strcmp(extension, c".control".as_ptr()) == 0
}

unsafe fn is_extension_script_filename(filename: *const c_char) -> bool {
    let extension: *const c_char = strrchr(filename, b'.' as c_int);

    !extension.is_null() && strcmp(extension, c".sql".as_ptr()) == 0
}

/*
 * Return a list of directories declared in the extension_control_path GUC.
 */
unsafe fn get_extension_control_directories() -> *mut List {
    /* #define EXTENSION_SYSTEM_MACRO  "$system" */
    const EXTENSION_SYSTEM_MACRO: &CStr = c"$system";
    /* uninitialized in the C; filled in by get_share_path() */
    let mut sharepath: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
    let system_dir: *mut c_char;
    let mut ecp: *mut c_char;
    let mut paths: *mut List = NIL;

    get_share_path(
        (&raw const my_exec_path).cast::<c_char>(),
        sharepath.as_mut_ptr(),
    );

    system_dir = psprintf!("%s/extension", sharepath.as_ptr());

    if strlen(Extension_control_path) == 0 {
        let location: *mut ExtensionLocation = palloc_object::<ExtensionLocation>();

        (*location).macro_ = pstrdup(EXTENSION_SYSTEM_MACRO.as_ptr());
        (*location).loc = system_dir;
        paths = lappend(paths, location as *mut c_void);
    } else {
        /* Duplicate the string so we can modify it */
        ecp = pstrdup(Extension_control_path);

        loop {
            let len: c_int;
            let mangled: *mut c_char;
            let mut piece: *mut c_char = first_path_var_separator(ecp);
            let location: *mut ExtensionLocation = palloc_object::<ExtensionLocation>();

            /* Get the length of the next path on ecp */
            if piece.is_null() {
                /* strlen()'s size_t is converted to int */
                len = strlen(ecp) as c_int;
            } else {
                /* the ptrdiff_t is converted to int */
                len = piece.offset_from(ecp) as c_int;
            }

            /* Copy the next path found on ecp */
            /* len + 1 is computed in int, then converted to Size and size_t */
            piece = palloc(len.wrapping_add(1) as Size) as *mut c_char;
            strlcpy(piece, ecp, len.wrapping_add(1) as _);

            /*
             * Substitute the path macro if needed or append "extension"
             * suffix if it is a custom extension control path.
             */
            if strcmp(piece, EXTENSION_SYSTEM_MACRO.as_ptr()) == 0 {
                (*location).macro_ = pstrdup(piece);
                mangled = substitute_path_macro(piece, EXTENSION_SYSTEM_MACRO.as_ptr(), system_dir);
            } else {
                (*location).macro_ = null_mut();
                mangled = psprintf!("%s/extension", piece);
            }
            pfree(piece as *mut c_void);

            /* Canonicalize the path based on the OS and add to the list */
            canonicalize_path(mangled);
            (*location).loc = mangled;
            paths = lappend(paths, location as *mut c_void);

            /* Break if ecp is empty or move to the next path on ecp */
            if *ecp.offset(len as isize) == b'\0' as c_char {
                break;
            } else {
                ecp = ecp.offset(len.wrapping_add(1) as isize);
            }
        }
    }

    paths
    /* #undef EXTENSION_SYSTEM_MACRO */
}

/*
 * Find control file for extension with name in control->name, looking in
 * available paths.  Return the full file name, or NULL if not found.
 * If found, the directory is recorded in control->control_dir.
 */
unsafe fn find_extension_control_filename(control: *mut ExtensionControlFile) -> *mut c_char {
    pg_func!(find_extension_control_filename);
    let basename: *mut c_char;
    let result: *mut c_char;
    let paths: *mut List;

    Assert!(!(*control).name.is_null());

    basename = psprintf!("%s.control", (*control).name);

    paths = get_extension_control_directories();
    result = find_in_paths(basename, paths);

    if !result.is_null() {
        let p: *const c_char;

        p = strrchr(result, b'/' as c_int);
        Assert!(!p.is_null());
        /* the ptrdiff_t is converted to Size */
        (*control).control_dir = pnstrdup(result, p.offset_from(result) as Size);
    }

    result
}

unsafe fn get_extension_script_directory(control: *mut ExtensionControlFile) -> *mut c_char {
    pg_func!(get_extension_script_directory);
    /*
     * The directory parameter can be omitted, absolute, or relative to the
     * installation's base directory, which can be the sharedir or a custom
     * path that was set via extension_control_path. It depends on where the
     * .control file was found.
     */
    if (*control).directory.is_null() {
        return pstrdup((*control).control_dir);
    }

    if is_absolute_path((*control).directory) != 0 {
        return pstrdup((*control).directory);
    }

    Assert!(!(*control).basedir.is_null());
    psprintf!("%s/%s", (*control).basedir, (*control).directory)
}

unsafe fn get_extension_aux_control_filename(
    control: *mut ExtensionControlFile,
    version: *const c_char,
) -> *mut c_char {
    let result: *mut c_char;
    let scriptdir: *mut c_char;

    scriptdir = get_extension_script_directory(control);

    result = palloc(MAXPGPATH as Size) as *mut c_char;
    snprintf!(
        result,
        MAXPGPATH as usize,
        "%s/%s--%s.control",
        scriptdir,
        (*control).name,
        version
    );

    pfree(scriptdir as *mut c_void);

    result
}

unsafe fn get_extension_script_filename(
    control: *mut ExtensionControlFile,
    from_version: *const c_char,
    version: *const c_char,
) -> *mut c_char {
    let result: *mut c_char;
    let scriptdir: *mut c_char;

    scriptdir = get_extension_script_directory(control);

    result = palloc(MAXPGPATH as Size) as *mut c_char;
    if !from_version.is_null() {
        snprintf!(
            result,
            MAXPGPATH as usize,
            "%s/%s--%s--%s.sql",
            scriptdir,
            (*control).name,
            from_version,
            version
        );
    } else {
        snprintf!(
            result,
            MAXPGPATH as usize,
            "%s/%s--%s.sql",
            scriptdir,
            (*control).name,
            version
        );
    }

    pfree(scriptdir as *mut c_void);

    result
}

/*
 * Parse contents of primary or auxiliary control file, and fill in
 * fields of *control.  We parse primary file if version == NULL,
 * else the optional auxiliary file for that version.
 *
 * If control->control_dir is not NULL, use that to read and parse the
 * control file, otherwise search for the file in extension_control_path.
 *
 * Control files are supposed to be very short, half a dozen lines,
 * so we don't worry about memory allocation risks here.  Also we don't
 * worry about what encoding it's in; all values are expected to be ASCII.
 */
unsafe fn parse_extension_control_file(control: *mut ExtensionControlFile, version: *const c_char) {
    pg_func!(parse_extension_control_file);
    let filename: *mut c_char;
    let file: *mut FILE;
    let mut item: *mut ConfigVariable;
    let mut head: *mut ConfigVariable = null_mut();
    let mut tail: *mut ConfigVariable = null_mut();

    /*
     * Locate the file to read.  Auxiliary files are optional.
     */
    if !version.is_null() {
        filename = get_extension_aux_control_filename(control, version);
    } else {
        /*
         * If control_dir is already set, use it, else do a path search.
         */
        if !(*control).control_dir.is_null() {
            filename = psprintf!("%s/%s.control", (*control).control_dir, (*control).name);
        } else {
            filename = find_extension_control_filename(control);
        }
    }

    if filename.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("extension \"%s\" is not available", (*control).name),
            errhint!(
                "The extension must first be installed on the system where PostgreSQL is running."
            )
        );
    }

    /* Assert that the control_dir ends with /extension */
    Assert!(!(*control).control_dir.is_null());
    Assert!(
        strcmp(
            (*control)
                .control_dir
                .wrapping_add(strlen((*control).control_dir))
                .wrapping_sub(strlen(c"/extension".as_ptr())),
            c"/extension".as_ptr()
        ) == 0
    );

    /* the length is computed in size_t */
    (*control).basedir = pnstrdup(
        (*control).control_dir,
        strlen((*control).control_dir).wrapping_sub(strlen(c"/extension".as_ptr())),
    );

    file = AllocateFile(filename, c"r".as_ptr());
    if file.is_null() {
        /* no complaint for missing auxiliary file */
        if *errno() == ENOENT && !version.is_null() {
            pfree(filename as *mut c_void);
            return;
        }

        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!("could not open extension control file \"%s\": %m", filename)
        );
    }

    /*
     * Parse the file content, using GUC's file parsing code.  We need not
     * check the return value since any errors will be thrown at ERROR level.
     */
    let _ = ParseConfigFp(
        file,
        filename,
        CONF_FILE_START_DEPTH,
        ERROR,
        &raw mut head,
        &raw mut tail,
    );

    FreeFile(file);

    /*
     * Convert the ConfigVariable list into ExtensionControlFile entries.
     */
    item = head;
    while !item.is_null() {
        if strcmp((*item).name, c"directory".as_ptr()) == 0 {
            if !version.is_null() {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_SYNTAX_ERROR),
                    errmsg!(
                        "parameter \"%s\" cannot be set in a secondary extension control file",
                        (*item).name
                    )
                );
            }

            (*control).directory = pstrdup((*item).value);
        } else if strcmp((*item).name, c"default_version".as_ptr()) == 0 {
            if !version.is_null() {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_SYNTAX_ERROR),
                    errmsg!(
                        "parameter \"%s\" cannot be set in a secondary extension control file",
                        (*item).name
                    )
                );
            }

            (*control).default_version = pstrdup((*item).value);
        } else if strcmp((*item).name, c"module_pathname".as_ptr()) == 0 {
            (*control).module_pathname = pstrdup((*item).value);
        } else if strcmp((*item).name, c"comment".as_ptr()) == 0 {
            (*control).comment = pstrdup((*item).value);
        } else if strcmp((*item).name, c"schema".as_ptr()) == 0 {
            (*control).schema = pstrdup((*item).value);
        } else if strcmp((*item).name, c"relocatable".as_ptr()) == 0 {
            if !parse_bool((*item).value, &raw mut (*control).relocatable) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!("parameter \"%s\" requires a Boolean value", (*item).name)
                );
            }
        } else if strcmp((*item).name, c"superuser".as_ptr()) == 0 {
            if !parse_bool((*item).value, &raw mut (*control).superuser) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!("parameter \"%s\" requires a Boolean value", (*item).name)
                );
            }
        } else if strcmp((*item).name, c"trusted".as_ptr()) == 0 {
            if !parse_bool((*item).value, &raw mut (*control).trusted) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!("parameter \"%s\" requires a Boolean value", (*item).name)
                );
            }
        } else if strcmp((*item).name, c"encoding".as_ptr()) == 0 {
            (*control).encoding = pg_valid_server_encoding((*item).value);
            if (*control).encoding < 0 {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_UNDEFINED_OBJECT),
                    errmsg!("\"%s\" is not a valid encoding name", (*item).value)
                );
            }
        } else if strcmp((*item).name, c"requires".as_ptr()) == 0 {
            /* Need a modifiable copy of string */
            let rawnames: *mut c_char = pstrdup((*item).value);

            /* Parse string into list of identifiers */
            if !SplitIdentifierString(rawnames, b',' as c_char, &raw mut (*control).requires) {
                /* syntax error in name list */
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!(
                        "parameter \"%s\" must be a list of extension names",
                        (*item).name
                    )
                );
            }
        } else if strcmp((*item).name, c"no_relocate".as_ptr()) == 0 {
            /* Need a modifiable copy of string */
            let rawnames: *mut c_char = pstrdup((*item).value);

            /* Parse string into list of identifiers */
            if !SplitIdentifierString(rawnames, b',' as c_char, &raw mut (*control).no_relocate) {
                /* syntax error in name list */
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!(
                        "parameter \"%s\" must be a list of extension names",
                        (*item).name
                    )
                );
            }
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_SYNTAX_ERROR),
                errmsg!(
                    "unrecognized parameter \"%s\" in file \"%s\"",
                    (*item).name,
                    filename
                )
            );
        }
        item = (*item).next;
    }

    FreeConfigVariables(head);

    if (*control).relocatable && !(*control).schema.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_SYNTAX_ERROR),
            errmsg!("parameter \"schema\" cannot be specified when \"relocatable\" is true")
        );
    }

    pfree(filename as *mut c_void);
}

/*
 * Read the primary control file for the specified extension.
 */
unsafe fn read_extension_control_file(extname: *const c_char) -> *mut ExtensionControlFile {
    let control: *mut ExtensionControlFile = new_ExtensionControlFile(extname);

    /*
     * Parse the primary control file.
     */
    parse_extension_control_file(control, null());

    control
}

/*
 * Read the auxiliary control file for the specified extension and version.
 *
 * Returns a new modified ExtensionControlFile struct; the original struct
 * (reflecting just the primary control file) is not modified.
 */
unsafe fn read_extension_aux_control_file(
    pcontrol: *const ExtensionControlFile,
    version: *const c_char,
) -> *mut ExtensionControlFile {
    let acontrol: *mut ExtensionControlFile;

    /*
     * Flat-copy the struct.  Pointer fields share values with original.
     */
    acontrol = palloc_object::<ExtensionControlFile>();
    memcpy(
        acontrol as *mut c_void,
        pcontrol as *const c_void,
        size_of::<ExtensionControlFile>(),
    );

    /*
     * Parse the auxiliary control file, overwriting struct fields
     */
    parse_extension_control_file(acontrol, version);

    acontrol
}

/*
 * Read an SQL script file into a string, and convert to database encoding
 */
unsafe fn read_extension_script_file(
    control: *const ExtensionControlFile,
    filename: *const c_char,
) -> *mut c_char {
    let src_encoding: c_int;
    let src_str: *mut c_char;
    let dest_str: *mut c_char;
    /* uninitialized in the C; set by read_whole_file() */
    let mut len: c_int = 0;

    src_str = read_whole_file(filename, &raw mut len);

    /* use database encoding if not given */
    if (*control).encoding < 0 {
        src_encoding = GetDatabaseEncoding();
    } else {
        src_encoding = (*control).encoding;
    }

    /* make sure that source string is valid in the expected encoding */
    let _ = pg_verify_mbstr(src_encoding, src_str, len, false);

    /*
     * Convert the encoding to the database encoding. read_whole_file
     * null-terminated the string, so if no conversion happens the string is
     * valid as is.
     */
    dest_str = pg_any_to_server(src_str, len, src_encoding);

    dest_str
}

/*
 * error context callback for failures in script-file execution
 */
unsafe extern "C" fn script_error_callback(arg: *mut c_void) {
    let callback_arg: *mut script_error_callback_arg = arg as *mut script_error_callback_arg;
    let mut query: *const c_char = (*callback_arg).sql;
    let mut location: c_int = (*callback_arg).stmt_location;
    let mut len: c_int = (*callback_arg).stmt_len;
    let mut syntaxerrposition: c_int;
    let mut lastslash: *const c_char;

    /*
     * If there is a syntax error position, convert to internal syntax error;
     * otherwise report the current query as an item of context stack.
     *
     * Note: we'll provide no context except the filename if there's neither
     * an error position nor any known current query.  That shouldn't happen
     * though: all errors reported during raw parsing should come with an
     * error position.
     */
    syntaxerrposition = geterrposition();
    if syntaxerrposition > 0 {
        /*
         * If we do not know the bounds of the current statement (as would
         * happen for an error occurring during initial raw parsing), we have
         * to use a heuristic to decide how much of the script to show.  We'll
         * also use the heuristic in the unlikely case that syntaxerrposition
         * is outside what we think the statement bounds are.
         */
        if location < 0
            || syntaxerrposition < location
            || (len > 0 && syntaxerrposition > location.wrapping_add(len))
        {
            /*
             * Our heuristic is pretty simple: look for semicolon-newline
             * sequences, and break at the last one strictly before
             * syntaxerrposition and the first one strictly after.  It's
             * certainly possible to fool this with semicolon-newline embedded
             * in a string literal, but it seems better to do this than to
             * show the entire extension script.
             *
             * Notice we cope with Windows-style newlines (\r\n) regardless of
             * platform.  This is because there might be such newlines in
             * script files on other platforms.
             */
            /* strlen()'s size_t is converted to int */
            let slen: c_int = strlen(query) as c_int;

            /* location = len = 0; */
            len = 0;
            location = len;
            /*
             * loc, loc + 1 and loc + 2 stay within the string and its
             * terminating NUL (loc < slen, and loc is stepped past a '\r'
             * only when one follows), so they cannot overflow.
             */
            let mut loc: c_int = 0;
            while loc < slen {
                if *query.offset(loc as isize) != b';' as c_char {
                    loc += 1;
                    continue;
                }
                if *query.offset((loc + 1) as isize) == b'\r' as c_char {
                    loc += 1;
                }
                if *query.offset((loc + 1) as isize) == b'\n' as c_char {
                    let bkpt: c_int = loc + 2;

                    if bkpt < syntaxerrposition {
                        location = bkpt;
                    } else if bkpt > syntaxerrposition {
                        len = bkpt.wrapping_sub(location);
                        break; /* no need to keep searching */
                    }
                }
                loc += 1;
            }
        }

        /* Trim leading/trailing whitespace, for consistency */
        query = CleanQuerytext(query, &raw mut location, &raw mut len);

        /*
         * Adjust syntaxerrposition.  It shouldn't be pointing into the
         * whitespace we just trimmed, but cope if it is.
         */
        syntaxerrposition = syntaxerrposition.wrapping_sub(location);
        if syntaxerrposition < 0 {
            syntaxerrposition = 0;
        } else if syntaxerrposition > len {
            syntaxerrposition = len;
        }

        /* And report. */
        errposition(0);
        internalerrposition(syntaxerrposition);
        /* len, an int, is converted to Size */
        internalerrquery(pnstrdup(query, len as Size));
    } else if location >= 0 {
        /*
         * Since no syntax cursor will be shown, it's okay and helpful to trim
         * the reported query string to just the current statement.
         */
        query = CleanQuerytext(query, &raw mut location, &raw mut len);
        errcontext!("SQL statement \"%.*s\"", len, query);
    }

    /*
     * Trim the reported file name to remove the path.  We know that
     * get_extension_script_filename() inserted a '/', regardless of whether
     * we're on Windows.
     */
    lastslash = strrchr((*callback_arg).filename, b'/' as c_int);
    if !lastslash.is_null() {
        lastslash = lastslash.add(1);
    } else {
        lastslash = (*callback_arg).filename; /* shouldn't happen, but cope */
    }

    /*
     * If we have a location (which, as said above, we really always should)
     * then report a line number to aid in localizing problems in big scripts.
     */
    if location >= 0 {
        let mut linenumber: c_int = 1;

        query = (*callback_arg).sql;
        while *query != 0 {
            /* if (--location < 0) */
            location = location.wrapping_sub(1);
            if location < 0 {
                break;
            }
            if *query == b'\n' as c_char {
                /* at most one per byte of the script */
                linenumber += 1;
            }
            query = query.add(1);
        }
        errcontext!(
            "extension script file \"%s\", near line %d",
            lastslash,
            linenumber
        );
    } else {
        errcontext!("extension script file \"%s\"", lastslash);
    }
}

/*
 * Execute given SQL string.
 *
 * The filename the string came from is also provided, for error reporting.
 *
 * Note: it's tempting to just use SPI to execute the string, but that does
 * not work very well.  The really serious problem is that SPI will parse,
 * analyze, and plan the whole string before executing any of it; of course
 * this fails if there are any plannable statements referring to objects
 * created earlier in the script.  A lesser annoyance is that SPI insists
 * on printing the whole string as errcontext in case of any error, and that
 * could be very long.
 */
unsafe fn execute_sql_string(sql: *const c_char, filename: *const c_char) {
    pg_func!(execute_sql_string);
    /* uninitialized in the C */
    let mut callback_arg = script_error_callback_arg {
        sql: null(),
        filename: null(),
        stmt_location: 0,
        stmt_len: 0,
    };
    /* uninitialized in the C */
    let mut scripterrcontext = ErrorContextCallback {
        previous: null_mut(),
        callback: None,
        arg: null_mut(),
    };
    let raw_parsetree_list: *mut List;
    let dest: *mut DestReceiver;
    let mut lc1: *mut ListCell;

    /*
     * Setup error traceback support for ereport().
     */
    callback_arg.sql = sql;
    callback_arg.filename = filename;
    callback_arg.stmt_location = -1;
    callback_arg.stmt_len = -1;

    scripterrcontext.callback = Some(script_error_callback);
    scripterrcontext.arg = (&raw mut callback_arg) as *mut c_void;
    scripterrcontext.previous = error_context_stack;
    error_context_stack = &raw mut scripterrcontext;

    /*
     * Parse the SQL string into a list of raw parse trees.
     */
    raw_parsetree_list = pg_parse_query(sql);

    /* All output from SELECTs goes to the bit bucket */
    dest = CreateDestReceiver(DestNone);

    /*
     * Do parse analysis, rule rewrite, planning, and execution for each raw
     * parsetree.  We must fully execute each query before beginning parse
     * analysis on the next one, since there may be interdependencies.
     */
    foreach!(lc1, raw_parsetree_list, {
        let parsetree: *mut RawStmt = lfirst_node::<RawStmt>(T_RawStmt, lc1);
        let per_parsetree_context: MemoryContext;
        let oldcontext: MemoryContext;
        let mut stmt_list: *mut List;
        let mut lc2: *mut ListCell;

        /* Report location of this query for error context callback */
        callback_arg.stmt_location = (*parsetree).stmt_location;
        callback_arg.stmt_len = (*parsetree).stmt_len;

        /*
         * We do the work for each parsetree in a short-lived context, to
         * limit the memory used when there are many commands in the string.
         */
        per_parsetree_context = AllocSetContextCreate(
            CurrentMemoryContext,
            c"execute_sql_string per-statement context",
            /* ALLOCSET_DEFAULT_SIZES */
            ALLOCSET_DEFAULT_MINSIZE as Size,
            ALLOCSET_DEFAULT_INITSIZE as Size,
            ALLOCSET_DEFAULT_MAXSIZE as Size,
        );
        oldcontext = MemoryContextSwitchTo(per_parsetree_context);

        /* Be sure parser can see any DDL done so far */
        CommandCounterIncrement();

        stmt_list = pg_analyze_and_rewrite_fixedparams(parsetree, sql, null(), 0, null_mut());
        stmt_list = pg_plan_queries(stmt_list, sql, CURSOR_OPT_PARALLEL_OK, null_mut());

        foreach!(lc2, stmt_list, {
            let stmt: *mut PlannedStmt = lfirst_node::<PlannedStmt>(T_PlannedStmt, lc2);

            CommandCounterIncrement();

            PushActiveSnapshot(GetTransactionSnapshot());

            if (*stmt).utilityStmt.is_null() {
                let qdesc: *mut QueryDesc;

                qdesc = CreateQueryDesc(
                    stmt,
                    sql,
                    GetActiveSnapshot(),
                    null_mut(),
                    dest,
                    null_mut(),
                    null_mut(),
                    0,
                );

                ExecutorStart(qdesc, 0);
                ExecutorRun(qdesc, ForwardScanDirection, 0);
                ExecutorFinish(qdesc);
                ExecutorEnd(qdesc);

                FreeQueryDesc(qdesc);
            } else {
                if IsA((*stmt).utilityStmt, T_TransactionStmt) {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                        errmsg!(
                            "transaction control statements are not allowed within an extension script"
                        )
                    );
                }

                ProcessUtility(
                    stmt,
                    sql,
                    false,
                    PROCESS_UTILITY_QUERY,
                    null_mut(),
                    null_mut(),
                    dest,
                    null_mut(),
                );
            }

            PopActiveSnapshot();
        });

        /* Clean up per-parsetree context. */
        MemoryContextSwitchTo(oldcontext);
        MemoryContextDelete(per_parsetree_context);
    });

    error_context_stack = scripterrcontext.previous;

    /* Be sure to advance the command counter after the last script command */
    CommandCounterIncrement();
}

/*
 * Policy function: is the given extension trusted for installation by a
 * non-superuser?
 *
 * (Update the errhint logic below if you change this.)
 */
#[allow(clippy::needless_bool)] /* the C ends with if (...) return true; return false; */
unsafe fn extension_is_trusted(control: *mut ExtensionControlFile) -> bool {
    let aclresult: AclResult;

    /* Never trust unless extension's control file says it's okay */
    if !(*control).trusted {
        return false;
    }
    /* Allow if user has CREATE privilege on current database */
    aclresult = object_aclcheck(
        DatabaseRelationId as Oid,
        MyDatabaseId,
        GetUserId(),
        ACL_CREATE as AclMode,
    );
    if aclresult == ACLCHECK_OK {
        return true;
    }
    false
}

/* #ifdef USE_ASSERT_CHECKING */
/* Like CheckRelationLockedByMe(), but for pg_namespace */
#[cfg(USE_ASSERT_CHECKING)]
unsafe fn CheckNamespaceLockedByMe(schemaOid: Oid, lockmode: LOCKMODE, orstronger: bool) -> bool {
    let mut tag = MaybeUninit::<LOCKTAG>::uninit();

    SET_LOCKTAG_OBJECT(
        tag.as_mut_ptr(),
        MyDatabaseId,
        NamespaceRelationId as Oid,
        schemaOid,
        0,
    );

    LockHeldByMe(tag.as_ptr(), lockmode, orstronger)
}
/* #endif */

/*
 * Block operations that would put a temporary-table namespace (defined per
 * isAnyTempNamespace()) in search_path.  Extension scripts assume they can
 * create a function and find it via search_path, but creating in a temp
 * namespace stifles that.
 *
 * Block operations that would otherwise put "$user" in search_path as though
 * that resolved to the schema having nspname='$user'.  More generally, block
 * any name that is special to the search_path interpreter.  Checking
 * "pg_"-prefixed special names is not obligatory, because such schemas won't
 * exist without allow_system_table_mods intervention.
 */
unsafe fn extension_search_path_element_check(name: *const c_char) {
    pg_func!(extension_search_path_element_check);
    if strncmp(name, c"pg_temp_".as_ptr(), 8) == 0
        || strncmp(name, c"pg_toast_temp_".as_ptr(), 14) == 0
        || strcmp(name, c"pg_temp".as_ptr()) == 0
        || strcmp(name, c"$user".as_ptr()) == 0
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_RESERVED_NAME),
            errmsg!("unacceptable extension schema name \"%s\"", name)
        );
    }
}

/*
 * Check that a name is safe to substitute into an extension script.
 *
 * We filter each substitution through quote_identifier(), but names
 * containing quote characters, comment delimiters, or substitution tokens
 * could still achieve SQL injection.  To avoid a security snare for
 * extension authors, error on substitution for names containing these.
 * extname is the extension whose schema name is being substituted, or NULL
 * when substituting the owner name.
 */
unsafe fn check_substitution_name(name: *const c_char, extname: *const c_char) {
    pg_func!(check_substitution_name);
    let quoting_relevant_chars: *const c_char = c"\"$'\\".as_ptr();

    if !strpbrk(name, quoting_relevant_chars).is_null() {
        if !extname.is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                errmsg!(
                    "invalid character in extension \"%s\" schema: must not contain any of \"%s\"",
                    extname,
                    quoting_relevant_chars
                )
            );
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                errmsg!(
                    "invalid character in extension owner: must not contain any of \"%s\"",
                    quoting_relevant_chars
                )
            );
        }
    }

    if !strpbrk(name, c"\n\r".as_ptr()).is_null()
        || !strstr(name, c"--".as_ptr()).is_null()
        || !strstr(name, c"/*".as_ptr()).is_null()
        || !strstr(name, c"*/".as_ptr()).is_null()
    {
        if !extname.is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                errmsg!(
                    "invalid string in extension \"%s\" schema: must not contain newline, carriage return, \"--\", \"/*\", or \"*/\"",
                    extname
                )
            );
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                errmsg!(
                    "invalid string in extension owner: must not contain newline, carriage return, \"--\", \"/*\", or \"*/\""
                )
            );
        }
    }

    if !strstr(name, c"@extowner@".as_ptr()).is_null()
        || !strstr(name, c"@extschema".as_ptr()).is_null()
        || !strstr(name, c"MODULE_PATHNAME".as_ptr()).is_null()
    {
        if !extname.is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                errmsg!(
                    "invalid string in extension \"%s\" schema: must not contain \"@extowner@\", \"@extschema\", or \"MODULE_PATHNAME\"",
                    extname
                )
            );
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                errmsg!(
                    "invalid string in extension owner: must not contain \"@extowner@\", \"@extschema\", or \"MODULE_PATHNAME\""
                )
            );
        }
    }
}

/*
 * Execute the appropriate script file for installing or updating the extension
 *
 * If from_version isn't NULL, it's an update
 *
 * Note: requiredSchemas must be one-for-one with the control->requires list
 */
/* schemaOid is read only by the assertions */
#[cfg_attr(not(USE_ASSERT_CHECKING), allow(unused_variables))]
unsafe fn execute_extension_script(
    extensionOid: Oid,
    control: *mut ExtensionControlFile,
    from_version: *const c_char,
    version: *const c_char,
    requiredSchemas: *mut List,
    schemaOid: Oid,
    schemaName: *const c_char,
) {
    pg_func!(execute_extension_script);
    let mut switch_to_superuser: bool = false;
    let filename: *mut c_char;
    let mut save_userid: Oid = 0;
    let mut save_sec_context: c_int = 0;
    let save_nestlevel: c_int;
    let mut pathbuf = MaybeUninit::<StringInfoData>::uninit();
    /*
     * lc and lc2 are written by the PG_TRY body (its forboth), so they are
     * declared with an initializer (RULES.md, section 7).
     */
    #[allow(unused_assignments)] /* the initializer is never read */ let mut lc: *mut ListCell =
        null_mut();
    let mut lc2: *mut ListCell = null_mut();

    /*
     * Enforce superuser-ness if appropriate.  We postpone these checks until
     * here so that the control flags are correctly associated with the right
     * script(s) if they happen to be set in secondary control files.
     */
    if (*control).superuser && !superuser() {
        if extension_is_trusted(control) {
            switch_to_superuser = true;
        } else if from_version.is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
                errmsg!(
                    "permission denied to create extension \"%s\"",
                    (*control).name
                ),
                if (*control).trusted {
                    errhint!(
                        "Must have CREATE privilege on current database to create this extension."
                    )
                } else {
                    errhint!("Must be superuser to create this extension.")
                }
            );
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
                errmsg!(
                    "permission denied to update extension \"%s\"",
                    (*control).name
                ),
                if (*control).trusted {
                    errhint!(
                        "Must have CREATE privilege on current database to update this extension."
                    )
                } else {
                    errhint!("Must be superuser to update this extension.")
                }
            );
        }
    }

    filename = get_extension_script_filename(control, from_version, version);

    if from_version.is_null() {
        elog!(
            DEBUG1,
            "executing extension script for \"%s\" version '%s'",
            (*control).name,
            version
        );
    } else {
        elog!(
            DEBUG1,
            "executing extension script for \"%s\" update from version '%s' to '%s'",
            (*control).name,
            from_version,
            version
        );
    }

    /*
     * If installing a trusted extension on behalf of a non-superuser, become
     * the bootstrap superuser.  (This switch will be cleaned up automatically
     * if the transaction aborts, as will the GUC changes below.)
     */
    if switch_to_superuser {
        GetUserIdAndSecContext(&raw mut save_userid, &raw mut save_sec_context);
        SetUserIdAndSecContext(
            BOOTSTRAP_SUPERUSERID as Oid,
            save_sec_context | SECURITY_LOCAL_USERID_CHANGE,
        );
    }

    /*
     * Force client_min_messages and log_min_messages to be at least WARNING,
     * so that we won't spam the user with useless NOTICE messages from common
     * script actions like creating shell types.
     *
     * We use the equivalent of a function SET option to allow the setting to
     * persist for exactly the duration of the script execution.  guc.c also
     * takes care of undoing the setting on error.
     *
     * log_min_messages can't be set by ordinary users, so for that one we
     * pretend to be superuser.
     */
    save_nestlevel = NewGUCNestLevel();

    if client_min_messages < WARNING {
        let _ = set_config_option(
            c"client_min_messages".as_ptr(),
            c"warning".as_ptr(),
            PGC_USERSET,
            PGC_S_SESSION,
            GUC_ACTION_SAVE,
            true,
            0,
            false,
        );
    }
    /* log_min_messages[MyBackendType]: the array's length is unknown to the bindings */
    if *(&raw const log_min_messages)
        .cast::<c_int>()
        .offset(MyBackendType as isize)
        < WARNING
    {
        let _ = set_config_option_ext(
            c"log_min_messages".as_ptr(),
            c"warning".as_ptr(),
            PGC_SUSET,
            PGC_S_SESSION,
            BOOTSTRAP_SUPERUSERID as Oid,
            GUC_ACTION_SAVE,
            true,
            0,
            false,
        );
    }

    /*
     * Similarly disable check_function_bodies, to ensure that SQL functions
     * won't be parsed during creation.
     */
    if check_function_bodies {
        let _ = set_config_option(
            c"check_function_bodies".as_ptr(),
            c"off".as_ptr(),
            PGC_USERSET,
            PGC_S_SESSION,
            GUC_ACTION_SAVE,
            true,
            0,
            false,
        );
    }

    /*
     * Set up the search path to have the target schema first, making it be
     * the default creation target namespace.  Then add the schemas of any
     * prerequisite extensions, unless they are in pg_catalog which would be
     * searched anyway.  (Listing pg_catalog explicitly in a non-first
     * position would be bad for security.)  Finally add pg_temp to ensure
     * that temp objects can't take precedence over others.
     *
     * For trusted extensions, this relies crucially on running inside the
     * userid switch to superuser.  Otherwise, a schema permission check could
     * cause a schema to silently drop out of the search_path.  For an object
     * the script intended to find in that schema, the script could then find
     * attacker-controlled substitutes later in this search_path.
     *
     * This is an exception to the usual <sect1 id="perm-functions"> standard,
     * "Remove from search_path any schemas that permit untrusted users to
     * create objects."  These schemas may have any owner and any ACL.  To
     * make that safe, assure a lock on each schema, and expect scripts to
     * follow <sect2 id="extend-extensions-security">.  Without the lock,
     * concurrent ALTER SCHEMA extschema RENAME could cause commands in the
     * script to reach the wrong objects.
     */
    #[cfg(USE_ASSERT_CHECKING)]
    Assert!(CheckNamespaceLockedByMe(schemaOid, AccessShareLock, false));
    initStringInfo(pathbuf.as_mut_ptr());
    extension_search_path_element_check(schemaName);
    appendStringInfoString(pathbuf.as_mut_ptr(), quote_identifier(schemaName));
    foreach!(lc, requiredSchemas, {
        let reqschema: Oid = lfirst_oid(lc);
        let reqname: *mut c_char;

        #[cfg(USE_ASSERT_CHECKING)]
        Assert!(CheckNamespaceLockedByMe(reqschema, AccessShareLock, false));
        reqname = get_namespace_name(reqschema);

        /*
         * While it can't happen apart from catalog corruption, schema lookup
         * failure must be a hard failure.  Suppose we just ignored missing
         * schemas.  For an object the script intended to find in the schema,
         * the script could then find attacker-controlled substitutes later in
         * this search_path.
         */
        if reqname.is_null() {
            elog!(ERROR, "cache lookup failed for schema %u", reqschema);
        }

        extension_search_path_element_check(reqname);
        if strcmp(reqname, c"pg_catalog".as_ptr()) != 0 {
            appendStringInfo!(pathbuf.as_mut_ptr(), ", %s", quote_identifier(reqname));
        }
    });
    appendStringInfoString(pathbuf.as_mut_ptr(), c", pg_temp".as_ptr());

    let _ = set_config_option(
        c"search_path".as_ptr(),
        (*pathbuf.as_ptr()).data,
        PGC_USERSET,
        PGC_S_SESSION,
        GUC_ACTION_SAVE,
        true,
        0,
        false,
    );

    /*
     * Set creating_extension and related variables so that
     * recordDependencyOnCurrentExtension and other functions do the right
     * things.  On failure, ensure we reset these variables.
     */
    creating_extension = true;
    CurrentExtensionObject = extensionOid;
    let mut pg_try = PG_TRY(|| {
        let mut c_sql: *mut c_char = read_extension_script_file(control, filename);
        let mut t_sql: Datum;

        /* We use various functions that want to operate on text datums */
        t_sql = CStringGetTextDatum(c_sql);

        /*
         * Reduce any lines beginning with "\echo" to empty.  This allows
         * scripts to contain messages telling people not to run them via
         * psql, which has been found to be necessary due to old habits.
         */
        t_sql = DirectFunctionCall4Coll(
            Some(textregexreplace),
            C_COLLATION_OID as Oid,
            t_sql,
            CStringGetTextDatum(c"^\\\\echo.*$".as_ptr()),
            CStringGetTextDatum(c"".as_ptr()),
            CStringGetTextDatum(c"ng".as_ptr()),
        );

        /*
         * If the script uses @extowner@, substitute the calling username.
         */
        if !strstr(c_sql, c"@extowner@".as_ptr()).is_null() {
            let uid: Oid = if switch_to_superuser {
                save_userid
            } else {
                GetUserId()
            };
            let userName: *const c_char = GetUserNameFromId(uid, false);
            let qUserName: *const c_char = quote_identifier(userName);

            t_sql = DirectFunctionCall3Coll(
                Some(replace_text),
                C_COLLATION_OID as Oid,
                t_sql,
                CStringGetTextDatum(c"@extowner@".as_ptr()),
                CStringGetTextDatum(qUserName),
            );
            check_substitution_name(userName, null());
        }

        /*
         * If it's not relocatable, substitute the target schema name for
         * occurrences of @extschema@.
         *
         * For a relocatable extension, we needn't do this.  There cannot be
         * any need for @extschema@, else it wouldn't be relocatable.
         */
        if !(*control).relocatable {
            let old: Datum = t_sql;
            let qSchemaName: *const c_char = quote_identifier(schemaName);

            t_sql = DirectFunctionCall3Coll(
                Some(replace_text),
                C_COLLATION_OID as Oid,
                t_sql,
                CStringGetTextDatum(c"@extschema@".as_ptr()),
                CStringGetTextDatum(qSchemaName),
            );
            if t_sql != old {
                check_substitution_name(schemaName, (*control).name);
            }
        }

        /*
         * Likewise, substitute required extensions' schema names for
         * occurrences of @extschema:extension_name@.
         */
        Assert!(list_length((*control).requires) == list_length(requiredSchemas));
        forboth!(lc, (*control).requires, lc2, requiredSchemas, {
            let old: Datum = t_sql;
            let reqextname: *mut c_char = *lfirst(lc) as *mut c_char;
            let reqschema: Oid = lfirst_oid(lc2);
            let schemaName: *mut c_char = get_namespace_name(reqschema);
            let qSchemaName: *const c_char = quote_identifier(schemaName);
            let repltoken: *mut c_char;

            repltoken = psprintf!("@extschema:%s@", reqextname);
            t_sql = DirectFunctionCall3Coll(
                Some(replace_text),
                C_COLLATION_OID as Oid,
                t_sql,
                CStringGetTextDatum(repltoken),
                CStringGetTextDatum(qSchemaName),
            );
            if t_sql != old {
                check_substitution_name(schemaName, reqextname);
            }
        });

        /*
         * If module_pathname was set in the control file, substitute its
         * value for occurrences of MODULE_PATHNAME.
         */
        if !(*control).module_pathname.is_null() {
            t_sql = DirectFunctionCall3Coll(
                Some(replace_text),
                C_COLLATION_OID as Oid,
                t_sql,
                CStringGetTextDatum(c"MODULE_PATHNAME".as_ptr()),
                CStringGetTextDatum((*control).module_pathname),
            );
        }

        /* And now back to C string */
        c_sql = text_to_cstring(DatumGetTextPP(t_sql));

        execute_sql_string(c_sql, filename);
    });
    PG_FINALLY(&mut pg_try);
    {
        creating_extension = false;
        CurrentExtensionObject = InvalidOid;
    }
    PG_END_TRY(pg_try);

    /*
     * Restore the GUC variables we set above.
     */
    AtEOXact_GUC(true, save_nestlevel);

    /*
     * Restore authentication state if needed.
     */
    if switch_to_superuser {
        SetUserIdAndSecContext(save_userid, save_sec_context);
    }
}

/*
 * Find or create an ExtensionVersionInfo for the specified version name
 *
 * Currently, we just use a List of the ExtensionVersionInfo's.  Searching
 * for them therefore uses about O(N^2) time when there are N versions of
 * the extension.  We could change the data structure to a hash table if
 * this ever becomes a bottleneck.
 */
unsafe fn get_ext_ver_info(
    versionname: *const c_char,
    evi_list: *mut *mut List,
) -> *mut ExtensionVersionInfo {
    let mut evi: *mut ExtensionVersionInfo;
    let mut lc: *mut ListCell;

    foreach!(lc, *evi_list, {
        evi = *lfirst(lc) as *mut ExtensionVersionInfo;
        if strcmp((*evi).name, versionname) == 0 {
            return evi;
        }
    });

    evi = palloc_object::<ExtensionVersionInfo>();
    (*evi).name = pstrdup(versionname);
    (*evi).reachable = NIL;
    (*evi).installable = false;
    /* initialize for later application of Dijkstra's algorithm */
    (*evi).distance_known = false;
    (*evi).distance = INT_MAX;
    (*evi).previous = null_mut();

    *evi_list = lappend(*evi_list, evi as *mut c_void);

    evi
}

/*
 * Locate the nearest unprocessed ExtensionVersionInfo
 *
 * This part of the algorithm is also about O(N^2).  A priority queue would
 * make it much faster, but for now there's no need.
 */
unsafe fn get_nearest_unprocessed_vertex(evi_list: *mut List) -> *mut ExtensionVersionInfo {
    let mut evi: *mut ExtensionVersionInfo = null_mut();
    let mut lc: *mut ListCell;

    foreach!(lc, evi_list, {
        let evi2: *mut ExtensionVersionInfo = *lfirst(lc) as *mut ExtensionVersionInfo;

        /* only vertices whose distance is still uncertain are candidates */
        if (*evi2).distance_known {
            continue;
        }
        /* remember the closest such vertex */
        if evi.is_null() || (*evi).distance > (*evi2).distance {
            evi = evi2;
        }
    });

    evi
}

/*
 * Obtain information about the set of update scripts available for the
 * specified extension.  The result is a List of ExtensionVersionInfo
 * structs, each with a subsidiary list of the ExtensionVersionInfos for
 * the versions that can be reached in one step from that version.
 */
unsafe fn get_ext_ver_list(control: *mut ExtensionControlFile) -> *mut List {
    let mut evi_list: *mut List = NIL;
    /* strlen()'s size_t is converted to int */
    let extnamelen: c_int = strlen((*control).name) as c_int;
    let location: *mut c_char;
    let dir: *mut DIR;
    let mut de: *mut dirent;

    location = get_extension_script_directory(control);
    dir = AllocateDir(location);
    /* while ((de = ReadDir(dir, location)) != NULL) */
    loop {
        let vername: *mut c_char;
        let mut vername2: *mut c_char;
        let evi: *mut ExtensionVersionInfo;
        let evi2: *mut ExtensionVersionInfo;

        de = ReadDir(dir, location);
        if de.is_null() {
            break;
        }

        /* must be a .sql file ... */
        if !is_extension_script_filename((&raw const (*de).d_name).cast::<c_char>()) {
            continue;
        }

        /* ... matching extension name followed by separator */
        /*
         * extnamelen is the length of an extension name, far below INT_MAX,
         * so extnamelen + 1 and + 2 cannot overflow; extnamelen, an int, is
         * converted to strncmp()'s size_t.
         */
        if strncmp(
            (&raw const (*de).d_name).cast::<c_char>(),
            (*control).name,
            extnamelen as usize,
        ) != 0
            || *(&raw const (*de).d_name)
                .cast::<c_char>()
                .offset(extnamelen as isize)
                != b'-' as c_char
            || *(&raw const (*de).d_name)
                .cast::<c_char>()
                .offset((extnamelen + 1) as isize)
                != b'-' as c_char
        {
            continue;
        }

        /* extract version name(s) from 'extname--something.sql' filename */
        vername = pstrdup(
            (&raw const (*de).d_name)
                .cast::<c_char>()
                .offset((extnamelen + 2) as isize),
        );
        *strrchr(vername, b'.' as c_int) = b'\0' as c_char;
        vername2 = strstr(vername, c"--".as_ptr());
        if vername2.is_null() {
            /* It's an install, not update, script; record its version name */
            evi = get_ext_ver_info(vername, &raw mut evi_list);
            (*evi).installable = true;
            continue;
        }
        *vername2 = b'\0' as c_char; /* terminate first version */
        vername2 = vername2.add(2); /* and point to second */

        /* if there's a third --, it's bogus, ignore it */
        if !strstr(vername2, c"--".as_ptr()).is_null() {
            continue;
        }

        /* Create ExtensionVersionInfos and link them together */
        evi = get_ext_ver_info(vername, &raw mut evi_list);
        evi2 = get_ext_ver_info(vername2, &raw mut evi_list);
        (*evi).reachable = lappend((*evi).reachable, evi2 as *mut c_void);
    }
    FreeDir(dir);

    evi_list
}

/*
 * Given an initial and final version name, identify the sequence of update
 * scripts that have to be applied to perform that update.
 *
 * Result is a List of names of versions to transition through (the initial
 * version is *not* included).
 */
unsafe fn identify_update_path(
    control: *mut ExtensionControlFile,
    oldVersion: *const c_char,
    newVersion: *const c_char,
) -> *mut List {
    pg_func!(identify_update_path);
    let result: *mut List;
    let mut evi_list: *mut List;
    let evi_start: *mut ExtensionVersionInfo;
    let evi_target: *mut ExtensionVersionInfo;

    /* Extract the version update graph from the script directory */
    evi_list = get_ext_ver_list(control);

    /* Initialize start and end vertices */
    evi_start = get_ext_ver_info(oldVersion, &raw mut evi_list);
    evi_target = get_ext_ver_info(newVersion, &raw mut evi_list);

    /* Find shortest path */
    result = find_update_path(evi_list, evi_start, evi_target, false, false);

    if result == NIL {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!(
                "extension \"%s\" has no update path from version \"%s\" to version \"%s\"",
                (*control).name,
                oldVersion,
                newVersion
            )
        );
    }

    result
}

/*
 * Apply Dijkstra's algorithm to find the shortest path from evi_start to
 * evi_target.
 *
 * If reject_indirect is true, ignore paths that go through installable
 * versions.  This saves work when the caller will consider starting from
 * all installable versions anyway.
 *
 * If reinitialize is false, assume the ExtensionVersionInfo list has not
 * been used for this before, and the initialization done by get_ext_ver_info
 * is still good.  Otherwise, reinitialize all transient fields used here.
 *
 * Result is a List of names of versions to transition through (the initial
 * version is *not* included).  Returns NIL if no such path.
 */
unsafe fn find_update_path(
    evi_list: *mut List,
    evi_start: *mut ExtensionVersionInfo,
    evi_target: *mut ExtensionVersionInfo,
    reject_indirect: bool,
    reinitialize: bool,
) -> *mut List {
    let mut result: *mut List;
    let mut evi: *mut ExtensionVersionInfo;
    let mut lc: *mut ListCell;

    /* Caller error if start == target */
    Assert!(evi_start != evi_target);
    /* Caller error if reject_indirect and target is installable */
    Assert!(!(reject_indirect && (*evi_target).installable));

    if reinitialize {
        foreach!(lc, evi_list, {
            evi = *lfirst(lc) as *mut ExtensionVersionInfo;
            (*evi).distance_known = false;
            (*evi).distance = INT_MAX;
            (*evi).previous = null_mut();
        });
    }

    (*evi_start).distance = 0;

    /* while ((evi = get_nearest_unprocessed_vertex(evi_list)) != NULL) */
    loop {
        evi = get_nearest_unprocessed_vertex(evi_list);
        if evi.is_null() {
            break;
        }
        if (*evi).distance == INT_MAX {
            break; /* all remaining vertices are unreachable */
        }
        (*evi).distance_known = true;
        if evi == evi_target {
            break; /* found shortest path to target */
        }
        foreach!(lc, (*evi).reachable, {
            let evi2: *mut ExtensionVersionInfo = *lfirst(lc) as *mut ExtensionVersionInfo;
            let newdist: c_int;

            /* if reject_indirect, treat installable versions as unreachable */
            if reject_indirect && (*evi2).installable {
                continue;
            }
            /* evi->distance is below INT_MAX here (tested above) */
            newdist = (*evi).distance + 1;
            if newdist < (*evi2).distance {
                (*evi2).distance = newdist;
                (*evi2).previous = evi;
            } else if newdist == (*evi2).distance
                && !(*evi2).previous.is_null()
                && strcmp((*evi).name, (*(*evi2).previous).name) < 0
            {
                /*
                 * Break ties in favor of the version name that comes first
                 * according to strcmp().  This behavior is undocumented and
                 * users shouldn't rely on it.  We do it just to ensure that
                 * if there is a tie, the update path that is chosen does not
                 * depend on random factors like the order in which directory
                 * entries get visited.
                 */
                (*evi2).previous = evi;
            }
        });
    }

    /* Return NIL if target is not reachable from start */
    if !(*evi_target).distance_known {
        return NIL;
    }

    /* Build and return list of version names representing the update path */
    result = NIL;
    evi = evi_target;
    while evi != evi_start {
        result = lcons((*evi).name as *mut c_void, result);
        evi = (*evi).previous;
    }

    result
}

/*
 * Given a target version that is not directly installable, find the
 * best installation sequence starting from a directly-installable version.
 *
 * evi_list: previously-collected version update graph
 * evi_target: member of that list that we want to reach
 *
 * Returns the best starting-point version, or NULL if there is none.
 * On success, *best_path is set to the path from the start point.
 *
 * If there's more than one possible start point, prefer shorter update paths,
 * and break any ties arbitrarily on the basis of strcmp'ing the starting
 * versions' names.
 */
unsafe fn find_install_path(
    evi_list: *mut List,
    evi_target: *mut ExtensionVersionInfo,
    best_path: *mut *mut List,
) -> *mut ExtensionVersionInfo {
    let mut evi_start: *mut ExtensionVersionInfo = null_mut();
    let mut lc: *mut ListCell;

    *best_path = NIL;

    /*
     * We don't expect to be called for an installable target, but if we are,
     * the answer is easy: just start from there, with an empty update path.
     */
    if (*evi_target).installable {
        return evi_target;
    }

    /* Consider all installable versions as start points */
    foreach!(lc, evi_list, {
        let evi1: *mut ExtensionVersionInfo = *lfirst(lc) as *mut ExtensionVersionInfo;
        let path: *mut List;

        if !(*evi1).installable {
            continue;
        }

        /*
         * Find shortest path from evi1 to evi_target; but no need to consider
         * paths going through other installable versions.
         */
        path = find_update_path(evi_list, evi1, evi_target, true, true);
        if path == NIL {
            continue;
        }

        /* Remember best path */
        if evi_start.is_null()
            || list_length(path) < list_length(*best_path)
            || (list_length(path) == list_length(*best_path)
                && strcmp((*evi_start).name, (*evi1).name) < 0)
        {
            evi_start = evi1;
            *best_path = path;
        }
    });

    evi_start
}

/*
 * CREATE EXTENSION worker
 *
 * When CASCADE is specified, CreateExtensionInternal() recurses if required
 * extensions need to be installed.  To sanely handle cyclic dependencies,
 * the "parents" list contains a list of names of extensions already being
 * installed, allowing us to error out if we recurse to one of those.
 */
unsafe fn CreateExtensionInternal(
    extensionName: *mut c_char,
    mut schemaName: *mut c_char,
    mut versionName: *const c_char,
    cascade: bool,
    parents: *mut List,
    is_create: bool,
) -> ObjectAddress {
    pg_func!(CreateExtensionInternal);
    let origSchemaName: *mut c_char = schemaName;
    let mut schemaOid: Oid = InvalidOid;
    let extowner: Oid = GetUserId();
    let pcontrol: *mut ExtensionControlFile;
    let control: *mut ExtensionControlFile;
    let filename: *mut c_char;
    let mut fst = MaybeUninit::<stat>::uninit();
    /* uninitialized in the C; set in both branches below */
    let mut updateVersions: *mut List = NIL;
    let mut requiredExtensions: *mut List;
    let mut requiredSchemas: *mut List;
    let extensionOid: Oid;
    let address: ObjectAddress;
    let mut lc: *mut ListCell;

    /*
     * Read the primary control file.  Note we assume that it does not contain
     * any non-ASCII data, so there is no need to worry about encoding at this
     * point.
     */
    pcontrol = read_extension_control_file(extensionName);

    /*
     * Determine the version to install
     */
    if versionName.is_null() {
        if !(*pcontrol).default_version.is_null() {
            versionName = (*pcontrol).default_version;
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("version to install must be specified")
            );
        }
    }
    check_valid_version_name(versionName);

    /*
     * Figure out which script(s) we need to run to install the desired
     * version of the extension.  If we do not have a script that directly
     * does what is needed, we try to find a sequence of update scripts that
     * will get us there.
     */
    filename = get_extension_script_filename(pcontrol, null(), versionName);
    if stat(filename, fst.as_mut_ptr()) == 0 {
        /* Easy, no extra scripts */
        updateVersions = NIL;
    } else {
        /* Look for best way to install this version */
        let mut evi_list: *mut List;
        let evi_start: *mut ExtensionVersionInfo;
        let evi_target: *mut ExtensionVersionInfo;

        /* Extract the version update graph from the script directory */
        evi_list = get_ext_ver_list(pcontrol);

        /* Identify the target version */
        evi_target = get_ext_ver_info(versionName, &raw mut evi_list);

        /* Identify best path to reach target */
        evi_start = find_install_path(evi_list, evi_target, &raw mut updateVersions);

        /* Fail if no path ... */
        if evi_start.is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!(
                    "extension \"%s\" has no installation script nor update path for version \"%s\"",
                    (*pcontrol).name,
                    versionName
                )
            );
        }

        /* Otherwise, install best starting point and then upgrade */
        versionName = (*evi_start).name;
    }

    /*
     * Fetch control parameters for installation target version
     */
    control = read_extension_aux_control_file(pcontrol, versionName);

    /*
     * Determine the target schema to install the extension into
     */
    if !schemaName.is_null() {
        let schemaAddress: ObjectAddress;

        /* If the user is giving us the schema name, it must exist already. */
        schemaAddress = get_object_address(
            OBJECT_SCHEMA,
            makeString(schemaName) as *mut Node,
            null_mut(),
            AccessShareLock,
            false,
        );
        schemaOid = schemaAddress.objectId;
    }

    if !(*control).schema.is_null() {
        let mut schemaAddress: ObjectAddress;

        /*
         * The extension is not relocatable and the author gave us a schema
         * for it.
         *
         * Unless CASCADE parameter was given, it's an error to give a schema
         * different from control->schema if control->schema is specified.
         */
        if !schemaName.is_null() && strcmp((*control).schema, schemaName) != 0 && !cascade {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!(
                    "extension \"%s\" must be installed in schema \"%s\"",
                    (*control).name,
                    (*control).schema
                )
            );
        }

        /* Always use the schema from control file for current extension. */
        schemaName = (*control).schema;

        /* Find or create the schema in case it does not exist. */
        schemaAddress = get_object_address(
            OBJECT_SCHEMA,
            makeString(schemaName) as *mut Node,
            null_mut(),
            AccessShareLock,
            true,
        );
        schemaOid = schemaAddress.objectId;

        if !OidIsValid(schemaOid) {
            let pstate: *mut ParseState = make_parsestate(null_mut());
            let csstmt: *mut CreateSchemaStmt = makeNode::<CreateSchemaStmt>(T_CreateSchemaStmt);

            (*pstate).p_sourcetext = c"(generated CREATE SCHEMA command)".as_ptr();

            (*csstmt).schemaname = schemaName;
            (*csstmt).authrole = null_mut(); /* will be created by current user */
            (*csstmt).schemaElts = NIL;
            (*csstmt).if_not_exists = false;

            CreateSchemaCommand(pstate, csstmt, -1, -1);

            /*
             * CreateSchemaCommand includes CommandCounterIncrement, so new
             * schema is now visible.
             */
            schemaAddress = get_object_address(
                OBJECT_SCHEMA,
                makeString(schemaName) as *mut Node,
                null_mut(),
                AccessShareLock,
                false,
            );
            schemaOid = schemaAddress.objectId;
        }
    } else if !OidIsValid(schemaOid) {
        /*
         * Neither user nor author of the extension specified schema; use the
         * current default creation namespace, which is the first explicit
         * entry in the search_path.
         */
        let search_path: *mut List = fetch_search_path(false);

        if search_path == NIL {
            /* nothing valid in search_path? */
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_SCHEMA),
                errmsg!("no schema has been selected to create in")
            );
        }
        schemaOid = linitial_oid(search_path);
        LockDatabaseObject(NamespaceRelationId as Oid, schemaOid, 0, AccessShareLock);
        schemaName = get_namespace_name(schemaOid);
        if schemaName.is_null() {
            /* recently-deleted namespace? */
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_SCHEMA),
                errmsg!("no schema has been selected to create in")
            );
        }

        list_free(search_path);
    }

    /*
     * We don't check creation rights on the target namespace here.  If the
     * extension script actually creates any objects there, it will fail if
     * the user doesn't have such permissions.  But there are cases such as
     * procedural languages where it's convenient to set schema = pg_catalog
     * yet we don't want to restrict the command to users with ACL_CREATE for
     * pg_catalog.
     */

    /*
     * Look up the prerequisite extensions, install them if necessary, and
     * build lists of their OIDs and the OIDs of their target schemas.
     */
    requiredExtensions = NIL;
    requiredSchemas = NIL;
    foreach!(lc, (*control).requires, {
        let curreq: *mut c_char = *lfirst(lc) as *mut c_char;
        let reqext: Oid;
        let reqschema: Oid;

        reqext = get_required_extension(
            curreq,
            extensionName,
            origSchemaName,
            cascade,
            parents,
            is_create,
        );
        reqschema = get_extension_schema(reqext);
        LockDatabaseObject(NamespaceRelationId as Oid, reqschema, 0, AccessShareLock);
        requiredExtensions = lappend_oid(requiredExtensions, reqext);
        requiredSchemas = lappend_oid(requiredSchemas, reqschema);
    });

    /*
     * Insert new tuple into pg_extension, and create dependency entries.
     */
    address = InsertExtensionTuple(
        (*control).name,
        extowner,
        schemaOid,
        (*control).relocatable,
        versionName,
        PointerGetDatum(null::<c_void>()),
        PointerGetDatum(null::<c_void>()),
        requiredExtensions,
    );
    extensionOid = address.objectId;

    /*
     * Apply any control-file comment on extension
     */
    if !(*control).comment.is_null() {
        CreateComments(
            extensionOid,
            ExtensionRelationId as Oid,
            0,
            (*control).comment,
        );
    }

    /*
     * Execute the installation script file
     */
    execute_extension_script(
        extensionOid,
        control,
        null(),
        versionName,
        requiredSchemas,
        schemaOid,
        schemaName,
    );

    /*
     * If additional update scripts have to be executed, apply the updates as
     * though a series of ALTER EXTENSION UPDATE commands were given
     */
    ApplyExtensionUpdates(
        extensionOid,
        pcontrol,
        versionName,
        updateVersions,
        origSchemaName,
        cascade,
        is_create,
    );

    Assert!(!isTempNamespace(schemaOid)); /* expect earlier failure */

    address
}

/*
 * Get the OID of an extension listed in "requires", possibly creating it.
 */
unsafe fn get_required_extension(
    reqExtensionName: *mut c_char,
    extensionName: *mut c_char,
    origSchemaName: *mut c_char,
    cascade: bool,
    parents: *mut List,
    is_create: bool,
) -> Oid {
    pg_func!(get_required_extension);
    let address: ObjectAddress;
    let mut reqExtensionOid: Oid;

    /* Block concurrent ALTER EXTENSION UPDATE */
    address = get_object_address(
        OBJECT_EXTENSION,
        makeString(reqExtensionName) as *mut Node,
        null_mut(),
        ShareUpdateExclusiveLock,
        true,
    );
    reqExtensionOid = address.objectId;
    if !OidIsValid(reqExtensionOid) {
        if cascade {
            /* Must install it. */
            let addr: ObjectAddress;
            let cascade_parents: *mut List;
            let mut lc: *mut ListCell;

            /* Check extension name validity before trying to cascade. */
            check_valid_extension_name(reqExtensionName);

            /* Check for cyclic dependency between extensions. */
            foreach!(lc, parents, {
                let pname: *mut c_char = *lfirst(lc) as *mut c_char;

                if strcmp(pname, reqExtensionName) == 0 {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_INVALID_RECURSION),
                        errmsg!(
                            "cyclic dependency detected between extensions \"%s\" and \"%s\"",
                            reqExtensionName,
                            extensionName
                        )
                    );
                }
            });

            ereport!(
                NOTICE,
                errmsg!("installing required extension \"%s\"", reqExtensionName)
            );

            /* Add current extension to list of parents to pass down. */
            cascade_parents = lappend(list_copy(parents), extensionName as *mut c_void);

            /*
             * Create the required extension.  We propagate the SCHEMA option
             * if any, and CASCADE, but no other options.
             */
            addr = CreateExtensionInternal(
                reqExtensionName,
                origSchemaName,
                null(),
                cascade,
                cascade_parents,
                is_create,
            );

            /* Get its newly-assigned OID. */
            reqExtensionOid = addr.objectId;
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_OBJECT),
                errmsg!(
                    "required extension \"%s\" is not installed",
                    reqExtensionName
                ),
                if is_create {
                    errhint!("Use CREATE EXTENSION ... CASCADE to install required extensions too.")
                } else {
                    0
                }
            );
        }
    }

    reqExtensionOid
}

/*
 * CREATE EXTENSION
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CreateExtension(
    pstate: *mut ParseState,
    stmt: *mut CreateExtensionStmt,
) -> ObjectAddress {
    pg_func!(CreateExtension);
    let mut d_schema: *mut DefElem = null_mut();
    let mut d_new_version: *mut DefElem = null_mut();
    let mut d_cascade: *mut DefElem = null_mut();
    let mut schemaName: *mut c_char = null_mut();
    let mut versionName: *mut c_char = null_mut();
    let mut cascade: bool = false;
    let mut lc: *mut ListCell;

    /* Check extension name validity before any filesystem access */
    check_valid_extension_name((*stmt).extname);

    /*
     * Check for duplicate extension name.  The unique index on
     * pg_extension.extname would catch this anyway, and serves as a backstop
     * in case of race conditions; but this is a friendlier error message, and
     * besides we need a check to support IF NOT EXISTS.
     */
    if get_extension_oid((*stmt).extname, true) != InvalidOid {
        if (*stmt).if_not_exists {
            ereport!(
                NOTICE,
                errcode(ERRCODE_DUPLICATE_OBJECT),
                errmsg!("extension \"%s\" already exists, skipping", (*stmt).extname)
            );
            return InvalidObjectAddress;
        } else {
            ereport!(
                ERROR,
                errcode(ERRCODE_DUPLICATE_OBJECT),
                errmsg!("extension \"%s\" already exists", (*stmt).extname)
            );
        }
    }

    /*
     * We use global variables to track the extension being created, so we can
     * create only one extension at the same time.
     */
    if creating_extension {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("nested CREATE EXTENSION is not supported")
        );
    }

    /* Deconstruct the statement option list */
    foreach!(lc, (*stmt).options, {
        let defel: *mut DefElem = *lfirst(lc) as *mut DefElem;

        if strcmp((*defel).defname, c"schema".as_ptr()) == 0 {
            if !d_schema.is_null() {
                errorConflictingDefElem(defel, pstate);
            }
            d_schema = defel;
            schemaName = defGetString(d_schema);
        } else if strcmp((*defel).defname, c"new_version".as_ptr()) == 0 {
            if !d_new_version.is_null() {
                errorConflictingDefElem(defel, pstate);
            }
            d_new_version = defel;
            versionName = defGetString(d_new_version);
        } else if strcmp((*defel).defname, c"cascade".as_ptr()) == 0 {
            if !d_cascade.is_null() {
                errorConflictingDefElem(defel, pstate);
            }
            d_cascade = defel;
            cascade = defGetBoolean(d_cascade);
        } else {
            elog!(ERROR, "unrecognized option: %s", (*defel).defname);
        }
    });

    /* Call CreateExtensionInternal to do the real work. */
    CreateExtensionInternal((*stmt).extname, schemaName, versionName, cascade, NIL, true)
}

/*
 * InsertExtensionTuple
 *
 * Insert the new pg_extension row, and create extension's dependency entries.
 * Return the OID assigned to the new row.
 *
 * This is exported for the benefit of pg_upgrade, which has to create a
 * pg_extension entry (and the extension-level dependencies) without
 * actually running the extension's script.
 *
 * extConfig and extCondition should be arrays or PointerGetDatum(NULL).
 * We declare them as plain Datum to avoid needing array.h in extension.h.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn InsertExtensionTuple(
    extName: *const c_char,
    extOwner: Oid,
    schemaOid: Oid,
    relocatable: bool,
    extVersion: *const c_char,
    extConfig: Datum,
    extCondition: Datum,
    requiredExtensions: *mut List,
) -> ObjectAddress {
    let extensionOid: Oid;
    let rel: Relation;
    /* uninitialized in the C; zeroed below */
    let mut values: [Datum; Natts_pg_extension as usize] = [0; Natts_pg_extension as usize];
    /* uninitialized in the C; zeroed below */
    let mut nulls: [bool; Natts_pg_extension as usize] = [false; Natts_pg_extension as usize];
    let tuple: HeapTuple;
    /* uninitialized in the C */
    let mut myself: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };
    /* uninitialized in the C */
    let mut nsp: ObjectAddress = ObjectAddress {
        classId: 0,
        objectId: 0,
        objectSubId: 0,
    };
    let refobjs: *mut ObjectAddresses;
    let mut lc: *mut ListCell;

    /*
     * Build and insert the pg_extension tuple
     */
    rel = table_open(ExtensionRelationId as Oid, RowExclusiveLock);

    memset(
        values.as_mut_ptr().cast::<c_void>(),
        0,
        size_of::<[Datum; Natts_pg_extension as usize]>(),
    );
    memset(
        nulls.as_mut_ptr().cast::<c_void>(),
        0,
        size_of::<[bool; Natts_pg_extension as usize]>(),
    );

    extensionOid = GetNewOidWithIndex(
        rel,
        ExtensionOidIndexId as Oid,
        Anum_pg_extension_oid as AttrNumber,
    );
    values[(Anum_pg_extension_oid - 1) as usize] = ObjectIdGetDatum(extensionOid);
    values[(Anum_pg_extension_extname - 1) as usize] =
        DirectFunctionCall1(namein, CStringGetDatum(extName));
    values[(Anum_pg_extension_extowner - 1) as usize] = ObjectIdGetDatum(extOwner);
    values[(Anum_pg_extension_extnamespace - 1) as usize] = ObjectIdGetDatum(schemaOid);
    values[(Anum_pg_extension_extrelocatable - 1) as usize] = BoolGetDatum(relocatable);
    values[(Anum_pg_extension_extversion - 1) as usize] = CStringGetTextDatum(extVersion);

    if extConfig == PointerGetDatum(null::<c_void>()) {
        nulls[(Anum_pg_extension_extconfig - 1) as usize] = true;
    } else {
        values[(Anum_pg_extension_extconfig - 1) as usize] = extConfig;
    }

    if extCondition == PointerGetDatum(null::<c_void>()) {
        nulls[(Anum_pg_extension_extcondition - 1) as usize] = true;
    } else {
        values[(Anum_pg_extension_extcondition - 1) as usize] = extCondition;
    }

    tuple = heap_form_tuple((*rel).rd_att, values.as_ptr(), nulls.as_ptr());

    CatalogTupleInsert(rel, tuple);

    heap_freetuple(tuple);
    table_close(rel, RowExclusiveLock);

    /*
     * Record dependencies on owner, schema, and prerequisite extensions
     */
    recordDependencyOnOwner(ExtensionRelationId as Oid, extensionOid, extOwner);

    refobjs = new_object_addresses();

    ObjectAddressSet(&raw mut myself, ExtensionRelationId as Oid, extensionOid);

    ObjectAddressSet(&raw mut nsp, NamespaceRelationId as Oid, schemaOid);
    add_exact_object_address(&raw const nsp, refobjs);

    foreach!(lc, requiredExtensions, {
        let reqext: Oid = lfirst_oid(lc);
        /* uninitialized in the C */
        let mut otherext: ObjectAddress = ObjectAddress {
            classId: 0,
            objectId: 0,
            objectSubId: 0,
        };

        ObjectAddressSet(&raw mut otherext, ExtensionRelationId as Oid, reqext);
        add_exact_object_address(&raw const otherext, refobjs);
    });

    /* Record all of them (this includes duplicate elimination) */
    record_object_address_dependencies(&raw const myself, refobjs, DEPENDENCY_NORMAL);
    free_object_addresses(refobjs);

    /* Post creation hook for new extension */
    InvokeObjectPostCreateHook(ExtensionRelationId as Oid, extensionOid, 0);

    myself
}

/*
 * Guts of extension deletion.
 *
 * All we need do here is remove the pg_extension tuple itself.  Everything
 * else is taken care of by the dependency infrastructure.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RemoveExtensionById(extId: Oid) {
    pg_func!(RemoveExtensionById);
    let rel: Relation;
    let scandesc: SysScanDesc;
    let tuple: HeapTuple;
    let mut entry = MaybeUninit::<[ScanKeyData; 1]>::uninit();

    /*
     * Disallow deletion of any extension that's currently open for insertion;
     * else subsequent executions of recordDependencyOnCurrentExtension()
     * could create dangling pg_depend records that refer to a no-longer-valid
     * pg_extension OID.  This is needed not so much because we think people
     * might write "DROP EXTENSION foo" in foo's own script files, as because
     * errors in dependency management in extension script files could give
     * rise to cases where an extension is dropped as a result of recursing
     * from some contained object.  Because of that, we must test for the case
     * here, not at some higher level of the DROP EXTENSION command.
     */
    if extId == CurrentExtensionObject {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!(
                "cannot drop extension \"%s\" because it is being modified",
                get_extension_name(extId)
            )
        );
    }

    rel = table_open(ExtensionRelationId as Oid, RowExclusiveLock);

    ScanKeyInit(
        entry.as_mut_ptr().cast::<ScanKeyData>().offset(0),
        Anum_pg_extension_oid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(extId),
    );
    scandesc = systable_beginscan(
        rel,
        ExtensionOidIndexId as Oid,
        true,
        null_mut(),
        1,
        entry.as_mut_ptr().cast::<ScanKeyData>(),
    );

    tuple = systable_getnext(scandesc);

    /* We assume that there can be at most one matching tuple */
    if HeapTupleIsValid(tuple) {
        CatalogTupleDelete(rel, &raw const (*tuple).t_self);
    }

    systable_endscan(scandesc);

    table_close(rel, RowExclusiveLock);
}

/*
 * This function lists the available extensions (one row per primary control
 * file in the control directory).  We parse each control file and report the
 * interesting fields.
 *
 * The system view pg_available_extensions provides a user interface to this
 * SRF, adding information about whether the extensions are installed in the
 * current DB.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_available_extensions(fcinfo: FunctionCallInfo) -> Datum {
    let rsinfo: *mut ReturnSetInfo = (*fcinfo).resultinfo as *mut ReturnSetInfo;
    let locations: *mut List;
    let mut dir: *mut DIR;
    let mut de: *mut dirent;
    let mut found_ext: *mut List = NIL;

    /* Build tuplestore to hold the result rows */
    InitMaterializedSRF(fcinfo, 0);

    locations = get_extension_control_directories();

    foreach_ptr!(ExtensionLocation, location, location__state, locations, {
        dir = AllocateDir((*location).loc);

        /*
         * If the control directory doesn't exist, we want to silently return
         * an empty set.  Any other error will be reported by ReadDir.
         */
        if dir.is_null() && *errno() == ENOENT {
            /* do nothing */
        } else {
            /* while ((de = ReadDir(dir, location->loc)) != NULL) */
            loop {
                let control: *mut ExtensionControlFile;
                let extname: *mut c_char;
                let extname_str: *mut String;
                /* uninitialized in the C; zeroed below */
                let mut values: [Datum; 4] = [0; 4];
                /* uninitialized in the C; zeroed below */
                let mut nulls: [bool; 4] = [false; 4];

                de = ReadDir(dir, (*location).loc);
                if de.is_null() {
                    break;
                }

                if !is_extension_control_filename((&raw const (*de).d_name).cast::<c_char>()) {
                    continue;
                }

                /* extract extension name from 'name.control' filename */
                extname = pstrdup((&raw const (*de).d_name).cast::<c_char>());
                *strrchr(extname, b'.' as c_int) = b'\0' as c_char;

                /* ignore it if it's an auxiliary control file */
                if !strstr(extname, c"--".as_ptr()).is_null() {
                    continue;
                }

                /*
                 * Ignore already-found names.  They are not reachable by the
                 * path search, so don't show them.
                 */
                extname_str = makeString(extname);
                if list_member(found_ext, extname_str as *const c_void) {
                    continue;
                } else {
                    found_ext = lappend(found_ext, extname_str as *mut c_void);
                }

                control = new_ExtensionControlFile(extname);
                (*control).control_dir = pstrdup((*location).loc);
                parse_extension_control_file(control, null());

                memset(
                    values.as_mut_ptr().cast::<c_void>(),
                    0,
                    size_of::<[Datum; 4]>(),
                );
                memset(
                    nulls.as_mut_ptr().cast::<c_void>(),
                    0,
                    size_of::<[bool; 4]>(),
                );

                /* name */
                values[0] = DirectFunctionCall1(namein, CStringGetDatum((*control).name));
                /* default_version */
                if (*control).default_version.is_null() {
                    nulls[1] = true;
                } else {
                    values[1] = CStringGetTextDatum((*control).default_version);
                }

                /* location */
                values[2] = CStringGetTextDatum(get_extension_location(location));

                /* comment */
                if (*control).comment.is_null() {
                    nulls[3] = true;
                } else {
                    values[3] = CStringGetTextDatum((*control).comment);
                }

                tuplestore_putvalues(
                    (*rsinfo).setResult,
                    (*rsinfo).setDesc,
                    values.as_ptr(),
                    nulls.as_ptr(),
                );
            }

            FreeDir(dir);
        }
    });

    0 as Datum
}

/*
 * This function lists the available extension versions (one row per
 * extension installation script).  For each version, we parse the related
 * control file(s) and report the interesting fields.
 *
 * The system view pg_available_extension_versions provides a user interface
 * to this SRF, adding information about which versions are installed in the
 * current DB.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_available_extension_versions(fcinfo: FunctionCallInfo) -> Datum {
    let rsinfo: *mut ReturnSetInfo = (*fcinfo).resultinfo as *mut ReturnSetInfo;
    let locations: *mut List;
    let mut dir: *mut DIR;
    let mut de: *mut dirent;
    let mut found_ext: *mut List = NIL;

    /* Build tuplestore to hold the result rows */
    InitMaterializedSRF(fcinfo, 0);

    locations = get_extension_control_directories();

    foreach_ptr!(ExtensionLocation, location, location__state, locations, {
        dir = AllocateDir((*location).loc);

        /*
         * If the control directory doesn't exist, we want to silently return
         * an empty set.  Any other error will be reported by ReadDir.
         */
        if dir.is_null() && *errno() == ENOENT {
            /* do nothing */
        } else {
            /* while ((de = ReadDir(dir, location->loc)) != NULL) */
            loop {
                let control: *mut ExtensionControlFile;
                let extname: *mut c_char;
                let extname_str: *mut String;

                de = ReadDir(dir, (*location).loc);
                if de.is_null() {
                    break;
                }

                if !is_extension_control_filename((&raw const (*de).d_name).cast::<c_char>()) {
                    continue;
                }

                /* extract extension name from 'name.control' filename */
                extname = pstrdup((&raw const (*de).d_name).cast::<c_char>());
                *strrchr(extname, b'.' as c_int) = b'\0' as c_char;

                /* ignore it if it's an auxiliary control file */
                if !strstr(extname, c"--".as_ptr()).is_null() {
                    continue;
                }

                /*
                 * Ignore already-found names.  They are not reachable by the
                 * path search, so don't show them.
                 */
                extname_str = makeString(extname);
                if list_member(found_ext, extname_str as *const c_void) {
                    continue;
                } else {
                    found_ext = lappend(found_ext, extname_str as *mut c_void);
                }

                /* read the control file */
                control = new_ExtensionControlFile(extname);
                (*control).control_dir = pstrdup((*location).loc);
                parse_extension_control_file(control, null());

                /* scan extension's script directory for install scripts */
                get_available_versions_for_extension(
                    control,
                    (*rsinfo).setResult,
                    (*rsinfo).setDesc,
                    location,
                );
            }

            FreeDir(dir);
        }
    });

    0 as Datum
}

/*
 * Inner loop for pg_available_extension_versions:
 *		read versions of one extension, add rows to tupstore
 */
unsafe fn get_available_versions_for_extension(
    pcontrol: *mut ExtensionControlFile,
    tupstore: *mut Tuplestorestate,
    tupdesc: TupleDesc,
    location: *mut ExtensionLocation,
) {
    let evi_list: *mut List;
    let mut lc: *mut ListCell;

    /* Extract the version update graph from the script directory */
    evi_list = get_ext_ver_list(pcontrol);

    /* For each installable version ... */
    foreach!(lc, evi_list, {
        let evi: *mut ExtensionVersionInfo = *lfirst(lc) as *mut ExtensionVersionInfo;
        let mut control: *mut ExtensionControlFile;
        /* uninitialized in the C; zeroed below */
        let mut values: [Datum; 9] = [0; 9];
        /* uninitialized in the C; zeroed below */
        let mut nulls: [bool; 9] = [false; 9];
        let mut lc2: *mut ListCell;

        if !(*evi).installable {
            continue;
        }

        /*
         * Fetch parameters for specific version (pcontrol is not changed)
         */
        control = read_extension_aux_control_file(pcontrol, (*evi).name);

        memset(
            values.as_mut_ptr().cast::<c_void>(),
            0,
            size_of::<[Datum; 9]>(),
        );
        memset(
            nulls.as_mut_ptr().cast::<c_void>(),
            0,
            size_of::<[bool; 9]>(),
        );

        /* name */
        values[0] = DirectFunctionCall1(namein, CStringGetDatum((*control).name));
        /* version */
        values[1] = CStringGetTextDatum((*evi).name);
        /* superuser */
        values[2] = BoolGetDatum((*control).superuser);
        /* trusted */
        values[3] = BoolGetDatum((*control).trusted);
        /* relocatable */
        values[4] = BoolGetDatum((*control).relocatable);
        /* schema */
        if (*control).schema.is_null() {
            nulls[5] = true;
        } else {
            values[5] = DirectFunctionCall1(namein, CStringGetDatum((*control).schema));
        }
        /* requires */
        if (*control).requires == NIL {
            nulls[6] = true;
        } else {
            values[6] = convert_requires_to_datum((*control).requires);
        }

        /* location */
        values[7] = CStringGetTextDatum(get_extension_location(location));

        /* comment */
        if (*control).comment.is_null() {
            nulls[8] = true;
        } else {
            values[8] = CStringGetTextDatum((*control).comment);
        }

        tuplestore_putvalues(tupstore, tupdesc, values.as_ptr(), nulls.as_ptr());

        /*
         * Find all non-directly-installable versions that would be installed
         * starting from this version, and report them, inheriting the
         * parameters that aren't changed in updates from this version.
         */
        foreach!(lc2, evi_list, {
            let evi2: *mut ExtensionVersionInfo = *lfirst(lc2) as *mut ExtensionVersionInfo;
            /* uninitialized in the C; set by find_install_path() */
            let mut best_path: *mut List = NIL;

            if (*evi2).installable {
                continue;
            }
            if find_install_path(evi_list, evi2, &raw mut best_path) == evi {
                /*
                 * Fetch parameters for this version (pcontrol is not changed)
                 */
                control = read_extension_aux_control_file(pcontrol, (*evi2).name);

                /* name stays the same */
                /* version */
                values[1] = CStringGetTextDatum((*evi2).name);
                /* superuser */
                values[2] = BoolGetDatum((*control).superuser);
                /* trusted */
                values[3] = BoolGetDatum((*control).trusted);
                /* relocatable */
                values[4] = BoolGetDatum((*control).relocatable);
                /* schema stays the same */
                /* requires */
                if (*control).requires == NIL {
                    nulls[6] = true;
                } else {
                    values[6] = convert_requires_to_datum((*control).requires);
                    nulls[6] = false;
                }
                /* comment and location stay the same */

                tuplestore_putvalues(tupstore, tupdesc, values.as_ptr(), nulls.as_ptr());
            }
        });
    });
}

/*
 * Test whether the given extension exists (not whether it's installed)
 *
 * This checks for the existence of a matching control file in the extension
 * directory.  That's not a bulletproof check, since the file might be
 * invalid, but this is only used for hints so it doesn't have to be 100%
 * right.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn extension_file_exists(extensionName: *const c_char) -> bool {
    let mut result: bool = false;
    let locations: *mut List;
    let mut dir: *mut DIR;
    let mut de: *mut dirent;

    locations = get_extension_control_directories();

    foreach_ptr!(ExtensionLocation, location, location__state, locations, {
        dir = AllocateDir((*location).loc);

        /*
         * If the control directory doesn't exist, we want to silently return
         * false.  Any other error will be reported by ReadDir.
         */
        if dir.is_null() && *errno() == ENOENT {
            /* do nothing */
        } else {
            /* while ((de = ReadDir(dir, location->loc)) != NULL) */
            loop {
                let extname: *mut c_char;

                de = ReadDir(dir, (*location).loc);
                if de.is_null() {
                    break;
                }

                if !is_extension_control_filename((&raw const (*de).d_name).cast::<c_char>()) {
                    continue;
                }

                /* extract extension name from 'name.control' filename */
                extname = pstrdup((&raw const (*de).d_name).cast::<c_char>());
                *strrchr(extname, b'.' as c_int) = b'\0' as c_char;

                /* ignore it if it's an auxiliary control file */
                if !strstr(extname, c"--".as_ptr()).is_null() {
                    continue;
                }

                /* done if it matches request */
                if strcmp(extname, extensionName) == 0 {
                    result = true;
                    break;
                }
            }

            FreeDir(dir);
        }
        if result {
            break;
        }
    });

    result
}

/*
 * Convert a list of extension names to a name[] Datum
 */
unsafe fn convert_requires_to_datum(requires: *mut List) -> Datum {
    let datums: *mut Datum;
    let mut ndatums: c_int;
    let a: *mut ArrayType;
    let mut lc: *mut ListCell;

    ndatums = list_length(requires);
    /* ndatums * sizeof(Datum) is computed in size_t */
    datums = palloc((ndatums as Size).wrapping_mul(size_of::<Datum>())) as *mut Datum;
    ndatums = 0;
    foreach!(lc, requires, {
        let curreq: *mut c_char = *lfirst(lc) as *mut c_char;

        /* datums[ndatums++] = ...; ndatums stays below the list's length */
        *datums.offset(ndatums as isize) = DirectFunctionCall1(namein, CStringGetDatum(curreq));
        ndatums += 1;
    });
    a = construct_array_builtin(datums, ndatums, NAMEOID as Oid);
    PointerGetDatum(a)
}

/*
 * This function reports the version update paths that exist for the
 * specified extension.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_extension_update_paths(fcinfo: FunctionCallInfo) -> Datum {
    let extname: Name = PG_GETARG_NAME(fcinfo, 0);
    let rsinfo: *mut ReturnSetInfo = (*fcinfo).resultinfo as *mut ReturnSetInfo;
    let evi_list: *mut List;
    let control: *mut ExtensionControlFile;
    let mut lc1: *mut ListCell;

    /* Check extension name validity before any filesystem access */
    check_valid_extension_name(NameStr(extname));

    /* Build tuplestore to hold the result rows */
    InitMaterializedSRF(fcinfo, 0);

    /* Read the extension's control file */
    control = read_extension_control_file(NameStr(extname));

    /* Extract the version update graph from the script directory */
    evi_list = get_ext_ver_list(control);

    /* Iterate over all pairs of versions */
    foreach!(lc1, evi_list, {
        let evi1: *mut ExtensionVersionInfo = *lfirst(lc1) as *mut ExtensionVersionInfo;
        let mut lc2: *mut ListCell;

        foreach!(lc2, evi_list, {
            let evi2: *mut ExtensionVersionInfo = *lfirst(lc2) as *mut ExtensionVersionInfo;
            let path: *mut List;
            /* uninitialized in the C; zeroed below */
            let mut values: [Datum; 3] = [0; 3];
            /* uninitialized in the C; zeroed below */
            let mut nulls: [bool; 3] = [false; 3];

            if evi1 == evi2 {
                continue;
            }

            /* Find shortest path from evi1 to evi2 */
            path = find_update_path(evi_list, evi1, evi2, false, true);

            /* Emit result row */
            memset(
                values.as_mut_ptr().cast::<c_void>(),
                0,
                size_of::<[Datum; 3]>(),
            );
            memset(
                nulls.as_mut_ptr().cast::<c_void>(),
                0,
                size_of::<[bool; 3]>(),
            );

            /* source */
            values[0] = CStringGetTextDatum((*evi1).name);
            /* target */
            values[1] = CStringGetTextDatum((*evi2).name);
            /* path */
            if path == NIL {
                nulls[2] = true;
            } else {
                let mut pathbuf = MaybeUninit::<StringInfoData>::uninit();
                let mut lcv: *mut ListCell;

                initStringInfo(pathbuf.as_mut_ptr());
                /* The path doesn't include start vertex, but show it */
                appendStringInfoString(pathbuf.as_mut_ptr(), (*evi1).name);
                foreach!(lcv, path, {
                    let versionName: *mut c_char = *lfirst(lcv) as *mut c_char;

                    appendStringInfoString(pathbuf.as_mut_ptr(), c"--".as_ptr());
                    appendStringInfoString(pathbuf.as_mut_ptr(), versionName);
                });
                values[2] = CStringGetTextDatum((*pathbuf.as_ptr()).data);
                pfree((*pathbuf.as_ptr()).data as *mut c_void);
            }

            tuplestore_putvalues(
                (*rsinfo).setResult,
                (*rsinfo).setDesc,
                values.as_ptr(),
                nulls.as_ptr(),
            );
        });
    });

    0 as Datum
}

/*
 * pg_extension_config_dump
 *
 * Record information about a configuration table that belongs to an
 * extension being created, but whose contents should be dumped in whole
 * or in part during pg_dump.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_extension_config_dump(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_extension_config_dump);
    let tableoid: Oid = PG_GETARG_OID(fcinfo, 0);
    let wherecond: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let tablename: *mut c_char;
    let extRel: Relation;
    let mut key = MaybeUninit::<[ScanKeyData; 1]>::uninit();
    let extScan: SysScanDesc;
    let mut extTup: HeapTuple;
    let mut arrayDatum: Datum;
    let mut elementDatum: Datum;
    let arrayLength: c_int;
    let mut arrayIndex: c_int;
    /* uninitialized in the C; set by heap_getattr() */
    let mut isnull: bool = false;
    /* uninitialized in the C; zeroed below */
    let mut repl_val: [Datum; Natts_pg_extension as usize] = [0; Natts_pg_extension as usize];
    /* uninitialized in the C; zeroed below */
    let mut repl_null: [bool; Natts_pg_extension as usize] = [false; Natts_pg_extension as usize];
    /* uninitialized in the C; zeroed below */
    let mut repl_repl: [bool; Natts_pg_extension as usize] = [false; Natts_pg_extension as usize];
    let mut a: *mut ArrayType;

    /*
     * We only allow this to be called from an extension's SQL script. We
     * shouldn't need any permissions check beyond that.  No concurrent
     * session can mutate the extension: ALTER EXTENSION UPDATE locks the
     * extension; during CREATE EXTENSION, it is not yet committed.
     */
    if !creating_extension {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!(
                "%s can only be called from an SQL script executed by CREATE EXTENSION",
                c"pg_extension_config_dump()".as_ptr()
            )
        );
    }

    /*
     * Check that the table exists and is a member of the extension being
     * created.  This ensures that we don't need to register an additional
     * dependency to protect the extconfig entry.
     */
    tablename = get_rel_name(tableoid);
    if tablename.is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_TABLE),
            errmsg!("OID %u does not refer to a table", tableoid)
        );
    }
    if getExtensionOfObject(RelationRelationId as Oid, tableoid) != CurrentExtensionObject {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!(
                "table \"%s\" is not a member of the extension being created",
                tablename
            )
        );
    }

    /*
     * Add the table OID and WHERE condition to the extension's extconfig and
     * extcondition arrays.
     *
     * If the table is already in extconfig, treat this as an update of the
     * WHERE condition.
     */

    /* Find the pg_extension tuple */
    extRel = table_open(ExtensionRelationId as Oid, RowExclusiveLock);

    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(0),
        Anum_pg_extension_oid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(CurrentExtensionObject),
    );

    extScan = systable_beginscan(
        extRel,
        ExtensionOidIndexId as Oid,
        true,
        null_mut(),
        1,
        key.as_mut_ptr().cast::<ScanKeyData>(),
    );

    extTup = systable_getnext(extScan);

    if !HeapTupleIsValid(extTup) {
        /* should not happen */
        elog!(
            ERROR,
            "could not find tuple for extension %u",
            CurrentExtensionObject
        );
    }

    memset(
        repl_val.as_mut_ptr().cast::<c_void>(),
        0,
        size_of::<[Datum; Natts_pg_extension as usize]>(),
    );
    memset(
        repl_null.as_mut_ptr().cast::<c_void>(),
        false as c_int,
        size_of::<[bool; Natts_pg_extension as usize]>(),
    );
    memset(
        repl_repl.as_mut_ptr().cast::<c_void>(),
        false as c_int,
        size_of::<[bool; Natts_pg_extension as usize]>(),
    );

    /* Build or modify the extconfig value */
    elementDatum = ObjectIdGetDatum(tableoid);

    arrayDatum = heap_getattr(
        extTup,
        Anum_pg_extension_extconfig,
        RelationGetDescr(extRel),
        &raw mut isnull,
    );
    if isnull {
        /* Previously empty extconfig, so build 1-element array */
        arrayLength = 0;
        arrayIndex = 1;

        a = construct_array_builtin(&raw mut elementDatum, 1, OIDOID as Oid);
    } else {
        /* Modify or extend existing extconfig array */
        let arrayData: *mut Oid;
        let mut i: c_int;

        a = DatumGetArrayTypeP(arrayDatum);

        arrayLength = *ARR_DIMS(a);
        if ARR_NDIM(a) != 1
            || *ARR_LBOUND(a) != 1
            || arrayLength < 0
            || ARR_HASNULL(a)
            || ARR_ELEMTYPE(a) != OIDOID as Oid
        {
            elog!(ERROR, "extconfig is not a 1-D Oid array");
        }
        arrayData = ARR_DATA_PTR(a) as *mut Oid;

        arrayIndex = arrayLength.wrapping_add(1); /* set up to add after end */

        i = 0;
        while i < arrayLength {
            if *arrayData.offset(i as isize) == tableoid {
                arrayIndex = i + 1; /* replace this element instead */
                break;
            }
            i += 1;
        }

        a = array_set(
            a,
            1,
            &raw mut arrayIndex,
            elementDatum,
            false,
            -1,                        /* varlena array */
            size_of::<Oid>() as c_int, /* OID's typlen */
            true,                      /* OID's typbyval */
            TYPALIGN_INT as c_char,    /* OID's typalign */
        );
    }
    repl_val[(Anum_pg_extension_extconfig - 1) as usize] = PointerGetDatum(a);
    repl_repl[(Anum_pg_extension_extconfig - 1) as usize] = true;

    /* Build or modify the extcondition value */
    elementDatum = PointerGetDatum(wherecond);

    arrayDatum = heap_getattr(
        extTup,
        Anum_pg_extension_extcondition,
        RelationGetDescr(extRel),
        &raw mut isnull,
    );
    if isnull {
        if arrayLength != 0 {
            elog!(ERROR, "extconfig and extcondition arrays do not match");
        }

        a = construct_array_builtin(&raw mut elementDatum, 1, TEXTOID as Oid);
    } else {
        a = DatumGetArrayTypeP(arrayDatum);

        if ARR_NDIM(a) != 1
            || *ARR_LBOUND(a) != 1
            || ARR_HASNULL(a)
            || ARR_ELEMTYPE(a) != TEXTOID as Oid
        {
            elog!(ERROR, "extcondition is not a 1-D text array");
        }
        if *ARR_DIMS(a) != arrayLength {
            elog!(ERROR, "extconfig and extcondition arrays do not match");
        }

        /* Add or replace at same index as in extconfig */
        a = array_set(
            a,
            1,
            &raw mut arrayIndex,
            elementDatum,
            false,
            -1,                     /* varlena array */
            -1,                     /* TEXT's typlen */
            false,                  /* TEXT's typbyval */
            TYPALIGN_INT as c_char, /* TEXT's typalign */
        );
    }
    repl_val[(Anum_pg_extension_extcondition - 1) as usize] = PointerGetDatum(a);
    repl_repl[(Anum_pg_extension_extcondition - 1) as usize] = true;

    extTup = heap_modify_tuple(
        extTup,
        RelationGetDescr(extRel),
        repl_val.as_ptr(),
        repl_null.as_ptr(),
        repl_repl.as_ptr(),
    );

    CatalogTupleUpdate(extRel, &raw const (*extTup).t_self, extTup);

    systable_endscan(extScan);

    table_close(extRel, RowExclusiveLock);

    /* PG_RETURN_VOID() */
    0 as Datum
}

/*
 * pg_get_loaded_modules
 *
 * SQL-callable function to get per-loaded-module information.  Modules
 * (shared libraries) aren't necessarily one-to-one with extensions, but
 * they're sufficiently closely related to make this file a good home.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_get_loaded_modules(fcinfo: FunctionCallInfo) -> Datum {
    let rsinfo: *mut ReturnSetInfo = (*fcinfo).resultinfo as *mut ReturnSetInfo;
    let mut file_scanner: *mut DynamicFileList;

    /* Build tuplestore to hold the result rows */
    InitMaterializedSRF(fcinfo, 0);

    file_scanner = get_first_loaded_module();
    while !file_scanner.is_null() {
        /* uninitialized in the C; set by get_loaded_module_details() */
        let mut library_path: *const c_char = null();
        let mut module_name: *const c_char = null();
        let mut module_version: *const c_char = null();
        let sep: *const c_char;
        let mut values: [Datum; 3] = [0; 3];
        let mut nulls: [bool; 3] = [false; 3];

        get_loaded_module_details(
            file_scanner,
            &raw mut library_path,
            &raw mut module_name,
            &raw mut module_version,
        );

        if module_name.is_null() {
            nulls[0] = true;
        } else {
            values[0] = CStringGetTextDatum(module_name);
        }
        if module_version.is_null() {
            nulls[1] = true;
        } else {
            values[1] = CStringGetTextDatum(module_version);
        }

        /* For security reasons, we don't show the directory path */
        sep = last_dir_separator(library_path);
        if !sep.is_null() {
            library_path = sep.add(1);
        }
        values[2] = CStringGetTextDatum(library_path);

        tuplestore_putvalues(
            (*rsinfo).setResult,
            (*rsinfo).setDesc,
            values.as_ptr(),
            nulls.as_ptr(),
        );

        file_scanner = get_next_loaded_module(file_scanner);
    }

    0 as Datum
}

/*
 * extension_config_remove
 *
 * Remove the specified table OID from extension's extconfig, if present.
 * This is not currently exposed as a function, but it could be;
 * for now, we just invoke it from ALTER EXTENSION DROP.
 */
unsafe fn extension_config_remove(extensionoid: Oid, tableoid: Oid) {
    pg_func!(extension_config_remove);
    let extRel: Relation;
    let mut key = MaybeUninit::<[ScanKeyData; 1]>::uninit();
    let extScan: SysScanDesc;
    let mut extTup: HeapTuple;
    let mut arrayDatum: Datum;
    let arrayLength: c_int;
    let mut arrayIndex: c_int;
    /* uninitialized in the C; set by heap_getattr() */
    let mut isnull: bool = false;
    /* uninitialized in the C; zeroed below */
    let mut repl_val: [Datum; Natts_pg_extension as usize] = [0; Natts_pg_extension as usize];
    /* uninitialized in the C; zeroed below */
    let mut repl_null: [bool; Natts_pg_extension as usize] = [false; Natts_pg_extension as usize];
    /* uninitialized in the C; zeroed below */
    let mut repl_repl: [bool; Natts_pg_extension as usize] = [false; Natts_pg_extension as usize];
    let mut a: *mut ArrayType;

    /* Find the pg_extension tuple */
    extRel = table_open(ExtensionRelationId as Oid, RowExclusiveLock);

    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(0),
        Anum_pg_extension_oid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(extensionoid),
    );

    extScan = systable_beginscan(
        extRel,
        ExtensionOidIndexId as Oid,
        true,
        null_mut(),
        1,
        key.as_mut_ptr().cast::<ScanKeyData>(),
    );

    extTup = systable_getnext(extScan);

    if !HeapTupleIsValid(extTup) {
        /* should not happen */
        elog!(ERROR, "could not find tuple for extension %u", extensionoid);
    }

    /* Search extconfig for the tableoid */
    arrayDatum = heap_getattr(
        extTup,
        Anum_pg_extension_extconfig,
        RelationGetDescr(extRel),
        &raw mut isnull,
    );
    if isnull {
        /* nothing to do */
        a = null_mut();
        arrayLength = 0;
        arrayIndex = -1;
    } else {
        let arrayData: *mut Oid;
        let mut i: c_int;

        a = DatumGetArrayTypeP(arrayDatum);

        arrayLength = *ARR_DIMS(a);
        if ARR_NDIM(a) != 1
            || *ARR_LBOUND(a) != 1
            || arrayLength < 0
            || ARR_HASNULL(a)
            || ARR_ELEMTYPE(a) != OIDOID as Oid
        {
            elog!(ERROR, "extconfig is not a 1-D Oid array");
        }
        arrayData = ARR_DATA_PTR(a) as *mut Oid;

        arrayIndex = -1; /* flag for no deletion needed */

        i = 0;
        while i < arrayLength {
            if *arrayData.offset(i as isize) == tableoid {
                arrayIndex = i; /* index to remove */
                break;
            }
            i += 1;
        }
    }

    /* If tableoid is not in extconfig, nothing to do */
    if arrayIndex < 0 {
        systable_endscan(extScan);
        table_close(extRel, RowExclusiveLock);
        return;
    }

    /* Modify or delete the extconfig value */
    memset(
        repl_val.as_mut_ptr().cast::<c_void>(),
        0,
        size_of::<[Datum; Natts_pg_extension as usize]>(),
    );
    memset(
        repl_null.as_mut_ptr().cast::<c_void>(),
        false as c_int,
        size_of::<[bool; Natts_pg_extension as usize]>(),
    );
    memset(
        repl_repl.as_mut_ptr().cast::<c_void>(),
        false as c_int,
        size_of::<[bool; Natts_pg_extension as usize]>(),
    );

    if arrayLength <= 1 {
        /* removing only element, just set array to null */
        repl_null[(Anum_pg_extension_extconfig - 1) as usize] = true;
    } else {
        /* squeeze out the target element */
        /* uninitialized in the C; set by deconstruct_array_builtin() */
        let mut dvalues: *mut Datum = null_mut();
        let mut nelems: c_int = 0;
        let mut i: c_int;

        /* We already checked there are no nulls */
        deconstruct_array_builtin(
            a,
            OIDOID as Oid,
            &raw mut dvalues,
            null_mut(),
            &raw mut nelems,
        );

        /* arrayLength > 1 here, so arrayLength - 1 and i + 1 cannot overflow */
        i = arrayIndex;
        while i < arrayLength - 1 {
            *dvalues.offset(i as isize) = *dvalues.offset((i + 1) as isize);
            i += 1;
        }

        a = construct_array_builtin(dvalues, arrayLength - 1, OIDOID as Oid);

        repl_val[(Anum_pg_extension_extconfig - 1) as usize] = PointerGetDatum(a);
    }
    repl_repl[(Anum_pg_extension_extconfig - 1) as usize] = true;

    /* Modify or delete the extcondition value */
    arrayDatum = heap_getattr(
        extTup,
        Anum_pg_extension_extcondition,
        RelationGetDescr(extRel),
        &raw mut isnull,
    );
    if isnull {
        elog!(ERROR, "extconfig and extcondition arrays do not match");
    } else {
        a = DatumGetArrayTypeP(arrayDatum);

        if ARR_NDIM(a) != 1
            || *ARR_LBOUND(a) != 1
            || ARR_HASNULL(a)
            || ARR_ELEMTYPE(a) != TEXTOID as Oid
        {
            elog!(ERROR, "extcondition is not a 1-D text array");
        }
        if *ARR_DIMS(a) != arrayLength {
            elog!(ERROR, "extconfig and extcondition arrays do not match");
        }
    }

    if arrayLength <= 1 {
        /* removing only element, just set array to null */
        repl_null[(Anum_pg_extension_extcondition - 1) as usize] = true;
    } else {
        /* squeeze out the target element */
        /* uninitialized in the C; set by deconstruct_array_builtin() */
        let mut dvalues: *mut Datum = null_mut();
        let mut nelems: c_int = 0;
        let mut i: c_int;

        /* We already checked there are no nulls */
        deconstruct_array_builtin(
            a,
            TEXTOID as Oid,
            &raw mut dvalues,
            null_mut(),
            &raw mut nelems,
        );

        /* arrayLength > 1 here, so arrayLength - 1 and i + 1 cannot overflow */
        i = arrayIndex;
        while i < arrayLength - 1 {
            *dvalues.offset(i as isize) = *dvalues.offset((i + 1) as isize);
            i += 1;
        }

        a = construct_array_builtin(dvalues, arrayLength - 1, TEXTOID as Oid);

        repl_val[(Anum_pg_extension_extcondition - 1) as usize] = PointerGetDatum(a);
    }
    repl_repl[(Anum_pg_extension_extcondition - 1) as usize] = true;

    extTup = heap_modify_tuple(
        extTup,
        RelationGetDescr(extRel),
        repl_val.as_ptr(),
        repl_null.as_ptr(),
        repl_repl.as_ptr(),
    );

    CatalogTupleUpdate(extRel, &raw const (*extTup).t_self, extTup);

    systable_endscan(extScan);

    table_close(extRel, RowExclusiveLock);
}

/*
 * Execute ALTER EXTENSION SET SCHEMA
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AlterExtensionNamespace(
    extensionName: *const c_char,
    newschema: *const c_char,
    oldschema: *mut Oid,
) -> ObjectAddress {
    pg_func!(AlterExtensionNamespace);
    let extAddr: ObjectAddress;
    let extensionOid: Oid;
    let nspOid: Oid;
    let oldNspOid: Oid;
    let aclresult: AclResult;
    let extRel: Relation;
    let mut key = MaybeUninit::<[ScanKeyData; 2]>::uninit();
    let extScan: SysScanDesc;
    let mut extTup: HeapTuple;
    let extForm: Form_pg_extension;
    let depRel: Relation;
    let depScan: SysScanDesc;
    let mut depTup: HeapTuple;
    let objsMoved: *mut ObjectAddresses;

    extAddr = get_object_address(
        OBJECT_EXTENSION,
        makeString(pstrdup(extensionName)) as *mut Node,
        null_mut(),
        ShareUpdateExclusiveLock,
        false,
    );
    extensionOid = extAddr.objectId;

    nspOid = LookupCreationNamespace(newschema);

    /*
     * Permission check: must own extension.  Note that we don't bother to
     * check ownership of the individual member objects ...
     */
    if !object_ownercheck(ExtensionRelationId as Oid, extensionOid, GetUserId()) {
        aclcheck_error(ACLCHECK_NOT_OWNER, OBJECT_EXTENSION, extensionName);
    }

    /* Permission check: must have creation rights in target namespace */
    aclresult = object_aclcheck(
        NamespaceRelationId as Oid,
        nspOid,
        GetUserId(),
        ACL_CREATE as AclMode,
    );
    if aclresult != ACLCHECK_OK {
        aclcheck_error(aclresult, OBJECT_SCHEMA, newschema);
    }

    /*
     * If the schema is currently a member of the extension, disallow moving
     * the extension into the schema.  That would create a dependency loop.
     */
    if getExtensionOfObject(NamespaceRelationId as Oid, nspOid) == extensionOid {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!(
                "cannot move extension \"%s\" into schema \"%s\" because the extension contains the schema",
                extensionName,
                newschema
            )
        );
    }

    /* Locate the pg_extension tuple */
    extRel = table_open(ExtensionRelationId as Oid, RowExclusiveLock);

    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(0),
        Anum_pg_extension_oid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(extensionOid),
    );

    extScan = systable_beginscan(
        extRel,
        ExtensionOidIndexId as Oid,
        true,
        null_mut(),
        1,
        key.as_mut_ptr().cast::<ScanKeyData>(),
    );

    extTup = systable_getnext(extScan);

    if !HeapTupleIsValid(extTup) {
        /* should not happen */
        elog!(ERROR, "could not find tuple for extension %u", extensionOid);
    }

    /* Copy tuple so we can modify it below */
    extTup = heap_copytuple(extTup);
    extForm = GETSTRUCT(extTup) as Form_pg_extension;

    systable_endscan(extScan);

    /*
     * If the extension is already in the target schema, just silently do
     * nothing.
     */
    if (*extForm).extnamespace == nspOid {
        table_close(extRel, RowExclusiveLock);
        return InvalidObjectAddress;
    }

    /* Check extension is supposed to be relocatable */
    if !(*extForm).extrelocatable {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!(
                "extension \"%s\" does not support SET SCHEMA",
                NameStr(&raw const (*extForm).extname)
            )
        );
    }

    objsMoved = new_object_addresses();

    /* store the OID of the namespace to-be-changed */
    oldNspOid = (*extForm).extnamespace;

    /*
     * Scan pg_depend to find objects that depend directly on the extension,
     * and alter each one's schema.
     */
    depRel = table_open(DependRelationId as Oid, AccessShareLock);

    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(0),
        Anum_pg_depend_refclassid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(ExtensionRelationId as Oid),
    );
    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(1),
        Anum_pg_depend_refobjid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(extensionOid),
    );

    depScan = systable_beginscan(
        depRel,
        DependReferenceIndexId as Oid,
        true,
        null_mut(),
        2,
        key.as_mut_ptr().cast::<ScanKeyData>(),
    );

    /* while (HeapTupleIsValid(depTup = systable_getnext(depScan))) */
    loop {
        depTup = systable_getnext(depScan);
        if !HeapTupleIsValid(depTup) {
            break;
        }
        let pg_depend: Form_pg_depend = GETSTRUCT(depTup) as Form_pg_depend;
        /* uninitialized in the C */
        let mut dep: ObjectAddress = ObjectAddress {
            classId: 0,
            objectId: 0,
            objectSubId: 0,
        };
        let dep_oldNspOid: Oid;

        /*
         * If a dependent extension has a no_relocate request for this
         * extension, disallow SET SCHEMA.  (XXX it's a bit ugly to do this in
         * the same loop that's actually executing the renames: we may detect
         * the error condition only after having expended a fair amount of
         * work.  However, the alternative is to do two scans of pg_depend,
         * which seems like optimizing for failure cases.  The rename work
         * will all roll back cleanly enough if we do fail here.)
         */
        if (*pg_depend).deptype == DEPENDENCY_NORMAL as c_char
            && (*pg_depend).classid == ExtensionRelationId as Oid
        {
            let depextname: *mut c_char = get_extension_name((*pg_depend).objid);
            let dcontrol: *mut ExtensionControlFile;
            let mut lc: *mut ListCell;

            dcontrol = read_extension_control_file(depextname);
            foreach!(lc, (*dcontrol).no_relocate, {
                let nrextname: *mut c_char = *lfirst(lc) as *mut c_char;

                if strcmp(nrextname, NameStr(&raw const (*extForm).extname)) == 0 {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                        errmsg!(
                            "cannot SET SCHEMA of extension \"%s\" because other extensions prevent it",
                            NameStr(&raw const (*extForm).extname)
                        ),
                        errdetail!(
                            "Extension \"%s\" requests no relocation of extension \"%s\".",
                            depextname,
                            NameStr(&raw const (*extForm).extname)
                        )
                    );
                }
            });
        }

        /*
         * Otherwise, ignore non-membership dependencies.  (Currently, the
         * only other case we could see here is a normal dependency from
         * another extension.)
         */
        if (*pg_depend).deptype != DEPENDENCY_EXTENSION as c_char {
            continue;
        }

        dep.classId = (*pg_depend).classid;
        dep.objectId = (*pg_depend).objid;
        dep.objectSubId = (*pg_depend).objsubid;

        if dep.objectSubId != 0 {
            /* should not happen */
            elog!(ERROR, "extension should not have a sub-object dependency");
        }

        /* Relocate the object */
        dep_oldNspOid = AlterObjectNamespace_oid(dep.classId, dep.objectId, nspOid, objsMoved);

        /*
         * If not all the objects had the same old namespace (ignoring any
         * that are not in namespaces or are dependent types), complain.
         */
        if dep_oldNspOid != InvalidOid && dep_oldNspOid != oldNspOid {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!(
                    "extension \"%s\" does not support SET SCHEMA",
                    NameStr(&raw const (*extForm).extname)
                ),
                errdetail!(
                    "%s is not in the extension's schema \"%s\".",
                    getObjectDescription(&raw const dep, false),
                    get_namespace_name(oldNspOid)
                )
            );
        }
    }

    /* report old schema, if caller wants it */
    if !oldschema.is_null() {
        *oldschema = oldNspOid;
    }

    systable_endscan(depScan);

    relation_close(depRel, AccessShareLock);

    /* Now adjust pg_extension.extnamespace */
    (*extForm).extnamespace = nspOid;

    CatalogTupleUpdate(extRel, &raw const (*extTup).t_self, extTup);

    table_close(extRel, RowExclusiveLock);

    /* update dependency to point to the new schema */
    if changeDependencyFor(
        ExtensionRelationId as Oid,
        extensionOid,
        NamespaceRelationId as Oid,
        oldNspOid,
        nspOid,
    ) != 1
    {
        elog!(
            ERROR,
            "could not change schema dependency for extension %s",
            NameStr(&raw const (*extForm).extname)
        );
    }

    InvokeObjectPostAlterHook(ExtensionRelationId as Oid, extensionOid, 0);

    extAddr
}

/*
 * Execute ALTER EXTENSION UPDATE
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecAlterExtensionStmt(
    pstate: *mut ParseState,
    stmt: *mut AlterExtensionStmt,
) -> ObjectAddress {
    pg_func!(ExecAlterExtensionStmt);
    let address: ObjectAddress;
    let mut d_new_version: *mut DefElem = null_mut();
    let versionName: *mut c_char;
    let oldVersionName: *mut c_char;
    let control: *mut ExtensionControlFile;
    let extensionOid: Oid;
    let extRel: Relation;
    let mut key = MaybeUninit::<[ScanKeyData; 1]>::uninit();
    let extScan: SysScanDesc;
    let extTup: HeapTuple;
    let updateVersions: *mut List;
    let datum: Datum;
    /* uninitialized in the C; set by heap_getattr() */
    let mut isnull: bool = false;
    let mut lc: *mut ListCell;

    /*
     * We use global variables to track the extension being created, so we can
     * create/update only one extension at the same time.
     */
    if creating_extension {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("nested ALTER EXTENSION is not supported")
        );
    }

    /*----------
     * Lock the extension --- it must already exist in pg_extension.  Exclude
     * other ALTER EXTENSION UPDATE backends; the alternative is not useful
     * beyond constructing attacks and would allow this sequence of events:
     *
     * - I choose script files based on the latest committed extversion.
     * - Concurrent ALTER EXTENSION UPDATE commits.
     * - I enter ApplyExtensionUpdates() and run script files not appropriate
     *   for the latest committed extversion.
     */
    address = get_object_address(
        OBJECT_EXTENSION,
        makeString((*stmt).extname) as *mut Node,
        null_mut(),
        ShareUpdateExclusiveLock,
        false,
    );
    extensionOid = address.objectId;

    extRel = table_open(ExtensionRelationId as Oid, AccessShareLock);

    ScanKeyInit(
        key.as_mut_ptr().cast::<ScanKeyData>().offset(0),
        Anum_pg_extension_oid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(extensionOid),
    );

    extScan = systable_beginscan(
        extRel,
        ExtensionOidIndexId as Oid,
        true,
        null_mut(),
        1,
        key.as_mut_ptr().cast::<ScanKeyData>(),
    );

    extTup = systable_getnext(extScan);

    if !HeapTupleIsValid(extTup) {
        /* should not happen */
        elog!(ERROR, "could not find tuple for extension %u", extensionOid);
    }

    /*
     * Determine the existing version we are updating from
     */
    datum = heap_getattr(
        extTup,
        Anum_pg_extension_extversion,
        RelationGetDescr(extRel),
        &raw mut isnull,
    );
    if isnull {
        elog!(ERROR, "extversion is null");
    }
    oldVersionName = text_to_cstring(DatumGetTextPP(datum));

    systable_endscan(extScan);

    table_close(extRel, AccessShareLock);

    /* Permission check: must own extension */
    if !object_ownercheck(ExtensionRelationId as Oid, extensionOid, GetUserId()) {
        aclcheck_error(ACLCHECK_NOT_OWNER, OBJECT_EXTENSION, (*stmt).extname);
    }

    /*
     * Read the primary control file.  Note we assume that it does not contain
     * any non-ASCII data, so there is no need to worry about encoding at this
     * point.
     */
    control = read_extension_control_file((*stmt).extname);

    /*
     * Read the statement option list
     */
    foreach!(lc, (*stmt).options, {
        let defel: *mut DefElem = *lfirst(lc) as *mut DefElem;

        if strcmp((*defel).defname, c"new_version".as_ptr()) == 0 {
            if !d_new_version.is_null() {
                errorConflictingDefElem(defel, pstate);
            }
            d_new_version = defel;
        } else {
            elog!(ERROR, "unrecognized option: %s", (*defel).defname);
        }
    });

    /*
     * Determine the version to update to
     */
    if !d_new_version.is_null() && !(*d_new_version).arg.is_null() {
        versionName = strVal((*d_new_version).arg);
    } else if !(*control).default_version.is_null() {
        versionName = (*control).default_version;
    } else {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("version to install must be specified")
        );
        /* versionName = NULL;		keep compiler quiet */
    }
    check_valid_version_name(versionName);

    /*
     * If we're already at that version, just say so
     */
    if strcmp(oldVersionName, versionName) == 0 {
        ereport!(
            NOTICE,
            errmsg!(
                "version \"%s\" of extension \"%s\" is already installed",
                versionName,
                (*stmt).extname
            )
        );
        return InvalidObjectAddress;
    }

    /*
     * Identify the series of update script files we need to execute
     */
    updateVersions = identify_update_path(control, oldVersionName, versionName);

    /*
     * Update the pg_extension row and execute the update scripts, one at a
     * time
     */
    ApplyExtensionUpdates(
        extensionOid,
        control,
        oldVersionName,
        updateVersions,
        null_mut(),
        false,
        false,
    );

    address
}

/*
 * Apply a series of update scripts as though individual ALTER EXTENSION
 * UPDATE commands had been given, including altering the pg_extension row
 * and dependencies each time.
 *
 * This might be more work than necessary, but it ensures that old update
 * scripts don't break if newer versions have different control parameters.
 */
unsafe fn ApplyExtensionUpdates(
    extensionOid: Oid,
    pcontrol: *mut ExtensionControlFile,
    initialVersion: *const c_char,
    updateVersions: *mut List,
    origSchemaName: *mut c_char,
    cascade: bool,
    is_create: bool,
) {
    pg_func!(ApplyExtensionUpdates);
    let mut oldVersionName: *const c_char = initialVersion;
    let mut lcv: *mut ListCell;

    foreach!(lcv, updateVersions, {
        let versionName: *mut c_char = *lfirst(lcv) as *mut c_char;
        let control: *mut ExtensionControlFile;
        let schemaName: *mut c_char;
        let schemaOid: Oid;
        let mut requiredExtensions: *mut List;
        let mut requiredSchemas: *mut List;
        let extRel: Relation;
        let mut key = MaybeUninit::<[ScanKeyData; 1]>::uninit();
        let extScan: SysScanDesc;
        let mut extTup: HeapTuple;
        let extForm: Form_pg_extension;
        /* uninitialized in the C; zeroed below */
        let mut values: [Datum; Natts_pg_extension as usize] = [0; Natts_pg_extension as usize];
        /* uninitialized in the C; zeroed below */
        let mut nulls: [bool; Natts_pg_extension as usize] = [false; Natts_pg_extension as usize];
        /* uninitialized in the C; zeroed below */
        let mut repl: [bool; Natts_pg_extension as usize] = [false; Natts_pg_extension as usize];
        /* uninitialized in the C */
        let mut myself: ObjectAddress = ObjectAddress {
            classId: 0,
            objectId: 0,
            objectSubId: 0,
        };
        let mut lc: *mut ListCell;

        /*
         * Fetch parameters for specific version (pcontrol is not changed)
         */
        control = read_extension_aux_control_file(pcontrol, versionName);

        /* Find the pg_extension tuple */
        extRel = table_open(ExtensionRelationId as Oid, RowExclusiveLock);

        ScanKeyInit(
            key.as_mut_ptr().cast::<ScanKeyData>().offset(0),
            Anum_pg_extension_oid as AttrNumber,
            BTEqualStrategyNumber as StrategyNumber,
            F_OIDEQ as RegProcedure,
            ObjectIdGetDatum(extensionOid),
        );

        extScan = systable_beginscan(
            extRel,
            ExtensionOidIndexId as Oid,
            true,
            null_mut(),
            1,
            key.as_mut_ptr().cast::<ScanKeyData>(),
        );

        extTup = systable_getnext(extScan);

        if !HeapTupleIsValid(extTup) {
            /* should not happen */
            elog!(ERROR, "could not find tuple for extension %u", extensionOid);
        }

        extForm = GETSTRUCT(extTup) as Form_pg_extension;

        /*
         * Determine the target schema (set by original install)
         */
        schemaOid = (*extForm).extnamespace;
        LockDatabaseObject(NamespaceRelationId as Oid, schemaOid, 0, AccessShareLock);
        schemaName = get_namespace_name(schemaOid);
        if schemaName.is_null() {
            elog!(ERROR, "cache lookup failed for schema %u", schemaOid);
        }

        /*
         * Modify extrelocatable and extversion in the pg_extension tuple
         */
        memset(
            values.as_mut_ptr().cast::<c_void>(),
            0,
            size_of::<[Datum; Natts_pg_extension as usize]>(),
        );
        memset(
            nulls.as_mut_ptr().cast::<c_void>(),
            0,
            size_of::<[bool; Natts_pg_extension as usize]>(),
        );
        memset(
            repl.as_mut_ptr().cast::<c_void>(),
            0,
            size_of::<[bool; Natts_pg_extension as usize]>(),
        );

        values[(Anum_pg_extension_extrelocatable - 1) as usize] =
            BoolGetDatum((*control).relocatable);
        repl[(Anum_pg_extension_extrelocatable - 1) as usize] = true;
        values[(Anum_pg_extension_extversion - 1) as usize] = CStringGetTextDatum(versionName);
        repl[(Anum_pg_extension_extversion - 1) as usize] = true;

        extTup = heap_modify_tuple(
            extTup,
            RelationGetDescr(extRel),
            values.as_ptr(),
            nulls.as_ptr(),
            repl.as_ptr(),
        );

        CatalogTupleUpdate(extRel, &raw const (*extTup).t_self, extTup);

        systable_endscan(extScan);

        table_close(extRel, RowExclusiveLock);

        /*
         * Look up the prerequisite extensions for this version, install them
         * if necessary, and build lists of their OIDs and the OIDs of their
         * target schemas.
         */
        requiredExtensions = NIL;
        requiredSchemas = NIL;
        foreach!(lc, (*control).requires, {
            let curreq: *mut c_char = *lfirst(lc) as *mut c_char;
            let reqext: Oid;
            let reqschema: Oid;

            reqext = get_required_extension(
                curreq,
                (*control).name,
                origSchemaName,
                cascade,
                NIL,
                is_create,
            );
            reqschema = get_extension_schema(reqext);
            LockDatabaseObject(NamespaceRelationId as Oid, reqschema, 0, AccessShareLock);
            requiredExtensions = lappend_oid(requiredExtensions, reqext);
            requiredSchemas = lappend_oid(requiredSchemas, reqschema);
        });

        /*
         * Remove and recreate dependencies on prerequisite extensions
         */
        deleteDependencyRecordsForClass(
            ExtensionRelationId as Oid,
            extensionOid,
            ExtensionRelationId as Oid,
            DEPENDENCY_NORMAL as c_char,
        );

        myself.classId = ExtensionRelationId as Oid;
        myself.objectId = extensionOid;
        myself.objectSubId = 0;

        foreach!(lc, requiredExtensions, {
            let reqext: Oid = lfirst_oid(lc);
            /* uninitialized in the C */
            let mut otherext: ObjectAddress = ObjectAddress {
                classId: 0,
                objectId: 0,
                objectSubId: 0,
            };

            otherext.classId = ExtensionRelationId as Oid;
            otherext.objectId = reqext;
            otherext.objectSubId = 0;

            recordDependencyOn(&raw const myself, &raw const otherext, DEPENDENCY_NORMAL);
        });

        InvokeObjectPostAlterHook(ExtensionRelationId as Oid, extensionOid, 0);

        /*
         * Finally, execute the update script file
         */
        execute_extension_script(
            extensionOid,
            control,
            oldVersionName,
            versionName,
            requiredSchemas,
            schemaOid,
            schemaName,
        );

        /*
         * Update prior-version name and loop around.  Since
         * execute_sql_string did a final CommandCounterIncrement, we can
         * update the pg_extension row again.
         */
        oldVersionName = versionName;
    });
}

/*
 * Execute ALTER EXTENSION ADD/DROP
 *
 * Return value is the address of the altered extension.
 *
 * objAddr is an output argument which, if not NULL, is set to the address of
 * the added/dropped object.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ExecAlterExtensionContentsStmt(
    stmt: *mut AlterExtensionContentsStmt,
    objAddr: *mut ObjectAddress,
) -> ObjectAddress {
    pg_func!(ExecAlterExtensionContentsStmt);
    let extension: ObjectAddress;
    let object: ObjectAddress;
    /* uninitialized in the C; set by get_object_address() */
    let mut relation: Relation = null_mut();

    match (*stmt).objtype {
        OBJECT_DATABASE | OBJECT_EXTENSION | OBJECT_INDEX | OBJECT_PUBLICATION | OBJECT_ROLE
        | OBJECT_STATISTIC_EXT | OBJECT_SUBSCRIPTION | OBJECT_TABLESPACE => {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
                errmsg!("cannot add an object of this type to an extension")
            );
        }
        _ => { /* OK */ }
    }

    /*
     * Exclude other mutations of the same extension.  The dependency loop
     * check below assumes no concurrent ALTER EXTENSION SET SCHEMA.
     */
    extension = get_object_address(
        OBJECT_EXTENSION,
        makeString((*stmt).extname) as *mut Node,
        &raw mut relation,
        ShareUpdateExclusiveLock,
        false,
    );

    /* Permission check: must own extension */
    if !object_ownercheck(ExtensionRelationId as Oid, extension.objectId, GetUserId()) {
        aclcheck_error(ACLCHECK_NOT_OWNER, OBJECT_EXTENSION, (*stmt).extname);
    }

    /*
     * Translate the parser representation that identifies the object into an
     * ObjectAddress.  get_object_address() will throw an error if the object
     * does not exist, and will also acquire a lock on the object to guard
     * against concurrent DROP and ALTER EXTENSION ADD/DROP operations.
     */
    object = get_object_address(
        (*stmt).objtype,
        (*stmt).object,
        &raw mut relation,
        ShareUpdateExclusiveLock,
        false,
    );

    Assert!(object.objectSubId == 0);
    if !objAddr.is_null() {
        *objAddr = object;
    }

    /* Permission check: must own target object, too */
    check_object_ownership(
        GetUserId(),
        (*stmt).objtype,
        object,
        (*stmt).object,
        relation,
    );

    /* Do the update, recursing to any dependent objects */
    ExecAlterExtensionContentsRecurse(stmt, extension, object);

    /* Finish up */
    InvokeObjectPostAlterHook(ExtensionRelationId as Oid, extension.objectId, 0);

    /*
     * If get_object_address() opened the relation for us, we close it to keep
     * the reference count correct - but we retain any locks acquired by
     * get_object_address() until commit time, to guard against concurrent
     * activity.
     */
    if !relation.is_null() {
        relation_close(relation, NoLock);
    }

    extension
}

/*
 * ExecAlterExtensionContentsRecurse
 *		Subroutine for ExecAlterExtensionContentsStmt
 *
 * Do the bare alteration of object's membership in extension,
 * without permission checks.  Recurse to dependent objects, if any.
 */
unsafe fn ExecAlterExtensionContentsRecurse(
    stmt: *mut AlterExtensionContentsStmt,
    extension: ObjectAddress,
    object: ObjectAddress,
) {
    pg_func!(ExecAlterExtensionContentsRecurse);
    let oldExtension: Oid;

    /*
     * Check existing extension membership.
     */
    oldExtension = getExtensionOfObject(object.classId, object.objectId);

    if (*stmt).action > 0 {
        /*
         * ADD, so complain if object is already attached to some extension.
         */
        if OidIsValid(oldExtension) {
            ereport!(
                ERROR,
                errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                errmsg!(
                    "%s is already a member of extension \"%s\"",
                    getObjectDescription(&raw const object, false),
                    get_extension_name(oldExtension)
                )
            );
        }

        /*
         * Prevent a schema from being added to an extension if the schema
         * contains the extension.  That would create a dependency loop.
         */
        if object.classId == NamespaceRelationId as Oid
            && object.objectId == get_extension_schema(extension.objectId)
        {
            ereport!(
                ERROR,
                errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                errmsg!(
                    "cannot add schema \"%s\" to extension \"%s\" because the schema contains the extension",
                    get_namespace_name(object.objectId),
                    (*stmt).extname
                )
            );
        }

        /*
         * OK, add the dependency.
         */
        recordDependencyOn(
            &raw const object,
            &raw const extension,
            DEPENDENCY_EXTENSION,
        );

        /*
         * Also record the initial ACL on the object, if any.
         *
         * Note that this will handle the object's ACLs, as well as any ACLs
         * on object subIds.  (In other words, when the object is a table,
         * this will record the table's ACL and the ACLs for the columns on
         * the table, if any).
         */
        recordExtObjInitPriv(object.objectId, object.classId);
    } else {
        /*
         * DROP, so complain if it's not a member.
         */
        if oldExtension != extension.objectId {
            ereport!(
                ERROR,
                errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                errmsg!(
                    "%s is not a member of extension \"%s\"",
                    getObjectDescription(&raw const object, false),
                    (*stmt).extname
                )
            );
        }

        /*
         * OK, drop the dependency.
         */
        if deleteDependencyRecordsForClass(
            object.classId,
            object.objectId,
            ExtensionRelationId as Oid,
            DEPENDENCY_EXTENSION as c_char,
        ) != 1
        {
            elog!(ERROR, "unexpected number of extension dependency records");
        }

        /*
         * If it's a relation, it might have an entry in the extension's
         * extconfig array, which we must remove.
         */
        if object.classId == RelationRelationId as Oid {
            extension_config_remove(extension.objectId, object.objectId);
        }

        /*
         * Remove all the initial ACLs, if any.
         *
         * Note that this will remove the object's ACLs, as well as any ACLs
         * on object subIds.  (In other words, when the object is a table,
         * this will remove the table's ACL and the ACLs for the columns on
         * the table, if any).
         */
        removeExtObjInitPriv(object.objectId, object.classId);
    }

    /*
     * Recurse to any dependent objects; currently, this includes the array
     * type of a base type, the multirange type associated with a range type,
     * and the rowtype of a table.
     */
    if object.classId == TypeRelationId as Oid {
        /* uninitialized in the C */
        let mut depobject: ObjectAddress = ObjectAddress {
            classId: 0,
            objectId: 0,
            objectSubId: 0,
        };

        depobject.classId = TypeRelationId as Oid;
        depobject.objectSubId = 0;

        /* If it has an array type, update that too */
        depobject.objectId = get_array_type(object.objectId);
        if OidIsValid(depobject.objectId) {
            ExecAlterExtensionContentsRecurse(stmt, extension, depobject);
        }

        /* If it is a range type, update the associated multirange too */
        if type_is_range(object.objectId) {
            depobject.objectId = get_range_multirange(object.objectId);
            if !OidIsValid(depobject.objectId) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_UNDEFINED_OBJECT),
                    errmsg!(
                        "could not find multirange type for data type %s",
                        format_type_be(object.objectId)
                    )
                );
            }
            ExecAlterExtensionContentsRecurse(stmt, extension, depobject);
        }
    }
    if object.classId == RelationRelationId as Oid {
        /* uninitialized in the C */
        let mut depobject: ObjectAddress = ObjectAddress {
            classId: 0,
            objectId: 0,
            objectSubId: 0,
        };

        depobject.classId = TypeRelationId as Oid;
        depobject.objectSubId = 0;

        /* It might not have a rowtype, but if it does, update that */
        depobject.objectId = get_rel_type_id(object.objectId);
        if OidIsValid(depobject.objectId) {
            ExecAlterExtensionContentsRecurse(stmt, extension, depobject);
        }
    }
}

/*
 * Read the whole of file into memory.
 *
 * The file contents are returned as a single palloc'd chunk. For convenience
 * of the callers, an extra \0 byte is added to the end.  That is not counted
 * in the length returned into *length.
 */
unsafe fn read_whole_file(filename: *const c_char, length: *mut c_int) -> *mut c_char {
    pg_func!(read_whole_file);
    let buf: *mut c_char;
    let file: *mut FILE;
    let mut bytes_to_read: usize;
    let mut fst = MaybeUninit::<stat>::uninit();

    if stat(filename, fst.as_mut_ptr()) < 0 {
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!("could not stat file \"%s\": %m", filename)
        );
    }

    /* off_t is compared with Size as unsigned 64-bit, as the C converts it */
    if (*fst.as_ptr()).st_size as Size > (MaxAllocSize - 1) {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
            errmsg!("file \"%s\" is too large", filename)
        );
    }
    bytes_to_read = (*fst.as_ptr()).st_size as usize;

    file = AllocateFile(filename, PG_BINARY_R.as_ptr());
    if file.is_null() {
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!("could not open file \"%s\" for reading: %m", filename)
        );
    }

    /* bytes_to_read is at most MaxAllocSize - 1 (tested above) */
    buf = palloc(bytes_to_read + 1) as *mut c_char;

    bytes_to_read = fread(buf as *mut c_void, 1, bytes_to_read as _, file) as usize;

    if ferror(file) != 0 {
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!("could not read file \"%s\": %m", filename)
        );
    }

    FreeFile(file);

    *buf.add(bytes_to_read) = b'\0' as c_char;

    /*
     * On Windows, manually convert Windows-style newlines (\r\n) to the Unix
     * convention of \n only.  This avoids gotchas due to script files
     * possibly getting converted when being transferred between platforms.
     * Ideally we'd do this by using text mode to read the file, but that also
     * causes control-Z to be treated as end-of-file.  Historically we've
     * allowed control-Z in script files, so breaking that seems unwise.
     */
    /* #ifdef WIN32 */
    #[cfg(windows)]
    {
        let mut s: *mut c_char;
        let mut d: *mut c_char;

        s = buf;
        d = buf;
        while *s != 0 {
            if !(*s == b'\r' as c_char && *s.add(1) == b'\n' as c_char) {
                *d = *s;
                d = d.add(1);
            }
            s = s.add(1);
        }
        *d = b'\0' as c_char;
        bytes_to_read = d.offset_from(buf) as usize;
    }
    /* #endif */

    /* size_t is converted to int */
    *length = bytes_to_read as c_int;
    buf
}

unsafe fn new_ExtensionControlFile(extname: *const c_char) -> *mut ExtensionControlFile {
    /*
     * Set up default values.  Pointer fields are initially null.
     */
    let control: *mut ExtensionControlFile = palloc0_object::<ExtensionControlFile>();

    (*control).name = pstrdup(extname);
    (*control).relocatable = false;
    (*control).superuser = true;
    (*control).trusted = false;
    (*control).encoding = -1;

    control
}

/*
 * Search for the basename in the list of paths.
 *
 * Similar to find_in_path but for simplicity does not support custom error
 * messages and expects that paths already have all macros replaced.
 *
 * (The C declares it extern in this file, not in a header, so there is no
 * header declaration for pg_check_decl! to check.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn find_in_paths(basename: *const c_char, paths: *mut List) -> *mut c_char {
    pg_func!(find_in_paths);
    let mut cell: *mut ListCell;

    foreach!(cell, paths, {
        let location: *mut ExtensionLocation = *lfirst(cell) as *mut ExtensionLocation;
        let mut path: *mut c_char = (*location).loc;
        let full: *mut c_char;

        Assert!(!path.is_null());

        path = pstrdup(path);
        canonicalize_path(path);

        /* only absolute paths */
        if is_absolute_path(path) == 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_NAME),
                errmsg!(
                    "component in parameter \"%s\" is not an absolute path",
                    c"extension_control_path".as_ptr()
                )
            );
        }

        full = psprintf!("%s/%s", path, basename);

        if pg_file_exists(full) {
            return full;
        }

        pfree(path as *mut c_void);
        pfree(full as *mut c_void);
    });

    null_mut()
}
