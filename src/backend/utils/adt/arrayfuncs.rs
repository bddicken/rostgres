/*-------------------------------------------------------------------------
 *
 * arrayfuncs.rs
 *	  Support functions for arrays.
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 *
 * IDENTIFICATION
 *	  src/backend/utils/adt/arrayfuncs.rs
 *
 * Ported from arrayfuncs.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_long, c_uchar, c_uint, c_void};
use core::mem::{MaybeUninit, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{
    ERANGE, INT_MAX, errno, isdigit, isnan, memcmp, memcpy, memmove, memset, strcpy, strlen,
    strncmp, strtol,
};
use pg_sys::*;

pg_check_decl!(array_in(_));
pg_check_decl!(CopyArrayEls(_, _, _, _, _, _, _, _));
pg_check_decl!(array_out(_));
pg_check_decl!(array_recv(_));
pg_check_decl!(array_send(_));
pg_check_decl!(array_ndims(_));
pg_check_decl!(array_dims(_));
pg_check_decl!(array_lower(_));
pg_check_decl!(array_upper(_));
pg_check_decl!(array_length(_));
pg_check_decl!(array_cardinality(_));
pg_check_decl!(array_get_element(_, _, _, _, _, _, _, _));
pg_check_decl!(array_get_slice(_, _, _, _, _, _, _, _, _, _));
pg_check_decl!(array_set_element(_, _, _, _, _, _, _, _, _));
pg_check_decl!(array_set_slice(_, _, _, _, _, _, _, _, _, _, _, _));
pg_check_decl!(array_ref(_, _, _, _, _, _, _, _));
pg_check_decl!(array_set(_, _, _, _, _, _, _, _, _));
pg_check_decl!(array_map(_, _, _, _, _));
pg_check_decl!(construct_array(_, _, _, _, _, _));
pg_check_decl!(construct_array_builtin(_, _, _));
pg_check_decl!(construct_md_array(_, _, _, _, _, _, _, _, _));
pg_check_decl!(construct_empty_array(_));
pg_check_decl!(construct_empty_expanded_array(_, _, _));
pg_check_decl!(deconstruct_array(_, _, _, _, _, _, _, _));
pg_check_decl!(deconstruct_array_builtin(_, _, _, _, _));
pg_check_decl!(array_contains_nulls(_));
pg_check_decl!(array_eq(_));
pg_check_decl!(array_ne(_));
pg_check_decl!(array_lt(_));
pg_check_decl!(array_gt(_));
pg_check_decl!(array_le(_));
pg_check_decl!(array_ge(_));
pg_check_decl!(btarraycmp(_));
pg_check_decl!(hash_array(_));
pg_check_decl!(hash_array_extended(_));
pg_check_decl!(arrayoverlap(_));
pg_check_decl!(arraycontains(_));
pg_check_decl!(arraycontained(_));
pg_check_decl!(array_create_iterator(_, _, _));
pg_check_decl!(array_iterate(_, _, _));
pg_check_decl!(array_free_iterator(_));
pg_check_decl!(array_bitmap_copy(_, _, _, _, _));
pg_check_decl!(initArrayResult(_, _, _));
pg_check_decl!(initArrayResultWithSize(_, _, _, _));
pg_check_decl!(accumArrayResult(_, _, _, _, _));
pg_check_decl!(makeArrayResult(_, _));
pg_check_decl!(makeMdArrayResult(_, _, _, _, _, _));
pg_check_decl!(initArrayResultArr(_, _, _, _));
pg_check_decl!(accumArrayResultArr(_, _, _, _, _));
pg_check_decl!(makeArrayResultArr(_, _, _));
pg_check_decl!(initArrayResultAny(_, _, _));
pg_check_decl!(accumArrayResultAny(_, _, _, _, _));
pg_check_decl!(makeArrayResultAny(_, _, _));
pg_check_decl!(array_larger(_));
pg_check_decl!(array_smaller(_));
pg_check_decl!(generate_subscripts(_));
pg_check_decl!(generate_subscripts_nodir(_));
pg_check_decl!(array_fill_with_lower_bounds(_));
pg_check_decl!(array_fill(_));
pg_check_decl!(array_unnest(_));
pg_check_decl!(array_unnest_support(_));
pg_check_decl!(array_remove(_));
pg_check_decl!(array_replace(_));
pg_check_decl!(width_bucket_array(_));
pg_check_decl!(trim_array(_));

/*
 * GUC parameter
 */
#[unsafe(no_mangle)]
pub static mut Array_nulls: bool = true;

/* Array_nulls has the type utils/array.h declares for it */
const _: () = {
    #[allow(dead_code)]
    fn check() {
        let _: [*mut bool; 2] = [&raw mut pg_sys::Array_nulls, &raw mut Array_nulls];
    }
};

/*
 * Local definitions
 */
/* #define ASSGN "=" */
const ASSGN: *const c_char = c"=".as_ptr();

/*
 * #define AARR_FREE_IF_COPY(array,n) \
 *	do { \
 *		if (!VARATT_IS_EXPANDED_HEADER(array)) \
 *			PG_FREE_IF_COPY(array, n); \
 *	} while (0)
 *
 * fcinfo, which the macro uses implicitly, is passed explicitly.
 */
#[inline(always)]
unsafe fn AARR_FREE_IF_COPY<T>(fcinfo: FunctionCallInfo, array: *mut T, n: usize) {
    if !VARATT_IS_EXPANDED_HEADER(array) {
        PG_FREE_IF_COPY(fcinfo, array, n);
    }
}

/* ReadArrayToken return type */
/*
 * The enumerators are written as constants of the enum's type, which is
 * unsigned int (no enumerator is negative), as bindgen writes C enums.
 */
type ArrayToken = c_uint;
const ATOK_LEVEL_START: ArrayToken = 0;
const ATOK_LEVEL_END: ArrayToken = 1;
const ATOK_DELIM: ArrayToken = 2;
const ATOK_ELEM: ArrayToken = 3;
const ATOK_ELEM_NULL: ArrayToken = 4;
const ATOK_ERROR: ArrayToken = 5;

/* Working state for array_iterate() */
/*
 * utils/array.h only declares the struct (ArrayIterator is a pointer to
 * it); it is defined here, shadowing the opaque type of the bindings.
 */
#[repr(C)]
struct ArrayIteratorData {
    /* basic info about the array, set up during array_create_iterator() */
    arr: *mut ArrayType,    /* array we're iterating through */
    nullbitmap: *mut uint8, /* its null bitmap, if any */
    nitems: c_int,          /* total number of elements in array */
    typlen: int16,          /* element type's length */
    typbyval: bool,         /* element type's byval property */
    typalign: c_char,       /* element type's align property */
    typalignby: uint8,      /* typalign mapped to numeric alignment */

    /* information about the requested slice size */
    slice_ndim: c_int,        /* slice dimension, or 0 if not slicing */
    slice_len: c_int,         /* number of elements per slice */
    slice_dims: *mut c_int,   /* slice dims array */
    slice_lbound: *mut c_int, /* slice lbound array */
    slice_values: *mut Datum, /* workspace of length slice_len */
    slice_nulls: *mut bool,   /* workspace of length slice_len */

    /* current position information, updated on each iteration */
    data_ptr: *mut c_char, /* our current position in the array */
    current_item: c_int,   /* the item # we're at in the array */
}

/*
 * The C's forward declarations of its static functions have no Rust
 * equivalent and are left out.
 */

/*
 * array_in :
 *		  converts an array from the external format in "string" to
 *		  its internal format.
 *
 * return value :
 *		  the internal representation of the input array
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn array_in(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(array_in);
    let string: *mut c_char = PG_GETARG_CSTRING(fcinfo, 0); /* external form */
    let element_type: Oid = PG_GETARG_OID(fcinfo, 1); /* type of an array
     * element */
    let typmod: int32 = PG_GETARG_INT32(fcinfo, 2); /* typmod for array elements */
    let escontext: *mut Node = (*fcinfo).context;
    let typlen: c_int;
    let typbyval: bool;
    let typalign: c_char;
    let typalignby: uint8;
    let typdelim: c_char;
    let typioparam: Oid;
    let mut p: *mut c_char;
    /* filled in by ReadArrayStr */
    let mut nitems: c_int = 0;
    let mut values: *mut Datum = null_mut();
    let mut nulls: *mut bool = null_mut();
    let mut hasnulls: bool;
    let mut nbytes: int32;
    let dataoffset: int32;
    let retval: *mut ArrayType;
    /* filled in by ReadArrayDimensions */
    let mut ndim: c_int = 0;
    let mut dim: [c_int; MAXDIM as usize] = [0; MAXDIM as usize];
    let mut lBound: [c_int; MAXDIM as usize] = [0; MAXDIM as usize];
    let mut my_extra: *mut ArrayMetaState;

    /*
     * We arrange to look up info about element type, including its input
     * conversion proc, only once per series of calls, assuming the element
     * type doesn't change underneath us.
     */
    my_extra = (*(*fcinfo).flinfo).fn_extra as *mut ArrayMetaState;
    if my_extra.is_null() {
        (*(*fcinfo).flinfo).fn_extra =
            MemoryContextAlloc((*(*fcinfo).flinfo).fn_mcxt, size_of::<ArrayMetaState>());
        my_extra = (*(*fcinfo).flinfo).fn_extra as *mut ArrayMetaState;
        (*my_extra).element_type = !element_type;
    }

    if (*my_extra).element_type != element_type {
        /*
         * Get info about element type, including its input conversion proc
         */
        get_type_io_data(
            element_type,
            IOFunc_input,
            &raw mut (*my_extra).typlen,
            &raw mut (*my_extra).typbyval,
            &raw mut (*my_extra).typalign,
            &raw mut (*my_extra).typdelim,
            &raw mut (*my_extra).typioparam,
            &raw mut (*my_extra).typiofunc,
        );
        fmgr_info_cxt(
            (*my_extra).typiofunc,
            &raw mut (*my_extra).proc_,
            (*(*fcinfo).flinfo).fn_mcxt,
        );
        (*my_extra).element_type = element_type;
    }
    /* the int16 typlen is converted to int */
    typlen = (*my_extra).typlen as c_int;
    typbyval = (*my_extra).typbyval;
    typalign = (*my_extra).typalign;
    typalignby = typalign_to_alignby(typalign);
    typdelim = (*my_extra).typdelim;
    typioparam = (*my_extra).typioparam;

    /*
     * Initialize dim[] and lBound[] for ReadArrayStr, in case there is no
     * explicit dimension info.  (If there is, ReadArrayDimensions will
     * overwrite this.)
     */
    let mut i: c_int = 0;
    while i < MAXDIM {
        dim[i as usize] = -1; /* indicates "not yet known" */
        lBound[i as usize] = 1; /* default lower bound */
        i += 1;
    }

    /*
     * Start processing the input string.
     *
     * If the input string starts with dimension info, read and use that.
     * Otherwise, we'll determine the dimensions during ReadArrayStr.
     */
    p = string;
    if !ReadArrayDimensions(
        &raw mut p,
        &raw mut ndim,
        dim.as_mut_ptr(),
        lBound.as_mut_ptr(),
        string,
        escontext,
    ) {
        return 0 as Datum;
    }

    if ndim == 0 {
        /* No array dimensions, so next character should be a left brace */
        if *p != b'{' as c_char {
            ereturn!(
                escontext,
                0 as Datum,
                errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                errmsg!("malformed array literal: \"%s\"", string),
                errdetail!("Array value must start with \"{\" or dimension information.")
            );
        }
    } else {
        /* If array dimensions are given, expect '=' operator */
        if strncmp(p, ASSGN, strlen(ASSGN)) != 0 {
            ereturn!(
                escontext,
                0 as Datum,
                errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                errmsg!("malformed array literal: \"%s\"", string),
                errdetail!("Missing \"%s\" after array dimensions.", ASSGN)
            );
        }
        p = p.add(strlen(ASSGN));
        /* Allow whitespace after it */
        while scanner_isspace(*p) {
            p = p.add(1);
        }

        if *p != b'{' as c_char {
            ereturn!(
                escontext,
                0 as Datum,
                errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                errmsg!("malformed array literal: \"%s\"", string),
                errdetail!("Array contents must start with \"{\".")
            );
        }
    }

    /* Parse the value part, in the curly braces: { ... } */
    if !ReadArrayStr(
        &raw mut p,
        &raw mut (*my_extra).proc_,
        typioparam,
        typmod,
        typdelim,
        typlen,
        typbyval,
        typalign,
        &raw mut ndim,
        dim.as_mut_ptr(),
        &raw mut nitems,
        &raw mut values,
        &raw mut nulls,
        string,
        escontext,
    ) {
        return 0 as Datum;
    }

    /* only whitespace is allowed after the closing brace */
    while *p != 0 {
        let c: c_char = *p;
        p = p.add(1);
        if !scanner_isspace(c) {
            ereturn!(
                escontext,
                0 as Datum,
                errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                errmsg!("malformed array literal: \"%s\"", string),
                errdetail!("Junk after closing right brace.")
            );
        }
    }

    /* Empty array? */
    if nitems == 0 {
        return PointerGetDatum(construct_empty_array(element_type));
    }

    /*
     * Check for nulls, compute total data space needed
     */
    hasnulls = false;
    nbytes = 0;
    let mut i: c_int = 0;
    while i < nitems {
        if *nulls.offset(i as isize) {
            hasnulls = true;
        } else {
            /* let's just make sure data is not toasted */
            if typlen == -1 {
                *values.offset(i as isize) =
                    PointerGetDatum(PG_DETOAST_DATUM(*values.offset(i as isize)));
            }
            /*
             * The int32 nbytes is the cur_offset of the macros; the sum and
             * the alignment are computed in size_t (or, for a fixed length,
             * in int, with the same low bits) and truncated by the
             * assignment.
             */
            nbytes =
                att_addlength_datum(nbytes as Size, typlen, *values.offset(i as isize)) as int32;
            nbytes = att_nominal_alignby(nbytes as usize, typalignby as usize) as int32;
            /* check for overflow of total request */
            if !AllocSizeIsValid(nbytes as Size) {
                ereturn!(
                    escontext,
                    0 as Datum,
                    errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
                    errmsg!("array size exceeds the maximum allowed (%zu)", MaxAllocSize)
                );
            }
        }
        i += 1;
    }
    if hasnulls {
        /* the size_t overhead is truncated to the int32 */
        dataoffset = ARR_OVERHEAD_WITHNULLS(ndim, nitems) as int32;
        nbytes = nbytes.wrapping_add(dataoffset);
    } else {
        dataoffset = 0; /* marker for no null bitmap */
        /* int32 += size_t: computed in size_t, truncated */
        nbytes = (nbytes as Size).wrapping_add(ARR_OVERHEAD_NONULLS(ndim)) as int32;
    }

    /*
     * Construct the final array datum
     */
    retval = palloc0(nbytes as Size) as *mut ArrayType;
    SET_VARSIZE(retval, nbytes as Size);
    (*retval).ndim = ndim;
    (*retval).dataoffset = dataoffset;

    /*
     * This comes from the array's pg_type.typelem (which points to the base
     * data type's pg_type.oid) and stores system oids in user tables. This
     * oid must be preserved by binary upgrades.
     */
    (*retval).elemtype = element_type;
    memcpy(
        ARR_DIMS(retval) as *mut c_void,
        dim.as_ptr() as *const c_void,
        (ndim as usize).wrapping_mul(size_of::<c_int>()),
    );
    memcpy(
        ARR_LBOUND(retval) as *mut c_void,
        lBound.as_ptr() as *const c_void,
        (ndim as usize).wrapping_mul(size_of::<c_int>()),
    );

    CopyArrayEls(
        retval, values, nulls, nitems, typlen, typbyval, typalign, true,
    );

    pfree(values as *mut c_void);
    pfree(nulls as *mut c_void);

    PointerGetDatum(retval)
}

/*
 * ReadArrayDimensions
 *	 parses the array dimensions part of the input and converts the values
 *	 to internal format.
 *
 * On entry, *srcptr points to the string to parse. It is advanced to point
 * after whitespace (if any) and dimension info (if any).
 *
 * *ndim_p, dim[], and lBound[] are output variables. They are filled with the
 * number of dimensions (<= MAXDIM), the lengths of each dimension, and the
 * lower subscript bounds, respectively.  If no dimension info appears,
 * *ndim_p will be set to zero, and dim[] and lBound[] are unchanged.
 *
 * 'origStr' is the original input string, used only in error messages.
 * If *escontext points to an ErrorSaveContext, details of any error are
 * reported there.
 *
 * Result:
 *	true for success, false for failure (if escontext is provided).
 *
 * Note that dim[] and lBound[] are allocated by the caller, and must have
 * MAXDIM elements.
 */
unsafe fn ReadArrayDimensions(
    srcptr: *mut *mut c_char,
    ndim_p: *mut c_int,
    dim: *mut c_int,
    lBound: *mut c_int,
    origStr: *const c_char,
    escontext: *mut Node,
) -> bool {
    pg_func!(ReadArrayDimensions);
    let mut p: *mut c_char = *srcptr;
    let mut ndim: c_int;

    /*
     * Dimension info takes the form of one or more [n] or [m:n] items.  This
     * loop iterates once per dimension item.
     */
    ndim = 0;
    loop {
        let mut q: *mut c_char;
        /* filled in by ReadDimensionInt, or assigned below */
        let mut ub: c_int = 0;
        let mut i: c_int = 0;

        /*
         * Note: we currently allow whitespace between, but not within,
         * dimension items.
         */
        while scanner_isspace(*p) {
            p = p.add(1);
        }
        if *p != b'[' as c_char {
            break; /* no more dimension items */
        }
        p = p.add(1);
        if ndim >= MAXDIM {
            ereturn!(
                escontext,
                false,
                errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
                errmsg!(
                    "number of array dimensions exceeds the maximum allowed (%d)",
                    MAXDIM
                )
            );
        }

        q = p;
        if !ReadDimensionInt(&raw mut p, &raw mut i, origStr, escontext) {
            return false;
        }
        if p == q {
            /* no digits? */
            ereturn!(
                escontext,
                false,
                errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                errmsg!("malformed array literal: \"%s\"", origStr),
                errdetail!("\"[\" must introduce explicitly-specified array dimensions.")
            );
        }

        if *p == b':' as c_char {
            /* [m:n] format */
            *lBound.offset(ndim as isize) = i;
            p = p.add(1);
            q = p;
            if !ReadDimensionInt(&raw mut p, &raw mut ub, origStr, escontext) {
                return false;
            }
            if p == q {
                /* no digits? */
                ereturn!(
                    escontext,
                    false,
                    errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                    errmsg!("malformed array literal: \"%s\"", origStr),
                    errdetail!("Missing array dimension value.")
                );
            }
        } else {
            /* [n] format */
            *lBound.offset(ndim as isize) = 1;
            ub = i;
        }
        if *p != b']' as c_char {
            ereturn!(
                escontext,
                false,
                errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                errmsg!("malformed array literal: \"%s\"", origStr),
                errdetail!("Missing \"%s\" after array dimensions.", c"]".as_ptr())
            );
        }
        p = p.add(1);

        /*
         * Note: we could accept ub = lb-1 to represent a zero-length
         * dimension.  However, that would result in an empty array, for which
         * we don't keep any dimension data, so that e.g. [1:0] and [101:100]
         * would be equivalent.  Given the lack of field demand, there seems
         * little point in allowing such cases.
         */
        if ub < *lBound.offset(ndim as isize) {
            ereturn!(
                escontext,
                false,
                errcode(ERRCODE_ARRAY_SUBSCRIPT_ERROR),
                errmsg!("upper bound cannot be less than lower bound")
            );
        }

        /* Upper bound of INT_MAX must be disallowed, cf ArrayCheckBounds() */
        if ub == INT_MAX {
            ereturn!(
                escontext,
                false,
                errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
                errmsg!("array upper bound is too large: %d", ub)
            );
        }

        /* Compute "ub - lBound[ndim] + 1", detecting overflow */
        if pg_sub_s32_overflow(ub, *lBound.offset(ndim as isize), &raw mut ub)
            || pg_add_s32_overflow(ub, 1, &raw mut ub)
        {
            ereturn!(
                escontext,
                false,
                errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
                errmsg!("array size exceeds the maximum allowed (%zu)", MaxArraySize)
            );
        }

        *dim.offset(ndim as isize) = ub;
        ndim += 1;
    }

    *srcptr = p;
    *ndim_p = ndim;
    true
}

/*
 * ReadDimensionInt
 *	 parse an integer, for the array dimensions
 *
 * On entry, *srcptr points to the string to parse. It is advanced past the
 * digits of the integer. If there are no digits, returns true and leaves
 * *srcptr unchanged.
 *
 * Result:
 *	true for success, false for failure (if escontext is provided).
 *  On success, the parsed integer is returned in *result.
 */
unsafe fn ReadDimensionInt(
    srcptr: *mut *mut c_char,
    result: *mut c_int,
    origStr: *const c_char,
    escontext: *mut Node,
) -> bool {
    pg_func!(ReadDimensionInt);
    let p: *mut c_char = *srcptr;
    let l: c_long;

    /* origStr is not used, as in the C */
    let _ = origStr;

    /* don't accept leading whitespace */
    if isdigit(*p as c_uchar as c_int) == 0 && *p != b'-' as c_char && *p != b'+' as c_char {
        *result = 0;
        return true;
    }

    *errno() = 0;
    l = strtol(p, srcptr, 10);

    /* the int32 limits are converted to long for the comparisons */
    if *errno() == ERANGE || l > PG_INT32_MAX as c_long || l < PG_INT32_MIN as c_long {
        ereturn!(
            escontext,
            false,
            errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
            errmsg!("array bound is out of integer range")
        );
    }

    /* in range: tested just above */
    *result = l as c_int;
    true
}

/*
 * ReadArrayStr :
 *	 parses the array string pointed to by *srcptr and converts the values
 *	 to internal format.  Determines the array dimensions as it goes.
 *
 * On entry, *srcptr points to the string to parse (it must point to a '{').
 * On successful return, it is advanced to point past the closing '}'.
 *
 * If dimensions were specified explicitly, they are passed in *ndim_p and
 * dim[].  This function will check that the array values match the specified
 * dimensions.  If dimensions were not given, caller must pass *ndim_p == 0
 * and initialize all elements of dim[] to -1.  Then this function will
 * deduce the dimensions from the structure of the input and store them in
 * *ndim_p and the dim[] array.
 *
 * Element type information:
 *	inputproc: type-specific input procedure for element datatype.
 *	typioparam, typmod: auxiliary values to pass to inputproc.
 *	typdelim: the value delimiter (type-specific).
 *	typlen, typbyval, typalign: storage parameters of element datatype.
 *
 * Outputs:
 *  *ndim_p, dim: dimensions deduced from the input structure.
 *  *nitems_p: total number of elements.
 *	*values_p[]: palloc'd array, filled with converted data values.
 *	*nulls_p[]: palloc'd array, filled with is-null markers.
 *
 * 'origStr' is the original input string, used only in error messages.
 * If *escontext points to an ErrorSaveContext, details of any error are
 * reported there.
 *
 * Result:
 *	true for success, false for failure (if escontext is provided).
 */
#[allow(clippy::too_many_arguments)]
unsafe fn ReadArrayStr(
    srcptr: *mut *mut c_char,
    inputproc: *mut FmgrInfo,
    typioparam: Oid,
    typmod: int32,
    typdelim: c_char,
    typlen: c_int,
    typbyval: bool,
    typalign: c_char,
    ndim_p: *mut c_int,
    dim: *mut c_int,
    nitems_p: *mut c_int,
    values_p: *mut *mut Datum,
    nulls_p: *mut *mut bool,
    origStr: *const c_char,
    escontext: *mut Node,
) -> bool {
    pg_func!(ReadArrayStr);
    let mut ndim: c_int = *ndim_p;
    let dimensions_specified: bool = ndim != 0;
    let mut maxitems: c_int;
    let mut values: *mut Datum;
    let mut nulls: *mut bool;
    /* filled in by initStringInfo */
    let mut elembuf = MaybeUninit::<StringInfoData>::uninit();
    let elembuf: *mut StringInfoData = elembuf.as_mut_ptr();
    let mut nest_level: c_int;
    let mut nitems: c_int;
    let mut ndim_frozen: bool;
    let mut expect_delim: bool;
    let mut nelems: [c_int; MAXDIM as usize] = [0; MAXDIM as usize];

    /* typlen, typbyval and typalign are not used, as in the C */
    let _ = (typlen, typbyval, typalign);

    /* Allocate some starting output workspace; we'll enlarge as needed */
    maxitems = 16;
    values = palloc_array::<Datum>(maxitems as Size);
    nulls = palloc_array::<bool>(maxitems as Size);

    /* Allocate workspace to hold (string representation of) one element */
    initStringInfo(elembuf);

    /* Loop below assumes first token is ATOK_LEVEL_START */
    Assert!(**srcptr == b'{' as c_char);

    /* Parse tokens until we reach the matching right brace */
    nest_level = 0;
    nitems = 0;
    ndim_frozen = dimensions_specified;
    expect_delim = false;
    'dimension_error: {
        loop {
            let tok: ArrayToken;

            tok = ReadArrayToken(srcptr, elembuf, typdelim, origStr, escontext);

            match tok {
                ATOK_LEVEL_START => {
                    /* Can't write left brace where delim is expected */
                    if expect_delim {
                        /* '{' is an int */
                        ereturn!(
                            escontext,
                            false,
                            errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                            errmsg!("malformed array literal: \"%s\"", origStr),
                            errdetail!("Unexpected \"%c\" character.", b'{' as c_int)
                        );
                    }

                    /* Initialize element counting in the new level */
                    if nest_level >= MAXDIM {
                        ereturn!(
                            escontext,
                            false,
                            errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
                            errmsg!(
                                "number of array dimensions exceeds the maximum allowed (%d)",
                                MAXDIM
                            )
                        );
                    }

                    /* 0 <= nest_level < MAXDIM: tested just above */
                    nelems[nest_level as usize] = 0;
                    nest_level += 1;
                    if nest_level > ndim {
                        /* Can't increase ndim once it's frozen */
                        if ndim_frozen {
                            break 'dimension_error;
                        }
                        ndim = nest_level;
                    }
                }

                ATOK_LEVEL_END => {
                    /* Can't get here with nest_level == 0 */
                    Assert!(nest_level > 0);

                    /*
                     * We allow a right brace to terminate an empty sub-array,
                     * otherwise it must occur where we expect a delimiter.
                     */
                    if nelems[(nest_level - 1) as usize] > 0 && !expect_delim {
                        /* '}' is an int */
                        ereturn!(
                            escontext,
                            false,
                            errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                            errmsg!("malformed array literal: \"%s\"", origStr),
                            errdetail!("Unexpected \"%c\" character.", b'}' as c_int)
                        );
                    }
                    nest_level -= 1;
                    /* Nested sub-arrays count as elements of outer level */
                    if nest_level > 0 {
                        nelems[(nest_level - 1) as usize] += 1;
                    }

                    /*
                     * Note: if we had dimensionality info, then dim[nest_level]
                     * is initially non-negative, and we'll check each sub-array's
                     * length against that.
                     */
                    if *dim.offset(nest_level as isize) < 0 {
                        /* Save length of first sub-array of this level */
                        *dim.offset(nest_level as isize) = nelems[nest_level as usize];
                    } else if nelems[nest_level as usize] != *dim.offset(nest_level as isize) {
                        /* Subsequent sub-arrays must have same length */
                        break 'dimension_error;
                    }

                    /*
                     * Must have a delim or another right brace following, unless
                     * we have reached nest_level 0, where this won't matter.
                     */
                    expect_delim = true;
                }

                ATOK_DELIM => {
                    if !expect_delim {
                        /* the char typdelim is promoted to int */
                        ereturn!(
                            escontext,
                            false,
                            errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                            errmsg!("malformed array literal: \"%s\"", origStr),
                            errdetail!("Unexpected \"%c\" character.", typdelim as c_int)
                        );
                    }
                    expect_delim = false;
                }

                ATOK_ELEM | ATOK_ELEM_NULL => {
                    /* Can't get here with nest_level == 0 */
                    Assert!(nest_level > 0);

                    /* Disallow consecutive ELEM tokens */
                    if expect_delim {
                        ereturn!(
                            escontext,
                            false,
                            errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                            errmsg!("malformed array literal: \"%s\"", origStr),
                            errdetail!("Unexpected array element.")
                        );
                    }

                    /* Enlarge the values/nulls arrays if needed */
                    if nitems >= maxitems {
                        /* the int maxitems is converted to size_t */
                        if maxitems as Size >= MaxArraySize {
                            ereturn!(
                                escontext,
                                false,
                                errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
                                errmsg!(
                                    "array size exceeds the maximum allowed (%zu)",
                                    MaxArraySize
                                )
                            );
                        }
                        /*
                         * Min() compares in size_t; maxitems * 2 does not
                         * overflow, since maxitems < MaxArraySize, and the
                         * size_t result is converted back to int.
                         */
                        maxitems = Min((maxitems * 2) as Size, MaxArraySize) as c_int;
                        values = repalloc_array::<Datum>(values, maxitems as Size);
                        nulls = repalloc_array::<bool>(nulls, maxitems as Size);
                    }

                    /* Read the element's value, or check that NULL is allowed */
                    if !InputFunctionCallSafe(
                        inputproc,
                        if tok == ATOK_ELEM_NULL {
                            null_mut()
                        } else {
                            (*elembuf).data
                        },
                        typioparam,
                        typmod,
                        escontext,
                        values.offset(nitems as isize),
                    ) {
                        return false;
                    }
                    *nulls.offset(nitems as isize) = tok == ATOK_ELEM_NULL;
                    nitems += 1;

                    /*
                     * Once we have found an element, the number of dimensions can
                     * no longer increase, and subsequent elements must all be at
                     * the same nesting depth.
                     */
                    ndim_frozen = true;
                    if nest_level != ndim {
                        break 'dimension_error;
                    }
                    /* Count the new element */
                    nelems[(nest_level - 1) as usize] += 1;

                    /* Must have a delim or a right brace following */
                    expect_delim = true;
                }

                ATOK_ERROR => {
                    return false;
                }

                /* the C's switch covers every enumerator */
                _ => {}
            }
            if !(nest_level > 0) {
                break;
            }
        }

        /* Clean up and return results */
        pfree((*elembuf).data as *mut c_void);

        *ndim_p = ndim;
        *nitems_p = nitems;
        *values_p = values;
        *nulls_p = nulls;
        return true;
    }

    /* dimension_error: */
    if dimensions_specified {
        ereturn!(
            escontext,
            false,
            errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
            errmsg!("malformed array literal: \"%s\"", origStr),
            errdetail!("Specified array dimensions do not match array contents.")
        );
    } else {
        ereturn!(
            escontext,
            false,
            errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
            errmsg!("malformed array literal: \"%s\"", origStr),
            errdetail!("Multidimensional arrays must have sub-arrays with matching dimensions.")
        );
    }
}

/*
 * ReadArrayToken
 *	 read one token from an array value string
 *
 * Starts scanning from *srcptr.  On non-error return, *srcptr is
 * advanced past the token.
 *
 * If the token is ATOK_ELEM, the de-escaped string is returned in elembuf.
 */
unsafe fn ReadArrayToken(
    srcptr: *mut *mut c_char,
    elembuf: StringInfo,
    typdelim: c_char,
    origStr: *const c_char,
    escontext: *mut Node,
) -> ArrayToken {
    pg_func!(ReadArrayToken);
    let mut p: *mut c_char = *srcptr;
    let mut dstlen: c_int;
    let mut has_escapes: bool;

    resetStringInfo(elembuf);

    /*
     * The C's gotos: the first loop ends by jumping to quoted_element or
     * unquoted_element, and any of the three loops can jump to ending_error.
     * The labelled block is ending_error; the first loop's value says which
     * of the other two labels it jumps to.
     */
    'ending_error: {
        /* Identify token type.  Loop advances over leading whitespace. */
        let quoted: bool = loop {
            match *p as u8 {
                b'\0' => break 'ending_error,
                b'{' => {
                    *srcptr = p.add(1);
                    return ATOK_LEVEL_START;
                }
                b'}' => {
                    *srcptr = p.add(1);
                    return ATOK_LEVEL_END;
                }
                b'"' => {
                    p = p.add(1);
                    break true; /* goto quoted_element */
                }
                _ => {
                    if *p == typdelim {
                        *srcptr = p.add(1);
                        return ATOK_DELIM;
                    }
                    if scanner_isspace(*p) {
                        p = p.add(1);
                        continue;
                    }
                    break false; /* goto unquoted_element */
                }
            }
        };

        if quoted {
            /* quoted_element: */
            loop {
                match *p as u8 {
                    b'\0' => break 'ending_error,
                    b'\\' => {
                        /* Skip backslash, copy next character as-is. */
                        p = p.add(1);
                        if *p == 0 {
                            break 'ending_error;
                        }
                        appendStringInfoChar(elembuf, *p);
                        p = p.add(1);
                    }
                    b'"' => {
                        /*
                         * If next non-whitespace isn't typdelim or a brace, complain
                         * about incorrect quoting.  While we could leave such cases
                         * to be detected as incorrect token sequences, the resulting
                         * message wouldn't be as helpful.  (We could also give the
                         * incorrect-quoting error when next is '{', but treating that
                         * as a token sequence error seems better.)
                         */
                        loop {
                            p = p.add(1);
                            if *p == 0 {
                                break;
                            }
                            if *p == typdelim || *p == b'}' as c_char || *p == b'{' as c_char {
                                *srcptr = p;
                                return ATOK_ELEM;
                            }
                            if !scanner_isspace(*p) {
                                ereturn!(
                                    escontext,
                                    ATOK_ERROR,
                                    errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                                    errmsg!("malformed array literal: \"%s\"", origStr),
                                    errdetail!("Incorrectly quoted array element.")
                                );
                            }
                        }
                        break 'ending_error;
                    }
                    _ => {
                        appendStringInfoChar(elembuf, *p);
                        p = p.add(1);
                    }
                }
            }
        }

        /* unquoted_element: */

        /*
         * We don't include trailing whitespace in the result.  dstlen tracks how
         * much of the output string is known to not be trailing whitespace.
         */
        dstlen = 0;
        has_escapes = false;
        loop {
            match *p as u8 {
                b'\0' => break 'ending_error,
                b'{' => {
                    /* '{' is an int */
                    ereturn!(
                        escontext,
                        ATOK_ERROR,
                        errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                        errmsg!("malformed array literal: \"%s\"", origStr),
                        errdetail!("Unexpected \"%c\" character.", b'{' as c_int)
                    );
                }
                b'"' => {
                    /* Must double-quote all or none of an element. */
                    ereturn!(
                        escontext,
                        ATOK_ERROR,
                        errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
                        errmsg!("malformed array literal: \"%s\"", origStr),
                        errdetail!("Incorrectly quoted array element.")
                    );
                }
                b'\\' => {
                    /* Skip backslash, copy next character as-is. */
                    p = p.add(1);
                    if *p == 0 {
                        break 'ending_error;
                    }
                    appendStringInfoChar(elembuf, *p);
                    p = p.add(1);
                    dstlen = (*elembuf).len; /* treat it as non-whitespace */
                    has_escapes = true;
                }
                _ => {
                    /* End of elem? */
                    if *p == typdelim || *p == b'}' as c_char {
                        /* hack: truncate the output string to dstlen */
                        *(*elembuf).data.offset(dstlen as isize) = 0;
                        (*elembuf).len = dstlen;
                        *srcptr = p;
                        /* Check if it's unquoted "NULL" */
                        if Array_nulls
                            && !has_escapes
                            && pg_strcasecmp((*elembuf).data, c"NULL".as_ptr()) == 0
                        {
                            return ATOK_ELEM_NULL;
                        } else {
                            return ATOK_ELEM;
                        }
                    }
                    appendStringInfoChar(elembuf, *p);
                    if !scanner_isspace(*p) {
                        dstlen = (*elembuf).len;
                    }
                    p = p.add(1);
                }
            }
        }
    }

    /* ending_error: */
    ereturn!(
        escontext,
        ATOK_ERROR,
        errcode(ERRCODE_INVALID_TEXT_REPRESENTATION),
        errmsg!("malformed array literal: \"%s\"", origStr),
        errdetail!("Unexpected end of input.")
    );
}

