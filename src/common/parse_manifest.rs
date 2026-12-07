/*-------------------------------------------------------------------------
 *
 * parse_manifest.rs
 *	  Parse a backup manifest in JSON format.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * src/common/parse_manifest.rs
 *
 * Ported from parse_manifest.c.  The C file stays in the tree for the
 * frontend programs that compile it (port/DECISIONS.md, 3); the server links
 * this port.
 *
 * The C includes postgres_fe.h whoever compiles it, so its server build is
 * compiled with FRONTEND defined too, and this port is that build: Assert()
 * is the C library's assert() (c.h: "#elif defined(FRONTEND) #define
 * Assert(p) assert(p)"), compiled in where USE_ASSERT_CHECKING is, and
 * palloc() and pfree() are fe_memutils.h's declarations of the names that
 * the server defines (the server object of the C calls the server's).
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_uint, c_void};
use core::mem::size_of;
use core::ptr::null_mut;

use pg_sys::libc::{assert, memcmp, sscanf, strcmp, strlen, strtoul};
use pg_sys::*;

pg_check_decl!(json_parse_manifest_incremental_init(_));
pg_check_decl!(json_parse_manifest_incremental_shutdown(_));
pg_check_decl!(json_parse_manifest_incremental_chunk(_, _, _, _));
pg_check_decl!(json_parse_manifest(_, _, _));

/*
 * Semantic states for JSON manifest parsing.
 */
type JsonManifestSemanticState = c_uint;
const JM_EXPECT_TOPLEVEL_START: JsonManifestSemanticState = 0;
const JM_EXPECT_TOPLEVEL_END: JsonManifestSemanticState = 1;
const JM_EXPECT_TOPLEVEL_FIELD: JsonManifestSemanticState = 2;
const JM_EXPECT_VERSION_VALUE: JsonManifestSemanticState = 3;
const JM_EXPECT_SYSTEM_IDENTIFIER_VALUE: JsonManifestSemanticState = 4;
const JM_EXPECT_FILES_START: JsonManifestSemanticState = 5;
const JM_EXPECT_FILES_NEXT: JsonManifestSemanticState = 6;
const JM_EXPECT_THIS_FILE_FIELD: JsonManifestSemanticState = 7;
const JM_EXPECT_THIS_FILE_VALUE: JsonManifestSemanticState = 8;
const JM_EXPECT_WAL_RANGES_START: JsonManifestSemanticState = 9;
const JM_EXPECT_WAL_RANGES_NEXT: JsonManifestSemanticState = 10;
const JM_EXPECT_THIS_WAL_RANGE_FIELD: JsonManifestSemanticState = 11;
const JM_EXPECT_THIS_WAL_RANGE_VALUE: JsonManifestSemanticState = 12;
const JM_EXPECT_MANIFEST_CHECKSUM_VALUE: JsonManifestSemanticState = 13;
const JM_EXPECT_EOF: JsonManifestSemanticState = 14;

/*
 * Possible fields for one file as described by the manifest.
 */
type JsonManifestFileField = c_uint;
const JMFF_PATH: JsonManifestFileField = 0;
const JMFF_ENCODED_PATH: JsonManifestFileField = 1;
const JMFF_SIZE: JsonManifestFileField = 2;
const JMFF_LAST_MODIFIED: JsonManifestFileField = 3;
const JMFF_CHECKSUM_ALGORITHM: JsonManifestFileField = 4;
const JMFF_CHECKSUM: JsonManifestFileField = 5;

/*
 * Possible fields for one file as described by the manifest.
 */
type JsonManifestWALRangeField = c_uint;
const JMWRF_TIMELINE: JsonManifestWALRangeField = 0;
const JMWRF_START_LSN: JsonManifestWALRangeField = 1;
const JMWRF_END_LSN: JsonManifestWALRangeField = 2;

/*
 * Internal state used while decoding the JSON-format backup manifest.
 */
#[repr(C)]
struct JsonManifestParseState {
    context: *mut JsonManifestParseContext,
    state: JsonManifestSemanticState,

    /* These fields are used for parsing objects in the list of files. */
    file_field: JsonManifestFileField,
    pathname: *mut c_char,
    encoded_pathname: *mut c_char,
    size: *mut c_char,
    algorithm: *mut c_char,
    checksum_algorithm: pg_checksum_type,
    checksum: *mut c_char,

    /* These fields are used for parsing objects in the list of WAL ranges. */
    wal_range_field: JsonManifestWALRangeField,
    timeline: *mut c_char,
    start_lsn: *mut c_char,
    end_lsn: *mut c_char,

    /* Miscellaneous other stuff. */
    saw_version_field: bool,
    manifest_version: *mut c_char,
    manifest_system_identifier: *mut c_char,
    manifest_checksum: *mut c_char,
}

/* sizeof as clang computes it for parse_manifest.c, arm64 and x86-64 */
const _: () = core::assert!(size_of::<JsonManifestParseState>() == 128);

