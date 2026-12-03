/*-------------------------------------------------------------------------
 *
 * gistutil.rs
 *	  utilities routines for the postgres GiST index access method.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *			src/backend/access/gist/gistutil.rs
 *
 * Ported from gistutil.c.
 *-------------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::{offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::libc::{isnan, memcpy, memmove};
use pg_sys::*;

pg_check_decl!(gistfillbuffer(_, _, _, _));
pg_check_decl!(gistnospace(_, _, _, _, _));
pg_check_decl!(gistfitpage(_, _));
pg_check_decl!(gistextractpage(_, _));
pg_check_decl!(gistjoinvector(_, _, _, _));
pg_check_decl!(gistfillitupvec(_, _, _));
pg_check_decl!(gistMakeUnionItVec(_, _, _, _, _));
pg_check_decl!(gistunion(_, _, _, _));
pg_check_decl!(gistMakeUnionKey(_, _, _, _, _, _, _, _));
pg_check_decl!(gistKeyIsEQ(_, _, _, _));
pg_check_decl!(gistDeCompressAtt(_, _, _, _, _, _, _));
pg_check_decl!(gistgetadjusted(_, _, _, _));
pg_check_decl!(gistchoose(_, _, _, _));
pg_check_decl!(gistdentryinit(_, _, _, _, _, _, _, _, _));
pg_check_decl!(gistFormTuple(_, _, _, _, _));
pg_check_decl!(gistCompressValues(_, _, _, _, _, _));
pg_check_decl!(gistFetchTuple(_, _, _));
pg_check_decl!(gistpenalty(_, _, _, _, _, _));
pg_check_decl!(gistinitpage(_, _));
pg_check_decl!(GISTInitBuffer(_, _));
pg_check_decl!(gistcheckpage(_, _));
pg_check_decl!(gistNewBuffer(_, _));
pg_check_decl!(gistPageRecyclable(_));
pg_check_decl!(gistoptions(_, _));
pg_check_decl!(gistproperty(_, _, _, _, _, _));
pg_check_decl!(gist_translate_cmptype_common(_));
pg_check_decl!(gisttranslatecmptype(_, _));

/* &giststate->xxxFn[n]: the arrays have INDEX_MAX_KEYS elements; n is a column number, as in the C */
#[inline(always)]
unsafe fn fn_at(arr: *mut [FmgrInfo; INDEX_MAX_KEYS as usize], n: c_int) -> *mut FmgrInfo {
    arr.cast::<FmgrInfo>().offset(n as isize)
}

/* giststate->supportCollation[n] */
#[inline(always)]
unsafe fn coll_at(giststate: *mut GISTSTATE, n: c_int) -> Oid {
    *(&raw mut (*giststate).supportCollation)
        .cast::<Oid>()
        .offset(n as isize)
}

/*
 * Write itup vector to page, has no control of free space.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gistfillbuffer(
    page: Page,
    itup: *mut IndexTuple,
    len: c_int,
    mut off: OffsetNumber,
) {
    pg_func!(gistfillbuffer);
    let mut i: c_int;

    if off == InvalidOffsetNumber {
        off = if PageIsEmpty(page) {
            FirstOffsetNumber
        } else {
            OffsetNumberNext(PageGetMaxOffsetNumber(page))
        };
    }

    i = 0;
    while i < len {
        let sz: Size = IndexTupleSize(*itup.offset(i as isize));
        let l: OffsetNumber;

        l = PageAddItem(page, *itup.offset(i as isize), sz, off, false, false);
        if l == InvalidOffsetNumber {
            elog!(
                ERROR,
                "failed to add item to GiST index page, item %d out of %d, size %zu bytes",
                i,
                len,
                sz
            );
        }
        off = off.wrapping_add(1);
        i += 1;
    }
}

/*
 * Check space for itup vector on page
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gistnospace(
    page: Page,
    itvec: *mut IndexTuple,
    len: c_int,
    todelete: OffsetNumber,
    freespace: Size,
) -> bool {
    let mut size: c_uint = freespace as c_uint;
    let mut deleted: c_uint = 0;
    let mut i: c_int;

    i = 0;
    while i < len {
        /* computed in size_t, stored in unsigned int */
        size = (size as Size).wrapping_add(
            IndexTupleSize(*itvec.offset(i as isize)).wrapping_add(size_of::<ItemIdData>()),
        ) as c_uint;
        i += 1;
    }

    if todelete != InvalidOffsetNumber {
        let itup: IndexTuple = PageGetItem(page, PageGetItemId(page, todelete)) as IndexTuple;

        deleted = IndexTupleSize(itup).wrapping_add(size_of::<ItemIdData>()) as c_uint;
    }

    PageGetFreeSpace(page).wrapping_add(deleted as Size) < size as Size
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gistfitpage(itvec: *mut IndexTuple, len: c_int) -> bool {
    let mut i: c_int;
    let mut size: Size = 0;

    i = 0;
    while i < len {
        size = size.wrapping_add(
            IndexTupleSize(*itvec.offset(i as isize)).wrapping_add(size_of::<ItemIdData>()),
        );
        i += 1;
    }

    /* TODO: Consider fillfactor */
    size <= GiSTPageSize
}

