/*-------------------------------------------------------------------------
 *
 * pg_dependencies.rs
 *		pg_dependencies data type support.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/utils/adt/pg_dependencies.rs
 *
 * Ported from pg_dependencies.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_double, c_int, c_uint, c_void};
use core::mem::{MaybeUninit, offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{strcmp, strlen};
use pg_sys::*;

pg_check_decl!(pg_dependencies_in(_));
pg_check_decl!(pg_dependencies_out(_));
pg_check_decl!(pg_dependencies_recv(_));
pg_check_decl!(pg_dependencies_send(_));

/*
 * typedef enum { ... } DependenciesSemanticState;
 *
 * The enumerators are written as constants of the enum's type, which is
 * unsigned int (no enumerator is negative), as bindgen writes C enums.
 */
type DependenciesSemanticState = c_uint;
const DEPS_EXPECT_START: DependenciesSemanticState = 0;
const DEPS_EXPECT_ITEM: DependenciesSemanticState = 1;
const DEPS_EXPECT_KEY: DependenciesSemanticState = 2;
const DEPS_EXPECT_ATTNUM_LIST: DependenciesSemanticState = 3;
const DEPS_EXPECT_ATTNUM: DependenciesSemanticState = 4;
const DEPS_EXPECT_DEPENDENCY: DependenciesSemanticState = 5;
const DEPS_EXPECT_DEGREE: DependenciesSemanticState = 6;
const DEPS_PARSE_COMPLETE: DependenciesSemanticState = 7;

#[repr(C)]
struct DependenciesParseState {
    str: *const c_char,
    state: DependenciesSemanticState,

    dependency_list: *mut List,
    escontext: *mut Node,

    found_attributes: bool, /* Item has an attributes key */
    found_dependency: bool, /* Item has an dependency key */
    found_degree: bool,     /* Item has degree key */
    attnum_list: *mut List, /* Accumulated attribute numbers */
    dependency: AttrNumber,
    degree: c_double,
}

/*
 * dep->attributes, the flexible array member of MVDependency, as a pointer
 * to its first element.
 */
#[inline(always)]
unsafe fn dep_attributes(dep: *const MVDependency) -> *mut AttrNumber {
    (&raw const (*dep).attributes)
        .cast::<AttrNumber>()
        .cast_mut()
}

/*
 * mvdeps->deps, the flexible array member of MVDependencies, as a pointer
 * to its first element.
 */
#[inline(always)]
unsafe fn mvdeps_deps(mvdeps: *mut MVDependencies) -> *mut *mut MVDependency {
    (&raw mut (*mvdeps).deps).cast::<*mut MVDependency>()
}

/*
 * Invoked at the start of each MVDependency object.
 *
 * The entire JSON document should be one array of MVDependency objects.
 *
 * If we are anywhere else in the document, it's an error.
 */
/* Called through JsonSemAction: hence the C ABI. */
unsafe extern "C" fn dependencies_object_start(state: *mut c_void) -> JsonParseErrorType {
    pg_func!(dependencies_object_start);
    let parse: *mut DependenciesParseState = state as *mut DependenciesParseState;

    match (*parse).state {
        DEPS_EXPECT_ITEM => {
            /* Now we expect to see attributes/dependency/degree keys */
            (*parse).state = DEPS_EXPECT_KEY;
            return JSON_SUCCESS;
        }

        DEPS_EXPECT_START => {
            /* pg_dependencies must begin with a '[' */
            errsave!(
                (*parse).escontext,
                errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                errmsg!("malformed pg_dependencies: \"%s\"", (*parse).str),
                errdetail!("Initial element must be an array.")
            );
        }

        DEPS_EXPECT_KEY => {
            /* In an object, expecting key */
            errsave!(
                (*parse).escontext,
                errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                errmsg!("malformed pg_dependencies: \"%s\"", (*parse).str),
                errdetail!("A key was expected.")
            );
        }

        DEPS_EXPECT_ATTNUM_LIST => {
            /* Just followed an "attributes": key */
            errsave!(
                (*parse).escontext,
                errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                errmsg!("malformed pg_dependencies: \"%s\"", (*parse).str),
                errdetail!(
                    "Value of \"%s\" must be an array of attribute numbers.",
                    PG_DEPENDENCIES_KEY_ATTRIBUTES
                )
            );
        }

        DEPS_EXPECT_ATTNUM => {
            /* In an attribute number list, expect only scalar integers */
            errsave!(
                (*parse).escontext,
                errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                errmsg!("malformed pg_dependencies: \"%s\"", (*parse).str),
                errdetail!("Attribute lists can only contain attribute numbers.")
            );
        }

        DEPS_EXPECT_DEPENDENCY => {
            /* Just followed a "dependency" key */
            errsave!(
                (*parse).escontext,
                errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                errmsg!("malformed pg_dependencies: \"%s\"", (*parse).str),
                errdetail!(
                    "Value of \"%s\" must be an integer.",
                    PG_DEPENDENCIES_KEY_DEPENDENCY
                )
            );
        }

        DEPS_EXPECT_DEGREE => {
            /* Just followed a "degree" key */
            errsave!(
                (*parse).escontext,
                errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                errmsg!("malformed pg_dependencies: \"%s\"", (*parse).str),
                errdetail!(
                    "Value of \"%s\" must be an integer.",
                    PG_DEPENDENCIES_KEY_DEGREE
                )
            );
        }

        _ => {
            elog!(
                ERROR,
                "object start of \"%s\" found in unexpected parse state: %d.",
                c"pg_dependencies",
                (*parse).state as c_int
            );
        }
    }

    JSON_SEM_ACTION_FAILED
}

