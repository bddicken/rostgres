/*-------------------------------------------------------------------------
 *
 * pg_ndistinct.rs
 *		pg_ndistinct data type support.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/utils/adt/pg_ndistinct.rs
 *
 * Ported from pg_ndistinct.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{CStr, c_char, c_int, c_uint, c_void};
use core::mem::{MaybeUninit, offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{strcmp, strlen};
use pg_sys::*;

pg_check_decl!(pg_ndistinct_in(_));
pg_check_decl!(pg_ndistinct_out(_));
pg_check_decl!(pg_ndistinct_recv(_));
pg_check_decl!(pg_ndistinct_send(_));

/*
 * The C pastes PG_NDISTINCT_KEY_ATTRIBUTES and PG_NDISTINCT_KEY_NDISTINCT
 * into the format strings of pg_ndistinct_out().  A Rust format string is a
 * single literal, so the keys are spelled out there; these checks keep them
 * equal to the header's.
 */
const fn key_is(key: &CStr, s: &str) -> bool {
    let a: &[u8] = key.to_bytes();
    let b: &[u8] = s.as_bytes();
    let mut i: usize = 0;

    if a.len() != b.len() {
        return false;
    }
    while i < a.len() {
        if a[i] != b[i] {
            return false;
        }
        i += 1;
    }
    true
}
const _: () = assert!(key_is(PG_NDISTINCT_KEY_ATTRIBUTES, "attributes"));
const _: () = assert!(key_is(PG_NDISTINCT_KEY_NDISTINCT, "ndistinct"));

/* Parsing state data */
/*
 * A C enum whose values are all nonnegative: its type is unsigned int, as
 * the compilers Postgres supports choose.
 */
type NDistinctSemanticState = c_uint;
const NDIST_EXPECT_START: NDistinctSemanticState = 0;
const NDIST_EXPECT_ITEM: NDistinctSemanticState = 1;
const NDIST_EXPECT_KEY: NDistinctSemanticState = 2;
const NDIST_EXPECT_ATTNUM_LIST: NDistinctSemanticState = 3;
const NDIST_EXPECT_ATTNUM: NDistinctSemanticState = 4;
const NDIST_EXPECT_NDISTINCT: NDistinctSemanticState = 5;
const NDIST_EXPECT_COMPLETE: NDistinctSemanticState = 6;

#[repr(C)]
struct NDistinctParseState {
    str: *const c_char,
    state: NDistinctSemanticState,

    distinct_items: *mut List, /* Accumulated complete MVNDistinctItems */
    escontext: *mut Node,

    found_attributes: bool, /* Item has "attributes" key */
    found_ndistinct: bool,  /* Item has "ndistinct" key */
    attnum_list: *mut List, /* Accumulated attribute numbers */
    ndistinct: int32,
}

/* &ndistinct->items[i]: the flexible array member, addressed with &raw mut */
#[inline(always)]
unsafe fn items_at(ndistinct: *mut MVNDistinct, i: c_int) -> *mut MVNDistinctItem {
    (&raw mut (*ndistinct).items)
        .cast::<MVNDistinctItem>()
        .offset(i as isize)
}

/*
 * Invoked at the start of each MVNDistinctItem.
 *
 * The entire JSON document should be one array of MVNDistinctItem objects.
 * If we are anywhere else in the document, it is an error.
 */
/*
 * Static in the C, but called through the function pointers of a
 * JsonSemAction, so it has the C ABI.  Likewise every callback below.
 */
