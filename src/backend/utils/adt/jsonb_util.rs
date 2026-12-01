/*-------------------------------------------------------------------------
 *
 * jsonb_util.rs
 *	  converting between Jsonb and JsonbValues, and iterating.
 *
 * Copyright (c) 2014-2026, PostgreSQL Global Development Group
 *
 *
 * IDENTIFICATION
 *	  src/backend/utils/adt/jsonb_util.rs
 *
 * Ported from jsonb_util.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::{c_char, c_int, c_short, c_uchar, c_void};
use core::mem::{MaybeUninit, size_of, zeroed};
use core::ptr::null_mut;

use pg_sys::libc::{memcmp, memcpy, strlen};
use pg_sys::*;

pg_check_decl!(JsonbToJsonbValue(_, _));
pg_check_decl!(JsonbValueToJsonb(_));
pg_check_decl!(getJsonbOffset(_, _));
pg_check_decl!(getJsonbLength(_, _));
pg_check_decl!(compareJsonbContainers(_, _));
pg_check_decl!(findJsonbValueFromContainer(_, _, _));
pg_check_decl!(getKeyJsonValueFromContainer(_, _, _, _));
pg_check_decl!(getIthJsonbValueFromContainer(_, _));
pg_check_decl!(pushJsonbValue(_, _, _));
pg_check_decl!(JsonbIteratorInit(_));
pg_check_decl!(JsonbIteratorNext(_, _, _));
pg_check_decl!(JsonbDeepContains(_, _));
pg_check_decl!(JsonbHashScalarValue(_, _));
pg_check_decl!(JsonbHashScalarValueExtended(_, _, _));

/*
 * Maximum number of elements in an array (or key/value pairs in an object).
 * This is limited by two things: the size of the JEntry array must fit
 * in MaxAllocSize, and the number of elements (or pairs) must fit in the bits
 * reserved for that in the JsonbContainer.header field.
 *
 * (The total size of an array's or object's elements is also limited by
 * JENTRY_OFFLENMASK, but we're not concerned about that here.)
 */
/// `#define JSONB_MAX_ELEMS (Min(MaxAllocSize / sizeof(JsonbValue), JB_CMASK))`
///
/// The first operand is a size_t and JB_CMASK an int, so Min() compares and
/// yields a size_t.
#[inline(always)]
fn JSONB_MAX_ELEMS() -> Size {
    Min(MaxAllocSize / size_of::<JsonbValue>(), JB_CMASK as Size)
}
/// `#define JSONB_MAX_PAIRS (Min(MaxAllocSize / sizeof(JsonbPair), JB_CMASK))`
#[inline(always)]
fn JSONB_MAX_PAIRS() -> Size {
    Min(MaxAllocSize / size_of::<JsonbPair>(), JB_CMASK as Size)
}

/// `container->children`: the address of the flexible array member.
#[inline(always)]
unsafe fn children_of(container: *const JsonbContainer) -> *mut JEntry {
    (&raw const (*container).children) as *mut JEntry
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn JsonbToJsonbValue(jsonb: *mut Jsonb, val: *mut JsonbValue) {
    (*val).type_ = jbvBinary;
    (*val).val.binary.data = &raw mut (*jsonb).root;
    /* the size_t difference is converted to int */
    (*val).val.binary.len = VARSIZE(jsonb).wrapping_sub(VARHDRSZ as Size) as c_int;
}

/*
 * Turn an in-memory JsonbValue into a Jsonb for on-disk storage.
 *
 * Generally we find it more convenient to directly iterate through the Jsonb
 * representation and only really convert nested scalar values.
 * JsonbIteratorNext() does this, so that clients of the iteration code don't
 * have to directly deal with the binary representation (JsonbDeepContains() is
 * a notable exception, although all exceptions are internal to this module).
 * In general, functions that accept a JsonbValue argument are concerned with
 * the manipulation of scalar values, or simple containers of scalar values,
 * where it would be inconvenient to deal with a great amount of other state.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn JsonbValueToJsonb(val: *mut JsonbValue) -> *mut Jsonb {
    let out: *mut Jsonb;

    if IsAJsonbScalar(val) {
        /* Scalar value, so wrap it in an array */
        let mut pstate: JsonbInState = zeroed();
        /* uninitialized in C; only the fields set below are read */
        let mut scalarArray: JsonbValue = zeroed();

        scalarArray.type_ = jbvArray;
        scalarArray.val.array.rawScalar = true;
        scalarArray.val.array.nElems = 1;

        pushJsonbValue(&raw mut pstate, WJB_BEGIN_ARRAY, &raw mut scalarArray);
        pushJsonbValue(&raw mut pstate, WJB_ELEM, val);
        pushJsonbValue(&raw mut pstate, WJB_END_ARRAY, null_mut());

        out = convertToJsonb(pstate.result);
    } else if (*val).type_ == jbvObject || (*val).type_ == jbvArray {
        out = convertToJsonb(val);
    } else {
        Assert!((*val).type_ == jbvBinary);
        /* the int sum is converted to Size */
        out = palloc((VARHDRSZ.wrapping_add((*val).val.binary.len)) as Size) as *mut Jsonb;
        SET_VARSIZE(out, (VARHDRSZ.wrapping_add((*val).val.binary.len)) as Size);
        memcpy(
            VARDATA(out) as *mut c_void,
            (*val).val.binary.data as *const c_void,
            (*val).val.binary.len as usize,
        );
    }

    out
}

/*
 * Get the offset of the variable-length portion of a Jsonb node within
 * the variable-length-data part of its container.  The node is identified
 * by index within the container's JEntry array.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn getJsonbOffset(jc: *const JsonbContainer, index: c_int) -> uint32 {
    let mut offset: uint32 = 0;
    let mut i: c_int;

    /*
     * Start offset of this entry is equal to the end offset of the previous
     * entry.  Walk backwards to the most recent entry stored as an end
     * offset, returning that offset plus any lengths in between.
     */
    i = index - 1;
    while i >= 0 {
        offset = offset.wrapping_add(JBE_OFFLENFLD(*children_of(jc).offset(i as isize)));
        if JBE_HAS_OFF(*children_of(jc).offset(i as isize)) {
            break;
        }
        i -= 1;
    }

    offset
}

/*
 * Get the length of the variable-length portion of a Jsonb node.
 * The node is identified by index within the container's JEntry array.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn getJsonbLength(jc: *const JsonbContainer, index: c_int) -> uint32 {
    let off: uint32;
    let len: uint32;

    /*
     * If the length is stored directly in the JEntry, just return it.
     * Otherwise, get the begin offset of the entry, and subtract that from
     * the stored end+1 offset.
     */
    if JBE_HAS_OFF(*children_of(jc).offset(index as isize)) {
        off = getJsonbOffset(jc, index);
        len = JBE_OFFLENFLD(*children_of(jc).offset(index as isize)).wrapping_sub(off);
    } else {
        len = JBE_OFFLENFLD(*children_of(jc).offset(index as isize));
    }

    len
}

/*
 * BT comparator worker function.  Returns an integer less than, equal to, or
 * greater than zero, indicating whether a is less than, equal to, or greater
 * than b.  Consistent with the requirements for a B-Tree operator class
 *
 * Strings are compared lexically, in contrast with other places where we use a
 * much simpler comparator logic for searching through Strings.  Since this is
 * called from B-Tree support function 1, we're careful about not leaking
 * memory here.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn compareJsonbContainers(
    a: *mut JsonbContainer,
    b: *mut JsonbContainer,
) -> c_int {
    pg_func!(compareJsonbContainers);
    let mut ita: *mut JsonbIterator;
    let mut itb: *mut JsonbIterator;
    let mut res: c_int = 0;

    ita = JsonbIteratorInit(a);
    itb = JsonbIteratorInit(b);

    /* do { ... } while (res == 0); a "continue" goes to the test */
    'dowhile: loop {
        'body: {
            let mut va = MaybeUninit::<JsonbValue>::uninit();
            let mut vb = MaybeUninit::<JsonbValue>::uninit();
            let ra: JsonbIteratorToken;
            let rb: JsonbIteratorToken;

            ra = JsonbIteratorNext(&raw mut ita, va.as_mut_ptr(), false);
            rb = JsonbIteratorNext(&raw mut itb, vb.as_mut_ptr(), false);

            let va = va.as_mut_ptr();
            let vb = vb.as_mut_ptr();

            if ra == rb {
                if ra == WJB_DONE {
                    /* Decisively equal */
                    break 'dowhile;
                }

                if ra == WJB_END_ARRAY || ra == WJB_END_OBJECT {
                    /*
                     * There is no array or object to compare at this stage of
                     * processing.  jbvArray/jbvObject values are compared
                     * initially, at the WJB_BEGIN_ARRAY and WJB_BEGIN_OBJECT
                     * tokens.
                     */
                    break 'body;
                }

                if (*va).type_ == (*vb).type_ {
                    match (*va).type_ {
                        jbvString | jbvNull | jbvNumeric | jbvBool => {
                            res = compareJsonbScalarValue(va, vb);
                        }
                        jbvArray => {
                            /*
                             * This could be a "raw scalar" pseudo array.  That's
                             * a special case here though, since we still want the
                             * general type-based comparisons to apply, and as far
                             * as we're concerned a pseudo array is just a scalar.
                             */
                            if (*va).val.array.rawScalar != (*vb).val.array.rawScalar {
                                res = if (*va).val.array.rawScalar { -1 } else { 1 };
                            }

                            /*
                             * There should be an "else" here, to prevent us from
                             * overriding the above, but we can't change the sort
                             * order now, so there is a mild anomaly that an empty
                             * top level array sorts less than null.
                             */
                            if (*va).val.array.nElems != (*vb).val.array.nElems {
                                res = if (*va).val.array.nElems > (*vb).val.array.nElems {
                                    1
                                } else {
                                    -1
                                };
                            }
                        }
                        jbvObject => {
                            if (*va).val.object.nPairs != (*vb).val.object.nPairs {
                                res = if (*va).val.object.nPairs > (*vb).val.object.nPairs {
                                    1
                                } else {
                                    -1
                                };
                            }
                        }
                        jbvBinary => {
                            elog!(ERROR, "unexpected jbvBinary value");
                        }
                        jbvDatetime => {
                            elog!(ERROR, "unexpected jbvDatetime value");
                        }
                        _ => {}
                    }
                } else {
                    /* Type-defined order */
                    res = if (*va).type_ > (*vb).type_ { 1 } else { -1 };
                }
            } else {
                /*
                 * It's not possible for one iterator to report end of array or
                 * object while the other one reports something else, because we
                 * would have detected a length mismatch when we processed the
                 * container-start tokens above.  Likewise we can't see WJB_DONE
                 * from one but not the other.  So we have two different-type
                 * containers, or a container and some scalar type, or two
                 * different scalar types.  Sort on the basis of the type code.
                 */
                Assert!(ra != WJB_DONE && ra != WJB_END_ARRAY && ra != WJB_END_OBJECT);
                Assert!(rb != WJB_DONE && rb != WJB_END_ARRAY && rb != WJB_END_OBJECT);

                Assert!((*va).type_ != (*vb).type_);
                Assert!((*va).type_ != jbvBinary);
                Assert!((*vb).type_ != jbvBinary);
                /* Type-defined order */
                res = if (*va).type_ > (*vb).type_ { 1 } else { -1 };
            }
        }
        if res == 0 {
            continue 'dowhile;
        }
        break;
    }

    while !ita.is_null() {
        let i: *mut JsonbIterator = (*ita).parent;

        pfree(ita as *mut c_void);
        ita = i;
    }
    while !itb.is_null() {
        let i: *mut JsonbIterator = (*itb).parent;

        pfree(itb as *mut c_void);
        itb = i;
    }

    res
}

