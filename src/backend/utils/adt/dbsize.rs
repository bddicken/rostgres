/*
 * dbsize.rs
 *		Database object size functions, and related inquiries
 *
 * Copyright (c) 2002-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/backend/utils/adt/dbsize.rs
 *
 * Ported from dbsize.c.
 *
 */

use core::ffi::{CStr, c_char, c_int, c_long, c_uchar, c_uint};
use core::mem::{MaybeUninit, size_of_val};
use core::ptr::null;

use pg_sys::libc::{ENOENT, S_ISDIR, errno, isdigit, isspace, strcmp, strtol};
use pg_sys::*;

pg_check_decl!(pg_database_size_oid(_));
pg_check_decl!(pg_database_size_name(_));
pg_check_decl!(pg_tablespace_size_oid(_));
pg_check_decl!(pg_tablespace_size_name(_));
pg_check_decl!(pg_relation_size(_));
pg_check_decl!(pg_table_size(_));
pg_check_decl!(pg_indexes_size(_));
pg_check_decl!(pg_total_relation_size(_));
pg_check_decl!(pg_size_pretty(_));
pg_check_decl!(pg_size_pretty_numeric(_));
pg_check_decl!(pg_size_bytes(_));
pg_check_decl!(pg_relation_filenode(_));
pg_check_decl!(pg_filenode_relation(_));
pg_check_decl!(pg_relation_filepath(_));

/*
 * snprintf(dirpath, MAXPGPATH, PG_TBLSPC_DIR): the C passes the constant as
 * the format.  The format of snprintf! must be a literal, so it is written
 * out where it is used and checked against PG_TBLSPC_DIR here.
 */
const fn cstr_eq(a: &CStr, b: &CStr) -> bool {
    let a = a.to_bytes();
    let b = b.to_bytes();
    let mut i = 0;

    if a.len() != b.len() {
        return false;
    }
    while i < a.len() {
        /* the literal is used as a format, so it must not contain a '%' */
        if a[i] != b[i] || a[i] == b'%' {
            return false;
        }
        i += 1;
    }
    true
}

const _: () = assert!(cstr_eq(c"pg_tblspc", PG_TBLSPC_DIR));

/* Divide by two and round away from zero */
/* #define half_rounded(x)   (((x) + ((x) < 0 ? -1 : 1)) / 2) */
/* only applied to an int64, so the int -1 or 1 is converted to int64 */
fn half_rounded(x: int64) -> int64 {
    (x.wrapping_add(if x < 0 { -1 } else { 1 })).wrapping_div(2)
}

/* Units used in pg_size_pretty functions.  All units must be powers of 2 */
#[repr(C)]
#[allow(non_camel_case_types)] /* the C's name */
struct size_pretty_unit {
    name: *const c_char, /* bytes, kB, MB, GB etc */
    limit: uint32,       /* upper limit, prior to half rounding after
                          * converting to this unit. */
    round: bool, /* do half rounding for this unit */
    unitbits: uint8, /* (1 << unitbits) bytes to make 1 of this
                  * unit */
}

/*
 * The table is a static const in the C.  A Rust static must be Sync, which a
 * struct holding a raw pointer is not by default; every name points to a
 * string literal and nothing ever writes through it.
 */
unsafe impl Sync for size_pretty_unit {}

/* When adding units here also update the docs and the error message in pg_size_bytes */
/* each int limit is converted to the uint32 field */
static size_pretty_units: [size_pretty_unit; 7] = [
    size_pretty_unit {
        name: c"bytes".as_ptr(),
        limit: (10 * 1024) as uint32,
        round: false,
        unitbits: 0,
    },
    size_pretty_unit {
        name: c"kB".as_ptr(),
        limit: (20 * 1024 - 1) as uint32,
        round: true,
        unitbits: 10,
    },
    size_pretty_unit {
        name: c"MB".as_ptr(),
        limit: (20 * 1024 - 1) as uint32,
        round: true,
        unitbits: 20,
    },
    size_pretty_unit {
        name: c"GB".as_ptr(),
        limit: (20 * 1024 - 1) as uint32,
        round: true,
        unitbits: 30,
    },
    size_pretty_unit {
        name: c"TB".as_ptr(),
        limit: (20 * 1024 - 1) as uint32,
        round: true,
        unitbits: 40,
    },
    size_pretty_unit {
        name: c"PB".as_ptr(),
        limit: (20 * 1024 - 1) as uint32,
        round: true,
        unitbits: 50,
    },
    size_pretty_unit {
        name: null(),
        limit: 0,
        round: false,
        unitbits: 0,
    },
];

/* Additional unit aliases accepted by pg_size_bytes */
#[repr(C)]
#[allow(non_camel_case_types)] /* the C's name */
struct size_bytes_unit_alias {
    alias: *const c_char,
    unit_index: c_int, /* corresponding size_pretty_units element */
}

/* As size_pretty_unit: the alias points to a string literal. */
unsafe impl Sync for size_bytes_unit_alias {}

/* When adding units here also update the docs and the error message in pg_size_bytes */
static size_bytes_aliases: [size_bytes_unit_alias; 2] = [
    size_bytes_unit_alias {
        alias: c"B".as_ptr(),
        unit_index: 0,
    },
    /* {NULL}: the remaining member is zeroed */
    size_bytes_unit_alias {
        alias: null(),
        unit_index: 0,
    },
];

