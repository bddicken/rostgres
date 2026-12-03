/*-------------------------------------------------------------------------
 *
 * reinit.rs
 *	  Reinitialization of unlogged relations
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/storage/file/reinit.rs
 *
 * Ported from reinit.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uint, c_ulong, c_void};
use core::mem::{MaybeUninit, offset_of, size_of, size_of_val};

use pg_sys::libc::{ENOENT, errno, strcmp, strlen, strspn, strtoul};
use pg_sys::*;

pg_check_decl!(ResetUnloggedRelations(_));
pg_check_decl!(parse_filename_for_nontemp_relation(_, _, _, _));

#[repr(C)]
struct unlogged_relation_entry {
    relnumber: RelFileNumber, /* hash key */
}

/* sizeof and offsetof as the C compiler gives them (oracle headers) */
const _: () = {
    assert!(size_of::<unlogged_relation_entry>() == 4);
    assert!(offset_of!(unlogged_relation_entry, relnumber) == 0);
};

/*
 * Reset unlogged relations from before the last restart.
 *
 * If op includes UNLOGGED_RELATION_CLEANUP, we remove all forks of any
 * relation with an "init" fork, except for the "init" fork itself.
 *
 * If op includes UNLOGGED_RELATION_INIT, we copy the "init" fork to the main
 * fork.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ResetUnloggedRelations(op: c_int) {
    pg_func!(ResetUnloggedRelations);

    /* MAXPGPATH + sizeof(PG_TBLSPC_DIR) + sizeof(TABLESPACE_VERSION_DIRECTORY) */
    const TEMP_PATH_SIZE: usize = MAXPGPATH as usize
        + PG_TBLSPC_DIR.to_bytes_with_nul().len()
        + TABLESPACE_VERSION_DIRECTORY.to_bytes_with_nul().len();
    let mut temp_path: [c_char; TEMP_PATH_SIZE] = [0; TEMP_PATH_SIZE];
    let spc_dir: *mut DIR;
    let mut spc_de: *mut dirent;
    let tmpctx: MemoryContext;
    let oldctx: MemoryContext;

    /* Log it. */
    elog!(
        DEBUG1,
        "resetting unlogged relations: cleanup %d init %d",
        ((op & UNLOGGED_RELATION_CLEANUP) != 0) as c_int,
        ((op & UNLOGGED_RELATION_INIT) != 0) as c_int
    );

    /*
     * Just to be sure we don't leak any memory, let's create a temporary
     * memory context for this operation.
     */
    tmpctx = AllocSetContextCreate(
        CurrentMemoryContext,
        c"ResetUnloggedRelations",
        /* ALLOCSET_DEFAULT_SIZES */
        ALLOCSET_DEFAULT_MINSIZE as Size,
        ALLOCSET_DEFAULT_INITSIZE as Size,
        ALLOCSET_DEFAULT_MAXSIZE as Size,
    );
    oldctx = MemoryContextSwitchTo(tmpctx);

    /* Prepare to report progress resetting unlogged relations. */
    begin_startup_progress_phase();

    /*
     * First process unlogged files in pg_default ($PGDATA/base)
     */
    ResetUnloggedRelationsInTablespaceDir(c"base".as_ptr(), op);

    /*
     * Cycle through directories for all non-default tablespaces.
     */
    spc_dir = AllocateDir(PG_TBLSPC_DIR.as_ptr());

    loop {
        spc_de = ReadDir(spc_dir, PG_TBLSPC_DIR.as_ptr());
        if spc_de.is_null() {
            break;
        }

        if strcmp((*spc_de).d_name.as_ptr(), c".".as_ptr()) == 0
            || strcmp((*spc_de).d_name.as_ptr(), c"..".as_ptr()) == 0
        {
            continue;
        }

        snprintf!(
            temp_path.as_mut_ptr(),
            size_of_val(&temp_path),
            "%s/%s/%s",
            PG_TBLSPC_DIR.as_ptr(),
            (*spc_de).d_name.as_ptr(),
            TABLESPACE_VERSION_DIRECTORY.as_ptr()
        );
        ResetUnloggedRelationsInTablespaceDir(temp_path.as_ptr(), op);
    }

    FreeDir(spc_dir);

    /*
     * Restore memory context.
     */
    MemoryContextSwitchTo(oldctx);
    MemoryContextDelete(tmpctx);
}

/*
 * Process one tablespace directory for ResetUnloggedRelations
 */