/*
 * Find value in object (i.e. the "value" part of some key/value pair in an
 * object), or find a matching element if we're looking through an array.  Do
 * so on the basis of equality of the object keys only, or alternatively
 * element values only, with a caller-supplied value "key".  The "flags"
 * argument allows the caller to specify which container types are of interest.
 *
 * This exported utility function exists to facilitate various cases concerned
 * with "containment".  If asked to look through an object, the caller had
 * better pass a Jsonb String, because their keys can only be strings.
 * Otherwise, for an array, any type of JsonbValue will do.
 *
 * In order to proceed with the search, it is necessary for callers to have
 * both specified an interest in exactly one particular container type with an
 * appropriate flag, as well as having the pointed-to Jsonb container be of
 * one of those same container types at the top level. (Actually, we just do
 * whichever makes sense to save callers the trouble of figuring it out - at
 * most one can make sense, because the container either points to an array
 * (possibly a "raw scalar" pseudo array) or an object.)
 *
 * Note that we can return a jbvBinary JsonbValue if this is called on an
 * object, but we never do so on an array.  If the caller asks to look through
 * a container type that is not of the type pointed to by the container,
 * immediately fall through and return NULL.  If we cannot find the value,
 * return NULL.  Otherwise, return palloc()'d copy of value.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn findJsonbValueFromContainer(
    container: *mut JsonbContainer,
    flags: uint32,
    key: *mut JsonbValue,
) -> *mut JsonbValue {
    let children: *mut JEntry = children_of(container);
    let count: c_int = JsonContainerSize(container) as c_int;

    Assert!((flags & !((JB_FARRAY | JB_FOBJECT) as uint32)) == 0);

    /* Quick out without a palloc cycle if object/array is empty */
    if count <= 0 {
        return null_mut();
    }

    if (flags & JB_FARRAY as uint32) != 0 && JsonContainerIsArray(container) {
        let result: *mut JsonbValue = palloc_object::<JsonbValue>();
        let base_addr: *mut c_char = children.offset(count as isize) as *mut c_char;
        let mut offset: uint32 = 0;
        let mut i: c_int;

        i = 0;
        while i < count {
            fillJsonbValue(container, i, base_addr, offset, result);

            if (*key).type_ == (*result).type_ {
                if equalsJsonbScalarValue(key, result) {
                    return result;
                }
            }

            JBE_ADVANCE_OFFSET(&raw mut offset, *children.offset(i as isize));
            i += 1;
        }

        pfree(result as *mut c_void);
    } else if (flags & JB_FOBJECT as uint32) != 0 && JsonContainerIsObject(container) {
        /* Object key passed by caller must be a string */
        Assert!((*key).type_ == jbvString);

        return getKeyJsonValueFromContainer(
            container,
            (*key).val.string.val,
            (*key).val.string.len,
            null_mut(),
        );
    }

    /* Not found */
    null_mut()
}

/*
 * Find value by key in Jsonb object and fetch it into 'res', which is also
 * returned.
 *
 * 'res' can be passed in as NULL, in which case it's newly palloc'ed here.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn getKeyJsonValueFromContainer(
    container: *mut JsonbContainer,
    keyVal: *const c_char,
    keyLen: c_int,
    mut res: *mut JsonbValue,
) -> *mut JsonbValue {
    let children: *mut JEntry = children_of(container);
    let count: c_int = JsonContainerSize(container) as c_int;
    let baseAddr: *mut c_char;
    let mut stopLow: uint32;
    let mut stopHigh: uint32;

    Assert!(JsonContainerIsObject(container));

    /* Quick out without a palloc cycle if object is empty */
    if count <= 0 {
        return null_mut();
    }

    /*
     * Binary search the container. Since we know this is an object, account
     * for *Pairs* of Jentrys
     */
    baseAddr = children.offset((count * 2) as isize) as *mut c_char;
    stopLow = 0;
    stopHigh = count as uint32;
    while stopLow < stopHigh {
        let stopMiddle: uint32;
        let difference: c_int;
        let candidateVal: *const c_char;
        let candidateLen: c_int;

        stopMiddle = stopLow + (stopHigh - stopLow) / 2;

        candidateVal = baseAddr.add(getJsonbOffset(container, stopMiddle as c_int) as usize);
        candidateLen = getJsonbLength(container, stopMiddle as c_int) as c_int;

        difference = lengthCompareJsonbString(candidateVal, candidateLen, keyVal, keyLen);

        if difference == 0 {
            /* Found our key, return corresponding value */
            /* the uint32 sum is converted to int */
            let index: c_int = stopMiddle.wrapping_add(count as uint32) as c_int;

            if res.is_null() {
                res = palloc_object::<JsonbValue>();
            }

            fillJsonbValue(
                container,
                index,
                baseAddr,
                getJsonbOffset(container, index),
                res,
            );

            return res;
        } else if difference < 0 {
            stopLow = stopMiddle + 1;
        } else {
            stopHigh = stopMiddle;
        }
    }

    /* Not found */
    null_mut()
}

/*
 * Get i-th value of a Jsonb array.
 *
 * Returns palloc()'d copy of the value, or NULL if it does not exist.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn getIthJsonbValueFromContainer(
    container: *mut JsonbContainer,
    i: uint32,
) -> *mut JsonbValue {
    pg_func!(getIthJsonbValueFromContainer);
    let result: *mut JsonbValue;
    let base_addr: *mut c_char;
    let nelements: uint32;

    if !JsonContainerIsArray(container) {
        elog!(ERROR, "not a jsonb array");
    }

    nelements = JsonContainerSize(container);
    base_addr = children_of(container).add(nelements as usize) as *mut c_char;

    if i >= nelements {
        return null_mut();
    }

    result = palloc_object::<JsonbValue>();

    fillJsonbValue(
        container,
        i as c_int,
        base_addr,
        getJsonbOffset(container, i as c_int),
        result,
    );

    result
}

/*
 * A helper function to fill in a JsonbValue to represent an element of an
 * array, or a key or value of an object.
 *
 * The node's JEntry is at container->children[index], and its variable-length
 * data is at base_addr + offset.  We make the caller determine the offset
 * since in many cases the caller can amortize that work across multiple
 * children.  When it can't, it can just call getJsonbOffset().
 *
 * A nested array or object will be returned as jbvBinary, ie. it won't be
 * expanded.
 */
unsafe fn fillJsonbValue(
    container: *mut JsonbContainer,
    index: c_int,
    base_addr: *mut c_char,
    offset: uint32,
    result: *mut JsonbValue,
) {
    let entry: JEntry = *children_of(container).offset(index as isize);

    if JBE_ISNULL(entry) {
        (*result).type_ = jbvNull;
    } else if JBE_ISSTRING(entry) {
        (*result).type_ = jbvString;
        (*result).val.string.val = base_addr.add(offset as usize);
        (*result).val.string.len = getJsonbLength(container, index) as c_int;
        Assert!((*result).val.string.len >= 0);
    } else if JBE_ISNUMERIC(entry) {
        (*result).type_ = jbvNumeric;
        (*result).val.numeric = base_addr.add(INTALIGN(offset as usize)) as Numeric;
    } else if JBE_ISBOOL_TRUE(entry) {
        (*result).type_ = jbvBool;
        (*result).val.boolean = true;
    } else if JBE_ISBOOL_FALSE(entry) {
        (*result).type_ = jbvBool;
        (*result).val.boolean = false;
    } else {
        Assert!(JBE_ISCONTAINER(entry));
        (*result).type_ = jbvBinary;
        /* Remove alignment padding from data pointer and length */
        (*result).val.binary.data = base_addr.add(INTALIGN(offset as usize)) as *mut JsonbContainer;
        /* computed in uintptr_t, then converted to int */
        (*result).val.binary.len = (getJsonbLength(container, index) as usize)
            .wrapping_sub(INTALIGN(offset as usize).wrapping_sub(offset as usize))
            as c_int;
    }
}