/* typedef appears in parse_manifest.h */
#[repr(C)]
struct JsonManifestParseIncrementalState {
    lex: JsonLexContext,
    sem: JsonSemAction,
    manifest_ctx: *mut pg_cryptohash_ctx,
}

const _: () = {
    core::assert!(size_of::<JsonManifestParseIncrementalState>() == 208);
    core::assert!(core::mem::offset_of!(JsonManifestParseIncrementalState, sem) == 120);
    core::assert!(core::mem::offset_of!(JsonManifestParseIncrementalState, manifest_ctx) == 200);
};

/*
 * Set up for incremental parsing of the manifest.
 */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn json_parse_manifest_incremental_init(
    context: *mut JsonManifestParseContext,
) -> *mut pg_sys::JsonManifestParseIncrementalState {
    let incstate: *mut JsonManifestParseIncrementalState;
    let parse: *mut JsonManifestParseState;
    let manifest_ctx: *mut pg_cryptohash_ctx;

    /* palloc_object(JsonManifestParseIncrementalState) */
    incstate = palloc(size_of::<JsonManifestParseIncrementalState>())
        .cast::<JsonManifestParseIncrementalState>();
    /* palloc_object(JsonManifestParseState) */
    parse = palloc(size_of::<JsonManifestParseState>()).cast::<JsonManifestParseState>();

    (*parse).context = context;
    (*parse).state = JM_EXPECT_TOPLEVEL_START;
    (*parse).saw_version_field = false;

    makeJsonLexContextIncremental(&raw mut (*incstate).lex, PG_UTF8 as c_int, true);

    (*incstate).sem.semstate = parse.cast::<c_void>();
    (*incstate).sem.object_start = Some(json_manifest_object_start);
    (*incstate).sem.object_end = Some(json_manifest_object_end);
    (*incstate).sem.array_start = Some(json_manifest_array_start);
    (*incstate).sem.array_end = Some(json_manifest_array_end);
    (*incstate).sem.object_field_start = Some(json_manifest_object_field_start);
    (*incstate).sem.object_field_end = None;
    (*incstate).sem.array_element_start = None;
    (*incstate).sem.array_element_end = None;
    (*incstate).sem.scalar = Some(json_manifest_scalar);

    manifest_ctx = pg_cryptohash_create(PG_SHA256);
    if manifest_ctx.is_null() {
        (*context).error_cb.unwrap_unchecked()(context, c"out of memory".as_ptr());
    }
    if pg_cryptohash_init(manifest_ctx) < 0 {
        (*context).error_cb.unwrap_unchecked()(
            context,
            c"could not initialize checksum of manifest".as_ptr(),
        );
    }
    (*incstate).manifest_ctx = manifest_ctx;

    incstate.cast::<pg_sys::JsonManifestParseIncrementalState>()
}

/*
 * Free an incremental state object and its contents.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn json_parse_manifest_incremental_shutdown(
    incstate: *mut pg_sys::JsonManifestParseIncrementalState,
) {
    let incstate: *mut JsonManifestParseIncrementalState =
        incstate.cast::<JsonManifestParseIncrementalState>();

    pfree((*incstate).sem.semstate);
    freeJsonLexContext(&raw mut (*incstate).lex);
    /* incstate->manifest_ctx has already been freed */
    pfree(incstate.cast::<c_void>());
}

/*
 * parse the manifest in pieces.
 *
 * The caller must ensure that the final piece contains the final lines
 * with the complete checksum.
 */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn json_parse_manifest_incremental_chunk(
    incstate: *mut pg_sys::JsonManifestParseIncrementalState,
    chunk: *const c_char,
    size: usize,
    is_last: bool,
) {
    let incstate: *mut JsonManifestParseIncrementalState =
        incstate.cast::<JsonManifestParseIncrementalState>();
    let res: JsonParseErrorType;
    let expected: JsonParseErrorType;
    let parse: *mut JsonManifestParseState =
        (*incstate).sem.semstate.cast::<JsonManifestParseState>();
    let context: *mut JsonManifestParseContext = (*parse).context;

    res = pg_parse_json_incremental(
        &raw mut (*incstate).lex,
        &raw const (*incstate).sem,
        chunk,
        size,
        is_last,
    );

    expected = if is_last {
        JSON_SUCCESS
    } else {
        JSON_INCOMPLETE
    };

    if res != expected {
        json_manifest_parse_failure(context, json_errdetail(res, &raw mut (*incstate).lex));
    }

    if is_last && (*parse).state != JM_EXPECT_EOF {
        json_manifest_parse_failure(context, c"manifest ended unexpectedly".as_ptr().cast_mut());
    }

    if !is_last {
        if pg_cryptohash_update((*incstate).manifest_ctx, chunk.cast::<uint8>(), size) < 0 {
            (*context).error_cb.unwrap_unchecked()(
                context,
                c"could not update checksum of manifest".as_ptr(),
            );
        }
    } else {
        verify_manifest_checksum(parse, chunk, size, (*incstate).manifest_ctx);
    }
}