/*
 * Copy data into an array object from a temporary array of Datums.
 *
 * array: array object (with header fields already filled in)
 * values: array of Datums to be copied
 * nulls: array of is-null flags (can be NULL if no nulls)
 * nitems: number of Datums to be copied
 * typbyval, typlen, typalign: info about element datatype
 * freedata: if true and element type is pass-by-ref, pfree data values
 * referenced by Datums after copying them.
 *
 * If the input data is of varlena type, the caller must have ensured that
 * the values are not toasted.  (Doing it here doesn't work since the
 * caller has already allocated space for the array...)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CopyArrayEls(
    array: *mut ArrayType,
    values: *const Datum,
    nulls: *const bool,
    nitems: c_int,
    typlen: c_int,
    typbyval: bool,
    typalign: c_char,
    mut freedata: bool,
) {
    pg_func!(CopyArrayEls);
    let mut p: *mut c_char = ARR_DATA_PTR(array);
    let mut bitmap: *mut uint8 = ARR_NULLBITMAP(array);
    let mut bitval: c_int = 0;
    let mut bitmask: c_int = 1;
    let typalignby: uint8 = typalign_to_alignby(typalign);
    let mut i: c_int;

    if typbyval {
        freedata = false;
    }

    i = 0;
    while i < nitems {
        if !nulls.is_null() && *nulls.offset(i as isize) {
            if bitmap.is_null() {
                /* shouldn't happen */
                elog!(ERROR, "null array element where not supported");
            }
            /* bitmap bit stays 0 */
        } else {
            bitval |= bitmask;
            /* char * += int */
            p = p.offset(ArrayCastAndSet(
                *values.offset(i as isize),
                typlen,
                typbyval,
                typalignby,
                p,
            ) as isize);
            if freedata {
                pfree(DatumGetPointer(*values.offset(i as isize)));
            }
        }
        if !bitmap.is_null() {
            bitmask <<= 1;
            if bitmask == 0x100 {
                /* the int is truncated to the uint8 */
                *bitmap = bitval as uint8;
                bitmap = bitmap.add(1);
                bitval = 0;
                bitmask = 1;
            }
        }
        i += 1;
    }

    if !bitmap.is_null() && bitmask != 1 {
        *bitmap = bitval as uint8;
    }
}

/*
 * array_out :
 *		   takes the internal representation of an array and returns a string
 *		  containing the array in its external format.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn array_out(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(array_out);
    let v: *mut AnyArrayType = PG_GETARG_ANY_ARRAY_P(fcinfo, 0);
    let element_type: Oid = AARR_ELEMTYPE(v);
    let typlen: c_int;
    let typbyval: bool;
    let typalign: c_char;
    let typdelim: c_char;
    let mut p: *mut c_char;
    let mut tmp: *mut c_char;
    let retval: *mut c_char;
    let values: *mut *mut c_char;
    let mut dims_str: [c_char; ((MAXDIM * 33) + 2) as usize] = [0; ((MAXDIM * 33) + 2) as usize];

    /*
     * 33 per dim since we assume 15 digits per number + ':' +'[]'
     *
     * +2 allows for assignment operator + trailing null
     */
    let needquotes: *mut bool;
    let mut needdims: bool = false;
    let mut overall_length: usize;
    let nitems: c_int;
    let mut i: c_int;
    let mut j: c_int;
    let mut k: c_int;
    let mut indx: [c_int; MAXDIM as usize] = [0; MAXDIM as usize];
    let ndim: c_int;
    let dims: *mut c_int;
    let lb: *mut c_int;
    /* filled in by array_iter_setup */
    let mut iter = MaybeUninit::<array_iter>::uninit();
    let iter: *mut array_iter = iter.as_mut_ptr();
    let mut my_extra: *mut ArrayMetaState;

    /*
     * We arrange to look up info about element type, including its output
     * conversion proc, only once per series of calls, assuming the element
     * type doesn't change underneath us.
     */
    my_extra = (*(*fcinfo).flinfo).fn_extra as *mut ArrayMetaState;
    if my_extra.is_null() {
        (*(*fcinfo).flinfo).fn_extra =
            MemoryContextAlloc((*(*fcinfo).flinfo).fn_mcxt, size_of::<ArrayMetaState>());
        my_extra = (*(*fcinfo).flinfo).fn_extra as *mut ArrayMetaState;
        (*my_extra).element_type = !element_type;
    }

    if (*my_extra).element_type != element_type {
        /*
         * Get info about element type, including its output conversion proc
         */
        get_type_io_data(
            element_type,
            IOFunc_output,
            &raw mut (*my_extra).typlen,
            &raw mut (*my_extra).typbyval,
            &raw mut (*my_extra).typalign,
            &raw mut (*my_extra).typdelim,
            &raw mut (*my_extra).typioparam,
            &raw mut (*my_extra).typiofunc,
        );
        fmgr_info_cxt(
            (*my_extra).typiofunc,
            &raw mut (*my_extra).proc_,
            (*(*fcinfo).flinfo).fn_mcxt,
        );
        (*my_extra).element_type = element_type;
    }
    /* the int16 typlen is converted to int */
    typlen = (*my_extra).typlen as c_int;
    typbyval = (*my_extra).typbyval;
    typalign = (*my_extra).typalign;
    typdelim = (*my_extra).typdelim;

    ndim = AARR_NDIM(v);
    dims = AARR_DIMS(v);
    lb = AARR_LBOUND(v);
    nitems = ArrayGetNItems(ndim, dims);

    if nitems == 0 {
        retval = pstrdup(c"{}".as_ptr());
        return CStringGetDatum(retval);
    }

    /*
     * we will need to add explicit dimensions if any dimension has a lower
     * bound other than one
     */
    i = 0;
    while i < ndim {
        if *lb.offset(i as isize) != 1 {
            needdims = true;
            break;
        }
        i += 1;
    }

    /*
     * Convert all values to string form, count total space needed (including
     * any overhead such as escaping backslashes), and detect whether each
     * item needs double quotes.
     */
    /* int * size_t is computed in size_t */
    values = palloc((nitems as usize).wrapping_mul(size_of::<*mut c_char>())) as *mut *mut c_char;
    needquotes = palloc((nitems as usize).wrapping_mul(size_of::<bool>())) as *mut bool;
    overall_length = 0;

    array_iter_setup(iter, v, typlen, typbyval, typalign);

    i = 0;
    while i < nitems {
        let itemvalue: Datum;
        /* filled in by array_iter_next */
        let mut isnull: bool = false;
        let mut needquote: bool;

        /* Get source element, checking for NULL */
        itemvalue = array_iter_next(iter, &raw mut isnull, i);

        if isnull {
            *values.offset(i as isize) = pstrdup(c"NULL".as_ptr());
            overall_length = overall_length.wrapping_add(4);
            needquote = false;
        } else {
            *values.offset(i as isize) = OutputFunctionCall(&raw mut (*my_extra).proc_, itemvalue);

            /* count data plus backslashes; detect chars needing quotes */
            if *(*values.offset(i as isize)).offset(0) == 0 {
                needquote = true; /* force quotes for empty string */
            } else if pg_strcasecmp(*values.offset(i as isize), c"NULL".as_ptr()) == 0 {
                needquote = true; /* force quotes for literal NULL */
            } else {
                needquote = false;
            }

            tmp = *values.offset(i as isize);
            while *tmp != 0 {
                let ch: c_char = *tmp;

                overall_length = overall_length.wrapping_add(1);
                if ch == b'"' as c_char || ch == b'\\' as c_char {
                    needquote = true;
                    overall_length = overall_length.wrapping_add(1);
                } else if ch == b'{' as c_char
                    || ch == b'}' as c_char
                    || ch == typdelim
                    || scanner_isspace(ch)
                {
                    needquote = true;
                }
                tmp = tmp.add(1);
            }
        }

        *needquotes.offset(i as isize) = needquote;

        /* Count the pair of double quotes, if needed */
        if needquote {
            overall_length = overall_length.wrapping_add(2);
        }
        /* and the comma (or other typdelim delimiter) */
        overall_length = overall_length.wrapping_add(1);
        i += 1;
    }

    /*
     * The very last array element doesn't have a typdelim delimiter after it,
     * but that's OK; that space is needed for the trailing '\0'.
     *
     * Now count total number of curly brace pairs in output string.
     */
    i = 0;
    j = 0;
    k = 1;
    while i < ndim {
        j = j.wrapping_add(k);
        k = k.wrapping_mul(*dims.offset(i as isize));
        i += 1;
    }
    /* 2 * j is an int, converted to size_t by the += */
    overall_length = overall_length.wrapping_add(2i32.wrapping_mul(j) as usize);

    /* Format explicit dimensions if required */
    dims_str[0] = 0;
    if needdims {
        let mut ptr: *mut c_char = dims_str.as_mut_ptr();

        i = 0;
        while i < ndim {
            sprintf!(
                ptr,
                "[%d:%d]",
                *lb.offset(i as isize),
                (*lb.offset(i as isize))
                    .wrapping_add(*dims.offset(i as isize))
                    .wrapping_sub(1)
            );
            ptr = ptr.add(strlen(ptr));
            i += 1;
        }
        *ptr = *ASSGN;
        ptr = ptr.add(1);
        *ptr = 0;
        /* the ptrdiff_t is converted to size_t by the += */
        overall_length = overall_length.wrapping_add(ptr.offset_from(dims_str.as_ptr()) as usize);
    }

    /* Now construct the output string */
    retval = palloc(overall_length) as *mut c_char;
    p = retval;

    /*
     * #define APPENDSTR(str)	(strcpy(p, (str)), p += strlen(p))
     * #define APPENDCHAR(ch)	(*p++ = (ch), *p = '\0')
     *
     * The macros use the local p; the functions take its address.
     */
    #[inline(always)]
    unsafe fn APPENDSTR(p: *mut *mut c_char, str: *const c_char) {
        strcpy(*p, str);
        *p = (*p).add(strlen(*p));
    }
    #[inline(always)]
    unsafe fn APPENDCHAR(p: *mut *mut c_char, ch: c_char) {
        **p = ch;
        *p = (*p).add(1);
        **p = 0;
    }

    if needdims {
        APPENDSTR(&raw mut p, dims_str.as_ptr());
    }
    APPENDCHAR(&raw mut p, b'{' as c_char);
    /*
     * ndim comes from the array value and is not checked against MAXDIM
     * here, so indx[] is read and written through a pointer, as the C
     * indexes it.
     */
    i = 0;
    while i < ndim {
        *indx.as_mut_ptr().offset(i as isize) = 0;
        i += 1;
    }
    j = 0;
    k = 0;
    loop {
        i = j;
        while i < ndim - 1 {
            APPENDCHAR(&raw mut p, b'{' as c_char);
            i += 1;
        }

        if *needquotes.offset(k as isize) {
            APPENDCHAR(&raw mut p, b'"' as c_char);
            tmp = *values.offset(k as isize);
            while *tmp != 0 {
                let ch: c_char = *tmp;

                if ch == b'"' as c_char || ch == b'\\' as c_char {
                    *p = b'\\' as c_char;
                    p = p.add(1);
                }
                *p = ch;
                p = p.add(1);
                tmp = tmp.add(1);
            }
            *p = 0;
            APPENDCHAR(&raw mut p, b'"' as c_char);
        } else {
            APPENDSTR(&raw mut p, *values.offset(k as isize));
        }
        pfree(*values.offset(k as isize) as *mut c_void);
        k += 1;

        i = ndim - 1;
        while i >= 0 {
            *indx.as_mut_ptr().offset(i as isize) += 1;
            if *indx.as_ptr().offset(i as isize) < *dims.offset(i as isize) {
                APPENDCHAR(&raw mut p, typdelim);
                break;
            } else {
                *indx.as_mut_ptr().offset(i as isize) = 0;
                APPENDCHAR(&raw mut p, b'}' as c_char);
            }
            i -= 1;
        }
        j = i;
        if !(j != -1) {
            break;
        }
    }

    /* #undef APPENDSTR, #undef APPENDCHAR: the functions are local to this one */

    /* Assert that we calculated the string length accurately */
    Assert!(overall_length == (p.offset_from(retval) + 1) as usize);

    pfree(values as *mut c_void);
    pfree(needquotes as *mut c_void);

    CStringGetDatum(retval)
}

/*
 * array_recv :
 *		  converts an array from the external binary format to
 *		  its internal format.
 *
 * return value :
 *		  the internal representation of the input array
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn array_recv(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(array_recv);
    let buf: StringInfo = PG_GETARG_POINTER(fcinfo, 0) as StringInfo;
    let spec_element_type: Oid = PG_GETARG_OID(fcinfo, 1); /* type of an array
     * element */
    let typmod: int32 = PG_GETARG_INT32(fcinfo, 2); /* typmod for array elements */
    let mut element_type: Oid;
    let typlen: c_int;
    let typbyval: bool;
    let typalign: c_char;
    let typioparam: Oid;
    let mut i: c_int;
    let nitems: c_int;
    let dataPtr: *mut Datum;
    let nullsPtr: *mut bool;
    /* filled in by ReadArrayBinary */
    let mut hasnulls: bool = false;
    let mut nbytes: int32 = 0;
    let dataoffset: int32;
    let retval: *mut ArrayType;
    let ndim: c_int;
    let flags: c_int;
    let mut dim: [c_int; MAXDIM as usize] = [0; MAXDIM as usize];
    let mut lBound: [c_int; MAXDIM as usize] = [0; MAXDIM as usize];
    let mut my_extra: *mut ArrayMetaState;

    /* Get the array header information */
    /* the unsigned int is converted to int by the assignment */
    ndim = pq_getmsgint(buf, 4) as c_int;
    if ndim < 0 {
        /* we do allow zero-dimension arrays */
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_BINARY_REPRESENTATION),
            errmsg!("invalid number of dimensions: %d", ndim)
        );
    }
    if ndim > MAXDIM {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
            errmsg!(
                "number of array dimensions (%d) exceeds the maximum allowed (%d)",
                ndim,
                MAXDIM
            )
        );
    }

    flags = pq_getmsgint(buf, 4) as c_int;
    if flags != 0 && flags != 1 {
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_BINARY_REPRESENTATION),
            errmsg!("invalid array flags")
        );
    }

    /* Check element type recorded in the data */
    element_type = pq_getmsgint(buf, size_of::<Oid>() as c_int);

    /*
     * From a security standpoint, it doesn't matter whether the input's
     * element type matches what we expect: the element type's receive
     * function has to be robust enough to cope with invalid data.  However,
     * from a user-friendliness standpoint, it's nicer to complain about type
     * mismatches than to throw "improper binary format" errors.  But there's
     * a problem: only built-in types have OIDs that are stable enough to
     * believe that a mismatch is a real issue.  So complain only if both OIDs
     * are in the built-in range.  Otherwise, carry on with the element type
     * we "should" be getting.
     */
    if element_type != spec_element_type {
        /* the int constant is converted to Oid for the comparisons */
        if element_type < FirstGenbkiObjectId as Oid
            && spec_element_type < FirstGenbkiObjectId as Oid
        {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATATYPE_MISMATCH),
                errmsg!(
                    "binary data has array element type %u (%s) instead of expected %u (%s)",
                    element_type,
                    format_type_extended(element_type, -1, FORMAT_TYPE_ALLOW_INVALID as uint16),
                    spec_element_type,
                    format_type_extended(
                        spec_element_type,
                        -1,
                        FORMAT_TYPE_ALLOW_INVALID as uint16
                    )
                )
            );
        }
        element_type = spec_element_type;
    }

    i = 0;
    while i < ndim {
        dim[i as usize] = pq_getmsgint(buf, 4) as c_int;
        lBound[i as usize] = pq_getmsgint(buf, 4) as c_int;
        i += 1;
    }

    /* This checks for overflow of array dimensions */
    nitems = ArrayGetNItems(ndim, dim.as_ptr());
    ArrayCheckBounds(ndim, dim.as_ptr(), lBound.as_ptr());

    /*
     * We arrange to look up info about element type, including its receive
     * conversion proc, only once per series of calls, assuming the element
     * type doesn't change underneath us.
     */
    my_extra = (*(*fcinfo).flinfo).fn_extra as *mut ArrayMetaState;
    if my_extra.is_null() {
        (*(*fcinfo).flinfo).fn_extra =
            MemoryContextAlloc((*(*fcinfo).flinfo).fn_mcxt, size_of::<ArrayMetaState>());
        my_extra = (*(*fcinfo).flinfo).fn_extra as *mut ArrayMetaState;
        (*my_extra).element_type = !element_type;
    }

    if (*my_extra).element_type != element_type {
        /* Get info about element type, including its receive proc */
        get_type_io_data(
            element_type,
            IOFunc_receive,
            &raw mut (*my_extra).typlen,
            &raw mut (*my_extra).typbyval,
            &raw mut (*my_extra).typalign,
            &raw mut (*my_extra).typdelim,
            &raw mut (*my_extra).typioparam,
            &raw mut (*my_extra).typiofunc,
        );
        if !OidIsValid((*my_extra).typiofunc) {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_FUNCTION),
                errmsg!(
                    "no binary input function available for type %s",
                    format_type_be(element_type)
                )
            );
        }
        fmgr_info_cxt(
            (*my_extra).typiofunc,
            &raw mut (*my_extra).proc_,
            (*(*fcinfo).flinfo).fn_mcxt,
        );
        (*my_extra).element_type = element_type;
    }

    if nitems == 0 {
        /* Return empty array ... but not till we've validated element_type */
        return PointerGetDatum(construct_empty_array(element_type));
    }

    /* the int16 typlen is converted to int */
    typlen = (*my_extra).typlen as c_int;
    typbyval = (*my_extra).typbyval;
    typalign = (*my_extra).typalign;
    typioparam = (*my_extra).typioparam;

    /* int * size_t is computed in size_t */
    dataPtr = palloc((nitems as usize).wrapping_mul(size_of::<Datum>())) as *mut Datum;
    nullsPtr = palloc((nitems as usize).wrapping_mul(size_of::<bool>())) as *mut bool;
    ReadArrayBinary(
        buf,
        nitems,
        &raw mut (*my_extra).proc_,
        typioparam,
        typmod,
        typlen,
        typbyval,
        typalign,
        dataPtr,
        nullsPtr,
        &raw mut hasnulls,
        &raw mut nbytes,
    );
    if hasnulls {
        /* the size_t overhead is truncated to the int32 */
        dataoffset = ARR_OVERHEAD_WITHNULLS(ndim, nitems) as int32;
        nbytes = nbytes.wrapping_add(dataoffset);
    } else {
        dataoffset = 0; /* marker for no null bitmap */
        /* int32 += size_t: computed in size_t, truncated */
        nbytes = (nbytes as Size).wrapping_add(ARR_OVERHEAD_NONULLS(ndim)) as int32;
    }
    retval = palloc0(nbytes as Size) as *mut ArrayType;
    SET_VARSIZE(retval, nbytes as Size);
    (*retval).ndim = ndim;
    (*retval).dataoffset = dataoffset;
    (*retval).elemtype = element_type;
    memcpy(
        ARR_DIMS(retval) as *mut c_void,
        dim.as_ptr() as *const c_void,
        (ndim as usize).wrapping_mul(size_of::<c_int>()),
    );
    memcpy(
        ARR_LBOUND(retval) as *mut c_void,
        lBound.as_ptr() as *const c_void,
        (ndim as usize).wrapping_mul(size_of::<c_int>()),
    );

    CopyArrayEls(
        retval, dataPtr, nullsPtr, nitems, typlen, typbyval, typalign, true,
    );

    pfree(dataPtr as *mut c_void);
    pfree(nullsPtr as *mut c_void);

    PointerGetDatum(retval)
}

/*
 * ReadArrayBinary:
 *	 collect the data elements of an array being read in binary style.
 *
 * Inputs:
 *	buf: the data buffer to read from.
 *	nitems: total number of array elements (already read).
 *	receiveproc: type-specific receive procedure for element datatype.
 *	typioparam, typmod: auxiliary values to pass to receiveproc.
 *	typlen, typbyval, typalign: storage parameters of element datatype.
 *
 * Outputs:
 *	values[]: filled with converted data values.
 *	nulls[]: filled with is-null markers.
 *	*hasnulls: set true iff there are any null elements.
 *	*nbytes: set to total size of data area needed (including alignment
 *		padding but not including array header overhead).
 *
 * Note that values[] and nulls[] are allocated by the caller, and must have
 * nitems elements.
 */
#[allow(clippy::too_many_arguments)]
unsafe fn ReadArrayBinary(
    buf: StringInfo,
    nitems: c_int,
    receiveproc: *mut FmgrInfo,
    typioparam: Oid,
    typmod: int32,
    typlen: c_int,
    typbyval: bool,
    typalign: c_char,
    values: *mut Datum,
    nulls: *mut bool,
    hasnulls: *mut bool,
    nbytes: *mut int32,
) {
    pg_func!(ReadArrayBinary);
    let mut i: c_int;
    let mut hasnull: bool;
    let mut totbytes: int32;
    let typalignby: uint8 = typalign_to_alignby(typalign);

    /* typbyval is not used, as in the C */
    let _ = typbyval;

    i = 0;
    while i < nitems {
        let itemlen: c_int;
        /* filled in by initReadOnlyStringInfo */
        let mut elem_buf = MaybeUninit::<StringInfoData>::uninit();
        let elem_buf: *mut StringInfoData = elem_buf.as_mut_ptr();

        /* Get and check the item length */
        itemlen = pq_getmsgint(buf, 4) as c_int;
        if itemlen < -1 || itemlen > ((*buf).len - (*buf).cursor) {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_BINARY_REPRESENTATION),
                errmsg!("insufficient data left in message")
            );
        }

        if itemlen == -1 {
            /* -1 length means NULL */
            *values.offset(i as isize) =
                ReceiveFunctionCall(receiveproc, null_mut(), typioparam, typmod);
            *nulls.offset(i as isize) = true;
            i += 1;
            continue;
        }

        /*
         * Rather than copying data around, we just initialize a StringInfo
         * pointing to the correct portion of the message buffer.
         */
        initReadOnlyStringInfo(
            elem_buf,
            (*buf).data.offset((*buf).cursor as isize),
            itemlen,
        );

        (*buf).cursor += itemlen;

        /* Now call the element's receiveproc */
        *values.offset(i as isize) = ReceiveFunctionCall(receiveproc, elem_buf, typioparam, typmod);
        *nulls.offset(i as isize) = false;

        /* Trouble if it didn't eat the whole buffer */
        if (*elem_buf).cursor != itemlen {
            ereport!(
                ERROR,
                errcode(ERRCODE_INVALID_BINARY_REPRESENTATION),
                errmsg!("improper binary format in array element %d", i + 1)
            );
        }
        i += 1;
    }

    /*
     * Check for nulls, compute total data space needed
     */
    hasnull = false;
    totbytes = 0;
    i = 0;
    while i < nitems {
        if *nulls.offset(i as isize) {
            hasnull = true;
        } else {
            /* let's just make sure data is not toasted */
            if typlen == -1 {
                *values.offset(i as isize) =
                    PointerGetDatum(PG_DETOAST_DATUM(*values.offset(i as isize)));
            }
            /* computed as in array_in */
            totbytes =
                att_addlength_datum(totbytes as Size, typlen, *values.offset(i as isize)) as int32;
            totbytes = att_nominal_alignby(totbytes as usize, typalignby as usize) as int32;
            /* check for overflow of total request */
            if !AllocSizeIsValid(totbytes as Size) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
                    errmsg!("array size exceeds the maximum allowed (%zu)", MaxAllocSize)
                );
            }
        }
        i += 1;
    }
    *hasnulls = hasnull;
    *nbytes = totbytes;
}

/*
 * array_send :
 *		  takes the internal representation of an array and returns a bytea
 *		  containing the array in its external binary format.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn array_send(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(array_send);
    let v: *mut AnyArrayType = PG_GETARG_ANY_ARRAY_P(fcinfo, 0);
    let element_type: Oid = AARR_ELEMTYPE(v);
    let typlen: c_int;
    let typbyval: bool;
    let typalign: c_char;
    let nitems: c_int;
    let mut i: c_int;
    let ndim: c_int;
    let dim: *mut c_int;
    let lb: *mut c_int;
    /* filled in by pq_begintypsend */
    let mut buf = MaybeUninit::<StringInfoData>::uninit();
    let buf: *mut StringInfoData = buf.as_mut_ptr();
    /* filled in by array_iter_setup */
    let mut iter = MaybeUninit::<array_iter>::uninit();
    let iter: *mut array_iter = iter.as_mut_ptr();
    let mut my_extra: *mut ArrayMetaState;

    /*
     * We arrange to look up info about element type, including its send
     * conversion proc, only once per series of calls, assuming the element
     * type doesn't change underneath us.
     */
    my_extra = (*(*fcinfo).flinfo).fn_extra as *mut ArrayMetaState;
    if my_extra.is_null() {
        (*(*fcinfo).flinfo).fn_extra =
            MemoryContextAlloc((*(*fcinfo).flinfo).fn_mcxt, size_of::<ArrayMetaState>());
        my_extra = (*(*fcinfo).flinfo).fn_extra as *mut ArrayMetaState;
        (*my_extra).element_type = !element_type;
    }

    if (*my_extra).element_type != element_type {
        /* Get info about element type, including its send proc */
        get_type_io_data(
            element_type,
            IOFunc_send,
            &raw mut (*my_extra).typlen,
            &raw mut (*my_extra).typbyval,
            &raw mut (*my_extra).typalign,
            &raw mut (*my_extra).typdelim,
            &raw mut (*my_extra).typioparam,
            &raw mut (*my_extra).typiofunc,
        );
        if !OidIsValid((*my_extra).typiofunc) {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_FUNCTION),
                errmsg!(
                    "no binary output function available for type %s",
                    format_type_be(element_type)
                )
            );
        }
        fmgr_info_cxt(
            (*my_extra).typiofunc,
            &raw mut (*my_extra).proc_,
            (*(*fcinfo).flinfo).fn_mcxt,
        );
        (*my_extra).element_type = element_type;
    }
    /* the int16 typlen is converted to int */
    typlen = (*my_extra).typlen as c_int;
    typbyval = (*my_extra).typbyval;
    typalign = (*my_extra).typalign;

    ndim = AARR_NDIM(v);
    dim = AARR_DIMS(v);
    lb = AARR_LBOUND(v);
    nitems = ArrayGetNItems(ndim, dim);

    pq_begintypsend(buf);

    /* Send the array header information */
    /* each int is converted to the uint32 parameter */
    pq_sendint32(buf, ndim as uint32);
    pq_sendint32(buf, if AARR_HASNULL(v) { 1 } else { 0 });
    pq_sendint32(buf, element_type);
    i = 0;
    while i < ndim {
        pq_sendint32(buf, *dim.offset(i as isize) as uint32);
        pq_sendint32(buf, *lb.offset(i as isize) as uint32);
        i += 1;
    }

    /* Send the array elements using the element's own sendproc */
    array_iter_setup(iter, v, typlen, typbyval, typalign);

    i = 0;
    while i < nitems {
        let itemvalue: Datum;
        /* filled in by array_iter_next */
        let mut isnull: bool = false;

        /* Get source element, checking for NULL */
        itemvalue = array_iter_next(iter, &raw mut isnull, i);

        if isnull {
            /* -1 length means a NULL */
            pq_sendint32(buf, -1i32 as uint32);
        } else {
            let outputbytes: *mut bytea;

            outputbytes = SendFunctionCall(&raw mut (*my_extra).proc_, itemvalue);
            /*
             * VARSIZE() - VARHDRSZ is computed in size_t and converted to the
             * uint32 and int parameters.
             */
            pq_sendint32(
                buf,
                VARSIZE(outputbytes).wrapping_sub(VARHDRSZ as Size) as uint32,
            );
            pq_sendbytes(
                buf,
                VARDATA(outputbytes) as *const c_void,
                VARSIZE(outputbytes).wrapping_sub(VARHDRSZ as Size) as c_int,
            );
            pfree(outputbytes as *mut c_void);
        }
        i += 1;
    }

    PointerGetDatum(pq_endtypsend(buf))
}

/*
 * array_ndims :
 *		  returns the number of dimensions of the array pointed to by "v"
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn array_ndims(fcinfo: FunctionCallInfo) -> Datum {
    let v: *mut AnyArrayType = PG_GETARG_ANY_ARRAY_P(fcinfo, 0);

    /* Sanity check: does it look like an array at all? */
    if AARR_NDIM(v) <= 0 || AARR_NDIM(v) > MAXDIM {
        PG_RETURN_NULL!(fcinfo);
    }

    Int32GetDatum(AARR_NDIM(v))
}

/*
 * array_dims :
 *		  returns the dimensions of the array pointed to by "v", as a "text"
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn array_dims(fcinfo: FunctionCallInfo) -> Datum {
    let v: *mut AnyArrayType = PG_GETARG_ANY_ARRAY_P(fcinfo, 0);
    let mut p: *mut c_char;
    let mut i: c_int;
    let dimv: *mut c_int;
    let lb: *mut c_int;

    /*
     * 33 since we assume 15 digits per number + ':' +'[]'
     *
     * +1 for trailing null
     */
    let mut buf: [c_char; (MAXDIM * 33 + 1) as usize] = [0; (MAXDIM * 33 + 1) as usize];

    /* Sanity check: does it look like an array at all? */
    if AARR_NDIM(v) <= 0 || AARR_NDIM(v) > MAXDIM {
        PG_RETURN_NULL!(fcinfo);
    }

    dimv = AARR_DIMS(v);
    lb = AARR_LBOUND(v);

    p = buf.as_mut_ptr();
    i = 0;
    while i < AARR_NDIM(v) {
        sprintf!(
            p,
            "[%d:%d]",
            *lb.offset(i as isize),
            (*dimv.offset(i as isize))
                .wrapping_add(*lb.offset(i as isize))
                .wrapping_sub(1)
        );
        p = p.add(strlen(p));
        i += 1;
    }

    PointerGetDatum(cstring_to_text(buf.as_ptr()))
}

/*
 * array_lower :
 *		returns the lower dimension, of the DIM requested, for
 *		the array pointed to by "v", as an int4
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn array_lower(fcinfo: FunctionCallInfo) -> Datum {
    let v: *mut AnyArrayType = PG_GETARG_ANY_ARRAY_P(fcinfo, 0);
    let reqdim: c_int = PG_GETARG_INT32(fcinfo, 1);
    let lb: *mut c_int;
    let result: c_int;

    /* Sanity check: does it look like an array at all? */
    if AARR_NDIM(v) <= 0 || AARR_NDIM(v) > MAXDIM {
        PG_RETURN_NULL!(fcinfo);
    }

    /* Sanity check: was the requested dim valid */
    if reqdim <= 0 || reqdim > AARR_NDIM(v) {
        PG_RETURN_NULL!(fcinfo);
    }

    lb = AARR_LBOUND(v);
    result = *lb.offset((reqdim - 1) as isize);

    Int32GetDatum(result)
}

/*
 * array_upper :
 *		returns the upper dimension, of the DIM requested, for
 *		the array pointed to by "v", as an int4
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn array_upper(fcinfo: FunctionCallInfo) -> Datum {
    let v: *mut AnyArrayType = PG_GETARG_ANY_ARRAY_P(fcinfo, 0);
    let reqdim: c_int = PG_GETARG_INT32(fcinfo, 1);
    let dimv: *mut c_int;
    let lb: *mut c_int;
    let result: c_int;

    /* Sanity check: does it look like an array at all? */
    if AARR_NDIM(v) <= 0 || AARR_NDIM(v) > MAXDIM {
        PG_RETURN_NULL!(fcinfo);
    }

    /* Sanity check: was the requested dim valid */
    if reqdim <= 0 || reqdim > AARR_NDIM(v) {
        PG_RETURN_NULL!(fcinfo);
    }

    lb = AARR_LBOUND(v);
    dimv = AARR_DIMS(v);

    result = (*dimv.offset((reqdim - 1) as isize))
        .wrapping_add(*lb.offset((reqdim - 1) as isize))
        .wrapping_sub(1);

    Int32GetDatum(result)
}