/*
 * Push JsonbValue into JsonbInState.
 *
 * Used, for example, when parsing JSON input.
 *
 * *pstate is typically initialized to all-zeroes, except that the caller
 * may provide outcontext and/or escontext.  (escontext is ignored by this
 * function and its subroutines, however.)
 *
 * "seq" tells what is being pushed (start/end of array or object, key,
 * value, etc).  WJB_DONE is not used here, but the other values of
 * JsonbIteratorToken are.  We assume the caller passes a valid sequence
 * of values.
 *
 * The passed "jbval" is typically transient storage, such as a local variable.
 * We will copy it into the outcontext (CurrentMemoryContext by default).
 * If outcontext isn't NULL, we will also make copies of any pass-by-reference
 * scalar values.
 *
 * Only sequential tokens pertaining to non-container types should pass a
 * JsonbValue.  There is one exception -- WJB_BEGIN_ARRAY callers may pass a
 * "raw scalar" pseudo array to append it - the actual scalar should be passed
 * next and it will be added as the only member of the array.
 *
 * Values of type jbvBinary, which are rolled up arrays and objects,
 * are unpacked before being added to the result.
 *
 * At the end of construction of a JsonbValue, pstate->result will reference
 * the top-level JsonbValue object.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pushJsonbValue(
    pstate: *mut JsonbInState,
    seq: JsonbIteratorToken,
    jbval: *mut JsonbValue,
) {
    let mut it: *mut JsonbIterator;
    let mut v = MaybeUninit::<JsonbValue>::uninit();
    let mut tok: JsonbIteratorToken;
    let mut i: c_int;

    /*
     * pushJsonbValueScalar handles all cases not involving pushing a
     * container object as an ELEM or VALUE.
     */
    if jbval.is_null() || IsAJsonbScalar(jbval) || (seq != WJB_ELEM && seq != WJB_VALUE) {
        pushJsonbValueScalar(pstate, seq, jbval);
        return;
    }

    /* If an object or array is pushed, recursively push its contents */
    if (*jbval).type_ == jbvObject {
        pushJsonbValue(pstate, WJB_BEGIN_OBJECT, null_mut());
        i = 0;
        while i < (*jbval).val.object.nPairs {
            pushJsonbValue(
                pstate,
                WJB_KEY,
                &raw mut (*(*jbval).val.object.pairs.offset(i as isize)).key,
            );
            pushJsonbValue(
                pstate,
                WJB_VALUE,
                &raw mut (*(*jbval).val.object.pairs.offset(i as isize)).value,
            );
            i += 1;
        }
        pushJsonbValue(pstate, WJB_END_OBJECT, null_mut());
        return;
    }

    if (*jbval).type_ == jbvArray {
        pushJsonbValue(pstate, WJB_BEGIN_ARRAY, null_mut());
        i = 0;
        while i < (*jbval).val.array.nElems {
            pushJsonbValue(
                pstate,
                WJB_ELEM,
                (*jbval).val.array.elems.offset(i as isize),
            );
            i += 1;
        }
        pushJsonbValue(pstate, WJB_END_ARRAY, null_mut());
        return;
    }

    /* Else it must be a jbvBinary value; push its contents */
    Assert!((*jbval).type_ == jbvBinary);

    it = JsonbIteratorInit((*jbval).val.binary.data);

    /* ... with a special case for pushing a raw scalar */
    if ((*(*jbval).val.binary.data).header & JB_FSCALAR as uint32) != 0
        && !(*pstate).parseState.is_null()
    {
        tok = JsonbIteratorNext(&raw mut it, v.as_mut_ptr(), true);
        Assert!(tok == WJB_BEGIN_ARRAY);
        Assert!((*v.as_ptr()).type_ == jbvArray && (*v.as_ptr()).val.array.rawScalar);

        tok = JsonbIteratorNext(&raw mut it, v.as_mut_ptr(), true);
        Assert!(tok == WJB_ELEM);

        pushJsonbValueScalar(pstate, seq, v.as_mut_ptr());

        tok = JsonbIteratorNext(&raw mut it, v.as_mut_ptr(), true);
        Assert!(tok == WJB_END_ARRAY);
        Assert!(it.is_null());

        return;
    }

    loop {
        tok = JsonbIteratorNext(&raw mut it, v.as_mut_ptr(), false);
        if tok == WJB_DONE {
            break;
        }
        pushJsonbValueScalar(
            pstate,
            tok,
            if tok < WJB_BEGIN_ARRAY
                || (tok == WJB_BEGIN_ARRAY && (*v.as_ptr()).val.array.rawScalar)
            {
                v.as_mut_ptr()
            } else {
                null_mut()
            },
        );
    }
}

/*
 * Do the actual pushing, with only scalar or pseudo-scalar-array values
 * accepted.
 */
unsafe fn pushJsonbValueScalar(
    pstate: *mut JsonbInState,
    seq: JsonbIteratorToken,
    scalarVal: *mut JsonbValue,
) {
    pg_func!(pushJsonbValueScalar);
    let mut ppstate: *mut JsonbParseState;
    let val: *mut JsonbValue;
    let outcontext: MemoryContext;

    match seq {
        WJB_BEGIN_ARRAY => {
            Assert!(scalarVal.is_null() || (*scalarVal).val.array.rawScalar);
            ppstate = pushState(pstate);
            val = &raw mut (*ppstate).contVal;
            (*val).type_ = jbvArray;
            (*val).val.array.nElems = 0;
            (*val).val.array.rawScalar = !scalarVal.is_null() && (*scalarVal).val.array.rawScalar;
            if !scalarVal.is_null() && (*scalarVal).val.array.nElems > 0 {
                /* Assume that this array is still really a scalar */
                Assert!((*scalarVal).type_ == jbvArray);
                /* the int is converted to Size */
                (*ppstate).size = (*scalarVal).val.array.nElems as Size;
            } else {
                (*ppstate).size = 4; /* initial guess at array size */
            }
            outcontext = if !(*pstate).outcontext.is_null() {
                (*pstate).outcontext
            } else {
                CurrentMemoryContext
            };
            (*val).val.array.elems = MemoryContextAlloc(
                outcontext,
                size_of::<JsonbValue>().wrapping_mul((*ppstate).size),
            ) as *mut JsonbValue;
        }
        WJB_BEGIN_OBJECT => {
            Assert!(scalarVal.is_null());
            ppstate = pushState(pstate);
            val = &raw mut (*ppstate).contVal;
            (*val).type_ = jbvObject;
            (*val).val.object.nPairs = 0;
            (*ppstate).size = 4; /* initial guess at object size */
            outcontext = if !(*pstate).outcontext.is_null() {
                (*pstate).outcontext
            } else {
                CurrentMemoryContext
            };
            (*val).val.object.pairs = MemoryContextAlloc(
                outcontext,
                size_of::<JsonbPair>().wrapping_mul((*ppstate).size),
            ) as *mut JsonbPair;
        }
        WJB_KEY => {
            Assert!((*scalarVal).type_ == jbvString);
            appendKey(pstate, scalarVal, true);
        }
        WJB_VALUE => {
            Assert!(IsAJsonbScalar(scalarVal));
            appendValue(pstate, scalarVal, true);
        }
        WJB_ELEM => {
            Assert!(IsAJsonbScalar(scalarVal));
            appendElement(pstate, scalarVal, true);
        }
        /*
         * The C's WJB_END_OBJECT case falls through into WJB_END_ARRAY: an
         * or-pattern, with the WJB_END_OBJECT-only step under an if.
         */
        WJB_END_OBJECT | WJB_END_ARRAY => {
            if seq == WJB_END_OBJECT {
                ppstate = (*pstate).parseState;
                uniqueifyJsonbObject(
                    &raw mut (*ppstate).contVal,
                    (*ppstate).unique_keys,
                    (*ppstate).skip_nulls,
                );
                /* pg_fallthrough */
            }
            /* Steps here common to WJB_END_OBJECT case */
            Assert!(scalarVal.is_null());
            ppstate = (*pstate).parseState;
            val = &raw mut (*ppstate).contVal;

            /*
             * Pop stack and push current array/object as value in parent
             * array/object, or return it as the final result.  We don't need
             * to re-copy any scalars that are in the data structure.
             */
            ppstate = (*ppstate).next;
            (*pstate).parseState = ppstate;
            if !ppstate.is_null() {
                match (*ppstate).contVal.type_ {
                    jbvArray => {
                        appendElement(pstate, val, false);
                    }
                    jbvObject => {
                        appendValue(pstate, val, false);
                    }
                    _ => {
                        elog!(ERROR, "invalid jsonb container type");
                    }
                }
            } else {
                (*pstate).result = val;
            }
        }
        _ => {
            elog!(ERROR, "unrecognized jsonb sequential processing token");
        }
    }
}

/*
 * Push a new JsonbParseState onto the JsonbInState's stack
 *
 * As a notational convenience, the new state's address is returned.
 * The caller must initialize the new state's contVal and size fields.
 */
unsafe fn pushState(pstate: *mut JsonbInState) -> *mut JsonbParseState {
    let outcontext: MemoryContext = if !(*pstate).outcontext.is_null() {
        (*pstate).outcontext
    } else {
        CurrentMemoryContext
    };
    let ns: *mut JsonbParseState =
        MemoryContextAlloc(outcontext, size_of::<JsonbParseState>()) as *mut JsonbParseState;

    (*ns).next = (*pstate).parseState;
    /* This module never changes these fields, but callers can: */
    (*ns).unique_keys = false;
    (*ns).skip_nulls = false;

    (*pstate).parseState = ns;
    ns
}

/*
 * pushJsonbValue() worker:  Append a pair key to pstate
 */
