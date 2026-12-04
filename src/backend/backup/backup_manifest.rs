/*-------------------------------------------------------------------------
 *
 * backup_manifest.rs
 *	  code for generating and sending a backup manifest
 *
 * Portions Copyright (c) 2010-2026, PostgreSQL Global Development Group
 *
 * IDENTIFICATION
 *	  src/backend/backup/backup_manifest.rs
 *
 * Ported from backup_manifest.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::size_of;
use core::ptr::null_mut;

use pg_sys::libc::{memset, strlen};
use pg_sys::*;

pg_check_decl!(InitializeBackupManifest(_, _, _));
pg_check_decl!(FreeBackupManifest(_));
pg_check_decl!(AddFileToBackupManifest(_, _, _, _, _, _));
pg_check_decl!(AddWALInfoToBackupManifest(_, _, _, _, _));
pg_check_decl!(SendBackupManifest(_, _));

/*
 * Does the user want a backup manifest?
 *
 * It's simplest to always have a manifest_info object, so that we don't need
 * checks for NULL pointers in too many places. However, if the user doesn't
 * want a manifest, we set manifest->buffile to NULL.
 */
#[inline(always)]
unsafe fn IsManifestEnabled(manifest: *mut backup_manifest_info) -> bool {
    !(*manifest).buffile.is_null()
}

/*
 * Convenience macro for appending data to the backup manifest.
 *
 * #define AppendToManifest(manifest, ...) \
 * 	{ \
 * 		char *_manifest_s = psprintf(__VA_ARGS__);	\
 * 		AppendStringToManifest(manifest, _manifest_s);	\
 * 		pfree(_manifest_s);	\
 * 	}
 */
macro_rules! AppendToManifest {
    ($manifest:expr, $($args:tt)+) => {{
        let _manifest_s: *mut c_char = psprintf!($($args)+);
        AppendStringToManifest($manifest, _manifest_s);
        pfree(_manifest_s.cast::<c_void>());
    }};
}

/*
 * Initialize state so that we can construct a backup manifest.
 *
 * NB: Although the checksum type for the data files is configurable, the
 * checksum for the manifest itself always uses SHA-256. See comments in
 * SendBackupManifest.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn InitializeBackupManifest(
    manifest: *mut backup_manifest_info,
    want_manifest: backup_manifest_option,
    manifest_checksum_type: pg_checksum_type,
) {
    pg_func!(InitializeBackupManifest);
    memset(
        manifest.cast::<c_void>(),
        0,
        size_of::<backup_manifest_info>(),
    );
    (*manifest).checksum_type = manifest_checksum_type;

    if want_manifest == MANIFEST_OPTION_NO {
        (*manifest).buffile = null_mut();
    } else {
        (*manifest).buffile = BufFileCreateTemp(false);
        (*manifest).manifest_ctx = pg_cryptohash_create(PG_SHA256);
        if pg_cryptohash_init((*manifest).manifest_ctx) < 0 {
            elog!(
                ERROR,
                "failed to initialize checksum of backup manifest: %s",
                pg_cryptohash_error((*manifest).manifest_ctx)
            );
        }
    }

    (*manifest).manifest_size = UINT64CONST(0);
    (*manifest).force_encode = want_manifest == MANIFEST_OPTION_FORCE_ENCODE;
    (*manifest).first_file = true;
    (*manifest).still_checksumming = true;

    if want_manifest != MANIFEST_OPTION_NO {
        /* UINT64_FORMAT is "%llu" (an unsigned long long here) */
        AppendToManifest!(
            manifest,
            "{ \"PostgreSQL-Backup-Manifest-Version\": 2,\n\"System-Identifier\": %llu,\n\"Files\": [",
            GetSystemIdentifier() as c_ulonglong
        );
    }
}

