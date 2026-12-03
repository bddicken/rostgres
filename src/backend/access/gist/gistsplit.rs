/*-------------------------------------------------------------------------
 *
 * gistsplit.rs
 *	  Multi-column page splitting algorithm
 *
 * This file is concerned with making good page-split decisions in multi-column
 * GiST indexes.  The opclass-specific picksplit functions can only be expected
 * to produce answers based on a single column.  We first run the picksplit
 * function for column 1; then, if there are more columns, we check if any of
 * the tuples are "don't cares" so far as the column 1 split is concerned
 * (that is, they could go to either side for no additional penalty).  If so,
 * we try to redistribute those tuples on the basis of the next column.
 * Repeat till we're out of columns.
 *
 * gistSplitByKey() is the entry point to this file.
 *
 *
 * Portions Copyright (c) 1996-2026, PostgreSQL Global Development Group
 * Portions Copyright (c) 1994, Regents of the University of California
 *
 * IDENTIFICATION
 *	  src/backend/access/gist/gistsplit.rs
 *
 * Ported from gistsplit.c.
 *
 *-------------------------------------------------------------------------
 */

use core::ffi::*;
use core::mem::{MaybeUninit, offset_of, size_of};
use core::ptr::null_mut;

use pg_sys::libc::memcpy;
use pg_sys::*;

pg_check_decl!(gistSplitByKey(_, _, _, _, _, _, _));

#[repr(C)]
struct GistSplitUnion {
    entries: *mut OffsetNumber,
    len: c_int,
    attr: *mut Datum,
    isnull: *mut bool,
    dontcare: *mut bool,
}

/* sizeof and offsetof as the C compiler gives them (arm64 and x86-64) */
const _: () = {
    assert!(size_of::<GistSplitUnion>() == 40);
    assert!(offset_of!(GistSplitUnion, entries) == 0);
    assert!(offset_of!(GistSplitUnion, len) == 8);
    assert!(offset_of!(GistSplitUnion, attr) == 16);
    assert!(offset_of!(GistSplitUnion, isnull) == 24);
    assert!(offset_of!(GistSplitUnion, dontcare) == 32);
};

/* &a[i] for an array member reached through a pointer */
#[inline(always)]
unsafe fn elem<T, const N: usize>(a: *mut [T; N], i: c_int) -> *mut T {
    a.cast::<T>().offset(i as isize)
}

/*
 * Form unions of subkeys in itvec[] entries listed in gsvp->entries[],
 * ignoring any tuples that are marked in gsvp->dontcare[].  Subroutine for
 * gistunionsubkey.
 */
unsafe fn gistunionsubkeyvec(
    giststate: *mut GISTSTATE,
    itvec: *mut IndexTuple,
    gsvp: *mut GistSplitUnion,
) {
    let cleanedItVec: *mut IndexTuple;
    let mut i: c_int;
    let mut cleanedLen: c_int = 0;

    cleanedItVec = palloc_array::<IndexTuple>((*gsvp).len as Size);

    i = 0;
    while i < (*gsvp).len {
        if !(*gsvp).dontcare.is_null()
            && *(*gsvp)
                .dontcare
                .offset(*(*gsvp).entries.offset(i as isize) as isize)
        {
            i += 1;
            continue;
        }

        *cleanedItVec.offset(cleanedLen as isize) =
            *itvec.offset((*(*gsvp).entries.offset(i as isize) as c_int - 1) as isize);
        cleanedLen += 1;
        i += 1;
    }

    gistMakeUnionItVec(
        giststate,
        cleanedItVec,
        cleanedLen,
        (*gsvp).attr,
        (*gsvp).isnull,
    );

    pfree(cleanedItVec.cast());
}

/*
 * Recompute unions of left- and right-side subkeys after a page split,
 * ignoring any tuples that are marked in spl->spl_dontcare[].
 *
 * Note: we always recompute union keys for all index columns.  In some cases
 * this might represent duplicate work for the leftmost column(s), but it's
 * not safe to assume that "zero penalty to move a tuple" means "the union
 * key doesn't change at all".  Penalty functions aren't 100% accurate.
 */
unsafe fn gistunionsubkey(
    giststate: *mut GISTSTATE,
    itvec: *mut IndexTuple,
    spl: *mut GistSplitVector,
) {
    /* uninitialized in the C */
    let mut gsvp: GistSplitUnion = GistSplitUnion {
        entries: null_mut(),
        len: 0,
        attr: null_mut(),
        isnull: null_mut(),
        dontcare: null_mut(),
    };

    gsvp.dontcare = (*spl).spl_dontcare;

    gsvp.entries = (*spl).splitVector.spl_left;
    gsvp.len = (*spl).splitVector.spl_nleft;
    gsvp.attr = (&raw mut (*spl).spl_lattr).cast::<Datum>();
    gsvp.isnull = (&raw mut (*spl).spl_lisnull).cast::<bool>();

    gistunionsubkeyvec(giststate, itvec, &raw mut gsvp);

    gsvp.entries = (*spl).splitVector.spl_right;
    gsvp.len = (*spl).splitVector.spl_nright;
    gsvp.attr = (&raw mut (*spl).spl_rattr).cast::<Datum>();
    gsvp.isnull = (&raw mut (*spl).spl_risnull).cast::<bool>();

    gistunionsubkeyvec(giststate, itvec, &raw mut gsvp);
}