/*
 * Main entrypoint to parse a JSON-format backup manifest.
 *
 * Caller should set up the parsing context and then invoke this function.
 * For each file whose information is extracted from the manifest,
 * context->per_file_cb is invoked.  In case of trouble, context->error_cb is
 * invoked and is expected not to return.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn json_parse_manifest(
    context: *mut JsonManifestParseContext,
    buffer: *const c_char,
    size: usize,
) {
    let lex: *mut JsonLexContext;
    let json_error: JsonParseErrorType;
    let mut sem: JsonSemAction = core::mem::zeroed(); /* uninitialized in the C */
    let mut parse: JsonManifestParseState = core::mem::zeroed(); /* uninitialized in the C */

    /* Set up our private parsing context. */
    parse.context = context;
    parse.state = JM_EXPECT_TOPLEVEL_START;
    parse.saw_version_field = false;

    /* Create a JSON lexing context. */
    lex = makeJsonLexContextCstringLen(null_mut(), buffer, size, PG_UTF8 as c_int, true);

    /* Set up semantic actions. */
    sem.semstate = (&raw mut parse).cast::<c_void>();
    sem.object_start = Some(json_manifest_object_start);
    sem.object_end = Some(json_manifest_object_end);
    sem.array_start = Some(json_manifest_array_start);
    sem.array_end = Some(json_manifest_array_end);
    sem.object_field_start = Some(json_manifest_object_field_start);
    sem.object_field_end = None;
    sem.array_element_start = None;
    sem.array_element_end = None;
    sem.scalar = Some(json_manifest_scalar);

    /* Run the actual JSON parser. */
    json_error = pg_parse_json(lex, &raw const sem);
    if json_error != JSON_SUCCESS {
        json_manifest_parse_failure(context, json_errdetail(json_error, lex));
    }
    if parse.state != JM_EXPECT_EOF {
        json_manifest_parse_failure(context, c"manifest ended unexpectedly".as_ptr().cast_mut());
    }

    /* Verify the manifest checksum. */
    verify_manifest_checksum(&raw mut parse, buffer, size, null_mut());

    freeJsonLexContext(lex);
}

/*
 * Invoked at the start of each object in the JSON document.
 *
 * The document as a whole is expected to be an object; each file and each
 * WAL range is also expected to be an object. If we're anywhere else in the
 * document, it's an error.
 */
unsafe extern "C" fn json_manifest_object_start(state: *mut c_void) -> JsonParseErrorType {
    let parse: *mut JsonManifestParseState = state.cast::<JsonManifestParseState>();

    match (*parse).state {
        JM_EXPECT_TOPLEVEL_START => {
            (*parse).state = JM_EXPECT_TOPLEVEL_FIELD;
        }
        JM_EXPECT_FILES_NEXT => {
            (*parse).state = JM_EXPECT_THIS_FILE_FIELD;
            (*parse).pathname = null_mut();
            (*parse).encoded_pathname = null_mut();
            (*parse).size = null_mut();
            (*parse).algorithm = null_mut();
            (*parse).checksum = null_mut();
        }
        JM_EXPECT_WAL_RANGES_NEXT => {
            (*parse).state = JM_EXPECT_THIS_WAL_RANGE_FIELD;
            (*parse).timeline = null_mut();
            (*parse).start_lsn = null_mut();
            (*parse).end_lsn = null_mut();
        }
        _ => {
            json_manifest_parse_failure(
                (*parse).context,
                c"unexpected object start".as_ptr().cast_mut(),
            );
        }
    }

    JSON_SUCCESS
}

/*
 * Invoked at the end of each object in the JSON document.
 *
 * The possible cases here are the same as for json_manifest_object_start.
 * There's nothing special to do at the end of the document, but when we
 * reach the end of an object representing a particular file or WAL range,
 * we must call json_manifest_finalize_file() to save the associated details.
 */
unsafe extern "C" fn json_manifest_object_end(state: *mut c_void) -> JsonParseErrorType {
    let parse: *mut JsonManifestParseState = state.cast::<JsonManifestParseState>();

    match (*parse).state {
        JM_EXPECT_TOPLEVEL_END => {
            (*parse).state = JM_EXPECT_EOF;
        }
        JM_EXPECT_THIS_FILE_FIELD => {
            json_manifest_finalize_file(parse);
            (*parse).state = JM_EXPECT_FILES_NEXT;
        }
        JM_EXPECT_THIS_WAL_RANGE_FIELD => {
            json_manifest_finalize_wal_range(parse);
            (*parse).state = JM_EXPECT_WAL_RANGES_NEXT;
        }
        _ => {
            json_manifest_parse_failure(
                (*parse).context,
                c"unexpected object end".as_ptr().cast_mut(),
            );
        }
    }

    JSON_SUCCESS
}

/*
 * Invoked at the start of each array in the JSON document.
 *
 * Within the toplevel object, the value associated with the "Files" key
 * should be an array. Similarly for the "WAL-Ranges" key. No other arrays
 * are expected.
 */
