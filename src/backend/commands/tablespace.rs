/*-------------------------------------------------------------------------
 *
 * tablespace.rs
 *	  Commands to manipulate table spaces
 *
 * Tablespaces in PostgreSQL are designed to allow users to determine
 * where the data file(s) for a given database object reside on the file
 * system.
 *
 * A tablespace represents a directory on the file system. At tablespace
 * creation time, the directory must be empty. To simplify things and
 * remove the possibility of having file name conflicts, we isolate
 * files within a tablespace into database-specific subdirectories.
 *
 * To support file access via the information given in RelFileLocator, we
 * maintain a symbolic-link map in $PGDATA/pg_tblspc. The symlinks are
 * named by tablespace OIDs and point to the actual tablespace directories.
 * There is also a per-cluster version directory in each tablespace.
 * Thus the full path to an arbitrary file is
 *			$PGDATA/pg_tblspc/spcoid/PG_MAJORVER_CATVER/dboid/relfilenumber
 * e.g.
 *			$PGDATA/pg_tblspc/20981/PG_9.0_201002161/719849/83292814
 *
 * There are two tablespaces created at initdb time: pg_global (for shared
 * tables) and pg_default (for everything else).  For backwards compatibility
 * and to remain functional on platforms without symlinks, these tablespaces
 * are accessed specially: they are respectively
 *			$PGDATA/global/relfilenumber
 *			$PGDATA/base/dboid/relfilenumber
 *
 * To allow CREATE DATABASE to give a new database a default tablespace
 * that's different from the template database's default, we make the
 * provision that a zero in pg_class.reltablespace means the database's
 * default tablespace.  Without this, CREATE DATABASE would have to go in
 * and munge the system catalogs of the new database.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/commands/tablespace.rs
 *
 * Ported from tablespace.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uint, c_void};
use core::mem::{MaybeUninit, offset_of, size_of};
use core::ptr::null_mut;

#[cfg(ENFORCE_REGRESSION_TEST_NAME_RESTRICTIONS)]
use pg_sys::libc::strncmp;
use pg_sys::libc::{
    EEXIST, ENOENT, S_ISDIR, S_ISLNK, errno, memcpy, memset, strchr, strcmp, strlen, strpbrk,
};
use pg_sys::*;

pg_check_decl!(TablespaceCreateDbspace(_, _, _));
pg_check_decl!(CreateTableSpace(_));
pg_check_decl!(DropTableSpace(_));
pg_check_decl!(directory_is_empty(_));
pg_check_decl!(remove_tablespace_symlink(_));
pg_check_decl!(RenameTableSpace(_, _));
pg_check_decl!(AlterTableSpaceOptions(_));
pg_check_decl!(check_default_tablespace(_, _, _));
pg_check_decl!(GetDefaultTablespace(_, _));
pg_check_decl!(check_temp_tablespaces(_, _, _));
pg_check_decl!(assign_temp_tablespaces(_, _));
pg_check_decl!(PrepareTempTablespaces());
pg_check_decl!(get_tablespace_oid(_, _));
pg_check_decl!(get_tablespace_name(_));
pg_check_decl!(tblspc_redo(_));

/* GUC variables */
#[unsafe(no_mangle)]
pub static mut default_tablespace: *mut c_char = null_mut();
#[unsafe(no_mangle)]
pub static mut temp_tablespaces: *mut c_char = null_mut();
#[unsafe(no_mangle)]
pub static mut allow_in_place_tablespaces: bool = false;

#[unsafe(no_mangle)]
pub static mut binary_upgrade_next_pg_tablespace_oid: Oid = InvalidOid;

/* Each exported variable has the type its header declares for it */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut *mut c_char; 2] = [
            &raw mut pg_sys::default_tablespace,
            &raw mut default_tablespace,
        ];
        let _: [*mut *mut c_char; 2] =
            [&raw mut pg_sys::temp_tablespaces, &raw mut temp_tablespaces];
        let _: [*mut bool; 2] = [
            &raw mut pg_sys::allow_in_place_tablespaces,
            &raw mut allow_in_place_tablespaces,
        ];
        let _: [*mut Oid; 2] = [
            &raw mut pg_sys::binary_upgrade_next_pg_tablespace_oid,
            &raw mut binary_upgrade_next_pg_tablespace_oid,
        ];
    }
};

/* (create_tablespace_directories and destroy_tablespace_directories are
 * declared in the C) */

/*
 * Each database using a table space is isolated into its own name space
 * by a subdirectory named for the database OID.  On first creation of an
 * object in the tablespace, create the subdirectory.  If the subdirectory
 * already exists, fall through quietly.
 *
 * isRedo indicates that we are creating an object during WAL replay.
 * In this case we will cope with the possibility of the tablespace
 * directory not being there either --- this could happen if we are
 * replaying an operation on a table in a subsequently-dropped tablespace.
 * We handle this by making a directory in the place where the tablespace
 * symlink would normally be.  This isn't an exact replay of course, but
 * it's the best we can do given the available information.
 *
 * If tablespaces are not supported, we still need it in case we have to
 * re-create a database subdirectory (of $PGDATA/base) during WAL replay.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn TablespaceCreateDbspace(spcOid: Oid, dbOid: Oid, isRedo: bool) {
    pg_func!(TablespaceCreateDbspace);

    let mut st = MaybeUninit::<stat>::uninit();
    let dir: *mut c_char;

    /*
     * The global tablespace doesn't have per-database subdirectories, so
     * nothing to do for it.
     */
    if spcOid == GLOBALTABLESPACE_OID as Oid {
        return;
    }

    Assert!(OidIsValid(spcOid));
    Assert!(OidIsValid(dbOid));

    dir = GetDatabasePath(dbOid, spcOid);

    if stat(dir, st.as_mut_ptr()) < 0 {
        /* Directory does not exist? */
        if *errno() == ENOENT {
            /*
             * Acquire TablespaceCreateLock to ensure that no DROP TABLESPACE
             * or TablespaceCreateDbspace is running concurrently.
             */
            LWLockAcquire(TablespaceCreateLock(), LW_EXCLUSIVE);

            /*
             * Recheck to see if someone created the directory while we were
             * waiting for lock.
             */
            if stat(dir, st.as_mut_ptr()) == 0 && S_ISDIR((*st.as_ptr()).st_mode) != 0 {
                /* Directory was created */
            } else {
                /* Directory creation failed? */
                if MakePGDirectory(dir) < 0 {
                    /* Failure other than not exists or not in WAL replay? */
                    if *errno() != ENOENT || !isRedo {
                        ereport!(
                            ERROR,
                            errcode_for_file_access(),
                            errmsg!("could not create directory \"%s\": %m", dir)
                        );
                    }

                    /*
                     * During WAL replay, it's conceivable that several levels
                     * of directories are missing if tablespaces are dropped
                     * further ahead of the WAL stream than we're currently
                     * replaying.  An easy way forward is to create them as
                     * plain directories and hope they are removed by further
                     * WAL replay if necessary.  If this also fails, there is
                     * trouble we cannot get out of, so just report that and
                     * bail out.
                     */
                    if pg_mkdir_p(dir, pg_dir_create_mode) < 0 {
                        ereport!(
                            ERROR,
                            errcode_for_file_access(),
                            errmsg!("could not create directory \"%s\": %m", dir)
                        );
                    }
                }
            }

            LWLockRelease(TablespaceCreateLock());
        } else {
            ereport!(
                ERROR,
                errcode_for_file_access(),
                errmsg!("could not stat directory \"%s\": %m", dir)
            );
        }
    } else {
        /* Is it not a directory? */
        if S_ISDIR((*st.as_ptr()).st_mode) == 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_WRONG_OBJECT_TYPE),
                errmsg!("\"%s\" exists but is not a directory", dir)
            );
        }
    }

    pfree(dir as *mut c_void);
}

