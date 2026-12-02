/*-------------------------------------------------------------------------
 *
 * explain_state.rs
 *	  Code for initializing and accessing ExplainState objects
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994-5, Regents of the University of California
 *
 * In-core options have hard-coded fields inside ExplainState; e.g. if
 * the user writes EXPLAIN (BUFFERS) then ExplainState's "buffers" member
 * will be set to true. Extensions can also register options using
 * RegisterExtensionExplainOption; so that e.g. EXPLAIN (BICYCLE 'red')
 * will invoke a designated handler that knows what the legal values are
 * for the BICYCLE option. However, it's not enough for an extension to be
 * able to parse new options: it also needs a place to store the results
 * of that parsing, and an ExplainState has no 'bicycle' field.
 *
 * To solve this problem, an ExplainState can contain an array of opaque
 * pointers, one per extension. An extension can use GetExplainExtensionId
 * to acquire an integer ID to acquire an offset into this array that is
 * reserved for its exclusive use, and then use GetExplainExtensionState
 * and SetExplainExtensionState to read and write its own private state
 * within an ExplainState.
 *
 * Note that there is no requirement that the name of the option match
 * the name of the extension; e.g. a pg_explain_conveyance extension could
 * implement options for BICYCLE, MONORAIL, etc.
 *
 * IDENTIFICATION
 *	  src/backend/commands/explain_state.rs
 *
 * Ported from explain_state.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_long, c_uint, c_void};
use core::mem::{offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{errno, strcmp, strtol};
use pg_sys::*;

pg_check_decl!(NewExplainState());
pg_check_decl!(ParseExplainOptionList(_, _, _));
pg_check_decl!(GetExplainExtensionId(_));
pg_check_decl!(GetExplainExtensionState(_, _));
pg_check_decl!(SetExplainExtensionState(_, _, _));
pg_check_decl!(RegisterExtensionExplainOption(_, _, _));
pg_check_decl!(ApplyExtensionExplainOption(_, _, _));
pg_check_decl!(GUCCheckExplainExtensionOption(_, _, _));
pg_check_decl!(GUCCheckBooleanExplainOption(_, _, _));

/* Hook to perform additional EXPLAIN options validation */
#[unsafe(no_mangle)]
pub static mut explain_validate_options_hook: explain_validate_options_hook_type = None;

/* the hook variable has the type commands/explain_state.h declares for it */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut explain_validate_options_hook_type; 2] = [
            &raw mut pg_sys::explain_validate_options_hook,
            &raw mut explain_validate_options_hook,
        ];
    }
};

#[repr(C)]
#[derive(Copy, Clone)]
struct ExplainExtensionOption {
    option_name: *const c_char,
    option_handler: ExplainOptionHandler,
    guc_check_handler: ExplainOptionGUCCheckHandler,
}

/* layout as the C compiler gives it (sizeof, offsetof) */
const _: () = assert!(size_of::<ExplainExtensionOption>() == 24);
const _: () = assert!(offset_of!(ExplainExtensionOption, option_name) == 0);
const _: () = assert!(offset_of!(ExplainExtensionOption, option_handler) == 8);
const _: () = assert!(offset_of!(ExplainExtensionOption, guc_check_handler) == 16);

static mut ExplainExtensionNameArray: *mut *const c_char = null_mut();
static mut ExplainExtensionNamesAssigned: c_int = 0;
static mut ExplainExtensionNamesAllocated: c_int = 0;

static mut ExplainExtensionOptionArray: *mut ExplainExtensionOption = null_mut();
static mut ExplainExtensionOptionsAssigned: c_int = 0;
static mut ExplainExtensionOptionsAllocated: c_int = 0;

/*
 * Create a new ExplainState struct initialized with default options.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn NewExplainState() -> *mut ExplainState {
    let es: *mut ExplainState = palloc0_object::<ExplainState>();

    /* Set default options (most fields can be left as zeroes). */
    (*es).costs = true;
    /* Prepare output buffer. */
    (*es).str_ = makeStringInfo();

    es
}

