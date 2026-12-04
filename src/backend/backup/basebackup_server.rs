/*-------------------------------------------------------------------------
 *
 * basebackup_server.rs
 *	  store basebackup archives on the server
 *
 * IDENTIFICATION
 *	  src/backend/backup/basebackup_server.rs
 *
 * Ported from basebackup_server.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::{align_of, offset_of, size_of};

use pg_sys::*;

pg_check_decl!(bbsink_server_new(_, _));

#[repr(C)]
struct bbsink_server {
    /* Common information for all types of sink. */
    base: bbsink,

    /* Directory in which backup is to be stored. */
    pathname: *mut c_char,

    /* Currently open file (or 0 if nothing open). */
    file: File,

    /* Current file position. */
    filepos: off_t,
}

/* The layout of the C's struct (sizeof/offsetof of the C, arm64 macOS). */
const _: () = assert!(align_of::<bbsink_server>() == 8);
const _: () = assert!(offset_of!(bbsink_server, base) == 0);
const _: () = assert!(offset_of!(bbsink_server, pathname) == 40);
const _: () = assert!(offset_of!(bbsink_server, file) == 48);
const _: () = assert!(offset_of!(bbsink_server, filepos) == 56);
const _: () = assert!(size_of::<bbsink_server>() == 64);

/*
 * The bbsink_server_* callbacks are static in the C, but are called through
 * the function pointers of the table below, so they have the C ABI.
 */
static bbsink_server_ops: bbsink_ops = bbsink_ops {
    begin_backup: Some(bbsink_forward_begin_backup),
    begin_archive: Some(bbsink_server_begin_archive),
    archive_contents: Some(bbsink_server_archive_contents),
    end_archive: Some(bbsink_server_end_archive),
    begin_manifest: Some(bbsink_server_begin_manifest),
    manifest_contents: Some(bbsink_server_manifest_contents),
    end_manifest: Some(bbsink_server_end_manifest),
    end_backup: Some(bbsink_forward_end_backup),
    cleanup: Some(bbsink_forward_cleanup),
};

/*
 * Create a new 'server' bbsink.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bbsink_server_new(
    next: *mut bbsink,
    pathname: *mut c_char,
) -> *mut bbsink {
    pg_func!(bbsink_server_new);
    let sink: *mut bbsink_server = palloc0_object::<bbsink_server>();

    /* *((const bbsink_ops **) &sink->base.bbs_ops) = &bbsink_server_ops; */
    (*sink).base.bbs_ops = &raw const bbsink_server_ops;
    (*sink).pathname = pathname;
    (*sink).base.bbs_next = next;

    /* Replication permission is not sufficient in this case. */
    StartTransactionCommand();
    /* the int constant converted to the Oid parameter */
    if !has_privs_of_role(GetUserId(), ROLE_PG_WRITE_SERVER_FILES as Oid) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INSUFFICIENT_PRIVILEGE),
            errmsg!("permission denied to create backup stored on server"),
            errdetail!(
                "Only roles with privileges of the \"%s\" role may create a backup stored on the server.",
                c"pg_write_server_files".as_ptr()
            )
        );
    }
    CommitTransactionCommand();

    /*
     * It's not a good idea to store your backups in the same directory that
     * you're backing up. If we allowed a relative path here, that could
     * easily happen accidentally, so we don't. The user could still
     * accomplish the same thing by including the absolute path to $PGDATA in
     * the pathname, but that's likely an intentional bad decision rather than
     * an accident.
     */
    if is_absolute_path(pathname) == 0 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_NAME),
            errmsg!("relative path not allowed for backup stored on server")
        );
    }

    match pg_check_dir(pathname) {
        0 => {
            /*
             * Does not exist, so create it using the same permissions we'd
             * use for a new subdirectory of the data directory itself.
             */
            if MakePGDirectory(pathname) < 0 {
                ereport!(
                    ERROR,
                    errcode_for_file_access(),
                    errmsg!("could not create directory \"%s\": %m", pathname)
                );
            }
        }

        1 => { /* Exists, empty. */ }

        /* case 2: case 3: case 4: */
        2..=4 => {
            /* Exists, not empty. */
            ereport!(
                ERROR,
                errcode(ERRCODE_DUPLICATE_FILE),
                errmsg!("directory \"%s\" exists but is not empty", pathname)
            );
        }

        _ => {
            /* Access problem. */
            ereport!(
                ERROR,
                errcode_for_file_access(),
                errmsg!("could not access directory \"%s\": %m", pathname)
            );
        }
    }

    &raw mut (*sink).base
}

/*
 * Open the correct output file for this archive.
 */
unsafe extern "C" fn bbsink_server_begin_archive(sink: *mut bbsink, archive_name: *const c_char) {
    pg_func!(bbsink_server_begin_archive);
    let mysink: *mut bbsink_server = sink as *mut bbsink_server;
    let filename: *mut c_char;

    Assert!((*mysink).file == 0);
    Assert!((*mysink).filepos == 0);

    filename = psprintf!("%s/%s", (*mysink).pathname, archive_name);

    (*mysink).file = PathNameOpenFile(filename, O_CREAT | O_EXCL | O_WRONLY | PG_BINARY);
    if (*mysink).file <= 0 {
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!("could not create file \"%s\": %m", filename)
        );
    }

    pfree(filename as *mut c_void);

    bbsink_forward_begin_archive(sink, archive_name);
}

/*
 * Write the data to the output file.
 */
