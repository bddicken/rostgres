/*-------------------------------------------------------------------------
 *
 * fileset.rs
 *	  Management of named temporary files.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/storage/file/fileset.rs
 *
 * Ported from fileset.c.
 *
 * FileSets provide a temporary namespace (think directory) so that files can
 * be discovered by name.
 *
 * FileSets can be used by backends when the temporary files need to be
 * opened/closed multiple times and the underlying files need to survive across
 * transactions.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uchar, c_ulong};

use pg_sys::libc::{INT_MAX, strlen};
use pg_sys::*;

pg_check_decl!(FileSetInit(_));
pg_check_decl!(FileSetCreate(_, _));
pg_check_decl!(FileSetOpen(_, _, _));
pg_check_decl!(FileSetDelete(_, _, _));
pg_check_decl!(FileSetDeleteAll(_));

/*
 * `lengthof(array)`, `(sizeof (array) / sizeof ((array)[0]))`, a size_t, for
 * an array reached through a pointer.
 */
#[inline(always)]
fn lengthof<T, const N: usize>(_array: *const [T; N]) -> usize {
    N
}

/*
 * Initialize a space for temporary files. This API can be used by shared
 * fileset as well as if the temporary files are used only by single backend
 * but the files need to be opened and closed multiple times and also the
 * underlying files need to survive across transactions.
 *
 * The callers are expected to explicitly remove such files by using
 * FileSetDelete/FileSetDeleteAll.
 *
 * Files will be distributed over the tablespaces configured in
 * temp_tablespaces.
 *
 * Under the covers the set is one or more directories which will eventually
 * be deleted.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn FileSetInit(fileset: *mut FileSet) {
    static mut counter: uint32 = 0;

    (*fileset).creator_pid = MyProcPid;
    (*fileset).number = counter;
    /* uint32 + 1 wraps; INT_MAX is converted to uint32 */
    counter = counter.wrapping_add(1) % INT_MAX as uint32;

    /* Capture the tablespace OIDs so that all backends agree on them. */
    PrepareTempTablespaces();
    (*fileset).ntablespaces = GetTempTablespaces(
        (&raw mut (*fileset).tablespaces).cast::<Oid>(),
        lengthof(&raw const (*fileset).tablespaces) as c_int,
    );
    if (*fileset).ntablespaces == 0 {
        /* If the GUC is empty, use current database's default tablespace */
        *(&raw mut (*fileset).tablespaces).cast::<Oid>() = MyDatabaseTableSpace;
        (*fileset).ntablespaces = 1;
    } else {
        let mut i: c_int;

        /*
         * An entry of InvalidOid means use the default tablespace for the
         * current database.  Replace that now, to be sure that all users of
         * the FileSet agree on what to do.
         */
        i = 0;
        while i < (*fileset).ntablespaces {
            let ts: *mut Oid = (&raw mut (*fileset).tablespaces)
                .cast::<Oid>()
                .offset(i as isize);
            if *ts == InvalidOid {
                *ts = MyDatabaseTableSpace;
            }
            i += 1;
        }
    }
}

/*
 * Create a new file in the given set.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn FileSetCreate(fileset: *mut FileSet, name: *const c_char) -> File {
    let mut path: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
    let mut file: File;

    FilePath(path.as_mut_ptr(), fileset, name);
    file = PathNameCreateTemporaryFile(path.as_ptr(), false);

    /* If we failed, see if we need to create the directory on demand. */
    if file <= 0 {
        let mut tempdirpath: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
        let mut filesetpath: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
        let tablespace: Oid = ChooseTablespace(fileset, name);

        TempTablespacePath(tempdirpath.as_mut_ptr(), tablespace);
        FileSetPath(filesetpath.as_mut_ptr(), fileset, tablespace);
        PathNameCreateTemporaryDir(tempdirpath.as_ptr(), filesetpath.as_ptr());
        file = PathNameCreateTemporaryFile(path.as_ptr(), true);
    }

    file
}

/*
 * Open a file that was created with FileSetCreate()
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn FileSetOpen(
    fileset: *mut FileSet,
    name: *const c_char,
    mode: c_int,
) -> File {
    let mut path: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
    let file: File;

    FilePath(path.as_mut_ptr(), fileset, name);
    file = PathNameOpenTemporaryFile(path.as_ptr(), mode);

    file
}

/*
 * Delete a file that was created with FileSetCreate().
 *
 * Return true if the file existed, false if didn't.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn FileSetDelete(
    fileset: *mut FileSet,
    name: *const c_char,
    error_on_failure: bool,
) -> bool {
    let mut path: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];

    FilePath(path.as_mut_ptr(), fileset, name);

    PathNameDeleteTemporaryFile(path.as_ptr(), error_on_failure)
}

/*
 * Delete all files in the set.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn FileSetDeleteAll(fileset: *mut FileSet) {
    let mut dirpath: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
    let mut i: c_int;

    /*
     * Delete the directory we created in each tablespace.  Doesn't fail
     * because we use this in error cleanup paths, but can generate LOG
     * message on IO error.
     */
    i = 0;
    while i < (*fileset).ntablespaces {
        FileSetPath(
            dirpath.as_mut_ptr(),
            fileset,
            *(&raw const (*fileset).tablespaces)
                .cast::<Oid>()
                .offset(i as isize),
        );
        PathNameDeleteTemporaryDir(dirpath.as_ptr());
        i += 1;
    }
}

/*
 * Build the path for the directory holding the files backing a FileSet in a
 * given tablespace.
 */
unsafe fn FileSetPath(path: *mut c_char, fileset: *mut FileSet, tablespace: Oid) {
    let mut tempdirpath: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];

    TempTablespacePath(tempdirpath.as_mut_ptr(), tablespace);
    snprintf!(
        path,
        MAXPGPATH as usize,
        "%s/%s%lu.%u.fileset",
        tempdirpath.as_ptr(),
        PG_TEMP_FILE_PREFIX.as_ptr(),
        (*fileset).creator_pid as c_ulong,
        (*fileset).number
    );
}

/*
 * Sorting has to determine which tablespace a given temporary file belongs in.
 */
unsafe fn ChooseTablespace(fileset: *const FileSet, name: *const c_char) -> Oid {
    let hash: uint32 = hash_bytes(name as *const c_uchar, strlen(name) as c_int);

    /* hash % ntablespaces: the int is converted to uint32 */
    *(&raw const (*fileset).tablespaces)
        .cast::<Oid>()
        .add((hash % (*fileset).ntablespaces as uint32) as usize)
}

/*
 * Compute the full path of a file in a FileSet.
 */
unsafe fn FilePath(path: *mut c_char, fileset: *mut FileSet, name: *const c_char) {
    let mut dirpath: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];

    FileSetPath(
        dirpath.as_mut_ptr(),
        fileset,
        ChooseTablespace(fileset, name),
    );
    snprintf!(path, MAXPGPATH as usize, "%s/%s", dirpath.as_ptr(), name);
}