unsafe fn appendKey(pstate: *mut JsonbInState, string: *mut JsonbValue, needCopy: bool) {
    pg_func!(appendKey);
    let ppstate: *mut JsonbParseState = (*pstate).parseState;
    let object: *mut JsonbValue = &raw mut (*ppstate).contVal;
    let pair: *mut JsonbPair;

    Assert!((*object).type_ == jbvObject);
    Assert!((*string).type_ == jbvString);

    /* nPairs is an int, converted to size_t for both comparisons */
    if (*object).val.object.nPairs as Size >= (*ppstate).size {
        if unlikely((*object).val.object.nPairs as Size >= JSONB_MAX_PAIRS()) {
            ereport!(
                ERROR,
                errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
                errmsg!(
                    "number of jsonb object pairs exceeds the maximum allowed (%zu)",
                    JSONB_MAX_PAIRS()
                )
            );
        }
        (*ppstate).size = Min((*ppstate).size.wrapping_mul(2), JSONB_MAX_PAIRS());
        (*object).val.object.pairs = repalloc(
            (*object).val.object.pairs as *mut c_void,
            size_of::<JsonbPair>().wrapping_mul((*ppstate).size),
        ) as *mut JsonbPair;
    }

    pair = (*object)
        .val
        .object
        .pairs
        .offset((*object).val.object.nPairs as isize);
    (*pair).key = *string;
    (*pair).order = (*object).val.object.nPairs as uint32;

    if needCopy {
        copyScalarSubstructure(&raw mut (*pair).key, (*pstate).outcontext);
    }
}

/*
 * pushJsonbValue() worker:  Append a pair value to pstate
 */
unsafe fn appendValue(pstate: *mut JsonbInState, scalarVal: *mut JsonbValue, needCopy: bool) {
    let object: *mut JsonbValue = &raw mut (*(*pstate).parseState).contVal;
    let pair: *mut JsonbPair;

    Assert!((*object).type_ == jbvObject);

    pair = (*object)
        .val
        .object
        .pairs
        .offset((*object).val.object.nPairs as isize);
    (*pair).value = *scalarVal;
    (*object).val.object.nPairs += 1;

    if needCopy {
        copyScalarSubstructure(&raw mut (*pair).value, (*pstate).outcontext);
    }
}

/*
 * pushJsonbValue() worker:  Append an array element to pstate
 */
unsafe fn appendElement(pstate: *mut JsonbInState, scalarVal: *mut JsonbValue, needCopy: bool) {
    pg_func!(appendElement);
    let ppstate: *mut JsonbParseState = (*pstate).parseState;
    let array: *mut JsonbValue = &raw mut (*ppstate).contVal;
    let elem: *mut JsonbValue;

    Assert!((*array).type_ == jbvArray);

    /* nElems is an int, converted to size_t for both comparisons */
    if (*array).val.array.nElems as Size >= (*ppstate).size {
        if unlikely((*array).val.array.nElems as Size >= JSONB_MAX_ELEMS()) {
            ereport!(
                ERROR,
                errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
                errmsg!(
                    "number of jsonb array elements exceeds the maximum allowed (%zu)",
                    JSONB_MAX_ELEMS()
                )
            );
        }
        (*ppstate).size = Min((*ppstate).size.wrapping_mul(2), JSONB_MAX_ELEMS());
        (*array).val.array.elems = repalloc(
            (*array).val.array.elems as *mut c_void,
            size_of::<JsonbValue>().wrapping_mul((*ppstate).size),
        ) as *mut JsonbValue;
    }

    elem = (*array)
        .val
        .array
        .elems
        .offset((*array).val.array.nElems as isize);
    *elem = *scalarVal;
    (*array).val.array.nElems += 1;

    if needCopy {
        copyScalarSubstructure(elem, (*pstate).outcontext);
    }
}

/*
 * Copy any infrastructure of a scalar JsonbValue into the outcontext,
 * adjusting the pointer(s) in *v.
 *
 * We need not deal with containers here, as the routines above ensure
 * that they are built fresh.
 */
unsafe fn copyScalarSubstructure(v: *mut JsonbValue, outcontext: MemoryContext) {
    pg_func!(copyScalarSubstructure);
    let oldcontext: MemoryContext;

    /* Nothing to do if caller did not specify an outcontext */
    if outcontext.is_null() {
        return;
    }
    match (*v).type_ {
        jbvNull | jbvBool => { /* pass-by-value, nothing to do */ }
        jbvString => {
            /* the int length is converted to Size, then to size_t */
            let buf: *mut c_char =
                MemoryContextAlloc(outcontext, (*v).val.string.len as Size) as *mut c_char;

            memcpy(
                buf as *mut c_void,
                (*v).val.string.val as *const c_void,
                (*v).val.string.len as usize,
            );
            (*v).val.string.val = buf;
        }
        jbvNumeric => {
            oldcontext = MemoryContextSwitchTo(outcontext);
            (*v).val.numeric =
                DatumGetNumeric(datumCopy(NumericGetDatum((*v).val.numeric), false, -1));
            MemoryContextSwitchTo(oldcontext);
        }
        jbvDatetime => {
            match (*v).val.datetime.typid {
                x if x == DATEOID as Oid
                    || x == TIMEOID as Oid
                    || x == TIMESTAMPOID as Oid
                    || x == TIMESTAMPTZOID as Oid =>
                { /* pass-by-value, nothing to do */ }
                x if x == TIMETZOID as Oid => {
                    /* pass-by-reference */
                    oldcontext = MemoryContextSwitchTo(outcontext);
                    (*v).val.datetime.value =
                        datumCopy((*v).val.datetime.value, false, TIMETZ_TYPLEN);
                    MemoryContextSwitchTo(oldcontext);
                }
                _ => {
                    elog!(
                        ERROR,
                        "unexpected jsonb datetime type oid %u",
                        (*v).val.datetime.typid
                    );
                }
            }
        }
        _ => {
            elog!(ERROR, "invalid jsonb scalar type");
        }
    }
}

/*
 * Given a JsonbContainer, expand to JsonbIterator to iterate over items
 * fully expanded to in-memory representation for manipulation.
 *
 * See JsonbIteratorNext() for notes on memory management.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn JsonbIteratorInit(container: *mut JsonbContainer) -> *mut JsonbIterator {
    iteratorFromContainer(container, null_mut())
}

/*
 * Get next JsonbValue while iterating
 *
 * Caller should initially pass their own, original iterator.  They may get
 * back a child iterator palloc()'d here instead.  The function can be relied
 * on to free those child iterators, lest the memory allocated for highly
 * nested objects become unreasonable, but only if callers don't end iteration
 * early (by breaking upon having found something in a search, for example).
 *
 * Callers in such a scenario, that are particularly sensitive to leaking
 * memory in a long-lived context may walk the ancestral tree from the final
 * iterator we left them with to its oldest ancestor, pfree()ing as they go.
 * They do not have to free any other memory previously allocated for iterators
 * but not accessible as direct ancestors of the iterator they're last passed
 * back.
 *
 * Returns "Jsonb sequential processing" token value.  Iterator "state"
 * reflects the current stage of the process in a less granular fashion, and is
 * mostly used here to track things internally with respect to particular
 * iterators.
 *
 * Clients of this function should not have to handle any jbvBinary values
 * (since recursive calls will deal with this), provided skipNested is false.
 * It is our job to expand the jbvBinary representation without bothering them
 * with it.  However, clients should not take it upon themselves to touch array
 * or Object element/pair buffers, since their element/pair pointers are
 * garbage.
 *
 * *val is not meaningful when the result is WJB_DONE, WJB_END_ARRAY or
 * WJB_END_OBJECT.  However, we set val->type = jbvNull in those cases,
 * so that callers may assume that val->type is always well-defined.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn JsonbIteratorNext(
    it: *mut *mut JsonbIterator,
    val: *mut JsonbValue,
    skipNested: bool,
) -> JsonbIteratorToken {
    pg_func!(JsonbIteratorNext);
    if (*it).is_null() {
        (*val).type_ = jbvNull;
        return WJB_DONE;
    }

    /*
     * When stepping into a nested container, we jump back here to start
     * processing the child. We will not recurse further in one call, because
     * processing the child will always begin in JBI_ARRAY_START or
     * JBI_OBJECT_START state.
     */
    /* recurse: */
    'recurse: loop {
        match (**it).state {
            JBI_ARRAY_START => {
                /* Set v to array on first array call */
                (*val).type_ = jbvArray;
                (*val).val.array.nElems = (**it).nElems as c_int;

                /*
                 * v->val.array.elems is not actually set, because we aren't doing
                 * a full conversion
                 */
                (*val).val.array.rawScalar = (**it).isScalar;
                (**it).curIndex = 0;
                (**it).curDataOffset = 0;
                (**it).curValueOffset = 0; /* not actually used */
                /* Set state for next call */
                (**it).state = JBI_ARRAY_ELEM;
                return WJB_BEGIN_ARRAY;
            }

            JBI_ARRAY_ELEM => {
                /* curIndex is an int, converted to uint32 */
                if (**it).curIndex as uint32 >= (**it).nElems {
                    /*
                     * All elements within array already processed.  Report this
                     * to caller, and give it back original parent iterator (which
                     * independently tracks iteration progress at its level of
                     * nesting).
                     */
                    *it = freeAndGetParent(*it);
                    (*val).type_ = jbvNull;
                    return WJB_END_ARRAY;
                }

                fillJsonbValue(
                    (**it).container,
                    (**it).curIndex,
                    (**it).dataProper,
                    (**it).curDataOffset,
                    val,
                );

                JBE_ADVANCE_OFFSET(
                    &raw mut (**it).curDataOffset,
                    *(**it).children.offset((**it).curIndex as isize),
                );
                (**it).curIndex += 1;

                if !IsAJsonbScalar(val) && !skipNested {
                    /* Recurse into container. */
                    *it = iteratorFromContainer((*val).val.binary.data, *it);
                    continue 'recurse;
                } else {
                    /*
                     * Scalar item in array, or a container and caller didn't want
                     * us to recurse into it.
                     */
                    return WJB_ELEM;
                }
            }

            JBI_OBJECT_START => {
                /* Set v to object on first object call */
                (*val).type_ = jbvObject;
                (*val).val.object.nPairs = (**it).nElems as c_int;

                /*
                 * v->val.object.pairs is not actually set, because we aren't
                 * doing a full conversion
                 */
                (**it).curIndex = 0;
                (**it).curDataOffset = 0;
                (**it).curValueOffset = getJsonbOffset((**it).container, (**it).nElems as c_int);
                /* Set state for next call */
                (**it).state = JBI_OBJECT_KEY;
                return WJB_BEGIN_OBJECT;
            }

            JBI_OBJECT_KEY => {
                /* curIndex is an int, converted to uint32 */
                if (**it).curIndex as uint32 >= (**it).nElems {
                    /*
                     * All pairs within object already processed.  Report this to
                     * caller, and give it back original containing iterator
                     * (which independently tracks iteration progress at its level
                     * of nesting).
                     */
                    *it = freeAndGetParent(*it);
                    (*val).type_ = jbvNull;
                    return WJB_END_OBJECT;
                } else {
                    /* Return key of a key/value pair.  */
                    fillJsonbValue(
                        (**it).container,
                        (**it).curIndex,
                        (**it).dataProper,
                        (**it).curDataOffset,
                        val,
                    );
                    if (*val).type_ != jbvString {
                        elog!(ERROR, "unexpected jsonb type as object key");
                    }

                    /* Set state for next call */
                    (**it).state = JBI_OBJECT_VALUE;
                    return WJB_KEY;
                }
            }

            JBI_OBJECT_VALUE => {
                /* Set state for next call */
                (**it).state = JBI_OBJECT_KEY;

                /* the int + uint32 sum is a uint32, converted to int */
                fillJsonbValue(
                    (**it).container,
                    ((**it).curIndex as uint32).wrapping_add((**it).nElems) as c_int,
                    (**it).dataProper,
                    (**it).curValueOffset,
                    val,
                );

                JBE_ADVANCE_OFFSET(
                    &raw mut (**it).curDataOffset,
                    *(**it).children.offset((**it).curIndex as isize),
                );
                JBE_ADVANCE_OFFSET(
                    &raw mut (**it).curValueOffset,
                    *(**it)
                        .children
                        .add(((**it).curIndex as uint32).wrapping_add((**it).nElems) as usize),
                );
                (**it).curIndex += 1;

                /*
                 * Value may be a container, in which case we recurse with new,
                 * child iterator (unless the caller asked not to, by passing
                 * skipNested).
                 */
                if !IsAJsonbScalar(val) && !skipNested {
                    *it = iteratorFromContainer((*val).val.binary.data, *it);
                    continue 'recurse;
                } else {
                    return WJB_VALUE;
                }
            }
            _ => {}
        }
        break;
    }

    elog!(ERROR, "invalid jsonb iterator state");
    /* satisfy compilers that don't know that elog(ERROR) doesn't return */
    /* (in Rust elog!(ERROR) has type !, so the C's two dead lines are omitted) */
}