unsafe extern "C" fn bbsink_server_archive_contents(sink: *mut bbsink, len: usize) {
    pg_func!(bbsink_server_archive_contents);
    let mysink: *mut bbsink_server = sink as *mut bbsink_server;
    let nbytes: c_int;

    /* the ssize_t result stored in the int */
    nbytes = FileWrite(
        (*mysink).file,
        (*mysink).base.bbs_buffer as *const c_void,
        len,
        (*mysink).filepos,
        WAIT_EVENT_BASEBACKUP_WRITE as uint32,
    ) as c_int;

    /* int != size_t: the int is converted to size_t */
    if nbytes as usize != len {
        if nbytes < 0 {
            ereport!(
                ERROR,
                errcode_for_file_access(),
                errmsg!(
                    "could not write file \"%s\": %m",
                    FilePathName((*mysink).file)
                ),
                errhint!("Check free disk space.")
            );
        }
        /* short write: complain appropriately */
        ereport!(
            ERROR,
            errcode(ERRCODE_DISK_FULL),
            errmsg!(
                "could not write file \"%s\": wrote only %d of %zu bytes at offset %lld",
                FilePathName((*mysink).file),
                nbytes,
                len,
                (*mysink).filepos as c_longlong
            ),
            errhint!("Check free disk space.")
        );
    }

    /* off_t += int */
    (*mysink).filepos = (*mysink).filepos.wrapping_add(nbytes as off_t);

    bbsink_forward_archive_contents(sink, len);
}

/*
 * fsync and close the current output file.
 */
unsafe extern "C" fn bbsink_server_end_archive(sink: *mut bbsink) {
    pg_func!(bbsink_server_end_archive);
    let mysink: *mut bbsink_server = sink as *mut bbsink_server;

    /*
     * We intentionally don't use data_sync_elevel here, because the server
     * shouldn't PANIC just because we can't guarantee that the backup has
     * been written down to disk. Running recovery won't fix anything in this
     * case anyway.
     */
    if FileSync((*mysink).file, WAIT_EVENT_BASEBACKUP_SYNC as uint32) < 0 {
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!(
                "could not fsync file \"%s\": %m",
                FilePathName((*mysink).file)
            )
        );
    }

    /* We're done with this file now. */
    FileClose((*mysink).file);
    (*mysink).file = 0;
    (*mysink).filepos = 0;

    bbsink_forward_end_archive(sink);
}

/*
 * Open the output file to which we will write the manifest.
 *
 * Just like pg_basebackup, we write the manifest first under a temporary
 * name and then rename it into place after fsync. That way, if the manifest
 * is there and under the correct name, the user can be sure that the backup
 * completed.
 */
unsafe extern "C" fn bbsink_server_begin_manifest(sink: *mut bbsink) {
    pg_func!(bbsink_server_begin_manifest);
    let mysink: *mut bbsink_server = sink as *mut bbsink_server;
    let tmp_filename: *mut c_char;

    Assert!((*mysink).file == 0);

    tmp_filename = psprintf!("%s/backup_manifest.tmp", (*mysink).pathname);

    (*mysink).file = PathNameOpenFile(tmp_filename, O_CREAT | O_EXCL | O_WRONLY | PG_BINARY);
    if (*mysink).file <= 0 {
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!("could not create file \"%s\": %m", tmp_filename)
        );
    }

    pfree(tmp_filename as *mut c_void);

    bbsink_forward_begin_manifest(sink);
}

/*
 * Each chunk of manifest data is sent using a CopyData message.
 */
unsafe extern "C" fn bbsink_server_manifest_contents(sink: *mut bbsink, len: usize) {
    pg_func!(bbsink_server_manifest_contents);
    let mysink: *mut bbsink_server = sink as *mut bbsink_server;
    let nbytes: c_int;

    /* the ssize_t result stored in the int */
    nbytes = FileWrite(
        (*mysink).file,
        (*mysink).base.bbs_buffer as *const c_void,
        len,
        (*mysink).filepos,
        WAIT_EVENT_BASEBACKUP_WRITE as uint32,
    ) as c_int;

    /* int != size_t: the int is converted to size_t */
    if nbytes as usize != len {
        if nbytes < 0 {
            ereport!(
                ERROR,
                errcode_for_file_access(),
                errmsg!(
                    "could not write file \"%s\": %m",
                    FilePathName((*mysink).file)
                ),
                errhint!("Check free disk space.")
            );
        }
        /* short write: complain appropriately */
        ereport!(
            ERROR,
            errcode(ERRCODE_DISK_FULL),
            errmsg!(
                "could not write file \"%s\": wrote only %d of %zu bytes at offset %lld",
                FilePathName((*mysink).file),
                nbytes,
                len,
                (*mysink).filepos as c_longlong
            ),
            errhint!("Check free disk space.")
        );
    }

    /* off_t += int */
    (*mysink).filepos = (*mysink).filepos.wrapping_add(nbytes as off_t);

    bbsink_forward_manifest_contents(sink, len);
}

/*
 * fsync the backup manifest, close the file, and then rename it into place.
 */
unsafe extern "C" fn bbsink_server_end_manifest(sink: *mut bbsink) {
    let mysink: *mut bbsink_server = sink as *mut bbsink_server;
    let tmp_filename: *mut c_char;
    let filename: *mut c_char;

    /* We're done with this file now. */
    FileClose((*mysink).file);
    (*mysink).file = 0;

    /*
     * Rename it into place. This also fsyncs the temporary file, so we don't
     * need to do that here. We don't use data_sync_elevel here for the same
     * reasons as in bbsink_server_end_archive.
     */
    tmp_filename = psprintf!("%s/backup_manifest.tmp", (*mysink).pathname);
    filename = psprintf!("%s/backup_manifest", (*mysink).pathname);
    durable_rename(tmp_filename, filename, ERROR as c_int);
    pfree(filename as *mut c_void);
    pfree(tmp_filename as *mut c_void);

    bbsink_forward_end_manifest(sink);
}