/* Return physical size of directory contents, or 0 if dir doesn't exist */
unsafe fn db_dir_size(path: *const c_char) -> int64 {
    pg_func!(db_dir_size);
    let mut dirsize: int64 = 0;
    let mut direntry: *mut dirent;
    let dirdesc: *mut DIR;
    /* uninitialized in the C; snprintf() fills it */
    let mut filename: [c_char; (MAXPGPATH * 2) as usize] = [0; (MAXPGPATH * 2) as usize];

    dirdesc = AllocateDir(path);

    if dirdesc.is_null() {
        return 0;
    }

    /* while ((direntry = ReadDir(dirdesc, path)) != NULL) */
    loop {
        let mut fst = MaybeUninit::<stat>::uninit();

        direntry = ReadDir(dirdesc, path);
        if direntry.is_null() {
            break;
        }

        CHECK_FOR_INTERRUPTS();

        if strcmp(
            (&raw const (*direntry).d_name).cast::<c_char>(),
            c".".as_ptr(),
        ) == 0
            || strcmp(
                (&raw const (*direntry).d_name).cast::<c_char>(),
                c"..".as_ptr(),
            ) == 0
        {
            continue;
        }

        snprintf!(
            filename.as_mut_ptr(),
            size_of_val(&filename),
            "%s/%s",
            path,
            (&raw const (*direntry).d_name).cast::<c_char>()
        );

        if stat(filename.as_ptr(), fst.as_mut_ptr()) < 0 {
            if *errno() == ENOENT {
                continue;
            } else {
                ereport!(
                    ERROR,
                    errcode_for_file_access(),
                    errmsg!("could not stat file \"%s\": %m", filename.as_ptr())
                );
            }
        }
        /* the off_t is converted to int64 for the += */
        dirsize = dirsize.wrapping_add((*fst.as_ptr()).st_size as int64);
    }

    FreeDir(dirdesc);
    dirsize
}

/*
 * char pathname[MAXPGPATH + 21 + sizeof(TABLESPACE_VERSION_DIRECTORY)]: the
 * int MAXPGPATH + 21 is converted to size_t for the sum.
 */
const CALC_DB_PATHNAME_LEN: usize =
    (MAXPGPATH + 21) as usize + TABLESPACE_VERSION_DIRECTORY.to_bytes_with_nul().len();

/*
 * calculate size of database in all tablespaces
 */
unsafe fn calculate_database_size(dbOid: Oid) -> int64 {
    let mut totalsize: int64;
    let dirdesc: *mut DIR;
    let mut direntry: *mut dirent;
    /* uninitialized in the C; snprintf() fills them */
    let mut dirpath: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
    let mut pathname: [c_char; CALC_DB_PATHNAME_LEN] = [0; CALC_DB_PATHNAME_LEN];
    let aclresult: AclResult;

    /*
     * User must have connect privilege for target database or have privileges
     * of pg_read_all_stats
     */
    /* the int constants are converted to Oid and AclMode, the parameters' types */
    aclresult = object_aclcheck(
        DatabaseRelationId as Oid,
        dbOid,
        GetUserId(),
        ACL_CONNECT as AclMode,
    );
    if aclresult != ACLCHECK_OK && !has_privs_of_role(GetUserId(), ROLE_PG_READ_ALL_STATS as Oid) {
        aclcheck_error(aclresult, OBJECT_DATABASE, get_database_name(dbOid));
    }

    /* Shared storage in pg_global is not counted */

    /* Include pg_default storage */
    snprintf!(
        pathname.as_mut_ptr(),
        size_of_val(&pathname),
        "base/%u",
        dbOid
    );
    totalsize = db_dir_size(pathname.as_ptr());

    /* Scan the non-default tablespaces */
    /* snprintf(dirpath, MAXPGPATH, PG_TBLSPC_DIR); the int is converted to size_t */
    snprintf!(dirpath.as_mut_ptr(), MAXPGPATH as usize, "pg_tblspc");
    dirdesc = AllocateDir(dirpath.as_ptr());

    /* while ((direntry = ReadDir(dirdesc, dirpath)) != NULL) */
    loop {
        direntry = ReadDir(dirdesc, dirpath.as_ptr());
        if direntry.is_null() {
            break;
        }

        CHECK_FOR_INTERRUPTS();

        if strcmp(
            (&raw const (*direntry).d_name).cast::<c_char>(),
            c".".as_ptr(),
        ) == 0
            || strcmp(
                (&raw const (*direntry).d_name).cast::<c_char>(),
                c"..".as_ptr(),
            ) == 0
        {
            continue;
        }

        snprintf!(
            pathname.as_mut_ptr(),
            size_of_val(&pathname),
            "%s/%s/%s/%u",
            PG_TBLSPC_DIR.as_ptr(),
            (&raw const (*direntry).d_name).cast::<c_char>(),
            TABLESPACE_VERSION_DIRECTORY.as_ptr(),
            dbOid
        );
        totalsize = totalsize.wrapping_add(db_dir_size(pathname.as_ptr()));
    }

    FreeDir(dirdesc);

    totalsize
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_database_size_oid(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_database_size_oid);
    let dbOid: Oid = PG_GETARG_OID(fcinfo, 0);
    let size: int64;

    /*
     * Not needed for correctness, but avoid non-user-facing error message
     * later if the database doesn't exist.
     */
    if !SearchSysCacheExists1(DATABASEOID, ObjectIdGetDatum(dbOid)) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!("database with OID %u does not exist", dbOid)
        );
    }

    size = calculate_database_size(dbOid);

    if size == 0 {
        PG_RETURN_NULL!(fcinfo);
    }

    Int64GetDatum(size)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_database_size_name(fcinfo: FunctionCallInfo) -> Datum {
    let dbName: Name = PG_GETARG_NAME(fcinfo, 0);
    let dbOid: Oid = get_database_oid(NameStr(dbName), false);
    let size: int64;

    size = calculate_database_size(dbOid);

    if size == 0 {
        PG_RETURN_NULL!(fcinfo);
    }

    Int64GetDatum(size)
}