/*
 * Create a table space
 *
 * Only superusers can create a tablespace. This seems a reasonable restriction
 * since we're determining the system layout and, anyway, we probably have
 * root if we're doing this kind of activity
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CreateTableSpace(stmt: *mut CreateTableSpaceStmt) -> Oid {
    pg_func!(CreateTableSpace);

    let rel: Relation;
    /* uninitialized in the C */
    let mut values: [Datum; Natts_pg_tablespace as usize] = [0; Natts_pg_tablespace as usize];
    /* = {0} in the C */
    let mut nulls: [bool; Natts_pg_tablespace as usize] = [false; Natts_pg_tablespace as usize];
    let tuple: HeapTuple;
    let tablespaceoid: Oid;
    let location: *mut c_char;
    let ownerId: Oid;
    let newOptions: Datum;
    let in_place: bool;

    /* Must be superuser */
    if !superuser() {
        ereport!(
            ERROR,
            errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
            errmsg!(
                "permission denied to create tablespace \"%s\"",
                (*stmt).tablespacename
            ),
            errhint!("Must be superuser to create a tablespace.")
        );
    }

    /* However, the eventual owner of the tablespace need not be */
    if !(*stmt).owner.is_null() {
        ownerId = get_rolespec_oid((*stmt).owner, false);
    } else {
        ownerId = GetUserId();
    }

    /* Unix-ify the offered path, and strip any trailing slashes */
    location = pstrdup((*stmt).location);
    canonicalize_path(location);

    /* disallow quotes, else CREATE DATABASE would be at risk */
    if !strchr(location, b'\'' as c_int).is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_NAME),
            errmsg!("tablespace location cannot contain single quotes")
        );
    }

    /* Report error if name has \n or \r character. */
    if !strpbrk((*stmt).tablespacename, c"\n\r".as_ptr()).is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!(
                "tablespace name \"%s\" contains a newline or carriage return character",
                (*stmt).tablespacename
            )
        );
    }

    in_place = allow_in_place_tablespaces && strlen(location) == 0;

    /*
     * Allowing relative paths seems risky
     *
     * This also helps us ensure that location is not empty or whitespace,
     * unless specifying a developer-only in-place tablespace.
     */
    if !in_place && is_absolute_path(location) == 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
            errmsg!("tablespace location must be an absolute path")
        );
    }

    /*
     * Check that location isn't too long. Remember that we're going to append
     * 'PG_XXX/<dboid>/<relid>_<fork>.<nnn>'.  FYI, we never actually
     * reference the whole path here, but MakePGDirectory() uses the first two
     * parts.
     */
    /* computed in size_t, as the C does: each int constant is converted */
    if strlen(location)
        .wrapping_add(1)
        .wrapping_add(strlen(TABLESPACE_VERSION_DIRECTORY.as_ptr()))
        .wrapping_add(1)
        .wrapping_add(OIDCHARS as usize)
        .wrapping_add(1)
        .wrapping_add(OIDCHARS as usize)
        .wrapping_add(1)
        .wrapping_add(FORKNAMECHARS as usize)
        .wrapping_add(1)
        .wrapping_add(OIDCHARS as usize)
        > MAXPGPATH as usize
    {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
            errmsg!("tablespace location \"%s\" is too long", location)
        );
    }

    /* Warn if the tablespace is in the data directory. */
    if path_is_prefix_of_path(DataDir, location) {
        ereport!(
            WARNING,
            errcode(ERRCODE_INVALID_OBJECT_DEFINITION),
            errmsg!("tablespace location should not be inside the data directory")
        );
    }

    /*
     * Disallow creation of tablespaces named "pg_xxx"; we reserve this
     * namespace for system purposes.
     */
    if !allowSystemTableMods && IsReservedName((*stmt).tablespacename) {
        ereport!(
            ERROR,
            errcode(ERRCODE_RESERVED_NAME),
            errmsg!(
                "unacceptable tablespace name \"%s\"",
                (*stmt).tablespacename
            ),
            errdetail!("The prefix \"pg_\" is reserved for system tablespaces.")
        );
    }

    /*
     * If built with appropriate switch, whine when regression-testing
     * conventions for tablespace names are violated.
     */
    #[cfg(ENFORCE_REGRESSION_TEST_NAME_RESTRICTIONS)]
    if strncmp((*stmt).tablespacename, c"regress_".as_ptr(), 8) != 0 {
        elog!(
            WARNING,
            "tablespaces created by regression test cases should have names starting with \"regress_\""
        );
    }

    /*
     * Check that there is no other tablespace by this name.  (The unique
     * index would catch this anyway, but might as well give a friendlier
     * message.)
     */
    if OidIsValid(get_tablespace_oid((*stmt).tablespacename, true)) {
        ereport!(
            ERROR,
            errcode(ERRCODE_DUPLICATE_OBJECT),
            errmsg!("tablespace \"%s\" already exists", (*stmt).tablespacename)
        );
    }

    /*
     * Insert tuple into pg_tablespace.  The purpose of doing this first is to
     * lock the proposed tablename against other would-be creators. The
     * insertion will roll back if we find problems below.
     */
    rel = table_open(TableSpaceRelationId as Oid, RowExclusiveLock);

    if IsBinaryUpgrade {
        /* Use binary-upgrade override for tablespace oid */
        if !OidIsValid(binary_upgrade_next_pg_tablespace_oid) {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                errmsg!("pg_tablespace OID value not set when in binary upgrade mode")
            );
        }

        tablespaceoid = binary_upgrade_next_pg_tablespace_oid;
        binary_upgrade_next_pg_tablespace_oid = InvalidOid;
    } else {
        tablespaceoid = GetNewOidWithIndex(
            rel,
            TablespaceOidIndexId as Oid,
            Anum_pg_tablespace_oid as AttrNumber,
        );
    }
    values[(Anum_pg_tablespace_oid - 1) as usize] = ObjectIdGetDatum(tablespaceoid);
    values[(Anum_pg_tablespace_spcname - 1) as usize] =
        DirectFunctionCall1(namein, CStringGetDatum((*stmt).tablespacename));
    values[(Anum_pg_tablespace_spcowner - 1) as usize] = ObjectIdGetDatum(ownerId);
    nulls[(Anum_pg_tablespace_spcacl - 1) as usize] = true;

    /* Generate new proposed spcoptions (text array) */
    newOptions = transformRelOptions(
        0 as Datum,
        (*stmt).options,
        null_mut(),
        null_mut(),
        false,
        false,
    );
    let _ = tablespace_reloptions(newOptions, true);
    if newOptions != 0 as Datum {
        values[(Anum_pg_tablespace_spcoptions - 1) as usize] = newOptions;
    } else {
        nulls[(Anum_pg_tablespace_spcoptions - 1) as usize] = true;
    }

    tuple = heap_form_tuple((*rel).rd_att, values.as_ptr(), nulls.as_ptr());

    CatalogTupleInsert(rel, tuple);

    heap_freetuple(tuple);

    /* Record dependency on owner */
    recordDependencyOnOwner(TableSpaceRelationId as Oid, tablespaceoid, ownerId);

    /* Post creation hook for new tablespace */
    InvokeObjectPostCreateHook(TableSpaceRelationId as Oid, tablespaceoid, 0);

    create_tablespace_directories(location, tablespaceoid);

    /* Record the filesystem change in XLOG */
    {
        let mut xlrec = MaybeUninit::<xl_tblspc_create_rec>::uninit();

        (*xlrec.as_mut_ptr()).ts_id = tablespaceoid;

        XLogBeginInsert();
        /* offsetof() is a size_t, converted to the uint32 parameter */
        XLogRegisterData(
            xlrec.as_ptr() as *const c_void,
            offset_of!(xl_tblspc_create_rec, ts_path) as uint32,
        );
        XLogRegisterData(
            location as *const c_void,
            strlen(location).wrapping_add(1) as uint32,
        );

        let _ = XLogInsert(RM_TBLSPC_ID as RmgrId, XLOG_TBLSPC_CREATE as uint8);
    }

    /*
     * Force synchronous commit, to minimize the window between creating the
     * symlink on-disk and marking the transaction committed.  It's not great
     * that there is any window at all, but definitely we don't want to make
     * it larger than necessary.
     */
    ForceSyncCommit();

    pfree(location as *mut c_void);

    /* We keep the lock on pg_tablespace until commit */
    table_close(rel, NoLock);

    tablespaceoid
}