/*
 * array_length :
 *		returns the length, of the dimension requested, for
 *		the array pointed to by "v", as an int4
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn array_length(fcinfo: FunctionCallInfo) -> Datum {
    let v: *mut AnyArrayType = PG_GETARG_ANY_ARRAY_P(fcinfo, 0);
    let reqdim: c_int = PG_GETARG_INT32(fcinfo, 1);
    let dimv: *mut c_int;
    let result: c_int;

    /* Sanity check: does it look like an array at all? */
    if AARR_NDIM(v) <= 0 || AARR_NDIM(v) > MAXDIM {
        PG_RETURN_NULL!(fcinfo);
    }

    /* Sanity check: was the requested dim valid */
    if reqdim <= 0 || reqdim > AARR_NDIM(v) {
        PG_RETURN_NULL!(fcinfo);
    }

    dimv = AARR_DIMS(v);

    result = *dimv.offset((reqdim - 1) as isize);

    Int32GetDatum(result)
}

/*
 * array_cardinality:
 *		returns the total number of elements in an array
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn array_cardinality(fcinfo: FunctionCallInfo) -> Datum {
    let v: *mut AnyArrayType = PG_GETARG_ANY_ARRAY_P(fcinfo, 0);

    Int32GetDatum(ArrayGetNItems(AARR_NDIM(v), AARR_DIMS(v)))
}

/*
 * array_get_element :
 *	  This routine takes an array datum and a subscript array and returns
 *	  the referenced item as a Datum.  Note that for a pass-by-reference
 *	  datatype, the returned Datum is a pointer into the array object.
 *
 * This handles both ordinary varlena arrays and fixed-length arrays.
 *
 * Inputs:
 *	arraydatum: the array object (mustn't be NULL)
 *	nSubscripts: number of subscripts supplied
 *	indx[]: the subscript values
 *	arraytyplen: pg_type.typlen for the array type
 *	elmlen: pg_type.typlen for the array's element type
 *	elmbyval: pg_type.typbyval for the array's element type
 *	elmalign: pg_type.typalign for the array's element type
 *
 * Outputs:
 *	The return value is the element Datum.
 *	*isNull is set to indicate whether the element is NULL.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn array_get_element(
    arraydatum: Datum,
    nSubscripts: c_int,
    indx: *mut c_int,
    arraytyplen: c_int,
    elmlen: c_int,
    elmbyval: bool,
    elmalign: c_char,
    isNull: *mut bool,
) -> Datum {
    let mut i: c_int;
    let ndim: c_int;
    let dim: *mut c_int;
    let lb: *mut c_int;
    let offset: c_int;
    let mut fixedDim: [c_int; 1] = [0; 1];
    let mut fixedLb: [c_int; 1] = [0; 1];
    let arraydataptr: *mut c_char;
    let retptr: *mut c_char;
    let arraynullsptr: *mut uint8;

    if arraytyplen > 0 {
        /*
         * fixed-length arrays -- these are assumed to be 1-d, 0-based
         */
        ndim = 1;
        /* int / int; the callers never pass an elmlen of 0 */
        fixedDim[0] = arraytyplen / elmlen;
        fixedLb[0] = 0;
        dim = fixedDim.as_mut_ptr();
        lb = fixedLb.as_mut_ptr();
        arraydataptr = DatumGetPointer(arraydatum) as *mut c_char;
        arraynullsptr = null_mut();
    } else if VARATT_IS_EXTERNAL_EXPANDED(DatumGetPointer(arraydatum)) {
        /* expanded array: let's do this in a separate function */
        return array_get_element_expanded(
            arraydatum,
            nSubscripts,
            indx,
            arraytyplen,
            elmlen,
            elmbyval,
            elmalign,
            isNull,
        );
    } else {
        /* detoast array if necessary, producing normal varlena input */
        let array: *mut ArrayType = DatumGetArrayTypeP(arraydatum);

        ndim = ARR_NDIM(array);
        dim = ARR_DIMS(array);
        lb = ARR_LBOUND(array);
        arraydataptr = ARR_DATA_PTR(array);
        arraynullsptr = ARR_NULLBITMAP(array);
    }

    /*
     * Return NULL for invalid subscript
     */
    if ndim != nSubscripts || ndim <= 0 || ndim > MAXDIM {
        *isNull = true;
        return 0 as Datum;
    }
    i = 0;
    while i < ndim {
        if *indx.offset(i as isize) < *lb.offset(i as isize)
            || *indx.offset(i as isize)
                >= (*dim.offset(i as isize)).wrapping_add(*lb.offset(i as isize))
        {
            *isNull = true;
            return 0 as Datum;
        }
        i += 1;
    }

    /*
     * Calculate the element number
     */
    offset = ArrayGetOffset(nSubscripts, dim, lb, indx);

    /*
     * Check for NULL array element
     */
    if array_get_isnull(arraynullsptr, offset) {
        *isNull = true;
        return 0 as Datum;
    }

    /*
     * OK, get the element
     */
    *isNull = false;
    retptr = array_seek(
        arraydataptr,
        0,
        arraynullsptr,
        offset,
        elmlen,
        elmbyval,
        elmalign,
    );
    ArrayCast(retptr, elmbyval, elmlen)
}

/*
 * Implementation of array_get_element() for an expanded array
 */
#[allow(clippy::too_many_arguments)]
unsafe fn array_get_element_expanded(
    arraydatum: Datum,
    nSubscripts: c_int,
    indx: *mut c_int,
    arraytyplen: c_int,
    elmlen: c_int,
    elmbyval: bool,
    elmalign: c_char,
    isNull: *mut bool,
) -> Datum {
    let eah: *mut ExpandedArrayHeader;
    let mut i: c_int;
    let ndim: c_int;
    let dim: *mut c_int;
    let lb: *mut c_int;
    let offset: c_int;
    let dvalues: *mut Datum;
    let dnulls: *mut bool;

    eah = DatumGetEOHP(arraydatum) as *mut ExpandedArrayHeader;
    Assert!((*eah).ea_magic == EA_MAGIC);

    /* sanity-check caller's info against object */
    Assert!(arraytyplen == -1);
    /* the int16 typlen is promoted to int */
    Assert!(elmlen == (*eah).typlen as c_int);
    Assert!(elmbyval == (*eah).typbyval);
    Assert!(elmalign == (*eah).typalign);

    /* the arguments are read only by the assertions */
    let _ = (arraytyplen, elmlen, elmbyval, elmalign);

    ndim = (*eah).ndims;
    dim = (*eah).dims;
    lb = (*eah).lbound;

    /*
     * Return NULL for invalid subscript
     */
    if ndim != nSubscripts || ndim <= 0 || ndim > MAXDIM {
        *isNull = true;
        return 0 as Datum;
    }
    i = 0;
    while i < ndim {
        if *indx.offset(i as isize) < *lb.offset(i as isize)
            || *indx.offset(i as isize)
                >= (*dim.offset(i as isize)).wrapping_add(*lb.offset(i as isize))
        {
            *isNull = true;
            return 0 as Datum;
        }
        i += 1;
    }

    /*
     * Calculate the element number
     */
    offset = ArrayGetOffset(nSubscripts, dim, lb, indx);

    /*
     * Deconstruct array if we didn't already.  Note that we apply this even
     * if the input is nominally read-only: it should be safe enough.
     */
    deconstruct_expanded_array(eah);

    dvalues = (*eah).dvalues;
    dnulls = (*eah).dnulls;

    /*
     * Check for NULL array element
     */
    if !dnulls.is_null() && *dnulls.offset(offset as isize) {
        *isNull = true;
        return 0 as Datum;
    }

    /*
     * OK, get the element.  It's OK to return a pass-by-ref value as a
     * pointer into the expanded array, for the same reason that regular
     * array_get_element can return a pointer into flat arrays: the value is
     * assumed not to change for as long as the Datum reference can exist.
     */
    *isNull = false;
    *dvalues.offset(offset as isize)
}

/*
 * array_get_slice :
 *		   This routine takes an array and a range of indices (upperIndx and
 *		   lowerIndx), creates a new array structure for the referred elements
 *		   and returns a pointer to it.
 *
 * This handles both ordinary varlena arrays and fixed-length arrays.
 *
 * Inputs:
 *	arraydatum: the array object (mustn't be NULL)
 *	nSubscripts: number of subscripts supplied (must be same for upper/lower)
 *	upperIndx[]: the upper subscript values
 *	lowerIndx[]: the lower subscript values
 *	upperProvided[]: true for provided upper subscript values
 *	lowerProvided[]: true for provided lower subscript values
 *	arraytyplen: pg_type.typlen for the array type
 *	elmlen: pg_type.typlen for the array's element type
 *	elmbyval: pg_type.typbyval for the array's element type
 *	elmalign: pg_type.typalign for the array's element type
 *
 * Outputs:
 *	The return value is the new array Datum (it's never NULL)
 *
 * Omitted upper and lower subscript values are replaced by the corresponding
 * array bound.
 *
 * NOTE: we assume it is OK to scribble on the provided subscript arrays
 * lowerIndx[] and upperIndx[]; also, these arrays must be of size MAXDIM
 * even when nSubscripts is less.  These are generally just temporaries.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn array_get_slice(
    arraydatum: Datum,
    nSubscripts: c_int,
    upperIndx: *mut c_int,
    lowerIndx: *mut c_int,
    upperProvided: *mut bool,
    lowerProvided: *mut bool,
    arraytyplen: c_int,
    elmlen: c_int,
    elmbyval: bool,
    elmalign: c_char,
) -> Datum {
    pg_func!(array_get_slice);
    let array: *mut ArrayType;
    let newarray: *mut ArrayType;
    let mut i: c_int;
    let ndim: c_int;
    let dim: *mut c_int;
    let lb: *mut c_int;
    let newlb: *mut c_int;
    /*
     * fixedDim and fixedLb are used only in the fixed-length block below,
     * which follows an ERROR and so is unreachable: rustc sees them neither
     * read nor needing mut.
     */
    #[allow(unused_mut, unused_variables)]
    let mut fixedDim: [c_int; 1] = [0; 1];
    #[allow(unused_mut, unused_variables)]
    let mut fixedLb: [c_int; 1] = [0; 1];
    let elemtype: Oid;
    let arraydataptr: *mut c_char;
    let arraynullsptr: *mut uint8;
    let dataoffset: int32;
    let mut bytes: c_int;
    let mut span: [c_int; MAXDIM as usize] = [0; MAXDIM as usize];

    if arraytyplen > 0 {
        /*
         * fixed-length arrays -- currently, cannot slice these because parser
         * labels output as being of the fixed-length array type! Code below
         * shows how we could support it if the parser were changed to label
         * output as a suitable varlena array type.
         */
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("slices of fixed-length arrays not implemented")
        );

        /*
         * fixed-length arrays -- these are assumed to be 1-d, 0-based
         *
         * XXX where would we get the correct ELEMTYPE from?
         */
        /*
         * never reached, after the ERROR above; carried over as the C has it,
         * so rustc's unreachable_code lint is allowed on the block
         */
        #[allow(unreachable_code)]
        {
            ndim = 1;
            fixedDim[0] = arraytyplen / elmlen;
            fixedLb[0] = 0;
            dim = fixedDim.as_mut_ptr();
            lb = fixedLb.as_mut_ptr();
            elemtype = InvalidOid; /* XXX */
            arraydataptr = DatumGetPointer(arraydatum) as *mut c_char;
            arraynullsptr = null_mut();
        }
    } else {
        /* detoast input array if necessary */
        array = DatumGetArrayTypeP(arraydatum);

        ndim = ARR_NDIM(array);
        dim = ARR_DIMS(array);
        lb = ARR_LBOUND(array);
        elemtype = ARR_ELEMTYPE(array);
        arraydataptr = ARR_DATA_PTR(array);
        arraynullsptr = ARR_NULLBITMAP(array);
    }

    /*
     * Check provided subscripts.  A slice exceeding the current array limits
     * is silently truncated to the array limits.  If we end up with an empty
     * slice, return an empty array.
     */
    if ndim < nSubscripts || ndim <= 0 || ndim > MAXDIM {
        return PointerGetDatum(construct_empty_array(elemtype));
    }

    i = 0;
    while i < nSubscripts {
        if !*lowerProvided.offset(i as isize)
            || *lowerIndx.offset(i as isize) < *lb.offset(i as isize)
        {
            *lowerIndx.offset(i as isize) = *lb.offset(i as isize);
        }
        if !*upperProvided.offset(i as isize)
            || *upperIndx.offset(i as isize)
                >= (*dim.offset(i as isize)).wrapping_add(*lb.offset(i as isize))
        {
            *upperIndx.offset(i as isize) = (*dim.offset(i as isize))
                .wrapping_add(*lb.offset(i as isize))
                .wrapping_sub(1);
        }
        if *lowerIndx.offset(i as isize) > *upperIndx.offset(i as isize) {
            return PointerGetDatum(construct_empty_array(elemtype));
        }
        i += 1;
    }
    /* fill any missing subscript positions with full array range */
    while i < ndim {
        *lowerIndx.offset(i as isize) = *lb.offset(i as isize);
        *upperIndx.offset(i as isize) = (*dim.offset(i as isize))
            .wrapping_add(*lb.offset(i as isize))
            .wrapping_sub(1);
        if *lowerIndx.offset(i as isize) > *upperIndx.offset(i as isize) {
            return PointerGetDatum(construct_empty_array(elemtype));
        }
        i += 1;
    }

    mda_get_range(ndim, span.as_mut_ptr(), lowerIndx, upperIndx);

    bytes = array_slice_size(
        arraydataptr,
        arraynullsptr,
        ndim,
        dim,
        lb,
        lowerIndx,
        upperIndx,
        elmlen,
        elmbyval,
        elmalign,
    );

    /*
     * Currently, we put a null bitmap in the result if the source has one;
     * could be smarter ...
     */
    if !arraynullsptr.is_null() {
        /* the size_t overhead is truncated to the int32 */
        dataoffset = ARR_OVERHEAD_WITHNULLS(ndim, ArrayGetNItems(ndim, span.as_ptr())) as int32;
        bytes = bytes.wrapping_add(dataoffset);
    } else {
        dataoffset = 0; /* marker for no null bitmap */
        /* int += size_t: computed in size_t, truncated */
        bytes = (bytes as Size).wrapping_add(ARR_OVERHEAD_NONULLS(ndim)) as c_int;
    }

    newarray = palloc0(bytes as Size) as *mut ArrayType;
    SET_VARSIZE(newarray, bytes as Size);
    (*newarray).ndim = ndim;
    (*newarray).dataoffset = dataoffset;
    (*newarray).elemtype = elemtype;
    memcpy(
        ARR_DIMS(newarray) as *mut c_void,
        span.as_ptr() as *const c_void,
        (ndim as usize).wrapping_mul(size_of::<c_int>()),
    );

    /*
     * Lower bounds of the new array are set to 1.  Formerly (before 7.3) we
     * copied the given lowerIndx values ... but that seems confusing.
     */
    newlb = ARR_LBOUND(newarray);
    i = 0;
    while i < ndim {
        *newlb.offset(i as isize) = 1;
        i += 1;
    }

    array_extract_slice(
        newarray,
        ndim,
        dim,
        lb,
        arraydataptr,
        arraynullsptr,
        lowerIndx,
        upperIndx,
        elmlen,
        elmbyval,
        elmalign,
    );

    PointerGetDatum(newarray)
}

/*
 * array_set_element :
 *		  This routine sets the value of one array element (specified by
 *		  a subscript array) to a new value specified by "dataValue".
 *
 * This handles both ordinary varlena arrays and fixed-length arrays.
 *
 * Inputs:
 *	arraydatum: the initial array object (mustn't be NULL)
 *	nSubscripts: number of subscripts supplied
 *	indx[]: the subscript values
 *	dataValue: the datum to be inserted at the given position
 *	isNull: whether dataValue is NULL
 *	arraytyplen: pg_type.typlen for the array type
 *	elmlen: pg_type.typlen for the array's element type
 *	elmbyval: pg_type.typbyval for the array's element type
 *	elmalign: pg_type.typalign for the array's element type
 *
 * Result:
 *		  A new array is returned, just like the old except for the one
 *		  modified entry.  The original array object is not changed,
 *		  unless what is passed is a read-write reference to an expanded
 *		  array object; in that case the expanded array is updated in-place.
 *
 * For one-dimensional arrays only, we allow the array to be extended
 * by assigning to a position outside the existing subscript range; any
 * positions between the existing elements and the new one are set to NULLs.
 * (XXX TODO: allow a corresponding behavior for multidimensional arrays)
 *
 * NOTE: For assignments, we throw an error for invalid subscripts etc,
 * rather than returning a NULL as the fetch operations do.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn array_set_element(
    arraydatum: Datum,
    nSubscripts: c_int,
    indx: *mut c_int,
    mut dataValue: Datum,
    mut isNull: bool,
    arraytyplen: c_int,
    elmlen: c_int,
    elmbyval: bool,
    elmalign: c_char,
) -> Datum {
    pg_func!(array_set_element);
    let array: *mut ArrayType;
    let newarray: *mut ArrayType;
    let mut i: c_int;
    let ndim: c_int;
    let mut dim: [c_int; MAXDIM as usize] = [0; MAXDIM as usize];
    let mut lb: [c_int; MAXDIM as usize] = [0; MAXDIM as usize];
    let offset: c_int;
    let elt_ptr: *mut c_char;
    let mut newhasnulls: bool;
    let oldnullbitmap: *mut uint8;
    let oldnitems: c_int;
    let newnitems: c_int;
    let olddatasize: c_int;
    let newsize: c_int;
    let mut olditemlen: c_int;
    let mut newitemlen: c_int;
    let overheadlen: c_int;
    let oldoverheadlen: c_int;
    /* filled in by pg_sub_s32_overflow, or assigned below */
    let mut addedbefore: c_int;
    let mut addedafter: c_int;
    let lenbefore: c_int;
    let lenafter: c_int;
    let elmalignby: uint8 = typalign_to_alignby(elmalign);

    if arraytyplen > 0 {
        /*
         * fixed-length arrays -- these are assumed to be 1-d, 0-based. We
         * cannot extend them, either.
         */
        let isname: bool;
        let numelems: c_int;
        let resultarray: *mut c_char;

        if nSubscripts != 1 {
            ereport!(
                ERROR,
                errcode(ERRCODE_ARRAY_SUBSCRIPT_ERROR),
                errmsg!("wrong number of array subscripts")
            );
        }

        /*
         * Normally, any element of the array can be assigned to.  But for
         * type "name" we should not allow assignment to the last element,
         * since it's supposed to stay '\0'.  Unfortunately we can't directly
         * test whether the array is of type "name" without changing this
         * function's API.  But given the tiny usage of fixed-length-array
         * types, it should be good enough to check for elmlen = 1 and
         * arraytyplen = NAMEDATALEN.
         */
        isname = elmlen == 1 && arraytyplen == NAMEDATALEN;
        if isname {
            numelems = NAMEDATALEN - 1;
        } else {
            /* int / int; the callers never pass an elmlen of 0 */
            numelems = arraytyplen / elmlen;
        }

        if *indx.offset(0) < 0 || *indx.offset(0) >= numelems {
            ereport!(
                ERROR,
                errcode(ERRCODE_ARRAY_SUBSCRIPT_ERROR),
                errmsg!("array subscript out of range")
            );
        }

        if isNull {
            ereport!(
                ERROR,
                errcode(ERRCODE_NULL_VALUE_NOT_ALLOWED),
                errmsg!("cannot assign null value to an element of a fixed-length array")
            );
        }

        /* the int arraytyplen is converted to size_t */
        resultarray = palloc(arraytyplen as Size) as *mut c_char;
        memcpy(
            resultarray as *mut c_void,
            DatumGetPointer(arraydatum),
            arraytyplen as Size,
        );
        /* 0 <= indx[0] < numelems, so the int product is within arraytyplen */
        elt_ptr = resultarray.offset((*indx.offset(0) * elmlen) as isize);
        ArrayCastAndSet(dataValue, elmlen, elmbyval, elmalignby, elt_ptr);

        /*
         * Another problem with allowing element assignment for type "name" is
         * that it can produce an invalidly-encoded string.  Reject that.
         */
        if isname {
            /* the size_t strlen is converted to the int parameter */
            pg_verifymbstr(resultarray, strlen(resultarray) as c_int, false);
        }

        return PointerGetDatum(resultarray);
    }

    if nSubscripts <= 0 || nSubscripts > MAXDIM {
        ereport!(
            ERROR,
            errcode(ERRCODE_ARRAY_SUBSCRIPT_ERROR),
            errmsg!("wrong number of array subscripts")
        );
    }

    /* make sure item to be inserted is not toasted */
    if elmlen == -1 && !isNull {
        dataValue = PointerGetDatum(PG_DETOAST_DATUM(dataValue));
    }

    if VARATT_IS_EXTERNAL_EXPANDED(DatumGetPointer(arraydatum)) {
        /* expanded array: let's do this in a separate function */
        return array_set_element_expanded(
            arraydatum,
            nSubscripts,
            indx,
            dataValue,
            isNull,
            arraytyplen,
            elmlen,
            elmbyval,
            elmalign,
        );
    }

    /* detoast input array if necessary */
    array = DatumGetArrayTypeP(arraydatum);

    ndim = ARR_NDIM(array);

    /*
     * if number of dims is zero, i.e. an empty array, create an array with
     * nSubscripts dimensions, and set the lower bounds to the supplied
     * subscripts
     */
    if ndim == 0 {
        let elmtype: Oid = ARR_ELEMTYPE(array);

        i = 0;
        while i < nSubscripts {
            dim[i as usize] = 1;
            lb[i as usize] = *indx.offset(i as isize);
            i += 1;
        }

        return PointerGetDatum(construct_md_array(
            &raw mut dataValue,
            &raw mut isNull,
            nSubscripts,
            dim.as_mut_ptr(),
            lb.as_mut_ptr(),
            elmtype,
            elmlen,
            elmbyval,
            elmalign,
        ));
    }

    if ndim != nSubscripts {
        ereport!(
            ERROR,
            errcode(ERRCODE_ARRAY_SUBSCRIPT_ERROR),
            errmsg!("wrong number of array subscripts")
        );
    }

    /* copy dim/lb since we may modify them */
    memcpy(
        dim.as_mut_ptr() as *mut c_void,
        ARR_DIMS(array) as *const c_void,
        (ndim as usize).wrapping_mul(size_of::<c_int>()),
    );
    memcpy(
        lb.as_mut_ptr() as *mut c_void,
        ARR_LBOUND(array) as *const c_void,
        (ndim as usize).wrapping_mul(size_of::<c_int>()),
    );

    newhasnulls = ARR_HASNULL(array) || isNull;
    addedafter = 0;
    addedbefore = addedafter;

    /*
     * Check subscripts.  We assume the existing subscripts passed
     * ArrayCheckBounds, so that dim[i] + lb[i] can be computed without
     * overflow.  But we must beware of other overflows in our calculations of
     * new dim[] values.
     */
    if ndim == 1 {
        if *indx.offset(0) < lb[0] {
            /* addedbefore = lb[0] - indx[0]; */
            /* dim[0] += addedbefore; */
            if pg_sub_s32_overflow(lb[0], *indx.offset(0), &raw mut addedbefore)
                || pg_add_s32_overflow(dim[0], addedbefore, &raw mut dim[0])
            {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
                    errmsg!("array size exceeds the maximum allowed (%zu)", MaxArraySize)
                );
            }
            lb[0] = *indx.offset(0);
            if addedbefore > 1 {
                newhasnulls = true; /* will insert nulls */
            }
        }
        if *indx.offset(0) >= dim[0].wrapping_add(lb[0]) {
            /* addedafter = indx[0] - (dim[0] + lb[0]) + 1; */
            /* dim[0] += addedafter; */
            if pg_sub_s32_overflow(
                *indx.offset(0),
                dim[0].wrapping_add(lb[0]),
                &raw mut addedafter,
            ) || pg_add_s32_overflow(addedafter, 1, &raw mut addedafter)
                || pg_add_s32_overflow(dim[0], addedafter, &raw mut dim[0])
            {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
                    errmsg!("array size exceeds the maximum allowed (%zu)", MaxArraySize)
                );
            }
            if addedafter > 1 {
                newhasnulls = true; /* will insert nulls */
            }
        }
    } else {
        /*
         * XXX currently we do not support extending multi-dimensional arrays
         * during assignment
         */
        i = 0;
        while i < ndim {
            if *indx.offset(i as isize) < lb[i as usize]
                || *indx.offset(i as isize) >= dim[i as usize].wrapping_add(lb[i as usize])
            {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_ARRAY_SUBSCRIPT_ERROR),
                    errmsg!("array subscript out of range")
                );
            }
            i += 1;
        }
    }

    /* This checks for overflow of the array dimensions */
    newnitems = ArrayGetNItems(ndim, dim.as_ptr());
    ArrayCheckBounds(ndim, dim.as_ptr(), lb.as_ptr());

    /*
     * Compute sizes of items and areas to copy
     */
    /* the size_t overheads are truncated to the int */
    if newhasnulls {
        overheadlen = ARR_OVERHEAD_WITHNULLS(ndim, newnitems) as c_int;
    } else {
        overheadlen = ARR_OVERHEAD_NONULLS(ndim) as c_int;
    }
    oldnitems = ArrayGetNItems(ndim, ARR_DIMS(array));
    oldnullbitmap = ARR_NULLBITMAP(array);
    oldoverheadlen = ARR_DATA_OFFSET(array) as c_int;
    /* size_t - int is computed in size_t, and truncated to the int */
    olddatasize = ARR_SIZE(array).wrapping_sub(oldoverheadlen as Size) as c_int;
    if addedbefore != 0 {
        offset = 0;
        lenbefore = 0;
        olditemlen = 0;
        lenafter = olddatasize;
    } else if addedafter != 0 {
        offset = oldnitems;
        lenbefore = olddatasize;
        olditemlen = 0;
        lenafter = 0;
    } else {
        offset = ArrayGetOffset(nSubscripts, dim.as_ptr(), lb.as_ptr(), indx);
        elt_ptr = array_seek(
            ARR_DATA_PTR(array),
            0,
            oldnullbitmap,
            offset,
            elmlen,
            elmbyval,
            elmalign,
        );
        lenbefore = elt_ptr.offset_from(ARR_DATA_PTR(array)) as c_int;
        if array_get_isnull(oldnullbitmap, offset) {
            olditemlen = 0;
        } else {
            /*
             * The macros compute in size_t (see array_in); the results are
             * truncated to the int.
             */
            olditemlen = att_addlength_pointer(0, elmlen, elt_ptr) as c_int;
            olditemlen = att_nominal_alignby(olditemlen as usize, elmalignby as usize) as c_int;
        }
        lenafter = olddatasize.wrapping_sub(lenbefore).wrapping_sub(olditemlen);
    }

    if isNull {
        newitemlen = 0;
    } else {
        /* computed as olditemlen above */
        newitemlen = att_addlength_datum(0, elmlen, dataValue) as c_int;
        newitemlen = att_nominal_alignby(newitemlen as usize, elmalignby as usize) as c_int;
    }

    newsize = overheadlen
        .wrapping_add(lenbefore)
        .wrapping_add(newitemlen)
        .wrapping_add(lenafter);

    /*
     * OK, create the new array and fill in header/dimensions
     */
    /* the int newsize is converted to size_t */
    newarray = palloc0(newsize as Size) as *mut ArrayType;
    SET_VARSIZE(newarray, newsize as Size);
    (*newarray).ndim = ndim;
    (*newarray).dataoffset = if newhasnulls { overheadlen } else { 0 };
    (*newarray).elemtype = ARR_ELEMTYPE(array);
    memcpy(
        ARR_DIMS(newarray) as *mut c_void,
        dim.as_ptr() as *const c_void,
        (ndim as usize).wrapping_mul(size_of::<c_int>()),
    );
    memcpy(
        ARR_LBOUND(newarray) as *mut c_void,
        lb.as_ptr() as *const c_void,
        (ndim as usize).wrapping_mul(size_of::<c_int>()),
    );

    /*
     * Fill in data
     */
    /* char * + int; the int lengths are converted to size_t for memcpy */
    memcpy(
        (newarray as *mut c_char).offset(overheadlen as isize) as *mut c_void,
        (array as *mut c_char).offset(oldoverheadlen as isize) as *const c_void,
        lenbefore as Size,
    );
    if !isNull {
        ArrayCastAndSet(
            dataValue,
            elmlen,
            elmbyval,
            elmalignby,
            (newarray as *mut c_char)
                .offset(overheadlen as isize)
                .offset(lenbefore as isize),
        );
    }
    memcpy(
        (newarray as *mut c_char)
            .offset(overheadlen as isize)
            .offset(lenbefore as isize)
            .offset(newitemlen as isize) as *mut c_void,
        (array as *mut c_char)
            .offset(oldoverheadlen as isize)
            .offset(lenbefore as isize)
            .offset(olditemlen as isize) as *const c_void,
        lenafter as Size,
    );

    /*
     * Fill in nulls bitmap if needed
     *
     * Note: it's possible we just replaced the last NULL with a non-NULL, and
     * could get rid of the bitmap.  Seems not worth testing for though.
     */
    if newhasnulls {
        let newnullbitmap: *mut uint8 = ARR_NULLBITMAP(newarray);

        /* palloc0 above already marked any inserted positions as nulls */
        /* Fix the inserted value */
        if addedafter != 0 {
            array_set_isnull(newnullbitmap, newnitems - 1, isNull);
        } else {
            array_set_isnull(newnullbitmap, offset, isNull);
        }
        /* Fix the copied range(s) */
        if addedbefore != 0 {
            array_bitmap_copy(newnullbitmap, addedbefore, oldnullbitmap, 0, oldnitems);
        } else {
            array_bitmap_copy(newnullbitmap, 0, oldnullbitmap, 0, offset);
            if addedafter == 0 {
                array_bitmap_copy(
                    newnullbitmap,
                    offset + 1,
                    oldnullbitmap,
                    offset + 1,
                    oldnitems - offset - 1,
                );
            }
        }
    }

    PointerGetDatum(newarray)
}

/*
 * Implementation of array_set_element() for an expanded array
 *
 * Note: as with any operation on a read/write expanded object, we must
 * take pains not to leave the object in a corrupt state if we fail partway
 * through.
 */