/*
 * Find tuples that are "don't cares", that is could be moved to the other
 * side of the split with zero penalty, so far as the attno column is
 * concerned.
 *
 * Don't-care tuples are marked by setting the corresponding entry in
 * spl->spl_dontcare[] to "true".  Caller must have initialized that array
 * to zeroes.
 *
 * Returns number of don't-cares found.
 */
unsafe fn findDontCares(
    r: Relation,
    giststate: *mut GISTSTATE,
    valvec: *mut GISTENTRY,
    spl: *mut GistSplitVector,
    attno: c_int,
) -> c_int {
    let mut i: c_int;
    let mut entry: MaybeUninit<GISTENTRY> = MaybeUninit::uninit();
    let mut NumDontCare: c_int = 0;

    /*
     * First, search the left-side tuples to see if any have zero penalty to
     * be added to the right-side union key.
     *
     * attno column is known all-not-null (see gistSplitByKey), so we need not
     * check for nulls
     */
    gistentryinit(
        entry.as_mut_ptr(),
        (*spl).splitVector.spl_rdatum,
        r,
        null_mut(),
        0 as OffsetNumber,
        false,
    );
    i = 0;
    while i < (*spl).splitVector.spl_nleft {
        let j: c_int = *(*spl).splitVector.spl_left.offset(i as isize) as c_int;
        let penalty: f32 = gistpenalty(
            giststate,
            attno,
            entry.as_mut_ptr(),
            false,
            valvec.offset(j as isize),
            false,
        );

        if penalty as f64 == 0.0 {
            *(*spl).spl_dontcare.offset(j as isize) = true;
            NumDontCare += 1;
        }
        i += 1;
    }

    /* And conversely for the right-side tuples */
    gistentryinit(
        entry.as_mut_ptr(),
        (*spl).splitVector.spl_ldatum,
        r,
        null_mut(),
        0 as OffsetNumber,
        false,
    );
    i = 0;
    while i < (*spl).splitVector.spl_nright {
        let j: c_int = *(*spl).splitVector.spl_right.offset(i as isize) as c_int;
        let penalty: f32 = gistpenalty(
            giststate,
            attno,
            entry.as_mut_ptr(),
            false,
            valvec.offset(j as isize),
            false,
        );

        if penalty as f64 == 0.0 {
            *(*spl).spl_dontcare.offset(j as isize) = true;
            NumDontCare += 1;
        }
        i += 1;
    }

    NumDontCare
}

/*
 * Remove tuples that are marked don't-cares from the tuple index array a[]
 * of length *len.  This is applied separately to the spl_left and spl_right
 * arrays.
 */
unsafe fn removeDontCares(a: *mut OffsetNumber, len: *mut c_int, dontcare: *const bool) {
    let origlen: c_int;
    let mut newlen: c_int;
    let mut i: c_int;
    let mut curwpos: *mut OffsetNumber;

    newlen = *len;
    origlen = newlen;
    curwpos = a;
    i = 0;
    while i < origlen {
        let ai: OffsetNumber = *a.offset(i as isize);

        if !*dontcare.offset(ai as isize) {
            /* re-emit item into a[] */
            *curwpos = ai;
            curwpos = curwpos.add(1);
        } else {
            newlen -= 1;
        }
        i += 1;
    }

    *len = newlen;
}

/*
 * Place a single don't-care tuple into either the left or right side of the
 * split, according to which has least penalty for merging the tuple into
 * the previously-computed union keys.  We need consider only columns starting
 * at attno.
 */