/*
 * Read buffer into itup vector
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gistextractpage(
    page: Page,
    len: *mut c_int, /* out */
) -> *mut IndexTuple {
    let mut i: OffsetNumber;
    let maxoff: OffsetNumber;
    let itvec: *mut IndexTuple;

    maxoff = PageGetMaxOffsetNumber(page);
    *len = maxoff as c_int;
    itvec = palloc_array::<IndexTuple>(maxoff as Size);
    i = FirstOffsetNumber;
    while i <= maxoff {
        *itvec.offset((i as c_int - FirstOffsetNumber as c_int) as isize) =
            PageGetItem(page, PageGetItemId(page, i)) as IndexTuple;
        i = OffsetNumberNext(i);
    }

    itvec
}

/*
 * join two vectors into one
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gistjoinvector(
    mut itvec: *mut IndexTuple,
    len: *mut c_int,
    additvec: *mut IndexTuple,
    addlen: c_int,
) -> *mut IndexTuple {
    itvec = repalloc_array::<IndexTuple>(itvec, (*len).wrapping_add(addlen) as Size);
    memmove(
        itvec.offset(*len as isize) as *mut c_void,
        additvec as *const c_void,
        size_of::<IndexTuple>().wrapping_mul(addlen as Size),
    );
    *len = (*len).wrapping_add(addlen);
    itvec
}

/*
 * make plain IndexTuple vector
 */

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gistfillitupvec(
    vec: *mut IndexTuple,
    veclen: c_int,
    memlen: *mut c_int,
) -> *mut IndexTupleData {
    let mut ptr: *mut c_char;
    let ret: *mut c_char;
    let mut i: c_int;

    *memlen = 0;

    i = 0;
    while i < veclen {
        /* int += size_t: computed in size_t, stored in int */
        *memlen = (*memlen as Size).wrapping_add(IndexTupleSize(*vec.offset(i as isize))) as c_int;
        i += 1;
    }

    ret = palloc(*memlen as Size) as *mut c_char;
    ptr = ret;

    i = 0;
    while i < veclen {
        memcpy(
            ptr as *mut c_void,
            *vec.offset(i as isize) as *const c_void,
            IndexTupleSize(*vec.offset(i as isize)),
        );
        ptr = ptr.wrapping_add(IndexTupleSize(*vec.offset(i as isize)));
        i += 1;
    }

    ret as *mut IndexTupleData
}

/*
 * Make unions of keys in IndexTuple vector (one union datum per index column).
 * Union Datums are returned into the attr/isnull arrays.
 * Resulting Datums aren't compressed.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gistMakeUnionItVec(
    giststate: *mut GISTSTATE,
    itvec: *mut IndexTuple,
    len: c_int,
    attr: *mut Datum,
    isnull: *mut bool,
) {
    let mut i: c_int;
    let evec: *mut GistEntryVector;
    let mut attrsize: c_int = 0; /* silence compiler warning */

    /* (len + 2) is an int, converted to size_t for the multiplication */
    evec = palloc(
        (len.wrapping_add(2) as Size)
            .wrapping_mul(size_of::<GISTENTRY>())
            .wrapping_add(GEVHDRSZ),
    ) as *mut GistEntryVector;

    i = 0;
    while i < (*(*giststate).nonLeafTupdesc).natts {
        let mut j: c_int;

        /* Collect non-null datums for this column */
        (*evec).n = 0;
        j = 0;
        while j < len {
            let datum: Datum;
            let mut IsNull: bool = false;

            datum = index_getattr(
                *itvec.offset(j as isize),
                i + 1,
                (*giststate).leafTupdesc,
                &raw mut IsNull,
            );
            if IsNull {
                j += 1;
                continue;
            }

            gistdentryinit(
                giststate,
                i,
                (*evec).vector.as_mut_ptr().offset((*evec).n as isize),
                datum,
                null_mut(),
                null_mut(),
                0 as OffsetNumber,
                false,
                IsNull,
            );
            /* at most len */
            (*evec).n += 1;
            j += 1;
        }

        /* If this column was all NULLs, the union is NULL */
        if (*evec).n == 0 {
            *attr.offset(i as isize) = 0 as Datum;
            *isnull.offset(i as isize) = true;
        } else {
            if (*evec).n == 1 {
                /* unionFn may expect at least two inputs */
                (*evec).n = 2;
                *(*evec).vector.as_mut_ptr().add(1) = *(*evec).vector.as_mut_ptr().add(0);
            }

            /* Make union and store in attr array */
            *attr.offset(i as isize) = FunctionCall2Coll(
                fn_at(&raw mut (*giststate).unionFn, i),
                coll_at(giststate, i),
                PointerGetDatum(evec),
                PointerGetDatum(&raw mut attrsize),
            );

            *isnull.offset(i as isize) = false;
        }
        i += 1;
    }
}

/*
 * Return an IndexTuple containing the result of applying the "union"
 * method to the specified IndexTuple vector.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gistunion(
    r: Relation,
    itvec: *mut IndexTuple,
    len: c_int,
    giststate: *mut GISTSTATE,
) -> IndexTuple {
    let mut attr: [Datum; INDEX_MAX_KEYS as usize] = [0; INDEX_MAX_KEYS as usize]; /* uninitialized in the C */
    let mut isnull: [bool; INDEX_MAX_KEYS as usize] = [false; INDEX_MAX_KEYS as usize]; /* uninitialized in the C */

    gistMakeUnionItVec(
        giststate,
        itvec,
        len,
        attr.as_mut_ptr(),
        isnull.as_mut_ptr(),
    );

    gistFormTuple(giststate, r, attr.as_ptr(), isnull.as_ptr(), false)
}