unsafe fn ResetUnloggedRelationsInTablespaceDir(tsdirname: *const c_char, op: c_int) {
    pg_func!(ResetUnloggedRelationsInTablespaceDir);

    let ts_dir: *mut DIR;
    let mut de: *mut dirent;
    let mut dbspace_path: [c_char; (MAXPGPATH * 2) as usize] = [0; (MAXPGPATH * 2) as usize];

    ts_dir = AllocateDir(tsdirname);

    /*
     * If we get ENOENT on a tablespace directory, log it and return.  This
     * can happen if a previous DROP TABLESPACE crashed between removing the
     * tablespace directory and removing the symlink in pg_tblspc.  We don't
     * really want to prevent database startup in that scenario, so let it
     * pass instead.  Any other type of error will be reported by ReadDir
     * (causing a startup failure).
     */
    if ts_dir.is_null() && *errno() == ENOENT {
        ereport!(
            LOG,
            errcode_for_file_access(),
            errmsg!("could not open directory \"%s\": %m", tsdirname)
        );
        return;
    }

    loop {
        de = ReadDir(ts_dir, tsdirname);
        if de.is_null() {
            break;
        }

        /*
         * We're only interested in the per-database directories, which have
         * numeric names.  Note that this code will also (properly) ignore "."
         * and "..".
         */
        if strspn((*de).d_name.as_ptr(), c"0123456789".as_ptr()) != strlen((*de).d_name.as_ptr()) {
            continue;
        }

        snprintf!(
            dbspace_path.as_mut_ptr(),
            size_of_val(&dbspace_path),
            "%s/%s",
            tsdirname,
            (*de).d_name.as_ptr()
        );

        if (op & UNLOGGED_RELATION_INIT) != 0 {
            ereport_startup_progress!(
                "resetting unlogged relations (init), elapsed time: %ld.%02d s, current path: %s",
                dbspace_path.as_ptr()
            );
        } else if (op & UNLOGGED_RELATION_CLEANUP) != 0 {
            ereport_startup_progress!(
                "resetting unlogged relations (cleanup), elapsed time: %ld.%02d s, current path: %s",
                dbspace_path.as_ptr()
            );
        }

        ResetUnloggedRelationsInDbspaceDir(dbspace_path.as_ptr(), op);
    }

    FreeDir(ts_dir);
}

/*
 * Process one per-dbspace directory for ResetUnloggedRelations
 */