/*
 * Parse a list of EXPLAIN options and update an ExplainState accordingly.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ParseExplainOptionList(
    es: *mut ExplainState,
    options: *mut List,
    pstate: *mut ParseState,
) {
    pg_func!(ParseExplainOptionList);

    let mut lc: *mut ListCell;
    let mut timing_set: bool = false;
    let mut buffers_set: bool = false;
    let mut summary_set: bool = false;

    /* Parse options list. */
    foreach!(lc, options, {
        let opt: *mut DefElem = *lfirst(lc) as *mut DefElem;

        if strcmp((*opt).defname, c"analyze".as_ptr()) == 0 {
            (*es).analyze = defGetBoolean(opt);
        } else if strcmp((*opt).defname, c"verbose".as_ptr()) == 0 {
            (*es).verbose = defGetBoolean(opt);
        } else if strcmp((*opt).defname, c"costs".as_ptr()) == 0 {
            (*es).costs = defGetBoolean(opt);
        } else if strcmp((*opt).defname, c"buffers".as_ptr()) == 0 {
            buffers_set = true;
            (*es).buffers = defGetBoolean(opt);
        } else if strcmp((*opt).defname, c"wal".as_ptr()) == 0 {
            (*es).wal = defGetBoolean(opt);
        } else if strcmp((*opt).defname, c"settings".as_ptr()) == 0 {
            (*es).settings = defGetBoolean(opt);
        } else if strcmp((*opt).defname, c"generic_plan".as_ptr()) == 0 {
            (*es).generic = defGetBoolean(opt);
        } else if strcmp((*opt).defname, c"timing".as_ptr()) == 0 {
            timing_set = true;
            (*es).timing = defGetBoolean(opt);
        } else if strcmp((*opt).defname, c"summary".as_ptr()) == 0 {
            summary_set = true;
            (*es).summary = defGetBoolean(opt);
        } else if strcmp((*opt).defname, c"memory".as_ptr()) == 0 {
            (*es).memory = defGetBoolean(opt);
        } else if strcmp((*opt).defname, c"serialize".as_ptr()) == 0 {
            if !(*opt).arg.is_null() {
                let p: *mut c_char = defGetString(opt);

                if strcmp(p, c"off".as_ptr()) == 0 || strcmp(p, c"none".as_ptr()) == 0 {
                    (*es).serialize = EXPLAIN_SERIALIZE_NONE;
                } else if strcmp(p, c"text".as_ptr()) == 0 {
                    (*es).serialize = EXPLAIN_SERIALIZE_TEXT;
                } else if strcmp(p, c"binary".as_ptr()) == 0 {
                    (*es).serialize = EXPLAIN_SERIALIZE_BINARY;
                } else {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                        errmsg!(
                            "unrecognized value for %s option \"%s\": \"%s\"",
                            c"EXPLAIN".as_ptr(),
                            (*opt).defname,
                            p
                        ),
                        parser_errposition(pstate, (*opt).location)
                    );
                }
            } else {
                /* SERIALIZE without an argument is taken as 'text' */
                (*es).serialize = EXPLAIN_SERIALIZE_TEXT;
            }
        } else if strcmp((*opt).defname, c"format".as_ptr()) == 0 {
            let p: *mut c_char = defGetString(opt);

            if strcmp(p, c"text".as_ptr()) == 0 {
                (*es).format = EXPLAIN_FORMAT_TEXT;
            } else if strcmp(p, c"xml".as_ptr()) == 0 {
                (*es).format = EXPLAIN_FORMAT_XML;
            } else if strcmp(p, c"json".as_ptr()) == 0 {
                (*es).format = EXPLAIN_FORMAT_JSON;
            } else if strcmp(p, c"yaml".as_ptr()) == 0 {
                (*es).format = EXPLAIN_FORMAT_YAML;
            } else {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_INVALID_PARAMETER_VALUE),
                    errmsg!(
                        "unrecognized value for %s option \"%s\": \"%s\"",
                        c"EXPLAIN".as_ptr(),
                        (*opt).defname,
                        p
                    ),
                    parser_errposition(pstate, (*opt).location)
                );
            }
        } else if strcmp((*opt).defname, c"io".as_ptr()) == 0 {
            (*es).io = defGetBoolean(opt);
        } else if !ApplyExtensionExplainOption(es, opt, pstate) {
            ereport!(
                ERROR,
                errcode(ERRCODE_SYNTAX_ERROR),
                errmsg!(
                    "unrecognized %s option \"%s\"",
                    c"EXPLAIN".as_ptr(),
                    (*opt).defname
                ),
                parser_errposition(pstate, (*opt).location)
            );
        }
    });

    /* check that WAL is used with EXPLAIN ANALYZE */
    if (*es).wal && !(*es).analyze {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("EXPLAIN option %s requires ANALYZE", c"WAL".as_ptr())
        );
    }

    /* if the timing was not set explicitly, set default value */
    (*es).timing = if timing_set {
        (*es).timing
    } else {
        (*es).analyze
    };

    /* if the buffers was not set explicitly, set default value */
    (*es).buffers = if buffers_set {
        (*es).buffers
    } else {
        (*es).analyze
    };

    /* check that timing is used with EXPLAIN ANALYZE */
    if (*es).timing && !(*es).analyze {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("EXPLAIN option %s requires ANALYZE", c"TIMING".as_ptr())
        );
    }

    /* check that IO is used with EXPLAIN ANALYZE */
    if (*es).io && !(*es).analyze {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("EXPLAIN option %s requires ANALYZE", c"IO".as_ptr())
        );
    }

    /* check that serialize is used with EXPLAIN ANALYZE */
    if (*es).serialize != EXPLAIN_SERIALIZE_NONE && !(*es).analyze {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("EXPLAIN option %s requires ANALYZE", c"SERIALIZE".as_ptr())
        );
    }

    /* check that GENERIC_PLAN is not used with EXPLAIN ANALYZE */
    if (*es).generic && (*es).analyze {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!(
                "%s options %s and %s cannot be used together",
                c"EXPLAIN".as_ptr(),
                c"ANALYZE".as_ptr(),
                c"GENERIC_PLAN".as_ptr()
            )
        );
    }

    /* if the summary was not set explicitly, set default value */
    (*es).summary = if summary_set {
        (*es).summary
    } else {
        (*es).analyze
    };

    /* plugin specific option validation */
    if (&raw const explain_validate_options_hook).read().is_some() {
        (&raw const explain_validate_options_hook)
            .read()
            .unwrap_unchecked()(es, options, pstate);
    }
}