#[allow(clippy::too_many_arguments)]
unsafe fn array_set_element_expanded(
    arraydatum: Datum,
    nSubscripts: c_int,
    indx: *mut c_int,
    mut dataValue: Datum,
    isNull: bool,
    arraytyplen: c_int,
    elmlen: c_int,
    elmbyval: bool,
    elmalign: c_char,
) -> Datum {
    pg_func!(array_set_element_expanded);
    let eah: *mut ExpandedArrayHeader;
    let mut dvalues: *mut Datum;
    let mut dnulls: *mut bool;
    let mut i: c_int;
    let mut ndim: c_int;
    let mut dim: [c_int; MAXDIM as usize] = [0; MAXDIM as usize];
    let mut lb: [c_int; MAXDIM as usize] = [0; MAXDIM as usize];
    let offset: c_int;
    let mut dimschanged: bool;
    let mut newhasnulls: bool;
    /* filled in by pg_sub_s32_overflow, or assigned below */
    let mut addedbefore: c_int;
    let mut addedafter: c_int;
    let oldValue: *mut c_char;

    /* Convert to R/W object if not so already */
    eah = DatumGetExpandedArray(arraydatum);

    /* Sanity-check caller's info against object; we don't use it otherwise */
    Assert!(arraytyplen == -1);
    /* the int16 typlen is promoted to int */
    Assert!(elmlen == (*eah).typlen as c_int);
    Assert!(elmbyval == (*eah).typbyval);
    Assert!(elmalign == (*eah).typalign);

    /* the arguments are read only by the assertions */
    let _ = (arraytyplen, elmlen, elmbyval, elmalign);

    /*
     * Copy dimension info into local storage.  This allows us to modify the
     * dimensions if needed, while not messing up the expanded value if we
     * fail partway through.
     */
    ndim = (*eah).ndims;
    Assert!(ndim >= 0 && ndim <= MAXDIM);
    memcpy(
        dim.as_mut_ptr() as *mut c_void,
        (*eah).dims as *const c_void,
        (ndim as usize).wrapping_mul(size_of::<c_int>()),
    );
    memcpy(
        lb.as_mut_ptr() as *mut c_void,
        (*eah).lbound as *const c_void,
        (ndim as usize).wrapping_mul(size_of::<c_int>()),
    );
    dimschanged = false;

    /*
     * if number of dims is zero, i.e. an empty array, create an array with
     * nSubscripts dimensions, and set the lower bounds to the supplied
     * subscripts.
     */
    if ndim == 0 {
        /*
         * Allocate adequate space for new dimension info.  This is harmless
         * if we fail later.
         */
        Assert!(nSubscripts > 0 && nSubscripts <= MAXDIM);
        /* int * size_t is computed in size_t */
        (*eah).dims = MemoryContextAllocZero(
            (*eah).hdr.eoh_context,
            (nSubscripts as Size).wrapping_mul(size_of::<c_int>()),
        ) as *mut c_int;
        (*eah).lbound = MemoryContextAllocZero(
            (*eah).hdr.eoh_context,
            (nSubscripts as Size).wrapping_mul(size_of::<c_int>()),
        ) as *mut c_int;

        /* Update local copies of dimension info */
        ndim = nSubscripts;
        i = 0;
        while i < nSubscripts {
            dim[i as usize] = 0;
            lb[i as usize] = *indx.offset(i as isize);
            i += 1;
        }
        dimschanged = true;
    } else if ndim != nSubscripts {
        ereport!(
            ERROR,
            errcode(ERRCODE_ARRAY_SUBSCRIPT_ERROR),
            errmsg!("wrong number of array subscripts")
        );
    }

    /*
     * Deconstruct array if we didn't already.  (Someday maybe add a special
     * case path for fixed-length, no-nulls cases, where we can overwrite an
     * element in place without ever deconstructing.  But today is not that
     * day.)
     */
    deconstruct_expanded_array(eah);

    /*
     * Copy new element into array's context, if needed (we assume it's
     * already detoasted, so no junk should be created).  Doing this before
     * we've made any significant changes ensures that our behavior is sane
     * even when the source is a reference to some element of this same array.
     * If we fail further down, this memory is leaked, but that's reasonably
     * harmless.
     */
    if !(*eah).typbyval && !isNull {
        let oldcxt: MemoryContext = MemoryContextSwitchTo((*eah).hdr.eoh_context);

        /* the int16 typlen is converted to the int parameter */
        dataValue = datumCopy(dataValue, false, (*eah).typlen as c_int);
        MemoryContextSwitchTo(oldcxt);
    }

    dvalues = (*eah).dvalues;
    dnulls = (*eah).dnulls;

    newhasnulls = !dnulls.is_null() || isNull;
    addedafter = 0;
    addedbefore = addedafter;

    /*
     * Check subscripts (this logic must match array_set_element).  We assume
     * the existing subscripts passed ArrayCheckBounds, so that dim[i] + lb[i]
     * can be computed without overflow.  But we must beware of other
     * overflows in our calculations of new dim[] values.
     */
    if ndim == 1 {
        if *indx.offset(0) < lb[0] {
            /* addedbefore = lb[0] - indx[0]; */
            /* dim[0] += addedbefore; */
            if pg_sub_s32_overflow(lb[0], *indx.offset(0), &raw mut addedbefore)
                || pg_add_s32_overflow(dim[0], addedbefore, &raw mut dim[0])
            {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
                    errmsg!("array size exceeds the maximum allowed (%zu)", MaxArraySize)
                );
            }
            lb[0] = *indx.offset(0);
            dimschanged = true;
            if addedbefore > 1 {
                newhasnulls = true; /* will insert nulls */
            }
        }
        if *indx.offset(0) >= dim[0].wrapping_add(lb[0]) {
            /* addedafter = indx[0] - (dim[0] + lb[0]) + 1; */
            /* dim[0] += addedafter; */
            if pg_sub_s32_overflow(
                *indx.offset(0),
                dim[0].wrapping_add(lb[0]),
                &raw mut addedafter,
            ) || pg_add_s32_overflow(addedafter, 1, &raw mut addedafter)
                || pg_add_s32_overflow(dim[0], addedafter, &raw mut dim[0])
            {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
                    errmsg!("array size exceeds the maximum allowed (%zu)", MaxArraySize)
                );
            }
            dimschanged = true;
            if addedafter > 1 {
                newhasnulls = true; /* will insert nulls */
            }
        }
    } else {
        /*
         * XXX currently we do not support extending multi-dimensional arrays
         * during assignment
         */
        i = 0;
        while i < ndim {
            if *indx.offset(i as isize) < lb[i as usize]
                || *indx.offset(i as isize) >= dim[i as usize].wrapping_add(lb[i as usize])
            {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_ARRAY_SUBSCRIPT_ERROR),
                    errmsg!("array subscript out of range")
                );
            }
            i += 1;
        }
    }

    /* Check for overflow of the array dimensions */
    if dimschanged {
        let _ = ArrayGetNItems(ndim, dim.as_ptr());
        ArrayCheckBounds(ndim, dim.as_ptr(), lb.as_ptr());
    }

    /* Now we can calculate linear offset of target item in array */
    offset = ArrayGetOffset(nSubscripts, dim.as_ptr(), lb.as_ptr(), indx);

    /* Physically enlarge existing dvalues/dnulls arrays if needed */
    if dim[0] > (*eah).dvalueslen {
        /* We want some extra space if we're enlarging */
        let mut newlen: c_int = dim[0].wrapping_add(dim[0] / 8);

        newlen = Max(newlen, dim[0]); /* integer overflow guard */
        /* int * size_t is computed in size_t */
        dvalues = repalloc(
            dvalues as *mut c_void,
            (newlen as Size).wrapping_mul(size_of::<Datum>()),
        ) as *mut Datum;
        (*eah).dvalues = dvalues;
        if !dnulls.is_null() {
            dnulls = repalloc(
                dnulls as *mut c_void,
                (newlen as Size).wrapping_mul(size_of::<bool>()),
            ) as *mut bool;
            (*eah).dnulls = dnulls;
        }
        (*eah).dvalueslen = newlen;
    }

    /*
     * If we need a nulls bitmap and don't already have one, create it, being
     * sure to mark all existing entries as not null.
     */
    if newhasnulls && dnulls.is_null() {
        dnulls = MemoryContextAllocZero(
            (*eah).hdr.eoh_context,
            ((*eah).dvalueslen as Size).wrapping_mul(size_of::<bool>()),
        ) as *mut bool;
        (*eah).dnulls = dnulls;
    }

    /*
     * We now have all the needed space allocated, so we're ready to make
     * irreversible changes.  Be very wary of allowing failure below here.
     */

    /* Flattened value will no longer represent array accurately */
    (*eah).fvalue = null_mut();
    /* And we don't know the flattened size either */
    (*eah).flat_size = 0;

    /* Update dimensionality info if needed */
    if dimschanged {
        (*eah).ndims = ndim;
        memcpy(
            (*eah).dims as *mut c_void,
            dim.as_ptr() as *const c_void,
            (ndim as usize).wrapping_mul(size_of::<c_int>()),
        );
        memcpy(
            (*eah).lbound as *mut c_void,
            lb.as_ptr() as *const c_void,
            (ndim as usize).wrapping_mul(size_of::<c_int>()),
        );
    }

    /* Reposition items if needed, and fill addedbefore items with nulls */
    if addedbefore > 0 {
        memmove(
            dvalues.offset(addedbefore as isize) as *mut c_void,
            dvalues as *const c_void,
            ((*eah).nelems as usize).wrapping_mul(size_of::<Datum>()),
        );
        i = 0;
        while i < addedbefore {
            *dvalues.offset(i as isize) = 0 as Datum;
            i += 1;
        }
        if !dnulls.is_null() {
            memmove(
                dnulls.offset(addedbefore as isize) as *mut c_void,
                dnulls as *const c_void,
                ((*eah).nelems as usize).wrapping_mul(size_of::<bool>()),
            );
            i = 0;
            while i < addedbefore {
                *dnulls.offset(i as isize) = true;
                i += 1;
            }
        }
        (*eah).nelems = (*eah).nelems.wrapping_add(addedbefore);
    }

    /* fill addedafter items with nulls */
    if addedafter > 0 {
        i = 0;
        while i < addedafter {
            *dvalues.offset((*eah).nelems.wrapping_add(i) as isize) = 0 as Datum;
            i += 1;
        }
        if !dnulls.is_null() {
            i = 0;
            while i < addedafter {
                *dnulls.offset((*eah).nelems.wrapping_add(i) as isize) = true;
                i += 1;
            }
        }
        (*eah).nelems = (*eah).nelems.wrapping_add(addedafter);
    }

    /* Grab old element value for pfree'ing, if needed. */
    if !(*eah).typbyval && (dnulls.is_null() || !*dnulls.offset(offset as isize)) {
        oldValue = DatumGetPointer(*dvalues.offset(offset as isize)) as *mut c_char;
    } else {
        oldValue = null_mut();
    }

    /* And finally we can insert the new element. */
    *dvalues.offset(offset as isize) = dataValue;
    if !dnulls.is_null() {
        *dnulls.offset(offset as isize) = isNull;
    }

    /*
     * Free old element if needed; this keeps repeated element replacements
     * from bloating the array's storage.  If the pfree somehow fails, it
     * won't corrupt the array.
     */
    if !oldValue.is_null() {
        /* Don't try to pfree a part of the original flat array */
        if oldValue < (*eah).fstartptr || oldValue >= (*eah).fendptr {
            pfree(oldValue as *mut c_void);
        }
    }

    /* Done, return standard TOAST pointer for object */
    EOHPGetRWDatum(&raw const (*eah).hdr)
}

/*
 * array_set_slice :
 *		  This routine sets the value of a range of array locations (specified
 *		  by upper and lower subscript values) to new values passed as
 *		  another array.
 *
 * This handles both ordinary varlena arrays and fixed-length arrays.
 *
 * Inputs:
 *	arraydatum: the initial array object (mustn't be NULL)
 *	nSubscripts: number of subscripts supplied (must be same for upper/lower)
 *	upperIndx[]: the upper subscript values
 *	lowerIndx[]: the lower subscript values
 *	upperProvided[]: true for provided upper subscript values
 *	lowerProvided[]: true for provided lower subscript values
 *	srcArrayDatum: the source for the inserted values
 *	isNull: indicates whether srcArrayDatum is NULL
 *	arraytyplen: pg_type.typlen for the array type
 *	elmlen: pg_type.typlen for the array's element type
 *	elmbyval: pg_type.typbyval for the array's element type
 *	elmalign: pg_type.typalign for the array's element type
 *
 * Result:
 *		  A new array is returned, just like the old except for the
 *		  modified range.  The original array object is not changed.
 *
 * Omitted upper and lower subscript values are replaced by the corresponding
 * array bound.
 *
 * For one-dimensional arrays only, we allow the array to be extended
 * by assigning to positions outside the existing subscript range; any
 * positions between the existing elements and the new ones are set to NULLs.
 * (XXX TODO: allow a corresponding behavior for multidimensional arrays)
 *
 * NOTE: we assume it is OK to scribble on the provided index arrays
 * lowerIndx[] and upperIndx[]; also, these arrays must be of size MAXDIM
 * even when nSubscripts is less.  These are generally just temporaries.
 *
 * NOTE: For assignments, we throw an error for silly subscripts etc,
 * rather than returning a NULL or empty array as the fetch operations do.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn array_set_slice(
    arraydatum: Datum,
    nSubscripts: c_int,
    upperIndx: *mut c_int,
    lowerIndx: *mut c_int,
    upperProvided: *mut bool,
    lowerProvided: *mut bool,
    srcArrayDatum: Datum,
    isNull: bool,
    arraytyplen: c_int,
    elmlen: c_int,
    elmbyval: bool,
    elmalign: c_char,
) -> Datum {
    pg_func!(array_set_slice);
    let array: *mut ArrayType;
    let srcArray: *mut ArrayType;
    let newarray: *mut ArrayType;
    let mut i: c_int;
    let ndim: c_int;
    let mut dim: [c_int; MAXDIM as usize] = [0; MAXDIM as usize];
    let mut lb: [c_int; MAXDIM as usize] = [0; MAXDIM as usize];
    let mut span: [c_int; MAXDIM as usize] = [0; MAXDIM as usize];
    let mut newhasnulls: bool;
    let nitems: c_int;
    let nsrcitems: c_int;
    let olddatasize: c_int;
    let newsize: c_int;
    let olditemsize: c_int;
    let newitemsize: c_int;
    let overheadlen: c_int;
    let oldoverheadlen: c_int;
    /* filled in by pg_sub_s32_overflow, or assigned below */
    let mut addedbefore: c_int;
    let mut addedafter: c_int;
    let lenbefore: c_int;
    let lenafter: c_int;
    let itemsbefore: c_int;
    let itemsafter: c_int;
    let nolditems: c_int;

    /* Currently, assignment from a NULL source array is a no-op */
    if isNull {
        return arraydatum;
    }

    if arraytyplen > 0 {
        /*
         * fixed-length arrays -- not got round to doing this...
         *
         * If we ever do implement this, note the special handling of type
         * "name" in array_set_element().
         */
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("updates on slices of fixed-length arrays not implemented")
        );
    }

    /* detoast arrays if necessary */
    array = DatumGetArrayTypeP(arraydatum);
    srcArray = DatumGetArrayTypeP(srcArrayDatum);

    /* note: we assume srcArray contains no toasted elements */

    ndim = ARR_NDIM(array);

    /*
     * if number of dims is zero, i.e. an empty array, create an array with
     * nSubscripts dimensions, and set the upper and lower bounds to the
     * supplied subscripts
     */
    if ndim == 0 {
        /* filled in by deconstruct_array */
        let mut dvalues: *mut Datum = null_mut();
        let mut dnulls: *mut bool = null_mut();
        let mut nelems: c_int = 0;
        let elmtype: Oid = ARR_ELEMTYPE(array);

        deconstruct_array(
            srcArray,
            elmtype,
            elmlen,
            elmbyval,
            elmalign,
            &raw mut dvalues,
            &raw mut dnulls,
            &raw mut nelems,
        );

        i = 0;
        while i < nSubscripts {
            if !*upperProvided.offset(i as isize) || !*lowerProvided.offset(i as isize) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_ARRAY_SUBSCRIPT_ERROR),
                    errmsg!("array slice subscript must provide both boundaries"),
                    errdetail!(
                        "When assigning to a slice of an empty array value, slice boundaries must be fully specified."
                    )
                );
            }

            /*
             * nSubscripts is not checked against MAXDIM on this path, so dim[]
             * and lb[] are written through pointers, as the C indexes them.
             */
            /* compute "upperIndx[i] - lowerIndx[i] + 1", detecting overflow */
            if pg_sub_s32_overflow(
                *upperIndx.offset(i as isize),
                *lowerIndx.offset(i as isize),
                dim.as_mut_ptr().offset(i as isize),
            ) || pg_add_s32_overflow(
                *dim.as_ptr().offset(i as isize),
                1,
                dim.as_mut_ptr().offset(i as isize),
            ) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
                    errmsg!("array size exceeds the maximum allowed (%zu)", MaxArraySize)
                );
            }

            *lb.as_mut_ptr().offset(i as isize) = *lowerIndx.offset(i as isize);
            i += 1;
        }

        /* complain if too few source items; we ignore extras, however */
        if nelems < ArrayGetNItems(nSubscripts, dim.as_ptr()) {
            ereport!(
                ERROR,
                errcode(ERRCODE_ARRAY_SUBSCRIPT_ERROR),
                errmsg!("source array too small")
            );
        }

        return PointerGetDatum(construct_md_array(
            dvalues,
            dnulls,
            nSubscripts,
            dim.as_mut_ptr(),
            lb.as_mut_ptr(),
            elmtype,
            elmlen,
            elmbyval,
            elmalign,
        ));
    }

    if ndim < nSubscripts || ndim <= 0 || ndim > MAXDIM {
        ereport!(
            ERROR,
            errcode(ERRCODE_ARRAY_SUBSCRIPT_ERROR),
            errmsg!("wrong number of array subscripts")
        );
    }

    /* copy dim/lb since we may modify them */
    memcpy(
        dim.as_mut_ptr() as *mut c_void,
        ARR_DIMS(array) as *const c_void,
        (ndim as usize).wrapping_mul(size_of::<c_int>()),
    );
    memcpy(
        lb.as_mut_ptr() as *mut c_void,
        ARR_LBOUND(array) as *const c_void,
        (ndim as usize).wrapping_mul(size_of::<c_int>()),
    );

    newhasnulls = ARR_HASNULL(array) || ARR_HASNULL(srcArray);
    addedafter = 0;
    addedbefore = addedafter;

    /*
     * Check subscripts.  We assume the existing subscripts passed
     * ArrayCheckBounds, so that dim[i] + lb[i] can be computed without
     * overflow.  But we must beware of other overflows in our calculations of
     * new dim[] values.
     */
    if ndim == 1 {
        Assert!(nSubscripts == 1);
        if !*lowerProvided.offset(0) {
            *lowerIndx.offset(0) = lb[0];
        }
        if !*upperProvided.offset(0) {
            *upperIndx.offset(0) = dim[0].wrapping_add(lb[0]).wrapping_sub(1);
        }
        if *lowerIndx.offset(0) > *upperIndx.offset(0) {
            ereport!(
                ERROR,
                errcode(ERRCODE_ARRAY_SUBSCRIPT_ERROR),
                errmsg!("upper bound cannot be less than lower bound")
            );
        }
        if *lowerIndx.offset(0) < lb[0] {
            /* addedbefore = lb[0] - lowerIndx[0]; */
            /* dim[0] += addedbefore; */
            if pg_sub_s32_overflow(lb[0], *lowerIndx.offset(0), &raw mut addedbefore)
                || pg_add_s32_overflow(dim[0], addedbefore, &raw mut dim[0])
            {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
                    errmsg!("array size exceeds the maximum allowed (%zu)", MaxArraySize)
                );
            }
            lb[0] = *lowerIndx.offset(0);
            if addedbefore > 1 {
                newhasnulls = true; /* will insert nulls */
            }
        }
        if *upperIndx.offset(0) >= dim[0].wrapping_add(lb[0]) {
            /* addedafter = upperIndx[0] - (dim[0] + lb[0]) + 1; */
            /* dim[0] += addedafter; */
            if pg_sub_s32_overflow(
                *upperIndx.offset(0),
                dim[0].wrapping_add(lb[0]),
                &raw mut addedafter,
            ) || pg_add_s32_overflow(addedafter, 1, &raw mut addedafter)
                || pg_add_s32_overflow(dim[0], addedafter, &raw mut dim[0])
            {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
                    errmsg!("array size exceeds the maximum allowed (%zu)", MaxArraySize)
                );
            }
            if addedafter > 1 {
                newhasnulls = true; /* will insert nulls */
            }
        }
    } else {
        /*
         * XXX currently we do not support extending multi-dimensional arrays
         * during assignment
         */
        i = 0;
        while i < nSubscripts {
            if !*lowerProvided.offset(i as isize) {
                *lowerIndx.offset(i as isize) = lb[i as usize];
            }
            if !*upperProvided.offset(i as isize) {
                *upperIndx.offset(i as isize) =
                    dim[i as usize].wrapping_add(lb[i as usize]).wrapping_sub(1);
            }
            if *lowerIndx.offset(i as isize) > *upperIndx.offset(i as isize) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_ARRAY_SUBSCRIPT_ERROR),
                    errmsg!("upper bound cannot be less than lower bound")
                );
            }
            if *lowerIndx.offset(i as isize) < lb[i as usize]
                || *upperIndx.offset(i as isize) >= dim[i as usize].wrapping_add(lb[i as usize])
            {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_ARRAY_SUBSCRIPT_ERROR),
                    errmsg!("array subscript out of range")
                );
            }
            i += 1;
        }
        /* fill any missing subscript positions with full array range */
        while i < ndim {
            *lowerIndx.offset(i as isize) = lb[i as usize];
            *upperIndx.offset(i as isize) =
                dim[i as usize].wrapping_add(lb[i as usize]).wrapping_sub(1);
            if *lowerIndx.offset(i as isize) > *upperIndx.offset(i as isize) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_ARRAY_SUBSCRIPT_ERROR),
                    errmsg!("upper bound cannot be less than lower bound")
                );
            }
            i += 1;
        }
    }

    /* Do this mainly to check for overflow */
    nitems = ArrayGetNItems(ndim, dim.as_ptr());
    ArrayCheckBounds(ndim, dim.as_ptr(), lb.as_ptr());

    /*
     * Make sure source array has enough entries.  Note we ignore the shape of
     * the source array and just read entries serially.
     */
    mda_get_range(ndim, span.as_mut_ptr(), lowerIndx, upperIndx);
    nsrcitems = ArrayGetNItems(ndim, span.as_ptr());
    if nsrcitems > ArrayGetNItems(ARR_NDIM(srcArray), ARR_DIMS(srcArray)) {
        ereport!(
            ERROR,
            errcode(ERRCODE_ARRAY_SUBSCRIPT_ERROR),
            errmsg!("source array too small")
        );
    }

    /*
     * Compute space occupied by new entries, space occupied by replaced
     * entries, and required space for new array.
     */
    /* the size_t overheads are truncated to the int */
    if newhasnulls {
        overheadlen = ARR_OVERHEAD_WITHNULLS(ndim, nitems) as c_int;
    } else {
        overheadlen = ARR_OVERHEAD_NONULLS(ndim) as c_int;
    }
    newitemsize = array_nelems_size(
        ARR_DATA_PTR(srcArray),
        0,
        ARR_NULLBITMAP(srcArray),
        nsrcitems,
        elmlen,
        elmbyval,
        elmalign,
    );
    oldoverheadlen = ARR_DATA_OFFSET(array) as c_int;
    /* size_t - int is computed in size_t, and truncated to the int */
    olddatasize = ARR_SIZE(array).wrapping_sub(oldoverheadlen as Size) as c_int;
    if ndim > 1 {
        /*
         * here we do not need to cope with extension of the array; it would
         * be a lot more complicated if we had to do so...
         */
        olditemsize = array_slice_size(
            ARR_DATA_PTR(array),
            ARR_NULLBITMAP(array),
            ndim,
            dim.as_mut_ptr(),
            lb.as_mut_ptr(),
            lowerIndx,
            upperIndx,
            elmlen,
            elmbyval,
            elmalign,
        );
        lenafter = 0;
        lenbefore = lenafter; /* keep compiler quiet */
        nolditems = 0;
        itemsafter = nolditems;
        itemsbefore = itemsafter;
    } else {
        /*
         * here we must allow for possibility of slice larger than orig array
         * and/or not adjacent to orig array subscripts
         */
        let oldlb: c_int = *ARR_LBOUND(array).offset(0);
        let oldub: c_int = oldlb
            .wrapping_add(*ARR_DIMS(array).offset(0))
            .wrapping_sub(1);
        let slicelb: c_int = Max(oldlb, *lowerIndx.offset(0));
        let sliceub: c_int = Min(oldub, *upperIndx.offset(0));
        let oldarraydata: *mut c_char = ARR_DATA_PTR(array);
        let oldarraybitmap: *mut uint8 = ARR_NULLBITMAP(array);

        /* count/size of old array entries that will go before the slice */
        itemsbefore = Min(slicelb, oldub.wrapping_add(1)).wrapping_sub(oldlb);
        lenbefore = array_nelems_size(
            oldarraydata,
            0,
            oldarraybitmap,
            itemsbefore,
            elmlen,
            elmbyval,
            elmalign,
        );
        /* count/size of old array entries that will be replaced by slice */
        if slicelb > sliceub {
            nolditems = 0;
            olditemsize = 0;
        } else {
            nolditems = sliceub.wrapping_sub(slicelb).wrapping_add(1);
            olditemsize = array_nelems_size(
                oldarraydata.offset(lenbefore as isize),
                itemsbefore,
                oldarraybitmap,
                nolditems,
                elmlen,
                elmbyval,
                elmalign,
            );
        }
        /* count/size of old array entries that will go after the slice */
        itemsafter = oldub
            .wrapping_add(1)
            .wrapping_sub(Max(sliceub.wrapping_add(1), oldlb));
        lenafter = olddatasize
            .wrapping_sub(lenbefore)
            .wrapping_sub(olditemsize);
    }

    newsize = overheadlen
        .wrapping_add(olddatasize)
        .wrapping_sub(olditemsize)
        .wrapping_add(newitemsize);

    /* the int newsize is converted to size_t */
    newarray = palloc0(newsize as Size) as *mut ArrayType;
    SET_VARSIZE(newarray, newsize as Size);
    (*newarray).ndim = ndim;
    (*newarray).dataoffset = if newhasnulls { overheadlen } else { 0 };
    (*newarray).elemtype = ARR_ELEMTYPE(array);
    memcpy(
        ARR_DIMS(newarray) as *mut c_void,
        dim.as_ptr() as *const c_void,
        (ndim as usize).wrapping_mul(size_of::<c_int>()),
    );
    memcpy(
        ARR_LBOUND(newarray) as *mut c_void,
        lb.as_ptr() as *const c_void,
        (ndim as usize).wrapping_mul(size_of::<c_int>()),
    );

    if ndim > 1 {
        /*
         * here we do not need to cope with extension of the array; it would
         * be a lot more complicated if we had to do so...
         */
        array_insert_slice(
            newarray,
            array,
            srcArray,
            ndim,
            dim.as_mut_ptr(),
            lb.as_mut_ptr(),
            lowerIndx,
            upperIndx,
            elmlen,
            elmbyval,
            elmalign,
        );
    } else {
        /* fill in data */
        /* char * + int; the int lengths are converted to size_t for memcpy */
        memcpy(
            (newarray as *mut c_char).offset(overheadlen as isize) as *mut c_void,
            (array as *mut c_char).offset(oldoverheadlen as isize) as *const c_void,
            lenbefore as Size,
        );
        memcpy(
            (newarray as *mut c_char)
                .offset(overheadlen as isize)
                .offset(lenbefore as isize) as *mut c_void,
            ARR_DATA_PTR(srcArray) as *const c_void,
            newitemsize as Size,
        );
        memcpy(
            (newarray as *mut c_char)
                .offset(overheadlen as isize)
                .offset(lenbefore as isize)
                .offset(newitemsize as isize) as *mut c_void,
            (array as *mut c_char)
                .offset(oldoverheadlen as isize)
                .offset(lenbefore as isize)
                .offset(olditemsize as isize) as *const c_void,
            lenafter as Size,
        );
        /* fill in nulls bitmap if needed */
        if newhasnulls {
            let newnullbitmap: *mut uint8 = ARR_NULLBITMAP(newarray);
            let oldnullbitmap: *mut uint8 = ARR_NULLBITMAP(array);

            /* palloc0 above already marked any inserted positions as nulls */
            array_bitmap_copy(newnullbitmap, addedbefore, oldnullbitmap, 0, itemsbefore);
            array_bitmap_copy(
                newnullbitmap,
                (*lowerIndx.offset(0)).wrapping_sub(lb[0]),
                ARR_NULLBITMAP(srcArray),
                0,
                nsrcitems,
            );
            array_bitmap_copy(
                newnullbitmap,
                addedbefore
                    .wrapping_add(itemsbefore)
                    .wrapping_add(nolditems),
                oldnullbitmap,
                itemsbefore.wrapping_add(nolditems),
                itemsafter,
            );
        }
    }

    PointerGetDatum(newarray)
}

/*
 * array_ref : backwards compatibility wrapper for array_get_element
 *
 * This only works for detoasted/flattened varlena arrays, since the array
 * argument is declared as "ArrayType *".  However there's enough code like
 * that to justify preserving this API.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn array_ref(
    array: *mut ArrayType,
    nSubscripts: c_int,
    indx: *mut c_int,
    arraytyplen: c_int,
    elmlen: c_int,
    elmbyval: bool,
    elmalign: c_char,
    isNull: *mut bool,
) -> Datum {
    array_get_element(
        PointerGetDatum(array),
        nSubscripts,
        indx,
        arraytyplen,
        elmlen,
        elmbyval,
        elmalign,
        isNull,
    )
}

/*
 * array_set : backwards compatibility wrapper for array_set_element
 *
 * This only works for detoasted/flattened varlena arrays, since the array
 * argument and result are declared as "ArrayType *".  However there's enough
 * code like that to justify preserving this API.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn array_set(
    array: *mut ArrayType,
    nSubscripts: c_int,
    indx: *mut c_int,
    dataValue: Datum,
    isNull: bool,
    arraytyplen: c_int,
    elmlen: c_int,
    elmbyval: bool,
    elmalign: c_char,
) -> *mut ArrayType {
    DatumGetArrayTypeP(array_set_element(
        PointerGetDatum(array),
        nSubscripts,
        indx,
        dataValue,
        isNull,
        arraytyplen,
        elmlen,
        elmbyval,
        elmalign,
    ))
}

/*
 * array_map()
 *
 * Map an array through an arbitrary expression.  Return a new array with
 * the same dimensions and each source element transformed by the given,
 * already-compiled expression.  Each source element is placed in the
 * innermost_caseval/innermost_casenull fields of the ExprState.
 *
 * Parameters are:
 * * arrayd: Datum representing array argument.
 * * exprstate: ExprState representing the per-element transformation.
 * * econtext: context for expression evaluation.
 * * retType: OID of element type of output array.  This must be the same as,
 *	 or binary-compatible with, the result type of the expression.  It might
 *	 be different from the input array's element type.
 * * amstate: workspace for array_map.  Must be zeroed by caller before
 *	 first call, and not touched after that.
 *
 * It is legitimate to pass a freshly-zeroed ArrayMapState on each call,
 * but better performance can be had if the state can be preserved across
 * a series of calls.
 *
 * NB: caller must assure that input array is not NULL.  NULL elements in
 * the array are OK however.
 * NB: caller should be running in econtext's per-tuple memory context.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn array_map(
    arrayd: Datum,
    exprstate: *mut ExprState,
    econtext: *mut ExprContext,
    retType: Oid,
    amstate: *mut ArrayMapState,
) -> Datum {
    pg_func!(array_map);
    let v: *mut AnyArrayType = DatumGetAnyArrayP(arrayd);
    let result: *mut ArrayType;
    let values: *mut Datum;
    let nulls: *mut bool;
    let dim: *mut c_int;
    let ndim: c_int;
    let nitems: c_int;
    let mut i: c_int;
    let mut nbytes: int32 = 0;
    let dataoffset: int32;
    let mut hasnulls: bool;
    let inpType: Oid;
    let inp_typlen: c_int;
    let inp_typbyval: bool;
    let inp_typalign: c_char;
    let typlen: c_int;
    let typbyval: bool;
    let typalign: c_char;
    let typalignby: uint8;
    /* filled in by array_iter_setup */
    let mut iter = MaybeUninit::<array_iter>::uninit();
    let iter: *mut array_iter = iter.as_mut_ptr();
    let inp_extra: *mut ArrayMetaState;
    let ret_extra: *mut ArrayMetaState;
    let transform_source: *mut Datum = (*exprstate).innermost_caseval;
    let transform_source_isnull: *mut bool = (*exprstate).innermost_casenull;

    inpType = AARR_ELEMTYPE(v);
    ndim = AARR_NDIM(v);
    dim = AARR_DIMS(v);
    nitems = ArrayGetNItems(ndim, dim);

    /* Check for empty array */
    if nitems <= 0 {
        /* Return empty array */
        return PointerGetDatum(construct_empty_array(retType));
    }

    /*
     * We arrange to look up info about input and return element types only
     * once per series of calls, assuming the element type doesn't change
     * underneath us.
     */
    inp_extra = &raw mut (*amstate).inp_extra;
    ret_extra = &raw mut (*amstate).ret_extra;

    if (*inp_extra).element_type != inpType {
        get_typlenbyvalalign(
            inpType,
            &raw mut (*inp_extra).typlen,
            &raw mut (*inp_extra).typbyval,
            &raw mut (*inp_extra).typalign,
        );
        (*inp_extra).element_type = inpType;
    }
    /* the int16 typlen is converted to int */
    inp_typlen = (*inp_extra).typlen as c_int;
    inp_typbyval = (*inp_extra).typbyval;
    inp_typalign = (*inp_extra).typalign;

    if (*ret_extra).element_type != retType {
        get_typlenbyvalalign(
            retType,
            &raw mut (*ret_extra).typlen,
            &raw mut (*ret_extra).typbyval,
            &raw mut (*ret_extra).typalign,
        );
        (*ret_extra).element_type = retType;
    }
    typlen = (*ret_extra).typlen as c_int;
    typbyval = (*ret_extra).typbyval;
    typalign = (*ret_extra).typalign;
    typalignby = typalign_to_alignby(typalign);

    /* Allocate temporary arrays for new values */
    /* int * size_t is computed in size_t */
    values = palloc((nitems as usize).wrapping_mul(size_of::<Datum>())) as *mut Datum;
    nulls = palloc((nitems as usize).wrapping_mul(size_of::<bool>())) as *mut bool;

    /* Loop over source data */
    array_iter_setup(iter, v, inp_typlen, inp_typbyval, inp_typalign);
    hasnulls = false;

    i = 0;
    while i < nitems {
        /* Get source element, checking for NULL */
        *transform_source = array_iter_next(iter, transform_source_isnull, i);

        /* Apply the given expression to source element */
        *values.offset(i as isize) = ExecEvalExpr(exprstate, econtext, nulls.offset(i as isize));

        if *nulls.offset(i as isize) {
            hasnulls = true;
        } else {
            /* Ensure data is not toasted */
            if typlen == -1 {
                *values.offset(i as isize) =
                    PointerGetDatum(PG_DETOAST_DATUM(*values.offset(i as isize)));
            }
            /* Update total result size */
            /* computed as in array_in */
            nbytes =
                att_addlength_datum(nbytes as Size, typlen, *values.offset(i as isize)) as int32;
            nbytes = att_nominal_alignby(nbytes as usize, typalignby as usize) as int32;
            /* check for overflow of total request */
            if !AllocSizeIsValid(nbytes as Size) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
                    errmsg!("array size exceeds the maximum allowed (%zu)", MaxAllocSize)
                );
            }
        }
        i += 1;
    }

    /* Allocate and fill the result array */
    if hasnulls {
        /* the size_t overhead is truncated to the int32 */
        dataoffset = ARR_OVERHEAD_WITHNULLS(ndim, nitems) as int32;
        nbytes = nbytes.wrapping_add(dataoffset);
    } else {
        dataoffset = 0; /* marker for no null bitmap */
        /* int32 += size_t: computed in size_t, truncated */
        nbytes = (nbytes as Size).wrapping_add(ARR_OVERHEAD_NONULLS(ndim)) as int32;
    }
    result = palloc0(nbytes as Size) as *mut ArrayType;
    SET_VARSIZE(result, nbytes as Size);
    (*result).ndim = ndim;
    (*result).dataoffset = dataoffset;
    (*result).elemtype = retType;
    memcpy(
        ARR_DIMS(result) as *mut c_void,
        AARR_DIMS(v) as *const c_void,
        (ndim as usize).wrapping_mul(size_of::<c_int>()),
    );
    memcpy(
        ARR_LBOUND(result) as *mut c_void,
        AARR_LBOUND(v) as *const c_void,
        (ndim as usize).wrapping_mul(size_of::<c_int>()),
    );

    CopyArrayEls(
        result, values, nulls, nitems, typlen, typbyval, typalign, false,
    );

    /*
     * Note: do not risk trying to pfree the results of the called expression
     */
    pfree(values as *mut c_void);
    pfree(nulls as *mut c_void);

    PointerGetDatum(result)
}