/*
 * Free resources assigned to a backup manifest constructed.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn FreeBackupManifest(manifest: *mut backup_manifest_info) {
    pg_cryptohash_free((*manifest).manifest_ctx);
    (*manifest).manifest_ctx = null_mut();
}

/*
 * Add an entry to the backup manifest for a file.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AddFileToBackupManifest(
    manifest: *mut backup_manifest_info,
    spcoid: Oid,
    mut pathname: *const c_char,
    size: usize,
    mut mtime: pg_time_t,
    checksum_ctx: *mut pg_checksum_context,
) {
    pg_func!(AddFileToBackupManifest);
    let mut pathbuf: [c_char; MAXPGPATH as usize] = [0; MAXPGPATH as usize];
    let pathlen: c_int;
    /* uninitialized in the C */
    let mut buf: StringInfoData = core::mem::zeroed();

    if !IsManifestEnabled(manifest) {
        return;
    }

    /*
     * If this file is part of a tablespace, the pathname passed to this
     * function will be relative to the tar file that contains it. We want the
     * pathname relative to the data directory (ignoring the intermediate
     * symlink traversal).
     */
    if OidIsValid(spcoid) {
        snprintf!(
            pathbuf.as_mut_ptr(),
            size_of::<[c_char; MAXPGPATH as usize]>(),
            "%s/%u/%s",
            PG_TBLSPC_DIR.as_ptr(),
            spcoid,
            pathname
        );
        pathname = pathbuf.as_ptr();
    }

    /*
     * Each file's entry needs to be separated from any entry that follows by
     * a comma, but there's no comma before the first one or after the last
     * one. To make that work, adding a file to the manifest starts by
     * terminating the most recently added line, with a comma if appropriate,
     * but does not terminate the line inserted for this file.
     */
    initStringInfo(&raw mut buf);
    if (*manifest).first_file {
        appendStringInfoChar(&raw mut buf, b'\n' as c_char);
        (*manifest).first_file = false;
    } else {
        appendStringInfoString(&raw mut buf, c",\n".as_ptr());
    }

    /*
     * Write the relative pathname to this file out to the manifest. The
     * manifest is always stored in UTF-8, so we have to encode paths that are
     * not valid in that encoding.
     */
    pathlen = strlen(pathname) as c_int;
    if !(*manifest).force_encode && pg_verify_mbstr(PG_UTF8 as c_int, pathname, pathlen, true) {
        appendStringInfoString(&raw mut buf, c"{ \"Path\": ".as_ptr());
        escape_json_with_len(&raw mut buf, pathname, pathlen);
        appendStringInfoString(&raw mut buf, c", ".as_ptr());
    } else {
        appendStringInfoString(&raw mut buf, c"{ \"Encoded-Path\": \"".as_ptr());
        enlargeStringInfo(&raw mut buf, 2_i32.wrapping_mul(pathlen));
        /* buf.len += hex_encode(...): int += uint64, computed in uint64 */
        buf.len = (buf.len as uint64).wrapping_add(hex_encode(
            pathname,
            pathlen as usize,
            buf.data.offset(buf.len as isize),
        )) as c_int;
        appendStringInfoString(&raw mut buf, c"\", ".as_ptr());
    }

    appendStringInfo!(&raw mut buf, "\"Size\": %zu, ", size);

    /*
     * Convert last modification time to a string and append it to the
     * manifest. Since it's not clear what time zone to use and since time
     * zone definitions can change, possibly causing confusion, use GMT
     * always.
     */
    appendStringInfoString(&raw mut buf, c"\"Last-Modified\": \"".as_ptr());
    enlargeStringInfo(&raw mut buf, 128);
    /* buf.len += pg_strftime(...): int += size_t, computed in size_t */
    buf.len = (buf.len as usize).wrapping_add(pg_strftime(
        buf.data.offset(buf.len as isize),
        128,
        c"%Y-%m-%d %H:%M:%S %Z".as_ptr(),
        pg_gmtime(&raw mut mtime),
    )) as c_int;
    appendStringInfoChar(&raw mut buf, b'"' as c_char);

    /* Add checksum information. */
    if (*checksum_ctx).type_ != CHECKSUM_TYPE_NONE {
        let mut checksumbuf: [uint8; PG_CHECKSUM_MAX_LENGTH as usize] =
            [0; PG_CHECKSUM_MAX_LENGTH as usize];
        let checksumlen: c_int;

        checksumlen = pg_checksum_final(checksum_ctx, checksumbuf.as_mut_ptr());
        if checksumlen < 0 {
            elog!(
                ERROR,
                "could not finalize checksum of file \"%s\"",
                pathname
            );
        }

        appendStringInfo!(
            &raw mut buf,
            ", \"Checksum-Algorithm\": \"%s\", \"Checksum\": \"",
            pg_checksum_type_name((*checksum_ctx).type_)
        );
        enlargeStringInfo(&raw mut buf, 2_i32.wrapping_mul(checksumlen));
        /* buf.len += hex_encode(...): int += uint64, computed in uint64 */
        buf.len = (buf.len as uint64).wrapping_add(hex_encode(
            checksumbuf.as_ptr() as *const c_char,
            checksumlen as usize,
            buf.data.offset(buf.len as isize),
        )) as c_int;
        appendStringInfoChar(&raw mut buf, b'"' as c_char);
    }

    /* Close out the object. */
    appendStringInfoString(&raw mut buf, c" }".as_ptr());

    /* OK, add it to the manifest. */
    AppendStringToManifest(manifest, buf.data);

    /* Avoid leaking memory. */
    pfree(buf.data.cast::<c_void>());
}