/*
 * Initialize an iterator for iterating all elements in a container.
 */
unsafe fn iteratorFromContainer(
    container: *mut JsonbContainer,
    parent: *mut JsonbIterator,
) -> *mut JsonbIterator {
    pg_func!(iteratorFromContainer);
    let it: *mut JsonbIterator;

    it = palloc0_object::<JsonbIterator>();
    (*it).container = container;
    (*it).parent = parent;
    (*it).nElems = JsonContainerSize(container);

    /* Array starts just after header */
    (*it).children = children_of(container);

    match (*container).header & (JB_FARRAY | JB_FOBJECT) as uint32 {
        x if x == JB_FARRAY as uint32 => {
            /* the uint32 count is converted to size_t */
            (*it).dataProper = ((*it).children as *mut c_char)
                .add(((*it).nElems as usize).wrapping_mul(size_of::<JEntry>()));
            (*it).isScalar = JsonContainerIsScalar(container);
            /* This is either a "raw scalar", or an array */
            Assert!(!(*it).isScalar || (*it).nElems == 1);

            (*it).state = JBI_ARRAY_START;
        }

        x if x == JB_FOBJECT as uint32 => {
            (*it).dataProper = ((*it).children as *mut c_char).add(
                ((*it).nElems as usize)
                    .wrapping_mul(size_of::<JEntry>())
                    .wrapping_mul(2),
            );
            (*it).state = JBI_OBJECT_START;
        }

        _ => {
            elog!(ERROR, "unknown type of jsonb container");
        }
    }

    it
}

/*
 * JsonbIteratorNext() worker:	Return parent, while freeing memory for current
 * iterator
 */
unsafe fn freeAndGetParent(it: *mut JsonbIterator) -> *mut JsonbIterator {
    let v: *mut JsonbIterator = (*it).parent;

    pfree(it as *mut c_void);
    v
}

/*
 * Worker for "contains" operator's function
 *
 * Formally speaking, containment is top-down, unordered subtree isomorphism.
 *
 * Takes iterators that belong to some container type.  These iterators
 * "belong" to those values in the sense that they've just been initialized in
 * respect of them by the caller (perhaps in a nested fashion).
 *
 * "val" is lhs Jsonb, and mContained is rhs Jsonb when called from top level.
 * We determine if mContained is contained within val.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn JsonbDeepContains(
    val: *mut *mut JsonbIterator,
    mContained: *mut *mut JsonbIterator,
) -> bool {
    pg_func!(JsonbDeepContains);
    let mut vval_ = MaybeUninit::<JsonbValue>::uninit();
    let mut vcontained_ = MaybeUninit::<JsonbValue>::uninit();
    let vval: *mut JsonbValue = vval_.as_mut_ptr();
    let vcontained: *mut JsonbValue = vcontained_.as_mut_ptr();
    let rval: JsonbIteratorToken;
    let mut rcont: JsonbIteratorToken;

    /*
     * Guard against stack overflow due to overly complex Jsonb.
     *
     * Functions called here independently take this precaution, but that
     * might not be sufficient since this is also a recursive function.
     */
    check_stack_depth();

    rval = JsonbIteratorNext(val, vval, false);
    rcont = JsonbIteratorNext(mContained, vcontained, false);

    if rval != rcont {
        /*
         * The differing return values can immediately be taken as indicating
         * two differing container types at this nesting level, which is
         * sufficient reason to give up entirely (but it should be the case
         * that they're both some container type).
         */
        Assert!(rval == WJB_BEGIN_OBJECT || rval == WJB_BEGIN_ARRAY);
        Assert!(rcont == WJB_BEGIN_OBJECT || rcont == WJB_BEGIN_ARRAY);
        return false;
    } else if rcont == WJB_BEGIN_OBJECT {
        Assert!((*vval).type_ == jbvObject);
        Assert!((*vcontained).type_ == jbvObject);

        /*
         * If the lhs has fewer pairs than the rhs, it can't possibly contain
         * the rhs.  (This conclusion is safe only because we de-duplicate
         * keys in all Jsonb objects; thus there can be no corresponding
         * optimization in the array case.)  The case probably won't arise
         * often, but since it's such a cheap check we may as well make it.
         */
        if (*vval).val.object.nPairs < (*vcontained).val.object.nPairs {
            return false;
        }

        /* Work through rhs "is it contained within?" object */
        loop {
            let lhsVal: *mut JsonbValue; /* lhsVal is from pair in lhs object */
            let mut lhsValBuf = MaybeUninit::<JsonbValue>::uninit();

            rcont = JsonbIteratorNext(mContained, vcontained, false);

            /*
             * When we get through caller's rhs "is it contained within?"
             * object without failing to find one of its values, it's
             * contained.
             */
            if rcont == WJB_END_OBJECT {
                return true;
            }

            Assert!(rcont == WJB_KEY);
            Assert!((*vcontained).type_ == jbvString);

            /* First, find value by key... */
            lhsVal = getKeyJsonValueFromContainer(
                (**val).container,
                (*vcontained).val.string.val,
                (*vcontained).val.string.len,
                lhsValBuf.as_mut_ptr(),
            );
            if lhsVal.is_null() {
                return false;
            }

            /*
             * ...at this stage it is apparent that there is at least a key
             * match for this rhs pair.
             */
            rcont = JsonbIteratorNext(mContained, vcontained, true);

            Assert!(rcont == WJB_VALUE);

            /*
             * Compare rhs pair's value with lhs pair's value just found using
             * key
             */
            if (*lhsVal).type_ != (*vcontained).type_ {
                return false;
            } else if IsAJsonbScalar(lhsVal) {
                if !equalsJsonbScalarValue(lhsVal, vcontained) {
                    return false;
                }
            } else {
                /* Nested container value (object or array) */
                let mut nestval: *mut JsonbIterator;
                let mut nestContained: *mut JsonbIterator;

                Assert!((*lhsVal).type_ == jbvBinary);
                Assert!((*vcontained).type_ == jbvBinary);

                nestval = JsonbIteratorInit((*lhsVal).val.binary.data);
                nestContained = JsonbIteratorInit((*vcontained).val.binary.data);

                /*
                 * Match "value" side of rhs datum object's pair recursively.
                 * It's a nested structure.
                 *
                 * Note that nesting still has to "match up" at the right
                 * nesting sub-levels.  However, there need only be zero or
                 * more matching pairs (or elements) at each nesting level
                 * (provided the *rhs* pairs/elements *all* match on each
                 * level), which enables searching nested structures for a
                 * single String or other primitive type sub-datum quite
                 * effectively (provided the user constructed the rhs nested
                 * structure such that we "know where to look").
                 *
                 * In other words, the mapping of container nodes in the rhs
                 * "vcontained" Jsonb to internal nodes on the lhs is
                 * injective, and parent-child edges on the rhs must be mapped
                 * to parent-child edges on the lhs to satisfy the condition
                 * of containment (plus of course the mapped nodes must be
                 * equal).
                 */
                if !JsonbDeepContains(&raw mut nestval, &raw mut nestContained) {
                    return false;
                }
            }
        }
    } else if rcont == WJB_BEGIN_ARRAY {
        let mut lhsConts: *mut JsonbValue = null_mut();
        let mut nLhsElems: uint32 = (*vval).val.array.nElems as uint32;

        Assert!((*vval).type_ == jbvArray);
        Assert!((*vcontained).type_ == jbvArray);

        /*
         * Handle distinction between "raw scalar" pseudo arrays, and real
         * arrays.
         *
         * A raw scalar may contain another raw scalar, and an array may
         * contain a raw scalar, but a raw scalar may not contain an array. We
         * don't do something like this for the object case, since objects can
         * only contain pairs, never raw scalars (a pair is represented by an
         * rhs object argument with a single contained pair).
         */
        if (*vval).val.array.rawScalar && !(*vcontained).val.array.rawScalar {
            return false;
        }

        /* Work through rhs "is it contained within?" array */
        loop {
            rcont = JsonbIteratorNext(mContained, vcontained, true);

            /*
             * When we get through caller's rhs "is it contained within?"
             * array without failing to find one of its values, it's
             * contained.
             */
            if rcont == WJB_END_ARRAY {
                return true;
            }

            Assert!(rcont == WJB_ELEM);

            if IsAJsonbScalar(vcontained) {
                if findJsonbValueFromContainer((**val).container, JB_FARRAY as uint32, vcontained)
                    .is_null()
                {
                    return false;
                }
            } else {
                let mut i: uint32;

                /*
                 * If this is first container found in rhs array (at this
                 * depth), initialize temp lhs array of containers
                 */
                if lhsConts.is_null() {
                    let mut j: uint32 = 0;

                    /* Make room for all possible values */
                    lhsConts = palloc_array::<JsonbValue>(nLhsElems as Size);

                    i = 0;
                    while i < nLhsElems {
                        /* Store all lhs elements in temp array */
                        rcont = JsonbIteratorNext(val, vval, true);
                        Assert!(rcont == WJB_ELEM);

                        if (*vval).type_ == jbvBinary {
                            *lhsConts.add(j as usize) = *vval;
                            j += 1;
                        }
                        i += 1;
                    }

                    /* No container elements in temp array, so give up now */
                    if j == 0 {
                        return false;
                    }

                    /* We may have only partially filled array */
                    nLhsElems = j;
                }

                /* XXX: Nested array containment is O(N^2) */
                i = 0;
                while i < nLhsElems {
                    /* Nested container value (object or array) */
                    let mut nestval: *mut JsonbIterator;
                    let mut nestContained: *mut JsonbIterator;
                    let contains: bool;

                    nestval = JsonbIteratorInit((*lhsConts.add(i as usize)).val.binary.data);
                    nestContained = JsonbIteratorInit((*vcontained).val.binary.data);

                    contains = JsonbDeepContains(&raw mut nestval, &raw mut nestContained);

                    if !nestval.is_null() {
                        pfree(nestval as *mut c_void);
                    }
                    if !nestContained.is_null() {
                        pfree(nestContained as *mut c_void);
                    }
                    if contains {
                        break;
                    }
                    i += 1;
                }

                /*
                 * Report rhs container value is not contained if couldn't
                 * match rhs container to *some* lhs cont
                 */
                if i == nLhsElems {
                    return false;
                }
            }
        }
    } else {
        elog!(ERROR, "invalid jsonb container type");
    }

    /*
     * The C ends with
     *     elog(ERROR, "unexpectedly fell off end of jsonb container");
     *     return false;
     * Every branch above returns or reports an error and both loops are
     * endless, so the C cannot reach it either; Rust rejects it as
     * unreachable code.
     */
}