unsafe extern "C" fn ndistinct_object_start(state: *mut c_void) -> JsonParseErrorType {
    pg_func!(ndistinct_object_start);
    let parse: *mut NDistinctParseState = state as *mut NDistinctParseState;

    match (*parse).state {
        NDIST_EXPECT_ITEM => {
            /* Now we expect to see attributes/ndistinct keys */
            (*parse).state = NDIST_EXPECT_KEY;
            return JSON_SUCCESS;
        }

        NDIST_EXPECT_START => {
            /* pg_ndistinct must begin with a '[' */
            errsave!(
                (*parse).escontext,
                errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                errmsg!("malformed pg_ndistinct: \"%s\"", (*parse).str),
                errdetail!("Initial element must be an array.")
            );
        }

        NDIST_EXPECT_KEY => {
            /* In an object, expecting key */
            errsave!(
                (*parse).escontext,
                errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                errmsg!("malformed pg_ndistinct: \"%s\"", (*parse).str),
                errdetail!("A key was expected.")
            );
        }

        NDIST_EXPECT_ATTNUM_LIST => {
            /* Just followed an "attributes" key */
            errsave!(
                (*parse).escontext,
                errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                errmsg!("malformed pg_ndistinct: \"%s\"", (*parse).str),
                errdetail!(
                    "Value of \"%s\" must be an array of attribute numbers.",
                    PG_NDISTINCT_KEY_ATTRIBUTES
                )
            );
        }

        NDIST_EXPECT_ATTNUM => {
            /* In an attribute number list, expect only scalar integers */
            errsave!(
                (*parse).escontext,
                errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                errmsg!("malformed pg_ndistinct: \"%s\"", (*parse).str),
                errdetail!("Attribute lists can only contain attribute numbers.")
            );
        }

        NDIST_EXPECT_NDISTINCT => {
            /* Just followed an "ndistinct" key */
            errsave!(
                (*parse).escontext,
                errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                errmsg!("malformed pg_ndistinct: \"%s\"", (*parse).str),
                errdetail!(
                    "Value of \"%s\" must be an integer.",
                    PG_NDISTINCT_KEY_NDISTINCT
                )
            );
        }

        _ => {
            elog!(
                ERROR,
                "object start of \"%s\" found in unexpected parse state: %d.",
                c"pg_ndistinct",
                (*parse).state as c_int
            );
        }
    }

    JSON_SEM_ACTION_FAILED
}

/*
 * Invoked at the end of an object.
 *
 * Check to ensure that it was a complete MVNDistinctItem
 */
unsafe extern "C" fn ndistinct_object_end(state: *mut c_void) -> JsonParseErrorType {
    pg_func!(ndistinct_object_end);
    let parse: *mut NDistinctParseState = state as *mut NDistinctParseState;

    #[allow(unused_assignments)] /* the C initializes it, then assigns it */ let mut natts: c_int =
        0;

    let item: *mut MVNDistinctItem;

    if (*parse).state != NDIST_EXPECT_KEY {
        elog!(
            ERROR,
            "object end of \"%s\" found in unexpected parse state: %d.",
            c"pg_ndistinct",
            (*parse).state as c_int
        );
    }

    if !(*parse).found_attributes {
        errsave!(
            (*parse).escontext,
            errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
            errmsg!("malformed pg_ndistinct: \"%s\"", (*parse).str),
            errdetail!("Item must contain \"%s\" key.", PG_NDISTINCT_KEY_ATTRIBUTES)
        );
        return JSON_SEM_ACTION_FAILED;
    }

    if !(*parse).found_ndistinct {
        errsave!(
            (*parse).escontext,
            errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
            errmsg!("malformed pg_ndistinct: \"%s\"", (*parse).str),
            errdetail!("Item must contain \"%s\" key.", PG_NDISTINCT_KEY_NDISTINCT)
        );
        return JSON_SEM_ACTION_FAILED;
    }

    /*
     * We need at least two attribute numbers for a ndistinct item, anything
     * less is malformed.
     */
    natts = list_length((*parse).attnum_list);
    if (natts < 2) || (natts > STATS_MAX_DIMENSIONS) {
        errsave!(
            (*parse).escontext,
            errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
            errmsg!("malformed pg_ndistinct: \"%s\"", (*parse).str),
            errdetail!(
                "The \"%s\" key must contain an array of at least %d and no more than %d attributes.",
                PG_NDISTINCT_KEY_ATTRIBUTES,
                2,
                STATS_MAX_DIMENSIONS
            )
        );
        return JSON_SEM_ACTION_FAILED;
    }

    /* Create the MVNDistinctItem */
    item = palloc_object::<MVNDistinctItem>();
    (*item).nattributes = natts;
    /* natts is converted to size_t for the product */
    (*item).attributes =
        palloc0((natts as usize).wrapping_mul(size_of::<AttrNumber>())) as *mut AttrNumber;
    (*item).ndistinct = (*parse).ndistinct as f64;

    let mut i: c_int = 0;
    while i < natts {
        *(*item).attributes.offset(i as isize) =
            list_nth_int((*parse).attnum_list, i) as AttrNumber;
        i += 1;
    }

    (*parse).distinct_items = lappend((*parse).distinct_items, item as *mut c_void);

    /* reset item state vars */
    list_free((*parse).attnum_list);
    (*parse).attnum_list = NIL;
    (*parse).ndistinct = 0;
    (*parse).found_attributes = false;
    (*parse).found_ndistinct = false;

    /* Now we are looking for the next MVNDistinctItem */
    (*parse).state = NDIST_EXPECT_ITEM;
    JSON_SUCCESS
}