/*
 * Add information about the WAL that will need to be replayed when restoring
 * this backup to the manifest.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AddWALInfoToBackupManifest(
    manifest: *mut backup_manifest_info,
    startptr: XLogRecPtr,
    starttli: TimeLineID,
    mut endptr: XLogRecPtr,
    endtli: TimeLineID,
) {
    pg_func!(AddWALInfoToBackupManifest);
    let timelines: *mut List;
    let mut lc: *mut ListCell;
    let mut first_wal_range: bool = true;
    let mut found_start_timeline: bool = false;

    if !IsManifestEnabled(manifest) {
        return;
    }

    /* Terminate the list of files. */
    AppendStringToManifest(manifest, c"\n],\n".as_ptr());

    /* Read the timeline history for the ending timeline. */
    timelines = readTimeLineHistory(endtli);

    /* Start a list of LSN ranges. */
    AppendStringToManifest(manifest, c"\"WAL-Ranges\": [\n".as_ptr());

    foreach!(lc, timelines, {
        let entry: *mut TimeLineHistoryEntry = (*lfirst(lc)).cast::<TimeLineHistoryEntry>();
        let tl_beginptr: XLogRecPtr;

        /*
         * We only care about timelines that were active during the backup.
         * Skip any that ended before the backup started. (Note that if
         * entry->end is InvalidXLogRecPtr, it means that the timeline has not
         * yet ended.)
         */
        if XLogRecPtrIsValid((*entry).end) && (*entry).end < startptr {
            continue;
        }

        /*
         * Because the timeline history file lists newer timelines before
         * older ones, the first timeline we encounter that is new enough to
         * matter ought to match the ending timeline of the backup.
         */
        if first_wal_range && endtli != (*entry).tli {
            ereport!(
                ERROR,
                errmsg!(
                    "expected end timeline %u but found timeline %u",
                    endtli,
                    (*entry).tli
                )
            );
        }

        /*
         * If this timeline entry matches with the timeline on which the
         * backup started, WAL needs to be checked from the start LSN of the
         * backup.  If this entry refers to a newer timeline, WAL needs to be
         * checked since the beginning of this timeline, so use the LSN where
         * the timeline began.
         */
        if starttli == (*entry).tli {
            tl_beginptr = startptr;
        } else {
            tl_beginptr = (*entry).begin;

            /*
             * If we reach a TLI that has no valid beginning LSN, there can't
             * be any more timelines in the history after this point, so we'd
             * better have arrived at the expected starting TLI. If not,
             * something's gone horribly wrong.
             */
            if !XLogRecPtrIsValid((*entry).begin) {
                ereport!(
                    ERROR,
                    errmsg!(
                        "expected start timeline %u but found timeline %u",
                        starttli,
                        (*entry).tli
                    )
                );
            }
        }

        AppendToManifest!(
            manifest,
            "%s{ \"Timeline\": %u, \"Start-LSN\": \"%X/%08X\", \"End-LSN\": \"%X/%08X\" }",
            if first_wal_range {
                c"".as_ptr()
            } else {
                c",\n".as_ptr()
            },
            (*entry).tli,
            /* LSN_FORMAT_ARGS(tl_beginptr) */
            (tl_beginptr >> 32) as uint32,
            tl_beginptr as uint32,
            /* LSN_FORMAT_ARGS(endptr) */
            (endptr >> 32) as uint32,
            endptr as uint32
        );

        if starttli == (*entry).tli {
            found_start_timeline = true;
            break;
        }

        endptr = (*entry).begin;
        first_wal_range = false;
    });

    /*
     * The last entry in the timeline history for the ending timeline should
     * be the ending timeline itself. Verify that this is what we observed.
     */
    if !found_start_timeline {
        ereport!(
            ERROR,
            errmsg!(
                "start timeline %u not found in history of timeline %u",
                starttli,
                endtli
            )
        );
    }

    /* Terminate the list of WAL ranges. */
    AppendStringToManifest(manifest, c"\n],\n".as_ptr());
}