/*
 * Invoked at the end of an object.
 *
 * Handle the end of an MVDependency object's JSON representation.
 */
/* Called through JsonSemAction: hence the C ABI. */
unsafe extern "C" fn dependencies_object_end(state: *mut c_void) -> JsonParseErrorType {
    pg_func!(dependencies_object_end);
    let parse: *mut DependenciesParseState = state as *mut DependenciesParseState;

    let dep: *mut MVDependency;

    #[allow(unused_assignments)] /* the C initializes it, then assigns it */ let mut natts: c_int =
        0;

    if (*parse).state != DEPS_EXPECT_KEY {
        elog!(
            ERROR,
            "object end of \"%s\" found in unexpected parse state: %d.",
            c"pg_dependencies",
            (*parse).state as c_int
        );
    }

    if !(*parse).found_attributes {
        errsave!(
            (*parse).escontext,
            errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
            errmsg!("malformed pg_dependencies: \"%s\"", (*parse).str),
            errdetail!(
                "Item must contain \"%s\" key.",
                PG_DEPENDENCIES_KEY_ATTRIBUTES
            )
        );
        return JSON_SEM_ACTION_FAILED;
    }

    if !(*parse).found_dependency {
        errsave!(
            (*parse).escontext,
            errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
            errmsg!("malformed pg_dependencies: \"%s\"", (*parse).str),
            errdetail!(
                "Item must contain \"%s\" key.",
                PG_DEPENDENCIES_KEY_DEPENDENCY
            )
        );
        return JSON_SEM_ACTION_FAILED;
    }

    if !(*parse).found_degree {
        errsave!(
            (*parse).escontext,
            errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
            errmsg!("malformed pg_dependencies: \"%s\"", (*parse).str),
            errdetail!("Item must contain \"%s\" key.", PG_DEPENDENCIES_KEY_DEGREE)
        );
        return JSON_SEM_ACTION_FAILED;
    }

    /*
     * We need at least one attribute number in a dependencies item, anything
     * less is malformed.
     */
    natts = list_length((*parse).attnum_list);
    if (natts < 1) || (natts > (STATS_MAX_DIMENSIONS - 1)) {
        errsave!(
            (*parse).escontext,
            errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
            errmsg!("malformed pg_dependencies: \"%s\"", (*parse).str),
            errdetail!(
                "The \"%s\" key must contain an array of at least %d and no more than %d elements.",
                PG_DEPENDENCIES_KEY_ATTRIBUTES,
                1,
                STATS_MAX_DIMENSIONS - 1
            )
        );
        return JSON_SEM_ACTION_FAILED;
    }

    /*
     * Allocate enough space for the dependency, the attribute numbers in the
     * list and the final attribute number for the dependency.
     */
    /*
     * natts + 1 is an int (at most STATS_MAX_DIMENSIONS here), converted to
     * size_t for the multiplication.
     */
    dep = palloc0(
        offset_of!(MVDependency, attributes)
            .wrapping_add(((natts + 1) as usize).wrapping_mul(size_of::<AttrNumber>())),
    ) as *mut MVDependency;
    /* the int is converted to AttrNumber by the assignment */
    (*dep).nattributes = (natts + 1) as AttrNumber;

    *dep_attributes(dep).offset(natts as isize) = (*parse).dependency;
    (*dep).degree = (*parse).degree;

    /*
     * Assign attribute numbers to the attributes array, comparing each one
     * against the dependency attribute to ensure that there are no matches.
     */
    let mut i: c_int = 0;
    while i < natts {
        *dep_attributes(dep).offset(i as isize) =
            list_nth_int((*parse).attnum_list, i) as AttrNumber;
        if *dep_attributes(dep).offset(i as isize) == (*parse).dependency {
            errsave!(
                (*parse).escontext,
                errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                errmsg!("malformed pg_dependencies: \"%s\"", (*parse).str),
                errdetail!(
                    "Item \"%s\" with value %d has been found in the \"%s\" list.",
                    PG_DEPENDENCIES_KEY_DEPENDENCY,
                    (*parse).dependency as c_int,
                    PG_DEPENDENCIES_KEY_ATTRIBUTES
                )
            );
            return JSON_SEM_ACTION_FAILED;
        }
        i += 1;
    }

    (*parse).dependency_list = lappend((*parse).dependency_list, dep as *mut c_void);

    /*
     * Reset dependency item state variables to look for the next
     * MVDependency.
     */
    list_free((*parse).attnum_list);
    (*parse).attnum_list = NIL;
    (*parse).dependency = 0;
    (*parse).degree = 0.0;
    (*parse).found_attributes = false;
    (*parse).found_dependency = false;
    (*parse).found_degree = false;
    (*parse).state = DEPS_EXPECT_ITEM;

    JSON_SUCCESS
}