/* we need a GistEntryVector with room for exactly 2 elements */
#[repr(C)]
union gistMakeUnionKey_storage {
    gev: core::mem::ManuallyDrop<GistEntryVector>,
    padding: [c_char; 2 * size_of::<GISTENTRY>() + GEVHDRSZ],
}

/*
 * makes union of two key
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gistMakeUnionKey(
    giststate: *mut GISTSTATE,
    attno: c_int,
    entry1: *mut GISTENTRY,
    isnull1: bool,
    entry2: *mut GISTENTRY,
    isnull2: bool,
    dst: *mut Datum,
    dstisnull: *mut bool,
) {
    /* we need a GistEntryVector with room for exactly 2 elements */
    let mut storage: gistMakeUnionKey_storage = gistMakeUnionKey_storage {
        padding: [0; 2 * size_of::<GISTENTRY>() + GEVHDRSZ],
    }; /* uninitialized in the C */
    let evec: *mut GistEntryVector = (&raw mut storage).cast::<GistEntryVector>();
    let mut dstsize: c_int = 0; /* silence compiler warning */

    (*evec).n = 2;

    if isnull1 && isnull2 {
        *dstisnull = true;
        *dst = 0 as Datum;
    } else {
        if !isnull1 && !isnull2 {
            *(*evec).vector.as_mut_ptr().add(0) = *entry1;
            *(*evec).vector.as_mut_ptr().add(1) = *entry2;
        } else if !isnull1 {
            *(*evec).vector.as_mut_ptr().add(0) = *entry1;
            *(*evec).vector.as_mut_ptr().add(1) = *entry1;
        } else {
            *(*evec).vector.as_mut_ptr().add(0) = *entry2;
            *(*evec).vector.as_mut_ptr().add(1) = *entry2;
        }

        *dstisnull = false;
        *dst = FunctionCall2Coll(
            fn_at(&raw mut (*giststate).unionFn, attno),
            coll_at(giststate, attno),
            PointerGetDatum(evec),
            PointerGetDatum(&raw mut dstsize),
        );
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gistKeyIsEQ(
    giststate: *mut GISTSTATE,
    attno: c_int,
    a: Datum,
    b: Datum,
) -> bool {
    let mut result: bool = false; /* silence compiler warning */

    FunctionCall3Coll(
        fn_at(&raw mut (*giststate).equalFn, attno),
        coll_at(giststate, attno),
        a,
        b,
        PointerGetDatum(&raw mut result),
    );
    result
}

/*
 * Decompress all keys in tuple
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gistDeCompressAtt(
    giststate: *mut GISTSTATE,
    r: Relation,
    tuple: IndexTuple,
    p: Page,
    o: OffsetNumber,
    attdata: *mut GISTENTRY,
    isnull: *mut bool,
) {
    let mut i: c_int;

    i = 0;
    while i < IndexRelationGetNumberOfKeyAttributes(r) as c_int {
        let datum: Datum;

        datum = index_getattr(
            tuple,
            i + 1,
            (*giststate).leafTupdesc,
            isnull.offset(i as isize),
        );
        gistdentryinit(
            giststate,
            i,
            attdata.offset(i as isize),
            datum,
            r,
            p,
            o,
            false,
            *isnull.offset(i as isize),
        );
        i += 1;
    }
}

/*
 * Forms union of oldtup and addtup, if union == oldtup then return NULL
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gistgetadjusted(
    r: Relation,
    oldtup: IndexTuple,
    addtup: IndexTuple,
    giststate: *mut GISTSTATE,
) -> IndexTuple {
    let mut neednew: bool = false;
    let mut oldentries: [GISTENTRY; INDEX_MAX_KEYS as usize] = core::mem::zeroed(); /* uninitialized in the C */
    let mut addentries: [GISTENTRY; INDEX_MAX_KEYS as usize] = core::mem::zeroed(); /* uninitialized in the C */
    let mut oldisnull: [bool; INDEX_MAX_KEYS as usize] = [false; INDEX_MAX_KEYS as usize]; /* uninitialized in the C */
    let mut addisnull: [bool; INDEX_MAX_KEYS as usize] = [false; INDEX_MAX_KEYS as usize]; /* uninitialized in the C */
    let mut attr: [Datum; INDEX_MAX_KEYS as usize] = [0; INDEX_MAX_KEYS as usize]; /* uninitialized in the C */
    let mut isnull: [bool; INDEX_MAX_KEYS as usize] = [false; INDEX_MAX_KEYS as usize]; /* uninitialized in the C */
    let mut newtup: IndexTuple = null_mut();
    let mut i: c_int;

    gistDeCompressAtt(
        giststate,
        r,
        oldtup,
        null_mut(),
        0 as OffsetNumber,
        oldentries.as_mut_ptr(),
        oldisnull.as_mut_ptr(),
    );

    gistDeCompressAtt(
        giststate,
        r,
        addtup,
        null_mut(),
        0 as OffsetNumber,
        addentries.as_mut_ptr(),
        addisnull.as_mut_ptr(),
    );

    /* i < the number of key columns <= INDEX_MAX_KEYS */
    i = 0;
    while i < IndexRelationGetNumberOfKeyAttributes(r) as c_int {
        gistMakeUnionKey(
            giststate,
            i,
            oldentries.as_mut_ptr().offset(i as isize),
            oldisnull[i as usize],
            addentries.as_mut_ptr().offset(i as isize),
            addisnull[i as usize],
            attr.as_mut_ptr().offset(i as isize),
            isnull.as_mut_ptr().offset(i as isize),
        );

        if neednew {
            /* we already need new key, so we can skip check */
            i += 1;
            continue;
        }

        if isnull[i as usize] {
            /* union of key may be NULL if and only if both keys are NULL */
            i += 1;
            continue;
        }

        if !addisnull[i as usize] {
            if oldisnull[i as usize]
                || !gistKeyIsEQ(giststate, i, oldentries[i as usize].key, attr[i as usize])
            {
                neednew = true;
            }
        }
        i += 1;
    }

    if neednew {
        /* need to update key */
        newtup = gistFormTuple(giststate, r, attr.as_ptr(), isnull.as_ptr(), false);
        (*newtup).t_tid = (*oldtup).t_tid;
    }

    newtup
}