unsafe fn placeOne(
    r: Relation,
    giststate: *mut GISTSTATE,
    v: *mut GistSplitVector,
    itup: IndexTuple,
    off: OffsetNumber,
    mut attno: c_int,
) {
    let mut identry: MaybeUninit<[GISTENTRY; INDEX_MAX_KEYS as usize]> = MaybeUninit::uninit();
    let mut isnull: MaybeUninit<[bool; INDEX_MAX_KEYS as usize]> = MaybeUninit::uninit();
    let mut toLeft: bool = true;

    gistDeCompressAtt(
        giststate,
        r,
        itup,
        null_mut(),
        0 as OffsetNumber,
        identry.as_mut_ptr().cast::<GISTENTRY>(),
        isnull.as_mut_ptr().cast::<bool>(),
    );

    while attno < (*(*giststate).nonLeafTupdesc).natts {
        let lpenalty: f32;
        let rpenalty: f32;
        let mut entry: MaybeUninit<GISTENTRY> = MaybeUninit::uninit();

        gistentryinit(
            entry.as_mut_ptr(),
            *elem(&raw mut (*v).spl_lattr, attno),
            r,
            null_mut(),
            0,
            false,
        );
        lpenalty = gistpenalty(
            giststate,
            attno,
            entry.as_mut_ptr(),
            *elem(&raw mut (*v).spl_lisnull, attno),
            identry
                .as_mut_ptr()
                .cast::<GISTENTRY>()
                .offset(attno as isize),
            *isnull.as_mut_ptr().cast::<bool>().offset(attno as isize),
        );
        gistentryinit(
            entry.as_mut_ptr(),
            *elem(&raw mut (*v).spl_rattr, attno),
            r,
            null_mut(),
            0,
            false,
        );
        rpenalty = gistpenalty(
            giststate,
            attno,
            entry.as_mut_ptr(),
            *elem(&raw mut (*v).spl_risnull, attno),
            identry
                .as_mut_ptr()
                .cast::<GISTENTRY>()
                .offset(attno as isize),
            *isnull.as_mut_ptr().cast::<bool>().offset(attno as isize),
        );

        if lpenalty != rpenalty {
            if lpenalty > rpenalty {
                toLeft = false;
            }
            break;
        }
        attno += 1;
    }

    if toLeft {
        *(*v)
            .splitVector
            .spl_left
            .offset((*v).splitVector.spl_nleft as isize) = off;
        (*v).splitVector.spl_nleft += 1;
    } else {
        *(*v)
            .splitVector
            .spl_right
            .offset((*v).splitVector.spl_nright as isize) = off;
        (*v).splitVector.spl_nright += 1;
    }
}

/*
 * #define SWAPVAR( s, d, t ) \
 * do {	\
 *	(t) = (s); \
 *	(s) = (d); \
 *	(d) = (t); \
 * } while(0)
 *
 * The macro takes three lvalues; the function takes their addresses.
 */
#[inline(always)]
unsafe fn SWAPVAR<T: Copy>(s: *mut T, d: *mut T, t: *mut T) {
    *t = *s;
    *s = *d;
    *d = *t;
}

/*
 * Clean up when we did a secondary split but the user-defined PickSplit
 * method didn't support it (leaving spl_ldatum_exists or spl_rdatum_exists
 * true).
 *
 * We consider whether to swap the left and right outputs of the secondary
 * split; this can be worthwhile if the penalty for merging those tuples into
 * the previously chosen sets is less that way.
 *
 * In any case we must update the union datums for the current column by
 * adding in the previous union keys (oldL/oldR), since the user-defined
 * PickSplit method didn't do so.
 */