/*
 * construct_array	--- simple method for constructing an array object
 *
 * elems: array of Datum items to become the array contents
 *		  (NULL element values are not supported).
 * nelems: number of items
 * elmtype, elmlen, elmbyval, elmalign: info for the datatype of the items
 *
 * A palloc'd 1-D array object is constructed and returned.  Note that
 * elem values will be copied into the object even if pass-by-ref type.
 * Also note the result will be 0-D not 1-D if nelems = 0.
 *
 * NOTE: it would be cleaner to look up the elmlen/elmbval/elmalign info
 * from the system catalogs, given the elmtype.  However, the caller is
 * in a better position to cache this info across multiple uses, or even
 * to hard-wire values if the element type is hard-wired.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn construct_array(
    elems: *mut Datum,
    nelems: c_int,
    elmtype: Oid,
    elmlen: c_int,
    elmbyval: bool,
    elmalign: c_char,
) -> *mut ArrayType {
    let mut dims: [c_int; 1] = [0; 1];
    let mut lbs: [c_int; 1] = [0; 1];

    dims[0] = nelems;
    lbs[0] = 1;

    construct_md_array(
        elems,
        null_mut(),
        1,
        dims.as_mut_ptr(),
        lbs.as_mut_ptr(),
        elmtype,
        elmlen,
        elmbyval,
        elmalign,
    )
}

/*
 * Like construct_array(), where elmtype must be a built-in type, and
 * elmlen/elmbyval/elmalign is looked up from hardcoded data.  This is often
 * useful when manipulating arrays from/for system catalogs.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn construct_array_builtin(
    elems: *mut Datum,
    nelems: c_int,
    elmtype: Oid,
) -> *mut ArrayType {
    pg_func!(construct_array_builtin);
    let elmlen: c_int;
    let elmbyval: bool;
    let elmalign: c_char;

    /* the case labels are int constants, converted to Oid for the switch */
    match elmtype {
        t if t == CHAROID as Oid => {
            elmlen = 1;
            elmbyval = true;
            elmalign = TYPALIGN_CHAR as c_char;
        }

        t if t == CSTRINGOID as Oid => {
            elmlen = -2;
            elmbyval = false;
            elmalign = TYPALIGN_CHAR as c_char;
        }

        t if t == FLOAT4OID as Oid => {
            elmlen = size_of::<float4>() as c_int;
            elmbyval = true;
            elmalign = TYPALIGN_INT as c_char;
        }

        t if t == FLOAT8OID as Oid => {
            elmlen = size_of::<float8>() as c_int;
            elmbyval = true;
            elmalign = TYPALIGN_DOUBLE as c_char;
        }

        t if t == INT2OID as Oid => {
            elmlen = size_of::<int16>() as c_int;
            elmbyval = true;
            elmalign = TYPALIGN_SHORT as c_char;
        }

        t if t == INT4OID as Oid => {
            elmlen = size_of::<int32>() as c_int;
            elmbyval = true;
            elmalign = TYPALIGN_INT as c_char;
        }

        t if t == INT8OID as Oid => {
            elmlen = size_of::<int64>() as c_int;
            elmbyval = true;
            elmalign = TYPALIGN_DOUBLE as c_char;
        }

        t if t == NAMEOID as Oid => {
            elmlen = NAMEDATALEN;
            elmbyval = false;
            elmalign = TYPALIGN_CHAR as c_char;
        }

        /* case OIDOID: case REGTYPEOID: (fall through) */
        t if t == OIDOID as Oid || t == REGTYPEOID as Oid => {
            elmlen = size_of::<Oid>() as c_int;
            elmbyval = true;
            elmalign = TYPALIGN_INT as c_char;
        }

        t if t == TEXTOID as Oid => {
            elmlen = -1;
            elmbyval = false;
            elmalign = TYPALIGN_INT as c_char;
        }

        t if t == TIDOID as Oid => {
            elmlen = size_of::<ItemPointerData>() as c_int;
            elmbyval = false;
            elmalign = TYPALIGN_SHORT as c_char;
        }

        t if t == XIDOID as Oid => {
            elmlen = size_of::<TransactionId>() as c_int;
            elmbyval = true;
            elmalign = TYPALIGN_INT as c_char;
        }

        _ => {
            elog!(
                ERROR,
                "type %u not supported by construct_array_builtin()",
                elmtype
            );
            /* keep compiler quiet: never reached, after the ERROR above */
            #[allow(unreachable_code)]
            {
                elmlen = 0;
                elmbyval = false;
                elmalign = 0;
            }
        }
    }

    construct_array(elems, nelems, elmtype, elmlen, elmbyval, elmalign)
}

/*
 * construct_md_array	--- simple method for constructing an array object
 *							with arbitrary dimensions and possible NULLs
 *
 * elems: array of Datum items to become the array contents
 * nulls: array of is-null flags (can be NULL if no nulls)
 * ndims: number of dimensions
 * dims: integer array with size of each dimension
 * lbs: integer array with lower bound of each dimension
 * elmtype, elmlen, elmbyval, elmalign: info for the datatype of the items
 *
 * A palloc'd ndims-D array object is constructed and returned.  Note that
 * elem values will be copied into the object even if pass-by-ref type.
 * Also note the result will be 0-D not ndims-D if any dims[i] = 0.
 *
 * NOTE: it would be cleaner to look up the elmlen/elmbval/elmalign info
 * from the system catalogs, given the elmtype.  However, the caller is
 * in a better position to cache this info across multiple uses, or even
 * to hard-wire values if the element type is hard-wired.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn construct_md_array(
    elems: *mut Datum,
    nulls: *mut bool,
    ndims: c_int,
    dims: *mut c_int,
    lbs: *mut c_int,
    elmtype: Oid,
    elmlen: c_int,
    elmbyval: bool,
    elmalign: c_char,
) -> *mut ArrayType {
    pg_func!(construct_md_array);
    let result: *mut ArrayType;
    let mut hasnulls: bool;
    let mut nbytes: int32;
    let dataoffset: int32;
    let mut i: c_int;
    let nelems: c_int;
    let elmalignby: uint8 = typalign_to_alignby(elmalign);

    if ndims < 0 {
        /* we do allow zero-dimension arrays */
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("invalid number of dimensions: %d", ndims)
        );
    }
    if ndims > MAXDIM {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
            errmsg!(
                "number of array dimensions (%d) exceeds the maximum allowed (%d)",
                ndims,
                MAXDIM
            )
        );
    }

    /* This checks for overflow of the array dimensions */
    nelems = ArrayGetNItems(ndims, dims);
    ArrayCheckBounds(ndims, dims, lbs);

    /* if ndims <= 0 or any dims[i] == 0, return empty array */
    if nelems <= 0 {
        return construct_empty_array(elmtype);
    }

    /* compute required space */
    nbytes = 0;
    hasnulls = false;
    i = 0;
    while i < nelems {
        if !nulls.is_null() && *nulls.offset(i as isize) {
            hasnulls = true;
            i += 1;
            continue;
        }
        /* make sure data is not toasted */
        if elmlen == -1 {
            *elems.offset(i as isize) =
                PointerGetDatum(PG_DETOAST_DATUM(*elems.offset(i as isize)));
        }
        /* computed as in array_in */
        nbytes = att_addlength_datum(nbytes as Size, elmlen, *elems.offset(i as isize)) as int32;
        nbytes = att_nominal_alignby(nbytes as usize, elmalignby as usize) as int32;
        /* check for overflow of total request */
        if !AllocSizeIsValid(nbytes as Size) {
            ereport!(
                ERROR,
                errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
                errmsg!("array size exceeds the maximum allowed (%zu)", MaxAllocSize)
            );
        }
        i += 1;
    }

    /* Allocate and initialize result array */
    if hasnulls {
        /* the size_t overhead is truncated to the int32 */
        dataoffset = ARR_OVERHEAD_WITHNULLS(ndims, nelems) as int32;
        nbytes = nbytes.wrapping_add(dataoffset);
    } else {
        dataoffset = 0; /* marker for no null bitmap */
        /* int32 += size_t: computed in size_t, truncated */
        nbytes = (nbytes as Size).wrapping_add(ARR_OVERHEAD_NONULLS(ndims)) as int32;
    }
    result = palloc0(nbytes as Size) as *mut ArrayType;
    SET_VARSIZE(result, nbytes as Size);
    (*result).ndim = ndims;
    (*result).dataoffset = dataoffset;
    (*result).elemtype = elmtype;
    memcpy(
        ARR_DIMS(result) as *mut c_void,
        dims as *const c_void,
        (ndims as usize).wrapping_mul(size_of::<c_int>()),
    );
    memcpy(
        ARR_LBOUND(result) as *mut c_void,
        lbs as *const c_void,
        (ndims as usize).wrapping_mul(size_of::<c_int>()),
    );

    CopyArrayEls(
        result, elems, nulls, nelems, elmlen, elmbyval, elmalign, false,
    );

    result
}

/*
 * construct_empty_array	--- make a zero-dimensional array of given type
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn construct_empty_array(elmtype: Oid) -> *mut ArrayType {
    let result: *mut ArrayType;

    result = palloc0_object::<ArrayType>();
    SET_VARSIZE(result, size_of::<ArrayType>());
    (*result).ndim = 0;
    (*result).dataoffset = 0;
    (*result).elemtype = elmtype;
    result
}

/*
 * construct_empty_expanded_array: make an empty expanded array
 * given only type information.  (metacache can be NULL if not needed.)
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn construct_empty_expanded_array(
    element_type: Oid,
    parentcontext: MemoryContext,
    metacache: *mut ArrayMetaState,
) -> *mut ExpandedArrayHeader {
    let array: *mut ArrayType = construct_empty_array(element_type);
    let d: Datum;

    d = expand_array(PointerGetDatum(array), parentcontext, metacache);
    pfree(array as *mut c_void);
    DatumGetEOHP(d) as *mut ExpandedArrayHeader
}

/*
 * deconstruct_array  --- simple method for extracting data from an array
 *
 * array: array object to examine (must not be NULL)
 * elmtype, elmlen, elmbyval, elmalign: info for the datatype of the items
 * elemsp: return value, set to point to palloc'd array of Datum values
 * nullsp: return value, set to point to palloc'd array of isnull markers
 * nelemsp: return value, set to number of extracted values
 *
 * The caller may pass nullsp == NULL if it does not support NULLs in the
 * array.  Note that this produces a very uninformative error message,
 * so do it only in cases where a NULL is really not expected.
 *
 * If array elements are pass-by-ref data type, the returned Datums will
 * be pointers into the array object.
 *
 * NOTE: it would be cleaner to look up the elmlen/elmbval/elmalign info
 * from the system catalogs, given the elmtype.  However, the caller is
 * in a better position to cache this info across multiple uses, or even
 * to hard-wire values if the element type is hard-wired.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn deconstruct_array(
    array: *const ArrayType,
    elmtype: Oid,
    elmlen: c_int,
    elmbyval: bool,
    elmalign: c_char,
    elemsp: *mut *mut Datum,
    nullsp: *mut *mut bool,
    nelemsp: *mut c_int,
) {
    pg_func!(deconstruct_array);
    let elems: *mut Datum;
    let nulls: *mut bool;
    let nelems: c_int;
    let mut p: *mut c_char;
    let mut bitmap: *mut uint8;
    let mut bitmask: c_int;
    let mut i: c_int;
    let elmalignby: uint8 = typalign_to_alignby(elmalign);

    Assert!(ARR_ELEMTYPE(array) == elmtype);
    /* elmtype is read only by the assertion */
    let _ = elmtype;

    nelems = ArrayGetNItems(ARR_NDIM(array), ARR_DIMS(array));
    /* the int count is converted to size_t */
    elems = palloc_array::<Datum>(nelems as Size);
    *elemsp = elems;
    if !nullsp.is_null() {
        nulls = palloc0_array::<bool>(nelems as Size);
        *nullsp = nulls;
    } else {
        nulls = null_mut();
    }
    *nelemsp = nelems;

    p = ARR_DATA_PTR(array);
    bitmap = ARR_NULLBITMAP(array);
    bitmask = 1;

    i = 0;
    while i < nelems {
        /* Get source element, checking for NULL */
        /* the uint8 bitmap byte is promoted to int for the & */
        if !bitmap.is_null() && (*bitmap as c_int & bitmask) == 0 {
            *elems.offset(i as isize) = 0 as Datum;
            if !nulls.is_null() {
                *nulls.offset(i as isize) = true;
            } else {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_NULL_VALUE_NOT_ALLOWED),
                    errmsg!("null array element not allowed in this context")
                );
            }
        } else {
            *elems.offset(i as isize) = fetch_att(p, elmbyval, elmlen);
            /*
             * The C passes the char * p as cur_offset: its address is
             * computed with as a uintptr_t and put back with with_addr, as in
             * array_iter_next.
             */
            p = p.with_addr(att_addlength_pointer(p.addr(), elmlen, p));
            p = p.with_addr(att_nominal_alignby(p.addr(), elmalignby as usize));
        }

        /* advance bitmap pointer if any */
        if !bitmap.is_null() {
            bitmask <<= 1;
            if bitmask == 0x100 {
                bitmap = bitmap.add(1);
                bitmask = 1;
            }
        }
        i += 1;
    }
}

/*
 * Like deconstruct_array(), where elmtype must be a built-in type, and
 * elmlen/elmbyval/elmalign is looked up from hardcoded data.  This is often
 * useful when manipulating arrays from/for system catalogs.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn deconstruct_array_builtin(
    array: *const ArrayType,
    elmtype: Oid,
    elemsp: *mut *mut Datum,
    nullsp: *mut *mut bool,
    nelemsp: *mut c_int,
) {
    pg_func!(deconstruct_array_builtin);
    let elmlen: c_int;
    let elmbyval: bool;
    let elmalign: c_char;

    /* the case labels are int constants, converted to Oid for the switch */
    match elmtype {
        t if t == CHAROID as Oid => {
            elmlen = 1;
            elmbyval = true;
            elmalign = TYPALIGN_CHAR as c_char;
        }

        t if t == CSTRINGOID as Oid => {
            elmlen = -2;
            elmbyval = false;
            elmalign = TYPALIGN_CHAR as c_char;
        }

        t if t == FLOAT8OID as Oid => {
            elmlen = size_of::<float8>() as c_int;
            elmbyval = true;
            elmalign = TYPALIGN_DOUBLE as c_char;
        }

        t if t == INT2OID as Oid => {
            elmlen = size_of::<int16>() as c_int;
            elmbyval = true;
            elmalign = TYPALIGN_SHORT as c_char;
        }

        t if t == INT4OID as Oid => {
            elmlen = size_of::<int32>() as c_int;
            elmbyval = true;
            elmalign = TYPALIGN_INT as c_char;
        }

        t if t == OIDOID as Oid => {
            elmlen = size_of::<Oid>() as c_int;
            elmbyval = true;
            elmalign = TYPALIGN_INT as c_char;
        }

        t if t == TEXTOID as Oid => {
            elmlen = -1;
            elmbyval = false;
            elmalign = TYPALIGN_INT as c_char;
        }

        t if t == TIDOID as Oid => {
            elmlen = size_of::<ItemPointerData>() as c_int;
            elmbyval = false;
            elmalign = TYPALIGN_SHORT as c_char;
        }

        _ => {
            elog!(
                ERROR,
                "type %u not supported by deconstruct_array_builtin()",
                elmtype
            );
            /* keep compiler quiet: never reached, after the ERROR above */
            #[allow(unreachable_code)]
            {
                elmlen = 0;
                elmbyval = false;
                elmalign = 0;
            }
        }
    }

    deconstruct_array(
        array, elmtype, elmlen, elmbyval, elmalign, elemsp, nullsp, nelemsp,
    );
}

/*
 * array_contains_nulls --- detect whether an array has any null elements
 *
 * This gives an accurate answer, whereas testing ARR_HASNULL only tells
 * if the array *might* contain a null.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn array_contains_nulls(array: *const ArrayType) -> bool {
    let mut nelems: c_int;
    let mut bitmap: *mut uint8;
    let mut bitmask: c_int;

    /* Easy answer if there's no null bitmap */
    if !ARR_HASNULL(array) {
        return false;
    }

    nelems = ArrayGetNItems(ARR_NDIM(array), ARR_DIMS(array));

    bitmap = ARR_NULLBITMAP(array);

    /* check whole bytes of the bitmap byte-at-a-time */
    while nelems >= 8 {
        /* the uint8 is promoted to int for the comparison */
        if *bitmap as c_int != 0xFF {
            return true;
        }
        bitmap = bitmap.add(1);
        nelems -= 8;
    }

    /* check last partial byte */
    bitmask = 1;
    while nelems > 0 {
        if (*bitmap as c_int & bitmask) == 0 {
            return true;
        }
        bitmask <<= 1;
        nelems -= 1;
    }

    false
}

/* Address of fcinfo->args[n], which the C indexes directly. */
#[inline(always)]
unsafe fn fcinfo_arg(fcinfo: FunctionCallInfo, n: usize) -> *mut NullableDatum {
    (&raw mut (*fcinfo).args).cast::<NullableDatum>().add(n)
}

/*
 * array_eq :
 *		  compares two arrays for equality
 * result :
 *		  returns true if the arrays are equal, false otherwise.
 *
 * Note: we do not use array_cmp here, since equality may be meaningful in
 * datatypes that don't have a total ordering (and hence no btree support).
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn array_eq(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(array_eq);
    LOCAL_FCINFO!(locfcinfo, 2);
    let array1: *mut AnyArrayType = PG_GETARG_ANY_ARRAY_P(fcinfo, 0);
    let array2: *mut AnyArrayType = PG_GETARG_ANY_ARRAY_P(fcinfo, 1);
    let collation: Oid = PG_GET_COLLATION(fcinfo);
    let ndims1: c_int = AARR_NDIM(array1);
    let ndims2: c_int = AARR_NDIM(array2);
    let dims1: *mut c_int = AARR_DIMS(array1);
    let dims2: *mut c_int = AARR_DIMS(array2);
    let lbs1: *mut c_int = AARR_LBOUND(array1);
    let lbs2: *mut c_int = AARR_LBOUND(array2);
    let element_type: Oid = AARR_ELEMTYPE(array1);
    let mut result: bool = true;
    let nitems: c_int;
    let mut typentry: *mut TypeCacheEntry;
    let typlen: c_int;
    let typbyval: bool;
    let typalign: c_char;
    /* filled in by array_iter_setup */
    let mut it1 = MaybeUninit::<array_iter>::uninit();
    let it1: *mut array_iter = it1.as_mut_ptr();
    let mut it2 = MaybeUninit::<array_iter>::uninit();
    let it2: *mut array_iter = it2.as_mut_ptr();
    let mut i: c_int;

    if element_type != AARR_ELEMTYPE(array2) {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATATYPE_MISMATCH),
            errmsg!("cannot compare arrays of different element types")
        );
    }

    /* fast path if the arrays do not have the same dimensionality */
    /* the int ndims1 is converted to size_t for the multiplication */
    if ndims1 != ndims2
        || memcmp(
            dims1 as *const c_void,
            dims2 as *const c_void,
            (ndims1 as usize).wrapping_mul(size_of::<c_int>()),
        ) != 0
        || memcmp(
            lbs1 as *const c_void,
            lbs2 as *const c_void,
            (ndims1 as usize).wrapping_mul(size_of::<c_int>()),
        ) != 0
    {
        result = false;
    } else {
        /*
         * We arrange to look up the equality function only once per series of
         * calls, assuming the element type doesn't change underneath us.  The
         * typcache is used so that we have no memory leakage when being used
         * as an index support function.
         */
        typentry = (*(*fcinfo).flinfo).fn_extra as *mut TypeCacheEntry;
        if typentry.is_null() || (*typentry).type_id != element_type {
            typentry = lookup_type_cache(element_type, TYPECACHE_EQ_OPR_FINFO);
            if !OidIsValid((*typentry).eq_opr_finfo.fn_oid) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_UNDEFINED_FUNCTION),
                    errmsg!(
                        "could not identify an equality operator for type %s",
                        format_type_be(element_type)
                    )
                );
            }
            (*(*fcinfo).flinfo).fn_extra = typentry as *mut c_void;
        }
        /* the int16 typlen is converted to int */
        typlen = (*typentry).typlen as c_int;
        typbyval = (*typentry).typbyval;
        typalign = (*typentry).typalign;

        /*
         * apply the operator to each pair of array elements.
         */
        InitFunctionCallInfoData(
            locfcinfo,
            &raw mut (*typentry).eq_opr_finfo,
            2,
            collation,
            null_mut(),
            null_mut(),
        );

        /* Loop over source data */
        nitems = ArrayGetNItems(ndims1, dims1);
        array_iter_setup(it1, array1, typlen, typbyval, typalign);
        array_iter_setup(it2, array2, typlen, typbyval, typalign);

        i = 0;
        while i < nitems {
            let elt1: Datum;
            let elt2: Datum;
            /* filled in by array_iter_next */
            let mut isnull1: bool = false;
            let mut isnull2: bool = false;
            let oprresult: bool;

            /* Get elements, checking for NULL */
            elt1 = array_iter_next(it1, &raw mut isnull1, i);
            elt2 = array_iter_next(it2, &raw mut isnull2, i);

            /*
             * We consider two NULLs equal; NULL and not-NULL are unequal.
             */
            if isnull1 && isnull2 {
                i += 1;
                continue;
            }
            if isnull1 || isnull2 {
                result = false;
                break;
            }

            /*
             * Apply the operator to the element pair; treat NULL as false
             */
            (*fcinfo_arg(locfcinfo, 0)).value = elt1;
            (*fcinfo_arg(locfcinfo, 0)).isnull = false;
            (*fcinfo_arg(locfcinfo, 1)).value = elt2;
            (*fcinfo_arg(locfcinfo, 1)).isnull = false;
            (*locfcinfo).isnull = false;
            oprresult = DatumGetBool(FunctionCallInvoke(locfcinfo));
            if (*locfcinfo).isnull || !oprresult {
                result = false;
                break;
            }
            i += 1;
        }
    }

    /* Avoid leaking memory when handed toasted input. */
    AARR_FREE_IF_COPY(fcinfo, array1, 0);
    AARR_FREE_IF_COPY(fcinfo, array2, 1);

    BoolGetDatum(result)
}

/*-----------------------------------------------------------------------------
 * array-array bool operators:
 *		Given two arrays, iterate comparison operators
 *		over the array. Uses logic similar to text comparison
 *		functions, except element-by-element instead of
 *		character-by-character.
 *----------------------------------------------------------------------------
 */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn array_ne(fcinfo: FunctionCallInfo) -> Datum {
    BoolGetDatum(!DatumGetBool(array_eq(fcinfo)))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn array_lt(fcinfo: FunctionCallInfo) -> Datum {
    BoolGetDatum(array_cmp(fcinfo) < 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn array_gt(fcinfo: FunctionCallInfo) -> Datum {
    BoolGetDatum(array_cmp(fcinfo) > 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn array_le(fcinfo: FunctionCallInfo) -> Datum {
    BoolGetDatum(array_cmp(fcinfo) <= 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn array_ge(fcinfo: FunctionCallInfo) -> Datum {
    BoolGetDatum(array_cmp(fcinfo) >= 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn btarraycmp(fcinfo: FunctionCallInfo) -> Datum {
    Int32GetDatum(array_cmp(fcinfo))
}

/*
 * array_cmp()
 * Internal comparison function for arrays.
 *
 * Returns -1, 0 or 1
 */
unsafe fn array_cmp(fcinfo: FunctionCallInfo) -> c_int {
    pg_func!(array_cmp);
    LOCAL_FCINFO!(locfcinfo, 2);
    let array1: *mut AnyArrayType = PG_GETARG_ANY_ARRAY_P(fcinfo, 0);
    let array2: *mut AnyArrayType = PG_GETARG_ANY_ARRAY_P(fcinfo, 1);
    let collation: Oid = PG_GET_COLLATION(fcinfo);
    let ndims1: c_int = AARR_NDIM(array1);
    let ndims2: c_int = AARR_NDIM(array2);
    let dims1: *mut c_int = AARR_DIMS(array1);
    let dims2: *mut c_int = AARR_DIMS(array2);
    let nitems1: c_int = ArrayGetNItems(ndims1, dims1);
    let nitems2: c_int = ArrayGetNItems(ndims2, dims2);
    let element_type: Oid = AARR_ELEMTYPE(array1);
    let mut result: c_int = 0;
    let mut typentry: *mut TypeCacheEntry;
    let typlen: c_int;
    let typbyval: bool;
    let typalign: c_char;
    let min_nitems: c_int;
    /* filled in by array_iter_setup */
    let mut it1 = MaybeUninit::<array_iter>::uninit();
    let it1: *mut array_iter = it1.as_mut_ptr();
    let mut it2 = MaybeUninit::<array_iter>::uninit();
    let it2: *mut array_iter = it2.as_mut_ptr();
    let mut i: c_int;

    if element_type != AARR_ELEMTYPE(array2) {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATATYPE_MISMATCH),
            errmsg!("cannot compare arrays of different element types")
        );
    }

    /*
     * We arrange to look up the comparison function only once per series of
     * calls, assuming the element type doesn't change underneath us. The
     * typcache is used so that we have no memory leakage when being used as
     * an index support function.
     */
    typentry = (*(*fcinfo).flinfo).fn_extra as *mut TypeCacheEntry;
    if typentry.is_null() || (*typentry).type_id != element_type {
        typentry = lookup_type_cache(element_type, TYPECACHE_CMP_PROC_FINFO);
        if !OidIsValid((*typentry).cmp_proc_finfo.fn_oid) {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_FUNCTION),
                errmsg!(
                    "could not identify a comparison function for type %s",
                    format_type_be(element_type)
                )
            );
        }
        (*(*fcinfo).flinfo).fn_extra = typentry as *mut c_void;
    }
    /* the int16 typlen is converted to int */
    typlen = (*typentry).typlen as c_int;
    typbyval = (*typentry).typbyval;
    typalign = (*typentry).typalign;

    /*
     * apply the operator to each pair of array elements.
     */
    InitFunctionCallInfoData(
        locfcinfo,
        &raw mut (*typentry).cmp_proc_finfo,
        2,
        collation,
        null_mut(),
        null_mut(),
    );

    /* Loop over source data */
    min_nitems = Min(nitems1, nitems2);
    array_iter_setup(it1, array1, typlen, typbyval, typalign);
    array_iter_setup(it2, array2, typlen, typbyval, typalign);

    i = 0;
    while i < min_nitems {
        let elt1: Datum;
        let elt2: Datum;
        /* filled in by array_iter_next */
        let mut isnull1: bool = false;
        let mut isnull2: bool = false;
        let cmpresult: int32;

        /* Get elements, checking for NULL */
        elt1 = array_iter_next(it1, &raw mut isnull1, i);
        elt2 = array_iter_next(it2, &raw mut isnull2, i);

        /*
         * We consider two NULLs equal; NULL > not-NULL.
         */
        if isnull1 && isnull2 {
            i += 1;
            continue;
        }
        if isnull1 {
            /* arg1 is greater than arg2 */
            result = 1;
            break;
        }
        if isnull2 {
            /* arg1 is less than arg2 */
            result = -1;
            break;
        }

        /* Compare the pair of elements */
        (*fcinfo_arg(locfcinfo, 0)).value = elt1;
        (*fcinfo_arg(locfcinfo, 0)).isnull = false;
        (*fcinfo_arg(locfcinfo, 1)).value = elt2;
        (*fcinfo_arg(locfcinfo, 1)).isnull = false;
        cmpresult = DatumGetInt32(FunctionCallInvoke(locfcinfo));

        /* We don't expect comparison support functions to return null */
        Assert!(!(*locfcinfo).isnull);

        if cmpresult == 0 {
            i += 1;
            continue; /* equal */
        }

        if cmpresult < 0 {
            /* arg1 is less than arg2 */
            result = -1;
            break;
        } else {
            /* arg1 is greater than arg2 */
            result = 1;
            break;
        }
    }

    /*
     * If arrays contain same data (up to end of shorter one), apply
     * additional rules to sort by dimensionality.  The relative significance
     * of the different bits of information is historical; mainly we just care
     * that we don't say "equal" for arrays of different dimensionality.
     */
    if result == 0 {
        if nitems1 != nitems2 {
            result = if nitems1 < nitems2 { -1 } else { 1 };
        } else if ndims1 != ndims2 {
            result = if ndims1 < ndims2 { -1 } else { 1 };
        } else {
            i = 0;
            while i < ndims1 {
                if *dims1.offset(i as isize) != *dims2.offset(i as isize) {
                    result = if *dims1.offset(i as isize) < *dims2.offset(i as isize) {
                        -1
                    } else {
                        1
                    };
                    break;
                }
                i += 1;
            }
            if result == 0 {
                let lbound1: *mut c_int = AARR_LBOUND(array1);
                let lbound2: *mut c_int = AARR_LBOUND(array2);

                i = 0;
                while i < ndims1 {
                    if *lbound1.offset(i as isize) != *lbound2.offset(i as isize) {
                        result = if *lbound1.offset(i as isize) < *lbound2.offset(i as isize) {
                            -1
                        } else {
                            1
                        };
                        break;
                    }
                    i += 1;
                }
            }
        }
    }

    /* Avoid leaking memory when handed toasted input. */
    AARR_FREE_IF_COPY(fcinfo, array1, 0);
    AARR_FREE_IF_COPY(fcinfo, array2, 1);

    result
}

/*-----------------------------------------------------------------------------
 * array hashing
 *		Hash the elements and combine the results.
 *----------------------------------------------------------------------------
 */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn hash_array(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(hash_array);
    LOCAL_FCINFO!(locfcinfo, 1);
    let array: *mut AnyArrayType = PG_GETARG_ANY_ARRAY_P(fcinfo, 0);
    let ndims: c_int = AARR_NDIM(array);
    let dims: *mut c_int = AARR_DIMS(array);
    let element_type: Oid = AARR_ELEMTYPE(array);
    let mut result: uint32 = 1;
    let nitems: c_int;
    let mut typentry: *mut TypeCacheEntry;
    let typlen: c_int;
    let typbyval: bool;
    let typalign: c_char;
    let mut i: c_int;
    /* filled in by array_iter_setup */
    let mut iter = MaybeUninit::<array_iter>::uninit();
    let iter: *mut array_iter = iter.as_mut_ptr();

    /*
     * We arrange to look up the hash function only once per series of calls,
     * assuming the element type doesn't change underneath us.  The typcache
     * is used so that we have no memory leakage when being used as an index
     * support function.
     */
    typentry = (*(*fcinfo).flinfo).fn_extra as *mut TypeCacheEntry;
    if typentry.is_null() || (*typentry).type_id != element_type {
        typentry = lookup_type_cache(element_type, TYPECACHE_HASH_PROC_FINFO);
        /* the int constant is converted to Oid for the comparison */
        if !OidIsValid((*typentry).hash_proc_finfo.fn_oid) && element_type != RECORDOID as Oid {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_FUNCTION),
                errmsg!(
                    "could not identify a hash function for type %s",
                    format_type_be(element_type)
                )
            );
        }

        /*
         * The type cache doesn't believe that record is hashable (see
         * cache_record_field_properties()), but since we're here, we're
         * committed to hashing, so we can assume it does.  Worst case, if any
         * components of the record don't support hashing, we will fail at
         * execution.
         */
        if element_type == RECORDOID as Oid {
            let oldcontext: MemoryContext;
            let record_typentry: *mut TypeCacheEntry;

            oldcontext = MemoryContextSwitchTo((*(*fcinfo).flinfo).fn_mcxt);

            /*
             * Make fake type cache entry structure.  Note that we can't just
             * modify typentry, since that points directly into the type
             * cache.
             */
            record_typentry = palloc0_object::<TypeCacheEntry>();
            (*record_typentry).type_id = element_type;

            /* fill in what we need below */
            (*record_typentry).typlen = (*typentry).typlen;
            (*record_typentry).typbyval = (*typentry).typbyval;
            (*record_typentry).typalign = (*typentry).typalign;
            /* the int constant is converted to the Oid parameter */
            fmgr_info(
                F_HASH_RECORD as Oid,
                &raw mut (*record_typentry).hash_proc_finfo,
            );

            MemoryContextSwitchTo(oldcontext);

            typentry = record_typentry;
        }

        (*(*fcinfo).flinfo).fn_extra = typentry as *mut c_void;
    }

    /* the int16 typlen is converted to int */
    typlen = (*typentry).typlen as c_int;
    typbyval = (*typentry).typbyval;
    typalign = (*typentry).typalign;

    /*
     * apply the hash function to each array element.
     */
    InitFunctionCallInfoData(
        locfcinfo,
        &raw mut (*typentry).hash_proc_finfo,
        1,
        PG_GET_COLLATION(fcinfo),
        null_mut(),
        null_mut(),
    );

    /* Loop over source data */
    nitems = ArrayGetNItems(ndims, dims);
    array_iter_setup(iter, array, typlen, typbyval, typalign);

    i = 0;
    while i < nitems {
        let elt: Datum;
        /* filled in by array_iter_next */
        let mut isnull: bool = false;
        let elthash: uint32;

        /* Get element, checking for NULL */
        elt = array_iter_next(iter, &raw mut isnull, i);

        if isnull {
            /* Treat nulls as having hashvalue 0 */
            elthash = 0;
        } else {
            /* Apply the hash function */
            (*fcinfo_arg(locfcinfo, 0)).value = elt;
            (*fcinfo_arg(locfcinfo, 0)).isnull = false;
            elthash = DatumGetUInt32(FunctionCallInvoke(locfcinfo));
            /* We don't expect hash functions to return null */
            Assert!(!(*locfcinfo).isnull);
        }

        /*
         * Combine hash values of successive elements by multiplying the
         * current value by 31 and adding on the new element's hash value.
         *
         * The result is a sum in which each element's hash value is
         * multiplied by a different power of 31. This is modulo 2^32
         * arithmetic, and the powers of 31 modulo 2^32 form a cyclic group of
         * order 2^27. So for arrays of up to 2^27 elements, each element's
         * hash value is multiplied by a different (odd) number, resulting in
         * a good mixing of all the elements' hash values.
         */
        result = (result << 5).wrapping_sub(result).wrapping_add(elthash);
        i += 1;
    }

    /* Avoid leaking memory when handed toasted input. */
    AARR_FREE_IF_COPY(fcinfo, array, 0);

    UInt32GetDatum(result)
}

/*
 * Returns 64-bit value by hashing a value to a 64-bit value, with a seed.
 * Otherwise, similar to hash_array.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hash_array_extended(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(hash_array_extended);
    LOCAL_FCINFO!(locfcinfo, 2);
    let array: *mut AnyArrayType = PG_GETARG_ANY_ARRAY_P(fcinfo, 0);
    /* the int64 is converted to the uint64 */
    let seed: uint64 = PG_GETARG_INT64(fcinfo, 1) as uint64;
    let ndims: c_int = AARR_NDIM(array);
    let dims: *mut c_int = AARR_DIMS(array);
    let element_type: Oid = AARR_ELEMTYPE(array);
    let mut result: uint64 = 1;
    let nitems: c_int;
    let mut typentry: *mut TypeCacheEntry;
    let typlen: c_int;
    let typbyval: bool;
    let typalign: c_char;
    let mut i: c_int;
    /* filled in by array_iter_setup */
    let mut iter = MaybeUninit::<array_iter>::uninit();
    let iter: *mut array_iter = iter.as_mut_ptr();

    typentry = (*(*fcinfo).flinfo).fn_extra as *mut TypeCacheEntry;
    if typentry.is_null() || (*typentry).type_id != element_type {
        typentry = lookup_type_cache(element_type, TYPECACHE_HASH_EXTENDED_PROC_FINFO);
        if !OidIsValid((*typentry).hash_extended_proc_finfo.fn_oid) {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_FUNCTION),
                errmsg!(
                    "could not identify an extended hash function for type %s",
                    format_type_be(element_type)
                )
            );
        }
        (*(*fcinfo).flinfo).fn_extra = typentry as *mut c_void;
    }
    /* the int16 typlen is converted to int */
    typlen = (*typentry).typlen as c_int;
    typbyval = (*typentry).typbyval;
    typalign = (*typentry).typalign;

    InitFunctionCallInfoData(
        locfcinfo,
        &raw mut (*typentry).hash_extended_proc_finfo,
        2,
        PG_GET_COLLATION(fcinfo),
        null_mut(),
        null_mut(),
    );

    /* Loop over source data */
    nitems = ArrayGetNItems(ndims, dims);
    array_iter_setup(iter, array, typlen, typbyval, typalign);

    i = 0;
    while i < nitems {
        let elt: Datum;
        /* filled in by array_iter_next */
        let mut isnull: bool = false;
        let elthash: uint64;

        /* Get element, checking for NULL */
        elt = array_iter_next(iter, &raw mut isnull, i);

        if isnull {
            elthash = 0;
        } else {
            /* Apply the hash function */
            (*fcinfo_arg(locfcinfo, 0)).value = elt;
            (*fcinfo_arg(locfcinfo, 0)).isnull = false;
            /* the uint64 seed is converted to the int64 parameter */
            (*fcinfo_arg(locfcinfo, 1)).value = Int64GetDatum(seed as int64);
            (*fcinfo_arg(locfcinfo, 1)).isnull = false;
            elthash = DatumGetUInt64(FunctionCallInvoke(locfcinfo));
            /* We don't expect hash functions to return null */
            Assert!(!(*locfcinfo).isnull);
        }

        result = (result << 5).wrapping_sub(result).wrapping_add(elthash);
        i += 1;
    }

    AARR_FREE_IF_COPY(fcinfo, array, 0);

    UInt64GetDatum(result)
}