/*
 * Hash a JsonbValue scalar value, mixing the hash value into an existing
 * hash provided by the caller.
 *
 * Some callers may wish to independently XOR in JB_FOBJECT and JB_FARRAY
 * flags.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn JsonbHashScalarValue(scalarVal: *const JsonbValue, hash: *mut uint32) {
    pg_func!(JsonbHashScalarValue);
    let tmp: uint32;

    /* Compute hash value for scalarVal */
    match (*scalarVal).type_ {
        jbvNull => {
            tmp = 0x01;
        }
        jbvString => {
            tmp = DatumGetUInt32(hash_any(
                (*scalarVal).val.string.val as *const c_uchar,
                (*scalarVal).val.string.len,
            ));
        }
        jbvNumeric => {
            /* Must hash equal numerics to equal hash codes */
            tmp = DatumGetUInt32(DirectFunctionCall1(
                hash_numeric,
                NumericGetDatum((*scalarVal).val.numeric),
            ));
        }
        jbvBool => {
            tmp = if (*scalarVal).val.boolean { 0x02 } else { 0x04 };
        }
        _ => {
            elog!(ERROR, "invalid jsonb scalar type");
            /* tmp = 0;  keep compiler quiet: dead after elog(ERROR) */
        }
    }

    /*
     * Combine hash values of successive keys, values and elements by rotating
     * the previous value left 1 bit, then XOR'ing in the new
     * key/value/element's hash value.
     */
    *hash = pg_rotate_left32(*hash, 1);
    *hash ^= tmp;
}

/*
 * Hash a value to a 64-bit value, with a seed. Otherwise, similar to
 * JsonbHashScalarValue.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn JsonbHashScalarValueExtended(
    scalarVal: *const JsonbValue,
    hash: *mut uint64,
    seed: uint64,
) {
    pg_func!(JsonbHashScalarValueExtended);
    let tmp: uint64;

    match (*scalarVal).type_ {
        jbvNull => {
            tmp = seed.wrapping_add(0x01);
        }
        jbvString => {
            tmp = DatumGetUInt64(hash_any_extended(
                (*scalarVal).val.string.val as *const c_uchar,
                (*scalarVal).val.string.len,
                seed,
            ));
        }
        jbvNumeric => {
            tmp = DatumGetUInt64(DirectFunctionCall2(
                hash_numeric_extended,
                NumericGetDatum((*scalarVal).val.numeric),
                UInt64GetDatum(seed),
            ));
        }
        jbvBool => {
            if seed != 0 {
                tmp = DatumGetUInt64(DirectFunctionCall2(
                    hashcharextended,
                    BoolGetDatum((*scalarVal).val.boolean),
                    UInt64GetDatum(seed),
                ));
            } else {
                tmp = if (*scalarVal).val.boolean { 0x02 } else { 0x04 };
            }
        }
        _ => {
            elog!(ERROR, "invalid jsonb scalar type");
        }
    }

    *hash = ROTATE_HIGH_AND_LOW_32BITS(*hash);
    *hash ^= tmp;
}

/*
 * Are two scalar JsonbValues of the same type a and b equal?
 */
unsafe fn equalsJsonbScalarValue(a: *mut JsonbValue, b: *mut JsonbValue) -> bool {
    pg_func!(equalsJsonbScalarValue);
    if (*a).type_ == (*b).type_ {
        match (*a).type_ {
            jbvNull => {
                return true;
            }
            jbvString => {
                return lengthCompareJsonbStringValue(a as *const c_void, b as *const c_void) == 0;
            }
            jbvNumeric => {
                return DatumGetBool(DirectFunctionCall2(
                    numeric_eq,
                    PointerGetDatum((*a).val.numeric),
                    PointerGetDatum((*b).val.numeric),
                ));
            }
            jbvBool => {
                return (*a).val.boolean == (*b).val.boolean;
            }

            _ => {
                elog!(ERROR, "invalid jsonb scalar type");
            }
        }
    }
    elog!(ERROR, "jsonb scalar type mismatch");
    /* return false;  dead after elog(ERROR) */
}

/*
 * Compare two scalar JsonbValues, returning -1, 0, or 1.
 *
 * Strings are compared using the default collation.  Used by B-tree
 * operators, where a lexical sort order is generally expected.
 */
unsafe fn compareJsonbScalarValue(a: *mut JsonbValue, b: *mut JsonbValue) -> c_int {
    pg_func!(compareJsonbScalarValue);
    if (*a).type_ == (*b).type_ {
        match (*a).type_ {
            jbvNull => {
                return 0;
            }
            jbvString => {
                return varstr_cmp(
                    (*a).val.string.val,
                    (*a).val.string.len,
                    (*b).val.string.val,
                    (*b).val.string.len,
                    DEFAULT_COLLATION_OID as Oid,
                );
            }
            jbvNumeric => {
                return DatumGetInt32(DirectFunctionCall2(
                    numeric_cmp,
                    PointerGetDatum((*a).val.numeric),
                    PointerGetDatum((*b).val.numeric),
                ));
            }
            jbvBool => {
                if (*a).val.boolean == (*b).val.boolean {
                    return 0;
                } else if (*a).val.boolean > (*b).val.boolean {
                    return 1;
                } else {
                    return -1;
                }
            }
            _ => {
                elog!(ERROR, "invalid jsonb scalar type");
            }
        }
    }
    elog!(ERROR, "jsonb scalar type mismatch");
    /* return -1;  dead after elog(ERROR) */
}

/*
 * Functions for manipulating the resizable buffer used by convertJsonb and
 * its subroutines.
 */

/*
 * Reserve 'len' bytes, at the end of the buffer, enlarging it if necessary.
 * Returns the offset to the reserved area. The caller is expected to fill
 * the reserved area later with copyToBuffer().
 */