unsafe extern "C" fn json_manifest_array_start(state: *mut c_void) -> JsonParseErrorType {
    let parse: *mut JsonManifestParseState = state.cast::<JsonManifestParseState>();

    match (*parse).state {
        JM_EXPECT_FILES_START => {
            (*parse).state = JM_EXPECT_FILES_NEXT;
        }
        JM_EXPECT_WAL_RANGES_START => {
            (*parse).state = JM_EXPECT_WAL_RANGES_NEXT;
        }
        _ => {
            json_manifest_parse_failure(
                (*parse).context,
                c"unexpected array start".as_ptr().cast_mut(),
            );
        }
    }

    JSON_SUCCESS
}

/*
 * Invoked at the end of each array in the JSON document.
 *
 * The cases here are analogous to those in json_manifest_array_start.
 */
unsafe extern "C" fn json_manifest_array_end(state: *mut c_void) -> JsonParseErrorType {
    let parse: *mut JsonManifestParseState = state.cast::<JsonManifestParseState>();

    match (*parse).state {
        JM_EXPECT_FILES_NEXT | JM_EXPECT_WAL_RANGES_NEXT => {
            (*parse).state = JM_EXPECT_TOPLEVEL_FIELD;
        }
        _ => {
            json_manifest_parse_failure(
                (*parse).context,
                c"unexpected array end".as_ptr().cast_mut(),
            );
        }
    }

    JSON_SUCCESS
}

/*
 * Invoked at the start of each object field in the JSON document.
 */
unsafe extern "C" fn json_manifest_object_field_start(
    state: *mut c_void,
    fname: *mut c_char,
    isnull: bool,
) -> JsonParseErrorType {
    let _ = isnull;
    let parse: *mut JsonManifestParseState = state.cast::<JsonManifestParseState>();

    match (*parse).state {
        JM_EXPECT_TOPLEVEL_FIELD => 'case: {
            /*
             * Inside toplevel object. The version indicator should always be
             * the first field.
             */
            if !(*parse).saw_version_field {
                if strcmp(fname, c"PostgreSQL-Backup-Manifest-Version".as_ptr()) != 0 {
                    json_manifest_parse_failure(
                        (*parse).context,
                        c"expected version indicator".as_ptr().cast_mut(),
                    );
                }
                (*parse).state = JM_EXPECT_VERSION_VALUE;
                (*parse).saw_version_field = true;
                break 'case;
            }

            /* Is this the system identifier? */
            if strcmp(fname, c"System-Identifier".as_ptr()) == 0 {
                (*parse).state = JM_EXPECT_SYSTEM_IDENTIFIER_VALUE;
                break 'case;
            }

            /* Is this the list of files? */
            if strcmp(fname, c"Files".as_ptr()) == 0 {
                (*parse).state = JM_EXPECT_FILES_START;
                break 'case;
            }

            /* Is this the list of WAL ranges? */
            if strcmp(fname, c"WAL-Ranges".as_ptr()) == 0 {
                (*parse).state = JM_EXPECT_WAL_RANGES_START;
                break 'case;
            }

            /* Is this the manifest checksum? */
            if strcmp(fname, c"Manifest-Checksum".as_ptr()) == 0 {
                (*parse).state = JM_EXPECT_MANIFEST_CHECKSUM_VALUE;
                break 'case;
            }

            /* It's not a field we recognize. */
            json_manifest_parse_failure(
                (*parse).context,
                c"unrecognized top-level field".as_ptr().cast_mut(),
            );
        }

        JM_EXPECT_THIS_FILE_FIELD => {
            /* Inside object for one file; which key have we got? */
            if strcmp(fname, c"Path".as_ptr()) == 0 {
                (*parse).file_field = JMFF_PATH;
            } else if strcmp(fname, c"Encoded-Path".as_ptr()) == 0 {
                (*parse).file_field = JMFF_ENCODED_PATH;
            } else if strcmp(fname, c"Size".as_ptr()) == 0 {
                (*parse).file_field = JMFF_SIZE;
            } else if strcmp(fname, c"Last-Modified".as_ptr()) == 0 {
                (*parse).file_field = JMFF_LAST_MODIFIED;
            } else if strcmp(fname, c"Checksum-Algorithm".as_ptr()) == 0 {
                (*parse).file_field = JMFF_CHECKSUM_ALGORITHM;
            } else if strcmp(fname, c"Checksum".as_ptr()) == 0 {
                (*parse).file_field = JMFF_CHECKSUM;
            } else {
                json_manifest_parse_failure(
                    (*parse).context,
                    c"unexpected file field".as_ptr().cast_mut(),
                );
            }
            (*parse).state = JM_EXPECT_THIS_FILE_VALUE;
        }

        JM_EXPECT_THIS_WAL_RANGE_FIELD => {
            /* Inside object for one file; which key have we got? */
            if strcmp(fname, c"Timeline".as_ptr()) == 0 {
                (*parse).wal_range_field = JMWRF_TIMELINE;
            } else if strcmp(fname, c"Start-LSN".as_ptr()) == 0 {
                (*parse).wal_range_field = JMWRF_START_LSN;
            } else if strcmp(fname, c"End-LSN".as_ptr()) == 0 {
                (*parse).wal_range_field = JMWRF_END_LSN;
            } else {
                json_manifest_parse_failure(
                    (*parse).context,
                    c"unexpected WAL range field".as_ptr().cast_mut(),
                );
            }
            (*parse).state = JM_EXPECT_THIS_WAL_RANGE_VALUE;
        }

        _ => {
            json_manifest_parse_failure(
                (*parse).context,
                c"unexpected object field".as_ptr().cast_mut(),
            );
        }
    }

    pfree(fname.cast::<c_void>());

    JSON_SUCCESS
}