unsafe fn supportSecondarySplit(
    r: Relation,
    giststate: *mut GISTSTATE,
    attno: c_int,
    sv: *mut GIST_SPLITVEC,
    oldL: Datum,
    oldR: Datum,
) {
    let mut leaveOnLeft: bool = true;
    let mut tmpBool: bool = false; /* uninitialized in the C */
    let mut entryL: MaybeUninit<GISTENTRY> = MaybeUninit::uninit();
    let mut entryR: MaybeUninit<GISTENTRY> = MaybeUninit::uninit();
    let mut entrySL: MaybeUninit<GISTENTRY> = MaybeUninit::uninit();
    let mut entrySR: MaybeUninit<GISTENTRY> = MaybeUninit::uninit();

    gistentryinit(entryL.as_mut_ptr(), oldL, r, null_mut(), 0, false);
    gistentryinit(entryR.as_mut_ptr(), oldR, r, null_mut(), 0, false);
    gistentryinit(
        entrySL.as_mut_ptr(),
        (*sv).spl_ldatum,
        r,
        null_mut(),
        0,
        false,
    );
    gistentryinit(
        entrySR.as_mut_ptr(),
        (*sv).spl_rdatum,
        r,
        null_mut(),
        0,
        false,
    );

    if (*sv).spl_ldatum_exists && (*sv).spl_rdatum_exists {
        let penalty1: f32;
        let penalty2: f32;

        penalty1 = gistpenalty(
            giststate,
            attno,
            entryL.as_mut_ptr(),
            false,
            entrySL.as_mut_ptr(),
            false,
        ) + gistpenalty(
            giststate,
            attno,
            entryR.as_mut_ptr(),
            false,
            entrySR.as_mut_ptr(),
            false,
        );
        penalty2 = gistpenalty(
            giststate,
            attno,
            entryL.as_mut_ptr(),
            false,
            entrySR.as_mut_ptr(),
            false,
        ) + gistpenalty(
            giststate,
            attno,
            entryR.as_mut_ptr(),
            false,
            entrySL.as_mut_ptr(),
            false,
        );

        if penalty1 > penalty2 {
            leaveOnLeft = false;
        }
    } else {
        let entry1: *mut GISTENTRY = if (*sv).spl_ldatum_exists {
            entryL.as_mut_ptr()
        } else {
            entryR.as_mut_ptr()
        };
        let penalty1: f32;
        let penalty2: f32;

        /*
         * There is only one previously defined union, so we just choose swap
         * or not by lowest penalty for that side.  We can only get here if a
         * secondary split happened to have all NULLs in its column in the
         * tuples that the outer recursion level had assigned to one side.
         * (Note that the null checks in gistSplitByKey don't prevent the
         * case, because they'll only be checking tuples that were considered
         * don't-cares at the outer recursion level, not the tuples that went
         * into determining the passed-down left and right union keys.)
         */
        penalty1 = gistpenalty(giststate, attno, entry1, false, entrySL.as_mut_ptr(), false);
        penalty2 = gistpenalty(giststate, attno, entry1, false, entrySR.as_mut_ptr(), false);

        if penalty1 < penalty2 {
            leaveOnLeft = (*sv).spl_ldatum_exists;
        } else {
            leaveOnLeft = (*sv).spl_rdatum_exists;
        }
    }

    if !leaveOnLeft {
        /*
         * swap left and right
         */
        let mut off: *mut OffsetNumber = null_mut(); /* uninitialized in the C */
        let noff: OffsetNumber;
        let mut datum: Datum = 0; /* uninitialized in the C */

        SWAPVAR(
            &raw mut (*sv).spl_left,
            &raw mut (*sv).spl_right,
            &raw mut off,
        );
        /* SWAPVAR(sv->spl_nleft, sv->spl_nright, noff); noff is an OffsetNumber */
        noff = (*sv).spl_nleft as OffsetNumber;
        (*sv).spl_nleft = (*sv).spl_nright;
        (*sv).spl_nright = noff as c_int;
        SWAPVAR(
            &raw mut (*sv).spl_ldatum,
            &raw mut (*sv).spl_rdatum,
            &raw mut datum,
        );
        gistentryinit(
            entrySL.as_mut_ptr(),
            (*sv).spl_ldatum,
            r,
            null_mut(),
            0,
            false,
        );
        gistentryinit(
            entrySR.as_mut_ptr(),
            (*sv).spl_rdatum,
            r,
            null_mut(),
            0,
            false,
        );
    }

    if (*sv).spl_ldatum_exists {
        gistMakeUnionKey(
            giststate,
            attno,
            entryL.as_mut_ptr(),
            false,
            entrySL.as_mut_ptr(),
            false,
            &raw mut (*sv).spl_ldatum,
            &raw mut tmpBool,
        );
    }

    if (*sv).spl_rdatum_exists {
        gistMakeUnionKey(
            giststate,
            attno,
            entryR.as_mut_ptr(),
            false,
            entrySR.as_mut_ptr(),
            false,
            &raw mut (*sv).spl_rdatum,
            &raw mut tmpBool,
        );
    }

    (*sv).spl_rdatum_exists = false;
    (*sv).spl_ldatum_exists = (*sv).spl_rdatum_exists;
}

/*
 * Trivial picksplit implementation. Function called only
 * if user-defined picksplit puts all keys on the same side of the split.
 * That is a bug of user-defined picksplit but we don't want to fail.
 */
unsafe fn genericPickSplit(
    giststate: *mut GISTSTATE,
    entryvec: *mut GistEntryVector,
    v: *mut GIST_SPLITVEC,
    attno: c_int,
) {
    let mut i: OffsetNumber;
    let maxoff: OffsetNumber;
    let mut nbytes: c_int;
    let evec: *mut GistEntryVector;

    maxoff = ((*entryvec).n - 1) as OffsetNumber;

    nbytes = ((maxoff as c_int + 2) as usize).wrapping_mul(size_of::<OffsetNumber>()) as c_int;

    (*v).spl_left = palloc(nbytes as Size) as *mut OffsetNumber;
    (*v).spl_right = palloc(nbytes as Size) as *mut OffsetNumber;
    (*v).spl_nright = 0;
    (*v).spl_nleft = (*v).spl_nright;

    i = FirstOffsetNumber as OffsetNumber;
    while i <= maxoff {
        if i as c_int <= (maxoff as c_int - FirstOffsetNumber as c_int + 1) / 2 {
            *(*v).spl_left.offset((*v).spl_nleft as isize) = i;
            (*v).spl_nleft += 1;
        } else {
            *(*v).spl_right.offset((*v).spl_nright as isize) = i;
            (*v).spl_nright += 1;
        }
        i = OffsetNumberNext(i);
    }

    /*
     * Form union datums for each side
     */
    evec = palloc(
        size_of::<GISTENTRY>()
            .wrapping_mul((*entryvec).n as usize)
            .wrapping_add(GEVHDRSZ),
    ) as *mut GistEntryVector;

    (*evec).n = (*v).spl_nleft;
    memcpy(
        (*evec).vector.as_mut_ptr().cast(),
        (*entryvec)
            .vector
            .as_mut_ptr()
            .add(FirstOffsetNumber as usize)
            .cast(),
        size_of::<GISTENTRY>().wrapping_mul((*evec).n as usize),
    );
    (*v).spl_ldatum = FunctionCall2Coll(
        elem(&raw mut (*giststate).unionFn, attno),
        *elem(&raw mut (*giststate).supportCollation, attno),
        PointerGetDatum(evec),
        PointerGetDatum(&raw mut nbytes),
    );

    (*evec).n = (*v).spl_nright;
    memcpy(
        (*evec).vector.as_mut_ptr().cast(),
        (*entryvec)
            .vector
            .as_mut_ptr()
            .add(FirstOffsetNumber as usize)
            .offset((*v).spl_nleft as isize)
            .cast(),
        size_of::<GISTENTRY>().wrapping_mul((*evec).n as usize),
    );
    (*v).spl_rdatum = FunctionCall2Coll(
        elem(&raw mut (*giststate).unionFn, attno),
        *elem(&raw mut (*giststate).supportCollation, attno),
        PointerGetDatum(evec),
        PointerGetDatum(&raw mut nbytes),
    );
}