/*
 * Map the name of an EXPLAIN extension to an integer ID.
 *
 * Within the lifetime of a particular backend, the same name will be mapped
 * to the same ID every time. IDs are not stable across backends. Use the ID
 * that you get from this function to call GetExplainExtensionState and
 * SetExplainExtensionState.
 *
 * extension_name is assumed to be a constant string or allocated in storage
 * that will never be freed.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetExplainExtensionId(extension_name: *const c_char) -> c_int {
    /* Search for an existing extension by this name; if found, return ID. */
    let mut i: c_int = 0;
    while i < ExplainExtensionNamesAssigned {
        if strcmp(
            *ExplainExtensionNameArray.offset(i as isize),
            extension_name,
        ) == 0
        {
            return i;
        }
        i += 1;
    }

    /* If there is no array yet, create one. */
    if ExplainExtensionNameArray.is_null() {
        ExplainExtensionNamesAllocated = 16;
        ExplainExtensionNameArray = MemoryContextAlloc(
            TopMemoryContext,
            (ExplainExtensionNamesAllocated as usize).wrapping_mul(size_of::<*mut c_char>()),
        ) as *mut *const c_char;
    }

    /* If there's an array but it's currently full, expand it. */
    if ExplainExtensionNamesAssigned >= ExplainExtensionNamesAllocated {
        let i: c_int =
            pg_nextpower2_32(ExplainExtensionNamesAssigned.wrapping_add(1) as uint32) as c_int;

        ExplainExtensionNameArray = repalloc(
            ExplainExtensionNameArray as *mut c_void,
            (i as usize).wrapping_mul(size_of::<*mut c_char>()),
        ) as *mut *const c_char;
        ExplainExtensionNamesAllocated = i;
    }

    /* Assign and return new ID. */
    *ExplainExtensionNameArray.offset(ExplainExtensionNamesAssigned as isize) = extension_name;
    let result: c_int = ExplainExtensionNamesAssigned;
    ExplainExtensionNamesAssigned = ExplainExtensionNamesAssigned.wrapping_add(1);
    result
}