/*
 * Invoked at the start of an array.
 *
 * Dependency input format does not have arrays, so any array elements
 * encountered are an error.
 */
/* Called through JsonSemAction: hence the C ABI. */
unsafe extern "C" fn dependencies_array_start(state: *mut c_void) -> JsonParseErrorType {
    pg_func!(dependencies_array_start);
    let parse: *mut DependenciesParseState = state as *mut DependenciesParseState;

    match (*parse).state {
        DEPS_EXPECT_ATTNUM_LIST => {
            (*parse).state = DEPS_EXPECT_ATTNUM;
        }
        DEPS_EXPECT_START => {
            (*parse).state = DEPS_EXPECT_ITEM;
        }
        _ => {
            errsave!(
                (*parse).escontext,
                errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                errmsg!("malformed pg_dependencies: \"%s\"", (*parse).str),
                errdetail!("Array has been found at an unexpected location.")
            );
            return JSON_SEM_ACTION_FAILED;
        }
    }

    JSON_SUCCESS
}

/*
 * Invoked at the end of an array.
 *
 * Either the end of an attribute number list or the whole object.
 */
/* Called through JsonSemAction: hence the C ABI. */
unsafe extern "C" fn dependencies_array_end(state: *mut c_void) -> JsonParseErrorType {
    pg_func!(dependencies_array_end);
    let parse: *mut DependenciesParseState = state as *mut DependenciesParseState;

    match (*parse).state {
        DEPS_EXPECT_ATTNUM => {
            if list_length((*parse).attnum_list) > 0 {
                (*parse).state = DEPS_EXPECT_KEY;
                return JSON_SUCCESS;
            }

            errsave!(
                (*parse).escontext,
                errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                errmsg!("malformed pg_dependencies: \"%s\"", (*parse).str),
                errdetail!(
                    "The \"%s\" key must be a non-empty array.",
                    PG_DEPENDENCIES_KEY_ATTRIBUTES
                )
            );
        }

        DEPS_EXPECT_ITEM => {
            if list_length((*parse).dependency_list) > 0 {
                (*parse).state = DEPS_PARSE_COMPLETE;
                return JSON_SUCCESS;
            }

            errsave!(
                (*parse).escontext,
                errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                errmsg!("malformed pg_dependencies: \"%s\"", (*parse).str),
                errdetail!("Item array cannot be empty.")
            );
        }

        _ => {
            /*
             * This can only happen if a case was missed in
             * dependencies_array_start().
             */
            elog!(
                ERROR,
                "array end of \"%s\" found in unexpected parse state: %d.",
                c"pg_dependencies",
                (*parse).state as c_int
            );
        }
    }
    JSON_SEM_ACTION_FAILED
}

/*
 * Invoked at the start of a key/value field.
 *
 * The valid keys for the MVDependency object are:
 *   - attributes
 *   - dependency
 *   - degree
 */