unsafe fn reserveFromBuffer(buffer: StringInfo, len: c_int) -> c_int {
    let offset: c_int;

    /* Make more room if needed */
    enlargeStringInfo(buffer, len);

    /* remember current offset */
    offset = (*buffer).len;

    /* reserve the space */
    (*buffer).len = (*buffer).len.wrapping_add(len);

    /*
     * Keep a trailing null in place, even though it's not useful for us; it
     * seems best to preserve the invariants of StringInfos.
     */
    *(*buffer).data.offset((*buffer).len as isize) = b'\0' as c_char;

    offset
}

/*
 * Copy 'len' bytes to a previously reserved area in buffer.
 */
unsafe fn copyToBuffer(buffer: StringInfo, offset: c_int, data: *const c_void, len: c_int) {
    memcpy(
        (*buffer).data.offset(offset as isize) as *mut c_void,
        data,
        len as usize,
    );
}

/*
 * A shorthand for reserveFromBuffer + copyToBuffer.
 */
unsafe fn appendToBuffer(buffer: StringInfo, data: *const c_void, len: c_int) {
    let offset: c_int;

    offset = reserveFromBuffer(buffer, len);
    copyToBuffer(buffer, offset, data, len);
}

/*
 * Append padding, so that the length of the StringInfo is int-aligned.
 * Returns the number of padding bytes appended.
 */
unsafe fn padBufferToInt(buffer: StringInfo) -> c_short {
    let padlen: c_int;
    let mut p: c_int;
    let offset: c_int;

    /* computed in uintptr_t, then converted to int */
    padlen = INTALIGN((*buffer).len as usize).wrapping_sub((*buffer).len as usize) as c_int;

    offset = reserveFromBuffer(buffer, padlen);

    /* padlen must be small, so this is probably faster than a memset */
    p = 0;
    while p < padlen {
        *(*buffer).data.offset((offset + p) as isize) = b'\0' as c_char;
        p += 1;
    }

    padlen as c_short
}

/*
 * Given a JsonbValue, convert to Jsonb. The result is palloc'd.
 */
unsafe fn convertToJsonb(val: *mut JsonbValue) -> *mut Jsonb {
    let mut buffer = MaybeUninit::<StringInfoData>::uninit();
    let buffer: StringInfo = buffer.as_mut_ptr();
    let mut jentry: JEntry = 0;
    let res: *mut Jsonb;

    /* Should not already have binary representation */
    Assert!((*val).type_ != jbvBinary);

    /* Allocate an output buffer. It will be enlarged as needed */
    initStringInfo(buffer);

    /* Make room for the varlena header */
    reserveFromBuffer(buffer, VARHDRSZ);

    convertJsonbValue(buffer, &raw mut jentry, val, 0);

    /*
     * Note: the JEntry of the root is discarded. Therefore the root
     * JsonbContainer struct must contain enough information to tell what kind
     * of value it is.
     */

    res = (*buffer).data as *mut Jsonb;

    SET_VARSIZE(res, (*buffer).len as Size);

    res
}

/*
 * Subroutine of convertJsonb: serialize a single JsonbValue into buffer.
 *
 * The JEntry header for this node is returned in *header.  It is filled in
 * with the length of this value and appropriate type bits.  If we wish to
 * store an end offset rather than a length, it is the caller's responsibility
 * to adjust for that.
 *
 * If the value is an array or an object, this recurses. 'level' is only used
 * for debugging purposes.
 */
unsafe fn convertJsonbValue(
    buffer: StringInfo,
    header: *mut JEntry,
    val: *mut JsonbValue,
    level: c_int,
) {
    pg_func!(convertJsonbValue);
    check_stack_depth();

    if val.is_null() {
        return;
    }

    /*
     * A JsonbValue passed as val should never have a type of jbvBinary, and
     * neither should any of its sub-components. Those values will be produced
     * by convertJsonbArray and convertJsonbObject, the results of which will
     * not be passed back to this function as an argument.
     */

    if IsAJsonbScalar(val) {
        convertJsonbScalar(buffer, header, val);
    } else if (*val).type_ == jbvArray {
        convertJsonbArray(buffer, header, val, level);
    } else if (*val).type_ == jbvObject {
        convertJsonbObject(buffer, header, val, level);
    } else {
        elog!(ERROR, "unknown type of jsonb container to convert");
    }
}

unsafe fn convertJsonbArray(
    buffer: StringInfo,
    header: *mut JEntry,
    val: *mut JsonbValue,
    level: c_int,
) {
    pg_func!(convertJsonbArray);
    let base_offset: c_int;
    let mut jentry_offset: c_int;
    let mut i: c_int;
    let mut totallen: c_int;
    let mut containerhead: uint32;
    let nElems: c_int = (*val).val.array.nElems;

    /* Remember where in the buffer this array starts. */
    base_offset = (*buffer).len;

    /* Align to 4-byte boundary (any padding counts as part of my data) */
    padBufferToInt(buffer);

    /*
     * Construct the header Jentry and store it in the beginning of the
     * variable-length payload.
     */
    containerhead = (nElems | JB_FARRAY) as uint32;
    if (*val).val.array.rawScalar {
        Assert!(nElems == 1);
        Assert!(level == 0);
        containerhead |= JB_FSCALAR as uint32;
    }

    appendToBuffer(
        buffer,
        &raw const containerhead as *const c_void,
        size_of::<uint32>() as c_int,
    );

    /* Reserve space for the JEntries of the elements. */
    /* computed in size_t, then converted to int */
    jentry_offset = reserveFromBuffer(
        buffer,
        size_of::<JEntry>().wrapping_mul(nElems as Size) as c_int,
    );

    totallen = 0;
    i = 0;
    while i < nElems {
        let elem: *mut JsonbValue = (*val).val.array.elems.offset(i as isize);
        let len: c_int;
        let mut meta: JEntry = 0;

        /*
         * Convert element, producing a JEntry and appending its
         * variable-length data to buffer
         */
        convertJsonbValue(buffer, &raw mut meta, elem, level + 1);

        len = JBE_OFFLENFLD(meta) as c_int;
        totallen = totallen.wrapping_add(len);

        /*
         * Bail out if total variable-length data exceeds what will fit in a
         * JEntry length field.  We check this in each iteration, not just
         * once at the end, to forestall possible integer overflow.
         */
        if totallen > JENTRY_OFFLENMASK {
            ereport!(
                ERROR,
                errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
                errmsg!(
                    "total size of jsonb array elements exceeds the maximum of %d bytes",
                    JENTRY_OFFLENMASK
                )
            );
        }

        /*
         * Convert each JB_OFFSET_STRIDE'th length to an offset.
         */
        if (i % JB_OFFSET_STRIDE) == 0 {
            meta = (meta & JENTRY_TYPEMASK as uint32) | totallen as uint32 | JENTRY_HAS_OFF;
        }

        copyToBuffer(
            buffer,
            jentry_offset,
            &raw const meta as *const c_void,
            size_of::<JEntry>() as c_int,
        );
        /* computed in size_t, then converted to int */
        jentry_offset = (jentry_offset as Size).wrapping_add(size_of::<JEntry>()) as c_int;
        i += 1;
    }

    /* Total data size is everything we've appended to buffer */
    totallen = (*buffer).len.wrapping_sub(base_offset);

    /* Check length again, since we didn't include the metadata above */
    if totallen > JENTRY_OFFLENMASK {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
            errmsg!(
                "total size of jsonb array elements exceeds the maximum of %d bytes",
                JENTRY_OFFLENMASK
            )
        );
    }

    /* Initialize the header of this node in the container's JEntry array */
    *header = (JENTRY_ISCONTAINER | totallen) as JEntry;
}