/*
 * Drop a table space
 *
 * Be careful to check that the tablespace is empty.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn DropTableSpace(stmt: *mut DropTableSpaceStmt) {
    pg_func!(DropTableSpace);

    let tablespacename: *mut c_char = (*stmt).tablespacename;
    let scandesc: TableScanDesc;
    let rel: Relation;
    let tuple: HeapTuple;
    let spcform: Form_pg_tablespace;
    let mut entry = MaybeUninit::<[ScanKeyData; 1]>::uninit();
    let tablespaceoid: Oid;
    let mut detail: *mut c_char = null_mut();
    let mut detail_log: *mut c_char = null_mut();

    /*
     * Find the target tuple
     */
    rel = table_open(TableSpaceRelationId as Oid, RowExclusiveLock);

    ScanKeyInit(
        entry.as_mut_ptr().cast::<ScanKeyData>(),
        Anum_pg_tablespace_spcname as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_NAMEEQ as RegProcedure,
        CStringGetDatum(tablespacename),
    );
    scandesc = table_beginscan_catalog(rel, 1, entry.as_mut_ptr().cast::<ScanKeyData>());
    tuple = heap_getnext(scandesc, ForwardScanDirection);

    if !HeapTupleIsValid(tuple) {
        if !(*stmt).missing_ok {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_OBJECT),
                errmsg!("tablespace \"%s\" does not exist", tablespacename)
            );
        } else {
            ereport!(
                NOTICE,
                errmsg!("tablespace \"%s\" does not exist, skipping", tablespacename)
            );
            table_endscan(scandesc);
            table_close(rel, NoLock);
        }
        return;
    }

    spcform = GETSTRUCT(tuple) as Form_pg_tablespace;
    tablespaceoid = (*spcform).oid;

    /* Must be tablespace owner */
    if !object_ownercheck(TableSpaceRelationId as Oid, tablespaceoid, GetUserId()) {
        aclcheck_error(ACLCHECK_NOT_OWNER, OBJECT_TABLESPACE, tablespacename);
    }

    /* Disallow drop of the standard tablespaces, even by superuser */
    if IsPinnedObject(TableSpaceRelationId as Oid, tablespaceoid) {
        aclcheck_error(ACLCHECK_NO_PRIV, OBJECT_TABLESPACE, tablespacename);
    }

    /* Prevent new shared dependencies while we drop the tablespace. */
    LockSharedObject(
        TableSpaceRelationId as Oid,
        tablespaceoid,
        0,
        AccessExclusiveLock,
    );

    /* Check for pg_shdepend entries depending on this tablespace */
    if checkSharedDependencies(
        TableSpaceRelationId as Oid,
        tablespaceoid,
        &raw mut detail,
        &raw mut detail_log,
    ) {
        ereport!(
            ERROR,
            errcode(ERRCODE_DEPENDENT_OBJECTS_STILL_EXIST),
            errmsg!(
                "tablespace \"%s\" cannot be dropped because some objects depend on it",
                tablespacename
            ),
            errdetail_internal!("%s", detail),
            errdetail_log!("%s", detail_log)
        );
    }

    /* DROP hook for the tablespace being removed */
    InvokeObjectDropHook(TableSpaceRelationId as Oid, tablespaceoid, 0);

    /*
     * Remove the pg_tablespace tuple (this will roll back if we fail below)
     */
    CatalogTupleDelete(rel, &raw const (*tuple).t_self);

    table_endscan(scandesc);

    /*
     * Remove any comments or security labels on this tablespace.
     */
    DeleteSharedComments(tablespaceoid, TableSpaceRelationId as Oid);
    DeleteSharedSecurityLabel(tablespaceoid, TableSpaceRelationId as Oid);

    /*
     * Remove dependency on owner.
     */
    deleteSharedDependencyRecordsFor(TableSpaceRelationId as Oid, tablespaceoid, 0);

    /*
     * Acquire TablespaceCreateLock to ensure that no TablespaceCreateDbspace
     * is running concurrently.
     */
    LWLockAcquire(TablespaceCreateLock(), LW_EXCLUSIVE);

    /*
     * Try to remove the physical infrastructure.
     */
    if !destroy_tablespace_directories(tablespaceoid, false) {
        /*
         * Not all files deleted?  However, there can be lingering empty files
         * in the directories, left behind by for example DROP TABLE, that
         * have been scheduled for deletion at next checkpoint (see comments
         * in mdunlink() for details).  We could just delete them immediately,
         * but we can't tell them apart from important data files that we
         * mustn't delete.  So instead, we force a checkpoint which will clean
         * out any lingering files, and try again.
         */
        RequestCheckpoint(CHECKPOINT_FAST | CHECKPOINT_FORCE | CHECKPOINT_WAIT);

        /*
         * On Windows, an unlinked file persists in the directory listing
         * until no process retains an open handle for the file.  The DDL
         * commands that schedule files for unlink send invalidation messages
         * directing other PostgreSQL processes to close the files, but
         * nothing guarantees they'll be processed in time.  So, we'll also
         * use a global barrier to ask all backends to close all files, and
         * wait until they're finished.
         */
        LWLockRelease(TablespaceCreateLock());
        WaitForProcSignalBarrier(EmitProcSignalBarrier(PROCSIGNAL_BARRIER_SMGRRELEASE));
        LWLockAcquire(TablespaceCreateLock(), LW_EXCLUSIVE);

        /* And now try again. */
        if !destroy_tablespace_directories(tablespaceoid, false) {
            /* Still not empty, the files must be important then */
            ereport!(
                ERROR,
                errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                errmsg!("tablespace \"%s\" is not empty", tablespacename)
            );
        }
    }

    /* Record the filesystem change in XLOG */
    {
        let mut xlrec = MaybeUninit::<xl_tblspc_drop_rec>::uninit();

        (*xlrec.as_mut_ptr()).ts_id = tablespaceoid;

        XLogBeginInsert();
        XLogRegisterData(
            xlrec.as_ptr() as *const c_void,
            size_of::<xl_tblspc_drop_rec>() as uint32,
        );

        let _ = XLogInsert(RM_TBLSPC_ID as RmgrId, XLOG_TBLSPC_DROP as uint8);
    }

    /*
     * Note: because we checked that the tablespace was empty, there should be
     * no need to worry about flushing shared buffers or free space map
     * entries for relations in the tablespace.
     */

    /*
     * Force synchronous commit, to minimize the window between removing the
     * files on-disk and marking the transaction committed.  It's not great
     * that there is any window at all, but definitely we don't want to make
     * it larger than necessary.
     */
    ForceSyncCommit();

    /*
     * Allow TablespaceCreateDbspace again.
     */
    LWLockRelease(TablespaceCreateLock());

    /* We keep the lock on pg_tablespace until commit */
    table_close(rel, NoLock);
}

/*
 * create_tablespace_directories
 *
 *	Attempt to create filesystem infrastructure linking $PGDATA/pg_tblspc/
 *	to the specified directory
 */