/* Called through JsonSemAction: hence the C ABI. */
unsafe extern "C" fn dependencies_object_field_start(
    state: *mut c_void,
    fname: *mut c_char,
    #[allow(unused_variables)] isnull: bool,
) -> JsonParseErrorType {
    pg_func!(dependencies_object_field_start);
    let parse: *mut DependenciesParseState = state as *mut DependenciesParseState;

    if strcmp(fname, PG_DEPENDENCIES_KEY_ATTRIBUTES.as_ptr()) == 0 {
        if (*parse).found_attributes {
            errsave!(
                (*parse).escontext,
                errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                errmsg!("malformed pg_dependencies: \"%s\"", (*parse).str),
                errdetail!(
                    "Multiple \"%s\" keys are not allowed.",
                    PG_DEPENDENCIES_KEY_ATTRIBUTES
                )
            );
            return JSON_SEM_ACTION_FAILED;
        }

        (*parse).found_attributes = true;
        (*parse).state = DEPS_EXPECT_ATTNUM_LIST;
        return JSON_SUCCESS;
    }

    if strcmp(fname, PG_DEPENDENCIES_KEY_DEPENDENCY.as_ptr()) == 0 {
        if (*parse).found_dependency {
            errsave!(
                (*parse).escontext,
                errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                errmsg!("malformed pg_dependencies: \"%s\"", (*parse).str),
                errdetail!(
                    "Multiple \"%s\" keys are not allowed.",
                    PG_DEPENDENCIES_KEY_DEPENDENCY
                )
            );
            return JSON_SEM_ACTION_FAILED;
        }

        (*parse).found_dependency = true;
        (*parse).state = DEPS_EXPECT_DEPENDENCY;
        return JSON_SUCCESS;
    }

    if strcmp(fname, PG_DEPENDENCIES_KEY_DEGREE.as_ptr()) == 0 {
        if (*parse).found_degree {
            errsave!(
                (*parse).escontext,
                errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                errmsg!("malformed pg_dependencies: \"%s\"", (*parse).str),
                errdetail!(
                    "Multiple \"%s\" keys are not allowed.",
                    PG_DEPENDENCIES_KEY_DEGREE
                )
            );
            return JSON_SEM_ACTION_FAILED;
        }

        (*parse).found_degree = true;
        (*parse).state = DEPS_EXPECT_DEGREE;
        return JSON_SUCCESS;
    }

    errsave!(
        (*parse).escontext,
        errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
        errmsg!("malformed pg_dependencies: \"%s\"", (*parse).str),
        errdetail!(
            "Only allowed keys are \"%s\", \"%s\", and \"%s\".",
            PG_DEPENDENCIES_KEY_ATTRIBUTES,
            PG_DEPENDENCIES_KEY_DEPENDENCY,
            PG_DEPENDENCIES_KEY_DEGREE
        )
    );
    JSON_SEM_ACTION_FAILED
}

/*
 * Invoked at the start of an array element.
 *
 * pg_dependencies input format does not have arrays, so any array elements
 * encountered are an error.
 */
/* Called through JsonSemAction: hence the C ABI. */
unsafe extern "C" fn dependencies_array_element_start(
    state: *mut c_void,
    isnull: bool,
) -> JsonParseErrorType {
    pg_func!(dependencies_array_element_start);
    let parse: *mut DependenciesParseState = state as *mut DependenciesParseState;

    match (*parse).state {
        DEPS_EXPECT_ATTNUM => {
            if !isnull {
                return JSON_SUCCESS;
            }

            errsave!(
                (*parse).escontext,
                errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                errmsg!("malformed pg_dependencies: \"%s\"", (*parse).str),
                errdetail!("Attribute number array cannot be null.")
            );
        }

        DEPS_EXPECT_ITEM => {
            if !isnull {
                return JSON_SUCCESS;
            }

            errsave!(
                (*parse).escontext,
                errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                errmsg!("malformed pg_dependencies: \"%s\"", (*parse).str),
                errdetail!("Item list elements cannot be null.")
            );
        }

        _ => {
            elog!(
                ERROR,
                "array element start of \"%s\" found in unexpected parse state: %d.",
                c"pg_dependencies",
                (*parse).state as c_int
            );
        }
    }

    JSON_SEM_ACTION_FAILED
}

/*
 * Test for valid subsequent attribute number.
 *
 * If the previous value is positive, then current value must either be
 * greater than the previous value, or negative.
 *
 * If the previous value is negative, then the value must be less than
 * the previous value.
 *
 * Duplicate values are not allowed; that is already covered by the rules
 * described above.
 */