/*
 * Calls user picksplit method for attno column to split tuples into
 * two vectors.
 *
 * Returns false if split is complete (there are no more index columns, or
 * there is no need to consider them because split is optimal already).
 *
 * Returns true and v->spl_dontcare = NULL if the picksplit result is
 * degenerate (all tuples seem to be don't-cares), so we should just
 * disregard this column and split on the next column(s) instead.
 *
 * Returns true and v->spl_dontcare != NULL if there are don't-care tuples
 * that could be relocated based on the next column(s).  The don't-care
 * tuples have been removed from the split and must be reinserted by caller.
 * There is at least one non-don't-care tuple on each side of the split,
 * and union keys for all columns are updated to include just those tuples.
 *
 * A true result implies there is at least one more index column.
 */
#[allow(unused_variables)]
unsafe fn gistUserPicksplit(
    r: Relation,
    entryvec: *mut GistEntryVector,
    attno: c_int,
    v: *mut GistSplitVector,
    itup: *mut IndexTuple,
    len: c_int,
    giststate: *mut GISTSTATE,
) -> bool {
    pg_func!(gistUserPicksplit);
    let sv: *mut GIST_SPLITVEC = &raw mut (*v).splitVector;

    /*
     * Prepare spl_ldatum/spl_rdatum/spl_ldatum_exists/spl_rdatum_exists in
     * case we are doing a secondary split (see comments in gist.h).
     */
    (*sv).spl_ldatum_exists = !*elem(&raw mut (*v).spl_lisnull, attno);
    (*sv).spl_rdatum_exists = !*elem(&raw mut (*v).spl_risnull, attno);
    (*sv).spl_ldatum = *elem(&raw mut (*v).spl_lattr, attno);
    (*sv).spl_rdatum = *elem(&raw mut (*v).spl_rattr, attno);

    /*
     * Let the opclass-specific PickSplit method do its thing.  Note that at
     * this point we know there are no null keys in the entryvec.
     */
    FunctionCall2Coll(
        elem(&raw mut (*giststate).picksplitFn, attno),
        *elem(&raw mut (*giststate).supportCollation, attno),
        PointerGetDatum(entryvec),
        PointerGetDatum(sv),
    );

    if (*sv).spl_nleft == 0 || (*sv).spl_nright == 0 {
        /*
         * User-defined picksplit failed to create an actual split, ie it put
         * everything on the same side.  Complain but cope.
         */
        ereport!(
            DEBUG1,
            errcode(ERRCODE_INTERNAL_ERROR),
            errmsg!(
                "picksplit method for column %d of index \"%s\" failed",
                attno + 1,
                RelationGetRelationName(r)
            ),
            errhint!(
                "The index is not optimal. To optimize it, contact a developer, or try to use the column as the second one in the CREATE INDEX command."
            )
        );

        /*
         * Reinit GIST_SPLITVEC. Although these fields are not used by
         * genericPickSplit(), set them up for further processing
         */
        (*sv).spl_ldatum_exists = !*elem(&raw mut (*v).spl_lisnull, attno);
        (*sv).spl_rdatum_exists = !*elem(&raw mut (*v).spl_risnull, attno);
        (*sv).spl_ldatum = *elem(&raw mut (*v).spl_lattr, attno);
        (*sv).spl_rdatum = *elem(&raw mut (*v).spl_rattr, attno);

        /* Do a generic split */
        genericPickSplit(giststate, entryvec, sv, attno);
    } else {
        /* hack for compatibility with old picksplit API */
        if *(*sv).spl_left.offset(((*sv).spl_nleft - 1) as isize)
            == InvalidOffsetNumber as OffsetNumber
        {
            *(*sv).spl_left.offset(((*sv).spl_nleft - 1) as isize) =
                ((*entryvec).n - 1) as OffsetNumber;
        }
        if *(*sv).spl_right.offset(((*sv).spl_nright - 1) as isize)
            == InvalidOffsetNumber as OffsetNumber
        {
            *(*sv).spl_right.offset(((*sv).spl_nright - 1) as isize) =
                ((*entryvec).n - 1) as OffsetNumber;
        }
    }

    /* Clean up if PickSplit didn't take care of a secondary split */
    if (*sv).spl_ldatum_exists || (*sv).spl_rdatum_exists {
        supportSecondarySplit(
            r,
            giststate,
            attno,
            sv,
            *elem(&raw mut (*v).spl_lattr, attno),
            *elem(&raw mut (*v).spl_rattr, attno),
        );
    }

    /* emit union datums computed by PickSplit back to v arrays */
    *elem(&raw mut (*v).spl_lattr, attno) = (*sv).spl_ldatum;
    *elem(&raw mut (*v).spl_rattr, attno) = (*sv).spl_rdatum;
    *elem(&raw mut (*v).spl_lisnull, attno) = false;
    *elem(&raw mut (*v).spl_risnull, attno) = false;

    /*
     * If index columns remain, then consider whether we can improve the split
     * by using them.
     */
    (*v).spl_dontcare = null_mut();

    if attno + 1 < (*(*giststate).nonLeafTupdesc).natts {
        let NumDontCare: c_int;

        /*
         * Make a quick check to see if left and right union keys are equal;
         * if so, the split is certainly degenerate, so tell caller to
         * re-split with the next column.
         */
        if gistKeyIsEQ(giststate, attno, (*sv).spl_ldatum, (*sv).spl_rdatum) {
            return true;
        }

        /*
         * Locate don't-care tuples, if any.  If there are none, the split is
         * optimal, so just fall out and return false.
         */
        (*v).spl_dontcare = palloc0_array::<bool>(((*entryvec).n + 1) as Size);

        NumDontCare = findDontCares(r, giststate, (*entryvec).vector.as_mut_ptr(), v, attno);

        if NumDontCare > 0 {
            /*
             * Remove don't-cares from spl_left[] and spl_right[].
             */
            removeDontCares((*sv).spl_left, &raw mut (*sv).spl_nleft, (*v).spl_dontcare);
            removeDontCares(
                (*sv).spl_right,
                &raw mut (*sv).spl_nright,
                (*v).spl_dontcare,
            );

            /*
             * If all tuples on either side were don't-cares, the split is
             * degenerate, and we're best off to ignore it and split on the
             * next column.  (We used to try to press on with a secondary
             * split by forcing a random tuple on each side to be treated as
             * non-don't-care, but it seems unlikely that that technique
             * really gives a better result.  Note that we don't want to try a
             * secondary split with empty left or right primary split sides,
             * because then there is no union key on that side for the
             * PickSplit function to try to expand, so it can have no good
             * figure of merit for what it's doing.  Also note that this check
             * ensures we can't produce a bogus one-side-only split in the
             * NumDontCare == 1 special case below.)
             */
            if (*sv).spl_nleft == 0 || (*sv).spl_nright == 0 {
                (*v).spl_dontcare = null_mut();
                return true;
            }

            /*
             * Recompute union keys, considering only non-don't-care tuples.
             * NOTE: this will set union keys for remaining index columns,
             * which will cause later calls of gistUserPicksplit to pass those
             * values down to user-defined PickSplit methods with
             * spl_ldatum_exists/spl_rdatum_exists set true.
             */
            gistunionsubkey(giststate, itup, v);

            if NumDontCare == 1 {
                /*
                 * If there's only one don't-care tuple then we can't do a
                 * PickSplit on it, so just choose whether to send it left or
                 * right by comparing penalties.  We needed the
                 * gistunionsubkey step anyway so that we have appropriate
                 * union keys for figuring the penalties.
                 */
                let mut toMove: OffsetNumber;

                /* find it ... */
                toMove = FirstOffsetNumber as OffsetNumber;
                while (toMove as c_int) < (*entryvec).n {
                    if *(*v).spl_dontcare.offset(toMove as isize) {
                        break;
                    }
                    toMove += 1;
                }
                Assert!((toMove as c_int) < (*entryvec).n);

                /* ... and assign it to cheaper side */
                placeOne(
                    r,
                    giststate,
                    v,
                    *itup.offset((toMove as c_int - 1) as isize),
                    toMove,
                    attno + 1,
                );

                /*
                 * At this point the union keys are wrong, but we don't care
                 * because we're done splitting.  The outermost recursion
                 * level of gistSplitByKey will fix things before returning.
                 */
            } else {
                return true;
            }
        }
    }

    false
}