unsafe fn create_tablespace_directories(location: *const c_char, tablespaceoid: Oid) {
    pg_func!(create_tablespace_directories);

    let linkloc: *mut c_char;
    let location_with_version_dir: *mut c_char;
    let mut st = MaybeUninit::<stat>::uninit();
    let in_place: bool;

    linkloc = psprintf!("%s/%u", PG_TBLSPC_DIR.as_ptr(), tablespaceoid);

    /*
     * If we're asked to make an 'in place' tablespace, create the directory
     * directly where the symlink would normally go.  This is a developer-only
     * option for now, to facilitate regression testing.
     */
    in_place = strlen(location) == 0;

    if in_place {
        if MakePGDirectory(linkloc) < 0 && *errno() != EEXIST {
            ereport!(
                ERROR,
                errcode_for_file_access(),
                errmsg!("could not create directory \"%s\": %m", linkloc)
            );
        }
    }

    location_with_version_dir = psprintf!(
        "%s/%s",
        if in_place {
            linkloc as *const c_char
        } else {
            location
        },
        TABLESPACE_VERSION_DIRECTORY.as_ptr()
    );

    /*
     * Attempt to coerce target directory to safe permissions.  If this fails,
     * it doesn't exist or has the wrong owner.  Not needed for in-place mode,
     * because in that case we created the directory with the desired
     * permissions.
     */
    /* pg_dir_create_mode, an int, is converted to chmod()'s mode_t */
    if !in_place && chmod(location, pg_dir_create_mode as mode_t) != 0 {
        if *errno() == ENOENT {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_FILE),
                errmsg!("directory \"%s\" does not exist", location),
                if InRecovery {
                    errhint!(
                        "Create this directory for the tablespace before restarting the server."
                    )
                } else {
                    0
                }
            );
        } else {
            ereport!(
                ERROR,
                errcode_for_file_access(),
                errmsg!(
                    "could not set permissions on directory \"%s\": %m",
                    location
                )
            );
        }
    }

    /*
     * The creation of the version directory prevents more than one tablespace
     * in a single location.  This imitates TablespaceCreateDbspace(), but it
     * ignores concurrency and missing parent directories.  The chmod() would
     * have failed in the absence of a parent.  pg_tablespace_spcname_index
     * prevents concurrency.
     */
    if stat(location_with_version_dir, st.as_mut_ptr()) < 0 {
        if *errno() != ENOENT {
            ereport!(
                ERROR,
                errcode_for_file_access(),
                errmsg!(
                    "could not stat directory \"%s\": %m",
                    location_with_version_dir
                )
            );
        } else if MakePGDirectory(location_with_version_dir) < 0 {
            ereport!(
                ERROR,
                errcode_for_file_access(),
                errmsg!(
                    "could not create directory \"%s\": %m",
                    location_with_version_dir
                )
            );
        }
    } else if S_ISDIR((*st.as_ptr()).st_mode) == 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_WRONG_OBJECT_TYPE),
            errmsg!(
                "\"%s\" exists but is not a directory",
                location_with_version_dir
            )
        );
    } else if !InRecovery {
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_IN_USE),
            errmsg!(
                "directory \"%s\" already in use as a tablespace",
                location_with_version_dir
            )
        );
    }

    /*
     * In recovery, remove old symlink, in case it points to the wrong place.
     */
    if !in_place && InRecovery {
        remove_tablespace_symlink(linkloc);
    }

    /*
     * Create the symlink under PGDATA
     */
    if !in_place && symlink(location, linkloc) < 0 {
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!("could not create symbolic link \"%s\": %m", linkloc)
        );
    }

    pfree(linkloc as *mut c_void);
    pfree(location_with_version_dir as *mut c_void);
}

/*
 * destroy_tablespace_directories
 *
 * Attempt to remove filesystem infrastructure for the tablespace.
 *
 * 'redo' indicates we are redoing a drop from XLOG; in that case we should
 * not throw an ERROR for problems, just LOG them.  The worst consequence of
 * not removing files here would be failure to release some disk space, which
 * does not justify throwing an error that would require manual intervention
 * to get the database running again.
 *
 * Returns true if successful, false if some subdirectory is not empty
 */
unsafe fn destroy_tablespace_directories(tablespaceoid: Oid, redo: bool) -> bool {
    pg_func!(destroy_tablespace_directories);

    let linkloc: *mut c_char;
    let linkloc_with_version_dir: *mut c_char;
    let dirdesc: *mut DIR;
    let mut de: *mut dirent;
    let mut subfile: *mut c_char;
    let mut st = MaybeUninit::<stat>::uninit();

    linkloc_with_version_dir = psprintf!(
        "%s/%u/%s",
        PG_TBLSPC_DIR.as_ptr(),
        tablespaceoid,
        TABLESPACE_VERSION_DIRECTORY.as_ptr()
    );

    /* The C's "goto remove_symlink" breaks out of this block. */
    'remove_symlink: {
        /*
         * Check if the tablespace still contains any files.  We try to rmdir each
         * per-database directory we find in it.  rmdir failure implies there are
         * still files in that subdirectory, so give up.  (We do not have to worry
         * about undoing any already completed rmdirs, since the next attempt to
         * use the tablespace from that database will simply recreate the
         * subdirectory via TablespaceCreateDbspace.)
         *
         * Since we hold TablespaceCreateLock, no one else should be creating any
         * fresh subdirectories in parallel. It is possible that new files are
         * being created within subdirectories, though, so the rmdir call could
         * fail.  Worst consequence is a less friendly error message.
         *
         * If redo is true then ENOENT is a likely outcome here, and we allow it
         * to pass without comment.  In normal operation we still allow it, but
         * with a warning.  This is because even though ProcessUtility disallows
         * DROP TABLESPACE in a transaction block, it's possible that a previous
         * DROP failed and rolled back after removing the tablespace directories
         * and/or symlink.  We want to allow a new DROP attempt to succeed at
         * removing the catalog entries (and symlink if still present), so we
         * should not give a hard error here.
         */
        dirdesc = AllocateDir(linkloc_with_version_dir);
        if dirdesc.is_null() {
            if *errno() == ENOENT {
                if !redo {
                    ereport!(
                        WARNING,
                        errcode_for_file_access(),
                        errmsg!(
                            "could not open directory \"%s\": %m",
                            linkloc_with_version_dir
                        )
                    );
                }
                /* The symlink might still exist, so go try to remove it */
                break 'remove_symlink;
            } else if redo {
                /* in redo, just log other types of error */
                ereport!(
                    LOG,
                    errcode_for_file_access(),
                    errmsg!(
                        "could not open directory \"%s\": %m",
                        linkloc_with_version_dir
                    )
                );
                pfree(linkloc_with_version_dir as *mut c_void);
                return false;
            }
            /* else let ReadDir report the error */
        }

        /* while ((de = ReadDir(dirdesc, linkloc_with_version_dir)) != NULL) */
        loop {
            de = ReadDir(dirdesc, linkloc_with_version_dir);
            if de.is_null() {
                break;
            }

            if strcmp((&raw const (*de).d_name).cast::<c_char>(), c".".as_ptr()) == 0
                || strcmp((&raw const (*de).d_name).cast::<c_char>(), c"..".as_ptr()) == 0
            {
                continue;
            }

            subfile = psprintf!(
                "%s/%s",
                linkloc_with_version_dir,
                (&raw const (*de).d_name).cast::<c_char>()
            );

            /* This check is just to deliver a friendlier error message */
            if !redo && !directory_is_empty(subfile) {
                FreeDir(dirdesc);
                pfree(subfile as *mut c_void);
                pfree(linkloc_with_version_dir as *mut c_void);
                return false;
            }

            /* remove empty directory */
            if rmdir(subfile) < 0 {
                ereport!(
                    if redo { LOG } else { ERROR },
                    errcode_for_file_access(),
                    errmsg!("could not remove directory \"%s\": %m", subfile)
                );
            }

            pfree(subfile as *mut c_void);
        }

        FreeDir(dirdesc);

        /* remove version directory */
        if rmdir(linkloc_with_version_dir) < 0 {
            ereport!(
                if redo { LOG } else { ERROR },
                errcode_for_file_access(),
                errmsg!(
                    "could not remove directory \"%s\": %m",
                    linkloc_with_version_dir
                )
            );
            pfree(linkloc_with_version_dir as *mut c_void);
            return false;
        }
    }

    /*
     * Try to remove the symlink.  We must however deal with the possibility
     * that it's a directory instead of a symlink --- this could happen during
     * WAL replay (see TablespaceCreateDbspace).
     *
     * Note: in the redo case, we'll return true if this final step fails;
     * there's no point in retrying it.  Also, ENOENT should provoke no more
     * than a warning.
     */
    /* remove_symlink: */
    linkloc = pstrdup(linkloc_with_version_dir);
    get_parent_directory(linkloc);
    if lstat(linkloc, st.as_mut_ptr()) < 0 {
        let saved_errno: c_int = *errno();

        ereport!(
            if redo {
                LOG
            } else if saved_errno == ENOENT {
                WARNING
            } else {
                ERROR
            },
            errcode_for_file_access(),
            errmsg!("could not stat file \"%s\": %m", linkloc)
        );
    } else if S_ISDIR((*st.as_ptr()).st_mode) != 0 {
        if rmdir(linkloc) < 0 {
            let saved_errno: c_int = *errno();

            ereport!(
                if redo {
                    LOG
                } else if saved_errno == ENOENT {
                    WARNING
                } else {
                    ERROR
                },
                errcode_for_file_access(),
                errmsg!("could not remove directory \"%s\": %m", linkloc)
            );
        }
    } else if S_ISLNK((*st.as_ptr()).st_mode) != 0 {
        if unlink(linkloc) < 0 {
            let saved_errno: c_int = *errno();

            ereport!(
                if redo {
                    LOG
                } else if saved_errno == ENOENT {
                    WARNING
                } else {
                    ERROR
                },
                errcode_for_file_access(),
                errmsg!("could not remove symbolic link \"%s\": %m", linkloc)
            );
        }
    } else {
        /* Refuse to remove anything that's not a directory or symlink */
        ereport!(
            if redo { LOG } else { ERROR },
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("\"%s\" is not a directory or symbolic link", linkloc)
        );
    }

    pfree(linkloc_with_version_dir as *mut c_void);
    pfree(linkloc as *mut c_void);

    true
}