/*
 * Invoked at the start of each scalar in the JSON document.
 *
 * Object field names don't reach this code; those are handled by
 * json_manifest_object_field_start. When we're inside of the object for
 * a particular file or WAL range, that function will have noticed the name
 * of the field, and we'll get the corresponding value here. When we're in
 * the toplevel object, the parse state itself tells us which field this is.
 *
 * In all cases except for PostgreSQL-Backup-Manifest-Version, which we
 * can just check on the spot, the goal here is just to save the value in
 * the parse state for later use. We don't actually do anything until we
 * reach either the end of the object representing this file, or the end
 * of the manifest, as the case may be.
 */
unsafe extern "C" fn json_manifest_scalar(
    state: *mut c_void,
    token: *mut c_char,
    tokentype: JsonTokenType,
) -> JsonParseErrorType {
    let _ = tokentype;
    let parse: *mut JsonManifestParseState = state.cast::<JsonManifestParseState>();

    match (*parse).state {
        JM_EXPECT_VERSION_VALUE => {
            (*parse).manifest_version = token;
            json_manifest_finalize_version(parse);
            (*parse).state = JM_EXPECT_TOPLEVEL_FIELD;
        }

        JM_EXPECT_SYSTEM_IDENTIFIER_VALUE => {
            (*parse).manifest_system_identifier = token;
            json_manifest_finalize_system_identifier(parse);
            (*parse).state = JM_EXPECT_TOPLEVEL_FIELD;
        }

        JM_EXPECT_THIS_FILE_VALUE => {
            match (*parse).file_field {
                JMFF_PATH => {
                    (*parse).pathname = token;
                }
                JMFF_ENCODED_PATH => {
                    (*parse).encoded_pathname = token;
                }
                JMFF_SIZE => {
                    (*parse).size = token;
                }
                JMFF_LAST_MODIFIED => {
                    pfree(token.cast::<c_void>()); /* unused */
                }
                JMFF_CHECKSUM_ALGORITHM => {
                    (*parse).algorithm = token;
                }
                JMFF_CHECKSUM => {
                    (*parse).checksum = token;
                }
                _ => { /* (the C's switch has no default) */ }
            }
            (*parse).state = JM_EXPECT_THIS_FILE_FIELD;
        }

        JM_EXPECT_THIS_WAL_RANGE_VALUE => {
            match (*parse).wal_range_field {
                JMWRF_TIMELINE => {
                    (*parse).timeline = token;
                }
                JMWRF_START_LSN => {
                    (*parse).start_lsn = token;
                }
                JMWRF_END_LSN => {
                    (*parse).end_lsn = token;
                }
                _ => { /* (the C's switch has no default) */ }
            }
            (*parse).state = JM_EXPECT_THIS_WAL_RANGE_FIELD;
        }

        JM_EXPECT_MANIFEST_CHECKSUM_VALUE => {
            (*parse).state = JM_EXPECT_TOPLEVEL_END;
            (*parse).manifest_checksum = token;
        }

        _ => {
            json_manifest_parse_failure((*parse).context, c"unexpected scalar".as_ptr().cast_mut());
        }
    }

    JSON_SUCCESS
}

/*
 * Do additional parsing and sanity-checking of the manifest version, and invoke
 * the callback so that the caller can gets that detail and take actions
 * accordingly.  This happens for each manifest when the corresponding JSON
 * object is completely parsed.
 */
unsafe fn json_manifest_finalize_version(parse: *mut JsonManifestParseState) {
    pg_func!(json_manifest_finalize_version);
    let context: *mut JsonManifestParseContext = (*parse).context;
    let version: c_int;
    let mut ep: *mut c_char = null_mut();

    /* Assert(), which FRONTEND makes assert() */
    if ASSERT_CHECKING {
        assert!((*parse).saw_version_field);
    }

    /* Parse version. */
    version = strtoi64((*parse).manifest_version, &raw mut ep, 10) as c_int;
    if *ep != 0 {
        json_manifest_parse_failure(
            (*parse).context,
            c"manifest version not an integer".as_ptr().cast_mut(),
        );
    }

    if version != 1 && version != 2 {
        json_manifest_parse_failure(
            (*parse).context,
            c"unexpected manifest version".as_ptr().cast_mut(),
        );
    }

    /* Invoke the callback for version */
    (*context).version_cb.unwrap_unchecked()(context, version);
}

/*
 * Do additional parsing and sanity-checking of the system identifier, and
 * invoke the callback so that the caller can gets that detail and take actions
 * accordingly.
 */