unsafe fn convertJsonbObject(
    buffer: StringInfo,
    header: *mut JEntry,
    val: *mut JsonbValue,
    level: c_int,
) {
    pg_func!(convertJsonbObject);
    let base_offset: c_int;
    let mut jentry_offset: c_int;
    let mut i: c_int;
    let mut totallen: c_int;
    let containerheader: uint32;
    let nPairs: c_int = (*val).val.object.nPairs;

    /* Remember where in the buffer this object starts. */
    base_offset = (*buffer).len;

    /* Align to 4-byte boundary (any padding counts as part of my data) */
    padBufferToInt(buffer);

    /*
     * Construct the header Jentry and store it in the beginning of the
     * variable-length payload.
     */
    containerheader = (nPairs | JB_FOBJECT) as uint32;
    appendToBuffer(
        buffer,
        &raw const containerheader as *const c_void,
        size_of::<uint32>() as c_int,
    );

    /* Reserve space for the JEntries of the keys and values. */
    /* computed in size_t, then converted to int */
    jentry_offset = reserveFromBuffer(
        buffer,
        size_of::<JEntry>()
            .wrapping_mul(nPairs as Size)
            .wrapping_mul(2) as c_int,
    );

    /*
     * Iterate over the keys, then over the values, since that is the ordering
     * we want in the on-disk representation.
     */
    totallen = 0;
    i = 0;
    while i < nPairs {
        let pair: *mut JsonbPair = (*val).val.object.pairs.offset(i as isize);
        let len: c_int;
        let mut meta: JEntry = 0;

        /*
         * Convert key, producing a JEntry and appending its variable-length
         * data to buffer
         */
        convertJsonbScalar(buffer, &raw mut meta, &raw mut (*pair).key);

        len = JBE_OFFLENFLD(meta) as c_int;
        totallen = totallen.wrapping_add(len);

        /*
         * Bail out if total variable-length data exceeds what will fit in a
         * JEntry length field.  We check this in each iteration, not just
         * once at the end, to forestall possible integer overflow.
         */
        if totallen > JENTRY_OFFLENMASK {
            ereport!(
                ERROR,
                errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
                errmsg!(
                    "total size of jsonb object elements exceeds the maximum of %d bytes",
                    JENTRY_OFFLENMASK
                )
            );
        }

        /*
         * Convert each JB_OFFSET_STRIDE'th length to an offset.
         */
        if (i % JB_OFFSET_STRIDE) == 0 {
            meta = (meta & JENTRY_TYPEMASK as uint32) | totallen as uint32 | JENTRY_HAS_OFF;
        }

        copyToBuffer(
            buffer,
            jentry_offset,
            &raw const meta as *const c_void,
            size_of::<JEntry>() as c_int,
        );
        /* computed in size_t, then converted to int */
        jentry_offset = (jentry_offset as Size).wrapping_add(size_of::<JEntry>()) as c_int;
        i += 1;
    }
    i = 0;
    while i < nPairs {
        let pair: *mut JsonbPair = (*val).val.object.pairs.offset(i as isize);
        let len: c_int;
        let mut meta: JEntry = 0;

        /*
         * Convert value, producing a JEntry and appending its variable-length
         * data to buffer
         */
        convertJsonbValue(buffer, &raw mut meta, &raw mut (*pair).value, level + 1);

        len = JBE_OFFLENFLD(meta) as c_int;
        totallen = totallen.wrapping_add(len);

        /*
         * Bail out if total variable-length data exceeds what will fit in a
         * JEntry length field.  We check this in each iteration, not just
         * once at the end, to forestall possible integer overflow.
         */
        if totallen > JENTRY_OFFLENMASK {
            ereport!(
                ERROR,
                errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
                errmsg!(
                    "total size of jsonb object elements exceeds the maximum of %d bytes",
                    JENTRY_OFFLENMASK
                )
            );
        }

        /*
         * Convert each JB_OFFSET_STRIDE'th length to an offset.
         */
        if ((i + nPairs) % JB_OFFSET_STRIDE) == 0 {
            meta = (meta & JENTRY_TYPEMASK as uint32) | totallen as uint32 | JENTRY_HAS_OFF;
        }

        copyToBuffer(
            buffer,
            jentry_offset,
            &raw const meta as *const c_void,
            size_of::<JEntry>() as c_int,
        );
        /* computed in size_t, then converted to int */
        jentry_offset = (jentry_offset as Size).wrapping_add(size_of::<JEntry>()) as c_int;
        i += 1;
    }

    /* Total data size is everything we've appended to buffer */
    totallen = (*buffer).len.wrapping_sub(base_offset);

    /* Check length again, since we didn't include the metadata above */
    if totallen > JENTRY_OFFLENMASK {
        ereport!(
            ERROR,
            errcode(ERRCODE_PROGRAM_LIMIT_EXCEEDED),
            errmsg!(
                "total size of jsonb object elements exceeds the maximum of %d bytes",
                JENTRY_OFFLENMASK
            )
        );
    }

    /* Initialize the header of this node in the container's JEntry array */
    *header = (JENTRY_ISCONTAINER | totallen) as JEntry;
}

unsafe fn convertJsonbScalar(buffer: StringInfo, header: *mut JEntry, scalarVal: *mut JsonbValue) {
    pg_func!(convertJsonbScalar);
    let numlen: c_int;
    let padlen: c_short;

    match (*scalarVal).type_ {
        jbvNull => {
            *header = JENTRY_ISNULL as JEntry;
        }

        jbvString => {
            appendToBuffer(
                buffer,
                (*scalarVal).val.string.val as *const c_void,
                (*scalarVal).val.string.len,
            );

            *header = (*scalarVal).val.string.len as JEntry;
        }

        jbvNumeric => {
            /* the size_t is converted to int */
            numlen = VARSIZE_ANY((*scalarVal).val.numeric) as c_int;
            padlen = padBufferToInt(buffer);

            appendToBuffer(buffer, (*scalarVal).val.numeric as *const c_void, numlen);

            /* short + int is an int */
            *header = (JENTRY_ISNUMERIC | (padlen as c_int).wrapping_add(numlen)) as JEntry;
        }

        jbvBool => {
            *header = if (*scalarVal).val.boolean {
                JENTRY_ISBOOL_TRUE as JEntry
            } else {
                JENTRY_ISBOOL_FALSE as JEntry
            };
        }

        jbvDatetime => {
            /* uninitialized in C; JsonEncodeDateTime writes a terminated string */
            let mut buf: [c_char; (MAXDATELEN + 1) as usize] = [0; (MAXDATELEN + 1) as usize];
            let len: usize;

            JsonEncodeDateTime(
                buf.as_mut_ptr(),
                (*scalarVal).val.datetime.value,
                (*scalarVal).val.datetime.typid,
                &raw const (*scalarVal).val.datetime.tz,
            );
            len = strlen(buf.as_ptr());
            /* the size_t is converted to int */
            appendToBuffer(buffer, buf.as_ptr() as *const c_void, len as c_int);

            /* the size_t is converted to uint32 */
            *header = len as JEntry;
        }

        _ => {
            elog!(ERROR, "invalid jsonb scalar type");
        }
    }
}

/*
 * Compare two jbvString JsonbValue values, a and b.
 *
 * This is a special qsort() comparator used to sort strings in certain
 * internal contexts where it is sufficient to have a well-defined sort order.
 * In particular, object pair keys are sorted according to this criteria to
 * facilitate cheap binary searches where we don't care about lexical sort
 * order.
 *
 * a and b are first sorted based on their length.  If a tie-breaker is
 * required, only then do we consider string binary equality.
 */
unsafe fn lengthCompareJsonbStringValue(a: *const c_void, b: *const c_void) -> c_int {
    let va: *const JsonbValue = a as *const JsonbValue;
    let vb: *const JsonbValue = b as *const JsonbValue;

    Assert!((*va).type_ == jbvString);
    Assert!((*vb).type_ == jbvString);

    lengthCompareJsonbString(
        (*va).val.string.val,
        (*va).val.string.len,
        (*vb).val.string.val,
        (*vb).val.string.len,
    )
}

/*
 * Subroutine for lengthCompareJsonbStringValue
 *
 * This is also useful separately to implement binary search on
 * JsonbContainers.
 */
unsafe fn lengthCompareJsonbString(
    val1: *const c_char,
    len1: c_int,
    val2: *const c_char,
    len2: c_int,
) -> c_int {
    if len1 == len2 {
        memcmp(val1 as *const c_void, val2 as *const c_void, len1 as usize)
    } else if len1 > len2 {
        1
    } else {
        -1
    }
}

/*
 * qsort_arg() comparator to compare JsonbPair keys.
 *
 * Third argument 'binequal' may point to a bool. If it's not NULL, and
 * the two pairs have equal keys, *binequal is set to true.  This allows
 * uniqueifyJsonbObject to cheaply detect whether there were duplicate keys.
 *
 * N.B: String comparisons here are "length-wise"
 *
 * Pairs with equal keys are sorted by descending order fields.  Since
 * uniqueifyJsonbObject will keep the first pair of any group with equal
 * keys, this ensures "last one wins" behavior as desired.
 */
/*
 * It is handed to qsort_arg(), so it has the C ABI.
 */
unsafe extern "C" fn lengthCompareJsonbPair(
    a: *const c_void,
    b: *const c_void,
    binequal: *mut c_void,
) -> c_int {
    let pa: *const JsonbPair = a as *const JsonbPair;
    let pb: *const JsonbPair = b as *const JsonbPair;
    let mut res: c_int;

    res = lengthCompareJsonbStringValue(
        &raw const (*pa).key as *const c_void,
        &raw const (*pb).key as *const c_void,
    );
    if res == 0 && !binequal.is_null() {
        *(binequal as *mut bool) = true;
    }

    /* If equal key strings, sort by descending "order" */
    if res == 0 {
        res = if (*pa).order > (*pb).order { -1 } else { 1 };
    }

    res
}

/*
 * Sort and unique-ify pairs in JsonbValue object
 */
unsafe fn uniqueifyJsonbObject(object: *mut JsonbValue, unique_keys: bool, skip_nulls: bool) {
    pg_func!(uniqueifyJsonbObject);
    let pairs: *mut JsonbPair = (*object).val.object.pairs;
    let nPairs: c_int = (*object).val.object.nPairs;
    let mut hasNonUniq: bool = false;

    Assert!((*object).type_ == jbvObject);

    if nPairs > 1 {
        /* the int count is converted to size_t */
        qsort_arg(
            pairs as *mut c_void,
            nPairs as usize,
            size_of::<JsonbPair>(),
            Some(lengthCompareJsonbPair),
            &raw mut hasNonUniq as *mut c_void,
        );
    }

    if hasNonUniq && unique_keys {
        ereport!(
            ERROR,
            errcode(ERRCODE_DUPLICATE_JSON_OBJECT_KEY_VALUE),
            errmsg!("duplicate JSON object key value")
        );
    }

    if hasNonUniq || skip_nulls {
        let mut nNewPairs: c_int = 0;

        let mut i: c_int = 0;
        while i < nPairs {
            let ptr: *mut JsonbPair = pairs.offset(i as isize);

            /* Skip duplicate keys */
            if nNewPairs > 0
                && lengthCompareJsonbStringValue(
                    &raw const (*pairs.offset((nNewPairs - 1) as isize)).key as *const c_void,
                    &raw const (*ptr).key as *const c_void,
                ) == 0
            {
                i += 1;
                continue;
            }
            /* Skip null values, if told to */
            if skip_nulls && (*ptr).value.type_ == jbvNull {
                i += 1;
                continue;
            }
            /* Emit this pair, but avoid no-op copy */
            if i > nNewPairs {
                *pairs.offset(nNewPairs as isize) = *ptr;
            }

            /*
             * Renumber so that order fields again match pairs' array indexes.
             * This ensures that if any more pairs are added later, they will
             * correctly be seen as later than these.
             */
            (*pairs.offset(nNewPairs as isize)).order = nNewPairs as uint32;
            nNewPairs += 1;
            i += 1;
        }
        (*object).val.object.nPairs = nNewPairs;
    }
}