/*
 * Search an upper index page for the entry with lowest penalty for insertion
 * of the new index key contained in "it".
 *
 * Returns the index of the page entry to insert into.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gistchoose(
    r: Relation,
    p: Page,
    it: IndexTuple, /* it has compressed entry */
    giststate: *mut GISTSTATE,
) -> OffsetNumber {
    let mut result: OffsetNumber;
    let maxoff: OffsetNumber;
    let mut i: OffsetNumber;
    let mut best_penalty: [c_float; INDEX_MAX_KEYS as usize] = [0.0; INDEX_MAX_KEYS as usize]; /* uninitialized in the C */
    let mut entry: GISTENTRY = core::mem::zeroed(); /* uninitialized in the C */
    let mut identry: [GISTENTRY; INDEX_MAX_KEYS as usize] = core::mem::zeroed(); /* uninitialized in the C */
    let mut isnull: [bool; INDEX_MAX_KEYS as usize] = [false; INDEX_MAX_KEYS as usize]; /* uninitialized in the C */
    let mut keep_current_best: c_int;

    Assert!(GistPageIsLeaf(p) == 0);

    gistDeCompressAtt(
        giststate,
        r,
        it,
        null_mut(),
        0 as OffsetNumber,
        identry.as_mut_ptr(),
        isnull.as_mut_ptr(),
    );

    /* we'll return FirstOffsetNumber if page is empty (shouldn't happen) */
    result = FirstOffsetNumber;

    /*
     * The index may have multiple columns, and there's a penalty value for
     * each column.  The penalty associated with a column that appears earlier
     * in the index definition is strictly more important than the penalty of
     * a column that appears later in the index definition.
     *
     * best_penalty[j] is the best penalty we have seen so far for column j,
     * or -1 when we haven't yet examined column j.  Array entries to the
     * right of the first -1 are undefined.
     */
    best_penalty[0] = -1.0;

    /*
     * If we find a tuple that's exactly as good as the currently best one, we
     * could use either one.  When inserting a lot of tuples with the same or
     * similar keys, it's preferable to descend down the same path when
     * possible, as that's more cache-friendly.  On the other hand, if all
     * inserts land on the same leaf page after a split, we're never going to
     * insert anything to the other half of the split, and will end up using
     * only 50% of the available space.  Distributing the inserts evenly would
     * lead to better space usage, but that hurts cache-locality during
     * insertion.  To get the best of both worlds, when we find a tuple that's
     * exactly as good as the previous best, choose randomly whether to stick
     * to the old best, or use the new one.  Once we decide to stick to the
     * old best, we keep sticking to it for any subsequent equally good tuples
     * we might find.  This favors tuples with low offsets, but still allows
     * some inserts to go to other equally-good subtrees.
     *
     * keep_current_best is -1 if we haven't yet had to make a random choice
     * whether to keep the current best tuple.  If we have done so, and
     * decided to keep it, keep_current_best is 1; if we've decided to
     * replace, keep_current_best is 0.  (This state will be reset to -1 as
     * soon as we've made the replacement, but sometimes we make the choice in
     * advance of actually finding a replacement best tuple.)
     */
    keep_current_best = -1;

    /*
     * Loop over tuples on page.
     */
    maxoff = PageGetMaxOffsetNumber(p);
    Assert!(maxoff >= FirstOffsetNumber);

    i = FirstOffsetNumber;
    while i <= maxoff {
        let itup: IndexTuple = PageGetItem(p, PageGetItemId(p, i)) as IndexTuple;
        let mut zero_penalty: bool;
        let mut j: c_int;

        zero_penalty = true;

        /* Loop over index attributes. */
        /* j < the number of key columns <= INDEX_MAX_KEYS */
        j = 0;
        while j < IndexRelationGetNumberOfKeyAttributes(r) as c_int {
            let datum: Datum;
            let usize_: c_float;
            let mut IsNull: bool = false;

            /* Compute penalty for this column. */
            datum = index_getattr(itup, j + 1, (*giststate).leafTupdesc, &raw mut IsNull);
            gistdentryinit(giststate, j, &raw mut entry, datum, r, p, i, false, IsNull);
            usize_ = gistpenalty(
                giststate,
                j,
                &raw mut entry,
                IsNull,
                identry.as_mut_ptr().offset(j as isize),
                isnull[j as usize],
            );
            if usize_ > 0.0 {
                zero_penalty = false;
            }

            if best_penalty[j as usize] < 0.0 || usize_ < best_penalty[j as usize] {
                /*
                 * New best penalty for column.  Tentatively select this tuple
                 * as the target, and record the best penalty.  Then reset the
                 * next column's penalty to "unknown" (and indirectly, the
                 * same for all the ones to its right).  This will force us to
                 * adopt this tuple's penalty values as the best for all the
                 * remaining columns during subsequent loop iterations.
                 */
                result = i;
                best_penalty[j as usize] = usize_;

                if j < IndexRelationGetNumberOfKeyAttributes(r) as c_int - 1 {
                    best_penalty[(j + 1) as usize] = -1.0;
                }

                /* we have new best, so reset keep-it decision */
                keep_current_best = -1;
            } else if best_penalty[j as usize] == usize_ {
                /*
                 * The current tuple is exactly as good for this column as the
                 * best tuple seen so far.  The next iteration of this loop
                 * will compare the next column.
                 */
            } else {
                /*
                 * The current tuple is worse for this column than the best
                 * tuple seen so far.  Skip the remaining columns and move on
                 * to the next tuple, if any.
                 */
                zero_penalty = false; /* so outer loop won't exit */
                break;
            }
            j += 1;
        }

        /*
         * If we looped past the last column, and did not update "result",
         * then this tuple is exactly as good as the prior best tuple.
         */
        if j == IndexRelationGetNumberOfKeyAttributes(r) as c_int && result != i {
            if keep_current_best == -1 {
                /* we didn't make the random choice yet for this old best */
                keep_current_best = if pg_prng_bool(&raw mut pg_global_prng_state) {
                    1
                } else {
                    0
                };
            }
            if keep_current_best == 0 {
                /* we choose to use the new tuple */
                result = i;
                /* choose again if there are even more exactly-as-good ones */
                keep_current_best = -1;
            }
        }

        /*
         * If we find a tuple with zero penalty for all columns, and we've
         * decided we don't want to search for another tuple with equal
         * penalty, there's no need to examine remaining tuples; just break
         * out of the loop and return it.
         */
        if zero_penalty {
            if keep_current_best == -1 {
                /* we didn't make the random choice yet for this old best */
                keep_current_best = if pg_prng_bool(&raw mut pg_global_prng_state) {
                    1
                } else {
                    0
                };
            }
            if keep_current_best == 1 {
                break;
            }
        }
        i = OffsetNumberNext(i);
    }

    result
}