unsafe fn json_manifest_finalize_system_identifier(parse: *mut JsonManifestParseState) {
    pg_func!(json_manifest_finalize_system_identifier);
    let context: *mut JsonManifestParseContext = (*parse).context;
    let system_identifier: uint64;
    let mut ep: *mut c_char = null_mut();

    /* Assert(), which FRONTEND makes assert() */
    if ASSERT_CHECKING {
        assert!(!(*parse).manifest_system_identifier.is_null());
    }

    /* Parse system identifier. */
    system_identifier = strtou64((*parse).manifest_system_identifier, &raw mut ep, 10);
    if *ep != 0 {
        json_manifest_parse_failure(
            (*parse).context,
            c"system identifier in manifest not an integer"
                .as_ptr()
                .cast_mut(),
        );
    }

    /* Invoke the callback for system identifier */
    (*context).system_identifier_cb.unwrap_unchecked()(context, system_identifier);
}

/*
 * Do additional parsing and sanity-checking of the details gathered for one
 * file, and invoke the per-file callback so that the caller gets those
 * details. This happens for each file when the corresponding JSON object is
 * completely parsed.
 */
unsafe fn json_manifest_finalize_file(parse: *mut JsonManifestParseState) {
    let context: *mut JsonManifestParseContext = (*parse).context;
    let size: uint64;
    let mut ep: *mut c_char = null_mut();
    let checksum_string_length: c_int;
    let mut checksum_type: pg_checksum_type = 0; /* uninitialized in the C */
    let checksum_length: c_int;
    let checksum_payload: *mut uint8;

    /* Pathname and size are required. */
    if (*parse).pathname.is_null() && (*parse).encoded_pathname.is_null() {
        json_manifest_parse_failure((*parse).context, c"missing path name".as_ptr().cast_mut());
    }
    if !(*parse).pathname.is_null() && !(*parse).encoded_pathname.is_null() {
        json_manifest_parse_failure(
            (*parse).context,
            c"both path name and encoded path name".as_ptr().cast_mut(),
        );
    }
    if (*parse).size.is_null() {
        json_manifest_parse_failure((*parse).context, c"missing size".as_ptr().cast_mut());
    }
    if (*parse).algorithm.is_null() && !(*parse).checksum.is_null() {
        json_manifest_parse_failure(
            (*parse).context,
            c"checksum without algorithm".as_ptr().cast_mut(),
        );
    }

    /* Decode encoded pathname, if that's what we have. */
    if !(*parse).encoded_pathname.is_null() {
        let encoded_length: c_int = strlen((*parse).encoded_pathname) as c_int;
        let raw_length: c_int = encoded_length / 2;

        (*parse).pathname = palloc(raw_length.wrapping_add(1) as Size).cast::<c_char>();
        if encoded_length % 2 != 0
            || !hexdecode_string(
                (*parse).pathname.cast::<uint8>(),
                (*parse).encoded_pathname,
                raw_length,
            )
        {
            json_manifest_parse_failure(
                (*parse).context,
                c"could not decode file name".as_ptr().cast_mut(),
            );
        }
        *(*parse).pathname.offset(raw_length as isize) = b'\0' as c_char;
        pfree((*parse).encoded_pathname.cast::<c_void>());
        (*parse).encoded_pathname = null_mut();
    }

    /* Parse size. */
    size = strtou64((*parse).size, &raw mut ep, 10);
    if *ep != 0 {
        json_manifest_parse_failure(
            (*parse).context,
            c"file size is not an integer".as_ptr().cast_mut(),
        );
    }

    /* Parse the checksum algorithm, if it's present. */
    if (*parse).algorithm.is_null() {
        checksum_type = CHECKSUM_TYPE_NONE;
    } else if !pg_checksum_parse_type((*parse).algorithm, &raw mut checksum_type) {
        (*context).error_cb.unwrap_unchecked()(
            context,
            c"unrecognized checksum algorithm: \"%s\"".as_ptr(),
            (*parse).algorithm,
        );
    }

    /* Parse the checksum payload, if it's present. */
    checksum_string_length = if (*parse).checksum.is_null() {
        0
    } else {
        strlen((*parse).checksum) as c_int
    };
    if checksum_string_length == 0 {
        checksum_length = 0;
        checksum_payload = null_mut();
    } else {
        checksum_length = checksum_string_length / 2;
        checksum_payload = palloc(checksum_length as Size).cast::<uint8>();
        if checksum_string_length % 2 != 0
            || !hexdecode_string(checksum_payload, (*parse).checksum, checksum_length)
        {
            (*context).error_cb.unwrap_unchecked()(
                context,
                c"invalid checksum for file \"%s\": \"%s\"".as_ptr(),
                (*parse).pathname,
                (*parse).checksum,
            );
        }
    }

    /* Invoke the callback with the details we've gathered. */
    (*context).per_file_cb.unwrap_unchecked()(
        context,
        (*parse).pathname,
        size,
        checksum_type,
        checksum_length,
        checksum_payload,
    );

    /* Free memory we no longer need. */
    if !(*parse).size.is_null() {
        pfree((*parse).size.cast::<c_void>());
        (*parse).size = null_mut();
    }
    if !(*parse).algorithm.is_null() {
        pfree((*parse).algorithm.cast::<c_void>());
        (*parse).algorithm = null_mut();
    }
    if !(*parse).checksum.is_null() {
        pfree((*parse).checksum.cast::<c_void>());
        (*parse).checksum = null_mut();
    }
}