/*
 * Get extension-specific state from an ExplainState.
 *
 * See comments for SetExplainExtensionState, below.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GetExplainExtensionState(
    es: *mut ExplainState,
    extension_id: c_int,
) -> *mut c_void {
    Assert!(extension_id >= 0);

    if extension_id >= (*es).extension_state_allocated {
        return null_mut();
    }

    *(*es).extension_state.offset(extension_id as isize)
}

/*
 * Store extension-specific state into an ExplainState.
 *
 * To use this function, first obtain an integer extension_id using
 * GetExplainExtensionId. Then use this function to store an opaque pointer
 * in the ExplainState. Later, you can retrieve the opaque pointer using
 * GetExplainExtensionState.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn SetExplainExtensionState(
    es: *mut ExplainState,
    extension_id: c_int,
    opaque: *mut c_void,
) {
    Assert!(extension_id >= 0);

    /* If there is no array yet, create one. */
    if (*es).extension_state.is_null() {
        /* Max(16, ...) compares and yields in unsigned int, as the C's does */
        (*es).extension_state_allocated = Max(
            16 as c_uint,
            pg_nextpower2_32(extension_id.wrapping_add(1) as uint32),
        ) as c_int;
        (*es).extension_state = palloc0(
            ((*es).extension_state_allocated as usize).wrapping_mul(size_of::<*mut c_void>()),
        ) as *mut *mut c_void;
    }

    /* If there's an array but it's currently full, expand it. */
    if extension_id >= (*es).extension_state_allocated {
        let i: c_int;

        i = pg_nextpower2_32(extension_id.wrapping_add(1) as uint32) as c_int;
        (*es).extension_state = repalloc0_array::<*mut c_void>(
            (*es).extension_state,
            (*es).extension_state_allocated as Size,
            i as Size,
        );
        (*es).extension_state_allocated = i;
    }

    *(*es).extension_state.offset(extension_id as isize) = opaque;
}

/*
 * Register a new EXPLAIN option.
 *
 * option_name is assumed to be a constant string or allocated in storage
 * that will never be freed.
 *
 * When option_name is used as an EXPLAIN option, handler will be called and
 * should update the ExplainState passed to it. See comments at top of file
 * for a more detailed explanation.
 *
 * guc_check_handler is a function that can be safely called from a
 * GUC check hook to validate a proposed value for a custom EXPLAIN option.
 * Boolean-valued options can pass GUCCheckBooleanExplainOption. See the
 * comments for GUCCheckBooleanExplainOption for further information on
 * how a guc_check_handler should behave.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn RegisterExtensionExplainOption(
    option_name: *const c_char,
    handler: ExplainOptionHandler,
    guc_check_handler: ExplainOptionGUCCheckHandler,
) {
    let exopt: *mut ExplainExtensionOption;

    Assert!(handler.is_some());
    Assert!(guc_check_handler.is_some());

    /* Search for an existing option by this name; if found, update handler. */
    let mut i: c_int = 0;
    while i < ExplainExtensionOptionsAssigned {
        if strcmp(
            (*ExplainExtensionOptionArray.offset(i as isize)).option_name,
            option_name,
        ) == 0
        {
            exopt = ExplainExtensionOptionArray.offset(i as isize);

            (*exopt).option_handler = handler;
            (*exopt).guc_check_handler = guc_check_handler;
            return;
        }
        i += 1;
    }

    /* If there is no array yet, create one. */
    if ExplainExtensionOptionArray.is_null() {
        ExplainExtensionOptionsAllocated = 16;
        ExplainExtensionOptionArray = MemoryContextAlloc(
            TopMemoryContext,
            (ExplainExtensionOptionsAllocated as usize)
                .wrapping_mul(size_of::<ExplainExtensionOption>()),
        ) as *mut ExplainExtensionOption;
    }

    /* If there's an array but it's currently full, expand it. */
    if ExplainExtensionOptionsAssigned >= ExplainExtensionOptionsAllocated {
        let i: c_int =
            pg_nextpower2_32(ExplainExtensionOptionsAssigned.wrapping_add(1) as uint32) as c_int;

        ExplainExtensionOptionArray = repalloc(
            ExplainExtensionOptionArray as *mut c_void,
            (i as usize).wrapping_mul(size_of::<ExplainExtensionOption>()),
        ) as *mut ExplainExtensionOption;
        ExplainExtensionOptionsAllocated = i;
    }

    /* Assign and return new ID. */
    exopt = ExplainExtensionOptionArray.offset(ExplainExtensionOptionsAssigned as isize);
    ExplainExtensionOptionsAssigned = ExplainExtensionOptionsAssigned.wrapping_add(1);
    (*exopt).option_name = option_name;
    (*exopt).option_handler = handler;
    (*exopt).guc_check_handler = guc_check_handler;
}