/*
 * Check if a directory is empty.
 *
 * This probably belongs somewhere else, but not sure where...
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn directory_is_empty(path: *const c_char) -> bool {
    let dirdesc: *mut DIR;
    let mut de: *mut dirent;

    dirdesc = AllocateDir(path);

    /* while ((de = ReadDir(dirdesc, path)) != NULL) */
    loop {
        de = ReadDir(dirdesc, path);
        if de.is_null() {
            break;
        }

        if strcmp((&raw const (*de).d_name).cast::<c_char>(), c".".as_ptr()) == 0
            || strcmp((&raw const (*de).d_name).cast::<c_char>(), c"..".as_ptr()) == 0
        {
            continue;
        }
        FreeDir(dirdesc);
        return false;
    }

    FreeDir(dirdesc);
    true
}

/*
 *	remove_tablespace_symlink
 *
 * This function removes symlinks in pg_tblspc.  On Windows, junction points
 * act like directories so we must be able to apply rmdir.  This function
 * works like the symlink removal code in destroy_tablespace_directories,
 * except that failure to remove is always an ERROR.  But if the file doesn't
 * exist at all, that's OK.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn remove_tablespace_symlink(linkloc: *const c_char) {
    pg_func!(remove_tablespace_symlink);

    let mut st = MaybeUninit::<stat>::uninit();

    if lstat(linkloc, st.as_mut_ptr()) < 0 {
        if *errno() == ENOENT {
            return;
        }
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!("could not stat file \"%s\": %m", linkloc)
        );
    }

    if S_ISDIR((*st.as_ptr()).st_mode) != 0 {
        /*
         * This will fail if the directory isn't empty, but not if it's a
         * junction point.
         */
        if rmdir(linkloc) < 0 && *errno() != ENOENT {
            ereport!(
                ERROR,
                errcode_for_file_access(),
                errmsg!("could not remove directory \"%s\": %m", linkloc)
            );
        }
    } else if S_ISLNK((*st.as_ptr()).st_mode) != 0 {
        if unlink(linkloc) < 0 && *errno() != ENOENT {
            ereport!(
                ERROR,
                errcode_for_file_access(),
                errmsg!("could not remove symbolic link \"%s\": %m", linkloc)
            );
        }
    } else {
        /* Refuse to remove anything that's not a directory or symlink */
        ereport!(
            ERROR,
            errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
            errmsg!("\"%s\" is not a directory or symbolic link", linkloc)
        );
    }
}

/*
 * Rename a tablespace
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RenameTableSpace(
    oldname: *const c_char,
    newname: *const c_char,
) -> ObjectAddress {
    pg_func!(RenameTableSpace);

    let tspId: Oid;
    let rel: Relation;
    let mut entry = MaybeUninit::<[ScanKeyData; 1]>::uninit();
    let mut scan: TableScanDesc;
    let mut tup: HeapTuple;
    let newtuple: HeapTuple;
    let newform: Form_pg_tablespace;
    let mut address = MaybeUninit::<ObjectAddress>::uninit();

    /* Search pg_tablespace */
    rel = table_open(TableSpaceRelationId as Oid, RowExclusiveLock);

    ScanKeyInit(
        entry.as_mut_ptr().cast::<ScanKeyData>(),
        Anum_pg_tablespace_spcname as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_NAMEEQ as RegProcedure,
        CStringGetDatum(oldname),
    );
    scan = table_beginscan_catalog(rel, 1, entry.as_mut_ptr().cast::<ScanKeyData>());
    tup = heap_getnext(scan, ForwardScanDirection);
    if !HeapTupleIsValid(tup) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!("tablespace \"%s\" does not exist", oldname)
        );
    }

    newtuple = heap_copytuple(tup);
    newform = GETSTRUCT(newtuple) as Form_pg_tablespace;
    tspId = (*newform).oid;

    table_endscan(scan);

    /* Lock the tablespace before updating its catalog tuple. */
    shdepLockAndCheckObject(TableSpaceRelationId as Oid, tspId);

    /* Must be owner */
    if !object_ownercheck(TableSpaceRelationId as Oid, tspId, GetUserId()) {
        aclcheck_error(ACLCHECK_NO_PRIV, OBJECT_TABLESPACE, oldname);
    }

    /* Validate new name */
    if !allowSystemTableMods && IsReservedName(newname) {
        ereport!(
            ERROR,
            errcode(ERRCODE_RESERVED_NAME),
            errmsg!("unacceptable tablespace name \"%s\"", newname),
            errdetail!("The prefix \"pg_\" is reserved for system tablespaces.")
        );
    }

    /* Report error if name has \n or \r character. */
    if !strpbrk(newname, c"\n\r".as_ptr()).is_null() {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!(
                "tablespace name \"%s\" contains a newline or carriage return character",
                newname
            )
        );
    }

    /*
     * If built with appropriate switch, whine when regression-testing
     * conventions for tablespace names are violated.
     */
    #[cfg(ENFORCE_REGRESSION_TEST_NAME_RESTRICTIONS)]
    if strncmp(newname, c"regress_".as_ptr(), 8) != 0 {
        elog!(
            WARNING,
            "tablespaces created by regression test cases should have names starting with \"regress_\""
        );
    }

    /* Make sure the new name doesn't exist */
    ScanKeyInit(
        entry.as_mut_ptr().cast::<ScanKeyData>(),
        Anum_pg_tablespace_spcname as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_NAMEEQ as RegProcedure,
        CStringGetDatum(newname),
    );
    scan = table_beginscan_catalog(rel, 1, entry.as_mut_ptr().cast::<ScanKeyData>());
    tup = heap_getnext(scan, ForwardScanDirection);
    if HeapTupleIsValid(tup) {
        ereport!(
            ERROR,
            errcode(ERRCODE_DUPLICATE_OBJECT),
            errmsg!("tablespace \"%s\" already exists", newname)
        );
    }

    table_endscan(scan);

    /* OK, update the entry */
    namestrcpy(&raw mut (*newform).spcname, newname);

    CatalogTupleUpdate(rel, &raw mut (*newtuple).t_self, newtuple);

    InvokeObjectPostAlterHook(TableSpaceRelationId as Oid, tspId, 0);

    ObjectAddressSet(address.as_mut_ptr(), TableSpaceRelationId as Oid, tspId);

    table_close(rel, NoLock);

    address.assume_init()
}