/*-----------------------------------------------------------------------------
 * array overlap/containment comparisons
 *		These use the same methods of comparing array elements as array_eq.
 *		We consider only the elements of the arrays, ignoring dimensionality.
 *----------------------------------------------------------------------------
 */

/*
 * array_contain_compare :
 *		  compares two arrays for overlap/containment
 *
 * When matchall is true, return true if all members of array1 are in array2.
 * When matchall is false, return true if any members of array1 are in array2.
 */
unsafe fn array_contain_compare(
    array1: *mut AnyArrayType,
    array2: *mut AnyArrayType,
    collation: Oid,
    matchall: bool,
    fn_extra: *mut *mut c_void,
) -> bool {
    pg_func!(array_contain_compare);
    LOCAL_FCINFO!(locfcinfo, 2);
    let mut result: bool = matchall;
    let element_type: Oid = AARR_ELEMTYPE(array1);
    let mut typentry: *mut TypeCacheEntry;
    let nelems1: c_int;
    /* filled in by deconstruct_array, or assigned below */
    let mut values2: *mut Datum = null_mut();
    let mut nulls2: *mut bool = null_mut();
    let mut nelems2: c_int = 0;
    let typlen: c_int;
    let typbyval: bool;
    let typalign: c_char;
    let mut i: c_int;
    let mut j: c_int;
    /* filled in by array_iter_setup */
    let mut it1 = MaybeUninit::<array_iter>::uninit();
    let it1: *mut array_iter = it1.as_mut_ptr();

    if element_type != AARR_ELEMTYPE(array2) {
        ereport!(
            ERROR,
            errcode(ERRCODE_DATATYPE_MISMATCH),
            errmsg!("cannot compare arrays of different element types")
        );
    }

    /*
     * We arrange to look up the equality function only once per series of
     * calls, assuming the element type doesn't change underneath us.  The
     * typcache is used so that we have no memory leakage when being used as
     * an index support function.
     */
    typentry = *fn_extra as *mut TypeCacheEntry;
    if typentry.is_null() || (*typentry).type_id != element_type {
        typentry = lookup_type_cache(element_type, TYPECACHE_EQ_OPR_FINFO);
        if !OidIsValid((*typentry).eq_opr_finfo.fn_oid) {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_FUNCTION),
                errmsg!(
                    "could not identify an equality operator for type %s",
                    format_type_be(element_type)
                )
            );
        }
        *fn_extra = typentry as *mut c_void;
    }
    /* the int16 typlen is converted to int */
    typlen = (*typentry).typlen as c_int;
    typbyval = (*typentry).typbyval;
    typalign = (*typentry).typalign;

    /*
     * Since we probably will need to scan array2 multiple times, it's
     * worthwhile to use deconstruct_array on it.  We scan array1 the hard way
     * however, since we very likely won't need to look at all of it.
     */
    if VARATT_IS_EXPANDED_HEADER(array2) {
        /* This should be safe even if input is read-only */
        deconstruct_expanded_array(&raw mut (*array2).xpn);
        values2 = (*array2).xpn.dvalues;
        nulls2 = (*array2).xpn.dnulls;
        nelems2 = (*array2).xpn.nelems;
    } else {
        deconstruct_array(
            array2 as *mut ArrayType,
            element_type,
            typlen,
            typbyval,
            typalign,
            &raw mut values2,
            &raw mut nulls2,
            &raw mut nelems2,
        );
    }

    /*
     * Apply the comparison operator to each pair of array elements.
     */
    InitFunctionCallInfoData(
        locfcinfo,
        &raw mut (*typentry).eq_opr_finfo,
        2,
        collation,
        null_mut(),
        null_mut(),
    );

    /* Loop over source data */
    nelems1 = ArrayGetNItems(AARR_NDIM(array1), AARR_DIMS(array1));
    array_iter_setup(it1, array1, typlen, typbyval, typalign);

    i = 0;
    while i < nelems1 {
        let elt1: Datum;
        /* filled in by array_iter_next */
        let mut isnull1: bool = false;

        /* Get element, checking for NULL */
        elt1 = array_iter_next(it1, &raw mut isnull1, i);

        /*
         * We assume that the comparison operator is strict, so a NULL can't
         * match anything.  XXX this diverges from the "NULL=NULL" behavior of
         * array_eq, should we act like that?
         */
        if isnull1 {
            if matchall {
                result = false;
                break;
            }
            i += 1;
            continue;
        }

        j = 0;
        while j < nelems2 {
            let elt2: Datum = *values2.offset(j as isize);
            let isnull2: bool = if !nulls2.is_null() {
                *nulls2.offset(j as isize)
            } else {
                false
            };
            let oprresult: bool;

            if isnull2 {
                j += 1;
                continue; /* can't match */
            }

            /*
             * Apply the operator to the element pair; treat NULL as false
             */
            (*fcinfo_arg(locfcinfo, 0)).value = elt1;
            (*fcinfo_arg(locfcinfo, 0)).isnull = false;
            (*fcinfo_arg(locfcinfo, 1)).value = elt2;
            (*fcinfo_arg(locfcinfo, 1)).isnull = false;
            (*locfcinfo).isnull = false;
            oprresult = DatumGetBool(FunctionCallInvoke(locfcinfo));
            if !(*locfcinfo).isnull && oprresult {
                break;
            }
            j += 1;
        }

        if j < nelems2 {
            /* found a match for elt1 */
            if !matchall {
                result = true;
                break;
            }
        } else {
            /* no match for elt1 */
            if matchall {
                result = false;
                break;
            }
        }
        i += 1;
    }

    result
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arrayoverlap(fcinfo: FunctionCallInfo) -> Datum {
    let array1: *mut AnyArrayType = PG_GETARG_ANY_ARRAY_P(fcinfo, 0);
    let array2: *mut AnyArrayType = PG_GETARG_ANY_ARRAY_P(fcinfo, 1);
    let collation: Oid = PG_GET_COLLATION(fcinfo);
    let result: bool;

    result = array_contain_compare(
        array1,
        array2,
        collation,
        false,
        &raw mut (*(*fcinfo).flinfo).fn_extra,
    );

    /* Avoid leaking memory when handed toasted input. */
    AARR_FREE_IF_COPY(fcinfo, array1, 0);
    AARR_FREE_IF_COPY(fcinfo, array2, 1);

    BoolGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arraycontains(fcinfo: FunctionCallInfo) -> Datum {
    let array1: *mut AnyArrayType = PG_GETARG_ANY_ARRAY_P(fcinfo, 0);
    let array2: *mut AnyArrayType = PG_GETARG_ANY_ARRAY_P(fcinfo, 1);
    let collation: Oid = PG_GET_COLLATION(fcinfo);
    let result: bool;

    result = array_contain_compare(
        array2,
        array1,
        collation,
        true,
        &raw mut (*(*fcinfo).flinfo).fn_extra,
    );

    /* Avoid leaking memory when handed toasted input. */
    AARR_FREE_IF_COPY(fcinfo, array1, 0);
    AARR_FREE_IF_COPY(fcinfo, array2, 1);

    BoolGetDatum(result)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn arraycontained(fcinfo: FunctionCallInfo) -> Datum {
    let array1: *mut AnyArrayType = PG_GETARG_ANY_ARRAY_P(fcinfo, 0);
    let array2: *mut AnyArrayType = PG_GETARG_ANY_ARRAY_P(fcinfo, 1);
    let collation: Oid = PG_GET_COLLATION(fcinfo);
    let result: bool;

    result = array_contain_compare(
        array1,
        array2,
        collation,
        true,
        &raw mut (*(*fcinfo).flinfo).fn_extra,
    );

    /* Avoid leaking memory when handed toasted input. */
    AARR_FREE_IF_COPY(fcinfo, array1, 0);
    AARR_FREE_IF_COPY(fcinfo, array2, 1);

    BoolGetDatum(result)
}

/*-----------------------------------------------------------------------------
 * Array iteration functions
 *		These functions are used to iterate efficiently through arrays
 *-----------------------------------------------------------------------------
 */

/*
 * array_create_iterator --- set up to iterate through an array
 *
 * If slice_ndim is zero, we will iterate element-by-element; the returned
 * datums are of the array's element type.
 *
 * If slice_ndim is 1..ARR_NDIM(arr), we will iterate by slices: the
 * returned datums are of the same array type as 'arr', but of size
 * equal to the rightmost N dimensions of 'arr'.
 *
 * The passed-in array must remain valid for the lifetime of the iterator.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn array_create_iterator(
    arr: *mut ArrayType,
    slice_ndim: c_int,
    mstate: *mut ArrayMetaState,
) -> pg_sys::ArrayIterator {
    pg_func!(array_create_iterator);
    let iterator: *mut ArrayIteratorData = palloc0_object::<ArrayIteratorData>();

    /*
     * Sanity-check inputs --- caller should have got this right already
     */
    Assert!(!arr.is_null());
    if slice_ndim < 0 || slice_ndim > ARR_NDIM(arr) {
        elog!(ERROR, "invalid arguments to array_create_iterator");
    }

    /*
     * Remember basic info about the array and its element type
     */
    (*iterator).arr = arr;
    (*iterator).nullbitmap = ARR_NULLBITMAP(arr);
    (*iterator).nitems = ArrayGetNItems(ARR_NDIM(arr), ARR_DIMS(arr));

    if !mstate.is_null() {
        Assert!((*mstate).element_type == ARR_ELEMTYPE(arr));

        (*iterator).typlen = (*mstate).typlen;
        (*iterator).typbyval = (*mstate).typbyval;
        (*iterator).typalign = (*mstate).typalign;
    } else {
        get_typlenbyvalalign(
            ARR_ELEMTYPE(arr),
            &raw mut (*iterator).typlen,
            &raw mut (*iterator).typbyval,
            &raw mut (*iterator).typalign,
        );
    }
    (*iterator).typalignby = typalign_to_alignby((*iterator).typalign);

    /*
     * Remember the slicing parameters.
     */
    (*iterator).slice_ndim = slice_ndim;

    if slice_ndim > 0 {
        /*
         * Get pointers into the array's dims and lbound arrays to represent
         * the dims/lbound arrays of a slice.  These are the same as the
         * rightmost N dimensions of the array.
         */
        /* (int * + int) - int, from left to right */
        (*iterator).slice_dims = ARR_DIMS(arr)
            .offset(ARR_NDIM(arr) as isize)
            .offset(-(slice_ndim as isize));
        (*iterator).slice_lbound = ARR_LBOUND(arr)
            .offset(ARR_NDIM(arr) as isize)
            .offset(-(slice_ndim as isize));

        /*
         * Compute number of elements in a slice.
         */
        (*iterator).slice_len = ArrayGetNItems(slice_ndim, (*iterator).slice_dims);

        /*
         * Create workspace for building sub-arrays.
         */
        /* int * size_t is computed in size_t */
        (*iterator).slice_values =
            palloc(((*iterator).slice_len as Size).wrapping_mul(size_of::<Datum>())) as *mut Datum;
        (*iterator).slice_nulls =
            palloc(((*iterator).slice_len as Size).wrapping_mul(size_of::<bool>())) as *mut bool;
    }

    /*
     * Initialize our data pointer and linear element number.  These will
     * advance through the array during array_iterate().
     */
    (*iterator).data_ptr = ARR_DATA_PTR(arr);
    (*iterator).current_item = 0;

    iterator as pg_sys::ArrayIterator
}

/*
 * Iterate through the array referenced by 'iterator'.
 *
 * As long as there is another element (or slice), return it into
 * *value / *isnull, and return true.  Return false when no more data.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn array_iterate(
    iterator: pg_sys::ArrayIterator,
    value: *mut Datum,
    isnull: *mut bool,
) -> bool {
    let iterator: *mut ArrayIteratorData = iterator as *mut ArrayIteratorData;

    /* Done if we have reached the end of the array */
    if (*iterator).current_item >= (*iterator).nitems {
        return false;
    }

    if (*iterator).slice_ndim == 0 {
        /*
         * Scalar case: return one element.
         */
        /* current_item++: below nitems, tested above */
        let current_item: c_int = (*iterator).current_item;
        (*iterator).current_item += 1;
        if array_get_isnull((*iterator).nullbitmap, current_item) {
            *isnull = true;
            *value = 0 as Datum;
        } else {
            /* non-NULL, so fetch the individual Datum to return */
            let mut p: *mut c_char = (*iterator).data_ptr;

            *isnull = false;
            /* the int16 typlen is converted to int */
            *value = fetch_att(p, (*iterator).typbyval, (*iterator).typlen as c_int);

            /* Move our data pointer forward to the next element */
            p = p.with_addr(att_addlength_pointer(
                p.addr(),
                (*iterator).typlen as c_int,
                p,
            ));
            p = p.with_addr(att_nominal_alignby(
                p.addr(),
                (*iterator).typalignby as usize,
            ));
            (*iterator).data_ptr = p;
        }
    } else {
        /*
         * Slice case: build and return an array of the requested size.
         */
        let result: *mut ArrayType;
        let values: *mut Datum = (*iterator).slice_values;
        let nulls: *mut bool = (*iterator).slice_nulls;
        let mut p: *mut c_char = (*iterator).data_ptr;
        let mut i: c_int;

        i = 0;
        while i < (*iterator).slice_len {
            /*
             * current_item++: nitems is a multiple of slice_len, so this
             * stays at or below nitems
             */
            let current_item: c_int = (*iterator).current_item;
            (*iterator).current_item += 1;
            if array_get_isnull((*iterator).nullbitmap, current_item) {
                *nulls.offset(i as isize) = true;
                *values.offset(i as isize) = 0 as Datum;
            } else {
                *nulls.offset(i as isize) = false;
                /* the int16 typlen is converted to int */
                *values.offset(i as isize) =
                    fetch_att(p, (*iterator).typbyval, (*iterator).typlen as c_int);

                /* Move our data pointer forward to the next element */
                p = p.with_addr(att_addlength_pointer(
                    p.addr(),
                    (*iterator).typlen as c_int,
                    p,
                ));
                p = p.with_addr(att_nominal_alignby(
                    p.addr(),
                    (*iterator).typalignby as usize,
                ));
            }
            i += 1;
        }

        (*iterator).data_ptr = p;

        /* the int16 typlen is converted to int */
        result = construct_md_array(
            values,
            nulls,
            (*iterator).slice_ndim,
            (*iterator).slice_dims,
            (*iterator).slice_lbound,
            ARR_ELEMTYPE((*iterator).arr),
            (*iterator).typlen as c_int,
            (*iterator).typbyval,
            (*iterator).typalign,
        );

        *isnull = false;
        *value = PointerGetDatum(result);
    }

    true
}

/*
 * Release an ArrayIterator data structure
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn array_free_iterator(iterator: pg_sys::ArrayIterator) {
    let iterator: *mut ArrayIteratorData = iterator as *mut ArrayIteratorData;

    if (*iterator).slice_ndim > 0 {
        pfree((*iterator).slice_values as *mut c_void);
        pfree((*iterator).slice_nulls as *mut c_void);
    }
    pfree(iterator as *mut c_void);
}

/***************************************************************************/
/******************|		  Support  Routines			  |*****************/
/***************************************************************************/

/*
 * Check whether a specific array element is NULL
 *
 * nullbitmap: pointer to array's null bitmap (NULL if none)
 * offset: 0-based linear element number of array element
 */
unsafe fn array_get_isnull(nullbitmap: *const uint8, offset: c_int) -> bool {
    if nullbitmap.is_null() {
        return false; /* assume not null */
    }
    /* the uint8 is promoted to int for the & */
    if (*nullbitmap.offset((offset / 8) as isize) as c_int & (1 << (offset % 8))) != 0 {
        return false; /* not null */
    }
    true
}

/*
 * Set a specific array element's null-bitmap entry
 *
 * nullbitmap: pointer to array's null bitmap (mustn't be NULL)
 * offset: 0-based linear element number of array element
 * isNull: null status to set
 */
unsafe fn array_set_isnull(mut nullbitmap: *mut uint8, offset: c_int, isNull: bool) {
    let bitmask: c_int;

    nullbitmap = nullbitmap.offset((offset / 8) as isize);
    bitmask = 1 << (offset % 8);
    /* computed in int, truncated to the uint8 */
    if isNull {
        *nullbitmap = (*nullbitmap as c_int & !bitmask) as uint8;
    } else {
        *nullbitmap = (*nullbitmap as c_int | bitmask) as uint8;
    }
}

/*
 * Fetch array element at pointer, converted correctly to a Datum
 *
 * Caller must have handled case of NULL element
 */
unsafe fn ArrayCast(value: *mut c_char, byval: bool, len: c_int) -> Datum {
    fetch_att(value, byval, len)
}

/*
 * Copy datum to *dest and return total space used (including align padding)
 *
 * Caller must have handled case of NULL element
 */
unsafe fn ArrayCastAndSet(
    src: Datum,
    typlen: c_int,
    typbyval: bool,
    typalignby: uint8,
    dest: *mut c_char,
) -> c_int {
    let mut inc: c_int;

    if typlen > 0 {
        if typbyval {
            store_att_byval(dest, src, typlen);
        } else {
            /* the positive int typlen is converted to size_t */
            memmove(
                dest as *mut c_void,
                DatumGetPointer(src) as *const c_void,
                typlen as usize,
            );
        }
        /* TYPEALIGN of the int, a uintptr_t, truncated to the int */
        inc = att_nominal_alignby(typlen as usize, typalignby as usize) as c_int;
    } else {
        Assert!(!typbyval);
        /* the size_t is truncated to the int */
        inc = att_addlength_datum(0, typlen, src) as c_int;
        /* the int is converted to size_t */
        memmove(
            dest as *mut c_void,
            DatumGetPointer(src) as *const c_void,
            inc as usize,
        );
        inc = att_nominal_alignby(inc as usize, typalignby as usize) as c_int;
    }

    inc
}

/*
 * Advance ptr over nitems array elements
 *
 * ptr: starting location in array
 * offset: 0-based linear element number of first element (the one at *ptr)
 * nullbitmap: start of array's null bitmap, or NULL if none
 * nitems: number of array elements to advance over (>= 0)
 * typlen, typbyval, typalign: storage parameters of array element datatype
 *
 * It is caller's responsibility to ensure that nitems is within range
 */
#[allow(unused_variables)] /* typbyval is unused, as in the C */
unsafe fn array_seek(
    mut ptr: *mut c_char,
    offset: c_int,
    mut nullbitmap: *mut uint8,
    nitems: c_int,
    typlen: c_int,
    typbyval: bool,
    typalign: c_char,
) -> *mut c_char {
    let typalignby: uint8 = typalign_to_alignby(typalign);
    let mut bitmask: c_int;
    let mut i: c_int;

    /* easy if fixed-size elements and no NULLs */
    if typlen > 0 && nullbitmap.is_null() {
        /* int * Size is computed in Size */
        return ptr.add(
            (nitems as Size)
                .wrapping_mul(att_nominal_alignby(typlen as usize, typalignby as usize)),
        );
    }

    /* seems worth having separate loops for NULL and no-NULLs cases */
    if !nullbitmap.is_null() {
        nullbitmap = nullbitmap.offset((offset / 8) as isize);
        bitmask = 1 << (offset % 8);

        i = 0;
        while i < nitems {
            /* the uint8 is promoted to int for the & */
            if (*nullbitmap as c_int & bitmask) != 0 {
                ptr = ptr.with_addr(att_addlength_pointer(ptr.addr(), typlen, ptr));
                ptr = ptr.with_addr(att_nominal_alignby(ptr.addr(), typalignby as usize));
            }
            bitmask <<= 1;
            if bitmask == 0x100 {
                nullbitmap = nullbitmap.add(1);
                bitmask = 1;
            }
            i += 1;
        }
    } else {
        i = 0;
        while i < nitems {
            ptr = ptr.with_addr(att_addlength_pointer(ptr.addr(), typlen, ptr));
            ptr = ptr.with_addr(att_nominal_alignby(ptr.addr(), typalignby as usize));
            i += 1;
        }
    }
    ptr
}

/*
 * Compute total size of the nitems array elements starting at *ptr
 *
 * Parameters same as for array_seek
 */
unsafe fn array_nelems_size(
    ptr: *mut c_char,
    offset: c_int,
    nullbitmap: *mut uint8,
    nitems: c_int,
    typlen: c_int,
    typbyval: bool,
    typalign: c_char,
) -> c_int {
    /* the ptrdiff_t is truncated to the int */
    array_seek(ptr, offset, nullbitmap, nitems, typlen, typbyval, typalign).offset_from(ptr)
        as c_int
}

/*
 * Copy nitems array elements from srcptr to destptr
 *
 * destptr: starting destination location (must be enough room!)
 * nitems: number of array elements to copy (>= 0)
 * srcptr: starting location in source array
 * offset: 0-based linear element number of first element (the one at *srcptr)
 * nullbitmap: start of source array's null bitmap, or NULL if none
 * typlen, typbyval, typalign: storage parameters of array element datatype
 *
 * Returns number of bytes copied
 *
 * NB: this does not take care of setting up the destination's null bitmap!
 */
#[allow(clippy::too_many_arguments)]
unsafe fn array_copy(
    destptr: *mut c_char,
    nitems: c_int,
    srcptr: *mut c_char,
    offset: c_int,
    nullbitmap: *mut uint8,
    typlen: c_int,
    typbyval: bool,
    typalign: c_char,
) -> c_int {
    let numbytes: c_int;

    numbytes = array_nelems_size(
        srcptr, offset, nullbitmap, nitems, typlen, typbyval, typalign,
    );
    /* the int is converted to size_t */
    memcpy(
        destptr as *mut c_void,
        srcptr as *const c_void,
        numbytes as usize,
    );
    numbytes
}

/*
 * Copy nitems null-bitmap bits from source to destination
 *
 * destbitmap: start of destination array's null bitmap (mustn't be NULL)
 * destoffset: 0-based linear element number of first dest element
 * srcbitmap: start of source array's null bitmap, or NULL if none
 * srcoffset: 0-based linear element number of first source element
 * nitems: number of bits to copy (>= 0)
 *
 * If srcbitmap is NULL then we assume the source is all-non-NULL and
 * fill 1's into the destination bitmap.  Note that only the specified
 * bits in the destination map are changed, not any before or after.
 *
 * Note: this could certainly be optimized using standard bitblt methods.
 * However, it's not clear that the typical Postgres array has enough elements
 * to make it worth worrying too much.  For the moment, KISS.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn array_bitmap_copy(
    mut destbitmap: *mut uint8,
    destoffset: c_int,
    mut srcbitmap: *const uint8,
    srcoffset: c_int,
    mut nitems: c_int,
) {
    let mut destbitmask: c_int;
    let mut destbitval: c_int;
    let mut srcbitmask: c_int;
    let mut srcbitval: c_int;

    Assert!(!destbitmap.is_null());
    if nitems <= 0 {
        return; /* don't risk fetch off end of memory */
    }
    destbitmap = destbitmap.offset((destoffset / 8) as isize);
    destbitmask = 1 << (destoffset % 8);
    /* the uint8 is converted to int */
    destbitval = *destbitmap as c_int;
    if !srcbitmap.is_null() {
        srcbitmap = srcbitmap.offset((srcoffset / 8) as isize);
        srcbitmask = 1 << (srcoffset % 8);
        srcbitval = *srcbitmap as c_int;
        /*
         * while (nitems-- > 0): the decrement comes first, so the body sees
         * nitems already decremented; nitems is not read after the loop.
         */
        while nitems > 0 {
            nitems -= 1;
            if (srcbitval & srcbitmask) != 0 {
                destbitval |= destbitmask;
            } else {
                destbitval &= !destbitmask;
            }
            destbitmask <<= 1;
            if destbitmask == 0x100 {
                /* the int is truncated to the uint8 */
                *destbitmap = destbitval as uint8;
                destbitmap = destbitmap.add(1);
                destbitmask = 1;
                if nitems > 0 {
                    destbitval = *destbitmap as c_int;
                }
            }
            srcbitmask <<= 1;
            if srcbitmask == 0x100 {
                srcbitmap = srcbitmap.add(1);
                srcbitmask = 1;
                if nitems > 0 {
                    srcbitval = *srcbitmap as c_int;
                }
            }
        }
        if destbitmask != 1 {
            *destbitmap = destbitval as uint8;
        }
    } else {
        /* while (nitems-- > 0), as above */
        while nitems > 0 {
            nitems -= 1;
            destbitval |= destbitmask;
            destbitmask <<= 1;
            if destbitmask == 0x100 {
                *destbitmap = destbitval as uint8;
                destbitmap = destbitmap.add(1);
                destbitmask = 1;
                if nitems > 0 {
                    destbitval = *destbitmap as c_int;
                }
            }
        }
        if destbitmask != 1 {
            *destbitmap = destbitval as uint8;
        }
    }
}

/*
 * Compute space needed for a slice of an array
 *
 * We assume the caller has verified that the slice coordinates are valid.
 *
 * The local arrays are indexed by values below the caller's ndim, which the
 * function does not check against MAXDIM; they are read and written through
 * pointers, as the C indexes them.
 */
#[allow(clippy::too_many_arguments)]
unsafe fn array_slice_size(
    arraydataptr: *mut c_char,
    arraynullsptr: *mut uint8,
    ndim: c_int,
    dim: *mut c_int,
    lb: *mut c_int,
    st: *mut c_int,
    endp: *mut c_int,
    typlen: c_int,
    typbyval: bool,
    typalign: c_char,
) -> c_int {
    let mut src_offset: c_int;
    let mut span: [c_int; MAXDIM as usize] = [0; MAXDIM as usize];
    let mut prod: [c_int; MAXDIM as usize] = [0; MAXDIM as usize];
    let mut dist: [c_int; MAXDIM as usize] = [0; MAXDIM as usize];
    let mut indx: [c_int; MAXDIM as usize] = [0; MAXDIM as usize];
    let mut ptr: *mut c_char;
    let mut i: c_int;
    let mut j: c_int;
    let mut inc: c_int;
    let mut count: c_int = 0;
    let typalignby: uint8 = typalign_to_alignby(typalign);

    mda_get_range(ndim, span.as_mut_ptr(), st, endp);

    /* Pretty easy for fixed element length without nulls ... */
    if typlen > 0 && arraynullsptr.is_null() {
        /* int * uintptr_t is computed in uintptr_t, truncated to the int */
        return (ArrayGetNItems(ndim, span.as_ptr()) as usize)
            .wrapping_mul(att_nominal_alignby(typlen as usize, typalignby as usize))
            as c_int;
    }

    /* Else gotta do it the hard way */
    src_offset = ArrayGetOffset(ndim, dim, lb, st);
    ptr = array_seek(
        arraydataptr,
        0,
        arraynullsptr,
        src_offset,
        typlen,
        typbyval,
        typalign,
    );
    mda_get_prod(ndim, dim, prod.as_mut_ptr());
    mda_get_offset_values(ndim, dist.as_mut_ptr(), prod.as_ptr(), span.as_ptr());
    i = 0;
    while i < ndim {
        *indx.as_mut_ptr().offset(i as isize) = 0;
        i += 1;
    }
    j = ndim - 1;
    loop {
        if *dist.as_ptr().offset(j as isize) != 0 {
            ptr = array_seek(
                ptr,
                src_offset,
                arraynullsptr,
                *dist.as_ptr().offset(j as isize),
                typlen,
                typbyval,
                typalign,
            );
            src_offset = src_offset.wrapping_add(*dist.as_ptr().offset(j as isize));
        }
        if !array_get_isnull(arraynullsptr, src_offset) {
            /* the size_t is truncated to the int */
            inc = att_addlength_pointer(0, typlen, ptr) as c_int;
            inc = att_nominal_alignby(inc as usize, typalignby as usize) as c_int;
            ptr = ptr.offset(inc as isize);
            count = count.wrapping_add(inc);
        }
        src_offset = src_offset.wrapping_add(1);
        j = mda_next_tuple(ndim, indx.as_mut_ptr(), span.as_ptr());
        if j == -1 {
            break;
        }
    }
    count
}

/*
 * Extract a slice of an array into consecutive elements in the destination
 * array.
 *
 * We assume the caller has verified that the slice coordinates are valid,
 * allocated enough storage for the result, and initialized the header
 * of the new array.
 *
 * The local arrays are indexed as in array_slice_size.
 */
#[allow(clippy::too_many_arguments)]
unsafe fn array_extract_slice(
    newarray: *mut ArrayType,
    ndim: c_int,
    dim: *mut c_int,
    lb: *mut c_int,
    arraydataptr: *mut c_char,
    arraynullsptr: *mut uint8,
    st: *mut c_int,
    endp: *mut c_int,
    typlen: c_int,
    typbyval: bool,
    typalign: c_char,
) {
    let mut destdataptr: *mut c_char = ARR_DATA_PTR(newarray);
    let destnullsptr: *mut uint8 = ARR_NULLBITMAP(newarray);
    let mut srcdataptr: *mut c_char;
    let mut src_offset: c_int;
    let mut dest_offset: c_int;
    let mut prod: [c_int; MAXDIM as usize] = [0; MAXDIM as usize];
    let mut span: [c_int; MAXDIM as usize] = [0; MAXDIM as usize];
    let mut dist: [c_int; MAXDIM as usize] = [0; MAXDIM as usize];
    let mut indx: [c_int; MAXDIM as usize] = [0; MAXDIM as usize];
    let mut i: c_int;
    let mut j: c_int;
    let mut inc: c_int;

    src_offset = ArrayGetOffset(ndim, dim, lb, st);
    srcdataptr = array_seek(
        arraydataptr,
        0,
        arraynullsptr,
        src_offset,
        typlen,
        typbyval,
        typalign,
    );
    mda_get_prod(ndim, dim, prod.as_mut_ptr());
    mda_get_range(ndim, span.as_mut_ptr(), st, endp);
    mda_get_offset_values(ndim, dist.as_mut_ptr(), prod.as_ptr(), span.as_ptr());
    i = 0;
    while i < ndim {
        *indx.as_mut_ptr().offset(i as isize) = 0;
        i += 1;
    }
    dest_offset = 0;
    j = ndim - 1;
    loop {
        if *dist.as_ptr().offset(j as isize) != 0 {
            /* skip unwanted elements */
            srcdataptr = array_seek(
                srcdataptr,
                src_offset,
                arraynullsptr,
                *dist.as_ptr().offset(j as isize),
                typlen,
                typbyval,
                typalign,
            );
            src_offset = src_offset.wrapping_add(*dist.as_ptr().offset(j as isize));
        }
        inc = array_copy(
            destdataptr,
            1,
            srcdataptr,
            src_offset,
            arraynullsptr,
            typlen,
            typbyval,
            typalign,
        );
        if !destnullsptr.is_null() {
            array_bitmap_copy(destnullsptr, dest_offset, arraynullsptr, src_offset, 1);
        }
        destdataptr = destdataptr.offset(inc as isize);
        srcdataptr = srcdataptr.offset(inc as isize);
        src_offset = src_offset.wrapping_add(1);
        dest_offset = dest_offset.wrapping_add(1);
        j = mda_next_tuple(ndim, indx.as_mut_ptr(), span.as_ptr());
        if j == -1 {
            break;
        }
    }
}

/*
 * Insert a slice into an array.
 *
 * ndim/dim[]/lb[] are dimensions of the original array.  A new array with
 * those same dimensions is to be constructed.  destArray must already
 * have been allocated and its header initialized.
 *
 * st[]/endp[] identify the slice to be replaced.  Elements within the slice
 * volume are taken from consecutive elements of the srcArray; elements
 * outside it are copied from origArray.
 *
 * We assume the caller has verified that the slice coordinates are valid.
 *
 * The local arrays are indexed as in array_slice_size.
 */