unsafe fn valid_subsequent_attnum(prev: AttrNumber, cur: AttrNumber) -> bool {
    Assert!(prev != 0);

    if prev > 0 {
        return (cur > prev) || (cur < 0);
    }

    cur < prev
}

/*
 * Handle scalar events from the dependencies input parser.
 *
 * There is only one case where we will encounter a scalar, and that is the
 * dependency degree for the previous object key.
 */
/* Called through JsonSemAction: hence the C ABI. */
unsafe extern "C" fn dependencies_scalar(
    state: *mut c_void,
    token: *mut c_char,
    #[allow(unused_variables)] tokentype: JsonTokenType,
) -> JsonParseErrorType {
    pg_func!(dependencies_scalar);
    let parse: *mut DependenciesParseState = state as *mut DependenciesParseState;
    let attnum: AttrNumber;
    /* {T_ErrorSaveContext}: the other members are zero-initialized */
    let mut escontext: ErrorSaveContext = ErrorSaveContext {
        type_: T_ErrorSaveContext,
        error_occurred: false,
        details_wanted: false,
        error_data: null_mut(),
    };

    match (*parse).state {
        DEPS_EXPECT_ATTNUM => {
            attnum = pg_strtoint16_safe(token, &raw mut escontext as *mut Node);

            if escontext.error_occurred {
                errsave!(
                    (*parse).escontext,
                    errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                    errmsg!("malformed pg_dependencies: \"%s\"", (*parse).str),
                    errdetail!(
                        "Key \"%s\" has an incorrect value.",
                        PG_DEPENDENCIES_KEY_ATTRIBUTES
                    )
                );
                return JSON_SEM_ACTION_FAILED;
            }

            /*
             * An attribute number cannot be zero or a negative number beyond
             * the number of the possible expressions.
             */
            /* attnum is promoted to int for the comparisons */
            if attnum == 0 || (attnum as c_int) < (0 - STATS_MAX_DIMENSIONS) {
                errsave!(
                    (*parse).escontext,
                    errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                    errmsg!("malformed pg_dependencies: \"%s\"", (*parse).str),
                    errdetail!(
                        "Invalid \"%s\" element has been found: %d.",
                        PG_DEPENDENCIES_KEY_ATTRIBUTES,
                        attnum as c_int
                    )
                );
                return JSON_SEM_ACTION_FAILED;
            }

            if (*parse).attnum_list != NIL {
                /* the int is converted to AttrNumber by the initialization */
                let prev: AttrNumber = *llast_int((*parse).attnum_list) as AttrNumber;

                if !valid_subsequent_attnum(prev, attnum) {
                    errsave!(
                        (*parse).escontext,
                        errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                        errmsg!("malformed pg_dependencies: \"%s\"", (*parse).str),
                        errdetail!(
                            "Invalid \"%s\" element has been found: %d cannot follow %d.",
                            PG_DEPENDENCIES_KEY_ATTRIBUTES,
                            attnum as c_int,
                            prev as c_int
                        )
                    );
                    return JSON_SEM_ACTION_FAILED;
                }
            }

            (*parse).attnum_list = lappend_int((*parse).attnum_list, attnum as c_int);
            return JSON_SUCCESS;
        }

        DEPS_EXPECT_DEPENDENCY => {
            (*parse).dependency = pg_strtoint16_safe(token, &raw mut escontext as *mut Node);

            if escontext.error_occurred {
                errsave!(
                    (*parse).escontext,
                    errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                    errmsg!("malformed pg_dependencies: \"%s\"", (*parse).str),
                    errdetail!(
                        "Key \"%s\" has an incorrect value.",
                        PG_DEPENDENCIES_KEY_DEPENDENCY
                    )
                );
                return JSON_SEM_ACTION_FAILED;
            }

            /*
             * The dependency attribute number cannot be zero or a negative
             * number beyond the number of the possible expressions.
             */
            /* dependency is promoted to int for the comparisons */
            if (*parse).dependency == 0
                || ((*parse).dependency as c_int) < (0 - STATS_MAX_DIMENSIONS)
            {
                errsave!(
                    (*parse).escontext,
                    errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                    errmsg!("malformed pg_dependencies: \"%s\"", (*parse).str),
                    errdetail!(
                        "Key \"%s\" has an incorrect value: %d.",
                        PG_DEPENDENCIES_KEY_DEPENDENCY,
                        (*parse).dependency as c_int
                    )
                );
                return JSON_SEM_ACTION_FAILED;
            }

            (*parse).state = DEPS_EXPECT_KEY;
            return JSON_SUCCESS;
        }

        DEPS_EXPECT_DEGREE => {
            (*parse).degree = float8in_internal(
                token,
                null_mut(),
                c"double".as_ptr(),
                token,
                &raw mut escontext as *mut Node,
            );

            if escontext.error_occurred {
                errsave!(
                    (*parse).escontext,
                    errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                    errmsg!("malformed pg_dependencies: \"%s\"", (*parse).str),
                    errdetail!(
                        "Key \"%s\" has an incorrect value.",
                        PG_DEPENDENCIES_KEY_DEGREE
                    )
                );
                return JSON_SEM_ACTION_FAILED;
            }

            (*parse).state = DEPS_EXPECT_KEY;
            return JSON_SUCCESS;
        }

        _ => {
            errsave!(
                (*parse).escontext,
                errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                errmsg!("malformed pg_dependencies: \"%s\"", (*parse).str),
                errdetail!("Unexpected scalar has been found.")
            );
        }
    }

    JSON_SEM_ACTION_FAILED
}