/*
 * initialize a GiST entry with a decompressed version of key
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gistdentryinit(
    giststate: *mut GISTSTATE,
    nkey: c_int,
    e: *mut GISTENTRY,
    k: Datum,
    r: Relation,
    pg: Page,
    o: OffsetNumber,
    l: bool,
    isNull: bool,
) {
    if !isNull {
        let dep: *mut GISTENTRY;

        gistentryinit(e, k, r, pg, o, l);

        /* there may not be a decompress function in opclass */
        if !OidIsValid((*fn_at(&raw mut (*giststate).decompressFn, nkey)).fn_oid) {
            return;
        }

        dep = DatumGetPointer(FunctionCall1Coll(
            fn_at(&raw mut (*giststate).decompressFn, nkey),
            coll_at(giststate, nkey),
            PointerGetDatum(e),
        )) as *mut GISTENTRY;
        /* decompressFn may just return the given pointer */
        if dep != e {
            gistentryinit(
                e,
                (*dep).key,
                (*dep).rel,
                (*dep).page,
                (*dep).offset,
                (*dep).leafkey,
            );
        }
    } else {
        gistentryinit(e, 0 as Datum, r, pg, o, l);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gistFormTuple(
    giststate: *mut GISTSTATE,
    r: Relation,
    attdata: *const Datum,
    isnull: *const bool,
    isleaf: bool,
) -> IndexTuple {
    let mut compatt: [Datum; INDEX_MAX_KEYS as usize] = [0; INDEX_MAX_KEYS as usize]; /* uninitialized in the C */
    let res: IndexTuple;

    gistCompressValues(giststate, r, attdata, isnull, isleaf, compatt.as_mut_ptr());

    res = index_form_tuple(
        if isleaf {
            (*giststate).leafTupdesc
        } else {
            (*giststate).nonLeafTupdesc
        },
        compatt.as_ptr(),
        isnull,
    );

    /*
     * The offset number on tuples on internal pages is unused. For historical
     * reasons, it is set to 0xffff.
     */
    ItemPointerSetOffsetNumber(&raw mut (*res).t_tid, 0xffff);
    res
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gistCompressValues(
    giststate: *mut GISTSTATE,
    r: Relation,
    attdata: *const Datum,
    isnull: *const bool,
    isleaf: bool,
    compatt: *mut Datum,
) {
    let mut i: c_int;

    /*
     * Call the compress method on each attribute.
     */
    i = 0;
    while i < IndexRelationGetNumberOfKeyAttributes(r) as c_int {
        if *isnull.offset(i as isize) {
            *compatt.offset(i as isize) = 0 as Datum;
        } else {
            let mut centry: GISTENTRY = core::mem::zeroed(); /* uninitialized in the C */
            let cep: *mut GISTENTRY;

            gistentryinit(
                &raw mut centry,
                *attdata.offset(i as isize),
                r,
                null_mut(),
                0 as OffsetNumber,
                isleaf,
            );
            /* there may not be a compress function in opclass */
            if OidIsValid((*fn_at(&raw mut (*giststate).compressFn, i)).fn_oid) {
                cep = DatumGetPointer(FunctionCall1Coll(
                    fn_at(&raw mut (*giststate).compressFn, i),
                    coll_at(giststate, i),
                    PointerGetDatum(&raw mut centry),
                )) as *mut GISTENTRY;
            } else {
                cep = &raw mut centry;
            }
            *compatt.offset(i as isize) = (*cep).key;
        }
        i += 1;
    }

    if isleaf {
        /*
         * Emplace each included attribute if any.
         */
        while i < (*(*r).rd_att).natts {
            if *isnull.offset(i as isize) {
                *compatt.offset(i as isize) = 0 as Datum;
            } else {
                *compatt.offset(i as isize) = *attdata.offset(i as isize);
            }
            i += 1;
        }
    }
}

/*
 * initialize a GiST entry with fetched value in key field
 */
unsafe fn gistFetchAtt(giststate: *mut GISTSTATE, nkey: c_int, k: Datum, r: Relation) -> Datum {
    let mut fentry: GISTENTRY = core::mem::zeroed(); /* uninitialized in the C */
    let fep: *mut GISTENTRY;

    gistentryinit(&raw mut fentry, k, r, null_mut(), 0 as OffsetNumber, false);

    fep = DatumGetPointer(FunctionCall1Coll(
        fn_at(&raw mut (*giststate).fetchFn, nkey),
        coll_at(giststate, nkey),
        PointerGetDatum(&raw mut fentry),
    )) as *mut GISTENTRY;

    /* fetchFn set 'key', return it to the caller */
    (*fep).key
}

/*
 * Fetch all keys in tuple.
 * Returns a new HeapTuple containing the originally-indexed data.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gistFetchTuple(
    giststate: *mut GISTSTATE,
    r: Relation,
    tuple: IndexTuple,
) -> HeapTuple {
    let oldcxt: MemoryContext = MemoryContextSwitchTo((*giststate).tempCxt);
    let mut fetchatt: [Datum; INDEX_MAX_KEYS as usize] = [0; INDEX_MAX_KEYS as usize]; /* uninitialized in the C */
    let mut isnull: [bool; INDEX_MAX_KEYS as usize] = [false; INDEX_MAX_KEYS as usize]; /* uninitialized in the C */
    let mut i: c_int;

    /* i < the number of attributes <= INDEX_MAX_KEYS */
    i = 0;
    while i < IndexRelationGetNumberOfKeyAttributes(r) as c_int {
        let datum: Datum;

        datum = index_getattr(
            tuple,
            i + 1,
            (*giststate).leafTupdesc,
            isnull.as_mut_ptr().offset(i as isize),
        );

        if (*fn_at(&raw mut (*giststate).fetchFn, i)).fn_oid != InvalidOid {
            if !isnull[i as usize] {
                fetchatt[i as usize] = gistFetchAtt(giststate, i, datum, r);
            } else {
                fetchatt[i as usize] = 0 as Datum;
            }
        } else if (*fn_at(&raw mut (*giststate).compressFn, i)).fn_oid == InvalidOid {
            /*
             * If opclass does not provide compress method that could change
             * original value, att is necessarily stored in original form.
             */
            if !isnull[i as usize] {
                fetchatt[i as usize] = datum;
            } else {
                fetchatt[i as usize] = 0 as Datum;
            }
        } else {
            /*
             * Index-only scans not supported for this column. Since the
             * planner chose an index-only scan anyway, it is not interested
             * in this column, and we can replace it with a NULL.
             */
            isnull[i as usize] = true;
            fetchatt[i as usize] = 0 as Datum;
        }
        i += 1;
    }

    /*
     * Get each included attribute.
     */
    while i < (*(*r).rd_att).natts {
        fetchatt[i as usize] = index_getattr(
            tuple,
            i + 1,
            (*giststate).leafTupdesc,
            isnull.as_mut_ptr().offset(i as isize),
        );
        i += 1;
    }
    MemoryContextSwitchTo(oldcxt);

    heap_form_tuple(
        (*giststate).fetchTupdesc,
        fetchatt.as_ptr(),
        isnull.as_ptr(),
    )
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gistpenalty(
    giststate: *mut GISTSTATE,
    attno: c_int,
    orig: *mut GISTENTRY,
    isNullOrig: bool,
    add: *mut GISTENTRY,
    isNullAdd: bool,
) -> c_float {
    let mut penalty: c_float = 0.0;

    if !(*fn_at(&raw mut (*giststate).penaltyFn, attno)).fn_strict || (!isNullOrig && !isNullAdd) {
        FunctionCall3Coll(
            fn_at(&raw mut (*giststate).penaltyFn, attno),
            coll_at(giststate, attno),
            PointerGetDatum(orig),
            PointerGetDatum(add),
            PointerGetDatum(&raw mut penalty),
        );
        /* disallow negative or NaN penalty */
        /* isnan() of a float tests the value widened to double; the comparison with 0.0 is in double */
        if isnan(penalty as c_double) != 0 || (penalty as c_double) < 0.0 {
            penalty = 0.0;
        }
    } else if isNullOrig && isNullAdd {
        penalty = 0.0;
    } else {
        /* try to prevent mixing null and non-null values */
        penalty = get_float4_infinity();
    }

    penalty
}

/*
 * Initialize a new index page
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gistinitpage(page: Page, f: uint32) {
    let opaque: GISTPageOpaque;

    PageInit(page, BLCKSZ as Size, size_of::<GISTPageOpaqueData>());

    opaque = GistPageGetOpaque(page);
    (*opaque).rightlink = InvalidBlockNumber;
    (*opaque).flags = f as uint16;
    (*opaque).gist_page_id = GIST_PAGE_ID as uint16;
}

/*
 * Initialize a new index buffer
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn GISTInitBuffer(b: Buffer, f: uint32) {
    let page: Page;

    page = BufferGetPage(b);
    gistinitpage(page, f);
}

/*
 * Verify that a freshly-read page looks sane.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gistcheckpage(rel: Relation, buf: Buffer) {
    pg_func!(gistcheckpage);
    let page: Page = BufferGetPage(buf);

    /*
     * ReadBuffer verifies that every newly-read page passes
     * PageHeaderIsValid, which means it either contains a reasonably sane
     * page header or is all-zero.  We have to defend against the all-zero
     * case, however.
     */
    if PageIsNew(page) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INDEX_CORRUPTED),
            errmsg!(
                "index \"%s\" contains unexpected zero page at block %u",
                RelationGetRelationName(rel),
                BufferGetBlockNumber(buf)
            ),
            errhint!("Please REINDEX it.")
        );
    }

    /*
     * Additionally check that the special area looks sane.
     */
    if PageGetSpecialSize(page) as Size != MAXALIGN(size_of::<GISTPageOpaqueData>()) {
        ereport!(
            ERROR,
            errcode(ERRCODE_INDEX_CORRUPTED),
            errmsg!(
                "index \"%s\" contains corrupted page at block %u",
                RelationGetRelationName(rel),
                BufferGetBlockNumber(buf)
            ),
            errhint!("Please REINDEX it.")
        );
    }
}