unsafe fn ResetUnloggedRelationsInDbspaceDir(dbspacedirname: *const c_char, op: c_int) {
    pg_func!(ResetUnloggedRelationsInDbspaceDir);

    let mut dbspace_dir: *mut DIR;
    let mut de: *mut dirent;
    let mut rm_path: [c_char; (MAXPGPATH * 2) as usize] = [0; (MAXPGPATH * 2) as usize];

    /* Caller must specify at least one operation. */
    Assert!((op & (UNLOGGED_RELATION_CLEANUP | UNLOGGED_RELATION_INIT)) != 0);

    /*
     * Cleanup is a two-pass operation.  First, we go through and identify all
     * the files with init forks.  Then, we go through again and nuke
     * everything with the same OID except the init fork.
     */
    if (op & UNLOGGED_RELATION_CLEANUP) != 0 {
        let hash: *mut HTAB;
        /* uninitialized in the C */
        let mut ctl: HASHCTL = MaybeUninit::zeroed().assume_init();

        /*
         * It's possible that someone could create a ton of unlogged relations
         * in the same database & tablespace, so we'd better use a hash table
         * rather than an array or linked list to keep track of which files
         * need to be reset.  Otherwise, this cleanup operation would be
         * O(n^2).
         */
        ctl.keysize = size_of::<Oid>();
        ctl.entrysize = size_of::<unlogged_relation_entry>();
        ctl.hcxt = CurrentMemoryContext;
        hash = hash_create(
            c"unlogged relation OIDs".as_ptr(),
            32,
            &raw const ctl,
            HASH_ELEM | HASH_BLOBS | HASH_CONTEXT,
        );

        /* Scan the directory. */
        dbspace_dir = AllocateDir(dbspacedirname);
        loop {
            de = ReadDir(dbspace_dir, dbspacedirname);
            if de.is_null() {
                break;
            }

            let mut forkNum: ForkNumber = 0;
            let mut segno: c_uint = 0;
            let mut ent = MaybeUninit::<unlogged_relation_entry>::uninit();

            /* Skip anything that doesn't look like a relation data file. */
            if !parse_filename_for_nontemp_relation(
                (*de).d_name.as_ptr(),
                &raw mut (*ent.as_mut_ptr()).relnumber,
                &raw mut forkNum,
                &raw mut segno,
            ) {
                continue;
            }

            /* Also skip it unless this is the init fork. */
            if forkNum != INIT_FORKNUM {
                continue;
            }

            /*
             * Put the RelFileNumber into the hash table, if it isn't already.
             */
            let _ = hash_search(
                hash,
                ent.as_ptr() as *const c_void,
                HASH_ENTER,
                core::ptr::null_mut(),
            );
        }

        /* Done with the first pass. */
        FreeDir(dbspace_dir);

        /*
         * If we didn't find any init forks, there's no point in continuing;
         * we can bail out now.
         */
        if hash_get_num_entries(hash) == 0 {
            hash_destroy(hash);
            return;
        }

        /*
         * Now, make a second pass and remove anything that matches.
         */
        dbspace_dir = AllocateDir(dbspacedirname);
        loop {
            de = ReadDir(dbspace_dir, dbspacedirname);
            if de.is_null() {
                break;
            }

            let mut forkNum: ForkNumber = 0;
            let mut segno: c_uint = 0;
            let mut ent = MaybeUninit::<unlogged_relation_entry>::uninit();

            /* Skip anything that doesn't look like a relation data file. */
            if !parse_filename_for_nontemp_relation(
                (*de).d_name.as_ptr(),
                &raw mut (*ent.as_mut_ptr()).relnumber,
                &raw mut forkNum,
                &raw mut segno,
            ) {
                continue;
            }

            /* We never remove the init fork. */
            if forkNum == INIT_FORKNUM {
                continue;
            }

            /*
             * See whether the OID portion of the name shows up in the hash
             * table.  If so, nuke it!
             */
            if !hash_search(
                hash,
                ent.as_ptr() as *const c_void,
                HASH_FIND,
                core::ptr::null_mut(),
            )
            .is_null()
            {
                snprintf!(
                    rm_path.as_mut_ptr(),
                    size_of_val(&rm_path),
                    "%s/%s",
                    dbspacedirname,
                    (*de).d_name.as_ptr()
                );
                if unlink(rm_path.as_ptr()) < 0 {
                    ereport!(
                        ERROR,
                        errcode_for_file_access(),
                        errmsg!("could not remove file \"%s\": %m", rm_path.as_ptr())
                    );
                } else {
                    elog!(DEBUG2, "unlinked file \"%s\"", rm_path.as_ptr());
                }
            }
        }

        /* Cleanup is complete. */
        FreeDir(dbspace_dir);
        hash_destroy(hash);
    }

    /*
     * Initialization happens after cleanup is complete: we copy each init
     * fork file to the corresponding main fork file.  Note that if we are
     * asked to do both cleanup and init, we may never get here: if the
     * cleanup code determines that there are no init forks in this dbspace,
     * it will return before we get to this point.
     */
    if (op & UNLOGGED_RELATION_INIT) != 0 {
        /* Scan the directory. */
        dbspace_dir = AllocateDir(dbspacedirname);
        loop {
            de = ReadDir(dbspace_dir, dbspacedirname);
            if de.is_null() {
                break;
            }

            let mut forkNum: ForkNumber = 0;
            let mut relNumber: RelFileNumber = 0;
            let mut segno: c_uint = 0;
            let mut srcpath: [c_char; (MAXPGPATH * 2) as usize] = [0; (MAXPGPATH * 2) as usize];
            let mut dstpath: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];

            /* Skip anything that doesn't look like a relation data file. */
            if !parse_filename_for_nontemp_relation(
                (*de).d_name.as_ptr(),
                &raw mut relNumber,
                &raw mut forkNum,
                &raw mut segno,
            ) {
                continue;
            }

            /* Also skip it unless this is the init fork. */
            if forkNum != INIT_FORKNUM {
                continue;
            }

            /* Construct source pathname. */
            snprintf!(
                srcpath.as_mut_ptr(),
                size_of_val(&srcpath),
                "%s/%s",
                dbspacedirname,
                (*de).d_name.as_ptr()
            );

            /* Construct destination pathname. */
            if segno == 0 {
                snprintf!(
                    dstpath.as_mut_ptr(),
                    size_of_val(&dstpath),
                    "%s/%u",
                    dbspacedirname,
                    relNumber
                );
            } else {
                snprintf!(
                    dstpath.as_mut_ptr(),
                    size_of_val(&dstpath),
                    "%s/%u.%u",
                    dbspacedirname,
                    relNumber,
                    segno
                );
            }

            /* OK, we're ready to perform the actual copy. */
            elog!(
                DEBUG2,
                "copying %s to %s",
                srcpath.as_ptr(),
                dstpath.as_ptr()
            );
            copy_file(srcpath.as_ptr(), dstpath.as_ptr());
        }

        FreeDir(dbspace_dir);

        /*
         * copy_file() above has already called pg_flush_data() on the files
         * it created. Now we need to fsync those files, because a checkpoint
         * won't do it for us while we're in recovery. We do this in a
         * separate pass to allow the kernel to perform all the flushes
         * (especially the metadata ones) at once.
         */
        dbspace_dir = AllocateDir(dbspacedirname);
        loop {
            de = ReadDir(dbspace_dir, dbspacedirname);
            if de.is_null() {
                break;
            }

            let mut relNumber: RelFileNumber = 0;
            let mut forkNum: ForkNumber = 0;
            let mut segno: c_uint = 0;
            let mut mainpath: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];

            /* Skip anything that doesn't look like a relation data file. */
            if !parse_filename_for_nontemp_relation(
                (*de).d_name.as_ptr(),
                &raw mut relNumber,
                &raw mut forkNum,
                &raw mut segno,
            ) {
                continue;
            }

            /* Also skip it unless this is the init fork. */
            if forkNum != INIT_FORKNUM {
                continue;
            }

            /* Construct main fork pathname. */
            if segno == 0 {
                snprintf!(
                    mainpath.as_mut_ptr(),
                    size_of_val(&mainpath),
                    "%s/%u",
                    dbspacedirname,
                    relNumber
                );
            } else {
                snprintf!(
                    mainpath.as_mut_ptr(),
                    size_of_val(&mainpath),
                    "%s/%u.%u",
                    dbspacedirname,
                    relNumber,
                    segno
                );
            }

            fsync_fname(mainpath.as_ptr(), false);
        }

        FreeDir(dbspace_dir);

        /*
         * Lastly, fsync the database directory itself, ensuring the
         * filesystem remembers the file creations and deletions we've done.
         * We don't bother with this during a call that does only
         * UNLOGGED_RELATION_CLEANUP, because if recovery crashes before we
         * get to doing UNLOGGED_RELATION_INIT, we'll redo the cleanup step
         * too at the next startup attempt.
         */
        fsync_fname(dbspacedirname, true);
    }
}