/*
 * Compare the attribute arrays of two MVDependency values,
 * looking for duplicated sets.
 */
unsafe fn dep_attributes_eq(a: *const MVDependency, b: *const MVDependency) -> bool {
    let mut i: c_int;

    if (*a).nattributes != (*b).nattributes {
        return false;
    }

    /* nattributes is promoted to int for the comparison */
    i = 0;
    while i < (*a).nattributes as c_int {
        if *dep_attributes(a).offset(i as isize) != *dep_attributes(b).offset(i as isize) {
            return false;
        }
        i += 1;
    }

    true
}

/*
 * Generate a string representing an array of attribute numbers.
 * Internally, the dependency attribute is the last element, so we
 * leave that off.
 *
 * Freeing the allocated string is the responsibility of the caller.
 */
unsafe fn dep_attnum_list(item: *const MVDependency) -> *mut c_char {
    let mut str = MaybeUninit::<StringInfoData>::uninit();

    initStringInfo(str.as_mut_ptr());

    /* the AttrNumber is promoted to int for %d */
    appendStringInfo!(
        str.as_mut_ptr(),
        "%d",
        *dep_attributes(item).offset(0) as c_int
    );

    /* nattributes is promoted to int for the subtraction */
    let mut i: c_int = 1;
    while i < (*item).nattributes as c_int - 1 {
        appendStringInfo!(
            str.as_mut_ptr(),
            ", %d",
            *dep_attributes(item).offset(i as isize) as c_int
        );
        i += 1;
    }

    (*str.as_ptr()).data
}

/*
 * Return the dependency, which is the last attribute element.
 */
unsafe fn dep_attnum_dependency(item: *const MVDependency) -> AttrNumber {
    /* nattributes is promoted to int for the subtraction */
    *dep_attributes(item).offset(((*item).nattributes as c_int - 1) as isize)
}

/*
 * Attempt to build and serialize the MVDependencies object.
 *
 * This can only be executed after the completion of the JSON parsing.
 *
 * In the event of an error, set the error context and return NULL.
 */