/*
 * Apply an EXPLAIN option registered by an extension.
 *
 * If no extension has registered the named option, returns false. Otherwise,
 * calls the appropriate handler function and then returns true.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ApplyExtensionExplainOption(
    es: *mut ExplainState,
    opt: *mut DefElem,
    pstate: *mut ParseState,
) -> bool {
    let mut i: c_int = 0;
    while i < ExplainExtensionOptionsAssigned {
        if strcmp(
            (*ExplainExtensionOptionArray.offset(i as isize)).option_name,
            (*opt).defname,
        ) == 0
        {
            (*ExplainExtensionOptionArray.offset(i as isize))
                .option_handler
                .unwrap_unchecked()(es, opt, pstate);
            return true;
        }
        i += 1;
    }

    false
}

/*
 * Determine whether an EXPLAIN extension option will be accepted without
 * error. Returns true if so, and false if not. See the comments for
 * GUCCheckBooleanExplainOption for more details.
 *
 * The caller need not know that the option_name is valid; this function
 * will indicate that the option is unrecognized if that is the case.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GUCCheckExplainExtensionOption(
    option_name: *const c_char,
    option_value: *const c_char,
    option_type: NodeTag,
) -> bool {
    let mut i: c_int = 0;
    while i < ExplainExtensionOptionsAssigned {
        let exopt: *mut ExplainExtensionOption = ExplainExtensionOptionArray.offset(i as isize);

        if strcmp((*exopt).option_name, option_name) == 0 {
            return (*exopt).guc_check_handler.unwrap_unchecked()(
                option_name,
                option_value,
                option_type,
            );
        }
        i += 1;
    }

    /* Unrecognized option name. */
    GUC_check_errmsg!(
        "unrecognized %s option \"%s\"",
        c"EXPLAIN".as_ptr(),
        option_name
    );
    false
}

/*
 * guc_check_handler for Boolean-valued EXPLAIN extension options.
 *
 * After receiving a "true" value from this or any other GUC check handler
 * for an EXPLAIN extension option, the caller is entitled to assume that
 * a suitably constructed DefElem passed to the main option handler will
 * not cause an error. To construct this DefElem, the caller should set
 * the DefElem's defname to option_name. If option_value is NULL, arg
 * should be NULL. Otherwise, arg should be of the type given by
 * option_type, with option_value as the associated value. The only option
 * types that should be passed are T_String, T_Float, and T_Integer; in
 * the last case, the caller will need to perform a string-to-integer
 * conversion.
 *
 * A guc_check_handler should not throw an error, and should not allocate
 * memory.  If it returns false to indicate that the option_value is not
 * acceptable, it may use GUC_check_errmsg(), GUC_check_errdetail(), etc.
 * to clarify the nature of the problem.
 *
 * Since we're concerned with Boolean options here, the logic below must
 * exactly match the semantics of defGetBoolean.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GUCCheckBooleanExplainOption(
    option_name: *const c_char,
    option_value: *const c_char,
    option_type: NodeTag,
) -> bool {
    let mut valid: bool = false;

    if option_value.is_null() {
        /* defGetBoolean treats no argument as valid */
        valid = true;
    } else if option_type == T_String {
        /* defGetBoolean accepts exactly these string values */
        if pg_strcasecmp(option_value, c"true".as_ptr()) == 0
            || pg_strcasecmp(option_value, c"false".as_ptr()) == 0
            || pg_strcasecmp(option_value, c"on".as_ptr()) == 0
            || pg_strcasecmp(option_value, c"off".as_ptr()) == 0
        {
            valid = true;
        }
    } else if option_type == T_Integer {
        let value: c_long;
        /* uninitialized in the C; filled in by the callee */
        let mut end: *mut c_char = null_mut();

        /*
         * defGetBoolean accepts only 0 and 1, but those can be spelled in
         * various ways (e.g. 01, 0x01).
         */
        *errno() = 0;
        value = strtol(option_value, &raw mut end, 0);
        if *errno() == 0
            && *end == b'\0' as c_char
            && !core::ptr::eq(end.cast_const(), option_value)
            && value == value as c_int as c_long
            && (value == 0 || value == 1)
        {
            valid = true;
        }
    }

    if !valid {
        GUC_check_errmsg!(
            "%s option \"%s\" requires a Boolean value",
            c"EXPLAIN".as_ptr(),
            option_name
        );
        return false;
    }

    true
}