/*
 * Calculate total size of tablespace. Returns -1 if the tablespace directory
 * cannot be found.
 */
unsafe fn calculate_tablespace_size(tblspcOid: Oid) -> int64 {
    pg_func!(calculate_tablespace_size);
    /* uninitialized in the C; snprintf() fills them */
    let mut tblspcPath: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
    let mut pathname: [c_char; (MAXPGPATH * 2) as usize] = [0; (MAXPGPATH * 2) as usize];
    let mut totalsize: int64 = 0;
    let dirdesc: *mut DIR;
    let mut direntry: *mut dirent;
    let aclresult: AclResult;

    /*
     * User must have privileges of pg_read_all_stats or have CREATE privilege
     * for target tablespace, either explicitly granted or implicitly because
     * it is default for current database.
     */
    /* the int constants are converted to Oid and AclMode, the parameters' types */
    if tblspcOid != MyDatabaseTableSpace
        && !has_privs_of_role(GetUserId(), ROLE_PG_READ_ALL_STATS as Oid)
    {
        aclresult = object_aclcheck(
            TableSpaceRelationId as Oid,
            tblspcOid,
            GetUserId(),
            ACL_CREATE as AclMode,
        );
        if aclresult != ACLCHECK_OK {
            aclcheck_error(aclresult, OBJECT_TABLESPACE, get_tablespace_name(tblspcOid));
        }
    }

    /* the int OIDs are converted to Oid for the comparisons */
    /* the int MAXPGPATH is converted to size_t, snprintf's parameter */
    if tblspcOid == DEFAULTTABLESPACE_OID as Oid {
        snprintf!(tblspcPath.as_mut_ptr(), MAXPGPATH as usize, "base");
    } else if tblspcOid == GLOBALTABLESPACE_OID as Oid {
        snprintf!(tblspcPath.as_mut_ptr(), MAXPGPATH as usize, "global");
    } else {
        snprintf!(
            tblspcPath.as_mut_ptr(),
            MAXPGPATH as usize,
            "%s/%u/%s",
            PG_TBLSPC_DIR.as_ptr(),
            tblspcOid,
            TABLESPACE_VERSION_DIRECTORY.as_ptr()
        );
    }

    dirdesc = AllocateDir(tblspcPath.as_ptr());

    if dirdesc.is_null() {
        return -1;
    }

    /* while ((direntry = ReadDir(dirdesc, tblspcPath)) != NULL) */
    loop {
        let mut fst = MaybeUninit::<stat>::uninit();

        direntry = ReadDir(dirdesc, tblspcPath.as_ptr());
        if direntry.is_null() {
            break;
        }

        CHECK_FOR_INTERRUPTS();

        if strcmp(
            (&raw const (*direntry).d_name).cast::<c_char>(),
            c".".as_ptr(),
        ) == 0
            || strcmp(
                (&raw const (*direntry).d_name).cast::<c_char>(),
                c"..".as_ptr(),
            ) == 0
        {
            continue;
        }

        snprintf!(
            pathname.as_mut_ptr(),
            size_of_val(&pathname),
            "%s/%s",
            tblspcPath.as_ptr(),
            (&raw const (*direntry).d_name).cast::<c_char>()
        );

        if stat(pathname.as_ptr(), fst.as_mut_ptr()) < 0 {
            if *errno() == ENOENT {
                continue;
            } else {
                ereport!(
                    ERROR,
                    errcode_for_file_access(),
                    errmsg!("could not stat file \"%s\": %m", pathname.as_ptr())
                );
            }
        }

        if S_ISDIR((*fst.as_ptr()).st_mode) != 0 {
            totalsize = totalsize.wrapping_add(db_dir_size(pathname.as_ptr()));
        }

        /* the off_t is converted to int64 for the += */
        totalsize = totalsize.wrapping_add((*fst.as_ptr()).st_size as int64);
    }

    FreeDir(dirdesc);

    totalsize
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_tablespace_size_oid(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_tablespace_size_oid);
    let tblspcOid: Oid = PG_GETARG_OID(fcinfo, 0);
    let size: int64;

    /*
     * Not needed for correctness, but avoid non-user-facing error message
     * later if the tablespace doesn't exist.
     */
    if !SearchSysCacheExists1(TABLESPACEOID, ObjectIdGetDatum(tblspcOid)) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!("tablespace with OID %u does not exist", tblspcOid)
        );
    }

    size = calculate_tablespace_size(tblspcOid);

    if size < 0 {
        PG_RETURN_NULL!(fcinfo);
    }

    Int64GetDatum(size)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_tablespace_size_name(fcinfo: FunctionCallInfo) -> Datum {
    let tblspcName: Name = PG_GETARG_NAME(fcinfo, 0);
    let tblspcOid: Oid = get_tablespace_oid(NameStr(tblspcName), false);
    let size: int64;

    size = calculate_tablespace_size(tblspcOid);

    if size < 0 {
        PG_RETURN_NULL!(fcinfo);
    }

    Int64GetDatum(size)
}