/*
 * Alter table space options
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AlterTableSpaceOptions(stmt: *mut AlterTableSpaceOptionsStmt) -> Oid {
    pg_func!(AlterTableSpaceOptions);

    let rel: Relation;
    let mut entry = MaybeUninit::<[ScanKeyData; 1]>::uninit();
    let scandesc: TableScanDesc;
    let mut tup: HeapTuple;
    let tablespaceoid: Oid;
    let datum: Datum;
    let newOptions: Datum;
    /* uninitialized in the C */
    let mut repl_val: [Datum; Natts_pg_tablespace as usize] = [0; Natts_pg_tablespace as usize];
    let mut isnull: bool = false;
    /* uninitialized in the C */
    let mut repl_null: [bool; Natts_pg_tablespace as usize] = [false; Natts_pg_tablespace as usize];
    /* uninitialized in the C */
    let mut repl_repl: [bool; Natts_pg_tablespace as usize] = [false; Natts_pg_tablespace as usize];
    let newtuple: HeapTuple;

    /* Search pg_tablespace */
    rel = table_open(TableSpaceRelationId as Oid, RowExclusiveLock);

    ScanKeyInit(
        entry.as_mut_ptr().cast::<ScanKeyData>(),
        Anum_pg_tablespace_spcname as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_NAMEEQ as RegProcedure,
        CStringGetDatum((*stmt).tablespacename),
    );
    scandesc = table_beginscan_catalog(rel, 1, entry.as_mut_ptr().cast::<ScanKeyData>());
    tup = heap_getnext(scandesc, ForwardScanDirection);
    if !HeapTupleIsValid(tup) {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!("tablespace \"%s\" does not exist", (*stmt).tablespacename)
        );
    }

    tup = heap_copytuple(tup);
    tablespaceoid = (*(GETSTRUCT(tup) as Form_pg_tablespace)).oid;
    table_endscan(scandesc);

    /* Lock the tablespace before updating its catalog tuple. */
    shdepLockAndCheckObject(TableSpaceRelationId as Oid, tablespaceoid);

    /* Must be owner of the existing object */
    if !object_ownercheck(TableSpaceRelationId as Oid, tablespaceoid, GetUserId()) {
        aclcheck_error(
            ACLCHECK_NOT_OWNER,
            OBJECT_TABLESPACE,
            (*stmt).tablespacename,
        );
    }

    /* Generate new proposed spcoptions (text array) */
    datum = heap_getattr(
        tup,
        Anum_pg_tablespace_spcoptions as c_int,
        RelationGetDescr(rel),
        &raw mut isnull,
    );
    newOptions = transformRelOptions(
        if isnull { 0 as Datum } else { datum },
        (*stmt).options,
        null_mut(),
        null_mut(),
        false,
        (*stmt).isReset,
    );
    let _ = tablespace_reloptions(newOptions, true);

    /* Build new tuple. */
    memset(
        repl_null.as_mut_ptr().cast::<c_void>(),
        false as c_int,
        size_of::<[bool; Natts_pg_tablespace as usize]>(),
    );
    memset(
        repl_repl.as_mut_ptr().cast::<c_void>(),
        false as c_int,
        size_of::<[bool; Natts_pg_tablespace as usize]>(),
    );
    if newOptions != 0 as Datum {
        repl_val[(Anum_pg_tablespace_spcoptions - 1) as usize] = newOptions;
    } else {
        repl_null[(Anum_pg_tablespace_spcoptions - 1) as usize] = true;
    }
    repl_repl[(Anum_pg_tablespace_spcoptions - 1) as usize] = true;
    newtuple = heap_modify_tuple(
        tup,
        RelationGetDescr(rel),
        repl_val.as_ptr(),
        repl_null.as_ptr(),
        repl_repl.as_ptr(),
    );

    /* Update system catalog. */
    CatalogTupleUpdate(rel, &raw mut (*newtuple).t_self, newtuple);

    InvokeObjectPostAlterHook(TableSpaceRelationId as Oid, tablespaceoid, 0);

    heap_freetuple(newtuple);
    heap_freetuple(tup);

    table_close(rel, NoLock);

    tablespaceoid
}

/*
 * Routines for handling the GUC variable 'default_tablespace'.
 */

/* check_hook: validate new default_tablespace */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn check_default_tablespace(
    newval: *mut *mut c_char,
    extra: *mut *mut c_void,
    source: GucSource,
) -> bool {
    pg_func!(check_default_tablespace);
    let _ = extra;

    /*
     * If we aren't inside a transaction, or connected to a database, we
     * cannot do the catalog accesses necessary to verify the name.  Must
     * accept the value on faith.
     */
    if IsTransactionState() && MyDatabaseId != InvalidOid {
        if **newval != 0 && !OidIsValid(get_tablespace_oid(*newval, true)) {
            /*
             * When source == PGC_S_TEST, don't throw a hard error for a
             * nonexistent tablespace, only a NOTICE.  See comments in guc.h.
             */
            if source == PGC_S_TEST {
                ereport!(
                    NOTICE,
                    errcode(ERRCODE_UNDEFINED_OBJECT),
                    errmsg!("tablespace \"%s\" does not exist", *newval)
                );
            } else {
                GUC_check_errdetail!("Tablespace \"%s\" does not exist.", *newval);
                return false;
            }
        }
    }

    true
}

/*
 * GetDefaultTablespace -- get the OID of the current default tablespace
 *
 * Temporary objects have different default tablespaces, hence the
 * relpersistence parameter must be specified.  Also, for partitioned tables,
 * we disallow specifying the database default, so that needs to be specified
 * too.
 *
 * May return InvalidOid to indicate "use the database's default tablespace".
 *
 * Note that caller is expected to check appropriate permissions for any
 * result other than InvalidOid.
 *
 * This exists to hide (and possibly optimize the use of) the
 * default_tablespace GUC variable.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetDefaultTablespace(relpersistence: c_char, partitioned: bool) -> Oid {
    pg_func!(GetDefaultTablespace);

    let mut result: Oid;

    /* The temp-table case is handled elsewhere */
    if relpersistence == RELPERSISTENCE_TEMP as c_char {
        PrepareTempTablespaces();
        return GetNextTempTableSpace();
    }

    /* Fast path for default_tablespace == "" */
    if default_tablespace.is_null() || *default_tablespace == 0 {
        return InvalidOid;
    }

    /*
     * It is tempting to cache this lookup for more speed, but then we would
     * fail to detect the case where the tablespace was dropped since the GUC
     * variable was set.  Note also that we don't complain if the value fails
     * to refer to an existing tablespace; we just silently return InvalidOid,
     * causing the new object to be created in the database's tablespace.
     */
    result = get_tablespace_oid(default_tablespace, true);

    /*
     * Allow explicit specification of database's default tablespace in
     * default_tablespace without triggering permissions checks.  Don't allow
     * specifying that when creating a partitioned table, however, since the
     * result is confusing.
     */
    if result == MyDatabaseTableSpace {
        if partitioned {
            ereport!(
                ERROR,
                errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
                errmsg!("cannot specify default tablespace for partitioned relations")
            );
        }
        result = InvalidOid;
    }
    result
}