/*
 * Allocate a new page (either by recycling, or by extending the index file)
 *
 * The returned buffer is already pinned and exclusive-locked
 *
 * Caller is responsible for initializing the page by calling GISTInitBuffer
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gistNewBuffer(r: Relation, heaprel: Relation) -> Buffer {
    let mut buffer: Buffer;

    /* First, try to get a page from FSM */
    loop {
        let blkno: BlockNumber = GetFreeIndexPage(r);

        if blkno == InvalidBlockNumber {
            break; /* nothing left in FSM */
        }

        buffer = ReadBuffer(r, blkno);

        /*
         * We have to guard against the possibility that someone else already
         * recycled this page; the buffer may be locked if so.
         */
        if ConditionalLockBuffer(buffer) {
            let page: Page = BufferGetPage(buffer);

            /*
             * If the page was never initialized, it's OK to use.
             */
            if PageIsNew(page) {
                return buffer;
            }

            gistcheckpage(r, buffer);

            /*
             * Otherwise, recycle it if deleted, and too old to have any
             * processes interested in it.
             */
            if gistPageRecyclable(page) {
                /*
                 * If we are generating WAL for Hot Standby then create a WAL
                 * record that will allow us to conflict with queries running
                 * on standby, in case they have snapshots older than the
                 * page's deleteXid.
                 */
                if XLogStandbyInfoActive() && RelationNeedsWAL(r) {
                    gistXLogPageReuse(r, heaprel, blkno, GistPageGetDeleteXid(page));
                }

                return buffer;
            }

            LockBuffer(buffer, GIST_UNLOCK);
        }

        /* Can't use it, so release buffer and try again */
        ReleaseBuffer(buffer);
    }

    /* Must extend the file */
    buffer = ExtendBufferedRel(
        BMR_REL(r),
        MAIN_FORKNUM,
        null_mut(),
        EB_LOCK_FIRST as uint32,
    );

    buffer
}