/*
 * calculate size of (one fork of) a relation
 *
 * Note: we can safely apply this to temp tables of other sessions, so there
 * is no check here or at the call sites for that.
 */
unsafe fn calculate_relation_size(
    rfn: *mut RelFileLocator,
    backend: ProcNumber,
    forknum: ForkNumber,
) -> int64 {
    pg_func!(calculate_relation_size);
    let mut totalsize: int64 = 0;
    let relationpath: RelPathStr;
    /* uninitialized in the C; snprintf() fills it */
    let mut pathname: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
    let mut segcount: c_uint;

    relationpath = relpathbackend(*rfn, backend, forknum);

    /* for (segcount = 0;; segcount++) */
    segcount = 0;
    loop {
        let mut fst = MaybeUninit::<stat>::uninit();

        CHECK_FOR_INTERRUPTS();

        /* the int MAXPGPATH is converted to size_t, snprintf's parameter */
        if segcount == 0 {
            snprintf!(
                pathname.as_mut_ptr(),
                MAXPGPATH as usize,
                "%s",
                relationpath.str_.as_ptr()
            );
        } else {
            snprintf!(
                pathname.as_mut_ptr(),
                MAXPGPATH as usize,
                "%s.%u",
                relationpath.str_.as_ptr(),
                segcount
            );
        }

        if stat(pathname.as_ptr(), fst.as_mut_ptr()) < 0 {
            if *errno() == ENOENT {
                break;
            } else {
                ereport!(
                    ERROR,
                    errcode_for_file_access(),
                    errmsg!("could not stat file \"%s\": %m", pathname.as_ptr())
                );
            }
        }
        /* the off_t is converted to int64 for the += */
        totalsize = totalsize.wrapping_add((*fst.as_ptr()).st_size as int64);

        segcount = segcount.wrapping_add(1);
    }

    totalsize
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_relation_size(fcinfo: FunctionCallInfo) -> Datum {
    let relOid: Oid = PG_GETARG_OID(fcinfo, 0);
    let forkName: *mut text = PG_GETARG_TEXT_PP(fcinfo, 1);
    let rel: Relation;
    let size: int64;

    rel = try_relation_open(relOid, AccessShareLock);

    /*
     * Before 9.2, we used to throw an error if the relation didn't exist, but
     * that makes queries like "SELECT pg_relation_size(oid) FROM pg_class"
     * less robust, because while we scan pg_class with an MVCC snapshot,
     * someone else might drop the table. It's better to return NULL for
     * already-dropped tables than throw an error and abort the whole query.
     */
    if rel.is_null() {
        PG_RETURN_NULL!(fcinfo);
    }

    size = calculate_relation_size(
        &raw mut (*rel).rd_locator,
        (*rel).rd_backend,
        forkname_to_number(text_to_cstring(forkName)),
    );

    relation_close(rel, AccessShareLock);

    Int64GetDatum(size)
}

/*
 * Calculate total on-disk size of a TOAST relation, including its indexes.
 * Must not be applied to non-TOAST relations.
 */
unsafe fn calculate_toast_table_size(toastrelid: Oid) -> int64 {
    let mut size: int64 = 0;
    let toastRel: Relation;
    let mut forkNum: ForkNumber;
    let mut lc: *mut ListCell;
    let indexlist: *mut List;

    toastRel = relation_open(toastrelid, AccessShareLock);

    /* toast heap size, including FSM and VM size */
    forkNum = 0;
    while forkNum <= MAX_FORKNUM {
        size = size.wrapping_add(calculate_relation_size(
            &raw mut (*toastRel).rd_locator,
            (*toastRel).rd_backend,
            forkNum,
        ));
        forkNum += 1;
    }

    /* toast index size, including FSM and VM size */
    indexlist = RelationGetIndexList(toastRel);

    /* Size is calculated using all the indexes available */
    foreach!(lc, indexlist, {
        let toastIdxRel: Relation;

        toastIdxRel = relation_open(lfirst_oid(lc), AccessShareLock);
        forkNum = 0;
        while forkNum <= MAX_FORKNUM {
            size = size.wrapping_add(calculate_relation_size(
                &raw mut (*toastIdxRel).rd_locator,
                (*toastIdxRel).rd_backend,
                forkNum,
            ));
            forkNum += 1;
        }

        relation_close(toastIdxRel, AccessShareLock);
    });
    list_free(indexlist);
    relation_close(toastRel, AccessShareLock);

    size
}

/*
 * Calculate total on-disk size of a given table,
 * including FSM and VM, plus TOAST table if any.
 * Indexes other than the TOAST table's index are not included.
 *
 * Note that this also behaves sanely if applied to an index or toast table;
 * those won't have attached toast tables, but they can have multiple forks.
 */
unsafe fn calculate_table_size(rel: Relation) -> int64 {
    let mut size: int64 = 0;
    let mut forkNum: ForkNumber;

    /*
     * heap size, including FSM and VM
     */
    forkNum = 0;
    while forkNum <= MAX_FORKNUM {
        size = size.wrapping_add(calculate_relation_size(
            &raw mut (*rel).rd_locator,
            (*rel).rd_backend,
            forkNum,
        ));
        forkNum += 1;
    }

    /*
     * Size of toast relation
     */
    if OidIsValid((*(*rel).rd_rel).reltoastrelid) {
        size = size.wrapping_add(calculate_toast_table_size((*(*rel).rd_rel).reltoastrelid));
    }

    size
}

/*
 * Calculate total on-disk size of all indexes attached to the given table.
 *
 * Can be applied safely to an index, but you'll just get zero.
 */
unsafe fn calculate_indexes_size(rel: Relation) -> int64 {
    let mut size: int64 = 0;

    /*
     * Aggregate all indexes on the given relation
     */
    if (*(*rel).rd_rel).relhasindex {
        let index_oids: *mut List = RelationGetIndexList(rel);
        let mut cell: *mut ListCell;

        foreach!(cell, index_oids, {
            let idxOid: Oid = lfirst_oid(cell);
            let idxRel: Relation;
            let mut forkNum: ForkNumber;

            idxRel = relation_open(idxOid, AccessShareLock);

            forkNum = 0;
            while forkNum <= MAX_FORKNUM {
                size = size.wrapping_add(calculate_relation_size(
                    &raw mut (*idxRel).rd_locator,
                    (*idxRel).rd_backend,
                    forkNum,
                ));
                forkNum += 1;
            }

            relation_close(idxRel, AccessShareLock);
        });

        list_free(index_oids);
    }

    size
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_table_size(fcinfo: FunctionCallInfo) -> Datum {
    let relOid: Oid = PG_GETARG_OID(fcinfo, 0);
    let rel: Relation;
    let size: int64;

    rel = try_relation_open(relOid, AccessShareLock);

    if rel.is_null() {
        PG_RETURN_NULL!(fcinfo);
    }

    size = calculate_table_size(rel);

    relation_close(rel, AccessShareLock);

    Int64GetDatum(size)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_indexes_size(fcinfo: FunctionCallInfo) -> Datum {
    let relOid: Oid = PG_GETARG_OID(fcinfo, 0);
    let rel: Relation;
    let size: int64;

    rel = try_relation_open(relOid, AccessShareLock);

    if rel.is_null() {
        PG_RETURN_NULL!(fcinfo);
    }

    size = calculate_indexes_size(rel);

    relation_close(rel, AccessShareLock);

    Int64GetDatum(size)
}

/*
 *	Compute the on-disk size of all files for the relation,
 *	including heap data, index data, toast data, FSM, VM.
 */
unsafe fn calculate_total_relation_size(rel: Relation) -> int64 {
    let mut size: int64;

    /*
     * Aggregate the table size, this includes size of the heap, toast and
     * toast index with free space and visibility map
     */
    size = calculate_table_size(rel);

    /*
     * Add size of all attached indexes as well
     */
    size = size.wrapping_add(calculate_indexes_size(rel));

    size
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_total_relation_size(fcinfo: FunctionCallInfo) -> Datum {
    let relOid: Oid = PG_GETARG_OID(fcinfo, 0);
    let rel: Relation;
    let size: int64;

    rel = try_relation_open(relOid, AccessShareLock);

    if rel.is_null() {
        PG_RETURN_NULL!(fcinfo);
    }

    size = calculate_total_relation_size(rel);

    relation_close(rel, AccessShareLock);

    Int64GetDatum(size)
}

/*
 * formatting with size units
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_size_pretty(fcinfo: FunctionCallInfo) -> Datum {
    let mut size: int64 = PG_GETARG_INT64(fcinfo, 0);
    /* uninitialized in the C; snprintf() fills it before it is read */
    let mut buf: [c_char; 64] = [0; 64];
    let mut unit: *const size_pretty_unit;

    /* for (unit = size_pretty_units; unit->name != NULL; unit++) */
    unit = size_pretty_units.as_ptr();
    while !(*unit).name.is_null() {
        let bits: uint8;
        /* 0 - (uint64) size is computed in uint64, wrapping */
        let abs_size: uint64 = if size < 0 {
            0u64.wrapping_sub(size as uint64)
        } else {
            size as uint64
        };

        /*
         * Use this unit if there are no more units or the absolute size is
         * below the limit for the current unit.
         */
        /* the uint32 limit is converted to uint64 for the comparison */
        if (*unit.add(1)).name.is_null() || abs_size < (*unit).limit as uint64 {
            if (*unit).round {
                size = half_rounded(size);
            }

            /* INT64_FORMAT " %s" */
            snprintf!(
                buf.as_mut_ptr(),
                size_of_val(&buf),
                "%lld %s",
                size,
                (*unit).name
            );
            break;
        }

        /*
         * Determine the number of bits to use to build the divisor.  We may
         * need to use 1 bit less than the difference between this and the
         * next unit if the next unit uses half rounding.  Or we may need to
         * shift an extra bit if this unit uses half rounding and the next one
         * does not.  We use division rather than shifting right by this
         * number of bits to ensure positive and negative values are rounded
         * in the same way.
         */
        /*
         * The uint8 fields and the int results of the == comparisons are
         * computed in int; the result is converted to the uint8.
         */
        bits = ((*unit.add(1)).unitbits as c_int
            - (*unit).unitbits as c_int
            - ((*unit.add(1)).round == true) as c_int
            + ((*unit).round == true) as c_int) as uint8;
        /* the uint8 shift count is promoted to int */
        size = size.wrapping_div((1 as int64) << (bits as c_int));

        unit = unit.add(1);
    }

    PointerGetDatum(cstring_to_text(buf.as_ptr()))
}

unsafe fn numeric_to_cstring(n: Numeric) -> *mut c_char {
    let d: Datum = NumericGetDatum(n);

    DatumGetCString(DirectFunctionCall1(numeric_out, d))
}

unsafe fn numeric_is_less(a: Numeric, b: Numeric) -> bool {
    let da: Datum = NumericGetDatum(a);
    let db: Datum = NumericGetDatum(b);

    DatumGetBool(DirectFunctionCall2(numeric_lt, da, db))
}

unsafe fn numeric_absolute(n: Numeric) -> Numeric {
    let d: Datum = NumericGetDatum(n);
    let result: Datum;

    result = DirectFunctionCall1(numeric_abs, d);
    DatumGetNumeric(result)
}

unsafe fn numeric_half_rounded(n: Numeric) -> Numeric {
    let mut d: Datum = NumericGetDatum(n);
    let zero: Datum;
    let one: Datum;
    let two: Datum;
    let result: Datum;

    zero = NumericGetDatum(int64_to_numeric(0));
    one = NumericGetDatum(int64_to_numeric(1));
    two = NumericGetDatum(int64_to_numeric(2));

    if DatumGetBool(DirectFunctionCall2(numeric_ge, d, zero)) {
        d = DirectFunctionCall2(numeric_add, d, one);
    } else {
        d = DirectFunctionCall2(numeric_sub, d, one);
    }

    result = DirectFunctionCall2(numeric_div_trunc, d, two);
    DatumGetNumeric(result)
}

unsafe fn numeric_truncated_divide(n: Numeric, divisor: int64) -> Numeric {
    let d: Datum = NumericGetDatum(n);
    let divisor_numeric: Datum;
    let result: Datum;

    divisor_numeric = NumericGetDatum(int64_to_numeric(divisor));
    result = DirectFunctionCall2(numeric_div_trunc, d, divisor_numeric);
    DatumGetNumeric(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_size_pretty_numeric(fcinfo: FunctionCallInfo) -> Datum {
    let mut size: Numeric = PG_GETARG_NUMERIC(fcinfo, 0);
    let mut result: *mut c_char = core::ptr::null_mut();
    let mut unit: *const size_pretty_unit;

    /* for (unit = size_pretty_units; unit->name != NULL; unit++) */
    unit = size_pretty_units.as_ptr();
    while !(*unit).name.is_null() {
        let shiftby: c_uint;

        /* use this unit if there are no more units or we're below the limit */
        /* the uint32 limit is converted to int64, the parameter's type */
        if (*unit.add(1)).name.is_null()
            || numeric_is_less(
                numeric_absolute(size),
                int64_to_numeric((*unit).limit as int64),
            )
        {
            if (*unit).round {
                size = numeric_half_rounded(size);
            }

            result = psprintf!("%s %s", numeric_to_cstring(size), (*unit).name);
            break;
        }

        /*
         * Determine the number of bits to use to build the divisor.  We may
         * need to use 1 bit less than the difference between this and the
         * next unit if the next unit uses half rounding.  Or we may need to
         * shift an extra bit if this unit uses half rounding and the next one
         * does not.
         */
        /* computed in int as in pg_size_pretty, converted to unsigned int */
        shiftby = ((*unit.add(1)).unitbits as c_int
            - (*unit).unitbits as c_int
            - ((*unit.add(1)).round == true) as c_int
            + ((*unit).round == true) as c_int) as c_uint;
        size = numeric_truncated_divide(size, (1 as int64) << shiftby);

        unit = unit.add(1);
    }

    PointerGetDatum(cstring_to_text(result))
}

/*
 * Convert a human-readable size to a size in bytes
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_size_bytes(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_size_bytes);
    let arg: *mut text = PG_GETARG_TEXT_PP(fcinfo, 0);
    let str: *mut c_char;
    let mut strptr: *mut c_char;
    let mut endptr: *mut c_char;
    let saved_char: c_char;
    let mut num: Numeric;
    let result: int64;
    let mut have_digits: bool = false;

    str = text_to_cstring(arg);

    /* Skip leading whitespace */
    strptr = str;
    while isspace(*strptr as c_uchar as c_int) != 0 {
        strptr = strptr.add(1);
    }

    /* Check that we have a valid number and determine where it ends */
    endptr = strptr;

    /* Part (1): sign */
    if *endptr == b'-' as c_char || *endptr == b'+' as c_char {
        endptr = endptr.add(1);
    }

    /* Part (2): main digit string */
    if isdigit(*endptr as c_uchar as c_int) != 0 {
        have_digits = true;
        loop {
            endptr = endptr.add(1);
            if isdigit(*endptr as c_uchar as c_int) == 0 {
                break;
            }
        }
    }

    /* Part (3): optional decimal point and fractional digits */
    if *endptr == b'.' as c_char {
        endptr = endptr.add(1);
        if isdigit(*endptr as c_uchar as c_int) != 0 {
            have_digits = true;
            loop {
                endptr = endptr.add(1);
                if isdigit(*endptr as c_uchar as c_int) == 0 {
                    break;
                }
            }
        }
    }

    /* Complain if we don't have a valid number at this point */
    if !have_digits {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("invalid size: \"%s\"", str)
        );
    }

    /* Part (4): optional exponent */
    if *endptr == b'e' as c_char || *endptr == b'E' as c_char {
        let exponent: c_long;
        /* uninitialized in the C; strtol() sets it */
        let mut cp: *mut c_char = core::ptr::null_mut();

        /*
         * Note we might one day support EB units, so if what follows 'E'
         * isn't a number, just treat it all as a unit to be parsed.
         */
        exponent = strtol(endptr.add(1), &raw mut cp, 10);
        let _ = exponent; /* Silence -Wunused-result warnings */
        if cp > endptr.add(1) {
            endptr = cp;
        }
    }

    /*
     * Parse the number, saving the next character, which may be the first
     * character of the unit string.
     */
    saved_char = *endptr;
    *endptr = b'\0' as c_char;

    num = DatumGetNumeric(DirectFunctionCall3(
        numeric_in,
        CStringGetDatum(strptr),
        ObjectIdGetDatum(InvalidOid),
        Int32GetDatum(-1),
    ));

    *endptr = saved_char;

    /* Skip whitespace between number and unit */
    strptr = endptr;
    while isspace(*strptr as c_uchar as c_int) != 0 {
        strptr = strptr.add(1);
    }

    /* Handle possible unit */
    if *strptr != b'\0' as c_char {
        let mut unit: *const size_pretty_unit;
        let multiplier: int64;

        /* Trim any trailing whitespace */
        /* str + VARSIZE_ANY_EXHDR(arg) - 1: the pointer plus a size_t, less 1 */
        endptr = str.add(VARSIZE_ANY_EXHDR(arg)).sub(1);

        while isspace(*endptr as c_uchar as c_int) != 0 {
            endptr = endptr.sub(1);
        }

        endptr = endptr.add(1);
        *endptr = b'\0' as c_char;

        /* for (unit = size_pretty_units; unit->name != NULL; unit++) */
        unit = size_pretty_units.as_ptr();
        while !(*unit).name.is_null() {
            /* Parse the unit case-insensitively */
            if pg_strcasecmp(strptr, (*unit).name) == 0 {
                break;
            }
            unit = unit.add(1);
        }

        /* If not found, look in table of aliases */
        if (*unit).name.is_null() {
            /* for (const struct size_bytes_unit_alias *a = size_bytes_aliases; a->alias != NULL; a++) */
            let mut a: *const size_bytes_unit_alias = size_bytes_aliases.as_ptr();
            while !(*a).alias.is_null() {
                if pg_strcasecmp(strptr, (*a).alias) == 0 {
                    unit = size_pretty_units.as_ptr().offset((*a).unit_index as isize);
                    break;
                }
                a = a.add(1);
            }
        }

        /* Verify we found a valid unit in the loop above */
        if (*unit).name.is_null() {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("invalid size: \"%s\"", text_to_cstring(arg)),
                errdetail!("Invalid size unit: \"%s\".", strptr),
                errhint!(
                    "Valid units are \"bytes\", \"B\", \"kB\", \"MB\", \"GB\", \"TB\", and \"PB\"."
                )
            );
        }

        /* the uint8 shift count is promoted to int */
        multiplier = (1 as int64) << ((*unit).unitbits as c_int);

        if multiplier > 1 {
            let mul_num: Numeric;

            mul_num = int64_to_numeric(multiplier);

            num = DatumGetNumeric(DirectFunctionCall2(
                numeric_mul,
                NumericGetDatum(mul_num),
                NumericGetDatum(num),
            ));
        }
    }

    result = DatumGetInt64(DirectFunctionCall1(numeric_int8, NumericGetDatum(num)));

    Int64GetDatum(result)
}

/*
 * Get the filenode of a relation
 *
 * This is expected to be used in queries like
 *		SELECT pg_relation_filenode(oid) FROM pg_class;
 * That leads to a couple of choices.  We work from the pg_class row alone
 * rather than actually opening each relation, for efficiency.  We don't
 * fail if we can't find the relation --- some rows might be visible in
 * the query's MVCC snapshot even though the relations have been dropped.
 * (Note: we could avoid using the catcache, but there's little point
 * because the relation mapper also works "in the now".)  We also don't
 * fail if the relation doesn't have storage.  In all these cases it
 * seems better to quietly return NULL.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_relation_filenode(fcinfo: FunctionCallInfo) -> Datum {
    let relid: Oid = PG_GETARG_OID(fcinfo, 0);
    let result: RelFileNumber;
    let tuple: HeapTuple;
    let relform: Form_pg_class;

    tuple = SearchSysCache1(RELOID, ObjectIdGetDatum(relid));
    if !HeapTupleIsValid(tuple) {
        PG_RETURN_NULL!(fcinfo);
    }
    relform = GETSTRUCT(tuple) as Form_pg_class;

    if RELKIND_HAS_STORAGE((*relform).relkind) {
        if (*relform).relfilenode != 0 {
            result = (*relform).relfilenode;
        } else {
            /* Consult the relation mapper */
            result = RelationMapOidToFilenumber(relid, (*relform).relisshared);
        }
    } else {
        /* no storage, return NULL */
        result = InvalidRelFileNumber;
    }

    ReleaseSysCache(tuple);

    if !RelFileNumberIsValid(result) {
        PG_RETURN_NULL!(fcinfo);
    }

    ObjectIdGetDatum(result)
}