/*
 * simply split page in half
 */
unsafe fn gistSplitHalf(v: *mut GIST_SPLITVEC, len: c_int) {
    let mut i: c_int;

    (*v).spl_nleft = 0;
    (*v).spl_nright = (*v).spl_nleft;
    (*v).spl_left =
        palloc((len as usize).wrapping_mul(size_of::<OffsetNumber>())) as *mut OffsetNumber;
    (*v).spl_right =
        palloc((len as usize).wrapping_mul(size_of::<OffsetNumber>())) as *mut OffsetNumber;
    i = 1;
    while i <= len {
        if i < len / 2 {
            *(*v).spl_right.offset((*v).spl_nright as isize) = i as OffsetNumber;
            (*v).spl_nright += 1;
        } else {
            *(*v).spl_left.offset((*v).spl_nleft as isize) = i as OffsetNumber;
            (*v).spl_nleft += 1;
        }
        i += 1;
    }

    /* we need not compute union keys, caller took care of it */
}

/*
 * gistSplitByKey: main entry point for page-splitting algorithm
 *
 * r: index relation
 * page: page being split
 * itup: array of IndexTuples to be processed
 * len: number of IndexTuples to be processed (must be at least 2)
 * giststate: additional info about index
 * v: working state and output area
 * attno: column we are working on (zero-based index)
 *
 * Outside caller must initialize v->spl_lisnull and v->spl_risnull arrays
 * to all-true.  On return, spl_left/spl_nleft contain indexes of tuples
 * to go left, spl_right/spl_nright contain indexes of tuples to go right,
 * spl_lattr/spl_lisnull contain left-side union key values, and
 * spl_rattr/spl_risnull contain right-side union key values.  Other fields
 * in this struct are workspace for this file.
 *
 * Outside caller must pass zero for attno.  The function may internally
 * recurse to the next column by passing attno+1.
 */
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gistSplitByKey(
    r: Relation,
    page: Page,
    itup: *mut IndexTuple,
    len: c_int,
    giststate: *mut GISTSTATE,
    v: *mut GistSplitVector,
    attno: c_int,
) {
    let entryvec: *mut GistEntryVector;
    let offNullTuples: *mut OffsetNumber;
    let mut nOffNullTuples: c_int = 0;
    let mut i: c_int;

    /* generate the item array, and identify tuples with null keys */
    /* note that entryvec->vector[0] goes unused in this code */
    entryvec =
        palloc(GEVHDRSZ.wrapping_add(((len + 1) as usize).wrapping_mul(size_of::<GISTENTRY>())))
            as *mut GistEntryVector;
    (*entryvec).n = len + 1;
    offNullTuples =
        palloc((len as usize).wrapping_mul(size_of::<OffsetNumber>())) as *mut OffsetNumber;

    i = 1;
    while i <= len {
        let datum: Datum;
        let mut IsNull: bool = false; /* uninitialized in the C */

        datum = index_getattr(
            *itup.offset((i - 1) as isize),
            attno + 1,
            (*giststate).leafTupdesc,
            &raw mut IsNull,
        );
        gistdentryinit(
            giststate,
            attno,
            (*entryvec).vector.as_mut_ptr().offset(i as isize),
            datum,
            r,
            page,
            i as OffsetNumber,
            false,
            IsNull,
        );
        if IsNull {
            *offNullTuples.offset(nOffNullTuples as isize) = i as OffsetNumber;
            nOffNullTuples += 1;
        }
        i += 1;
    }

    if nOffNullTuples == len {
        /*
         * Corner case: All keys in attno column are null, so just transfer
         * our attention to the next column.  If there's no next column, just
         * split page in half.
         */
        *elem(&raw mut (*v).spl_lisnull, attno) = true;
        *elem(&raw mut (*v).spl_risnull, attno) = *elem(&raw mut (*v).spl_lisnull, attno);

        if attno + 1 < (*(*giststate).nonLeafTupdesc).natts {
            gistSplitByKey(r, page, itup, len, giststate, v, attno + 1);
        } else {
            gistSplitHalf(&raw mut (*v).splitVector, len);
        }
    } else if nOffNullTuples > 0 {
        let mut j: c_int = 0;

        /*
         * We don't want to mix NULL and not-NULL keys on one page, so split
         * nulls to right page and not-nulls to left.
         */
        (*v).splitVector.spl_right = offNullTuples;
        (*v).splitVector.spl_nright = nOffNullTuples;
        *elem(&raw mut (*v).spl_risnull, attno) = true;

        (*v).splitVector.spl_left =
            palloc((len as usize).wrapping_mul(size_of::<OffsetNumber>())) as *mut OffsetNumber;
        (*v).splitVector.spl_nleft = 0;
        i = 1;
        while i <= len {
            if j < (*v).splitVector.spl_nright && *offNullTuples.offset(j as isize) as c_int == i {
                j += 1;
            } else {
                *(*v)
                    .splitVector
                    .spl_left
                    .offset((*v).splitVector.spl_nleft as isize) = i as OffsetNumber;
                (*v).splitVector.spl_nleft += 1;
            }
            i += 1;
        }

        /* Compute union keys, unless outer recursion level will handle it */
        if attno == 0 && (*(*giststate).nonLeafTupdesc).natts == 1 {
            (*v).spl_dontcare = null_mut();
            gistunionsubkey(giststate, itup, v);
        }
    } else {
        /*
         * All keys are not-null, so apply user-defined PickSplit method
         */
        if gistUserPicksplit(r, entryvec, attno, v, itup, len, giststate) {
            /*
             * Splitting on attno column is not optimal, so consider
             * redistributing don't-care tuples according to the next column
             */
            Assert!(attno + 1 < (*(*giststate).nonLeafTupdesc).natts);

            if (*v).spl_dontcare.is_null() {
                /*
                 * This split was actually degenerate, so ignore it altogether
                 * and just split according to the next column.
                 */
                gistSplitByKey(r, page, itup, len, giststate, v, attno + 1);
            } else {
                /*
                 * Form an array of just the don't-care tuples to pass to a
                 * recursive invocation of this function for the next column.
                 */
                let newitup: *mut IndexTuple =
                    palloc((len as usize).wrapping_mul(size_of::<IndexTuple>())) as *mut IndexTuple;
                let map: *mut OffsetNumber =
                    palloc((len as usize).wrapping_mul(size_of::<OffsetNumber>()))
                        as *mut OffsetNumber;
                let mut newlen: c_int = 0;
                let mut backupSplit: GIST_SPLITVEC;

                i = 0;
                while i < len {
                    if *(*v).spl_dontcare.offset((i + 1) as isize) {
                        *newitup.offset(newlen as isize) = *itup.offset(i as isize);
                        *map.offset(newlen as isize) = (i + 1) as OffsetNumber;
                        newlen += 1;
                    }
                    i += 1;
                }

                Assert!(newlen > 0);

                /*
                 * Make a backup copy of v->splitVector, since the recursive
                 * call will overwrite that with its own result.
                 */
                backupSplit = (*v).splitVector;
                backupSplit.spl_left = palloc_array::<OffsetNumber>(len as Size);
                memcpy(
                    backupSplit.spl_left.cast(),
                    (*v).splitVector.spl_left.cast(),
                    size_of::<OffsetNumber>().wrapping_mul((*v).splitVector.spl_nleft as usize),
                );
                backupSplit.spl_right = palloc_array::<OffsetNumber>(len as Size);
                memcpy(
                    backupSplit.spl_right.cast(),
                    (*v).splitVector.spl_right.cast(),
                    size_of::<OffsetNumber>().wrapping_mul((*v).splitVector.spl_nright as usize),
                );

                /* Recursively decide how to split the don't-care tuples */
                gistSplitByKey(r, page, newitup, newlen, giststate, v, attno + 1);

                /* Merge result of subsplit with non-don't-care tuples */
                i = 0;
                while i < (*v).splitVector.spl_nleft {
                    *backupSplit.spl_left.offset(backupSplit.spl_nleft as isize) = *map.offset(
                        (*(*v).splitVector.spl_left.offset(i as isize) as c_int - 1) as isize,
                    );
                    backupSplit.spl_nleft += 1;
                    i += 1;
                }
                i = 0;
                while i < (*v).splitVector.spl_nright {
                    *backupSplit
                        .spl_right
                        .offset(backupSplit.spl_nright as isize) = *map.offset(
                        (*(*v).splitVector.spl_right.offset(i as isize) as c_int - 1) as isize,
                    );
                    backupSplit.spl_nright += 1;
                    i += 1;
                }

                (*v).splitVector = backupSplit;
            }
        }
    }

    /*
     * If we're handling a multicolumn index, at the end of the recursion
     * recompute the left and right union datums for all index columns.  This
     * makes sure we hand back correct union datums in all corner cases,
     * including when we haven't processed all columns to start with, or when
     * a secondary split moved "don't care" tuples from one side to the other
     * (we really shouldn't assume that that didn't change the union datums).
     *
     * Note: when we're in an internal recursion (attno > 0), we do not worry
     * about whether the union datums we return with are sensible, since
     * calling levels won't care.  Also, in a single-column index, we expect
     * that PickSplit (or the special cases above) produced correct union
     * datums.
     */
    if attno == 0 && (*(*giststate).nonLeafTupdesc).natts > 1 {
        (*v).spl_dontcare = null_mut();
        gistunionsubkey(giststate, itup, v);
    }
}