/* Can this page be recycled yet? */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gistPageRecyclable(page: Page) -> bool {
    if PageIsNew(page) {
        return true;
    }
    if GistPageIsDeleted(page) != 0 {
        /*
         * The page was deleted, but when? If it was just deleted, a scan
         * might have seen the downlink to it, and will read the page later.
         * As long as that can happen, we must keep the deleted page around as
         * a tombstone.
         *
         * For that check if the deletion XID could still be visible to
         * anyone. If not, then no scan that's still in progress could have
         * seen its downlink, and we can recycle it.
         */
        let deletexid_full: FullTransactionId = GistPageGetDeleteXid(page);

        return GlobalVisCheckRemovableFullXid(null_mut(), deletexid_full);
    }
    false
}

/* static const relopt_parse_elt tab[]: a Rust static must be Sync, which an array of structs holding a raw pointer is not */
#[repr(transparent)]
struct gistoptions_tab([relopt_parse_elt; 2]);
unsafe impl Sync for gistoptions_tab {}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gistoptions(reloptions: Datum, validate: bool) -> *mut bytea {
    static tab: gistoptions_tab = gistoptions_tab([
        relopt_parse_elt {
            optname: c"fillfactor".as_ptr(),
            opttype: RELOPT_TYPE_INT,
            offset: offset_of!(GiSTOptions, fillfactor) as c_int,
        },
        relopt_parse_elt {
            optname: c"buffering".as_ptr(),
            opttype: RELOPT_TYPE_ENUM,
            offset: offset_of!(GiSTOptions, buffering_mode) as c_int,
        },
    ]);