/*
 * Basic parsing of putative relation filenames.
 *
 * This function returns true if the file appears to be in the correct format
 * for a non-temporary relation and false otherwise.
 *
 * If it returns true, it sets *relnumber, *fork, and *segno to the values
 * extracted from the filename. If it returns false, these values are set to
 * InvalidRelFileNumber, InvalidForkNumber, and 0, respectively.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn parse_filename_for_nontemp_relation(
    name: *const c_char,
    relnumber: *mut RelFileNumber,
    fork: *mut ForkNumber,
    segno: *mut c_uint,
) -> bool {
    let mut name = name;
    let n: c_ulong;
    let s: c_ulong;
    let mut f: ForkNumber = 0;
    let mut endp: *mut c_char = core::ptr::null_mut();

    *relnumber = InvalidRelFileNumber;
    *fork = InvalidForkNumber;
    *segno = 0;

    /*
     * Relation filenames should begin with a digit that is not a zero. By
     * rejecting cases involving leading zeroes, the caller can assume that
     * there's only one possible string of characters that could have produced
     * any given value for *relnumber.
     *
     * (To be clear, we don't expect files with names like 0017.3 to exist at
     * all -- but if 0017.3 does exist, it's a non-relation file, not part of
     * the main fork for relfilenode 17.)
     */
    if *name < b'1' as c_char || *name > b'9' as c_char {
        return false;
    }

    /*
     * Parse the leading digit string. If the value is out of range, we
     * conclude that this isn't a relation file at all.
     */
    *errno() = 0;
    n = strtoul(name, &raw mut endp, 10);
    if *errno() != 0
        || core::ptr::eq(name, endp)
        || n == 0 /* n <= 0, unsigned long */
        || n > PG_UINT32_MAX as c_ulong
    {
        return false;
    }
    name = endp;

    /* Check for a fork name. */
    if *name != b'_' as c_char {
        f = MAIN_FORKNUM;
    } else {
        let forkchar: c_int;

        forkchar = forkname_chars(name.add(1), &raw mut f);
        if forkchar <= 0 {
            return false;
        }
        name = name.offset((forkchar + 1) as isize);
    }

    /* Check for a segment number. */
    if *name != b'.' as c_char {
        s = 0;
    } else {
        /* Reject leading zeroes, just like we do for RelFileNumber. */
        if *name.add(1) < b'1' as c_char || *name.add(1) > b'9' as c_char {
            return false;
        }

        *errno() = 0;
        s = strtoul(name.add(1), &raw mut endp, 10);
        if *errno() != 0
            || core::ptr::eq(name.add(1), endp)
            || s == 0 /* s <= 0, unsigned long */
            || s > PG_UINT32_MAX as c_ulong
        {
            return false;
        }
        name = endp;
    }

    /* Now we should be at the end. */
    if *name != 0 {
        return false;
    }

    /* Set out parameters and return. */
    *relnumber = n as RelFileNumber;
    *fork = f;
    *segno = s as c_uint;
    true
}