/*
 * Finalize the backup manifest, and send it to the client.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SendBackupManifest(
    manifest: *mut backup_manifest_info,
    sink: *mut bbsink,
) {
    pg_func!(SendBackupManifest);
    let mut checksumbuf: [uint8; PG_SHA256_DIGEST_LENGTH as usize] =
        [0; PG_SHA256_DIGEST_LENGTH as usize];
    let mut checksumstringbuf: [c_char; PG_SHA256_DIGEST_STRING_LENGTH as usize] =
        [0; PG_SHA256_DIGEST_STRING_LENGTH as usize];
    let mut manifest_bytes_done: usize = 0;

    if !IsManifestEnabled(manifest) {
        return;
    }

    /*
     * Append manifest checksum, so that the problems with the manifest itself
     * can be detected.
     *
     * We always use SHA-256 for this, regardless of what algorithm is chosen
     * for checksumming the files.  If we ever want to make the checksum
     * algorithm used for the manifest file variable, the client will need a
     * way to figure out which algorithm to use as close to the beginning of
     * the manifest file as possible, to avoid having to read the whole thing
     * twice.
     */
    (*manifest).still_checksumming = false;
    if pg_cryptohash_final(
        (*manifest).manifest_ctx,
        checksumbuf.as_mut_ptr(),
        size_of::<[uint8; PG_SHA256_DIGEST_LENGTH as usize]>(),
    ) < 0
    {
        elog!(
            ERROR,
            "failed to finalize checksum of backup manifest: %s",
            pg_cryptohash_error((*manifest).manifest_ctx)
        );
    }
    AppendStringToManifest(manifest, c"\"Manifest-Checksum\": \"".as_ptr());

    hex_encode(
        checksumbuf.as_ptr() as *const c_char,
        size_of::<[uint8; PG_SHA256_DIGEST_LENGTH as usize]>(),
        checksumstringbuf.as_mut_ptr(),
    );
    checksumstringbuf[(PG_SHA256_DIGEST_STRING_LENGTH - 1) as usize] = 0;

    AppendStringToManifest(manifest, checksumstringbuf.as_ptr());
    AppendStringToManifest(manifest, c"\"}\n".as_ptr());

    /*
     * We've written all the data to the manifest file.  Rewind the file so
     * that we can read it all back.
     */
    if BufFileSeek((*manifest).buffile, 0, 0, SEEK_SET) != 0 {
        ereport!(
            ERROR,
            errcode_for_file_access(),
            errmsg!("could not rewind temporary file")
        );
    }

    /*
     * Send the backup manifest.
     */
    bbsink_begin_manifest(sink);
    while (manifest_bytes_done as uint64) < (*manifest).manifest_size {
        let bytes_to_read: usize;

        /*
         * Min(size_t, uint64 - size_t): both unsigned 64-bit, compared and
         * assigned in that width; the loop's test keeps the difference
         * positive
         */
        bytes_to_read = Min(
            (*sink).bbs_buffer_length as uint64,
            (*manifest)
                .manifest_size
                .wrapping_sub(manifest_bytes_done as uint64),
        ) as usize;
        BufFileReadExact(
            (*manifest).buffile,
            (*sink).bbs_buffer.cast::<c_void>(),
            bytes_to_read,
        );
        bbsink_manifest_contents(sink, bytes_to_read);
        manifest_bytes_done = manifest_bytes_done.wrapping_add(bytes_to_read);
    }
    bbsink_end_manifest(sink);

    /* Release resources */
    BufFileClose((*manifest).buffile);
}

/*
 * Append a cstring to the manifest.
 */
unsafe fn AppendStringToManifest(manifest: *mut backup_manifest_info, s: *const c_char) {
    pg_func!(AppendStringToManifest);
    let len: c_int = strlen(s) as c_int;

    Assert!(!manifest.is_null());
    if (*manifest).still_checksumming {
        if pg_cryptohash_update((*manifest).manifest_ctx, s as *const uint8, len as usize) < 0 {
            elog!(
                ERROR,
                "failed to update checksum of backup manifest: %s",
                pg_cryptohash_error((*manifest).manifest_ctx)
            );
        }
    }
    BufFileWrite((*manifest).buffile, s.cast::<c_void>(), len as usize);
    /* uint64 += int: the int is converted to uint64 */
    (*manifest).manifest_size = (*manifest).manifest_size.wrapping_add(len as uint64);
}