    build_reloptions(
        reloptions,
        validate,
        RELOPT_KIND_GIST,
        size_of::<GiSTOptions>(),
        tab.0.as_ptr(),
        tab.0.len() as c_int, /* lengthof(tab) */
    ) as *mut bytea
}

/*
 *	gistproperty() -- Check boolean properties of indexes.
 *
 * This is optional for most AMs, but is required for GiST because the core
 * property code doesn't support AMPROP_DISTANCE_ORDERABLE.  We also handle
 * AMPROP_RETURNABLE here to save opening the rel to call gistcanreturn.
 */
#[unsafe(no_mangle)]
#[allow(unused_variables)] /* propname, as in the C */
pub unsafe extern "C" fn gistproperty(
    index_oid: Oid,
    attno: c_int,
    prop: IndexAMProperty,
    propname: *const c_char,
    res: *mut bool,
    isnull: *mut bool,
) -> bool {
    let opclass: Oid;
    let mut opfamily: Oid = InvalidOid; /* uninitialized in the C */
    let mut opcintype: Oid = InvalidOid; /* uninitialized in the C */
    let procno: int16;

    /* Only answer column-level inquiries */
    if attno == 0 {
        return false;
    }

    /*
     * Currently, GiST distance-ordered scans require that there be a distance
     * function in the opclass with the default types (i.e. the one loaded
     * into the relcache entry, see initGISTstate).  So we assume that if such
     * a function exists, then there's a reason for it (rather than grubbing
     * through all the opfamily's operators to find an ordered one).
     *
     * Essentially the same code can test whether we support returning the
     * column data, since that's true if the opclass provides a fetch proc.
     */

    match prop {
        AMPROP_DISTANCE_ORDERABLE => {
            procno = GIST_DISTANCE_PROC as int16;
        }
        AMPROP_RETURNABLE => {
            procno = GIST_FETCH_PROC as int16;
        }
        _ => {
            return false;
        }
    }

    /* First we need to know the column's opclass. */
    opclass = get_index_column_opclass(index_oid, attno);
    if !OidIsValid(opclass) {
        *isnull = true;
        return true;
    }

    /* Now look up the opclass family and input datatype. */
    if !get_opclass_opfamily_and_input_type(opclass, &raw mut opfamily, &raw mut opcintype) {
        *isnull = true;
        return true;
    }

    /* And now we can check whether the function is provided. */

    *res = SearchSysCacheExists4(
        AMPROCNUM,
        ObjectIdGetDatum(opfamily),
        ObjectIdGetDatum(opcintype),
        ObjectIdGetDatum(opcintype),
        Int16GetDatum(procno),
    );

    /*
     * Special case: even without a fetch function, AMPROP_RETURNABLE is true
     * if the opclass has no compress function.
     */
    if prop == AMPROP_RETURNABLE && !*res {
        *res = !SearchSysCacheExists4(
            AMPROCNUM,
            ObjectIdGetDatum(opfamily),
            ObjectIdGetDatum(opcintype),
            ObjectIdGetDatum(opcintype),
            Int16GetDatum(GIST_COMPRESS_PROC as int16),
        );
    }

    *isnull = false;

    true
}

/*
 * This is a stratnum translation support function for GiST opclasses that use
 * the RT*StrategyNumber constants.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gist_translate_cmptype_common(fcinfo: FunctionCallInfo) -> Datum {
    let cmptype: CompareType = PG_GETARG_INT32(fcinfo, 0) as CompareType;

    match cmptype {
        COMPARE_EQ => UInt16GetDatum(RTEqualStrategyNumber as uint16),
        COMPARE_LT => UInt16GetDatum(RTLessStrategyNumber as uint16),
        COMPARE_LE => UInt16GetDatum(RTLessEqualStrategyNumber as uint16),
        COMPARE_GT => UInt16GetDatum(RTGreaterStrategyNumber as uint16),
        COMPARE_GE => UInt16GetDatum(RTGreaterEqualStrategyNumber as uint16),
        COMPARE_OVERLAP => UInt16GetDatum(RTOverlapStrategyNumber as uint16),
        COMPARE_CONTAINED_BY => UInt16GetDatum(RTContainedByStrategyNumber as uint16),
        _ => UInt16GetDatum(InvalidStrategy),
    }
}

/*
 * Returns the opclass's private stratnum used for the given compare type.
 *
 * Calls the opclass's GIST_TRANSLATE_CMPTYPE_PROC support function, if any,
 * and returns the result.  Returns InvalidStrategy if the function is not
 * defined.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gisttranslatecmptype(
    cmptype: CompareType,
    opfamily: Oid,
) -> StrategyNumber {
    let funcid: Oid;
    let result: Datum;

    /* Check whether the function is provided. */
    funcid = get_opfamily_proc(
        opfamily,
        ANYOID as Oid,
        ANYOID as Oid,
        GIST_TRANSLATE_CMPTYPE_PROC as int16,
    );
    if !OidIsValid(funcid) {
        return InvalidStrategy;
    }

    /* Ask the translation function */
    result = OidFunctionCall1Coll(funcid, InvalidOid, Int32GetDatum(cmptype as int32));
    DatumGetUInt16(result)
}