/*
 * Get the relation via (reltablespace, relfilenumber)
 *
 * This is expected to be used when somebody wants to match an individual file
 * on the filesystem back to its table. That's not trivially possible via
 * pg_class, because that doesn't contain the relfilenumbers of shared and nailed
 * tables.
 *
 * We don't fail but return NULL if we cannot find a mapping.
 *
 * Temporary relations are not detected, returning NULL (see
 * RelidByRelfilenumber() for the reasons).
 *
 * InvalidOid can be passed instead of the current database's default
 * tablespace.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_filenode_relation(fcinfo: FunctionCallInfo) -> Datum {
    let reltablespace: Oid = PG_GETARG_OID(fcinfo, 0);
    let relfilenumber: RelFileNumber = PG_GETARG_OID(fcinfo, 1);
    let heaprel: Oid;

    /* test needed so RelidByRelfilenumber doesn't misbehave */
    if !RelFileNumberIsValid(relfilenumber) {
        PG_RETURN_NULL!(fcinfo);
    }

    heaprel = RelidByRelfilenumber(reltablespace, relfilenumber);

    if !OidIsValid(heaprel) {
        PG_RETURN_NULL!(fcinfo);
    } else {
        ObjectIdGetDatum(heaprel)
    }
}

/*
 * Get the pathname (relative to $PGDATA) of a relation
 *
 * See comments for pg_relation_filenode.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_relation_filepath(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_relation_filepath);
    let relid: Oid = PG_GETARG_OID(fcinfo, 0);
    let tuple: HeapTuple;
    let relform: Form_pg_class;
    /* uninitialized in the C; every field is set below before it is read */
    let mut rlocator: RelFileLocator = RelFileLocator {
        spcOid: 0,
        dbOid: 0,
        relNumber: 0,
    };
    let backend: ProcNumber;
    let path: RelPathStr;

    tuple = SearchSysCache1(RELOID, ObjectIdGetDatum(relid));
    if !HeapTupleIsValid(tuple) {
        PG_RETURN_NULL!(fcinfo);
    }
    relform = GETSTRUCT(tuple) as Form_pg_class;

    if RELKIND_HAS_STORAGE((*relform).relkind) {
        /* This logic should match RelationInitPhysicalAddr */
        if (*relform).reltablespace != 0 {
            rlocator.spcOid = (*relform).reltablespace;
        } else {
            rlocator.spcOid = MyDatabaseTableSpace;
        }
        /* the int OID is converted to Oid for the comparison */
        if rlocator.spcOid == GLOBALTABLESPACE_OID as Oid {
            rlocator.dbOid = InvalidOid;
        } else {
            rlocator.dbOid = MyDatabaseId;
        }
        if (*relform).relfilenode != 0 {
            rlocator.relNumber = (*relform).relfilenode;
        } else {
            /* Consult the relation mapper */
            rlocator.relNumber = RelationMapOidToFilenumber(relid, (*relform).relisshared);
        }
    } else {
        /* no storage, return NULL */
        rlocator.relNumber = InvalidRelFileNumber;
        /* some compilers generate warnings without these next two lines */
        rlocator.dbOid = InvalidOid;
        rlocator.spcOid = InvalidOid;
    }

    if !RelFileNumberIsValid(rlocator.relNumber) {
        ReleaseSysCache(tuple);
        PG_RETURN_NULL!(fcinfo);
    }

    /* Determine owning backend. */
    /*
     * relpersistence is a char and the RELPERSISTENCE_xxx are ASCII
     * character constants, so matching on the byte gives the C's answer.
     */
    match (*relform).relpersistence as u8 {
        RELPERSISTENCE_UNLOGGED | RELPERSISTENCE_PERMANENT => {
            backend = INVALID_PROC_NUMBER;
        }
        RELPERSISTENCE_TEMP => {
            if isTempOrTempToastNamespace((*relform).relnamespace) {
                backend = ProcNumberForTempRelations();
            } else {
                /* Do it the hard way. */
                backend = GetTempNamespaceProcNumber((*relform).relnamespace);
                Assert!(backend != INVALID_PROC_NUMBER);
            }
        }
        _ => {
            /* the char is promoted to int for %c */
            elog!(
                ERROR,
                "invalid relpersistence: %c",
                (*relform).relpersistence as c_int
            );
            /* backend = INVALID_PROC_NUMBER; placate compiler: unreachable here */
        }
    }

    ReleaseSysCache(tuple);

    path = relpathbackend(rlocator, backend, MAIN_FORKNUM);

    PointerGetDatum(cstring_to_text(path.str_.as_ptr()))
}