/*
 * Invoked at the start of an array.
 *
 * ndistinct input format has two types of arrays, the outer MVNDistinctItem
 * array and the attribute number array within each MVNDistinctItem.
 */
unsafe extern "C" fn ndistinct_array_start(state: *mut c_void) -> JsonParseErrorType {
    pg_func!(ndistinct_array_start);
    let parse: *mut NDistinctParseState = state as *mut NDistinctParseState;

    match (*parse).state {
        NDIST_EXPECT_ATTNUM_LIST => {
            (*parse).state = NDIST_EXPECT_ATTNUM;
        }

        NDIST_EXPECT_START => {
            (*parse).state = NDIST_EXPECT_ITEM;
        }

        _ => {
            errsave!(
                (*parse).escontext,
                errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                errmsg!("malformed pg_ndistinct: \"%s\"", (*parse).str),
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
 * Arrays can never be empty.
 */
unsafe extern "C" fn ndistinct_array_end(state: *mut c_void) -> JsonParseErrorType {
    pg_func!(ndistinct_array_end);
    let parse: *mut NDistinctParseState = state as *mut NDistinctParseState;

    match (*parse).state {
        NDIST_EXPECT_ATTNUM => {
            if list_length((*parse).attnum_list) > 0 {
                /*
                 * The attribute number list is complete, look for more
                 * MVNDistinctItem keys.
                 */
                (*parse).state = NDIST_EXPECT_KEY;
                return JSON_SUCCESS;
            }

            errsave!(
                (*parse).escontext,
                errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                errmsg!("malformed pg_ndistinct: \"%s\"", (*parse).str),
                errdetail!(
                    "The \"%s\" key must be a non-empty array.",
                    PG_NDISTINCT_KEY_ATTRIBUTES
                )
            );
        }

        NDIST_EXPECT_ITEM => {
            if list_length((*parse).distinct_items) > 0 {
                /* Item list is complete, we are done. */
                (*parse).state = NDIST_EXPECT_COMPLETE;
                return JSON_SUCCESS;
            }

            errsave!(
                (*parse).escontext,
                errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                errmsg!("malformed pg_ndistinct: \"%s\"", (*parse).str),
                errdetail!("Item array cannot be empty.")
            );
        }

        _ => {
            /*
             * This can only happen if a case was missed in
             * ndistinct_array_start().
             */
            elog!(
                ERROR,
                "array end of \"%s\" found in unexpected parse state: %d.",
                c"pg_ndistinct",
                (*parse).state as c_int
            );
        }
    }

    JSON_SEM_ACTION_FAILED
}

/*
 * Invoked at the start of a key/value field.
 *
 * The valid keys for the MVNDistinctItem object are:
 *   - attributes
 *   - ndistinct
 */
#[allow(unused_variables)]
unsafe extern "C" fn ndistinct_object_field_start(
    state: *mut c_void,
    fname: *mut c_char,
    isnull: bool,
) -> JsonParseErrorType {
    pg_func!(ndistinct_object_field_start);
    let parse: *mut NDistinctParseState = state as *mut NDistinctParseState;

    if strcmp(fname, PG_NDISTINCT_KEY_ATTRIBUTES.as_ptr()) == 0 {
        if (*parse).found_attributes {
            errsave!(
                (*parse).escontext,
                errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                errmsg!("malformed pg_ndistinct: \"%s\"", (*parse).str),
                errdetail!(
                    "Multiple \"%s\" keys are not allowed.",
                    PG_NDISTINCT_KEY_ATTRIBUTES
                )
            );
            return JSON_SEM_ACTION_FAILED;
        }
        (*parse).found_attributes = true;
        (*parse).state = NDIST_EXPECT_ATTNUM_LIST;
        return JSON_SUCCESS;
    }

    if strcmp(fname, PG_NDISTINCT_KEY_NDISTINCT.as_ptr()) == 0 {
        if (*parse).found_ndistinct {
            errsave!(
                (*parse).escontext,
                errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                errmsg!("malformed pg_ndistinct: \"%s\"", (*parse).str),
                errdetail!(
                    "Multiple \"%s\" keys are not allowed.",
                    PG_NDISTINCT_KEY_NDISTINCT
                )
            );
            return JSON_SEM_ACTION_FAILED;
        }
        (*parse).found_ndistinct = true;
        (*parse).state = NDIST_EXPECT_NDISTINCT;
        return JSON_SUCCESS;
    }

    errsave!(
        (*parse).escontext,
        errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
        errmsg!("malformed pg_ndistinct: \"%s\"", (*parse).str),
        errdetail!(
            "Only allowed keys are \"%s\" and \"%s\".",
            PG_NDISTINCT_KEY_ATTRIBUTES,
            PG_NDISTINCT_KEY_NDISTINCT
        )
    );
    JSON_SEM_ACTION_FAILED
}

/*
 * Invoked at the start of an array element.
 *
 * The overall structure of the datatype is an array, but there are also
 * arrays as the value of every attributes key.
 */
unsafe extern "C" fn ndistinct_array_element_start(
    state: *mut c_void,
    isnull: bool,
) -> JsonParseErrorType {
    pg_func!(ndistinct_array_element_start);
    let parse: *const NDistinctParseState = state as *const NDistinctParseState;

    match (*parse).state {
        NDIST_EXPECT_ATTNUM => {
            if !isnull {
                return JSON_SUCCESS;
            }

            errsave!(
                (*parse).escontext,
                errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                errmsg!("malformed pg_ndistinct: \"%s\"", (*parse).str),
                errdetail!("Attribute number array cannot be null.")
            );
        }

        NDIST_EXPECT_ITEM => {
            if !isnull {
                return JSON_SUCCESS;
            }

            errsave!(
                (*parse).escontext,
                errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                errmsg!("malformed pg_ndistinct: \"%s\"", (*parse).str),
                errdetail!("Item list elements cannot be null.")
            );
        }

        _ => {
            elog!(
                ERROR,
                "array element start of \"%s\" found in unexpected parse state: %d.",
                c"pg_ndistinct",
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
 * Duplicate values are obviously not allowed, but that is already covered
 * by the rules listed above.
 */
unsafe fn valid_subsequent_attnum(prev: AttrNumber, cur: AttrNumber) -> bool {
    Assert!(prev != 0);

    if prev > 0 {
        return (cur > prev) || (cur < 0);
    }

    cur < prev
}

/*
 * Handle scalar events from the ndistinct input parser.
 *
 * Override integer parse error messages and replace them with errors
 * specific to the context.
 */
#[allow(unused_variables)]
unsafe extern "C" fn ndistinct_scalar(
    state: *mut c_void,
    token: *mut c_char,
    tokentype: JsonTokenType,
) -> JsonParseErrorType {
    pg_func!(ndistinct_scalar);
    let parse: *mut NDistinctParseState = state as *mut NDistinctParseState;
    let attnum: AttrNumber;
    /* ErrorSaveContext escontext = {T_ErrorSaveContext}; */
    let mut escontext: ErrorSaveContext = ErrorSaveContext {
        type_: T_ErrorSaveContext,
        error_occurred: false,
        details_wanted: false,
        error_data: null_mut(),
    };

    match (*parse).state {
        NDIST_EXPECT_ATTNUM => {
            attnum = pg_strtoint16_safe(token, (&raw mut escontext) as *mut Node);

            if escontext.error_occurred {
                errsave!(
                    (*parse).escontext,
                    errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                    errmsg!("malformed pg_ndistinct: \"%s\"", (*parse).str),
                    errdetail!(
                        "Key \"%s\" has an incorrect value.",
                        PG_NDISTINCT_KEY_ATTRIBUTES
                    )
                );
                return JSON_SEM_ACTION_FAILED;
            }

            /*
             * The attribute number cannot be zero a negative number beyond
             * the number of the possible expressions.
             */
            /* attnum is promoted to int for the comparisons */
            if attnum == 0 || (attnum as c_int) < (0 - STATS_MAX_DIMENSIONS) {
                errsave!(
                    (*parse).escontext,
                    errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                    errmsg!("malformed pg_ndistinct: \"%s\"", (*parse).str),
                    errdetail!(
                        "Invalid \"%s\" element has been found: %d.",
                        PG_NDISTINCT_KEY_ATTRIBUTES,
                        attnum as c_int
                    )
                );
                return JSON_SEM_ACTION_FAILED;
            }

            if list_length((*parse).attnum_list) > 0 {
                /* an int, truncated to AttrNumber by the initialization */
                let prev: AttrNumber = *llast_int((*parse).attnum_list) as AttrNumber;

                if !valid_subsequent_attnum(prev, attnum) {
                    errsave!(
                        (*parse).escontext,
                        errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                        errmsg!("malformed pg_ndistinct: \"%s\"", (*parse).str),
                        errdetail!(
                            "Invalid \"%s\" element has been found: %d cannot follow %d.",
                            PG_NDISTINCT_KEY_ATTRIBUTES,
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

        NDIST_EXPECT_NDISTINCT => {
            /*
             * While the structure dictates that ndistinct is a double
             * precision floating point, it has always been an integer in the
             * output generated.  Therefore, we parse it as an integer here.
             */
            (*parse).ndistinct = pg_strtoint32_safe(token, (&raw mut escontext) as *mut Node);

            if !escontext.error_occurred {
                (*parse).state = NDIST_EXPECT_KEY;
                return JSON_SUCCESS;
            }

            errsave!(
                (*parse).escontext,
                errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                errmsg!("malformed pg_ndistinct: \"%s\"", (*parse).str),
                errdetail!(
                    "Key \"%s\" has an incorrect value.",
                    PG_NDISTINCT_KEY_NDISTINCT
                )
            );
        }

        _ => {
            errsave!(
                (*parse).escontext,
                errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                errmsg!("malformed pg_ndistinct: \"%s\"", (*parse).str),
                errdetail!("Unexpected scalar has been found.")
            );
        }
    }

    JSON_SEM_ACTION_FAILED
}

/*
 * Compare the attribute arrays of two MVNDistinctItem values,
 * looking for duplicate sets. Return true if a duplicate set is found.
 *
 * The arrays are required to be in canonical order (all positive numbers
 * in ascending order first, followed by all negative numbers in descending
 * order) so it's safe to compare the attrnums in order, stopping at the
 * first difference.
 */
unsafe fn item_attributes_eq(a: *const MVNDistinctItem, b: *const MVNDistinctItem) -> bool {
    if (*a).nattributes != (*b).nattributes {
        return false;
    }

    let mut i: c_int = 0;
    while i < (*a).nattributes {
        if *(*a).attributes.offset(i as isize) != *(*b).attributes.offset(i as isize) {
            return false;
        }
        i += 1;
    }

    true
}

/*
 * Ensure that an attribute number appears as one of the attribute numbers
 * in a MVNDistinctItem.
 */
unsafe fn item_has_attnum(item: *const MVNDistinctItem, attnum: AttrNumber) -> bool {
    let mut i: c_int = 0;
    while i < (*item).nattributes {
        if attnum == *(*item).attributes.offset(i as isize) {
            return true;
        }
        i += 1;
    }
    false
}

/*
 * Ensure that the attributes in MVNDistinctItem A are a subset of the
 * reference MVNDistinctItem B.
 */
unsafe fn item_is_attnum_subset(
    item: *const MVNDistinctItem,
    refitem: *const MVNDistinctItem,
) -> bool {
    let mut i: c_int = 0;
    while i < (*item).nattributes {
        if !item_has_attnum(refitem, *(*item).attributes.offset(i as isize)) {
            return false;
        }
        i += 1;
    }
    true
}

/*
 * Generate a string representing an array of attribute numbers.
 *
 * Freeing the allocated string is the responsibility of the caller.
 */
unsafe fn item_attnum_list(item: *const MVNDistinctItem) -> *mut c_char {
    let mut str = MaybeUninit::<StringInfoData>::uninit();

    initStringInfo(str.as_mut_ptr());

    /* each AttrNumber is promoted to int for the variadic call */
    appendStringInfo!(str.as_mut_ptr(), "%d", *(*item).attributes as c_int);

    let mut i: c_int = 1;
    while i < (*item).nattributes {
        appendStringInfo!(
            str.as_mut_ptr(),
            ", %d",
            *(*item).attributes.offset(i as isize) as c_int
        );
        i += 1;
    }

    (*str.as_ptr()).data
}

/*
 * Attempt to build and serialize the MVNDistinct object.
 *
 * This can only be executed after the completion of the JSON parsing.
 *
 * In the event of an error, set the error context and return NULL.
 */
unsafe fn build_mvndistinct(parse: *mut NDistinctParseState, str: *mut c_char) -> *mut bytea {
    pg_func!(build_mvndistinct);
    let ndistinct: *mut MVNDistinct;
    let nitems: c_int = list_length((*parse).distinct_items);
    let bytes: *mut bytea;
    let mut item_most_attrs: c_int = 0;
    let mut item_most_attrs_idx: c_int = 0;

    match (*parse).state {
        NDIST_EXPECT_COMPLETE => {
            /*
             * Parsing has ended correctly and we should have a list of items.
             * If we don't, something has been done wrong in one of the
             * earlier parsing steps.
             */
            if nitems == 0 {
                elog!(ERROR, "cannot have empty item list after parsing success.");
            }
        }

        NDIST_EXPECT_START => {
            /* blank */
            errsave!(
                (*parse).escontext,
                errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                errmsg!("malformed pg_ndistinct: \"%s\"", str),
                errdetail!("Value cannot be empty.")
            );
            return null_mut();
        }

        _ => {
            /* Unexpected end-state. */
            /*
             * The C passes the enum, an unsigned int, for the %d; it is
             * converted here so that the format check accepts it.  The value
             * is a small nonnegative number, printed the same either way.
             */
            errsave!(
                (*parse).escontext,
                errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                errmsg!("malformed pg_ndistinct: \"%s\"", str),
                errdetail!(
                    "Unexpected end state has been found: %d.",
                    (*parse).state as c_int
                )
            );
            return null_mut();
        }
    }

    /* nitems is converted to size_t for the product */
    ndistinct = palloc(
        offset_of!(MVNDistinct, items)
            .wrapping_add((nitems as usize).wrapping_mul(size_of::<MVNDistinctItem>())),
    ) as *mut MVNDistinct;

    /* STATS_NDISTINCT_MAGIC is an unsigned int in C, 0xA352BFA4 */
    (*ndistinct).magic = STATS_NDISTINCT_MAGIC as uint32;
    (*ndistinct).type_ = STATS_NDISTINCT_TYPE_BASIC as uint32;
    (*ndistinct).nitems = nitems as uint32;

    let mut i: c_int = 0;
    while i < nitems {
        let item: *mut MVNDistinctItem =
            list_nth((*parse).distinct_items, i) as *mut MVNDistinctItem;

        /*
         * Ensure that this item does not duplicate the attributes of any
         * pre-existing item.
         */
        let mut j: c_int = 0;
        while j < i {
            if item_attributes_eq(item, items_at(ndistinct, j)) {
                let s: *mut c_char = item_attnum_list(item);

                errsave!(
                    (*parse).escontext,
                    errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                    errmsg!("malformed pg_ndistinct: \"%s\"", str),
                    errdetail!(
                        "Duplicated \"%s\" array has been found: [%s].",
                        PG_NDISTINCT_KEY_ATTRIBUTES,
                        s
                    )
                );
                pfree(s as *mut c_void);
                return null_mut();
            }
            j += 1;
        }

        (*items_at(ndistinct, i)).ndistinct = (*item).ndistinct;
        (*items_at(ndistinct, i)).nattributes = (*item).nattributes;

        /*
         * This transfers free-ing responsibility from the distinct_items list
         * to the ndistinct object.
         */
        (*items_at(ndistinct, i)).attributes = (*item).attributes;

        /*
         * Keep track of the first longest attribute list. All other attribute
         * lists must be a subset of this list.
         */
        if (*item).nattributes > item_most_attrs {
            item_most_attrs = (*item).nattributes;
            item_most_attrs_idx = i;
        }
        i += 1;
    }

    /*
     * Verify that all the sets of attribute numbers are a proper subset of
     * the longest set recorded.  This acts as an extra sanity check based on
     * the input given.  Note that this still needs to be cross-checked with
     * the extended statistics objects this would be assigned to, but it
     * provides one extra layer of protection.
     */
    let mut i: c_int = 0;
    while i < nitems {
        if i == item_most_attrs_idx {
            i += 1;
            continue;
        }

        if !item_is_attnum_subset(
            items_at(ndistinct, i),
            items_at(ndistinct, item_most_attrs_idx),
        ) {
            let item: *const MVNDistinctItem = items_at(ndistinct, i);
            let refitem: *const MVNDistinctItem = items_at(ndistinct, item_most_attrs_idx);
            let item_list: *mut c_char = item_attnum_list(item);
            let refitem_list: *mut c_char = item_attnum_list(refitem);

            errsave!(
                (*parse).escontext,
                errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                errmsg!("malformed pg_ndistinct: \"%s\"", str),
                errdetail!(
                    "\"%s\" array [%s] must be a subset of array [%s].",
                    PG_NDISTINCT_KEY_ATTRIBUTES,
                    item_list,
                    refitem_list
                )
            );
            pfree(item_list as *mut c_void);
            pfree(refitem_list as *mut c_void);
            return null_mut();
        }
        i += 1;
    }

    bytes = statext_ndistinct_serialize(ndistinct);

    /*
     * Free the attribute lists, before the ndistinct itself.
     */
    let mut i: c_int = 0;
    while i < nitems {
        pfree((*items_at(ndistinct, i)).attributes as *mut c_void);
        i += 1;
    }
    pfree(ndistinct as *mut c_void);

    bytes
}

/*
 * pg_ndistinct_in
 *		input routine for type pg_ndistinct.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_ndistinct_in(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_ndistinct_in);
    let str: *mut c_char = PG_GETARG_CSTRING(fcinfo, 0);
    let mut parse_state = MaybeUninit::<NDistinctParseState>::uninit();
    let result: JsonParseErrorType;
    let lex: *mut JsonLexContext;
    let mut sem_action = MaybeUninit::<JsonSemAction>::uninit();
    let mut bytes: *mut bytea = null_mut();

    let ps: *mut NDistinctParseState = parse_state.as_mut_ptr();
    let sa: *mut JsonSemAction = sem_action.as_mut_ptr();

    /* initialize semantic state */
    (*ps).str = str;
    (*ps).state = NDIST_EXPECT_START;
    (*ps).distinct_items = NIL;
    (*ps).escontext = (*fcinfo).context;
    (*ps).found_attributes = false;
    (*ps).found_ndistinct = false;
    (*ps).attnum_list = NIL;
    (*ps).ndistinct = 0;

    /* set callbacks */
    (*sa).semstate = ps as *mut c_void;
    (*sa).object_start = Some(ndistinct_object_start);
    (*sa).object_end = Some(ndistinct_object_end);
    (*sa).array_start = Some(ndistinct_array_start);
    (*sa).array_end = Some(ndistinct_array_end);
    (*sa).object_field_start = Some(ndistinct_object_field_start);
    (*sa).object_field_end = None;
    (*sa).array_element_start = Some(ndistinct_array_element_start);
    (*sa).array_element_end = None;
    (*sa).scalar = Some(ndistinct_scalar);

    /* PG_UTF8, an enumerator, is converted to int by the call */
    lex = makeJsonLexContextCstringLen(null_mut(), str, strlen(str), PG_UTF8 as c_int, true);
    result = pg_parse_json(lex, sa);
    freeJsonLexContext(lex);

    if result == JSON_SUCCESS {
        bytes = build_mvndistinct(ps, str);
    }

    list_free((*ps).attnum_list);
    list_free_deep((*ps).distinct_items);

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
            errmsg!("malformed pg_ndistinct: \"%s\"", str),
            errdetail!("Input data must be valid JSON.")
        );
    }

    PG_RETURN_NULL!(fcinfo);
}

/*
 * pg_ndistinct_out
 *		output routine for type pg_ndistinct
 *
 * Produces a human-readable representation of the value.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_ndistinct_out(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_ndistinct_out);
    let data: *mut bytea = PG_GETARG_BYTEA_PP(fcinfo, 0);
    let ndist: *mut MVNDistinct = statext_ndistinct_deserialize(data);
    let mut i: c_int;
    let mut str = MaybeUninit::<StringInfoData>::uninit();

    initStringInfo(str.as_mut_ptr());
    appendStringInfoChar(str.as_mut_ptr(), b'[' as c_char);

    /* i is converted to unsigned int for the comparison with nitems */
    i = 0;
    while (i as c_uint) < (*ndist).nitems {
        let item: MVNDistinctItem = *items_at(ndist, i);

        if i > 0 {
            appendStringInfoString(str.as_mut_ptr(), c", ".as_ptr());
        }

        if item.nattributes <= 0 {
            elog!(ERROR, "invalid zero-length attribute array in MVNDistinct");
        }

        /* "{\"" PG_NDISTINCT_KEY_ATTRIBUTES "\": [%d" */
        appendStringInfo!(
            str.as_mut_ptr(),
            "{\"attributes\": [%d",
            *item.attributes as c_int
        );

        let mut j: c_int = 1;
        while j < item.nattributes {
            appendStringInfo!(
                str.as_mut_ptr(),
                ", %d",
                *item.attributes.offset(j as isize) as c_int
            );
            j += 1;
        }

        /*
         * "], \"" PG_NDISTINCT_KEY_NDISTINCT "\": %d}"
         *
         * (int) item.ndistinct: an estimate above INT_MAX can reach this
         * (ANALYZE on a table of more than 2^31 rows), where the conversion
         * is undefined in C and differs by CPU; see pg_sys::cconv.
         */
        appendStringInfo!(
            str.as_mut_ptr(),
            "], \"ndistinct\": %d}",
            pg_sys::cconv::double_to_int_as_c(item.ndistinct)
        );
        i += 1;
    }

    appendStringInfoChar(str.as_mut_ptr(), b']' as c_char);

    CStringGetDatum((*str.as_ptr()).data)
}

/*
 * pg_ndistinct_recv
 *		binary input routine for type pg_ndistinct
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_ndistinct_recv(_fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(pg_ndistinct_recv);
    ereport!(
        ERROR,
        errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
        errmsg!("cannot accept a value of type %s", c"pg_ndistinct")
    );

    /* PG_RETURN_VOID();			keep compiler quiet */
}

/*
 * pg_ndistinct_send
 *		binary output routine for type pg_ndistinct
 *
 * n-distinct is serialized into a bytea value, so let's send that.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pg_ndistinct_send(fcinfo: FunctionCallInfo) -> Datum {
    byteasend(fcinfo)
}