unsafe fn build_mvdependencies(parse: *mut DependenciesParseState, str: *mut c_char) -> *mut bytea {
    pg_func!(build_mvdependencies);
    let ndeps: c_int = list_length((*parse).dependency_list);

    let mvdeps: *mut MVDependencies;
    let bytes: *mut bytea;

    match (*parse).state {
        DEPS_PARSE_COMPLETE => {
            /*
             * Parse ended in the expected place.  We should have a list of
             * items, but if we do not there is an issue with one of the
             * earlier parse steps.
             */
            if ndeps == 0 {
                elog!(
                    ERROR,
                    "pg_dependencies parsing claims success with an empty item list."
                );
            }
        }

        DEPS_EXPECT_START => {
            /* blank */
            errsave!(
                (*parse).escontext,
                errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                errmsg!("malformed pg_dependencies: \"%s\"", str),
                errdetail!("Value cannot be empty.")
            );
            return null_mut();
        }

        _ => {
            /* Unexpected end-state. */
            /* the C passes the enum, an unsigned int, to %d */
            errsave!(
                (*parse).escontext,
                errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                errmsg!("malformed pg_dependencies: \"%s\"", str),
                errdetail!(
                    "Unexpected end state has been found: %d.",
                    (*parse).state as c_int
                )
            );
            return null_mut();
        }
    }

    /* ndeps (an int, at least 1 here) is converted to size_t */
    mvdeps = palloc0(
        offset_of!(MVDependencies, deps)
            .wrapping_add((ndeps as usize).wrapping_mul(size_of::<*mut MVDependency>())),
    ) as *mut MVDependencies;
    /*
     * STATS_DEPS_MAGIC is an unsigned int in C (a hex literal too large for
     * int), STATS_DEPS_TYPE_BASIC and ndeps are ints; each is converted to
     * uint32 by the assignment.
     */
    (*mvdeps).magic = STATS_DEPS_MAGIC as uint32;
    (*mvdeps).type_ = STATS_DEPS_TYPE_BASIC as uint32;
    (*mvdeps).ndeps = ndeps as uint32;

    let mut i: c_int = 0;
    while i < ndeps {
        /*
         * Use the MVDependency objects in the dependency_list.
         *
         * Because we free the dependency_list after parsing is done, we
         * cannot free it here.
         */
        *mvdeps_deps(mvdeps).offset(i as isize) =
            list_nth((*parse).dependency_list, i) as *mut MVDependency;

        /*
         * Ensure that this item does not duplicate the attributes of any
         * pre-existing item.
         */
        let mut j: c_int = 0;
        while j < i {
            if dep_attributes_eq(
                *mvdeps_deps(mvdeps).offset(i as isize),
                *mvdeps_deps(mvdeps).offset(j as isize),
            ) {
                let dep: *mut MVDependency = *mvdeps_deps(mvdeps).offset(i as isize);
                let attnum_list: *mut c_char = dep_attnum_list(dep);
                let attnum_dep: AttrNumber = dep_attnum_dependency(dep);

                errsave!(
                    (*parse).escontext,
                    errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                    errmsg!("malformed pg_dependencies: \"%s\"", str),
                    errdetail!(
                        "Duplicated \"%s\" array has been found: [%s] for key \"%s\" and value %d.",
                        PG_DEPENDENCIES_KEY_ATTRIBUTES,
                        attnum_list,
                        PG_DEPENDENCIES_KEY_DEPENDENCY,
                        attnum_dep as c_int
                    )
                );
                pfree(mvdeps as *mut c_void);
                return null_mut();
            }
            j += 1;
        }
        i += 1;
    }

    bytes = statext_dependencies_serialize(mvdeps);

    /*
     * No need to free the individual MVDependency objects, because they are
     * still in the dependency_list, and will be freed with that.
     */
    pfree(mvdeps as *mut c_void);

    bytes
}

/*
 * pg_dependencies_in		- input routine for type pg_dependencies.
 *
 * This format is valid JSON, with the expected format:
 *    [{"attributes": [1,2], "dependency": -1, "degree": 1.0000},
 *     {"attributes": [1,-1], "dependency": 2, "degree": 0.0000},
 *     {"attributes": [2,-1], "dependency": 1, "degree": 1.0000}]
 *
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_dependencies_in(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_dependencies_in);
    let str: *mut c_char = PG_GETARG_CSTRING(fcinfo, 0);
    let mut bytes: *mut bytea = null_mut();

    let mut parse_state = MaybeUninit::<DependenciesParseState>::uninit();
    let result: JsonParseErrorType;
    let lex: *mut JsonLexContext;
    let mut sem_action = MaybeUninit::<JsonSemAction>::uninit();

    let ps: *mut DependenciesParseState = parse_state.as_mut_ptr();
    let sa: *mut JsonSemAction = sem_action.as_mut_ptr();

    /* initialize the semantic state */
    (*ps).str = str;
    (*ps).state = DEPS_EXPECT_START;
    (*ps).dependency_list = NIL;
    (*ps).attnum_list = NIL;
    (*ps).dependency = 0;
    (*ps).degree = 0.0;
    (*ps).found_attributes = false;
    (*ps).found_dependency = false;
    (*ps).found_degree = false;
    (*ps).escontext = (*fcinfo).context;

    /* set callbacks */
    (*sa).semstate = ps as *mut c_void;
    (*sa).object_start = Some(dependencies_object_start);
    (*sa).object_end = Some(dependencies_object_end);
    (*sa).array_start = Some(dependencies_array_start);
    (*sa).array_end = Some(dependencies_array_end);
    (*sa).array_element_start = Some(dependencies_array_element_start);
    (*sa).array_element_end = None;
    (*sa).object_field_start = Some(dependencies_object_field_start);
    (*sa).object_field_end = None;
    (*sa).scalar = Some(dependencies_scalar);

    /* the pg_enc constant is converted to the int parameter */
    lex = makeJsonLexContextCstringLen(null_mut(), str, strlen(str), PG_UTF8 as c_int, true);

    result = pg_parse_json(lex, sa);
    freeJsonLexContext(lex);

    if result == JSON_SUCCESS {
        bytes = build_mvdependencies(ps, str);
    }

    list_free_deep((*ps).dependency_list);
    list_free((*ps).attnum_list);

    if !bytes.is_null() {
        /* PG_RETURN_BYTEA_P(bytes) */
        return PointerGetDatum(bytes);
    }

    /*
     * If escontext already set, just use that. Anything else is a generic
     * JSON parse error.
     */
    if !SOFT_ERROR_OCCURRED((*ps).escontext) {
        errsave!(
            (*ps).escontext,
            errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
            errmsg!("malformed pg_dependencies: \"%s\"", str),
            errdetail!("Input data must be valid JSON.")
        );
    }

    PG_RETURN_NULL!(fcinfo);
}