#[allow(clippy::too_many_arguments)]
unsafe fn array_insert_slice(
    destArray: *mut ArrayType,
    origArray: *mut ArrayType,
    srcArray: *mut ArrayType,
    ndim: c_int,
    dim: *mut c_int,
    lb: *mut c_int,
    st: *mut c_int,
    endp: *mut c_int,
    typlen: c_int,
    typbyval: bool,
    typalign: c_char,
) {
    let mut destPtr: *mut c_char = ARR_DATA_PTR(destArray);
    let mut origPtr: *mut c_char = ARR_DATA_PTR(origArray);
    let mut srcPtr: *mut c_char = ARR_DATA_PTR(srcArray);
    let destBitmap: *mut uint8 = ARR_NULLBITMAP(destArray);
    let origBitmap: *mut uint8 = ARR_NULLBITMAP(origArray);
    let srcBitmap: *mut uint8 = ARR_NULLBITMAP(srcArray);
    let orignitems: c_int = ArrayGetNItems(ARR_NDIM(origArray), ARR_DIMS(origArray));
    let mut dest_offset: c_int;
    let mut orig_offset: c_int;
    let mut src_offset: c_int;
    let mut prod: [c_int; MAXDIM as usize] = [0; MAXDIM as usize];
    let mut span: [c_int; MAXDIM as usize] = [0; MAXDIM as usize];
    let mut dist: [c_int; MAXDIM as usize] = [0; MAXDIM as usize];
    let mut indx: [c_int; MAXDIM as usize] = [0; MAXDIM as usize];
    let mut i: c_int;
    let mut j: c_int;
    let mut inc: c_int;

    dest_offset = ArrayGetOffset(ndim, dim, lb, st);
    /* copy items before the slice start */
    inc = array_copy(
        destPtr,
        dest_offset,
        origPtr,
        0,
        origBitmap,
        typlen,
        typbyval,
        typalign,
    );
    destPtr = destPtr.offset(inc as isize);
    origPtr = origPtr.offset(inc as isize);
    if !destBitmap.is_null() {
        array_bitmap_copy(destBitmap, 0, origBitmap, 0, dest_offset);
    }
    orig_offset = dest_offset;
    mda_get_prod(ndim, dim, prod.as_mut_ptr());
    mda_get_range(ndim, span.as_mut_ptr(), st, endp);
    mda_get_offset_values(ndim, dist.as_mut_ptr(), prod.as_ptr(), span.as_ptr());
    i = 0;
    while i < ndim {
        *indx.as_mut_ptr().offset(i as isize) = 0;
        i += 1;
    }
    src_offset = 0;
    j = ndim - 1;
    loop {
        /* Copy/advance over elements between here and next part of slice */
        if *dist.as_ptr().offset(j as isize) != 0 {
            inc = array_copy(
                destPtr,
                *dist.as_ptr().offset(j as isize),
                origPtr,
                orig_offset,
                origBitmap,
                typlen,
                typbyval,
                typalign,
            );
            destPtr = destPtr.offset(inc as isize);
            origPtr = origPtr.offset(inc as isize);
            if !destBitmap.is_null() {
                array_bitmap_copy(
                    destBitmap,
                    dest_offset,
                    origBitmap,
                    orig_offset,
                    *dist.as_ptr().offset(j as isize),
                );
            }
            dest_offset = dest_offset.wrapping_add(*dist.as_ptr().offset(j as isize));
            orig_offset = orig_offset.wrapping_add(*dist.as_ptr().offset(j as isize));
        }
        /* Copy new element at this slice position */
        inc = array_copy(
            destPtr, 1, srcPtr, src_offset, srcBitmap, typlen, typbyval, typalign,
        );
        if !destBitmap.is_null() {
            array_bitmap_copy(destBitmap, dest_offset, srcBitmap, src_offset, 1);
        }
        destPtr = destPtr.offset(inc as isize);
        srcPtr = srcPtr.offset(inc as isize);
        dest_offset = dest_offset.wrapping_add(1);
        src_offset = src_offset.wrapping_add(1);
        /* Advance over old element at this slice position */
        origPtr = array_seek(
            origPtr,
            orig_offset,
            origBitmap,
            1,
            typlen,
            typbyval,
            typalign,
        );
        orig_offset = orig_offset.wrapping_add(1);
        j = mda_next_tuple(ndim, indx.as_mut_ptr(), span.as_ptr());
        if j == -1 {
            break;
        }
    }

    /* don't miss any data at the end */
    array_copy(
        destPtr,
        orignitems.wrapping_sub(orig_offset),
        origPtr,
        orig_offset,
        origBitmap,
        typlen,
        typbyval,
        typalign,
    );
    if !destBitmap.is_null() {
        array_bitmap_copy(
            destBitmap,
            dest_offset,
            origBitmap,
            orig_offset,
            orignitems.wrapping_sub(orig_offset),
        );
    }
}

/*
 * initArrayResult - initialize an empty ArrayBuildState
 *
 *	element_type is the array element type (must be a valid array element type)
 *	rcontext is where to keep working state
 *	subcontext is a flag determining whether to use a separate memory context
 *
 * Note: there are two common schemes for using accumArrayResult().
 * In the older scheme, you start with a NULL ArrayBuildState pointer, and
 * call accumArrayResult once per element.  In this scheme you end up with
 * a NULL pointer if there were no elements, which you need to special-case.
 * In the newer scheme, call initArrayResult and then call accumArrayResult
 * once per element.  In this scheme you always end with a non-NULL pointer
 * that you can pass to makeArrayResult; you get an empty array if there
 * were no elements.  This is preferred if an empty array is what you want.
 *
 * It's possible to choose whether to create a separate memory context for the
 * array build state, or whether to allocate it directly within rcontext.
 *
 * When there are many concurrent small states (e.g. array_agg() using hash
 * aggregation of many small groups), using a separate memory context for each
 * one may result in severe memory bloat. In such cases, use the same memory
 * context to initialize all such array build states, and pass
 * subcontext=false.
 *
 * In cases when the array build states have different lifetimes, using a
 * single memory context is impractical. Instead, pass subcontext=true so that
 * the array build states can be freed individually.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn initArrayResult(
    element_type: Oid,
    rcontext: MemoryContext,
    subcontext: bool,
) -> *mut ArrayBuildState {
    /*
     * When using a subcontext, we can afford to start with a somewhat larger
     * initial array size.  Without subcontexts, we'd better hope that most of
     * the states stay small ...
     */
    initArrayResultWithSize(
        element_type,
        rcontext,
        subcontext,
        if subcontext { 64 } else { 8 },
    )
}

/*
 * initArrayResultWithSize
 *		As initArrayResult, but allow the initial size of the allocated arrays
 *		to be specified.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn initArrayResultWithSize(
    element_type: Oid,
    rcontext: MemoryContext,
    subcontext: bool,
    initsize: c_int,
) -> *mut ArrayBuildState {
    let astate: *mut ArrayBuildState;
    let mut arr_context: MemoryContext = rcontext;

    /* Make a temporary context to hold all the junk */
    if subcontext {
        arr_context = AllocSetContextCreate(
            rcontext,
            c"accumArrayResult",
            /* ALLOCSET_DEFAULT_SIZES */
            ALLOCSET_DEFAULT_MINSIZE as Size,
            ALLOCSET_DEFAULT_INITSIZE as Size,
            ALLOCSET_DEFAULT_MAXSIZE as Size,
        );
    }

    astate = MemoryContextAlloc(arr_context, size_of::<ArrayBuildState>()) as *mut ArrayBuildState;
    (*astate).mcontext = arr_context;
    (*astate).private_cxt = subcontext;
    (*astate).alen = initsize;
    /* int * size_t is computed in size_t */
    (*astate).dvalues = MemoryContextAlloc(
        arr_context,
        ((*astate).alen as Size).wrapping_mul(size_of::<Datum>()),
    ) as *mut Datum;
    (*astate).dnulls = MemoryContextAlloc(
        arr_context,
        ((*astate).alen as Size).wrapping_mul(size_of::<bool>()),
    ) as *mut bool;
    (*astate).nelems = 0;
    (*astate).element_type = element_type;
    get_typlenbyvalalign(
        element_type,
        &raw mut (*astate).typlen,
        &raw mut (*astate).typbyval,
        &raw mut (*astate).typalign,
    );

    astate
}

/*
 * accumArrayResult - accumulate one (more) Datum for an array result
 *
 *	astate is working state (can be NULL on first call)
 *	dvalue/disnull represent the new Datum to append to the array
 *	element_type is the Datum's type (must be a valid array element type)
 *	rcontext is where to keep working state
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn accumArrayResult(
    mut astate: *mut ArrayBuildState,
    mut dvalue: Datum,
    disnull: bool,
    element_type: Oid,
    rcontext: MemoryContext,
) -> *mut ArrayBuildState {
    pg_func!(accumArrayResult);
    let oldcontext: MemoryContext;

    if astate.is_null() {
        /* First time through --- initialize */
        astate = initArrayResult(element_type, rcontext, true);
    } else {
        Assert!((*astate).element_type == element_type);
    }

    oldcontext = MemoryContextSwitchTo((*astate).mcontext);

    /* enlarge dvalues[]/dnulls[] if needed */
    if (*astate).nelems >= (*astate).alen {
        (*astate).alen = (*astate).alen.wrapping_mul(2);
        /* give an array-related error if we go past MaxAllocSize */
        /* int * size_t is computed in size_t */
        if !AllocSizeIsValid(((*astate).alen as Size).wrapping_mul(size_of::<Datum>())) {
            ereport!(
                ERROR,
                errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
                errmsg!("array size exceeds the maximum allowed (%zu)", MaxAllocSize)
            );
        }
        (*astate).dvalues = repalloc(
            (*astate).dvalues as *mut c_void,
            ((*astate).alen as Size).wrapping_mul(size_of::<Datum>()),
        ) as *mut Datum;
        (*astate).dnulls = repalloc(
            (*astate).dnulls as *mut c_void,
            ((*astate).alen as Size).wrapping_mul(size_of::<bool>()),
        ) as *mut bool;
    }

    /*
     * Ensure pass-by-ref stuff is copied into mcontext; and detoast it too if
     * it's varlena.  (You might think that detoasting is not needed here
     * because construct_md_array can detoast the array elements later.
     * However, we must not let construct_md_array modify the ArrayBuildState
     * because that would mean array_agg_finalfn damages its input, which is
     * verboten.  Also, this way frequently saves one copying step.)
     */
    if !disnull && !(*astate).typbyval {
        if (*astate).typlen == -1 {
            dvalue = PointerGetDatum(PG_DETOAST_DATUM_COPY(dvalue));
        } else {
            /* the int16 typlen is converted to int */
            dvalue = datumCopy(dvalue, (*astate).typbyval, (*astate).typlen as c_int);
        }
    }

    /* nelems < alen: tested above */
    *(*astate).dvalues.offset((*astate).nelems as isize) = dvalue;
    *(*astate).dnulls.offset((*astate).nelems as isize) = disnull;
    (*astate).nelems += 1;

    MemoryContextSwitchTo(oldcontext);

    astate
}

/*
 * makeArrayResult - produce 1-D final result of accumArrayResult
 *
 * Note: only releases astate if it was initialized within a separate memory
 * context (i.e. using subcontext=true when calling initArrayResult).
 *
 *	astate is working state (must not be NULL)
 *	rcontext is where to construct result
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn makeArrayResult(
    astate: *mut ArrayBuildState,
    rcontext: MemoryContext,
) -> Datum {
    let ndims: c_int;
    let mut dims: [c_int; 1] = [0; 1];
    let mut lbs: [c_int; 1] = [0; 1];

    /* If no elements were presented, we want to create an empty array */
    ndims = if (*astate).nelems > 0 { 1 } else { 0 };
    dims[0] = (*astate).nelems;
    lbs[0] = 1;

    makeMdArrayResult(
        astate,
        ndims,
        dims.as_mut_ptr(),
        lbs.as_mut_ptr(),
        rcontext,
        (*astate).private_cxt,
    )
}

/*
 * makeMdArrayResult - produce multi-D final result of accumArrayResult
 *
 * beware: no check that specified dimensions match the number of values
 * accumulated.
 *
 * Note: if the astate was not initialized within a separate memory context
 * (that is, initArrayResult was called with subcontext=false), then using
 * release=true is illegal. Instead, release astate along with the rest of its
 * context when appropriate.
 *
 *	astate is working state (must not be NULL)
 *	rcontext is where to construct result
 *	release is true if okay to release working state
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn makeMdArrayResult(
    astate: *mut ArrayBuildState,
    ndims: c_int,
    dims: *mut c_int,
    lbs: *mut c_int,
    rcontext: MemoryContext,
    release: bool,
) -> Datum {
    let result: *mut ArrayType;
    let oldcontext: MemoryContext;

    /* Build the final array result in rcontext */
    oldcontext = MemoryContextSwitchTo(rcontext);

    /* the int16 typlen is converted to int */
    result = construct_md_array(
        (*astate).dvalues,
        (*astate).dnulls,
        ndims,
        dims,
        lbs,
        (*astate).element_type,
        (*astate).typlen as c_int,
        (*astate).typbyval,
        (*astate).typalign,
    );

    MemoryContextSwitchTo(oldcontext);

    /* Clean up all the junk */
    if release {
        Assert!((*astate).private_cxt);
        MemoryContextDelete((*astate).mcontext);
    }

    PointerGetDatum(result)
}

/*
 * The following three functions provide essentially the same API as
 * initArrayResult/accumArrayResult/makeArrayResult, but instead of accepting
 * inputs that are array elements, they accept inputs that are arrays and
 * produce an output array having N+1 dimensions.  The inputs must all have
 * identical dimensionality as well as element type.
 */

/*
 * initArrayResultArr - initialize an empty ArrayBuildStateArr
 *
 *	array_type is the array type (must be a valid varlena array type)
 *	element_type is the type of the array's elements (lookup if InvalidOid)
 *	rcontext is where to keep working state
 *	subcontext is a flag determining whether to use a separate memory context
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn initArrayResultArr(
    array_type: Oid,
    mut element_type: Oid,
    rcontext: MemoryContext,
    subcontext: bool,
) -> *mut ArrayBuildStateArr {
    pg_func!(initArrayResultArr);
    let astate: *mut ArrayBuildStateArr;
    let mut arr_context: MemoryContext = rcontext; /* by default use the parent ctx */

    /* Lookup element type, unless element_type already provided */
    if !OidIsValid(element_type) {
        element_type = get_element_type(array_type);

        if !OidIsValid(element_type) {
            ereport!(
                ERROR,
                errcode(ERRCODE_DATATYPE_MISMATCH),
                errmsg!(
                    "data type %s is not an array type",
                    format_type_be(array_type)
                )
            );
        }
    }

    /* Make a temporary context to hold all the junk */
    if subcontext {
        arr_context = AllocSetContextCreate(
            rcontext,
            c"accumArrayResultArr",
            /* ALLOCSET_DEFAULT_SIZES */
            ALLOCSET_DEFAULT_MINSIZE as Size,
            ALLOCSET_DEFAULT_INITSIZE as Size,
            ALLOCSET_DEFAULT_MAXSIZE as Size,
        );
    }

    /* Note we initialize all fields to zero */
    astate = MemoryContextAllocZero(arr_context, size_of::<ArrayBuildStateArr>())
        as *mut ArrayBuildStateArr;
    (*astate).mcontext = arr_context;
    (*astate).private_cxt = subcontext;

    /* Save relevant datatype information */
    (*astate).array_type = array_type;
    (*astate).element_type = element_type;

    astate
}

/*
 * accumArrayResultArr - accumulate one (more) sub-array for an array result
 *
 *	astate is working state (can be NULL on first call)
 *	dvalue/disnull represent the new sub-array to append to the array
 *	array_type is the array type (must be a valid varlena array type)
 *	rcontext is where to keep working state
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn accumArrayResultArr(
    mut astate: *mut ArrayBuildStateArr,
    dvalue: Datum,
    disnull: bool,
    array_type: Oid,
    rcontext: MemoryContext,
) -> *mut ArrayBuildStateArr {
    pg_func!(accumArrayResultArr);
    let arg: *mut ArrayType;
    let oldcontext: MemoryContext;
    let dims: *mut c_int;
    let lbs: *mut c_int;
    let ndims: c_int;
    let nitems: c_int;
    let ndatabytes: c_int;
    let data: *mut c_char;
    let mut i: c_int;
    let newnitems: c_int;

    /*
     * We disallow accumulating null subarrays.  Another plausible definition
     * is to ignore them, but callers that want that can just skip calling
     * this function.
     */
    if disnull {
        ereport!(
            ERROR,
            errcode(ERRCODE_NULL_VALUE_NOT_ALLOWED),
            errmsg!("cannot accumulate null arrays")
        );
    }

    /* Detoast input array in caller's context */
    arg = DatumGetArrayTypeP(dvalue);

    if astate.is_null() {
        astate = initArrayResultArr(array_type, InvalidOid, rcontext, true);
    } else {
        Assert!((*astate).array_type == array_type);
    }

    oldcontext = MemoryContextSwitchTo((*astate).mcontext);

    /* Collect this input's dimensions */
    ndims = ARR_NDIM(arg);
    dims = ARR_DIMS(arg);
    lbs = ARR_LBOUND(arg);
    data = ARR_DATA_PTR(arg);
    nitems = ArrayGetNItems(ndims, dims);
    /* size_t - uintptr_t, truncated to the int */
    ndatabytes = ARR_SIZE(arg).wrapping_sub(ARR_DATA_OFFSET(arg)) as c_int;

    /* Check that the array doesn't grow too large */
    newnitems = (*astate).nitems.wrapping_add(nitems);
    /* the int is converted to size_t for the comparison */
    if newnitems as Size > MaxArraySize {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
            errmsg!("array size exceeds the maximum allowed (%zu)", MaxArraySize)
        );
    }

    if (*astate).ndims == 0 {
        /* First input; check/save the dimensionality info */

        /* Should we allow empty inputs and just produce an empty output? */
        if ndims == 0 {
            ereport!(
                ERROR,
                errcode(ERRCODE_ARRAY_SUBSCRIPT_ERROR),
                errmsg!("cannot accumulate empty arrays")
            );
        }
        if ndims.wrapping_add(1) > MAXDIM {
            ereport!(
                ERROR,
                errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
                errmsg!(
                    "number of array dimensions (%d) exceeds the maximum allowed (%d)",
                    ndims.wrapping_add(1),
                    MAXDIM
                )
            );
        }

        /*
         * The output array will have n+1 dimensions, with the ones after the
         * first matching the input's dimensions.
         */
        (*astate).ndims = ndims + 1;
        (*astate).dims[0] = 0;
        /* the int ndims is converted to size_t for the multiplication */
        memcpy(
            (&raw mut (*astate).dims).cast::<c_int>().add(1) as *mut c_void,
            dims as *const c_void,
            (ndims as usize).wrapping_mul(size_of::<c_int>()),
        );
        (*astate).lbs[0] = 1;
        memcpy(
            (&raw mut (*astate).lbs).cast::<c_int>().add(1) as *mut c_void,
            lbs as *const c_void,
            (ndims as usize).wrapping_mul(size_of::<c_int>()),
        );

        /* Allocate at least enough data space for this item */
        /* the int is converted to uint32, and the uint32 result to int */
        (*astate).abytes =
            pg_nextpower2_32(Max(1024, ndatabytes.wrapping_add(1)) as uint32) as c_int;
        (*astate).data = palloc((*astate).abytes as Size) as *mut c_char;
    } else {
        /* Second or later input: must match first input's dimensionality */
        if (*astate).ndims != ndims.wrapping_add(1) {
            ereport!(
                ERROR,
                errcode(ERRCODE_ARRAY_SUBSCRIPT_ERROR),
                errmsg!("cannot accumulate arrays of different dimensionality")
            );
        }
        i = 0;
        while i < ndims {
            /*
             * i + 1 < astate->ndims, which is not checked against MAXDIM
             * here: the state's arrays are read through pointers, as the C
             * indexes them.
             */
            if *(&raw const (*astate).dims)
                .cast::<c_int>()
                .offset((i + 1) as isize)
                != *dims.offset(i as isize)
                || *(&raw const (*astate).lbs)
                    .cast::<c_int>()
                    .offset((i + 1) as isize)
                    != *lbs.offset(i as isize)
            {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_ARRAY_SUBSCRIPT_ERROR),
                    errmsg!("cannot accumulate arrays of different dimensionality")
                );
            }
            i += 1;
        }

        /* Enlarge data space if needed */
        if (*astate).nbytes.wrapping_add(ndatabytes) > (*astate).abytes {
            (*astate).abytes = Max(
                (*astate).abytes.wrapping_mul(2),
                (*astate).nbytes.wrapping_add(ndatabytes),
            );
            (*astate).data =
                repalloc((*astate).data as *mut c_void, (*astate).abytes as Size) as *mut c_char;
        }
    }

    /*
     * Copy the data portion of the sub-array.  Note we assume that the
     * advertised data length of the sub-array is properly aligned.  We do not
     * have to worry about detoasting elements since whatever's in the
     * sub-array should be OK already.
     */
    /* char * + int; the int is converted to size_t for memcpy */
    memcpy(
        (*astate).data.offset((*astate).nbytes as isize) as *mut c_void,
        data as *const c_void,
        ndatabytes as usize,
    );
    (*astate).nbytes = (*astate).nbytes.wrapping_add(ndatabytes);

    /* Deal with null bitmap if needed */
    if !(*astate).nullbitmap.is_null() || ARR_HASNULL(arg) {
        if (*astate).nullbitmap.is_null() {
            /*
             * First input with nulls; we must retrospectively handle any
             * previous inputs by marking all their items non-null.
             */
            /* the int is converted to uint32, and the uint32 result to int */
            (*astate).aitems =
                pg_nextpower2_32(Max(256, newnitems.wrapping_add(1)) as uint32) as c_int;
            /* the int is converted to size_t */
            (*astate).nullbitmap =
                palloc(((*astate).aitems.wrapping_add(7) / 8) as Size) as *mut uint8;
            array_bitmap_copy((*astate).nullbitmap, 0, null_mut(), 0, (*astate).nitems);
        } else if newnitems > (*astate).aitems {
            (*astate).aitems = Max((*astate).aitems.wrapping_mul(2), newnitems);
            (*astate).nullbitmap = repalloc(
                (*astate).nullbitmap as *mut c_void,
                ((*astate).aitems.wrapping_add(7) / 8) as Size,
            ) as *mut uint8;
        }
        array_bitmap_copy(
            (*astate).nullbitmap,
            (*astate).nitems,
            ARR_NULLBITMAP(arg),
            0,
            nitems,
        );
    }

    (*astate).nitems = newnitems;
    (*astate).dims[0] = (*astate).dims[0].wrapping_add(1);

    MemoryContextSwitchTo(oldcontext);

    /* Release detoasted copy if any */
    if arg as Pointer != DatumGetPointer(dvalue) {
        pfree(arg as *mut c_void);
    }

    astate
}

/*
 * makeArrayResultArr - produce N+1-D final result of accumArrayResultArr
 *
 *	astate is working state (must not be NULL)
 *	rcontext is where to construct result
 *	release is true if okay to release working state
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn makeArrayResultArr(
    astate: *mut ArrayBuildStateArr,
    rcontext: MemoryContext,
    release: bool,
) -> Datum {
    let result: *mut ArrayType;
    let oldcontext: MemoryContext;

    /* Build the final array result in rcontext */
    oldcontext = MemoryContextSwitchTo(rcontext);

    if (*astate).ndims == 0 {
        /* No inputs, return empty array */
        result = construct_empty_array((*astate).element_type);
    } else {
        let dataoffset: c_int;
        let mut nbytes: c_int;

        /* Check for overflow of the array dimensions */
        let _ = ArrayGetNItems((*astate).ndims, (&raw const (*astate).dims).cast::<c_int>());
        ArrayCheckBounds(
            (*astate).ndims,
            (&raw const (*astate).dims).cast::<c_int>(),
            (&raw const (*astate).lbs).cast::<c_int>(),
        );

        /* Compute required space */
        nbytes = (*astate).nbytes;
        if !(*astate).nullbitmap.is_null() {
            /* the size_t is truncated to the int */
            dataoffset = ARR_OVERHEAD_WITHNULLS((*astate).ndims, (*astate).nitems) as c_int;
            nbytes = nbytes.wrapping_add(dataoffset);
        } else {
            dataoffset = 0;
            /* int += size_t: computed in size_t, truncated */
            nbytes = (nbytes as Size).wrapping_add(ARR_OVERHEAD_NONULLS((*astate).ndims)) as c_int;
        }

        /* the int is converted to size_t */
        result = palloc0(nbytes as Size) as *mut ArrayType;
        SET_VARSIZE(result, nbytes as Size);
        (*result).ndim = (*astate).ndims;
        (*result).dataoffset = dataoffset;
        (*result).elemtype = (*astate).element_type;

        /* the int ndims is converted to size_t for the multiplication */
        memcpy(
            ARR_DIMS(result) as *mut c_void,
            (&raw const (*astate).dims) as *const c_void,
            ((*astate).ndims as usize).wrapping_mul(size_of::<c_int>()),
        );
        memcpy(
            ARR_LBOUND(result) as *mut c_void,
            (&raw const (*astate).lbs) as *const c_void,
            ((*astate).ndims as usize).wrapping_mul(size_of::<c_int>()),
        );
        memcpy(
            ARR_DATA_PTR(result) as *mut c_void,
            (*astate).data as *const c_void,
            (*astate).nbytes as usize,
        );

        if !(*astate).nullbitmap.is_null() {
            array_bitmap_copy(
                ARR_NULLBITMAP(result),
                0,
                (*astate).nullbitmap,
                0,
                (*astate).nitems,
            );
        }
    }

    MemoryContextSwitchTo(oldcontext);

    /* Clean up all the junk */
    if release {
        Assert!((*astate).private_cxt);
        MemoryContextDelete((*astate).mcontext);
    }

    PointerGetDatum(result)
}

/*
 * The following three functions provide essentially the same API as
 * initArrayResult/accumArrayResult/makeArrayResult, but can accept either
 * scalar or array inputs, invoking the appropriate set of functions above.
 */

/*
 * initArrayResultAny - initialize an empty ArrayBuildStateAny
 *
 *	input_type is the input datatype (either element or array type)
 *	rcontext is where to keep working state
 *	subcontext is a flag determining whether to use a separate memory context
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn initArrayResultAny(
    input_type: Oid,
    rcontext: MemoryContext,
    subcontext: bool,
) -> *mut ArrayBuildStateAny {
    let astate: *mut ArrayBuildStateAny;

    /*
     * int2vector and oidvector will satisfy both get_element_type and
     * get_array_type.  We prefer to treat them as scalars, to be consistent
     * with get_promoted_array_type.  Hence, check get_array_type not
     * get_element_type.
     */
    if !OidIsValid(get_array_type(input_type)) {
        /* Array case */
        let arraystate: *mut ArrayBuildStateArr;

        arraystate = initArrayResultArr(input_type, InvalidOid, rcontext, subcontext);
        astate = MemoryContextAlloc((*arraystate).mcontext, size_of::<ArrayBuildStateAny>())
            as *mut ArrayBuildStateAny;
        (*astate).scalarstate = null_mut();
        (*astate).arraystate = arraystate;
    } else {
        /* Scalar case */
        let scalarstate: *mut ArrayBuildState;

        scalarstate = initArrayResult(input_type, rcontext, subcontext);
        astate = MemoryContextAlloc((*scalarstate).mcontext, size_of::<ArrayBuildStateAny>())
            as *mut ArrayBuildStateAny;
        (*astate).scalarstate = scalarstate;
        (*astate).arraystate = null_mut();
    }

    astate
}

/*
 * accumArrayResultAny - accumulate one (more) input for an array result
 *
 *	astate is working state (can be NULL on first call)
 *	dvalue/disnull represent the new input to append to the array
 *	input_type is the input datatype (either element or array type)
 *	rcontext is where to keep working state
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn accumArrayResultAny(
    mut astate: *mut ArrayBuildStateAny,
    dvalue: Datum,
    disnull: bool,
    input_type: Oid,
    rcontext: MemoryContext,
) -> *mut ArrayBuildStateAny {
    if astate.is_null() {
        astate = initArrayResultAny(input_type, rcontext, true);
    }

    if !(*astate).scalarstate.is_null() {
        let _ = accumArrayResult((*astate).scalarstate, dvalue, disnull, input_type, rcontext);
    } else {
        let _ = accumArrayResultArr((*astate).arraystate, dvalue, disnull, input_type, rcontext);
    }

    astate
}

/*
 * makeArrayResultAny - produce final result of accumArrayResultAny
 *
 *	astate is working state (must not be NULL)
 *	rcontext is where to construct result
 *	release is true if okay to release working state
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn makeArrayResultAny(
    astate: *mut ArrayBuildStateAny,
    rcontext: MemoryContext,
    release: bool,
) -> Datum {
    let result: Datum;

    if !(*astate).scalarstate.is_null() {
        /* Must use makeMdArrayResult to support "release" parameter */
        let ndims: c_int;
        let mut dims: [c_int; 1] = [0; 1];
        let mut lbs: [c_int; 1] = [0; 1];

        /* If no elements were presented, we want to create an empty array */
        ndims = if (*(*astate).scalarstate).nelems > 0 {
            1
        } else {
            0
        };
        dims[0] = (*(*astate).scalarstate).nelems;
        lbs[0] = 1;

        result = makeMdArrayResult(
            (*astate).scalarstate,
            ndims,
            dims.as_mut_ptr(),
            lbs.as_mut_ptr(),
            rcontext,
            release,
        );
    } else {
        result = makeArrayResultArr((*astate).arraystate, rcontext, release);
    }
    result
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn array_larger(fcinfo: FunctionCallInfo) -> Datum {
    if array_cmp(fcinfo) > 0 {
        PG_GETARG_DATUM(fcinfo, 0)
    } else {
        PG_GETARG_DATUM(fcinfo, 1)
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn array_smaller(fcinfo: FunctionCallInfo) -> Datum {
    if array_cmp(fcinfo) < 0 {
        PG_GETARG_DATUM(fcinfo, 0)
    } else {
        PG_GETARG_DATUM(fcinfo, 1)
    }
}

#[repr(C)]
struct generate_subscripts_fctx {
    lower: int32,
    upper: int32,
    reverse: bool,
}

/*
 * generate_subscripts(array anyarray, dim int [, reverse bool])
 *		Returns all subscripts of the array for any dimension
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn generate_subscripts(fcinfo: FunctionCallInfo) -> Datum {
    let mut funcctx: *mut FuncCallContext;
    let oldcontext: MemoryContext;
    let mut fctx: *mut generate_subscripts_fctx;

    /* stuff done only on the first call of the function */
    if SRF_IS_FIRSTCALL(fcinfo) {
        let v: *mut AnyArrayType = PG_GETARG_ANY_ARRAY_P(fcinfo, 0);
        let reqdim: c_int = PG_GETARG_INT32(fcinfo, 1);
        let lb: *mut c_int;
        let dimv: *mut c_int;

        /* create a function context for cross-call persistence */
        funcctx = SRF_FIRSTCALL_INIT(fcinfo);

        /* Sanity check: does it look like an array at all? */
        if AARR_NDIM(v) <= 0 || AARR_NDIM(v) > MAXDIM {
            SRF_RETURN_DONE!(fcinfo, funcctx);
        }

        /* Sanity check: was the requested dim valid */
        if reqdim <= 0 || reqdim > AARR_NDIM(v) {
            SRF_RETURN_DONE!(fcinfo, funcctx);
        }

        /*
         * switch to memory context appropriate for multiple function calls
         */
        oldcontext = MemoryContextSwitchTo((*funcctx).multi_call_memory_ctx);
        fctx = palloc_object::<generate_subscripts_fctx>();

        lb = AARR_LBOUND(v);
        dimv = AARR_DIMS(v);

        /* 0 < reqdim <= ndim: tested above */
        (*fctx).lower = *lb.offset((reqdim - 1) as isize);
        (*fctx).upper = (*dimv.offset((reqdim - 1) as isize))
            .wrapping_add(*lb.offset((reqdim - 1) as isize))
            .wrapping_sub(1);
        /* the short PG_NARGS is promoted to int */
        (*fctx).reverse = if (PG_NARGS(fcinfo) as c_int) < 3 {
            false
        } else {
            PG_GETARG_BOOL(fcinfo, 2)
        };

        (*funcctx).user_fctx = fctx as *mut c_void;

        MemoryContextSwitchTo(oldcontext);
    }

    funcctx = SRF_PERCALL_SETUP(fcinfo);

    fctx = (*funcctx).user_fctx as *mut generate_subscripts_fctx;

    if (*fctx).lower <= (*fctx).upper {
        if !(*fctx).reverse {
            /* fctx->lower++ */
            SRF_RETURN_NEXT!(fcinfo, funcctx, {
                let lower: int32 = (*fctx).lower;
                (*fctx).lower = lower.wrapping_add(1);
                Int32GetDatum(lower)
            });
        } else {
            /* fctx->upper-- */
            SRF_RETURN_NEXT!(fcinfo, funcctx, {
                let upper: int32 = (*fctx).upper;
                (*fctx).upper = upper.wrapping_sub(1);
                Int32GetDatum(upper)
            });
        }
    } else {
        /* done when there are no more elements left */
        SRF_RETURN_DONE!(fcinfo, funcctx);
    }
}

/*
 * generate_subscripts_nodir
 *		Implements the 2-argument version of generate_subscripts
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn generate_subscripts_nodir(fcinfo: FunctionCallInfo) -> Datum {
    /* just call the other one -- it can handle both cases */
    generate_subscripts(fcinfo)
}