/*
 * Do additional parsing and sanity-checking of the details gathered for one
 * WAL range, and invoke the per-WAL-range callback so that the caller gets
 * those details. This happens for each WAL range when the corresponding JSON
 * object is completely parsed.
 */
unsafe fn json_manifest_finalize_wal_range(parse: *mut JsonManifestParseState) {
    let context: *mut JsonManifestParseContext = (*parse).context;
    let tli: TimeLineID;
    let mut start_lsn: XLogRecPtr = 0; /* uninitialized in the C */
    let mut end_lsn: XLogRecPtr = 0; /* uninitialized in the C */
    let mut ep: *mut c_char = null_mut();

    /* Make sure all fields are present. */
    if (*parse).timeline.is_null() {
        json_manifest_parse_failure((*parse).context, c"missing timeline".as_ptr().cast_mut());
    }
    if (*parse).start_lsn.is_null() {
        json_manifest_parse_failure((*parse).context, c"missing start LSN".as_ptr().cast_mut());
    }
    if (*parse).end_lsn.is_null() {
        json_manifest_parse_failure((*parse).context, c"missing end LSN".as_ptr().cast_mut());
    }

    /* Parse timeline. */
    tli = strtoul((*parse).timeline, &raw mut ep, 10) as TimeLineID;
    if *ep != 0 {
        json_manifest_parse_failure(
            (*parse).context,
            c"timeline is not an integer".as_ptr().cast_mut(),
        );
    }
    if !parse_xlogrecptr(&raw mut start_lsn, (*parse).start_lsn) {
        json_manifest_parse_failure(
            (*parse).context,
            c"could not parse start LSN".as_ptr().cast_mut(),
        );
    }
    if !parse_xlogrecptr(&raw mut end_lsn, (*parse).end_lsn) {
        json_manifest_parse_failure(
            (*parse).context,
            c"could not parse end LSN".as_ptr().cast_mut(),
        );
    }

    /* Invoke the callback with the details we've gathered. */
    (*context).per_wal_range_cb.unwrap_unchecked()(context, tli, start_lsn, end_lsn);

    /* Free memory we no longer need. */
    if !(*parse).timeline.is_null() {
        pfree((*parse).timeline.cast::<c_void>());
        (*parse).timeline = null_mut();
    }
    if !(*parse).start_lsn.is_null() {
        pfree((*parse).start_lsn.cast::<c_void>());
        (*parse).start_lsn = null_mut();
    }
    if !(*parse).end_lsn.is_null() {
        pfree((*parse).end_lsn.cast::<c_void>());
        (*parse).end_lsn = null_mut();
    }
}

/*
 * Verify that the manifest checksum is correct.
 *
 * The last line of the manifest file is excluded from the manifest checksum,
 * because the last line is expected to contain the checksum that covers
 * the rest of the file.
 *
 * For an incremental parse, this will just be called on the last chunk of the
 * manifest, and the cryptohash context passed in. For a non-incremental
 * parse incr_ctx will be NULL.
 */