/*
 * pg_dependencies_out		- output routine for type pg_dependencies.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_dependencies_out(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_dependencies_out);
    let data: *mut bytea = PG_GETARG_BYTEA_PP(fcinfo, 0);
    let dependencies: *mut MVDependencies = statext_dependencies_deserialize(data);
    let mut str = MaybeUninit::<StringInfoData>::uninit();

    initStringInfo(str.as_mut_ptr());
    appendStringInfoChar(str.as_mut_ptr(), b'[' as c_char);

    /* i is converted to uint32 for the comparison with ndeps */
    let mut i: c_int = 0;
    while (i as uint32) < (*dependencies).ndeps {
        let dependency: *mut MVDependency = *mvdeps_deps(dependencies).offset(i as isize);

        if i > 0 {
            appendStringInfoString(str.as_mut_ptr(), c", ".as_ptr());
        }

        if (*dependency).nattributes <= 1 {
            elog!(
                ERROR,
                "invalid zero-length nattributes array in MVDependencies"
            );
        }

        /*
         * "{\"" PG_DEPENDENCIES_KEY_ATTRIBUTES "\": [%d", with the macro
         * spelled out; the AttrNumber is promoted to int for %d.
         */
        appendStringInfo!(
            str.as_mut_ptr(),
            "{\"attributes\": [%d",
            *dep_attributes(dependency).offset(0) as c_int
        );

        /* nattributes is promoted to int for the subtraction */
        let mut j: c_int = 1;
        while j < (*dependency).nattributes as c_int - 1 {
            appendStringInfo!(
                str.as_mut_ptr(),
                ", %d",
                *dep_attributes(dependency).offset(j as isize) as c_int
            );
            j += 1;
        }

        /*
         * "], \"" PG_DEPENDENCIES_KEY_DEPENDENCY "\": %d, "
         * "\"" PG_DEPENDENCIES_KEY_DEGREE "\": %f}", with the macros spelled
         * out.
         */
        appendStringInfo!(
            str.as_mut_ptr(),
            "], \"dependency\": %d, \"degree\": %f}",
            *dep_attributes(dependency).offset(((*dependency).nattributes as c_int - 1) as isize)
                as c_int,
            (*dependency).degree
        );
        i += 1;
    }

    appendStringInfoChar(str.as_mut_ptr(), b']' as c_char);

    /* PG_RETURN_CSTRING(str.data) */
    CStringGetDatum((*str.as_ptr()).data)
}

/*
 * pg_dependencies_recv		- binary input routine for type pg_dependencies.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)]
pub unsafe extern "C" fn pg_dependencies_recv(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_dependencies_recv);
    ereport!(
        ERROR,
        errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
        errmsg!("cannot accept a value of type %s", c"pg_dependencies")
    );

    /* PG_RETURN_VOID(); keep compiler quiet: unreachable after ERROR */
}

/*
 * pg_dependencies_send		- binary output routine for type pg_dependencies.
 *
 * Functional dependencies are serialized in a bytea value (although the type
 * is named differently), so let's just send that.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_dependencies_send(fcinfo: FunctionCallInfo) -> Datum {
    byteasend(fcinfo)
}