/*
 * array_fill_with_lower_bounds
 *		Create and fill array with defined lower bounds.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn array_fill_with_lower_bounds(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(array_fill_with_lower_bounds);
    let dims: *mut ArrayType;
    let lbs: *mut ArrayType;
    let result: *mut ArrayType;
    let elmtype: Oid;
    let value: Datum;
    let isnull: bool;

    if PG_ARGISNULL(fcinfo, 1) || PG_ARGISNULL(fcinfo, 2) {
        ereport!(
            ERROR,
            errcode(ERRCODE_NULL_VALUE_NOT_ALLOWED),
            errmsg!("dimension array or low bound array cannot be null")
        );
    }

    dims = PG_GETARG_ARRAYTYPE_P(fcinfo, 1);
    lbs = PG_GETARG_ARRAYTYPE_P(fcinfo, 2);

    if !PG_ARGISNULL(fcinfo, 0) {
        value = PG_GETARG_DATUM(fcinfo, 0);
        isnull = false;
    } else {
        value = 0 as Datum;
        isnull = true;
    }

    elmtype = get_fn_expr_argtype((*fcinfo).flinfo, 0);
    if !OidIsValid(elmtype) {
        elog!(ERROR, "could not determine data type of input");
    }

    result = array_fill_internal(dims, lbs, value, isnull, elmtype, fcinfo);
    PointerGetDatum(result)
}

/*
 * array_fill
 *		Create and fill array with default lower bounds.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn array_fill(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(array_fill);
    let dims: *mut ArrayType;
    let result: *mut ArrayType;
    let elmtype: Oid;
    let value: Datum;
    let isnull: bool;

    if PG_ARGISNULL(fcinfo, 1) {
        ereport!(
            ERROR,
            errcode(ERRCODE_NULL_VALUE_NOT_ALLOWED),
            errmsg!("dimension array or low bound array cannot be null")
        );
    }

    dims = PG_GETARG_ARRAYTYPE_P(fcinfo, 1);

    if !PG_ARGISNULL(fcinfo, 0) {
        value = PG_GETARG_DATUM(fcinfo, 0);
        isnull = false;
    } else {
        value = 0 as Datum;
        isnull = true;
    }

    elmtype = get_fn_expr_argtype((*fcinfo).flinfo, 0);
    if !OidIsValid(elmtype) {
        elog!(ERROR, "could not determine data type of input");
    }

    result = array_fill_internal(dims, null_mut(), value, isnull, elmtype, fcinfo);
    PointerGetDatum(result)
}

unsafe fn create_array_envelope(
    ndims: c_int,
    dimv: *mut c_int,
    lbsv: *mut c_int,
    nbytes: c_int,
    elmtype: Oid,
    dataoffset: c_int,
) -> *mut ArrayType {
    let result: *mut ArrayType;

    /* the int is converted to size_t */
    result = palloc0(nbytes as Size) as *mut ArrayType;
    SET_VARSIZE(result, nbytes as Size);
    (*result).ndim = ndims;
    (*result).dataoffset = dataoffset;
    (*result).elemtype = elmtype;
    /* the int ndims is converted to size_t for the multiplication */
    memcpy(
        ARR_DIMS(result) as *mut c_void,
        dimv as *const c_void,
        (ndims as usize).wrapping_mul(size_of::<c_int>()),
    );
    memcpy(
        ARR_LBOUND(result) as *mut c_void,
        lbsv as *const c_void,
        (ndims as usize).wrapping_mul(size_of::<c_int>()),
    );

    result
}

unsafe fn array_fill_internal(
    dims: *mut ArrayType,
    lbs: *mut ArrayType,
    mut value: Datum,
    isnull: bool,
    elmtype: Oid,
    fcinfo: FunctionCallInfo,
) -> *mut ArrayType {
    pg_func!(array_fill_internal);
    let result: *mut ArrayType;
    let dimv: *mut c_int;
    let lbsv: *mut c_int;
    let ndims: c_int;
    let nitems: c_int;
    let mut deflbs: [c_int; MAXDIM as usize] = [0; MAXDIM as usize];
    let elmlen: int16;
    let elmbyval: bool;
    let elmalign: c_char;
    let elmalignby: uint8;
    let mut my_extra: *mut ArrayMetaState;

    /*
     * Params checks
     */
    if ARR_NDIM(dims) > 1 {
        ereport!(
            ERROR,
            errcode(ERRCODE_ARRAY_SUBSCRIPT_ERROR),
            errmsg!("wrong number of array subscripts"),
            errdetail!("Dimension array must be one dimensional.")
        );
    }

    if array_contains_nulls(dims) {
        ereport!(
            ERROR,
            errcode(ERRCODE_NULL_VALUE_NOT_ALLOWED),
            errmsg!("dimension values cannot be null")
        );
    }

    dimv = ARR_DATA_PTR(dims) as *mut c_int;
    ndims = if ARR_NDIM(dims) > 0 {
        *ARR_DIMS(dims).offset(0)
    } else {
        0
    };

    if ndims < 0 {
        /* we do allow zero-dimension arrays */
        ereport!(
            ERROR,
            errcode(ERRCODE_INVALID_PARAMETER_VALUE),
            errmsg!("invalid number of dimensions: %d", ndims)
        );
    }
    if ndims > MAXDIM {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
            errmsg!(
                "number of array dimensions (%d) exceeds the maximum allowed (%d)",
                ndims,
                MAXDIM
            )
        );
    }

    if !lbs.is_null() {
        if ARR_NDIM(lbs) > 1 {
            ereport!(
                ERROR,
                errcode(ERRCODE_ARRAY_SUBSCRIPT_ERROR),
                errmsg!("wrong number of array subscripts"),
                errdetail!("Dimension array must be one dimensional.")
            );
        }

        if array_contains_nulls(lbs) {
            ereport!(
                ERROR,
                errcode(ERRCODE_NULL_VALUE_NOT_ALLOWED),
                errmsg!("dimension values cannot be null")
            );
        }

        if ndims
            != (if ARR_NDIM(lbs) > 0 {
                *ARR_DIMS(lbs).offset(0)
            } else {
                0
            })
        {
            ereport!(
                ERROR,
                errcode(ERRCODE_ARRAY_SUBSCRIPT_ERROR),
                errmsg!("wrong number of array subscripts"),
                errdetail!("Low bound array has different size than dimensions array.")
            );
        }

        lbsv = ARR_DATA_PTR(lbs) as *mut c_int;
    } else {
        let mut i: c_int;

        i = 0;
        while i < MAXDIM {
            deflbs[i as usize] = 1;
            i += 1;
        }

        lbsv = deflbs.as_mut_ptr();
    }

    /* This checks for overflow of the array dimensions */
    nitems = ArrayGetNItems(ndims, dimv);
    ArrayCheckBounds(ndims, dimv, lbsv);

    /* fast track for empty array */
    if nitems <= 0 {
        return construct_empty_array(elmtype);
    }

    /*
     * We arrange to look up info about element type only once per series of
     * calls, assuming the element type doesn't change underneath us.
     */
    my_extra = (*(*fcinfo).flinfo).fn_extra as *mut ArrayMetaState;
    if my_extra.is_null() {
        (*(*fcinfo).flinfo).fn_extra =
            MemoryContextAlloc((*(*fcinfo).flinfo).fn_mcxt, size_of::<ArrayMetaState>());
        my_extra = (*(*fcinfo).flinfo).fn_extra as *mut ArrayMetaState;
        (*my_extra).element_type = InvalidOid;
    }

    if (*my_extra).element_type != elmtype {
        /* Get info about element type */
        get_typlenbyvalalign(
            elmtype,
            &raw mut (*my_extra).typlen,
            &raw mut (*my_extra).typbyval,
            &raw mut (*my_extra).typalign,
        );
        (*my_extra).element_type = elmtype;
    }

    elmlen = (*my_extra).typlen;
    elmbyval = (*my_extra).typbyval;
    elmalign = (*my_extra).typalign;
    elmalignby = typalign_to_alignby(elmalign);

    /* compute required space */
    if !isnull {
        let mut i: c_int;
        let mut p: *mut c_char;
        let mut nbytes: c_int;
        let mut totbytes: c_int;

        /* make sure data is not toasted */
        if elmlen == -1 {
            value = PointerGetDatum(PG_DETOAST_DATUM(value));
        }

        /* the size_t is truncated to the int; the int16 elmlen promoted */
        nbytes = att_addlength_datum(0, elmlen as c_int, value) as c_int;
        nbytes = att_nominal_alignby(nbytes as usize, elmalignby as usize) as c_int;
        Assert!(nbytes > 0);

        totbytes = nbytes.wrapping_mul(nitems);

        /* check for overflow of multiplication or total request */
        /* nbytes > 0, so the division is defined; the int is converted to size_t */
        if totbytes / nbytes != nitems || !AllocSizeIsValid(totbytes as Size) {
            ereport!(
                ERROR,
                errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
                errmsg!("array size exceeds the maximum allowed (%zu)", MaxAllocSize)
            );
        }

        /*
         * This addition can't overflow, but it might cause us to go past
         * MaxAllocSize.  We leave it to palloc to complain in that case.
         */
        /* int += size_t: computed in size_t, truncated */
        totbytes = (totbytes as Size).wrapping_add(ARR_OVERHEAD_NONULLS(ndims)) as c_int;

        result = create_array_envelope(ndims, dimv, lbsv, totbytes, elmtype, 0);

        p = ARR_DATA_PTR(result);
        i = 0;
        while i < nitems {
            /* the int16 elmlen is converted to int */
            p = p.offset(ArrayCastAndSet(value, elmlen as c_int, elmbyval, elmalignby, p) as isize);
            i += 1;
        }
    } else {
        let nbytes: c_int;
        let dataoffset: c_int;

        /* the size_t is truncated to the int */
        dataoffset = ARR_OVERHEAD_WITHNULLS(ndims, nitems) as c_int;
        nbytes = dataoffset;

        result = create_array_envelope(ndims, dimv, lbsv, nbytes, elmtype, dataoffset);

        /* create_array_envelope already zeroed the bitmap, so we're done */
    }

    result
}

/*
 * UNNEST
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn array_unnest(fcinfo: FunctionCallInfo) -> Datum {
    #[repr(C)]
    struct array_unnest_fctx {
        iter: array_iter,
        nextelem: c_int,
        numelems: c_int,
    }

    let mut funcctx: *mut FuncCallContext;
    let mut fctx: *mut array_unnest_fctx;
    let oldcontext: MemoryContext;

    /* stuff done only on the first call of the function */
    if SRF_IS_FIRSTCALL(fcinfo) {
        let arr: *mut AnyArrayType;
        /* filled in below, or by get_typlenbyvalalign */
        let mut elmlen: int16 = 0;
        let mut elmbyval: bool = false;
        let mut elmalign: c_char = 0;

        /* create a function context for cross-call persistence */
        funcctx = SRF_FIRSTCALL_INIT(fcinfo);

        /*
         * switch to memory context appropriate for multiple function calls
         */
        oldcontext = MemoryContextSwitchTo((*funcctx).multi_call_memory_ctx);

        /*
         * Get the array value and detoast if needed.  We can't do this
         * earlier because if we have to detoast, we want the detoasted copy
         * to be in multi_call_memory_ctx, so it will go away when we're done
         * and not before.  (If no detoast happens, we assume the originally
         * passed array will stick around till then.)
         */
        arr = PG_GETARG_ANY_ARRAY_P(fcinfo, 0);

        /* allocate memory for user context */
        fctx = palloc_object::<array_unnest_fctx>();

        /* get element-type data */
        if VARATT_IS_EXPANDED_HEADER(arr) {
            /* we can just grab the type data from expanded array */
            elmlen = (*arr).xpn.typlen;
            elmbyval = (*arr).xpn.typbyval;
            elmalign = (*arr).xpn.typalign;
        } else {
            get_typlenbyvalalign(
                AARR_ELEMTYPE(arr),
                &raw mut elmlen,
                &raw mut elmbyval,
                &raw mut elmalign,
            );
        }

        /* initialize state */
        /* the int16 elmlen is converted to int */
        array_iter_setup(
            &raw mut (*fctx).iter,
            arr,
            elmlen as c_int,
            elmbyval,
            elmalign,
        );
        (*fctx).nextelem = 0;
        (*fctx).numelems = ArrayGetNItems(AARR_NDIM(arr), AARR_DIMS(arr));

        (*funcctx).user_fctx = fctx as *mut c_void;
        MemoryContextSwitchTo(oldcontext);
    }

    /* stuff done on every call of the function */
    funcctx = SRF_PERCALL_SETUP(fcinfo);
    fctx = (*funcctx).user_fctx as *mut array_unnest_fctx;

    if (*fctx).nextelem < (*fctx).numelems {
        /* nextelem++: below numelems, tested above */
        let offset: c_int = (*fctx).nextelem;
        (*fctx).nextelem += 1;
        let elem: Datum;

        elem = array_iter_next(&raw mut (*fctx).iter, &raw mut (*fcinfo).isnull, offset);

        SRF_RETURN_NEXT!(fcinfo, funcctx, elem);
    } else {
        /* do when there is no more left */
        SRF_RETURN_DONE!(fcinfo, funcctx);
    }
}

/*
 * Planner support function for array_unnest(anyarray)
 *
 * Note: this is now also used for information_schema._pg_expandarray(),
 * which is simply a wrapper around array_unnest().
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn array_unnest_support(fcinfo: FunctionCallInfo) -> Datum {
    let rawreq: *mut Node = PG_GETARG_POINTER(fcinfo, 0) as *mut Node;
    let mut ret: *mut Node = null_mut();

    if IsA(rawreq, T_SupportRequestRows) {
        /* Try to estimate the number of rows returned */
        let req: *mut SupportRequestRows = rawreq as *mut SupportRequestRows;

        if is_funcclause((*req).node) {
            /* be paranoid */
            let args: *mut List = (*((*req).node as *mut FuncExpr)).args;
            let arg1: *mut Node;

            /* We can use estimated argument values here */
            arg1 = estimate_expression_value((*req).root, *linitial(args) as *mut Node);

            (*req).rows = estimate_array_length((*req).root, arg1);
            ret = req as *mut Node;
        }
    }

    PointerGetDatum(ret)
}

/*
 * array_replace/array_remove support
 *
 * Find all array entries matching (not distinct from) search/search_isnull,
 * and delete them if remove is true, else replace them with
 * replace/replace_isnull.  Comparisons are done using the specified
 * collation.  fcinfo is passed only for caching purposes.
 */
#[allow(clippy::too_many_arguments)]
unsafe fn array_replace_internal(
    array: *mut ArrayType,
    mut search: Datum,
    search_isnull: bool,
    mut replace: Datum,
    replace_isnull: bool,
    remove: bool,
    collation: Oid,
    fcinfo: FunctionCallInfo,
) -> *mut ArrayType {
    pg_func!(array_replace_internal);
    LOCAL_FCINFO!(locfcinfo, 2);
    let result: *mut ArrayType;
    let element_type: Oid;
    let values: *mut Datum;
    let nulls: *mut bool;
    let dim: *mut c_int;
    let ndim: c_int;
    let nitems: c_int;
    let mut nresult: c_int;
    let mut i: c_int;
    let mut nbytes: int32 = 0;
    let dataoffset: int32;
    let mut hasnulls: bool;
    let typlen: c_int;
    let typbyval: bool;
    let typalign: c_char;
    let typalignby: uint8;
    let mut arraydataptr: *mut c_char;
    let mut bitmap: *mut uint8;
    let mut bitmask: c_int;
    let mut changed: bool = false;
    let mut typentry: *mut TypeCacheEntry;

    element_type = ARR_ELEMTYPE(array);
    ndim = ARR_NDIM(array);
    dim = ARR_DIMS(array);
    nitems = ArrayGetNItems(ndim, dim);

    /* Return input array unmodified if it is empty */
    if nitems <= 0 {
        return array;
    }

    /*
     * We can't remove elements from multi-dimensional arrays, since the
     * result might not be rectangular.
     */
    if remove && ndim > 1 {
        ereport!(
            ERROR,
            errcode(ERRCODE_FEATURE_NOT_SUPPORTED),
            errmsg!("removing elements from multidimensional arrays is not supported")
        );
    }

    /*
     * We arrange to look up the equality function only once per series of
     * calls, assuming the element type doesn't change underneath us.
     */
    typentry = (*(*fcinfo).flinfo).fn_extra as *mut TypeCacheEntry;
    if typentry.is_null() || (*typentry).type_id != element_type {
        typentry = lookup_type_cache(element_type, TYPECACHE_EQ_OPR_FINFO);
        if !OidIsValid((*typentry).eq_opr_finfo.fn_oid) {
            ereport!(
                ERROR,
                errcode(ERRCODE_UNDEFINED_FUNCTION),
                errmsg!(
                    "could not identify an equality operator for type %s",
                    format_type_be(element_type)
                )
            );
        }
        (*(*fcinfo).flinfo).fn_extra = typentry as *mut c_void;
    }
    /* the int16 typlen is converted to int */
    typlen = (*typentry).typlen as c_int;
    typbyval = (*typentry).typbyval;
    typalign = (*typentry).typalign;
    typalignby = typalign_to_alignby(typalign);

    /*
     * Detoast values if they are toasted.  The replacement value must be
     * detoasted for insertion into the result array, while detoasting the
     * search value only once saves cycles.
     */
    if typlen == -1 {
        if !search_isnull {
            search = PointerGetDatum(PG_DETOAST_DATUM(search));
        }
        if !replace_isnull {
            replace = PointerGetDatum(PG_DETOAST_DATUM(replace));
        }
    }

    /* Prepare to apply the comparison operator */
    InitFunctionCallInfoData(
        locfcinfo,
        &raw mut (*typentry).eq_opr_finfo,
        2,
        collation,
        null_mut(),
        null_mut(),
    );

    /* Allocate temporary arrays for new values */
    /* int * size_t is computed in size_t */
    values = palloc((nitems as Size).wrapping_mul(size_of::<Datum>())) as *mut Datum;
    nulls = palloc((nitems as Size).wrapping_mul(size_of::<bool>())) as *mut bool;

    /* Loop over source data */
    arraydataptr = ARR_DATA_PTR(array);
    bitmap = ARR_NULLBITMAP(array);
    bitmask = 1;
    hasnulls = false;
    nresult = 0;

    i = 0;
    while i < nitems {
        let elt: Datum;
        let mut isNull: bool;
        let oprresult: bool;
        let mut skip: bool = false;

        /* Get source element, checking for NULL */
        /* the uint8 is promoted to int for the & */
        if !bitmap.is_null() && (*bitmap as c_int & bitmask) == 0 {
            isNull = true;
            /* If searching for NULL, we have a match */
            if search_isnull {
                if remove {
                    skip = true;
                    changed = true;
                } else if !replace_isnull {
                    *values.offset(nresult as isize) = replace;
                    isNull = false;
                    changed = true;
                }
            }
        } else {
            isNull = false;
            elt = fetch_att(arraydataptr, typbyval, typlen);
            arraydataptr =
                arraydataptr.with_addr(att_addlength_datum(arraydataptr.addr(), typlen, elt));
            arraydataptr = arraydataptr.with_addr(att_nominal_alignby(
                arraydataptr.addr(),
                typalignby as usize,
            ));

            if search_isnull {
                /* no match possible, keep element */
                *values.offset(nresult as isize) = elt;
            } else {
                /*
                 * Apply the operator to the element pair; treat NULL as false
                 */
                (*fcinfo_arg(locfcinfo, 0)).value = elt;
                (*fcinfo_arg(locfcinfo, 0)).isnull = false;
                (*fcinfo_arg(locfcinfo, 1)).value = search;
                (*fcinfo_arg(locfcinfo, 1)).isnull = false;
                (*locfcinfo).isnull = false;
                oprresult = DatumGetBool(FunctionCallInvoke(locfcinfo));
                if (*locfcinfo).isnull || !oprresult {
                    /* no match, keep element */
                    *values.offset(nresult as isize) = elt;
                } else {
                    /* match, so replace or delete */
                    changed = true;
                    if remove {
                        skip = true;
                    } else {
                        *values.offset(nresult as isize) = replace;
                        isNull = replace_isnull;
                    }
                }
            }
        }

        if !skip {
            *nulls.offset(nresult as isize) = isNull;
            if isNull {
                hasnulls = true;
            } else {
                /* Update total result size */
                /* computed in size_t, truncated to the int32 */
                nbytes =
                    att_addlength_datum(nbytes as Size, typlen, *values.offset(nresult as isize))
                        as int32;
                nbytes = att_nominal_alignby(nbytes as usize, typalignby as usize) as int32;
                /* check for overflow of total request */
                /* the int32 is converted to size_t */
                if !AllocSizeIsValid(nbytes as Size) {
                    ereport!(
                        ERROR,
                        errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
                        errmsg!("array size exceeds the maximum allowed (%zu)", MaxAllocSize)
                    );
                }
            }
            nresult += 1;
        }

        /* advance bitmap pointer if any */
        if !bitmap.is_null() {
            bitmask <<= 1;
            if bitmask == 0x100 {
                bitmap = bitmap.add(1);
                bitmask = 1;
            }
        }
        i += 1;
    }

    /*
     * If not changed just return the original array
     */
    if !changed {
        pfree(values as *mut c_void);
        pfree(nulls as *mut c_void);
        return array;
    }

    /* If all elements were removed return an empty array */
    if nresult == 0 {
        pfree(values as *mut c_void);
        pfree(nulls as *mut c_void);
        return construct_empty_array(element_type);
    }

    /* Allocate and initialize the result array */
    if hasnulls {
        /* the size_t is truncated to the int32 */
        dataoffset = ARR_OVERHEAD_WITHNULLS(ndim, nresult) as int32;
        nbytes = nbytes.wrapping_add(dataoffset);
    } else {
        dataoffset = 0; /* marker for no null bitmap */
        /* int32 += size_t: computed in size_t, truncated */
        nbytes = (nbytes as Size).wrapping_add(ARR_OVERHEAD_NONULLS(ndim)) as int32;
    }
    /* the int32 is converted to size_t */
    result = palloc0(nbytes as Size) as *mut ArrayType;
    SET_VARSIZE(result, nbytes as Size);
    (*result).ndim = ndim;
    (*result).dataoffset = dataoffset;
    (*result).elemtype = element_type;
    /* the int ndim is converted to size_t for the multiplication */
    memcpy(
        ARR_DIMS(result) as *mut c_void,
        ARR_DIMS(array) as *const c_void,
        (ndim as usize).wrapping_mul(size_of::<c_int>()),
    );
    memcpy(
        ARR_LBOUND(result) as *mut c_void,
        ARR_LBOUND(array) as *const c_void,
        (ndim as usize).wrapping_mul(size_of::<c_int>()),
    );

    if remove {
        /* Adjust the result length */
        *ARR_DIMS(result).offset(0) = nresult;
    }

    /* Insert data into result array */
    CopyArrayEls(
        result, values, nulls, nresult, typlen, typbyval, typalign, false,
    );

    pfree(values as *mut c_void);
    pfree(nulls as *mut c_void);

    result
}

/*
 * Remove any occurrences of an element from an array
 *
 * If used on a multi-dimensional array this will raise an error.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn array_remove(fcinfo: FunctionCallInfo) -> Datum {
    let mut array: *mut ArrayType;
    let search: Datum = PG_GETARG_DATUM(fcinfo, 1);
    let search_isnull: bool = PG_ARGISNULL(fcinfo, 1);

    if PG_ARGISNULL(fcinfo, 0) {
        PG_RETURN_NULL!(fcinfo);
    }
    array = PG_GETARG_ARRAYTYPE_P(fcinfo, 0);

    array = array_replace_internal(
        array,
        search,
        search_isnull,
        0 as Datum,
        true,
        true,
        PG_GET_COLLATION(fcinfo),
        fcinfo,
    );
    PointerGetDatum(array)
}

/*
 * Replace any occurrences of an element in an array
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn array_replace(fcinfo: FunctionCallInfo) -> Datum {
    let mut array: *mut ArrayType;
    let search: Datum = PG_GETARG_DATUM(fcinfo, 1);
    let search_isnull: bool = PG_ARGISNULL(fcinfo, 1);
    let replace: Datum = PG_GETARG_DATUM(fcinfo, 2);
    let replace_isnull: bool = PG_ARGISNULL(fcinfo, 2);

    if PG_ARGISNULL(fcinfo, 0) {
        PG_RETURN_NULL!(fcinfo);
    }
    array = PG_GETARG_ARRAYTYPE_P(fcinfo, 0);

    array = array_replace_internal(
        array,
        search,
        search_isnull,
        replace,
        replace_isnull,
        false,
        PG_GET_COLLATION(fcinfo),
        fcinfo,
    );
    PointerGetDatum(array)
}

/*
 * Implements width_bucket(anyelement, anyarray).
 *
 * 'thresholds' is an array containing lower bound values for each bucket;
 * these must be sorted from smallest to largest, or bogus results will be
 * produced.  If N thresholds are supplied, the output is from 0 to N:
 * 0 is for inputs < first threshold, N is for inputs >= last threshold.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn width_bucket_array(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(width_bucket_array);
    let operand: Datum = PG_GETARG_DATUM(fcinfo, 0);
    let thresholds: *mut ArrayType = PG_GETARG_ARRAYTYPE_P(fcinfo, 1);
    let collation: Oid = PG_GET_COLLATION(fcinfo);
    let element_type: Oid = ARR_ELEMTYPE(thresholds);
    let result: c_int;

    /* Check input */
    if ARR_NDIM(thresholds) > 1 {
        ereport!(
            ERROR,
            errcode(ERRCODE_ARRAY_SUBSCRIPT_ERROR),
            errmsg!("thresholds must be one-dimensional array")
        );
    }

    if array_contains_nulls(thresholds) {
        ereport!(
            ERROR,
            errcode(ERRCODE_NULL_VALUE_NOT_ALLOWED),
            errmsg!("thresholds array must not contain NULLs")
        );
    }

    /* We have a dedicated implementation for float8 data */
    /* the int constant is converted to Oid for the comparison */
    if element_type == FLOAT8OID as Oid {
        result = width_bucket_array_float8(operand, thresholds);
    } else {
        let mut typentry: *mut TypeCacheEntry;

        /* Cache information about the input type */
        typentry = (*(*fcinfo).flinfo).fn_extra as *mut TypeCacheEntry;
        if typentry.is_null() || (*typentry).type_id != element_type {
            typentry = lookup_type_cache(element_type, TYPECACHE_CMP_PROC_FINFO);
            if !OidIsValid((*typentry).cmp_proc_finfo.fn_oid) {
                ereport!(
                    ERROR,
                    errcode(ERRCODE_UNDEFINED_FUNCTION),
                    errmsg!(
                        "could not identify a comparison function for type %s",
                        format_type_be(element_type)
                    )
                );
            }
            (*(*fcinfo).flinfo).fn_extra = typentry as *mut c_void;
        }

        /*
         * We have separate implementation paths for fixed- and variable-width
         * types, since indexing the array is a lot cheaper in the first case.
         */
        if (*typentry).typlen > 0 {
            result = width_bucket_array_fixed(operand, thresholds, collation, typentry);
        } else {
            result = width_bucket_array_variable(operand, thresholds, collation, typentry);
        }
    }

    /* Avoid leaking memory when handed toasted input. */
    PG_FREE_IF_COPY(fcinfo, thresholds, 1);

    Int32GetDatum(result)
}

/*
 * width_bucket_array for float8 data.
 */
unsafe fn width_bucket_array_float8(operand: Datum, thresholds: *mut ArrayType) -> c_int {
    let op: float8 = DatumGetFloat8(operand);
    let thresholds_data: *mut float8;
    let mut left: c_int;
    let mut right: c_int;

    /*
     * Since we know the array contains no NULLs, we can just index it
     * directly.
     */
    thresholds_data = ARR_DATA_PTR(thresholds) as *mut float8;

    left = 0;
    right = ArrayGetNItems(ARR_NDIM(thresholds), ARR_DIMS(thresholds));

    /*
     * If the probe value is a NaN, it's greater than or equal to all possible
     * threshold values (including other NaNs), so we need not search.  Note
     * that this would give the same result as searching even if the array
     * contains multiple NaNs (as long as they're correctly sorted), since the
     * loop logic will find the rightmost of multiple equal threshold values.
     */
    if isnan(op) != 0 {
        return right;
    }

    /* Find the bucket */
    while left < right {
        /* 0 <= left < right <= nitems, so the sum cannot overflow */
        let mid: c_int = (left + right) / 2;

        if isnan(*thresholds_data.offset(mid as isize)) != 0
            || op < *thresholds_data.offset(mid as isize)
        {
            right = mid;
        } else {
            left = mid + 1;
        }
    }

    left
}

/*
 * width_bucket_array for generic fixed-width data types.
 */
unsafe fn width_bucket_array_fixed(
    operand: Datum,
    thresholds: *mut ArrayType,
    collation: Oid,
    typentry: *mut TypeCacheEntry,
) -> c_int {
    LOCAL_FCINFO!(locfcinfo, 2);
    let thresholds_data: *mut c_char;
    /* the int16 typlen is converted to int */
    let typlen: c_int = (*typentry).typlen as c_int;
    let typbyval: bool = (*typentry).typbyval;
    let mut left: c_int;
    let mut right: c_int;

    /*
     * Since we know the array contains no NULLs, we can just index it
     * directly.
     */
    thresholds_data = ARR_DATA_PTR(thresholds);

    InitFunctionCallInfoData(
        locfcinfo,
        &raw mut (*typentry).cmp_proc_finfo,
        2,
        collation,
        null_mut(),
        null_mut(),
    );

    /* Find the bucket */
    left = 0;
    right = ArrayGetNItems(ARR_NDIM(thresholds), ARR_DIMS(thresholds));
    while left < right {
        /* 0 <= left < right <= nitems, so the sum cannot overflow */
        let mid: c_int = (left + right) / 2;
        let ptr: *mut c_char;
        let cmpresult: int32;

        /* char * + int */
        ptr = thresholds_data.offset(mid.wrapping_mul(typlen) as isize);

        (*fcinfo_arg(locfcinfo, 0)).value = operand;
        (*fcinfo_arg(locfcinfo, 0)).isnull = false;
        (*fcinfo_arg(locfcinfo, 1)).value = fetch_att(ptr, typbyval, typlen);
        (*fcinfo_arg(locfcinfo, 1)).isnull = false;

        cmpresult = DatumGetInt32(FunctionCallInvoke(locfcinfo));

        /* We don't expect comparison support functions to return null */
        Assert!(!(*locfcinfo).isnull);

        if cmpresult < 0 {
            right = mid;
        } else {
            left = mid + 1;
        }
    }

    left
}

/*
 * width_bucket_array for generic variable-width data types.
 */
unsafe fn width_bucket_array_variable(
    operand: Datum,
    thresholds: *mut ArrayType,
    collation: Oid,
    typentry: *mut TypeCacheEntry,
) -> c_int {
    LOCAL_FCINFO!(locfcinfo, 2);
    let mut thresholds_data: *mut c_char;
    /* the int16 typlen is converted to int */
    let typlen: c_int = (*typentry).typlen as c_int;
    let typbyval: bool = (*typentry).typbyval;
    let typalign: c_char = (*typentry).typalign;
    let typalignby: uint8 = typalign_to_alignby(typalign);
    let mut left: c_int;
    let mut right: c_int;

    thresholds_data = ARR_DATA_PTR(thresholds);

    InitFunctionCallInfoData(
        locfcinfo,
        &raw mut (*typentry).cmp_proc_finfo,
        2,
        collation,
        null_mut(),
        null_mut(),
    );

    /* Find the bucket */
    left = 0;
    right = ArrayGetNItems(ARR_NDIM(thresholds), ARR_DIMS(thresholds));
    while left < right {
        /* 0 <= left < right <= nitems, so the sum cannot overflow */
        let mid: c_int = (left + right) / 2;
        let mut ptr: *mut c_char;
        let mut i: c_int;
        let cmpresult: int32;

        /* Locate mid'th array element by advancing from left element */
        ptr = thresholds_data;
        i = left;
        while i < mid {
            ptr = ptr.with_addr(att_addlength_pointer(ptr.addr(), typlen, ptr));
            ptr = ptr.with_addr(att_nominal_alignby(ptr.addr(), typalignby as usize));
            i += 1;
        }

        (*fcinfo_arg(locfcinfo, 0)).value = operand;
        (*fcinfo_arg(locfcinfo, 0)).isnull = false;
        (*fcinfo_arg(locfcinfo, 1)).value = fetch_att(ptr, typbyval, typlen);
        (*fcinfo_arg(locfcinfo, 1)).isnull = false;

        cmpresult = DatumGetInt32(FunctionCallInvoke(locfcinfo));

        /* We don't expect comparison support functions to return null */
        Assert!(!(*locfcinfo).isnull);

        if cmpresult < 0 {
            right = mid;
        } else {
            left = mid + 1;

            /*
             * Move the thresholds pointer to match new "left" index, so we
             * don't have to seek over those elements again.  This trick
             * ensures we do only O(N) array indexing work, not O(N^2).
             */
            ptr = ptr.with_addr(att_addlength_pointer(ptr.addr(), typlen, ptr));
            thresholds_data = ptr.with_addr(att_nominal_alignby(ptr.addr(), typalignby as usize));
        }
    }

    left
}

/*
 * Trim the last N elements from an array by building an appropriate slice.
 * Only the first dimension is trimmed.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn trim_array(fcinfo: FunctionCallInfo) -> Datum {
    pg_func!(trim_array);
    let v: *mut ArrayType = PG_GETARG_ARRAYTYPE_P(fcinfo, 0);
    let n: c_int = PG_GETARG_INT32(fcinfo, 1);
    let array_length: c_int = if ARR_NDIM(v) > 0 {
        *ARR_DIMS(v).offset(0)
    } else {
        0
    };
    /* filled in by get_typlenbyvalalign */
    let mut elmlen: int16 = 0;
    let mut elmbyval: bool = false;
    let mut elmalign: c_char = 0;
    let mut lower: [c_int; MAXDIM as usize] = [0; MAXDIM as usize];
    let mut upper: [c_int; MAXDIM as usize] = [0; MAXDIM as usize];
    let mut lowerProvided: [bool; MAXDIM as usize] = [false; MAXDIM as usize];
    let mut upperProvided: [bool; MAXDIM as usize] = [false; MAXDIM as usize];
    let result: Datum;

    /* Per spec, throw an error if out of bounds */
    if n < 0 || n > array_length {
        ereport!(
            ERROR,
            errcode(ERRCODE_ARRAY_ELEMENT_ERROR),
            errmsg!(
                "number of elements to trim must be between 0 and %d",
                array_length
            )
        );
    }

    /* Set all the bounds as unprovided except the first upper bound */
    /* false is converted to the int 0 */
    memset(
        lowerProvided.as_mut_ptr() as *mut c_void,
        false as c_int,
        size_of::<[bool; MAXDIM as usize]>(),
    );
    memset(
        upperProvided.as_mut_ptr() as *mut c_void,
        false as c_int,
        size_of::<[bool; MAXDIM as usize]>(),
    );
    if ARR_NDIM(v) > 0 {
        upper[0] = (*ARR_LBOUND(v).offset(0))
            .wrapping_add(array_length)
            .wrapping_sub(n)
            .wrapping_sub(1);
        upperProvided[0] = true;
    }

    /* Fetch the needed information about the element type */
    get_typlenbyvalalign(
        ARR_ELEMTYPE(v),
        &raw mut elmlen,
        &raw mut elmbyval,
        &raw mut elmalign,
    );

    /* Get the slice */
    /* the int16 elmlen is converted to int */
    result = array_get_slice(
        PointerGetDatum(v),
        1,
        upper.as_mut_ptr(),
        lower.as_mut_ptr(),
        upperProvided.as_mut_ptr(),
        lowerProvided.as_mut_ptr(),
        -1,
        elmlen as c_int,
        elmbyval,
        elmalign,
    );

    result
}