unsafe fn verify_manifest_checksum(
    parse: *mut JsonManifestParseState,
    buffer: *const c_char,
    size: usize,
    incr_ctx: *mut pg_cryptohash_ctx,
) {
    let context: *mut JsonManifestParseContext = (*parse).context;
    let mut i: usize;
    let mut number_of_newlines: usize = 0;
    let mut ultimate_newline: usize = 0;
    let mut penultimate_newline: usize = 0;
    let manifest_ctx: *mut pg_cryptohash_ctx;
    let mut manifest_checksum_actual: [uint8; PG_SHA256_DIGEST_LENGTH as usize] =
        [0; PG_SHA256_DIGEST_LENGTH as usize]; /* uninitialized in the C */
    let mut manifest_checksum_expected: [uint8; PG_SHA256_DIGEST_LENGTH as usize] =
        [0; PG_SHA256_DIGEST_LENGTH as usize]; /* uninitialized in the C */

    /* Find the last two newlines in the file. */
    i = 0;
    while i < size {
        if *buffer.add(i) == b'\n' as c_char {
            number_of_newlines += 1;
            penultimate_newline = ultimate_newline;
            ultimate_newline = i;
        }
        i += 1;
    }

    /*
     * Make sure that the last newline is right at the end, and that there are
     * at least two lines total. We need this to be true in order for the
     * following code, which computes the manifest checksum, to work properly.
     */
    if number_of_newlines < 2 {
        json_manifest_parse_failure(
            (*parse).context,
            c"expected at least 2 lines".as_ptr().cast_mut(),
        );
    }
    if ultimate_newline != size.wrapping_sub(1) {
        json_manifest_parse_failure(
            (*parse).context,
            c"last line not newline-terminated".as_ptr().cast_mut(),
        );
    }

    /* Checksum the rest. */
    if incr_ctx.is_null() {
        manifest_ctx = pg_cryptohash_create(PG_SHA256);
        if manifest_ctx.is_null() {
            (*context).error_cb.unwrap_unchecked()(context, c"out of memory".as_ptr());
        }
        if pg_cryptohash_init(manifest_ctx) < 0 {
            (*context).error_cb.unwrap_unchecked()(
                context,
                c"could not initialize checksum of manifest".as_ptr(),
            );
        }
    } else {
        manifest_ctx = incr_ctx;
    }
    if pg_cryptohash_update(
        manifest_ctx,
        buffer.cast::<uint8>(),
        penultimate_newline.wrapping_add(1),
    ) < 0
    {
        (*context).error_cb.unwrap_unchecked()(
            context,
            c"could not update checksum of manifest".as_ptr(),
        );
    }
    if pg_cryptohash_final(
        manifest_ctx,
        manifest_checksum_actual.as_mut_ptr(),
        size_of::<[uint8; PG_SHA256_DIGEST_LENGTH as usize]>(),
    ) < 0
    {
        (*context).error_cb.unwrap_unchecked()(
            context,
            c"could not finalize checksum of manifest".as_ptr(),
        );
    }

    /* Now verify it. */
    if (*parse).manifest_checksum.is_null() {
        (*context).error_cb.unwrap_unchecked()(
            (*parse).context,
            c"manifest has no checksum".as_ptr(),
        );
    }
    if strlen((*parse).manifest_checksum) != (PG_SHA256_DIGEST_LENGTH * 2) as usize
        || !hexdecode_string(
            manifest_checksum_expected.as_mut_ptr(),
            (*parse).manifest_checksum,
            PG_SHA256_DIGEST_LENGTH,
        )
    {
        (*context).error_cb.unwrap_unchecked()(
            context,
            c"invalid manifest checksum: \"%s\"".as_ptr(),
            (*parse).manifest_checksum,
        );
    }
    if memcmp(
        manifest_checksum_actual.as_ptr().cast::<c_void>(),
        manifest_checksum_expected.as_ptr().cast::<c_void>(),
        PG_SHA256_DIGEST_LENGTH as usize,
    ) != 0
    {
        (*context).error_cb.unwrap_unchecked()(context, c"manifest checksum mismatch".as_ptr());
    }
    pg_cryptohash_free(manifest_ctx);
}

/*
 * Report a parse error.
 *
 * This is intended to be used for fairly low-level failures that probably
 * shouldn't occur unless somebody has deliberately constructed a bad manifest,
 * or unless the server is generating bad manifests due to some bug. msg should
 * be a short string giving some hint as to what the problem is.
 */
/* (pg_noreturn in the C) */
unsafe fn json_manifest_parse_failure(
    context: *mut JsonManifestParseContext,
    msg: *mut c_char,
) -> ! {
    (*context).error_cb.unwrap_unchecked()(
        context,
        c"could not parse backup manifest: %s".as_ptr(),
        msg,
    );
    pg_unreachable();
}

/*
 * Convert a character which represents a hexadecimal digit to an integer.
 *
 * Returns -1 if the character is not a hexadecimal digit.
 */
unsafe fn hexdecode_char(c: c_char) -> c_int {
    if c >= b'0' as c_char && c <= b'9' as c_char {
        return c as c_int - b'0' as c_int;
    }
    if c >= b'a' as c_char && c <= b'f' as c_char {
        return c as c_int - b'a' as c_int + 10;
    }
    if c >= b'A' as c_char && c <= b'F' as c_char {
        return c as c_int - b'A' as c_int + 10;
    }

    -1
}

/*
 * Decode a hex string into a byte string, 2 hex chars per byte.
 *
 * Returns false if invalid characters are encountered; otherwise true.
 */
unsafe fn hexdecode_string(result: *mut uint8, input: *mut c_char, nbytes: c_int) -> bool {
    let mut i: c_int;

    i = 0;
    while i < nbytes {
        let n1: c_int = hexdecode_char(*input.offset((i * 2) as isize));
        let n2: c_int = hexdecode_char(*input.offset((i * 2 + 1) as isize));

        if n1 < 0 || n2 < 0 {
            return false;
        }
        *result.offset(i as isize) = (n1 * 16 + n2) as uint8;
        i += 1;
    }

    true
}

/*
 * Parse an XLogRecPtr expressed using the usual string format.
 */
unsafe fn parse_xlogrecptr(result: *mut XLogRecPtr, input: *mut c_char) -> bool {
    let mut hi: uint32 = 0; /* uninitialized in the C */
    let mut lo: uint32 = 0; /* uninitialized in the C */

    if sscanf(
        input,
        c"%X/%08X".as_ptr(),
        &raw mut hi as *mut c_uint,
        &raw mut lo as *mut c_uint,
    ) != 2
    {
        return false;
    }
    *result = ((hi as uint64) << 32) | lo as uint64;
    true
}