/*
 * Routines for handling the GUC variable 'temp_tablespaces'.
 */

#[repr(C)]
struct temp_tablespaces_extra {
    /* Array of OIDs to be passed to SetTempTablespaces() */
    numSpcs: c_int,
    tblSpcs: [Oid; 0], /* FLEXIBLE_ARRAY_MEMBER */
}

/* Layout as the C compiler gives it (checked with a C program) */
const _: () = assert!(size_of::<temp_tablespaces_extra>() == 4);
const _: () = assert!(offset_of!(temp_tablespaces_extra, numSpcs) == 0);
const _: () = assert!(offset_of!(temp_tablespaces_extra, tblSpcs) == 4);

/* check_hook: validate new temp_tablespaces */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn check_temp_tablespaces(
    newval: *mut *mut c_char,
    extra: *mut *mut c_void,
    source: GucSource,
) -> bool {
    pg_func!(check_temp_tablespaces);

    let rawname: *mut c_char;
    let mut namelist: *mut List = NIL;

    /* Need a modifiable copy of string */
    rawname = pstrdup(*newval);

    /* Parse string into list of identifiers */
    if !SplitIdentifierString(rawname, b',' as c_char, &raw mut namelist) {
        /* syntax error in name list */
        GUC_check_errdetail!("List syntax is invalid.");
        pfree(rawname as *mut c_void);
        list_free(namelist);
        return false;
    }

    /*
     * If we aren't inside a transaction, or connected to a database, we
     * cannot do the catalog accesses necessary to verify the name.  Must
     * accept the value on faith. Fortunately, there's then also no need to
     * pass the data to fd.c.
     */
    if IsTransactionState() && MyDatabaseId != InvalidOid {
        let myextra: *mut temp_tablespaces_extra;
        let tblSpcs: *mut Oid;
        let mut numSpcs: c_int;
        let mut l: *mut ListCell;

        /* temporary workspace until we are done verifying the list */
        /* int * size_t is computed in size_t */
        tblSpcs =
            palloc((list_length(namelist) as usize).wrapping_mul(size_of::<Oid>())) as *mut Oid;
        numSpcs = 0;
        foreach!(l, namelist, {
            let curname: *mut c_char = *lfirst(l) as *mut c_char;
            let curoid: Oid;
            let aclresult: AclResult;

            /* Allow an empty string (signifying database default) */
            if *curname == 0 {
                /* InvalidOid signifies database's default tablespace */
                *tblSpcs.offset(numSpcs as isize) = InvalidOid;
                numSpcs += 1;
                continue;
            }

            /*
             * In an interactive SET command, we ereport for bad info.  When
             * source == PGC_S_TEST, don't throw a hard error for a
             * nonexistent tablespace, only a NOTICE.  See comments in guc.h.
             */
            curoid = get_tablespace_oid(curname, source <= PGC_S_TEST);
            if curoid == InvalidOid {
                if source == PGC_S_TEST {
                    ereport!(
                        NOTICE,
                        errcode(ERRCODE_UNDEFINED_OBJECT),
                        errmsg!("tablespace \"%s\" does not exist", curname)
                    );
                }
                continue;
            }

            /*
             * Allow explicit specification of database's default tablespace
             * in temp_tablespaces without triggering permissions checks.
             */
            if curoid == MyDatabaseTableSpace {
                /* InvalidOid signifies database's default tablespace */
                *tblSpcs.offset(numSpcs as isize) = InvalidOid;
                numSpcs += 1;
                continue;
            }

            /* Check permissions, similarly complaining only if interactive */
            aclresult = object_aclcheck(
                TableSpaceRelationId as Oid,
                curoid,
                GetUserId(),
                ACL_CREATE as AclMode,
            );
            if aclresult != ACLCHECK_OK {
                if source >= PGC_S_INTERACTIVE {
                    aclcheck_error(aclresult, OBJECT_TABLESPACE, curname);
                }
                continue;
            }

            *tblSpcs.offset(numSpcs as isize) = curoid;
            numSpcs += 1;
        });

        /* Now prepare an "extra" struct for assign_temp_tablespaces */
        /* offsetof() + int * size_t is computed in size_t */
        myextra = guc_malloc(
            LOG,
            offset_of!(temp_tablespaces_extra, tblSpcs)
                .wrapping_add((numSpcs as usize).wrapping_mul(size_of::<Oid>())),
        ) as *mut temp_tablespaces_extra;
        if myextra.is_null() {
            return false;
        }
        (*myextra).numSpcs = numSpcs;
        memcpy(
            (&raw mut (*myextra).tblSpcs).cast::<c_void>(),
            tblSpcs as *const c_void,
            (numSpcs as usize).wrapping_mul(size_of::<Oid>()),
        );
        *extra = myextra as *mut c_void;

        pfree(tblSpcs as *mut c_void);
    }

    pfree(rawname as *mut c_void);
    list_free(namelist);

    true
}

/* assign_hook: do extra actions as needed */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn assign_temp_tablespaces(newval: *const c_char, extra: *mut c_void) {
    let myextra: *mut temp_tablespaces_extra = extra as *mut temp_tablespaces_extra;
    let _ = newval;

    /*
     * If check_temp_tablespaces was executed inside a transaction, then pass
     * the list it made to fd.c.  Otherwise, clear fd.c's list; we must be
     * still outside a transaction, or else restoring during transaction exit,
     * and in either case we can just let the next PrepareTempTablespaces call
     * make things sane.
     */
    if !myextra.is_null() {
        SetTempTablespaces(
            (&raw mut (*myextra).tblSpcs).cast::<Oid>(),
            (*myextra).numSpcs,
        );
    } else {
        SetTempTablespaces(null_mut(), 0);
    }
}

/*
 * PrepareTempTablespaces -- prepare to use temp tablespaces
 *
 * If we have not already done so in the current transaction, parse the
 * temp_tablespaces GUC variable and tell fd.c which tablespace(s) to use
 * for temp files.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn PrepareTempTablespaces() {
    let rawname: *mut c_char;
    let mut namelist: *mut List = NIL;
    let tblSpcs: *mut Oid;
    let mut numSpcs: c_int;
    let mut l: *mut ListCell;

    /* No work if already done in current transaction */
    if TempTablespacesAreSet() {
        return;
    }

    /*
     * Can't do catalog access unless within a transaction.  This is just a
     * safety check in case this function is called by low-level code that
     * could conceivably execute outside a transaction.  Note that in such a
     * scenario, fd.c will fall back to using the current database's default
     * tablespace, which should always be OK.
     */
    if !IsTransactionState() {
        return;
    }

    /* Need a modifiable copy of string */
    rawname = pstrdup(temp_tablespaces);

    /* Parse string into list of identifiers */
    if !SplitIdentifierString(rawname, b',' as c_char, &raw mut namelist) {
        /* syntax error in name list */
        SetTempTablespaces(null_mut(), 0);
        pfree(rawname as *mut c_void);
        list_free(namelist);
        return;
    }

    /* Store tablespace OIDs in an array in TopTransactionContext */
    /* int * size_t is computed in size_t */
    tblSpcs = MemoryContextAlloc(
        TopTransactionContext,
        (list_length(namelist) as usize).wrapping_mul(size_of::<Oid>()),
    ) as *mut Oid;
    numSpcs = 0;
    foreach!(l, namelist, {
        let curname: *mut c_char = *lfirst(l) as *mut c_char;
        let curoid: Oid;
        let aclresult: AclResult;

        /* Allow an empty string (signifying database default) */
        if *curname == 0 {
            /* InvalidOid signifies database's default tablespace */
            *tblSpcs.offset(numSpcs as isize) = InvalidOid;
            numSpcs += 1;
            continue;
        }

        /* Else verify that name is a valid tablespace name */
        curoid = get_tablespace_oid(curname, true);
        if curoid == InvalidOid {
            /* Skip any bad list elements */
            continue;
        }

        /*
         * Allow explicit specification of database's default tablespace in
         * temp_tablespaces without triggering permissions checks.
         */
        if curoid == MyDatabaseTableSpace {
            /* InvalidOid signifies database's default tablespace */
            *tblSpcs.offset(numSpcs as isize) = InvalidOid;
            numSpcs += 1;
            continue;
        }

        /* Check permissions similarly */
        aclresult = object_aclcheck(
            TableSpaceRelationId as Oid,
            curoid,
            GetUserId(),
            ACL_CREATE as AclMode,
        );
        if aclresult != ACLCHECK_OK {
            continue;
        }

        *tblSpcs.offset(numSpcs as isize) = curoid;
        numSpcs += 1;
    });

    SetTempTablespaces(tblSpcs, numSpcs);

    pfree(rawname as *mut c_void);
    list_free(namelist);
}

/*
 * get_tablespace_oid - given a tablespace name, look up the OID
 *
 * If missing_ok is false, throw an error if tablespace name not found.  If
 * true, just return InvalidOid.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_tablespace_oid(
    tablespacename: *const c_char,
    missing_ok: bool,
) -> Oid {
    pg_func!(get_tablespace_oid);

    let result: Oid;
    let rel: Relation;
    let scandesc: TableScanDesc;
    let tuple: HeapTuple;
    let mut entry = MaybeUninit::<[ScanKeyData; 1]>::uninit();

    /*
     * Search pg_tablespace.  We use a heapscan here even though there is an
     * index on name, on the theory that pg_tablespace will usually have just
     * a few entries and so an indexed lookup is a waste of effort.
     */
    rel = table_open(TableSpaceRelationId as Oid, AccessShareLock);

    ScanKeyInit(
        entry.as_mut_ptr().cast::<ScanKeyData>(),
        Anum_pg_tablespace_spcname as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_NAMEEQ as RegProcedure,
        CStringGetDatum(tablespacename),
    );
    scandesc = table_beginscan_catalog(rel, 1, entry.as_mut_ptr().cast::<ScanKeyData>());
    tuple = heap_getnext(scandesc, ForwardScanDirection);

    /* We assume that there can be at most one matching tuple */
    if HeapTupleIsValid(tuple) {
        result = (*(GETSTRUCT(tuple) as Form_pg_tablespace)).oid;
    } else {
        result = InvalidOid;
    }

    table_endscan(scandesc);
    table_close(rel, AccessShareLock);

    if !OidIsValid(result) && !missing_ok {
        ereport!(
            ERROR,
            errcode(ERRCODE_UNDEFINED_OBJECT),
            errmsg!("tablespace \"%s\" does not exist", tablespacename)
        );
    }

    result
}

/*
 * get_tablespace_name - given a tablespace OID, look up the name
 *
 * Returns a palloc'd string, or NULL if no such tablespace.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn get_tablespace_name(spc_oid: Oid) -> *mut c_char {
    let result: *mut c_char;
    let rel: Relation;
    let scandesc: TableScanDesc;
    let tuple: HeapTuple;
    let mut entry = MaybeUninit::<[ScanKeyData; 1]>::uninit();

    /*
     * Search pg_tablespace.  We use a heapscan here even though there is an
     * index on oid, on the theory that pg_tablespace will usually have just a
     * few entries and so an indexed lookup is a waste of effort.
     */
    rel = table_open(TableSpaceRelationId as Oid, AccessShareLock);

    ScanKeyInit(
        entry.as_mut_ptr().cast::<ScanKeyData>(),
        Anum_pg_tablespace_oid as AttrNumber,
        BTEqualStrategyNumber as StrategyNumber,
        F_OIDEQ as RegProcedure,
        ObjectIdGetDatum(spc_oid),
    );
    scandesc = table_beginscan_catalog(rel, 1, entry.as_mut_ptr().cast::<ScanKeyData>());
    tuple = heap_getnext(scandesc, ForwardScanDirection);

    /* We assume that there can be at most one matching tuple */
    if HeapTupleIsValid(tuple) {
        result = pstrdup(NameStr(
            &raw const (*(GETSTRUCT(tuple) as Form_pg_tablespace)).spcname,
        ));
    } else {
        result = null_mut();
    }

    table_endscan(scandesc);
    table_close(rel, AccessShareLock);

    result
}

/*
 * TABLESPACE resource manager's routines
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn tblspc_redo(record: *mut XLogReaderState) {
    pg_func!(tblspc_redo);
    /* uint8 & ~int is computed in int, then assigned back to uint8 */
    let info: uint8 = (XLogRecGetInfo(record) as c_int & !XLR_INFO_MASK) as uint8;

    /* Backup blocks are not used in tblspc records */
    Assert!(!XLogRecHasAnyBlockRefs(record));

    if info as c_int == XLOG_TBLSPC_CREATE {
        let xlrec: *mut xl_tblspc_create_rec = XLogRecGetData(record) as *mut xl_tblspc_create_rec;
        let location: *mut c_char = (&raw mut (*xlrec).ts_path).cast::<c_char>();

        create_tablespace_directories(location, (*xlrec).ts_id);
    } else if info as c_int == XLOG_TBLSPC_DROP {
        let xlrec: *mut xl_tblspc_drop_rec = XLogRecGetData(record) as *mut xl_tblspc_drop_rec;

        /* Close all smgr fds in all backends. */
        WaitForProcSignalBarrier(EmitProcSignalBarrier(PROCSIGNAL_BARRIER_SMGRRELEASE));

        /*
         * If we issued a WAL record for a drop tablespace it implies that
         * there were no files in it at all when the DROP was done. That means
         * that no permanent objects can exist in it at this point.
         *
         * It is possible for standby users to be using this tablespace as a
         * location for their temporary files, so if we fail to remove all
         * files then do conflict processing and try again, if currently
         * enabled.
         *
         * Other possible reasons for failure include bollixed file
         * permissions on a standby server when they were okay on the primary,
         * etc etc. There's not much we can do about that, so just remove what
         * we can and press on.
         */
        if !destroy_tablespace_directories((*xlrec).ts_id, true) {
            ResolveRecoveryConflictWithTablespace((*xlrec).ts_id);

            /*
             * If we did recovery processing then hopefully the backends who
             * wrote temp files should have cleaned up and exited by now.  So
             * retry before complaining.  If we fail again, this is just a LOG
             * condition, because it's not worth throwing an ERROR for (as
             * that would crash the database and require manual intervention
             * before we could get past this WAL record on restart).
             */
            if !destroy_tablespace_directories((*xlrec).ts_id, true) {
                ereport!(
                    LOG,
                    errcode(ERRCODE_OBJECT_NOT_IN_PREREQUISITE_STATE),
                    errmsg!(
                        "directories for tablespace %u could not be removed",
                        (*xlrec).ts_id
                    ),
                    errhint!("You can remove the directories manually if necessary.")
                );
            }
        }
    } else {
        /* info, a uint8, is promoted to int and passed to %u */
        elog!(PANIC, "tblspc_redo: unknown op code %u", info as c_uint);
    }
}
